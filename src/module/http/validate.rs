//! 路由级参数校验: schema 编译 (注册期) + apply (请求期类型转换与约束检查)。
//! 纯 helper: 无 register、不实现 LuaModule, 由 server.rs 在路由注册/请求分发时调用。
//! 规则树是 plain data (Send + Sync), 编译后经 Arc 放进 RouteCtx。
use mlua::prelude::*;

/// 字段类型; any 不做类型检查
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Kind {
    #[default]
    Any,
    Str,
    Integer,
    Number,
    Boolean,
    Table,
    Array,
}

impl Kind {
    fn from_name(s: &str) -> Option<Kind> {
        match s {
            "any" => Some(Kind::Any),
            "string" => Some(Kind::Str),
            "integer" => Some(Kind::Integer),
            "number" => Some(Kind::Number),
            "boolean" => Some(Kind::Boolean),
            "table" => Some(Kind::Table),
            "array" => Some(Kind::Array),
            _ => None,
        }
    }
}

/// 一条字段规则; 全部 plain data, 不含 mlua 类型
#[derive(Default)]
pub(crate) struct Rule {
    kind: Kind,
    /// 默认 false: 声明即必填 (default 隐含 optional)
    optional: bool,
    default: Option<serde_json::Value>,
    enum_: Option<Vec<serde_json::Value>>,
    min: Option<f64>,
    max: Option<f64>,
    min_len: Option<usize>,
    max_len: Option<usize>,
    /// Lua pattern, string.match(v, pattern) 非 nil 即通过
    pattern: Option<String>,
    /// 仅 kind == Table
    fields: Option<Vec<(String, Rule)>>,
    /// 仅 kind == Array
    items: Option<Box<Rule>>,
}

/// 一条路由的 schema; 三组字段规则, 均按字段名排序 (错误顺序稳定)
#[derive(Default)]
pub(crate) struct Schema {
    params: Vec<(String, Rule)>,
    query: Vec<(String, Rule)>,
    body: Vec<(String, Rule)>,
}

/// 值来源: params/query 是原始字符串 (需类型转换), body 与嵌套字段已是结构化值
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Str,
    Json,
}

impl Schema {
    /// schema 顶层: { params = { 字段 = 规则 }, query = {...}, body = {...} }, 只允许这三个键
    pub(crate) fn compile(lua: &Lua, t: &LuaTable) -> LuaResult<Schema> {
        let mut schema = Schema::default();
        for pair in t.pairs::<String, LuaValue>() {
            let (key, group) = pair?;
            let source = key.as_str();
            if !matches!(source, "params" | "query" | "body") {
                return Err(LuaError::RuntimeError(format!(
                    "unknown schema key: {source}"
                )));
            }
            let LuaValue::Table(ft) = &group else {
                return Err(LuaError::RuntimeError(format!(
                    "{source} must be a table of field rules, got {}",
                    group.type_name()
                )));
            };
            let mut fields = Vec::new();
            for pair in ft.pairs::<String, LuaValue>() {
                let (name, spec) = pair?;
                let rule = compile_rule(lua, &name, &spec)?;
                if source != "body" {
                    // params/query 是字符串源, 不可能有嵌套 table
                    ensure_no_table(&rule, source)?;
                }
                fields.push((name, rule));
            }
            fields.sort_by(|a, b| a.0.cmp(&b.0));
            match source {
                "params" => schema.params = fields,
                "query" => schema.query = fields,
                _ => schema.body = fields,
            }
        }
        Ok(schema)
    }

