use mlua::prelude::*;

use crate::module::StatelessModule;

pub struct ExtensionModule;

impl ExtensionModule {
    pub fn create_ext_module(lua: &Lua, (name, module): (String, LuaTable)) -> LuaResult<()> {
        lua.register_module(&name, module)?;
        Ok(())
    }
}

impl StatelessModule for ExtensionModule {
    fn registry(lua: &mlua::Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set(
            "create_ext_module",
            lua.create_function(Self::create_ext_module)?,
        )?;
        lua.register_module("ext", module)?;
        Ok(())
    }
}
