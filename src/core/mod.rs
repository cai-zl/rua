pub mod context;
pub mod state;

/// anyhow 错误进 LuaResult 的统一出口: 消息带完整原因链 (`{:#}`)
/// 不能直接 `?` / `LuaError::from` / `e.to_string()`: mlua 的 From<anyhow::Error> 只保留最外层 context,
/// 原因全丢 (端口占用只剩 "http serve 0.0.0.0:80 failed"); 带 .context 的 anyhow 错误过 Lua 边界一律走这里
pub(crate) fn lua_err(err: anyhow::Error) -> mlua::Error {
    mlua::Error::RuntimeError(format!("{err:#}"))
}
