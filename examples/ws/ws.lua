-- WebSocket 客户端示例: ws.connect(url, { on_message(conn, data, binary), on_close(conn, code, reason) }) -> conn:send(data, binary?) / conn:close(code?, reason?); 待发超过 1 MiB (对端不读) 报 "websocket send queue full" 并断开
-- 运行: cargo run --features http-server,ws -- lua examples/ws/ws.lua  (自起一个 r:ws 回显服务做对端, 无需外网)
local ws = require("ws")
local http = require("http")
local rt = require("rt")

local r = http.router()
r:ws("/echo", { on_message = function(conn, data, binary) conn:send("echo " .. data, binary) end })
local srv = http.serve("127.0.0.1:0", r)
print("listening on " .. srv:addr())

local n, closed = 0, false
local conn = ws.connect("ws://" .. srv:addr() .. "/echo", {
    on_message = function(c, data, binary)
        n = n + 1
        print("client got: " .. (binary and ("binary " .. #data .. " bytes") or data))
        if n == 2 then c:close(1000, "bye") end -- 收满两条再主动关闭: 对端 on_close 收到 1000 "bye", 本端随后 on_close
    end,
    on_close = function(c, code, reason)
        print("client closed: " .. tostring(code) .. " " .. tostring(reason))
        closed = true
    end,
})
conn:send("hello")
conn:send("\1\2\3", true)
for _ = 1, 50 do -- 等 on_close 回调 (最多 5 s)
    if closed then break end
    rt.sleep(100)
end
srv:close()
