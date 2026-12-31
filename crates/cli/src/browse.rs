use std::{
    cell::Cell,
    fmt::Write,
    process::ExitCode,
    time::{Duration, Instant},
};

use anyhow::Result;
use clap::Args;
use scil_core::{
    Event, Snapshot,
    index::{HiddenSkill, Index},
    source::SourceSpec,
};
use serde::Serialize;

use crate::{App, output};

#[derive(Args)]
pub struct BrowseArgs {
    /// owner/repo, owner/repo@ref, gitlab.com/group/repo, a URL, or a folder such as ./skills
    source: SourceSpec,
    /// Also show test fixtures, internal skills and skills nested in others
    #[arg(long)]
    hidden: bool,
    /// Report how long each step took
    #[arg(long)]
    timings: bool,
}

#[derive(Serialize)]
struct Report<'a> {
    source: String,
    #[serde(rename = "ref")]
    reference: &'a str,
    commit: &'a str,
    total: usize,
    groups: &'a [scil_core::index::Group],
    #[serde(rename = "hiddenCount")]
    hidden_count: usize,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    hidden: &'a [HiddenSkill],
    warnings: Vec<String>,
}

pub async fn run(app: &App, args: &BrowseArgs) -> Result<ExitCode> {
    let start = Instant::now();
    let (listed, loaded) = (Cell::new(Duration::ZERO), Cell::new(Duration::ZERO));
    let snapshot = output::open(app, &args.source, &|event| match event {
        Event::Listed(_) => listed.set(start.elapsed()),
        Event::Loaded => loaded.set(start.elapsed()),
    })
    .await?;
    if args.timings {
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let (listed, loaded, total) = (ms(listed.get()), ms(loaded.get()), ms(start.elapsed()));
        eprintln!("listed {listed:.1} ms, loaded {loaded:.1} ms, grouped {total:.1} ms");
    }

    let Snapshot { repo, reference, tree, index, .. } = &snapshot;
    let hidden: &[_] = if args.hidden { &index.hidden } else { &[] };
    if app.json {
        output::json(&Report {
            source: repo.to_string(),
            reference,
            commit: &tree.commit,
            total: index.skills().count(),
            groups: &index.groups,
            hidden_count: index.hidden.len(),
            hidden,
            warnings: snapshot.warnings(),
        });
    } else {
        output::text(&output::clean(&render(&snapshot, hidden)));
        output::warn(&snapshot.warnings());
    }
    Ok(ExitCode::SUCCESS)
}

fn render(snapshot: &Snapshot, hidden: &[HiddenSkill]) -> String {
    let index: &Index = &snapshot.index;
    let total = index.skills().count();
    let plural = if total == 1 { "" } else { "s" };
    let commit = snapshot.tree.commit.trim_start_matches("sha256:").get(..7).unwrap_or_default();
    let version = match snapshot.reference.as_str() {
        "" => "local folder".to_owned(),
        // Plugins have versions, but scil does not know their commits.
        reference if commit.is_empty() => reference.to_owned(),
        "HEAD" => format!("{commit}, default branch"),
        reference if reference.starts_with(commit) => commit.to_owned(),
        reference => format!("{reference}, {commit}"),
    };
    let mut out = format!("{} ({version}): {total} skill{plural}\n", snapshot.repo);
    let width = index.skills().map(|(_, s)| s.name.chars().count()).max().unwrap_or(0).min(40);
    let line = |out: &mut String, name: &str, description: Option<&str>| {
        let _ = writeln!(out, "    {name:width$}  {}", shorten(description.unwrap_or("(no description)"), 90));
    };
    for group in &index.groups {
        let _ = writeln!(out, "\n{} ({})", group.name, group.skills.len());
        let mut category = None;
        for skill in &group.skills {
            // Groups made from a category already show its name.
            if group.kind == scil_core::index::GroupKind::Plugin && skill.category.as_deref() != category {
                category = skill.category.as_deref();
                let _ = writeln!(out, "  {}", category.unwrap_or("other"));
            }
            line(&mut out, &skill.name, skill.description.as_deref());
            if skill.duplicate {
                let note = if skill.preferred { "suggested copy" } else { "another copy" };
                let _ = writeln!(out, "    {:width$}  ^ {note}: #{}", "", skill.path);
            }
        }
    }
    if hidden.is_empty() {
        if !index.hidden.is_empty() {
            let _ = writeln!(out, "\n{} hidden; show with --hidden", index.hidden.len());
        }
    } else {
        let _ = writeln!(out, "\nhidden ({})", hidden.len());
        for HiddenSkill { reason, skill } in hidden {
            let reason = format!("{reason:?}").to_lowercase();
            let _ = writeln!(out, "    {:width$}  {reason}: #{}", skill.name, skill.path);
        }
    }
    out
}

pub fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(max - 1).collect();
    short.truncate(short.trim_end().len());
    short + "…"
}
