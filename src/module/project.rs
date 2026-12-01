use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mlua::prelude::*;

use crate::module::{self, LuaModule};

/// rua.lua 中定义的一个任务
struct Task {
    name: String,
    desc: Option<String>,
    func: LuaFunction,
}

/// 项目状态: 存于 Lua app_data, 未安装则自动创建 (project.task / project.dep 与 run/ls 子命令共用)
#[derive(Default)]
struct ProjectState {
    tasks: Vec<Task>,
    deps: Vec<String>,
}

pub struct ProjectModule;

/// 从 start 逐级向上找 rua.lua
fn find_manifest_from(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .map(|dir| dir.join("rua.lua"))
        .find(|p| p.is_file())
}

impl ProjectModule {
    fn state(lua: &Lua) -> Arc<Mutex<ProjectState>> {
        if let Some(state) = lua.app_data_ref::<Arc<Mutex<ProjectState>>>() {
            return state.clone();
        }
        let state = Arc::new(Mutex::new(ProjectState::default()));
        lua.set_app_data(state.clone());
        state
    }

    /// 可被项目依赖的内置模块名 (project 自身始终可用, 不在其列), 逗号分隔
    pub(crate) fn dependables() -> String {
        module::BUILTIN
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| *name != Self::NAME)
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// 项目模式按需加载: 除 project 外的内置模块挂到 package.preload, 首次 require 时校验已声明再注册
    pub(crate) fn install_lazy(lua: &'static Lua) -> anyhow::Result<()> {
        let package: LuaTable = lua.globals().get("package")?;
        let preload: LuaTable = package.get("preload")?;
        for (name, registry) in module::BUILTIN {
            if *name == Self::NAME {
                continue;
            }
            let name = name.to_string();
            let registry = *registry;
            let key = name.clone();
            // 闭包内用捕获的 &'static Lua (同 mqtt 回调模式): registry 需要 static 生命周期
            let hook = lua.create_function(move |_, (): ()| {
                let state = Self::state(lua);
                let declared = state.lock().unwrap().deps.contains(&name);
                if !declared {
                    return Err(LuaError::RuntimeError(format!(
                        "module `{name}` is not declared; add project.dep(\"{name}\") to rua.lua"
                    )));
                }
                registry(lua).map_err(|e| anyhow::anyhow!("{name} module load error: {e}"))?;
                let package: LuaTable = lua.globals().get("package")?;
                let loaded: LuaTable = package.get("loaded")?;
                loaded.get::<LuaTable>(name.as_str())
            })?;
            preload.set(key, hook)?;
        }
        Ok(())
    }

    /// 向上查找 rua.lua 并把 cwd 切到其所在目录 (任务内相对路径以项目根为准), 返回清单路径
    pub(crate) fn enter_project() -> anyhow::Result<PathBuf> {
        let cwd = std::env::current_dir()?;
        let manifest = find_manifest_from(&cwd).ok_or_else(|| {
            anyhow::anyhow!("rua.lua not found in {} or any parent", cwd.display())
        })?;
        std::env::set_current_dir(manifest.parent().unwrap())?;
        Ok(manifest)
    }

    /// 生成项目骨架: <name>/rua.lua + <name>/src/main.lua
    pub(crate) fn scaffold(name: &str) -> anyhow::Result<()> {
        let root = Path::new(name);
        if root.exists() {
            anyhow::bail!("directory `{name}` already exists");
        }
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(root.join("rua.lua"), MANIFEST)?;
        std::fs::write(root.join("src/main.lua"), MAIN)?;
        println!("created `{name}`; try: cd {name} && rua run");
        Ok(())
    }

    /// rua add <module>: 校验名字后把 project.dep("<module>") 追加到项目清单
    pub(crate) fn add_dep(name: &str) -> anyhow::Result<()> {
        if name == Self::NAME {
            anyhow::bail!("module `{name}` is always available in a project");
        }
        if !module::is_builtin(name) {
            anyhow::bail!(
                "unknown module `{name}`; available: {}",
                Self::dependables()
            );
        }
        let manifest = Self::enter_project()?;
        if Self::append_dep(&manifest, name)? {
            println!("added `{name}` to rua.lua");
        } else {
            println!("module `{name}` is already a dependency");
        }
        Ok(())
    }

    /// 在清单末尾追加 project.dep("<name>"); 已有同样字面行则不改写并返回 false
    fn append_dep(manifest: &Path, name: &str) -> anyhow::Result<bool> {
        let src = std::fs::read_to_string(manifest)?;
        let line = format!("project.dep(\"{name}\")");
        // shortcut: 只识别 project.dep("x") 字面行, 清单用循环声明时会重复追加 (运行时去重, 无害)
        if src.lines().any(|l| l.trim() == line) {
            return Ok(false);
        }
        let mut out = src;
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&line);
        out.push('\n');
        std::fs::write(manifest, out)?;
        Ok(true)
    }

    /// 按定义顺序打印 name + desc
    pub(crate) fn list_tasks(lua: &Lua) {
        let state = Self::state(lua);
        let state = state.lock().unwrap();
        for task in state.tasks.iter() {
            match &task.desc {
                Some(desc) => println!("{}  {}", task.name, desc),
                None => println!("{}", task.name),
            }
        }
    }

    /// 执行任务; name 为 None 时执行 default; args 为任务名之后的参数 (1 基数组)
    pub(crate) async fn run_task(
        lua: &'static Lua,
        name: Option<&str>,
        args: &[String],
    ) -> anyhow::Result<()> {
        let name = name.unwrap_or("default");
        let func = {
            let state = Self::state(lua);
            let state = state.lock().unwrap();
            let task = state.tasks.iter().find(|t| t.name == name).ok_or_else(|| {
                let available: Vec<&str> = state.tasks.iter().map(|t| t.name.as_str()).collect();
                anyhow::anyhow!(
                    "no task `{name}`; available: {}",
                    if available.is_empty() {
                        "(none)".to_string()
                    } else {
                        available.join(", ")
                    }
                )
            })?;
            task.func.clone()
        };
        let args_table = lua.create_table()?;
        for (i, arg) in args.iter().enumerate() {
            args_table.set(i + 1, arg.as_str())?;
        }
        func.call_async::<()>((args_table,)).await?;
        Ok(())
    }
}

