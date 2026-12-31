//! Where skills come from.

pub mod git;
pub mod github;
pub mod gitlab;
pub mod http;
pub mod local;
pub mod oci;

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
use git::Git;
use github::GitHub;
use gitlab::GitLab;
use http::RemoteRef;
use oci::{Blobs, Oci};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    GitHub,
    GitLab,
    /// Any other git repository, read with the `git` command.
    Git,
    /// An artifact in a container registry.
    Oci,
    /// A Claude Code plugin.
    Plugin,
    /// A folder on this machine.
    Local,
}

impl Kind {
    /// As written in lock files.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::Git => "git",
            Self::Oci => "oci",
            Self::Plugin => "claude-plugin",
            Self::Local => "local",
        }
    }
}

/// A repository, or a folder. The names are checked, so they are safe in URLs and paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub kind: Kind,
    /// The marketplace of a plugin. Empty for folders and other git repositories.
    pub host: String,
    /// `owner/name`, with any subgroups in between; the address of another git repository; the name of
    /// a plugin; or the absolute path of a folder.
    pub path: String,
}

impl Repo {
    pub fn github(path: &str) -> Self {
        Self { kind: Kind::GitHub, host: "github.com".into(), path: path.to_owned() }
    }

    /// A folder, resolved against `base`.
    pub fn folder(path: &str, base: &Path) -> Self {
        local_repo(path, base)
    }

    /// The last part of its path.
    pub fn name(&self) -> &str {
        let name = self.path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        if self.kind == Kind::Git {
            let name = name.rsplit(':').next().unwrap_or_default();
            return name.strip_suffix(".git").unwrap_or(name);
        }
        name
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
        let same_path = if matches!(self.kind, Kind::Local | Kind::Git | Kind::Plugin) {
            self.path == other.path
        } else {
            self.path.eq_ignore_ascii_case(&other.path)
        };
        self.kind == other.kind && self.host == other.host && same_path
    }

