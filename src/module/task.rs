use std::time::Duration;

use mlua::prelude::*;

use crate::module::StatelessModule;

pub enum TaskType {
    Once,
    Loop,
    Delay,
}

impl FromLua for TaskType {
    fn from_lua(value: mlua::Value, _lua: &Lua) -> LuaResult<Self> {
        if !value.is_string() {
            return Err(mlua::Error::RuntimeError(
                "type error, can not conver to TaskType".to_string(),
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
                        "value error, can not conver to TaskType".to_string(),
                    ))
                }
            }
            None => Err(mlua::Error::RuntimeError(
                "value is empty, can not conver to TaskType".to_string(),
            )),
        }
    }
}

pub struct TaskModule {
    r#type: TaskType,
    handler: LuaFunction,
    interval: Option<u64>,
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
        })
    }
}

impl LuaUserData for TaskModule {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method("run", async |_lua, this, args: Option<LuaTable>| {
            match this.r#type {
                TaskType::Once => {
                    if let Err(e) = this.handler.call_async::<bool>(args.clone()).await {
                        log::error!("once task run error: {}", e);
                    }
                }
                TaskType::Loop => {
                    let interval = this.interval.unwrap_or(0);
                    if interval == 0 {
                        return Err(mlua::Error::RuntimeError(
                            "loop task interval cannot be empty".to_string(),
                        ));
                    }
                    let d = Duration::from_millis(interval);
                    let handler = this.handler.clone();
                    tokio::spawn(async move {
                        let mut interval = tokio::time::interval(d);
                        loop {
                            interval.tick().await;
                            match handler.call_async::<bool>(args.clone()).await {
                                Ok(r) => {
                                    if !r {
                                        break;
                                    }
                                }
                                Err(e) => log::error!("loop task run error: {}", e),
                            }
                        }
                    });
                }
                TaskType::Delay => {
                    let interval = this.interval.unwrap_or(0);
                    if interval == 0 {
                        return Err(mlua::Error::RuntimeError(
                            "delay task interval cannot be empty".to_string(),
                        ));
                    }
                    let d = Duration::from_millis(interval);
                    let handler = this.handler.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(d).await;
                        if let Err(e) = handler.call_async::<bool>(args.clone()).await {
                            log::error!("delay task run error: {}", e);
                        }
                    });
                }
            };
            Ok(())
        });

        methods.add_async_method(
            "repeat_run",
            async |_lua, this, (count, args): (u16, Option<LuaTable>)| {
                match this.r#type {
                    TaskType::Delay => {
                        if count == 0 {
                            return Ok(());
                        }
                        let mut count = count;
                        let interval = this.interval.unwrap_or(0);
                        if interval == 0 {
                            return Err(mlua::Error::RuntimeError(
                                "delay task interval cannot be empty".to_string(),
                            ));
                        }
                        let d = Duration::from_millis(interval);
                        let handler = this.handler.clone();
                        tokio::spawn(async move {
                            let mut interval = tokio::time::interval(d);
                            loop {
                                interval.tick().await;
                                match handler.call_async::<bool>(args.clone()).await {
                                    Ok(r) => {
                                        if !r {
                                            break;
                                        }
                                    }
                                    Err(e) => log::error!("repeat run error: {}", e),
                                }
                                count = count - 1;
                                if count == 0 {
                                    break;
                                }
                            }
                        });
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
    }
}

impl StatelessModule for TaskModule {
    fn registry(lua: &mlua::Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<Self>(|_| {})?;
        let module = lua.create_table()?;
        module.set("new", lua.create_function(Self::new)?)?;
        lua.register_module("task", module)?;
        Ok(())
    }
}

#[cfg(test)]
mod task_test {
    use mlua::Lua;

    use crate::module::{StatelessModule, task::TaskModule};

    #[test]
    fn once_test() {
        let lua = Lua::new();
        TaskModule::registry(&lua).unwrap();
        lua.load(
            r#"
        local task = require('task')
        local handler = function() 
            print('once task')
        end
        local once_task = task.new('once', handler, nil)
        once_task:run()
        "#,
        )
        .exec()
        .unwrap();
    }

    #[tokio::test]
    async fn loop_test() {
        let lua = Lua::new();
        TaskModule::registry(&lua).unwrap();
        lua.load(
            r#"
        local task = require('task')
        local handler1 = function() 
            print('loop task 1')
        end
        local handler2 = function() 
            print('loop task 2')
        end
        local loop_task1 = task.new('loop', handler1, 1000)
        local loop_task2 = task.new('loop', handler2, 2000)
        loop_task1:run()
        loop_task2:run()
        "#,
        )
        .exec()
        .unwrap();
        tokio::signal::ctrl_c().await.unwrap();
    }

    #[tokio::test]
    async fn delay_test() {
        let lua = Lua::new();
        TaskModule::registry(&lua).unwrap();
        lua.load(
            r#"
        local task = require('task')
        local handler = function() 
            print('delay task')
        end
        local delay_task = task.new('delay', handler, 5000)
        delay_task:run()
        "#,
        )
        .exec()
        .unwrap();
        tokio::signal::ctrl_c().await.unwrap();
    }

    #[tokio::test]
    async fn run_delay_test() {
        let lua = Lua::new();
        TaskModule::registry(&lua).unwrap();
        lua.load(
            r#"
        local task = require('task')
        local handler = function() 
            print('delay task')
        end
        local delay_task = task.new('delay', handler, 1000)
        delay_task:repeat(5)
        "#,
        )
        .exec()
        .unwrap();
        tokio::signal::ctrl_c().await.unwrap();
    }
}
