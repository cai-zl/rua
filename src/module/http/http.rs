use mlua::prelude::*;

use crate::module::LuaModule;

pub struct HttpModule;

impl LuaModule for HttpModule {
    const NAME: &'static str = "http";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        #[cfg(feature = "http-client")]
        super::client::register(lua, &module)?;
        #[cfg(feature = "http-server")]
        super::server::register(lua, &module)?;
        #[cfg(all(feature = "http-client", feature = "http-server"))]
        super::proxy::register(lua, &module)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
