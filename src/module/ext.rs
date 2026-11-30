use mlua::prelude::*;

use crate::module::LuaModule;

pub struct ExtModule;

impl ExtModule {
    pub fn register(lua: &Lua, (name, module): (String, LuaTable)) -> LuaResult<()> {
        lua.register_module(&name, module)?;
        Ok(())
    }
}

impl LuaModule for ExtModule {
    const NAME: &'static str = "ext";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("register", lua.create_function(Self::register)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
