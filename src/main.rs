use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use clap::{CommandFactory, Parser, Subcommand};

use crate::core::context::Context;
use crate::module::project::{Layout, ProjectModule};

pub mod core;
pub mod module;

#[cfg(test)]
mod contract_tests;

/// Lua 5.4 script runner with built-in modules
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a lua script with all built-in modules
    Lua {
        script: PathBuf,
        /// Passed through verbatim, hyphens included
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Create <name>/ with rua.lua, main.lua and src/app.lua
    New {
        name: String,
        /// Add etc/config.toml, ext/, tests/ (task `test`), scripts/, README.md and .gitignore
        #[arg(long)]
        full: bool,
    },
    /// Scaffold rua.lua, main.lua and src/app.lua in the current directory (must be empty)
    Init {
        /// Add etc/config.toml, ext/, tests/ (task `test`), scripts/, README.md and .gitignore
        #[arg(long)]
        full: bool,
    },
    /// Add project.dep(<module>) to rua.lua; no name: list modules
    Add { name: Option<String> },
    /// Run a task defined in rua.lua (no name: task `default`)
    Run {
        task: Option<String>,
        /// Passed through verbatim, hyphens included
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// List tasks defined in rua.lua
    Ls,
}

/// threads: 0 = 逻辑核数 (tokio 默认, 不能调 worker_threads(0), 会 panic), 1 = 单线程调度器, >=2 = 多线程 + threads 个 worker
fn build_runtime(threads: usize) -> anyhow::Result<tokio::runtime::Runtime> {
    let mut builder = if threads == 1 {
        tokio::runtime::Builder::new_current_thread()
    } else {
        tokio::runtime::Builder::new_multi_thread()
    };
    if threads >= 2 {
        builder.worker_threads(threads);
    }
    Ok(builder.enable_all().build()?)
}

/// 裸脚本头部指令: 第一条代码行 (非空且不以 -- 开头) 之前的注释行里, `--@rua threads=<n>` 决定调度器线程数, 后出现者覆盖。
/// 按字节处理 (Lua 源码不要求 UTF-8); 文件打不开时返回 None, 由后续正常加载报错
fn script_threads(script: &Path) -> anyhow::Result<Option<usize>> {
    let Ok(file) = File::open(script) else {
        return Ok(None);
    };
    let mut threads = None;
    for line in BufReader::new(file).split(b'\n') {
        let line = line?;
        let body = line.trim_ascii();
        if body.is_empty() {
            continue;
        }
        let Some(comment) = body.strip_prefix(b"--") else {
            break;
        };
        let Some(rest) = comment.trim_ascii_start().strip_prefix(b"@rua") else {
            continue;
        };
        if !rest.first().is_some_and(u8::is_ascii_whitespace) {
            continue;
        }
        let directive = rest.trim_ascii();
        let Some(value) = directive.strip_prefix(b"threads=") else {
            anyhow::bail!(
                "unknown @rua directive `{}` in {}",
                String::from_utf8_lossy(directive),
                script.display()
            );
        };
        let value = String::from_utf8_lossy(value);
        threads = Some(value.trim().parse().map_err(|_| {
            anyhow::anyhow!(
                "invalid @rua threads value `{value}` in {}",
                script.display()
            )
        })?);
    }
    Ok(threads)
}

/// Run/Ls 两臂共用的项目上下文; 必须按命令在 match 内调用 (`rua lua` 无项目上下文, 先取会误报)
fn project_ctx(project: &Option<(Context, usize)>) -> anyhow::Result<&Context> {
    let (ctx, _) = project
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("project context not loaded"))?;
    Ok(ctx)
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    // 调度器线程数必须在运行时建立前确定: 项目模式先同步执行清单 (project.threads), 裸脚本读头部指令 (--@rua threads=)
    let project = match &cli.command {
        Some(Commands::Run { .. } | Commands::Ls) => {
            let manifest = ProjectModule::enter_project()?;
            let ctx = Context::new();
            ctx.load_project(&manifest)?;
            let threads = ProjectModule::threads(ctx.lua);
            Some((ctx, threads))
        }
        _ => None,
    };
    let (threads, threads_src) = match (&cli.command, &project) {
        (_, Some((_, n))) => (*n, "project.threads"),
        (Some(Commands::Lua { script, .. }), None) => {
            (script_threads(script)?.unwrap_or(0), "--@rua threads")
        }
        _ => (0, "default"),
    };
    // 启动横幅: 版本 + 实际生效的调度器线程数 (仅实际执行脚本/任务的子命令)
    if matches!(
        cli.command,
        Some(Commands::Lua { .. } | Commands::Run { .. })
    ) {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let workers = if threads == 0 { cores } else { threads };
        println!(
            "rua {} | scheduler: {} worker thread{} ({})",
            env!("CARGO_PKG_VERSION"),
            workers,
            if workers == 1 { "" } else { "s" },
            if threads == 0 {
                "logical cores"
            } else {
                threads_src
            },
        );
    }
    build_runtime(threads)?.block_on(async {
        match cli.command {
            None => Cli::command().print_help()?,
            Some(Commands::Lua { script, args }) => {
                Context::new().run_script(&script, &args).await?
            }
            Some(Commands::New { name, full }) => {
                ProjectModule::scaffold(&name, if full { Layout::Full } else { Layout::Simple })?
            }
            Some(Commands::Init { full }) => {
                let dir = std::env::current_dir()?;
                ProjectModule::init(&dir, if full { Layout::Full } else { Layout::Simple })?
            }
            Some(Commands::Add { name }) => match name {
                None => println!("{}", ProjectModule::dependables()),
                Some(name) => ProjectModule::add_dep(&name)?,
            },
            Some(Commands::Run { task, args }) => {
                project_ctx(&project)?
                    .run_task(task.as_deref(), &args)
                    .await?
            }
            Some(Commands::Ls) => project_ctx(&project)?.list_tasks().await?,
        }
        Ok(())
    })
}

