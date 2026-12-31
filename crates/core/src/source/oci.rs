//! Reads and writes skills in container registries, over the OCI distribution API.
//! https://github.com/opencontainers/distribution-spec/blob/main/spec.md

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::PathBuf,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use flate2::{Compression, GzBuilder, read::GzDecoder};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use super::{
    Repo,
    http::{self, Service, body, check, git_blob_sha, send},
};
use crate::{
    Error, Result,
    store::{EntryKind, Tree, TreeEntry},
};

const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
const ARTIFACT: &str = "application/vnd.scil.skills.v1";
const LAYER: &str = "application/vnd.scil.skills.layer.v1.tar+gzip";
const EMPTY: &str = "application/vnd.oci.empty.v1+json";
/// More than any reasonable collection of skills, once unpacked.
const MAX_UNPACKED: u64 = 200 * 1024 * 1024;

/// Files by git hash.
pub type Blobs = Vec<(String, Vec<u8>)>;

#[derive(Debug, Clone)]
pub struct Oci {
    http: Client,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    layers: Vec<Descriptor>,
}

#[derive(Deserialize)]
struct Descriptor {
    #[serde(rename = "mediaType")]
    media_type: String,
    digest: String,
}

#[derive(Deserialize)]
struct Tags {
    tags: Option<Vec<String>>,
}

/// A file to publish.
#[derive(Debug)]
pub struct Upload {
    pub path: String,
    pub executable: bool,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Login {
    #[serde(rename = "Username")]
    user: String,
    #[serde(rename = "Secret")]
    secret: String,
}

impl Oci {
    pub fn new() -> Result<Self> {
        Ok(Self { http: http::client()? })
    }

    fn url(repo: &Repo, rest: &str) -> Result<Url> {
        let host = if repo.host == "docker.io" { "registry-1.docker.io" } else { &repo.host };
        let name = host.split(':').next().unwrap_or(host);
        // As docker does, so that a registry on this machine needs no certificate.
        let scheme = if matches!(name, "localhost" | "127.0.0.1") { "http" } else { "https" };
        http::parse_url(&format!("{scheme}://{host}/v2/{}/{rest}", repo.path))
    }

    /// Sends a request, logging in if the registry asks for it.
    async fn send(&self, repo: &Repo, push: bool, build: impl Fn() -> RequestBuilder) -> Result<Response> {
        let service = Service { name: repo.host.clone(), token_env: "a login with `docker login`".into() };
        let response = send(&service, build()).await?;
        if response.status() != StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        let challenge = response.headers().get(header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok());
        let challenge = challenge.unwrap_or_default().to_owned();
        let login = login(&repo.host).await;
        if let Some(fields) = challenge.strip_prefix("Bearer ") {
            let token = self.token(repo, push, fields, login.as_ref()).await?;
            return send(&service, build().bearer_auth(token)).await;
        }
        match login {
            Some(login) if challenge.to_lowercase().starts_with("basic") => {
                send(&service, build().basic_auth(login.user, Some(login.secret))).await
            }
            _ => Err(no_access(repo)),
        }
    }

    async fn token(&self, repo: &Repo, push: bool, fields: &str, login: Option<&Login>) -> Result<String> {
        let field = |name: &str| {
            let start = fields.find(&format!("{name}=\""))? + name.len() + 2;
            Some(&fields[start..start + fields[start..].find('"')?])
        };
        let mut url = http::parse_url(field("realm").unwrap_or_default())?;
        let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
        if url.scheme() != "https" && !local {
            return Err(Error::BadResponse(format!("{} wants a login over an unencrypted connection", repo.host)));
        }
        let actions = if push { "pull,push" } else { "pull" };
        if let Some(service) = field("service") {
            url.query_pairs_mut().append_pair("service", service);
        }
        url.query_pairs_mut().append_pair("scope", &format!("repository:{}:{actions}", repo.path));
        let mut request = self.http.get(url);
        if let Some(login) = login {
            request = request.basic_auth(&login.user, Some(&login.secret));
        }
        let response = request.send().await?;
        if !response.status().is_success() {
            return Err(no_access(repo));
        }
        let answer: Value = parse(&body(response).await?)?;
        let token = answer.get("token").or_else(|| answer.get("access_token")).and_then(Value::as_str);
        token.map(str::to_owned).ok_or_else(|| no_access(repo))
    }

    /// The names of all tags.
    pub async fn tags(&self, repo: &Repo) -> Result<Vec<String>> {
        let url = Self::url(repo, "tags/list?n=1000")?;
        let response = self.send(repo, false, || self.http.get(url.clone())).await?;
        let tags: Tags = parse(&body(found(repo, response)?).await?)?;
        Ok(tags.tags.unwrap_or_default())
    }

    /// The digest that a tag stands for.
    pub async fn digest(&self, repo: &Repo, tag: &str) -> Result<String> {
        let response = self.manifest(repo, tag).await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Err(Error::RefNotFound { repo: repo.to_string(), reference: tag.to_owned() });
        }
        Ok(sha256(&body(found(repo, response)?).await?))
    }

