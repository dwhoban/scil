use std::{collections::BTreeMap, path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::Args;
use futures::future::join_all;
use scil_core::{
    Download, Snapshot,
    index::Skill,
    install::{self, Action},
    lock::{LockEntry, Policy},
    scope::{Location, Scope},
    source::SourceSpec,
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Outcome {
    name: String,
    source: String,
    status: Status,
    from: Version,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<Version>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Status {
    Updated,
    UpToDate,
    /// In the lock file, but someone deleted the files.
    Missing,
    Failed,
}

#[derive(Clone, PartialEq, Eq, Serialize)]
struct Version {
    #[serde(rename = "ref")]
    reference: String,
    commit: String,
}

impl Outcome {
    fn new(entry: &LockEntry, status: Status) -> Self {
        let from = Version { reference: entry.reference.clone(), commit: entry.commit.clone() };
        Self { name: entry.name.clone(), source: entry.source.id.clone(), status, from, to: None, error: None }
    }

    fn failed(entry: &LockEntry, error: impl ToString) -> Self {
        Self { error: Some(error.to_string()), ..Self::new(entry, Status::Failed) }
    }
}

pub async fn run(app: &App, args: &UpdateArgs) -> Result<ExitCode> {
    let (location, entries) =
        args.scope.installed(app, &args.skills, "Update this project's skills or the global ones?")?;

    // Deleting a skill by hand is a choice, so updating does not bring it back.
    let (present, missing): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|entry| location.skills_dir().join(&entry.name).symlink_metadata().is_ok());
    let mut outcomes: Vec<_> = missing.iter().map(|entry| Outcome::new(entry, Status::Missing)).collect();
    let mut warnings = Vec::new();

    let mut sources: BTreeMap<(String, Option<String>), Vec<LockEntry>> = BTreeMap::new();
    for entry in present {
        let pinned = (entry.policy == Policy::Pin).then(|| entry.reference.clone());
        sources.entry((entry.source.id.to_lowercase(), pinned)).or_default().push(entry);
    }

    let progress = output::bar(app, "Checking repositories", Some(sources.len() as u64));
    let snapshots = join_all(sources.values().map(async |entries| {
        let snapshot = open(app, &entries[0]).await;
        progress.inc(1);
        snapshot
    }));
    let snapshots = snapshots.await;
    progress.finish_and_clear();

    let mut ready: Vec<(&Snapshot, Vec<(&LockEntry, &Skill)>)> = Vec::new();
    for (entries, snapshot) in sources.values().zip(&snapshots) {
        match snapshot {
            Err(error) => outcomes.extend(entries.iter().map(|entry| Outcome::failed(entry, error))),
            Ok(snapshot) => {
                warnings.extend(snapshot.stale.iter().map(|stale| format!("{}: {stale}", snapshot.repo)));
                let mut found = Vec::new();
                for entry in entries {
                    match locate(snapshot, entry) {
                        Some(skill) => found.push((entry, skill)),
                        None => {
                            let version = output::version(&snapshot.reference, &snapshot.tree.commit);
                            let error = format!(
                                "{} {version} no longer has `{}`; it was left alone",
                                snapshot.repo, entry.name
                            );
                            outcomes.push(Outcome::failed(entry, error));
                        }
                    }
                }
                ready.push((snapshot, found));
            }
        }
    }

    let progress = output::bar(app, "Downloading", None);
    let on_download = |event| match event {
        Download::Needed(files) => progress.set_length(progress.length().unwrap_or(0) + files as u64),
        Download::Done => progress.inc(1),
    };
    let packages = join_all(ready.iter().map(async |(snapshot, found)| {
        let skills: Vec<_> = found.iter().map(|(_, skill)| *skill).collect();
        app.engine.packages(snapshot, &skills, &on_download).await
    }));
    let packages = packages.await;
    progress.finish_and_clear();

    let progress = output::bar(app, "Updating", Some(ready.iter().map(|(_, found)| found.len() as u64).sum()));
    for ((snapshot, found), packages) in ready.into_iter().zip(packages) {
        for ((entry, skill), package) in found.into_iter().zip(packages) {
            let result = package.and_then(|package| {
                let updated = install::update(&location, snapshot, skill, &package, &app.paths.state, args.dry_run)?;
                Ok((updated.action, package.warnings))
            });
            progress.inc(1);
            outcomes.push(match result {
                Err(error) => Outcome::failed(entry, error),
                Ok((Action::Keep, _)) => Outcome::new(entry, Status::UpToDate),
                Ok((_, mut found)) => {
                    warnings.append(&mut found);
                    let to = Version { reference: snapshot.reference.clone(), commit: snapshot.tree.commit.clone() };
                    Outcome { to: Some(to), ..Outcome::new(entry, Status::Updated) }
                }
            });
        }
    }
    progress.finish_and_clear();

    outcomes.sort_by(|a, b| a.name.cmp(&b.name));
    let code = output::exit_code(outcomes.iter().map(|o| o.error.is_none()));
    let report = Report {
        scope: location.scope,
        lock_file: location.lock_path(),
        dry_run: args.dry_run,
        skills: outcomes,
        warnings,
    };
    if app.json {
        output::json(&report);
    } else {
        print(&report, &location);
    }
    Ok(code)
}

async fn open(app: &App, entry: &LockEntry) -> Result<Snapshot> {
    anyhow::ensure!(entry.source.kind == "github", "`{}` sources need a newer scil", entry.source.kind);
    let source: SourceSpec = entry.source.id.parse()?;
    let reference = (entry.policy == Policy::Pin).then_some(entry.reference.as_str());
    Ok(app.engine.open(&source.repo, reference, &|_| {}).await?)
}

/// Finds an installed skill in a newer commit: at the same path, or by name if it moved.
fn locate<'a>(snapshot: &'a Snapshot, entry: &LockEntry) -> Option<&'a Skill> {
    let index = &snapshot.index;
    let all = index.skills().map(|(_, skill)| skill).chain(index.hidden.iter().map(|hidden| &hidden.skill));
    let same_path = all.into_iter().find(|skill| skill.path == entry.source.path && skill.name == entry.name);
    same_path.or_else(|| match index.find(&entry.name).as_slice() {
        [only] if only.name == entry.name => Some(only),
        _ => None,
    })
}

fn print(report: &Report, location: &Location) {
    let with = |status| report.skills.iter().filter(move |skill| skill.status == status);
    let updated: Vec<_> = with(Status::Updated)
        .map(|skill| {
            let from = output::version(&skill.from.reference, &skill.from.commit);
            let to = skill.to.as_ref().map(|to| output::version(&to.reference, &to.commit));
            format!("{}  {from} → {}", skill.name, to.unwrap_or_default())
        })
        .collect();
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
    output::warn(&report.warnings);
    let missing: Vec<_> = with(Status::Missing).map(|skill| skill.name.as_str()).collect();
    if !missing.is_empty() {
        let note = output::list("skipped", &missing, ", as the files are gone");
        eprint!("{}", output::clean(&note));
        eprintln!("note: `scil remove` clears them from the lock file; `scil add` brings them back");
    }
}
