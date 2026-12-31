use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use scil_core::install;

use crate::{
    App,
    output::{self, Change},
    scope::ScopeArgs,
};

#[derive(Args)]
pub struct TagArgs {
    /// Skills to label
    #[arg(value_name = "SKILL", required = true)]
    skills: Vec<String>,
    /// A tag to add (repeatable)
    #[arg(short, long, value_name = "NAME", value_delimiter = ',', required_unless_present = "remove")]
    add: Vec<String>,
    /// A tag to take off (repeatable)
    #[arg(short, long, value_name = "NAME", value_delimiter = ',')]
    remove: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
}

/// Tags are typed on command lines, so keep them simple.
pub fn check(tags: &[String]) -> Result<()> {
    let simple = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    match tags.iter().find(|tag| tag.is_empty() || !tag.chars().all(simple)) {
        Some(tag) => bail!("`{tag}` is not a usable tag; use letters, digits and dashes"),
        None => Ok(()),
    }
}

pub fn run(app: &App, args: &TagArgs) -> Result<ExitCode> {
    check(&args.add)?;
    let question = "Change this project's skills or the global ones?";
    let (location, entries) = args.scope.installed(app, &args.skills, Some(question))?;
    let changes = entries.iter().map(|entry| {
        let mut tags = entry.tags.clone();
        tags.extend(args.add.iter().cloned());
        tags.retain(|tag| !args.remove.contains(tag));
        tags.sort();
        tags.dedup();
        let now = if tags.is_empty() { "no tags".to_owned() } else { tags.join(", ") };
        let result = install::edit(&location, &entry.name, &app.paths.state, |entry| entry.tags = tags);
        Change::new(&entry.name, result.map(|()| now))
    });
    Ok(output::changes(app, false, &changes.collect::<Vec<_>>()))
}
