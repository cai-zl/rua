-- GET /api/todo/{id} -> 单个 todo, 未命中 404 (params schema 校验失败自动 400)
local http = require("http")
local store = require("handlers._store")

return {
    method = "get",
    path = "/api/todo/{id}",
    params = { id = { type = "integer" } },
    handler = function(req)
        local t = store.get(req.params.id)
        if not t then return nil end -- 404
        return http.json(t)
    end,
}
