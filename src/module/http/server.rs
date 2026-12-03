//! HTTP 服务端: http.router (按方法+路径注册) + http.serve (axum) + 静态文件/SPA 托管
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use axum::{
    Router,
    body::Body,
    extract::{Path, State},
    http::{Method, Request, Response},
    routing::{MethodFilter, any, on},
};
use http_body_util::{BodyExt, Limited};
use mlua::UserDataRefMut;
use mlua::prelude::*;
use tower_http::services::ServeDir;

use super::http::HttpModule;
use super::validate::{Schema, bad_request};
use crate::core::state::RuntimeState;

/// serve 的请求体上限, 超限直接 413
const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;
/// 脚本结束时的优雅停机上限; 超时后由 RuntimeState::shutdown 的任务中止兜底
const GRACEFUL_SHUTDOWN: Duration = Duration::from_secs(5);

/// 支持的注册方法名 -> axum 过滤器 (None = all); r:get/post/... 与 r:add 共用
const METHODS: &[(&str, Option<MethodFilter>)] = &[
    ("get", Some(MethodFilter::GET)),
    ("post", Some(MethodFilter::POST)),
    ("put", Some(MethodFilter::PUT)),
    ("patch", Some(MethodFilter::PATCH)),
    ("delete", Some(MethodFilter::DELETE)),
    ("head", Some(MethodFilter::HEAD)),
    ("all", None),
];

/// 一条已注册路由; schema 是编译后的参数校验规则 (r:get 第 3 参 / r:add、r:mount 路由表)
#[derive(Clone)]
struct Route {
    filter: Option<MethodFilter>,
    path: String,
    handler: LuaFunction,
    schema: Option<Arc<Schema>>,
}

/// http.router() 返回的路由对象: 按方法+路径注册 Lua handler
/// (filter 为 None 表示 all; axum 没有 match-everything 的 MethodFilter, any() 走 MethodRouter 的 fallback)
#[derive(Clone)]
pub struct HttpRouterUserData {
    routes: Vec<Route>,
    /// r:use 注册的中间件链, 注册顺序 = 执行顺序, serve 时随 routes 一起克隆
    middlewares: Vec<LuaFunction>,
}

impl HttpRouterUserData {
    pub fn new() -> Self {
        Self {
            routes: vec![],
            middlewares: vec![],
        }
    }

    /// 校验路径语法与 schema、检查冲突后再登记 (axum 的 route 对非法/冲突路径直接 panic,
    /// release 下 panic = "abort" 会杀进程, 必须先拦)
    fn push(
        &mut self,
        lua: &Lua,
        name: &str,
        filter: Option<MethodFilter>,
        path: &str,
        handler: LuaFunction,
        schema: Option<LuaTable>,
    ) -> LuaResult<()> {
        Self::validate_route(path)?;
        let norm = Self::normalize(path);
        if self.routes.iter().any(|r| Self::normalize(&r.path) == norm) {
            return Err(LuaError::RuntimeError(format!(
                "route already registered: {name} {path}"
            )));
        }
        let schema = schema
            .map(|t| Schema::compile(lua, &t))
            .transpose()
            .map_err(|e| LuaError::RuntimeError(format!("invalid schema for {name} {path}: {e}")))?
            .map(Arc::new);
        self.routes.push(Route {
            filter,
            path: path.to_string(),
            handler,
            schema,
        });
        Ok(())
    }

