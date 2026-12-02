local ext = require("ext")

-- 注册 table: 之后 require(name) 即返回该 table
ext.register("greet", { hello = function(n) return "hi " .. n end })
local greet = require("greet")
print(greet.hello("lua"))

-- 从文件注册 (文件 return 一个 table); reload 重新执行文件并覆盖 package.loaded, 新 require 拿到新表
ext.load("hello", "examples/rt/ext/hello.lua")
local hello = require("hello")
print(hello.greet("rua"))
ext.reload("hello")

-- 查询与注销: list 按注册顺序; unregister 后 require 报 module not found
print(ext.has("hello"), table.concat(ext.list(), ","))
ext.unregister("greet")

-- 保护: 内置名与重复注册都报错
-- ext.register("log", {})               -- module `log` is a built-in module
-- ext.load("hello", "examples/rt/ext/hello.lua")  -- module `hello` is already registered
