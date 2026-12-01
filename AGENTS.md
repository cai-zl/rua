# Repository Guidelines

## Project Overview

`rua` is a Rust binary that executes Lua 5.4 scripts (`mlua 0.11`, vendored — Lua C sources compiled at build time). It ships 32 built-in Lua modules (`cache`, `task`, `archive`, `mqtt`, `mysql`, `db`, `sqlite`, `pgsql`, `redis`, `http`, `tcp`, `udp`, `file`, `geo`, `chan`, ...) implemented in Rust, so scripts get task scheduling, messaging, SQL, HTTP, and filesystem access out of the box. Modules live in feature directories under `src/module/` (directory = Cargo feature): `std` + `rt` are the `default` features, `archive` / `http` / `socket` / `mq` / `cache` / `db` (mysql+pgsql+sqlite, each driver separately toggleable) are opt-in via `--features`; `--all-features` builds everything.

- Run a script: `cargo run -- lua examples/task.lua` (all built-in modules of the enabled features registered at startup). Project subcommands: `rua new <name>` scaffolds a project, `rua init` scaffolds into the current empty directory, `rua add [<module>]` declares deps, `rua run [<task>] [args...]` runs tasks, `rua ls` lists them; manifest is `rua.lua` (`project.dep` / `project.task`).
- `examples/*.lua` are the executable usage reference and define each module's Lua API contract — when changing a module, keep its example runnable and in sync.

## Architecture & Data Flow

```
rua lua <script> [args...]:  src/main.rs → core::Context::new() → module::register_module(lua) → lua.load(script).exec_async()
rua run/ls:        src/main.rs → project::enter_project() → Context → project registry + lazy preload hooks → lua.load(rua.lua).exec_async()
```

- `Context::new()` (`src/core/context.rs`) leaks a `&'static Lua` via `Box::leak`; all module state can then hold `'static` references. No REPL, one script per run.
- `src/module/mod.rs` defines the `LuaModule` trait:
  - `const NAME: &'static str` — the `require` name, also used in error messages
  - `fn registry(lua: &'static Lua) -> anyhow::Result<()>`
- `BUILTIN` (`src/module/mod.rs`) is the single module table (elements carry `#[cfg(feature = ...)]`; `ALL` lists every module name regardless of features so the contract test can tell "not compiled in" from "unknown"); `register_module` calls each `registry` in order and the first failure aborts startup as `"{NAME} module load error: {e}"`. Project mode registers `project` eagerly and installs `package.preload` hooks so the other modules register on first `require`, gated by `project.dep` declarations.
- Stateful modules (`cache`, `mqtt`, `mysql`) hold state in `Arc<RwLock<..>>`; `registry` builds `Arc::new(Module::new(lua))` and every `create_async_function` closure clones the `Arc` into its future (see `cache.rs`). No module-level `Box::leak` — the only intentional leak is the `&'static Lua` in `Context::new()`. `redis` 的状态同时放进 Lua app_data，`cache.use(redis)` 绑定这份共享状态（cache 不自建连接，锁序 cache 锁 → redis 状态锁；绑定后永不回退本地）；文档与示例对外推荐优先用 `cache`，`redis` 可单独使用。`mqtt` 的状态同样放进 Lua app_data，`mq.use(mqtt)` 绑定（锁序 mq 锁 → mqtt 状态锁，绑定后永不回退）。`mysql` / `sqlite` / `pgsql` 的连接池状态同样放进 app_data，`db.use(后端)` 绑定（锁序 db 锁 → 后端状态锁，绑定后永不回退）；新增数据库 = 新文件实现 `db.rs` 的 `Driver` 钩子（`fetch_all` / `execute` / `row_to_table` 等）+ 调一次 `db::register_backend`。
- Async model: single tokio runtime; Lua-facing functions are `create_async_function`; Rust→Lua callbacks use `call_async`. Background loops are `tokio::spawn` with sleep-based pacing — the interval counts from the end of the previous run, so a handler slower than the interval no longer fires back-to-back; every background task registers its `AbortHandle` in `core::state::RuntimeState` (held in Lua app_data) via `track`/`track_auto`. `RuntimeState` also carries `on_shutdown` resource hooks, the `rt.on_error` handler, and `report_error` for background failures.
- Lifecycle: when the script/task ends (success or error), `Context::finish` runs `RuntimeState::shutdown()` — Lua-side `rt.on_shutdown` hooks run first (reverse registration order, while mqtt/mysql are still usable), then the resource hooks (mqtt disconnect, mysql pool close), then remaining background tasks are aborted. Resource-holding modules register cleanup via `state.on_shutdown(...)`, never relying on Drop.
- mqtt event loop auto-reconnects: connection errors are reported via `report_error` (source `mqtt`) and retried after `RECONNECT_DELAY` (2s); after a reconnect (ConnAck following an error) the current subscription set is re-subscribed, since clean_session drops broker-side subscriptions. `Mqtt.generation` is bumped on connect/close so a closing loop only tears down its own connection; `publish` while disconnected buffers into the rumqttc request queue (10) instead of erroring.
- Concurrency semantics: one Lua VM = cooperative scheduling; all Lua calls serialize through the VM lock, so a long synchronous loop in a handler stalls all timers/mqtt callbacks. `task.new` (4th arg) and `rt.schedule` (3rd arg) accept a per-handler timeout in ms. `rt.spawn(fn, args?)` runs a Lua function in the background; its handle `:wait(timeout_ms?)` joins it, so IO of several calls overlaps while Lua execution still serializes.

