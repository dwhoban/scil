//! Where skills come from.

pub mod github;
pub mod gitlab;
pub mod http;
pub mod local;

use std::{
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
};

use crate::{
    Error, Result, config,
    lock::LockEntry,
    scope::Location,
    store::{Tree, TreeEntry},
};
use github::GitHub;
use gitlab::GitLab;
use http::RemoteRef;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    GitHub,
    GitLab,
    /// A folder on this machine.
    Local,
}

impl Kind {
    /// As written in lock files.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Local => "local",
        }
    }
}

/// A repository, or a folder. The names are checked, so they are safe in URLs and paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub kind: Kind,
    /// Empty for folders.
    pub host: String,
    /// `owner/name`, with any subgroups in between, or the absolute path of a folder.
    pub path: String,
}

impl Repo {
    pub fn github(path: &str) -> Self {
        Self { kind: Kind::GitHub, host: "github.com".into(), path: path.to_owned() }
    }

    /// The last part of its path.
    pub fn name(&self) -> &str {
        self.path.trim_end_matches('/').rsplit('/').next().unwrap_or_default()
    }

    pub fn is_local(&self) -> bool {
        self.kind == Kind::Local
    }

    /// How a lock file refers to it. Folders inside a project are relative to it, so they work on
    /// other machines, and ones in the home directory start with `~`.
    pub fn id(&self, location: &Location) -> String {
        if !self.is_local() {
            return self.to_string();
        }
        let path = Path::new(&self.path);
        let below = |root: &Path, sign: &str| {
            let rest = path.strip_prefix(root).ok()?.to_str()?;
            Some(if rest.is_empty() { sign.to_owned() } else { format!("{sign}/{rest}") })
        };
        let home = || std::env::home_dir().map(real);
        below(&location.root, ".")
            .filter(|_| location.scope == crate::scope::Scope::Project)
            .or_else(|| below(&home()?, "~"))
            .unwrap_or_else(|| self.path.clone())
    }

    /// Whether an installed skill came from here.
    pub fn is_source_of(&self, entry: &LockEntry, location: &Location) -> bool {
        Self::of(entry, location).is_ok_and(|repo| repo.same_as(self))
    }

    pub fn same_as(&self, other: &Self) -> bool {
        let same_path =
            if self.is_local() { self.path == other.path } else { self.path.eq_ignore_ascii_case(&other.path) };
        self.kind == other.kind && self.host == other.host && same_path
    }

    /// Where an installed skill came from.
    pub fn of(entry: &LockEntry, location: &Location) -> Result<Self> {
        let unknown = |reason: String| Error::CannotInstall { name: entry.name.clone(), reason };
        let (kind, id) = (entry.source.kind.as_str(), entry.source.id.as_str());
        if kind == Kind::Local.as_str() {
            return Ok(local_repo(id, &location.root));
        }
        if ![Kind::GitHub, Kind::GitLab].iter().any(|known| known.as_str() == kind) {
            return Err(unknown(format!("`{kind}` sources need a newer scil")));
        }
        let spec: SourceSpec = id.parse()?;
        if spec.repo.kind.as_str() != kind {
            return Err(unknown(format!("{id} is not a {kind} source")));
        }
        Ok(spec.repo)
    }
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::GitHub | Kind::Local => f.write_str(&self.path),
            Kind::GitLab => write!(f, "{}/{}", self.host, self.path),
        }
    }
}

/// What a user typed: `owner/repo[@ref][#skill]`, a URL, or the path of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSpec {
    pub repo: Repo,
    pub reference: Option<String>,
    /// A skill name, or its path in the repository.
    pub skill: Option<String>,
}

/// Whether a source is meant as a folder: `.`, `..`, `~`, or anything that starts like a path.
fn is_path(input: &str) -> bool {
    matches!(input, "." | ".." | "~") || ["./", "../", "/", "~/"].iter().any(|start| input.starts_with(start))
}

/// A folder, resolved against `base`. Links are followed if it exists.
fn local_repo(path: &str, base: &Path) -> Repo {
    let path = match (path.strip_prefix('~'), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest.trim_start_matches('/')),
        _ => base.join(path),
    };
    Repo { kind: Kind::Local, host: String::new(), path: real(path).to_string_lossy().into_owned() }
}

