//! Works out which scope a command is about, and which installed skills it means.

use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use scil_core::{
    lock::{LockEntry, LockFile},
    scope::{Location, Scope},
};

use crate::{App, prompt};

#[derive(Args)]
pub struct ScopeArgs {
    /// This project's skills, or the ones for all projects
    #[arg(short, long, env = "SCIL_SCOPE")]
    scope: Option<ScopeArg>,
    /// Short for --scope global
    #[arg(short, long)]
    global: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    Project,
    Global,
}

impl ScopeArgs {
    /// The scope the user named. The flag wins over `SCIL_SCOPE`.
    pub fn named(&self) -> Option<Scope> {
        match self.scope {
            _ if self.global => Some(Scope::Global),
            Some(ScopeArg::Global) => Some(Scope::Global),
            Some(ScopeArg::Project) => Some(Scope::Project),
            None => None,
        }
    }

    /// The places to look in: the named scope, or both.
    pub fn places(&self, app: &App) -> Result<Vec<Location>> {
        let (project, global) = locations(app)?;
        Ok(match self.named() {
            Some(Scope::Project) => vec![project],
            Some(Scope::Global) => vec![global],
            // In the home directory both are the same place.
            None if project.root == global.root => vec![global],
            None => vec![project, global],
        })
    }

    /// Finds the installed skills that `selectors` name, or all of them if there are none, and the
    /// scope they are in. If both scopes have them, asks `question` or fails; without a question,
    /// the project wins.
    pub fn installed(
        &self,
        app: &App,
        selectors: &[String],
        question: Option<&str>,
    ) -> Result<(Location, Vec<LockEntry>)> {
        let places = self.places(app)?;
        let mut found = Vec::new();
        let mut unknown = None;
        for place in places {
            let lock = LockFile::read(&place.lock_path())?;
            match select(&lock, selectors) {
                Ok(entries) if entries.is_empty() => {}
                Ok(entries) => found.push((place, entries)),
                Err(selector) => unknown = unknown.or(Some(selector)),
            }
        }
        match (found.len(), unknown) {
            (0, Some(selector)) => bail!("`{selector}` is not installed"),
            (0, None) => bail!("no skills are installed"),
            (1, _) => Ok(found.remove(0)),
            _ if question.is_none() => Ok(found.remove(0)),
            _ if app.interactive() => {
                let question = question.unwrap_or_default();
                let (global, project) = (found.pop().expect("two places"), found.pop().expect("two places"));
                let chosen = prompt::scope(question, project.0.clone(), global.0.clone(), Scope::Project)?;
                Ok(if chosen.scope == Scope::Project { project } else { global })
            }
            _ => bail!("installed both for this project and globally; choose with --scope"),
        }
    }
}

/// The project and global locations.
pub fn locations(app: &App) -> Result<(Location, Location)> {
    let cwd = std::env::current_dir().context("could not read the current directory")?;
    let home = &app.paths.home;
    // Compare real paths, so a symlinked home is still recognized.
    let (cwd, home) = (cwd.canonicalize().unwrap_or(cwd), home.canonicalize().unwrap_or_else(|_| home.clone()));
    Ok((Location::project(&cwd, &home), Location::global(&home)))
}

/// A selector is a skill's name, or `owner/repo` for everything from there. Fails with the first
/// one that matches nothing.
fn select<'s>(lock: &LockFile, selectors: &'s [String]) -> Result<Vec<LockEntry>, &'s str> {
    let matches = |entry: &LockEntry, selector: &str| {
        entry.name == selector || (selector.contains('/') && entry.source.id.eq_ignore_ascii_case(selector))
    };
    if let Some(unknown) = selectors.iter().find(|s| !lock.skills().any(|entry| matches(entry, s))) {
        return Err(unknown);
    }
    let wanted = |entry: &&LockEntry| selectors.is_empty() || selectors.iter().any(|s| matches(entry, s));
    Ok(lock.skills().filter(wanted).cloned().collect())
}
