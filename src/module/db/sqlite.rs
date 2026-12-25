use std::sync::Arc;

use mlua::prelude::*;
use sqlx::sqlite::{SqliteQueryResult, SqliteRow};
use sqlx::{Column, Row, Sqlite, TypeInfo, ValueRef};
use tokio::sync::RwLock;

use super::set_opt;
use crate::module::LuaModule;
use crate::module::db::db::{self, DbState, Driver};

pub struct SqliteModule;

impl Driver for Sqlite {
    const NAME: &'static str = "sqlite";

    async fn fetch_all(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<Vec<SqliteRow>> {
        let mut q = sqlx::query::<Sqlite>(sql);
        for p in params {
            q = Self::bind_one(q, p)?;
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
            q = Self::bind_one(q, p)?;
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
            let ti = raw.type_info(); // type_info() 返回临时值, name() 借用它, 必须先绑定 (E0716)
            let ty = ti.name();
            let cn = c.name();
            match ty {
                "INTEGER" => set_opt!(row, res, cn, i, i64),
                "REAL" => set_opt!(row, res, cn, i, f64),
                "TEXT" => set_opt!(row, res, cn, i, String),
                "BLOB" => set_opt!(row, res, cn, i, Vec<u8>),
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

#[cfg(test)]
mod test {
    use crate::module::testing;

    use super::*;

    /// 内存库离线跑通 row_to_table 类型解码: 整数/浮点/文本/字节/NULL/表达式列与空结果
    #[tokio::test]
    async fn row_types_test() {
        let lua = testing::lua_with::<SqliteModule>();
        lua.load(
            r#"
        local sqlite = require('sqlite')
        sqlite.connect('sqlite::memory:')
        local r = sqlite.query(
            "select 1 as i, 1.5 as f, 'x' as s, x'00ff' as b, null as n, 'a' || 'b' as e")[1]
        assert(math.type(r.i) == 'integer' and r.i == 1)
        assert(r.f == 1.5)
        assert(r.s == 'x')
        -- mlua 把 Vec<u8> 转成序列表 (非二进制字符串)
        assert(#r.b == 2 and r.b[1] == 0 and r.b[2] == 255)
        assert(r.n == nil)
        assert(r.e == 'ab')
        assert(sqlite.query('select 1 where 0') == nil)
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }
}
