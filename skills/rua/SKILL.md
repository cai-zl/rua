---
name: rua
description: >
  Building and running scripted projects with the `rua` runtime — a single
  self-contained Lua 5.4 binary with 35 built-in modules (file/tar/zip, http,
  mysql/db/sqlite/pgsql, redis, mqtt + mq facade, task scheduling incl. cron, json/xml/toml/yaml, channels, an
  embedded http server, ...) plus cargo-style project
  tasks (`rua new/run/add/ls`, manifest `rua.lua`). Nothing else to install:
  write .lua files and run them with the binary. Use when developing an
  automation tool, daemon, or batch job as a rua project, or writing any
  .lua that runs on rua.
argument-hint: "[lua <script.lua> [args...] | run <task> [args...]] "
---

# Building projects with rua

`rua` is one self-contained binary: Lua 5.4 plus 35 built-in modules
(filesystem, tar/zip archives, HTTP client + server, MySQL, MQTT (+ mq facade), task scheduling
incl. cron, JSON/XML/TOML/YAML, channels, geo, logging) compiled in. Assume `rua` is already installed and on `PATH`
(otherwise substitute the full path to the binary in the commands below).

## Subcommands

```
rua lua <script.lua> [args...]   run a script; args -> global `arg`; all modules registered at startup
rua new <name> [--full]       scaffold <name>/rua.lua + <name>/main.lua + <name>/src/app.lua; --full adds etc/config.toml (config.load), ext/ (require("<name>") auto-loads ext/<name>.lua), tests/ (task `test`), scripts/, README.md, .gitignore
rua init [--full]              scaffold into the current directory; refuses unless it is empty
rua add [<module>]            append project.dep("<module>") to rua.lua; no name: list modules
rua run [<task>] [args...]    run a task from rua.lua (no task name: task `default`)
rua ls                        list tasks (definition order)
```

- The old bare entry is gone: `rua myscript.lua` errors with
  `unrecognized subcommand`; scripts always go through `rua lua`.
- `rua run`/`rua ls`/`rua add` walk up from the cwd to find `rua.lua` and
  switch the cwd to the project root — task-relative paths resolve against
  the manifest directory (like `make -C`).
- Args after `<script.lua>` / `<task>` pass through verbatim, hyphens included;
  a first arg of exactly `-h`/`--help` shows that subcommand's help, so pass it
  after `--` (`rua lua s.lua -- --help`; the `--` itself is not forwarded).
- Usage errors (unrecognized subcommand, missing `<script.lua>`/`<name>`)
  exit 2 with clap's `error: ...` on stderr; runtime errors exit 1 via
  `Error: ...` on stderr; `rua` with no args prints usage and exits 0.
  `rua --help` / `rua help <subcommand>` print per-subcommand help.

## Project layout (verified pattern)

```
myproject/
  rua.lua             manifest: project.dep + project.task
  main.lua            default task's entry script (require("src.app"))
  src/app.lua         business modules: require("src.<name>")
```

A scaffolded `rua.lua`:

