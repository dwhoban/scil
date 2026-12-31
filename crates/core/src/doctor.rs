//! Finds places where the disk no longer matches the lock file. It changes nothing.

use std::{collections::BTreeSet, fs, path::PathBuf};

use serde::Serialize;

use crate::{
    Result,
    install::{self, State, agents},
    lock::{LockEntry, LockFile},
    scope::Location,
    source::{Kind, Repo},
};

#[derive(Debug, Clone, Serialize)]
pub struct Problem {
    /// The skill, if it is about one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub problem: String,
    /// What to do about it.
    pub fix: String,
}

/// Checks everything installed in one scope.
pub fn check(location: &Location) -> Result<Vec<Problem>> {
    let lock = LockFile::read(&location.lock_path())?;
    let mut problems = Vec::new();
    for entry in lock.skills() {
        check_skill(location, entry, &mut problems)?;
    }
    let mut dirs = BTreeSet::from([location.skills_dir()]);
    dirs.extend(agents::all().iter().filter_map(|agent| agent.link_dir(location).ok()?));
    for dir in dirs {
        for item in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let (path, name) = (item.path(), item.file_name().to_string_lossy().into_owned());
            if name.starts_with(".scil-") {
                problems.push(leftover(path));
            } else if path.is_symlink() && !path.exists() && !is_known(location, &lock, &path) {
                problems.push(Problem {
                    name: None,
                    problem: format!("{} is a link that leads nowhere", path.display()),
                    fix: "delete it".into(),
                });
            }
        }
    }
    Ok(problems)
}

/// Whether a link belongs to an installed skill, and so was checked with it.
fn is_known(location: &Location, lock: &LockFile, path: &std::path::Path) -> bool {
    lock.skills().any(|entry| {
        location.skills_dir().join(&entry.name) == path
            || install::agent_links(location, entry).iter().any(|link| link.path == path)
    })
}

fn leftover(path: PathBuf) -> Problem {
    Problem {
        name: None,
        problem: format!("{} was left behind when scil was interrupted", path.display()),
        fix: "look inside for anything you need, then delete it".into(),
    }
}

fn check_skill(location: &Location, entry: &LockEntry, problems: &mut Vec<Problem>) -> Result<()> {
    let name = &entry.name;
    let mut add = |problem: String, fix: String| problems.push(Problem { name: Some(name.clone()), problem, fix });
    if let Err(error) = Repo::of(entry, location) {
        add(error.to_string(), format!("scil remove {name}, or upgrade scil"));
    }
    match install::state(location, entry)? {
        State::Installed | State::Linked => {}
        State::Missing => add("its files are missing".into(), format!("scil install {name}")),
        State::Changed => add("it was edited after it was installed".into(), format!("scil install {name} --force")),
        State::Broken => {
            add(
                install::broken_link(location, entry).to_string(),
                if entry.source.kind == Kind::Plugin.as_str() {
                    format!("scil install {name}")
                } else {
                    format!("bring the folder back, or scil remove {name}")
                },
            );
        }
    }
    for link in install::agent_links(location, entry).into_iter().filter(|link| !link.works) {
        let path = link.path.display();
        if link.path.symlink_metadata().is_ok() {
            let problem = format!("{path} should be a link for {}, but is something else", link.agent);
            add(problem, format!("move it away, then scil install {name}"));
        } else {
            add(format!("the link for {} is missing: {path}", link.agent), format!("scil install {name}"));
        }
    }
    Ok(())
}
