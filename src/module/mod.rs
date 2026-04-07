use anyhow::anyhow;
use mlua::prelude::Lua;

use crate::module::prelude::*;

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
mod prelude;
mod serde;
mod str;
mod task;
mod util;
mod vector;

/// 有状态模块
pub trait StatefulModule {
    fn registry(&self, lua: &Lua) -> anyhow::Result<()>;
}

/// 全局状态模块
pub trait StaticStatefulModule {
    fn registry(&'static self, lua: &Lua) -> anyhow::Result<()>;
}

/// 无状态模块
pub trait StatelessModule {
    fn registry(lua: &Lua) -> anyhow::Result<()>;
}

pub fn register_module(lua: &'static Lua) -> anyhow::Result<()> {
    let cache_module: &'static CacheModule = Box::leak(Box::new(CacheModule::new(&lua)));
    let mqtt_module: &'static MqttModule = Box::leak(Box::new(MqttModule::new()));
    let mysql_module: &'static MySqlModule = Box::leak(Box::new(MySqlModule::new(&lua)));
    if let Err(e) = mysql_module.registry(&lua) {
        return Err(anyhow!("mysql module load error: {}", e));
    }
    if let Err(e) = mqtt_module.registry(&lua) {
        return Err(anyhow!("mqtt module load error: {}", e));
    }
    if let Err(e) = SerdeModule::registry(&lua) {
        return Err(anyhow!("serde module load error: {}", e));
    }
    if let Err(e) = UtilModule::registry(&lua) {
        return Err(anyhow!("util module load error: {}", e));
    }
    if let Err(e) = LogModule::registry(&lua) {
        return Err(anyhow!("log module load error: {}", e));
    }
    if let Err(e) = cache_module.registry(&lua) {
        return Err(anyhow!("cache module load error: {}", e));
    }
    if let Err(e) = TaskModule::registry(&lua) {
        return Err(anyhow!("task module load error: {}", e));
    }
    if let Err(e) = VectorModule::registry(&lua) {
        return Err(anyhow!("vector module load error: {}", e));
    }
    if let Err(e) = ContextModule::registry(&lua) {
        return Err(anyhow!("context module load error: {}", e));
    }
    if let Err(e) = ExtensionModule::registry(&lua) {
        return Err(anyhow!("ext module load error: {}", e));
    }
    if let Err(e) = StrModule::registry(&lua) {
        return Err(anyhow!("str module load error: {}", e));
    }
    if let Err(e) = CommandModule::registry(&lua) {
        return Err(anyhow!("command module load error: {}", e));
    }
    if let Err(e) = GeoModule::registry(&lua) {
        return Err(anyhow!("geo module load error: {}", e));
    }
    if let Err(e) = FileModule::registry(&lua) {
        return Err(anyhow!("file module load error: {}", e));
    }
    if let Err(e) = HttpModule::registry(&lua) {
        return Err(anyhow!("http module load error: {}", e));
    }
    Ok(())
}
