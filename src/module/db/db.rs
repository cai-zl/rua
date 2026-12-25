//! 与具体数据库无关的 db 入口 + 驱动钩子 trait。
//!
//! mysql / sqlite / pgsql 三个后端模块各自 connect/close + 同名函数, 可单独使用;
//! `db.use(后端模块)` 绑定后 connect/close/query/execute/insert/transaction 同名同参 (同 cache.use(redis) 形态)。
//! 新增数据库 = 新文件实现 [Driver] 钩子 + 调一次 [register_backend]。

use std::future::Future;
use std::sync::Arc;

use anyhow::Context;
use mlua::prelude::*;
#[cfg(feature = "mysql")]
use sqlx::MySql;
#[cfg(feature = "pgsql")]
use sqlx::Postgres;
#[cfg(feature = "sqlite")]
use sqlx::Sqlite;
use sqlx::pool::PoolConnection;
use sqlx::{Database, Pool, Transaction};
use tokio::sync::RwLock;

use crate::core::state::RuntimeState;
use crate::core::{lua_err, rt_err};
use crate::module::LuaModule;

/// 一种数据库驱动的差异点; 其余逻辑 (查询/事务) 全部泛型共用
pub(crate) trait Driver: Database {
    /// require 名, 也用于错误信息 ("mysql not connected")
    const NAME: &'static str;

    /// 连接前对 url 的改写 (pgsql:// → postgres://), 默认不改
    fn connect_url(url: String) -> String {
        url
    }

    /// 占位符转换 (pgsql 的 ? → $1..$n), 默认不改
    fn prepare(sql: &str) -> String {
        sql.to_string()
    }