    /// axum 路径语法: `{id}` 单段参数, `{*rest}` 仅限末段的通配, 其余为字面段
    fn validate_route(path: &str) -> LuaResult<()> {
        let err = || LuaError::RuntimeError(format!("invalid route path: {path}"));
        if !path.starts_with('/') {
            return Err(LuaError::RuntimeError(format!(
                "route path must start with '/': {path}"
            )));
        }
        if path == "/" {
            return Ok(());
        }
        let segs: Vec<&str> = path.split('/').skip(1).collect();
        let mut names = HashSet::new();
        for (i, seg) in segs.iter().enumerate() {
            let Some(inner) = seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
                if seg.is_empty()
                    || !seg
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '~'))
                {
                    return Err(err());
                }
                continue;
            };
            let (wildcard, name) = match inner.strip_prefix('*') {
                Some(n) => (true, n),
                None => (false, inner),
            };
            if name.is_empty()
                || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                || (wildcard && i != segs.len() - 1)
                || !names.insert(name)
            {
                return Err(err());
            }
        }
        Ok(())
    }

    /// 参数段归一化为 `{}`: 同一路径形状只允许注册一次 (含 `/x/{id}` vs `/x/{name}`)
    fn normalize(path: &str) -> String {
        let mut out = String::with_capacity(path.len());
        for seg in path.split('/').skip(1) {
            out.push('/');
            if seg.starts_with('{') && seg.ends_with('}') {
                out.push_str("{}");
            } else {
                out.push_str(seg);
            }
        }
        out
    }

    /// r:add(route): 登记一条路由表 — r:get/post/... 的三个参数摊成表:
    /// { method, path, handler, [params = {...}, query = {...}, body = {...}] }
    fn add(&mut self, lua: &Lua, route: &LuaTable) -> LuaResult<()> {
        let (mut method, mut path, mut handler) = (None, None, None);
        let (mut params, mut query, mut body) = (None, None, None);
        for pair in route.pairs::<LuaValue, LuaValue>() {
            let (key, value) = pair?;
            let LuaValue::String(ks) = &key else {
                return Err(LuaError::RuntimeError(
                    "route table keys must be strings".into(),
                ));
            };
            let key = ks.to_str()?.to_string();
            match key.as_str() {
                "method" => {
                    let LuaValue::String(s) = &value else {
                        return Err(LuaError::RuntimeError(format!(
                            "route table must have a 'method' string, got {}",
                            value.type_name()
                        )));
                    };
                    method = Some(s.to_str()?.to_string());
                }
                "path" => {
                    let LuaValue::String(s) = &value else {
                        return Err(LuaError::RuntimeError(format!(
                            "route table must have a 'path' string, got {}",
                            value.type_name()
                        )));
                    };
                    path = Some(s.to_str()?.to_string());
                }
                "handler" => match &value {
                    LuaValue::Function(f) => handler = Some(f.clone()),
                    other => {
                        return Err(LuaError::RuntimeError(format!(
                            "route table must have a 'handler' function, got {}",
                            other.type_name()
                        )));
                    }
                },
                "params" | "query" | "body" => match &value {
                    LuaValue::Nil => {}
                    LuaValue::Table(t) => match key.as_str() {
                        "params" => params = Some(t.clone()),
                        "query" => query = Some(t.clone()),
                        _ => body = Some(t.clone()),
                    },
                    other => {
                        return Err(LuaError::RuntimeError(format!(
                            "{key} must be a table of field rules, got {}",
                            other.type_name()
                        )));
                    }
                },
                other => {
                    return Err(LuaError::RuntimeError(format!(
                        "unknown route key: '{other}'"
                    )));
                }
            }
        }
        let name = method.as_deref().unwrap_or("");
        let (name, filter) = METHODS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(n, f)| (*n, *f))
            .ok_or_else(|| {
                LuaError::RuntimeError(format!(
                    "unknown method '{name}'; available: get, post, put, patch, delete, head, all"
                ))
            })?;
        let path = path.ok_or_else(|| {
            LuaError::RuntimeError("route table must have a 'path' string, got nil".to_string())
        })?;
        let handler = handler.ok_or_else(|| {
            LuaError::RuntimeError(
                "route table must have a 'handler' function, got nil".to_string(),
            )
        })?;
        let schema = if params.is_some() || query.is_some() || body.is_some() {
            let st = lua.create_table()?;
            if let Some(t) = params {
                st.raw_set("params", t)?;
            }
            if let Some(t) = query {
                st.raw_set("query", t)?;
            }
            if let Some(t) = body {
                st.raw_set("body", t)?;
            }
            Some(st)
        } else {
            None
        };
        self.push(lua, name, filter, &path, handler, schema)
    }

    /// r:mount(path): 递归挂载磁盘上的 handler 文件 (文件 return 一张 r:add 的路由表),
    /// 返回挂载数量; 任一文件出错则本次 mount 一条都不登记
    async fn mount(
        lua: Lua,
        mut this: UserDataRefMut<HttpRouterUserData>,
        path: String,
    ) -> LuaResult<i64> {
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|_| LuaError::RuntimeError(format!("mount path does not exist: {path}")))?;
        let mut files: Vec<PathBuf> = Vec::new();
        if meta.is_file() {
            files.push(PathBuf::from(&path));
        } else if meta.is_dir() {
            // 显式栈遍历 (不写递归 async fn); `_`/`.` 开头条目跳过 (共享模块放 _xxx.lua)
            let mut stack = vec![PathBuf::from(&path)];
            while let Some(dir) = stack.pop() {
                let mut entries = tokio::fs::read_dir(&dir)
                    .await
                    .map_err(|e| LuaError::RuntimeError(format!("{}: {e}", dir.display())))?;
                let mut subdirs = Vec::new();
                let mut found = Vec::new();
                while let Some(entry) = entries
                    .next_entry()
                    .await
                    .map_err(|e| LuaError::RuntimeError(format!("{}: {e}", dir.display())))?
                {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('_') || name.starts_with('.') {
                        continue;
                    }
                    let is_dir = entry
                        .file_type()
                        .await
                        .map_err(|e| LuaError::RuntimeError(format!("{}: {e}", dir.display())))?
                        .is_dir();
                    if is_dir {
                        subdirs.push(entry.path());
                    } else if entry
                        .path()
                        .extension()
                        .map(|e| e == "lua")
                        .unwrap_or(false)
                    {
                        found.push(entry.path());
                    }
                }
                subdirs.sort();
                found.sort();
                stack.extend(subdirs);
                files.extend(found);
            }
            files.sort_by_key(|p| p.to_string_lossy().to_string());
        } else {
            return Err(LuaError::RuntimeError(format!(
                "mount path is not a file or directory: {path}"
            )));
        }
        // 先全部加载, 再统一登记: 任一文件出错则一条都不登记
        let mut loaded = Vec::with_capacity(files.len());
        for f in &files {
            let file = f.to_string_lossy().replace('\\', "/");
            let src = tokio::fs::read_to_string(f)
                .await
                .map_err(|e| LuaError::RuntimeError(format!("{file}: {e}")))?;
            let value = lua
                .load(src)
                .set_name(&file)
                .eval_async::<LuaValue>()
                .await
                .map_err(|e| LuaError::RuntimeError(format!("{file}: {e}")))?;
            let LuaValue::Table(t) = value else {
                return Err(LuaError::RuntimeError(format!(
                    "{file}: handler file must return a route table, got {}",
                    value.type_name()
                )));
            };
            loaded.push((file, t));
        }
        let before = this.routes.len();
        for (file, t) in &loaded {
            if let Err(e) = this.add(&lua, t) {
                this.routes.truncate(before);
                return Err(LuaError::RuntimeError(format!("{file}: {e}")));
            }
        }
        Ok((this.routes.len() - before) as i64)
    }
}

impl LuaUserData for HttpRouterUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        for (name, filter) in METHODS {
            methods.add_method_mut(
                *name,
                move |lua,
                      this,
                      (path, handler, schema): (String, LuaFunction, Option<LuaTable>)| {
                    this.push(lua, *name, *filter, &path, handler, schema)
                },
            );
        }
        // 路由表登记 (r:add), 与内联写法等价
        methods.add_method_mut("add", |lua, this, route: LuaTable| this.add(lua, &route));
        // 递归挂载 handler 文件
        methods.add_async_method_mut("mount", |lua, this, path: String| {
            Self::mount(lua.clone(), this, path)
        });
        // 中间件: 洋葱模型 fn(req, next), 非函数参数由 mlua 转换报错
        methods.add_method_mut("use", |_lua, this, (mw,): (LuaFunction,)| {
            this.middlewares.push(mw);
            Ok(())
        });
    }
}

/// http.serve 返回的服务句柄
pub struct HttpServer {
    addr: String,
    shutdown_tx: tokio::sync::watch::Sender<()>,
}

impl LuaUserData for HttpServer {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("addr", |_, this, _: ()| Ok(this.addr.clone()));
        methods.add_method_mut("close", |_, this, _: ()| {
            // 优雅停机 (与脚本结束时同一机制): 立即停止监听并关闭空闲连接, 在途请求继续完成;
            // 硬中止兜底由 RuntimeState 里 track 的任务句柄在脚本结束清理时承担
            let _ = this.shutdown_tx.send(());
            Ok(())
        });
    }
}

/// 单条路由 / catch-all 的上下文, 各自一份
struct RouteCtx {
    lua: Lua,
    handler: LuaFunction,
    middlewares: Vec<LuaFunction>,
    /// 路由级参数校验 (catch-all 为 None)
    schema: Option<Arc<Schema>>,
}

/// 无 handler 时的回落状态 (SPA 的 index 内容)
struct ServerState {
    spa_index: Option<Vec<u8>>,
}

