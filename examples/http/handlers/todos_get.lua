-- GET /api/todos -> 全部 todo (JSON 数组)
local http = require("http")
local store = require("handlers._store")

return {
    method = "get",
    path = "/api/todos",
    handler = function()
        return http.json(store.list())
    end,
}
