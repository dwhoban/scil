use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use scil_core::{
    Result as CoreResult,
    install::{
        self,
        agents::{self, Agent},
    },
};

use crate::{
    App,
    output::{self, Change},
    scope::ScopeArgs,
};

#[derive(Args)]
pub struct LinkArgs {
    /// Skills to change, or a source or tag:NAME for several. Without any, all of them
    #[arg(value_name = "SKILL")]
    skills: Vec<String>,
    /// The agent, such as claude-code (repeatable)
    #[arg(short, long = "agent", value_delimiter = ',', required = true)]
    agents: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Show what would change without changing it
    #[arg(long)]
    dry_run: bool,
}

pub fn run(app: &App, args: &LinkArgs, add: bool) -> Result<ExitCode> {
    let agents = args.agents.iter().map(|id| agents::find(id)).collect::<CoreResult<Vec<&Agent>>>()?;
    if let Some(folder) = args.skills.iter().find(|skill| add && (skill.starts_with('.') || skill.starts_with('/'))) {
        bail!("`scil link` is for installed skills. To install from a folder, use `scil add {folder}`");
    }
    let question = "Change this project's skills or the global ones?";
    let (location, entries) = args.scope.installed(app, &args.skills, Some(question))?;
    let changes = entries.iter().map(|entry| {
        let change = if add { install::link } else { install::unlink };
        let result = change(&location, &entry.name, &agents, &app.paths.state, args.dry_run);
        let describe = |links: Vec<std::path::PathBuf>| match (links.as_slice(), add) {
            ([], true) => "already visible".to_owned(),
            ([], false) => "had no link".to_owned(),
            (links, _) => {
                let paths: Vec<_> = links.iter().map(|link| link.display().to_string()).collect();
                format!("{} {}", if add { "linked at" } else { "unlinked from" }, paths.join(", "))
            }
        };
        Change::new(&entry.name, result.map(describe))
    });
    Ok(output::changes(app, args.dry_run, &changes.collect::<Vec<_>>()))
}