## Key Directories

- `src/main.rs` — entry point: subcommand dispatch (`lua`/`new`/`add`/`run`/`ls`); `Context` is created only for `lua`/`run`/`ls`.
- `src/core/` — `context.rs` (Context + Lua lifetime, script/task entry points), `state.rs` (`RuntimeState`), `mod.rs`.
- `src/module/` — `mod.rs` (`LuaModule` trait, `ALL` name list, cfg-gated `BUILTIN` table, `register_module`/`is_builtin`, `testing` helper), `project.rs` (always compiled, no feature), plus one directory per feature: `std/` (base64 chan cmd config file geo hash hex list log path random serde str uri util), `rt/` (ext rt task), `archive/`, `http/` (client server), `socket/` (tcp udp), `mq/` (mq 门面 + mqtt 后端; future message middleware goes here), `db/` (db mysql pgsql sqlite), `cache/` (cache redis).
- `examples/` — one runnable `.lua` per module; loaded by `rt.lua`: `context_script.lua`.
- `foo/foo.tar.gz1` — tar.gz fixture read by `examples/file.lua`.

## Development Commands

```bash
cargo run -- lua examples/task.lua    # run a script (mqtt/mysql examples need live services)
cargo check                           # fast compile gate (default = std + rt)
cargo test                            # all inline tests at default features, no external services
cargo test --all-features             # full-feature test run (contract test covers all 34 examples)
cargo check --tests --no-default-features --features sqlite   # per-feature trim check (also: mysql, pgsql, http, mq, archive, cache, socket)
cargo test module::db::db::test::db_not_bound_test          # single test: module::<目录>::<file>::<testmod>::<fn>
cargo clippy                          # no repo config; defaults apply
cargo fmt                             # defaults apply; run before every commit (see Code Conventions)
```

First build is slow: `mlua` `vendored` compiles Lua 5.4 C sources from scratch (needs a C compiler). Release builds are slow by design (`lto` + `codegen-units = 1`).

## Code Conventions & Common Patterns

- **Adding a Lua module requires all steps** or it won't be visible to scripts:
  1. New file in `src/module/<目录>/` implementing `LuaModule` (directory = one Cargo feature)
  2. Its third-party deps marked `optional = true` in `Cargo.toml` and attached to the directory feature in `[features]`
  3. cfg-gated `use self::...` in `src/module/mod.rs`, type added to the `BUILTIN` table (also cfg-gated), name added to `ALL`
  Then add an `examples/<name>.lua`.
- **对外 API 变更必须同步文档**：任何对外 Lua API 的变更（新增模块/函数/参数、行为或错误语义变化）完成后，必须同步更新 `README.md`（模块一览/说明）和 `skills/rua/SKILL.md`（签名、Gotchas）；文档未同步的 API 变更视同未完成。
- **Naming**: Lua function names are `snake_case`, verbs first (`get/set/read/write/execute`, `read_/write_/create_/remove_`, `to_/from_` for serde). Stateless/service modules use dot-call (`file.read_string`); objects returned by constructors use colon-call (`task.new(...):start()`, `list.new():push()`, archive handles `:save/:extract`). Verb choices are fixed: deletion is `del` for KV (`cache.del`, Redis-style) and `remove*` for filesystem/list (`file.remove_file`, `list:remove`); once tasks execute with `:run()`, loop/delay/cron scheduling starts with `:start()`; blocking waits are `wait_*` (`rt.wait_ctrl_c`); env access pairs as `get_env`/`set_env`.
- **Errors**: user-facing runtime errors are `mlua::Error::RuntimeError` / `anyhow!`, English text (`"index starts at 1"`, `"mqtt already connected"`). Serde failures are `mlua::Error::SerializeError`. Background failures go through `RuntimeState::report_error(source, err)` — calls the `rt.on_error` Lua hook when registered, else falls back to `println!`. No logging crate — plain `println!` fallback only.
- **Comments**: mixed Chinese/English inline; commit messages are Conventional Commits with Chinese descriptions (`feat(sql): 添加mysql支持`).
- **Run `cargo fmt` before committing**: no CI, no pre-commit hook, no `rust-toolchain.toml` pin — nothing enforces formatting on the commit path, so hand-written code carries fmt dirt and each round that runs fmt produces a format-only diff (e.g. `#[cfg]`-gated `use` lines reorder import groups; long one-liners get block-wrapped). End every round of edits with `cargo fmt`, or at least `cargo fmt --check`.
- **Keep `[profile.release]` size-tuned** (`opt-level = "z"`, `strip`, `lto = true`, `codegen-units = 1`, `panic = "abort"`) — do not undo it.
- Userdata types must call `lua.register_userdata_type::<T>(...)` before being exposed (task handles, lists, points, archive handles, http form data).

