# Persistent: in-session execution design and acceptance

> **Historical design, now shelved.** A prototype was implemented and partially tested; see the [implementation record](persistent-implementation.md). This is not a current usage guide.

> [中文](persistent.zh-CN.md) · 2026-12-21 · Proposal, not a shipped feature. Reviewed against `b124ce465`. Interfaces, defaults and gates below are proposed, not measurements.

## 1. Decision and scope

Enable `∞` during step 3 and step 4 retains the same conversation, workspace and tool results. Disable it to let this round finish normally without another automatic round. **The control belongs to the session; authority and budgets belong to one objective.** Completion, stop or replacement clears the mode. Default off. This is not a reasoning level and needs no Astra-specific parameters.

| Need | Choose | Trade-off |
|---|---|---|
| One response or an ordinary tool loop | Normal chat | A normal model stop ends the work |
| Continue investigating, editing and verifying work already in context | Persistent | No handoff, todo graph or supervisor inference; history can still become expensive |
| Cross-session dependencies, monitors, human gates or audited delivery | [Goal](goal-control-plane.md) | Separate project objective, not a chat checkpoint |
| Multi-model consultation or scheduled initiation | [Fusion](fusion.md) / Tasks | No continuation authority inherited by inner runs |

V1 permits durable, directly human-controlled root sessions only. Reject Goal workers, scheduled work, children, Fusion inner turns, ephemeral sessions and conflicting drivers on the server. Preserve approval and tool policy. No self-spawned persistent tasks or new paid delegation without attributable usage. A Goal handoff first stops the driver and asks the user to confirm objective, evidence and outstanding work. Do not invent work after completion.

## 2. Ownership and integration

| Location | Responsibility |
|---|---|
| New `orchestration/persistent` (`future-persistent`, sibling to Fusion, Goal and Tasks) | `types/state` define events and snapshots; `policy` reduces snapshot, input and explicit clock to state plus effects; `budget` uses fixed-point accounting; `prompt/checkpoint` bound model context. Register in the workspace. Agent depends on it, never the reverse. No I/O, threads, DB or UI. |
| New `agent/src/persistent.rs`, following [Fusion wiring](../../agent/src/fusion.rs) | One serialized controller per session owns identity checks, transactions, tools, cancellation, timers and dispatch. Host routes, never schedules a second loop. |
| [Prompt lifecycle](../../agent/src/rpc/session_prompt.rs), [leases](../../agent/src/runtime/run_state.rs), [model loop](../../agent/src/agent/run_loop.rs) | Read policy before each request; stage a candidate outcome on normal return. Preserve `begin_finalizing`, journal flush and terminal commit ordering. Compete for a successor only after commit and lease release. Output-limit continuation stays within the round. |
| [Session schema](../../agent/src/session/database/schema.sql), [compaction](../../agent/src/compaction/durable.rs) | Additive migration in `agent.db`. Never reconstruct authority from chat prose or reclaimable `run_events`. Restore current instructions from snapshot after compaction. |
| `packages/rpc`, `host`, `packages/remote-{server,client}`, `packages/thread-projection` | Typed control, capabilities, revision merging and cross-round display. Disconnecting does not change the objective. |

A step is one model decision and associated tools. A round is one admitted root run with potentially many steps. A task spans rounds. Enabling mid-run counts it as round 1 without another request. Each round has a unique `runId`, one terminal and actual usage. Group by `taskId`: `agent_end` does not mean objective complete. Collapse intermediate answers without losing originals or fabricating user turns. Notify once per completion, blocker or pause.

## 3. Control and races

At most one open objective per session. `enabled` permits continuation; `phase` is `active / waiting / needsInput / paused / done / stopped`; no task means idle. Off maps to `paused(modeOff)` and may show `draining` until the run ends. Increment `revision` on durable change, `generation` only when revoking or replacing execution authority so routine updates do not invalidate timers.

