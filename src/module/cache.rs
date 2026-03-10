use mlua::prelude::*;
use tokio::sync::RwLock;

use crate::module::StaticStatefulModule;

pub struct CacheModule {
    inner: RwLock<LuaTable>,
}

impl CacheModule {
    pub fn new(lua: &Lua) -> Self {
        CacheModule {
            inner: RwLock::new(lua.create_table().unwrap()),
        }
    }
}

impl StaticStatefulModule for CacheModule {
    fn registry(&'static self, lua: &Lua) -> anyhow::Result<()> {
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
                Ok(self.inner.write().await.set(k, v)?)
            })?,
        )?;
        module.set(
            "del",
            lua.create_async_function(async |_lua, k: String| {
                Ok(self.inner.read().await.set(k, LuaNil)?)
            })?,
        )?;
        lua.register_module("cache", module)?;
        Ok(())
    }
}