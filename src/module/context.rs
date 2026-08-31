use std::time::Duration;

use mlua::prelude::*;

use crate::{core::util, module::LuaModule};

pub struct ContextModule;

impl ContextModule {
    fn scheduled(lua: &Lua, (chunk, interval): (LuaValue, u64)) -> LuaResult<LuaFunction> {
        let func = Self::parse_value(lua, chunk)?.ok_or_else(|| {
            LuaError::RuntimeError("chunk must be a function or a script path".to_string())
        })?;
        if interval == 0 {
            return Err(LuaError::RuntimeError(
                "scheduled interval cannot be empty".to_string(),
            ));
        }
        let d = Duration::from_millis(interval);
        let abort = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(d);
            loop {
                ticker.tick().await;
                if let Err(e) = func.call_async::<()>(()).await {
                    println!("scheduled run error: {}", e);
                }
            }
        })
        .abort_handle();
        lua.create_function(move |_, _: ()| {
            abort.abort();
            Ok(())
        })
    }

    async fn execute(lua: Lua, chunk: LuaValue) -> LuaResult<()> {
        match chunk {
            LuaValue::Function(func) => {
                func.call_async::<()>(()).await?;
            }
            LuaValue::String(script) => {
                let s = script.to_str()?;
                let s = util::check_file_path(&s)?;
                lua.load(s).exec_async().await?;
            }
            _ => {}
        };
        Ok(())
    }

    fn load_func(lua: &Lua, script: String) -> LuaResult<LuaFunction> {
        let s = util::check_file_path(&script)?;
        let f = lua.load(s).eval::<LuaFunction>()?;
        Ok(f)
    }

    fn parse_value(lua: &Lua, chunk: LuaValue) -> LuaResult<Option<LuaFunction>> {
        Ok(match chunk {
            LuaValue::Function(func) => Some(func),
            LuaValue::String(script) => {
                let s = script.to_str()?;
                let s = util::check_file_path(&s)?;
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

impl LuaModule for ContextModule {
    const NAME: &'static str = "context";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("scheduled", lua.create_function(Self::scheduled)?)?;
        module.set("execute", lua.create_async_function(Self::execute)?)?;
        module.set("load_func", lua.create_function(Self::load_func)?)?;
        module.set("ctrl_c", lua.create_async_function(Self::ctrl_c)?)?;
        lua.register_module("context", module)?;
        Ok(())
    }
}
