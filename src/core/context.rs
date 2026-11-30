use std::{future::Future, path::Path};
use std::sync::Arc;

use mlua::Lua;

use crate::core::state::RuntimeState;
use crate::module::{self, LuaModule};
use crate::module::project::ProjectModule;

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

    /// rua lua <script>: 无清单, 启动时全量注册所有内置模块
    pub async fn run_script(&self, script: &Path) -> anyhow::Result<()> {
        self.finish(self.run(script)).await
    }

    /// 加载 rua.lua, 按定义顺序打印其中的任务
    pub async fn list_tasks(&self, manifest: &Path) -> anyhow::Result<()> {
        self.finish(async {
            self.load_project(manifest).await?;
            ProjectModule::list_tasks(self.lua);
            Ok(())
        })
        .await
    }

    /// 加载 rua.lua 并执行任务 (name 为 None 时执行 default)
    pub async fn run_task(
        &self,
        manifest: &Path,
        name: Option<&str>,
        args: &[String],
    ) -> anyhow::Result<()> {
        self.finish(async {
            self.load_project(manifest).await?;
            ProjectModule::run_task(self.lua, name, args).await
        })
        .await
    }

    async fn run(&self, script: &Path) -> anyhow::Result<()> {
        module::register_module(self.lua)?;
        self.lua.load(script).exec_async().await?;
        Ok(())
    }

    /// 项目模式: project 自身始终可用, 其余内置模块按清单里的声明在首次 require 时注册
    async fn load_project(&self, manifest: &Path) -> anyhow::Result<()> {
        ProjectModule::registry(self.lua)?;
        ProjectModule::install_lazy(self.lua)?;
        self.lua.load(manifest).exec_async().await?;
        Ok(())
    }

    /// 脚本/任务结束(含出错)后优雅停机: 先断开 mqtt/mysql 等资源, 再中止剩余后台任务
    async fn finish(&self, job: impl Future<Output = anyhow::Result<()>>) -> anyhow::Result<()> {
        let result = job.await;
        RuntimeState::get(self.lua).shutdown().await;
        result
    }
}
