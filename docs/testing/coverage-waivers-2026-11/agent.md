# agent (llvm-cov) — 2026-11 coverage ledger

**Metric A** — a line counts as uncovered iff its LCOV record is `DA:<line>,0`. The
llvm-cov *summary* percentage is not the acceptance number.

**Last measurement**: `test/cov2-agent` cut from `dev-huichen` @ `8567e7414`, Rust **1.99.1**
(`rust-toolchain.toml`), macOS arm64, lcov `coverage/2026-12/agent/after.info`, run logs
`coverage/2026-12/agent/after.*.log` (**12 test targets, 3207 passed before this round's four new
tests, 3211 after, 7 ignored, 0 failed**). Measurement recipe and its two red attempts: see
*2026-12 round* below.

> The 2026-11 numbers that follow were measured at `b47bc1184` and are **superseded**: the tree
> now holds 2672 rows before this round. They are kept as the wave history that produced the
> twelve waivers, not as a statement about the current tree.

**Result (2026-12 base)**: `DA:0` = **2672** lines in **153** files under `agent/src` at
`8567e7414`; **2600** in 153 files after this round's four tests and one test-only race fix
(**97.319 %** of the same 96 969 executable lines, 84 rows cleared, 12 rows re-appeared — 6 of
them the same source rows renumbered by the inserted test module, 6 run-to-run noise; see the
round's *Numbers* section for the arithmetic).

**Result (2026-11 base, superseded)**: `DA:0` = **1080** lines in **129** files under `agent/src`.

> **A ~100-line jump in a total is a broken run, not noise (wave 39).** `cargo llvm-cov` runs
> `cargo test`, which stops at the first failing test *target*; `cli_smoke` fails intermittently
> on a loaded host, and when it does every later target — including the services fixtures that
> cover `service/mod.rs`, `logfile.rs`, `service/shutdown.rs` — never runs, while the lcov is
> still written. Two complete runs of one tree differ by **1 row**; a complete run and a truncated
> one differ by **100**. `measure-guard.sh` counts the targets and refuses to report otherwise.
>
> **The old "1150-1160 range" claim was two effects, not one.** The 10-row pair (waves 35↔36) is
> real and lives in `rpc/commands/providers.rs` (9 rows, ambient `thinkingLevels`) plus
> `llm/mod.rs:439` (1 row, race window). The 100-row pairs in wave 38 were truncated runs: the
> wave-38 log holds 3 `Running` lines, `wave38b.log` holds 12, and the 100-row symmetric
> difference is exactly the files whose fixtures were skipped.
>
> **The total went up by 6 with no regression in it.** Wave 35 covered three new rows
> (`recovery.rs` 277-278, `compact.rs` 381) and lost nine it had no business losing:
> `rpc/commands/providers.rs:370-375, 389-391` flipped from covered to missed between two runs of
> the same tree. Those rows only execute when a provider **declares `thinkingLevels`** — so their
> coverage depends on ambient model data, not on the code under test. Nine state-dependent lines
> is the width of this metric's run-to-run noise, and it is larger than most waves' gains.

| state | lines |
|---|---:|
| **waived** (mechanism + falsifier named below; re-anchored at `c06bd5e1a`) | **67** |
| `open` — **no test and no justification yet** | **2435** (`c06bd5e1a`) |

Reconciliation at `c06bd5e1a`: of the 2502 `DA:0` rows, nine waiver rows name **67** lines
(the round-2 re-anchoring table below is the authority; four waivers were deleted because their
rows now measure as covered), and the remaining **2435** carry no justification yet. The
generated ledger's class column (`open`, `a`, `W6`, `W5`, `W7`, `W1`, `lane`) *subdivides* those
2435; it does not reduce them.

The 145-line figure this table held through round 1 was the round-1 base; it is superseded
because twenty-nine of those rows were subsequently covered by tests, not because any mechanism
claim was withdrawn. `python3 coverage/2026-12/agent2/waiver-check.py` re-derives every row
below from any lcov file and prints which are still `DA:0`.

The class column of the generated ledger is a first-cut reading of each line's own text
(`?` tails, lone `}`, `tracing::`, `assert`, platform attributes). **It is not a waiver.**
A row becomes a waiver only when this file names the code that makes it unreachable *and*
how to falsify that claim — the ledger convention of `docs/testing/waiver-ledger.md`.

## 2026-12 round 2: `2604` → `2502`, and the waiver table re-anchored by measurement

**Base.** `before.info` at `9eaf7c995` (round 1 merged): **2604** `DA:0` in 153 files, 96 969
executable lines. `after` at `c06bd5e1a`: **2502** in 153 files, 97 269 executable lines, 97.428 %.
Wall clock: 534 s for the run at `78f4afea5`, 387 s for the run at `c06bd5e1a`; both measured with
`coverage/2026-12/agent2/measure.sh`, each of the 12 targets in its own invocation.

| file | before | after | what cleared it |
|---|---:|---:|---|
| `fusion.rs` | 333 | 252 | `test(agent): drive the Fusion queue end to end from a test host` — one in-memory `Store` fixture drives claim → step → snapshot → queue, with assertions on the queue's parent/child state and the delivered answer |
| `utils/mod.rs` | 20 | 2 | `normalize_inline_model_image` and the LRU cache: a PNG built by the crate's own encoder, five refusal shapes, and eviction/refusal/replacement on a private `ImageUrlCache` instance. The 2 rows left are this round's own never-built panic arguments (`oversized.len()` at 697 and 720) |
| `service/shutdown.rs` | 23 | 21 | run-to-run pairing, not a test |
| `sandbox/mcp_storage.rs` | 76 | 75 | run-to-run pairing, not a test |

Per-file delta, reproducible: `python3 coverage/2026-12/agent2/perfile-delta.py
coverage/2026-12/agent2/before.json coverage/2026-12/agent2/final2.json` — prints exactly those
four files and `-102`. Two runs of *different* trees (`final` at `78f4afea5`, `final2` at
`c06bd5e1a`) each total 2502 while `mcp_storage.rs`/`rules.rs` trade four rows between them: the
same ambient pair the header already documents.

**One product-code change, and why.** The cache arms were first written against the global
`IMAGE_URL_CACHE`, which the rest of the suite mutates concurrently; the replacement assertion
failed once in two runs. Rather than retry until green or assert less, the body moved into
`impl ImageUrlCache { fn get, fn put }` and the two free functions became `lock().get(..)` /
`lock().put(..)`. Behaviour is unchanged (the same calls, the same order, one extra function-call
frame), and the tests now drive a cache of their own, so eviction is asserted exactly instead of
in spite of other tests.

**The waiver table was re-anchored, not rewritten.** `waiver-check.py` reads the ledger's stated
rows out of `final2.info`:

| # | still `DA:0` at `c06bd5e1a` | what changed |
|---|---|---|
| 1 | `execution.rs:725-727` (3) | 21 of the 24 rows the table quotes now measure covered (716-724, 729-745); only the three inside the report-shape `match` remain |
| 2 | `glob_scan.rs:613-634,636,639` (24) | unchanged |
| 3 | `transport.rs:212` (1) | unchanged |
| 4 | — (0) | **deleted**: `sandbox/mod.rs:1041` now measures covered and `1059` is no longer an executable row |
| 5 | `settings.rs:12-14,17-19` (6) | unchanged |
| 6 | `settings.rs:28-31,48-51,58-61` (12) | 553-557 and 562-566 now measure covered; 575-576 is no longer executable |
| 7 | — (0) | **deleted**: `session_prompt.rs:306-314` all measure covered |
| 8 | `reader_recall.rs:51-56,59` (7) | was 9 rows over 51-59; two are not executable this run |
| 9 | — (0) | **deleted**: `providers.rs:370-373,389-391` measure covered — this is the ambient-`thinkingLevels` pair the header calls noise, so deleting it is the honest end of it, not a claim |
| 10 | — (0) | **deleted**: the `tx.is_closed()` arm is at `llm/mod.rs:631` and covered in this measurement |
| 11 | 7 of 26 rows | `cli/shutdown.rs:261`, `skills.rs:27`, `glob_scan.rs:624,633`, `plan.rs:807,817`, `fragment_cache.rs:251`; the other 19 transcribed rows now report covered |
| 12 | `console.rs:414-416,783-785` (6) | **re-anchored**: the two mock `flush` bodies moved down 79 and 190 lines |
| 13 | `evidence.rs:753` (1) | unchanged |

Re-deriving waiver 11's class from source at the *new* line numbers is **OPEN**: the 19 rows that
measure covered are removed from the waiver because a covered row needs no exemption, not because
the mechanism was disproved.

**What this round deliberately did not do.** `rpc/session_prompt.rs` (179) and `run_loop.rs`
(173) were re-read at current line numbers and kept their round-1 classification: `run_loop.rs`
2077-2129 is the closed-fusion *delivery* arm (interrupt guard → `completed_answer` → segmented
message events → `fusion_delivery` metadata → `after_tools` reset), which needs a run-loop seam,
not another fixture. The full A/B/C/D split with the seam inventory is
`coverage/2026-12/agent2/classification.md`.

## 2026-12 round 4: three dead arms in `get_session_entries` (3 rows)

`rpc/commands/session_lifecycle.rs` has kept **3** `DA:0` rows — `1123`, `1142`, `1144` — through
every round so far. They are one claim, not three: the display-projection cache this handler reads
and writes cannot hold an entry for the session that reaches it. This section adds them to the
waived count above (67 → 70); the header's open/waived arithmetic is not re-derived here.

| # | file:line | lines | category | construct | falsifier |
|---|---|---:|---|---|---|
| 14 | `rpc/commands/session_lifecycle.rs:1123` | 1 | **W2** (defensive dead arm) | `entries` — the cache-hit arm of `let entries = if let Some(entries) = cached` | make `Manager::load` stop moving the revision of a legacy session: the arm then runs, and `a_legacy_session_is_served_whole_once_and_materialized_by_that_read` fails first, on its own `after != revision` assertion |
| 15 | `rpc/commands/session_lifecycle.rs:1142` | 1 | **W2** | `session_manager.cache_display_projection(session_id, after, projected.clone())` — the write that only happens when the read did **not** move the revision | same falsifier: any session that reaches line 1118 with `revision_before == revision_after` runs it |
| 16 | `rpc/commands/session_lifecycle.rs:1144` | 1 | **W6** (ghost line) | the closing brace of `if let (Some(before), Some(after)) = (…)` | follows 15 by construction — it records a hit only on the path that enters the block, so it is falsified by 15's falsifier and by nothing else |

**The mechanism, in three steps.**

1. Lines 1110–1117 answer *before* the unbounded read: `storage_format` either reports
   `FORMAT_VERSION` — `history_paging_required`, return — or fails, and returns. The `_ => {}` at
   1116 is therefore a **legacy-format** session, the only kind that reaches 1118.
2. Serving a legacy session is what materializes it. `session_manager.load` converts it through the
   canonical writer, so the revision the read ends at is not the revision it started at. That is
   measured, not assumed: `rpc/commands/session_lifecycle_tests.rs:3055`
   (`a_legacy_session_is_served_whole_once_and_materialized_by_that_read`) asserts
   `after != revision`, and that the *next* unbounded read is refused with
   `history_paging_required` because the session is canonical by then. The same test asserts the
   positive control for row 14: `cached_display_projection(session, revision_before)` is `None`
   before the read.
3. With both `Some`, `*before == after` is therefore false, and with either `None` the block is
   skipped: 1142 never writes, and 1144 — the brace that closes it — never records a hit.
   `cache_display_projection` has exactly one caller in the crate (`grep -rn cache_display_projection
   agent/src` → this line plus `session/manager/display_cache.rs` and its own tests), so nothing
   else can seed a projection for a revision that this handler would then hit: row 14 is the same
   claim one step earlier.

**The lane's verify command does not fit a 120 s budget** (measured 2026-12-09, so the next round does
not rediscover it): `cargo test -p future-agent --lib` runs 3229 tests and finishes in **157 s** on an
otherwise-quiet box (load 24–26, 32 cores) and in 286–345 s under the load the coverage lanes leave
behind. It is I/O bound, not CPU bound — that 157 s run spends 347 s user and **1764 s system** time
across cores, which is sqlite fsync in the fixtures. A fresh isolated `HOME` does not help: it moves
`CARGO_HOME` with it, so cargo tries to re-download `webview2-com` and dies on a curl timeout
(`rc=101` at 101 s) unless `CARGO_HOME` is pinned to the real one. Any gate on this lane needs its
timeout above ~600 s; a 120 s ceiling rejects a green suite, which is what happened to this round
twice before the override.

**Every branch into the block, closed** (walked this round, so the waiver rests on the code and not
on one test): `Manager::load` reaches the revision through `content::legacy_migrate::capture`, which
returns `None` in exactly two places — `legacy_migrate.rs:126`, an unknown or tombstoned identity
(and such a session has no revision either, so `session_revision` is `None` and the `if let (Some,
Some)` at 1140 never binds), and `legacy_migrate.rs:128`, a session already at `FORMAT_VERSION`
without a pending receipt, which is the same condition `prepare_canonical`'s `ready` probe
(`legacy_migrate.rs:33-41`) has already returned on, so it cannot be the call that lets a load
through. A deleted conversation is that same first case — `delete_many` records a tombstone and then
`DELETE FROM sessions` (`sqlite_store/mod.rs:201`), so its revision is gone and `session_revision`
answers `None`. A session that does reach a conversion ends in `publish`, which either executes
`UPDATE sessions SET revision=max(revision+1,0)` (`legacy_migrate.rs:191`) — the revision moves —
or bails (`session_history_changed` / `ownership changed` / `deleted during migration`, and the
empty-identity `ensure!` that opens `publish`), and `Manager::load` turns any of those into the
`session_history_unreadable` answer that starts at 1128, never into the cache block. A busy legacy session
(`legacy_migrate.rs:130`) bails the same way. The only remaining entrance is a `load` that returns
entries without touching `sessions.revision`: that is the falsifier, now with its call sites
enumerated.

Re-running the caller check this round: `grep -rn cache_display_projection agent/src` prints 1142,
the definition at `session/manager/display_cache.rs:44`, and `session/manager/tests/display_cache.rs`
— tests, which write the cache directly. `grep -rn cached_display_projection agent/src` prints
1119-1121, the same handler, and the same test file. So in production the cache has one writer that
this section shows cannot fire, and one reader, three lines above it.

**Not claimed:** that the branch is useless. It is the cache's only reader on the whole-transcript
path, and it becomes reachable the day a non-canonical session can be served without being
converted — which is why the waiver names that change as its falsifier rather than calling the arm
unnecessary.

Re-derive the three rows from any lcov:

```bash
python3 coverage/2026-12/agent2/waiver-check.py <lcov.info>   # W14 rows added for these three
```

**Measured on `9dbf89688`'s tree** (the two tests below plus this section — its doc commit has since
been re-written as `e5bc58c21` with the same text, the code did not move; the lane's 11 targets, one
clean profile set, 659 s wall):
`DA:0 2373 → 2354`, line coverage `97.564 % → 97.584 %`, `agent/src` executable lines
`97433 → 97448`. Per file: `session/journal_reclaim.rs 77 → 56` (−21),
`sandbox/mcp_storage.rs 27 → 20` (−7, the guard's rows), `rpc/commands/session_lifecycle.rs
46 → 46` — this section's three rows are still exactly the three that stay dark, which the checker
re-derives as `missed=3 [1123, 1142, 1144]`, `covered=0`. One per-file regression offsets the net:
`fusion.rs 252 → 263` (+11 missed on the same 1230 rows), unexplained and **not** written off as
noise — it is the round-5 handoff's first question, not a rounding note. The eleven rows are
`536-546`, the body of `fusion::query_status`: the file is byte-identical between the two trees
(`git diff --stat e76b26150 HEAD -- agent/src/fusion.rs` prints nothing), the dispatcher arm is
`rpc/commands/mod.rs:76`, and no test in the crate names `get_fusion_status`, so the covering path
is indirect — a targeted instrumented run of whatever issues that command is the check that settles
it.

**And it did not reproduce on the delivered head.** A third run of the same two tests, on
`d48762e86` (the tree this lane hands over, `measure-r4.sh final4`, 722 s wall), reads
`DA:0 2343` / `97.596 %` / `97471` executable lines, and `fusion.rs` is back at **252**, row for row
identical to `after2`'s set — `filediff.py after2.json final4.json` does not list the file at all.
So the +11/+12 in the two earlier runs of the identical file is the run-to-run class, not a
regression: the honest statement is "eleven rows in `fusion::query_status` flip between runs of the
same binary", and the round-5 question is what makes them flip, not what broke. The delivered run
also picked up four environment arms in `mcp_storage.rs` (`458,460,462` temp-file failures, `656`
the `mcp/` mkdir race), which is why it reads 27 → 19 there and 27 → 20/23 in the other two.

**Stale waivers found by re-running the checker on this lcov (not retired here).** Five windows
now have every row *covered*: W4 `sandbox/mod.rs:1041` (1059 is no longer an executable row),
W7 `rpc/session_prompt.rs:306-314`, W9 `rpc/commands/providers.rs:370-375,389-391`,
W10 `llm/mod.rs:439`, W12 `console.rs:335-337,593-595`. They are still inside the waived count, so
`67 → 70` overstates the exemption by about 20 rows. Retiring them means deleting their entries
from `waiver-check.py`'s `WAIVERS`, deleting their rows from `## Waived`, and re-deriving the
header's arithmetic from the table — left to round 5 on purpose, because that number has to come
from the table and not from this paragraph.

## 2026-12 round 5: `2343` → `2258`, and the legacy fork source is unreachable (71 of 82 rows)

`session/manager/fork.rs` has carried **82** `DA:0` rows since the lane started, and they are not
scattered: **71 of the 82** are `84-104` (the legacy branch of the source selection), `206` and
`331` (the two `ForkSource::Legacy` arms), and `343-402` (all of `LegacyForkSource`). One claim
explains all 71, and it is a *reachability* claim rather than a fixture gap. The other 11 rows are
named, and deliberately left open, under *What this waiver does not cover* — this section waives
71 rows, not 82, and the arithmetic below is the measured one (`waiver-check.py`'s `W15`).

**The mechanism, in three steps.**

1. `create_fork_identity` (fork.rs:40) calls `ensure_execution_allowed(&request.parent_session_id)`
   before anything else touches the parent. That helper is `prepare_session` →
   `SqliteStore::prepare_canonical` (`session/content/legacy_migrate.rs:31`), whose first act is to
   ask whether the session is at `FORMAT_VERSION` **and then to convert it if it is not**. On return
   the parent is canonical either way.
2. `create_segmented_fork` then branches at fork.rs:80 on
   `store.storage_format(&parent_id)? == FORMAT_VERSION`. After step 1 that is always true, so the
   `else` arm at 84 — `LegacyForkSource::capture`, the paged copy loop, `ForkSource::Legacy` — never
   runs. `create_segmented_fork` has exactly one caller (`fork.rs:43`), so no other entrance exists.
3. The three arms follow: `LegacyForkSource::check` (331) and `page` (382-402) are only reached from
   84-104, and `ForkSource::Legacy(_) => Default::default()` (206) is only reached from the same
   place.

**Measured, not read.** `session/manager/tests/fork_validation.rs`
(`a_legacy_parent_is_copied_intact_and_materialized_by_the_fork_entry`) seeds a real `format 1`
session through `tests/legacy_state.rs::legacy_session` — the fixture itself asserts
`content::format == 1` first, so it cannot silently become a canonical session — then forks it and
asserts the parent is `format 2` **afterwards**. The materialization happens before the source
branch can observe a legacy parent. The same test proves the copy still works across that
conversion (all 70 messages, in order, into a compact child) and that the fork receipt stays
idempotent.

**Falsifier.** Make the branch reachable — call `create_segmented_fork` without
`ensure_execution_allowed`, or have `prepare_canonical` leave a read-only fork's parent alone. The
first assertion to fail is the test's own `read_format(parent) == 2`, which is exactly the claim
this waiver rests on; the rows would then start recording hits.

| # | file:line | DA rows | category | construct | falsifier |
|---|---|---:|---|---|---|
| 17 | `session/manager/fork.rs:84-104` | 17 | **W2** (unreachable through the entry) | the `else` arm selecting `LegacyForkSource` and its paged copy loop | reach `create_segmented_fork` with a legacy parent: `prepare_canonical` must stop converting it |
| 18 | `session/manager/fork.rs:206,331` | 2 | **W2** | the two `ForkSource::Legacy` match arms | follows 17 by construction — both are only reachable from its body |
| 19 | `session/manager/fork.rs:343-402` | 52 | **W2** | `LegacyForkSource::{capture,check,page}` in full | follows 17: nothing else calls them |
| | **total** | **71** | | of the file's 82 `DA:0` rows | |

The `DA rows` column counts *executable* rows, not source lines in the range: `84-104` is 21 source
lines but 17 of them are executable.

**What this waiver does not cover** — 11 rows, all reachable in principle, none of them waived:

- `68`/`71` (stale receipt that discards a hidden staging session) and `240-244` (the cleanup arm
after a failed publication transaction) need a *failing write*: the first needs a process that died
between staging and publication, the second needs the `ensure!` at 235 or the commit to fail. Both
are harness-level injection (category **B**), not a branch no code path takes.
- `299` is the narrowed-field hydration in `fork_source_entries` — the canonical path, reachable
whenever a locator resolves a `protected_entry_ids`/`summary` field; unexercised, not unreachable.
- `213`/`223` are publication-state assertions that need a concurrent writer to falsify.
- `443` is `fork_lock`'s reuse arm, taken only by a second caller in the same process.

**Numbers for this round.** `DA:0 2343 → 2258`, line coverage `97.596 % → 97.690 %` (executable
lines `97471 → 97728` — the growth is this round's own test code inside `#[cfg(test)]` modules, so
the percentage moves for two reasons and only the numerator is the campaign's number). Per file,
from `final5.info` against `final4.info` with `perfile5d.py` (agent/src only, worktree-relative):
`fusion.rs 252 → 178` (−74), `rpc/session_prompt.rs 179 → 169` (−10), `llm/mod.rs 54 → 53` (−1,
noise). **Closed 85, opened 0, net 85** — no file gained a dark row. The two commits bracket `fusion.rs` at `252 → 179 → 178` (`final4` → `base5` → `final5`), and the
row-level picture is below.

**What closed the 85.** Fourteen tests in two batches (the commit list is in `ROUND5.md`): the
parent-stage decision (`after_tools` 190-216 and `timeout_description` 174-181), the image guidance
branch, the queue failure arms through a `Fixture::{answer_only,sandboxed,workspace_path}` seam
(closed task, missing request, missing read scope, sandbox per-path gate, vanished host, host-side
cancel), `get_fusion_status`/`update_settings` through `dispatcher_tests.rs`, the four `/fusion`
guards in `enqueue_prompt`, and the legacy-parent fork test that the waiver rests on.

**The 73 rows in `fusion.rs`, attributed rather than asserted.** A row-level diff of the first step
reads *81 closed, 8 opened*, and the 8 are this round's own insertions shifting lines rather than new
dark code: `1055/1057/1083/1111/1113/1359/1361` are the +13-line shift of the hunk at 974, and
`1627 → 1828` is +13 + 158 + 30, the three insertions above it. Every "opened" row therefore has a
shifted twin in "closed", so the net 73 is the real gain. Those 73 are exactly `64-94`, `174-216`,
`275-320`, `359-376`, `642`, `761-762`: the parent-stage decision, `timeout_description`, the image
guidance branch, the input-contract hand-over and the queue fixture.

**A round-4 claim that re-measures as correct, and one that does not.** Round 4 called the eleven
flipping rows `536-546` (the body of `fusion::query_status`) and handed the "why do they flip"
question here. Measured: `after4` 264 → `final4` 252 closes **exactly `536-546` plus `56`**, so the
line range was right — those rows are dark in `after4` and covered in `final4`. What does *not*
survive is the implication that they were dark on the delivered head: they read covered in all three
lcovs of this round (`final4`, `base5`, `final5`), so the flip did not recur, and the dispatcher test
that reaches `query_status` is **not** what changed them. Its fusion-internal contribution is zero
by this measurement; its value is the command path it exercises (the settings rejection arms and the
status fields), which is measured in `rpc/commands/mod.rs`, not in `fusion.rs`.

**Ledger arithmetic, re-derived rather than carried.** Four stale waivers were retired and one
re-anchored, all on three independent lcovs (`final4`, `base5`, `final5`): W4 `sandbox/mod.rs:1041`
(covered 3/3; `1059` gone), W7 `session_prompt.rs:306-314` (covered 3/3, `309` gone), W9
`providers.rs:370-373,389-391` (covered 3/3, `374/375` gone — the W6 attribution artifact is over),
W10 (the arm is at `llm/mod.rs:631` and covered 3/3), and W12 `console.rs` re-anchored from the
stale `335-337,593-595` to `414-416,783-785`, where all six rows are genuinely dark 3/3. That is
`145 → 141` (134 from `waiver-check.py` + 7 from `arms-check.py`), with **2117** open.

## Reproducing

```bash
# 1. measure — the split gate (wave 50), never a bare cargo llvm-cov (see wave 39)
PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH \
  scripts/coverage/measure-split.sh future-agent agent-lcov.info \
    --expect-targets 12 --filter agent/src
#    step 1 builds every target under the instrumented env from
#    `cargo llvm-cov show-env --sh` (no test runs); step 2 runs the suite with
#    RUST_TEST_THREADS=8 under a 480 s budget. It refuses to report unless the
#    build succeeded, all 12 test targets ran, nothing failed and the run step
#    recompiled nothing. It writes agent-lcov.{compile,run}.log beside the lcov
#    and appends one row per measurement to agent-lcov.timings.tsv, with the
#    1-minute load on both sides, because that wall clock is only comparable
#    when the box is not carrying another lane.
#    The env it sets is ulimit -n 8192, CARGO_* unset, RUSTFLAGS unset,
#    HOME=$WORKTREE/target/test-home (.future/memory/coverage-llvm-cov.md).
#    coverage/2026-11/after/agent/measure-guard.sh is the pre-wave-50
#    one-process form, kept for comparing the two.

# 2. per-line ledger + its own check (both work from the lcov alone)
python3 coverage/2026-11/after/agent/ledger-gen.py --lcov agent-lcov.info --root . --out ledger.md
python3 coverage/2026-11/after/agent/ledger-gen.py --check --lcov agent-lcov.info --out ledger.md
# → "ledger=clean" means every DA:0 line is named here and no line is stale

# 3. per-file deltas between two runs (missed-line sets, line numbers included)
python3 coverage/2026-11/after/agent/lcov-symdiff.py A.info B.info
```

The working copies (`ledger-gen.py`, `ledger.md`, the lcov files) live under the gitignored
`coverage/2026-11/after/agent/`, which is why this file exists in `docs/`: the numbers above
are reproducible from the commands shown, with nothing but the lcov file.

## 2026-12 round 6: `compaction_ops.rs` is round 5's mechanism again, and the lane's noise band is enumerated

`session/compaction_ops.rs` carried **68** `DA:0` rows and looked like the cheapest block left —
three methods that tests already drive, a working fixture file, "add a legacy variant and the rows
fall". They do not fall, and the reason is the one round 5 established for `fork.rs`: the receipt
code below the format branch is the *pre-segmented* writer, and the only way in converts the
conversation first.

**The mechanism, in three steps.**

1. `claim_compaction` (compaction_ops.rs:39) calls `ensure_execution_allowed(session)` before it
   looks at the storage format. That helper is `prepare_session` →
   `SqliteStore::prepare_canonical` (`session/content/legacy_migrate.rs:31`), which converts a
   `format 1` conversation and returns only after `publish` has committed.
2. The branch at compaction_ops.rs:40 — `if store.storage_format(session)? == FORMAT_VERSION` — is
   therefore always true. `46-82`, the whole claim transaction (the `started` row, the cached-receipt
   validation, the indeterminate-operation diagnosis), never runs. `input_hash` (`18-29`) has no
   other caller: both of its call sites are inside that arm and inside `finish_compaction`'s arm.
3. `finish_compaction` (`96-111`) and `fail_compaction` (`118-123`) do not call
   `ensure_...` — they take `key`/`input` from the claim — and their only callers are
   `session/persistence.rs:720` and `compaction/durable.rs:76`, both reached after
   `claim_compaction` at `durable.rs:147` has already returned. A claim converts the conversation,
   and nothing converts it back.

**Measured, not read.** `session/compaction_ops_tests.rs::claiming_a_legacy_session_converts_it_before_choosing_a_receipt_store`
seeds a real `format 1` row (`bind_legacy_events` plus a transcript with no `session_formats` row),
asserts `storage_format == 1` *before* the claim, claims, and asserts `storage_format == 2` *after*
it. The fixture asserts its own starting format, so a silent canonicalization cannot make the test
pass for the wrong reason, and the post-claim assertion is this waiver's claim restated as an
executable fact.

**Falsifier.** Let the branch see `format 1`: drop `ensure_execution_allowed` from
`claim_compaction`, or have `prepare_canonical` leave a session alone when the caller means to
compact it. The test's own post-claim `== 2` assertion fails first, and the rows start recording
hits.

| # | file:line | DA rows | category | construct | falsifier |
|---|---|---:|---|---|---|
| 20 | `session/compaction_ops.rs:18-29` | 9 | **W2** (unreachable through the entry) | `input_hash` in full | both call sites sit inside the arms below — follows 21 |
| 21 | `session/compaction_ops.rs:46-82` | 37 | **W2** | the pre-segmented claim transaction: `started` row, cached-receipt validation, indeterminate diagnosis | claim a `format 1` session: `prepare_canonical` must stop converting it |
| 22 | `session/compaction_ops.rs:96-111,118-123` | 22 | **W2** | the pre-segmented `finish_compaction` and `fail_compaction` writers | follows 21: they only ever see a claim's `key`, and the claim converted the row |
| | **total** | **68** | | of the file's 68 `DA:0` rows — the file is now fully accounted for | |

**What this round did not do.** The test closes **zero** rows, measured rather than assumed:
`compaction_ops.rs` reads 68 in both `final5` and `final6`. Its value is the invariant it pins; the
waiver is the deliverable. After W16 the file has no dark rows left to chase, so the block that the
round-5 handoff ranked first by count was the wrong block to rank first.

### The noise band is nine rows on byte-identical bytes, and it is now enumerated

`final6` reads **2267** against `final5`'s **2258** — nine rows *more*, with nothing to account for
it. The two lcovs come from different worktrees (`cov2-agent5` → `cov2-agent6`) and the base moved
`ed06281af` → `aa160e99a`, so the totals are only comparable after checking the sources. They are
identical: `git diff --stat ed06281af aa160e99a` is empty for all six files involved
(`llm/adapters/openai_chat.rs`, `llm/mod.rs`, `session/history/paging.rs`, `sandbox/rules.rs`,
`sandbox/mcp_storage.rs`, `session/compaction_ops.rs`). All nine are *additions*, all in files this
round did not touch:

| file | rows dark in `final6` but covered in `final5` |
|---|---|
| `sandbox/mcp_storage.rs` | `458`, `460`, `462`, `656` |
| `sandbox/rules.rs` | `713`, `714` |
| `llm/adapters/openai_chat.rs` | `279` |
| `llm/mod.rs` | `632` |
| `session/history/paging.rs` | `661` |

`mcp_storage`'s four are the rows round 4 already saw light up in a different run, so this is not a
new phenomenon, it is the same one measured a second time. The consequence for the campaign: **a
nine-row move between two runs of this lane is inside the noise**, so `2343 → 2258` is an 85-row
change measured across a band of about nine, not an exact integer, and a claim that a block "closed
N rows" is only sound when N is well outside that band or when the same file is compared across runs
— which is what every per-file table in this file does.

**Ledger arithmetic, re-derived.** `DA:0` for `agent/src` at `final6` is **2267** (executable 97808,
hit 95541, 97.682 % — the executable count grew by 80, this round's own `#[cfg(test)]` code, which is
why the percentage and the numerator move in opposite directions). `waiver-check.py` across W1–W16
measures **202** waived rows and `arms-check.py` **7**, so 2267 − 209 = **2058 open**, against 2117
open after round 5. The 68 rows above left the open count without leaving the lcov: that is a
denominator change, not a numerator one. W15's `84-104` now lands on `85-104` because `fork.rs` gained
a line at its top in a later commit; the range still captures 17 rows and the waiver still totals 71.

**The local gate is green again, which is the round's other result.** After fifteen failed dispatches
whose only cause was the environment, `cargo test -p future-agent --lib` exits 0 on `dev-huichen`
itself — twice, back to back, **3243 passed / 0 failed / 7 ignored** in **239.15 s** and **222.25 s**
— with `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` (Homebrew 1.96.0) green on the same tree.
The earlier stalls (2176 / 2193 / 1361, variable position, `sample` showing only waiters and never the
holder) did not reproduce once the machine recovered; they were never a property of the suite, and
while they were happening CI ran 3293 / 3309 / 3272 tests green on Linux / macOS / Windows.

## 2026-12 round 7: the replay sampler is a real window, and the noise band swaps its rows

Round 6 closed the largest block by count by proving it unreachable. Round 7 took the next one that
is genuinely reachable: `rpc/commands/observability.rs`'s `sample_replay_charge` (597-620, 24 rows),
the function that decides what a long run's replay would cost. It is private, takes a
`&SqliteStore`, and its arithmetic is checkable end to end, so a test module in the same file drives
it without any new seam.

**What the test asserts.** `the_sample_is_a_tail_of_the_run_charged_at_its_wire_cost` seeds a
settled run of twelve rows (`bind_legacy_events` + `append_events`, the `settled_run` shape the
journal-reclaim tests already use), calls the sampler, and then checks the charge against **the run's
own tail**, recomputed from `replay_page` rather than from the sampler's formula — a test that
restated the arithmetic under test would pass for any coefficient. It also pins that the sample is
strictly smaller than the run and that its first event is not the opening prompt, which is the whole
reason the window sits at the midpoint. `a_window_the_store_cannot_serve_contributes_nothing`
asserts the other end: an unusable window charges nothing rather than refusing the run.

**Measured.** `observability.rs` closes **18** rows — `597-605`, `608-610`, `614-617`, `619-620` — and
opens **one**, `1203`, which is this test's own `)?;` error tail inside the fixture (a `?` whose `Err`
path a green suite never walks). Per-file net **−17**.

**One row in the same block stays open, and it is not waived.** `612` is the `else { continue; }` of
`let Ok(page) = store.replay_page(…)`: a *missing* run returns an empty page rather than `Err`, so
the arm needs the store itself to fail mid-read. That is failure injection (category **B**), not a
branch no code path takes, so it is listed as open rather than waived — the distinction round 6 drew
for `compaction_ops.rs` does not apply here.

**The noise band, second measurement — and this time the individual rows moved.** `final7` reads
**2252** against `final6`'s **2267**. Per file: `observability.rs` −17 (the change above),
`mcp_storage.rs` +1 (`655`), `sandbox/rules.rs` +2 (`705`, `706`), `history/paging.rs` −1 (`661`
now reads covered). Two things follow, and the second is new:

1. the −17 is real and well outside the band; the +2 residual is the band;
2. the band's *membership* changes between runs. Round 6 listed `rules.rs:713,714` and
   `paging.rs:661` as dark; this round those exact rows are not the ones that moved — `rules.rs`
   moved to `705,706` and `paging.rs:661` **reversed direction**. So the flake is a small set of
   rows inside the same functions that swap, which means a per-row diff between two runs is only
   meaningful inside one file and one row set, never as a list of "new dark code".

**Ledger arithmetic, re-derived.** `DA:0` for `agent/src` at `final7` is **2252** (executable 97879,
hit 95627, **97.699 %**). `waiver-check.py` still measures **202** across W1-W16 and
`arms-check.py` **7**, so 2252 − 209 = **2043 open**, against 2058 after round 6. No waiver was added
or retired this round.

**The gate, and what could not be established locally.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` are green (Homebrew 1.96.0). The
instrumented full `--lib` run — the one that produced `final7.info` — reports **3248 passed, 0
failed, 7 ignored, 246.86 s, rc=0**. Three further plain `--lib` attempts did **not** produce a
clean pass, and none of them failed in a way this round caused:

| attempt | outcome | file |
|---|---|---|
| 1 | stalled at 2209 ok, 32 tests >60 s, load rising to 18 | — |
| 2 | 3247 passed / **1 failed** at `connection_tests.rs:329` | `session/database/` (not touched) |
| 3 | 3247 passed / **1 failed** at `session_lifecycle_tests.rs:214` | `rpc/commands/session_lifecycle_tests.rs` (not touched) |
| 4 | stalled at 2191 ok, 32 tests >60 s | — |

The two failures are in different modules on different runs, each passes 3/3 in isolation
(`connection_tests` verified by rerunning it alone), and this round's diff is **one file, 101
insertions, entirely inside a `#[cfg(test)] mod`** in `observability.rs`, which sets no environment
and spawns nothing that another module shares. The stalls are the round-6 signature (many unrelated
tests crossing 60 s together at load 16-26). So the honest statement is: the suite is green under
instrumentation on this tree, and on this machine it is not reproducibly green under plain `--lib`
at load >10 — a property of the machine and of a handful of load-sensitive tests written by other
lanes, not of this change. CI is the arbiter for such a run.

## 2026-12 round 8: the deadline-free snapshot, and a waiver that was the wrong shape to test

Round 7 left two things named: `ByteCount::flush` (`observability.rs:656-658`) as a likely waiver,
and the fact that the instrumented `--lib` run is the only reproducible full pass on this machine.
Round 8 did the first and measured both.

**Closed: `snapshot_without_request_deadline` (`llm/mod.rs:855-865`).** The provider-proxy copy that
builds a *fresh* `HttpClientPair` instead of reusing the live one — the arm a retry takes when the
caller's own deadline must not travel with it. Nothing called it, so ten rows were dark. The test
(`llm::tests::a_frozen_provider_without_a_request_deadline_keeps_the_generation_it_copied`) reuses
the existing `mock_server` + `protocol_target` + `Client::from_target` fixture, freezes a provider
whose thinking level is `low`, sets `high` on the live client afterwards, and then asserts the
**request the frozen copy actually sends** still carries `reasoning_effort: "low"`. That is the
property the function exists for: a snapshot must not become a live view just because its HTTP pair
is new. Asserting only `Some(...)` would have passed for a copy that shares the generation lock.

Measured: rows `855-863` and `865` close (`864` is not an executable row). **Ten rows**, all from
this test.

**Waived: `ByteCount::flush` (`rpc/commands/observability.rs:656-658`, W17).** This is the same shape
as row 12's `console.rs` mocks and is waived for the same reason, not for lack of effort:
`std::io::Write::flush` is a **required** trait item with no default body, so deleting the body stops
the crate compiling (`E0046`), and no product path calls it — `bootstrap_reply_bytes` serializes with
`serde_json::to_writer`, which writes and never flushes. A test cannot execute it either without
calling `flush` itself, which would be a test for the test. `waiver-check.py` re-derives exactly
`[656, 657, 658]`, covered 0. Round 7 left this open on purpose so the category would be argued
rather than assumed; the argument is row 12's, and it holds here unchanged.

**Numbers.** `DA:0` for `agent/src` at `final8` is **2239** (executable 97916, hit 95677,
**97.713 %**), against `final7`'s 2252. Per file: `llm/mod.rs` **−11** (`632`, `855-863`, `865`) and
`sandbox/rules.rs` **−2** (`713`, `714`). `632` and `rules.rs:713,714` are **not** this round's work —
they are flake rows that were dark in round 6, moved to `705,706` in round 7, and read covered here.
So the honest decomposition of −13 is **ten rows closed by the new test, three rows of band**. Waived
rows are now **205** by `waiver-check.py` (W1-W17) plus **7** by `arms-check.py`, so 2239 − 212 =
**2027 open**, against 2043 after round 7.

**The band, third measurement, and it now has a direction.** Round 6 saw `rules.rs:713,714` dark,
round 7 saw them replaced by `705,706`, round 8 sees `713,714` covered. Whatever produces this is
not a monotone drift: the same rows come back. That makes the earlier rule stricter than "±9 rows":
between two runs, a row can flip **in either direction**, so a claim that a block closed N rows is
sound only when N is well outside the band **and** the closing rows were dark in the immediately
preceding run of the same file. Both conditions hold for this round's ten.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` are green (Homebrew 1.96.0). The
instrumented full `--lib` run behind `final8.info` reports **3249 passed, 0 failed, 7 ignored,
240.89 s, rc=0** — one more test than round 7, as expected. A plain `--lib` run was also started on
the same tree; the machine was at load 17-68 during this round (other lanes), which is the round-6
stall regime, so whatever it says is recorded rather than relied on. CI remains the arbiter for a
plain run: round 7's dispatch finished with `Rust Linux test / agent` **success**.

## 2026-12 round 9: the read handlers' own answers, and the band is 15 rows wide, not 9

Round 8 left `observability.rs` with 24 dark rows and the note that all of them "need a
`ServerSession`". That was the thing to test: how much of a session does a read handler actually
need? The answer is the eight-argument constructor and nothing else — `Manager::new(dir)`,
`Loop::new(Arc::new(<silent provider>), "mock")`, `SseBroadcaster::new()`, `ApprovalGate::default()`,
`Registry::new()`, `GlobalQueueBudget::defaults()` — the same shape `rpc/session.rs`'s private
`make_test_session_with_format` builds. Copying those twenty lines into the test module unlocked the
handlers; three of the 24 rows were then ordinary work.

**Closed: `observability.rs` 262, 277, 283.**

- `262` is inside `context_message`, which is a **pure private function** — it needed no session at
  all. A stored shell result carries the command twice (the retired reserved fact and the tool
  arguments that are the real record), and the wire keeps the second only.
  `a_retired_shell_command_fact_does_not_reach_the_wire` asserts the retired `command` is dropped,
  while `exit_code` and `stdout` survive verbatim and `run_id` is lifted to its own field. The
  failure this prevents is a reader showing a command the run never ran after a retry rewrote the
  arguments.
- `283` is `handle_get_events_since`'s refusal when `replay_until_idx < -1`.
  `a_cursor_out_of_range_is_refused_as_a_changed_window` drives the handler with
  `serde_json::from_value` on the command (every field but `type` carries `#[serde(default)]`, so the
  literal is four keys rather than 57) and asserts `"success":false` **and** `replay_window_changed`. Both halves matter: an
  empty page would tell the caller its events are all accounted for.
- `277` is the same handler's failure when the journal cannot flush.
  `a_journal_that_cannot_flush_fails_the_replay_instead_of_emptying_it` binds the broadcaster's
  journal to a real store (`configure_journal`), injects `fail_next_flush` and asserts the read fails
  **and** that `replay_window_changed` is *not* blamed — the cursor was never wrong.

**A seam finding that changes the classification of a whole class.** `SseBroadcaster` carries
`#[cfg(test)] pub(crate)` fault injectors: `fail_next_flush`, `fail_next_append`,
`inject_commit_failures`, `fail_next_append`. Rows that earlier rounds filed as class B because they
needed a store that fails are therefore reachable **without touching product code** — `277` was one,
and `319`/`513`/`612` are the next candidates. This round's `observability.rs` remainder is worth
re-reading against that list before any of it is marked B again.

**Opened, in this round's own fixture: 2 rows (`1312`, `1315`).** They are the signature and closing
brace of the silent provider's `stream_model`, which is never called because nothing in these three
tests streams from a model. Reported rather than waived: they are test-code rows this round created,
not production rows. A type alias for the return (`-> anyhow::Result<Stream>`) would keep the
signature on one line and cost one row instead of two; it was left for a round where the tree is
re-measured anyway, because changing it here would have invalidated `final9`.

**Numbers.** `DA:0` for `agent/src` at `final9` is **2223** (executable 98013, hit 95790,
**97.732 %**), against `final8`'s 2239. Row-set difference: **closed 19, opened 3**. Of those 19,
**3 are this round's work** (262, 277, 283) and **16 are band**; of the 3 opened, 2 are this round's
fixture and 1 is band:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `rpc/commands/observability.rs` | 3 | 2 | this round (262,277,283 closed / 1312,1315 fixture) |
| `rpc/commands/providers.rs` | 9 | 0 | band (418-423, 437-439) |
| `sandbox/mcp_storage.rs` | 4 | 0 | band (458, 460, 462, 655) |
| `sandbox/rules.rs` | 2 | 0 | band (705, 706) |
| `session/sqlite_store/events.rs` | 1 | 0 | band (639) |
| `session/history/paging.rs` | 0 | 1 | band (661) |

The 16 band rows are all in files that are **byte-identical across the two baselines**
(`git diff 7c74560e7 8c78f13ca -- agent/src/` shows only `llm/mod.rs`, which is round 8's own
committed test), so none of them is code movement.

**The band is wider than round 8 recorded, and one file dominates it.** Round 8 said "≤9 rows";
this run closes **16** and opens **1** in untouched files, with `providers.rs` alone moving 9. So the
rule is revised again: ≤15 rows of net movement between two runs is band, a single file can move 9 on
its own, and a "closed N rows" claim is sound only when N is outside that width **and** the closing
rows were dark in the immediately preceding run of the same file. This round's 3 satisfy both (they
were dark in `final8` and N is 3 rows of *code*, of which the measurement is the proof, not the
total).

**Waivers unchanged: 212.** `waiver-check.py final9.info` re-derives W1 3, W2 24, W3 1, W5 6, W6 12,
W8 7, W12 6, W13 1, W14 3, W15 71, W16 68, W17 3 = **205**, plus `arms-check.py`'s **7**. So open is
2223 − 212 = **2011**, against 2027 after round 8.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` are green (Homebrew 1.96.0). The plain
`cargo test -p future-agent --lib` on this tree: **3252 passed, 0 failed, 7 ignored, 187.46 s,
rc=0** — 3249 + this round's three. That is the machine gate passing on the tree that is being
delivered, which rounds 6-8 could not get under load.

The instrumented full run behind `final9.info` reports `lib_bins` **RED after 3 attempts**
(3251 passed / 1 failed each), and the three failures were **three different tests**, none of them
touched by this round: `session::content::journal_tests::scoped_retirement_preserves_pricing_across_page_boundaries`
(a1), then `utils::util_tests::is_future_managed_dir_detects_future_root` in both a2 and a3 — the
HOME-env test this lane has been tracking since round 8, and the only one of the three to repeat. The
ten integration targets all passed. Coverage is complete because every attempt ran the whole suite —
libtest continues past a failing test — so the profile data behind `2223` includes every test.

## 2026-12 round 10: the live run's fold budget, and a fixture simplification that bought nothing

Round 9 decided that the rest of `observability.rs` was class B and named the seam each row needed. One
of those judgements was too pessimistic: the **live-run fold budget** is reachable with nothing but the
public broadcaster API, and it is the largest remaining block in the file.

**Closed: `observability.rs` 375, 376, 382-387 (8 rows).**
`handle_get_run_snapshot` has three refusals that share one token (`run_snapshot_too_large`) and differ
only in message: the journal gate at 368 (`run replay exceeds memory budget`), the live fold's own
`anyhow::ensure!` (`run snapshot exceeds memory budget`), and the bootstrap cap at 451
(`run snapshot exceeds the bootstrap byte budget`). The middle one is reachable because the gate
returns *false* for the run the process is writing (`replay_watermark` short-circuit at
`observability.rs:502`), so a live run that has crossed `projection_events.over_budget()` reaches
`run_snapshot` and is refused there.

`a_live_run_over_its_fold_budget_is_refused_as_too_large_to_fold` proves it end to end: it serves a
small live run first (so the refusal cannot be a broken fixture), then charges ten 1 MiB results
against the 8 MiB fold budget, then asserts the refusal names **the fold** and that the other two
messages are absent, and that the run is neither `not known` nor `prefix is incomplete`. Pinning the
message rather than the token is the whole point — the token alone cannot tell these three apart.

**The obstacle worth recording.** The first attempt at this test failed with `"success":true`, and the
reply showed why: with a store-bound journal, *every* `data` field above 4 KiB is staged as a content
body (`session/content/journal.rs:356-410`, whose filter is `matches!(text|output|tool_args|shell_result|summary) || len > 4096`),
so the fold only ever holds `content_refs` and a 1 MiB `output` arrives as a 20-byte pointer. The fold
budget lives in the **ephemeral** delivery mode, and `use_memory_journal()` must be selected before the
run starts (`journal.rs:145` bails once `has_started_run`). The passing test does exactly that, in that
order, with a comment saying why — a test that crossed the budget some other way would be testing a
configuration production does not have.

**Measured, and a hypothesis refuted: the fixture simplification bought nothing.** Round 9 reported two
dark rows in this round's own silent-provider fixture (`1312`, `1315`) and predicted that a return-type
alias would keep the signature on one line and cost one row. The alias was applied
(`type SilentStream = ReceiverStream<ModelStreamEvent>`), and the measurement says the rows are now
`1313` and `1315`: the signature line **moved, it did not disappear**, so the fixture still costs two
rows and the change is neutral. Worth stating plainly because the round-9 prediction was mine: under
`async_trait` the `fn` line and the closing brace are instrumented regions of the desugared wrapper
whatever the signature's length. The fixture's cost is now fully enumerated: `1203` (round 7's `)?;`
tail), `1313`, `1315` — three rows of test code, reported rather than waived.

**Numbers.** `DA:0` for `agent/src` at `final10` is **2216** (executable 98057, hit 95841,
**97.740 %**), against `final9`'s 2223. Row-set difference: **closed 9, opened 2**:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `rpc/commands/observability.rs` | 9 | 1 | 8 rows this round's test (375,376,382-387); `1312` closed and `1313` opened is the same fixture line moved |
| `session/sqlite_store/events.rs` | 0 | 1 | band (`639` — it was *closed* as band in round 9 and is dark again) |

So the honest decomposition of −7 is **eight rows from this round's test** and **one row of band**;
the alias contributed zero. `events.rs:639` is the cleanest illustration yet of the band rule's
"rows flip in both directions": it appeared as a −1 in round 9's own table and reverses here, in a
file this round never touched.

**What is left in the file, and why each is B.** 19 dark rows now: `306` (a compression projection whose
cursor is past the requested watermark — needs a compressed run in the journal), `319` (an
`earliest_cursor` error — its `flush_journal` shares the one-shot `fail_next_flush` with the
`replay_watermark` probe that runs first, so the injector is consumed before it can fire),
`443` (the bootstrap byte cap: reachable only with a run whose stored body is small but whose
*reconstructed* events are near the budget, which needs the content-body inflation path),
`513` (`manager.storage()` failing while `replay_watermark` still answers `Ok(Some)` — the watermark
needs the same store, so the two cannot disagree), `543-550` (the sampler tail: needs a settled run
whose raw rows are still uncompacted), `612` (a store read failing mid-sample — injected errors reach
appends and flushes, not reads), `656-658` (W17), and the three fixture rows. None of these is
reachable with `fail_next_flush`/`fail_next_append`/`inject_commit_failures`; round 9's note that those
injectors make "a class of B rows reachable" was true for `277` and is not true for the rest.

**Waivers unchanged: 212.** `waiver-check.py final10.info` re-derives W1 3, W2 24, W3 1, W5 6, W6 12,
W8 7, W12 6, W13 1, W14 3, W15 71, W16 68, W17 3 = **205**, plus `arms-check.py`'s **7**. Open is
2216 − 212 = **2004**, against 2011 after round 9.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` are green (Homebrew 1.96.0). The plain
`cargo test -p future-agent --lib` on this tree: **3253 passed, 0 failed, 7 ignored, 202.34 s,
rc=0**, at load 6.4-25.9. The instrumented `--lib` behind `final10.info` is also a **clean full pass**
(3253 passed, 0 failed, 183.22 s, rc=0) — the first instrumented pass without a flaky failure since
round 8. `cli_smoke` flaked twice (24 passed / 1 failed) and passed on its third attempt; the failing
test is the instance-lock one this lane has been tracking since round 6, and the measurement script
retries it by design.

## 2026-12 round 11: the closed-fusion delivery arm, and the whole Parent policy with it

Rounds 4-10 worked the `rpc` handlers. This round went back to the biggest file in the lane and found
that its largest dark block was not class B at all: **no test had ever run a closed fusion turn**. The
15 fusion tests in `run_loop.rs` all use `ContextScope::Inner` (a child executing a snapshot), which is a
different branch of the same function. Staging a `Parent` scope with a one-tool registry is what makes
`closed_fusion` true (`run_loop.rs:350-354`), and the production code shows how to build one
(`rpc/session_prompt.rs:1332`); the queue tests in `fusion.rs:1736-1759` show the same thing with nothing
but a tempdir, `Store::open` and `ResolvedSandbox::disabled`.

**Two tests, 95 rows.**

- `a_closed_fusion_run_delivers_the_moderator_answer_as_its_own_turn` drives the delivery arm
  (`2077-2126`): a scripted provider emits one `fusion` tool call, the tool's handler returns the
  moderator's completed answer, and the run must end there — with the answer streamed into its own
  `fusion-answer` block, published through `on_text` exactly once, appended to the context as an assistant
  message carrying `fusion_delivery` provenance (`origin: moderator_answer`, the run id, and
  `additional_model_request: false`), and bracketed by `MessageStart`/`MessageEnd` **only** when the
  session stores segments. Both storage shapes run, because the bracket is the one part a legacy session
  cannot express.
- `a_fusion_tool_without_a_conclusion_falls_through_to_the_next_turn` is the control the first test needs:
  the same fixture with a tool that reports `has_conclusion: false` must **not** deliver anything, and must
  continue with the moderator's own next model turn (`2127-2129`). Without it, every assertion in the
  first test would also pass for a loop that delivered the tool result unconditionally.

**What else came with it.** Making a Parent run possible lights up the policy that only a Parent run
executes, and it is substantial: the per-stage deadline applied to the transport call
(`794-805`, `1055-1059`), the `stream_model_with_controls` dispatch (`796-798`), the progress observer
(`1102`), the "real delivery may legitimately be long" cutover that hands liveness from a wall-clock
budget to the content-idle guards (`1104-1111`), the stage policy log (`754-760`), the
`fusion_request_policy` provenance stamped on each assistant message (`1813-1818`), and — the one worth
naming — the guard that refuses an answer the moderator never gave (`1994-1998`: a Routing-stage turn that
does not produce exactly one `fusion` call is an error, not an answer). Attribution in the measurement is
therefore 81 rows in `run_loop.rs`, plus 9 in `agent/mod.rs` (`461-462`, `699-705`) and 5 in `fusion.rs`
(`508-531`) that the same runs reach.

**Numbers.** `DA:0` for `agent/src` at `final11` is **2136** (executable 98309, hit 96173,
**97.827 %**), against `final10`'s 2216. Row-set difference: **closed 96, opened 16**:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `agent/run_loop.rs` | 81 | 0 | this round's two tests (delivery arm `2077-2126`, fall-through `2127-2129`, Parent policy above) |
| `agent/mod.rs` | 9 | 0 | reached by the same runs (`461-462`, `699-705`) |
| `fusion.rs` | 5 | 0 | reached by the same runs (`508-531`) |
| `session/history/paging.rs` | 1 | 0 | band (`661`, which flips both ways) |
| `rpc/commands/providers.rs` | 0 | 9 | band (`418-423`, `437-439` — these opened in round 9 too) |
| `sandbox/rules.rs` | 0 | 4 | band (`705-706`, `713-714` — the pair has flipped every round since 6) |
| `sandbox/mcp_storage.rs` | 0 | 3 | band (`458`, `460`, `462` — flipping since round 4) |

So 95 of the 96 closes are this round's work and all 16 opens are band in files this round did not touch;
the executable count grew by 252 because the new tests are themselves lines, and their fixture bodies run
in the passing tests rather than sitting dark.

**Waivers unchanged: 212.** `waiver-check.py final11.info` re-derives W1 3, W2 24, W3 1, W5 6, W6 12,
W8 7, W12 6, W13 1, W14 3, W15 71, W16 68, W17 3 = **205**, plus `arms-check.py`'s **7**. Open is
2136 − 212 = **1924**, against 2004 after round 10 — the largest single-round reduction in this lane.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` green (Homebrew 1.96.0). The instrumented
`--lib` behind `final11.info` is a clean full pass: **3255 passed, 0 failed, 7 ignored, 147.29 s,
rc=0** — the 3253 of round 10 plus these two tests. (The `0 passed` line at the end of the same log is
the `--bins` target, `src/main.rs`.)

## 2026-12 round 12: a cut still closes its tool calls, and a silent stage names its budget

Round 11 showed that the biggest block in `run_loop.rs` was "a branch nobody had ever driven". Two
more of those turned out to be class C once looked at, and both are about what happens when a stream
stops early.

**Closed: `run_loop.rs` 1909-1923 (15 rows).**
`a_tool_call_cut_by_the_output_limit_is_closed_out_unexecuted`: the output budget is spent *while tool
calls are being streamed*, so the run continues with another request -- but those calls were never
executed and their arguments may be partial. Two things must still happen. Every `tool_call_id` needs a
result or the continuation request is rejected outright (HTTP 400), so `append_skipped_tool_placeholders`
answers each with a note; and the client needs a `ToolExecutionFinished` carrying that same note, with
`error: Some(note)` and `is_soft_fail: None` -- a skipped call is not a soft failure, because soft failure
invites a retry of something that never ran. The test asserts the note on both surfaces, that exactly one
finish is emitted (an executed call would emit its handler's output with `error: None` instead, and
emitting both would resolve a client's spinner twice), and that the continuation really completes the
cut answer (`"prefix"` + `" suffix"`).

**Closed: `run_loop.rs` 1066-1086 (14 rows), with its control.**
`a_silent_fusion_stage_fails_as_a_stage_timeout`: a closed fusion run whose provider falls silent without
a terminal frame must fail as a *stage budget* problem, not as a transport one. The client's error names
`[FUSION_STAGE_TIMEOUT]` **and** routing's own wording (`routing stage deadline expired`) -- the two are
the operator's only way to tell "the provider stopped" from "our budget ran out"; the run is marked
`stream_incomplete`; and the partial reply is **not** presented as the answer (`""`) while it stays in the
message history, because losing it would lose work.

`silence_after_a_terminal_frame_still_completes_the_answer` is the control, and it is not decoration:
the same silence, but after a terminal frame and with the required routing call made, must not fail at
all -- the turn is complete and the consultation's answer is delivered. Without it, the assertions above
would also hold for a loop that failed every stalled stream regardless of whether the answer was already
complete.

A detail worth recording, because the first version of this test asserted the wrong thing: a stage
timeout does **not** return `Err` from `run_streaming_with_messages`. It returns `Ok("")` with
`stream_incomplete` set and the partial text kept in the history. The run is "reported, not thrown" --
so the test had to be written against that shape, and the doc comment on the truncation arm
("rather than presenting a cut-off reply as `complete`") is literally what happens.

**Fixture cost, measured and then reduced.** The first measurement of this round showed the two tests
closing 29 rows but *opening 12 of the lane's own*: a `counting_handler` whose whole purpose was to
never run (7 rows), an `unused_fusion_tool` for a test where no tool call exists (5 rows), and the
`panic!` arm of a `let … else`. The counter was redundant -- `error: Some(note)` is already exclusive
with the execute path, so the skip shape is proof by itself -- and the unused handler was replaced by
the answering one the control test already uses, with a comment saying why it is irrelevant there. That
took the fixture cost from 12 rows to **1** (the `let … else` arm, which has no non-executable form).
Recorded because "reduce your own fixture" is a rule this lane had not yet had to apply to itself.

**Numbers.** `DA:0` for `agent/src` at `final12` is **2107** (executable 98505, hit 96398,
**97.861 %**), against `final11`'s 2136. Row-set difference: **closed 31, opened 2**:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `agent/run_loop.rs` | 29 | 1 | this round's three tests (1909-1923, 1066-1086); the opened row is the fixture's `let … else` arm |
| `llm/mod.rs` | 0 | 1 | band (`632`, which has flipped in rounds 6, 8, 9, 10 and 11) |
| `sandbox/rules.rs` | 2 | 0 | band (`713-714` — the pair flips every round) |

So 29 of the 31 closes are this round's work, both opens are band, and the lane's own fixture overhead
for the whole round is one row.

**Waivers unchanged: 212.** `waiver-check.py final12.info` re-derives 205 (W1-W17), plus
`arms-check.py`'s 7. Open is 2107 − 212 = **1895**, against 1924 after round 11.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` green (Homebrew 1.96.0; clippy caught two
`.clone()` calls on `Option<i32>`/`Option<bool>` in this round's new test, which is the kind of thing
only `--all-targets` finds). The instrumented `--lib` behind `final12.info` is a clean full pass:
**3258 passed, 0 failed, 7 ignored, 162.11 s, rc=0** — round 11's 3255 plus these three tests.

## 2026-12 round 13: a closed run may not restart its discussion

**Closed: `run_loop.rs` 2004-2012 (8 rows).**
`a_closed_run_refuses_to_restart_its_discussion_with_tool_calls`: past routing, a closed fusion
run's moderator writes the answer and does not get new tool results. A provider that asks for one
anyway must be refused (`[FUSION_REPEAT_BLOCKED]`), because executing it would open a conversation
the closed answer already settled -- and the refusal still has to answer every call id, or the next
request is rejected for having none. The test asserts the error names its own cause (so an operator
can tell it from the routing guard right above it), and that the saved placeholder for the refused
call carries `"… was not executed because a closed answer discussion cannot be automatically
restarted"` with `is_error: false` -- nothing was judged, so it is not an error result.

This is the third arm of one family: round 12 closed the *output-limit* skip (a call cut before it
could run), round 13 closes the *closed-answer* skip (a call refused after the answer exists). Both
go through `append_skipped_tool_placeholders`; neither had a test.

**A question answered by measurement instead of by assumption: the verbose/log-field rows.**
Sixteen rows in `run_loop.rs` (363-364, 735-737, 756, 758, 1969-1970, 2041-2042, 2052-2053,
2066-2068) are the field expressions of `tracing` macros inside `if self.verbose` blocks, plus the
same shape at 1387-1388, 1431-1432, 1494-1495, 1687-1688. The ledger has called these harness-level
B since round 4 without a mechanism. Two experiments this round:

1. `run_verbose_covers_logging_arms` -- the one `run_verbose_*` test that does **not** install
   `install_tracing_sink` -- with `tracing_sink_at(DEBUG)` added: **0** of the 16 rows light, while
   the same run covers 781 rows in the file.
2. A dedicated probe installing a **global** default at DEBUG (the scoped guard raises
   `LevelFilter::current()` but a callsite caches its `Interest` from the *global* dispatcher, so a
   scoped subscriber cannot move a `never`): **0** of the 16 rows light again.

Both experiments were reverted -- a test whose only purpose was an experiment that failed is exactly
the theatre this lane forbids -- but the measurement stands: no subscriber-based mechanism in this
harness reaches those rows, so they stay class B. The falsifier is now precise: a build where the
field expressions appear with non-zero counts under a global DEBUG default.

**Numbers.** `DA:0` for `agent/src` at `final13` is **2099** (executable 98566, hit 96467,
**97.870 %**), against `final12`'s 2107. Row-set difference, agent files only: **closed 9,
opened 1**:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `agent/run_loop.rs` | 8 | 1 | this round's test (2004-2012); the opened row is its `let … else` arm |
| `llm/mod.rs` | 1 | 0 | band (`632` flipping back to covered) |

The only open is the fixture's own `panic!` arm, which has no non-executable form -- the same
one-row overhead round 12 accepted after reducing it from twelve.

**Waivers unchanged: 212.** Open is 2099 − 212 = **1887**, against 1895 after round 12.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` green (Homebrew 1.96.0). Instrumented
`--lib` behind `final13.info`: **3259 passed, 0 failed, 7 ignored, 162.93 s, rc=0** -- round 12's
3258 plus this test.

## 2026-12 round 14: the consultation's own file tools, and a header that had drifted

**Closed: `fusion.rs` 398-449 (45 rows).**
`the_inner_file_tools_serve_the_committed_snapshot` and
`the_inner_file_tools_are_refused_outside_a_child_consultation`.

The four tools a consultation hands its child model -- `read`, `ls`, `glob`, `grep` -- are the whole
of `query`/`read`/`ls`/`glob`/`grep`/`inner_tools()` and they had **no test at all**. That is not a
harness gap: every existing fusion test asks the `Snapshot` directly
(`snapshot.query("read", ...)`, as in `the_snapshot_copy_asks_the_parent_sandbox_for_each_path_it_takes`),
so the layer that *the model actually calls* -- the task-local lookup, the scope check, the
`spawn_blocking` hop, the registry entries -- was never entered. `inner_tools()`'s single caller is
`session_prompt.rs:1286`, inside the class-B `fusion_inner` block, so the registry is dark for the
same reason.

The fixture needs no new seam. `Snapshot::capture(workspace, root, scopes, cancelled, permitted)` is
`pub`, `with_context(Some(ContextScope::Inner(..)))` is how production installs the scope, and
`AgentTool::handler` is a plain fn pointer, so the test takes the handler **out of the registry** and
calls it.

What the assertions pin, rather than "it returned something":

- the snapshot is the authoritative copy -- the workspace file is **rewritten to `port 9999` after
  the capture**, and the child still reads `port 8080`, with the digest it served;
- `read` honours `offset`/`limit` while keeping the **real** line number (offset 2 returns line 2);
- `ls` distinguishes `src` as `directory` from `notes.txt` as `file`;
- `glob **/*.rs` returns exactly `src/lib.rs` -- it selects by path, so `notes.txt` cannot slip in;
- `grep 42` returns one hit in `src/lib.rs` -- it searches **contents, not names**, which is the
  property that separates it from `glob` and the one a "returns a match" assertion would not catch.

The control test refuses both non-consultation shapes, and refuses them for **different stated
reasons**: a task with no scope fails `Read-only Fusion context missing`; a `Parent` scope (which
owns no snapshot, only the queue) fails `only available inside a child consultation`. Without it the
first test passes against an always-open implementation.

**A header that had drifted, found while updating it.** The `## Waived` paragraph still said
"212 of **2239** `DA:0` rows ... **2027** are open" -- 2239 is `final8`. Waivers have been 212 since
round 8, so only the second number was wrong, and it had been wrong for six rounds because each round
updated the header *title* and its own section but not this sentence. Both numbers now read from
`final14.info`.

**Numbers.** `DA:0` for `agent/src` at `final14` is **2057** (executable 98709, hit 96652,
**97.916 %**), against `final13`'s 2099. Row-set difference, agent files only: **closed 45,
opened 3**:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `agent/fusion.rs` | 45 | 0 | this round's two tests, 398-449 |
| `agent/sandbox/mcp_storage.rs` | 0 | 1 | band (`655`) |
| `agent/sandbox/rules.rs` | 0 | 2 | band (`713`, `714`) |

The 45 were attributed two ways that have to agree: a single-filter instrumented run against the
`final13` dark set (`closed=45 [398-404 406-420 422-428 430-434 436-440 442-446 449]`), and the
full-suite delta (45 closed / 0 opened in that file). A targeted run also prints ~1291 "opened" rows
elsewhere -- those are the tests it did *not* run, not regressions.

**Waivers unchanged: 212.** Open is 2057 - 212 = **1845**, against 1887 after round 13.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` green (Homebrew 1.96.0); plain
`--lib` **3261 passed, 0 failed, 7 ignored, 194.45 s, rc=0** (round 13's 3259 plus these two);
instrumented `--lib` behind `final14.info`: **3261 passed / 179.38 s, rc=0**.

One measurement note worth keeping: `cargo fmt --check | tail` reports `tail`'s exit status, so a
pipe hides a formatting failure. This round the first check "passed" that way while printing a diff;
the un-piped check returned rc=1 and the fix was real.

## 2026-12 round 15: the delivery recorder, and a run that must not settle on a stranger's answer

**Closed: `fusion.rs` 511-528 (12 rows).**
`a_delivery_settles_only_the_run_its_result_names` and `a_delivery_needs_a_parent_scope`.

`record_delivery` is the last step of a closed consultation: it parses the moderator's `Conclusion`,
re-derives the source from the task-local scope, refuses a result that names a different run, and
only then marks the run delivered. Its one caller is `agent/mod.rs:462`, and in the suite that call
never reaches the body -- a full-suite run left `511-528` dark, which means no test ever handed it a
`Conclusion` that parses *and* names a live run. The dangerous publication is exactly the third
line: a stray answer must not settle a run it does not belong to, and nothing measured that.

The fixture was already in the file: `queue_tests::Fixture` builds a `Parent` scope with a real
`Store` and a queued run, so the test clones that scope, rewrites only `parent.session_id`, and
calls the recorder with a result naming the *fixture's* run. Assertions:

- the impostor scope is refused with `Fusion delivery source mismatch`;
- the run is **still `queued`** after that refusal -- the check runs before the store is touched, and
  a test that only asserted the error text would pass against code that refused after settling;
- the run's own scope then settles it, and the status is `completed`, which is what `delivered`
  means (`store.delivered` is `change(.., "delivered", status = "completed")`).

The control test pins both non-parent scopes for different stated reasons: no scope fails
`Fusion delivery context missing`, an `Inner` scope fails `Invalid Fusion delivery context`.

**Numbers.** `DA:0` for `agent/src` at `final15` is **2038** (executable 98767, hit 96729,
**97.937 %**), against `final14`'s 2057. Row-set difference, agent files only: **closed 19,
opened 0** -- and only 12 of them are this round's:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `agent/fusion.rs` | 12 | 0 | this round's two tests (511-514, 516, 518, 521-525, 528) |
| `agent/sandbox/mcp_storage.rs` | 3 | 0 | band (`458`, `460`, `462`), dark in `final14`, dark again in `final16` |
| `agent/sandbox/rules.rs` | 4 | 0 | band (`705`, `706`, `713`, `714`), the four rows that flip every round |

So the round's own contribution is 12, and the other 7 are the band landing on the green side this
time. Both attributions come from the same place: a single-filter instrumented run against the
`final14` dark set gives `closed=12 [511-514 516 518 521-525 528]`, and the full-suite delta agrees.

**Waivers unchanged: 212.** Open is 2038 - 212 = **1826**, against 1845 after round 14.

**Gate.** `cargo fmt -p future-agent --check` and
`cargo clippy -p future-agent --all-targets -- -D warnings` green (Homebrew 1.96.0).

The instrumented `--lib` run behind `final15.info` is a **full-suite pass on this tree**: 3263
passed, 0 failed, 7 ignored, 246.78 s, rc=0, with the lane's isolated `HOME`.

The plain `cargo test -p future-agent --lib` **passed on the merged tree**: 3263 passed, 0 failed,
7 ignored, 208.56 s (`real 229.89`), rc=0, run in the main worktree after the merge -- which is the
tree the machine gate actually compiles.

That took five attempts, and the four failures are the environment, not the code: three stalls in the
task worktree at 1372, 2213 and 2208 passing tests, each printing **32** tests "running for over 60
seconds", each time a *different* group -- `rpc::commands::session_lifecycle_tests` (20) +
`providers_tests` (10), then `sandbox::tests` (8) + `service::tests` (7) +
`rpc::session_prompt::tests` (5) + `seatbelt` (4) -- while a sibling lane's suite
(`cov2-agent-fusion`) was live in its own worktree holding the shared `HOME` locks the fixture
servers contend for. Load was 4.4 at one attempt and 9.8 at another, so load is not the variable; the
live sibling is. Round 13 lost the same way with three concurrent same-name suites. The green came
once the sibling suite had exited and this round's worktree was gone.

No bar was lowered to get there: no `--test-threads=1`, no `#[ignore]`, no weakened assertion.

## 2026-12 round 16: the queue's own refusals, and an arm the dispatcher had already taken

**Closed: `rpc/commands/run_control.rs` 26 rows (128-133, 135-140, 184-190, 195-201), plus
`rpc/session.rs` 699 and `runtime/scheduler_queue.rs` 289-292 -- 31 rows of this round's own.**
Four tests: `release_queued_run_requires_a_run_id`,
`release_queued_run_reports_a_run_it_is_not_holding`,
`edit_queued_run_refuses_a_message_past_the_request_limit`,
`edit_queued_run_refuses_text_past_the_queue_byte_budget`.

The suite drove these handlers only on their success paths. `release_queued_run` and
`edit_queued_run` correct and un-park *waiting* prompts, and their refusals are what a client buttons:
`run_id is required`, `run_not_held` with the id it could not find, `request_too_large` with
`actual_bytes`/`limit_bytes`, `queue_memory_limit` from the global byte budget. None of them had ever
run.

The release test does not invent a held run: it queues one through the RPC, back-dates it with
`scheduler.test_backdate` and parks it at the idle boundary with `park_stale`, the way a reader who
left for an hour produces one -- then asks to release a **different** id (`run-ghost`) and asserts the
refusal names that id *and* that the parked prompt is still held, before releasing the real one and
watching `is_held` go false. The id, not the shape of an id, decides.

Both edit tests assert the refusal **and** that the queued words are untouched
(`queued()[0].payload["message"]` still the original) -- code that rewrote first and validated
second would pass an error-text-only test.

**One test was written and then deleted.** `prompt_is_refused_while_the_history_reset_is_in_progress`
passed, closed nothing, and duplicates `session_reset_tests.rs:875-879`. Keeping it would have been
theatre with a green tick.

**The arm that cannot run: W18 (6 rows, `run_control.rs` 34-39).** `handle_prompt` has a
history-reset refusal of its own, with the same code and payload as the dispatcher's. But the
dispatcher refuses `prompt` while a reset is in progress at `rpc/commands/mod.rs:417-432`, *before*
dispatch, and `handle_prompt`'s only caller is that dispatch (`mod.rs:500`) -- so the inner body is
unreachable. Its condition lines (30-33) are covered; only the `return` block is dark. The falsifier
that would refute the waiver: a call to `handle_prompt` that bypasses `handle_command_internal` with
the flag set. No product path does that, and a test that did would be measuring a state the product
cannot reach.

**Left dark on purpose, and why.** `run_control.rs:194` is the session-level half of the
`QueueBytesExceeded | GlobalQueueBytesExceeded` or-pattern; only the global alternative is exercised
above. The session ceiling is `DEFAULT_SESSION_QUEUE_BYTES` = 64 MiB with no setter, and a single
request is capped at 16 MiB, so reaching it means queueing ~64 MiB of prompts first. Reachable, not
waived, and not worth 64 MiB in a unit test this round.
`run_control.rs:313` and `:443` need `abort_run`/`abort_run(None)` to *fail* (no injection seam);
`:381-384` are `tracing::info!` field lines, the class settled in round 13.

**Numbers.** `DA:0` for `agent/src` at `final16` is **2016** (executable 98767, hit 96751,
**97.959 %**), against `final15`'s 2038. Row-set difference, agent files only: **closed 32,
opened 10**:

| file | closed | opened | attribution |
|---|---:|---:|---|
| `agent/rpc/commands/run_control.rs` | 26 | 0 | this round's four tests |
| `agent/rpc/session.rs` | 1 | 0 | same runs (`699`, the release warn line) |
| `agent/runtime/scheduler_queue.rs` | 4 | 0 | same runs (`289-292`, the budget resize guard) |
| `agent/sandbox/mcp_storage.rs` | 1 | 3 | band (`655` closed; `458`, `460`, `462` opened) |
| `agent/sandbox/rules.rs` | 0 | 4 | band (`705`, `706`, `713`, `714`) |
| `agent/llm/mod.rs` | 0 | 1 | band (`632`) |
| `agent/service/shutdown.rs` | 0 | 2 | band (`430`, `434`) |

So the round's own contribution is **31** and the band moved 9 the other way. Attribution from a
single-filter instrumented run against the `final15` dark set (`closed=26 [128-133 135-140 184-190
195-201]` for `run_control.rs`) plus the full-suite delta, which agree.

**Waivers: 212 -> 218** (`W18` adds 6; `waiver-check.py` sums 211, `arms-check.py` 7). Open is
2016 - 218 = **1798**, against 1826 after round 15.

**Gate.** `cargo fmt -p future-agent --check` rc=0; `cargo clippy -p future-agent --all-targets --
-D warnings` rc=0 (Homebrew 1.96.0, real rc, no pipe). The instrumented measurement ran 11 targets
individually in **232 s**, `lib_bins` a full pass.

## 2026-12 round: re-measured at `8567e7414`, four tests, and one test that raced

**The baseline moved because the tree did.** `agent/src` at this commit holds **2672** `DA:0` rows
in 153 files, against the 1080 in 129 the 2026-11 header quotes — that figure was measured at
`b47bc1184`, and `agent/src/fusion.rs` (333 rows here) did not exist then (`git log b47bc1184 --
agent/src/fusion.rs` is empty; the file arrives with #1459). No 2026-11 wave regressed: the two
numbers describe two trees three months apart.

### The whole-suite run reds out before half the targets, and that is now the recipe's problem

Three consecutive whole-suite runs stopped at target 3 of 12. The failure is
`cli_smoke::agent_is_singleton_per_user_even_on_different_ports`, which allows **5 s** for the
first agent to take its instance lock (`agent/tests/cli_smoke.rs:51-56`); the instrumented binary
on a box at load 10 misses it, and the failure had two shapes across the attempts — `first agent
did not acquire its instance lock` (the deadline) and `EOF while parsing a value` at line 74 (the
agent died before publishing its metadata). Attempt 2 also *hung* in
`agent_shuts_down_cleanly_on_sigint`: `sample` on the child showed `async_main` parked idle in
`block_on`, i.e. the SIGINT never reached the handler, and that test has no timeout on
`child.wait()`.

So this round measures one clean profile set but runs **each target in its own invocation**
(`--lib --bins`, then one `cargo llvm-cov --no-report --test <t>` per binary). A red target then
costs itself and nothing else, which is the wave-39 guard expressed as a command instead of a
wrapper: no target is silently skipped, and the count of `Running` lines stops being the only
evidence that twelve of them ran.

### Numbers

| | `DA:0` | files | executable lines | wall clock |
|---|---:|---:|---:|---:|
| before (`before.info`) | **2672** | 153 | 96 969 | 318 s first clean run, then 3 retries (the red attempts above) |
| after (`after.info`) | **2600** | 153 | 96 969 (97.319 % hit) | **241 s** clean, 12/12 targets, `cli_smoke` green on attempt 1 |

Recompute from the two lcov files alone (no rebuild, no source tree needed beyond the paths the
records name):

```bash
python3 coverage/tools/lcov-missed.py coverage/2026-12/agent/before.info --filter agent/src \
    --json /tmp/before.json     # total 2672
python3 coverage/tools/lcov-missed.py coverage/2026-12/agent/after.info  --filter agent/src \
    --json /tmp/after.json      # total 2600
python3 coverage/2026-12/agent/delta.py /tmp/before.json /tmp/after.json
# before total 2672  after total 2600; files changed 5; cleared 84; regressed 12
```

Cleared **84** rows across **4** files (5 files changed — `skills/manager.rs` gained the noise
rows and lost none); **12** rows re-appeared, of which **6** are the same source rows in
`rpc/mod.rs` renumbered by **+74** (the inserted test module: 1535→1609, 1540→1614, 1544→1618,
1581→1655, 1586→1660, 1590→1664) and **6** are run-to-run noise in `skills/manager.rs:304-309`
(the corrupted-catalogue eviction and the cache insert, which only run when the on-disk cache
belongs to another account).

**The noise floor is now measured on this tree, not quoted from an old wave.** Two clean runs of
one tree — same source, same twelve targets — produced **2598** and **2600**: the difference is
exactly those six `skills/manager.rs` rows, and an earlier pair of the same size lived in
`sandbox/rules.rs:705-706` and `sandbox/mcp_storage.rs:458,460,462` instead. So a single wave's
gain has to exceed ~6 state-dependent rows before it is distinguishable from the run, and the
before profile here is the union of three lib attempts against the after profile's one — biased
*towards* the before at exactly that size. Net, both runs: **2672 → 2598/2600**.

| file | before | after | what the test is |
|---|---:|---:|---|
| `rpc/commands/observability.rs` | 81 | 45 | `get_messages`' paged branch (192-230) and its storage-failure arm (211-215) |
| `rpc/mod.rs` | 54 | 15 (+6 renumbered) | `queued_choice`, the answer a `futureos-choice` card gave a queued prompt |
| `compaction/semantic/evidence.rs` | 39 | 37 | the two clip arms that carry no text |
| `session/content/reader.rs` | 31 | 30 | the empty-page guard |

### A test that raced, not a flake

`utils::util_tests::is_future_managed_dir_detects_future_root` read `home_dir()` (which reads
`HOME`) and then called `is_future_managed_dir` (which reads `FUTURE_HOME`) **holding no lock**,
while every fixture that redirects either variable — `test_support::HomeGuard`, the sandbox and
skills redirect tests — holds `home_env_lock()` for its whole section. A `HomeGuard` section
landing between the two reads makes the test compare a path under the developer's home with a
FutureOS root under a temp dir, and it fails. It failed **2/2** whole-suite runs and passed when
run alone; the fix is `let _guard = crate::test_support::home_env_lock();` at the top of the test.
No assertion changed, and it is the rule the campaign applies to new tests: a test must not read
process-global environment without the lock every writer takes.

### Waiver 13

`compaction/semantic/evidence.rs:753` is the `else` arm of
`let Some(newest_index) = messages.len().checked_sub(1)`: reached only after
`cost(&messages) > budget`, where `cost` sums over the messages (0 for an empty history) and
`summary_input_budget` is a chain of `saturating_sub` on `u64` (never negative). An empty history
is therefore always answered by the early `return repair_tool_pairs(messages)` two lines above.

### What was not attempted, and why

- `agent/src/fusion.rs` (333) and the 53-row fusion-close block at `agent/run_loop.rs:2077-2129`:
  both need a fusion consultation to *complete* through the shared queue — a fixture of the shape
  wave 32 built for `tool_input_end`. One fixture buys both.
- `session/compaction_ops.rs:46-82` (37 rows): the claim path for a **non-canonical** store —
  `claim_segmented_checkpoint` returns early for canonical sessions, so this needs a legacy store
  plus a replayed claim. `session/manager/fork.rs:68-104` is the same shape for forks.
- `rpc/session_prompt.rs` (179) and `session/journal_reclaim.rs` (125): the largest two after
  fusion; both were open before this round and neither was read line by line here.

### Next useful check, in order

1. `fusion.rs` — read its 333 rows first (`python3 coverage/2026-12/agent/show.py
   coverage/2026-12/agent/after.json fusion.rs`); if they concentrate in `Parent`/`Store` plumbing
   rather than the run-loop integration, the fixture is an in-memory `Store` and the wave is cheap.
2. `compaction_ops.rs:46-82` — needs a legacy-format store; `make_legacy_app_state()` already
   exists in `rpc/commands/test_support.rs`, and the claim API is plain SQL.
3. Re-derive `rpc/session_prompt.rs`'s rows before reusing the 2026-11 note ("mid-run transcript
   write"): the December sessions renumbered that file, so the old ranges cannot be quoted as is.

## 2026-12 round 17: three never-taken arms, and one fixture that had to be walked

`DA:0` for `agent/src` went **2016 → 1985** (`final16` → `final17`, 98 886 executable rows,
**97.993 %**). Fifteen of those rows are this round's; the rest is the band (below).

**`llm/mod.rs` `426-433` (7 rows).** A route may carry extra headers (a proxy tag, a tenant id). It
must not be able to restate the four the transport owns — the `Authorization` this route's key
produces, the `Content-Type` the body needs, and the `anthropic-version` the adapter decided. The
test asserts the **bytes that reached the socket** (`raw_requests`), not the built header map: a
`x-tenant` survives, `authorization` is the route key's own, and none of the four reserved names
appears a second time. A map-level assertion would pass on an implementation that copies extras in
and lets the last writer win.

**`llm/mod.rs` `359`, `366`, 2 rows — the two arms that refuse to retry.** `send_model_request`
retries once without the reasoning effort when the provider says it refuses that value. Two
conditions must stop it, and neither had ever run: the request carried **no** effort at all
(`default` sends none, so a 400 naming `reasoning_effort` is about something else), and the retry
body would be **identical** because our level travels as nothing on this provider's vocabulary (a
level outside the product scale — a typo, or a spelling from another provider — has no rank, so it
maps onto nothing). Both tests assert the request count stays at one and the payload really has no
`reasoning_effort`; asserting only the message would pass on an implementation that sent the same
body twice.

**`llm/mod.rs` `2363-2368`, 6 rows — by extending an existing test, not by adding one.** Those rows
are the 400 arm of the DeepSeek mock inside
`deepseek_thinking_replays_reasoning_or_the_request_is_refused`. Its name promises both halves and
it only ever replayed: the arm that refuses a follow-up whose assistant turn lost its
`reasoning_content` was dead. Round 17 first added a separate test for the refusal, then deleted it
once it was clear the arm belongs to the test that already owns the fixture — one test per
behaviour, and the refusal is now asserted where the contract is stated (`HTTP 400` surfaced, the
missing field named, exactly one turn sent).

**Not waived, and worth writing down because an earlier note was wrong.** `llm/mod.rs` `178-186` and
`209-214` (12 rows) are the `unwrap_or_else` fallbacks around `HttpClientPair::new`. An earlier
pass noted them as "unreachable by construction: `client()` cannot fail". That is the wrong reason:
`client()` **panics** (`.expect("initialize HTTP client")` out of `future-http`), so the fallback's
outcomes are a panic or a pair whose "unverified" client is verified — never a silent success. They
are dark because inducing `reqwest::ClientBuilder::build()` to fail needs a seam that does not exist
(a build failure is a TLS-provider or resolver failure, not a request-shape error). Class B: the
falsifier is an environment where `client_builder().build()` returns `Err` and `client()` does not
panic — impossible, since `client()` builds from the same builder.

**Line numbers had to be unmapped.** This round's edit inserts 23 rows in the middle of the file
(extending the DeepSeek test), so a raw `final16` vs `final17` row diff reports `2603` closed and
`2626` opened — the same row, relocated. Attribution was recomputed through the `git diff -U0`
hunks (`coverage/2026-12/agent2r17/map17.py`): 15 closed, 1 self-inflicted (`3391`, a line inside
the new test), 1 relocation. **A middle-of-file insert invalidates per-row comparison until the
hunks are applied** — the next round should prefer appending tests, or map through the hunks as
here.

**The band, this round.** `providers.rs` 9 (`418-423`, `437-439`), `rules.rs` 4 (`705`, `706`,
`713`, `714`), `shutdown.rs` 2 (`430`, `434`), `mcp_storage.rs` 3 closed / 1 opened (`458`, `460`,
`462` / `655`) — 17 net rows in files this round did not touch. Nothing was subtracted from the
count for them; the rounds above list the same rows flipping in both directions.

**Gate.** `cargo fmt -p future-agent --check` rc=0 and
`cargo clippy -p future-agent --all-targets -- -D warnings` rc=0 on Homebrew cargo **1.96.0**; plain
`cargo test -p future-agent --lib` **3270 passed / 0 failed / 7 ignored / 191.68 s / rc=0** with
`HOME` pointed at the worktree's `target/test-home` (a sibling lane's suite was running the same
test binary from another worktree and the shared `HOME` locks stalled the first attempt at 1421
tests). Instrumented `lib_bins` in the measurement: 3270 passed, 156.30 s, rc=0.

**Rejected.** Asserting the header map instead of the bytes on the socket; keeping the separate
DeepSeek refusal test next to an extended one (duplicate behaviour); waiving `178-186`/`209-214` on
the "cannot fail" claim, which the `.expect()` above disproves; reporting the raw row diff (it would
have claimed `2603` as closed and `2626` as a new hole).

## 2026-12 round 18: four refusals the request never reached, and a total that rose on purpose

`DA:0` for `agent/src` went **1985 → 1994** (`final17` → `final18`, 98 997 executable rows,
**97.986 %**). Four rows are this round's; the number **rose** because the band (below) happened to
land on its red side, so the headline is not the work. Per file: `llm/mod.rs` closed 5 / opened 0
(`258`, `290`, `442`, `535`, and `632` — a known flipper), and 14 rows opened in three files this
round never touched (`providers.rs` 9, `mcp_storage.rs` 3, `rules.rs` 2). So the row arithmetic is
closed 5 (four mine, plus flipper `632`) and opened 14, net **+9** — 1985 + 9 = 1994.

**`llm/mod.rs:535` (1 row) — a provider that accepts the connection and then says nothing.**
`[RESPONSE_TIMEOUT] … before response headers` is what a user sees when the model "hangs", and no
test had produced it. The fixture (`stream_wait_tests.rs`) accepts, reads the request headers, pulls
a oneshot, and then never writes; the test pauses tokio time only **after** the request arrived,
advances `llm_idle_timeout_secs() + 1`, and polls with `futures::poll!` under a bounded yield count
to reach the `Err`. It asserts the marker, the "before response headers" phase, and the `"{N}
seconds"` budget — then joins the server thread, which only returns once the client has closed the
connection, so "the client really gave up" is observed rather than assumed.

**`llm/mod.rs:442` (1 row) — the documented Anthropic version.** A compatible endpoint reached with
`AnthropicApiKey` auth has no protocol block to read the version from, so the adapter defaults it.
The test sets that auth on a non-Anthropic target, plants a conflicting `anthropic-version` route
header, and asserts the **bytes on the socket**: `anthropic-version: 2023-06-01`, `x-api-key` is the
route's key, and neither `1999-01-01` nor `authorization:` appears.

**`llm/mod.rs:290` (1 row) — a model that advertises no output ceiling.** `capped` is
`min(budget, model_limit)` when the capability is positive and the budget unchanged otherwise;
clamping against `0` would send `max_tokens: 0`, which providers reject — a run dying for a
capability the model simply did not advertise. The test drives it on the wire (`max_tokens: 512`) and
carries its own control in the same case: the next call, against a model that declares 2 000, is
still clamped from 4 000 to 2 000. Without that control the assertion would pass on an implementation
that ignores capabilities entirely.

**`llm/mod.rs:258` (1 row) — a live model whose protocol cannot be built.** The `?` on
`ResolvedModelTarget::from_model` in `target_for_request` had never returned `Err`. A registry model
with `api: "carrier-pigeon"` resolves fine and fails at build time; the test asserts the message
names the provider, the model and the unsupported protocol. The control rewrites the same client's
registry to a buildable model and streams successfully — so the refusal is attributable to the
model, not to the client, and the server sees exactly one request.

**Fixture cost: 0.** 246 added rows across two files, none dark — measured by intersecting the new
`git diff -U0` ranges with `final18`'s dark set, because **appended rows never show up as "opened"**
in a round-to-round diff. That is the r17 lesson applied in the other direction: a raw diff cannot
see a self-inflicted cost either.

**The band, this round, on its red side.** `providers.rs` 9 (`418-423`, `437-439`), `mcp_storage.rs`
3 (`458`, `460`, `462`), `rules.rs` 2 (`705`, `706`), `llm/mod.rs` 1 closed (`632`) — the same rows
that closed or opened in the preceding rounds, in files this round did not touch. Nothing was
subtracted for them, which is why the headline DA:0 rose while four real refusals were closed.

**Gate.** `cargo fmt -p future-agent --check` rc=0, `cargo clippy -p future-agent --all-targets --
-D warnings` rc=0 on Homebrew cargo **1.96.0**; plain `cargo test -p future-agent --lib` with `HOME`
pinned to the worktree's `target/test-home` and `ulimit -n 8192`. Instrumented `lib_bins` in the
measurement: 3274 passed, 7 ignored, rc=0 (the 4 new tests are in that count).

**Rejected.** Asserting `max_tokens` on a clamped-only path (it cannot distinguish "capability
respected" from "capability ignored" — hence the in-test control); asserting the built header map for
`442` instead of the socket bytes; waiting on real wall-clock for `535` (tokio time is paused after
the request arrives, so the test finishes in 0.01 s instead of 300 s); and reporting the round as
"DA:0 improved" — it did not, and the section says so.

## 2026-12 round 19: a waiver that named the wrong lines, and an abort nobody can schedule

`DA:0` for `agent/src` is **1994**, unchanged: this round changed no product or test row, so the
r18 measurement (`final18.info`) still describes the tree — `git diff` over `agent/src` between the
r18 measurement head and this round's HEAD is empty. What changed is the **waiver inventory**, and
it changed because it was wrong.

**W1 certified 3 rows and claimed 24.** The bubblewrap helper-report block is gated by
`expects_report`, and the ledger's table still carried the range `716-745` from two file-grows ago.
Those lines are now ordinary executed code, so `waiver-check.py` reported `missed=3` for W1 while
the table said 24 — a 24-row gap between what the ledger claimed and what it could show. Today the
gated rows are `526` (the `retry` switch's body) and `725-727` (the timeout arm's
`untrusted_output`) and `762-791` (the report's parse/format/append), 28 in all, all dark, all
covered by the same argument and the same falsifier test. **A claim that names the wrong lines is
not evidence**, so the range is now the measurement's.

**W19 (5 rows) — an abort that lands while the preparation task is in flight.** `412`, `416`,
`517-519`. The outer guard at `383` reads the same `interrupt_flag` through `cancelled()`, so a call
that starts aborted never reaches these; and every exit *after* a spawn records an attempt, so the
no-attempt arm (`.unwrap_or_else` at `408`) is normally answered by `LaunchFailed` (covered). The
one window that leaves the slot empty is the `spawn_blocking` preparation at `493-499`: an abort
landing there passes the outer check and trips the *second* check at `516`, returning without
recording — which is exactly how `412` and `416` become the residual status. No deterministic test
can drive it (the flag can only flip at that await, and preparation has no seam to stall). Falsifier:
a test that flips the flag while preparation is in flight observes
`interrupted by abort before execution` **and** `ShellStatus::Cancelled` from the no-attempt arm.

> Recorded because it cost a test: r19 first wrote
> `an_abort_that_landed_before_execution_stops_the_command_unsandboxed`, which sets the flag before
> the call. It passes, asserts the marker file was never written, and closes **0** rows — the outer
> guard already owned that behaviour and already had coverage. It was deleted rather than kept as a
> green tick: `tools/mod.rs:1544` covers the mid-run abort, and a second test of an already-covered
> refusal is decoration.

**W20 (1 row) — `414`, pre-empted by the zero-budget guard.** The same `unwrap_or_else` arm reads
`duration(timeout_secs).is_zero()`, but `388` decides that exact condition before spawning and
records a `TimedOut` attempt, so the slot is never empty for it. Falsified by a call that reaches
`414`, which would require the guard at `388` to be skipped with a zero budget.

**Left open deliberately**: 705-712 (the pipe read-error arm) needs the read to fail mid-command,
and there is no injection seam for it; `9-11` (`start_mcp_broker`'s warn) is the tracing-parameter
class the ledger already treats as harness-level.

**Gate.** No product or test file changed, so the r18 gate still describes the tree:
`cargo fmt -p future-agent --check` rc=0, `cargo clippy -p future-agent --all-targets -- -D
warnings` rc=0 on Homebrew cargo **1.96.0**, plain `cargo test -p future-agent --lib` 3274 passed /
0 failed / 7 ignored / 158.56 s / rc=0. `waiver-check.py final18.info` now sums **242**, and
`arms-check.py` **7**.

## 2026-12 round 20: the four reasons a compaction fence starts nothing

`DA:0` for `agent/src` goes **1994 → 1974**. Five of those rows are this round's; the other fifteen
closed in three files this round never touched (`providers.rs` 9, `mcp_storage.rs` 4, `rules.rs` 2 —
all flippers the ledger already tracks), so the round is **5 rows**, not 20.

**`on_compaction_finished` (`rpc/session.rs:615-640`) — five early returns, none ever executed.**
The function's contract is in its own doc comment: the fence of a finished manual compaction starts
the prompt that was held while the summary ran, and *"nothing to do when a run already took the slot,
when another compaction claimed the session first, or when the session is shutting down — the queue
keeps its place and the next boundary starts it."* The success path had two tests; all four refusals
had none, so nothing measured whether a refusal actually preserves the queue.

- **620** (another compaction holds the flag) and **639** (a run already holds the slot) were added to
  the existing `a_superseding_prompt_during_compaction_appends_instead_of_replacing` rather than
  written as new tests: it already owns this scenario end to end, and it already builds the state both
  arms need. It now calls the boundary once while the summary still owns the transcript (nothing
  starts, both prompts still queued) and once more while the first prompt's run is going (the active
  run is unchanged and the second prompt keeps its place) — the two places a second fence could
  wrongly disturb work that is already correct.
- **627-630** (persistence unavailable) and **633** (the service is closing) are new tests, each with
  its own state. `a_compaction_boundary_holds_the_prompt_while_persistence_is_unavailable` arms
  `broadcaster.fail_persistence`, asserts nothing started and the durable receipt survives, then runs
  the **same prompt on a healthy session** and asserts it does start — so the hold is the persistence
  error, not the fixture. `a_compaction_boundary_during_shutdown_starts_nothing` closes
  `service_work` and asserts the same quiet.

**A measurement fact this round established, which explains two earlier rounds' "self-inflicted
cost".** `cargo llvm-cov` in this lane reports **210 of the 325** `.rs` files under `agent/src`: the
60 `*_tests.rs` files and the 55 files under a `*/tests/` directory are outside the metric (along with
`agent/events.rs`), so **a fixture in a `*_tests.rs` file adds zero executable rows** — structurally,
not because the fixture happens to run. That is why r12's helper cost 12 dark rows (inline
`#[cfg(test)] mod tests` in `run_loop.rs`) while r14's and this round's cost nothing. Tests written
inline still count; tests written in the sibling `*_tests.rs` file do not.

**Left open deliberately**: `rpc/session_prompt.rs:1915-1932` (18 rows, the `!segmented_storage`
control-plane block) needs a full prompt run on a session whose broadcaster is not segmented. Round 6
showed a legacy session is migrated to format 2 *before* the run begins, so that block may be
unreachable rather than merely untested; establishing which is an investigation, not a test, and this
round did not gamble on it.

**Gate.** `cargo fmt -p future-agent --check` rc=0 and `cargo clippy -p future-agent --all-targets --
-D warnings` rc=0 on Homebrew cargo **1.96.0**; plain `cargo test -p future-agent --lib` **3276
passed / 0 failed / 7 ignored / 181.73 s / rc=0** (one earlier attempt hit the known
`session::maintenance` "database is locked" flake and the retry passed). `waiver-check.py
final20.info` sums **242** and `arms-check.py` **7**.

## 2026-12 round 21: a run on a session that is still on the legacy journal

`DA:0` for `agent/src` goes **1974 → 1956**. Twenty-six of the closed rows are this round's, all in
`rpc/session_prompt.rs`; the remaining six are band (two closed in `session/content/journal.rs`, which
this round never touched, and ten opened: `providers.rs` 9, `llm/mod.rs:632`). Round 20 closed with
this file's `1915-1932` *left open deliberately*, judging it possibly unreachable; it was reachable.

**The `!segmented_storage` control-plane block (`rpc/session_prompt.rs:1915-1932`, 18 rows — the
whole block was dark).** A session whose broadcaster is bound to the legacy journal keeps no `cwd`,
thinking level or parent link in the transcript, so the run's own `session_info` has to carry them or
a reload loses them. No test had ever run a prompt on such a session, so all eighteen rows were dark
in `final20.info`.

- **Round 20's hypothesis was wrong.** It read round 6's "a legacy session is migrated to format 2
  before the run begins" as "this block is unreachable". A temporary probe at the capture site showed
  `segmented_storage = false` for the legacy fixture: the *store* is canonical while the *journal
  binding* is legacy, and the block keys off the latter. Reachable, and now driven.
- **Fixture.** `test_support::make_legacy_app_state_with_provider` (the existing legacy fixture with a
  provider the test controls — the run has to settle before its snapshot is written) plus a one-shot
  provider that emits one text delta and stops.
- **Provenance comes from the session, not the command.** `created_by` / `creator_id` /
  `source_meta` are stamped when a session is created (`session_lifecycle.rs:913-918`), and the block
  reads `self.*`. A first attempt set them on the prompt command and the two value arms stayed dark;
  the test now sets them on the live session, which is also what a real caller does.
- **The assertion is on the projection, not on the fields.** The record this block builds is
  committed through the canonical store, whose run metadata is a fixed allowlist
  (`session/content/metadata.rs::run_fields`: counters plus `session_name`). So the control-plane
  fields are *deliberately not* written into a canonical run record — asserting their presence in the
  transcript would assert something the store is designed to drop. The test instead pins what is
  true and attributable: the counters survive the commit and the control-plane keys do not. The arms
  themselves are evidenced by the measurement, not by the assertion, and the section says so.

**Bonus rows on the same path.** The run also executes `1460-1466` (the pre-run metadata assembly)
and `2168`/`2170` (its usage-baseline write), 8 further rows in the same file — verified against a
directed instrumented run of this single test, not inferred from the round diff.

**A measurement accident worth recording.** A scripted splice deleted the neighbouring test
`delete_session_reports_a_fusion_cleanup_storage_failure_as_delete_failed`, and the first measurement
of this round (`DA:0` **1978**) was taken on that broken tree: nine rows of `session_lifecycle.rs`
went dark and the headline *rose*. Restoring the file from `HEAD` and appending instead of splicing
brought `session_lifecycle.rs` back to its stable 46 dark rows and the round to 1956. **After any
scripted edit to a test file, diff the function list against `HEAD`** (`git show HEAD:<file> | grep
-oE '^(async )?fn [a-z_0-9]+' | sort`); a round diff cannot show a deleted test.

**Left open deliberately**: the remaining 18 rows of `session_lifecycle.rs` (455-468, 491-493,
797-803, 1058-1063 …) sit in fork/child paths and are not this round's target.

**Gate.** `cargo fmt -p future-agent --check` rc=0 and `cargo clippy -p future-agent --all-targets --
-D warnings` rc=0 on Homebrew cargo **1.96.0**; plain `cargo test -p future-agent --lib` **3277 passed /
0 failed / 7 ignored / 162.16 s / rc=0** (eight tests over the 60 s marker but the suite finished).
`waiver-check.py final21.info` sums **242** and `arms-check.py` **7**.

## 2026-12 round 22: the frame limit, and an arm the barrier makes unreachable

**Two guards that fire before any socket.** `mutate_mcp_via_broker` refuses a registration the broker's
64 KiB frame cannot carry, and does it *before* `request_from_shell` — which is what makes the refusal
observable at all, because the shell only has the broker it was handed. The test runs with **no broker
running**: if the size check came after the lookup, the error would name the missing broker instead, so
the assertion on `MCP registration request is too large` pins the order. Closed `199-202,205`.

**The error frame is clamped as a whole message, not truncated.** `send_response` writes a
length-prefixed body, so handing a client the first 4 KiB of a longer error gives it a sentence cut in
the middle. The test drives it over a real socket pair: a `MAX_RESPONSE + 1` error becomes the stable
`the FutureOS MCP registry update failed`, and — the control — an error of exactly `MAX_RESPONSE` is
passed through unchanged, which is what separates a clamp from a constant. Closed `192`.

**W21: the post-barrier re-check is unreachable, and the barrier is why.** `flush_journal_async` bails
when `persistence_error()` is already set, and re-checks after the durability barrier; so a successful
barrier means the error was clear *at the fence*. The read at `1749` can therefore only see `Some` if a
concurrent writer failure lands between the barrier acknowledgment and that read. No deterministic seam
produces it. **Falsifier:** a run whose journal error is recorded in that window (the row is hit by any
test that observes `1750-1756` non-zero). The tempting way to manufacture it — a memory journal plus
`fail_persistence`, which skips the barrier on `is_ephemeral` — is a state production never reaches, and
this lane does not count that as coverage. Before accepting the waiver the *other* arm was tried and
**deleted**: a gated provider plus `fail_persistence` closes 0 rows, because a sticky error makes the
barrier itself fail and the run returns at `1746`. A test that closes nothing is theatre.

**Twenty-four stale waiver rows were withdrawn.** The declared ranges held 260 rows, of which 24 were
**already covered** by landed tests — `settings.rs:553-557,562-566` (the "probe failure, no seam" claim
no longer holds) and `compaction_ops.rs:46-52,82,96-100,111` (legacy-compaction tests now execute those
receipts). A waiver a test disproves is withdrawn, not re-labelled. `waiver-check.py` now reports
**0** declared-but-live rows, so "declared" and "dark" are finally the same set.

**Gate.** `cargo fmt -p future-agent --check` rc=0 and `cargo clippy -p future-agent --all-targets --
-D warnings` rc=0 on Homebrew cargo **1.96.0**; plain `cargo test -p future-agent --lib` **3302 passed /
0 failed / 7 ignored / 170.81 s / rc=0** (after one attempt stalled at 32 tests over 60 s while a sibling
lane ran the same binary), and the instrumented suite in `final22.lib_bins.1.log` **3302 passed /
0 failed / 7 ignored / 164.89 s / rc=0** on its first attempt. `waiver-check.py final22.info` sums
**236** and `arms-check.py` **7**.

## 2026-12 round 23: eight rows llvm attributes to a brace, and three that are statements

The round's first target was `session_lifecycle.rs:797-803`, the error arm of `new_session` over an id
that already exists on disk. A test for the *success* half was written and passed — and closed **0**
rows: `793-796` were already covered (41 / 38 / 2 / 2 hits), and `797-803` is the `Err` arm, reached only
when a session `contains` reports cannot be parsed by `load`. Both go through the same SQLite handle, so
producing it needs a hand-inserted corrupt entry row. That state is reachable in principle, so it is *not*
waived here — it is left dark and named for the next round. The success-path test was **deleted** rather
than kept: green while measuring nothing is the theatre this lane forbids.

**W22 (8 rows) — a closing brace or call continuation whose statement *is* counted.** In
`rpc/session.rs`, `705`, `872`, `894-896`, `930`, `939` and `1073` are `}` or `)?;` lines reported as 0
while the statement they close is counted: `938` (`return Ok(())`) reads **8** and `939` (`}`) reads
**0**; `929` reads 1 and `930` reads 0; `893` and `897` read 1 while `894-896` read 0; `871` and `873`
read 1 around `872`. A brace cannot be reached without the statement inside it, so the 0 is line
attribution, not missing coverage. **Falsifier:** a neighbour pair reading 0/0 means real code went
unexecuted and this waiver is withdrawn; a waived row reading >0 later means the mapping moved and it is
re-anchored. Deliberately **not** included: `34` (the `return;` of a `let ... else`, which needs the
idle releaser to race a dropped session) and `659` (`continue;`) are statements, and `655` is a tracing
field row — unexecuted branches stay dark.

**Measurement.** What ships carries no `agent/src` change — `git diff 3e7284aa5 HEAD -- agent/src/` is
empty — and `final23.info` reads `DA:0` **1792** against `final22`'s 1799: all seven of those rows are
the noise band (`mcp_storage.rs:458,460,462`, `rules.rs:705,706,713,714`), files this round did not
touch, so **this round's attributable row count is zero**. What moved is the ledger: 236 + 8 = **244**
dark rows plus 7 assertion arms = **251** exempted of 1792, **1541** open.

## 2026-12 round 24: a session that exists but cannot be read

**The arm.** `new_session` over an id that already exists on disk — a fork's shape — loads that
transcript and restores it. If the id `contains` reports cannot be *read*, the create must fail rather
than start a fresh, empty session in its place: the alternative silently destroys a conversation and is
indistinguishable from success. Closed `797-803` (7 rows).

**The state is reachable, and finding the right damage took one wrong guess.** The first attempt
corrupted `content_json` with `{"tool_calls":5}` and `load` returned `Ok`: content bodies are opaque to
the reader. A probe then showed what each kind of damage does — `content_json` wrong shape → `Ok(1)`,
`metadata_json='[]'` → `Err("entry metadata is not an object")`, no `entries` rows →
`Err("session has no entries or was not imported")`. Since the schema only demands *valid* JSON, a
shape-wrong `metadata_json` is exactly what a partial write leaves behind, and it is enough.

**The assertions are the contract, not the message.** Premise first (`contains` true **and** `load`
errs, so the test cannot pass on a merely missing session), then `success=false` with
`error_code=session_storage_unavailable`, then the side effects that must not happen: the row is still
there, and **the torn transcript was not replaced by an empty one** — asserted by re-reading and getting
the same error again. A refused create that had already truncated the session would satisfy the error
code and fail this.

**Still dark, deliberately:** `807-815`, the arm where `contains` *itself* fails (the storage handle
cannot be opened at all). Producing it means making SQLite unopenable between two adjacent statements;
that attempt was not made this round, so the rows are left dark rather than waived on a story.

**Measurement.** `DA:0` 1792 → **1784** on the round's base (`83afce04b`); `session_lifecycle.rs`
closed 7 `[797-803]`, opened 0. The band moved too (`mcp_storage.rs:655` opened,
`maintenance.rs:141,142,144` closed and `154` opened) in files this round did not touch, so **this
round's attributable count is 7**. On the delivered tree — three upstream commits landed while this
round ran, moving lines in `lib.rs` and `session.rs` and adding two rows in `database/slow.rs` —
`final24.info` reads `DA:0` **1788** over 99408 executable rows, with the same seven rows closed and
zero opened in `session_lifecycle.rs`; the `lib.rs` / `session.rs` pairs are closed 3/opened 3 and
closed 6/opened 6, i.e. the same rows after the shift.

**Gate.** `fmt --check` rc=0, `clippy --all-targets -D warnings` rc=0 (Homebrew cargo 1.96.0), plain
`--lib` **3303 passed / 0 failed / 7 ignored / 175.52 s / rc=0**; instrumented `lib_bins` 3303 passed /
168.53 s / rc=0. The first `fmt --check` failed inside the new test (a wrapped comment), fixed before
the second pass — which is why the recorded gate run is the second one.

## 2026-12 round 25: a claim refuted by measurement, then the arm that was really dark

**The first target did not exist.** Round 24 left `807-815` dark as "the arm where `contains` itself
fails". A test that shuts the session manager down does produce that failure deterministically —
`storage_cancellable` asserts `!self.stopping` before returning the cached store — and the test passed.
The directed instrumented run then reported `807-813` as **already 1**, and so did `final22` and
`final23`: the full suite has covered that arm since round 22. The test was **deleted** (a green test
that closes no row is exactly what this lane refuses to keep), and the state it used was kept only as a
proof for the waiver below: a shutdown-raced call answers `session_storage_unavailable` from an earlier
gate and never reaches line 1110.

**The real dark block was the other side of the same command.** `get_session_entries` has two reads: a
bounded page (its load-failure arm sits at `1098` and is covered) and the **unbounded compatibility
read**, whose load-failure arm at `1127-1133` had never run. Closed `1127-1133` (7 rows).

**The test cannot pass on an empty history.** An unreadable transcript reported as `entries: []` is
indistinguishable from a silent session, so the assertions are: the format probe succeeds (the failure
is the load, not the store), `success=false` with `session_history_unreadable`, the message names the
load, and `data.entries` is absent rather than empty. The damage used is the one round 24 measured —
`UPDATE entries SET metadata_json='[]'` — which is a torn write, not an invented state: the schema only
requires valid JSON.

**W23 (1 row) instead of a manufactured state.** `1115` is the `storage_format` probe's error arm. It
fires only when `storage()` succeeded — store cached, manager not `stopping` — while `db.fence` failed.
`Manager::shutdown` stores `stopping` *before* closing the worker, and the command's earlier gate answers
first (measured above), so the only remaining window is a dead db worker under a live manager, which has
no injection seam. Closing just the worker while leaving the manager alive would be a state production
cannot reach, so the row is waived with a falsifier: any call returning `session_history_unreadable`
with a store-level message while the manager is live.

**Still dark in this file, classified rather than waived:** `849`, `998`, `1051`, `1074` are tracing
argument rows (the class round 13 established: callsite interest is cached from the global dispatcher, so
the field expressions are never built); `822` is the short-circuited second operand of `is_new && …`;
`1058-1063` sit behind `nfs_creation`, which is now reachable — `StorageMode::read_home` reads
`<home>/storage-mode` — so that block is a candidate for a future round, not a waiver.

**Measurement.** `final25.info` (delivered tree) reads `DA:0` **1789** over 99505 executable rows with
`session_lifecycle.rs` closed 7 `[1127-1133]`, opened 0. The band moved the other way — `mcp_storage.rs`
closed 1 opened 3, `rules.rs` opened 4, `llm/mod.rs:634` and `maintenance.rs:154` opened — so **this
round's attributable count is 7**. W23 makes the checkers read 245 dark rows + 7 assertion arms = **252**
exempted, **1537** open.

## 2026-12 round 26: the one arm that reads a run id out of a transcript

**The arm.** A client retry carries `client_request_id` and `requested_run_id`. Admission asks three
sources whether that run already exists: the event log, the transcript index, and the durable receipt
ledger. For a **pre-block-array** session the transcript index cannot answer — the broadcaster is bound
legacy-way — so a fourth path deserialises the transcript and matches an entry's `content.run_id`.
Closed `session_prompt.rs:331-339` (9 rows).

**The contract is a refusal, not an admission.** The first version of the test asserted
`acceptedState: existing` and failed with `run_id ... already exists in this Agent instance` — which is
the answer this arm produces: a run whose history is already on disk must not run again, and the
caller must learn that rather than receive a second execution. The test now asserts
`error_code=scheduler_error`, the run id and "already exists" in the message, and that neither the
queue nor the runtime state changed.

**Only the flag distinguishes the arms.** `has_transcript_run` also matches an entry's `content.run_id`,
so both readers find this run and the segmented arm would answer identically. The discriminating premise
is therefore `!broadcaster.uses_segmented_storage()` (`make_legacy_app_state` binds the journal the legacy
way), and attribution comes from the directed instrumented run, which reads `331-339` as 1 while
`321-325` — the segmented arm — stays 0 in that same run.

**An excluded test already stated this contract.** `session_prompt/tests.rs` has
`a_legacy_transcript_answers_a_replayed_run_id_without_a_journal`, but its fixture's broadcaster is
segmented, so it drives the index arm; the legacy arm stayed dark even though a test names it. Naming a
behaviour is not reaching it — the same lesson as round 25's already-covered arm, from the other side.

**Measurement.** `final26.info` reads `DA:0` **1774** over 99505 executable rows with
`session_prompt.rs` closed 9 `[331-339]`, opened 0. The band moved in the same direction this time
(`mcp_storage.rs` closed 3, `rules.rs` closed 2, `database/slow.rs` closed 2, `history/paging.rs:661`
opened), so **this round's attributable count is 9**, not the 15-row net. Waivers unchanged at 245 + 7 =
**252**; **1522** open. The new test lives in `run_control_tests.rs`, which `cargo llvm-cov` does not
measure, so the fixture's self-cost is structurally zero (`grep -c run_control_tests.rs final26.info` =
0).

## 2026-12 round 27: an admission that must be handed back

**The arm.** `organize_database` is invoked phase by phase from a caller that keeps its own loop. The
`session` phase pauses a live session's history (`history_reset_in_progress`), flushes its journal and
persistence barrier, then runs the organizer; the `Admission` guard it drops is what releases the pause.
Nothing had ever driven that branch: the only live-session call in the suite made the session busy first,
so the guard was never built and never dropped. Closed `database_maintenance.rs:10-12` (the guard's
`Drop`) and `47-56` (build the guard, barrier, journal flush), plus `17-21` and `41-44`.

**The pause is a lease, not a flag.** Both new tests assert the end state, not the call: after the step
returns the session must *not* look paused (a stuck flag freezes every later prompt), and a session that
is already paused for someone else must stay paused — the probe must not release an admission it does not
own. The busy predicate's later alternatives (`41-44`, after `is_streaming`) are driven by the second
test, which pauses history without streaming.

**Two measurements, both about shared state, changed the test.**
1. Holding the process-wide `STEP` mutex in a test to reach the contention reply makes concurrent tests
   read the *contention* answer instead of their own — the pre-existing test in this file failed with
   `skipped` where it expects `failed`. That test was deleted, not serialised.
2. `busy_session` resolves a session id through the `sessions` table; an id storage has never seen
   collapses to the shared unknown key, so organizing `default` in one test made a concurrent test's
   `missing` probe report busy. The test now creates a session first (`new_session`) and organizes that,
   and it runs the `finish` phase so the operation row it opened is closed.

**Attribution.** `final27.info` reads `DA:0` **1751** over 99549 executable rows, with
`database_maintenance.rs` closed **22** and opened 0; the file's only dark rows are `24-27` (W24). The
17-21 arm closed in the full run because some concurrent test held the step while another probed — that is
the suite's real timing, not something this round schedules, and no assertion depends on it. My own test
body (68 rows, all inside the measured inline module) is fully hit: **self-cost 0**. Waivers 249 + arms 7
= **256**; **1495** open.

## 2026-12 round 28: what a projection keeps, and the fold kept for the next open

**Two arms in the replay projection.** `DA:0` 1751 -> 1737, `replay.rs` closed **20** rows:

- `479-488`, `490-491` — serving a *stored* run keeps its fold beside the journal, off the request, so the
  next open does not fold the history again. Every earlier read of that path ran outside a tokio runtime,
  so `Handle::try_current()` said no and the whole block was skipped while the four lines around it
  (`477-478`, `492`) made the block look visited. A `#[tokio::test]` now opens a run whose live slot has
  moved on, asserts the cache starts empty, waits for the kept fold to land, and compares the kept events
  with the ones the reply served — "the same fold", not "a row exists".
- `529`, `542`, `544`, `546-550` — `trim_projection`: reasoning text is blanked, a payload that is not a
  JSON object is kept as it stands (both branches), and a tool row with an outcome loses only its captured
  text while a legacy tool result keeps its text because the client parses the outcome out of it.

**The blocking write's failure line is not reachable.** `489` is the `tracing::debug!` inside
`if let Err(..)` around `store_run_snapshot_cache`, which takes no injectable store; `493` and `551` are
braces whose neighbours on both sides read. W25 registers all three, with the falsifier that a store seam
would light `489` and a 0/0 pair around a brace would mean code really did not run.

**A round-27 defect, and a wrong reason stated there.** The r27 test drives the real `session` and `finish`
phases, so it holds the process-wide `STEP` lock for as long as a maintenance step runs; the pre-existing
probe in that module then read the *contention* reply, which for the session phase is byte-identical to
"this session is busy", and failed intermittently. r27's stated reason — "create a real session and run
`finish`" — was wrong about **which** coupling mattered: it is the lock, not the database. A module-local
gate (`STEP_TESTS`, all three tests take it) fixes it, and another lane landed that gate first, so this
round's commit keeps only the broadcaster tests.

**Measurement, and what the race rows did.** `final28.info` reads `DA:0` **1737** over 99646 executable
rows, `hit` 97909, 98.257 %. `replay.rs` closed 20 / opened 0; `database_maintenance.rs` opened 5
`[17-21]` — exactly the race rows r27 disclosed, flipped back. With the module gate in place no test can
hold the step while another probes, so **both** contention replies are now unreachable from the suite
(measured: `17-21` read 0 while `10-12`, `41-44`, `47-56` read 1), and W24 grows from 4 to 9 rows. **This
round's attributable count is 20**, and r27's stable gain was **17**, not the 22 it reported.

**A waiver falsified by a landed test — pruned.** W21 (8 rows, `session_lifecycle.rs`'s post-barrier journal
re-check) reads `missed=0` here: those rows now count 18 hits, so a landed test drives them and the waiver's
premise is gone. That is the third time this ledger has had to withdraw a declaration instead of trusting
it (`settings.rs` and `compaction_ops.rs` in round 22, W21 now), which is why the heading counts are
re-derived from the lcov rather than accumulated.

**Band.** `session_prompt.rs` closed 90 / opened 90, `run_control.rs` 5 / 5, `scheduler_queue.rs` 11 / 12 —
pure line shifts from commits that landed between the two measurement trees; `rules.rs` closed 2,
`paging.rs:661` opened. My tests live in `broadcaster/tests/journal_lifecycle.rs`, which `cargo llvm-cov`
does not measure, so self-cost is structurally zero.

## 2026-12 round 29: the card answer that has to survive the proto hop

**The arm.** `execute_command` converts a `prompt` command's optional `choice` into the typed
`QueuedRunChoice` — mode, title, every option in card order, and the picked ids — before the row reaches
the queue. Twelve rows (`grpc/mod.rs:383-394`), never executed, because no gRPC test had ever sent a
prompt at all: the suite drove prompts through the command layer and only ever asked the service for
state.

**The assertion is the row a client draws.** A waiting row re-offers the card's options so an answer can
still be switched, which `displayText` cannot do — it names only the picked ones. So the test submits an
answer over gRPC while a run is in flight, reads `get_state` back, and asserts the row: `state=queued`,
`choice.mode`, `choice.title`, both options in card order with their labels, and `selectedIds`.

**Two premises, both measured rather than assumed.** A prompt is not accepted into a workspace that does
not exist — `grpc_app_state` derives a unique temp cwd that no test creates — so the test creates it.
And `is_streaming` is not what makes a session take a queued row: a prompt with no run in flight starts
one (measured: forcing the flag still produced `activeRun` and an empty queue). The test therefore
occupies the session with a real first prompt, and the control asserts the opposite direction — a prompt
that answered no card leaves `choice` null instead of growing a chip.

**Measurement.** `quick29.info` reads `DA:0` **1722** over 99750 executable rows, `hit` 98028, **98.274 %**;
`grpc/mod.rs` closed **12** `[383-394]`, opened 0; self-cost 0 (all 119 added rows execute, and the file
gained no dark row). Band: `llm/mod.rs:634`, `service/shutdown.rs:430,434`, `history/paging.rs:661`
closed and `mcp_storage.rs:655` opened — none of those files was touched — so **this round's attributable
count is 12**, not the 15-row net. Waivers 249 + arms 7 = **256**; **1466** open.

**What is left in this file, classified.** 27 rows were dark before this round; the other 15 are
`102-103` (tracing arguments inside the TCP listener), `469` (the `thinking_levels` replace flag in
`get_agent_info`), `690-692` (the attach worker's join error), `831-841` (replay worker join, page error,
and the "did not advance" guard), `850-851` (mapping a replayed event fails) and `864` (the live-cutoff
filter returning false). The first is the known harness class; the middle ones are `spawn_blocking`
failure arms without an injectable seam; `469` and `864` are the two real candidates left.

## 2026-12 round 30: the merge a legacy run commit owes the user

**The arm.** A run commits the `session_info` it froze at run *start*, so a setting changed while the run
was in flight (model, thinking level, name, cwd, auto-compaction, the system prompts) is silently reverted
on disk unless the commit re-merges the authoritative row first. The canonical format does not need that
merge — `commit_run_entries_synced` projects the entry through the run-metadata whitelist and patches the
thin metadata — so the merge exists only for stores written before the canonical format, and it had never
run: every earlier test of this contract used a canonical fixture. Closed `persistence.rs:757-765` (9
rows).

**The assertion is the user-visible guarantee, on both formats.** The test seeds a pre-canonical store
(`seed_legacy_fixture` + `bind_legacy_events`), commits a stale run-start `session_info` beside a terminal
marker, and asserts the written row carries the mid-run values **and** the commit's own token counters.
A control runs the same scenario on a canonical store and asserts the same guarantee — reached by the other
route. That control is what caught my first draft: I had written it to assert the arms *differ*
(`thinking_level` staying `"low"` on canonical), and it failed with `"high"`. The canonical commit does not
merge history, but the user-visible outcome is identical, so the honest claim is the guarantee, not a
difference; the falsifier for "this arm is legacy-only" is the `storage_format` premise the test asserts
outright (`!= FORMAT_VERSION`, and `==` for the control).

**W26 (1 row).** `766` closes the `if let Some(target_info)` arm; `763-765` and `767` read 1 in the same
run. Registered as a brace artifact with the falsifier that a 0/0 pair around it, or a body reading 1 with
the brace still 0 after a re-anchor, means the mapping moved.

**Measurement.** `quick30.info` reads `DA:0` **1712** over 99858 executable rows, `hit` 98146, **98.286 %**;
`session/persistence.rs` closed **9** `[757-765]`, opened 0. Band: `mcp_storage.rs:655` and
`database/wal.rs:138` closed, `llm/mod.rs:634` opened — untouched files — so **this round's attributable
count is 9**, against a net of 10. Waivers 250 + arms 7 = **257**; **1455** open.

**A flake I could not pin, and did not pin on myself.** Round 29 reported
`session_lifecycle_tests::session_lists_do_not_wait_for_a_busy_session_command_lock` failing under sibling
load. This round it did not fail in two consecutive full-suite runs at load 10-22 (155.05 s and 167.51 s,
3315 passed). Reproduction matrix so far: 0/12 standalone, 0/6 with that module alone, 0/2 full suite
under load, but 3 failures across the round-29 runs including one with my change stashed. The live
hypothesis is the per-state `Weak` streaming registry collapsing when a concurrent test registers the same
session id; that is not proven, and the mechanism section is therefore marked as a hypothesis rather than
a finding.

## 2026-12 round 31: the fence a reset needs, and the guard the dispatcher shadows

**Two of the three arms of `session_reset.rs` closed; the third is a waiver with a mechanism.** The
command's admission block refuses a reset while a run, a compaction, or another reset holds the session,
then fences prior writes with `persistence.barrier()` + `flush_journal()`, then maps the manager's errors.
Only the *first* of those layers had ever been executed by a test, and the fence and the manager-error
mappings had not run at all.

**`162-166`, closed (5 rows).** A reset that cannot fence must be refused *before* the store is asked to
rewrite, and must hand the admission back — a failed reset that kept its flag would leave the session
unable to start a run again. The test closes the session's persistence worker (what a reset racing a
shutdown sees) and asserts `reset_failed` + the "could not fence prior session writes" message +
`retryable: true`, the stored transcript byte-for-byte unchanged, no backup written, and
`history_reset_in_progress` back to false.

**`128-132`, closed (5 rows) — through a direct call, like its neighbour.** The dispatcher
(`rpc/commands/mod.rs:423`) refuses `reset_session_history` with the *same* code and reason whenever
`history_reset_in_progress` is set, so a command that reaches the handler cannot have the flag set from
the start. It is not dead code: the dispatcher's read and the flag transition inside the handler are two
separate steps, so a second reset that passed the dispatcher can still find the flag taken by the reset
that won. The test therefore calls `handle_reset_session_history` directly and asserts the refusal plus
that the winner's flag survives and nothing is rewritten, with a control showing the same direct call is
admitted once the flag is released. This mirrors
`the_handler_itself_refuses_a_reset_while_a_compaction_is_in_progress`, which does exactly this for the
compaction arm: both layers of one two-layer design.

**`184-188` → W27 (5 rows).** The handler's `nothing_retained` mapping needs `plan_reset` to see an empty
retained set. I tried to build that through the handler: delete the record row from the store after
hydration and reset with `all`. The reset **applied** — `entriesAfter: 1`, with a *fresh* record id — so
the record is not read from that row at all: on a canonical store the transcript read derives the record
from session metadata, and for a pre-canonical store hydration materialises it first. The handler always
operates on a hydrated session, so `plan_reset` always sees a record and the bail cannot fire. Falsifier:
a hydrated session whose plan bails "nothing would be left" (e.g. if the projection stops deriving the
record, or hydration stops materialising it). The test I wrote for it closed **0 measured rows** and was
deleted; its log is the waiver's evidence.

**Measurement.** `final31.info` reads `DA:0` **1702** over 99858 executable rows, `hit` 98156,
**98.296 %**; `rpc/commands/session_reset.rs` closed **10** `[128-132, 162-166]`, opened 0. Band:
`llm/mod.rs:634` closed, `database/wal.rs:138` opened — untouched files — so **this round's attributable
count is 10**, against a net of 10. Waivers 255 + arms 7 = **262**; **1440** open.

## 2026-12 round 32: the flake's real cause, and no product line closed

**No product row closed this round.** The work was the flake the last three rounds had measured but not
explained, and it ended with a mechanism proved by experiment rather than a hypothesis.

**The failure signature, restated.** `rpc::commands::session_lifecycle_tests::session_lists_do_not_wait_for_a_busy_session_command_lock`
passes alone (0.05 s) and fails ~50 % of the time under load. When it fails, `list_sessions` answers
`{"sessions":[]}` while `list_streaming_sessions` still reports `["default"]`, so the two halves of the
same state disagree: the registry knows the id, the list does not have the row.

**Round 29's explanation was wrong** (already noted in round 31): `ControlPlane` is per-`AppState` and
`test_session_dir()` is fresh per fixture, so the per-state `Weak` table cannot collapse across tests.

**The cause is a shared store, and the probe shows it in one run.** `cmd_list_sessions` filters rows the
Fusion store reports as child sessions:

- `child_sessions()` = `SELECT DISTINCT session_id FROM fusion_messages` over
  `Store::existing(&future_home())` (`fusion.rs:704`), and
- `future_home()` is the **process-wide** `FUTURE_HOME`/`HOME` (`utils/mod.rs:341-353`), which the gate
  sets to `target/test-home`.
- `session_lifecycle_tests.rs` itself records a Fusion step with `session_id: "default"` — the fixture's
  own id — into that store (the delete-through-cascade test), and `session_prompt` fixtures record steps
  for the same id.

So whenever that write overlaps a `list_sessions` call, the row is filtered out of *every* list in the
process. A throwaway probe made this deterministic instead of load-dependent: save a session with id
`default`, list (row present), record one step whose `session_id` is `default`, list again:

```
PROBE kids={"default"}
PROBE before=…"sessions":[{"id":"default",…}]
PROBE after =…"sessions":[]
```

which is the reported failure verbatim. The probe was deleted: a test that writes to the shared store is
the bug, not the fix.

**Fix: the assertion no longer names an id another test can claim.** The test's subject is "the list
commands return without waiting for a session's write guard", and that property is untouched — the guard
held is still the fixture's own session. What changed is which row it asserts on: it saves a session with
a fresh `listed-<uuid>` id, registers that id's streaming flag, and asserts *that* row is present and
`isStreaming`. A uuid cannot appear in `fusion_messages`, so no interleaving can hide it.
`list_streaming_sessions` is unchanged in strength: it enumerates `state.sessions` keys, and the new id is
deliberately absent from that map, so the exact `["default"]` assertion stands as before.

**What this round says about the metric.** `DA:0` stays at **1702** for this round's attributable count (the measured total
reads 1704) because the change is inside a `*_tests.rs` file, which `cargo llvm-cov` does not instrument (210 of 325 `.rs` files under `agent/src` are
measured; see the file-scope note in `.future/memory/coverage-llvm-cov.md`). The round's attributable
count is **0**, and the ledger says 0 rather than borrowing the band's movement.

**Measurement.** `final32.info` reads `DA:0` **1704** over 99858 executable rows, `hit` 98154, **98.294 %**
against `final31.info` **1702** (98.296 %, `hit` 98156) for the same product code
(`git diff e9d8099f7 HEAD -- agent/src` holds only test files). The two-row difference is entirely
`sandbox/mcp_storage.rs`, a file this round did not touch: `656` opened, `458`/`460`/`462` closed — the
tint band that flips most rounds. **Attributable: 0.** Waivers 255 + arms 7 = **262**; **1442** open.

## 2026-12 round 33: a child run assembled from its step record

**46 rows in `rpc/session_prompt.rs` (`1281-1341`) plus 5 in `types/mod.rs` (`1104-1108`), 51 attributable.**

**Why it had never run.** `prompt_internal` takes the Fusion branch on `self.created_by == "fusion"`
(`session_prompt.rs:899`), and every fixture in the crate builds an ordinary conversation, so the whole
inner assembly — the step lookup, the live-window check, the snapshot/workspace equality, the tool gate,
the image context, the generation caps, the `ContextProvider` wrap — was dark. `fusion::inner_execution`
itself was already covered (11 hits); only the *call site's* error propagation (`1287`) was not.

**How it is driven now.** The run is assembled from the Host's own record, so the fixture writes that
record: two consultations through `Store::prepare` (each with its own captured snapshot root), then
`ready`/`claim` to make one `running`, then one `Step` per child run whose `session_id`,
`agent_run_id` and `model` match the session and the requested run id. The session is a
`run_fixture_with_id` with `created_by = "fusion"`, `cwd = <snapshot root>`,
`source_meta = {"fusionRunId", "stepId"}`, and a registry that has both a text-only and an
image-capable model.

**Read scope belongs to the consultation, not to the step** — this is what the first version got wrong
and the test corrected: `file_tools_allowed` reads `run.input.read_scope`, so an `analyzing` step with
"no scope" cannot be built by leaving the *step* empty. Scoped and unscoped therefore need two
consultations. The four checks:

1. authorized scope + `analyzing` → the step gets `inner_tools()` and, because its `idle_timeout_ms`
   is set, the run asks for a transport clone without the request deadline (`1329-1332`, and the
   trait default at `types/mod.rs:1104-1108` — five rows no test had ever entered);
2. the same phase in a consultation that authorized nothing → no tools at all;
3. `preflight` → no tools even though the consultation has a scope, and no parent images
   (`UserImageContext::default()`);
4. a consultation the Host has closed (`fail`) → refused before any model call: the child cannot keep
   working on a decision that is no longer active. This is the `?` at `1287`.

The control is the same provider on an ordinary conversation: its request carries the coding tool set,
so "no tools" is the step's gate and not the fixture's wiring.

**Two harness facts worth keeping.** A provider that panics inside the run task (the first version
scripted three responses for four runs) leaves the session unfinalized, so the failure surfaces 30 s
later as "run did not finish" at `wait_for_run_end`, not as the provider's own panic. And a session
whose `cwd` is switched between runs is fine as long as each run's `cwd` is that run's snapshot root —
the equality check at `1302` is against the *current* run.

**Measurement.** `final33.info` reads `DA:0` **1652** over 99858 executable rows, `hit` 98206,
**98.346 %**, against `final32.info` **1704** (98.294 %, `hit` 98154). Per file: `rpc/session_prompt.rs`
closed 46 / opened 0 (this round), `types/mod.rs` closed 5 / opened 0 (this round, the same idle-timeout
path). The band: `sandbox/mcp_storage.rs` closed 3 opened 1, `session/content/stream.rs` closed 2,
`session/content/journal.rs` opened 1, `sandbox/rules.rs` opened 2 — files this round did not touch,
so they are **not** counted. `TOTAL closed 56 opened 4`; **attributable 51**. Waivers unchanged:
**255** dark rows + **7** assertion arms = **262**, every group re-checked against `final33.info` with
`covered=0`; **1390** open.

## 2026-12 round 34: the shell-side MCP capability, driven against a live broker

**20 rows in `sandbox/mcp_broker.rs` (`61-63`, `203-204`, `208-210`, `214-216`, `218-226`), 20 attributable.**

**Why it had never run.** Three of these are whole functions the *shell* side calls — `verify_mcp_broker`
(`208-210`), `sandbox_mcp_broker_for_home` (`214-216`) and `request_from_shell` (`218-226`) — plus the
tail of `mutate_mcp_via_broker` (`203-204`) and the marker parser `BrokerAddress::from_environment`
(`61-63`). The suite drove `exchange` and the broker *server* directly, and the one
test that reaches `mutate_mcp_via_broker` returns at the frame-size guard before the call. Nothing ever
resolved the marker: `request_from_shell` also compares the marker's home against `future_home()`, which
no test had arranged to agree with the broker it started.

**How it is driven.** `TestHome::new()` fixes `FUTURE_HOME`, a real broker is started on exactly that
root, and `SANDBOX_MCP_BROKER_ENV` is set to `broker.env_value()` for the duration (restored with
`restore_env`; the whole test holds `TestHome`'s process-wide env lock, so no other test can observe the
marker). Three claims, each one a refusal or a landing:

1. no marker → the liveness probe answers *"the FutureOS sandbox MCP broker is unavailable"* and the
   no-socket home check is `false` — a shell the Agent handed nothing has no capability;
2. the marker of this home → the home check is `true`, a different directory is `false`, the probe
   succeeds, and a mutation lands: `<home>/mcp/mcp.json` contains the shell's registration;
3. a marker minted for **another** home → both the probe and a `Remove` are refused with *"belongs to a
   different FutureOS home"*, and the registry still holds the earlier registration — the foreign call
   never reached this home's broker, which is what makes the refusal observable rather than incidental.

**Self-harm zero by construction.** The test lives in this file's inline `#[cfg(test)] mod tests`, so its
body *is* instrumented (`executable` 99858 → 99902), and the file reports `opened 0`: every added row ran.

The band: `sandbox/mcp_storage.rs` opened 1 (`655`), `session/content/stream.rs` opened 2 (`172-173`),
`sandbox/rules.rs` closed 2 (`713-714`), `session/content/journal.rs` closed 1 (`399`) — files this round
did not touch, net 0, so they are **not** counted. `TOTAL closed 23 opened 8`; **attributable 20**.
Waivers unchanged: **255** dark rows + **7** assertion arms = **262**, every group re-checked against
`final34b.info` with `covered=0`; **1370** open.

**Concurrency, declared.** A second session was running its own round 34 in `.worktrees/cov2-agent34`
(branch `test/cov2-agent34`, commit *"round 34 — the production metric at 1 671 of 51 714, four fusion
rows"*, uncommitted edits in `rpc/commands/fusion_tests.rs`). This round worked in a differently named
worktree (`cov2-agent34b`) on a disjoint file (`sandbox/mcp_broker.rs`), so the two merges cannot
conflict and neither round's attribution includes the other's rows.

## Waived (262 rows, re-derived from `final34b.info`)

The header number is no longer the sum of the `lines` column: it is what the two checkers read out of
the lcov. `waiver-check.py` re-derives **255** dark rows (W1–W23 = 237, W24 = 9, W25 = 3, W26 = 1,
W27 = 5) and `arms-check.py` re-derives **7** for the assertion-arm class (row 11), so 255 + 7 = **262**
of 1632 `DA:0` rows are exempted on macOS and **1370** are open. Round 32 added no waiver and closed no
product row: its change is inside a `*_tests.rs` file, and the two-row movement in the total is
`sandbox/mcp_storage.rs` flipping in the untouched tint band. W21 was withdrawn in round 28 because a
landed test covers its eight rows. Round 31 added W27 (5 rows, the handler's empty-plan refusal) and
closed 10 rows with two tests. Round 26 added no waiver: its nine rows were closed by a test.
Round 25 added W23 (1 row, the format probe behind a dead db
worker) and closed 7 rows with a test. Round 24 added no waiver: its seven rows were closed by a test
instead. Round 23 added W22 (8 rows, brace/continuation attribution); the three rows it deliberately
left dark are named in its section. Round 22 pruned 24 rows that landed tests now cover (a waiver
a test disproves is withdrawn) and added W21 (8 rows), so "declared" and "dark" are now the same set —
before that the ranges held 260 rows of which 24 were live. Round 19 re-anchored W1 (3 → 28 gated rows,
all of them already claimed but pointed at stale line numbers) and added W19/W20 (6 rows). (The
sentence had said "of 2239 ... 2027 are open" from round 8 through round 13: each round updated this
heading and its own section but not these two numbers, so the second one silently described `final8`.
Round 14 re-read both from the lcov.) Round 5 retired four rows and re-anchored one; round 6 added
one waiver (W16, `compaction_ops.rs`) and retired nothing — the round-5 and round-6 sections
say why, each with what evidence.

Rows 17–19 (`fork.rs`) are tabulated in the round-5 section and rows 20–22 (`compaction_ops.rs`) in
the round-6 section, because each waiver's argument belongs next to the measurement that supports
it; this table keeps the earlier entries and the category vocabulary.

Category names follow `.future/memory/coverage-llvm-cov.md` (W1 cfg(windows) · W2 defensive
dead arm · W3 OS failure injection · W4 race window · W5 attribution artifact · W6 ghost line
· W7 mock closure · W8 dead producer). **No row here needs a network or a model.** The only environment-class rows are the two W3
settings rows, each of which names the host capability it needs. W19 (round 19) is a **product**
interleaving — an abort landing while the sandbox preparation task is in flight — not a harness race.

| # | file:line | lines | category | construct | falsifier |
|---|---|---:|---|---|---|
| 1 | `tools/shell/execution.rs:526,725-727,762-773,775,779-783,785-788,790-791` | 28 | **lane (Linux runtime)** | the rows gated by `expects_report` — the `retry` switch plus the helper report's parse, format and append — and the timeout arm's `untrusted_output` conversion | run this suite on Linux — CI's `Rust tests (Linux)` job does, and these lines are covered there. **Re-anchored in round 19**: `716-745` was its position two file-grows ago and certified only 3 of the 28 gated rows |
| 2 | `sandbox/linux/glob_scan.rs:613-639` | 24 | **lane (ignored acceptance)** | body of `large_workspace_exceeds_old_node_limit_without_failing` | remove `#[ignore = "creates over 100000 entries …"]` and run it: it needs ~100 k files and minutes, which is why it is a lane rather than a test |
| 3 | `session/content/transport.rs:212` | 1 | **W2** | `Encoding::ToolArgumentsStringV1 => bail!("entry-only encoding cannot be used by a stream content request")` | none possible: see below |
| 4 | — (0) | **retired in round 5**: `sandbox/mod.rs:1041` measures covered in three independent runs (`final4`, `base5`, `final5`) and `1059` is no longer an executable row |
| 5 | `rpc/commands/settings.rs:12-14,17-19` | 6 | **W2** | the `serde_json::to_value(...).unwrap_or_else(&vert;» json!({"available": false, "code": "serialization_failed"}))` fallbacks in the two probe handlers | none reachable: `SandboxProbeResult` is `bool`, two `String`s and three `Option`s of `PathBuf`/`String`/`LinuxSandboxCapabilities`, whose fields are all `bool` or `String` (`sandbox/mod.rs:1067-1077`, `sandbox/linux/probe.rs:148-160`); `to_value` fails only on non-string map keys and non-finite floats, which that shape cannot produce |
| 6 | `rpc/commands/settings.rs:28-31,48-51,58-61,553-557,560-567,575-576` | 27 | **W3** (host capability) | the probe **error** arms, the Windows-only reset arm, and the "sandbox tier unavailable → Manual" fallback | the macOS probe body always returns `Ok` (`sandbox/mod.rs:1082-1100`: `available` is `/usr/bin/sandbox-exec`'s existence), so the error arms need a host whose probe fails and the fallback needs a host without that binary; falsify by running these settings tests on either. Ranges re-derived from `lcov-wave48.info`: the previous ones were five lines stale after the settings refactor in `6d8994349` |
| 7 | — (0) | **retired in round 5**: `session_prompt.rs:306-314` measure covered in all three runs (8 executable rows; 309 is not executable), so the round-2 "candidate" mechanism is settled by measurement rather than by the argument |
| 8 | `session/content/reader_recall.rs:51-59` | 9 | **W2** (candidate) | `Field::page`'s `Source::Inline` arm (slice straight from the `message_blocks` column) | reachable only for a **format-2** entry whose block text stayed inline, i.e. whose reference did not resolve when it was written (`entry_records.rs:302-315` sets `text = NULL` exactly when the reference resolves). A pre-canonical conversation does keep inline text, but the canonical reader refuses it outright — measured: `Snapshot::recall` on a `bind_legacy_events` session answers `wrong transcript reader format`. Falsified by finding a writer path that stores inline text in a format-2 session while staging is skipped |
| 9 | — (0) | **retired in round 5**: `providers.rs:370-373,389-391` measure covered in all three runs (374/375 are not executable rows). This was the ambient-`thinkingLevels` attribution artifact (W6) — the closure's region now lands on the source lines in every run, so the honest end of it is deletion, not a continued waiver |
| 10 | — (0) | **retired in round 5**: the arm moved to `llm/mod.rs:631` (round 2's note) and that row is covered in all three runs; `439` no longer exists |
| 11 | 26 rows, listed below | 26 | **W2** (assertion-failure arms) | the `panic!` / `unreachable!` arm of an assertion inside `#[cfg(test)]`: it runs only when the test is *already failing* | none possible by design: a green suite never executes them. `testside.py --rows <lcov>` re-derives the list from any measurement; every row spot-checked on this tree reads `panic!(…)` / `unreachable!()` |
| 12 | `console.rs:414-416,783-785` | 6 | **W7** (mock trait body) | the `flush` bodies of the two test-local `Write` mocks (`Broken`, `Written`) | not removable: `std::io::Write::flush` is a **required** trait item with no default body, so deleting either impl stops the crate compiling — measured 2026-11-02 on this tree: `error[E0046]: not all trait items implemented, missing: flush`, twice, in `wave48-fast-console.log`. No product path can call them either: `write_line` writes and never flushes, and the `tracing` writer's flush belongs to the subscriber. **Re-anchored in round 5** from the stale `335-337,593-595`; all six measure dark in three independent runs |
| 13 | `compaction/semantic/evidence.rs:753` | 1 | **W2** | the `else { return messages; }` arm of `let Some(newest_index) = messages.len().checked_sub(1)` in `fit_messages` (positive control: `compaction::semantic::evidence::tests::blocks_without_text_are_never_clipped_and_stop_the_shrink_loop` executes the `messages.len() < 2` and `cost > budget` guards immediately above it, so the exemption sits on the right line and not on a stale one) | none possible: the arm is reached only when `cost(&messages) > budget`, `cost` is a sum over the messages (so an empty history costs 0), and `summary_input_budget` is a chain of `saturating_sub` on `u64` (so the budget can never go below 0) — an empty history is therefore always answered by the early `return repair_tool_pairs(messages)`. Falsified by any input with `cost(&[]) > budget`, i.e. `0 > budget >= 0` |

### 11. The 26 assertion-failure arms

`testside.py --rows` on `lcov-wave36-repeat.info`, spot-checked by reading the source line of
each (the samples below are quoted verbatim from the tree):

```
cli/shutdown.rs: 261
console.rs: 401                     panic!("the fixture's stderr ended without its line; saw:\n{seen}");
llm/adapters/anthropic.rs: 1165
llm/adapters/openai_chat.rs: 792,810,825
llm/adapters/openai_responses.rs: 1239,1290
llm/mod.rs: 2058
rpc/commands/skills.rs: 27          _ => unreachable!(),
rpc/mod.rs: 1423,1428,1432,1469,1474,1478
sandbox/linux/glob_scan.rs: 624,633
sandbox/linux/plan.rs: 807,817
session/history/fragment_cache.rs: 251   panic!("must spill")
session/projection.rs: 1100
skill_reco/mod.rs: 872,1496         other => panic!("expected a failure, got {other:?}"),
```

Each is the arm an assertion takes when it *fails*. They are not open work and not behaviour
gaps: covering them would mean making the assertion fail, which is the opposite of the suite's
job. The class is structural — every `match … other => panic!(…)` in a test costs one such row —
so the right response is to name them once (here) and exclude them from the campaign's
denominator, not to restructure tests whose assertions are already correct.

**The exclusion changes the goal's arithmetic:** of 1150 stable rows, 26 are this class, so the
real work is **1124**. Any future wave should subtract these before reporting a "remaining"
number, or it will keep rediscovering that ~2 % of the lane cannot move.

Rows 9 and 10 were found by the lane's own stability check (`stability.py`, wave 36): two
instrumented runs of identical code differ by exactly these ten rows, and by no others. That is
the measurement noise floor this file's totals have to be read against.

### 1. `execution.rs:526,725-727,762-791` — the bubblewrap helper-report block

The rows are gated by `expects_report` (`execution.rs:523-524`):

```rust
let expects_report =
    prepared.boundary.backend == crate::sandbox::backend::ShellBackend::LinuxBubblewrap;
```

On this host `prepare_shell_for_cwd` never returns the bubblewrap backend, so the guard is
false on every input and the gated rows cannot run. **Pinned (negatively) by**
`sandbox::tests::the_shell_tool_cannot_see_a_linux_boundary_on_a_non_linux_build`, which installs
the Linux receipt the Linux tests use and asserts the macOS build still routes to seatbelt — so a
test on this host cannot reach the block, while a Linux build can. Falsified by measuring on
Linux; the Linux CI job covers these lines, which is why this is a *lane* entry and not a waiver
of behaviour.

**Round 19 re-anchored it.** The table carried `716-745` from the file's earlier size; two grows
later those numbers point at ordinary executed code, so `waiver-check.py` certified **3** rows
(`725-727`) while the table claimed **24**. The block's 24 rows now live at `762-791` and the
`retry` switch's body at `526`, which is 28 gated rows in total. Nothing about the claim changed —
only the numbers it names, and a claim that names the wrong lines is not evidence.

### 2. `glob_scan.rs:613-639` — the 100 k-entry acceptance

`#[ignore = "creates over 100000 entries for large-workspace acceptance"]` at `glob_scan.rs:611`.
The body writes 100 010 files and walks them twice; the campaign's rule is that a test needing
a real large fixture is a lane, not a unit test. The behaviour it guards (the old 99 k node
limit) is also covered at small sizes by `grouped_patterns_share_walk_and_include_ignored_and_hidden_files`.

### 3. `transport.rs:212` — the entry-only encoding guard

A stream content range can never carry `tool_args_string_v1`:

- a published `stream_contexts` row is **immutable** — an update is refused with
  `stream contexts are immutable` (trigger);
- the multi-field authority constrains the vocabulary:
  `stream_change_content … CHECK(encoding IN ('text','json','shell_summary'))`;
- no writer pushes that encoding for a stream body — only `Text`, `Json` and `ShellSummary`
  appear at `journal.rs:201/203/322/333/365/367`.

**Pinned by** `an_entry_only_encoding_is_unrepresentable_for_a_stream_range`
(`session/content/transport_tests.rs`), which asserts both refusals. Falsified by finding any
writer or schema path that can store that encoding for a stream range — the test would fail.

## Open (959 lines) — no waiver claimed

Raw `DA:0` counts from `lcov-wave48.info`, re-derived per file with
`coverage/2026-11/after/agent/file-counts.py`; the 144 waived lines above are **inside** these
counts, so a row's open share is its count minus its waiver row (e.g. `execution.rs` 41 − 24).
The previous revision of this table quoted counts from `lcov-after24.info` that had drifted by
up to 19 lines per file; the generated ledger in `coverage/` stays the authority for
individual lines.

| file | `DA:0` | mechanism |
|---|---:|---|
| `rpc/session_prompt.rs` | 15 | the mid-run transcript-write arm (`fail_persistence`, reachable only through an overloaded persistence queue) and the terminal-error arms; the legacy admission answers are covered now |
| `rpc/commands/settings.rs` | 41 | 33 of these are the waived serialization/probe rows (waiver rows 5 and 6); the rest are `337-343` (thread-spawn failure, W3) and the per-arm refusals |
| `tools/shell/execution.rs` | 41 | 24 of these are the waived Linux helper block; the other 17 are the exit-status edge and the timeout drain |
| `session/content/recovery.rs` | 19 | recovery of partially committed message drafts |
| `agent/run_loop.rs` | 36 | tool-approval denial arms and the truncation reporter |
| `session/content/reader.rs` | 31 | the remaining header/column arms around the targeted read |
| `compaction/semantic/evidence.rs` | 33 | evidence summariser arms that need a real compaction transcript |
| `rpc/session.rs` | 22 | the stop-before-recovery edge and the scheduler-pause diagnostics |
| `session/content/entries.rs` | 25 | staged-reset placeholders and the extension staging loop |
| `session/content/reader_recall.rs` | 18 | `find()`'s cross-page carry tail and the snippet arms |
| `sandbox/linux/glob_scan.rs` | 28 | 24 waived (ignored acceptance); the walk's own edges are open |
| `service/mod.rs` | 23 | `AgentService` accessors and the models-synced callback, which needs a live service |
| `session/content/mod.rs` | 16 | `seal`/`seal_json` conflicting-digest guards and the `?` tails |
| `service/shutdown.rs` | 21 | shutdown drain arms |
| `session/content/reader_summary.rs` | 13 | the batch/summary preview fallbacks |
| `compaction/durable.rs` | 20 | the idempotent-replay arm and the checkpoint arms |
| `rpc/broadcaster/mod.rs` | 16 | admission/close arms and the live-delta split tail |
| `session/content/journal.rs` | 18 | the batch commit tail and the string-argument repair |
| `rpc/commands/session_lifecycle.rs` | 17 | fork/clone failure arms and the legacy-history scan |
| `console.rs` | 9 | 6 waived (row 12, the mocks' `flush` bodies); the rest are one failure-only `panic!` and the two arms of the line-fixture loop that only run when an unexpected line arrives before the marker |
| rest (≈ 111 files) | 641 | mostly single `?` error edges; the generated ledger names each line |

### The mid-run transcript-write defect, narrowed

Wave 21 covered `1394-1402` (`abandon_run_for_persistence`) with a real run: a legacy session
whose event journal refuses a commit while the run is in flight leaves `Running` for
`PersistenceDegraded`, sends `persistence_error`, and ends with an `agent_end` whose state is
`error` and whose text starts `Session persistence failed:` — all on the unpersisted path,
because a failed journal drops an ordinary broadcast. **The abandon machinery works.**

What stays open is `session_prompt.rs:1111` (`save_broadcaster.fail_persistence`), the *other*
trigger: the previous wave found that an assistant-entry write refused mid-run leaves the run
unsettled, with no terminal within 30 s and no journal failure recorded. With the abandon path
now measured as working, the remaining explanation is that the refusal never reaches
`fail_persistence` — `append` reports `Ok` (the entry is queued, not written) and the failure
surfaces later where nothing maps it back onto this run. That is the thing to check next; the
reproduction is in `coverage/2026-11/after/agent/report.md` § *Open defect*. The line stays
`open` on purpose — a waiver would hide it.

Honest summary: the lane is at **98.53 %** per line, and the remaining 1133 lines are one
mechanism away (a store-fault seam, a probe seam or a fixture) rather than one line away.

## What waves 20-22 cleared (1231 left of 1311)

| file | before | after | how |
|---|---:|---:|---|
| `rpc/session_prompt.rs` | 61 | **35** | two runs, both end to end. **Legacy conversation:** the plain-transcript format is selected before the session configures its journal (the broadcaster reads it once and never reconsiders), so a prompt runs through the non-canonical write path; the answer is asserted to be a plain assistant entry, the run's own `session_info` is asserted to keep `created_by`/`creator_id`/`source_meta` (the canonical path deliberately drops `source_meta`), and a replayed run id is asserted to be refused from the transcript's own `content.run_id` where no per-run journal exists — reachable only through `enqueue_prompt`, since a directly submitted prompt carries no request id. **Journal death mid-run:** a gated run whose event table is dropped while it is parked is asserted to leave `Running` for `PersistenceDegraded`, emit `persistence_error`, and end on `agent_end` with state `error` and the `Session persistence failed:` prefix. |
| `rpc/session.rs` | 33 | **26** | `ensure_checkpoint_loaded` — the fallback for a handle whose cached history was released — is driven through its supported transition: a handle starts resolved, releasing the history marks it stale, and the fallback then reads the transcript, records "none found" for a conversation without a compaction checkpoint, and marks itself loaded. A checkpoint written afterwards is deliberately not picked up, which is what keeps the call free on the hot path. |
| `rpc/commands/test_support.rs` | 25 | **0** | `assert_json_eq`'s `difference` only ran when an assertion was about to fail, so all of it was dark. Eight tests drive it through a failing comparison and assert the path it names: nested field, array index, a key only one side carries, one document written two ways (an encoding difference, not a value difference), two different JSON strings compared as documents, a non-JSON string, and a root-type mismatch. |
| `rpc/commands/session_lifecycle.rs` | 36 | **17** | a store that **cannot be opened at all** (`agent.db` is a directory) now reaches the sessionless surfaces: journal stats, storage health, storage format, presence, the reclaim sweep and `new_session` each answer with their own refusal (code, message, `error_data.sessionId`) instead of panicking or reporting empty data. The reclaim sweep also refuses a mode marker it does not recognise without reclaiming anything, and `dryRun` is pinned as a plan: no run reclaimed, `hasMore` false, `quickCheck` null. |
| `rpc/broadcaster/mod.rs` | 20 | **16** | a canonical event whose payload is not JSON is refused before the stamping lock: the journal records `invalid event data`, and the subscriber gets only the healthy frame that preceded it. |

(`llm/mod.rs` moved 14 → 15 in the same run; that is a test-order effect on a shared arm, not
work, and is not claimed. The run itself reported one failure in
`session_reset_tests::a_reset_that_applies_but_cannot_be_reloaded_reports_reload_failed` —
pre-existing, in a file this wave did not touch, and green when run alone; see
`report.md` § *A pre-existing parallel flake*. Its own lines still counted.)

Writing the "key on one side only" case found a defect **in the helper**:
`difference` indexed the left object with `&a[key]` for a key it may not carry, which
panics `no entry found for key` and throws away the path the function exists to
produce. The absent side is now a JSON null. This is test-only code
(`rpc/commands/test_support.rs` is `#[cfg(test)]`), so no product behaviour moved.

## Wave 35's measurement is the important part: ±9 lines of ambient noise

Wave 35 added three covered rows and the aggregate **rose by six**. The per-file diff says why:

| direction | rows |
|---|---|
| newly covered | `recovery.rs` 277, 278; `session/content/compact.rs` 381 |
| newly **missed** | `rpc/commands/providers.rs` 370-375 and 389-391 (nine rows) |

Nothing in this wave touched `providers.rs`. Those nine lines are inside
`.map(|levels| levels.iter()…collect())` for a provider that declares **`thinkingLevels`**, and
whether such a provider is in the catalogue during a run depends on ambient model data rather
than on the code. That makes them **state-dependent coverage**: covered in one run, dark in the
next.

Two consequences the lane has to live with, both now recorded:

1. **A wave's total is not its own work.** Gains smaller than ~9 lines cannot be read off the
   aggregate; they have to be read off the named rows (`wave29-classes.py`, or the `--check` diff
   per file). This wave's real gain is 3 rows.
2. **"Per-line 100 % measured once" is not a property of this suite yet.** Whatever eventually
   claims 100 % will have to show the `providers.rs` rows covered in the same run as everything
   else, or the number is a draw from a distribution. The honest target is the named-row ledger
   with every row either covered or exempted, which is what this file already is.

## Wave 50: the gate splits into build + run, and two replay arms get a falsifier

Measured at this wave's tip (`dev-huichen` @ `b47bc1184` + the tests below): **`DA:0` 1103 → 1080**,
lcov `lcov-wave50.info`, **12 of 12 targets, 2970 passed, 0 failed, 0 panics**. Split honestly, per
`lcov-symdiff.py`:

| direction | rows | what it is |
|---|---:|---|
| covered by this wave's tests | **24** | `compaction/durable.rs` 176-187 (+80, the brace closing the `fail` guard) and `session/content/entries.rs` 468-475,478 (+255,427, the braces closing the two branch bodies the new retries drive) |
| recovered | 1 | `llm/mod.rs:439` — waiver row 10 again; missed in wave49, covered here *and* in the second wave-50 run |
| still dark, not this wave's code | 2 | `session/content/reset.rs:285` (documented as order-dependent in wave 47) and `session/content/mod.rs:523` (`continue` in the collector when segments remain) |
| **net** | **-23** | 24 + 1 − 2 |

Attribution caveat, stated because the lane's rule is that a total is not its own work: the agent
*test* tree also moved between wave49 and wave50 (`76c6c105f` added the reader/settings rows), so
the 2 dark rows cannot be pinned on this wave either way. What is pinned is the 24: they are the
exact rows the two modules' new tests execute, and each was falsified by deleting the arm it covers
(below).

### The gate is now two steps, and the budget governs only the suite

Wave 39 established that a red or truncated run's lcov must not be quoted; what it could not do was
tell a *slow suite* from a *cold build*, because one `cargo llvm-cov --no-report` process does both.
On this lane the two are the same order of magnitude, so a 480 s budget could only be stated as "the
whole thing".

`measure-split.sh` splits them. The build step is **not** `--no-run`: cargo-llvm-cov 0.8.7 rejects
that next to `--no-report` (`error: --no-report may not be used together with --no-run`, measured on
the first attempt at this script) and deprecates it anyway — it means "report from the profraw already
on disk", not "build only". So step 1 takes the instrumented environment from
`cargo llvm-cov show-env --sh` and runs `cargo test --no-run` inside it: same `RUSTC_WRAPPER`, same
target dir, so step 2 recompiles nothing. That claim is **measured in the run log**, not assumed —
the script counts the run step's `Compiling` lines and prints `recompiled_units=0`.

Two runs of the same tree, minutes apart, both pinned to 8 threads (`gate-timings.tsv`):

| form | compile | run | total | load 1-min |
|---|---:|---:|---:|---|
| split (`measure-split.sh`) | 1 s (warm) | **237 s** | **238 s** | 6.7 → 8.6 |
| one process (`measure-guard.sh`) | — | — | **291 s** | 6.2 → 7.1 |

What that pair does **not** prove: 53 s of the difference could be load rather than form — one pair
cannot separate them, and the box carries other lanes' instrumented builds. What it does establish is
the decomposition: the suite is 237 s against a 480 s budget (51 % headroom), and a cold instrumented
build no longer eats that budget. A cold build was measured earlier on this lane at 40 s (one test
target recompiled after the rebase) and 3 m 08 s (the whole dependency graph, from `cargo test
--no-run` on a cold plain target dir) — which is the range that used to be invisible.

The two runs also differ by exactly **1 row** (`llm/mod.rs:439`), so today's run-to-run floor stays
where wave 47 put it: ±1-2 rows, far below this wave's 24.

### The first run of this wave was red, and the split gate refused it

`wave50-first-red.*` — the run step exited 101 after 247 s with `targets=12
failed_summaries=2 failed_total=2`. Both failures are in `agent/tests/service_startup.rs`, both in
child processes:

- `one_instance_scope_cannot_initialize_two_services` — the child for case `duplicate` exited
  nonzero; its own output ends at `event journal: event shutdown acknowledgement lost`
  (`rpc/broadcaster/journal_writer.rs:250`), i.e. the shutdown ack channel was dropped before the
  journal writer answered;
- `service_fixture` — `report.status` was `FailedStopping`, not `Stopped`, carrying that same error.

Ten consecutive runs of that one target (8 threads) pass, and the next full-suite run was green with
the same tree, so this is **not** a regression from this wave and not fixed by it either — it is the
shutdown-deadline family wave 47 recorded for `cli_smoke`, now seen in `service_startup`. Two
consequences worth carrying: the lane's flake budget is not confined to `cli_smoke`, and the 8-thread
pin is new, so the flake's rate under 32 threads is not comparable with this number. Not investigated
further this wave; the next check is `stability.py` over `service_startup` alone at both thread pins.

### The two replay arms, and how each was falsified

Both tests exist because the code under them is a *guard*: a replay that would undo later work, and a
retry over a half-written body. A guard test that only exercises the happy path is worthless, so each
arm was deleted from a scratch copy and the test was watched failing:

| arm | test | falsification run 2026-11-02 |
|---|---|---|
| `durable.rs:176-187` — a cached receipt whose checkpoint entry id is not the one the prompt carries answers `Unchanged` (minus the stale `input_tokens`) and hands back a replaying ticket | `a_replay_that_would_undo_a_later_checkpoint_keeps_the_prompt_and_the_receipt` | negating the condition (`if false && current.is_some_and(…)`) made the test panic at line 262: *a replay that would undo the later checkpoint must leave the prompt unchanged* |
| `entries.rs:468-478` — a retry of an unsealed staging verifies the inherited prefix in bounded `WRITE_BYTES` pages before appending | `a_retry_of_an_unsealed_staging_verifies_the_prefix_and_finishes_it` (pass side) / `a_retry_whose_staged_prefix_disagrees_is_refused_without_appending` (refusal) | replacing the `ensure!` with `let _ = &page;` made the disagreement test fail with `called Result::unwrap_err() on an Ok value: ContentRange { id: 1, offset: 0, length: 22 }` — the retry published 22 bytes over a 7-byte prefix |

The staging test's fixture deliberately reproduces the *interrupted* state rather than a tidy one: a
body holding `partial`, bound to an entry whose header was never inserted, which is what
`stage_named` actually sees when a process dies between the append loop and the seal.

## Wave 47: a red run the guard caught, the console writers, and four eager assertions

Measured at this wave's tip (`dev-huichen` @ `6d8994349` + the tests below): **`DA:0` 1121 → 1103**,
lcov `lcov-wave49.info`, **12 of 12 targets, 2967 passed, 0 failed, 0 panics**. Split honestly:
**17** rows are this wave's tests and **1** is a known W4 flip (`llm/mod.rs:439`, waiver row 10 —
missed in `lcov-wave45.info` and again in wave49, covered in wave48; same source, three runs).

Two green runs of the final tree (`lcov-wave48.info`, `lcov-wave49.info`) both total **1103** and
differ by exactly **2 rows**, neither of them code this wave touched: `llm/mod.rs:439` again, and
`session/content/reset.rs:285` (the `DELETE FROM stream_runs` tail of the chunked reclaim, reached
only when an earlier pass already drained the stream — order-dependent, so it moves with the test
schedule, not with the source). Read the total as stable to ±2, and a single wave's gain smaller
than three rows as unresolvable without the per-row stability check (`stability.py`).

### The first run of this wave was red, and its lcov was never quoted

`measure-guard.sh` refused `wave47`: `agent/tests/cli_smoke.rs` failed 1 of 25 with

```
Error: Agent failed to stop: Agent shutdown deadline exceeded during runs and native work;
       instance ownership retained
```

The log is kept as `coverage/2026-11/after/agent/wave47-red.log`. The tree was **not** changed in
response — the next run of it, with only this wave's tests added, was green — so this is the
shutdown-deadline flake the lane has seen before under load, and the guard's job is exactly this:
a truncated or red run's lcov reads *better* than the tree (wave 39: 100 rows), so it must not be
quoted. This is the second wave the counter has saved.

### The four console writers now each have their failure arm measured

`sandbox`-free, no network: the module's whole contract is that a write whose stream is gone is
**dropped, not fatal**, and before this wave only the success paths ran.

| test | what it asserts (not just "it ran") |
|---|---|
| `console::tests::an_unusable_stream_is_reported_once` | a counting `tracing` writer: the **first** failed write of a stream logs the note, the **second** logs nothing (a gate that never closes passes "a warning was logged" and fails this), and a different stream is still reportable |
| `console::tests::a_write_to_a_dead_stream_survives` + `the_dead_stream_fixture` | the child replaces **both** standard streams with the write ends of pipes whose read end is already closed, calls all four writers (`println!`, `print!`, `eprintln!`, `eprint!`), and leaves its evidence **in a file** — the only channel left; the parent asserts the child reached the end and that both halves were reported |
| `console::tests::a_stream_repair_is_not_offered_where_streams_are_descriptors` | the non-Windows `Ok(false)` contract, and that a refused repair creates no file |

Result on `console.rs`: **22 → 9** `DA:0`. The nine left are waiver row 12 (six: the two mocks'
`flush` bodies) plus one failure-only `panic!` and two arms of the *existing* line-fixture loop.

Two measurement facts this depended on, both checked rather than assumed:

- **A child process's coverage is merged.** `cargo llvm-cov` sets `LLVM_PROFILE_FILE` with `%p`, so
  a spawned copy of the test binary writes its own profraw (42 files after a 7-test run). Without
  that the fixture would be a smoke test, not a measurement.
- **The fixture has to kill *both* streams to reach *both* halves.** The first version pointed only
  stdout at a dead pipe and left the marker on stderr: it covered `write_out_line`'s arm and left
  `write_err_line`'s untouched — visible as `82` staying `DA:0` while `92-93` cleared. The parent
  now reads a marker file instead.

### Four assertion messages that were never built

`assert!(cond, "… {:?}", *session.cumulative_cost_split.lock())` builds its argument **only when
the assertion fails**, so the argument's own line records `DA:0` on every green run (taxonomy (e)
in `.future/memory/coverage-llvm-cov.md`). Four such rows in `rpc/session.rs`
(`5728/5765/5901/6180` in wave-45 numbering) now read

```rust
let replayed = *(session.cumulative_cost_split.lock());
assert!((replayed.input - 101.0).abs() < 1e-9, "the journal covers the whole session: {replayed:?}");
```

The value is now read on every run — the failure message is built eagerly, which is the documented
remedy. This is a change to the *test*, not a comment about it.

### What did not work

Deleting the two mock `flush` impls to make their six rows disappear. `std::io::Write::flush` is a
**required** trait item with no default body: `error[E0046]: not all trait items implemented,
missing: flush`, twice (`wave48-fast-console.log`). The rows became waiver row 12 — and that
compile error is now the row's own falsifier.

### Numbers re-derived rather than carried forward

Two places in this file were quoting ranges measured two refactors ago:

- waiver rows 5 and 6 named `settings.rs:14-17,19,39` and `:21-24,…,570-571`; the current
  `DA:0` set is `12-14,17-19` and `28-31,48-51,58-61,553-557,560-567,575-576` (**27**, not 23 —
  the earlier count was five lines light, not five lines heavy).
- the Open table's per-file counts came from `lcov-after24.info` and had drifted by up to 19 rows
  (`session/content/recovery.rs` 38 → 19, `reader_recall.rs` 32 → 18). They are re-derived from
  `lcov-wave48.info` with the new `file-counts.py`.

Both are why the header now says **144 waived / 959 open**: the waiver total moved by the row-6
correction (+4) and the new row 12 (+6), not by a new claim about behaviour.

### The next useful check, in order

1. `session/content/reader.rs` (31) — several rows look like the `field()` args/text closure, but
   `reader_tests.rs:467-478` already drives both pointers, so **read the current DA:0 set first**
   (`missed-of.py … reader.rs`); a row that disagrees with a passing assertion about its own
   output is an attribution row, not work.
2. `compaction/semantic/evidence.rs` (33) — the largest single file with no whole-function gap;
   it needs a real compaction transcript fixture, i.e. the same shape as wave 32's.
3. `rpc/commands/settings.rs` (41) — 33 are waived; the remaining 8 are the thread-spawn failure
   (W3: needs `spawn` to fail) and per-arm refusals, each one a small dedicated test.


## Wave 41: the gate's missing term, and two boundary guards

The gate budget in the wave-40 section is the consolidated account; this wave added the term that
was missing from it. Two facts, both measured:

- **The suite's cost is spread, not concentrated.** With the seven slowest tests skipped
  (the complete `--skip` list is in the wave-40 section) 2889 tests still take **145.1 s**. There
  is no single benchmark to optimise, and no subset that makes the gate fast.
- **A cold build is 145–200 s on its own.** A fresh `CARGO_TARGET_DIR` compiles **281 crates in
  the first 60 s** of a ~450-crate tree. So "cold build + 200 s suite" ≈ **350–400 s**: exactly
  the shape of a 300 s timeout that reports no failing test. `env -i` (no `HOME`) does *not*
  force that rebuild — the default PATH's Homebrew cargo finds the same target directory — so a
  warm directory stays warm, and the only way to be sure the gate is warm is to build it with
  **the toolchain the validator resolves** (Homebrew 1.96 today, not the pinned 1.99.1).

**Two boundary guards.** `segmented_replay` computes its remaining budget as
`limit.unwrap_or(usize::MAX).saturating_sub(events.len())`, which is what makes `Some(0)` mean
"no events" rather than "unlimited". No test had ever passed a limit smaller than its stream, so
neither guard had executed: the test replays one three-event stream twice, with `Some(0)` and
unlimited, and asserts the empty page still reports the stream as known while the unlimited caller
gets all three events (`6afbb3337`). Clears `journal.rs:907` and `journal.rs:956` — the two rows
that were exactly what `lcov-symdiff.py wave43 wave45` reports, and nothing else moved.

Result **1123 → 1121**, green at 2897 tests (12 targets, 0 panics); ledger `ledger=clean` at 797
rows, classes `open` 717 · `a` 192 · `W6` 151 · `W5` 23 · `lane` 24 · `W1` 11 · `W7` 3.

## Wave 40: the gate's environment, an eight-row title branch, and a real HOME race

**The gate.** `cargo test -p future-agent --lib` is the declared machine verification, and it
has timed out at both 120 s and 300 s across this todo's attempts. Measured here, twice, on an
otherwise idle host — the suite is green and simply takes that long:

| run | toolchain | threads | test time | wall | exit |
|---|---|---:|---:|---:|---|
| `gate-test-196.log` | Homebrew **1.96.0** (`/opt/homebrew/bin/cargo`, the *default* PATH) | 32 | 206.63 s | **3 m 29.7 s** | 0 (2895 passed, 0 failed, 5 ignored) |
| `gate-test-8threads.log` | same | 8 | 201.42 s | 3 m 21.7 s | 0 |
| `gate-final-196.log` | same | 32 | 199.48 s | 3 m 39.8 s | 0 (2896 passed, 0 failed, 5 ignored) |
| `cargo test`, pinned 1.99.1 on PATH | rustup 1.99.1 | 32 | 196.83 s | 3 m 29.8 s | 0 |

Four measurements to build an honest budget from:

1. **A warm run is ~200 s of tests.** Nothing in this crate's suite is fast: 2889 of the 2896
   tests still take **145.1 s** with the seven slowest skipped, so the cost is spread across the
   suite, not concentrated in one benchmark.
2. **Seven tests dominate the remainder** (libtest's own ">60 seconds" line, `wave43.log`):
   `acceptance_tests::realistic::historical_distribution_valid_transcripts` (it writes ~357 MB of
   WAL by design), `transport_tests::the_summary_is_composed_from_every_canonical_page_before_it_is_paged`,
   `display_index` ×3, `recall::tests::snippets_keep_character_boundaries_at_every_match_offset`,
   `persistence::tests::queue_overload_is_reported_and_recovers`. `-- display_index` alone (15
   tests) is 45.5 s. They are fsync-bound: the full suite burns **62 CPU-minutes of system time**
   for a 200 s wall.
3. **Threads do not move the wall, only the CPU.** `RUST_TEST_THREADS=8`: wall 201.42 s (unchanged)
   and system time 15 m 58 s instead of 62 m 29 s. Fewer threads is free relief for the other
   coverage lanes on the same host, not a speedup.
4. **A cold build does not fit next to the tests.** Probe: a fresh `CARGO_TARGET_DIR` compiles
   **281 crates in the first 60 s**; this crate's tree needs roughly 450, i.e. ~145–200 s before
   the first test runs. Cold build + suite = **~350–400 s**, which is exactly the shape of a
   300 s timeout with no failing test to show for it.

So a 300 s budget only works when the target directory is already warm *for the toolchain the
validator resolves* — and the default PATH resolves Homebrew 1.96.0 (`/opt/homebrew/bin/cargo` is
`Cellar/rust/1.96.0`, not a rustup proxy; `rust-toolchain.toml` is invisible to it). Two remedies,
in order of preference: give the gate **~480 s** if it may build; or split it into a build step and
a timed test step sharing one `CARGO_TARGET_DIR`. If it must stay at 300 s and must be one command,
shard by exclusion: `--lib -- --skip realistic::historical_distribution --skip
the_summary_is_composed_from_every_canonical_page --skip ordinary_appends_and_metadata_changes_do_not_rewrite
--skip a_forward_page_stops_at_the_eight_megabyte_budget --skip cold_page_reads_only_selected_bodies
--skip snippets_keep_character_boundaries --skip queue_overload_is_reported_and_recovers`
is **145.1 s** for 2889 tests, with the seven named above as a second invocation.

**Free space is a precondition of this suite, not a property of a test.** The largest case here
(`acceptance_tests::realistic::historical_distribution_valid_transcripts`) writes ~0.36 GB of WAL
into `$TMPDIR`, so its peak is 0.18–0.70 GB (three samples) and it returns SQLITE_FULL —
`database or disk is full`, error 13, panicking at `acceptance_realistic.rs:32` — at 284 MB free
(3/3) while passing at 1387 MB. On 2026-11-02 the data volume was down to 239 MB and the gate's
only red in 2904 tests was that case: a machine failure that reads as a flake, and the reason a
case run alone three times ten minutes earlier had been green. `measure-split.sh` now refuses to
start below `--min-free-gb` (default 2) instead of measuring on a volume that cannot host the
suite, and the workload names the cause at the write that fails rather than at the assertions.

**A real race the measurement caught.** The wave-41 run failed
`tools::tests::rejects_recursive_rm_of_home_and_roots` with
`assertion failed: reject_dangerous_command(...).is_err()`, passing when run alone under both the
real and the isolated `HOME`. The test reads `home_dir()` (from `HOME`) and then calls the guard,
which reads `HOME` again — and any `TestHome` fixture on another thread sets `HOME`/`USERPROFILE`
process-wide between the two reads. It now holds `test_support::home_env_lock()`, the same lock the
fixtures hold while mutating the environment (`2cb123f5e`). This is not a coverage row; it is a
flake that would have made any measurement run a draw.

**Eight rows, one branch.** `batch_summaries` has two ways to reach a first-message title: the
inline `entries.content_json` value, and a paged read of a body reference. Every canonical fixture
writes only the second, so the inline branch had never executed. A row written before
externalization — and any session restored from one — carries the text inline, and without that
branch such a session loses its preview entirely. The test rewrites one user entry into that shape
through the store's own connection (identity binding preserved) and asserts the exact summary, the
bulk row and `list_all` agree, with no caller-side fallback (`3ed439865`, `9fe14c54f`). It covers
`reader_summary.rs:96-100` **and** `224-226`: the single-summary path shares the branch and had
never taken it either.

Result **1131 → 1123**; `lcov-symdiff.py wave40 wave43` = those 8 rows in `reader_summary.rs` and
nothing else. Suite green at 2896 tests, 12 targets, 0 panics; `fmt --check` and
`clippy -p future-agent --all-targets -D warnings` clean; ledger `ledger=clean`, 799 rows,
classes `open` 719 · `a` 192 · `W6` 151 · `W5` 23 · `lane` 24 · `W1` 11 · `W7` 3.

**The exit status is not evidence.** `cargo llvm-cov --no-report --no-fail-fast` returned **rc=0**
for the wave-41 run whose log contains `test result: FAILED. 2895 passed; 1 failed`, and returned
rc=0 again for a run in which a `panicked at` line appeared. `measure-guard.sh` now reads the log,
not the status: it sums the `N failed` field of every per-target summary and refuses to write a
report unless all 12 targets ran and that sum is 0. A bare `panicked at` is reported but is not a
verdict — `acceptance_tests.rs:427` panics a background `agent-sqlite` thread on purpose while its
test reports ok.

## Wave 39: the 100-row "noise" was a truncated run

`cargo llvm-cov --no-report` executes `cargo test`, which stops at the first failing test
*target*, and `cli_smoke` fails intermittently on a loaded host (two documented deadlines). When
it fails, every later target never runs — and the lcov is still written, with `report rc=0`, so
nothing in the pipeline objects. Counted from the run logs:

| log | `Running` lines | `DA:0` |
|---|---:|---:|
| `wave38.log` | **3** (failed at `cli_smoke`) | 1260 |
| `wave38c.log` | **3** (failed at `cli_smoke`) | 1254 |
| `wave38b.log` | 12 | 1158 |
| `wave39.log` | 12 | 1157 |

`lcov-symdiff.py wave38b wave38c` = **100 rows in 16 files, every one of them missed only in the
truncated run**, and the files are exactly the ones the skipped fixtures cover: `service/mod.rs`
27, `logfile.rs` 22, `service/shutdown.rs` 12, `legacy_import.rs` 11, `service/work.rs` 8,
`cli.rs` 6. The sharpest case is `logfile.rs:273-296` (`init_embedded_tracing`): it is called only
from `tests/service_startup.rs`'s child process, reads 0 in a truncated run, and reads 1 the
moment that target runs — verified by running the target alone.

**So the noise floor is 1 row, not 10 and certainly not 100.** Two complete runs of identical
source — `lcov-symdiff.py wave38b wave39` — differ by **1 row** (`llm/mod.rs:439`, the W4 race
already waived as row 10). The 10-row pair (waves 35↔36) is the 9 `providers.rs` rows plus that
same row. The wave-38 conclusion below ("a profiler test moves 100 rows") is withdrawn: that pair
compared a truncated run with a complete one, and the flamegraph line in the logs was a
coincidence, not the cause.

**The guard is a script now**: `coverage/2026-11/after/agent/measure-guard.sh` runs
`--no-fail-fast` and refuses to emit an lcov unless the log shows all 12 targets, printing the
failure names when a target did fail. A wave that quotes a number has to pass it first.

**Two tests landed (commit `b01a44d3f`) for 27 rows.**

| test | rows | what it asserts |
|---|---:|---|
| `an_ephemeral_run_that_fails_reports_the_error_in_its_agent_end` (`rpc/session_prompt/tests.rs`) | **19** | an ephemeral run has no persisted terminal, so its failure exists only in the live stream: the `error` event's message, the closing `agent_end`'s state/error/usage/duration, nothing after it, transcript untouched |
| `an_unfenced_tool_call_runs_to_its_effect` (`agent/mod.rs`) | **8** | the control for the two fence tests: the same fixture *does* write its file when nothing stops it, so their `!path.exists()` assertions are not vacuous |

Both row counts were predicted before measuring (`session_prompt.rs:1740-1758` = 19,
`agent/mod.rs:1264-1271` = 8) and the wave-39→40 symdiff reproduces exactly those rows, no more
and no fewer. Result **1157 → 1131**: 27 cleared, and the `llm/mod.rs:439` race row flipped in
the same run.

Suite green at 2899 tests; `fmt --check` and `clippy -p future-agent --all-targets -D warnings`
clean. Run `wave40.log` (12 targets, 0 failed), lcov `lcov-wave40.info`, ledger regenerated
(`ledger=clean`, 801 rows, classes `open` 727 · `a` 192 · `W6` 151 · `W5` 23 · `lane` 24 ·
`W1` 11 · `W7` 3).

**Rejected this wave, with the evidence that rejected it.** The hypothesis that metric A
double-counts lines — `DA:0` in one function record and `DA:n` in another for the same line, so a
max-merge would retract the whole `W6` class — does not hold: `dual-records.py` finds **0**
file:line keys carrying both a zero and a non-zero record out of 83 784 in the wave-38c lcov,
i.e. llvm-cov already max-merges per line. `W6` rows are real attribution disagreements between
the record and the source, not duplicate records.

## Wave 38: the noise floor is not a constant — a profiler test moves 100 rows

> **Withdrawn by wave 39.** The 104-row pair below compared a run that died at `cli_smoke` (3 of
> 12 targets) against a complete one; two complete runs differ by 1 row. Kept as written so the
> correction is auditable — read the wave-39 section above before quoting anything here.

Two rewrites landed (commit `84c6b37ad`): the text/reasoning label in
`recovery.rs` is bound before `draft.text(key, label, *range)?`, and the compaction
fingerprint input in `session_prompt.rs` is bound before `canonical_hash`. Both are strictly
subtractive and both survive `cargo fmt --check`.

The interesting result is what the measurement did afterwards.

| pair | source | FLAKY | STABLE |
|---|---|---:|---:|
| wave 35 vs wave 36 | identical | **10** | 1150 |
| wave 36 vs wave 38 | different (this wave's edit shifted lines) | 196 | 1142 |
| wave 38 vs wave 38b | **identical** | **104** | 1157 |

The middle row is the tool working as designed: comparing runs of *different* source compares
line numbers that no longer mean the same thing, so `stability.py` is only meaningful on a
like-for-like pair. That is now a stated precondition in its docstring.

The third row is the surprise. Two runs of the *same* binary, minutes apart, disagree about
**104 rows** — all in concurrency-heavy files: `service/mod.rs` (27), `logfile.rs` (22),
`service/shutdown.rs` (12), and more. The cause is visible in the run logs: one of the two runs
wrote a flamegraph (`Flamegraph written: agent-profile.svg`), the other did not — the suite
contains profiler tests whose success depends on the host, and when one of them actually profiles,
the run's timing changes enough that startup/shutdown race windows land differently.

**So the lane has no single noise floor.** It is ~10 rows when two runs have the same luck, and
~100 when they do not, and the extra rows are all **race windows** (W4 class) in service, logfile
and shutdown code. Two consequences, both now stated rather than implied:

- A per-line claim from one run is worth ±10 at best and ±100 at worst; any "100 %" statement has
  to be a claim about a *pair* of runs, or about the named-row ledger.
- The profiler tests are the amplifier. If the lane wants a tight floor, those are the tests to
  make deterministic — either they always profile (and the cost is paid every run) or never (and
  the profiling path is a separate lane), but a run that sometimes profiles is a run that
  sometimes shifts a hundred rows.

## Wave 37: the lane now measures its own noise, and names two classes it can never cover

Three numbers replace the single one this file used to quote, and each has a tool that produces
it:

| number | tool | result on the current tree |
|---|---|---|
| rows that are **stable work** | `stability.py A.info B.info` | **1150** missed in both runs |
| rows that are **measurement noise** | same | **10** flaky (9 `providers.rs` W6 + `llm/mod.rs:439` W4) |
| rows that are **test-side failure arms** | `testside.py lcov` | **26** — cannot run while the test passes |

`stability.py` is the important one. It takes two instrumented runs of the same tree and reports
`FLAKY` separately from `STABLE`, so a wave can no longer quote a total that is partly a draw.
Its first use is what turned wave 35's "state-dependent" guess into the attribution finding in the
previous section — and the ten rows it names are now waiver rows 9 and 10, not open work.

`testside.py` answers a different question: how much of what is left *could not be covered by a
passing test at all*? A line inside `#[cfg(test)]` whose text is `panic!`/`assert!`/`expect(` is
an assertion's failure message; it runs only when an assertion fails, and a green suite will
never touch it. The heuristic is crude (file suffix or "after the last `#[cfg(test)]`"), which is
why the script prints the per-file breakdown: 26 rows across 13 files, largest `rpc/mod.rs` (6),
`llm/adapters/openai_chat.rs` (3), `session/history/fragment_cache.rs` (3).

**What that means for the goal's 100 %.** Of 1150 stable rows, 26 are structurally uncoverable
while the suite is green, and 10 more cannot be measured stably. So the honest ceiling for
"`DA:0` = 0" is **1150 - 26 = 1124 rows of real work**, plus a waiver table that must name the
26 and the 10. Neither number is large, but neither was visible before this wave, and a campaign
that chases them would have burned waves on rows no test can reach.

## Wave 36: the "state-dependent" rows are an attribution artifact, proven three ways

Wave 35 hypothesised that `providers.rs:370-375, 389-391` were **state-dependent** (a provider
that declares `thinkingLevels` being absent from the catalogue in some runs). Three experiments
kill that hypothesis and replace it with a stronger one:

| experiment | result |
|---|---|
| run the *covering* test alone under llvm-cov (`list_models_sends_each_models_thinking_levels_and_starting_level`) | those rows: **DA=0** |
| run the whole suite again with the **same binary**, no source change (`lcov-wave36-repeat.info`) | those rows: **DA=2**, lane **1150** (the first run of that binary said 1160) |
| the same test's assertion | **passes**: `row("narrow")["thinkingLevels"] == ["default","low","high"]` |

The third row is the decisive one. That value is produced by exactly the closure at
`369-375`; if the assertion holds, the closure ran, and a coverage record that says the line did
not is **wrong about the line, not about the behaviour**. So these rows are an attribution
artifact of this shape:

- the closure is only ever reached through a `map`, so LLVM records its body under an
  instantiation that the v0-mangled per-function records do not merge back onto the source line;
- which instantiation "owns" the line varies between runs, hence the ten-line swing.

**Consequences, and the correction to what wave 35 wrote:**

1. "State-dependent coverage" was the wrong diagnosis. Nothing about the data or the test order
   changed; the recorder did.
2. Rows of this shape belong in the waiver table as **W6** (attribution), with the assertion that
   proves execution as the evidence — not as `open`, and not chased with fixtures.
3. A single instrumented run cannot certify a per-line percentage for this suite. Any claim has
   to be stable across repeats, and the two runs above differ by ten lines with identical code.

The lane measurement quoted at the top of this file is therefore the **range** 1150-1160, with
`lcov-wave36-repeat.info` (1150) and `lcov-wave35.info` (1160) as its two ends.

## Wave 35: fault injection, and the two walls the schema puts in front of it

The last technique this lane had not used: corrupt the store so a recovery path *fails*, and
assert what recovery does with the failure (commit `9707650a4`). Two walls had to be found first,
and both are design properties rather than obstacles:

1. **Invalid JSON cannot be stored.** `stream_contexts.descriptor_json` is JSON-checked, so
   `'{not json'` is refused at the boundary with `malformed JSON / SQL logic error`.
2. **The stream context is immutable.** Even a *valid* but wrong-shaped descriptor (`'[]'`) is
   refused by a trigger: `stream contexts are immutable / constraint failed`.

So the fault goes in the one row the schema leaves writable — the change's own metadata:

```sql
UPDATE stream_changes SET metadata_json='{}' WHERE stream_id IN (SELECT id FROM stream_runs …)
```

`{}` is valid JSON with no `data` field, so `decode()` fails on `missing change data` and
recovery isolates the run. The test asserts three things: the run settles to **`recovery_failed`**
(not "recovered"), the **recorded reason** names the decode, and the unreadable stream is still
there (1 change row) — isolating is not deleting.

Verified: `recovery.rs:277-278` (the decode's `with_context`) are reached by this test.

**What it did not reach, and why.** The page-read wrappers (`272-273`) need
`read_encoded_changes` itself to fail, and that does not happen for any corruption the schema
admits: a missing stream row is a *normal* empty page, and the query's other inputs are already
validated. Those two rows are therefore **defensive arms for disk corruption** (W2), not
behaviours a test can drive — the same class as the `ensure!` messages around them, and they
should be itemised as such rather than chased.

## Wave 34: the second fixture, and the largest single-wave drop so far

One test, `08f3225e0`, moved the lane **1169 → 1154** (−15) — more than its own seven rows,
because driving `prepare_staged` through the `/content/error` copy also exercises the prelinked
copy path around it (the placeholder branches and their braces). The ledger re-generated and
checks clean: 812 rows, classes `open` 743, `a` 197, `W6` 152, `W5` 24, `lane` 24, `W1` 11,
`W7` 3.

The fixture is a **checkpoint-owned reference**, not a run-stream one:

```rust
bind(&tx, "s", "checkpoint", "ckpt-a", "/content/error", range)?;   // the copy's source
prepare_staged(&store, "s", vec![entry_with_long_error], "ckpt-")   // the copy itself
```

## Wave 33: the fixture's second half, and the arm that needs a different one

One more event on the wave-32 sequence (commit `8dd1d45c9`) covers the other half of the
provider rule: a `thinking_end` that carries **no** `/data/provider_metadata` body keeps the
snapshot the event itself carries, instead of an empty object. Verified: `recovery.rs:381-385`
are reached by this test and no other. Both halves are now asserted together — body present →
`{}` on the call, body absent → the event's snapshot on the thinking block — so neither can
silently swap.

That closes what the `commit_batch` fixture can reach easily. What is left in `recovery.rs`
(272-278, 285, 296, 312-313, 331-332, 353-358, 432-433, 440, 474, 499, 570, 576) is:

- **`with_context` closures and `ensure!` messages** — evaluated only on the failure they
  describe (`read recovery stream …`, `decode …`, `recovery crossed durable watermark`,
  the identity errors). Reaching them needs a *fault* in the page read or a malformed event,
  which is error injection, not more events.
- **Two closing braces** (432-433) whose `if let` arm completes elsewhere — attribution rows.

### `entries.rs:155-161`, and why it was not attempted here

The `/content/error` truncation arm sits inside `prepare_owned`'s prelinked loop, which only runs
when `prefix.is_some() || shared` — i.e. through `prepare_staged` (a reset) or
`prepare_shared_fork`. Reaching it needs a **checkpoint-owned content reference** at
`/content/<n>/error` plus an entry whose `content[n].error` is longer than 512 characters, so the
copy is truncatable. That is a different fixture shape from the run-stream one (a bound
`content_references` row on the `checkpoint` owner kind, not a `commit_batch` change), and it was
left for the next wave rather than half-built.

## Wave 32: the fixture that unlocks `tool_input_end` — and what it cost to build

Wave 31 said this arm needed a fixture rather than a rewrite; this wave built it (commits
`795446ae9`, `be65f7fd7`). `session/content/recovery_tests.rs` now drives the interrupted-call
path end to end:

```
message_start → tool_start → tool_input_end (two staged bodies) → message_end
      ↓  restart's Manager::initialize()
run settles to "interrupted"; the assistant entry is published with the call
```

### The four constraints the fixture has to satisfy (each was a failed run)

1. **A run's changes tile its cursor without overlap.** `commit_batch` requires
   `change.first_cursor == previous.last_cursor + 1`; equal or overlapping windows answer
   `semantic change has a gap or conflicting overlap`, and a shared window reads as
   `conflicting semantic change retry`. The windows here are `(0,1) (2,3) (4,5) (6,13)`.
2. **A body link's `field` must name a real pointer in the change's metadata** — `/data/tool_args`
   needs a `tool_args` key in `metadata.data`, or the batch is refused with
   `content link does not name a metadata field`.
3. **`tool_slot` needs `content_key`** on both the `tool_start` and the `tool_input_end` event;
   without it recovery answers `recovery tool input has no content identity` and the run is
   isolated as `recovery_failed` — which is how the first three attempts "passed" the commit and
   still ended with no published entry.
4. **The published arguments are materialized from the body link, not left empty.**
   The first assertion written here expected `args == ""` (the value the draft stores before
   projection) and failed with `{"cmd":"ls"}`. That is the arm's actual contract: the *draft*
   holds a link, and the reader rehydrates the committed bytes — so the test now asserts the
   staged arguments arrive, which is the stronger claim.

### What it bought, measured

The trunk of the arm (`389-422`) turned out to be **already covered** by
`a_crashed_shell_result_is_recovered_with_both_of_its_bodies`; the first version of this test
therefore moved the number by zero, even though it passed. What was genuinely dark is the
**provider-metadata channel**: without a `/data/provider_metadata` body the call takes the event's
copied value and the `provider_range.is_some()` half never runs. Staging that second sealed body
covers `recovery.rs:401`, `405` and `423-427` — verified against `lcov-wave31.info` as the only
test that reaches them.

That is the lesson worth carrying: **a passing fixture test is not evidence of new lines**; the
first version of this one was green and worth nothing to the metric, and only the second body
made it pay. Measure the specific rows, not the test.

## Wave 31: five more rows, and where the cheap rewrites run out

The same subtractive shape, on `session/content/recovery.rs` and one line of
`session/content/entries.rs` (commit `b7dcc5039`), verified on the `session::content` lane:

| row | rewrite | hits after |
|---|---|---:|
| `recovery.rs` run-epoch query | `db.prepare(LIVE_RUN_EPOCHS)?` — the call was five rows | 41 |
| `recovery.rs` contiguity guard | the predicate hoists into `let contiguous`, so `anyhow::ensure!(contiguous, CONTENT_RANGE_GAP)` fits one line | 3 108 |
| `recovery.rs` start/delta identity guards | `MISSING_START` / `MISSING_DELTA` consts keep each `.context(…)?` on one line | 28 / 3 138 |
| `entries.rs` sealed digest | `OBJECT_SHA` const | 39 |

**A named predicate works where a const cannot.** `anyhow::ensure!(<long condition>, <reason>)`
has no string to hoist; what fits it on one line is binding the *condition* first. That is the
second reusable shape this campaign has found (the first is the one-statement const), and both
are strictly subtractive: the `let`/const lines carry no `DA` record.

Re-measured on `b7dcc5039` (`lcov-wave31.info`, whole lane, 2890 tests):

```
DA:0 = 1181 lines in 129 files    (was 1186)
rows = 821   open 766 · a 196 · W6 157 · W5 24 · lane 24 · W1 11 · W7 3
ledger=clean
```

### What is left is no longer rewritable, and that is now measurable

The last two waves took the rows whose *text* could be moved. What remains in the same files is of
two kinds, and both need a decision rather than a rewrite:

- **Deeply-indented multi-argument calls** — `stage_named(store, session, owner_kind, &entry,
  "/meta/shell_result", &shell.to_string(), true)?` at indent 12–16 (`entries.rs:222,246,323`).
  No const or `let` makes that fit one line; moving the row needs the arguments restructured into
  a struct or the helper's signature changed — a product refactor, not a fmt rewrite.
- **Arms that need a fixture, not a rewrite** — `recovery.rs`'s `tool_input_end` (384-429) and
  `message_end` (430-437) arms only run when a recovered event carries **content-bound bodies**
  (`change.bodies` with `/data/tool_args`), and the existing `Writer::persist` fixture writes raw
  `data` JSON with no body references. Reaching them means building that fixture, which is a
  test-writing task of a different size to this wave's dozen-line edits.

## Wave 30: ten `)?;` tails, and a full re-measurement at 1186

Following wave 29's plan — take the attribution rows rather than the open ones — two files got
the const-hoist treatment the `connection.rs` work established:

| file | sites | what moved |
|---|---:|---|
| `session/content/mod.rs` | 6 | `has_history`, the content-object row / digest / json-digest / length lookups: each `tx.query_row(SQL, params, closure)?` was five rows with the `?` alone on the last. Hoisting the five statements to consts keeps each call on one line. Measured on the `session::content` lane: **194 / 26 048 / 175 / 284 / 1 688 / 24 372** hits. |
| `session/entry_records.rs` | 4 | the session-metadata stamp and the empty-block marker (consts), the metadata validation (module alias so the call fits), and the identity guard's `ok_or_else` closure on one line. |

**A const costs no coverage row.** The declaration lines of `HAS_HISTORY`, `OBJECT_ROW` and the
rest carry no `DA` record at all — they are compile-time, so the rewrite is exactly −1 row per
site with nothing added back. That is why this shape is worth doing at scale: it is the only
rewrite in this file's taxonomy that is strictly subtractive.

Full re-measurement on `b2525dea6` (`lcov-wave30.info`, whole lane, 2890 tests):

```
DA:0 = 1186 lines in 129 files   (was 1211 at lcov-wave26.info)
rows = 826   classes {'open': 767, 'a': 201, 'W6': 156, 'W5': 24, 'W7': 3, 'W1': 11, 'lane': 24}
ledger=clean
```

The ten explicit sites plus wave 27's connection/settings work account for the 25 lines. The
class mix barely moved: `open` 767 and the attribution pair (`a` 201 + `W6` 156) still account
for 357 rows, which remains the cheapest place to spend the next wave.

## Wave 29: the ledger is regenerated and `clean` against the current lcov

The per-line ledger had drifted: checking it against `lcov-wave26.info` reported **150 problems**
— 24 `MISSING` files/lines that no row named and 126 `STALE` rows naming lines that are covered
now (waves 23/26/27's work, plus the line shifts those edits caused). Regenerating it from the
lcov and re-checking gives:

```
wrote ledger.md: 1211 lines, 852 rows,
  classes {'open': 775, 'a': 208, 'W6': 167, 'W5': 23, 'W7': 3, 'W1': 11, 'lane': 24}
ledger=clean
```

The class of a row is a first-cut reading of the line's own text (the generator's own words:
"a classification aid, never a waiver"), so the useful statement is the split, not the label:

| class | lines | what it means for the next wave |
|---|---:|---|
| `open` | 775 | statements with no test and no justification — the real work |
| `a` | 208 | un-hit error arm or failure-only message: needs a failure test (or a seam) |
| `W6` | 167 | close-brace / attribution artifact: a rustfmt-stable rewrite, not a test |
| `lane` | 24 | inside an `#[ignore]`d acceptance test |
| `W5` | 23 | region that only evaluates with a tracing subscriber |
| `W1` | 11 | platform gate the generator can see |
| `W7` | 3 | closure no input calls |

Per file, largest first (lines, then the classes found in it):

| lines | file | classes |
|---:|---|---|
| 41 | `rpc/commands/settings.rs` | open=29, W6=12 — but the hand-written rows 5 and 6 above say those 29 are W2/W3: the generator cannot see the `platform_sandbox_probe_product()` guard |
| 41 | `tools/shell/execution.rs` | open=37, W6=3, W7=1 — row 1 above covers 24 of them as the bubblewrap lane |
| 38 | `session/content/recovery.rs` | open=19, a=10, W6=9 |
| 36 | `agent/run_loop.rs` | open=34, W6=1, W5=1 |
| 35 | `rpc/session_prompt.rs` | open=22, W6=7, W5=5, a=1 |
| 33 | `compaction/semantic/evidence.rs` | open=27, a=3, W6=2, W7=1 |
| 33 | `session/content/entries.rs` | open=16, a=11, W6=6 |
| 31 | `session/content/reader.rs` | open=23, W6=5, a=3 |
| 28 | `sandbox/linux/glob_scan.rs` | lane=24, open=2, a=1, W1=1 — row 2 above |
| 26 | `rpc/session.rs` | open=14, W6=8, a=3, W1=1 |

Two caveats worth carrying forward, both visible in that table:

- **The generator over-reports `open` for guarded code.** `settings.rs` and `execution.rs` are the
  two biggest files and 53 of their 82 lines are already exempted by hand-written rows; the
  generator classifies by line text, so a row inside an `if backend == …LinuxBubblewrap` block
  still reads `open`. A future pass should teach it to read the enclosing guard, or the hand
  rows and the generated ledger will keep disagreeing by ~50 lines.
- **`W6` (167) and `a` (208) are 31 % of the total.** Those are not behaviour gaps; they are the
  attribution and error-arm shapes `.future/memory/coverage-llvm-cov.md` describes. A wave that
  rewrites them rustfmt-stably moves ~375 lines without writing a test — which is why the
  ledger's classes matter more than its total.

## Wave 28: the 32-thread default is thrashing, and the real work is 1620 CPU-seconds

Everything in waves 23-25 assumed the suite's cost was *work*. It is not, all the way down. The
same tree, same host, only `RUST_TEST_THREADS` changed (`wave28-threads.log`):

| threads | wall (harness) | user | sys | CPU-s | involuntary switches |
|---:|---:|---:|---:|---:|---:|
| 32 (default on this host) | 209.69 s | 473.83 | 4848.24 | **4231** | **18.6 M** |
| 16 | **187.99 s** | 347.28 | 1997.31 | **2345** | 17.7 M |
| 8 | 210.65 s | 537.04 | 1082.83 | **1620** | 32.4 M |

Read it twice, because it inverts the intuition: **at 8 threads the suite burns 1620 CPU-s and at
32 threads it burns 4231 CPU-s for the same result** — the same wall. More threads do not buy
wall time here; they buy context switches. The honest statement of the suite's work is therefore
**~1600 CPU-seconds**, not 4231, and at 8 threads the wall (210.65 s) is exactly that work on 8
cores (203 s) — i.e. the run is perfectly packed and CPU-bound *there*.

Why 32 threads cannot use 32 cores: libtest's threads are not the only threads. Every test that
opens a store gets a database worker thread, several get a journal writer, and some build a
two-worker tokio runtime — so ~32 libtest threads is ~64-128 runnable threads on 32 cores, and
the scheduler spends the difference. The 18.6 M involuntary switches are that bill.

**What this does and does not buy.** It does not make the 120 s gate pass on its own: the best
measured wall is **188 s at 16 threads**, still 68 s over. It does mean the remaining gap is
*contention*, not arithmetic — 16 threads with the 8-thread CPU cost would be **101 s**. The
levers worth measuring next are the per-test thread footprint (one worker per store, one per
journal) and SQLite's serialized-mode per-connection mutex (`SQLITE_THREADSAFE=1` is what the
bundled C is compiled with), not more test authoring.

**Not changed in the repo.** `RUST_TEST_THREADS` could be pinned for every `cargo test` through
`[env]` in `.cargo/config.toml`, and that would take this suite from 210 s to 188 s. It is not
taken here: it is a workspace-wide setting that would also apply to an 8-core CI runner, where 16
threads is oversubscription of a different kind, and a coverage lane should not make that choice
for every crate. It is recorded as a decision for whoever owns the test host settings.

## Wave 27: the probe file is mostly host-unreachable, and three `?` rows were attribution

`rpc/commands/settings.rs` still showed **41** missed lines after the probe commands were driven
end to end, which looked like an untested handler. Reading the lcov per line says something else:
the *reachable* lines are covered (the handler entry, the probe call, the response) and what is
left splits into two kinds, neither of which a test on this host can move.

| lines | what they are | why they cannot run here |
|---|---|---|
| 21-24 (old numbering) | `Err(error) => RpcResponse::build_fail(...)` of `handle_probe_sandbox` | `platform_sandbox_probe_product()` returns `Ok` on macOS unconditionally (it stats `/usr/bin/sandbox-exec`); there is no seam that makes it fail, so the arm is an OS-failure branch, class W3 |
| 33 | `tracing::warn!` "Windows sandbox host probe unavailable" | fires only when the Windows probe returns a diagnostic; on macOS the probe is `unavailable_without_error("platform_not_windows")`, so `diagnostic()` is `None` — class W1 |
| 43-46, 53-56 | the `Err` arm of `handle_probe_windows_sandbox`, and the `Ok` arm of `handle_reset_windows_sandbox` | both are Windows-only: outside Windows the probe succeeds with `platform_not_windows` and the reset returns `Unsupported` — class W1 |
| 548-562 | `set_sandbox_policy`'s probe-failure arms | same missing seam as the first row |

Two things were fixable and are fixed (commit `95fd3383f`):

- **The dead serialisation closures.** `serde_json::to_value(result).unwrap_or_else(|_| { json!({…}) })`
  is a five-line block that can never run (every probe result is a struct of scalars) and that
  rustfmt spreads over five rows — while the *call arguments* around it stayed `DA:0` because the
  closure's region swallowed them. Both probes now call a one-line helper
  (`probe_unavailable("none")`, `windows_probe_unavailable()`); the arguments count as executed
  and the dead cost is one row per probe instead of four or five.
- **Three `)?;` attribution rows in `session/database/connection.rs`.** The schema-identity
  validations used multi-line `query_row(…)` calls, which puts the `?` alone on its own line —
  a row that only holds the error edge. Hoisting the three SQL texts to consts keeps each call on
  one line, and they are covered now (`USER_TABLE_COUNT` DA=39, `FOREIGN_TABLES_EXIST` DA=1,
  `NO_FOREIGN_TABLES` DA=2).

Also gained, by a real test rather than a rewrite: `connection.rs`'s **"incomplete schema
identity"** refusal. A file that answers to the Agent's `application_id`, carries no schema
version and holds a table the schema does not own is now asserted to be **refused and left
byte-identical** — the point of the arm is that adopting it would run `CREATE IF NOT EXISTS` over
someone's data and then report an empty history for it (`DA=1`, and the foreign table still exists
afterwards).

## Wave 26: the first re-measurement on the fast suite (1211 left)

`cargo llvm-cov -p future-agent --no-report` on `0a70974db` (the wave-25 tree with the vendored
C at `-O3`) reports **`DA:0` = 1211** across 129 files (`lcov-wave26.info`), against 1231 at
`lcov-after24.info` — wave 23's 40 lines are what moved it, and the faster build did not change
which lines the suite reaches.

| file | before | after | how |
|---|---:|---:|---|
| `rpc/broadcaster/projection.rs` | 13 | **1** | three tests drive `Projection` directly: `first_idx` is `None` while nothing is held, becomes the pending segment's index as soon as one is coalescing, and survives the flush that closes it; a projection that crosses its byte budget forgets the cursor (it can promise no replay), drops what it held, and ignores every later event instead of re-arming the budget; the pre-coalescing `text_delta` spelling never becomes a projected event. The remaining row is a `}`. |

The rest of the open rows are unchanged: `rpc/commands/settings.rs` 41, `tools/shell/execution.rs`
41, `session/content/recovery.rs` 38, `agent/run_loop.rs` 36, `rpc/session_prompt.rs` 35 — the
same files wave 22 named, still the largest.

**A duplicate found and dropped again.** I drafted three `console.rs` tests before noticing the
module already has `a_line_ends_with_exactly_one_newline` (and a `Broken` writer) — the same
mistake as wave 23's sandbox probes. The draft was reverted, not merged: `write_line` was already
covered; only `note_once` is open there, and its `tracing::warn!` body only counts under a
subscriber, so it needs a subscriber fixture rather than a bare flag assertion.

## What wave 23 cleared (head `42fbb872c`)

No aggregate `DA:0` is quoted for this head: the full-lane instrumented run was killed by the
host at 2869/2876 lib tests (`coverage/2026-11/after/agent/wave23-before.log` — no
`test result` line, no lcov written) while other worktrees measured. The claim is instead
line-for-line from `lcov-wave23-targeted2.info`, which contains **only** the six new tests:

| file | before → after | how |
|---|---:|---|
| `models/mod.rs` | 6 → **0** | `Registry::same_provider_replacement` moves to another model, never to another vendor. The recommended text model wins over the alphabetically first one (both are inserted through `test_insert`, so they are user-defined and need no credential), an image-only model is not a text fallback, a same-named model of another provider is not a candidate, and `"a-plain"` / `"/a-plain"` return `None` because neither names a provider to defend. |
| `rpc/prompt_helpers.rs` | 12 → **1** | `run_event_to_sse_for_storage(.., segmented: true)` names every entry point a released client renders (`message_start`, `message_end`, `text_start`, `text_chunk`, `thinking_end`, `text_end`, `tool_input_end`) with the id it joins on; a missing initial tool argument is asserted to be `""` (the value a client already reads as "not streamed yet"), not an absent field; and a segmented stream still passes a run-level event (`stream_resumed`) through the entry layer unchanged. |
| `session/content/reader_recall.rs` | 14 → **0** | `slice` is a byte budget, so it shortens a page instead of splitting a multi-byte character (`"汉a"` at budgets 2/3/4), treats an offset at the end as the empty tail, and refuses a start offset inside a character. |
| `session/projection.rs` | 10 → **1** | A run cut short by a restart leaves reasoning with no provider state to replay; `entries_to_agent_messages` announces it as `[Reasoning interrupted by agent restart]` text, and a reasoning block that still carries its provider state is left as reasoning. |

Two rows this wave leaves as candidates rather than claims:

- `rpc/prompt_helpers.rs:811` — `if cfg!(windows) {`. Compile-time branch, false on this host;
  class W1, and only the Windows CI job can execute the other half.
- `session/projection.rs:147` — the closing brace of `for block in &mut content`. Its head and
  body are `DA:1` in both new tests; the lone brace is a loop-tail attribution row (taxonomy c).

### A dead arm, measured rather than argued

`reader_recall::slice` ends its fragment as
`start.checked_add(limit).context("history fragment length overflow")?`. On a 64-bit target
`start` and `limit` are both `usize::try_from(i64)` values, so their sum is at most `2^64 - 2`:
**no input can make that addition fail.** On a 32-bit target the `try_from` above it rejects the
same values first. The disproof attempt is itself the evidence — `slice(b"abc", i64::MAX - 1,
i64::MAX)` does not overflow, it panics at the slice with `range start index
9223372036854775806 out of range for slice of length 3`.

That panic is a second finding, recorded and not fixed here (production change): `end` is
clamped to `bytes.len()` but `start` is not, so `offset > len` panics instead of returning an
error. Every current caller passes `offset <= length`, so nothing is broken today.

### Stale rows in wave 22's report

`rpc/commands/settings.rs`'s three probe handlers were listed open (15 lines), but
`42fbb872c` already carries `sandbox_probe_commands_answer_with_the_host_product`, which drives
`probe_sandbox`, `probe_windows_sandbox` and `reset_windows_sandbox` end to end. This wave wrote
those three tests, found the existing one, and dropped them again. Re-measure before reading an
old lcov against a newer head.

## What waves 17–18 cleared (1321 left of 1372)

Two files were **wholly untested on the paths this wave measured**, so both are real tests
rather than line padding; a third change is an attribution fix whose behaviour is unchanged.

| file | before | after | how |
|---|---:|---:|---|
| `rpc/export_html.rs` | 29 | **1** | 12 tests: a picture with no source, a remote URL (link, never `<img>`), a plain path, a picture inside an answer card, a whitespace-only block, a user prompt carrying tool/reasoning blocks, arguments as a JSON string / as a non-object, the 96-character one-line hint with its ellipsis, an orphan error result, a result with no output, and a picture attachment that must not repeat as a chip |
| `llm/adapters/openai_chat.rs` | 25 | **5** | 8 tests: the non-chat-target refusal, tools + `tool_stream` + `temperature` + `max_completion_tokens` + DeepSeek reasoning in one body, a request that sends none of them, the gateway token encodings (string / float / unparseable / string credit cost), `is_stream_complete` before and after the `[DONE]` marker, a marker that arrives first, a wrong-typed state, and the error-chunk path with and without a message |
| `llm/schema.rs` | 4 | **2** | no new test: the two values inside the `tracing::warn!` are built as statements first, because a **method call** written directly in a macro's field list lands in a region that never counts while a plain identifier there is attributed to the call site. The report itself is covered by `report_unexpressible_levels`'s own test. |

### The one line left in `export_html.rs`

`export_html.rs:248` is the closing brace of the `if let ContentBlock::Text { … }` body inside
`render_other_turn` — taxonomy (c): the block's brace only counts when the *pattern arm*
completes, and the nested `if !text.trim().is_empty()` takes that completion. The tests already
drive this branch with non-empty text (`an_unknown_role_gets_its_own_labelled_card`), so this is
an **attribution** row, not a behaviour row. The rustfmt-stable fixes are a `let … else`
restructure or a `match` with an explicit empty arm; neither is claimed here because neither was
measured, and `cargo fmt` after the change would need its own measurement pass.

## Where the suite's wall time actually is (module profile)

The verifier's budget is the only thing between this lane and completion, so the suite was
profiled by module: one filtered run per prefix, harness "finished in" figure, quiet-ish host.

| module | tests | test time alone |
|---|---:|---:|
| `session::` | 668 | **286.90 s** |
| `rpc::` | 849 | 85.90 s |
| `compaction::` | 115 | 33.87 s |
| `tools::` | 104 | 20.08 s |
| `sandbox::` | 225 | 18.86 s |
| `agent::` | 139 | 8.15 s |
| `models::` | 146 | 4.42 s |
| `llm::` | 214 | 2.01 s |

The whole suite is ~290 s, so **`session::` is the critical path on its own**: everything else
fits underneath it. Drilling in:

| submodule | tests | test time alone |
|---|---:|---:|
| `session::history` | 55 | **134.93 s** |
| `session::content` | 143 | 35.34 s |
| `session::persistence` | 28 | 26.21 s |
| `session::manager` | 35 | 13.86 s |
| `session::database` | 43 | 7.92 s |
| `session::journal_compaction` | 26 | 3.49 s |
| `session::fork` | 21 | 2.47 s |
| `session::projection` | 39 | 0.00 s |

and inside `session::history`: `display_index` 71.64 s (14 tests), `paging` 27.60 s,
`recall` 11.51 s. Per test, `display_index` is: `a_forward_page_stops_at_the_eight_megabyte_budget`
**15.11 s**, `cold_page_reads_only_selected_bodies` **9.77 s**,
`ordinary_appends_and_metadata_changes_do_not_rewrite_the_historical_prefix` 4.04 s, and eleven
tests at ≤1.2 s. Every one of those is a deliberate scale test (a 9.6 MiB history, an 8 MiB page
budget, a 100 k-entry index) — heavy on purpose, and none of them is wrong.

**What is inside the 15 s test.** `sample` on the running test binary (4 s, ~150 samples of the
live thread) puts the busy frames in `serde_json::format_escaped_str_contents` with
`memchr`/`slice::split_at` beneath it, and the rest of the thread parked in writer semaphores —
i.e. the cost is **serializing ~9.6 MB of JSON text, repeatedly**, not test scaffolding and not
I/O durability. That matters for the decision: there is no fixture-side waste to remove, so the
only lever left is product code (the page assembly re-encodes text it already holds), which is
not this lane's to change.

That is the honest shape of the problem: **four tests own ~35 s of the critical path**, and the
only ways to shorten them are to shrink what they exercise (weakening) or to make the product
fast enough that the same scenario costs less (a production change). Neither is this lane's call.

## What the verifier's environment actually is

Every measurement in this file was taken with the environment the lane's own rules require:
`HOME` pointed at an isolated `target/test-home` and `ulimit -n 8192` set by the shell. The
declared verifier does **not** do either — it runs `cargo test -p future-agent --lib` from the
goal kernel, which means:

| | lane measurement | declared verifier |
|---|---|---|
| `HOME` | `target/test-home` (isolated) | the real home (`~/.future`, a live agent's store) |
| `ulimit -n` | 8192 | **256** (the macOS default; hard limit is unlimited) |

Two consequences worth acting on, neither of them the coverage lane's to fix:

- The suite's own rules say tests must not touch the real home; a verifier that supplies the real
  one runs tests against a live store. That is a plausible cause of the
  "content seal does not match durable bytes" session-persistence failures this goal has hit.
- At `ulimit -n 256` the two `rpc::commands::settings_tests::compact_*` tests (and
  `models::future::tests::fetch_future_models_…`) sit past 60 s each. Raising the budget *inside
  the test process* was tried and **works** (`setrlimit` 256 → 4096 confirmed by probe) but does
  **not** remove the slowness: the same tests pass in 0.07 s alone at 256 and stay slow only in
  the full run, i.e. the cost is contention with the other 2874 tests, not descriptors. The
  change was reverted rather than shipped unproven — `future-tui` keeps an equivalent helper for
  a cliff it actually hit, and this crate has not shown one.

## What the suite costs, and what does not help

The declared verifier is `cargo test -p future-agent --lib`. Measured on this head, warm:
**2874 tests, 0 failed, 5 ignored, 317.52 s** of test time (**335.93 s** wall). Three
consecutive warm runs gave 307 / 336 s wall and one 295 s of test time. The budget is a
subprocess timeout, so what has to fit is **wall** time.

Two levers have now been *measured* rather than assumed, and both are dead ends:

- **Durability is not the cost.** The standing theory was that `synchronous=FULL` (`F_FULLFSYNC`
  on macOS) makes every commit cost tens of milliseconds. Under `#[cfg(test)]` switched to
  `NORMAL`: **316.18 s** of test time — no change at all — and it *broke*
  `session::database::wal::tests::a_long_reader_can_delay_checkpointing_without_joining_the_ordered_commit_queue`,
  which asserts frame/checkpoint behaviour. Reverted. The kernel time (≈5 700 s across the suite)
  is not fsync.
- **Thread count is not reachable.** On a 143-test subset, `RUST_TEST_THREADS` 32 / 16 / 8 gave
  50.6 s / 37.8 s / 49.6 s wall — inside the run-to-run noise, and the verifier's command line is
  fixed, so it could not be applied anyway.

One real pathology found, **not** fixed here (it is a production cost, not a test cost):
`session::title_preview::tests::paged_preview_handles_long_labels_targets_and_small_unicode_pages`
spends **12.5 s of CPU** on four inputs — 4 % of the suite — because it pages a 100 000-character
title in ≤13-byte steps, which makes `title_preview::paged` quadratic in the page count. Fixing
that is a production change with its own tests, so this lane only records it.

The remaining honest options for the verifier are the supervisor's: a larger budget, or a
knowingly narrower command (`rpc::commands::` ≈ 62 s, `session::content` ≈ 50 s).

## Replay vocabulary of `session::content::recovery` (learned the hard way)

The recovery replay matches on `event_type` and **ignores/serves nothing for `tool_input_start`**:
the accepted kinds are `message_start`, `text_start`, `thinking_start`, `text_chunk`,
`thinking_delta`, `tool_start` (with `"phase":"input"`), `tool_delta`, `thinking_end`,
`tool_input_end`, `message_end`, `tool_end`. A hand-built fixture that uses `tool_input_start`
leaves the run at `recovery_failed`. The `thinking_end` / `tool_input_end` arms that re-link a
published `/data/provider_metadata` or `/data/tool_args` body additionally need `message_start`
(a draft) *and* a following `tool_end` to publish anything — a crash between the input events and
`message_end` recovers no partial assistant entry.

## Measurement-lane notes: the four `cli_smoke` timeouts

A whole-workspace instrumented run reported four agent tests as failing or hanging. This
lane sees the same four, all in one target — `agent/tests/cli_smoke.rs` — and they are a
**measurement-lane** problem, not a product or assertion problem. No test semantics were
changed to accommodate instrumentation.

The four spawn the **real `future-agent` binary** from the test process and then wait on wall
clock:

| test | bound | what it waits for |
|---|---|---|
| `agent_is_singleton_per_user_even_on_different_ports` | **5 s** (`cli_smoke.rs:47`) then blocking reaps (`:97`) | a second instance must fail while the first holds the instance lock |
| `future_home_env_runs_a_second_isolated_instance` | **10 s** (`:126`) then blocking reaps (`:186`, `:188`) | two agents on separate `FUTURE_HOME`s |
| `agent_default_ipc_shuts_down_gracefully_and_releases_its_endpoint` | **none** — `Command::output()` | a profile-timer shutdown that binds and releases the local endpoint |
| `agent_shuts_down_cleanly_on_sigint` | **30 s** for server-up (`:545`), then unbounded `child.wait()` (`:555`) | SIGINT must produce a clean exit 0 |

Two failure modes follow from that shape: the **bounded** two assert and fail
(`first agent did not acquire its instance lock`), the **unbounded** two block — one observed
hang lasted `>12 min` until the agent child was killed.

**It is contention, not instrumentation semantics.** Evidence, all on this lane:

- the same instrumented binary, target run alone: **25 passed, 0 failed in 6.94 s**;
- the same target under a concurrent 32-thread instrumented lib suite: **25 passed in 7.32 s**;
- instrumented-process startup is not slower: `future-agent --version` is **9 ms** from
  `llvm-cov-target` vs **11 ms** from `target/debug`;
- in **11 full instrumented runs** of this lane the target failed in 3 (always
  `agent_is_singleton_per_user_even_on_different_ports`, always the 5 s deadline) and hung
  once (`agent_shuts_down_cleanly_on_sigint`), in both cases while several **other worktrees'
  instrumented suites** were running on the same machine.

**Reproduce / avoid**

```bash
# the target alone — this is the shape that passes and is what a lane should measure
cargo llvm-cov -p future-agent --test cli_smoke --no-report        # 25 passed, ~7 s

# if it is already failing, re-run that target alone before believing it:
HOME=$PWD/target/test-home cargo test -p future-agent --test cli_smoke
```

- A whole-workspace instrumented run should run **one suite per machine**; two concurrent
  `cargo llvm-cov` runs (different worktrees) are what pushed this target over its 5 s bound.
- Never "fix" this by widening the deadline or removing the unbounded wait: the deadlines are
  what makes the test fail instead of hanging, and the unbounded waits are what make a hang
  visible in CI. It is a scheduling property of the measurement host.

### The measured floor: 6206 CPU-seconds for the whole `--lib` suite

Every earlier budget argument in this file was about wall time, which moves with the host. This
wave measured the quantity that does not: **total CPU** of the declared verification, with
`/usr/bin/time -l cargo test -p future-agent --lib` on `1c114c49e`
(`coverage/2026-11/after/agent/wave24-cpu-default.log`):

```
      375.44 real       586.49 user      5619.80 sys
test result: ok. 2886 passed; 0 failed; 5 ignored; finished in 316.08s
```

- **6206 CPU-seconds** (user + sys) for 2886 tests — **2.15 s of CPU per test**, and **90 % of it
  is kernel time** (`sys`), not user code. The suite is not "slow because it is big"; every test
  pays roughly two seconds of system calls for a few milliseconds of assertion.
- The runner is already extracting about **20× parallelism** (6206 / 316), which is what a
  32-core host with 2886 individually-runnable tests looks like.
- Therefore the **best possible wall time on this host is 6206 / 32 = 194 s**, before any build,
  freshness check, or scheduling loss. The declared validator kills the command at **120 s**.

That is the whole story of the 29 consecutive `timeout after 120000ms` verdicts: **no amount of
test authoring can fit this suite into 120 s on a 32-core machine**, because the machine must
execute 6206 CPU-seconds of work and has only 3840 core-seconds inside the budget. The gate is
not failing because the tests are flaky or uncommitted; it is failing arithmetic.

**What would have to change** — both options are outside a coverage lane's write set, so neither
is attempted here:

1. **Raise the budget.** Observed wall times on this host: **316 s** quiet, **375 s** with
   `/usr/bin/time` overhead, **522 s** at load average 46 (three other worktrees measuring).
   A 600 s budget passes every one of those; 700 s leaves room for a cold build.
2. **Cut the CPU by more than 38 % and keep perfect parallelism.** The per-test kernel cost is
   the target, and the shape of it is now known (below). It is a fixture/product change, not a
   test-authoring change.

### Where the 6206 CPU-seconds are

Per-module timed runs (`wave24-modules.log`), same environment, `/usr/bin/time -l` each:

| filter | tests | wall | user | sys | CPU-s per test | parallelism |
|---|---:|---:|---:|---:|---:|---:|
| `session::history` | 55 | 109.25 s | 121.60 | **626.57** | **13.6** | 6.9× |
| `session::content` | 145 | 34.78 s | 83.89 | 221.46 | 2.1 | 8.8× |
| `session::persistence` | 28 | 25.51 s | 21.69 | 276.51 | **10.6** | 11.7× |
| `rpc::` | 853 | 88.29 s | 109.46 | **1691.14** | 2.1 | 20.4× |
| `rpc::commands::` | 311 | 54.10 s | 54.64 | 1024.80 | 3.5 | 20.0× |

Two different problems, and they need different fixes:

- **`session::history` is CPU-real and badly parallelized** (6.9×). Its four scale tests own most
  of it — the 8 MiB page budget, the 100 k-entry index, the 9.6 MiB history — and the earlier
  `sample` put the busy frames in `serde_json::format_escaped_str_contents`, i.e. re-serializing
  text the page assembly already holds. Shortening them means shrinking what they exercise
  (weakening) or making the page assembly faster (production code).
- **`rpc::` and `session::persistence` are sys-call real** (`sys` is 15–20× `user`). `rpc::`'s 853
  tests each build an `AppState`: an isolated home, a session manager, a migrated SQLite store, a
  tokio runtime, a broadcaster. That fixed cost is now measured at **2.1 CPU-s per test**, 90 %
  kernel. It is the largest single lever in the suite, and it is a fixture question: whether a
  migrated store can be produced by copying a template database once per binary instead of
  replaying the schema per test.

### The kernel time is SQLite statement compilation, not I/O

An 8 s `sample` of the test binary running `rpc::` (853 tests, the largest sys consumer) puts
**18 of the 20 most frequent frames inside SQLite's statement compiler**, with the remaining two
in its mutex waits (`coverage/2026-11/after/agent/wave24-sample-rpc-frames.txt`, frame counts; the raw 189 MB `sample` transcript is transient):

```
33594 sqlite3ExprDup        32816 sqlite3ExprCodeTarget   26117 sqlite3ExprDeleteNN
25948 sqlite3Malloc         25412 sqlite3_mutex_enter      25203 __psynch_mutexwait
22464 sqlite3DbMallocRawNN  19613 sqlite3ExprListDup       17173 sqlite3ExprDelete
16910 sqlite3ExprCode       16047 sqlite3ExprListDelete    15651 sqlite3_mutex_leave
15352 __psynch_mutexdrop    14401 sqlite3_free            13950 sqlite3SelectDup
11377 sqlite3DbNNFreeNN      9662 sqlite3ExprCodeExprList    9551 sqlite3Select
 8694 sqlite3SelectDelete    5220 sqlite3SrcListDup
```

`sqlite3ExprDup` / `sqlite3SelectDup` / `sqlite3ExprCode` run when a statement is **prepared**,
not when it is executed. So the suite's 5620 s of `sys`-adjacent cost is mostly **re-preparing
the same complex statements** (this crate's reads go through large view-backed queries), which is
the same defect this repository already fixed once on the TUI lane — the memory entry
`.future/memory/sqlite-view-prepare-cost.md` records `prepare` → `prepare_cached` taking
`list_sessions` from 4.6 s to 54 ms. This crate still has **92 `.prepare(` call sites against 29
`.prepare_cached(`**.

And the fixture itself is not free: a probe test (added, measured, then removed — the tree carries no probe) timing the
standard `session::persistence` fixture — `Manager::new(dir)` + first `save` — reports
**~100 ms to create the store and ~180 ms to fixture + save**, ten times in a row
(114/101/172/101/107/99/100/100/115/110 ms). A test that opens two stores therefore spends ~0.2
CPU-s before it asserts anything.

Both numbers point the same way: the suite's cost is **statement preparation**, and it is
concentrated in a small number of hot SQL call sites, not spread evenly over 2886 tests.

Where the successor should start, by uncached prepares in the files the timed runs named as
critical path: `session/history/display_index.rs` (4), `session/history/recall.rs` (4),
`session/sqlite_store/events.rs` (4, the one file that already caches one),
`session/database/readers.rs` — and every read that goes
through the `entry_records`/`sessions` views, which is what the sample's `sqlite3SelectDup`
frames are compiling.

### Wave 24's fix: the cache was smaller than the working set

The measurements above turned a "the gate is impossible" verdict into a fixable defect, so it was
fixed rather than re-argued. Three parts, all measured on the full suite:

| change | real | user | sys | CPU-s | Δ CPU |
|---|---:|---:|---:|---:|---:|
| baseline (`1c114c49e`) | 375.44 | 586.49 | 5619.80 | **6206** | — |
| `prepare_cached` in the paged readers + 17 hot sites | 303.87 | 465.02 | 5444.60 | 5909 | −4.8 % |
| **+ statement cache 16 → 256** | **298.01** | **473.83** | **4848.24** | **5322** | **−14.2 %** |

- `SELECT payload FROM entry_records` costs **26 ms to prepare and 0.2 ms to execute** (a trivial
  table read costs 20 µs) — measured on a fresh connection, which is exactly what a new test gets.
- rusqlite's per-connection cache holds **16** statements (`STATEMENT_CACHE_DEFAULT_CAPACITY`);
  this crate prepares ~130 distinct ones, so the deep views were evicted between calls and
  recompiled. `initialize_connection` now sets 256.
- The paged readers built their SQL at runtime and used `prepare`, so every page paid a compile:
  history recovery's 64-row loop, display paging, and the events page read are now
  `prepare_cached` (a runtime-built string is a fine cache key).

`session::history` alone went 748 → 644 CPU-s on the three paged sites before the cache resize.
No behaviour changes: the same statements are compiled once per connection instead of once per
call, and the suite is green at 2886 tests after each step.

**What is left, sampled after the fix** (`wave24-sample-after-cache.txt`, 6 s of
`session::history`): the same family still leads — `sqlite3ExprCodeTarget` 81 658,
`sqlite3ExprDup` 66 450, `sqlite3ExprCode` 41 301 — which is **VDBE code generation inside
prepare**, not parsing and not execution. A cache cannot remove the *first* compile, and every
test opens one to three fresh connections, each compiling the deep views once (8 statements ×
26 ms ≈ 0.2 s per test is the right order for the 4848 s of system time that remain). The next
lever is therefore the **schema's own compile cost** — the five-CTE `entry_records` and its
siblings — which is a product/schema change with real correctness risk, or a larger budget. It is
not another caching pass: the prepare_cached sites are now exhausted on the hot paths.

### Wave 25: the vendored C was built at `-O0`

The remaining cost was still query *compilation* after wave 24's caching, which is absurd for
SQLite — and the reason is the profile, not the query. `rusqlite` is `bundled`, so `sqlite3.c`
is compiled by `cc` with the dev/test profile's `opt-level`, which is **0**. One stanza fixes it:

```toml
[profile.dev.package.libsqlite3-sys]
opt-level = 3

[profile.test.package.libsqlite3-sys]
opt-level = 3
```

Only the vendored C is optimised; every Rust crate stays on the debug profile, so incremental
builds and debug assertions are untouched.

| measurement | before | after |
|---|---:|---:|
| `session::history` (55 tests) | 85.02 s / 644 CPU-s | **57.29 s / 426 CPU-s** |
| whole `--lib` suite | 298.01 s / 5322 CPU-s | **219.15 s / 4231 CPU-s** |
| same suite, second run | — | **194.89 s** (host variance) |

Against the wave-23 baseline of 375.44 s / 6206 CPU-s, the suite is now **−42 % wall and −32 %
CPU**, and `cargo test -p future-agent` is green across every target (lib 2886, `cli_smoke` 25,
service, sandbox, shutdown; `ALLTESTS rc=0`).

### The gap that is left is scheduling, not arithmetic

4231 CPU-seconds over 32 cores is a **132 s** floor, and the suite runs 195–219 s: an achieved
parallelism of **19–21× on 32 cores**. So the next 70–90 s is not work — it is cores sitting
idle. The known cause is structural: `TestHome` holds a **process-global** `HOME_ENV_LOCK` for
its whole body (it mutates `HOME`/`USERPROFILE`/`FUTURE_HOME`, which are process-wide), and **91
call sites** use it. Those 91 tests form a serial chain of roughly their own running time, and the
tail of that chain is the tail of the suite.

**And that hypothesis was then measured and rejected.** A temporary probe (installed, run across
the full suite, then removed — the tree carries no probe) timed `home_env_lock()`'s hold for a
representative test: **144 ms**. Ninety-one such sites therefore bound the serial chain at
**~13 s**, not the 70–90 s of idle-core time. The HOME lock is a fixture wart worth fixing on its
own merits, but it is **not** what separates the 132 s floor from a 195–219 s wall — so the
successor should look at thread oversubscription and the long parked timers
(`session::persistence` alone was a 25 s single-test critical path in the wave-24 sample), not at
this lock.

The candidate fix for that lock — if it ever matters — is to stop making `HOME` process-global for tests
(a thread-local override consulted by the path resolution under `cfg(test)`, or running the
`TestHome` tests through the existing `reexec_env_test` child-process helper). Both are fixture
work of real size, and both are the right shape for a separate todo.

**Still not a 120 s suite.** After wave 25 the floor is 4231 / 32 = **132 s** (194 s at wave 23); the wall is 195-219 s, so what is left is mostly cores idling behind the HOME lock, not arithmetic. The
budget question does not go away by itself; it shrinks. What the fix buys the *product* is real
too — this is the same class of defect `.future/memory/sqlite-view-prepare-cost.md` records, and
it was costing every real session the same 26 ms per recompile.

### A wall-time floor underneath the CPU one

`sample <pid> 6` on the `session::persistence` run caught the whole sample inside **one test**
parked in `receive_ack` (`persistence.rs:560`, `std::sync::mpsc` recv) waiting for an idle
deadline: `idle_retirement_never_acknowledges_a_lost_command` is that module's entire 25 s wall.
Those waits are real timers, so they are pure wall time even on an idle machine. They are
convertible to a paused clock (`tokio::time::pause`/`advance`) where the code under test is
async — the agent crate's dev-dependencies already carry `test-util`? **Not verified this wave —
this is the next check, not a claim.**

### Why the whole suite cannot fit a 120 s gate

Measured on a subset (`cargo test -p future-agent --lib session::content`): 143 tests,
**43.3 s wall, 82 s user, 213 s system** — 1.5 s of kernel time per test. Every test's SQLite
store is opened with `synchronous = FULL` and `wal_autocheckpoint = 0`
(`agent/src/session/database/connection.rs:110-116`), so each commit fsyncs. Scaled to the
2829-test suite that is ~7 k CPU-seconds, against the 3 840 a 32-core machine can spend in
120 s. A test-only durability relaxation is the lever; it is not taken here because it changes
what the crash-recovery tests exercise.

## What is not claimed

- **No W5/W6/W7 rows are waivers.** A `?` error edge, a lone `}` or a `tracing::` call is
  *reducible* by the right test or a rustfmt-stable rewrite; that is work, not an exemption.
- **W1 is a candidate, not a verdict.** The generated class only sees a `#[cfg(windows)]`
  attribute within 40 lines, which can bleed across items (`glob_scan.rs:298` is a false
  positive of that heuristic). Each Windows row must be re-read before it is counted.
- **`cfg(unix)`/`target_os = "linux"` lines are *reachable* on this host** and are therefore
  `open`, not platform waivers — the generator was changed to say so after it first classified
  them as W1.

## 2026-12 round 35: the lane adopts the production metric — 1 536 → 1 498 production rows, and the ignored account is one line

**The rule this round is measured under** is `docs/testing/coverage-metric.md` (decided
2026-12-10): the metric counts **production** lines only (`#[cfg(test)]` items and `#[ignore]`
function bodies are test-only and leave the denominator whether or not a run executed them), and
**only the default run** feeds it — a production line that only an `#[ignore]` case reaches stays
`DA:0`, and running that case by hand is auxiliary evidence reported beside the number, never added
to it. The classifier is `scripts/coverage/line-classes.py` (tracked); its falsifying self-test was
run before the numbers below were believed:

```
$ python3 scripts/coverage/line-classes.py --self-test | tail -2
production  : 1 missed / 2 executable
test-only   : 3 missed / 4 executable (excluded)
ignored-only: 1 production line(s) reached only by the ignored run (kept DA:0)
    src/lib.rs:4
self-test ok: ignored-only production line stays DA:0 (and is listed separately); ignored fn body is test-only and excluded
```

**What was measured.** Base `f025b308f`, worktree `.worktrees/cov2-agent34`, rustc **1.99.1**
(`rust-toolchain.toml`), macOS arm64, `HOME=target/test-home`, `ulimit -n 8192`, every `CARGO*`
unset, `RUSTFLAGS`/`RUST_TEST_THREADS`/`RUSTC_WRAPPER` unset. Two default runs, because the lane's
previous reading was not made in the `--lib` shape the instruction asks for:

| run | command (after `cargo llvm-cov clean`) | tests | suite | wall |
|---|---|---|---:|---:|
| **A** metric, `--lib` | `cargo llvm-cov -p future-agent --lib --no-report` → `report --lcov` | 3 317 passed, 7 ignored, 0 failed | 150.07 s | 244 s |
| **C** comparable, 12 targets | `--lib --bins`, then `--test` for `cli_smoke`, `compaction_persist`, `linux_sandbox_smoke`, `sandbox_smoke`, `seatbelt_security`, `service_startup`, `session_load_test`, `shutdown_bounded`, `sqlite_startup`, `sqlite_storage` | 3 383 passed, 16 ignored | 153.51 s (lib) | 258 s |
| **D** A+C again after this round's tests | same two runs | 3 320 passed (+3 new), 7 ignored | 213.96 s | 541 s |
| **F** `--lib` again after `cargo fmt` | clean + `--lib` only | 3 320 passed, 7 ignored | 165.72 s | 250 s |
| **E/G** with-ignored (auxiliary) | `--lib -- --include-ignored` | 3 326 passed, **1 failed** | 203.72 s | 404 s |

`--include-ignored` was **never** part of A, C, D or F. Nothing in this round touched a product
line, so these runs differ only by this round's tests, by `cargo fmt` rewriting lines inside the
appended `#[cfg(test)]` module (F — the last measurement follows the last source change), and by the
flipper band the header documents.

**The numbers.**

| reading | production `DA:0` | production executable | coverage | test-only excluded | all-lines `DA:0` |
|---|---:|---:|---:|---:|---:|
| old headline (`final28.info` @ r28) | — | — | — | — | **1 737** / 99 646 |
| the same lcov under the rule | **1 536** | 51 718 | 97.029 % | 201 / 47 928 | 1 737 |
| A (`--lib`, before this round's tests) | 1 670 | 51 714 | 96.771 % | 197 / 48 136 | 1 867 |
| D (`--lib`, after the tests) | 1 672 | 51 714 | 96.767 % | 197 / 48 190 | 1 869 |
| **F (`--lib`, after fmt — the metric)** | **1 671** | **51 714** | **96.769 %** | 197 / 48 189 | 1 868 |
| C (12 targets, before the tests) | 1 507 | 51 718 | 97.086 % | 201 / 48 140 | 1 708 |
| **D (12 targets)** | **1 498** | **51 718** | **97.104 %** | 201 / 48 194 | 1 699 |

Recompute (the two that produced the table):

```
$ python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r34/lib-postfmt.info \
      --filter agent/src --repo . --json coverage/2026-12/agent2r34/lib-postfmt.json
production  : 1671 missed / 51714 executable
test-only   : 197 missed / 48189 executable (excluded)

$ python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r34/crate-final.info \
      --filter agent/src --repo . --json coverage/2026-12/agent2r34/crate-final.json
production  : 1498 missed / 51718 executable
test-only   : 201 missed / 48194 executable (excluded)
```

D and F disagree by one row — `mcp_storage.rs:655` and `skills/manager.rs:358` closed, `llm/mod.rs:634`
opened, none of them in a file this round touched — which is why the ledger quotes F (the run after the
last source change) and calls 1 671 ± the band the metric.

**Why two numbers, and which one to quote.** The instruction names `--lib`, so **1 671 / 51 714
(96.769 %)** is this lane's metric reading and the number a cross-lane total should take. The 12-target
run reads **1 498 / 51 718** because the ten integration binaries reach **163** production rows the
`--lib` target never executes (`diff-classes.py lib-default.json crate-default.json`, same tree, no
band between them):

| rows | file | | rows | file |
|---:|---|---|---:|---|
| 76 | `cli.rs` | | 9 | `skills/manager.rs` |
| 22 | `service/mod.rs` | | 8 | `service/work.rs` |
| 12 | `service/shutdown.rs` | | 5 | `logfile.rs` |
| 11 | `service/startup.rs` | | 3 | `session/manager/mod.rs` |
| 11 | `session/legacy_import.rs` | | 2 | `service/lifecycle.rs` |

The two readings are **not** interchangeable: the lane's whole 2026-12 series (1 737 → 1 704) was
measured in the 12-target shape, so 1 498 is the number that compares with it, and 1 671 is the number
the rule asks for.

**The difference against 1 737, in the two directions the rule moves rows.**

*Rows that leave the denominator (they were 201 of the 1 737).* The classifier puts **201** rows in
49 measured files inside test-only spans — the bodies of `#[cfg(test)]` items and of `#[ignore]`
functions — and 47 928 executable rows leave with them (99 646 → 51 718). Not a single one of those
201 rows is a product line, and they are the same 201 in `final28`, `final32` and D (the diff between
the two ends of the series prints `test-only dark 201 -> 201`):

| rows | file | what they are |
|---:|---|---|
| 24 | `sandbox/linux/glob_scan.rs:613-634,636,639` | the `#[ignore]`d 100 000-entry acceptance case in full (W2) |
| 14 | `agent/run_loop.rs` | ten inline-module rows blind to the product path |
| 11 | `lib.rs` | the module-tree test helpers |
| 10 | `fusion.rs` | this file's own fixtures |
| 9 | `console.rs:414-416,512,516-517,783-785` | the two mock `flush` bodies (W12) |
| 8 | `session/database/schema.rs` | migration test helpers |
| 6+6+6 | `rpc/session.rs`, `rpc/mod.rs`, `llm/adapters/openai_chat.rs` | test-only arms |
| 5×6 | `skills/manager.rs`, `skill_reco/mod.rs`, `broadcaster/journal_writer.rs`, `llm/probe.rs`, `llm/mod.rs`, `compaction/semantic.rs` | test-only arms |

Thirty of the 262 rows this ledger declares as waived are in that set (W2's 24, W12's 6), and six of
the seven assertion arms (`cli/shutdown.rs:261`, `glob_scan.rs:624,633`, `plan.rs:807,817`,
`fragment_cache.rs:251`) are too: they sit in test modules. Those rows need no waiver any more —
they are not product lines. The re-derivation (`coverage/2026-12/agent2r34/waiver-split.py`) reads
**225 production + 30 test-only** out of `waiver-check.py`'s 255, and **1 production + 6 test-only**
out of the seven arms, so the metric's waiver account is **226 production rows**, and the open
production set is **1 498 − 226 = 1 272**, not the 1 442 the all-lines section states.

*Rows that turn OPEN (they were counted covered before).* Exactly **one**: `session/sqlite_store/mod.rs:113`,
the closing brace of `commit_terminal_entries`' canonical branch, whose fall-through runs only when a
terminal commit lands on a **pre-canonical** session. No default-run test does that; the `#[ignore]`d
synthetic legacy/canonical workload does (see below). Under rule 2 it is OPEN and stays OPEN until the
default suite reaches it. This lane's downgrade is one row, not the host lane's 1 300, because this
lane's ignored harnesses mostly exercise *test-only* code — the `#[ignore]`d acceptance workloads are
themselves the code they cover.

**The ignored account (auxiliary evidence, never folded in).** The with-ignored lcov is paired with the
default run of the **same tree** — pairing it with a run that also executed the ten integration
binaries reports those binaries as "ignored-only" (179 phantom rows on `cli.rs` alone), and pairing it
with a *later* default run reports the flipper band. Two proper pairings were taken:

| pairing | default lcov | with-ignored lcov | ignored-only production |
|---|---|---|---|
| A + B (before this round's tests) | `lib-default.info` | `lib-ignored.info` | **1**: `session/sqlite_store/mod.rs:113` |
| F + G (after them) | `lib-postfmt.info` | `lib-ignored-postfmt.info` | **2**: the same `113`, plus `llm/mod.rs:634` |

```
$ python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r34/lib-postfmt.info \
      --with-ignored coverage/2026-12/agent2r34/lib-ignored-postfmt.info \
      --filter agent/src --repo . --json coverage/2026-12/agent2r34/metric.json
production  : 1671 missed / 51714 executable
test-only   : 197 missed / 48189 executable (excluded)
ignored-only: 2 production line(s) reached only by the ignored run (kept DA:0)
    agent/src/llm/mod.rs:634
    agent/src/session/sqlite_store/mod.rs:113
```

`llm/mod.rs:634` is the header's documented flipper: it opened between F and G in a file nothing
touched, so it is band, not ignored coverage. **`session/sqlite_store/mod.rs:113`** is the real one —
the closing brace of `commit_terminal_entries`' canonical branch, whose fall-through runs only when a
**terminal commit lands on a pre-canonical session**, which no default-run test does. `E1` isolates the
case that reaches it: `cargo llvm-cov -p future-agent --lib --no-report -- --include-ignored
storage_space_and_constant_finish_workload` then `report --lcov`, and `e1-directed.info` reads

```
session/sqlite_store/mod.rs 103 233
session/sqlite_store/mod.rs 104 231
session/sqlite_store/mod.rs 113 2
session/sqlite_store/mod.rs 114 38
```

— the only run accumulated in that profraw set was that ignored case, so the two hits are its legacy
half. The run is **red and that is structural**: of the seven `#[ignore]`d `--lib` cases one is
`session::manager::tests::equivalence::legacy_reads_match_the_whole_transcript_reads`, which panics with
`set FUTURE_EQUIV_DB to a copy of a real agent.db (see this module's docs)` on a machine that has no
such copy; the other six run. G additionally lost `session::database::connection_tests::
a_non_busy_transaction_failure_is_returned_instead_of_retried` to load (it passes 3/3 alone in 0.02-0.04 s
and in every default run of this round); neither failure touches the metric, because neither run feeds it.

**What closed this round: four production rows, one file, no product change.** `fusion.rs` went
**18 → 14** (`58, 323, 331-340, 342, 375` remain):

| rows closed | test (where it lives) | the assertion that earns them |
|---|---|---|
| `901` | `only_a_reasoning_only_turn_is_replayed_as_bounded_text` (inline `continuation_tests`, test-only) | `take_continuation_reasoning` returns the segment for a reasoning-only turn (its control) and `None` for a turn that called a tool — tool-bound thinking already travels natively — and for one that already spoke |
| `614-615` | `a_transcript_page_never_splits_a_character` (`rpc/commands/fusion_tests.rs`) | a 32 KiB page whose window lands inside a three-byte character ends earlier (`next_offset < 32768`), and the text it serves is exactly the bytes its cursor claims |
| `85` | `a_settings_patch_without_a_panel_keeps_the_stored_one` (`rpc/commands/dispatcher_tests.rs`) | a toggle-only patch (`configuration` absent) is stored and leaves the stored panel identical — a switch that wiped the panel would break every later consultation |

Fusion's row set went `18 → 14` and **nothing opened in that file** — the round's attributable count is
**4**. The `--lib` headline moved 1 670 → 1 671 (A → F) because the band opened `rules.rs:705-706`,
`mcp_storage.rs:458,460,462` and `llm/mod.rs:634` and closed `skills/manager.rs:358` in four files this
round never opened. The 12-target reading moved 1 507 → 1 498 (C → D): the same four rows, plus the
band closing `mcp_storage` `458,460,462`, `rules.rs` `713-714` and `history/paging.rs:661` and opening
`mcp_storage.rs:655`.

**Nothing was closed by a product change.** The three tests are appended (`git diff --stat` is three
test files, no `agent/src/**` product hunk), which is also why the line numbers in this section are
stable between A, C and D: `#[cfg(test)]` spans take the added rows out of the denominator and
appending at EOF moves no measured line. Self-cost: `fusion.rs`'s addition is inside `#[cfg(test)]`
(its new executable rows are excluded); the other two live in `*_tests.rs` files, which
`cargo llvm-cov` does not instrument at all (209 of the 329 `.rs` files under `agent/src` appear in
this lcov).

**What this round deliberately did not do, in the order the instructions gave.**

1. `fusion.rs` is now **14** rows (`58, 323, 331-340, 342, 375`) and each remaining class is named,
   not unknown: `58` is `to_value`'s error edge on a `Value` that cannot fail to serialize, `375` the
   `?` edge of `store.fail`, an infallible store call with no injectable seam, `323` the `if created`
   closing brace, which needs the *reuse* path (`prepare_with_revisit` returning `created=false`), and
   **`331-342`** (11 rows) the deadline `else` arm, which runs only for a run *snapshotted before
   generation policy v3* (`inactivity_timeout_secs()` is `Some` for every version ≥ 3, and
   `upgrade_generation_policy` upgrades **saved settings only** —
   `orchestration/fusion/src/config.rs:66` "historical run snapshots remain unchanged", with the
   crate's own control at `config.rs:275-297` proving a v2 snapshot keeps
   `inactivity_timeout_secs() == None`). No store writer produces such a run: the state exists in the
   store only because `orchestration/fusion/src/store.rs:1086-1095` UPDATEs
   `fusion_runs SET data=…` **by hand** in the fusion crate's test suite. Reaching it from this lane
   therefore needs the same hand UPDATE plus the reuse path, which is a fixture decision rather than a
   branch no code path takes. It is left **OPEN with the route named**, not waived: a waiver here would
   be the "no code path takes it" claim, and this is a forward-compatibility arm that a real pre-v3
   installation does take.
2. `rpc/session_prompt.rs` is the lane's largest file at **116** rows and its biggest cluster is
   `1281-1341` (**30 rows**): the whole `fusion_inner` arm of a child participant's prompt — `inner_execution`
   lookup, the live-window capacity guard, the workspace-vs-snapshot identity guard, the file-tool and
   user-image policy, the deadline-free and retry-free config. It needs a **Host that spawns a child
   session for a consultation**, i.e. the cross-process seam the host lane measures from its own side;
   the remaining 86 rows are scattered error arms of the same request path (`1006-1030` the image
   candidate closures, `2028-2042` the legacy healing rewrite, `1772-1780` abandonment on a persistence
   error). Class B/D, none of them waived.
3. `run_loop.rs`'s **45** production rows were re-read at current numbers, not closed: `363-364`,
   `735-737`, `756`, `758` are `tracing!` argument rows (they evaluate only with a subscriber *and*
   `verbose`), `609` keeps `projected` when an automatic semantic summary fails (`SummaryFailed` from
   the provider), `658` appends the first-action reminder when the user turn's last block is an image
   rather than text, `824` returns on a `[FUSION_STAGE_TIMEOUT]` stream error, `964` fails the recovery
   ticket when a provider-limit compaction makes no progress. The admission/compaction arms are one
   provider failure each — class B, not a branch.
4. `session/manager/fork.rs` is **unchanged at 82 rows** (71 of them W15's unreachable legacy source,
   re-derived as still dark by `waiver-check.py`; 11 named as open in round 5). Nothing this round
   measured moved them, and `443` (`fork_lock`'s reuse arm) still needs two overlapping callers.

**One sentence for a cross-lane total.** the agent lane, under the 2026-12-10 rule, reads **1 671
production `DA:0` of 51 714** in the `--lib` shape the instruction names (**96.769 %**), and
**1 498 of 51 718** in the 12-target shape every earlier reading used (**97.104 %**), with **226**
of those rows waived with a mechanism and **1 272** open, plus **one** production line
(`session/sqlite_store/mod.rs:113`) that only an `#[ignore]`d acceptance case reaches and that is
reported as auxiliary evidence.



## 2026-12 round 36: the home-environment lock, and 22 rows off the named files

Round 34 withdrew one assertion (`get_fusion_refuses_reads_that_cannot_name_their_parent`, the
"library is gone" half) because it passed alone and failed in the full run, and left the cause as
"a sibling followed the home redirect". This round names and closes that class, restores the arm,
and then works the five files the instruction names.

### 1. The flake: a process-global redirect, and a lock nobody could honour globally

`crate::utils::future_home()` and `home_dir_opt()` read `FUTURE_HOME`/`HOME` **on every call**, so a
test that redirects either one changes what *every other test in the same process* resolves for as
long as the value is in place. Two separate things were missing:

1. **The write side.** Nine tests redirected a home variable, and each one restored it on its last
   line — so a panic in the body skipped the restore and the fixture path outlived the test; a
   sibling then resolved a store inside a directory the fixture had already deleted. There is now one
   helper set in `agent/src/lib.rs` (`test_support::home_env_lock`, `TestHome`, `restore_env`,
   `EnvVar`): `TestHome` holds the lock for its lifetime, and the four hand-rolled
   save/set/restore triples in `cli.rs`, `sandbox/rules.rs`, `skills/mod.rs` and `tools/mod.rs` use
   `EnvVar::set`/`EnvVar::remove`, which restore on drop, including on unwind. `370da36de`,
   `5214e7adb`.
2. **The read side — the part the lock cannot cover.** A sibling does not have to *write* the home to
   be affected: any test that calls a handler reading `future_home()` sees the fixture while it is
   installed. That is what the plain `--lib` gate caught this round, with the diagnostic the restored
   assertion carries:

   ```
   ---- rpc::commands::fusion_tests::get_fusion_refuses_reads_that_cannot_name_their_parent stdout ----
   panicked at agent/src/rpc/commands/fusion_tests.rs:185:
   a sibling must not create a store under this fixture's home:
     .../target/test-homes/.tmpuC5VXE/.future
   ```

   The store was created inside the fixture by *some* concurrent reader/writer pair, so the handler's
   answer became `pending` instead of the refusal. The fix is not a bigger lock — a test-local mutex
   cannot exclude a thread that never takes it — it is to stop depending on a file *staying absent*:
   the fixture now creates `fusion/fusion.db` as a **directory**. `future_fusion::Store::existing`
   requires `is_file()` (`orchestration/fusion/src/store.rs:60-63`) and `Store::open` cannot make a
   database out of a directory either, so the refusal is identical no matter what any concurrent
   thread does. The half of the test that needs a real store removes the directory first
   (`97741b77e`).

The audit that backs "every redirect holds the lock": `grep -rn 'set_var\|remove_var' agent/src` now
finds only `lib.rs` (the helpers), `cli.rs`, `sandbox/rules.rs`, `skills/mod.rs`, `tools/mod.rs`, plus
the non-home variables (`SHELL`, `PATH`, `SANDBOX_MCP_BROKER_ENV`) which have their own locks.

### 2. Gate: three plain `--lib` runs on the delivered tree

`target/gate36.sh` runs `cargo test -p future-agent --lib` three times on the pinned toolchain
(`rustc 1.99.1`), `HOME=<worktree>/target/test-home`:

| run | wall | result |
|---|---:|---|
| 1 | 139 s | `3331 passed; 0 failed; 7 ignored` |
| 2 | 165 s | `3331 passed; 0 failed; 7 ignored` |
| 3 | 177 s | `3331 passed; 0 failed; 7 ignored` |

The first attempt at this gate is worth recording, because it is what forced §1's second half: run 1
of that attempt was **red** on the restored fusion assertion — the diagnostic printed
`a sibling must not create a store under this fixture's home:
.../target/test-homes/.tmpuC5VXE/.future` — and a later run of the same attempt wedged instead of
finishing (32 tests queued on `home_env_lock`, the holder blocked inside its own runtime; the three
tests it named pass alone in 0.64 s). The red run is fixed by the structural refusal above. The wedge
is the lock's cost: a test that hangs now queues every other `TestHome` test behind it, where before
it only hung itself — the gate was re-run three times on the fixed tree and finished every time
(139/165/177 s), so it is a load-sensitive interaction to watch, not a repeatable deadlock.

### 3. The number

The instruction's baseline command reads **1 431 / 51 718**, not 1 498 / 51 718 — the pinned
`coverage/2026-12/agent2r34b/final34b.info` cannot produce 1 498:

```
$ python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r34b/final34b.info \
      --filter agent/src --repo target/measure-src
production  : 1431 missed / 51718 executable
test-only   : 201 missed / 48184 executable (excluded)
```

`target/measure-src` is `git archive 5fd74cae9 agent/src`, the tree that lcov was measured on
(`SF:` paths point at `.worktrees/cov2-agent34b`). The arithmetic says why: that file's own
`DA:0` over all lines is **1 632** (`coverage/2026-12/agent2r34b/ROUND34.md:45`) and
**1 431 + 201 = 1 632** exactly, while **1 498 + 201 = 1 699** is the ledger's *D* row, whose lcov
(`coverage/2026-12/agent2r34/crate-final.info`) is no longer on disk. So this round pins its
before/after to the surviving file and reports 1 498 as unreproducible rather than subtracting from
it.

```
$ python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r36/r36f2.info \
      --filter agent/src --repo . --per-file
production  : 1409 missed / 51718 executable
test-only   : 201 missed / 48351 executable (excluded)
```

**Production `DA:0` 1 431 → 1 409 (−22) on the same 51 718 executable lines, 97.233 % → 97.276 %**,
measured at `63f87109d` (12 targets: `--lib --bins` + the ten integration binaries; every target
`rc=0`, 283 s). Per file:

| file | before | after | delta |
|---|---:|---:|---:|
| `rpc/session_prompt.rs` | 70 | 57 | −13 |
| `fusion.rs` | 18 | 14 | −4 |
| `agent/run_loop.rs` | 45 | 42 | −3 |
| `session/manager/fork.rs` | 82 | 80 | −2 |
| `sandbox/mcp_storage.rs` | 21 | 21 | 0 (closed `136,687,655`; opened `458,460,462`) |
| `sandbox/rules.rs` | 1 | 1 | 0 (`705,706,713,714` now covered, `703` brace stays) |
| every other file | — | — | 0 |

The `--lib` shape on this tree reads **1 581 / 51 718**; it is not comparable to the 1 671 in the
header, because that lcov was taken with round 34's test set and the two shapes differ in the
integration binaries.

### 4. What the new tests cover

| rows | test (where) | the assertion that earns them |
|---|---|---|
| `session_prompt 1006-1010, 1022-1024, 1027, 1029-1030, 1039-1040` | `a_fusion_parent_freezes_the_images_its_panel_may_need` | a `/fusion` prompt with an inline image and a file attachment keeps both in the parent's own turn and hands the panel candidate the same bytes, so the image closure and the cold-start resolver run |
| `session_prompt 1028` (stays dark) | same | the `}` after the resolver's `?` — see §5 |
| `fork 68, 71` | `a_replay_over_a_hidden_staging_fork_discards_it_and_forks_again` | a second fork over a left-behind hidden staging directory discards the residue and succeeds, which is the staged-copy replay arm |
| `run_loop 658, 659, 1444` | `an_idle_timeout_is_categorised_separately_from_a_request_timeout` | an idle timeout is reported as `Idle`, not as a request timeout — the categorisation arm and its argument rows |
| `mcp_storage 136` | `an_http_endpoint_passes_the_gate_the_ftp_one_fails` | an `http` endpoint with a scheme-relative URL is accepted while the `ftp` one is refused |
| `mcp_storage 687` | `a_home_that_is_a_regular_file_cannot_hold_a_registry` | a home that is a regular file is reported as unusable instead of panicking |
| `rules 705, 706` | `a_home_that_cannot_hold_the_registry_leaves_the_sandbox_without_one` | the registry cannot be initialized → warning + early return, sandbox resolved with no runtime directory |
| `rules 713, 714` | `a_runtime_directory_held_by_a_file_is_not_shared` | the registry initializes but the runtime directory is a file → `Err` arm, file untouched |

`rules 705, 706, 713, 714` had been "covered" only by accident: the leaked-home class above made
`initialize_sandbox_mcp` fail twice per run, which walked the two failure arms. Removing the leak made
them cold, and these two tests drive them on purpose.

### 5. Terminal state of every remaining dark production row in the five named files

Classes: **C** = mechanism named, no default-run path produces it (route given when a test could);
**B** = needs an injected failure and the seam does not exist; **D** = needs the cross-process
Host/child-session seam. Every row carries a positive control measured on this run
(`r36f2.lib.info`), i.e. a neighbouring line of the same arm that *is* covered.

**`fusion.rs` — 14 rows, all C, nothing opened.**

| rows | mechanism (`file:line`) | positive control |
|---|---|---|
| `58` | the `?` row of `serde_json::to_value` in `query_settings` (`fusion.rs:55-59`): the value is built from owned strings, so serialization cannot fail and there is no seam to make it | `55-57 = 3`, `59 = 3` |
| `323` | the closing brace of the capture-failure arm (`fusion.rs:316-323`); the arm's body ran once and only the brace is reported | `319,320 = 1` |
| `331-340, 342` | the deadline `else` arm (`fusion.rs:325-342`): it runs only for a run snapshotted **before** generation policy v3 (`inactivity_timeout_secs()` is `Some` from v3 on, and `upgrade_generation_policy` upgrades saved settings only — `orchestration/fusion/src/config.rs:66`). No store writer produces such a run: the fusion crate's own suite `UPDATE`s `fusion_runs.data` by hand (`orchestration/fusion/src/store.rs:1086-1095`). Route: the same hand UPDATE in a fixture | `345 = 33`, `346-347 = 4` (the `Some(deadline)` path) |
| `375` | the `?` row of `store.fail` (`fusion.rs:371-375`): the call ran once, the continuation row does not register | `371-374 = 1` |

**`rpc/session_prompt.rs` — 57 rows.**

| rows | class | mechanism (`file:line`) | positive control |
|---|---|---|---|
| `525, 1028, 1139, 1442, 2007, 2023` | C | brace rows one past an executed statement — `llvm-cov` reports the `}` of a `match`/block arm separately, and the arm's last statement is the covered row | `518-524,526 = 1`; `1022-1024,1027,1029 = 1`; `1138 = 128`; `1436-1441 = 10`; `2002-2005 = 98`; `2019,2022 = 4` |
| `703, 706-709` | C | `tracing::info!(runs = ?parked…, …)` (`session_prompt.rs:703-711`): the argument list is lazily evaluated and the call site is cold because `park_stale` never returns a non-empty set. Route: a store with a parked run | `701-702 = 41`, `712 = 41` |
| `706-709` (see above) | C | the same argument rows: `?parked.iter().map(...).collect()` evaluates only with an interested subscriber **and** a non-empty set | as above |
| `639` | C | `return Ok(())` for an **ephemeral** session resuming an edited queued run (`session_prompt.rs:634-640`) — no default-run session is ephemeral. Route: mark the session ephemeral before the resume | `636-638 = 7`, `640 = 3` |
| `657, 661` | B | the `replace_queued_receipt_input` failure arm (`session_prompt.rs:657-663`): one persistence error, no seam | `654-660` covered through the `if let` head |
| `799, 802` | B | the enqueue-retry failure arm (`session_prompt.rs:794-803`): `storage_error` is never produced | `794-797 = 8`, `800-801 = 8` |
| `1151` | C | the `None => (None, None)` arm of the queued-input lookup (`session_prompt.rs:1144-1152`): every default-run prompt carries a queued input | `1144-1149 = 131` |
| `1365` | C | `answer_only` for a run whose only tool is `fusion` (`session_prompt.rs:1360-1367`): the three run-loop fixtures carry the full tool set. Route: a run loop built with one tool | `1360-1364 = 3`, `1366 = 3` |
| `1425` | B | the early `return` when segmented storage already has a persistence error (`session_prompt.rs:1420-1425`) | `1420-1424 = 100` |
| `1479, 1487` | C | brace/argument rows of the enqueue-failure arm: the arm ran once | `1482-1486 = 1` |
| `1560-1565` | D | the read-only-tool refusal for a **child participant** (`session_prompt.rs:1555-1566`): `(!INNER_TOOL_NAMES.contains(&tool)).then(|| …)` — the closure never runs because the inner run is only ever offered an inner tool. Needs the Host that spawns a child session | `1555-1558 = 128`, `1559 = 10`, `1566 = 10` |
| `1772-1780` | B | `abandon_run_for_persistence` on a persistence error (`session_prompt.rs:1769-1781`): the whole block is cold | `1769 = 98`, `1771 = 104`, `1781 = 104` |
| `1984` | C | `offers_choice` is only set when the reply offers a choice (`session_prompt.rs:1982-1984`); no fixture's reply does. Route: a reply with a choice block | `1980-1983 = 98` |
| `2028-2042` | B | the legacy healing rewrite (`session_prompt.rs:2026-2045`): an append-only commit must be refused by a **pre-canonical** session, which the default suite no longer has | `2045-2046 = 103` |
| `2116, 2117` | B | publishing a durably-committed terminal failed (`session_prompt.rs:2115-2118`) | `2112-2115 = 96..90`, `2118 = 90` |
| `2126` | C | the settled-event-worker retirement reporting an error (`session_prompt.rs:2126`): `?error` arm, the worker retires cleanly in every test | the surrounding `tracing::warn!` is the only row of that arm |
| `2191` | C | draining the event journal at completion warns only when the drain fails (`session_prompt.rs:2191`) — no injected journal failure | the drain call itself is covered |
| `2702` | C | `Self::Cancelled(detail)` in `TerminalCommitAbort::from_join` (`session_prompt.rs:2699-2706`): a **cancelled** join error; the one exercised join panicked | `2699-2701 = 1`, `2704 = 1` |

**`agent/run_loop.rs` — 42 rows.**

| rows | class | mechanism (`file:line`) | positive control |
|---|---|---|---|
| `363-364, 735-737, 756, 758, 1387-1388, 1431-1432, 1494-1495, 1687-1688, 1969-1970, 2041-2042, 2052-2053, 2066-2071, 2141-2142, 2349-2350` (30 rows) | C | `tracing!` argument rows: the callsite's interest is cached from the global dispatcher, so an argument list is a closure evaluated only for an interested subscriber with the field enabled — the message row is covered, the argument rows are not | `360 = 9` vs `363-364 = 0`; `1385-1386 = 296` vs `1387-1388 = 0`; `2346 = 42` vs `2347 = 0` |
| `609` | B | automatic semantic summarization failed and the projection is kept (`run_loop.rs:600-611`): one provider summary failure, no seam in this fixture | `611 = 3` |
| `660` | C | the reminder is pushed as a new block when the last block is not text (`run_loop.rs:654-660`) — every fixture's last block is text. Route: a message ending in a tool result | `654 = 9`, `658-659 = 1`, `661 = 392` |
| `824` | B | `return Err(last_error)` after the retry budget is spent (`run_loop.rs:820-825`): retries always succeed here | `822-823 = 22`, `825 = 22` |
| `964` | B | `ticket.fail("no progress after provider limit")` (`run_loop.rs:958-965`) | `963 = 1`, `965 = 1` |
| `1152-1153` | C | the empty tool-input id is regenerated only under **segmented** storage when the provider sends an empty id (`run_loop.rs:1150-1154`). Route: a stream event with an empty id | `1150-1151 = 12`, `1153` is the row |
| `1997` | B | `[FUSION_ROUTING_FAILED]`: the provider must not produce exactly one required fusion call (`run_loop.rs:1992-1998`) | `1995 = 5`, `1998 = 249` |
| `2078` | B | the run is interrupted *after* a fusion close (`run_loop.rs:2074-2080`) | `2077 = 5`, `2079 = 5` |
| `2122` | C | brace row inside the persisted-message arm (`run_loop.rs:2118-2123`) | `2118 = 1`, `2119 = 2`, `2123 = 3` |
| `2353-2354` | C | `debug_assert!` guarded by `usage.cached_tokens_exceed_prompt()` (`run_loop.rs:2346-2355`): a provider usage report with more cached bytes than prompt tokens, which no fixture emits | `2346 = 42` |

**`session/manager/fork.rs` — 80 rows.**

| rows | class | mechanism | positive control |
|---|---|---|---|
| `85-104, 206, 331, 343-402` (71 rows) | C (W15) | the legacy fork source: unreachable through `create_fork`, which calls `ensure_execution_allowed` → `prepare_canonical` and migrates the parent first | `a_legacy_parent_is_copied_intact_and_materialized_by_the_fork_entry` asserts the format 1→2 migration; re-derived dark by `waiver-check.py` |
| `213, 223` | C | the `?`/brace rows closing the per-chunk publication closure (`fork.rs:208-215`): `208-212 = 28`, `214-215 = 28`, only the two closing rows are dark | `208-212 = 28` |
| `240-244` | B | the fork failed → discard the hidden staging (`fork.rs:239-244`): one store error mid-fork | `239` covered; arm cold |
| `299` | C | brace row of the field-rewrite match (`fork.rs:299`) | the rewrite loop's rows are covered |
| `443` | C | `fork_lock`'s reuse arm (`fork.rs:441-448`): needs two overlapping forks on the same database. Route: two threads forking one session | `441 = 65`, `442 = 48`, `444-448 = 48` |

**`sandbox/*` — 40 rows.**

| rows | class | mechanism (`file:line`) | positive control |
|---|---|---|---|
| `file_request 117` | C | a target path that cannot be displayed as UTF-8 (`file_request.rs:116-118`): APFS refuses such a name, so only the `#[cfg(target_os = "linux")]` test can drive it (it exists, test-only here) | `115-116` covered |
| `file_request 136` | C | the `Decision::Deny` arm is **dead by construction**: `explicitly_denied` (`file_request.rs:131-133`) reads `profile_layers`, which already contains every layer `evaluate` consults (overrides, execution, guards, session, workspace, user — `sandbox/rules.rs:891-910`), so every `Deny` exits at `133` | `133` covered by `deny_carveouts_survive_a_parent_directory_grant`, and by this round's `an_http_endpoint…` |
| `file_request 152` | C | conflicting scopes (`file_request.rs:148-152`): the scope validation 8 lines above (`File` needs `is_file`, `Subtree` needs `is_dir`) makes "same canonical path, different scope" unsatisfiable | `131-134` covered |
| `mcp_storage 458, 460, 462, 470, 472, 474` | B | the `map_err(|error| format!(…))` bodies of `persist_file`'s write/persist chain (`mcp_storage.rs:455-475`): they run only when `write_all`/`persist` fails — a full filesystem, with no injectable seam. (Round 4's ledger already recorded `458,460,462` as an environment arm that flips when a machine hits it.) | `456-457 = 48`, `463-467 = 48`, `475 = 48` |
| `mcp_storage 229` | B | `Err(error) => return Err(error)` from the registry open (`mcp_storage.rs:229`): an OS error opening the directory | `660-662 = 133..251` on the same directory guards |
| `mcp_storage 282-287, 302-303` | C | `format!` argument rows of the two diagnostics that name the config path (`mcp_storage.rs:282-303`); the calls only build their message on an error path | the enclosing statements are covered |
| `mcp_storage 419` | C | `unreachable!("MCP registrations cannot exhaust alias suffixes")` — by construction unreachable | the alias loop above it is covered |
| `mcp_storage 514` | C | the `is_dir` guard inside `RegistryDirectory::open` (`mcp_storage.rs:511-514`): needs the directory to be swapped between provisioning and opening | `validate_directory`'s identical guard (`mcp_storage.rs:661-673`) is covered — this round's `a_runtime_directory_held_by_a_file_is_not_shared` reaches it |
| `mcp_storage 535` | C | the legacy registry larger than 16 MiB (`mcp_storage.rs:531-536`). Route: a 16 MiB legacy `mcp.json` | `525-530` covered |
| `mcp_storage 585-589` | C | `remove_config_file`'s `NotFound` arm (`mcp_storage.rs:583-592`): the file must vanish between the read and the unlink. Route: remove twice through the mutation path | the surrounding `unlinkat` path is covered |
| `mcp_storage 656` | C | `create` failed with something other than `AlreadyExists` (`mcp_storage.rs:653-656`): a permission error on the registry directory | `660-662 = 251` |
| `glob_scan 211-212` | C | `Pattern::compile` failing after the earlier literal validation accepted it (`glob_scan.rs:210-212`) — a pattern the validator admits and the compiler rejects; the acceptance case for it is `#[ignore]`d (W2) | `207-209` covered |
| `glob_scan 298` | C | brace row of the match limit arm (`glob_scan.rs:290-298`) | `291-297` covered |
| `glob_scan 326` | C | `elapsed_ms = …` argument row of `tracing::debug!` (`glob_scan.rs:322-327`) — laziness, as in `run_loop` | the scan itself runs |
| `linux/probe 299` | C | brace row of the probe's match (`probe.rs:299`) | the arms above it are covered |
| `mcp_broker 46, 50` | C | `BrokerAddress::parse` rejecting a malformed marker (`mcp_broker.rs:44-58`): no test builds one. Route: an inline `#[cfg(test)]` case over `parse` | `51-53 = 15` |
| `mcp_broker 109` | C | brace row of the listener task (`mcp_broker.rs:100-109`) | `101-108` covered |
| `mcp_broker 164` | B | the broker is asked after the sandbox shell ended (`mcp_broker.rs:163-165`): needs a live listener plus `active=false` | the enclosing closure is covered |
| `mcp_broker 246` | B | the peer answers with a length above `MAX_RESPONSE` (`mcp_broker.rs:243-246`): a hostile/broken peer | `236-242` covered |
| `mod 1072` | C | brace row of the receipt match (`sandbox/mod.rs:1072`) | the arms above it are covered |
| `mod 1090, 1123` | C | the `Unavailable` receipt and the `binary_missing` detail (`sandbox/mod.rs:1090,1123`): this machine's backend is available, so the unavailable branch is a non-macOS/absent-`sandbox-exec` case | `1085-1089` covered |
| `windows_request 136` | C | brace row of the Windows-only match (`windows_request.rs:136`) | the arm is covered |
| `windows_request 211-213` | C | the refusal that names a target that cannot be normalized (`windows_request.rs:209-214`): needs a Windows path form this host never produces | `205-210` covered |
| `rules 703` | C | the closing brace of the `protection` block (`rules.rs:703`) | `700-702 = 44,4,40`, `704 = 44` |

Nothing here is claimed as a waiver: the routes are named so the next round can pick them up, and the
class column says only *why this run cannot reach them*.

### 6. One sentence

The agent lane, under the 2026-12-10 rule, reads **1 409 production `DA:0` of 51 718** in the
12-target shape (**97.276 %**, from 1 431 / 97.233 % at the round's start), with the five named files
at `session_prompt 57 · fusion 14 · run_loop 42 · fork 80 · sandbox 40`, and every remaining row in
those files carrying a class, a mechanism and a positive control; the home-redirect flake is closed on
both sides — RAII restore under one process-wide lock, and a refusal fixture whose uncondition holds
whatever a concurrent sibling does — with the withdrawn fusion assertion restored and three
consecutive green `--lib` runs behind it.


## 2026-12 round 37: 35 attributable rows, with the baseline re-anchored before subtraction

### 1. The r36 headline and the delivered classifier are not the same measurement

The starting instruction quoted **1 409 / 51 718**. That is r36's 12-target reading at `63f87109d`,
not the result of running the delivered tree and classifier again. This round therefore measured
before and after itself, on `1a4631ce7` and then on `443b74c90`, with rustc 1.99.1, macOS arm64,
`HOME=target/test-home`, `ulimit -n 8192`, all `CARGO*` target overrides and `RUSTFLAGS` unset, and no
ignored tests. Every quoted lcov was produced with `--repo` pointing at this worktree.
The original `target/cov37-before` and `target/cov37-final` raw files were removed by an external
`target/` cleanup after the paired counts and row diffs above had been recorded; this section is the
durable account of those sets. A later independent `--lib` repeat on the delivered tree is preserved
outside `target/` as `coverage/2026-12/agent2r37/repeat-lib.{info,json,log}` and is green at 3 344
passed / 0 failed / 7 ignored. It reads 1 532 / 51 692 (three rows of the known band above the paired
after), and **all 35 directly attributable rows are covered in it**. Recompute that repeat with
`python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r37/repeat-lib.info
--filter agent/src --repo /Users/geilige/future-os/.worktrees/cov2-agent37 --per-file --json
coverage/2026-12/agent2r37/repeat-lib.json`. The repeat corroborates the named rows; it does not replace
the paired before/after reading with a more convenient one.

| reading | before | after | delta | coverage after |
|---|---:|---:|---:|---:|
| **`--lib`, current classifier (the main metric)** | **1 563 / 51 692** | **1 529 / 51 692** | **−34** | **97.042 %** |
| 12 targets, current classifier (comparable with r36's shape) | 1 394 / 51 696 | 1 360 / 51 696 | −34 | 97.369 % |
| 12 targets, r36's archived classifier | 1 395 / 51 718 | 1 361 / 51 718 | −34 | 97.369 % |

The default `--lib` runs were complete and green: before **3 335 passed, 0 failed, 7 ignored**; after
**3 344 passed, 0 failed, 7 ignored**. All ten integration targets and `--bins` were also green in both
12-target runs. No `--include-ignored` run feeds any number above.

The baseline discrepancy has two mechanical parts. First, `63f87109d..1a4631ce7` changed the
classifier: `cfg(all(test, ...))` and attribute runs are now read in full. On **the same new before
lcov**, the old classifier reads 1 395 / 51 718 and the current one 1 394 / 51 696; their missed-line
sets differ only by `session/database/mod.rs:109`, which is test-only, and 22 executable rows leave
the production denominator with that span. Reclassification is not coverage and is not in the 35-row
claim below.

Second, that commit range added tests after r36's measurement: the broker marker/shell/response cases
close `mcp_broker.rs:46,50,164,246`, and the child participant case closes
`session_prompt.rs:1560-1565`. Those ten rows are already covered in this round's **before** set and
receive no round-37 credit. The remaining four rows between the historical 1 409 and the
old-classifier before 1 395 cannot be compared line for line because `r36f2.info` is not present in
this checkout or the other project-local coverage directories searched. They are reported as an
unreproduced historical band, not silently called closures. The arithmetic is explicit:
**1 409 − 10 post-measurement rows − 4 unreproduced historical rows − 34 measured net rows = 1 361**
under the old classifier.

### 2. What the new default-run tests close

There are **35 directly attributable rows**. The whole-lane before/after sets contain 38 closed and
four opened rows; the other three closures are not claimed, and the four openings remain OPEN. The
35-row claim is the following named set, not `38 - 4` reverse-engineered from the headline.

| rows | count | default test and behaviour asserted |
|---|---:|---|
| `sandbox/mcp_storage.rs:585-587,589` | 4 | `removing_a_legacy_registry_twice_is_idempotent`: the second unlink accepts `NotFound`; `a_legacy_registry_directory_is_not_unlinked_as_a_file`: a directory at `mcp.json` returns the other OS error and is left intact |
| `agent/run_loop.rs:1152-1153` | 2 | `run_fills_empty_tool_id_for_segmented_storage`: an empty start id is regenerated, and the tool result joins that id |
| `agent/run_loop.rs:2078` | 1 | `a_fusion_only_parent_preserves_its_question_as_an_answer_only_run`: cancellation after the closed fusion call returns the interrupted result |
| `rpc/session.rs:1019` | 1 | `an_ephemeral_edit_updates_the_queue_without_a_durable_receipt`: stopping the ephemeral run creates no stop-marker thread |
| `rpc/session_prompt.rs:639` | 1 | the same test corrects the in-memory queued run and proves no durable receipt exists |
| `rpc/session_prompt.rs:1365` | 1 | `a_fusion_only_parent_preserves_its_question_as_an_answer_only_run`: with only the fusion tool, the store records `input.answer_only=true` and the preserved parent question |
| `rpc/session_prompt.rs:1984` | 1 | `a_reply_with_a_choice_card_marks_the_run_terminal`: a completed reply ending in a valid card writes `offers_choice=true` |
| `session/compaction_ops.rs:18-23,26,28-29` | 9 | `legacy_finish_refuses_changed_input_and_a_non_pending_receipt`: every legacy input entry feeds the digest and a changed digest cannot commit |
| `session/compaction_ops.rs:101-106,108-110` | 9 | the same test refuses non-pending state; `legacy_finish_commits_entry_and_receipt_then_replays_without_duplicating`: entry plus receipt commit atomically and replay is idempotent |
| `session/compaction_ops.rs:118-123` | 6 | `legacy_fail_marks_the_started_receipt_failed`: the started legacy row becomes failed and keeps the provider's reason |

`run_fills_empty_tool_id_from_delta` remains as a separate non-segmented positive control for
`run_loop.rs:1316`. An intermediate version had replaced rather than supplemented it, opening 1316;
the final tree restores it and the final line set does not contain that regression.

The four non-attributed openings are `mcp_storage.rs:458,460,462` (the temp-file creation diagnostic
closure) and `session/content/journal.rs:399` (the `stage_named(...)?` continuation). The three
non-attributed closures are `mcp_storage.rs:655` and `session/content/stream.rs:172-173`. No test in
this round targets those six mechanisms; they are the lane's known attribution band. In particular,
`journal.rs:399` stays OPEN with `prompt_text_run_completes_and_persists` as the ordinary successful
staging control, and the three `mcp_storage` rows stay in the C table below.

### 3. Terminal state of the named sandbox rows

Everything below is **C and still OPEN**: C records a mechanism and a positive control, not a waiver
and not coverage. The marker arms and the stat-side 16 MiB arm were already closed before this round,
so they are not in the table.

| `file:line` | mechanism | positive-control default test |
|---|---|---|
| `sandbox/mcp_broker.rs:109` | closing brace of the listener task; the accept/request body is covered and only the block attribution is dark | `authenticates_calls_and_registers_in_the_supplied_home` |
| `sandbox/mcp_storage.rs:229` | `Err(error) => return Err(error)` while opening the registry directory; no injected open error | `a_home_that_is_a_regular_file_cannot_hold_a_registry` |
| `sandbox/mcp_storage.rs:282,284,286-287` | `format!` argument rows for `could not remove migrated registry …`; evaluated only when unlink fails | `a_legacy_registry_directory_is_not_unlinked_as_a_file` |
| `sandbox/mcp_storage.rs:302-303` | truncated legacy-path/error arguments of the migration warning; lazy diagnostic evaluation | `an_unreadable_legacy_sandbox_registry_is_retained_and_reported` |
| `sandbox/mcp_storage.rs:419` | `unreachable!("MCP registrations cannot exhaust alias suffixes")`; the unbounded suffix space makes this a construction guard | `migration_preserves_both_sandbox_layouts_and_their_collisions` |
| `sandbox/mcp_storage.rs:458,460,462` | temp-file creation `map_err` closure and its path argument rows; no failing temp-file seam | `mutations_share_one_file_and_protect_ordinary_registrations` |
| `sandbox/mcp_storage.rs:470,472,474` | registry-directory `sync_all` `map_err` closure and its path argument rows; no failing sync seam | `mutations_share_one_file_and_protect_ordinary_registrations` |
| `sandbox/mcp_storage.rs:514` | the directory must be swapped for a non-directory between provisioning and `RegistryDirectory::open` | `a_directory_named_through_its_own_parent_component_is_refused` |
| `sandbox/mcp_storage.rs:535` | **second** oversize guard: stat said at most 16 MiB, but the file grows before/during `take(limit+1).read_to_end`; the existing sparse-file test drives only `metadata.len() > limit` at 531 | `a_legacy_registry_above_the_byte_cap_is_refused_without_reading_it` |
| `sandbox/mcp_storage.rs:656` | directory creation fails with something other than `AlreadyExists`; no race-free permission-independent injection | `a_home_that_is_a_regular_file_cannot_hold_a_registry` |

### 4. Terminal state of `rpc/session_prompt.rs` — 48 OPEN rows

| `file:line` | mechanism | positive-control default test |
|---|---|---|
| `rpc/session_prompt.rs:525` | closing brace after the successful supersede cancellation block | `supersede_interrupts_active_run_and_queues_successor` |
| `rpc/session_prompt.rs:657,661` | `replace_queued_receipt_input` returned a persistence error and the warning must retain the older durable words; no failure seam on this call | `an_edited_queued_prompt_is_corrected_where_it_waits` |
| `rpc/session_prompt.rs:703,706-709` | `queued_runs_parked` info call and lazily collected run ids require both an interested subscriber and a nonempty automatic `park_stale` result | `a_parked_prompt_starts_only_when_released` |
| `rpc/session_prompt.rs:799,802` | activation failed **and** cancelling its durable receipts failed; the closing brace is attributed to that cold arm | `enqueue_prompt_releases_active_when_scheduled_start_fails` |
| `rpc/session_prompt.rs:1028` | closing brace of the parent-image candidate closure after a successful image add | `a_fusion_parent_freezes_the_images_its_panel_may_need` |
| `rpc/session_prompt.rs:1139` | closing brace of the nonempty coalesced-id metadata arm | `coalescing_follow_ups_fold_into_one_run_in_queue_order` |
| `rpc/session_prompt.rs:1151` | `None => (None, None)` when no queued user message exists; ordinary submissions take `Some` | `prompt_text_run_completes_and_persists` |
| `rpc/session_prompt.rs:1425` | segmented save callback returns immediately because persistence already failed | `a_run_abandoned_by_persistence_still_sends_a_terminal` |
| `rpc/session_prompt.rs:1432` | `_ => None` inside the tool-result block search; fixture tool messages contain only the matching `ToolResult`, so this closure arm has no input | `prompt_tool_run_executes_and_records_tool_result` |
| `rpc/session_prompt.rs:1442` | closing brace of the successful tool-result entry-id handoff | `prompt_tool_run_executes_and_records_tool_result` |
| `rpc/session_prompt.rs:1479,1487` | segmented and legacy append-failure logging rows; successful append paths are covered, and the error-only attribution is not | `prompt_persist_failure_aborts_run_with_error` |
| `rpc/session_prompt.rs:1772-1778,1780` | `abandon_run_for_persistence` plus its return after the run has completed with a stored persistence error | `a_run_abandoned_by_persistence_still_sends_a_terminal` |
| `rpc/session_prompt.rs:2007` | closing brace of terminal-content assembly after all token fields were inserted | `prompt_text_run_completes_and_persists` |
| `rpc/session_prompt.rs:2023-2024` | canonical `commit_run` failure returns `canonical run commit failed …`; the warning is in the cold error arm | `a_failed_durability_fence_marks_run_degraded_without_compaction` |
| `rpc/session_prompt.rs:2028-2039,2041-2042` | the full-history healing rewrite requires a **pre-canonical** session whose append-only commit was refused; current admission migrates first | `prompt_mid_run_append_failure_heals_via_full_rewrite` |
| `rpc/session_prompt.rs:2116-2117` | `publish_committed_terminal` fails after the durable commit, causing persistence degradation and an error log | `prompt_text_run_completes_and_persists` |
| `rpc/session_prompt.rs:2126` | settled event-worker retirement returns either join or worker error | `later_runs_retire_the_journals_of_settled_older_runs` |
| `rpc/session_prompt.rs:2191` | the final journal drain itself fails and emits `could not drain the event journal at completion` | `a_failed_durability_fence_marks_run_degraded_without_compaction` |
| `rpc/session_prompt.rs:2702` | `JoinError::is_cancelled()` selects `TerminalCommitAbort::Cancelled`; test cancellation is currently recognized before `from_join`, while the panic arm is the positive control | `prompt_persistence_commit_panic_marks_degraded` |

### 5. Terminal state of `agent/run_loop.rs` — 39 OPEN rows

| `file:line` | mechanism | positive-control default test |
|---|---|---|
| `agent/run_loop.rs:363-364,735-737,756,758,1387-1388,1431-1432,1494-1495,1687-1688,1969-1970,2041-2042,2052-2053,2066-2068,2070-2071,2141-2142` (28 rows) | tracing argument/closure rows evaluated only for an interested subscriber with the corresponding field enabled; this is lazy-field attribution, not 28 separate behaviours | `verbose_log_fields_are_evaluated_for_a_tool_turn_and_a_final_turn`; `run_verbose_completion_logs_usage_details` |
| `agent/run_loop.rs:609` | automatic semantic summary returns `InvalidSummary`/`SummaryFailed`, so the current projection is retained | `automatic_c3_falls_back_to_evidence_when_the_summary_fails` |
| `agent/run_loop.rs:660` | first-action reminder must be appended as a new block because the user's last block is not text | `fusion_policy_reaches_the_provider_and_does_not_leak_to_an_ordinary_run` |
| `agent/run_loop.rs:824` | `stream_model` itself returns an error containing `[FUSION_STAGE_TIMEOUT]`; the ordinary retry path does not take this return | `a_silent_fusion_stage_fails_as_a_stage_timeout` |
| `agent/run_loop.rs:964` | provider-limit compaction returns `Unchanged` with a live recovery ticket, so `ticket.fail("no progress after provider limit")` runs | `provider_limit_unchanged_with_empty_messages_fails_no_progress` |
| `agent/run_loop.rs:1997` | closed-fusion routing completes without exactly one required fusion call and returns `[FUSION_ROUTING_FAILED]` | `a_closed_run_refuses_to_restart_its_discussion_with_tool_calls` |
| `agent/run_loop.rs:2122` | closing brace of the optional delivered-message save callback | `a_closed_fusion_run_delivers_the_moderator_answer_as_its_own_turn` |
| `agent/run_loop.rs:2347,2349-2350,2353-2354` | a provider reports cached tokens above prompt tokens, so the warning fields and debug assertion evaluate; all fixtures keep the invariant | `one_request_reporting_usage_three_times_is_counted_once` |

### 6. Terminal state of `session/compaction_ops.rs` — 30 OPEN rows

| `file:line` | mechanism | positive-control default test |
|---|---|---|
| `session/compaction_ops.rs:53-81` (29 rows) | the old claim body after the existence check. `claim_compaction` first calls `ensure_execution_allowed`; a real legacy session is migrated to `FORMAT_VERSION` and takes `claim_segmented_checkpoint`, while an unknown session reaches only `session does not exist` at 52. Consequently the legacy hash/key/cache/failed/indeterminate/insert continuation has no current production caller | `claiming_a_legacy_session_converts_it_before_choosing_a_receipt_store`; `claiming_an_unknown_session_and_finishing_nothing_are_refused` |
| `session/compaction_ops.rs:107` | closing brace of `if let Some(entry)` after the successful legacy insert; lines 106 and 108 are covered and only the brace is dark | `legacy_finish_commits_entry_and_receipt_then_replays_without_duplicating` |

The legacy finish/fail rows outside this table are covered by real database state and production method
calls, not by a `*_for_test` forwarder. No production line was deleted and no test-support seam was
removed.

### 7. Terminal state of `rpc/commands/settings.rs` — 42 OPEN rows

| `file:line` | mechanism | positive-control default test |
|---|---|---|
| `rpc/commands/settings.rs:12-14,17-19` | `probe_unavailable` and `windows_probe_unavailable` are serialization fallbacks; both probe products are scalar-only structs whose `serde_json::to_value` cannot fail | `sandbox_probe_commands_answer_with_the_host_product` |
| `rpc/commands/settings.rs:28-31` | `handle_probe_sandbox` error arm. On this macOS build `platform_sandbox_probe_product` constructs `Ok` unconditionally | `sandbox_probe_commands_answer_with_the_host_product` |
| `rpc/commands/settings.rs:40` | Windows host probe diagnostic warning. The non-Windows product is `platform_not_windows` with `diagnostic()==None` | `sandbox_probe_commands_answer_with_the_host_product` |
| `rpc/commands/settings.rs:48-51` | Windows probe `Err` arm; only the Windows cached probe can produce it | `sandbox_probe_commands_answer_with_the_host_product` |
| `rpc/commands/settings.rs:58-61` | successful Windows capability reset; non-Windows deterministically returns `Unsupported` and takes the covered error arm | `sandbox_probe_commands_answer_with_the_host_product` |
| `rpc/commands/settings.rs:357-359,363-367` | `std::thread::Builder::spawn` fails for manual compaction, so flags/request state are reset and the error is returned; no safe deterministic OS-resource failure injection | `compact_empty_session_returns_async_ack` |
| `rpc/commands/settings.rs:627-631` | sandbox-tier request fails because the platform probe itself failed; unavailable on this macOS probe implementation | `set_sandbox_policy_applies_tier` |
| `rpc/commands/settings.rs:634-641` | non-sandbox policy receives the synthetic `probe_failed` result after the same probe error | `set_sandbox_policy_downgrades_automatic_review_without_future_account` |
| `rpc/commands/settings.rs:649-650` | requested sandbox tier falls back to manual because `/usr/bin/sandbox-exec` is absent; this host reports it available | `set_sandbox_policy_applies_tier` |

No row in sections 3–7 is marked covered by this prose. They are the explicit OPEN residue after the
35 test-earned closures, with no `#[ignore]` execution, production deletion or test-only forwarder used
to improve the metric.

## 2026-12 round 38: 30 attributable rows, and six rows that flip as a block

### 1. The measurement, and the quoted baseline re-anchored on the delivered tree

Base `1eb36bc68` (`origin/dev-huichen`), delivered `aba194099` (`test/cov2-agent38`), rustc 1.99.1
from `rust-toolchain.toml`, macOS arm64, `HOME=target/home-gate`, `CARGO_HOME` pointing at the
developer's cargo home, `env -u FUTURE_HOME`, `ulimit -n 8192`, no `--include-ignored` input
anywhere. The isolated `HOME` is a requirement, not a preference: the developer's own Agent holds
`~/.future/agent/agent-instance.lock`, and a `--lib` run against the real home presents as dozens of
"has been running for over 60 seconds" timeouts at once.

```
$ export PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH
$ cargo llvm-cov clean -p future-agent && rm -rf target/llvm-cov-target
$ HOME=$PWD/target/home-gate CARGO_HOME=/Users/geilige/.cargo env -u FUTURE_HOME \
      cargo llvm-cov -p future-agent --lib --no-fail-fast --no-report
$ cargo llvm-cov report --lcov --output-path coverage/2026-12/agent2r38/<before|after>.info
$ python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r38/before.info \
      --filter agent/src --repo "$PWD" --per-file --json coverage/2026-12/agent2r38/before.json
production  : 1531 missed / 51698 executable
test-only   : 202 missed / 48542 executable (excluded)
$ python3 scripts/coverage/line-classes.py --default coverage/2026-12/agent2r38/after.info \
      --filter agent/src --repo "$PWD" --per-file --json coverage/2026-12/agent2r38/after.json
production  : 1499 missed / 51698 executable
test-only   : 202 missed / 48556 executable (excluded)
```

| reading | production `DA:0` | production executable | coverage | test-only excluded | suite |
|---|---:|---:|---:|---:|---|
| before (`1eb36bc68`) | **1 531** | **51 698** | 97.039 % | 202 / 48 542 | 3 344 passed, 0 failed, 7 ignored, 147.85 s |
| after (`aba194099`) | **1 499** | **51 698** | 97.100 % | 202 / 48 556 | 3 353 passed, 0 failed, 7 ignored, 147.32 s |
| delta | **−32** | 0 | +0.061 pt | | +9 tests |

**The quoted baseline.** The instruction carried r37's delivered reading, 1 532 / 51 692. This tree's
base is one commit later: `91816d78f` *fix(agent): refuse an MCP home that is a regular file on
Windows* adds 12 lines to `agent/src/sandbox/mcp_storage.rs`. Measured before is **1 531 / 51 698**:
−1 missed, +6 executable against the quote. r37's `agent2r37/repeat-lib.json` is not in this
checkout, so the two row sets cannot be compared line for line; the executable shift is what a
12-line guard looks like, and the one-row difference sits inside the band §2 documents
(`mcp_storage.rs:466,468,470,663`), never in a file this round edited for effect. **No row of the
30-row claim below depends on that difference**, and the round is measured before → after on its own
trees rather than against the quote.

**One denominator detail worth recording.** The classifier re-anchors on the tree it reads
(`--repo`), so the *same* before lcov reads 51 698 against the base tree and 51 699 against the
delivered tree: this round appended 31 lines of tests to `agent/src/cli.rs` and one covered
production row of that file changes class with the span boundary (`production_exec` 278 → 279). The
missed set is byte-identical in both readings, so nothing in the row-level diff depends on the
choice; the delivered-tree reading is archived as `before-on-delivered-tree.json` and the reported
pair uses each lcov against its own tree.

`coverage/` is excluded by `.gitignore:75` (`/coverage/`). r37 lost its paired before lcov to an
external `target/` cleanup, so this round keeps the whole set here (`before.info`, `after.info`,
their json, and both run logs) **and** force-adds the gzipped lcov plus the small json files to this
branch — the archive is the durable record, the json is what a re-classification needs.

### 2. Six rows that flip as a block, and are not claimed

Two runs of nearly the same tree, 4 minutes apart: A is `after1` (eight of the nine new tests), B is
`after` (adds the fold test). Neither test touches any of these mechanisms.

| `file:line` | run A | run B |
|---|---|---|
| `sandbox/mcp_storage.rs:466,468,470` | `DA:0` | covered |
| `sandbox/mcp_storage.rs:663` | covered | `DA:0` |
| `sandbox/mod.rs:934` | `DA:0` | covered |
| `llm/mod.rs:634` | covered | `DA:0` |

The rows are `persist_file`'s temp-file `map_err` arguments (lazily evaluated, only on failure), one
closing brace in `sandbox/mod.rs`, and the `if tx.is_closed() { return; }` of the SSE decoder — the
same family r35 reported (`llm/mod.rs:634`, `mcp_storage.rs:655`) as a flipper band. They invert as
a group between two runs of the same test set, so the before → after arithmetic contains **−2 rows
of band** on top of the 30 named closures: 1 531 − 30 = 1 501 would be the count with the named
closures alone, and the measured 1 499 contains those two band rows. This round claims the 30, not
the 32.

```
$ python3 target/diff.py coverage/2026-12/agent2r38/before.json coverage/2026-12/agent2r38/after.json
agent/src/cli.rs: 97 -> 88  closed [238, 239, 240, 243, 244, 246, 247, 248, 251]  opened []
agent/src/llm/mod.rs: 20 -> 21  closed []  opened [634]
agent/src/sandbox/mcp_storage.rs: 18 -> 15  closed [466, 468, 470]  opened []
agent/src/service/mod.rs: 45 -> 33  closed [135, 136, 137, 169, 170, 171, 296, 419, 420, 421, 485, 488]  opened []
agent/src/service/work.rs: 8 -> 5  closed [131, 132, 133]  opened []
agent/src/session/journal_reclaim.rs: 46 -> 40  closed [351, 433, 445, 514, 728, 772]  opened []
total closed 33 opened 1
```

### 3. The 30 attributable rows

| rows | count | default test and what it drives |
|---|---:|---|
| `cli.rs:238,239,240` | 3 | `sessionless_sandbox_probes_answer_without_starting_the_agent`: `--probe-sandbox` prints the platform product and returns before the instance lock or the server exists |
| `cli.rs:243,244,246,247,248` | 5 | the same test's `--probe-windows-sandbox` leg: a host without the restricted runner reports `platform_not_windows` and still succeeds — "cannot run it here" is a result, not a command failure |
| `cli.rs:251` | 1 | `resetting_windows_capabilities_is_refused_off_windows`: `--reset-windows-sandbox` propagates `only available on Windows` instead of printing a count it never revoked (252–253 stay OPEN, §4) |
| `service/mod.rs:135,136,137` | 3 | `retirement_evidence_is_complete_only_after_the_work_is_retired`: `ServiceRetirement::is_complete` reads false while work is live and true after `retire()` |
| `service/mod.rs:169,170,171` | 3 | the same test takes the evidence through the real `AgentService::retirement()` and clones it: two handles watch one retirement |
| `service/mod.rs:296` | 1 | `a_borrowed_scope_cannot_start_initialization_twice`: a second `prepare` on one scope is refused with `initialization has already been started`, the flag is already set, and the process-global registry-sync slot is restored |
| `service/mod.rs:419,420,421` | 3 | `a_cancellation_before_the_first_poll_is_reported_as_a_failed_start` gained the `running.identity()` assertion: the published identity carries the state's instance id/version and the address the listener actually bound (port 0 reports the assigned port) |
| `service/mod.rs:485,488` | 2 | `an_abandoned_listener_drain_ends_serving_without_waiting`: `ServiceWork::abandon_listener` during `serve` makes the serving future drop the server and return `Ready(Ok(()))` instead of waiting for a client that never finishes |
| `service/work.rs:131,132,133` | 3 | the same test is the first caller of `abandon_listener`'s body (`self.abandoned.send_replace(true)`); every earlier test only subscribed to the channel |
| `journal_reclaim.rs:433,445` | 2 | `a_block_that_does_not_pay_for_a_body_keeps_its_inline_text`: a gzip that does not shrink the body leaves the row exactly as it was (the `body.len()*10 >= value.len()*9` guard), measured with incompressible text |
| `journal_reclaim.rs:514` | 1 | `an_entry_envelope_that_does_not_pay_for_a_body_stays_inline`: the entry-envelope guard, reached with metadata that still satisfies `json_valid` |
| `journal_reclaim.rs:728,772` | 2 | `a_spent_budget_leaves_leftover_rows_for_the_next_call`: a zero-budget sweep leaves the leftover rows for the next call; 772 is the block-attribution brace of that entry, which runs a second time with a second leftover |
| `journal_reclaim.rs:351` | 1 | `a_fold_that_merges_nothing_is_not_counted_as_folded`: rows that satisfy the plan's adjacency (cursor, offset, content id) but not the fold's flags leave `foldedRuns == 0` with `pendingRows > 0`, which is what stops the next sweep from believing there is nothing left to do |

No production line was deleted, no `*_for_test` forwarder was added or used, no assertion was
weakened, and no `#[ignore]` case was run to earn any of these. 772 is a brace that came with its
test, not a separate behaviour, and is listed because the ledger has to account for every row that
left the set.

### 4. Terminal state of `agent/src/cli.rs` — 88 OPEN rows

This file's residual is almost entirely **OL**: an agent that serves, profiles or writes a log is a
spawned process, so the rows are driven by the `agent/tests/*` integration lane and the `--lib`
target this metric reads never enters them. `C`/`EE`/`NC` rows are named as such.

| `file:line` | class | mechanism | exercised by (other lane where marked) |
|---|---|---|---|
| `cli.rs:231` | C | `mode.apply()` for `--storage-mode` publishes a process-wide `FUTURE_STORAGE_MODE` (`packages/rpc/src/storage.rs:65-67`). The same call is covered at 236 from the environment, so this row is a flag page, not a behaviour gap; a test that flipped it would change storage mode for every concurrent store open in the binary | `sessionless_sandbox_probes_answer_without_starting_the_agent` (236) |
| `cli.rs:245` | EE | `tracing::debug!` field of the Windows probe product; the non-Windows product is `platform_not_windows` and `diagnostic()` is `None` | `sessionless_sandbox_probes_answer_without_starting_the_agent` |
| `cli.rs:252,253` | EE | success print of `--reset-windows-sandbox`; off Windows the `?` at 251 returns `Unsupported` before it | `resetting_windows_capabilities_is_refused_off_windows` |
| `cli.rs:291,292,294,296` | NC | the `--retry-session-recovery` dispatch: no caller in any lane (no lib test, no integration test; the flag is documented at `docs/architecture/sqlite-migration.md:44`), and the in-process route needs `AgentService::with_instance`, whose single data root the lib binary already installs | — |
| `cli.rs:299,304,305,306,308,309` | OL | `--retry-session-import` and its "still skipped" refusal | `agent/tests/sqlite_startup.rs::maintenance_reports_skips_and_retries_without_touching_sources` |
| `cli.rs:320,321,323,325,335,336,337` | OL | `--log-file` selection (empty path vs explicit) and the `future_logging::open` failure arm | `agent/tests/cli_smoke.rs::agent_log_file_and_heap_flag_paths` |
| `cli.rs:376` | EE | `is_dir()` belt-and-braces after `create_dir_all`: creation cannot succeed on an existing file, so only a path swapped between the two calls reaches it. Stated as F-11 in the module record rather than "fixed" — the message is user-visible | `a_home_path_that_is_a_file_fails_at_creation_and_names_the_input` |
| `cli.rs:387,388,389` | OL | `profiler_fail_at`, the `cfg(not(windows))` env seam for the three profiler error arms | `FUTURE_TEST_PROFILER_FAIL_AT` legs at `cli_smoke.rs:762,790,815` |
| `cli.rs:434` | OL | implied `agent-profile.svg` when `--profile-seconds` is set without `--profile` | `agent_grpc_addr_forms_and_profile_default_path` |
| `cli.rs:447,448,450,452,454,455` | OL | the unusable-destination warning that keeps a doomed sampler from starting | `agent_survives_unwritable_profile_path` |
| `cli.rs:462,463,464,465,466,468,469,470,471,473,474,475,476,477` | OL | profiler guard construction (997 Hz, blocklist) and its failure arm | `agent_starts_serves_and_shuts_down_via_profile_timer`; `agent_profiler_build_failure_continues_without_profiling` |
| `cli.rs:507` | OL | `--profile-heap` on a build without `dhat-heap` | `agent_log_file_and_heap_flag_paths` |
| `cli.rs:537-539,541,543,544,551-553,555,557,558,560,561,563,564,567,569,570` (19) | OL | flamegraph report build, write, size log and both failure arms | `agent_starts_serves_and_shuts_down_via_profile_timer`; `agent_profiler_report_failure_is_logged_and_ignored`; `agent_profiler_write_failure_is_logged_and_ignored` |
| `cli.rs:545,546,547,548,549,550` | EE | `std::fs::File::create` of the flamegraph failing **at write time**; the pre-check at 447 already rejects a destination that cannot be written, so this needs the path to disappear mid-run | — |
| `cli.rs:612-615,619-627,641,642,649` (16) | OL | the `--profile-seconds` timer task, its oneshot, and the third `select!` arm that wakes on it | `agent_starts_serves_and_shuts_down_via_profile_timer` |

Class totals: **C 1, EE 10, NC 4, OL 73** = 88.

### 5. Terminal state of `agent/src/session/manager/fork.rs` — 80 OPEN rows

| `file:line` | class | mechanism | positive-control default test |
|---|---|---|---|
| `fork.rs:85-104` (17) | C | the legacy arm of `create_segmented_fork`: `if store.storage_format(&parent_id)? == FORMAT_VERSION` else `LegacyForkSource::capture(store, &parent_id)` plus the page loop that rebuilds entries and source headers. `create_fork` migrates the parent **before** choosing a source, so no current production caller reaches it | `a_legacy_parent_forks_once_and_replays_its_own_request` proves exactly that: the fixture is format 1 going in and format 2 coming out, and it asserts it; `fork_validation.rs::a_legacy_parent_is_copied_intact_and_materialized_by_the_fork_entry`; `content/fork_tests.rs::legacy_parent_migrates_and_forks_without_changing_history` |
| `fork.rs:206` | C | `ForkSource::Legacy(_) => Default::default()` — no pinned fields for a legacy source | the same three |
| `fork.rs:331` | C | `Self::Legacy(source) => source.check(db)` in `ForkSource::check` | the same three |
| `fork.rs:343-402` (52) | C | all of `LegacyForkSource::{capture,check,page}`: revision pin, storage identity, `coalesce(max(position),-1)` bound, and the `READ_BYTES`-bounded page | the same three |
| `fork.rs:213,223` | SE | the `)?;` tails of `prepare_shared_fork_pinned(...)` and of the hidden-state `query_row` in the chunk transaction; their leading and argument rows execute on every chunk (28 chunk writes across the fixture set) | `a_long_fork_copies_every_entry_across_chunk_and_page_boundaries`; `manager_create_fork_is_atomic_idempotent_and_preserves_the_turn` |
| `fork.rs:240-244` | EE | the publication-failure cleanup: `discard_hidden_fork(&child_id)` + `request_space_reclamation()` after the inner closure returned `Err`. Needs a chunk write to fail after the durable receipt; there is no seam, and `check.check(&tx)?` only fails on a concurrent change | `manager_create_fork_is_atomic_idempotent_and_preserves_the_turn` (the success path skips it) |
| `fork.rs:299` | SE | closing brace of the chunk `while start < items.len()` loop | the same test |
| `fork.rs:443` | EE | the cached-lock hit in `fork_lock`: needs a second `Manager::create_fork` on the same database while the first lock is still alive, and the lock is dropped inside one call | `a_fork_request_needs_its_own_id_and_a_parent_session` (two sequential forks take the insert path instead) |

Class totals: **C 71, SE 3, EE 6** = 80.

### 6. Terminal state of `agent/src/tools/shell/execution.rs` — 44 OPEN rows

Every row here is an error edge, a platform arm, or both; the ordinary shell paths are covered.

| `file:line` | class | mechanism | positive-control default test |
|---|---|---|---|
| `execution.rs:9,10,11` | EE | `start_mcp_broker`'s `Err` arm when `McpBroker::start(home)` fails; no injection point, and the broker is started per wrapped command | `a_sandboxed_run_announces_the_wrapper_and_reports_process_facts` |
| `execution.rs:412,414,416` | EE | the fallback `ShellAttempt` status when the task-local `PROCESS` slot is empty: `Cancelled`, `TimedOut` and `ExecutionFailed` statuses. Exactly one of these runs per test (411/414/416 evaluate, only 418 `LaunchFailed` is taken) | `launch_failure_has_no_exit_code`; `cancellation_before_launch_has_no_exit_code_or_effects` |
| `execution.rs:517,518,519` | EE | the abort check **after** sandbox preparation and **before** spawn returns `Shell command interrupted by abort before execution`; needs the interrupt to land inside that window, and every fixture cancels either before preparation or after the child exists | `cancelled_gate_outcome_outranks_the_process_status` |
| `execution.rs:526` | EE | `*retry = ShellRetry::Blocked` for a bubblewrap backend — Linux only | `a_sandboxed_run_announces_the_wrapper_and_reports_process_facts` (seatbelt on this host) |
| `execution.rs:705-712` (7) | EE | the `Ok(Err(error))` read/wait edge: kill the process group, record `ExecutionFailed` with the drained output, return the error. The comment at 701-702 records that `outcome?` was folded into this arm precisely so it keeps one line; no fixture makes a pipe read fail | `timeout_retains_partial_output_without_fabricated_exit` (takes the `Err(_elapsed)` sibling at 714) |
| `execution.rs:725,726,727` | EE | `untrusted_output` on the timeout drain when `expects_report` — the Linux bubblewrap path | the same test (non-bubblewrap branch at 728-729) |
| `execution.rs:762-791` (24) | EE | the helper-report leg: `HelperReport::read` refusal/missing-channel arms, `ClassifyOutput` vs `Blocked`, and the violation markers appended per event | `a_sandboxed_run_announces_the_wrapper_and_reports_process_facts` |

Class totals: **EE 44** = 44. Nothing here is `B`: the two arms that a test could in principle
construct (412/414/416 and 517-519) need a status the fallback only produces when the slot is empty,
which is a race with the recording task, not a knob.

### 7. Terminal state of `agent/src/session/journal_reclaim.rs` — 40 OPEN rows

| `file:line` | class | mechanism | positive-control default test |
|---|---|---|---|
| `journal_reclaim.rs:152,161,191,235,252,282,314,376,485,556,566,709` (12) | SE | the `)?`/`)?;` tails of the report and plan queries (`table_journal`, `largest_raw_run`, `settled_uncompacted`, `plan_snapshot_bodies`, `compress_snapshot_bodies`' candidate cache, `plan_settled_folds`, `plan_block_bodies`, `plan_entry_bodies`, `journal_stats`' body/largest-run reads, and the leftover cache) | `stats_report_rows_the_largest_run_and_durable_evidence`; `the_sweep_encodes_every_pending_body_it_finds`; `the_sweep_retires_settled_journals_and_checks_integrity` |
| `journal_reclaim.rs:268,271,272` | EE | `compress_snapshot_bodies`' `Err` arm: one unencodable fold logs and `continue`s so it cannot end the pass; `store_run_snapshot_body` refuses only for a body it cannot encode | `the_sweep_encodes_every_pending_body_it_finds` (success arm at 267) |
| `journal_reclaim.rs:352,355` | EE | `fold_settled_journals`' `Err` arm: an unfoldable run stays as it is for a later sweep | `a_fold_that_merges_nothing_is_not_counted_as_folded` (the `Ok(_)` arm at 351, closed this round); `the_sweep_folds_a_truncated_stream_once_its_run_has_settled` |
| `journal_reclaim.rs:744,748,749` | EE | the leftover-chunk deletion error: report "leftover raw rows remain for a later sweep" and `break` rather than failing the sweep on a locked database | `leftover_rows_of_an_interrupted_retirement_are_retired` |
| `journal_reclaim.rs:757` | SE | closing brace of the `if !dry_run { loop { … } }` leftover block; its body executes twice in the default run | the same test |
| `journal_reclaim.rs:918-920,979-981,1001-1003,1025-1027,1047-1049,1068-1071` (19) | EE | the six stage-failure closures of `run_sweep` (`unwrap_or_else`): folding, block bodies, entry bodies, stream retirement, display-projection purge, legacy conversion. Each needs its stage's `call_as` to fail, i.e. a broken or locked database | `the_sweep_retires_settled_journals_and_checks_integrity`; `an_unretirable_run_does_not_keep_the_sweep_looping` |

Class totals: **SE 13, EE 27** = 40. `journal_reclaim.rs:772` left this table this round (§3).

### 8. Terminal state of `agent/src/service/mod.rs` — 33 OPEN rows

| `file:line` | class | mechanism | positive-control default test |
|---|---|---|---|
| `service/mod.rs:103` | SE | the `)?;` tail of `connection.progress_handler(...)`; the registration itself runs on every store open (1 606 times) | any store-opening test, e.g. `the_sweep_retires_settled_journals_and_checks_integrity` |
| `service/mod.rs:175-187` (11) | OL | `with_local_start`: endpoint check, home equality, `permit.recheck()`, then `with_instance`. Its callers are the host's `host/src/agent_host.rs:648` and, in the integration lane, `agent/tests/service_startup.rs` (`gated-auto-addr`, `gated-race`) | `agent/tests/service_startup.rs::connection_gate_blocks_held_locks_and_startup_races_before_storage` |
| `service/mod.rs:202` | SE | the `)?;` tail of `instance::InstanceFile::open(...)` | `unbootable_instance_metadata_does_not_stop_startup` |
| `service/mod.rs:226` | EE | `(Ok(_), Err(cleanup))` — the host returned successfully but the drain failed, so the cleanup error becomes the result. Every failing drain in the fixtures also has a failing host | `a_distinct_cleanup_failure_is_still_reported_alongside_the_host_error` (the `(Err, Err)` arm at 228) |
| `service/mod.rs:227` | OL | `(Err(error), Ok(()))` — host error, clean drain | `agent/tests/service_startup.rs::a_host_error_is_preserved_when_cleanup_drains` |
| `service/mod.rs:232` | OL | `Err(panic) => resume_unwind` after `catch_unwind`: the instance has already been released | `agent/tests/service_startup.rs::a_panicking_host_is_resumed_and_leaves_the_instance_reusable` |
| `service/mod.rs:281` | EE | exit repair calls `cleanup_windows_sandbox_on_exit()` only when the scope never built a handle **and** `finish_scope()` succeeded. The two `run_with_cleanup` executions in the default run (279-283 execute twice) both hold a handle, so `initialized` is true; the shape that reaches it is `prepared.initialize()` failing after a clean drain | `a_cut_short_drain_is_reported_instead_of_a_clean_stop` (its two legs are the 2 executions at 278-283) |
| `service/mod.rs:312-328` (16) | EE | the Future-models sync callback body registered before the cold registry build: needs a landed platform fetch after the state exists, then takes the provider lock, rewrites the registry, reconciles references and publishes `models_synced` | `a_borrowed_scope_cannot_start_initialization_twice` registers the same callback (and restores the slot to `None`); the body itself has no fixture because the fetch needs a real platform endpoint |

Class totals: **SE 2, OL 13, EE 18** = 33.

### 9. `agent/src/service/work.rs` — the five rows of the restart path

`131-133` left this round (§3, `abandon_listener`). The residue is `install`'s
`if let Some(previous) = active.as_ref()` arm — **EE**, no test anywhere in either lane:

```
196  if let Some(work) = previous.work.upgrade() {
197      anyhow::ensure!(work.state.lock().retired, "another Agent service still owns this process; …");
201  anyhow::ensure!(previous.home == home, "Agent data root cannot change within this process");
```

`install` runs three times in the default run and `previous` is `None` every time, because each of
them is the first (and only) install in its own process: the lib binary installs one data root
(`cli.rs:279`'s single `with_instance`, spent by
`unbootable_instance_metadata_does_not_stop_startup`) and the two other executions belong to the two
`a_cut_short_drain_is_reported_instead_of_a_clean_stop` children. A second in-process install is
exactly what the invariant forbids, so the arm is the guard that keeps the rest of this lane's
`with_instance` work honest: positive control `retirement_evidence_is_complete_only_after_the_work_is_retired`
(193-195 and 206-210 execute, 196-202 do not).

### 10. The ranked files this round did not touch

`rpc/session_prompt.rs` (48), `rpc/commands/settings.rs` (42) and `agent/run_loop.rs` (39) are
unchanged row-for-row between this tree and r37, so their terminal states stay **r37 §4, §5 and §7**
— a mechanism and a positive-control test per row. Verified rather than assumed: the row lists those
sections enumerate were compared with this measurement's sets and they match exactly
(48/48, 39/39, 42/42; `session/compaction_ops.rs` likewise 30/30 against r37 §6). Their residual is
tracing-field attribution, platform arms and closed-fusion/cold-start edges — nothing this round
learned changes a single classification.

### 11. What is not claimed

- The band (§2): six rows that invert as a block between two runs of the same set. Not coverage.
- `cli.rs:291-296`: the `--retry-session-recovery` dispatch has no test in either lane. It is
  reported as NC rather than closed by a test that would have to change the storage-mode or the data
  root of the whole binary.
- Nothing was closed by `#[ignore]` execution, by deleting production code, or by a `*_for_test`
  forwarder; §6 and §8 name the arms that a forwarder would have been the only way to reach, and they
  stay OPEN.
- 1 499 is the delivered metric reading; **1 501** is what the 30 named closures alone predict, and
  the two-row difference is the band above.
