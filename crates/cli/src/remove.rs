use std::{path::PathBuf, process::ExitCode};

use anyhow::{Result, bail};
use clap::Args;
use scil_core::{
    install, library,
    scope::{Location, Scope},
    source::Kind,
};
use serde::Serialize;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct RemoveArgs {
    /// Skills to remove, or owner/repo for every skill from there. Without any, pick from a list
    #[arg(value_name = "SKILL")]
    skills: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Remove skills even if you have edited them
    #[arg(short, long)]
    force: bool,
    /// Show what would change without changing it
    #[arg(long)]
    dry_run: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    scope: Scope,
    lock_file: PathBuf,
    dry_run: bool,
    skills: Vec<Outcome>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Outcome {
    name: String,
    source: String,
    removed: bool,
    /// The files were already gone, so only the lock file entry was removed.
    was_missing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub fn run(app: &App, args: &RemoveArgs) -> Result<ExitCode> {
    if args.skills.is_empty() && !app.interactive() {
        bail!("name the skills to remove, or owner/repo for all skills from there");
    }
    let (location, mut entries) =
        args.scope.installed(app, &args.skills, Some("Remove from this project or globally?"))?;
    if args.skills.is_empty() {
        let index = library::index(&location, &entries);
        let picked = scil_tui::pick(&index, "Remove which skills?", "nothing was removed")?;
        entries.retain(|entry| picked.iter().any(|skill| skill.name == entry.name));
    }

    let mut plugins: Vec<_> = entries.iter().filter(|e| e.source.kind == Kind::Plugin.as_str()).collect();
    plugins.dedup_by_key(|entry| &entry.source.id);
    let plugins: Vec<_> = plugins.into_iter().map(|entry| entry.source.id.clone()).collect();

    let progress = output::bar(app, "Removing", Some(entries.len() as u64));
    let outcomes: Vec<_> = entries
        .into_iter()
        .map(|entry| {
            let result = install::remove(&location, &entry.name, &app.paths.state, args.force, args.dry_run);
            progress.inc(1);
            Outcome {
                removed: result.is_ok(),
                was_missing: result.as_ref().is_ok_and(|removed| removed.was_missing),
                error: result.err().map(|error| error.to_string()),
                name: entry.name,
                source: entry.source.id,
            }
        })
        .collect();
    progress.finish_and_clear();

    let code = output::exit_code(outcomes.iter().map(|o| o.error.is_none()));
    let report =
        Report { scope: location.scope, lock_file: location.lock_path(), dry_run: args.dry_run, skills: outcomes };
    if app.json {
        output::json(&report);
    } else {
        print(&report, &location);
    }
    for id in plugins {
        // It has more than skills in it, and may have been there first.
        eprintln!("note: Claude Code still has the plugin; `claude plugin uninstall {id}` removes it");
    }
    Ok(code)
}

fn print(report: &Report, location: &Location) {
    let mut out = String::new();
    let (present, missing) = if report.dry_run {
        ("would remove", "would clear from the lock file, as the files are already gone:")
    } else {
        ("removed", "cleared from the lock file, as the files were already gone:")
    };
    let names = |was_missing| {
        let done = report.skills.iter().filter(move |skill| skill.removed && skill.was_missing == was_missing);
        done.map(|skill| skill.name.as_str()).collect::<Vec<_>>()
    };
    out += &output::list(present, &names(false), &format!(" from {}", location.skills_dir().display()));
    out += &output::list(missing, &names(true), "");
    output::text(&output::clean(&out));
    output::errors(report.skills.iter().filter_map(|skill| skill.error.as_deref()));
    if report.skills.iter().any(|skill| skill.error.is_some()) {
        eprintln!("note: --force removes skills even if they were changed");
    }
}
