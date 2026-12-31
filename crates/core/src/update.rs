//! Brings installed skills up to date.

use std::{cell::Cell, collections::BTreeMap, path::Path};

use futures::future::join_all;
use serde::Serialize;

use crate::{
    Download, Engine, Result, Snapshot, cosign,
    index::Skill,
    install::{self, Action, Options},
    lock::{LockEntry, Policy},
    plugins,
    scope::Location,
    source::{Kind, Repo},
    text,
};

/// Progress worth showing while [`update`] runs.
#[derive(Debug, Clone, Copy)]
pub enum Progress {
    /// Repositories checked for new versions.
    Checking {
        done: usize,
        total: usize,
    },
    Downloading(Download),
    /// Skills compared and, if needed, replaced.
    Applying {
        done: usize,
        total: usize,
    },
}

#[derive(Debug, Default)]
pub struct Report {
    pub skills: Vec<Outcome>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub name: String,
    pub source: String,
    pub status: Status,
    pub from: Version,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<Version>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Updated,
    UpToDate,
    /// In the lock file, but someone deleted the files.
    Missing,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Version {
    #[serde(rename = "ref")]
    pub reference: String,
    pub commit: String,
}

impl Outcome {
    fn new(entry: &LockEntry, status: Status) -> Self {
        let from = Version { reference: entry.reference.clone(), commit: entry.commit.clone() };
        Self { name: entry.name.clone(), source: entry.source.id.clone(), status, from, to: None, error: None }
    }

    fn failed(entry: &LockEntry, error: impl ToString) -> Self {
        Self { error: Some(error.to_string()), ..Self::new(entry, Status::Failed) }
    }

