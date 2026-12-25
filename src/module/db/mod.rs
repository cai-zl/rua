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

// —— row_to_table 的同形臂宏 (三个驱动共用; 调用形态见各驱动的 row_to_table) ——

/// 直设臂: 按索引取 Option<T> (None 即 nil) 后按列名 set;
/// mysql/pgsql 索引传列名 (重名列按名索引取第一列, 保持现有行为), sqlite 传列序号
macro_rules! set_opt {
    ($row:expr, $res:expr, $cn:expr, $t:ty) => {
        set_opt!($row, $res, $cn, $cn, $t)
    };
    ($row:expr, $res:expr, $cn:expr, $idx:expr, $t:ty) => {{
        let v: Option<$t> = $row.try_get($idx)?;
        $res.set($cn, v)?;
    }};
}
pub(crate) use set_opt;

/// 转换臂: Option<T> 有值时按闭包转 Lua 值再 set, None 不设键 (与现有格式化/DECIMAL/UUID 臂一致)
#[cfg(any(feature = "mysql", feature = "pgsql"))]
macro_rules! set_map {
    ($row:expr, $res:expr, $cn:expr, $t:ty, $f:expr) => {
        set_map!($row, $res, $cn, $cn, $t, $f)
    };
    ($row:expr, $res:expr, $cn:expr, $idx:expr, $t:ty, $f:expr) => {{
        // expr 捕获的闭包体独立推断, 参数类型须由 fn 指针签名钉死 (E0282); 各臂都返回 String
        let f: fn($t) -> String = $f;
        if let Some(v) = $row.try_get::<Option<$t>, _>($idx)? {
            $res.set($cn, f(v))?;
        }
    }};
}
#[cfg(any(feature = "mysql", feature = "pgsql"))]
pub(crate) use set_map;

/// 未知列类型兜底: 先试 String 再试 Vec<u8>, 都失败则省略该列, 不让整条查询失败 (mysql/pgsql 共用)
#[cfg(any(feature = "mysql", feature = "pgsql"))]
macro_rules! set_fallback {
    ($row:expr, $res:expr, $lua:expr, $cn:expr, $idx:expr) => {{
        let value = match $row.try_get::<Option<String>, _>($idx).ok().flatten() {
            Some(s) => Some(LuaValue::String($lua.create_string(&s)?)),
            None => match $row.try_get::<Option<Vec<u8>>, _>($idx).ok().flatten() {
                Some(b) => Some(LuaValue::String($lua.create_string(&b)?)),
                None => None,
            },
        };
        if let Some(v) = value {
            $res.set($cn, v)?;
        }
    }};
}
#[cfg(any(feature = "mysql", feature = "pgsql"))]
pub(crate) use set_fallback;