impl HttpModule {
    /// http.serve(addr, router|handler_fn[, opts]) -> 服务句柄。
    /// opts: { static_dir = "dist", spa = true (未命中且路径末段无 "." 时回 index.html) }。
    /// 旧写法 handler_fn 为 catch-all: 无 static_dir 时全部路径进 handler, 有则非文件路径进 handler。
    /// 未命中依次回退: 路由精确匹配 -> 静态文件 -> SPA index / catch-all -> 404; 方法不匹配 405。
    /// 路由可声明 schema (r:get 第 3 参 / r:add、r:mount 路由表): 请求到达时先做参数校验,
    /// 失败自动 400 JSON ({"message","errors"}), handler 拿到已转换的 req.params/query/body。
    /// 中间件 (r:use) 只包裹 router 已注册路由; 校验在中间件之后 (洋葱最内层) 执行。
    /// 服务跑在后台任务里, 脚本结束时优雅停机 (在途请求最多等 5 s), srv:close() 立即中止
    async fn serve(
        lua: Lua,
        (addr, second, third): (String, Option<LuaValue>, Option<LuaTable>),
    ) -> LuaResult<HttpServer> {
        let mut routes = Vec::new();
        let mut catch_all = None;
        let mut middlewares = Vec::new();
        let opts;
        match second {
            Some(LuaValue::UserData(ud)) => {
                let r = ud.borrow::<HttpRouterUserData>()?;
                routes = r.routes.clone();
                middlewares = r.middlewares.clone();
                opts = third;
            }
            Some(LuaValue::Function(f)) => {
                catch_all = Some(f);
                opts = third;
            }
            Some(LuaValue::Table(t)) => {
                if third.is_some() {
                    return Err(LuaError::RuntimeError(
                        "http.serve: handler must be a function or http.router() when opts is the third argument"
                            .into(),
                    ));
                }
                opts = Some(t);
            }
            Some(v) => {
                return Err(LuaError::RuntimeError(format!(
                    "http.serve: handler must be a function or http.router(), got {}",
                    v.type_name()
                )));
            }
            None => opts = third,
        }
        let (static_dir, spa) = match opts {
            Some(t) => (
                t.get::<Option<String>>("static_dir")?,
                t.get::<Option<bool>>("spa")?.unwrap_or(true),
            ),
            None => (None, true),
        };
        if routes.is_empty() && catch_all.is_none() && static_dir.is_none() {
            return Err(LuaError::RuntimeError(
                "http.serve: needs a router, a handler or static_dir".into(),
            ));
        }
        let mut spa_index = None;
        if let Some(dir) = &static_dir {
            let ok = tokio::fs::metadata(dir)
                .await
                .map(|m| m.is_dir())
                .unwrap_or(false);
            if !ok {
                return Err(LuaError::RuntimeError(format!(
                    "http.serve: static_dir is not a directory: {dir}"
                )));
            }
            if spa {
                spa_index = tokio::fs::read(std::path::Path::new(dir).join("index.html"))
                    .await
                    .ok();
            }
        }
        let listener = tokio::net::TcpListener::bind(&addr)
            .await
            .with_context(|| format!("http serve {addr} failed"))?;
        let bound = listener.local_addr()?.to_string();

        let mut app = Router::new();
        for route in routes {
            let method_router = match route.filter {
                Some(f) => on(f, lua_route),
                None => any(lua_route),
            };
            app = app.route(
                &route.path,
                method_router.with_state(Arc::new(RouteCtx {
                    lua: lua.clone(),
                    handler: route.handler,
                    middlewares: middlewares.clone(),
                    schema: route.schema,
                })),
            );
        }
        let st = Arc::new(ServerState { spa_index });
        let has_handler = catch_all.is_some();
        // 未命中路由的回落: 给了 catch-all handler 就进 handler, 否则走 SPA 规则
        let fallback = match catch_all {
            Some(h) => any(lua_route_plain).with_state(Arc::new(RouteCtx {
                lua: lua.clone(),
                handler: h,
                middlewares: vec![],
                schema: None,
            })),
            None => any(spa_route).with_state(st.clone()),
        };
        if let Some(dir) = &static_dir {
            app = app.fallback_service(
                ServeDir::new(dir)
                    // 默认 false: POST 到非文件路径会得 405 而进不了回落
                    .call_fallback_on_method_not_allowed(true)
                    // 用 fallback 不用 not_found_service: 后者会把回落响应状态强制改成 404
                    .fallback(fallback),
            );
        } else if has_handler {
            app = app.fallback_service(fallback);
        }
        // 无 static_dir 且无 catch-all: 未命中走 axum 默认 404

        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(());
        let rs = RuntimeState::get(&lua);
        let report_state = rs.clone();
        let join = tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.changed().await;
                })
                .await
            {
                // accept 层错误 axum 内部已处理并继续, 这里只报 serve 自身的失败
                report_state
                    .report_error("http.server", &e.to_string())
                    .await;
            }
        });
        let abort = join.abort_handle();
        // 名字含实际端口: 多个 server 互不替换
        rs.track(&format!("http/server/{bound}"), abort.clone());
        let join = Arc::new(Mutex::new(Some(join)));
        let shutdown_handle = shutdown_tx.clone();
        rs.on_shutdown(Box::new(move || {
            let (join, tx) = (join.clone(), shutdown_tx.clone());
            Box::pin(async move {
                let _ = tx.send(());
                let inner = join.lock().unwrap().take();
                if let Some(j) = inner {
                    let _ = tokio::time::timeout(GRACEFUL_SHUTDOWN, j).await;
                }
            })
        }));
        Ok(HttpServer {
            addr: bound,
            shutdown_tx: shutdown_handle,
        })
    }

    /// 单个请求 -> 响应; 任何一步出错都转成 413/400/404/500 响应, 不让连接任务失败
    /// (400 = 路由 schema 校验失败, 由 validate::bad_request 生成, 见 dispatch)
    async fn handle(
        ctx: Arc<RouteCtx>,
        params: HashMap<String, String>,
        req: Request<Body>,
    ) -> Response<Body> {
        let (parts, body) = req.into_parts();
        let bytes = match BodyExt::collect(Limited::new(body, MAX_REQUEST_BYTES)).await {
            Ok(c) => c.to_bytes(),
            Err(_) => return Self::response(413, &[], b"request body too large"),
        };
        let lua = &ctx.lua;
        let req_table = match lua.create_table() {
            Ok(t) => t,
            Err(_) => return Self::response(500, &[], b"internal error"),
        };
        let build = (|| -> LuaResult<()> {
            req_table.set("method", parts.method.as_str())?;
            req_table.set(
                "path",
                parts
                    .uri
                    .path_and_query()
                    .map(|p| p.to_string())
                    .unwrap_or_default(),
            )?;
            let headers = lua.create_table()?;
            for (k, v) in parts.headers.iter() {
                headers.set(
                    k.as_str().to_string(),
                    String::from_utf8_lossy(v.as_bytes()).to_string(),
                )?;
            }
            req_table.set("headers", headers)?;
            req_table.set("body", lua.create_string(&bytes)?)?;
            let params_table = lua.create_table()?;
            for (k, v) in &params {
                params_table.set(k.as_str(), v.as_str())?;
            }
            req_table.set("params", params_table)?;
            // query 恒有 (无 query 为空表); 与 std/uri.rs::parse_query 同语义
            req_table.set("query", parse_query(lua, parts.uri.query().unwrap_or(""))?)?;
            Ok(())
        })();
        let result = match build {
            Ok(()) => Self::dispatch(ctx, req_table, 0).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(t) => {
                let resp = (|| -> LuaResult<Response<Body>> {
                    let status: Option<u16> = t.get("status")?;
                    let headers: Option<LuaTable> = t.get("headers")?;
                    let body: Option<LuaString> = t.get("body")?;
                    let mut builder = Response::builder().status(status.unwrap_or(200));
                    if let Some(h) = &headers {
                        for pair in h.pairs::<String, String>() {
                            let (k, v) = pair?;
                            builder = builder.header(k, v);
                        }
                    }
                    let body_bytes = body
                        .as_ref()
                        .map(|b| b.as_bytes().to_vec())
                        .unwrap_or_default();
                    builder
                        .body(Body::from(body_bytes))
                        .map_err(|e| LuaError::RuntimeError(format!("invalid response: {e}")))
                })();
                resp.unwrap_or_else(|_| Self::response(500, &[], b"invalid response table"))
            }
            Err(e) => Self::response(
                500,
                &[("content-type", "text/plain; charset=utf-8")],
                e.to_string().as_bytes(),
            ),
        }
    }

    /// 洋葱模型: 第 idx 个中间件拿到 next (执行第 idx+1 层, 链尾是 handler);
    /// 每层返回值归一化为响应表, 中间件从 next 拿到的和自己要返回的形式一致。
    /// 链尾先做路由 schema 校验: 失败直接返回 400 响应表 (不经 normalize, handler 不执行)。
    /// 返回值手动装箱: 递归 async fn 的 Send 推导与闭包义务互相引用成环, dyn 声明截断
    fn dispatch(
        ctx: Arc<RouteCtx>,
        req_table: LuaTable,
        idx: usize,
    ) -> Pin<Box<dyn Future<Output = LuaResult<LuaTable>> + Send>> {
        Box::pin(async move {
            let value = match ctx.middlewares.get(idx) {
                Some(mw) => {
                    let next = ctx.lua.create_async_function({
                        let (ctx, req_table) = (ctx.clone(), req_table.clone());
                        move |_lua, _: ()| Self::dispatch(ctx.clone(), req_table.clone(), idx + 1)
                    })?;
                    mw.call_async::<LuaValue>((req_table, next)).await?
                }
                None => {
                    // 校验位于洋葱最内层: 中间件短路先于校验, handler 内鉴权在校验之后
                    if let Some(schema) = &ctx.schema {
                        let errors = schema.apply(&ctx.lua, &req_table)?;
                        if !errors.is_empty() {
                            return Ok(bad_request(&ctx.lua, &errors)?);
                        }
                    }
                    ctx.handler.call_async::<LuaValue>((req_table,)).await?
                }
            };
            Self::normalize(&ctx.lua, value)
        })
    }

    /// 返回值归一化为响应表: string -> 200 text/plain, nil -> 404, 其他非表值 -> 200 空体
    fn normalize(lua: &Lua, value: LuaValue) -> LuaResult<LuaTable> {
        let (status, content_type, body): (u16, Option<&str>, Option<LuaString>) = match value {
            LuaValue::Table(t) => return Ok(t),
            LuaValue::String(s) => (200, Some("text/plain; charset=utf-8"), Some(s)),
            LuaValue::Nil => (404, None, Some(lua.create_string(b"not found")?)),
            _ => (200, None, None),
        };
        let t = lua.create_table()?;
        t.set("status", status)?;
        if let Some(ct) = content_type {
            let headers = lua.create_table()?;
            headers.set("content-type", ct)?;
            t.set("headers", headers)?;
        }
        t.set("body", body)?;
        Ok(t)
    }

    fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> Response<Body> {
        let mut builder = Response::builder().status(status);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        builder
            .body(Body::from(body.to_vec()))
            .unwrap_or_else(|_| Response::new(Body::empty()))
    }
}

