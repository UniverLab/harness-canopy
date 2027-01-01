---
title: Common tasks
description: Everyday tasks in plain words, each with the command, key or tool action that does it.
order: 2
---

# Common tasks

Each task gives the command, key or tool action, then a link to the reference.

## Run a graph every day at a set time

Set a cron trigger, for example `0 9 * * *` for 9:00 every day, with
`graph_edit` `update` and `trigger: { "kind": "cron", "schedule": "0 9 * * *" }`.
Cron uses the computer's local time.

Reference: [Cron triggers and trigger prompts](graphs-operations.md#cron-triggers-and-trigger-prompts)

## Run a graph once at a later time

Use the `graph_control` tool with `action: schedule_run`, `graph_id`, and an
RFC 3339 `at` time in the future.

Reference: [One-shot scheduled runs](graphs-operations.md#one-shot-scheduled-runs)

## Pause or stop a running graph

Pause after the current node finishes: `canopy graph pause <id-or-name>`.
To stop one idea run, use `canopy graph cancel-idea <id-or-name> <idea-id>`.

Reference: [Graph control](cli-reference.md#graph-control)

## See why a graph failed

Run `canopy graph info <id-or-name>` to see which spec or run failed.
Run `canopy graph log <id-or-name>` for the event log and the error.

Reference: [Graph inspection](cli-reference.md#graph-inspection), [Event log](graphs-operations.md#event-log)

## Add a spec to a queue

Use the `queue` tool with `action: add_spec`. Then run the queue with
`canopy graph run <id-or-name> --queue <queue-id>`.

Reference: [Spec queues](mcp-tools.md#spec-queues-1), [Graph control](cli-reference.md#graph-control)

## Create a crew

Run `canopy crew create <name> --from-ensemble <id>`.

Reference: [Crews](cli-reference.md#crews)

## Share a session with a friend or teammate

Invite them with their GitHub login: `canopy remote invite <login> [--days N]`.
The command prints a guest link; the first device to redeem it keeps
access until the invite expires or is revoked.

Reference: [Inviting a guest](cli-reference.md#inviting-a-guest)

## See or remove a guest's access

List invites with `canopy remote invites`. Revoke one with
`canopy remote uninvite <code-or-login>`.

Reference: [Remote](cli-reference.md#remote)

## Connect a phone

Turn remote on with `canopy remote on`, then run `canopy remote pair`.
Open the printed link or scan the QR code on the phone.

Reference: [Pairing a browser](cli-reference.md#pairing-a-browser)

## Open Canopy from your phone

Pair the phone first, then open the pairing link on it. The Canopy
Remote page opens in the phone's browser.

Reference: [Pairing a browser](cli-reference.md#pairing-a-browser)

## Get a notification on your phone

Subscribe from the Remote screen on the phone. Each kind of alert has
its own switch there.

Reference: [Web Push notifications](network-and-privacy.md#web-push-notifications-to-paired-phones), [Turn each kind of phone notification on or off](network-and-privacy.md#turn-each-kind-of-phone-notification-on-or-off)

## Share a file between a session and your phone

An agent sends a file to the shelf with the `shelf` tool and `action: send`.
Open the hub's Shelf tab with `F1`, then `4`, or run `canopy shelf list`.
A paired phone gets a `file_received` notification and can fetch shelf
files over the remote channel. Comment on the file or set its decision
(`approved` or `changes_requested`) in the Shelf tab or on the phone, or
mark it seen by opening it with `canopy shelf open`; the comments and the
decision reach the sending session as one message 2 minutes later, and
the session can re-read them any time with the `shelf` tool and
`action: feedback`.

Reference: [Session shelf](mcp-tools.md#session-shelf-1), [Session shelf in the TUI](tui.md#session-shelf)

## See running agents and sessions

Open the main screen in the TUI. Or use the `session` tool with `action: list`.

Reference: [Monitoring](tui.md#monitoring), [Interactive sessions](mcp-tools.md#interactive-sessions-1)

## Send a message to another session

Use the `scheduled_prompts` tool with `action: create`, your `prompt`,
`in_seconds` or `at`, and `target_session_name`.

Reference: [Scheduled prompts](mcp-tools.md#scheduled-prompts-1)
