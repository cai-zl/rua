local uri = require("uri")

-- 解析: scheme/host/port/path/query/fragment 可读写
local u = uri.parse("https://example.com:8443/a/b?x=1&x=2&y=%20z#frag")
print(u.scheme, u.host, u.port)
print(u.path, u.query, u.fragment)
u.path = "/c"
u:set_query_table({ a = 1, b = "x y", c = { 1, 2 } }) -- 键按字母序; 数组 -> 重复键
print(u:to_string())
print(u.query)
-- 重复键 -> 数组, 单值 -> 字符串
local q = uri.decode_query("a=1&a=2&b=x%20y")
print(q.a[1], q.a[2], q.b)
print(uri.encode_query({ a = 1, b = true }))
-- 相对引用按 base 解析; :join 从当前 URL 出发
print(uri.parse("/rel", "https://h.io/base/"):to_string())
print(uri.parse("https://h.io/a/b"):join("../c").path)
-- 组件级 percent 编解码 (空格 -> %20)
print(uri.encode("a b&c"))
print(uri.decode("a%20b%26c"))
