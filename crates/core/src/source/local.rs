//! Reads skills from a folder on this machine.

use std::{fs, path::Path};

use walkdir::WalkDir;

use super::Repo;
use crate::{
    Error, Result,
    store::{EntryKind, Tree, TreeEntry},
};

/// Folders that never hold skills of their own and can be huge.
const SKIPPED: &[&str] = &[".git", "node_modules"];
const MAX_ENTRIES: usize = 100_000;

/// Lists a folder like a repository. Files are read when they are needed, so nothing is hashed:
/// each entry's `sha` only tells it apart from the others.
pub fn tree(repo: &Repo) -> Result<Tree> {
    let root = Path::new(&repo.path);
    if !root.is_dir() {
        return Err(Error::NoSuchFolder(root.to_owned()));
    }
    let mut entries = Vec::new();
    let walk = WalkDir::new(root).min_depth(1).sort_by_file_name();
    for entry in walk.into_iter().filter_entry(|e| !e.file_name().to_str().is_some_and(|name| SKIPPED.contains(&name)))
    {
        // Folders we may not look into cannot hold skills we could install.
        let Ok(entry) = entry else { continue };
        if entries.len() == MAX_ENTRIES {
            return Err(Error::FolderTooLarge(root.to_owned()));
        }
        let relative = entry.path().strip_prefix(root).expect("inside the root");
        let Some(parts) = relative.components().map(|c| c.as_os_str().to_str()).collect::<Option<Vec<_>>>() else {
            continue;
        };
        let path = parts.join("/");
        let kind = if entry.file_type().is_symlink() {
            EntryKind::Symlink
        } else if entry.file_type().is_dir() {
            EntryKind::Dir
        } else if !entry.file_type().is_file() {
            continue;
        } else if is_executable(&entry) {
            EntryKind::Exec
        } else {
            EntryKind::File
        };
        let size = if kind.is_file() { entry.metadata().map_or(0, |meta| meta.len()) } else { 0 };
        entries.push(TreeEntry { sha: format!("file:{path}"), path, kind, size });
    }
    Ok(Tree { commit: String::new(), entries })
}

/// The contents of a file, or where a link leads, as git would store it.
pub fn blob(repo: &Repo, entry: &TreeEntry) -> Result<Vec<u8>> {
    let path = Path::new(&repo.path).join(&entry.path);
    if entry.kind == EntryKind::Symlink {
        let target = fs::read_link(&path).map_err(Error::io(&path))?;
        return Ok(target.to_string_lossy().into_owned().into_bytes());
    }
    fs::read(&path).map_err(Error::io(&path))
}

fn is_executable(entry: &walkdir::DirEntry) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(entry.path()).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = entry;
        false
    }
}
