use std::{path::PathBuf, process::ExitCode};

use anyhow::{Result, bail};
use clap::Args;
use scil_core::{
    Snapshot,
    index::{self, Skill},
    install::{
        self, Action, Options,
        agents::{self, Agent},
    },
    scope::{Location, Scope, default_scope, locations},
    source::SourceSpec,
};
use serde::Serialize;

use crate::{App, output, prompt, scope::ScopeArgs};

#[derive(Args)]
pub struct AddArgs {
    /// owner/repo#skill, owner/repo@ref#skill, gitlab.com/group/repo#skill, a URL, or a folder such as
    /// ./skills#name. Name a copy by its path: owner/repo#skills/name
    source: SourceSpec,
    /// Another skill to install from the same repository (repeatable)
    #[arg(short = 'k', long = "skill", value_name = "NAME")]
    skills: Vec<String>,
    /// Install every skill, taking the suggested copy where there are several
    #[arg(long, conflicts_with = "skills")]
    all: bool,
    /// Install the skill under another name
    #[arg(long = "as", value_name = "NAME")]
    rename: Option<String>,
    /// Label the skills, to use later as tag:NAME (repeatable)
    #[arg(short, long = "tag", value_name = "NAME", value_delimiter = ',')]
    tags: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Agent to install for, such as claude-code (repeatable). Most agents need no more than the default
    #[arg(short, long = "agent", env = "SCIL_AGENT", value_delimiter = ',')]
    agents: Vec<String>,
    /// Accept the defaults instead of asking
    #[arg(short, long)]
    yes: bool,
    /// Copy skills from a folder, instead of linking to it so that edits show at once
    #[arg(long)]
    copy: bool,
    /// Show what would change without changing it
    #[arg(long)]
    dry_run: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    source: String,
    #[serde(rename = "ref")]
    reference: String,
    commit: String,
    scope: Scope,
    lock_file: PathBuf,
    dry_run: bool,
    skills: Vec<Outcome>,
    warnings: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Outcome {
    name: String,
    source_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<Action>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    /// Links made for agents that do not read `.agents/skills`.
    links: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub async fn run(app: &App, args: &AddArgs) -> Result<ExitCode> {
    let named = args.agents.iter().map(|id| agents::find(id)).collect::<Result<Vec<&Agent>, _>>()?;
    let snapshot = output::open(app, &args.source, &|_| {}).await?;
    let skills = choose(app, args, &snapshot)?;
    if let Some(name) = &args.rename {
        if index::slug(name).as_ref() != Some(name) {
            bail!("`{name}` is not a usable name; use lowercase letters, digits and dashes");
        }
        if skills.len() != 1 {
            bail!("--as renames one skill, but you chose {}", skills.len());
        }
    }
    crate::tag::check(&args.tags)?;
    let location = locate(app, args)?;
    let agents = if named.is_empty() { default_agents(app, args, &location)? } else { named };

    if args.copy && !snapshot.repo.is_local() {
        bail!("--copy is for folders; skills from repositories are always copied");
    }
    let mut warnings = snapshot.warnings();
    if snapshot.repo.is_local() && location.scope == Scope::Project && !snapshot.repo.id(&location).starts_with('.') {
        let how = if args.copy { "update" } else { "use" };
        warnings.push(format!("{} is outside this project, so nobody else can {how} these skills", snapshot.repo));
    }
    let mut outcomes = Vec::new();
    let progress = output::bar(app, "Downloading", None);
    let on_download = output::on_download(&progress);
    let packages = app.engine.packages(&snapshot, &skills, args.copy, &on_download).await;
    progress.finish_and_clear();

    let options = Options {
        agents: &agents,
        dry_run: args.dry_run,
        name: args.rename.as_deref(),
        tags: &args.tags,
        ..Options::new(&app.paths.state)
    };
    let progress = output::bar(app, "Installing", Some(skills.len() as u64));
    for (skill, package) in skills.into_iter().zip(packages) {
        let result = package.and_then(|mut package| {
            warnings.append(&mut package.warnings);
            install::install(&location, &snapshot, skill, &package, &options)
        });
        progress.inc(1);
        let (installed, error) = match result {
            Ok(installed) => (Some(installed), None),
            Err(error) => (None, Some(error.to_string())),
        };
        outcomes.push(Outcome {
            name: args.rename.clone().unwrap_or_else(|| skill.name.clone()),
            source_path: skill.path.clone(),
            action: installed.as_ref().map(|i| i.action),
            path: installed.as_ref().map(|i| i.path.clone()),
            links: installed.map(|i| i.links).unwrap_or_default(),
            error,
        });
    }
    progress.finish_and_clear();

    let code = output::exit_code(outcomes.iter().map(|o| o.error.is_none()));
    let report = Report {
        source: snapshot.repo.to_string(),
        reference: snapshot.reference.clone(),
        commit: snapshot.tree.commit.clone(),
        scope: location.scope,
        lock_file: location.lock_path(),
        dry_run: args.dry_run,
        skills: outcomes,
        warnings,
    };
    if app.json {
        output::json(&report)
    } else {
        print(&report)
    }
    Ok(code)
}

/// Most agents read `.agents/skills`, so the only question is whether to link the ones that do not.
fn default_agents(app: &App, args: &AddArgs, location: &Location) -> Result<Vec<&'static Agent>> {
    let mut chosen = vec![agents::find(agents::DEFAULT)?];
    if app.interactive() && !args.yes {
        let needs_link = |agent: &&Agent| matches!(agent.link_dir(location), Ok(Some(_)));
        let present = agents::all().iter().filter(|agent| agent.is_present(&app.paths.home));
        let present: Vec<_> = present.filter(needs_link).collect();
        if !present.is_empty() {
            chosen.extend(prompt::agents(present)?);
        }
    }
    Ok(chosen)
}

fn choose<'a>(app: &App, args: &AddArgs, snapshot: &'a Snapshot) -> Result<Vec<&'a Skill>> {
    let ask = app.interactive() && !args.yes;
    if args.all {
        if args.source.skill.is_some() {
            bail!("name one skill or use --all, but not both");
        }
        let all = snapshot.index.skills().map(|(_, skill)| skill);
        let chosen: Vec<_> = all.filter(|skill| !skill.duplicate || skill.preferred).collect();
        if chosen.is_empty() {
            bail!("{} has no skills", snapshot.repo);
        }
        return Ok(chosen);
    }
    let selectors: Vec<_> = args.source.skill.iter().chain(&args.skills).collect();
    if selectors.is_empty() {
        if snapshot.index.skills().next().is_none() {
            bail!("{} has no skills", snapshot.repo);
        }
        if !ask {
            bail!("name a skill, as in {0}#<skill>, or use --all. `scil browse {0}` lists them", snapshot.repo);
        }
        let picked = scil_tui::pick(&snapshot.index, "Which skills?", "nothing was installed")?;
        if picked.is_empty() {
            bail!("nothing selected");
        }
        return Ok(picked);
    }

    let mut chosen: Vec<&Skill> = Vec::new();
    for selector in selectors {
        let mut copies = snapshot.index.find(selector);
        copies.sort_by_key(|skill| !skill.preferred);
        let skill = match copies.as_slice() {
            [] if snapshot.pinned || snapshot.reference == "HEAD" => {
                bail!("{0} has no skill `{selector}`. `scil browse {0}` lists them", snapshot.repo)
            }
            // It may have been added since the last release.
            [] => bail!(
                "{0} {1} has no skill `{selector}`. For unreleased skills, use {0}@HEAD#{selector}",
                snapshot.repo,
                snapshot.reference
            ),
            [only] => *only,
            _ if ask => prompt::copy(copies)?,
            [first, ..] if args.yes && first.preferred => {
                eprintln!("note: {selector} has {} copies; using the suggested one, {}", copies.len(), first.path);
                *first
            }
            _ => {
                let list: Vec<_> = copies.iter().map(|s| format!("\n  {}#{}", snapshot.repo, s.path)).collect();
                bail!("{selector} has {} copies. Name one, suggested first:{}", copies.len(), list.concat());
            }
        };
        match chosen.iter().find(|other| other.name == skill.name) {
            Some(other) if other.path == skill.path => {}
            Some(_) => bail!("you named more than one copy of {}; only one can be installed", skill.name),
            None => chosen.push(skill),
        }
    }
    Ok(chosen)
}

