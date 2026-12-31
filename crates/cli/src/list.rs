use std::{collections::BTreeMap, fs, path::PathBuf, process::ExitCode};

use anyhow::Result;
use clap::Args;
use scil_core::{
    install::{self, State},
    lock::{LockFile, Policy},
    scope::{Location, Scope},
};
use serde::Serialize;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct ListArgs {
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
}

pub fn run(app: &App, args: &ListArgs) -> Result<ExitCode> {
    let places = args.scope.places(app)?.iter().map(read).collect::<Result<Vec<_>>>()?;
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

fn read(location: &Location) -> Result<Place> {
    let lock = LockFile::read(&location.lock_path())?;
    let skills = lock.skills().map(|entry| {
        Ok(Listed {
            name: entry.name.clone(),
            source: entry.source.id.clone(),
            reference: entry.reference.clone(),
            commit: entry.commit.clone(),
            policy: entry.policy,
            state: install::state(location, entry)?,
            agents: entry.targets.clone(),
        })
    });
    let skills = skills.collect::<Result<Vec<_>>>()?;
    let mut unmanaged: Vec<_> = fs::read_dir(location.skills_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|dir| dir.path().join("SKILL.md").is_file())
        .map(|dir| dir.file_name().to_string_lossy().into_owned())
        .filter(|name| lock.skill(name).is_none())
        .collect();
    unmanaged.sort();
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
            out += format!("    {:width$}  {note}", skill.name).trim_end();
            out.push('\n');
        }
    }
    if !place.unmanaged.is_empty() {
        out += "  not installed by scil\n";
        place.unmanaged.iter().for_each(|name| out += &format!("    {name}\n"));
    }
    out
}
