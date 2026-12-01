use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use mlua::prelude::*;
use rumqttc::{AsyncClient, QoS, SubscribeFilter};
use tokio::sync::{RwLock, mpsc};

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

/// 断线/连接失败后到下一次重连尝试的等待 (broker 拒绝连接时 rumqttc 的 poll 立即返回 Err, 避免空转刷屏)
const RECONNECT_DELAY: Duration = Duration::from_secs(2);

/// mqtt 模块的状态; 同时放进 Lua app_data, mq.use(mqtt) 绑定的就是这一份 (同 redis 的 RedisState)
pub(crate) type MqttState = Arc<RwLock<Mqtt>>;

/// mq.use 的入参校验: 必须是 require("mqtt") 返回的那个模块 table (package.loaded.mqtt)
pub(crate) fn expect_module(lua: &Lua, module: &LuaTable) -> LuaResult<()> {
    let loaded = lua
        .globals()
        .get::<LuaTable>("package")?
        .get::<LuaTable>("loaded")?
        .get::<LuaTable>("mqtt");
    match loaded {
        Ok(t) if t.to_pointer() == module.to_pointer() => Ok(()),
        _ => Err(LuaError::RuntimeError(
            "mq.use expects the mqtt module: require('mqtt')".to_string(),
        )),
    }
}

/// mqtt 模块的共享状态; 模块未注册 (项目模式未声明 dep) 时报错
pub(crate) fn state(lua: &Lua) -> LuaResult<MqttState> {
    lua.app_data_ref::<MqttState>()
        .map(|s| s.clone())
        .ok_or_else(|| LuaError::RuntimeError("mqtt module not loaded".to_string()))
}

pub struct MqttModule {
    inner: MqttState,
}

