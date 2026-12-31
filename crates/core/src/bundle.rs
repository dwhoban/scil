//! `skills.toml`: a list of skills to share, written and read by people.

use serde::{Deserialize, Serialize};

use crate::{
    Error, Result,
    cosign::Signer,
    index::slug,
    install::agents,
    lock::{LockEntry, Policy},
    scope::Location,
    source::{Kind, Repo, SourceSpec},
};

pub const FILE: &str = "skills.toml";
const VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    version: u32,
    #[serde(default, rename = "skill")]
    pub skills: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// As given to `scil add`, such as `owner/repo@ref#skill`.
    pub source: String,
    #[serde(default, rename = "as", skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Agents that need links.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, rename = "per-agent", skip_serializing_if = "std::ops::Not::not")]
    pub per_agent: bool,
    /// Who must have signed it. Keys should be web addresses, as files are not shared with the list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<Signer>,
}

impl Bundle {
    /// Lists installed skills. Also returns the names of those that only exist on this machine.
    pub fn of(entries: &[LockEntry], location: &Location) -> (Self, Vec<String>) {
        let mut skills = Vec::new();
        let mut left_out = Vec::new();
        for entry in entries {
            if Repo::of(entry, location).is_ok_and(|repo| repo.is_local()) {
                left_out.push(entry.name.clone());
                continue;
            }
            let reference = if entry.policy == Policy::Pin && entry.source.kind != Kind::Plugin.as_str() {
                format!("@{}", entry.reference)
            } else {
                String::new()
            };
            // A skill at the top of a repository has no path.
            let skill = if entry.source.path.is_empty() { entry.source_name() } else { &entry.source.path };
            let needed = entry.targets.iter().filter(|id| *id != agents::DEFAULT);
            skills.push(Item {
                source: format!("{}{reference}#{skill}", entry.source.id),
                name: entry.original_name.is_some().then(|| entry.name.clone()),
                agents: needed.cloned().collect(),
                tags: entry.tags.clone(),
                signer: entry.signer.clone(),
                per_agent: entry.per_agent,
            });
        }
        (Self { version: VERSION, skills }, left_out)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("bundles serialize")
    }

    pub fn parse(text: &str) -> Result<Self> {
        let bad = |reason: String| Error::BadBundle(reason);
        let bundle: Self = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
        if bundle.version != VERSION {
            return Err(bad(format!("version {} needs a newer scil", bundle.version)));
        }
        for item in &bundle.skills {
            item.spec()?;
            if let Some(name) = item.name.as_ref().filter(|name| slug(name).as_ref() != Some(name)) {
                return Err(bad(format!("`{name}` is not a usable name")));
            }
        }
        Ok(bundle)
    }
}

impl Item {
    /// Where the skill is. Bundles come from other people, so they cannot name folders here.
    pub fn spec(&self) -> Result<SourceSpec> {
        let spec: SourceSpec = self.source.parse()?;
        if spec.repo.is_local() || spec.skill.is_none() {
            return Err(Error::BadBundle(format!(
                "`{}` is not a skill in a repository, as in owner/repo#skill",
                self.source
            )));
        }
        Ok(spec)
    }

    /// Whether this is an installed skill, whatever its version.
    pub fn is(&self, entry: &LockEntry, location: &Location) -> bool {
        let Ok(spec) = self.spec() else { return false };
        let skill = spec.skill.as_deref().unwrap_or_default();
        let same_name = self.name.as_ref().map_or(entry.original_name.is_none(), |name| *name == entry.name);
        same_name
            && spec.repo.is_source_of(entry, location)
            && (skill == entry.source.path || skill == entry.source_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_folders_and_whole_repositories() {
        let parse = |source: &str| Bundle::parse(&format!("version = 1\n[[skill]]\nsource = \"{source}\""));
        assert!(parse("o/r@v1#a").is_ok());
        for bad in ["./x#a", "~/x#a", "/etc#a", "o/r", "nonsense"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(Bundle::parse("version = 2").is_err());
        assert!(Bundle::parse("version = 1\n[[skill]]\nsource = \"o/r#a\"\nas = \"../x\"").is_err());
    }
}
