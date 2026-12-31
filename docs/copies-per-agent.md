# Copies per agent

Some repositories keep several versions of a skill, each written for one agent:

```
.agents/skills/review/SKILL.md     for everyone
.claude/skills/review/SKILL.md     for Claude Code
```

By default scil installs one of them and links every agent to it. With `scil add --per-agent`, an
agent that needs links gets the copy from its own directory of the repository, if there is one.

## Where they go

```
.agents/skills/review/                        the shared copy
.agents/skills-for/claude-code/review/        Claude Code's copy
.claude/skills/review -> ../../.agents/skills-for/claude-code/review
.bob/skills/review    -> ../../.agents/skills/review
```

The special copies are outside `.agents/skills`, because the agents that read that directory would
otherwise see the skill twice.

## Rules

- Only agents that need links can have their own copy. The others read `.agents/skills` themselves, so
  scil cannot show them different files.
- A copy counts only if it is directly in the agent's project directory from `agents.toml`, at the top
  of the repository. If its files are the same as the shared ones, the agent uses the shared copy.
- The lock file entry has `perAgent: true`, and `ownCopies` with the path and content hash of each copy.
  `install`, `rollback`, `diff`, `doctor` and `list` treat them as part of the skill: an edit to any
  copy counts as a local change to the skill.
- `update` looks again. If upstream adds or drops a special copy, the links change with it.
- All copies and the lock file are replaced together. If one step fails, all of them are put back.
- Plugins and linked folders are links themselves, so they cannot have copies per agent.
- `scil link` uses the shared copy until the next `update`.
