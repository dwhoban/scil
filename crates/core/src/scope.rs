//! Whether skills belong to a project or to the user.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Project,
    Global,
}

/// Where the real copies of skills live, relative to the project or home directory.
pub const SKILLS_DIR: &str = ".agents/skills";

/// Where one scope keeps its skills and lock file.
#[derive(Debug, Clone)]
pub struct Location {
    pub scope: Scope,
    pub root: PathBuf,
}

impl Location {
    pub fn global(home: &Path) -> Self {
        Self { scope: Scope::Global, root: home.to_owned() }
    }

    /// The project around `cwd`, or `cwd` itself if there is none.
    pub fn project(cwd: &Path, home: &Path) -> Self {
        Self { scope: Scope::Project, root: project_root(cwd, home).unwrap_or(cwd).to_owned() }
    }

    pub fn skills_dir(&self) -> PathBuf {
        self.root.join(SKILLS_DIR)
    }

    pub fn lock_path(&self) -> PathBuf {
        self.root.join(".agents/skills.lock.json")
    }
}

/// The project and global locations, seen from the current directory. They are the same place in the
/// home directory.
pub fn locations(home: &Path) -> Result<(Location, Location)> {
    let cwd = std::env::current_dir().map_err(Error::io("."))?;
    // Compare real paths, so a symlinked home is still recognized.
    let (cwd, home) = (cwd.canonicalize().unwrap_or(cwd), home.canonicalize().unwrap_or_else(|_| home.to_owned()));
    Ok((Location::project(&cwd, &home), Location::global(&home)))
}

/// The scope to suggest: the project when inside one.
pub fn default_scope(project: &Location, global: &Location) -> Scope {
    let is_project =
        project.root != global.root && (project.root.join(".git").exists() || project.root.join(".agents").is_dir());
    if is_project { Scope::Project } else { Scope::Global }
}

/// The nearest directory with a `.git` or `.agents`. The home directory never counts, because its
/// `.agents` is the global scope.
pub fn project_root<'a>(cwd: &'a Path, home: &Path) -> Option<&'a Path> {
    cwd.ancestors().take_while(|dir| *dir != home).find(|dir| dir.join(".git").exists() || dir.join(".agents").is_dir())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn finds_the_nearest_project_below_home() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let nested = home.join("code/app/src");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(home.join(".agents")).unwrap();
        assert_eq!(project_root(&nested, home), None);
        assert_eq!(Location::project(&nested, home).root, nested);

        fs::create_dir_all(home.join("code/app/.git")).unwrap();
        assert_eq!(project_root(&nested, home), Some(home.join("code/app").as_path()));
    }
}