    /// 单个 Lua 值绑定到查询; sqlx 的 Encode/Type 按驱动实现, 绑定留在 trait 上:
    /// 默认体覆盖 mysql/sqlite, pgsql 覆盖 Integer 分支 (INT4)
    /// where 即各后端都实现了基础标量的 Encode/Type, 使默认体可对泛型 Self 编译
    fn bind_one<'q>(
        q: sqlx::query::Query<'q, Self, <Self as sqlx::Database>::Arguments<'q>>,
        v: LuaValue,
    ) -> anyhow::Result<sqlx::query::Query<'q, Self, <Self as sqlx::Database>::Arguments<'q>>>
    where
        Option<String>: sqlx::Encode<'q, Self> + sqlx::Type<Self>,
        bool: sqlx::Encode<'q, Self> + sqlx::Type<Self>,
        f64: sqlx::Encode<'q, Self> + sqlx::Type<Self>,
        i64: sqlx::Encode<'q, Self> + sqlx::Type<Self>,
        String: sqlx::Encode<'q, Self> + sqlx::Type<Self>,
    {
        match v {
            LuaValue::Nil => Ok(q.bind(Option::<String>::None)),
            LuaValue::Boolean(b) => Ok(q.bind(b)),
            LuaValue::Integer(i) => Ok(q.bind(i)),
            LuaValue::Number(n) => Ok(q.bind(n)),
            LuaValue::String(s) => Ok(q.bind(s.to_str()?.to_string())),
            _ => Err(anyhow::anyhow!(
                "unsupported parameter type for {} binding",
                <Self as Driver>::NAME
            )),
        }
    }

    /// 绑定参数并执行, 返回全部行 (绑定走 [Driver::bind_one], 执行循环因 sqlx 泛型
    /// Future 的 Send 证明而留在各驱动)
    fn fetch_all(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> impl Future<Output = anyhow::Result<Vec<Self::Row>>> + Send;

    /// 绑定参数并执行, 返回 QueryResult
    fn execute(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> impl Future<Output = anyhow::Result<Self::QueryResult>> + Send;

    fn rows_affected(r: &Self::QueryResult) -> u64;

    /// None 表示该库没有 last-insert-id (Lua 侧返回 nil)
    fn insert_id(r: &Self::QueryResult) -> anyhow::Result<Option<i64>>;

    /// 单行结果 -> Lua 表; 实现用 db/mod.rs 的 set_opt!/set_map!/set_fallback! 同形臂宏
    fn row_to_table(lua: &Lua, row: &Self::Row) -> anyhow::Result<LuaTable>;
}

/// 查询并返回行数组 (空结果为 nil)
pub(crate) async fn query<DB: Driver>(
    lua: &Lua,
    conn: &mut DB::Connection,
    sql: &str,
    params: LuaVariadic<LuaValue>,
) -> anyhow::Result<Option<LuaTable>> {
    let sql = DB::prepare(sql);
    let rows = DB::fetch_all(&mut *conn, &sql, params)
        .await
        .context(format!("{} query failed", <DB as Driver>::NAME))?;
    if rows.is_empty() {
        return Ok(None);
    }
    let result = lua.create_table()?;
    for (i, row) in rows.iter().enumerate() {
        result.set(i + 1, DB::row_to_table(lua, row)?)?;
    }
    Ok(Some(result))
}

/// 执行并返回受影响行数
pub(crate) async fn execute<DB: Driver>(
    conn: &mut DB::Connection,
    sql: &str,
    params: LuaVariadic<LuaValue>,
) -> anyhow::Result<u64> {
    let sql = DB::prepare(sql);
    let r = DB::execute(&mut *conn, &sql, params)
        .await
        .context(format!("{} execute failed", <DB as Driver>::NAME))?;
    Ok(DB::rows_affected(&r))
}

/// 与 execute 相同的参数绑定, 返回 last-insert-id (无此概念的库为 nil)
pub(crate) async fn insert<DB: Driver>(
    conn: &mut DB::Connection,
    sql: &str,
    params: LuaVariadic<LuaValue>,
) -> anyhow::Result<Option<i64>> {
    let sql = DB::prepare(sql);
    let r = DB::execute(&mut *conn, &sql, params)
        .await
        .context(format!("{} execute failed", <DB as Driver>::NAME))?;
    DB::insert_id(&r)
}

/// 事务回调收到的独占连接句柄; tx 被取走后所有方法报 "transaction already finished"
pub(crate) struct TxConn<DB: Database> {
    tx: Option<Transaction<'static, DB>>,
}

impl<DB: Driver> LuaUserData for TxConn<DB> {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method_mut(
            "query",
            |lua, mut this, (sql, params): (String, LuaVariadic<LuaValue>)| async move {
                let tx = this
                    .tx
                    .as_mut()
                    .ok_or_else(|| rt_err("transaction already finished"))?;
                query::<DB>(&lua, &mut **tx, &sql, params)
                    .await
                    .map_err(lua_err)
            },
        );
        methods.add_async_method_mut(
            "execute",
            |_lua, mut this, (sql, params): (String, LuaVariadic<LuaValue>)| async move {
                let tx = this
                    .tx
                    .as_mut()
                    .ok_or_else(|| rt_err("transaction already finished"))?;
                execute::<DB>(&mut **tx, &sql, params)
                    .await
                    .map_err(lua_err)
            },
        );
        methods.add_async_method_mut(
            "insert",
            |_lua, mut this, (sql, params): (String, LuaVariadic<LuaValue>)| async move {
                let tx = this
                    .tx
                    .as_mut()
                    .ok_or_else(|| rt_err("transaction already finished"))?;
                insert::<DB>(&mut **tx, &sql, params).await.map_err(lua_err)
            },
        );
    }
}

/// 事务本体: 回调收到独占 conn; 回调返回 false 回滚并返回 false,
/// 其余返回值提交并原样返回; 回调报错自动回滚并抛错
pub(crate) async fn transaction<DB: Driver>(
    lua: &Lua,
    pool: Pool<DB>,
    callback: LuaFunction,
) -> LuaResult<LuaValue> {
    let tx = pool.begin().await.map_err(|e| {
        LuaError::RuntimeError(format!(
            "{} begin transaction failed: {e}",
            <DB as Driver>::NAME
        ))
    })?;
    let conn = lua.create_userdata(TxConn::<DB> { tx: Some(tx) })?;
    let result = callback.call_async::<LuaValue>(conn.clone()).await;
    let commit = matches!(&result, Ok(v) if !matches!(v, LuaValue::Boolean(false)));
    let taken = conn.borrow_mut::<TxConn<DB>>()?.tx.take();
    let Some(tx) = taken else {
        return Err(rt_err("transaction already finished"));
    };
    if commit {
        tx.commit().await.map_err(|e| {
            LuaError::RuntimeError(format!("{} commit failed: {e}", <DB as Driver>::NAME))
        })?;
        result
    } else {
        let _ = tx.rollback().await;
        match result {
            Ok(_) => Ok(LuaValue::Boolean(false)),
            Err(e) => Err(e),
        }
    }
}

