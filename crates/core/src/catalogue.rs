//! Finds skills in a public or private catalogue: one JSON file that lists what many repositories
//! offer. It is searched on this machine, so nobody learns what was searched for.
//! The format: https://github.com/richardcase/satchel/blob/main/docs/registry-api.md

use std::path::Path;

use reqwest::{StatusCode, header};
use serde::{Deserialize, Serialize};

use crate::{
    Error, Result, config,
    source::http::{self, Service},
    store::files::{read_optional, write_atomic},
};

pub const DEFAULT_URL: &str = "https://richardcase.github.io/satchel-registry/v1/index.json";
const VERSION: u32 = 1;
const FRESH_SECONDS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Listing {
    pub name: String,
    /// What to give `scil add`.
    pub source: String,
    pub description: String,
    pub tags: Vec<String>,
    /// Empty if it is for every agent.
    pub agents: Vec<String>,
    pub stars: u64,
    pub curated: bool,
}

#[derive(Deserialize)]
struct Document {
    schema_version: u32,
    skills: Vec<Listing>,
}

#[derive(Serialize, Deserialize)]
struct Cached {
    etag: Option<String>,
    checked: i64,
    skills: Vec<Listing>,
}

#[derive(Debug, Default, Clone)]
pub struct Query {
    pub text: String,
    pub tags: Vec<String>,
    pub agent: Option<String>,
    pub curated: bool,
}

/// The catalogue the user chose, or the default one.
pub fn url() -> String {
    let named = std::env::var("SCIL_CATALOGUE_URL").ok().filter(|url| !url.is_empty());
    named.or_else(|| config::get().catalogue.as_ref().map(|c| c.url.clone())).unwrap_or_else(|| DEFAULT_URL.into())
}

/// Loads a catalogue, from the cache if it was checked within a day. A warning says when the server
/// could not be reached and an old copy is used.
pub async fn load(url: &str, cache: &Path, offline: bool) -> Result<(Vec<Listing>, Option<String>)> {
    let path = cache.join("catalogue").join(format!("{}.json", blake3::hash(url.as_bytes()).to_hex()));
    let cached: Option<Cached> = read_optional(&path)?.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let now = jiff::Timestamp::now().as_second();
    if let Some(cached) = &cached
        && (offline || (0..FRESH_SECONDS).contains(&(now - cached.checked)))
    {
        return Ok((cached.skills.clone(), None));
    }
    if offline {
        return Err(Error::Offline("the catalogue".into()));
    }
    match fetch(url, cached.as_ref(), now).await {
        Ok(new) => {
            write_atomic(&path, &serde_json::to_vec(&new).expect("listings serialize"))?;
            Ok((new.skills, None))
        }
        Err(error) => match cached {
            Some(cached) => Ok((cached.skills, Some(format!("using an old copy of the catalogue: {error}")))),
            None => Err(error),
        },
    }
}

