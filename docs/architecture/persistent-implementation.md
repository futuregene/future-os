# Persistent Mode Implementation and Acceptance Record

Design: [Persistent Mode technical design](persistent.md). Date: 2026-12-21.

## Implemented Scope

| Layer | Files | Content |
|---|---|---|
| Pure policy crate | `orchestration/persistent/` | State machine, hot switching, generation invalidation, objective/progress, time/round/Credits/stagnation budgets, bounded context; zero I/O |
| Agent adapter | `agent/src/persistent.rs` | Per-session SQLite task, restart-to-paused recovery, idempotent start, human/automatic prompt binding, two-phase finish, terminal decisions, timer generations, tools and events, workspace evidence-file content fingerprints |
| Agent tools | `persistent_update` / `persistent_finish` / `persistent_wait` / `persistent_pause` | Record evidence, declare completion, user verification command, wait without model polling, hand back to the user; exposed only while the current run belongs to an enabled persistent task |
| Runtime | `agent/src/agent/{mod,run_loop}.rs`, `rpc/session.rs`, `rpc/session_prompt.rs`, `rpc/commands/run_control.rs` | Recompute persistent context, tool visibility and budget preflight for every model request; `PersistentWake`, continuation admission, run terminal boundary; pause and clear the ticket when admission fails; Fusion child rounds are skipped |
| RPC | `persistent_get`, `persistent_control` | Snapshot and start/continueExisting/off/pause/resume/stop/setLimits/setVerification; `expectedRevision` conflicts; `persistent_changed` stream event |
| Host / remote protocol | `host/src/persistent.rs`, `host/src/remote_host/business/{mod,settings}.rs`, `packages/remote-protocol/` | Capability `persistent_v1`; `get_persistent` / `persistent_control` routed through remote settings to the Agent; schema, generated types and fixed features updated |
| CLI / TUI | `cli/src/commands/persistent.rs`, `tui/src/rpc/grpc_client.rs`, `tui/src/workbench/{live,mod,i18n}.rs` | Complete `future persistent` lifecycle commands; TUI `/persistent [status\|on <objective>\|off\|pause\|resume\|stop\|verify <command>]` |
| Local desktop | `desktop/src/features/agent/composer/SessionModesControl.tsx` | Composer `∞`; server-event and window-focus refresh, no fixed polling; rounds/Credits/pause-reason details, objective start, pause/resume/off/stop, `expectedRevision` |
| Remote desktop | `desktop/src/features/remote-peer/RemotePersistentControl.tsx` | Capability-gated `∞` and details menu calling remote `get_persistent` / `persistent_control` |
| Mobile | `mobile/src/features/chat/composer/PersistentComposerControl.tsx`, `ComposerToolbar.tsx`, `mobile/src/remote/RemoteContext.tsx` | Capability-gated `∞` and status sheet; objective input, budget/progress/pause reason, pause/resume/off/stop; refresh when the app becomes active |
| Documentation | this file | Implementation and acceptance evidence; real-model cost/quality comparison and device acceptance remain release gates |

Off by default; 12 rounds, 30 minutes, no Credits cap by default (set one per task when wanted). Off only cancels future automatic continuation; pause/stop interrupt the current run. Completing the objective exits persistent mode. Agent restart converts Active/Waiting to Paused while retaining objective and progress; an explicit resume is required, and a normal human message does not revive a paused task.

## Correctness Boundaries Completed in This Pass

