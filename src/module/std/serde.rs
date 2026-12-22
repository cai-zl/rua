use mlua::prelude::*;
use serde::de::IgnoredAny;
use serde_json::Value;

use crate::module::LuaModule;

pub struct SerdeModule;

impl SerdeModule {
    fn to_json(_lua: &Lua, table: LuaTable) -> LuaResult<String> {
        serde_json::to_string(&table)
            .map_err(|e| LuaError::SerializeError(format!("table conversion to json error: {e}")))
    }

    fn from_json(lua: &Lua, json: String) -> LuaResult<LuaValue> {
        match serde_json::from_str::<Value>(&json) {
            Ok(j) => Ok(lua.to_value(&j)?),
            Err(e) => Err(LuaError::SerializeError(format!(
                "json conversion to table error: {e}"
            ))),
        }
    }

    fn to_toml(_lua: &Lua, table: LuaTable) -> LuaResult<String> {
        toml::to_string(&table)
            .map_err(|e| LuaError::SerializeError(format!("table conversion to toml error: {e}")))
    }

    fn from_toml(lua: &Lua, s: String) -> LuaResult<LuaValue> {
        match toml::from_str::<Value>(&s) {
            Ok(v) => Ok(lua.to_value(&v)?),
            Err(e) => Err(LuaError::SerializeError(format!(
                "toml conversion to table error: {e}"
            ))),
        }
    }

    fn to_yaml(_lua: &Lua, table: LuaTable) -> LuaResult<String> {
        serde_yaml_ng::to_string(&table)
            .map_err(|e| LuaError::SerializeError(format!("table conversion to yaml error: {e}")))
    }

    fn from_yaml(lua: &Lua, s: String) -> LuaResult<LuaValue> {
        match serde_yaml_ng::from_str::<Value>(&s) {
            Ok(v) => Ok(lua.to_value(&v)?),
            Err(e) => Err(LuaError::SerializeError(format!(
                "yaml conversion to table error: {e}"
            ))),
        }
    }

    fn from_xml(lua: &Lua, xml: String) -> LuaResult<LuaTable> {
        XmlElement::xml_to_table(lua, &xml)
    }

    /// 语法校验: 合法返回 (true, None), 非法返回 (false, Some(解析器错误原因))
    /// IgnoredAny 只走解析器不建值树; 用 from_slice 而非 from_str: 非法 UTF-8 当作非法文档返回, 而不是在参数转换时抛错
    fn is_json(_lua: &Lua, s: LuaString) -> LuaResult<(bool, Option<String>)> {
        Ok(match serde_json::from_slice::<IgnoredAny>(&s.as_bytes()) {
            Ok(_) => (true, None),
            Err(e) => (false, Some(e.to_string())),
        })
    }

    fn is_toml(_lua: &Lua, s: LuaString) -> LuaResult<(bool, Option<String>)> {
        Ok(match toml::from_slice::<IgnoredAny>(&s.as_bytes()) {
            Ok(_) => (true, None),
            Err(e) => (false, Some(e.to_string())),
        })
    }

    fn is_yaml(_lua: &Lua, s: LuaString) -> LuaResult<(bool, Option<String>)> {
        Ok(
            match serde_yaml_ng::from_slice::<IgnoredAny>(&s.as_bytes()) {
                Ok(_) => (true, None),
                Err(e) => (false, Some(e.to_string())),
            },
        )
    }

    /// XML 与 from_xml 共用 parse_str, 不建 table; 非法 UTF-8 直接判非法
    fn is_xml(_lua: &Lua, s: LuaString) -> LuaResult<(bool, Option<String>)> {
        Ok(match s.to_str() {
            Err(_) => (false, Some("invalid utf-8".to_string())),
            Ok(xml) => match XmlElement::parse_str(&xml) {
                Ok(_) => (true, None),
                Err(e) => (false, Some(e.to_string())),
            },
        })
    }

    /// Serializes a value to XML; `@key` becomes an attribute, `#text` becomes
    /// element text, and array tables become repeated elements.
    fn to_xml(_lua: &Lua, (name, value): (String, LuaValue)) -> LuaResult<String> {
        Self::value_to_xml(&name, &value)
    }

    fn escape_xml(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }

