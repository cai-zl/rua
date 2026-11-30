local http = require("http")
local serde = require("serde")

-- GET
local res = http.get("https://httpbin.org/get")
print(res.status_code)
print(res.text)

-- POST json
local res = http.post_json("https://httpbin.org/post", { name = "tom" })
print(res.status_code)

-- POST form
local res = http.post_form("https://httpbin.org/post", { name = "tom" })
print(res.status_code)

-- 通用请求, 可指定method/headers/body
local res = http.request({
    url = "https://httpbin.org/headers",
    method = "GET",
    headers = { ["X-Token"] = "abc" },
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
