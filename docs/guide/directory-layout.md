# Directory layout: what lives under `~/.future/`

FutureOS keeps most persistent user state under `~/.future/` (on Windows:
`%USERPROFILE%\.future\`). Goal state defaults to the project. This page maps
each subdirectory to the component
that owns it and what it stores. Paths below use the macOS/Linux form; the
Windows layout is identical with `%USERPROFILE%\.future\` as the root.

```text
~/.future/
├── agent/                     # the agent backend (future-agent)
│   ├── settings.json          # agent settings (model defaults, sandbox, …)
│   ├── models.json            # provider/model catalog: apiKey, baseUrl, models[]
│   ├── auth.json              # credentials keyed by provider ID
│   ├── agent.db               # authoritative SQLite session/run/event and skill inventory store
│   ├── session-backups/       # lossless pre-reset history snapshots (`future session reset`)
│   ├── sessions/              # retained legacy JSONL migration sources
│   ├── run-events/            # retained legacy event migration sources
│   ├── agent-instance.lock    # per-user agent singleton lock
│   ├── agent-instance.json    # readable process identity for installer diagnostics
│   ├── skills/                # installed user skills (APP_SKILLS_DIR)
│   ├── browser/               # CLI browser-tool state (config.json, profile/, artifacts/)
│   ├── images/                # CLI image-tool output directory
│   └── logs/agent.log         # Agent JSONL diagnostics, embedded and standalone
├── tasks/tasks.db             # scheduled tasks, prompt revisions and runs
├── apps/                      # local apps, shared code and per-app data
├── fusion/                    # shared read-only consultation control plane
│   ├── fusion.db              # settings/revisions, runs, phases, participants, issues and transcript references
│   └── snapshots/             # bounded, hashed consultation file snapshots
├── agent-app/                 # legacy credential dir (auth.json) read for back-compat
├── channels/
│   ├── config.json            # every channel's config (see channels-config.md)
│   ├── <channel>/             # per-channel data: session file, downloaded files
│   └── feishu/                # the Feishu bridge's data (session file, received files)
├── tui/                       # the terminal UI (future-tui)
│   ├── settings.json          # defaultModel, defaultThinkingLevel, … (see tui.md)
│   ├── keybindings.json       # key-binding overrides (/keymap writes it, read at startup)
│   ├── logs/tui.log           # structured TUI diagnostics
│   ├── write.log              # raw screen-write log (PI_TUI_WRITE_LOG=1 only)
│   ├── stderr.log             # stderr written while the TUI owns the screen
│   └── crash.log              # panic backtrace appended on crash
├── app/                       # the desktop GUI (FutureOS app)
│   ├── app.db                 # SQLite database (threads, runs, approvals, …)
│   ├── images/                # per-thread image tree (thumb/ + origin/)
│   ├── review/                # per-workspace shadow git review repos
│   ├── relay-root-certs.pem   # platform trust-anchor snapshot for the relay's TLS client
│   ├── remote-previews/       # files pulled from a paired host to preview (pruned by age and count)
│   └── run_events/            # legacy JSONL logs, fallback reads only
├── workspaces/
│   └── chat/                  # per-thread chat workspaces (agent session / thread id)
├── mcp/
│   ├── mcp.json               # shared MCP registry for all workspaces and execution modes
│   └── sandbox/               # writable storage for MCP runtimes and caches
├── remote_pairings.json       # remote bridge credential book: one slot per paired device
├── remote_pairing.json        # legacy single-device bridge identity (read as a one-slot book, then left in place)
├── remote_pending_revokes.json # desktop revoke compensation (pair IDs + platform, no tokens)
├── remote_peers.json          # client-role credential book: one entry per remote desktop this machine drives
├── relay.json               # inert legacy file: the relay is chosen per launch (--relay)
├── approval_rule.json         # user-level path approval rules
├── windows-capabilities.json  # Windows sandbox ACL cleanup metadata
├── run/
│   ├── agent.sock             # Unix IPC endpoint (not used by Windows)
│   └── remote-control/        # transient device requests (`future remote devices add|remove|use`, `future remote peers connect|disconnect|takeover|remove`)
└── bin/                       # CLI / agent links: `future`, `future-agent` (see below)
```

See [Rust diagnostics](logging.md) for all component log paths and retention.

## `~/.future/agent/` — agent backend

`future-agent` keeps configuration and history here. `future run --model` selects a model for a session; it does not configure a provider or supply credentials.

- `settings.json` — agent settings (compaction, retry, `maxTurns`,
  `defaultPermissionLevel`, `defaultModel`). Read and change it with
  `future config get` / `future config set`; the Agent applies the values when it
  uses them, so no restart is needed to read them and none of the file's other
  keys are touched by a `set`.
- `models.json` — provider, endpoint and model definitions. Use `future config` for interactive setup or `future models providers` to inspect them. `future auth login` signs in to the Future platform.
- `auth.json` — credentials by provider, e.g. `{"<provider>": {"type": "api_key", "key": "…"}}`. Requests use that provider's credential first, then the selected model's configured key. There is no lookup by model ID, provider prefix or account-wide default. Legacy provider IDs may differ only in case. Explicit local providers may be keyless; a CLI adapter requires a model detected through the live CLI. See `resolve_for_request` in [model resolution](../../agent/src/models/mod.rs).
- `agent.db` — authoritative SQLite sessions, entries, runs, replay events, and skill inventory (`skills` history/tombstones, `skill_installations` observed installs, `skill_operations` recovery journal).
- `session-backups/` — one JSON file per applied `future session reset`: the
  session's complete entry list as it was *before* the reset, written next to
  the database and printed by the command. Lossless by construction (the array is
  the storage representation, not a projection), so it is the input a future
  `--restore` would read. Nothing else writes here, and nothing prunes it — a
  reset is rare and explicit, and the file is the only copy of what it deleted.
- `sessions/` — retained legacy JSONL migration sources.
- `run-events/<session_id>/` — retained legacy event sources; custom legacy
  directories use `.run-events/`. New events are stored only in SQLite.
  Queued prompts are in memory, not durable here.
- `agent-instance.lock` — singleton lock for this FutureOS home. Tests isolate
  HOME (and USERPROFILE on Windows), or point the Agent at another FutureOS
  home (`FUTURE_HOME`, see
  [Running several isolated instances](#running-several-isolated-instances-future_home));
  changing only the TCP port does not bypass the lock.
- `agent-instance.json` — readable process identity for installer diagnostics
  (PID, host name, executable path, FutureOS home and, on Windows, process
  creation time), plus `grpcAddr`: the address the Agent actually bound, written
  once the listener is up (the configured host and port for TCP, `unix://…` for the
  per-user endpoint). It may remain after a crash; the operating-system lock is
  authoritative. `auto` discovery reads `grpcAddr` first and only then tries the
  per-user endpoint, which is how a CLI finds a TCP Agent at all — a TCP Agent
  creates no socket. An explicit `FUTURE_AGENT_GRPC_ADDR` is used alone. When the
  lock conflicts, the Agent reports the owning PID,
  host and executable — and whether that host is reachable from here — with
  the command to stop it or to run beside it via `FUTURE_HOME` (essential on
  shared-home hosts such as HPC clusters, where the conflicting Agent runs
  on another node).
