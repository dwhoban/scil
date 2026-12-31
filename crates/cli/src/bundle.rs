use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use scil_core::bundle::Bundle;

use crate::{App, output, scope::ScopeArgs};

#[derive(Args)]
pub struct BundleArgs {
    /// Skills to list, or a source or tag:NAME for several. Without any, all of them
    #[arg(value_name = "SKILL")]
    skills: Vec<String>,
    #[command(flatten)]
    scope: ScopeArgs,
}

pub fn run(app: &App, args: &BundleArgs) -> Result<ExitCode> {
    let question = "List this project's skills or the global ones?";
    let (location, entries) = args.scope.installed(app, &args.skills, Some(question))?;
    let (bundle, left_out) = Bundle::of(&entries, &location);
    if app.json {
        output::json(&bundle);
    } else {
        output::text(&output::clean(&bundle.to_toml()));
    }
    if !left_out.is_empty() {
        eprintln!("note: left out {}, as they come from folders on this machine", output::clean(&left_out.join(", ")));
    }
    Ok(ExitCode::SUCCESS)
}
