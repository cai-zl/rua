local cache = require("cache")

-- 设置缓存
cache.set("foo", 1)
cache.set("bar", "hello")
cache.set("tmp", "x", 60000)  -- 第3个可选参数为 TTL(ms), 到期后 get/has 视作不存在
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


-- 判断key是否存在
if cache.has("foo") then
    -- 缓存key数量
    print("cache len: " .. cache.len())
    -- 所有key
    for i, k in ipairs(cache.keys()) do
        print(k)
    end
end
-- 清空缓存
cache.clear()
