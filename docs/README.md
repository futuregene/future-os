# FutureOS Documentation

> [中文索引](README.zh-CN.md) · Start with the [wiki](wiki/en/Home.md) for everyday use or the guides below for setup and troubleshooting.
> Architecture and design pages retain earlier proposals. Check their status and baseline before citing results.
>
> Every user-facing document under `docs/` ships in two languages (`name.md` = en,
> `name.zh-CN.md` = zh); the agent task records under `testing/` are the
> deliberate English-only exception. `scripts/docs/check-docs.py` enforces
> directory placement, bilingual pairing, links, script-path references and
> fences. Historical archives under `archives/` keep their original dates and
> commit boundaries.

## Guides (`guide/`)

| Doc | What it covers |
|---|---|
| [Build & Install](guide/build-and-install.md) ([中文](guide/build-and-install.zh-CN.md)) | Prerequisites, per-platform toolchains (macOS / Linux / Windows), `make` targets, GUI packaging, `future-goal` install, skills install |
| [Continuous integration](guide/ci.md) ([中文](guide/ci.zh-CN.md)) | Affected-project selection, dependency graph, shared runners, merge gate and manual specialty suites |
| [TUI](guide/tui.md) ([中文](guide/tui.zh-CN.md)) | The terminal UI (`future tui`): the full-screen layout, keys and mouse, the commands the palette runs, and what is wired to the agent |
| [Channels configuration](guide/channels-config.md) ([中文](guide/channels-config.zh-CN.md)) | Unified reference for `~/.future/channels/config.json` (agent / providers / Feishu / DingTalk blocks, defaults) |
| [Channel providers](guide/channels-providers.md) ([中文](guide/channels-providers.zh-CN.md)) | Shared-bridge channels: capability matrix, per-channel config, maturity, diagnostics, proactive send |
| [Channel provider contract](guide/channels-provider-contract.md) ([中文](guide/channels-provider-contract.zh-CN.md)) | Adding a channel: the provider traits, the inbound/outbound boundary, config, errors, tests and coverage |
| [Rust diagnostics](guide/logging.md) ([中文](guide/logging.zh-CN.md)) | Component log files, distribution profiles, storage/history events and retention |
| [Client telemetry](guide/telemetry.md) ([中文](guide/telemetry.zh-CN.md)) | Opt-out usage summary for Future OS CN: trigger conditions, fields, frequency limits, crash reports and server contract |
| [Desktop Agent](guide/desktop-agent.md) ([zh](guide/desktop-agent.zh-CN.md)) | Embedded/external hosting, exit scope, CLI clients, run status across the rail and the transcript, development launchers, logs and update recovery |
| [Council](guide/council.md) ([中文](guide/council.zh-CN.md)) | Account and host selection, decisions, receipts, project memory, delivery and verification |
| [Host mode](guide/desktop-host.md) ([中文](guide/desktop-host.zh-CN.md)) | Foreground `future host` startup, platform login QR, pairing from `future remote devices add`, Ctrl+C, GUI-free server builds and troubleshooting |
| [Local model API](guide/model-api.md) ([中文](guide/model-api.zh-CN.md)) | Serve CLI models over OpenAI Chat Completions, restrict access and connect FutureOS as a client |
| [Self-hosted relay](guide/self-hosted-relay.md) ([中文](guide/self-hosted-relay.zh-CN.md)) | `future relay`: an account-free NATS relay for remote control, its threat model, coexistence with the official relay, and operator notes |
| [Hostname resolution](guide/dns-resolution.md) ([中文](guide/dns-resolution.zh-CN.md)) | How a static musl build resolves names when `/etc/resolv.conf` is absent — which clients attach the resolver, the candidate paths, `FUTURE_DNS_SERVER` / `FUTURE_RESOLV_CONF`, the NSS limits, and what is not covered (the NATS relay) |
| [Directory layout](guide/directory-layout.md) ([中文](guide/directory-layout.zh-CN.md)) | User vs project state, credentials, apps, scheduled tasks and legacy files |
| [Apps](guide/apps.md) ([中文](guide/apps.zh-CN.md)) | Local apps: one directory under `~/.future/apps/`, one shared TypeScript service on a loopback port, path-prefixed routing, app tokens, the backend contract, the CLI and the desktop entry |
| [Data backup and recovery](guide/data-backup.md) ([中文](guide/data-backup.zh-CN.md)) | `future data`: offline backup, verify, restore to the original home, resume/rollback after an interrupted restore, and the startup fence |
| [Run-journal cost and reclamation](guide/run-journal.md) ([中文](guide/run-journal.zh-CN.md)) | What `run_events` costs in `agent.db`, measured read timings at 4.4 GiB vs 1.3 GiB, `future session journal --reclaim`, the one-off `VACUUM`, and what it never touches |
| [Session history recall](guide/session-history.md) ([中文](guide/session-history.zh-CN.md)) | Single- and cross-session search, entry reads, byte paging and transcript filters |
| [Self-inspection](guide/self-inspection.md) ([中文](guide/self-inspection.zh-CN.md)) | Reading an agent's own state (settings, skills, tools, sessions) and the user–agent record, and changing global settings from the CLI |
| [Mobile latency diagnosis](guide/mobile-latency-diagnosis.md) ([中文](guide/mobile-latency-diagnosis.zh-CN.md)) | Mobile end-to-end latency measurement and diagnosis |
| [Screenshot harness](guide/screenshots.md) ([中文](guide/screenshots.zh-CN.md)) | Rendering the real desktop/mobile UI against demo data to produce screenshots, feature diagrams and illustrated documents without a display |
| [UI harness](guide/ui-harness.md) ([中文](guide/ui-harness.zh-CN.md)) | Driving the real desktop UI against a real `app.db` snapshot: recorded operations, multi-channel observations, model-assisted findings, reports and approved issue drafts |

