# Desktop Agent lifecycle and recovery

[中文](desktop-agent.zh-CN.md)

GUI and `future host` run the complete Agent in their own process by default.
CLI, TUI, mobile and other clients retain the same RPC interface and existing
configuration, database, session and credential formats. The packaged `future`
CLI remains available for skills, maintenance and independent `future agent`
use; it is no longer the process required to start Desktop's default Agent.

## Startup and external services

Desktop checks external Agent identity, compatibility and readiness for the
current user, data root and endpoint first. It attaches to a compatible service.
Only an absent default endpoint and an acquired instance lock authorize embedded
startup. Incompatible versions/protocol/storage contracts or an unavailable
lock owner produce an error without starting another Agent, deleting its lock
or opening a second business database.

Explicit `FUTURE_AGENT_GRPC_ADDR` connections and
`FUTURE_DESKTOP_AGENT_MODE=external` are attach-only. Failure never authorizes
takeover. For development, run `future agent` in another terminal before starting
Desktop in external mode. Default `auto` supports both compatible external and
embedded services; there is no force-embedded bypass of an external owner.

A host that cannot create a UNIX socket — a sandbox, a container, an Android
device under SELinux — serves the Agent on a loopback TCP port instead, with one
command: `future host --agent-grpc-addr 127.0.0.1:47200`. A compatible Agent
already answering there is attached to; otherwise the embedded Agent binds that
address and no socket is created. It is the same as setting
`FUTURE_AGENT_GRPC_ADDR` to that address and `FUTURE_DESKTOP_AGENT_MODE=bind`,
which is a third mode beside `auto` and `external`: it accepts loopback addresses
only and refuses anything else instead of guessing at a local service. A client
that knows only this FutureOS home finds that Agent without any configuration:
the Agent publishes the address it bound in `agent/agent-instance.json`, and
`auto` discovery tries it (the value is exactly what `FUTURE_AGENT_GRPC_ADDR`
accepts) before the per-user endpoint. `FUTURE_AGENT_GRPC_ADDR` still wins over
it and is the way to reach an Agent in another FutureOS home or on another host.

A release Desktop rejects attachment when its configured Future platform is
non-production. It does not rewrite authentication or remove keys while an
external Agent owns the data root. Exit that Agent independently, then restart
Desktop so the local owner can apply the existing production policy. Development
builds retain an explicitly selected environment. Direct account, login and
skill-guide requests apply the same check even if Agent startup failed. A stopping Agent also blocks
attachment and local startup; wait for it to finish before reconnecting.

CLI/TUI clients must use the same user, FUTURE_HOME and endpoint settings to
connect to an embedded Agent. For an independently managed service, exit Desktop,
start `future agent` separately, then reopen Desktop. Changing ports cannot
bypass the instance lock for the same data root.

CLI, TUI, Desktop and Channels share the business connection gate. RPC protocol 2
requires complete version/protocol/storage and instance/data-root metadata on
commands and subscriptions. Readiness is discoverable first, but unverified
clients cannot execute business calls. Upgrade old clients together; mismatch
never authorizes another service. Database schema and file formats are unchanged.

On Unix, `<socket>.owner.lock` is an endpoint lease separate from the Agent data
lock. Its continued existence is normal: ownership is determined by the OS lock.
Do not delete it. Live or unclassifiable endpoints are preserved; only verified
stale sockets can be reclaimed. Listener cleanup removes only its own endpoint.

## Choosing host CLI models

Enable Codex CLI or OpenCode CLI in Settings → Providers. In Settings → Models, search and toggle individual models. Manual selections exclude new IDs. Turn the entire unfiltered group on to follow the catalogue again. With a search filter, bulk changes affect matching rows only. Rechecking, toggling the provider and restarting the Agent preserve the selection. Clients of the same host share it.

Both CLIs supply inference only. FutureOS supplies instructions, history and the tool contract, handles approvals and executes tools. Codex must confirm the ephemeral thread is isolated from its own instructions and tools. OpenCode requires the temporary plugin below. Neither adapter falls back to its CLI's default agent when isolation is unavailable.

