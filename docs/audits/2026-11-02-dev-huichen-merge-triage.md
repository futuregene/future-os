# Triage: merging `origin/dev-huichen` into local `dev-huichen` (2026-11-02)

Transient analysis, produced so the resolution can be landed without re-deriving
it. Delete once the branch has been reconciled.

## Verdict

**The merge is safe, and its result is exactly the remote branch.** Resolving
every conflict in the remote side's favour and recording `skills` at the remote
gitlink produces a tree identical to `origin/dev-huichen`'s:

| tree | value |
| --- | --- |
| merged result (take-theirs) | `5d09693d67b8226cd3dc93fecf213a39825c5b72` |
| `origin/dev-huichen` (`414f629e8`) | `5d09693d67b8226cd3dc93fecf213a39825c5b72` |
| local `dev-huichen` (`d5108052b`) | `cf2319d8181e21f2e320e5cb1bb385ab0230d42c` |

The local side therefore contributes **nothing the remote does not already
carry**. Across all 69 paths local changed since the merge base, exactly **9
lines** are not present verbatim on the remote side, and all 9 are earlier
phrasings of code the remote holds in an evolved form (evidence in the conflict
table). No conflict is a genuine "both sides changed the same paragraph and
someone must decide the semantics".

- Merge direction: ours = `dev-huichen` (`d5108052b`), theirs =
  `origin/dev-huichen`.
- Merge base: `dcfb9fc7c`.
- Remote analysed at `8ca8b7e91`; re-verified at `414f629e8` (the current tip
  adds `scripts/scan_replacement_chars.py` and its docs only — none of the 69
  locally-touched paths), where the tree comparison above was made.

## The 13 conflicts

Classes: **β1** ours is a strict subset of theirs (take theirs, nothing to
decide); **β2** ours is a subset whose few residual lines are an older phrasing
of code theirs carries evolved; **α** both sides changed the same reasoning and
a human must choose (none); **γ** generated or formatting-only (none in the
conflict set).

