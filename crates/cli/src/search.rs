use std::{fmt, process::ExitCode};

use anyhow::{Result, anyhow, bail};
use clap::Args;
use inquire::{InquireError, MultiSelect};
use scil_core::{
    catalogue::{self, Listing, Query},
    source::SourceSpec,
};

use crate::{
    App,
    add::{self, AddArgs},
    browse::shorten,
    output,
    scope::ScopeArgs,
};

#[derive(Args)]
pub struct SearchArgs {
    /// Words that must all appear in the name, source, tags or description
    #[arg(value_name = "WORDS")]
    words: Vec<String>,
    /// Only skills with this tag (repeatable)
    #[arg(short, long = "tag", value_name = "NAME", value_delimiter = ',')]
    tags: Vec<String>,
    /// Only skills that work with this agent
    #[arg(short, long)]
    agent: Option<String>,
    /// Only skills that the catalogue's maintainers picked
    #[arg(long)]
    curated: bool,
    /// Show at most this many
    #[arg(short = 'n', long, default_value_t = 20)]
    limit: usize,
    /// Search this catalogue instead of the one in your settings
    #[arg(long, value_name = "URL")]
    catalogue: Option<String>,
    /// Choose from the results and install them
    #[arg(short, long)]
    install: bool,
    #[command(flatten)]
    scope: ScopeArgs,
}

struct Choice<'a>(&'a Listing);

impl fmt::Display for Choice<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Listing { name, source, description, .. } = self.0;
        f.write_str(&output::clean(&format!("{name}  {source}  {}", shorten(&one_line(description), 60))))
    }
}

pub async fn run(app: &App, args: &SearchArgs) -> Result<ExitCode> {
    if args.install && !app.interactive() {
        bail!("--install asks which skills you want, so it needs a terminal. Use `scil add` instead");
    }
    let url = args.catalogue.clone().unwrap_or_else(catalogue::url);
    let (listings, stale) = catalogue::load(&url, app.engine.cache().root(), app.engine.is_offline()).await?;
    output::warn(&stale.into_iter().collect::<Vec<_>>());
    let query =
        Query { text: args.words.join(" "), tags: args.tags.clone(), agent: args.agent.clone(), curated: args.curated };
    let found = catalogue::search(&listings, &query);
    let shown = &found[..found.len().min(args.limit)];
    if app.json {
        output::json(&serde_json::json!({ "total": found.len(), "skills": shown }));
        return Ok(ExitCode::SUCCESS);
    }
    if shown.is_empty() {
        eprintln!("no skills found");
        return Ok(ExitCode::SUCCESS);
    }
    if args.install {
        return install(app, args, shown).await;
    }
    let mut out = String::new();
    for listing in shown {
        let stars = if listing.stars > 0 { format!("  ★ {}", stars(listing.stars)) } else { String::new() };
        out += &format!(
            "{}{stars}\n  {}\n  {}\n",
            listing.name,
            listing.source,
            shorten(&one_line(&listing.description), 100)
        );
    }
    output::text(&output::clean(&out));
    if found.len() > shown.len() {
        eprintln!("{} more; add words, or show them with --limit {}", found.len() - shown.len(), found.len());
    }
    eprintln!("note: nobody has checked these skills for you. Read them before you use them");
    Ok(ExitCode::SUCCESS)
}

async fn install(app: &App, args: &SearchArgs, shown: &[&Listing]) -> Result<ExitCode> {
    let choices = shown.iter().map(|listing| Choice(listing)).collect();
    let picked = MultiSelect::new("Install which skills?", choices).prompt().map_err(|error| match error {
        InquireError::OperationCanceled | InquireError::OperationInterrupted => {
            anyhow!("cancelled; nothing was installed")
        }
        error => error.into(),
    })?;
    // Skills from one repository are installed together.
    let mut sources: Vec<(SourceSpec, Vec<String>)> = Vec::new();
    for Choice(listing) in picked {
        let mut spec: SourceSpec = listing.source.parse()?;
        let skill = spec.skill.take().unwrap_or_else(|| listing.name.clone());
        match sources.iter_mut().find(|(other, _)| *other == spec) {
            Some((_, skills)) => skills.push(skill),
            None => sources.push((spec, vec![skill])),
        }
    }
    if sources.is_empty() {
        bail!("nothing selected");
    }
    let mut failed = 0;
    let total = sources.len();
    for (source, skills) in sources {
        let agents = args.agent.clone().into_iter().collect();
        let add = AddArgs::new(source, skills, args.scope.clone(), agents, false);
        match add::run(app, &add).await {
            Ok(code) if code == ExitCode::SUCCESS => {}
            Ok(_) => failed += 1,
            Err(error) => {
                failed += 1;
                eprintln!("error: {}", output::clean(&format!("{error:#}")));
            }
        }
    }
    Ok(match failed {
        0 => ExitCode::SUCCESS,
        _ if failed == total => ExitCode::FAILURE,
        _ => crate::EXIT_PARTIAL.into(),
    })
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn stars(count: u64) -> String {
    if count < 1000 { count.to_string() } else { format!("{:.1}k", count as f64 / 1000.0) }
}
