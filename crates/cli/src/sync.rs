use std::{fs, path::Path, process::ExitCode};

use anyhow::{Context, Result};
use clap::Args;
use scil_core::{
    Error, Result as CoreResult,
    bundle::{self, Bundle, Item},
    cosign,
    install::{
        self, Options,
        agents::{self, Agent},
    },
    lock::{LockEntry, LockFile, Policy},
    plugins,
    scope::Location,
    source::{Kind, SourceSpec},
};

use crate::{
    App,
    output::{self, Change},
    scope::ScopeArgs,
};

#[derive(Args)]
pub struct SyncArgs {
    /// A skills.toml, or a repository with one at its top level, such as owner/repo
    source: String,
    #[command(flatten)]
    scope: ScopeArgs,
    /// Accept the defaults instead of asking
    #[arg(short, long)]
    yes: bool,
    /// Show what would change without changing it
    #[arg(long)]
    dry_run: bool,
}

pub async fn run(app: &App, args: &SyncArgs) -> Result<ExitCode> {
    let text = if Path::new(&args.source).is_file() {
        fs::read(&args.source).with_context(|| args.source.clone())?
    } else {
        let spec: SourceSpec = args.source.parse().with_context(|| format!("there is no file {}", args.source))?;
        let file = app.engine.file(&spec.repo, spec.reference.as_deref(), bundle::FILE).await?;
        file.ok_or_else(|| Error::NoBundle(spec.repo.to_string()))?
    };
    let bundle = Bundle::parse(&String::from_utf8_lossy(&text))?;
    let location = args.scope.target(app, args.yes)?;
    let installed: Vec<_> = LockFile::read(&location.lock_path())?.skills().cloned().collect();

    let progress = output::bar(app, "Syncing", Some(bundle.skills.len() as u64));
    let mut changes = Vec::new();
    for item in &bundle.skills {
        let existing = installed.iter().find(|entry| item.is(entry, &location));
        let label = existing.map_or(&item.source, |entry| &entry.name);
        let result = match existing {
            Some(entry) => compare(app, args, &location, item, entry),
            None => add(app, args, &location, item).await,
        };
        changes.push(Change::new(label, result));
        progress.inc(1);
    }
    progress.finish_and_clear();

    let extra = installed.iter().filter(|entry| !bundle.skills.iter().any(|item| item.is(entry, &location)));
    let extra: Vec<_> = extra.map(|entry| entry.name.as_str()).collect();
    if !extra.is_empty() && !app.json {
        eprintln!("note: installed but not in the list: {}", output::clean(&extra.join(", ")));
    }
    Ok(output::changes(app, args.dry_run, &changes))
}

fn agents_of(item: &Item) -> CoreResult<Vec<&'static Agent>> {
    item.agents.iter().map(|id| agents::find(id)).collect()
}

async fn add(app: &App, args: &SyncArgs, location: &Location, item: &Item) -> CoreResult<String> {
    let spec = item.spec()?;
    let wanted = spec.skill.as_deref().unwrap_or_default();
    let mut agents = vec![agents::find(agents::DEFAULT)?];
    agents.extend(agents_of(item)?);
    if spec.repo.kind == Kind::Plugin && !args.dry_run && !app.engine.is_offline() {
        plugins::install(&spec.repo, location).await?;
    }
    let snapshot = app.engine.open(&spec.repo, spec.reference.as_deref(), &|_| {}).await?;
    let missing = |reason: &str| Error::CannotInstall { name: wanted.to_owned(), reason: reason.to_owned() };
    let skill = match snapshot.index.find(wanted).as_slice() {
        [] => return Err(missing(&format!("{} has no such skill", snapshot.repo))),
        [only] => *only,
        _ => return Err(missing("there are several copies; the list has to name one by its path")),
    };
    if let Some(signer) = &item.signer {
        cosign::verify(&snapshot.repo, &snapshot.tree.commit, signer, location).await?;
    }
    let mut package = app.engine.packages(&snapshot, &[skill], false, &|_| {}).await.remove(0)?;
    let options = Options {
        agents: &agents,
        dry_run: args.dry_run,
        name: item.name.as_deref(),
        tags: &item.tags,
        signer: item.signer.as_ref(),
        per_agent: item.per_agent,
        ..Options::new(&app.paths.state)
    };
    app.engine.add_own_copies(&snapshot, skill, &mut package, location, &options, &|_| {}).await?;
    let installed = install::install(location, &snapshot, skill, &package, &options)?;
    let version = output::version(&snapshot.reference, &snapshot.tree.commit);
    Ok(format!("installed {version} in {}", installed.path.display()))
}

/// Adds missing links to an installed skill. A different version is only reported.
fn compare(app: &App, args: &SyncArgs, location: &Location, item: &Item, entry: &LockEntry) -> CoreResult<String> {
    let listed = item.spec()?.reference;
    let here = (entry.policy == Policy::Pin).then(|| entry.reference.clone());
    if listed != here {
        let show = |reference: Option<String>| reference.unwrap_or_else(|| "new versions".into());
        let reason = format!("it follows {}, but the list says {}", show(here), show(listed));
        return Err(Error::Conflict { name: entry.name.clone(), reason });
    }
    if item.signer.is_some() && item.signer != entry.signer {
        let reason = "the list wants it signed by someone else; remove it and sync again".to_owned();
        return Err(Error::Conflict { name: entry.name.clone(), reason });
    }
    let made = install::link(location, &entry.name, &agents_of(item)?, &app.paths.state, args.dry_run)?;
    Ok(if made.is_empty() { "already installed".into() } else { format!("linked for {}", item.agents.join(", ")) })
}
