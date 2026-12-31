//! Help text — verbatim port of `cli/src/help.ts` (`printHelp`) plus the
//! per-group help strings inlined in `cli/src/index.ts`. Bytes must match the
//! TypeScript CLI exactly (golden-tested in P4).

/// `printHelp()` from cli/src/help.ts.
pub const MAIN_HELP: &str = r#"Future OS CLI — agent gateway for the Future Agent gRPC server (per-user local IPC by default).

Usage:
  future <group> <command> [options] [args...]

Groups:
  init      Install built-in skills and initialize local commands
  config    Configure a model provider, and read/write global settings
  desktop   Read and change the desktop app's settings
  workspace List, add, and archive the desktop app's workspaces
  app       Local apps: HTML/JS with an optional TypeScript backend
  remote    Manage the devices paired to this machine's remote desktop
  auth      Authentication & API key management
  account   Platform account info
  run       Send a prompt to the agent (one-shot, non-interactive)
  skills    Install & manage agent skills
  fusion    Inspect multi-model discussions attached to Agent runs
  task      Manage scheduled tasks (reusable prompt + trigger + runs)
  tools     List, describe, and call platform & browser tools
  mcp       Configure MCP servers and call their tools
  models    List or refresh available AI models from the agent
  session   List, inspect, update, rename, and delete agent sessions
  data      Offline history backup, verification and recovery
  logs      Locate Rust component diagnostic files
  doctor    Environment diagnostic
  version   Print the build identity (version, commit, target)

Apps (run the FutureOS components — same as their standalone binaries):
  agent     Start the agent gRPC server (future-agent)
  tui       Launch the terminal UI (future-tui)
  channel   Start the IM channel bridge (future-channel)
  goal      Goal control plane: goals/todos/gates (future-goal)
  host      Foreground host: this machine as a remote desktop for your devices
  relay     Self-hosted, account-free NATS relay for remote control

Quick start:
  future                                     State at a glance: agent, model, sessions, tasks
  future init                                Initialize Future OS
  future config                              Configure a model provider
  future auth login                          Sign in to the Future platform
  future host                                Start the foreground host
  future agent                               Start the agent server
  future tui                                 Launch the terminal UI
  future run "Explain this project"          One-shot agent prompt
  future run @README.md "Summarize this"     Include files in prompt
  future skills install-builtin              Install all built-in skills
  future logs status                         Locate component logs
  future doctor                              Check everything is working

Run 'future <group> --help' for per-group details.
  future host --help         Foreground host, login and pairing
  future init --help         Initialization behavior
  future config --help       Interactive model-provider setup
  future computer-use --help Screen and mouse/keyboard control helper
  future desktop --help      Desktop app settings
  future workspace --help    Desktop app workspaces (list/add/archive/restore)
  future app --help          Local apps (list/new/check/open/api/pin/serve)
  future remote --help       Paired remote devices (list/remove/use)
  future fusion --help       Inspect multi-model discussions
  future run --help          All run options (model, fork, thinking, tools, etc.)
  future auth --help         Auth subcommands
  future account --help      Account subcommands
  future skills --help       Skills subcommands
  future fusion --help                      Inspect Fusion discussions
  future task --help         Scheduled-task management (list/show/add/run/runs)
  future tools --help        Tool subcommands
  future mcp --help          MCP server and tool subcommands
  future models --help       Model listing and catalogue-refresh options
  future session --help      Session management options
  future agent --help        Agent server options (gRPC addr, logging, profiling)
  future relay --help        Self-hosted relay (init/serve)
  future tui --help          TUI options (print mode, list models, etc.)
  future goal --help         Goal control plane commands
  future version --json      Build identity: version, commit, target
  future --version           Print version and exit"#;

/// Hide experimental entry points in release help without removing commands.
pub fn main_help() -> std::borrow::Cow<'static, str> {
    if crate::version::is_release(crate::version::VERSION) {
        MAIN_HELP
            .lines()
            .filter(|line| !line.starts_with("  fusion ") && !line.starts_with("  future fusion "))
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    } else {
        MAIN_HELP.into()
    }
}

/// `future init --help` output (index.ts).
pub const INIT_HELP: &str = r#"future init — initialize Future OS

Usage:
  future init
  future init --restart-agent

Installs all built-in skills. On macOS and Linux, also links future and, when
available, its sibling future-agent into ~/.future/bin/ and prints a PATH setup hint.
With --restart-agent, replaces a running local Agent whose version does not match
this CLI with a fresh one from this executable, so existing sessions work again."#;

/// `future doctor --help` output. Doctor had none: `future doctor --help` ran a
/// full environment diagnostic instead of printing anything.
pub const DOCTOR_HELP: &str = r#"future doctor — check this machine's environment

Usage:
  future doctor

Runs the environment checks and prints one block per check: the agent endpoint,
the model providers, the sandbox, the disk and the local directories. It reads
and diagnoses; it does not repair anything.

Exit codes:
  0  every check passed or only warned
  1  the diagnostic itself could not run
  (a warn is not a failure; read the blocks, not just the exit code)"#;

/// `future config --help` output.
pub const CONFIG_HELP: &str = r#"future config — configure a model provider, or read/write global settings

Usage:
  future config                       Interactive model-provider setup
  future config get [<key>] [--json]  Show the effective agent settings
  future config set <key> <value>     Change one setting
  future config get --help            All settings keys and their defaults

Subcommands:
  get       With no key, prints the settings file path and every effective
            setting value (defaults included). With a key, prints that value
            alone; --json prints it typed, or the whole document.
  set       Writes one key into ~/.future/agent/settings.json, creating the
            file if needed. Other keys, and any key this build does not know
            about, are left untouched.

Interactive setup (no subcommand):
  FutureOS  Reuse the device-code login flow. If a token is already configured,
            asks before replacing it.
  Custom    Prompt for provider ID, API protocol, base URL and API key, then
            keep, edit, delete or add models with their own token limits, image
            support and per-1M-token prices; then update
            ~/.future/agent/models.json and ~/.future/agent/auth.json.

API keys are read without terminal echo. If Future Agent is running, custom
provider changes take effect immediately; otherwise they apply on its next start.
Settings reads and writes never need the Agent: settings are read from disk when
they are used, so a `set` applies to the next new session (or the next Agent
start, for the compaction and retry policy).

Settable keys (the dotted names are the exact keys in settings.json):
  compaction.enabled                  true|false  Auto-compaction on/off
  compaction.reserve_tokens           integer     Context reserved for the reply
  compaction.keep_recent_tokens       integer     Recent tokens kept verbatim
  computerUse.enabled                 true|false  Computer Use (default false)
  retry.enabled                       true|false  Automatic retry on/off
  retry.max_retries                   integer     Retries per request
  retry.base_delay_ms                 integer     Base backoff delay (ms)
  retry.provider.max_retry_delay_ms   integer     Provider-level retry cap (ms)
  maxTurns                            integer     Model+tool turns per prompt (0 = unlimited)
  defaultPermissionLevel              all|workspace|none
  defaultModel                        model id    Global default model ("provider/id"; "" = none)"#;

/// `future config get --help` output.
///
/// This is the canonical list of settable keys: `CONFIG_HELP` and
/// `CONFIG_SET_HELP` both point readers here ("Run `future config get --help`
/// for the settable keys"), so it has to carry them. `config_keys_are_documented`
/// pins that every key the command accepts appears here.
pub const CONFIG_GET_HELP: &str = r#"future config get — show the effective agent settings

Usage:
  future config get [<key>] [--json]

With no key, prints the settings file path and every effective value, including
the defaults for keys the file omits. With a key, prints that value alone, which
makes it usable in a script. --json prints the value typed (or, with no key, the
whole effective document as JSON).

Reads ~/.future/agent/settings.json and never writes it, so it works with the
Agent stopped. It does not read auth.json: credentials are never part of the
settings document.

Settable keys (the dotted names are the exact keys in settings.json, which nests
snake_case inside the camelCase top level):
  compaction.enabled                  true|false  Auto-compaction on/off
  compaction.reserve_tokens           integer     Context reserved for the reply
  compaction.keep_recent_tokens       integer     Recent tokens kept verbatim
  computerUse.enabled                 true|false  Computer Use (default false)
  retry.enabled                       true|false  Automatic retry on/off
  retry.max_retries                   integer     Retries per request
  retry.base_delay_ms                 integer     Base backoff delay (ms)
  retry.provider.max_retry_delay_ms   integer     Provider-level retry cap (ms)
  maxTurns                            integer     Model+tool turns per prompt (0 = unlimited)
  defaultPermissionLevel              all|workspace|none
  defaultModel                        model id    Global default model ("provider/id"; "" = none)

When a change takes effect:
  defaultModel, defaultPermissionLevel   the next new session
  compaction.*, retry.*, maxTurns        the next Agent start

