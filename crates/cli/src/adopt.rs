use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use scil_core::{adopt, install::Options, lock::LockFile, source::SourceSpec};

use crate::{
    App,
    output::{self, Change},
    scope::ScopeArgs,
};

#[derive(Args)]
pub struct AdoptArgs {
    /// Skills to adopt, as `scil list` names them. Without any, all that scil did not install
    #[arg(value_name = "SKILL")]
    skills: Vec<String>,
    /// Where they came from. Not needed for links, or if `npx skills` installed them
    #[arg(long, value_name = "SOURCE")]
    from: Option<SourceSpec>,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Replace files that differ from the source
    #[arg(short, long, requires = "skills")]
    force: bool,
    /// Show what would change without changing it
    #[arg(long)]
    dry_run: bool,
}

pub async fn run(app: &App, args: &AdoptArgs) -> Result<ExitCode> {
    let options = Options { dry_run: args.dry_run, force: args.force, ..Options::new(&app.paths.state) };
    let mut changes = Vec::new();
    for location in args.scope.places(app)? {
        let lock = LockFile::read(&location.lock_path())?;
        let mut names = adopt::unmanaged(&location, &lock);
        if !args.skills.is_empty() {
            names.retain(|name| args.skills.contains(name));
        }
        let outcomes = adopt::adopt(&app.engine, &location, &names, args.from.as_ref(), &options).await;
        let describe = |source: String| format!("adopted from {source}");
        changes.extend(outcomes.into_iter().map(|o| Change::new(&o.name, o.result.map(describe))));
        if args.skills.is_empty() {
            let links = adopt::adopt_links(&location, &options)?;
            changes.extend(links.into_iter().map(|(name, agents)| {
                Change::new::<String>(&name, Ok(format!("adopted its links for {}", agents.join(", "))))
            }));
        }
    }
    for name in &args.skills {
        if changes.iter().any(|change| change.name == *name) {
            continue;
        }
        changes.push(Change::new(name, Err("there is no such skill that scil did not install")));
    }
    if changes.is_empty() && !app.json {
        eprintln!("there is nothing to adopt");
    }
    Ok(output::changes(app, args.dry_run, &changes))
}