## Module Design Rules (mandatory)

Priority order: async first; UserData-vs-table second; sync is the exception that must justify itself.

**1. Async is the default.** Anything that can block — network, filesystem, contended locks, `sleep`, child processes, more-than-a-few-ms CPU — must be `lua.create_async_function` / `add_async_method[_mut]`. Only pure-CPU, guaranteed-instant work may use `lua.create_function` (sanctioned sync set: `serde`, `str`, `geo`, `list`, `log`, `base64`, `hex`, `hash`, `uri`, `random`, `path`, constructors, `util.*`, `rt.load_func`, `ext.register`, `cmd.spawn`). Rationale: the Lua VM is cooperatively scheduled — one blocking sync call stalls every timer and mqtt callback. When in doubt, make it async.

- Multi-ms or unbounded work additionally runs inside `tokio::task::spawn_blocking` (pattern: `off_thread` in `archive.rs`).
- Filesystem stats are async too (`tokio::fs::metadata`/`try_exists`) — see `file.is_file`/`is_dir`/`exists`.

**2. UserData for stateful handles; plain table functions for services.** If a constructor returns something the script keeps calling, that is a userdata type with methods: resources (`archive.read_zip` → `:extract`), builders (`http.multipart`), collections (`list.new`), value objects with fields (`geo.point`), cancellable jobs (`task.new` → `:run/:start/:stop`), exclusive connections (`mysql.transaction` → `conn`). Stateless or process-global-owned modules expose plain functions on the module table (`mqtt.init`, `file.read_string`, `cache.set`). Constructors stay sync and return the userdata; IO/resource methods follow rule 1; in-memory userdata methods may stay sync (`list:push`, `task:stop`).

**3. Every `tokio::spawn` registers into `RuntimeState`** — `track(name, ..)` when a reconnect replaces the old task, `track_auto(..)` otherwise — and every swallowed failure goes through `RuntimeState::report_error`, never a bare `println!`. Resource-holding modules register cleanup via `RuntimeState::on_shutdown`.

**4. Optional Lua args are trailing `Option<T>`** (mlua fills missing values with nil); new parameters are append-only, never reorder or rename.

| Situation | Form | Examples |
|---|---|---|
| IO / network / lock / sleep | `create_async_function` | `http.get`, `file.read_string`, `cache.set`, `mqtt.publish` |
| Long CPU / archive / big file | async + `spawn_blocking` | `archive` handles (`off_thread`) |
| Pure CPU, instant | `create_function` | `serde.to_json`, `str.trim`, `geo.distance`, `util.uuid` |
| Script keeps calling the result | userdata type + methods | `task.new`, `list.new`, `http.multipart`, `mysql.transaction` |
| Stateless service / module-owned state | module table functions | `mqtt.init`, `file.*`, `cache.*` |
| Background work | `tokio::spawn` + `track`/`track_auto` + `report_error` | `task.rs::spawn_task`, `rt.rs::schedule` |
| Resource cleanup | `RuntimeState::on_shutdown` | `mqtt.rs`, `mysql.rs`, `db.rs::register_backend` |

Two deliberate shapes to keep (do not "fix" them): `util` is an intentional grab-bag (time/env/uuid/process) — splitting it fragments the script API; `cache` is process-local KV, sugar over a Lua table with a uniform async entry point — it is not cross-process.

## Important Files

