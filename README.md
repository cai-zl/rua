# rua

用 Rust 编写的 Lua 5.4 脚本运行器，内置一套常用 Lua 模块（缓存、任务调度、MQTT、MySQL、HTTP、文件、地理计算等），开箱即用，无需额外安装。

## 快速开始

```bash
# 构建依赖 vendored Lua 5.4, 首次编译会从 C 源码编译 Lua, 较慢
cargo build

# 运行脚本: rua lua, default feature (std + rt) 下的内置模块可用
cargo run -- lua examples/rt/task.lua

# 全量构建用 --all-features; 也可按目录裁剪: --features db,mq / archive / http / socket / cache ...
cargo run --all-features -- lua examples/archive/tar.lua
```

项目模式（cargo/xmake 风格）：清单为项目根的 `rua.lua`，`project.dep` 声明依赖的内置模块（按需加载），`project.task` 声明任务，`project.threads(n)` 设置调度器线程数。

```bash
rua new demo        # 生成 demo/rua.lua + demo/main.lua + demo/src/app.lua；--full 生成完整目录（etc/config.toml / src / ext / tests / scripts）
cd demo
rua add http        # 追加 project.dep("http")；不带模块名则列出可选模块
rua run             # 执行任务（无任务名执行 default）；rua ls 列出任务
rua init [--full]   # 已自行建好目录并进入时: 在当前空目录生成同套骨架 (目录非空则拒绝)
```

## 模块一览

脚本中通过 `require` 使用。`rua lua` 在启动时全量注册；项目模式下按 `rua.lua` 里的 `project.dep` 声明在首次 `require` 时注册：