The repo-root [README](../README.md) ([中文](../README.zh-CN.md)) is the
entry point; the [wiki](wiki/en/Home.md) is the user-facing app guide.

## Architecture (`architecture/`)

| Doc | What it covers |
|---|---|
| [FutureOS 10× plan](architecture/experience-10x.md) ([中文](architecture/experience-10x.zh-CN.md)) | Proposed performance and usability targets. Later [benchmarks](../benchmark/tenx/README.md) cover individual components, not overall acceptance |
| [10× technical design](architecture/tenx-design.md) ([中文](architecture/tenx-design.zh-CN.md)) | Proposed cache budgets, Worker deltas, history reads, viewport, remote recovery, interaction states and memory feasibility |
| [Goal Control Plane](architecture/goal-control-plane.md) ([中文](architecture/goal-control-plane.zh-CN.md)) | `future-goal` — goals/todos/gates/monitors, should-run kernel, quota, event sourcing, delivery closure, multi-agent, supervisor/worker messaging, web dashboard |
| [Long-Run Evidence Ledger](architecture/long-run-evidence-ledger.md) ([中文](architecture/long-run-evidence-ledger.zh-CN.md)) | Accountability record for long-range goal-plane goals — wall clock, spend, validation results, explicit boundaries per closed goal |
| [Scheduled tasks](architecture/tasks.md) ([中文](architecture/tasks.zh-CN.md)) | Prompt and command tasks, triggers, full-permission execution, scheduling kernel and run ledger |
| [Persistent execution design](architecture/persistent.md) ([中文](architecture/persistent.zh-CN.md)) | Shelved prototype; see the [implementation and acceptance record](architecture/persistent-implementation.md), not a current command reference |
| [Fusion development design](architecture/fusion.md) ([中文](architecture/fusion.zh-CN.md)) | Run-scoped `/fusion` discussion policy, read-only inner discussion, shared settings, durable review/debug records and a Desktop discussion-detail panel, with desktop/mobile/terminal support on Windows/macOS/Linux hosts |
| [Bots and bot groups](architecture/bots.md) ([中文](architecture/bots.zh-CN.md)) | Design draft, implementation not started: the v1 minimal slice — one bot with a private conversation, one group with an owner and `@` routing, serial execution and a durable transcript; shared agent, tables in `app.db`, one-shot group turns, and a seven-day usage-based go/no-go check |
| [SQLite migration](architecture/sqlite-migration.md) ([中文](architecture/sqlite-migration.zh-CN.md)) | Agent/desktop SQLite storage layout and migration policy |
| [Streaming storage development plan](architecture/stream-storage-development.md) ([中文](architecture/stream-storage-development.zh-CN.md)) | Implementation and local acceptance (2026-10-27), [layout contract](architecture/compact-stream-layout.md) and [superseded draft](architecture/stream-storage-development-unreleased-2026-10-26.md) |
| [Storage space baselines](architecture/stream-storage-space-baselines.md) ([中文](architecture/stream-storage-space-baselines.zh-CN.md)) | Preserved original survey, both previous synthetic samples, actual-layout audit and in-memory model |
| [Desktop embedded Agent development plan](architecture/embedded-agent-development.md) ([中文](architecture/embedded-agent-development.zh-CN.md)) | Complete in-process Agent, service/host lifecycle, locks, shutdown, updates/installers, development tooling and phased acceptance |
| [Automatic update transactions](architecture/automatic-updates.md) ([中文](architecture/automatic-updates.zh-CN.md)) | Shared state machine, prepared platform executors, crash recovery, startup confirmation and CI acceptance |
| [Agent startup arbitration](architecture/agent-supervision.md) ([中文](architecture/agent-supervision.zh-CN.md)) | Who starts the Agent in one data root: instance-lock arbitration between `future agent` and `future host`, yielding instead of failing, bounded waits, a crash-loop breaker, and why the TUI only attaches (D11) |
| [Response outcomes](architecture/response-outcomes.md) ([中文](architecture/response-outcomes.zh-CN.md)) | End-of-response outcome semantics (stop / refusal / filter / pause) |
| [goal/](architecture/goal/README.md) | The `future-goal` crate: [architecture](architecture/goal/ARCHITECTURE.md) (en/zh), [upstream attribution](../orchestration/goal/UPSTREAM.md), [decision-kernel snapshot](architecture/goal/snapshots.md) |
| [Shared packages](architecture/packages.md) ([中文](architecture/packages.zh-CN.md)) | `packages/` conventions: npm/workspace packages and crate boundaries |
| [Remote package development plan](architecture/remote-package-development.md) ([中文](architecture/remote-package-development.zh-CN.md)) | Rust and TypeScript protocol, client and server extraction, host integration and staged acceptance records |
| [Remote download tiers](architecture/remote-download-tiers.md) ([中文](architecture/remote-download-tiers.zh-CN.md)) | A desktop save-as is not a phone download: per-client ceilings (10 MiB phone, 512 MiB desktop), what the desktop tier drops, the matched refusal an old host answers, and its acceptance evidence |
| [Headless package development plan](architecture/headless-package-development.md) ([中文](architecture/headless-package-development.zh-CN.md)) | Implemented `future host` entry, GUI-free `future-host` library, shared backend, data compatibility, test ownership and build/release migration |
| [Channel test coverage](architecture/channels-test-coverage.md) ([中文](architecture/channels-test-coverage.zh-CN.md)) | What the channel framework's tests promise, and the handful of lines that are deliberately not covered, with the reason for each |
| [RPC crate](architecture/rpc.md) ([中文](architecture/rpc.zh-CN.md)) | `packages/rpc` — the protobuf wire contract (single source of truth) |

