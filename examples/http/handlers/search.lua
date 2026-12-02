-- GET /api/search?q=...&page=? -> query schema 校验 + 默认值
local http = require("http")

return {
    method = "get",
    path = "/api/search",
    query = {
        q = { type = "string", min_len = 1 },
        page = { type = "integer", optional = true, default = 1, min = 1 },
    },
    handler = function(req)
        return http.json({ q = req.query.q, page = req.query.page })
    end,
}