Change a value with `future config set <key> <value>`."#;

/// `future config set --help` output.
pub const CONFIG_SET_HELP: &str = r#"future config set — change one global agent setting

Usage:
  future config set <key> <value> [--json]

Writes one key into ~/.future/agent/settings.json (created if missing) and
prints the new value. Other keys are preserved, including keys this build does
not know about, and the file keeps the Agent's own formatting.

Run `future config get --help` for the settable keys, their accepted values and
their defaults.

Values are validated before the file is touched, and an invalid value or an
unknown key leaves the file exactly as it was.

When a change takes effect:
  defaultModel, defaultPermissionLevel   the next new session
  compaction.*, retry.*, maxTurns        the next Agent start

No Agent is required; a running one is unaffected, since these settings are read
from disk when they are used."#;

/// `future desktop --help` output.
pub const DESKTOP_HELP: &str = r#"future desktop — read and change the desktop app's settings

Usage:
  future desktop settings [<key>] [--json]   Show the effective settings
  future desktop settings get [<key>] [--json]
  future desktop settings set <key> <value>

The desktop app keeps its own preferences in an `app_settings` table in
~/.future/app/app.db. They are separate from the agent settings document that
`future config` writes, and from models/providers/auth, which the app and the
agent share.

With no key, prints the database path and every effective value (defaults
included). A database the desktop app has never written reports the defaults and
is not created. With a key, prints that value alone, which makes it usable in a
script; --json prints it typed, or the whole document.

No running desktop app is required. A running one picks the change up the next
time it reads the settings.

Settable keys (camelCase, as the desktop API spells them):
  approvalTier            off|manual|sandbox|auto  Approval tier for file access and shell
  hiddenModels            list               Model ids hidden from the model picker
  enabledModels           list               Platform models enabled beyond the recommended set
  modelPickerGuideSeen    true|false         New-account model-picker hint acknowledged
  modelPickerNoticeSeen   true|false         Hidden-models upgrade notice acknowledged
  autoUpgradeSkills       true|false         Upgrade installed skills on app open
  autoConnectRemote       true|false         Keep the remote desktop on after a restart
  skillGuideDismissed     true|false         Skills onboarding banner dismissed
  skillIntroDismissed     true|false         Skills intro bubble acknowledged
  archiveGuideSeen        true|false         First-archive guide shown
  archiveRunLogCleanup    true|false         Clear Shell output and replay when archiving
  archiveRunLogNoticeSeen true|false         Archive run-log cleanup notice acknowledged
  autoArchiveEnabled      true|false         Archive idle conversations automatically
  autoArchiveIdleDays     1-365              Idle days before automatic archiving
  bellOnComplete          true|false         Bell when a run finishes
  autoTitleFirstTurn      true|false         Generate a title after the first answer
  titleLanguage           en|zh              Language used for generated titles
  communityEdition        true|false         Use the community-edition UI
  skillRecommend          true|false         Recommend one uninstalled skill
  choiceCards             true|false         Let replies close with a card of options
  appsEnabled           true|false         Turn on local apps (on by default)
  telemetryEnabled        true|false         Send privacy-minimal usage statistics and crash reports

A list value is a JSON array or a comma-separated list; an empty value clears it."#;

/// `future workspace --help` output.
pub const WORKSPACE_HELP: &str = r#"future workspace — manage the desktop app's workspaces

Usage:
  future workspace list [--archived | --pinned | --all] [--json]
                                                   List the user's workspaces
  future workspace add <path> [--name <name>] [--json]
                                                   Add a directory as a workspace
  future workspace archive <path|id|name> [--json]
                                                   Shelve a workspace and its conversations
  future workspace restore <path|id|name> [--json]
                                                   Bring a shelved workspace back
  future workspace pin <path|id|name> [--json]
                                                   Keep a workspace in the pinned section
  future workspace unpin <path|id|name> [--json]
                                                   Take it off the pinned section

A workspace is a directory on this machine that workspace conversations are
filed under. The records live in the desktop app's own database
(~/.future/app/app.db) — the same store the app's new-conversation dialog and a
paired phone write — so a workspace added here appears in the desktop app's
sidebar and on the phone once the app publishes its catalogue. No running
desktop app is required for the write.

The directory must already exist: a workspace points at a directory, it does not
create one. Adding a path that already has a workspace reopens that workspace
instead of creating a second one for the same directory, however the path is
spelled (~, a symlinked path, a trailing separator) — one directory is always
one workspace.

Archiving moves a workspace to the app's Archived view: it leaves the sidebar
and the pickers, and the conversations filed under it go with it. Restoring
brings back exactly what archiving hid. `future workspace archive --help` has
the rules in full; in short, a conversation that is still running refuses to be
shelved, and archiving clears the pin.

Pinning is the other direction: it lifts a workspace above the unpinned groups
in the sidebar, where it stays instead of following the recency order. It is an
ordering flag rather than a state, so `future workspace unpin` returns the
workspace to the position its own activity earns. `future workspace pin --help`
has the rules in full.

Workspaces also appear on their own: `future session set <id> --cwd <dir>` files
that conversation under the directory's workspace, and the desktop app does the
same whenever a cwd changes. `future workspace list` is then the place to see
where conversations are filed — active ones by default, `--archived` for the
archived view, `--pinned` for the app's pinned section and `--all` for every
row, marked.

Examples:
  future workspace list
  future workspace add ~/projects/demo
  future workspace add /srv/app --name "Service"
  future workspace archive ~/projects/demo
  future workspace restore ws-1a2b3c
  future workspace pin demo

With --json, list prints an array of workspace records; add prints the record it
created or reopened, with "created" saying which; archive and restore print the
record with "archived" saying which shelf it is on now, plus the database the
write landed in; pin and unpin print it with "pinned" and "inPinnedSection"
saying whether the flag is set and whether the pinned section shows it."#;

/// `future desktop settings get --help` output.
pub const DESKTOP_GET_HELP: &str = r#"future desktop settings get — show the desktop app's effective settings

Usage:
  future desktop settings [<key>] [--json]
  future desktop settings get [<key>] [--json]

With no key, prints the database path (default ~/.future/app/app.db) and every
effective value, including the defaults for keys never written. With a key,
prints that value alone, which makes it usable in a script. --json prints the
value typed (or, with no key, the whole effective document as JSON).

Reads only: a database the desktop app has never written reports the defaults
rather than creating one. Credentials are never part of this document."#;

/// `future desktop settings set --help` output.
pub const DESKTOP_SET_HELP: &str = r#"future desktop settings set — change one desktop app setting

Usage:
  future desktop settings set <key> <value> [--json]

Writes one key into ~/.future/app/app.db (created if missing) and prints the new
value. Other keys are preserved. Values are validated before the database is
touched, so an invalid value or an unknown key leaves it exactly as it was.

Run `future desktop --help` for the settable keys, their accepted values and
their defaults.

The running desktop app is unaffected until it next reads the settings; a change
made in the app's own Settings screen applies immediately."#;

/// `future remote --help` output.
pub const REMOTE_HELP: &str = r#"future remote — manage the devices paired to this machine's remote desktop

Usage:
  future remote status [--json]                      Whether the remote desktop is on, and who is connected
  future remote enable [--json]                      Turn it on now (no restart), and keep it on
  future remote disable [--json]                     Turn it off now (no restart), and keep it off
  future remote devices [list] [--json]              Every paired device, and the one in control
  future remote devices add [--json]                 Pair a new device: print its invitation
  future remote devices remove <id|#> [--yes]        Unpair one device; the others stay paired
  future remote devices remove --all [--yes]         Unpair every device
  future remote devices use <id|#>                   Make a paired device the one in control
  future remote peers [list] [--json]                Remote desktops THIS machine connects to
  future remote peers add <invitation>               Pair with one by pasting its link
  future remote peers connect|disconnect <id|#>      Take one up or down now
  future remote peers takeover <id|#>                Take one back from the device driving it
  future remote peers remove <id|#> [--yes]          Unpair it

status answers two different questions and keeps them apart: whether this
machine is serving its devices right now (runtime state, which only a running
Desktop knows), and the stored autoConnectRemote switch that decides whether it
serves again after a restart. Run `future remote status --help` for its fields,
its --json document and its exit codes.

enable and disable are that switch, from a terminal: they take effect at once
when a Desktop is running (the window, or `future host`) and are stored for
the next launch either way, so neither needs a restart.

Every action takes --json and prints the same document `future remote devices
--json` prints (except `add`, which prints the invitation: pairId, link,
expiresAt).

A device is a phone or another computer that paired with this machine's remote
desktop — the Remote page in the window, or future host. The list reads the
pairing book the Desktop itself reads (~/.future/remote_pairings.json), and use
writes it, so neither needs a running Desktop; a self-hosted relay needs no
account either.