/// 已注册路由的请求入口: 提取路径参数 (已 percent-decode) 后交给 Lua handler
async fn lua_route(
    State(ctx): State<Arc<RouteCtx>>,
    Path(params): Path<HashMap<String, String>>,
    req: Request<Body>,
) -> Response<Body> {
    HttpModule::handle(ctx, params, req).await
}

/// catch-all 的请求入口: axum 对未命中路径的 fallback 不注入路径参数,
/// 带 Path 提取器会被拒成 500, 所以不能复用 lua_route
async fn lua_route_plain(State(ctx): State<Arc<RouteCtx>>, req: Request<Body>) -> Response<Body> {
    HttpModule::handle(ctx, HashMap::new(), req).await
}

/// 无 catch-all 时的回落: SPA 规则 — 仅 GET/HEAD 且路径末段不含 "." 时回 index.html, 其余 404
async fn spa_route(State(st): State<Arc<ServerState>>, req: Request<Body>) -> Response<Body> {
    let get_like = req.method() == Method::GET || req.method() == Method::HEAD;
    let last = req.uri().path().rsplit('/').next().unwrap_or("");
    if get_like && !last.contains('.') {
        if let Some(index) = &st.spa_index {
            return HttpModule::response(
                200,
                &[("content-type", "text/html; charset=utf-8")],
                index,
            );
        }
    }
    HttpModule::response(404, &[], b"not found")
}

/// form 编码 query -> table; 重复键合并为数组 (与 std/uri.rs::parse_query 同语义)
fn parse_query(lua: &Lua, s: &str) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    for (k, v) in form_urlencoded::parse(s.as_bytes()) {
        let k = k.into_owned();
        let v = v.into_owned();
        match t.raw_get::<LuaValue>(k.as_str())? {
            LuaValue::Nil => t.raw_set(k.as_str(), v)?,
            LuaValue::Table(arr) => arr.raw_set(arr.raw_len() as i64 + 1, v)?,
            prev => {
                let arr = lua.create_table()?;
                arr.raw_set(1_i64, prev)?;
                arr.raw_set(2_i64, v)?;
                t.raw_set(k.as_str(), arr)?;
            }
        }
    }
    Ok(t)
}