    /// Such as `tdd  v1.0.0 → v1.1.0`.
    pub fn summary(&self) -> String {
        let show = |version: &Version| text::version(&version.reference, &version.commit);
        let to = self.to.as_ref().map(|to| format!(" → {}", show(to))).unwrap_or_default();
        format!("{}  {}{to}", self.name, show(&self.from))
    }
}

/// Updates `entries`. With `dry_run`, finds out what would change but changes nothing. With `force`,
/// discards local changes.
pub async fn update(
    engine: &Engine,
    location: &Location,
    entries: Vec<LockEntry>,
    state_dir: &Path,
    dry_run: bool,
    force: bool,
    on: &dyn Fn(Progress),
) -> Report {
    // Deleting a skill by hand is a choice, so updating does not bring it back.
    let (present, missing): (Vec<_>, Vec<_>) =
        entries.into_iter().partition(|entry| location.skills_dir().join(&entry.name).symlink_metadata().is_ok());
    let mut outcomes: Vec<_> = missing.iter().map(|entry| Outcome::new(entry, Status::Missing)).collect();
    let mut warnings = Vec::new();

    let mut sources: BTreeMap<(String, Option<String>), Vec<LockEntry>> = BTreeMap::new();
    for entry in present {
        // A link always shows what is in its folder.
        if entry.linked && entry.source.kind != Kind::Plugin.as_str() {
            outcomes.push(match install::state(location, &entry) {
                Ok(install::State::Broken) => Outcome::failed(&entry, install::broken_link(location, &entry)),
                Err(error) => Outcome::failed(&entry, error),
                Ok(_) => Outcome::new(&entry, Status::UpToDate),
            });
            continue;
        }
        let pinned = (entry.policy == Policy::Pin).then(|| entry.reference.clone());
        // GitHub and GitLab ignore case in names, but others may not.
        let ignores_case = [Kind::GitHub, Kind::GitLab].iter().any(|kind| kind.as_str() == entry.source.kind);
        let id = if ignores_case { entry.source.id.to_lowercase() } else { entry.source.id.clone() };
        sources.entry((id, pinned)).or_default().push(entry);
    }

    let (checked, total) = (Cell::new(0), sources.len());
    on(Progress::Checking { done: 0, total });
    let snapshots = join_all(sources.values().map(async |entries| {
        let snapshot = async {
            let repo = Repo::of(&entries[0], location)?;
            if repo.kind == Kind::Plugin && !dry_run {
                plugins::update(&repo, location).await?;
            }
            open(engine, location, &entries[0]).await
        };
        let snapshot = snapshot.await;
        checked.set(checked.get() + 1);
        on(Progress::Checking { done: checked.get(), total });
        snapshot
    }));
    let snapshots = snapshots.await;

    let mut ready: Vec<(&Snapshot, Vec<(&LockEntry, &Skill)>)> = Vec::new();
    for (entries, snapshot) in sources.values().zip(&snapshots) {
        match snapshot {
            Err(error) => outcomes.extend(entries.iter().map(|entry| Outcome::failed(entry, error))),
            Ok(snapshot) => {
                warnings.extend(snapshot.stale.iter().map(|stale| format!("{}: {stale}", snapshot.repo)));
                let mut found = Vec::new();
                for entry in entries {
                    // A tag may lead to something new that the same person did not sign.
                    if let Some(signer) = entry.signer.as_ref().filter(|_| entry.commit != snapshot.tree.commit)
                        && let Err(error) =
                            cosign::verify(&snapshot.repo, &snapshot.tree.commit, signer, location).await
                    {
                        outcomes.push(Outcome::failed(entry, error));
                        continue;
                    }
                    match locate(snapshot, entry) {
                        Some(skill) => found.push((entry, skill)),
                        None => {
                            let version = text::version(&snapshot.reference, &snapshot.tree.commit);
                            let error = format!(
                                "{} ({version}) no longer has `{}`; it was left alone",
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

    let on_download = |download| on(Progress::Downloading(download));
    let packages = join_all(ready.iter().map(async |(snapshot, found)| {
        let skills: Vec<_> = found.iter().map(|(_, skill)| *skill).collect();
        // Plugins are always links.
        let copy = snapshot.repo.kind != Kind::Plugin;
        let mut packages = engine.packages(snapshot, &skills, copy, &on_download).await;
        for ((entry, skill), package) in found.iter().zip(&mut packages) {
            if let Ok(ready) = package {
                let options = Options { name: Some(&entry.name), ..Options::new(state_dir) };
                let added = engine.add_own_copies(snapshot, skill, ready, location, &options, &on_download).await;
                if let Err(error) = added {
                    *package = Err(error);
                }
            }
        }
        packages
    }));
    let packages = packages.await;

    let (mut done, total) = (0, ready.iter().map(|(_, found)| found.len()).sum());
    for ((snapshot, found), packages) in ready.into_iter().zip(packages) {
        for ((entry, skill), package) in found.into_iter().zip(packages) {
            on(Progress::Applying { done, total });
            // Lets whoever is showing the progress do so.
            tokio::task::yield_now().await;
            let result = package.and_then(|package| {
                let updated = {
                    let (name, signer) = (Some(entry.name.as_str()), entry.signer.as_ref());
                    let options = Options { dry_run, force, name, signer, ..Options::new(state_dir) };
                    install::update(location, snapshot, skill, &package, &options)?
                };
                Ok((updated.action, package.warnings))
            });
            done += 1;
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
    outcomes.sort_by(|a, b| a.name.cmp(&b.name));
    Report { skills: outcomes, warnings }
}

pub async fn open(engine: &Engine, location: &Location, entry: &LockEntry) -> Result<Snapshot> {
    let repo = Repo::of(entry, location)?;
    let reference = (entry.policy == Policy::Pin).then_some(entry.reference.as_str());
    engine.open(&repo, reference, &|_| {}).await
}

/// Finds an installed skill in a newer commit: at the same path, or by name if it moved.
pub fn locate<'a>(snapshot: &'a Snapshot, entry: &LockEntry) -> Option<&'a Skill> {
    let index = &snapshot.index;
    let mut all = index.skills().map(|(_, skill)| skill).chain(index.hidden.iter().map(|hidden| &hidden.skill));
    let same_path = all.find(|skill| skill.path == entry.source.path && skill.name == entry.source_name());
    same_path.or_else(|| match index.find(entry.source_name()).as_slice() {
        [only] if only.name == entry.source_name() => Some(only),
        _ => None,
    })
}
