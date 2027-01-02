---
title: Remote guests
description: Share sessions with guests, give each a time limit, and stop sharing from a paired device.
order: 20
---

# Remote guests

The owner shares sessions with trusted GitHub logins. A guest stays view-only
by default; write access always comes with a time limit, and the owner can
change permissions, sessions and the limit — or stop sharing — from a paired
phone or computer, without inviting again.

## Guests and invitations

Invite a login from the TUI Remote tab or with `canopy remote invite <login>`.
The invite code opens the guest door; the trust grant opens the sessions. A
login needs both: the code alone admits nobody, and an invite nobody
redeemed yet shows in the guests list with `entered` false, so the owner
sees who was invited but never came in.

## Time limits

Every guest grant may carry an expiry, and every grant with write permission
in any session always does: at most seven days from the moment it is set.
When the time passes, the guest can no longer connect, and a connected guest
is closed within a second — the same as when the owner removes it.

From a paired device, the owner sets the limit with `guest_expiry`, or
together with a permission or sessions change in the same frame (`guest_permission` and `guest_sessions` both take `expires_at`). Clearing the limit
of a grant that can still write is refused, and so is any limit further than
seven days out: both answer `invalid_expiry` and change nothing. New grants
stay view-only unless write is asked for with a valid limit in the same
frame.

## Changing and stopping sharing

The guests list shows every trusted login with its sessions, permissions,
time limit and whether it entered. From a paired device the owner changes
write permission (`guest_permission`), replaces the granted sessions
(`guest_sessions`), or moves the time limit (`guest_expiry`) — no new
invitation needed. `guest_remove` forgets the grant (or the pending
invitation) and closes every live connection of that login at once. The
frames and their answers are documented under guest management in
[CLI Reference](cli-reference.md).
