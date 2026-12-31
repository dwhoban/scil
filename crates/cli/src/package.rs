use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::Args;
use scil_core::{
    cosign, publish,
    source::{Kind, SourceSpec, is_digest},
};
use serde_json::json;

use crate::{App, output};

#[derive(Args)]
pub struct PackageArgs {
    /// The folder with the skills, such as ./skills
    folder: String,
    /// Where to publish them, as in oci://ghcr.io/owner/skills:v1.0.0
    #[arg(value_name = "OCI")]
    to: SourceSpec,
    /// Sign with this private key, which `cosign generate-key-pair` makes
    #[arg(long, value_name = "KEY", conflicts_with = "sign_keyless")]
    sign_key: Option<String>,
    /// Sign as yourself, or as the CI workflow this runs in. This is recorded in a public log
    #[arg(long)]
    sign_keyless: bool,
}

pub async fn run(app: &App, args: &PackageArgs) -> Result<ExitCode> {
    let folder = output::folder(&args.folder)?;
    let SourceSpec { repo, reference, skill } = &args.to;
    let tag = reference.as_deref().filter(|tag| !is_digest(tag));
    let (Kind::Oci, Some(tag), None) = (repo.kind, tag, skill) else {
        bail!("name a registry, repository and tag, as in oci://ghcr.io/owner/skills:v1.0.0");
    };
    let published = publish::publish(&app.engine, &folder, repo, tag).await?;
    output::warn(&published.warnings);
    let signed = args.sign_keyless || args.sign_key.is_some();
    if signed {
        cosign::sign(repo, &published.digest, args.sign_key.as_deref()).await?;
    }
    if app.json {
        output::json(&json!({
            "source": repo.to_string(),
            "ref": tag,
            "digest": published.digest,
            "skills": published.skills,
            "signed": signed,
        }));
    } else {
        let names: Vec<_> = published.skills.iter().map(String::as_str).collect();
        let mut out = output::list(if signed { "published and signed" } else { "published" }, &names, "");
        out += &format!("{repo}:{tag}\n{}\n", published.digest);
        output::text(&output::clean(&out));
    }
    Ok(ExitCode::SUCCESS)
}