/// 一种后端的连接池状态; 放进 Lua app_data, db.use(后端) 绑定的就是这一份 (同 redis)
pub(crate) type DbState<DB> = Arc<RwLock<Option<Pool<DB>>>>;

fn not_connected<DB: Driver>() -> LuaError {
    LuaError::RuntimeError(format!("{} not connected", <DB as Driver>::NAME))
}

async fn acquire<DB: Driver>(state: &DbState<DB>) -> LuaResult<Pool<DB>> {
    state.read().await.clone().ok_or_else(not_connected::<DB>)
}

async fn acquire_conn<DB: Driver>(state: &DbState<DB>) -> LuaResult<PoolConnection<DB>> {
    acquire(state).await?.acquire().await.map_err(|e| {
        LuaError::RuntimeError(format!(
            "{} acquire connection failed: {e}",
            <DB as Driver>::NAME
        ))
    })
}

pub(crate) async fn op_query<DB: Driver>(
    state: &DbState<DB>,
    lua: &Lua,
    sql: String,
    params: LuaVariadic<LuaValue>,
) -> LuaResult<Option<LuaTable>> {
    let mut conn = acquire_conn::<DB>(state).await?;
    query::<DB>(lua, &mut conn, &sql, params)
        .await
        .map_err(lua_err)
}

pub(crate) async fn op_execute<DB: Driver>(
    state: &DbState<DB>,
    sql: String,
    params: LuaVariadic<LuaValue>,
) -> LuaResult<u64> {
    let mut conn = acquire_conn::<DB>(state).await?;
    execute::<DB>(&mut conn, &sql, params)
        .await
        .map_err(lua_err)
}

pub(crate) async fn op_insert<DB: Driver>(
    state: &DbState<DB>,
    sql: String,
    params: LuaVariadic<LuaValue>,
) -> LuaResult<Option<i64>> {
    let mut conn = acquire_conn::<DB>(state).await?;
    insert::<DB>(&mut conn, &sql, params).await.map_err(lua_err)
}

pub(crate) async fn op_transaction<DB: Driver>(
    state: &DbState<DB>,
    lua: &Lua,
    callback: LuaFunction,
) -> LuaResult<LuaValue> {
    let pool = acquire::<DB>(state).await?;
    transaction::<DB>(lua, pool, callback).await
}

/// 建立连接 (重复 connect 直接替换旧连接, 关旧池); 后端模块与 db 门面共用
pub(crate) async fn op_connect<DB: Driver>(
    lua: &Lua,
    state: &DbState<DB>,
    url: String,
) -> LuaResult<()> {
    let url = DB::connect_url(url);
    let pool = Pool::<DB>::connect(&url)
        .await
        .context(format!("{} connect failed", <DB as Driver>::NAME))
        .map_err(lua_err)?;
    let close_pool = pool.clone();
    RuntimeState::get(lua).on_shutdown(Box::new(move || {
        let pool = close_pool.clone();
        Box::pin(async move {
            pool.close().await;
        })
    }));
    let old = state.write().await.replace(pool);
    if let Some(old) = old {
        old.close().await;
    }
    Ok(())
}

/// 关闭连接池; 未连接报 "<驱动> not connected"; 后端模块与 db 门面共用
pub(crate) async fn op_close<DB: Driver>(state: &DbState<DB>) -> LuaResult<()> {
    let pool = state.write().await.take().ok_or_else(not_connected::<DB>)?;
    pool.close().await;
    Ok(())
}