```lua
local project = require("project")
project.dep("log")
project.dep("rt")
local rt = require("rt")

project.task("default", function(args)
    return rt.execute("main.lua")
end, "运行 main.lua")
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
- Local modules: `require("lib")` searches the script's own directory first
  (prepended to `package.path` at startup), then the cwd; `dofile`/`loadfile`,
  `rt.execute`/`rt.load_func` still load by cwd-relative path.

### Naming & structure (the `--full` scaffold is the canonical layout)

Directory and file names are lowercase `snake_case` (`user_profile`) — no `-`, spaces
or capitals; task names too (`project.task("clean_cache", ...)`). The scaffold also
writes `README.md` and `.gitignore` (ignores `logs/`).

| path | purpose | naming |
|---|---|---|
| `rua.lua` | manifest (`project.dep` / `project.task`) | fixed name, project root |
| `main.lua` | `default` task entry | fixed name; the `test` task entry is `tests/run.lua`; other task entries live at the root as `<task>.lua` |
| `etc/` | config files, `config.load("etc/config.<ext>")` | by purpose, extension picks the format: `config.toml`, `redis.yaml` |
| `src/` | business modules | `<module>.lua`, subdirectories allowed: `src/user/profile.lua` ↔ `require("src.user.profile")` |
| `ext/` | extension modules (file returns a table) | `<name>.lua` ↔ `require("<name>")`, dots = subdirectories |
| `tests/` | tests | `test_<module>.lua` (`tests/test_app.lua` ↔ `src/app.lua`), flat — `rua run test` runs every `tests/test_*.lua`, failing files exit 1 |
| `scripts/` | one-off scripts | `<verb>.lua`, e.g. `scripts/clean_cache.lua` via `rua lua scripts/<verb>.lua` |
| `logs/` | runtime logs | `log.set_file("logs/<name>.log")` |

- Lua code follows standard Lua style, no extra rules: variables/functions
  `lower_snake_case` (`user_name`, `fetch_orders`), constants `UPPER_SNAKE_CASE`
  (`MAX_RETRY`), never camelCase.
- Always `local` — no globals; expose through the module table.
- A module file returns a table named after the file: `local app = {}` …
  `return app`; public functions `function app.hello()`, private ones
  `local function helper()`.
- 4-space indent.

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
- Script args: `rua lua main.lua a b` → `arg[0] == "main.lua"`,
  `arg[1] == "a"`, `arg[2] == "b"`.
- Exit codes: an error exits 1; `rt.exit(code)` exits with `code` after
  running the `rt.on_shutdown` hooks and closing mqtt/mysql. Don't use
  `os.exit` — it skips all of that.
- `rt.on_shutdown(fn)` hooks run in reverse registration order while
  mqtt/mysql are still open (flush buffers, write a "done" row).
- `rt.wait_ctrl_c()` returns on Ctrl+C (and SIGTERM on Unix) — register
  cleanup with `rt.on_shutdown`, then let the script return.
- `cmd.spawn` children still running are killed when the script ends.
- Parallel IO: spawn first, wait later —
  `local a = rt.spawn(fn) ... a:wait()`; Lua execution still serializes,
  the IO overlaps.

## Conventions (misuse fails fast with a pointed error)

- **once tasks `:run()`, loop/delay/cron tasks `:start()`**; `:repeat_run(n)` is
  delay-only; `:stop()` cancels.
- **Deletion verbs**: KV `cache.del`; filesystem/list `remove*`.
- **KV: reach for `cache` first** — process-local, no service needed. Keep those calls and switch an existing script to redis with `cache.use(redis)` (bind first, then `cache.connect(url)`); `require("redis")` also works standalone (same 7 functions, JSON values).
- **Env pairs** `env.get` / `env.set`; exit-wait is
  `rt.wait_ctrl_c()`, exit-with-code is `rt.exit(code)`.
- **`len` means count** everywhere (cache/list `len`, tar/zip `:len` — entry
  count, never bytes).
- **Return contract in loops**: handler returning `false` ends the loop;
  `true`/`nil` continues; a raised error is reported and the loop continues.
- **cron expressions**: 5 fields (min hour dom mon dow) or 6 (sec first),
  local time; missed slots are not replayed.
- **Blocking waits** are `wait_*` / `:wait()`; **queues** are `chan.new(cap)`
  with `:send/:recv/:close`.
- **No sandbox**: the script is fully trusted — file/cmd/http/mysql are
  unrestricted. Only run scripts you wrote or reviewed.

## Module capabilities (exact signatures)

```lua
local project = require("project")
project.dep(name)                       -- declare a built-in dep (before require!)
project.task(name, fn, desc?)           -- fn(args); `default` runs on bare `rua run`
project.threads(n)                      -- scheduler worker threads: 0 = CPU count (default), 1 = single-thread, >=2 = n workers

local cmd = require("cmd")
cmd.exec(prog, ...args)                 -- wait, return trimmed stdout; nonzero exit raises
cmd.run(prog, ...args)                  -- wait, output streams live to the terminal; nonzero exit raises
cmd.output(prog, ...args)               -- wait, -> { code, stdout, stderr }; never raises on exit code
cmd.spawn(prog, inherit_out, ...args)   -- background -> handle; inherit_out=false silences; killed when the script ends
local c = cmd.new(prog)                 -- builder, setters return self (chainable)
c:arg(s) c:args({...}) c:cwd(path) c:env({ K = "v" })   -- env merges into the current environment
c:exec() c:run() c:output()             -- same semantics as the module functions above
local h = c:spawn(inherit_out?)         -- default true
h:pid()                                 -- number or nil
h:wait(timeout_ms?)                     -- exit code (never raises on exit code); raises on timeout
h:exit_code()                           -- nil while running
h:kill()                                -- no-op if already exited

local cache = require("cache")        -- preferred KV: process-local, no service
cache.set(k, v, ttl_ms?)         -- v may be any Lua value incl. tables; ttl_ms optional
cache.get(k)            -- value or nil (expired entries read as absent)
cache.del(k) cache.has(k) cache.keys() cache.len() cache.clear()   -- keys/len skip expired entries
cache.use(redis)                 -- swap cache's backend to the redis module's connection (bind before or after connect; errors, never falls back to local)
cache.connect(url, prefix?) cache.close()   -- same as redis.* once bound

