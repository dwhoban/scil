use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use scil_core::{install::Options, versions};

use crate::{
    App,
    output::{self, Change},
    scope::ScopeArgs,
};

#[derive(Args)]
pub struct RollbackArgs {
    /// Skills to change back
    #[arg(value_name = "SKILL", required = true)]
    skills: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Discard local changes
    #[arg(short, long)]
    force: bool,
    /// Show what would change without changing it
    #[arg(long)]
    dry_run: bool,
}

pub async fn run(app: &App, args: &RollbackArgs) -> Result<ExitCode> {
    let question = "Change this project's skills or the global ones?";
    let (location, entries) = args.scope.installed(app, &args.skills, Some(question))?;
    let options = Options { dry_run: args.dry_run, force: args.force, ..Options::new(&app.paths.state) };
    let mut changes = Vec::new();
    for entry in &entries {
        changes.push(Change::new(&entry.name, versions::roll_back(&app.engine, &location, entry, &options).await));
    }
    Ok(output::changes(app, args.dry_run, &changes))
}
