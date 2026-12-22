use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use mlua::AnyUserData;
use mlua::prelude::*;

use crate::core::state::RuntimeState;
use crate::module::LuaModule;
use crate::module::rt::task::TaskModule;

pub struct RtModule;

impl RtModule {
    /// 定时执行函数/脚本; 复用 task 的 loop 调度 (统一超时/错误上报/"return false 结束"语义),
    /// 返回任务句柄, 用 :stop() 停止
    fn schedule(
        lua: &Lua,
        (chunk, interval, timeout_ms): (LuaValue, u64, Option<u64>),
    ) -> LuaResult<AnyUserData> {
        let func = Self::parse_value(lua, chunk)?.ok_or_else(|| {
            LuaError::RuntimeError("chunk must be a function or a script path".to_string())
        })?;
        if interval == 0 {
            return Err(LuaError::RuntimeError(
                "schedule interval cannot be empty".to_string(),
            ));
        }
        let state = RuntimeState::get(lua);
        let mut task = TaskModule::new_loop(func, interval, timeout_ms);
        task.start(&state, None)?;
        lua.create_userdata(task)
    }
    async fn execute(lua: Lua, chunk: LuaValue) -> LuaResult<()> {
        match chunk {
            LuaValue::Function(func) => {
                func.call_async::<()>(()).await?;
            }
            LuaValue::String(script) => {
                let s = script.to_str()?;
                let s = check_file_path(&s)?;
                lua.load(s).exec_async().await?;
            }
            _ => {
                return Err(LuaError::RuntimeError(
                    "chunk must be a function or a script path".to_string(),
                ));
            }
        };
        Ok(())
    }

    fn load_func(lua: &Lua, script: String) -> LuaResult<LuaFunction> {
        let s = check_file_path(&script)?;
        let f = lua.load(s).eval::<LuaFunction>()?;
        Ok(f)
    }

    fn parse_value(lua: &Lua, chunk: LuaValue) -> LuaResult<Option<LuaFunction>> {
        Ok(match chunk {
            LuaValue::Function(func) => Some(func),
            LuaValue::String(script) => {
                let s = script.to_str()?;
                let s = check_file_path(&s)?;
                Some(lua.load(s).eval::<LuaFunction>()?)
            }
            _ => None,
        })
    }

    /// 以指定退出码结束进程: 先执行 on_shutdown 钩子与资源关闭, 再退出 (os.exit 会跳过这些)
    async fn exit(lua: Lua, code: Option<i32>) -> LuaResult<()> {
        RuntimeState::get(&lua).shutdown().await;
        if let Err(e) = std::io::stdout().flush() {
            eprintln!("rt.exit: failed to flush stdout: {e}");
        }
        std::process::exit(code.unwrap_or(0));
    }

    /// 等待 Ctrl+C 结束; Unix 下 SIGTERM 同样结束等待
    async fn wait_ctrl_c(_lua: Lua, _: ()) -> LuaResult<()> {
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
            tokio::select! {
                r = tokio::signal::ctrl_c() => r?,
                _ = term.recv() => {}
            }
        }
        #[cfg(windows)]
        tokio::signal::ctrl_c().await?;
        Ok(())
    }

    /// 休眠(毫秒); 异步等待, 期间其他 handler / spawn 照常运行
    async fn sleep(_: Lua, timeout: u64) -> LuaResult<()> {
        tokio::time::sleep(Duration::from_millis(timeout)).await;
        Ok(())
    }

    /// 并发执行函数并立即返回句柄; :wait 取 fn 的返回值 (可选超时 ms), :stop 中止
    fn spawn(lua: &Lua, (func, args): (LuaFunction, Option<LuaTable>)) -> LuaResult<AnyUserData> {
        let state = RuntimeState::get(lua);
        let report_state = state.clone();
        let (tx, rx) = tokio::sync::watch::channel(None);
        let task_tx = tx.clone();
        let handle = tokio::spawn(async move {
            let result = match func.call_async::<LuaMultiValue>(args).await {
                Ok(v) => Ok(v),
                Err(e) => Err(e.to_string()),
            };
            // 句柄已被丢弃却失败: 不能静默
            if task_tx.receiver_count() == 0
                && let Err(e) = &result
            {
                report_state.report_error("rt.spawn", e).await;
            }
            task_tx.send_replace(Some(result));
        });
        // 发送端不留在句柄里: 任务被 abort 时 wait 收到通道关闭而非永久等待
        drop(tx);
        state.track_auto(handle.abort_handle());
        lua.create_userdata(JoinHandle {
            result_rx: rx,
            abort: Some(handle.abort_handle()),
        })
    }
}

/// rt.spawn 的句柄: fn 在后台执行, :wait 取返回值, :stop 中止
pub struct JoinHandle {
    result_rx: tokio::sync::watch::Receiver<Option<Result<LuaMultiValue, String>>>,
    abort: Option<tokio::task::AbortHandle>,
}