    /// Where an installed skill came from.
    pub fn of(entry: &LockEntry, location: &Location) -> Result<Self> {
        let unknown = |reason: String| Error::CannotInstall { name: entry.name.clone(), reason };
        let (kind, id) = (entry.source.kind.as_str(), entry.source.id.as_str());
        if kind == Kind::Local.as_str() {
            return Ok(local_repo(id, &location.root));
        }
        // Even if the settings now say that the server is a GitLab one.
        if kind == Kind::Git.as_str() {
            git::check_url(id).map_err(|reason| unknown(reason.to_owned()))?;
            return Ok(Self { kind: Kind::Git, host: String::new(), path: id.to_owned() });
        }
        if ![Kind::GitHub, Kind::GitLab, Kind::Oci, Kind::Plugin].iter().any(|known| known.as_str() == kind) {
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
            Kind::Oci => write!(f, "oci://{}/{}", self.host, self.path),
            Kind::Plugin => write!(f, "{}@{}", self.path, self.host),
            Kind::GitHub | Kind::Git | Kind::Local => f.write_str(&self.path),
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

        if let Some(address) = rest.strip_prefix("oci://") {
            let (repo, reference) = parse_oci(address).ok_or_else(|| bad("expected oci://registry/repository:tag"))?;
            return Ok(Self { repo, reference, skill });
        }
        let user = rest.split_once(':').and_then(|(before, _)| before.split_once('@'));
        if rest.starts_with("ssh://") || (user.is_some() && !rest.contains("://")) {
            return Self::parse_git(rest, skill).map_err(bad);
        }
        if let Some((name, marketplace)) = rest.split_once('@')
            && is_safe_name(name)
            && is_safe_name(marketplace)
            && !name.starts_with('-')
        {
            let repo = Repo { kind: Kind::Plugin, host: marketplace.to_owned(), path: name.to_owned() };
            return Ok(Self { repo, reference: None, skill });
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
        } else if is_url && !after.contains("/-/") {
            return Self::parse_git(rest, skill).map_err(bad);
        } else if is_url || (is_host(&host) && host.contains('.') && after.contains('/')) {
            return Err(bad(&format!(
                "{host} is not a known host. If it is a GitLab server, add it to scil's config.toml. \
                 For others, use the https:// address of the repository"
            )));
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

impl SourceSpec {
    /// Any address that git understands, then perhaps `@` and a branch or tag.
    fn parse_git(input: &str, skill: Option<String>) -> Result<Self, &'static str> {
        // An `@` before the path belongs to a user name.
        let start = input.find("://").map_or(0, |at| at + 3);
        let path = start + input[start..].find(if start > 0 { '/' } else { ':' }).unwrap_or(0);
        let (url, reference) = match input[path..].split_once('@') {
            Some((_, "")) => return Err("nothing after `@`"),
            Some((rest, reference)) => (&input[..path + rest.len()], Some(reference.to_owned())),
            None => (input, None),
        };
        let url = url.trim_end_matches('/');
        git::check_url(url)?;
        if reference
            .as_ref()
            .is_some_and(|r| r.starts_with('-') || r.contains(|c: char| c.is_whitespace() || c.is_control()))
        {
            return Err("that is not a branch or tag");
        }
        Ok(Self { repo: Repo { kind: Kind::Git, host: String::new(), path: url.to_owned() }, reference, skill })
    }
}

/// `registry/repository`, then `:tag`, `@tag` or `@sha256:digest`.
fn parse_oci(address: &str) -> Option<(Repo, Option<String>)> {
    let (host, rest) = address.split_once('/')?;
    let (path, reference) = match rest.split_once('@').or_else(|| rest.split_once(':')) {
        Some((path, reference)) => (path, Some(reference)),
        None => (rest, None),
    };
    let is_part = |part: &str| is_safe_name(part) && !part.bytes().any(|b| b.is_ascii_uppercase());
    let is_tag = |tag: &str| is_digest(tag) || (is_safe_name(tag) && !tag.starts_with(['-', '.']) && tag.len() <= 128);
    if !is_host(host) || !path.split('/').all(is_part) || !reference.is_none_or(is_tag) {
        return None;
    }
    let repo = Repo { kind: Kind::Oci, host: host.to_lowercase(), path: path.to_owned() };
    Some((repo, reference.map(str::to_owned)))
}

pub(crate) fn is_safe_name(name: &str) -> bool {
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

/// What identifies an artifact in a registry.
pub fn is_digest(reference: &str) -> bool {
    let hex = reference.strip_prefix("sha256:").unwrap_or_default();
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Something that always means the same files: a commit or a digest.
pub fn is_exact(reference: &str) -> bool {
    is_commit(reference) || is_digest(reference)
}

/// Every place skills can be read from.
#[derive(Debug, Clone)]
pub struct Remotes {
    pub github: GitHub,
    /// One for each server. Each has its own token, which only that server ever sees.
    pub gitlab: Vec<GitLab>,
    pub git: Git,
    pub oci: Oci,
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
            Kind::Git => self.git.refs(repo, prefixes).await,
            Kind::Oci | Kind::Plugin | Kind::Local => Ok(vec![]),
        }
    }

    /// Expands a shortened commit SHA.
    pub async fn commit(&self, repo: &Repo, reference: &str) -> Result<String> {
        match repo.kind {
            Kind::GitHub => self.github.commit(repo, reference).await,
            Kind::GitLab => self.gitlab(repo)?.commit(repo, reference).await,
            Kind::Git | Kind::Oci | Kind::Plugin | Kind::Local => {
                Err(Error::RefNotFound { repo: repo.to_string(), reference: reference.to_owned() })
            }
        }
    }

    /// Lists the files at a commit. Artifacts come in one piece, so those bring their contents along.
    pub async fn tree(&self, repo: &Repo, commit: &str) -> Result<(Tree, Blobs)> {
        let tree = match repo.kind {
            Kind::GitHub => self.github.tree(repo, commit).await?,
            Kind::GitLab => self.gitlab(repo)?.tree(repo, commit).await?,
            Kind::Git => self.git.tree(repo, commit).await?,
            Kind::Oci => return self.oci.tree(repo, commit).await,
            Kind::Plugin | Kind::Local => local::tree(repo)?,
        };
        Ok((tree, vec![]))
    }

    /// Fetches many files at once, for sources where one at a time is slow.
    pub async fn prefetch(&self, repo: &Repo, commit: &str, entries: &[&TreeEntry]) -> Result<()> {
        if repo.kind == Kind::Git { self.git.prefetch(repo, commit, entries).await } else { Ok(()) }
    }

    pub async fn blob(&self, repo: &Repo, commit: &str, entry: &TreeEntry) -> Result<Vec<u8>> {
        match repo.kind {
            Kind::GitHub => self.github.blob(repo, commit, entry).await,
            Kind::GitLab => self.gitlab(repo)?.blob(repo, commit, entry).await,
            Kind::Git => self.git.blob(repo, entry).await,
            Kind::Oci => {
                let (_, blobs) = self.oci.tree(repo, commit).await?;
                let found = blobs.into_iter().find(|(sha, _)| *sha == entry.sha);
                found.map(|(_, bytes)| bytes).ok_or_else(|| Error::HashMismatch { path: entry.path.clone() })
            }
            Kind::Plugin | Kind::Local => local::blob(repo, entry),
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
    fn parses_other_kinds_of_sources() {
        let some = |s: &str| Some(s.to_owned());
        let https = "https://codeberg.org/a/b.git";
        assert_eq!(parse(&format!("{https}@v1#x")), (https.into(), some("v1"), some("x")));
        assert_eq!(parse("git@github.com:a/b.git@dev/x"), ("git@github.com:a/b.git".into(), some("dev/x"), None));
        assert_eq!(parse("ssh://git@host:22/a/b#x"), ("ssh://git@host:22/a/b".into(), None, some("x")));
        assert_eq!(parse("oci://ghcr.io/a/b:v1#x"), ("oci://ghcr.io/a/b".into(), some("v1"), some("x")));
        assert_eq!(parse("oci://localhost:5000/a@v1"), ("oci://localhost:5000/a".into(), some("v1"), None));
        assert_eq!(parse("tools@market#x"), ("tools@market".into(), None, some("x")));
        let kind = |input: &str| SourceSpec::parse(input, &[]).unwrap().repo.kind;
        assert_eq!(
            [kind(https), kind("git@h:a"), kind("oci://h/a"), kind("a@b")],
            [Kind::Git, Kind::Git, Kind::Oci, Kind::Plugin]
        );
        assert_eq!(SourceSpec::parse("git@h:b.git", &[]).unwrap().repo.name(), "b");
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
            "http://example.com/a/b",
            "evil.com/a/b",
            "oci://x",
            "oci://ghcr.io/a/b:",
            "oci://ghcr.io/a/../b:v1",
            "a@",
            "@b",
            "https://u:p@example.com/a",
            "https://example.com/a/-/tree/main",
            "git@host:a@-x",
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
