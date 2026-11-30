---
name: rua
description: >
  Building and running scripted projects with the `rua` runtime — a single
  self-contained Lua 5.4 binary with 17 built-in modules (file/archive, http,
  mysql, mqtt, task scheduling, json/xml, ...) plus cargo-style project
  tasks (`rua new/run/add/ls`, manifest `rua.lua`). Nothing else to install:
  write .lua files and run them with the binary. Use when developing an
  automation tool, daemon, or batch job as a rua project, or writing any
  .lua that runs on rua.
argument-hint: "[lua <script.lua> | run <task>] "
---

# Building projects with rua

`rua` is one self-contained binary: Lua 5.4 plus 17 built-in modules
(filesystem, archive, HTTP, MySQL, MQTT, task scheduling, JSON/XML, geo,
logging) compiled in. Assume `rua` is already installed and on `PATH`
(otherwise substitute the full path to the binary in the commands below).

## Subcommands

```
rua lua <script.lua>          run a script; all built-in modules registered at startup
rua new <name>                scaffold <name>/rua.lua + <name>/src/main.lua
rua add [<module>]            append project.dep("<module>") to rua.lua; no name: list modules
rua run [<task>] [args...]    run a task from rua.lua (no task name: task `default`)
rua ls                        list tasks (definition order)
```

- The old bare entry is gone: `rua myscript.lua` errors with
  `unknown command`; scripts always go through `rua lua`.
- `rua run`/`rua ls`/`rua add` walk up from the cwd to find `rua.lua` and
  switch the cwd to the project root — task-relative paths resolve against
  the manifest directory (like `make -C`).
- Errors exit 1 via `Error: ...` on stderr; `rua` with no args prints usage
  and exits 0.

## Project layout (verified pattern)

```
myproject/
  rua.lua             manifest: project.dep + project.task
  src/main.lua        default task's entry script
```

A scaffolded `rua.lua`:

```lua
local project = require("project")
project.dep("log")
project.dep("rt")
local rt = require("rt")

project.task("default", function(args)
    return rt.execute("src/main.lua")
end, "运行 src/main.lua")
```

- **Dependencies**: `project.dep(name)` declares a built-in module; it must
  appear before the matching `require` (built-ins load lazily on first
  `require`). Undeclared built-in requires fail with
  ``module `x` is not declared; add project.dep("x") to rua.lua``. The
  `project` module itself needs no declaration. Duplicate declarations are
  ignored. Requires of non-builtin names (local files like `./lib.lua` via
  the default `package.path`) bypass the gate.
- **Tasks**: `project.task(name, fn, desc?)` — `fn(args)` receives the
  args after the task name as a 1-based array (`rua run build --release` →
  `args[1] == "--release"`). Later definitions override same-name tasks and
  keep the original position; return values are ignored. `rua run` with no
  task name runs `default`.
- Local modules still work as before: `require("./lib")` from `main.lua`,
  `dofile`/`loadfile`, and `rt.execute`/`rt.load_func` load by
  cwd-relative path.

## Running & debugging

```bash
rua lua main.lua       # ad-hoc script, all modules available
rua run                # project default task (cwd anywhere inside the project)
```

- A script/task error prints a Lua error and exits 1 — check the exit code
  to detect failure.
- Prefer `log.info/warn/error` over bare `print` for anything you might grep
  later (timestamped, leveled).
- Background failures are invisible by default — register
  `rt.on_error(function(source, err) log.error(source .. ": " .. err) end)`.

## Conventions (misuse fails fast with a pointed error)

- **once tasks `:run()`, loop/delay tasks `:start()`**; `:repeat_run(n)` is
  delay-only; `:stop()` cancels.
- **Deletion verbs**: KV `cache.del`; filesystem/list `remove*`.
- **Env pairs** `util.get_env` / `util.set_env`; exit-wait is
  `rt.wait_ctrl_c()`.
- **`len` means count** everywhere (cache/list `len`, archive `:len` — entry
  count, never bytes).
- **Return contract in loops**: handler returning `false` ends the loop;
  `true`/`nil` continues; a raised error is reported and the loop continues.
- **No sandbox**: the script is fully trusted — file/cmd/http/mysql are
  unrestricted. Only run scripts you wrote or reviewed.

## Module capabilities (exact signatures)