| 模块 | feature | 说明 |
|---|---|---|
| `cache` | `cache` | 进程内 KV 缓存：get / set / del / has / keys / len / clear；set 支持可选 TTL（过期惰性删除）。**推荐优先使用**；需要跨进程共享/持久化时 `cache.use(redis)` 切到 redis，connect / close 也走 cache，调用点不改 |
| `task` | `rt` | 任务调度：once 用 `run`，loop / delay / cron 用 `start`，支持参数、`repeat_run`、`:stop()` 取消、可选 handler 超时；cron 任务支持表达式（5/6 段，按本地时间）；间隔从上次运行结束起算，handler 慢于间隔也不会背靠背连发 |
| `rt` | `rt` | 定时执行 `schedule`（返回句柄 `:stop()`，可选超时）、单次执行脚本/函数 `execute`、加载脚本为函数、后台错误钩子 `on_error`、等待 Ctrl+C（`wait_ctrl_c`）、并发执行 `spawn`（后台执行函数，句柄 `:wait` / `:stop`）、退出前钩子 `on_shutdown`、优雅退出 `exit`（可带退出码）、休眠 `sleep`（毫秒，异步） |
| `cmd` | `std` | 外部进程：`exec`（等待并捕获输出）、`run`（等待并实时透传输出）、`output`（返回 code / stdout / stderr，非零不报错）、`spawn`（后台执行，返回句柄 `pid / wait / kill / exit_code`）；`cmd.new(prog)` 构造器：`arg / args / cwd / env` + `exec / run / spawn / output`；命令为独立 OS 子进程（`CreateProcess`，有自己的 PID，任务管理器单独可见），不经 shell——shell 内建命令（如 Windows `dir`）或 `.bat`/`.cmd` 需自行显式调用 `cmd /c`；脚本结束未退出的子进程会被连带终止 |
| `file` | `std` | 文本与二进制读写（`read_bytes` / `write_bytes`）、元信息 `metadata`、读写删、目录操作 |
| `tar` | `archive` | tar.gz 读取解包：`read_gz(path)` → 句柄 `:len()` / `:files()` / `:read_string(name)` / `:save(name, dest)` / `:extract(dir)`（与 `zip` 句柄同 API） |
| `zip` | `archive` | zip 读取解包：`read(path)` → 句柄 API 与 `tar` 一致；压缩算法支持 store/deflate/bzip2/zstd/lzma（ppmd、xz、deflate64 与加密条目读取时报 `Compression method not supported`） |
| `http` | `http`（umbrella：`http-client` / `http-server` 可各自单独开） | GET（query 参数）/ POST(json/form) / multipart 表单 / 通用 request（自定义 method、query、headers、body）/ 流式下载；响应 `text`（UTF-8）与 `bytes`（二进制安全）；`router()` 按方法+路径注册路由（`r:get("/users/{id}", fn)`，第 3 参数声明式参数校验 `{ params, query, body }`：注册期检查 schema，请求期类型转换 + 约束检查，失败自动 400 JSON，handler 拿到转换后的 req.params / req.query / req.body）；handler 可内联，也可一个 handler 一个文件（文件 `return { method, path, handler, [schema] }`，`r:mount(dir)` 递归挂载、`r:add(route)` 逐个登记，与内联写法混用）；`http.json(data, status?, headers?)` 生成 JSON 响应；`serve` 内嵌 HTTP 服务器（未命中路由回退 `html` 前端目录托管与 SPA index，句柄 `srv:addr()` / `srv:close()`，单个 catch-all handler 旧写法仍可用，接收 webhook）；`r:use(fn)` 中间件 — 洋葱模型 `fn(req, next)`，注册顺序执行，`next(req)` 返回统一响应表，仅包裹已注册路由，只提供机制不含认证/日志等实现；`r:ws(path, { on_connect?, on_message, on_close? })` 注册 WebSocket 路由（仅 GET，非升级请求 426，升级会话的 `ws:send/close` 与 `ws` 模块句柄同 API；待发队列上限 1 MiB，对端停止读取即断开）；`r:proxy(prefix, upstream)` 接口代理（需同时开 `http-client`）— 前缀下全部方法流式转发到上游（`/api/x` → 上游 `/x`，前缀 `""` 为整站；路由表写 `{ path = "/api", proxy = 上游地址 }`，放进 `r:mount` 目录即一个文件一条），请求头（逐跳头与 host 除外）/ 请求体、上游状态码 / 响应头（同名多头原样）/ 响应体全程透传且无 10 MiB 上限，不跟随 3xx，上游失败回 502；后端的 WebSocket 直接透传（浏览器连 `ws://<代理>/api/ws`，握手后为字节隧道，上游一律 HTTP/1.1）；与 `html` 前端托管同端口共存（路由优先于静态文件）；中间件照常包裹（`req.body` 为 nil，改写 `req.headers` 即改上游收到的请求）；响应表 `headers` 的值可为字符串数组（同名多头）；`r:add({ path = "/assets", static = "dist" })` 本地静态目录路由（放进 `r:mount` 文件即一个文件一条；前缀 `""` 为整站，裸前缀与 `/` 回目录的 index.html）：GET/HEAD 按文件返回（content-type 按扩展名，缺文件 404，无 SPA 回落，穿越 `..`/`\`/盘符一律 404），中间件照常包裹 |
| `tcp` | `socket` | TCP 客户端/服务端：`connect(addr, timeout_ms?)` → 连接句柄 `conn:read(n, timeout_ms?)` / `read_line(timeout_ms?)` / `read_exact(n, timeout_ms?)`（超时均可选，超时报错，对端关闭返回 nil）/ `write(data)` / `close()` / `peer_addr()`；`listen(addr, handler)` 后台 accept，`handler(conn)` 每连接一个协程、返回即关闭，句柄 `srv:addr()` / `srv:close()`；handler 报错走 `rt.on_error`（source `tcp`），脚本结束服务随之关闭 |
| `udp` | `socket` | UDP：`bind(addr?)` → `s:send_to(data, addr)` / `s:recvfrom(size?, timeout_ms?)`（返回 `data, 对端地址`，size 默认 65535、更小时截断，超时报错）/ `s:local_addr()` / `s:close()` |
| `ws` | `ws` | WebSocket 客户端：`ws.connect("ws://.." 或 "wss://..", { on_message, on_close? })` → 连接句柄 `conn:send(data, binary?)` / `conn:close(code?, reason?)`；待发超过 1 MiB（对端不读）报 "websocket send queue full" 并断开；`on_message(conn, data, binary)` 必填（`binary` = true 为二进制帧，data 恒为二进制安全字符串），`on_close(conn, code, reason)` 恰好一次；回调报错走 `rt.on_error`（source `ws callback`）；`wss://` 走 rustls + 系统根证书；服务端侧见 `http` 的 `r:ws` |
| `mqtt` | `mq` | rumqttc 客户端：init（可选 QoS / TLS）/ connect / publish（qos / retain 选项）/ subscribe / unsubscribe / close，消息回调分发，断线自动重连（重连后按当前订阅集重新订阅） |
| `mq` | `mq` | 与具体消息中间件无关的入口：`mq.use(require("mqtt"))` 绑定后端后，init / connect / publish / subscribe / unsubscribe / close 与 mqtt 同名同参（绑定后永不回退，close 后 mq.* 直接报错）；mqtt 仍可单独使用 |
| `mysql` | `db` | sqlx 连接池：query / execute / insert（返回 last_insert_id）/ transaction，支持 `?` 参数绑定，防 SQL 注入 |
| `db` | `db` | 与具体数据库无关的入口：`db.use(require("mysql" / "sqlite" / "pgsql"))` 绑定后端后，connect / close / query / execute / insert / transaction 与后端同名同参（绑定后永不回退，close 后 db.* 直接报错） |
| `sqlite` | `db` | sqlx 连接池：与 mysql 同名同参（insert 返回 last_insert_rowid），URL 形如 `sqlite://路径`（`?mode=rwc` 创建）或 `sqlite::memory:`，无需服务 |
| `pgsql` | `db` | sqlx 连接池：与 mysql 同名同参，`?` 占位符内部转 `$1..$n`（字符串参数进 jsonb 等列要显式 `?::jsonb`）；insert 返回 nil，要主键用 `query("insert ... returning id")` |
| `redis` | `redis`（含 `cache`） | redis 客户端：与 `cache` 同名同参的 get / set / del / has / keys / len / clear（值为 JSON 编码，table 也可存），connect(url, prefix?) / close，断线自动重连；可单独使用，也可作为 `cache` 的后端（`cache.use(redis)` 后 `cache.connect/close` 与 redis 同名同参；未连接/断线时报错，不回退本地） |
| `geo` | `std` | 地理计算：geodesic 距离、方位角、目的地坐标 |
| `log` | `std` | 带本地时间戳的彩色日志：trace / debug / info / warn / error，任意个数、类型参数（table 输出 JSON）；`set_level` / `get_level` 级别过滤；`set_file` 同时追加到文件；`set_time_format` 时间格式（默认 `yyyy-MM-dd HH:mm:ss`）；`log.new(name)` 带前缀、可独立设级别的 logger |
| `serde` | `std` | table ↔ JSON / XML / TOML / YAML（XML：`@key` 属性、`#text` 文本、数组为重复元素）：to_json / from_json / to_xml / from_xml / to_toml / from_toml / to_yaml / from_yaml；`is_json / is_toml / is_yaml / is_xml(s)` 校验字符串是否为合法文档（返回 `ok, err?`，非法附解析器错误原因）；`null` 为 JSON null 标记值（不等于 nil） |
| `config` | `std` | 配置文件：`config.load(path, format?)` 按扩展名识别 TOML / YAML（yml）/ INI / JSON，返回 table 并记为当前配置（扩展名识别不出时须显式 format）；`config.get("a.b", default?)` 点分路径取值，缺键返回 default（无则 nil）；由 config-rs 解析，INI 值一律字符串（成对引号去掉、`\\` 为转义、不支持行内注释），TOML datetime 为字符串 |
| `str` | `std` | split / trim 系列 / starts_with / ends_with / contains（纯文本子串） / replace（纯文本替换） |
| `list` | `std` | Lua 列表（1 基索引）：push / pop / get / set / insert / remove / clear / to_table |
| `time` | `std` | 本地时间：`now`（YYYY-MM-DD HH:MM:SS）/ `timestamp_ms` / `format(ms?, fmt?)` / `parse(s, fmt?)`（chrono strftime，fmt 缺省 `%Y-%m-%d %H:%M:%S`；parse 的 fmt 含 %z 时按带时区偏移解析） |
| `env` | `std` | 进程环境：`get(name)` / `set(name, value)`（非法名或值报错）/ `cwd()` |
| `uri` | `std` | URI 解析与构造：`parse(s, base?)` → userdata（scheme / host / port / path / query / fragment / username / password 可读写，`:join` / `:query_table` / `:set_query_table` / `:to_string`）；`encode_query` / `decode_query`（数组 → 重复键，重复键 → 数组）；`encode` / `decode` 组件级 percent 编解码 |
| `base64` | `std` | `encode(s, url_safe?, pad?)` / `decode(s, url_safe?)`，二进制安全，解码兼容带/不带填充 |
| `hex` | `std` | `encode(s)` / `decode(s)`，小写输出，解码大小写均可，二进制安全 |
| `hash` | `std` | md5 / sha1 / sha256 / sha512 / hmac_sha1 / hmac_sha256，小写十六进制输出 |
| `random` | `std` | `bytes(n)` / `int(max)` 或 `int(min, max)`（闭区间均匀）/ `string(n, alphabet?)` / `uuid()`（uuid v4） |
| `path` | `std` | 纯词法路径：join / basename / dirname / extname / normalize / is_abs（原生分隔符，不碰文件系统） |
| `ext` | `rt` | Lua 侧注册自定义模块：`ext.register(name, tbl)`；`ext.load(name, path)` / `ext.reload(name)` 从文件加载（文件 return table）；`ext.list / has / unregister`；内置名与重复注册报错；声明 `ext` 后 `require("<name>")` 按需自动加载 cwd 下 `ext/<name>.lua`（`.` 视作目录分隔，根目录同名文件优先） |
| `project` | 始终 | 项目清单：`project.dep(name)` 声明依赖、`project.task(name, fn, desc?)` 声明任务（配合 `rua new / add / run / ls`） |
| `chan` | `std` | 有界队列：`chan.new(capacity?)`，`:send` / `:recv` / `:close`（跨 handler 的生产者/消费者） |

