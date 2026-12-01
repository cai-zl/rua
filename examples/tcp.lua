local tcp = require("tcp")

-- 后台 accept, 每个连接一个协程跑 handler(conn); handler 返回即关闭该连接; 脚本结束时服务随之关闭
-- 常驻服务: 去掉末尾的 close, 改为 rt.wait_ctrl_c()
local srv = tcp.listen("127.0.0.1:0", function(conn)
    print("client from " .. conn:peer_addr())
    while true do
        local line = conn:read_line(5000) -- 读可带 timeout_ms, 超时报错; nil 为对端关闭
        if line == nil then break end
        conn:write("echo: " .. line .. "\n")
    end
end)
print("listening on " .. srv:addr())

local c = tcp.connect(srv:addr()) -- 可选第 2 参 timeout_ms
c:write("hello\nworld\n")
print(c:read_exact(12))           -- 恰好 n 字节: "echo: hello\n"
print(c:read_line())              -- echo: world
c:write("ping\n")
print(c:read(5))      -- 最多 n 字节 (不保证读满): "echo:"
print(c:read_line())  -- " ping" (清掉剩余)
c:close()                         -- 对端 read_line 读到 nil, handler 返回
srv:close()
