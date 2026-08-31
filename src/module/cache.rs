use mlua::prelude::*;
use tokio::sync::RwLock;

use crate::module::LuaModule;

pub struct CacheModule {
    inner: RwLock<LuaTable>,
}

impl CacheModule {
    pub fn new(lua: &'static Lua) -> Self {
        CacheModule {
            inner: RwLock::new(lua.create_table().unwrap()),
        }
    }

    fn register(&'static self, lua: &Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set(
            "get",
            lua.create_async_function(async |_lua, k: String| {
                match self.inner.read().await.get::<LuaValue>(k) {
                    Ok(v) => Ok(Some(v)),
                    Err(_) => Ok(None),
                }
            })?,
        )?;
        module.set(
            "set",
            lua.create_async_function(async |_lua, (k, v): (String, LuaValue)| {
                self.inner.write().await.set(k, v)
            })?,
        )?;
        module.set(
            "del",
            lua.create_async_function(async |_lua, k: String| {
                self.inner.write().await.set(k, LuaNil)
            })?,
        )?;
        module.set(
            "has",
            lua.create_async_function(async |_lua, k: String| {
                Ok(matches!(
                    self.inner.read().await.get::<LuaValue>(k),
                    Ok(v) if !v.is_nil()
                ))
            })?,
        )?;
        module.set(
            "keys",
            lua.create_async_function(async |lua, _: ()| {
                let cache = self.inner.read().await;
                let keys: Vec<String> = cache
                    .pairs::<String, LuaValue>()
                    .filter_map(|p| p.ok().map(|(k, _)| k))
                    .collect();
                let result = lua.create_table()?;
                for (i, k) in keys.into_iter().enumerate() {
                    result.set(i + 1, k)?;
                }
                Ok(result)
            })?,
        )?;
        module.set(
            "len",
            lua.create_async_function(async |_lua, _: ()| {
                Ok(self
                    .inner
                    .read()
                    .await
                    .pairs::<String, LuaValue>()
                    .filter(|p| p.is_ok())
                    .count())
            })?,
        )?;
        module.set(
            "clear",
            lua.create_async_function(async |lua, _: ()| {
                let mut cache = self.inner.write().await;
                *cache = lua.create_table()?;
                Ok(())
            })?,
        )?;
        lua.register_module("cache", module)?;
        Ok(())
    }
}

impl LuaModule for CacheModule {
    const NAME: &'static str = "cache";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module: &'static CacheModule = Box::leak(Box::new(CacheModule::new(lua)));
        module.register(lua)
    }
}

#[cfg(test)]
mod test {
    use mlua::prelude::*;

    use crate::module::{LuaModule, cache::CacheModule};

    #[test]
    fn test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        CacheModule::registry(lua).unwrap();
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