## Design (`design/`)

| Doc | What it covers |
|---|---|
| [Workspace & conversation pagination and archive](design/workspace-thread-archive-and-paging.md) ([中文](design/workspace-thread-archive-and-paging.zh-CN.md)) | Finalized design: tree-level archiving with a uniform no-active-runs rule, workspace archive with container wake, read-only archived details, first-archive guide, and keyset pagination for the workspace list, workspace conversations and chats |
| [Conversation archive cleanup and automatic archiving](design/archive-run-log-cleanup-and-auto-archive.md) ([中文](design/archive-run-log-cleanup-and-auto-archive.zh-CN.md)) | Implemented run-log cleanup and idle archiving: activity checks, exclusions and restore grace |
| [Council design](design/council.md) ([中文](design/council.zh-CN.md)) | To-dos, native interaction, context, execution boundaries and scoped improvements |
| [Choice cards in a reply](design/choice-cards.md) ([中文](design/choice-cards.zh-CN.md)) | Finalized design: the model appends a `futureos-choice` fence, the answer lands in the composer draft (pick nothing / change it / add text / send as is), one implementation across desktop, mobile and remote; with real-interface samples and a three-way style comparison |

## Internals (`internals/`)

Per-module working docs for the desktop app and the mobile client: product
semantics, data models, platform sandboxes, connection and remote behaviour,
context compaction, the mobile build and its platform parity notes, and the TUI
test harness conventions.

