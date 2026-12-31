//! Puts skills on disk and records them in the lock file.

pub mod agents;
mod links;

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use walkdir::WalkDir;

use crate::{
    Error, Result, Snapshot,
    index::{SKILL_FILE, Skill},
    lock::{EntryType, LockEntry, LockFile, LockSource, Policy, Previous},
    scope::Location,
    source::Repo,
};
use agents::Agent;

/// A skill's files, ready to be written.
#[derive(Debug, Default)]
pub struct Package {
    /// Install a link to this folder instead of any files.
    pub(crate) link: Option<PathBuf>,
    pub(crate) files: Vec<PackageFile>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct PackageFile {
    path: String,
    executable: bool,
    bytes: Arc<[u8]>,
}

impl Package {
    pub(crate) fn link(folder: PathBuf) -> Self {
        Self { link: Some(folder), ..Self::default() }
    }

    /// Adds a file, refusing any path that could land outside the skill's directory.
    pub(crate) fn push(&mut self, skill: &str, path: String, executable: bool, bytes: Arc<[u8]>) -> Result<()> {
        let safe = !path.is_empty()
            && !path.contains(['\\', ':', '\0'])
            && path.split('/').all(|part| !part.is_empty() && !part.eq_ignore_ascii_case(".git"))
            && Path::new(&path).components().all(|c| matches!(c, Component::Normal(_)));
        if !safe {
            let reason = format!("it contains the unsafe path {path:?}");
            return Err(Error::CannotInstall { name: skill.to_owned(), reason });
        }
        self.files.push(PackageFile { path, executable, bytes });
        Ok(())
    }

    /// The files by path.
    pub fn contents(&self) -> BTreeMap<String, Vec<u8>> {
        self.files.iter().map(|file| (file.path.clone(), file.bytes.to_vec())).collect()
    }

    fn hash(&self) -> String {
        if self.link.is_some() {
            return String::new();
        }
        content_hash(self.contents())
    }

    /// Whether `target` holds exactly this already.
    fn is_at(&self, location: &Location, target: &Path) -> Result<bool> {
        let Ok(meta) = target.symlink_metadata() else { return Ok(false) };
        match &self.link {
            Some(folder) => Ok(links::leads_to(&location.skills_dir(), target, folder)),
            None => Ok(meta.is_dir() && installed_hash(target)? == self.hash()),
        }
    }

    /// Creates `dir` with the files in it, or as a link that will work from `parent`.
    fn create(&self, location: &Location, dir: &Path, parent: &Path) -> Result<()> {
        match &self.link {
            Some(folder) => links::symlink(&links::shortest(location, parent, folder), dir),
            None => {
                fs::create_dir(dir).map_err(Error::io(dir))?;
                self.write_to(dir)
            }
        }
    }