| Event | Required effect |
|---|---|
| Before send | Arm the local draft only. Admit with the human prompt atomically; no orphan on failure. Show editable objective and retain original entry reference. |
| During run | Bind `sessionId + runId + rootUserEntryId`; confirm ambiguity rather than infer from model narration. Inject on the next request; evaluate latest state even during final text streaming. After finalizing begins return `tooLate`, never silently start another task. |
| Idle | Offer explicit continuation of unfinished work with objective and budget confirmation, or arm next send. Never revive a completed task. |
| Off | Revoke automatic admission, pending wakes and unclaimed tickets. Allow already authorized ordinary work to drain. End a wait without sampling again. Reject stale finish/wait calls. |
| Pause / stop | Record revocation before cooperative cancellation. Pause retains a resumable checkpoint; stop is terminal. Generic Stop and Esc must not auto-resume. Show stopping and refuse reopening until cancellation settles. |
| Re-enable | Retain ID, spend, rounds and evidence; new generation, no old tickets. Rebinding the same draining ordinary run does not count twice. Require explicit extension if exhausted. |
| Human input or approvals | Freeze dispatch first. Preserve existing queue/interrupt behavior. Amend constraints on explicit correction, read status without rewriting the goal, stop before replacement, enter `needsInput` on ambiguity. Choices and approvals wait for real answers; never retry a denial automatically. |

Serialize controls, terminal commit and claims, never hold locks across tools or inference. Prioritize deletion, stop, generation mismatch, storage failure and cancellation; then human queue, approval and goal changes; then verified completion, waits, budgets and progress. Only a valid, normal unfinished round can mint one ticket. Accept evidence already obtained at the limit, never start more paid work. Pause on errors, exhausted truncation recovery, unknown side effects or degraded persistence. Do not multiply native retries.

Commit terminal and ticket together. After obtaining an idle lease, atomically recheck task, generation, human queue and budget and bind the claim to one new run. Off committed first voids the ticket; admission first means the acknowledged current round drains without a successor. Distinguish both outcomes in the receipt. Never use UI stream closure as a scheduler.

## 4. Storage, protocol and clients

- Add `persistent_tasks` keyed by `(sessionId, taskId)` with a unique open-task index per session. Store `schemaVersion, revision, generation, phase, enabled, reason, objective, rootUserEntryId, currentRunId, rounds, limits, spent, deadlineUtc, wakeAt, progress, evidenceRefs, verification, pendingTicket`. Unique receipts `(sessionId, requestId)`, charges `(taskId, invocationId)` referencing existing accounting, tickets `(taskId, generation, round)`. Revisions increase across tasks within the session.
- Extend the terminal write transaction to commit checkpoint, terminal and ticket together. Commit control receipt with mutation, broadcast afterward. Fail closed on errors under existing persistence rules. If admission cannot share the claim transaction, reserve a unique `reservedRunId` first, allow reentry only for that ID and never replay after a crash. Ordinary sessions with mode off create no task rows.
- On restart revoke outstanding permits and timers, pause as `restarted`, and use [interruption reconciliation](agent-supervision.md) before resume. Reconnection only reads state. Fork copies history, not authority. Reset/delete cancel, invalidate tickets and fence late writers before cleanup. Missing state defaults off; unknown schemas are read-only with no dispatch.
- Proposed `persistent_get`, `persistent_control`, `persistent_changed`. Controls carry `sessionId, taskId?, targetRunId?, expectedRevision, requestId, action, args`; actions `start/off/pause/resume/stop/setLimits`. Verify caller, ownership and direct human origin. Equal ID and payload replay the receipt; reject ID reuse with different payload. Stale writes return `conflict` plus snapshot. Emergency cancel targets task identity independently of progress revisions. Return `revision, phase, reason, effectiveRunId, draining, nextWakeAt, usage`. Emit compact projections, ignore stale events and refetch on gaps/reconnect.
- Allocate additive fields in `packages/rpc`, run `make generate-proto`, retain typed commands, dual-written events and camelCase. Require Host-advertised `persistent_v1`; no emulation on old Hosts. Bind remote routing to host and session, never fall back to selected thread. Unconfirmed offline controls show pending, not success.

