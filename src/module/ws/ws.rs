//! WebSocket 客户端: ws.connect(url, { on_message, on_close }) -> 连接句柄 send / close
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures_util::{SinkExt, StreamExt};
use mlua::prelude::*;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, protocol::CloseFrame},
};

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

/// 单条 ws 连接的待发队列字节上限: 对端停止读取 (TCP 窗口关闭) 时 send 一直挂起,
/// 入队超过上限即断开该连接, 否则内存随推送无限增长; 同 http/server.rs
const MAX_WS_QUEUE_BYTES: usize = 1024 * 1024;

pub struct WsModule;

/// ws.connect 的回调表: on_message 必填, on_close 可选
/// (服务端 server.rs 有同构解析: 两个 feature 互不依赖, 不能共享)
struct WsHandlers {
    on_message: LuaFunction,
    on_close: Option<LuaFunction>,
}

impl WsHandlers {
    fn parse(t: &LuaTable, what: &str) -> LuaResult<Self> {
        let (mut on_message, mut on_close) = (None, None);
        for pair in t.pairs::<LuaValue, LuaValue>() {
            let (key, value) = pair?;
            let LuaValue::String(k) = key else {
                return Err(LuaError::RuntimeError(format!(
                    "{what} handler keys must be strings"
                )));
            };
            let key = k.to_str()?.to_string();
            let LuaValue::Function(f) = value else {
                return Err(LuaError::RuntimeError(format!(
                    "{what} handler '{key}' must be a function, got {}",
                    value.type_name()
                )));
            };
            match key.as_str() {
                "on_message" => on_message = Some(f),
                "on_close" => on_close = Some(f),
                other => {
                    return Err(LuaError::RuntimeError(format!(
                        "{what} unknown handler key: '{other}'"
                    )));
                }
            }
        }
        let on_message = on_message.ok_or_else(|| {
            LuaError::RuntimeError(format!(
                "{what} must have an 'on_message' function, got nil"
            ))
        })?;
        Ok(Self {
            on_message,
            on_close,
        })
    }
}

/// 连接句柄: 发送端共享, 会话任务独占接收端; 会话结束后 send/close 报 "websocket closed"
struct WsConn {
    tx: Arc<Mutex<Option<mpsc::UnboundedSender<Message>>>>,
    /// 已入队未发出的字节数 (push 加, 会话取走时减), 超过 MAX_WS_QUEUE_BYTES 判定对端停止读取
    queued: Arc<AtomicUsize>,
    /// 超限信号: 唤醒卡在 stream.send 的会话任务去断开连接
    kick: watch::Sender<()>,
}

/// 会话任务的出站侧: 接收端 + 待发字节计数 + 超限信号 (后两者与 WsConn 共享)
struct WsOutbox {
    rx: mpsc::UnboundedReceiver<Message>,
    queued: Arc<AtomicUsize>,
    kick: watch::Receiver<()>,
}

fn ws_closed() -> LuaError {
    LuaError::RuntimeError("websocket closed".into())
}

/// close(code?, reason?) 的默认值: 1000 + 空原因
fn close_frame(code: Option<u16>, reason: Option<String>) -> Message {
    Message::Close(Some(CloseFrame {
        code: code.unwrap_or(1000).into(),
        reason: reason.unwrap_or_default().into(),
    }))
}

impl WsConn {
    fn push(&self, msg: Message) -> LuaResult<()> {
        let guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        let tx = guard.as_ref().ok_or_else(ws_closed)?;
        // 会话已断开时队列计数不再被取走, 先按已关闭报错, 避免死后 send 误报 "send queue full"
        if tx.is_closed() {
            return Err(ws_closed());
        }
        let bytes = msg.len();
        if self.queued.fetch_add(bytes, Ordering::Relaxed) + bytes > MAX_WS_QUEUE_BYTES {
            self.queued.fetch_sub(bytes, Ordering::Relaxed);
            let _ = self.kick.send_replace(());
            return Err(LuaError::RuntimeError("websocket send queue full".into()));
        }
        if tx.send(msg).is_err() {
            self.queued.fetch_sub(bytes, Ordering::Relaxed);
            return Err(ws_closed());
        }
        Ok(())
    }

    /// send(data, binary?): 默认文本帧 (要求合法 UTF-8), binary = true 发原始字节
    fn to_message(data: LuaString, binary: Option<bool>) -> LuaResult<Message> {
        Ok(match binary {
            Some(true) => Message::Binary(data.as_bytes().to_vec().into()),
            _ => Message::Text(
                data.to_str()
                    .map_err(|_| {
                        LuaError::RuntimeError(
                            "ws send: text must be valid utf-8, pass binary = true for raw bytes"
                                .into(),
                        )
                    })?
                    .to_string()
                    .into(),
            ),
        })
    }
}

