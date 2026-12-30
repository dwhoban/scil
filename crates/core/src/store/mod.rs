//! The on-disk cache. Files are keyed by git hash and trees by commit, so neither ever goes stale;
//! only the commit a branch points to needs checking.

mod cache;
pub mod files;
mod paths;

use serde::{Deserialize, Serialize};

pub use cache::{Cache, CachedRef};
pub use paths::Paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    File,
    Exec,
    Symlink,
    Dir,
    Submodule,
}

impl EntryKind {
    pub fn from_mode(mode: &str) -> Option<Self> {
        Some(match mode {
            "100755" => Self::Exec,
            "120000" => Self::Symlink,
            "040000" => Self::Dir,
            "160000" => Self::Submodule,
            _ if mode.starts_with("100") => Self::File,
            _ => return None,
        })
    }

    pub fn is_file(self) -> bool {
        matches!(self, Self::File | Self::Exec)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeEntry {
    pub path: String,
    pub kind: EntryKind,
    pub sha: String,
    pub size: u64,
}

/// Every path in a repository at one commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tree {
    pub commit: String,
    pub entries: Vec<TreeEntry>,
}
