//! `.agents/skills.lock.json`: what is installed, and exactly where it came from.

use std::{
    collections::BTreeMap,
    path::{Component, Path},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    Error, Result,
    cosign::Signer,
    store::files::{read_optional, write_atomic},
};

const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockFile {
    pub version: u32,
    #[serde(default)]
    pub entries: Vec<LockEntry>,
    /// Fields written by newer versions of scil, kept as they are.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryType {
    Skill,
    Ref,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    /// Follow the newest version, or the default branch if there is none.
    Auto,
    /// Stay on the reference the user named.
    Pin,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockSource {
    pub kind: String,
    pub id: String,
    pub path: String,
}

/// The version a skill had before its last update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Previous {
    #[serde(rename = "ref")]
    pub reference: String,
    pub commit: String,
    pub path: String,
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub own_copies: BTreeMap<String, OwnCopy>,
}

/// A copy of a skill that its author made for one agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnCopy {
    /// Its directory in the repository.
    pub path: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LockEntry {
    pub kind: EntryType,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub source: LockSource,
    /// A tag, branch or commit. `HEAD` means the default branch, whatever it is called.
    #[serde(rename = "ref")]
    pub reference: String,
    pub commit: String,
    pub policy: Policy,
    pub content_hash: String,
    pub targets: Vec<String>,
    pub installed_at: String,
    /// The skill is a link to its folder, so it has no contents of its own to check.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub linked: bool,
    /// The skill's own name, if it was installed under another one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Previous>,
    /// Who has to have signed every version of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<Signer>,
    /// Agents get the copy that was written for them, where there is one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub per_agent: bool,
    /// Those copies, by agent.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub own_copies: BTreeMap<String, OwnCopy>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl LockEntry {
    /// The name the skill has in its repository.
    pub fn source_name(&self) -> &str {
        self.original_name.as_deref().unwrap_or(&self.name)
    }
}

impl Default for LockFile {
    fn default() -> Self {
        Self { version: VERSION, entries: vec![], other: Map::new() }
    }
}

impl LockFile {
    pub fn read(path: &Path) -> Result<Self> {
        let Some(bytes) = read_optional(path)? else { return Ok(Self::default()) };
        let bad = |reason: String| Error::BadLock { path: path.to_owned(), reason };
        let lock: Self = serde_json::from_slice(&bytes).map_err(|e| bad(e.to_string()))?;
        if lock.version != VERSION {
            return Err(bad(format!("version {} needs a newer scil", lock.version)));
        }
        // Lock files arrive with cloned projects, and names become paths that scil replaces and deletes.
        if let Some(entry) = lock.entries.iter().find(|e| !is_file_name(&e.name)) {
            return Err(bad(format!("{:?} is not a usable name", entry.name)));
        }
        let earlier = lock.entries.iter().filter_map(|e| e.previous.as_ref()).flat_map(|p| p.own_copies.keys());
        let agents = lock.entries.iter().flat_map(|e| e.own_copies.keys()).chain(earlier);
        if let Some(agent) = agents.into_iter().find(|agent| !is_file_name(agent)) {
            return Err(bad(format!("{agent:?} is not a usable agent")));
        }
        Ok(lock)
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        let mut json = serde_json::to_vec_pretty(self).expect("lock files serialize");
        json.push(b'\n');
        write_atomic(path, &json)
    }

    pub fn skill(&self, name: &str) -> Option<&LockEntry> {
        self.entries.iter().find(|e| e.kind == EntryType::Skill && e.name == name)
    }

    pub fn skills(&self) -> impl Iterator<Item = &LockEntry> {
        self.entries.iter().filter(|e| e.kind == EntryType::Skill)
    }

    pub(crate) fn skill_mut(&mut self, name: &str) -> Option<&mut LockEntry> {
        self.entries.iter_mut().find(|e| e.kind == EntryType::Skill && e.name == name)
    }

    pub(crate) fn remove_skill(&mut self, name: &str) {
        self.entries.retain(|e| e.kind != EntryType::Skill || e.name != name);
    }

    /// Adds or replaces an entry, keeping the order stable so diffs stay small.
    pub fn upsert(&mut self, entry: LockEntry) {
        self.entries.retain(|e| (e.kind, &e.name) != (entry.kind, &entry.name));
        self.entries.push(entry);
        self.entries.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    }
}

pub fn is_file_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    !name.contains(['/', '\\', ':', '\0']) && matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_names_that_are_not_plain_file_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock.json");
        for name in ["", ".", "..", "../../x", "/x", "a/b", "a/", "a\\\\b", "C:x"] {
            std::fs::write(&path, LOCK.replace(r#""name": "x""#, &format!(r#""name": "{name}""#))).unwrap();
            assert!(matches!(LockFile::read(&path), Err(Error::BadLock { .. })), "{name}");
        }
    }

    const LOCK: &str = r#"{
  "version": 1,
  "entries": [
    {
      "kind": "skill",
      "name": "x",
      "source": {
        "kind": "github",
        "id": "o/r",
        "path": "skills/x"
      },
      "ref": "HEAD",
      "commit": "c",
      "policy": "auto",
      "contentHash": "blake3:0",
      "targets": [
        "opencode"
      ],
      "installedAt": "2026-12-30T10:12:00Z",
      "future": [
        "from-the-future"
      ]
    }
  ],
  "extra": true
}
"#;

    #[test]
    fn keeps_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock.json");
        std::fs::write(&path, LOCK).unwrap();
        LockFile::read(&path).unwrap().write(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LOCK);
    }

    #[test]
    fn refuses_newer_versions_and_treats_missing_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock.json");
        assert_eq!(LockFile::read(&path).unwrap(), LockFile::default());
        std::fs::write(&path, r#"{"version": 2}"#).unwrap();
        assert!(matches!(LockFile::read(&path), Err(Error::BadLock { .. })));
    }
}
