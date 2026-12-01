local serde = require("serde")

local obj = {}
obj["name"] = "tom"
obj["age"] = 18

local json = serde.to_json(obj)
print(json)
local json_obj = serde.from_json(json)
print(json_obj["name"])
print(json_obj["age"])

-- JSON null 解码为 serde.null (不等于 nil), 比较用 == serde.null
print(serde.from_json('{"a":null}').a == serde.null)

-- is_json / is_toml / is_yaml / is_xml 校验字符串是否为合法文档: 返回 ok, 非法时附解析器错误原因 (assert 友好)
print(serde.is_json('{"a": 1}'))
print(serde.is_json('{"a": }'))
print(serde.is_toml('a = 1'), serde.is_yaml('a: 1'), serde.is_xml('<a/>'))

local xml = [[
<?xml version="1.0" encoding="UTF-8"?>
<obj>
    <name>tom</name>
    <age>18</age>
</obj>
]]

local xml_obj = serde.from_xml(xml)
print(xml_obj["name"]["#text"])

-- table转xml, @开头为属性, #text为文本, 数组table为重复元素
local xml_str = serde.to_xml("person", { name = "tom", age = 18 })
print(xml_str)

-- table ↔ TOML / YAML; TOML 不支持 null 与 datetime
print(serde.to_toml({ name = "tom", age = 18 }))
print(serde.to_yaml({ name = "tom", tags = { "a", "b" } }))
print(serde.from_toml("name = 'tom'").name)
print(serde.from_yaml("- a\n- b\n")[2])
