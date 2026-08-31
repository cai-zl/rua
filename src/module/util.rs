use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mlua::prelude::*;
use time::OffsetDateTime;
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
        let now = OffsetDateTime::now_utc();
        let timestamp = now.unix_timestamp() * 1000 + now.millisecond() as i64;
        Ok(timestamp)
    }

    fn now(_: &Lua, _: ()) -> LuaResult<String> {
        let local_offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
        let now = OffsetDateTime::now_utc().to_offset(local_offset);
        let fmt = time::format_description::parse("[year]-[month]-[day] [hour]:[minute]:[second]")
            .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
        now.format(&fmt)
            .map_err(|e| LuaError::RuntimeError(e.to_string()))
    }

    fn env(_: &Lua, name: String) -> LuaResult<Option<String>> {
        Ok(std::env::var(&name).ok())
    }

    fn set_env(_: &Lua, (name, value): (String, String)) -> LuaResult<()> {
        // SAFETY: only invoked by an explicit Lua `util.set_env` call. The
        // process does not concurrently read the environment elsewhere; env
        // writes are expected to happen before spawning child processes.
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
        module.set("env", lua.create_function(Self::env)?)?;
        module.set("set_env", lua.create_function(Self::set_env)?)?;
        module.set("base64_encode", lua.create_function(Self::base64_encode)?)?;
        module.set("base64_decode", lua.create_function(Self::base64_decode)?)?;
        module.set("cwd", lua.create_function(Self::cwd)?)?;
        lua.register_module("util", module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use mlua::prelude::*;

    use crate::module::{LuaModule, util::UtilModule};

    #[test]
    fn test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        UtilModule::registry(lua).unwrap();
        lua.load(
            r#"
        local util = require('util')
        assert(type(util.uuid()) == 'string')
        assert(util.timestamp_ms() > 0)
        assert(#util.now() == 19)
        util.set_env('RUA_TEST_VAR', 'hello')
        assert(util.env('RUA_TEST_VAR') == 'hello')
        assert(util.env('RUA_TEST_NOPE') == nil)
        assert(util.base64_encode('hello') == 'aGVsbG8=')
        assert(util.base64_decode('aGVsbG8=') == 'hello')
        assert(type(util.cwd()) == 'string')
        "#,
        )
        .exec()
        .unwrap();
    }
}