- [desktop/](internals/desktop/PRODUCT.md) — product semantics, data model (`ER.md`), colors, sandbox (macOS/Windows/Linux), connection & remote, embedded terminal, compaction (see `desktop/CLAUDE.md` for the document map)
- [compaction/](internals/compaction/compaction.md) — runtime context compaction: the two strategies and their parameters, the production request shape, the developer map (`compaction-development.md`), retrieval interfaces, and the two experiments — closed book (`compaction-closed-book-experiment.md`) and open book (`compaction-open-book-experiment.md`)
- [mobile/](internals/mobile/README.md) — mobile build/TestFlight, iOS platform parity, streaming-sync design and measurements, HarmonyOS compatibility (the dated audits and measurement reports are in `archives/verification/`)
- [skill_reco/](internals/skill_reco/harness.md) — skill recommendation over the gateway's `decider` route: the decision model's [evaluation](internals/skill_reco/evaluation.md) (originally Jev), its [harness](internals/skill_reco/harness.md), the [integration plan](internals/skill_reco/integration-plan.md) (a historical design record) and [scoring another decision model](internals/skill_reco/decider-comparison.md) on the same set
- [agent/](internals/agent/README.md) — module map of the gRPC backend (`agent/`): the turn loop, tools, LLM layer, sessions, sandbox, and what to read before changing each one
- [host](internals/host.md) — module map of `future-host`, the GUI-free shared backend (store, agent bridge, tasks, remote, identity)
- [Desktop NATS bridge](internals/desktop-nats.md)
- [Windows installer/update](internals/desktop-windows.md)
- [Provider protocol tests](internals/provider-protocol.md)
- Desktop topics: [Vibe panel](internals/desktop/VIBE.md), [earlier compaction design](internals/desktop/CONTEXT_COMPACTION.md). See [history retrieval](internals/compaction/compaction-retrieval-mechanisms.md) for the runtime path.
- Mobile topics: [Open In](internals/mobile/open-in.md), [dialog audit](internals/mobile/dialog-audit.md).

## TUI design (`tui/`)

| Doc | What it covers |
|---|---|
| [Workbench TUI spec](tui/workbench-spec.md) ([中文](tui/workbench-spec.zh-CN.md)) | The historical v1 design record behind the [terminal UI](guide/tui.md): layout decisions, mouse and keyboard contracts, type names and the original acceptance commands. It records how the surface was built; current behaviour lives in the guide and `tui/src/workbench/` |
| [Workbench captures and verification](tui/verification.md) ([中文](tui/verification.zh-CN.md)) | Historical frame index and reproduction steps. See the [TUI guide](guide/tui.md) for current controls |
| [Interface text that never reached the table](tui/i18n-homeless-strings.md) ([中文](tui/i18n-homeless-strings.zh-CN.md)) | The guard that fails a build when the workbench draws chrome it did not take from `workbench/i18n.rs`: what it reads, what it cannot see, the English-only text it froze on the way in, and the port list for the branches that left before the table |

