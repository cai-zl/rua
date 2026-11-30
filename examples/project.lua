local project = require("project")

-- 依赖只能是用内置模块, 必须先声明再 require; `rua add <module>` 可追加声明
project.dep("cmd")
local cmd = require("cmd")

-- 声明任务: project.task(name, fn, desc); args 为 `rua run <task>` 之后的参数 (1 基数组)
-- 同名任务后定义覆盖; 不带任务名时执行 default
project.task("build", function()
    cmd.run("cargo", "build", "--release")
end, "编译 release 版")

project.task("default", function(args)
    cmd.run("cargo", "run", table.unpack(args))
end, "带参数运行")
