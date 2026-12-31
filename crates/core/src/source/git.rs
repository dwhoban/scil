//! Reads any other git repository with the `git` command, and so with the user's own keys and
//! credentials. Only what is needed is fetched, into a bare repository in the cache.

use std::{path::PathBuf, process::Stdio, sync::Arc};

use tokio::{io::AsyncWriteExt, process::Command, sync::Mutex};

use super::{Repo, http::RemoteRef, http::git_blob_sha, is_commit};
use crate::{
    Error, Result,
    store::{EntryKind, Tree, TreeEntry},
};

#[derive(Debug, Clone)]
pub struct Git {
    cache: PathBuf,
    /// Fetching into one repository from several processes at once only makes them wait.
    fetching: Arc<Mutex<()>>,
}

/// Checks the address of a repository. Only encrypted connections, and nothing git could take for
/// an option or a command.
pub(super) fn check_url(url: &str) -> Result<(), &'static str> {
    let bad_characters = |c: char| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '\'' | '"' | '`' | '$');
    if url.contains(bad_characters) {
        return Err("that is not the address of a repository");
    }
    let (user_and_host, path) = if let Some(rest) = url.strip_prefix("https://") {
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        if host.contains('@') {
            return Err("leave the user name and password out; git asks your credential helper for them");
        }
        (host, path)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        rest.split_once('/').unwrap_or((rest, ""))
    } else {
        // `host:path`, but not `http://host/path` or git's `ext::command`.
        let (host, path) = url.split_once(':').unwrap_or((url, ""));
        if path.starts_with(':') || path.starts_with("//") {
            return Err("only https:// and SSH addresses are supported");
        }
        (host, path)
    };
    let (user, host) = user_and_host.split_once('@').unwrap_or(("git", user_and_host));
    if !super::is_safe_name(user) || user.starts_with('-') || !super::is_host(host) {
        return Err("that is not the address of a repository");
    }
    if path.trim_matches('/').is_empty() || path.starts_with('-') || path.split('/').any(|part| part == "..") {
        return Err("the address needs the path of a repository");
    }
    Ok(())
}

impl Git {
    pub fn new(cache: PathBuf) -> Self {
        Self { cache: cache.join("git"), fetching: Arc::new(Mutex::new(())) }
    }

    fn dir(&self, repo: &Repo) -> PathBuf {
        self.cache.join(blake3::hash(repo.path.as_bytes()).to_hex().as_str())
    }

    pub async fn refs(&self, repo: &Repo, prefixes: &[&str]) -> Result<Vec<RemoteRef>> {
        let out = run(repo, &["ls-remote", "--", &repo.path], None).await?;
        let mut refs: Vec<RemoteRef> = Vec::new();
        for line in String::from_utf8_lossy(&out).lines() {
            let Some((commit, name)) = line.split_once('\t').filter(|(commit, _)| is_commit(commit)) else { continue };
            // An annotated tag is followed by the commit it stands for.
            if let Some(tag) = name.strip_suffix("^{}") {
                refs.iter_mut().filter(|r| r.name == tag).for_each(|r| commit.clone_into(&mut r.commit));
            } else if prefixes.iter().any(|prefix| name.starts_with(prefix)) {
                refs.push(RemoteRef { name: name.to_owned(), commit: commit.to_owned() });
            }
        }
        Ok(refs)
    }

    /// Lists the files at `commit`, fetching that commit without its history or file contents.
    pub async fn tree(&self, repo: &Repo, commit: &str) -> Result<Tree> {
        let dir = self.dir(repo);
        let dir = dir.to_str().ok_or_else(|| Error::BadResponse("the cache path is not UTF-8".into()))?;
        {
            let _one_at_a_time = self.fetching.lock().await;
            run(repo, &["init", "--quiet", "--bare", "--", dir], None).await?;
            let setting = async |name: &str, value: &str| run(repo, &["-C", dir, "config", name, value], None).await;
            setting("remote.origin.url", &repo.path).await?;
            setting("remote.origin.promisor", "true").await?;
            setting("remote.origin.partialclonefilter", "blob:none").await?;
            let fetch = ["-C", dir, "fetch", "--quiet", "--no-tags", "--filter=blob:none"];
            let one = [&fetch[..], &["--depth=1", "origin", commit]].concat();
            if let Err(error) = run(repo, &one, None).await {
                // Some servers only hand out what a branch or tag points to.
                let all = ["origin", "+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"];
                run(repo, &[&fetch[..], &all].concat(), None).await.map_err(|_| error)?;
            }
        }
        let out = run(repo, &["-C", dir, "ls-tree", "-r", "-t", "-z", commit], None).await?;
        let mut entries = Vec::new();
        for line in out.split(|byte| *byte == 0).filter(|line| !line.is_empty()) {
            // Paths that are not text cannot be installed anyway.
            let Ok(line) = std::str::from_utf8(line) else { continue };
            let bad = || Error::BadResponse("could not read git's list of files".into());
            let (about, path) = line.split_once('\t').ok_or_else(bad)?;
            let mut about = about.split(' ');
            let (Some(mode), Some(_), Some(sha)) = (about.next(), about.next(), about.next()) else {
                return Err(bad());
            };
            let Some(kind) = EntryKind::from_mode(mode) else { continue };
            entries.push(TreeEntry { path: path.to_owned(), kind, sha: sha.to_owned(), size: 0 });
        }
        Ok(Tree { commit: commit.to_owned(), entries })
    }

