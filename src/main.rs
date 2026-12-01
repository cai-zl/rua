use std::path::PathBuf;

use clap::{CommandFactory, Parser, Subcommand};

use crate::core::context::Context;
use crate::module::project::ProjectModule;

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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        None => Cli::command().print_help()?,
        Some(Commands::Lua { script, args }) => {
            Context::new().run_script(&script, &args).await?;
        }
        Some(Commands::New { name, full }) => ProjectModule::scaffold(&name, full)?,
        Some(Commands::Init { full }) => {
            let dir = std::env::current_dir()?;
            ProjectModule::init(&dir, full)?;
        }
        Some(Commands::Add { name }) => match name {
            None => println!("{}", ProjectModule::dependables()),
            Some(name) => ProjectModule::add_dep(&name)?,
        },
        Some(Commands::Run { task, args }) => {
            let manifest = ProjectModule::enter_project()?;
            Context::new()
                .run_task(&manifest, task.as_deref(), &args)
                .await?;
        }
        Some(Commands::Ls) => {
            let manifest = ProjectModule::enter_project()?;
            Context::new().list_tasks(&manifest).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod cli_test {
    use super::*;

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
