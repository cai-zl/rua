local str = require("str")

local s = "  hello, world  "
print(s)
local s1 = str.trim(s)
print(s1)

local s2 = "18"
local n = str.parse(s2)
print(type(n))

local s3 = "1,2,3,4,5"
local arr = str.split(s3, ",")
for i, v in ipairs(arr) do
    print(v)
end
