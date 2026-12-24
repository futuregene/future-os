# AGENTS.md

FutureOS runs one AI agent across the TUI, Tauri/React desktop, React Native/Expo mobile, CLI and IM bots. Start with `docs/README.md`, `docs/guide/directory-layout.md` and the relevant code. Keep changes scoped to the request and portable across Windows, macOS and Linux, x86-64 and arm64.

## Development workflow

For analysis or review alone, do not change tracked files, merge or push. For changes: **edit and test in a task worktree → merge into your developer branch → push only that branch**. Respect narrower user instructions (e.g. local only). A failed safety check blocks the next step, even if the task would otherwise be complete.

### Roles and boundaries

- **Task worktree**: `.worktrees/<name>`, branch `<type>/<name>` (Conventional Commit type). Edit, resolve conflicts, test and commit here. Stage only your changes. Keep the task branch local: no upstream, push or PR.
- **Main worktree**: the original checkout, normally on `dev-<username>`. This is not the branch `main`. Use it only for guarded synchronization, merge and push. Never switch it, edit tracked files there, or check out its developer branch elsewhere. Untracked scratch files are not permission to overwrite them.
- **Developer branch**: one per GitHub login. Only land its owner's work and updates from `origin/main`; never import another author's unmerged branch or PR. Never delete the remote developer branch. Never commit to or merge into local `main`, or use it as the base for a task.
- **PR sweep**: the scheduled task `dev 分支 PR 合并` (`future task list --json`) owns `pr/dev-<username>`, PRs and post-squash maintenance. Ordinary tasks never force-push, rewrite published history or manage the frozen branch. A request to fix a failed check is a normal code task, not permission to take over the sweep.
- Never stash, reset, prune, delete or rewrite another session's work. If the main checkout is dirty, on the wrong branch or dev is held elsewhere, leave it alone. You can prepare a task from a verified remote base but cannot finish until the main checkout is safe.

### Start a task

Examples use Bash; substitute the task name and type, and run from the main worktree unless noted. Derive the login at runtime; never hard-code it here. Shell calls do not share variables, so re-establish them in each call that uses them. Stop on failed prerequisites.

```bash
set -eu
GH_USER=$(gh api user --jq .login)
test -n "$GH_USER"
dev="dev-$GH_USER"
task=fix/example; wt=.worktrees/example  # replace both with unique names
git fetch origin --prune
git worktree list
git status --short --branch
git for-each-ref --format='%(refname) %(objectname)' "refs/heads/$dev" "refs/remotes/origin/$dev" refs/remotes/origin/main
```

- Normal base: `origin/$dev`. Keep local dev tracking it. If behind, fast-forward the clean main checkout under the finish lock. If ahead or diverged, inspect `git log --left-right --oneline "$dev...origin/$dev"`. Report unpushed work; never discard or publish it as part of an unrelated task. If dev has commits outside `origin/main` but identical content, stop for sweep reconciliation before adding work.
- First use: create missing local dev under the lock without switching checkouts. Track `origin/$dev` if it exists. If neither ref exists, use `git branch --no-track "$dev" origin/main` and substitute `origin/main` for remote dev until first publication. Have the owner put the main worktree on dev before finishing. An existing local dev with an unexpectedly missing remote is not first use; stop and investigate.
- Create the task with `git worktree add --no-track "$wt" -b "$task" "origin/$dev"` (use `origin/main` for first use).

### Verify in the task worktree

Work inside the task worktree. Commit coherent changes, including formatting fixes, with Conventional Commit messages. Keep diffs minimal. For bug fixes, derive expectations from the request, established contracts and evidence. When practical, demonstrate the regression on the old code and the fix on the new code. Don't hard-code guesses as requirements or weaken checks to get green.