- `skills/` — one of the two skill discovery directories
  (`APP_SKILLS_DIR`); the other is `~/.agents/skills/` (`AGENTS_SKILLS_DIR`).
  Skills are plain directories with a `SKILL.md` + YAML frontmatter.
- `browser/` — CLI browser-tool state (`config.json`, `profile/` for the
  Chromium profile, `artifacts/` for screenshots). Honors `FUTURE_HOME`.
- `images/` — output directory for the CLI image generation/editing tools
  (`future tools call image …`).
- `logs/agent.log` — written when logging is enabled.

## IPC, approval rules and Windows cleanup

Unix socket selection: explicit `FUTURE_AGENT_SOCKET`, otherwise the
instance's FutureOS home always owns its endpoint — `<home>/run/agent.sock`
(redirected via `FUTURE_HOME`, defaulting to `~/.future/run/agent.sock`). A
shared runtime directory such as `$XDG_RUNTIME_DIR` is deliberately not used:
it is per-user rather than per-instance, and on hosts without a systemd login
session it may not be creatable or writable at all. If the FutureOS home sits
on a filesystem that cannot host Unix sockets (e.g. NFS), point `FUTURE_HOME`
at a directory on a local filesystem. Windows uses a
per-user named pipe, not a socket file — tagged with the FutureOS home when one
is redirected. `future agent --grpc-addr <host:port>` explicitly selects
TCP; clients may override with `FUTURE_AGENT_GRPC_ADDR` (channels use
`agent.grpc_addr`). An explicit client TCP address is authoritative — connection
failures are reported, never redirected to local IPC.

