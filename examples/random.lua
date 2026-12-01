local random = require("random")

print(#random.bytes(16)) -- 16 字节二进制串
print(random.int(10)) -- [0, 10]
print(random.int(5, 10)) -- [5, 10]
print(random.string(32)) -- 默认字母表 A-Za-z0-9
print(random.string(8, "0123456789abcdef"))
print(random.uuid()) -- uuid v4
