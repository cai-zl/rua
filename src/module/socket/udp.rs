use std::sync::Arc;

use anyhow::Context;
use mlua::prelude::*;

use super::timed;
use crate::core::lua_err;
use crate::module::LuaModule;

/// recvfrom 默认缓冲: 最大 UDP 报文长度, 调用方传更小的 size 时超出部分被截断丢弃
const MAX_DATAGRAM: usize = 65535;

pub struct UdpModule;

/// close() 只丢弃句柄; 进行中的 recvfrom 持有 Arc 克隆, 结束后 socket 才真正关闭
/// (std Mutex: 锁只在克隆 Arc 时短暂持有, IO 在锁外, local_addr 才能做成同步方法)
struct SockInner {
    sock: std::sync::Mutex<Option<Arc<tokio::net::UdpSocket>>>,
    local: String,
}

impl SockInner {
    fn closed() -> anyhow::Error {
        anyhow::anyhow!("udp socket closed")
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<tokio::net::UdpSocket>>> {
        self.sock.lock().expect("udp socket mutex poisoned")
    }

    fn get(&self) -> anyhow::Result<Arc<tokio::net::UdpSocket>> {
        self.lock().clone().ok_or_else(Self::closed)
    }

    async fn send_to(&self, data: &[u8], addr: &str) -> anyhow::Result<usize> {
        let sock = self.get()?;
        Ok(sock.send_to(data, addr).await?)
    }

    async fn recvfrom(
        &self,
        lua: &Lua,
        size: usize,
        timeout_ms: Option<u64>,
    ) -> anyhow::Result<(LuaString, String)> {
        let sock = self.get()?;
        let mut buf = vec![0u8; size];
        let (n, from) = timed(timeout_ms, "udp recvfrom", sock.recv_from(&mut buf)).await?;
        buf.truncate(n);
        Ok((lua.create_string(&buf)?, from.to_string()))
    }

    fn close(&self) {
        *self.lock() = None;
    }
}

/// udp.bind 返回的 socket 句柄
pub struct UdpSocket {
    inner: Arc<SockInner>,
}

impl LuaUserData for UdpSocket {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        // 借用不进 async 块: 先把 Arc 克隆出来
        methods.add_async_method("send_to", |_, this, (data, addr): (LuaString, String)| {
            let inner = this.inner.clone();
            async move { Ok(inner.send_to(&*data.as_bytes(), &addr).await?) }
        });
        methods.add_async_method(
            "recvfrom",
            |lua, this, (size, timeout_ms): (Option<usize>, Option<u64>)| {
                let inner = this.inner.clone();
                async move {
                    Ok(inner
                        .recvfrom(&lua, size.unwrap_or(MAX_DATAGRAM), timeout_ms)
                        .await?)
                }
            },
        );
        methods.add_method("local_addr", |_, this, _: ()| {
            if this.inner.lock().is_some() {
                Ok(this.inner.local.clone())
            } else {
                Err(LuaError::RuntimeError("udp socket closed".to_string()))
            }
        });
        methods.add_method_mut("close", |_, this, _: ()| {
            this.inner.close();
            Ok(())
        });
    }
}

impl UdpModule {
    async fn bind(_lua: Lua, addr: Option<String>) -> LuaResult<UdpSocket> {
        let addr = addr.unwrap_or_else(|| "0.0.0.0:0".to_string());
        let sock = tokio::net::UdpSocket::bind(&addr)
            .await
            .with_context(|| format!("udp bind {addr} failed"))
            .map_err(lua_err)?;
        let local = sock.local_addr()?.to_string();
        Ok(UdpSocket {
            inner: Arc::new(SockInner {
                sock: std::sync::Mutex::new(Some(Arc::new(sock))),
                local,
            }),
        })
    }
}

impl LuaModule for UdpModule {
    const NAME: &'static str = "udp";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<UdpSocket>(|_| {})?;
        let module = lua.create_table()?;
        module.set("bind", lua.create_async_function(Self::bind)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use crate::core::state::RuntimeState;
    use crate::module::testing;

    // 两端都绑 127.0.0.1:0: 0.0.0.0 发包时源地址显示为 127.0.0.1, from == b:local_addr() 会不相等
    #[tokio::test]
    async fn loopback_test() {
        let lua = testing::lua_with::<UdpModule>();
        lua.load(
            r#"
        local udp = require('udp')
        local a = udp.bind('127.0.0.1:0')
        local b = udp.bind('127.0.0.1:0')
        assert(b:send_to('ping', a:local_addr()) == 4)
        local data, from = a:recvfrom()
        assert(data == 'ping' and from == b:local_addr())
        assert(not pcall(a.recvfrom, a, 512, 50))            -- 超时报错
        assert(not pcall(udp.bind, 'bad address'))
        b:close()
        assert(not pcall(b.send_to, b, 'x', a:local_addr())) -- 已关闭
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        RuntimeState::get(lua).shutdown().await;
    }
}
