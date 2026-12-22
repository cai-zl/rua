//! HTTP 服务端: http.router (按方法+路径注册) + http.serve (axum) + 静态文件/SPA 托管 + 反向代理 (r:proxy, 转发实现见 proxy.rs)
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::Context;
use axum::{
    Router,
    body::Body,
    extract::{
        FromRequestParts, Path, State,
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderValue, Method, Request, Response, request::Parts},
    routing::{MethodFilter, any, on},
};
use futures_util::SinkExt;
use http_body_util::{BodyExt, Limited};
use hyper::upgrade::OnUpgrade;
use mlua::UserDataRefMut;
use mlua::prelude::*;
use tokio::sync::{mpsc, watch};
use tower_http::services::ServeDir;

use super::http::HttpModule;
use super::validate::{Schema, bad_request};
use crate::core::lua_err;
use crate::core::state::RuntimeState;

/// serve 的请求体上限, 超限直接 413
const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;
/// 脚本结束时的优雅停机上限; 超时后由 RuntimeState::shutdown 的任务中止兜底
const GRACEFUL_SHUTDOWN: Duration = Duration::from_secs(5);

/// 单条 ws 连接的待发队列字节上限: 对端停止读取 (TCP 窗口关闭) 时 socket.send 一直挂起,
/// 入队超过上限即断开该连接, 否则内存随推送无限增长
const MAX_WS_QUEUE_BYTES: usize = 1024 * 1024;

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
    /// Lua handler (ws / 代理路由为 None: 前者直接升级, 后者由链尾的转发步骤接管)
    handler: Option<LuaFunction>,
    schema: Option<Arc<Schema>>,
    /// ws 路由的回调表; handler 字段存 on_message 克隆但不参与分发 (dispatch 对 ws 路由直接回 101)
    ws: Option<Arc<WsHandlers>>,
    /// 代理目标 (非代理路由为 None)
    proxy: Option<Arc<ProxyTarget>>,
    /// 路由级静态目录 (静态路由为 Some: 无 handler, 链尾直接读文件回响应表)
    static_dir: Option<Arc<String>>,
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
    #[expect(
        clippy::too_many_arguments,
        reason = "one parameter per Lua argument of the route registration API; splitting would hide the 1:1 mapping"
    )]
    fn push(
        &mut self,
        lua: &Lua,
        name: &str,
        filter: Option<MethodFilter>,
        path: &str,
        handler: Option<LuaFunction>,
        schema: Option<LuaTable>,
        ws: Option<Arc<WsHandlers>>,
        proxy: Option<Arc<ProxyTarget>>,
        static_dir: Option<Arc<String>>,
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
            ws,
            proxy,
            static_dir,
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

    /// r:proxy(prefix, upstream): prefix 下全部方法的路由, 请求流式转发到 upstream (转发见 proxy.rs::forward);
    /// prefix 为 "" 表示整站 (/{*rest}), 否则须是 "/api" 形式的字面路径; upstream 须是 http(s) 基地址 (可带路径, 不带 query/fragment)
    fn proxy(this: &mut Self, lua: &Lua, prefix: &str, upstream: &str) -> LuaResult<()> {
        #[cfg(not(feature = "http-client"))]
        {
            let _ = (this, lua, prefix, upstream);
            Err(LuaError::RuntimeError(
                "r:proxy needs the http-client feature; rebuild with --features http-client".into(),
            ))
        }
        #[cfg(feature = "http-client")]
        {
            let target = ProxyTarget::new(prefix, upstream)?;
            this.push(
                lua,
                "proxy",
                None,
                &format!("{prefix}/{{*rest}}"),
                None,
                None,
                None,
                Some(Arc::new(target)),
                None,
            )
        }
    }

    /// r:add({ path, static = 目录 }) / r:mount 文件形态: prefix 下的静态文件路由 (GET/HEAD),
    /// 请求路径剥掉 prefix 后在目录里找文件, 链尾直接读文件回响应表 (中间件照常包裹)
    fn static_route(this: &mut Self, lua: &Lua, prefix: &str, dir: &str) -> LuaResult<()> {
        validate_prefix("static", prefix)?;
        // 登记期一次性 stat (非请求路径), 目录不存在直接报错, 与 serve 的 html 检查同口径
        if !std::path::Path::new(dir).is_dir() {
            return Err(LuaError::RuntimeError(format!(
                "static dir is not a directory: {dir:?}"
            )));
        }
        this.push(
            lua,
            "static",
            None,
            &format!("{prefix}/{{*rest}}"),
            None,
            None,
            None,
            None,
            Some(Arc::new(dir.to_string())),
        )?;
        if prefix.is_empty() {
            // matchit 的空通配不匹配: "/{*rest}" 不接 "/", "/" 单独登记 (-> index.html)
            return this.push(
                lua,
                "static",
                None,
                "/",
                None,
                None,
                None,
                None,
                Some(Arc::new(dir.to_string())),
            );
        }
        // matchit 不把 "/st" 落到 "/st/{*rest}" (通配前必须有非空段): 裸前缀再登记一条 (-> index.html)。
        // 尾斜杠 "/st/" 不由静态路由接管, 落到 html/SPA/404
        this.push(
            lua,
            "static",
            None,
            prefix,
            None,
            None,
            None,
            None,
            Some(Arc::new(dir.to_string())),
        )
    }

    /// r:add(route): 登记一条路由表 — r:get/post/... 的三个参数摊成表:
    /// { method, path, handler, [params = {...}, query = {...}, body = {...}] }
    fn add(&mut self, lua: &Lua, route: &LuaTable) -> LuaResult<()> {
        let (mut method, mut path, mut handler) = (None, None, None);
        let (mut params, mut query, mut body) = (None, None, None);
        let mut proxy_upstream = None;
        let mut static_dir = None;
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
                "proxy" => match &value {
                    LuaValue::String(s) => proxy_upstream = Some(s.to_str()?.to_string()),
                    other => {
                        return Err(LuaError::RuntimeError(format!(
                            "route table 'proxy' must be an upstream url string, got {}",
                            other.type_name()
                        )));
                    }
                },
                "static" => match &value {
                    LuaValue::String(s) => static_dir = Some(s.to_str()?.to_string()),
                    other => {
                        return Err(LuaError::RuntimeError(format!(
                            "route table 'static' must be a directory path string, got {}",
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
        if let Some(dir) = static_dir {
            let path = path.ok_or_else(|| {
                LuaError::RuntimeError("route table with 'static' must have a 'path' string".into())
            })?;
            if method.is_some()
                || handler.is_some()
                || params.is_some()
                || query.is_some()
                || body.is_some()
                || proxy_upstream.is_some()
            {
                return Err(LuaError::RuntimeError(
                    "route table with 'static' takes only path and static (use one file per route kind)".into(),
                ));
            }
            return Self::static_route(self, lua, &path, &dir);
        }
        if let Some(upstream) = proxy_upstream {
            let path = path.ok_or_else(|| {
                LuaError::RuntimeError("route table with 'proxy' must have a 'path' string".into())
            })?;
            if method.is_some()
                || handler.is_some()
                || params.is_some()
                || query.is_some()
                || body.is_some()
            {
                return Err(LuaError::RuntimeError(
                    "route table with 'proxy' takes only path and proxy (all methods are forwarded)".into(),
                ));
            }
            return Self::proxy(self, lua, &path, &upstream);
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
        self.push(
            lua,
            name,
            filter,
            &path,
            Some(handler),
            schema,
            None,
            None,
            None,
        )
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
                    this.push(
                        lua,
                        name,
                        *filter,
                        &path,
                        Some(handler),
                        schema,
                        None,
                        None,
                        None,
                    )
                },
            );
        }
        // r:ws(path, handlers): GET 升级请求升级为 WebSocket; handlers = { on_message, on_connect?, on_close? }
        methods.add_method_mut("ws", |lua, this, (path, handlers): (String, LuaValue)| {
            let LuaValue::Table(t) = handlers else {
                return Err(LuaError::RuntimeError(format!(
                    "ws route handlers must be a table with on_message, got {}",
                    handlers.type_name()
                )));
            };
            let h = WsHandlers::parse(&t, "ws route")?;
            this.push(
                lua,
                "ws",
                Some(MethodFilter::GET),
                &path,
                Some(h.on_message.clone()),
                None,
                Some(Arc::new(h)),
                None,
                None,
            )
        });
        // 路由表登记 (r:add), 与内联写法等价
        methods.add_method_mut("add", |lua, this, route: LuaTable| this.add(lua, &route));
        // r:proxy(prefix, upstream): 流式反向代理 (只开 http-server 时报错指明缺的 feature)
        methods.add_method_mut(
            "proxy",
            |lua, this, (prefix, upstream): (String, String)| {
                Self::proxy(this, lua, &prefix, &upstream)
            },
        );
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

/// 代理/静态路由前缀校验: "" (整站) 或 "/api" 形式的字面路径 (两种路由共用; what 用于错误文本)
pub(super) fn validate_prefix(what: &str, prefix: &str) -> LuaResult<()> {
    if !prefix.is_empty()
        && (!prefix.starts_with('/') || prefix.ends_with('/') || prefix.contains('{'))
    {
        return Err(LuaError::RuntimeError(format!(
            "{what} prefix must be \"\" or a literal path like \"/api\" (starts with '/', no trailing '/', no '{{'): {prefix:?}"
        )));
    }
    Ok(())
}

/// 单条路由 / catch-all 的上下文, 各自一份
struct RouteCtx {
    lua: Lua,
    handler: Option<LuaFunction>,
    middlewares: Vec<LuaFunction>,
    /// 路由级参数校验 (catch-all 为 None)
    schema: Option<Arc<Schema>>,
    /// ws 路由的会话上下文 (普通路由为 None)
    ws: Option<Arc<WsCtx>>,
    /// 代理目标 (非代理路由为 None)
    proxy: Option<Arc<ProxyTarget>>,
    /// 静态路由的目录 (非静态路由为 None)
    static_dir: Option<Arc<String>>,
}

/// 代理路由的目标 (r:proxy / 路由表 proxy 字段); 只在同时开 http-client 时才会构造
#[cfg_attr(
    not(feature = "http-client"),
    allow(
        dead_code,
        reason = "proxy plumbing compiles under http-server alone but is only constructed and used with http-client"
    )
)]
pub(super) struct ProxyTarget {
    /// 被代理的路由前缀, "" 表示整站
    pub(super) prefix: String,
    /// 上游基地址 (已去末尾 /, 无 query/fragment), 请求路径剥掉 prefix 后直接拼在后面
    pub(super) upstream: String,
}

/// 代理带回来的上游响应体流: 放在响应表的 body 上时 handle 不落内存, 边收边发
#[cfg_attr(
    not(feature = "http-client"),
    allow(
        dead_code,
        reason = "proxy plumbing compiles under http-server alone but is only constructed and used with http-client"
    )
)]
pub(super) struct StreamBody(pub(super) Body);

/// 双向流的对象安全别名: trait object 不能直接组合两个非自动 trait, 用空 trait + blanket impl 汇合
#[cfg_attr(
    not(feature = "http-client"),
    allow(
        dead_code,
        reason = "proxy plumbing compiles under http-server alone but is only constructed and used with http-client"
    )
)]
pub(super) trait Duplex:
    tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin
{
}
#[cfg_attr(
    not(feature = "http-client"),
    allow(
        dead_code,
        reason = "proxy plumbing compiles under http-server alone but is only constructed and used with http-client"
    )
)]
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> Duplex for T {}

