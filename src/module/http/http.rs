use mlua::prelude::*;

use crate::module::LuaModule;

pub struct HttpModule;

impl LuaModule for HttpModule {
    const NAME: &'static str = "http";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        super::client::register(lua, &module)?;
        super::server::register(lua, &module)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