/// 生成后端模块表: connect/close/query/execute/insert/transaction, 参数与返回三库一致
pub(crate) fn register_backend<DB: Driver>(
    lua: &'static Lua,
    state: DbState<DB>,
) -> LuaResult<LuaTable> {
    let api = lua.create_table()?;

    let st = state.clone();
    api.set(
        "connect",
        lua.create_async_function(move |lua, url: String| {
            let st = st.clone();
            async move { op_connect::<DB>(&lua, &st, url).await }
        })?,
    )?;

    let st = state.clone();
    api.set(
        "close",
        lua.create_async_function(move |_lua, _: ()| {
            let st = st.clone();
            async move { op_close::<DB>(&st).await }
        })?,
    )?;

    let st = state.clone();
    api.set(
        "query",
        lua.create_async_function(move |lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
            let st = st.clone();
            async move { op_query::<DB>(&st, &lua, sql, params).await }
        })?,
    )?;

    let st = state.clone();
    api.set(
        "execute",
        lua.create_async_function(
            move |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                let st = st.clone();
                async move { op_execute::<DB>(&st, sql, params).await }
            },
        )?,
    )?;

    let st = state.clone();
    api.set(
        "insert",
        lua.create_async_function(
            move |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                let st = st.clone();
                async move { op_insert::<DB>(&st, sql, params).await }
            },
        )?,
    )?;

    let st = state;
    api.set(
        "transaction",
        lua.create_async_function(move |lua, callback: LuaFunction| {
            let st = st.clone();
            async move { op_transaction::<DB>(&st, &lua, callback).await }
        })?,
    )?;

    Ok(api)
}

/// db 当前绑定的后端 (持有 Arc, 克隆即释放 db 锁)
#[derive(Clone)]
pub(crate) enum Backend {
    #[cfg(feature = "mysql")]
    MySql(DbState<MySql>),
    #[cfg(feature = "sqlite")]
    Sqlite(DbState<Sqlite>),
    #[cfg(feature = "pgsql")]
    Pg(DbState<Postgres>),
}

impl Backend {
    pub(crate) async fn connect(&self, lua: &Lua, url: String) -> LuaResult<()> {
        match self {
            #[cfg(feature = "mysql")]
            Backend::MySql(s) => op_connect::<MySql>(lua, s, url).await,
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(s) => op_connect::<Sqlite>(lua, s, url).await,
            #[cfg(feature = "pgsql")]
            Backend::Pg(s) => op_connect::<Postgres>(lua, s, url).await,
        }
    }

    pub(crate) async fn close(&self) -> LuaResult<()> {
        match self {
            #[cfg(feature = "mysql")]
            Backend::MySql(s) => op_close::<MySql>(s).await,
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(s) => op_close::<Sqlite>(s).await,
            #[cfg(feature = "pgsql")]
            Backend::Pg(s) => op_close::<Postgres>(s).await,
        }
    }

    pub(crate) async fn query(
        &self,
        lua: &Lua,
        sql: String,
        params: LuaVariadic<LuaValue>,
    ) -> LuaResult<Option<LuaTable>> {
        match self {
            #[cfg(feature = "mysql")]
            Backend::MySql(s) => op_query::<MySql>(s, lua, sql, params).await,
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(s) => op_query::<Sqlite>(s, lua, sql, params).await,
            #[cfg(feature = "pgsql")]
            Backend::Pg(s) => op_query::<Postgres>(s, lua, sql, params).await,
        }
    }

    pub(crate) async fn execute(
        &self,
        sql: String,
        params: LuaVariadic<LuaValue>,
    ) -> LuaResult<u64> {
        match self {
            #[cfg(feature = "mysql")]
            Backend::MySql(s) => op_execute::<MySql>(s, sql, params).await,
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(s) => op_execute::<Sqlite>(s, sql, params).await,
            #[cfg(feature = "pgsql")]
            Backend::Pg(s) => op_execute::<Postgres>(s, sql, params).await,
        }
    }

    pub(crate) async fn insert(
        &self,
        sql: String,
        params: LuaVariadic<LuaValue>,
    ) -> LuaResult<Option<i64>> {
        match self {
            #[cfg(feature = "mysql")]
            Backend::MySql(s) => op_insert::<MySql>(s, sql, params).await,
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(s) => op_insert::<Sqlite>(s, sql, params).await,
            #[cfg(feature = "pgsql")]
            Backend::Pg(s) => op_insert::<Postgres>(s, sql, params).await,
        }
    }

