use getrandom::fill;
use mlua::prelude::*;
use uuid::Uuid;

use crate::module::LuaModule;

const DEFAULT_ALPHABET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// [0, range) 均匀整数, range >= 1。每次取 16 字节做拒绝采样, 阈值 = 2^128 - (2^128 mod range)
fn bounded(range: u128) -> LuaResult<u128> {
    if range <= 1 {
        return Ok(0);
    }
    let rem = (u128::MAX % range + 1) % range; // = 2^128 mod range
    loop {
        let mut buf = [0u8; 16];
        fill(&mut buf).map_err(|e| LuaError::RuntimeError(format!("random source failed: {e}")))?;
        let v = u128::from_le_bytes(buf);
        if v <= u128::MAX - rem {
            return Ok(v % range);
        }
    }
}

pub struct RandomModule;

impl RandomModule {
    /// n 个密码学随机字节
    fn bytes(lua: &Lua, n: i64) -> LuaResult<LuaString> {
        if n < 0 {
            return Err(LuaError::RuntimeError("n must be >= 0".to_string()));
        }
        #[allow(
            clippy::cast_sign_loss,
            clippy::cast_possible_truncation,
            reason = "n >= 0 checked above; a buffer larger than usize::MAX cannot be allocated anyway"
        )]
        let mut buf = vec![0u8; n as usize];
        fill(&mut buf).map_err(|e| LuaError::RuntimeError(format!("random source failed: {e}")))?;
        lua.create_string(&buf)
    }

    /// [0, max] 或 [min, max] 闭区间均匀整数
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "range arithmetic relies on two's-complement wrap, see the comment inside"
    )]
    fn int(_: &Lua, (min, max): (Option<i64>, Option<i64>)) -> LuaResult<i64> {
        let (lo, hi) = match (min, max) {
            (None, _) => return Err(LuaError::RuntimeError("max must be an integer".to_string())),
            (Some(m), None) => (0, m),
            (Some(a), Some(b)) => (a, b),
        };
        if hi < lo {
            return Err(LuaError::RuntimeError("max must be >= min".to_string()));
        }
        // lo 为负时 `lo as u128` 是补码符号扩展, 差值仍恰好为非负的 hi - lo
        let range = (hi as u128).wrapping_sub(lo as u128) + 1;
        Ok(lo.wrapping_add(bounded(range)? as i64))
    }

    /// n 个随机字符; alphabet 缺省为 A-Za-z0-9
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        clippy::cast_lossless,
        reason = "n >= 0 checked above; bounded() returns a value < chars.len(), usize widens losslessly into u128"
    )]
    fn string(_: &Lua, (n, alphabet): (i64, Option<String>)) -> LuaResult<String> {
        if n < 0 {
            return Err(LuaError::RuntimeError("n must be >= 0".to_string()));
        }
        let chars: Vec<char> = alphabet
            .as_deref()
            .unwrap_or(DEFAULT_ALPHABET)
            .chars()
            .collect();
        if chars.is_empty() {
            return Err(LuaError::RuntimeError(
                "alphabet must not be empty".to_string(),
            ));
        }
        let mut s = String::with_capacity(n as usize);
        for _ in 0..n {
            let i = bounded(chars.len() as u128)? as usize;
            s.push(chars[i]);
        }
        Ok(s)
    }

    /// uuid v4
    fn uuid(_: &Lua, _: ()) -> LuaResult<String> {
        Ok(Uuid::new_v4().to_string())
    }
}

impl LuaModule for RandomModule {
    const NAME: &'static str = "random";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("bytes", lua.create_function(Self::bytes)?)?;
        module.set("int", lua.create_function(Self::int)?)?;
        module.set("string", lua.create_function(Self::string)?)?;
        module.set("uuid", lua.create_function(Self::uuid)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::random::RandomModule;
    use crate::module::testing;

    #[test]
    fn bounds_and_errors() {
        let lua = testing::lua_with::<RandomModule>();
        lua.load(
            r#"
        local random = require('random')
        assert(#random.bytes(16) == 16)
        assert(#random.bytes(0) == 0)
        assert(not pcall(random.bytes, -1))
        for _ = 1, 200 do
            local a = random.int(10)
            assert(a >= 0 and a <= 10 and a % 1 == 0)
            assert(random.int(7, 7) == 7)
            local b = random.int(-3, 3)
            assert(b >= -3 and b <= 3)
        end
        assert(not pcall(random.int, 5, 1))
        assert(not pcall(random.int, -1))
        assert(not pcall(random.int))
        assert(#random.string(32) == 32)
        assert(random.string(8, 'ab'):match('^[ab]+$'))
        assert(not pcall(random.string, 1, ''))
        assert(not pcall(random.string, -1))
        assert(#random.uuid() == 36)
        assert(random.uuid() ~= random.uuid())
        "#,
        )
        .exec()
        .unwrap();
    }
}
