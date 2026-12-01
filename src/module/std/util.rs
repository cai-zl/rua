use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{Local, TimeZone as _, Utc};
use mlua::prelude::*;
use uuid::Uuid;

use crate::module::LuaModule;

pub struct UtilModule;

impl UtilModule {
    async fn sleep(_: Lua, timeout: u64) -> LuaResult<()> {
        tokio::time::sleep(Duration::from_millis(timeout)).await;
        Ok(())
    }

    fn uuid(_: &Lua, _: ()) -> LuaResult<String> {
        Ok(Uuid::new_v4().to_string())
    }

    fn timestamp_ms(_: &Lua, _: ()) -> LuaResult<i64> {
        Ok(Utc::now().timestamp_millis())
    }

    fn now(lua: &Lua, _: ()) -> LuaResult<String> {
        Self::format_time(lua, (None, None))
    }

    /// 毫秒时间戳 -> 本地时间字符串; ms 缺省取当前时间, fmt 缺省 "%Y-%m-%d %H:%M:%S"
    fn format_time(_lua: &Lua, (ms, fmt): (Option<i64>, Option<String>)) -> LuaResult<String> {
        let ms = ms.unwrap_or_else(|| Utc::now().timestamp_millis());
        let Some(t) = Local.timestamp_millis_opt(ms).single() else {
            return Err(LuaError::RuntimeError("timestamp out of range".to_string()));
        };
        let fmt = fmt.as_deref().unwrap_or(DEFAULT_FMT);
        // chrono 的 format 遇到非法格式串会 panic, 先校验
        if chrono::format::StrftimeItems::new(fmt)
            .any(|it| matches!(it, chrono::format::Item::Error))
        {
            return Err(LuaError::RuntimeError(format!(
                "invalid time format `{fmt}`"
            )));
        }
        Ok(t.format(fmt).to_string())
    }

