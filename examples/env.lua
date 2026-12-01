local env = require("env")

-- 环境变量
env.set("RUA_DEMO", "hello")
print(env.get("RUA_DEMO"))
print(env.get("RUA_NOT_EXIST"))

-- 当前工作目录
print(env.cwd())
