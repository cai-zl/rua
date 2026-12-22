use std::sync::Arc;
use std::time::Duration;

use mlua::prelude::*;

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

pub enum TaskType {
    Once,
    Loop,
    Delay,
    Cron,
}

impl FromLua for TaskType {
    fn from_lua(value: mlua::Value, _lua: &Lua) -> LuaResult<Self> {
        let ty = value.type_name();
        let mlua::Value::String(s) = value else {
            return Err(mlua::Error::RuntimeError(format!(
                "task type must be a string, got {ty}"
            )));
        };
        match s.to_str()?.as_ref() {
            "once" => Ok(Self::Once),
            "loop" => Ok(Self::Loop),
            "delay" => Ok(Self::Delay),
            "cron" => Ok(Self::Cron),
            other => Err(mlua::Error::RuntimeError(format!(
                "unknown task type `{other}`, expected once, loop, delay or cron"
            ))),
        }
    }
}

/// loop/delay 任务的首跑时机: Immediate = 立即首跑后按间隔循环; Delayed = 先睡一个间隔再首跑
#[derive(Clone, Copy)]
enum FirstRun {
    Immediate,
    Delayed,
}

pub struct TaskModule {
    r#type: TaskType,
    handler: LuaFunction,
    interval: Option<u64>,
    /// cron 任务的调度表达式解析结果; 仅 TaskType::Cron 时存在
    schedule: Option<cron::Schedule>,
    /// handler 单次执行超时(ms); 仅对后台执行的 loop/delay/cron 生效, 超时中断并上报 rt.on_error
    timeout_ms: Option<u64>,
    abort: Option<tokio::task::AbortHandle>,
}

