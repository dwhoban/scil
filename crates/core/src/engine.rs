//! Reads repositories through the cache.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

use futures::future::{join_all, try_join_all};
use semver::Version;
use tokio::sync::Semaphore;

use crate::{
    Error, Result,
    index::{self, Index, Skill},
    install::Package,
    source::{Remotes, Repo, http::RemoteRef, is_commit},
    store::{Cache, CachedRef, EntryKind, Tree, TreeEntry},
};

const PARALLEL_DOWNLOADS: usize = 64;
/// A skill is a few documents. Anything past these limits is a mistake, such as a whole repository.
const MAX_FILES: usize = 1_000;
const MAX_BYTES: usize = 50 * 1024 * 1024;
const MAX_LINK_DEPTH: usize = 8;

/// `HEAD` stands for the default branch, whatever it is called.
const HEAD: &str = "HEAD";

/// Progress worth showing while [`Engine::packages`] runs.
#[derive(Debug, Clone, Copy)]
pub enum Download {
    /// This many more files are needed.
    Needed(usize),
    /// One of them has arrived.
    Done,
}

/// Progress worth showing while [`Engine::open`] runs.
#[derive(Debug, Clone, Copy)]
pub enum Event<'a> {
    /// The paths of all skills are known; their descriptions are still loading.
    Listed(&'a Tree),
    /// Everything is loaded and about to be grouped.
    Loaded,
}

/// A repository's skills at one commit.
#[derive(Debug)]
pub struct Snapshot {
    pub repo: Repo,
    /// The branch, tag or commit in use. `HEAD` is the default branch.
    pub reference: String,
    /// The user named the reference, rather than leaving the choice to scil.
    pub pinned: bool,
    pub tree: Tree,
    pub index: Index,
    /// Why this came from the cache and may be out of date, if it did.
    pub stale: Option<String>,
}

impl Snapshot {
    pub fn warnings(&self) -> Vec<String> {
        self.stale.iter().chain(&self.index.warnings).cloned().collect()
    }
}

#[derive(Debug, Clone)]
pub struct Engine {
    remotes: Remotes,
    cache: Cache,
    offline: bool,
    /// Shared by everything the engine downloads at once.
    downloads: Arc<Semaphore>,
}

impl Engine {
    pub fn new(remotes: Remotes, cache: Cache, offline: bool) -> Self {
        Self { remotes, cache, offline, downloads: Arc::new(Semaphore::new(PARALLEL_DOWNLOADS)) }
    }

