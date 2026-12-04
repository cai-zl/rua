-- 接口代理路由: /api 下全部方法 (含 WebSocket 升级) 流式转发到 proxy 指向的后端 (路径剥掉 /api 后拼接), 由 http_proxy.lua 按文件挂载。
-- 下划线开头: r:mount 目录时跳过, 不影响 http_mount.lua 示例。
return {
    path = "/api",
    proxy = "http://127.0.0.1:8081",
}
