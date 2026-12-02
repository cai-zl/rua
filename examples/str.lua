local str = require("str")

local s = "  hello, world  "
print(s)
local s1 = str.trim(s)
print(s1)

local s3 = "1,2,3,4,5"
local arr = str.split(s3, ",")
for i, v in ipairs(arr) do
    print(v)
end

-- 前后缀判断
print(str.starts_with("hello.lua", "hello"))
print(str.ends_with("hello.lua", ".lua"))
-- 包含子串判断 (纯文本, 非 Lua 模式; % 在 Lua 模式里是魔法字符, 这里当普通字符)
print(str.contains("hello, world", "world"))
print(str.contains("100%", "%"))
-- 文本替换 (全部替换, 非模式; from 为空报错)
print(str.replace("a-b-c", "-", "+"))
-- 只去左边/右边空白
print(str.trim_start(s) .. "|")
print("|" .. str.trim_end(s))
