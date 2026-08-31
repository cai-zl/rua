use mlua::prelude::*;
use serde_json::Value;

use crate::module::LuaModule;

pub struct SerdeModule;

impl SerdeModule {
    fn obj_to_json(_lua: &Lua, table: LuaTable) -> LuaResult<String> {
        serde_json::to_string(&table)
            .map_err(|e| LuaError::SerializeError(format!("table conversion to json error: {e}")))
    }

    fn json_to_obj(lua: &Lua, json: String) -> LuaResult<LuaValue> {
        match serde_json::from_str::<Value>(&json) {
            Ok(j) => Ok(lua.to_value(&j)?),
            Err(e) => Err(LuaError::SerializeError(format!(
                "json conversion to table error: {e}"
            ))),
        }
    }

    fn xml_to_obj(lua: &Lua, xml: String) -> LuaResult<LuaTable> {
        XmlElement::xml_to_table(lua, &xml)
    }
}

impl LuaModule for SerdeModule {
    const NAME: &'static str = "serde";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        module.set(
            "obj_to_json",
            lua.create_function(SerdeModule::obj_to_json)?,
        )?;
        module.set(
            "json_to_obj",
            lua.create_function(SerdeModule::json_to_obj)?,
        )?;
        module.set("xml_to_obj", lua.create_function(SerdeModule::xml_to_obj)?)?;
        lua.register_module("serde", module)?;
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
    // Convert XML string to LuaTable
    pub fn xml_to_table(lua: &Lua, xml: &str) -> LuaResult<LuaTable> {
        let mut reader = quick_xml::Reader::from_str(xml);
        reader.config_mut().trim_text(true);

        let root = Self::parse_xml(&mut reader)?;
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
                    let name = String::from_utf8_lossy(e.name().0).to_string();
                    let mut attributes = Vec::new();
                    for attr in e.attributes() {
                        let attr = attr
                            .map_err(|err| anyhow::anyhow!("xml attribute parse error: {err}"))?;
                        let key = String::from_utf8_lossy(attr.key.0).to_string();
                        let value = String::from_utf8_lossy(&attr.value).to_string();
                        attributes.push((key, value));
                    }
                    stack.push(XmlElement {
                        name,
                        attributes,
                        children: Vec::new(),
                        text: None,
                    });
                }
                quick_xml::events::Event::End(_e) => {
                    if let Some(element) = stack.pop() {
                        if stack.is_empty() {
                            root = Some(element);
                        } else {
                            stack.last_mut().unwrap().children.push(element);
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
                quick_xml::events::Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }

        root.ok_or_else(|| anyhow::anyhow!("Empty XML document"))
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

        // Group children by name and handle duplicates as arrays
        let mut grouped_children: std::collections::HashMap<String, Vec<&XmlElement>> =
            std::collections::HashMap::new();
        for child in &element.children {
            grouped_children
                .entry(child.name.clone())
                .or_default()
                .push(child);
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

    use mlua::prelude::*;

    use crate::module::{LuaModule, serde::SerdeModule};

    #[test]
    fn xml_test() -> anyhow::Result<()> {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        SerdeModule::registry(lua)?;
        lua.load(
            r#"
        local serde = require('serde')
        local data = serde.xml_to_obj('<Document attr="1"><wpml:updateTime>123</wpml:updateTime><Items><i>1</i><i>2</i></Items></Document>')
        assert(data['wpml:updateTime']['#text'] == '123')
        assert(data['@attr'] == '1')
        assert(#data['Items']['i'] == 2)
        local json = serde.obj_to_json(data)
        assert(type(json) == 'string')
        local back = serde.json_to_obj(json)
        assert(back['wpml:updateTime']['#text'] == '123')
        "#,
        )
        .exec()?;
        Ok(())
    }
}
