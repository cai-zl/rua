local log = require("log")

log.info("info")
log.debug("debug")
log.warn("warn")
log.error("error")

-- 任意个数、任意类型参数, 以空格拼接; table 输出为 JSON
log.info("user", 1, true, { name = "x", tags = { "a", "b" } })

-- 级别过滤: trace < debug < info < warn < error, 低于阈值的日志不输出; 默认 trace 即全部输出
log.trace("trace")
log.set_level("warn")
assert(log.get_level() == "warn")
log.info("filtered out")
log.warn("visible")
log.set_level("trace")

-- 时间格式: chrono strftime 写法, 默认 "%Y-%m-%d %H:%M:%S" (同 time.now()); 传 nil 恢复默认
log.set_time_format("%Y/%m/%d %H:%M:%S")
log.info("custom time format")
log.set_time_format(nil)

-- 同时追加无颜色的日志行到文件 (已存在则追加); 传 nil 关闭
log.set_file("run.log")

-- 命名 logger: 行内带 [http] 前缀, 可单独设级别, nil 恢复跟随全局级别
local http = log.new("http")
http:info("GET /api")
http:set_level("error")
http:error("logger error")
http:warn("filtered out")
http:set_level(nil)
