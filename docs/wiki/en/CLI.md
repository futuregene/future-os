# Command line tool (`future`)

FutureOS ships with an **optional** command-line tool called `future`. It comes with every download.

> **You probably don't need this.** The desktop app already handles everyday use. Reach for the CLI only when you want to script things, automate a task, or work purely in a terminal. **If you're not comfortable with a terminal, you can skip this page.**

---

## Where it is

The tool travels with the app:

| System | Location |
|---|---|
| **macOS** (`.dmg`) | Inside the app: `/Applications/FutureOS.app/Contents/MacOS/future` |
| **Windows** (installer or portable `.zip`) | `future.exe` in the app folder |
| **Linux** (`.deb`) | `future` on PATH |
| **Linux** (portable / CLI-only tarball) | `future` in the extracted folder; use `./future` until it is on PATH |

The CLI ships in **every** download — both the installer and the portable package include it, sitting next to the app.

### Reading the output

Output is meant to be read by a person *and* by an agent driving the CLI. A list states its size
up front (`count: 3`), states an empty result instead of printing nothing (`count: 0`, then why),
and ends with a `help[n]:` block of the concrete commands that continue from there. Data formats
carry the data and nothing else: `--json` is unchanged, and `--format toon` prints the same rows in
[TOON](https://axi.md/) — one declared header, no braces or repeated keys, roughly 40% fewer tokens.

Exit codes separate the two kinds of failure: **2** means the request itself was wrong — an unknown
group or subcommand, or an unsupported flag on a command that validates its flags — with the reason
and the usage line on stderr (`unknown option: --jsno`); **1** means the command ran and failed.

---

## Running it

Open a terminal in the folder that contains the binary, then run it with no arguments for a
one-screen view of what is going on right now — the binary you are running, whether the agent is
up, the default model, how many conversations and scheduled tasks there are, and what to run next:

```bash
future
```

`future --help` lists every group and app instead:

```bash
future --help
```

Every command group works the same way: the group name alone shows its live state
(`future session`, `future task`, `future mcp`), and `<group> --help` shows its reference.

To make it easier to run from anywhere, add its folder to your `PATH`, or set up an alias. For example, on macOS:

```bash
alias future="/Applications/FutureOS.app/Contents/MacOS/future"
```

### Which commands need an agent?

`future run`, session queries and `future tui` need a running agent. Open the desktop app or run `future host` or `future agent` in another terminal first. **The TUI only attaches; it never starts or restarts an agent.** Connections default to per-user local IPC. Use `future doctor` to diagnose connectivity.

Desktop embeds an agent or attaches to a compatible external service. Quitting an embedded owner interrupts CLI/TUI work on that agent, but does not stop an external agent. See the [Desktop Agent guide](../../guide/desktop-agent.md). Interactive `future config`, `future auth login`, `future auth logout`, skill listing and installation also work with the agent stopped.

---

## Command groups

### `init` — first-time setup

```bash
future init
```

Adds missing built-ins without reinstalling skills you removed. See [[Skills]]. On macOS and Linux, also links `future` (and `future-agent` when available) into `~/.future/bin/` and prints a PATH setup hint.

### `config` — configure a model provider, and read/write global settings

```bash
future config
```

Interactively select **FutureOS** or a **custom provider**:

- FutureOS: if a token is already configured, asks whether to sign in again; otherwise starts the device-code login flow.
- Custom: prompts for the provider ID, API protocol, base URL, API key, model ID, context window, and related settings. API key input is not echoed.

Configuration is written to `~/.future/agent/models.json` and `~/.future/agent/auth.json`. If the agent is running, the command writes through its RPC and refreshes the model registry immediately; otherwise the changes take effect the next time the agent starts.

The same group reads and changes the agent's global settings, with no subcommand
needed to stay interactive:

```bash
future config get                                   # effective settings, defaults included
future config get defaultPermissionLevel            # one value, for scripts
future config set defaultPermissionLevel workspace  # change one key
future config set compaction.reserve_tokens 8192
```

`future config get --help` lists every settable key and its accepted values.
Writes are validated first, so a bad value or an unknown key leaves
`settings.json` untouched. Neither direction needs a running agent; a change
applies to the next new session (`defaultModel`, `defaultPermissionLevel`) or the
next agent start (`compaction.*`, `retry.*`, `maxTurns`). See
[Self-inspection](../../guide/self-inspection.md) for the full picture.

### `auth` — sign in and out

```bash
future auth login       # sign in via your browser (device-code flow)
future auth status      # show whether you're signed in
future auth credential  # print the API key + endpoint for shell scripts
future auth logout      # sign out
```

### `account` — your account

```bash
future account profile  # email, user ID, verification status, creation date
future account balance  # credit balance (--json for machine output)
```

Both commands are free. They call the Future platform over the network and need a login (`future auth login`).
The CLI reads the stored API key itself, so no key ever needs to be passed — and
seeing a low balance is information to report, not a reason to create a recharge
order.

### `version` — which build is this

```bash
future version            # same string as `future --version`
future version --json     # version, commit, dirty state, target, profile
```

`--json` reports what the version string cannot: `gitCommit` (the full object
name this binary was built from), `gitDirty`, `buildTarget` and `buildProfile`.
Release and coordinated test/nightly builds carry **no** commit in their version
at all, so this is the only way to check whether the binary you are running is
the commit you are reading.

### `run` — send a one-off prompt and print the answer

```bash
future run "Explain this project"
```

Useful options and forms:

| Form | What it does |
|---|---|
| `--model <model>` | Choose the model. Supports `model:thinking`, e.g. `sonnet:high`. |
| `--thinking <level>` | `default` sends no thinking parameter. Model-dependent levels: `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra`, `persistent`. |
| `--computer-use` | Opt the session into Computer Use. Requires the global switch and an image-capable model; see [[Settings]]. |
| `@<path>` | Include a file's contents in the prompt. |
| `--message-file <path>` | Send the file's contents **as** the message, verbatim: no `<file>` wrapper, nothing trimmed. Mutually exclusive with `@<path>` and a message argument; use it for scripted and agent-to-agent dispatch. |
| `--continue`, `-c` | Continue the most recent session. |
| `--session <id>` | Connect to an existing session by ID. |
| `--fork <entry-id>` | Fork a new session from a specific entry in the current session. |
| `--permission <level>` | `all` (fresh-session default, unrestricted), `workspace` (approval-gated access), or `none` (deny all tool calls). This does not select an OS sandbox; see [[Sandbox]]. |
| `--tools, -t <names>` | Comma-separated tool names to enable (e.g. `read,shell`); `--no-tools` / `--no-builtin-tools` disable them. |
| `--steer` | Interrupt the session's current run; without it, the prompt queues behind a busy run. |
| `--no-wait` | Submit the prompt, print an ack, and exit; retrieve the result later with `future session wait <id>`. |
| `--system-prompt`, `--append-system-prompt` | Replace or extend the system prompt. Both are recorded with the session, so they persist. |
| `--cwd <dir>` | Set the working directory. |
| `--mode json` | Print the answer as JSON instead of text. |
| `--verbose` | Write progress and tool calls to stderr. |
| `--no-title` | Do not name a session this run creates. By default the first answer of a NEW session generates and saves a title; an existing session (`--session`/`--continue`/`--fork`) is never renamed. |
| `--grpc-addr <addr>` | Explicit agent TCP address (default: per-user local IPC; also `FUTURE_AGENT_GRPC_ADDR`). |
| `--no-session` | Don't save this exchange as a session. |

Examples:

```bash
future run --model sonnet:high "Review the changes"
future run @README.md "Summarize this file"
future run --message-file /tmp/prompt.md --session abc123
future run --tools read,shell "Read the README and list files"
```

`@<path>` and `--message-file` are not two spellings of one thing. `@<path>` wraps
the file in a `<file name="…">` block and joins your message text after it — what
a person means when attaching a file in a terminal. `--message-file` sends the
file's bytes as the whole turn, so the other side sees your text and nothing else;
that is what scripted dispatch and agent-to-agent relay need, because the target
conversation (and the title generated from its first turn) otherwise starts at a
file wrapper rather than at the instruction.

Run `future run --help` for every option.

After the first answer of a session `future run` **created**, the run generates and saves a
title: one extra model call (it can take tens of seconds and spend credits) using the same
generator as the desktop app and `future session title`, in the desktop app's `titleLanguage`.
A session attached through `--session`, `--continue` or `--fork` is **never** renamed. If you
rename the conversation, send another turn, or the session starts running again while the title
is being generated, the stale suggestion is discarded rather than written over your name. A
title failure is reported on stderr and ignored — the run still succeeds and the answer is
printed in full. Use `--no-title` to turn the behaviour off.

### `skills` — manage capability packs

```bash
future skills list             # list catalog skills (installed + available)
future skills install <name>   # install a specific skill
future skills install-builtin  # add built-ins with no previous install or uninstall
future skills uninstall <name> # remove an installed skill
future skills update           # upgrade all installed skills
```

### `tools` — list and call tools

```bash
future tools list
future tools describe <name>
future tools call <name> --args '<json>'
future tools call <name> --stdin
future tools call <name> --args '<json>' --output result.png
```

File-path arguments are converted automatically where a tool expects file content.

### `mcp` — configure MCP servers and call their tools

```bash
future mcp list                          # configured servers, and the file they come from
future mcp status                        # start each, shake hands, report tool counts
future mcp add rea --command rea --arg --mcp
future mcp add remote --url https://example.com/mcp --header 'Authorization: Bearer <token>'
future mcp tools rea --query binary      # that server's tools, one line each
future mcp describe rea inspect_go_binary  # one tool's full argument schema
future mcp call rea inspect_go_binary --args '{"path":"/usr/bin/foo"}'
future mcp call rea inspect_go_binary --args '{...}' --out full.json  # write all of it
future mcp serve rea                     # hold one session, take requests on stdin
future mcp remove rea
```

An MCP server is a local process speaking stdio (`"command"`) or a Streamable
HTTP endpoint (`"url"`). Agent sessions call `future mcp` through the `shell`
tool.

An ordinary terminal and an OS-sandboxed FutureOS shell share
`<FUTURE_HOME>/mcp/mcp.json`. `future mcp list --json` reports the same
`configPath` and registered names for all workspaces using that FutureOS home.
The default `FUTURE_HOME` is `~/.future`.

In an OS-sandboxed FutureOS shell, `mcp add` and `mcp remove` use built-in
registration, with no approval prompt or saved user rule. The sandbox can
remove entries registered from a sandbox. An ordinary terminal can remove
any entry and launch entries registered outside the sandbox. Entries
registered from a sandbox show `sandboxManaged: true` in the JSON listing and
launch only inside an active FutureOS OS sandbox for the same FutureOS home.
`mcp add` requires an unused server name.

FutureOS automatically migrates the legacy `<FUTURE_HOME>/mcp.json` and
sandbox registries under `sandbox-mcp/` or `mcp/sandbox/`. Configured
commands, working directories, and other paths carry over as written. When a
sandbox entry and a different user entry share a name, the sandbox entry gets
a new name and the user entry keeps its original name.

An HTTP entry is one URL the client POSTs JSON-RPC messages to; the answer is
either a JSON body or a server-sent-event stream, and the client reads until its
own answer arrives rather than until the stream closes. The session id the server
returns on `initialize` is echoed back on every request and ended with a `DELETE`
when the command is done, and the negotiated revision travels as
`MCP-Protocol-Version`. `--header 'Name: value'` stores credentials in the file
rather than in the environment; only the header *names* are shown by `list`.

`list` answers "what is configured"; `status` answers "is it usable" — it starts
each server, completes the handshake, reports the tool count and timing, and stops
it again, without calling a tool. On failure it appends the server's own stderr
(usually the real explanation: a missing engine, a missing credential), and any
unreachable server makes the command exit 1; `enabled: false` is reported as
`disabled` and does not fail the check.

Every step is bounded because the servers this exists for are large. `tools`
shows one line per tool and pages (`--limit`, default 50; `--offset`
continues). `describe` takes one exact name and prints its full JSON Schema.
`call` prints at most `--max-bytes` (default 64 KB) and tells you to rerun with
`--out <file>` for the rest, so a tool that returns hundreds of megabytes cannot
flood the terminal it was asked from. Add `--timeout <secs>` (default 60) when a
server is slow to start.

There are two budgets with a flag each: `--max-bytes` caps what is **printed**,
`--max-frame-bytes` caps one **read** frame (default 32 MiB, or
`FUTURE_MCP_MAX_FRAME_BYTES`). `--max-bytes` cannot help when a frame does not
fit at all, so the over-cap error names the method being awaited, says which
budget it is, and gives both knobs; many servers also have their own response
budget (REA's is `REA_MCP_MAX_RESPONSE_BYTES`). A mistyped tool name gets the
same "Did you mean" hint from `call` as from `describe`. Both budgets, and
`--timeout`, apply to an HTTP endpoint exactly as they do to a process; a
refused or unreachable request reports the HTTP status and the server's own body.

`call` starts the server on every invocation, which costs nothing for a fast one
and a lot for an engine that loads and analyses the target at launch: a Ghidra
cold start is about four minutes, so five calls cost five of them. `serve` pays it
once:

```bash
printf '%s\n' '{"tool":"open_binary","args":{"path":"/bin/ls"}}' \
              '{"tool":"open_binary","args":{"path":"/bin/cat"}}' \
  | future mcp serve rea
# {"ok":true,"ready":true,"server":"rea","toolCount":207}
# {"ok":true,"isError":false,"result":{...}}
# {"ok":true,"isError":false,"result":{...}}
```

Both directions are newline-delimited JSON: a request is `{"tool":...,"args":{...}}`
and an answer is `{"ok":...,"result"/"error":...}`. The first line is a ready ack
(the handshake is done and the tool count is known), so a caller waits on that
line instead of guessing how long analysis takes. Requests are answered in order,
one at a time: a stateful engine session is not something to drive concurrently.
A request that fails on its own — malformed JSON, no `tool`, a server rejection,
a tool error — only affects itself; the session continues. stderr is left to the
server's own logs, so stdout stays a clean JSON stream. A tool that reports its own error (`isError`) prints its
payload on **stderr** and exits 1, the same way `future tools call` reports a
failed tool — a script or an agent does not have to parse a marker out of stdout
to learn the call did not work.

### `desktop` / `workspace` — the desktop app's own settings and workspaces

```bash
future desktop settings                       # every effective desktop setting
future desktop settings get approvalTier      # one value, for scripts
future desktop settings set approvalTier auto # off | manual | sandbox | auto
future workspace list                         # workspaces, with their conversations
future workspace list --archived              # the archived view
future workspace list --pinned                # the app's pinned section
future workspace add ~/projects/demo --name Demo
future workspace archive ~/projects/demo      # shelve it and its conversations
future workspace restore ws-1a2b3c            # bring it, and what it hid, back
future workspace pin ~/projects/demo          # keep it above the unpinned groups
future workspace unpin ws-1a2b3c              # let it follow recency again
future session archive <session-id>           # shelve one conversation (and its forks)
future session pin <session-id>               # keep a conversation in the pinned section
future session unpin <session-id>             # take it off
future session pinned                         # what is pinned right now
```

These read and write the desktop app's database (`~/.future/app/app.db`), not the
agent's settings document — `future config` owns the latter. No running desktop
is needed: a running app picks the change up the next time it reads the settings.
`future desktop settings --help` lists every settable key, including
`hiddenModels`, `autoUpgradeSkills`, `autoConnectRemote`, `bellOnComplete`,
`titleLanguage`, `skillRecommend` and `autoResumeInterrupted` (the last one is now
inert: the Agent never continues an interrupted run by itself — the next run starts
from a prompt somebody sends). A workspace added
here appears in the app's sidebar (and on a paired phone) once the app publishes
its catalogue; the directory must already exist. `archive`/`restore` are the app's
Archived view at both scopes — a workspace takes the conversations under it, a
session takes its fork tree — and refuse while anything inside is still running.
`pin`/`unpin` move a workspace or a conversation into the app's pinned section
instead, which is an ordering flag rather than a state: no activity stamp is
rewritten, so `unpin` returns the row to the position its own activity earns.
`future session pinned` and `future workspace list --pinned` read that section
back. Note that archiving *clears* the pin — a shelved row would hide behind the
shelf — so `unpin` is not the inverse of `archive`; `restore` is. Pinning an
archived row stores the flag and says the section will not show it until the row
is restored.

### `remote` — paired devices and remote desktops

```bash
future remote status                       # is the remote desktop on, and who is connected
future remote enable | disable             # that switch, from a terminal
future remote devices [list]               # paired devices, and the one in control
future remote devices add                  # mint an invitation (needs a running Desktop)
future remote peers [list]                 # remote desktops THIS machine connects to
```

See [[Phone remote access|Remote]] for pairing, host mode and what each side can
do.

### `task` — scheduled tasks

`future task add` requires `--name`, `--cwd` and one action. Use `--prompt` or `--prompt-file` for an agent task, or `--command` for a shell command. Both run with full permission. Desktop or `future host` executes the task; the CLI only queues it.

```bash
future task add --name "Git status" --command "git status --short" --cwd "$PWD" --manual --timeout 1m
future task run "Git status" --wait --timeout 2m
future task runs "Git status"
```

The first `--timeout` limits command execution. The second limits how long the CLI waits; a wait timeout does not cancel the task. See [[Scheduled tasks|Scheduled-Tasks]] for triggers and a prompt example, or `future task --help` for all options.

### Apps, Computer Use and logs

- `future app list` lists local apps; `future app status` checks the service. See the [Apps guide](../../guide/apps.md).
- `future computer-use status --json` checks the global switch, helper and OS permissions without opting a session in.
- `future logs status` lists log locations. `future logs path --component agent` prints just the agent log path. See [Rust diagnostics](../../guide/logging.md).

### `data` — offline backup and recovery

```bash
future data backup <new-directory>
future data verify <backup-directory>
future data restore <backup-directory> --yes
future data resume
future data rollback
```

Stop Desktop, the agent and other writers first. The backup includes the agent, desktop and optional Fusion databases, managed files and credentials. It excludes `apps/`, `tasks/tasks.db` and external projects. Restore targets the original FutureOS home. After an interrupted restore, choose **either** `resume` to finish **or** `rollback` to undo it. See [Backup and recovery](../../guide/data-backup.md).

### `models` — list, configure and probe models

```bash
future models            # list models from the running agent
future models --json     # machine-readable output
future models refresh    # pull the Future platform catalogue

future models codex status --json
future models opencode status --json
future models agy status --json

future models providers [--json]                    # every provider + model setting
future models provider set <id> --key <key>         # built-in: key / base URL
future models provider set acme --name "Acme" --api openai-completions --base-url https://api.acme.example/v1
future models provider remove acme                  # custom providers only
future models model set acme/acme-large --context-window 128000 --max-tokens 16384 --thinking-levels low,high
future models model remove acme/old-model
future models probe acme/acme-large                 # which thinking levels the endpoint accepts
future models probe acme/acme-large --level high --json
```

The settings commands write exactly what the desktop's Providers page and the
phone's provider editor write, through the same Agent commands, so every client
sees one configuration; they need a running Agent. `probe` measures with the
Agent's own adapters and saves nothing: a refused level is the provider's
answer, while a failed calibration call (no thinking parameter at all) means the
base URL, key or model id is wrong and exits non-zero.

### `agent` — run the agent server

```bash
future agent              # start the agent gRPC server
future agent --help       # agent options: transport override, logging, profiling
future agent --probe-sandbox # one-shot OS sandbox diagnostic; no server startup
FUTURE_HOME=/tmp/futureos-b future agent  # second instance with its own state and IPC endpoint
```

`future agent <args>` runs the agent backend directly with the same arguments
as the standalone `future-agent` binary; `FUTURE_HOME=DIR` makes
the FutureOS home (`~/.future` by default, or `$FUTURE_HOME`) something else
for this instance, so several Agents can run beside each other without sharing
sessions, a lock or a socket (see
[Directory layout](../../guide/directory-layout.md#running-several-isolated-instances-future_home)).
Clients join a specific instance by setting the same `FUTURE_HOME`.

### `tui` / `channel` / `goal` / `host` — run the other components

`future` is the unified entry point for every Rust component — each runs the
same code as its standalone binary (the `future-*` binaries remain build
targets for `cargo build -p <crate>`; the released artifact is `future`):

```bash
future tui                # terminal UI
future channel            # IM channel bridge: Feishu / DingTalk
future goal status        # goal control plane: goals/todos/gates
future host               # foreground host: this machine as a remote desktop
future relay init|serve   # self-hosted, account-free relay for remote control
```

`future host` is the GUI-free way to keep this machine reachable from a phone or
another computer; see [Host mode](../../guide/desktop-host.md) and
[[Phone remote access|Remote]]. `future relay` runs your own NATS relay when you
do not want to use the official one.

### `session` — manage sessions

```bash
future session list
future session set <id> [--parent <id>] [--title <name>] [--cwd <dir>]
                        [--model <id>] [--thinking <level>]
future session info <id> [--json]
future session status <id> [--json]     # live state: permission, sandbox, context, runs
future session transcript --help # filter and window one session's records
future session history --help   # search and read original history
future session compact --help   # request manual context compaction
future session reset <id> [selectors] [--yes]  # delete part of the history in place
future session rename <id> <name>
future session new [--cwd <dir>] [--name <text>]
future session forks <id>                # turns this session can be branched at
future session fork <id> --entry <id>
future session clone <id>
future session title <id> [--apply]      # generate a title (a model call)
future session export <id> [--out <path>]
future session abort <id>                # stop the active run, clear the queue
future session cancel <id> --run <run-id>
future session wait <id> [--run <run-id>] [--timeout <duration>]  # wait for a run and print its answer
future session approvals <id>
future session approve <id> <request-id> [--allow <glob>]
future session reject <id> <request-id>
future session recover <id>              # clear a journal failure so prompts are accepted again
future session delete <id>
future session prune --older-than 3d [--yes]  # delete sessions idle longer than that (preview by default)
```

`session info` reads the persisted journal (what the conversation contains and
what it has cost); `session status` reads the live agent (how the session is
configured *now*: the effective tool permission, the sandbox tier, context
occupancy, loaded context files and skills, active and queued runs, and pending
approvals). Only the second can answer a question about a session whose settings
differ from the global defaults. `session set` writes both groups — the recorded
options (`--model`, `--thinking`, `--cwd`, `--title`, `--parent`,
`--system-prompt`, `--append-system-prompt`) and the live ones (`--tools`,
`--no-tools`, `--no-builtin-tools`, `--permission`, `--sandbox`,
`--context-files`, `--auto-compact`, `--auto-retry`) — and `session status` reads
them back.
`abort`/`cancel`/`approve`/`reject` are the CLI counterpart of the TUI's
`/stop`, `/cancel` and `/approve`, so a run started from a script can also be
stopped from one.

Both system-prompt flags are stored with the session record rather than held
live: the run boundary rebuilds the prompt, so a value written only to the live
loop is gone before a request is sent. `--append-system-prompt` adds text after
the project context and workspace memory; `--system-prompt` replaces the
prompt's opening section (the built-in identity and tool rules), with the
context, memory and append still following it. Either is set at creation with
`future session new`, and an empty value restores the built-in prompt.
`session status` reports both plus whether project context is folded in,
`session status <id> --system-prompt` prints the whole prompt the next run would
send (add `--json` for it as an object), and `session info` reads the recorded
values back.

`future session history search --all --query "<text>"` searches across sessions
instead of one, so "have we ever discussed this" does not require knowing which
session first. It scans the most recently updated `--sessions` sessions (default
50) and reports `scannedSessions` and `truncated`, so a partial scan is visible
rather than silently reported as "never discussed". See
[Self-inspection](../../guide/self-inspection.md).

`future session transcript --session <id>` processes a whole conversation rather
than finding one passage: `--select` picks the slices (user, assistant, thinking,
tool-call, tool-result, session, compaction), `--tool` a single tool, `--input` /
`--output` a tool's arguments versus its result, `--paths` just the file paths
either mentions, and `--cursor` / `--limit` / `--max-bytes` window the output for
paging. `--counts` is the cheap first look at an unfamiliar session. Both
`session info` and `transcript` answer `--json`.

`set` changes those settings on an existing session — only the options you pass are
touched (`--parent ""` detaches). A parent records lineage only: no history is
copied (that is `fork`), and the parent must be an existing session.

A title or cwd set on a session that already has a record is written immediately;
for a session that has never run, it is stored with the session's first run. The
model and thinking level take effect on the running session at once and reach the
session record with the next run (they are part of the run snapshot). `future run`
only applies a cwd of its own when `--cwd` is passed, or when it creates the
session (a new session starts in the caller's directory); attaching to an existing
session with `--session`/`--continue` leaves the cwd set here as it is.

`session reset` is the destructive counterpart of `session compact`. Compaction
can only *project* history: it is required to keep every user original, so a
session whose user turns alone exceed its ceiling reports `context compaction
budget exceeded` and cannot recover on its own. `future session reset <id>`
deletes what you name instead — whole turns (`--all`, `--keep-first N`,
`--keep-last N`) and, inside what it keeps, entry kinds (`--drop thinking`,
`tool-calls`, `tool-results`, `attachments`, `compaction`; a user turn is one user
message plus everything up to the next, the boundary `session forks` shows). It is
a dry run unless you pass `--yes`, an active run or compaction is refused rather
than interrupted, the session record (id, name, cwd, model, prompts, permissions)
is never touched, and applying writes a lossless JSON backup of the complete
pre-reset history first — printed path included, at
`~/.future/agent/session-backups/<session-id>-<timestamp>.json` — so a wrong call
is recoverable and a future restore has an input.

Session data is stored in the agent's SQLite database, `~/.future/agent/agent.db`.
The `~/.future/agent/sessions/` directory is retained only as a legacy JSONL import
source.

### `doctor` — environment diagnostics

```bash
future doctor
```

Checks login status, component installation, agent connectivity, OS sandbox availability, configuration, providers/models, sessions, and skills in one pass.

---

## Tips

- **macOS blocked it?** Verify the download/signature first. Trusted unsigned test builds have separate first-launch instructions; see [[FAQ]].
- **Connection failed?** Run `future doctor`; check Agent startup/compatibility/instance-lock errors and matching user/IPC environment. Open the desktop or start `future agent` if needed.

---

## See also

- [[Install FutureOS|Installation]] — where the tool ships.
- [[Skills]] — the same skills, managed from the app.
- [[FAQ]] — common issues.
- [Host mode](../../guide/desktop-host.md), [self-hosted relay](../../guide/self-hosted-relay.md), [scheduled tasks](../../architecture/tasks.md) and [data and storage](../../architecture/sqlite-migration.md) — the guides behind `future host`, `future relay`, `future task` and `future data`.
