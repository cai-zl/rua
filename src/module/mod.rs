use mlua::prelude::Lua;

/// Lua模块统一 trait。
///
/// 新增模块步骤:
/// 1. 在 src/module/ 下新建文件并实现本 trait
/// 2. 在本文件添加 `mod` 声明, 并把类型加入 [register_module] 的注册列表
pub trait LuaModule {
    /// 注册到 Lua 的 require 名称 (用于错误信息)
    const NAME: &'static str;

    /// 注册模块内容; 需要全局状态的模块在此自行 Box::leak
    fn registry(lua: &'static Lua) -> anyhow::Result<()>;
}

/// 依次注册模块, 任一失败则返回带模块名的错误。
macro_rules! register_modules {
    ($lua:expr, $($ty:path),+ $(,)?) => {
        $(
            if let Err(e) = <$ty>::registry($lua) {
                return Err(anyhow::anyhow!("{} module load error: {}", <$ty>::NAME, e));
            }
        )+
    };
}

mod archive;
mod cache;
mod command;
mod extension;
mod file;
mod geo;
mod http;
mod list;
mod log;
mod mqtt;
mod mysql;
mod runtime;
mod serde;
mod str;
mod task;
mod util;

use self::{
    archive::ArchiveModule, cache::CacheModule, command::CommandModule, extension::ExtensionModule,
    file::FileModule, geo::GeoModule, http::HttpModule, list::ListModule, log::LogModule,
    mqtt::MqttModule, mysql::MySqlModule, runtime::RuntimeModule, serde::SerdeModule,
    str::StrModule, task::TaskModule, util::UtilModule,
};

pub fn register_module(lua: &'static Lua) -> anyhow::Result<()> {
    register_modules!(
        lua,
        CacheModule,
        MqttModule,
        MySqlModule,
        SerdeModule,
        UtilModule,
        LogModule,
        TaskModule,
        ListModule,
        RuntimeModule,
        ExtensionModule,
        StrModule,
        CommandModule,
        GeoModule,
        FileModule,
        ArchiveModule,
        HttpModule,
    );
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use mlua::prelude::*;

    use super::LuaModule;

    /// 注册单个模块的独立 Lua 实例, 供模块单测使用
    pub(crate) fn lua_with<T: LuaModule>() -> &'static Lua {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        T::registry(lua).expect("module registry failed");
        lua
    }
}
