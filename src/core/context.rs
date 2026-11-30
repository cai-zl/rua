use std::path::Path;
use std::sync::Arc;

use mlua::Lua;

use crate::core::state::RuntimeState;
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
        lua.set_app_data(Arc::new(RuntimeState::new()));
        Self { lua }
    }

    pub async fn start(&self, script: Option<&Path>) -> anyhow::Result<()> {
        let result = self.run(script).await;
        // 脚本结束(含出错)后优雅停机: 先断开 mqtt/mysql 等资源, 再中止剩余后台任务
        RuntimeState::get(self.lua).shutdown().await;
        result
    }

    async fn run(&self, script: Option<&Path>) -> anyhow::Result<()> {
        module::register_module(self.lua)?;
        if let Some(s) = script {
            self.lua.load(s).exec_async().await?;
        }
        Ok(())
    }
}
