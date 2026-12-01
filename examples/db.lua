local db = require("db")

-- db 是与具体数据库无关的入口: 底层用 mysql / sqlite / pgsql 任一模块 (先 connect 再传入), 绑定后 db.* 与后端同名同参
-- 未绑定时报 "db not bound"; 绑定后永不回退, 后端 close() 后 db.* 直接报错
local sqlite = require("sqlite")
sqlite.connect("sqlite::memory:")
db.use(sqlite)

db.execute("create table t (id integer primary key, name text)")
-- insert 返回 last-insert-id (pgsql 下为 nil, 用 query("insert ... returning id") 取主键)
print(db.insert("insert into t (name) values(?)", "tom"))  -- 1
db.execute("insert into t (name) values(?)", "jerry")
for _, r in ipairs(db.query("select * from t order by id")) do
    print(r.id, r.name)  -- 1 tom / 2 jerry
end
print(db.transaction(function(conn)
    conn:execute("update t set name = ? where id = ?", "cat", 2)
    -- 事务内同样可用 conn:query / conn:insert (insert 返回 last-insert-id)
    print(conn:query("select name from t where id = ?", 2)[1].name)  -- cat
    return true  -- 提交
end))  -- true
print(db.query("select name from t where id = ?", 2)[1].name)  -- cat

sqlite.close()
-- 后端关闭后 db 调用报错, 不回退
print(pcall(db.query, "select 1"))  -- false ...sqlite not connected