impl TaskModule {
    fn new(
        lua: &Lua,
        (r#type, handler, sched, timeout_ms): (
            TaskType,
            LuaFunction,
            Option<LuaValue>,
            Option<u64>,
        ),
    ) -> LuaResult<Self> {
        let (interval, schedule) = match r#type {
            TaskType::Once => (None, None),
            TaskType::Loop | TaskType::Delay => (
                match sched {
                    Some(v) => Some(u64::from_lua(v, lua)?),
                    None => None,
                },
                None,
            ),
            TaskType::Cron => {
                let expr = match &sched {
                    Some(LuaValue::String(s)) => s.to_str()?.to_string(),
                    _ => {
                        return Err(LuaError::RuntimeError(
                            "cron task requires an expression".to_string(),
                        ));
                    }
                };
                // 5 段 (分 时 日 月 周) 补秒位; cron crate 要求秒在最前
                let expr = if expr.split_whitespace().count() == 5 {
                    format!("0 {expr}")
                } else {
                    expr
                };
                let schedule = expr.parse::<cron::Schedule>().map_err(|e| {
                    LuaError::RuntimeError(format!("invalid cron expression `{expr}`: {e}"))
                })?;
                (None, Some(schedule))
            }
        };
        Ok(Self {
            r#type,
            handler,
            interval,
            schedule,
            timeout_ms,
            abort: None,
        })
    }

    /// Runs the handler once; returns false when the caller should stop looping.
    async fn tick(
        state: &RuntimeState,
        handler: &LuaFunction,
        timeout_ms: Option<u64>,
        args: Option<LuaTable>,
    ) -> bool {
        let call = handler.call_async::<Option<bool>>(args);
        let result = match timeout_ms {
            Some(ms) => match tokio::time::timeout(Duration::from_millis(ms), call).await {
                Ok(r) => r,
                Err(_) => {
                    state
                        .report_error("task timeout", &format!("handler exceeded {ms}ms"))
                        .await;
                    return true;
                }
            },
            None => call.await,
        };
        match result {
            Ok(v) => v.unwrap_or(true),
            Err(e) => {
                state.report_error("task", &format!("{e}")).await;
                true
            }
        }
    }

    /// Spawns the loop/delay task; FirstRun::Delayed sleeps one interval before the first run.
    fn spawn_task(
        state: &Arc<RuntimeState>,
        handler: LuaFunction,
        interval: u64,
        first: FirstRun,
        times: Option<u16>,
        timeout_ms: Option<u64>,
        args: Option<LuaTable>,
    ) -> tokio::task::AbortHandle {
        let d = Duration::from_millis(interval);
        let task_state = state.clone();
        let handle = tokio::spawn(async move {
            if matches!(first, FirstRun::Delayed) {
                tokio::time::sleep(d).await;
            }
            match times {
                None => loop {
                    if !Self::tick(&task_state, &handler, timeout_ms, args.clone()).await {
                        break;
                    }
                    // 间隔从上次运行结束起算: handler 耗时超过间隔时, 下一次仍等满一个间隔,
                    // 避免背靠背连发 (tokio interval 的 Delay 遇错过节拍也是立即返回)
                    tokio::time::sleep(d).await;
                },
                Some(n) => {
                    for _ in 0..n {
                        if !Self::tick(&task_state, &handler, timeout_ms, args.clone()).await {
                            break;
                        }
                        tokio::time::sleep(d).await;
                    }
                }
            }
        });
        state.track_auto(handle.abort_handle());
        handle.abort_handle()
    }

    /// cron 调度: 上次运行结束后才取"现在"之后的下一个时间点, 错过的时刻不补跑
    fn spawn_cron(
        state: &Arc<RuntimeState>,
        handler: LuaFunction,
        schedule: cron::Schedule,
        timeout_ms: Option<u64>,
        args: Option<LuaTable>,
    ) -> tokio::task::AbortHandle {
        let task_state = state.clone();
        let handle = tokio::spawn(async move {
            while let Some(next) = schedule.upcoming(chrono::Local).next() {
                let wait = (next - chrono::Local::now()).to_std().unwrap_or_default();
                tokio::time::sleep(wait).await;
                if !Self::tick(&task_state, &handler, timeout_ms, args.clone()).await {
                    break;
                }
            }
        });
        state.track_auto(handle.abort_handle());
        handle.abort_handle()
    }

    /// 换掉旧的 AbortHandle 并中止旧循环, 避免重复 run()/repeat_run() 产生无法 stop 的孤儿任务
    fn replace_abort(&mut self, handle: tokio::task::AbortHandle) {
        if let Some(prev) = self.abort.replace(handle) {
            prev.abort();
        }
    }

    /// once 任务立即执行一次
    async fn run_once(&mut self, args: Option<LuaTable>) -> LuaResult<()> {
        match self.r#type {
            TaskType::Once => {
                self.handler.call_async::<Option<bool>>(args).await?;
                Ok(())
            }
            _ => Err(mlua::Error::RuntimeError(
                "run is only for once tasks, use start() for loop/delay/cron tasks".to_string(),
            )),
        }
    }

    /// loop/delay/cron 任务启动后台调度
    pub(crate) fn start(
        &mut self,
        state: &Arc<RuntimeState>,
        args: Option<LuaTable>,
    ) -> LuaResult<()> {
        let handle = match self.r#type {
            TaskType::Loop | TaskType::Delay => {
                let interval = self.interval.unwrap_or(0);
                if interval == 0 {
                    return Err(mlua::Error::RuntimeError(
                        "task interval cannot be empty".to_string(),
                    ));
                }
                match self.r#type {
                    TaskType::Delay => Self::spawn_task(
                        state,
                        self.handler.clone(),
                        interval,
                        FirstRun::Delayed,
                        Some(1),
                        self.timeout_ms,
                        args,
                    ),
                    _ => Self::spawn_task(
                        state,
                        self.handler.clone(),
                        interval,
                        FirstRun::Immediate,
                        None,
                        self.timeout_ms,
                        args,
                    ),
                }
            }
            TaskType::Cron => Self::spawn_cron(
                state,
                self.handler.clone(),
                self.schedule.clone().ok_or_else(|| {
                    mlua::Error::RuntimeError("cron task has no schedule".to_string())
                })?,
                self.timeout_ms,
                args,
            ),
            TaskType::Once => {
                return Err(mlua::Error::RuntimeError(
                    "start is only for loop/delay/cron tasks, use run() for once tasks".to_string(),
                ));
            }
        };
        self.replace_abort(handle);
        Ok(())
    }

    /// delay 专属: 延时间隔执行 n 次
    fn repeat_run(
        &mut self,
        state: &Arc<RuntimeState>,
        count: u16,
        args: Option<LuaTable>,
    ) -> LuaResult<()> {
        match self.r#type {
            TaskType::Delay => {}
            _ => {
                return Err(mlua::Error::RuntimeError(
                    "repeat only delay task are supported".to_string(),
                ));
            }
        }
        if count == 0 {
            return Ok(());
        }
        let interval = self.interval.unwrap_or(0);
        if interval == 0 {
            return Err(mlua::Error::RuntimeError(
                "task interval cannot be empty".to_string(),
            ));
        }
        let handle = Self::spawn_task(
            state,
            self.handler.clone(),
            interval,
            FirstRun::Delayed,
            Some(count),
            self.timeout_ms,
            args,
        );
        self.replace_abort(handle);
        Ok(())
    }

    /// rt.schedule 复用: 构造 loop 任务 (未启动)
    pub(crate) fn new_loop(handler: LuaFunction, interval: u64, timeout_ms: Option<u64>) -> Self {
        Self {
            r#type: TaskType::Loop,
            handler,
            interval: Some(interval),
            schedule: None,
            timeout_ms,
            abort: None,
        }
    }
}