    /// 按格式解析本地时间为毫秒时间戳; fmt 含 %z/%:z/%#z 时按带时区偏移的输入解析
    fn parse_time(_lua: &Lua, (s, fmt): (String, Option<String>)) -> LuaResult<i64> {
        let fmt = fmt.unwrap_or_else(|| DEFAULT_FMT.to_string());
        let parse_err = |e: chrono::format::ParseError| {
            LuaError::RuntimeError(format!("invalid time `{s}` for format `{fmt}`: {e}"))
        };
        if fmt.contains("%z") || fmt.contains("%:z") || fmt.contains("%#z") {
            let t = chrono::DateTime::parse_from_str(&s, &fmt).map_err(parse_err)?;
            Ok(t.timestamp_millis())
        } else {
            let t = chrono::NaiveDateTime::parse_from_str(&s, &fmt).map_err(parse_err)?;
            let Some(t) = t.and_local_timezone(Local).single() else {
                return Err(LuaError::RuntimeError(
                    "ambiguous or nonexistent local time".to_string(),
                ));
            };
            Ok(t.timestamp_millis())
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn md5(_: &Lua, s: LuaString) -> LuaResult<String> {
        use md5::Digest as _;
        Ok(Self::hex(md5::Md5::digest(s.as_bytes()).as_slice()))
    }

    fn sha256(_: &Lua, s: LuaString) -> LuaResult<String> {
        use sha2::Digest as _;
        Ok(Self::hex(sha2::Sha256::digest(s.as_bytes()).as_slice()))
    }

    fn hmac_sha256(_: &Lua, (key, s): (LuaString, LuaString)) -> LuaResult<String> {
        use hmac::Mac as _;
        let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(&*key.as_bytes())
            .expect("hmac accepts any key length");
        mac.update(&*s.as_bytes());
        Ok(Self::hex(mac.finalize().into_bytes().as_slice()))
    }

    fn get_env(_: &Lua, name: String) -> LuaResult<Option<String>> {
        Ok(std::env::var(&name).ok())
    }

    fn set_env(_: &Lua, (name, value): (String, String)) -> LuaResult<()> {
        // std::env::set_var 遇到非法 key/value 会 panic (release 下 panic=abort 直接退出进程), 先校验
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(LuaError::RuntimeError(
                "environment variable name must be non-empty and must not contain '=' or NUL, value must not contain NUL"
                    .to_string(),
            ));
        }
        // shortcut: std::env::set_var 与并发 getenv 在多线程进程(Linux)下是 UB;
        // 仅限启动早期或确定无并发读取时使用, 更安全的做法是进程启动时注入变量
        unsafe { std::env::set_var(&name, &value) };
        Ok(())
    }

    fn base64_encode(_: &Lua, data: String) -> LuaResult<String> {
        Ok(STANDARD.encode(data.as_bytes()))
    }

    fn base64_decode(lua: &Lua, data: String) -> LuaResult<LuaString> {
        let bytes = STANDARD
            .decode(data.as_bytes())
            .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
        Ok(lua.create_string(&bytes)?)
    }

    fn cwd(_: &Lua, _: ()) -> LuaResult<String> {
        Ok(std::env::current_dir()?.to_string_lossy().to_string())
    }
}

impl LuaModule for UtilModule {
    const NAME: &'static str = "util";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("sleep", lua.create_async_function(Self::sleep)?)?;
        module.set("uuid", lua.create_function(Self::uuid)?)?;
        module.set("timestamp_ms", lua.create_function(Self::timestamp_ms)?)?;
        module.set("now", lua.create_function(Self::now)?)?;
        module.set("get_env", lua.create_function(Self::get_env)?)?;
        module.set("set_env", lua.create_function(Self::set_env)?)?;
        module.set("base64_encode", lua.create_function(Self::base64_encode)?)?;
        module.set("base64_decode", lua.create_function(Self::base64_decode)?)?;
        module.set("format_time", lua.create_function(Self::format_time)?)?;
        module.set("parse_time", lua.create_function(Self::parse_time)?)?;
        module.set("md5", lua.create_function(Self::md5)?)?;
        module.set("sha256", lua.create_function(Self::sha256)?)?;
        module.set("hmac_sha256", lua.create_function(Self::hmac_sha256)?)?;
        module.set("cwd", lua.create_function(Self::cwd)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

/// 默认时间格式 (now/format_time/parse_time 共用)
const DEFAULT_FMT: &str = "%Y-%m-%d %H:%M:%S";

#[cfg(test)]
mod test {

    use crate::module::std::util::UtilModule;
    use crate::module::testing;

    #[test]
    fn test() {
        let lua = testing::lua_with::<UtilModule>();
        lua.load(
            r#"
        local util = require('util')
        assert(type(util.uuid()) == 'string')
        assert(util.timestamp_ms() > 0)
        assert(#util.now() == 19)
        util.set_env('RUA_TEST_VAR', 'hello')
        assert(util.get_env('RUA_TEST_VAR') == 'hello')
        assert(util.get_env('RUA_TEST_NOPE') == nil)
        -- 非法 key/value 返回错误而不是 panic
        assert(not pcall(util.set_env, '', 'x'))
        assert(not pcall(util.set_env, 'A=B', 'x'))
        assert(not pcall(util.set_env, 'A', 'x\0'))
        assert(util.base64_encode('hello') == 'aGVsbG8=')
        assert(util.base64_decode('aGVsbG8=') == 'hello')
        assert(type(util.cwd()) == 'string')
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn time_and_hash_vectors() {
        let lua = testing::lua_with::<UtilModule>();
        lua.load(
            r#"
        local util = require('util')
        assert(util.md5('abc') == '900150983cd24fb0d6963f7d28e17f72')
        assert(util.sha256('abc') == 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad')
        assert(util.hmac_sha256('key', 'The quick brown fox jumps over the lazy dog') == 'f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8')
        assert(util.parse_time('2026-01-02T03:04:05+08:00', '%Y-%m-%dT%H:%M:%S%:z') == 1767294245000)
        assert(util.format_time(util.parse_time('2026-01-02 03:04:05'), nil) == '2026-01-02 03:04:05')
        -- 非法格式串报错而不是 panic
        assert(not pcall(util.format_time, 0, '%Q'))
        "#,
        )
        .exec()
        .unwrap();
    }
}
