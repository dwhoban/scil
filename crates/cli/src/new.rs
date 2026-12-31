use std::{fs, path::PathBuf, process::ExitCode};

use anyhow::{Context, Result, bail};
use clap::Args;
use scil_core::index::{SKILL_FILE, slug};

use crate::{
    App,
    add::{self, AddArgs},
    output,
    scope::ScopeArgs,
};

#[derive(Args)]
pub struct NewArgs {
    /// The name, in lowercase letters, digits and dashes
    name: String,
    /// What the skill does and when to use it. Agents choose skills by this text
    #[arg(short, long)]
    description: Option<String>,
    /// The folder to create it in
    #[arg(long = "in", value_name = "FOLDER", default_value = ".")]
    folder: PathBuf,
    /// Only write the file
    #[arg(long)]
    no_link: bool,
    /// Agent to link it for, such as claude-code (repeatable)
    #[arg(short, long = "agent", env = "SCIL_AGENT", value_delimiter = ',')]
    agents: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
}

pub async fn run(app: &App, args: &NewArgs) -> Result<ExitCode> {
    let name = &args.name;
    if slug(name).as_ref() != Some(name) || name.contains(['.', '_']) || name.contains("--") || name.len() > 64 {
        bail!("`{name}` is not a usable name; use lowercase letters, digits and dashes");
    }
    let dir = args.folder.join(name);
    let file = dir.join(SKILL_FILE);
    if dir.symlink_metadata().is_ok() {
        bail!("{} already exists", dir.display());
    }
    let description = args.description.as_deref().unwrap_or("Say what this skill does, and when to use it.");
    let title = name.replace('-', " ");
    // JSON strings are YAML strings too, with every quote and line break escaped.
    let description = serde_json::to_string(description)?;
    let text = format!(
        "---\nname: {name}\ndescription: {description}\n---\n\n# {title}\n\nWrite the instructions for the agent here.\n"
    );
    fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    fs::write(&file, text).with_context(|| file.display().to_string())?;
    if !app.json {
        output::text(&format!("wrote {}\n", file.display()));
    }
    if args.no_link {
        return Ok(ExitCode::SUCCESS);
    }
    let dir = dir.canonicalize().with_context(|| dir.display().to_string())?;
    let source = dir.to_string_lossy().parse()?;
    let add = AddArgs::new(source, vec![name.clone()], args.scope.clone(), args.agents.clone(), false);
    add::run(app, &add).await.with_context(|| format!("{} is ready, but could not be linked", file.display()))
}