- **Switching takes effect at the model-request boundary.** Every model request appends the complete current persistent context, filters persistent tools and runs the budget preflight; injection no longer happens only when the whole run starts. After Off, the old context and tools disappear on the next request; an in-flight request is not forcibly cancelled.
- **Pause is decoupled from human messages.** Human messages bind and count a round only for Active/Waiting tasks, never automatically resume Paused; casual follow-ups, status questions or the first message after restart cannot restart old work accidentally.
- **Two-phase completion.** After verification passes, `persistent_finish` writes only a `finish_pending` candidate; it becomes Done only when the round ends `completed`, the task is still enabled and its phase is Active/Waiting. Run failure or user off/pause clears the candidate, and a task changed during verification rejects the candidate write.
- **Budget and scheduling causes are visible.** Added `pause_reason` (`credit_limit`, `time_limit`, `enqueue_failed`, `error`, `user_off`, `restart`, etc.); resume clears it. Deadline and Credits limits are checked before each model request; reaching a limit pauses the task and is not overwritten by a run error. Failed continuation admission clears the ticket and pauses.
- **No-progress detection uses real artifact fingerprints.** `persistent_update` computes SHA-256 content digests for `evidenceRefs` that resolve to files inside the current workspace (at most 16 references and 32 MiB total; large files use 8 MiB from each end plus length). Content fingerprints replace summary wording plus reference names as the progress basis: rewording alone or re-reading an unchanged file accumulates stagnation, while a real file-content change resets it. Missing paths and plain `verify:` text still fall back to the textual fingerprint.
- **Client state is event based.** Local desktop uses authoritative server events; remote desktop, mobile and TUI share the same server state and are capability-gated by `persistent_v1`. `persistent_changed` is now a session-scoped event, so it is no longer dropped for targeting a sealed run journal.
- **Boundaries exposed by real launches are fixed.** `start` on an idle session launches the first round; `on --max-rounds` / `--max-minutes` now persist to task limits; `future persistent verify` accepts commands with spaces/flags and `on --verify` works; native 16-byte SQLite session keys are used for Persistent read/write, foreign keys and `run_status` instead of treating UUID text as the session primary key.

## Automated Acceptance Executed

| Item | Coverage and result |
|---|---|
| A01 baseline semantics | Policy tests prove a normal stop does not change state; Agent finalization continues only when Active+enabled and incomplete, and Done/Stopped do not continue. Pass |
| A02 hot switching | 1000 random switch/pause/resume/usage/progress operations preserve budget and invalidate generations; Agent persistence and request-context tests prove progress, objective and budget survive Off→Resume at step 3, and each model request switches context/tools. Pass (real model-lifecycle barrier stress remains a release test) |
| A03 terminal race (kernel) | Off/pause/stop increment generation; `claim_wake` compares generation; `pending_ticket` prevents duplicates; the existing single-run owner is reused; two-phase completion prevents a user switch from being overwritten. Pass (kernel; no real-barrier 1000-run server stress) |
| A04 multi-client | RPC snapshot/control, `expectedRevision` conflicts, idempotent start and session-scoped `persistent_changed`; CLI, TUI, local desktop, remote desktop and mobile entries share server state. Pass (types, component tests, protocol/route tests; no real-device round trip) |
| A05 waiting and human input | Future deadlines return Wait without consuming a model round; due checks coalesce into one wake; user input/approval takes priority; Paused is no longer resumed by a normal human message. Pass (kernel) |
| A06 recovery | SQLite persistence; previous-boot Waiting/Active become Paused with pending tickets cleared and objective/progress retained; failed verification does not mark Done; failed admission pauses. Pass (local DB; no per-point power-loss injection) |
| A07 budgets | 13th round rejected, wall-clock timeout, Credits limit rejected, 3 identical progress checks stagnate, pause time is not charged, re-enable does not reset spent budget; bound run records the cost baseline; pause reason is persisted. Pass (pre-request check; one in-flight model request can overshoot slightly; no per-token reservation) |
| A08 quality | User verification command fails first and then passes before Done; evidence references written back; explicit finish prevents plain text from ending the task. Pass (real local shell verification) |
| A09 compatibility | Fusion child rounds skip injection; Off reads one empty snapshot with no tools/continuation/timer; finalization attaches to the existing completion boundary and queue. Pass (module tests; no full Fusion/Goal integration scenario) |

## Cost and Prefix-Cache Follow-up (2026-12-22)

