//! Checks skills before they are published, against https://agentskills.io/specification.

use std::{collections::HashSet, path::Path};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::{
    Error, Result,
    index::{self, SKILL_FILE, frontmatter},
    source::{Repo, local},
};

const MAX_NAME: usize = 64;
const MAX_DESCRIPTION: usize = 1024;
const MAX_COMPATIBILITY: usize = 500;
/// Agents load the whole file at once, so long ones belong in separate files.
const MAX_LINES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub file: String,
    pub severity: Severity,
    pub message: String,
}

/// Checks every skill in a folder. Returns how many there are, and what is wrong with them.
pub fn check(folder: &Repo) -> Result<(usize, Vec<Finding>)> {
    let tree = local::tree(folder)?;
    let files: HashSet<&str> = tree.entries.iter().map(|entry| entry.path.as_str()).collect();
    let mut findings = Vec::new();
    let mut count = 0;
    for dir in index::skill_dirs(&tree) {
        count += 1;
        let file = if dir.is_empty() { SKILL_FILE.to_owned() } else { format!("{dir}/{SKILL_FILE}") };
        let path = Path::new(&folder.path).join(&file);
        let content = std::fs::read(&path).map_err(Error::io(&path))?;
        let folder_name = dir.rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(folder.name());
        let found = check_skill(&content, folder_name, |link| {
            index::manifest::join(dir, link).is_none_or(|path| path.is_empty() || files.contains(path.as_str()))
        });
        findings.extend(found.into_iter().map(|(severity, message)| Finding { file: file.clone(), severity, message }));
    }
    Ok((count, findings))
}

fn check_skill(content: &[u8], folder: &str, exists: impl Fn(&str) -> bool) -> Vec<(Severity, String)> {
    let mut found = Vec::new();
    let mut error = |message: String| found.push((Severity::Error, message));
    let Ok(text) = std::str::from_utf8(content) else {
        error("it is not UTF-8 text".into());
        return found;
    };
    let header = match frontmatter::map(text) {
        Ok(header) => header,
        Err(reason) => {
            error(reason);
            return found;
        }
    };

    match string(&header, "name") {
        Err(reason) => error(reason),
        Ok(name) => {
            let simple = name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            if !simple || name.starts_with('-') || name.ends_with('-') || name.contains("--") {
                error(format!(
                    "the name `{name}` may only have lowercase letters, digits and single dashes between them"
                ));
            }
            if name.len() > MAX_NAME {
                error(format!("the name is longer than {MAX_NAME} characters"));
            }
            if name != folder {
                error(format!("the name `{name}` is not the name of its folder, `{folder}`"));
            }
        }
    }
    match string(&header, "description") {
        Err(reason) => error(reason),
        Ok(text) if text.chars().count() > MAX_DESCRIPTION => {
            error(format!("the description is longer than {MAX_DESCRIPTION} characters"));
        }
        Ok(_) => {}
    }
    if header.contains_key("compatibility") {
        match string(&header, "compatibility") {
            Err(reason) => error(reason),
            Ok(text) if text.chars().count() > MAX_COMPATIBILITY => {
                error(format!("`compatibility` is longer than {MAX_COMPATIBILITY} characters"));
            }
            Ok(_) => {}
        }
    }

    let body = frontmatter::body(text);
    let mut warn = |message: String| found.push((Severity::Warning, message));
    if body.trim().is_empty() {
        warn("there are no instructions below the header".into());
    }
    let lines = text.lines().count();
    if lines > MAX_LINES {
        warn(format!("it has {lines} lines; agents read all of it, so move details to other files"));
    }
    for link in links(body).filter(|link| !exists(link)) {
        warn(format!("it links to `{link}`, which does not exist"));
    }
    found
}

fn string<'a>(header: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    match header.get(key) {
        None | Some(Value::Null) => Err(format!("there is no {key}")),
        Some(Value::String(text)) if text.trim().is_empty() => Err(format!("the {key} is empty")),
        Some(Value::String(text)) => Ok(text.trim()),
        Some(_) => Err(format!("the {key} is not text; put it in quotes")),
    }
}

/// Files that Markdown links lead to, leaving out code, websites and places within the page.
fn links(body: &str) -> impl Iterator<Item = &str> {
    let mut in_code = false;
    let prose = body.lines().filter(move |line| {
        let fence = line.trim_start().starts_with("```");
        in_code ^= fence;
        !in_code && !fence
    });
    prose.flat_map(|line| line.split("](").skip(1)).filter_map(|rest| {
        let target = rest.split([')', ' ', '#']).next()?;
        let is_file = !target.is_empty() && !target.contains(':') && !target.starts_with(['/', '<', '$', '{']);
        is_file.then_some(target)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(content: &str) -> Vec<String> {
        let exists = |link: &str| link == "docs/a.md";
        check_skill(content.as_bytes(), "tdd", exists).into_iter().map(|(_, message)| message).collect()
    }

    #[test]
    fn accepts_a_good_skill() {
        let good = "---\nname: tdd\ndescription: Tests first\n---\nSee [a](docs/a.md#x) and [web](https://x.y).\n";
        assert_eq!(messages(good), Vec::<String>::new());
    }

    #[test]
    fn explains_what_is_wrong() {
        let has = |content: &str, expected: &str| {
            let found = messages(content);
            assert!(found.iter().any(|message| message.contains(expected)), "{expected}: {found:?}");
        };
        has("no header", "no header");
        has("---\nname: [\n---\n", "not valid YAML");
        has("---\nname: tdd\n---\nx", "there is no description");
        has("---\nname: 12\ndescription: x\n---\nx", "not text");
        has("---\nname: TDD_\ndescription: x\n---\nx", "lowercase");
        has("---\nname: other\ndescription: x\n---\nx", "not the name of its folder");
        has("---\nname: tdd\ndescription: x\n---\n", "no instructions");
        has("---\nname: tdd\ndescription: x\n---\n[b](docs/b.md)", "`docs/b.md`, which does not exist");
        assert!(messages("---\nname: tdd\ndescription: x\n---\n```\n[b](b.md)\n```").is_empty());
    }
}
