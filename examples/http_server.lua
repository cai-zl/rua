-- 内嵌 HTTP 服务端示例: 路由 / 路径参数 / 鉴权 / query 解析 / 异步 handler / 文件下载 / 静态托管
-- 运行: cargo run --features http -- lua examples/http_server.lua  (监听 http://127.0.0.1:8080, Ctrl-C 退出)
-- 须在仓库根目录运行: static_dir 与 /dl 的路径相对当前工作目录, 其它目录下启动会报 "static_dir is not a directory: ./examples"
local http = require("http")
local serde = require("serde")
local uri = require("uri")
local file = require("file")
local path = require("path")
local rt = require("rt")

-- 路由按 方法+路径 注册: {id} 单段参数, {*rest} 末段通配; 同一路径形状只能注册一个方法 (重复报 "route already registered")
-- handler(req): req = { method, path (含原始 query), headers (键一律小写), body (二进制安全字符串), params (路径参数, 已 percent-decode) }
-- handler 返回: string -> 200 text/plain; { status, headers, body } -> 自定义响应; nil -> 404; 抛错 -> 500 (错误文本为响应体)
-- 未命中: 静态文件 -> SPA index.html (有则回落) -> 404; 路径命中但方法不匹配 -> 405

local function json(data, status, extra_headers)
    local h = { ["content-type"] = "application/json" }
    for k, v in pairs(extra_headers or {}) do h[k] = v end
    return { status = status or 200, headers = h, body = serde.to_json(data) }
end

-- ===== JSON API: 内存 todo =====
local todos = {} -- id -> todo
local next_id = 1

local r = http.router()
r:get("/api/todos", function(req)
    local list = {}
    for _, t in pairs(todos) do list[#list + 1] = t end
    return json(list, 200, { ["x-total-count"] = tostring(#list) })
end)
r:get("/api/todo/{id}", function(req)
    local t = todos[tonumber(req.params.id)]
    if not t then return nil end -- 404
    return json(t)
end)
r:post("/api/todo", function(req)
    if req.headers["x-token"] ~= "secret" then -- 请求头键一律小写
        return { status = 401, body = "unauthorized" }
    end
    local body = serde.from_json(req.body)
    local t = { id = next_id, title = body.title, done = false }
    next_id = next_id + 1
    todos[t.id] = t
    return { status = 201, headers = { location = "/api/todo/" .. t.id }, body = serde.to_json(t) }
end)

-- query 解析: req.path 带原始 query, 借 uri 模块解析 (重复键 -> 数组)
r:get("/api/echo", function(req)
    return json({ query = uri.parse("http://local" .. req.path):query_table(), ua = req.headers["user-agent"] })
end)

-- handler 是异步的: 可直接调用 rt.sleep 等异步 API, 只挂起当前请求, 其它请求照常处理
r:get("/api/slow", function(req)
    rt.sleep(200)
    return "woke up"
end)
r:get("/api/boom", function(req)
    error("boom") -- -> 500, 响应体为错误文本
end)

-- ===== 文件下载 =====
-- 方式 1: static_dir 托管整个目录 (见下方 http.serve 的 opts): 自动按扩展名给 content-type, 支持 Range 断点续传 (206)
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
    local full = path.join("./examples", rel)
    if not file.exists(full) then return nil end -- 404
    return {
        headers = {
            ["content-type"] = "application/octet-stream",
            ["content-disposition"] = 'attachment; filename="' .. path.basename(rel) .. '"',
        },
        body = file.read_bytes(full),
    }
end)

-- ===== 启动 =====
-- 端口 0 = 随机可用端口; opts.static_dir: 未命中路由时按文件返回; spa = false 关闭 SPA index.html 回落
local srv = http.serve("127.0.0.1:8080", r, { static_dir = "./examples" })
print("listening on " .. srv:addr())
-- 手测:
--   curl -X POST -H "x-token: secret" -d '{"title":"a"}' http://127.0.0.1:8080/api/todo   -> 201
--   curl http://127.0.0.1:8080/api/todos                                                  -> 200 + x-total-count: 1
--   curl http://127.0.0.1:8080/api/todo/99                                                -> 404
--   curl "http://127.0.0.1:8080/api/echo?tag=a&tag=b"                                     -> {"query":{"tag":["a","b"]},...}
--   curl -X PUT http://127.0.0.1:8080/api/todo/1                                          -> 405
--   curl -OJ http://127.0.0.1:8080/dl/foo/foo.tar.gz1                                     -> 按 content-disposition 下载
--   curl -r 0-9 -i http://127.0.0.1:8080/foo/foo.tar.gz1                                  -> 206 断点续传 (静态)
rt.wait_ctrl_c()