    /// Opens a repository. Without a `reference`, that is the newest version tag, or the default
    /// branch if there is no such tag or it has no skills.
    pub async fn open(&self, repo: &Repo, reference: Option<&str>, on: &dyn Fn(Event<'_>)) -> Result<Snapshot> {
        let (found, tree, stale) = self.find(repo, reference).await?;
        on(Event::Listed(&tree));
        let wanted = index::wanted_files(&tree);
        let by_sha = self.fetch(repo, &tree.commit, &wanted, &|_| {}).await?;
        let files = wanted.iter().map(|e| (e.path.clone(), by_sha[&e.sha].clone())).collect();
        on(Event::Loaded);
        let index = index::build(repo, &tree, &files);
        Ok(Snapshot { repo: repo.clone(), reference: found, pinned: reference.is_some(), tree, index, stale })
    }

    /// Settles on a reference and lists its files. A warning says when that may be out of date.
    async fn find(&self, repo: &Repo, asked: Option<&str>) -> Result<(String, Tree, Option<String>)> {
        if repo.is_local() {
            return Ok((String::new(), self.remotes.tree(repo, "").await?, None));
        }
        if let Some(commit) = asked.filter(|r| is_commit(r)) {
            return Ok((commit.to_owned(), self.tree_at(repo, &commit.to_lowercase()).await?, None));
        }
        let cached = self.cache.reference(repo, asked);
        if self.offline {
            let cached = cached.ok_or_else(|| Error::Offline(repo.to_string()))?;
            return Ok((cached.reference, self.tree_at(repo, &cached.commit).await?, None));
        }
        let result = match asked {
            Some(asked) => self.find_named(repo, asked).await,
            None => self.find_newest(repo).await,
        };
        match (result, cached) {
            (Ok((found, tree)), _) => {
                self.cache.put_reference(repo, asked, &found)?;
                Ok((found.reference, tree, None))
            }
            (Err(error), Some(cached)) if error.is_transient() => match self.cache.tree(repo, &cached.commit) {
                Some(tree) => {
                    let warning = format!("using the cached copy, which may be out of date: {error}");
                    Ok((cached.reference, tree, Some(warning)))
                }
                None => Err(error),
            },
            (Err(error), _) => Err(error),
        }
    }

    async fn find_named(&self, repo: &Repo, asked: &str) -> Result<(CachedRef, Tree)> {
        // Like git, prefer a tag over a branch with the same name.
        let names = [asked.to_owned(), format!("refs/tags/{asked}"), format!("refs/heads/{asked}")];
        let refs = self.remotes.refs(repo, &names.each_ref().map(String::as_str)).await?;
        let commit = match names.iter().find_map(|name| refs.iter().find(|r| r.name == *name)) {
            Some(found) => found.commit.clone(),
            None => self.remotes.commit(repo, asked).await?,
        };
        let tree = self.tree_at(repo, &commit).await?;
        Ok((CachedRef { reference: asked.to_owned(), commit }, tree))
    }

    async fn find_newest(&self, repo: &Repo) -> Result<(CachedRef, Tree)> {
        let refs = self.remotes.refs(repo, &[HEAD, "refs/tags/"]).await?;
        if let Some((tag, commit)) = newest_version(&refs) {
            let tree = self.tree_at(repo, commit).await?;
            // Skills are often added to a repository long after its last release.
            if index::skill_dirs(&tree).next().is_some() {
                return Ok((CachedRef { reference: tag.to_owned(), commit: commit.to_owned() }, tree));
            }
        }
        let head = refs.iter().find(|r| r.name == HEAD);
        let commit = &head.ok_or_else(|| Error::BadResponse(format!("{repo} is empty")))?.commit;
        let tree = self.tree_at(repo, commit).await?;
        Ok((CachedRef { reference: HEAD.to_owned(), commit: commit.clone() }, tree))
    }

    async fn tree_at(&self, repo: &Repo, commit: &str) -> Result<Tree> {
        if repo.is_local() {
            return self.remotes.tree(repo, "").await;
        }
        if let Some(tree) = self.cache.tree(repo, commit) {
            return Ok(tree);
        }
        if self.offline {
            return Err(Error::Offline(format!("{repo}@{commit}")));
        }
        let tree = self.remotes.tree(repo, commit).await?;
        self.cache.put_tree(repo, &tree)?;
        Ok(tree)
    }

    /// Loads files, keyed by git hash, downloading only what the cache lacks.
    async fn fetch(
        &self,
        repo: &Repo,
        commit: &str,
        entries: &[&TreeEntry],
        on: &dyn Fn(Download),
    ) -> Result<HashMap<String, Arc<[u8]>>> {
        let mut found: HashMap<String, Arc<[u8]>> = HashMap::new();
        let mut missing = Vec::new();
        let mut seen = HashSet::new();
        for entry in entries.iter().filter(|entry| seen.insert(&entry.sha)) {
            match self.cache.blob(&entry.sha) {
                Some(bytes) => {
                    found.insert(entry.sha.clone(), bytes.into());
                }
                None if self.offline && !repo.is_local() => {
                    return Err(Error::Offline(format!("{repo}/{}", entry.path)));
                }
                None => missing.push(*entry),
            }
        }
        if !missing.is_empty() {
            on(Download::Needed(missing.len()));
        }
        let downloads = missing.into_iter().map(async |entry| {
            let _permit = self.downloads.acquire().await.expect("the semaphore is never closed");
            let bytes = self.remotes.blob(repo, commit, entry).await?;
            on(Download::Done);
            Ok::<_, Error>((entry.sha.clone(), bytes))
        });
        for (sha, bytes) in try_join_all(downloads).await? {
            if !repo.is_local() {
                self.cache.put_blob(&sha, &bytes)?;
            }
            found.insert(sha, bytes.into());
        }
        Ok(found)
    }

    /// Reads a skill's SKILL.md, for a preview.
    pub async fn skill_file(&self, snapshot: &Snapshot, skill: &Skill) -> Result<String> {
        let entry = snapshot.tree.entries.iter().find(|e| index::skill_dir(&e.path) == Some(skill.path.as_str()));
        let entry = entry.ok_or_else(|| Error::NotInstalled(skill.name.clone()))?;
        let files = self.fetch(&snapshot.repo, &snapshot.tree.commit, &[entry], &|_| {}).await?;
        Ok(String::from_utf8_lossy(&files[&entry.sha]).into_owned())
    }

    /// Gets several skills ready to install, in the order of `skills`. Ones from a folder become
    /// links to it, unless `copy` is set.
    pub async fn packages(
        &self,
        snapshot: &Snapshot,
        skills: &[&Skill],
        copy: bool,
        on: &dyn Fn(Download),
    ) -> Vec<Result<Package>> {
        if snapshot.repo.is_local() && !copy {
            let folder = |skill: &&Skill| Path::new(&snapshot.repo.path).join(&skill.path);
            return skills.iter().map(|skill| Ok(Package::link(folder(skill)))).collect();
        }
        self.copies(snapshot, skills, on).await
    }

    /// Downloads several skills at once.
    async fn copies(&self, snapshot: &Snapshot, skills: &[&Skill], on: &dyn Fn(Download)) -> Vec<Result<Package>> {
        join_all(skills.iter().map(|skill| self.package(&snapshot.repo, &snapshot.tree, &skill.name, &skill.path, on)))
            .await
    }

    /// Downloads skills exactly as they were at `commit`, given each one's name and path.
    pub async fn packages_at(
        &self,
        repo: &Repo,
        commit: &str,
        skills: &[(&str, &str)],
        on: &dyn Fn(Download),
    ) -> Result<Vec<Result<Package>>> {
        if !repo.is_local() && !is_commit(commit) {
            return Err(Error::RefNotFound { repo: repo.to_string(), reference: commit.to_owned() });
        }
        let tree = self.tree_at(repo, commit).await?;
        Ok(join_all(skills.iter().map(|(name, path)| self.package(repo, &tree, name, path, on))).await)
    }

    /// Downloads everything in a skill's directory.
    async fn package(
        &self,
        repo: &Repo,
        tree: &Tree,
        name: &str,
        path: &str,
        on: &dyn Fn(Download),
    ) -> Result<Package> {
        let refuse = |reason: String| Error::CannotInstall { name: name.to_owned(), reason };
        let commit = &tree.commit;
        let entries: HashMap<&str, &TreeEntry> = tree.entries.iter().map(|e| (e.path.as_str(), e)).collect();

        // Links are replaced by copies of what they point to, so a skill never depends on, or
        // reaches into, anything outside its own directory.
        let mut files: Vec<(String, &TreeEntry)> = Vec::new();
        let mut warnings = Vec::new();
        let mut queue = vec![(path.to_owned(), String::new(), 0)];
        while let Some((dir, into, depth)) = queue.pop() {
            let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
            for entry in &tree.entries {
                let Some(inside) = entry.path.strip_prefix(&prefix) else { continue };
                let destination = if into.is_empty() { inside.to_owned() } else { format!("{into}/{inside}") };
                match entry.kind {
                    EntryKind::Dir => {}
                    EntryKind::File | EntryKind::Exec => files.push((destination, entry)),
                    EntryKind::Submodule => warnings.push(format!("{}: skipped a git submodule", entry.path)),
                    EntryKind::Symlink => {
                        let blob = self.fetch(repo, commit, &[entry], on).await?;
                        let target = String::from_utf8_lossy(&blob[&entry.sha]).into_owned();
                        let parent = entry.path.rsplit_once('/').map_or("", |(parent, _)| parent);
                        let target = index::manifest::join(parent, &target);
                        match target.as_deref().and_then(|t| entries.get(t)) {
                            Some(e) if e.kind.is_file() => files.push((destination, e)),
                            // A link to a directory that contains it would never end.
                            Some(e)
                                if e.kind == EntryKind::Dir
                                    && depth < MAX_LINK_DEPTH
                                    && !entry.path.starts_with(&format!("{}/", e.path)) =>
                            {
                                queue.push((e.path.clone(), destination, depth + 1));
                            }
                            _ => warnings.push(format!("{}: skipped a link that leads nowhere usable", entry.path)),
                        }
                    }
                }
                if files.len() > MAX_FILES {
                    return Err(refuse(format!("it has more than {MAX_FILES} files")));
                }
            }
        }
        let too_large = || refuse(format!("it is larger than {} MB", MAX_BYTES / 1024 / 1024));
        if files.iter().map(|(_, e)| e.size as usize).sum::<usize>() > MAX_BYTES {
            return Err(too_large());
        }

        let wanted: Vec<_> = files.iter().map(|(_, entry)| *entry).collect();
        let blobs = self.fetch(repo, commit, &wanted, on).await?;
        // Not every service says how large files are.
        if files.iter().map(|(_, e)| blobs[&e.sha].len()).sum::<usize>() > MAX_BYTES {
            return Err(too_large());
        }
        let mut package = Package { warnings, ..Package::default() };
        for (path, entry) in files {
            let bytes = blobs[&entry.sha].clone();
            if bytes.starts_with(b"version https://git-lfs.github.com/spec/") {
                return Err(refuse(format!("{} is stored in Git LFS, which is not supported yet", entry.path)));
            }
            package.push(name, path, entry.kind == EntryKind::Exec, bytes)?;
        }
        Ok(package)
    }
}

impl Engine {
    /// The newest version of a repository, if it has any.
    pub async fn newest(&self, repo: &Repo) -> Result<Option<(String, String)>> {
        if self.offline {
            return Ok(None);
        }
        let refs = self.remotes.refs(repo, &["refs/tags/"]).await?;
        Ok(newest_version(&refs).map(|(tag, commit)| (tag.to_owned(), commit.to_owned())))
    }

