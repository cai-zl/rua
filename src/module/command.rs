use std::process::Stdio;

use mlua::prelude::*;

use crate::module::StatelessModule;

pub struct CommandModule;

impl CommandModule {
    async fn exec((cmd, out, args): (String, bool, LuaVariadic<String>)) -> anyhow::Result<()> {
        let mut cmd = tokio::process::Command::new(cmd);
        if !args.is_empty() {
            for arg in args {
                cmd.arg(arg);
            }
        }
        if out {
            cmd.stdout(Stdio::piped()).spawn()?;
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        }
        Ok(())
    }
}

impl CommandModule {
    fn lua_spawn(
        _lua: &Lua,
        (cmd, out, args): (String, bool, LuaVariadic<String>),
    ) -> LuaResult<()> {
        tokio::spawn(async move {
            if let Err(e) = Self::exec((cmd, out, args)).await {
                log::error!("command spawn error: {}", e)
            }
        });
        Ok(())
    }

    async fn lua_exec(
        _lua: Lua,
        (cmd, out, args): (String, bool, LuaVariadic<String>),
    ) -> LuaResult<()> {
        if let Err(e) = Self::exec((cmd, out, args)).await {
            log::error!("command exec error: {}", e)
        }
        Ok(())
    }
}

impl StatelessModule for CommandModule {
    fn registry(lua: &Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("spawn", lua.create_function(Self::lua_spawn)?)?;
        module.set("exec", lua.create_async_function(Self::lua_exec)?)?;
        lua.register_module("command", module)?;
        Ok(())
    }
}