/// 注册服务端 API 到模块表
pub(crate) fn register(lua: &'static Lua, module: &LuaTable) -> anyhow::Result<()> {
    lua.register_userdata_type::<HttpRouterUserData>(|_| {})?;
    lua.register_userdata_type::<HttpServer>(|_| {})?;
    module.set("serve", lua.create_async_function(HttpModule::serve)?)?;
    module.set(
        "router",
        lua.create_function(|_lua, _: ()| Ok(HttpRouterUserData::new()))?,
    )?;
    // JSON 响应助手: { status, headers = { ["content-type"] = "application/json", ... }, body = JSON }
    module.set(
        "json",
        lua.create_function(
            |lua, (data, status, headers): (LuaValue, Option<u16>, Option<LuaTable>)| {
                let j: serde_json::Value = lua
                    .from_value_with(
                        data,
                        mlua::DeserializeOptions::default().encode_empty_tables_as_array(true),
                    )
                    .map_err(|e| {
                        LuaError::SerializeError(format!("table conversion to json error: {e}"))
                    })?;
                let body = serde_json::to_string(&j).map_err(|e| {
                    LuaError::SerializeError(format!("table conversion to json error: {e}"))
                })?;
                let t = lua.create_table()?;
                t.raw_set("status", status.unwrap_or(200))?;
                let h = lua.create_table()?;
                h.raw_set("content-type", "application/json")?;
                if let Some(headers) = headers {
                    for pair in headers.pairs::<String, String>() {
                        let (k, v) = pair?;
                        h.raw_set(k, v)?;
                    }
                }
                t.raw_set("headers", h)?;
                t.raw_set("body", body)?;
                Ok(t)
            },
        )?,
    )?;
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    #[cfg(feature = "http-client")]
    use crate::module::http::client::CLIENT;
    use crate::module::testing;
    #[cfg(feature = "http-client")]
    use serde_json::json;

    /// 每个用例独立的临时目录
    async fn temp_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rua-http-{}", uuid::Uuid::new_v4()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        dir
    }

    /// Windows 反斜杠会毁掉 Lua 字面量, 统一转成正斜杠
    fn lua_path(dir: &std::path::Path) -> String {
        dir.to_string_lossy().replace('\\', "/")
    }

    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_handles_requests() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local srv = http.serve('127.0.0.1:0', function(req)
            if req.path == '/json' then
                return { status = 201, headers = { ['content-type'] = 'application/json' }, body = '{"ok":true}' }
            end
            if req.path == '/err' then error('boom') end
            if req.path == '/nil' then return nil end
            assert(next(req.params) == nil)
            return req.method .. ' ' .. req.body
        end)
        addr_global = srv:addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let addr = lua.globals().get::<String>("addr_global").unwrap();
        let base = format!("http://{addr}");
        let res = CLIENT
            .post(format!("{base}/x"))
            .body("there")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "POST there");
        let res = CLIENT.get(format!("{base}/json")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 201);
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "application/json"
        );
        assert_eq!(res.text().await.unwrap(), r#"{"ok":true}"#);
        let res = CLIENT.get(format!("{base}/err")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 500);
        // handler 返回 nil -> 404
        let res = CLIENT.get(format!("{base}/nil")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 404);
        RuntimeState::get(lua).shutdown().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(CLIENT.get(format!("{base}/x")).send().await.is_err());
    }

    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_middleware_chain() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:get('/ok', function(req) return 'hi ' .. req.trace end)
        r:get('/err', function() error('boom') end)
        r:get('/err2', function() error('boom') end)
        r:get('/nil', function() return nil end)
        r:get('/secret', function() secret_hit = true; return 's' end)
        -- 注册顺序 = 执行顺序, 先注册的在外层
        r:use(function(req, next)
            if req.path == '/secret' then return { status = 401, body = 'no' } end -- 短路
            req.trace = 'a'
            local res = next(req) -- 统一响应表
            assert(type(res) == 'table', 'next returns a response table')
            res.headers = res.headers or {}
            res.headers['x-trace'] = req.trace
            return res
        end)
        r:use(function(req, next)
            assert(req.trace == 'a', 'outer middleware ran first')
            req.trace = req.trace .. 'b'
            if req.path == '/err' then
                local ok, res = pcall(next, req) -- handler 出错在 next 处抛出, 可 pcall
                if not ok then return { status = 500, body = 'caught' } end
                return res
            end
            return next(req)
        end)
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let addr = lua.globals().get::<String>("addr_global").unwrap();
        let base = format!("http://{addr}");
        let get = |path: &str| CLIENT.get(format!("{base}{path}")).send();
        // string 归一化为 200 text/plain, 外层先于内层执行, req 改动对 handler 可见, 外层改 headers 生效
        let res = get("/ok").await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.headers().get("x-trace").unwrap(), "ab");
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(res.text().await.unwrap(), "hi ab");
        // handler 出错: pcall(next) 可捕获并替换响应
        let res = get("/err").await.unwrap();
        assert_eq!(res.status().as_u16(), 500);
        assert_eq!(res.text().await.unwrap(), "caught");
        // 不 pcall: 错误穿透整条链 -> 500
        let res = get("/err2").await.unwrap();
        assert_eq!(res.status().as_u16(), 500);
        // nil -> 404 经链传回
        let res = get("/nil").await.unwrap();
        assert_eq!(res.status().as_u16(), 404);
        assert_eq!(res.text().await.unwrap(), "not found");
        // 外层短路: 内层与 handler 都不执行
        let res = get("/secret").await.unwrap();
        assert_eq!(res.status().as_u16(), 401);
        assert_eq!(res.text().await.unwrap(), "no");
        assert!(
            lua.globals()
                .get::<Option<bool>>("secret_hit")
                .unwrap()
                .is_none()
        );
        RuntimeState::get(lua).shutdown().await;
    }

    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_routes_with_static() {
        let dir = temp_dir().await;
        tokio::fs::write(dir.join("index.html"), "<h1>spa</h1>")
            .await
            .unwrap();
        tokio::fs::create_dir_all(dir.join("assets")).await.unwrap();
        tokio::fs::write(dir.join("assets/app.js"), "console.log(1)")
            .await
            .unwrap();
        let lua = testing::lua_with::<HttpModule>();
        lua.load(format!(
            r#"
        local http = require('http')
        local r = http.router()
        r:get('/api/ping', function(req) return 'ping:' .. req.method end)
        r:get('/api/users/{{id}}', function(req) return 'user ' .. req.params.id end)
        r:post('/api/users', function(req) return {{ status = 201, body = 'created ' .. req.body }} end)
        addr_global = http.serve('127.0.0.1:0', r, {{ static_dir = '{dir}' }}):addr()
        "#,
            dir = lua_path(&dir)
        ))
        .exec_async()
        .await
        .unwrap();
        let addr = lua.globals().get::<String>("addr_global").unwrap();
        let base = format!("http://{addr}");
        // 精确路由
        let res = CLIENT.get(format!("{base}/api/ping")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "ping:GET");
        // 路径参数
        let res = CLIENT
            .get(format!("{base}/api/users/42"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "user 42");
        // 参数已 percent-decode
        let res = CLIENT
            .get(format!("{base}/api/users/a%20b"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.text().await.unwrap(), "user a b");
        // POST 路由 + 自定义状态码
        let res = CLIENT
            .post(format!("{base}/api/users"))
            .body("tom")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        assert_eq!(res.text().await.unwrap(), "created tom");
        // 已注册路径但方法不匹配 -> 405
        let res = CLIENT
            .delete(format!("{base}/api/ping"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 405);
        // 未命中且末段无 "." -> SPA index
        let res = CLIENT.get(format!("{base}/api/nope")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "<h1>spa</h1>");
        // 末段有 "." -> 404
        let res = CLIENT
            .get(format!("{base}/api/nope.json"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 404);
        // 静态文件
        let res = CLIENT
            .get(format!("{base}/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert!(
            res.headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("text/javascript")
        );
        assert_eq!(res.text().await.unwrap(), "console.log(1)");
        // 根路径 -> index.html
        let res = CLIENT.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(res.text().await.unwrap(), "<h1>spa</h1>");
        // 非 API 路径无 "." -> SPA
        let res = CLIENT.get(format!("{base}/users/42")).send().await.unwrap();
        assert_eq!(res.text().await.unwrap(), "<h1>spa</h1>");
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }

    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_static_only_and_multiple_servers() {
        let dir = temp_dir().await;
        tokio::fs::write(dir.join("index.html"), "<h1>spa</h1>")
            .await
            .unwrap();
        tokio::fs::create_dir_all(dir.join("assets")).await.unwrap();
        tokio::fs::write(dir.join("assets/app.js"), "console.log(1)")
            .await
            .unwrap();
        let lua = testing::lua_with::<HttpModule>();
        lua.load(format!(
            r#"
        local http = require('http')
        srv1_global = http.serve('127.0.0.1:0', {{ static_dir = '{dir}', spa = false }})
        srv2_global = http.serve('127.0.0.1:0', function() return 'two' end)
        addr1_global = srv1_global:addr()
        addr2_global = srv2_global:addr()
        "#,
            dir = lua_path(&dir)
        ))
        .exec_async()
        .await
        .unwrap();
        let g = lua.globals();
        let base1 = format!("http://{}", g.get::<String>("addr1_global").unwrap());
        let base2 = format!("http://{}", g.get::<String>("addr2_global").unwrap());
        // 纯静态
        let res = CLIENT
            .get(format!("{base1}/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        // spa = false: 未命中直接 404
        let res = CLIENT
            .get(format!("{base1}/users/42"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 404);
        // 第二个 server 的 catch-all
        let res = CLIENT.get(format!("{base2}/")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "two");
        // 关掉 srv1 不影响 srv2
        lua.load("srv1_global:close()").exec_async().await.unwrap();
        // 空闲连接被关闭需要一拍
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(CLIENT.get(format!("{base1}/x")).send().await.is_err());
        let res = CLIENT.get(format!("{base2}/")).send().await.unwrap();
        assert_eq!(res.text().await.unwrap(), "two");
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }

    #[tokio::test]
    async fn serve_rejects_bad_args() {
        let lua = testing::lua_with::<HttpModule>();
        let dir = temp_dir().await;
        lua.load(format!(
            r#"
        local http = require('http')
        local function fn() return 'x' end
        local r = http.router()
        local bad = {{
            function() http.serve('127.0.0.1:0') end,
            function() http.serve('127.0.0.1:0', http.router()) end,
            function() http.serve('127.0.0.1:0', {{ static_dir = '{dir}/no-such-dir' }}) end,
            function() http.serve('127.0.0.1:0', {{ static_dir = '{dir}' }}, {{}}) end,
            function() r.get(r, 'users', fn) end,
            function() r.get(r, '/x/{{bad', fn) end,
            function() r.get(r, '/x/{{id}}/{{id}}', fn) end,
            function() r.use(r, 'notfn') end,
            function() r.get(r, '/x', fn, 'notatable') end,
            function() r.get(r, '/x', fn, {{ body = {{ name = {{ type = 'strng' }} }} }}) end,
            function() r.get(r, '/x', fn, {{ query = {{ page = {{ type = 'integer', fields = {{}} }} }} }}) end,
            function() r.get(r, '/x', fn, {{ params = {{ id = {{ type = 'table' }} }} }}) end,
            function() r.get(r, '/x', fn, {{ query = {{ tag = {{ type = 'array', items = {{ type = 'table' }} }} }} }}) end,
            function() r.get(r, '/x', fn, {{ body = {{ name = {{ type = 'string', pattern = '%' }} }} }}) end,
            function() r.get(r, '/x', fn, {{ headers = {{}} }}) end,
            function() r.get(r, '/x', fn, {{ body = {{ name = {{ type = 'string', foo = 1 }} }} }}) end,
            function() r.get(r, '/x', fn, {{ body = {{ name = {{ type = 'integer', min_len = 1 }} }} }}) end,
        }}
        for i, f in ipairs(bad) do
            assert(not pcall(f), 'case ' .. i .. ' should fail')
        end
        -- 重复注册: 首次必须成功, 再次注册同形状路径才报错
        assert(pcall(function() r.get(r, '/x', fn) end), 'first /x should register')
        assert(not pcall(function() r.get(r, '/x', fn) end))
        assert(pcall(function() r.get(r, '/y/{{id}}', fn) end), 'first /y/{{id}} should register')
        assert(not pcall(function() r.get(r, '/y/{{name}}', fn) end))
        "#,
            dir = lua_path(&dir)
        ))
        .exec_async()
        .await
        .unwrap();
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }

    /// schema 校验: 类型转换 + 约束检查 + 400 JSON 逐字段错误
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_schema_validation() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:post('/api/users/{id}', function(req)
            local q, b = req.query, req.body
            return table.concat({ tostring(req.params.id), tostring(q.page), tostring(q.ratio or ''), tostring(q.sort or ''),
                b.name, tostring(b.active), table.concat(b.tags or {}, ','), tostring(b.address and b.address.city) }, '|')
        end, {
            params = { id = 'integer' },
            query = {
                page = { type = 'integer', optional = true, default = 1, min = 1, max = 100 },
                ratio = { type = 'number', optional = true },
                sort = { type = 'string', enum = { 'asc', 'desc' }, optional = true },
                tag = { type = 'array', items = 'string', optional = true },
            },
            body = {
                name = { type = 'string', min_len = 1, max_len = 5, pattern = '^%a' },
                age = { type = 'integer', optional = true },
                active = { type = 'boolean', optional = true, default = false },
                tags = { type = 'array', items = 'string', optional = true },
                address = { type = 'table', optional = true, fields = { city = 'string' } },
            },
        })
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let base = format!(
            "http://{}",
            lua.globals().get::<String>("addr_global").unwrap()
        );
        // 全字段: 路径参数转 integer, query 转 integer/number/数组, body 转 boolean/嵌套 table
        let res = CLIENT
            .post(format!(
                "{base}/api/users/42?page=3&ratio=0.5&tag=a&tag=b&sort=desc"
            ))
            .body(r#"{"name":"bob","tags":["x"],"address":{"city":"nj"}}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(res.text().await.unwrap(), "42|3|0.5|desc|bob|false|x|nj");
        // default / optional 缺省 / query 单值数组
        let res = CLIENT
            .post(format!("{base}/api/users/42?tag=a"))
            .body(r#"{"name":"bob"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "42|1|||bob|false||nil");
        // 整数值 number (Str 源) -> Integer
        let res = CLIENT
            .post(format!("{base}/api/users/42?ratio=2"))
            .body(r#"{"name":"bob"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "42|1|2||bob|false||nil");
        // 多字段失败: params/query/body 错误全部收集, 400 JSON
        let res = CLIENT
            .post(format!("{base}/api/users/abc?page=0&sort=x"))
            .body(r#"{"name":"","age":1.5,"tags":"x"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 400);
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "application/json"
        );
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(
            v,
            json!({"message": "invalid request", "errors": {
                "id": "must be an integer",
                "page": "must be >= 1",
                "sort": "must be one of: asc, desc",
                "name": "length must be >= 1",
                "age": "must be an integer",
                "tags": "must be an array",
            }})
        );
        // 非法 JSON
        let res = CLIENT
            .post(format!("{base}/api/users/42"))
            .body("{bad")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 400);
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert!(
            v["errors"]["body"]
                .as_str()
                .unwrap()
                .starts_with("invalid json: ")
        );
        // 空体 / 非对象 JSON
        let res = CLIENT
            .post(format!("{base}/api/users/42"))
            .send()
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(v["errors"]["body"], "required");
        let res = CLIENT
            .post(format!("{base}/api/users/42"))
            .body("[1]")
            .send()
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(v["errors"]["body"], "must be a json object");
        // 嵌套路径错误: address.city / tags.1
        let res = CLIENT
            .post(format!("{base}/api/users/42"))
            .body(r#"{"name":"bob","address":{"city":5}}"#)
            .send()
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(v["errors"]["address.city"], "must be a string");
        let res = CLIENT
            .post(format!("{base}/api/users/42"))
            .body(r#"{"name":"bob","tags":[1]}"#)
            .send()
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(v["errors"]["tags.1"], "must be a string");
        RuntimeState::get(&lua).shutdown().await;
    }

    /// 无 schema 的路由也有 req.query (无 query 为空表, 重复键转数组)
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_query_without_schema() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:get('/plain', function(req) return type(req.query.id) .. '|' .. type(req.query.tag) end)
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let base = format!(
            "http://{}",
            lua.globals().get::<String>("addr_global").unwrap()
        );
        let get = |path: &str| CLIENT.get(format!("{base}{path}")).send();
        assert_eq!(
            get("/plain?id=42").await.unwrap().text().await.unwrap(),
            "string|nil"
        );
        assert_eq!(
            get("/plain").await.unwrap().text().await.unwrap(),
            "nil|nil"
        );
        assert_eq!(
            get("/plain?tag=a&tag=b")
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "nil|table"
        );
        assert_eq!(
            get("/plain?id=1&tag=a")
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "string|string"
        );
        RuntimeState::get(&lua).shutdown().await;
    }

    /// 校验在中间件之后 (洋葱最内层): 短路先于校验, 中间件可改写 400 响应
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_schema_after_middleware() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:get('/v/{id}', function() return 'ok' end, { params = { id = 'integer' } })
        r:use(function(req, next)
            if req.headers['x-token'] ~= 'secret' then return { status = 401, body = 'no' } end
            local res = next(req)
            if res.status == 400 then
                res.headers = res.headers or {}
                res.headers['x-errors'] = '1'
            end
            return res
        end)
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let base = format!(
            "http://{}",
            lua.globals().get::<String>("addr_global").unwrap()
        );
        // 无 token: 中间件短路, 校验未执行
        let res = CLIENT.get(format!("{base}/v/abc")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 401);
        assert_eq!(res.text().await.unwrap(), "no");
        // 有 token + 非法参数: 400, 中间件改写响应头, errors 可见
        let res = CLIENT
            .get(format!("{base}/v/abc"))
            .header("x-token", "secret")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 400);
        assert_eq!(res.headers().get("x-errors").unwrap(), "1");
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(v["errors"]["id"], "must be an integer");
        // 有 token + 合法参数
        let res = CLIENT
            .get(format!("{base}/v/1"))
            .header("x-token", "secret")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "ok");
        RuntimeState::get(&lua).shutdown().await;
    }

    /// http.json 响应助手
    #[tokio::test]
    async fn json_helper() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local j = http.json({ a = 1 })
        assert(j.status == 200, 'default status')
        assert(j.headers['content-type'] == 'application/json', 'default content-type')
        assert(j.body == '{"a":1}', 'body: ' .. j.body)
        local j2 = http.json({ a = 1 }, 404, { ['x-y'] = 'z' })
        assert(j2.status == 404, 'custom status')
        assert(j2.headers['x-y'] == 'z', 'extra header')
        assert(j2.headers['content-type'] == 'application/json', 'content-type kept')
        local j3 = http.json({}, 200, { ['content-type'] = 'text/x' })
        assert(j3.headers['content-type'] == 'text/x', 'content-type overridden')
        assert(not pcall(http.json, { f = function() end }), 'unserializable raises')
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    /// r:add 路由表 + r:mount 递归挂载 (含 `_`/`.` 跳过与 schema)
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn router_add_and_mount() {
        let dir = temp_dir().await;
        tokio::fs::write(
            dir.join("todos.get.lua"),
            r#"return { method = "get", path = "/todos", handler = function() return "list" end }"#,
        )
        .await
        .unwrap();
        tokio::fs::write(
            dir.join("todo.post.lua"),
            r#"return { method = "post", path = "/todo", body = { title = { type = "string", min_len = 1 } }, handler = function(req) return "created " .. req.body.title end }"#,
        )
        .await
        .unwrap();
        tokio::fs::create_dir_all(dir.join("todo")).await.unwrap();
        tokio::fs::write(
            dir.join("todo/{id}.get.lua"),
            r#"return { method = "get", path = "/todo/{id}", params = { id = "integer" }, handler = function(req) return "todo " .. req.params.id end }"#,
        )
        .await
        .unwrap();
        tokio::fs::write(dir.join("_helper.lua"), "return {}")
            .await
            .unwrap();
        tokio::fs::write(dir.join("notes.txt"), "not lua")
            .await
            .unwrap();
        tokio::fs::write(
            dir.join(".hidden.lua"),
            r#"return { method = "get", path = "/hidden", handler = function() return "hidden" end }"#,
        )
        .await
        .unwrap();
        tokio::fs::create_dir_all(dir.join("_sub")).await.unwrap();
        tokio::fs::write(
            dir.join("_sub/x.get.lua"),
            r#"return { method = "get", path = "/sub", handler = function() return "sub" end }"#,
        )
        .await
        .unwrap();
        let lua = testing::lua_with::<HttpModule>();
        lua.load(format!(
            r#"
        local http = require('http')
        local r = http.router()
        mount_count_global = r:mount('{dir}')
        r:add({{ method = 'put', path = '/x', handler = function() return 'put' end }})
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
            dir = lua_path(&dir)
        ))
        .exec_async()
        .await
        .unwrap();
        // 3 个 handler 文件 (_helper.lua / .hidden.lua / _sub/ 跳过, notes.txt 非 lua)
        assert_eq!(lua.globals().get::<i64>("mount_count_global").unwrap(), 3);
        let base = format!(
            "http://{}",
            lua.globals().get::<String>("addr_global").unwrap()
        );
        // 挂载的路由
        let res = CLIENT.get(format!("{base}/todos")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "list");
        // r:add 的路由与挂载混用
        let res = CLIENT.put(format!("{base}/x")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "put");
        // 挂载文件里的 body schema
        let res = CLIENT
            .post(format!("{base}/todo"))
            .body(r#"{"title":"a"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "created a");
        let res = CLIENT
            .post(format!("{base}/todo"))
            .body(r#"{"title":""}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 400);
        // 挂载文件里的 params schema
        let res = CLIENT.get(format!("{base}/todo/7")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "todo 7");
        let res = CLIENT.get(format!("{base}/todo/abc")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 400);
        // 跳过的文件不产生路由
        for path in ["/_helper", "/.hidden", "/sub", "/hidden"] {
            let res = CLIENT.get(format!("{base}{path}")).send().await.unwrap();
            assert_eq!(res.status().as_u16(), 404, "path {path} should miss");
        }
        RuntimeState::get(&lua).shutdown().await;
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }

    /// r:add 对非法路由表的校验
    #[tokio::test]
    async fn router_rejects_bad_route_tables() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local function fn() return 'x' end
        local r = http.router()
        local bad = {
            function() r:add({}) end,
            function() r:add({ method = 'pst', path = '/x', handler = fn }) end,
            function() r:add({ method = 'get', handler = fn }) end,
            function() r:add({ method = 'get', path = '/x' }) end,
            function() r:add({ method = 'get', path = '/x', handler = fn, bodi = {} }) end,
            function() r:add('str') end,
        }
        for i, f in ipairs(bad) do
            assert(not pcall(f), 'case ' .. i .. ' should fail')
        end
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    /// r:mount 错误路径: 不存在 / 非 table / 语法错 / 缺 method / 重复路由; 失败即整次不登记
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_mount_errors() {
        let dir = temp_dir().await;
        for name in ["b", "c", "d", "e"] {
            tokio::fs::create_dir_all(dir.join(name)).await.unwrap();
        }
        tokio::fs::write(
            dir.join("b/a.get.lua"),
            r#"return { method = "get", path = "/a", handler = function() return 'a' end }"#,
        )
        .await
        .unwrap();
        tokio::fs::write(dir.join("b/b.lua"), "return 1")
            .await
            .unwrap();
        tokio::fs::write(dir.join("c/c.lua"), "return {")
            .await
            .unwrap();
        tokio::fs::write(
            dir.join("d/d.lua"),
            r#"local function fn() return 'x' end return { path = '/d', handler = fn }"#,
        )
        .await
        .unwrap();
        tokio::fs::write(
            dir.join("e/e.lua"),
            r#"return { method = 'get', path = '/x', handler = function() return 'x' end }"#,
        )
        .await
        .unwrap();
        tokio::fs::write(
            dir.join("e/f.lua"),
            r#"return { method = 'get', path = '/x', handler = function() return 'y' end }"#,
        )
        .await
        .unwrap();
        let lua = testing::lua_with::<HttpModule>();
        lua.load(format!(
            r#"
        local http = require('http')
        local function fn() return 'x' end
        local r = http.router()
        r:get('/inline', fn)
        local bad = {{
            {{ mount = '{dir}/no-such', want = 'mount path does not exist' }},
            {{ mount = '{dir}/b', want = 'must return a route table', want2 = 'b.lua' }},
            {{ mount = '{dir}/c', want = 'c.lua' }},
            {{ mount = '{dir}/d', want = 'method', want2 = 'd.lua' }},
            {{ mount = '{dir}/e', want = 'route already registered', want2 = 'f.lua' }},
        }}
        for i, case in ipairs(bad) do
            local ok, err = pcall(function() return r:mount(case.mount) end)
            assert(not ok, 'case ' .. i .. ' should fail')
            err = tostring(err)
            assert(err:find(case.want, 1, true), 'case ' .. i .. ': [' .. err .. ']')
            if case.want2 then
                assert(err:find(case.want2, 1, true), 'case ' .. i .. ': [' .. err .. ']')
            end
        end
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
            dir = lua_path(&dir)
        ))
        .exec_async()
        .await
        .unwrap();
        // 全有或全无: mount 失败后 /a 未登记, 已内联的 /inline 不受影响
        let base = format!(
            "http://{}",
            lua.globals().get::<String>("addr_global").unwrap()
        );
        let res = CLIENT.get(format!("{base}/a")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 404);
        let res = CLIENT.get(format!("{base}/inline")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "x");
        RuntimeState::get(&lua).shutdown().await;
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }

    /// 挂载 examples/http/handlers (cwd = crate 根, 同 contract_tests 前提)
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn serve_mounts_example_handlers() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        package.path = 'examples/http/?.lua;' .. package.path
        local http = require('http')
        local r = http.router()
        count_global = r:mount('examples/http/handlers')
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        // todos_get / todo_create / todo_get / search (_store.lua 跳过)
        assert_eq!(lua.globals().get::<i64>("count_global").unwrap(), 4);
        let base = format!(
            "http://{}",
            lua.globals().get::<String>("addr_global").unwrap()
        );
        let res = CLIENT
            .get(format!("{base}/api/todos"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "[]");
        let res = CLIENT
            .post(format!("{base}/api/todo"))
            .body(r#"{"title":"a"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        assert_eq!(res.headers().get("location").unwrap(), "/api/todo/1");
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(v["id"], 1);
        let res = CLIENT
            .get(format!("{base}/api/todo/1"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let res = CLIENT
            .get(format!("{base}/api/todo/abc"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 400);
        let res = CLIENT
            .get(format!("{base}/api/search?q=x"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        let v: serde_json::Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
        assert_eq!(v["page"], 1);
        RuntimeState::get(&lua).shutdown().await;
    }
}
