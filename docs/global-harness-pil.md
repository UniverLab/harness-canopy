---
title: Global Harness PIL Snippet
description: Canonical project-intelligence protocol snippet and where the owner installs it per harness.
order: 20
---

# Global Harness PIL Snippet (v1)

The PIL session protocol lives only in each harness global instruction
file, never in repos. This page carries the canonical snippet (v1) and
the install locations. Installing it into globals is the owner's
explicit step, and Canopy itself amends that same file at every graph
dispatch: sandbox mode is removed, so the only surviving mechanism is
the idempotent injection into each harness global instruction file.
An existing global file with a missing or outdated copy is rewritten,
a current copy is left alone — and nothing else is ever written: not
repos or worktrees, and never HOME credentials or MCP auth material
(missing files, symlinks and non-regular files are skipped).

Repo docs keep at most a one-line pointer here; see
[Intelligence & Sync](intelligence-and-sync.md) for the tool reference.

## The snippet (exact text)

```text
Canopy sessions start with light project context:
call `intelligence_get_context` with `scope="light"` first.
Search before version or scope decisions with `intelligence_search`.
Save decisions on close with `intelligence_upsert`.
```

## Install locations per harness

| Harness | Global file (owner-installed) |
|---|---|
| Claude Code | `~/.claude/CLAUDE.md` |
| OpenCode | `~/.config/opencode/AGENTS.md` |
| Codex | `~/.codex/AGENTS.md` |
| Gemini | `~/.gemini/GEMINI.md` |
| Others | the harness global instruction file |

Paste the snippet above into each global file you use. The repo skill
(`npx skills add UniverLab/harness-canopy`) stays the live entry point;
it never carries a protocol copy of its own.
