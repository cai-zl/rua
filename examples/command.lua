local command = require("command")

-- 同步执行
command.exec("ffmpeg", true, "--help")

-- 异步执行
local context = require("context")
command.spawn("ffmpeg", true, "--help")
context.ctrl_c()