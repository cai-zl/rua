//! 与具体消息中间件无关的 mq 入口。
//!
//! mqtt 等后端模块各自 init/connect/close + 同名函数, 可单独使用;
//! `mq.use(后端模块)` 绑定后 init/connect/publish/subscribe/unsubscribe/close 与后端同名同参 (同 cache.use(redis) 形态):
//! 绑定后永不回退, 未连接或后端 close 后 mq.* 直接报错。

use std::sync::Arc;

use mlua::prelude::*;
use tokio::sync::RwLock;

use crate::core::lua_err;
use crate::module::LuaModule;
use crate::module::mq::mqtt::{self, MqttState};

/// mq 当前绑定的后端 (持有 Arc, 克隆即释放 mq 锁; 之后才取后端状态锁, 两锁不嵌套)
#[derive(Clone)]
pub(crate) enum Backend {
    /// 共享 mqtt 模块的状态 (mqtt 模块单独使用与 mq 门面共用)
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
        match self {
            Backend::Mqtt(s) => {
                mqtt::op_init(s, id, host, port, username, password, qos, tls).await
            }
        }
    }

    async fn connect(
        &self,
        lua: &Lua,
        topics: Option<Vec<String>>,
        callback: LuaFunction,
    ) -> LuaResult<()> {
        match self {
            Backend::Mqtt(s) => mqtt::op_connect(lua, s, topics, callback).await,
        }
    }

    async fn close(&self) -> anyhow::Result<()> {
        match self {
            Backend::Mqtt(s) => mqtt::op_close(s).await,
        }
    }
}

fn not_bound() -> LuaError {
    LuaError::RuntimeError("mq not bound: mq.use(require('mqtt'))".into())
}

/// 与具体消息中间件无关的入口: mq.use(mqtt) 绑定后,
/// mq.init/connect/publish/subscribe/unsubscribe/close 与后端同名同参; 绑定后永不回退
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

        // use(mqtt): 绑定 mqtt 模块的共享状态 (未连接也可绑定); 绑定后永不回退
        let m = module.clone();
        api.set(
            "use",
            lua.create_async_function(move |lua, module_arg: LuaTable| {
                let m = m.clone();
                async move {
                    mqtt::expect_module(&lua, &module_arg)?;
                    let state = mqtt::state(&lua)?;
                    *m.inner.write().await = Some(Backend::Mqtt(state));
                    Ok(())
                }
            })?,
        )?;
        let m = module.clone();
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
                        let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                        b.init(id, host, port, username, password, qos, tls).await?;
                        Ok(())
                    }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "connect",
            lua.create_async_function(
                move |lua, (topics, callback): (Option<Vec<String>>, LuaFunction)| {
                    let m = m.clone();
                    async move {
                        let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                        b.connect(&lua, topics, callback).await?;
                        Ok(())
                    }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "close",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move {
                    let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                    b.close().await?;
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
                        b.publish(topic, payload, opts).await.map_err(lua_err)?;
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
    #[cfg(feature = "rt")]
    use std::time::Duration;

    use super::MqModule;
    #[cfg(feature = "rt")]
    use crate::module::LuaModule;
    #[cfg(feature = "rt")]
    use crate::module::mq::mqtt::MqttModule;
    #[cfg(feature = "rt")]
    use crate::module::rt::rt::RtModule;
    use crate::module::testing::lua_with;

    // 离线可跑: 未绑定时的错误路径 (连真实 broker 需外部服务)
    #[tokio::test]
    async fn mq_not_bound_test() {
        let lua = lua_with::<MqModule>();
        for call in [
            "require('mq').init('id', '127.0.0.1', 1883)",
            "require('mq').connect({'t'}, function() end)",
            "require('mq').close()",
            "require('mq').publish('t', 'm')",
            "require('mq').subscribe({'t'})",
            "require('mq').unsubscribe({'t'})",
        ] {
            let e = lua.load(call).exec_async().await.unwrap_err().to_string();
            assert!(e.contains("mq not bound"), "{call}: {e}");
        }
    }

    // 离线可跑: 未连接也可绑定, 门面 init/connect/close 与 mqtt 同名同参; 假 broker (accept 后立即断开) 驱动重连报错路径
    #[cfg(feature = "rt")]
    #[tokio::test]
    async fn mq_facade_lifecycle_test() {
        let lua = lua_with::<MqModule>();
        MqttModule::registry(lua).unwrap();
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
        local mq, rt = require('mq'), require('rt')
        local ok, err = pcall(mq.use, {{}})
        assert(not ok and tostring(err):find('mq.use expects the mqtt module', 1, true), err)
        -- 未 connect 也能绑定; 之后调用报 mqtt not connected, 不回退
        mq.use(require('mqtt'))
        ok, err = pcall(mq.publish, 't', 'm')
        assert(not ok and tostring(err):find('mqtt not connected', 1, true), err)
        ok, err = pcall(mq.close)
        assert(not ok and tostring(err):find('mqtt not connected', 1, true), err)
        -- init 之前 connect 报连接参数缺失
        ok, err = pcall(mq.connect, {{'t'}}, function() end)
        assert(not ok and tostring(err):find('id or host or port cannot be empty', 1, true), err)
        mq.init('id', '127.0.0.1', {port}, nil, nil)
        errors = 0
        rt.on_error(function(source, e)
            assert(source == 'mqtt' and e:find('reconnecting', 1, true))
            errors = errors + 1
        end)
        mq.connect({{'t'}}, function() end)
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
        .expect("mqtt connection error was not reported via mq facade");
    }
}
