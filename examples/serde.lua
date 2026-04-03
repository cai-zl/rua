local serde = require("serde")

local obj = {}
obj["name"] = "tom"
obj["age"] = 18

local json = serde.obj_to_json(obj)
print(json)
local json_obj = serde.json_to_obj(json)
print(json_obj["name"])
print(json_obj["age"])

local xml = [[
<?xml version="1.0" encoding="UTF-8"?>
<obj>
    <name>tom</name>
    <age>18</age>
</obj>
]]

local xml_obj = serde.xml_to_obj(xml)
print(xml_obj["name"]["#text"])
