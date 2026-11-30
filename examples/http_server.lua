local http = require("http")
local rt = require("rt")
local serde = require("serde")

-- 在 addr 上监听 (后台任务, 脚本结束即关闭), 返回实际监听地址
-- handler(req) 收到 { method, path, headers, body }; 返回 string (200, text/plain) 或 { status, headers, body }
http.serve("127.0.0.1:8080", function(req)
    if req.path == "/hello" then
        return { status = 200, headers = { ["content-type"] = "application/json" },
                 body = serde.to_json({ method = req.method, path = req.path }) }
    end
    return { status = 404, body = "not found" }
end)

rt.wait_ctrl_c()
