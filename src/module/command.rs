use std::process::Stdio;

use mlua::prelude::*;

use crate::module::LuaModule;

pub struct CommandModule;

impl CommandModule {
    async fn exec(
        (cmd, out, args): (String, bool, LuaVariadic<String>),
    ) -> LuaResult<Option<String>> {
        let mut command = tokio::process::Command::new(&cmd);
        command.args(args.iter());
        if out {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            let output = command.output().await?;
            if !output.status.success() {
                return Err(LuaError::RuntimeError(format!(
                    "command `{cmd}` exited with status {}: {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            Ok(Some(
                String::from_utf8_lossy(&output.stdout).trim().to_string(),
            ))
        } else {
            command.stdout(Stdio::null()).stderr(Stdio::null());
            let status = command.spawn()?.wait().await?;
            if !status.success() {
                return Err(LuaError::RuntimeError(format!(
                    "command `{cmd}` exited with status {status}"
                )));
            }
            Ok(None)
        }
    }
}

impl CommandModule {
    fn lua_spawn(
        _lua: &Lua,
        (cmd, out, args): (String, bool, LuaVariadic<String>),
    ) -> LuaResult<()> {
        let mut command = tokio::process::Command::new(&cmd);
        command.args(args.iter());
        if out {
            command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        } else {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        let mut child = command.spawn()?;
        tokio::spawn(async move {
            if let Err(e) = child.wait().await {
                println!("command spawn wait error: {}", e);
            }
        });
        Ok(())
    }

    async fn lua_exec(
        _lua: Lua,
        (cmd, out, args): (String, bool, LuaVariadic<String>),
    ) -> LuaResult<Option<String>> {
        Self::exec((cmd, out, args)).await
    }
}

impl LuaModule for CommandModule {
    const NAME: &'static str = "command";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("spawn", lua.create_function(Self::lua_spawn)?)?;
        module.set("exec", lua.create_async_function(Self::lua_exec)?)?;
        lua.register_module("command", module)?;
        Ok(())
    }
}
