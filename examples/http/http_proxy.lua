-- 接口代理 + 静态托管示例: 加两个 lua 文件 (handlers/_proxy.lua = /api 代理, handlers/_static.lua = 本地静态目录)
-- 组成同一个端口上的前端 + API (+ WebSocket): 路由优先于静态, /api/* 进后端, 其余按文件返回
-- 运行: cargo run --features http -- lua examples/http/http_proxy.lua  (监听 http://127.0.0.1:8080, 假后端 8081, Ctrl-C 退出)
-- 须在仓库根目录运行: 挂载路径与静态目录都相对当前工作目录
local http = require("http")
local rt = require("rt")

-- ===== 被代理的后端 =====
-- 真实场景是已有的后端地址; 示例在本地起一个假服务: 回显收到的 method / path / body / 请求头, 并带一个 WebSocket 端点
local up = http.router()
up:all("/{*rest}", function(req)
    return http.json({
        method = req.method,
        path = req.path,
        body = req.body,
        host = req.headers.host, -- 后端看到的 host 是后端自己的地址 (代理不透传客户端的 host)
        token = req.headers["x-token"],
    }, 200, { ["x-upstream"] = "stub", ["set-cookie"] = { "a=1", "b=2" } }) -- 同名多值头: 字符串数组
end)
up:ws("/ws", { on_message = function(w, data, binary) w:send("echo " .. data, binary) end })
http.serve("127.0.0.1:8081", up)

-- ===== 前端 + 代理 =====
local r = http.router()
-- 代理/静态路由同样被中间件包裹: 除静态首页外一律鉴权, 并把客户端 token 换成后端认的 token 再转发
-- (代理路由的请求体不读进内存, req.body 为 nil; 改写 req.headers 即改转发给后端的请求头; ws 握手请求同样先过这里)
r:use(function(req, next)
    if req.path == "/" then return next(req) end
    if req.headers["x-token"] ~= "secret" then return { status = 401, body = "unauthorized" } end
    req.headers["x-token"] = "service-token"
    return next(req)
end)
-- 加一个 lua 文件 = 加一条路由:
--   handlers/_proxy.lua  只有 { path = "/api", proxy = 后端地址 }   (内联等价: r:proxy("/api", "http://127.0.0.1:8081"))
--   handlers/_static.lua 只有 { path = "",    static = 前端目录 }   (内联等价: r:add({ path = "", static = "./examples/http" }))
print(r:mount("examples/http/handlers/_proxy.lua") + r:mount("examples/http/handlers/_static.lua") .. " routes mounted")
local srv = http.serve("127.0.0.1:8080", r)
print("listening on " .. srv:addr())
-- 手测:
--   curl -i "http://127.0.0.1:8080/"                                  -> 200 text/html (静态根: index.html)
--   curl -i "http://127.0.0.1:8080/http.lua"                          -> 200 静态文件 (examples/http/http.lua, 整站静态路由)
--   curl -i http://127.0.0.1:8080/no-such.html                        -> 404 (静态路由没有 SPA 回落, 要回落用 serve 的 html 选项)
--   curl -i http://127.0.0.1:8080/api/echo                            -> 401 (中间件短路, 请求到不了后端)
--   curl -i -H "x-token: secret" "http://127.0.0.1:8080/api/echo?x=1"
--     -> 200; x-upstream: stub; 两条 set-cookie 原样回传;
--        {"body":"","host":"127.0.0.1:8081","method":"GET","path":"/echo?x=1","token":"service-token"}  (/api 前缀已剥掉)
--   curl -i -X POST -H "x-token: secret" -H "content-type: application/json" -d '{"a":1}' http://127.0.0.1:8080/api/echo
--     -> 同上, body 为 "{\"a\":1}"
--   WebSocket: 浏览器 new WebSocket("ws://127.0.0.1:8080/api/ws") 发 "hi" 收 "echo hi" (经代理到后端的 /ws)
rt.wait_ctrl_c()