local task = require("task")
local t = task.new("once"|"loop"|"delay"|"cron", handler, interval_or_cron, timeout_ms?)
-- handler(args) -> true continues loop, false ends; timeout_ms: loop/delay/cron only
-- cron: 3rd arg is "min hour dom mon dow" or "sec min hour dom mon dow" (local time)
-- loop runs immediately, delay waits one interval; next run = previous end + interval
t:run()                 -- once: execute immediately
t:start(args?)          -- loop/delay/cron: start background scheduling
t:repeat_run(n, args?)  -- delay only: run n times
t:stop()                -- abort background loop

local rt = require("rt")
rt.schedule(fn_or_script_path, interval_ms, timeout_ms?)  -- -> handle :stop()
rt.execute(fn_or_script_path)      -- run once (paths are cwd-relative; other types raise)
rt.load_func("./script.lua")       -- script must `return function(...)`
rt.on_error(handler)               -- handler(source, err)
rt.on_shutdown(fn)                 -- on exit, before mqtt/mysql close; reverse registration order
rt.spawn(fn, args?)                -- background -> handle
h:wait(timeout_ms?)                -- fn's return values; raises fn errors / timeout / "aborted" after :stop()
h:stop()
rt.exit(code?)                     -- graceful exit with code (default 0); never os.exit
rt.wait_ctrl_c()                   -- returns on Ctrl+C (SIGTERM on Unix)
rt.sleep(ms)                       -- async; other handlers / spawns keep running

local file = require("file")
file.write_string(p, s) file.append_string(p, s) file.read_string(p)
file.exists(p) file.is_file(p) file.is_dir(p)    -- false if missing
file.create_dir(p) file.create_dir_all(p)        -- no-op if exists
file.remove_file(p) file.remove_dir(p) file.remove_dir_all(p)  -- remove_dir: empty only
file.read_dir(p) file.copy(from, to) file.rename(from, to)
file.read_bytes(p) file.write_bytes(p, bytes)   -- binary-safe byte strings
file.metadata(p)  -- { size, is_file, is_dir, modified_ms }; raises if missing

local tar = require("tar")
local a = tar.read_gz(p)   -- or require("zip").read(p)
a:len() a:files()                  -- len = entry count
a:read_string(name) a:save(name, dest_path) a:extract(dir)
                                       -- zip: store/deflate/bzip2/zstd/lzma; ppmd/xz/deflate64/AES entries raise

