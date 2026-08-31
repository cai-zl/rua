use mlua::{Lua, LuaSerdeExt};

use crate::module::LuaModule;

pub struct StrModule;

impl StrModule {
    fn split(lua: &Lua, (str, pat): (String, String)) -> mlua::Result<mlua::Value> {
        let result = str.split(&pat);
        let result = result.collect::<Vec<&str>>();
        let result = lua.to_value(&result)?;
        Ok(result)
    }

    fn trim(lua: &Lua, str: String) -> mlua::Result<mlua::Value> {
        lua.to_value(str.trim())
    }

    fn trim_start(lua: &Lua, str: String) -> mlua::Result<mlua::Value> {
        lua.to_value(str.trim_start())
    }

    fn trim_end(lua: &Lua, str: String) -> mlua::Result<mlua::Value> {
        lua.to_value(str.trim_end())
    }

    fn starts_with(_lua: &Lua, (str, prefix): (String, String)) -> mlua::Result<bool> {
        Ok(str.starts_with(&prefix))
    }

    fn ends_with(_lua: &Lua, (str, suffix): (String, String)) -> mlua::Result<bool> {
        Ok(str.ends_with(&suffix))
    }
}

impl LuaModule for StrModule {
    const NAME: &'static str = "str";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("split", lua.create_function(Self::split)?)?;
        module.set("trim", lua.create_function(Self::trim)?)?;
        module.set("trim_start", lua.create_function(Self::trim_start)?)?;
        module.set("trim_end", lua.create_function(Self::trim_end)?)?;
        module.set("starts_with", lua.create_function(Self::starts_with)?)?;
        module.set("ends_with", lua.create_function(Self::ends_with)?)?;
        lua.register_module("str", module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use mlua::prelude::*;

    use crate::module::{LuaModule, str::StrModule};

    #[test]
    fn test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        StrModule::registry(lua).unwrap();
        lua.load(
            r#"
        local str = require('str')
        assert(str.trim('  a b  ') == 'a b')
        assert(str.trim_start('  a  ') == 'a  ')
        assert(str.trim_end('  a  ') == '  a')
        assert(str.starts_with('hello.lua', 'hello') == true)
        assert(str.ends_with('hello.lua', '.lua') == true)
        assert(str.starts_with('hello.lua', '.lua') == false)
        local arr = str.split('1,2,3', ',')
        assert(#arr == 3 and arr[2] == '2')
        "#,
        )
        .exec()
        .unwrap();
    }
}