    fn value_to_xml(name: &str, value: &LuaValue) -> LuaResult<String> {
        match value {
            LuaValue::Table(t) => {
                let mut attrs = String::new();
                let mut text = String::new();
                let mut children = String::new();
                // array tables are rendered as repeated elements
                let len = t.raw_len();
                if len > 0 {
                    for i in 1..=len {
                        let item: LuaValue = t.get(i)?;
                        children.push_str(&Self::value_to_xml(name, &item)?);
                    }
                    return Ok(children);
                }
                for pair in t.pairs::<String, LuaValue>() {
                    let (k, v) = pair?;
                    if let Some(attr) = k.strip_prefix('@') {
                        let v = match &v {
                            LuaValue::String(s) => s.to_str()?.to_string(),
                            LuaValue::Integer(i) => i.to_string(),
                            LuaValue::Number(n) => n.to_string(),
                            LuaValue::Boolean(b) => b.to_string(),
                            _ => {
                                return Err(LuaError::SerializeError(format!(
                                    "unsupported attribute value for `{k}`"
                                )));
                            }
                        };
                        attrs.push_str(&format!(" {attr}=\"{}\"", Self::escape_xml(&v)));
                    } else if k == "#text" {
                        let v = match &v {
                            LuaValue::String(s) => s.to_str()?.to_string(),
                            _ => {
                                return Err(LuaError::SerializeError(
                                    "#text must be a string".to_string(),
                                ));
                            }
                        };
                        text = Self::escape_xml(&v);
                    } else {
                        children.push_str(&Self::value_to_xml(&k, &v)?);
                    }
                }
                Ok(format!("<{name}{attrs}>{text}{children}</{name}>"))
            }
            LuaValue::String(s) => Ok(format!(
                "<{name}>{}</{name}>",
                Self::escape_xml(s.to_str()?.as_ref())
            )),
            LuaValue::Integer(i) => Ok(format!("<{name}>{i}</{name}>")),
            LuaValue::Number(n) => Ok(format!("<{name}>{n}</{name}>")),
            LuaValue::Boolean(b) => Ok(format!("<{name}>{b}</{name}>")),
            LuaValue::Nil => Ok(String::new()),
            _ => Err(LuaError::SerializeError(format!(
                "unsupported xml value type: {}",
                value.type_name()
            ))),
        }
    }
}

impl LuaModule for SerdeModule {
    const NAME: &'static str = "serde";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set("to_json", lua.create_function(SerdeModule::to_json)?)?;
        module.set("from_json", lua.create_function(SerdeModule::from_json)?)?;
        module.set("from_xml", lua.create_function(SerdeModule::from_xml)?)?;
        module.set("to_xml", lua.create_function(SerdeModule::to_xml)?)?;
        module.set("to_toml", lua.create_function(SerdeModule::to_toml)?)?;
        module.set("from_toml", lua.create_function(SerdeModule::from_toml)?)?;
        module.set("to_yaml", lua.create_function(SerdeModule::to_yaml)?)?;
        module.set("from_yaml", lua.create_function(SerdeModule::from_yaml)?)?;
        module.set("is_json", lua.create_function(SerdeModule::is_json)?)?;
        module.set("is_toml", lua.create_function(SerdeModule::is_toml)?)?;
        module.set("is_yaml", lua.create_function(SerdeModule::is_yaml)?)?;
        module.set("is_xml", lua.create_function(SerdeModule::is_xml)?)?;
        // JSON null 解码为该值 (空指针 lightuserdata), 与 nil 不同: 比较用 == serde.null
        module.set("null", LuaValue::NULL)?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

pub struct XmlElement {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<XmlElement>,
    text: Option<String>,
}

impl XmlElement {
    // XML 字符串 -> 元素树 (from_xml / is_xml 共用)
    fn parse_str(xml: &str) -> anyhow::Result<XmlElement> {
        let mut reader = quick_xml::Reader::from_str(xml);
        reader.config_mut().trim_text(true);
        Self::parse_xml(&mut reader)
    }

    // Convert XML string to LuaTable
    pub fn xml_to_table(lua: &Lua, xml: &str) -> LuaResult<LuaTable> {
        let root = Self::parse_str(xml)?;
        Self::xml_element_to_table(lua, &root)
    }

