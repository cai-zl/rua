use std::{env, path::Path};

use crate::context::Context;

mod context;
pub mod module;
pub mod util;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    env_logger::init();
    let ctx = Context::new();
    let args = env::args();
    let mut script = None;
    let args = args.map(|a| return a).collect::<Vec<String>>();
    if args.len() == 2 {
        if let Some(s) = args.get(1) {
            script = Some(Path::new(s));
        }
    }
    ctx.start(script).await?;
    tokio::signal::ctrl_c().await?;
    Ok(())
}