async fn fetch(url: &str, cached: Option<&Cached>, now: i64) -> Result<Cached> {
    let service = Service { name: "the catalogue".into(), token_env: "SCIL_CATALOGUE_URL".into() };
    let mut request = http::client()?.get(http::parse_url(url)?);
    if let Some(etag) = cached.and_then(|cached| cached.etag.as_ref()) {
        request = request.header(header::IF_NONE_MATCH, etag);
    }
    let response = http::send(&service, request).await?;
    if response.status() == StatusCode::NOT_MODIFIED
        && let Some(cached) = cached
    {
        return Ok(Cached { etag: cached.etag.clone(), checked: now, skills: cached.skills.clone() });
    }
    let response = http::check(response)?;
    let etag = response.headers().get(header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok(Cached { etag, checked: now, skills: parse(&http::body(response).await?)? })
}

fn parse(body: &[u8]) -> Result<Vec<Listing>> {
    let bad = |reason: String| Error::BadResponse(format!("the catalogue is not usable: {reason}"));
    let document: Document = serde_json::from_slice(body).map_err(|e| bad(e.to_string()))?;
    if document.schema_version != VERSION {
        return Err(bad(format!("version {} needs a newer scil", document.schema_version)));
    }
    let translate = |mut listing: Listing| {
        listing.source = source(&listing.source);
        listing
    };
    Ok(document.skills.into_iter().map(translate).filter(|listing| !listing.name.is_empty()).collect())
}

/// Catalogues write `owner/repo/path/to/skill` and `https://host/repo.git//path`. scil puts a `#`
/// before the path.
fn source(raw: &str) -> String {
    let start = raw.find("://").map_or(0, |at| at + 3);
    if let Some(at) = raw[start..].find("//") {
        return format!("{}#{}", &raw[..start + at], &raw[start + at + 2..]);
    }
    if start > 0 || raw.contains('#') {
        return raw.to_owned();
    }
    match raw.match_indices('/').nth(1) {
        Some((at, _)) => format!("{}#{}", &raw[..at], &raw[at + 1..]),
        None => raw.to_owned(),
    }
}

/// The listings that match, best first.
pub fn search<'a>(listings: &'a [Listing], query: &Query) -> Vec<&'a Listing> {
    let text = query.text.to_lowercase();
    let words: Vec<_> = text.split_whitespace().collect();
    let fits_agent = |listing: &Listing| match &query.agent {
        // Catalogues say `claude` where scil says `claude-code`.
        Some(id) => {
            let is_it = |a: &String| a == id || id.strip_prefix(a.as_str()).is_some_and(|rest| rest.starts_with('-'));
            listing.agents.is_empty() || listing.agents.iter().any(is_it)
        }
        None => true,
    };
    let mut found: Vec<_> = listings
        .iter()
        .filter(|listing| !query.curated || listing.curated)
        .filter(|listing| query.tags.iter().all(|tag| listing.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))))
        .filter(|listing| fits_agent(listing))
        .filter_map(|listing| Some((score(listing, &text, &words)?, listing)))
        .collect();
    found.sort_by_key(|(score, listing)| {
        (std::cmp::Reverse((*score, listing.curated, listing.stars)), &listing.name, &listing.source)
    });
    found.into_iter().map(|(_, listing)| listing).collect()
}

/// How well a listing fits, or `None` if a word is nowhere in it.
fn score(listing: &Listing, text: &str, words: &[&str]) -> Option<u32> {
    let name = listing.name.to_lowercase();
    if !text.is_empty() && name == text {
        return Some(1000);
    }
    let elsewhere = format!("{} {}", listing.source, listing.tags.join(" ")).to_lowercase();
    let description = listing.description.to_lowercase();
    words.iter().try_fold(0, |total, word| {
        let points = if name.split(['-', '_', '.']).any(|part| part == *word) {
            10
        } else if name.contains(word) {
            6
        } else if elsewhere.contains(word) {
            3
        } else if description.contains(word) {
            1
        } else {
            return None;
        };
        Some(total + points)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_sources() {
        assert_eq!(source("a/b/skills/x"), "a/b#skills/x");
        assert_eq!(source("a/b"), "a/b");
        assert_eq!(source("https://git.example.com/a/b.git//x/y"), "https://git.example.com/a/b.git#x/y");
        assert_eq!(source("oci://ghcr.io/a/b:v1"), "oci://ghcr.io/a/b:v1");
    }

    #[test]
    fn finds_the_best_match_first() {
        let listing = |name: &str, description: &str, stars| Listing {
            name: name.into(),
            description: description.into(),
            stars,
            agents: if stars == 7 { vec!["claude".into()] } else { vec![] },
            ..Listing::default()
        };
        let all = [
            listing("pdf-forms", "", 1),
            listing("word", "Not for PDF", 900),
            listing("pdf", "", 0),
            listing("x", "", 7),
        ];
        let names = |query: Query| search(&all, &query).iter().map(|l| l.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(Query { text: "PDF".into(), ..Query::default() }), ["pdf", "pdf-forms", "word"]);
        assert!(names(Query { text: "pdf nothing".into(), ..Query::default() }).is_empty());
        let agent = |id: &str| names(Query { agent: Some(id.into()), ..Query::default() }).contains(&"x".to_owned());
        assert!(agent("claude-code") && !agent("codex"));
    }

    #[test]
    fn refuses_catalogues_it_does_not_understand() {
        assert!(parse(br#"{"schema_version": 2, "skills": []}"#).is_err());
        assert!(parse(br#"{"schema_version": 1, "skills": [{"name": "a", "new": 1}]}"#).unwrap()[0].source.is_empty());
    }
}
