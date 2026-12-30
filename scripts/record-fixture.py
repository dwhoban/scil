#!/usr/bin/env python3
"""Record a repository's file tree, skill frontmatter and plugin manifests as a test fixture.

Usage: python3 -I scripts/record-fixture.py <owner/repo> <commit> <output.json.gz>

Reads the tree with git, so it uses no GitHub API quota. SKILL.md files are cut
after their frontmatter: discovery needs nothing below it.
"""
import concurrent.futures, gzip, json, subprocess, sys, tempfile, urllib.parse, urllib.request

MANIFESTS = {"plugin.json", "marketplace.json", "skills.sh.json"}


def frontmatter(text):
    lines = text.splitlines(keepends=True)
    if lines and lines[0].strip() == "---":
        for i, line in enumerate(lines[1:], 1):
            if line.strip() == "---":
                return "".join(lines[: i + 1])
    return text


def main():
    repo, commit, output = sys.argv[1:]
    with tempfile.TemporaryDirectory() as tmp:
        def git(*args):
            return subprocess.run(["git", "-C", tmp, *args], check=True, capture_output=True).stdout
        git("init", "-q")
        git("fetch", "-q", "--depth=1", "--filter=blob:none", f"https://github.com/{repo}.git", commit)
        raw = git("ls-tree", "-r", "-t", "-z", "FETCH_HEAD")
    entries = []
    for record in raw.decode().split("\0"):
        if record:
            meta, path = record.split("\t", 1)
            mode, _, sha = meta.split(" ")
            name = path.rsplit("/", 1)[-1]
            # Hashes barely compress, so keep only the ones discovery uses.
            keep = name == "SKILL.md" or name in MANIFESTS
            entries.append({"path": path, "mode": mode, "sha": sha if keep else ""})

    def fetch(path):
        url = f"https://raw.githubusercontent.com/{repo}/{commit}/{urllib.parse.quote(path)}"
        text = urllib.request.urlopen(url, timeout=30).read().decode()
        return path, frontmatter(text) if path.endswith("SKILL.md") else text

    wanted = [e["path"] for e in entries if e["sha"] and e["mode"].startswith("100")]
    with concurrent.futures.ThreadPoolExecutor(16) as pool:
        files = dict(pool.map(fetch, wanted))
    fixture = {"repo": repo, "commit": commit, "entries": entries, "files": files}
    with open(output, "wb") as out, gzip.GzipFile(fileobj=out, mode="wb", mtime=0) as gz:
        gz.write(json.dumps(fixture, sort_keys=True).encode())
    print(f"{output}: {len(entries)} entries, {len(files)} files")


main()
