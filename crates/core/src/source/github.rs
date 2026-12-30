//! Reads repositories over HTTP, without cloning. The git endpoint lists branches and tags, one API
//! call lists the files, and the raw file host serves their contents. Only the API has a quota.

use std::{collections::VecDeque, time::Duration};

use reqwest::{Client, RequestBuilder, Response, StatusCode, header};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use url::Url;

use super::{Repo, is_commit};
use crate::{
    Error, Result,
    store::{EntryKind, Tree, TreeEntry},
};

const ATTEMPTS: u32 = 3;

#[derive(Debug, Clone)]
pub struct GitHub {
    http: Client,
    api: Url,
    raw: Url,
    git: Url,
    token: Option<String>,
}

/// A branch, tag or `HEAD`, and the commit it points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRef {
    pub name: String,
    pub commit: String,
}

#[derive(Deserialize)]
struct TreeResponse {
    tree: Vec<ApiEntry>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct ApiEntry {
    path: String,
    mode: String,
    sha: String,
    #[serde(default)]
    size: u64,
}

impl ApiEntry {
    fn into_entry(self, prefix: &str) -> Option<TreeEntry> {
        let kind = EntryKind::from_mode(&self.mode)?;
        let path = if prefix.is_empty() { self.path } else { format!("{prefix}/{}", self.path) };
        Some(TreeEntry { path, kind, sha: self.sha, size: self.size })
    }
}

impl GitHub {
    pub fn new(api: &str, raw: &str, git: &str, token: Option<String>) -> Result<Self> {
        let parse = |url: &str| Url::parse(url).map_err(|e| Error::BadResponse(format!("{url}: {e}")));
        let http = Client::builder()
            .user_agent(concat!("scil/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self { http, api: parse(api)?, raw: parse(raw)?, git: parse(git)?, token })
    }

    /// Lists the refs that start with any of `prefixes`, as `git ls-remote` does.
    pub async fn refs(&self, repo: &Repo, prefixes: &[&str]) -> Result<Vec<RemoteRef>> {
        let url = join(&self.git, &[&repo.owner, &format!("{}.git", repo.name), "git-upload-pack"]);
        let mut request = self
            .http
            .post(url)
            .header("git-protocol", "version=2")
            .header(header::CONTENT_TYPE, "application/x-git-upload-pack-request")
            .body(ls_refs_request(prefixes));
        if let Some(token) = &self.token {
            request = request.basic_auth("x-access-token", Some(token));
        }
        let response = send(request).await?;
        // GitHub answers 401 for repositories that do not exist, so as not to reveal private ones.
        if matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND) {
            return Err(Error::RepoNotFound(repo.to_string()));
        }
        parse_refs(&check(response)?.bytes().await?)
    }

    /// Expands a shortened commit SHA, which the git endpoint cannot do.
    pub async fn commit(&self, repo: &Repo, reference: &str) -> Result<String> {
        let url = join(&self.api, &["repos", &repo.owner, &repo.name, "commits", reference]);
        let response = send(self.get(url).header(header::ACCEPT, "application/vnd.github.sha")).await?;
        if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY) {
            return Err(Error::RefNotFound { repo: repo.to_string(), reference: reference.into() });
        }
        let commit = check(response)?.text().await?.trim().to_owned();
        if !is_commit(&commit) {
            return Err(Error::BadResponse("expected a commit SHA".into()));
        }
        Ok(commit)
    }

    /// Lists every file at `commit`.
    pub async fn tree(&self, repo: &Repo, commit: &str) -> Result<Tree> {
        let response = self.tree_page(repo, commit, true).await?;
        let entries = if response.truncated {
            self.tree_in_parts(repo, commit).await?
        } else {
            response.tree.into_iter().filter_map(|e| e.into_entry("")).collect()
        };
        Ok(Tree { commit: commit.to_owned(), entries })
    }

