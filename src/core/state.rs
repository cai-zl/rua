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
    shutdowns: Mutex<Vec<(u64, ShutdownFn)>>,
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
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        // 已结束的任务无需再 abort: 顺带清掉, 否则长期脚本反复 rt.spawn/cmd.spawn 会无限增长
        tasks.retain(|(n, h)| n != name && !h.is_finished());
        tasks.push((name.to_string(), handle));
    }

    /// 登记匿名后台任务, 自动分配递增名称
    pub fn track_auto(&self, handle: AbortHandle) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.track(&format!("bg-{id}"), handle);
    }

    /// 登记脚本结束/进程退出前的资源关闭动作; 返回 id 供 off_shutdown 撤销
    pub fn on_shutdown(&self, f: ShutdownFn) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.shutdowns.lock().unwrap().push((id, f));
        self.shutdowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((id, f));
        id
    }

    /// 撤销尚未执行的关闭动作 (如已退出的子进程不再需要 kill); id 不存在 (钩子已被 shutdown 取走) 时无操作
    pub fn off_shutdown(&self, id: u64) {
        self.shutdowns.lock().unwrap().retain(|(i, _)| *i != id);
        self.shutdowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(i, _)| *i != id);
    }

    #[cfg(test)]
    pub(crate) fn shutdown_hook_count(&self) -> usize {
        self.shutdowns.lock().unwrap().len()
        self.shutdowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// 登记 rt.on_shutdown 的 Lua 清理钩子; shutdown 时按注册倒序执行
    pub fn on_lua_shutdown(&self, f: LuaFunction) {
        self.lua_shutdowns.lock().unwrap().push(f);
        self.lua_shutdowns
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(f);
    }

    pub fn set_error_handler(&self, f: LuaFunction) {
        *self.on_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    /// 后台失败统一上报: 已设 on_error 钩子则回调脚本, 否则 println 兜底
    pub async fn report_error(&self, source: &str, err: &str) {
        let handler = self.on_error.lock().unwrap().clone();
        let handler = self
            .on_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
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
        let hooks: Vec<LuaFunction> =
            std::mem::take(&mut *self.lua_shutdowns.lock().unwrap_or_else(|e| e.into_inner()));
        for f in hooks.into_iter().rev() {
            if let Err(e) = f.call_async::<()>(()).await {
                self.report_error("shutdown", &e.to_string()).await;
            }
        }
        let fns: Vec<(u64, ShutdownFn)> = std::mem::take(&mut *self.shutdowns.lock().unwrap());
        let fns: Vec<(u64, ShutdownFn)> =
            std::mem::take(&mut *self.shutdowns.lock().unwrap_or_else(|e| e.into_inner()));
        for (_, f) in fns {
            f().await;
        }
        for (_, handle) in self.tasks.lock().unwrap().drain(..) {
        for (_, handle) in self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            handle.abort();
        }
    }
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[tokio::test]
    async fn track_prunes_finished_tasks() {
        let state = RuntimeState::new();
        let mut joins = Vec::new();
        for _ in 0..50 {
            let j = tokio::spawn(async {});
            state.track_auto(j.abort_handle());
            joins.push(j);
        }
        for j in joins {
            j.await.unwrap();
        }
        let live = tokio::spawn(std::future::pending::<()>());
        state.track_auto(live.abort_handle());
        assert_eq!(
            state.tasks.lock().unwrap_or_else(|e| e.into_inner()).len(),
            1,
            "finished tasks must be pruned"
        );
        live.abort();
    }

    #[test]
    fn off_shutdown_removes_only_matching_hook() {
        let state = RuntimeState::new();
        let first = state.on_shutdown(Box::new(|| Box::pin(async {})));
        let _second = state.on_shutdown(Box::new(|| Box::pin(async {})));
        state.off_shutdown(first);
        assert_eq!(state.shutdowns.lock().unwrap().len(), 1);
        assert_eq!(
            state
                .shutdowns
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            1
        );
    }
}
