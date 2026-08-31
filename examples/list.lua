local list = require("list")

local lst = list.new()
lst:push("a")
lst:push("b")
lst:push("c")

-- 下标从1开始, 与Lua一致
print(lst:get(1))
print(lst:len())

-- 插入/修改/删除
lst:insert(2, "x")
print(lst:get(2))
lst:set(2, "y")
print(lst:get(2))
print(lst:remove(2))

-- 弹出末尾元素
print(lst:pop())
print(lst:len())

-- 转为Lua table
for i, v in ipairs(lst:to_table()) do
    print(i .. " = " .. v)
end

-- 清空
lst:clear()
print(lst:len())
