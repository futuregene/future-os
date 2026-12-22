# AGENTS.md

Guidance for coding agents in this repository.

FutureOS: one AI agent everywhere — TUI, desktop (Tauri + React), mobile (React Native / Expo), CLI, and IM bots. Core is Rust: gRPC agent backend, channel bridge, goal control plane, CLI, TUI. Architecture: `docs/README.md`, `docs/guide/directory-layout.md`, and the code.

## Workspace layout

Rust workspace (`Cargo.toml`) members and their `~/.future/` slice:

- `host/` — `future-host`, GUI-free shared application backend under extraction: store/migrations, credentials/OAuth/account, identity/lock, files/review, agent client/hosting, application bridge, task execution/conversation lifetime, maintenance, request ownership, remote host/Peer services. CLI owns `future host`. See `docs/architecture/headless-package-development.zh-CN.md`.
- `agent/` — `future-agent`, gRPC backend; owns `~/.future/agent/` (settings, models, auth, JSONL sessions, skills).
- `channels/` — `future-channel`, Feishu/DingTalk bridge; owns `~/.future/channels/config.json`.
- `orchestration/goal/` — `future-goal` goal control plane (durable goals/todos/gates, deterministic should-run kernel, event-sourced state). Owns `<cwd>/.future/goal/` (`FUTURE_GOAL_ROOT` overrides); see `docs/architecture/goal-control-plane.md`.
- `orchestration/tasks/` — `future-tasks` scheduled tasks (prompt + trigger + run ledger; pure `next_due` kernel, executor driven by desktop/host/TUI). Owns `<home>/.future/tasks/tasks.db`; see `docs/architecture/tasks.md`.
- `tui/` — `future-tui` terminal UI (`future tui`), gRPC client; owns `~/.future/tui/`. See `docs/guide/tui.md`.
- `cli/` — `future-cli`, unified `future` binary embedding host/agent/tui/channel/goal.
- `packages/rpc/` — `future-rpc`, protobuf wire-contract crate (single source of truth).

`desktop/src-tauri` (`futureos`) shares root `Cargo.lock`, `target/`, Thin-LTO release profile. `default-members` excludes GUI deps: use `-p futureos` for Desktop, or `--workspace --exclude futureos` for CLI/server crates. `packages/` holds remote crates (`remote-crypto`, `remote-protocol`, `remote-client`, `remote-server`) and shared npm packages (`markdown`, `thread-projection`, `json-preview`). Root `package.json` workspaces: `["packages/*", "desktop", "mobile", "tests/remote-interop"]`; one root `npm install` hoists all deps.

## Project memory

`FUTURE.md` indexes `.future/memory/*.md` (hard-won gotchas: Linux CI vs macOS testing, Rust toolchain quirks, GitHub CI/PR flow, `future goal` CLI, llvm-cov). Read relevant entries before working in those areas.

## Development workflow

