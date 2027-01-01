---
title: Network and Privacy
description: Every outbound connection canopy makes, and how to turn each one off.
order: 19
---

# Network and Privacy

Every outbound connection canopy makes, who makes it, what is sent, when, and the setting or command that turns it off. A default install reads the announcements feed once an hour: announcements are on by default, and the setup wizard does not ask. Turn them off in the F1 hub (Settings) or with `canopy config set announcements_enabled false`. Everything else is off, manual, or a clearly labelled automatic check.

| destination | made by | purpose | data sent | when | how to turn it off | default |
|---|---|---|---|---|---|---|
| `https://announcements.univerlab.org/?limit=10` | daemon | upgrade and tip announcements | the user agent `canopy/<version>`, and no other data of yours; the daemon only reads the feed and keeps the seen IDs in its local database | at daemon start, then hourly while enabled; a change takes effect within a minute, with no restart | `announcements_enabled` in the F1 hub's Settings, or `canopy config set announcements_enabled false` | On (by default; a recorded answer is kept) |
| `https://github.com/UniverLab/harness-canopy/releases/latest` and `https://api.github.com/repos/UniverLab/harness-canopy/releases` | TUI at start | read-only update notice | version check requests; no body | at TUI start, at most every `update.check_interval_hours` | `update.check_enabled` | On, every 24 hours |
| `https://github.com/UniverLab/harness-canopy/releases/download/<tag>/<asset>` (plus `SHA256SUMS.txt` and `SHA256SUMS.txt.minisig` in the same release) | `canopy update` | download and verify the release asset | version, asset, checksums and signature requests; the downloaded archive | only when typed | only runs when you type `canopy update` | Manual |
| `https://api.github.com/repos/UniverLab/canopy-registry/commits/main` then `https://raw.githubusercontent.com/UniverLab/canopy-registry/<sha>/` | TUI at start, `canopy setup`, `canopy registry refresh`, `harness refresh_registry` | platform registry (index, servers, platforms) | one commit-sha lookup, then registry file requests pinned under that sha so a refresh right after a merge cannot read a stale cached copy; falls back to the `/main/` branch URL (which may lag a few minutes) when the lookup fails | TUI at start when the last refresh is over 24 hours old, and during setup; the commands run only when typed | no switch | On for the TUI check; manual otherwise |
| `https://api.github.com/repos/UniverLab/skills/contents` (and its file `download_url`s) | `canopy setup` (or the TUI on a first launch that runs setup), `canopy skill install`, `canopy update` | check legacy `~/.agents/skills/` copies against the upstream Essential Pack during cleanup | directory listing and skill file requests; no body | during legacy skill-copy cleanup | only runs during `canopy setup`, `canopy skill install`, or `canopy update` | Manual |
| `https://models.dev/api.json` | TUI model pickers, `harness models`, `canopy models refresh` | shared model catalogue | catalogue request; no body | whenever the cache is older than `models.catalog_ttl_minutes` (the TUI refreshes it in the background; the commands fetch on demand) | `models.catalog_ttl_minutes` (raise it to slow background refreshes) | Automatic when stale; 24 hour cache |
| `https://graphs.univerlab.org` (the default for `graphs.catalogue_url`) | `canopy graph install` and the catalogue actions | ready-made graphs | catalogue requests; no body | only when typed | only runs when you type `canopy graph install` | Manual |
| the relay at `remote.relay_url` (default `https://remote.univerlab.org`) | daemon, only when remote control is on | owner remote-control socket | GitHub token, host id and label on connect; signalling envelopes after that (see below) | while remote control is on | `remote.enabled` | Off |
| `https://github.com/login/device/code`, `https://github.com/login/oauth/access_token`, `https://api.github.com/user` | `canopy remote login` and the TUI remote panel | GitHub OAuth device flow sign-in | device code request, token exchange, one user lookup | only on explicit sign-in | only runs when you type `canopy remote login` | Manual |
| `https://api.github.com` | daemon while remote is on, `canopy remote invite` | resolve guest GitHub logins to user ids | the login name; the user id comes back | daemon on relay join and when the guest list changes; one lookup when inviting | `remote.enabled` (daemon lookups stop when remote is off; inviting resolves one login only when typed) | Off unless remote is on |
| the configured STUN fallback server (previously `stun:stun.l.google.com:19302`) | daemon, remote path only | fallback ICE server | STUN binding requests that reveal this host's addresses to the fallback server | when the relay returns no ICE servers, fails, or does not answer within 3 seconds for an offer | `remote.stun_fallback` (empty means no fallback; takes effect on the next connection) | Empty on a fresh install (no fallback) |
| `https://api.openai.com/v1` | daemon RAG | cloud embeddings | text chunks and the API key | only when `embeddings_model` names an OpenAI model | `embeddings_model` | Off unless configured |
| `https://generativelanguage.googleapis.com` | daemon RAG | cloud embeddings | text chunks and the API key | only when `embeddings_model` names a Gemini model | `embeddings_model` | Off unless configured |
| `https://huggingface.co` (or `$HF_ENDPOINT`) | local-embeddings builds | local embedding model download | model file requests; no body | when a local embeddings model is selected | `embeddings_model` | Off unless configured |
| `https://github.com/microsoft/onnxruntime/releases/download/v1.24.2/...` | local-embeddings builds | ONNX Runtime shared library, checked against a pinned SHA-256 | archive request; no body | first use of a local embeddings model | `embeddings_model` (only a local model triggers the download) | Local-embeddings builds only |
| The vendor of each harness CLI (never canopy's servers) | every harness CLI canopy launches (claude, codex, and the rest) | the agent's own work | the prompt and arguments you or the graph supplied | whenever an agent runs | no switch | Whenever an agent runs |
| the push service the browser gave (`fcm.googleapis.com`, `*.push.apple.com`, `*.push.services.mozilla.com`, `*.notify.windows.com`) | daemon, only for paired devices with a push subscription | push notification to a paired device | an encrypted Web Push message (see below); the push service learns that a notification was sent, never what it says | when a graph completes, fails, is blocked, waits for approval, an agent places a file on a session shelf, an agent sends a `notify` message, or a subscription is accepted | unsubscribe on the device, revoke the pairing (`canopy remote revoke`), or turn the remote off | Off until a device subscribes |

## Announcement reads are counted

UniverLab counts these reads by canopy version to estimate how many canopies are running. Canopy reads the feed when the daemon starts and then once an hour. Like any web request, the read reaches the server from your IP address; the count does not store it. The count stores only the canopy version and the time, with no country or identifier. Cloudflare Analytics Engine keeps it for 90 days (three months). `canopy config set announcements_enabled false` stops the reads from the next daemon run.

## What the relay receives

On connect the host sends its GitHub OAuth token as an HTTP Authorization Bearer header, together with its host id in X-Canopy-Host-Id and its label in X-Canopy-Host-Label (`request_for` in `src/remote/relay.rs`). TURN credentials come from a GET to `<relay_url>/turn` authenticated with the same token as a bearer (`fetch_ice_servers_with_ttl` in `src/remote/peer_ice.rs`). A credential with a positive stated lifetime is cached in memory and renewed in the background at two thirds of its lifetime, retrying failed renewals with backoff from 1 second up to 1 minute (`src/remote/peer_ice_renew.rs`); logging out, turning remote off, or changing the relay URL or identity clears the cache, stops renewal, and aborts any in-flight request (`src/remote/relay.rs`). Simultaneous offers share a single `/turn` request, and an offer waits at most 3 seconds for a fresh credential before answering with the last cached credential (even if expired) plus `remote.stun_fallback`, or `remote.stun_fallback` alone when there is none (`src/remote/peer_ice_offer.rs`). A request that finishes after the offer answered keeps its 10-second per-attempt timeout (3 attempts), stores the credential for subsequent offers, and merges the TURN servers into the live connection unless the link is already down (`src/remote/peer_live.rs`). Signalling travels as JSON envelopes, relay to host `{from, body}` and host to relay `{to, body}` (module docs in `src/remote/relay.rs`). Local ICE candidates are forwarded to the other side (tagged with the offer's `m=application` section `sdpMid` and `sdpMLineIndex`) except for unreachable addresses (`127.0.0.0/8`, `::1`, link-local `169.254.0.0/16` and `fe80::/10`, WSL2's internal `10.255.255.254`, and their IPv4-mapped IPv6 forms), which are dropped before trickling and stripped from answer and ICE-restart SDPs; production peers bind only the wildcard socket (`0.0.0.0:0`). When building the peer connection for an offer — and when merging late TURN servers into a live connection — non-TLS `stun:` and `turn:` hostnames are resolved concurrently via the system resolver with a 1-second timeout per lookup and rewritten to IP literals (`stun:` emits one IPv4 and one bracketed IPv6 literal when available; `turn:` prefers IPv4 and leaves IPv6-only hostnames untouched; names that fail to resolve are dropped, and IP literals and `stuns:`/`turns:` URLs pass through untouched; `resolve_ice_servers` in `src/remote/peer_dns.rs`). The host answers only after gathering readiness, so the answer SDP carries the usable host candidates (including the host's LAN addresses), server-reflexive candidates, and — when a UDP `turn:` server is configured — relay candidates collected before returning (`on_ice_candidate` in `src/remote/peer_handler.rs`, `answer_with_ready_sdp` in `src/remote/peer.rs`, `answer_restart` in `src/remote/peer_live.rs`, `wait_for_answer_ready` in `src/remote/peer_sdp.rs`, and `candidate_excluded` in `src/remote/peer_attempt.rs`; it returns once a usable server-reflexive candidate — plus a relay candidate when a UDP `turn:` server is configured — is ready, gathering finishes, or the 2 s cap in `ANSWER_GATHER_GRACE`, which includes ICE DNS resolution time on the initial answer, expires, and later candidates trickle as `ice` frames). Once the data channel labelled `canopy-session-v1` is up, session bytes travel over the direct SCTP data channel authenticated end to end by the DTLS fingerprint inside the signed SDP; the relay only ever forwards signalling envelopes, never session content (module docs and `CHANNEL_LABEL` in `src/remote/peer.rs`). When a paired device is removed, the host also sends the room `{"t":"device_removed","device_id":...}` (only the device id, no key or content) so the relay can revoke the TURN credentials it issued to that device; if the relay link is down, the notice waits and goes out once it reconnects (`src/remote/removal_notice.rs`).

## Host-local tunnel to the phone

An owner session on the data channel can open a tunnel to a host-local
port (`127.0.0.1`) the owner forwarded (`tunnel_open`) and fetch HTTP
through it, so the phone can view a `facet preview` page and post review
marks without the port ever leaving the host. The tunnel reaches only
host-local ports the owner forwarded — never another host, and nothing
but `GET`, `HEAD` and `POST` — holds no session forward past its channel (CLI forwards live host-wide until closed, idle-reaped, or the daemon restarts), reaps idle forwards on every live peer tick even when no tunnel frame arrives, and never logs bodies, the
`X-Facet-Token` header, or any `token` query value. Through TURN the tunnel
bytes count against the shared relay bandwidth, so it is meant for short
reviews, not long renders.

## Web Push notifications to paired phones

To pair a phone, run `canopy remote pair` on the computer and open its link
or scan its QR code on the phone; the phone pairs with this computer's
Remote. Each pairing code is one-time: to pair another phone, pair again.

A paired owner device can subscribe to push notifications from the remote screen. The host then notifies every subscribed device when one of its graphs completes, fails, is blocked, or starts waiting for approval — the same moments the desktop notifications fire. It also notifies them when an agent places a file on a session's shelf (`file_received`): files that reach the same shelf within 10 seconds form one notification, and a file a user uploads raises none. An agent in an interactive session can also send a short message to the owner with the `remote` tool's `notify` action (`agent_message`), for something only the owner can act on: a decision, a review that is ready, or a long job that finished. Completed specs inside a running graph do not notify. Accepting a subscription sends one `push_enabled` confirmation to that device. Each paired device can turn any one of these kinds off for itself, and a device that has turned a kind off gets no push of that kind; the notification itself is still kept and shown in the device's notification list (see [cli-reference](cli-reference.md)).

Each notification is a JSON payload with `v` (always `1`), `kind` (`graph_completed`, `graph_failed`, `graph_blocked`, `graph_approval`, `file_received`, `agent_message`, or `push_enabled`), `title` (the graph's name, or the session's name, `Canopy` for the host shelf), and `body` (the outcome, e.g. `Completed · 3/3`, `Failed · Fin` (the spec's name, else the node's; the bare status word when neither is known), `Sent you report.pdf`, or `Sent you 3 files`; for an agent message `<label> · <title>: <body>`, where the label is `Needs you`, `Review ready` or `Finished`). A graph notification carries `graph_id`; a `file_received` or `agent_message` one carries `session_id` (the session to open on a tap), and a `file_received` one also carries `file_id` (the last file of its batch). A graph, file or agent message notification also carries `id`, its row in the host's notification centre. It never carries terminal output, prompts, file contents, or paths.

The host keeps each graph, file and agent message notification in its database for 30 days, whether or not a device is subscribed. Only the owner's devices can list them or mark them read; the browser gets them over the remote channel, not through the push service (see the notification frames in [cli-reference](cli-reference.md)).

The payload is encrypted for the device (RFC 8291 `aes128gcm`) and the host authenticates with a per-host VAPID key pair (RFC 8292) kept under `~/.canopy/remote/vapid_key`, separate from the host identity key. The UniverLab relay takes no part and stores nothing. The push service of the browser's maker learns when a notification was sent, but cannot read it: only the subscribed device holds the decryption key.

## Turn each kind of phone notification on or off

Each paired device has one switch per notification kind: graph completed, graph failed, graph blocked, graph approval and file received. The switches are in the Remote's notification settings on that device, so turning a kind off on one phone does not change the others.

A kind that is off sends nothing to that device. The notification itself is still kept and listed in the notification centre, so it can be read there later. The notification centre keeps at most the first 300 characters of a body; the push payload above carries the body in full.

## Remote MCP

Remote MCP lets an AI client call this host's MCP tools through `remote.univerlab.org`. It is not the browser path. Browser sessions over WebRTC are end-to-end encrypted, so the relay cannot read them. Remote MCP payloads are **not** end-to-end encrypted: the relay Worker at `remote.univerlab.org` reads every request and response in clear, and so does the cloud AI provider the client sends them to. Treat anything an MCP call reads or writes as visible to both.

Access is governed by revocable bearer tokens created with `canopy remote mcp token create --label <name> --scopes read[,orchestrate] [--ttl 30d]`. `--ttl` takes `30m`, `2h`, `24h` or `30d` (default `30d`, between 5 minutes and 90 days). The secret is printed once; canopy stores only its SHA-256 hash. `read` allows read-only tools; `orchestrate` adds spec edits, queue writes, graph control, intelligence upserts, project changes and scheduled prompts, and implies `read`. `orchestrate` lets the caller make your local agents work: it can edit specs, start and pause graphs, and change projects. Treat an `orchestrate` token like access to the machine. Each token has a fixed expiry and can be revoked with `canopy remote mcp token revoke <token_id>`, or every token at once with `canopy remote mcp token revoke --all`; `canopy remote mcp token list` shows the tokens of both the CLI and OAuth origins. The relay learns of a token while Remote is on and connected, and of a revocation within about a second; this host refuses a revoked token at once. Outbound responses are passed through secret redaction before they leave the host, and each call is capped at 256 KiB in, 512 KiB out, 30 seconds, and 10 in flight.
OAuth grants are off by default. A client that signs in through the relay gets a grant the relay creates; this host accepts it only for the scopes listed in `remote.mcp_oauth`, which is empty until you run `canopy remote mcp oauth read[,orchestrate]`. Only `read` and `orchestrate` count: any other entry in the setting, such as `workspace`, is ignored, and a setting with no valid entry refuses every OAuth call with status 403, as an empty one does. A grant never gets `workspace` through OAuth. The client name a grant reports is stored and printed without control or invisible direction-changing characters, cut to 128 characters. `canopy remote mcp oauth off` turns it back off. A token you create on this computer is not affected by this setting. The relay sends this host the list of its live grants and this host revokes any grant the relay stops naming; a grant you revoke here stays revoked, and the relay is told again.

The `workspace` scope lets a cloud agent work inside one registered project when your local quotas are used up. It is never granted by default: `canopy remote mcp token create --scopes workspace --allow-workspace-risk` is required, and it prints a risk banner. Tokens with only `read` or `orchestrate` get `scope_denied` on it. The tool is `workspace` with three actions, each naming the registered project by path:

- `read` returns a file or a line range inside the project.
- `edit` replaces one exact text that occurs exactly once in a file, and fails on zero or several matches.
- `exec` runs a command in a persistent bash shell per token and project. The working directory and environment survive between calls, and a `cwd` outside the project is refused.

The project root is a jail: paths are canonicalized and traversal or symlinks that resolve outside it are refused. `read` and `edit` also refuse `.git/config`, `.git/hooks`, `.env*`, `*.pem`, `*.key` and `id_rsa*`. Output is capped at 64 KiB and redacted, and each command times out after 30 seconds. Each `exec` without trust mode parks as a pending approval and returns its `approval_id`; you approve or reject it with `canopy remote mcp workspace approve <approval_id>` or `reject <approval_id>`, and an approval runs one command once. Trust mode lets `exec` run without asking for a set time: `canopy remote mcp workspace trust <token_id> --project <path> --minutes N` (at most 240 minutes, and never past the token's expiry). End it early with `untrust`. Every `workspace` call, and every trust change, is written to the project's activity log.

**Commands are not sandboxed.** An approved `exec` runs as your own account, with your own files, network access and credentials. The jail limits `read` and `edit` only; it does not limit what a shell command can reach. Approve only commands you would run yourself, and prefer short trust windows.

## Dictation transcription

The Remote can record a voice note from a browser and send it to this host for transcription. Canopy does not transcribe anything itself. You choose the transcriber with `remote.transcribe_command`, a program and its arguments, for example a script of your own, a local speech model, or a paid service. It is empty by default, and while it is empty the Remote offers no microphone.

The contract:

- Canopy runs the command without a shell. It appends the path of the audio file as the last argument. The file is `.webm` or `.m4a`, readable only by your user, and deleted when the command ends in any way.
- The command writes the text to standard output and exits with `0`. Surrounding blank space is trimmed.
- Any other exit code, or empty text, is an error. The message shows the exit code and the last line the command wrote to standard error.
- A recording is limited to 2 MiB, and the command may run for 60 seconds. Only one transcription runs per device at a time. A cancel, or a device that disconnects, stops the command and its child processes.
- Only the owner's devices can transcribe. Guests are refused.
- A guest types into a session only with that session's write permission. A view-only guest can still see and download from it. New grants are view-only; grants that existed before the permission keep writing.
- Canopy never writes the audio or the text to its logs.

**The audio goes wherever that command sends it.** If the command calls a paid service, the recording is sent to that service. If it runs a local model, it stays on this host.

A minimal script for Linux and WSL that uses a local `whisper` command (replace it with your own transcriber). `whisper` (openai-whisper) decodes the `.webm` or `.m4a` file Canopy appends through `ffmpeg`, so `ffmpeg` must be installed:

```sh
#!/bin/sh
# $1 is the audio file Canopy appends; print the transcript and nothing else.
whisper "$1" --output_format txt --output_dir /tmp/transcripts >/dev/null 2>&1 || exit 1
cat "/tmp/transcripts/$(basename "${1%.*}").txt"
```

Set it with `canopy config set remote.transcribe_command '["/home/you/bin/transcribe.sh"]'`, or edit the value in the Settings tab of the TUI. It takes effect on the next request, with no restart.

A script for macOS. It needs `brew install whisper-cpp ffmpeg` and the model file `~/.cache/whisper.cpp/ggml-base.bin`; it converts the audio to a wav file with `ffmpeg` and gives that file to `whisper-cli`. Save it as `~/bin/transcribe.sh` and make it executable with `chmod +x ~/bin/transcribe.sh`:

```sh
#!/bin/sh
out="$(mktemp -d)"
trap 'rm -rf "$out"' EXIT
ffmpeg -loglevel error -y -i "$1" -ar 16000 -ac 1 "$out/in.wav" || exit 1
whisper-cli -m "$HOME/.cache/whisper.cpp/ggml-base.bin" -f "$out/in.wav" -nt -otxt -of "$out/t" >/dev/null 2>&1 || exit 1
cat "$out/t.txt"
```

The config line below is for zsh or bash:

```sh
canopy config set remote.transcribe_command '["/Users/you/bin/transcribe.sh"]'
```

A script for Windows. It needs the `whisper` command and `ffmpeg` on `PATH`, and the script's own path must have no spaces; it converts the audio to a wav file with `ffmpeg` and gives that file to `whisper`. Save it as `C:\Users\you\bin\transcribe.cmd`:

```bat
@echo off
set "d=%TEMP%\canopy-%RANDOM%%RANDOM%"
mkdir "%d%" || exit /b 1
ffmpeg -loglevel error -y -i "%~1" -ar 16000 -ac 1 "%d%\in.wav" || (rmdir /s /q "%d%" & exit /b 1)
whisper "%d%\in.wav" --output_format txt --output_dir "%d%" >nul 2>&1 || (rmdir /s /q "%d%" & exit /b 1)
type "%d%\in.txt"
rmdir /s /q "%d%"
```

Canopy passes the audio path in quotes; `%~1` removes them so the script can quote the path again, which means the audio path may contain spaces. The program is `cmd.exe`, so Windows never launches the script directly. The config line is for `config.toml`, section `[remote]`, which works in any shell, because Canopy appends the audio path as the last argument:

```toml
[remote]
transcribe_command = ["cmd.exe", "/c", "C:\\Users\\you\\bin\\transcribe.cmd"]
```

## Connections with no switch

These rows have no setting and no command that turns them off:

- `https://api.github.com/repos/UniverLab/canopy-registry/commits/main then https://raw.githubusercontent.com/UniverLab/canopy-registry/<sha>/`
- The vendor of each harness CLI (never canopy's servers)