    async fn manifest(&self, repo: &Repo, reference: &str) -> Result<Response> {
        let url = Self::url(repo, &format!("manifests/{reference}"))?;
        let accept = format!("{MANIFEST}, {DOCKER_MANIFEST}");
        self.send(repo, false, || self.http.get(url.clone()).header(header::ACCEPT, &accept)).await
    }

    /// Downloads everything in an artifact, checking it against its digest.
    pub async fn tree(&self, repo: &Repo, digest: &str) -> Result<(Tree, Blobs)> {
        let manifest = body(found(repo, self.manifest(repo, digest).await?)?).await?;
        let mismatch = |digest: &str| Error::HashMismatch { path: format!("{repo}@{digest}") };
        if sha256(&manifest) != digest {
            return Err(mismatch(digest));
        }
        let manifest: Manifest = parse(&manifest)?;
        let mut files = BTreeMap::new();
        let mut left = MAX_UNPACKED;
        for layer in manifest.layers.iter().filter(|layer| layer.media_type.contains("tar")) {
            if !super::is_digest(&layer.digest) {
                return Err(Error::BadResponse(format!("{repo} has a layer with an unusable digest")));
            }
            let url = Self::url(repo, &format!("blobs/{}", layer.digest))?;
            let response = self.send(repo, false, || self.http.get(url.clone())).await?;
            let bytes = body(found(repo, response)?).await?;
            if sha256(&bytes) != layer.digest {
                return Err(mismatch(&layer.digest));
            }
            left = unpack(&bytes, &mut files, left).map_err(|e| Error::BadResponse(format!("{repo}: {e}")))?;
        }
        if files.is_empty() {
            return Err(Error::BadResponse(format!("{repo} holds no files; it may be an image for several platforms")));
        }

        let mut dirs = BTreeSet::new();
        for path in files.keys() {
            dirs.extend(path.match_indices('/').map(|(at, _)| path[..at].to_owned()));
        }
        let dir = |path| TreeEntry { path, kind: EntryKind::Dir, sha: String::new(), size: 0 };
        let mut entries: Vec<_> = dirs.into_iter().map(dir).collect();
        let mut blobs = Vec::new();
        for (path, (kind, bytes)) in files {
            let sha = git_blob_sha(&bytes);
            entries.push(TreeEntry { path, kind, sha: sha.clone(), size: bytes.len() as u64 });
            blobs.push((sha, bytes));
        }
        Ok((Tree { commit: digest.to_owned(), entries }, blobs))
    }

    /// Publishes files under a tag, and returns the digest.
    pub async fn push(&self, repo: &Repo, tag: &str, files: &[Upload]) -> Result<String> {
        let layer = pack(files).map_err(|e| Error::BadResponse(e.to_string()))?;
        self.upload(repo, b"{}").await?;
        self.upload(repo, &layer).await?;
        let descriptor = |media_type: &str, bytes: &[u8]| json!({ "mediaType": media_type, "digest": sha256(bytes), "size": bytes.len() });
        let manifest = json!({
            "schemaVersion": 2,
            "mediaType": MANIFEST,
            "artifactType": ARTIFACT,
            "config": descriptor(EMPTY, b"{}"),
            "layers": [descriptor(LAYER, &layer)],
        });
        let manifest = serde_json::to_vec(&manifest).expect("manifests serialize");
        let url = Self::url(repo, &format!("manifests/{tag}"))?;
        let put = || self.http.put(url.clone()).header(header::CONTENT_TYPE, MANIFEST).body(manifest.clone());
        found(repo, self.send(repo, true, put).await?)?;
        Ok(sha256(&manifest))
    }

    async fn upload(&self, repo: &Repo, bytes: &[u8]) -> Result<()> {
        let digest = sha256(bytes);
        let url = Self::url(repo, &format!("blobs/{digest}"))?;
        let there = self.send(repo, true, || self.http.request(Method::HEAD, url.clone())).await?;
        if there.status().is_success() {
            return Ok(());
        }
        let start = Self::url(repo, "blobs/uploads/")?;
        let post = || self.http.post(start.clone()).header(header::CONTENT_LENGTH, 0);
        let response = found(repo, self.send(repo, true, post).await?)?;
        let to = response.headers().get(header::LOCATION).and_then(|v| v.to_str().ok());
        let mut to = to
            .and_then(|to| start.join(to).ok())
            .ok_or_else(|| Error::BadResponse(format!("{} did not say where to upload", repo.host)))?;
        to.query_pairs_mut().append_pair("digest", &digest);
        let put = || {
            let request = self.http.put(to.clone()).header(header::CONTENT_TYPE, "application/octet-stream");
            request.body(bytes.to_vec())
        };
        found(repo, self.send(repo, true, put).await?)?;
        Ok(())
    }
}