impl LuaUserData for WsConn {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        // 只入队 (同步方法); 实际发送在会话任务
        methods.add_method(
            "send",
            |_, this, (data, binary): (LuaString, Option<bool>)| {
                this.push(Self::to_message(data, binary)?)
            },
        );
        methods.add_method(
            "close",
            |_, this, (code, reason): (Option<u16>, Option<String>)| {
                this.push(close_frame(code, reason))
            },
        );
    }
}

impl WsModule {
    async fn connect(lua: Lua, (url, handlers): (String, LuaValue)) -> LuaResult<WsConn> {
        let LuaValue::Table(t) = handlers else {
            return Err(LuaError::RuntimeError(format!(
                "ws.connect handlers must be a table with on_message, got {}",
                handlers.type_name()
            )));
        };
        let h = WsHandlers::parse(&t, "ws.connect")?;
        if !(url.starts_with("ws://") || url.starts_with("wss://")) {
            return Err(LuaError::RuntimeError(
                "ws.connect: url must start with ws:// or wss://".into(),
            ));
        }
        // tokio-tungstenite 以 rustls no-provider 编译: 进程级 provider 只能装一次, 已装时的 Err 忽略 (同 mqtt.rs)
        let _ = rustls::crypto::ring::default_provider().install_default();
        let (stream, _resp) = connect_async(url.as_str())
            .await
            .map_err(|e| LuaError::RuntimeError(format!("ws connect {url} failed: {e}")))?;
        let tx = Arc::new(Mutex::new(None));
        let (sender, rx) = mpsc::unbounded_channel();
        *tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(sender);
        let queued = Arc::new(AtomicUsize::new(0));
        let (kick_tx, kick_rx) = watch::channel(());
        let ud = lua.create_userdata(WsConn {
            tx: tx.clone(),
            queued: queued.clone(),
            kick: kick_tx.clone(),
        })?;
        let rs = RuntimeState::get(&lua);
        let join = tokio::spawn(session(
            stream,
            WsOutbox {
                rx,
                queued: queued.clone(),
                kick: kick_rx,
            },
            lua,
            ud,
            Arc::new(h),
            rs.clone(),
        ));
        rs.track_auto(join.abort_handle());
        Ok(WsConn {
            tx,
            queued,
            kick: kick_tx,
        })
    }
}

/// 一条连接: 回调串行执行, on_close 恰好一次 (无 on_connect / 停机分支, 其余同 server.rs::ws_session)
async fn session(
    mut stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    mut outbox: WsOutbox,
    lua: Lua,
    ud: LuaAnyUserData,
    h: Arc<WsHandlers>,
    rs: Arc<RuntimeState>,
) {
    // (code, reason): 对端 Close 帧 = 帧里的; 本端 close = 传入的; 异常断开 = (None, 错误文本)
    let mut close = (None, Some("connection closed".to_string()));
    loop {
        tokio::select! {
            msg = stream.next() => match msg {
                Some(Ok(Message::Text(t))) => {
                    ws_call(&rs, &h.on_message, (ud.clone(), t.as_str().to_string(), false)).await
                }
                Some(Ok(Message::Binary(b))) => match lua.create_string(b.as_ref()) {
                    Ok(s) => ws_call(&rs, &h.on_message, (ud.clone(), s, true)).await,
                    Err(e) => rs.report_error("ws callback", &e.to_string()).await,
                },
                Some(Ok(Message::Close(frame))) => {
                    // 冲掉排队的 Close 回复 (此态下 close() 会报 SendAfterClosing)
                    let _ = stream.flush().await;
                    close = frame
                        .map(|f| (Some(u16::from(f.code)), Some(f.reason.to_string())))
                        .unwrap_or((None, None));
                    break;
                }
                Some(Ok(_)) => {} // Ping/Pong: 自动排队 Pong, 下次读/写前冲掉
                Some(Err(e)) => {
                    close = (None, Some(e.to_string()));
                    break;
                }
                None => break,
            },
            out = outbox.rx.recv() => match out {
                Some(Message::Close(frame)) => {
                    close = match &frame {
                        Some(f) => (Some(u16::from(f.code)), Some(f.reason.to_string())),
                        None => (None, None),
                    };
                    let _ = stream.close(frame).await;
                    break;
                }
                Some(msg) => {
                    outbox.queued.fetch_sub(msg.len(), Ordering::Relaxed);
                    // 对端停止读取时 send 一直挂起: 靠 push 发来的超限信号打断, 断开本连接
                    let failed = tokio::select! {
                        biased;
                        _ = outbox.kick.changed() => Some("send queue full"),
                        r = stream.send(msg) => r.is_err().then_some("send failed"),
                    };
                    if let Some(why) = failed {
                        close = (None, Some(why.to_string()));
                        break;
                    }
                }
                None => break,
            },
        }
    }
    if let Some(f) = &h.on_close {
        ws_call(&rs, f, (ud, close.0, close.1)).await;
    }
}

