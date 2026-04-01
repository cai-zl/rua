use std::{env, path::Path};

use crate::core::context::Context;

pub mod core;
pub mod module;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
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
    Ok(())
}