fn no_access(repo: &Repo) -> Error {
    let host = &repo.host;
    Error::NoAccess { repo: repo.to_string(), fix: format!("If it is private, run `docker login {host}`") }
}

fn found(repo: &Repo, response: Response) -> Result<Response> {
    match response.status() {
        StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(no_access(repo)),
        _ => check(response),
    }
}

fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Error::BadResponse(e.to_string()))
}

pub fn sha256(bytes: &[u8]) -> String {
    let hex: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

type Files = BTreeMap<String, (EntryKind, Vec<u8>)>;

/// Reads a layer into memory; nothing is written to disk. Returns how much more may be unpacked.
fn unpack(layer: &[u8], files: &mut Files, limit: u64) -> std::io::Result<u64> {
    let reader: Box<dyn Read> =
        if layer.starts_with(&[0x1f, 0x8b]) { Box::new(GzDecoder::new(layer)) } else { Box::new(layer) };
    let mut archive = tar::Archive::new(reader.take(limit));
    let mut left = limit;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let Ok(path) = String::from_utf8(entry.path_bytes().into_owned()) else { continue };
        let path = path.trim_start_matches("./").trim_end_matches('/').to_owned();
        let kind = match entry.header().entry_type() {
            tar::EntryType::Regular if entry.header().mode()? & 0o111 != 0 => EntryKind::Exec,
            tar::EntryType::Regular => EntryKind::File,
            tar::EntryType::Symlink => EntryKind::Symlink,
            _ => continue,
        };
        let mut bytes = Vec::new();
        if kind == EntryKind::Symlink {
            bytes = entry.link_name_bytes().unwrap_or_default().into_owned();
        } else {
            entry.read_to_end(&mut bytes)?;
        }
        left = left.saturating_sub(bytes.len() as u64);
        if left == 0 {
            return Err(std::io::Error::other("it is too large"));
        }
        files.insert(path, (kind, bytes));
    }
    Ok(left)
}

/// The same files always make the same archive, and so the same digest.
fn pack(files: &[Upload]) -> std::io::Result<Vec<u8>> {
    let mut sorted: Vec<_> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut archive = tar::Builder::new(GzBuilder::new().mtime(0).write(Vec::new(), Compression::default()));
    for file in sorted {
        let mut header = tar::Header::new_ustar();
        header.set_size(file.bytes.len() as u64);
        header.set_mode(if file.executable { 0o755 } else { 0o644 });
        header.set_mtime(0);
        archive.append_data(&mut header, &file.path, file.bytes.as_slice())?;
    }
    archive.into_inner()?.finish()
}

/// The login that `docker login` stored for a registry.
async fn login(host: &str) -> Option<Login> {
    let dir = std::env::var_os("DOCKER_CONFIG").map(PathBuf::from);
    let dir = dir.or_else(|| Some(std::env::home_dir()?.join(".docker")))?;
    let config: Value = serde_json::from_slice(&std::fs::read(dir.join("config.json")).ok()?).ok()?;
    let key = if host == "docker.io" { "https://index.docker.io/v1/" } else { host };
    let helper = config["credHelpers"][key].as_str().or_else(|| config["credsStore"].as_str());
    if let Some(helper) = helper.filter(|name| super::is_safe_name(name))
        && let Some(login) = ask_helper(helper, key).await
    {
        return Some(login);
    }
    let decoded = BASE64.decode(config["auths"][key]["auth"].as_str()?).ok()?;
    let (user, secret) = std::str::from_utf8(&decoded).ok()?.split_once(':')?;
    Some(Login { user: user.to_owned(), secret: secret.to_owned() })
}

async fn ask_helper(helper: &str, key: &str) -> Option<Login> {
    use tokio::io::AsyncWriteExt;
    let mut command = tokio::process::Command::new(format!("docker-credential-{helper}"));
    let pipe = std::process::Stdio::piped;
    let mut child = command.arg("get").stdin(pipe()).stdout(pipe()).stderr(std::process::Stdio::null()).spawn().ok()?;
    child.stdin.take()?.write_all(key.as_bytes()).await.ok()?;
    let output = child.wait_with_output().await.ok()?;
    serde_json::from_slice(&output.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_the_same_way_every_time_and_unpacks() {
        let file = |path: &str, executable| Upload { path: path.into(), executable, bytes: path.into() };
        let one = pack(&[file("a/SKILL.md", false), file("a/run", true)]).unwrap();
        assert_eq!(one, pack(&[file("a/run", true), file("a/SKILL.md", false)]).unwrap());
        let mut files = Files::new();
        unpack(&one, &mut files, 1000).unwrap_err();
        files.clear();
        unpack(&one, &mut files, MAX_UNPACKED).unwrap();
        assert_eq!(files["a/run"], (EntryKind::Exec, b"a/run".to_vec()));
        assert_eq!(files["a/SKILL.md"].0, EntryKind::File);
    }

    #[test]
    fn knows_sha256() {
        assert_eq!(sha256(b"{}"), "sha256:44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a");
    }
}
