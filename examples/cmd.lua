local cmd = require("cmd")

-- 同步执行: exec 等待退出并返回 stdout, 非零退出码报错
local out = cmd.exec("echo", "hello")
print(out)

-- 实时透传: run 等待退出, 子进程输出直接打到终端, 非零退出码报错
cmd.run("echo", "hello")

-- 异步执行: spawn 立即返回, 输出继承当前终端 (out=true)
local rt = require("rt")
cmd.spawn("echo", true, "world")
rt.wait_ctrl_c()