/// 协议升级 (如后端的 WebSocket) 握手成功后的上游连接: handle 回 101 给客户端后, 与客户端的升级连接接成字节隧道
#[cfg_attr(
    not(feature = "http-client"),
    allow(
        dead_code,
        reason = "proxy plumbing compiles under http-server alone but is only constructed and used with http-client"
    )
)]
pub(super) struct UpgradeTunnel(pub(super) Box<dyn Duplex>);

#[cfg_attr(
    not(feature = "http-client"),
    allow(
        dead_code,
        reason = "proxy plumbing compiles under http-server alone but is only constructed and used with http-client"
    )
)]
impl LuaUserData for StreamBody {}
#[cfg_attr(
    not(feature = "http-client"),
    allow(
        dead_code,
        reason = "proxy plumbing compiles under http-server alone but is only constructed and used with http-client"
    )
)]
impl LuaUserData for UpgradeTunnel {}

/// 代理路由的原始请求体: handle 放入, 中间件链尾的转发步骤取走 (中间件之间按 Arc 共享)
type BodySlot = Arc<Mutex<Option<Body>>>;

/// 无 handler 时的回落状态 (SPA 的 index 内容)
struct ServerState {
    spa_index: Option<Vec<u8>>,
}

/// r:ws 的回调表: on_message 必填, on_connect / on_close 可选
struct WsHandlers {
    on_connect: Option<LuaFunction>,
    on_message: LuaFunction,
    on_close: Option<LuaFunction>,
}

impl WsHandlers {
    /// 回调表解析 (客户端 ws.rs 有同构副本: 两个 feature 互不依赖, 不能共享)
    fn parse(t: &LuaTable, what: &str) -> LuaResult<Self> {
        let (mut on_connect, mut on_message, mut on_close) = (None, None, None);
        for pair in t.pairs::<LuaValue, LuaValue>() {
            let (key, value) = pair?;
            let LuaValue::String(k) = key else {
                return Err(LuaError::RuntimeError(format!(
                    "{what} handler keys must be strings"
                )));
            };
            let key = k.to_str()?.to_string();
            let LuaValue::Function(f) = value else {
                return Err(LuaError::RuntimeError(format!(
                    "{what} handler '{key}' must be a function, got {}",
                    value.type_name()
                )));
            };
            match key.as_str() {
                "on_connect" => on_connect = Some(f),
                "on_message" => on_message = Some(f),
                "on_close" => on_close = Some(f),
                other => {
                    return Err(LuaError::RuntimeError(format!(
                        "{what} unknown handler key: '{other}'"
                    )));
                }
            }
        }
        let on_message = on_message.ok_or_else(|| {
            LuaError::RuntimeError(format!(
                "{what} must have an 'on_message' function, got nil"
            ))
        })?;
        Ok(Self {
            on_connect,
            on_message,
            on_close,
        })
    }
}

/// 一条 ws 路由的会话上下文: 回调表 + 所在 server 的停机信号
struct WsCtx {
    handlers: Arc<WsHandlers>,
    shutdown: watch::Receiver<()>,
}

/// 回调拿到的连接句柄: 发送端共享, 会话任务独占接收端; 会话结束后 send/close 报 "websocket closed"
struct WsConn {
    tx: Arc<Mutex<Option<mpsc::UnboundedSender<Message>>>>,
    /// 已入队未发出的字节数 (push 加, 会话取走时减), 超过 MAX_WS_QUEUE_BYTES 判定对端停止读取
    queued: Arc<AtomicUsize>,
    /// 超限信号: 唤醒卡在 socket.send 的会话任务去断开连接
    kick: watch::Sender<()>,
}

/// 会话任务的出站侧: 接收端 + 待发字节计数 + 超限信号 (后两者与 WsConn 共享)
struct WsOutbox {
    rx: mpsc::UnboundedReceiver<Message>,
    queued: Arc<AtomicUsize>,
    kick: watch::Receiver<()>,
}

fn ws_closed() -> LuaError {
    LuaError::RuntimeError("websocket closed".into())
}

/// close(code?, reason?) 的默认值: 1000 + 空原因
fn close_frame(code: Option<u16>, reason: Option<String>) -> Message {
    Message::Close(Some(CloseFrame {
        code: code.unwrap_or(1000),
        reason: reason.unwrap_or_default().into(),
    }))
}

/// ws Message 的字节长度 (队列计数用; Close 是控制帧, 按最小帧头算)
fn msg_len(msg: &Message) -> usize {
    match msg {
        Message::Text(t) => t.len(),
        Message::Binary(b) | Message::Ping(b) | Message::Pong(b) => b.len(),
        Message::Close(_) => 2,
    }
}