User path rules live in `~/.future/approval_rule.json`; project rules live in
`<workspace>/.future/approval_rule.json`. See [Sandbox](../wiki/en/Sandbox.md).
Windows persists sandbox capability/ACL cleanup metadata in
`~/.future/windows-capabilities.json`; use `future agent --reset-windows-sandbox`
for supported cleanup, not manual deletion of metadata while ACLs remain.
The reset refuses cleanup while sandbox permissions are in use.

## Running several isolated instances (`FUTURE_HOME`)

`FUTURE_HOME` replaces the whole FutureOS home — the `~/.future` root itself —
for the process that sets it, and it is what makes a second, fully isolated
Agent possible:

```bash
# Instance A: the default home
future agent

# Instance B: its own lock, database, sessions, logs, skills and IPC endpoint
FUTURE_HOME=/tmp/futureos-b future agent

# A client joins instance B by resolving the same home
FUTURE_HOME=/tmp/futureos-b future tui
```

The override redirects instance data: `<home>/agent` (settings,
models, `auth.json`, `agent.db`, sessions, `agent-instance.lock`, skills,
images, logs), `<home>/run/agent.sock`, `<home>/app/` (the desktop app's
database, images, review repos, previews and logs), `<home>/apps/`, `<home>/fusion/`, `<home>/tasks/tasks.db`,
`<home>/workspaces/chat/`, `<home>/channels/`, `<home>/tui/`, `<home>/bin/`,
`<home>/mcp/`, `<home>/approval_rule.json`, the remote pairing books and
`<home>/windows-capabilities.json`. Two instances therefore never share a lock,
a database or an endpoint, and neither has to be stopped for the other.

