use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use mlua::prelude::*;
use tokio::sync::{Notify, watch};

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

pub struct CmdModule;

/// 命令构造器: 累积参数与执行环境 (env 叠加到当前环境), 可反复 exec/run/spawn/output
#[derive(Clone)]
pub struct Cmd {
    program: String,
    args: Vec<String>,
    cwd: Option<String>,
    env: HashMap<String, String>,
}

/// cmd.spawn / Cmd:spawn 返回的后台进程句柄
pub struct Spawned {
    program: String,
    pid: Option<u32>,
    /// 发送端留在句柄内, 保证 :wait 期间通道不关闭
    exit_tx: watch::Sender<Option<i32>>,
    exit_rx: watch::Receiver<Option<i32>>,
    kill: Arc<Notify>,
}

/// spawn 的 out 参数: 子进程 stdout/stderr 继承终端 (Inherit) 或丢弃 (Discard)
#[derive(Clone, Copy)]
enum OutputMode {
    Inherit,
    Discard,
}

impl Cmd {
    fn new(program: String, args: Vec<String>) -> Self {
        Self {
            program,
            args,
            cwd: None,
            env: HashMap::new(),
        }
    }

    fn command(&self) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(&self.program);
        command.args(&self.args);
        if let Some(cwd) = &self.cwd {
            command.current_dir(cwd);
        }
        command.envs(&self.env);
        // 脚本结束 abort 后台任务时连带终止子进程, 否则成为孤儿进程
        command.kill_on_drop(true);
        command
    }

    /// 等待退出并返回 stdout; 非零退出码报错 (后台执行见 spawn)
    async fn exec(&self) -> LuaResult<String> {
        let output = self
            .command()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;
        if !output.status.success() {
            return Err(LuaError::RuntimeError(format!(
                "command `{}` exited with status {}: {}",
                self.program,
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// 等待退出, 子进程输出实时透传到终端 (构建类任务用; exec 是捕获输出); 非零退出码报错
    async fn run(&self) -> LuaResult<()> {
        let status = self.command().status().await?;
        if !status.success() {
            return Err(LuaError::RuntimeError(format!(
                "command `{}` exited with status {status}",
                self.program
            )));
        }
        Ok(())
    }

    /// 等待退出并返回 { code, stdout, stderr } (stdout/stderr 原样不 trim); 非零退出码不报错, 信号终止 code = -1
    async fn output(&self, lua: &Lua) -> LuaResult<LuaTable> {
        let output = self
            .command()
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await?;
        let result = lua.create_table()?;
        result.set("code", output.status.code().unwrap_or(-1))?;
        result.set(
            "stdout",
            String::from_utf8_lossy(&output.stdout).to_string(),
        )?;
        result.set(
            "stderr",
            String::from_utf8_lossy(&output.stderr).to_string(),
        )?;
        Ok(result)
    }

    /// 后台启动并立即返回句柄; OutputMode::Inherit: 子进程输出继承终端 (Discard 则丢弃); 退出码由后台任务记录, wait 失败走 report_error 并记 -1
    fn spawn(&self, lua: &Lua, out: OutputMode) -> LuaResult<Spawned> {
        let mut command = self.command();
        if matches!(out, OutputMode::Inherit) {
            command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        } else {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        let mut child = command.spawn()?;
        let pid = child.id();
        let (exit_tx, exit_rx) = watch::channel(None);
        let kill = Arc::new(Notify::new());
        let state = RuntimeState::get(lua);
        let report_state = state.clone();
        let task_exit = exit_tx.clone();
        let task_kill = kill.clone();
        // 脚本结束/rt.exit 时终止尚未退出的子进程并等退出码落地, 否则 abort 中断记录任务, wait 永远拿不到状态
        let hook_kill = kill.clone();
        let hook_exit = exit_rx.clone();
        let hook_id = state.on_shutdown(Box::new(move || {
            let kill = hook_kill.clone();
            let mut exit = hook_exit.clone();
            Box::pin(async move {
                kill.notify_one();
                let _ = exit.wait_for(|code| code.is_some()).await;
            })
        }));
        let handle = tokio::spawn(async move {
            let status = tokio::select! {
                r = child.wait() => r,
                _ = task_kill.notified() => {
                    // kill 已自行退出的进程会失败: 无论成败都以 wait 的真实退出状态为准
                    let _ = child.kill().await;
                    child.wait().await
                },
            };
            match status {
                Ok(status) => {
                    task_exit.send_replace(Some(status.code().unwrap_or(-1)));
                }
                Err(e) => {
                    report_state
                        .report_error("command spawn", &format!("{e}"))
                        .await;
                    task_exit.send_replace(Some(-1));
                }
            }
            // 子进程已退出: 撤销 shutdown 钩子, 否则反复 spawn 会无限累积
            report_state.off_shutdown(hook_id);
        });
        state.track_auto(handle.abort_handle());
        Ok(Spawned {
            program: self.program.clone(),
            pid,
            exit_tx,
            exit_rx,
            kill,
        })
    }
}

impl LuaUserData for Cmd {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        // setter 返回自身 (clone 的新 userdata), 支持链式调用
        methods.add_method_mut("arg", |_, this, arg: String| {
            this.args.push(arg);
            Ok(this.clone())
        });
        methods.add_method_mut("args", |_, this, args: Vec<String>| {
            this.args.extend(args);
            Ok(this.clone())
        });
        methods.add_method_mut("cwd", |_, this, cwd: String| {
            this.cwd = Some(cwd);
            Ok(this.clone())
        });
        methods.add_method_mut("env", |_, this, env: HashMap<String, String>| {
            this.env.extend(env);
            Ok(this.clone())
        });
        methods.add_async_method("exec", |_, this, _: ()| async move { this.exec().await });
        methods.add_async_method("run", |_, this, _: ()| async move { this.run().await });
        methods.add_async_method("output", |lua, this, _: ()| async move {
            this.output(&lua).await
        });
        // out 缺省 true
        methods.add_method("spawn", |lua, this, out: Option<bool>| {
            this.spawn(
                lua,
                if out.unwrap_or(true) {
                    OutputMode::Inherit
                } else {
                    OutputMode::Discard
                },
            )
        });
    }
}

impl LuaUserData for Spawned {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("pid", |_, this, _: ()| Ok(this.pid));
        methods.add_method("exit_code", |_, this, _: ()| Ok(*this.exit_tx.borrow()));
        // 已退出则无操作
        methods.add_method("kill", |_, this, _: ()| {
            this.kill.notify_one();
            Ok(())
        });
        // 返回退出码 (非零不报错); timeout_ms 超时则报错
        methods.add_async_method("wait", |_, this, timeout_ms: Option<u64>| async move {
            let mut rx = this.exit_rx.clone();
            let wait = rx.wait_for(|code| code.is_some());
            if let Some(ms) = timeout_ms {
                tokio::time::timeout(Duration::from_millis(ms), wait)
                    .await
                    .map_err(|_| {
                        LuaError::RuntimeError(format!(
                            "timeout waiting for command `{}` after {ms}ms",
                            this.program
                        ))
                    })?
                    .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
            } else {
                wait.await
                    .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
            }
            Ok(this.exit_rx.borrow().unwrap_or(-1))
        });
    }
}

impl LuaModule for CmdModule {
    const NAME: &'static str = "cmd";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<Cmd>(|_| {})?;
        lua.register_userdata_type::<Spawned>(|_| {})?;
        let module = lua.create_table()?;
        module.set(
            "new",
            lua.create_function(|_, program: String| Ok(Cmd::new(program, Vec::new())))?,
        )?;
        module.set(
            "exec",
            lua.create_async_function(
                |_, (program, args): (String, LuaVariadic<String>)| async move {
                    Cmd::new(program, args.to_vec()).exec().await
                },
            )?,
        )?;
        module.set(
            "output",
            lua.create_async_function(
                |lua, (program, args): (String, LuaVariadic<String>)| async move {
                    Cmd::new(program, args.to_vec()).output(&lua).await
                },
            )?,
        )?;
        module.set(
            "run",
            lua.create_async_function(
                |_, (program, args): (String, LuaVariadic<String>)| async move {
                    Cmd::new(program, args.to_vec()).run().await
                },
            )?,
        )?;
        module.set(
            "spawn",
            lua.create_function(
                |lua, (program, out, args): (String, bool, LuaVariadic<String>)| {
                    Cmd::new(program, args.to_vec()).spawn(
                        lua,
                        if out {
                            OutputMode::Inherit
                        } else {
                            OutputMode::Discard
                        },
                    )
                },
            )?,
        )?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod cmd_test {
    use mlua::prelude::*;

    use crate::core::state::RuntimeState;
    use crate::module::std::cmd::CmdModule;
    use crate::module::testing;

    /// 跨平台: PROG PRE <line> 即执行一条 shell 命令行 (Windows: cmd /C, 其他: sh -c)
    fn set_shell_globals(lua: &Lua, dirname: &str) {
        let (prog, pre, out_err, echo_env, print_cwd, sleep, exit3): (
            &str,
            &str,
            &str,
            &str,
            &str,
            &str,
            &str,
        ) = if cfg!(windows) {
            (
                "cmd",
                "/C",
                "echo out&echo err 1>&2&exit 3",
                "echo %RUA_T%",
                "cd",
                "ping -n 3 127.0.0.1 >nul",
                "exit 3",
            )
        } else {
            (
                "sh",
                "-c",
                "echo out; echo err 1>&2; exit 3",
                "echo $RUA_T",
                "pwd",
                "sleep 2",
                "exit 3",
            )
        };
        for (k, v) in [
            ("PROG", prog),
            ("PRE", pre),
            ("OUT_ERR", out_err),
            ("ECHO_ENV", echo_env),
            ("PRINT_CWD", print_cwd),
            ("SLEEP", sleep),
            ("EXIT3", exit3),
            ("dirname", dirname),
        ] {
            lua.globals().set(k, v).unwrap();
        }
    }

    #[tokio::test]
    async fn output_builder_and_exit_errors() {
        let lua = testing::lua_with::<CmdModule>();
        let dir = std::env::temp_dir().join(format!("rua-cmd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        lua.globals()
            .set("dir", dir.to_string_lossy().to_string())
            .unwrap();
        set_shell_globals(lua, dir.file_name().unwrap().to_str().unwrap());
        lua.load(
            r#"
            local cmd = require('cmd')
            -- output: 非零不报错, stdout/stderr 原样, code 为退出码
            local r = cmd.output(PROG, PRE, OUT_ERR)
            assert(r.code == 3, r.code)
            assert(r.stdout:find('out', 1, true) and r.stderr:find('err', 1, true))
            -- exec 非零报错文本
            local ok, err = pcall(cmd.exec, PROG, PRE, EXIT3)
            assert(not ok and tostring(err):find('exited with status', 1, true))
            -- 构造器: args / cwd / env (叠加到当前环境), 可反复执行
            local c = cmd.new(PROG):args({ PRE, ECHO_ENV }):cwd(dir):env({ RUA_T = 'env-ok' })
            assert(c:exec() == 'env-ok' and c:exec() == 'env-ok')
            local cwd_out = cmd.new(PROG):arg(PRE):cwd(dir):arg(PRINT_CWD):exec()
            assert(cwd_out:find(dirname, 1, true), cwd_out)
            -- 未设置 cwd 时使用进程 cwd; output 返回 code 0
            assert(cmd.new(PROG):arg(PRE):arg('echo ok'):output().stdout:find('ok', 1, true))
            "#,
        )
        .exec_async()
        .await
        .unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[tokio::test]
    async fn spawn_handle_wait_kill() {
        let lua = testing::lua_with::<CmdModule>();
        set_shell_globals(lua, "");
        lua.load(
            r#"
            local cmd = require('cmd')
            -- 模块函数 spawn 返回句柄: pid / wait 返回退出码 (非零不报错) / exit_code; 已退出后 kill 无操作
            local h = cmd.spawn(PROG, false, PRE, EXIT3)
            assert(type(h:pid()) == 'number')
            assert(h:wait() == 3 and h:exit_code() == 3)
            h:kill()
            -- 构造器 spawn: wait 超时报错, kill 后 wait 立即返回且 exit_code 一致
            local s = cmd.new(PROG):args({ PRE, SLEEP }):spawn(false)
            local ok, err = pcall(function() return s:wait(200) end)
            assert(not ok and tostring(err):find('timeout waiting for command', 1, true))
            assert(s:exit_code() == nil)
            s:kill()
            local code = s:wait(5000)
            assert(code ~= 0 and s:exit_code() == code)
            "#,
        )
        .exec_async()
        .await
        .unwrap();
        // 子进程退出后钩子已撤销, 反复 spawn 不会累积
        assert_eq!(
            RuntimeState::get(lua).shutdown_hook_count(),
            0,
            "exited spawns must drop their shutdown hook"
        );
    }

    #[tokio::test]
    async fn spawn_killed_on_shutdown() {
        let lua = testing::lua_with::<CmdModule>();
        set_shell_globals(lua, "");
        lua.load(
            r#"
            local cmd = require('cmd')
            spawn_h = cmd.spawn(PROG, false, PRE, SLEEP)
            "#,
        )
        .exec()
        .unwrap();
        RuntimeState::get(lua).shutdown().await;
        lua.load("assert(spawn_h:wait(5000) ~= 0)")
            .exec_async()
            .await
            .unwrap();
    }
}
