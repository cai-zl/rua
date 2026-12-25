use std::sync::Arc;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use mlua::prelude::*;
use sqlx::postgres::{PgQueryResult, PgRow};
use sqlx::query::Query;
use sqlx::{Column, Postgres, Row, TypeInfo};
use tokio::sync::RwLock;

use super::{set_fallback, set_map, set_opt};
use crate::module::LuaModule;
use crate::module::db::db::{self, DbState, Driver};

pub struct PgsqlModule;

impl Driver for Postgres {
    const NAME: &'static str = "pgsql";

    /// 单个 Lua 值绑定到查询; sqlx 的 Encode/Type 按驱动实现
    /// 整数在 i32 范围内绑成 INT4 (INT4 参数可隐式提升到 INT8, 反之不行)
    fn bind_one<'q>(
        q: Query<'q, Postgres, <Postgres as sqlx::Database>::Arguments<'q>>,
        v: LuaValue,
    ) -> anyhow::Result<Query<'q, Postgres, <Postgres as sqlx::Database>::Arguments<'q>>>
    where
        Option<String>: sqlx::Encode<'q, Postgres> + sqlx::Type<Postgres>,
        bool: sqlx::Encode<'q, Postgres> + sqlx::Type<Postgres>,
        f64: sqlx::Encode<'q, Postgres> + sqlx::Type<Postgres>,
        i64: sqlx::Encode<'q, Postgres> + sqlx::Type<Postgres>,
        String: sqlx::Encode<'q, Postgres> + sqlx::Type<Postgres>,
    {
        match v {
            LuaValue::Nil => Ok(q.bind(Option::<String>::None)),
            LuaValue::Boolean(b) => Ok(q.bind(b)),
            LuaValue::Integer(i) => Ok(match i32::try_from(i) {
                Ok(i) => q.bind(i),
                Err(_) => q.bind(i),
            }),
            LuaValue::Number(n) => Ok(q.bind(n)),
            LuaValue::String(s) => Ok(q.bind(s.to_str()?.to_string())),
            _ => Err(anyhow::anyhow!(
                "unsupported parameter type for pgsql binding"
            )),
        }
    }

    async fn fetch_all(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<Vec<PgRow>> {
        let mut q = sqlx::query::<Postgres>(sql);
        for p in params {
            q = Self::bind_one(q, p)?;
        }
        Ok(q.fetch_all(&mut *conn).await?)
    }

    async fn execute(
        conn: &mut Self::Connection,
        sql: &str,
        params: LuaVariadic<LuaValue>,
    ) -> anyhow::Result<PgQueryResult> {
        let mut q = sqlx::query::<Postgres>(sql);
        for p in params {
            q = Self::bind_one(q, p)?;
        }
        Ok(q.execute(&mut *conn).await?)
    }

    /// pgsql:// 也接受, sqlx 只认 postgres:// / postgresql://
    fn connect_url(url: String) -> String {
        match url.strip_prefix("pgsql://") {
            Some(rest) => format!("postgres://{rest}"),
            None => url,
        }
    }

    /// 脚本统一写 ? 占位符, PG 原生只认 $n, 连接前转换
    fn prepare(sql: &str) -> String {
        translate_placeholders(sql)
    }

    fn rows_affected(r: &PgQueryResult) -> u64 {
        r.rows_affected()
    }

    /// PG 没有 last-insert-id, 要主键用 query("insert ... returning id")
    fn insert_id(_r: &PgQueryResult) -> anyhow::Result<Option<i64>> {
        Ok(None)
    }

    /// 单行 PG 结果转 Lua 表; 未知列类型尽力降级为字符串/字节, 仍失败则省略该列, 不让整条查询失败
    fn row_to_table(lua: &Lua, row: &PgRow) -> anyhow::Result<LuaTable> {
        let res = lua.create_table()?;
        for c in row.columns().iter() {
            let cn = c.name();
            match c.type_info().name() {
                "BOOL" => set_opt!(row, res, cn, bool),
                "INT2" => set_opt!(row, res, cn, i16),
                "INT4" => set_opt!(row, res, cn, i32),
                "INT8" => set_opt!(row, res, cn, i64),
                "FLOAT4" => set_opt!(row, res, cn, f32),
                "FLOAT8" => set_opt!(row, res, cn, f64),
                "NUMERIC" => {
                    // 精确小数按字符串返回避免 f64 精度丢失, 同 mysql DECIMAL
                    set_map!(row, res, cn, rust_decimal::Decimal, |v| v.to_string())
                }
                "JSON" | "JSONB" => {
                    // 手写: 解包 Json 后 lua.to_value 转 Lua 值, 闭包返回 LuaResult, set_map! 装不下
                    let v = row.try_get::<Option<sqlx::types::Json<serde_json::Value>>, _>(cn)?;
                    if let Some(sqlx::types::Json(v)) = v {
                        res.set(cn, lua.to_value(&v)?)?;
                    }
                }
                "UUID" => set_map!(row, res, cn, uuid::Uuid, |v| v.to_string()),
                "BYTEA" => set_opt!(row, res, cn, Vec<u8>),
                "TIMESTAMP" => set_map!(row, res, cn, NaiveDateTime, |v| {
                    v.format("%Y-%m-%d %H:%M:%S").to_string()
                }),
                "TIMESTAMPTZ" => set_map!(row, res, cn, DateTime<Utc>, |v| {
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
                "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" | "UNKNOWN" => {
                    set_opt!(row, res, cn, String)
                }
                _ => set_fallback!(row, res, lua, cn, cn),
            }
        }
        Ok(res)
    }
}

/// PG 只认 $n 占位符: 把 ? 按序转成 $1..$n, 跳过字符串字面量 / 引号标识符 / 注释
/// shortcut: 不识别 $tag$..$tag$ 美元引号串, 其中的 ? 会被误转; jsonb 的 ? 运算符同样会被转
/// (改写 jsonb_exists(col, 'k')), 需要时再加美元引号扫描
fn translate_placeholders(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut n = 0u64;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' => {
                // 字符串字面量; E'..' / e'..' 转义串里 \' 不结束字符串
                let is_escape = i > 0
                    && matches!(chars[i - 1], 'E' | 'e')
                    && (i < 2 || (chars[i - 2] != '_' && !chars[i - 2].is_ascii_alphanumeric()));
                out.push('\'');
                i += 1;
                while i < chars.len() {
                    let d = chars[i];
                    out.push(d);
                    i += 1;
                    if is_escape && d == '\\' && i < chars.len() {
                        out.push(chars[i]);
                        i += 1;
                    } else if d == '\'' {
                        if i < chars.len() && chars[i] == '\'' {
                            out.push('\'');
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
            '"' => {
                // 引号标识符, "" 为转义引号
                out.push('"');
                i += 1;
                while i < chars.len() {
                    let d = chars[i];
                    out.push(d);
                    i += 1;
                    if d == '"' {
                        if i < chars.len() && chars[i] == '"' {
                            out.push('"');
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
            '-' if chars.get(i + 1) == Some(&'-') => {
                // 行注释原样复制到行尾 (含换行)
                while i < chars.len() {
                    let d = chars[i];
                    out.push(d);
                    i += 1;
                    if d == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                // 块注释支持嵌套, depth 归零结束
                let mut depth = 0;
                while i < chars.len() {
                    if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                        depth += 1;
                        out.push('/');
                        out.push('*');
                        i += 2;
                    } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        out.push('*');
                        out.push('/');
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        out.push(chars[i]);
                        i += 1;
                    }
                }
            }
            '?' => {
                n += 1;
                out.push('$');
                out.push_str(&n.to_string());
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

impl LuaModule for PgsqlModule {
    const NAME: &'static str = <Postgres as Driver>::NAME;

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let state: DbState<Postgres> = Arc::new(RwLock::new(None));
        lua.set_app_data(state.clone());
        let api = db::register_backend::<Postgres>(lua, state)?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use sqlx::Postgres;

    use super::translate_placeholders;
    use crate::module::db::db::Driver;

    #[test]
    fn translate_placeholders_test() {
        assert_eq!(
            translate_placeholders("a = ? and b = ?"),
            "a = $1 and b = $2"
        );
        assert_eq!(
            translate_placeholders("select '?' , x from t where y = ?"),
            "select '?' , x from t where y = $1"
        );
        assert_eq!(
            translate_placeholders("select \"a?\" from t where b = ?"),
            "select \"a?\" from t where b = $1"
        );
        assert_eq!(
            translate_placeholders("select 1 -- ?\n from t where a = ?"),
            "select 1 -- ?\n from t where a = $1"
        );
        assert_eq!(
            translate_placeholders("select /* ? */ ?"),
            "select /* ? */ $1"
        );
        assert_eq!(
            translate_placeholders("select 'it''s ?' , ?"),
            "select 'it''s ?' , $1"
        );
        assert_eq!(
            translate_placeholders("select e'\\'?x' , ?"),
            "select e'\\'?x' , $1"
        );
        assert_eq!(translate_placeholders("select ?"), "select $1");
    }

    #[test]
    fn connect_url_test() {
        assert_eq!(
            Postgres::connect_url("pgsql://u:p@h/db".to_string()),
            "postgres://u:p@h/db"
        );
        assert_eq!(
            Postgres::connect_url("postgres://u@h/d".to_string()),
            "postgres://u@h/d"
        );
    }
}
