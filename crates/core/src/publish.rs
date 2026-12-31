//! Publishes a folder of skills to a container registry.

use serde::Serialize;

use crate::{
    Engine, Error, Result,
    lint::{self, Severity},
    source::{Repo, oci::Upload},
};

#[derive(Debug, Serialize)]
pub struct Published {
    pub digest: String,
    pub skills: Vec<String>,
    pub warnings: Vec<String>,
}

/// Publishes every skill in `folder` to `repo`, under `tag`. Skills with errors are refused, as nobody
/// could use them. Only the skills' own files are included.
pub async fn publish(engine: &Engine, folder: &Repo, repo: &Repo, tag: &str) -> Result<Published> {
    if engine.is_offline() {
        return Err(Error::Offline(repo.to_string()));
    }
    let refuse = |reason: String| Error::CannotPublish { folder: folder.to_string(), reason };
    let (count, findings) = lint::check(folder)?;
    if count == 0 {
        return Err(refuse("there are no skills in it".into()));
    }
    if let Some(finding) = findings.iter().find(|finding| finding.severity == Severity::Error) {
        return Err(refuse(format!("{}: {}. `scil lint` lists every problem", finding.file, finding.message)));
    }
    let mut warnings: Vec<_> = findings.iter().map(|f| format!("{}: {}", f.file, f.message)).collect();

    let snapshot = engine.open(folder, None, &|_| {}).await?;
    let skills: Vec<_> = snapshot.index.skills().map(|(_, skill)| skill).collect();
    if skills.is_empty() {
        return Err(refuse("all of its skills are hidden; `scil browse --hidden` says why".into()));
    }
    let mut files = Vec::new();
    for (skill, package) in skills.iter().zip(engine.packages(&snapshot, &skills, true, &|_| {}).await) {
        let mut package = package?;
        warnings.append(&mut package.warnings);
        let at = |path: &str| if skill.path.is_empty() { path.to_owned() } else { format!("{}/{path}", skill.path) };
        files.extend(package.files.iter().map(|file| Upload {
            path: at(&file.path),
            executable: file.executable,
            bytes: file.bytes.to_vec(),
        }));
    }
    let digest = engine.remotes().oci.push(repo, tag, &files).await?;
    Ok(Published { digest, skills: skills.iter().map(|skill| skill.name.clone()).collect(), warnings })
}
