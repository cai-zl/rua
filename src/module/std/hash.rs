use hmac::Mac as _;
use mlua::prelude::*;
use sha2::Digest as _;

use crate::module::LuaModule;

pub struct HashModule;

impl HashModule {
    /// 小写十六进制输出; 入参二进制安全
    fn md5(_: &Lua, s: LuaString) -> LuaResult<String> {
        Ok(hex::encode(md5::Md5::digest(s.as_bytes())))
    }

    fn sha1(_: &Lua, s: LuaString) -> LuaResult<String> {
        Ok(hex::encode(sha1::Sha1::digest(s.as_bytes())))
    }

    fn sha256(_: &Lua, s: LuaString) -> LuaResult<String> {
        Ok(hex::encode(sha2::Sha256::digest(s.as_bytes())))
    }

    fn sha512(_: &Lua, s: LuaString) -> LuaResult<String> {
        Ok(hex::encode(sha2::Sha512::digest(s.as_bytes())))
    }

    fn hmac_sha1(_: &Lua, (key, s): (LuaString, LuaString)) -> LuaResult<String> {
        let mut mac = hmac::Hmac::<sha1::Sha1>::new_from_slice(&key.as_bytes())
            .map_err(|_| LuaError::RuntimeError("hmac rejected the key".to_string()))?;
        mac.update(&s.as_bytes());
        Ok(hex::encode(mac.finalize().into_bytes()))
    }

    fn hmac_sha256(_: &Lua, (key, s): (LuaString, LuaString)) -> LuaResult<String> {
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&key.as_bytes())
            .map_err(|_| LuaError::RuntimeError("hmac rejected the key".to_string()))?;
        mac.update(&s.as_bytes());
        Ok(hex::encode(mac.finalize().into_bytes()))
    }
}

impl LuaModule for HashModule {
    const NAME: &'static str = "hash";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("md5", lua.create_function(Self::md5)?)?;
        module.set("sha1", lua.create_function(Self::sha1)?)?;
        module.set("sha256", lua.create_function(Self::sha256)?)?;
        module.set("sha512", lua.create_function(Self::sha512)?)?;
        module.set("hmac_sha1", lua.create_function(Self::hmac_sha1)?)?;
        module.set("hmac_sha256", lua.create_function(Self::hmac_sha256)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::hash::HashModule;
    use crate::module::testing;

    #[test]
    fn vectors() {
        let lua = testing::lua_with::<HashModule>();
        lua.load(
            r#"
        local hash = require('hash')
        -- 公开标准向量
        assert(hash.md5('abc') == '900150983cd24fb0d6963f7d28e17f72')
        assert(hash.sha1('abc') == 'a9993e364706816aba3e25717850c26c9cd0d89d')
        assert(hash.sha256('abc') == 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad')
        assert(hash.sha512('abc') == 'ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f')
        -- RFC 2202 / RFC 4231 test case 2
        assert(hash.hmac_sha1('Jefe', 'what do ya want for nothing?') == 'effcdf6ae5eb2fa2d27416d5f184df9c259a7c79')
        assert(hash.hmac_sha256('Jefe', 'what do ya want for nothing?') == '5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843')
        "#,
        )
        .exec()
        .unwrap();
    }
}
