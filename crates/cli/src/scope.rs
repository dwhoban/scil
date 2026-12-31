//! Works out which scope a command is about, and which installed skills it means.

use anyhow::{Result, bail};
use clap::{Args, ValueEnum};
use scil_core::{
    lock::{LockEntry, LockFile},
    scope::{Location, Scope, default_scope, locations},
    source::SourceSpec,
};

use crate::{App, prompt};

#[derive(Args, Clone)]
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
        let (project, global) = locations(&app.paths.home)?;
        Ok(match self.named() {
            Some(Scope::Project) => vec![project],
            Some(Scope::Global) => vec![global],
            // In the home directory both are the same place.
            None if project.root == global.root => vec![global],
            None => vec![project, global],
        })
    }

    /// Where to install new skills: the named scope, or the one the user picks.
    pub fn target(&self, app: &App, yes: bool) -> Result<Location> {
        let (project, global) = locations(&app.paths.home)?;
        let default = default_scope(&project, &global);
        let scope = match self.named() {
            Some(scope) => scope,
            None if app.interactive() && !yes => {
                return prompt::scope("Install for this project or globally?", project, global, default);
            }
            None => default,
        };
        if scope == Scope::Project && project.root == global.root {
            bail!("your home directory is the global scope; use --global");
        }
        Ok(if scope == Scope::Project { project } else { global })
    }

    /// Finds the one installed skill called `name`. The project wins.
    pub fn one(&self, app: &App, name: &str) -> Result<(Location, LockEntry)> {
        let mut all = Vec::new();
        for place in self.places(app)? {
            let lock = LockFile::read(&place.lock_path())?;
            if let Some(entry) = lock.skill(name) {
                return Ok((place, entry.clone()));
            }
            all.extend(lock.skills().map(|entry| entry.name.clone()));
        }
        let near = all.iter().find(|other| other.contains(name) || name.contains(other.as_str()));
        let hint = near.map(|near| format!("; did you mean {near}?")).unwrap_or_default();
        bail!("`{name}` is not installed{hint}")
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
            match select(&place, &lock, selectors) {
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

/// A selector is a skill's name, `tag:` and a tag, or a source for everything from there. Fails with the first
/// one that matches nothing.
fn select<'s>(location: &Location, lock: &LockFile, selectors: &'s [String]) -> Result<Vec<LockEntry>, &'s str> {
    let is_from = |entry: &LockEntry, selector: &str| {
        let source = selector.parse::<SourceSpec>();
        source.is_ok_and(|source| source.skill.is_none() && source.repo.is_source_of(entry, location))
    };
    let has_tag = |entry: &LockEntry, selector: &str| {
        selector.strip_prefix("tag:").is_some_and(|tag| entry.tags.iter().any(|t| t == tag))
    };
    let matches = |entry: &LockEntry, selector: &str| {
        entry.name == selector || has_tag(entry, selector) || is_from(entry, selector)
    };
    if let Some(unknown) = selectors.iter().find(|s| !lock.skills().any(|entry| matches(entry, s))) {
        return Err(unknown);
    }
    let wanted = |entry: &&LockEntry| selectors.is_empty() || selectors.iter().any(|s| matches(entry, s));
    Ok(lock.skills().filter(wanted).cloned().collect())
}
