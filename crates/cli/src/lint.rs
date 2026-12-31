use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use scil_core::{
    lint::{self, Severity},
    source::SourceSpec,
};
use serde_json::json;

use crate::{App, output};

#[derive(Args)]
pub struct LintArgs {
    /// A skill, or a folder of skills
    #[arg(value_name = "FOLDER", default_value = ".")]
    folder: String,
}

pub fn run(app: &App, args: &LintArgs) -> Result<ExitCode> {
    let path = args.folder.strip_suffix("SKILL.md").unwrap_or(&args.folder);
    let explicit = path.starts_with(['.', '/', '~']);
    let spec: SourceSpec = if explicit { path.parse()? } else { format!("./{path}").parse()? };
    let (count, findings) = lint::check(&spec.repo)?;
    if count == 0 {
        bail!("there are no skills in {}", spec.repo);
    }
    let errors = findings.iter().filter(|finding| finding.severity == Severity::Error).count();
    if app.json {
        output::json(&json!({ "skills": count, "findings": findings }));
    } else {
        let mut out = String::new();
        for finding in &findings {
            let severity = if finding.severity == Severity::Error { "error" } else { "warning" };
            out += &format!("{}: {severity}: {}\n", finding.file, finding.message);
        }
        out += &format!("checked {count} skill{}: ", if count == 1 { "" } else { "s" });
        out += &match (errors, findings.len() - errors) {
            (0, 0) => "no problems\n".to_owned(),
            (errors, warnings) => format!("{errors} errors, {warnings} warnings\n"),
        };
        output::text(&output::clean(&out));
    }
    Ok(if errors == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}