fn locate(app: &App, args: &AddArgs) -> Result<Location> {
    let (project, global) = locations(&app.paths.home)?;
    let default = default_scope(&project, &global);
    let scope = match args.scope.named() {
        Some(scope) => scope,
        None if app.interactive() && !args.yes => {
            return prompt::scope("Install for this project or globally?", project, global, default);
        }
        None => default,
    };
    if scope == Scope::Project && project.root == global.root {
        bail!("your home directory is the global scope; use --global");
    }
    Ok(if scope == Scope::Project { project } else { global })
}

fn print(report: &Report) {
    let verbs = match report.dry_run {
        false => [(Action::Install, "installed"), (Action::Update, "updated"), (Action::Keep, "already up to date:")],
        true => [(Action::Install, "would install"), (Action::Update, "would update"), (Action::Keep, "would keep")],
    };
    let mut out = String::new();
    for (action, verb) in verbs {
        let done: Vec<_> = report.skills.iter().filter(|skill| skill.action == Some(action)).collect();
        let Some(dir) = done.first().and_then(|skill| skill.path.as_ref()?.parent()) else { continue };
        let names: Vec<_> = done.iter().map(|skill| skill.name.as_str()).collect();
        out += &output::list(verb, &names, &format!(" in {}", dir.display()));
    }
    out += &output::links(report.skills.iter().flat_map(|skill| &skill.links), report.dry_run);
    output::text(&output::clean(&out));
    output::errors(report.skills.iter().filter_map(|skill| skill.error.as_deref()));
    output::warn(&report.warnings);
}