## Wiki (user-facing app guide)

- English: [Home](wiki/en/Home.md), [Installation](wiki/en/Installation.md),
  [Quick Start](wiki/en/Quick-Start.md), [Using FutureOS](wiki/en/Using-FutureOS.md),
  [Settings](wiki/en/Settings.md), [Sandbox](wiki/en/Sandbox.md), [Remote](wiki/en/Remote.md), [Skills](wiki/en/Skills.md),
  [Scheduled tasks](wiki/en/Scheduled-Tasks.md),
  [CLI](wiki/en/CLI.md), [FAQ](wiki/en/FAQ.md),
  [Feishu](wiki/en/Feishu.md), [DingTalk](wiki/en/DingTalk.md),
  [Models](wiki/en/Models.md) *(auto-generated — do not edit by hand)*
- 中文: [首页](wiki/zh/Home.md), [安装](wiki/zh/Installation.md),
  [快速开始](wiki/zh/Quick-Start.md), [使用 FutureOS](wiki/zh/Using-FutureOS.md),
  [设置](wiki/zh/Settings.md), [审批与沙箱](wiki/zh/Sandbox.md), [手机远程](wiki/zh/Remote.md), [技能](wiki/zh/Skills.md),
  [命令行工具](wiki/zh/CLI.md), [FAQ](wiki/zh/FAQ.md),
  [飞书](wiki/zh/Feishu.md), [钉钉](wiki/zh/DingTalk.md),
  [模型目录](wiki/zh/Models.md) *(自动生成)*

Both language trees also carry the `_Sidebar.md` / `_Footer.md` navigation pages.

## Packaging readmes (`dist/`)

These files are copied verbatim into the release packages as `Readme.txt`: the
unsigned macOS test DMG, the Windows portable zip and the Linux portable
tarball. They are **live artifacts** — edit them only together with the
packaging pipelines, and note that the release workflows and the `scripts/build/`
scripts reference this exact path, so the directory cannot be renamed without
updating `.github/workflows/build-{macos-signed,windows-signed,linux}.y*ml`.

- [readme-macos.txt](dist/readme-macos.txt) / [en](dist/readme-macos-en.txt)
- [readme-windows.txt](dist/readme-windows.txt) / [en](dist/readme-windows-en.txt)
- [readme-linux.txt](dist/readme-linux.txt) / [en](dist/readme-linux-en.txt)

## Archives (`archives/`)

Historical audit snapshots; their conclusions apply only to the recorded
dates/commits, not current source. Kept for provenance — do not rewrite them
to match today's code.

- Model catalogue: [source samples used in regression tests](archives/bughunt/model-output-provenance-20260911.json) and [unmatched records](archives/bughunt/model-output-unmatched-20260911.json).
- Security reviews: [Unix sandbox](archives/verification/unix-sandbox-audit-2026-09-14.md) and [remote E2EE](archives/verification/remote-e2ee-20260913.md).
- Mobile checks: [Markdown rendering](archives/verification/markdown-rendering-audit.md), [browser sync](archives/verification/streaming-sync-browser-measurement.md), [cached reopen](archives/verification/streaming-sync-warm-measurement.md), [performance and energy](archives/verification/performance-energy-2026-09-16.md), [caching and scheduling](archives/verification/remaining-performance-2026-09-16.md).
- [testing/](archives/testing/) — superseded coverage-campaign task-record
  snapshots, moved out of `testing/` whole and English-only under the same
  non-user-document exception

## Proposals (`proposals/`)

- [superagent-borrowing.md](proposals/superagent-borrowing.md) ([中文](proposals/superagent-borrowing.zh-CN.md)) —
  what to borrow from `deepseek-ai/dsh-superagent-prototype`, what not to,
  and the cost, acceptance and rollback of each candidate. **Not started**:
  every item waits on the owner's decision.

