local mqtt = require("mqtt")
local rt = require("rt")
local util = require("util")

-- 注意: payload 按 UTF-8 文本处理, 非 UTF-8 字节会被替换为 U+FFFD
-- mqtt.init 第6个可选参数为 QoS: 0=至多一次 1=至少一次 2=恰好一次 (默认 0), 第7个为 tls (true 时走 TLS, 如 8883 端口)
-- mqtt.init("test", "172.16.63.166", 31927, "admin", "admin@gdu", 1)
mqtt.init("test", "172.16.63.166", 31927, "admin", "admin@gdu")
-- 断线自动重连: 连接失败经 rt.on_error 上报 (source = "mqtt"), 每 2s 重试, 连上后自动重新订阅
mqtt.connect({ "foo", "bar" }, function(topic, payload)
    print(topic .. " -> " .. payload)
end)

-- 运行中增删订阅 (重连后按当前订阅列表重新订阅)
mqtt.subscribe({ "baz" }, 1)
mqtt.unsubscribe({ "bar" })

for i = 1, 10, 1 do
    mqtt.publish("foo", "bar", { qos = 1, retain = true })
    util.sleep(100)
end
for i = 1, 10, 1 do
    mqtt.publish("bar", "foo")
    util.sleep(100)
end
rt.wait_ctrl_c()

-- 断开连接并停止收发
-- mqtt.close()