impl LuaModule for ProjectModule {
    const NAME: &'static str = "project";

    fn registry(lua: &'static Lua) -> anyhow::Result<()> {
        let api = lua.create_table()?;
        api.set(
            "task",
            lua.create_function(
                |lua, (name, func, desc): (String, LuaFunction, Option<String>)| {
                    // 同名任务后定义覆盖, 保留首次定义的位置
                    let state = Self::state(lua);
                    let mut state = state.lock().unwrap();
                    match state.tasks.iter_mut().find(|t| t.name == name) {
                        Some(t) => *t = Task { name, desc, func },
                        None => state.tasks.push(Task { name, desc, func }),
                    }
                    Ok(())
                },
            )?,
        )?;
        api.set(
            "dep",
            lua.create_function(|lua, name: String| {
                // 只允许内置模块; 重复声明忽略
                if !module::is_builtin(&name) {
                    return Err(LuaError::RuntimeError(format!(
                        "unknown module `{name}`; available: {}",
                        Self::dependables()
                    )));
                }
                let state = Self::state(lua);
                let mut state = state.lock().unwrap();
                if !state.deps.contains(&name) {
                    state.deps.push(name);
                }
                Ok(())
            })?,
        )?;
        lua.register_module(Self::NAME, api)?;
        Ok(())
    }
}

const MANIFEST: &str = r#"-- 项目清单: project.dep 声明依赖的内置模块 (必须写在对应 require 之前, `rua add <module>` 可追加)
local project = require("project")
project.dep("log")
project.dep("rt")
local rt = require("rt")

-- 不带任务名时执行 default; args 为任务名之后的参数 (1 基数组)
project.task("default", function(args)
    return rt.execute("src/main.lua")
end, "运行 src/main.lua")
"#;

const MAIN: &str = r#"local log = require("log")

log.info("hello from rua")
"#;

#[cfg(test)]
mod test {
    use super::*;
    use crate::module::testing;

    #[test]
    fn find_manifest_from_walks_up() {
        let root = std::env::temp_dir().join(format!("rua-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("rua.lua"), "").unwrap();
        assert_eq!(
            find_manifest_from(&root.join("a/b")),
            Some(root.join("rua.lua"))
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    // 依赖 std 的 str/log 示例模块
    #[cfg(feature = "std")]
    #[test]
    fn lazy_require_is_gated_by_declared_deps() {
        let lua = testing::lua_with::<ProjectModule>();
        ProjectModule::install_lazy(lua).unwrap();
        // 未声明: 内置模块 require 报错
        let err = lua.load("require('str')").exec().unwrap_err().to_string();
        assert!(err.contains("module `str` is not declared"), "{err}");
        // 声明后: 首次 require 触发注册
        lua.load("require('project').dep('log')").exec().unwrap();
        lua.load("assert(type(require('log')) == 'table')")
            .exec()
            .unwrap();
        // 非内置名字: 声明时报错
        let err = lua
            .load("require('project').dep('nope')")
            .exec()
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown module `nope`"), "{err}");
    }

    #[test]
    fn append_dep_appends_once_and_preserves_content() {
        let dir = std::env::temp_dir().join(format!("rua-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("rua.lua");
        std::fs::write(&manifest, "local project = require(\"project\")").unwrap();
        assert!(ProjectModule::append_dep(&manifest, "http").unwrap());
        assert!(!ProjectModule::append_dep(&manifest, "http").unwrap());
        assert_eq!(
            std::fs::read_to_string(&manifest).unwrap(),
            "local project = require(\"project\")\nproject.dep(\"http\")\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn run_task_passes_args_and_reports_missing() {
        let lua = testing::lua_with::<ProjectModule>();
        lua.load(
            r#"
            local project = require("project")
            project.task("echo", function(args) error("first " .. args[1]) end, "desc")
            project.task("echo", function(args) error("second " .. args[1] .. "," .. args[2]) end)
            "#,
        )
        .exec()
        .unwrap();
        let args = vec!["a".to_string(), "b".to_string()];
        // 后定义覆盖同名任务, 参数透传
        let err = ProjectModule::run_task(lua, Some("echo"), &args)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("second a,b"), "{err}");
        let err = ProjectModule::run_task(lua, Some("nope"), &[])
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(err, "no task `nope`; available: echo");
        let err = ProjectModule::run_task(lua, None, &[])
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(err, "no task `default`; available: echo");
    }
}
