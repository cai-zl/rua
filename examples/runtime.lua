local runtime = require("runtime")

-- 定时执行函数或脚本, 复用 task 的 loop 调度
-- 1000ms执行一次函数, 第3个可选参数为超时(ms)
-- 返回任务句柄, 用 :stop() 停止; chunk 返回 false 也会结束
local handle = runtime.schedule(function()
    print("foo")
end, 1000)

-- 停止定时任务
-- handle:stop()

-- 1000ms执行一次脚本
-- 注: 这里的脚本路径是相对于rua命令的
runtime.schedule("./examples/context_script.lua", 1000)

-- 仅执行一次函数
runtime.execute(function()
    print("bar")
end)

-- 仅执行一次脚本
runtime.execute("./examples/context_script.lua")

-- 将脚本加载成函数
-- 注: 脚本必须返回函数
local f = runtime.load_func("./examples/context_script.lua")
f()

-- 注册后台错误钩子: task/schedule/mqtt/command 的后台失败会回调 handler(source, err)
-- runtime.on_error(function(source, err)
--     print("background error [" .. source .. "]: " .. err)
-- end)

-- 等待 ctrl+c 信号结束
runtime.wait_ctrl_c()
