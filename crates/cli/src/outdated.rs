use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use futures::future::join_all;
use scil_core::{
    lock::{LockEntry, LockFile, Policy},
    scope::{Location, Scope},
    source::Repo,
    text,
    update::{self, Outcome, Status},
};
use serde::Serialize;

use crate::{App, EXIT_FOUND, output, scope::ScopeArgs};

#[derive(Args)]
pub struct OutdatedArgs {
    #[command(flatten)]
    scope: ScopeArgs,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Place {
    scope: Scope,
    skills: Vec<Outcome>,
    pinned: Vec<Pinned>,
    warnings: Vec<String>,
}

/// A skill that stays on its version although there is a newer one.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Pinned {
    name: String,
    #[serde(rename = "ref")]
    reference: String,
    newest: String,
}

pub async fn run(app: &App, args: &OutdatedArgs) -> Result<ExitCode> {
    let progress = output::bar(app, "Checking repositories", None);
    let mut places = Vec::new();
    for location in args.scope.places(app)? {
        let entries: Vec<_> = LockFile::read(&location.lock_path())?.skills().cloned().collect();
        let pinned = newer_than_pins(app, &location, &entries).await;
        // Local changes do not matter for whether there is something new.
        let report = update::update(&app.engine, &location, entries, &app.paths.state, true, true, &|_| {}).await;
        places.push(Place { scope: location.scope, skills: report.skills, pinned, warnings: report.warnings });
    }
    progress.finish_and_clear();

    let all = || places.iter().flat_map(|place| &place.skills);
    if app.json {
        output::json(&places);
    } else {
        let mut out = String::new();
        for place in &places {
            let scope = if place.scope == Scope::Project { "project" } else { "global" };
            for skill in place.skills.iter().filter(|skill| skill.status == Status::Updated) {
                out += &format!("{}  ({scope})\n", skill.summary());
            }
            for Pinned { name, reference, newest } in &place.pinned {
                out += &format!("{name}  {reference}, pinned; {newest} is available  ({scope})\n");
            }
            output::warn(&place.warnings);
        }
        if out.is_empty() && all().all(|skill| skill.error.is_none()) {
            out += "everything is up to date\n";
        }
        output::text(&output::clean(&out));
        output::errors(all().filter_map(|skill| skill.error.as_deref()));
    }
    Ok(if all().any(|skill| skill.error.is_some()) {
        crate::EXIT_PARTIAL.into()
    } else if all().any(|skill| skill.status == Status::Updated) {
        EXIT_FOUND.into()
    } else {
        ExitCode::SUCCESS
    })
}

/// Skills pinned to a version tag that is no longer the newest one. A failure only loses the hint.
async fn newer_than_pins(app: &App, location: &Location, entries: &[LockEntry]) -> Vec<Pinned> {
    let is_pinned = |entry: &&LockEntry| entry.policy == Policy::Pin && text::is_version(&entry.reference);
    let checks = entries.iter().filter(is_pinned).map(async |entry| {
        let repo = Repo::of(entry, location).ok()?;
        let (newest, commit) = app.engine.newest(&repo).await.ok()??;
        let (name, reference) = (entry.name.clone(), entry.reference.clone());
        (commit != entry.commit).then_some(Pinned { name, reference, newest })
    });
    join_all(checks).await.into_iter().flatten().collect()
}
