use mlua::prelude::*;
use url::Url;

use crate::module::LuaModule;

/// WHATWG URL 解析结果; scheme/host/port 等组件可读写, tostring 输出完整 URL
pub struct UriUserData {
    url: Url,
}

impl LuaUserData for UriUserData {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("scheme", |_, this| Ok(this.url.scheme().to_string()));
        fields.add_field_method_get("host", |_, this| {
            Ok(this.url.host_str().map(str::to_string))
        });
        // 默认端口 (如 https:443) 解析后为 nil
        fields.add_field_method_get("port", |_, this| Ok(this.url.port()));
        fields.add_field_method_get("path", |_, this| Ok(this.url.path().to_string()));
        fields.add_field_method_get("query", |_, this| Ok(this.url.query().map(str::to_string)));
        fields.add_field_method_get("fragment", |_, this| {
            Ok(this.url.fragment().map(str::to_string))
        });
        fields.add_field_method_get("username", |_, this| Ok(this.url.username().to_string()));
        fields.add_field_method_get("password", |_, this| {
            Ok(this.url.password().map(str::to_string))
        });

        fields.add_field_method_set("scheme", |_, this, s: String| {
            this.url
                .set_scheme(&s)
                .map_err(|_| LuaError::RuntimeError(format!("unsupported scheme: {s}")))
        });
        fields.add_field_method_set("host", |_, this, h: Option<String>| {
            this.url
                .set_host(h.as_deref())
                .map_err(|e| LuaError::RuntimeError(format!("invalid host: {e}")))
        });
        fields.add_field_method_set("port", |_, this, p: Option<u16>| {
            this.url
                .set_port(p)
                .map_err(|_| LuaError::RuntimeError("invalid port".to_string()))
        });
        // path/query/fragment 原样存储, 需要 percent 编码时用 uri.encode 自行处理
        fields.add_field_method_set("path", |_, this, p: String| {
            let _ = this.url.set_path(&p);
            Ok(())
        });
        fields.add_field_method_set("query", |_, this, q: Option<String>| {
            let _ = this.url.set_query(q.as_deref());
            Ok(())
        });
        fields.add_field_method_set("fragment", |_, this, f: Option<String>| {
            let _ = this.url.set_fragment(f.as_deref());
            Ok(())
        });
        fields.add_field_method_set("username", |_, this, u: String| {
            this.url
                .set_username(&u)
                .map_err(|_| LuaError::RuntimeError("cannot set username".to_string()))
        });
        fields.add_field_method_set("password", |_, this, p: Option<String>| {
            this.url
                .set_password(p.as_deref())
                .map_err(|_| LuaError::RuntimeError("cannot set password".to_string()))
        });
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("to_string", |_, this, ()| Ok(this.url.to_string()));
        methods.add_method("join", |_, this, rel: String| {
            let url = this
                .url
                .join(&rel)
                .map_err(|e| LuaError::RuntimeError(format!("invalid uri: {e}")))?;
            Ok(UriUserData { url })
        });
        methods.add_method("query_table", |lua, this, ()| {
            parse_query(lua, this.url.query().unwrap_or(""))
        });
        methods.add_method_mut("set_query_table", |_, this, tbl: LuaTable| {
            let q = build_query(&tbl)?;
            let _ = this.url.set_query(Some(&q));
            Ok(())
        });
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            Ok(this.url.to_string())
        });
    }
}

/// 标量值 -> 字符串; nil 视为跳过
fn scalar_to_string(v: LuaValue) -> LuaResult<Option<String>> {
    Ok(match v {
        LuaValue::Nil => None,
        LuaValue::String(s) => Some(s.to_str()?.to_string()),
        LuaValue::Integer(i) => Some(i.to_string()),
        LuaValue::Number(f) => Some(f.to_string()),
        LuaValue::Boolean(b) => Some(b.to_string()),
        _ => {
            return Err(LuaError::RuntimeError(
                "query value must be a string, number, boolean or array of them".to_string(),
            ));
        }
    })
}

/// table -> form 编码 query 串; 键按字节序排序, 数组展开为重复键, 空格 -> `+`
fn build_query(tbl: &LuaTable) -> LuaResult<String> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for pair in tbl.pairs::<LuaValue, LuaValue>() {
        let (k, v) = pair?;
        let LuaValue::String(k) = k else {
            return Err(LuaError::RuntimeError(
                "query key must be a string".to_string(),
            ));
        };
        let key = k.to_str()?.to_string();
        match v {
            LuaValue::Table(t) => {
                let len = t.raw_len();
                if len == 0 {
                    return Err(LuaError::RuntimeError(
                        "query value must be a string, number, boolean or array of them"
                            .to_string(),
                    ));
                }
                for i in 1..=len {
                    if let Some(s) = scalar_to_string(t.get::<LuaValue>(i as i64)?)? {
                        pairs.push((key.clone(), s));
                    }
                }
            }
            v => {
                if let Some(s) = scalar_to_string(v)? {
                    pairs.push((key, s));
                }
            }
        }
    }
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in &pairs {
        ser.append_pair(k, v);
    }
    Ok(ser.finish())
}

