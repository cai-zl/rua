use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use mlua::prelude::*;
use sqlx::{Column, MySql, MySqlPool, Pool, Row, TypeInfo, mysql::MySqlRow};
use tokio::sync::RwLock;

use crate::module::StaticStatefulModule;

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
                        let v = v.timestamp();
                        res.set(cn, v)?;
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
                "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB" => {
                    let v = row.try_get::<Option<Vec<u8>>, &str>(cn)?;
                    res.set(cn, v)?;
                }
                "DECIMAL" | "GEOMETRY" | "NULL" => {}
                _ => {}
            }
        }
        Ok(res)
    }

    async fn connect(&self, url: String) -> anyhow::Result<()> {
        let pool = MySqlPool::connect(&url).await?;
        self.pool.write().await.inner = Some(pool);
        Ok(())
    }

    async fn query(&self, sql: String) -> anyhow::Result<Option<LuaTable>> {
        if let Some(pool) = &self.pool.write().await.inner {
            let rows = sqlx::query(&sql).fetch_all(pool).await?;
            if rows.is_empty() {
                return Ok(None);
            }
            let result = self.lua.create_table()?;
            let mut vec = vec![];
            for row in rows.iter() {
                if let Ok(v) = self.row_to_table(row) {
                    vec.push(v);
                }
            }
            for i in 0..vec.len() {
                result.set(i + 1, vec.get(i).unwrap()).unwrap();
            }
            return Ok(Some(result));
        }
        Err(anyhow::anyhow!("database not connected."))
    }

    async fn execute(&self, sql: String) -> anyhow::Result<u64> {
        if let Some(pool) = &self.pool.write().await.inner {
            let r = sqlx::query(&sql).execute(pool).await?;
            return Ok(r.rows_affected());
        }
        Err(anyhow::anyhow!("database not connected."))
    }
}

impl StaticStatefulModule for MySqlModule {
    fn registry(&'static self, lua: &Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set(
            "connect",
            lua.create_async_function(async |_lua, url: String| {
                self.connect(url).await?;
                Ok(())
            })?,
        )?;
        module.set(
            "query",
            lua.create_async_function(async |_lua, sql: String| Ok(self.query(sql).await?))?,
        )?;
        module.set(
            "execute",
            lua.create_async_function(async |_lua, sql: String| Ok(self.execute(sql).await?))?,
        )?;
        lua.register_module("mysql", module)?;
        Ok(())
    }
}