    fn write_to(&self, dir: &Path) -> Result<()> {
        for file in &self.files {
            let path = dir.join(&file.path);
            let parent = path.parent().expect("package paths are not empty");
            fs::create_dir_all(parent).map_err(Error::io(parent))?;
            // `create_new` catches names that differ only by case on file systems that ignore it.
            let mut out = fs::File::create_new(&path).map_err(Error::io(&path))?;
            io::Write::write_all(&mut out, &file.bytes).map_err(Error::io(&path))?;
            #[cfg(unix)]
            if file.executable {
                use std::os::unix::fs::PermissionsExt;
                let mode = out.metadata().map_err(Error::io(&path))?.permissions().mode();
                // Executable for whoever may read it.
                let mode = fs::Permissions::from_mode(mode | ((mode & 0o444) >> 2));
                out.set_permissions(mode).map_err(Error::io(&path))?;
            }
        }
        Ok(())
    }
}

/// Identifies a skill's contents: BLAKE3 over each path and file in path order, with lengths.
fn content_hash(files: BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = blake3::Hasher::new();
    for (path, bytes) in files {
        for part in [path.as_bytes(), &bytes] {
            hasher.update(&(part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
    }
    format!("blake3:{}", hasher.finalize().to_hex())
}

/// The hash of an installed skill, for spotting local changes.
pub fn installed_hash(dir: &Path) -> Result<String> {
    Ok(content_hash(installed_files(dir)?))
}

/// The files of an installed skill by path.
pub fn installed_files(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    for entry in WalkDir::new(dir) {
        let entry = entry.map_err(|e| {
            let path = e.path().unwrap_or(dir).to_owned();
            Error::io(path)(e.into_io_error().unwrap_or_else(|| io::Error::other("file system loop")))
        })?;
        if entry.file_type().is_dir() || entry.file_name() == ".DS_Store" {
            continue;
        }
        let relative = entry.path().strip_prefix(dir).expect("inside dir");
        let name = relative.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        let bytes = if entry.file_type().is_symlink() {
            let target = fs::read_link(entry.path()).map_err(Error::io(entry.path()))?;
            format!("link:{}", target.display()).into_bytes()
        } else {
            fs::read(entry.path()).map_err(Error::io(entry.path()))?
        };
        files.insert(name, bytes);
    }
    Ok(files)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Install,
    Update,
    /// The files are already in place.
    Keep,
}

#[derive(Debug)]
pub struct Installed {
    pub action: Action,
    pub path: PathBuf,
    /// Links made for agents that do not read `.agents/skills`.
    pub links: Vec<PathBuf>,
}

/// How an installed skill compares to its lock file entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Installed,
    /// A link to its folder.
    Linked,
    Changed,
    Missing,
    /// A link to a folder that has no skill any more.
    Broken,
}

pub fn state(location: &Location, entry: &LockEntry) -> Result<State> {
    let target = location.skills_dir().join(&entry.name);
    match fs::symlink_metadata(&target) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(State::Missing),
        Err(e) => Err(Error::io(&target)(e)),
        Ok(_) if entry.linked => {
            let folder = linked_folder(location, entry)?;
            Ok(if !links::leads_to(&location.skills_dir(), &target, &folder) {
                State::Changed
            } else if folder.join(SKILL_FILE).is_file() {
                State::Linked
            } else {
                State::Broken
            })
        }
        Ok(meta) if meta.is_dir() && installed_hash(&target)? == entry.content_hash => Ok(State::Installed),
        Ok(_) => Ok(State::Changed),
    }
}

/// The folder a linked skill leads to.
fn linked_folder(location: &Location, entry: &LockEntry) -> Result<PathBuf> {
    let folder = PathBuf::from(Repo::of(entry, location)?.path);
    // An empty path would add a slash at the end.
    Ok(if entry.source.path.is_empty() { folder } else { folder.join(&entry.source.path) })
}

/// What to say about a skill whose state is [`State::Broken`].
pub fn broken_link(location: &Location, entry: &LockEntry) -> Error {
    let link = location.skills_dir().join(&entry.name);
    linked_folder(location, entry).map_or_else(|e| e, |folder| Error::BrokenLink { link, folder })
}

/// The agents an entry is for. Skips any that only a newer scil knows.
fn entry_agents(entry: &LockEntry) -> Vec<&'static Agent> {
    entry.targets.iter().filter_map(|id| agents::find(id).ok()).collect()
}

/// How to install a skill.
#[derive(Debug, Clone, Copy)]
pub struct Options<'a> {
    pub agents: &'a [&'a Agent],
    pub state_dir: &'a Path,
    /// Make every check and decision, but change nothing.
    pub dry_run: bool,
    /// Discard local changes.
    pub force: bool,
    /// Take charge of files that something else installed.
    pub take_over: bool,
    /// Install it under another name.
    pub name: Option<&'a str>,
    pub tags: &'a [String],
}

impl<'a> Options<'a> {
    pub fn new(state_dir: &'a Path) -> Self {
        Self { agents: &[], state_dir, dry_run: false, force: false, take_over: false, name: None, tags: &[] }
    }
}