> feature 即 `src/module/` 下的目录：`std`（默认）、`rt`（默认）、`archive`、`http`、`socket`、`mq`、`cache`、`ws`；`redis` 包含 `cache` 并带入 redis 后端（未开 `redis` 时 `cache.use` 不存在）；`db` 是 mysql + pgsql + sqlite 的 umbrella，三个驱动也可各自单独开（`--features sqlite`）。`http` 是 http-client（reqwest 客户端）+ http-server（axum 服务端）的 umbrella，两者也可各自单独开（`--features http-server`）；只开一半时 `require("http")` 照常可用，另一半的函数为 nil。default = `std` + `rt`，全量用 `--all-features`。未编译进的内置模块被 `require` 时直接报错并提示对应 feature（如 `module `cache` is a built-in module but is not compiled into this build; rebuild with --features cache`）；名字→feature：`tar`/`zip`→`archive`、`tcp`/`udp`→`socket`、`mqtt`→`mq`，其余同名。

各模块完整用法见 [`examples/`](examples/)，按 feature 分目录（`std/` `rt/` `archive/` `http/` `socket/` `mq/` `db/` `cache/` `ws/`，顶层留 feature-less 的 `project.lua`），每个模块一个可执行示例：

```bash
cargo run -- examples/cache/cache.lua
```

