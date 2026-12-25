use mlua::prelude::{Lua, LuaError, LuaTable};

/// Lua模块统一 trait。
///
/// 新增模块步骤:
/// 1. 在 src/module/<目录>/ 下新建文件并实现本 trait (目录 = 一个 Cargo feature)
/// 2. 该模块的第三方依赖在 Cargo.toml [features] 里挂到目录 feature 上
/// 3. 在本文件 module_list! 清单加一行: <目录>::<文件>::<Type>Module => "<feature>" (feature 驱动 cfg 门控与"未编译进"提示; any() 门控写显式 #[cfg] 前缀, 无条件编译不带后缀; 行均三段路径, feature-less 文件自引用别名)
pub trait LuaModule {
    /// 注册到 Lua 的 require 名称 (用于错误信息)
    const NAME: &'static str;

    /// 注册模块内容; 需要全局状态的模块在此自行 Box::leak
    fn registry(lua: &'static Lua) -> anyhow::Result<()>;
}

/// 内置模块清单 (单一来源): 一行一个模块, 生成 ALL / MODULE_FEATURE / BUILTIN。
/// 行格式: `<目录>::<文件>::<Type>Module => "<feature>"` — require 名取文件名 (Module Layout
/// Rules 规则 1, all_names_cover_builtin 测试据此校验), feature 同时驱动 BUILTIN 行的 cfg
/// 门控与"未编译进"报错提示 (enable 它即可用)。
/// 例外: any() 门控的门面 (db/http) 写显式 #[cfg(...)] 前缀且不带 `=> "<feature>"` 后缀
/// (二者互斥, 同时出现会双重门控); 无条件编译的模块 (project) 不带后缀。
/// 任何行都须三段路径; feature-less 的 group 文件经自引用别名提供 (见 project.rs)。
/// 声明顺序即注册顺序 (有语义: 后端先于门面注册)。
macro_rules! module_list {
    ($(
        $(#[cfg($cfg:meta)])?
        $dir:ident :: $file:ident :: $ty:ident $(=> $feat:literal)?
    ),+ $(,)?) => {
        /// 全部内置模块名 (与 feature 无关): contract test 据此区分"未编译进本次构建"与"不存在"; 运行时据此为未编译进的模块挂 preload 报错钩子。
        /// 顺序 = 声明序 (= 注册序, 与 BUILTIN 一致); 无消费方依赖顺序 (旧字母序有意放弃)
        pub(crate) const ALL: &[&str] = &[$( stringify!($file) ),+];

        /// (模块名, 提供它的 feature); missing_builtin 的提示用, 未列出的回落到模块名
        const MODULE_FEATURE: &[(&str, &str)] =
            &[$( $( (stringify!($file), $feat), )? )+];

        /// 内置模块表: rua lua 按此全量注册, 项目模式按 project.dep 声明按名注册; 未启用的 feature 不在表里
        pub(crate) const BUILTIN: &[(&str, RegistryFn)] = &[
            $(
                $(#[cfg($cfg)])?
                $(#[cfg(feature = $feat)])?
                (<$dir::$file::$ty>::NAME, <$dir::$file::$ty>::registry),
            )+
        ];
    };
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

/// 模块注册函数 (BUILTIN 第二列)
pub(crate) type RegistryFn = fn(&'static Lua) -> anyhow::Result<()>;

module_list! {
    cache::cache::CacheModule => "cache",
    mq::mqtt::MqttModule => "mq",
    mq::mq::MqModule => "mq",
    db::mysql::MysqlModule => "mysql",
    #[cfg(any(feature = "mysql", feature = "pgsql", feature = "sqlite"))] db::db::DbModule,
    db::pgsql::PgsqlModule => "pgsql",
    db::sqlite::SqliteModule => "sqlite",
    cache::redis::RedisModule => "redis",
    std::serde::SerdeModule => "std",
    std::config::ConfigModule => "std",
    std::time::TimeModule => "std",
    std::env::EnvModule => "std",
    std::log::LogModule => "std",
    rt::task::TaskModule => "rt",
    std::list::ListModule => "std",
    rt::rt::RtModule => "rt",
    rt::ext::ExtModule => "rt",
    std::str::StrModule => "std",
    std::cmd::CmdModule => "std",
    std::geo::GeoModule => "std",
    std::file::FileModule => "std",
    archive::tar::TarModule => "archive",
    archive::zip::ZipModule => "archive",
    #[cfg(any(feature = "http-client", feature = "http-server"))] http::http::HttpModule,
    socket::tcp::TcpModule => "socket",
    socket::udp::UdpModule => "socket",
    project::project::ProjectModule,
    std::chan::ChanModule => "std",
    std::base64::Base64Module => "std",
    std::hash::HashModule => "std",
    std::hex::HexModule => "std",
    std::path::PathModule => "std",
    std::random::RandomModule => "std",
    std::uri::UriModule => "std",
    ws::ws::WsModule => "ws",
}

#[cfg(any(feature = "redis", feature = "mq"))]
use mlua::prelude::LuaResult;

/// facade.use 的入参校验: 必须是 require(backend) 返回的那个模块 table (package.loaded[backend])
#[cfg(any(feature = "redis", feature = "mq"))]
pub(crate) fn expect_module(
    lua: &Lua,
    module: &LuaTable,
    facade: &str,
    backend: &str,
) -> LuaResult<()> {
    let loaded = lua
        .globals()
        .get::<LuaTable>("package")?
        .get::<LuaTable>("loaded")?
        .get::<LuaTable>(backend);
    match loaded {
        Ok(t) if t.to_pointer() == module.to_pointer() => Ok(()),
        _ => Err(crate::core::rt_err(format!(
            "{facade}.use expects the {backend} module: require('{backend}')"
        ))),
    }
}

/// 后端模块放进 app_data 的共享状态; 模块未注册 (项目模式未声明 dep) 时报错
#[cfg(any(feature = "redis", feature = "mq"))]
pub(crate) fn app_state<S: Clone + Send + Sync + 'static>(
    lua: &Lua,
    backend: &str,
) -> LuaResult<S> {
    lua.app_data_ref::<S>()
        .map(|s| s.clone())
        .ok_or_else(|| crate::core::rt_err(format!("{backend} module not loaded")))
}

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

    /// std/rt 成员的"未编译进"提示必须指向真实 feature (此前回落到模块名, 提示不存在的 feature)
    #[cfg(not(feature = "std"))]
    #[test]
    fn missing_hint_names_real_feature() {
        let msg = super::missing_builtin("serde").expect("serde 未编译时应有提示");
        assert!(msg.contains("rebuild with --features std"), "{msg}");
    }
}
