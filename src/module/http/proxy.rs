//! HTTP 反向代理: r:proxy(prefix, upstream) 与路由表 `{ path, proxy }` 登记的路由,
//! 请求体与上游响应体全程流式转发, 协议升级 (如后端的 WebSocket) 接成字节隧道
//! (转发步骤是中间件链的链尾, 见 server.rs::dispatch)。需同时开 http-client
use std::{sync::LazyLock, time::Duration};

use axum::{
    body::{Body, HttpBody as _},
    http::{HeaderMap, header},
};
use mlua::prelude::*;
use reqwest::{Client, StatusCode, redirect::Policy};

use super::server::{ProxyTarget, StreamBody, UpgradeTunnel};
use crate::core::lua_err;

/// 代理专用客户端: 上游一律 HTTP/1.1 (协议升级只在 HTTP/1.1 上成立, https 上不能让 ALPN 协商成 h2);
/// 不跟随重定向 (上游 3xx 原样回传); 不设总超时 (长连接流 / 隧道会被整体切断), 只限连接阶段
static PROXY_CLIENT: LazyLock<Result<Client, String>> = LazyLock::new(|| {
    Client::builder()
        .http1_only()
        .connect_timeout(Duration::from_secs(10))
        .redirect(Policy::none())
        .build()
        .map_err(|e| format!("failed to build http proxy client: {e}"))
});

/// 克隆句柄 (Client 内部是 Arc, clone 便宜); 构建失败只在首次调用时报错
pub(super) fn proxy_client() -> anyhow::Result<Client> {
    PROXY_CLIENT
        .as_ref()
        .map(Client::clone)
        .map_err(anyhow::Error::msg)
}

/// 普通请求两个方向都不转发的逐跳头 (RFC 9110 §7.6.1)。content-length 不在其中: 两侧 body 字节完全一致, 长度照常有效。
/// (http crate 没有 KEEP_ALIVE 常量, keep-alive 在 is_hop 里按名字判)
const HOP_HEADERS: &[header::HeaderName] = &[
    header::CONNECTION,
    header::PROXY_AUTHORIZATION,
    header::PROXY_AUTHENTICATE,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

fn is_hop(name: &str) -> bool {
    name == "keep-alive" || HOP_HEADERS.iter().any(|h| h.as_str() == name)
}

/// 请求是否为协议升级 (带 Upgrade 头且 Connection 含 upgrade, 如浏览器的 WebSocket 握手)
fn wants_upgrade(headers: &LuaTable) -> bool {
    let get = |k: &str| headers.get::<Option<String>>(k).ok().flatten();
    get("upgrade").is_some()
        && get("connection").is_some_and(|c| {
            c.to_ascii_lowercase()
                .split(',')
                .any(|t| t.trim() == "upgrade")
        })
}

/// 502 响应表 (上游连不上 / URL 非法 / 要求切换协议); 错误文本作响应体, 与 handler 报错回 500 同一口径
fn gateway(lua: &Lua, err: &str) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    t.raw_set("status", 502)?;
    let headers = lua.create_table()?;
    headers.raw_set("content-type", "text/plain; charset=utf-8")?;
    t.raw_set("headers", headers)?;
    t.raw_set("body", format!("upstream request failed: {err}"))?;
    Ok(t)
}

impl ProxyTarget {
    /// 校验并归一化: prefix 为 "" (整站) 或 "/api" 形式的字面路径; upstream 为 http(s) 地址, 可带路径, 不带 query/fragment
    pub(super) fn new(prefix: &str, upstream: &str) -> LuaResult<Self> {
        super::server::validate_prefix("proxy", prefix)?;
        let err = |msg: &str| LuaError::RuntimeError(format!("proxy upstream {msg}: {upstream:?}"));
        let url = reqwest::Url::parse(upstream).map_err(|_| err("is not a valid url"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(err("must use http or https"));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(err("must not contain a query or fragment"));
        }
        Ok(Self {
            prefix: prefix.to_string(),
            upstream: url.as_str().trim_end_matches('/').to_string(),
        })
    }
}

/// 上游响应头 -> 响应表的 headers: 首个值存字符串, 第二个起转成数组追加 (响应表 headers 的值: 字符串或字符串数组)
fn headers_table(lua: &Lua, headers: &HeaderMap) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    for (k, v) in headers {
        let v = lua.create_string(v.as_bytes())?;
        match t.raw_get::<LuaValue>(k.as_str())? {
            LuaValue::Nil => t.raw_set(k.as_str(), v)?,
            LuaValue::String(first) => {
                let arr = lua.create_table()?;
                arr.raw_set(1, first)?;
                arr.raw_set(2, v)?;
                t.raw_set(k.as_str(), arr)?;
            }
            LuaValue::Table(arr) => arr.raw_set(arr.raw_len() + 1, v)?,
            _ => {
                return Err(LuaError::RuntimeError(
                    "header values are only ever set to a string or an array".to_string(),
                ));
            }
        }
    }
    Ok(t)
}

