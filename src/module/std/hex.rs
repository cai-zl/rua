use mlua::prelude::*;

use crate::module::LuaModule;

pub struct HexModule;

impl HexModule {
    /// 编码为小写十六进制字符串; 入参二进制安全
    fn encode(_: &Lua, s: LuaString) -> LuaResult<String> {
        Ok(hex::encode(s.as_bytes()))
    }

    /// 解码十六进制字符串 (大小写均可), 原始字节原样返回
    fn decode(lua: &Lua, s: LuaString) -> LuaResult<LuaString> {
        let bytes = hex::decode(s.as_bytes())
            .map_err(|e| LuaError::RuntimeError(format!("invalid hex: {e}")))?;
        Ok(lua.create_string(&bytes)?)
    }
}

impl LuaModule for HexModule {
    const NAME: &'static str = "hex";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("encode", lua.create_function(Self::encode)?)?;
        module.set("decode", lua.create_function(Self::decode)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::hex::HexModule;
    use crate::module::testing;

    #[test]
    fn vectors() {
        let lua = testing::lua_with::<HexModule>();
        lua.load(
            r#"
        local hex = require('hex')
        assert(hex.encode('abc') == '616263')
        assert(hex.decode('616263') == 'abc')
        assert(hex.decode('FF00') == '\xff\x00')
        assert(not pcall(hex.decode, 'abc'))
        assert(not pcall(hex.decode, 'zz'))
        assert(hex.decode(hex.encode('\x00\x01\xfe')) == '\x00\x01\xfe')
        "#,
        )
        .exec()
        .unwrap();
    }
}
