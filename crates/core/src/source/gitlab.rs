//! Reads GitLab projects over HTTP, without cloning, on gitlab.com or a server the user has named.

use futures::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::Deserialize;
use url::Url;

use super::{
    Repo,
    http::{self, RemoteRef, Service, body, check, git_blob_sha, join, number, send},
    is_commit,
};
use crate::{
    Error, Result,
    store::{EntryKind, Tree, TreeEntry},
};

/// The most GitLab allows.
const PAGE_SIZE: usize = 100;
const PARALLEL_PAGES: usize = 16;

#[derive(Debug, Clone)]
pub struct GitLab {
    pub host: String,
    http: Client,
    service: Service,
    url: Url,
    token: Option<String>,
}

#[derive(Deserialize)]
struct ApiEntry {
    id: String,
    path: String,
    mode: String,
}

#[derive(Deserialize)]
struct Commit {
    id: String,
}

impl GitLab {
    /// `url` is where the server is, such as `https://gitlab.com`. The token is sent nowhere else.
    pub fn new(host: &str, url: &str, token_env: &str, token: Option<String>) -> Result<Self> {
        let service = Service { name: host.to_owned(), token_env: token_env.to_owned() };
        Ok(Self { host: host.to_owned(), http: http::client()?, service, url: http::parse_url(url)?, token })
    }

    fn api(&self, repo: &Repo, rest: &[&str]) -> Url {
        // The whole project path is one escaped segment.
        let mut parts = vec!["api", "v4", "projects", repo.path.as_str(), "repository"];
        parts.extend(rest);
        join(&self.url, &parts)
    }

    fn get(&self, url: Url) -> RequestBuilder {
        let request = self.http.get(url);
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    fn not_found(&self, repo: &Repo) -> Error {
        Error::RepoNotFound { repo: repo.to_string(), token_env: self.service.token_env.clone() }
    }

    pub async fn refs(&self, repo: &Repo, prefixes: &[&str]) -> Result<Vec<RemoteRef>> {
        let path = format!("{}.git", repo.path);
        let mut parts: Vec<_> = path.split('/').collect();
        parts.push("git-upload-pack");
        let login = self.token.as_deref().map(|token| ("oauth2", token));
        let refs = http::refs(&self.http, &self.service, join(&self.url, &parts), login, prefixes).await?;
        refs.ok_or_else(|| self.not_found(repo))
    }

    /// Expands a shortened commit SHA.
    pub async fn commit(&self, repo: &Repo, reference: &str) -> Result<String> {
        let response = send(&self.service, self.get(self.api(repo, &["commits", reference]))).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(Error::RefNotFound { repo: repo.to_string(), reference: reference.into() });
        }
        let commit: Commit = parse(&body(check(response)?).await?)?;
        if !is_commit(&commit.id) {
            return Err(Error::BadResponse("expected a commit SHA".into()));
        }
        Ok(commit.id)
    }

    /// Lists every file at `commit`. The listing comes in small pages, so ask for many at once.
    pub async fn tree(&self, repo: &Repo, commit: &str) -> Result<Tree> {
        let (first, pages) = self.tree_page(repo, commit, 1).await?;
        let mut more = first.len() == PAGE_SIZE;
        let mut entries = first;
        let mut next = 2;
        while more {
            // Servers do not count the pages of very large listings; those end with a short page.
            let last = pages.unwrap_or(next + PARALLEL_PAGES - 1);
            let requests = (next..=last).map(|page| self.tree_page(repo, commit, page));
            let found: Vec<_> = stream::iter(requests).buffered(PARALLEL_PAGES).try_collect().await?;
            more = pages.is_none() && found.last().is_some_and(|(page, _)| page.len() == PAGE_SIZE);
            entries.extend(found.into_iter().flat_map(|(page, _)| page));
            next = last + 1;
        }
        let entry =
            |e: ApiEntry| Some(TreeEntry { kind: EntryKind::from_mode(&e.mode)?, path: e.path, sha: e.id, size: 0 });
        Ok(Tree { commit: commit.to_owned(), entries: entries.into_iter().filter_map(entry).collect() })
    }

    /// One page, and how many there are if the server says.
    async fn tree_page(&self, repo: &Repo, commit: &str, page: usize) -> Result<(Vec<ApiEntry>, Option<usize>)> {
        let mut url = self.api(repo, &["tree"]);
        url.query_pairs_mut()
            .append_pair("ref", commit)
            .append_pair("recursive", "true")
            .append_pair("per_page", &PAGE_SIZE.to_string())
            .append_pair("page", &page.to_string());
        let response = send(&self.service, self.get(url)).await?;
        if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED) {
            return Err(self.not_found(repo));
        }
        let response = check(response)?;
        let pages = number(&response, "x-total-pages").and_then(|pages| usize::try_from(pages).ok());
        Ok((parse(&body(response).await?)?, pages))
    }

    /// Downloads one file and checks it against its git hash.
    pub async fn blob(&self, repo: &Repo, commit: &str, entry: &TreeEntry) -> Result<Vec<u8>> {
        // The website serves public files without using up the small quota for visitors.
        if self.token.is_none() {
            let mut parts: Vec<_> = repo.path.split('/').collect();
            parts.extend(["-", "raw", commit]);
            parts.extend(entry.path.split('/'));
            let response = send(&self.service, self.get(join(&self.url, &parts))).await?;
            if response.status().is_success() {
                let bytes = body(response).await?;
                if git_blob_sha(&bytes) == entry.sha {
                    return Ok(bytes);
                }
            }
        }
        let response = send(&self.service, self.get(self.api(repo, &["blobs", &entry.sha, "raw"]))).await?;
        let bytes = body(check(response)?).await?;
        if git_blob_sha(&bytes) != entry.sha {
            return Err(Error::HashMismatch { path: entry.path.clone() });
        }
        Ok(bytes)
    }
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Error::BadResponse(e.to_string()))
}