## Maintainers (`maintainers/`)

- [wiki-prompt.md](maintainers/wiki-prompt.md) ([中文](maintainers/wiki-prompt.zh-CN.md)) —
  generation prompt for (re)creating the wiki pages; defines scope, style and
  page inventory.

## Audits (`audits/`)

Use `audits/` for ongoing documentation reviews. Update the relevant guides when a review closes. Keep only evidence needed for reproduction or traceability in `archives/verification/`; use Git history for one-off investigations and handoffs.

## Testing records (`testing/`)

- [Headless unsigned downloads/results](testing/headless-unsigned-results.md) ([中文](testing/headless-unsigned-results.zh-CN.md)) — Verified dev payloads, public URLs, SHA-256, CLI/sidecar and static/old-Linux checks
- [Headless release acceptance](testing/headless-release-acceptance.md) ([中文](testing/headless-release-acceptance.zh-CN.md)) — Final successful CI evidence and deferred packaging, signing, installation, performance and same-candidate acceptance

- [testing/](testing/README.md) ([中文](testing/README.zh-CN.md)) — the
  per-module coverage campaign's task records: run identity, measurement
  command, uncovered lines, dimension evidence, waivers and open items.
  Agent-facing working notes, not user documentation, and English-only under
  the deliberate `PAIR_EXEMPT` exception in `scripts/docs/check-docs.py`;
  superseded snapshots are kept in `archives/testing/`.

## How the docs stay correct

- `docs/wiki/{en,zh}/Models.md` are generated by
  `make generate-models` (scripts/docs/generate_models.py) — never hand-edit.
- The wiki pages are authored to the scope in
  [wiki-prompt.md](maintainers/wiki-prompt.md): macOS/Windows/Linux desktop, Android/iOS
  Remote, platform-specific sandboxing, no separate TUI page, CLI named `future`.
  Transport details belong in troubleshooting/CLI and the repository guides.
- Verify changed claims against current source and update both languages.
  When either index lists a bilingual page, both must link to their own language version.
  Historical verification notes retain original evidence, not a permanent PASS.
- [Documentation check](../scripts/docs/check-docs.py): `make check-docs` (or
  `python3 scripts/docs/check-docs.py`) enforces placement, bilingual pairing, local
  links, wiki targets, fences and that every repo-internal `scripts/` path named
  in a current doc exists (Windows separators are normalised; a documented glob
  must match at least one file; `docs/archives/**` is exempt as frozen history).
  Two modes:
  - default — findings are errors; entries in `BILINGUAL_PENDING` are allowed
    and reported as a count, so a mid-migration tree can still be checked.
  - `--strict-pending` — final-acceptance mode: the debt list must be empty, so
    every document really has both languages.
  - `--scope docs/guide,docs/architecture` — report only findings about those
    paths, for working on one slice at a time. Findings are filtered by the
    file they are about, not by their wording.
- Every `.md` under `docs/` needs both languages (any new `docs/` subdirectory
  inherits this; `docs/wiki/` pairs by `en/`+`zh/` and `docs/dist/` by the `-en`
  suffix). `docs/testing/` and `docs/archives/testing/` are exempt as
  non-user documents (the coverage campaign's agent task records), and the
  `BILINGUAL_PENDING` debt list must be empty. Markdown outside `docs/` is
  allowed only for the paths in `WHITELIST`, and `EXTRA_PAIR_SCOPED` requires
  a pair for a few of them
  (`SECURITY*`, `THIRD_PARTY_NOTICES*`, `orchestration/goal/UPSTREAM*`, `scripts/README*`, `scripts/measure/mutation/README*`).
- `make test-docs-check` runs the gate's own regression tests, including
  negative controls (they fail if the checker stops detecting violations).
- Nothing runs the checker automatically: it is not wired into CI or
  `make lint`. Add it to a pipeline only as a deliberate decision.
