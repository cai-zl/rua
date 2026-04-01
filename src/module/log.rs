use colored::Colorize;
use mlua::prelude::*;
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use crate::module::StatelessModule;

pub struct LogModule;

impl LogModule {
    fn now() -> String {
        let local_offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
        let now = OffsetDateTime::now_utc().to_offset(local_offset);
        return now.format(&Rfc3339).unwrap();
    }
}

impl LogModule {
    fn info(_lua: &Lua, msg: String) -> LuaResult<()> {
        println!("[{} {}] {}", Self::now(), "INFO".green(), msg);
        Ok(())
    }

    fn debug(_lua: &Lua, msg: String) -> LuaResult<()> {
        println!("[{} {}] {}", Self::now(), "DEBUG".blue(), msg);
        Ok(())
    }

    fn warn(_lua: &Lua, msg: String) -> LuaResult<()> {
        println!("[{} {}] {}", Self::now(), "WARN".yellow(), msg);
        Ok(())
    }

    fn error(_lua: &Lua, msg: String) -> LuaResult<()> {
        println!("[{} {}] {}", Self::now(), "ERROR".red(), msg);
        Ok(())
    }
}

impl StatelessModule for LogModule {
    fn registry(lua: &mlua::Lua) -> anyhow::Result<()> {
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
    use crate::module::StatelessModule;
    use crate::module::log::LogModule;
    use mlua::Lua;

    #[test]
    fn test() {
        let lua = Lua::new();
        LogModule::registry(&lua).unwrap();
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