1. Run `git fetch origin --prune` and inspect `git log --oneline "HEAD..origin/$dev"`. If dev advanced normally, rebase only your unpublished task commits onto its current tip. If the base was rewritten, stop and identify the old boundary before replaying anything. Check `origin/main` **independently**: if not already an ancestor, merge it into the task branch. Resolve conflicts here, never by editing the main checkout.
2. Iterate with targeted checks, then run the full checks for the affected modules on the toolchain in `rust-toolchain.toml`. Re-run affected checks after integration or conflict resolution.
   - Rust: for each changed crate run `cargo fmt -p <crate> --check`, `cargo clippy -p <crate> --all-targets -- -D warnings` and `cargo test -p <crate>` including integration tests. For public API changes also test direct consumers. Desktop Rust is `-p futureos`.
   - Desktop frontend: `npm --prefix desktop run lint` (includes `tsc --noEmit`) and `npm --prefix desktop test` (Vitest). For mobile use `make check-mobile` (typecheck, lint, Jest). Run relevant package checks for shared code.
   - Docs or `AGENTS.md` only: `make check-docs`. A pre-existing failure is not a blocker only if it is unrelated, reproduced on clean detached `origin/main` and the changed paths pass separately (`python3 scripts/docs/check-docs.py --strict-pending --scope <path>`). Report the baseline failure.
   - Reserve workspace-wide `make test` / `make lint-rust` for cross-crate changes such as `packages/rpc` or CI reproduction. Do not narrow the final affected-crate pass.
3. Review the diff and require a clean `git status --short` and passing checks, subject only to the docs exception above. Record the tested SHA. Do not push from this worktree.

### Finishing a task

**Serialize dev updates.** Acquire `finish.lock` in the shared Git directory before changing dev. Hold it across the final fetch, preflight, merge and push in one shell. Wait at most ten minutes; leave time for cleanup within the tool deadline. Age alone does not prove abandonment. Report a busy lock; never bypass or remove someone else's lock.

```bash
set -eu
gitdir=$(git rev-parse --path-format=absolute --git-common-dir)
LOCK="$gitdir/finish.lock"
n=0
until (set -C; : > "$LOCK") 2>/dev/null; do
  if [ "$n" -ge 108 ]; then echo "Lock busy: $LOCK" >&2; exit 1; fi
  sleep 5; n=$((n+1)); echo "waited $((5*n))s"
done
trap 'rm -f "$LOCK"' EXIT
# Continue with the guarded finish below in this same shell.
```

On PowerShell use `[System.IO.File]::Open($lock, 'CreateNew', 'Write', 'None')` with the same bounded wait, disposing the handle and removing the acquired lock in `finally`.

1. **Recheck under lock**: fetch dev and main (`git fetch origin --prune`). Verify the main checkout is on `$dev`, clean, and not ahead or diverged. Fast-forward it with `git merge --ff-only "origin/$dev"` if needed. If the task no longer contains both current tips, release the lock, update and retest in the task worktree, then restart the finish. Do not hold the lock during long builds.
2. **Merge in the main worktree**: confirm both worktrees are clean and `$task` still points to the tested SHA. Run `git merge --no-ff --no-edit "$task"`. The result must match the tested tree. Never use `reset --hard` to repair a failed check.
3. **Push only dev**: require empty `git status --porcelain`, `git merge-base --is-ancestor "$task" HEAD` and `git diff --quiet "$task" HEAD`. Run `git push origin "$dev"` (first publication: `git push -u origin "$dev"`) and verify the pushed tip. On rejection, fetch and inspect both sides. Preserve the local merge and report divergence; no forced retry or rebase of shared dev.
4. **Cleanup**: after a verified push, release the lock. Require a clean task worktree and confirm its HEAD is an ancestor of both `$dev` and `origin/$dev`. Then `git worktree remove "$wt"` and `git branch -d "$task"`. Remove only your own scratch artifacts, not requested deliverables. Do not open a PR.

If blocked, keep the worktree. Report the branch, SHA, path and exact state (unmerged, merged locally but unpushed, or pushed with cleanup pending). Include the failed check or decision needed to resume.

## Scheduled PR sweep only

The following is for the sweep running as the branch owner, **not** an ordinary task. Use the same finish lock for shared dev updates. No sweep configured? The task still stops after publishing dev and cleanup; note that no PR was opened.

### Freeze, open, merge