```lua
local project = require("project")
project.dep(name)                       -- declare a built-in dep (before require!)
project.task(name, fn, desc?)           -- fn(args); `default` runs on bare `rua run`

local cmd = require("cmd")
cmd.exec(prog, ...args)                 -- wait, return trimmed stdout; nonzero exit raises
cmd.run(prog, ...args)                  -- wait, output streams live to the terminal; nonzero exit raises
cmd.output(prog, ...args)               -- wait, -> { code, stdout, stderr }; never raises on exit code
cmd.spawn(prog, inherit_out, ...args)   -- background -> handle; inherit_out=false silences
local c = cmd.new(prog)                 -- builder, setters return self (chainable)
c:arg(s) c:args({...}) c:cwd(path) c:env({ K = "v" })   -- env merges into the current environment
c:exec() c:run() c:output()             -- same semantics as the module functions above
local h = c:spawn(inherit_out?)         -- default true
h:pid()                                 -- number or nil
h:wait(timeout_ms?)                     -- exit code (never raises on exit code); raises on timeout
h:exit_code()                           -- nil while running
h:kill()                                -- no-op if already exited

local cache = require("cache")
cache.set(k, v)         -- v may be any Lua value incl. tables
cache.get(k)            -- value or nil
cache.del(k) cache.has(k) cache.keys() cache.len() cache.clear()

local task = require("task")
local t = task.new("once"|"loop"|"delay", handler, interval_ms?, timeout_ms?)
-- handler(args) -> true continues loop, false ends; timeout_ms: loop/delay only
-- loop runs immediately, delay waits one interval; next run = previous end + interval
t:run()                 -- once: execute immediately
t:start(args?)          -- loop/delay: start background scheduling
t:repeat_run(n, args?)  -- delay only: run n times
t:stop()                -- abort background loop

local rt = require("rt")
rt.schedule(fn_or_script_path, interval_ms, timeout_ms?)  -- -> handle :stop()
rt.execute(fn_or_script_path)      -- run once (paths are cwd-relative; other types raise)
rt.load_func("./script.lua")       -- script must `return function(...)`
rt.on_error(handler)               -- handler(source, err)
rt.wait_ctrl_c()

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
-- response: { status_code, status_msg, text, headers = { lowercase_name = {v1, v2} } }

local mqtt = require("mqtt")
mqtt.init(id, host, port, username?, password?, qos?)  -- qos 0/1/2, default 0
mqtt.connect(topics, function(topic, payload) end)     -- payload is UTF-8 text
                                                       -- auto-reconnects (2s); failures reported via rt.on_error
mqtt.publish(topic, payload) mqtt.close()               -- publish buffers while reconnecting; raises after close()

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
log.trace(...) log.debug(...) log.info(...) log.warn(...) log.error(...)
                            -- any number of args of any type; space-joined; tables as JSON
log.set_level("warn")       -- filter below threshold (default "trace" = log everything)
log.get_level()             -- -> "trace"|"debug"|"info"|"warn"|"error"
log.set_file("run.log")     -- also append uncolored lines to a file (append mode); nil closes
log.set_time_format(fmt)    -- chrono strftime, default "%Y-%m-%d %H:%M:%S"; nil resets
local l = log.new("http")   -- named logger: "[http]" prefix on lines
l:info(...)                 -- same five level methods
l:set_level("error")        -- per-logger threshold; nil follows the global level

local util = require("util")
util.sleep(ms) util.uuid() util.timestamp_ms() util.now()   -- "YYYY-MM-DD HH:MM:SS"
util.get_env(name) util.set_env(name, value)  -- set_env raises on invalid name/value (empty, '=', NUL)
util.base64_encode(s) util.base64_decode(s) util.cwd()

local ext = require("ext")
ext.register(name, tbl)                  -- register a Lua table as require-able module
ext.load(name, path) ext.reload(name)    -- file must `return table`; path is cwd-relative
ext.list() ext.has(name) ext.unregister(name)   -- built-in names and duplicates raise
```

## Gotchas

- **project mode**: `project.dep` must precede the matching `require` —
  the module registers at first require, not at startup. `rua run/ls/add`
  re-root the cwd at `rua.lua`; `rua lua` keeps the caller's cwd.
- **mqtt**: payload is UTF-8 text — non-UTF-8 bytes become U+FFFD. `init`
  must run before `connect`. The event loop auto-reconnects every 2s:
  connection failures go to `rt.on_error` (source "mqtt") and `publish`
  buffers (10-deep) until the reconnect; `connect` topics are
  re-subscribed automatically. `mqtt.close()` is the manual way out —
  after `close`, `publish` raises "mqtt not connected".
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
- **cmd.run vs cmd.exec**: `run` streams output live (build-style tasks,
  stderr included) and raises on nonzero exit; `exec` captures stdout and
  only surfaces stderr in the error text.
- **No REPL**: one script/task run per process. Structure projects as
  `rua.lua` tasks + required modules and re-run to iterate.

## Sources of truth

The rua repo's `examples/<module>.lua` are runnable references per module;
implementations live in `src/module/<name>.rs` (`archive.rs`, `cmd.rs`,
`rt.rs`, `project.rs`, ...); Rust-side design rules in `AGENTS.md`. When a
script behaves differently from this reference, read the matching module
source.
