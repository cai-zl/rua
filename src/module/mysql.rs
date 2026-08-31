use anyhow::Context;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use mlua::prelude::*;
use sqlx::Arguments;
use sqlx::mysql::MySqlArguments;
use sqlx::{Column, MySql, MySqlPool, Pool, Row, TypeInfo, mysql::MySqlRow};
use tokio::sync::RwLock;

use crate::module::LuaModule;

pub struct InnerMysqlPool {
    inner: Option<Pool<MySql>>,
}

pub struct MySqlModule {
    lua: &'static Lua,
    pool: RwLock<InnerMysqlPool>,
}

impl MySqlModule {
    pub fn new(lua: &'static Lua) -> Self {
        Self {
            lua,
            pool: RwLock::new(InnerMysqlPool { inner: None }),
        }
    }

    fn row_to_table(&self, row: &MySqlRow) -> anyhow::Result<LuaTable> {
        let res = self.lua.create_table()?;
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
                    let v = row.try_get::<Option<f64>, &str>(cn)?;
                    res.set(cn, v)?;
                }
                "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
                | "GEOMETRY" => {
                    let v = row.try_get::<Option<Vec<u8>>, &str>(cn)?;
                    res.set(cn, v)?;
                }
                "NULL" => {}
                other => {
                    return Err(anyhow::anyhow!("unsupported column type: {}", other));
                }
            }
        }
        Ok(res)
    }

    async fn connect(&self, url: String) -> anyhow::Result<()> {
        let pool = MySqlPool::connect(&url)
            .await
            .context("mysql connect failed")?;
        self.pool.write().await.inner = Some(pool);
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
            result.set(i + 1, self.row_to_table(row)?)?;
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

impl MySqlModule {
    fn register(&'static self, lua: &Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set(
            "connect",
            lua.create_async_function(async |_lua, url: String| {
                self.connect(url).await?;
                Ok(())
            })?,
        )?;
        module.set(
            "close",
            lua.create_async_function(async |_lua, _: ()| {
                self.close().await?;
                Ok(())
            })?,
        )?;
        module.set(
            "query",
            lua.create_async_function(
                async |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    Ok(self.query(sql, params).await?)
                },
            )?,
        )?;
        module.set(
            "execute",
            lua.create_async_function(
                async |_lua, (sql, params): (String, LuaVariadic<LuaValue>)| {
                    Ok(self.execute(sql, params).await?)
                },
            )?,
        )?;
        lua.register_module("mysql", module)?;
        Ok(())
    }
}

impl LuaModule for MySqlModule {
    const NAME: &'static str = "mysql";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module: &'static MySqlModule = Box::leak(Box::new(MySqlModule::new(lua)));
        module.register(lua)
    }
}
