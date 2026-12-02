-- POST /api/todo  body: { title, done? } -> 201 + location (body schema 校验失败自动 400)
local http = require("http")
local store = require("handlers._store")

return {
    method = "post",
    path = "/api/todo",
    body = {
        title = { type = "string", min_len = 1, max_len = 100 },
        done = { type = "boolean", optional = true },
    },
    handler = function(req)
        local t = store.create(req.body.title, req.body.done or false)
        return http.json(t, 201, { location = "/api/todo/" .. t.id })
    end,
}