/// Installs one skill.
pub fn install(
    location: &Location,
    snapshot: &Snapshot,
    skill: &Skill,
    package: &Package,
    options: &Options<'_>,
) -> Result<Installed> {
    let Options { agents, state_dir, dry_run, .. } = *options;
    let name = options.name.unwrap_or(&skill.name);
    let lock_path = location.lock_path();
    let mut mutex;
    let _guard;
    if !dry_run {
        mutex = open_mutex(state_dir, &lock_path)?;
        _guard = mutex.write().map_err(Error::io(&lock_path))?;
    }

    let mut lock = LockFile::read(&lock_path)?;
    let target = location.skills_dir().join(name);
    let hash = package.hash();
    let previous = lock.skill(name);
    if let Some(entry) = previous
        && !snapshot.repo.is_source_of(entry, location)
    {
        return Err(Error::InstalledFromElsewhere { name: name.to_owned(), existing: entry.source.id.clone() });
    }
    let action = match (fs::symlink_metadata(&target), previous) {
        (Err(e), _) if e.kind() == io::ErrorKind::NotFound => Action::Install,
        (Err(e), _) => return Err(Error::io(&target)(e)),
        (Ok(_), previous) if (previous.is_some() || options.take_over) && package.is_at(location, &target)? => {
            Action::Keep
        }
        (Ok(_), Some(_)) if options.force => Action::Update,
        (Ok(_), None) if options.force && options.take_over => Action::Update,
        (Ok(_), None) if options.take_over => {
            return Err(Error::Differs { path: target, source_name: snapshot.repo.to_string() });
        }
        (Ok(_), Some(entry)) if state(location, entry)? != State::Changed => Action::Update,
        (Ok(meta), Some(entry)) if meta.is_dir() || entry.linked => return Err(Error::LocallyModified(target)),
        (Ok(_), _) => return Err(Error::NotOurs(target)),
    };
    let links = links::plan(location, name, agents)?;
    if dry_run {
        let links = links.into_iter().filter(|link| !link.exists).map(|link| link.path).collect();
        return Ok(Installed { action, path: target, links });
    }

    let mut targets: Vec<_> = previous.map(|e| e.targets.clone()).unwrap_or_default();
    targets.extend(agents.iter().map(|agent| agent.id.clone()));
    targets.sort();
    targets.dedup();
    let mut tags: Vec<_> = previous.map(|e| e.tags.clone()).unwrap_or_default();
    tags.extend(options.tags.iter().cloned());
    tags.sort();
    tags.dedup();
    let earlier = previous.and_then(|e| {
        let replaced = e.content_hash != hash && !e.commit.is_empty();
        if replaced { Some(version_of(e)) } else { e.previous.clone() }
    });
    let installed_at = previous.filter(|_| action == Action::Keep).map(|e| e.installed_at.clone());
    let now = || jiff::Timestamp::from_second(jiff::Timestamp::now().as_second()).expect("now is in range").to_string();
    let entry = LockEntry {
        kind: EntryType::Skill,
        name: name.to_owned(),
        original_name: (name != skill.name).then(|| skill.name.clone()),
        tags,
        previous: earlier,
        group: snapshot.index.skills().find(|(_, s)| s.path == skill.path).map(|(group, _)| group.name.clone()),
        source: LockSource {
            kind: snapshot.repo.kind.as_str().into(),
            id: snapshot.repo.id(location),
            path: skill.path.clone(),
        },
        reference: snapshot.reference.clone(),
        commit: snapshot.tree.commit.clone(),
        policy: if snapshot.pinned { Policy::Pin } else { Policy::Auto },
        content_hash: hash,
        targets,
        installed_at: installed_at.unwrap_or_else(now),
        linked: package.link.is_some(),
        other: previous.map(|e| e.other.clone()).unwrap_or_default(),
    };
    lock.upsert(entry);

    let mut made = Vec::new();
    let mut commit = || {
        made = links::create(&links)?;
        lock.write(&lock_path).inspect_err(|_| links::undo(&made))
    };
    if action == Action::Keep {
        commit()?;
    } else {
        replace_dir(location, &target, package, commit)?;
    }
    Ok(Installed { action, path: target, links: made })
}

fn version_of(entry: &LockEntry) -> Previous {
    Previous {
        reference: entry.reference.clone(),
        commit: entry.commit.clone(),
        path: entry.source.path.clone(),
        content_hash: entry.content_hash.clone(),
    }
}

/// Like [`install`], for a skill that is already installed. If its files would not change, neither
/// does the lock file, so checking for updates leaves nothing to commit.
pub fn update(
    location: &Location,
    snapshot: &Snapshot,
    skill: &Skill,
    package: &Package,
    options: &Options<'_>,
) -> Result<Installed> {
    let checked = install(location, snapshot, skill, package, &Options { dry_run: true, ..*options })?;
    let lock = LockFile::read(&location.lock_path())?;
    let recorded =
        lock.skill(options.name.unwrap_or(&skill.name)).is_some_and(|entry| entry.content_hash == package.hash());
    if options.dry_run || (checked.action == Action::Keep && recorded) {
        return Ok(checked);
    }
    install(location, snapshot, skill, package, options)
}