/// 上游响应 -> 响应表 { status, headers (逐跳头已去掉), body = StreamBody 流句柄 }
fn response_table(lua: &Lua, res: reqwest::Response) -> LuaResult<LuaTable> {
    let mut headers = res.headers().clone();
    for h in HOP_HEADERS {
        headers.remove(h);
    }
    let t = lua.create_table()?;
    t.raw_set("status", res.status().as_u16())?;
    t.raw_set("headers", headers_table(lua, &headers)?)?;
    t.raw_set(
        "body",
        lua.create_userdata(StreamBody(Body::from_stream(res.bytes_stream())))?,
    )?;
    Ok(t)
}

/// 代理路由的链尾。普通请求: req.headers (中间件可改写; host 与逐跳头除外) 原样带到上游, 原始请求体流式发出,
/// 上游响应转成响应表; 协议升级请求转给 handshake
pub(super) async fn forward(
    lua: &Lua,
    target: &ProxyTarget,
    req: &LuaTable,
    body: Option<Body>,
) -> LuaResult<LuaTable> {
    let method: String = req.get("method")?;
    let path: String = req.get("path")?;
    // 不能用 Url::join: 剩余路径以 // 开头时会被当成协议相对地址换掉 host; 这里只做字符串拼接
    let rest = path.strip_prefix(&target.prefix).unwrap_or(&path);
    let url = format!("{}{rest}", target.upstream);
    let headers: Option<LuaTable> = req.get("headers")?;
    if let Some(h) = headers.as_ref().filter(|h| wants_upgrade(h)) {
        return handshake(lua, method, url, h).await;
    }
    let method = match reqwest::Method::from_bytes(method.as_bytes()) {
        Ok(m) => m,
        Err(_) => return gateway(lua, &format!("invalid method {method:?}")),
    };
    let mut send = proxy_client().map_err(lua_err)?.request(method, url);
    if let Some(h) = headers {
        for pair in h.pairs::<String, String>() {
            let (k, v) = pair?;
            if k != "host" && !is_hop(&k) {
                send = send.header(k, v);
            }
        }
    }
    if let Some(body) = body.filter(|b| !b.is_end_stream()) {
        send = send.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let res = match send.send().await {
        Ok(res) if res.status() != StatusCode::SWITCHING_PROTOCOLS => res,
        // 协议切换只发生在握手请求里; 普通请求拿到 101 视为上游异常
        Ok(_) => {
            return gateway(
                lua,
                "upstream tried to switch protocols on a non-upgrade request",
            );
        }
        Err(e) => return gateway(lua, &e.to_string()),
    };
    response_table(lua, res)
}

/// 协议升级请求的转发: 握手头 (含 Connection / Upgrade / Sec-WebSocket-*) 原样带到上游, 不带请求体。
/// 上游回 101 -> { status = 101, headers = 上游握手响应头 (原样), body = UpgradeTunnel 上游连接 },
/// 由 handle 回 101 给客户端并接成字节隧道; 上游拒绝 (401/404 等) 按普通响应转成响应表
async fn handshake(
    lua: &Lua,
    method: String,
    url: String,
    headers: &LuaTable,
) -> LuaResult<LuaTable> {
    let method = match reqwest::Method::from_bytes(method.as_bytes()) {
        Ok(m) => m,
        Err(_) => return gateway(lua, &format!("invalid method {method:?}")),
    };
    let mut send = proxy_client().map_err(lua_err)?.request(method, url);
    for pair in headers.pairs::<String, String>() {
        let (k, v) = pair?;
        if k != "host" && (k == "connection" || k == "upgrade" || !is_hop(&k)) {
            send = send.header(k, v);
        }
    }
    let res = match send.send().await {
        Ok(res) => res,
        Err(e) => return gateway(lua, &e.to_string()),
    };
    if res.status() != StatusCode::SWITCHING_PROTOCOLS {
        return response_table(lua, res);
    }
    let t = lua.create_table()?;
    t.raw_set("status", 101)?;
    t.raw_set("headers", headers_table(lua, res.headers())?)?;
    let io = match res.upgrade().await {
        Ok(io) => io,
        Err(e) => return gateway(lua, &e.to_string()),
    };
    // reqwest::Upgraded 已实现 tokio AsyncRead/AsyncWrite, 直接按 Duplex 装箱
    t.raw_set("body", lua.create_userdata(UpgradeTunnel(Box::new(io)))?)?;
    Ok(t)
}

/// 注册代理暴露给 Lua 的类型: StreamBody / UpgradeTunnel 是不透明句柄 (无方法), 只供 handle 识别
pub(crate) fn register(lua: &'static Lua, _module: &LuaTable) -> anyhow::Result<()> {
    lua.register_userdata_type::<StreamBody>(|_| {})?;
    lua.register_userdata_type::<UpgradeTunnel>(|_| {})?;
    Ok(())
}
