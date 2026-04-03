local cache = require("cache")

-- 设置缓存
cache.set("foo", 1)
cache.set("bar", "hello")
-- 1
print(cache.get("foo"))
-- 删除缓存
cache.del("bar")
-- nil
print(cache.get("bar"))

local obj = {}
obj["name"] = "tom"
obj["age"] = 19
-- 缓存table
cache.set("obj", obj)
-- tom
print(cache.get("obj")["name"])

