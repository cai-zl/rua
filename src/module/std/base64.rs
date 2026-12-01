use base64::{
    Engine as _, alphabet,
    engine::{
        DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig,
        general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
    },
};
use mlua::prelude::*;

use crate::module::LuaModule;

/// 解码引擎: 带/不带 `=` 填充均可 (STANDARD 要求规范填充, 对解码太严格)
const DECODE_STD: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

const DECODE_URL: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

pub struct Base64Module;

impl Base64Module {
    /// 编码为 base64; url_safe 用 `-_` 字母表 (默认 false), pad 控制是否带 `=` 填充 (默认 true)
    fn encode(
        _: &Lua,
        (s, url_safe, pad): (LuaString, Option<bool>, Option<bool>),
    ) -> LuaResult<String> {
        let engine = match (url_safe.unwrap_or(false), pad.unwrap_or(true)) {
            (false, false) => &STANDARD_NO_PAD,
            (false, true) => &STANDARD,
            (true, false) => &URL_SAFE_NO_PAD,
            (true, true) => &URL_SAFE,
        };
        Ok(engine.encode(s.as_bytes()))
    }

    /// 解码 base64; url_safe 为 true 时用 `-_` 字母表 (默认 false), 带/不带填充均可
    fn decode(lua: &Lua, (s, url_safe): (LuaString, Option<bool>)) -> LuaResult<LuaString> {
        let engine = if url_safe.unwrap_or(false) {
            &DECODE_URL
        } else {
            &DECODE_STD
        };
        let bytes = engine
            .decode(s.as_bytes())
            .map_err(|e| LuaError::RuntimeError(format!("invalid base64: {e}")))?;
        Ok(lua.create_string(&bytes)?)
    }
}

impl LuaModule for Base64Module {
    const NAME: &'static str = "base64";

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

    use crate::module::std::base64::Base64Module;
    use crate::module::testing;

    #[test]
    fn vectors() {
        let lua = testing::lua_with::<Base64Module>();
        lua.load(
            r#"
        local b = require('base64')
        assert(b.encode('hello') == 'aGVsbG8=')
        assert(b.encode('hello', false, false) == 'aGVsbG8')
        assert(b.encode('\xfb') == '+w==')
        assert(b.encode('\xfb', true) == '-w==')
        assert(b.encode('\xfb', true, false) == '-w')
        assert(b.decode('aGVsbG8=') == 'hello')
        assert(b.decode('aGVsbG8') == 'hello')
        assert(b.decode('-w==', true) == '\xfb')
        assert(not pcall(b.decode, '@@=='))
        -- 标准字母表不认 url-safe 符号
        assert(not pcall(b.decode, '-w=='))
        local raw = '\x00\xff\x10'
        assert(b.decode(b.encode(raw, true, false), true) == raw)
        "#,
        )
        .exec()
        .unwrap();
    }
}