> mqtt / mysql / pgsql / redis 示例需要对应的在线服务。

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

- **脚本参数与本地模块**：`rua lua <script> [args...]` 的参数写入全局 `arg`（`arg[0]` 为脚本路径，`arg[1..]` 为命令行参数）；`require` 优先按脚本目录查找，其次 cwd。脚本名（`rua run` 为任务名）之后的参数原样透传，含 `-` 开头的选项；紧随其后的第一个参数若是 `-h`/`--help` 会显示该子命令帮助，需透传时用 `--` 分隔（`rua lua s.lua -- --help`，`--` 本身不传给脚本）。
- **并发模型**：单 Lua 虚拟机内协作式调度——mqtt 回调、定时任务、`schedule` 共享一个执行通道，一个 handler 里的长同步循环会阻塞其他 Lua 侧工作（Rust 侧 IO 不受影响）。`task.new` 第 4 参数、`rt.schedule` 第 3 参数可设 handler 超时(ms)，超时中断本次执行。`rt.spawn(fn, args?)` 把函数放到后台并发执行，句柄 `:wait` 汇总返回值、`:stop` 中止；Lua 执行仍串行，只有 IO 并行。
- **调度器线程**：tokio 运行时默认按逻辑核数创建 worker 线程（Lua 侧串行时它们基本空闲）。`project.threads(n)`（写在 `rua.lua` 任意位置）或裸脚本头部指令 `--@rua threads=n`（第一条代码行之前的注释行）可改：`0` = 逻辑核数（默认），`1` = 单线程调度器，`≥2` = n 个 worker；Lua 执行始终串行，`spawn_blocking` 类工作（archive）不受影响。
- **后台错误**：默认打印到 stdout；`rt.on_error(function(source, err) ... end)` 可接管 task / schedule / spawn / mqtt / cmd 的后台失败。
- **生命周期**：脚本结束（含报错）后自动执行 `rt.on_shutdown` Lua 钩子（注册倒序，此时 mqtt/mysql 仍可用），然后断开 mqtt、关闭 mysql 连接池并中止后台任务（`cmd.spawn` 尚未退出的子进程也会被终止）；`rt.wait_ctrl_c()` 等待退出信号（Unix 下 SIGTERM 同样结束等待）；主动退出用 `rt.exit(code)`，不要用 `os.exit`（会跳过清理）。
- **信任边界**：rua 完全信任所运行的脚本——`file` / `cmd` / `http` / `mysql` 等模块无沙箱，请勿运行不可信脚本。