    pub(crate) async fn transaction(
        &self,
        lua: &Lua,
        callback: LuaFunction,
    ) -> LuaResult<LuaValue> {
        match self {
            #[cfg(feature = "mysql")]
            Backend::MySql(s) => op_transaction::<MySql>(s, lua, callback).await,
            #[cfg(feature = "sqlite")]
            Backend::Sqlite(s) => op_transaction::<Sqlite>(s, lua, callback).await,
            #[cfg(feature = "pgsql")]
            Backend::Pg(s) => op_transaction::<Postgres>(s, lua, callback).await,
        }
    }
}

/// db.use 的入参校验: 必须是 package.loaded 里已编译驱动 (mysql / sqlite / pgsql) 之一的那个 table
pub(crate) fn backend_from_module(lua: &Lua, module: &LuaTable) -> LuaResult<Backend> {
    let loaded = lua
        .globals()
        .get::<LuaTable>("package")?
        .get::<LuaTable>("loaded")?;
    // 未编译的驱动不在候选里; (驱动名, 从 app_data 取共享状态构造 Backend 的函数指针)
    type Pick = fn(&Lua) -> Option<Backend>;
    let candidates: &[(&str, Pick)] = &[
        #[cfg(feature = "mysql")]
        (<MySql as Driver>::NAME, |lua| {
            lua.app_data_ref::<DbState<MySql>>()
                .map(|s| Backend::MySql(s.clone()))
        }),
        #[cfg(feature = "sqlite")]
        (<Sqlite as Driver>::NAME, |lua| {
            lua.app_data_ref::<DbState<Sqlite>>()
                .map(|s| Backend::Sqlite(s.clone()))
        }),
        #[cfg(feature = "pgsql")]
        (<Postgres as Driver>::NAME, |lua| {
            lua.app_data_ref::<DbState<Postgres>>()
                .map(|s| Backend::Pg(s.clone()))
        }),
    ];
    for (name, state) in candidates {
        if let Ok(t) = loaded.get::<LuaTable>(*name)
            && t.to_pointer() == module.to_pointer()
        {
            return state(lua)
                .ok_or_else(|| LuaError::RuntimeError(format!("{name} module not loaded")));
        }
    }
    Err(LuaError::RuntimeError(format!(
        "db.use expects a database module: {}",
        candidates
            .iter()
            .map(|(n, _)| *n)
            .collect::<Vec<_>>()
            .join(", ")
    )))
}

fn not_bound() -> LuaError {
    rt_err("db not bound: db.use(require('mysql'))")
}

/// 与具体数据库无关的入口: db.use(mysql/sqlite/pgsql) 绑定后,
/// db.connect/close/query/execute/insert/transaction 与后端模块同名同参; 绑定后永不回退
pub struct DbModule {
    inner: Arc<RwLock<Option<Backend>>>,
}