    /// params -> query -> body 顺序校验并就地转换 req; 返回全部错误 (空 Vec = 通过);
    /// mlua 自身错误走 Err(LuaError) -> 500
    pub(crate) fn apply(&self, lua: &Lua, req: &LuaTable) -> LuaResult<Vec<(String, String)>> {
        let mut errors = Vec::new();
        if !self.params.is_empty() {
            let t: LuaTable = req.raw_get("params")?;
            apply_fields(lua, &t, &self.params, "", Source::Str, &mut errors)?;
        }
        if !self.query.is_empty() {
            let t: LuaTable = req.raw_get("query")?;
            apply_fields(lua, &t, &self.query, "", Source::Str, &mut errors)?;
        }
        if !self.body.is_empty() {
            match req.raw_get::<LuaValue>("body")? {
                LuaValue::Table(t) => {
                    // 已是 table (中间件预处理过): 跳过解析直接校验
                    apply_fields(lua, &t, &self.body, "", Source::Json, &mut errors)?;
                }
                other => {
                    let bytes: &[u8] = match &other {
                        LuaValue::String(s) => &s.as_bytes(),
                        _ => b"",
                    };
                    if bytes.is_empty() {
                        errors.push(("body".into(), "required".into()));
                    } else {
                        match serde_json::from_slice::<serde_json::Value>(bytes) {
                            Err(e) => errors.push(("body".into(), format!("invalid json: {e}"))),
                            Ok(j) if !j.is_object() => {
                                errors.push(("body".into(), "must be a json object".into()))
                            }
                            Ok(j) => match lua.to_value(&j)? {
                                LuaValue::Table(t) => {
                                    apply_fields(
                                        lua,
                                        &t,
                                        &self.body,
                                        "",
                                        Source::Json,
                                        &mut errors,
                                    )?;
                                    req.raw_set("body", t)?;
                                }
                                _ => errors.push(("body".into(), "must be a json object".into())),
                            },
                        }
                    }
                }
            }
        }
        Ok(errors)
    }
}

/// 校验失败的 400 响应表: { status = 400, headers = { ["content-type"] = "application/json" },
/// body = JSON 串, errors = { field = msg } }; 响应构建只读 status/headers/body, errors 供中间件读取
pub(crate) fn bad_request(lua: &Lua, errors: &[(String, String)]) -> LuaResult<LuaTable> {
    let mut map = serde_json::Map::new();
    for (k, v) in errors {
        map.insert(k.clone(), serde_json::Value::String(v.clone()));
    }
    let doc = serde_json::json!({ "message": "invalid request", "errors": map });
    let body = serde_json::to_string(&doc)
        .map_err(|e| LuaError::RuntimeError(format!("invalid request body: {e}")))?;
    let t = lua.create_table()?;
    t.raw_set("status", 400_u16)?;
    let headers = lua.create_table()?;
    headers.raw_set("content-type", "application/json")?;
    t.raw_set("headers", headers)?;
    t.raw_set("body", body)?;
    let et = lua.create_table()?;
    for (k, v) in errors {
        et.raw_set(k.as_str(), v.as_str())?;
    }
    t.raw_set("errors", et)?;
    Ok(t)
}