    // Parse XML into an element tree
    pub fn parse_xml(reader: &mut quick_xml::Reader<&[u8]>) -> anyhow::Result<XmlElement> {
        let mut buf = Vec::new();
        let mut stack = Vec::new();
        let mut root = None;

        loop {
            match reader.read_event_into(&mut buf)? {
                quick_xml::events::Event::Start(e) => {
                    stack.push(Self::start_element(&e)?);
                }
                // 自闭合标签 <a/>: quick-xml 只发 Empty 事件 (无 Start/End), 完成后直接入树
                quick_xml::events::Event::Empty(e) => {
                    let element = Self::start_element(&e)?;
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(element);
                    } else {
                        root = Some(element);
                    }
                }
                quick_xml::events::Event::End(_e) => {
                    if let Some(element) = stack.pop() {
                        if stack.is_empty() {
                            root = Some(element);
                        } else if let Some(parent) = stack.last_mut() {
                            parent.children.push(element);
                        }
                    }
                }
                quick_xml::events::Event::Text(e) => {
                    let text = String::from_utf8_lossy(&e).to_string();
                    if !text.trim().is_empty()
                        && let Some(parent) = stack.last_mut()
                    {
                        parent.text = Some(text);
                    }
                }
                quick_xml::events::Event::CData(e) => {
                    let text = String::from_utf8_lossy(&e).to_string();
                    if !text.trim().is_empty()
                        && let Some(parent) = stack.last_mut()
                    {
                        parent.text = Some(text);
                    }
                }
                quick_xml::events::Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }

        root.ok_or_else(|| anyhow::anyhow!("Empty XML document"))
    }

    // Start / Empty 事件共用的元素构造 (解析标签名 + 属性)
    fn start_element(e: &quick_xml::events::BytesStart<'_>) -> anyhow::Result<XmlElement> {
        let name = String::from_utf8_lossy(e.name().0).to_string();
        let mut attributes = Vec::new();
        for attr in e.attributes() {
            let attr = attr.map_err(|err| anyhow::anyhow!("xml attribute parse error: {err}"))?;
            let key = String::from_utf8_lossy(attr.key.0).to_string();
            let value = String::from_utf8_lossy(&attr.value).to_string();
            attributes.push((key, value));
        }
        Ok(XmlElement {
            name,
            attributes,
            children: Vec::new(),
            text: None,
        })
    }

    // Convert XmlElement to LuaTable recursively
    pub fn xml_element_to_table(lua: &Lua, element: &XmlElement) -> LuaResult<LuaTable> {
        let table = lua.create_table()?;

        // Add attributes with @ prefix
        for (key, value) in &element.attributes {
            table.set(format!("@{}", key), value.clone())?;
        }

        // Add text content if exists
        if let Some(text) = &element.text {
            table.set("#text", text.clone())?;
        }

        // Group children by name, preserving first-appearance order
        // (Lua 表的键遍历顺序本无保证, 按插入顺序是最接近可复现的选择)
        let mut grouped_children: Vec<(String, Vec<&XmlElement>)> = Vec::new();
        for child in &element.children {
            match grouped_children.iter_mut().find(|(n, _)| *n == child.name) {
                Some((_, group)) => group.push(child),
                None => grouped_children.push((child.name.clone(), vec![child])),
            }
        }

        // Add children to table
        for (name, children) in grouped_children {
            if children.len() == 1 {
                // Single child - add as single value
                table.set(name.clone(), Self::xml_element_to_table(lua, children[0])?)?;
            } else {
                // Multiple children with same name - add as array
                let child_array = lua.create_table()?;
                for (i, child) in children.iter().enumerate() {
                    child_array.set(i + 1, Self::xml_element_to_table(lua, child)?)?;
                }
                table.set(name, child_array)?;
            }
        }

        Ok(table)
    }
}

#[cfg(test)]
mod test {

    use crate::module::std::serde::SerdeModule;
    use crate::module::testing;

