//! Plugin manifests, which say how a repository's skills belong together.

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

use crate::source::{Kind, Repo};

/// Directories that hold `plugin.json` and `marketplace.json`, relative to the plugin or repository root.
const MANIFEST_DIRS: &[&str] =
    &[".claude-plugin", ".agents/plugins", ".codex-plugin", ".cursor-plugin", ".antigravity-plugin"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    pub description: Option<String>,
    /// Directory in the repository; empty for the repository root.
    pub root: String,
    /// Skill directories, or directories of skills, that belong to the plugin.
    pub claims: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub struct Manifests {
    pub plugins: Vec<Plugin>,
    pub warnings: Vec<String>,
}

#[derive(Deserialize)]
struct Marketplace {
    #[serde(default)]
    metadata: Metadata,
    #[serde(default)]
    plugins: Vec<Value>,
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(rename = "pluginRoot")]
    plugin_root: Option<String>,
}

#[derive(Deserialize)]
struct Declaration {
    name: String,
    description: Option<String>,
    #[serde(default)]
    source: Value,
    #[serde(default)]
    skills: Value,
}

/// The directory a manifest speaks for, if `path` is one we understand.
pub fn manifest_root(path: &str) -> Option<&str> {
    let (dir, file) = path.rsplit_once('/').unwrap_or(("", path));
    if !matches!(file, "plugin.json" | "marketplace.json") {
        return None;
    }
    for known in MANIFEST_DIRS {
        if let Some(root) = dir.strip_suffix(known)
            && (root.is_empty() || root.ends_with('/'))
        {
            return Some(root.trim_end_matches('/'));
        }
    }
    (file == "plugin.json").then_some(dir)
}

impl Manifests {
    pub fn add(&mut self, repo: &Repo, path: &str, content: &[u8]) {
        let Some(root) = manifest_root(path) else { return };
        let result = if path.ends_with("marketplace.json") {
            self.add_marketplace(repo, root, content)
        } else {
            serde_json::from_slice(content).map(|plugin| self.add_plugin(root.to_owned(), plugin))
        };
        if let Err(error) = result {
            self.warnings.push(format!("ignored {path}: {error}"));
        }
    }

    fn add_marketplace(&mut self, repo: &Repo, root: &str, content: &[u8]) -> serde_json::Result<()> {
        let market: Marketplace = serde_json::from_slice(content)?;
        for plugin in market.plugins {
            let plugin: Declaration = serde_json::from_value(plugin)?;
            let base = market.metadata.plugin_root.as_deref();
            // Plugins that live in another repository have nothing for us to group.
            if let Some(plugin_root) = local_root(repo, root, base, &plugin.source) {
                self.add_plugin(plugin_root, plugin);
            }
        }
        Ok(())
    }

    /// Several manifests often describe one plugin for different agents; merge them.
    fn add_plugin(&mut self, root: String, declared: Declaration) {
        let paths: Vec<&str> = match &declared.skills {
            Value::String(path) => vec![path],
            Value::Array(paths) => paths.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        let claims: Vec<_> = paths.iter().filter_map(|path| join(&root, path)).collect();
        let index = self.plugins.iter().position(|p| p.name == declared.name && p.root == root);
        let plugin = match index {
            Some(index) => &mut self.plugins[index],
            None => {
                self.plugins.push(Plugin { name: declared.name, description: None, root, claims: BTreeSet::new() });
                self.plugins.last_mut().expect("just pushed")
            }
        };
        plugin.description = plugin.description.take().or(declared.description);
        plugin.claims.extend(claims);
    }

    /// Plugins that list no skills own the ones in their `skills` directory.
    pub fn finish(mut self) -> Self {
        for plugin in &mut self.plugins {
            if plugin.claims.is_empty() {
                plugin.claims.extend(join(&plugin.root, "skills"));
                if !plugin.root.is_empty() {
                    plugin.claims.insert(plugin.root.clone());
                }
            }
        }
        self
    }
}

fn local_root(repo: &Repo, root: &str, base: Option<&str>, source: &Value) -> Option<String> {
    let path = match source {
        Value::Null => ".",
        Value::String(path) => {
            return match base {
                Some(base) if !path.starts_with('.') => join(&join(root, base)?, path),
                _ => join(root, path),
            };
        }
        Value::Object(source) => {
            let get = |key: &str| source.get(key).and_then(Value::as_str);
            let same_repo = |remote: &str| {
                let id = remote.trim_end_matches('/').trim_end_matches(".git");
                let id = match id.strip_prefix("https://") {
                    Some(url) => url.split_once('/').filter(|(host, _)| *host == repo.host).map(|(_, path)| path),
                    // A bare owner/repo is always on GitHub.
                    None => (repo.kind == Kind::GitHub).then_some(id),
                };
                id.is_some_and(|id| id.eq_ignore_ascii_case(&repo.path))
            };
            match (get("url").or(get("repo")), get("path")) {
                (Some(remote), path) if same_repo(remote) => path.unwrap_or("."),
                (None, Some(path)) => path,
                _ => return None,
            }
        }
        _ => return None,
    };
    join(root, path)
}

/// Joins repository paths. `None` if the result would leave the repository.
pub fn join(base: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    if path.starts_with('/') {
        return None;
    }
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> Repo {
        Repo::github("o/r")
    }

    #[test]
    fn finds_manifest_roots() {
        assert_eq!(manifest_root(".claude-plugin/plugin.json"), Some(""));
        assert_eq!(manifest_root(".agents/plugins/marketplace.json"), Some(""));
        assert_eq!(manifest_root("plugins/a/.codex-plugin/plugin.json"), Some("plugins/a"));
        assert_eq!(manifest_root("plugins/a/plugin.json"), Some("plugins/a"));
        assert_eq!(manifest_root("plugins/a/marketplace.json"), None);
        assert_eq!(manifest_root("x.claude-plugin/marketplace.json"), None);
    }

    #[test]
    fn joins_without_leaving_the_repository() {
        assert_eq!(join("a/b", "../c/./d").as_deref(), Some("a/c/d"));
        assert_eq!(join("", "./").as_deref(), Some(""));
        assert_eq!(join("a", "../../b"), None);
        assert_eq!(join("a", "/etc"), None);
    }

    #[test]
    fn resolves_every_kind_of_plugin_source() {
        let mut manifests = Manifests::default();
        manifests.add(
            &repo(),
            ".claude-plugin/marketplace.json",
            br#"{"metadata": {"pluginRoot": "./plugins"}, "plugins": [
                {"name": "bare", "source": "a", "skills": ["./skills/x"]},
                {"name": "relative", "source": "./b"},
                {"name": "local", "source": {"source": "local", "path": "./c"}},
                {"name": "self", "source": {"source": "url", "url": "https://github.com/O/r.git"}},
                {"name": "elsewhere", "source": {"source": "github", "repo": "other/repo"}},
                {"name": "escape", "source": "../../d"}
            ]}"#,
        );
        let roots: Vec<_> = manifests.plugins.iter().map(|p| (p.name.as_str(), p.root.as_str())).collect();
        assert_eq!(roots, [("bare", "plugins/a"), ("relative", "b"), ("local", "c"), ("self", "")]);
        assert_eq!(manifests.plugins[0].claims.first().unwrap(), "plugins/a/skills/x");
    }

    #[test]
    fn reports_broken_manifests() {
        let mut manifests = Manifests::default();
        manifests.add(&repo(), "plugin.json", b"{");
        assert_eq!(manifests.warnings.len(), 1);
    }
}