impl MqttModule {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(RwLock::new(Mqtt::new())),
        }
    }

    fn parse_qos(qos: Option<u8>) -> LuaResult<QoS> {
        Ok(match qos.unwrap_or(0) {
            0 => QoS::AtMostOnce,
            1 => QoS::AtLeastOnce,
            2 => QoS::ExactlyOnce,
            other => {
                return Err(LuaError::RuntimeError(format!(
                    "qos must be 0, 1 or 2, got {other}"
                )));
            }
        })
    }

    async fn init(
        &self,
        id: String,
        host: String,
        port: u16,
        username: Option<String>,
        password: Option<String>,
        qos: Option<u8>,
        tls: Option<bool>,
    ) -> LuaResult<()> {
        let qos = Self::parse_qos(qos)?;
        let mut mqtt = self.inner.write().await;
        mqtt.id = Some(id);
        mqtt.host = Some(host);
        mqtt.port = Some(port);
        mqtt.username = username;
        mqtt.password = password;
        mqtt.qos = qos;
        mqtt.tls = tls.unwrap_or(false);
        Ok(())
    }

    async fn connect(
        &self,
        state: &Arc<RuntimeState>,
        topics: Option<Vec<String>>,
        callback: LuaFunction,
    ) -> LuaResult<()> {
        let (id, host, port, username, password, qos) = {
            let mqtt = self.inner.read().await;
            match (&mqtt.id, &mqtt.host, mqtt.port) {
                (Some(id), Some(host), Some(port)) => (
                    id.clone(),
                    host.clone(),
                    port,
                    mqtt.username.clone(),
                    mqtt.password.clone(),
                    mqtt.qos,
                ),
                _ => {
                    return Err(LuaError::RuntimeError(
                        "id or host or port cannot be empty".to_string(),
                    ));
                }
            }
        };
        // 检查与写入同一把写锁, 避免并发 connect 各自通过检查产生双连接
        let mut mqtt = self.inner.write().await;
        if mqtt.client.is_some() {
            return Err(LuaError::RuntimeError("mqtt already connected".to_string()));
        }
        let mut options = rumqttc::MqttOptions::new(id, host, port);
        options.set_keep_alive(Duration::from_secs(60));
        if let (Some(u), Some(p)) = (username, password) {
            options.set_credentials(u, p);
        }
        if mqtt.tls {
            options.set_transport(rumqttc::Transport::tls_with_default_config());
        }
        let filters: Vec<SubscribeFilter> = topics
            .unwrap_or_default()
            .into_iter()
            .map(|t| SubscribeFilter::new(t, qos))
            .collect();
        // 运行中订阅集: subscribe/unsubscribe 修改, 重连后按当前集合重新订阅
        let subs = Arc::new(RwLock::new(filters));
        let initial = subs.read().await.clone();
        let (client, mut event_loop) = rumqttc::AsyncClient::new(options, 10);
        if !initial.is_empty() {
            // 首次订阅请求入队, 连上后由事件循环发出; topic 非法时 connect 直接报错
            if let Err(e) = client.subscribe_many(initial).await {
                return Err(LuaError::RuntimeError(e.to_string()));
            }
        }
        let (tx, mut rx) = mpsc::channel::<MqttMessage>(64);
        mqtt.generation += 1;
        let generation = mqtt.generation;

        // broker 事件循环 -> channel; 连接错误后继续 poll 即由 rumqttc 自动重连, 重连成功 (Err 之后的 ConnAck)
        // 时重新订阅 (clean_session 下 broker 已清掉订阅); 仅 close()/shutdown 的主动断开或 receiver 被丢弃时退出
        let mqtt_state = self.inner.clone();
        let loop_state = state.clone();
        // client 本体移入事件循环; 此克隆供下方状态登记与关闭钩子使用
        let shutdown_client = client.clone();
        let event_subs = subs.clone();
        let eventloop_handle = tokio::spawn(async move {
            let mut reconnecting = false;
            loop {
                match event_loop.poll().await {
                    Ok(rumqttc::Event::Outgoing(rumqttc::Outgoing::Disconnect)) => break,
                    Ok(rumqttc::Event::Incoming(rumqttc::Packet::ConnAck(_))) if reconnecting => {
                        reconnecting = false;
                        let filters = event_subs.read().await.clone();
                        if !filters.is_empty()
                            && let Err(e) = client.subscribe_many(filters).await
                        {
                            loop_state
                                .report_error("mqtt", &format!("subscribe failed: {e}"))
                                .await;
                        }
                    }
                    Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(v))) => {
                        // payload 按 UTF-8 文本处理, 非 UTF-8 字节被替换为 U+FFFD
                        let payload = String::from_utf8_lossy(&v.payload);
                        if tx
                            .send(MqttMessage::new(v.topic, payload.to_string()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        // close() 已作废本代连接: 不再重连也不上报
                        if mqtt_state.read().await.generation != generation {
                            break;
                        }
                        loop_state
                            .report_error("mqtt", &format!("connection lost, reconnecting: {e}"))
                            .await;
                        reconnecting = true;
                        tokio::time::sleep(RECONNECT_DELAY).await;
                    }
                }
            }
            let mut mqtt = mqtt_state.write().await;
            if mqtt.generation == generation {
                mqtt.client = None;
                if let Some(receiver) = mqtt.receiver.take() {
                    receiver.abort();
                }
            }
        });
        state.track("mqtt/eventloop", eventloop_handle.abort_handle());

        let callback_state = state.clone();
        let receiver_handle = tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                if let Err(e) = callback.call_async::<()>((msg.topic, msg.payload)).await {
                    callback_state
                        .report_error("mqtt callback", &format!("{e}"))
                        .await;
                }
            }
        });
        state.track("mqtt/receiver", receiver_handle.abort_handle());

        mqtt.client = Some(shutdown_client.clone());
        mqtt.receiver = Some(receiver_handle.abort_handle());
        mqtt.subscriptions = Some(subs);
        // 脚本结束/进程退出时断开连接 (client 本体已移入事件循环, 关闭钩子用克隆)
        state.on_shutdown(Box::new(move || {
            let client = shutdown_client.clone();
            Box::pin(async move {
                let _ = client.disconnect().await;
            })
        }));
        Ok(())
    }

    /// Disconnects from the broker and stops the message callback task.
    pub async fn close(&self) -> anyhow::Result<()> {
        let (client, receiver) = {
            let mut mqtt = self.inner.write().await;
            // 作废本代连接: 正在重连的旧事件循环看到代数变化即退出
            mqtt.generation += 1;
            (mqtt.client.take(), mqtt.receiver.take())
        };
        let Some(client) = client else {
            return Err(anyhow::anyhow!("mqtt not connected"));
        };
        let _ = client.disconnect().await;
        if let Some(receiver) = receiver {
            receiver.abort();
        }
        Ok(())
    }

    fn register(self: &Arc<Self>, lua: &Lua) -> anyhow::Result<()> {
        let api = lua.create_table()?;
        let m = self.clone();
        api.set(
            "init",
            lua.create_async_function(
                move |_lua,
                      (id, host, port, username, password, qos, tls): (
                    String,
                    String,
                    u16,
                    Option<String>,
                    Option<String>,
                    Option<u8>,
                    Option<bool>,
                )| {
                    let m = m.clone();
                    async move {
                        m.init(id, host, port, username, password, qos, tls).await?;
                        Ok(())
                    }
                },
            )?,
        )?;
        let m = self.clone();
        api.set(
            "connect",
            lua.create_async_function(
                move |_lua, (topics, callback): (Option<Vec<String>>, LuaFunction)| {
                    let m = m.clone();
                    let state = RuntimeState::get(&_lua);
                    async move {
                        m.connect(&state, topics, callback).await?;
                        Ok(())
                    }
                },
            )?,
        )?;
        let m = self.clone();
        api.set(
            "subscribe",
            lua.create_async_function(move |_lua, (topics, qos): (Vec<String>, Option<u8>)| {
                let m = m.clone();
                async move { op_subscribe(&m.inner, topics, qos).await }
            })?,
        )?;
        let m = self.clone();
        api.set(
            "unsubscribe",
            lua.create_async_function(move |_lua, topics: Vec<String>| {
                let m = m.clone();
                async move { op_unsubscribe(&m.inner, topics).await }
            })?,
        )?;
        let m = self.clone();
        api.set(
            "publish",
            lua.create_async_function(
                move |_lua, (topic, payload, opts): (String, String, Option<LuaTable>)| {
                    let m = m.clone();
                    async move {
                        op_publish(&m.inner, topic, payload, opts).await?;
                        Ok(())
                    }
                },
            )?,
        )?;
        let m = self.clone();
        api.set(
            "close",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move {
                    m.close().await?;
                    Ok(())
                }
            })?,
        )?;
        lua.register_module(<Self as LuaModule>::NAME, api)?;
        Ok(())
    }
}

