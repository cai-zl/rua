use std::process::Stdio;

use mlua::prelude::*;

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

pub struct CmdModule;

impl CmdModule {
    /// 等待退出并返回 stdout; 非零退出码报错 (后台执行见 spawn)
    async fn exec((cmd, args): (String, LuaVariadic<String>)) -> LuaResult<String> {
        let mut command = tokio::process::Command::new(&cmd);
        command.args(args.iter());
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let output = command.output().await?;
        if !output.status.success() {
            return Err(LuaError::RuntimeError(format!(
                "command `{cmd}` exited with status {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// 等待退出, 子进程输出实时透传到终端 (构建类任务用; exec 是捕获输出); 非零退出码报错
    async fn lua_run(_lua: Lua, (cmd, args): (String, LuaVariadic<String>)) -> LuaResult<()> {
        let status = tokio::process::Command::new(&cmd)
            .args(args.iter())
            .status()
            .await?;
        if !status.success() {
            return Err(LuaError::RuntimeError(format!(
                "command `{cmd}` exited with status {status}"
            )));
        }
        Ok(())
    }
}

impl CmdModule {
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
        let state = RuntimeState::get(_lua);
        let report_state = state.clone();
        let handle = tokio::spawn(async move {
            if let Err(e) = child.wait().await {
                report_state
                    .report_error("command spawn", &format!("{e}"))
                    .await;
            }
        });
        state.track_auto(handle.abort_handle());
        Ok(())
    }

    async fn lua_exec(_lua: Lua, (cmd, args): (String, LuaVariadic<String>)) -> LuaResult<String> {
        Self::exec((cmd, args)).await
    }
}

impl LuaModule for CmdModule {
    const NAME: &'static str = "cmd";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("spawn", lua.create_function(Self::lua_spawn)?)?;
        module.set("exec", lua.create_async_function(Self::lua_exec)?)?;
        module.set("run", lua.create_async_function(Self::lua_run)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
