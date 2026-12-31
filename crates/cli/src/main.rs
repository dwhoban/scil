mod add;
mod browse;
mod install;
mod list;
mod output;
mod prompt;
mod remove;
mod scope;
mod update;

use std::{io::IsTerminal, process::ExitCode};

use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use scil_core::{
    Engine, config,
    source::{Remotes, github::GitHub, gitlab::GitLab},
    store::{Cache, Paths},
};

/// Usage errors exit with this, because 2 means that only some skills were changed.
const EXIT_USAGE: u8 = 64;
const EXIT_PARTIAL: u8 = 2;

/// Find, install and manage agent skills from any repository.
///
/// Without a command, scil opens a full-screen app.
#[derive(Parser)]
#[command(name = "scil", version)]
struct Cli {
    #[command(flatten)]
    global: GlobalArgs,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Args)]
struct GlobalArgs {
    /// Print JSON instead of text, and never ask questions
    #[arg(long, global = true)]
    json: bool,
    /// Use only what is already cached
    #[arg(long, global = true, env = "SCIL_OFFLINE", value_parser = clap::builder::BoolishValueParser::new())]
    offline: bool,
}

#[derive(Subcommand)]
enum Command {
    /// List the skills in a repository, grouped by plugin
    Browse(browse::BrowseArgs),
    /// Install skills from a repository
    Add(add::AddArgs),
    /// Install everything the lock file records, such as after cloning a project
    Install(install::InstallArgs),
    /// Show installed skills
    #[command(visible_alias = "ls")]
    List(list::ListArgs),
    /// Bring installed skills up to date
    Update(update::UpdateArgs),
    /// Remove installed skills
    #[command(visible_alias = "rm")]
    Remove(remove::RemoveArgs),
}

/// What every command needs.
struct App {
    engine: Engine,
    paths: Paths,
    json: bool,
}

impl App {
    fn new(args: &GlobalArgs) -> Result<Self> {
        let env = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let api = env("SCIL_GITHUB_API_URL").unwrap_or_else(|| "https://api.github.com".into());
        let raw = env("SCIL_GITHUB_RAW_URL").unwrap_or_else(|| "https://raw.githubusercontent.com".into());
        let git = env("SCIL_GITHUB_GIT_URL").unwrap_or_else(|| "https://github.com".into());
        let github = GitHub::new(&api, &raw, &git, env("GITHUB_TOKEN").or_else(|| env("GH_TOKEN")))?;
        config::check()?;
        let mut gitlab = Vec::new();
        for server in &config::get().gitlab {
            let token_env = server.token_env.as_deref().unwrap_or("GITLAB_TOKEN");
            // The usual variable is for gitlab.com, and must not reach a server that merely forgot to name one.
            let token = server.token_env.as_deref().or((server.host == "gitlab.com").then_some("GITLAB_TOKEN"));
            let url = server.url.clone().unwrap_or_else(|| format!("https://{}", server.host));
            gitlab.push(GitLab::new(&server.host, &url, token_env, token.and_then(env))?);
        }
        if !gitlab.iter().any(|server| server.host == "gitlab.com") {
            gitlab.push(GitLab::new("gitlab.com", "https://gitlab.com", "GITLAB_TOKEN", env("GITLAB_TOKEN"))?);
        }
        let paths = Paths::from_env()?;
        let engine = Engine::new(Remotes { github, gitlab }, Cache::new(paths.cache.clone()), args.offline);
        Ok(Self { engine, paths, json: args.json })
    }

    fn show_progress(&self) -> bool {
        !self.json && std::io::stderr().is_terminal()
    }

    fn interactive(&self) -> bool {
        !self.json && std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return if error.use_stderr() { EXIT_USAGE.into() } else { ExitCode::SUCCESS };
        }
    };
    let result = match App::new(&cli.global) {
        Ok(app) => match &cli.command {
            None if app.interactive() && std::io::stdout().is_terminal() => {
                scil_tui::run(app.engine, app.paths).await.map(|()| ExitCode::SUCCESS)
            }
            None => {
                let _ = Cli::command().print_help();
                Ok(EXIT_USAGE.into())
            }
            Some(Command::Browse(args)) => browse::run(&app, args).await,
            Some(Command::Add(args)) => add::run(&app, args).await,
            Some(Command::Install(args)) => install::run(&app, args).await,
            Some(Command::List(args)) => list::run(&app, args),
            Some(Command::Update(args)) => update::run(&app, args).await,
            Some(Command::Remove(args)) => remove::run(&app, args),
        },
        Err(error) => Err(error),
    };
    result.unwrap_or_else(|error| {
        if cli.global.json {
            output::json(&serde_json::json!({ "error": format!("{error:#}") }));
        } else {
            eprintln!("error: {}", output::clean(&format!("{error:#}")));
        }
        ExitCode::FAILURE
    })
}
