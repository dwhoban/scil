//! Claude Code plugins. Claude Code installs and updates them; scil links the skills they contain,
//! so that other agents can use them too.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use serde::Deserialize;
use tokio::{process::Command, sync::Mutex};

use crate::{
    Error, Result,
    scope::{Location, Scope},
    source::Repo,
};

/// Claude Code rewrites its settings for each change, so changes must not overlap.
static CHANGING: Mutex<()> = Mutex::const_new(());

/// An installed plugin.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    id: String,
    #[serde(default)]
    pub version: String,
    #[serde(rename = "installPath")]
    pub path: PathBuf,
    #[serde(default)]
    scope: String,
    /// The project it is for, if it is not for all of them.
    project_path: Option<PathBuf>,
}

impl Plugin {
    fn is_for_one_project(&self) -> bool {
        matches!(self.scope.as_str(), "project" | "local")
    }

    /// Whether Claude Code uses it in `dir`.
    fn covers(&self, dir: &Path) -> bool {
        !self.is_for_one_project() || self.project_path.as_ref().is_some_and(|project| dir.starts_with(real(project)))
    }
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_owned())
}

async fn all(repo: &Repo) -> Result<Vec<Plugin>> {
    let out = run(repo, &["list", "--json"]).await?;
    let plugins: Vec<serde_json::Value> =
        serde_json::from_slice(&out).map_err(|e| failed(repo, format!("could not read its list of plugins: {e}")))?;
    let id = repo.to_string();
    let known = plugins.into_iter().filter_map(|plugin| serde_json::from_value::<Plugin>(plugin).ok());
    Ok(known.filter(|plugin| plugin.id == id && plugin.path.is_dir()).collect())
}

/// Finds a plugin that Claude Code has installed: for this project, or else for all of them, or else
/// for any other.
pub async fn find(repo: &Repo) -> Result<Option<Plugin>> {
    let here = real(&std::env::current_dir().map_err(Error::io("."))?);
    let rank = |plugin: &Plugin| (!plugin.covers(&here), !plugin.is_for_one_project());
    Ok(all(repo).await?.into_iter().min_by_key(rank))
}

/// Has Claude Code install a plugin, unless it did so already. Returns whether it is new.
pub async fn install(repo: &Repo, location: &Location) -> Result<bool> {
    let _guard = CHANGING.lock().await;
    let root = real(&location.root);
    let enough = |plugin: &Plugin| match location.scope {
        Scope::Project => plugin.covers(&root),
        Scope::Global => !plugin.is_for_one_project(),
    };
    if all(repo).await?.iter().any(enough) {
        return Ok(false);
    }
    run(repo, &["install", &repo.to_string(), "--scope", scope(location)]).await?;
    Ok(true)
}

/// Has Claude Code update a plugin.
pub async fn update(repo: &Repo, location: &Location) -> Result<()> {
    let _guard = CHANGING.lock().await;
    let id = repo.to_string();
    let first = run(repo, &["update", &id, "--scope", scope(location)]).await;
    // The user may have installed it for the other scope.
    let other = if location.scope == Scope::Project { "user" } else { "project" };
    match first {
        Ok(_) => Ok(()),
        Err(error) => run(repo, &["update", &id, "--scope", other]).await.map(|_| ()).map_err(|_| error),
    }
}

fn scope(location: &Location) -> &'static str {
    if location.scope == Scope::Project { "project" } else { "user" }
}

fn failed(repo: &Repo, reason: String) -> Error {
    Error::Plugin { id: repo.to_string(), reason }
}

async fn run(repo: &Repo, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("claude");
    command.arg("plugin").args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = command.output().await.map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            failed(repo, "plugins need the `claude` command, which is not installed".into())
        }
        _ => failed(repo, error.to_string()),
    })?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let text = [output.stderr, output.stdout].concat();
    let text = String::from_utf8_lossy(&text);
    let line = text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("claude failed");
    Err(failed(repo, line.to_owned()))
}
