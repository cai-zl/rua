use mlua::prelude::Lua;

/// Lua模块统一 trait。
///
/// 新增模块步骤:
/// 1. 在 src/module/ 下新建文件并实现本 trait
/// 2. 在本文件添加 `mod` 声明, 并把类型加入下方 [BUILTIN] 表
pub trait LuaModule {
    /// 注册到 Lua 的 require 名称 (用于错误信息)
    const NAME: &'static str;

    /// 注册模块内容; 需要全局状态的模块在此自行 Box::leak
    fn registry(lua: &'static Lua) -> anyhow::Result<()>;
}

mod archive;
mod cache;
mod chan;
mod cmd;
mod db;
mod ext;
mod file;
mod geo;
mod http;
mod list;
mod log;
mod mqtt;
mod mysql;
mod pgsql;
pub(crate) mod project;
mod redis;
mod rt;
mod serde;
mod sqlite;
mod str;
mod task;
mod util;

use self::{
    archive::ArchiveModule, cache::CacheModule, chan::ChanModule, cmd::CmdModule, db::DbModule,
    ext::ExtModule, file::FileModule, geo::GeoModule, http::HttpModule, list::ListModule,
    log::LogModule, mqtt::MqttModule, mysql::MySqlModule, pgsql::PgSqlModule,
    project::ProjectModule, redis::RedisModule, rt::RtModule, serde::SerdeModule,
    sqlite::SqliteModule, str::StrModule, task::TaskModule, util::UtilModule,
};

/// 内置模块表 (唯一来源): rua lua 全量注册, 项目模式按 project.dep 声明按名注册
pub(crate) const BUILTIN: &[(&str, fn(&'static Lua) -> anyhow::Result<()>)] = &[
    (CacheModule::NAME, CacheModule::registry),
    (MqttModule::NAME, MqttModule::registry),
    (MySqlModule::NAME, MySqlModule::registry),
    (DbModule::NAME, DbModule::registry),
    (PgSqlModule::NAME, PgSqlModule::registry),
    (SqliteModule::NAME, SqliteModule::registry),
    (RedisModule::NAME, RedisModule::registry),
    (SerdeModule::NAME, SerdeModule::registry),
    (UtilModule::NAME, UtilModule::registry),
    (LogModule::NAME, LogModule::registry),
    (TaskModule::NAME, TaskModule::registry),
    (ListModule::NAME, ListModule::registry),
    (RtModule::NAME, RtModule::registry),
    (ExtModule::NAME, ExtModule::registry),
    (StrModule::NAME, StrModule::registry),
    (CmdModule::NAME, CmdModule::registry),
    (GeoModule::NAME, GeoModule::registry),
    (FileModule::NAME, FileModule::registry),
    (ArchiveModule::NAME, ArchiveModule::registry),
    (HttpModule::NAME, HttpModule::registry),
    (ProjectModule::NAME, ProjectModule::registry),
    (ChanModule::NAME, ChanModule::registry),
];

/// 依次注册全部内置模块, 任一失败则返回带模块名的错误
pub fn register_module(lua: &'static Lua) -> anyhow::Result<()> {
    for (name, registry) in BUILTIN {
        registry(lua).map_err(|e| anyhow::anyhow!("{name} module load error: {e}"))?;
    }
    Ok(())
}

pub fn is_builtin(name: &str) -> bool {
    BUILTIN.iter().any(|(n, _)| *n == name)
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
