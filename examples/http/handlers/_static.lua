-- 本地静态目录路由: 未命中路由的路径在目录里按文件返回, 路径为 "" (整站) 或 "/" 时回目录的 index.html。
-- 下划线开头: r:mount 目录时跳过, 不影响 http_mount.lua 示例。
return {
    path = "",
    static = "./examples/http",
}
