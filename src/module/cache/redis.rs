use std::collections::HashSet;
use std::sync::Arc;

use anyhow::Context;
use mlua::prelude::*;
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, SetExpiry, SetOptions};
use tokio::sync::RwLock;

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

/// key 前缀默认值: keys/len/clear 只作用于该前缀, 不碰同库其它 key
pub(crate) const DEFAULT_PREFIX: &str = "rua:";

/// 一条已连接的 redis; ConnectionManager 可 Clone (共享底层连接) 且断线后台自动重连
#[derive(Clone)]
pub(crate) struct RedisConn {
    conn: ConnectionManager,
    prefix: String,
}

fn rt(e: redis::RedisError) -> LuaError {
    LuaError::RuntimeError(e.to_string())
}

/// 与 cache.set 共用的 TTL 校验
pub(crate) fn check_ttl(ttl_ms: Option<u64>) -> LuaResult<()> {
    if ttl_ms == Some(0) {
        return Err(LuaError::RuntimeError(
            "ttl must be greater than 0".to_string(),
        ));
    }
    Ok(())
}

/// 值按 JSON 存: table/number/string/bool 都能往返; 函数/userdata 序列化失败
fn encode(v: &LuaValue) -> LuaResult<String> {
    serde_json::to_string(v)
        .map_err(|e| LuaError::SerializeError(format!("value conversion to json error: {e}")))
}

fn decode(lua: &Lua, k: &str, json: &str) -> LuaResult<LuaValue> {
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(j) => Ok(lua.to_value(&j)?),
        Err(_) => Err(LuaError::RuntimeError(format!(
            "redis key '{k}' is not JSON"
        ))),
    }
}

impl RedisConn {
    /// 初始连接失败直接报错 (连接超时 1s); url 形如 redis://[:password@]host:port/db
    pub(crate) async fn connect(url: &str, prefix: String) -> anyhow::Result<Self> {
        let client = redis::Client::open(url).context("redis url error")?;
        let conn = ConnectionManager::new(client)
            .await
            .context("redis connect failed")?;
        Ok(Self { conn, prefix })
    }

    fn key(&self, k: &str) -> String {
        format!("{}{k}", self.prefix)
    }

    pub(crate) async fn get(mut self, lua: &Lua, k: &str) -> LuaResult<Option<LuaValue>> {
        let Some(json) = self
            .conn
            .get::<_, Option<String>>(self.key(k))
            .await
            .map_err(rt)?
        else {
            return Ok(None);
        };
        Ok(Some(decode(lua, k, &json)?))
    }

    /// 调用方已用 check_ttl 校验过
    pub(crate) async fn set(mut self, k: &str, v: LuaValue, ttl_ms: Option<u64>) -> LuaResult<()> {
        let json = encode(&v)?;
        let key = self.key(k);
        match ttl_ms {
            Some(ms) => {
                let opts = SetOptions::default().with_expiration(SetExpiry::PX(ms));
                self.conn
                    .set_options::<_, _, ()>(key, json, opts)
                    .await
                    .map_err(rt)
            }
            None => self.conn.set::<_, _, ()>(key, json).await.map_err(rt),
        }
    }

    pub(crate) async fn del(mut self, k: &str) -> LuaResult<()> {
        self.conn.del::<_, ()>(self.key(k)).await.map_err(rt)
    }

    pub(crate) async fn has(mut self, k: &str) -> LuaResult<bool> {
        self.conn.exists::<_, bool>(self.key(k)).await.map_err(rt)
    }

    /// SCAN MATCH 前缀* 去掉前缀并去重 (SCAN 可能重复返回); 顺序未定义
    /// shortcut: 前缀含 glob 元字符 (* ? [ ] \) 时 MATCH 范围会偏, 需要时再转义
    async fn scan(&mut self) -> LuaResult<Vec<String>> {
        let pattern = format!("{}*", self.prefix);
        let mut it = self
            .conn
            .scan_match::<_, String>(pattern)
            .await
            .map_err(rt)?;
        let mut seen = HashSet::new();
        while let Some(item) = it.next_item().await {
            let k = item.map_err(rt)?;
            seen.insert(k[self.prefix.len()..].to_string());
        }
        Ok(seen.into_iter().collect())
    }

    pub(crate) async fn keys(mut self, lua: &Lua) -> LuaResult<LuaTable> {
        let keys = self.scan().await?;
        let result = lua.create_table()?;
        for (i, k) in keys.into_iter().enumerate() {
            result.set(i + 1, k)?;
        }
        Ok(result)
    }

    pub(crate) async fn len(mut self) -> LuaResult<i64> {
        Ok(self.scan().await?.len() as i64)
    }

    /// 只删前缀内的 key (UNLINK), 不用 FLUSHDB
    pub(crate) async fn clear(mut self) -> LuaResult<()> {
        // scan() 返回的是去前缀名, 删除需还原完整 key
        let full: Vec<String> = self.scan().await?.iter().map(|k| self.key(k)).collect();
        if full.is_empty() {
            return Ok(());
        }
        self.conn.unlink::<_, ()>(&full).await.map_err(rt)
    }
}

/// redis 模块的状态; 同时放进 Lua app_data, cache.use(redis) 绑定的就是这一份 (同 RuntimeState::get 的写法)
pub(crate) type RedisState = Arc<RwLock<Option<RedisConn>>>;

pub struct RedisModule {
    inner: RedisState,
}

