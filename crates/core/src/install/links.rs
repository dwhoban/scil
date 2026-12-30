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
}

/// The links `agents` need for one skill. Fails if something else is in the way.
pub(super) fn plan(location: &Location, name: &str, agents: &[&Agent]) -> Result<Vec<Link>> {
    let mut links: Vec<Link> = Vec::new();
    for agent in agents {
        let Some(link) = find(location, name, agent)? else { continue };
        if !link.exists && link.path.symlink_metadata().is_ok() {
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
fn find(location: &Location, name: &str, agent: &Agent) -> Result<Option<Link>> {
    let Some(dir) = agent.link_dir(location)? else { return Ok(None) };
    let (real_dir, real_skills) = (real_path(&dir), real_path(&location.skills_dir()));
    // The whole directory may already be linked to `.agents/skills`.
    if real_dir == real_skills {
        return Ok(None);
    }
    let to = real_skills.join(name);
    let path = dir.join(name);
    let exists = fs::read_link(&path).is_ok_and(|target| normalize(&real_dir.join(target)) == to);
    Ok(Some(Link { path, to, exists }))
}

/// Creates the links that are missing. If one fails, none are left behind.
pub(super) fn create(links: &[Link]) -> Result<Vec<PathBuf>> {
    let mut made = Vec::new();
    for link in links.iter().filter(|link| !link.exists) {
        if let Err(error) = create_one(link) {
            undo(&made);
            return Err(error);
        }
        made.push(link.path.clone());
    }
    Ok(made)
}

pub(super) fn undo(made: &[PathBuf]) {
    for path in made {
        let _ = delete(path);
    }
}

fn create_one(link: &Link) -> Result<()> {
    let dir = link.path.parent().expect("links are inside a directory");
    fs::create_dir_all(dir).map_err(Error::io(dir))?;
    // Relative links keep working when a project moves or is cloned elsewhere.
    let to = pathdiff::diff_paths(&link.to, real_path(dir)).unwrap_or_else(|| link.to.clone());
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(to, &link.path);
    #[cfg(windows)]
    let result = std::os::windows::fs::symlink_dir(to, &link.path);
    result.map_err(Error::io(&link.path))
}

/// Deletes the links that lead to a skill, and nothing else. Agents without a place in this scope have none.
pub(super) fn remove(location: &Location, name: &str, agents: &[&Agent]) -> Result<()> {
    for agent in agents {
        if let Ok(Some(link)) = find(location, name, agent)
            && link.exists
        {
            delete(&link.path).map_err(Error::io(&link.path))?;
        }
    }
    Ok(())
}

fn delete(link: &Path) -> io::Result<()> {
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
