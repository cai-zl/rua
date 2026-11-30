# rua

用 Rust 编写的 Lua 5.4 脚本运行器，内置一套常用 Lua 模块（缓存、任务调度、MQTT、MySQL、HTTP、文件、地理计算等），开箱即用，无需额外安装。

## 快速开始

```bash
# 构建依赖 vendored Lua 5.4, 首次编译会从 C 源码编译 Lua, 较慢
cargo build

# 运行脚本: rua lua, 所有内置模块可用
cargo run -- lua examples/cache.lua
```

项目模式（cargo/xmake 风格）：清单为项目根的 `rua.lua`，`project.dep` 声明依赖的内置模块（按需加载），`project.task` 声明任务。

```bash
rua new demo        # 生成 demo/rua.lua + demo/src/main.lua
cd demo
rua add http        # 追加 project.dep("http")；不带模块名则列出可选模块
rua run             # 执行任务（无任务名执行 default）；rua ls 列出任务
```

## 模块一览

脚本中通过 `require` 使用。`rua lua` 在启动时全量注册；项目模式下按 `rua.lua` 里的 `project.dep` 声明在首次 `require` 时注册：

| 模块 | 说明 |
|---|---|
| `cache` | 进程内 KV 缓存：get / set / del / has / keys / len / clear |
| `task` | 任务调度：once 用 `run`，loop / delay 用 `start`，支持参数、`repeat_run`、`:stop()` 取消、可选 handler 超时；间隔从上次运行结束起算，handler 慢于间隔也不会背靠背连发 |
| `rt` | 定时执行 `schedule`（返回句柄 `:stop()`，可选超时）、单次执行脚本/函数 `execute`、加载脚本为函数、后台错误钩子 `on_error`、等待 Ctrl+C（`wait_ctrl_c`） |
| `cmd` | 外部进程：`exec`（等待并捕获输出）、`run`（等待并实时透传输出）、`output`（返回 code / stdout / stderr，非零不报错）、`spawn`（后台执行，返回句柄 `pid / wait / kill / exit_code`）；`cmd.new(prog)` 构造器：`arg / args / cwd / env` + `exec / run / spawn / output` |
| `file` | 文件读写删、目录操作 |
| `archive` | tar.gz / zip 读取解包：`read_tar_gz` / `read_zip`，单文件提取与整体解压 |
| `http` | GET / POST(json/form) / multipart 表单 / 通用 request（自定义 method、headers、body）/ 流式下载 |
| `mqtt` | rumqttc 客户端：init（可选 QoS）/ connect / publish / close，消息回调分发，断线自动重连 |
| `mysql` | sqlx 连接池：query / execute / transaction，支持 `?` 参数绑定，防 SQL 注入 |
| `geo` | 地理计算：geodesic 距离、方位角、目的地坐标 |
| `log` | 带本地时间戳的彩色日志：trace / debug / info / warn / error，任意个数、类型参数（table 输出 JSON）；`set_level` / `get_level` 级别过滤；`set_file` 同时追加到文件；`set_time_format` 时间格式（默认 `yyyy-MM-dd HH:mm:ss`）；`log.new(name)` 带前缀、可独立设级别的 logger |
| `serde` | table ↔ JSON、table ↔ XML（`@key` 属性、`#text` 文本、数组为重复元素）：to_json / from_json / to_xml / from_xml |
| `str` | split / trim 系列 / starts_with / ends_with |
| `list` | Lua 列表（1 基索引）：push / pop / get / set / insert / remove / clear / to_table |
| `util` | sleep / uuid / `timestamp_ms` / `now` 本地时间 / 环境变量 get_env / set_env / base64 编解码 / cwd |
| `ext` | Lua 侧注册自定义模块：`ext.register(name, tbl)`；`ext.load(name, path)` / `ext.reload(name)` 从文件加载（文件 return table）；`ext.list / has / unregister`；内置名与重复注册报错 |
| `project` | 项目清单：`project.dep(name)` 声明依赖、`project.task(name, fn, desc?)` 声明任务（配合 `rua new / add / run / ls`） |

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
t:start({ name = "tom" })

-- HTTP 请求
local res = http.post_json("https://example.com/api", { name = "tom" })
if res.status_code == 200 then
    log.info(res.text)
end
```
## 运行语义

- **并发模型**：单 Lua 虚拟机内协作式调度——mqtt 回调、定时任务、`schedule` 共享一个执行通道，一个 handler 里的长同步循环会阻塞其他 Lua 侧工作（Rust 侧 IO 不受影响）。`task.new` 第 4 参数、`rt.schedule` 第 3 参数可设 handler 超时(ms)，超时中断本次执行。
- **后台错误**：默认打印到 stdout；`rt.on_error(function(source, err) ... end)` 可接管 task / schedule / mqtt / cmd 的后台失败。
- **生命周期**：脚本结束（含报错）后自动断开 mqtt、关闭 mysql 连接池并中止后台任务；`rt.wait_ctrl_c()` 用于等待退出信号。
- **信任边界**：rua 完全信任所运行的脚本——`file` / `cmd` / `http` / `mysql` 等模块无沙箱，请勿运行不可信脚本。

## 新增模块

1. 在 `src/module/` 下新建文件，实现 `LuaModule` trait：

```rust
impl LuaModule for MyModule {
    const NAME: &'static str = "my"; // require 名称
    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        // 注册模块表; 需要状态的模块用 Arc<RwLock<..>> 持有并克隆进闭包 (见 cache.rs)
        Ok(())
    }
}
```

2. 在 `src/module/mod.rs` 添加 `mod` 声明，并把类型加入 `BUILTIN` 表。

3. 在 `examples/` 添加用法示例。

### 设计规范（强制）

- **异步优先**：涉及 IO / 网络 / 锁 / sleep / 可能阻塞的函数一律 `create_async_function`；仅纯 CPU、确定瞬时的操作允许 `create_function`（`serde` / `str` / `geo` / `list` / `log` / 构造器 / `util.*`）。
- **UserData 判定**：构造器返回、脚本会持续调用的"句柄"用 userdata + 方法（`task.new` / `list.new` / `http.multipart`）；无状态服务用模块表函数（`mqtt.init` / `file.*`）。
- **后台任务**：所有 `tokio::spawn` 必须登记进 `RuntimeState`，被吞掉的失败必须走 `report_error`；持有资源的模块在 `on_shutdown` 注册清理。
- 完整规则与判定表见 [AGENTS.md](AGENTS.md) 的 *Module Design Rules*。

## 开发

```bash
cargo check    # 类型检查
cargo test     # 单元测试 (内联在各模块文件, 无需外部服务)
cargo clippy   # lint
```

提交信息使用 Conventional Commits，描述用中文，如 `feat(sql): 添加mysql支持`。
