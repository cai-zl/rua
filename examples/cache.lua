local cache = require("cache")

-- cache 为推荐优先使用的 KV (进程内, 无需服务); 需要跨进程共享时无缝切到 redis (复用 redis 模块的同一实例): cache.use(redis) 后 connect / close 也走 cache, 以下 cache.* 调用一行不改, 全部走 redis (值 JSON 存取, table 也能存; 原本地条目不再可见)
-- cache.use(require("redis"))
-- cache.connect("redis://127.0.0.1:6379/0")  -- 第2个可选参数为 key 前缀 (默认 "rua:"), cache 与 redis 共用这一命名空间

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
