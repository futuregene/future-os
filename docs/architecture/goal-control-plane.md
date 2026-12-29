# Goal Control Plane (`future goal`)

> A local control plane that makes long-running AI agent work durable,
> governable, and verifiable — objectives, gates, todos, evidence, and quotas
> persist outside the chat; the agent executes one bounded turn at a time and
> a deterministic kernel decides what happens next.

> **Attribution.** `future goal` contains code derived from
> [LoopX](https://github.com/huangruiteng/loopx) (Apache-2.0) — see
> `orchestration/goal/NOTICE` and `orchestration/goal/UPSTREAM.md`. Future
> Goal is an independent downstream implementation maintained by FutureGene,
> not an official LoopX release, and not certified or endorsed by the LoopX
> project.

## Why it exists

A conversation loses context; a "keep an eye on this for a week" request
should not live in chat history. `future goal` turns the request into a
**durable goal**: a todo graph, human gates, per-step evidence, and a
verifiable definition of done — surviving sessions, restarts, and parallel
workers.

## At a glance

```
objective
   │
   ├─ todo graph (advancement / user-gate / monitor, --blocks dependencies)
   │
   ├─ human judgment needed? ──▶ ask one concrete question and wait (user gate)
   │
   ├─ safe to proceed? ──▶ kernel decision packet: run this todo / wait / replan / terminal
   │
   ▼
agent executes one bounded turn (gRPC) → writes evidence → kernel decides the next turn
```

> **The orchestrator is an AI agent; the control plane is its kanban + control levers.**
> The design principles — kanban not a rule engine, agent-as-orchestrator with
> observability/steer levers, users driving via the skill, CLI as the single
> interface, durable state over session memory — live in
> [`goal/ARCHITECTURE.md`](goal/ARCHITECTURE.md)
> and are not repeated here; this page documents the operational model.

## Core concepts

| Concept | Command | What it does |
|---|---|---|
| Goal | `init` | Project-local state at `<cwd>/.future/goal/`, event-sourced and replayable |
| Todo | `todo add/update/claim/complete/archive/supersede` | Classes: advancement / user-gate / user-action / monitor / blocker / coordination; `--blocks` dependency chains; `--priority`; `todo add --parent T` creates an immutable organizational parent link within the same goal (maximum three levels, independent of dependencies/completion) |
| Evidence | `todo complete --evidence` | **Non-empty, enforced**: closing a todo must state what actually landed (paths, attempt ids, measurements); `--force` is the explicit operator override. Closing an advancement todo also requires exit intent — `--no-follow-up` or `--successor <todo>`; a silent completion is rejected |
| Acceptance contract | `todo add --acceptance "tok1,tok2"` | Completion evidence must contain every token (case-insensitive) — the hard form of "done ≠ delivered" |
| Verifier | `todo add --verify "cmd"` | The kernel runs the command after each **run turn boundary**; only exit 0 lets that turn's todo complete (bounded by `--max-validation-attempts`). A machine-checkable gate for deterministic deliverables. **Not** for exploratory todos (research/report) whose correctness the kernel cannot judge — the orchestrator judges those by reading the artifact, and a manual `todo complete` deliberately does not re-run `--verify` |
| Write scope | `todo add --required-write-scope` | The write set a task declares. Checked twice: at claim time against peers' live leases, and **at authoring time against every unfinished todo's declaration** — adding a todo whose scope overlaps an open one (same path, or one an ancestor of the other) is refused, naming the occupying todo, its status, holder and scope, so the dispatching side renames and re-issues. The one release valve is the dispatcher sharing a scope on purpose: `--role supervisor --note "why"`. Every todo also records `created_by` (the role token, or `--created-by <id>`) — `role` alone cannot tell a dispatched todo from a worker's self-authored follow-up |
| Lease | `lease claim/renew/release/expire/status` | Who holds a todo and until when. **Lease liveness**: the holder's pid is recorded; a dead process's leases are auto-reclaimed — no manual cleanup after killing a worker |
| Gate | `gate resolve` | An open gate blocks its dependents; independent work can run and complete. `--global-gate` explicitly freezes all work. Gates are decision points, not work items: `todo complete` on a gate **bails and points at `gate resolve`** (the decision is recorded, never silently marked "done"). user-actions (non-blocking human to-dos) surface to the user without freezing the agent |
| Delivery closure | `delivery status/record/followthrough` | Completion lands in a pending `delivered` state; an operator resolves it as `verified/failed/rework`; unverified deliveries auto-derive a follow-up after 3 turns |
| Terminal & frontier | `frontier show` | Validated closure: todos done/superseded + closure intent + no acceptance gaps + no pending deferred work, with gap detail; also projects outcome segments, structured replan rules and bounded semantic history (N=50) |
| Dashboard | `ui` | Local read-only web dashboard on 127.0.0.1: goal cards, attention queue, kernel decision, todo DAG, workers/cost, run/event ledgers — live over SSE; mutations stay in the CLI |
| Quota | `quota should-run/usage/spend/decisions/evaluate` | The deterministic should-run kernel: scheduling, refusal reasons, and spend are all auditable |
| Scheduler | `scheduler tick/show/record-host-failure/ack/liveness/relay` | Monitor cadence, host-failure records, liveness heartbeats |
| Multi-agent | `agent onboard/list` | Register parallel-worker identities and workspace write sets; coordinate tasks using ownership, dependencies and leases |
| Worker observability | `worker tail` | Stream a worker's live turn log (`.live.jsonl`) as a condensed tool/usage view (`--raw` for verbatim) — the orchestrator's window into what a worker is actually doing, so it can steer / stop / let it run |

## Drive goals via the skill (recommended entry)

In most cases you won't type the CLI below — **use the `/future-goal` skill
and let the agent drive**:

```
You say "/future-goal keep an eye on X for a week"
   │
   ▼
Agent loads the future-goal skill (v4 driving manual)
   ├─ 1. `future goal status` first — continue an existing goal, never duplicate it
   ├─ 2. Confirm the plan with you (steps/model/thinking level) — unless your message already carries the full objective + constraints
   ├─ 3. `init` + decompose todos (dependencies via --blocks, hard checks via --verify/--acceptance)
   ├─ 4. Dispatch detached turns; watchdog notifications trigger evidence/budget review before relaunch
   ├─ 5. Correct a drifting worker via `todo update --text` (picked up at the next turn)
   ├─ 6. Routine steer waits for a boundary; add `--interrupt` only for urgent correction
   ├─ 7. Irreversible/expensive/user-only decisions → open a user gate and wait (scoped gates freeze dependents; global gates freeze everything)
   └─ 8. Close out: acceptance todo copies artifacts to the project root → validated closure (terminal)
```

**Skill vs CLI**: the skill owns "what to do when, how to decompose, how to
drive" (the orchestration layer); the CLI is the underlying mechanism (state
kernel + hard checks + decisions). The skill is a maintained v4 manual, kept
in sync with this page. Its source of truth lives in the **`skills` git
submodule** at `skills/builtin/future-goal/SKILL.md` (repo
[future-skills](https://github.com/futuregene/future-skills)); editing the
installed copy at `~/.future/agent/skills/` only affects the local machine —
change the submodule source (PR to future-skills, then bump the pointer here)
to ship a doc change.

## User workflow (zero to closure)

```bash
# 1. Run from the project directory (or set FUTURE_GOAL_ROOT), then create
future goal init --objective "..."
future goal supervisor register --goal G --session-id YOUR_CURRENT_SESSION_ID

# 2. Decompose — dependencies and hard checks together
future goal todo add --goal G --text "..." --priority P0 --verify "cargo check -p X"
future goal todo add --goal G --text "..." --blocks T1 --acceptance "attempt,scored"
future goal todo add --goal G --role user --class user_gate --text "Release gate" --gate-question "Ship it?"

# 3. Dispatch (one unique --agent-id per concurrent worker; review before relaunch)
# Fresh worker conversations inherit the registered supervisor as their parent.
# Nested delegation can override lineage with --parent-session CURRENT_SESSION_ID.
# This does not copy context or change the parent of an explicitly resumed session.
# A fresh worker session is named from its first answer (one extra model call,
# using the desktop app's titleLanguage); a resumed session is never renamed.
# Opt out with --no-title.
future goal run --goal G --agent-id mac-worker --model M --thinking-level L --max-turns 1

# 4. Human decisions
future goal gate resolve --goal G --todo-id GATE --decision "approve"

# 5. Observe and close
future goal ui                       # live web dashboard (http://127.0.0.1:7717)
future goal status --goal G
future goal worker tail --goal G --agent-id mac-worker   # watch a worker's live turn
future goal frontier show --goal G        # terminal judgement + gap detail
future goal delivery record --goal G ...  # verified / failed / rework
```

## Web dashboard (`future goal ui`)

`future goal ui [--port N] [--root DIR] [--no-open]` serves a local,
**strictly read-only** dashboard on `127.0.0.1` (default port 7717). It
replays the same event ledger as the CLI on every request and pushes
changes over SSE, so the page is always a faithful, live projection of
`.future/goal/` — and nothing else: the server only reads the goal state
root, and only GET endpoints exist (any other method is a 405). Mutations
(gate resolve, cancel, …) stay in the CLI — the page shows the exact
`future goal` command to run instead.

- **Overview**: fleet totals (active/terminal/cancelled goals, open gates,
  24h/7d runs/cost/quota slots), the attention queue (severity, waiting-on,
  recommended action), and per-goal cards sorted by triage order.
- **Goal detail** (tabbed): Board — the kernel's should-run decision
  (reason + code + waiting on), next action, spend/throughput (14-day
  sparkline, token/cost/slot buckets, 7-day outcome split), open gates,
  and the todo dependency DAG (layered, click-through inspector with
  verify/acceptance/lease/evidence detail); Todos — full table with
  per-todo runs/token/cost rollup and activity window; Workers — agent
  leases, heartbeats, liveness alerts, per-worker cost/token rollup,
  delivery closure, replan obligations, acceptance gaps; Runs — the run
  ledger (validation receipts, failure kinds, tokens, cost, evidence) +
  semantic history; Events — the raw event ledger.
- All state is projected from `.future/goal/` on every request; the
  dashboard holds no separate state and writes nothing.

## Bounded relay and offline evaluation

```sh
future goal quota evaluate --goal G --compare G2,G3
future goal report --goal G --agent-id A --to B --message "See table.md"
future goal report --goal G --agent-id A --kind blocker --message "Waiting for data"
future goal scheduler relay --goal G --agents A,B --todos T,U --max-turns 2 --max-parallel 2 --execute
```

The first three commands do not call a model. Evaluation compares recorded runs, elapsed time, failures, inferred retries, deliveries and cost against the first goal. Incomplete metering yields `null` totals and deltas; see `observed` for partial amounts. This is neither causal attribution nor a bill. Omit `--compare` for one goal.

Directed `--to` messages and `--kind finding|blocker` reports are read at turn boundaries, not interrupts or wakeups. Routing is not confidentiality. Reports, shared task snapshots and deltas are claims, not authority. Receipts retain a legacy preview alongside bounded Markdown and a journal pointer.

The last command can spend credits. It requires registered agent and todo allowlists, total turns (1–64), parallelism (1–16) and `--execute`. Declared writes must fit goal authority; use disjoint worktrees for parallel writers. The foreground scheduler orders eligible work by priority and dependency depth. It respects owners and can reuse idle identities for shared work, not their old conversations. Each todo is attempted at most once. A failure stops admission while in-flight turns drain. An empty result means no eligible assignments, not goal completion.

Throttling and gateway failures trigger a shared per-model cooldown within a store. An accepted run with uncertain effects requires inspection rather than another prompt. Explicit context-window overflow can rotate once within the existing turn budget without deleting history. The watchdog groups routine notices for 500 ms, bypasses this window for urgent notes, listens for local appends, probes file metadata across processes and patrols every 15 seconds. Incremental replay still verifies the entire file prefix.

## Completion receipts and contract enforcement

Both manual and automatic advancement completion require nonempty evidence and
all declared acceptance tokens. Automatic runs also require any configured
validator to pass. Missing evidence is a rejected handoff, not a successful model
turn; manual `--force` remains an explicitly recorded override. Tokens alone do
not establish factual correctness.

Automatic deliveries carry a JSON `task_delivery` receipt: goal/todo/worker/run/
session identity, validation, recent evidence, full-text journal path and the
number of other pending todos across all owners/classes. Read the artifacts before
recording `verified`. Closing a slice does not invent successors or announce global
completion; use `frontier show` for the latter. New live journals retain complete
reply `text_chunk.text`; in-memory and ledger summaries are bounded recent tails.

The watchdog delivers goal events; external scoring/compute results require an
explicit monitor/adapter. A queued external request is not a verified result.

## Hard checks first (conventions fail, gates hold)
- Empty-evidence closures are **refused** (fail-closed by default; `--force` opens)
- An advancement completion must declare its exit intent: `--no-follow-up` or `--successor <todo>`. The kernel does not invent a successor and does not accept a silent close
- `--verify` checks deterministic deliverables (e.g. compilation/file existence); use it where a meaningful machine check exists, not as a substitute for reviewing research correctness
- `--acceptance` turns "accepted by an external observable" into a hard check
- Lease liveness self-heals: dead-process leases are reclaimed automatically — relaunching workers needs no manual release
- Workspace guard: multi-agent write conflicts degrade to serial automatically
- Missing `write/edit` activity is advisory, not proof of no progress; shell calls and provider input phases do not inflate this proxy. Inspect artifacts and validation before intervening.
- Validators are asynchronous, drain both pipes, retain bounded diagnostic tails and time out independently (120s default; positive `FUTURE_GOAL_VALIDATOR_TIMEOUT_SECS` override). Unix uses `sh -c`, Windows uses `cmd.exe /D /S /C`.
- Manual completion records `completion_basis` in the delivery note: manual review or explicit operator override, never an implied machine pass.

## Bidirectional messaging (supervisor ↔ worker)

The supervisor (the orchestrator agent running the `/future-goal` skill) and
its workers exchange messages through the goal ledger — no in-process push
channel. Both directions ride the same event-sourced state:

- **Register the supervisor** (once per goal):
  `future goal supervisor register --goal G --session-id <supervisor-agent-session>`
  This binds the supervisor's agent session id to the goal; workers read it on
  `replay` and target their reports at it.

- **Down (supervisor → worker, durable guidance):**
  `future goal supervisor steer --goal G [--agent-id A] [--interrupt] --instruction "..."`.
  Routine guidance waits for a boundary; `--interrupt` additionally aborts the
  in-flight session. `ControlIssued` UUIDs and recipient-specific acknowledgments
  prevent cross-worker overwrite and broadcast loss. Acknowledgment follows
  durable completed-turn writeback; interrupted guidance may replay, so make it
  idempotent. Legacy single-slot steer events remain readable.

- **Up (worker → supervisor, persistent batched reports):**
  Gate/completion/failure/infra notes are ledgered first, including while the agent
  is offline. An independent watchdog coalesces up to 32 notes into an immutable
  batch and sends with `enqueue_coalescing`. Failed pushes retry the same request
  key and payload. Because a batch is a fire-and-forget state sync rather than a
  question, the batches that queue behind a busy orchestrator fold into ONE next
  turn instead of each starting (and usually being superseded) on its own; a batch
  arriving while the orchestrator is idle still runs immediately. Queue acceptance
  is not proof of supervisor action; reconcile current state before reacting to old
  notifications. `supervisor events` includes delivery pending state and
  control/batch receipts.

- **Infra stops + dead workers:** a transport loss (the agent host restarted,
  the event stream reset) no longer ends the worker: the turn is recorded as an
  infra failure — spend kept, failure reason kept, no repair budget charged — and
  the loop retries. Three consecutive transport failures on the same todo stop
  the run with an `infra_stopped` note (`transport_budget`), as does an
  incomplete-retry budget exhaustion. Before this, those turns never reached a
  writeback: the worker died mid-task, the turn left no ledger record at all,
  and the supervisor had to relaunch it (measured: 31 launches of one goal
  vanished this way).
  A worker that dies outright (SIGKILL / crash / host failure) executes no
  code. A run that reaches its exit path instead releases its own claim on the
  way out (a bounded segment that ends without completing its todo is not a dead
  holder), so what the watchdog reports is exactly the claim nobody is tending.
  The independent watchdog started by detached run/registration detects
  dead lease holders even when the last worker dies. It also flags verification
  pending for five minutes without requiring more paid turns. `scheduler tick`
  remains a supplemental check. After host restart, re-register or run
  `supervisor watch --goal G` under the host service manager (`--once` for one
  reconciliation); this is not an automatically installed boot service.

- **Watch a worker mid-turn:** the messaging above is turn-boundary driven.
  To see what a worker is doing *right now* (which tools it is calling, its
  token/cost burn), use `future goal worker tail --goal G [--agent-id A]
  [--lines N] [--raw]` — it renders the worker's `.live.jsonl` turn stream as
  a condensed tool/usage view. This is the observability complement to the
  steer/stop levers: observe first, then interrupt or redirect with full
  context.

## Goal state is CLI-first

The control plane is driven and observed through the **`future goal` CLI** —
goal state is project-local (`<cwd>/.future/goal/`), not attached to any one
client. The TUI, desktop GUI, mobile apps, and IM bots have no built-in goal
views; they drive the same control plane through the **`/future-goal`
skill**, which orchestrates `future goal` commands on the agent's behalf.
Because the state lives in the project and the skill runs through the agent
service, a goal started in one client (e.g. the TUI) can be driven from any
other (e.g. a Feishu chat).

## CLI surface (7 groups, 43 commands)

```bash
future goal registry        # every command (groups/commands)
future goal commands        # grouped by operator journey
```

Multi-verb commands (`supervisor`, `worker`, `todo`) expose per-verb usage:
`<cmd> <sub> --help` renders the exact verb signature (e.g.
`supervisor steer --help` → `--agent-id` + `--instruction`), and `<cmd>
--help` lists its subcommands — so an orchestrator can discover flags without
parsing a merged top-level line.

- **goal group** (7): `init` `cancel` `delete` `status` `ui` `models` `diagnose`
- **todo group** (6): `todo` `gate` `replan` `frontier` `lease` `task-graph`
- **agent group** (6): `agent` `scope` `lane` `supervisor` `report` `worker` (list / stop / **tail**)
- **ops group** (18): `version` `doctor` `history` `turn` `todo-event` `evidence-log` `backup` `authority` `profile` `quota` `scheduler` `store` `backfill` `privacy` `runs` `heartbeat-prompt` `worker-bridge` `run`
- **work-items group** (3): `attention` `inbox` `delivery`
- **cli group** (2): `registry` `commands`
- **canary group** (1): `canary`

## How it fits FutureOS

- **Agent service** (`future agent`, per-user local IPC by default, `--grpc-addr` to switch to TCP): `run` executes every turn through it over the same shared transport discovery as the TUI/CLI clients — the per-user local IPC endpoint by default, or an explicit TCP address via `FUTURE_GOAL_AGENT_ADDR` (authoritative: a failed explicit target is reported, never silently redirected to local IPC)
- **Any client through the skill** (TUI, desktop, mobile, Feishu / DingTalk): goal state is driven by the `/future-goal` skill orchestrating `future goal` commands — there is no native bridge-goal integration; gates surface as agent messages asking one concrete question
- **The `/future-goal` skill**: the driving manual for agents (v4, kept in sync with this doc)
- **State location**: `<cwd>/.future/goal/` (add to the project `.gitignore`)

## Further reading

- Install & build: [build-and-install.md](../guide/build-and-install.md)
- Evidence ledger: [long-run-evidence-ledger.md](long-run-evidence-ledger.md)
- TUI usage: [tui.md](../guide/tui.md)
- Skill source: [`skills/builtin/future-goal`](../../skills/builtin/future-goal) (git submodule → [future-skills](https://github.com/futuregene/future-skills/tree/main/builtin/future-goal))