What does **not** move is the operating-system home: sandbox guards over
`~/.ssh`, the Messages.app database the iMessage channel reads, TUI stderr capture and the shared
`~/.agents/skills` scope still refer to the real user home. Project-local state
(`<workspace>/.future/approval_rule.json`, `<workspace>/.future/goal/`) stays
with its project. The override must be an absolute path — a relative or empty
value is ignored — and the directory is created if missing. Clients select the
instance by setting the same `FUTURE_HOME`, and their own UI state
(`<home>/tui/`, the desktop app's `<home>/app/`) moves with it.

## `~/.future/agent-app/` — legacy credential directory

The agent resolves `auth.json` from `~/.future/agent/auth.json` first, falling
back to `~/.future/agent-app/auth.json` only when the canonical file cannot be
loaded (back-compat with credentials written by older GUI builds). An empty
canonical object remains authoritative and does not resurrect legacy keys; both `agent/` and `agent-app/` are treated as credential
locations by the GUI's file-access guard. New writes go to `~/.future/agent/`.
This classification does not imply sandbox isolation: `auth.json` currently has
an explicit hard-deny exception for CLI-based skills; see [SECURITY](../../SECURITY.md).

## `~/.future/channels/` — channel bridges

Owned by `future-channel`. Every channel — the framework ones listed in
[Channel providers](channels-providers.md) and the two self-bridged ones — is
configured in the same `config.json`: an `agent` block, one `providers.<id>`
block per channel, and the legacy top-level `feishu` / `dingtalk` blocks. See
[channels-config.md](channels-config.md) for the full schema and defaults.
If the file is missing, the bridge writes a default template and exits,
asking you to edit it and restart.

`<channel>/` holds whatever that channel persists: its conversation-to-session
file, and any attachments it downloaded. `feishu/` is the Feishu bridge's
directory, which also keeps the files it received from the platform. The whole
directory follows `FUTURE_HOME` (see above), so an isolated instance has its own
channel config, queue and status.

## `~/.future/tui/` — terminal UI

`settings.json` stores model, thinking, permission, theme, language, sidebar, pinned sessions and last workspace preferences. `/keymap` writes non-default shortcuts to `keybindings.json`. See [TUI settings](../../tui/src/settings.rs) for the fields and the [TUI guide](tui.md) for controls.

`logs/tui.log` holds diagnostics, `crash.log` receives panic backtraces, and `write.log` records raw screen writes only with `PI_TUI_WRITE_LOG=1`. One exception to `FUTURE_HOME`: while the TUI owns the terminal, [stderr capture](../../tui/src/stderr_log.rs) uses `.future/tui/stderr.log` under the user home. Isolate `HOME` / `USERPROFILE` too if that log must be separate.

## `~/.future/app/` — desktop GUI

Owned by the Tauri desktop app (see `desktop/`):

- `app.db` — the SQLite database (threads, runs, approval requests, …). Its
  `app_settings` table holds the app's own preferences, which `future desktop
  settings` reads and writes, and its `workspaces` table holds the workspaces
  workspace conversations are filed under, which `future workspace` reads and
  adds to (see [self-inspection](self-inspection.md)).
- `images/` — persistent per-thread image tree (`<thread_id>/thumb/` and,
  for workspace conversations, `<thread_id>/origin/`). Kept under `~/.future`
  rather than the OS cache dir because macOS may purge the cache.
- `review/` — shadow git repositories used for the review feature, one
  `<workspace_id>` subdir per workspace's runs.
- `run_events/` — fallback reads of old `<run_id>.jsonl` files only. New replay events live in `agent/agent.db`; see [Run journal](run-journal.md).
- `relay-root-certs.pem` — PEM snapshot of the platform trust anchors, used
  only as the trust store for the remote bridge's TLS connection to the relay.
  Rewritten on every connect, and safe to delete: the next connect rebuilds it.
  See [internal desktop NATS](../internals/desktop-nats.md).

## Remote credentials and relay

The old client file `~/.future/relay.json` is inert. Select a relay per launch with `--relay` / `--relay-ca`. The file of the same name in the server directory created by `future relay init --dir` is still used by `future relay serve`. See [Self-hosted relay](self-hosted-relay.md).

The desktop remote bridge keeps its pairing identity (`nkey_seed` +
`user_jwt` + NATS addresses) in `~/.future/remote_pairings.json` (at the
`~/.future` root, not under `app/`) — one slot per device it has paired, with
the `pair_id` currently in control. An installation paired before multi-device
kept a single credential in `~/.future/remote_pairing.json`; that file is read
as a one-slot book and left in place, so a downgraded build still finds a
pairing instead of minting a new invitation. An explicit unpair removes both.

## `~/.future/tasks/tasks.db` — scheduled tasks

Desktop and `future host` read schedules and record runs here. `future task` uses the same database but does not execute tasks. It is separate from the project Goal ledger and is not covered by `future data backup`. See [Scheduled tasks](../architecture/tasks.md) and [Backup coverage](data-backup.md).

## `~/.future/council/` — Council

The executing host owns one SQLite ledger per platform/account, including project membership, receipts, memory and responsibility records. This is not the Agent's conversation store. See [Council](council.md).

## `~/.future/apps/` — local apps

Owned by `future-host`'s app supervisor (`host/src/apps/`) and the single
TypeScript service it starts (see [apps](apps.md)). The root is one FutureOS
workspace and one Git repository shared by every app; each app is a
subdirectory, alongside shared components and the service's scratch space:

- `AGENTS.md` — target-subdirectory rules for agents editing apps in this
  shared repository; `shared/` — common page components and backend helpers
  (pages use `_shared/<path>`, backends `../shared/<file>`).
- `<id>/app.json` — the manifest: `id` (must equal the directory name),
  `title`, `description`, `icon`, `entry`, optional `backend`, `createdAt`,
  `version`.
- `<id>/index.html`, assets — the app's page. Every URL is relative because the
  page is served at `/a/<id>/`.
- `<id>/server.ts` — optional backend, copied nowhere: it is imported in place
  and reloaded when its mtime changes.
- `<id>/data/` — the app's own files. Removed with `future app rm <id> --yes`.
- `apps.json` — desktop state: pinned ids and last-opened times. Only UI state;
  which apps exist is always the directory scan.
- `.runtime/<version>/` — the service and its `package.json`, extracted from the
  binary on first use. Not user-editable; an upgrade writes a new version dir.
- `.state/server.json` — pid, port and control token of the running service, so a
  second client reuses it instead of starting a second one.
- `logs/app-host.log` — the service's stdout and stderr, rotated at 5 MB.
- `package.json` — `{"type":"module"}`, so Node treats every app's `.ts` file as
  an ES module. `.gitignore` ignores `data/`, runtime scratch and the
  generated `package.json`.

## `~/.future/run/` — transient runtime state

Nothing here is data: it is how a running process and a terminal find each other.

- `agent.sock` — the agent's Unix IPC endpoint (Windows uses a named pipe; and
  with `--grpc-addr`, TCP). See the endpoint section above.
- `remote-control/` — the request/reply files `future remote devices add|remove|use`, `future remote peers connect|disconnect|takeover|remove`
  uses to ask the running Desktop to pair a device, stop serving one, or hand the
  machine to one. A
  request names a reply path
  the asking process created for itself in the OS temp directory, so the
  directory holds no secrets beyond invitations that are about to be printed, and
  it is never part of a backup: a restored request would name a file whose reader
  is long gone. Requests older than two minutes are deleted by the Desktop rather
  than answered; the age comes from the asker's own millisecond clock in the file
  name, with the file system's modification time only as a fallback — a share
  whose clock is minutes off must not make a brand-new request look abandoned.
  See [desktop-host.md](desktop-host.md) §3.1.

## `~/.future/workspaces/chat/` — chat workspaces

Per-thread chat workspaces for the GUI and the TUI, one subdir per agent session
id (when known, e.g. from an import) or GUI thread id. The TUI mints a chat
session's id itself and creates `<chat root>/<id>` before the agent opens the
session, so both surfaces file the same conversation under the same directory.
User-chosen workspaces live elsewhere and are never touched by reclamation of
this directory.

## Goal control plane — project-local, not under `~/.future/`

The `future-goal` state is **project-local**: run it from the project
directory and everything lives under `<cwd>/.future/goal/`
(`FUTURE_GOAL_ROOT` overrides the root for special setups; `~/.future/goal/`
is not the default). See [goal-control-plane.md](../architecture/goal-control-plane.md).

```text
<cwd>/.future/goal/
├── registry.json                  # goal registry (one entry per goal)
├── goals/<goal_id>/
│   ├── events.jsonl               # event-sourced ledger (the authoritative state)
│   ├── runs.jsonl                 # authoritative spend/run ledger
│   ├── next_action.txt            # kernel should-run decision snapshot
│   ├── next_action.stamp          # when that snapshot was written (this machine's clock)
│   ├── schema.json                # event-store schema version stamp
│   ├── ACTIVE_GOAL_STATE.md       # human-readable active-state projection
│   ├── status-cache.json          # status projection cache
│   ├── read_diagnostics.json      # ledger-read diagnostics (unknown event kinds)
│   ├── scheduler-state/           # scheduler state (backed up with the goal)
│   └── runs/                      # run-history (compaction/retention, LoopX-style)
│       └── index.jsonl            # append-only run index
├── runs/
│   └── <run_id>.live.jsonl        # live in-flight worker run logs
├── inbox/
│   └── *.json                     # operator inbox (liveness alerts, …)
└── backups/
    └── <ts>-<goal_id>/            # per-goal backup (ledger + scheduler-state + registry entry)
```

## `~/.future/bin/` — CLI links

`future init` installs builtin skills with no prior install or uninstall record
and (macOS/Linux) symlinks
`future` — plus `future-agent`, when it sits next to the `future` executable
— into `~/.future/bin/`, printing a PATH setup hint. On a default install
only `future` is linked (the standalone binaries are no longer installed).
The Windows installer installs to `%USERPROFILE%\.future\bin` as well.

## Related

- `~/.agents/skills/` — second skill discovery directory (`AGENTS_SKILLS_DIR`),
  e.g. for machine-wide skills.
- Project-local `.future/` holds project approval rules and Goal state. Keep it out of Git. Temporary chat workspaces live under the user data root, not the project.
