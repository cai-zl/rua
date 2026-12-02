local base64 = require("base64")

-- 标准字母表, 带填充 (默认); 入出参二进制安全
local s = base64.encode("hello rua")
print(s)
print(base64.decode(s))

-- URL-safe (字母 - _), 不填充: JWT / 签名场景
local t = base64.encode("\xfb\xff", true, false)
print(t) -- -_8
print(#base64.decode(t, true)) -- 2 (原样返回 2 字节)

-- 解码兼容带/不带填充
print(base64.decode("aGVsbG8")) -- hello
