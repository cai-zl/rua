//! 与具体消息中间件无关的 mq 入口。
//!
//! mqtt 等后端模块各自 init/connect/close + 同名函数, 可单独使用;
//! `mq.use(后端模块)` 绑定后通过 mq.publish/subscribe/unsubscribe 调用 (同 cache.use(redis) 形态):
//! 连接的建立与关闭仍由后端模块负责, 绑定后永不回退, 后端 close 后 mq.* 直接报错。

use std::sync::Arc;

use mlua::prelude::*;
use tokio::sync::RwLock;

use crate::module::LuaModule;
use crate::module::mq::mqtt::{self, MqttState};

/// mq 当前绑定的后端 (持有 Arc, 克隆即释放 mq 锁; 之后才取后端状态锁, 两锁不嵌套)
#[derive(Clone)]
pub(crate) enum Backend {
    /// 共享 mqtt 模块的状态; connect/close 都由 mqtt 模块管
    Mqtt(MqttState),
}

impl Backend {
    async fn publish(
        &self,
        topic: String,
        payload: String,
        opts: Option<LuaTable>,
    ) -> anyhow::Result<()> {
        match self {
            Backend::Mqtt(s) => mqtt::op_publish(s, topic, payload, opts).await,
        }
    }

    async fn subscribe(&self, topics: Vec<String>, qos: Option<u8>) -> LuaResult<()> {
        match self {
            Backend::Mqtt(s) => mqtt::op_subscribe(s, topics, qos).await,
        }
    }

    async fn unsubscribe(&self, topics: Vec<String>) -> LuaResult<()> {
        match self {
            Backend::Mqtt(s) => mqtt::op_unsubscribe(s, topics).await,
        }
    }
}

fn not_bound() -> LuaError {
    LuaError::RuntimeError("mq not bound: mq.use(require('mqtt'))".into())
}

/// 与具体消息中间件无关的入口: mq.use(mqtt) 绑定后,
/// mq.publish/subscribe/unsubscribe 与后端模块同名同参; 绑定后永不回退
pub struct MqModule {
    inner: Arc<RwLock<Option<Backend>>>,
}

impl LuaModule for MqModule {
    const NAME: &'static str = "mq";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = Arc::new(MqModule {
            inner: Arc::new(RwLock::new(None)),
        });
        let api = lua.create_table()?;

        // use(mqtt): 绑定 mqtt 模块的共享连接 (必须已 connect); 绑定后永不回退
        let m = module.clone();
        api.set(
            "use",
            lua.create_async_function(move |lua, module_arg: LuaTable| {
                let m = m.clone();
                async move {
                    mqtt::expect_module(&lua, &module_arg)?;
                    let state = mqtt::state(&lua)?;
                    // 未连接就拒绝: 用 mq 时连接缺失一律报错
                    if state.read().await.client.is_none() {
                        return Err(LuaError::RuntimeError("mqtt not connected".to_string()));
                    }
                    *m.inner.write().await = Some(Backend::Mqtt(state));
                    Ok(())
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "publish",
            lua.create_async_function(
                move |_lua, (topic, payload, opts): (String, String, Option<LuaTable>)| {
                    let m = m.clone();
                    async move {
                        let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                        b.publish(topic, payload, opts).await?;
                        Ok(())
                    }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "subscribe",
            lua.create_async_function(move |_lua, (topics, qos): (Vec<String>, Option<u8>)| {
                let m = m.clone();
                async move {
                    let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                    b.subscribe(topics, qos).await
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "unsubscribe",
            lua.create_async_function(move |_lua, topics: Vec<String>| {
                let m = m.clone();
                async move {
                    let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                    b.unsubscribe(topics).await
                }
            })?,
        )?;

        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::MqModule;
    use crate::module::LuaModule;
    use crate::module::mq::mqtt::MqttModule;
    use crate::module::testing::lua_with;

    // 离线可跑: 未绑定时的错误路径 (连真实 broker 需外部服务)
    #[tokio::test]
    async fn mq_not_bound_test() {
        let lua = lua_with::<MqModule>();
        for call in [
            "require('mq').publish('t', 'm')",
            "require('mq').subscribe({'t'})",
            "require('mq').unsubscribe({'t'})",
        ] {
            let e = lua.load(call).exec_async().await.unwrap_err().to_string();
            assert!(e.contains("mq not bound"), "{call}: {e}");
        }
    }

    #[tokio::test]
    async fn mq_use_requires_connected_mqtt_test() {
        let lua = lua_with::<MqModule>();
        MqttModule::registry(lua).unwrap();
        // 传错对象被拒
        let e = lua
            .load("require('mq').use({})")
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("mq.use expects the mqtt module"), "{e}");
        // mqtt 未 connect 时拒绝绑定
        let e = lua
            .load("require('mq').use(require('mqtt'))")
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("mqtt not connected"), "{e}");
    }
}
