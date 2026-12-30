mod common;

use std::{collections::HashMap, time::Instant};

use scil_core::{
    index::{self, GroupKind, HiddenReason, Index},
    source::Repo,
    store::{EntryKind, Tree, TreeEntry},
};

fn index(name: &str) -> Index {
    let fixture = common::load(name);
    let index = index::build(&fixture.repo, &fixture.tree, &fixture.files);
    assert_eq!(index.warnings, Vec::<String>::new(), "{name}");
    let missing: Vec<_> = index.skills().filter(|(_, s)| s.description.is_none()).map(|(_, s)| &s.path).collect();
    assert!(missing.is_empty(), "{name}: no description for {missing:?}");
    index
}

fn groups(index: &Index) -> Vec<(&str, GroupKind, usize)> {
    index.groups.iter().map(|g| (g.name.as_str(), g.kind, g.skills.len())).collect()
}

#[test]
fn atmos_shows_both_trees_and_both_copies() {
    let index = index("atmos");
    assert_eq!(groups(&index), [("atmos", GroupKind::Plugin, 58), (".claude/skills", GroupKind::Directory, 36)]);

    let copies: Vec<_> =
        index.skills().filter(|(_, s)| s.duplicate).map(|(_, s)| (s.path.as_str(), s.preferred)).collect();
    assert_eq!(copies, [("agent-skills/skills/atmos-asciicast", true), (".claude/skills/atmos-asciicast", false)]);
    assert_eq!(index.find("atmos-asciicast").len(), 2);
    assert_eq!(index.find(".claude/skills/atmos-asciicast").len(), 1);

    let hidden: Vec<_> = index.hidden.iter().map(|h| (h.skill.path.as_str(), h.reason)).collect();
    assert_eq!(hidden, [("pkg/ai/skills/marketplace/testdata/valid-skill", HiddenReason::Fixture)]);
}

#[test]
fn mattpocock_separates_published_skills_from_drafts() {
    let index = index("mattpocock");
    assert_eq!(
        groups(&index),
        [
            ("mattpocock-skills", GroupKind::Plugin, 27),
            ("in-progress", GroupKind::Category, 9),
            ("misc", GroupKind::Category, 3),
        ]
    );
    let (_, tdd) = index.skills().find(|(_, s)| s.name == "tdd").unwrap();
    assert_eq!(tdd.category.as_deref(), Some("engineering"));
}

#[test]
fn cloudflare_merges_its_manifests_into_one_plugin() {
    assert_eq!(groups(&index("cloudflare")), [("cloudflare", GroupKind::Plugin, 25)]);
}

#[test]
fn hashicorp_groups_by_plugin() {
    let index = index("hashicorp");
    assert_eq!(groups(&index), [("terraform", GroupKind::Plugin, 16), ("packer", GroupKind::Plugin, 4)]);
    assert!(index.groups.iter().all(|g| g.description.is_some()));
}

fn build(files: &[(&str, &str)]) -> Index {
    let entries = files.iter().map(|(path, _)| TreeEntry {
        path: (*path).into(),
        kind: EntryKind::File,
        sha: String::new(),
        size: 0,
    });
    let tree = Tree { commit: String::new(), entries: entries.collect() };
    let files: HashMap<_, _> = files.iter().map(|(p, c)| ((*p).to_owned(), (*c).to_owned())).collect();
    index::build(&Repo { owner: "o".into(), name: "Repo".into() }, &tree, &files)
}

#[test]
fn hides_nested_and_internal_skills() {
    let index = build(&[
        ("skills/a/SKILL.md", ""),
        ("skills/a/examples/b/SKILL.md", ""),
        ("skills/c/SKILL.md", "---\nmetadata:\n  internal: true\n---\n"),
    ]);
    assert_eq!(index.skills().map(|(_, s)| s.name.as_str()).collect::<Vec<_>>(), ["a"]);
    let hidden: Vec<_> = index.hidden.iter().map(|h| (h.skill.name.as_str(), h.reason)).collect();
    assert_eq!(hidden, [("b", HiddenReason::Nested), ("c", HiddenReason::Internal)]);
    assert_eq!(index.find("b").len(), 1, "hidden skills can still be asked for by name");
}

#[test]
fn a_skill_at_the_root_does_not_hide_the_others() {
    let index = build(&[("SKILL.md", ""), ("other/SKILL.md", ""), ("skills/x/SKILL.md", "")]);
    let names: Vec<_> = index.skills().map(|(_, s)| s.name.as_str()).collect();
    assert_eq!(names, ["other", "repo", "x"]);
}

#[test]
fn unsafe_names_become_safe() {
    let index = build(&[("skills/x/SKILL.md", "---\nname: ../../Evil Name/\n---\n")]);
    assert_eq!(index.groups[0].skills[0].name, "evil-name");
    assert_eq!(index::slug("..").as_deref(), None);
}

/// The plan's offline budget. Needs an optimized build: `cargo test --release -- --ignored`.
#[test]
#[ignore = "timing; run with --release"]
fn parses_and_groups_atmos_within_50_ms() {
    let fixture = common::load("atmos");
    let mut times: Vec<_> = (0..20)
        .map(|_| {
            let start = Instant::now();
            let index = index::build(&fixture.repo, &fixture.tree, &fixture.files);
            assert_eq!(index.skills().count(), 94);
            start.elapsed()
        })
        .collect();
    times.sort();
    println!("median {:?}", times[10]);
    assert!(times[10].as_millis() < 50, "median {:?}", times[10]);
}
