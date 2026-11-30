---
name: rua
description: >
  Building and running scripted projects with the `rua` runtime — a single
  self-contained Lua 5.4 binary with 16 built-in modules (file/archive, http,
  mysql, mqtt, task scheduling, json/xml, ...). Nothing else to install:
  write .lua files and run them with the binary. Use when developing an
  automation tool, daemon, or batch job as a rua project, or writing any
  .lua that runs on rua.
argument-hint: "[project/]main.lua"
---

# Building projects with rua

`rua` is one self-contained binary: Lua 5.4 plus 16 built-in modules
(filesystem, archive, HTTP, MySQL, MQTT, task scheduling, JSON/XML, geo,
logging) compiled in. Assume `rua` is already installed and on `PATH`
(otherwise substitute the full path to the binary in the commands below).

## Project layout (verified pattern)

```
myproject/
  main.lua            entry point
  lib.lua             local module (or lib/*.lua)
```

- Run **from the project directory**: `rua main.lua` — script paths and
  `require` are resolved against the process cwd, and `.\?.lua` is already in
  the default `package.path`, so `require("lib")` works out of the box.
- Subdirectory modules: extend the path at the top of the entry file:
  ```lua
  package.path = "./app/?.lua;" .. package.path
  local extra = require("extra")
  ```
- `dofile`/`loadfile` and `runtime.execute`/`runtime.load_func` also load
  local `.lua` files by path (cwd-relative).
- `main.lua` typically: wire up tasks, then block with `runtime.wait_ctrl_c()`.

## Running & debugging

```bash
rua main.lua
```

- Exactly one CLI arg = the script. Extra args are rejected; no args =
  register modules and exit (smoke test).
- `print()` goes to stdout; a script error prints a Lua error and exits 1 —
  check the exit code to detect failure.
- Prefer `log.info/warn/error` over bare `print` for anything you might grep
  later (timestamped, leveled).
- Background failures are invisible by default — register
  `runtime.on_error(function(source, err) log.error(source .. ": " .. err) end)`.

## Conventions (misuse fails fast with a pointed error)

- **once tasks `:run()`, loop/delay tasks `:start()`**; `:repeat_run(n)` is
  delay-only; `:stop()` cancels.
- **Deletion verbs**: KV `cache.del`; filesystem/list `remove*`.
- **Env pairs** `util.get_env` / `util.set_env`; exit-wait is
  `runtime.wait_ctrl_c()`.
- **`len` means count** everywhere (cache/list `len`, archive `:len` — entry
  count, never bytes).
- **Return contract in loops**: handler returning `false` ends the loop;
  `true`/`nil` continues; a raised error is reported and the loop continues.
- **No sandbox**: the script is fully trusted — file/command/http/mysql are
  unrestricted. Only run scripts you wrote or reviewed.

## Module capabilities (exact signatures)

