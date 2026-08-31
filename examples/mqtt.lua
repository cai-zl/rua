local mqtt = require("mqtt")
local runtime = require("runtime")
local util = require("util")

mqtt.init("test", "172.16.63.166", 31927, "admin", "admin@gdu")
mqtt.connect({ "foo", "bar" }, function(topic, payload)
    print(topic .. " -> " .. payload)
end)

for i = 1, 10, 1 do
    mqtt.publish("foo", "bar")
    util.sleep(100)
end
for i = 1, 10, 1 do
    mqtt.publish("bar", "foo")
    util.sleep(100)
end
runtime.ctrl_c()

-- 断开连接并停止收发
-- mqtt.close()