/// 发布消息; 未连接报 "mqtt not connected" (mqtt 模块与 mq 门面共用)
pub(crate) async fn op_publish(
    state: &MqttState,
    topic: String,
    payload: String,
    opts: Option<LuaTable>,
) -> anyhow::Result<()> {
    let (client, qos) = {
        let mqtt = state.read().await;
        (mqtt.client.clone(), mqtt.qos)
    };
    let client = client.ok_or_else(|| anyhow::anyhow!("mqtt not connected"))?;
    let qos = match &opts {
        Some(opts) => MqttModule::parse_qos(opts.get("qos")?)?,
        None => qos,
    };
    let retain: bool = match &opts {
        Some(opts) => opts.get("retain")?,
        None => false,
    };
    client
        .publish(&topic, qos, retain, payload)
        .await
        .context("mqtt publish failed")?;
    Ok(())
}

/// 运行中新增订阅; 重连后按当前订阅集合重新订阅
pub(crate) async fn op_subscribe(
    state: &MqttState,
    topics: Vec<String>,
    qos: Option<u8>,
) -> LuaResult<()> {
    let qos = MqttModule::parse_qos(qos)?;
    let (client, subs) = connected_parts(state).await?;
    let mut filters = subs.write().await;
    for t in &topics {
        filters.retain(|f| f.path != *t);
        filters.push(SubscribeFilter::new(t.clone(), qos));
    }
    client
        .subscribe_many(filters.clone())
        .await
        .map_err(|e| LuaError::RuntimeError(e.to_string()))
}

/// 运行中移除订阅; 未在订阅列表中的 topic 静默跳过
pub(crate) async fn op_unsubscribe(state: &MqttState, topics: Vec<String>) -> LuaResult<()> {
    let (client, subs) = connected_parts(state).await?;
    let mut filters = subs.write().await;
    for t in &topics {
        if let Some(pos) = filters.iter().position(|f| f.path == *t) {
            filters.remove(pos);
            client
                .unsubscribe(t)
                .await
                .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
        }
    }
    Ok(())
}

