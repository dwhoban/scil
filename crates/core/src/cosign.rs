//! Signs and verifies published skills with the `cosign` command.

use std::process::Stdio;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::{
    Error, Result,
    scope::Location,
    source::{Repo, is_digest},
};

/// Who must have signed something before it is installed. Kept in the lock file, so that updates are
/// held to it as well.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", untagged)]
pub enum Signer {
    /// The holder of a private key. This is the path or address of the public one.
    /// Relative ones start with `./` and are inside the project.
    Key { key: String },
    /// A person or workflow, as confirmed by an identity provider.
    Identity { identity: String, issuer: String },
}

impl Signer {
    /// `key` is a path from the current directory, or an address that cosign understands.
    pub fn key(key: &str, location: &Location) -> Result<Self> {
        if key.contains("://") {
            return Ok(Self::Key { key: key.to_owned() });
        }
        let cwd = std::env::current_dir().map_err(Error::io("."))?;
        let file = Repo::folder(key, &cwd);
        if !std::path::Path::new(&file.path).is_file() {
            return Err(Error::io(&file.path)(std::io::ErrorKind::NotFound.into()));
        }
        Ok(Self::Key { key: file.id(location) })
    }
}

/// Fails unless `signer` signed exactly this digest.
pub async fn verify(repo: &Repo, digest: &str, signer: &Signer, location: &Location) -> Result<()> {
    if !is_digest(digest) {
        let reason = "only skills from a registry (oci://) can be signed".to_owned();
        return Err(Error::NotVerified { repo: repo.to_string(), reason });
    }
    let mut args = vec!["verify".to_owned()];
    match signer {
        Signer::Key { key } if key.contains("://") => args.push(format!("--key={key}")),
        Signer::Key { key } => args.push(format!("--key={}", Repo::folder(key, &location.root).path)),
        Signer::Identity { identity, issuer } => {
            args.push(format!("--certificate-identity={identity}"));
            args.push(format!("--certificate-oidc-issuer={issuer}"));
        }
    }
    args.push(image(repo, digest));
    run(&args, false).await.map_err(|reason| Error::NotVerified { repo: repo.to_string(), reason })
}

/// Signs a digest, with a private key or else by logging in.
pub async fn sign(repo: &Repo, digest: &str, key: Option<&str>) -> Result<()> {
    let mut args = vec!["sign".to_owned(), "--yes".to_owned()];
    args.extend(key.map(|key| format!("--key={key}")));
    args.push(image(repo, digest));
    run(&args, true).await.map_err(|reason| Error::NotSigned { repo: repo.to_string(), reason })
}

/// Tags can move between checking and downloading, but digests cannot.
fn image(repo: &Repo, digest: &str) -> String {
    format!("{}/{}@{digest}", repo.host, repo.path)
}

/// Signing may ask for a password or show a web address, so then the user sees everything.
async fn run(args: &[String], interactive: bool) -> Result<(), String> {
    let mut command = Command::new("cosign");
    command.args(args).stdout(Stdio::null());
    if !interactive {
        command.stdin(Stdio::null()).stderr(Stdio::piped());
    }
    let missing = "this needs the `cosign` command: https://docs.sigstore.dev/cosign/system_config/installation/";
    let child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => missing.to_owned(),
        _ => error.to_string(),
    })?;
    let output = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr);
    let line = message.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("cosign failed");
    Err(line.trim_start_matches("Error: ").to_owned())
}