    /// Reads one file of a repository, such as a list of skills. `None` if there is no such file.
    pub async fn file(&self, repo: &Repo, reference: Option<&str>, path: &str) -> Result<Option<Vec<u8>>> {
        let (_, tree, _) = self.find(repo, reference.or(Some(HEAD))).await?;
        let Some(entry) = tree.entries.iter().find(|entry| entry.path == path && entry.kind.is_file()) else {
            return Ok(None);
        };
        let files = self.fetch(repo, &tree.commit, &[entry], &|_| {}).await?;
        Ok(Some(files[&entry.sha].to_vec()))
    }

    pub fn is_offline(&self) -> bool {
        self.offline
    }

    /// Fails unless `reference` is a branch, tag or commit of `repo`.
    pub async fn check_reference(&self, repo: &Repo, reference: &str) -> Result<()> {
        if repo.is_local() || self.offline {
            return Err(Error::RefNotFound { repo: repo.to_string(), reference: reference.to_owned() });
        }
        self.find_named(repo, reference).await.map(|_| ())
    }

    /// Where downloads are kept.
    pub fn cache(&self) -> &Cache {
        &self.cache
    }
}

/// The tag with the highest version, such as `v1.2.3` or `1.2.3`. Pre-releases do not count.
fn newest_version(refs: &[RemoteRef]) -> Option<(&str, &str)> {
    let versions = refs.iter().filter_map(|r| {
        let tag = r.name.strip_prefix("refs/tags/")?;
        let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
        version.pre.is_empty().then_some((version, tag, r.commit.as_str()))
    });
    versions.max_by(|a, b| a.0.cmp(&b.0)).map(|(_, tag, commit)| (tag, commit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_highest_stable_version() {
        let refs = |tags: &[&str]| -> Vec<_> {
            tags.iter().map(|t| RemoteRef { name: format!("refs/tags/{t}"), commit: (*t).to_owned() }).collect()
        };
        let newest = |tags: &[&str]| newest_version(&refs(tags)).map(|(tag, _)| tag.to_owned());
        assert_eq!(newest(&["v1.9.0", "v1.10.0", "v2.0.0-rc.1", "v1", "nightly"]).as_deref(), Some("v1.10.0"));
        assert_eq!(newest(&["0.2.0", "v0.1.0"]).as_deref(), Some("0.2.0"));
        assert_eq!(newest(&["v1.0.0-beta", "pkg@3.0.0", "latest"]), None);
    }
}
