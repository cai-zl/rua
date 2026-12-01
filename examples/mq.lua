local mqtt = require("mqtt")
local mq = require("mq")
local rt = require("rt")
local util = require("util")

-- mq 是与具体消息中间件无关的入口: 连接的建立/关闭仍由后端模块 mqtt 负责,
-- mq.use(mqtt) 绑定 (必须已 connect) 后, publish / subscribe / unsubscribe 与 mqtt 同名同参; 绑定后永不回退
mqtt.init("test", "172.16.63.166", 31927, "admin", "admin@gdu")
mqtt.connect({ "foo", "bar" }, function(topic, payload)
    print(topic .. " -> " .. payload)
end)

mq.use(mqtt)

-- 运行中增删订阅 (重连后按当前订阅列表重新订阅)
mq.subscribe({ "baz" }, 1)
mq.unsubscribe({ "bar" })

for i = 1, 10, 1 do
    mq.publish("foo", "bar", { qos = 1, retain = true })
    util.sleep(100)
end
rt.wait_ctrl_c()

-- 断开由后端负责: 之后 mq.* 直接报错, 不回退
-- mqtt.close()
