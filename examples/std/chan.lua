local chan = require("chan")
local rt = require("rt")

-- 生产者 (后台任务) -> 有界队列 -> 消费者; :send 满时等待, :recv 空时等待, 关闭且排空后 recv 返回 nil
local q = chan.new(8)
local producer = rt.spawn(function()
    for i = 1, 3 do
        q:send(i)
    end
    q:close()
end)

while true do
    local v = q:recv()
    if v == nil then break end
    print("recv", v)
end
producer:wait()
