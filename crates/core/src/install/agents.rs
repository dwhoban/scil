use std::sync::LazyLock;

use serde::Deserialize;

use crate::{Error, Result};

#[derive(Debug, Deserialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub project: String,
    pub global: String,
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
