//! Runs the full-screen app and its background work.

use std::{cell::Cell, rc::Rc, time::Duration};

use anyhow::Result;
use crossterm::event::{Event, EventStream, KeyEventKind};
use futures::{FutureExt, StreamExt, future::LocalBoxFuture, stream::FuturesUnordered};
use scil_core::{
    Download, Engine, Error, Event as Opening, catalogue, index, install,
    scope::locations,
    store::Paths,
    update::{self, Progress as Updating},
    versions,
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::{
    app::{App, Changes, Job, Message, Progress},
    view,
};

/// Opens the full-screen app, and returns when the user quits.
pub async fn run(engine: Engine, paths: Paths) -> Result<()> {
    let (project, global) = locations(&paths.home)?;
    let mut app = App::new(paths.home.clone(), project, global);
    // Also restores the terminal if scil panics.
    let mut terminal = ratatui::try_init()?;
    let result = drive(&mut terminal, &mut app, &engine, &paths).await;
    ratatui::restore();
    result
}

async fn drive(terminal: &mut ratatui::DefaultTerminal, app: &mut App, engine: &Engine, paths: &Paths) -> Result<()> {
    let mut keys = EventStream::new();
    let (progress, mut updates) = unbounded_channel();
    let mut jobs: FuturesUnordered<LocalBoxFuture<'_, Message>> = FuturesUnordered::new();
    let mut spinner = tokio::time::interval(Duration::from_millis(100));
    let mut frame = 0;
    loop {
        for job in app.take_jobs() {
            jobs.push(perform(engine, paths, job, progress.clone()).boxed_local());
        }
        terminal.draw(|f| view::draw(app, f, frame))?;
        tokio::select! {
            event = keys.next() => match event {
                Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => app.press(key),
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error.into()),
                None => return Ok(()),
            },
            Some(message) = jobs.next() => app.receive(message),
            Some(progress) = updates.recv() => app.receive(Message::Progress(progress)),
            _ = spinner.tick(), if app.busy.is_some() => frame += 1,
        }
        // Skills are replaced one at a time and completely, so it is safe to stop between them.
        if app.quit {
            return Ok(());
        }
    }
}

async fn perform(engine: &Engine, paths: &Paths, job: Job, progress: UnboundedSender<Progress>) -> Message {
    let show = |label: &str, done, total| {
        // Nobody is listening any more once the app is closing.
        let _ = progress.send(Progress { label: label.to_owned(), done, total });
    };
    let (needed, arrived) = (Cell::new(0), Cell::new(0));
    let on_download = |download| {
        match download {
            Download::Needed(files) => needed.set(needed.get() + files),
            Download::Done => arrived.set(arrived.get() + 1),
        }
        show("Downloading", arrived.get(), Some(needed.get()));
    };
    match job {
        Job::Open(source) => {
            let on = |event: Opening<'_>| {
                if let Opening::Listed(tree) = event {
                    show(&format!("Reading {} skills", index::skill_dirs(tree).count()), 0, None);
                }
            };
            Message::Opened(engine.open(&source.repo, source.reference.as_deref(), &on).await)
        }
        Job::Preview { snapshot, skill } => {
            let content = engine.skill_file(&snapshot, &skill).await;
            Message::Previewed { snapshot: Rc::clone(&snapshot), path: skill.path, content }
        }
        Job::Install { snapshot, skills, location, agents } => {
            let skills: Vec<_> = skills.iter().collect();
            let options = install::Options { agents: &agents, ..install::Options::new(&paths.state) };
            let mut packages = engine.packages(&snapshot, &skills, false, &on_download).await;
            for (skill, package) in skills.iter().zip(&mut packages) {
                if let Ok(ready) = package {
                    let add = engine.add_own_copies(&snapshot, skill, ready, &location, &options, &on_download);
                    if let Err(error) = add.await {
                        *package = Err(error);
                    }
                }
            }
            let mut changes = Changes::default();
            for (done, (skill, package)) in skills.iter().zip(packages).enumerate() {
                show("Installing", done, Some(skills.len()));
                // Lets the screen show it.
                tokio::task::yield_now().await;
                let result = package.and_then(|mut package| {
                    changes.warnings.append(&mut package.warnings);
                    install::install(&location, &snapshot, skill, &package, &options)
                });
                record(&mut changes, result.map(|_| ()));
            }
            Message::Installed(changes)
        }
        Job::Remove { location, names, force } => {
            let mut changes = Changes::default();
            for (done, name) in names.iter().enumerate() {
                show("Removing", done, Some(names.len()));
                tokio::task::yield_now().await;
                let result = install::remove(&location, name, &paths.state, force, false);
                record(&mut changes, result.map(|_| ()));
            }
            Message::Removed(changes)
        }
        Job::Pin { location, entries, pin } => {
            let mut changes = Changes::default();
            for entry in &entries {
                let result = if pin {
                    versions::pin(&location, entry, &paths.state).map(|_| ())
                } else {
                    versions::unpin(engine, &location, entry, None, &paths.state).await
                };
                record(&mut changes, result);
            }
            if pin { Message::Pinned(changes) } else { Message::Unpinned(changes) }
        }
        Job::RollBack { location, entries } => {
            let mut changes = Changes::default();
            let options = install::Options::new(&paths.state);
            for (done, entry) in entries.iter().enumerate() {
                show("Rolling back", done, Some(entries.len()));
                record(&mut changes, versions::roll_back(engine, &location, entry, &options).await.map(|_| ()));
            }
            Message::RolledBack(changes)
        }
        Job::LoadCatalogue => {
            Message::Catalogue(catalogue::load(&catalogue::url(), engine.cache().root(), engine.is_offline()).await)
        }
        Job::Compare { location, entry } => {
            let result = versions::compare(engine, &location, &entry, false).await;
            Message::Compared { name: entry.name, result }
        }
        Job::Update { location, entries, dry_run } => {
            let on = |event| match event {
                Updating::Checking { done, total } => show("Checking for updates", done, Some(total)),
                Updating::Downloading(download) => on_download(download),
                Updating::Applying { done, total } => {
                    show(if dry_run { "Comparing" } else { "Updating" }, done, Some(total));
                }
            };
            let report = update::update(engine, &location, entries.clone(), &paths.state, dry_run, false, &on).await;
            if dry_run { Message::Checked { location, entries, report } } else { Message::Updated(report) }
        }
    }
}

fn record(changes: &mut Changes, result: Result<(), Error>) {
    match result {
        Ok(()) => changes.done += 1,
        Err(error) => changes.errors.push(error.to_string()),
    }
}
