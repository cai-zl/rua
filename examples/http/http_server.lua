-- 内嵌 HTTP 服务端示例: 路由 / 路径参数 / 声明式参数校验 (schema) / 鉴权 / query 解析 / 异步 handler / 文件下载 / 静态托管
-- 运行: cargo run --features http-server -- lua examples/http/http_server.lua  (监听 http://127.0.0.1:8080, Ctrl-C 退出)
-- docker: docker run --rm -it -p 8080:8080 -v "$(pwd):/app" -w /app -e RUA_ADDR=0.0.0.0:8080 rua-http-server:latest lua ./examples/http/http_server.lua  (仍须仓库根目录挂载)
-- 须在仓库根目录运行: html 与 /dl 的路径相对当前工作目录, 其它目录下启动会报 "html is not a directory: ./examples/http"
local http = require("http")
local file = require("file")
local path = require("path")
local rt = require("rt")
local env = require("env")

-- 路由按 方法+路径 注册: {id} 单段参数, {*rest} 末段通配; 同一路径形状只能注册一个方法 (重复报 "route already registered")
-- handler(req): req = { method, path (含原始 query), headers (键一律小写), body (二进制安全字符串),
--   params (路径参数, 已 percent-decode), query (query 参数, 重复键 -> 数组, 恒有; 声明 body schema 时 body 为解析后的 table) }
-- 第 3 参数可声明 schema: { params = {...}, query = {...}, body = {...} }, 每字段一条规则
--   (类型简写 'integer' 或规则表 { type = 'string', optional = true, default = ..., enum = {...}, min/max, min_len/max_len, pattern, fields, items });
--   请求到达时框架做类型转换 + 约束检查, 失败自动 400 JSON ({"message","errors"}), handler 拿到已转换的 req.params/query/body。
--   校验在 r:use 中间件之后、handler 之前执行: 需先于校验的鉴权 (如 token) 用 r:use, handler 内鉴权在校验之后。
-- handler 返回: string -> 200 text/plain; { status, headers, body } -> 自定义响应; nil -> 404; 抛错 -> 500 (错误文本为响应体)
-- http.json(data, status?, headers?) 生成 JSON 响应表
-- 未命中: 静态文件 -> SPA index.html (有则回落) -> 404; 路径命中但方法不匹配 -> 405

-- ===== JSON API: 内存 todo =====
local todos = {} -- id -> todo
local next_id = 1

local r = http.router()
r:get("/api/todos", function(req)
    local list = {}
    for _, t in pairs(todos) do list[#list + 1] = t end
    return http.json(list, 200, { ["x-total-count"] = tostring(#list) })
end)
r:get("/api/todo/{id}", function(req)
    local t = todos[req.params.id] -- schema 已把 params.id 转成 integer
    if not t then return nil end -- 404
    return http.json(t)
end, { params = { id = { type = "integer" } } })
r:post("/api/todo", function(req)
    if req.headers["x-token"] ~= "secret" then -- 请求头键一律小写
        return { status = 401, body = "unauthorized" }
    end
    local t = { id = next_id, title = req.body.title, done = req.body.done or false } -- schema 已解析 body 为 table
    next_id = next_id + 1
    todos[t.id] = t
    return http.json(t, 201, { location = "/api/todo/" .. t.id })
end, {
    body = {
        title = { type = "string", min_len = 1, max_len = 100 },
        done = { type = "boolean", optional = true },
    },
})

-- query 解析: req.query 恒有 (重复键 -> 数组); 声明 query schema 时已做类型转换与默认值
r:get("/api/echo", function(req)
    return http.json({ query = req.query, ua = req.headers["user-agent"] })
end)
r:get("/api/search", function(req)
    return http.json({ q = req.query.q, page = req.query.page })
end, {
    query = {
        q = { type = "string", min_len = 1 },
        page = { type = "integer", optional = true, default = 1, min = 1 },
    },
})

-- handler 是异步的: 可直接调用 rt.sleep 等异步 API, 只挂起当前请求, 其它请求照常处理
r:get("/api/slow", function(req)
    rt.sleep(200)
    return "woke up"
end)
r:get("/api/boom", function(req)
    error("boom") -- -> 500, 响应体为错误文本
end)

-- ===== 文件下载 =====
-- 方式 1: html 前端目录托管 (见下方 http.serve 的 opts): 自动按扩展名给 content-type, 支持 Range 断点续传 (206)
-- 方式 2: handler 自己读文件并加 content-disposition, 强制浏览器按指定文件名下载 (整文件读进内存, 适合小文件)
local function safe_rel(rel) -- 只允许 root 下的相对路径: 每段限 字母数字 _ - . , 拒绝 .. 穿越与绝对路径
    if rel == "" then return nil end
    for seg in rel:gmatch("[^/]+") do
        if seg == ".." or not seg:match("^[%w_%-%.]+$") then return nil end
    end
    return rel
end
r:get("/dl/{*rest}", function(req)
    local rel = safe_rel(req.params.rest)
    if not rel then return { status = 400, body = "invalid path" } end
    local full = path.join("./examples/archive", rel)
    if not file.exists(full) then return nil end -- 404
    return {
        headers = {
            ["content-type"] = "application/octet-stream",
            ["content-disposition"] = 'attachment; filename="' .. path.basename(rel) .. '"',
        },
        body = file.read_bytes(full),
    }
end)

-- ===== WebSocket =====
-- r:ws(path, handlers): GET 升级为 WebSocket (非升级请求 426); handlers = { on_connect(ws, req), on_message(ws, data, binary), on_close(ws, code, reason) },
-- on_message 必填; ws:send(data, binary?) / ws:close(code?, reason?); 回调报错经 rt.on_error 上报 (source "ws callback"); 对端停止读取时待发队列超过 1 MiB 即断开 (on_close 收到 nil, "send queue full")
r:ws("/ws", {
    on_connect = function(ws, req) print("ws open " .. (req.headers["user-agent"] or "?")) end,
    on_message = function(ws, data, binary) ws:send("echo " .. data, binary) end,
    on_close = function(ws, code, reason) print("ws close " .. tostring(code) .. " " .. tostring(reason)) end,
})

-- ===== 启动 =====
-- 端口 0 = 随机可用端口; opts.html: 前端目录, 未命中路由时按文件返回; spa = false 关闭 SPA index.html 回落
-- 容器里监听地址用环境变量 RUA_ADDR 覆盖 (0.0.0.0:8080), docker run 需 -p 8080:8080
local srv = http.serve(env.get("RUA_ADDR") or "127.0.0.1:8080", r, { html = "./examples/http" })
print("listening on " .. srv:addr())
-- 手测:
--   curl -X POST -H "x-token: secret" -d '{"title":"a"}' http://127.0.0.1:8080/api/todo   -> 201
--   curl http://127.0.0.1:8080/api/todos                                                  -> 200 + x-total-count: 1
--   curl http://127.0.0.1:8080/api/todo/99                                                -> 404
--   curl http://127.0.0.1:8080/api/todo/abc                                               -> 400 {"errors":{"id":"must be an integer"}}
--   curl -X POST -H "x-token: secret" -d '{bad' http://127.0.0.1:8080/api/todo            -> 400 (errors.body 以 invalid json: 开头)
--   curl -X POST -H "x-token: secret" -d '{"title":""}' http://127.0.0.1:8080/api/todo    -> 400 (errors.title = "length must be >= 1")
--   curl "http://127.0.0.1:8080/api/echo?tag=a&tag=b"                                     -> {"query":{"tag":["a","b"]},...}
--   curl "http://127.0.0.1:8080/api/search?q=x"                                           -> {"q":"x","page":1}
--   curl -X PUT http://127.0.0.1:8080/api/todo/1                                          -> 405
--   curl -OJ http://127.0.0.1:8080/dl/foo/foo.tar.gz1                                     -> 按 content-disposition 下载
--   curl -r 0-9 -i http://127.0.0.1:8080/foo/foo.tar.gz1                                  -> 206 断点续传 (静态)
--   curl -i http://127.0.0.1:8080/ws  -> 426 (非升级请求); 客户端见 examples/ws/ws.lua
rt.wait_ctrl_c()
