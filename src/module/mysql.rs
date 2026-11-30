use std::sync::Arc;

use anyhow::Context;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use mlua::prelude::*;
use sqlx::Arguments;
use sqlx::mysql::MySqlArguments;
use sqlx::{Column, MySql, MySqlPool, Pool, Row, TypeInfo, mysql::MySqlRow, pool::PoolConnection};
use tokio::sync::RwLock;

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

pub struct InnerMysqlPool {
    inner: Option<Pool<MySql>>,
}

pub struct MySqlModule {
    lua: &'static Lua,
    pool: Arc<RwLock<InnerMysqlPool>>,
}

impl MySqlModule {
    pub fn new(lua: &'static Lua) -> Self {
        Self {
            lua,
            pool: Arc::new(RwLock::new(InnerMysqlPool { inner: None })),
        }
    }

    async fn connect(&self, state: &Arc<RuntimeState>, url: String) -> anyhow::Result<()> {
        let pool = MySqlPool::connect(&url)
            .await
            .context("mysql connect failed")?;
        let close_pool = pool.clone();
        state.on_shutdown(Box::new(move || {
            let pool = close_pool.clone();
            Box::pin(async move {
                pool.close().await;
            })
        }));
        let old = self.pool.write().await.inner.replace(pool);
        if let Some(old) = old {
            old.close().await;
        }
        Ok(())
    }

    /// Closes the connection pool.
    async fn close(&self) -> anyhow::Result<()> {
        let Some(pool) = self.pool.write().await.inner.take() else {
            return Err(anyhow::anyhow!("database not connected."));
        };
        pool.close().await;
        Ok(())
    }

