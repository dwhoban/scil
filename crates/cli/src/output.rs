use std::io::Write;

pub use scil_core::text::{clean, version};
use scil_core::{
    Event, Result as CoreResult, Snapshot, index,
    source::{Repo, SourceSpec},
};
use serde::Serialize;

use crate::App;

/// Writes to stdout, staying quiet if the reader (such as `head`) has gone away.
pub fn text(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

pub fn json(value: &impl Serialize) {
    let mut json = serde_json::to_string_pretty(value).expect("output serializes");
    json.push('\n');
    text(&json);
}

pub fn warn(warnings: &[String]) {
    for warning in warnings {
        eprintln!("warning: {}", clean(warning));
    }
}

/// A folder that an argument names, even if it does not start with `./`.
pub fn folder(argument: &str) -> CoreResult<Repo> {
    let explicit = argument.starts_with(['.', '/', '~']);
    let spec: SourceSpec = if explicit { argument.parse()? } else { format!("./{argument}").parse()? };
    Ok(spec.repo)
}

/// Opens a repository, showing how many skills it has as soon as that is known.
pub async fn open(app: &App, spec: &SourceSpec, on: &dyn Fn(Event<'_>)) -> CoreResult<Snapshot> {
    let spinner =
        if app.show_progress() { indicatif::ProgressBar::new_spinner() } else { indicatif::ProgressBar::hidden() };
    spinner.enable_steady_tick(std::time::Duration::from_millis(80));
    spinner.set_message(format!("Listing {}", spec.repo));
    let progress = |event: Event<'_>| {
        if let Event::Listed(tree) = event {
            spinner.set_message(format!("Reading {} skills", index::skill_dirs(tree).count()));
        }
        on(event);
    };
    let snapshot = app.engine.open(&spec.repo, spec.reference.as_deref(), &progress).await;
    spinner.finish_and_clear();
    snapshot
}

/// A progress bar that is visible at once. Without a `total` it stays empty until one is set.
pub fn bar(app: &App, message: &'static str, total: Option<u64>) -> indicatif::ProgressBar {
    if !app.show_progress() {
        return indicatif::ProgressBar::hidden();
    }
    let style = indicatif::ProgressStyle::with_template("{spinner} {msg} [{bar:30}] {pos}/{len}");
    let bar =
        indicatif::ProgressBar::no_length().with_style(style.expect("the template is valid").progress_chars("=> "));
    bar.set_message(message);
    if let Some(total) = total {
        bar.set_length(total);
    }
    bar.enable_steady_tick(std::time::Duration::from_millis(80));
    bar.tick();
    bar
}

/// "installed x in ..." for one item, or a count and one line each for more.
pub fn list(verb: &str, items: &[&str], place: &str) -> String {
    match items {
        [] => String::new(),
        [only] => format!("{verb} {only}{place}\n"),
        _ => {
            let lines: String = items.iter().map(|item| format!("  {item}\n")).collect();
            format!("{verb} {} skills{place}\n{lines}", items.len())
        }
    }
}

/// Prints each different error once, since one unreachable repository can fail many skills.
pub fn errors<'a>(errors: impl Iterator<Item = &'a str>) {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for error in errors {
        match counts.iter_mut().find(|(seen, _)| *seen == error) {
            Some((_, count)) => *count += 1,
            None => counts.push((error, 1)),
        }
    }
    for (error, count) in counts {
        let times = if count > 1 { format!(" ({count} skills)") } else { String::new() };
        eprintln!("error: {}{times}", clean(error));
    }
}

/// How a change to one skill went.
#[derive(Serialize)]
pub struct Change {
    pub name: String,
    /// What was done, unless it failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Change {
    pub fn new<E: ToString>(name: &str, result: Result<String, E>) -> Self {
        let (done, error) = match result {
            Ok(done) => (Some(done), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Self { name: name.to_owned(), done, error }
    }
}

/// Reports changes, one line for each skill, and works out the exit code.
pub fn changes(app: &App, dry_run: bool, changes: &[Change]) -> std::process::ExitCode {
    if app.json {
        json(&serde_json::json!({ "dryRun": dry_run, "skills": changes }));
    } else {
        let prefix = if dry_run { "(dry run) " } else { "" };
        let line = |change: &Change| Some(format!("{prefix}{}: {}\n", change.name, change.done.as_ref()?));
        text(&clean(&changes.iter().filter_map(line).collect::<String>()));
        for change in changes {
            if let Some(error) = &change.error {
                eprintln!("error: {}: {}", clean(&change.name), clean(error));
            }
        }
    }
    exit_code(changes.iter().map(|change| change.error.is_none()))
}

/// Success, failure, or partial success.
pub fn exit_code(succeeded: impl Iterator<Item = bool>) -> std::process::ExitCode {
    let (good, bad): (Vec<bool>, Vec<bool>) = succeeded.partition(|ok| *ok);
    match (good.len(), bad.len()) {
        (_, 0) => std::process::ExitCode::SUCCESS,
        (0, _) => std::process::ExitCode::FAILURE,
        _ => crate::EXIT_PARTIAL.into(),
    }
}

/// Feeds download events to a bar whose total grows as files are found.
pub fn on_download(bar: &indicatif::ProgressBar) -> impl Fn(scil_core::Download) {
    move |event| match event {
        scil_core::Download::Needed(files) => bar.set_length(bar.length().unwrap_or(0) + files as u64),
        scil_core::Download::Done => bar.inc(1),
    }
}

/// Says how many links were made in each agent's directory.
pub fn links<'a>(links: impl Iterator<Item = &'a std::path::PathBuf>, dry_run: bool) -> String {
    let mut dirs: std::collections::BTreeMap<_, usize> = std::collections::BTreeMap::new();
    links.filter_map(|link| link.parent()).for_each(|dir| *dirs.entry(dir).or_default() += 1);
    let verb = if dry_run { "would link" } else { "linked" };
    let line = |(dir, count): (&std::path::Path, usize)| {
        format!("{verb} {count} skill{} into {}\n", if count == 1 { "" } else { "s" }, dir.display())
    };
    dirs.into_iter().map(line).collect()
}