impl WsConn {
    fn push(&self, msg: Message) -> LuaResult<()> {
        let guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        let tx = guard.as_ref().ok_or_else(ws_closed)?;
        // 会话已断开时队列计数不再被取走, 先按已关闭报错, 避免死后 send 误报 "send queue full"
        if tx.is_closed() {
            return Err(ws_closed());
        }
        let bytes = msg_len(&msg);
        if self.queued.fetch_add(bytes, Ordering::Relaxed) + bytes > MAX_WS_QUEUE_BYTES {
            self.queued.fetch_sub(bytes, Ordering::Relaxed);
            self.kick.send_replace(());
            return Err(LuaError::RuntimeError("websocket send queue full".into()));
        }
        if tx.send(msg).is_err() {
            self.queued.fetch_sub(bytes, Ordering::Relaxed);
            return Err(ws_closed());
        }
        Ok(())
    }

    /// send(data, binary?): 默认文本帧 (要求合法 UTF-8), binary = true 发原始字节
    fn to_message(data: LuaString, binary: Option<bool>) -> LuaResult<Message> {
        Ok(match binary {
            Some(true) => Message::Binary(data.as_bytes().to_vec().into()),
            _ => Message::Text(
                data.to_str()
                    .map_err(|_| {
                        LuaError::RuntimeError(
                            "ws send: text must be valid utf-8, pass binary = true for raw bytes"
                                .into(),
                        )
                    })?
                    .to_string()
                    .into(),
            ),
        })
    }
}

impl LuaUserData for WsConn {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        // 只入队 (同步方法); 实际发送在会话任务
        methods.add_method(
            "send",
            |_, this, (data, binary): (LuaString, Option<bool>)| {
                this.push(Self::to_message(data, binary)?)
            },
        );
        methods.add_method(
            "close",
            |_, this, (code, reason): (Option<u16>, Option<String>)| {
                this.push(close_frame(code, reason))
            },
        );
    }
}

