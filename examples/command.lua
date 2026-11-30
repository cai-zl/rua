local command = require("command")

-- 同步执行: exec 等待退出并返回 stdout, 非零退出码报错
local out = command.exec("echo", "hello")
print(out)

-- 异步执行: spawn 立即返回, 输出继承当前终端 (out=true)
local runtime = require("runtime")
command.spawn("echo", true, "world")
runtime.wait_ctrl_c()
