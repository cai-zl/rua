use mlua::prelude::*;

use crate::module::LuaModule;

pub struct HttpModule;

impl LuaModule for HttpModule {
    const NAME: &'static str = "http";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        // reqwest 以 rustls-no-provider 编译 (去掉默认 aws-lc, 与 sqlx 统一到 ring): 进程级 provider 只能装一次, 已装时的 Err 忽略
        let _ = rustls::crypto::ring::default_provider().install_default();
        let module = lua.create_table()?;
        super::client::register(lua, &module)?;
        super::server::register(lua, &module)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}
