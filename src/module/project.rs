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

/// 项目状态: 存于 Lua app_data, 未安装则自动创建 (project.task / project.dep / project.threads 与 run/ls 子命令共用)
#[derive(Default)]
struct ProjectState {
    tasks: Vec<Task>,
    deps: Vec<String>,
    /// 调度器线程数: 0 = 逻辑核数, 1 = 单线程调度器, >=2 = worker 数; 只在 main 建运行时前读取一次
    threads: usize,
}

pub struct ProjectModule;

/// module_list! 清单行格式统一为 dir::file::Ty (见 module/mod.rs); feature-less 的本文件经此自引用提供三段路径
#[allow(
    clippy::module_inception,
    reason = "module_list! 清单统一 dir::file::Ty 行格式, feature-less 的 group 文件经此别名自引用"
)]
pub(crate) mod project {
    pub(crate) use super::ProjectModule;
}

/// 脚手架布局: Simple = rua.lua + main.lua + src/app.lua; Full 追加 etc/config.toml、ext/、tests/、scripts/、README.md、.gitignore
#[derive(Clone, Copy)]
pub(crate) enum Layout {
    Simple,
    Full,
}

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
                let declared = state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .deps
                    .contains(&name);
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
        module::reserve_missing(lua)?;
        Ok(())
    }

    /// 向上查找 rua.lua 并把 cwd 切到其所在目录 (任务内相对路径以项目根为准), 返回清单路径
    pub(crate) fn enter_project() -> anyhow::Result<PathBuf> {
        let cwd = std::env::current_dir()?;
        let manifest = find_manifest_from(&cwd).ok_or_else(|| {
            anyhow::anyhow!("rua.lua not found in {} or any parent", cwd.display())
        })?;
        let Some(root) = manifest.parent() else {
            anyhow::bail!("manifest {} has no parent directory", manifest.display())
        };
        std::env::set_current_dir(root)?;
        Ok(manifest)
    }

    fn layout_suffix(layout: Layout) -> &'static str {
        match layout {
            Layout::Simple => "",
            Layout::Full => " (full layout)",
        }
    }

    /// 生成项目骨架: 简单目录 <name>/rua.lua + main.lua + src/app.lua; Full 在此基础上追加 config.toml/ext/tests/scripts/README/.gitignore
    pub(crate) fn scaffold(name: &str, layout: Layout) -> anyhow::Result<()> {
        let root = Path::new(name);
        if root.exists() {
            anyhow::bail!("directory `{name}` already exists");
        }
        Self::write_scaffold(root, layout)?;
        println!(
            "created `{name}`{}; try: cd {name} && rua run",
            Self::layout_suffix(layout)
        );
        Ok(())
    }

    /// rua init: 在当前 (空) 目录生成同套骨架; 目录非空即拒绝, 不写任何文件
    pub(crate) fn init(dir: &Path, layout: Layout) -> anyhow::Result<()> {
        let entries: Vec<String> = std::fs::read_dir(dir)?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<_>>()?;
        if !entries.is_empty() {
            let shown = entries
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::bail!(
                "current directory is not empty ({} entries: {shown}); rua init requires an empty directory",
                entries.len()
            );
        }
        let name = Self::write_scaffold(dir, layout)?;
        println!(
            "created `{name}`{}; try: rua run",
            Self::layout_suffix(layout)
        );
        Ok(())
    }

    /// 写入骨架文件, 返回 <name> (取末级目录名: rua new a/b/demo → demo)
    fn write_scaffold(root: &Path, layout: Layout) -> anyhow::Result<String> {
        let display = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut files = vec![
            (
                "rua.lua",
                if matches!(layout, Layout::Full) {
                    MANIFEST_FULL
                } else {
                    MANIFEST
                }
                .to_string(),
            ),
            (
                "main.lua",
                if matches!(layout, Layout::Full) {
                    MAIN_FULL
                } else {
                    MAIN
                }
                .to_string(),
            ),
            (
                "src/app.lua",
                if matches!(layout, Layout::Full) {
                    APP_FULL
                } else {
                    APP
                }
                .to_string(),
            ),
        ];
        if matches!(layout, Layout::Full) {
            files.extend([
                ("etc/config.toml", CONFIG_TOML.replace("<name>", &display)),
                ("ext/hello.lua", HELLO_EXT.to_string()),
                ("tests/run.lua", TEST_RUN.to_string()),
                ("tests/test_app.lua", TEST_APP.to_string()),
                ("scripts/hello.lua", SCRIPT.to_string()),
                ("README.md", README.replace("<name>", &display)),
                (".gitignore", GITIGNORE.to_string()),
            ]);
        }
        for (rel, content) in files {
            let path = root.join(rel);
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, content)?;
        }
        Ok(display)
    }

    /// rua add <module>: 校验名字后把 project.dep("<module>") 追加到项目清单
    pub(crate) fn add_dep(name: &str) -> anyhow::Result<()> {
        if name == Self::NAME {
            anyhow::bail!("module `{name}` is always available in a project");
        }
        if let Some(msg) = module::missing_builtin(name) {
            anyhow::bail!("{msg}");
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

    /// rua.lua 中 project.threads 的最终值; 未调用为 0 (逻辑核数)
    pub(crate) fn threads(lua: &Lua) -> usize {
        Self::state(lua)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .threads
    }

    /// 按定义顺序打印 name + desc
    pub(crate) fn list_tasks(lua: &Lua) {
        let state = Self::state(lua);
        let state = state.lock().unwrap_or_else(|e| e.into_inner());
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
            let state = state.lock().unwrap_or_else(|e| e.into_inner());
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
                    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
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
                if let Some(msg) = module::missing_builtin(&name) {
                    return Err(LuaError::RuntimeError(msg));
                }
                if !module::is_builtin(&name) {
                    return Err(LuaError::RuntimeError(format!(
                        "unknown module `{name}`; available: {}",
                        Self::dependables()
                    )));
                }
                let state = Self::state(lua);
                let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
                if !state.deps.contains(&name) {
                    state.deps.push(name);
                }
                Ok(())
            })?,
        )?;
        api.set(
            "threads",
            lua.create_function(|lua, n: usize| {
                let state = Self::state(lua);
                state.lock().unwrap_or_else(|e| e.into_inner()).threads = n;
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
    return rt.execute("main.lua")
end, "运行 main.lua")
"#;

const MAIN: &str = r#"local log = require("log")
local app = require("src.app")

log.info(app.hello())
"#;

const MANIFEST_FULL: &str = r#"-- 项目清单: project.dep 声明依赖的内置模块 (必须写在对应 require 之前, `rua add <module>` 可追加)
local project = require("project")
project.dep("log")
project.dep("rt")
project.dep("ext")
project.dep("config")
project.dep("file")
local rt = require("rt")
-- 声明 ext 后 require("<name>") 按需自动加载 ext/<name>.lua (文件 return 一个 table), ext.reload("<name>") 热重载
require("ext")

-- 不带任务名时执行 default; args 为任务名之后的参数 (1 基数组)
project.task("default", function(args)
    return rt.execute("main.lua")
end, "运行 main.lua")

project.task("test", function()
    return rt.execute("tests/run.lua")
end, "运行 tests/test_*.lua")
"#;

const MAIN_FULL: &str = r#"local log = require("log")
local config = require("config")
local app = require("src.app")

-- 格式按扩展名识别: .toml / .yaml .yml / .ini / .json; 也可 config.load(path, "toml") 显式指定
config.load("etc/config.toml")

log.info(app.welcome(config.get("name")))
log.info(string.format("server %s:%d, redis db %d",
    config.get("server.host"), config.get("server.port"), config.get("redis.db")))
"#;

const CONFIG_TOML: &str = r#"# 项目配置: config.load("etc/config.toml") 加载, config.get("a.b") 点分路径取值; 也支持 .yaml / .ini / .json
name = "<name>"

[server]
host = "127.0.0.1"
port = 8080

[redis]
url = "redis://127.0.0.1:6379"
db = 0
"#;

const APP: &str = r#"-- 业务模块: 以 src. 为前缀引用, 如 require("src.app"); 同级模块写 require("src.<同级名>")
local app = {}

function app.hello()
    return "hello from rua"
end

return app
"#;

const APP_FULL: &str = r#"-- 业务模块: 以 src. 为前缀引用, 如 require("src.app"); 同级模块写 require("src.<同级名>")
local hello = require("hello") -- 扩展模块: require 时自动从 ext/hello.lua 加载

local app = {}

function app.welcome(name)
    return hello.greet(name)
end

return app
"#;

const HELLO_EXT: &str = r#"-- 扩展模块 (可跨项目复用): 文件 return 一个 table; 项目声明 ext 依赖后 require("<文件名>") 自动加载
local hello = {}

function hello.greet(name)
    return "hello from " .. name
end

return hello
"#;

const TEST_RUN: &str = r#"-- 测试入口 (rua run test): 依次执行 tests/test_*.lua, 汇总后任一失败则报错退出
local file = require("file")

local passed, failed = 0, 0
for _, name in ipairs(file.read_dir("tests")) do
    if name:match("^test_.*%.lua$") then
        local ok, err = pcall(dofile, "tests/" .. name)
        if ok then
            passed = passed + 1
        else
            failed = failed + 1
            print("FAIL  " .. name .. ": " .. tostring(err))
        end
    end
end
print(string.format("%d passed, %d failed", passed, failed))
assert(failed == 0, failed .. " test file(s) failed")
"#;

const TEST_APP: &str = r#"local app = require("src.app")

assert(app.welcome("rua") == "hello from rua", "welcome")
print("ok  test_app")
"#;

const SCRIPT: &str = r#"-- 一次性脚本: rua lua scripts/hello.lua (不走清单, 内置模块全量可用)
local log = require("log")

log.info("hello from scripts")
"#;

const README: &str = r#"# <name>

rua 项目（完整目录）。

## 目录

- `rua.lua` 项目清单：`project.dep` 声明依赖，`project.task` 定义任务
- `main.lua` `default` 任务入口
- `etc/config.toml` 配置：`config.load("etc/config.toml")` 加载（`.toml` / `.yaml` / `.ini` / `.json` 按扩展名识别），`config.get("a.b")` 取值
- `src/` 业务模块，`require("src.<模块名>")`
- `ext/` 扩展模块（文件 return table）：声明 `ext` 后 `require("<name>")` 自动加载 `ext/<name>.lua`，`ext.reload("<name>")` 热重载
- `tests/` 测试，`rua run test` 执行全部 `test_*.lua`
- `scripts/` 一次性脚本，`rua lua scripts/<脚本>.lua`

## 常用命令

```bash
rua run            # default 任务；rua run <task> 指定任务
rua run test       # 运行测试
rua ls             # 列出任务
rua add <module>   # 追加内置模块依赖
```
"#;

const GITIGNORE: &str = r#"logs/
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

    #[test]
    fn threads_default_override_and_reject_negative() {
        let lua = testing::lua_with::<ProjectModule>();
        assert_eq!(ProjectModule::threads(lua), 0);
        lua.load("local p = require('project'); p.threads(1); p.threads(4)")
            .exec()
            .unwrap();
        assert_eq!(ProjectModule::threads(lua), 4);
        assert!(lua.load("require('project').threads(-1)").exec().is_err());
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

    #[test]
    fn scaffold_simple_and_full_layouts() {
        let base = std::env::temp_dir().join(format!("rua-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        let simple = base.join("simple");
        let full = base.join("full");
        ProjectModule::scaffold(simple.to_str().unwrap(), Layout::Simple).unwrap();
        ProjectModule::scaffold(full.to_str().unwrap(), Layout::Full).unwrap();
        for rel in ["rua.lua", "main.lua", "src/app.lua"] {
            assert!(simple.join(rel).is_file(), "{rel}");
            assert!(full.join(rel).is_file(), "{rel}");
        }
        for rel in [
            "etc/config.toml",
            "ext/hello.lua",
            "tests/run.lua",
            "tests/test_app.lua",
            "scripts/hello.lua",
            "README.md",
            ".gitignore",
        ] {
            assert!(full.join(rel).is_file(), "{rel}");
        }
        assert!(
            std::fs::read_to_string(full.join("etc/config.toml"))
                .unwrap()
                .contains("name = \"full\"")
        );
        assert!(ProjectModule::scaffold(simple.to_str().unwrap(), Layout::Simple).is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn init_requires_empty_dir_and_scaffolds() {
        let base = std::env::temp_dir().join(format!("rua-{}", uuid::Uuid::new_v4()));
        let occupied = base.join("occupied");
        let empty = base.join("empty");
        std::fs::create_dir_all(occupied.join("sub")).unwrap();
        std::fs::write(occupied.join("note.txt"), "x").unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        // 非空 (含子目录) 拒绝, 错误列出条目, 且不写任何文件
        let err = ProjectModule::init(&occupied, Layout::Simple)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("is not empty (2 entries:")
                && err.contains("sub")
                && err.contains("note.txt"),
            "{err}"
        );
        assert!(!occupied.join("rua.lua").exists());
        ProjectModule::init(&empty, Layout::Full).unwrap();
        for rel in [
            "rua.lua",
            "main.lua",
            "src/app.lua",
            "etc/config.toml",
            ".gitignore",
        ] {
            assert!(empty.join(rel).is_file(), "{rel}");
        }
        assert!(
            std::fs::read_to_string(empty.join("README.md"))
                .unwrap()
                .contains("# empty")
        );
        std::fs::remove_dir_all(&base).unwrap();
    }
}
