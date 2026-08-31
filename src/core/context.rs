use std::path::Path;

use mlua::Lua;

use crate::module;

pub struct Context {
    pub lua: &'static Lua,
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}

impl Context {
    pub fn new() -> Self {
        let lua: &'static Lua = Box::leak(Box::new(Lua::new()));
        Self { lua }
    }

    pub async fn start(&self, script: Option<&Path>) -> anyhow::Result<()> {
        module::register_module(self.lua)?;
        if let Some(s) = script {
            self.lua.load(s).exec_async().await?;
        }
        Ok(())
    }
}
