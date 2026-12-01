use std::sync::Arc;

use mlua::prelude::*;
use sqlx::query::Query;
use sqlx::sqlite::{SqliteQueryResult, SqliteRow};
use sqlx::{Column, Row, Sqlite, TypeInfo, ValueRef};
use tokio::sync::RwLock;

use crate::module::LuaModule;
use crate::module::db::db::{self, DbState, Driver};

pub struct SqliteModule;

/// 单个 Lua 值绑定到查询; sqlx 的 Encode/Type 按驱动实现, 无法跨驱动泛型
pub(crate) fn bind_one<'q>(
    q: Query<'q, Sqlite, <Sqlite as sqlx::Database>::Arguments<'q>>,
    v: LuaValue,
) -> anyhow::Result<Query<'q, Sqlite, <Sqlite as sqlx::Database>::Arguments<'q>>> {
    match v {
        LuaValue::Nil => Ok(q.bind(Option::<String>::None)),
        LuaValue::Boolean(b) => Ok(q.bind(b)),
        LuaValue::Integer(i) => Ok(q.bind(i)),
        LuaValue::Number(n) => Ok(q.bind(n)),
        LuaValue::String(s) => Ok(q.bind(s.to_str()?.to_string())),
        _ => Err(anyhow::anyhow!(
            "unsupported parameter type for sqlite binding"
        )),
    }
}

impl Driver for Sqlite {
    const NAME: &'static str = "sqlite";

    async fn fetch_all(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<Vec<SqliteRow>> {
        let mut q = sqlx::query::<Sqlite>(sql);
        for p in params {
            q = bind_one(q, p)?;
        }
        Ok(q.fetch_all(&mut *conn).await?)
    }

    async fn execute(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<SqliteQueryResult> {
        let mut q = sqlx::query::<Sqlite>(sql);
        for p in params {
            q = bind_one(q, p)?;
        }
        Ok(q.execute(&mut *conn).await?)
    }

    fn rows_affected(r: &SqliteQueryResult) -> u64 {
        r.rows_affected()
    }

    fn insert_id(r: &SqliteQueryResult) -> anyhow::Result<Option<i64>> {
        Ok(Some(r.last_insert_rowid()))
    }

    /// 按值的实际存储类型解码 (表达式列/弱类型列也正确); 值为 NULL 时读出 nil
    fn row_to_table(lua: &Lua, row: &SqliteRow) -> anyhow::Result<LuaTable> {
        let res = lua.create_table()?;
        for (i, c) in row.columns().iter().enumerate() {
            // try_get_raw 按"值"的实际存储类型返回; NULL 值回落到列声明类型, 读出 None 即 nil
            let raw = row.try_get_raw(i)?;
            let ti = raw.type_info();
            let ty = ti.name();
            let cn = c.name();
            match ty {
                "INTEGER" => {
                    let v = row.try_get::<Option<i64>, _>(i)?;
                    res.set(cn, v)?;
                }
                "REAL" => {
                    let v = row.try_get::<Option<f64>, _>(i)?;
                    res.set(cn, v)?;
                }
                "TEXT" => {
                    let v = row.try_get::<Option<String>, _>(i)?;
                    res.set(cn, v)?;
                }
                "BLOB" => {
                    let v = row.try_get::<Option<Vec<u8>>, _>(i)?;
                    res.set(cn, v)?;
                }
                _ => {}
            }
        }
        Ok(res)
    }
}

impl LuaModule for SqliteModule {
    const NAME: &'static str = <Sqlite as Driver>::NAME;

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let state: DbState<Sqlite> = Arc::new(RwLock::new(None));
        lua.set_app_data(state.clone());
        let api = db::register_backend::<Sqlite>(lua, state)?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}