```lua
local cache = require("cache")
cache.set(k, v)         -- v may be any Lua value incl. tables
cache.get(k)            -- value or nil
cache.del(k) cache.has(k) cache.keys() cache.len() cache.clear()

local task = require("task")
local t = task.new("once"|"loop"|"delay", handler, interval_ms?, timeout_ms?)
-- handler(args) -> true continues loop, false ends; timeout_ms: loop/delay only
t:run()                 -- once: execute immediately
t:start(args?)          -- loop/delay: start background scheduling
t:repeat_run(n, args?)  -- delay only: run n times
t:stop()                -- abort background loop

local runtime = require("runtime")
runtime.schedule(fn_or_script_path, interval_ms, timeout_ms?)  -- -> handle :stop()
runtime.execute(fn_or_script_path)      -- run once (paths are cwd-relative)
runtime.load_func("./script.lua")       -- script must `return function(...)`
runtime.on_error(handler)               -- handler(source, err)
runtime.wait_ctrl_c()

local file = require("file")
file.write_string(p, s) file.append_string(p, s) file.read_string(p)
file.exists(p) file.is_file(p) file.is_dir(p)    -- false if missing
file.create_dir(p) file.create_dir_all(p)        -- no-op if exists
file.remove_file(p) file.remove_dir(p) file.remove_dir_all(p)  -- remove_dir: empty only
file.read_dir(p) file.copy(from, to) file.rename(from, to)

local archive = require("archive")
local a = archive.read_tar_gz(p)   -- or archive.read_zip(p)
a:len() a:files()                  -- len = entry count
a:read_string(name) a:save(name, dest_path) a:extract(dir)

local http = require("http")
http.get(url)
http.post_json(url, tbl) http.post_form(url, tbl)
http.request{ url=..., method="GET", headers={..}, body="str"|tbl, timeout_ms=... }
local f = http.multipart(); f:text(k, v); f:file(k, path); f:send(url)
http.download(url, dest)                     -- streams to file
-- response: { status_code, status_msg, text, headers = { name = {v1, v2} } }

local mqtt = require("mqtt")
mqtt.init(id, host, port, username?, password?, qos?)  -- qos 0/1/2, default 0
mqtt.connect(topics, function(topic, payload) end)     -- payload is UTF-8 text
mqtt.publish(topic, payload) mqtt.close()

local mysql = require("mysql")
mysql.connect(url)                       -- mysql://user:pass@host:3306/db
mysql.query(sql, ...params)              -- -> { {col=val,...}, ... } or nil
mysql.execute(sql, ...params)            -- -> rows_affected
mysql.transaction(function(conn)         -- exclusive conn; false rolls back
    conn.query(sql, ...params) conn.execute(sql, ...params)
    return true                          -- commit; false -> rollback; error -> rollback+raise
end)

local serde = require("serde")
serde.to_json(t) serde.from_json(s)
serde.to_xml(name, t) serde.from_xml(s)  -- @key = attribute, #text = text, arrays = repeated tags

local str = require("str")
str.split(s, pat) str.trim(s) str.trim_start(s) str.trim_end(s)
str.starts_with(s, prefix) str.ends_with(s, suffix)

local list = require("list")
local l = list.new()                     -- 1-based; also callable: list()
l:push(v) l:pop() l:get(i) l:set(i, v) l:insert(i, v) l:remove(i)
l:len() l:clear() l:to_table()

local geo = require("geo")
local p = geo.point(x, y)                -- p.x / p.y readable and writable
geo.distance(a, b) geo.bearing(a, b) geo.destination(a, bearing, dist)

local log = require("log")
log.info(msg) log.debug(msg) log.warn(msg) log.error(msg)

local util = require("util")
util.sleep(ms) util.uuid() util.timestamp_ms() util.now()   -- "YYYY-MM-DD HH:MM:SS"
util.get_env(name) util.set_env(name, value)
util.base64_encode(s) util.base64_decode(s) util.cwd()

local ext = require("ext")
ext.register(name, tbl)                  -- register a Lua table as require-able module
```

## Gotchas

- **mqtt**: payload is UTF-8 text — non-UTF-8 bytes become U+FFFD. `init`
  must run before `connect`; after a broker disconnect the state auto-clears
  and `publish` raises "mqtt not connected" (re-`connect`, no re-`init`).
- **mysql**: DECIMAL columns return **strings** (exact precision); NULL
  timestamp/date/time columns omit the key; parameters bind only
  nil/bool/integer/number/string.
- **task/schedule handlers**: avoid long synchronous loops — the Lua VM is
  cooperatively scheduled, one blocking handler stalls all timers and mqtt
  callbacks. Set `timeout_ms` so runaway handlers get interrupted.
- **http**: responses buffer up to 10 MB; larger bodies error (use
  `http.download` for files). Per-request timeout via `timeout_ms`.
- **archive**: `:len()`/`:files()`/`:save()`/`:read_string()` re-scan the
  archive per call — fine for a few members, O(n²) over a big package (use
  `:extract` once instead).
- **No REPL**: one script per process. Structure projects as `main.lua` +
  required modules and re-run to iterate.

## Sources of truth

The rua repo's `examples/<module>.lua` are runnable references per module;
implementations live in `src/module/<name>.rs`; Rust-side design rules in
`AGENTS.md`. When a script behaves differently from this reference, read the
matching module source.
