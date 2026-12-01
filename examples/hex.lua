local hex = require("hex")

print(hex.encode("abc")) -- 616263
print(hex.decode("616263")) -- abc
print(#hex.decode("FF00")) -- 2 (二进制原样返回)
