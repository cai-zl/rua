use anyhow::Context;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper::service::service_fn;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use mlua::prelude::*;
use reqwest::{Client, Response, multipart::Form};
use tokio::fs;
use tokio::io::AsyncWriteExt;

use crate::core::state::RuntimeState;
use crate::module::LuaModule;

/// 上限避免 get/post_json/request 把超大响应整体读进内存导致 OOM (download 本身流式, 不受限)
const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

/// serve 的请求体上限, 超限直接 413
const MAX_REQUEST_BYTES: usize = 10 * 1024 * 1024;

static CLIENT: LazyLock<Client> = LazyLock::new(|| {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .expect("failed to build http client")
});

pub struct HttpModule;

impl HttpModule {
    async fn download(url: String, path: String) -> anyhow::Result<()> {
        let mut res = CLIENT
            .get(&url)
            .send()
            .await?
            .error_for_status()
            .context("http download request failed")?;
        let mut file = fs::File::create(&path)
            .await
            .context("failed to create download target file")?;
        while let Some(chunk) = res.chunk().await? {
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        Ok(())
    }

    async fn get(url: String, query: Option<LuaTable>) -> anyhow::Result<HttpResponse> {
        let mut req = CLIENT.get(&url);
        if let Some(q) = query {
            req = req.query(&q);
        }
        HttpResponse::from_response(req.send().await?).await
    }

    async fn post_json(url: String, body: LuaTable) -> anyhow::Result<HttpResponse> {
        HttpResponse::from_response(CLIENT.post(&url).json(&body).send().await?).await
    }

    async fn post_form(url: String, form: LuaTable) -> anyhow::Result<HttpResponse> {
        let mut data = vec![];
        for f in form.pairs::<LuaValue, LuaValue>() {
            let (k, v) = f?;
            let (Some(k), Some(v)) = (k.as_string(), v.as_string()) else {
                return Err(anyhow::anyhow!("form key and value must be strings"));
            };
            data.push((k.to_owned(), v.to_owned()));
        }
        HttpResponse::from_response(CLIENT.post(&url).form(&data).send().await?).await
    }

    /// Generic request: `{ url, method = "GET", headers = {..}, body = "str" | table, timeout_ms = 5000 }`.
    async fn request(opts: LuaTable) -> anyhow::Result<HttpResponse> {
        let url: String = opts.get("url")?;
        let method: Option<String> = opts.get("method")?;
        let query: Option<LuaTable> = opts.get("query")?;
        let headers: Option<LuaTable> = opts.get("headers")?;
        let body: Option<LuaValue> = opts.get("body")?;
        let timeout_ms: Option<u64> = opts.get("timeout_ms")?;
        let method = method.unwrap_or_else(|| "GET".to_string());
        let method = reqwest::Method::from_bytes(method.to_uppercase().as_bytes())?;
        let mut req = CLIENT.request(method, &url);
        if let Some(ms) = timeout_ms {
            req = req.timeout(Duration::from_millis(ms));
        }
        if let Some(q) = query {
            req = req.query(&q);
        }
        if let Some(headers) = headers {
            for pair in headers.pairs::<String, String>() {
                let (k, v) = pair?;
                req = req.header(k, v);
            }
        }
        if let Some(body) = body {
            match body {
                LuaValue::String(s) => {
                    req = req.body(s.to_str()?.to_string());
                }
                LuaValue::Table(t) => {
                    req = req.json(&t);
                }
                v => {
                    return Err(anyhow::anyhow!("unsupported body type: {}", v.type_name()));
                }
            }
        }
        HttpResponse::from_response(req.send().await?).await
    }
}

impl HttpModule {
    async fn lua_download(_lua: Lua, (url, path): (String, String)) -> LuaResult<()> {
        Ok(Self::download(url, path).await?)
    }

    async fn lua_get(
        _lua: Lua,
        (url, query): (String, Option<LuaTable>),
    ) -> LuaResult<HttpResponse> {
        Ok(Self::get(url, query).await?)
    }

    async fn lua_post_json(_lua: Lua, (url, body): (String, LuaTable)) -> LuaResult<HttpResponse> {
        Ok(Self::post_json(url, body).await?)
    }

    async fn lua_post_form(_lua: Lua, (url, form): (String, LuaTable)) -> LuaResult<HttpResponse> {
        Ok(Self::post_form(url, form).await?)
    }

