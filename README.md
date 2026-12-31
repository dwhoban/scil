# scil

Find and install agent skills from GitHub, GitLab, any other git repository, a container registry, a
Claude Code plugin or a folder, for one project or for all of them.
Say it like "skill".

## Install

On macOS or Linux (ARM64 or x86-64), install the prebuilt binary and shell completions:

```sh
brew install dwhoban/tap/scil
scil --version
```

If Homebrew asks for approval, review [the tap](https://github.com/dwhoban/homebrew-tap)
and run `brew trust --formula dwhoban/tap/scil`. You can also download an archive
and `SHA256SUMS` from [GitHub Releases](https://github.com/dwhoban/scil/releases).

To build from crates.io with Rust installed:

```sh
cargo install scil --locked
```

## Usage

```bash
scil                                            # open the full-screen app
scil browse cloudposse/atmos                    # list skills, grouped by plugin
scil add cloudposse/atmos                       # pick from a list
scil add cloudposse/atmos#atmos-terraform       # install one
scil add owner/repo@v1.2.0#skills/name --global # a tag, an exact path, for all projects
scil add gitlab.com/group/sub/repo#name         # from GitLab
scil add git@host:team/repo.git#name            # from any other git repository
scil add oci://ghcr.io/owner/skills:v1.0.0#name # from a container registry
scil add plugin@marketplace#name                # from a Claude Code plugin
scil add ./skills#name                          # link to a folder; edits show at once
scil search terraform                           # find skills in a catalogue
scil list                                       # what is installed, here and globally
scil install                                    # restore everything in the lock file
scil update                                     # bring installed skills up to date
scil outdated                                   # what has a newer version
scil diff atmos-terraform                       # what an update would change
scil rollback atmos-terraform                   # undo the last update
scil remove                                     # pick skills to remove
scil remove cloudposse/atmos                    # remove everything from one repository
```

## How it works

- scil uses the newest version tag, or the default branch if there is no such tag or it has no
  skills. `owner/repo@HEAD` always means the default branch.
- Skills go in `.agents/skills/`, in the project or your home directory.
- `.agents/skills.lock.json` records each skill's source, commit and content hash. Commit it.
- GitHub and GitLab repositories are never cloned. scil lists files with a few API requests, then
  downloads only the files it needs and checks each against its git hash.
- When two skills share a name, scil shows both and asks.
- scil never overwrites skills it did not install, or ones you have edited.
- `install` puts back exactly what the lock file records, and checks every file against it.
- `update` follows new versions. Skills added with `@ref` stay on that tag, branch or commit.
- Most agents read `.agents/skills`. For Claude Code and others that do not, scil adds links:
  pass `--agent claude-code`, or answer the question `add` asks. The full list of agents is in
  [`agents.toml`](crates/core/src/install/agents.toml).
- Skills from a folder are links to it, so edits show at once; `--copy` copies them instead. Folders
  inside the project are recorded relative to it, so they work for everyone.
- Symlinks inside a skill become copies. Links that leave the repository are skipped.

## More commands

| Command | Does |
|---|---|
| `add --all`, `--as NAME`, `--tag NAME` | Install every skill, rename one, or label them |
| `add --per-agent` | Give each agent the [copy written for it](docs/copies-per-agent.md), if the repository has several |
| `pin`, `unpin [--ref BRANCH]` | Keep a version, or follow new ones (or a branch) again |
| `link -a AGENT`, `unlink -a AGENT` | Add or remove one agent for installed skills |
| `tag SKILL --add NAME` | Label skills. `tag:NAME` then works wherever a skill does, as in `scil update tag:team` |
| `info SKILL` | Everything about one installed skill |
| `new NAME`, `lint [FOLDER]` | Start writing a skill, linked at once; check it before you publish it |
| `bundle`, `sync SOURCE` | Write a `skills.toml`; install what one lists, from a file or `owner/repo` |
| `package FOLDER oci://...:TAG` | Publish skills to a container registry |
| `doctor` | Find missing files, broken links and other trouble, and how to fix it |
| `adopt [--from SOURCE]` | Take charge of skills installed by hand or by `npx skills`, if their files match the source |
| `cache [clean]` | Show or delete downloads |
| `completions SHELL` | Print completions, as in `scil completions zsh > ~/.zfunc/_scil` |

`scil COMMAND --help` lists every option.

## Full-screen app

`scil` on its own shows your project and global skills beside a preview of each one. Press `o` to
open a repository, `space` to select skills or whole groups, `i` to install, `u` to check for
updates, `d` to see what changed, `b` to roll back, `p` to pin, `x` to remove, `/` to filter and `?` for every key. It asks before changing anything.

## Searching

`scil search` downloads a catalogue once a day and searches it on your machine. By default that is the
[satchel registry](https://github.com/richardcase/satchel-registry), a separate project; nobody has
checked the skills in it for you. Use your own by serving a file in
[the same format](https://github.com/richardcase/satchel/blob/main/docs/registry-api.md):

```toml
[catalogue]
url = "https://skills.example.com/index.json"
```

## Sharing with a team

Commit `.agents/skills.lock.json` and everyone can `scil install` the same files. To share a list
across projects, put `scil bundle > skills.toml` in a repository and run `scil sync owner/repo`. It adds
what is missing and reports what differs, but never removes or changes skills.

```toml
version = 1

[[skill]]
source = "owner/repo@v1.2.0#skills/name"   # leave out @v1.2.0 to follow new versions
as = "other-name"                          # these three are optional
agents = ["claude-code"]
tags = ["team"]
```

## Other agents

scil knows over 70 agents. Add another, or correct one, in `~/.config/scil/config.toml`:

```toml
[[agent]]
id = "my-agent"
name = "My Agent"
project = ".my-agent/skills"          # relative to the project
global = ".config/my-agent/skills"    # relative to your home directory; optional
```

## GitLab

gitlab.com works without setup. For private projects, set `GITLAB_TOKEN` to a token with the
`read_api` and `read_repository` scopes. Name other servers in `~/.config/scil/config.toml`:

```toml
[[gitlab]]
host = "gitlab.example.com"
token_env = "WORK_GITLAB_TOKEN"     # the variable that holds the token, never the token itself
# url = "https://example.com/gitlab" # only if it is not at https://<host>
```

scil sends each token only to its own server. Without an entry, the `https://` address of a project
still works, but through `git`, as below.

## Other git repositories

`https://host/team/repo.git@ref#skill`, `ssh://git@host/team/repo.git` and `git@host:team/repo.git` work
if you have the `git` command. It uses your own SSH keys and credential helpers, but cannot ask for a
password, so load your key into `ssh-agent` first. scil fetches one commit, and only the files it needs.

## Container registries

```bash
scil package ./skills oci://ghcr.io/owner/skills:v1.0.0   # publish a folder of skills
scil add oci://ghcr.io/owner/skills#name                  # the newest version, or `latest`
```

For private registries, run `docker login` first; scil reads the login it stored. With
[cosign](https://docs.sigstore.dev/cosign/system_config/installation/) you can sign what you publish,
and refuse what the right person did not sign:

```bash
scil package ./skills oci://ghcr.io/owner/skills:v1.0.0 --sign-key cosign.key
scil add oci://ghcr.io/owner/skills#name --verify-key cosign.pub

# In GitHub Actions, without a key
scil package ./skills oci://ghcr.io/owner/skills:v1.0.0 --sign-keyless
scil add oci://ghcr.io/owner/skills#name \
  --verify-identity https://github.com/owner/repo/.github/workflows/release.yml@refs/tags/v1.0.0 \
  --verify-issuer https://token.actions.githubusercontent.com
```

The lock file records the signer, and `update` holds new versions to it. As a workflow's identity can
include the tag, as above, sign from a branch if you want updates to pass.

## Claude Code plugins

`scil add plugin@marketplace#skill` has the `claude` command install the plugin, then links the skill
for your other agents. Claude Code needs no link, as it already sees the plugin. `scil update` updates
the plugin, and `scil remove` removes only the links. Add the marketplace first, with
`claude plugin marketplace add owner/repo`.

## Settings

| Variable | Purpose |
|---|---|
| `GITHUB_TOKEN`, `GH_TOKEN` | Private repositories, and more than 60 API requests an hour |
| `GITLAB_TOKEN` | Private projects on gitlab.com, and a higher rate limit |
| `SCIL_CONFIG` | Default: `$XDG_CONFIG_HOME/scil/config.toml`, or `~/.config/scil/config.toml` |
| `SCIL_CATALOGUE_URL` | The catalogue to search |
| `SCIL_SCOPE` | `project` or `global` |
| `SCIL_AGENT` | Agents to install for, separated by commas |
| `SCIL_OFFLINE` | Use only the cache |
| `SCIL_CACHE_DIR` | Default: `$XDG_CACHE_HOME/scil`, or `~/.cache/scil` |

Exit codes: `0` success, `1` failure, `2` only some skills were changed or checked,
`3` `outdated` or `doctor` found something, `64` wrong usage.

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
