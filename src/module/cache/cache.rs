use std::sync::Arc;

use mlua::prelude::*;
use tokio::sync::RwLock;

use crate::core::rt_err;
use crate::module::LuaModule;
#[cfg(feature = "redis")]
use crate::module::cache::redis::{self, RedisState};
#[cfg(feature = "redis")]
use crate::module::{app_state, expect_module};

/// cache.set / redis.set 共用的 TTL 校验
pub(crate) fn check_ttl(ttl_ms: Option<u64>) -> LuaResult<()> {
    if ttl_ms == Some(0) {
        return Err(rt_err("ttl must be greater than 0"));
    }
    Ok(())
}

pub enum Backend {
    Local(LuaTable),
    /// 共享 redis 模块的状态; 连接由 redis 的 op_connect/op_close 建立与关闭, cache 只转发, 不自建连接
    #[cfg(feature = "redis")]
    Redis(RedisState),
}

#[cfg(feature = "redis")]
fn not_bound() -> LuaError {
    rt_err("cache not bound: cache.use(require('redis'))")
}

pub struct CacheModule {
    inner: Arc<RwLock<Backend>>,
}

impl CacheModule {
    pub fn new(lua: &'static Lua) -> LuaResult<Self> {
        Ok(CacheModule {
            inner: Arc::new(RwLock::new(Backend::Local(lua.create_table()?))),
        })
    }

    fn now_ms() -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    /// 未过期的条目值; 已过期则惰性删除并视作不存在 (调用方持写锁)
    fn get_entry(cache: &LuaTable, k: &str) -> LuaResult<Option<LuaValue>> {
        let LuaValue::Table(entry) = cache.get(k)? else {
            return Ok(None);
        };
        let exp: Option<i64> = entry.get("exp")?;
        if exp.is_some_and(|ms| ms <= Self::now_ms()) {
            cache.set(k, LuaNil)?;
            return Ok(None);
        }
        Ok(Some(entry.get("v")?))
    }
}

