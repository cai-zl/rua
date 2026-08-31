local mysql = require("mysql")

mysql.connect("mysql://root:123456@127.0.0.1:3306/demo")

local todos = mysql.query("select * from todo limit 10")
for i, v in ipairs(todos) do
    print(v["title"])
    print(v["content"])
end

local res = mysql.execute([[INSERT INTO todo (title, content) VALUES('hello','world')]])
-- 1
print(res)

-- 支持参数绑定, 防止SQL注入
local rows = mysql.query("select * from todo where id > ?", 1)
mysql.close()
