use std::sync::Arc;
use std::{future::Future, path::Path};

use mlua::{Lua, prelude::LuaTable};

use crate::core::state::RuntimeState;
use crate::module::project::ProjectModule;
use crate::module::{self, LuaModule};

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

    /// rua lua <script> [args]: 无清单, 启动时全量注册所有内置模块
    pub async fn run_script(&self, script: &Path, args: &[String]) -> anyhow::Result<()> {
        self.finish(self.run(script, args)).await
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

    async fn run(&self, script: &Path, args: &[String]) -> anyhow::Result<()> {
        module::register_module(self.lua)?;
        // 脚本参数: arg[0] 为脚本路径(命令行原样), arg[1..] 为命令行参数
        let arg = self.lua.create_table()?;
        arg.set(0, script.to_string_lossy().to_string())?;
        for (i, a) in args.iter().enumerate() {
            arg.set(i + 1, a.as_str())?;
        }
        self.lua.globals().set("arg", arg)?;
        // require 优先按脚本目录查找: 多文件脚本换目录运行也能找到自己的模块
        if let Some(dir) = script.parent().filter(|d| !d.as_os_str().is_empty()) {
            let dir = dir.to_string_lossy().replace('\\', "/");
            let package: LuaTable = self.lua.globals().get("package")?;
            let path: String = package.get("path")?;
            package.set("path", format!("{dir}/?.lua;{dir}/?/init.lua;{path}"))?;
        }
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