- **Verified bootstrap runs like a normal turn.** When an operator verification command is configured, the first round gets no Persistent system context, hides completion/pause/update tools (keeping only optional `persistent_wait`), and sends the plain user objective rather than a continuation wrapper. The host runs the fixed check on that committed round: exit 0 marks Done and evidence without another model request; failure records the error and output tail (up to 1,200 characters) and schedules the first full continuation with completion tools, so the model does not guess blindly and burn another round. A control winning during the check is preserved while the run's cost and ownership are retired. Offline tests assert an empty context and plain-objective prompt, and cover pass, failure diagnostics and tool selection.
- **Stable system prefix within a round.** The system context now contains only fixed rules, objective and verification command. Progress and round number stay at the end of each continuation message, so calling `persistent_update` or moving to the next round does not rewrite the cached system prefix. Regression test proves byte-identical system context across both mutations.
- **Credits are an explicit opt-in cap.** `PersistentLimits::default()` has `max_credits_micros = None`; rounds and elapsed time still bound unattended work by default, and a task cap can be set through control or CLI `future persistent on … --max-credits N`. The pilot passes `--max-credits` explicitly (default 5.0, evaluation only). One request already in flight remains able to overshoot; this is an admission cap, not a reservation.
- **Rounds include an attached initial run.** Enabling during an in-flight run now records it as round 1; previously `rounds` stayed 0 until continuation and could permit one free extra round. `hidden_tools` reads state once per request, avoiding the previous second snapshot read on the Off path.
- **Idempotent control receipts.** `persistent_control` accepts an optional `requestId` and stores its fingerprint plus response per session. Replaying the same request returns the original receipt without mutating again; reusing the ID with a different payload conflicts. Optional `taskId` / `targetRunId` reject controls aimed at a different task or stale run.

2026-12-22 from-start zero-overhead check (isolated Agent, independent verify, fixed workspaces; B is a normal run with scripted `继续` after failed verification; C starts with `persistent on --verify` before the first model request). All 12 valid runs passed independently; all C runs ended `done`, had `rounds=1`, and needed zero manual follow-ups.

| Model | B total | C total | C/B | Mean duration B → C |
|---|---:|---:|---:|---|
| DeepSeek Flash | ¥0.022530 | ¥0.018585 | **0.825×** | 14.42s → 11.66s |
| GPT-6.3 Astra | ¥1.426790 | ¥1.584162 | **1.110×** | 18.83s → 20.15s |

Astra report varied strongly (first C/B 1.309×); one repeat on that task was 1.009×. Combining all Astra samples gives B ¥1.921643, C ¥2.083642, **1.084×**. DeepSeek debug/report single samples were 1.088× / 1.223× and wait was 0.641×; C was faster on average and on both wait tasks (DeepSeek 21.5s vs 31.73s, Astra 23.53s vs 24.59s). With the prefix matching a normal run, Astra debug cache writes fell from roughly 10.4k to 5.3k, eliminating the first-turn cache rewrite.

The optimization removes first-round context/completion-tool overhead without adding model rounds or manual follow-ups, and wait latency did not regress. Small-sample totals are near/below 1.10× including variance, while individual tasks can still exceed it because of model output/step variance; this does not replace the 30-task × 3-run release study. The earlier 2026-12-22 low-cost check (DeepSeek debug/report about 1.57× / 1.67×) and the 2026-12-21 18-run pilot predate this change and remain as history.

Follow-up verification: `future-persistent` 15/15, agent `persistent::` 26/26, agent database base and historical-upgrade tests 27/27 (one pre-existing ignored), `future-cli` persistent-filtered lib check (no direct tests matched), offline all-target clippy with warnings denied for `future-persistent`, `future-agent`, `future-cli`, docs `--scope docs` check passed. The 2026-12-21 pilot table below predates these optimizations.

## Real-Model Pilot (2026-12-21)

On an isolated `FUTURE_HOME` and fresh port, `scripts/eval/persistent_pilot.py` ran 2 tool models × 3 tasks (fix tests, verify notes, wait for an external file) × A/B/C × 1 run each, 18 real runs total. A is a normal single run; B has the script send `继续` after independent verification fails; C enables Persistent on the same initial run with an independent verify command. Each group gets a fresh workspace, and its verifier is fixed before the task starts and cannot be rewritten by the tested model.

