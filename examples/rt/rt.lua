local rt = require("rt")

-- 定时执行函数或脚本, 复用 task 的 loop 调度
-- 1000ms执行一次函数, 第3个可选参数为超时(ms)
-- 返回任务句柄, 用 :stop() 停止; chunk 返回 false 也会结束
local handle = rt.schedule(function()
    print("foo")
end, 1000)

-- 停止定时任务
-- handle:stop()

-- 1000ms执行一次脚本
-- 注: 这里的脚本路径是相对于rua命令的
-- 注: 传路径的 schedule/execute/load_func 加载的是独立 chunk, 看不到本文件的 local; 要用上方的变量就传 function
rt.schedule("./examples/rt/context_script.lua", 1000)

-- 仅执行一次函数
rt.execute(function()
    print("bar")
end)

-- 仅执行一次脚本
rt.execute("./examples/rt/context_script.lua")

-- 将脚本加载成函数
-- 注: 脚本必须返回函数
local f = rt.load_func("./examples/rt/context_script.lua")
f()

-- 注册后台错误钩子: task/schedule/mqtt/cmd 的后台失败会回调 handler(source, err)
-- rt.on_error(function(source, err)
--     print("background error [" .. source .. "]: " .. err)
-- end)

-- 休眠(毫秒): 异步等待, 期间其他 spawn / handler 照常运行
rt.sleep(10)

-- 并发执行再汇总: spawn 立即返回句柄, fn 在后台运行; :wait 返回 fn 的返回值 (可选超时 ms), :stop 中止
local a = rt.spawn(function() rt.sleep(100) return "a" end)
local b = rt.spawn(function() rt.sleep(100) return "b" end)
print(a:wait(), b:wait())

-- 第2个可选参数为传给 fn 的 args 表
local c = rt.spawn(function(args) return "hi " .. args.name end, { name = "tom" })
print(c:wait())  -- hi tom

-- 退出前清理 (注册倒序), 在 mqtt 断开 / 连接池关闭之前执行
-- rt.on_shutdown(function() print("bye") end)
-- 以退出码结束: 先跑 on_shutdown 与资源关闭; 不要用 os.exit (跳过这些)
-- rt.exit(0)
-- 等待 ctrl+c 信号结束; Unix 下 SIGTERM 同样结束等待
rt.wait_ctrl_c()
