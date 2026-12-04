-- 多端口监听示例 (nginx 多 server 块的对应写法): 一个脚本里多次 http.serve, 每个端口一个 router = 一套路由/中间件,
-- 互不串台; 静态托管与接口代理的搭配见 http_proxy.lua, 单口完整 API 见 http_server.lua
-- 运行: cargo run --features http -- lua examples/http/http_multi_listen.lua  (前台 8080, 管理 8081, 内部 8082, Ctrl-C 退出)
local http = require("http")
local rt = require("rt")

-- ===== 8080 前台 (对应 server { listen 8080 }) =====
local pub = http.router()
pub:get("/", function() return "public site" end)
pub:get("/api/ping", function() return "pong (from :8080)" end)
pub:use(function(req, next) -- 中间件按 router 克隆: 只作用于本端口的已注册路由, 不影响其它端口
    local res = next(req)
    res.headers = res.headers or {}
    res.headers["x-port"] = "8080"
    return res
end)
http.serve("127.0.0.1:8080", pub)

-- ===== 8081 管理口: 只绑 127.0.0.1, 自己的鉴权规则 =====
local adm = http.router()
adm:get("/health", function() return "ok" end)
adm:get("/stats", function(req)
    if req.headers["x-token"] ~= "admin" then return { status = 401, body = "admin only" } end
    return http.json({ ok = true, note = "served by the admin port" })
end)
http.serve("127.0.0.1:8081", adm)

-- ===== 8082 内部口: 单个 catch-all handler 旧写法同样可以混用 =====
http.serve("127.0.0.1:8082", function(req) return "internal: " .. req.path end)

-- 每次 serve 返回一个句柄: srv:addr() 取实际地址 (端口 0 时有用), srv:close() 单独停一个端口 (其余不受影响);
-- 脚本结束 (Ctrl-C / 报错) 时所有端口一起优雅停机, 在途请求最多等 5 s
-- 手测:
--   curl -i http://127.0.0.1:8080/          -> 200 "public site", 响应头 x-port: 8080
--   curl -i http://127.0.0.1:8080/api/ping  -> 200 "pong (from :8080)", x-port: 8080
--   curl -i http://127.0.0.1:8081/health    -> 200 "ok"
--   curl -i http://127.0.0.1:8081/stats     -> 401 "admin only"; -H "x-token: admin" -> 200 JSON
--   curl -i http://127.0.0.1:8082/anything  -> 200 "internal: /anything"
--   curl -i http://127.0.0.1:8081/          -> 404 (各端口路由独立, 不串台)
rt.wait_ctrl_c()