impl HttpModule {
    /// http.serve(addr, router|handler_fn[, opts]) -> 服务句柄。
    /// opts: { html = "前端目录", spa = true (未命中且路径末段无 "." 时回 index.html) }。
    /// 旧写法 handler_fn 为 catch-all: 无 html 时全部路径进 handler, 有则非文件路径进 handler。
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
        let (html_dir, spa) = match opts {
            Some(t) => (
                t.get::<Option<String>>("html")?,
                t.get::<Option<bool>>("spa")?.unwrap_or(true),
            ),
            None => (None, true),
        };
        if routes.is_empty() && catch_all.is_none() && html_dir.is_none() {
            return Err(LuaError::RuntimeError(
                "http.serve: needs a router, a handler or html".into(),
            ));
        }
        let mut spa_index = None;
        if let Some(dir) = &html_dir {
            let ok = tokio::fs::metadata(dir)
                .await
                .map(|m| m.is_dir())
                .unwrap_or(false);
            if !ok {
                return Err(LuaError::RuntimeError(format!(
                    "http.serve: html is not a directory: {dir}"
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
            .with_context(|| format!("http serve {addr} failed"))
            .map_err(lua_err)?;
        let bound = listener.local_addr()?.to_string();

        // 停机信号建在路由构建之前: ws 路由要克隆接收端进 RouteCtx
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(());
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
                    ws: route.ws.map(|h| {
                        Arc::new(WsCtx {
                            handlers: h,
                            shutdown: shutdown_rx.clone(),
                        })
                    }),
                    proxy: route.proxy,
                    static_dir: route.static_dir,
                })),
            );
        }
        let st = Arc::new(ServerState { spa_index });
        let has_handler = catch_all.is_some();
        // 未命中路由的回落: 给了 catch-all handler 就进 handler, 否则走 SPA 规则
        let fallback = match catch_all {
            Some(h) => any(lua_route_plain).with_state(Arc::new(RouteCtx {
                lua: lua.clone(),
                handler: Some(h),
                middlewares: vec![],
                schema: None,
                ws: None,
                proxy: None,
                static_dir: None,
            })),
            None => any(spa_route).with_state(st.clone()),
        };
        if let Some(dir) = &html_dir {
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
        // 无 html 且无 catch-all: 未命中走 axum 默认 404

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
                let inner = join.lock().unwrap_or_else(|e| e.into_inner()).take();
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
    /// 代理路由 (ctx.proxy): 请求体不读入内存, 由链尾流式转发, 响应表的 body 是流句柄
    /// 协议升级请求 (后端的 WebSocket): 链尾已与上游握手, 这里回 101 并接成字节隧道
    async fn handle(
        ctx: Arc<RouteCtx>,
        params: HashMap<String, String>,
        req: Request<Body>,
    ) -> Response<Body> {
        let (mut parts, body) = req.into_parts();
        // ws 路由: 先解析升级请求 (非升级请求 426); 真正升级等中间件与 schema 放行 (dispatch 回 101) 后再做
        let upgrade = match &ctx.ws {
            Some(_) => match WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
                Ok(u) => Some(u),
                Err(_) => return Self::response(426, &[], b"websocket upgrade required"),
            },
            None => None,
        };
        // 代理路由不读请求体 (无大小上限): 原始流放进 slot 交给链尾流式转发, Lua 侧 req.body 为 nil
        let mut stream: Option<BodySlot> = None;
        let bytes = if ctx.proxy.is_some() {
            stream = Some(Arc::new(Mutex::new(Some(body))));
            None
        } else {
            match BodyExt::collect(Limited::new(body, MAX_REQUEST_BYTES)).await {
                Ok(c) => Some(c.to_bytes()),
                Err(_) => return Self::response(413, &[], b"request body too large"),
            }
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
            if let Some(bytes) = &bytes {
                req_table.set("body", lua.create_string(bytes)?)?;
            }
            let params_table = lua.create_table()?;
            for (k, v) in &params {
                params_table.set(k.as_str(), v.as_str())?;
            }
            req_table.set("params", params_table)?;
            // query 恒有 (无 query 为空表); 与 std/uri.rs::parse_query 同语义
            req_table.set("query", parse_query(lua, parts.uri.query().unwrap_or(""))?)?;
            Ok(())
        })();
        let ws_req = ctx.ws.as_ref().map(|_| req_table.clone());
        let result = match build {
            Ok(()) => Self::dispatch(ctx.clone(), req_table, stream, 0).await,
            Err(e) => Err(e),
        };
        // ws 路由放行 (dispatch 回 101): 交给 axum 升级, 后续会话走 ws_session
        if let (Some(ws), Some(up), Some(req)) = (&ctx.ws, upgrade, ws_req)
            && matches!(
                &result,
                Ok(t) if t.get::<Option<u16>>("status").unwrap_or(None) == Some(101)
            )
        {
            return Self::upgrade(ws.clone(), up, ctx.lua.clone(), req);
        }
        // 代理路由的协议升级 (如后端的 WebSocket): 上游握手已成功 (响应表 status = 101, body = 隧道句柄),
        // 回 101 + 上游的握手响应头, 并把两侧升级后的连接接成字节隧道
        if ctx.proxy.is_some()
            && let Ok(t) = &result
            && t.get::<Option<u16>>("status").unwrap_or(None) == Some(101)
        {
            return Self::tunnel(&ctx.lua, &mut parts, t);
        }
        match result {
            Ok(t) => {
                let resp = (|| -> LuaResult<Response<Body>> {
                    let status: Option<u16> = t.get("status")?;
                    let body: LuaValue = t.get("body")?;
                    let builder = Self::apply_headers(
                        Response::builder().status(status.unwrap_or(200)),
                        &Self::response_headers(&t)?,
                    )?;
                    let body = match body {
                        // 流式体 (r:proxy 带回的上游响应): 不落内存, 边收边发
                        LuaValue::UserData(ud) if ud.is::<StreamBody>() => {
                            ud.take::<StreamBody>()?.0
                        }
                        LuaValue::Nil => Body::empty(),
                        LuaValue::String(s) => Body::from(s.as_bytes().to_vec()),
                        other => {
                            return Err(LuaError::RuntimeError(format!(
                                "response body must be a string, got {}",
                                other.type_name()
                            )));
                        }
                    };
                    builder
                        .body(body)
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

    /// 响应表的 headers -> (名字, 值列表): 值为字符串 (发一个头) 或字符串数组 (逐个元素各发一行, 同名多头)
    fn response_headers(t: &LuaTable) -> LuaResult<Vec<(String, Vec<LuaString>)>> {
        let Some(h) = t.get::<Option<LuaTable>>("headers")? else {
            return Ok(vec![]);
        };
        let mut out = Vec::with_capacity(h.raw_len());
        for pair in h.pairs::<String, LuaValue>() {
            let (k, v) = pair?;
            let values = match v {
                LuaValue::String(s) => vec![s],
                LuaValue::Table(t) => t.sequence_values::<LuaString>().collect::<LuaResult<_>>()?,
                other => {
                    return Err(LuaError::RuntimeError(format!(
                        "response header {k} must be a string or an array of strings, got {}",
                        other.type_name()
                    )));
                }
            };
            out.push((k, values));
        }
        Ok(out)
    }

    /// 把响应表解析出的头写进响应 builder (逐值校验: 非法头名/头值 -> Err, 最终落 500)
    fn apply_headers(
        mut builder: axum::http::response::Builder,
        headers: &[(String, Vec<LuaString>)],
    ) -> LuaResult<axum::http::response::Builder> {
        for (k, values) in headers {
            for v in values {
                let v = HeaderValue::from_bytes(v.as_bytes().as_ref()).map_err(|e| {
                    LuaError::RuntimeError(format!("invalid response header {k}: {e}"))
                })?;
                builder = builder.header(k.as_str(), v);
            }
        }
        Ok(builder)
    }

    /// 静态路由的链尾: 请求路径剥掉 prefix 后的 rest (params.rest, 已 percent-decode) 在目录里找文件。
    /// GET/HEAD 之外 405; rest 为空 (或以 / 结尾) 回目录的 index.html; 缺文件/穿越 (..、\、:) 一律 404;
    /// 整个文件读进内存 (静态文件体量小; 大文件场景应交给专门的静态服务或整站代理)
    async fn static_response(lua: &Lua, dir: &str, req: &LuaTable) -> LuaResult<LuaTable> {
        let method: String = req.get("method")?;
        if method != "GET" && method != "HEAD" {
            return bad_request_text(lua, 405, "method not allowed");
        }
        let params: LuaTable = req.get("params")?;
        let rest: Option<String> = params.get("rest")?;
        let mut rel = match rest {
            Some(r) if !r.is_empty() => r,
            _ => "index.html".to_string(),
        };
        if rel.ends_with('/') {
            rel.push_str("index.html");
        }
        // 穿越防护: rest 是客户端可控的解码结果, 绝不能逃出目录 (join 对 .. / 盘符 / 反斜杠都会改写基址)
        if rel.contains('\\') || rel.contains(':') || rel.split('/').any(|seg| seg == "..") {
            return bad_request_text(lua, 404, "not found");
        }
        let bytes = match tokio::fs::read(std::path::Path::new(dir).join(&rel)).await {
            Ok(b) => b,
            Err(_) => return bad_request_text(lua, 404, "not found"),
        };
        let ext = std::path::Path::new(&rel)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let t = lua.create_table()?;
        t.raw_set("status", 200)?;
        let headers = lua.create_table()?;
        headers.raw_set("content-type", content_type(ext))?;
        t.raw_set("headers", headers)?;
        let body = if method == "HEAD" {
            lua.create_string(b"")?
        } else {
            lua.create_string(&bytes)?
        };
        t.raw_set("body", body)?;
        Ok(t)
    }

    /// 回 101 并启动字节隧道: 上游连接来自响应表的 body (UpgradeTunnel),
    /// 客户端连接由 hyper 在 101 响应写出后升级 (OnUpgrade), 之后两个方向原样对拷
    fn tunnel(lua: &Lua, parts: &mut Parts, t: &LuaTable) -> Response<Body> {
        let setup = (|| -> LuaResult<_> {
            let body: LuaAnyUserData = t.get("body")?;
            let upstream = body.take::<UpgradeTunnel>()?.0;
            let builder =
                Self::apply_headers(Response::builder().status(101), &Self::response_headers(t)?)?;
            let on_upgrade = parts.extensions.remove::<OnUpgrade>().ok_or_else(|| {
                LuaError::RuntimeError("proxy upgrade: client connection is not upgradable".into())
            })?;
            Ok((builder, upstream, on_upgrade))
        })();
        let (builder, mut upstream, on_upgrade) = match setup {
            Ok(v) => v,
            Err(e) => return Self::response(500, &[], e.to_string().as_bytes()),
        };
        let join = tokio::spawn(async move {
            // 任一侧关闭或出错即结束隧道, 对端随之断开;
            // 客户端侧的 hyper Upgraded 只实现 hyper 自己的 rt Read/Write, 经 TokioIo 转成 tokio AsyncRead/AsyncWrite
            if let Ok(client) = on_upgrade.await {
                let mut client = hyper_util::rt::TokioIo::new(client);
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            }
        });
        RuntimeState::get(lua).track_auto(join.abort_handle());
        builder
            .body(Body::empty())
            .unwrap_or_else(|_| Self::response(500, &[], b"invalid response table"))
    }

    /// 洋葱模型: 第 idx 个中间件拿到 next (执行第 idx+1 层, 链尾是 handler);
    /// 每层返回值归一化为响应表, 中间件从 next 拿到的和自己要返回的形式一致。
    /// 链尾先做路由 schema 校验: 失败直接返回 400 响应表 (不经 normalize, handler 不执行)。
    /// 返回值手动装箱: 递归 async fn 的 Send 推导与闭包义务互相引用成环, dyn 声明截断
    fn dispatch(
        ctx: Arc<RouteCtx>,
        req_table: LuaTable,
        body: Option<BodySlot>,
        idx: usize,
    ) -> Pin<Box<dyn Future<Output = LuaResult<LuaTable>> + Send>> {
        Box::pin(async move {
            let value = match ctx.middlewares.get(idx) {
                Some(mw) => {
                    let next = ctx.lua.create_async_function({
                        let (ctx, req_table, body) = (ctx.clone(), req_table.clone(), body.clone());
                        move |_lua, _: ()| {
                            Self::dispatch(ctx.clone(), req_table.clone(), body.clone(), idx + 1)
                        }
                    })?;
                    mw.call_async::<LuaValue>((req_table, next)).await?
                }
                None => {
                    // 校验位于洋葱最内层: 中间件短路先于校验, handler 内鉴权在校验之后
                    if let Some(schema) = &ctx.schema {
                        let errors = schema.apply(&ctx.lua, &req_table)?;
                        if !errors.is_empty() {
                            return bad_request(&ctx.lua, &errors);
                        }
                    }
                    // ws 路由没有可直接调用的 handler: 放行即升级 (handle 看到 101 做 upgrade)
                    if ctx.ws.is_some() {
                        let t = ctx.lua.create_table()?;
                        t.set("status", 101)?;
                        return Ok(t);
                    }
                    // 静态路由没有 Lua handler: 链尾直接读文件回响应表 (中间件/鉴权照常生效)
                    if let Some(dir) = &ctx.static_dir {
                        return Self::static_response(&ctx.lua, dir, &req_table).await;
                    }
                    #[cfg(not(feature = "http-client"))]
                    let value = ctx
                        .handler
                        .as_ref()
                        .ok_or_else(|| LuaError::RuntimeError("route has no handler".to_string()))?
                        .call_async::<LuaValue>((req_table.clone(),))
                        .await?;
                    #[cfg(feature = "http-client")]
                    let value = match &ctx.proxy {
                        // 代理路由的链尾: 取走原始请求体流式转发, 上游响应以流句柄的响应表返回 (normalize 原样透传)
                        Some(target) => {
                            let body = body
                                .and_then(|s| s.lock().unwrap_or_else(|e| e.into_inner()).take());
                            LuaValue::Table(
                                super::proxy::forward(&ctx.lua, target, &req_table, body).await?,
                            )
                        }
                        None => {
                            ctx.handler
                                .as_ref()
                                .ok_or_else(|| {
                                    LuaError::RuntimeError("route has no handler".to_string())
                                })?
                                .call_async::<LuaValue>((req_table.clone(),))
                                .await?
                        }
                    };
                    value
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

    /// 升级成立: 建句柄; 会话在升级完成后跑 (axum 自己 spawn 的任务拿不到 AbortHandle, 会话再 spawn 一次以便 track)
    fn upgrade(
        ctx: Arc<WsCtx>,
        up: WebSocketUpgrade,
        lua: Lua,
        req_table: LuaTable,
    ) -> Response<Body> {
        let tx = Arc::new(Mutex::new(None::<mpsc::UnboundedSender<Message>>));
        let queued = Arc::new(AtomicUsize::new(0));
        let (kick_tx, kick_rx) = watch::channel(());
        let ud = match lua.create_userdata(WsConn {
            tx: tx.clone(),
            queued: queued.clone(),
            kick: kick_tx,
        }) {
            Ok(ud) => ud,
            Err(e) => return Self::response(500, &[], e.to_string().as_bytes()),
        };
        let rs = RuntimeState::get(&lua);
        up.on_upgrade(move |socket| async move {
            let (sender, rx) = mpsc::unbounded_channel();
            *tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(sender);
            let join = tokio::spawn(ws_session(
                socket,
                WsOutbox {
                    rx,
                    queued,
                    kick: kick_rx,
                },
                lua,
                ud,
                ctx,
                req_table,
            ));
            rs.track_auto(join.abort_handle());
            let _ = join.await;
        })
    }
}

/// 一条 ws 连接: 回调串行执行, on_close 恰好一次; 对端发 Close 则回 Close 帧完成关闭握手
async fn ws_session(
    mut socket: WebSocket,
    mut outbox: WsOutbox,
    lua: Lua,
    ud: LuaAnyUserData,
    ctx: Arc<WsCtx>,
    req_table: LuaTable,
) {
    let rs = RuntimeState::get(&lua);
    if let Some(f) = &ctx.handlers.on_connect {
        ws_call(&rs, f, (ud.clone(), req_table)).await;
    }
    let mut shutdown = ctx.shutdown.clone();
    // (code, reason): 对端 Close 帧 = 帧里的; 本端 close = 传入的; 异常断开 = (None, 错误文本)
    let mut close = (None, Some("connection closed".to_string()));
    loop {
        tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(t))) => {
                    ws_call(&rs, &ctx.handlers.on_message, (ud.clone(), t.as_str().to_string(), false)).await
                }
                Some(Ok(Message::Binary(b))) => match lua.create_string(b.as_ref()) {
                    Ok(s) => ws_call(&rs, &ctx.handlers.on_message, (ud.clone(), s, true)).await,
                    Err(e) => rs.report_error("ws callback", &e.to_string()).await,
                },
                Some(Ok(Message::Close(frame))) => {
                    // 冲掉 tungstenite 已排队的 Close 回复, 完成关闭握手
                    let _ = SinkExt::close(&mut socket).await;
                    close = frame
                        .map(|f| (Some(f.code), Some(f.reason.to_string())))
                        .unwrap_or((None, None));
                    break;
                }
                Some(Ok(_)) => {} // Ping/Pong: tungstenite 自动排队 Pong, 下次读/写前冲掉
                Some(Err(e)) => {
                    close = (None, Some(e.to_string()));
                    break;
                }
                None => break,
            },
            out = outbox.rx.recv() => match out {
                Some(Message::Close(frame)) => {
                    close = match &frame {
                        Some(f) => (Some(f.code), Some(f.reason.to_string())),
                        None => (None, None),
                    };
                    let _ = socket.send(Message::Close(frame)).await;
                    break;
                }
                Some(msg) => {
                    outbox.queued.fetch_sub(msg_len(&msg), Ordering::Relaxed);
                    // 对端停止读取时 send 一直挂起: 靠 push 发来的超限信号打断, 断开本连接
                    let failed = tokio::select! {
                        biased;
                        _ = outbox.kick.changed() => Some("send queue full"),
                        r = socket.send(msg) => r.is_err().then_some("send failed"),
                    };
                    if let Some(why) = failed {
                        close = (None, Some(why.to_string()));
                        break;
                    }
                }
                None => break,
            },
            _ = shutdown.changed() => {
                // srv:close() / 脚本结束: 发 Close 帧断开, 不触发 on_close (与后台任务被中止同语义)
                let _ = SinkExt::close(&mut socket).await;
                return;
            }
        }
    }
    if let Some(f) = &ctx.handlers.on_close {
        ws_call(&rs, f, (ud, close.0, close.1)).await;
    }
}

/// 回调报错经 report_error 上报 (source "ws callback"), 不关闭连接
async fn ws_call<A: IntoLuaMulti>(rs: &Arc<RuntimeState>, f: &LuaFunction, args: A) {
    if let Err(e) = f.call_async::<()>(args).await {
        rs.report_error("ws callback", &e.to_string()).await;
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
    if get_like
        && !last.contains('.')
        && let Some(index) = &st.spa_index
    {
        return HttpModule::response(200, &[("content-type", "text/html; charset=utf-8")], index);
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
            LuaValue::Table(arr) => arr.raw_set(arr.raw_len() + 1, v)?,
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

/// 静态路由的小响应表 (405/404): 纯文本体
fn bad_request_text(lua: &Lua, status: u16, body: &str) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    t.raw_set("status", status)?;
    t.raw_set("body", body)?;
    Ok(t)
}

/// 静态文件的 content-type (按扩展名; 不认识的回 octet-stream)
fn content_type(ext: &str) -> &'static str {
    match ext {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "txt" | "lua" | "log" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        _ => "application/octet-stream",
    }
}

/// 注册服务端 API 到模块表
pub(crate) fn register(lua: &'static Lua, module: &LuaTable) -> anyhow::Result<()> {
    lua.register_userdata_type::<WsConn>(|_| {})?;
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
                    for pair in headers.pairs::<String, LuaValue>() {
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
    use crate::module::http::client::http_client;
    use crate::module::testing;
    #[cfg(feature = "http-client")]
    use reqwest::Client;
    #[cfg(feature = "http-client")]
    use serde_json::json;
    #[cfg(feature = "http-client")]
    use std::sync::LazyLock;

    #[cfg(feature = "http-client")]
    static CLIENT: LazyLock<Client> = LazyLock::new(|| http_client().unwrap());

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
        addr_global = http.serve('127.0.0.1:0', r, {{ html = '{dir}' }}):addr()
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
        srv1_global = http.serve('127.0.0.1:0', {{ html = '{dir}', spa = false }})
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
            function() http.serve('127.0.0.1:0', {{ html = '{dir}/no-such-dir' }}) end,
            function() http.serve('127.0.0.1:0', {{ html = '{dir}' }}, {{}}) end,
            function() http.serve('127.0.0.1:0', {{ static_dir = '{dir}' }}) end,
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
        RuntimeState::get(lua).shutdown().await;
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
        RuntimeState::get(lua).shutdown().await;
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
        RuntimeState::get(lua).shutdown().await;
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
        RuntimeState::get(lua).shutdown().await;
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
        RuntimeState::get(lua).shutdown().await;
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
        RuntimeState::get(lua).shutdown().await;
    }

    /// 发裸 HTTP 请求, 读到响应头结束 (ws 握手/短路场景用, 不依赖 http-client)
    #[cfg(feature = "ws")]
    async fn raw_http(addr: &str, req: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = s.read(&mut chunk).await.unwrap();
            buf.extend_from_slice(&chunk[..n]);
            if n == 0 || buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    /// r:ws 全链路: 回声 (文本+二进制)、中间件短路、426/101、两端 on_close 的 code/reason
    #[cfg(feature = "ws")]
    #[tokio::test]
    async fn ws_route_echo() {
        use crate::module::LuaModule as _;
        let lua = testing::lua_with::<HttpModule>();
        crate::module::ws::ws::WsModule::registry(lua).unwrap();
        lua.load(
            r#"
        local http, ws = require('http'), require('ws')
        local r = http.router()
        r:use(function(req, next) -- 中间件对 ws 路由照常生效
            if req.path == '/locked' then return { status = 401, body = 'no' } end
            return next(req)
        end)
        r:ws('/echo', {
            on_message = function(w, data, binary) w:send('echo ' .. data, binary) end,
            on_close = function(w, code, reason) close_global = tostring(code) .. ' ' .. tostring(reason) end,
        })
        r:ws('/locked', { on_message = function() end })
        r:get('/plain', function() return 'ok' end)
        addr_global = http.serve('127.0.0.1:0', r):addr()
        ws.connect('ws://' .. addr_global .. '/echo', {
            on_message = function(c, data, binary)
                got_global, got_bin_global = data, binary
                if data == 'echo hi' then c:send('two', true) else c:close(1000, 'bye') end
            end,
            on_close = function(c, code, reason) cli_global = tostring(code) .. ' ' .. tostring(reason) end,
        }):send('hi')
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        // 轮询等两端 on_close 回调落全局
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let (mut got, mut got_bin, mut close_s, mut cli_s) =
            (String::new(), false, String::new(), String::new());
        let gstr = |k: &str| -> String {
            lua.globals()
                .get::<Option<String>>(k)
                .unwrap()
                .unwrap_or_default()
        };
        while tokio::time::Instant::now() < deadline {
            got = gstr("got_global");
            got_bin = lua
                .globals()
                .get::<Option<bool>>("got_bin_global")
                .unwrap()
                .unwrap_or(false);
            close_s = gstr("close_global");
            cli_s = gstr("cli_global");
            if !close_s.is_empty() && !cli_s.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // 客户端收到文本回声后发二进制, 服务端按 binary=true 原样回
        assert_eq!(got, "echo two");
        assert!(got_bin);
        // 本端 close(1000, 'bye'): 两端 on_close 都拿到同一组 code/reason
        assert_eq!(close_s, "1000 bye");
        assert_eq!(cli_s, "1000 bye");
        let addr = lua.globals().get::<String>("addr_global").unwrap();
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        // 非升级请求 -> 426
        let res = raw_http(
            &addr,
            "GET /echo HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(res.starts_with("HTTP/1.1 426"), "{res}");
        // 合法握手 -> 101
        let head = raw_http(
            &addr,
            &format!(
                "GET /echo HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        // 中间件短路 (401) 优先于升级
        let head = raw_http(
            &addr,
            &format!(
                "GET /locked HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 401"), "{head}");
        // 普通路由不受影响
        let res = raw_http(
            &addr,
            "GET /plain HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(res.contains("200") && res.contains("ok"), "{res}");
        RuntimeState::get(lua).shutdown().await;
    }

    /// 对端停止读取: 内核缓冲填满后 send 挂起, 待发队列超过 MAX_WS_QUEUE_BYTES 时
    /// send 报 "websocket send queue full", 会话随即断开 (on_close 收到 nil, "send queue full"),
    /// 之后 send 报 "websocket closed"
    #[cfg(feature = "rt")]
    #[tokio::test]
    async fn ws_route_drops_stalled_client() {
        use crate::module::LuaModule as _;
        use crate::module::rt::rt::RtModule;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let lua = testing::lua_with::<HttpModule>();
        RtModule::registry(lua).unwrap();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:ws('/push', {
            on_message = function() end,
            on_connect = function(w) srv_global = w end,
            on_close = function(w, code, reason) close_global = tostring(code) .. ' ' .. tostring(reason) end,
        })
        addr_global = http.serve('127.0.0.1:0', r):addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        // 原始握手后不再读 = 对端停止读取
        let addr = lua.globals().get::<String>("addr_global").unwrap();
        let mut peer = tokio::net::TcpStream::connect(&addr).await.unwrap();
        peer.write_all(b"GET /push HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").await.unwrap();
        let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
        while !head.ends_with(b"\r\n\r\n") {
            peer.read_exact(&mut byte).await.unwrap();
            head.push(byte[0]);
        }
        assert!(
            head.starts_with(b"HTTP/1.1 101"),
            "{}",
            String::from_utf8_lossy(&head)
        );
        // 等 on_connect 把句柄落全局
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while lua
            .globals()
            .get::<Option<LuaAnyUserData>>("srv_global")
            .unwrap()
            .is_none()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "on_connect not called"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        lua.load(
            r#"
        local rt = require('rt')
        local chunk = string.rep('x', 64 * 1024)
        for _ = 1, 2000 do
            rt.sleep(1)   -- 让会话任务去写 socket: 内核缓冲满后卡在 send, 后续入队攒到上限
            local ok, err = pcall(function() srv_global:send(chunk) end)
            if not ok then err_global = tostring(err); break end
        end
        for _ = 1, 200 do
            if close_global then
                local ok, err = pcall(function() srv_global:send('x') end)
                if not ok and tostring(err):find('websocket closed', 1, true) then after_global = tostring(err); break end
            end
            rt.sleep(10)
        end
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let gstr = |k: &str| -> String {
            lua.globals()
                .get::<Option<String>>(k)
                .unwrap()
                .unwrap_or_default()
        };
        assert!(gstr("err_global").contains("websocket send queue full"));
        assert_eq!(gstr("close_global"), "nil send queue full");
        assert!(gstr("after_global").contains("websocket closed"));
        drop(peer);
        RuntimeState::get(lua).shutdown().await;
    }

    /// 注册期错误: 表校验、键校验、路径校验、同形状重复 (与普通路由互查)
    #[tokio::test]
    async fn ws_route_rejects_bad_handlers() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        local fn = function() end
        local cases = {
            { function() r:ws('/a', fn) end, 'must be a table' },
            { function() r:ws('/b', {}) end, "'on_message'" },
            { function() r:ws('/c', { on_message = 'x' }) end, 'must be a function' },
            { function() r:ws('/d', { on_message = fn, foo = fn }) end, 'unknown handler key' },
            { function() r:ws('/e/{*a}/{*b}', { on_message = fn }) end, 'invalid route path' },
        }
        for _, c in ipairs(cases) do
            local ok, err = pcall(c[1])
            assert(not ok, 'expected error, got: ' .. tostring(err))
            assert(tostring(err):find(c[2], 1, true), 'wrong error: ' .. tostring(err))
        end
        r:get('/dup', fn)
        local ok, err = pcall(function() r:ws('/dup', { on_message = fn }) end)
        assert(not ok and tostring(err):find('route already registered', 1, true), tostring(err))
        r:ws('/x', { on_message = fn })
        local ok2, err2 = pcall(function() r:post('/x', fn) end)
        assert(not ok2 and tostring(err2):find('route already registered', 1, true), tostring(err2))
        r:ws('/ok', { on_message = fn })
        "#,
        )
        .exec()
        .unwrap();
    }

    // 端口被占用时错误要带出系统原因: anyhow 原因链经 ? 进 Lua 只剩 "http serve .. failed"
    #[tokio::test]
    async fn serve_error_keeps_cause() {
        let lua = testing::lua_with::<HttpModule>();
        let err = lua
            .load(
                r#"
        local http = require('http')
        local srv = http.serve('127.0.0.1:0', function() return 'ok' end)
        http.serve(srv:addr(), function() return 'ok' end)
        "#,
            )
            .exec_async()
            .await
            .unwrap_err()
            .to_string();
        RuntimeState::get(lua).shutdown().await;
        // "failed" 之后紧跟系统原因; io::Error 的 OS 错误文本三平台都以 "(os error N)" 结尾
        assert!(err.contains(" failed: "), "{err}");
        assert!(err.contains("os error"), "{err}");
    }

    /// r:proxy 全链路: 方法 / query / 请求体 / 请求头透传 (前缀剥掉, host 改写, 逐跳头去掉, 中间件改写生效),
    /// 上游状态码 / 同名多值响应头 / 响应体回传, 3xx 不跟随; 代理路由上 req.body 为 nil; 上游连不上回 502;
    /// 路由表 proxy 字段 (r:mount 文件形态) 与 r:proxy 等价; 响应表 headers 支持字符串数组
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn proxy_relays_request_and_response() {
        let dir = temp_dir().await;
        tokio::fs::write(
            dir.join("p.lua"),
            "return { path = '/m', proxy = 'http://127.0.0.1:1' }",
        )
        .await
        .unwrap();
        let lua = testing::lua_with::<HttpModule>();
        lua.globals().set("dir_global", lua_path(&dir)).unwrap();
        lua.load(
            r#"
        local http = require('http')
        local up = http.router()
        up:all('/{*rest}', function(req)
            if req.path == '/redir' then return { status = 302, headers = { location = '/final' } } end
            local h = req.headers
            return {
                status = 201,
                headers = { ['content-type'] = 'text/plain', ['set-cookie'] = { 'a=1', 'b=2' } },
                body = table.concat({ req.method, req.path, req.body, h.host, h['x-token'], tostring(h['proxy-authorization']) }, '|'),
            }
        end)
        upstream_global = 'http://' .. http.serve('127.0.0.1:0', up):addr()
        local r = http.router()
        r:use(function(req, next) -- 中间件照常包裹代理路由: 请求体不读入内存, 改写 req.headers 即改转发给上游的头
            if req.path:sub(1, 5) == '/api/' then seen_body_global = req.body end
            req.headers['x-token'] = 'svc'
            return next(req)
        end)
        r:proxy('/api', upstream_global)
        assert(r:mount(dir_global) == 1) -- 挂载目录里的一个文件 = 一条代理路由
        r:get('/cookies', function() return http.json({ ok = true }, 200, { ['set-cookie'] = { 'a=1', 'b=2' } }) end)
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
        let upstream = lua.globals().get::<String>("upstream_global").unwrap();
        let host = upstream.trim_start_matches("http://");
        let res = CLIENT
            .post(format!("{base}/api/echo?x=1"))
            .header("x-token", "user")
            .header("proxy-authorization", "Basic zzz")
            .body(r#"{"a":1}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        assert_eq!(res.headers().get("content-type").unwrap(), "text/plain");
        let cookies: Vec<String> = res
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect();
        assert_eq!(cookies, ["a=1", "b=2"]);
        assert_eq!(
            res.text().await.unwrap(),
            format!(r#"POST|/echo?x=1|{{"a":1}}|{host}|svc|nil"#)
        );
        // 非 GET/POST 方法照常转发
        let res = CLIENT
            .request(reqwest::Method::OPTIONS, format!("{base}/api/o"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 201);
        assert_eq!(
            res.text().await.unwrap(),
            format!("OPTIONS|/o||{host}|svc|nil")
        );
        // 上游 3xx 原样回传: 测试客户端跟随到代理自己的 /final (未注册 -> 404); 若是代理自己跟随了, 会拿到上游的 201
        let res = CLIENT
            .get(format!("{base}/api/redir"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 404);
        // 普通 Lua 路由: 响应表 headers 值为字符串数组 -> 同名多头 (http.json 的 headers 同样支持)
        let res = CLIENT.get(format!("{base}/cookies")).send().await.unwrap();
        let cookies: Vec<String> = res
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .collect();
        assert_eq!(cookies, ["a=1", "b=2"]);
        assert_eq!(res.text().await.unwrap(), r#"{"ok":true}"#);
        // 挂载文件登记的代理路由, 上游连不上 -> 502
        let res = CLIENT.get(format!("{base}/m/x")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 502);
        let body = res.text().await.unwrap();
        assert!(body.starts_with("upstream request failed: "), "{body}");
        // 代理路由上请求体不读入内存: 中间件看到的 req.body 为 nil
        assert!(matches!(
            lua.globals().get::<LuaValue>("seen_body_global").unwrap(),
            LuaValue::Nil
        ));
        RuntimeState::get(lua).shutdown().await;
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }

    /// 代理两侧都不缓冲、没有 10 MiB 上限: 12 MiB 的上游响应体原样回传 (content-length 保留),
    /// 11 MiB 的二进制请求体流式送到上游 (Lua 路由的 10 MiB / 413 与 http.request 的 10 MiB 响应上限都不适用)
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn proxy_streams_bodies_without_size_limit() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        // 极简上游 (裸 TCP, 不受 Lua 路由 10 MiB 请求体上限影响): 读完一个带 content-length 的请求后回 204
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let raw_upstream = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let (rd, mut wr) = s.into_split();
            let mut rd = BufReader::new(rd);
            let (mut line, mut len) = (String::new(), 0usize);
            loop {
                line.clear();
                rd.read_line(&mut line).await.unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let (mut left, mut buf) = (len, [0u8; 65536]);
            while left > 0 {
                let n = rd.read(&mut buf).await.unwrap();
                assert!(n > 0);
                left -= n;
            }
            wr.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
        });
        let lua = testing::lua_with::<HttpModule>();
        lua.globals()
            .set("raw_upstream_global", raw_upstream)
            .unwrap();
        lua.load(
            r#"
        local http = require('http')
        local up = http.router()
        up:all('/big', function() return string.rep('x', 12 * 1024 * 1024) end)
        local big = 'http://' .. http.serve('127.0.0.1:0', up):addr()
        local r = http.router()
        r:proxy('/res', big)
        r:proxy('/req', raw_upstream_global)
        addr_global = http.serve('127.0.0.1:0', r):addr()
        local root = http.router() -- 前缀 "": 整站转发
        root:proxy('', big)
        root_global = http.serve('127.0.0.1:0', root):addr()
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        let base = format!(
            "http://{}",
            lua.globals().get::<String>("addr_global").unwrap()
        );
        let res = CLIENT.get(format!("{base}/res/big")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.headers().get("content-length").unwrap(), "12582912");
        assert_eq!(res.bytes().await.unwrap().len(), 12 * 1024 * 1024);
        let res = CLIENT
            .post(format!("{base}/req/bin"))
            .body(vec![0xff; 11 << 20])
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 204);
        let root = format!(
            "http://{}",
            lua.globals().get::<String>("root_global").unwrap()
        );
        let res = CLIENT.get(format!("{root}/big")).send().await.unwrap();
        assert_eq!(res.bytes().await.unwrap().len(), 12 * 1024 * 1024);
        RuntimeState::get(lua).shutdown().await;
    }

    /// r:proxy / 路由表 proxy 字段的登记期校验: 前缀形状、上游地址、路由冲突、与 method/handler/schema 互斥
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn proxy_registration_errors() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:proxy('/api', 'http://127.0.0.1:1')
        local function bad(fn, msg)
            local ok, err = pcall(fn)
            assert(not ok and tostring(err):find(msg, 1, true), err)
        end
        bad(function() r:proxy('/api', 'http://127.0.0.1:2') end, 'route already registered: proxy /api/{*rest}')
        bad(function() r:proxy('api', 'http://x') end, 'proxy prefix must be')
        bad(function() r:proxy('/api/', 'http://x') end, 'proxy prefix must be')
        bad(function() r:proxy('/a/{id}', 'http://x') end, 'proxy prefix must be')
        bad(function() r:proxy('/a', 'not a url') end, 'proxy upstream is not a valid url')
        bad(function() r:proxy('/a', 'ftp://x') end, 'proxy upstream must use http or https')
        bad(function() r:proxy('/a', 'http://x/?a=1') end, 'proxy upstream must not contain a query or fragment')
        bad(function() r:proxy('/a', 'http://x/#f') end, 'proxy upstream must not contain a query or fragment')
        bad(function() r:add({ path = '/b', proxy = 'http://x', method = 'get' }) end, "route table with 'proxy' takes only")
        bad(function() r:add({ path = '/b', proxy = 'http://x', handler = function() end }) end, "route table with 'proxy' takes only")
        bad(function() r:add({ path = '/b', proxy = 'http://x', query = {} }) end, "route table with 'proxy' takes only")
        bad(function() r:add({ proxy = 'http://x' }) end, "route table with 'proxy' must have a 'path'")
        bad(function() r:add({ path = '/b', proxy = 42 }) end, "route table 'proxy' must be an upstream url string")
        r:proxy('/c', 'HTTP://127.0.0.1:1/') -- 上游大小写与末尾 / 归一化后登记成功
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    /// 后端的 WebSocket 经代理透传: 客户端连代理的 /api/ws, 握手头与之后的帧走字节隧道到上游的 r:ws
    /// (文本/二进制回声, close 的 code/reason 两端一致); 上游没有的路径 -> 握手被上游 404 拒绝并原样回传
    #[cfg(all(feature = "http-client", feature = "ws"))]
    #[tokio::test]
    async fn proxy_passes_through_websocket_upgrade() {
        use crate::module::LuaModule as _;
        let lua = testing::lua_with::<HttpModule>();
        crate::module::ws::ws::WsModule::registry(lua).unwrap();
        lua.load(
            r#"
        local http, ws = require('http'), require('ws')
        local up = http.router()
        up:ws('/ws', {
            on_message = function(w, data, binary) w:send('echo ' .. data, binary) end,
            on_close = function(w, code, reason) srv_global = tostring(code) .. ' ' .. tostring(reason) end,
        })
        local upstream = 'http://' .. http.serve('127.0.0.1:0', up):addr()
        local r = http.router()
        r:proxy('/api', upstream)
        addr_global = http.serve('127.0.0.1:0', r):addr()
        ws.connect('ws://' .. addr_global .. '/api/ws', {
            on_message = function(c, data, binary)
                got_global, got_bin_global = data, binary
                if data == 'echo hi' then c:send('two', true) else c:close(1000, 'bye') end
            end,
            on_close = function(c, code, reason) cli_global = tostring(code) .. ' ' .. tostring(reason) end,
        }):send('hi')
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        // 轮询等两端 on_close 回调落全局 (同 ws_route_echo)
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let (mut got, mut got_bin, mut close_s, mut cli_s) =
            (String::new(), false, String::new(), String::new());
        let gstr = |k: &str| -> String {
            lua.globals()
                .get::<Option<String>>(k)
                .unwrap()
                .unwrap_or_default()
        };
        while tokio::time::Instant::now() < deadline {
            got = gstr("got_global");
            got_bin = lua
                .globals()
                .get::<Option<bool>>("got_bin_global")
                .unwrap()
                .unwrap_or(false);
            close_s = gstr("srv_global");
            cli_s = gstr("cli_global");
            if !close_s.is_empty() && !cli_s.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // 文本回声后发二进制, 上游按 binary=true 原样回; 本端 close(1000, 'bye') 两端 on_close 拿到同一组 code/reason
        assert_eq!(got, "echo two");
        assert!(got_bin);
        assert_eq!(close_s, "1000 bye");
        assert_eq!(cli_s, "1000 bye");
        // 上游没有的路径: 握手请求被上游 404 拒绝, 按普通响应原样回传
        let addr = lua.globals().get::<String>("addr_global").unwrap();
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let head = raw_http(
            &addr,
            &format!(
                "GET /api/nope HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
            ),
        )
        .await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        RuntimeState::get(lua).shutdown().await;
    }

    /// 只开 http-server: r:proxy 报错指明缺的 feature (不是 nil 方法)
    #[cfg(not(feature = "http-client"))]
    #[tokio::test]
    async fn proxy_needs_http_client_feature() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local ok, err = pcall(function() http.router():proxy('/a', 'http://x') end)
        assert(not ok and tostring(err):find('needs the http-client feature', 1, true), err)
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

    /// r:add({ path, static }) / r:mount 文件形态: 静态目录路由 — 文件 + content-type、空 rest 回 index.html、
    /// 缺文件 404、非 GET/HEAD 405、中间件照常包裹、登记期校验 (目录不存在 / 与 handler 等互斥)、穿越防护
    #[cfg(feature = "http-client")]
    #[tokio::test]
    async fn static_route_serves_files() {
        let dir = temp_dir().await;
        tokio::fs::write(dir.join("index.html"), "<h1>static root</h1>")
            .await
            .unwrap();
        tokio::fs::create_dir_all(dir.join("assets")).await.unwrap();
        tokio::fs::write(dir.join("assets/app.js"), "console.log(1)")
            .await
            .unwrap();
        tokio::fs::create_dir_all(dir.join("sub")).await.unwrap();
        tokio::fs::write(dir.join("sub/page.html"), "<p>page</p>")
            .await
            .unwrap();
        // mount 文件形态: 整站静态 (prefix "")
        tokio::fs::write(
            dir.join("root.lua"),
            format!("return {{ path = '', static = '{}' }}", lua_path(&dir)),
        )
        .await
        .unwrap();
        let lua = testing::lua_with::<HttpModule>();
        lua.globals().set("dir_global", lua_path(&dir)).unwrap();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:use(function(req, next) -- 中间件照常包裹静态路由
            mw_hit_global = true
            return next(req)
        end)
        assert(r:mount(dir_global .. '/root.lua') == 2) -- mount 单文件 = 一条静态路由 (登记 /{*rest} + / 两个形状)
        r:add({ path = '/st', static = dir_global }) -- 内联登记等价
        local function bad(fn, msg)
            local ok, err = pcall(fn)
            assert(not ok and tostring(err):find(msg, 1, true), err)
        end
        bad(function() r:add({ path = '/x', static = dir_global .. '/no-such' }) end, 'static dir is not a directory')
        bad(function() r:add({ path = '/x', static = dir_global, handler = function() end }) end, "route table with 'static' takes only")
        bad(function() r:add({ path = '/x', static = dir_global, proxy = 'http://y' }) end, "route table with 'static' takes only")
        bad(function() r:add({ path = '/x', static = 42 }) end, "route table 'static' must be a directory path string")
        bad(function() r:add({ static = dir_global }) end, "route table with 'static' must have a 'path'")
        bad(function() r:get('/st', function() end) end, 'route already registered') -- 裸前缀路由占位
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
        // 文件 + content-type
        let res = CLIENT
            .get(format!("{base}/st/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(
            res.headers().get("content-type").unwrap(),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(res.text().await.unwrap(), "console.log(1)");
        // 空 rest (裸前缀路由) -> index.html; 子目录文件
        let res = CLIENT.get(format!("{base}/st")).send().await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.text().await.unwrap(), "<h1>static root</h1>");
        let res = CLIENT
            .get(format!("{base}/st/sub/page.html"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.text().await.unwrap(), "<p>page</p>");
        // 整站静态路由 (prefix ""): 本地具体路由优先, 其余进静态; "/" 回 index.html
        let res = CLIENT
            .get(format!("{base}/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.text().await.unwrap(), "console.log(1)");
        let res = CLIENT.get(format!("{base}/")).send().await.unwrap();
        assert_eq!(res.text().await.unwrap(), "<h1>static root</h1>");
        // 缺文件 404
        let res = CLIENT
            .get(format!("{base}/st/missing.txt"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 404);
        // 非 GET/HEAD 405
        let res = CLIENT
            .post(format!("{base}/st/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 405);
        // HEAD 200 + 空体
        let res = CLIENT
            .head(format!("{base}/st/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.bytes().await.unwrap().len(), 0);
        // 中间件确实包裹了静态路由
        assert!(lua.globals().get::<bool>("mw_hit_global").unwrap());
        // 穿越防护 (rest 是解码后的客户端输入): .. / 反斜杠 / 盘符 一律 404
        #[cfg(feature = "ws")]
        {
            let addr = lua.globals().get::<String>("addr_global").unwrap();
            for target in [
                "/st/%2e%2e/Cargo.toml",
                "/st/..%2FCargo.toml",
                "/st/C:%5Cboot.ini",
                "/st/assets%2F..%2F..%2FCargo.toml",
            ] {
                let head = raw_http(
                    &addr,
                    &format!("GET {target} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"),
                )
                .await;
                assert!(head.starts_with("HTTP/1.1 404"), "{target}: {head}");
            }
        }
        RuntimeState::get(lua).shutdown().await;
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }

    /// 静态路由的登记期校验 (不依赖 http-client: 静态路由本身只用 http-server)
    #[tokio::test]
    async fn static_route_rejects_bad_registration() {
        let dir = temp_dir().await;
        tokio::fs::write(dir.join("index.html"), "x").await.unwrap();
        let lua = testing::lua_with::<HttpModule>();
        lua.globals().set("dir_global", lua_path(&dir)).unwrap();
        lua.load(
            r#"
        local http = require('http')
        local r = http.router()
        r:add({ path = '/st', static = dir_global })
        local function bad(fn, msg)
            local ok, err = pcall(fn)
            assert(not ok and tostring(err):find(msg, 1, true), err)
        end
        bad(function() r:add({ path = '/x', static = dir_global .. '/no-such' }) end, 'static dir is not a directory')
        bad(function() r:add({ path = '/x', static = dir_global, handler = function() end }) end, "route table with 'static' takes only")
        bad(function() r:add({ path = '/x', static = dir_global, proxy = 'http://y' }) end, "route table with 'static' takes only")
        bad(function() r:add({ path = '/x', static = 42 }) end, "route table 'static' must be a directory path string")
        bad(function() r:add({ static = dir_global }) end, "route table with 'static' must have a 'path'")
        bad(function() r:get('/st', function() end) end, 'route already registered') -- 裸前缀路由占位
        "#,
        )
        .exec_async()
        .await
        .unwrap();
        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }
}
