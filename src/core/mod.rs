pub mod context;
pub mod state;

/// anyhow 错误进 LuaResult 的统一出口: 消息带完整原因链 (`{:#}`)
/// 不能直接 `?` / `LuaError::from` / `e.to_string()`: mlua 的 From<anyhow::Error> 只保留最外层 context,
/// 原因全丢 (端口占用只剩 "http serve 0.0.0.0:80 failed"); 带 .context 的 anyhow 错误过 Lua 边界一律走这里
pub(crate) fn lua_err(err: anyhow::Error) -> mlua::Error {
    mlua::Error::RuntimeError(format!("{err:#}"))
}

/// 静态字符串 RuntimeError 的简写; 消息逐字保留
pub(crate) fn rt_err(msg: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::RuntimeError(msg.to_string())
}

#[cfg(any(feature = "std", feature = "http-server"))]
use mlua::prelude::{Lua, LuaResult, LuaTable, LuaValue};

/// form 编码 query -> table; 重复键合并为数组 (std/uri 与 http/server 共用)
#[cfg(any(feature = "std", feature = "http-server"))]
pub(crate) fn parse_query(lua: &Lua, s: &str) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    for (k, v) in form_urlencoded::parse(s.as_bytes()) {
        let k = k.into_owned();
        let v = v.into_owned();
        match t.raw_get::<LuaValue>(k.as_str())? {
            LuaValue::Nil => t.raw_set(k.as_str(), v)?,
            LuaValue::Table(arr) => arr.raw_set(arr.raw_len() as i64 + 1, v)?,
            prev => {
                let arr = lua.create_table()?;
                arr.raw_set(1_i64, prev)?;
                arr.raw_set(2_i64, v)?;
                t.raw_set(k.as_str(), arr)?;
            }
        }
    }
    Ok(t)
}