/// Puts back a skill, and its links, exactly as the lock file records it. `package` is only needed
/// if the files are missing, or changed and `force` is set. A dry run never needs it.
pub fn restore(
    location: &Location,
    name: &str,
    package: Option<&Package>,
    state_dir: &Path,
    force: bool,
    dry_run: bool,
) -> Result<Installed> {
    let lock_path = location.lock_path();
    let mut mutex;
    let _guard;
    if !dry_run {
        mutex = open_mutex(state_dir, &lock_path)?;
        _guard = mutex.write().map_err(Error::io(&lock_path))?;
    }
    let lock = LockFile::read(&lock_path)?;
    let entry = lock.skill(name).ok_or_else(|| Error::NotInstalled(name.to_owned()))?;
    let path = location.skills_dir().join(name);
    let action = match state(location, entry)? {
        State::Installed | State::Linked => Action::Keep,
        State::Broken => return Err(broken_link(location, entry)),
        State::Missing => Action::Install,
        State::Changed if force => Action::Update,
        State::Changed => return Err(Error::LocallyModified(path)),
    };
    let links = links::plan(location, name, &entry_agents(entry))?;
    if dry_run {
        let links = links.into_iter().filter(|link| !link.exists).map(|link| link.path).collect();
        return Ok(Installed { action, path, links });
    }
    let mut made = Vec::new();
    let mut commit = || {
        made = links::create(&links)?;
        Ok(())
    };
    if action == Action::Keep {
        commit()?;
    } else {
        let link;
        let package = if entry.linked {
            link = Package::link(linked_folder(location, entry)?);
            if !link.link.as_ref().is_some_and(|folder| folder.join(SKILL_FILE).is_file()) {
                return Err(broken_link(location, entry));
            }
            Some(&link)
        } else {
            package.filter(|package| package.link.is_none() && package.hash() == entry.content_hash)
        };
        replace_dir(location, &path, package.ok_or_else(|| Error::LockMismatch(name.to_owned()))?, commit)?;
    }
    Ok(Installed { action, path, links: made })
}

/// Swaps a skill with the version it had before its last update. Doing it twice changes nothing.
/// `package` holds that version's files; a dry run does not need it.
pub fn roll_back(
    location: &Location,
    name: &str,
    package: Option<&Package>,
    options: &Options<'_>,
) -> Result<Previous> {
    let lock_path = location.lock_path();
    let mut mutex;
    let _guard;
    if !options.dry_run {
        mutex = open_mutex(options.state_dir, &lock_path)?;
        _guard = mutex.write().map_err(Error::io(&lock_path))?;
    }
    let mut lock = LockFile::read(&lock_path)?;
    let entry = lock.skill_mut(name).ok_or_else(|| Error::NotInstalled(name.to_owned()))?;
    let earlier = entry.previous.clone().ok_or_else(|| Error::NoPrevious(name.to_owned()))?;
    let target = location.skills_dir().join(name);
    if state(location, entry)? == State::Changed && !options.force {
        return Err(Error::LocallyModified(target));
    }
    if options.dry_run {
        return Ok(earlier);
    }
    let package = package.filter(|package| package.link.is_none() && package.hash() == earlier.content_hash);
    let package = package.ok_or_else(|| Error::LockMismatch(name.to_owned()))?;
    entry.previous = Some(version_of(entry));
    entry.reference = earlier.reference.clone();
    entry.commit = earlier.commit.clone();
    entry.source.path = earlier.path.clone();
    entry.content_hash = earlier.content_hash.clone();
    replace_dir(location, &target, package, || lock.write(&lock_path))?;
    Ok(earlier)
}

/// Changes what the lock file says about one skill, and nothing else.
pub fn edit(location: &Location, name: &str, state_dir: &Path, change: impl FnOnce(&mut LockEntry)) -> Result<()> {
    let lock_path = location.lock_path();
    let mut mutex = open_mutex(state_dir, &lock_path)?;
    let _guard = mutex.write().map_err(Error::io(&lock_path))?;
    let mut lock = LockFile::read(&lock_path)?;
    let entry = lock.skill_mut(name).ok_or_else(|| Error::NotInstalled(name.to_owned()))?;
    let before = entry.clone();
    change(entry);
    if *entry == before { Ok(()) } else { lock.write(&lock_path) }
}

