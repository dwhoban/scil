//! Turns a list of files into groups of skills.

pub mod frontmatter;
pub mod manifest;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Serialize;

use crate::{
    source::Repo,
    store::{Tree, TreeEntry},
};
use manifest::{Manifests, Plugin};

pub const SKILL_FILE: &str = "SKILL.md";
/// Skills below these directories are test data, not something to install.
const FIXTURE_DIRS: &[&str] = &["testdata", "fixtures", "__fixtures__", "test-fixtures", "__tests__", "node_modules"];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Skill {
    /// The name to install it under. Always safe as a directory name.
    pub name: String,
    pub description: Option<String>,
    /// Its directory in the repository; empty if the repository itself is the skill.
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Another skill in this repository has the same name.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub duplicate: bool,
    /// The copy to suggest out of several with the same name.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub preferred: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupKind {
    Plugin,
    Category,
    Directory,
}

#[derive(Debug, Clone, Serialize)]
pub struct Group {
    pub name: String,
    pub kind: GroupKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub skills: Vec<Skill>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HiddenReason {
    /// Test data.
    Fixture,
    /// Marked `metadata.internal` by its author.
    Internal,
    /// Inside another skill's directory.
    Nested,
}

#[derive(Debug, Clone, Serialize)]
pub struct HiddenSkill {
    pub reason: HiddenReason,
    #[serde(flatten)]
    pub skill: Skill,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Index {
    pub groups: Vec<Group>,
    pub hidden: Vec<HiddenSkill>,
    pub warnings: Vec<String>,
}

impl Index {
    pub fn skills(&self) -> impl Iterator<Item = (&Group, &Skill)> {
        self.groups.iter().flat_map(|group| group.skills.iter().map(move |skill| (group, skill)))
    }

    /// Every skill a selector could mean, including hidden ones when named exactly.
    pub fn find(&self, selector: &str) -> Vec<&Skill> {
        let all = || self.skills().map(|(_, skill)| skill).chain(self.hidden.iter().map(|h| &h.skill));
        if let Some(skill) = all().find(|skill| !skill.path.is_empty() && skill.path == selector) {
            return vec![skill];
        }
        let visible: Vec<_> = self.skills().map(|(_, skill)| skill).filter(|s| s.name == selector).collect();
        if visible.is_empty() { all().filter(|skill| skill.name == selector).collect() } else { visible }
    }
}

/// The files whose contents [`build`] needs.
pub fn wanted_files(tree: &Tree) -> Vec<&TreeEntry> {
    let dirs: HashSet<&str> =
        skill_dirs(tree).filter_map(|dir| dir.rsplit_once('/')).map(|(parent, _)| parent).collect();
    let wanted = |entry: &&TreeEntry| {
        if !entry.kind.is_file() {
            return false;
        }
        if skill_dir(&entry.path).is_some() {
            return true;
        }
        let Some(root) = manifest::manifest_root(&entry.path) else { return false };
        if in_fixture(&entry.path) {
            return false;
        }
        // Plenty of unrelated tools have a plugin.json, so a bare one must sit beside skills.
        let bare = entry.path.strip_prefix(root).is_some_and(|rest| rest.trim_start_matches('/') == "plugin.json");
        !bare || root.is_empty() || dirs.contains(format!("{root}/skills").as_str())
    };
    tree.entries.iter().filter(wanted).collect()
}

/// Symlinked skill directories are other names for a skill found elsewhere, so they are not listed.
pub fn skill_dirs(tree: &Tree) -> impl Iterator<Item = &str> {
    tree.entries.iter().filter(|entry| entry.kind.is_file()).filter_map(|entry| skill_dir(&entry.path))
}

pub(crate) fn skill_dir(path: &str) -> Option<&str> {
    match path.strip_suffix(SKILL_FILE)? {
        "" => Some(""),
        dir => dir.strip_suffix('/'),
    }
}

fn in_fixture(path: &str) -> bool {
    path.rsplit_once('/').is_some_and(|(parents, _)| parents.split('/').any(|part| FIXTURE_DIRS.contains(&part)))
}

/// Groups the skills in `tree`. `files` holds the contents of [`wanted_files`] by path.
pub fn build<B: AsRef<[u8]>>(repo: &Repo, tree: &Tree, files: &HashMap<String, B>) -> Index {
    let mut manifests = Manifests::default();
    for entry in wanted_files(tree) {
        if let Some(content) = files.get(&entry.path) {
            manifests.add(repo, &entry.path, content.as_ref());
        }
    }
    let Manifests { plugins, mut warnings } = manifests.finish();

    let dirs: BTreeSet<&str> = skill_dirs(tree).collect();
    let mut groups: BTreeMap<(usize, GroupKind, String), Group> = BTreeMap::new();
    let mut hidden = Vec::new();
    for dir in &dirs {
        let file = if dir.is_empty() { SKILL_FILE.to_owned() } else { format!("{dir}/{SKILL_FILE}") };
        let header = files.get(&file).map(|content| frontmatter::parse(content.as_ref())).unwrap_or_default();
        if header.malformed {
            warnings.push(format!("{file}: the header is not valid YAML; read it as plain text"));
        }
        let folder = dir.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(repo.name());
        let Some(name) = header.name.as_deref().and_then(slug).or_else(|| slug(folder)) else {
            warnings.push(format!("{file}: skipped, because it has no usable name"));
            continue;
        };
        let (container, category) = container(dir);
        let skill = Skill {
            name,
            description: header.description,
            path: (*dir).to_owned(),
            category: category.map(str::to_owned),
            duplicate: false,
            preferred: false,
        };

        let owner = owner(&plugins, dir);
        let named_by_plugin = owner.is_some_and(|(_, plugin)| plugin.claims.contains(*dir));
        let reason = if header.internal {
            Some(HiddenReason::Internal)
        } else if named_by_plugin {
            None
        } else if in_fixture(dir) {
            Some(HiddenReason::Fixture)
        } else if ancestors(dir).any(|parent| dirs.contains(parent)) {
            Some(HiddenReason::Nested)
        } else {
            None
        };
        if let Some(reason) = reason {
            hidden.push(HiddenSkill { reason, skill });
            continue;
        }

        let (order, group) = match (owner, category) {
            (Some((order, plugin)), _) => (
                order,
                Group {
                    name: plugin.name.clone(),
                    kind: GroupKind::Plugin,
                    path: plugin.root.clone(),
                    description: plugin.description.clone(),
                    skills: vec![],
                },
            ),
            (None, Some(category)) => (
                usize::MAX,
                Group {
                    name: category.trim_start_matches('.').to_owned(),
                    kind: GroupKind::Category,
                    path: format!("{container}/{category}"),
                    description: None,
                    skills: vec![],
                },
            ),
            (None, None) => (
                usize::MAX,
                Group {
                    name: if container.is_empty() { repo.name().to_owned() } else { container.to_owned() },
                    kind: GroupKind::Directory,
                    path: container.to_owned(),
                    description: None,
                    skills: vec![],
                },
            ),
        };
        groups.entry((order, group.kind, group.path.clone())).or_insert(group).skills.push(skill);
    }

    let mut groups: Vec<_> = groups.into_values().collect();
    for group in &mut groups {
        group.skills.sort_by(|a, b| (&a.category, &a.name, &a.path).cmp(&(&b.category, &b.name, &b.path)));
    }
    mark_duplicates(&mut groups);
    Index { groups, hidden, warnings }
}

/// The plugin with the most specific claim on a skill.
fn owner<'a>(plugins: &'a [Plugin], dir: &str) -> Option<(usize, &'a Plugin)> {
    let claims = plugins.iter().enumerate().flat_map(|(i, plugin)| plugin.claims.iter().map(move |c| (i, plugin, c)));
    claims
        .filter(|(_, _, claim)| contains(claim, dir))
        // On a tie, the plugin declared first wins.
        .max_by_key(|(i, _, claim)| (claim.len(), std::cmp::Reverse(*i)))
        .map(|(i, plugin, _)| (i, plugin))
}

fn contains(parent: &str, path: &str) -> bool {
    parent.is_empty() || path.strip_prefix(parent).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Parent directories, except the root: a skill at the root does not hide the rest of the repository.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(i, _)| &path[..i])
}

