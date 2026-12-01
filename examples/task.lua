local task      = require("task")
local rt   = require("rt")
local util = require("util")

-- 所有类型的任务都可自由选择是否传递参数
-- once 任务用 :run() 立即执行; loop/delay 任务用 :start() 启动后台调度, :stop() 停止

-- task.new 第4个可选参数为 handler 超时(ms), 仅对 loop/delay/cron 后台执行生效
-- 超时会中断本次执行并上报 rt.on_error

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
loop_task:start({ name = "tom" })

-- 运行延时任务
local delay_task = task.new("delay", function(args)
    print("delay task args: " .. args["name"])
    -- 继续任务
    return true
    -- 结束任务
    -- return false
end, 5000)
-- 延时执行一次
delay_task:start({ name = "tom" })
-- 延时执行十次, 通过return false结束执行
-- 注: 只有延时任务支持repeat_run函数, 且继续任务必须return true, 否则只会运行一次
delay_task:repeat_run(10, { name = "tom" })

-- 循环/延时任务可通过stop提前停止
-- loop_task:stop()

-- cron 任务: 第3个参数为表达式, 5 段 (分 时 日 月 周) 或 6 段 (秒 分 时 日 月 周), 按本地时间; 错过的时刻不补跑
local cron_task = task.new("cron", function() print("cron task") end, "0 3 * * *")
-- cron_task:start()

-- 函数可直接使用上面逻辑里的 local (标准 Lua 闭包, 引用捕获): 后台任务改的就是主 chunk 的那个变量
local hits = 0
task.new("loop", function()
    hits = hits + 1
    return hits < 3 -- 跑满 3 次自动结束
end, 100):start()
util.sleep(500)
print("hits:", hits) -- 输出 hits: 3

rt.wait_ctrl_c()
