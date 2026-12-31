use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use scil_core::{doctor, scope::Scope};
use serde_json::json;

use crate::{App, EXIT_FOUND, output, scope::ScopeArgs};

#[derive(Args)]
pub struct DoctorArgs {
    #[command(flatten)]
    scope: ScopeArgs,
}

pub fn run(app: &App, args: &DoctorArgs) -> Result<ExitCode> {
    let mut found = Vec::new();
    for location in args.scope.places(app)? {
        found.push((location.scope, doctor::check(&location)?));
    }
    let healthy = found.iter().all(|(_, problems)| problems.is_empty());
    if app.json {
        let places = found.iter().map(|(scope, problems)| json!({ "scope": scope, "problems": problems }));
        output::json(&places.collect::<Vec<_>>());
    } else if healthy {
        output::text("no problems found\n");
    } else {
        let mut out = String::new();
        for (scope, problems) in &found {
            let global = if *scope == Scope::Global { " --global" } else { "" };
            for problem in problems {
                let name = problem.name.as_ref().map(|name| format!("{name}: ")).unwrap_or_default();
                let fix =
                    if problem.fix.starts_with("scil ") { problem.fix.clone() + global } else { problem.fix.clone() };
                out += &format!("{name}{}\n  fix: {fix}\n", problem.problem);
            }
        }
        output::text(&output::clean(&out));
    }
    Ok(if healthy { ExitCode::SUCCESS } else { EXIT_FOUND.into() })
}
