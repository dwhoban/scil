use std::{io::IsTerminal, process::ExitCode};

use anyhow::Result;
use clap::Args;
use scil_core::versions;
use serde_json::json;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct DiffArgs {
    /// The skill to compare
    #[arg(value_name = "SKILL")]
    skill: String,
    /// Compare with the version before the last update, which `scil rollback` would bring back
    #[arg(long)]
    previous: bool,
    #[command(flatten)]
    scope: ScopeArgs,
}

pub async fn run(app: &App, args: &DiffArgs) -> Result<ExitCode> {
    let (location, entry) = args.scope.one(app, &args.skill)?;
    let (changes, version) = versions::compare(&app.engine, &location, &entry, args.previous).await?;
    if app.json {
        output::json(&json!({ "name": entry.name, "to": version, "diff": changes }));
    } else if changes.is_empty() {
        eprintln!("{} is the same in {}", entry.name, output::clean(&version));
    } else {
        output::text(&paint(&clean(&changes)));
    }
    Ok(ExitCode::SUCCESS)
}

/// Like [`output::clean`], but tabs are common in code.
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect()
}

fn paint(diff: &str) -> String {
    if !std::io::stdout().is_terminal() || std::env::var_os("NO_COLOR").is_some() {
        return diff.to_owned();
    }
    let line = |line: &str| {
        let color = match line.as_bytes() {
            [b'd', b'i', b'f', b'f', b' ', ..] | [b'+', b'+', b'+', ..] | [b'-', b'-', b'-', ..] => "1",
            [b'+', ..] => "32",
            [b'-', ..] => "31",
            [b'@', ..] => "36",
            _ => return format!("{line}\n"),
        };
        format!("\x1b[{color}m{line}\x1b[0m\n")
    };
    diff.lines().map(line).collect()
}
