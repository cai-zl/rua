# AGENTS.md

## What this repo is

`rua` is a Rust binary that executes Lua 5.4 scripts (`mlua`, vendored). Lua modules (`cache`, `task`, `mqtt`, `mysql`, `http`, `file`, `geo`, ...) are implemented in Rust and registered into the Lua runtime.

- Run a script: `cargo run -- examples/task.lua` (single CLI arg = script path; no args = register modules and exit).
- `examples/*.lua` are the executable usage reference and show each module's Lua API. Some examples (mqtt, mysql) need a live service to actually run.

## Architecture

Flow: `src/main.rs` → `core::Context::new()` (leaks a `&'static Lua` via `Box::leak`) → `module::register_module(lua)` → executes the script with `exec_async`.

Adding a Lua module requires **both** steps or it won't be visible to scripts:

1. New file in `src/module/` implementing the `LuaModule` trait (`src/module/mod.rs`):
   - `const NAME: &'static str` — the `require` name, used in error messages
   - `fn registry(lua: &'static Lua)` — registers the module table; modules needing global state (`cache`, `mqtt`, `mysql`) `Box::leak` themselves inside and delegate to an inherent `register(&'static self, ...)` method
2. Add `mod` declaration in `src/module/mod.rs` (with the `use self::{...}` import) and add the type to the `register_modules!` list in `register_module`.

## Verification

- `cargo check` / `cargo test` — tests are inline `#[cfg(test)]` in module files (`file.rs`, `task.rs`, `serde.rs`, `list.rs`, `log.rs`, `str.rs`, `cache.rs`, `util.rs`); none need external services.
- Single test: `cargo test module::file::tests::<name>`.
- First build is slow: `mlua` vendored feature compiles Lua C sources from scratch.
- Rust edition 2024; toolchain must be recent.

## Conventions

- Commit messages: Conventional Commits with Chinese descriptions, e.g. `feat(sql): 添加mysql支持`.
- Error messages surfaced to Lua/Rust are English (deliberately changed from Chinese).
- User-facing runtime errors use `mlua::Error::RuntimeError` / `anyhow!`; no logging crate (plain `println!`).
- `[profile.release]` is tuned for size (`opt-level = "z"`, `strip`, `lto`) — keep it that way.
