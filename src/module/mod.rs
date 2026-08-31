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

mod cache;
mod command;
mod context;
mod extension;
mod file;
mod geo;
mod http;
mod log;
mod mqtt;
mod mysql;
mod serde;
mod str;
mod task;
mod util;
mod vector;

use self::{
    cache::CacheModule, command::CommandModule, context::ContextModule, extension::ExtensionModule,
    file::FileModule, geo::GeoModule, http::HttpModule, log::LogModule, mqtt::MqttModule,
    mysql::MySqlModule, serde::SerdeModule, str::StrModule, task::TaskModule, util::UtilModule,
    vector::VectorModule,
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
        VectorModule,
        ContextModule,
        ExtensionModule,
        StrModule,
        CommandModule,
        GeoModule,
        FileModule,
        HttpModule,
    );
    Ok(())
}