#[cfg(test)]
mod cli_test {
    use super::*;

    #[test]
    fn header_threads_test() {
        let dir = std::env::temp_dir().join(format!("rua-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("s.lua");
        // (源码, 期望): Ok(线程数) 或 Err(错误文本应包含的片段)
        let cases: &[(&str, Result<Option<usize>, &str>)] = &[
            (
                "--@rua threads=4\nlocal rt = require(\"rt\")\n",
                Ok(Some(4)),
            ),
            // 头部可混空行/普通注释/CRLF; 头部之后的指令不算; 后出现者覆盖
            (
                "  --  @rua threads=1\r\n\t-- plain\r\n\r\n--@rua threads=0\nlocal x = 1\n--@rua threads=9\n",
                Ok(Some(0)),
            ),
            ("local x = 1\n--@rua threads=4\n", Ok(None)),
            ("", Ok(None)),
            ("--@rua workers=4\n", Err("unknown @rua directive")),
            ("--@rua threads=x\n", Err("invalid @rua threads value")),
        ];
        for (src, want) in cases {
            std::fs::write(&script, src).unwrap();
            let got = script_threads(&script);
            match want {
                Ok(n) => assert_eq!(got.unwrap(), *n, "{src:?}"),
                Err(part) => assert!(got.unwrap_err().to_string().contains(part), "{src:?}"),
            }
        }
        assert_eq!(script_threads(&dir.join("missing.lua")).unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lua_args_pass_through() {
        let cli = Cli::try_parse_from(["rua", "lua", "s.lua", "-x", "--y=1", "z"]).unwrap();
        let Some(Commands::Lua { script, args }) = cli.command else {
            panic!("expected lua");
        };
        assert_eq!(script, PathBuf::from("s.lua"));
        assert_eq!(args, ["-x", "--y=1", "z"]);
    }

    #[test]
    fn run_splits_task_and_args() {
        let parse = |argv: &[&str]| match Cli::try_parse_from(argv.iter().copied()).unwrap().command
        {
            Some(Commands::Run { task, args }) => (task, args),
            _ => panic!("expected run"),
        };
        assert_eq!(parse(&["rua", "run"]), (None, Vec::<String>::new()));
        assert_eq!(
            parse(&["rua", "run", "build", "a", "--flag"]),
            (
                Some("build".into()),
                vec!["a".to_owned(), "--flag".to_owned()]
            )
        );
    }
}
