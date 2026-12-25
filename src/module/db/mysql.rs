use std::sync::Arc;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use mlua::prelude::*;
use sqlx::mysql::{MySqlQueryResult, MySqlRow};
use sqlx::{Column, MySql, Row, TypeInfo};
use tokio::sync::RwLock;

use super::{set_fallback, set_map, set_opt};
use crate::module::LuaModule;
use crate::module::db::db::{self, DbState, Driver};

pub struct MysqlModule;

impl Driver for MySql {
    const NAME: &'static str = "mysql";

    async fn fetch_all(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<Vec<MySqlRow>> {
        let mut q = sqlx::query::<MySql>(sql);
        for p in params {
            q = Self::bind_one(q, p)?;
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
            q = Self::bind_one(q, p)?;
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
            match c.type_info().name() {
                "BOOLEAN" => set_opt!(row, res, cn, bool),
                "TINYINT UNSIGNED" | "BIT" => set_opt!(row, res, cn, u8),
                "SMALLINT UNSIGNED" | "YEAR" => set_opt!(row, res, cn, u16),
                "INT UNSIGNED" | "MEDIUMINT UNSIGNED" => set_opt!(row, res, cn, u32),
                "BIGINT UNSIGNED" => set_opt!(row, res, cn, u64),
                "TINYINT" => set_opt!(row, res, cn, i8),
                "SMALLINT" => set_opt!(row, res, cn, i16),
                "INT" | "MEDIUMINT" => set_opt!(row, res, cn, i32),
                "BIGINT" => set_opt!(row, res, cn, i64),
                "FLOAT" => set_opt!(row, res, cn, f32),
                "DOUBLE" => set_opt!(row, res, cn, f64),
                "TIMESTAMP" => set_map!(row, res, cn, DateTime<Utc>, |v| {
                    v.naive_utc().format("%Y-%m-%d %H:%M:%S").to_string()
                }),
                "DATE" => {
                    set_map!(row, res, cn, NaiveDate, |v| v
                        .format("%Y-%m-%d")
                        .to_string())
                }
                "TIME" => {
                    set_map!(row, res, cn, NaiveTime, |v| v
                        .format("%H:%M:%S")
                        .to_string())
                }
                "DATETIME" => set_map!(row, res, cn, NaiveDateTime, |v| {
                    v.format("%Y-%m-%d %H:%M:%S").to_string()
                }),
                "JSON" | "VARCHAR" | "TINYTEXT" | "TEXT" | "MEDIUMTEXT" | "LONGTEXT" | "CHAR"
                | "ENUM" | "SET" => set_opt!(row, res, cn, String),
                "DECIMAL" => {
                    // DECIMAL 为精确小数, 按字符串返回避免 f64 精度丢失 (金额场景)
                    set_map!(row, res, cn, rust_decimal::Decimal, |v| v.to_string())
                }
                "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
                | "GEOMETRY" => set_opt!(row, res, cn, Vec<u8>),
                "NULL" => {}
                _ => set_fallback!(row, res, lua, cn, cn),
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