| # | Path | Class | Why | Resolve |
| --- | --- | --- | --- | --- |
| 1 | `desktop/src/features/agent/AgentThread.test.tsx` | β2 | 98% of our 82 added lines are on theirs verbatim; the 2 residuals are the earlier two-message fixture — theirs runs the same test with `"queued one\n\nqueued two\n\nqueued three"` | theirs |
| 2 | `desktop/src/features/remote-peer/RemoteComposer.test.tsx` | β1 | 100% of our 92 added lines on theirs; theirs adds 123 | theirs |
| 3 | `desktop/src/features/remote-peer/mergeConversations.test.ts` | β1 | 100% of our 64; theirs adds 87 | theirs |
| 4 | `desktop/src/features/remote-peer/mergeConversations.ts` | β2 | 99%; the single residual `merged.set(row.sessionId, row)` is replaced on theirs by `merged.set(row.sessionId, carriedWorkspace(row, previous, entry))`, which keeps the workspace the old line dropped | theirs |
| 5 | `host/src/remote/tests.rs` | β1 | 100% of our 208; theirs adds 226 | theirs |
| 6 | `mobile/src/features/chat/__tests__/ChatScreen.test.ts` | β1 | 100% of our 89; theirs adds 126 | theirs |
| 7 | `packages/remote-client/src/catalogDelta.ts` | β2 (add/add) | 96%; residuals are `if (!workspace) return row;` and a `withWorkspace(row, dictionary)` without the `previous` argument — theirs takes `previous` and carries `workspaceName/Pinned/OrderedAt` forward (the heading-flicker fix) | theirs |
| 8 | `packages/remote-client/tests/catalogDelta.test.ts` | β1 (add/add) | 100% of our 115; theirs adds 139 | theirs |
| 9 | `packages/remote-server/src/commands.rs` | β2 | 93%; residuals are the inline `handshake.runtime.catalog_delta(pair_id).store(features.any(|f| f == CATALOG_DELTA_FEATURE))` — theirs binds `let delta = features.any(...)` first and calls `.catalog_delta(pair_id)`; same semantics, expanded form | theirs |
| 10 | `packages/remote-server/src/supervisor.rs` | β1 | 100% of our 30; theirs adds 142 | theirs |
| 11 | `packages/remote-server/src/supervisor/context.rs` | β1 | 100% of our 104; theirs adds 109 | theirs |
| 12 | `packages/remote-server/src/supervisor/publisher.rs` | β1 | 100% of our 195; theirs adds 199 | theirs |
| 13 | `skills` (submodule gitlink) | β | ours `2bb5c8a9d` is an ancestor of theirs `7ef1042b8`, 10 commits behind (#111–#120); the submodule worktree is already clean at `7ef1042b8` | theirs (`7ef1042b8`) |

Generated files were not in the conflict set: `packages/rpc/proto/future.proto`
and `packages/rpc/src/generated/proto.rs` auto-merged. Re-run
`make generate-proto` once after landing to prove the generated file still
matches the proto, since a silent desync is a CI failure rather than a local
one.

## The 19 locally-ahead commits

Verdicts: **drop** = its content is already on the remote side, so taking
theirs loses nothing; **keep** = it holds content the remote lacks (none).

| # | SHA | Kind | Subject | Verdict | Evidence |
| --- | --- | --- | --- | --- | --- |
| 1 | `5261881ba` | commit | fix(remote): a standby device is not handed the directory at handshake time | drop | final content 100% on theirs (`context.rs` residual 0) |
| 2 | `26603f6bf` | commit | perf(remote): compress the catalogue lanes before sealing | drop | `reply.rs` / `secure.rs` residual 0 |
| 3 | `e98783049` | commit | feat(remote): the handshake stops carrying the directory | drop | residual 0 |
| 4 | `3f80e4a18` | commit | feat(remote): row-level catalogue deltas | drop | 718 added lines; only 6 survive as stale phrasing (`catalogDelta.ts` 4, `commands.rs` 2), superseded by the evolved form |
| 5 | `f355a4e57` | merge | merge: feat/catalog-delta | drop | structural (parents 3 + 4) |
| 6 | `433179fd4` | commit | feat(remote-protocol): raise the reader's JSON bound to 8 MiB | drop | residual 0 |
| 7 | `95202f1d3` | merge | merge: feat/client-json-ceiling | drop | structural |
| 8 | `63f7061a6` | commit | perf(remote): derive the catalogue rank instead of sending it | drop | residual 0 |
| 9 | `1e9c0d09d` | merge | merge: fix/derive-catalogue-rank | drop | structural |
| 10 | `c00313ed4` | commit | test(remote): pin the handshake confirmation's size | drop | residual 0 |
| 11 | `ada2066e5` | merge | merge: test/handshake-confirmation-size | drop | structural |
| 12 | `c47bb7154` | commit | fix(mobile): declare applySessionDelta as a connection dependency | drop | 1 line, residual 0 |
| 13 | `84f76597a` | commit | perf(remote): compress catalogue pushes, and put the desktop on the delta lane | drop | patch-equivalent upstream; residual 1 line, superseded by `carriedWorkspace` |
| 14 | `2ab76f2fe` | merge | merge: feat/delta-everywhere | drop | structural |
| 15 | `37c0cf871` | commit | perf(remote): stop a send asking for a receipt the host cannot have | drop | patch-equivalent upstream; residual 0 |
| 16 | `8297eb190` | merge | merge: perf/remote-send-prelude | drop | structural |
| 17 | `e71c2f6e7` | commit | feat(agent,remote-peer,mobile): queue a send while a reply is running | drop | patch-equivalent upstream; residual 2 lines, superseded by the three-message fixture |
| 18 | `9647076cb` | merge | merge: feat/send-queue | drop | structural (parents 16 + 17) |
| 19 | `d5108052b` | commit | chore(skills): bump the skills submodule to the nine-category registry | drop | gitlink `2bb5c8a9d` superseded by the remote's `7ef1042b8` |

19 drop, 0 keep.

## How this was measured

Reproducible from the repository without touching any ref:

```bash
base=$(git merge-base dev-huichen origin/dev-huichen)
git cherry origin/dev-huichen dev-huichen          # patch-equivalence per commit
git diff --name-only "$base" dev-huichen           # 69 paths local changed
git diff --name-only "$base" origin/dev-huichen    # 108 paths remote changed
git merge-tree --write-tree -X theirs dev-huichen origin/dev-huichen
git rev-parse 'origin/dev-huichen^{tree}'          # compare the two trees
```

Per path, "contained" means every line local **added** against the merge base is
present verbatim in the remote's version of that file. Residual = those lines
absent from the remote; summed over all 69 paths it is 9, listed in the β2 rows
above. The tree comparison is the decisive check: the merged tree equals the
remote tree exactly.

`git merge-tree --write-tree` exits non-zero on this repository because the
`skills` gitlink needs a manual resolution; its tree output is still written,
and the submodule line must be resolved by hand to `7ef1042b8`.

## What is left to decide

Nothing technical. Two ways to land the same content:

- **A. Collapse onto the remote** — `git fetch origin` then
  `git reset --hard origin/dev-huichen` in the worktree that holds
  `dev-huichen`. Same tree as any correct merge, clean history, and the
  `M skills` drift disappears because the recorded gitlink becomes
  `7ef1042b8`, which is what the submodule worktree already has. The guard in
  `AGENTS.md` (`git status --porcelain -uno` must be empty) currently fails on
  that one `M skills` line — it is not someone's in-flight edit but the
  worktree being newer than the recorded gitlink, so the reset only brings the
  record up to date.
- **B. A real merge commit** — `git merge -X theirs origin/dev-huichen` plus
  `git update-index --cacheinfo 160000,7ef1042b8…,skills`. Keeps the 19 commits
  in the history, but leaves the branch 20 ahead of the remote with identical
  content: the stranded-branch shape that makes a PR list already-landed
  commits.

A is recommended. Either way the branch then needs `origin/main`, which is one
commit ahead of it (`fbaf948c4`, #1465, fusion) — that is the PR sweep's BEHIND
step, not part of this reconciliation.
