use std::time::Duration;

use mlua::prelude::*;

use crate::module::LuaModule;

pub enum TaskType {
    Once,
    Loop,
    Delay,
}

impl FromLua for TaskType {
    fn from_lua(value: mlua::Value, _lua: &Lua) -> LuaResult<Self> {
        if !value.is_string() {
            return Err(mlua::Error::RuntimeError(
                "type error, can not convert to TaskType".to_string(),
            ));
        }
        match value.as_string() {
            Some(v) => {
                if v.eq("once") {
                    Ok(Self::Once)
                } else if v.eq("loop") {
                    Ok(Self::Loop)
                } else if v.eq("delay") {
                    Ok(Self::Delay)
                } else {
                    Err(mlua::Error::RuntimeError(
                        "value error, can not convert to TaskType".to_string(),
                    ))
                }
            }
            None => Err(mlua::Error::RuntimeError(
                "value is empty, can not convert to TaskType".to_string(),
            )),
        }
    }
}

pub struct TaskModule {
    r#type: TaskType,
    handler: LuaFunction,
    interval: Option<u64>,
    abort: Option<tokio::task::AbortHandle>,
}

impl TaskModule {
    fn new(
        _lua: &Lua,
        (r#type, handler, interval): (TaskType, LuaFunction, Option<u64>),
    ) -> LuaResult<Self> {
        Ok(Self {
            r#type,
            handler,
            interval,
            abort: None,
        })
    }

    /// Runs the handler once; returns false when the caller should stop looping.
    async fn tick(handler: &LuaFunction, args: Option<LuaTable>) -> bool {
        match handler.call_async::<Option<bool>>(args).await {
            Ok(v) => v.unwrap_or(true),
            Err(e) => {
                println!("task run error: {}", e);
                true
            }
        }
    }

    /// Spawns the loop/delay task; `delay_first` sleeps one interval before the first run.
    fn spawn_task(
        handler: LuaFunction,
        interval: u64,
        delay_first: bool,
        times: Option<u16>,
        args: Option<LuaTable>,
    ) -> tokio::task::AbortHandle {
        let d = Duration::from_millis(interval);
        tokio::spawn(async move {
            if delay_first {
                tokio::time::sleep(d).await;
            }
            let mut ticker = tokio::time::interval(d);
            match times {
                None => loop {
                    ticker.tick().await;
                    if !Self::tick(&handler, args.clone()).await {
                        break;
                    }
                },
                Some(n) => {
                    for _ in 0..n {
                        ticker.tick().await;
                        if !Self::tick(&handler, args.clone()).await {
                            break;
                        }
                    }
                }
            }
        })
        .abort_handle()
    }
}

impl LuaUserData for TaskModule {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method_mut("run", async |_lua, mut this, args: Option<LuaTable>| {
            match this.r#type {
                TaskType::Once => {
                    this.handler.call_async::<Option<bool>>(args).await?;
                }
                TaskType::Loop => {
                    let interval = this.interval.unwrap_or(0);
                    if interval == 0 {
                        return Err(mlua::Error::RuntimeError(
                            "loop task interval cannot be empty".to_string(),
                        ));
                    }
                    this.abort = Some(Self::spawn_task(
                        this.handler.clone(),
                        interval,
                        false,
                        None,
                        args,
                    ));
                }
                TaskType::Delay => {
                    let interval = this.interval.unwrap_or(0);
                    if interval == 0 {
                        return Err(mlua::Error::RuntimeError(
                            "delay task interval cannot be empty".to_string(),
                        ));
                    }
                    this.abort = Some(Self::spawn_task(
                        this.handler.clone(),
                        interval,
                        true,
                        Some(1),
                        args,
                    ));
                }
            };
            Ok(())
        });

        methods.add_async_method_mut(
            "repeat_run",
            async |_lua, mut this, (count, args): (u16, Option<LuaTable>)| {
                match this.r#type {
                    TaskType::Delay => {
                        if count == 0 {
                            return Ok(());
                        }
                        let interval = this.interval.unwrap_or(0);
                        if interval == 0 {
                            return Err(mlua::Error::RuntimeError(
                                "delay task interval cannot be empty".to_string(),
                            ));
                        }
                        this.abort = Some(Self::spawn_task(
                            this.handler.clone(),
                            interval,
                            true,
                            Some(count),
                            args,
                        ));
                    }
                    _ => {
                        return Err(mlua::Error::RuntimeError(
                            "repeat only delay task are supported".to_string(),
                        ));
                    }
                }
                Ok(())
            },
        );

        methods.add_method_mut("stop", |_lua, this, _: ()| {
            if let Some(handle) = this.abort.take() {
                handle.abort();
            }
            Ok(())
        });
    }
}

impl LuaModule for TaskModule {
    const NAME: &'static str = "task";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<Self>(|_| {})?;
        let module = lua.create_table()?;
        module.set("new", lua.create_function(Self::new)?)?;
        lua.register_module("task", module)?;
        Ok(())
    }
}

#[cfg(test)]
mod task_test {
    use std::time::Duration;

    use mlua::prelude::*;

    use crate::module::{LuaModule, task::TaskModule};

    async fn global_count(lua: &Lua) -> i64 {
        lua.globals().get("count").unwrap()
    }

    #[tokio::test]
    async fn once_test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        TaskModule::registry(lua).unwrap();
        lua.load(
            r#"
        count = 0
        local task = require('task')
        local once_task = task.new('once', function() count = count + 1 end)
        once_task:run()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        assert_eq!(global_count(lua).await, 1);
    }

    #[tokio::test]
    async fn loop_test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        TaskModule::registry(lua).unwrap();
        lua.load(
            r#"
        count = 0
        local task = require('task')
        loop_task = task.new('loop', function() count = count + 1 return true end, 10)
        loop_task:run()
        "#,
        )
        .exec()
        .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(global_count(lua).await >= 1);
        lua.load("loop_task:stop()").exec().unwrap();
        let stopped = global_count(lua).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(global_count(lua).await, stopped);
    }

    #[tokio::test]
    async fn delay_test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        TaskModule::registry(lua).unwrap();
        lua.load(
            r#"
        count = 0
        local task = require('task')
        local delay_task = task.new('delay', function() count = count + 1 end, 30)
        delay_task:run()
        "#,
        )
        .exec()
        .unwrap();
        assert_eq!(global_count(lua).await, 0);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(global_count(lua).await, 1);
    }

    #[tokio::test]
    async fn repeat_run_test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        TaskModule::registry(lua).unwrap();
        lua.load(
            r#"
        count = 0
        local task = require('task')
        local delay_task = task.new('delay', function() count = count + 1 return true end, 10)
        delay_task:repeat_run(3)
        "#,
        )
        .exec()
        .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(global_count(lua).await, 3);
    }
}
