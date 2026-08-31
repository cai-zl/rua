local serde = require("serde")

local obj = {}
obj["name"] = "tom"
obj["age"] = 18

local json = serde.to_json(obj)
print(json)
local json_obj = serde.from_json(json)
print(json_obj["name"])
print(json_obj["age"])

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
