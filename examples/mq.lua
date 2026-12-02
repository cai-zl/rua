local mq = require("mq")
local rt = require("rt")

-- mq 是与具体消息中间件无关的入口: mq.use(mqtt) 绑定后 init / connect / publish / subscribe / unsubscribe / close 与 mqtt 同名同参
-- (mqtt 模块仍可单独使用, 二者共享同一连接); 绑定后永不回退, close 后 mq.* 直接报错
mq.use(require("mqtt"))
mq.init("test", "172.16.63.166", 31927, "admin", "admin@gdu")
mq.connect({ "foo", "bar" }, function(topic, payload)
    print(topic .. " -> " .. payload)
end)

-- 运行中增删订阅 (重连后按当前订阅列表重新订阅)
mq.subscribe({ "baz" }, 1)
mq.unsubscribe({ "bar" })

for i = 1, 10, 1 do
    mq.publish("foo", "bar", { qos = 1, retain = true })
    rt.sleep(100)
end
rt.wait_ctrl_c()

-- 断开连接并停止收发: 之后 mq.* 直接报错, 不回退
-- mq.close()