impl LuaModule for CacheModule {
    const NAME: &'static str = "cache";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = Arc::new(CacheModule::new(lua)?);
        let api = lua.create_table()?;
        #[cfg(feature = "redis")]
        {
            // use(redis): 把底层换成 redis 模块的共享状态 (未连接也可绑定); 绑定后永不回退本地
            let m = module.clone();
            api.set(
                "use",
                lua.create_async_function(move |lua, module: LuaTable| {
                    let m = m.clone();
                    async move {
                        expect_module(&lua, &module, "cache", "redis")?;
                        let state = app_state::<RedisState>(&lua, "redis")?;
                        // 切换存储: 原本地条目不再可见 (不迁移)
                        *m.inner.write().await = Backend::Redis(state);
                        Ok(())
                    }
                })?,
            )?;
            // 绑定后 connect/close 与 redis 同名同参; 锁序 cache 锁 → redis 状态锁, 克隆 Arc 后先放 cache 锁
            let m = module.clone();
            api.set(
                "connect",
                lua.create_async_function(move |lua, (url, prefix): (String, Option<String>)| {
                    let m = m.clone();
                    async move {
                        let guard = m.inner.read().await;
                        match &*guard {
                            Backend::Redis(c) => {
                                let c = c.clone();
                                drop(guard);
                                redis::op_connect(&lua, &c, url, prefix).await
                            }
                            _ => Err(not_bound()),
                        }
                    }
                })?,
            )?;
            let m = module.clone();
            api.set(
                "close",
                lua.create_async_function(move |_lua, _: ()| {
                    let m = m.clone();
                    async move {
                        let guard = m.inner.read().await;
                        match &*guard {
                            Backend::Redis(c) => {
                                let c = c.clone();
                                drop(guard);
                                redis::op_close(&c).await
                            }
                            _ => Err(not_bound()),
                        }
                    }
                })?,
            )?;
        }
        let m = module.clone();
        api.set(
            "get",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move {
                    let mut guard = m.inner.write().await;
                    match &mut *guard {
                        Backend::Local(cache) => Self::get_entry(cache, &k),
                        #[cfg(feature = "redis")]
                        Backend::Redis(c) => {
                            let c = redis::conn(c).await?;
                            drop(guard);
                            c.get(&_lua, &k).await
                        }
                    }
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "set",
            lua.create_async_function(
                move |lua, (k, v, ttl_ms): (String, LuaValue, Option<u64>)| {
                    let m = m.clone();
                    async move {
                        check_ttl(ttl_ms)?;
                        let mut guard = m.inner.write().await;
                        match &mut *guard {
                            Backend::Local(cache) => {
                                // 条目包装为 { v = 值, exp = 过期毫秒时间戳 }, exp 仅在设置 TTL 时写入
                                let entry = lua.create_table()?;
                                entry.set("v", v)?;
                                if let Some(t) = ttl_ms {
                                    entry.set("exp", Self::now_ms() + t as i64)?;
                                }
                                cache.set(k, entry)
                            }
                            #[cfg(feature = "redis")]
                            Backend::Redis(c) => {
                                let c = redis::conn(c).await?;
                                drop(guard);
                                c.set(&k, v, ttl_ms).await
                            }
                        }
                    }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "del",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move {
                    let mut guard = m.inner.write().await;
                    match &mut *guard {
                        Backend::Local(cache) => cache.set(k, LuaNil),
                        #[cfg(feature = "redis")]
                        Backend::Redis(c) => {
                            let c = redis::conn(c).await?;
                            drop(guard);
                            c.del(&k).await
                        }
                    }
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "has",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move {
                    let mut guard = m.inner.write().await;
                    match &mut *guard {
                        Backend::Local(cache) => Ok(Self::get_entry(cache, &k)?.is_some()),
                        #[cfg(feature = "redis")]
                        Backend::Redis(c) => {
                            let c = redis::conn(c).await?;
                            drop(guard);
                            c.has(&k).await
                        }
                    }
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "keys",
            lua.create_async_function(move |lua, _: ()| {
                let m = m.clone();
                async move {
                    let mut guard = m.inner.write().await;
                    match &mut *guard {
                        Backend::Local(cache) => {
                            let mut keys = vec![];
                            for pair in cache.pairs::<String, LuaTable>() {
                                let (k, _) = pair?;
                                if Self::get_entry(cache, &k)?.is_some() {
                                    keys.push(k);
                                }
                            }
                            let result = lua.create_table()?;
                            for (i, k) in keys.into_iter().enumerate() {
                                result.set(i + 1, k)?;
                            }
                            Ok(result)
                        }
                        #[cfg(feature = "redis")]
                        Backend::Redis(c) => {
                            let c = redis::conn(c).await?;
                            drop(guard);
                            c.keys(&lua).await
                        }
                    }
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "len",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move {
                    let mut guard = m.inner.write().await;
                    match &mut *guard {
                        Backend::Local(cache) => {
                            let mut n = 0;
                            for pair in cache.pairs::<String, LuaTable>() {
                                let (k, _) = pair?;
                                if Self::get_entry(cache, &k)?.is_some() {
                                    n += 1;
                                }
                            }
                            Ok(n)
                        }
                        #[cfg(feature = "redis")]
                        Backend::Redis(c) => {
                            let c = redis::conn(c).await?;
                            drop(guard);
                            c.len().await
                        }
                    }
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "clear",
            lua.create_async_function(move |lua, _: ()| {
                let m = m.clone();
                async move {
                    let mut guard = m.inner.write().await;
                    match &mut *guard {
                        Backend::Local(cache) => {
                            *cache = lua.create_table()?;
                            Ok(())
                        }
                        #[cfg(feature = "redis")]
                        Backend::Redis(c) => {
                            let c = redis::conn(c).await?;
                            drop(guard);
                            c.clear().await
                        }
                    }
                }
            })?,
        )?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    #[cfg(feature = "redis")]
    use crate::module::LuaModule;
    use crate::module::cache::cache::CacheModule;
    #[cfg(feature = "redis")]
    use crate::module::cache::redis::RedisModule;
    use crate::module::testing;

    #[test]
    fn test() {
        let lua = testing::lua_with::<CacheModule>();
        lua.load(
            r#"
        local cache = require('cache')
        cache.set('a', 1)
        cache.set('b', 'x')
        assert(cache.get('a') == 1)
        assert(cache.get('b') == 'x')
        assert(cache.has('a') == true)
        assert(cache.has('nope') == false)
        assert(cache.len() == 2)
        local keys = cache.keys()
        assert(#keys == 2)
        cache.del('a')
        assert(cache.get('a') == nil)
        assert(cache.len() == 1)
        cache.clear()
        assert(cache.len() == 0)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[tokio::test]
    async fn ttl_expires_entries() {
        let lua = testing::lua_with::<CacheModule>();
        lua.load("local c = require('cache') c.set('t', 1, 20) c.set('k', 2) assert(c.has('t'))")
            .exec_async()
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        lua.load("local c = require('cache') assert(not c.has('t')) assert(c.get('t') == nil) assert(c.len() == 1 and #c.keys() == 1)")
            .exec_async()
            .await
            .unwrap();
        let err = lua
            .load("return require('cache').set('z', 1, 0)")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("ttl must be greater than 0"));
    }

    // 离线可跑: 门面生命周期 — 未绑定报错 / use 未连接也可绑定 / connect/close 与 redis 同名同参 (127.0.0.1:1 无服务走错误路径)
    #[cfg(feature = "redis")]
    #[tokio::test]
    async fn cache_facade_lifecycle_test() {
        let lua = testing::lua_with::<CacheModule>();
        RedisModule::registry(lua).unwrap();
        // 未绑定: connect/close 报 not bound
        let err = lua
            .load("require('cache').connect('redis://127.0.0.1:1/')")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cache not bound"));
        let err = lua.load("require('cache').close()").exec_async().await;
        assert!(err.unwrap_err().to_string().contains("cache not bound"));
        // 传错对象被拒
        let err = lua
            .load("require('cache').use({})")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("expects the redis module"));
        // 本地先写一条; 未 connect 时 use 成功 (可先绑定后连接), 本地条目不再可见, 不回退
        lua.load("local c = require('cache') c.set('a', 1)")
            .exec_async()
            .await
            .unwrap();
        lua.load("require('cache').use(require('redis'))")
            .exec_async()
            .await
            .unwrap();
        let err = lua
            .load("return require('cache').get('a')")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("redis not connected"));
        // connect 走 cache (1 端口无服务 → 连接失败); close 仍报未连接
        let err = lua
            .load("require('cache').connect('redis://127.0.0.1:1/')")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("redis connect failed"));
        let err = lua
            .load("require('cache').close()")
            .exec_async()
            .await
            .unwrap_err();
        assert!(err.to_string().contains("redis not connected"));
    }
}
