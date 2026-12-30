# scil

Find and install agent skills from any GitHub repository, for one project or for all of them.
Say it like "skill".

```bash
scil                                            # open the full-screen app
scil browse cloudposse/atmos                    # list skills, grouped by plugin
scil add cloudposse/atmos                       # pick from a list
scil add cloudposse/atmos#atmos-terraform       # install one
scil add owner/repo@v1.2.0#skills/name --global # a tag, an exact path, for all projects
scil list                                       # what is installed, here and globally
scil install                                    # restore everything in the lock file
scil update                                     # bring installed skills up to date
scil remove                                     # pick skills to remove
scil remove cloudposse/atmos                    # remove everything from one repository
```

This is an early version: it installs from GitHub only.

## How it works

- scil uses the newest version tag, or the default branch if there is no such tag or it has no
  skills. `owner/repo@HEAD` always means the default branch.
- Skills go in `.agents/skills/`, in the project or your home directory.
- `.agents/skills.lock.json` records each skill's source, commit and content hash. Commit it.
- Repositories are never cloned. scil lists files with one GitHub API request, then downloads
  only the files it needs and checks each against its git hash.
- When two skills share a name, scil shows both and asks.
- scil never overwrites skills it did not install, or ones you have edited.
- `install` puts back exactly what the lock file records, and checks every file against it.
- `update` follows new versions. Skills added with `@ref` stay on that tag, branch or commit.
- Most agents read `.agents/skills`. For Claude Code and others that do not, scil adds links:
  pass `--agent claude-code`, or answer the question `add` asks. The full list of agents is in
  [`agents.toml`](crates/core/src/install/agents.toml).
- Symlinks inside a skill become copies. Links that leave the repository are skipped.

## Full-screen app

`scil` on its own shows your project and global skills beside a preview of each one. Press `o` to
open a repository, `space` to select skills or whole groups, `i` to install, `u` to check for
updates, `x` to remove, `/` to filter and `?` for every key. It asks before changing anything.

## Settings

| Variable | Purpose |
|---|---|
| `GITHUB_TOKEN`, `GH_TOKEN` | Private repositories, and more than 60 API requests an hour |
| `SCIL_SCOPE` | `project` or `global` |
| `SCIL_AGENT` | Agents to install for, separated by commas |
| `SCIL_OFFLINE` | Use only the cache |
| `SCIL_CACHE_DIR` | Default: `$XDG_CACHE_HOME/scil`, or `~/.cache/scil` |

Exit codes: `0` success, `1` failure, `2` only some skills were changed, `64` wrong usage.

## Development

```bash
cargo test
cargo test --release -p scil-core -- --ignored  # speed limit for grouping
cargo bench -p scil-core
python3 -I scripts/bench.py --npx 3             # live timings against npx skills
```

`fixtures/` holds file lists and skill headers from four real repositories. Refresh one with
`scripts/record-fixture.py`.

## License

[Apache-2.0](LICENSE). The recorded files in `fixtures/` keep [their own licenses](fixtures/README.md).