/// Splits `skills/engineering/tdd` into its `skills` directory and the `engineering` category.
fn container(dir: &str) -> (&str, Option<&str>) {
    let Some((parent, _)) = dir.rsplit_once('/') else { return ("", None) };
    if parent == "skills" || parent.ends_with("/skills") {
        return (parent, None);
    }
    let end = match parent.rfind("/skills/") {
        Some(start) => start + "/skills".len(),
        None if parent.starts_with("skills/") => "skills".len(),
        None => return (parent, None),
    };
    (&parent[..end], Some(&parent[end + 1..]))
}

fn mark_duplicates(groups: &mut [Group]) {
    let mut copies: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    for (g, group) in groups.iter().enumerate() {
        for (s, skill) in group.skills.iter().enumerate() {
            copies.entry(skill.name.clone()).or_default().push((g, s));
        }
    }
    for copies in copies.into_values().filter(|copies| copies.len() > 1) {
        // Groups are sorted with plugins first, so the first copy is the published one if there is one.
        for (i, (g, s)) in copies.into_iter().enumerate() {
            groups[g].skills[s].duplicate = true;
            groups[g].skills[s].preferred = i == 0;
        }
    }
}

/// Makes a name safe to use as a directory. `None` if nothing usable is left.
pub fn slug(name: &str) -> Option<String> {
    let mut slug = String::new();
    for c in name.trim().chars() {
        match c.to_ascii_lowercase() {
            c @ ('a'..='z' | '0'..='9' | '.' | '_') => slug.push(c),
            _ if !slug.ends_with('-') => slug.push('-'),
            _ => {}
        }
    }
    let slug = slug.trim_matches(['-', '.']);
    (!slug.is_empty() && slug.len() <= 100).then(|| slug.to_owned())
}