/// 回调报错经 report_error 上报 (source "ws callback"), 不关闭连接
async fn ws_call<A: IntoLuaMulti>(rs: &Arc<RuntimeState>, f: &LuaFunction, args: A) {
    if let Err(e) = f.call_async::<()>(args).await {
        rs.report_error("ws callback", &e.to_string()).await;
    }
}

impl LuaModule for WsModule {
    const NAME: &'static str = "ws";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<WsConn>(|_| {})?;
        let module = lua.create_table()?;
        module.set("connect", lua.create_async_function(Self::connect)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::module::testing;

    #[tokio::test]
    async fn connect_rejects_bad_args() {
        let lua = testing::lua_with::<WsModule>();
        lua.load(
            r#"
        local ws = require('ws')
        local fn = function() end
        local cases = {
            { function() ws.connect('http://127.0.0.1:1/x', { on_message = fn }) end, 'must start with ws://' },
            { function() ws.connect('ws://127.0.0.1:1/x', fn) end, 'must be a table' },
            { function() ws.connect('ws://127.0.0.1:1/x', {}) end, "'on_message'" },
            { function() ws.connect('ws://127.0.0.1:1/x', { on_message = fn, on_connect = fn }) end, "unknown handler key: 'on_connect'" },
            { function() ws.connect('ws://127.0.0.1:1/x', { on_message = fn }) end, 'ws connect ws://127.0.0.1:1/x failed' },
        }
        for _, c in ipairs(cases) do
            local ok, err = pcall(c[1])
            assert(not ok, 'expected error, got: ' .. tostring(err))
            assert(tostring(err):find(c[2], 1, true), 'wrong error: ' .. tostring(err))
        end
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        RuntimeState::get(lua).shutdown().await;
    }

    /// 对端 (测试服务端) 在 on_message 里卡住不再读: 待发队列超过 MAX_WS_QUEUE_BYTES 时
    /// conn:send 报 "websocket send queue full", 会话随即断开 (on_close 收到 nil, "send queue full"),
    /// 之后 send 报 "websocket closed"
    #[cfg(all(feature = "http-server", feature = "rt"))]
    #[tokio::test]
    async fn send_queue_overflow_drops_stalled_peer() {
        use crate::module::http::http::HttpModule;
        use crate::module::rt::rt::RtModule;
        let lua = testing::lua_with::<WsModule>();
        HttpModule::registry(lua).unwrap();
        RtModule::registry(lua).unwrap();
        lua.load(
            r#"
        local ws, http, rt = require('ws'), require('http'), require('rt')
        local r = http.router()
        r:ws('/sink', { on_message = function() rt.sleep(10000) end })   -- 收到一条后卡住不读
        local srv = http.serve('127.0.0.1:0', r)
        local conn = ws.connect('ws://' .. srv:addr() .. '/sink', {
            on_message = function() end,
            on_close = function(c, code, reason) close_global = tostring(code) .. ' ' .. tostring(reason) end,
        })
        conn:send('stall')
        rt.sleep(50)   -- 等 on_message 把对端卡住
        local chunk = string.rep('x', 64 * 1024)
        for _ = 1, 2000 do
            rt.sleep(1)   -- 让会话任务去写 socket: 内核缓冲满后卡在 send, 后续入队攒到上限
            local ok, err = pcall(function() conn:send(chunk) end)
            if not ok then err_global = tostring(err); break end
        end
        for _ = 1, 200 do
            if close_global then
                local ok, err = pcall(function() conn:send('x') end)
                if not ok and tostring(err):find('websocket closed', 1, true) then after_global = tostring(err); break end
            end
            rt.sleep(10)
        end
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let gstr = |k: &str| -> String {
            lua.globals()
                .get::<Option<String>>(k)
                .unwrap()
                .unwrap_or_default()
        };
        assert!(gstr("err_global").contains("websocket send queue full"));
        assert_eq!(gstr("close_global"), "nil send queue full");
        assert!(gstr("after_global").contains("websocket closed"));
        RuntimeState::get(lua).shutdown().await;
    }
}
