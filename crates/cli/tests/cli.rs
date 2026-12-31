//! Runs the real binary against a fake GitHub.

use std::{
    fs,
    path::{Path, PathBuf},
};

use assert_cmd::Command;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use tempfile::TempDir;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{basic_auth, header, method, path, query_param},
};

const C1: &str = "1111111111111111111111111111111111111111";
const GIT: &str = "/git/o/r.git/git-upload-pack";
const C3: &str = "3333333333333333333333333333333333333333";
const C2: &str = "2222222222222222222222222222222222222222";

struct File(&'static str, &'static str, &'static str);

fn sha(content: &str) -> String {
    let digest = Sha1::digest(format!("blob {}\0{content}", content.len()));
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn tree(commit: &str, files: &[File]) -> Value {
    let mut entries: Vec<_> = files
        .iter()
        .map(
            |File(path, mode, content)| json!({"path": path, "mode": mode, "sha": sha(content), "size": content.len()}),
        )
        .collect();
    let mut dirs: Vec<_> = files.iter().flat_map(|f| f.0.match_indices('/').map(|(i, _)| &f.0[..i])).collect();
    dirs.sort();
    dirs.dedup();
    entries.extend(dirs.into_iter().map(|dir| json!({"path": dir, "mode": "040000", "sha": C1})));
    json!({"sha": commit, "tree": entries})
}

struct World {
    server: MockServer,
    dir: TempDir,
}

impl World {
    async fn new() -> Self {
        let world = Self { server: MockServer::start().await, dir: tempfile::tempdir().unwrap() };
        fs::create_dir_all(world.project().join(".git")).unwrap();
        world
    }

    fn home(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("home")
    }

    fn project(&self) -> PathBuf {
        self.home().join("project")
    }

    async fn get(&self, url: &str, response: ResponseTemplate) {
        Mock::given(method("GET")).and(path(url)).respond_with(response).mount(&self.server).await;
    }

    /// Makes `commit` the tip of the default branch, in a repository without tags.
    async fn publish(&self, commit: &str, files: &[File]) {
        self.server.reset().await;
        self.refs(&[("HEAD", commit), ("refs/heads/main", commit)]).await;
        self.contents(commit, files).await;
    }

    /// Answers `git ls-remote`.
    async fn refs(&self, refs: &[(&str, &str)]) {
        let line = |(name, commit): &(&str, &str)| format!("{:04x}{commit} {name}\n", name.len() + 46);
        let body = refs.iter().map(line).collect::<String>() + "0000";
        let answer = ResponseTemplate::new(200).set_body_string(body);
        Mock::given(method("POST")).and(path(GIT)).respond_with(answer).mount(&self.server).await;
    }

    async fn contents(&self, commit: &str, files: &[File]) {
        let listing = ResponseTemplate::new(200).set_body_json(tree(commit, files));
        self.get(&format!("/repos/o/r/git/trees/{commit}"), listing).await;
        for File(file, _, content) in files {
            self.get(&format!("/raw/o/r/{commit}/{file}"), ResponseTemplate::new(200).set_body_string(*content)).await;
        }
    }

    fn scil(&self, args: &[&str]) -> Run {
        self.scil_with(args, &[])
    }

    fn scil_with(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        let output = Command::new(env!("CARGO_BIN_EXE_scil"))
            .args(args)
            .current_dir(self.project())
            .env_clear()
            .env("HOME", self.home())
            .env("XDG_CACHE_HOME", self.home().join(".cache"))
            .env("XDG_STATE_HOME", self.home().join(".state"))
            .env("SCIL_GITHUB_API_URL", self.server.uri())
            .env("SCIL_GITHUB_GIT_URL", format!("{}/git", self.server.uri()))
            .env("SCIL_GITHUB_RAW_URL", format!("{}/raw", self.server.uri()))
            .envs(env.iter().copied())
            .output()
            .unwrap();
        Run {
            code: output.status.code().unwrap(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn lock(&self, root: &Path) -> Value {
        serde_json::from_slice(&fs::read(root.join(".agents/skills.lock.json")).unwrap()).unwrap()
    }
}

#[derive(Debug)]
struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| panic!("{e}: {self:?}"))
    }
}

const A: &str = "---\nname: a\ndescription: Does a\n---\n";
const B: &str = "---\nname: b\ndescription: Does b\n---\n";

fn repo() -> Vec<File> {
    vec![
        File("skills/a/SKILL.md", "100644", A),
        File("skills/a/run.sh", "100755", "#!/bin/sh\n"),
        File("skills/a/shared.md", "120000", "../../docs/shared.md"),
        File("skills/a/more", "120000", "../../docs"),
        File("skills/a/outside", "120000", "../../../../etc/passwd"),
        File("skills/b/SKILL.md", "100644", B),
        File("docs/shared.md", "100644", "shared"),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn browse_uses_one_api_call_and_then_works_offline() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    let first = world.scil(&["browse", "o/r", "--json"]);
    assert_eq!(first.code, 0, "{first:?}");
    let report = first.json();
    assert_eq!((report["total"].as_u64(), report["commit"].as_str()), (Some(2), Some(C1)));
    assert_eq!(report["groups"][0]["skills"][0]["description"], "Does a");
    let requests = world.server.received_requests().await.unwrap();
    assert_eq!(requests.iter().filter(|r| r.url.path().starts_with("/repos/")).count(), 1);

    world.server.reset().await;
    assert_eq!(world.scil(&["browse", "o/r", "--json", "--offline"]).json(), report);
    let missing = world.scil(&["browse", "o/other", "--offline"]);
    assert_eq!(missing.code, 1);
    assert!(missing.stderr.contains("offline"), "{missing:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn add_installs_into_a_project() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    let dry = world.scil(&["add", "o/r#a", "--dry-run"]);
    assert!(dry.stdout.contains("would install a"), "{dry:?}");
    assert!(!world.project().join(".agents").exists(), "a dry run changes nothing");

    let run = world.scil(&["add", "o/r#a"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stderr.contains("outside: skipped"), "{run:?}");
    let skill = world.project().join(".agents/skills/a");
    assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), A);
    assert_eq!(fs::read_to_string(skill.join("shared.md")).unwrap(), "shared");
    assert_eq!(fs::read_to_string(skill.join("more/shared.md")).unwrap(), "shared");
    assert!(!skill.join("shared.md").is_symlink() && !skill.join("outside").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |file: &Path| fs::metadata(file).unwrap().permissions().mode();
        assert_ne!(mode(&skill.join("run.sh")) & 0o100, 0);
        assert_eq!(mode(&skill.join("SKILL.md")) & 0o111, 0);
        assert_ne!(mode(&world.project().join(".agents/skills.lock.json")) & 0o044, 0, "readable by others");
    }

    let lock = world.lock(&world.project());
    let entry = &lock["entries"][0];
    assert_eq!(entry["source"], json!({"kind": "github", "id": "o/r", "path": "skills/a"}));
    assert_eq!((&entry["ref"], &entry["commit"], &entry["policy"]), (&json!("HEAD"), &json!(C1), &json!("auto")));
    assert_eq!(entry["targets"], json!(["opencode"]));

    let again = world.scil(&["add", "o/r#a"]);
    assert!(again.stdout.contains("already up to date"), "{again:?}");
    assert_eq!(world.lock(&world.project()), lock);
}

#[tokio::test(flavor = "multi_thread")]
async fn add_installs_globally_without_touching_the_project() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    let run = world.scil(&["add", "o/r#b", "--global", "--json"]);
    assert_eq!(run.json()["scope"], "global", "{run:?}");
    assert!(world.home().join(".agents/skills/b/SKILL.md").exists());
    assert_eq!(world.lock(&world.home())["entries"][0]["name"], "b");
    assert!(!world.project().join(".agents").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn add_updates_its_own_files_but_never_yours() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a"]);
    let skill = world.project().join(".agents/skills/a");

    let newer = "---\nname: a\n---\nnew";
    world.publish(C2, &[File("skills/a/SKILL.md", "100644", newer), File("skills/b/SKILL.md", "100644", B)]).await;
    let run = world.scil(&["add", "o/r#a"]);
    assert!(run.stdout.contains("updated a"), "{run:?}");
    assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), newer);
    assert!(!skill.join("run.sh").exists(), "files removed upstream go away");
    assert_eq!(world.lock(&world.project())["entries"][0]["commit"], C2);

    // One edited skill and one new one: the edit is kept, and the exit code says "partly".
    fs::write(skill.join("SKILL.md"), "mine").unwrap();
    world.publish(C1, &repo()).await;
    let run = world.scil(&["add", "o/r#a", "--skill", "b"]);
    assert_eq!(run.code, 2, "{run:?}");
    assert!(run.stderr.contains("local changes"), "{run:?}");
    assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), "mine");

    let by_hand = world.home().join(".agents/skills/b");
    fs::create_dir_all(&by_hand).unwrap();
    let run = world.scil(&["add", "o/r#b", "-g"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("not created by scil"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicates_are_never_chosen_silently() {
    let world = World::new().await;
    world
        .publish(
            C1,
            &[
                File(".claude/skills/a/SKILL.md", "100644", "---\nname: a\n---\ninternal"),
                File("pack/skills/a/SKILL.md", "100644", A),
                File(".claude-plugin/marketplace.json", "100644", r#"{"plugins":[{"name":"p","source":"./pack"}]}"#),
            ],
        )
        .await;
    let run = world.scil(&["add", "o/r#a"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("o/r#pack/skills/a\n  o/r#.claude/skills/a"), "{run:?}");

    let run = world.scil(&["add", "o/r#a", "--yes"]);
    assert!(run.stderr.contains("using the suggested one, pack/skills/a"), "{run:?}");
    assert_eq!(world.lock(&world.project())["entries"][0]["group"], "p");

    let run = world.scil(&["add", "o/r#.claude/skills/a", "-g"]);
    assert_eq!(run.code, 0, "{run:?}");
    let installed = fs::read_to_string(world.home().join(".agents/skills/a/SKILL.md")).unwrap();
    assert!(installed.ends_with("internal"));
}

#[tokio::test(flavor = "multi_thread")]
async fn hostile_paths_are_refused() {
    let world = World::new().await;
    world.publish(C1, &[File("skills/a/SKILL.md", "100644", A), File("skills/a/../../evil", "100644", "x")]).await;
    // The raw URL would be normalized, so serve the file from the API as GitHub would.
    let blob = ResponseTemplate::new(200).set_body_string("x");
    world.get(&format!("/repos/o/r/git/blobs/{}", sha("x")), blob).await;
    let run = world.scil(&["add", "o/r#a"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("unsafe path"), "{run:?}");
    assert!(!world.project().join(".agents").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn corrupted_downloads_are_refused() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.server.reset().await;
    world.refs(&[("HEAD", C1)]).await;
    world.get(&format!("/repos/o/r/git/trees/{C1}"), ResponseTemplate::new(200).set_body_json(tree(C1, &repo()))).await;
    world.get(&format!("/raw/o/r/{C1}/skills/a/SKILL.md"), ResponseTemplate::new(200).set_body_string("bad")).await;
    let blob = ResponseTemplate::new(200).set_body_string("also bad");
    world.get(&format!("/repos/o/r/git/blobs/{}", sha(A)), blob.clone()).await;
    world.get(&format!("/repos/o/r/git/blobs/{}", sha(B)), blob).await;
    let run = world.scil(&["browse", "o/r"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("did not match its git hash"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn rate_limits_and_outages_fall_back_to_the_cache() {
    let world = World::new().await;
    world.refs(&[("HEAD", C1)]).await;
    let limited = ResponseTemplate::new(403).insert_header("x-ratelimit-remaining", "0");
    world.get(&format!("/repos/o/r/git/trees/{C1}"), limited.clone()).await;
    let run = world.scil(&["browse", "o/r"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("GITHUB_TOKEN"), "{run:?}");

    world.publish(C1, &repo()).await;
    world.scil(&["browse", "o/r"]);
    // A new commit whose files cannot be listed.
    world.server.reset().await;
    world.refs(&[("HEAD", C2)]).await;
    world.get(&format!("/repos/o/r/git/trees/{C2}"), limited).await;
    let run = world.scil(&["browse", "o/r"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stderr.contains("may be out of date"), "{run:?}");

    world.server.reset().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(503)).mount(&world.server).await;
    let run = world.scil(&["browse", "o/r"]);
    assert!(run.code == 0 && run.stderr.contains("may be out of date"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn very_large_repositories_are_listed_in_parts() {
    let world = World::new().await;
    world.refs(&[("HEAD", C1)]).await;
    let page = |entries: Value| ResponseTemplate::new(200).set_body_json(json!({"tree": entries}));
    let cut = ResponseTemplate::new(200).set_body_json(json!({"tree": [], "truncated": true}));
    let whole = Mock::given(method("GET")).and(path(format!("/repos/o/r/git/trees/{C1}")));
    whole.and(query_param("recursive", "1")).respond_with(cut).with_priority(1).mount(&world.server).await;
    let dir = json!([{"path": "skills", "mode": "040000", "sha": C2}]);
    world.get(&format!("/repos/o/r/git/trees/{C1}"), page(dir)).await;
    let file = json!([{"path": "a/SKILL.md", "mode": "100644", "sha": sha(A), "size": A.len()}]);
    world.get(&format!("/repos/o/r/git/trees/{C2}"), page(file)).await;
    world.get(&format!("/raw/o/r/{C1}/skills/a/SKILL.md"), ResponseTemplate::new(200).set_body_string(A)).await;
    let run = world.scil(&["browse", "o/r", "--json"]);
    assert_eq!(run.json()["groups"][0]["skills"][0]["path"], "skills/a", "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_newest_version_is_the_default() {
    let world = World::new().await;
    let refs = [("HEAD", C2), ("refs/tags/v1.9.0", C3), ("refs/tags/v1.10.0", C1), ("refs/tags/v2.0.0-rc.1", C3)];
    world.refs(&refs).await;
    world.contents(C1, &[File("skills/a/SKILL.md", "100644", A)]).await;
    world.contents(C2, &repo()).await;

    let run = world.scil(&["add", "o/r#a"]);
    assert_eq!(run.code, 0, "{run:?}");
    let entry = &world.lock(&world.project())["entries"][0];
    let fields = (&entry["ref"], &entry["commit"], &entry["policy"]);
    assert_eq!(fields, (&json!("v1.10.0"), &json!(C1), &json!("auto")));

    // `b` has not been released yet.
    let run = world.scil(&["add", "o/r#b"]);
    assert!(run.code == 1 && run.stderr.contains("use o/r@HEAD#b"), "{run:?}");
    let run = world.scil(&["add", "o/r@HEAD#b"]);
    assert_eq!(run.code, 0, "{run:?}");
    let entry = &world.lock(&world.project())["entries"][1];
    let fields = (&entry["ref"], &entry["commit"], &entry["policy"]);
    assert_eq!(fields, (&json!("HEAD"), &json!(C2), &json!("pin")));
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_without_skills_fall_back_to_the_default_branch() {
    let world = World::new().await;
    world.refs(&[("HEAD", C2), ("refs/tags/v1.0.0", C1)]).await;
    world.contents(C1, &[File("README.md", "100644", "")]).await;
    world.contents(C2, &repo()).await;
    let report = world.scil(&["browse", "o/r", "--json"]).json();
    assert_eq!((&report["ref"], &report["total"]), (&json!("HEAD"), &json!(2)));
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_repositories_and_references_are_reported() {
    let world = World::new().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(401)).mount(&world.server).await;
    let run = world.scil(&["browse", "o/r"]);
    assert!(run.code == 1 && run.stderr.contains("o/r was not found"), "{run:?}");

    world.publish(C1, &repo()).await;
    assert_eq!(world.scil(&["browse", "o/r@main", "--json"]).json()["ref"], "main");
    world.get("/repos/o/r/commits/nope", ResponseTemplate::new(422)).await;
    let run = world.scil(&["browse", "o/r@nope"]);
    assert!(run.stderr.contains("no branch, tag or commit `nope`"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn mistakes_get_clear_answers() {
    let world = World::new().await;
    assert_eq!(world.scil(&["nonsense"]).code, 64);
    assert_eq!(world.scil(&["browse", "not-a-repo"]).code, 64);
    world.publish(C1, &repo()).await;
    let run = world.scil(&["add", "o/r"]);
    assert!(run.code == 1 && run.stderr.contains("name a skill"), "{run:?}");
    let run = world.scil(&["add", "o/r#zzz", "--json"]);
    assert!(run.code == 1 && run.json()["error"].as_str().unwrap().contains("no skill `zzz`"), "{run:?}");
    let run = world.scil(&["add", "o/r#a", "--agent", "nope"]);
    assert!(run.code == 1 && run.stderr.contains("Supported: adal"), "{run:?}");
}

const A2: &str = "---\nname: a\ndescription: Does more\n---\n";

fn names(lock: &Value) -> Vec<&str> {
    lock["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn update_changes_only_what_is_new() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a", "--skill", "b"]);
    let before = world.lock(&world.project());

    let run = world.scil(&["update"]);
    assert!(run.code == 0 && run.stdout.contains("2 skills are already up to date"), "{run:?}");

    // `a` moved and changed, `b` did not.
    let next = [File("skills/new/a/SKILL.md", "100644", A2), File("skills/b/SKILL.md", "100644", B)];
    world.publish(C2, &next).await;
    let dry = world.scil(&["update", "--dry-run"]);
    assert!(dry.stdout.contains("would update a"), "{dry:?}");
    assert_eq!(world.lock(&world.project()), before, "a dry run changes nothing");

    let report = world.scil(&["update", "--json"]).json();
    assert_eq!((&report["skills"][0]["status"], &report["skills"][0]["to"]["commit"]), (&json!("updated"), &json!(C2)));
    assert_eq!(report["skills"][1]["status"], "upToDate");
    let lock = world.lock(&world.project());
    assert_eq!(lock["entries"][0]["source"]["path"], "skills/new/a");
    assert_eq!(lock["entries"][0]["targets"], json!(["opencode"]));
    assert_eq!(lock["entries"][1], before["entries"][1], "unchanged skills cause no diff");
    let skill = world.project().join(".agents/skills/a");
    assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), A2);
    assert!(!skill.join("run.sh").exists(), "files that are gone upstream are removed");
}

#[tokio::test(flavor = "multi_thread")]
async fn update_leaves_your_choices_alone() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a", "--skill", "b"]);
    let skills = world.project().join(".agents/skills");
    fs::write(skills.join("a/SKILL.md"), "mine").unwrap();
    fs::remove_dir_all(skills.join("b")).unwrap();

    world.publish(C2, &[File("skills/a/SKILL.md", "100644", A2), File("skills/b/SKILL.md", "100644", B)]).await;
    let run = world.scil(&["update"]);
    assert_eq!(run.code, 2, "{run:?}");
    assert!(run.stderr.contains("local changes") && run.stderr.contains("skipped b"), "{run:?}");
    assert_eq!(fs::read_to_string(skills.join("a/SKILL.md")).unwrap(), "mine");
    assert!(!skills.join("b").exists());

    // Gone from the repository.
    world.publish(C3, &[File("skills/b/SKILL.md", "100644", B)]).await;
    let run = world.scil(&["update", "a"]);
    assert!(run.code == 1 && run.stderr.contains("no longer has `a`"), "{run:?}");
    let run = world.scil(&["update", "zzz"]);
    assert!(run.code == 1 && run.stderr.contains("`zzz` is not installed"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn update_follows_versions_unless_pinned() {
    let world = World::new().await;
    let a = |text| [File("skills/a/SKILL.md", "100644", text), File("skills/b/SKILL.md", "100644", B)];
    world.refs(&[("HEAD", C1), ("refs/tags/v1.0.0", C1)]).await;
    world.contents(C1, &a(A)).await;
    world.scil(&["add", "o/r#a"]);
    world.scil(&["add", "o/r@v1.0.0#a", "--global"]);

    world.server.reset().await;
    world.refs(&[("HEAD", C2), ("refs/tags/v1.0.0", C1), ("refs/tags/v1.1.0", C2)]).await;
    world.contents(C2, &a(A2)).await;
    let run = world.scil(&["update"]);
    assert!(run.code == 1 && run.stderr.contains("--scope"), "{run:?}");
    let run = world.scil(&["update", "--scope", "project"]);
    assert!(run.stdout.contains("v1.0.0 → v1.1.0"), "{run:?}");
    let run = world.scil_with(&["update", "--global"], &[("SCIL_SCOPE", "project")]);
    assert!(run.stdout.contains("already up to date"), "{run:?}");
    assert_eq!(world.lock(&world.home())["entries"][0]["ref"], "v1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_deletes_skills_but_not_your_changes() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a", "--skill", "b"]);
    let skills = world.project().join(".agents/skills");
    fs::create_dir(skills.join("mine")).unwrap();

    assert!(world.scil(&["remove", "a", "--dry-run"]).stdout.contains("would remove a"));
    let run = world.scil(&["remove", "a"]);
    assert!(run.code == 0 && run.stdout.contains("removed a"), "{run:?}");
    assert!(!skills.join("a").exists());
    assert_eq!(names(&world.lock(&world.project())), ["b"]);

    let run = world.scil(&["remove", "mine"]);
    assert!(run.code == 1 && run.stderr.contains("not installed") && skills.join("mine").exists(), "{run:?}");

    fs::write(skills.join("b/SKILL.md"), "changed").unwrap();
    let run = world.scil(&["rm", "b"]);
    assert!(run.code == 1 && run.stderr.contains("--force") && skills.join("b").exists(), "{run:?}");
    assert_eq!(world.scil(&["rm", "b", "--force"]).code, 0);
    assert_eq!(fs::read_dir(&skills).unwrap().count(), 1, "only `mine` is left");

    assert_eq!(world.scil(&["remove"]).code, 1, "never guesses what to remove");
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_clears_entries_whose_files_are_gone() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a", "--skill", "b"]);
    fs::remove_dir_all(world.project().join(".agents/skills/a")).unwrap();
    let run = world.scil(&["remove", "O/R"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stdout.contains("removed b") && run.stdout.contains("cleared from the lock file"), "{run:?}");
    assert!(names(&world.lock(&world.project())).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_lock_file_cannot_reach_outside() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a"]);
    let path = world.project().join(".agents/skills.lock.json");
    let lock = fs::read_to_string(&path).unwrap().replace(r#""name": "a""#, r#""name": "../../src""#);
    fs::write(&path, lock).unwrap();
    fs::create_dir(world.project().join("src")).unwrap();
    for command in ["remove", "update"] {
        let run = world.scil(&[command, "o/r"]);
        assert!(run.code == 1 && run.stderr.contains("not a usable name"), "{run:?}");
    }
    assert_eq!(world.scil(&["remove", "o/r", "--force"]).code, 1);
    assert!(world.project().join("src").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn install_restores_a_fresh_clone_from_the_lock_file() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a", "--skill", "b", "--agent", "claude-code"]);
    world.scil(&["add", "o/r#b", "--global"]);
    let lock = world.lock(&world.project());
    let skills = world.project().join(".agents/skills");
    let read = |file: &str| fs::read_to_string(skills.join(file)).unwrap();
    fs::remove_dir_all(&skills).unwrap();
    fs::remove_dir_all(world.project().join(".claude")).unwrap();
    fs::remove_dir_all(world.home().join(".cache")).unwrap();

    // The repository has moved on, but the lock file has not.
    world.publish(C2, &[File("skills/a/SKILL.md", "100644", A2)]).await;
    world.contents(C1, &repo()).await;
    let dry = world.scil(&["install", "--dry-run"]);
    assert!(dry.stdout.contains("would install 2 skills") && !skills.exists(), "{dry:?}");
    let run = world.scil(&["install"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!((read("a/SKILL.md").as_str(), read("a/more/shared.md").as_str()), (A, "shared"));
    assert_eq!(fs::read_to_string(world.project().join(".claude/skills/a/SKILL.md")).unwrap(), A);
    assert_eq!(world.lock(&world.project()), lock);

    // Nothing to do needs no network.
    world.server.reset().await;
    let run = world.scil(&["install"]);
    assert!(run.code == 0 && run.stdout.contains("2 skills were already in place"), "{run:?}");

    fs::write(skills.join("a/SKILL.md"), "mine").unwrap();
    let run = world.scil(&["install"]);
    assert!(run.code == 2 && run.stderr.contains("--force") && read("a/SKILL.md") == "mine", "{run:?}");
    let run = world.scil(&["install", "a", "--force"]);
    assert!(run.code == 0 && run.stdout.contains("put back a") && read("a/SKILL.md") == A, "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn install_refuses_files_that_do_not_match_the_lock_file() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a"]);
    let path = world.project().join(".agents/skills.lock.json");
    let lock = fs::read_to_string(&path).unwrap().replace("skills/a", "skills/b");
    fs::write(&path, lock).unwrap();
    fs::remove_dir_all(world.project().join(".agents/skills/a")).unwrap();
    let run = world.scil(&["install"]);
    assert!(run.code == 1 && run.stderr.contains("does not match the lock file"), "{run:?}");
    assert!(!world.project().join(".agents/skills/a").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn agents_get_links_that_are_removed_with_the_skill() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    let claude = world.project().join(".claude/skills");
    world.scil(&["add", "o/r#a"]);
    assert!(!claude.exists(), "links are only made when asked for");

    let run = world.scil(&["add", "o/r#a", "-a", "claude-code", "-a", "codex"]);
    assert!(run.code == 0 && run.stdout.contains("linked 1 skill into"), "{run:?}");
    assert_eq!(fs::read_link(claude.join("a")).unwrap(), Path::new("../../.agents/skills/a"));
    let targets = &world.lock(&world.project())["entries"][0]["targets"];
    assert_eq!(*targets, json!(["claude-code", "codex", "opencode"]));

    // Something else has the name.
    fs::create_dir(claude.join("b")).unwrap();
    let run = world.scil(&["add", "o/r#b", "-a", "claude-code"]);
    assert!(run.code == 1 && run.stderr.contains("not created by scil"), "{run:?}");
    assert!(!world.project().join(".agents/skills/b").exists());

    assert_eq!(world.scil(&["remove", "a"]).code, 0);
    assert!(claude.join("a").symlink_metadata().is_err() && claude.join("b").exists());

    // The user linked the whole directory themselves.
    fs::remove_dir_all(&claude).unwrap();
    std::os::unix::fs::symlink("../.agents/skills", &claude).unwrap();
    let run = world.scil(&["add", "o/r#a", "-a", "claude-code"]);
    assert!(run.code == 0 && !run.stdout.contains("linked"), "{run:?}");
    assert_eq!(world.scil(&["remove", "a"]).code, 0);

    let run = world.scil(&["add", "o/r#a", "--global", "-a", "replit"]);
    assert!(run.code == 1 && run.stderr.contains("only supports project skills"), "{run:?}");
    let config = world.home().join("elsewhere");
    let env = [("CLAUDE_CONFIG_DIR", config.to_str().unwrap())];
    let run = world.scil_with(&["add", "o/r#a", "--global", "-a", "claude-code"], &env);
    assert_eq!(fs::read_to_string(config.join("skills/a/SKILL.md")).unwrap(), A, "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn list_shows_both_scopes_and_what_changed() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    let run = world.scil(&["list"]);
    assert!(run.code == 0 && run.stderr.contains("no skills are installed"), "{run:?}");
    world.scil(&["add", "o/r@main#a", "--skill", "b"]);
    world.scil(&["add", "o/r#b", "--global"]);
    let skills = world.project().join(".agents/skills");
    fs::write(skills.join("a/SKILL.md"), "mine").unwrap();
    fs::remove_dir_all(skills.join("b")).unwrap();
    fs::create_dir(skills.join("own")).unwrap();
    fs::write(skills.join("own/SKILL.md"), "").unwrap();

    let run = world.scil(&["ls"]);
    let expected = "  o/r, main (1111111), pinned\n    a  changed\n    b  files missing\n  not installed by scil\n    own\n\nGlobal";
    assert!(run.stdout.contains(expected), "{run:?}");
    assert!(run.stdout.ends_with("  o/r, default branch (1111111)\n    b\n"), "{run:?}");
    let report = world.scil(&["ls", "--global", "--json"]).json();
    assert_eq!((report.as_array().unwrap().len(), &report[0]["skills"][0]["state"]), (1, &json!("installed")));
}

/// Serves a GitLab project, with a full first page, and only to those with the token.
async fn publish_gitlab(world: &World, project: &str, token: &str, commit: &str, files: &[File]) {
    let auth = |mock: wiremock::MockBuilder| mock.and(header("authorization", format!("Bearer {token}").as_str()));
    let line = |name: &str| format!("{:04x}{commit} {name}\n", name.len() + 46);
    let refs = ResponseTemplate::new(200).set_body_string(line("HEAD") + &line("refs/heads/main") + "0000");
    let git = Mock::given(method("POST")).and(path(format!("/{project}.git/git-upload-pack")));
    git.and(basic_auth("oauth2", token)).respond_with(refs).mount(&world.server).await;

    let api = format!("/api/v4/projects/{}/repository", project.replace('/', "%2F"));
    // The real page size is 100, so fill up the first page.
    let mut entries: Vec<_> =
        (0..100).map(|i| json!({"id": sha(""), "path": format!("filler/{i}"), "mode": "100644"})).collect();
    entries.push(json!({"id": C1, "path": "docs", "mode": "040000"}));
    entries.extend(files.iter().map(|File(path, mode, text)| json!({"id": sha(text), "path": path, "mode": mode})));
    for (i, page) in entries.chunks(100).enumerate() {
        let mock = Mock::given(method("GET")).and(path(format!("{api}/tree")));
        let mock = auth(mock).and(query_param("page", (i + 1).to_string())).and(query_param("ref", commit));
        mock.respond_with(ResponseTemplate::new(200).set_body_json(page)).mount(&world.server).await;
    }
    // Pages past the end are empty.
    let past = auth(Mock::given(method("GET")).and(path(format!("{api}/tree"))));
    past.respond_with(ResponseTemplate::new(200).set_body_json(json!([]))).with_priority(9).mount(&world.server).await;
    for File(_, _, text) in files {
        let mock = auth(Mock::given(method("GET")).and(path(format!("{api}/blobs/{}/raw", sha(text)))));
        mock.respond_with(ResponseTemplate::new(200).set_body_string(*text)).mount(&world.server).await;
    }
}

fn configure(world: &World, text: &str) {
    let dir = world.home().join(".config/scil");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("config.toml"), text).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn gitlab_servers_work_like_github() {
    let world = World::new().await;
    let server = format!("[[gitlab]]\nhost = \"git.example.com\"\nurl = \"{}\"\n", world.server.uri());
    configure(&world, &format!("{server}token_env = \"WORK\""));
    let env = [("WORK", "secret"), ("GITLAB_TOKEN", "other"), ("GITHUB_TOKEN", "third")];
    publish_gitlab(&world, "group/sub/r", "secret", C1, &repo()).await;

    let source = "git.example.com/group/sub/r";
    let run = world.scil_with(&["add", &format!("{source}#a"), "--skill", "b"], &env);
    assert_eq!(run.code, 0, "{run:?}");
    let skill = world.project().join(".agents/skills/a");
    assert_eq!(fs::read_to_string(skill.join("more/shared.md")).unwrap(), "shared");
    let lock = world.lock(&world.project());
    assert_eq!(lock["entries"][0]["source"], json!({"kind": "gitlab", "id": source, "path": "skills/a"}));
    assert_eq!(lock["entries"][0]["commit"], C1);

    world.server.reset().await;
    publish_gitlab(
        &world,
        "group/sub/r",
        "secret",
        C2,
        &[File("skills/a/SKILL.md", "100644", A2), File("skills/b/SKILL.md", "100644", B)],
    )
    .await;
    let run = world.scil_with(&["update"], &env);
    assert!(run.code == 0 && run.stdout.contains("updated a"), "{run:?}");
    let run = world.scil(&["remove", &format!("https://{source}.git")]);
    assert!(run.stdout.contains("removed 2 skills"), "{run:?}");

    // Without a variable of its own, a server gets no token at all.
    configure(&world, &server);
    world.server.reset().await;
    Mock::given(method("POST")).respond_with(ResponseTemplate::new(401)).mount(&world.server).await;
    let run = world.scil_with(&["browse", source], &env);
    assert!(run.code == 1 && run.stderr.contains("was not found"), "{run:?}");
    let requests = world.server.received_requests().await.unwrap();
    assert!(!requests.is_empty() && requests.iter().all(|r| !r.headers.contains_key("authorization")));

    // A cloned project cannot make scil talk to a server nobody named.
    let run = world.scil_with(&["browse", "https://evil.example.com/a/b"], &env);
    assert!(run.code == 64 && run.stderr.contains("config.toml"), "{run:?}");
    configure(&world, "nope = 1");
    let run = world.scil(&["list"]);
    assert!(run.code == 1 && run.stderr.contains("config.toml is not valid"), "{run:?}");
}

fn write_skill(dir: &Path, text: &str) {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("SKILL.md"), text).unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn folders_are_linked_so_edits_show_at_once() {
    let world = World::new().await;
    let mine = world.project().join("skills/a");
    write_skill(&mine, A);
    write_skill(&world.project().join("skills/b"), B);
    let run = world.scil(&["add", "./skills#a", "-a", "claude-code"]);
    assert!(run.code == 0 && run.stdout.contains("installed a"), "{run:?}");
    let link = world.project().join(".agents/skills/a");
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("../../skills/a"));
    let entry = &world.lock(&world.project())["entries"][0];
    assert_eq!(entry["source"], json!({"kind": "local", "id": "./skills", "path": "a"}));
    assert_eq!(entry["linked"], true);

    fs::write(mine.join("SKILL.md"), A2).unwrap();
    assert_eq!(fs::read_to_string(world.project().join(".claude/skills/a/SKILL.md")).unwrap(), A2);
    assert!(world.scil(&["list"]).stdout.contains("./skills, local folder\n    a  linked"));
    let run = world.scil(&["update"]);
    assert!(run.code == 0 && run.stdout.contains("already up to date"), "{run:?}");
    assert!(world.scil(&["add", "./skills#a"]).stdout.contains("already up to date"));

    // As after a fresh clone, where links may not have been committed.
    fs::remove_file(&link).unwrap();
    let run = world.scil(&["install"]);
    assert!(run.code == 0 && link.is_symlink(), "{run:?}");

    fs::rename(&mine, world.project().join("skills/moved")).unwrap();
    assert!(world.scil(&["list"]).stdout.contains("linked to a folder that is gone"));
    let run = world.scil(&["update"]);
    assert!(run.code == 1 && run.stderr.contains("has no SKILL.md any more"), "{run:?}");
    fs::rename(world.project().join("skills/moved"), &mine).unwrap();

    let run = world.scil(&["remove", "./skills"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!link.is_symlink() && !world.project().join(".claude/skills/a").is_symlink());
    assert_eq!(fs::read_to_string(mine.join("SKILL.md")).unwrap(), A2, "the folder is never touched");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn folders_can_be_copied_instead() {
    let world = World::new().await;
    let mine = world.home().join("elsewhere/a");
    write_skill(&mine, A);
    let source = "~/elsewhere#a";
    let run = world.scil(&["add", source, "--copy"]);
    assert!(run.code == 0 && run.stderr.contains("outside this project"), "{run:?}");
    let skill = world.project().join(".agents/skills/a");
    assert!(!skill.is_symlink());
    assert_eq!(world.lock(&world.project())["entries"][0]["source"]["id"], "~/elsewhere");

    fs::write(mine.join("SKILL.md"), A2).unwrap();
    assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), A);
    let run = world.scil(&["update"]);
    assert!(run.stdout.contains("updated a"), "{run:?}");
    assert_eq!(fs::read_to_string(skill.join("SKILL.md")).unwrap(), A2);

    // An edited copy is not traded for a link, but an untouched one is.
    fs::write(skill.join("SKILL.md"), "mine").unwrap();
    let run = world.scil(&["add", source]);
    assert!(run.code == 1 && run.stderr.contains("local changes"), "{run:?}");
    fs::write(skill.join("SKILL.md"), A2).unwrap();
    assert_eq!(world.scil(&["add", source]).code, 0);
    assert_eq!(fs::read_link(&skill).unwrap(), mine);

    let run = world.scil(&["browse", "../elsewhere/a", "--json"]);
    assert_eq!(run.json()["groups"][0]["skills"][0]["name"], "a", "{run:?}");
    let run = world.scil(&["browse", "./nothing"]);
    assert!(run.code == 1 && run.stderr.contains("is not a folder"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_can_be_compared_rolled_back_and_pinned() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a", "--skill", "b"]);
    let run = world.scil(&["outdated"]);
    assert!(run.code == 0 && run.stdout.contains("everything is up to date"), "{run:?}");
    let run = world.scil(&["rollback", "a"]);
    assert!(run.code == 1 && run.stderr.contains("no earlier version"), "{run:?}");

    let next = [File("skills/a/SKILL.md", "100644", A2), File("skills/b/SKILL.md", "100644", B)];
    world.publish(C2, &next).await;
    world.contents(C1, &repo()).await;
    let before = world.lock(&world.project());
    let run = world.scil(&["outdated"]);
    assert!(run.code == 3 && run.stdout.contains("a  default branch (1111111) → default branch (2222222)"), "{run:?}");
    let run = world.scil(&["diff", "a"]);
    assert!(run.stdout.contains("-description: Does a\n+description: Does more\n"), "{run:?}");
    assert!(run.stdout.contains("--- a/run.sh\n+++ /dev/null"), "{run:?}");
    assert_eq!(world.lock(&world.project()), before, "looking changes nothing");

    let run = world.scil(&["pin", "a"]);
    assert!(run.code == 0 && run.stdout.contains("a: pinned to 1111111"), "{run:?}");
    assert_eq!(world.scil(&["outdated"]).code, 0);
    let run = world.scil(&["unpin", "a", "--ref", "main"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(world.lock(&world.project())["entries"][0]["ref"], "main");
    world.get("/repos/o/r/commits/nope", ResponseTemplate::new(422)).await;
    assert_eq!(world.scil(&["unpin", "a", "--ref", "nope"]).code, 1);
    assert_eq!(world.scil(&["unpin", "a"]).code, 0);

    world.scil(&["update"]);
    let file = world.project().join(".agents/skills/a/SKILL.md");
    assert_eq!(fs::read_to_string(&file).unwrap(), A2);
    assert!(world.scil(&["diff", "a", "--previous"]).stdout.contains("+description: Does a\n"));
    fs::write(&file, "mine").unwrap();
    let run = world.scil(&["rollback", "a"]);
    assert!(run.code == 1 && run.stderr.contains("local changes"), "{run:?}");
    let run = world.scil(&["rollback", "a", "--force"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), A);
    assert_eq!(world.lock(&world.project())["entries"][0]["commit"], C1);
    assert_eq!(world.scil(&["rollback", "a"]).code, 0);
    assert_eq!(fs::read_to_string(&file).unwrap(), A2, "twice is back to the start");

    fs::write(&file, "mine").unwrap();
    let run = world.scil(&["update", "a"]);
    assert!(run.code == 1 && run.stderr.contains("scil diff"), "{run:?}");
    let run = world.scil(&["update", "a", "--force"]);
    assert!(run.code == 0 && fs::read_to_string(&file).unwrap() == A2, "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn outdated_mentions_versions_newer_than_a_pin() {
    let world = World::new().await;
    world.refs(&[("HEAD", C2), ("refs/tags/v1.0.0", C1), ("refs/tags/v1.1.0", C2)]).await;
    world.contents(C1, &repo()).await;
    world.contents(C2, &repo()).await;
    world.scil(&["add", "o/r@v1.0.0#a"]);
    let run = world.scil(&["outdated"]);
    assert!(run.code == 0 && run.stdout.contains("a  v1.0.0, pinned; v1.1.0 is available"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn skills_can_be_renamed_tagged_and_added_all_at_once() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    let run = world.scil(&["add", "o/r", "--all", "--tag", "team"]);
    assert!(run.code == 0 && run.stdout.contains("installed 2 skills"), "{run:?}");
    let run = world.scil(&["add", "o/r#a", "--as", "mine"]);
    assert!(run.code == 0 && run.stdout.contains("installed mine"), "{run:?}");
    assert_eq!(names(&world.lock(&world.project())), ["a", "b", "mine"]);
    assert_eq!(world.scil(&["add", "o/r#a", "--as", "../x"]).code, 1);

    world.publish(C2, &[File("skills/a/SKILL.md", "100644", A2), File("skills/b/SKILL.md", "100644", B)]).await;
    let run = world.scil(&["update", "mine"]);
    assert!(run.stdout.contains("updated mine"), "{run:?}");
    assert_eq!(fs::read_to_string(world.project().join(".agents/skills/mine/SKILL.md")).unwrap(), A2);

    let run = world.scil(&["tag", "mine", "--add", "x,team", "--remove", "x"]);
    assert!(run.stdout.contains("mine: team"), "{run:?}");
    let listed = world.scil(&["list", "--tag", "team"]).stdout;
    assert!(listed.contains("mine  tag:team") && listed.contains("    b  tag:team"), "{listed}");
    let run = world.scil(&["info", "mine"]);
    assert!(
        run.stdout.contains("name there a\n") && run.stdout.contains("before     default branch (1111111)"),
        "{run:?}"
    );
    assert_eq!(world.scil(&["info", "mine", "--json"]).json()["state"], "installed");
    assert!(world.scil(&["info", "min"]).stderr.contains("did you mean mine?"));
    assert_eq!(world.scil(&["remove", "tag:team"]).code, 0);
    assert!(names(&world.lock(&world.project())).is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn agents_can_be_added_and_taken_away_later() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r", "--all"]);
    let link = world.project().join(".claude/skills/a");
    let run = world.scil(&["link", "-a", "claude-code"]);
    assert!(run.code == 0 && link.is_symlink(), "{run:?}");
    assert_eq!(world.scil(&["doctor"]).code, 0);

    fs::remove_file(&link).unwrap();
    let run = world.scil(&["doctor"]);
    assert!(run.code == 3 && run.stdout.contains("the link for claude-code is missing"), "{run:?}");
    assert!(run.stdout.contains("fix: scil install a\n"), "{run:?}");
    assert_eq!(world.scil(&["install", "a"]).code, 0);
    assert!(link.is_symlink());

    let run = world.scil(&["unlink", "a", "-a", "claude-code"]);
    assert!(run.code == 0 && !link.is_symlink(), "{run:?}");
    assert!(world.project().join(".claude/skills/b").is_symlink());
    assert_eq!(world.lock(&world.project())["entries"][0]["targets"], json!(["opencode"]));
    let run = world.scil(&["unlink", "a", "-a", "codex"]);
    assert!(run.code == 1 && run.stderr.contains("reads .agents/skills itself"), "{run:?}");

    std::os::unix::fs::symlink("nowhere", &link).unwrap();
    fs::write(world.project().join(".agents/skills/b/SKILL.md"), "mine").unwrap();
    let run = world.scil(&["doctor", "--json"]);
    assert_eq!((run.code, run.json()[0]["problems"].as_array().unwrap().len()), (3, 2), "{run:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn skills_from_elsewhere_can_be_adopted() {
    let world = World::new().await;
    world.publish(C2, &[File("skills/a/SKILL.md", "100644", A2), File("skills/b/SKILL.md", "100644", B)]).await;
    world.contents(C1, &[File("skills/a/SKILL.md", "100644", A)]).await;
    let skills = world.project().join(".agents/skills");
    write_skill(&skills.join("a"), A);
    write_skill(&skills.join("b"), "mine");
    write_skill(&skills.join("c"), "?");
    write_skill(&world.home().join("dev/own"), A);
    std::os::unix::fs::symlink(world.home().join("dev/own"), skills.join("own")).unwrap();
    fs::create_dir_all(world.project().join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink("../../.agents/skills/a", world.project().join(".claude/skills/a")).unwrap();
    let foreign = json!({"version": 2, "skills": {
        "a": {"source": "o/r", "sourceType": "github", "commit": C1, "skillPath": "skills/a/SKILL.md", "computedHash": ""},
        "b": {"source": "o/r", "sourceType": "github", "computedHash": ""},
    }});
    fs::write(world.project().join("skills-lock.json"), foreign.to_string()).unwrap();

    let run = world.scil(&["adopt", "--dry-run"]);
    assert!(run.code == 2 && !world.project().join(".agents/skills.lock.json").exists(), "{run:?}");
    let run = world.scil(&["adopt"]);
    assert_eq!(run.code, 2, "{run:?}");
    assert!(
        run.stderr.contains("not the same as in o/r") && run.stderr.contains("c: its source is unknown"),
        "{run:?}"
    );
    let lock = world.lock(&world.project());
    assert_eq!(names(&lock), ["a", "own"]);
    let a = &lock["entries"][0];
    assert_eq!((&a["commit"], &a["ref"], &a["policy"]), (&json!(C1), &json!("HEAD"), &json!("auto")));
    assert_eq!(a["targets"], json!(["claude-code", "opencode"]));
    assert_eq!(
        (&lock["entries"][1]["linked"], &lock["entries"][1]["source"]["id"]),
        (&json!(true), &json!("~/dev/own"))
    );
    assert!(world.scil(&["update", "a"]).stdout.contains("updated a"));

    let run = world.scil(&["adopt", "b", "--force"]);
    assert!(run.code == 0 && run.stdout.contains("replacing its files"), "{run:?}");
    assert_eq!(fs::read_to_string(skills.join("b/SKILL.md")).unwrap(), B);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cache_can_be_emptied() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r#a"]);
    assert!(world.scil(&["cache", "--json"]).json()["files"].as_u64().unwrap() > 0);
    fs::write(world.home().join(".cache/scil/other"), "").unwrap();
    assert_eq!(world.scil(&["cache", "clean"]).code, 0);
    assert_eq!(world.scil(&["cache", "--json"]).json()["files"], 0);
    assert!(world.home().join(".cache/scil/other").exists());
    assert!(world.scil(&["completions", "zsh"]).stdout.contains("#compdef scil"));
}

#[tokio::test(flavor = "multi_thread")]
async fn search_works_on_this_machine_and_from_the_cache() {
    let world = World::new().await;
    let skills = json!([
        {"name": "pdf", "source": "o/r/skills/pdf", "description": "Fill\nforms", "stars": 1200},
        {"name": "word", "source": "o/r/skills/word", "description": "Not a pdf", "tags": ["office"], "curated": true},
    ]);
    let answer = ResponseTemplate::new(200).set_body_json(json!({"schema_version": 1, "skills": skills}));
    world.get("/index.json", answer.insert_header("etag", "x")).await;
    configure(&world, &format!("[catalogue]\nurl = \"{}/index.json\"", world.server.uri()));
    let run = world.scil(&["search", "PDF"]);
    assert!(run.stdout.starts_with("pdf  ★ 1.2k\n  o/r#skills/pdf\n  Fill forms\nword\n"), "{run:?}");
    let requests = world.server.received_requests().await.unwrap();
    assert!(requests.iter().all(|r| !r.url.as_str().to_lowercase().contains("pdf")), "the query stays here");

    world.server.reset().await;
    let report = world.scil(&["search", "--tag", "office", "--json"]).json();
    assert_eq!((&report["total"], &report["skills"][0]["source"]), (&json!(1), &json!("o/r#skills/word")));
    assert!(world.scil(&["search", "nothing"]).stderr.contains("no skills found"));
    let run = world.scil(&["search", "pdf", "--install"]);
    assert!(run.code == 1 && run.stderr.contains("needs a terminal"), "{run:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn new_skills_are_linked_and_pass_the_checks() {
    let world = World::new().await;
    configure(&world, "[[agent]]\nid = \"mine\"\nname = \"Mine\"\nproject = \".mine/prompts\"");
    let run = world.scil(&["new", "my-skill", "--in", "skills", "-d", "Uses \"quotes\": often", "-a", "mine"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(world.project().join(".mine/prompts/my-skill/SKILL.md").exists(), "custom agents get links");
    let entry = &world.lock(&world.project())["entries"][0];
    assert_eq!((&entry["linked"], &entry["source"]["id"]), (&json!(true), &json!("./skills/my-skill")));
    let run = world.scil(&["lint", "skills"]);
    assert!(run.code == 0 && run.stdout.contains("checked 1 skill: no problems"), "{run:?}");
    assert_eq!(world.scil(&["new", "my-skill", "--in", "skills"]).code, 1, "never overwrites");
    assert_eq!(world.scil(&["new", "../x"]).code, 1);

    write_skill(&world.project().join("skills/bad"), "---\nname: Bad\n---\n");
    let run = world.scil(&["lint", "./skills"]);
    assert!(run.code == 1 && run.stdout.contains("bad/SKILL.md: error: there is no description"), "{run:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_team_can_share_a_list_of_skills() {
    let world = World::new().await;
    world.publish(C1, &repo()).await;
    world.scil(&["add", "o/r@main#a", "--as", "mine", "-a", "claude-code", "--tag", "team"]);
    world.scil(&["add", "o/r#b"]);
    let run = world.scil(&["bundle"]);
    let list: &'static str = run.stdout.clone().leak();
    assert!(list.contains("source = \"o/r@main#skills/a\"\nas = \"mine\"\nagents = [\"claude-code\"]"), "{run:?}");

    let files = [
        File("skills.toml", "100644", list),
        File("skills/a/SKILL.md", "100644", A),
        File("skills/b/SKILL.md", "100644", B),
    ];
    world.publish(C2, &files).await;
    let dry = world.scil(&["sync", "o/r", "--global", "--dry-run"]);
    assert!(dry.code == 0 && !world.home().join(".agents/skills").exists(), "{dry:?}");
    let run = world.scil(&["sync", "o/r", "--global"]);
    assert_eq!(run.code, 0, "{run:?}");
    let lock = world.lock(&world.home());
    assert_eq!(names(&lock), ["b", "mine"]);
    assert_eq!((&lock["entries"][1]["ref"], &lock["entries"][1]["tags"]), (&json!("main"), &json!(["team"])));
    let run = world.scil(&["sync", "o/r", "--global"]);
    assert!(run.code == 0 && run.stdout.contains("mine: already installed"), "{run:?}");
    assert_eq!(world.lock(&world.home()), lock);

    let file = world.project().join("list.toml");
    fs::write(&file, "version = 1\n[[skill]]\nsource = \"o/r@v1#b\"\n").unwrap();
    let run = world.scil(&["sync", "list.toml", "--global"]);
    assert!(run.code == 1 && run.stderr.contains("but the list says v1") && run.stderr.contains("mine"), "{run:?}");
    fs::write(&file, "version = 1\n[[skill]]\nsource = \"~/secret#b\"\n").unwrap();
    assert_eq!(world.scil(&["sync", "list.toml"]).code, 1, "lists cannot name folders");
}
