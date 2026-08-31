use std::time::Duration;

use mlua::prelude::*;
use uuid::Uuid;

use crate::module::LuaModule;

pub struct UtilModule;

impl UtilModule {
    async fn sleep(_: Lua, timeout: u64) -> LuaResult<()> {
        tokio::time::sleep(Duration::from_millis(timeout)).await;
        Ok(())
    }

    fn uuid(_: &Lua, _: ()) -> LuaResult<String> {
        Ok(Uuid::new_v4().to_string())
    }

    fn timestamp_ms(_: &Lua, _: ()) -> LuaResult<i64> {
        let now = time::OffsetDateTime::now_utc();
        let timestamp = now.unix_timestamp() * 1000 + now.millisecond() as i64;
        Ok(timestamp)
    }
}

impl LuaModule for UtilModule {
    const NAME: &'static str = "util";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("sleep", lua.create_async_function(Self::sleep)?)?;
        module.set("uuid", lua.create_function(Self::uuid)?)?;
        module.set("timestamp_ms", lua.create_function(Self::timestamp_ms)?)?;
        lua.register_module("util", module)?;
        Ok(())
    }
}