Alternatively, use `future models opencode enable` and `future models opencode status`, then `future models opencode set_models opencode-go/subq-savant-1.4-free` to select one model (substitute a listed ID). `set_models` without IDs selects none; `all_models` follows the catalogue. Use `future models codex` for Codex. The corresponding TUI commands are `/opencode` and `/codex`.

FutureOS owns conversation history. Neither adapter resumes your existing CLI chats or relies on CLI history to restore a conversation. Codex reuses an isolated ephemeral thread only for a matching prefix and configuration; otherwise it rebuilds from FutureOS. OpenCode can keep a private transport session across tool calls within one run, never across user requests. A model change, applied history reset, session deletion or orderly Agent shutdown releases the affected idle CLI workers without resetting other conversations.

`future models opencode status --json` and `future models codex status --json` separate `contextWindow` (combined window), `inputLimit` / `outputLimit` (independent provider caps, `null` when not advertised) and `outputReserve` (Agent budget). Admission and automatic compaction use the lower of the independent input cap and the window minus the reserve, less a safety margin. The reserve is not subtracted twice.

### Antigravity CLI (`agy-cli`)

Install [Antigravity CLI](https://antigravity.google/docs/install?tab=cli) 1.6.3 or newer (1.x) on the host. Sign in with `agy` and check `agy models`. The desktop app alone is not the CLI. Enable it in Providers or via `future models agy enable`. Use `future models agy status --json` and `future models agy set_models <id>` or `/agy` in the TUI. Model and thinking level are chosen separately: a listed `gemini-4-neon-high` becomes base model `gemini-4-neon` with thinking level `high`, and the runtime reference is `agy-cli/gemini-4-neon`. Legacy combined references such as `agy-cli/gemini-4-neon-high` still resolve to the base model and restore their level.

FutureOS owns the transcript. An exact append reuses an isolated agy worker and sends only new messages and media. Changing model, tool schema, instructions or prior content invalidates that prefix. Up to four workers stay idle for five minutes (15 for large transcripts, evicting smaller ones first). Recheck after switching CLI accounts. A provider recheck retires idle workers without interrupting active generation. Process reuse is not a cache hit: measure `cacheReadTokens / inputTokens` on the final usage, weighting by input tokens. The request ledger distinguishes `agyContinued`, `agyFragments` and observed `agyNativeCompaction`.

When retiring a worker, FutureOS requests cancellation of an active turn and sends `session/close` if ACP advertises it. A timeout falls back to terminating the worker. Closing a session is not deletion. The host waits for the process to exit and uses `agy conversations clean` only for the exact new UUID corroborated by that process's startup log and a one-match dry run. It never sweeps the catalogue or resumes personal chats. An abrupt kill, missing ownership evidence or cleanup failure can leave local records. This is not remote deletion or secure erasure.

[Plan usage](https://antigravity.google/docs/cli/commands/usage/): enabling or rechecking reuses the `agy usage --json` probe without inference. `future models agy status --json` exposes the last check as `agyQuota`. Only recognized groups, `remainingFraction` and optional `resetAtMs` are returned. `reported` means at least one limit was readable, not that all groups are present. `api_key` means the route does not support plan quotas. `unavailable` means missing or unrecognized data, not a zero balance. The field can be absent while disabled or signed out. Quotas are distinct from API estimates and cache hits.

For tools and media, [ACP](https://antigravity.google/docs/ide/extensions/acp/) cannot rely solely on command-line overrides. Before each ACP request the host checks `useG1Credits` in `~/.gemini/antigravity-cli/settings.json` (off by default if omitted). If it is on or cannot be verified, the request is refused. Check **Use AI Credits** in the native `/config` panel. FutureOS does not edit the preference. This does not waive API key or Cloud project charges.

Inline media limits are 20 MiB per file and 30 MiB per ACP prompt, measured before base64 encoding. Continuations count new media only; rebuilds count every attachment retransmitted. These limits do not guarantee that a prompt fits the active context. When available, `agyContextUsed` and `agyContextWindow` record native occupancy and capacity per request, not cumulative input, cache hits or the automatic compaction threshold.

Plain text without tools uses `stream-json` and accounts for cumulative usage differences. ACP sends the transcript as embedded context. For media on a new worker a neutral local control step precedes the attachments. **The CLI may still use another model to generate a title, and local or provider records may persist.** Title usage is not included in the main estimate. Avoid the adapter if this is unsuitable.

Before sending history, the host verifies the isolated agent. A temporary loopback MCP endpoint publishes schemas only; FutureOS cancels native execution, validates the batch and handles tool permissions and execution. Recognized Gemini variants support images, WAV/MP3 and MP4. Supported audio and video attachments are snapshotted on acceptance. Ordinary PDFs are not automatically uploaded.

To send native PDFs, select an image-capable AGY model, attach PDF files to the current message, and start it with `/agy-pdf`, for example `/agy-pdf Compare these reports`. This authorizes the current task to send those PDFs to the model. Paths in chat text never authorize uploads. Snapshots are run-local, not stored in FutureOS history. Reattach and authorize again for later requests. Cancel and resend rather than editing queued PDF submissions. The CLI may still keep its own records. When ACP provides a public reasoning summary, it streams separately from the answer. Token counts alone never generate a summary.

Provider settings show connection status and sign-in guidance, not quota percentages. Use `agy usage` or the optional Antigravity usage app to check limits. Login state is checked at discovery and before requests. An observed account change stops reuse and requires a recheck. Successful logins without a stable identifier do not share workers across turns. Different keys on the same API route cannot be distinguished.

Optional local price overlay: `~/.future/agent/agy-prices.json` (relative to `FUTURE_HOME` if set). Model resolution checks at five-second intervals without network access. Supply all USD rates per million tokens for each known base model. Tiered models also require a `long` object with the same fields, without changing the threshold. Missing or invalid entries fall back to the bundled snapshot. User CNY overrides still win and past estimates remain unchanged.

```json
{"unit":"USD/1M_tokens","models":{"gemini-4-neon":{"base":{"inputUsd":3,"outputUsd":15,"cachedUsd":0.15}}}}
```

`agy` 1.6.3 can truncate one assembled text block around 192,000 bytes. Large inputs use numbered UTF-8 fragments up to 156,000 bytes each. A private workspace `PreInvocation` hook stops intermediate steps before generation; each has to be acknowledged. No transcript is executed or promoted to system instructions. Staging cannot guarantee an arbitrary replay size: the native client can evict earlier material before the first real usage measurement. The adapter bounds the new serialized payload to 560,000 bytes on ACP (less media overhead), 1,120,000 on plain text. A cold replay with tool history may trigger one local evidence compaction. If it still cannot fit, split the input or compact the session. The adapter does not quietly omit earlier turns.

Gemini API variants advertise 1,048,576 tokens, not a guarantee of verbatim history. Native compaction may start much earlier. On high-pressure ACP continuations FutureOS also includes the latest user question or its head and tail in the visible request so that native summaries do not refer only to an embedded filename. Other routes start at 512,000 for Neon/Helium or 128,000 otherwise until ACP reports the actual window, respecting a smaller configured limit. Output reserve remains a soft budget: 32,768 for Carbon/Argon, 65,535 for 3.1 Pro and 65,536 for other catalogued Gemini variants. Discovery does not perform inference.

API estimates use the Google price snapshot from [models.dev](https://models.dev/api.json) in `agent/src/models/builtin/agy-usd.json` (USD per million tokens, converted at the shared rate). Gemini 3.1 Pro uses the long tariff above 200,000 input tokens including cache. Cached reads are counted once and thinking is already included in output. Per-rate CNY overrides take precedence, even at zero. Unknown rates stay unknown; estimates are not subscription charges.

### OpenCode CLI

The host needs OpenCode CLI v2, such as the CLI bundled with the macOS desktop app. FutureOS uses the CLI's login and imports only the paid `opencode-go/` group. The public `opencode/` free models are not listed and cannot be selected: FutureOS replaces the CLI's system prompt, which the public free route rejects. Full model references include the `opencode-go/` prefix, e.g. `opencode-cli/opencode-go/subq-savant-1.4-free`. Free pricing inside the Go group still requires explicit zero input, output, cache read and cache write rates for the base price and every tier. It does not guarantee access or remaining allowance.

`provider.go-active` asks you to select a Go model explicitly; `provider.go-limit` means the Go plan allowance is reached; `provider.auth` indicates access was refused. Rate and Go limits can include a retry delay in seconds. Refusals never replay, switch models, or forward raw error bodies and headers. No automatic replay or model switch.

The Token Usage app keeps the OpenCode session amount in USD separate from FutureOS's API estimate in CNY and platform credits. OpenCode uses the endpoint's reported amount (including zero) when available and may otherwise estimate from its catalogue. Missing amounts are not zeros. None of these numbers is a subscription invoice.

FutureOS loads an OpenCode v2 plugin in a private child workspace without changing global settings. Go uses `/prompt` and subscribes to `/event` for text and any public reasoning deltas. Reasoning token counts alone do not yield a reasoning transcript. If the event feed closes early, the final message supplies missing text without resubmission. Usage is counted once from that message. Catalogue estimates are not subscription charges; output budgets are not server-enforced caps.

The plugin consumes a one-shot request file and replaces the CLI context with FutureOS instructions and structured history. Built-in tools are disabled. The `fos_` tool aliases are inert: FutureOS validates, approves and executes calls. The same FutureOS conversation can reuse a private process with matching account, model, variant and tools (up to four idle workers, ten-minute timeout). Process reuse does not guarantee a provider cache hit.

Selecting an available `opencode-cli` model can prewarm one private server if no clean process is idle. Prewarming queries integration metadata in an empty directory, without creating a session or requesting a generation. An unused spare expires after two minutes. Another conversation can borrow a process only after confirmed session removal and CLI and account checks. It gets a fresh private directory, plugin, tools, cache hint and transport ID, never the previous conversation's messages or connection. Each process serves only one conversation at a time and up to eight private workspaces.

On Responses routes, the plugin can preserve OpenCode's own protocol items for incremental requests within the same live transport. This requires matching message IDs and tool calls, including their arguments. If the history does not match, the plugin leaves the FutureOS replay intact. OpenCode decides whether a delta is possible. No additional provider or API key is needed.

For routes supporting `prompt_cache_key`, FutureOS scopes the cache hint to the host conversation, account, standard or Go route, model and reasoning variant instead of the disposable session ID. It orders tool names and schema object keys consistently without reordering messages or arrays. An ambiguous account, unsupported model or explicit model cache key leaves the default intact. The hint contains no conversation text. It neither extends retention nor issues warm-up requests. Cache hit rate is cached input tokens divided by total input tokens; first turns, compaction and upstream routing affect the result.

The private OpenCode process uses the CLI's existing login. Each temporary session is archived first. After a validated tool batch, the same run can reuse its connection for up to 60 seconds while tools execute. The adapter rechecks the account, CLI, model, tools, permissions, ownership and last completed message before continuing. Each request still replaces the entire model context and has a fresh one-shot marker. The connection is retired on timeout, eviction or after 32 steps at most. On completion, failure or cancellation, FutureOS attempts to remove just its own transport session using the CLI API. It checks the random ID, independent ownership marker, temporary directory, archive state and absence of children. It never sweeps old archives. Only after a post-deletion lookup returns 404 may the same exclusive worker for that conversation recycle the random transport ID. The new session must echo a fresh ownership marker. No prior session or marker is resumed. A crash, timeout or failed ownership check may leave records behind. Session removal is not secure erasure and does not affect upstream retention.

## Codex CLI models and attachments

Enable Codex CLI in Settings → Providers to discover models for the host's signed-in account. Disabling it keeps `providers.codex-cli.models` overrides in `models.json` but removes them from the model list. Re-enabling applies overrides only to models available to the current account.

- `contextWindow` is the usable context. The Agent converts it using the model's reported percentage for this Codex thread only, without editing global settings. `maxTokens` reserves context space. Smaller budgets also guide the model's reply length. Codex CLI does not enforce a hard output cap; actual usage can exceed this budget.
- `supportsAudio` and `supportsVideo` in `future models --json` describe direct inputs. Only Codex models that advertise audio receive inline audio. Models supporting original image detail can receive images up to 6,000 pixels on the long edge and 10 megapixels, subject to file and encoded size limits.
- Videos are passed by path. For visual questions, a vision model can sample frames using local FFmpeg when the session permits `shell` and `view_image`. Samples may miss brief actions and do not establish what was audible.

### Updating Codex estimates

The [bundled GPT price list](../../agent/src/models/builtin/gpt-usd.json) supplies defaults. To update a model without rebuilding, merge a `pricingUsd` row into its entry under `providers.codex-cli.models` in `~/.future/agent/models.json`, then reload models or restart the Agent. Do not replace the whole file. Example entry:

```json
{"id":"gpt-6-luna","pricingUsd":{"input":0.1,"output":0.5,"cacheRead":0.01,"cacheWrite":0.125,"cacheWrite12h":0.25,"longContext":{"after":272000,"input":2,"output":1.5},"fast":2,"flex":0.5}}
```

The row replaces the whole tariff. The first four fields are required USD prices per million tokens; `cacheWrite12h` defaults to the short write rate `cacheWrite`. Above `longContext.after` total input tokens per request (including cache), multiply input and cache prices by `input` and output by `output`. Optional `fast`, `ultrafast`, `flex` multipliers default to 1. Invalid rows fall back to bundled rates. Existing `cost` fields are final CNY overrides, including zero. Updates do not reprice in-flight or historical requests or change subscription charges.

## Exit, restart and updates

- Exiting an embedded owner stops every client's active, queued and approval
  work, including CLI/TUI conversations. GUI prompts when work exists or activity
  cannot be established. Confirmed force quit performs cleanup before exit;
  other clients observe cancellation or disconnection.
- Attached external Agents survive. Desktop cancels its own submitted runs and
  closes its remote entry; other clients and the service continue running.
  Queued work and work whose status cannot be confirmed retain ownership until
  a terminal event or verified terminal state, so collector failures cannot
  silently omit them from exit cancellation.
- External cancellation must verify that exact run's terminal state. Timeout,
  disconnect or another run's terminal is not success. Unconfirmed runs preserve
  diagnostics and block update, reset and restart. Forcing Desktop to exit cannot
  guarantee cancellation on an unreachable external service.
- Host-mode Ctrl+C and Unix SIGTERM/SIGHUP perform bounded shutdown. Credentials
  and completed pairing remain available for the next launch.
- Updates download, verify signatures and confirm interruption before full
  cleanup. Failed cleanup forbids installation and another Agent in the same
  process. Restart likewise requires the previous service to finish cleanup.
- OS force termination, crashes and development-tool interruption can bypass
  coordinated shutdown. Existing transaction recovery and permission GC apply
  on startup. Never delete databases, WAL, lock files or capability metadata as
  a startup repair.

On Windows an independent observer waits for Desktop exit before running the
installer. Installation failure restarts the old program only after complete
restoration; incomplete rollback preserves diagnostics for repair with a trusted
full installer. Replace portable files as a complete set to avoid mixing CLI and
Desktop versions. See [Windows installer preflight](../internals/desktop-windows.md).

Exit, updates, reset and restart share one stop operation. Later requests neither
repeat cleanup nor extend its deadline. Cleanup runs in the background while the
main window remains responsive and displays stages; host mode reports stages to
stderr. The stop result has a twenty-second overall deadline. Timeout reports
failure and continues blocking installation/in-process restart; it does not
force-kill writers or unlock early. Normal exit offers a process-exit decision
after failure; explicitly forced quit logs failure and exits. Window close does
not interrupt an active maintenance handoff to the installer.

Exit can cancel startup during legacy-session import. Committed sessions survive,
unfinished transactions roll back, and incomplete reads are not recorded as
corrupt sources or a completed import batch. The next start resumes import.
Uninterruptible system I/O remains subject to the safety barrier; never delete
WAL or lock files to accelerate exit.

## Run status: the rail and the transcript

Whether a reply is still arriving is supplied by two clocks, and one window
shows both at once.

The conversation list follows the Host's `thread-streaming-updated`
notification: `thread_streaming_monitor_loop` samples the Agent's
`list_streaming_sessions` **once a second** and emits the set only when it
changes (`desktop/src-tauri/src/lib.rs`). A run that ends is therefore filed
under "Earlier" within about a second.

The transcript settled its own live reply — elapsed timer, "thinking", stop
button — only on the `thread-runtime-updated` push for that run, with two
backstops: the send watchdog re-reads the run row every **15 seconds**
(`useAgentThreadState.ts`), and a re-attached run re-reads it every **30
seconds** (`useRunReattach.ts`). A terminal push that never arrived therefore
left the pane drawing a finished run live for 15–30 seconds while the rail
already said the conversation was done; measured 2026-11-19, one such pane was
still ticking **47 seconds** after its run had settled. The shell now hands the
transcript the same one-second answer as `streaming`, and the pane re-reads the
run row when that answer turns `false`. A surface with no rail to read (the
panel cells) passes nothing, and keeps the push plus its two backstops.

**The run row is the authority, never the streaming set.**
`reconcile_streaming_observers` (`host/src/agent_bridge/observer.rs`) returns an
empty set when the Agent RPC fails, and `sample_thread_streaming_with` treats a
failed fetch the same way (`unwrap_or_default`). An empty answer means "no run
is streaming that we could see", not "no run is streaming": settling a live
reply on it would freeze the text as complete, take the stop button away and
leave the run billing. So the answer only triggers a run-row read; the status in
that row decides.

## Troubleshooting and logs

The default data root is `~/.future`; a valid absolute FUTURE_HOME replaces the
whole root. Desktop writes `app/logs/desktop.log`, foreground Host writes
`app/logs/host.log`, and both embedded and standalone Agent write
`agent/logs/agent.log`. Files are bounded JSONL with detailed test-build and
concise release defaults; see [Rust diagnostics](logging.md) for component
paths, retention and startup filters. Each Host start also preserves its previous
tail in `*.prev.log`. A
launch that panics appends the panic (UTC time, process, thread, `file:line`,
payload, startup step, best-effort backtrace) to
`<root>/app/logs/crash.log`, which is never trimmed — a windowless GUI launch has
no console, and panic exit 101 is not something Windows Error Reporting records.
Windows update recovery uses `<root>/app/logs/update-recovery.log`.

Desktop's `app/app.db`, `app/desktop.lock`, GUI single-instance scope, chat scratch
workspaces, pairing and device identity follow this same root. The default paths
and storage formats are unchanged. Earlier versions could leave Desktop data in
the default root while Agent data used an override. Those files are left intact:
this correction does not copy, merge or move them. Select the default root to
access its Desktop data; an override selects its own isolated Desktop state.

| Symptom | Action |
| --- | --- |
| External version incompatibility | Check the reported version/protocol; exit or upgrade the external service, then reopen Desktop |
| Held lock, unavailable service | Identify GUI/host/independent owners of this data root; exit normally or reboot if necessary; never delete the lock |
| Explicit endpoint unreachable | Check its address, service and user environment; remove an unwanted explicit override before reopening |
| CLI missing but Agent works | Restore a matching CLI beside Desktop or on absolute PATH; skills/maintenance require it, embedded hosting does not require another Agent process |
| Cleanup failure prevents update | Preserve diagnostics; exit related clients and retry; if persistent, reboot and use the full installer |
| The host killed the process (no error was printed) | A host OOM killer or a per-user CPU/memory budget sends SIGKILL, which cannot be reported in-process. The log keeps every startup phase up to the kill; then check the host records (`dmesg -T`, `journalctl -k`, or the node's own quota/job logs) |
| Installation failure without automatic reopen | Inspect recovery/installer logs and repair completely; do not launch mixed binaries or an incomplete rollback |

Update settings show the selected CLI path and version. Desktop probes
`future version --json` without initializing storage and validates the Agent
contract separately from tool capabilities. Different development commit
suffixes need not be incompatible. For missing, incompatible or capability-poor
tools, correct that path or restore a matching CLI; another Agent is not a fix.

Update phases and outcomes live at
`<data-root>/app/updates/<operation-id>/result.json`; `latest.json` selects the
latest operation. Windows observer readiness confirms handoff only. The durable
outcome determines installation success. The shutdown screen also displays the
result and permits restart only after installation or verified restoration,
subject to the cleanup gates. Unknown outcomes and incomplete rollback prevent
automatic retry or relaunch. Inspect the records and recovery log, then repair
with a trusted complete installer. After manual repair, explicit confirmation
in update settings preserves the original failure rather than claiming verified
success; an active observer still blocks acknowledgement. Retry downloads,
verifies signatures and cleans up again instead of executing leftover staging.

Report version, platform, service mode, error and relevant log excerpts. Remove
API keys and pairing links. `future doctor` helps diagnose the environment but
never authorizes bypassing instance ownership.

## Development entry points

Use `scripts/dev/start-desktop-macos.sh` or `scripts/dev/start-desktop-linux.sh`;
on Windows use `scripts/dev/start-desktop-windows.bat`, delegating to PowerShell.
These build/stage CLI tools and start Tauri; Desktop selects its service. The
iOS/Android launchers manage mobile development only, without a Desktop Agent.

`DRY_RUN=1` prints configuration only; `BUILD_CLI=0` skips CLI compilation;
`RUN_CHECKS=1` runs static checks without unit tests. DESKTOP_DEV_PORT selects the
Vite port: an occupied port fails without choosing another or killing its owner.
Relative CARGO_TARGET_DIR values resolve against the repository root and are
exported as absolute paths.

All three desktop launchers recover stale sccache failures in Cargo compiler
metadata before building. Cargo can store a failed `sccache rustc -vV` in
`<target>/.rustc_info.json` and replay that failure after sccache is healthy again.
CLI and Desktop normally have separate target directories, so one can keep
failing while the other builds successfully. The launcher checks both default
directories, or the explicit CARGO_TARGET_DIR, for failed probes with an explicit
`sccache: error:` diagnostic. It renames only that metadata file to a sibling
`.sccache-failure-<id>.bak`, preserving the original error, and lets Cargo regenerate
the metadata. Recovery paths and diagnostics are logged to
`.logs/rust-cache-preflight.log`.

This does not disable sccache, clear compilation caches, stop shared servers or
change global configuration. Healthy metadata, unrelated compiler errors and
custom wrappers remain intact. An ongoing permission/service failure still
requires fixing the actual execution environment; the launcher does not conceal
it by compiling without sccache. When invoking Cargo from an agent's restricted
sandbox, grant the build the permissions needed to access the configured cache
and local cache service.

Quit from the app for coordinated cleanup. Development-script Ctrl+C interrupts
the toolchain. Unix cleanup targets only this launch's process group and can
force termination after its deadline; it does not guarantee normal app cleanup,
scan/stop external Agents or edit databases/locks. The actual host entry point
handles Ctrl+C directly; see [host mode](desktop-host.md).

## Acceptance status

Desktop hosts the complete Agent in process by default; external connections,
independent CLI/TUI use, tool capabilities and storage formats all remain
available, and exiting an embedded owner interrupts that owner's other clients.

Three-platform native lifecycle CI, offline Windows update fixtures, macOS ad-hoc
packaging and Linux/Windows daily unsigned package checks have passing records.
Release signing/notarization, real installation/upgrades/rollback, complete GUI
tool interaction, native Linux Bubblewrap and performance comparisons remain
separate acceptance. Code cleanup is not release approval. Evidence and open
checks are in the [development plan](../architecture/embedded-agent-development.md).
