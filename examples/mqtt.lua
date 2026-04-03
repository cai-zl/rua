local mqtt = require("mqtt")
local context = require("context")
local util = require("util")

mqtt.init("test", "172.16.63.166", 31927, "admin", "admin@gdu")
mqtt.connect({ "foo", "bar" }, function(topic, payload)
    print(topic .. " -> " .. payload)
end)

for i = 1, 10, 1 do
    mqtt.send("foo", "bar")
    util.sleep(100)
end
for i = 1, 10, 1 do
    mqtt.send("bar", "foo")
    util.sleep(100)
end
context.ctrl_c()
