local cmd = require("cmd")

-- 同步执行: exec 等待退出并返回 stdout, 非零退出码报错
local out = cmd.exec("echo", "hello")
print(out)

-- 实时透传: run 等待退出, 子进程输出直接打到终端, 非零退出码报错
cmd.run("echo", "hello")

-- 结构化输出: output 返回 { code, stdout, stderr }, 非零退出码不报错
local r = cmd.output("echo", "world")
print(r.code, r.stdout, r.stderr)

-- 构造器: 累积参数 / cwd / env (叠加到当前环境), setter 链式返回自身, 可反复执行
local c = cmd.new("echo"):arg("built"):cwd("."):env({ LANG = "C" })
print(c:exec())
c:run()
print(c:output().stdout)

-- :args({...}) 整表追加参数 (叠加在已 arg 的参数之后)
local c2 = cmd.new("echo"):args({ "x", "y" })
print(c2:exec())  -- x y

-- 后台执行: spawn 立即返回句柄 (输出继承终端, 传 false 静默); 脚本结束时尚未退出的子进程会被终止
local h = c:spawn(false)
print(h:pid())
print(h:wait(5000))   -- 退出码 (非零不报错); 超时报错
print(h:exit_code())
h:kill()              -- 仍在运行则终止; 已退出则无操作

-- 兼容写法: cmd.spawn(程序, 是否继承输出, 参数...)
local rt = require("rt")
cmd.spawn("echo", true, "world")
rt.wait_ctrl_c()