None of this needs a Future OS account except where the platform is the issuer:
`list`, `remove` and `use` act on the book, so they work signed out (and say
that nothing connects until you either run `future auth login` or serve through
a self-hosted relay). `add` and `enable` do need one, because the platform mints
the invitation and the credential; both are refused up front with that command
named, instead of failing later inside the Desktop.

add, remove and use are the exceptions to "the book is enough", because the
Desktop is what actually serves a device. An invitation is only usable while the
bridge for that pairing is connected, and a removal only takes effect *now* if
that bridge is stopped — so both ask the running Desktop (the window, or future
host) and carry its answer back. use asks it too: control is an in-memory
pointer in that process, so handing the machine over is what makes the choice
take effect before the next restart. With no Desktop running, remove and use edit
the book itself, which is what the next start reads. Nothing pairs a device by
itself: `add` is the only command that mints an invitation, so a machine with an
empty book stays unmatched until somebody runs it.

Self-hosted relays work the same way, and a machine may hold an official device
and a self-hosted one at the same time: `list` names each device's endpoint, and
`remove` sends it to the issuer that knows it — the platform API, or the relay's
own room. A relay with a private CA needs no extra flag here: name it with
FUTURE_RELAY_CA and it is applied to that relay's requests. Nothing is
remembered between runs — a self-hosted relay is chosen per launch with
`--relay`, and a launch without it uses the Future platform.

remove revokes the device where it was minted before dropping it locally. A
platform revoke that cannot be delivered now is queued and retried by the next
Desktop that runs; a relay has no account to queue against, so an undeliverable
room deletion is reported and the room expires on its own.

use writes the same pointer the window's "Let this control" writes, and with a
Desktop running it moves the controller at once: the Desktop is asked to hand the
machine over, which publishes the new controller, stands the previous one down
and persists the same choice. A device this Desktop has no bridge for cannot be
handed the machine (there is no channel to send it commands), and with the switch
off nobody is being served — in both cases the pointer is recorded and applies when
the Desktop next starts serving. A device whose bridge is up but whose client is
closed is handed the machine too, and the answer says that nothing will command it
until that device reconnects.

Run `future remote devices --help` for the ids remove and use accept."#;

/// The one-line usage every `future remote` argument error repeats.
pub const REMOTE_USAGE: &str = r#"Usage:
  future remote status [--json]
  future remote enable [--json]
  future remote disable [--json]
  future remote devices [list] [--json]
  future remote devices add [--json]
  future remote devices remove <id|#> [--yes] [--json]
  future remote devices remove --all [--yes] [--json]
  future remote devices use <id|#> [--json]
  future remote peers [list] [--json]
  future remote peers add <invitation> [--json]
  future remote peers connect <id|#> [--json]
  future remote peers disconnect <id|#> [--json]
  future remote peers takeover <id|#> [--json]
  future remote peers rename <id|#> <name> [--json]
  future remote peers remove <id|#> [--yes] [--json]"#;

/// `future remote status --help` output.
pub const REMOTE_STATUS_HELP: &str = r#"future remote status — is the remote desktop on, and who is connected

Usage:
  future remote status [--json]

Two facts, printed separately because they are different facts:

  Remote desktop      Whether this machine is serving its devices right now.
                      Only a running Desktop (the window, or `future host`)
                      can answer; with none running this reads "off — no
                      Desktop is running for this machine".
  Saved switch        autoConnectRemote, the same value the window's Remote page
                      stores. It decides whether the machine serves again at the
                      next launch.

The Devices block lists every paired device: whether it is in control, whether
its bridge is connected (only a running Desktop knows that), the device's own
name when it declared one, and where it was minted (the Future platform, or a
self-hosted relay).

--json prints one object:
  desktopRunning             a Desktop owns this data directory (window or host)
  state                      off | unknown | on | connecting | serving | degraded |
                             failed | revoked — the word to test in a script
  phase                      the Desktop's own phase, or null when it did not answer
  serving                    the machine is trying to serve (connecting, ready,
                             reconnecting or refreshing)
  reachable                  phase is ready: a device can connect right now
  reason                     why it is not serving (network, credential_expired, …)
  recovery                   a retry in progress: attempt, maxAttempts, nextRetryAt
  switch.autoConnectRemote   the stored switch
  signedIn                   this machine has an account (or a relay) to serve with
  agentAvailable             this machine's Agent, or null when unknown
  transport                  where it connects, with any credential in the URL removed
  active                     the device in control, or null
  devicesTotal, devices      every paired device: pairId, control, connected
                             (the bridge), present (the client is actually
                             there), phase, endpoint (platform | relay),
                             relayUrl, client
  warningCode                a non-fatal local problem (e.g. the web listener)
  invitationExpiresAt        when an unscanned invitation lapses; the code itself
                             is never printed by this command
  credentialExpiresAt        when the relay grant behind the bridge lapses; the
                             credential renews a few minutes earlier, so a value
                             in the past means the bridge is unauthorized and
                             can only come back through a new one
  build                      the build the ANSWERING Desktop is running:
                             gitCommit, gitCommitShort, gitDirty, buildTarget,
                             buildProfile. null when that Desktop predates the
                             field. It is the process's own compile-time identity,
                             not this terminal's and not the file on disk

Use `build` to decide whether a restart is even needed. A binary replaced on disk
keeps its old code until its process restarts, and `future version` describes the
file you ran — not the Desktop that is serving:

  future remote status --json | jq -r '.build.gitCommitShort'
  git -C /path/to/future-os rev-parse --short origin/dev-huichen

Different commits mean the running Desktop is behind the checkout you updated:
restart it (the window, or `future host`) and read this again. The same commit
means the code is current and the problem is elsewhere. `null` means the Desktop
answered from a build that predates this field, so restart it before trusting
anything it reports.

Exit codes:
  0  the status was read — including "off", "failed" and "revoked": a machine
     that is off answered the question.
  1  it was not read: a Desktop that owns this directory did not answer (an
     older build, or one that died mid-request), or the settings store could not
     be read. --json still prints the document — state "unknown", plus the half
     read from disk — so a script gets a document either way.

Test `state`, not the exit code:
  future remote status --json | jq -e '.state == "serving"'"#;

/// `future remote enable --help` output.
pub const REMOTE_ENABLE_HELP: &str = r#"future remote enable — turn the remote desktop on, now

Usage:
  future remote enable [--json]

Turns on the same switch the window's Remote page has, and stores it: the
machine keeps serving its paired devices at the next launch.

With a Desktop running (the window, or `future host`) it takes effect
immediately — the request goes to that process, which starts the bridge, so
nothing has to be restarted. With none running there is no bridge to start: the
switch is stored, the command says so, and it exits 1 because the machine is not
serving yet.

Enabling does not pair anything. A machine with no device comes up on and empty,
which is a valid state; pair the first one with `future remote devices add`.

--json prints the same document `future remote status --json` prints.

Exit codes:
  0  the machine is serving (or connecting, or retrying)
  1  it is not: no Desktop was running to start it, the running Desktop did not
     answer, or the start came up failed or revoked. The report says which, and
     whether the switch was stored anyway."#;

/// `future remote disable --help` output.
pub const REMOTE_DISABLE_HELP: &str = r#"future remote disable — turn the remote desktop off, now

Usage:
  future remote disable [--json]

Turns off the same switch the window's Remote page has, and stores it: the
machine does not serve again at the next launch.

