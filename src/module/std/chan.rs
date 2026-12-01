use mlua::prelude::*;
use tokio::sync::Mutex;
use tokio::sync::mpsc;

use crate::module::LuaModule;

/// 有界通道: :send 满时等待, :recv 空时等待; :close 后 send 报错, recv 排空后返回 nil。
/// 方法在 async 块之前克隆出 channel 各端: mlua 的 userdata 借用会跨 await 保持,
/// 若在等待期间仍持有借用, 并发协程对同一对象的 send/close 会永远拿不到访问权
pub struct Chan {
    tx: mpsc::Sender<LuaValue>,
    rx: std::sync::Arc<Mutex<mpsc::Receiver<LuaValue>>>,
    /// 关闭标记: recv 持锁等待期间 close() 拿不到 rx 锁, 用标记唤醒并收尾, 否则死锁
    closed_tx: tokio::sync::watch::Sender<bool>,
    closed_rx: tokio::sync::watch::Receiver<bool>,
}

impl LuaUserData for Chan {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method("send", |_, this, v: LuaValue| {
            let tx = this.tx.clone();
            async move {
                tx.send(v)
                    .await
                    .map_err(|_| LuaError::RuntimeError("channel closed".to_string()))
            }
        });
        // 接收端用 tokio Mutex: std 的 MutexGuard 不是 Send, 跨 await 会被 mlua 的 async 拒绝
        methods.add_async_method("recv", |_, this, _: ()| {
            let rx = std::sync::Arc::clone(&this.rx);
            let mut closed = this.closed_rx.clone();
            async move {
                let mut rx = rx.lock().await;
                if !*closed.borrow_and_update() {
                    tokio::select! {
                        v = rx.recv() => return Ok(v),
                        _ = closed.changed() => {}
                    }
                    rx.close(); // 排空后 send 开始报错
                }
                Ok(rx.recv().await)
            }
        });
        methods.add_async_method("close", |_, this, _: ()| {
            let rx = std::sync::Arc::clone(&this.rx);
            let closed_tx = this.closed_tx.clone();
            async move {
                closed_tx.send_replace(true);
                // recv 未持锁时顺手关闭接收端; 持锁时由 recv 的关闭分支处理
                if let Ok(mut rx) = rx.try_lock() {
                    rx.close();
                }
                Ok(())
            }
        });
    }
}

pub struct ChanModule;

impl LuaModule for ChanModule {
    const NAME: &'static str = "chan";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<Chan>(|_| {})?;
        let module = lua.create_table()?;
        module.set(
            "new",
            lua.create_function(|_, capacity: Option<usize>| {
                let cap = capacity.unwrap_or(64);
                if cap == 0 {
                    return Err(LuaError::RuntimeError(
                        "capacity must be greater than 0".to_string(),
                    ));
                }
                let (tx, rx) = mpsc::channel(cap);
                let (closed_tx, closed_rx) = tokio::sync::watch::channel(false);
                Ok(Chan {
                    tx,
                    rx: std::sync::Arc::new(Mutex::new(rx)),
                    closed_tx,
                    closed_rx,
                })
            })?,
        )?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use crate::module::std::chan::ChanModule;
    use crate::module::testing;

    #[tokio::test]
    async fn send_recv_close() {
        let lua = testing::lua_with::<ChanModule>();
        lua.load(
            r#"
        local chan = require('chan')
        local q = chan.new(2)
        q:send(1) q:send('x')
        assert(q:recv() == 1 and q:recv() == 'x')
        q:close()
        assert(q:recv() == nil)
        assert(not pcall(function() q:send(2) end))
        assert(not pcall(chan.new, 0))
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }
}
