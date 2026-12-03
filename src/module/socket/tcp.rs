use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use mlua::prelude::*;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use super::timed;
use crate::core::lua_err;
use crate::core::state::RuntimeState;
use crate::module::LuaModule;

/// read_exact 单次上限, 防脚本传超大 n 直接 OOM
const MAX_EXACT_BYTES: usize = 16 * 1024 * 1024;
/// read(n) 单次从 socket 最多取多少, 其余留在 BufReader
const READ_CHUNK: usize = 64 * 1024;
/// accept 失败后的退避 (同 http.serve)
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

pub struct TcpModule;

/// 一条 TCP 连接的读写半: 读写各一把 tokio Mutex, 对端不回数据时本端仍可写
/// (持有的是 OwnedReadHalf / OwnedWriteHalf, 来自 TcpStream::into_split)
struct ConnInner {
    read: Mutex<Option<BufReader<OwnedReadHalf>>>,
    write: Mutex<Option<OwnedWriteHalf>>,
    peer: std::net::SocketAddr,
}

impl ConnInner {
    fn new(stream: TcpStream) -> anyhow::Result<Self> {
        let peer = stream.peer_addr()?;
        let (read, write) = stream.into_split();
        Ok(Self {
            read: Mutex::new(Some(BufReader::new(read))),
            write: Mutex::new(Some(write)),
            peer,
        })
    }

    fn closed() -> anyhow::Error {
        anyhow::anyhow!("tcp connection closed")
    }

    /// 读到 0 字节即对端关闭 (EOF): 返回 nil 并把读半标记为关闭, 之后的 read 报错
    async fn read(
        &self,
        lua: &Lua,
        n: usize,
        timeout_ms: Option<u64>,
    ) -> anyhow::Result<Option<LuaString>> {
        if n == 0 {
            // 0 字节读取会被下面的 EOF 判断吞掉, 直接返回空串
            return Ok(Some(lua.create_string("")?));
        }
        let mut guard = self.read.lock().await;
        let reader = guard.as_mut().ok_or_else(Self::closed)?;
        let mut buf = vec![0u8; n.min(READ_CHUNK)];
        let got = timed(timeout_ms, "tcp read", reader.read(&mut buf)).await?;
        if got == 0 {
            *guard = None;
            return Ok(None);
        }
        buf.truncate(got);
        Ok(Some(lua.create_string(&buf)?))
    }

    async fn read_line(
        &self,
        lua: &Lua,
        timeout_ms: Option<u64>,
    ) -> anyhow::Result<Option<LuaString>> {
        let mut guard = self.read.lock().await;
        let reader = guard.as_mut().ok_or_else(Self::closed)?;
        let mut buf = Vec::new();
        let got = timed(
            timeout_ms,
            "tcp read_line",
            reader.read_until(b'\n', &mut buf),
        )
        .await?;
        // shortcut: read_line 超时时已收到的半行随 buf 丢弃, 需要断点续读时再加 pending 缓冲
        if got == 0 {
            *guard = None;
            return Ok(None);
        }
        if buf.ends_with(b"\n") {
            buf.pop();
        }
        if buf.ends_with(b"\r") {
            buf.pop();
        }
        Ok(Some(lua.create_string(&buf)?))
    }

    async fn read_exact(
        &self,
        lua: &Lua,
        n: usize,
        timeout_ms: Option<u64>,
    ) -> anyhow::Result<LuaString> {
        if n > MAX_EXACT_BYTES {
            anyhow::bail!("read_exact size exceeds the {MAX_EXACT_BYTES} bytes limit");
        }
        let mut guard = self.read.lock().await;
        let reader = guard.as_mut().ok_or_else(Self::closed)?;
        let mut buf = vec![0u8; n];
        timed(timeout_ms, "tcp read_exact", reader.read_exact(&mut buf)).await?;
        Ok(lua.create_string(&buf)?)
    }

    async fn write(&self, data: &[u8]) -> anyhow::Result<usize> {
        let mut guard = self.write.lock().await;
        let writer = guard.as_mut().ok_or_else(Self::closed)?;
        writer.write_all(data).await?;
        Ok(data.len())
    }

    async fn close(&self) {
        *self.write.lock().await = None;
        // shortcut: 另一协程正卡在同 conn 的 read 上时, close 会等它返回; 用 timeout_ms 或 srv:close()
        *self.read.lock().await = None;
    }
}

/// tcp.connect / listen handler 收到的连接句柄
pub struct TcpConn {
    inner: Arc<ConnInner>,
}

impl LuaUserData for TcpConn {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        // 借用不进 async 块: 先把 Arc 克隆出来, 与 :close 等并发调用不会互相卡死
        methods.add_async_method(
            "read",
            |lua, this, (n, timeout_ms): (usize, Option<u64>)| {
                let inner = this.inner.clone();
                async move { Ok(inner.read(&lua, n, timeout_ms).await?) }
            },
        );
        methods.add_async_method("read_line", |lua, this, timeout_ms: Option<u64>| {
            let inner = this.inner.clone();
            async move { Ok(inner.read_line(&lua, timeout_ms).await?) }
        });
        methods.add_async_method(
            "read_exact",
            |lua, this, (n, timeout_ms): (usize, Option<u64>)| {
                let inner = this.inner.clone();
                async move { Ok(inner.read_exact(&lua, n, timeout_ms).await?) }
            },
        );
        methods.add_async_method("write", |_, this, data: LuaString| {
            let inner = this.inner.clone();
            async move { Ok(inner.write(&*data.as_bytes()).await?) }
        });
        methods.add_async_method("close", |_, this, _: ()| {
            let inner = this.inner.clone();
            async move {
                inner.close().await;
                Ok(())
            }
        });
        methods.add_method("peer_addr", |_, this, _: ()| {
            Ok(this.inner.peer.to_string())
        });
    }
}