## 项目开发规范

目录名、文件名一律小写 snake_case（如 `user_profile`），不用 `-`、空格或大写；`rua new <name> --full` / `rua init --full` 生成的骨架就是标准结构。

| 路径 | 用途 | 命名规则 |
|---|---|---|
| `rua.lua` | 项目清单：`project.dep` / `project.task` / `project.threads` | 固定文件名，位于项目根目录；在调度器启动前同步执行，顶层只能调用同步 API |
| `main.lua` | `default` 任务入口 | 固定文件名；`test` 任务入口固定为 `tests/run.lua`；其他任务的入口脚本放根目录，`<task>.lua`（任务名同样 snake_case） |
| `etc/` | 配置文件，`config.load("etc/config.<ext>")` | 按用途命名，扩展名决定格式：`config.toml` / `redis.yaml` |
| `src/` | 业务模块 | `<模块名>.lua`，可分子目录：`src/user/profile.lua` ↔ `require("src.user.profile")` |
| `ext/` | 扩展模块（文件 return table，可跨项目复用） | `<name>.lua` ↔ `require("<name>")`，点视作子目录 |
| `tests/` | 测试 | `test_<被测模块>.lua`（`tests/test_app.lua` ↔ `src/app.lua`），平铺不分子目录 |
| `scripts/` | 一次性脚本，`rua lua scripts/<动作>.lua` | `<动作>.lua`，如 `scripts/clean_cache.lua` |
| `logs/` | 运行日志 | `log.set_file("logs/<name>.log")`（脚手架 `.gitignore` 已忽略） |