impl LuaUserData for JoinHandle {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method("wait", |_, this, timeout_ms: Option<u64>| {
            // 借用不进 async 块: 与 :stop 等并发调用争抢 userdata 借用会互相卡死
            let mut rx = this.result_rx.clone();
            async move {
                let wait = rx.wait_for(|r| r.is_some());
                let closed = || LuaError::RuntimeError("rt.spawn task was aborted".to_string());
                match timeout_ms {
                    Some(ms) => {
                        tokio::time::timeout(Duration::from_millis(ms), wait)
                            .await
                            .map_err(|_| {
                                LuaError::RuntimeError(format!(
                                    "timeout waiting for rt.spawn after {ms}ms"
                                ))
                            })?
                            .map_err(|_| closed())?;
                    }
                    None => {
                        wait.await.map_err(|_| closed())?;
                    }
                }
                match rx.borrow().as_ref() {
                    Some(Ok(values)) => Ok(values.clone()),
                    Some(Err(e)) => Err(LuaError::RuntimeError(e.clone())),
                    None => Err(closed()),
                }
            }
        });
        // 已中止则无操作
        methods.add_method_mut("stop", |_, this, _: ()| {
            if let Some(h) = this.abort.take() {
                h.abort();
            }
            Ok(())
        });
    }
}

/// 检查文件
pub(crate) fn check_file_path(path: &str) -> anyhow::Result<&Path> {
    let path = Path::new(path);
    if !path.exists() || !path.is_file() {
        return Err(anyhow::anyhow!("file path does not exist or is not a file"));
    }
    Ok(path)
}

impl LuaModule for RtModule {
    const NAME: &'static str = "rt";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("schedule", lua.create_function(Self::schedule)?)?;
        module.set("execute", lua.create_async_function(Self::execute)?)?;
        module.set("load_func", lua.create_function(Self::load_func)?)?;
        module.set("wait_ctrl_c", lua.create_async_function(Self::wait_ctrl_c)?)?;
        module.set("sleep", lua.create_async_function(Self::sleep)?)?;
        module.set("spawn", lua.create_function(Self::spawn)?)?;
        module.set("exit", lua.create_async_function(Self::exit)?)?;
        module.set(
            "on_shutdown",
            lua.create_function(|lua, f: LuaFunction| {
                // 注册退出前清理钩子: 在 mqtt 断开 / mysql 连接池关闭之前按注册倒序执行
                RuntimeState::get(lua).on_lua_shutdown(f);
                Ok(())
            })?,
        )?;
        module.set(
            "on_error",
            lua.create_function(|lua, handler: LuaFunction| {
                // 注册后台失败钩子: task/rt.schedule/mqtt/cmd 的后台错误回调 handler(source, err)
                RuntimeState::get(lua).set_error_handler(handler);
                Ok(())
            })?,
        )?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use std::time::Duration;

    use crate::module::rt::rt::RtModule;
    use crate::module::testing;

    // 离线可跑: 非法 chunk / 非法间隔 / 不存在的脚本都返回 Lua 错误, 不静默忽略
    #[tokio::test]
    async fn error_paths_test() {
        let lua = testing::lua_with::<RtModule>();
        lua.load(
            r#"
        local rt = require('rt')
        assert(not pcall(rt.schedule, 42, 100))
        assert(not pcall(rt.schedule, function() end, 0))
        assert(not pcall(rt.schedule, './nope.lua', 100))
        assert(not pcall(rt.load_func, './nope.lua'))
        assert(not pcall(rt.execute, 42))
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn spawn_wait_and_stop() {
        let lua = testing::lua_with::<RtModule>();
        lua.load(
            r#"
        local rt = require('rt')
        -- 多值返回透传, args 以 table 传给 fn
        local a = rt.spawn(function(args) return args.n, "b" end, { n = 1 })
        local x, y = a:wait()
        assert(x == 1 and y == "b")
        -- fn 报错: wait 原样抛出
        local ok, err = pcall(function() rt.spawn(function() error("boom") end):wait() end)
        assert(not ok and tostring(err):find("boom", 1, true), err)
        -- 超时: fn 卡在 wait_ctrl_c 上 (无信号即不返回), wait(50) 超时报错
        slow = rt.spawn(function() rt.wait_ctrl_c() end)
        local ok2, err2 = pcall(function() return slow:wait(50) end)
        assert(not ok2 and tostring(err2):find("timeout waiting for rt.spawn", 1, true), err2)
        -- stop 中止后 wait 报 aborted, 不会永久等待
        slow:stop()
        local ok3, err3 = pcall(function() return slow:wait(2000) end)
        assert(not ok3 and tostring(err3):find("aborted", 1, true), err3)
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn sleep_test() {
        let lua = testing::lua_with::<RtModule>();
        let start = std::time::Instant::now();
        lua.load("require('rt').sleep(50)")
            .exec_async()
            .await
            .unwrap();
        assert!(start.elapsed() >= Duration::from_millis(50));
    }
}
