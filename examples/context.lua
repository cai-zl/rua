local context = require("context")

-- 在单独的线程中定时执行脚本或函数
-- 1000ms执行一次函数
-- 返回值可用于停止定时任务
local stop = context.scheduled(function()
    print("foo")
end, 1000)

-- 停止定时任务
-- stop()

-- 1000ms执行一次脚本
-- 注: 这里的脚本路径是相对于rua命令的
context.scheduled("./examples/context_script.lua", 1000)

-- 仅执行一次函数
context.execute(function()
    print("bar")
end)

-- 仅执行一次脚本
context.execute("./examples/context_script.lua")

-- 将脚本加载成函数
-- 注: 脚本必须返回函数
local f = context.load_func("./examples/context_script.lua")
f()

-- 等待 ctrl+c 信号结束
context.ctrl_c()
