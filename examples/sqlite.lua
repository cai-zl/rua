local sqlite = require("sqlite")

-- 连接: sqlite://路径 (相对 cwd; 文件不存在时加 ?mode=rwc 创建), 内存库 sqlite::memory:
sqlite.connect("sqlite::memory:")

sqlite.execute("create table todo (id integer primary key autoincrement, title text, content text, done integer)")

-- insert 返回 last_insert_rowid
print(sqlite.insert("insert into todo (title, content) values(?, ?)", "hello", "world"))  -- 1
-- 参数绑定防注入; NULL 字段读出为 nil
local rows = sqlite.query("select * from todo where id > ?", 0)
print(#rows, rows[1].title, rows[1].done)  -- 1 hello nil
-- execute 返回受影响行数
print(sqlite.execute("update todo set done = ? where id = ?", 1, 1))  -- 1
-- 事务: 回调收到独占 conn, 返回 false 回滚
print(sqlite.transaction(function(conn)
    conn:execute("insert into todo (title) values(?)", "t2")
    return false
end))  -- false
print(sqlite.query("select count(*) as n from todo")[1].n)  -- 1

sqlite.close()
