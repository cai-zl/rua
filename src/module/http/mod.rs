//! HTTP: 客户端 (client, reqwest) + 服务端 (server, hyper) + 反向代理 (proxy, 两者都开); feature http-client / http-server 各带一半, umbrella http = 两者

#![allow(
    clippy::module_inception,
    reason = "the group's http.rs file shares the directory name (Module Layout Rules rule 2)"
)]
#[cfg(feature = "http-client")]
pub(crate) mod client;

#[cfg(feature = "http-server")]
use mlua::prelude::*;

/// 标准响应表 { status, [headers], body }: headers 为固定键值对 (空切片 = 不设 headers 键);
/// 额外字段 (errors 等) 由调用方调用后 raw_set 追加; 键序 status→headers→body
#[cfg(feature = "http-server")]
pub(crate) fn resp_table(
    lua: &Lua,
    status: u16,
    headers: &[(&str, &str)],
    body: impl IntoLua,
) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    t.raw_set("status", status)?;
    if !headers.is_empty() {
        let hs = lua.create_table()?;
        for (k, v) in headers {
            hs.raw_set(*k, *v)?;
        }
        t.raw_set("headers", hs)?;
    }
    t.raw_set("body", body)?;
    Ok(t)
}

pub(crate) mod http;
#[cfg(all(feature = "http-client", feature = "http-server"))]
pub(crate) mod proxy;
#[cfg(feature = "http-server")]
pub(crate) mod server;
#[cfg(feature = "http-server")]
pub(crate) mod validate;
