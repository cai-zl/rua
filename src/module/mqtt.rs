use std::time::Duration;

use mlua::prelude::*;
use ractor::{Actor, ActorProcessingErr, ActorRef};
use rumqttc::{AsyncClient, SubscribeFilter};
use tokio::sync::RwLock;

use crate::module::LuaModule;

pub struct MqttModule {
    mqtt: RwLock<Mqtt>,
}

impl MqttModule {
    pub fn new() -> Self {
        Self {
            mqtt: RwLock::new(Mqtt::new()),
        }
    }

    async fn init(
        &self,
        id: String,
        host: String,
        port: u16,
        username: Option<String>,
        password: Option<String>,
    ) -> LuaResult<()> {
        let mut mqtt = self.mqtt.write().await;
        mqtt.id = Some(id);
        mqtt.host = Some(host);
        mqtt.port = Some(port);
        mqtt.username = username;
        mqtt.password = password;
        Ok(())
    }

    async fn connect(&self, topics: Option<Vec<String>>, callback: LuaFunction) -> LuaResult<()> {
        let (id, host, port, username, password) = {
            let mqtt = self.mqtt.read().await;
            match (&mqtt.id, &mqtt.host, mqtt.port) {
                (Some(id), Some(host), Some(port)) => (
                    id.clone(),
                    host.clone(),
                    port,
                    mqtt.username.clone(),
                    mqtt.password.clone(),
                ),
                _ => {
                    return Err(LuaError::RuntimeError(
                        "id or host or port cannot be empty".to_string(),
                    ));
                }
            }
        };
        if self.mqtt.read().await.sender_ref.is_some() {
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
                .map(|t| SubscribeFilter::new(t, rumqttc::QoS::AtMostOnce))
                .collect::<Vec<SubscribeFilter>>();
            if let Err(e) = client.subscribe_many(topics_sub).await {
                return Err(LuaError::RuntimeError(e.to_string()));
            }
        }
        let receiver = MqttReceiver::new(callback);
        let receiver_ref = receiver.start().await?;

        let sender = MqttSender::new(client.clone());
        let sender_ref = sender.start().await?;
        {
            let mut mqtt = self.mqtt.write().await;
            mqtt.client = Some(client);
            mqtt.receiver_ref = Some(receiver_ref.clone());
            mqtt.sender_ref = Some(sender_ref);
        }
        tokio::spawn(async move {
            while let Ok(event) = event_loop.poll().await {
                if let rumqttc::Event::Incoming(packet) = event
                    && let rumqttc::Packet::Publish(v) = packet
                {
                    let payload = String::from_utf8_lossy(&v.payload);
                    let msg = MqttMessage::new(v.topic, payload.to_string());
                    if let Err(e) = receiver_ref.cast(msg) {
                        println!("mqtt message handle error: {}.", e);
                    }
                }
            }
            println!("mqtt event loop stopped (disconnected or connection error)");
        });
        Ok(())
    }

    pub async fn publish(&self, topic: String, payload: String) -> anyhow::Result<()> {
        let sender_ref = self
            .mqtt
            .read()
            .await
            .sender_ref
            .clone()
            .ok_or_else(|| anyhow::anyhow!("mqtt not connected"))?;
        sender_ref.cast(MqttMessage::new(topic, payload))?;
        Ok(())
    }

    /// Disconnects from the broker and stops the send/receive actors.
    pub async fn close(&self) -> anyhow::Result<()> {
        let (client, sender_ref, receiver_ref) = {
            let mut mqtt = self.mqtt.write().await;
            (
                mqtt.client.take(),
                mqtt.sender_ref.take(),
                mqtt.receiver_ref.take(),
            )
        };
        let Some(client) = client else {
            return Err(anyhow::anyhow!("mqtt not connected"));
        };
        let _ = client.disconnect().await;
        if let Some(sender_ref) = sender_ref {
            sender_ref.stop(Some("close".into()));
        }
        if let Some(receiver_ref) = receiver_ref {
            receiver_ref.stop(Some("close".into()));
        }
        Ok(())
    }
}

impl MqttModule {
    fn register(&'static self, lua: &Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set(
            "init",
            lua.create_async_function(
                async |_lua,
                       (id, host, port, username, password): (
                    String,
                    String,
                    u16,
                    Option<String>,
                    Option<String>,
                )| {
                    self.init(id, host, port, username, password).await?;
                    Ok(())
                },
            )?,
        )?;
        module.set(
            "connect",
            lua.create_async_function(
                async |_lua, (topics, callback): (Option<Vec<String>>, LuaFunction)| {
                    self.connect(topics, callback).await?;
                    Ok(())
                },
            )?,
        )?;
        module.set(
            "publish",
            lua.create_async_function(async |_lua, (topic, payload): (String, String)| {
                self.publish(topic, payload).await?;
                Ok(())
            })?,
        )?;
        module.set(
            "close",
            lua.create_async_function(async |_lua, _: ()| {
                self.close().await?;
                Ok(())
            })?,
        )?;
        lua.register_module("mqtt", module)?;
        Ok(())
    }
}

impl LuaModule for MqttModule {
    const NAME: &'static str = "mqtt";

    fn registry(_lua: &'static Lua) -> anyhow::Result<()> {
        let module: &'static MqttModule = Box::leak(Box::new(MqttModule::new()));
        module.register(_lua)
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

/// mqtt消息接收员
pub struct MqttReceiver {
    callback: LuaFunction,
}

impl MqttReceiver {
    pub fn new(callback: LuaFunction) -> Self {
        Self { callback }
    }

    pub async fn start(self) -> anyhow::Result<ActorRef<MqttMessage>> {
        let (actor_ref, _) = Actor::spawn(None, self, ()).await?;
        Ok(actor_ref)
    }
}

impl Actor for MqttReceiver {
    type Msg = MqttMessage;
    type State = ();
    type Arguments = ();

    async fn pre_start(
        &self,
        _myself: ActorRef<Self::Msg>,
        _arguments: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        Ok(())
    }

    async fn handle(
        &self,
        _myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        _state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        if let Err(e) = self
            .callback
            .call_async::<()>((message.topic, message.payload))
            .await
        {
            println!("mqtt callback error: {}.", e);
        }
        Ok(())
    }
}

/// mqtt消息发送员
pub struct MqttSender {
    client: AsyncClient,
}

impl MqttSender {
    pub fn new(client: AsyncClient) -> Self {
        Self { client }
    }

    pub async fn start(self) -> anyhow::Result<ActorRef<MqttMessage>> {
        let (actor_ref, _) = Actor::spawn(None, self, ()).await?;
        Ok(actor_ref)
    }
}

impl Actor for MqttSender {
    type Msg = MqttMessage;
    type State = ();
    type Arguments = ();

    async fn pre_start(
        &self,
        _myself: ActorRef<Self::Msg>,
        _arguments: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        Ok(())
    }

    async fn handle(
        &self,
        _myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        _state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        if let Err(e) = self
            .client
            .publish(
                &message.topic,
                rumqttc::QoS::AtMostOnce,
                false,
                message.payload,
            )
            .await
        {
            println!("mqtt message send error: {}.", e);
        }
        Ok(())
    }
}

pub struct Mqtt {
    pub id: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub client: Option<AsyncClient>,
    pub sender_ref: Option<ActorRef<MqttMessage>>,
    pub receiver_ref: Option<ActorRef<MqttMessage>>,
}

impl Mqtt {
    pub fn new() -> Self {
        Self {
            id: None,
            host: None,
            port: None,
            username: None,
            password: None,
            client: None,
            sender_ref: None,
            receiver_ref: None,
        }
    }
}
