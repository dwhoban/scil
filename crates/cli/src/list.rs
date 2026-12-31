use std::{collections::BTreeMap, path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::Args;
use scil_core::{
    adopt,
    install::{self, State},
    lock::{LockEntry, LockFile, Policy},
    scope::{Location, Scope},
};
use serde::Serialize;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct ListArgs {
    /// Show only skills with one of these tags (repeatable)
    #[arg(short, long = "tag", value_name = "NAME", value_delimiter = ',')]
    tags: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Place {
    scope: Scope,
    dir: PathBuf,
    skills: Vec<Listed>,
    /// Skills in the same directory that scil did not install.
    unmanaged: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    name: String,
    source: String,
    #[serde(rename = "ref")]
    reference: String,
    commit: String,
    policy: Policy,
    state: State,
    agents: Vec<String>,
    tags: Vec<String>,
}

pub fn run(app: &App, args: &ListArgs) -> Result<ExitCode> {
    let places = args.scope.places(app)?.iter().map(|place| read(place, &args.tags)).collect::<Result<Vec<_>>>()?;
    if app.json {
        output::json(&places);
        return Ok(ExitCode::SUCCESS);
    }
    let used: Vec<_> = places.iter().filter(|p| !p.skills.is_empty() || !p.unmanaged.is_empty()).collect();
    if used.is_empty() {
        eprintln!("no skills are installed");
    }
    let sections: Vec<_> = used.into_iter().map(render).collect();
    output::text(&output::clean(&sections.join("\n")));
    Ok(ExitCode::SUCCESS)
}

fn read(location: &Location, tags: &[String]) -> Result<Place> {
    let lock = LockFile::read(&location.lock_path())?;
    let wanted = |entry: &&LockEntry| tags.is_empty() || entry.tags.iter().any(|tag| tags.contains(tag));
    let skills = lock.skills().filter(wanted).map(|entry| {
        Ok(Listed {
            name: entry.name.clone(),
            source: entry.source.id.clone(),
            reference: entry.reference.clone(),
            commit: entry.commit.clone(),
            policy: entry.policy,
            state: install::state(location, entry)?,
            agents: entry.targets.clone(),
            tags: entry.tags.clone(),
        })
    });
    let skills = skills.collect::<Result<Vec<_>>>()?;
    let unmanaged = if tags.is_empty() { adopt::unmanaged(location, &lock) } else { vec![] };
    Ok(Place { scope: location.scope, dir: location.skills_dir(), skills, unmanaged })
}

fn render(place: &Place) -> String {
    let title = if place.scope == Scope::Project { "Project" } else { "Global" };
    let mut out = format!("{title} ({})\n", place.dir.display());
    let mut sources: BTreeMap<(&str, String), Vec<&Listed>> = BTreeMap::new();
    for skill in &place.skills {
        let pinned = if skill.policy == Policy::Pin { ", pinned" } else { "" };
        let version = output::version(&skill.reference, &skill.commit) + pinned;
        sources.entry((&skill.source, version)).or_default().push(skill);
    }
    for ((source, version), skills) in sources {
        out += &format!("  {source}, {version}\n");
        let width = skills.iter().map(|skill| skill.name.chars().count()).max().unwrap_or(0);
        for skill in skills {
            let note = match skill.state {
                State::Installed => "",
                State::Linked => "linked",
                State::Broken => "linked to a folder that is gone",
                State::Changed => "changed",
                State::Missing => "files missing",
            };
            let tags: Vec<_> = skill.tags.iter().map(|tag| format!("tag:{tag}")).collect();
            out += format!("    {:width$}  {}", skill.name, [note, &tags.join(" ")].join(" ").trim()).trim_end();
            out.push('\n');
        }
    }
    if !place.unmanaged.is_empty() {
        out += "  not installed by scil\n";
        place.unmanaged.iter().for_each(|name| out += &format!("    {name}\n"));
    }
    out
}
