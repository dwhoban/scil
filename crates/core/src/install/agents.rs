use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

use serde::Deserialize;

use crate::{
    Error, Result,
    scope::{Location, SKILLS_DIR, Scope},
};

/// Used when no agent is named. It reads `.agents/skills`, as most agents do.
pub const DEFAULT: &str = "opencode";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub id: String,
    pub name: String,
    project: String,
    global: Option<String>,
    home_env: Option<String>,
    detect: Option<String>,
}

impl Agent {
    /// Where skills must be linked for this agent to see them, or `None` if it needs no links.
    pub fn link_dir(&self, location: &Location) -> Result<Option<PathBuf>> {
        let dir = match location.scope {
            Scope::Project => &self.project,
            Scope::Global => self.global.as_ref().ok_or_else(|| Error::ProjectOnly(self.name.clone()))?,
        };
        if dir == SKILLS_DIR {
            return Ok(None);
        }
        let moved = self.home_env.as_ref().filter(|_| location.scope == Scope::Global).and_then(std::env::var_os);
        Ok(Some(match moved.map(PathBuf::from).filter(|path| path.is_absolute()) {
            Some(path) => path.join("skills"),
            None => location.root.join(dir),
        }))
    }

    /// Whether the user has this agent. Only known for agents that need links in some scope.
    pub fn is_present(&self, home: &Path) -> bool {
        let moved = self.home_env.as_ref().and_then(std::env::var_os).is_some_and(|path| Path::new(&path).is_dir());
        moved || self.detect.as_ref().is_some_and(|path| home.join(path).exists())
    }
}

#[derive(Deserialize)]
struct Table {
    agent: Vec<Agent>,
}

static AGENTS: LazyLock<Vec<Agent>> =
    LazyLock::new(|| toml::from_str::<Table>(include_str!("agents.toml")).expect("agents.toml is valid").agent);

pub fn all() -> &'static [Agent] {
    &AGENTS
}

pub fn find(id: &str) -> Result<&'static Agent> {
    all().iter().find(|agent| agent.id == id).ok_or_else(|| Error::UnknownAgent {
        name: id.to_owned(),
        supported: all().iter().map(|a| a.id.as_str()).collect::<Vec<_>>().join(", "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sound() {
        assert!(all().len() > 60);
        assert!(all().is_sorted_by(|a, b| a.id < b.id), "sorted, without repeats");
        for agent in all() {
            for dir in agent.global.iter().chain([&agent.project]) {
                assert!(dir.ends_with("skills") && Path::new(dir).is_relative() && !dir.contains(".."), "{dir}");
            }
        }
        let project = Location { scope: Scope::Project, root: "/p".into() };
        let global = Location { scope: Scope::Global, root: "/h".into() };
        assert_eq!(find(DEFAULT).unwrap().link_dir(&project).unwrap(), None);
        assert_eq!(find("claude-code").unwrap().link_dir(&project).unwrap(), Some("/p/.claude/skills".into()));
        assert!(matches!(find("replit").unwrap().link_dir(&global), Err(Error::ProjectOnly(_))));
    }
}
