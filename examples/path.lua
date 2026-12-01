local path = require("path")

print(path.join("a", "b/c")) -- a/b/c (Windows 为 a\b\c)
print(path.basename("/x/y.tar.gz")) -- y.tar.gz
print(path.dirname("/x/y")) -- /x
print(path.extname("/x/y.tar.gz")) -- gz
print(path.normalize("a/./b/../c")) -- a/c
print(path.normalize("a/../../b")) -- ../b
print(path.is_abs("/x"), path.is_abs("x/y")) -- true false (Unix)