/// 一条字段规则: 类型名字符串简写 (必填无约束) 或规则表
fn compile_rule(lua: &Lua, path: &str, spec: &LuaValue) -> LuaResult<Rule> {
    let err = |msg: String| LuaError::RuntimeError(format!("field '{path}': {msg}"));
    let mut rule = Rule::default();
    match spec {
        LuaValue::String(s) => {
            let name = s.to_str()?;
            rule.kind =
                Kind::from_name(&name).ok_or_else(|| err(format!("unknown type '{name}'")))?;
        }
        LuaValue::Table(t) => {
            for pair in t.pairs::<String, LuaValue>() {
                let (key, value) = pair?;
                match key.as_str() {
                    "type" => {
                        let LuaValue::String(s) = &value else {
                            return Err(err("type must be a string".into()));
                        };
                        let name = s.to_str()?;
                        rule.kind = Kind::from_name(&name)
                            .ok_or_else(|| err(format!("unknown type '{name}'")))?;
                    }
                    "optional" => match value {
                        LuaValue::Boolean(b) => rule.optional = b,
                        _ => return Err(err("optional must be a boolean".into())),
                    },
                    "default" => {
                        let j = json_of(lua, &value)
                            .ok_or_else(|| err("default must be a json value".into()))?;
                        rule.default = Some(j);
                    }
                    "enum" => rule.enum_ = Some(compile_enum(lua, &value).map_err(&err)?),
                    "min" => match &value {
                        LuaValue::Number(f) => rule.min = Some(*f),
                        LuaValue::Integer(i) => rule.min = Some(*i as f64),
                        _ => return Err(err("min must be a number".into())),
                    },
                    "max" => match &value {
                        LuaValue::Number(f) => rule.max = Some(*f),
                        LuaValue::Integer(i) => rule.max = Some(*i as f64),
                        _ => return Err(err("max must be a number".into())),
                    },
                    "min_len" => rule.min_len = Some(len_of(&value).map_err(&err)?),
                    "max_len" => rule.max_len = Some(len_of(&value).map_err(&err)?),
                    "pattern" => match &value {
                        LuaValue::String(s) => rule.pattern = Some(s.to_str()?.to_string()),
                        _ => return Err(err("pattern must be a string".into())),
                    },
                    "fields" => {
                        let LuaValue::Table(ft) = &value else {
                            return Err(err("fields must be a table of field rules".into()));
                        };
                        let mut nested = Vec::new();
                        for pair in ft.pairs::<String, LuaValue>() {
                            let (n, s) = pair?;
                            let sub = format!("{path}.{n}");
                            nested.push((n, compile_rule(lua, &sub, &s)?));
                        }
                        nested.sort_by(|a, b| a.0.cmp(&b.0));
                        rule.fields = Some(nested);
                    }
                    "items" => {
                        rule.items = Some(Box::new(compile_rule(lua, path, &value)?));
                    }
                    other => return Err(err(format!("unknown rule key '{other}'"))),
                }
            }
        }
        other => {
            return Err(err(format!(
                "rule must be a string or a table, got {}",
                other.type_name()
            )));
        }
    }
    // 组合约束: 规则键只对自己的 type 合法
    if rule.fields.is_some() && rule.kind != Kind::Table {
        return Err(err("fields requires type table".into()));
    }
    if rule.items.is_some() && rule.kind != Kind::Array {
        return Err(err("items requires type array".into()));
    }
    if (rule.min.is_some() || rule.max.is_some())
        && !matches!(rule.kind, Kind::Integer | Kind::Number)
    {
        return Err(err("min requires type number or integer".into()));
    }
    if (rule.min_len.is_some() || rule.max_len.is_some())
        && !matches!(rule.kind, Kind::Str | Kind::Array)
    {
        return Err(err("min_len requires type string or array".into()));
    }
    if rule.pattern.is_some() && rule.kind != Kind::Str {
        return Err(err("pattern requires type string".into()));
    }
    if rule.enum_.is_some() && matches!(rule.kind, Kind::Table | Kind::Array) {
        return Err(err("enum requires a scalar type".into()));
    }
    // pattern 合法性: 编译时用 string.match 试一次
    if let Some(p) = &rule.pattern {
        let empty = lua.create_string(b"")?;
        if pattern_match(lua, &empty, p).is_err() {
            return Err(err(format!("invalid pattern: {p}")));
        }
    }
    if rule.default.is_some() {
        rule.optional = true;
    }
    Ok(rule)
}

/// enum: 非空数组, 每项是 JSON 标量 (字符串/数值/布尔)
fn compile_enum(lua: &Lua, value: &LuaValue) -> Result<Vec<serde_json::Value>, String> {
    let bad = "enum must be a non-empty array of json scalars";
    let LuaValue::Table(t) = value else {
        return Err(bad.into());
    };
    let len = t.raw_len();
    if len == 0 {
        return Err(bad.into());
    }
    let mut out = Vec::with_capacity(len);
    for i in 1..=len {
        let item: LuaValue = t.raw_get(i).map_err(|e| e.to_string())?;
        let j = match &item {
            LuaValue::Nil => return Err(bad.into()),
            v => json_of(lua, v).ok_or_else(|| bad.to_string())?,
        };
        if !matches!(
            j,
            serde_json::Value::String(_)
                | serde_json::Value::Number(_)
                | serde_json::Value::Bool(_)
        ) {
            return Err(bad.into());
        }
        out.push(j);
    }
    Ok(out)
}

/// params/query 的规则树 (顶层字段及其 items 链) 不允许 table
fn ensure_no_table(rule: &Rule, source: &str) -> LuaResult<()> {
    if rule.kind == Kind::Table {
        return Err(LuaError::RuntimeError(format!(
            "{source} rules do not support type table"
        )));
    }
    if let Some(items) = &rule.items {
        ensure_no_table(items, source)?;
    }
    Ok(())
}

/// min_len / max_len: 非负整数
fn len_of(v: &LuaValue) -> Result<usize, String> {
    match v {
        LuaValue::Integer(i) if *i >= 0 => {
            usize::try_from(*i).map_err(|_| "must be a non-negative integer".into())
        }
        _ => Err("must be a non-negative integer".into()),
    }
}