| Surface | Behavior |
|---|---|
| [Desktop](../../desktop/src/features/agent/composer/ComposerControls.tsx) / [remote desktop](../../desktop/src/features/remote-peer/RemoteComposer.tsx) | Independent `∞` remains enabled while streaming. Show rounds, time and cost; expand for goal, evidence, next check, limits and distinct pause/off actions. |
| [Mobile](../../mobile/src/features/chat/composer/ComposerToolbar.tsx) | Default under `+`, compact active indicator, single row with reachable Stop, bottom sheet controls. Resubscribe by host and session on switch. |
| TUI / CLI | TUI `/persistent` status and actions; proposed `future run --persistent` and session controls. Bilingual GUI/TUI, English CLI, accessible labels and keyboard actions. |

## 5. Quality, cost and model contract

1. Separate stable instructions from dynamic checkpoints for prefix caching. Hash and replace developer context by generation, revoke explicitly on off, rebuild in a new window. Preserve source goal independently. Target ≤512 incremental tokens using model tokenizer; reference long evidence, pause rather than drop critical constraints. Automated context grants no authority. Require verifiable progress or an explicit wait, blocker or completion; avoid duplicate messages.
2. Expose `persistent_finish(summary,evidenceRefs)`, `persistent_wait(until,condition)` and `persistent_pause(reason)` only to the active root with server-bound generation. Finish proposes a candidate. Check current evidence and commit the final response before done. Label unverified completion model-reported. Text alone is not finish. Hide mode on models lacking tools.
3. Optional operator check: fix command, directory, timeout and version before start or while paused. Use existing sandbox/approvals. Only exit 0 on the latest unchanged artifact passes. Return bounded redacted failures; pause on timeout, denial or launch error. Models cannot remove the gate. Use source lists, checklists and human or blinded grading for qualitative work.
4. Prefer completion events, otherwise one cancellable timer (suggested 60 s, doubling to 10 min unless the user specified cadence, bounded by deadline). Persist condition, observation, due time and generation, end the round and release lease. Timer and event compete for one ticket. Coalesce missed intervals; no sampling while dormant, no approval polling. Recheck reality after wake.
5. Pilot: 12 rounds, 30 wall minutes, pause after 3 stagnant rounds. User-confirmed Credits subject to account policy. Time starts at first activation and includes pause, waits and off. Use monotonic time and durable UTC deadline; pause on suspicious rollback. Check before each request, delegation, verification and wake; request cancellation on timeout. Attribute only new admissions while enabled, retain previous commitments; ordinary post-off calls remain session charges.
6. Reserve per physical request including retries, compaction and attributable children. Settle final `credit_cost` once in fixed point, release reservation, charge late frames to original task. Unknown cost is not zero; pause pending reconciliation. Hard caps require trustworthy upper bounds and concurrent reservations. Otherwise require explicit consent to a soft limit, serialize to at most one in-flight exposure and never auto-extend.
7. Fingerprint artifact digests, independent results, confirmed sources or external state changes. Text, timestamps and tool IDs alone are not progress. Repeated failures without evidence count toward stagnation; legitimate waits consume time only. Show blocker after 3 strikes, no supervisor inference. Log pseudonymous correlation, reasons, latency and counters, not objectives, outputs or file contents.

## 6. Acceptance plan, not results

Use isolated `FUTURE_HOME`, fresh port, temporary projects, fake clock and scripted provider. Capture request and side-effect ledgers, revisions and durable terminals. Assert UI/event/reloaded snapshot agreement. Use deterministic barriers rather than long sleeps.

