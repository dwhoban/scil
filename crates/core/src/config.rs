//! The user's settings, from `~/.config/scil/config.toml`. They are read once.

use std::{path::PathBuf, sync::LazyLock};

use etcetera::base_strategy::{BaseStrategy, Xdg};
use serde::Deserialize;

use crate::{Error, Result, install::agents::Agent, source, store::files::read_optional};

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// GitLab servers besides gitlab.com.
    pub gitlab: Vec<GitLabServer>,
    /// Agents besides the ones scil knows. One with the same id replaces the built-in one.
    pub agent: Vec<Agent>,
    /// Where `scil search` looks.
    pub catalogue: Option<Catalogue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalogue {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitLabServer {
    /// As it appears in URLs, such as `gitlab.example.com`.
    pub host: String,
    /// The variable that holds the token. Tokens themselves never belong in the file.
    pub token_env: Option<String>,
    /// Where the server is, if not at `https://<host>`.
    pub url: Option<String>,
}

static CONFIG: LazyLock<Result<Config, (PathBuf, String)>> = LazyLock::new(read);

/// The settings, or the defaults if they cannot be read. [`check`] tells which.
pub fn get() -> &'static Config {
    static DEFAULT: LazyLock<Config> = LazyLock::new(Config::default);
    CONFIG.as_ref().unwrap_or(&DEFAULT)
}

pub fn check() -> Result<()> {
    match &*CONFIG {
        Ok(_) => Ok(()),
        Err((path, reason)) => Err(Error::BadConfig { path: path.clone(), reason: reason.clone() }),
    }
}

fn path() -> Option<PathBuf> {
    match std::env::var_os("SCIL_CONFIG").filter(|path| !path.is_empty()) {
        Some(path) => Some(path.into()),
        None => Some(Xdg::new().ok()?.config_dir().join("scil/config.toml")),
    }
}

fn read() -> Result<Config, (PathBuf, String)> {
    let Some(path) = path() else { return Ok(Config::default()) };
    let bad = |reason: String| (path.clone(), reason);
    let Some(bytes) = read_optional(&path).map_err(|e| bad(e.to_string()))? else { return Ok(Config::default()) };
    parse(&String::from_utf8_lossy(&bytes)).map_err(bad)
}

fn parse(text: &str) -> Result<Config, String> {
    let config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
    if let Some(server) = config.gitlab.iter().find(|server| !source::is_host(&server.host)) {
        return Err(format!("{:?} is not a host name, such as gitlab.example.com", server.host));
    }
    for agent in &config.agent {
        agent.check()?;
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_servers_and_reports_mistakes() {
        let config = parse("[[gitlab]]\nhost = \"git.example.com:8443\"\ntoken_env = \"WORK\"").unwrap();
        assert_eq!(config.gitlab[0].token_env.as_deref(), Some("WORK"));
        assert_eq!(parse("").unwrap(), Config::default());
        for bad in [
            "[[gitlab]]\nhost = \"https://x.com\"",
            "[[gitlab]]\nhost = \"x.com\"\ntoken = \"secret\"",
            "nope = 1",
            "[[agent]]\nid = \"x\"\nname = \"X\"\nproject = \"../x\"",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
