-- 内存 todo 存储, 被本目录各 handler 共享。
-- 下划线开头不被 http.router():mount 当作 handler, 由各 handler require("handlers._store") 引用
-- (package.loaded 缓存, 全进程一份)。
local M = { next_id = 1, todos = {} }

function M.create(title, done)
    local t = { id = M.next_id, title = title, done = done }
    M.next_id = M.next_id + 1
    M.todos[t.id] = t
    return t
end

function M.get(id)
    return M.todos[id]
end

function M.list()
    local list = {}
    for _, t in pairs(M.todos) do list[#list + 1] = t end
    table.sort(list, function(a, b) return a.id < b.id end)
    return list
end

return M