/// LuaValue -> JSON 值; 不可序列化 (函数/userdata/混合表等) 返回 None
fn json_of(lua: &Lua, v: &LuaValue) -> Option<serde_json::Value> {
    lua.from_value(v.clone()).ok()
}

/// Lua pattern 匹配: string.match(v, pattern) 非 nil 即通过
fn pattern_match(lua: &Lua, s: &LuaString, pattern: &str) -> LuaResult<bool> {
    let string: LuaTable = lua.globals().raw_get("string")?;
    let m: LuaFunction = string.raw_get("match")?;
    Ok(m.call::<Option<LuaValue>>((s.clone(), pattern))?.is_some())
}

/// 对一组字段规则逐个校验并就地写回转换值; 失败累积 (path, msg), 不中断
fn apply_fields(
    lua: &Lua,
    container: &LuaTable,
    rules: &[(String, Rule)],
    prefix: &str,
    src: Source,
    errors: &mut Vec<(String, String)>,
) -> LuaResult<()> {
    for (name, rule) in rules {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        let value: LuaValue = container.raw_get(name.as_str())?;
        if matches!(value, LuaValue::Nil) {
            if let Some(d) = &rule.default {
                let v = lua.to_value(d)?;
                container.raw_set(name.as_str(), v)?;
            } else if !rule.optional {
                errors.push((path, "required".into()));
            }
            continue;
        }
        if let Some(v) = apply_value(lua, &path, rule, src, value, errors)? {
            container.raw_set(name.as_str(), v)?;
        }
    }
    Ok(())
}

/// 记录一条字段错误并返回 None (约束失败约定)
fn fail(
    errors: &mut Vec<(String, String)>,
    path: &str,
    msg: String,
) -> LuaResult<Option<LuaValue>> {
    errors.push((path.to_string(), msg));
    Ok(None)
}