impl LuaUserData for TaskModule {
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method_mut("run", async |_lua, mut this, args: Option<LuaTable>| {
            this.run_once(args).await
        });
        methods.add_async_method_mut("start", async |lua, mut this, args: Option<LuaTable>| {
            let state = RuntimeState::get(&lua);
            this.start(&state, args)
        });
        methods.add_async_method_mut(
            "repeat_run",
            async |lua, mut this, (count, args): (u16, Option<LuaTable>)| {
                let state = RuntimeState::get(&lua);
                this.repeat_run(&state, count, args)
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
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod task_test {
    use std::time::Duration;

    use mlua::AnyUserData;
    use mlua::prelude::*;

    use crate::module::LuaModule;
    use crate::module::rt::rt::RtModule;
    use crate::module::rt::task::TaskModule;
    #[cfg(feature = "std")]
    use crate::module::std::time::TimeModule;
    use crate::module::testing;

    async fn global_count(lua: &Lua) -> i64 {
        lua.globals().get("count").unwrap()
    }

    #[tokio::test]
    async fn once_test() {
        let lua = testing::lua_with::<TaskModule>();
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
        let lua = testing::lua_with::<TaskModule>();
        lua.load(
            r#"
        count = 0
        local task = require('task')
        loop_task = task.new('loop', function() count = count + 1 return true end, 10)
        loop_task:start()
        assert(not pcall(function() loop_task:run() end)) -- loop 只能 start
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
        let lua = testing::lua_with::<TaskModule>();
        lua.load(
            r#"
        count = 0
        local task = require('task')
        local delay_task = task.new('delay', function() count = count + 1 end, 30)
        delay_task:start()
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
        let lua = testing::lua_with::<TaskModule>();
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

    #[tokio::test]
    async fn timeout_test() {
        let lua = testing::lua_with::<TaskModule>();
        RtModule::registry(lua).unwrap();
        let start = std::time::Instant::now();
        lua.load(
            r#"
        local task = require('task')
        local rt = require('rt')
        -- delay 任务 handler 休眠 5s, 但超时 50ms 即中断
        local t = task.new('delay', function() rt.sleep(5000) end, 10, 50)
        t:start()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    // handler 耗时超过间隔时, 相邻两次开始时间的间隔仍应 >= 耗时 + 间隔 (Burst 会变成背靠背 ~120ms)
    #[cfg(feature = "std")]
    #[tokio::test]
    async fn slow_handler_keeps_gap_test() {
        let lua = testing::lua_with::<TaskModule>();
        RtModule::registry(lua).unwrap();
        TimeModule::registry(lua).unwrap();
        lua.load(
            r#"
        stamps = {}
        local task, rt, time = require('task'), require('rt'), require('time')
        t = task.new('loop', function()
            stamps[#stamps + 1] = time.timestamp_ms()
            rt.sleep(120)
        end, 50)
        t:start()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(700)).await;
        lua.load("t:stop()").exec().unwrap();
        let stamps = lua.globals().get::<LuaTable>("stamps").unwrap();
        for i in 2..=stamps.raw_len() {
            let prev: i64 = stamps.get(i - 1).unwrap();
            let cur: i64 = stamps.get(i).unwrap();
            assert!(cur - prev >= 160, "gap between runs {}ms", cur - prev);
        }
    }

    #[tokio::test]
    async fn cron_test() {
        let lua = testing::lua_with::<TaskModule>();
        lua.load(
            r#"
        count = 0
        -- '* * * * * *' = 每秒
        cron_h = require('task').new('cron', function() count = count + 1 end, '* * * * * *')
        cron_h:start()
        "#,
        )
        .exec()
        .unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let h = lua.globals().get::<AnyUserData>("cron_h").unwrap();
        h.call_method::<()>("stop", ()).unwrap();
        assert!(global_count(lua).await >= 1);
        // 非法表达式报错; 5 段表达式自动补秒位
        let err = lua
            .load("return require('task').new('cron', function() end, 'bad')")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("invalid cron expression"));
        lua.load("require('task').new('cron', function() end, '*/5 * * * *')")
            .exec()
            .unwrap();
    }
}
