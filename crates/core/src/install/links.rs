//! Links from other agents' directories to the one real copy in `.agents/skills`.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

use super::agents::Agent;
use crate::{Error, Result, scope::Location};

/// A link that should exist, and what it should lead to.
#[derive(Debug)]
pub(super) struct Link {
    pub path: PathBuf,
    to: PathBuf,
    pub exists: bool,
    /// What the link says now, if it leads to another copy of the same skill.
    old: Option<PathBuf>,
}

/// A link that was made, and what was there before.
pub(super) struct Made {
    pub path: PathBuf,
    old: Option<PathBuf>,
}

/// Where the copy of a skill is that only one agent gets.
pub(super) fn own_copy(location: &Location, name: &str, agent: &str) -> PathBuf {
    location.root.join(".agents/skills-for").join(agent).join(name)
}

/// The links `agents` need for one skill. The agents in `own` have their own copies. Fails if
/// something else is in the way.
pub(super) fn plan(location: &Location, name: &str, own: &[String], agents: &[&Agent]) -> Result<Vec<Link>> {
    let mut links: Vec<Link> = Vec::new();
    for agent in agents {
        let Some(link) = find(location, name, own, agent)? else { continue };
        if !link.exists && link.old.is_none() && link.path.symlink_metadata().is_ok() {
            return Err(Error::NotOurs(link.path));
        }
        // Some agents share a directory.
        if links.iter().all(|other| other.path != link.path) {
            links.push(link);
        }
    }
    Ok(links)
}

/// The link one agent needs, or `None` if it already sees the real copy.
fn find(location: &Location, name: &str, own: &[String], agent: &Agent) -> Result<Option<Link>> {
    let Some(dir) = agent.link_dir(location)? else { return Ok(None) };
    let (real_dir, real_skills) = (real_path(&dir), real_path(&location.skills_dir()));
    // The whole directory may already be linked to `.agents/skills`.
    if real_dir == real_skills {
        return Ok(None);
    }
    let (shared, own_copy) = (real_skills.join(name), real_path(&own_copy(location, name, &agent.id)));
    let (to, other) = if own.contains(&agent.id) { (own_copy, shared) } else { (shared, own_copy) };
    let path = dir.join(name);
    let exists = leads_to(&dir, &path, &to);
    let old = if leads_to(&dir, &path, &other) { fs::read_link(&path).ok() } else { None };
    Ok(Some(Link { path, to, exists, old }))
}

/// Every link that `agents` should have for one skill, whatever is there now.
pub(super) fn all<'a>(location: &Location, name: &str, own: &[String], agents: &[&'a Agent]) -> Vec<(&'a Agent, Link)> {
    agents.iter().filter_map(|agent| Some((*agent, find(location, name, own, agent).ok()??))).collect()
}

/// Creates the links that are missing. If one fails, everything is as it was.
pub(super) fn create(links: &[Link]) -> Result<Vec<Made>> {
    let mut made = Vec::new();
    for link in links.iter().filter(|link| !link.exists) {
        let result = match &link.old {
            Some(_) => delete(&link.path).map_err(Error::io(&link.path)),
            None => Ok(()),
        };
        if result.is_ok() {
            made.push(Made { path: link.path.clone(), old: link.old.clone() });
        }
        if let Err(error) = result.and_then(|()| create_one(link)) {
            undo(&made);
            return Err(error);
        }
    }
    Ok(made)
}

pub(super) fn undo(made: &[Made]) {
    for link in made {
        if link.path.is_symlink() {
            let _ = delete(&link.path);
        }
        if let Some(old) = &link.old {
            let _ = symlink(old, &link.path);
        }
    }
}

fn create_one(link: &Link) -> Result<()> {
    let dir = link.path.parent().expect("links are inside a directory");
    fs::create_dir_all(dir).map_err(Error::io(dir))?;
    // Relative links keep working when a project moves or is cloned elsewhere.
    let to = pathdiff::diff_paths(&link.to, real_path(dir)).unwrap_or_else(|| link.to.clone());
    symlink(&to, &link.path)
}

pub(super) fn symlink(to: &Path, path: &Path) -> Result<()> {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(to, path);
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_dir(to, path);
    result.map_err(Error::io(path))
}

/// What a link in `parent` to `folder` should say: relative inside the project, or else absolute.
pub(super) fn shortest(location: &Location, parent: &Path, folder: &Path) -> PathBuf {
    let relative = folder.starts_with(&location.root).then(|| pathdiff::diff_paths(folder, real_path(parent)));
    relative.flatten().unwrap_or_else(|| folder.to_owned())
}

/// Whether `path`, in the directory `dir`, is a link to `folder`.
pub(super) fn leads_to(dir: &Path, path: &Path, folder: &Path) -> bool {
    fs::read_link(path).is_ok_and(|target| normalize(&real_path(dir).join(target)) == normalize(folder))
}

/// Deletes the links that lead to a skill, and nothing else. Agents without a place in this scope have none.
pub(super) fn remove(location: &Location, name: &str, own: &[String], agents: &[&Agent]) -> Result<()> {
    for agent in agents {
        if let Ok(Some(link)) = find(location, name, own, agent)
            && link.exists
        {
            delete(&link.path).map_err(Error::io(&link.path))?;
        }
    }
    Ok(())
}

pub(super) fn delete(link: &Path) -> io::Result<()> {
    if cfg!(windows) { fs::remove_dir(link) } else { fs::remove_file(link) }
}

/// Resolves links in as much of the path as exists.
fn real_path(path: &Path) -> PathBuf {
    let known = path.ancestors().find_map(|dir| Some((dir, dir.canonicalize().ok()?)));
    known.map_or_else(|| path.to_owned(), |(dir, real)| real.join(path.strip_prefix(dir).expect("an ancestor")))
}

/// Works out `..` without looking at the disk, so it also works for links that lead nowhere.
fn normalize(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                clean.pop();
            }
            Component::CurDir => {}
            part => clean.push(part),
        }
    }
    clean
}
