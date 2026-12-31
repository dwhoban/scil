use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use scil_core::versions;

use crate::{
    App,
    output::{self, Change},
    scope::ScopeArgs,
};

const QUESTION: &str = "Change this project's skills or the global ones?";

#[derive(Args)]
pub struct PinArgs {
    /// Skills to keep as they are
    #[arg(value_name = "SKILL", required = true)]
    skills: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
}

#[derive(Args)]
pub struct UnpinArgs {
    /// Skills to let go
    #[arg(value_name = "SKILL", required = true)]
    skills: Vec<String>,
    /// Follow this branch or tag, instead of the newest version
    #[arg(long, value_name = "REF")]
    r#ref: Option<String>,
    #[command(flatten)]
    scope: ScopeArgs,
}

pub fn pin(app: &App, args: &PinArgs) -> Result<ExitCode> {
    let (location, entries) = args.scope.installed(app, &args.skills, Some(QUESTION))?;
    let changes = entries.iter().map(|entry| {
        let result = versions::pin(&location, entry, &app.paths.state);
        Change::new(&entry.name, result.map(|version| format!("pinned to {version}")))
    });
    Ok(output::changes(app, false, &changes.collect::<Vec<_>>()))
}

pub async fn unpin(app: &App, args: &UnpinArgs) -> Result<ExitCode> {
    let (location, entries) = args.scope.installed(app, &args.skills, Some(QUESTION))?;
    let mut changes = Vec::new();
    for entry in &entries {
        let reference = args.r#ref.as_deref();
        let result = versions::unpin(&app.engine, &location, entry, reference, &app.paths.state).await;
        let now = || format!("follows {}", reference.unwrap_or("new versions"));
        changes.push(Change::new(&entry.name, result.map(|()| now())));
    }
    Ok(output::changes(app, false, &changes))
}
