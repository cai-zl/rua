use mlua::prelude::*;

use crate::module::StatelessModule;

pub struct LogModule;

impl LogModule {
    fn info(_lua: &Lua, msg: String) -> LuaResult<()> {
        log::info!("{}", msg);
        Ok(())
    }

    fn debug(_lua: &Lua, msg: String) -> LuaResult<()> {
        log::debug!("{}", msg);
        Ok(())
    }

    fn warn(_lua: &Lua, msg: String) -> LuaResult<()> {
        log::warn!("{}", msg);
        Ok(())
    }

    fn error(_lua: &Lua, msg: String) -> LuaResult<()> {
        log::error!("{}", msg);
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
        env_logger::init();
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
