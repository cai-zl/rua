use mlua::prelude::{Lua, LuaError, LuaTable};

/// Lua模块统一 trait。
///
/// 新增模块步骤:
/// 1. 在 src/module/<目录>/ 下新建文件并实现本 trait (目录 = 一个 Cargo feature)
/// 2. 该模块的第三方依赖在 Cargo.toml [features] 里挂到目录 feature 上
/// 3. 在本文件加带 #[cfg(feature)] 的 use, 把类型加入下方 [BUILTIN] 表 (同样带 cfg), 名字加入 [ALL]
pub trait LuaModule {
    /// 注册到 Lua 的 require 名称 (用于错误信息)
    const NAME: &'static str;

    /// 注册模块内容; 需要全局状态的模块在此自行 Box::leak
    fn registry(lua: &'static Lua) -> anyhow::Result<()>;
}

#[cfg(feature = "archive")]
pub(crate) mod archive;
#[cfg(feature = "cache")]
pub(crate) mod cache;
#[cfg(any(feature = "mysql", feature = "pgsql", feature = "sqlite"))]
pub(crate) mod db;
#[cfg(any(feature = "http-client", feature = "http-server"))]
pub(crate) mod http;
#[cfg(feature = "mq")]
pub(crate) mod mq;
pub(crate) mod project;
#[cfg(feature = "rt")]
pub(crate) mod rt;
#[cfg(feature = "socket")]
pub(crate) mod socket;
#[cfg(feature = "std")]
pub(crate) mod std;
#[cfg(feature = "ws")]
pub(crate) mod ws;

#[cfg(feature = "archive")]
use self::archive::{tar::TarModule, zip::ZipModule};
#[cfg(feature = "cache")]
use self::cache::cache::CacheModule;
#[cfg(feature = "redis")]
use self::cache::redis::RedisModule;
#[cfg(any(feature = "mysql", feature = "pgsql", feature = "sqlite"))]
use self::db::db::DbModule;
#[cfg(feature = "mysql")]
use self::db::mysql::MysqlModule;
#[cfg(feature = "pgsql")]
use self::db::pgsql::PgsqlModule;
#[cfg(feature = "sqlite")]
use self::db::sqlite::SqliteModule;
#[cfg(any(feature = "http-client", feature = "http-server"))]
use self::http::http::HttpModule;
#[cfg(feature = "mq")]
use self::mq::{mq::MqModule, mqtt::MqttModule};
use self::project::ProjectModule;
#[cfg(feature = "rt")]
use self::rt::{ext::ExtModule, rt::RtModule, task::TaskModule};
#[cfg(feature = "socket")]
use self::socket::{tcp::TcpModule, udp::UdpModule};
#[cfg(feature = "std")]
use self::std::{
    base64::Base64Module, chan::ChanModule, cmd::CmdModule, config::ConfigModule, env::EnvModule,
    file::FileModule, geo::GeoModule, hash::HashModule, hex::HexModule, list::ListModule,
    log::LogModule, path::PathModule, random::RandomModule, serde::SerdeModule, str::StrModule,
    time::TimeModule, uri::UriModule,
};
#[cfg(feature = "ws")]
use self::ws::ws::WsModule;

/// 全部内置模块名 (与 feature 无关, 字母序): contract test 据此区分"未编译进本次构建"与"不存在"; 运行时据此为未编译进的模块挂 preload 报错钩子
pub(crate) const ALL: &[&str] = &[
    "base64", "cache", "chan", "cmd", "config", "db", "env", "ext", "file", "geo", "hash", "hex",
    "http", "list", "log", "mq", "mqtt", "mysql", "path", "pgsql", "project", "random", "redis",
    "rt", "serde", "sqlite", "str", "tar", "task", "tcp", "time", "udp", "uri", "ws", "zip",
];

/// 名字与提供它的 Cargo feature 不同的内置模块 (其余 feature 与模块同名); 仅用于"未编译进"错误提示
const MODULE_FEATURE: &[(&str, &str)] = &[
    ("mqtt", "mq"),
    ("tar", "archive"),
    ("tcp", "socket"),
    ("udp", "socket"),
    ("zip", "archive"),
];

/// 模块注册函数 (BUILTIN 第二列)
pub(crate) type RegistryFn = fn(&'static Lua) -> anyhow::Result<()>;

/// 内置模块表 (唯一来源): rua lua 按此全量注册, 项目模式按 project.dep 声明按名注册; 未启用的 feature 不在表里
pub(crate) const BUILTIN: &[(&str, RegistryFn)] = &[
    #[cfg(feature = "cache")]
    (CacheModule::NAME, CacheModule::registry),
    #[cfg(feature = "mq")]
    (MqttModule::NAME, MqttModule::registry),
    #[cfg(feature = "mq")]
    (MqModule::NAME, MqModule::registry),
    #[cfg(feature = "mysql")]
    (MysqlModule::NAME, MysqlModule::registry),
    #[cfg(any(feature = "mysql", feature = "pgsql", feature = "sqlite"))]
    (DbModule::NAME, DbModule::registry),
    #[cfg(feature = "pgsql")]
    (PgsqlModule::NAME, PgsqlModule::registry),
    #[cfg(feature = "sqlite")]
    (SqliteModule::NAME, SqliteModule::registry),
    #[cfg(feature = "redis")]
    (RedisModule::NAME, RedisModule::registry),
    #[cfg(feature = "std")]
    (SerdeModule::NAME, SerdeModule::registry),
    #[cfg(feature = "std")]
    (ConfigModule::NAME, ConfigModule::registry),
    #[cfg(feature = "std")]
    (TimeModule::NAME, TimeModule::registry),
    #[cfg(feature = "std")]
    (EnvModule::NAME, EnvModule::registry),
    #[cfg(feature = "std")]
    (LogModule::NAME, LogModule::registry),
    #[cfg(feature = "rt")]
    (TaskModule::NAME, TaskModule::registry),
    #[cfg(feature = "std")]
    (ListModule::NAME, ListModule::registry),
    #[cfg(feature = "rt")]
    (RtModule::NAME, RtModule::registry),
    #[cfg(feature = "rt")]
    (ExtModule::NAME, ExtModule::registry),
    #[cfg(feature = "std")]
    (StrModule::NAME, StrModule::registry),
    #[cfg(feature = "std")]
    (CmdModule::NAME, CmdModule::registry),
    #[cfg(feature = "std")]
    (GeoModule::NAME, GeoModule::registry),
    #[cfg(feature = "std")]
    (FileModule::NAME, FileModule::registry),
    #[cfg(feature = "archive")]
    (TarModule::NAME, TarModule::registry),
    #[cfg(feature = "archive")]
    (ZipModule::NAME, ZipModule::registry),
    #[cfg(any(feature = "http-client", feature = "http-server"))]
    (HttpModule::NAME, HttpModule::registry),
    #[cfg(feature = "socket")]
    (TcpModule::NAME, TcpModule::registry),
    #[cfg(feature = "socket")]
    (UdpModule::NAME, UdpModule::registry),
    (ProjectModule::NAME, ProjectModule::registry),
    #[cfg(feature = "std")]
    (ChanModule::NAME, ChanModule::registry),
    #[cfg(feature = "std")]
    (Base64Module::NAME, Base64Module::registry),
    #[cfg(feature = "std")]
    (HashModule::NAME, HashModule::registry),
    #[cfg(feature = "std")]
    (HexModule::NAME, HexModule::registry),
    #[cfg(feature = "std")]
    (PathModule::NAME, PathModule::registry),
    #[cfg(feature = "std")]
    (RandomModule::NAME, RandomModule::registry),
    #[cfg(feature = "std")]
    (UriModule::NAME, UriModule::registry),
    #[cfg(feature = "ws")]
    (WsModule::NAME, WsModule::registry),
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

/// name 是内置模块但未编译进本次构建 (在 ALL 里、不在 BUILTIN 里) 时, 返回可直接报给脚本的错误文本
pub fn missing_builtin(name: &str) -> Option<String> {
    if is_builtin(name) || !ALL.contains(&name) {
        return None;
    }
    let feature = MODULE_FEATURE
        .iter()
        .find(|(m, _)| *m == name)
        .map_or(name, |(_, f)| *f);
    Some(format!(
        "module `{name}` is a built-in module but is not compiled into this build; rebuild with --features {feature}"
    ))
}

/// 未编译进的内置模块挂到 package.preload 报错: 不挂则 require 落到文件搜索器, 而脚本目录排在
/// package.path 首位, 同名文件 (如 examples/cache.lua) 会把正在运行的脚本当模块递归 require 到 C stack overflow
pub fn reserve_missing(lua: &'static Lua) -> anyhow::Result<()> {
    let preload: LuaTable = lua.globals().get::<LuaTable>("package")?.get("preload")?;
    for name in ALL {
        if let Some(msg) = missing_builtin(name) {
            preload.set(
                *name,
                lua.create_function(move |_, (): ()| {
                    Err::<(), _>(LuaError::RuntimeError(msg.clone()))
                })?,
            )?;
        }
    }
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

#[cfg(test)]
mod test {
    use super::{ALL, BUILTIN};

    /// ALL 必须覆盖 BUILTIN (任何 feature 组合下都成立); 全量 feature 下两者必须一致, 防止 ALL 残留已删模块名
    #[test]
    fn all_names_cover_builtin() {
        for (name, _) in BUILTIN {
            assert!(ALL.contains(name), "`{name}` missing from ALL");
        }
        #[cfg(all(
            feature = "archive",
            feature = "cache",
            feature = "redis",
            feature = "mq",
            feature = "http-client",
            feature = "http-server",
            feature = "socket",
            feature = "rt",
            feature = "std",
            feature = "mysql",
            feature = "pgsql",
            feature = "sqlite"
        ))]
        assert_eq!(ALL.len(), BUILTIN.len(), "ALL has stale names");
    }

    /// 未编译进的内置模块: require 直接报可读错误, 不落到文件搜索器 (全量 feature 下无缺失模块, 无事可测)
    #[test]
    fn missing_builtin_require_errors_clearly() {
        use mlua::prelude::*;
        let Some(name) = ALL.iter().find(|n| !super::is_builtin(n)) else {
            return;
        };
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        super::reserve_missing(lua).unwrap();
        let msg = lua
            .load(format!("require('{name}')"))
            .exec()
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("is a built-in module but is not compiled into this build"),
            "{msg}"
        );
        assert!(msg.contains("rebuild with --features "), "{msg}");
        assert!(!msg.contains("stack overflow"), "{msg}");
    }
}
