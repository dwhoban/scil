//! Takes charge of skills that something else installed, once their files are known to match a source.

use std::{collections::HashMap, fs, path::PathBuf};

use serde::Deserialize;

use crate::{
    Engine, Result, Snapshot,
    install::{self, Action, Options, agents},
    lock::LockFile,
    scope::{Location, Scope},
    source::{Kind, Repo, SourceSpec},
    store::files::read_optional,
};

/// A skill's entry in the lock file of `npx skills`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Foreign {
    source: String,
    source_type: String,
    source_url: Option<String>,
    #[serde(rename = "ref")]
    reference: Option<String>,
    commit: Option<String>,
    skill_path: Option<String>,
}

#[derive(Deserialize)]
struct ForeignLock {
    #[serde(default)]
    skills: HashMap<String, serde_json::Value>,
}

/// Where a skill may have come from.
#[derive(Debug, Clone)]
struct Origin {
    repo: Repo,
    reference: Option<String>,
    commit: Option<String>,
    /// Its name or path there.
    skill: Option<String>,
}

#[derive(Debug)]
pub struct Outcome {
    pub name: String,
    /// Where it came from, or why it was left alone.
    pub result: Result<String, String>,
}

/// Skills in the directory that scil did not install, including links to folders.
pub fn unmanaged(location: &Location, lock: &LockFile) -> Vec<String> {
    let dirs = fs::read_dir(location.skills_dir()).into_iter().flatten().flatten();
    let found = dirs.filter(|dir| dir.path().join(crate::index::SKILL_FILE).is_file());
    let names = found.filter_map(|dir| dir.file_name().into_string().ok());
    let mut names: Vec<_> = names.filter(|name| lock.skill(name).is_none()).collect();
    names.sort();
    names
}

/// Adopts `names`. `from` says where they came from; without it, links and the lock file of
/// `npx skills` do. Options other than `state_dir`, `dry_run` and `force` do not matter.
pub async fn adopt(
    engine: &Engine,
    location: &Location,
    names: &[String],
    from: Option<&SourceSpec>,
    options: &Options<'_>,
) -> Vec<Outcome> {
    let foreign = foreign_lock(location);
    let mut outcomes = Vec::new();
    for name in names {
        let result = adopt_one(engine, location, name, from, foreign.get(name), options).await;
        outcomes.push(Outcome { name: name.clone(), result });
    }
    outcomes
}

async fn adopt_one(
    engine: &Engine,
    location: &Location,
    name: &str,
    from: Option<&SourceSpec>,
    foreign: Option<&Foreign>,
    options: &Options<'_>,
) -> Result<String, String> {
    let path = location.skills_dir().join(name);
    if !path.join(crate::index::SKILL_FILE).is_file() {
        return Err(format!("{} is not a skill", path.display()));
    }
    let origin = if path.is_symlink() {
        let folder = path.canonicalize().map_err(|e| e.to_string())?;
        let repo = Repo { kind: Kind::Local, host: String::new(), path: folder.to_string_lossy().into_owned() };
        Origin { repo, reference: None, commit: None, skill: None }
    } else if let Some(from) = from {
        let (repo, reference) = (from.repo.clone(), from.reference.clone());
        Origin { repo, reference, commit: None, skill: from.skill.clone().or(Some(name.to_owned())) }
    } else {
        foreign.and_then(|foreign| origin(name, foreign)).ok_or("its source is unknown; name it with --from")?
    };

    // The recorded commit is the likeliest to match, then the newest version, then the default branch.
    let mut attempts = vec![];
    attempts.extend(origin.commit.as_deref().map(Some));
    attempts.push(origin.reference.as_deref());
    if origin.reference.is_none() && !origin.repo.is_local() {
        attempts.push(Some("HEAD"));
    }
    let mut last = String::new();
    let mut newest = None;
    for asked in attempts {
        let mut snapshot = match engine.open(&origin.repo, asked, &|_| {}).await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                last = error.to_string();
                continue;
            }
        };
        if asked != origin.reference.as_deref() {
            snapshot.reference = origin.reference.clone().unwrap_or_else(|| "HEAD".into());
            snapshot.pinned = origin.reference.is_some();
        }
        match take_over(engine, location, name, &origin, &snapshot, options, false).await {
            Ok(()) => return Ok(origin.repo.to_string()),
            Err(error) => last = error,
        }
        if asked == origin.reference.as_deref() {
            newest = Some(snapshot);
        }
    }
    match newest {
        Some(snapshot) if options.force => {
            take_over(engine, location, name, &origin, &snapshot, options, true).await?;
            Ok(format!("{}, replacing its files", origin.repo))
        }
        _ => Err(last),
    }
}