/// 校验并转换单个值; Ok(None) = 约束失败 (错误已按 path 推入 errors), Err = mlua 错误
fn apply_value(
    lua: &Lua,
    path: &str,
    rule: &Rule,
    src: Source,
    value: LuaValue,
    errors: &mut Vec<(String, String)>,
) -> LuaResult<Option<LuaValue>> {
    let v = match rule.kind {
        Kind::Any => value,
        Kind::Str => {
            let LuaValue::String(s) = &value else {
                return fail(errors, path, "must be a string".into());
            };
            let n = s.as_bytes().len();
            if let Some(min) = rule.min_len
                && n < min
            {
                return fail(errors, path, format!("length must be >= {min}"));
            }
            if let Some(max) = rule.max_len
                && n > max
            {
                return fail(errors, path, format!("length must be <= {max}"));
            }
            if let Some(p) = &rule.pattern {
                let hit = pattern_match(lua, s, p)?;
                if !hit {
                    return fail(errors, path, format!("must match pattern {p}"));
                }
            }
            value
        }
        Kind::Integer => {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "the integral_i64 guard proves f is an integer within i64 range"
            )]
            let i: i64 = match (&value, src) {
                (LuaValue::Integer(i), _) => *i,
                (LuaValue::Number(f), _) if integral_i64(*f) => *f as i64,
                (LuaValue::String(s), Source::Str) => match s.to_str()?.parse::<i64>() {
                    Ok(i) => i,
                    Err(_) => return fail(errors, path, "must be an integer".into()),
                },
                _ => return fail(errors, path, "must be an integer".into()),
            };
            if let Some(msg) = range_msg(i as f64, rule) {
                return fail(errors, path, msg);
            }
            LuaValue::Integer(i)
        }
        Kind::Number => {
            let n: f64 = match (&value, src) {
                (LuaValue::Integer(i), _) => *i as f64,
                (LuaValue::Number(f), _) if f.is_finite() => *f,
                (LuaValue::String(s), Source::Str) => match s.to_str()?.parse::<f64>() {
                    Ok(f) if f.is_finite() => f,
                    _ => return fail(errors, path, "must be a number".into()),
                },
                _ => return fail(errors, path, "must be a number".into()),
            };
            if let Some(msg) = range_msg(n, rule) {
                return fail(errors, path, msg);
            }
            if integral_i64(n) {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "integral_i64 just proved n is an integer within i64 range"
                )]
                let i = n as i64;
                LuaValue::Integer(i)
            } else {
                LuaValue::Number(n)
            }
        }
        Kind::Boolean => {
            let b = match (&value, src) {
                (LuaValue::Boolean(b), _) => *b,
                (LuaValue::String(s), Source::Str) => {
                    let v: &str = &s.to_str()?;
                    match v {
                        "true" => true,
                        "false" => false,
                        _ => return fail(errors, path, "must be a boolean".into()),
                    }
                }
                _ => return fail(errors, path, "must be a boolean".into()),
            };
            LuaValue::Boolean(b)
        }
        Kind::Table => {
            let LuaValue::Table(t) = &value else {
                return fail(errors, path, "must be an object".into());
            };
            if let Some(fields) = &rule.fields {
                apply_fields(lua, t, fields, path, Source::Json, errors)?;
            }
            value
        }
        Kind::Array => {
            let arr = match (&value, src) {
                (LuaValue::Table(t), _) => t.clone(),
                (_, Source::Json) => return fail(errors, path, "must be an array".into()),
                (_, Source::Str) => {
                    // query/params 单值视为单元素数组, 就地改写
                    let t = lua.create_table()?;
                    t.raw_set(1_i64, value.clone())?;
                    t
                }
            };
            // 必须是序列: raw_len == pairs 数量 (空表算序列)
            let len = arr.raw_len();
            let mut count = 0usize;
            for _ in arr.pairs::<LuaValue, LuaValue>() {
                count += 1;
            }
            if count != len {
                return fail(errors, path, "must be an array".into());
            }
            if let Some(min) = rule.min_len
                && len < min
            {
                return fail(errors, path, format!("length must be >= {min}"));
            }
            if let Some(max) = rule.max_len
                && len > max
            {
                return fail(errors, path, format!("length must be <= {max}"));
            }
            if let Some(items) = &rule.items {
                for i in 1..=len {
                    let ev: LuaValue = arr.raw_get(i as i64)?;
                    if matches!(ev, LuaValue::Nil) {
                        continue;
                    }
                    let epath = format!("{path}.{i}");
                    if let Some(cnv) = apply_value(lua, &epath, items, Source::Json, ev, errors)? {
                        arr.raw_set(i as i64, cnv)?;
                    }
                }
            }
            LuaValue::Table(arr)
        }
    };
    // enum 在类型转换之后比较
    if let Some(list) = &rule.enum_
        && !list.iter().any(|e| scalar_eq(&v, e))
    {
        let joined = list
            .iter()
            .map(display_scalar)
            .collect::<Vec<_>>()
            .join(", ");
        errors.push((path.to_string(), format!("must be one of: {joined}")));
        return Ok(None);
    }
    Ok(Some(v))
}

/// 整数值 f64 且在 i64 范围内 (统一写成 Integer)
fn integral_i64(f: f64) -> bool {
    f == f.trunc() && f >= i64::MIN as f64 && f <= i64::MAX as f64
}

/// min / max 约束; 返回错误文案 (None = 通过)
fn range_msg(v: f64, rule: &Rule) -> Option<String> {
    if let Some(min) = rule.min
        && v < min
    {
        return Some(format!("must be >= {min}"));
    }
    if let Some(max) = rule.max
        && v > max
    {
        return Some(format!("must be <= {max}"));
    }
    None
}

/// 标量相等: 数值按 f64 比较, 字符串/布尔按内容, 其余不相等
fn scalar_eq(v: &LuaValue, e: &serde_json::Value) -> bool {
    match (v, e) {
        (LuaValue::String(s), serde_json::Value::String(es)) => s.as_bytes() == es.as_bytes(),
        (LuaValue::Integer(i), serde_json::Value::Number(n)) => {
            *i as f64 == n.as_f64().unwrap_or(f64::NAN)
        }
        (LuaValue::Number(f), serde_json::Value::Number(n)) => *f == n.as_f64().unwrap_or(f64::NAN),
        (LuaValue::Boolean(b), serde_json::Value::Bool(eb)) => b == eb,
        _ => false,
    }
}

/// 错误文案里的取值显示: 字符串不带引号, 数值/布尔按 JSON
fn display_scalar(e: &serde_json::Value) -> String {
    match e {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}