/// tcp.listen 返回的监听句柄
pub struct TcpServer {
    addr: String,
    abort: Option<tokio::task::AbortHandle>,
}

impl LuaUserData for TcpServer {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("addr", |_, this, _: ()| Ok(this.addr.clone()));
        methods.add_method_mut("close", |_, this, _: ()| {
            // 中止 accept 任务即丢弃其 JoinSet, 全部连接任务随之中止
            if let Some(h) = this.abort.take() {
                h.abort();
            }
            Ok(())
        });
    }
}

impl TcpModule {
    async fn connect(_lua: Lua, (addr, timeout_ms): (String, Option<u64>)) -> LuaResult<TcpConn> {
        let stream = timed(
            timeout_ms,
            &format!("tcp connect {addr}"),
            TcpStream::connect(&addr),
        )
        .await
        .with_context(|| format!("tcp connect {addr} failed"))
        .map_err(lua_err)?;
        Ok(TcpConn {
            inner: Arc::new(ConnInner::new(stream)?),
        })
    }

    async fn listen(lua: Lua, (addr, handler): (String, LuaFunction)) -> LuaResult<TcpServer> {
        let listener = TcpListener::bind(&addr)
            .await
            .with_context(|| format!("tcp listen {addr} failed"))
            .map_err(lua_err)?;
        let bound = listener.local_addr()?.to_string();
        let state = RuntimeState::get(&lua);
        let report_state = state.clone();
        let accept = tokio::spawn(async move {
            // 连接任务由本任务持有: abort 本任务即关闭监听并中止全部连接
            let mut conns = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    Some(_) = conns.join_next(), if !conns.is_empty() => {}
                    accepted = listener.accept() => {
                        let (stream, _) = match accepted {
                            Ok(v) => v,
                            Err(e) => {
                                report_state.report_error("tcp.server", &e.to_string()).await;
                                tokio::time::sleep(ACCEPT_BACKOFF).await;
                                continue;
                            }
                        };
                        let lua = lua.clone();
                        let handler = handler.clone();
                        let report_state = report_state.clone();
                        conns.spawn(async move {
                            if let Err(e) = TcpModule::serve_conn(lua, handler, stream).await {
                                report_state.report_error("tcp", &e.to_string()).await;
                            }
                        });
                    }
                }
            }
        });
        // 名字含实际端口: 多个 listener 互不替换
        state.track(&format!("tcp/server/{bound}"), accept.abort_handle());
        Ok(TcpServer {
            addr: bound,
            abort: Some(accept.abort_handle()),
        })
    }

    /// 单个连接: handler(conn) 返回后无条件关闭连接, 不等 GC (否则客户端收不到 EOF)
    async fn serve_conn(lua: Lua, handler: LuaFunction, stream: TcpStream) -> anyhow::Result<()> {
        let inner = Arc::new(ConnInner::new(stream)?);
        let conn = lua.create_userdata(TcpConn {
            inner: inner.clone(),
        })?;
        let result = handler.call_async::<()>((conn,)).await;
        inner.close().await;
        result?;
        Ok(())
    }
}

impl LuaModule for TcpModule {
    const NAME: &'static str = "tcp";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<TcpConn>(|_| {})?;
        lua.register_userdata_type::<TcpServer>(|_| {})?;
        let module = lua.create_table()?;
        module.set("connect", lua.create_async_function(Self::connect)?)?;
        module.set("listen", lua.create_async_function(Self::listen)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use crate::core::state::RuntimeState;
    use crate::module::testing;

    // 离线可跑: 拒绝连接 / 非法地址都在系统栈上立即失败
    #[tokio::test]
    async fn error_paths_test() {
        let lua = testing::lua_with::<TcpModule>();
        lua.load(
            r#"
        local tcp = require('tcp')
        assert(not pcall(tcp.connect, '127.0.0.1:1'))
        assert(not pcall(tcp.listen, 'bad address', function() end))
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn loopback_echo_test() {
        let lua = testing::lua_with::<TcpModule>();
        lua.load(
            r#"
        local tcp = require('tcp')
        local srv = tcp.listen('127.0.0.1:0', function(conn) conn:write('hi ' .. conn:read_line()) end)
        local c = tcp.connect(srv:addr())
        assert(c:peer_addr() == srv:addr())
        assert(c:write('there\n') == 6)
        assert(c:read_line() == 'hi there')
        assert(c:read(1) == nil)                           -- handler 返回后服务端关闭 -> EOF
        assert(not pcall(function() return c:read(1) end)) -- EOF 后读半已关
        c:close()
        assert(not pcall(function() return c:read(1) end))   -- 已关闭
        assert(not pcall(function() return c:write('x') end)) -- 已关闭
        local srv2 = tcp.listen('127.0.0.1:0', function(conn) conn:read_line() end)
        local c2 = tcp.connect(srv2:addr())
        assert(not pcall(function() return c2:read(10, 50) end)) -- 对端不发数据 -> 超时报错
        c2:close()
        srv2:close()
        srv:close()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        RuntimeState::get(lua).shutdown().await;
    }
}
