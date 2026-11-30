-- ext.load 的样例模块文件: 必须 return 一个 table
local M = {}

function M.greet(name)
    return "hello, " .. name
end

return M
