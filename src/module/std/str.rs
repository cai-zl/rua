use mlua::Lua;

use crate::module::LuaModule;

pub struct StrModule;

impl StrModule {
    fn split(_: &Lua, (s, pat): (String, String)) -> mlua::Result<Vec<String>> {
        Ok(s.split(&pat).map(str::to_string).collect())
    }

    fn trim(_: &Lua, s: String) -> mlua::Result<String> {
        Ok(s.trim().to_string())
    }

    fn trim_start(_: &Lua, s: String) -> mlua::Result<String> {
        Ok(s.trim_start().to_string())
    }

    fn trim_end(_: &Lua, s: String) -> mlua::Result<String> {
        Ok(s.trim_end().to_string())
    }

    fn starts_with(_lua: &Lua, (s, prefix): (String, String)) -> mlua::Result<bool> {
        Ok(s.starts_with(&prefix))
    }

    fn ends_with(_lua: &Lua, (s, suffix): (String, String)) -> mlua::Result<bool> {
        Ok(s.ends_with(&suffix))
    }

    /// 全部替换 (纯文本, 非模式); from 为空报错
    fn replace(_: &Lua, (s, from, to): (String, String, String)) -> mlua::Result<String> {
        if from.is_empty() {
            return Err(mlua::Error::RuntimeError(
                "from must not be empty".to_string(),
            ));
        }
        Ok(s.replace(&from, &to))
    }

    fn url_encode(_: &Lua, s: String) -> mlua::Result<String> {
        Ok(
            percent_encoding::utf8_percent_encode(&s, &percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        )
    }

    fn url_decode(_: &Lua, s: String) -> mlua::Result<String> {
        percent_encoding::percent_decode_str(&s)
            .decode_utf8()
            .map(|v| v.to_string())
            .map_err(|e| mlua::Error::RuntimeError(format!("invalid percent-encoding: {e}")))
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
        module.set("replace", lua.create_function(Self::replace)?)?;
        module.set("url_encode", lua.create_function(Self::url_encode)?)?;
        module.set("url_decode", lua.create_function(Self::url_decode)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::str::StrModule;
    use crate::module::testing;

    #[test]
    fn test() {
        let lua = testing::lua_with::<StrModule>();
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
        -- replace 为纯文本全部替换, from 为空报错
        assert(str.replace('a-b-c', '-', '+') == 'a+b+c')
        assert(not pcall(str.replace, 'x', '', 'y'))
        -- URL 编解码: 空格编码为 %20
        assert(str.url_encode('a b&c') == 'a%20b%26c')
        assert(str.url_decode('a%20b%26c') == 'a b&c')
        "#,
        )
        .exec()
        .unwrap();
    }
}
