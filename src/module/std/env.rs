use mlua::prelude::*;

use crate::module::LuaModule;

pub struct EnvModule;

impl EnvModule {
    fn get(_: &Lua, name: String) -> LuaResult<Option<String>> {
        Ok(std::env::var(&name).ok())
    }

    #[allow(
        unsafe_code,
        reason = "env.set is the Lua-facing way to export a variable to child processes; key/value validated above, see the SAFETY comment"
    )]
    fn set(_: &Lua, (name, value): (String, String)) -> LuaResult<()> {
        // std::env::set_var 遇到非法 key/value 会 panic (release 下 panic=abort 直接退出进程), 先校验
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(LuaError::RuntimeError(
                "environment variable name must be non-empty and must not contain '=' or NUL, value must not contain NUL"
                    .to_string(),
            ));
        }
        // shortcut: std::env::set_var 与并发 getenv 在多线程进程(Linux)下是 UB;
        // 仅限启动早期或确定无并发读取时使用, 更安全的做法是进程启动时注入变量
        // SAFETY: key/value 已校验合法; 须保证此刻无并发 getenv (启动早期或单线程阶段)
        unsafe { std::env::set_var(&name, &value) };
        Ok(())
    }

    fn cwd(_: &Lua, _: ()) -> LuaResult<String> {
        Ok(std::env::current_dir()?.to_string_lossy().to_string())
    }
}

impl LuaModule for EnvModule {
    const NAME: &'static str = "env";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("get", lua.create_function(Self::get)?)?;
        module.set("set", lua.create_function(Self::set)?)?;
        module.set("cwd", lua.create_function(Self::cwd)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::env::EnvModule;
    use crate::module::testing;

    #[test]
    fn env_test() {
        let lua = testing::lua_with::<EnvModule>();
        lua.load(
            r#"
        local env = require('env')
        env.set('RUA_TEST_VAR', 'hello')
        assert(env.get('RUA_TEST_VAR') == 'hello')
        assert(env.get('RUA_TEST_NOPE') == nil)
        -- 非法 key/value 返回错误而不是 panic
        assert(not pcall(env.set, '', 'x'))
        assert(not pcall(env.set, 'A=B', 'x'))
        assert(not pcall(env.set, 'A', 'x\0'))
        assert(type(env.cwd()) == 'string')
        "#,
        )
        .exec()
        .unwrap();
    }
}
