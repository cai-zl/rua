local command = require("command")

-- 同步执行: exec 等待退出并返回 stdout (out=true), 非零退出码报错
local out = command.exec("echo", true, "hello")
print(out)

-- 异步执行: spawn 立即返回, 输出继承当前终端 (out=true)
local runtime = require("runtime")
command.spawn("echo", true, "world")
runtime.ctrl_c()
