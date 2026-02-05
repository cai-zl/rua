use std::collections::HashMap;

use mlua::prelude::*;
use reqwest::{Client, Response, multipart::Form};
use tokio::fs;

use crate::{module::StatelessModule, util};

pub struct HttpModule;

impl HttpModule {
    async fn download(url: String, path: String) -> anyhow::Result<()> {
        let p = util::check_file_path(&path)?;
        let res = reqwest::get(url).await?;
        let data = res.bytes().await?;
        fs::write(p, data.to_vec()).await?;
        Ok(())
    }

    async fn get(url: String) -> anyhow::Result<HttpResponse> {
        Ok(HttpResponse::from_response(reqwest::get(url).await?).await?)
    }

    async fn post_json(url: String, body: LuaTable) -> anyhow::Result<HttpResponse> {
        Ok(HttpResponse::from_response(Client::new().post(url).json(&body).send().await?).await?)
    }

    async fn post_form(url: String, form: LuaTable) -> anyhow::Result<HttpResponse> {
        let mut data = vec![];
        for f in form.pairs::<LuaValue, LuaValue>() {
            let (k, v) = f?;
            if let Some(k) = k.as_string() {
                if let Some(v) = v.as_string() {
                    data.push((k.clone(), v.clone()));
                }
            }
        }
        Ok(HttpResponse::from_response(Client::new().post(url).form(&data).send().await?).await?)
    }
}

impl HttpModule {
    async fn lua_download(_lua: Lua, (url, path): (String, String)) -> LuaResult<()> {
        Ok(Self::download(url, path).await?)
    }

    async fn lua_get(_lua: Lua, url: String) -> LuaResult<HttpResponse> {
        Ok(Self::get(url).await?)
    }

    async fn lua_post_json(_lua: Lua, (url, body): (String, LuaTable)) -> LuaResult<HttpResponse> {
        Ok(Self::post_json(url, body).await?)
    }

    async fn lua_post_form(_lua: Lua, (url, form): (String, LuaTable)) -> LuaResult<HttpResponse> {
        Ok(Self::post_form(url, form).await?)
    }
}

impl StatelessModule for HttpModule {
    fn registry(lua: &Lua) -> anyhow::Result<()> {
        let module = lua.create_table()?;
        lua.register_userdata_type::<HttpFormDataUserData>(|_| {})?;
        module.set("download", lua.create_async_function(Self::lua_download)?)?;
        module.set("get", lua.create_async_function(Self::lua_get)?)?;
        module.set("post_json", lua.create_async_function(Self::lua_post_json)?)?;
        module.set("post_form", lua.create_async_function(Self::lua_post_form)?)?;
        module.set(
            "form_data",
            lua.create_function(|_lua, _: ()| Ok(HttpFormDataUserData::new()))?,
        )?;
        lua.register_module("http", module)?;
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
        Ok(
            HttpResponse::from_response(Client::new().post(url).multipart(multipart).send().await?)
                .await?,
        )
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
            this.send(url).await?;
            Ok(())
        });
    }
}

pub struct HttpResponse {
    status_code: u16,
    status_msg: String,
    headers: HashMap<String, Vec<String>>,
    text: String,
}

impl HttpResponse {
    pub async fn from_response(response: Response) -> anyhow::Result<Self> {
        let status = response.status();
        let status_code = status.as_u16();
        let status_msg = status.as_str();
        let headers = response.headers();
        let mut h: HashMap<String, Vec<String>> = HashMap::new();
        for (k, v) in headers {
            let k = k.to_string();
            if h.contains_key(&k) {
                if let Some(hs) = h.get_mut(&k) {
                    hs.push(String::from_utf8_lossy(v.as_bytes()).to_string());
                }
            } else {
                h.insert(k, vec![String::from_utf8_lossy(v.as_bytes()).to_string()]);
            }
        }
        let text = response.text().await?;
        Ok(Self {
            status_code,
            status_msg: status_msg.to_string(),
            headers: h,
            text,
        })
    }
}

impl IntoLua for HttpResponse {
    fn into_lua(self, lua: &Lua) -> LuaResult<LuaValue> {
        let res = lua.create_table()?;
        res.set("status_code", self.status_code)?;
        res.set("status_msg", self.status_msg)?;
        res.set("text", self.text)?;
        res.set("headers", lua.to_value(&self.headers)?)?;
        Ok(LuaValue::Table(res))
    }
}