impl LuaModule for DbModule {
    const NAME: &'static str = "db";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = Arc::new(DbModule {
            inner: Arc::new(RwLock::new(None)),
        });
        let api = lua.create_table()?;

        let m = module.clone();
        api.set(
            "use",
            lua.create_async_function(move |lua, module_arg: LuaTable| {
                let m = m.clone();
                async move {
                    let backend = backend_from_module(&lua, &module_arg)?;
                    *m.inner.write().await = Some(backend);
                    Ok(())
                }
            })?,
        )?;

        let m = module.clone();
        api.set(
            "connect",
            lua.create_async_function(move |lua, url: String| {
                let m = m.clone();
                async move {
                    let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                    b.connect(&lua, url).await
                }
            })?,
        )?;

        let m = module.clone();
        api.set(
            "close",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move {
                    let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                    b.close().await
                }
            })?,
        )?;

        let m = module.clone();
        api.set(
            "query",
            lua.create_async_function(
                move |lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    let m = m.clone();
                    async move {
                        let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                        b.query(&lua, sql, params).await
                    }
                },
            )?,
        )?;

        let m = module.clone();
        api.set(
            "execute",
            lua.create_async_function(
                move |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    let m = m.clone();
                    async move {
                        let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                        b.execute(sql, params).await
                    }
                },
            )?,
        )?;

        let m = module.clone();
        api.set(
            "insert",
            lua.create_async_function(
                move |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    let m = m.clone();
                    async move {
                        let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                        b.insert(sql, params).await
                    }
                },
            )?,
        )?;

        let m = module;
        api.set(
            "transaction",
            lua.create_async_function(move |lua, callback: LuaFunction| {
                let m = m.clone();
                async move {
                    let b = m.inner.read().await.clone().ok_or_else(not_bound)?;
                    b.transaction(&lua, callback).await
                }
            })?,
        )?;

        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use mlua::prelude::*;
    #[cfg(feature = "mysql")]
    use sqlx::MySql;
    #[cfg(feature = "pgsql")]
    use sqlx::Postgres;
    #[cfg(feature = "sqlite")]
    use sqlx::Sqlite;

    use super::DbModule;
    #[cfg(feature = "sqlite")]
    use crate::module::LuaModule;
    #[cfg(feature = "sqlite")]
    use crate::module::db::sqlite::SqliteModule;
    use crate::module::testing::lua_with;

    #[test]
    fn bind_params_all_drivers() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        let ok: LuaVariadic<LuaValue> = vec![
            LuaValue::Nil,
            LuaValue::Boolean(true),
            LuaValue::Integer(1),
            LuaValue::Number(1.5),
            LuaValue::String(lua.create_string("s").unwrap()),
        ]
        .into();
        // 绑定链构造成功 (真实执行需在线服务)
        let bad = || LuaValue::Table(lua.create_table().unwrap());
        #[cfg(feature = "mysql")]
        {
            let mut q = sqlx::query::<MySql>("select 1");
            for p in ok.iter().cloned() {
                q = <MySql as super::Driver>::bind_one(q, p).unwrap();
            }
            assert!(
                <MySql as super::Driver>::bind_one(sqlx::query::<MySql>("select 1"), bad())
                    .is_err()
            );
        }
        #[cfg(feature = "sqlite")]
        {
            let mut q = sqlx::query::<Sqlite>("select 1");
            for p in ok.iter().cloned() {
                q = <Sqlite as super::Driver>::bind_one(q, p).unwrap();
            }
            assert!(
                <Sqlite as super::Driver>::bind_one(sqlx::query::<Sqlite>("select 1"), bad())
                    .is_err()
            );
        }
        #[cfg(feature = "pgsql")]
        {
            let mut q = sqlx::query::<Postgres>("select 1");
            for p in ok.iter().cloned() {
                q = <Postgres as super::Driver>::bind_one(q, p).unwrap();
            }
            assert!(
                <Postgres as super::Driver>::bind_one(sqlx::query::<Postgres>("select 1"), bad())
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn db_not_bound_test() {
        let lua = lua_with::<DbModule>();
        let e = lua
            .load("require('db').query('select 1')")
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("db not bound"), "{e}");
        let e = lua
            .load("require('db').use({})")
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("db.use expects a database module"), "{e}");
    }

    // 离线可跑: 未连接也可绑定, 门面 connect/close/query/execute/insert/transaction 与后端同名同参 (内存库)
    #[cfg(feature = "sqlite")]
    #[tokio::test]
    async fn db_facade_lifecycle_test() {
        let lua = lua_with::<DbModule>();
        SqliteModule::registry(lua).unwrap();
        // 未绑定: connect/close 报 not bound
        let e = lua
            .load("require('db').connect('sqlite::memory:')")
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("db not bound"), "{e}");
        let e = lua
            .load("require('db').close()")
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("db not bound"), "{e}");
        // 未 connect 时绑定成功; 之后 query 报 sqlite not connected, 不回退
        lua.load("require('db').use(require('sqlite'))")
            .exec_async()
            .await
            .unwrap();
        let e = lua
            .load("require('db').query('select 1')")
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains("sqlite not connected"), "{e}");
        // 门面全流程: connect → 建表/插入/事务/查询 → close → 报错不回退
        lua.load(
            r#"
        local db = require('db')
        db.connect('sqlite::memory:')
        db.execute('create table t (id integer primary key, name text)')
        assert(db.insert('insert into t (name) values(?)', 'tom') == 1)
        assert(db.transaction(function(c) return c:execute('update t set name = ? where id = ?', 'cat', 1) == 1 end) == true)
        assert(db.query('select name from t')[1].name == 'cat')
        db.close()
        local ok, err = pcall(db.query, 'select 1')
        assert(not ok and tostring(err):find('sqlite not connected', 1, true), err)
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }
}
