#![allow(
    clippy::module_inception,
    reason = "the group's db.rs file shares the directory name (Module Layout Rules rule 2)"
)]
// 驱动无关的查询/事务泛型逻辑 + db 入口; 任一驱动启用即编译 (驱动模块依赖此处)
#[cfg(any(feature = "mysql", feature = "pgsql", feature = "sqlite"))]
pub(crate) mod db;
#[cfg(feature = "mysql")]
pub(crate) mod mysql;
#[cfg(feature = "pgsql")]
pub(crate) mod pgsql;
#[cfg(feature = "sqlite")]
pub(crate) mod sqlite;
