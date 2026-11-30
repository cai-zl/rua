use chrono::Local;
use colored::{ColoredString, Colorize};
use mlua::prelude::*;

use crate::module::LuaModule;

pub struct LogModule;

impl LogModule {
    fn print(level: ColoredString, msg: &str) {
        // chrono 每次调用读取本地时区, 多线程进程下可靠; time 库在 Linux 多线程会失败并静默退回 UTC
        let ts = Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        println!("[{} {}] {}", ts, level, msg);
    }

    fn info(_lua: &Lua, msg: String) -> LuaResult<()> {
        Self::print("INFO".green(), &msg);
        Ok(())
    }

    fn debug(_lua: &Lua, msg: String) -> LuaResult<()> {
        Self::print("DEBUG".blue(), &msg);
        Ok(())
    }

    fn warn(_lua: &Lua, msg: String) -> LuaResult<()> {
        Self::print("WARN".yellow(), &msg);
        Ok(())
    }

    fn error(_lua: &Lua, msg: String) -> LuaResult<()> {
        Self::print("ERROR".red(), &msg);
        Ok(())
    }
}

impl LuaModule for LogModule {
    const NAME: &'static str = "log";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("info", lua.create_function(Self::info)?)?;
        module.set("debug", lua.create_function(Self::debug)?)?;
        module.set("warn", lua.create_function(Self::warn)?)?;
        module.set("error", lua.create_function(Self::error)?)?;
        lua.register_module("log", module)?;
        Ok(())
    }
}

#[cfg(test)]
mod log_test {
    use crate::module::log::LogModule;
    use crate::module::testing;
    use mlua::Lua;

    #[test]
    fn test() {
        let lua = testing::lua_with::<LogModule>();
        lua.load(
            r#"
        local log = require('log')
        log.info('info')
        log.debug('debug')
        log.warn('warn')
        log.error('error')
        "#,
        )
        .exec()
        .unwrap();
    }
}