    /// GitHub cuts off very large listings. Ask for each directory on its own, and go one level
    /// deeper wherever a part is still too large.
    async fn tree_in_parts(&self, repo: &Repo, commit: &str) -> Result<Vec<TreeEntry>> {
        let mut entries = Vec::new();
        let mut queue = VecDeque::from([(String::new(), commit.to_owned(), false)]);
        while let Some((prefix, sha, recursive)) = queue.pop_front() {
            let page = self.tree_page(repo, &sha, recursive).await?;
            if page.truncated {
                if !recursive {
                    return Err(Error::BadResponse(format!("{repo} is too large to list")));
                }
                queue.push_back((prefix, sha, false));
                continue;
            }
            for entry in page.tree.into_iter().filter_map(|e| e.into_entry(&prefix)) {
                if !recursive && entry.kind == EntryKind::Dir {
                    queue.push_back((entry.path.clone(), entry.sha.clone(), true));
                }
                entries.push(entry);
            }
        }
        Ok(entries)
    }

    async fn tree_page(&self, repo: &Repo, treeish: &str, recursive: bool) -> Result<TreeResponse> {
        let mut url = join(&self.api, &["repos", &repo.owner, &repo.name, "git", "trees", treeish]);
        if recursive {
            url.set_query(Some("recursive=1"));
        }
        let response = send(self.get(url)).await?;
        match response.status() {
            StatusCode::NOT_FOUND => return Err(Error::RepoNotFound(repo.to_string())),
            StatusCode::CONFLICT => return Err(Error::BadResponse(format!("{repo} is empty"))),
            _ => {}
        }
        let body = check(response)?.bytes().await?;
        serde_json::from_slice(&body).map_err(|e| Error::BadResponse(e.to_string()))
    }

    /// Downloads one file and checks it against its git hash.
    pub async fn blob(&self, repo: &Repo, commit: &str, entry: &TreeEntry) -> Result<Vec<u8>> {
        let mut parts = vec![repo.owner.as_str(), &repo.name, commit];
        parts.extend(entry.path.split('/'));
        let response = send(self.get(join(&self.raw, &parts))).await?;
        if response.status().is_success() {
            let bytes = response.bytes().await?;
            if git_blob_sha(&bytes) == entry.sha {
                return Ok(bytes.into());
            }
        }
        // The API serves the exact object if the raw host does not.
        let url = join(&self.api, &["repos", &repo.owner, &repo.name, "git", "blobs", &entry.sha]);
        let request = self.get(url).header(header::ACCEPT, "application/vnd.github.raw+json");
        let bytes = check(send(request).await?)?.bytes().await?;
        if git_blob_sha(&bytes) != entry.sha {
            return Err(Error::HashMismatch { path: entry.path.clone() });
        }
        Ok(bytes.into())
    }

