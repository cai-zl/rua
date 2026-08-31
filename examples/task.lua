local task      = require("task")
local runtime   = require("runtime")

-- 所有类型的任务都可自由选择是否传递参数

-- 运行单次任务
local once_task = task.new("once", function()
    print("once task")
end)
-- 可重复运行
once_task:run()
once_task:run()

-- 带参数运行
local once_task_args = task.new("once", function(args)
    print("once task args: " .. args["name"])
end)
once_task_args:run({ name = "tom" })
once_task_args:run({ name = "tom" })

-- 运行循环任务, 通过return false结束执行
-- 注: 继续任务必须return true, 否则只会运行一次
local loop_task = task.new("loop", function(args)
    print("loop task args: " .. args["name"])
    -- 继续任务
    return true
    -- 结束任务
    -- return false
end, 1000)
loop_task:run({ name = "tom" })

-- 运行延时任务
local delay_task = task.new("delay", function(args)
    print("delay task args: " .. args["name"])
    -- 继续任务
    return true
    -- 结束任务
    -- return false
end, 5000)
-- 延时执行一次
delay_task:run({ name = "tom" })
-- 延时执行十次, 通过return false结束执行
-- 注: 只有延时任务支持repeat_run函数, 且继续任务必须return true, 否则只会运行一次
delay_task:repeat_run(10, { name = "tom" })

-- 循环/延时任务可通过stop提前停止
-- loop_task:stop()

runtime.ctrl_c()
