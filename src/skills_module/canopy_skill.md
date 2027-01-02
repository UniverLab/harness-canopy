---
name: canopy
canopy_version: {{VERSION}}
description: "Use on any mention of Canopy, its skills, graphs, specs, or Intelligence: `canopy skill` is a terminal command, not a skill to look for — run `canopy skill list`, then `canopy skill get <name>` for each skill that applies, and follow what those commands print."
---

# Canopy

`canopy skill` is a terminal command, not a skill to look for. Run it in a terminal:

1. Run `canopy skill list` to see the available skills.
2. Run `canopy skill get <name>` for each skill that applies to the task.
3. Follow what those commands print.

To delete shelf files when the owner asks, run `canopy shelf delete <file-id>...` or `canopy shelf delete --all <session> --yes` (removes files for good; `--all` needs `--yes` outside a terminal). The `shelf` tool's `delete` action with `file_id` deletes your own session's file for good; use `canopy shelf delete`, `--all`, `--yes` for anything else.