| Model | Group | Independent pass | Manual follow-ups | Total cost (CLI `costCny`) | Note |
|---|---|---:|---:|---:|---|
| gpt-6.3-astra | A | 2/3 | 0 | 1.3004 | wait task failed |
| gpt-6.3-astra | B | 3/3 | 1 | 1.4851 | wait task passed after one follow-up |
| gpt-6.3-astra | C | 3/3 | 0 | 3.8281 | all `done`; wait task had one automatic wake |
| deepseek-flash | A | 2/3 | 0 | 0.0251 | wait task failed |
| deepseek-flash | B | 3/3 | 1 | 0.0204 | wait task passed after one follow-up |
| deepseek-flash | C | 3/3 | 0 | 0.0308 | all `done` |

Observation: C completed the external-file task on both models without a manual follow-up, and the Persistent spent amount matched CLI session cost. The two simple tasks needed no continuation, and Astra's C cost about twice A (persistent context, finish tool and verification overhead), so persistent capability does not make every task cheaper. This is an 18-run pilot over three deterministic tasks, not the 30-task × 3-run release study, and is not enough for significance claims.

Raw results: [persistent-pilot-2026-12-21.json](persistent-pilot-2026-12-21.json); see the script header for the rerun command.

## Commands Executed

- `cargo test -p future-persistent --offline` — 14/14 passed (including artifact fingerprint taking precedence over wording changes).
- `cargo test -p future-agent --lib --offline persistent:: -- --test-threads=1` — 22/22 passed (including idle start, blob session keys, budget reasons, two-phase completion and content fingerprints).
- `cargo test -p future-remote-protocol --offline` — passed.
- `cargo test -p future-host --lib persistent_route` — passed.
- `cargo test -p future-tui --lib every_palette_entry_has_a_handler` — passed.
- `cargo fmt -p future-persistent -p future-agent -p future-host -p future-tui -p future-remote-protocol -- --check` — passed.
- `cargo clippy -p future-persistent -p future-agent -p future-host -p future-tui -p future-remote-protocol --all-targets --offline --locked -- -D warnings` — passed.
- Desktop `tsc --noEmit` and relevant `eslint` passed; PersistentControl Vitest 2/2, RemoteComposer 107/107 and i18n key checks 2/2 passed.
- Mobile `tsc --noEmit` and relevant `eslint` passed; PersistentComposerControl Jest 4/4, ComposerDock and RemoteContext regressions 94/94 passed.
- Mobile tests cover capability gating, pause with revision, resume after Off, and starting a new objective after Done.
- `python3 scripts/eval/persistent_pilot.py --models future/gpt-6.3-astra,future/deepseek-flash` (isolated Agent): 18 runs, 16 passed; C 6/6, B 6/6, A 4/6; C all `done`, and B needed 2 manual follow-ups total on wait tasks.

## Remaining Release-Level Acceptance

1. The designed 30 tasks × A/B/C × 3 runs across 10 debug, 10 source-check and 10 external-wait tasks is still outstanding; the 18-run pilot (3 task types × 2 models × 3 groups, [raw results](persistent-pilot-2026-12-21.json)) cannot support a 10 percentage-point gain or cost-gate claim yet.
2. Real control round trips, reconnect and screenshots for Windows/macOS/Linux Host × Android/iOS/remote desktop have not been executed; current cross-client evidence is type checking, component tests and protocol/route tests.
3. Real model-lifecycle terminal barriers, per-point power-loss injection and full Fusion/Goal integration scenarios remain.
4. Credits are checked before every request and settle after the in-flight response, so one in-flight model request can still overshoot the cap slightly; per-request and concurrent reservations remain unimplemented. No-progress detection now includes workspace file-content fingerprints, but full Fusion/Goal integration scenarios are still uncovered.
