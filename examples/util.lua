local util = require("util")

-- 休眠(毫秒)
util.sleep(10)

-- uuid v4
print(util.uuid())

-- 毫秒时间戳
print(util.timestamp_ms())

-- 当前本地时间 YYYY-MM-DD HH:MM:SS
print(util.now())

-- 环境变量
util.set_env("RUA_DEMO", "hello")
print(util.get_env("RUA_DEMO"))
print(util.get_env("RUA_NOT_EXIST"))

-- 时间格式化与解析 (本地时间; fmt 缺省 "%Y-%m-%d %H:%M:%S")
print(util.format_time(0, "%Y/%m/%d %H:%M:%S"))
print(util.parse_time("2026-01-02 03:04:05"))

-- 当前工作目录
print(util.cwd())
