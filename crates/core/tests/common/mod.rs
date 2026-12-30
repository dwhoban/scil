//! Loads the repositories recorded by `scripts/record-fixture.py`.

use std::{collections::HashMap, fs::File, path::Path};

use flate2::read::GzDecoder;
use scil_core::{
    source::Repo,
    store::{EntryKind, Tree, TreeEntry},
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Recorded {
    repo: String,
    commit: String,
    entries: Vec<Entry>,
    files: HashMap<String, String>,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    mode: String,
    sha: String,
}

pub struct Fixture {
    pub repo: Repo,
    pub tree: Tree,
    pub files: HashMap<String, String>,
}

pub fn load(name: &str) -> Fixture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../fixtures/{name}.json.gz"));
    let recorded: Recorded =
        serde_json::from_reader(std::io::BufReader::new(GzDecoder::new(File::open(path).unwrap()))).unwrap();
    let (owner, repo) = recorded.repo.split_once('/').unwrap();
    let entries = recorded.entries.into_iter().map(|e| TreeEntry {
        kind: EntryKind::from_mode(&e.mode).unwrap(),
        path: e.path,
        sha: e.sha,
        size: 0,
    });
    Fixture {
        repo: Repo { owner: owner.into(), name: repo.into() },
        tree: Tree { commit: recorded.commit, entries: entries.collect() },
        files: recorded.files,
    }
}
