use std::{fmt::Write, fs, path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::Args;
use scil_core::{
    cosign::Signer,
    index::{SKILL_FILE, frontmatter},
    install::{self, AgentLink, State},
    lock::{LockEntry, Policy},
    scope::Scope,
};
use serde::Serialize;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct InfoArgs {
    /// The skill to describe
    #[arg(value_name = "SKILL")]
    skill: String,
    #[command(flatten)]
    scope: ScopeArgs,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    scope: Scope,
    path: PathBuf,
    state: State,
    description: Option<String>,
    links: Vec<AgentLink>,
    #[serde(flatten)]
    entry: LockEntry,
}

pub fn run(app: &App, args: &InfoArgs) -> Result<ExitCode> {
    let (location, entry) = args.scope.one(app, &args.skill)?;
    let path = location.skills_dir().join(&entry.name);
    let content = fs::read(path.join(SKILL_FILE)).unwrap_or_default();
    let report = Report {
        scope: location.scope,
        state: install::state(&location, &entry)?,
        description: frontmatter::parse(&content).description,
        links: install::agent_links(&location, &entry),
        path,
        entry,
    };
    if app.json {
        output::json(&report);
    } else {
        output::text(&output::clean(&render(&report)));
    }
    Ok(ExitCode::SUCCESS)
}

fn render(report: &Report) -> String {
    let entry = &report.entry;
    let mut out = format!("{}\n", entry.name);
    if let Some(description) = &report.description {
        let _ = writeln!(out, "{description}\n");
    }
    let mut line = |label: &str, value: &str| {
        if !value.is_empty() {
            let _ = writeln!(out, "{label:<10} {value}");
        }
    };
    line("source", &entry.source.id);
    line("path", &entry.source.path);
    line("name there", entry.original_name.as_deref().unwrap_or_default());
    let pinned = if entry.policy == Policy::Pin { ", pinned" } else { "" };
    line("version", &(output::version(&entry.reference, &entry.commit) + pinned));
    line("commit", &entry.commit);
    if let Some(previous) = &entry.previous {
        line("before", &output::version(&previous.reference, &previous.commit));
    }
    line(
        "state",
        match report.state {
            State::Installed => "installed",
            State::Linked => "linked to its folder",
            State::Changed => "changed since it was installed",
            State::Missing => "files missing",
            State::Broken => "linked to a folder that is gone",
        },
    );
    line("files", &report.path.display().to_string());
    line("installed", &entry.installed_at);
    line("agents", &entry.targets.join(", "));
    match &entry.signer {
        Some(Signer::Key { key }) => line("signed by", &format!("the owner of {key}")),
        Some(Signer::Identity { identity, issuer }) => line("signed by", &format!("{identity} ({issuer})")),
        None => {}
    }
    for (agent, copy) in &entry.own_copies {
        line("own copy", &format!("{} for {agent}", copy.path));
    }
    line("tags", &entry.tags.join(", "));
    for link in &report.links {
        let note = if link.works { "" } else { "  (missing or broken)" };
        line("link", &format!("{} for {}{note}", link.path.display(), link.agent));
    }
    out
}