    async fn query(
        &self,
        sql: String,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<Option<LuaTable>> {
        let args = Self::bind_params(params)?;
        let pool = self
            .pool
            .read()
            .await
            .inner
            .clone()
            .ok_or_else(|| anyhow::anyhow!("database not connected."))?;
        let rows = sqlx::query_with(&sql, args)
            .fetch_all(&pool)
            .await
            .context("mysql query failed")?;
        if rows.is_empty() {
            return Ok(None);
        }
        let result = self.lua.create_table()?;
        for (i, row) in rows.iter().enumerate() {
            result.set(i + 1, row_to_table(self.lua, row)?)?;
        }
        Ok(Some(result))
    }

    async fn execute(&self, sql: String, params: LuaVariadic<LuaValue>) -> anyhow::Result<u64> {
        let args = Self::bind_params(params)?;
        let pool = self
            .pool
            .read()
            .await
            .inner
            .clone()
            .ok_or_else(|| anyhow::anyhow!("database not connected."))?;
        let r = sqlx::query_with(&sql, args)
            .execute(&pool)
            .await
            .context("mysql execute failed")?;
        Ok(r.rows_affected())
    }

    /// 与 execute 相同的参数绑定, 返回 last_insert_id
    async fn insert(&self, sql: String, params: LuaVariadic<LuaValue>) -> anyhow::Result<i64> {
        let args = Self::bind_params(params)?;
        let pool = self
            .pool
            .read()
            .await
            .inner
            .clone()
            .ok_or_else(|| anyhow::anyhow!("database not connected."))?;
        let r = sqlx::query_with(&sql, args)
            .execute(&pool)
            .await
            .context("mysql execute failed")?;
        i64::try_from(r.last_insert_id())
            .map_err(|_| anyhow::anyhow!("last insert id out of range"))
    }

    /// 事务: 回调收到独占连接句柄 conn (conn:query/conn:execute);
    /// 回调返回 false 回滚并返回 false, 其余返回值提交并原样返回; 回调报错自动回滚
    async fn transaction(&self, callback: LuaFunction) -> LuaResult<LuaValue> {
        let pool = self
            .pool
            .read()
            .await
            .inner
            .clone()
            .ok_or_else(|| anyhow::anyhow!("database not connected."))?;
        let conn = pool
            .acquire()
            .await
            .context("mysql acquire connection failed")?;
        let lua = self.lua;
        let tx = lua.create_userdata(MysqlTxConnUserData { conn })?;
        {
            let mut guard = tx.borrow_mut::<MysqlTxConnUserData>()?;
            sqlx::query("START TRANSACTION")
                .execute(&mut *guard.conn)
                .await
                .context("mysql begin transaction failed")?;
        }
        let result = callback.call_async::<LuaValue>(tx.clone()).await;
        match result {
            Ok(v) => {
                let commit = !matches!(&v, LuaValue::Boolean(false));
                let mut guard = tx.borrow_mut::<MysqlTxConnUserData>()?;
                if commit {
                    sqlx::query("COMMIT")
                        .execute(&mut *guard.conn)
                        .await
                        .context("mysql commit failed")?;
                    Ok(v)
                } else {
                    sqlx::query("ROLLBACK")
                        .execute(&mut *guard.conn)
                        .await
                        .context("mysql rollback failed")?;
                    Ok(LuaValue::Boolean(false))
                }
            }
            Err(e) => {
                let mut guard = tx.borrow_mut::<MysqlTxConnUserData>()?;
                let _ = sqlx::query("ROLLBACK").execute(&mut *guard.conn).await;
                Err(e)
            }
        }
    }

    fn bind_params(params: LuaVariadic<LuaValue>) -> anyhow::Result<MySqlArguments> {
        let mut args = MySqlArguments::default();
        fn bind_err<E: std::fmt::Display>(e: E) -> anyhow::Error {
            anyhow::anyhow!("mysql bind parameter error: {e}")
        }

        for p in params {
            match p {
                LuaValue::Nil => {
                    args.add(Option::<String>::None).map_err(bind_err)?;
                }
                LuaValue::Boolean(b) => {
                    args.add(b).map_err(bind_err)?;
                }
                LuaValue::Integer(i) => {
                    args.add(i).map_err(bind_err)?;
                }
                LuaValue::Number(n) => {
                    args.add(n).map_err(bind_err)?;
                }
                LuaValue::String(s) => {
                    args.add(s.to_str()?.to_string()).map_err(bind_err)?;
                }
                _ => {
                    return Err(anyhow::anyhow!(
                        "unsupported parameter type for mysql binding"
                    ));
                }
            }
        }
        Ok(args)
    }
}

/// 单行 MySQL 结果转 Lua 表; 未知列类型尽力降级为字符串/字节, 仍失败则省略该列, 不让整条查询失败
fn row_to_table(lua: &Lua, row: &MySqlRow) -> anyhow::Result<LuaTable> {
    let res = lua.create_table()?;
    for c in row.columns().iter() {
        let cn = c.name();
        let t = c.type_info();
        match t.name() {
            "BOOLEAN" => {
                let v = row.try_get::<Option<bool>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "TINYINT UNSIGNED" | "BIT" => {
                let v = row.try_get::<Option<u8>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "SMALLINT UNSIGNED" | "YEAR" => {
                let v = row.try_get::<Option<u16>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "INT UNSIGNED" | "MEDIUMINT UNSIGNED" => {
                let v = row.try_get::<Option<u32>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "BIGINT UNSIGNED" => {
                let v = row.try_get::<Option<u64>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "TINYINT" => {
                let v = row.try_get::<Option<i8>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "SMALLINT" => {
                let v = row.try_get::<Option<i16>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "INT" | "MEDIUMINT" => {
                let v = row.try_get::<Option<i32>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "BIGINT" => {
                let v = row.try_get::<Option<i64>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "FLOAT" => {
                let v = row.try_get::<Option<f32>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "DOUBLE" => {
                let v = row.try_get::<Option<f64>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "TIMESTAMP" => {
                let v = row.try_get::<Option<DateTime<Utc>>, &str>(cn)?;
                if let Some(v) = v {
                    let v = v.naive_utc().format("%Y-%m-%d %H:%M:%S");
                    res.set(cn, v.to_string())?;
                }
            }
            "DATE" => {
                let v = row.try_get::<Option<NaiveDate>, &str>(cn)?;
                if let Some(v) = v {
                    let v = v.format("%Y-%m-%d");
                    res.set(cn, v.to_string())?;
                }
            }
            "TIME" => {
                let v = row.try_get::<Option<NaiveTime>, &str>(cn)?;
                if let Some(v) = v {
                    let v = v.format("%H:%M:%S");
                    res.set(cn, v.to_string())?;
                }
            }
            "DATETIME" => {
                let v = row.try_get::<Option<NaiveDateTime>, &str>(cn)?;
                if let Some(v) = v {
                    let v = v.format("%Y-%m-%d %H:%M:%S");
                    res.set(cn, v.to_string())?;
                }
            }
            "JSON" | "VARCHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" | "CHAR"
            | "ENUM" | "SET" => {
                let v = row.try_get::<Option<String>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "DECIMAL" => {
                // DECIMAL 为精确小数, 按字符串返回避免 f64 精度丢失 (金额场景)
                let v = row.try_get::<Option<rust_decimal::Decimal>, &str>(cn)?;
                if let Some(v) = v {
                    res.set(cn, v.to_string())?;
                }
            }
            "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
            | "GEOMETRY" => {
                let v = row.try_get::<Option<Vec<u8>>, &str>(cn)?;
                res.set(cn, v)?;
            }
            "NULL" => {}
            _ => {
                let value = match row.try_get::<Option<String>, &str>(cn).ok().flatten() {
                    Some(s) => Some(LuaValue::String(lua.create_string(&s)?)),
                    None => match row.try_get::<Option<Vec<u8>>, &str>(cn).ok().flatten() {
                        Some(b) => Some(LuaValue::String(lua.create_string(&b)?)),
                        None => None,
                    },
                };
                if let Some(v) = value {
                    res.set(cn, v)?;
                }
            }
        }
    }
    Ok(res)
}

/// 事务回调收到的独占连接句柄
pub struct MysqlTxConnUserData {
    conn: PoolConnection<MySql>,
}

impl LuaUserData for MysqlTxConnUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method_mut(
            "query",
            |_lua, mut this, (sql, params): (String, LuaVariadic<LuaValue>)| async move {
                let args = MySqlModule::bind_params(params)?;
                let rows = sqlx::query_with(&sql, args)
                    .fetch_all(&mut *this.conn)
                    .await
                    .context("mysql query failed")?;
                if rows.is_empty() {
                    return Ok(None);
                }
                let result = _lua.create_table()?;
                for (i, row) in rows.iter().enumerate() {
                    result.set(i + 1, row_to_table(&_lua, row)?)?;
                }
                Ok(Some(result))
            },
        );
        methods.add_async_method_mut(
            "execute",
            |_lua, mut this, (sql, params): (String, LuaVariadic<LuaValue>)| async move {
                let args = MySqlModule::bind_params(params)?;
                let r = sqlx::query_with(&sql, args)
                    .execute(&mut *this.conn)
                    .await
                    .context("mysql execute failed")?;
                Ok(r.rows_affected())
            },
        );
        // 与 execute 相同的参数绑定, 返回 last_insert_id
        methods.add_async_method_mut(
            "insert",
            |_lua, mut this, (sql, params): (String, LuaVariadic<LuaValue>)| async move {
                let args = MySqlModule::bind_params(params)?;
                let r = sqlx::query_with(&sql, args)
                    .execute(&mut *this.conn)
                    .await
                    .context("mysql execute failed")?;
                i64::try_from(r.last_insert_id()).map_err(|_| {
                    mlua::Error::RuntimeError("last insert id out of range".to_string())
                })
            },
        );
    }
}

impl LuaModule for MySqlModule {
    const NAME: &'static str = "mysql";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<MysqlTxConnUserData>(|_| {})?;
        let module = Arc::new(MySqlModule::new(lua));
        let api = lua.create_table()?;
        let m = module.clone();
        api.set(
            "connect",
            lua.create_async_function(move |_lua, url: String| {
                let m = m.clone();
                async move {
                    let state = RuntimeState::get(&_lua);
                    m.connect(&state, url).await?;
                    Ok(())
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "close",
            lua.create_async_function(move |_lua, _: ()| {
                let m = m.clone();
                async move {
                    m.close().await?;
                    Ok(())
                }
            })?,
        )?;
        let m = module.clone();
        api.set(
            "query",
            lua.create_async_function(
                move |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    let m = m.clone();
                    async move { Ok(m.query(sql, params).await?) }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "execute",
            lua.create_async_function(
                move |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    let m = m.clone();
                    async move { Ok(m.execute(sql, params).await?) }
                },
            )?,
        )?;
        let m = module.clone();
        api.set(
            "insert",
            lua.create_async_function(
                move |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    let m = m.clone();
                    async move { Ok(m.insert(sql, params).await?) }
                },
            )?,
        )?;
        let m = module;
        api.set(
            "transaction",
            lua.create_async_function(move |_lua, callback: LuaFunction| {
                let m = m.clone();
                async move { m.transaction(callback).await }
            })?,
        )?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use mlua::prelude::*;

    use super::MySqlModule;

    #[test]
    fn bind_params_test() {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        let ok: LuaVariadic<LuaValue> = vec![
            LuaValue::Nil,
            LuaValue::Boolean(true),
            LuaValue::Integer(1),
            LuaValue::Number(1.5),
            LuaValue::String(lua.create_string("s").unwrap()),
        ]
        .into();
        assert!(MySqlModule::bind_params(ok).is_ok());
        let bad: LuaVariadic<LuaValue> = vec![LuaValue::Table(lua.create_table().unwrap())].into();
        assert!(MySqlModule::bind_params(bad).is_err());
    }
}