/// form 编码 query -> table; 重复键合并为数组
fn parse_query(lua: &Lua, s: &str) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    for (k, v) in form_urlencoded::parse(s.as_bytes()) {
        let k = k.into_owned();
        let v = v.into_owned();
        match t.raw_get::<LuaValue>(k.as_str())? {
            LuaValue::Nil => t.raw_set(k.as_str(), v)?,
            LuaValue::Table(arr) => arr.raw_set(arr.raw_len() as i64 + 1, v)?,
            prev => {
                let arr = lua.create_table()?;
                arr.raw_set(1_i64, prev)?;
                arr.raw_set(2_i64, v)?;
                t.raw_set(k.as_str(), arr)?;
            }
        }
    }
    Ok(t)
}

pub struct UriModule;

impl UriModule {
    /// 解析 URI; s 为相对引用时需提供 base
    fn parse(_: &Lua, (s, base): (String, Option<String>)) -> LuaResult<UriUserData> {
        let url = match base {
            Some(b) => Url::parse(&b)
                .map_err(|e| LuaError::RuntimeError(format!("invalid base uri: {e}")))?
                .join(&s)
                .map_err(|e| LuaError::RuntimeError(format!("invalid uri: {e}")))?,
            None => {
                Url::parse(&s).map_err(|e| LuaError::RuntimeError(format!("invalid uri: {e}")))?
            }
        };
        Ok(UriUserData { url })
    }

    /// 组件级 percent 编码: 非 [A-Za-z0-9] 全部转义, 空格 -> %20
    fn encode(_: &Lua, s: String) -> LuaResult<String> {
        Ok(
            percent_encoding::utf8_percent_encode(&s, &percent_encoding::NON_ALPHANUMERIC)
                .to_string(),
        )
    }

    /// percent 解码为 UTF-8 字符串
    fn decode(_: &Lua, s: String) -> LuaResult<String> {
        percent_encoding::percent_decode_str(&s)
            .decode_utf8()
            .map(|v| v.to_string())
            .map_err(|e| LuaError::RuntimeError(format!("invalid percent-encoding: {e}")))
    }

    /// table -> form 编码 query
    fn encode_query(lua: &Lua, tbl: LuaTable) -> LuaResult<LuaString> {
        let s = build_query(&tbl)?;
        lua.create_string(&s)
    }

    /// form 编码 query -> table; 输入为不带 `?` 的 query 串
    fn decode_query(lua: &Lua, s: String) -> LuaResult<LuaTable> {
        parse_query(lua, &s)
    }
}

impl LuaModule for UriModule {
    const NAME: &'static str = "uri";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        lua.register_userdata_type::<UriUserData>(|_| {})?;
        let module = lua.create_table()?;
        module.set("parse", lua.create_function(Self::parse)?)?;
        module.set("encode", lua.create_function(Self::encode)?)?;
        module.set("decode", lua.create_function(Self::decode)?)?;
        module.set("encode_query", lua.create_function(Self::encode_query)?)?;
        module.set("decode_query", lua.create_function(Self::decode_query)?)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::uri::UriModule;
    use crate::module::testing;

    #[test]
    fn parse_and_mutate() {
        let lua = testing::lua_with::<UriModule>();
        lua.load(
            r#"
        local uri = require('uri')
        local u = uri.parse('https://User:pw@Example.com:8443/a/b?x=1&x=2&y=%20z#frag')
        assert(u.scheme == 'https' and u.host == 'example.com' and u.port == 8443)
        assert(u.path == '/a/b' and u.query == 'x=1&x=2&y=%20z' and u.fragment == 'frag')
        assert(u.username == 'User' and u.password == 'pw')
        u.path = '/c'
        u:set_query_table({ a = 1, b = 'x y', c = { 1, 2 } })
        assert(u.query == 'a=1&b=x+y&c=1&c=2')
        assert(u:to_string() == 'https://User:pw@example.com:8443/c?a=1&b=x+y&c=1&c=2#frag')
        assert(tostring(u) == u:to_string())
        assert(uri.parse('/rel', 'https://h.io/base/'):to_string() == 'https://h.io/rel')
        assert(uri.parse('https://h.io/a/b'):join('../c').path == '/c')
        assert(uri.parse('https://h.io:443/').port == nil)
        assert(not pcall(uri.parse, 'not a url'))
        assert(not pcall(uri.parse, '/x'))
        assert(not pcall(function() uri.parse('https://h.io').host = 'bad host' end))
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn query_roundtrip() {
        let lua = testing::lua_with::<UriModule>();
        lua.load(
            r#"
        local uri = require('uri')
        assert(uri.encode_query({ b = true, a = 1 }) == 'a=1&b=true')
        assert(uri.encode_query({ a = { 'x', 'y' }, b = nil }) == 'a=x&a=y')
        assert(uri.encode_query({}) == '')
        assert(not pcall(uri.encode_query, { 1, 2 }))
        assert(not pcall(uri.encode_query, { a = {} }))
        assert(not pcall(uri.encode_query, { a = print }))
        local q = uri.decode_query('a=1&a=2&b=x%20y&c=d+e')
        assert(q.a[1] == '1' and q.a[2] == '2' and q.b == 'x y' and q.c == 'd e')
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn encode_decode() {
        let lua = testing::lua_with::<UriModule>();
        lua.load(
            r#"
        local uri = require('uri')
        assert(uri.encode('a b&c') == 'a%20b%26c')
        assert(uri.decode('a%20b%26c') == 'a b&c')
        assert(not pcall(uri.decode, 'a%ff'))
        "#,
        )
        .exec()
        .unwrap();
    }
}