    /// Fetches the contents of many files at once. Whatever is missing afterwards, git fetches when
    /// it is read, only more slowly.
    pub async fn prefetch(&self, repo: &Repo, commit: &str, entries: &[&TreeEntry]) -> Result<()> {
        let dir = self.dir(repo);
        // Someone may have emptied the cache.
        if !dir.exists() {
            self.tree(repo, commit).await?;
        }
        let _one_at_a_time = self.fetching.lock().await;
        let list: String = entries.iter().map(|entry| format!("{}\n", entry.sha)).collect();
        let dir = dir.to_string_lossy();
        let fetch = ["-c", "fetch.negotiationAlgorithm=noop", "-C", &dir, "fetch", "--quiet", "--no-tags"];
        let rest = ["--no-write-fetch-head", "--filter=blob:none", "--stdin", "origin"];
        let _ = run(repo, &[&fetch[..], &rest].concat(), Some(list.as_bytes())).await;
        Ok(())
    }

    pub async fn blob(&self, repo: &Repo, entry: &TreeEntry) -> Result<Vec<u8>> {
        let dir = self.dir(repo);
        let bytes = run(repo, &["-C", &dir.to_string_lossy(), "cat-file", "blob", &entry.sha], None).await?;
        if git_blob_sha(&bytes) != entry.sha {
            return Err(Error::HashMismatch { path: entry.path.clone() });
        }
        Ok(bytes)
    }
}

/// Runs git, which must never stop to ask a question.
async fn run(repo: &Repo, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>> {
    let failed = |reason: String| Error::Git { repo: repo.to_string(), reason };
    let mut command = Command::new("git");
    command.args(args).env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C").kill_on_drop(true);
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY"] {
        command.env_remove(name);
    }
    if std::env::var_os("GIT_SSH_COMMAND").is_none() && std::env::var_os("GIT_SSH").is_none() {
        // Gives up on a connection that is dead, instead of waiting for minutes.
        let ssh = "ssh -o BatchMode=yes -o ConnectTimeout=20 -o ServerAliveInterval=10 -o ServerAliveCountMax=3";
        command.env("GIT_SSH_COMMAND", ssh);
    }
    command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => failed("this source needs the `git` command, which is not installed".into()),
        _ => failed(error.to_string()),
    })?;
    if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
        // If git stops reading, its exit code says why.
        let _ = stdin.write_all(input).await;
    }
    let output = child.wait_with_output().await.map_err(|e| failed(e.to_string()))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let message = String::from_utf8_lossy(&output.stderr);
    let lines = message.lines().map(str::trim).filter(|line| !line.is_empty());
    // What ssh says is more useful than git's guess that follows it.
    let line = lines
        .clone()
        .find(|l| l.starts_with("ssh: "))
        .or_else(|| lines.clone().find(|l| l.starts_with("fatal:") || l.starts_with("ERROR:")))
        .or(lines.clone().next());
    Err(failed(line.unwrap_or("git failed").trim_start_matches("fatal: ").to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_safe_addresses() {
        for good in
            ["https://codeberg.org/a/b.git", "ssh://git@host:2222/a/b", "git@github.com:a/b.git", "https://h:8443/x"]
        {
            assert_eq!(check_url(good), Ok(()), "{good}");
        }
        let bad = [
            "https://user:pw@host/a",
            "https://host",
            "https://host/",
            "ssh://-oProxyCommand=x/a",
            "-x@host:a",
            "git@-h:a",
            "ext::sh -c x",
            "git@host:-x",
            "http://host/a",
            "file:///a",
            "ext::sh",
            "fd::3",
            "https://host/a b",
            "https://host/../a",
        ];
        for bad in bad {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }
}
