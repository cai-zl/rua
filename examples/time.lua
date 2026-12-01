local time = require("time")

-- 毫秒时间戳
print(time.timestamp_ms())

-- 当前本地时间 YYYY-MM-DD HH:MM:SS
print(time.now())

-- 时间格式化与解析 (本地时间; fmt 缺省 "%Y-%m-%d %H:%M:%S")
print(time.format(0, "%Y/%m/%d %H:%M:%S"))
print(time.parse("2026-01-02 03:04:05"))
