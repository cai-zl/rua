use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{Local, Utc};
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

    fn now(_: &Lua, _: ()) -> LuaResult<String> {
        // chrono 每次调用读取本地时区, 多线程进程下可靠; time 库在 Linux 多线程会失败并静默退回 UTC
        Ok(Local::now().format("%Y-%m-%d %H:%M:%S").to_string())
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
        module.set("cwd", lua.create_function(Self::cwd)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::testing;
    use crate::module::util::UtilModule;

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
}
