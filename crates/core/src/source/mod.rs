//! Where skills come from.

pub mod github;

use std::{fmt, str::FromStr};

use serde::Serialize;

use crate::{Error, Result};

/// A GitHub repository. The names are checked, so they are safe in URLs and paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repo {
    pub owner: String,
    pub name: String,
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// What a user typed: `owner/repo[@ref][#skill]` or a github.com URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpec {
    pub repo: Repo,
    pub reference: Option<String>,
    /// A skill name, or its path in the repository.
    pub skill: Option<String>,
}

impl FromStr for SourceSpec {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self> {
        let bad = |reason| Error::InvalidSource { input: input.to_owned(), reason };
        let (rest, mut skill) = match input.split_once('#') {
            Some((_, "")) => return Err(bad("nothing after `#`")),
            Some((rest, skill)) => (rest, Some(skill.trim_matches('/').to_owned())),
            None => (input, None),
        };

        let url_path = ["https://", "http://"].iter().find_map(|scheme| rest.strip_prefix(scheme));
        let path = match url_path {
            Some(url) => {
                let url = url.strip_prefix("www.").unwrap_or(url);
                url.strip_prefix("github.com/").ok_or(bad("only github.com is supported so far"))?
            }
            None => rest.strip_prefix("github.com/").unwrap_or(rest),
        };

        let (path, mut reference) = match path.split_once('@') {
            Some((_, "")) => return Err(bad("nothing after `@`")),
            Some((path, reference)) => (path, Some(reference.to_owned())),
            None => (path, None),
        };

        let mut parts = path.trim_end_matches('/').split('/');
        let (Some(owner), Some(name)) = (parts.next(), parts.next()) else {
            return Err(bad("expected owner/repo"));
        };
        let name = name.strip_suffix(".git").unwrap_or(name);
        if !is_safe_name(owner) || !is_safe_name(name) {
            return Err(bad("expected owner/repo"));
        }

        // github.com/owner/repo/tree/<ref>/<path>
        let tail: Vec<_> = parts.collect();
        match tail.as_slice() {
            [] => {}
            ["tree" | "blob", tree_ref, path @ ..] if url_path.is_some() && reference.is_none() => {
                reference = Some((*tree_ref).to_owned());
                let path = path.join("/");
                let path = path.strip_suffix("SKILL.md").unwrap_or(&path).trim_end_matches('/');
                if skill.is_none() && !path.is_empty() {
                    skill = Some(path.to_owned());
                }
            }
            _ => return Err(bad("expected owner/repo[@ref][#skill]")),
        }

        if reference.as_ref().is_some_and(|r| r.contains(|c: char| c.is_whitespace() || c.is_control())) {
            return Err(bad("a branch or tag cannot contain spaces"));
        }
        Ok(Self { repo: Repo { owner: owner.into(), name: name.into() }, reference, skill })
    }
}

fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A full git commit SHA.
pub fn is_commit(reference: &str) -> bool {
    reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> (String, Option<String>, Option<String>) {
        let spec: SourceSpec = input.parse().unwrap();
        (spec.repo.to_string(), spec.reference, spec.skill)
    }

    #[test]
    fn parses_shorthand_and_urls() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(parse("a/b"), ("a/b".into(), None, None));
        assert_eq!(parse("a/b@v1#x"), ("a/b".into(), some("v1"), some("x")));
        assert_eq!(parse("a/b@feature/y"), ("a/b".into(), some("feature/y"), None));
        assert_eq!(parse("a/b#skills/x/"), ("a/b".into(), None, some("skills/x")));
        assert_eq!(parse("https://github.com/a/b.git"), ("a/b".into(), None, None));
        assert_eq!(parse("https://github.com/a/b/tree/main/skills/x"), ("a/b".into(), some("main"), some("skills/x")));
        assert_eq!(
            parse("https://github.com/a/b/blob/main/skills/x/SKILL.md"),
            ("a/b".into(), some("main"), some("skills/x"))
        );
    }

    #[test]
    fn rejects_unsafe_or_unsupported_sources() {
        for input in ["", "a", "../b", "a/..", "a/b/c", "a/b#", "a/b@", "a b/c", "a/b@x y", "https://gitlab.com/a/b"] {
            assert!(input.parse::<SourceSpec>().is_err(), "{input}");
        }
    }
}
