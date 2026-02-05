use mlua::{Lua, LuaSerdeExt};

use crate::module::StatelessModule;

pub struct StrModule;

impl StrModule {
    fn split(lua: &Lua, (str, pat): (String, String)) -> mlua::Result<mlua::Value> {
        let result = str.split(&pat);
        let result = result.collect::<Vec<&str>>();
        let result = lua.to_value(&result)?;
        Ok(result)
    }

    fn trim(lua: &Lua, str: String) -> mlua::Result<mlua::Value> {
        Ok(lua.to_value(str.trim())?)
    }

    fn parse(_lua: &Lua, str: String) -> mlua::Result<Option<i128>> {
        Ok(match str.parse::<i128>() {
            Ok(v) => Some(v),
            Err(_) => None,
        })
    }
}

impl StatelessModule for StrModule {
    fn registry(lua: &mlua::Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("split", lua.create_function(Self::split)?)?;
        module.set("trim", lua.create_function(Self::trim)?)?;
        module.set("parse", lua.create_function(Self::parse)?)?;
        lua.register_module("str", module)?;
        Ok(())
    }
}
