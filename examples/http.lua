local http = require("http")
local serde = require("serde")

-- GET, 第2个可选参数为 query 表 (自动 URL 编码); res.bytes 为原始响应体 (二进制安全), res.text 为 UTF-8 文本
local res = http.get("https://httpbin.org/get", { q = "x y" })
print(res.status_code)
print(res.status_msg)
print(res.text)

-- POST json
local res = http.post_json("https://httpbin.org/post", { name = "tom" })
print(res.status_code)

-- POST form
local res = http.post_form("https://httpbin.org/post", { name = "tom" })
print(res.status_code)

-- 通用请求, 可指定method/query/headers/body
local res = http.request({
    url = "https://httpbin.org/headers",
    method = "GET",
    headers = { ["X-Token"] = "abc" },
    query = { page = 1 }, -- query 表, 自动 URL 编码
    -- timeout_ms = 5000, -- 单次请求超时(ms), 覆盖全局默认
})
-- 响应头名统一为小写
print(res.headers["content-type"][1])
local data = serde.from_json(res.text)
print(data["headers"]["X-Token"])

-- multipart表单
local form = http.multipart()
form:text("field", "value")
form:file("file", "./examples/foo/foo.tar.gz1")
local res = form:send("https://httpbin.org/post")
print(res.status_code)

-- 下载文件(流式写入)
-- http.download("https://example.com/a.tar.gz", "./a.tar.gz")

-- 内嵌 HTTP 服务器: 路由对象按方法+路径注册 handler, serve 返回句柄 (srv:addr() / srv:close())
local r = http.router()
r:get("/api/hello/{name}", function(req) return "hello " .. req.params.name end) -- {*rest} 匹配多段尾部
r:post("/api/echo", function(req) return { status = 201, body = req.body } end)
r:put("/api/put", function(req) return "put ok" end) -- 同样支持 patch/delete/head/all
local srv = http.serve("127.0.0.1:8080", r, { static_dir = "./examples" }) -- 未命中路由时回退静态文件/SPA index.html (spa = false 关闭 SPA 回落)
print(srv:addr())
-- 旧写法 (单个 catch-all handler) 仍可用:
-- local addr = http.serve("127.0.0.1:8080", function(req) return "pong " .. req.method end)