    async fn lua_request(_lua: Lua, opts: LuaTable) -> LuaResult<HttpResponse> {
        Ok(Self::request(opts).await?)
    }
}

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

impl LuaModule for HttpModule {
    const NAME: &'static str = "http";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        lua.register_userdata_type::<HttpFormDataUserData>(|_| {})?;
        module.set("download", lua.create_async_function(Self::lua_download)?)?;
        module.set("get", lua.create_async_function(Self::lua_get)?)?;
        module.set("post_json", lua.create_async_function(Self::lua_post_json)?)?;
        module.set("post_form", lua.create_async_function(Self::lua_post_form)?)?;
        module.set("request", lua.create_async_function(Self::lua_request)?)?;
        module.set("serve", lua.create_async_function(Self::serve)?)?;
        module.set(
            "multipart",
            lua.create_function(|_lua, _: ()| Ok(HttpFormDataUserData::new()))?,
        )?;
        lua.register_module(Self::NAME, module)?;
        Ok(())
    }
}

pub struct HttpFormDataUserData {
    form_data: Vec<(u8, String, String)>,
}

impl HttpFormDataUserData {
    pub fn new() -> Self {
        Self { form_data: vec![] }
    }

    pub async fn send(&mut self, url: String) -> anyhow::Result<HttpResponse> {
        let mut multipart = Form::new();
        for (t, k, v) in &self.form_data {
            match t {
                1 => {
                    multipart = multipart.text(k.clone(), v.clone());
                }
                2 => {
                    multipart = multipart.file(k.clone(), v.clone()).await?;
                }
                _ => {}
            }
        }
        HttpResponse::from_response(
            CLIENT
                .post(&url)
                .multipart(multipart)
                .send()
                .await
                .context("http multipart request failed")?,
        )
        .await
    }
}

impl LuaUserData for HttpFormDataUserData {
    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("text", |_lua, this, (k, v): (String, String)| {
            this.form_data.push((1, k, v));
            Ok(())
        });
        methods.add_method_mut("file", |_lua, this, (k, v): (String, String)| {
            this.form_data.push((2, k, v));
            Ok(())
        });
        methods.add_async_method_mut("send", async |_lua, mut this, url: String| {
            Ok(this.send(url).await?)
        });
    }
}

pub struct HttpResponse {
    status_code: u16,
    status_msg: String,
    headers: HashMap<String, Vec<String>>,
    bytes: Vec<u8>,
}

impl HttpResponse {
    pub async fn from_response(response: Response) -> anyhow::Result<Self> {
        let status = response.status();
        let status_code = status.as_u16();
        let status_msg = status.as_str();
        let mut h: HashMap<String, Vec<String>> = HashMap::new();
        for (k, v) in response.headers() {
            h.entry(k.to_string())
                .or_default()
                .push(String::from_utf8_lossy(v.as_bytes()).to_string());
        }
        let mut response = response;
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if buf.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(anyhow::anyhow!(
                    "response body exceeds the {} bytes limit",
                    MAX_RESPONSE_BYTES
                ));
            }
            buf.extend_from_slice(&chunk);
        }
        let bytes = buf;
        Ok(Self {
            status_code,
            status_msg: status_msg.to_string(),
            headers: h,
            bytes,
        })
    }
}

impl IntoLua for HttpResponse {
    fn into_lua(self, lua: &Lua) -> LuaResult<LuaValue> {
        let res = lua.create_table()?;
        res.set("status_code", self.status_code)?;
        res.set("status_msg", self.status_msg)?;
        res.set("text", String::from_utf8_lossy(&self.bytes).to_string())?;
        res.set("bytes", lua.create_string(&self.bytes)?)?;
        res.set("headers", lua.to_value(&self.headers)?)?;
        Ok(LuaValue::Table(res))
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::module::net::http::HttpModule;
    use crate::module::testing;

    // 离线可跑: 参数校验都在发网络请求之前返回错误
    #[tokio::test]
    async fn error_paths_test() {
        let lua = testing::lua_with::<HttpModule>();
        lua.load(
            r#"
        local http = require('http')
        assert(not pcall(http.request, {}))
        assert(not pcall(http.request, { url = 'http://127.0.0.1:1', method = 'BOGUS' }))
        assert(not pcall(http.request, { url = 'http://127.0.0.1:1', body = 42 }))
        assert(not pcall(http.post_form, 'http://127.0.0.1:1', { a = 1 }))
        "#,
        )
        .exec_async()
        .await
        .unwrap();
    }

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
