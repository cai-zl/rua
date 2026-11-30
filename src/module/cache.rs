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
                    match m.inner.read().await.get::<LuaValue>(k) {
                        Ok(v) => Ok(Some(v)),
                        Err(_) => Ok(None),
                    }
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "set",
            lua.create_async_function(move |_lua, (k, v): (String, LuaValue)| {
                let m = m.clone();
                async move { m.inner.write().await.set(k, v) }
            })?,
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
                    Ok(matches!(
                        m.inner.read().await.get::<LuaValue>(k),
                        Ok(v) if !v.is_nil()
                    ))
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "keys",
            lua.create_async_function(move |lua, _: ()| {
                let m = m.clone();
                async move {
                    let cache = m.inner.read().await;
                    let keys: Vec<String> = cache
                        .pairs::<String, LuaValue>()
                        .filter_map(|p| p.ok().map(|(k, _)| k))
                        .collect();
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
                    Ok(m.inner
                        .read()
                        .await
                        .pairs::<String, LuaValue>()
                        .filter(|p| p.is_ok())
                        .count())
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
        lua.register_module("cache", api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use mlua::prelude::*;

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
}
