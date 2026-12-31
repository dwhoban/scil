use std::{collections::BTreeMap, path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::Args;
use futures::future::join_all;
use scil_core::{
    Error, Result as CoreResult,
    install::{self, Action, Package, State},
    lock::LockEntry,
    plugins,
    scope::Scope,
    source::{Kind, Repo},
};
use serde::Serialize;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct InstallArgs {
    /// Skills to install, or owner/repo for every skill from there. Without any, install all
    #[arg(value_name = "SKILL")]
    skills: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Discard local changes and put back what the lock file records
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
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<Action>,
    links: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub async fn run(app: &App, args: &InstallArgs) -> Result<ExitCode> {
    // A fresh clone is the usual reason to run this, so the project comes first.
    let (location, entries) = args.scope.installed(app, &args.skills, None)?;

    let mut packages: BTreeMap<&str, CoreResult<Package>> = BTreeMap::new();
    let mut failures: BTreeMap<&str, String> = BTreeMap::new();
    if !args.dry_run {
        let mut sources: BTreeMap<(&str, &str), Vec<&LockEntry>> = BTreeMap::new();
        for entry in &entries {
            let state = install::state(&location, entry)?;
            let is_plugin = entry.source.kind == Kind::Plugin.as_str();
            if entry.linked && !is_plugin {
                continue;
            }
            let gone = state == State::Missing || (state == State::Broken && is_plugin);
            if gone || (state == State::Changed && args.force) {
                sources.entry((&entry.source.id, &entry.commit)).or_default().push(entry);
            }
        }
        let progress = output::bar(app, "Downloading", None);
        let on_download = output::on_download(&progress);
        let downloads = join_all(sources.values().map(async |entries| {
            let first = entries[0];
            let repo = Repo::of(first, &location)?;
            let wanted: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.source.path.as_str())).collect();
            if repo.kind == Kind::Plugin && !app.engine.is_offline() {
                plugins::install(&repo, &location).await?;
            }
            let mut packages = app.engine.packages_at(&repo, &first.commit, &wanted, &on_download).await?;
            for (entry, package) in entries.iter().zip(&mut packages) {
                if let Ok(ready) = package {
                    let own = &entry.own_copies;
                    let add = app.engine.add_recorded_copies(&repo, &first.commit, &entry.name, own, ready);
                    if let Err(error) = add.await {
                        *package = Err(error);
                    }
                }
            }
            Ok::<_, Error>(packages)
        }));
        let downloads = downloads.await;
        progress.finish_and_clear();
        for (entries, result) in sources.into_values().zip(downloads) {
            let names = entries.iter().map(|entry| entry.name.as_str());
            match result {
                Ok(found) => packages.extend(names.zip(found)),
                Err(error) => failures.extend(names.map(|name| (name, error.to_string()))),
            }
        }
    }

    let progress = output::bar(app, "Installing", Some(entries.len() as u64));
    let outcomes: Vec<_> = entries
        .iter()
        .map(|entry| {
            let name = entry.name.as_str();
            let restore = |package: Option<&Package>| {
                install::restore(&location, name, package, &app.paths.state, args.force, args.dry_run)
            };
            let result = match (failures.remove(name), packages.remove(name)) {
                (Some(error), _) => Err(error),
                (None, Some(package)) => package.and_then(|p| restore(Some(&p))).map_err(|e: Error| e.to_string()),
                (None, None) => restore(None).map_err(|e| e.to_string()),
            };
            progress.inc(1);
            let (installed, error) = match result {
                Ok(installed) => (Some(installed), None),
                Err(error) => (None, Some(error)),
            };
            Outcome {
                name: name.to_owned(),
                source: entry.source.id.clone(),
                action: installed.as_ref().map(|i| i.action),
                links: installed.map(|i| i.links).unwrap_or_default(),
                error,
            }
        })
        .collect();
    progress.finish_and_clear();

    let code = output::exit_code(outcomes.iter().map(|o| o.error.is_none()));
    let report =
        Report { scope: location.scope, lock_file: location.lock_path(), dry_run: args.dry_run, skills: outcomes };
    if app.json {
        output::json(&report);
        return Ok(code);
    }

    let verbs = match args.dry_run {
        false => [(Action::Install, "installed"), (Action::Update, "put back")],
        true => [(Action::Install, "would install"), (Action::Update, "would put back")],
    };
    let mut out = String::new();
    for (action, verb) in verbs {
        let done = report.skills.iter().filter(|skill| skill.action == Some(action));
        let names: Vec<_> = done.map(|skill| skill.name.as_str()).collect();
        out += &output::list(verb, &names, &format!(" in {}", location.skills_dir().display()));
    }
    match report.skills.iter().filter(|skill| skill.action == Some(Action::Keep)).count() {
        0 => {}
        1 => out += "1 skill was already in place\n",
        count => out += &format!("{count} skills were already in place\n"),
    }
    out += &output::links(report.skills.iter().flat_map(|skill| &skill.links), args.dry_run);
    output::text(&output::clean(&out));
    output::errors(report.skills.iter().filter_map(|skill| skill.error.as_deref()));
    if report.skills.iter().any(|skill| skill.error.as_ref().is_some_and(|e| e.contains("local changes"))) {
        eprintln!("note: --force discards local changes");
    }
    Ok(code)
}