    #[test]
    fn xml_test() -> anyhow::Result<()> {
        let lua = testing::lua_with::<SerdeModule>();
        lua.load(
            r#"
        local serde = require('serde')
        local data = serde.from_xml('<Document attr="1"><wpml:updateTime>123</wpml:updateTime><Items><i>1</i><i>2</i></Items></Document>')
        assert(data['wpml:updateTime']['#text'] == '123')
        assert(data['@attr'] == '1')
        assert(#data['Items']['i'] == 2)
        local json = serde.to_json(data)
        assert(type(json) == 'string')
        local back = serde.from_json(json)
        assert(back['wpml:updateTime']['#text'] == '123')
        local xml = serde.to_xml('person', {name = 'tom', age = 18, ['@id'] = '1', nested = {city = 'gz'}})
        assert(xml:find('<person id="1">', 1, true) ~= nil, xml)
        assert(xml:find('<name>tom</name>', 1, true) ~= nil, xml)
        assert(xml:find('<age>18</age>', 1, true) ~= nil, xml)
        assert(xml:find('<nested><city>gz</city></nested>', 1, true) ~= nil, xml)
        local arr = serde.to_xml('i', {1, 2, 3})
        assert(arr == '<i>1</i><i>2</i><i>3</i>', arr)
        local c = serde.from_xml('<doc><![CDATA[<raw>&data]]></doc>')
        assert(c['#text'] == '<raw>&data', tostring(c['#text']))
        -- 自闭合标签: 顶层作根, 嵌套作子节点
        local sc = serde.from_xml('<root><a x="1"/><b>2</b><d/></root>')
        assert(sc.a['@x'] == '1' and sc.b['#text'] == '2' and type(sc.d) == 'table')
        "#,
        )
        .exec()?;
        Ok(())
    }

    #[test]
    fn toml_yaml_test() {
        let lua = testing::lua_with::<SerdeModule>();
        lua.load(
            r#"
        local serde = require('serde')
        local t = serde.from_toml(serde.to_toml({ name = "tom", age = 18 }))
        assert(t.name == "tom" and t.age == 18)
        assert(serde.to_toml({ name = "tom", age = 18 }):find("age = 18", 1, true))
        -- 混合表 (数组 + 字符串键) 按 map 序列化: 纯数组才能保持数组形态
        local y = serde.from_yaml(serde.to_yaml({ 1, 2 }))
        assert(#y == 2 and y[1] == 1 and y[2] == 2)
        local y2 = serde.from_yaml(serde.to_yaml({ k = "v" }))
        assert(y2.k == "v")
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn syntax_check_test() {
        let lua = testing::lua_with::<SerdeModule>();
        lua.load(
            r#"
        local serde = require('serde')
        -- json
        assert(serde.is_json('{"a": [1, 2, null], "b": "x"}') == true)
        assert(serde.is_json('  [1, 2]  ') == true)        -- 首尾空白允许
        assert(serde.is_json('{}') == true and serde.is_json('null') == true and serde.is_json('42') == true)
        local ok, err = serde.is_json('{"a": }')
        assert(ok == false and type(err) == 'string' and #err > 0)
        assert(serde.is_json('{"a": 1} x') == false)       -- 尾部多余字符
        assert(serde.is_json('') == false)                 -- 空串
        assert(serde.is_json('{"a":\xff}') == false)       -- 非法 UTF-8
        assert(serde.is_json(42) == true)                  -- 数字按 Lua 惯例转 "42" 再解析, 同 from_json
        assert(not pcall(serde.is_json, {}))               -- 不可转字符串的参数: mlua 类型错误
        -- toml
        assert(serde.is_toml('name = "tom"\n[items]\nx = 1') == true)
        assert(serde.is_toml('') == true)                  -- 空文档是合法 TOML
        local ok2, err2 = serde.is_toml('a = ')
        assert(ok2 == false and type(err2) == 'string' and #err2 > 0)
        assert(serde.is_toml('a = "\xff"') == false)       -- 非法 UTF-8
        -- yaml
        assert(serde.is_yaml('a: 1\nb: [x, y]') == true)
        assert(serde.is_yaml('- a\n- b') == true)
        assert(serde.is_yaml('') == true)                  -- 空文档 = null
        assert(serde.is_yaml('a: [1, 2') == false)         -- 未闭合的流式序列
        assert(serde.is_yaml('a: 1\n---\nb: 2') == false)  -- 多文档, 与 from_yaml 一致
        -- xml
        assert(serde.is_xml('<a x="1"><b>hi</b></a>') == true)
        assert(serde.is_xml('<a></a>') == true)
        assert(serde.is_xml('<a/>') == true)               -- 自闭合标签
        assert(serde.is_xml('<a>') == false)               -- 未闭合 (parse_xml 无根 -> Empty XML document)
        assert(serde.is_xml('<a></b>') == false)           -- 结束标签不匹配
        assert(serde.is_xml('') == false)                  -- 空文档
        assert(serde.is_xml('<a>\xff</a>') == false)       -- 非法 UTF-8
        "#,
        )
        .exec()
        .unwrap();
    }
}