- Fetch first. Check the current PR **by its frozen head** `pr/$dev` and account for any older PR directly from `$dev`. Do not open a duplicate. If no PR is open, require both unlanded commits and a nonempty tree diff against `origin/main`; an empty diff needs no PR.
- Freeze the verified `origin/$dev` SHA to `refs/heads/pr/$dev` so later tasks do not cancel CI. Use a normal push for a new branch. Only the sweep may replace its own known frozen tip, with an explicit lease on the observed remote SHA, never bare `--force`. Use `gh pr create --base main --head "pr/$dev" --title "<covers the entire diff>"`, then `gh pr merge <n> --squash --auto`.
- **BEHIND**: integrate `origin/main` into the frozen branch in a scratch worktree, resolve and verify there, then push the frozen branch only. Do not advance dev to clear BEHIND. Keep track of which dev tip the freeze included; the frozen head can now have additional merge commits.
- **Failed required check**: inspect `gh run view <run-id> --log-failed`. Start a new fix session with job/run evidence; it follows the normal task workflow. After its dev push the sweep re-freezes. Never fix directly on the frozen branch, merge red, rerun indefinitely or weaken assertions. For synchronous monitoring use `gh pr checks <n> --watch --required --fail-fast --interval 5` with a bounded command timeout.

### After a PR merges

Confirm `MERGED`, fetch, and record the merged PR head, the dev SHA it included, the observed remote dev SHA and the new `origin/main`. Preserve the frozen ref until reconciliation is verified. Report branch, ahead count, PR, check results and any fix session ID.

1. **Local main**: fast-forward only, `git fetch origin main:main` if not checked out. If checked out, only its owner may fast-forward the clean checkout. On refusal inspect `git log --oneline origin/main..main`, worktrees and containing branches. A stale duplicate needs proof of tree equality to a landed ancestor and user approval before reset. Never rewrite live or unidentified work.
2. **Guard dev**: require a clean main worktree on `$dev`, local dev exactly equal to the fetched remote dev tip, and proof that the included dev SHA belongs to this merged PR and is an ancestor of the current dev tip. Count later commits from that included SHA, not from an unrelated frozen merge tip. If ownership, ancestry or the included SHA is uncertain, stop and report.
3. **No later work**: collapse to `origin/main` only if `git diff --quiet origin/main "$dev"` succeeds (direct tree comparison, not triple-dot). If trees differ, investigate instead of resetting. Proceed to step 5, not replay.
4. **Later work**: an empty diff is not required. Replay only commits after the included dev SHA onto `origin/main` on a disposable branch. Preserve the old tip. Compare the replayed delta against the original remaining changes, verify the resulting tree and run affected checks. Stop on conflict or unexplained differences; no `--skip`, no choosing sides. Never discard later commits.
5. **Publish the verified result**: recheck the lock, clean checkout and unchanged tips. Only the sweep may realign dev to the verified result with a guarded reset and `git push --force-with-lease="refs/heads/$dev:$observed_sha" origin "$dev"` where `observed_sha` is the exact remote dev SHA verified above. On lease rejection preserve both histories and stop. Verify local and remote tips before deleting only the merged PR's unchanged frozen branch, also guarded against concurrent replacement. Never delete remote dev.

## Workspace layout

- `host/` (`future-host`): shared GUI-free backend, storage, identity, credentials, agent hosting, application bridge and remote services. CLI owns `future host`. See `docs/architecture/headless-package-development.zh-CN.md`.
- `agent/` (`future-agent`): gRPC backend. Under `~/.future/agent/`, `agent.db` is authoritative for sessions, runs and replay events. `sessions/` holds legacy JSONL migration sources. Skills live under `skills/`.
- `channels/` (`future-channel`): Feishu/DingTalk bridge. `tui/` (`future-tui`): terminal client (`future tui`, `docs/guide/tui.md`). `cli/` (`future-cli`): unified `future` binary.
- `orchestration/goal/` (`future-goal`): durable goals, todos, gates and event ledger under `<cwd>/.future/goal/` (`FUTURE_GOAL_ROOT` overrides); see `docs/architecture/goal-control-plane.md`. `orchestration/tasks/` (`future-tasks`): schedules and run ledger in `<home>/.future/tasks/tasks.db`; see `docs/architecture/tasks.md`. `orchestration/fusion/` and `orchestration/persistent/` provide consultation and persistent-run orchestration.
- `packages/rpc/` (`future-rpc`): protobuf contract. `packages/` also holds shared Rust remote crates and npm packages. Root npm workspaces: `packages/*`, `desktop`, `mobile`, `tests/remote-interop`. Install from the root with `npm install`.
- `desktop/src-tauri` (`futureos`) shares root `Cargo.lock`, `target/` and Thin-LTO release profile. `Cargo.toml` default members are agent, channels and RPC. Select `-p futureos` for Desktop or `--workspace --exclude futureos` for non-GUI crates. See `desktop/CLAUDE.md` for Desktop work. Desktop owns `~/.future/app/` (`app.db`, images, review repos) and `~/.future/workspaces/chat/`.