fn real(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

impl FromStr for SourceSpec {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self> {
        let servers = config::get().gitlab.iter().map(|server| server.host.as_str());
        Self::parse(input, &servers.collect::<Vec<_>>())
    }
}

impl SourceSpec {
    fn parse(input: &str, gitlab_hosts: &[&str]) -> Result<Self> {
        let bad = |reason: &str| Error::InvalidSource { input: input.to_owned(), reason: reason.to_owned() };
        let (rest, mut skill) = match input.split_once('#') {
            Some((_, "")) => return Err(bad("nothing after `#`")),
            Some((rest, skill)) => (rest, Some(skill.trim_matches('/').to_owned())),
            None => (input, None),
        };
        if is_path(rest) {
            let cwd = std::env::current_dir().map_err(Error::io("."))?;
            return Ok(Self { repo: local_repo(rest, &cwd), reference: None, skill });
        }

        let url = ["https://", "http://"].iter().find_map(|scheme| rest.strip_prefix(scheme));
        let is_url = url.is_some();
        let address = url.map_or(rest, |url| url.split('?').next().unwrap_or(url));
        let (first, after) = address.split_once('/').unwrap_or((address, ""));
        let host = first.strip_prefix("www.").unwrap_or(first).to_lowercase();
        let known = |host: &str| host == "gitlab.com" || gitlab_hosts.iter().any(|h| h.eq_ignore_ascii_case(host));
        let (kind, host, path) = if host == "github.com" {
            (Kind::GitHub, host, after)
        } else if known(&host) {
            (Kind::GitLab, host, after)
        } else if is_url || (is_host(&host) && host.contains('.') && after.contains('/')) {
            return Err(bad(&format!("{host} is not a known host. For a GitLab server, add it to scil's config.toml")));
        } else {
            (Kind::GitHub, "github.com".to_owned(), address)
        };

        // <project>/tree/<ref>/<path> on GitHub, and <project>/-/tree/<ref>/<path> on GitLab
        let (project, tail) = match kind {
            Kind::GitLab => path.split_once("/-/").map_or((path, ""), |(project, tail)| (project, tail)),
            _ => match path.match_indices('/').nth(1).filter(|_| is_url) {
                Some((slash, _)) => (&path[..slash], path[slash + 1..].trim_end_matches('/')),
                None => (path, ""),
            },
        };
        let (project, mut reference) = match project.split_once('@') {
            Some((_, "")) => return Err(bad("nothing after `@`")),
            Some((project, reference)) => (project, Some(reference.to_owned())),
            None => (project, None),
        };
        let project = project.trim_end_matches('/');
        let project = project.strip_suffix(".git").unwrap_or(project);
        let parts = project.split('/').collect::<Vec<_>>();
        let enough = if kind == Kind::GitLab { parts.len() >= 2 } else { parts.len() == 2 };
        if !enough || !parts.iter().all(|part| is_safe_name(part)) {
            return Err(bad(match kind {
                Kind::GitLab => "expected <host>/group/repo[@ref][#skill]",
                _ => "expected owner/repo[@ref][#skill]",
            }));
        }

        if !tail.is_empty() {
            let mut tail = tail.splitn(3, '/');
            let (what, tree_ref, inside) = (tail.next(), tail.next(), tail.next().unwrap_or_default());
            let (Some("tree" | "blob" | "raw"), Some(tree_ref), None) = (what, tree_ref, &reference) else {
                return Err(bad("expected the page of a repository, folder or file"));
            };
            reference = Some(tree_ref.to_owned());
            let inside = inside.strip_suffix("SKILL.md").unwrap_or(inside).trim_end_matches('/');
            if skill.is_none() && !inside.is_empty() {
                skill = Some(inside.to_owned());
            }
        }

        if reference.as_ref().is_some_and(|r| r.contains(|c: char| c.is_whitespace() || c.is_control())) {
            return Err(bad("a branch or tag cannot contain spaces"));
        }
        Ok(Self { repo: Repo { kind, host, path: project.to_owned() }, reference, skill })
    }
}

fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// A host name, with or without a port.
pub(crate) fn is_host(host: &str) -> bool {
    let (name, port) = host.split_once(':').unwrap_or((host, "1"));
    !name.starts_with('-') && !name.contains('_') && is_safe_name(name) && port.parse::<u16>().is_ok()
}

/// A full git commit SHA.
pub fn is_commit(reference: &str) -> bool {
    reference.len() == 40 && reference.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Every place skills can be read from.
#[derive(Debug, Clone)]
pub struct Remotes {
    pub github: GitHub,
    /// One for each server. Each has its own token, which only that server ever sees.
    pub gitlab: Vec<GitLab>,
}

impl Remotes {
    fn gitlab(&self, repo: &Repo) -> Result<&GitLab> {
        self.gitlab.iter().find(|server| server.host.eq_ignore_ascii_case(&repo.host)).ok_or_else(|| {
            Error::InvalidSource { input: repo.to_string(), reason: format!("{} is not a known host", repo.host) }
        })
    }

    /// Lists the refs that start with any of `prefixes`, as `git ls-remote` does.
    pub async fn refs(&self, repo: &Repo, prefixes: &[&str]) -> Result<Vec<RemoteRef>> {
        match repo.kind {
            Kind::GitHub => self.github.refs(repo, prefixes).await,
            Kind::GitLab => self.gitlab(repo)?.refs(repo, prefixes).await,
            Kind::Local => Ok(vec![]),
        }
    }

    /// Expands a shortened commit SHA.
    pub async fn commit(&self, repo: &Repo, reference: &str) -> Result<String> {
        match repo.kind {
            Kind::GitHub => self.github.commit(repo, reference).await,
            Kind::GitLab => self.gitlab(repo)?.commit(repo, reference).await,
            Kind::Local => Err(Error::RefNotFound { repo: repo.to_string(), reference: reference.to_owned() }),
        }
    }

    pub async fn tree(&self, repo: &Repo, commit: &str) -> Result<Tree> {
        match repo.kind {
            Kind::GitHub => self.github.tree(repo, commit).await,
            Kind::GitLab => self.gitlab(repo)?.tree(repo, commit).await,
            Kind::Local => local::tree(repo),
        }
    }

    pub async fn blob(&self, repo: &Repo, commit: &str, entry: &TreeEntry) -> Result<Vec<u8>> {
        match repo.kind {
            Kind::GitHub => self.github.blob(repo, commit, entry).await,
            Kind::GitLab => self.gitlab(repo)?.blob(repo, commit, entry).await,
            Kind::Local => local::blob(repo, entry),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(input: &str) -> (String, Option<String>, Option<String>) {
        let spec = SourceSpec::parse(input, &["git.example.com"]).unwrap();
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
        assert_eq!(parse("https://github.com/a/b/"), ("a/b".into(), None, None));
        assert_eq!(parse("https://github.com/a/b/tree/main/skills/x"), ("a/b".into(), some("main"), some("skills/x")));
        assert_eq!(
            parse("https://github.com/a/b/blob/main/skills/x/SKILL.md"),
            ("a/b".into(), some("main"), some("skills/x"))
        );
    }

    #[test]
    fn parses_gitlab_projects_in_subgroups() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(parse("gitlab.com/a/b/c@v1#x"), ("gitlab.com/a/b/c".into(), some("v1"), some("x")));
        assert_eq!(parse("https://GitLab.com/a/b.git"), ("gitlab.com/a/b".into(), None, None));
        assert_eq!(parse("git.example.com/a/b"), ("git.example.com/a/b".into(), None, None));
        assert_eq!(
            parse("https://gitlab.com/a/b/c/-/blob/main/skills/x/SKILL.md?ref_type=heads"),
            ("gitlab.com/a/b/c".into(), some("main"), some("skills/x"))
        );
        assert_eq!(SourceSpec::parse("gitlab.com/a/b", &[]).unwrap().repo.kind, Kind::GitLab);
    }

    #[test]
    fn recognizes_folders() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let spec = SourceSpec::parse(&format!("{}#x", root.display()), &[]).unwrap();
        assert_eq!((spec.repo.kind, spec.skill.as_deref()), (Kind::Local, Some("x")));
        let location = |scope, root: &Path| Location { scope, root: root.to_owned() };
        assert_eq!(spec.repo.id(&location(crate::scope::Scope::Project, &root)), ".");
        assert_eq!(
            spec.repo.id(&location(crate::scope::Scope::Project, root.parent().unwrap())),
            format!("./{}", spec.repo.name())
        );
        assert_eq!(local_repo("./sub", &root).path, root.join("./sub").to_string_lossy());
    }

    #[test]
    fn rejects_unsafe_or_unsupported_sources() {
        let inputs = [
            "",
            "a",
            "a/..",
            "a/b/c",
            "a/b#",
            "a/b@",
            "a b/c",
            "a/b@x y",
            "https://example.com/a/b",
            "evil.com/a/b",
            "gitlab.com/a",
            "https://gitlab.com/a/../b",
            "https://gitlab.com/a/b/-/issues/1",
            "https://github.com/a/b/issues",
        ];
        for input in inputs {
            assert!(SourceSpec::parse(input, &[]).is_err(), "{input}");
        }
    }
}
