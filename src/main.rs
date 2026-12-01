use std::{env, path::Path};

use crate::core::context::Context;
use crate::module::project::ProjectModule;

pub mod core;
pub mod module;

#[cfg(test)]
mod contract_tests;

const USAGE: &str = "usage:
  rua lua <script.lua> [args...]   run a lua script with all built-in modules
  rua new <name>                create <name>/ with rua.lua and src/main.lua
  rua add [<module>]            add project.dep(<module>) to rua.lua; no name: list modules
  rua run [<task>] [args...]    run a task defined in rua.lua (no name: task `default`)
  rua ls                        list tasks defined in rua.lua";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let names: Vec<&str> = args.iter().map(String::as_str).collect();
    match names.as_slice() {
        [] | ["-h" | "--help" | "help"] => println!("{}", USAGE),
        ["-V" | "--version"] => println!("rua {}", env!("CARGO_PKG_VERSION")),
        ["lua", script, ..] => {
            Context::new()
                .run_script(Path::new(script), &args[2..])
                .await?
        }
        ["lua", ..] => anyhow::bail!("usage: rua lua <script> [args...]"),
        ["new", name] => ProjectModule::scaffold(name)?,
        ["new", ..] => anyhow::bail!("usage: rua new <name>"),
        ["add"] => println!("{}", ProjectModule::dependables()),
        ["add", name] => ProjectModule::add_dep(name)?,
        ["add", ..] => anyhow::bail!("usage: rua add <module>"),
        ["ls"] => {
            let manifest = ProjectModule::enter_project()?;
            Context::new().list_tasks(&manifest).await?;
        }
        ["run", rest @ ..] => {
            let manifest = ProjectModule::enter_project()?;
            let name = rest.first().copied();
            Context::new().run_task(&manifest, name, &args[1..]).await?;
        }
        [cmd, ..] => anyhow::bail!("unknown command `{cmd}`; run `rua help`"),
    }
    Ok(())
}
