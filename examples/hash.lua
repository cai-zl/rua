local hash = require("hash")

-- 小写十六进制输出, 入参二进制安全
print(hash.md5("abc"))
print(hash.sha1("abc"))
print(hash.sha256("abc"))
print(hash.sha512("abc"))
print(hash.hmac_sha1("key", "abc"))
print(hash.hmac_sha256("key", "abc"))
