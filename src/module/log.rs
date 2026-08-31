use colored::{ColoredString, Colorize};
use mlua::prelude::*;
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use crate::module::LuaModule;

pub struct LogModule;

impl LogModule {
    fn print(level: ColoredString, msg: &str) {
        let local_offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
        let now = OffsetDateTime::now_utc().to_offset(local_offset);
        let ts = now
            .format(&Rfc3339)
            .unwrap_or_else(|_| now.unix_timestamp().to_string());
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
    use crate::module::LuaModule;
    use crate::module::log::LogModule;
    use mlua::Lua;

    #[test]
    fn test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        LogModule::registry(lua).unwrap();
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