## Conventions and gotchas

### Build / run

- Prefer `make` targets (`make help`, `README.md` Quick Start). `make build-desktop` / `make package-desktop` or `npm --prefix desktop run tauri:build` use `scripts/build/build-desktop.mjs`. It builds CLI and GUI together, stages the CLI after compilation and signs the Windows sidecar before bundling. Linux release builds use a musl CLI via `FUTURE_DESKTOP_CLI` for the separate GNU GUI build. Keep tauri-build sidecar copying disabled; plain Cargo checks need no placeholder sidecars.
- Unix Agent IPC: `FUTURE_AGENT_SOCKET` or `<FUTURE_HOME>/run/agent.sock` (default `~/.future/run/agent.sock`, not `$XDG_RUNTIME_DIR`). Windows uses a per-user named pipe. TCP requires `--grpc-addr`; clients use `FUTURE_AGENT_GRPC_ADDR` (channels `agent.grpc_addr`, default `auto`). Desktop can start a sidecar; TUI attaches only (`tui/src/agent_attach.rs`).
- **Isolate Agent tests**: use a fresh `FUTURE_HOME` and isolated `HOME`/`USERPROFILE`. For TCP use `--grpc-addr 127.0.0.1:<new-port>` (never `50051`) and point only test clients at it. A new port alone does not avoid the singleton lock. Never stop an existing agent. Only terminate the test process you started.
- `make generate-proto` opts into codegen (`REGENERATE_PROTO=1`); commit the generated `packages/rpc/src/generated/proto.rs` and `channels/src/generated/feishu_ws.rs` when changed. CI checks freshness.
- Typed RPC: `RpcResponse.payload` / `StreamEvent.payload` (field 20) carry typed `oneof` payloads. Typed responses use empty `data`; untyped use JSON `data`. Events dual-write byte-stable `data` + `payload` (`event_data` data-first). Rust responses decode typed-first with JSON fallback (`future_rpc::decode::response_data`). Keep camelCase keys, stable field numbers and `optional` for absent vs null.

### Screenshots, videos and illustrated documents

**A UI-visible change is not finished until its picture is in the reply.** Capture the real UI and link the PNG: before/after for an existing look, light + dark for semantic token or surface changes. Keep captures out of git, `--out` outside the worktree. Use a temporary fragment in `scripts/screenshots/scenarios.d/` for a missing scenario; delete it before committing. Never hand-edit screenshots.

Read `docs/guide/screenshots.zh-CN.md` (English: `docs/guide/screenshots.md`) first. Render real desktop/mobile UI against demo data in local headless Chrome, not the running app. Generated figures are gitignored.

### UI end-to-end harness

Read `harness/README.md` before changing `harness/`. `node harness/cli.mjs list` lists cases. The harness drives real desktop UI against a **copy** of `app.db`, records screenshots, video, console, network, IPC, database and performance evidence, and produces findings, `report.md` and issue drafts. Keep `harness/.data/` and `harness/runs/` out of git.

### Config

- Agent file configuration: `~/.future/agent/{settings,models,auth}.json`. Session model selection is distinct from provider configuration. For request-time behavior check `agent/src/models/mod.rs` (`resolve_for_request`): CLI adapters require a live CLI model; other routes use the exact provider credential, then the model's configured key. No model-ID or account-wide default key fallback. Explicit user providers may be keyless.
- Channel config: `~/.future/channels/config.json`. Framework channels use `providers.<id>`; Feishu/DingTalk also accept legacy top-level blocks, with provider blocks taking precedence. TUI: `~/.future/tui/settings.json`.
