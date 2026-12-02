local redis = require("redis")

-- 推荐优先用 cache (进程内, 无需服务); 需要跨进程共享/持久化时用 redis: 可单独使用, 也可作为 cache 的后端 (见文末 cache.use)

-- 连接: url 形如 redis://[:password@]host:port/db; 第2个可选参数为 key 前缀 (默认 "rua:"), keys/len/clear 只作用于该前缀
-- 断线后台自动重连 (之后的调用等待重连结果); 未 connect 就调用报 "redis not connected"
redis.connect("redis://127.0.0.1:6379/0")

-- 与 cache 模块同名同参: 从 cache 迁移只需把 require("cache") 换成 require("redis") 并加上 connect
-- 值按 JSON 存取 (table 也能存); 第3个可选参数为 TTL(ms)
redis.set("foo", 1)
redis.set("bar", "hello")
redis.set("tmp", "x", 60000)
-- 1
print(redis.get("foo"))
-- 删除
redis.del("bar")
-- nil
print(redis.get("bar"))

local obj = {}
obj["name"] = "tom"
obj["age"] = 19
-- table 原样往返
redis.set("obj", obj)
-- tom
print(redis.get("obj")["name"])

-- 判断key是否存在
if redis.has("foo") then
    -- 3
    print("redis len: " .. redis.len())
    -- 所有key (顺序未定义)
    for i, k in ipairs(redis.keys()) do
        print(k)
    end
end
-- 清空前缀内的所有 key
redis.clear()

-- 复用: 把 redis 模块传给 cache, cache 的底层就换成这同一个 redis 实例 (同前缀, 互相可见); 之后 connect / close 走 cache 或 redis 都行, 二者共享连接
local cache = require("cache")
cache.use(redis)
cache.set("via_cache", 1)
-- 1
print(redis.get("via_cache"))

cache.close()
