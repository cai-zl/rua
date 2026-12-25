//! HTTP 客户端: get/post_json/post_form/request/download/multipart + 响应对象
use anyhow::Context;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use mlua::prelude::*;
use reqwest::{Client, Response, multipart::Form};
use tokio::fs;
use tokio::io::AsyncWriteExt;

use super::http::HttpModule;
use crate::core::lua_err;

/// 上限避免 get/post_json/request 把超大响应整体读进内存导致 OOM (download 本身流式, 不受限)
const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

static CLIENT: LazyLock<Result<Client, String>> = LazyLock::new(|| {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("failed to build http client: {e}"))
});

/// 克隆句柄 (Client 内部是 Arc, clone 便宜); 构建失败 (TLS 后端初始化等) 只在首次调用时报错
pub(super) fn http_client() -> anyhow::Result<Client> {
    CLIENT
        .as_ref()
        .map(Client::clone)
        .map_err(anyhow::Error::msg)
}

impl HttpModule {
    async fn download(url: String, path: String) -> anyhow::Result<()> {
        let mut res = http_client()?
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
        let mut req = http_client()?.get(&url);
        if let Some(q) = query {
            req = req.query(&q);
        }
        HttpResponse::from_response(req.send().await?).await
    }

    async fn post_json(url: String, body: LuaTable) -> anyhow::Result<HttpResponse> {
        HttpResponse::from_response(http_client()?.post(&url).json(&body).send().await?).await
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
        HttpResponse::from_response(http_client()?.post(&url).form(&data).send().await?).await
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
        let mut req = http_client()?.request(method, &url);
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

    async fn lua_download(_lua: Lua, (url, path): (String, String)) -> LuaResult<()> {
        Self::download(url, path).await.map_err(lua_err)
    }

    async fn lua_get(
        _lua: Lua,
        (url, query): (String, Option<LuaTable>),
    ) -> LuaResult<HttpResponse> {
        Self::get(url, query).await.map_err(lua_err)
    }

    async fn lua_post_json(_lua: Lua, (url, body): (String, LuaTable)) -> LuaResult<HttpResponse> {
        Self::post_json(url, body).await.map_err(lua_err)
    }

    async fn lua_post_form(_lua: Lua, (url, form): (String, LuaTable)) -> LuaResult<HttpResponse> {
        Self::post_form(url, form).await.map_err(lua_err)
    }

    async fn lua_request(_lua: Lua, opts: LuaTable) -> LuaResult<HttpResponse> {
        Self::request(opts).await.map_err(lua_err)
    }
}

/// 注册客户端 API 到模块表
pub(crate) fn register(lua: &'static Lua, module: &LuaTable) -> anyhow::Result<()> {
    // reqwest 以 rustls-no-provider 编译 (去掉默认 aws-lc, 与 sqlx 统一到 ring): 进程级 provider 只能装一次, 已装时的 Err 忽略
    let _ = rustls::crypto::ring::default_provider().install_default();
    lua.register_userdata_type::<HttpFormDataUserData>(|_| {})?;
    module.set(
        "download",
        lua.create_async_function(HttpModule::lua_download)?,
    )?;
    module.set("get", lua.create_async_function(HttpModule::lua_get)?)?;
    module.set(
        "post_json",
        lua.create_async_function(HttpModule::lua_post_json)?,
    )?;
    module.set(
        "post_form",
        lua.create_async_function(HttpModule::lua_post_form)?,
    )?;
    module.set(
        "request",
        lua.create_async_function(HttpModule::lua_request)?,
    )?;
    module.set(
        "multipart",
        lua.create_function(|_lua, _: ()| Ok(HttpFormDataUserData::new()))?,
    )?;
    Ok(())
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
            http_client()?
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
            this.send(url).await.map_err(lua_err)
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
}