With a Desktop running it takes effect immediately — the bridge is stopped, and a
connected device is told the machine went away, so nothing has to be restarted. A
host entry keeps running (it is the machine's control endpoint) and waits to
be enabled again. With none running there is nothing to stop: the switch is
stored, and that is the whole answer.

Paired devices are kept. Disabling serves nobody; it does not unpair anything —
`future remote devices remove` does that.

--json prints the same document `future remote status --json` prints.

Exit code:
  0  the remote desktop is off"#;

/// `future remote devices add --help` output.
pub const REMOTE_ADD_HELP: &str = r#"future remote devices add — pair a new device

Usage:
  future remote devices add [--json]

Prints a single-use invitation: a QR code (when the terminal is wide enough), the
complete `futureos://remote/pair` link, and when it expires. In the app, choose
Add device and scan it, or paste the complete link. The same invitation is also
on the Remote page while it lasts.

The invitation is minted by the running Desktop, which is the only process that
can serve the new device, so this needs one: a window, or future host. With
none running, the answer is "start the Desktop" — this is the one command that
pairs a machine, and it is also how a book emptied by `remove --all` gets a first
device back.

The invitation is whatever the Desktop is configured to mint: an official
`v=2` link, or a self-hosted relay's `v=3` one. Relay mode needs no FutureOS
account, and neither does this command — it only asks the Desktop.

An invitation is only usable while the Desktop serves, so with the remote desktop
switch off this refuses instead of minting one, and says to run
`future remote enable` (which starts serving at once when a Desktop is running).

Existing devices stay paired: this adds beside them. `remove --all` followed by
`add` is what replaces the pairing on a machine whose phone is being retired.

--json prints pairId, link and expiresAt for a script to render or forward.

When the invitation cannot be minted (the platform's device cap, a refused
credential, no sign-in) the reason is printed and the exit code is 1."#;

/// `future remote devices list --help` output.
pub const REMOTE_LIST_HELP: &str = r#"future remote devices list — every device paired to this machine

Usage:
  future remote devices [list] [--json]

Prints a row per entry in the pairing file: its pair id, who the stored pointer
puts in control, what the entry actually is, and where it was minted (the Future
platform, or a self-hosted relay's URL). The `pair_` prefix and the letter case
of an id are decoration; remove and use accept either.

The CONTROL column is the stored pointer, exactly as before. The STATE column is
what the pairing file alone can prove, and it is annotation only — it neither
removes a row nor changes who is in control:

  paired              a peer key is pinned, so the device can connect
  unclaimed           an invitation no phone has scanned yet: nothing is paired
                      behind it until one does, and it stops being usable at the
                      deadline in the row
  unclaimed, expired  an invitation no phone ever claimed, past its deadline: it
                      can be neither claimed nor connected. Nothing will ever
                      happen behind it — `remove` is what clears it
  legacy              a credential from before the v2 handshake, which cannot
                      connect on this version — unpair it and pair the device
                      again

The headline gives the total and one count per state, so a row that cannot serve
is never folded into a number that implies it can.

The `expiresAt` in a pairing is the *invitation's* deadline, not the pairing's: a
device that claimed its invitation keeps working after that instant, because only
the claim path checks it. That is why a `paired` row can carry a deadline in the
past.

With one device there is no arbitration: it is in control. With several, the
device that last claimed the machine is; the others stay paired in standby and
cannot command it.

--json prints one object: desktopRunning, active (the stored controlling pair id,
or null), and devices[] with pairId, desktopId, control (active|standby, unchanged
in meaning), state (paired|unclaimed|unclaimed_expired|legacy),
invitationExpiresAt, endpoint and relayUrl. Credentials are never part of it. A
reader written before `state` existed sees exactly the document it saw before.

Live connection state — who is connected at this moment, and the name a device
gave itself — is known only to a running Desktop: it is not in the pairing book.

The list says what is knowable without asking the Desktop: not serving because the
remote desktop switch is off — in which case it names `future remote enable`, the
command that turns it back on — nothing serving because no Desktop is running, or a
Desktop holding this data directory. Whether that Desktop is actually serving is
runtime state only it can answer: `future remote status` asks it."#;

/// `future remote devices remove --help` output.
pub const REMOTE_REMOVE_HELP: &str = r#"future remote devices remove — unpair one device, leaving the others paired

Usage:
  future remote devices remove <id|#> [--yes] [--json]
  future remote devices remove --all [--yes] [--json]

<id|#> is a pair id (the `pair_` prefix and letter case may be omitted, and a
unique prefix is enough) or the row number `future remote devices` prints.

--all removes every device at once — the "replace this machine's pairing" flow.
It takes no device argument; pair the first one back with `future remote devices
add`.

Asks for confirmation from the terminal unless --yes is given, and refuses to
read an answer from a redirected stdin: a prompt nobody saw must not become
"yes". One key answers — `y` or `Y` unpairs, `n`, `N`, Enter or Esc cancels —
so nothing has to be followed by Enter.

The device is revoked before the local slot is dropped — at the Future platform,
or by deleting its room at the relay that minted it. A running Desktop is asked to
do it first, which is the only way it stops being served *now*: the phone holds a
bearer credential that stays valid until it lapses, so editing the book alone
leaves the old bridge reading and answering it for minutes. With no Desktop
running (or one too old to know the request) the book is edited here, and the
device is served until its next credential refresh.
A revoke that cannot be delivered is queued in remote_pending_revokes.json for
the next Desktop to retry; the local removal still happens, because that is what
decides access to this machine.

Removing the device in control leaves nobody in control (with one device left,
that one controls anyway). Removing the last device removes the pairing file.

--json prints the resulting device document, like `future remote devices --json`."#;

/// `future remote devices use --help` output.
pub const REMOTE_USE_HELP: &str = r#"future remote devices use — choose the device that drives this machine

Usage:
  future remote devices use <id|#> [--json]

Writes the controlling device into the pairing book: the same pointer the
window's "Let this control" writes and the runtime restores at start. Control
moves the way an explicit takeover moves it, so the previous controller is no
longer allowed to command this machine.

With a Desktop running (the window, or future host) it also asks that Desktop
to hand the machine over now, which is what makes the change immediate: control is
an in-memory pointer there, and only a takeover — the same one a phone performs —
moves it. Publishing the new controller and standing the previous one down is the
Desktop's own work, so a device this Desktop has no bridge for cannot be handed the
machine; the choice is still recorded, and the command says it applies when the
Desktop next starts serving. Nothing needs a restart otherwise.

Two notes can follow, on stderr, and neither means the choice was lost:

  - the device is not connected right now — the pointer moved, and nothing will
    command this machine until that device reconnects (the previous controller is
    in standby);
  - the running Desktop did not hand the machine over (no bridge for that device,
    or a build that predates the request) — the choice is recorded, applies at the
    next start, and the exit code is 1.

--json prints the resulting device document, like `future remote devices --json`."#;

/// `future task --help` output.
/// `future remote peers --help` output.
///
/// The client role, next to [`REMOTE_HELP`]'s host role. The two are one word
/// apart in the running product and mean opposite things ("who drives me" vs
/// "who do I drive"), so the help says which one this is before anything else.
pub const REMOTE_PEERS_HELP: &str = r#"future remote peers - the remote desktops this machine connects to

Usage:
  future remote peers [list] [--json]                 Every remote desktop this machine drives
  future remote peers add <invitation> [--json]       Pair with one: paste its invitation link
  future remote peers connect <id|#> [--json]         Connect to one now
  future remote peers disconnect <id|#> [--json]      Drop the connection, keep the pairing
  future remote peers takeover <id|#> [--json]        Take it back from the device driving it
  future remote peers rename <id|#> <name> [--json]   Name it here (--clear goes back to the id)
  future remote peers remove <id|#> [--yes] [--json]  Unpair it: stop connecting, revoke

This is the client role, the mirror of `future remote devices`. Devices are the
phones and computers allowed to drive THIS machine; peers are the machines this
one drives. The two pairings are independent: they have their own credentials,
their own runtimes, and their own files (~/.future/remote_peers.json here,
~/.future/remote_pairings.json there).

A paired desktop is driven by one device at a time. The others stay connected
and stand by: they answer, they cannot read or command. `list` says so in its
STATE column, and `takeover` is how a standby machine becomes the one driving.

add is the only action that runs here instead of in the Desktop: pairing is a
one-time claim against the platform plus a handshake with the other machine, so
it needs nothing running on this one. On the other machine open Remote, take the
invitation it offers for connecting another computer, and paste the whole link
here. The pairing is stored and this command connects once, so the answer is
whether it works rather than whether it was written down. A running Desktop then
keeps it connected; with none running it connects the next time one starts (the
window - a host serves devices but does not drive other desktops).

Everything else reads the book, and connect, disconnect, takeover and remove also
ask the running Desktop, because a live connection, this machine's control state
and the user's own "disconnected" mark live in that process and nowhere on disk.
With no Desktop running:

  - list still shows what is paired, with no connection state to report;
  - rename still works: the name is this machine's private label for that host,
    never sent anywhere, and the Desktop reads it from the same file;
  - connect, disconnect and takeover have nothing to act on, and say so;
  - remove unpairs here and revokes where it can reach the platform, so nothing
    on this machine connects to it again.

The id is the other machine's desktopId, as `list` shows it; its `desktop_`
prefix is optional, and a row number (#1) names the same row.

Every action takes --json. list prints {desktopRunning, answered, peers}: a
peer's connected, stopped, error, agentAvailable, control and holder are null
when no Desktop answered, which is the honest reading of "the book cannot know".
add prints {desktopRunning, paired}; takeover prints {desktopRunning, answered,
tookOver, peers}; the rest print the resulting list document, and remove also
names what it removed."#;

/// The one-line usage every `future remote peers` argument error repeats.
pub const REMOTE_PEERS_USAGE: &str = r#"Usage:
  future remote peers [list] [--json]
  future remote peers add <invitation> [--json]
  future remote peers connect <id|#> [--json]
  future remote peers disconnect <id|#> [--json]
  future remote peers takeover <id|#> [--json]
  future remote peers rename <id|#> <name> [--json]
  future remote peers rename <id|#> --clear [--json]
  future remote peers remove <id|#> [--yes] [--json]"#;

/// `future remote peers list --help` output.
pub const REMOTE_PEERS_LIST_HELP: &str = r#"future remote peers list - every remote desktop this machine drives

Usage:
  future remote peers [list] [--json]

Reads the client-role book (~/.future/remote_peers.json) and, when a Desktop is
running, the connections that process holds. The two halves are kept apart in the
STATE column because only one of them is knowable from disk:

  connected       the Desktop holds a live connection to that machine
  taken over      connected, but another paired device is driving it: it answers
                  and refuses every command ("taken over by <name>" when the
                  holder said who it is). `takeover` takes it back.
  disconnected    the user turned it off from this machine; the automatic
                  reconnect pass leaves it alone until `connect` asks for it
  not connected   paired, no live connection
  unknown         a Desktop is running but did not answer

With no Desktop running every row reads "not connected", because that is the
truth: a connection lives in that process.

--json prints one object:
  desktopRunning   a Desktop owns this data directory (window or host)
  answered         that Desktop reported its connections
  peers[]          desktopId, pairId, name, icon, connected, stopped, error,
                   agentAvailable, control, holder - all null when nothing
                   answered. `control` is "active" or "standby"; `holder` is
                   {name, kind} and null when this machine drives it or nobody
                   said who does."#;

/// `future remote peers add --help` output.
pub const REMOTE_PEERS_ADD_HELP: &str = r#"future remote peers add - pair this machine with another remote desktop

Usage:
  future remote peers add <invitation> [--json]

Takes the `futureos://remote/pair?...` link the other machine shows in its
Remote page ("connect another computer"). Paste it whole, in quotes: the link is
long and every parameter matters.

The pairing runs here, not in the Desktop: the claim and the handshake need
nothing local to be serving, which is what lets a machine be paired before its
Desktop is ever opened. The invitation is single-use and short-lived - an
expired one is refused, and a fresh link from the other machine is the only fix.

On success the pairing is stored in ~/.future/remote_peers.json and this command
connects once, so a broken pairing is reported now instead of at the next start.
A running Desktop keeps it connected from then on; with none running it connects
when one starts (the window; a host does not drive other desktops).

--json prints {desktopRunning, paired}, where paired is one peer row as
`future remote peers list --json` prints it."#;

/// `future remote peers connect|disconnect --help` output.
pub const REMOTE_PEERS_CONNECT_HELP: &str = r#"future remote peers connect|disconnect - take a pairing up or down now

Usage:
  future remote peers connect <id|#> [--json]
  future remote peers disconnect <id|#> [--json]

Asks the running Desktop to connect or drop one remote desktop. This is the same
call the window's own Connect and Disconnect buttons make, and it matters that it
is the same one: a disconnect also records the host as stopped in that process,
which is what keeps the automatic reconnect pass from undoing it a few seconds
later. Nothing about the pairing changes - connect brings it back.

With no Desktop running there is nothing to connect or drop (a connection lives
in that process), so both actions say so instead of pretending. A paired host is
connected by the Desktop as it starts, so start it and look at `list`.

connect reports the state the Desktop answered with, not what was asked: an
attempt that ended without a connection prints why, and exits 1."#;

/// `future remote peers takeover --help` output.
pub const REMOTE_PEERS_TAKEOVER_HELP: &str = r#"future remote peers takeover - take a remote desktop back from another device

Usage:
  future remote peers takeover <id|#> [--json]

A paired desktop is driven by one device at a time. The others stay connected and
stand by - they answer every heartbeat, and every command they send comes back
`superseded` - which is how a machine that was fine a moment ago stops showing
its conversations without any error. `list` draws that state as "taken over", and
this is how it is undone, without reconnecting: the same `takeover` command a
phone sends, from this side of the pairing.

The device that had the machine is told to stand by on its own channel, exactly
as when a phone asks for it. A machine this one already drove answers that
nothing moved - that is a success, printed as one, not a refusal.

Asked of the running Desktop: the connection that carries the command, and this
machine's own live control state, exist only in that process. With no Desktop
running the command says so instead of pretending. The takeover's own answer is
applied as it arrives, so the row in `list` already reads the state the move
left behind.

--json prints {desktopRunning, answered, tookOver, peers}, where peers is the
list as `future remote peers list --json` prints it."#;

/// `future remote peers rename --help` output.
pub const REMOTE_PEERS_RENAME_HELP: &str = r#"future remote peers rename - name a remote desktop here

Usage:
  future remote peers rename <id|#> <name> [--json]
  future remote peers rename <id|#> --clear [--json]

Writes this machine's private label for that desktop into the client-role book.
The name never leaves this machine: the other side neither sends nor stores it,
and the Desktop reads it from the same file, so a running one shows it on its
next refresh. --clear removes it and the machine id is shown again.

No Desktop is needed for this one."#;

/// `future remote peers remove --help` output.
pub const REMOTE_PEERS_REMOVE_HELP: &str = r#"future remote peers remove - unpair a remote desktop

Usage:
  future remote peers remove <id|#> [--yes] [--json]

Removes the pairing: this machine stops connecting to that desktop, and its
credential is revoked where the platform can be reached.

With a Desktop running it is asked first, because it owns the live connection and
can drop it now; its answer is what makes the removal immediate. With none
running, the entry is removed here and the revoke is attempted from this process,
so a machine without a Desktop is still cleanly unpaired. A revoke that cannot be
delivered is reported and is not fatal: the pairing is gone here, and the other
side stops accepting that credential when it expires.

Asks for confirmation; --yes skips the prompt, and a command without a terminal
on stdin must pass it."#;

pub const TASK_HELP: &str = r#"future task — manage scheduled tasks (reusable action + trigger + full-permission runs)

A scheduled task is a reusable work unit: an action (a prompt for the agent, or
a command line), a working directory and a trigger — run at full permission
when the trigger fires, and on demand whenever you ask. A prompt run produces
an ordinary conversation and a durable run-ledger entry; a command run records
the exit code and the captured output on the same ledger, without a model call.

Usage:
  future task                                                  What is scheduled now
  future task list [--all] [--json|--format text|json|toon]     List scheduled tasks
  future task show <id|name> [--json] [--prompt]    Show one scheduled task
  future task add --name N --prompt P|--prompt-file F --cwd D
        [--model M] [--thinking L] [--timezone IANA] [--session new|existing]
        [--session-retention keep|delete]
        [--conversation workspace|chat] [--disabled] [--json]
        (--manual | --at "YYYY-MM-DD HH:MM" | --every 30m
         | --daily [--time 09:00]
         | --weekly --days mon,wed,fri [--time 10:00]
         | --monthly --day 31 [--time 09:00]
         | --yearly --month 12 --day 31 [--time 22:00])
  future task add --name N --command "LINE" [--timeout 30m] --cwd D …
  future task edit <id|name> [any add flag] [--enable|--disable] [--json]
  future task enable|disable <id|name>
  future task remove <id|name> [--yes]              Soft-delete; runs are kept
  future task run <id|name> [--wait] [--timeout 15m] [--json]
  future task runs <id|name> [--limit N] [--json]
  future task output <run-id> [--tail N] [--json]   A run's full answer
  future task feedback <run-id> good|bad [--note "…"]
  future task prompt log <id|name> [--json]         The prompt version history
  future task prompt apply <id|name> <revision-id>  Put a stored version back in force
  future task prompt revert <id|name>               Back to the previous version

Action:
  --prompt P / --prompt-file F   Submit P to the agent (the default action).
  --command "LINE"               Run LINE on the platform shell (`sh -c` on
                                 Unix, `cmd /C` on Windows) in the task's
                                 working directory. No model call, no
                                 conversation: the run records the exit code,
                                 stdout and stderr, and fails when the exit
                                 code is not 0. `--timeout` bounds it (default
                                 one hour); a run still in flight holds its
                                 task's next slot, never overlaps it.
                                 A task runs one action: --command cannot be
                                 combined with --prompt/--prompt-file.
  --timeout D                    Command deadline: 30, 30s, 5m, 1h.

Triggers:
  --manual    Only runs when triggered: `future task run`, the desktop panel,
              the phone, or another agent. This is also what an add without any
              trigger flag produces.
  --at        One-shot on a calendar date/time (in the task's time zone).
  --every     Every N minutes (30m, 2h, 1d). Anchored to a grid; no drift.
  --daily     Every day at --time (default 09:00).
  --weekly    Every selected weekday at --time (default 09:00).
  --monthly   Every month on --day (1-31) at --time (default 09:00).
              Months without that day run on the last day of the month.
  --yearly    Once a year on --month (1-12) and --day (1-31) at --time
              (default 09:00). A day the month cannot hold runs on the last
              day of that month, so 2/29 runs on the 28th in a common year.

Time zone:
  --timezone IANA   The zone every wall-clock time above is read in, e.g.
                    Asia/Shanghai, Europe/Berlin, America/New_York, UTC. A
                    schedule keeps its meaning when the machine's own zone
                    changes or the task is managed from elsewhere.
                    Omitted: this machine's zone; when that cannot be read,
                    Asia/Shanghai. `future task show` prints the resulting zone.

Session:
  --session new       Each run opens a new conversation (default).
  --session existing  Reuse one conversation, so each run continues from what
                      the previous ones did.
  --session-retention keep    Keep the conversation (default).
  --session-retention delete  Delete it once the run settles, whether it
                      succeeded or failed. Only valid with `--session new`: a
                      conversation that is deleted cannot be the one the next
                      run continues.
                      What the run *did* is not lost — its status, its result
                      summary and its whole answer are recorded on the run, so
                      `future task runs` and `future task output <run-id>`
                      still answer. Only the conversation (its reasoning, its
                      tools, its transcript) goes.
  --conversation workspace  File the conversation under the working directory
                            (default).
  --conversation chat       Open it as a chat conversation instead (it runs in
                            the conversation's own temporary workspace, so
                            --cwd is optional).

Prompt versions:
  Editing a prompt (here or in the desktop) records a new version and keeps the
  one it replaced, so `prompt revert` can walk all the way back to the scheduled
  task's first prompt. Version source reads as: user (manual edit), rollback (a
  version re-applied), reflection (a version accepted from an older build's
  prompt suggestions), superseded (an outgoing version kept for the history).

Reading a run:
  `future task runs` lists the ledger (statuses, versions, summaries).
  `future task output <run-id>` prints the full answer behind a summary (the
  answer saved on the run; a run recorded before that was stored falls back to
  the conversation), and `feedback` records your verdict on a run.

Execution:
  Runs are executed by the desktop (or host) tick loop, not by
  this CLI. `future task run` queues a request; the next tick picks it up.
  `--wait` blocks until the run reaches a terminal state and prints its
  status, thread/session ids, and result summary.

Not to be confused with `future goal todo` (long-running goals with evidence
and gates). Scheduled tasks are fixed actions with triggers."#;

/// `future version --help` output.
pub const VERSION_HELP: &str = r#"future version — print the build identity of this CLI

Usage:
  future version [--json]
  future --version | -v | version      Same thing, plain output

Plain output is the display version (`future v0.0.2-479c8fee+local`), the same
string `future --version` has always printed. `--json` adds the facts that
string cannot carry:

  version         Display version
  isRelease       true when the version is a release (its first component is
                  non-zero); `0.*` is a dev build
  bundleVersion   Plain semver core, what installers use (they reject suffixes)
  gitCommit       Full commit this binary was built from, or null when the build
                  had no git checkout (tarball/vendored build)
  gitCommitShort  Abbreviated form
  gitDirty        Whether the tree had uncommitted changes at build time; null
                  when gitCommit is null
  buildTarget     Target triple the binary was compiled for
  buildProfile    Cargo profile (`debug` or `release`)

`gitCommit` is present even for release and coordinated test/nightly builds,
whose version string carries no hash at all. Use it to check whether the binary
you are running is the commit you are reading."#;

/// `future auth` group help (index.ts, no-command / --help branch).
pub const AUTH_GROUP_HELP: &str = r#"future auth — authenticate with the Future platform

Usage:
  future auth <command>

Commands:
  login       Device-code OAuth flow; saves API key to ~/.future/agent/auth.json
  status      Show whether logged in, and the platform URL in use
  credential  Output the API key + endpoint for shell scripts. Output is always JSON
              on success; use --json for consistent JSON error output when not logged in.
  logout      Remove the stored API key from auth.json

API key file: ~/.future/agent/auth.json
Environment override: FUTURE_API_KEY (takes precedence over auth.json)"#;

/// `future auth` group help shown after an unknown subcommand (index.ts) —
/// note the `credential` line differs from AUTH_GROUP_HELP.
pub const AUTH_GROUP_HELP_UNKNOWN: &str = r#"future auth — authenticate with the Future platform

Usage:
  future auth <command>

Commands:
  login       Device-code OAuth flow; saves API key to ~/.future/agent/auth.json
  status      Show whether logged in, and the platform URL in use
  credential  Output the raw API key + endpoint for shell scripts (--json not needed;
              output is always JSON: {"api_key":"...","endpoint":"..."})
  logout      Remove the stored API key from auth.json

API key file: ~/.future/agent/auth.json
Environment override: FUTURE_API_KEY (takes precedence over auth.json)"#;

/// `future auth login --help` output (index.ts).
pub const AUTH_LOGIN_HELP: &str = r#"future auth login — device-code OAuth flow

Usage:
  future auth login [--url <url>]

  --url <url>   Override the platform URL (default from DNS TXT record or built-in)
  --help, -h    Show this help

Opens a browser for you to sign in and authorize this CLI device.
Saves the resulting API key to ~/.future/agent/auth.json."#;

/// `future auth status --help` output (index.ts).
pub const AUTH_STATUS_HELP: &str = "future auth status — check current login state\n\nShows the platform URL and indicates whether an API key is stored.\nDoes not validate the key against the server.";

/// `future auth credential --help` output (index.ts).
pub const AUTH_CREDENTIAL_HELP: &str = r#"future auth credential — output API key for scripting

Usage:
  future auth credential [--json]

Output (always JSON on success):
  {"api_key":"...","endpoint":"..."}

  --json    When not logged in, emit JSON error instead of plain text.
            On success the output is always JSON regardless of this flag.

Useful for piping into other tools or CI/CD scripts."#;

/// `future auth logout --help` output (index.ts).
pub const AUTH_LOGOUT_HELP: &str = "future auth logout — remove stored API key\n\nDeletes the Future provider key from ~/.future/agent/auth.json.\nOther provider keys in the file are left untouched.";

/// `future tools` group help (index.ts).
pub const TOOLS_GROUP_HELP: &str = r#"future tools — list, describe, and call platform & browser tools

Usage:
  future tools list [--json]
  future tools describe <name>
  future tools call <name> --key1 val1 --key2 val2 [...]

Commands:
  list               Show available tools. --json for machine output.
  describe <name>    Show a tool's arguments and usage example.
  call <name>        Invoke a tool. Args as --key value. Use describe first to see
                     what arguments each tool accepts.

Requires authentication: future auth login, or set the FUTURE_API_KEY environment variable."#;

/// `future mcp` group help.
pub const MCP_GROUP_HELP: &str = r#"future mcp — configure MCP servers and call their tools

Servers use a local process over stdio or a Streamable HTTP endpoint.
Ordinary terminals and sandboxed FutureOS shells share <FUTURE_HOME>/mcp/mcp.json.
Sandboxed shells register through FutureOS automatically. Servers registered
from a sandbox run inside a FutureOS OS sandbox for the same home.

Usage:
  future mcp list [--json|--format text|json|toon]
  future mcp status [<server>] [--json]
  future mcp tools <server> [--query <text>] [--limit <n>] [--offset <n>]
  future mcp describe <server> <tool>
  future mcp call <server> <tool> [--args '<json>'] [--out <file>] [--max-bytes <n>]
  future mcp serve <server>
  future mcp add <name> --command <program> [--arg <value>]... [--env KEY=VALUE]...
  future mcp add <name> --url <endpoint> [--header 'Name: value']...
  future mcp remove <name>

Commands:
  list                     Configured servers, and the file they come from.
  status [<server>]        Start each server, shake hands, count tools, stop. Says
                           whether a configured server is actually usable.
  tools <server>           That server's tools, one line each, paged.
  describe <server> <tool> One tool's full description and argument schema.
  call <server> <tool>     Invoke one tool. Output is capped; --out writes all of it.
  serve <server>           Hold one session and take requests from stdin, one JSON
                           object per line: {"tool":"...","args":{...}}. Answers
                           with {"ok":true,"result":{...}} or {"ok":false,"error":"..."},
                           after a {"ok":true,"ready":true,...} ack. Use it when a
                           server's start-up is expensive: `call` starts the server
                           per invocation, `serve` pays that once.
  add / remove             Change the server list. `add` writes either a
                           `command` (spawned, speaking MCP over stdio) or a
                           `url` (Streamable HTTP); --header adds a request
                           header such as an API key to a `url` server.

Two budgets, both tunable per command:
  --max-bytes <n>          How much of a result is *printed* (default 65536). The
                           rest is kept by --out.
  --max-frame-bytes <n>    How large one protocol frame may be *read* (default
                           33554432, or FUTURE_MCP_MAX_FRAME_BYTES). --max-bytes
                           cannot help when a frame does not fit at all; many
                           servers also have their own response budget.

`call` starts the server and stops it again; add --timeout <secs> when a server is
slow to start (default 60). An engine that must analyse the target on every launch
can need minutes, which is what `serve` is for."#;

/// `future skills` group help (index.ts).
pub const SKILLS_GROUP_HELP: &str = r#"future skills — install & manage agent skills

Skills are markdown instruction files the agent loads to handle specific tasks.
They live under ~/.future/agent/skills/<name>/SKILL.md.

Usage:
  future skills <command> [args]

Commands:
  list                    Show all skills available in the catalog (name, latest version,
                          installed version, description).
  install <name>          Install a specific skill by name. Use --version <ver> for a
                          specific version; omit for latest.
  install                 With no name argument, same as install-builtin.
  install-builtin         Install platform skills classified as builtin (from builtin/).
  uninstall <name>        Remove an installed skill.
  update                  Upgrade all installed skills to their latest versions.

Skills directory: ~/.future/agent/skills/
Catalog source: fetched from the Future platform API."#;

/// `future account` group help (index.ts).
pub const ACCOUNT_GROUP_HELP: &str = r#"future account — view platform account information

Usage:
  future account <command>

Commands:
  profile     Show account profile (email, user ID, verification status, creation date)
  balance     Show account credit balance. Use --json for machine-readable output.

Requires authentication: future auth login first."#;

/// `future models --help` output (index.ts).
pub const MODELS_HELP: &str = r#"future models — list, configure or serve models

Usage:
  future models [--json]           List what the agent can use right now
  future models codex|opencode|agy [status|enable|disable|recheck] [--json]
  future models codex|opencode|agy set_models [ID ...] [--json]   Select only these models (no IDs = none)
  future models codex|opencode|agy all_models [--json]            Include all current and future models
    For Antigravity CLI (agy), install agy and sign in on the host.
    Use IDs shown by status, e.g. future models opencode set_models opencode-go/foo
  future models serve [--host IP] [--port PORT] [--key-file PATH] [--model ID]...
                                   Serve enabled CLI models via OpenAI Chat Completions
  future models refresh [--json]   Pull the Future platform catalogue
  future models providers [--json]           Provider + model configuration
  future models provider set <id> ...        Add or edit a provider
  future models provider remove <id>         Remove a custom provider
  future models model set <provider>/<model> ...    Add or edit one model
  future models model remove <provider>/<model>     Remove one model
  future models probe <provider>/<model> ... Detect the accepted thinking levels

  --json    The listing groups models by provider. Rows include id, label,
            contextWindow, supportsImages, supportsAudio, supportsVideo,
            thinkingLevels and isDefault. `thinkingLevels` is the declared list (always
            starting with "default", the provider default) and is empty for a
            model that declares none. For the settings commands below it is the
            provider view; for `probe`, the verdict report.
  --help    Show this help.

`serve` runs in the foreground at http://127.0.0.1:8787/v1 by default. Ctrl+C
stops it. It discovers enabled, selected Codex, OpenCode Go and Antigravity
models at startup without running an Agent. Restart to pick up changes.
  GET /v1/models              List exact IDs, including the CLI provider prefix
  POST /v1/chat/completions   JSON or SSE; the caller executes function calls
  --model ID                  Limit exposure to this exact listed ID (repeatable)
  --key-file PATH             Require a separate Bearer token (16+ printable
                              non-space ASCII characters). Required off loopback.
Use a trusted network or TLS tunnel: the listener speaks plain HTTP. Requests
use the host CLI accounts and quota. Do not use an upstream key here.

`refresh` is the same fetch the desktop's Settings -> Providers -> "Update model
list" button performs: it reads the platform catalogue, rebuilds the agent's
model registry, and announces the change, so a running Desktop reloads its model
list in place — no restart. With no agent answering (the desktop is closed) it
refreshes the on-disk catalogue instead, which the next Agent start reads.

Settings (needs a running agent; the Agent is the only writer):
  These read and write exactly what the desktop's Providers page and the
  phone's provider editor write, through the same Agent commands, so every
  client sees one configuration. Field rules (id charset, name collisions,
  token limits, thinking-level caps) are the Agent's, and its refusal is
  reported verbatim.

  `providers` lists every built-in provider (id, base URL, whether a key is
  set, model count) and every custom provider with all of its models'
  settings (name, context window, max output, image input, thinking levels,
  prices).

  `provider set <id>` writes one provider. A built-in provider accepts only a
  credential and an address: --key/--clear-key, --base-url/--clear-base-url.
  A custom provider also takes --name and --api; creating one needs --name,
  --api and --base-url. The account provider `future` is signed in with
  `future auth login` and is refused here.

  `model set <provider>/<model>` edits one model of a custom provider, and
  adds it when it is not there yet (defaults: 128000 context, 16384 max
  output, text input, no prices). Unnamed settings keep their value.
    --name <name>              Display name
    --context-window <tokens>  Total context window
    --max-tokens <tokens>      Output budget (not above the window). Codex CLI
                               treats this as guidance, not a hard limit.
    --images | --text-only     Image input on or off
    --thinking-levels <a,b,c>  Replace the declared wire levels; the implicit
                               default level is never stored
    --clear-thinking-levels    Declare none beyond the implicit default
    --input-cost/--output-cost/--cache-read-cost/--cache-write-cost <n>
                               Per-1M-token prices; 0 = unpriced (a matching
                               built-in catalog price is inherited)

  `model remove` and `provider remove` delete the entry; built-in providers
  cannot be removed (clear their key instead). `--json` on `providers` and on
  any write prints the provider view as it stands after the command, the same
  document `providers --json` returns.

`probe`:
  Asks the agent which thinking levels the provider actually accepts, using
  the same adapters a real call uses. With no flags it probes the calibration
  level (`default`, no thinking parameter at all) and then every level the
  editors offer (off, minimal, low, medium, high, xhigh, max).
    --level <level>      Probe one level only; a refusal is an answer, not a
                         failure (exit 0).
    --levels <a,b,c>     Probe the named levels.
    Nothing is saved.
  A refused level is the provider's answer. A failed calibration call means
  the base URL, key or model id is wrong: the run stops there and the command
  exits non-zero rather than reporting "no level is offered". `--api`/
  `--base-url`/`--key` are only needed for a model that is not configured yet;
  a configured model's address and stored key are used. `--json` prints
  `{model, accepted, probes:[{level, ok, error?}]}`.

`models` and `refresh` take a running agent (connects over per-user local IPC by
default); only `refresh` can fall back to the on-disk catalogue without one.
Set FUTURE_AGENT_GRPC_ADDR to an explicit TCP address for remote/development use."#;

pub const APP_HELP: &str = r#"future app — local apps: HTML/JS with an optional TypeScript backend

Usage:
  future app <command> [options]

Commands:
  list                 Every app, its state, and whether the service runs
  status [<id>...]     Live runtime status: health, caches, idle/worker state, data size
  new <id>             Scaffold an app directory under ~/.future/apps/
  check [<id>...]      Validate manifest, static entry, backend import and API
  open <id>            Print a ready-to-open URL for an app (starts the service)
  api <id> [<path>]    Read the data an app's backend serves (its /api routes)
  actions <id>         List the actions an app declares in app.json
  action <id> <action> Invoke a declared app action through its local route
  pin <id>             Pin an app to the top of the desktop list
  unpin <id>           Unpin an app
  rm <id> --yes        Delete an app: directory + data, workspace, conversations, tasks
  serve                Run the app service in the foreground (debugging)
  doctor               Node/Bun discovery, runtime files, service state, log path
  logs                 Tail the app service log
  history <id>         Commits touching an app's subdirectory in the shared repo
  rollback <id> <commit> Restore an app to an earlier commit as a new forward commit
  bench <id>           Measure list, open and API latency cold vs hot (isolated service)
  skill                Install the future-app agent skill (or --print it)

An app is a directory under ~/.future/apps/<id>/ holding app.json,
index.html, assets, and an optional server.ts that runs in one shared service.
Every app shares one loopback port and is addressed by path: /a/<id>/.

Run 'future app <command> --help' for details."#;

pub const APP_LIST_HELP: &str = r#"future app list — every app and its state

Usage:
  future app list [--json]

Reads ~/.future/apps/ directly, so it works with no service running. State is
ok, invalid (bad app.json or missing entry) or error (backend failed to load).
--json prints the full snapshot the desktop list is built from."#;

pub const APP_STATUS_HELP: &str = r#"future app status — live runtime status of the app service

Usage:
  future app status [<id>...] [--json]

Shows the running app service (pid, port), per-app health and state, whether
each app is loaded, isolated or has a live worker, and the size of its data/
directory. With no ids every app is listed. Also reports cache entries and
bytes against their budgets, idle reclamation counters and worker-isolation
counters.

The command only reads the service that is already running: it never starts
one, and exits non-zero with "app service is not running" when none is live.
An unknown id exits non-zero; invalid options are refused. --json prints one
stable camelCase object: {server, caches, idle, isolation, apps}."#;

pub const APP_NEW_HELP: &str = r#"future app new — scaffold an app directory

Usage:
  future app new <id> --title "..." [--description "..."] [--icon <name>]

Creates ~/.future/apps/<id>/ with app.json, index.html, app.js, style.css and
a server.ts stub. <id> is the directory name and the URL segment: lowercase
letters, digits and dashes. The app appears in the desktop list on the next
scan; no restart is needed.

Next steps: edit the files, then run `future app check <id>`."#;

pub const APP_CHECK_HELP: &str = r#"future app check — validate an app end to end

Usage:
  future app check [<id>...] [--json]

With no ids it checks every app. For each one: manifest validation, the
static entry over HTTP, the backend module import, and the route table the
backend exposes. Declared `widget` and `actions` routes are part of the
contract too: the widget path must be an advertised GET returning 2xx JSON
(fetched read-only), and each action's method and path must exist in the
advertised route table (matched without calling it, so check stays
side-effect free). Each line is shown as `declared` in human output and as
`declaredRoutes` in --json. Entry and backend lines carry the first-response
latency in milliseconds — treat it as a budget to hold down, not just a
number to print. An app created by `future app new` starts with
`"draft": true` in app.json and fails the check until that is set to false,
which is the step that marks the app finished and replaces the desktop's
"being made" state. Exits non-zero when any check fails, so it works as the
acceptance step in an agent workflow."#;

pub const APP_OPEN_HELP: &str = r#"future app open — URL for an app

Usage:
  future app open <id> [--theme dark|light]

Starts the shared app service if it is not running and prints a URL carrying a
short-lived session token. Open it in any browser to work on the app outside
the desktop app. One service hosts every app, and it keeps running after this
command returns, so the printed URL still answers when you paste it later;
`future app list` says whether it is up. `future app serve` runs the same
runtime in the foreground instead."#;

pub const APP_API_HELP: &str = r#"future app api — read the data an app's backend serves

Usage:
  future app api <id> [<path>] [--method GET|POST|PUT|PATCH|DELETE] [--data <json>] [--raw]

Calls the app's own API (the same /a/<id>/api/... routes its page uses):
starts or reuses the shared service, mints a short-lived session and prints the
response body, with JSON pretty-printed. With no <path> it calls the health
route, which lists every route the backend exposes.

<path> is relative to /api: "/overview?range=7d" or "overview?range=7d".
--data sends a JSON request body (use with --method POST). --raw prints the
body exactly as the backend returned it. A non-2xx response exits non-zero
with the status and body, so an agent can tell "the route failed" from "the
route is fine and the number is bad".

Use it from another conversation to inspect what an app sees — for example
future app api system-monitor /snapshot — without opening the desktop or
handling a token. An app with no backend (no server.ts) has no API; its files
are plain files under ~/.future/apps/<id>/data/ that you can read directly.

Inspect the data read-only: do not edit the app's files unless the user asked
you to change the app."#;

pub const APP_ACTIONS_HELP: &str = r#"future app actions — list an app's declared actions

Usage:
  future app actions <id> [--json]

Reads the optional "actions" array from ~/.future/apps/<id>/app.json. Each
action has a unique id (1–48 lowercase letters, digits and dashes), an optional
title and description, a method (GET, POST, PUT, PATCH or DELETE; default GET)
and an app-local path under /api/ (e.g. "/api/refresh?force=1"). Invalid or
duplicate declarations fail the manifest, so `future app check` reports them
too. --json prints the declaration array as JSON."#;

pub const APP_ACTION_HELP: &str = r#"future app action — invoke a declared app action

Usage:
  future app action <id> <action> [--json-body <json>] [--raw]

Runs the action's declared method and /api path through the app's local route
(same as `future app api`, with its own short-lived session and a 15 s
timeout). --json-body sends a JSON request body (the body must be valid JSON);
with no body the request has no body. A JSON response is pretty-printed;
--raw prints the body exactly as returned. A non-2xx response, a timeout or a
network error exits non-zero and names the action and HTTP status, so a failed
call is distinguishable from a successful one.

Example:
  future app actions demo
  future app action demo status
  future app action demo refresh --json-body '{"force":true}'"#;

pub const APP_SERVE_HELP: &str = r#"future app serve — run the app service in the foreground

Usage:
  future app serve [--port N]

Runs the same runtime the desktop supervises, in this terminal. Default port 0
picks a free one and prints it. Use it to debug routing or a backend without the
desktop app. The log goes to stdout here, not to the app log file."#;

pub const APP_DOCTOR_HELP: &str = r#"future app doctor — diagnose the app runtime

Usage:
  future app doctor [--json]

Reports the apps root, where the runtime files were extracted, the interpreter
that was chosen (node or bun) and its version, whether a service is running, and
the log path. Exits non-zero when no interpreter is found: that is the one
failure that stops every app backend from working."#;

pub const APP_LOGS_HELP: &str = r#"future app logs — read the app service log

Usage:
  future app logs [--lines N] [--follow]

Prints the last N lines (default 100) of ~/.future/apps/logs/app-host.log.
--follow keeps printing as the service writes. Each line carries the app id
that produced it."#;

pub const APP_HISTORY_HELP: &str = r#"future app history — review an app's commit history

Usage:
  future app history <id> [--lines N] [--json]

Lists commits in the shared apps workspace repository (~/.future/apps) that
touch the app's subdirectory <id>/, newest first. Default limit is 20 commits:
SHA (short), author date, author and title are printed; a commit body is shown
indented under its title. --lines N changes the count, and --json prints a
JSON array of {sha, shortSha, time, author, subject, body} objects."#;

pub const APP_ROLLBACK_HELP: &str = r#"future app rollback — restore an app to an earlier commit

Usage:
  future app rollback <id> <commit> [--yes]

Restores the tracked files under the app's subdirectory <id>/ to their state
at <commit> (a commit SHA, short SHA, or any revision Git accepts) and records
the result as one new forward commit. History is never rewritten, no reset is
run, and other apps' subdirectories are left alone. Ignored/untracked data
under data/ is preserved and .gitignore rules still apply.

Without --yes it is a dry run: it validates the commit and prints the files
that would change (added, modified, deleted). The app must have no uncommitted
changes, and the target commit must contain the app directory; any validation
failure leaves the working tree untouched. --yes applies the rollback and
prints the new commit."#;

pub const APP_BENCH_HELP: &str = r#"future app bench — measure an app's latency baseline

Usage:
  future app bench <id> [--iterations N] [--json] [--timeout MS] [--baseline FILE]

Measures real cold/hot latency for the paths the desktop pays: the app list
snapshot (list), opening the app — session mint plus entry request (open) —
and the backend's health endpoint plus every GET route it advertises (api).
Cold values unload the app first (module import, HTML/route caches and session
are dropped); hot values repeat the request --iterations times (default 5, max
100) and report min/median/p50/p95/p99/max with every sample.

--baseline FILE compares the current run with an earlier `future app bench
--json` report, printing absolute and percentage deltas for list, open, api
health and each GET route; added and removed routes are named explicitly.
Positive deltas mean slower measurements. With --json the report
gains a `baseline` object.

Requests run against a private app-host process on its own ephemeral port, so
a running desktop service, its port and open app sessions are never disturbed.
Each request has a --timeout budget in milliseconds (default 10000, max
120000). Non-GET routes are listed under skippedRoutes instead of being called,
so measuring never mutates app data.

--json prints a stable report: {id, iterations, timeoutMs, isolated, runtime,
list, open, api, ok}. Timing fields are coldMs, hotMedianMs, hotP50Ms,
hotP95Ms, hotP99Ms, hotMinMs, hotMaxMs and samplesMs; a failed or
timed-out route carries ok: false, status
and error. Unknown apps, invalid options, a missing runtime or a failing health
check exit non-zero; a failing route still prints the report and exits 1.

Use it as a baseline: compare cold vs hot and route medians before and after a
change instead of guessing from one manual request."#;

pub const APP_SKILL_HELP: &str = r#"future app skill — install the future-app agent skill

Usage:
  future app skill [--print]

Writes ~/.future/agent/skills/future-app/SKILL.md, which is what makes the
agent reach for `future app new/check` when the user asks for "an app for
…". The skill ships inside this binary, so its instructions describe the
runtime that is actually running. --print writes it to stdout instead.

Safe to re-run: an upgrade rewrites the file."#;