local http = require("http")
http.get(url, query?)                        -- query: flat table -> URL-encoded query string
http.post_json(url, tbl) http.post_form(url, tbl)
http.request{ url=..., method="GET", query={..}, headers={..}, body="str"|tbl, timeout_ms=... }
local f = http.multipart(); f:text(k, v); f:file(k, path); f:send(url)
http.download(url, dest)                     -- streams to file
-- response: { status_code, status_msg, text, bytes, headers = { lowercase_name = {v1, v2} } }
--   text = UTF-8 (lossy), bytes = raw body
local r = http.router()                      -- route builder: r:get/post/put/patch/delete/head/all(path, fn[, schema])
r:get("/users/{id}", function(req) return "user " .. req.params.id end)  -- {*rest} = multi-segment tail (last only)
r:post("/users", function(req)
    return { status = 201, headers = { ["content-type"] = "application/json" }, body = "..." }
end)
http.json({ ok = true }, 201, { location = "/users/1" })   -- -> { status, headers = { ["content-type"] = "application/json", ... }, body = JSON }
r:get("/search", function(req) return http.json(req.query) end, {  -- 3rd arg = schema { params/query/body = { field = rule } }
    query = { q = { type = "string", min_len = 1 }, page = { type = "integer", optional = true, default = 1, min = 1 } },
})
-- rule = 'integer' shorthand (required, no constraints) | { type = "string"|"integer"|"number"|"boolean"|"table"|"array"|"any",
--   optional = true, default = v (implies optional), enum = {...}, min/max, min_len/max_len (string: UTF-8 bytes; array),
--   pattern = "Lua pattern", fields = { nested rules } (type table), items = rule (type array); params/query rules cannot use type table
-- validation runs inside the middleware chain (after r:use short-circuits, before handler);
-- failure -> 400 {"message":"invalid request","errors":{field = msg}} without calling the handler
r:add({ method = "put", path = "/x", handler = fn })       -- register one route table (same fields as inline + params/query/body)
r:mount("handlers")                                        -- mount a dir recursively: each .lua file returns the route table above
                                                           -- (r:mount("h/x.lua") single file; `_`/`.`-prefixed entries skipped); mixes with inline
r:proxy("/api", "http://127.0.0.1:9000")        -- reverse proxy: ALL methods on /api/{*rest} stream to upstream/<rest>
                                                -- (prefix "" = whole site; raw path + query kept, prefix stripped)
r:add({ path = "/api", proxy = "http://127.0.0.1:9000" })   -- route-table form of r:proxy (works in r:mount files)
-- proxy needs http-client as well; request headers (minus host / hop-by-hop), request body, upstream status,
-- multi-value headers and body all pass through streamed (no 10 MB limits); 3xx is NOT followed;
-- 10 s connect timeout only (no total timeout); upstream failure -> 502 "upstream request failed: .."
-- WebSocket / protocol upgrades pass through: the browser connects to ws://<proxy>/api/ws, handshake headers and
-- the backend's 101 headers are relayed as-is, then both sides are a byte tunnel; a rejected handshake (401/404)
-- comes back as that response; the proxy talks HTTP/1.1 to the upstream
-- middlewares wrap proxy routes: req.body is nil there; rewriting req.headers / req.path changes what the upstream
-- gets; next(req) returns { status, headers, body } whose body is an OPAQUE stream handle (pass it through)
-- response tables: a header value may be a string or an array of strings (one line each, e.g. several set-cookie)
-- serve(addr, r, { html = "dist" }) + r:proxy("/api", ..) = frontend + API (+ ws) on one port: routes win over
-- static files, so /api/* always reaches the backend; a whole-site proxy (prefix "") therefore shadows html
r:add({ path = "/assets", static = "dist" })    -- route-level static dir (works in r:mount files; prefix "" = site-wide)
-- static routes: GET/HEAD only (other methods 405), files under the dir map to path/<rest> (content-type by
-- extension, missing file -> 404, no SPA fallback - that stays a serve-level html feature), the bare prefix
-- ("/assets", "/" for prefix "") and "/assets/*" serve index.html; middlewares wrap them like proxy routes
r:use(function(req, next)               -- middleware (onion, registration order); router routes only; mechanism only
    local res = next(req)               -- -> { status, headers, body } (string handler -> 200 text/plain, nil -> 404)
    res.headers = res.headers or {}; res.headers["x-request-id"] = id; return res   -- mutate req/res; return own table to short-circuit
end)
local srv = http.serve("127.0.0.1:8080", r, { html = "dist", spa = true })
srv:addr() srv:close()
-- req = { method, path, headers = { lowercase = value }, body (raw string; a table when a body schema is declared),
--          params = { id = "42" } (percent-decoded; empty on catch-all), query = { name = "v" | {v1, v2} } (always parsed) }
-- handler returns string (200 text/plain) | { status?, headers?, body? } | nil -> 404; error -> 500; >10 MB body -> 413
-- schema failure -> 400 {"message":"invalid request","errors":{field=msg}} before the handler runs; converted values in req.params/query/body
-- miss: route match first, then static files, then SPA index.html (GET/HEAD, no "." in last segment), else 404;
--       registered path + wrong method -> 405; old form http.serve(addr, fn[, opts]) = single catch-all handler
r:ws("/ws", { on_message = function(ws, data, binary) ws:send("echo " .. data, binary) end,
              on_connect = function(ws, req) end,   -- optional: before the first message (req = same table as normal handlers); ws:close(1008, "unauthorized") rejects
              on_close = function(ws, code, reason) end })  -- optional: exactly once per connection
-- r:ws registers a GET route upgraded to websocket (non-upgrade request -> 426; middleware/schema run first, a short-circuit response is returned as-is);
-- handlers = { on_connect?, on_message, on_close? }, all functions, unknown keys raise at registration (what = "ws route")
-- ws:send only enqueues (<= 1 MiB queued per connection); a peer that stops reading is dropped once the backlog exceeds it: that send raises "websocket send queue full", on_close sees nil, "send queue full", later sends raise "websocket closed" (reconnect + on_connect snapshot is the recovery path)

local ws = require("ws")                     -- feature ws (client module, independent of http-server)
local conn = ws.connect("ws://host/path", {  -- url must start with ws:// or wss://; handshake failure raises "ws connect <url> failed: .."
    on_message = function(conn, data, binary) end,  -- required (what = "ws.connect"; no on_connect)
    on_close = function(conn, code, reason) end,    -- optional: peer close = frame code/reason, own close = values passed, abnormal drop = nil, error text
})
conn:send(data, binary?)                     -- text frame by default (invalid UTF-8 raises); binary = true sends raw bytes; enqueue only; > 1 MiB queued (peer stopped reading) raises "websocket send queue full" and drops the connection (on_close: nil, "send queue full")
conn:close(code?, reason?)                   -- default 1000 + ""; after the session ended raises "websocket closed"

local tcp = require("tcp")
tcp.connect(addr, timeout_ms?)         -- -> conn; connect timeout raises on expiry
conn:read(n, timeout_ms?)              -- up to n bytes (short read OK); nil = peer closed; raises on timeout
conn:read_line(timeout_ms?)            -- one line, trailing \n / \r stripped; nil = peer closed
conn:read_exact(n, timeout_ms?)        -- exactly n bytes; raises if the peer closes early (16 MB cap)
conn:write(data) conn:close() conn:peer_addr()
local srv = tcp.listen(addr, handler)  -- background accept; handler(conn) runs per connection in a
                                       -- coroutine, its return closes the conn; errors via rt.on_error
srv:addr() srv:close()                 -- server (and all conns) close when the script ends

local udp = require("udp")
udp.bind(addr?)                        -- -> socket; default "0.0.0.0:0" (ephemeral port)
s:send_to(data, addr)                  -- -> bytes sent
s:recvfrom(size?, timeout_ms?)         -- -> data, peer addr; size default 65535 (smaller truncates);
                                       -- raises on timeout
s:close() s:local_addr()

local mqtt = require("mqtt")
mqtt.init(id, host, port, username?, password?, qos?, tls?)  -- qos 0/1/2 default 0; tls=true connects over TLS
mqtt.connect(topics, function(topic, payload) end)     -- payload is UTF-8 text
                                                       -- auto-reconnects (2s); failures via rt.on_error
mqtt.subscribe({ topics }, qos?) mqtt.unsubscribe({ topics })  -- while connected; survives reconnect
mqtt.publish(topic, payload, { qos = 1, retain = true }?)      -- opts optional (defaults: init qos, retain=false)
mqtt.close()                   -- publish buffers while reconnecting; raises after close()

local mq = require("mq")                 -- broker-agnostic entry over mqtt (same shape as db / cache.use)
mq.use(require("mqtt"))                  -- bind the backend module (connected or not); never falls back
mq.init(id, host, port, user?, pass?, qos?, tls?)   -- init/connect/close: same signatures as mqtt
mq.connect({ topics }, callback)
mq.publish(topic, payload, { qos = 1, retain = true }?)   -- same signatures as the bound backend
mq.subscribe({ topics }, qos?) mq.unsubscribe({ topics })
mq.close()                               -- after close (or before connect), mq.* raises "mqtt not connected"

local mysql = require("mysql")
mysql.connect(url)                       -- mysql://user:pass@host:3306/db
mysql.query(sql, ...params)              -- -> { {col=val,...}, ... } or nil
mysql.execute(sql, ...params)            -- -> rows_affected
mysql.insert(sql, ...params)             -- -> last_insert_id
mysql.transaction(function(conn)         -- exclusive conn; false rolls back
    conn:query(sql, ...params) conn:execute(sql, ...params) conn:insert(sql, ...params)
    return true                          -- commit; false -> rollback; error -> rollback+raise
end)

local sqlite = require("sqlite")         -- same connect/query/execute/insert/transaction as mysql; no service needed
sqlite.connect("sqlite://path.db?mode=rwc")   -- file (created if missing) or "sqlite::memory:"
                                         -- insert returns last_insert_rowid; NULL columns read as nil

local pgsql = require("pgsql")           -- same API as mysql
pgsql.connect("postgres://user:pass@host:5432/db")   -- pgsql:// prefix also accepted
                                         -- `?` placeholders become $1..$n (skips strings/comments)
                                         -- insert returns nil (no last_insert_id) — use query("insert ... returning id")
                                         -- string params into jsonb/date columns need explicit cast: ?::jsonb

local db = require("db")                 -- database-agnostic entry over mysql/sqlite/pgsql
db.use(require("sqlite"))                -- bind a backend module (connected or not); never falls back;
                                         -- before connect / after close, db.* raises "<name> not connected"
db.connect(url) db.close()               -- same signatures as the bound backend
db.query(sql, ...params) db.execute(sql, ...params) db.insert(sql, ...params)
db.transaction(function(conn) conn:execute(sql, ...params) end)   -- same signatures as the bound backend

local redis = require("redis")            -- optional: standalone, or backs cache via cache.use(redis)
redis.connect(url, prefix?)               -- redis://[:pass@]host:6379/db; prefix defaults "rua:"
redis.get(k) redis.set(k, v, ttl_ms?) redis.del(k) redis.has(k) redis.keys() redis.len() redis.clear()
redis.close()                             -- values are JSON (tables OK, functions/userdata raise);
                                          -- keys/len/clear stay inside prefix; ops before connect raise
                                          -- "redis not connected"; a dropped connection raises and
                                          -- reconnects in the background (next calls wait for it)
cache.use(redis)                          -- cache.* now share this exact connection + prefix (bind before or
                                          -- after connect); cache.connect/close = redis.*; never falls back to local

local serde = require("serde")
serde.to_json(t) serde.from_json(s)      -- JSON null <-> serde.null (userdata, ~= nil)
serde.to_xml(name, t) serde.from_xml(s)  -- @key = attribute, #text = text, arrays = repeated tags
serde.to_toml(t) serde.from_toml(s) serde.to_yaml(t) serde.from_yaml(s)  -- TOML: no null / datetime
serde.is_json(s) serde.is_toml(s) serde.is_yaml(s) serde.is_xml(s)
                                         -- -> ok, err?: syntax-only check (no table built); err is the
                                         -- parser's message; number args coerce to string (as from_*),
                                         -- non-coercible args raise; invalid UTF-8 -> false

local config = require("config")
config.load(path, format?)            -- toml / yaml (yml) / ini / json by extension, else `format`;
                                      -- returns the table and makes it the current config; read errors raise
config.get("a.b", default?)           -- dotted lookup on the current config; default (nil) when a key
                                      -- is missing; before any load raises "no config loaded"
                                      -- parsed by config-rs; values map like serde.from_json (JSON null ->
                                      -- serde.null, TOML datetime -> string); INI values are always strings,
                                      -- paired quotes stripped, `\` escapes, no inline comments

local str = require("str")
str.split(s, pat) str.trim(s) str.trim_start(s) str.trim_end(s)
str.starts_with(s, prefix) str.ends_with(s, suffix) str.contains(s, sub)  -- plain text, not a Lua pattern; empty sub -> true
str.replace(s, from, to)   -- plain-text replace-all (empty from raises)

local list = require("list")
local l = list.new()                     -- 1-based; also callable: list()
l:push(v) l:pop() l:get(i) l:set(i, v) l:insert(i, v) l:remove(i)
l:len() l:clear() l:to_table()

local chan = require("chan")
local q = chan.new(capacity?)    -- bounded queue, default capacity 64
q:send(v)                        -- waits while full; raises "channel closed" after :close()
q:recv()                         -- waits while empty; nil once closed and drained
q:close()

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

local time = require("time")
time.now() time.timestamp_ms()    -- "YYYY-MM-DD HH:MM:SS" (local) / ms since epoch
time.format(ms?, fmt?)            -- local time; ms defaults to now, fmt to "%Y-%m-%d %H:%M:%S"
time.parse(s, fmt?)               -- -> ms; fmt containing %z/%:z/%#z is offset-aware, else local time

local env = require("env")
env.get(name) env.set(name, value)  -- set raises on invalid name/value (empty, '=', NUL)
env.cwd()

local base64 = require("base64")
base64.encode(s, url_safe?, pad?)   -- standard alphabet + padding by default; url_safe uses -_
base64.decode(s, url_safe?)         -- -> byte string; padded or unpadded input both ok; raises "invalid base64: .."

local hex = require("hex")
hex.encode(s) hex.decode(s)         -- lowercase; decode accepts either case; -> byte string

local hash = require("hash")
hash.md5(s) hash.sha1(s) hash.sha256(s) hash.sha512(s)   -- lowercase hex; s binary-safe
hash.hmac_sha1(key, s) hash.hmac_sha256(key, s)

local uri = require("uri")
uri.parse(s, base?)                 -- -> Uri userdata (WHATWG url parser; relative s needs base; raises "invalid uri: ..")
u.scheme u.host u.port u.path u.query u.fragment u.username u.password   -- readable + writable; port nil when absent or default
u:join(rel)                         -- -> new Uri resolved against u
u:query_table() u:set_query_table(tbl)   -- repeated keys -> array; encode sorts keys; arrays -> repeated keys
u:to_string()                       -- also tostring(u)
uri.encode_query(tbl) uri.decode_query(s)   -- form encoding: space -> +; input is the query without "?"
uri.encode(s) uri.decode(s)         -- percent-encode a component (%20 for spaces; encode keeps [A-Za-z0-9] only)

local random = require("random")
random.bytes(n)                     -- n random bytes -> byte string
random.int(max) random.int(min, max)  -- inclusive, uniform
random.string(n, alphabet?)         -- default A-Za-z0-9
random.uuid()                       -- uuid v4 string

local path = require("path")
path.join(a, b) path.basename(p) path.dirname(p) path.extname(p) path.normalize(p) path.is_abs(p)
                                    -- lexical only (never touches the fs); native separators (\ on Windows)
                                    -- basename/dirname/extname -> nil when absent

local ext = require("ext")
ext.register(name, tbl)                  -- register a Lua table as require-able module
ext.load(name, path) ext.reload(name)    -- file must `return table`; path is cwd-relative
ext.list() ext.has(name) ext.unregister(name)   -- built-in names and duplicates raise
require("<name>")                        -- once `ext` is registered, auto-loads cwd `ext/<name>.lua` on demand
                                         -- (dots in the name = directories); root ./<name>.lua wins; ext.reload works
```

## Gotchas

- **project mode**: `project.dep` must precede the matching `require` —
  the module registers at first require, not at startup. `rua run/ls/add`
  re-root the cwd at `rua.lua`; `rua lua` keeps the caller's cwd.
  `rua.lua` runs synchronously before the scheduler starts (so `project.threads(n)` can size it) — async calls at manifest top level fail. Bare `rua lua` scripts take the same setting from a header line `--@rua threads=n` in the first comment block; everything else keeps the CPU-count default.
- **trimmed builds**: `require` of a built-in whose feature is off (e.g. `cache` at default features) raises `module `cache` is a built-in module but is not compiled into this build; rebuild with --features cache` instead of falling to the file searchers (the script dir is first in `package.path`, so a same-named file used to re-require itself to C stack overflow). Same text from `project.dep`, `rua add`, `ext.register`. Name→feature: tar/zip→archive, tcp/udp→socket, mqtt→mq; others same as the module name.
  `http` is an umbrella over `http-client` (reqwest) + `http-server` (axum): with only one half enabled `require("http")` still works, but the other half's functions are nil (e.g. `http.router` is nil in a client-only build).
- **mqtt**: payload is UTF-8 text — non-UTF-8 bytes become U+FFFD. `init`
  must run before `connect`. The event loop auto-reconnects every 2s:
  connection failures go to `rt.on_error` (source "mqtt") and `publish`
  buffers (10-deep) until the reconnect; the current subscription set
  (connect topics + `mqtt.subscribe` - `mqtt.unsubscribe`) is
  re-subscribed automatically. `mqtt.close()` is the manual way out —
  after `close`, `publish` raises "mqtt not connected".
  `mq.use(mqtt)` binds that same shared state, so `mq.init/connect/close`
  work too; after `close`, every `mq.*` op raises "mqtt not connected" —
  rebind is unnecessary, just `mq.connect` again (mq never falls back).
- **mysql**: DECIMAL columns return **strings** (exact precision); NULL
  timestamp/date/time columns omit the key; parameters bind only
  nil/bool/integer/number/string.
- **task/schedule/spawn handlers**: avoid long synchronous loops — the Lua VM is
  cooperatively scheduled, one blocking handler stalls all timers and mqtt
  callbacks. Set `timeout_ms` so runaway handlers get interrupted.
- **closures**: handlers are plain Lua closures — a function passed to
  `project.task`, `task.new`, `rt.schedule`/`rt.spawn`/`rt.on_shutdown`/`rt.on_error`,
  mqtt / `http.serve` / `mysql.transaction` callbacks reads and writes the locals
  declared above it (one VM, shared upvalues; they outlive the main chunk).
  Only the string-path forms (`rt.schedule("./x.lua", ms)`, `rt.execute(path)`,
  `rt.load_func(path)`) compile a separate chunk that cannot see another
  file's locals — pass data via globals, `require` return values or function
  arguments.
- **http**: responses buffer up to 10 MB; larger bodies error (use
  `http.download` for files). Per-request timeout via `timeout_ms`.
- **rt.spawn**: always `:wait()` your handles — a function that fails in a
  handle nobody waits on is not reported.
- **ws**: client is feature `ws`, server routes are `http-server`'s `r:ws` —
  independent features; a connection needs both only because the bundled
  example echoes against its own server. Callback errors go to `rt.on_error`
  (source "ws callback") and do not close the connection; `srv:close()` /
  script end drops connections without calling `on_close`. `send`/`close`
  only enqueue; after the session ended (or on a dead connection) they raise
  "websocket closed". Each connection queues at most 1 MiB; a peer that stops
  reading (frozen tab, dead network) is dropped once the backlog exceeds it —
  the overflowing `send` raises "websocket send queue full", `on_close` gets
  `nil, "send queue full"`, queued frames are discarded, single frames over
  1 MiB are rejected the same way.
- **http.serve**: binds the address you pass — keep 127.0.0.1 unless it must
  be reachable; request bodies over 10 MB get 413; the server lives only as
  long as the script (`rt.wait_ctrl_c()`); route paths use `{id}` (one
  segment) / `{*rest}` (tail, last segment only), path syntax and route
  conflicts raise at registration; a miss or a handler returning nil gives
  404, a registered path with the wrong method gives 405. `r:use` middleware
  wraps router routes only (not static files, SPA fallback, 404/405 or the
  old catch-all form); a middleware must return the table from next(req) or
  its own response — returning nil gives 404; a handler error raises out of
  next(req) (wrap in pcall to recover), else 500. Route schemas validate
  after `r:use` middleware (innermost layer): a middleware short-circuit
  (e.g. 401) skips validation, and next(req) exposes the 400 table with
  `res.errors` for rewriting; handler-side auth therefore runs after
  validation — use `r:use` for auth that must precede it. Declared fields
  are required unless `optional`/`default`; the body must be a JSON object;
  `pattern` is a Lua pattern and string lengths count UTF-8 bytes;
  `r:mount` registers nothing when any file fails (all-or-nothing), skips
  `_`/`.`-prefixed entries, and file names are unrelated to URLs (the path
  lives in each file's route table). `r:proxy` routes skip the body limit
  and never fill `req.body`; WebSocket upgrades to a proxied backend are
  tunnelled (an upstream 101 on a non-upgrade request becomes 502).
- **tcp/udp**: `tcp.listen` / `udp.bind` bind the address you pass — keep
  127.0.0.1 unless it must be reachable. Reads raise on `timeout_ms` (wrap in
  `pcall`) and `conn:read_line` drops a partial line received before a
  timeout; `conn:read` may return fewer than n bytes (use `read_exact` for
  exactly n). `tcp.listen` handlers run in coroutines — a long synchronous
  loop stalls the VM like any handler; the server lives only as long as the
  script.
- **cache TTL**: expiry is lazy — an expired entry disappears on the next
  get/has/keys/len.
- **serde**: mixed tables (array + string keys) serialize as maps with the
  integer keys stringified (JSON/TOML/YAML alike); use pure arrays for
  arrays. JSON null is `serde.null`, compare with `== serde.null`, not nil.
  `is_*` agree with `from_*` — empty input is valid TOML (empty table) and
  YAML (null) but invalid JSON / XML; multi-document YAML is invalid for
  `is_yaml` / `from_yaml`.
- **cron**: local wall-clock time; a slot missed while the handler was busy
  is not replayed.
- **tar/zip**: `:len()`/`:files()`/`:save()`/`:read_string()` re-scan the
  archive per call — fine for a few members, O(n²) over a big package (use
  `:extract` once instead).
- **cmd spawns real processes**: each command is an independent OS child
  process with its own PID (visible in task manager); not run through a
  shell — shell builtins (Windows `dir`) and `.bat`/`.cmd` targets need an
  explicit `cmd /c` invocation; leftover children are killed when the
  script ends.
- **cmd.run vs cmd.exec**: `run` streams output live (build-style tasks,
  stderr included) and raises on nonzero exit; `exec` captures stdout and
  only surfaces stderr in the error text.
- **No REPL**: one script/task run per process. Structure projects as
  `rua.lua` tasks + required modules and re-run to iterate.
- **uri**: WHATWG parser normalizes — host lowercased, default ports dropped
    (`https://x:443` → `port == nil`), `.`/`..` segments resolved. `encode_query` /
    `set_query_table` use form encoding (`+` for space) while `uri.encode` uses
    `%20`. `path`/`query`/`fragment` setters store the string as given —
    percent-encode components yourself with `uri.encode`.
- **path**: lexical only; outputs use the native separator, so expect `\` on
    Windows.

## Sources of truth

The rua repo's `examples/<feature>/<module>.lua` are runnable references per module;
implementations live in `src/module/<feature>/<name>.rs` (directory = Cargo
feature; `archive/tar.rs`, `archive/zip.rs`, `std/cmd.rs`, `http/client.rs`, `rt/rt.rs`, ...;
`project.rs` sits directly under `src/module/`); Rust-side design rules in
`AGENTS.md`. When a script behaves differently from this reference, read the
matching module source.
