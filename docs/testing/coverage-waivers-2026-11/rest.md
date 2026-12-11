# rest (rust, llvm-cov) — channels + orchestration/* + packages/*

**Metric A** — a line counts as uncovered iff its LCOV record is `DA:<line>,0`. The
llvm-cov summary percentages are not the acceptance number.

**Lane**: 16 crates measured in one `cargo llvm-cov` invocation —
`future-channel`, `future-goal`, `future-tasks`, `future-fusion`, `future-rpc`,
`future-logging`, `future-remote-crypto`, `future-remote-protocol`,
`future-remote-client`, `future-remote-server`, `future-app-settings`,
`future-app-workspaces`, `future-config`, `future-fd`, `future-http`,
`future-relay-endpoint`. Platform: **macOS arm64**, rust **1.99.1** (pinned by
`rust-toolchain.toml`), `cargo-llvm-cov 0.8.7`.

**Status: not complete, and this file claims no completion.** After seven waves
the lane measures **1924** `DA:0` lines of 90 256 executable lines (97.868 %),
down from **6678** at the start (**4754 lines closed**). Of the remainder, the
round-1 classification puts **173** in `error-edge` (§4.1, not re-run since) and
**8** in the `future-fd` platform/assertion rows (§4.2, §4.3), and §4.6 names the
consumer for **182** rows that another lane measures — 92 of them the whole of
`commands/test_support.rs`, now with a measurement behind the claim; the rest is
**OPEN** — coverable work with no waiver. An OPEN row is not a waiver: it is
work, and the count is the size of it.

The two package crates that dominated the lane are down to a fifth of what they
were: `packages/remote-client` 2144 → **330**, `packages/remote-server` 3669 →
**729**. What is left there is no longer "no harness at all" — it is specific
decision arms inside files that now have one (§3.2, §3.3, §3.4, §3.5, §3.6,
§3.7, §4.4).

## 1. How this lane is measured

Round 1 lives in `coverage/2026-12/rest/` (`run-cov.sh`, `run-after.sh`,
`classify.py`). Rounds 2 and 3 re-measure the same 16 crates from a task worktree
with `coverage/2026-12/rest2/run.sh before|after` and
`coverage/2026-12/rest3/run.sh after`; `recheck.sh` in each directory parses the
two lcov files itself instead of trusting a quoted number, and
`rest3/table.py` prints the per-crate series across all four snapshots.

```bash
cd /Users/geilige/future-os
bash coverage/2026-12/rest3/run.sh after     # r3 -> coverage/2026-12/rest3/after.info
bash coverage/2026-12/rest3/recheck.sh       # independent recomputation
python3 coverage/2026-12/rest3/table.py      # base / r1 / r2 / r3, per crate
```

Round 4's runner and its independent recount live **inside the task worktree**
(`.worktrees/cov2-rest4/target/cov4/`, gitignored) because that round's declared
write set was the worktree: `lane.sh lane-final2` writes
`target/cov4/lane-final2.info`, `recheck4.py` recomputes per-file and per-crate
deltas from it plus the round-3 baseline, and `prefixes.py` prints the
`packages/` versus `orchestration/` split. Copying `lane-final2.info` into
`coverage/2026-12/rest4/` needs the write set revised; the numbers below are
reproducible from the worktree as it stands.

Round 5 measures the same 16 crates from `.worktrees/cov2-rest5` with
`target/cov5/lane.sh before|after` (gitignored, same sanitized environment) and
does not trust its own numbers: `count.py <info>` recounts metric A from the lcov
file, `lines.py` and `why.py` print a file's `DA:0` rows and their source text,
and `compare.py` / `align.py` diff two snapshots per file — `align.py` is the one
to use when the source moved, because it maps old line numbers through the diff
and so cannot report a deletion as coverage. Round 5 re-measured **before** on
its own tree instead of carrying round 3/4's figures over: this worktree's
baseline came out **2497 / 90 188**, nine executable lines and seventeen zeros
away from round 4's 2480 / 90 179 on the same commit, which is the size of what
one snapshot's scheduling noise can do to this lane. Comparisons below are
within round 5.

```bash
cd /Users/geilige/future-os/.worktrees/cov2-rest5
bash target/cov5/lane.sh after              # -> target/cov5/after.info
python3 target/cov5/count.py target/cov5/after.info --per-crate
python3 target/cov5/compare.py target/cov5/before.info target/cov5/after.info
python3 target/cov5/align.py target/cov5/before.info target/cov5/after.info \
    target/cov5/runtime.before.rs packages/remote-client/src/runtime.rs \
    remote-client/src/runtime.rs
```

Both scripts sanitize the environment first (`PATH` pinned to the 1.99.1
toolchain, every `CARGO*` variable unset, `HOME` under the worktree,
`ulimit -n 8192`): a stray `CARGO_TARGET_DIR` or a Homebrew `rustc` on `PATH`
silently measures a different build, and `HOME` decides where the stores a test
opens actually live.

Round 6 measures from `.worktrees/cov2-rest6` with `target/cov6/lane.sh` and the
narrower `target/cov6/scoped.sh` (the two package crates only, ~30 s warm), and
adds three reviewers a reader can re-run: `count.py` (metric A, optionally
`--per-crate`), `rows.py` (per-file `DA:0`/`DA` lines for a list of suffixes) and
`shift.py` (a shift-aware diff of two snapshots: it maps the before line numbers
through `git diff` with `difflib`, so a **deletion is never reported as
coverage**). One rule came out of this round and applies to every snapshot:
**delete `target/llvm-cov-target` before the final run** — `cargo llvm-cov report`
merges the line tables of every object file left there, including codegen units
from earlier builds (§3.6).

```bash
cd /Users/geilige/future-os/.worktrees/cov2-rest6
bash target/cov6/lane.sh before            # -> target/cov6/before.info
bash target/cov6/lane.sh after             # after: rm -rf target/llvm-cov-target first
python3 target/cov6/count.py target/cov6/after3.info --per-crate
python3 target/cov6/shift.py target/cov6/before.info target/cov6/after3.info \
    a9c786942 packages/remote-server/src/commands.rs packages/remote-server/src/transfer.rs
```

Round 7 measures from `.worktrees/cov2-rest7` with `target/cov7/lane.sh` (the
16 crates, same sanitized environment), `target/cov7/scoped.sh` (the two package
crates, ~60 s warm), `count.py` (metric A, `--per-crate`, `--files=`) and
`compare.py` (per-file `DA:0`/`DA` for a list of suffixes). Both snapshots were
taken with `target/llvm-cov-target` deleted first, so the §3.6 hazard cannot
touch them; `before.info` is round 7's own baseline, not a number carried over.

```bash
cd /Users/geilige/future-os/.worktrees/cov2-rest7
rm -rf target/llvm-cov-target && bash target/cov7/lane.sh after   # -> target/cov7/after.info
python3 target/cov7/count.py target/cov7/after.info --per-crate
python3 target/cov7/compare.py target/cov7/before.info target/cov7/after.info \
    remote-server/src/commands.rs remote-server/src/transfer.rs
```

