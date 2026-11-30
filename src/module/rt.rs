use std::path::Path;

use mlua::AnyUserData;
use mlua::prelude::*;

use crate::core::state::RuntimeState;
use crate::module::LuaModule;
use crate::module::task::TaskModule;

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

    async fn wait_ctrl_c(_lua: Lua, _: ()) -> LuaResult<()> {
        tokio::signal::ctrl_c().await?;
        Ok(())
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
    use crate::module::rt::RtModule;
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
}
