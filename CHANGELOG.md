# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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
