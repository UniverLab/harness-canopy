---
title: Release notes
description: Notable changes to Canopy.
---

# Release notes

## Unreleased

- **Retired the multi-agent sync protocol.** Mission declaration, workspace status, broadcast messaging and active context are gone, along with their MCP tools, and `intelligence_get_context` no longer returns the old sync feed. Past missions and chatter stay in the database and are still counted and removed by `canopy clean`. For coordination, use `session` (actions `list` and `handoff_save`), `scheduled_prompts`, and `intelligence_upsert` / `intelligence_search`.
- **Removed identities/seeds/nursery.** The seed identity model, MCP `identity` tool, TUI seed picker, seed prompt injection, and seed transport headers/env vars were removed. On first start after upgrade, an existing `~/.canopy/seeds/` directory is moved once to `~/.canopy/seeds-retired-<YYYY-MM-DD>/` for manual recovery. Sessions that were launched with a seed keep running and resume without seed injection. Identity-related config keys are ignored.
