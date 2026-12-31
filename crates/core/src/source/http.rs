//! What every remote needs: requests with retries, and git's list of branches and tags.

use std::time::Duration;

use reqwest::{Client, RequestBuilder, Response, StatusCode, header};
use sha1::{Digest, Sha1};
use url::Url;

use super::is_commit;
use crate::{Error, Result};

const ATTEMPTS: u32 = 3;
/// No single file of a skill should come close to this.
const MAX_BODY: usize = 50 * 1024 * 1024;

/// A branch, tag or `HEAD`, and the commit it points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRef {
    pub name: String,
    pub commit: String,
}

/// How to name a service in messages, and which variable holds its token.
#[derive(Debug, Clone)]
pub struct Service {
    pub name: String,
    pub token_env: String,
}

pub fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("scil/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()?)
}

/// Lists the refs that start with any of `prefixes`, as `git ls-remote` does. `None` if the server
/// does not know the repository, or will not say.
pub async fn refs(
    http: &Client,
    service: &Service,
    url: Url,
    login: Option<(&str, &str)>,
    prefixes: &[&str],
) -> Result<Option<Vec<RemoteRef>>> {
    let mut request = http
        .post(url)
        .header("git-protocol", "version=2")
        .header(header::CONTENT_TYPE, "application/x-git-upload-pack-request")
        .body(ls_refs_request(prefixes));
    if let Some((user, token)) = login {
        request = request.basic_auth(user, Some(token));
    }
    let response = send(service, request).await?;
    // Servers answer 401 for repositories that do not exist, so as not to reveal private ones.
    if matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND) {
        return Ok(None);
    }
    parse_refs(&body(check(response)?).await?).map(Some)
}

/// Sends a request, trying again after failures that tend to pass.
pub async fn send(service: &Service, request: RequestBuilder) -> Result<Response> {
    let mut attempt = 1;
    loop {
        let this_try = request.try_clone().expect("requests have no streaming body");
        let outcome = this_try.send().await;
        if let Ok(response) = &outcome {
            if rate_limited(response) {
                let reset = number(response, "x-ratelimit-reset").or_else(|| number(response, "ratelimit-reset"));
                let Service { name, token_env } = service.clone();
                return Err(Error::RateLimited { service: name, token_env, reset });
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

/// Reads a whole answer, unless it is unreasonably large.
pub async fn body(mut response: Response) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MAX_BODY {
            return Err(Error::BadResponse(format!("{} is larger than {} MB", response.url(), MAX_BODY / 1024 / 1024)));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// A number from a header.
pub fn number(response: &Response, header: &str) -> Option<i64> {
    response.headers().get(header)?.to_str().ok()?.parse().ok()
}

fn rate_limited(response: &Response) -> bool {
    matches!(response.status(), StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS)
        && ["x-ratelimit-remaining", "ratelimit-remaining"].iter().any(|name| number(response, name) == Some(0))
}

pub fn check(response: Response) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(Error::Status { status: status.as_u16(), url: response.url().to_string() })
}

pub fn parse_url(url: &str) -> Result<Url> {
    let bad = |reason: String| Error::BadResponse(format!("{url}: {reason}"));
    let parsed = Url::parse(url).map_err(|e| bad(e.to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(bad("expected an http or https URL".into()));
    }
    Ok(parsed)
}

/// Appends path segments, escaping each one.
pub fn join(base: &Url, parts: &[&str]) -> Url {
    let mut url = base.clone();
    url.path_segments_mut().expect("http URLs have paths").pop_if_empty().extend(parts);
    url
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
