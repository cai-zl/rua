use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use mlua::prelude::*;
use rumqttc::{AsyncClient, QoS, SubscribeFilter};
use tokio::sync::{RwLock, mpsc};

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

pub struct MqttModule {
    mqtt: Arc<RwLock<Mqtt>>,
}

impl MqttModule {
    pub fn new() -> Self {
        Self {
            mqtt: Arc::new(RwLock::new(Mqtt::new())),
        }
    }

    async fn init(
        &self,
        id: String,
        host: String,
        port: u16,
        username: Option<String>,
        password: Option<String>,
        qos: Option<u8>,
    ) -> LuaResult<()> {
        let qos = match qos.unwrap_or(0) {
            0 => QoS::AtMostOnce,
            1 => QoS::AtLeastOnce,
            2 => QoS::ExactlyOnce,
            other => {
                return Err(LuaError::RuntimeError(format!(
                    "qos must be 0, 1 or 2, got {other}"
                )));
            }
        };
        let mut mqtt = self.mqtt.write().await;
        mqtt.id = Some(id);
        mqtt.host = Some(host);
        mqtt.port = Some(port);
        mqtt.username = username;
        mqtt.password = password;
        mqtt.qos = qos;
        Ok(())
    }

    async fn connect(
        &self,
        state: &Arc<RuntimeState>,
        topics: Option<Vec<String>>,
        callback: LuaFunction,
    ) -> LuaResult<()> {
        let (id, host, port, username, password, qos) = {
            let mqtt = self.mqtt.read().await;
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
        let mut mqtt = self.mqtt.write().await;
        if mqtt.client.is_some() {
            return Err(LuaError::RuntimeError("mqtt already connected".to_string()));
        }
        let mut options = rumqttc::MqttOptions::new(id, host, port);
        options.set_keep_alive(Duration::from_secs(60));
        if let (Some(u), Some(p)) = (username, password) {
            options.set_credentials(u, p);
        }
        let (client, mut event_loop) = rumqttc::AsyncClient::new(options, 10);
        if let Some(ts) = topics {
            let topics_sub = ts
                .into_iter()
                .map(|t| SubscribeFilter::new(t, qos))
                .collect::<Vec<SubscribeFilter>>();
            if let Err(e) = client.subscribe_many(topics_sub).await {
                return Err(LuaError::RuntimeError(e.to_string()));
            }
        }
        let (tx, mut rx) = mpsc::channel::<MqttMessage>(64);
        mqtt.generation += 1;
        let generation = mqtt.generation;

        // broker 事件循环 -> channel; 退出(断线/连接错误)时若仍是本次连接则清理状态,
        // 使后续 connect 可重连、publish 报 not connected 而不是静默丢消息
        let mqtt_state = self.mqtt.clone();
        let eventloop_handle = tokio::spawn(async move {
            while let Ok(event) = event_loop.poll().await {
                if let rumqttc::Event::Incoming(packet) = event
                    && let rumqttc::Packet::Publish(v) = packet
                {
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
            }
            println!("mqtt event loop stopped (disconnected or connection error)");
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

        mqtt.client = Some(client.clone());
        mqtt.receiver = Some(receiver_handle.abort_handle());
        // 脚本结束/进程退出时断开连接
        state.on_shutdown(Box::new(move || {
            let client = client.clone();
            Box::pin(async move {
                let _ = client.disconnect().await;
            })
        }));
        Ok(())
    }

    pub async fn publish(&self, topic: String, payload: String) -> anyhow::Result<()> {
        let (client, qos) = {
            let mqtt = self.mqtt.read().await;
            (mqtt.client.clone(), mqtt.qos)
        };
        let client = client.ok_or_else(|| anyhow::anyhow!("mqtt not connected"))?;
        client
            .publish(&topic, qos, false, payload)
            .await
            .context("mqtt publish failed")?;
        Ok(())
    }

    /// Disconnects from the broker and stops the message callback task.
    pub async fn close(&self) -> anyhow::Result<()> {
        let (client, receiver) = {
            let mut mqtt = self.mqtt.write().await;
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
                      (id, host, port, username, password, qos): (
                    String,
                    String,
                    u16,
                    Option<String>,
                    Option<String>,
                    Option<u8>,
                )| {
                    let m = m.clone();
                    async move {
                        m.init(id, host, port, username, password, qos).await?;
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
            "publish",
            lua.create_async_function(move |_lua, (topic, payload): (String, String)| {
                let m = m.clone();
                async move {
                    m.publish(topic, payload).await?;
                    Ok(())
                }
            })?,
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

impl LuaModule for MqttModule {
    const NAME: &'static str = "mqtt";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        Arc::new(MqttModule::new()).register(lua)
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
    pub client: Option<AsyncClient>,
    pub receiver: Option<tokio::task::AbortHandle>,
    /// 连接代数: 事件循环退出清理状态时只清除自己这一代的连接, 不影响重连后的新连接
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
            client: None,
            receiver: None,
            generation: 0,
        }
    }
}

#[cfg(test)]
mod test {

    use crate::module::mqtt::MqttModule;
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
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }
}
