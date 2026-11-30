use std::path::Path;

use mlua::prelude::*;
use mlua::AnyUserData;

use crate::core::state::RuntimeState;
use crate::module::task::TaskModule;
use crate::module::LuaModule;

pub struct RuntimeModule;

impl RuntimeModule {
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
            _ => {}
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

    async fn ctrl_c(_lua: Lua, _: ()) -> LuaResult<()> {
        tokio::signal::ctrl_c().await?;
        Ok(())
    }
}

/// 检查文件
fn check_file_path(path: &str) -> anyhow::Result<&Path> {
    let path = Path::new(path);
    if !path.exists() || !path.is_file() {
        return Err(anyhow::anyhow!("file path does not exist or is not a file"));
    }
    Ok(path)
}

impl LuaModule for RuntimeModule {
    const NAME: &'static str = "runtime";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("schedule", lua.create_function(Self::schedule)?)?;
        module.set("execute", lua.create_async_function(Self::execute)?)?;
        module.set("load_func", lua.create_function(Self::load_func)?)?;
        module.set("wait_ctrl_c", lua.create_async_function(Self::ctrl_c)?)?;
        module.set(
            "on_error",
            lua.create_function(|lua, handler: LuaFunction| {
                // 注册后台失败钩子: task/schedule/mqtt/command 的后台错误回调 handler(source, err)
                RuntimeState::get(lua).set_error_handler(handler);
                Ok(())
            })?,
        )?;
        lua.register_module("runtime", module)?;
        Ok(())
    }
}
