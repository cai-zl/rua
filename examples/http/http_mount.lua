-- 单文件 handler 形态示例: 一个 handler 一个 .lua 文件, 文件 return 路由表
-- { method, path, handler, [params/query/body] }。
-- r:mount(dir) 递归挂载目录 (r:mount("x.lua") 单文件; r:add(route) 逐个登记路由表),
-- 与内联写法 r:get(...) 可混用; `_`/`.` 开头的文件不挂载 (共享模块放 _xxx.lua 由 require 引用)。
-- 须在仓库根目录运行 (挂载路径相对当前工作目录):
--   cargo run --features http-server -- lua examples/http/http_mount.lua  (监听 http://127.0.0.1:8080, Ctrl-C 退出)
local http = require("http")
local rt = require("rt")

local r = http.router()
r:get("/api/ping", function() return "pong" end) -- 内联写法照常可用
print(r:mount("examples/http/handlers") .. " handlers mounted")
print("listening on " .. http.serve("127.0.0.1:8080", r):addr())
rt.wait_ctrl_c()