Work in `.worktrees/<name>` on task branch `<type>/<name>`, cut from per-developer branch `dev-<github username>`. `<name>` is the worktree slug; `<type>` is the Conventional Commit type. Derive `GH_USER=$(gh api user --jq .login)` at runtime — never write the value here. `dev-<username>` is checked out in the **main worktree only**; a task worktree never checks it out. Merge the task branch into `dev-<username>` as soon as done — never leave finished work unmerged. Never work in local `main` (user's checkout; may hold unrelated changes).

- **One branch per developer.** Each task gets `<type>/<name>` merged into `dev-<username>`; never delete remote `dev-<username>`.
- **`dev-<username>` carries only its owner's work.** Never merge another author's branch/PR/commits into it; if it looks ready, let its owner or the sweep land it.
- **Main worktree is for finishing only.** It holds `dev-<username>`. Never checkout/switch it, never `git branch -f` its branch, never update `main` by checking it out — use `git fetch origin main:main`. Never edit a tracked file there (write/edit there means create a worktree); untracked scratch files are the exception. Dirty tracked files block every session's merge. Only finishing writes are allowed (fast-forward, merge a finished task, push, guarded collapse reset); if dirty, stop and report rather than stashing/resetting around the user's changes.
- **PRs belong to the scheduled task**, not the session: `dev 分支 PR 合并` (`future task list --json`) owns the lifecycle. A task session ends with **`git push origin dev-$GH_USER` and stop** — never `gh pr create`, `gh pr merge --auto`, or touch `pr/dev-<username>`.
- **Keep local `dev-<username>` tracking `origin/dev-<username>`** (and `origin/main` right after merges). Before cutting:

  ```bash
  GH_USER=$(gh api user --jq .login)
  git fetch origin --prune
  git rev-parse dev-$GH_USER origin/dev-$GH_USER
  ```

  Behind: fast-forward (`git branch -f dev-$GH_USER origin/dev-$GH_USER`); if checked out, update in main worktree with `git merge --ff-only origin/dev-$GH_USER`. Ahead = unpushed work: push from main or report. Never reset/force it, except content already on `main` (squash leftover) — collapse **both** copies first (*Collapse a stranded branch*).
- **Create the worktree on a fresh task branch** from `origin/dev-$GH_USER`:

  ```bash
  git worktree add --no-track .worktrees/<name> -b <type>/<name> origin/dev-$GH_USER
  ```

  `--no-track` keeps bare `git push` from targeting `main`. First task ever (no `dev-<username>`): cut from `origin/main` the same way and create `dev-$GH_USER` in main worktree (`git branch dev-$GH_USER origin/main`). **Never check out `dev-<username>` in a task worktree** (locks the branch for the worktree's lifetime); if another worktree holds it, leave it alone and cut your own task branch.
- All changes (including fmt/clippy fixes) are committed in the worktree with Conventional Commit messages.
- **Task branches stay local**: no push, no PR, no upstream. Only push `dev-<username>` at the end. **Never force-push** from a task session.
- **Remove the worktree only after its work is merged**:

  ```bash
  git -C .worktrees/<name> status --short
  git -C .worktrees/<name> merge-base --is-ancestor HEAD dev-$GH_USER
  git worktree remove .worktrees/<name>
  git branch -d <type>/<name>
  ```

  Keep `dev-<username>` (only abandoned branches get `-D`). Never remove another session's worktree.
- **Never commit to `main` or merge a branch into it.** Squash PRs give different SHAs, permanently blocking `--ff-only` on local `main`. Point users at the worktree to test, or a scratch worktree (`git worktree add /tmp/x origin/main`).
- Do not merge local `main` into the worktree; ask if you need user changes from it.
- **Other sessions work concurrently.** Stay inside your worktree/branch; never remove, prune, or rewrite another session's work. Report a commit on `main` you did not make. Merging into `dev-<username>` is serialized by the finish lock (*Finishing a task*): fetch first, merge onto current tip, resolve in main worktree without rewriting landed commits.

### Before committing and pushing

Run the scoped self-test pass in the worktree on the CI toolchain (`rust-toolchain.toml`; `make lint-rust` uses CI clippy flags) before merging into `dev-<username>` and pushing. Iterate with targeted checks (`cargo check`, one test, `tsc`), but never narrow the final pass (clippy needs `--all-targets` or it misses tests).

1. `git fetch origin --prune`; check `git log --oneline HEAD..origin/dev-$GH_USER`. If non-empty, `git rebase origin/dev-$GH_USER` (resolve, re-run affected checks), then `git merge origin/main` (resolve here too).
2. **Scope checks to touched modules**:
   - Rust: `cargo fmt -p <crate> --check` + `cargo clippy -p <crate> --all-targets -- -D warnings` + `cargo test -p <crate>` for each changed crate (includes `tests/`). Cross-crate public API: also test direct consumers.
   - Desktop TS: `tsc --noEmit`, `eslint`, `vitest run` if `desktop/` changed; `cargo fmt --check` / `cargo clippy` in `desktop/src-tauri` if it changed.
   - Docs / `AGENTS.md` only: `make check-docs` (if it already fails on `origin/main` for an unrelated file, say so).
   - Do NOT run workspace-wide `make test`/`make lint-rust` for a module-scoped PR — CI is the backstop. Full pass only for cross-crate changes (e.g. `packages/rpc` wire contract) or reproducing CI.
3. Commit fmt/clippy fixes with the work. Do **not** push or open a PR here.

**Re-sync with `origin/main` right before merging**: `git fetch origin main`; if main moved while checks ran, merge it into the task branch again and re-run affected checks (PR head must be up to date with main).

### Finishing a task

A task is **not finished** while its work exists only on the task branch — always merge into `dev-<username>` before the session ends or worktree removal.

1. **Task worktree**: `git fetch origin --prune`, `git rebase origin/dev-$GH_USER` (and `git merge origin/main` if main moved); resolve and re-run affected checks. Leave `git status --short` empty and checks passing.
2. **Main worktree**: `git merge --ff-only origin/dev-$GH_USER`, **collapse first if content is already on `origin/main`** (*Collapse a stranded branch*), then `git merge --no-ff <type>/<name>`. Resolve conflicts and re-run checks they touch. If dirty, stop and report — do not stash/reset.

   **Hold the finish lock across merge and push** (create-new, release after push):

   ```bash
   LOCK="$(git rev-parse --path-format=absolute --git-common-dir)/finish.lock"
   while ! ( set -o noclobber; : > "$LOCK" ) 2>/dev/null; do sleep 0.5; done
   # PowerShell: [System.IO.File]::Open("$gitdir\finish.lock", 'CreateNew', 'Write', 'None')
   ```

   Wait in steps; give up after ten minutes and report the lock instead of merging around it (older lock = dead session: delete it, say so, carry on). Before pushing check `git status --porcelain` is empty **and** `git merge-base --is-ancestor <type>/<name> HEAD` succeeds. If not, repair with `git reset --hard HEAD` and merge again — never `git reset --hard origin/dev-<username>` (it discards unpushed merges).
3. **Push from main worktree**: `git push origin dev-$GH_USER`. If rejected: fetch, rebase onto `origin/dev-$GH_USER`, re-run affected checks, push again. Never force-push.
4. **Remove the worktree** with the guards above.

If stopping before merge (paused/blocked), keep the worktree and state that `<type>/<name>` is unmerged, with its SHA and location.

### Collapse a stranded branch

After a squash merge `dev-<username>` can show commits "ahead" while `git diff --stat origin/main dev-<username>` prints nothing (two-dot is the empty form; `origin/main...dev-<username>` is merge-base diff, not the check). A PR must carry the difference from `main`, not landed history. Drift is collapsible only while branch content equals `main`; collapse after a merge and again before merging a task branch if still stranded. Both guards must pass, then reset and **push the collapse**:

```bash
git -C <main worktree> status --porcelain -uno   # must print nothing
git diff --quiet origin/main dev-$GH_USER        # must succeed: content already in main
git -C <main worktree> reset --hard origin/main
git push --force-with-lease origin dev-$GH_USER  # lease, never bare --force
```

`--porcelain -uno` ignores untracked scratch files. If nothing holds the branch (main worktree parked elsewhere), use `git branch -f dev-$GH_USER origin/main` and the same push. Bare `--force` on a stale view deletes other machines' pushes. If either guard fails, leave the branch alone and report why; never `reset --hard` modified tracked files. This is the **only** sanctioned force-push; task sessions never force-push otherwise.

### The PR sweep (freeze, open, merge)

**A scheduled task owns the PR**: `dev 分支 PR 合并` runs on a timer for the account it runs as (`dev-<that login>`), never for another author and never folding other branches in. No session fallback: without that task, a task session still pushes `dev-$GH_USER` and says the PR is not open yet. Cadence lives in the task trigger.

- No open PR and `origin/dev-<username>` has commits `origin/main` lacks → freeze tip, open PR against `main`, arm squash auto-merge. Never leave a PR open without auto-merge. Existing PR with `dev-<username>` head predates this rule — let it finish.
- BEHIND → merge `origin/main` into `pr/dev-<username>` and push; leave `dev-<username>` untouched.
- Required checks fail → open a **new session** with failing job/run evidence; it fixes on a task branch, merges into `dev-<username>` by *Finishing a task*, pushes; sweep re-freezes. Never merge a red PR, re-run indefinitely, or weaken assertions.
- Checks pass → squash merge lands; task runs *After a PR merges* and reports branch, ahead count, PR number, check result, fix session id.

**Why frozen branch:** `dev-<username>` moves per task, cancelling CI (`ci.yml`) and drifting from reviewed content. Freeze the tip (already collapsed onto `origin/main`) into its own branch:

```bash
git fetch origin --prune
git push --force origin "origin/dev-$GH_USER:refs/heads/pr/dev-$GH_USER"
gh pr create --base main --head "pr/dev-$GH_USER" --title "<covers the branch, not its last commit>"
gh pr merge <n> --squash --auto
```

- Work keeps landing on `dev-<username>` while PR is open; it belongs to the next PR. Nothing is lost — freeze is a pointer.
- Red fix goes on a task branch → merge into `dev-<username>` → sweep re-freezes. Never fix frozen branch directly.
- Only sweep creates/pushes/deletes `pr/dev-<username>`. Delete it (`git push origin --delete pr/dev-$GH_USER`) once PR is `MERGED` and *After a PR merges* step 2 replayed landed work. Never delete remote `dev-<username>`.

**A session acts on a stale/failing PR only when asked.** Red required check: `gh run view <run-id> --log-failed`, fix on task branch, merge into `dev-<username>`, push; sweep re-freezes. BEHIND: merge `origin/main` into `pr/dev-<username>` in a scratch worktree, resolve, push; `--auto` re-fires. Never push `dev-<username>` to satisfy BEHIND. Check synchronously: `gh pr checks <n> --watch --required --fail-fast` (`--interval 5`), never `sleep N; gh pr checks`.

### After a PR merges

The sweep does this after squash merge. A session that notices only updates local copies — never re-merge or re-target.

1. **Update local `main`**: `git fetch origin main:main` (works while `dev-<username>` is checked out; fallback `git merge --ff-only origin/main` only if `main` is checked out). If refused, `git log --oneline origin/main..main` shows why: **stale duplicate** (tree equals a squash-merged commit already ancestor of `origin/main`; confirm with `git diff --stat <local-sha> <squashed-sha>` and `git merge-base --is-ancestor <squashed-sha> origin/main`) needs user OK before `reset --hard`; anything else is **live work** (user's/another session's; check `git worktree list`, `git branch --contains <sha>`) — never rebase/reset/force it; report commit, branch, unpushed.
2. **Re-point `dev-<username>` at new `main`** (commits are upstream under squash SHAs). Decide before deleting frozen branch:

   ```bash
   git rev-list --count origin/pr/dev-$GH_USER..origin/dev-$GH_USER
   ```

   - **Zero**: PR carried everything — reset with guarded collapse, keeping commits after PR head (rebase onto new `origin/main`; never drop).
   - **Non-zero**: replay with `git rebase --onto origin/main origin/pr/dev-$GH_USER dev-$GH_USER`, then `git push --force-with-lease`. Both collapse guards first; prove nothing dropped by comparing `git diff origin/main..dev-$GH_USER` before/after; conflict stops and reports (no `--skip`, no choosing sides).

   Then delete freeze. **An empty diff is a reset, never a PR.**
3. **Clean temporary files** (scratch scripts, logs, CI output, temp HOME dirs). `git status --short` in every remaining worktree must show no untracked scratch files.

### Desktop builds and CLI sidecars

`make build-desktop` / `make package-desktop` or `npm --prefix desktop run tauri:build`. `scripts/build/build-desktop.mjs` builds `future-cli` and `futureos` in one Cargo invocation, stages CLI after compilation, signs Windows sidecar between phases, runs `tauri bundle` unless `--no-bundle`; outputs live in root `target/`.

Quirks: tauri-build local sidecar copy is disabled (would overwrite Cargo's `future` in shared `target/` with a stale sidecar); plain Cargo checks need no placeholder sidecars. Linux release builds compile musl CLI including host, then set `FUTURE_DESKTOP_CLI` for the separate GNU GUI build.

## Design principles

- **Don't add features, refactors or abstractions beyond the task.** No surrounding cleanup for a bug fix; no helper for one-shot operations; three similar lines beat premature abstraction.
- **Cross-platform from the start.** Windows/macOS/Linux, x86-64/arm64. Don't assume POSIX: paths may use `\` and `.exe`, filesystems may be case-insensitive, shells differ (PowerShell on Windows). Avoid hard-coded `/`, `~`, or shell-specific syntax.

## Conventions and gotchas

### Build / run

- Prefer `make` targets (`make help`; `README.md` Quick Start).
- `future-agent` IPC: Unix `FUTURE_AGENT_SOCKET` if set, else `<FUTURE_HOME>/run/agent.sock` (default `~/.future/run/agent.sock`; `FUTURE_HOME` moves the whole `~/.future` root; `$XDG_RUNTIME_DIR` ignored). Windows: per-user named pipe. TCP requires `--grpc-addr`; clients use `FUTURE_AGENT_GRPC_ADDR` (channels `agent.grpc_addr`, default `auto`). Desktop can start a sidecar; TUI attaches only and names what to start (`tui/src/agent_attach.rs`). `future <cmd>` is the unified entry; standalone binaries still build (`cargo build -p <crate>`) but are not installed by default; `make run-*` works.
- **Testing the agent: fresh port, never disturb the running agent.** Use isolated HOME/USERPROFILE and `--grpc-addr 127.0.0.1:<new-port>` (never an existing port, incl. `50051`); never `kill` an existing agent. Fresh port does not bypass the per-user singleton lock. `FUTURE_HOME=/tmp/x future agent` gives isolated sessions and IPC; real `:50051` unaffected. See `.future/memory/agent-e2e-grpcurl.md`.
- Proto codegen is opt-in (`REGENERATE_PROTO=1`), checked in; CI fails if stale. `make generate-proto` regenerates `packages/rpc/src/generated/proto.rs` (from `future.proto`, source of truth) and `channels/src/generated/feishu_ws.rs` (from `channels/proto/feishu_ws.proto`).
- Typed-RPC wire contract: `RpcResponse.payload` / `StreamEvent.payload` (field 20) carry typed `oneof` payloads for Tier-1 commands/events. Typed commands: typed `payload` only (empty `data`); untyped: JSON `data`; **event streams dual-write** `data` + `payload` (`data` byte-stable for journal/NATS; `event_data` data-first). Keys canonical camelCase only. Rust clients decode typed-first with JSON `data` fallback (`future_rpc::decode::response_data`). Field numbers stable/never reused; `optional` marks null/absent JSON distinction.

### Screenshots, videos and illustrated documents

**A UI-visible change is not finished until its picture is in the reply**: capture real screen and give the PNG — before/after pair for an existing look; light + dark renditions for a semantic token or surface change. Captures stay out of git: link the file path from the reply, `--out` outside the worktree. A screen not in the scenario table uses a temporary fragment under `scripts/screenshots/scenarios.d/` (delete before committing); never hand-edit a screenshot.

Screenshots, feature diagrams, demo videos, variant sheets, version/style comparisons, pixel-offset measurements, illustrated documents (release notes, walkthroughs, test-point checklists) render the **real** desktop/mobile UI in local headless Chrome against demo data — no display/running app. Read `docs/guide/screenshots.zh-CN.md` (English: `docs/guide/screenshots.md`) first: "常见请求怎么做 / Recipes" has commands (`serve-*`, `capture-*`, `video-*`, `variants-*`, `measure-*`, `compare-*`, `terminal`, `pdf`), scenario table, document schema, mock extension. Generated figures are gitignored.

### UI end-to-end harness

`harness/` drives the real desktop UI against a **copy of the user's real `app.db`** (700+ conversations) through create/switch/delete/workspace/model/search/archive sequences, recording screenshots, video, console, network, IPC, database and performance evidence; vision + text models produce findings, `report.md`, issue drafts. Read `harness/README.md` before adding a case or changing the fixture server; `node harness/cli.mjs list` prints cases. `harness/.data/` and `harness/runs/` are gitignored.

### Config

Agent config: `~/.future/agent/` (`settings.json`, `models.json`, `auth.json`, `sessions/`). Model config reads only these files — no model CLI flags or env vars. Channel config: `~/.future/channels/config.json`, auto-created with defaults. Framework channels use `providers.<id>` blocks (access-policy keys `dm_policy`/`group_policy`/`require_mention` read by the bridge); Feishu/DingTalk also accept legacy top-level blocks — `providers.<id>` wins. TUI client settings: `~/.future/tui/settings.json`.

API key resolution: `auth.json` (by model ID) → `auth.json` (by provider) → model built-in key → `auth.json` default key.

### Desktop (`desktop/`)

See `desktop/CLAUDE.md`. Desktop owns `~/.future/app/` (`app.db`, images, review repos) and per-thread chat workspaces under `~/.future/workspaces/chat/`.

### Channels (`channels/`)

**Framework channels** (`channels/src/providers/<id>.rs`) implement `Provider` + `ChannelSender` and inherit duplicate filtering, access policy, session mapping, per-conversation queueing, streaming replies and chat approvals from `channels/src/bridge/`. A provider holds platform knowledge only (parse into `bridge::Inbound`, call `ProviderCtx::handle`, send/edit text); chunking, throttling, retries belong to the bridge. Contract: `docs/guide/channels-provider-contract.md`; reference: `providers/cli.rs`; register in `providers/registry.rs`; `Maturity::Planned` refuses to start and reports `unsupported`. **Self-bridged channels** (`channels/src/feishu/`, `channels/src/dingtalk/`) keep their own bridges for platform features the framework does not model (interactive cards, streaming card elements, approval buttons, slash commands) and are declared in `providers/native.rs`.

Shared pieces: `policy.rs` (dm/group access), `session_store.rs` (conversation → agent session), `delivery.rs` + `outbox.rs` (durable outbound queue/drainer), `transport/` (retrying HTTP, reconnecting websocket, webhook signatures, inbound webhook server, text splitting), `status.rs` (snapshot for `future channel status`). `future channel list|status|test|send` run in `cli_cmd.rs` **before** the bridge starts, so diagnostics work with no bridge running.

- **Feishu API base URLs:** `api_base()` = `https://open.feishu.cn/open-apis` (REST), `api_domain()` = `https://open.feishu.cn` (WS bootstrap). Do NOT append `/open-apis` again.
- **CardKit streaming:** create card → stream element updates at 250ms throttle → finalize: FIRST `set_card_streaming_mode(false)`, THEN `update_cardkit_card` with complete card (settings first clears "[生成中...]").
- **CardKit gotchas:** `update_multi` must stay `true` (changing to `false` returns 300302). Settings API returns empty body on success (use HTTP status, not `.json()`).
- **WebSocket:** pbbp2 protobuf binary frames. Events filtered by `create_time` — older than 60s skipped (stale reconnect replays). Dedup via in-memory `HashSet` of processed message IDs.
- **DingTalk Stream Mode:** subscribe `{"type": "CALLBACK", "topic": "/v1.0/im/bot/messages/get"}` — NOT `{"type": "EVENT", "topic": "*"}` (prevents CALLBACK delivery). ACK: `{"code":200, "headers":{"messageId":"...","contentType":"application/json"}, "message":"", "data":"..."}`. CALLBACK `data` is a JSON string (parse first). Reply via POST markdown to `sessionWebhook` from the event; webhook replies create NEW messages (no in-place editing).
