use std::sync::Arc;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use mlua::prelude::*;
use sqlx::mysql::{MySqlQueryResult, MySqlRow};
use sqlx::query::Query;
use sqlx::{Column, MySql, Row, TypeInfo};
use tokio::sync::RwLock;

use crate::module::LuaModule;
use crate::module::db::db::{self, DbState, Driver};

pub struct MysqlModule;

/// 单个 Lua 值绑定到查询; sqlx 的 Encode/Type 按驱动实现, 无法跨驱动泛型
pub(crate) fn bind_one<'q>(
    q: Query<'q, MySql, <MySql as sqlx::Database>::Arguments<'q>>,
    v: LuaValue,
) -> anyhow::Result<Query<'q, MySql, <MySql as sqlx::Database>::Arguments<'q>>> {
    match v {
        LuaValue::Nil => Ok(q.bind(Option::<String>::None)),
        LuaValue::Boolean(b) => Ok(q.bind(b)),
        LuaValue::Integer(i) => Ok(q.bind(i)),
        LuaValue::Number(n) => Ok(q.bind(n)),
        LuaValue::String(s) => Ok(q.bind(s.to_str()?.to_string())),
        _ => Err(anyhow::anyhow!(
            "unsupported parameter type for mysql binding"
        )),
    }
}

impl Driver for MySql {
    const NAME: &'static str = "mysql";

    async fn fetch_all(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<Vec<MySqlRow>> {
        let mut q = sqlx::query::<MySql>(sql);
        for p in params {
            q = bind_one(q, p)?;
        }
        Ok(q.fetch_all(&mut *conn).await?)
    }

    async fn execute(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<MySqlQueryResult> {
        let mut q = sqlx::query::<MySql>(sql);
        for p in params {
            q = bind_one(q, p)?;
        }
        Ok(q.execute(&mut *conn).await?)
    }

    fn rows_affected(r: &MySqlQueryResult) -> u64 {
        r.rows_affected()
    }

    fn insert_id(r: &MySqlQueryResult) -> anyhow::Result<Option<i64>> {
        i64::try_from(r.last_insert_id())
            .map(Some)
            .map_err(|_| anyhow::anyhow!("last insert id out of range"))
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
}

impl LuaModule for MysqlModule {
    const NAME: &'static str = <MySql as Driver>::NAME;

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let state: DbState<MySql> = Arc::new(RwLock::new(None));
        lua.set_app_data(state.clone());
        let api = db::register_backend::<MySql>(lua, state)?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}
