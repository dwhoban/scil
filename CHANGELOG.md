# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0] - 2026-12-31

### Added

- Any other git repository, by its `https://` or SSH address, with your own keys and credential
  helpers. This needs the `git` command, and fetches only the files that skills need.
- Container registries: `package` publishes a folder of skills to one, and `add oci://...` installs
  from it. Private ones use the login that `docker login` stored.
- Signatures, with the `cosign` command: `package --sign-key` or `--sign-keyless`, and
  `add --verify-key` or `--verify-identity`. Later updates have to be signed by the same signer.
- Claude Code plugins: `add plugin@marketplace#skill` has Claude Code install the plugin, and links
  its skills for your other agents.
- `add --per-agent` gives each agent the copy of a skill that was written for it. See
  [Copies per agent](docs/copies-per-agent.md).

### Changed

- An `https://` address on an unknown host is now read with `git` instead of refused. scil still sends
  no token there.
- Earlier versions of scil can read lock files with the new sources, but not install or update them.

## [0.4.0] - 2026-12-31

### Added

- `search` finds skills in a catalogue, and `search --install` installs them. The catalogue is
  downloaded once a day and searched on your machine. The default one belongs to the
  [satchel](https://github.com/richardcase/satchel) project; `[catalogue]` in `config.toml` or
  `--catalogue` names another. `s` searches in the full-screen app.
- `new` starts a skill and links it. `lint` checks skills against the Agent Skills specification.
- `bundle` writes a `skills.toml` that lists your skills. `sync` installs what one lists, from a file
  or a repository, and never removes or changes anything else.
- `[[agent]]` in `config.toml` adds agents that scil does not know, or corrects ones it does.

## [0.3.0] - 2026-12-31

### Added

- `outdated` lists skills with a newer version, and exits with 3 if there are any. It also mentions
  versions newer than a pinned one.
- `diff` shows what an update would change; `diff --previous` shows what the last one changed.
- `rollback` returns to the version before the last update. Updates made by earlier releases of scil
  cannot be rolled back, as they did not record it.
- `pin` and `unpin`, and `unpin --ref` to follow a branch.
- `link` and `unlink` add or remove agents for installed skills.
- `info` describes one skill, and `doctor` finds missing files, broken links and other trouble.
- `adopt` takes charge of skills that `npx skills` or you installed, if their files match the source.
- `tag`, `add --tag` and `list --tag`. Commands accept `tag:NAME` wherever they accept a skill.
- `add --all`, `add --as NAME` and `update --force`.
- `cache` and `cache clean`, and `completions` for your shell.
- In the full-screen app: `d` compares, `b` rolls back and `p` pins.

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
