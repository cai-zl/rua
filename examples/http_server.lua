local http = require("http")
local rt = require("rt")
local serde = require("serde")

-- 在 addr 上监听 (后台任务, 脚本结束即优雅停机), 返回服务句柄: srv:addr() 实际监听地址 / srv:close() 立即停止
-- handler(req) 收到 { method, path, headers, body, params } (path 含 query string; catch-all 的 params 恒为空表)
-- handler 返回: string -> 200 text/plain; { status, headers, body } -> 自定义响应; nil -> 404
local srv = http.serve("127.0.0.1:8080", function(req)
    if req.path == "/hello" then
        return { status = 200, headers = { ["content-type"] = "application/json" },
                 body = serde.to_json({ method = req.method, path = req.path }) }
    end
    return { status = 404, body = "not found" }
end)
print("listening on " .. srv:addr())

rt.wait_ctrl_c()
