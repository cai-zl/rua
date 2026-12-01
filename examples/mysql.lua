local mysql = require("mysql")

mysql.connect("mysql://root:123456@127.0.0.1:3306/demo")

local todos = mysql.query("select * from todo limit 10")
for i, v in ipairs(todos) do
    print(v["title"])
    print(v["content"])
end

-- insert 返回 last_insert_id (execute 只返回受影响行数)
local new_id = mysql.insert("insert into todo (title, content) values(?, ?)", "hello", "world")
print(new_id)

-- 支持参数绑定, 防止SQL注入
local rows = mysql.query("select * from todo where id > ?", 1)

-- 事务: 回调收到独占连接 conn, 返回 false 回滚, 其余提交; 回调报错自动回滚
-- mysql.transaction(function(conn)
--     conn:execute("insert into todo (title, content) values('t1','c1')")
--     -- conn:insert(...) 同样返回 last_insert_id
--     local rows = conn:query("select * from todo where title = ?", "t1")
--     if #rows == 0 then
--         return false -- 回滚
--     end
--     return true -- 提交
-- end)

mysql.close()