/// 取连接的公共前置: 未 connect 时报 "redis not connected"; 克隆后即释放读锁, IO 不串行
pub(crate) async fn conn(inner: &RedisState) -> LuaResult<RedisConn> {
    inner
        .read()
        .await
        .clone()
        .ok_or_else(|| LuaError::RuntimeError("redis not connected".to_string()))
}

/// cache.use 的入参校验: 必须是 require("redis") 返回的那个模块 table (package.loaded.redis)
pub(crate) fn expect_module(lua: &Lua, module: &LuaTable) -> LuaResult<()> {
    let loaded = lua
        .globals()
        .get::<LuaTable>("package")?
        .get::<LuaTable>("loaded")?
        .get::<LuaTable>("redis");
    match loaded {
        Ok(t) if t.to_pointer() == module.to_pointer() => Ok(()),
        _ => Err(LuaError::RuntimeError(
            "cache.use expects the redis module: require('redis')".to_string(),
        )),
    }
}

/// redis 模块的共享状态; 模块未注册 (项目模式未声明 dep) 时报错
pub(crate) fn state(lua: &Lua) -> LuaResult<RedisState> {
    lua.app_data_ref::<RedisState>()
        .map(|s| s.clone())
        .ok_or_else(|| LuaError::RuntimeError("redis module not loaded".to_string()))
}

impl LuaModule for RedisModule {
    const NAME: &'static str = "redis";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = Arc::new(RedisModule {
            inner: Arc::new(RwLock::new(None)),
        });
        // 状态放进 app_data: cache.use(redis) 拿到同一份, redis.connect/close 对 cache 立即生效
        lua.set_app_data(module.inner.clone());
        let api = lua.create_table()?;

        // connect(url, prefix?): 重复 connect 直接替换旧连接 (同 mysql)
        let m = module.clone();
        api.set(
            "connect",
            lua.create_async_function(move |lua, (url, prefix): (String, Option<String>)| {
                let m = m.clone();
                async move {
                    let prefix = prefix.unwrap_or_else(|| DEFAULT_PREFIX.to_string());
                    let conn = RedisConn::connect(&url, prefix)
                        .await
                        .map_err(|e| LuaError::RuntimeError(e.to_string()))?;
                    // 退出时断开: 同 mysql 的 on_shutdown 写法
                    let inner = m.inner.clone();
                    RuntimeState::get(&lua).on_shutdown(Box::new(move || {
                        let inner = inner.clone();
                        Box::pin(async move {
                            *inner.write().await = None;
                        })
                    }));
                    *m.inner.write().await = Some(conn);
                    Ok(())
                }
            })?,
        )?;

        // close(): 未连接时报 "redis not connected" (同 mysql.close)
        let m = module.clone();
        api.set(
            "close",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move {
                    m.inner
                        .write()
                        .await
                        .take()
                        .map(|_| ())
                        .ok_or_else(|| LuaError::RuntimeError("redis not connected".to_string()))
                }
            })?,
        )?;

        // get / set / del / has / keys / len / clear: 参数与 cache 完全一致
        let m = module.clone();
        api.set(
            "get",
            lua.create_async_function(move |lua, k: String| {
                let m = m.clone();
                async move { conn(&m.inner).await?.get(&lua, &k).await }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "set",
            lua.create_async_function(
                move |_lua, (k, v, ttl_ms): (String, LuaValue, Option<u64>)| {
                    let m = m.clone();
                    async move {
                        check_ttl(ttl_ms)?;
                        conn(&m.inner).await?.set(&k, v, ttl_ms).await
                    }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "del",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move { conn(&m.inner).await?.del(&k).await }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "has",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move { conn(&m.inner).await?.has(&k).await }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "keys",
            lua.create_async_function(move |lua, _: ()| {
                let m = m.clone();
                async move { conn(&m.inner).await?.keys(&lua).await }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "len",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move { conn(&m.inner).await?.len().await }
            })?,
        )?;
        let m = module;
        api.set(
            "clear",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move { conn(&m.inner).await?.clear().await }
            })?,
        )?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use mlua::prelude::*;

    use crate::module::cache::redis::{RedisModule, decode, encode};
    use crate::module::testing;

    #[tokio::test]
    async fn offline_errors() {
        let lua = testing::lua_with::<RedisModule>();
        let err = lua
            .load("return require('redis').get('a')")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("redis not connected"));
        let err = lua
            .load("return require('redis').set('z', 1, 0)")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("ttl must be greater than 0"));
        // 127.0.0.1:1 无服务 → 初始连接失败直接报错, 不进入后台重连
        let err = lua
            .load("return require('redis').connect('redis://127.0.0.1:1/')")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("redis connect failed"));
    }

    #[test]
    fn json_codec() {
        let lua = testing::lua_with::<RedisModule>();
        let v = lua
            .load("return { a = 1, b = 'x' }")
            .eval::<LuaValue>()
            .unwrap();
        // Lua table 遍历顺序不定, 不比对待定 JSON 文本; 编码结果经 decode 还原后校验
        let t = decode(&lua, "k", &encode(&v).unwrap()).unwrap();
        let f: LuaFunction = lua
            .load("return function(t) return t.a == 1 and t.b == 'x' end")
            .eval()
            .unwrap();
        let ok = f.call::<bool>(t).unwrap();
        assert!(ok);
        let err = decode(&lua, "k", "abc").unwrap_err();
        assert!(err.to_string().contains("not JSON"));
        let f = lua
            .load("return function() end")
            .eval::<LuaValue>()
            .unwrap();
        assert!(encode(&f).is_err());
    }
}
