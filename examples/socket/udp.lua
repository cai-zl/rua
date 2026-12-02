local udp = require("udp")

-- bind(addr?) -> socket, 缺省 "0.0.0.0:0" 取临时端口; :local_addr() 取实际地址
local server = udp.bind("127.0.0.1:0")
local client = udp.bind("127.0.0.1:0")

client:send_to("ping", server:local_addr()) -- 返回字节数

-- recvfrom(size?, timeout_ms?) -> data, 对端地址; size 默认 65535, 更小时超出部分截断; 超时报错
local data, from = server:recvfrom()
print(data, from)
server:send_to("pong", from)
print(client:recvfrom(65535, 1000))

client:close()
server:close()
