use chrono::{Local, TimeZone as _, Utc};
use mlua::prelude::*;

use crate::core::rt_err;
use crate::module::LuaModule;

pub struct TimeModule;

impl TimeModule {
    fn timestamp_ms(_: &Lua, _: ()) -> LuaResult<i64> {
        Ok(Utc::now().timestamp_millis())
    }

    fn now(lua: &Lua, _: ()) -> LuaResult<String> {
        Self::format(lua, (None, None))
    }

    /// 毫秒时间戳 -> 本地时间字符串; ms 缺省取当前时间, fmt 缺省 "%Y-%m-%d %H:%M:%S"
    fn format(_lua: &Lua, (ms, fmt): (Option<i64>, Option<String>)) -> LuaResult<String> {
        let ms = ms.unwrap_or_else(|| Utc::now().timestamp_millis());
        let Some(t) = Local.timestamp_millis_opt(ms).single() else {
            return Err(rt_err("timestamp out of range"));
        };
        let fmt = fmt.as_deref().unwrap_or(DEFAULT_FMT);
        check_fmt(fmt)?;
        Ok(t.format(fmt).to_string())
    }

    /// 按格式解析本地时间为毫秒时间戳; fmt 含 %z/%:z/%#z 时按带时区偏移的输入解析
    fn parse(_lua: &Lua, (s, fmt): (String, Option<String>)) -> LuaResult<i64> {
        let fmt = fmt.unwrap_or_else(|| DEFAULT_FMT.to_string());
        let parse_err = |e: chrono::format::ParseError| {
            LuaError::RuntimeError(format!("invalid time `{s}` for format `{fmt}`: {e}"))
        };
        if fmt.contains("%z") || fmt.contains("%:z") || fmt.contains("%#z") {
            let t = chrono::DateTime::parse_from_str(&s, &fmt).map_err(parse_err)?;
            Ok(t.timestamp_millis())
        } else {
            let t = chrono::NaiveDateTime::parse_from_str(&s, &fmt).map_err(parse_err)?;
            let Some(t) = t.and_local_timezone(Local).single() else {
                return Err(rt_err("ambiguous or nonexistent local time"));
            };
            Ok(t.timestamp_millis())
        }
    }
}

impl LuaModule for TimeModule {
    const NAME: &'static str = "time";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("now", lua.create_function(Self::now)?)?;
        module.set("timestamp_ms", lua.create_function(Self::timestamp_ms)?)?;
        module.set("format", lua.create_function(Self::format)?)?;
        module.set("parse", lua.create_function(Self::parse)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

/// 默认时间格式 (now/format/parse 共用; log 模块也引用)
pub(crate) const DEFAULT_FMT: &str = "%Y-%m-%d %H:%M:%S";

/// chrono 的 format 遇到非法格式串会 panic, 先校验 (time.format 与 log.set_time_format 共用)
pub(crate) fn check_fmt(fmt: &str) -> LuaResult<()> {
    if chrono::format::StrftimeItems::new(fmt).any(|it| matches!(it, chrono::format::Item::Error)) {
        return Err(LuaError::RuntimeError(format!(
            "invalid time format `{fmt}`"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod test {

    use crate::module::std::time::TimeModule;
    use crate::module::testing;

    #[test]
    fn now_and_timestamp() {
        let lua = testing::lua_with::<TimeModule>();
        lua.load(
            r#"
        local time = require('time')
        assert(time.timestamp_ms() > 0)
        assert(#time.now() == 19)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn time_vectors() {
        let lua = testing::lua_with::<TimeModule>();
        lua.load(
            r#"
        local time = require('time')
        assert(time.parse('2026-01-02T03:04:05+08:00', '%Y-%m-%dT%H:%M:%S%:z') == 1767294245000)
        assert(time.format(time.parse('2026-01-02 03:04:05'), nil) == '2026-01-02 03:04:05')
        -- 非法格式串报错而不是 panic
        assert(not pcall(time.format, 0, '%Q'))
        "#,
        )
        .exec()
        .unwrap();
    }
}
