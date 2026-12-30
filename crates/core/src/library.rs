//! Installed skills, arranged like a repository's so both can be shown the same way.

use std::fs;

use crate::{
    index::{Group, GroupKind, Index, SKILL_FILE, Skill, frontmatter},
    lock::LockEntry,
    scope::Location,
};

/// Groups installed skills by the repository they came from.
pub fn index(location: &Location, entries: &[LockEntry]) -> Index {
    let mut index = Index::default();
    for entry in entries {
        let dir = location.skills_dir().join(&entry.name);
        let description = match fs::read(dir.join(SKILL_FILE)) {
            Ok(content) => frontmatter::parse(&content).description,
            Err(_) if !dir.exists() => Some("The files are already gone; only the lock file entry is left.".to_owned()),
            Err(_) => None,
        };
        let skill = Skill {
            name: entry.name.clone(),
            description,
            path: entry.source.path.clone(),
            category: None,
            duplicate: false,
            preferred: false,
        };
        match index.groups.iter_mut().find(|group| group.name == entry.source.id) {
            Some(group) => group.skills.push(skill),
            None => index.groups.push(Group {
                name: entry.source.id.clone(),
                kind: GroupKind::Directory,
                path: String::new(),
                description: None,
                skills: vec![skill],
            }),
        }
    }
    index.groups.sort_by(|a, b| a.name.cmp(&b.name));
    index
}
