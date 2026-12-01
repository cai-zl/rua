//! HTTP: 客户端 (client, reqwest) + 服务端 (server, hyper)

pub(crate) mod client;
pub(crate) mod server;

use mlua::prelude::*;

use crate::module::LuaModule;

pub struct HttpModule;

impl LuaModule for HttpModule {
    const NAME: &'static str = "http";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        client::register(lua, &module)?;
        server::register(lua, &module)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
