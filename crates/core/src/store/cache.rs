use std::path::PathBuf;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{
    Tree,
    files::{read_optional, write_atomic},
};
use crate::{
    Result,
    source::{Kind, Repo, http::git_blob_sha, is_commit, is_exact},
};

/// The directories the cache consists of.
const AREAS: &[&str] = &["blobs", "index", "refs", "catalogue", "git"];

#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
}

/// What a source meant when it was last checked.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedRef {
    /// A tag or branch, or `HEAD` for the default branch.
    pub reference: String,
    pub commit: String,
}

impl Cache {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// The number of files, and their size in bytes.
    pub fn size(&self) -> (usize, u64) {
        let files = AREAS.iter().flat_map(|area| walkdir::WalkDir::new(self.root.join(area))).flatten();
        let sizes = files.filter(|e| e.file_type().is_file()).filter_map(|e| e.metadata().ok()).map(|meta| meta.len());
        sizes.fold((0, 0), |(count, total), size| (count + 1, total + size))
    }

    /// Deletes everything scil has downloaded, and nothing else that may be in the directory.
    pub fn clear(&self) -> Result<()> {
        for area in AREAS {
            let dir = self.root.join(area);
            match std::fs::remove_dir_all(&dir) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(crate::Error::io(dir)(e)),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn blob(&self, sha: &str) -> Option<Vec<u8>> {
        let bytes = read_optional(&self.blob_path(sha)?).ok()??;
        // A damaged file is as good as a missing one: it gets downloaded again.
        (git_blob_sha(&bytes) == sha).then_some(bytes)
    }

    pub fn put_blob(&self, sha: &str, bytes: &[u8]) -> Result<()> {
        self.blob_path(sha).map_or(Ok(()), |path| write_atomic(&path, bytes))
    }

    pub fn tree(&self, repo: &Repo, commit: &str) -> Option<Tree> {
        self.read(&self.tree_path(repo, commit)?)
    }

    pub fn put_tree(&self, repo: &Repo, tree: &Tree) -> Result<()> {
        self.tree_path(repo, &tree.commit).map_or(Ok(()), |path| write(&path, tree))
    }

    pub fn reference(&self, repo: &Repo, reference: Option<&str>) -> Option<CachedRef> {
        self.read(&self.ref_path(repo, reference))
    }

    pub fn put_reference(&self, repo: &Repo, reference: Option<&str>, value: &CachedRef) -> Result<()> {
        write(&self.ref_path(repo, reference), value)
    }

    fn read<T: DeserializeOwned>(&self, path: &std::path::Path) -> Option<T> {
        serde_json::from_slice(&read_optional(path).ok()??).ok()
    }

    /// Hashes come from the network, so check them before using them as file names.
    fn blob_path(&self, sha: &str) -> Option<PathBuf> {
        is_commit(sha).then(|| self.root.join("blobs").join(&sha[..2]).join(&sha[2..]))
    }

    fn tree_path(&self, repo: &Repo, commit: &str) -> Option<PathBuf> {
        is_exact(commit).then(|| self.repo_dir("index", repo).join(format!("{}.json", commit.replace(':', "-"))))
    }

    fn ref_path(&self, repo: &Repo, reference: Option<&str>) -> PathBuf {
        let key = blake3::hash(reference.unwrap_or("").as_bytes()).to_hex();
        self.repo_dir("refs", repo).join(format!("{key}.json"))
    }

    fn repo_dir(&self, area: &str, repo: &Repo) -> PathBuf {
        if repo.kind == Kind::Git {
            return self.root.join(area).join("git").join(blake3::hash(repo.path.as_bytes()).to_hex().as_str());
        }
        // None of the services tell upper and lower case apart. Not every file system allows colons.
        let host = self.root.join(area).join(repo.host.to_lowercase().replace(':', "_"));
        host.join(repo.path.to_lowercase())
    }
}

fn write<T: Serialize>(path: &std::path::Path, value: &T) -> Result<()> {
    write_atomic(path, &serde_json::to_vec(value).expect("cache types serialize"))
}