- `src/main.rs` — entry point
- `src/core/context.rs` — Lua creation/leak + script/task execution
- `src/module/mod.rs` — `LuaModule` trait, `ALL`, cfg-gated `BUILTIN` table; BUILTIN order: `CacheModule, MqttModule, MySqlModule, DbModule, PgSqlModule, SqliteModule, RedisModule, SerdeModule, ConfigModule, UtilModule, LogModule, TaskModule, ListModule, RtModule, ExtModule, StrModule, CmdModule, GeoModule, FileModule, ArchiveModule, HttpModule, TcpModule, UdpModule, ProjectModule, ChanModule, Base64Module, HashModule, HexModule, PathModule, RandomModule, UriModule`
- `Cargo.toml` — `[features]` (directory features + optional deps) + release profile
- `README.md` — purpose and module list (Chinese)
- `examples/*.lua` — per-module API reference

## Runtime/Tooling Preferences

- Rust edition 2024; recent toolchain required. No `rust-toolchain.toml` pin, no `.cargo/config.toml`, no `build.rs`, no CI.
- `Cargo.lock` is committed; keep it updated with dependency changes.
- Windows/macOS/Linux all buildable; tests use `std::env::temp_dir()` for file I/O.

## Testing & QA

- Tests are inline `#[cfg(test)]` modules in: `mod.rs` (`all_names_cover_builtin`: `ALL` ⊇ `BUILTIN`, full-feature equality), `archive/archive.rs`, `cache/cache.rs`, `cache/redis.rs` (offline error paths + JSON codec), `mq/mqtt.rs` (offline error paths + fake-broker reconnect), `mq/mq.rs` (mq 未绑定/绑定校验离线错误), `db/db.rs` (三驱动参数绑定 + db 离线错误, split per driver feature), `db/mysql.rs`, `db/pgsql.rs` (`?` 占位符转换 / `pgsql://` url 改写), `db/sqlite.rs`, `http/client.rs` (offline error paths), `http/server.rs` (loopback serve test), `project.rs`, `rt/ext.rs`, `rt/rt.rs` (offline error paths), `rt/task.rs`, `socket/tcp.rs` (echo loopback + error paths), `socket/udp.rs` (loopback), `std/chan.rs`, `std/cmd.rs`, `std/list.rs`, `std/log.rs`, `std/serde.rs`, `std/config.rs`, `std/str.rs`, `std/util.rs`, `std/base64.rs`, `std/hash.rs`, `std/hex.rs`, `std/path.rs`, `std/random.rs`, `std/uri.rs`. All self-contained; none needs a live service. Use `crate::module::testing::lua_with::<XModule>()` for module unit tests. Test path is `module::<目录>::<文件>::<testmod>::<fn>`. Cross-feature tests (e.g. mqtt↔rt, task↔util, project lazy-require) carry `#[cfg(feature)]` so trimmed builds compile. `src/contract_tests.rs` compile-checks every `examples/*.lua` and asserts its `require` names are registered modules, skipping examples whose built-in modules are not compiled into the current build (name in `ALL` but not `BUILTIN`) — update examples whenever a module API changes.
- No `tests/` integration dir, no `[dev-dependencies]` (tests reuse regular deps).
- Pattern in tests: `let lua = crate::module::testing::lua_with::<XModule>();` then execute Lua strings via the shared instance.
- `std/geo.rs` has no tests (geodesic math would need reference values; the rest of the module is a thin wrapper).

# Discuss Before Diverging

- **Hard circuit breaker on reasoning & scouting**: When a request leaves ≥ 2 plausible product, scope, or architectural interpretations:
  1. **Stop simulating branches in `<thought>`**: State each plausible fork and its core trade-off in 1 sentence — do NOT mentally design implementation details, edge cases, or speculative refactors for unchosen paths.
  2. **Cap pre-alignment scouting to 1 pass**: Run at most ≤ 3 direct file reads or 1 parallel read-only subagent batch (`research` / `Explore`) to verify codebase facts before asking. *(Full parallel scouting for unambiguous tasks remains unrestricted.)*
  3. **Zero unrequested scope**: Never invent hypothetical future requirements or bundle "while we're here" cleanups.
- **Single-turn check-in (overrides `superpowers:brainstorming` multi-turn/no-menu rule)**: Unless the user explicitly asks for open brainstorming or an interactive design interview (e.g., `/grill-me`), share known codebase facts in 2–3 sentences and resolve ambiguity in **one** check-in (merging any model or execution-mode recommendation into the same check-in):
  - **Finite choices (approaches, scope boundary, execution mode)**: Call the structured question tool (`ask_question` / `AskUserQuestion` / `AskQuestion`) with 2–4 concrete options, `(Recommended)` first.
  - **Open intent ("what goal do you want?")**: Ask 1 concise plain-text question without steering options.
