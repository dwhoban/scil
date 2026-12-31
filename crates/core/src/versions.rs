//! Moves installed skills between versions, and compares them.

use crate::{
    Engine, Error, Result, diff,
    install::{self, Options},
    lock::{LockEntry, Policy},
    scope::Location,
    source::Repo,
    text, update,
};

/// Brings back the version before the last update. Returns the change, such as `v1.1.0 → v1.0.0`.
pub async fn roll_back(
    engine: &Engine,
    location: &Location,
    entry: &LockEntry,
    options: &Options<'_>,
) -> Result<String> {
    let earlier = entry.previous.as_ref().ok_or_else(|| Error::NoPrevious(entry.name.clone()))?;
    let package = if options.dry_run {
        None
    } else {
        let wanted = [(entry.name.as_str(), earlier.path.as_str())];
        let repo = Repo::of(entry, location)?;
        let mut package = engine.packages_at(&repo, &earlier.commit, &wanted, &|_| {}).await?.remove(0)?;
        let own = &earlier.own_copies;
        engine.add_recorded_copies(&repo, &earlier.commit, &entry.name, own, &mut package).await?;
        Some(package)
    };
    let now = install::roll_back(location, &entry.name, package.as_ref(), options)?;
    let from = text::version(&entry.reference, &entry.commit);
    Ok(format!("{from} → {}", text::version(&now.reference, &now.commit)))
}

/// Compares the installed files with the newest version, or with the one before the last update.
/// Returns the changes, which are empty if there are none, and the other version.
pub async fn compare(
    engine: &Engine,
    location: &Location,
    entry: &LockEntry,
    previous: bool,
) -> Result<(String, String)> {
    let refuse = |reason: &str| Error::CannotCompare { name: entry.name.clone(), reason: reason.to_owned() };
    if entry.linked {
        return Err(refuse("it is only a link"));
    }
    let (package, version) = if previous {
        let earlier = entry.previous.as_ref().ok_or_else(|| Error::NoPrevious(entry.name.clone()))?;
        let wanted = [(entry.name.as_str(), earlier.path.as_str())];
        let repo = Repo::of(entry, location)?;
        let mut package = engine.packages_at(&repo, &earlier.commit, &wanted, &|_| {}).await?.remove(0)?;
        let own = &earlier.own_copies;
        engine.add_recorded_copies(&repo, &earlier.commit, &entry.name, own, &mut package).await?;
        (package, text::version(&earlier.reference, &earlier.commit))
    } else {
        let snapshot = update::open(engine, location, entry).await?;
        let version = text::version(&snapshot.reference, &snapshot.tree.commit);
        let skill = update::locate(&snapshot, entry)
            .ok_or_else(|| refuse(&format!("{} ({version}) no longer has it", snapshot.repo)))?;
        let mut package = engine.packages(&snapshot, &[skill], true, &|_| {}).await.remove(0)?;
        let options = Options { name: Some(&entry.name), ..Options::new(std::path::Path::new("")) };
        engine.add_own_copies(&snapshot, skill, &mut package, location, &options, &|_| {}).await?;
        (package, version)
    };
    let installed = install::all_files(location, entry)?;
    Ok((diff::unified(&installed, &package.all_contents()), version))
}

/// Keeps a skill at the version it has. Returns that version.
pub fn pin(location: &Location, entry: &LockEntry, state_dir: &std::path::Path) -> Result<String> {
    if entry.commit.is_empty() {
        let reason = "only skills from a repository or registry have versions".to_owned();
        return Err(Error::CannotPin { name: entry.name.clone(), reason });
    }
    // Version tags stay readable; anything else may move, so use the commit.
    let to = if text::is_version(&entry.reference) { &entry.reference } else { &entry.commit };
    install::edit(location, &entry.name, state_dir, |entry| {
        entry.policy = Policy::Pin;
        entry.reference = to.clone();
    })?;
    Ok(text::version(to, &entry.commit))
}

/// Lets a skill follow new versions, or a branch or tag.
pub async fn unpin(
    engine: &Engine,
    location: &Location,
    entry: &LockEntry,
    reference: Option<&str>,
    state_dir: &std::path::Path,
) -> Result<()> {
    if let Some(reference) = reference {
        engine.check_reference(&Repo::of(entry, location)?, reference).await?;
    }
    install::edit(location, &entry.name, state_dir, |entry| match reference {
        Some(reference) => {
            entry.policy = Policy::Pin;
            entry.reference = reference.to_owned();
        }
        None => entry.policy = Policy::Auto,
    })
}
