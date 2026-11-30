use std::sync::Arc;

use mlua::prelude::*;
use tokio::sync::RwLock;

use crate::module::LuaModule;

pub struct CacheModule {
    inner: Arc<RwLock<LuaTable>>,
}

impl CacheModule {
    pub fn new(lua: &'static Lua) -> Self {
        CacheModule {
            inner: Arc::new(RwLock::new(lua.create_table().unwrap())),
        }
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
        let module = Arc::new(CacheModule::new(lua));
        let api = lua.create_table()?;
        let m = module.clone();
        api.set(
            "get",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move {
                    let cache = m.inner.write().await;
                    Self::get_entry(&cache, &k)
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
                        if ttl_ms == Some(0) {
                            return Err(LuaError::RuntimeError(
                                "ttl must be greater than 0".to_string(),
                            ));
                        }
                        // 条目包装为 { v = 值, exp = 过期毫秒时间戳 }, exp 仅在设置 TTL 时写入
                        let entry = lua.create_table()?;
                        entry.set("v", v)?;
                        if let Some(t) = ttl_ms {
                            entry.set("exp", Self::now_ms() + t as i64)?;
                        }
                        m.inner.write().await.set(k, entry)
                    }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "del",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move { m.inner.write().await.set(k, LuaNil) }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "has",
            lua.create_async_function(move |_lua, k: String| {
                let m = m.clone();
                async move {
                    let cache = m.inner.write().await;
                    Ok(Self::get_entry(&cache, &k)?.is_some())
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "keys",
            lua.create_async_function(move |lua, _: ()| {
                let m = m.clone();
                async move {
                    let cache = m.inner.write().await;
                    let mut keys = vec![];
                    for pair in cache.pairs::<String, LuaTable>() {
                        let (k, _) = pair?;
                        if Self::get_entry(&cache, &k)?.is_some() {
                            keys.push(k);
                        }
                    }
                    let result = lua.create_table()?;
                    for (i, k) in keys.into_iter().enumerate() {
                        result.set(i + 1, k)?;
                    }
                    Ok(result)
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "len",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move {
                    let cache = m.inner.write().await;
                    let mut n = 0;
                    for pair in cache.pairs::<String, LuaTable>() {
                        let (k, _) = pair?;
                        if Self::get_entry(&cache, &k)?.is_some() {
                            n += 1;
                        }
                    }
                    Ok(n)
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "clear",
            lua.create_async_function(move |lua, _: ()| {
                let m = m.clone();
                async move {
                    let mut cache = m.inner.write().await;
                    *cache = lua.create_table()?;
                    Ok(())
                }
            })?,
        )?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::cache::CacheModule;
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
}