/// 已连接时的 (client, 订阅集); 未连接报错
async fn connected_parts(
    state: &MqttState,
) -> LuaResult<(AsyncClient, Arc<RwLock<Vec<SubscribeFilter>>>)> {
    let mqtt = state.read().await;
    match (&mqtt.client, &mqtt.subscriptions) {
        (Some(c), Some(s)) => Ok((c.clone(), s.clone())),
        _ => Err(LuaError::RuntimeError("mqtt not connected".to_string())),
    }
}

impl LuaModule for MqttModule {
    const NAME: &'static str = "mqtt";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = Arc::new(MqttModule::new());
        // 状态放进 app_data: mq.use(mqtt) 拿到同一份, mqtt.connect/close 对 mq 立即生效
        lua.set_app_data(module.inner.clone());
        module.register(lua)
    }
}

#[derive(Debug, Clone)]
pub struct MqttMessage {
    pub topic: String,
    pub payload: String,
}

impl MqttMessage {
    pub fn new(topic: String, payload: String) -> Self {
        Self { topic, payload }
    }
}

pub struct Mqtt {
    pub id: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub qos: QoS,
    pub tls: bool,
    pub client: Option<AsyncClient>,
    pub receiver: Option<tokio::task::AbortHandle>,
    /// 运行中订阅集: connect topics + subscribe - unsubscribe; 重连后按此重新订阅
    pub subscriptions: Option<Arc<RwLock<Vec<SubscribeFilter>>>>,
    /// 连接代数: connect/close 都会递增; 事件循环退出清理状态时只清除自己这一代, 不影响重连后的新连接
    pub generation: u64,
}

impl Mqtt {
    pub fn new() -> Self {
        Self {
            id: None,
            host: None,
            port: None,
            username: None,
            password: None,
            qos: QoS::AtMostOnce,
            tls: false,
            client: None,
            receiver: None,
            subscriptions: None,
            generation: 0,
        }
    }
}

#[cfg(test)]
mod test {

    #[cfg(feature = "rt")]
    use std::time::Duration;

    #[cfg(feature = "rt")]
    use crate::module::LuaModule;
    use crate::module::mq::mqtt::MqttModule;
    #[cfg(feature = "rt")]
    use crate::module::rt::rt::RtModule;
    use crate::module::testing;

    // 离线可跑: 仅覆盖未初始化/未连接的错误路径 (连真实 broker 需外部服务)
    #[tokio::test]
    async fn error_paths_test() {
        let lua = testing::lua_with::<MqttModule>();
        lua.load(
            r#"
        local mqtt = require('mqtt')
        assert(not pcall(function() mqtt.connect(nil, function() end) end))
        assert(not pcall(function() mqtt.publish('t', 'm') end))
        assert(not pcall(function() mqtt.close() end))
        mqtt.init('id', '127.0.0.1', 1883, 'u', 'p')
        assert(not pcall(function() mqtt.close() end))
        -- qos 越界报错
        assert(not pcall(function() mqtt.init('id', '127.0.0.1', 1883, nil, nil, 3) end))
        -- 未连接时 subscribe/unsubscribe 报错
        assert(not pcall(function() mqtt.subscribe({'a'}) end))
        assert(not pcall(function() mqtt.unsubscribe({'a'}) end))
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    // 离线可跑: 本地端口接受连接后立即关闭 (假 broker), 连接失败经 rt.on_error 上报且事件循环不退出
    #[cfg(feature = "rt")]
    #[tokio::test]
    async fn reconnect_reports_error_test() {
        let lua = testing::lua_with::<MqttModule>();
        RtModule::registry(lua).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                drop(socket);
            }
        });
        lua.load(format!(
            r#"
        local mqtt, rt = require('mqtt'), require('rt')
        errors = 0
        rt.on_error(function(source, err)
            assert(source == 'mqtt' and err:find('reconnecting', 1, true))
            errors = errors + 1
        end)
        mqtt.init('id', '127.0.0.1', {port}, nil, nil)
        mqtt.connect({{'t'}}, function() end)
        "#
        ))
        .exec_async()
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                if lua.globals().get::<i64>("errors").unwrap() >= 1 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("mqtt connection error was not reported");
    }
}
