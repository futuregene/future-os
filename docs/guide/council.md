# FutureOS Council

[中文](council.zh-CN.md) · [Desktop Agent](desktop-agent.md) · [Host mode](desktop-host.md)

Council brings together decisions, deliveries and ongoing responsibilities across projects on one host. It does not combine conversations into one transcript or create a Goal for every request.

## Start with one assignment

1. Sign in and turn on Council in Settings for the intended host. It is off by default. A remote desktop or phone needs pairing, control and the host's `council_v1` capability. Changing machines never redirects outstanding work.
2. Use the inbox composer. Saving an **idea** does not call a model. **Explore** requires an Agent that disables tools for the turn. Models that cannot enforce this boundary are unavailable in that mode. **Delegate** requests execution. A **draft responsibility** is not an active monitor. For dictation use your system keyboard.
3. Check the destination project, conversation and workspace. With no project or conversation, a new assignment creates a project and defaults to a fresh chat directory. Select the actual workspace to change existing code. Continuing a conversation retains its model and cannot raise permissions. Routing and model suggestions do not dispatch work. References send IDs and titles only. Crossing projects requires an explicit destination and confirmation; the other project's memory is not copied.
4. Work through Today or open All. Selecting an option changes a draft. You can submit without typing. The host reconstructs the choice from the current question and the Agent checks it again at admission. Refresh or return to the conversation if it advanced, permissions changed or the Agent cannot handle conditional submission. There is no fallback to an ordinary text prompt. Use the original permission UI for tool approvals.

## Interactive briefs: try a scenario before deciding

Consider two print quotes: 120 plus 5 per copy, or 600 plus 3 per copy. Open the brief and switch between 100, 300 and 600 copies. At 100 the first option costs 280 less; at 600 the second costs 720 less. Open **Source and calculations** to inspect the assumptions. **Changing the estimate never selects, submits or calls a model.** Include the quantity in your note if you want the executor to use it.

### Producing this brief

Ask the Agent to put this data block immediately before an ordinary single-choice card. The card must use the two option IDs `mist` and `dusk` and make sense on a client without the calculator. These are example numbers, not actual quotes.

```futureos-estimate
{"version":1,"source":"Printer quote before shipping","quantity":"Copies","unit":"CNY","levels":[100,300,600],"rows":[{"id":"mist","fixed":120,"each":5},{"id":"dusk","fixed":600,"each":3}]}
```

This is a built-in mini app, not a code execution interface. The Rust backend matches each row to the original choice and computes `fixed + quantity × each`. Use nonnegative integers (minor units for fractional currency), 2–5 strictly increasing quantities, 2–6 options and at most 2 KiB of input. Unsafe totals, unknown versions, multiple choice or malformed fields fall back to the ordinary brief. Source labels are claims from the conversation, not independent verification.

The list shows summaries. The interactive component mounts only in review. All three clients use the same computed values; switching quantities needs no network round trip. There is no per-card process, port, polling loop, webpage or GPU context. A model cannot attach executable scripts, backend paths or URLs as capabilities. For a custom TypeScript service, create a separate [app](apps.md) rather than embedding server code in a brief.

## Receipts and results

- Saved means the host recorded an item. Accepted means a run exists, not that it succeeded or that a product passed review. If a reply goes missing, refresh and let the host reconcile the original request and session. **Do not submit a second copy.** Reconnecting does not repeat the action.
- A run excerpt is a review aid, not delivery. Record the actual build ID and evidence on the work. Verify that same build before recording acceptance. A different build or stale revision cannot stand in for it. Feedback targets one build; recording it does not authorize changes, sending or publishing. If a safe preview isn't available, use the original conversation to check attachments or request a test build.
- An answer to a question from a Council assignment links the new run to the original contract without overwriting its receipt. The host can bind verified inline text or a final answer of up to 64 KiB to a delivery. It checks the original digest again at verification. The preview does not open arbitrary paths from model output or execute scripts.
- Pausing a project blocks new dispatch and pauses its active responsibilities. It does not kill running conversations, undo external effects or change independent schedules. Resuming a project does not silently restart monitoring. Disabling Council or signing out does not stop existing runs.

## Memory, monitoring and model selection

Projects can span directories. Each conversation belongs to at most one project at a time. New assignments use the brief, participation preferences for this phase and relevant project memories. Local-only memories are neither sent to unverified models nor displayed to paired clients. A required constraint that cannot safely be supplied blocks dispatch. Forgetting prevents future retrieval, not retroactive removal from sent messages, source files or backups. Workspace `FUTURE.md` remains separate.

The host can propose a local note from an explicit verification, rework or failure record. There is at most one suggestion per work and 20 pending suggestions per project. Review the source and edit and save it on the host before it becomes active. A candidate does not enter a new assignment or automatically become a global model policy.

Save a draft responsibility, review the source conversation, target, criteria, freshness and expiry, then activate it explicitly. Rework and failure records apply to the matching build and conversation. User acceptance is a human judgment, not a technical pass or positive model sample. Without an independent check the host does not report healthy coverage. Criteria are not scheduled scripts. Missing fresh evidence means missing coverage. Recovery requires distinct evidence; repeated clicks are not independent checks. Paid inspections, autonomous repairs and automatic renewals are not enabled.

Configure a model pool by planning, implementation and review phase. Automatic selection uses available models within phase restrictions without changing existing conversations. Models restricted to local inference require proof of locality. Observation is the default. Model identity and final charges require evidence; missing charges do not count as zero. Project memory does not become global policy. Shadow comparisons do not dispatch extra runs. A candidate cannot receive live traffic without independent verification and budget authority. This version does not run model-generated policy code.

## Data and troubleshooting

The executing host owns a SQLite ledger per platform and account under `<FUTURE_HOME>/council/`, default root `~/.future`. The Agent still owns conversations in `agent.db`. Account scoping separates Council ledgers, not the underlying OS user's local conversation library. Do not edit tables, copy a live database or put credentials into memory. Phone drafts are scoped to a host and login on the device; they are not cloud synced.

Check host and control, sign-in and enablement, Agent connectivity, source availability, project pause, then receipt and build. Session discovery uses bounded batches of active, assigned and recent conversations, not the entire archive. Absence is not proof of completion or deletion.
