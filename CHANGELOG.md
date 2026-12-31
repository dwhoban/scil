# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - 2026-12-31

### Added

- GitLab: `gitlab.com/group/subgroup/repo@ref#skill`, or the URL of a project, folder or file.
- Self-hosted GitLab servers, named in `~/.config/scil/config.toml`. Each server only ever receives
  the token from its own `token_env` variable.
- Local folders: `scil add ./skills#name` links to a skill, so edits show at once. `--copy` copies it
  instead, and `update` then follows the folder.
- `remove`, `update` and `install` accept any form of a source, such as its URL.

### Changed

- scil 0.1.0 can read lock files with the new sources, but not install or update them.

## [0.1.0] - 2026-12-31

First release.

### Added

- `browse` lists a GitHub repository's skills, grouped by plugin, without cloning it.
- `add` installs skills for a project or globally, from the newest version tag, or from a branch,
  tag or commit you name.
- `install` restores exactly what `.agents/skills.lock.json` records.
- `list`, `update` and `remove` manage installed skills. Skills you have edited are left alone.
- A full-screen app, opened by running `scil` on its own.
- Links for Claude Code and other agents that do not read `.agents/skills`.
- `--json` output, `--dry-run` on commands that change skills, an offline mode, and private
  repositories through `GITHUB_TOKEN`.
