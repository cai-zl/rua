-- config: config.load(path, format?) 按扩展名识别 toml / yaml(yml) / ini / json, 返回 table 并记为当前配置
-- config.get("a.b", default?) 按点分路径取值, 缺键返回 default (无则 nil); 未 load 前 get 报错
local config = require("config")
local file = require("file")
local util = require("util")

local dir = util.get_env("TEMP") or util.get_env("TMPDIR") or "/tmp"
local function write(name, text)
    local path = dir .. "/rua_config_" .. name
    file.write_string(path, text)
    return path
end

local toml = write("demo.toml", "name = 'tom'\n[server]\nhost = 'localhost'\nport = 8080\n")
local yaml = write("demo.yaml", "name: yaml\nserver:\n\tport: 8081\n") -- 故意写错 (tab 缩进), 看解析报错
local ini = write("demo.ini", "; comment\nname = ini\n[server]\nport = 8082\n")
local json = write("demo.json", '{"name": "json", "server": {"port": 8083}}')

-- 格式随扩展名; load 返回 table, 之后 config.get 按点分路径取值
local cfg = config.load(toml)
print(cfg.name, config.get("server.host"), config.get("server.port"))
print(config.get("server.timeout", 30)) -- 缺省值
local ok, err = pcall(config.load, yaml)
print(ok, err) -- false + yaml 解析错误
print(config.load(ini).name, config.get("server.port"), type(config.get("server.port"))) -- INI 值一律字符串
print(config.load(json).name, config.get("server.port"))

for _, path in ipairs({ toml, yaml, ini, json }) do
    file.remove_file(path)
end
