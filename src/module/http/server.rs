//! HTTP 服务端: http.serve + 请求/响应处理
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::service::service_fn;

use mlua::prelude::*;

use super::HttpModule;
use crate::core::state::RuntimeState;

/// serve 的请求体上限, 超限直接 413
const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;

impl HttpModule {
    /// 在 addr (如 "127.0.0.1:8080") 上启动 HTTP/1.1 服务器, 返回实际监听地址 (端口 0 时取随机端口)。
    /// handler(req) 收到 { method, path, headers, body }, 返回 string (200, text/plain) 或 { status, headers, body };
    /// handler 报错返回 500。服务跑在后台任务里, 脚本结束时随之关闭
    async fn serve(lua: Lua, (addr, handler): (String, LuaFunction)) -> LuaResult<String> {
        let listener = tokio::net::TcpListener::bind(&addr).await?;
        let bound = listener.local_addr()?.to_string();
        let state = RuntimeState::get(&lua);
        let report_state = state.clone();
        let accept = tokio::spawn(async move {
            // 连接任务由本任务持有: abort 本任务即关闭监听并中止全部连接
            let mut conns = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    Some(_) = conns.join_next(), if !conns.is_empty() => {}
                    accepted = listener.accept() => {
                        let (stream, _) = match accepted {
                            Ok(v) => v,
                            Err(e) => {
                                report_state.report_error("http.server", &e.to_string()).await;
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                continue;
                            }
                        };
                        let lua = lua.clone();
                        let handler = handler.clone();
                        conns.spawn(async move {
                            let service = service_fn(move |req| {
                                let lua = lua.clone();
                                let handler = handler.clone();
                                async move {
                                    Ok::<_, std::convert::Infallible>(Self::handle(lua, handler, req).await)
                                }
                            });
                            // 连接层错误 (对端提前断开等) 属正常情况, 不上报
                            let _ = hyper_util::server::conn::auto::Builder::new(
                                hyper_util::rt::TokioExecutor::new(),
                            )
                            .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                            .await;
                        });
                    }
                }
            }
        });
        state.track("http/server", accept.abort_handle());
        Ok(bound)
    }

    /// 单个请求 -> 响应; 任何一步出错都转成 413/500 响应, 不让连接任务失败
    async fn handle(
        lua: Lua,
        handler: LuaFunction,
        req: hyper::Request<hyper::body::Incoming>,
    ) -> hyper::Response<Full<Bytes>> {
        let (parts, body) = req.into_parts();
        let bytes = match BodyExt::collect(Limited::new(body, MAX_REQUEST_BYTES)).await {
            Ok(c) => c.to_bytes(),
            Err(_) => return Self::response(413, &[], b"request body too large"),
        };
        let req = match lua.create_table() {
            Ok(t) => t,
            Err(_) => return Self::response(500, &[], b"internal error"),
        };
        let build = (|| -> LuaResult<()> {
            req.set("method", parts.method.as_str())?;
            req.set(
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
            req.set("headers", headers)?;
            req.set("body", lua.create_string(&bytes)?)?;
            Ok(())
        })();
        let result = match build {
            Ok(()) => handler.call_async::<LuaValue>((req,)).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(LuaValue::String(s)) => {
                let body = s.to_str().map(|v| v.to_string()).unwrap_or_default();
                Self::response(
                    200,
                    &[("content-type", "text/plain; charset=utf-8")],
                    body.as_bytes(),
                )
            }
            Ok(LuaValue::Table(t)) => {
                let resp = (|| -> LuaResult<hyper::Response<Full<Bytes>>> {
                    let status: Option<u16> = t.get("status")?;
                    let headers: Option<LuaTable> = t.get("headers")?;
                    let body: Option<LuaString> = t.get("body")?;
                    let mut builder = hyper::Response::builder().status(status.unwrap_or(200));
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
                        .body(Full::new(Bytes::from(body_bytes)))
                        .map_err(|e| LuaError::RuntimeError(format!("invalid response: {e}")))
                })();
                resp.unwrap_or_else(|_| Self::response(500, &[], b"invalid response table"))
            }
            Ok(_) => Self::response(200, &[], b""),
            Err(e) => Self::response(
                500,
                &[("content-type", "text/plain; charset=utf-8")],
                e.to_string().as_bytes(),
            ),
        }
    }

    fn response(
        status: u16,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> hyper::Response<Full<Bytes>> {
        let mut builder = hyper::Response::builder().status(status);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        builder
            .body(Full::new(Bytes::copy_from_slice(body)))
            .unwrap_or_else(|_| hyper::Response::new(Full::new(Bytes::new())))
    }
}

/// 注册服务端 API 到模块表
pub(crate) fn register(lua: &'static Lua, module: &LuaTable) -> anyhow::Result<()> {
    module.set("serve", lua.create_async_function(HttpModule::serve)?)?;
    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::module::http::client::CLIENT;
    use crate::module::testing;

    #[tokio::test]
    async fn serve_handles_requests() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        local addr = http.serve('127.0.0.1:0', function(req)
            if req.path == '/json' then
                return { status = 201, headers = { ['content-type'] = 'application/json' }, body = '{"ok":true}' }
            end
            if req.path == '/err' then error('boom') end
            return req.method .. ' ' .. req.body
        end)
        assert(type(addr) == 'string' and #addr > 0)
        addr_global = addr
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
        RuntimeState::get(lua).shutdown().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(CLIENT.get(format!("{base}/x")).send().await.is_err());
    }
}
