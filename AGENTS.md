# AGENTS.md

## What this repo is

`rua` is a Rust binary that executes Lua 5.4 scripts (`mlua`, vendored). Lua modules (`cache`, `task`, `mqtt`, `mysql`, `http`, `file`, `geo`, ...) are implemented in Rust and registered into the Lua runtime.

- Run a script: `cargo run -- examples/task.lua` (single CLI arg = script path; no args = register modules and exit).
- `examples/*.lua` are the executable usage reference and show each module's Lua API. Some examples (mqtt, mysql) need a live service to actually run.

## Architecture

Flow: `src/main.rs` → `core::Context::new()` (leaks a `&'static Lua` via `Box::leak`) → `module::register_module(lua)` → executes the script with `exec_async`.

Adding a Lua module requires **all three** steps or it won't be visible to scripts:

1. New file in `src/module/` implementing one of the traits in `src/module/mod.rs`:
   - `StatelessModule` — `fn registry(lua: &Lua)` (no captured state, e.g. `task`)
   - `StatefulModule` — method on `&self`
   - `StaticStatefulModule` — `fn registry(&'static self, lua: &Lua)`; struct must be `Box::leak`-ed in `register_module` (e.g. `cache`, `mqtt`, `mysql`)
2. Add `mod` declaration in `src/module/mod.rs` and re-export in `src/module/prelude.rs`.
3. Call `<Module>::registry(&lua)` inside `register_module` in `src/module/mod.rs` (order there is registration order only).

## Verification

- `cargo check` / `cargo test` — tests are inline `#[cfg(test)]` in module files (`file.rs`, `task.rs`, `serde.rs`, `vector.rs`, `log.rs`); none need external services.
- Single test: `cargo test module::file::tests::<name>`.
- First build is slow: `mlua` vendored feature compiles Lua C sources from scratch.
- Rust edition 2024; toolchain must be recent.

## Conventions

- Commit messages: Conventional Commits with Chinese descriptions, e.g. `feat(sql): 添加mysql支持`.
- Error messages surfaced to Lua/Rust are English (deliberately changed from Chinese).
- User-facing runtime errors use `mlua::Error::RuntimeError` / `anyhow!`; no logging crate (plain `println!`).
- `[profile.release]` is tuned for size (`opt-level = "z"`, `strip`, `lto`) — keep it that way.