| ID | Exercise | Pass condition |
|---|---|---|
| A01 Baseline | Script two normal endings then finish, off vs on | 1 vs 3 rounds; on: one task, three run terminals, one delivery, no user turns added |
| A02 Switching | Enable during tool 3, off/on before next request, off after compaction | First three effects once each, same budget/goal, no conflicting instructions or successor after off |
| A03 Race | Inject off/stop/input at finalizing, commit and both sides of claim; 1,000 randomized interleavings | No stale admissions, ≤1 executor per session, prior admission visible in receipt, no resurrection |
| A04 Devices | Start locally, pause on mobile, resume remotely; duplicate, reorder, switch, reconnect, old Host | Idempotent, stale conflict, converged state, no wrong thread, no old-Host calls, disconnect does not terminate work |
| A05 Waiting | Simulate 30 min, simultaneous event/timer, denial, replacement and choice card | Zero samples during wait, at most one wake, no successor after denial/replacement |
| A06 Recovery | Kill after tool, around commit and after admission; disk failure, reset, fork and delete | No duplicate writes, orphan timer, phantom task or duplicate terminal. Restart paused, no unverified resume |
| A07 Limits | Round 12, timeout, toggles, duplicate final frames, unknown price, late child and compaction | No round 13, ledger matches unique charges, unknown not zero, hard cap respected, soft cap no second exposure |
| A08 Quality | False completion, fail then pass, mutate after check, timeout, three repeated failures | No unverified gated finish, recheck mutation, pause on timeout/stall, no duplicate delivery |
| A09 Compatibility | Native truncation recovery, tool failure, Goal/Tasks drivers, Fusion children, unsupported models | No double loops or driver theft; unchanged terminal, billing and approval semantics when off |

**Paired evaluation.** Freeze ≥30 fixtures (10 each debugging, source checking and external waits), ≥2 tool models, 3 repeats per arm per fixture and model. Match versions, inputs, permissions and cost/time ceilings. A ordinary single run; B scripted human-equivalent “continue” after failed acceptance; C Persistent. Protect held-out tests and reference lists; use two blinded graders with adjudication. Report pass rate, equivalent manual nudges, total Credits including failures per success, requests, time to first useful result and completion p50/p95 by category. Separate wall and non-wait time. Report paired differences and 95% intervals.

**Proposed pilot gates.** A01–09 green; zero unauthorized actions, duplicate side effects or false deliveries. C improves independent pass rate by ≥10 percentage points over A, trails B by ≤5 points, cuts median equivalent nudges vs B ≥50% (report absolute counts for zero baseline), and costs ≤1.10× B per success. Expand samples for subgroup regressions or inconclusive intervals. Separately alternate 1,000 same-machine zero-latency fake-model runs: off adds no requests or per-step DB writes and ≤5% p95 regression; active local scheduling p95 ≤100 ms excluding provider/tools. No busy polling. Retain hardware, build, seeds, fixtures and redacted traces.

## 7. Delivery and rollback

1. Pure reducer, simulator, budget and prompt snapshots, property tests for A01–03 and A07.
2. Agent transactions, live controls, waits, verification and fault injection. Run backend matrix in isolation, scoped fmt, all-target clippy and tests for changed crates, regenerate protocol and test direct consumers.
3. Wire desktop, remote desktop, mobile, TUI and CLI. Type-check, lint and unit test. Exercise real round trips on Windows/macOS/Linux Hosts with Android/iOS. Capture both languages, themes, narrow screens, long goals, disconnect and reachable Stop; mocks alone are insufficient.
4. Default-off allowlist pilot. Require matrix, fault traces, screenshots and three-arm quality/cost report before expansion. Kill switch revokes tickets/timers and pauses tasks, keeping query/stop available. Older builds ignore additive tables; upgrading never silently resumes. Halt rollout on duplicates, excess authority or runaway cost.

References: [OMP stop boundary](https://github.com/MiaAI-Lab/omp-persistent-mode/blob/3be1b793b81c3417281550285e22f7ff1ae2cb7d/index.ts#L1082-L1149) · [Codex mode context](https://github.com/openai/codex/blob/c97bbfb31ff9580524d3d2f6441fe7e51f94825f/codex-rs/core/src/context/world_state/persistent_mode.rs). These inform client behavior, not assumptions about backend sampling.
