local pgsql = require("pgsql")

-- 连接: postgres://user:pass@host:5432/db (pgsql:// 同样可用)
pgsql.connect("postgres://root:123456@127.0.0.1:5432/demo")

pgsql.execute("drop table if exists todo")
pgsql.execute("create table todo (id serial primary key, title text, done boolean default false, tags jsonb)")

-- 占位符统一写 ? (内部转成 $1..$n); 字符串参数进 jsonb/日期等类型列要显式 ?::jsonb (PG 不做隐式转换)
-- insert 返回 nil (PG 无 last_insert_id), 要主键用 returning
print(pgsql.insert("insert into todo (title, tags) values(?, ?::jsonb)", "hello", '{"k": [1, 2]}'))  -- nil
local id = pgsql.query("insert into todo (title) values(?) returning id", "world")[1].id
print(id)  -- 2
for _, r in ipairs(pgsql.query("select * from todo where id >= ? order by id", 1)) do
    -- 1 hello false 2 / 2 world false nil
    print(r.id, r.title, r.done, r.tags and #r.tags.k or nil)
end
-- 事务: 返回 true 提交
print(pgsql.transaction(function(conn)
    conn:execute("update todo set done = ? where id = ?", true, id)
    return true
end))  -- true
print(pgsql.query("select title from todo where done = ?", true)[1].title)  -- world

pgsql.close()
