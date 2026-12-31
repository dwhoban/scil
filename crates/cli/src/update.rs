use std::{path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::Args;
use scil_core::{
    Download,
    scope::{Location, Scope},
    update::{self, Outcome, Progress, Status},
};
use serde::Serialize;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct UpdateArgs {
    /// Skills to update, or owner/repo for every skill from there. Without any, update all
    #[arg(value_name = "SKILL")]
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    scope: Scope,
    lock_file: PathBuf,
    dry_run: bool,
    skills: Vec<Outcome>,
    warnings: Vec<String>,
}

pub async fn run(app: &App, args: &UpdateArgs) -> Result<ExitCode> {
    let question = "Update this project's skills or the global ones?";
    let (location, entries) = args.scope.installed(app, &args.skills, Some(question))?;

    let bar = output::bar(app, "Checking repositories", None);
    let show = |done: usize, total: usize| {
        bar.set_length(total as u64);
        bar.set_position(done as u64);
    };
    let needed = std::cell::Cell::new(0);
    let on = |progress| match progress {
        Progress::Checking { done, total } => show(done, total),
        Progress::Downloading(Download::Needed(files)) => {
            if needed.get() == 0 {
                bar.set_message("Downloading");
                bar.set_position(0);
            }
            needed.set(needed.get() + files);
            bar.set_length(needed.get() as u64);
        }
        Progress::Downloading(Download::Done) => bar.inc(1),
        Progress::Applying { done, total } => {
            bar.set_message("Updating");
            show(done, total);
        }
    };
    let result = update::update(&app.engine, &location, entries, &app.paths.state, args.dry_run, args.force, &on).await;
    bar.finish_and_clear();

    let code = output::exit_code(result.skills.iter().map(|o| o.error.is_none()));
    let report = Report {
        scope: location.scope,
        lock_file: location.lock_path(),
        dry_run: args.dry_run,
        skills: result.skills,
        warnings: result.warnings,
    };
    if app.json {
        output::json(&report);
    } else {
        print(&report, &location);
    }
    Ok(code)
}

fn print(report: &Report, location: &Location) {
    let with = |status| report.skills.iter().filter(move |skill| skill.status == status);
    let updated: Vec<_> = with(Status::Updated).map(Outcome::summary).collect();
    let updated: Vec<_> = updated.iter().map(String::as_str).collect();
    let verb = if report.dry_run { "would update" } else { "updated" };
    let mut out = output::list(verb, &updated, &format!(" in {}", location.skills_dir().display()));
    match with(Status::UpToDate).count() {
        0 => {}
        1 => out += "1 skill is already up to date\n",
        count => out += &format!("{count} skills are already up to date\n"),
    }
    output::text(&output::clean(&out));
    output::errors(report.skills.iter().filter_map(|skill| skill.error.as_deref()));
    if report.skills.iter().any(|skill| skill.error.as_ref().is_some_and(|e| e.contains("local changes"))) {
        eprintln!("note: `scil diff` shows what would change; --force discards local changes");
    }
    output::warn(&report.warnings);
    let missing: Vec<_> = with(Status::Missing).map(|skill| skill.name.as_str()).collect();
    if !missing.is_empty() {
        eprint!("{}", output::clean(&output::list("skipped", &missing, ", as the files are gone")));
        eprintln!("note: `scil install` brings them back; `scil remove` clears them from the lock file");
    }
}