Round 7 needs no line mapping: the four files it changed are not touched by the
round at all (`git diff fc87cdfcf -- <file>` is empty for `commands.rs`,
`transfer.rs`, `supervisor/publisher.rs`, `supervisor/transport.rs` and the
client's `runtime.rs`), so every closed row is a `DA` record that flipped at the
same source line. The two files that did grow are the fixtures, and their new
rows are counted in §3.7 rather than netted out.

Round 8 measures from `.worktrees/cov2-rest8` with `target/cov8/lane.sh` (all 16
crates) and `target/cov8/lane.sh <out> scoped` (the two package crates, ~40 s),
both with `target/llvm-cov-target` deleted first, plus `count.py`, `zeros.py`
(a file's `DA:0` rows), `perfile_pairs.py` (every file whose dark or executable
count moved between two snapshots, with the executable delta) and `diff.py` from
the same directory. `before.info` is the round-7 merge tree `4046f81de` measured
fresh; `r8-final.info` is the final tree.

```bash
cd /Users/geilige/future-os/.worktrees/cov2-rest8
rm -rf target/llvm-cov-target && bash target/cov8/lane.sh target/cov8/r8-final.info
python3 target/cov8/count.py target/cov8/r8-final.info
python3 target/cov8/zeros.py target/cov8/r8-final.info supervisor/transport.rs
python3 target/cov8/perfile_pairs.py target/cov8/before.info target/cov8/r8-final.info
```

Round 8 **does** shift lines, so its row sets are mapped. `supervisor/publisher.rs`
grows by six lines in two hunks (`+298,4` and `+366,4` in `git diff -U0 HEAD --`),
so `f(old) = old` below 298, `old + 3` for 298–362 and `old + 6` from 363. Applied
to §2's `r7` rows for that file — `28–30, 84, 136, 167, 321 → 324, 428 → 434,
433 → 439, 511 → 514, 556–567 → 562–573, 609–619 → 615–625, 656–663 → 659–669,
688–697 → 694–703` — every one of the 43 is a `DA` row that is now non-zero
(`DA:0` 43 → **0**, executable 530 → 530: the two doc comments add no rows).
No other file the round edited has a source row that moved: `supervisor/transport.rs`
and the client's `runtime.rs` are untouched by it (`git diff HEAD -- <file>` is
empty), so their flips are same-line flips.

Three snapshots were thrown away before the quoted one, and the reason is worth
keeping: a `report` taken over a `target/llvm-cov-target` left from an earlier
full run (`r8-scoped-a.info`, 5.2 MB against the scoped run's 836 KB) read
90 424 executable lines instead of 17 103 and reported `supervisor/start.rs` at
95 dark and seven brace-only rows in `publisher.rs` that no clean run
reproduces. §3.6's rule is not a precaution on this lane; it is the difference
between a measurement and an artefact.

**The after run uses `--no-fail-fast`.** `future-channel`'s `channel_bin`
integration target failed **once** under this machine's load (four other
coverage lanes were running; the crate's process tests bind loopback ports),
which without the flag aborts the target and leaves a truncated report. Measured
in isolation immediately after: **16 passed, 0 failed**. The assertion was not
touched and no `#[ignore]` was added — the fix is in how the measurement is
invoked, which is the documented rule for this campaign
(`docs/testing/module-goal.md` §1).

Round 4 hit the same class of flake once: the first lane run exited **101** with
no failure line captured (the runner's `head` truncates its own grep), and the
immediate re-run of the identical command — `lane.sh lane-final2` — was
**tests exit 0** in 142 s with the report written. Both crates touched by the
round were green in scoped runs before and after (server 247 passed / 5
ignored, client 125 passed). The lcov quoted below is the green run's.

Round 5 met the same class in
`supervisor::renewal_tests::a_renewed_grant_replaces_the_generation`: the second
full-lane run exited 101 on
that one assertion (`renewal_tests.rs:99` — the broker had presented
`renewed.jwt` while the installed generation still reported the old deadline),
and the same test passed **3/3** in isolation minutes later, as did the immediate
re-run of the identical lane command (tests exit 0 in 109 s, 255 passed / 5
ignored). No assertion was touched. What it is: the test waits for the *broker*
to see the new grant and then reads the *state map* on the same tick, and under a
16-crate lane the two can be scheduled apart. That is a one-line race in the
test, not in the bridge — a follow-up should poll the state map to the same
deadline instead of reading it once. It is recorded here rather than fixed
because a green run was needed to quote the round's numbers, and the numbers
below are that run's (the third).

## 2. Numbers

Seven snapshots, each a full 16-crate `cargo llvm-cov` run. `base` is the
campaign's starting measurement (`rest3/before.info`, taken from round 2's
worktree before any of that round's edits); `r1`..`r7` are the seven waves'
results. `r5` is measured against **round 5's own `before`** (2497 / 90 188, §1),
`r6` against **round 6's own `before`** (2286 / 90 162, §3.6) and `r7` against
**round 7's own `before`** (2021 / 90 247, §3.7) rather than against the previous
wave's after, so each delta is comparable within its round and not r6→r7
arithmetic. `r5` and `r6` measured the same commit `a9c786942`; `r7` measured
`fc87cdfcf` before its own work.

| crate | base | r1 | r2 | r3 | r4 | r5 | r6 | r7 | closed (base→r7) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `channels` | 26 | 26 | 26 | 26 | 26 | 26 | 26 | 26 | 0 |
| `orchestration/fusion` | 130 | 131 | 130 | 130 | 130 | 130 | 130 | 130 | 0 |
| `orchestration/goal` | 175 | 175 | 175 | 175 | 175 | 175 | 175 | 175 | 0 |
| `orchestration/tasks` | 6 | 6 | 6 | 6 | 6 | 6 | 6 | 6 | 0 |
| `packages/app-settings` | 13 | 13 | 13 | 13 | 13 | 13 | 13 | 13 | 0 |
| `packages/app-workspaces` | 25 | 25 | 25 | 25 | 25 | 25 | 25 | 25 | 0 |
| `packages/config` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `packages/fd` | 8 | 8 | 8 | 8 | 8 | 8 | 8 | 8 | 0 |
| `packages/http` | 58 | 58 | 58 | 58 | 58 | 58 | 58 | 58 | 0 |
| `packages/logging` | 38 | 38 | 38 | 38 | 38 | 38 | 38 | 38 | 0 |
| `packages/relay-endpoint` | 66 | 66 | 66 | 66 | 66 | 66 | 66 | 66 | 0 |
| `packages/remote-client` | 2144 | 2144 | 1777 | **438** | **385** | **313** | **330** | **329** | 1815 |
| `packages/remote-protocol` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 0 |
| `packages/remote-server` | 3669 | 3669 | 1756 | **1546** | **1230** | **1107** | **827** | **729** | 2940 |
| `packages/rpc` | 319 | 319 | 319 | 319 | 319 | 319 | 319 | 319 | 0 |
| **total** | **6678** | **6679** | **4398** | **2849** | **2480** | **2285** | **2022** | **1924** | 4754 |

Executable lines 89 432 → 90 256; line coverage **92.533 % → 97.868 %**. Files
with any miss 93 → **92**.

Per wave: round 1 closed 176 (6855 → 6679, measured on a slightly different
executable total), round 2 closed 2280, round 3 closed **1549**, round 4 closed
**369**, round 5 closed **212** (2497 → 2285 on its own baseline: 55 newly
covered lines in `runtime.rs`, 26 seams deleted with the file, the rest
`start.rs` and `status.rs` decisions that are now driven), round 6 closed
**264** (2286 → 2022 on its own baseline: 279 rows now executed, 21 newly dark
rows carried in by the base commit, 6 dark rows deleted with two dead forwarders
— §3.6), round 7 closed **97** net (2021 → 1924 on its own baseline: 85 product
rows covered, 12 fixture rows covered by the fixture's own refusal path being
driven, 9 executable lines added to the fixtures, and two single-row flips in
two files the round did not touch — §3.7).

The `packages/` subtree on its own: 6341 at the start, **2512** after round 3,
**2143** after round 4 (`prefixes.py`), **1948** after round 5, **1685** after
round 6, **1587** after round 7 (1684 → 1587 on round 7's own baseline). Round 5
created the series reported below; round 7's per-file table is §3.7.

| file | r5 before | r5 after | closed |
|---|---:|---:|---:|
| `remote-server/src/supervisor/start.rs` | 212 | **95** | 117 |
| `remote-client/src/runtime.rs` | 261 | **185** | 76 (55 covered, 26 removed) |
| `remote-server/src/supervisor/status.rs` | 92 | **76** | 16 |
| `remote-server/src/lifecycle.rs` | 22 | **21** | 1 |
| `remote-server/src/supervisor/runtime.rs` | 25 | **24** | 1 |
| `remote-server/src/supervisor/shutdown.rs` | 38 | **37** | 1 |

Round 3's per-file series, kept for the record:

| file | r2 | r3 | closed |
|---|---:|---:|---:|
| `remote-client/src/runtime.rs` | 1245 | **305** | 940 |
| `remote-client/src/transfer.rs` | 325 | **36** | 289 |
| `remote-client/src/session.rs` | 183 | **73** | 110 |
| `remote-server/src/supervisor/publisher.rs` | 266 | **148** | 118 |
| `remote-server/src/supervisor/shutdown.rs` | 108 | **38** | 70 |
| `remote-server/src/commands.rs` | 243 | **229** | 14 |
| `remote-server/src/supervisor/start.rs` | 384 | 384 | 0 |

`channels` is unchanged on purpose: its 8 known rows are the round-2b ledger in
`docs/architecture/channels-test-coverage.md` §10.4 (`imessage.rs` 282,
`mattermost.rs` 527, `slack.rs` 733, `qq.rs` 626, `outbox.rs` 210,
`test_support.rs` 770, `feishu/mod.rs` 95, `dingtalk/mod.rs` 94 — that
measurement's line numbers), and no wave has re-classified them. The other 18 are
error-edge artifacts and OPEN rows; no test was written for the session-loop
`None` arm, which that ledger pins as unreachable (a server that drops the socket
without a close frame ends the stream as `Err`, not `None`).

## 3. What this wave closed

| test | crate | lines |
|---|---|---|
| `the_config_lock_serializes_and_returns_the_closure_result` | `future-config` | `path_lock`/`with_config_lock` (57–61) |
| `an_owner_only_write_round_trips` | `future-config` | `create_owner_only` (150–157), `set_owner_only` (166–170), the `owner_only` branch (128, 138) — the path `auth.json` takes; asserts mode `0600` on unix |
| `a_non_sqlite_error_reports_no_code` | `future-fd` | `sqlite_code`'s `_ => None` (231) |
| `a_refused_raise_reports_the_kernel_error` | `future-fd` | `set_soft_limit`'s error return (262); `soft > hard` is refused without changing the limits, so it is safe beside other tests |
| `the_wrapper_prints_its_own_sentence` | `future-fd` | the caller-error `Display` (424–426) |
| `the_budget_line_names_an_absent_limit_and_a_refused_raise` | `future-fd` | `Budget::unsupported` (70–76) and both log lines a Unix desktop cannot reach (85, 88–90) |
| `reporting_without_a_sink_never_panics_and_does_not_install_one` (`tests/no_sink_diagnostics.rs`) | `future-remote-protocol` | the no-sink arm (46–48) |
| `only_the_command_variant_is_a_command`, `a_command_always_has_a_positive_deadline` | `future-tasks` | `is_command` (117–119), `timeout_secs` prompt arm and zero-timeout fallback (135) |
| `a_command_without_a_code_or_a_timeout_reports_a_signal` | `future-tasks` | `command_status_line`'s signal arm (116) |
| `a_reader_declines_a_store_it_cannot_read` | `future-tasks` | `open_existing_read_only`'s unreadable-store arm (460) |
| `a_taken_name_without_an_id_still_reads_as_a_sentence` | `future-tasks` | `TaskNameTaken`'s empty-id `Display` (383–384) |
| `every_setting_the_input_can_carry_is_persisted` | `future-app-settings` | every `apply` branch the input can carry (726, 734, 742, 750, 753–758, 761, 764, 767, 786, 800) |
| `an_out_of_range_archive_window_is_refused_and_not_stored` | `future-app-settings` | the 1..=365 guard (770–775) |
| `an_incomplete_restore_blocks_opening_the_database` | `future-app-settings` | the restore sentinel (474) |
| `the_archived_marker_tracks_archive_and_restore` | `future-app-workspaces` | `archived_at` (628–637) |
| `a_queued_run_is_claimed_once_and_records_its_steps` | `future-fusion` | `claim`, `record_step`, `unfinished_steps`, `steps` (524–562, 646–655) |
| `a_restart_interrupts_the_run_and_its_steps_and_says_so` | `future-fusion` | `reconcile` (530–543) |
| `recorded_issues_and_stances_are_stored_for_the_moderator` | `future-fusion` | `record_issues` (564–592) |
| `a_final_answer_requires_a_sealed_parent_and_a_purge_removes_the_run` | `future-fusion` | `finish`'s sealed-scope guard (486–491), `purge_parent` (620–644), `discussion` (656–675) |
| `completed_and_skipped_phases_are_recorded_once`, `retained_material_is_bounded_and_says_when_it_was_shortened`, `a_shortened_report_never_splits_a_character` | `future-fusion` | `ExecutionReport::complete/skip/retain`, `public_preview` (194–233) |

Harness notes for the next reader: `future-fusion`'s lifecycle is
`prepare` → **`ready`** (status `queued`) → `claim` (status `running`); a test that
skips `ready` sees `claim` return `None` and fails with "a run marked ready must
be claimable". Issue ids are `I1..` **per run**, so the "stance without a
participant" case needs a run of its own or it fails on the primary key first.

## 3.2 Round 2 — the two package crates get a harness (2280 lines)

Round 2 closed `remote-server` 3669 → 1756 and `remote-client` 2144 → 1777. The
point of the wave was not the number but that both crates now have a peer to talk
to: `packages/remote-server/src/fake_broker.rs` (a real broker on loopback:
`published_on`, `await_publish`, `wait_for_sub`, `subscriptions`,
`presented_jwts`) and `packages/remote-client/src/broker_fixture_tests.rs`
(`Fixture` = fake broker + the production `future_remote_server::secure::Transport`
answering the sealed `p.<pair>.cmd.>` lane; `Desktop::push/push_bytes/chunk/
serve_chunk`; `BrokerHost` over a `PeerBook`), with
`supervisor/pairing_fixture.rs::Phone` as the device end.

**Metric rule that constrains fixture placement**: `cargo llvm-cov` excludes
`*_tests.rs`, so the shared fixture is `broker_fixture_tests.rs` declared as
`#[path = "broker_fixture_tests.rs"] mod broker_fixture;` — a `*_support.rs`
fixture would have added its own untested lines to the lane.

New suites: `remote-server` `supervisor/{broker,handshake,catalog,renewal,
command}_tests.rs`, `remote-client` `broker_tests.rs`, `runtime_ownership_tests.rs`;
`supervisor/test_support.rs` gained `MemoryHost.directory` (a catalogue the tests
move) and `catalog_pause` (a native read that can be held). 22 tests in the wave's
last round; both crates green twice in a row.

## 3.3 Round 3 — the lanes those harnesses unlock (1549 lines)

`remote-client`: `runtime_broker_tests.rs` (the real `connect` against the fixture
desktop: handshake, sealed command lane, presence subscription),
`runtime_push_tests.rs` (`handle_push` per lane — `evt.`, presence, `state.>`,
transfer chunks), `transfer_broker_tests.rs` (download and upload over the sealed
lanes), `read_page_tests.rs` (chunked page reassembly),
`runtime_recovery_tests.rs` (rotation inside the window, an offline pairing
renewed — nothing else will — a mint that arrives lapsed, a store that refuses
the rotated grant, `connect_all` on an unreachable host, `put_chunk`, shutdown,
and a device paired from an invitation link).

`remote-server`: `supervisor/catalog_delta_tests.rs` (`catalog_delta_v1`: the
first packet is the whole list plus the workspace dictionary, then only the row
that moved, then the id that left; a windowed reader whose row only left the
newest page — the host still has it — and the same reader once it does not; a
standby whose base is cleared so regaining control produces a whole packet) and
`supervisor/departure_tests.rs` (`unpaired`, `disconnected`, `standby` on a
takeover, and the remaining device given the machine when the controlling slot is
removed, including the served-but-unlisted slot whose platform row is queued for
deletion by id). `test_support.rs::MemoryHost` gained `window_page` and
`still_exists` for the paged catalogue.

Three test seams the client crate already carried were deleted rather than
covered: `inject`, `revoke_jwt` and `subjects` on the broker fixture, which
nothing drove. A blanket `#[allow(dead_code)]` would have been the cheaper edit
and the wrong one.

### 3.4 Round 4 — the four named blocks (369 lines)

| file | r3 | r4 | closed |
|---|---:|---:|---:|
| `remote-server/src/supervisor/start.rs` | 384 | **211** | 173 |
| `remote-server/src/supervisor/publisher.rs` | 148 | **69** | 79 |
| `remote-client/src/runtime.rs` | 305 | **257** | 48 |
| `remote-server/src/commands.rs` | 229 | **216** | 13 |
| `remote-server/src/commands/test_support.rs` | 98 | **87** | 11 |
| `remote-server/src/supervisor/transport.rs` | 97 | 95 | 2 |
| `remote-client/src/session.rs` | 73 | 71 | 2 |
| `remote-server/src/supervisor/status.rs` | 93 | 92 | 1 |
| `remote-server/src/secure.rs` | 29 | 20 | 1 |

What unlocked them: **`FakeBroker` gained a lifetime.** Its accept loop became
`Arc<JoinHandle<()>>` with `close_connections()` (drop every live connection, keep
the listener), `shutdown()` (abort the accept loop and the connections) and
`restart_at(url)` (rebind the same address). That is the relay an outage really
is, and it made three things testable that were not: a bridge whose command lane
dies, a client whose push lane dies, and a generation that has to replace its
bridge. `supervisor/test_support.rs` gained `RecoveringExecutor` — the production
executor with `automatic_recovery: true`, which no fixture had ever set and which
is the *only* way `restart_slot`'s retirement fence (`start.rs` 725–816) runs.

New suites:

| test file | crate | what it pins |
|---|---|---|
| `supervisor/recovery_tests.rs` (4) | `remote-server` | The dead command lane is replaced under a new generation id (`host.refreshes >= 1`); a device missing from the book is stopped rather than rebuilt; an invitation still on screen survives the rebuild (`Transport::pending_invitation()` needs invitation creds carrying `PairingIdentity`); an unreachable relay is retried on the machine's own ladder until `stop()`. |
| `supervisor/lane_heal_tests.rs` (1) | `remote-server` | The listener goes away and comes back; a device is answered again **inside the same generation** — no rebuild. |
| `supervisor/publish_arms_tests.rs` (2) | `remote-server` | `publish_event`'s gates, read off the sealed `p.evt.>` lane: a legacy peer gets exactly one `client_upgrade_required` for the run and nothing after it; a lean peer loses streamed reasoning and the envelope fields no subscriber reads, keeping `sessionId`/`runId`/`idx`. |
| `runtime_lane_death_tests.rs` (3) | `remote-client` | A relay gone for good: `live_count() == 0`, `list()` reports `connected: false` with the transport's own error, a retry loop is installed and spending attempts, the relay returning at the same URL is picked up, and a command to a departed host fails fast instead of waiting out the deadline. |
| `supervisor/singleflight_tests.rs` (2) | `remote-server` | The reply cache, on the live lane: one command sent twice executes the business host **once** and answers the retry byte-for-byte from the cache; the same id carrying a different request is refused with `command_id_conflict` and never reaches the business host. |

Two fixture facts worth carrying forward: `in_control` treats a control pointer
naming a device this machine has no credential for as *stale*, so a standby test
needs a second real device; and the client's `Phone`-equivalent channel keeps its
sealed session across a broker restart (the phone reconnects and re-uses it), so
a *second* handshake after healing is refused with
`invitation_already_used` — that refusal is the correct behaviour and the fixture
asserts the first channel instead.

**Deleted, not covered:** twelve one-line forwarders in
`remote-server/src/commands/test_support.rs` (`set_business`, `pending_count`,
`insert_pending`, `insert_reply_slot`, `reply_ttl`, `handle_command`,
`handle_command_singleflight`, `handle_pair_handshake`,
`handle_pair_handshake_confirm`, `publish_reply_payload`,
`finish_phone_unpair`, `reply_gzip_allowed`, `encode_reply_payload`). Only
`with_gzip` and `record_client_identity` have a caller left; the rest had been
unused since the broker fixtures began driving the real dispatchers, so they were
removed rather than kept behind a `#[allow(dead_code)]`. That is 101 lines of
seam down to 30 and `DA:0` 98 → 87 for the file.

**Attempted and rejected:** `supervisor/command_loop_tests.rs` — restarting the
broker and watching `command_loop_with_ready` re-subscribe. Measured, it closed
**zero** lines: `async-nats` replays a client's subscriptions on its own
reconnect, so the subscription never ends and this crate's resubscribe arm never
runs. The behaviour it asserted (a lane that heals) is what
`lane_heal_tests.rs` keeps, with the claim narrowed to what it actually proves.

### 3.5 Round 5 — the decisions that were only described (212 lines)

Round 4 left `start.rs` at 211 and `runtime.rs` at 257 with their hard parts
untested. Round 5 did not add a harness: it used the ones round 4 built
(`RecoveringExecutor`, `FakeBroker::close_connections`, the retirement seam,
`MemoryHost.refresh_answers`) and added one executor.

| test | crate | lines |
|---|---|---|
| `supervisor/start_recovery_tests.rs` (9) | `remote-server` | `start_failure`'s five classes → phase + reason + `last_error_code` + whether a retry is announced (1145–1153), and the code-less error handed back as `Err` rather than projected; `pair_new_device`'s empty-book (→`re_pair`) and held-book (→`add_device`) arms (410–415); `establish_slots`' revoked arm — the device is forgotten and the refusal becomes the start's answer when the switch mints nothing (461, 466–467, 471, 473, 507) — and a transport failure that keeps the device (473); `restart_slot`'s `Forget` arm for a pre-v2 pairing (1000–1001); the retirement fence that will not close taking its publication back (752–754, 796–815); a rebuild with no error class reporting `reconnect_required` (921–928); the slow-retry line past the burst budget (907–910); and the whole of `spawn_web_reconnect` (1075–1130) |
| `runtime/push_backlog_tests.rs` (2) | `remote-client` | A `spawn_fixture_stream` with a ceiling of one takes a burst and the drop accounting emits one `resumed` with an empty payload (2784–2797), plus `ready_push`'s events branch (566–569); the one-shot connection-loss hook answers a vanished session with `peer_not_connected` before any deadline (1084–1087, 1403–1404) |

The executor the round added is `ValidationExecutor` in the test file: the
production `TaskExecutor` with `validation_enabled() -> true` and a
`bind_validation()` that refuses until the test allows it. Nothing in this crate
had ever set that switch — `host`'s own executor does (§4.6) — so `start_slot`'s
web arms and all of `spawn_web_reconnect` had no route into a test without it.
The surface's own task is `std::future::pending()`: what is asserted is that the
bridge records the missing listener, retries it and installs it, not what the
listener serves.

`status.rs` fell 92 → 76 with no new test of its own: `web_warning`'s retry arm
is the same switch, reached from `status_focused`'s projection.

**Deleted, not covered:** `take_session_for_test`, `stamp_live_for_test` and
`stream_attaches_for_test` on `Client` (26 lines) — three seams no caller in the
workspace reaches, each a one-line forwarder to code other tests already cover
through the shipping path. `runtime::testing::visibility_change` (4 lines) went
the same way. That one is worth recording as a measurement fact rather than a
win: removing a four-line wrapper made `DA:0` **stay at 185**, because llvm-cov
attributes records to the deleted functions' span ends and the closing braces of
the module moved onto lines that now carry them. Deleting code changes the
executable set, so a deletion is never automatically a coverage improvement, and
this round's report counts only lines that a test now executes.

**Attempted and rejected:** driving `watch_generation`'s cooldown arms
(`start.rs` 1229–1258, 24 rows) by shortening them. The wait is
`reconnect_step_for`'s answer — `RUNTIME_COOLDOWN_BASE` 30 s, doubling, capped at
600 s — and the function is already unit-tested against fixed clocks in
`supervisor/reconnect_tests.rs`; what is dark is the `sleep` statements and their
log lines, which a test can only reach by waiting out the real cooldown. A test
that sleeps 30 s per attempt to cover a `sleep` would spend the suite's budget to
prove nothing the arithmetic test does not already pin. The same reasoning
applies to the 60-second healthy-reset (`1204–1210`): the branch is not
unreachable, it is unreachable *within a test's patience*, and this round says so
instead of adding a `#[ignore]`.

### 3.6 Round 6 — four of the eight largest blocks, and a waiver measured (264 lines)

Round 6 added no harness either. It reused `FakeBroker` (with
`close_connections`), `pairing_fixture::Phone`, `MemoryHost`, `ValidationExecutor`
and the `push_backlog_tests` stream, and spent the round on the decision arms
those fixtures already make reachable. **Before was re-measured on its own tree**
— a fresh worktree at `a9c786942`, no round-5 number carried over — and came out
**2286 / 90 162**: one row and five executable lines from round 5's 2285 / 90 167
on the same commit, the same order of snapshot noise round 5 recorded, so the
comparison below is within round 6.

| file | r6 before | r6 after | closed |
|---|---:|---:|---:|
| `remote-server/src/supervisor/status.rs` | 76 | **0** | 76 |
| `remote-server/src/transfer.rs` | 93 | **20** | 73 |
| `remote-server/src/supervisor/transport.rs` | 95 | **31** | 64 |
| `remote-server/src/commands.rs` | 216 | **157** | 59 |
| `remote-server/src/commands/test_support.rs` | 98 / 101 | **92 / 95** | 6 — all deleted, not covered |
| `remote-server/src/supervisor/test_support.rs` | 14 / 275 | **10 / 310** | 4 net: 6 covered, 2 newly dark |
| `remote-client/src/runtime.rs` | 184 / 2233 | **202 / 2254** | −18: +21 carried in by the base commit, −3 from one test |

The 21 new dark rows are not a regression in this round's work: they belong to
`708ffa461`, which restored three client test-support helpers that `future-host`
calls (§4.6), and the base commit of this tree is `f7600764c`, its merge. They
are counted in the table rather than netted out.

| test | crate | lines |
|---|---|---|
| `supervisor/transfer_tests.rs` (3) | `remote-server` | the upload lane end to end: a chunk is stored and a pull publishes exactly the byte range asked for (`transfer.rs` 87–132, the dispatch and `reply_to`, and 148–187, the download publish path); a malformed transfer is refused **by name** — `Invalid chunk index.` for a non-numeric chunk or pull, `Unsupported transfer operation.` for an unknown verb — and a chunk that is not sealed is dropped silently, never becoming an upload (129–132); and a chunk published with no reply address is still written to the host |
| `supervisor/reply_carrier_tests.rs` (2) | `remote-server` | a page travels on the carrier the connection declared, gzip or plain (`commands.rs` `encode_page_frame` 1513–1522, `send_binary` 1578–1604), and a command with no reply address is executed and answered nothing (`reply` 1473) |
| `supervisor/command_tests.rs` (1) | `remote-server` | a standby device is served its own liveness and nothing else — no business command, no catalogue (`commands.rs` `handle_command_inner` 909–932, 985–986, 1064–1066, 1118, `handle_command_singleflight` 771–772) |
| `supervisor/handshake_tests.rs` (1) | `remote-server` | a device that has not proved itself is refused by name before it commands, and again when the command names a bridge generation this machine already replaced (`commands.rs` `handle_pair_handshake` 1225–1235) |
| `supervisor/renewal_tests.rs` (4) | `remote-server` | `AU002` account-authorization refusal stops every bridge; a network failure *during* renewal is retried, not fatal; a renewal that cannot reach the relay is counted until it is stuck; a renewal whose transport cannot be built leaves the old generation serving (`transport.rs` `spawn_credential_refresh` 261–403, `build_transport` 24–26) |
| `supervisor/status_tests.rs` (9) | `remote-server` | the whole status projection: startup retry naming its next attempt, a dead generation before/after its rebuild budget, a dead browser listener with no budget as a warning, a refused renewed grant outranking other failures, renewal in progress versus stuck, a machine with no device, an unclaimed invitation as a row and never a connected device, a stopped machine explaining itself from `last_error_code`, and a socket that went away reading as a network failure (`status.rs` 76 rows, now 0) |
| `runtime_recovery_tests.rs` (1) | `remote-client` | a peer accepts a download chunk and publishes nothing, so the pull reaches its deadline and the missing-download arm answers instead of hanging (`runtime.rs` 3304, 3404–3405) |

**The closed rows are hits, not shifts.** Of the files touched, only
`commands/test_support.rs` changed source lines carrying `DA` records
(`supervisor.rs` gained `mod` declarations; the two fixtures' added lines are
counted in the table above). `target/cov6/shift.py` maps the moving file's old
line numbers through the actual diff and reports: **covered 272** in the four
server files (76 + 73 + 64 + 59, the per-file `DA:0` deltas themselves), their
**157 / 31 / 20** survivors still dark at the same line, **new-dark 0**; for
`commands/test_support.rs` 5 rows deleted plus one whose image lands on
`with_gzip`'s covered line — six executable rows left that file and all six were
dark; for `runtime.rs`, covered 3, new-dark 21. Every row counted as closed above
is a `DA` record whose count went from 0 to positive at the same source line.

**Deleted, not covered:** two more forwarders left `commands/test_support.rs` —
`reply_gzip_allowed` and `encode_reply_payload`, with no caller anywhere in the
workspace (the crate-private functions they mirrored are called directly). That
is the file's 98 → 92 and 101 → 95: **six dark rows removed, zero covered.** The
commit message first written for it said eleven rows; the measured number is six
and this paragraph is what counts. The file's remaining 92 rows are the waiver
below, not work.

**Waived with a measurement, not with an argument:** §4.6's claim that
`commands/test_support.rs` is the host crate's fixture surface was, until this
round, a grep. Round 6 ran it: `cargo llvm-cov -p future-host --lib` on the
already-instrumented objects writes `target/cov6/host-support3.info`, and that
file reads `commands/test_support.rs: 3 DA:0 of 95`. The three are `with_gzip`'s,
which *this* crate covers from `commands/context_tests.rs`; with the host's tests
driving them, every forwarder the host imports is executed. So the 92 rows are
measured in another lane, and this lane's honest number is 92 rows it cannot
reach from inside.

**Measurement hazard found this round — stale object files.** The first `after`
snapshot read `fake_broker.rs` at **143** `DA:0` over 469 `DA` rows, where the same
file had measured 50 of 382 in the `before` run. Nothing in it had changed: the
crate had been rebuilt twice into the same `target/llvm-cov-target`, and
`cargo llvm-cov report` merges the line tables of *every* object file present,
including codegen units of earlier compilations. `rm -rf target/llvm-cov-target`
and a clean `after3` put the file back at **50 / 382**, identical to before. Every
number in this section is the clean run's. The hazard is worth carrying forward:
a lane that is rebuilt without deleting the instrumented target can invent
hundreds of dark rows, and a round that trusted it would report fiction in either
direction.

**Attempted and reverted:** a test for `transport.rs`'s `AU001` arm (319, 327,
330–339 — the relay refusing the presented credential) needed `FakeBroker` to be
able to refuse a JWT, so the fixture grew a `revoke` mode and a 58-line test. The
snapshot taken next read **93 more dark rows** than before, which is the hazard
above, not the test; the change was reverted rather than kept on a number it had
not earned, and the `AU001` arm is listed as OPEN, not waived.

**Not attempted, and why:** `supervisor/start.rs` (95) is `watch_generation`'s
cooldown sleeps and the healthy-reset branch, which §3.5 already recorded as
unreachable within a test's patience rather than unreachable; `remote-client`'s
`session.rs` (71) is the `*_for_test` seams §4.6 measures in the host crate;
`commands.rs`'s remaining 157 are dominated by the resubscribe and give-up arms of
`command_loop*` (§4.5 class A), which need `FakeBroker::hold_down` — a broker that
stays down past `NATS_RECONNECT_BUDGET` — and that capability was not built this
round.

### 3.7 Round 7 — the give-up ending, both queue drops, and AU001 measured (97 lines)

Round 7 built one fixture capability (`FakeBroker::revoke`) and added seven
tests. **Before was re-measured on its own tree** at `fc87cdfcf`, no round-6
number carried over: **2021 / 90 247**, one row from round 6's 2022 / 90 247 on
the same commit — the same order of snapshot noise rounds 5 and 6 recorded, so
every comparison below is within round 7.

| file | r7 before | r7 after | closed | by |
|---|---:|---:|---:|---|
| `remote-server/src/commands.rs` | 157 / 1104 | **127 / 1104** | 30 | `lane_giveup_tests` (1) |
| `remote-server/src/transfer.rs` | 20 / 131 | **4 / 131** | 16 | `transfer_tests` (+3) |
| `remote-server/src/supervisor/publisher.rs` | 70 / 530 | **43 / 530** | 27 | `publish_arms_tests` (+2) |
| `remote-server/src/supervisor/transport.rs` | 31 / 362 | **19 / 362** | 12 | `renewal_tests` (+1, AU001) |
| `remote-server/src/fake_broker.rs` | 50 / 382 | **38 / 388** | 12 | the fixture's own refusal path, now driven |
| `remote-server/src/supervisor/test_support.rs` | 10 / 310 | **10 / 313** | 0 | +3 executable (the read delay) |
| `remote-client/src/runtime.rs` | 201 / 2254 | 202 / 2254 | −1 | **not this round** — see the flips below |
| `remote-server/src/supervisor/start.rs` | 95 / 808 | 96 / 808 | −1 | **not this round** — see the flips below |

Total **2021 → 1924** on 90 247 → 90 256 executable lines; the `packages/`
subtree goes 1684 → **1587**. Of the 97, **85 are product rows**, **12 are the
fixture's** refusal path (`fake_broker.rs`'s `-ERR 'Authorization Violation'`
branch and `revoke`, executed by the AU001 test), and **9 executable lines are
new fixture code** (`revoke` and `download_delay`). The fixture rows are counted,
not waived: they are executed, and they are code a test drives rather than
product behaviour — the same class round 6 recorded for `supervisor/test_support.rs`.

**The give-up ending, and the capability that already existed.** Round 6 closed
with "`commands.rs`'s remaining 157 are dominated by the resubscribe and give-up
arms of `command_loop*`, which need `FakeBroker::hold_down` … and that capability
was not built this round." It did not need building: `FakeBroker::shutdown`
already stops the listener *and* drops every connection, which is exactly a relay
that stays down — `lane_heal_tests` uses it for the case where the relay comes
back, and nothing used it for the case where it does not. What was missing was a
test willing to wait out the bounded budget. `lane_giveup_tests` is that test:

```
remote: command_subscription failure episode started [RT003]: subscription ended unexpectedly
remote: command lane down (reason=subscription ended unexpectedly, attempt 1/5); resubscribing in 460ms
remote: command_subscription failure persists [RT003] (attempt 2): subscribe failed: channel closed
remote: command lane down (reason=subscribe failed: channel closed, attempt 2/5); resubscribing in 957ms
… attempt 5/5 …
remote: command lane down (reason=subscribe failed: subscribe failed: channel closed, attempt 5/5); giving this generation up
```

That single run closes both arms: the subscription-ended tail (`attempt = if
served { 1 }`, the health transition, the episode line, the delay) and the
subscribe-refused arm with its give-up return. It is asserted on behaviour, not
on the log: the generation's command task ends, the device stays installed, and
the status names `GenerationUnhealthy` — the state the rebuild budget reads. It
costs **11.4 s** of wall clock, which is the price of the real backoff
(0.5 + 1 + 2 + 4 + 8 s, ±20 %) and not a fixture knob. 30 rows at 11.4 s.

**Both event-queue drops, asserted on the wire.** `publish_event` has two
"throw it away" arms, and neither is observable in a log a test can read, so both
are asserted on what reaches the relay:

- **queue full** — 4096 is the channel's capacity, and a synchronous burst on a
  `current_thread` runtime cannot be preempted, so the 4097th event is the one
  that finds no room. The test publishes 4096, then one that must be refused,
  then lets the drain start, then publishes one more that must be accepted: the
  accepted one arrives, the refused one never does, and the drain's recovery
  line is what the third publish triggers. A publisher that *blocked* instead of
  dropping would never have produced the second packet at all.
- **NATS not connected** — the guard exists because `async-nats` buffers what it
  is handed on a disconnected client and sends it after the reconnect. So the
  test takes the relay away, publishes during the outage, brings the relay back,
  and asserts that the packet the device reads is the one published *after* it.
  A buffered event would have surfaced there instead: that is what makes the
  assertion falsifiable, and it is the whole claim the comment makes.

**AU001, on a fixture that refuses one credential.** Round 6 attempted this arm,
grew the fixture a revoke mode and a 58-line test, and reverted the pair on a
snapshot that read 93 extra dark rows — which was the stale-object hazard, not
the change. The revert was over-eager in one respect: it left `revoked` in
`BrokerState` and the `-ERR 'Authorization Violation'` branch in the CONNECT
handler, with **nothing that could ever fill the set**. Round 7 adds the missing
public setter (`FakeBroker::revoke(jwt)`) and one test: a relay that accepts the
generation's own grant and refuses the next mint — a stale relay-side cache,
which is the case the arm exists for. The test asserts the status names
`service_authorization`, that the refused grant was presented **exactly once** (a
retrying lane would present it again on its next 20 ms tick) and that the
renewal lane stopped. It closes the 12 transport rows (319, 327, 330–339) **and**
the 12 fixture rows the refusal path left dark.

**Two single-row flips in files this round did not touch, named.**
`remote-client/src/runtime.rs:1996` (the presence beat's "this session was
replaced, stop beating" `return`) and
`remote-server/src/supervisor/start.rs:989` (`start_slot` answering `Ok` for a
carried invitation) were covered in the `before` snapshot and dark in the `after`
one, on byte-identical source and with unchanged executable counts. Both are
arms whose *ordering* is decided by which of several concurrent tasks runs first
— a beat racing a session swap, and the rebuild in `recovery_tests` (a generation
rebuilt while an unclaimed invitation is still live, which is what takes the
carried-invitation path) racing whatever it rebuilds past. They are recorded as
**noise, to be re-checked**, not as a close
and not as a regression: no row in either file was added, moved or edited by this
round. The same class is why round 5 re-measured its own baseline and round 6
found 2286 where round 5 found 2285.

**What is left in these four files, by line, after the round.**

- `commands.rs` **127**: `55–58`/`60` (the `remote_json_gzip_enabled` arm), `75–77`
  (`in_flight`'s held-mutex arm), `138`/`215`, `343`, **`423–439`** (the
  `command_loop` test-support wrapper the host crate calls — §4.6), `517` (the
  `retire`-absent `pending()` arm), `541`/`547`/`555`/`560` (a command refused
  inside the secure branch), `736`/`739` (the give-up **return** in the
  subscription-ended arm: the loop reaches 5 through the refused-subscribe arm
  first, so the other give-up return needs five *ended* subscriptions),
  `838–845`/`887–900` (binary pages and the handshake refusals), `1440–1460`,
  `1628–1683`.
- `transfer.rs` **4**: `68`, `83`, `137`, `163`.
- `publisher.rs` **43**: `28–30` (`PublisherTiming::new`'s zero-interval
  refusal), `84`, `136`, `167`, `321`, `428`, `433`, `511`, and the catalogue
  lanes `556–567`, `609–619`, `656–663`, `688–697`.
- `supervisor/transport.rs` **19**: `95–96` (the readiness-pause hook, whose only
  user would be a test), `112`, `167`/`169`, `206`/`220`/`228`/`253` (the refresh
  loop's early exits), `423–428` ("the pairing changed under us"), `431–433` (a
  `save` that failed), `454`.

**`transfer.rs:68` is unreachable by construction, and that is a reading, not a
measurement.** `failures` is a `FailureEpisode` owned by the `TransferLoop`
instance, `run(self, …)` consumes the instance, and the only `record(…)` in the
file happens *after* the loop that line 67 precedes — so `recovered()` at 67 can
never return `Some` on a fresh loop. Closing it would need the episode to outlive
one `run`, i.e. a different constructor contract, not a test. It is recorded here
rather than waived (the same standing as `orchestration/tasks`' `local_slot`).
**`83` and `137`** are the closing braces of the two `downloads.next()` drains:
`83`'s arm was entered by the backpressure test (its `reply_to` ran) but llvm-cov
attributes the span end elsewhere, and `137` needs a read still in flight when
the subscription ends — the case a 4-second fixture delay would buy for one row.
**`163`** is the `seal` failure of a transfer reply, the same `error-edge` shape
§4.1 describes.

## 3.8 Round 8 — the publish arms, the refresh exits and the client's three
production arms (136 rows)

Round 8 is the first wave measured under the 2026-12-10 rule
(`docs/testing/coverage-metric.md`), so it carries two readings: the *raw* one
that §2's table is built from, and the **production-line** one that is the metric
from this round on. Both come from the same clean instrumented target (round 6
learned why: `target/llvm-cov-target` deleted before the snapshot, because
`cargo llvm-cov report` merges stale objects and a report built on three rounds
of leftovers invents hundreds of dark rows — this round reproduced that exactly:
a provisional scoped report taken before the delete read `start.rs` at 95 dark,
the clean one at 95 for a different reason and 16 other files at numbers no other
run reproduces).

| snapshot | path | crates | raw `DA:0` | executable |
|---|---|---|---:|---:|
| before | `target/cov8/before.info` (tree `4046f81de`) | all 16 | 1925 | 90 256 |
| after | `target/cov8/r8-final.info` (this round's tree) | all 16 | **1789** | 90 268 |

`before.info` reads 1925 where §2's `r7` column reads 1924 for the same tree: the
difference is one row between two runs of one commit, and it is named here rather
than rounded into the delta. Files with any miss 92 → **91**; the one file that
left is `supervisor/publisher.rs`.

| crate | r7 | r8 | executable r7 → r8 |
|---|---:|---:|---|
| `packages/remote-client` | 330 | **270** | 3 859 → 3 859 |
| `packages/remote-server` | 730 | **654** | 11 912 → 11 923 |
| `packages/remote-protocol` | 1 | 1 | 745 → 746 |
| every other crate | — | unchanged | unchanged |
| **total** | **1925** | **1789** | 90 256 → 90 268 |

| metric (production lines, default run) | before | after |
|---|---:|---:|
| production `DA:0` | 1 802 | **1 666** |
| production executable | 54 090 | 54 101 |
| production line coverage | 96.668 % | **96.921 %** |
| test-only lines excluded | 36 166 | 36 167 |
| ignored-only production lines | 0 | 0 |

The executable count moved +11. Eleven of those lines are the two fixture knobs
and their plumbing in `supervisor/test_support.rs` (`313 → 324` executable, 10
dark both sides, so every new line is executed); the raw lcov adds a twelfth row
in `remote-protocol/src/handshake.rs` (`115 → 116`, 0 dark both sides) that the
classifier does not count, and the before snapshot itself reads 54 089 or 54 090
depending on the recount — one row of emission noise this lane has seen in every
round (§3.8 of round 7). No `#[ignore]` case was run by hand this round, so
`ignored-only` is 0 and there is no auxiliary evidence to report beside the metric.
Both production figures are `line-classes.py --default` on the two snapshots,
with `--repo target/cov8/before-src` (tree `4046f81de`) for the before one:

```bash
python3 scripts/coverage/line-classes.py --default target/cov8/before.info \
    --repo target/cov8/before-src          # production 1802 / 54090
python3 scripts/coverage/line-classes.py --default target/cov8/r8-final.info
                                             # production 1666 / 54101
```

### What closed, by what drove it

| file | r7 | r8 | driven by |
|---|---:|---:|---|
| `supervisor/publisher.rs` | 43 | **0** | `catalog_loop_failure_tests` (4 relay-refusal lanes, a cleared-channel retraction, a read that finishes after control moved, a lane whose epoch was already stale, a store row that is not an object, both heartbeat beats) and `publish_arms_tests` (the ledger bound, the no-installed-device arm, `PublisherTiming::new`'s zero cadence) |
| `supervisor/transport.rs` | 19 | **4** | `renewal_tests` (six lanes: a slot that leaves before the tick, during the mint, a refusal for a slot that left, a mint that fails once and lands, a lane never installed, a store that cannot write) |
| `remote-client/runtime.rs` | 202 | **144** | an upload whose chunk the transport refuses (the condemning arm and the socket close it spawns), an offline renewal pass on an unreadable store, plus round 7's request-failure and channel arms |
| `supervisor.rs`, `secure.rs`, `lifecycle.rs`, `session.rs` | 157 | **137** | not edited: the new tests traverse them (`reset_devices`, `controlling_pair`, a legacy transport's seal/clear path), so their flips (`43→34`, `20→13`, `23→21`, `71→69`) are a side effect of the round's fixtures, not separate work; the other 159 files are identical row for row |

The 33 rows of the four catalogue-lane windows (`556–567`, `609–619`, `656–663`,
`688–697`) and the four relay-refusal lanes all closed on the same tests: each lane
is ended by its own `Err` arm and the packet is proved absent from the broker
(`FakeBroker::published_on`), not from a counter.

The apply/readiness pair (`95`/`96`), the unprovokable `serde_json::to_vec`
edge (`112`) and the span end (`169`) are the four that remain; §4.10 names them.

## 3.9 Round 9 — the command lane's refusals, the five start guards, the drain's lanes (69 rows)

Round 8 closed 136 rows but its two largest targets were untouched: `commands.rs`
(127) and `supervisor/start.rs` (95). Round 9 spends its test budget on those two
and on the client's `ready_push`/condemn arms, and leaves the rest of the three
files enumerated in §4.11 rather than half-written.

| snapshot | path | crates | raw `DA:0` | executable |
|---|---|---|---:|---:|
| before | `target/cov9/before-scoped.info` for the crates, round 8's `r8-final.info` for the lane | 16 | 1789 | 90 268 |
| after | `target/cov9/r9-final.info` (clean target, §3.6) | 16 | **1720** | 90 268 |

| crate | r8 raw | r9 raw | production r8 → r9 | executable |
|---|---:|---:|---:|---:|
| `packages/remote-client` | 270 | **258** | 270 / 3 414 → **258 / 3 414** | 3 414 |
| `packages/remote-server` | 654 | **597** | 621 / 7 626 → **564 / 7 626** | 7 626 |
| **lane** | **1789** | **1720** | 1 666 / 54 101 → **1 597 / 54 101 (97.048 %)** | 90 268 |

`line-classes.py --default` on the clean full snapshot reads production 1 597
missed / 54 101 executable, test-only 123 missed / 36 167 excluded, ignored-only
0 (no `--ignored` run this round). The before side is the scoped snapshot taken
on `be7d69ce5` with `--repo` pointing at a `git archive be7d69ce5` checkout, so
the two crate splits are on the same tree the round started from:

```bash
python3 scripts/coverage/line-classes.py --default target/cov9/r9-scoped2.info \
    --filter packages/remote-client          # 258 / 3414
python3 scripts/coverage/line-classes.py --default target/cov9/r9-scoped2.info \
    --filter packages/remote-server          # 564 / 7626
```

Files with any miss stay at 91: every file this round touched was already on the
list (the one file round 8 removed was `supervisor/publisher.rs`).

### What closed, by what drove it

| file | r8 | r9 | driven by |
|---|---:|---:|---|
| `remote-server/src/commands.rs` | 127 | **82** | `command_refusal_tests` (4 refusals: unparseable payload, command before `secure_ready`, a handshake inside the sealed lane, a record the channel cannot open), the in-flight reply held across its execution, and the first confirmation of an unconfirmed invitation (`handshake_tests`) |
| `remote-server/src/supervisor/start.rs` | 95 | **83** | `start_guards_tests` (5 lanes: installed device without replacement is a no-op, a cancelled start, an active driver blocks promotion, a second retry loop, a runtime reconnect without automatic recovery) |
| `remote-client/src/runtime.rs` | 144 | **132** | `runtime_lane_death_tests` (a request whose subject the transport refuses: the condemning arm and the socket close it spawns, `3109–3116`) and `push_backlog_tests::the_drain_reads_presence_and_control_channels_too` (`572–575`, `578–581`) |

The last test is deliberately a direct `ready_push` unit test, not an integration
burst: with a real `FakeBroker` and four raw subscriptions, two presence and two
state packets make the drain take the presence branch and then the state branch
in the order the loop is written. The round-8-style integration attempt was
flaky (2 of 3) because whether a buffered packet is seen by the drain or by the
parked read is a network race, and a test that asserts on the winner measures the
race, not the loop.

## 3.10 Round 10 — the store-refused binding, the retirement fence and the healthy reset (12 rows)

Round 9 named the states behind three of its open rows; round 10 builds them
instead of describing them. Every test drives the production path with a real
`FakeBroker`: a `MemoryHost` whose credential store refuses the write, a second
`start_slot` with `replace_existing` (so the handoff must use the retirement
fence), and a generation left healthy for the product's own one-minute
threshold.

| snapshot | path | crates | raw `DA:0` | executable |
|---|---|---|---:|---:|
| before | `target/cov10/before-scoped.info` (tree `531707a59`) + round 9's `r9-final.info` for the lane | 16 | 1720 | 90 268 |
| after | `target/cov10/r10-final.info` (clean target, §3.6) | 16 | **1709** | 90 287 |

| crate | r9 | r10 | production r9 → r10 | executable |
|---|---:|---:|---:|---:|
| `packages/remote-client` | 258 | **258** | 258 / 3 414 → **258 / 3 414** | 3 414 |
| `packages/remote-server` | 597 | **586** | 564 / 7 626 → **553 / 7 626** | 7 626 |
| **lane** | **1720** | **1709** | 1 597 / 54 101 → **1 586 / 54 115 (97.069 %)** | 90 287 |

The round-9 merge recorded the server at 564; this round's own scoped baseline
on the same tree `531707a59` reads **565**, so the delta is quoted against 565
and the lane delta is quoted against round 9's clean full snapshot (`r9-final`,
1 597 production misses). The extra row is `supervisor/start.rs:1021`, which
llvm-cov attributes to a region only under this run's scheduling — the one-row
emission noise this lane has named in every round since §3.6.

The executable count rose 19 (90 268 → 90 287): 14 production rows and 5
test-only rows, all from the new test modules, every one executed. The snapshot
was taken before the healthy-reset test's wait was widened from 62 s to 66 s for
margin; that edit changes one integer literal in a `#[cfg(test)]` module and no
`DA` row. Recompute
(the campaign's command names `coverage/tools/line-classes.py`; in this checkout
the tool is `scripts/coverage/line-classes.py`):

```bash
cd /Users/geilige/future-os/.worktrees/cov2-rest10
python3 scripts/coverage/line-classes.py --default target/cov10/r10-final.info \
    --filter packages/remote-client --repo .      # 258 / 3414
python3 scripts/coverage/line-classes.py --default target/cov10/r10-final.info \
    --filter packages/remote-server --repo .      # 553 / 7626
python3 scripts/coverage/line-classes.py --default target/cov10/r10-final.info
                                                  # 1586 / 54115
```

### What closed, by what drove it

| file | r9 | r10 | driven by |
|---|---:|---:|---|
| `remote-server/src/commands.rs:1397–1399` | 3 | **0** | `handshake_tests::a_confirmation_the_store_refuses_is_answered_with_the_store_error`: an unconfirmed invitation (a paired slot whose confirmed flag is still false), `MemoryHost::save_fails` set after the challenge, then the signed confirmation. The reply is `success: false` carrying the store's own message, `saves` is 1 (the write was attempted), and the slot stays unconfirmed. |
| `remote-server/src/supervisor/start.rs:740` | 1 | **0** | `start_guards_tests::a_replacement_retires_the_installed_command_loop`: the first generation carries `command_retire: Some(..)` (asserted before the replacement), the second `start_slot` replaces it, and `start_slot` returns only after the handoff sent the retire and the old loop completed. The `else { abort() }` arm is not what ran. |
| `remote-server/src/supervisor/start.rs:1204–1210` | 7 | **0** | `start_guards_tests::a_generation_healthy_for_a_minute_clears_its_reconnect_budget`: a **real ~66-second wait** on the product's one-second health lap, with the budget primed to 3 and the failure window primed to now. Both are 0 afterwards. No clock is injected: the crate has no paused-time seam, and faking the lap would not be measuring the loop. |
| `remote-server/src/supervisor/start.rs:1021` | 1 | **0** | a side effect of the same round — the restart projection's success arm ran while the replacement/health tests drove the handoff; it is reported as a flip the round observed, not as work aimed at it. |

## 3.11 Round 11 — the TTL sweep, a flaky test found under load, and the terminal ledger

Round 11 closed rows in `remote-server` only, and it found a pre-existing flake
on the way.

**What closed (34 rows, `remote-server`).** Six tests, all driving states a device
can cause:

- **reply-slot expiry** — `a_reply_slot_expires_so_a_duplicate_runs_again_after_the_ttl`
  (`supervisor/command_refusal_tests.rs`) installs a test-only `QuickReplyExecutor`
  (150 ms TTL) over `BridgeExecutor` and asserts `business_calls` at 1, 1 and 2
  across a 400 ms wait; `a_cached_reply_is_retired_when_its_ttl_elapses`
  (`command_tests.rs`) asserts the slot is gone rather than duplicated. Together
  they drive the expiry sweep (`commands.rs:838–845`).
- **plaintext on a sealed connection** —
  `a_plaintext_command_on_a_sealed_connection_is_refused_by_the_handshake`
  drives the sealed lane's refusal arms (`commands.rs:628, 647–650, 662, 666–667`).
- **unpair outcomes** — `an_unpair_finishing_after_its_epoch_went_away_never_reaches_the_book`
  and `an_unpair_the_book_refuses_is_logged_once_and_not_retried`
  (`context_tests.rs`) close `commands.rs:1191, 1194`.
- **an unreadable seed** — `a_handshake_for_a_pairing_whose_seed_is_unreadable_is_refused_by_name`
  closes `commands.rs:1208–1210, 1281`.
- **the page bounds** — the bounds test in `context_tests.rs` pins a frame-sized
  page, a page past the frame bound, and the base64 fallback, closing
  `commands.rs:1594–1596`.

**What it found (a test that waited on the wrong thing).**
`renewal_tests::a_renewed_grant_replaces_the_generation` waited for the renewed
JWT on the broker and then asserted the installed deadline on the next line. The
socket presents the grant before the bookkeeping writes the deadline, so under a
loaded full lane (two other coverage lanes were running on this machine) the
test read the state in that gap and failed — the round's first full-lane run,
`r11-final.info`, is that failure. It now waits for both and reports both if
they never arrive; the assertion after the loop is unchanged. `cargo fmt` also
re-wrapped four test files from earlier rounds that had landed unformatted; the
change is whitespace only (`git diff -w` shows the same line counts).

| snapshot | path | raw `DA:0` | executable |
|---|---|---:|---:|
| round-10 final | `r10-final.info` | 1709 | 90 287 |
| round 11, own baseline (`a2b6f65b1`) | `r11-base.info`, scoped | — | — |
| round-11 final (clean target) | `target/cov11/r11-final2.info` | **1675** | 90 314 |

Production metric (`scripts/coverage/line-classes.py --default`; classifier
untouched):

| crate | production `DA:0` / executable | round 10 |
|---|---:|---:|
| `remote-client` | **258 / 3 414** | 258 / 3 414 |
| `remote-server` | **519 / 7 653** | 553 / 7 626 |
| lane | **1 552 / 54 142 = 97.134 %** | 1 586 / 54 115 = 97.069 % |

Test-only excluded 123 missed / 36 172 executable (one more row than round 10:
the fixed test's extra braced lines). Files with any miss unchanged at 91.

Recompute:

```bash
awk -F'[:,]' '/^DA:/{n++; if($3+0==0)z++} END{print z+0, n+0}' target/cov11/r11-final2.info
python3 scripts/coverage/line-classes.py --default target/cov11/r11-final2.info --filter packages/remote-client --repo .
python3 scripts/coverage/line-classes.py --default target/cov11/r11-final2.info --filter packages/remote-server --repo .
python3 scripts/coverage/line-classes.py --default target/cov11/r11-final2.info --repo .
```

The row-by-row terminal classification is §4.13.

## 4. Residual rows, by class

### 4.1 `error-edge` — 173 lines (round-1 classification, not re-run since)

**This class was classified once, against `coverage/2026-12/rest/after.info`
(round 1). Rounds 2 and 3 did not re-run `classify.py`, so the count below is not
a claim about the current 2849 rows** — it says how many rows of that snapshot
were artifacts of where llvm-cov places an error edge, and the mechanism has not
changed since.

Mechanism, verbatim from the construct: the line's own text is only the closing
`)?;` (or the `}` / span end of an `if` body that returns), so its region is the
`?`-error edge or the span end. The statement it closes executed — the LCOV
record for the *preceding* line carries the count.

Evidence is per line and machine-checkable: `coverage/2026-12/rest/after-classified.json`
lists every row with `file`, `line`, `text`, `prev` (count of line − 1) and
`next`. A row is in this class only when `prev` or `next` is non-zero, and the
control is the statement itself: e.g. `orchestration/tasks/src/store.rs:435` is
`)?;` closing `execute_batch(pragmas)` at 431–434 (**44**), and
`packages/app-settings/src/lib.rs:465` is `)?;` closing `execute_batch` at 460–464.

Largest groups: `orchestration/goal/src/console.rs` 19,
`orchestration/fusion/src/store.rs` 18, `packages/app-settings/src/lib.rs` 11,
`packages/app-workspaces/src/lib.rs` 11, `packages/remote-client/src/runtime.rs` 11,
`packages/remote-server/src/supervisor/start.rs` 6, `packages/rpc/src/transport.rs` 6,
`orchestration/tasks/src/store.rs` 5, `packages/http/src/dns/query.rs` 5.

This class is **not** claimed as unreachable code: it is a measurement artifact of
where llvm-cov puts the error edge, and it disappears from the count the moment
the enclosing call can be made to fail in a test. Where a failure is cheap to
provoke (a bad path, a refused syscall) the next wave should provoke it; where it
needs an interposer it stays an artifact.

### 4.2 `platform-unmeasured` — 4 lines, `future-fd`

| file:line | mechanism | control |
|---|---|---|
| `packages/fd/src/lib.rs:82` | `None => "n/a".into()` — the `open_fds()` arm of `Budget::line`. `open_fds` is `#[cfg(not(unix))]`-None here, `#[cfg(unix)]`-`Some` on this host (source lines 197–216), so no input selects it on macOS. | `windows_tests::the_budget_is_reported_as_not_applicable` (`#[cfg(all(test, not(unix)))]`, same file) asserts this arm. |
| `packages/fd/src/lib.rs:116` | `return Budget::unsupported();` — the `let Some(before) = limits() else` arm of `ensure_fd_headroom`; the unix `limits()` always answers `Some`. | same test |
| `packages/fd/src/lib.rs:208` | `None => "n/a".into()` — `limits()` arm of `open_failure_detail`. | same test |
| `packages/fd/src/lib.rs:212` | `None => "n/a".into()` — `open_fds()` arm of `open_failure_detail`. | same test |

Each is a real branch with a real test on the other side of the `cfg`; the
measured platform simply cannot build the arm that fails.

### 4.3 `assertion-message` — 4 lines

| file:line | mechanism | control |
|---|---|---|
| `packages/fd/src/lib.rs:298` | `String::from_utf8_lossy(&output.stderr)` — an argument of the `assert!` that guards the child-process limit test. Arguments of `assert!` are evaluated **only when the assertion fails**. | `reexec_test`, which passes |
| `packages/fd/src/lib.rs:392`, `:397` | `budget.line()` — same: the message of two passing assertions. | `a_hard_limit_below_the_budget_is_respected` |
| `packages/app-settings/src/lib.rs:1625` | `kind.accepted()` — message argument of a passing assertion. | `every_value_kind_documents_exactly_what_it_accepts` |

A passing assertion never evaluates its message, so these lines cannot be
executed by any green run. They are the one class where "unreachable while the
suite is green" is literally true.

### 4.4 OPEN — what remains, by crate

No waiver is claimed for any of these; each is coverable work. Counts are the
`r7` column of §2; the per-file counts inside each row are round 7's
(`target/cov7/after.info`) for the two package crates and round 6's for the rest,
which round 7 did not touch (their files are byte-identical between the two
snapshots — round 7's two single-row flips, `runtime.rs:1996` and
`start.rs:989`, are inside files it did not edit and are recorded in §3.7).

| crate | open | state and next step |
|---|---:|---|
| `packages/remote-server` | 729 | `commands.rs` (**127**: the `command_loop_with_ready` resubscribe arm and the subscription-ended tail are now driven by `lane_giveup_tests` (§3.7); what remains is the `retire`-absent `pending()` arm 517, the secure-branch refusals 541/547/555/560, the second give-up return 739 (five *ended* subscriptions, not five refused ones), the `command_loop` test-support wrapper 423–439 (§4.6), binary pages 838–845 and the handshake refusals 887–900), `supervisor/start.rs` (**96**: the `watch_generation` cooldown sleeps and the healthy reset — §3.5 records why those are not worth a 30-second test — plus 989, one row that flipped dark this round without the file changing, §3.7), `commands/test_support.rs` (**92** — §4.6: the host crate's fixture surface, measured there), `supervisor/publisher.rs` (**43**: `PublisherTiming::new`'s zero refusal 28–30, the catalogue lanes 556–567/609–619/656–663/688–697; the queue-full and offline arms are now driven, §3.7), `supervisor.rs` (43: the supervisor's own dispatch arms), `fake_broker.rs` (**38**: fixture code inside a measured crate — `revoke` and the CONNECT refusal are now executed, §3.7; the rest is fixture surface the lane cannot drive from outside it), `supervisor/shutdown.rs` (37), `lean.rs` (32), `services.rs` (26), `supervisor/runtime.rs` (24), `lifecycle.rs` (23), `secure.rs` (20), `supervisor/transport.rs` (**19**: the refresh loop's early exits 206/220/228/253, the "pairing changed under us" abort 423–428, the `save` failure 431–433, the readiness pause 95–96; AU001 319/327/330–339 is now measured, §3.7), `connection.rs` (17), `events.rs` (15), `events/coalesce.rs` (16), `transfer.rs` (**4**: 68 is unreachable by construction, 83/137 are span ends, 163 is a seal error edge — §3.7), `supervisor/context.rs` (12), `wire_limits.rs` (12), `tasks.rs` (10), `reply.rs` (4), `error.rs` (3). |
| `packages/remote-client` | 329 | **Round 7 did not touch this crate.** `runtime.rs` (**201**): `on_transport_failure` 20, `handle_push` 17, `register_transfer_chunk`'s *test seam* 19 (the production `register_transfer_chunk` is covered by the pull path), `apply_visible_lane` 16, `renew_lapsed_offline_grants` 16, `send_request_bound`/`request_at` 20, the 21 rows the base commit's restored helpers added (§3.6), and the `testing::apply_visible_lane` wrapper 14 (§4.6); `session.rs` (71: `for_test`/`client_for_test`/`exchange_for_test` 26 are §4.6, the rest are error arms); `transfer.rs` (36: the three `*_for_test` seams — class C); `host.rs` (15/15); `tasks.rs` (6). |
| `packages/rpc` | 319 | 16 files, each with one or two untested helpers (`supervision.rs` 55, `transport.rs` 42, `storage.rs` 40, `shell_result.rs` 26, `history.rs` 26, …). Mechanical: one test per file. This is now the largest untouched block in the lane. |
| `orchestration/goal` | 175 | `console.rs` (93) plus 15 integration suites' worth of edge arms; the crate has 70 test files already, so this is thin per-file work. |
| `orchestration/fusion` | 130 | `files.rs` (52: snapshot write/read edges), `store.rs` (32), `resilience.rs` (38), `config.rs`/`types.rs` (12/13). |
| `packages/relay-endpoint` | 66 | The custom-DNS branches of `for_connect` need `future_http::dns::is_custom()` to be true, and that plan is a process-global `OnceLock` built from the environment at first use (`packages/http/src/dns/mod.rs:141`). Re-planning it in-process would need `set_var`, which the house rules forbid, so **this needs a seam** (`for_connect_with(plan, …)`) rather than a test. The TLS verifier methods (240–262) need a real handshake. |
| `packages/http` | 58 | `dns/query.rs` (28: DNS packet edge cases — malformed/truncated responses are constructible from bytes), plus resolver branches behind the same global plan as above. |
| `packages/logging` | 38 | `lib.rs` (33) is `prepare()`/`FileGuard` around a process-global `STATE: OnceLock` installed once per process: the `verbose` profile arm and the failure arms cannot be reached in a process that already prepared. Needs the same seam treatment, or a dedicated test **binary** per arm (the pattern `remote-protocol/tests/no_sink_diagnostics.rs` uses). `file.rs` (5) is `RollingFile`'s remove/rename error arms. |
| `channels` | 26 | 8 rows are the round-2b ledger (`docs/architecture/channels-test-coverage.md` §10.4) and are **not** re-classified here; the rest are error-edge and small OPEN arms in `bridge/{queue,sink}.rs`, `config.rs`, `lib.rs`, `test_support.rs`. |
| `packages/app-workspaces` | 25 | `329–332` is the concurrent-create adoption path (needs a racing writer at the exact moment the `INSERT … WHERE NOT EXISTS` reports 0 rows); `618` is a `_ => unreachable!` arm whose match only sees the two variants the code above returned. Both need a seam or are unreachable by construction; recorded here rather than waived because the evidence is a reading of the code, not a measurement. |
| `packages/app-settings` | 13 | `473`: the non-`NotFound` IO error of the restore-sentinel `symlink_metadata` — needs a parent directory this process cannot stat. |
| `packages/fd` | 8 | The four `platform-unmeasured` rows of §4.2 plus the four `assertion-message` rows of §4.3. |
| `orchestration/tasks` | 6 | `kernel.rs:501`: `local_slot`'s `None` after `MAX_GAP_DAYS`. A civil DST gap is one day by construction; no `chrono-tz` zone has a multi-day gap, so the loop bound is defensive. Evidence is a property of the data, not a measurement — recorded as OPEN, not waived. |
| `packages/remote-protocol` | 1 | one artifact row. |

### 4.5 The two package crates, by what blocks them (round-4 classification)

Round 4 was asked whether the largest remaining blocks need a real NATS server.
They do not: the fixture broker already is a real broker on loopback, and the
only gap was its *lifetime* (§3.4). What remains divides as follows — counts are
from `target/cov4/lane-after.info`.

| class | meaning | rows | minimum harness |
|---|---|---|---|
| **A** | reachable, but blocked on one fixture capability that does not exist yet | `commands.rs` resubscribe/give-up arms (53), `publisher.rs` queue-full arm (`event_tx.try_send` refused) | **One** capability each: a broker that can stay down long enough for the bridge's own client to exceed `NATS_RECONNECT_BUDGET` (1) and end its subscription — `FakeBroker::hold_down(d)` beside the existing `restart_at` — and a publisher whose drain is paused long enough to saturate a bounded `event_tx` (already have `catalog_pause` for the catalogue side; this needs the same for the event queue). |
| **B** | reachable today with the fixtures as they are, not yet written | `commands.rs` `handle_command_inner` 38 / `handle_pair_handshake_confirm` 25 / singleflight 21 / binary pages 30, `transport.rs` 95, `status.rs` 92, server `transfer.rs` 93, `start.rs` `spawn_web_reconnect` 44 (needs `validation_enabled()` + `bind_validation` failing), `runtime.rs` `on_transport_failure` 19 / `apply_visible_lane` 16 / `renew_lapsed_offline_grants` 16 / `handle_push` 17 / `send_request_bound`+`request_at` 20 | none |
| **C** | test seams: one-line forwarders whose only caller is a test | `runtime.rs` `spawn_fixture_stream` 29, `register_chunk` 19, `stream_attaches_for_test` 11, `close_socket_for_test` 10, `stamp_live_for_test` 7, `forget_chunk` 7, `abort_supervisors_for_test` 6, `stop_stream_for_test` 6, `inject_connection_loss_for_test` 5; `session.rs`/`transfer.rs` `*_for_test`; `host.rs` 15/15 | deleting them, or a caller that drives the production path they bypass |
| **D** | needs a fixture that does not exist and would measure test-only or unreachable code | `fake_broker.rs` 50 (fixture code inside a measured crate — the metric counts it, the lane cannot drive it from outside), `services.rs` 26, `lean.rs` edges 32 | a `test-support` feature split so fixture code stops being counted, or per-arm test binaries |

The C rows are 90 of the client crate's 389 and the round explicitly did **not**
chase them: calling a forwarder once moves the number without measuring a
behaviour. They are listed as work, not as closed, and the two honest ways out
are deleting them (as round 3 and round 4 each did for three and twelve) or
occasionally replacing one with a test of the production path it short-circuits.

### 4.6 `other-lane` — rows whose only caller is measured by another lane

Round 5 adds this class, and it is a waiver with a consumer named in the repo
rather than a reading of the code. Each of these lines is live code with a real
test driving it — in `future-host` or in `tests/remote-interop`, neither of which
is one of the 16 crates this lane builds. The evidence is a grep for the item's
only call sites, quoted here, so a reader can check the claim without running
anything.

| file:rows | count | only consumer | why it is dark here |
|---|---:|---|---|
| `remote-server/src/commands/test_support.rs` (whole module) | 92 of 95 | `host/src/remote/commands.rs:42` — `use future_remote_server::commands::{command_loop, test_support};` then `set_business` (:286), `reply_ttl` (:3697, :3734, :3755), `insert_reply_slot` (:3730, :5119), `pending_count` (:5184, :5208), `insert_pending` (:5264), `handle_command` (:5093, :5418, :5473), `handle_command_singleflight` (:5135), `handle_pair_handshake_confirm` (:5294), `publish_reply_payload` (:5362), `finish_phone_unpair` (:5510, :5525) | the module is the *host* crate's test seam, compiled into this crate only because the dispatchers it forwards to are private here. The 3 covered rows are `with_gzip`'s, which `commands/context_tests.rs` calls. This is not a hypothesis: round 4 deleted twelve of these forwarders and the next commit on `dev-huichen` (`0b4dd71ca`) restored them because `host`'s command tests use them, so deleting them again would be a merge-time break, not a measurement win. Round 6 removed the two that had no caller left (`reply_gzip_allowed`, `encode_reply_payload`, 98 → 92) and **measured** the rest instead of citing a grep: `cargo llvm-cov -p future-host --lib` over the same instrumented objects (`target/cov6/host-support3.info`) reads this file at **3 `DA:0` of 95**, the three being `with_gzip`'s. |
| `remote-client/src/session.rs` `client_for_test` (577–579), `PeerSession::for_test` (589–604) | 19 | `host/src/remote_peer/runtime.rs:518`, `tests/remote-interop/tests/support/scripted_requests.rs:165` (`PeerSession::for_test`), `:338`, `:417`, `:471` (`client_for_test`) | a session cannot be built without a handshake from inside this crate, which is exactly what `for_test` is for; both callers live outside the lane. |
| `remote-client/src/session.rs` `exchange_for_test` (1590–1596) | 7 | `host/src/remote_peer/session.rs:20–25`, `host/src/remote_peer/runtime.rs:517` | the handshake-failure test needs a socket the test controls; `host` writes that socket. |
| `remote-client/src/runtime.rs` `testing::apply_visible_lane` (3935–3948) | 14 | `tests/remote-interop/tests/support/scripted_requests.rs:611` | the only caller is the interop suite, which is a separate test crate outside the lane. |
| `remote-server/src/fake_broker.rs` | 50 | none — fixture code | recorded in round 4 as class D: the metric counts a fixture that lives in a measured crate and the lane cannot drive from outside it. |

The first row also retires the round-4 note that called these forwarders
"twelve forwarders … removed rather than kept": they were removed, the tree broke
for the host crate's tests, and they came back. What the metric sees in this file
is the *other* lane's fixture surface, and the honest thing to write down is where
it is measured.

### 4.7 Round 5's effect on the round-4 classification

| round-4 class | rows then | after round 5 |
|---|---:|---|
| B — reachable today, not yet written | `start.rs` `spawn_web_reconnect` 44, `status.rs` 92 | `spawn_web_reconnect` **0 dark** (all 44 covered), `status.rs` **76**. The `validation_enabled()` + `bind_validation` fixture §4.5 asked for is `ValidationExecutor` in `supervisor/start_recovery_tests.rs`. |
| C — test seams whose only caller is a test | 90 | **65**: `spawn_fixture_stream` (29) and `inject_connection_loss_for_test` (5) are now driven by `runtime/push_backlog_tests.rs`; `stream_attaches_for_test` (11) and `stamp_live_for_test` (7) deleted; `register_chunk` (19) and the `*_for_test` socket seams are untouched. |
| A — blocked on a fixture capability | 53 + 1 | unchanged; the round-5 work needed no new broker capability. |

### 4.8 Round 6's effect on the classification

| round-4 class | rows then | after round 6 |
|---|---:|---|
| B — reachable today, not yet written | `commands.rs` 216, `transport.rs` 95, `status.rs` 92, server `transfer.rs` 93 | `commands.rs` **157**, `transport.rs` **31**, `status.rs` **0**, `transfer.rs` **20**. The three files that fell are now driven by `transfer_tests`, `reply_carrier_tests`, `command_tests`, `handshake_tests`, `renewal_tests` and `status_tests`; what is left in each is the arms §4.4 lists by line. |
| A — blocked on a fixture capability | 53 + 1 | unchanged in kind, but now the whole of `commands.rs`'s largest group: `command_loop_with_ready` still holds 53 rows, and `FakeBroker::hold_down` — a broker that stays down past `NATS_RECONNECT_BUDGET` — is still the one capability that would open them. The `AU001` fixture attempt (§3.6) was reverted. |
| C — test seams whose only caller is a test | 65 | unchanged; the client's seams were not touched, and its crate total rose by the 21 rows another crate's helpers brought in. |
| D — fixture code inside a measured crate | `fake_broker.rs` 50, `services.rs` 26, `lean.rs` 32 | the same 50 and 26; `lean.rs` 32. Round 6 added 35 executable lines to `supervisor/test_support.rs` and `pairing_fixture.rs`, 2 of which are dark (a fixture-internal `monitor_agent` and an upload guard) — counted, not waived, and covering them would test the fixture rather than the product. |

### 4.9 Round 7's effect on the classification

| round-4 class | rows then | after round 7 |
|---|---:|---|
| A — blocked on a fixture capability | 53 + 1 | **0 + 0**. Both capabilities turned out to exist: `FakeBroker::shutdown` is a relay that stays down past `NATS_RECONNECT_BUDGET` (round 6 believed it had to be built), and the queue-full arm needed only a synchronous burst on a current-thread runtime. The one genuinely missing piece was a *setter* for the refusal the fixture already implemented, which round 6's revert had removed. §3.7. |
| B — reachable today, not yet written | `commands.rs` 157, `transport.rs` 31, server `transfer.rs` 20 | `commands.rs` **127**, `transport.rs` **19**, `transfer.rs` **4**. What is left is per-line in §3.7 and §4.4. |
| C — test seams whose only caller is a test | 65 | unchanged — round 7 did not touch the client, and deleting a forwarder is a workspace-wide question (§4.6) rather than a per-round one. |
| D — fixture code inside a measured crate | `fake_broker.rs` 50, `services.rs` 26, `lean.rs` 32 | `fake_broker.rs` **38** (the refusal path and `revoke` are now executed), `services.rs` 26, `lean.rs` 32. Round 7 added 9 executable lines to the fixtures, all covered. |

### 4.10 Round 8's effect, and the four rows it leaves in `transport.rs`

| round-4 class | rows then | after round 8 |
|---|---:|---|
| B — reachable today, not yet written | `commands.rs` 127, `transport.rs` 19, server `transfer.rs` 4, `remote-client/runtime.rs` 202 | `commands.rs` **127** (untouched), `transport.rs` **4**, `transfer.rs` **4** (64/83/137/163, unchanged by design, §4.4), `runtime.rs` **144**. |
| C — test seams whose only caller is a test | 65 | **+19 named, none closed**: `remote-client/runtime.rs:3310–3329` (`register_chunk`) is behind `#[cfg(any(test, feature = "test-support"))]` and is counted as production by the classifier, which only recognises `#[cfg(test)]`. Same for the two rows below. |
| D — fixture code inside a measured crate | `fake_broker.rs` 38, `services.rs` 26, `lean.rs` 32 | unchanged; round 8's two knobs are `+12` executable lines in `supervisor/test_support.rs`, all executed (`test_support.rs` is still 10 dark of 324). |

The four rows left in `supervisor/transport.rs`, each with its mechanism and its
control. None is closed by a test in this lane:

| file:line | text | mechanism | control |
|---|---|---|---|
| `transport.rs:95` | `let _ = entered.send(());` | inside `#[cfg(any(test, feature = "test-support"))]`; the only writer of `hooks.readiness_pause` in the workspace is `host/src/remote/tests.rs:905`, in `stop_during_readiness_cancels_candidate_before_a_new_start`. `entered_rx` firing **is** line 95, so the host lane executes it and this one cannot. | that test: it waits 5 s on `entered_rx` and fails if it does not arrive. |
| `transport.rs:96` | `let _ = release.await;` | the same hook's *release* half. The host test asserts `release_tx.send(())` is **Err** — the readiness future is cancelled at this await, so the row is entered and never completes. No test in the workspace releases it. | same test asserts the cancellation (`send` is `Err`, phase is not `Ready`); the row is reachable by a host-lane test that releases instead, so it is **OPEN in the host lane**, not unreachable. |
| `transport.rs:112` | `serde_json::to_vec(&self.light_presence_payload(…))?` | the `?` on a `serde_json::Error` from serialising a `Value`, which cannot fail: a `Value` holds no NaN/Infinity and no non-string map keys, the two inputs `to_vec` rejects. `error-edge`, §4.1. | the same expression's success path is `transport.rs:114` at 167 hits, and the packet it builds is what `carried(…)`/`stays_quiet(…)` read. |
| `transport.rs:169` | `}` closing `if let Some(installed) = installed {` | span end: the block ran 144 times (`:165`), the failure arm once (`:167`), and the loop after it 417 times (`:171`), but llvm-cov gives the brace its own region with count 0. `error-edge`/span-end, §4.1. | `:165` = 144, `:167` = 1, `:171` = 417 in `r8-final.info`. |

**The three client arms of the ticket, and the four rows inside them that stay.**
`on_transport_failure` (3184), `handle_push` (2607) and
`renew_lapsed_offline_grants` (2151) came in at 20 / 17 / 16 dark rows and leave
with 1 / 2 / 1. The four are all guards or braces, and each is stated rather than
waved at:

| file:line | text | why it is still dark |
|---|---|---|
| `runtime.rs:2153` | `return;` | `if self.is_stopped() { return; }` at the top of the renewal pass. Every fixture that reaches the pass is running; producing a stopped runtime *and then* calling the pass means racing `shutdown()`, which the pass itself checks again below (2164) with a live socket. `error-edge`. |
| `runtime.rs:2620` | `return;` | `handle_push`'s "the client or this desktop was stopped between the subscription and the message" guard. The channel is already unsubscribed when a desktop is stopped, so a push cannot arrive for a stopped slot unless the fixture delivers one to a dead subscription — the fixture would have to hand-write the subscription, which measures the fixture. |
| `runtime.rs:2625` | `return;` | the sibling guard: the push arrived over a channel that is no longer the live one for that desktop (a reconnect won the race). Same shape, same problem: the only way to arrive here is to push to a channel the runtime already replaced. |
| `runtime.rs:3221` | `}` | span end of the `if let Some(session)` block that spawns `close_socket`; the block ran (3214–3219 are covered by `an_upload_chunk_the_transport_refuses_drops_the_session`), but llvm-cov gives the brace its own region at count 0. `span-end`, §4.1. |

**The classification question this round raises.** Rule 1 of the metric is that
test-only code leaves the denominator. `#[cfg(any(test, feature = "test-support"))]`
is test-only code by intent — it exists so *other crates'* tests can drive a
production path — but `line-classes.py` recognises only `#[cfg(test)]`, so 95/96
here and `register_chunk`'s 19 rows in the client are counted as product lines.
That is 21 of the lane's 1 666 production misses. Widening the classifier is a
metric change and is recorded here as a decision for the supervisor rather than
taken by a round: it would move this lane without a test being written, which is
exactly what rule 3 of `docs/testing/coverage-metric.md` says a reclassification
must not do quietly.

## 4.11 Round 9's C exemptions, and the rows it leaves OPEN

The campaign ruling on `#[cfg(feature = "test-support")]` (2026-12-10, rest lane
round 9, now in `docs/testing/coverage-metric.md`): code behind
`#[cfg(any(test, feature = "test-support"))]` is **production**. The feature is
part of the crate's shipping surface and the desktop enables it, so the lines
stay in the denominator. A line reachable only under the feature is a **class-C
waiver** — mechanism "only compiles under the `test-support` feature, no
production call site" — and the waiver names `file:line` plus the positive
control. Calling a `*_for_test` forwarder from this lane to light such a line is
coverage theatre and was not done; the forwarders below are instead named with
the host-lane test that drives them.

### C — feature-only seams in the three target files (81 rows)

| file:line | rows | mechanism | positive control |
|---|---:|---|---|
| `commands.rs:75–77` (`contains_command`) | 3 | read-only observation for fixtures; **no caller anywhere in the workspace** (grep of `packages/`, `host/`, `desktop/src-tauri/src`) | none — deletion candidate, not a measurement target |
| `commands.rs:423–439` (`command_loop`) | 17 | the four-argument wrapper over `command_loop_with_ready`; **no caller anywhere**, the supervisor calls the `_with_ready` form directly | the same body is executed through `command_loop_with_ready` in every command test |
| `runtime.rs:1094–1124` (`take_session_for_test`, `stamp_live_for_test`, `stream_attaches_for_test`) | 21 | feature-only forwarders; the callers are in the **host lane**, not this crate | `host/src/remote_peer/runtime.rs:366,385` (its `attach_stream`/`take_session` helpers) and `runtime_tests.rs` |
| `runtime.rs:1487–1521` (`abort_supervisors_for_test`, `stop_stream_for_test`, `close_socket_for_test`) | 22 | same; `1521` is the seam's span-end | `host/src/remote_peer/transfer_tests.rs:637,981`, `runtime_tests.rs:12` |
| `runtime.rs:1577–1579` (`forget_connection_for_test`) | 3 | same; `1579` is the span-end | `host/src/remote_peer/runtime.rs:149` and `runtime_tests.rs:1363,1389,1587,1769` |
| `runtime.rs:3310–3329` (`register_chunk`) | 19 | same — this is the seam §4.10 named as a classification question | `host/src/remote_peer/transfer_tests.rs:717,767` |
| `runtime.rs:3358–3364` (`forget_chunk`) | 7 | same, and **no caller anywhere** — the reservation is inserted by `register_chunk` and retired by the waiter's drop | deletion candidate; `register_chunk`'s host tests cover the insert/drop path |
| `runtime.rs:3971–3979` (`apply_visible_lane`) | 9 | the feature-only wrapper; **no caller anywhere**. The inner `super::apply_visible_lane` is the production function | inner function reached at `runtime.rs:2567,2749` in the loop this lane measures |

Fixture modules behind the same feature stay class **D** by location (code that
exists to build fixtures), but under the ruling their lines are production rows
and are listed here so the denominator is not silently widened or narrowed:
`commands/test_support.rs` 92/95, `fake_broker.rs` 38/388, `services.rs` 26/30,
`lean.rs` 14/303, `supervisor/test_support.rs` 10/324.

### OPEN — production rows this round did not reach

`commands.rs` **62** (of 82): `138`, `215`, `343`, `517`, `541`, `593`, `599`,
`628`, `635`, `638`, `647–650`, `662`, `666–667`, `676`, `707`, `710`, `736`,
`739`, `761`, `815`, `838–845`, `887`, `966`, `1010`, `1191`, `1194`,
`1208–1210`, `1281`, `1393`, `1396–1399`, `1428`, `1448`, `1451`, `1536`,
`1540`, `1551–1559`, `1594–1596`, `1636–1638`. The largest coherent groups are
the command-lane retirement arm (`517`: needs a *replacement* generation while
one is installed, which no test in this crate builds), the invitation/confirm
error arms (`1393–1399`), the page-frame fallback (`1594–1596`) and the
`MemoryRuntime`-overriding default `segmented_content` (`1636–1638`, an `Err`
path of a trait the real runtime never takes).

`supervisor/start.rs` **83**: `69`, `140`, `157–158`, `175–176`, `190–195`,
`202`, `219`, `222–224`, `269–270`, `276–277`, `295`, `338`, `357`, `390`,
`429–436`, `583`, `621`, `653`, `656–660`, `675`, `714`, `736`, `740`,
`778–779`, `806`, `864`, `874–875`, `954`, `990`, `1010–1014`, `1077`, `1081`,
`1101`, `1105`, `1154`, `1177`, `1185`, `1204–1210`, `1229–1258`. `1154` is
pinned unreachable: `pairing::error_code` only yields
`network`/`service_authorization`/`account_authorization`/`revoked`/`server`.
`1204–1210` is the 30-second healthy reset and `1229–1258` are the cooldown
sleeps — both need a clock the fixture cannot advance (no paused-time hook in
this supervisor), so they are **OPEN with a mechanism**, not waived.

`runtime.rs` **51** (of 132): `479–483`, `725–731`, `904`, `950`, `1248`,
`1267`, `1324–1369` (the cleanup-timeout arms), `1646`, `1856–1858`, `1908`,
`1959`, `2037`, `2059`, `2079`, `2127`, `2153`, `2289`, `2341`, `2343`, `2380`,
`2391`, `2442`, `2620`, `2625`, `2878–2880`, `2921`, `3078`, `3179`, `3221`,
`3444`, `3450`. Round 8 already stated `2153`, `2620`, `2625`, `3221` (§4.10);
the new ones are mostly `peer_not_connected` guards and cleanup-timeout arms.

None of these rows is waived for being "hard to reach": they are all reachable in
principle by a state the fixtures do not yet build, and the mechanism needed is
named here so the next round starts from the state, not from the line.

## 4.12 Round 10's final rulings, and the seam decision this round was given

### `commands.rs:1396` and `:517` stay open or C-exempt — not waived for being hard

| file:line | text | class | mechanism | control |
|---|---|---|---|---|
| `commands.rs:1396` | `None => return` in `match state.access.commit(epoch, confirm)` | error-edge | the commit refuses because the access epoch moved between the command loop's `access_current()` check and the confirmation's commit — a stop that lands inside the signature verification. Reaching it needs a hook between the check and the commit; none exists in the crate, and adding one to manufacture a race would be a seam built to light a line. | the non-racing case is measured: the loop guard (`commands.rs:530`) drops a command after a stop, and `supervisor/context.rs::binding_persistence_uses_the_callers_existing_commit_boundary` measures `commit` itself |
| `commands.rs:517` | `None => std::future::pending::<()>().await` in the retirement select | **C (feature-only)** | the supervisor always passes `Some(retire)` (`supervisor/transport.rs:68`), so only the unused `command_loop` wrapper (itself feature-only, no caller) reaches the `None` arm | `supervisor/start_guards_tests::a_replacement_retires_the_installed_command_loop` drives the `Some` arm through a real replacement |

### `supervisor/transport.rs` — 4 rows, final

| file:line | text | class | mechanism | control |
|---|---|---|---|---|
| `transport.rs:95` | `let _ = entered.send(());` | C (feature-only) | the readiness-pause hook is behind `#[cfg(any(test, feature = "test-support"))]` and only the host lane drives it; this lane's fixtures never pause readiness | `host/src/remote/tests.rs:905` (`stop_during_readiness_cancels_candidate_before_a_new_start`) waits on `entered_rx`; that wait **is** this line |
| `transport.rs:96` | `let _ = release.await;` | error-edge | the release half: the host test cancels the readiness future at this await, so the line is entered and never completes; no test in the workspace releases it and production has no caller of the hook | the same test asserts `release_tx.send(())` is `Err`; the row stays OPEN in the host lane, not unreachable |
| `transport.rs:112` | `serde_json::to_vec(..)?` | error-edge | the `?` on serialising a `Value`, which cannot fail (no NaN/Infinity, no non-string keys); llvm-cov gives the error region its own zero count at the call's line while the call runs every time | `:111` and `:114` are both at 100 hits in `r10-final.info` |
| `transport.rs:169` | `}` closing `if let Some(installed)` | span-end | the block and the loop after it run; the brace gets its own region at 0 | `:165` 144, `:167` 1, `:171` 417 in the same snapshot |

### `transfer.rs` — 4 rows, final

| file:line | text | class | mechanism | control |
|---|---|---|---|---|
| `transfer.rs:68` | `remote_log!("{line}")` in `failures.recovered()` | error-edge | the transfer lane **returns** on a subscription failure (`:64`), so a later loop only sees `recovered()` after the lane is rebuilt with the failure still recorded; no fixture can fail a `queue_subscribe` without failing the broker for every other lane | `:67` evaluated 101 times with the body at 0; the command lane's equivalent recovery is measured in `renewal_tests` |
| `transfer.rs:83` | `}` closing the concurrency arm's `if let` | span-end | the arm runs (5 times); the brace is a zero-count region | `:81`, `:82` at 5 |
| `transfer.rs:137` | `reply_to(..)` in the final drain | error-edge | the `while let` after the select loop only has items when downloads queued faster than one was consumed and the subscription then ended; the fixture answers each request inline, so the queue never holds a second item at exit | `:136` evaluated 3 times with no item; the select arm `:86–88` is the measured single-download path |
| `transfer.rs:163` | `}` closing `if let Ok(wire)` | span-end | the seal-and-publish arm runs (8 publishes); the brace is a zero-count region | `:162` at 8, `:164` at 17 |

Nothing is left "to be decided" in `transport.rs` or `transfer.rs`: each of the
eight rows now has a class and a measured control.

### The seam decision: C exemption, no deletion

§4.11 named `contains_command`, `command_loop`, `forget_chunk` and the
`apply_visible_lane` wrapper as "deletion candidates". **That recommendation is
withdrawn**, by the campaign owner's ruling for this round: the `*_for_test`
forwarders and the `#[cfg(feature = "test-support")]` accessors are compiled
into the crate and ship with the feature, so they are production code. Deleting
them to raise a percentage is deleting production lines, which this campaign
forbids; calling them from this lane to light their rows is the coverage theatre
§5 rejects. They stay, and their rows stay **C-exempt** with the mechanism
recorded in §4.11. The same applies to the fixture modules listed there
(`commands/test_support.rs`, `fake_broker.rs`, `services.rs`, `lean.rs`,
`supervisor/test_support.rs`): production rows, C/D-exempt by mechanism, never
silently excluded from the denominator.

## 4.13 Round 11: the terminal ledger — every remaining row has a class

Round 11 was given one job: no row may stay "to be decided". At the round's
starting point (811 production rows: `remote-client` 258, `remote-server` 553)
every dark row now belongs to exactly one cluster below, and every cluster has a
terminal class. Eight rows left the list by test (`commands.rs:838–845`, §3.11).

| class | meaning |
|---|---|
| **C** | feature-only seam/accessor: compiled only under `#[cfg(feature = "test-support")]` or `#[cfg(any(test, feature = "test-support"))]` (`lifecycle.rs:15` is the bare feature form), or no production caller (C-by-reachability, §4.12). Mechanism and control are recorded in §4.11/§4.12. |
| **D** | fixture code inside the feature (`#[cfg]` test support, `fake_broker`, `services`, `lean`). |
| **OL** | the only caller is another lane's production or test code; `file:line` recorded. |
| **NC** | no caller anywhere in the workspace; the grep is recorded here. |
| **EE** | error/edge arm whose trigger this lane's fixtures cannot produce (race with a stop, OS power event, a serialization that cannot fail, a broker that never refuses). Control = the named sibling rows in the same snapshot. |
| **SE** | span end / brace region: the block runs, the region after it gets its own zero count. |
| **B** | the state is constructible with this lane's fixtures and is **named**; still work, listed so a next round starts from states, not from an lcov diff. |

**C was audited, not extended.** Every auto-classed C row is inside a
`#[cfg(any(test, feature = "test-support"))]` item (`classify.py` checks the
attribute ancestry of each row). The only manual C rows are
`commands.rs:517`, `commands.rs:1636–1638` and `transport.rs:95`, each with its
reachability argument in §4.12. Round 11 added **no** C row: the eight it closed
were closed by a test, and no row was reclassified to make the list shorter.

### C roster (round-9/10/11, re-verified)

| file | rows | count | mechanism |
|---|---|---:|---|
| `commands.rs` | 75–77, 423–439, 1636–1638 | 23 | feature-only helpers/wrappers, zero production callers; `segmented_content` trait default overridden by every implementor (§4.10) |
| `commands.rs:517` | `None` arm of the retirement select | 1 | `transport.rs:68` always passes `Some` (§4.12) |
| `supervisor/context.rs` | 205–216 | 12 | `record_client_identity` behind the feature |
| `supervisor.rs` | 1119–1137 | 17 | the `RemoteSlotRef` Borrow/`Option` shims, feature-only |
| `supervisor/runtime.rs` | 247–252 | 6 | `spawn_fixture_task` |
| `supervisor/transport.rs` | 95 | 1 | readiness-pause hook, host lane drives it |
| `lifecycle.rs` | 63–84 | 20 | `clear`/`dump` behind the feature |
| `diagnostics.rs` | 268–272 | 5 | `reset_for_test` |
| client `runtime.rs` | 1094–1124, 1487–1521, 1577–1579, 3310–3329, 3358–3364, 3971–3979 | 81 | `*_for_test` accessors and forwarders (§4.11) |
| client `session.rs` | 577–604, 1590–1596 | 26 | `for_test`, `client_for_test`, `exchange_for_test` |
| client `transfer.rs` | 533–553 | 20 | `*_for_test` |
| **total C** | | **212** | |

D (fixture code, production rows, not excluded from the denominator):
`commands/test_support.rs` 92, `fake_broker.rs` 38, `services.rs` 26,
`lean.rs` 14, `supervisor/test_support.rs` 10 = **180**.

OL: `wire_limits.rs:20–25` (6; host `business/history.rs:178`),
`supervisor.rs:591–593` (3; host `remote/mod.rs:92`, `remote/commands.rs:5599`),
`connection.rs:23–26` (4; host `remote/supervisor/state.rs:32`) = **13**.

NC: `diagnostics.rs:262–264` (`impl Default for DropCounters`; every caller uses
`DropCounters::new()`), `error.rs:26–28` (`impl From<String>`; no `?` on a
`String` in the crate), client `host.rs:19–28, 40–44` (the redacting `Debug`
impls of `Claimed`/`Refreshed` — `grep -rn "Claimed\|Refreshed" --include=*.rs
host/src packages desktop/src-tauri/src | grep -i "debug\|format!\|{:?}"` finds
only the definitions, so nothing in the workspace ever formats either type) =
**10**. `session.rs:991–1000` is **not** NC: it is the `Debug for Reply` impl,
whose `Data` arm runs and whose `Page` arm is class B below.

### EE — error/edge arms, with controls

| file:rows | count | mechanism | control |
|---|---:|---|---|
| server `commands.rs` 138, 215 | 2 | identity/presence for a message with no device id; the fixture always names a device | `:132–137`, `:205–212` measured by round-8 tests |
| `commands.rs` 541, 1010 | 2 | a stop landing between the loop's `access_current()` and the spawned command / takeover reply | `:530` measured |
| `commands.rs` 736–739 | 2 | resubscribe budget exhausted; the fake broker fails a lane once, and five consecutive failures is a sustained outage | `:729` |
| `commands.rs` 887, 966 | 2 | early returns of `handle_command_inner` for payloads another arm answers | `:980–987` |
| `commands.rs` 1540, 1551, 1557–1559 | 3 | reply-slot subscriber vanished at answer time / publish of the reply failed | `:1538`, `:1547` |
| `commands.rs` 1396 | 1 | access epoch moved during signature verification (§4.12) | `:530`, `context.rs` |
| server `secure.rs` 81, 537 | 2 | unknown action name in a confirmation; seal passthrough when crypto is disabled | `:76–80`, `:534–536` |
| `supervisor.rs` 631, 649, 696–701, 1269, 1279 | 6 | claim/control-writer/publish arms of a state the guard above already excluded | `:629`, `:667`, `:1256` |
| `supervisor/runtime.rs` 168–170, 205, 262 | 3 | revoke-cleanup log, closed-runtime spawn, shutdown reset re-entry | `:151–167` |
| `supervisor/shutdown.rs` 86, 240, 243, 245–247, 461–480 | 9 | revoke queue failure while unpairing; stop re-entry while stopping; re-pair failure arms | `:74`, `:232`, `:444` |
| `supervisor/shutdown.rs` 325–359 | 17 | the system-resume path: needs an OS power notification, absent in CI | `:320–324` transition computed but never taken |
| `supervisor/start.rs` 190–195, 269–270 | 7 | a start while the supervisor is suspended, or a stop inside the plan loop (stop is driven by the same task) | `:189` guard |
| `supervisor/start.rs` 1229–1258 | 16 | the cooldown waits: an hour cap, or a reconnect window that needs a clock advanced by 60 s+ | `:1219`, `:1238` values |
| `events.rs` 100–132 | 7 | publisher window timeout / channel closed mid-batch | `:84` loop |
| `connection.rs` 130–138 | 6 | connect failure after a TLS bundle is applied | `:114` |
| client `runtime.rs` 479–483, 725–731 | 9 | attach/visible-lane stream error arms; a broker that drops the stream after attach | same fns' success rows |
| client `runtime.rs` 1856–1859, 2878–2880 | 6 | `connect_attempt`/`disconnect` log lines on a failed connect | `:1850`, `:2870` |
| client `session.rs` 683–684, 746–747 | 4 | subscription-flush / publish failure timeouts | `:654`, `:723` |
| client `transfer.rs` 179–181 | 3 | chunk publish failure | `:166` |
| server/client `transport.rs`, `transfer.rs` | 8 | §4.12 rulings | — |

### SE — span ends (each: block runs, brace counts 0)

server: `commands.rs` 343, 676; `events.rs` 78–79; `coalesce.rs` 224;
`transfer.rs` 83, 163; `transport.rs` 169; client: `runtime.rs` 3078, 3221,
1646; `session.rs` 189; `tasks.rs` 42, 59, 85–87; `transfer.rs` 68 → 17 rows.

### B — OPEN, each with the state it needs

| file | rows | state needed |
|---|---|---|
| server `commands.rs` | 593, 599, 635, 638 | a sealed command on an endpoint built without an access epoch (`access_epoch: None`) |
| `commands.rs` | 707, 710 | a takeover when a previous controller exists: announce `standby` to the old holder, then `active` |
| `commands.rs` | 761, 815 | the singleflight path: two commands with the same id in flight |
| `commands.rs` | 1393, 1428, 1448, 1451 | confirm with `prev` absent / a presence-carrying confirm / a takeover announced from the confirm path |
| `commands.rs` | 1536, 1554 | a duplicate command while the first reply is still pending |

| server `start.rs` | 583, 621, 653–660, 675, 714, 736, 778–779, 806 | the slot-plan arms: invitation carried in, slot already registered, plan refused |
| `start.rs` | 69, 140, 157–158 | a start carrying an invitation for a device the store no longer knows |
| `start.rs` | 202, 231, 274–277, 295 | a non-replace start atop an active runtime; an empty plan; a per-plan start failure |
| `start.rs` | 338, 357, 390 | add-device generation arms |
| `start.rs` | 429–436 | a carried invitation on the slot plan |
| `start.rs` | 864, 874–875 | the retry loop exhausting |
| `start.rs` | 954, 990, 1010, 1013–1014 | re-arm/restart arms |
| `start.rs` | 1077, 1081, 1101, 1105 | web-reconnect arms |
| `start.rs` | 1154 | pinned: `pairing::error_code` maps only five variants (§4.11) |
| `start.rs` | 1177, 1185 | generation-watch re-entry |
| `supervisor.rs` | 381, 562, 612, 1230–1233 | catalogue guard; `held_by_another` when the holder is known; `controlling_pair` with an empty map; holder payload with identity |
| `supervisor/context.rs` | — | (all C) |
| `supervisor/runtime.rs` | 49–51, 116, 138, 141–148 | bind-validation default; `note_client_device` arms |
| `supervisor/shutdown.rs` | 122, 253–257, 417 | `unpair_slot` `None`; mobile-disconnect notification; owner clear |
| `secure.rs` | 206–212, 245, 291, 375 | pre-key open; active session; oversized refusal |
| `events/coalesce.rs` | 275–279, 301, 327–336 | same-offset fragments; stall + merge |
| `tasks.rs` | 43, 57–58, 81–83, 91–93, 128 | join/panic arms of the task table |
| `lease.rs`, `pairing.rs` | — | none dark |
| client `runtime.rs` | 904, 950, 1248, 1267, 1646, 1908, 1959, 2037, 2059, 2079, 2127, 2153, 2289, 2341, 2343, 2380, 2391, 2442, 2620, 2625, 2921, 3179 | `Some(bytes)`/page-shape guards; `peer_not_connected` for transfer without a session; rotation-worker early returns and next-check `None`; renewal no-op; `handle_push` for an unknown generation/stale packet; unpair errors; run id override |
| client `runtime.rs` | 1324–1369 | shutdown cleanup timeouts and the socket close |
| client `session.rs` | 626, 907–914, 1244–1308, 1482–1484 | `is_connected`; multi-frame exchange; bad stored key / connect / subscribe failures; handshake refusal message |
| client `session.rs` | 963, 971, 982, 995–998 | a **page** reply (`Reply::Page`): `data()`/`into_data()`/`into_page()`/`Debug` Page arms — every current fixture answer is inline `Data` |
| client `tasks.rs` | 42, 57, 59, 85–87 | join arms |
| client `transfer.rs` | 212–213, 409–413, 523–528 | missing chunk; fetch error mapping; finish_download failure |

### What this ledger claims

1. **No row is undecided.** Each dark row in `r11-final.info` matches exactly one
   cluster above; the cluster files used to build this table are the same ones
   the numbers were recounted from (`target/cov11/clusters-*.txt`).
2. **C is minimal and evidenced.** 212 C + 180 D + 13 OL + 10 NC = 415 of the
   1 552 production dark rows; the rest are EE/SE/B, each with a mechanism or a
   named state — none is undecided.
3. **B is work, not a waiver.** It is the only class that can be closed without a
   new production seam, and its rows are grouped by the state that closes them,
   so the next round opens with a list of fixtures instead of a diff.
4. **Nothing was faked.** No `assert!(true)`, no `#[ignore]`, no seam added to
   make a line reachable, no `*_for_test` call to light a forwarder.

## 4.14 Round 12: the frame carrier, the stale pointer, and the seven hundred and forty-five

Round 12 was given the A class by per-file rank and a terminal class for
everything it did not close. A was §4.5's name for a row that is *reachable but
blocked on one fixture capability that does not exist yet*. Every row this round
closed was exactly that: `Reply::Page` is what the server sends when an answer
does not fit an inline body, and the client could not be handed those bytes
because the fixture's only answer shape was an inline JSON document. The round
built that capability — `Desktop::frames` in `broker_fixture_tests.rs`, answered
by `serve_frames()` through `future_remote_protocol::json::encode_binary_frame`
and `future_remote_server::reply::encode_binary_reply_payload_with_gzip`, the two
calls `commands::encode_page_frame` itself makes — and closed the rows behind it.
**A is now empty**: no row in this lane waits on a fixture capability. What
remains is B (reachable with today's fixtures, not yet written: 92 rows, each
named below), C, D, OL, NC, EE and SE.

The frame capability is also why the numbers moved the way they did, and why
`before` had to be re-measured instead of carried over (§1 is the rule): round 11
ended at 1 552 / 54 142, this worktree's own `before` reads 1 551 / 54 142.

| snapshot | path | raw `DA:0` | executable | wall |
|---|---|---:|---:|---:|
| round 11 final | `target/cov11/r11-final2.info` | 1 675 | 90 314 | — |
| round 12 before (`1410ff16f`, pristine source) | `target/cov12/before.info` | **1 674** | 90 314 | 431 s |
| round 12 final (clean `target/llvm-cov-target`) | `target/cov12/final.info` | **1 643** | 90 337 | 322 s |

Production metric (`scripts/coverage/line-classes.py --default`, classifier
untouched), before and after:

| crate | after | before |
|---|---:|---:|
| `remote-client` | **231 / 3 437** | 258 / 3 414 |
| `remote-server` | **514 / 7 653** | 518 / 7 653 |
| lane | **1 520 / 54 165 = 97.194 %** | 1 551 / 54 142 = 97.137 % |

Test-only excluded 123 missed / 36 172 executable in both snapshots. Files with
any miss 86 in both.

**One artifact, stated rather than hidden.** The production denominator grew by
23 lines. They are the new cases in `remote-client/src/session.rs`, whose test
module is `#[cfg(all(test, not(miri)))]` — `line-classes.py` recognises a bare
`#[cfg(test)]` only, so that module is *production* under the rule this lane
publishes. The 23 rows are executed (they add no miss), so the ratio moves in the
metric's own terms; the rule, not the round, decides that, and §4.10 is why a
round does not quietly widen the classifier while quoting a number.

**The `before` column is measured on pristine source.** `line-classes.py` reads
the file on disk at the `SF:` path to find `#[cfg(test)]` spans, so classifying an
old snapshot against an edited tree silently re-splits the same rows. The
procedure, which anyone can repeat:

```bash
for f in broker_fixture_tests.rs read_page_tests.rs runtime_broker_tests.rs session.rs; do
  cp packages/remote-client/src/$f /tmp/keep/$f; done
cp packages/remote-server/src/supervisor/handshake_tests.rs /tmp/keep/
git checkout -- packages/remote-client/src/{broker_fixture_tests,read_page_tests,runtime_broker_tests,session}.rs \
    packages/remote-server/src/supervisor/handshake_tests.rs
python3 scripts/coverage/line-classes.py --default target/cov12/before.info --repo .   # 1 551 / 54 142
python3 scripts/coverage/line-classes.py --default target/cov12/before.info --repo . \
    --filter packages/remote-client                                                  # 258 / 3 414
cp /tmp/keep/*.rs back; git status --short                                              # the same five M files
```

### What closed (31 rows, `opened=0`)

Every row is inside the two package crates; no other file in the lane changed a
zero. `diffdark.py` prints `TOTAL closed=31 opened=0`, so no line moved into the
dark set while these left it.

| test | file | rows it closed |
|---|---|---|
| `a_frame_carried_page_is_reassembled_from_bytes_that_stay_out_of_the_json` | `read_page_tests.rs` | client `runtime.rs:904` (the `Some(bytes)` arm of the page decode), `session.rs:907–914` (header JSON + body bytes out of the frame) |
| `a_frame_without_a_page_address_is_refused` | `read_page_tests.rs` | none — pins a contract (a frame that names no page is refused); the refusal rows were already covered, and the test exists so the capability cannot be widened silently |
| `a_continuation_that_disagrees_about_the_page_size_is_refused` | `read_page_tests.rs` | `runtime.rs:950` — the guard needs a *full* first chunk, so the test builds `page_of_chunks(2)` and declares `totalBytes = len + PAGE_CHUNK_BYTES` |
| `a_run_scoped_page_names_its_run_on_every_continuation` | `read_page_tests.rs` | `runtime.rs:3179` — `runId` is stamped on every continuation, not only the first |
| `a_page_reply_reports_its_bytes_and_keeps_them_out_of_its_debug` | `session.rs` (tests) | `session.rs:963, 971, 982, 991–1000` — `Reply::Page`'s `data()`, `into_data()`, `into_page()` and `Debug`; the bytes are reported and `Debug` prints a byte count, not the body |
| `a_second_connect_retires_the_generation_it_replaced` | `runtime_broker_tests.rs` | `runtime.rs:1908` (the `None` arm of the replaced-session lookup), `1959` (`close_socket` of the generation it replaced) |
| `a_connection_without_an_emitter_installs_no_push_stream` | `runtime_broker_tests.rs` | none — pins the no-emitter contract |
| `an_unreadable_device_seed_is_refused_before_the_handshake` | `runtime_broker_tests.rs` | `session.rs:1244–1245` — a stored seed that does not decode is refused before anything is presented (`presented_jwts().is_empty()`; the fixture host holds one connection of its own) |
| `a_first_confirmation_displaces_a_pointer_that_names_a_device_this_machine_lost` | `supervisor/handshake_tests.rs` | server `commands.rs:1428` (the confirm reply's presence), `1451` (the displaced pointer is published a `standby`), `supervisor.rs:562` (`held_by_another` answers through `device_is_known`), `1269` (that `standby` lands on nobody) |

### Per-file, before and after

Rows are `DA:0` in the production metric. The class columns are the ledger of the
next subsection, counted per file (`target/cov12/final_classes.py` — it asserts
that every dark row carries exactly one class, so the table cannot drift from the
total).

| file | before | after | closed | C | D | OL | NC | EE | SE | B |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| client `host.rs` | 15 | 15 | 0 | | | | 15 | | | |
| client `runtime.rs` | 132 | **127** | 5 | 81 | | | | 40 | 6 | |
| client `session.rs` | 69 | **47** | 22 | 26 | | | | 19 | 2 | |
| client `tasks.rs` | 6 | 6 | 0 | | | | | | 1 | 5 |
| client `transfer.rs` | 36 | 36 | 0 | 20 | | | | | | 16 |
| server `commands.rs` | 54 | **52** | 2 | 30 | | | | 17 | 2 | 3 |
| server `commands/test_support.rs` | 92 | 92 | 0 | | 92 | | | | | |
| server `connection.rs` | 11 | 11 | 0 | 4 | | | | 7 | | |
| server `diagnostics.rs` | 8 | 8 | 0 | 5 | | | 3 | | | |
| server `error.rs` | 3 | 3 | 0 | | | | 3 | | | |
| server `events.rs` | 15 | 15 | 0 | | | | | 13 | 2 | |
| server `events/coalesce.rs` | 16 | 16 | 0 | | | | | | 1 | 15 |
| server `fake_broker.rs` | 28 | 28 | 0 | | 28 | | | | | |
| server `lean.rs` | 14 | 14 | 0 | | 14 | | | | | |
| server `lifecycle.rs` | 21 | 21 | 0 | 20 | | | | | 1 | |
| server `reply.rs` | 2 | 2 | 0 | | | | | 2 | | |
| server `secure.rs` | 12 | 12 | 0 | 9 | | | | 3 | | |
| server `services.rs` | 26 | 26 | 0 | | 26 | | | | | |
| server `supervisor.rs` | 34 | **32** | 2 | 17 | | 3 | | 12 | | |
| server `supervisor/context.rs` | 12 | 12 | 0 | 12 | | | | | | |
| server `supervisor/runtime.rs` | 24 | 24 | 0 | 7 | | | | 17 | | |
| server `supervisor/shutdown.rs` | 37 | 37 | 0 | | | 4 | | 33 | | |
| server `supervisor/start.rs` | 75 | 75 | 0 | | | | | 30 | | 45 |
| server `supervisor/test_support.rs` | 10 | 10 | 0 | | 10 | | | | | |
| server `supervisor/transport.rs` | 4 | 4 | 0 | 2 | | | | 2 | | |
| server `tasks.rs` | 10 | 10 | 0 | | | | | 2 | | 8 |
| server `transfer.rs` | 4 | 4 | 0 | | | | | 2 | 2 | |
| server `wire_limits.rs` | 6 | 6 | 0 | | | 6 | | | | |
| **total** | **776** | **745** | **31** | **233** | **170** | **13** | **21** | **199** | **17** | **92** |

### C — re-audited, and three corrections

The audit is mechanical (`cfg_audit.py` walks each dark row's attribute ancestry);
the manual part is only where a row is *outside* a gate and still unreachable.
Round 12 re-ran it on the final snapshot: 223 rows sit inside a
`#[cfg(any(test, feature = "test-support"))]` item or the bare `feature =
"test-support"` form (`lifecycle.rs:63–84`), plus 10 C-by-reachability rows =
**233**. Four of `lean.rs`'s gated rows are counted under D because the whole
file is fixture code — the same treatment `fake_broker.rs` and `services.rs` get.

| file | rows | count | mechanism |
|---|---|---:|---|
| `commands.rs` | 75–77, 423–439 | 20 | `contains_command` and the `command_loop` wrapper, feature-only. **Correction:** the wrapper is not this lane's seam — its only caller is `host/src/remote/commands.rs:42`, so these rows are C *and* OL |
| `commands.rs` (reachability) | 517, 593, 599, 635, 638, 1393, 1396, 1636–1638 | 10 | see below |
| `supervisor/context.rs` | 205–216 | 12 | `record_client_identity` behind the feature |
| `supervisor.rs` | 1119–1137 | 17 | the `RemoteSlotRef` Borrow/`Option` shims, feature-only |
| `supervisor/runtime.rs` | 247–252, 262 | 7 | `spawn_fixture_task`, `reset_after_shutdown_for_test` |
| `supervisor/transport.rs` | 95–96 | 2 | the readiness-pause hook; the host lane drives it |
| `connection.rs` | 23–26 | 4 | `with_root_bundle` |
| `diagnostics.rs` | 268–272 | 5 | `reset_for_test` |
| `lifecycle.rs` | 63–84 | 20 | `clear`/`dump` behind the bare feature form |
| `secure.rs` | 206–212, 245, 537 | 9 | pre-key open, `is_active`, seal passthrough |
| client `runtime.rs` | 1094–1124, 1487–1521, 1577–1579, 3310–3329, 3358–3364, 3971–3979 | 81 | `*_for_test` accessors and forwarders |
| client `session.rs` | 577–604, 1590–1596 | 26 | `for_test`, `client_for_test`, `exchange_for_test` |
| client `transfer.rs` | 533–553 | 20 | `*_for_test` |
| **total** | | **233** | |

**Correction 1 (§4.13 called six of these B).** `commands.rs:593, 599, 635, 638`
and `1393, 1396` are the `None` arms of `match state.access_epoch`. `access_epoch`
is written in exactly one place — `with_access` (`commands.rs:380`, `Some(epoch)`)
— and the only production construction of a `HandshakeState` is
`context.rs:180 new_handshake_state` → `HandshakeState::new` (`access_epoch:
None`) **immediately followed** by `.with_access(epoch)` at
`supervisor/start.rs:601–607`. A deployed state therefore always carries `Some`;
reaching these arms would require building one without an epoch, which is the
§5 seam. They are C by reachability, not B.

**Correction 2.** `commands.rs:1636–1638` is *not* feature-gated: it is the
`segmented_content` trait default, and every implementor overrides it. It stays C
by the same reachability argument §4.10 gave it.

**Correction 3 (a row the audit mis-places).** `session.rs:189` is reported inside
a gate attribute, but it is the closing `}` of the `if let Some(object)` in
`command_plaintext`; its statement (`:188`) is counted, and the row is a span end.
It is SE, and the session's C count is the 26 rows §4.13 listed.

The wrappers and forwarders above are the same ones `host` and
`tests/remote-interop` call (§4.6); nothing was deleted to move a number.

### The other 512 rows, by class

**OL — 13.** `supervisor.rs:591–593` (`forget_device`; `host/src/remote/mod.rs:92`,
`remote/commands.rs:5599`), `shutdown.rs:253–255, 257`
(`notify_mobile_disconnect`; `host/src/remote/supervisor/shutdown.rs:41`, reached
from `desktop/src-tauri/src/{windows,macos,linux}_power.rs`), `wire_limits.rs:20–25`
(`messages_vec`; `host/src/business/history.rs:178`).

**NC — 21.** `diagnostics.rs:262–264` (`impl Default`, every caller uses `new()`),
`error.rs:26–28` (`impl From<String>`, no `?` on a `String` in the crate), client
`host.rs:19–28, 40–44` (the redacting `Debug` impls of `Claimed`/`Refreshed`; the
§4.13 grep found no formatter in the workspace). §4.13 summed these three groups
as 10; 3 + 3 + 15 is 21, and the groups themselves are unchanged.

**SE — 17.** server `commands.rs` 343, 676; `events.rs` 78–79; `coalesce.rs` 224;
`lifecycle.rs:161`; `transfer.rs` 83, 163; client `runtime.rs` 1646, 2059, 2341,
3078, 3221, 3444; `session.rs` 189, 626; `tasks.rs:42`. Each is a brace or the
span end of an `if`/match arm whose statement is counted — `session.rs:626` is
`matches!(`'s continuation line, the macro-attribution artifact §4.13 names.

**EE — 199**, clustered (each cluster's control is the sibling row in the same
function that *is* counted):

| file:rows | count | mechanism |
|---|---:|---|
| client `runtime.rs` 479–483, 725–731 | 10 | `attach_stream` / `apply_visible_lane` stream-error arms: a broker that accepts the attach and then fails the subscription |
| client `runtime.rs` 1248, 1267, 3450 | 3 | `peer_not_connected` guards in `transfer_session`, `check_transfer`, `request_at` — the call above them already required a live session |
| client `runtime.rs` 1324–1369 (9 of 9) | 9 | the shutdown budget's three timeouts and the `cleanup_timed_out` error: needs a task that does not end or a socket that does not close |
| client `runtime.rs` 1856–1858, 2878–2880 | 6 | `clear_secret` / `leave` failure log lines |
| client `runtime.rs` 2037, 2079, 2127, 2153, 2289, 2343 | 6 | rotation-worker early returns: an attempt in flight at the moment of the fold, a book that lost a live host, a stopped generation |
| client `runtime.rs` 2380, 2391, 2442, 2620, 2625 | 5 | `spawn_supervisor` / `spawn_event_stream_capped` races with a stop |
| client `runtime.rs` 2921 | 1 | `unpair` on a store that no longer holds the record |
| client `session.rs` 683–684, 746–747 | 4 | subscription-flush and publish timeouts |
| client `session.rs` 1266, 1280–1288, 1301–1308, 1482–1484 | 15 | a configured root bundle, the non-loopback test-endpoint refusal, the transient/non-transient connect mapping, the handshake's `remote_secure_channel_invalid` |
| server `commands.rs` 138, 215, 541, 707, 736, 739, 887, 966, 1010, 1448, 1536–1559 | 17 | the §4.13 arms, unchanged: identity/presence without a device id, an epoch that moves between the claim and the check (`707`, `1448`), the resubscribe budget, early returns another arm answers, the reply-slot subscriber vanishing |
| `connection.rs` 114, 130–138 | 7 | connect failure after a TLS bundle is applied; the transient mapping |
| `events.rs` 100–132, 163–170 | 13 | publisher window timeout, channel closed mid-batch, a broker that refuses the publish |
| `supervisor.rs` 381, 612, 631, 649, 696–701, 1230–1233, 1279 | 12 | catalogue-delivery guard, `controlling_pair` with an empty map, claim/control-writer/publish arms a guard already excluded, holder payload with identity |
| `supervisor/runtime.rs` 49–51, 116, 138–148, 168–170, 205 | 17 | bind-validation default, duplicate-pairing cleanup, revoke-cleanup log, closed-runtime spawn |
| `supervisor/shutdown.rs` 86, 122, 240–247, 325–359, 417, 461–480 | 33 | revoke queue failure, stop re-entry, the system-resume path (needs an OS power notification), re-pair failures |
| `supervisor/start.rs` 140–158, 175–195, 219–224, 269–270, 1229–1258 | 30 | admission refused, the cancelled arm, stop/suspend under the lock, `start_failure`, and the cooldown waits (an hour cap or a 60 s+ clock) |
| `tasks.rs` 43, 128 | 2 | the completion watch ending |
| `transfer.rs` 68, 137 | 2 | publish failure / reply-to failure in the server's transfer lane |
| `reply.rs` 100, 103 | 2 | `write_all` / `finish` on a `Vec` writer: a serializer that cannot fail |
| `transport.rs` 112, 169 | 2 | transport build error edge; the refresh loop's tail |

**B — 92, named** (reachable with today's fixtures; the only class this ledger
still calls work):

| file | rows | count | state needed |
|---|---|---:|---|
| client `transfer.rs` | 179–181 | 3 | chunk publish failure in `send_chunk` (`record_transfer_failure`) |
| client `transfer.rs` | 212–213 | 2 | a chunk the peer never answers (`remote_download_chunk_missing`) |
| client `transfer.rs` | 409–413 | 5 | a fetch whose bytes disagree with `info.size` |
| client `transfer.rs` | 523–528 | 6 | `finish_download` refused after the transfer started (cancel + error) |
| client `tasks.rs` | 57, 59, 85–87 | 5 | a task whose future panics; the completion watch closing |
| server `commands.rs` | 710 | 1 | a takeover whose displaced holder is a stale pointer: announce `standby`, then `active` |
| server `commands.rs` | 761, 815 | 2 | the singleflight path: two commands with the same id in flight |
| server `events/coalesce.rs` | 275–277, 279, 301, 327–336 | 15 | same-offset fragments; a stall that merges |
| server `supervisor/start.rs` | 69, 202, 276–277, 295 | 5 | a start with no carried invitation; a non-replace start atop an active runtime; an empty plan; the log line of a refused slot |
| server `supervisor/start.rs` | 338, 357, 390 | 3 | add-device generation arms |
| server `supervisor/start.rs` | 429–436 | 8 | a carried invitation on the slot plan (creds from the invitation, code + expiry) |
| server `supervisor/start.rs` | 583, 621, 653–660, 675 | 10 | `start_slot`'s early returns and the surface it spawns |
| server `supervisor/start.rs` | 714, 736, 778–779, 806 | 6 | retirement receipt ended; the retiring task; a surface that is `None` |
| server `supervisor/start.rs` | 864, 874–875 | 3 | `spawn_start_retry` exhausting |
| server `supervisor/start.rs` | 954, 990, 1010–1014 | 6 | re-arm / restart arms, including `invalid_remote_credential` |
| server `supervisor/start.rs` | 1077, 1081, 1101, 1105 | 4 | web-reconnect arms (needs `validation_enabled()` + a failing `bind_validation`) |
| server `supervisor/start.rs` | 1154 | 1 | pinned: `pairing::error_code` maps only five variants (§4.11) |
| server `supervisor/start.rs` | 1177, 1185 | 2 | generation-watch re-entry |
| server `tasks.rs` | 57–58, 81–83, 91–93 | 8 | a task that panicked; the watcher closed before the join |

### What this ledger claims

1. **Every one of the 745 rows has exactly one class**, and the assignment is
   checked by the script that prints the table (`final_classes.py` exits non-zero
   on a row with no class or two), not by a prose reading of row lists.
2. **A is empty.** The one missing capability this round needed is in the fixture,
   and the 31 rows behind it are closed with `opened=0`. The remaining classes are
   C (233), D (170), OL (13), NC (21), EE (199), SE (17) and B (92).
3. **B is the only work left, and it is named by state**, not by line: 21 rows on
   the client side (transfer failures, a panicking task) and 71 on the server
   (slot-plan and start arms, singleflight, duplicate replies, coalescing).
   Nothing was relabelled to make the ledger look closed: six rows moved from
   §4.13's B to C this round *with* the constructor evidence above, and the other
   92 stayed B rather than being called EE.
4. **Nothing was faked.** No `assert!(true)`, no `#[ignore]`, no `--test-threads=1`,
   no relaxed assertion, no production seam added to light a row. The new fixture
   capability is exercised by nine tests that assert behaviour a device can
   observe: bytes that stay off the JSON, a continuation that disagrees about the
   page size, a run id on every continuation, a replaced generation whose socket
   closes, an unreadable seed refused before the handshake, and a first
   confirmation that displaces a pointer nobody serves.

Recompute (all paths relative to this worktree):

```bash
export PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH
bash target/cov12/lane.sh final                    # after rm -rf target/llvm-cov-target
python3 target/cov12/count.py target/cov12/final.info            # 1643 / 90337
python3 scripts/coverage/line-classes.py --default target/cov12/final.info --repo .
python3 scripts/coverage/line-classes.py --default target/cov12/final.info --repo . \
    --filter packages/remote-client
python3 scripts/coverage/line-classes.py --default target/cov12/final.info --repo . \
    --filter packages/remote-server
python3 target/cov12/diffdark.py target/cov12/before.info target/cov12/final.info \
    remote-client/src,remote-server/src                            # closed=31 opened=0
python3 target/cov12/cfg_audit.py target/cov12/final.info . remote-client/src,remote-server/src
python3 target/cov12/final_classes.py                             # the table above
```

## 4.15 Round 13: the B class, closed to twenty-one

Round 13 was given the **B** class — the rows §4.14 named by *state* rather
than by line, "reachable with today's fixtures, just not written yet" — and
closed 74 of them. (That table claims 92 rows; summed row by row it is 95, so
the measured number is the one this round uses.) The twenty-one that are left are
not work: three cannot be reached by any deployment (§4.15.3), and eighteen need
a race against a stop, a broker that dies mid-handoff or a delivery in flight,
which is the class this lane has always called EE instead of manufacturing.

| snapshot | lane | `packages/remote-client` | `packages/remote-server` |
|---|---:|---:|---:|
| before (`cb558bdd9`) | **1518** / 53 676 | **231** / 3 205 | **515** / 7 653 |
| after | **1444** / 53 676 | **210** / 3 205 | **462** / 7 653 |
| delta | −74 | −21 | −53 |

The before snapshot is this worktree's own (`target/cov13/before.info`, clean
`target/llvm-cov-target`, 431 s, exit 0): `packages/remote-server` reads 515 here
where round 12's ledger quoted 514, which is the size of one run's scheduling
noise on a crate with this many spawned tasks (round 5 measured the same effect
across commits). Every comparison below is within this round.

The denominators do not move within this round: nothing was added to or deleted
from product code. They are smaller than round 12's quoted ones (client 3 437,
lane 54 165) because `cb558bdd9` reclassifies `#[cfg(all(test, not(miri)))]` as
test-only — the client's `session.rs` test module was the 230-line bulk of it.

### 4.15.1 What closed, by state

**Client — 21 rows, four states.**

| file:rows | n | state driven |
|---|---:|---|
| `transfer.rs` 179–181 | 3 | an upload chunk the host *refuses*: the failure is recorded on the session (`record_transfer_failure`) and the chunk is not counted as stored |
| `transfer.rs` 212–213 | 2 | a pull answered without its chunk: three pulls and no `chunk.2`, inside the lane's own stall window |
| `transfer.rs` 409–413 | 5 | a download whose bytes are short of the declared size (`remote_download_size_mismatch:8:4`) |
| `transfer.rs` 523–526, 528 | 5 | `finish_download` refused after the transfer started: the cancel is sent and the error reaches the caller (`527` is the arm's closing brace — SE) |
| `tasks.rs` 57, 59, 85–87 | 5 | a task whose future panics: the completion watch reports `remote_client_task_panicked`, the panic is resumed for the joining side |
| `runtime.rs` 1267 | 1 | `on_transport_failure` removes `live` without bumping the epoch, so the transfer retry's `check_transfer` meets the `peer_not_connected` guard |

The transfer tests drive the real `Client::download` / `upload` through the
fixture's new `chunk_refusal` and `stall_chunk` hooks, and the socket-death test
shuts the broker down under a live upload — the error the caller sees is the
transport's, and no later chunk is published.

**Server — 53 rows, five states.**

| file:rows | n | state driven |
|---|---:|---|
| `tasks.rs` 57–58, 81–83 | 5 | the same three endings plus a native job unwinding |
| `events/coalesce.rs` 275–277, 279, 301, 327–336 (+`224`) | 16 | same-offset fragments (three shapes), a stall that merges a range, a fragment with no `content_first_idx` |
| `commands.rs` 710 | 1 | a first secure pairing arriving while the control pointer names a device nobody serves: `standby` is announced to the stale holder, then `active` |
| `supervisor/start.rs` 69, 202, 295, 338, 429–436, 583, 656–660, 675, 736, 864, 990, 1010–1014 (6), 1077, 1105, 1177, 1185 | 32 | the slot plan, the watcher and the browser surface (§4.15.2) |

`tasks.rs` 91–93 stay dark: `Completion::drop` `send_replace`s a terminal outcome
before it drops the sender, so `status.changed()` cannot observe a closed watch.
That argument is round 12's and this round re-checked it — the row is not B.

### 4.15.2 The start arms, named by the state that reaches them

`supervisor/start.rs` went 75 → 45 dark. The ten tests behind that are the whole
of `slot_plan_tests.rs` plus three in `start_recovery_tests.rs`, and each one is a
state a desktop is actually in:

- **the invitation on screen** (§4.14 called it "a carried invitation on the slot
  plan"): a start that re-reads the book keeps serving the pending invitation —
  its code, its expiry, and *its identity*, not the pinned peer identity the book
  remembers for that `pair_id` (`429–436`). A code that has already expired is
  not carried (`69`), because it would be refused anyway. The same running slot
  is what makes a second "add a device" answer with the code already on screen
  instead of spending a second row of the platform's allowance (`338`, and the
  assertion is that `invite` was never called).
- **a start that may not replace** leaves a serving generation alone (`202`), and
  a slot whose epoch was superseded while the broker was being reached installs
  nothing (`583`).
- **the browser surface**: a listener that binds first time is installed by the
  start (`656–660`, `675`); a replacement retires the listener its predecessor
  owned (`736`); a second reconnect replaces the listener already installed
  (`1105`); and a product that is not asked to recover on its own does not arm a
  retry worker for a failed bind (`1077`).
- **recovery**: an invitation whose relay went away reports the fault that
  stopped it (`990`); a rebuild the platform refused forgets the device
  (`1010–1014`); the start retry stops at a verdict instead of asking again
  (`864`); the start that finds the relay again consumes the failure episode it
  left behind (`295`).
- **the watcher**: it ends on intent (`1177`) or when its generation is gone
  (`1185`) — never by rebuilding. `1177` needed its test restated: the first
  version stopped the whole supervisor and measured dark, because a stop aborts
  the watcher's task before its next lap reaches the flag. The guard is only
  reachable while the watcher is alive, so the test clears the intent and leaves
  the state published, which is also what makes the two arms distinguishable.

### 4.15.3 The sixteen that stay OPEN, and the class each is

| file:rows | n | class | evidence |
|---|---:|---|---|
| `start.rs` 276–277 | 2 | **C** (unreachable) | `(0, None)` needs a non-empty plan (the empty one returned at 219–224) whose every `start_slot` neither counted nor failed. Impossible: an `Ok` increments `started`, an `Err` sets `failure` |
| `start.rs` 1154 | 1 | **C** (unreachable) | `pairing::error_code` returns exactly `network`, `server`, `revoked`, `service_authorization`, `account_authorization` (`pairing.rs:28–43`), and all five are named above the catch-all |
| `start.rs` 621 | 1 | EE | `build_transport` fails only after a successful connect; the transport-build edge is the same one §4.14 lists at `transport.rs:112` |
| `start.rs` 653, 714 | 2 | EE | the epoch must move *between two commits of one `start_slot`* (the web-owner claim, and the publication after the bind) |
| `start.rs` 778–779 | 2 | EE | the retirement receipt's subscription must end between the marker's subscribe and its first message |
| `start.rs` 806 | 1 | EE | a failed fence must find the published generation already replaced or removed — the state-mismatch arm of a stop that lands during the 10 s retirement |
| `start.rs` 874–875 | 2 | EE | the retry worker must exit with a retryable status *and* the intent cleared in the window between the loop's break and its singleton release |
| `start.rs` 954 | 1 | EE | `is_stopping()` must flip between `spawn_runtime_reconnect`'s own guard and the re-arm its closure reaches |
| `start.rs` 1081 | 1 | EE | a second reconnect request must arrive while the first is still binding |
| `start.rs` 1101 | 1 | EE | the slot must be removed between the bind and the install |
| `commands.rs` 761, 815 | 2 | EE | `handle_command_singleflight` is private to `commands`; the only route is a delivery in flight while the access epoch moves. Kept as a race, not opened up as a seam |
| `tasks.rs` 91–93 | 3 | EE | the completion watch is closed by `Completion::drop` only after it `send_replace`s a terminal outcome, so `status.changed()` never sees the closed sender |

That is 21 rows: **3 C, 18 EE**. Nothing was relabelled to make the count look
smaller; the two C rows were re-audited against the constructor that would have
to produce them, in the same form §4.14 used for `access_epoch`.

### 4.15.4 Three things the round measured and did not keep

- **The `is_stopping` flip fixture for `954`.** An executor whose `is_stopping()`
  is true from the second call would encode "admission closed while the rebuild
  was in flight" deterministically, and it would assert nothing: the guard's only
  effect is *not* spawning a watch, and no device can observe a watch that does
  not exist. Measured, rejected, reclassified EE.
- **A catalog-pause construction for `806`.** Pausing a business read to hold the
  retiring command lane open long enough to remove the slot would produce the
  row, but the state it asserts ("a fence that fails after its replacement was
  already dropped resurrects nothing") is exactly the race EE already names.
- **The server `tasks.rs` completion-watch arm (91–93).** Re-derived, not
  written: see §4.15.1.

### 4.15.5 Nothing faked

No `assert!(true)`, no `#[ignore]`, no `--test-threads=1`, no relaxed assertion,
no product seam added to light a row. The two fixture hooks this round added to
`remote-client`'s broker fixture (`chunk_refusal`, `stall_chunk`) are states a
real host produces — a chunk store that refuses a write, a host that parks a pull
— and each is exercised by a test that asserts bytes a device can observe. No
`*_for_test` forwarder was deleted (§4.6).

The first full-lane attempt of this round was **refused**: `future-channel`'s
`channel_bin::terminal_channel_reads_prompts_and_exits_cleanly` — a test that
spawns the binary and signals it — flaked under instrumentation load (it passes
in isolation on the same tree). Its numbers were not used; the snapshot below is
the second, green run.

Recompute (all paths relative to this worktree, both scripts gitignored):

```bash
export PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH
rm -rf target/llvm-cov-target
bash target/cov13/lane.sh final                             # -> target/cov13/final.info
python3 scripts/coverage/line-classes.py --default target/cov13/final.info --repo .
python3 scripts/coverage/line-classes.py --default target/cov13/final.info --repo . \
    --filter packages/remote-client
python3 scripts/coverage/line-classes.py --default target/cov13/final.info --repo . \
    --filter packages/remote-server
python3 target/cov13/diffdark.py target/cov13/before.info target/cov13/final.info \
    packages/remote-client/src packages/remote-server/src          # closed=74 opened=0
python3 target/cov13/zeros.py target/cov13/final.info remote-server/src/supervisor/start.rs
```

## 4.16 Round 14: the audit, and the lane's terminal state

Round 14 was given the **audit**, not a feature: every one of the 672 dark rows had
to sit in exactly one class with its mechanism, its `file:line` and a positive
control, and no test was to be written unless the audit proved a row was actually
reachable. It did, for 52 rows of product code. The lane's production DA:0 now
reads **620**:

| snapshot | lane | `packages/remote-client` | `packages/remote-server` |
|---|---:|---:|---:|
| before (`41163d6bb`) | **672** / 10 858 | **210** / 3 205 | **462** / 7 653 |
| after | **620** / 10 858 | **184** / 3 205 | **436** / 7 653 |
| delta | −52 | −26 | −26 |

The final snapshot is `target/cov14/final.info`: clean `target/llvm-cov-target`,
one `cargo llvm-cov -p future-remote-client -p future-remote-server` invocation,
147 s, exit 0, 2 targets, 520 passed / 0 failed. `fake_broker.rs:601` is dark in
this run and was not in the round-13 run — the ±1 fixture-scheduling noise
§4.15.1 already documents — and `start.rs:295`, dark at the start and named in
§4.15.3, is covered now. The 52 closed rows below are this round's measured diff,
not a re-statement of §4.15.

### 4.16.1 What closed, by test

Fourteen tests (thirteen new, one extended) closed 52 production rows. The
measured delta is the same 52 because `fake_broker.rs:601`, a fixture row, went
the other way by scheduling. Every test drives a state a device produces; none
calls a forwarder to light its own body.

| test | file | rows closed |
|---|---|---:|
| `a_projection_event_whose_data_is_not_a_string_is_left_in_place` | server `lean.rs` | 500 |
| `a_command_bearing_payload_that_cannot_be_reshaped_is_forwarded` | server `lean.rs` | 188, 198 |
| `a_shell_attempt_that_is_not_an_object_is_kept_verbatim` | server `lean.rs` | 703 |
| `an_oversized_opening_is_refused_before_parsing` | server `secure.rs` | 291 |
| `a_plaintext_fixture_endpoint_off_this_machine_is_refused` | client `broker_tests.rs` | 1280–1282 |
| `a_wake_with_remote_access_off_starts_nothing` | server `lifecycle_tests.rs` | 325 |
| `a_wake_whose_rebuild_fails_asks_for_a_reconnect` | server `lifecycle_tests.rs` | 350–359 |
| `a_wake_whose_rebuild_hits_the_network_arms_the_retry` | server `lifecycle_tests.rs` | 340–344 |
| `a_start_parked_at_readiness_reports_it_and_waits_for_the_release` | server `lifecycle_tests.rs` | `transport.rs` 95–96 |
| `a_catalogue_push_that_was_not_delivered_is_not_counted` | server `lifecycle_tests.rs` | `supervisor.rs` 381 |
| `a_start_that_recovers_from_a_network_failure_says_so` | server `lifecycle_tests.rs` | `start.rs` 295 |
| `the_host_facing_half_openers_run_the_real_transfer` | client `transfer_broker_tests.rs` | `transfer.rs` 533–553 (20) |
| `a_plaintext_token_url_connects_without_tls_and_an_https_one_requires_it` | client `broker_fixture_tests.rs` | `session.rs` 1285–1286, 1288 |
| `a_web_listener_that_binds_first_time_is_installed_by_the_start` (extended) | server `start_recovery_tests.rs` | `shutdown.rs` 417 |

`fake_broker.rs:601` (one fixture line) went dark by scheduling alone and is not
claimed by any test. `start.rs:295` is in the table but absent from the lcov
diff below because the round-13 roster carried it unassigned.

### 4.16.2 The audit table

620 rows, seven classes, and the mechanism each class stands on. The row lists are
machine-checked: the appendix at the end of this section assigns every dark row
exactly once and the checker refuses a stale or missing line (see 4.16.6).

| class | rows | mechanism (why the default suite does not reach it) | evidence | positive control |
|---|---:|---|---|---|
| **C** | 202 | Feature-only seam: the row is inside `#[cfg(any(test, feature = "test-support"))]` (or the bare feature form), or it is a trait default every implementor overrides. Compiled by the lane, but the only callers are the host lane's tests, or no fixture can construct the state. | Appendix A per line; §4.13 C roster; §4.16.3 corrections | Host callers greped: `host/src/remote_peer/{runtime,session,transfer,testing}.rs`, `host/src/remote/commands.rs`; trait defaults overridden at `host/src/remote_host/mod.rs:148,165`, `host/src/remote_host/command_diagnostics.rs:93`, `packages/remote-server/src/commands.rs:1578`, `supervisor/test_support.rs:229,264` |
| **D** | 129 | Fixture code under the test-support gate: `commands/test_support.rs` (92), `fake_broker.rs` (27), `supervisor/test_support.rs` (10). Dark rows are fixture paths no test happens to take (an unserved scripted answer, a counter no assertion reads). | Appendix A; module gates `lib.rs:18–19`, `commands/test_support.rs:1`, `supervisor.rs:1502` | The same files serve the 500+ lane tests: e.g. every `paired_host` test goes through `fake_broker.rs`; `supervisor/test_support.rs:483 paired_host` is used by 40+ tests |
| **EE** | 190 | Error/edge arm whose trigger this lane's fixtures cannot produce: a race with a stop (epoch moves between two commits or between a guard poll and its body), a broker that dies mid-handoff, a publish that fails, a delivery in flight. | Appendix A; per-cluster mechanisms in §4.13 EE table, still valid for these lines | Each row's **sibling arm is covered**: e.g. `commands.rs:707` race vs the covered non-race takeover (§4.15.1, `:710`); `events.rs:116` vs `:128–132`; client `runtime.rs:1248` (`stopped` guard) vs `:1246` (`peer_not_connected`, covered by `a_transfer_without_a_live_connection_reports_it`); `start.rs:653/714` vs their non-epoch-moving twins |
| **NC** | 60 | No caller anywhere in the workspace (the §4.13 NC sense), or an impl nothing formats. | Appendix A; greps in §4.16.3 | `grep -rn <name> --include=*.rs .`: zero call sites for `stamp_live_for_test`, `forget_chunk`, `PeerSession::for_test`; no `{:?}`/`format!` of `Claimed`/`Refreshed`/`Invitation`; no `?` on a `String` for `impl From<String> for Error` |
| **OL** | 22 | Production code whose only caller is the host lane (`host/src/…`), which this metric does not run. | Appendix A; caller `file:line` each: `connection.rs:23–26` → `host/src/remote/supervisor/state.rs:32`; `wire_limits.rs:20–25` → `host/src/remote_host/business/history.rs:178`; `supervisor.rs:591–593` → `host/src/remote/{mod,commands}.rs:92,5599`; `shutdown.rs:253–257` → `host/src/remote/supervisor/shutdown.rs:41` + `desktop/src-tauri/src/*_power.rs`; `services.rs:39–41` → `host/src/terminal/mod.rs:67`; `lean.rs:130,132` → `host/src/agent_bridge/queries.rs:649` + `remote_host/business/history.rs:230,291` | Those call sites exist and compile; the lines are production (not gated) |
| **SE** | 17 | Span end / brace / macro-entry line: the block runs, LLVM attributes this line its own zero count. | Appendix A; each line read as `}`, `});`, or the first line of a multi-line `matches!` (`session.rs:626`) | The enclosing block's other rows are covered — e.g. `commands.rs:343` closes `wants_presence` whose body is covered; `tasks.rs:42` is now EE (reclassified, §4.16.3) |

**Nothing is OPEN.** A row that could not be evidenced would have been marked
OPEN; the audit found none. The three instructions from round 12/13 that this
round revoked were A rows mislabelled as C/B — and they are now tests, not
waivers.

### 4.16.3 Corrections the audit made to §4.13–§4.15

Each is a row that was in the wrong class, verified against the source it lives
in, not relabelled to shrink a count.

1. **`services.rs` is production, not `D`.** It was listed as fixture code in
   §4.13's D tally. Its trait defaults are production surface in a **non-gated**
   file. `send_binary` (20–23), `sessions_catalog_page` (62–70) and
   `session_still_exists` (87–89) are **C**: every implementor in the workspace
   overrides them (`host/src/remote_host/mod.rs:148,165`,
   `host/src/remote_host/command_diagnostics.rs:93`,
   `packages/remote-server/src/commands.rs:1578`,
   `supervisor/test_support.rs:229,264`), so no path can reach the default.
   `set_terminal_available` (39–41) is **OL** (`host/src/terminal/mod.rs:67`);
   `Debug for Invitation` (155–161) is **NC** (nothing formats it).
2. **`lean.rs` is four classes, not `D`.** `enabled()` (130,132) is **OL**
   (host callers above); `135–136` is the `#[cfg(not(any(test, feature)))]`
   fallback, a build variant the lane never compiles — **NC**; `set_enabled`
   (147–149) and the `LEAN_EVENTS` stores (595, 684, 694) are **C** (fixture-only
   writers).
3. **`connection.rs:23–26` is OL, not C.** It was double-counted in round 12's C
   and OL tallies. `with_root_bundle` is ungated production with exactly one
   caller, `host/src/remote/supervisor/state.rs:32`.
4. **`supervisor.rs:381` was EE, is now closed.** `note_catalogue_delivery`'s
   `delivered == false` guard is a state a fixture can drive: the new test hands
   it an undelivered `Pushed` and asserts no delivery record is created.
5. **`start.rs:140` was B, is EE.** Line 140 is `return false;` in the admission
   closure — the supervisor closing between the initial `closed` check and the
   commit. A race, not a log arm.
6. **`start.rs:295` was B, is closed.** The recovery log's `if let Some(line)` is
   reached by a start that failed on the network and succeeded next time
   (`a_start_that_recovers_from_a_network_failure_says_so`).
7. **The client's plaintext/TLS arms (`session.rs:1285–1286,1288`) were EE, were
   A.** A pairing whose token URL is `http://` connects without TLS; the same
   relay is refused once the pairing demands TLS. The new test drives
   `session::connect` with the fixture's own credentials and a non-loopback
   `ConnectionOptions`, so the arm is a configuration state, not a race.
8. **`shutdown.rs:325–359` was "needs an OS power notification", was B.** The
   resume path is public and takes no OS event: `handle_system_resume()` is
   already called from `ownership_tests.rs:256` and `lifecycle_tests.rs:187`.
   Rows 325 (remote access off), 340–344 (retryable rebuild) and 350–359 (failed
   rebuild) are now four tests; 332 is a brace and stays SE.
9. **`shutdown.rs:417` was EE, was A.** `stop_slot` clears `web_owner` when the
   departing slot owns the browser surface; the validation fixture already
   installs that ownership, so the test that asserts it now stops the slot.
10. **Client `tasks.rs:42` was SE, is EE.** It is `break` on a closed completion
    watch — the §4.13 EE mechanism, not a brace.
11. **Three client seams with zero callers are NC, not C.**
    `stamp_live_for_test` (`runtime.rs:1099–1105`), `forget_chunk`
    (`runtime.rs:3358–3364`) and `PeerSession::for_test` (`session.rs:589–604`)
    have no call site in the workspace, which is the NC definition §4.13 sets;
    leaving them as C would have called a dead surface a live exemption.

`transport.rs:95–96` and client `transfer.rs:533–553` were C and are **closed
here**, not reclassified: the readiness pause is reachable from the crate's own
tests (`cfg(test)` compiles it, and the host's use is a state, not a forwarder),
and the two transfer entry points run the real `fetch`/`begin_upload` halves.

### 4.16.4 Spot checks

Four or five rows per class, verified against the source this round rather than
copied from the previous ledger.

- **C** — (a) client `transfer.rs:533–553`: read; closed by driving `fetch` and
  `begin_upload`. (b) server `transport.rs:95–96`: read; closed by parking a
  start at the readiness gate and releasing it. (c) `services.rs` defaults:
  greped every implementor of the three traits; all override. (d)
  `commands.rs:517`: the only production caller (`transport.rs:68–76`) passes
  `Some(command_retired)`; the test-support `command_loop` passes `None`, so the
  line executes only where the host lane calls it. (e) `runtime.rs:1094–1096`:
  the seam's one call site is `host/src/remote_peer/runtime.rs:518`.
- **D** — (a) `fake_broker.rs:32–36` (`Published::json`) no assertion reads it.
  (b) `fake_broker.rs:329–340` (scripted frames) only the coalescer tests use the
  frame seam. (c) `commands/test_support.rs:6–29` is the gzip/scope wrapper, one
  host test uses it. The module gates were re-read (`lib.rs:18–19`,
  `supervisor.rs:1502`).
- **EE** — (a) `events.rs:116`: a `publish_batch` failure on the closed-channel
  flush; the non-error flush at `:128–132` is covered. (b) client
  `runtime.rs:1248`: a transfer naming a desktop that was stopped while a live
  session remains; the `live`-missing sibling at `:1246` is covered. (c)
  `commands.rs:707`: `access_current()` after `claim_control_soon` — a stop
  landing inside the takeover; the non-race takeover is covered. (d)
  `start.rs:653`: epoch moved between the web-owner claim and its publish. (e)
  `shutdown.rs:461–465`: a re-pair whose platform call fails; the success path is
  covered by the re-pair test.
- **NC** — (a) client `host.rs:19–28` (`Debug for Claimed`) has no formatter in
  the workspace, re-greped. (b) `error.rs:26–28`: no `?` on a `String` in the
  crate. (c) `diagnostics.rs:262–264`: `DropCounters::default` has no caller;
  every site calls `new()`. (d) `services.rs:155–161`: nothing formats
  `Invitation`. (e) the three moved seams above: zero call sites.
- **OL** — (a) `connection.rs:23–26` → host state.rs:32. (b) `wire_limits.rs:20–25`
  → host history.rs:178. (c) `supervisor.rs:591–593` → host
  `remote/{mod,commands}.rs:92,5599`. (d) `services.rs:39–41` → host
  `terminal/mod.rs:67`. (e) `lean.rs:130,132` → host `agent_bridge/queries.rs:649`.
- **SE** — (a) `commands.rs:343` and `:676` close blocks whose bodies are
  covered. (b) `events.rs:78–79` is the closing brace of `cap_event_data`'s early
  return, with `:76–77` covered. (c) `transport.rs:169` closes the retirement
  `if`. (d) client `transfer.rs:527` closes the `if let Ok(transfer)` arm (the
  arm itself is covered). `session.rs:626` is the `matches!(` entry line of
  `is_connected`, whose arms are covered.

### 4.16.5 What each class needs to go green

- **C**: nothing this lane can do without measuring the host lane — those rows
  run in `future-host`'s tests under `test-support`; deleting a seam is a
  workspace-wide call (§4.6), not a coverage fix.
- **D**: a fixture path no test has a reason to take; the metric counts fixture
  code as production only because it ships under the feature.
- **EE**: a fixture that can hold a clock still (a pause between the guard poll
  and its commit), kill a broker mid-handoff, or refuse a publish on demand — the
  same three capabilities §4.15 named, and the races are precisely what those
  fixtures would manufacture.
- **NC**: a caller (or a formatter) that does not exist; nothing to write in this
  crate.
- **OL**: run the host lane's tests (they already cover these lines) — this
  metric's rule is default-run-only for the two crates.
- **SE**: nothing; these lines are already "executed, attributed 0" and a
  different LLVM version may flip them.

### 4.16.6 The map, and how to recheck it

`target/cov14/classes14.py` builds the per-line map from the round-13 roster,
applies the closures and corrections above, and validates it against
`target/cov14/zeros14.txt` (generated by `prodzeros.py`): it prints one line per
`UNASSIGNED` / `STALE` / `DOUBLE` row and then the class totals. The current run
prints none and reports `C 202, D 129, EE 190, NC 60, OL 22, SE 17, sum 620`.

```bash
export PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH
rm -rf target/llvm-cov-target
bash target/cov14/lane.sh                                   # -> target/cov14/final.info
python3 target/cov14/prodzeros.py target/cov14/final.info > target/cov14/zeros14.txt
python3 target/cov14/classes14.py --per-file                # validates the map, prints the counts
python3 scripts/coverage/line-classes.py --default target/cov14/final.info --repo . \
    --filter packages/remote-client
python3 scripts/coverage/line-classes.py --default target/cov14/final.info --repo . \
    --filter packages/remote-server
```

Appendix A (`target/cov14/R14.py`, reproduced here as the audit's row list):

```python
R = {
  ('remote-client/src/host.rs', 'NC'): ['19-28,40-44'],
  ('remote-client/src/runtime.rs', 'C'): ['1094-1096,1114-1124,1487-1492,1500-1505,1511-1516,1518-1521,1577-1579,3310-3327,3329,3971-3979'],
  ('remote-client/src/runtime.rs', 'EE'): ['479-480,483,725-731,1248,1324-1325,1356-1357,1362-1363,1367-1369,1856-1858,2037,2079,2127,2153,2289,2343,2380,2391,2442,2620,2625,2878-2880,2921,3450'],
  ('remote-client/src/runtime.rs', 'NC'): ['1099-1105,3358-3364'],
  ('remote-client/src/runtime.rs', 'SE'): ['1646,2059,2341,3078,3221,3444'],
  ('remote-client/src/session.rs', 'C'): ['577-579,1590-1596'],
  ('remote-client/src/session.rs', 'EE'): ['683-684,746-747,1266,1301-1302,1304,1306,1308,1482-1484'],
  ('remote-client/src/session.rs', 'NC'): ['589-604'],
  ('remote-client/src/session.rs', 'SE'): ['189,626'],
  ('remote-client/src/tasks.rs', 'EE'): ['42'],
  ('remote-client/src/transfer.rs', 'SE'): ['527'],
  ('remote-server/src/commands.rs', 'C'): ['75-77,423-439,517,593,599,635,638,1393,1396,1636-1638'],
  ('remote-server/src/commands.rs', 'EE'): ['138,215,541,707,736,739,761,815,887,966,1010,1448,1536,1540,1551,1554,1557-1559'],
  ('remote-server/src/commands.rs', 'SE'): ['343,676'],
  ('remote-server/src/commands/test_support.rs', 'D'): ['6-29,35-68,74-107'],
  ('remote-server/src/connection.rs', 'EE'): ['114,130-132,134,136,138'],
  ('remote-server/src/connection.rs', 'OL'): ['23-26'],
  ('remote-server/src/diagnostics.rs', 'C'): ['268-272'],
  ('remote-server/src/diagnostics.rs', 'NC'): ['262-264'],
  ('remote-server/src/error.rs', 'NC'): ['26-28'],
  ('remote-server/src/events.rs', 'EE'): ['100-102,109,116,122,132,163,166-170'],
  ('remote-server/src/events.rs', 'SE'): ['78-79'],
  ('remote-server/src/fake_broker.rs', 'D'): ['32-36,215,329,331-340,379,400,430,486-487,561,580,589,593,597'],
  ('remote-server/src/lean.rs', 'C'): ['147-149,595,684,694'],
  ('remote-server/src/lean.rs', 'NC'): ['135-136'],
  ('remote-server/src/lean.rs', 'OL'): ['130,132'],
  ('remote-server/src/lifecycle.rs', 'C'): ['63-68,71-84'],
  ('remote-server/src/lifecycle.rs', 'SE'): ['161'],
  ('remote-server/src/reply.rs', 'EE'): ['100,103'],
  ('remote-server/src/secure.rs', 'C'): ['206-212,245,537'],
  ('remote-server/src/secure.rs', 'EE'): ['81,375'],
  ('remote-server/src/services.rs', 'C'): ['20-23,62-70,87-89'],
  ('remote-server/src/services.rs', 'NC'): ['155-161'],
  ('remote-server/src/services.rs', 'OL'): ['39-41'],
  ('remote-server/src/supervisor.rs', 'C'): ['1119-1133,1136-1137'],
  ('remote-server/src/supervisor.rs', 'EE'): ['612,631,649,696-697,701,1230-1233,1279'],
  ('remote-server/src/supervisor.rs', 'OL'): ['591-593'],
  ('remote-server/src/supervisor/context.rs', 'C'): ['205-216'],
  ('remote-server/src/supervisor/runtime.rs', 'C'): ['247-252,262'],
  ('remote-server/src/supervisor/runtime.rs', 'EE'): ['49-51,116,138,141-148,168-170,205'],
  ('remote-server/src/supervisor/shutdown.rs', 'EE'): ['86,122,240,243,245-247,332,461-463,465,475-477,480'],
  ('remote-server/src/supervisor/shutdown.rs', 'OL'): ['253-255,257'],
  ('remote-server/src/supervisor/start.rs', 'C'): ['276-277,1154'],
  ('remote-server/src/supervisor/start.rs', 'EE'): ['140,157-158,175-176,190-191,193,195,222-224,269-270,357,390,621,653,714,778-779,806,874-875,954,1081,1101,1229-1231,1233,1235-1236,1238,1241-1242,1246,1248-1249,1251,1256,1258'],
  ('remote-server/src/supervisor/test_support.rs', 'D'): ['242-249,293,310'],
  ('remote-server/src/supervisor/transport.rs', 'EE'): ['112'],
  ('remote-server/src/supervisor/transport.rs', 'SE'): ['169'],
  ('remote-server/src/tasks.rs', 'EE'): ['43,91-93,128'],
  ('remote-server/src/transfer.rs', 'EE'): ['68,137'],
  ('remote-server/src/transfer.rs', 'SE'): ['83,163'],
  ('remote-server/src/wire_limits.rs', 'OL'): ['20-25'],
}
```

**The lane is terminal.** All 620 remaining rows sit in C/D/EE/NC/OL/SE with the
mechanism and control above; the B class is empty. The terminal decision is
`--no-follow-up`: the next round that would move these rows needs one of the
three fixture capabilities named in 4.16.5 (a pauseable clock, a broker that dies
mid-handoff, a refusal on demand) or the host lane's default run — not another
pass over this diff.

## 5. What was deliberately not done

- **No `assert!(true)`, no `#[ignore]`, no `--test-threads=1`, no relaxed
  assertion, no product-semantics change.** Two tests were rejected during this
  wave because they would have been coverage theatre: a test of the
  session-loop `None` arm (pinned unreachable in the channels ledger) and a test
  that merely calls `limits()` to bump a counter.
- The `future-fd` child-process pattern (`reexec_test`) was reused rather than
  inventing a new isolation scheme: the limits are process-global and a lowered
  hard limit cannot be raised again.
- Nothing was edited in the main worktree; every change is on a task branch
  in a task worktree (`.worktrees/cov2-rest` for round 1, `.worktrees/cov2-rest2`
  for rounds 2 and 3, `.worktrees/cov2-rest4` for round 4, `.worktrees/cov2-rest5`
  for round 5, `.worktrees/cov2-rest6` for round 6, `.worktrees/cov2-rest7` for
  round 7), merged into `dev-huichen` by the supervisor and not pushed from a
  task.
- Round 3 did **not** chase the cheapest remaining rows. The `*_for_test` seams in
  `remote-client` (`runtime.rs` alone 305) are one-line forwarders whose only
  caller is a test; calling each once would move the number without measuring a
  behaviour, and they are listed in §4.4 as work rather than counted as closed.
  What was written instead is behaviour a device can observe: what it is told when
  its catalogue moves, when it is superseded, disconnected or removed, and what a
  client does when its grant rotates or lapses.
- Round 4 rejected one test after measuring it: a restart-and-watch resubscribe
test that closed zero lines because `async-nats` replays subscriptions on
  reconnect (§3.4). The behaviour survived in `lane_heal_tests.rs` with the claim
  narrowed to what is actually proved — the relay returns and a device is
  answered inside the same generation.
- Round 6 reverted its `AU001` attempt instead of keeping it on the number it
  appeared to earn, and it deletes `target/llvm-cov-target` before every final
  snapshot: `cargo llvm-cov report` merges stale object files, and a report that
  does not start from a clean instrumented target can invent hundreds of dark
  rows (§3.6). A measurement whose provenance is "the target dir from the last
  three attempts" is not a measurement.
- Round 7 did **not** touch `remote-client`, although its `runtime.rs` is the
  next-largest block (202 rows, §4.4). Its production arms — `on_transport_failure`,
  `handle_push`, `renew_lapsed_offline_grants` — are each a statement about *which*
  failure happened and *what state* the socket is in, so every one of them needs a
  fixture that produces that state (a request timeout over a live socket, a
  session swapped under a beat) rather than a call; the round spent its budget on
  the two server blocks it was asked for instead. Nothing in that file was edited
  or deleted, so its 329 rows are exactly where round 6 left them.
- Round 7 also did **not** take the two cheapest remaining single rows in
  `transfer.rs` (83, 137) or the readiness-pause hook in `transport.rs` (95–96):
  each would have bought one or two rows with a sleep or with a test of a test
  hook, which is the trade this campaign has refused in every round.
- Round 8 did **not** test its way into the readiness hook either (§4.10): both
  rows are `test-support` code whose only writer in the workspace is a `future-host`
  test, and calling the hook from this lane would measure the fixture. It did not
  delete the hook — §4.6 is why a forwarder is a workspace question, and
  `host/src/remote/tests.rs:905` is exactly the caller that makes deletion a
  merge-time break.
- Round 8 did **not** chase `commands.rs` (127) or `supervisor/start.rs` (95), the
  two largest remaining blocks in the crate. Neither is in the three items the
  round was asked for, and both are downstream of decisions (a resubscribe budget,
  a generation rebuild) rather than of a missing fixture.
- Round 8 did **not** edit `docs/testing/coverage-metric.md` or the classifier. The
  `#[cfg(any(test, feature = "test-support"))]` gap it found (§4.10) moves this
  lane only if the *rule* changes, and rule 3 says a reclassification must not be
  slipped in by a round that is quoting a number.
- Round 8's write set was `.worktrees/cov2-rest8`, so nothing was copied into
  `coverage/2026-12/` and nothing was merged or pushed from this session. The
  snapshots it quotes (`target/cov8/before.info`, `target/cov8/r8-final.info`)
  are gitignored and live with the worktree.

- Round 12 did **not** chase the 92 B rows, although each is reachable with the
  fixtures as they stand. They were named by state instead (transfer failures, a
  panicking task, the slot-plan arms, singleflight, duplicate replies, coalescing):
  a round that closes thirty-one A rows by building one fixture capability should
  not also spend its budget on sixteen unrelated states, and the next round starts
  from the states rather than from a diff.
- Round 12 did **not** relabel B as EE to make the ledger read "closed". Six rows
  moved B → C, with the constructor evidence in §4.14 (`access_epoch` has one
  writer, and the only production construction is followed by `.with_access`); the
  rest stayed B.
- Round 12 did **not** edit the classifier or `docs/testing/coverage-metric.md`,
  and it did not delete a `*_for_test` forwarder: those are the host lane's call
  sites (§4.6), and removing them again would be the merge-time break round 5
  already measured.
- Round 12's write set was `.worktrees/cov2-rest12`: the nine tests, the fixture's
  `FrameAnswer` seam, and this ledger. The snapshots it quotes
  (`target/cov12/{before,final}.info`, `cfg-final.txt`) are gitignored and live
  with the worktree.

- Round 13 did **not** manufacture the thirteen races that would finish the B
  class. Two of them (`start.rs` 653/714) need the access epoch to move between
  two commits of one `start_slot`; two (`874–875`) need the intent cleared in the
  window between a retry's break and its singleton release; one (`954`) needs
  `is_stopping()` to flip between a reconnect's spawn and its re-arm. A fixture
  can be built for the last one, and it was rejected: the guard's only effect is
  not spawning a watch, and no device can observe a watch that does not exist
  (§4.15.4).
- Round 13 did **not** re-open `commands.rs`'s singleflight as a seam. Its two
  guards (761, 815) sit inside a private function whose only caller is the
  delivery loop; exposing it to reach them would measure the exposure.
- Round 13 did **not** use the first full-lane snapshot it took. A
  `future-channel` test that spawns the binary and signals it flaked under
  instrumentation load, `lane.sh` refused the red run, and the numbers above come
  from the second run (435 s, exit 0). The same test passes in isolation on the
  same tree, and nothing in this round touched `channels/`.
- Round 13's write set was `.worktrees/cov2-rest13`: two new test modules
  (`slot_plan_tests.rs`, plus the round-12 `tasks_tests.rs` extensions), three
  tests appended to `start_recovery_tests.rs`, the `remote-client` fixture's two
  new hooks and its five transfer tests, the coalescer's tests, and this ledger.
  The snapshots it quotes (`target/cov13/{before,final}.info`, `scoped*.info`)
  are gitignored and live with the worktree.
- Round 14 did **not** manufacture the races that remain in EE. Its closing tests
  are states a device produces (a wake with remote access off, a relay that is
  away at wake, a failed rebuild, an undelivered catalogue push, a recovery from
  a network fault); every race §4.15 named is still a race, and is why the class
  stays EE instead of being "finished" with a fabricated clock.
- Round 14 did **not** delete a test-support seam. It found three with no caller
  anywhere (`stamp_live_for_test`, `forget_chunk`, `PeerSession::for_test`) and
  reclassified them NC rather than deleting them: §4.6's workspace call still
  governs, and a host test may legitimately want them.
- Round 14's write set was `.worktrees/cov2-rest14`: thirteen new tests (three in
  `lean.rs`, one in `secure.rs`, one in client `broker_tests.rs`, six in
  `lifecycle_tests.rs`, one in client `transfer_broker_tests.rs`, one in client
  `broker_fixture_tests.rs`), one extended test in `start_recovery_tests.rs`, and
  this ledger. The snapshots it quotes (`target/cov14/{final.info,zeros14.txt,
  R14.py,classes14.py}`) are gitignored and live with the worktree.