/// Links an installed skill for more agents. Returns the links that were missing.
pub fn link(
    location: &Location,
    name: &str,
    agents: &[&Agent],
    state_dir: &Path,
    dry_run: bool,
) -> Result<Vec<PathBuf>> {
    let planned = links::plan(location, name, agents)?;
    if dry_run {
        return Ok(planned.into_iter().filter(|link| !link.exists).map(|link| link.path).collect());
    }
    let made = links::create(&planned)?;
    let add = |entry: &mut LockEntry| {
        entry.targets.extend(agents.iter().map(|agent| agent.id.clone()));
        entry.targets.sort();
        entry.targets.dedup();
    };
    edit(location, name, state_dir, add).inspect_err(|_| links::undo(&made))?;
    Ok(made)
}

/// Takes an installed skill away from some agents, but keeps it for the others.
pub fn unlink(
    location: &Location,
    name: &str,
    agents: &[&Agent],
    state_dir: &Path,
    dry_run: bool,
) -> Result<Vec<PathBuf>> {
    for agent in agents {
        if agent.link_dir(location)?.is_none() {
            return Err(Error::NeedsNoLink(agent.name.clone()));
        }
    }
    let lock = LockFile::read(&location.lock_path())?;
    let entry = lock.skill(name).ok_or_else(|| Error::NotInstalled(name.to_owned()))?;
    let going = |id: &String| agents.iter().any(|agent| agent.id == *id);
    let mut staying = entry.clone();
    staying.targets.retain(|id| !going(id));
    // Some agents share a directory, and so a link.
    let kept: Vec<_> =
        links::all(location, name, &entry_agents(&staying)).into_iter().map(|(_, link)| link.path).collect();
    let links = links::all(location, name, agents).into_iter().map(|(_, link)| link);
    let mut paths: Vec<_> = links.filter(|link| link.exists && !kept.contains(&link.path)).map(|l| l.path).collect();
    paths.sort();
    paths.dedup();
    if !dry_run {
        edit(location, name, state_dir, |entry| entry.targets.retain(|id| !going(id)))?;
        for path in &paths {
            links::delete(path).map_err(Error::io(path))?;
        }
    }
    Ok(paths)
}

/// A link that should exist for an agent.
#[derive(Debug, Clone, Serialize)]
pub struct AgentLink {
    pub agent: String,
    pub path: PathBuf,
    /// It leads to the skill.
    pub works: bool,
}

/// The links an installed skill should have.
pub fn agent_links(location: &Location, entry: &LockEntry) -> Vec<AgentLink> {
    let links = links::all(location, &entry.name, &entry_agents(entry));
    let link = |(agent, link): (&Agent, links::Link)| AgentLink {
        agent: agent.id.clone(),
        path: link.path,
        works: link.exists,
    };
    links.into_iter().map(link).collect()
}

/// Agents that have a link to a skill, whether or not the lock file knows.
pub fn linked_agents(location: &Location, name: &str) -> Vec<&'static Agent> {
    let all: Vec<_> = agents::all().iter().collect();
    links::all(location, name, &all).into_iter().filter(|(_, link)| link.exists).map(|(agent, _)| agent).collect()
}

#[derive(Debug)]
pub struct Removed {
    pub path: PathBuf,
    /// Someone had already deleted the files, so only the lock file entry was left.
    pub was_missing: bool,
}

/// Removes one skill and its lock file entry. Local changes are only discarded with `force`.
pub fn remove(location: &Location, name: &str, state_dir: &Path, force: bool, dry_run: bool) -> Result<Removed> {
    let lock_path = location.lock_path();
    let mut mutex;
    let _guard;
    if !dry_run {
        mutex = open_mutex(state_dir, &lock_path)?;
        _guard = mutex.write().map_err(Error::io(&lock_path))?;
    }

    let mut lock = LockFile::read(&lock_path)?;
    let entry = lock.skill(name).ok_or_else(|| Error::NotInstalled(name.to_owned()))?;
    let target = location.skills_dir().join(name);
    let state = state(location, entry)?;
    if state == State::Changed && !force {
        return Err(Error::LocallyModified(target));
    }
    let was_missing = state == State::Missing;
    let agents = entry_agents(entry);
    if !dry_run {
        lock.remove_skill(name);
        if was_missing {
            lock.write(&lock_path)?;
        } else {
            remove_dir(&target, || lock.write(&lock_path))?;
        }
        links::remove(location, name, &agents)?;
    }
    Ok(Removed { path: target, was_missing })
}