Lua 代码沿用 Lua 通行风格，不另定规则：

- 变量、函数 `lower_snake_case`（`user_name`、`fetch_orders`），常量 `UPPER_SNAKE_CASE`（`MAX_RETRY`），不用 camelCase。
- 一律 `local`，不定义全局变量；对外暴露通过模块 table。
- 模块文件返回与文件同名的 table：`local app = {}` … `return app`；公开函数写 `function app.hello()`，私有函数写 `local function helper()`。
- 缩进 4 空格。

## 新增模块

> 目录组织（完整规则见 `AGENTS.md`「Module Layout Rules」）：一个目录 = 一个 feature = 一个模块组；文件名 = require 名，一个文件一个模块，`mod.rs` 只放声明与组内共享 helper、不实现 `LuaModule`。三种形态按「脚本是否要在不改调用点的前提下切换实现」选：门面 + 后端（`cache`/`redis`、`db`/驱动、`mq`/`mqtt`，`facade.use(backend)`）；并列模块（`socket` → `tcp`/`udp`、`archive` → `tar`/`zip`、`std`、`rt`）；单模块多文件（`http`：`http.rs` 是唯一模块，`client.rs`/`server.rs` 只提供 `register`，各挂一个 feature（http-client / http-server，umbrella http））。

1. 在 `src/module/<目录>/` 下新建文件，实现 `LuaModule` trait（目录 = 一个 Cargo feature：`std` / `rt` / `archive` / `http` / `socket` / `mq` / `db` / `cache`）：

```rust
impl LuaModule for MyModule {
    const NAME: &'static str = "my"; // require 名称
    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        // 注册模块表; 需要状态的模块用 Arc<RwLock<..>> 持有并克隆进闭包 (见 cache.rs)
        Ok(())
    }
}
```

2. 该模块的第三方依赖在 `Cargo.toml` 标记 `optional = true`，并挂到目录 feature 上（`xxx = ["dep:yyy", ...]`）。
3. 在 `src/module/mod.rs` 添加带 `#[cfg(feature = "...")]` 的 `use`，类型加入 `BUILTIN` 表（同样带 cfg），名字加入 `ALL`；名字与 feature 不同的（如 `tar`→`archive`）同时在 `MODULE_FEATURE` 补一行（未编译进时的报错提示用）。
4. 在 `examples/<feature>/` 添加用法示例（feature 目录与 `src/module/` 对应）。

### 设计规范（强制）

- **异步优先**：涉及 IO / 网络 / 锁 / sleep / 可能阻塞的函数一律 `create_async_function`；仅纯 CPU、确定瞬时的操作允许 `create_function`（`serde` / `str` / `geo` / `list` / `log` / 构造器 / `time.*` / `env.*`）。
- **UserData 判定**：构造器返回、脚本会持续调用的"句柄"用 userdata + 方法（`task.new` / `list.new` / `http.multipart`）；无状态服务用模块表函数（`mqtt.init` / `file.*`）。
- **后台任务**：所有 `tokio::spawn` 必须登记进 `RuntimeState`，被吞掉的失败必须走 `report_error`；持有资源的模块在 `on_shutdown` 注册清理。
- 完整规则与判定表见 [AGENTS.md](AGENTS.md) 的 *Module Design Rules*。

## 开发

```bash
cargo check                # 类型检查 (default = std + rt)
cargo test                 # 单元测试 (内联在各模块文件, 无需外部服务)
cargo test --all-features  # 全量 feature 下的测试
cargo clippy --all-targets --all-features -- -D warnings  # lint (CI 同样检查)
```

提交信息使用 Conventional Commits，描述用中文，如 `feat(sql): 添加mysql支持`。
