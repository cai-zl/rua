use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use mlua::prelude::*;
use tokio::task::AbortHandle;

/// 资源关闭回调 (异步, Send): 断开 mqtt / 关闭连接池等
pub type ShutdownFn = Box<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// 进程内运行时状态: 后台任务注册表、脚本错误钩子、资源关闭回调。
/// 存放在 Lua app_data 中, Context 与各模块按需取用 (未安装时自动创建, 便于单测独立运行)。
pub struct RuntimeState {
    tasks: Mutex<Vec<(String, AbortHandle)>>,
    on_error: Mutex<Option<LuaFunction>>,
    shutdowns: Mutex<Vec<ShutdownFn>>,
    lua_shutdowns: Mutex<Vec<LuaFunction>>,
    next_id: AtomicU64,
}

impl RuntimeState {
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(Vec::new()),
            on_error: Mutex::new(None),
            shutdowns: Mutex::new(Vec::new()),
            lua_shutdowns: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
        }
    }

    /// 取当前 Lua 实例的 RuntimeState, 未安装则自动安装
    pub fn get(lua: &Lua) -> Arc<Self> {
        if let Some(state) = lua.app_data_ref::<Arc<Self>>() {
            return state.clone();
        }
        let state = Arc::new(Self::new());
        lua.set_app_data(state.clone());
        state
    }

    /// 登记后台任务; 同名任务 (如 mqtt 重连) 替换旧条目
    pub fn track(&self, name: &str, handle: AbortHandle) {
        let mut tasks = self.tasks.lock().unwrap();
        tasks.retain(|(n, _)| n != name);
        tasks.push((name.to_string(), handle));
    }

    /// 登记匿名后台任务, 自动分配递增名称
    pub fn track_auto(&self, handle: AbortHandle) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.track(&format!("bg-{id}"), handle);
    }

    /// 登记脚本结束/进程退出前的资源关闭动作
    pub fn on_shutdown(&self, f: ShutdownFn) {
        self.shutdowns.lock().unwrap().push(f);
    }

    /// 登记 rt.on_shutdown 的 Lua 清理钩子; shutdown 时按注册倒序执行
    pub fn on_lua_shutdown(&self, f: LuaFunction) {
        self.lua_shutdowns.lock().unwrap().push(f);
    }

    pub fn set_error_handler(&self, f: LuaFunction) {
        *self.on_error.lock().unwrap() = Some(f);
    }

    /// 后台失败统一上报: 已设 on_error 钩子则回调脚本, 否则 println 兜底
    pub async fn report_error(&self, source: &str, err: &str) {
        let handler = self.on_error.lock().unwrap().clone();
        match handler {
            Some(f) => {
                if let Err(e) = f
                    .call_async::<()>((source.to_string(), err.to_string()))
                    .await
                {
                    println!("{source} error: {err} (error handler failed: {e})");
                }
            }
            None => println!("{source} error: {err}"),
        }
    }

    /// 优雅停机: 先执行 Lua 清理钩子 (此时 mqtt/mysql 等资源仍可用), 再关闭资源, 最后中止剩余后台任务
    pub async fn shutdown(&self) {
        let hooks: Vec<LuaFunction> = std::mem::take(&mut *self.lua_shutdowns.lock().unwrap());
        for f in hooks.into_iter().rev() {
            if let Err(e) = f.call_async::<()>(()).await {
                self.report_error("shutdown", &e.to_string()).await;
            }
        }
        let fns: Vec<ShutdownFn> = std::mem::take(&mut *self.shutdowns.lock().unwrap());
        for f in fns {
            f().await;
        }
        for (_, handle) in self.tasks.lock().unwrap().drain(..) {
            handle.abort();
        }
    }
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self::new()
    }
}