async fn take_over(
    engine: &Engine,
    location: &Location,
    name: &str,
    origin: &Origin,
    snapshot: &Snapshot,
    options: &Options<'_>,
    force: bool,
) -> Result<(), String> {
    let skill = match &origin.skill {
        None => snapshot.index.skills().map(|(_, skill)| skill).find(|skill| skill.path.is_empty()),
        Some(selector) => {
            let mut copies = snapshot.index.find(selector);
            copies.sort_by_key(|skill| !skill.preferred);
            copies.first().copied()
        }
    };
    let skill = skill.ok_or_else(|| format!("{} has no skill `{name}`", snapshot.repo))?;
    let package = engine.packages(snapshot, &[skill], false, &|_| {}).await.remove(0).map_err(|e| e.to_string())?;
    let mut agents = install::linked_agents(location, name);
    agents.extend(agents::find(agents::DEFAULT));
    let options = Options { agents: &agents, take_over: true, force, name: Some(name), ..*options };
    let installed = install::install(location, snapshot, skill, &package, &options).map_err(|e| e.to_string())?;
    debug_assert!(force || installed.action == Action::Keep);
    Ok(())
}

/// Adds agents to installed skills whose links someone made by hand. Returns the skills and agents.
pub fn adopt_links(location: &Location, options: &Options<'_>) -> Result<Vec<(String, Vec<String>)>> {
    let lock = LockFile::read(&location.lock_path())?;
    let mut found = Vec::new();
    for entry in lock.skills() {
        let mut agents = install::linked_agents(location, &entry.name);
        agents.retain(|agent| !entry.targets.contains(&agent.id));
        if agents.is_empty() {
            continue;
        }
        if !options.dry_run {
            install::link(location, &entry.name, &agents, options.state_dir, false)?;
        }
        found.push((entry.name.clone(), agents.iter().map(|agent| agent.id.clone()).collect()));
    }
    Ok(found)
}

/// Reads what `npx skills` recorded. A file that makes no sense is as good as none.
fn foreign_lock(location: &Location) -> HashMap<String, Foreign> {
    let path = match location.scope {
        Scope::Project => location.root.join("skills-lock.json"),
        Scope::Global => match std::env::var_os("XDG_STATE_HOME").filter(|dir| !dir.is_empty()) {
            Some(state) => PathBuf::from(state).join("skills/.skill-lock.json"),
            None => location.root.join(".agents/.skill-lock.json"),
        },
    };
    let lock = read_optional(&path).ok().flatten().and_then(|bytes| serde_json::from_slice::<ForeignLock>(&bytes).ok());
    let entries = lock.map(|lock| lock.skills).unwrap_or_default().into_iter();
    entries.filter_map(|(name, entry)| Some((name, serde_json::from_value(entry).ok()?))).collect()
}

fn origin(name: &str, foreign: &Foreign) -> Option<Origin> {
    // Folders are recorded relative to who knows where, so they need --from.
    if !matches!(foreign.source_type.as_str(), "github" | "gitlab") {
        return None;
    }
    let urls = foreign.source_url.iter().chain([&foreign.source]);
    let spec: SourceSpec = urls.filter_map(|source| source.parse().ok()).next()?;
    let path = foreign.skill_path.as_deref().map(|path| path.trim_end_matches("SKILL.md").trim_matches('/'));
    Some(Origin {
        repo: spec.repo,
        reference: foreign.reference.clone().filter(|r| !r.is_empty()),
        commit: foreign.commit.clone().filter(|c| crate::source::is_commit(c)),
        skill: Some(path.filter(|path| !path.is_empty()).unwrap_or(name).to_owned()),
    })
}
