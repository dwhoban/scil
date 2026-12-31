use std::process::ExitCode;

use anyhow::Result;
use clap::{Args, Subcommand};
use serde_json::json;

use crate::{App, output};

#[derive(Args)]
pub struct CacheArgs {
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Delete everything scil has downloaded. Installed skills are not affected
    Clean,
}

pub fn run(app: &App, args: &CacheArgs) -> Result<ExitCode> {
    let cache = app.engine.cache();
    let (files, bytes) = cache.size();
    let cleaned = args.action.is_some();
    if cleaned {
        cache.clear()?;
    }
    if app.json {
        output::json(&json!({ "path": cache.root(), "files": files, "bytes": bytes, "cleaned": cleaned }));
    } else {
        let verb = if cleaned { "deleted " } else { "" };
        let size = bytes as f64 / 1024.0 / 1024.0;
        output::text(&format!("{verb}{files} files, {size:.1} MB, in {}\n", cache.root().display()));
    }
    Ok(ExitCode::SUCCESS)
}
