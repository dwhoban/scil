//! Reads GitHub repositories over HTTP, without cloning. The git endpoint lists branches and tags,
//! one API call lists the files, and the raw file host serves their contents. Only the API has a quota.

use std::collections::VecDeque;

use reqwest::{Client, RequestBuilder, StatusCode, header};
use serde::Deserialize;
use url::Url;

use super::{
    Repo,
    http::{self, RemoteRef, Service, body, check, git_blob_sha, join, send},
    is_commit,
};
use crate::{
    Error, Result,
    store::{EntryKind, Tree, TreeEntry},
};

#[derive(Debug, Clone)]
pub struct GitHub {
    http: Client,
    service: Service,
    api: Url,
    raw: Url,
    git: Url,
    token: Option<String>,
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
        let service = Service { name: "GitHub".into(), token_env: "GITHUB_TOKEN".into() };
        let (api, raw, git) = (http::parse_url(api)?, http::parse_url(raw)?, http::parse_url(git)?);
        Ok(Self { http: http::client()?, service, api, raw, git, token })
    }

    fn api(&self, repo: &Repo, rest: &[&str]) -> Url {
        let mut parts = vec!["repos"];
        parts.extend(repo.path.split('/'));
        parts.extend(rest);
        join(&self.api, &parts)
    }

    fn not_found(&self, repo: &Repo) -> Error {
        Error::RepoNotFound { repo: repo.to_string(), token_env: self.service.token_env.clone() }
    }

    pub async fn refs(&self, repo: &Repo, prefixes: &[&str]) -> Result<Vec<RemoteRef>> {
        let path = format!("{}.git", repo.path);
        let mut parts: Vec<_> = path.split('/').collect();
        parts.push("git-upload-pack");
        let login = self.token.as_deref().map(|token| ("x-access-token", token));
        let refs = http::refs(&self.http, &self.service, join(&self.git, &parts), login, prefixes).await?;
        refs.ok_or_else(|| self.not_found(repo))
    }

    /// Expands a shortened commit SHA, which the git endpoint cannot do.
    pub async fn commit(&self, repo: &Repo, reference: &str) -> Result<String> {
        let request = self.get(self.api(repo, &["commits", reference]));
        let response = send(&self.service, request.header(header::ACCEPT, "application/vnd.github.sha")).await?;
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
        let mut url = self.api(repo, &["git", "trees", treeish]);
        if recursive {
            url.set_query(Some("recursive=1"));
        }
        let response = send(&self.service, self.get(url)).await?;
        match response.status() {
            StatusCode::NOT_FOUND => return Err(self.not_found(repo)),
            StatusCode::CONFLICT => return Err(Error::BadResponse(format!("{repo} is empty"))),
            _ => {}
        }
        let body = body(check(response)?).await?;
        serde_json::from_slice(&body).map_err(|e| Error::BadResponse(e.to_string()))
    }

    /// Downloads one file and checks it against its git hash.
    pub async fn blob(&self, repo: &Repo, commit: &str, entry: &TreeEntry) -> Result<Vec<u8>> {
        let mut parts: Vec<_> = repo.path.split('/').collect();
        parts.push(commit);
        parts.extend(entry.path.split('/'));
        let response = send(&self.service, self.get(join(&self.raw, &parts))).await?;
        if response.status().is_success() {
            let bytes = body(response).await?;
            if git_blob_sha(&bytes) == entry.sha {
                return Ok(bytes);
            }
        }
        // The API serves the exact object if the raw host does not.
        let request = self.get(self.api(repo, &["git", "blobs", &entry.sha]));
        let response = send(&self.service, request.header(header::ACCEPT, "application/vnd.github.raw+json")).await?;
        let bytes = body(check(response)?).await?;
        if git_blob_sha(&bytes) != entry.sha {
            return Err(Error::HashMismatch { path: entry.path.clone() });
        }
        Ok(bytes)
    }

    fn get(&self, url: Url) -> RequestBuilder {
        let request = self.http.get(url);
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }
}
