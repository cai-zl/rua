# rua

用 Rust 编写的 Lua 5.4 脚本运行器，内置一套常用 Lua 模块（缓存、任务调度、MQTT、MySQL、HTTP、文件、地理计算等），开箱即用，无需额外安装。

## 快速开始

```bash
# 构建依赖 vendored Lua 5.4, 首次编译会从 C 源码编译 Lua, 较慢
cargo build

# 运行脚本 (唯一参数为脚本路径; 不带参数则只注册模块后退出)
cargo run -- examples/task.lua
```

## 模块一览

脚本中通过 `require` 使用，所有模块均在启动时注册：

| 模块 | 说明 |
|---|---|
| `cache` | 进程内 KV 缓存：get / set / del / has / keys / len / clear |
| `task` | 任务调度：once / loop / delay 任务，支持参数、`repeat_run`、`:stop()` 取消 |
| `runtime` | 定时执行 `schedule`、单次执行脚本/函数 `execute`、加载脚本为函数、等待 Ctrl+C |
| `command` | 外部进程：`exec`（等待并捕获输出）、`spawn`（后台执行） |
| `file` | 文件读写删、目录操作、tar.gz / zip 解包（支持单文件提取与整体解压） |
| `http` | GET / POST(json/form) / multipart 表单 / 通用 request（自定义 method、headers、body）/ 流式下载 |
| `mqtt` | rumqttc 客户端：init / connect / publish / close，消息经 ractor actor 分发 |
| `mysql` | sqlx 连接池：query / execute，支持 `?` 参数绑定，防 SQL 注入 |
| `geo` | 地理计算：geodesic 距离、方位角、目的地坐标 |
| `log` | 带本地时间戳的彩色日志：info / debug / warn / error |
| `serde` | table ↔ JSON、table ↔ XML（`@key` 属性、`#text` 文本、数组为重复元素）：to_json / from_json / to_xml / from_xml |
| `str` | split / trim 系列 / starts_with / ends_with |
| `list` | Lua 列表（1 基索引）：push / pop / get / set / insert / remove / clear / to_table |
| `util` | sleep / uuid / `timestamp_ms` / `now` 本地时间 / 环境变量 env / set_env / base64 编解码 / cwd |
| `ext` | 允许 Lua 侧注册自定义模块表：ext.register(name, tbl) |

各模块完整用法见 [`examples/`](examples/)，每个模块一个可执行示例：

```bash
cargo run -- examples/cache.lua
```

> mqtt / mysql 示例需要对应的在线服务。

## 使用示例

```lua
local task = require("task")
local http = require("http")
local log = require("log")

-- 循环任务: 返回 false 结束
local t = task.new("loop", function(args)
    log.info("pull: " .. args.name)
    return true
end, 1000)
t:run({ name = "tom" })

-- HTTP 请求
local res = http.post_json("https://example.com/api", { name = "tom" })
if res.status_code == 200 then
    log.info(res.text)
end
```
## 新增模块

1. 在 `src/module/` 下新建文件，实现 `LuaModule` trait：

```rust
impl LuaModule for MyModule {
    const NAME: &'static str = "my"; // require 名称
    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        // 注册模块表; 需要全局状态的模块在此自行 Box::leak
        Ok(())
    }
}
```

2. 在 `src/module/mod.rs` 添加 `mod` 声明，并把类型加入 `register_modules!` 列表。

3. 在 `examples/` 添加用法示例。

## 开发

```bash
cargo check    # 类型检查
cargo test     # 单元测试 (内联在各模块文件, 无需外部服务)
cargo clippy   # lint
```

提交信息使用 Conventional Commits，描述用中文，如 `feat(sql): 添加mysql支持`。
