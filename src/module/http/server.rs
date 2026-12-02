//! HTTP 服务端: http.router (按方法+路径注册) + http.serve (axum) + 静态文件/SPA 托管
use std::{
    collections::{HashMap, HashSet},
    future::Future,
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
use mlua::prelude::*;
use tower_http::services::ServeDir;

use super::http::HttpModule;
use crate::core::state::RuntimeState;

/// serve 的请求体上限, 超限直接 413
const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;
/// 脚本结束时的优雅停机上限; 超时后由 RuntimeState::shutdown 的任务中止兜底
const GRACEFUL_SHUTDOWN: Duration = Duration::from_secs(5);

/// http.router() 返回的路由对象: 按方法+路径注册 Lua handler
/// (filter 为 None 表示 all; axum 没有 match-everything 的 MethodFilter, any() 走 MethodRouter 的 fallback)
#[derive(Clone)]
pub struct HttpRouterUserData {
    routes: Vec<(Option<MethodFilter>, String, LuaFunction)>,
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

    /// 校验路径语法并检查冲突后再登记 (axum 的 route 对非法/冲突路径直接 panic,
    /// release 下 panic = "abort" 会杀进程, 必须先拦)
    fn push(
        &mut self,
        name: &str,
        filter: Option<MethodFilter>,
        path: &str,
        handler: LuaFunction,
    ) -> LuaResult<()> {
        Self::validate_route(path)?;
        let norm = Self::normalize(path);
        if self
            .routes
            .iter()
            .any(|(_, p, _)| Self::normalize(p) == norm)
        {
            return Err(LuaError::RuntimeError(format!(
                "route already registered: {name} {path}"
            )));
        }
        self.routes.push((filter, path.to_string(), handler));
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
}

impl LuaUserData for HttpRouterUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        for (name, filter) in [
            ("get", Some(MethodFilter::GET)),
            ("post", Some(MethodFilter::POST)),
            ("put", Some(MethodFilter::PUT)),
            ("patch", Some(MethodFilter::PATCH)),
            ("delete", Some(MethodFilter::DELETE)),
            ("head", Some(MethodFilter::HEAD)),
            ("all", None),
        ] {
            methods.add_method_mut(
                name,
                move |_lua, this, (path, handler): (String, LuaFunction)| {
                    this.push(name, filter, &path, handler)
                },
            );
        }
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
    /// 中间件 (r:use) 只包裹 router 已注册路由。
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
        for (filter, path, handler) in routes {
            let method_router = match filter {
                Some(f) => on(f, lua_route),
                None => any(lua_route),
            };
            app = app.route(
                &path,
                method_router.with_state(Arc::new(RouteCtx {
                    lua: lua.clone(),
                    handler,
                    middlewares: middlewares.clone(),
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

    /// 单个请求 -> 响应; 任何一步出错都转成 413/404/500 响应, 不让连接任务失败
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
                None => ctx.handler.call_async::<LuaValue>((req_table,)).await?,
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

/// 注册服务端 API 到模块表
pub(crate) fn register(lua: &'static Lua, module: &LuaTable) -> anyhow::Result<()> {
    lua.register_userdata_type::<HttpRouterUserData>(|_| {})?;
    lua.register_userdata_type::<HttpServer>(|_| {})?;
    module.set("serve", lua.create_async_function(HttpModule::serve)?)?;
    module.set(
        "router",
        lua.create_function(|_lua, _: ()| Ok(HttpRouterUserData::new()))?,
    )?;
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::module::http::client::CLIENT;
    use crate::module::testing;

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
}