    fn get(&self, url: Url) -> RequestBuilder {
        let request = self.http.get(url);
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }
}

/// Sends a request, trying again after failures that tend to pass.
async fn send(request: RequestBuilder) -> Result<Response> {
    let mut attempt = 1;
    loop {
        let this_try = request.try_clone().expect("requests have no streaming body");
        let outcome = this_try.send().await;
        if let Ok(response) = &outcome {
            if rate_limited(response) {
                let reset = response.headers().get("x-ratelimit-reset");
                let reset = reset.and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
                return Err(Error::RateLimited { reset });
            }
            let status = response.status();
            if !status.is_server_error() && status != StatusCode::TOO_MANY_REQUESTS {
                return Ok(outcome?);
            }
        }
        if attempt == ATTEMPTS {
            return Ok(outcome?);
        }
        tokio::time::sleep(Duration::from_millis(100 << attempt)).await;
        attempt += 1;
    }
}

/// Git protocol version 2, `ls-refs`: https://git-scm.com/docs/protocol-v2#_ls_refs
fn ls_refs_request(prefixes: &[&str]) -> Vec<u8> {
    use gix_packetline::blocking_io::encode::{delim_to_write, flush_to_write, text_to_write};
    let mut body = Vec::new();
    let mut encode = || -> std::io::Result<()> {
        text_to_write(b"command=ls-refs", &mut body)?;
        delim_to_write(&mut body)?;
        // Annotated tags have a hash of their own; `peel` adds the commit's.
        text_to_write(b"peel", &mut body)?;
        for prefix in prefixes {
            text_to_write(format!("ref-prefix {prefix}").as_bytes(), &mut body)?;
        }
        flush_to_write(&mut body)?;
        Ok(())
    };
    encode().expect("writing to memory works, and ref names are short");
    body
}

/// Reads lines of `<hash> <name>[ peeled:<commit>]`.
fn parse_refs(mut body: &[u8]) -> Result<Vec<RemoteRef>> {
    use gix_packetline::{
        PacketLineRef,
        decode::{Stream, streaming},
    };
    let bad = || Error::BadResponse("could not read the list of tags".into());
    let mut refs = Vec::new();
    loop {
        let Stream::Complete { line, bytes_consumed } = streaming(body).map_err(|_| bad())? else {
            return Err(bad());
        };
        if matches!(line, PacketLineRef::Flush) {
            return Ok(refs);
        }
        body = &body[bytes_consumed..];
        let Some(text) = line.as_text().and_then(|text| std::str::from_utf8(text.as_slice()).ok()) else { continue };
        let mut fields = text.split(' ');
        let (Some(hash), Some(name)) = (fields.next(), fields.next()) else { return Err(bad()) };
        let commit = fields.find_map(|field| field.strip_prefix("peeled:")).unwrap_or(hash);
        if is_commit(commit) {
            refs.push(RemoteRef { name: name.to_owned(), commit: commit.to_owned() });
        }
    }
}

fn rate_limited(response: &Response) -> bool {
    matches!(response.status(), StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS)
        && response.headers().get("x-ratelimit-remaining").is_some_and(|v| v == "0")
}

fn check(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(Error::Status { status: status.as_u16(), url: response.url().to_string() })
}

/// Appends path segments, escaping each one.
fn join(base: &Url, parts: &[&str]) -> Url {
    let mut url = base.clone();
    url.path_segments_mut().expect("http URLs have paths").pop_if_empty().extend(parts);
    url
}

pub fn git_blob_sha(bytes: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()));
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_like_git() {
        // `git hash-object` of an empty file and of "hello\n".
        assert_eq!(git_blob_sha(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
        assert_eq!(git_blob_sha(b"hello\n"), "ce013625030ba8dba906f756967f9e9ca394464a");
    }

    #[test]
    fn speaks_enough_git_to_list_refs() {
        let request = ls_refs_request(&["HEAD"]);
        assert_eq!(request, b"0014command=ls-refs\n00010009peel\n0014ref-prefix HEAD\n0000");

        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let line = |text: String| format!("{:04x}{text}", text.len() + 4);
        let lines = [format!("{a} HEAD\n"), format!("{a} refs/tags/v1 peeled:{b}\n")].map(line).concat();
        let refs = parse_refs(format!("{lines}0000").as_bytes()).unwrap();
        let expected = [("HEAD", &a), ("refs/tags/v1", &b)]
            .map(|(name, commit)| RemoteRef { name: name.into(), commit: commit.clone() });
        assert_eq!(refs, expected);
        assert!(parse_refs(lines.as_bytes()).is_err(), "a cut-off answer is an error");
        assert!(parse_refs(b"<html>").is_err());
    }

    #[test]
    fn escapes_path_segments() {
        let base = Url::parse("https://example.com/").unwrap();
        assert_eq!(join(&base, &["a", "feature/x", "c d#?"]).as_str(), "https://example.com/a/feature%2Fx/c%20d%23%3F");
    }
}