/// Moves the files aside, then runs `commit`. If that fails, they are put back.
fn remove_dir(target: &Path, commit: impl FnOnce() -> Result<()>) -> Result<()> {
    let parent = target.parent().expect("skills live in a directory");
    let staging = tempfile::Builder::new().prefix(".scil-").tempdir_in(parent).map_err(Error::io(parent))?;
    let old = staging.path().join("old");
    fs::rename(target, &old).map_err(Error::io(target))?;
    let result = commit();
    if result.is_err()
        && let Err(error) = fs::rename(&old, target)
    {
        // Never let the clean-up below delete the only copy.
        let _ = staging.keep();
        return Err(Error::io(&old)(error));
    }
    result
}

/// Swaps in the new files, then runs `commit`. If either fails, the old files are put back.
fn replace_dir(
    location: &Location,
    target: &Path,
    package: &Package,
    commit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let parent = target.parent().expect("skills live in a directory");
    fs::create_dir_all(parent).map_err(Error::io(parent))?;
    let staging = tempfile::Builder::new().prefix(".scil-").tempdir_in(parent).map_err(Error::io(parent))?;
    let (new, old) = (staging.path().join("new"), staging.path().join("old"));
    package.create(location, &new, parent)?;

    let had_old = match fs::rename(target, &old) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(Error::io(target)(e)),
    };
    let result = fs::rename(&new, target).map_err(Error::io(target)).and_then(|()| commit());
    if result.is_err() {
        let discarded = staging.path().join("failed");
        let _ = fs::rename(target, discarded);
        if had_old && let Err(error) = fs::rename(&old, target) {
            // Never let the clean-up below delete the only copy.
            let _ = staging.keep();
            return Err(Error::io(&old)(error));
        }
    }
    result
}

/// Keeps two scil processes from changing one lock file at once. The mutex lives outside the
/// project so it never gets committed.
fn open_mutex(state_dir: &Path, lock_path: &Path) -> Result<fd_lock::RwLock<fs::File>> {
    let dir = state_dir.join("locks");
    fs::create_dir_all(&dir).map_err(Error::io(&dir))?;
    let key = blake3::hash(lock_path.as_os_str().as_encoded_bytes()).to_hex();
    let path = dir.join(format!("{key}.lock"));
    let file = fs::File::options().create(true).truncate(false).write(true).open(&path).map_err(Error::io(&path))?;
    Ok(fd_lock::RwLock::new(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(files: &[(&str, &str)]) -> Package {
        let mut package = Package::default();
        for (path, content) in files {
            package.push("x", (*path).into(), false, content.as_bytes().into()).unwrap();
        }
        package
    }

    #[test]
    fn refuses_unsafe_paths() {
        for path in ["", "/a", "../a", "a/../b", "a//b", "./a", "a\\b", "C:a", ".git/config", "a/.GIT/x"] {
            assert!(Package::default().push("x", path.into(), false, [].into()).is_err(), "{path:?}");
        }
    }

    #[test]
    fn hashes_match_what_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let package = package(&[("SKILL.md", "a"), ("docs/b.md", "b")]);
        package.write_to(dir.path()).unwrap();
        fs::write(dir.path().join(".DS_Store"), "x").unwrap();
        assert_eq!(installed_hash(dir.path()).unwrap(), package.hash());
        fs::write(dir.path().join("docs/b.md"), "changed").unwrap();
        assert_ne!(installed_hash(dir.path()).unwrap(), package.hash());
    }

    #[test]
    fn keeps_a_removed_skill_when_the_lock_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("x");
        let place = Location { scope: crate::scope::Scope::Project, root: dir.path().to_owned() };
        replace_dir(&place, &target, &package(&[("SKILL.md", "old")]), || Ok(())).unwrap();
        assert!(remove_dir(&target, || Err(Error::NoHome)).is_err());
        assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), "old");
        remove_dir(&target, || Ok(())).unwrap();
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn puts_old_files_back_when_the_lock_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("x");
        let place = Location { scope: crate::scope::Scope::Project, root: dir.path().to_owned() };
        replace_dir(&place, &target, &package(&[("SKILL.md", "old")]), || Ok(())).unwrap();
        let failed = replace_dir(&place, &target, &package(&[("SKILL.md", "new")]), || Err(Error::NoHome));
        assert!(failed.is_err());
        assert_eq!(fs::read_to_string(target.join("SKILL.md")).unwrap(), "old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no staging directory is left");
    }
}
