# host (Rust, `cargo test -p future-host --lib`) — 2026-11 coverage waivers

**Metric A** — a line counts as uncovered iff its LCOV record is `DA:<line>,0`. The llvm-cov
summary's `Lines` column is not the acceptance number (it adds ghost lines).

**Lane** — `future-host`'s **lib** unit tests only. The integration-test binaries and the
`#[ignore]`d real-network legs are measured by their own lanes; this file is about the lib.

**Last measurement**: `test/cov-host` at `cc2f93d42`, rustc **1.99.1** (`rust-toolchain.toml`),
`HOME=target/test-home`, `ulimit -n 8192`. `cc2f93d42` is the code commit (the doc commit above it
changes no measured file), rebased onto `dev-huichen`'s `358612688` first. Artifacts (gitignored) are
in `coverage/2026-11/after/host/`: `round13b-lcov.info` (**pass B — the artifact, and the numbers
quoted below**), `round13b-run.log`, the per-line inventory `round13b-missed.json`, the open-line
dump `round13b-open.json`, the bucket arithmetic in `buckets13.py` and the round-12-to-13 line diff
in `diff12-13.py`. Pass A of this round is kept as `round13-lcov-red.info` / `round13-run-red.log`
because it went **red** and a red pass is not the record (§13.4). Earlier passes: round 12's
`round12-*` (2379 at `0f0ea589c`; its red instrumented passes are kept beside the green one),
round 11's `round11-D-*` (2378 at `79050bbd6`), `round11-C-*` (2378, pre-rebase),
`round11-A/B-*` (2375 / 2377) and `round11-base-*` (2394), round 9's `round9-A/B-*` (2392),
`round7-A/B-*` (2464), `round6-A/B-*` (2505), `round5-A/B2-*` (2553), `base3-*` (2589) and
`final-*` (2589).

`diff12-13.py` is this round's per-line check: it re-reads `round12-open.json` and
`round13b-open.json` and prints only the files whose `DA:0` sets differ, so the two rounds can be
compared across the line shifts this round's own fixtures introduce. `compare11c.py`, `open-cd.py`
and `base-d.py` are the equivalent checks for rounds 11 and 12.

The lane record beside this file — `host-lane.json` — carries the same numbers, and
`scripts/coverage/lane-check.py` fails when the record, this doc and the lcov artifact disagree
(§8). Run it after every re-measurement; it is the cheap gate this lane can actually carry.

**The numbers in §1–§4 are pass D's** (`79050bbd6`, **2378**), measured on the rebased tree that
carries §11.7's seam fix. The same tree before the rebase is pass C (`0bf7f96d9`, 2378, §1.1.1);
the pair measured before the seam fix is `c6b7b4979`'s: **2375** (A) and **2377** (B), two lines
apart, both named (§1.1). Round 9's record was `b50efdb55` (2392) and the tip it landed on read
2394; round 10 added no fixture to this lane, so 2394 is the number this round started from
(`round11-base-*`).

```bash
export PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH
unset CARGO_BUILD_TARGET CARGO_TARGET_DIR CARGO_INCREMENTAL
export HOME=$PWD/target/test-home; ulimit -n 8192

cargo llvm-cov clean --manifest-path Cargo.toml   # NOT --workspace
rm -rf target/llvm-cov-target
cargo llvm-cov -p future-host --lib --no-report
cargo llvm-cov report --lcov --output-path /tmp/host-lcov.info

# Metric A with nothing but the lcov file (works from a clean clone):
awk '/^SF:/{f=substr($0,4)} /^DA:[0-9]+,0$/{split(substr($0,4),a,","); print f":"a[1]}' \
  /tmp/host-lcov.info | grep '/host/src/' | wc -l
```

The run is also the gate: **1989 passed, 0 failed, 11 ignored** in 451.26 s, `report rc=0`
(`round13b-run.log`). Round 11's three passes ran the same recipe at 438.66 s / 435.07 s / 432.61 s.

## 1. Before / after, and where every remaining line sits

Both columns are `DA:0` over `host/src/`, same lane, same recipe. "before" is round 12's artifact
(`round12-lcov.info` at `0f0ea589c`, `round12-open.json`); "after" is this round's pass B at
`cc2f93d42` (`round13b-lcov.info`, `round13b-open.json`), which is the record. Round 11 pass D and
round 9 are kept as the two previous reference points; the in-scope row is the lane total minus
the switch-lane files (§2.1) and the fixture arms §2.2/§2.3 name.

| | before (round 12, `0f0ea589c`) | after (pass B, `cc2f93d42`) | Δ | round 11 pass D | round 9 |
|---|---:|---:|---:|---:|---:|
| **lane total** (`host/src/**`) | 2379 | **2370** | **−9** | 2378 | 2392 |
| switch-lane files (§2.1) | 1884 | 1884 | 0 | 1884 | 1884 |
| **inside in-scope files, switch lane only** (§2.2, §2.3) | 132 | 132 | 0 | 132 | 132 |
| **in-scope** (lane total − §2.1 files − §2.2/§2.3 lines) | 363 | **354** | **−9** | 362 | 376 |

Every one of the 2370 remaining lines is in exactly one bucket (`buckets13.py` prints this; the
three numbers sum to the total):

| bucket | lines | what it is |
|---|---:|---|
| **switch lane** | **2016** | §2.1 — 1884 in five files only the network legs execute — plus §2.2/§2.3 above |
| **waived** | **97** | §3 rows W1-W22: 78 lines in named rows plus 19 closing edges |
| **open** | **257** | §4 — real gaps. **Not waived.** |

So the campaign figure for this lane today is **257 open**, not 0. This round's tests closed **9
in-scope lines by execution**, all in the two blocks the round was scoped to: `shutdown/services.rs`
`20` and `47-49` (the refusal a recorded failure short-circuits, and the entry's own
`record_error` reaching the final barrier), `agent_host.rs` `920` and `1218-1219` (the re-exec
harness's own guards), and `tasks.rs` `126-128` (the notified loop entry). One line was **added** by
the round itself: `tasks.rs:2241`, the new fixture's `panic!` for a loop that never settles — a
passing test never takes it, the same class as W20's hoisted message arguments — so `tasks.rs` nets
14 → 12 and the lane 2379 → 2370.

Round 12 could not make this comparison at all: its merge dropped §11/§12 and its records from
`dev-huichen` while landing the code (§13.1), so the record this table's "before" column was read
from had to be restored first. That repair changes no measured line — `host/src/` is byte-identical
between `0f0ea589c` and this round's branch point (`git diff --stat 0f0ea589c HEAD -- host/src/`
prints nothing) — so the round-12 numbers are the same ones §12.3 derived.

`buckets13.py` departs from `buckets11.py` in one place: `buckets11.py`'s closing-edge rule would
absorb `agent_bridge/presence.rs:112` into W8 (that rule's answer for this pass is 264 open / 98
waived), while §1.2's rule keeps a line that flips between passes in §4 — so W8 stays at its 19
lines and that line is one of the 265.

`buckets11d.py` asserts, before it counts, that every §3 waiver line and every §2.3 fixture arm is
still `DA:0` — a waiver this measurement would have falsified, or an arm it would have covered,
fails the run instead of being silently retired — and that every closing-edge line it does accept
has a covered neighbour. The same assertions fired once during this round, on
`remote/test_support.rs`, because the tree moved under W7's three lines (§10.6 fixed the same class
of shift by hand); they are re-pointed at `2078/2308/2875` and every pass since has held. W3 (§3) is
retired outright: its three lines read **>0** in every pass this round took, so the waiver no
longer describes the artifact it claims (§11.6).

Where this round's numbers moved (per file, round 12 → round 13, raw `DA:0` including the waived
lines of the same file). Only three files changed at all — `diff12-13.py` prints exactly these:

| file | round 12 | round 13 | what happened |
|---|---:|---:|---|
| `shutdown/services.rs` | 17 | **13** | `20` closed (the refusal, pinned by a fixture that records the failure itself instead of racing a neighbour) and `47-49` (`record_error`, which only `desktop/src-tauri` calls and this lane had no caller for) |
| `agent_host.rs` | 19 | **16** | `920` and `1218-1219` closed: the re-exec harness's own guards — a fixture path that cannot be opened fails at once, and a case name it does not implement fails the child loudly. The remaining seven fixture-harness lines (`909-911, 913-914, 1123`) are renumbered by `+42` from this round's two tests |
| `tasks.rs` | 14 | **12** | `126-128` (`start_with_notifier`, the desktop entry) closed; `2241` **added** — the new loop fixture's own `panic!` for a loop that never settles, which a passing test cannot take |

All three rows are shifted by this round's insertions rather than by any product edit, which is why
the other 61 rows in §4 keep their exact line numbers: `git diff --stat 0f0ea589c HEAD -- host/src/`
changes only these three files, and only below every line the other rows name.

Round 12's own delta is §12.3's table (one closed, five movers); round 11's is the table this
section carried before this round, summarised in §11.

Earlier passes, for the record: `shadow_review/snapshot.rs` 24 → 1,
Earlier passes, for the record: `shadow_review/snapshot.rs` 24 → 1,
`store/migrations.rs` 17 → 3, `agent_bridge/observer.rs` 39 → 29, `remote/control.rs` 88 → 86
(`de46de229`, `9653062e3`, `2e8130686`, `31f46778d`); `remote_host/business/mod.rs` 11 → 0,
`store/test_support.rs` 5 → 0, `tasks/service.rs` 5 → 1, `events.rs` 5 → 2, `remote_host/mod.rs` 3 →
0, `remote_peer/host.rs` 5 → 2, `runtime.rs` 7 → 4, `startup.rs` 7 → 4, `store/threads.rs` 3 → 1,
`scheduler.rs` 2 → 3, `shutdown/services.rs` 17 → 16 (`a8d871797`, `5859070e1`, `b4b8f605e`,
`929a4a798`, `ae228f549`); `agent_bridge/queries.rs` 12 → 0, `remote/mod.rs` 14 → 0,
`agent_host.rs` 58 → 28, `agent_bridge/run_control.rs` 14 → 2 and `agent_bridge/stream.rs` 14 → 4
(`188e08161`); `agent_bridge/reconciliation.rs` 39 → 2, `application/threads.rs` 15 → 3 and
`agent_client.rs` 16 → 7 (`f5b44775a`); `store/reconcile.rs` 13 → 4 and
`agent_bridge/observer.rs` 40 → 39 (`5b88f9f9d`); `agent_bridge/queries.rs` 69 → 12,
`remote/control.rs` 138 → 88, `remote_host/pairing.rs` 120 → 22 and `remote/relay.rs` 124 → 4
(`75946a7ed`); `remote_platform.rs` 18 → 10 and `agent_bridge/config.rs` 24 → 4 (`ed6547572`);
`application/threads.rs` 40 → 22, `application/runs.rs` 14 → 0, `application/skills.rs` 26 → 3 and
`test_support/timing.rs` 40 → 1 (`0b9c945c3`).

### 1.1 Same-number reproduction: the measurement, run twice

Pass B (`round11-B.sh`) runs the identical recipe on the same instrumented build with its
`.profraw` files deleted first, into an independent lcov file. Both passes are green and complete:
**1979 passed / 0 failed / 11 ignored** in 438.66 s (A) and 435.07 s (B).

| | pass A (`round11-A-lcov.info`) | pass B (`round11-B-lcov.info`) |
|---|---:|---:|
| lane total `DA:0` | **2375** | **2377** |
| switch-lane files | 1884 | 1884 |
| in-scope | 359 | 361 |
| lines that differ between the runs | — | **2**, both named in §1.2 |

A and B disagree on exactly two lines, both of which had already been named as movers before this
round (`agent_host.rs:502`, now `565`) or moved because of what an earlier test in the binary leaves
behind (`agent_bridge/presence.rs:112`), so the pair is still a reproduction of the same tree — a
2-line band, not a drifting number. `perfile11.py round11-A-missed.json round11-B-missed.json`
prints it.

#### 1.1.1 Passes C and D — the seam fix, then the rebase — and which tree the record describes

`round11-C-lcov.info` repeated the recipe on `0bf7f96d9`, the commit that replaces the `set_var`
start-mode test with a thread-local seam (§11.7), on the tree as it stood before this branch was
rebased. `round11-D-lcov.info` repeats it again on `79050bbd6`, which is that same content rebased
onto `dev-huichen`'s `57bf84ccb` — **D is the artifact of record**, because it is the tree the
branch is at.

| | pass A (`c6b7b4979`, pre-seam) | pass C (`0bf7f96d9`, pre-rebase) | pass D (`79050bbd6`, rebased) |
|---|---:|---:|---:|
| lane total `DA:0` | 2375 | **2378** | **2378** |
| suite | 1979 / 0 / 11 ignored | 1979 / 0 / 11 | **1983 / 0 / 11** |
| run time | 438.66 s | 432.61 s | 426.54 s |

**A → C** is the seam (§11.7) and nothing else: the only three lines that change value are §1.2's
three movers, each on its `DA:0` side in C — `agent_bridge/presence.rs:112`,
`shutdown/services.rs:20`, `agent_host.rs:565`. `compare11c.py` recomputes both line sets from the
two lcov files and checks that A's 19 `agent_host.rs` rows map onto C's 20 by the two whole-line
shifts the edit makes — **+66** for old lines above `365` and **+63** below, because the seam adds
66 lines at old `111` and the four-line mode check at old `361-364` becomes one line — and that no
row appears or vanishes in another file.

What that pair had to prove is the half a green suite hides: that the seam's own lines are covered.
Every line of `start_mode`, `launch_mode`, the thread-local slot and `StartModeGuard`'s `set`/`drop`
reads `DA>0` in C: the two `select` tests between them take `launch_mode`'s armed arm
(`a_start_mode_the_entry_does_not_understand…`), its fall-through arm and `start_mode`'s `Ok` path
(`a_local_start_permission_is_honoured_only_…`), and `start_mode`'s `Err` arm.

**C → D** is the rebase, and it is not a no-op even though the total is the same number
(`open-cd.py` prints it):

| file | C (pre-rebase) | D (rebased) | why |
|---|---|---|---|
| `agent_host.rs` | 20 | **19** | `565` (old `502`) reads **covered** here: the race landed on its other side |
| `shutdown/services.rs` | 17 | **16** | `20` likewise reads covered |
| `agent_bridge/session_events.rs` | `195-197,212-214` | `210-212,227-229` | `57bf84ccb` inserted 78 lines in the file; same six lines, new numbers |
| `test_support/agent.rs` | `145,492,766,915` | `145,500,774,923` | `+8` lines in the file; same four lines, new numbers |
| `agent_bridge/global_loop.rs` | — | *waived, not open* | a file `dev-huichen` added after the base probe: its two `DA:0` lines are §3's new W21/W22 |

Two movers landing covered and two new test-side lines appearing in a new file keep the total at
2378 — arithmetic, not a claim that the rebase covered anything. The suite count rising 1979 → 1983
is `dev-huichen`'s four tests, not this branch's.

**Three passes were discarded rather than read this round**, and none of them is a number:

- `round11-A-flake-run.log` — a complete run with **one** failing test
  (`remote::control::tests::serving::a_client_role_change_runs_against_the_paired_machine`, which
  answered `phase: Stopped` from its bridge start and panicked in the fixture's own guard,
  `remote_peer/testing.rs:70`). The same tree then ran the whole `remote::` module three times
  (317 tests, 3/3 green) and the whole suite twice more (A and B, both green), so the failure did
  not reproduce; it is recorded here as a load-sensitive fixture failure and **not** as a verdict
  on this round's work. Its lcov was overwritten by the valid A pass, which is deliberate: a red
  pass has no verdict and must not leave a report that could be quoted.
- `round11-B` (first attempt) — killed while I still had test edits to make, because a pass measured
  on a tree that then changes is not a repeat of anything.
- `round11-focused-*` — a filtered run (`-- remote::trust`, `-- agent_host::block_fixtures`) used
  only to confirm the new fixtures hit their lines before paying for a whole-lib pass.

Earlier rounds' discards — `round9`'s three, `round8-full-lib-run.log` (parked), `round7-A-DISCARDED-*`,
`round6-B-DISCARDED-*`, `round5-B-DISCARDED-sigkill`, `round4-A-DISCARDED-two-failures` — are the
same rule: **a pass that did not finish green has no verdict, and its partial `.profraw` is not a
measurement.**

### 1.2 Lines that move between passes, named

| line | what it is |
|---|---|
| `agent_host.rs:565` (old `502`) | `server.as_mut().await?` in the shutdown-report arm of the start loop. `DA:0` in B and in C, `>0` in A, in the base probe and in D: whether the serve future is awaited after the shutdown report depends on which of two ready futures the select sees first. The number moved by §11.7's seam (`+63`). When it reads 0 it is a §4 row — that is what pass C's row 20 was — and pass D reads it covered, which is why §4's `agent_host.rs` row is 19 |
| `agent_bridge/presence.rs:112` | the `}` closing the attach-presence block. `DA:0` in the base probe, `>0` in A, `DA:0` in B, C and D: it reads whatever the last test to publish a presence event left behind. It was W8's closing-edge row in round 9 and is **not** claimed as covered here — `buckets11c.py`/`buckets11d.py` deliberately do not offer it the closing-edge waiver (§1) |
| `shutdown/services.rs:20` | `return Err(error.into())` when `super::failure()` already holds a recorded failure. `DA:0` in the base probe and in C, `>0` in A, B and D: an earlier test in the binary decides whether the process-global failure is still set. It reads 0 in some runs, so §4 keeps it whenever it does |

The rule this table carries: a line that takes different values in two passes of the same tree is
**not** a closure and **not** a waiver. It is a line whose input is another test's leftovers, and it
stays in §4 with the reason written down.

`remote_host/pairing.rs:1869` is the fourth of this family, and it is stable now for a reason worth
keeping: the `RelayEnv` fixture's drop arm executes only when `FUTURE_RELAY_URL` was already set
before the guard was created, which is decided by test order inside the file (round 7's order did,
round 9's and this round's do not).

### 1.3 The five refusal arms of the projection, and why the assertion is the cursor

`2e8130686` drives `handle_event_from` five ways. Each test asserts the return value **and** that
neither the run cursor nor the session cursor moved, because a refusal that advanced a cursor would
be silently skipped for the rest of the session — the event would be "handled", and never replayed.
Falsified one at a time: turning each of `1041`, `1048`, `1108`, `1115`, `1234`'s `return false`
into `return true` turns exactly one of the five red (`git show 2e8130686`).

## 2. Switch-lane lines (not this lane's business)

### 2.1 Their own files — 1884

The criterion is per file and it is the same one for all five: **every test in the file carries an
`#[ignore]` naming the process, broker or snapshot it needs**, so a default `cargo test` never
executes a line of it — the lines are not unreachable, they are unrun by *this* lane.

| file | lines | the `#[ignore]` reason in the source |
|---|---:|---|
| `remote/real_network.rs` | 788 | `real network: needs nats-server + a future-agent (docs/testing/real-network.md)` — a two-process exercise |
| `remote/download_tiers_network.rs` | 449 | `real network: needs nats-server (docs/testing/remote-download-tiers-live-2026-10-26.md)` |
| `remote/verify_e2e.rs` | 434 | `real broker: needs VERIFY_E2E_NATS_URL …` / `measurement: needs VERIFY_E2E_JOURNAL/…` |
| `remote/relay_e2e.rs` | 173 | `needs a running future relay serve (docs/guide/self-hosted-relay.md)` |
| `remote_host/sync_measurement.rs` | 40 | `requires isolated DB snapshot; run scripts/measure/measure-sync-browser.py` |

Byte-identical before and after (`1884 → 1884`): the campaign's rule for this lane is not to write
tests or change measurement for them.

### 2.2 Inside in-scope files — 125

- `host/src/tasks.rs:1918-2025` — **83 lines**: the two `#[ignore]`d tests
  (`a_queued_run_against_a_real_agent_ends_with_a_usable_answer`, and the manual
  `serve_pending_runs_until_idle` harness), which need a real Agent, a real model and credit. Their
  `#[ignore]` reasons are in the source.
- `host/src/remote/test_support.rs:294-339` — **42 lines**: `reconnect_secure_channel`, an IK
  reconnect helper whose only caller is `host/src/remote/verify_e2e.rs:2687`, i.e. the e2e leg.

### 2.3 The `fixture_mode()` arms a lib build cannot take — 7

`remote_peer/host.rs:40`, `remote/web_server.rs:16,39`, `remote/diagnostics.rs:26,28`,
`remote/supervisor/state.rs:37,48`.

Each is the arm taken when `crate::remote::fixture_mode()` is **false**. That function is
`cfg!(test) || FIXTURE_MODE.load(…)` (`host/src/remote/mod.rs:72-80`), and this lane compiles the
crate under `cfg(test)`, so the answer is a constant `true` here and the other arm is unreachable
by construction — including `web_server.rs:39`, where the `||` short-circuits before
`web_client_enabled_for_platform(…)`, and `diagnostics.rs:26,28`, the close and fallthrough of a
block that always returns.

**Falsifier**: `cargo llvm-cov -p future-host --tests`. There the lib is compiled *without*
`cfg(test)` (the integration binaries link it), `FIXTURE_MODE` starts `false`, and every one of
these seven lines executes; the fixture-mode arm it replaces then reads 0 instead. This is why the
lines are reported as another lane's rather than waived: a lane exists that measures them.

## 3. Waived constructs — 97 lines

Each row names the mechanism, the test that pins the neighbouring covered lines (the positive
control), and a falsifier. A waiver that cannot name its falsifier is not evidence
(`docs/testing/waiver-ledger.md`). `W1`–`W8` are the classes defined in
`.future/memory/coverage-llvm-cov.md`: W1 cfg/​platform · W2 defensive dead arm · W3 OS failure
injection · W4 race window · W5 attribution artifact · W6 ghost line · W7 mock closure ·
W8 dead producer/deliberately-unexecuted line.

| # | file:line | lines | class | construct | positive control | falsifier |
|---|---|---:|---|---|---|---|
| W1 | `host/src/remote/relay.rs:469,587,594,597` | 4 | W2 | the test fixture's own failure arms: `Ok(_) => panic!("{what}")` in `a_refused_grant`, the mock relay's socket-read `expect`, and the `continue` for a buffer that never held a request head | `remote::relay::tests::register_signs_the_room_request_and_mints_a_grant` and `…::a_relay_that_is_not_listening_is_a_transport_failure` run the same fixture on its success and error paths | hand the helper an `Ok(_)`, or open a connection that writes nothing: 469 and 597 are taken |
| W2 | `host/src/remote/control.rs:2135` | 1 | W2 | `Ok(_) => panic!("{what}")` in `a_refused_peer_request` (the line moved +1 when the control tests module took a `use` line) | `remote::control::tests::perform_peer_reads_the_list_and_asks_which_machine` uses the same helper on its `Err` arm | call it with an `Ok(PeerOutcome)` — the suite fails there |
| W3 | `host/src/remote/trust.rs:96-98` | **0** | **retired** | `#[cfg(not(test))] fn bundle_path()` was waived as a ghost line of the crate's second (dependency) compilation, with no executing caller in a `--lib` build | — | **it does not reproduce**: every pass this round took reads `DA:96,>0`, `DA:97,>0`, `DA:98,>0` (base `1`, A `4`, B `4`), so the lines are covered and the old row described a report that no longer exists. The line count is zero rather than three, and §11.6 records the correction |
| W4 | `host/src/remote/test_support.rs:784,789` | 2 | W1/W6 | the `else` arms of `cfg!(target_os = "macos")` in the mock's `probe_sandbox` answer (`"unsupported_platform"`, `"none"`) — this machine is macOS, so the other platform's text never executes | `agent_bridge::queries::probe_tests::the_sandbox_probes_ask_the_agent_and_map_its_answer` covers the same answer's mapping | run the suite on Linux: those two lines execute and the macOS ones read 0 |
| W5 | `host/src/remote/test_support.rs:801-808` | 8 | W8 | the mock's default `probe_thinking_level` answer — evaluated only when a test leaves the command unscripted | `agent_bridge::config::tests::a_thinking_level_probe_forwards_the_request_and_keeps_a_refusal_as_an_answer` owns that command via a script, so the default is bypassed on purpose | drop one `probe_thinking_level` script from any test: the default arm runs |
| W6 | `host/src/remote/test_support.rs:356-358` | 3 | W8 | `RecordingSink::is_empty` / `len` — accessors no handler test currently calls | the same type's `push`/`drain` are used by the handler tests | one assertion in any handler test covers all three |
| W7 | `host/src/remote/test_support.rs:2078,2308,2875` | 3 | W2 | failure arms inside tests: a `violations.push(…)` for a doc-contract breach, its `join` in the assert message, and `Err(error) => panic!(…)` in a deferred-arm matcher | the same tests pass, so their happy paths execute | break the doc contract the test checks, or answer the deferred call with a failure |
| W8 | 19 lines, listed in `coverage/2026-11/after/host/closing-edges-round7.txt` (`store/legacy_history.rs:24,81,212,260,265`, `store/migrations.rs:39,76,139`, `agent_bridge/stream.rs:318,388`, `agent_bridge/import.rs:632`, `application/threads.rs:420`, `store/cleanup.rs:456`, `store/deletions.rs:26`, `store/managed_cleanup.rs:28,38`, `store/review_snapshots.rs:203`, `store/runs.rs:184`, `store/approval_assessments.rs:63`) | 19 | W6 | a line that holds **nothing but** a call's closing error edge (`)?;`, `})?;`, `)?`) — "多行调用把 `)?;` 单独落一行 → 该行只有错误臂 → `DA:0`" (`.future/memory/coverage-llvm-cov.md`) | the statement itself ran: the line directly above each of these 19 reads `DA>0` (checked mechanically by `buckets11.py`). The closing-edge lines whose neighbour is *also* uncovered stay in §4 (`agent_bridge/config.rs:202`, `agent_client.rs:178,209`, `remote/web_server.rs:61`, `remote_host/pairing.rs:293`, `remote_platform.rs:53`, `remote/test_support.rs:67`, `agent_bridge/observer.rs:1049`) | put one of these calls on a single line (shrink its argument list into rustfmt's 60-column `fn_call_width`) and the line disappears from the next report with no test change; conversely a caller that actually forces the error edge — a closed store, an unreadable file — covers it |
| W9 | `host/src/remote_host/business/catalog.rs:104-106,122-130` | 11 | W2 | the two "the fork produced nothing usable" arms of the phone's `fork_session`, plus the `get_thread` failure beside them. All three sit behind one invariant: `agent_bridge::fork_agent_session` refuses a fork whose session id came back empty (`agent_bridge/session.rs:316-318`) and *creates* the thread itself, with that session id bound, before returning its id (`session.rs:373-384`, `get_or_create_thread_for_agent_session(… agent_session_id: Some(new_session_id))`) | `business::catalog::dispatch_tests::fork_session_creates_and_reports_the_child_conversation` and `…::a_refused_fork_is_reported_with_the_agents_reason` drive the same call on the success path and the refusal path, and both read the child back through the same `get_thread` | make `fork_agent_session` return an id it did not persist (a session the Agent forked on another machine, or a fork that returns the parent's id) — then 122-128 answers and all eleven lines execute |
| W10 | `host/src/remote_host/business/settings.rs:148-150,177-181` | 8 | W1 | the sandbox probe's non-answer arms: `product_sandbox_status()`'s `Err` (148-150, 179-181) and `product_sandbox_available()`'s `Ok(false)` (177-178). On macOS that function is `#[cfg(target_os = "macos")] { Ok((true, None)) }` (`settings.rs:301-310`): the sandbox is a constant there, so neither the `Err` nor a `false` availability has an input in this lane | `business::settings` tests drive `get_settings` and the settings write through `product_sandbox_available()`, so the macOS arm itself is covered | run the lane on Linux or Windows, where the answer comes from `agent_bridge::probe_sandbox()`: a probe failure reaches 148-150 and 179-181, and a host without a sandbox reaches 177-178 |
| W11 | `host/src/shutdown.rs:186-187,204-208` | 7 | W3 | the two `std::thread::Builder::new().spawn(…)` failures of the stop path: the cleanup watchdog (186-187) and the cleanup worker (204-208). Thread creation fails only when the OS refuses it | `shutdown`'s tests run the same `stop()` to completion, including the worker's finish/progress reporting that the arms surround | exhaust the process's thread budget (lower `RLIMIT_NPROC`/`ulimit -u` to what is already in use) and call `stop()`: `pthread_create` fails, `spawn` returns `Err`, and both arms answer |
| W12 | `host/src/remote_host/business/providers.rs:58-64` | 7 | W2 | `serde_json::to_value(view)` in `reply_view`, where `view: agent_providers::ProvidersView` is `Vec<BuiltinProvider>` + `Vec<CustomProvider>` of `String`/`bool`/`usize` fields (`agent_providers/mod.rs:59-76`). `to_value` fails only on a non-string map key or a non-finite float, and neither type occurs in the view | every provider test answers through `reply_view`, so the same `to_value` succeeds on the same types | add a field whose `Serialize` can fail (an `f64` that can be NaN, or a map keyed by a struct) — the arm then has an input and answers |
| W13 | `host/src/shadow_review/snapshot.rs:266` | 1 | W6 | the `paths = paths.len(),` field value of `try_stage`'s "skipped paths that no longer exist" warning. `tracing`'s field expressions are evaluated only inside the callsite's enabled block, and this one has **no hit counter of its own**: the region belongs to the callsite construction on `264` | `shadow_review::snapshot::tests::stage_warns_with_the_candidate_count_when_a_pathspec_matches_nothing` installs a thread-scoped subscriber and **asserts the recorded value** (`paths = 3`) — so the expression runs, on a line the report calls 0. The same walk through `enabled`/`new_span`/`record`/`record_follows_from`/`enter`/`exit` leaves the fixture itself with no unexercised method | `cargo llvm-cov -p future-host --lib` with that test present still prints `266` as `DA:0` while the assertion passes (measured again this round, `round7-A-missed.json`); delete the assertion and the run fails at `Some(3) != None` — the line is *executed*, so this is attribution, not reachability |
| W14 | `host/src/remote/control.rs:584-586` | 3 | W3 | `directory()`'s failure arm: `Err(error) => { eprintln!(…); return }`. It answers only when the FutureOS data root cannot be resolved at all — no `HOME`, no `USERPROFILE`, no passwd home — which no fixture can arrange without breaking every other test in the same binary | `…::the_control_loop_creates_its_directory_and_answers_what_it_finds` and `…::the_control_loop_gives_up_on_a_directory_it_cannot_create` run the same `directory()` call on its `Ok` path, and the second drives a **refused** `create_dir_all` into its own report-and-return | start the loop in a process whose home cannot be resolved (`env -u HOME -u USERPROFILE` with no passwd entry): `future_dir()` fails and 584-586 answer |
| W15 | `host/src/remote/control.rs:839` | 1 | W2 | the takeover match's catch-all `Err(error) => Err(error)`. `Supervisor::takeover` has exactly two outcomes — `device_offline` when this process holds no runtime for the device, and the status it just took | `…::a_takeover_hands_the_machine_over_or_names_a_device_with_no_bridge` drives both of those, and asserts the `device_offline` arm's own sentence | add a third failure to `Supervisor::takeover` (a status that cannot be projected, a `publish_control` that fails): the catch-all then has an input |
| W16 | `host/src/remote/control.rs:989-993` | 5 | W2 | the client role's unknown-op refusal, behind the router's own decision: `serve_one` sends a request to `perform_peer` only when `is_peer_op` accepts it, and `perform_peer` answers all five operations that function accepts | `remote::control::tests::the_client_role_operations_are_told_apart_from_the_host_ones` pins `is_peer_op`'s membership — the two sets agreeing is what makes this arm unreachable | add an op to `is_peer_op` without an arm for it (say `OP_ENABLE`): the router forwards it and 989-993 answer instead of the request reaching `perform` |
| W17 | `host/src/remote/control.rs:1238-1243` | 6 | W8 | the operation future inside `an_unknown_operation_is_refused_without_performing_anything`: the test hands `answer` a future that would set `performed = true` and return a status, and its whole point is that the future is **never polled** | the neighbouring `answer` tests hand the same shape to the same call and it does execute — `a_status_without_an_invitation_is_an_error_reply` runs `async { Ok(refused) }` to its own assertion | poll it: give that test a *known* op (`OP_STATUS`) and all six lines execute — which is exactly what its `assert!(!performed)` exists to prevent |
| W18 | `host/src/agent_bridge/observer.rs:1049` | 1 | W8 | the closing brace of the hydration refusal's `if let Err` block, whose only statement is `return false` — no input can execute the brace | `…::run_observer_defers_an_attach_whose_source_it_cannot_verify` drives the same `if let Err` on its refusal path, and its neighbours 1047-1048 are covered in this measurement (`round9-A-missed.json` lists only 1049 for the file) | make the block's last statement fall through instead of `return`: the brace then executes with no test change |
| W19 | `host/src/remote_host/pairing.rs:372` | 1 | W8 | the closing error edge of `PairingIdentity::new(code_expires_at)?` — `future_remote_crypto::generate_identity()` is the call inside it, and it fails only when the OS RNG fails | `…::create_pairing_success` runs the same `PairingIdentity::new` on its success path and `…::a_pairing_code_without_an_expiry_is_refused_by_name` covers the `ok_or_else` one line above, so 369-371 read `DA>0` in this measurement while 372 reads 0 | make `generate_identity` fail (a wrapper that returns `Err` once): 372 executes and the invitation is refused |
| W20 | `host/src/remote_host/pairing.rs:1352,1404,1451,1477` | 4 | W2/W5 | round 9's own test-side lines: the catch-all `other => panic!("expected the platform refusal…")` of two `match error` blocks (a passing test never takes it), and two hoisted `Path::display()` message arguments (`legacy.display()`, `pending.display()`) that an `assert!` evaluates only on failure | each of the two tests fails at the arm assertion the moment the platform's refusal stops arriving — measured in `round9-falsify.log` (T1, T2 for the catch-alls; T3, T5 for the assertions next to the hoisted arguments) | make the platform answer a non-`Remote` error in the first two tests, or make the unlink succeed in `removing_the_last_slot…`: the catch-all and the message argument both execute |
| W21 | `host/src/agent_bridge/global_loop.rs:121` | 1 | W2 | `LiveTask::stop`'s `panic!("a process-global agent loop did not stop before the next test scripted")` — the arm a green suite never takes, because a test's loop does stop inside the 5 s window | the two arms around it are covered in this measurement (`116` `DA:6`, `119` `DA:1`), and `agent_bridge`'s tests reach `stop` through the fixture teardown that makes the loop stop | give the loop a future that ignores the abort (an `async { … std::future::pending().await }` after its first poll): the 5 s window is reached and 121 answers |
| W22 | `host/src/agent_bridge/global_loop.rs:58` | 1 | W6 | the `});` closing `crate::runtime::spawn(async move { … })` in `GlobalLoop::spawn` — the report leaves the brace at 0 while the statement runs | lines `54-57` and `59` read `DA:6,6,3,3` and `6` in this measurement, i.e. the call and its body executed | put the spawn call on one line (it fits rustfmt's width without the `async move` block) and the row disappears from the next report with no test change — the same falsifier W8 carries |

Waived total: **97** (18 in rows W1-W7, 19 in W8, 33 in W9-W12, 1 in W13, 15 in W14-W17, 1 in W18,
1 in W19, 4 in W20, 1 in each of W21 and W22, and **0** in the retired W3). Nothing else in §4 is claimed as waived. W14-W17 were round 7's: the lines
that had been counted as *open* and are executed-but-unreachable from this lane for the reasons in
their rows. W18 and W19 are the two round 8 flagged for the next full pass — `observer.rs:1049` and
`pairing.rs:372` — and this measurement is that pass: `waived` 90 → 96, `open` 358 → 280. W20 is
round 9's own: four test-side lines its new tests add, named here rather than netted into the file
count.

Two corrections this round, both from reading the rows against a measurement instead of against each
other: **W3 is retired** — its three ghost lines read `>0` in every pass this round took (base `1`,
A `4`, B `4`), so the row described a report that no longer exists (§11.6) — and **W8 loses one of
its twenty**: `agent_bridge/presence.rs:112` reads `>0` in pass A and `DA:0` in pass B, which makes
it a line decided by what an earlier test left behind, so §1.2 keeps it named instead of §3 keeping
it waived. W21 and W22 are the rebase's: `dev-huichen`'s new `global_loop.rs` carries one test-side
panic arm and one closing brace, judged instead of left in §4 (§11.8). The line sums still account
for the total:
4+1+0+2+8+3+3+19+11+8+7+7+1+3+1+5+6+1+1+4+1+1 = **97**.

## 4. Open residual — 257 lines in 64 files

**Not waived.** Every row is the measurement plus whatever has actually been read; "not yet
read" means exactly that. Rows are `DA:0` line numbers in the tree this file records
(`cc2f93d42`, round 13); `buckets13.py` writes them as `round13b-open.json`, and `sec4-drift.py`
re-parses this table against that file so a typed row cannot drift from the artifact. Round 12's
pair (`buckets12.py` / `round12-open.json`) and round 11's (`buckets11d.py` /
`round11-D-open.json`) are kept as the record of what those passes produced.

Round 13 changed three rows and no others (`diff12-13.py` prints exactly these):
`shutdown/services.rs` 17 → 13 (`20` and `47-49` closed, §13.2), `agent_host.rs` 19 → 16 (`920` and
`1218-1219` closed, §13.3 — the other seven are the same harness guards under `+42`), and `tasks.rs`
14 → 12 (`126-128` closed and `2241` added by the new fixture's own `panic!`, §13.3). The lane total
is 2370, **nine fewer than round 12** and all nine closed by execution; the only line this round
added is its own fixture's failure message.

Round 12 changed four rows, all in §12.3: `tasks.rs` 15 → 14 (its `328` — the drop guard's
`record_cleanup_error` — is executed now that the fixture drives that arm instead of waiting for a
stopping neighbour), `shutdown/services.rs` 16 → 17 and `agent_bridge/global_loop.rs` 0 → 1 (its `20`
and `65` are §1.2's movers, reading `0` this pass after reading `>0` in pass D), and `agent_host.rs`
keeps 19 under new numbers (`+10` below `800`, `+36` below `954` — this round's own fixtures).
`runtime.rs` keeps 4 under `+12` (the accessor §12.1 added above them). The lane total is therefore
2379, one more than pass D, and none of that one is a new gap: it is two movers landing on their
uncovered side.

Round 11 changed six rows here. Two were closed by its own tests and are re-pointed from 17-26
lines down to 6 and 19 (`remote/trust.rs`, `agent_host.rs`); `shutdown/services.rs` is down to 16
because its mover `20` reads covered in this pass, while `agent_bridge/presence.rs` keeps its
mover `112` at 0; `agent_bridge/session_events.rs` and `test_support/agent.rs` keep their lines
under new numbers (the rebase added 78 and 8 lines to those files, §1.1.1); and
`remote/test_support.rs` appears for the first time with the two lines §10.6 had left unassigned
(`1119`, `2602`) — §10.6 said they could not be bucketed without a re-measured pair, and pass C is
that pair. `cli_tool.rs` (22) is still another lane's change in the same tree, and
`remote_peer/testing.rs` (1) is still round 8's regression guard.

| file | open lines | `DA:0` | mechanism |
|---|---:|---|---|
| `agent_host.rs` | 16 | 243,377-379,514,550,566,594,602,728,909-911,913-914,1123 | the closure's own `is_stopping()` read (`243` — `177` in the old numbering; it is unreachable while the first guard above it refuses, and §11.4's M2 is what shows it: remove that first guard and this one answers instead, with the same sentence. Round 12 pinned the *first* guard with an owned-service fixture — `recover-stopping-owned`, M6 — which is what makes that reading final rather than provisional), `Stopped` with no yield reason (`514`, old `451` — the attach-only refusal's last arm, and a race rather than a gap: `503-508` refuses the same phase synchronously just above it, so only a concurrent `stop()` can reach `513`, §13.3), worker-spawn failure (`377-379`, old `311-313`), the stop/serve precedence arms (`550`, `566`, `594`, `602`, `728` — old `487`, `503`, `531`, `539`, `665`), and the fixture harness's own failure arms (`909-914`, old `867-872`/`911`, and `1123`, old `1081`). Round 13 closed `920` and `1218-1219` — the two guards it could drive from the outside — and renumbered the rest by `+42`; before that the numbers had moved three times: round 11's fixtures added 66 lines at old `111`, §11.7's seam added 63 more below old `365`, and round 12's fixtures 46 below the fixture module |
| `cli_tool.rs` | 22 | 84,93,100,105,255-257,268-270,339-341,346,358,413-415,430,733,760,860 | **not this lane's work.** The cli lane's wave 16 (`d3fde9dcd`, `b5f1e7c89`, `9a1a89a87`) landed in `dev-huichen` between this lane's two measurements: it closed twelve of round 7's rows here (326-328, 333, 345, 385-387, 402, 705, 732, 832) and added fifteen new ones — the probe deadline's per-thread override (268-270), the discovery child's kill-and-report arms (339-341, 346), the two output-limit refusals (358), the discovery failure report (413-415), the pre-start report (430) and four message arguments (733, 760, 860). Measured here, read by that lane |
| `remote/trust.rs` | 6 | 169-174 | only `load_platform_certs`'s error collection is left: the `bundle_with_extra` arms behind its `OnceLock` (old 64-93) and the trailing-newline guard (old 87) were all closed by round 11's one-process-per-case fixtures (§11.3), which is why this row fell from 17 |
| `shutdown/services.rs` | 13 | 68,70-71,73,75-76,81,93,96,98-99,280,321 | service shutdown error arms and two closing braces. `20` and `47-49` are **gone from this row**: round 13 recorded a failure through `record_failure` and drove `prepare` (the arm is no longer reached by whichever neighbour left a failure behind) and drove `record_error` through `prepare`/`finish` the way the Desktop entry does, so the move is paid for instead of harvested (§13.2). What is left is the two remote shutdown arms (`68-76`), the owned-run drain (`81`), the Agent and background drains (`93-99`) — each needs a failing `wait_for_tasks` / `remote_peer::runtime::shutdown` / `stop_until` / `cancel_all_tasks`, none of which this crate can inject — plus `280` and `321`, both inside the module's own fixtures |
| `tasks.rs` | 12 | 228-230,234,439,476,482,572-573,1859,2176,2241 | store-open / delete / thread-load failure logs, plus the loop entries. `126-128` (`start_with_notifier`) left this row in round 13 — the notified loop now runs a queued request and asserts its notifier was called (§13.3) — and `2241` entered it: the new fixture's own `panic!` for a loop that never settles, which a green run never takes. `439`, `476-482` and `572-573` are the conversation-delete and thread-load failure arms (a damaged or concurrently deleted store), `228-230`/`234` the run store's own failure logs, `1859` and `2176` fixture-only. Round 12's `328` — the drop guard's `record_cleanup_error` — left this row: the fixture now borrows the stop flag and takes its ledger entry back (§12.1), so the arm is executed by the test that means to execute it instead of by whichever stopping neighbour happened to overlap |
| `remote_platform.rs` | 10 | 49-53,225,233,246,326,392 | the `from_pem_bundle` error arm (measured unreachable by `remote_platform::tests::a_relay_ca_that_cannot_be_used_is_named`) plus fixture arms |
| `remote_host/read_pages.rs` | 9 | 70,377-384 | one `break` in the page loop plus a fixture sink that must never be used |
| `agent_bridge/headless.rs` | 9 | 158-164,297,310 | the `JoinError` arm that turns a panicked prompt task into a user-facing reason, and two harness arms |
| `shadow_review/repository.rs` | 8 | 392,415,441,456,460,465,477,483 | not yet read |
| `remote_host/business/prompt.rs` | 7 | 148-154 | the `accepted_rx.await` `Err` arm — the acknowledgement channel closed before the prompt was accepted; no fixture drops that sender yet |
| `agent_client.rs` | 7 | 177-178,192,208-209,397,556 | the two `JoinError` arms (a panicking verify/connect task), plus the deliberate `panic!` inside a test's losing-installer closure and one `matches!` line |
| `remote/pairing.rs` | 6 | 53,55,62,75-77 | conversion arms and the `load_creds_checked` delegation |
| `agent_bridge/session_events.rs` | 6 | 210-212,227-229 | deletion-source verification and session-removal failure logs (same six lines as before the rebase, renumbered by `dev-huichen`'s `+78` in the file — §1.1.1) |
| `store/legacy_history.rs` | 5 | 131,145,164,218,229 | legacy recovery arms |
| `skills.rs` | 5 | 75-79 | the skill-guide fetch's success path (needs an HTTP fixture for the platform call) |
| `remote/commands.rs` | 5 | 1503,1508-1509,1583,1602 | not yet read |
| `crash_log.rs` | 5 | 161,464,472-474 | the child-process fixture's broken-stderr variant (`161` is the `path.parent()` `None` arm) |
| `test_support/agent.rs` | 4 | 145,500,774,923 | not yet read (three of the four renumbered by the rebase's `+8`; `145` is unchanged) |
| `test_support.rs` | 4 | 67,83-85 | `configure_entry_fixture()` (83-85) is the switch the entry lane turns on; calling it from a lib test would assert a `cfg!(test)` constant that is already true, so it is left open rather than covered by an assertion that cannot fail. `67` is an assert's message argument |
| `store/reconcile.rs` | 4 | 60-62,149 | the `record_thread_source` failure log, and the legacy-history skip |
| `store/cleanup.rs` | 4 | 440,444,466-467 | not yet read |
| `startup.rs` | 4 | 216,365-367 | the watchdog thread-spawn failure (216) and a test's reporter closure that the failing launch deliberately never calls (365-367) |
| `runtime.rs` | 4 | 302-303,305-306 | a test's task bodies that the frozen registry deliberately never polls. Moved `+12` by §12.1's `take_cleanup_errors` accessor, which sits above them |
| `future_login.rs` | 4 | 345-346,398,475 | not yet read |
| `agent_bridge/import.rs` | 4 | 190,458,535,595 | not yet read |
| `agent_bridge/config.rs` | 4 | 199-202 | not yet read (a closing edge with an uncovered neighbour) |
| `scheduler.rs` | 3 | 285,290,438 | test assert message arguments and a `panic!` for a schedule that must never poison twice |
| `remote_host/files.rs` | 3 | 386,1241,1279 | not yet read |
| `remote_host/business/tasks.rs` | 3 | 194,197,1194 | not yet read |
| `remote/supervisor/start.rs` | 3 | 33,38-39 | the fixture-mode branch of `start_once` |
| `remote/secure.rs` | 3 | 39-41 | not yet read |
| `instance.rs` | 3 | 24,53,80 | the no-override identifier (24), and two `directory.parent()` guards that need a path with no parent |
| `files.rs` | 3 | 637-639 | not yet read |
| `application/threads.rs` | 3 | 117,147,421 | `update_thread_*`'s agent-propagation block closers (117, 147: the brace after the propagation call, reached only when the call is skipped) and one brace behind a `?` |
| `application/skills.rs` | 3 | 48-50 | the `get_skill_guide` delegation (needs the platform HTTP fixture) |
| `store/workspaces.rs` | 2 | 60,914 | not yet read |
| `shadow_review/maintenance.rs` | 2 | 69,100 | the `}` after a failed consistency check and the same for interrupted-run recovery |
| `remote_peer/transfer.rs` | 2 | 45-46 | not yet read |
| `remote_host/command_diagnostics.rs` | 2 | 71,136 | a binary reply's byte count and the `replied=none` branch |
| `remote_host/business/history.rs` | 2 | 305,325 | the `get_event_content_range` dispatch arm and its failure paths |
| `remote/web_server.rs` | 2 | 60-61 | the `local_addr()` failure arm |
| `remote/test_support.rs` | 2 | 1119,2602 | the two lines §10.6 named and could not bucket without a re-measured pair: `1119` is the eviction arm of the mock's `PublishLog::record` (`RECORDED_PUBLISHES` is 2048, the heaviest fixture publishes 300 — reachable, not reached), and `2602` is the `matches!(` opening line of a test's own assertion, a macro-attribution line whose neighbours are covered (§3's W13 is the same family) |
| `events.rs` | 2 | 203,226 | two `panic!` arms inside tests (a `let … else` that the passing test never takes) |
| `environment.rs` | 2 | 67,125 | the previous-log preservation failure report, and `File::open` failing for a reason other than `NotFound` |
| `agent_bridge/stream.rs` | 2 | 476,1539 | one `break` in the collector's re-attach loop (476) and a test's `panic!` for a fold that must end (1539) |
| `agent_bridge/run_control.rs` | 2 | 155,159 | two closing braces after a block that ends in `return` — attribution, not a statement. Re-anchored from 141-142: the round-2 tests added above them moved the pair down by 14 lines (§15.3) |
| `agent_bridge/reconciliation.rs` | 2 | 488-489 | the two block-closing braces after `settle_from_agent_terminal` `return`s |
| `agent_bridge/prompt.rs` | 2 | 235,258 | a conversation with preserved history but no writable session, and a recovery archive whose entries are all non-conversational |
| `workspaces.rs` | 1 | 64 | `delete_workspace`'s empty thread list — the `has_presentation()` false arm, which reads 0 only when no test has attached a sink yet (order-dependent) |
| `test_support/timing.rs` | 1 | 173 | not yet read |
| `tasks/service.rs` | 1 | 599 | an assert's message argument in the `without_an_override` test |
| `store/threads.rs` | 1 | 1899 | a test's `remove_dir_all` guard, reached only when the generated directory already exists |
| `store/approval_assessments.rs` | 1 | 172 | not yet read |
| `remote_peer/testing.rs` | 1 | 70 | the fixture's own `panic!`: "a host bridge that started must show an invitation". The `let … else` arm runs only when a started bridge answers no invitation — the exact failure round 8's `cleanup_host` guard exists to catch (§9.2), which is why a green suite never takes it |
| `remote_peer/runtime.rs` | 1 | 355 | not yet read |
| `remote_peer/host.rs` | 1 | 158 | the assert-message argument of the `convert` test |
| `remote_host/session_files.rs` | 1 | 74 | a `metadata()` failure between listing and stat |
| `remote_host/pairing.rs` | 1 | 1869 | the `RelayEnv` fixture's restore arm — it executes only when `FUTURE_RELAY_URL` was already set, so its coverage is decided by test order (§1.2). The file's 21 other lines were closed in round 9 (§10.2); of the two left, one is W19 and four are W20 |
| `remote_host/business/transfers.rs` | 1 | 59 | not yet read |
| `error.rs` | 1 | 106 | a remote-client error → `host::Error` conversion arm |
| `build_info.rs` | 1 | 171 | not yet read |
| `auth_store.rs` | 1 | 281 | not yet read |
| `agent_bridge/global_loop.rs` | 1 | 65 | `previous.stop()` in `spawn` — the arm only a second `spawn` on a live loop takes, and whether some other test leaves one behind is order, not this file's business. It reads `>0` in pass D and `0` here (§1.2's mover class, with §3's W21/W22 sitting above it) |
| `agent_bridge/presence.rs` | 2 | 86,112 | `86` is not yet read; `112` is the `}` closing the attach-presence block, which reads whatever the last test to publish a presence event left behind — `>0` in round 12's first pass, `0` in its fourth, with no change to the tree in between (§1.2) |

### 4.1 The `spawn_host` block: measured, not waived

Round 6 judged this block **OPEN** and named a supervisor fixture as what would measure it. Round 7
builds the fixture; the block is now measured except for three lines, and §4 holds no part of
`remote/control.rs`'s loop at all.

- **The loop itself.** `the_control_loop_creates_its_directory_and_answers_what_it_finds` starts the
  real `spawn_host()` with the data directory **not yet created**, one abandoned request already on
  disk beside a live `status` request, waits for the reply file a terminal would poll, reads it back
  with `read_reply`, and asserts the projection came back — then that the sweep removed the request
  nobody can be waiting for, that the served one was consumed, and (on unix) that the directory is
  `0700`. It aborts the loop through the task registry the shutdown paths use
  (`crate::runtime::cancel_test_tasks`), which is the only cancel path a process-lifetime loop has.
- **The failure arm.** `…_gives_up_on_a_directory_it_cannot_create` puts a *file* at `run/`, starts
  the loop, asserts the directory was never created, then frees the path and leaves a request: nothing
  answers it, which is what proves the loop returned instead of polling a directory it never made.
  `a_directory_that_cannot_be_read_lists_no_requests` covers `requests()`'s unreadable-directory arm.
- **The `perform` arms.** `an_invitation_from_a_desktop_that_is_on_reaches_the_platform` (767-777),
  `a_removal_reaches_the_running_supervisor_and_the_book` (792),
  `a_takeover_hands_the_machine_over_or_names_a_device_with_no_bridge` (831-837) and
  `the_terminal_switch_turns_the_desktop_off_and_on_and_stores_it` (847-856) drive the host role
  through a real supervisor over `FakeNats`, a scripted `MockPlatform` and a pairing book on disk —
  the services the arm *is* glue to, not a stub for `perform`.
- **What is left of the file — 16 lines, all §3 rows.** The `directory()` failure (W14: no
  `HOME`, no `USERPROFILE`, no passwd home), the takeover match's catch-all (W15), the client role's
  unknown-op refusal behind `is_peer_op` (W16), the operation a refused request proves is never
  polled (W17) and the fixture's own `Ok(_) => panic!` (W2).
- **Not measured, and why: the client role's changing half.** `perform_peer`'s connect / disconnect /
  takeover / remove arms were written against `remote_peer::testing::fixture` (a real host bridge on
  the in-process broker) and **measured red once in a full parallel run**: the fixture's `start_host`
  took its invitation while `remote::verify_e2e`'s driver body was stopping this process's
  supervisor, so the start was refused at the access epoch and answered `Stopped` — no code, panic at
  `remote_peer/testing.rs:68`. Green in isolation and in the whole `remote*` subset (647 tests), red
  at the end of the full suite. A one-in-N test is worse than fifteen uncovered lines, so the test was
  dropped rather than retried, and the hazard is named here instead: **the `verify_e2e` driver
  fixtures start and stop the process-global supervisor without taking `TEST_HOME_LOCK`**, which any
  remote-host test can lose against. That is the next thing to fix in this crate's test
  infrastructure — not a product seam, and not this lane's call.

Removed from the block this round (and now §3 rows rather than open): `767`, `776` (macro-attributed
condition and the brace after its `return`, both executed by the switch-off test above them),
`989-993`, `1238-1243`.

**Round 9 note.** The paragraph above is round 7's account of why `perform_peer`'s changing half was
still open. Round 8 built the fixture and drove it (§9.2: the `suspended` host role outliving its
fixture was the blocker, not the pairing), and round 9's measurement is the first that sees the
result: `remote/control.rs` now has **16 open lines, all of them W14-W17**, and no part of the
supervisor or client-role block is in §4.

### What needs a product seam (judged OPEN, not waived)

Two blocks cannot be measured without changing product code to make themselves observable, or
without a parallel process. They stay open and the missing piece is named:

- `remote_host/business/prompt.rs:148-154` — the `accepted_rx.await` `Err` arm. Needs a way for a
  test to drop the acknowledgement sender; today it is an internal `oneshot` created inside the
  handler, so no fixture can reach it.
- `remote/trust.rs:64-93` — `bundle_with_extra`'s four arms inside one `OnceLock` closure, of which
  at most one runs per process. Needs the body extracted from the closure, which is product code
  written for the measurement (§5.8).

`remote/control.rs`'s supervisor block used to be the third: round 7's loop fixture measures it
(§4.1).

## 5. Rejected approaches (this lane)

1. **Classifying a file by "it has `mod tests`".** The earlier pass's method for 359 lines;
   measurement settled it (§6).
2. **Trusting an `after-lcov.info` whose run was killed or failed.** The first measurement of this
   campaign merged a corrupt profraw (`warning: … invalid file header` / `error: no profile can be
   merged`). Later instances of the same trap were thrown away instead of read:
   `round4-A-DISCARDED-two-failures.info` (a green-looking lcov from a run in which two new tests
   failed at their first assertion), `round5-B-DISCARDED-sigkill.info` (partial profraws from a
   `SIGKILL`), and this round's `round6-B-DISCARDED-superseded-*` (a pass over a tree the round
   then changed, §5.14).
3. **Adding `#[ignore]`.** Forbidden, and it would hide a gap behind the very mechanism that makes
   the switch-lane files read 0.
4. **Waiving `relay_trust_anchors`'s `from_pem_bundle` error arm by argument.** Tried as a
   measurement instead: three malformed inputs produced either one accepted certificate or an
   empty bundle. The arm has no reachable input from `--relay-ca`, and that is recorded by a test.
5. **Waiving `remote/test_support.rs:294-339` as a dead producer (W8).** Written down, then
   falsified before it shipped: `reconnect_secure_channel` is called by
   `host/src/remote/verify_e2e.rs:2687`. Reclassified into the switch lane (§2.2).
6. **Counting the switch-lane files as progress.** They are reported separately and deliberately
   unchanged (`1884 → 1884`).
7. **A "cover `spawn_host` by asserting its log lines" test.** The loop only logs on a
   data-directory failure, and any test that started it would leave a process-lifetime poll loop
   behind for every later test in the binary. Left open instead, now with the judgement in §4.1.
8. **Test-only seams for `remote/trust.rs`'s `bundle_with_extra`.** Extracting its body out of the
   `OnceLock` closure would make all four arms testable, but the extraction is product code written
   for the measurement. Left open rather than reshaping the function to be measured.
9. **Waiving `agent_host.rs:144,177` as "unreachable".** They are the `request_scope::is_stopping()`
   arms: falsifiable by closing process-wide command admission, which is one-way. Measured as open.
10. **A `--relay-ca`-style env fixture for `cli_tool::discover`'s `"development"` label.** The
    candidate that produces it is `#[cfg(all(debug_assertions, not(test)))]`, so this lane compiles
    it out. Recorded as open with that mechanism.
11. **Two passes in one shell call.** The suite needs ~7 minutes per pass and a sandbox call is
    capped at 600 s: a killed pass leaves partial `.profraw` files that look like a measurement.
    Both passes run detached, each with its own log. (Killing the script does **not** kill the
    `cargo-llvm-cov` child — `pkill -f cargo-llvm-cov` does, and that is what "discarded" has to
    mean: a pass whose children are still writing is not one to read.)
12. **Writing the capability-gate tests against the bridge mock and a `TestHome`.** One mock family
    per module: the bridge mock and the remote mock each re-point the process-wide
    `FUTURE_AGENT_GRPC_ADDR` at their own server, so a test in one family can have its command
    answered by the other's default script. Proven deterministic in the previous round; the rule
    stands.
13. **Asserting that a lib test binary has no presentation sink.** `events::attach` is a
    process-global `OnceLock` and `agent_bridge/observer.rs:2501` attaches one, so
    `has_presentation()` depends on which test ran first.
14. **A `tracing` subscriber with all seven `Subscriber` methods as a measurement fixture.** The
    first version of the W13 fixture left five of them (`new_span`, `record`, `record_follows_from`,
    `enter`, `exit`) unexercised — 22 newly uncovered lines, in this lane, bought by the test that
    was supposed to *reduce* the count. Measured and then reshaped instead of waived: the test now
    drives a span through every hook (`info_span!` + `record` + `follows_from` + `in_scope`), and
    the suite reads 0 for the fixture. What it cannot do is move `snapshot.rs:266` — the field
    evaluates (asserted) and the line still reads `DA:0`, which is the W13 row in §3.
15. **Reading a "complete-looking" lcov from a partial run.** This round's first look at the fixed
    tree was a filtered pre-measurement run (`cargo llvm-cov … -- shadow_review::snapshot`), which
    covers only that file's tests. It is fine for checking one file's lines and is never quoted as a
    lane number; the recorded pair is measured by the scripts, from a clean instrumented build. Its
    lcov is kept on disk as `round6-A-DISCARDED-premeasurement-lcov.info` for exactly that reason —
    it is the same number, and it is not the measurement.

16. **Reading a parked pass as a measurement.** This round's first B attempt never finished: after
    twelve tests it sat at 0 % CPU for seven minutes. `sample` (kept as
    `host-lock-parks-2026-11-01.txt`) names the parks and nothing more — every test thread waits on
    one of the two process-wide fixtures (`test_support/agent.rs:428` = `MOCK_LOCK`, 31 threads;
    `agent.rs:695` / `auth_store.rs:194` = `TEST_HOME_LOCK`, most of the rest) with the mock's
    runtime idle, which is the same signature as the previous round's unproven cycle. It is **not**
    this round's code: the parked tests are the `approval`, `config`, `config_observer`, `headless`
    and `import` families, none of which this round touched, and the same suite passed three times
    today (two measurements and a pre-measurement run). So this file claims no mechanism, records
    the frequency (one parked pass in three full runs) and applies the killed-pass rule: discard it,
    re-run, and keep the sample as evidence. Naming that cycle needs a lock-order probe the fixtures
    do not have; it is the one thing an operator should look at first if the suite ever stalls in
    CI.

17. **Calling the park "just the lock serializing the suite", and speeding the fixtures up.** Round 7
    parked again — one pass of two — on the same five families, and this time the dump was classified
    rather than only kept (`round7-park-sample-2026-11-01.txt`, `park-locks.py`): 100 threads, 0 % CPU
    for the whole 5 s window, **30 threads waiting to *take* a fixture and none of them holding one**
    (12 in `mock_agent_with_cleanup` = `MOCK_LOCK`, 18 in `TestHome::with_cleanup`/`HomeGuard` =
    `TEST_HOME_LOCK`), 63 in a tokio `park_condvar`, 4 in `kevent`, and the harness's main thread
    waiting for a completed test. The two readings that follow are different and must not be
    conflated:

    - **The suite's ~430 s is serialization, by design** (§8): a fixture holds `TEST_HOME_LOCK` for
      its whole lifetime because a test publishes `HOME` as a real environment variable. That is
      slow, not broken, and there is nothing to optimize in `approval`/`config`/`headless`/`import`.
    - **A park is not that.** Every thread that could make progress is queued behind a fixture whose
      holder is not on a CPU, so the holder is either a task **parked inside a tokio runtime while
      holding the guard** — the shape these tests deliberately have, `#[allow(clippy::await_holding_lock)]`
      is on the very tests that parked — or a lost wakeup in the mock's runtime. This file records
      that shape and the frequency; it does **not** claim the mechanism.

    For the next operator: do not add `#[ignore]`, do not "optimize" those families for speed, and
    do not read a parked lcov. The check that would name it is a fixture that logs acquire/release
    with the task id around `mock_agent_with_cleanup` / `TestHome::new` and re-runs the five families
    alone: a guard acquired by a task that never resumes is the signature.

## 6. The pending §359 question: `relay.rs` + `pairing.rs` + `control.rs`

**Answered by measurement: they were real gaps, not a classification artifact.**

| file | before | after (`round9-A-lcov.info`) | of which switch lane | of which waived | open |
|---|---:|---:|---:|---:|---:|
| `remote_host/pairing.rs` | 120 | 6 | 0 | 5 (W19, W20) | 1 |
| `remote/relay.rs` | 124 | 4 | 0 | 4 | 0 |
| `remote/control.rs` | 138 | 16 | 0 | 16 (W2, W14-W17) | 0 |
| **total** | **382** | **26** | **0** | **25** | **1** |

The "has `mod tests`" heuristic happened to point at the right files for the wrong reason: the
lines were genuinely missed, and 270 of the 382 closed as soon as each file's protocol was driven
with a real fixture (round 5), then another 41 in round 7 (§1), and the rest as those files'
fixtures matured: round 8 measured `remote/control.rs`'s client role (§9.2) and round 9 measured
`remote_host/pairing.rs`'s sweep and unlink refusals (§10.2). Of the 26 lines left, 25 are §3 rows
and **one** is open — the `RelayEnv` fixture arm whose coverage is decided by test order (§1.2).

## 7. Gates run on this branch

- `cargo fmt -p future-host --check` — clean (the measurement is post-fmt).
- `cargo clippy -p future-host --all-targets -- -D warnings` — clean. The one fixup this round was
  `cargo fmt` reflowing the new fixtures' call sites; nothing after the measurement changed a line
  the report records.
- `cargo test -p future-host` — lib **1969 passed / 0 failed / 11 ignored** in 431.55 s, twice
  (§1.1: the repeat is 520.38 s and agrees line for line). Round 8's parked and overflowed
  passes are accounted for in §1.1 and §10.1.
- `python3 scripts/coverage/lane-check.py docs/testing/coverage-waivers-2026-11/host-lane.json` —
  `ok: host/rust-lib at b50efdb55 — 2392 uncovered (2016 switch lane / 96 waived / 280 open)`,
  with the artifact recomputed and the per-line inventory compared (`lcov agrees`, `inventory
  agrees`).
- Round 8's 7 tests are: 4 in `remote::control::tests::serving` (invitation from a Desktop that is
  on, a removal through the supervisor, a takeover answered and one refused, the terminal switch
  stored both ways) and 3 loop/fixture tests (`spawn_host` answering and sweeping, `spawn_host`
  giving up on a `run` path it cannot create, `requests()` on an unreadable directory). Round 9's 6
  are listed in §10.2 and §10.3.

## 8. The lane's suite runtime, and why a 120 s check cannot pass

The lib suite takes **431-520 s** (round 9's two measured passes; it was 426-435 s in round 7 on a smaller suite). The 2× that used to sit on top of that
came from one fixture, and the measurement is worth keeping because every host verification pays
it:

- `test_support::tasks::task()` used to set every task's `cwd` to `std::env::temp_dir()`. A task's
  `cwd` becomes its conversation's workspace path, and the shadow-review before-snapshot measures a
  **non-git** workspace by walking it (`agent_bridge::review::capture_before` →
  `shadow_review::evaluate_volume`). So every task run walked the whole shared temp directory —
  measured at **36 s, 44 s and 54 s** for the *same single test* as TMPDIR filled up.
- `95a4299b0` gives each task an empty directory under a per-process root: that one test drops to
  **0.56 s**, `tasks::` to 4.7 s, and the whole lane to ~430 s. No assertion changed.

What is left is structural and deliberate: `test_support::agent::TestHome` **holds the
process-wide `TEST_HOME_LOCK` for its whole lifetime** (`host/src/test_support/agent.rs:686`,
because a test publishes `HOME`/`FUTURE_HOME` as real environment variables). Tests therefore run
essentially one at a time — 1969 tests × ~0.22 s ≈ 430 s.

**This serialization is the runtime, not the stall.** A pass that stops making progress does so at
0 % CPU with every fixture thread queued behind a holder that is not running — a different thing with
a different cause, recorded in §5.17. Nothing in this section is an optimization target for the
`approval`/`config`/`headless`/`import` families.

**So the machine check `cd .worktrees/cov-host && cargo test -p future-host --lib` exits 0 but needs
~7 minutes of budget.** A 120 s timeout reports a validator failure on a suite that is green: the
goal kernel runs a `--verify` command with `sh -c` and kills it after `DEFAULT_TIMEOUT` = **120 s**
(`orchestration/goal/src/validator.rs`), unless the orchestrator process itself has
`FUTURE_GOAL_VALIDATOR_TIMEOUT_SECS` set (`orchestration/goal/src/executor.rs`, `run_validator`).
On timeout the kernel records **`Inconclusive` — "validator failed to run"**, which says nothing
about the artifact.

### The gate this lane should carry instead

`scripts/coverage/lane-check.py` + `docs/testing/coverage-waivers-2026-11/host-lane.json` — **0.1 s**,
deterministic, and red when the numbers stop matching the tree. It ties three things together:

1. the lane record's buckets must add up (`switch + waived + open == lane total`);
2. the doc must quote the same total, the same waived/open counts and the measurement commit, so
   the prose cannot drift from the record;
3. when this machine still has the lcov artifact, per-line `DA:0` over the recorded scope is
   **recomputed** and must equal the record — a stale report, or a "complete but almost all zero"
   one written before the run finished, fails here instead of passing silently.

```bash
cd .worktrees/cov-host
python3 scripts/coverage/lane-check.py docs/testing/coverage-waivers-2026-11/host-lane.json
```

## 9. Round 8 — the client role's change half, the discovery pass, and a stack overflow that stops the full pass

Round 8 closes the two §4 rows this file called most specific: `remote/control.rs`'s client-role
changing half (**29 lines → 0**) and `agent_bridge/observer.rs`'s discovery/source arms (**28 of 29**;
the last one moves to §3, W18). **It does not move the lane's total, waived or open figures**, because
the whole-crate pass could not be taken on this machine: see "the blocker" below. The §1 numbers stay
the round-7 measurement until a full pass runs; what changed is recorded here, per line, from a
*focused* instrumented run.

### 9.1 What the focused run measures

`round8-focused.sh` cleans, rebuilds instrumented and runs the two families this round touched —
`remote::control` and `agent_bridge::observer` — then writes
`coverage/2026-11/after/host/round8-focused-lcov.info`. **120 passed / 0 failed in 13.95 s**, rc 0 for
both the run and the report.

`python3 coverage/2026-11/after/host/round8-lines.py round8-focused-lcov.info <file> <lines…>`
reads the per-line verdicts out of it:

| file | the §4 lines | result in the focused lcov |
|---|---|---|
| `host/src/remote/control.rs` | 939-941,945-946,951-952,960-966,970-975,981-987,997-998 (29) | **29 / 29 covered** |
| `host/src/agent_bridge/observer.rs` | 369-376,398-403,790-796,806-812 (28) | **28 / 28 covered** |
| `host/src/agent_bridge/observer.rs` | 1049 (1) | still `DA:0` — §3, W18 |

This is a *focused* run: it proves the tests reach those lines, not what the lane's whole-file totals
are. The lane record keeps round 7's `da0_total` / `waived` / `open` for that reason, and
`lane-check.py` still recomputes them from `round7-A-lcov.info`. *(Round 9 is the full pass this
section was waiting for: §10.1 clears the blocker, §1 carries the new numbers — 2392 / 96 / 280 —
and the record now cites `round9-A-lcov.info` at `b50efdb55`.)*

### 9.2 How the client role's change half was reached

Two things were in the way, and only one of them was about pairing.

1. **`suspended` outlived its fixture.** It is process-global, and the per-fixture reset
   (`remote::reset_after_shutdown_for_test`) only resets a server that was *closed*. The switch
   round's own suspend test clears `start_requested` before it ends, leaving `suspended` set for the
   rest of the process — so every later `start` took `start_generation`'s
   `!start_requested || suspended` arm and answered an **empty** status: no bridge, no invitation.
   The paired-machine fixture then failed on `host shows an invitation`, which names nothing about
   the pairing. `cleanup_host` now stops the host role before it resets it (the same rule the rest of
   that list already followed), and `start_host` reports the whole status instead of the missing
   field.
2. **The guard.** `remote::tests::runtime_tests::a_suspension_does_not_outlive_the_fixture_that_set_it`
   suspends a machine, drops its `HomeGuard`, acquires the next one and asserts `suspended` is clear
   and `start_requested` is false. Falsified once: with the `cleanup_host` drain removed the test
   fails at the second assertion, with it restored it passes.

With the machine drained, `remote::control::tests::serving::a_client_role_change_runs_against_the_paired_machine`
drives all four operations of `perform_peer` against a real host bridge on the in-process broker —
connect (the answer reads the list back), takeover (the host answers `changed: false` for a machine
it already drives, and a silent field is a result, not a refusal), disconnect (the pairing survives)
and remove (with the platform scripted to refuse the revoke: the row is gone locally and the note is
the only place the operator learns the cleanup is owed).

### 9.3 The discovery pass and the observer's source arms

`agent_bridge/observer.rs`'s four silent arms are driven through one tick of the real
`spawn_session_discovery` loop, with the real store and a scripted Agent:

| test | arm | what it prints, and therefore what it asserts |
|---|---|---|
| `a_discovery_tick_releases_a_deletion_intent_no_client_can_deliver` | 369-374 | `released 1 undeliverable deletion intent(s)` |
| `a_missing_delete_outbox_is_reported_and_the_loop_keeps_ticking` | 375-376 | `undeliverable delete reconcile failed: no such table: agent_delete_outbox` |
| `a_discovery_tick_removes_a_conversation_the_agent_confirmed_deleted` | 398-403 | `removed 1 conversation(s) deleted outside the GUI` |

Each fixture is scripted so the loop's own question is the only one the Agent is asked (one presence
answer shape, no ordering): the release test has no mirrored conversation at all, and the deletion
test has no fence. The first attempt put both in one tick and failed — `session_presence` requires
the answer to name *exactly* the ids asked for, and the two passes ask about different batches.

The observer's attach loop gets 790-796 and 806-812:

- `run_observer_defers_an_attach_whose_source_it_cannot_verify` scripts a `deleted` presence answer,
  so the source check refuses, the observer names the check, backs off and re-attaches; the
  assertion is that it asks at least twice and that **nothing is replayed before the source is
  verified**.
- `run_observer_resets_its_cursors_when_the_source_changes` re-attaches onto a new restore generation
  of the *same* database (a different database id is refused one layer earlier, by the same source
  check — measured, not assumed) and asserts the run binding is gone. Falsified once: with the
  generation unchanged the assertion fails, because the first attach's `agent_start` is what sets the
  flag. The second cycle's stream is `StreamScript::Hang`, so the loop parks there instead of
  starting a third attach and re-setting it.

### 9.4 The blocker: the full `--lib` pass overflows a tokio worker's stack

A whole-crate pass cannot be completed on this machine right now, so §1's totals stand:

| run | filter | result |
|---|---|---|
| `round8-full-lib-run.log` | none | parked at 0 % CPU in `agent_bridge::import`, 23 threads queued on `TEST_HOME_LOCK` and 7 on `MOCK_LOCK`, no holder running (`sample` → `park-holders-round8.py`); discarded, never read |
| `round8-remote-module.log` | `remote::` | `thread 'tokio-rt-worker' has overflowed its stack` |
| `round8-verify-e2e.log` | `remote::verify_e2e` | same, at `the_baseline_monitor_reading_runs_before_the_traffic` |
| `round8-verify-e2e-baseline.log` | same, **this round's changes stashed** | same overflow → **not this round's** |
| `round8-remote-peer-baseline.log` | `remote_peer::`, changes stashed | same overflow → **not this round's** |

The stack overflow is reproducible on a tree with this round's work stashed and reproduces under the
env round 7 used (`HOME` at the worktree's `target/test-home`, `ulimit -n 8192`), so it is not an fd
limit and not a fixture this round added. It is the reason the lane reads round 7's numbers: a pass
that dies mid-run has no verdict to report, and a report written from partial profraw is exactly the
"complete but almost all zero" shape §7.3 warns about.

**Status (round 9): both overflows are gone on this tree — see §10.1 for the two runs that
reproduce round 8's filters and finish green, and §1.1 for the two full passes that followed.** The
park in `agent_bridge::import` is still unexplained and did not recur in round 9's two passes; it
stays recorded here rather than retired.

## 10. Round 9 — the overflow is gone, the lane measures itself again, and the two blocks that were left

### 10.1 The blocker: `remote_peer`'s stack overflow **no longer reproduces**

Round 8 could not take a whole-crate pass (§9.4). The first thing this round did was re-check that
claim **on the current tree**, before writing any test, because a blocker that has silently gone is
worse than one that is named — every later round would keep paying for it:

| run | filter | command | result |
|---|---|---|---|
| `round9-peer-check.log` | `remote_peer::` | `cargo test -p future-host --lib -- "remote_peer::"` | **131 passed / 0 failed / 211.42 s, rc 0 — no overflow** |
| `round9-verify-e2e-check.log` | `remote::verify_e2e` | `cargo test -p future-host --lib -- "remote::verify_e2e"` | **20 passed / 0 failed / 4 ignored / 5.45 s, rc 0 — no overflow** |

Both are the exact filters that produced `thread 'tokio-rt-worker' has overflowed its stack` in
round 8's logs, under the same env (`HOME` at the worktree's `target/test-home`, `ulimit -n 8192`,
toolchain 1.99.1). The verdict is therefore **"已不复现" / "does not reproduce"**, not "fixed here":
this round changed no product code and no thread-stack setting, and the tree it measured contains
the other lanes' work that landed in `dev-huichen` between `deb03ec4a` and `b50efdb55`. The honest
statement is the measurement: *at `b50efdb55`, both filters run to completion, so the pass is
available again.* Whether the cause was one of those landings or the machine's transient state is
not established here, and nothing in this lane depends on the answer — the two full passes in §1.1
are the evidence that matters.

The blocker is recorded here as one row rather than fixed in this round, which was the instruction:
a stack overflow in a **tokio worker** is not a fixture fault that a test-only change should paper
over. If it returns, the three logs to compare against are the two above plus round 8's
`round8-*-baseline.log`.

### 10.2 `remote_host/pairing.rs` — 22 open → 1, in six new tests

Five of the six drive real HTTP against the scripted platform the sweep's success path already uses
(`MockPlatform`); the sixth injects a filesystem failure. What each one pins is the **refusal**,
because in this file the refusals are what keep a live code alive:

| test | lines | what it pins |
|---|---|---|
| `a_sweep_that_cannot_list_devices_leaves_the_refusal_alone` | 490-492 | a platform that cannot list this desktop's devices leaves the cap refusal as the answer: **no delete** from a list that never arrived, and no second mint |
| `a_stale_invitation_the_platform_will_not_delete_survives` | 503-505, 540-541 | the list arrives and the delete is refused: one attempt at the row, the refusal named, and the cap refusal still stands |
| `removing_the_last_slot_that_cannot_be_unlinked_is_an_error` | 292-293 | a directory where the legacy credential file belongs makes `remove_file` fail, and the caller is told by name instead of being told the unpair worked |
| `a_relay_room_that_cannot_be_deleted_is_logged_and_never_queued` | 770-776 | a self-hosted room's delete is attempted detached, its refusal is logged, and **nothing is queued** for a pairing that has no account |
| `an_invitation_survives_a_bookkeeping_failure` | 831-833 | a pending-revokes path that is a directory fails the retire step, and the invitation is still handed back with the platform's own code |
| — | 1682 | not covered by a new test: the `RelayEnv` restore arm, whose coverage is decided by test order (§1.2), stays open |

Four lines added by these tests are §3 W20 (two `match` catch-alls and two message arguments).
`pairing.rs:372` moves to §3 as W19: it is the closing error edge of `PairingIdentity::new`, which
fails only when the OS RNG fails.

### 10.3 `agent_host.rs` — 29 open → 26, at the entry's gate

This file's residual is mostly process-wide one-way state and fixture-harness arms, which is why
only its gate was closable. Two tests, both state-only fixtures in the style of the file's existing
`recovery_declines_every_state_it_must_not_repair`:

| test | lines | what it pins |
|---|---|---|
| `a_start_mode_the_entry_does_not_understand_is_refused_before_any_probe` | 363 | `FUTURE_DESKTOP_AGENT_MODE` is the operator's word on what a launch may do; a value the entry does not understand is refused **before** any probe, so a typo neither starts an embedded service nor attaches to whatever answered |
| `a_local_start_permission_is_honoured_only_while_the_host_is_still_starting` | 435, 443 | a probe with nothing listening hands back a `LocalStartPermit`; attach-only mode refuses it outright, and a host that stopped while the probe ran takes nothing. The fixture asserts it reached `AgentSelection::LocalStart`, so the test cannot pass by any other route |

What is left (26) is named row by row in §4; the two biggest are `is_stopping()`'s arms (144, 177 —
closing admission is one-way for the whole test binary) and the fixture harness's own failure arms.

### 10.4 Falsification, per assertion

Eight mutations, eight red runs, the tree restored after each (`round9-falsify.log`, driven by
`falsify9.py` / `falsify9b.py`):

| test | mutation | result |
|---|---|---|
| `a_sweep_that_cannot_list_devices…` | `if cleared.is_empty()` → `&& false` (retry a mint that freed nothing) | red on the `Remote { status: 409 }` assertion |
| `a_stale_invitation_the_platform_will_not_delete…` | `delete_device` treats every status as success | red on the same assertion |
| `removing_the_last_slot_that_cannot_be_unlinked…` | the unlink's `map_err(…)?` → `.ok()` | red: `unwrap_err` on an `Ok` |
| `a_relay_room_that_cannot_be_deleted…` | the relay branch no longer returns early (falls through to queueing) | red on `!pending.exists()` |
| `an_invitation_survives_a_bookkeeping_failure` | the log arm → `result.expect(…)` | red: the invitation call panics |
| `a_start_mode_the_entry_does_not_understand…` | the mode guard → `if false` | red: `select` answers `Ok` |
| `a_local_start_permission…` (attach-only) | the refusal's sentence changed by one space | red on the exact-equality assertion |
| `a_local_start_permission…` (overtaken) | the phase check answers `Err` instead of `Ok` | red: `run_selected` no longer returns `Ok` |

The one mutation deliberately **not** used: dropping `mode == "external"` so the guard falls
through, which would have taken a real embedded service up under the fixture. The sentence mutation
is the weaker falsifier for that half and is named as such.

### 10.5 What this round did not do

- No product code changed. The two blocks are tests only; the one fixture-adjacent change is
  `crate::remote::test_support::HomeGuard` (held by the `agent_host` gate tests to serialize against
  anything that publishes `HOME`), which already exists.
- `cli_tool.rs`'s 22 open lines are the cli lane's, not read here (§4).
- No `#[ignore]`, no retry and no widened timeout: the two `select` tests use a probe against an
  endpoint nothing listens on, so they fail rather than wait.

### 10.6 After the merge: the tip reads **2394**, and the two lines that are new

Round 9's A/B pair is measured at `b50efdb55`. That commit is on `dev-huichen` now (landed as the
merge `4ae1f3f0a`, 21:51), but before that the branch tip `120e3d511` merged `dev-huichen` into
this branch, and that merge rewrote **`host/src/remote/test_support.rs`** — `+53` lines at 1085,
`+5` at 1146, `+58` at 1198 and `+50` at 2585, the `FakeNats` publish record (`PublishLog`) and the
tests that drive it — plus `remote/tests.rs`'s `runtime_tests`. So the record's commit stopped
being the tip's tree: the suite went **1969 → 1982** tests, and three of the 58 `DA:0` lines the
record lists for that file (1963, 2193, 2710 — §3 W7) now sit *past* the insertions.

A probe at the tip, same recipe, whole lib, no filter (`round9-tip-A.sh` → `round9-tip-A-run.log`,
`round9-tip-A-lcov.info`, `round9-tip-A-missed.json`): **1971 passed / 0 failed / 11 ignored in
460.94 s**, `report rc=0`. Round 9's own seven tests were also re-run on it directly and are green
(`agent_host::tests` **24 passed**, `remote_host::pairing::http_tests` **36 passed**), so the merge
did not disturb what this round added.

| | record (`round9-A`, `b50efdb55`) | tip probe (`round9-tip-A`, `120e3d511`) |
|---|---:|---:|
| lane total `DA:0` | 2392 | **2394** (+2) |
| files with any drift | — | **1** — `remote/test_support.rs`, 58 → 60 |
| tests in the suite | 1969 | 1982 |

The drift is **three renumbered waivers and two new lines**, and the difference matters:

| line at the tip | what it is | why it reads 0 |
|---|---|---|
| `1119` | `entries.pop_front()` — the eviction arm of `PublishLog::record` | it runs only once the record is full: `RECORDED_PUBLISHES` is **2048**, and the fixture's heaviest test injects **300** (`for index in 0..300` in `the_publish_record_keeps_a_packet_the_tap_ring_dropped`). The guard on 1118 executed **4423** times and the push on 1120 **4423** times; the body never. Reachable, not reached — a test that publishes 2049 times covers it |
| `2602` | the `matches!(` inside that same test's `assert!` | macro-expansion attribution, not a statement: the assert executes (2601 reads **1**) and its argument line 2603 reads **1**, while the opening line of the expansion carries a region with 0. Same family as §3's attribution rows |
| §3 W7: 1963 → **2078**, 2193 → **2308**, 2710 → **2875** | `violations.push(…)`, its `join` in the assert message, `Err(error) => panic!("expected the deferred arm…")` | nothing was covered: the same three failure arms simply moved. Matched **by content**, which is why the per-file diff reads "closed 3 / added 5" — arithmetic, not a claim |

The buckets therefore do **not** close at the tip: 2016 switch lane + 96 waived + 280 open = 2392,
and the remaining two lines are unassigned — either would be an ordinary §4 row or a §3
attribution row, but assigning one without a re-measured pair would be a number typed rather than
measured.

What this means for the next reader, stated so the wrong number is not quoted: `host-lane.json`
keeps `measurement_commit: b50efdb55` and its **2392**, because that pair is what
`lane-check.py` validates and A and B agree line for line (§1.1); **the tree the campaign continues
on reads 2394 at `120e3d511`** = 2392 + those two, which the next round puts in their buckets as
part of a re-measured pair. No product code and no test changed for this probe — it is a
measurement, so the two lines stay exactly where the report put them.

## 11. Round 11 — the two blocks it ate, the pass that re-measured them, and a test that wrote the process environment

### 11.1 What round 11 measured

Three whole-`--lib` passes, all green: the base probe (`d3b2c58fd`, **2394**), the pair A/B on the
tree that carries the round's two new blocks (`c6b7b4979`, **2375** / **2377**, §1.1), and the two
passes after the seam — C on the pre-rebase tree (`0bf7f96d9`) and D on the rebased one
(`79050bbd6`), both **2378** (§1.1.1). **1971 tests** at the base
probe and **1979** in all three passes after it, 11 `#[ignore]`d, 0 failed in every one (the eight
new suite entries are round 11's four `agent_host` cases plus the `trust` side's three assertions
and the child entry they run). Against the base probe the
lane closes **17 in-scope lines** — six in `agent_host.rs`, eleven in `remote/trust.rs` — and one
§1.2 mover (`agent_host.rs:502` → `565`) returns to `DA:0`, which is the `−16` §1 explains.

### 11.2 `agent_host.rs` — six lines, four arms, one process each

`5f7aa615e` added four `block_fixtures` cases, each a re-exec of the test binary through
`run_case` (`--exact agent_host::block_fixtures::host_fixture`, its own `FUTURE_HOME` and its own
agent socket):

| case | arm it drives | lines it closed |
|---|---|---|
| `recover-stopping` | `close_admission()` then `recover`: the refusal must come by name, and nothing may be repaired | `144` |
| `recover-unfinished` | an owned service that never publishes `finished` inside the stop window: the incomplete-cleanup flag is recorded | `173-174` |
| `cancelled-start` | a worker that answers without taking ownership or reaching Ready: the launcher is told the start was cancelled instead of waiting out its deadline | `334` |
| `owned-idle` | a live handle's idle admission is closed for an update, and refuses a new command | `216-217` |

A process per case is the only shape that works, not a preference: `close_admission()` is one-way
for the whole process, so a fixture that reached it would answer every later test on that binary the
same way — the leak class `remote::test_support::HomeGuard` exists to prevent for `HOME`, here
avoided by never sharing the process at all.

After §11.7's seam, the rows this row owns move by whole lines: `177` → `243`, `311-313` →
`377-379`, `451` → `514`, `487/503/531/539/665` → `550/566/594/602/728`, and the fixture harness's
own failure arms `762-767, 815, 890, 1027-1028` → `858-860, 862-863, 911, 1046, 1183-1184`.

### 11.3 `remote/trust.rs` — 17 → 6, eleven lines

`5f7aa615e` added one-process-per-construction fixtures for the operator relay CA
(`a_relay_ca_file_that_holds_no_certificate_is_refused_by_name`,
`…_that_cannot_be_read_is_refused_by_name`,
`a_bundle_that_cannot_be_written_leaves_the_platform_load_in_place`), and `c6b7b4979` gave the
three cases one builder (`bundle_fixture` + `run_case` + `stderr`) and removed the unknown-case
`unreachable!()`. Eleven lines closed: the `bundle_with_extra` refusal arms (`64`, `66`, `68`,
`70-71`, `73`, `75`, `91-93`) and the trailing-newline guard (`87`).

Why a process each: `bundle_with_extra`'s arms sit behind a `OnceLock`, so one closure execution
per process — a single-process test can only ever take the first arm it reaches.

What is left is `load_platform_certs`'s error collection (`169-174`): the platform store's read has
to fail, which needs a `SSL_CERT_FILE` (or equivalent) that this lane cannot publish under
`TEST_HOME_LOCK` without deciding every other test's TLS. That is §4's row, not a waiver.

### 11.4 Falsification: five mutations, four flipped, one did not

`round11-falsify.sh` mutates one line at a time and runs the single test that is supposed to depend
on it (`round11-falsify.log`; `round11-falsify-run.log` records the restore). This is where
"covered" is separated from "pinned":

| # | mutation | filter | result |
|---|---|---|---|
| M1 | the bundle stops appending its final newline (`trust.rs:87`) | `an_operator_relay_ca_…` | **rc=101, FAILED** — the guard is pinned |
| M2 | `recover`'s first `is_stopping()` guard stops refusing (`agent_host.rs:143`) | `a_recovery_attempt_during_shutdown_…` | **rc=0, still green — the mutation survives** |
| M3 | an unfinished cleanup is not recorded (`agent_host.rs:173`) | `a_recovery_whose_cleanup_cannot_finish_…` | **rc=101, FAILED** |
| M4 | a worker that took nothing reports a timeout (`agent_host.rs:334`) | `a_worker_that_takes_nothing_…` | **rc=101, FAILED** |
| M5 | reserving idle admission answers false (`agent_host.rs:216-217`) | `an_owned_ready_agent_reserves_…` | **rc=101, FAILED** |

**M2 is the one this file will not overclaim.** The fixture cannot see the difference: with the
first guard removed, `recover` walks on into its closure, whose own `is_stopping()` check answers
the same sentence, leaves `phase` where it was, and the assertion `assert_eq!(error, "Desktop is
stopping")` still passes. The test's comment says the second guard is why a `contains` cannot tell
them apart — the same symmetry is why deleting the *first* guard cannot be seen from here either.
`144` is therefore recorded as **executed**, not as **pinned by a mutation**: the report's `DA>0` is
a measurement of the call, and this table is the measurement of the claim.

What would distinguish them, and the next check to try: give the fixture `owned: true`. With the
guard in place `recover` returns before `owns_agent()`; without it the closure enters
`stop_until(now + STOP_TIMEOUT)`, so either the elapsed time or the phase after the call differs.
Until that fixture exists, `144` belongs in §4's mechanism column with this caveat, which is where
the row now points instead of counting it as a closure on the strength of an execution alone.

### 11.5 What this round did not do

- No product code changed in round 11. Both blocks are tests; the one product-code change in this
  worktree is §11.7's seam, and it is a `#[cfg]`-gated read that a product build cannot arm.
- `cli_tool.rs`'s 22 open lines are the cli lane's, not read here (§4).
- No `#[ignore]`, no retry, no widened timeout: the `agent_host` cases use fixtures with their own
  deadlines, and a case that hangs fails rather than waits.
- §4's 267 open lines stay open. Nothing in this round was waived to make the number smaller.

### 11.6 W3 retired, and the waiver total that follows

§3's W3 claimed `remote/trust.rs:96-98` as ghost lines of the crate's second (dependency)
compilation. It does not reproduce: those three lines read **>0** in the base probe and in every
pass since (`1`, `4`, `4`, and >0 in C). The row is retired in place with a zero line count rather
than deleted, so a reader can see what it used to claim, and the waiver total is **95** — 76 in
named rows plus 19 closing edges.

### 11.7 The start-mode test wrote the process environment

`a_start_mode_the_entry_does_not_understand_is_refused_before_any_probe` needs `select` to read a
mode the entry cannot honour. It did that with `std::env::set_var("FUTURE_DESKTOP_AGENT_MODE",
"embedded")` and a restore afterwards, and that is wrong in a way that does not show up in a green
run: the environment is **process-global**, libtest runs this binary's tests in parallel threads,
and the window is exactly the one this value decides — any other test's `select` during it would
refuse to start, and `environment::start_logging` logs the same variable. It is the leak class
`docs/testing/flaky-tauri.md` item 27 records and the reason `HomeGuard` serializes its `HOME` swap
on `TEST_HOME_LOCK`.

What replaced it: `select` reads through `start_mode()` → `launch_mode()`, and `launch_mode()`
consults a **thread-local** `START_MODE_OVERRIDE` before the environment. `StartModeGuard::set`
arms it and clears it on drop, so a panicking test cannot hand its mode to the next test on the same
thread — the shape `cli_tool::PROBE_DEADLINE_OVERRIDE` already uses for the probe deadline. The
gate is `#[cfg(any(test, feature = "test-support"))]` for the same reason as that one: an entry
crate compiles this crate as a dependency of its own test binary, where `cfg(test)` is false. An
unarmed slot falls through to the environment, so product behaviour is unchanged —
`cargo check -p future-host --features test-support` builds that form, and `select` still refuses
before touching the probe or the host state.

The test was falsified against the seam rather than against ambient state: with
`StartModeGuard::set("auto")` it fails at `unwrap_err()` on an `Ok`, which is what proves the guard
— not a stray environment value — is what it measures. It also no longer needs `HomeGuard`: nothing
on this path resolves `HOME` or opens a socket, so the test holds no fixture lock at all.

The measurement question the edit raised is answered by pass C (§1.1.1): the seam's lines are all
covered, and the only rows that changed value are the three §1.2 movers.

### 11.8 After the rebase: `dev-huichen` moved under the measurement, so it was re-taken

The branch was cut from `origin/dev-huichen` at `d3b2c58fd` and, by the time pass C had been
measured, the integration branch had moved: `57bf84ccb` differs from the merge base in 13 files,
five of them inside `host/src/` (`agent_bridge/config_observer.rs` +81,
`agent_bridge/session_events.rs` +78, a new `agent_bridge/global_loop.rs` +170,
`agent_bridge/mod.rs` +14, `test_support/agent.rs` +8). A record whose line numbers describe a tree
the branch is not on is exactly the drift this file exists to catch, so the four commits were
rebased onto `57bf84ccb` (clean: none of the 13 files is one this round touched) and the lane was
measured again — pass D.

What D changes against C is arithmetic and is printed by `open-cd.py` (§1.1.1): two movers land on
their covered side (`agent_host.rs:565`, `shutdown/services.rs:20`), and two files' rows are
renumbered without gaining or losing a line. The total staying at 2378 is a coincidence worth
stating plainly — **the rebase covered nothing and closed nothing**; it moved the numbers the record
quotes.

The one judgement the rebase forced: `global_loop.rs` arrives with two `DA:0` lines, and they are
not gaps:

- `121` is `LiveTask::stop`'s panic for a loop that does not stop inside its 5 s window — a green
  suite never takes it. W21 (W2).
- `58` is the `});` closing the `spawn(async move { … })` call in `GlobalLoop::spawn`: `54-57` and
  `59` all read `>0` in D, so the statement ran and the brace is the report's attribution, not a
  missing input. W22 (W6).

With them waived, the buckets close: **2016 switch lane + 97 waived + 265 open = 2378**, and
`lane-check.py` recomputes all three from `round11-D-lcov.info` and `round11-D-missed.json`.

`dev-huichen` can move again while this branch waits; the next round's base probe is whatever
`dev-huichen` is when it starts. That was pass D's closing line, and round 12 is what it predicted:
the next pass re-took the lane at `8213cd62c` and moved five of §4's rows without this file's
arguments changing (§12.3).

## 12. Round 12 — the guard that was doing its job, the guard that could not be pinned, and what the measurement actually moved

### 12.1 Fifty-eight red tests that were not fifty-eight bugs

The gate for this round's tree did not pass: `cargo test -p future-host --lib -- agent_host::tests
shutdown tasks::` returned **60 passed / 58 failed**, every failure identical and every failure at
the HOME guard —

```
host/src/runtime.rs:161: test tasks must stop before changing HOME:
Message("create …/.tmpjUU8e4/not-a-directory/tasks")
```

Two things in that message decided the diagnosis. It is not the guard's own timeout sentence
(`Desktop background work did not stop before cleanup deadline`), so nothing was still running; it
is the *ledger's* content, i.e. `cancel_all_tasks` returning `Err` because `registry.errors` was not
empty. And the string is a task store that could not be created — a fixture's deliberate
`not-a-directory`, not anything about HOME.

`--test-threads=1` ran the same filter set **118/118 green**, which ruled out the tests themselves
and pointed at state shared between them. A temporary `eprintln!` + `Backtrace::force_capture()` in
`record_cleanup_error` named the writer in one parallel run:

```
future_host::runtime::record_cleanup_error
  <- <future_host::tasks::InterruptedTask as Drop>::drop   ./src/tasks.rs:328
  <- future_host::tasks::tests::a_drop_that_cannot_reach_the_store_does_not_panic
```

`InterruptedTask::drop` records a failed reconciliation into the **process-wide** cleanup ledger, but
only `if crate::request_scope::is_stopping()` — and that flag belongs to whichever neighbour fixture
(`shutdown::*`, `agent_bridge::*`, `agent_host`) is closing admission at that instant. Alone,
`tasks::` records nothing (73/73 green); beside a stopping neighbour it does, and the entry stays.
One entry is enough to fail *every later* HOME change in the process, because `cancel_test_tasks`
refuses while the ledger holds anything. One fixture's race, 58 tests' failure — and the guard was
right both times: the fixture really was writing process-global state it did not own.

The fix is in the fixture, not in the guard:

- the recording arm is driven deliberately (`close_admission_guard_for_test`), so both halves the
  guard covers are measured instead of raced;
- the fixture holds `HomeGuard` for the duration, so the entry exists only inside the HOME lock's
  serialization and no neighbour HOME change can read it;
- the entry is taken back before the lock is handed on, through `runtime::take_cleanup_errors` (a
  test-support accessor added beside `record_cleanup_error`).

No guard was deleted, no `#[ignore]` added, no timeout raised, and `InterruptedTask::drop`'s product
behaviour is untouched — the same failure is still recorded while stopping. Verification: the filter
set is **118 passed / 0 failed**; the whole lane is **1983 passed / 0 failed / 11 ignored** twice in
a row (7:08 and 7:04), with `ulimit -n 256` and libtest's default parallelism (32 threads,
`hw.ncpu=32`).

### 12.2 `recover`'s entry guard, pinned at last

§11.4 recorded five mutations and four flips: removing `recover`'s first `is_stopping()` guard left
`a_recovery_attempt_during_shutdown_is_refused_before_it_repairs` green, because over an unowned host
the refusal only moves one arm later and the closure's own guard answers the same sentence. §4
therefore listed the line as *executed, not pinned*, and named the fixture that would fix it.

That fixture is `recover-stopping-owned`: `owned: true`, `finished: true`, `Phase::Ready`, admission
closed. Over an owned host the two guards are no longer interchangeable — without the entry one,
`recover` walks into its state machine and answers from the restart requirement — so the sentence
*and* the untouched `Ready` phase both change.

`round12-falsify.log` M6 is the mutation: the new test goes red
(`left: "Agent cleanup is incomplete; restart Desktop"` vs `right: "Desktop is stopping"`) while the
unowned one stays green, which is the round-11 finding reproduced on this tree rather than replaced
by it. What is pinned is the *position* of the refusal, not an extra line of coverage: both arms were
already executed, and §4's row for `243` (the closure's guard, still `DA:0`) now rests on a pinned
entry guard instead of an assumption.

### 12.3 What the measurement moved

`round12.sh` is round 11 pass D's recipe at `0f0ea589c`; the lcov is `round12-lcov.info`, the
inventory `round12-missed.json` (`round12-missed.py`), the buckets `round12-open.json`
(`buckets12.py`). Against pass D:

| file | pass D | round 12 | what happened |
|---|---:|---:|---|
| `tasks.rs` | 15 | 14 | `328` closed — the drop's `record_cleanup_error` arm is now executed by the fixture that means to execute it (§12.1) |
| `shutdown/services.rs` | 16 | 17 | `20` is a mover (§1.2): `0` in the base probe and in C, `>0` in A, B and D, and `0` again here |
| `agent_bridge/global_loop.rs` | — (2 waived) | 1 | `65` (`previous.stop()` on a live loop) flipped the other way and enters §4 |
| `agent_host.rs` | 19 | 19 | renumbered: `+10` below `800` and `+36` below `954` for this round's two fixtures; `565` and `602` — the two `"Agent cleanup failed"` arguments — are movers reading `0` this pass |
| `runtime.rs` | 4 | 4 | same four lines, `+12`, below §12.1's accessor |
| `agent_bridge/presence.rs` | 2 | 2 | `112`, a mover §1.2 already names, moved *between this round's own passes* — `>0` in the first, `0` in the fourth (§12.6) |

**One line closed by this round's work (`tasks.rs:328`), five movers, and the lane total is 2379** —
one more than pass D, and entirely explicable without a new gap: two movers landed on their
uncovered side (`services.rs:20`, `global_loop.rs:65`) while one landed on its covered side
(`tasks.rs:328`). For a coverage goal that distinction matters more than the number: a line that
reads `>0` because a neighbour happened to overlap is not coverage, it is luck resolving the same
way twice in a row, and this round is what says so out loud instead of harvesting it.

The chain is self-checking, and all three checks were run:

- `round12-missed.py round11-D-lcov.info` reproduces `round11-D-missed.json` **content-identically**
  (84 files / 2378 lines), so the inventory step is not what changed;
- `buckets12.py round11-D-lcov.info round11-D-missed.json` reproduces
  **2378 = 2016 switch lane + 97 waived + 265 open**, so the bucket tables are still the round-11
  ones after this round's edits;
- `sec4-drift.py` reads §4's table against `round12-open.json`: **64 rows, 0 drift, 266 lines on
  both sides**, and `scripts/coverage/lane-check.py …/host-lane.json` agrees with the lcov, the
  inventory and the doc at **2379 = 2016 + 97 + 266**.

### 12.4 `cli_tool.rs`: read, then left to its lane

The first pass at this round wrote two fixtures into `cli_tool.rs` (the probe-deadline seam's
`without_deadline`/`inherited` bookkeeping, and a missing-CLI `prepare_path`). They were reverted
after reading §4's row for that file: the cli lane owns it, the row says "measured here, read by that
lane", and fixtures added from here would be a merge conflict in their in-flight work for coverage
this lane cannot claim. What the reading itself produced, for that lane:

- `100` (the `"development"` source label) is **unreachable in every measured configuration**:
  `resolve_from`'s development candidates sit behind
  `#[cfg(all(debug_assertions, not(any(test, feature = "test-support"))))]`, so under `cfg(test)` the
  label's third arm cannot be produced at all;
- `346` and `358` re-check a limit the poll loop already enforced 10 ms earlier, so they are
  reachable only inside the window between that check and `try_wait` — a defensive arm, not an input;
- `84` is the `cfg!(windows)` half of the executable name, and `339-341` needs `Child::try_wait`
  itself to fail;
- `733`, `760` and `860` are lines inside tests that `reexec_test()` runs in a **child** process.
  Those are not a fixture problem but a measurement question (does the report merge the child's
  profile?), which is the next thing that lane should answer.

### 12.5 What this round did not do

- The rest of `agent_host.rs`: `243` (needs the entry guard to pass and stopping to begin inside
  `stop_until` — a seam, not a fixture), `377-379` (a worker thread that cannot be spawned),
  `514`/`550`/`566`/`594`/`602` (the serve and local-start precedence arms), and the fixture
  harness's own failure arms (`868-873`, `921`, `1082`, `1219-1220`) which only fire when a fixture
  is already failing. Those nine lines are W2's family — a green suite never takes them — and moving
  them from §4 into §3 is a single decision to take once, with the same evidence, rather than a
  per-round edit. It was not taken here because this round's job was to make the gate honest first.
- `cli_tool.rs` (§12.4) and the four files §4 still marks "not yet read"
  (`shadow_review/repository.rs`, `remote/commands.rs`, `test_support/agent.rs`, `store/cleanup.rs`).
- The `"Agent cleanup failed"` movers (`565`, `602`) as coverage: they stay at `0` on purpose. A
  stop whose journal acknowledgement is lost covers them by failing (§12.6), and that is the one
  way this record will not take them.

### 12.6 Four instrumented passes, one flaky stop, and why the artifact is the green one

Four `round12.sh` passes ran on this tree, and they did not all agree:

| pass | log | result |
|---|---|---|
| 1 | (overwritten — its derived artifacts are `round12-missed.json`'s first draft) | green, 1984 passed |
| 2 | `round12-run-failed-shell.log` | **red**: `agent_host::tests::a_cli_shell_is_cancelled_by_the_embedded_owner` |
| 3 | `round12-run-failed-shell2.log` | **red**: the same test |
| 4 | `round12-run-green.log` | green, 1984 passed / 0 failed / 11 ignored, 425 s |

The red passes both panicked at `agent_host/tests.rs:592` on

```
Message("Agent failed to stop: event journal: event shutdown acknowledgement lost:
         Agent failed to stop: event journal: event shutdown acknowledgement lost")
```

from `journal_writer::shutdown` (`agent/src/rpc/broadcaster/journal_writer.rs:250`): `queue_shutdown()`
succeeded, and then the reply channel was closed before the persistence worker answered. It is not
the fixture's fault and not a coverage question: the plain suite runs green (1983→1984 passing twice,
§12.1 and the final gate below), and the single test passes 3/3 alone in 0.16 s. The window is the
instrumented worker's latency.

Both red lcovs are kept beside the artifact (`round12-lcov-failed-shell.info`,
`round12-lcov-failed-shell2.info`) because they are evidence, not debris: in a red pass the failsafe
stop *covers* `agent_host.rs:565` and `602` and reads `presence.rs:112` at `0`. A failing run that
scores better than a passing one is exactly the trap a coverage campaign walks into, so the record
takes the green pass and the red ones stay visible next to it.

The race itself is reported, not patched here: it is a product arm (a stop whose persistence worker
is slow can turn into `Phase::Failed("Agent failed to stop: …")` with no journal), it is neither an
uncovered line nor this lane's product surface, and fixing it by widening a timeout is the move this
goal forbids. It needs its own fixture and its own todo.

## 13. Round 13 — the record a merge had dropped, a mover turned into a fixture, and two guards the harness can drive

Scoped to the two largest blocks this lane holds (`agent_host.rs` 19, `shutdown/services.rs` 17) plus
`tasks.rs` (14), with `cli_tool.rs` (22) untouched as another lane's change in the same tree.

### 13.1 The round-12 merge landed the code and dropped this file

The branch began this round by rebasing onto `origin/dev-huichen` (`358612688`). That commit is the
`--no-ff` merge of round 12 — and it resolved the `host.md` / `host-lane.json` conflict **against its
own branch**: `git show 358612688:docs/testing/coverage-waivers-2026-11/host.md | grep -c 2379`
prints `0`, and the document on `dev-huichen` still carries round 9's numbers (2392 / 280 / 96) and
its last section, §10. Round 12's code is all there (`agent_host.rs` +199, `tasks.rs` +29,
`remote/trust.rs` +168); only the record is missing, 550 lines of §11 and §12 among it.

`e33c81268` — the branch tip the merge was supposed to bring in — has that content, and it is
strictly newer than dev's (550 insertions, 103 deletions against the round-9 revision), so restoring
that side loses nothing. It is restored as the round's first commit, and
`scripts/coverage/lane-check.py` passes again at 2379 against `round12-lcov.info` /
`round12-missed.json`.

Nothing in `host/src/` moved across the whole detour — `git diff --stat 0f0ea589c HEAD -- host/src/`
printed nothing until this round's own edits — so the round-12 numbers were valid for the tree all
along; what was wrong was only that the file said otherwise. This is the second time this lane has
had to reconcile a measurement with a merge (`§10.6` was the first, on shifted line numbers), and
the lesson is the same one the campaign keeps paying for: **the conflict resolution is part of the
measurement**, because the doc, the record and the lcov are three things that must agree.

### 13.2 The mover that became a fixture, and the entry's own error report

`shutdown/services.rs:20` (`return Err(error.into())` in `prepare`, when `super::failure()` already
holds a recorded failure) is §1.2's textbook mover: `0` in the base probe and in pass C, `>0` in A, B
and D, `0` again in round 12 — because it runs only when a *neighbouring* test happens to leave a
failure in the process-global `STOP_FAILURE`. Reading it as covered is luck resolving the same way
twice.

The fixture removes the luck: it calls `record_failure` itself, runs `super::stop`, and asserts

- the error is exactly the recorded sentence (not a rewrapped one),
- the operation never leaves `admission` — the refusal runs *before* `close_admission`, the task and
  peer admissions, `freeze_tasks`, the presentation freeze and `agent_host::host().request_stop()`,
  which is the property the arm exists for, and
- the reason is still there afterwards (the barrier stays sticky).

A drop guard clears the process-global reason even when an assertion fails, because a fixture that
leaves it set is how the line became a mover in the first place (round 12's §12.1 found the same
shape in the tasks ledger).

`record_error` (`47-49`) had **no caller in this lane at all** — `grep -rn record_error` finds
`desktop/src-tauri/src/desktop_shutdown.rs:53` and nothing in `host/`. It is not dead code, it is
another crate's API, so it cannot be deleted to make a line disappear; the test drives
`prepare` → `record_error` → `finish` the way the Desktop entry does and asserts the stop fails by
that message and `shutdown::failure()` is set. `shutdown/services.rs` is 17 → 13.

### 13.3 The notified loop, and the two guards the re-exec harness can actually drive

`start_with_notifier` (`tasks.rs:126-128`) is the entry the desktop shell calls; the lane covered
`start_headless` and never this one. The fixture runs a queued request through it and asserts the
entry's notifier is called with the conversation id — the one thing that distinguishes the two
entries, and the reason a copy of the headless test would not have been a test of this one.

In `agent_host.rs` the remaining harness lines split in two. `920` and `1218-1219` are reachable
from *outside* the fixture and are now driven: a `blocked_reader` path that cannot be opened at all
fails at once with the path (the `ENXIO` retry loop is for "no reader yet", not for a broken
fixture), and an unimplemented case name fails the child with `unknown case <case>` instead of
exiting green with nothing asserted. The rest stay open with their reasons sharpened:

- `867-872`/`909-914` need the fixture to hang for 120 s;
- `1123` needs `accept` to fail with something other than `WouldBlock`;
- `514` is a **race, not a gap** — `run_selected` refuses the same phase synchronously at `503-508`,
  immediately above, so only a concurrent `stop()` between the two can reach `513`. The round-12
  reading ("the attach-only refusal's last arm") was too generous; the guard is defensive and
  `cargo llvm-cov` cannot be argued into covering it.

### 13.4 Two instrumented passes: one red on someone else's fixture, one green

| pass | run | suite | lane `DA:0` |
|---|---|---|---:|
| A (`round13-lcov-red.info`) | 2026-11-01T20:22:01Z → 20:31:07Z, **9 m 06 s** | 1988 passed / **1 failed** / 11 ignored, 428.03 s | not the record |
| B (`round13b-lcov.info`) | 20:35:08Z → 20:44:47Z, **9 m 39 s** | **1989 passed / 0 failed** / 11 ignored, 451.26 s | **2370** |

Pass A failed `remote::control::tests::serving::a_client_role_change_runs_against_the_paired_machine`
at `host/src/remote_peer/testing.rs:70` — a host bridge that answered `phase: Stopped`, no
invitation, no pairing code. It is not this round's surface, and it does not reproduce: the test
passes three times in isolation (`--exact`, `--test-threads=1`) and passes beside the four new
fixtures in one parallel run. It is recorded rather than explained — the same discipline as §12.6: a
red pass also *scores* differently, and the artifact is chosen from a green run rather than taken
from whichever run finished.

The round's wall clock, from the first edit to the doc commit: **≈55 minutes**, of which the two
instrumented passes are 18 m 45 s. Against it: **9 lines closed** (`services.rs` 4, `agent_host.rs`
3, `tasks.rs` 3) and **1 line added** by the round's own fixture, for a lane total of 2370.

**This is the second consecutive round below the campaign's 20-line bar with more than 30 minutes
spent** (round 12: 15 closed; round 13: 9 closed), so by the supervisor's §4 stop condition this
lane's turn should pause after this delivery. It is not out of work — 257 open lines remain — but
what remains is almost entirely fault-injection surface: the remote shutdown arms need
`wait_for_tasks` / `remote_peer::runtime::shutdown` to fail, the drain arms need `stop_until` and
`cancel_all_tasks` to fail, and `remote/trust.rs`'s six need a failed platform certificate read. The
next round on this lane should start by deciding whether to add those seams (a product decision, and
one this lane has so far refused) rather than by picking another file.

### 13.5 The self-check chain, run in order

- `round13-missed.py round13b-lcov.info round13b-missed.json` → 84 files / **2370** lines;
- `buckets13.py` → **2370 = 2016 switch lane + 97 waived + 257 open**, with its two guards passing
  (every §3 waiver still `DA:0`, every §2.3 fixture arm still `DA:0`) — the same waiver tables round
  11 wrote, unchanged;
- `diff12-13.py` → exactly three files differ from `round12-open.json`, 266 → 257;
- `scripts/coverage/lane-check.py docs/testing/coverage-waivers-2026-11/host-lane.json` → `ok`,
  recommending nothing: the record, this file and `round13b-lcov.info` agree at
  **2370 (2016 / 97 / 257)**.

## 14. Round 14 (2026-12) — the tree moved, so the numbers were re-measured, not carried

The lane was re-cut from `origin/dev-huichen` at `8567e7414` and measured from a
clean instrumented build before any edit. **The §1–§4 figures above describe
`cc2f93d42` and do not describe this tree**, which gained whole product surfaces
in between: the Fusion executor (`fusion.rs` + `fusion/*`, 1 359 `DA:0`), the
remote latency probe (162, `#[ignore]`-only), the embedded-terminal service and
the phone's Git sheet. Re-running the round-13 recipe on the new tree reads:

| pass | suite | lane `DA:0` |
|---|---|---:|
| before (`8567e7414`) | 2388 passed / 1 failed (a flaky `verify_e2e` driver test) | 5 273 |
| after (this round's two commits) | 2 401 passed / 0 failed | **5 177** |

**97 lines closed, 1 added** (`test_support/agent.rs:145`, the mock's unscripted
`get_session_storage_format` default — an order-dependent mover, not a gap).
Buckets on the new tree: **5 177 = 1 621 switch lane + 179 `#[ignore]` bodies +
3 377 open**. The full per-file table, the four falsification mutations and the
A/B/C/D judgement are in `coverage/2026-12/host/report.md`.

What this file adds below is only what this round **read and pinned**; the rest
of §4 stays OPEN with the class the report gives it. The 97-waiver table of §3 is
left as written — every one of its rows is still a `DA:0` line on this tree, only
renumbered, and this round did not re-derive them.

### 14.1 Waivers (mechanism, positive control, falsifier)

| # | file:line | lines | class | construct | positive control | falsifier |
|---|---|---:|---|---|---|---|
| W23 | `host/src/remote_peer/system_name.rs:61,68` | 2 | C (OS) | the two `return None` arms of the macOS `computer_name()`: `SCDynamicStoreCopyComputerName` answering null, and `CFStringGetCString` refusing the conversion. Both need CoreFoundation to fail, which no fixture can arrange without breaking the machine it runs on | `remote_peer::runtime.rs:66` calls `device_name_from(super::system_name::computer_name(), …)` for every start, and the runtime tests drive it (the name reaches the pairing payload) | run on a machine whose computer name cannot be read (a container with no `SCDynamicStore`): 61 answers. The UTF-8 path below it is executed by the same call |
| W24 | `host/src/remote/secure.rs:39-41` | 3 | D (test-side) | `fn error(_: impl Display) -> crate::Error`, the handshake fixture's named refusal. Every caller (`decode`, `key`) feeds it a **valid** credential, so a green suite never evaluates it | `remote::secure`'s five tests build every `PairingIdentity` through `decode`/`key` and reach their own assertions, so the lines around it execute | hand `decode("not base64")` or `key("short")` a malformed credential: both answer with `remote_secure_channel_invalid` instead of panicking |
| W25 | `host/src/remote/mod.rs:122` | 1 | D (attribution) | the `if on { "on" } else { "off" }` argument of the `tracing::info!` callsite in `remember_switch`: a field expression is evaluated only inside the callsite's enabled block, and the region belongs to the macro's expansion | the same function's store write and its error arm execute (the switch tests drive `remember_switch` both ways and read the stored preference back) | install a subscriber and call `remember_switch(false, "window")`: the string is recorded as `off` (this is the W13 family — the line runs, the report calls it 0) |
| W26 | `host/src/remote/diagnostics.rs:26,28`, `host/src/remote/supervisor/state.rs:37,48` | 4 | C (another lane) | the `fixture_mode() == false` arms. `fixture_mode()` is `cfg!(test) \|\| FIXTURE_MODE.load(…)` (`host/src/remote/mod.rs:72-80`), and this lane compiles the crate under `cfg(test)`, so the constant is `true` and the other arm has no input here | `remote::diagnostics`/`remote::supervisor` tests drive both functions on their fixture side, so the surrounding lines execute | `cargo llvm-cov -p future-host --tests`: the lib is linked *without* `cfg(test)`, `FIXTURE_MODE` starts `false`, and these four lines execute while the fixture arm reads 0 |

### 14.2 Named OPEN, with the class and the missing input

- `host/src/instance.rs:24` — `gui_identifier`'s no-override arm needs
  `future_home_override()` to be `None`, i.e. a process in which no fixture ever
  published `FUTURE_HOME`; one-way for a test binary. **B** (§1.2's mover class),
  not waived: `53` and `80` are the attribution braces of the two
  `if let Some(home)` blocks and could be waived as W6, but they are left open
  with this note rather than given a row of their own.
- `host/src/remote_host/business/prompt.rs:148-154` — the `accepted_rx.await`
  `Err` arm; the `oneshot` is created inside the handler, so no fixture can drop
  the sender. **B** — the one seam this lane would want, and a product decision.
- `host/src/agent_bridge/{run_control.rs:99, agent_commands.rs:47}` — the
  desktop's own command wrappers, called by the GUI and by no host test. **A**,
  ~146 lines, one scripted-mock-agent test each: the largest remaining
  no-seam block in this crate. *Closed in round 2 — §15.1: `agent_commands.rs`
  47 → 0, `run_control.rs` 99 → 2, the 2 waived above.*
- `host/src/fusion.rs` and `host/src/fusion/*` — 1 359 lines, **A** but
  subsystem-sized: the executor needs a mock Agent and a fusion store, which is a
  lane of its own rather than a line-level gap. *Round 2 re-cut this as
  A 18 / B 1 063 / C 7 / D 0 and took 13 of the A lines — §15.5.*

## 15. Round 15 (2026-12) — round 2 of the host lane: the four no-seam blocks, then the network legs one at a time

Re-cut from `origin/dev-huichen` at `4a44a2e6e` (the merge that carries round 14)
and measured from a clean instrumented build **before** any edit this round. The
measurement is `cargo llvm-cov -p future-host --no-report` (full suite, default
parallelism) **plus** the two `#[ignore]` cases that need no external fixture —
`remote::verify_e2e::verify_e2e_real_broker_round_trip` with
`VERIFY_E2E_NATS_URL=nats://127.0.0.1:64701` and
`remote::verify_e2e::measure_catalog_activity_lane` — then one
`cargo llvm-cov report --lcov`. Both passes use that same composition, so the
delta is the code and not the recipe.

| pass | commit | suite | host/src `DA:0` |
|---|---|---|---:|
| before | `4a44a2e6e` | 2 401 passed / 0 failed (471 s) | 5 176 |
| after | `a532aeb17` | 2 415 passed / **1 failed** (595 s, the flake in §15.4) | **4 984** |

**192 lines closed, 9 added.** Recompute:

```bash
python3 - <<'EOF'
for p in ('coverage/2026-12/host2/before.info','coverage/2026-12/host2/after.info'):
    tot=zero=0
    for l in open(p):
        if l.startswith('DA:'):
            tot+=1; zero+= l.split(',')[1]=='0\n'
    print(p, tot, zero)
EOF
```

### 15.1 What closed, per file

| file | before | after | Δ | the test that did it |
|---|---:|---:|---:|---|
| `agent_commands.rs` | 47 | **0** | −47 | `queued_run_commands_carry_only_the_fields_their_verb_names`, `a_choice_bearing_edit_carries_the_card_answer_and_the_words_together` — the four queued-run builders, asserted on their exact JSON envelope |
| `agent_bridge/run_control.rs` | 99 | **2** | −97 | seven mock-agent tests over the queue-control verbs: take-back settles its row as a removal and names every refusal, send-now leaves the row waiting, an abort the Agent contradicts itself about is reported rather than shrugged off |
| `remote_host/business/git.rs` | 34 | **5** | −29 | `the_git_sheet_reads_the_sessions_workspace_list_and_one_commit`, `a_plain_directory_is_a_non_repository_on_both_reads` — a two-commit temporary repository, not a mocked `git` |
| `git_history.rs` | 55 | **40** | −15 | `a_failed_read_is_shown_gits_own_words_or_a_sentence_when_it_had_none`, `a_missing_git_and_a_refused_spawn_each_have_their_own_sentence`, `a_pipe_past_the_limit_is_drained_marked_and_cut_at_the_limit` |
| `fusion.rs` | 1 088 | **1 075** | −13 | `fusion::pure_tests` — `command()` and `ensure_response()` (§15.5) |
| `agent_bridge/headless.rs` | 9 | 17 | +8 | not a gap: the new run-control tests re-enter this path and the attribution moved |
| `agent_host.rs` | 30 | 31 | +1 | same, one close brace |

The four network files are **unchanged** at 788 / 449 / 445 / 173: the two
`#[ignore]` cases that do run only execute their own bodies, and those bodies are
already covered by the recipe (§15.2).

### 15.2 The four network legs, one case at a time

The whole-binary `--include-ignored` pass deadlocks (`a_queued_run_against_a_real_agent`
holds the agent singleton lock that the tasks lock waits on), so each `#[ignore]`
case was driven alone, under a 300 s wall clock, against a `nats-server` on
`127.0.0.1:64701`.

| case | result | needs |
|---|---|---|
| `remote::verify_e2e::measure_catalog_activity_lane` | **ran green** (2.7 s) | nothing; prints `CATALOG_ACTIVITY` with `payloadSaved` 0.892 |
| `remote::verify_e2e::verify_e2e_real_broker_round_trip` | **ran green** (0.9 s) | `VERIFY_E2E_NATS_URL` only — supplied here |
| `remote::verify_e2e::measure_real_broker_bytes` | red, fixture absent | `VERIFY_E2E_JOURNAL` + `VERIFY_E2E_SESSION` + `VERIFY_E2E_ENTRIES`: captured inputs that `scripts/measure/verify-e2e-bytes.py` produces by driving a real agent |
| `remote::verify_e2e::measure_real_e2ee_bytes` | red, fixture absent | same three inputs |
| `remote::real_network::real_network_two_process_host_and_client` | red, fixture absent | `REALNET_DIR`, `REALNET_NATS_URL` **and** `REALNET_AGENT_ADDR` — a live `future-agent`, i.e. the singleton lock this lane must not take |
| `remote::real_network::real_network_failure_paths` | red, fixture absent | same, plus a second agent for the failure legs |
| `remote::download_tiers_network::desktop_download_tiers_over_the_network` | red, fixture absent | `DLTIERS_DIR`, `DLTIERS_NATS_URL`, a live agent |
| `remote::relay_e2e::a_client_pairs_and_works_through_a_self_hosted_relay` | red, fixture absent | `RELAY_E2E_RELAY_URL` — a running `future relay serve` process |

All six red cases are **C** (external process / real network), none is a gap in
the lib. Each was killed at its own panic, not at a timeout: the panics are the
fixture assertions (`REALNET_DIR: NotPresent`, `VERIFY_E2E_JOURNAL: NotPresent`,
`RELAY_E2E_RELAY_URL must point at a running future relay serve`).

### 15.3 The waiver table moved

The two `DA:0` lines left in `agent_bridge/run_control.rs` are now **155, 159**
(they were 141-142): the round-2 tests sit above them in the same file. The table
row in §4 is re-anchored to the new pair and the construct is unchanged — two
block-closing braces after a `return`.

### 15.4 The unnamed flake now has a name

`agent_bridge::headless::tests::cancelling_the_host_task_drops_its_prompt_collector_before_cleanup_returns`
— added in #1259, untouched by this lane. It fails at
`host/src/agent_bridge/headless.rs:394:14` with
`called Result::unwrap() on an Err value: Elapsed(())`: the **3 s** bound on the
acceptance `oneshot` (`headless.rs:392`, `tokio::time::timeout(3s, accepted)`)
expires before the spawned run publishes acceptance.

Failure rate over the eight full-suite runs this lane has on disk, all
default-parallel, none with `--test-threads`: **1 / 8** —

| run | result | wall |
|---|---|---|
| `coverage/2026-12/host/pass3.log` | 2 401 ok | 481 s |
| `coverage/2026-12/host/pass4.log` | 2 401 ok | 466 s |
| `coverage/2026-12/host/verify-run.log` | 2 401 ok | 481 s |
| `coverage/2026-12/host2/before.log` | 2 401 ok | 471 s |
| `coverage/2026-12/host2/flake/round1.log` | 2 407 ok | 888 s |
| `coverage/2026-12/host2/after-run.log` | 2 415 **1 failed** | 596 s |
| `coverage/2026-12/host2/gate-a.log` | 2 416 ok | 636 s |
| `coverage/2026-12/host2/gate-b.log` | 2 416 ok | 549 s |

The two gate runs are the ones §15.6 lists: default parallelism, no filter, run
back to back on the same tree the numbers above were measured on.

Mechanism: the test holds the process-wide `TEST_HOME_LOCK` (via `TestHome`) for
its body and then waits **3 s of wall clock** for a run that has to connect to the
mock Agent and write a store row through the crate's global runtime. In the full
2 400-test parallel suite those workers are saturated (both red runs are also the
slow ones: 596 s and 888 s against ~470 s for the green ones), so the bound — not
the assertion — is what expires, and it always expires at the same `unwrap`.
Not fixed here on purpose: every fix is either a larger constant (a relaxed
assertion, which this lane forbids), unbounded patience (a hang), or
`--test-threads=1` (masking). It needs the acceptance to be signal-driven rather
than wall-clock-driven, which is a product change. Recorded as **OPEN**.

### 15.5 `fusion.rs`: A / B / C / D

`coverage/2026-12/host2/fusion-classification.md` has the per-function table.
Totals over the file's 1 088 `DA:0` lines at `4a44a2e6e`: **A 18, B 1 063,
C 7, D 0**. This round took **13** of the 18 A lines (`command()`, 7, and
`ensure_response()`, 6) with two tests in `fusion::pure_tests`, falsified by
flipping `ensure_response`'s `if !response.success` to `if false` (the test goes
red). 5 A lines remain — one arm each of `retry_for_kind` and `attempt_settings`
— and need a `FailureKind` the fixture does not currently produce.

The 1 063 B lines sit behind `rpc()` → `connect_agent()`, the fusion `Store` and
`Runtime<'_>`; §14's "subsystem-sized" verdict holds, but the shape is narrower
than round 14 could say: it is **one mock-agent verb family plus a fusion store
fixture**, not the whole executor. `fusion.rs` 1 088 → 1 075; with `fusion/*`
(271) the subsystem is 1 346 `DA:0`.

### 15.6 Artifacts

`coverage/2026-12/host2/`: `before.info` / `after.info` (the two lcov files
behind §15's numbers), `before.log` / `after-run.log`, the per-case network logs
in `net/` with `net/results.tsv`, `fusion-classification.md`,
`fusion-buckets.py`, `flake/` (six rounds), `gate.sh` / `gate-*.log` and
`report.md`. The commits are `fe5c73e12`, `e320e33cb`, `a532aeb17` — tests only,
no product line changed.

---

## 2026-12 campaign — current raw measurement (supersedes the *count* above)

The classification in §1–§4 was measured on a tree a month older than the one
this section describes. What follows is the 2026-12 campaign's raw `DA:0` count
for the same scope (`/host/src/`), anchored to artifacts that exist on this
machine. **The bucket split above (switch 2016 / waived 97 / open 257 = 2370) has
not been re-derived for this tree**, and is deliberately *not* scaled or
estimated here: the record in `host-lane.json` is unchanged, so
`python3 scripts/coverage/lane-check.py docs/testing/coverage-waivers-2026-11/host-lane.json`
still passes, and re-deriving the split from the per-line inventory is the next
task for this lane.

| pass | commit | `host/src` DA:0 | artifact |
|---|---|---:|---|
| before | `4c3aadb58` | 4 976 | `coverage/2026-12/host3/before.info` |
| after round 3 | `09cc668ce` | 4 831 | `coverage/2026-12/host3/after.info` |
| after3 (merged tip, +2 other lanes) | `d1fdf1bdd` | **4 837** | `coverage/2026-12/host3/after3.info` |
| `fusion.rs` only, round 4 before → after | `45a21f8f9` | 1 029 → **459** | `coverage/2026-12/host4/fusion-{before,after}.info` |

Recompute, per-line, metric A:

```bash
python3 coverage/2026-12/host3/da0.py coverage/2026-12/host3/after3.info
#   -> ... host/src   4837/ 83936 DA:0
python3 coverage/2026-12/host4/one_file.py \
  coverage/2026-12/host4/fusion-before.info "host/src/fusion.rs" \
  coverage/2026-12/host4/fusion-after.info  "host/src/fusion.rs"
```

Whole-scope totals: **47 482 → 47 696** lines (the crate grew by other lanes
while `DA:0` fell). Rounds 3 and 4 changed **no product line** except a 4-line
extraction (`serve()` now delegates to `serve_until(&STOPPING)`), so every
closed line above came from a test.

### What closed (rounds 3–4, tests only)

`fusion.rs` −73 → then −570 under a `fusion::` filter (the admit loop drags
`execute` end to end); `store/paging.rs` 24 → 4; `workspaces.rs` 14 → 1;
`store/runs.rs` 14 → 3; `tasks/service.rs` 11 → 1; `agent_bridge/models.rs`
8 → **0**; `files.rs` 8 → 2. Round 2's claim that `rpc`/`settings`/`query`/`abort`
needed a live Agent was wrong: `remote::test_support`'s mock answers any verb, and
68 of those lines fell with no seam.

### OPEN — with reasons, not waivers

- `fusion::serve` panic arm (`Err(_) => "Fusion executor panicked; inspect diagnostics"`,
  `fusion.rs:121`) — reachable in principle, but needs an executor that panics;
  no existing fixture provokes one, and inventing a panicking production path to
  cover one line is not acceptable. **OPEN**, next candidate for a test seam.
- `execute`/`with_retry`/`step_inner`/`ChildSession` deliberation arms — reachable;
  partially covered by round 4's admit fixture. The remainder needs the
  failure-arm scripts the seam proposal prices.
- Race arms (`agent_bridge/global_loop.rs:65`, `agent_host.rs:717`,
  `scheduler.rs:227`) — **measured hit in one pass and missed in another on the
  same code**. That is ±3 lines of measurement jitter, not coverable state:
  never waive them, and never chase a 1–3 line delta between two passes.
- `remote::verify_e2e` / `relay_e2e` / `download_tiers_network` `#[ignore]`d
  legs — 2 green, 6 red at their own first fixture assertion; class C (needs
  real broker captures this machine cannot produce).

### Why this lane's gate is `lane-check.py`, not `cargo test`

`cargo test -p future-host` is 2 460 tests **serialized** on `TEST_HOME_LOCK`
(`host/src/lib.rs:44`; the contract at `agent_bridge/review.rs:334` holds it for
a test's whole body, because product code reads `HOME`/`PATH` from the shared
process environment). A plain, uninstrumented pass takes **564 s** — 4.7× the
goal kernel's 120 s `DEFAULT_TIMEOUT` — while one test alone runs in 0.03 s and
all 84 `bridge_tests` run in 17 s with a fresh `HOME`. The clock therefore
measures the lock queue, not the code: thirteen consecutive validator runs
failed with `timeout after 120000ms` and not one carried a test verdict. Use
`lane-check.py` (seconds, deterministic, red on real drift) as the per-turn
gate; run the full suite off the per-turn path.

### Reconciliation with §14, and what stayed OPEN (verified 2026-12-09)

- **The two 2026-12 numbers are on one scale.** `future-host` declares exactly one
  target — `[lib] path = "src/lib.rs"` (`host/Cargo.toml:8`), with no `[[bin]]` and no
  `host/tests/` — so `cargo llvm-cov -p future-host` and `--lib` compile the same target
  set and differ only in filter. §14's **5 177** (`8567e7414`) and this section's
  **4 837** (`d1fdf1bdd`) are therefore comparable: the campaign closed **340** lines
  between them, and no part of that drop is a scope artefact.
- **`serve`'s panic arm needs a seam, not a fixture.** `execute`'s only panics are mutex
  `unwrap`s (`fusion.rs:269, 599, 642, 1190, 1218`); nothing a fixture writes can poison
  them, so `fusion.rs:121` (`Err(_) => "Fusion executor panicked…"`) stays **OPEN**
  until a deliberately panicking executor exists under `cfg(test)`. A test that
  manufactured a poisoned lock would be measuring the harness, not the product.
- **The duplicate fusion fixture is settled in code but not in git history.**
  `host/src/fusion/{fixture.rs, execute_tests.rs}` are present on `test/cov2-host`
  (`aef5105fa` … `380612c3c`) and **absent from `dev-huichen`**: the round's fixture
  tests are written but unmerged, carried by three commits (`3df7b4679`, `bf46294b3`,
  `380612c3c`) that need their author — or the PR sweep — to land before this lane's
  numbers include them.
  **Correction, minutes later:** the paragraph above was true when written and is not
  any more — `test/cov2-host-fixture` was merged into `dev-huichen` as `48b5483ee`
  immediately afterwards, so `fixture.rs` and `execute_tests.rs` are on the integration
  branch now. The three commits landed through that merge; no follow-up is needed.

### Re-anchored at the integration tip (2026-12-09 23:30)

| pass | commit | suite | `host/src` DA:0 |
|---|---|---|---:|
| previous anchor | `d1fdf1bdd` | 2 436 passed / 0 failed | 4 837 |
| **current** | **`278601c79`** | **2 455 passed / 0 failed / 15 ignored** (537.49 s) + the two `#[ignore]` legs | **3 969** |

**−868** since the last anchor, on a green pass with no red contamination:
`coverage/2026-12/host4/tip-full.info` (lcov) and `tip-full.log` (the run,
`suite exit=0`, `broker exit=0`, `catalog exit=0`, `report exit=0`). Recompute
with `python3 coverage/2026-12/host3/da0.py coverage/2026-12/host4/tip-full.info`
→ `host/src 3969/84288 DA:0`.

Two things this measurement corrected in the lane's own method, worth keeping:

- The `#[ignore]` legs must be invoked with `--ignored`; without it cargo reports
  `0 passed; 1 ignored` and the pass silently omits them. This run's first
  attempt did exactly that (logged at `test result: ok. 0 passed … 1 ignored`);
  the two legs were then re-run with `--ignored` and the report regenerated. The
  total did not move — the suite already covers those lines — but a reader must
  not assume the legs contributed.
- `fusion.rs` at this tip reads **323** DA:0 (from 459 before the fixture merge),
  so the fixture and the follow-up fix are worth **−136** on that file.

The bucket split (switch/waived/open) is still not re-derived for this tree; the
record in `host-lane.json` is unchanged, so `lane-check.py` continues to pass on
the count it carries. Re-deriving it from a per-line inventory of
`tip-full.info` remains the open accounting task.

### Anchor at `1c8265f69` — the fixture, the seams and the fence are in it

| | tip | suite | `host/src` DA:0 |
|---|---|---|---:|
| previous anchor | `278601c79` | 2 455 passed / 0 failed / 15 ignored | 3 969 |
| **current** | **`1c8265f69`** | **2 464 passed / 0 failed / 15 ignored** (528.42 s) | **3 794** |

**−175** at that tip, measured on a green pass: `coverage/2026-12/host9b/ledger.info`
(lcov) with `suite.log` (`suite exit=0`), `report.log`, `progress.log`. Recipe and
its three traps in `coverage/2026-12/host9b/README.md`. Recompute with
`python3 /tmp/tot2.py coverage/2026-12/host9b/ledger.info` → `host/src 3794/84380`.

What the −175 is made of, per file: `fusion.rs` 323 → **201** (the fixture plus
`da26a4aa9`, the session-order fix), `fusion/deliberation.rs` 71 → **22** (the
packet test), `serve_tests`/`execute_tests` new coverage. `fusion.rs` reads 214
under the narrower `fusion::` filter, which omits `execute_tests` — the two
numbers are not interchangeable.

Two later commits (`d96ee9661`, citation rule for `deliberation.rs:377-386`,
22 → 12) are **not** folded into 3 794; a full pass after them would read ~3 784.

#### `fusion.rs` at this tip: what is left, and why it is OPEN

`201` lines, largest ranges `879-889` (11), `866-875` (10), `361-369` (9),
`417-424` (8), `850-857` (8), `1380-1387` (8), `133-139` (7), `180-186` (7),
`733-739` (7), `1207-1213` (7), `1351-1357` (7).

- `30-44` — `start()` owns the process-global `STARTED`/`STOPPING` pair. Needs the
  same `start_until(&flag)` extraction `serve` got; **the last product seam** in
  the file. OPEN, not waived.
- `866-875` / `879-889` — provider-unavailable and budget-exhausted *inside* the
  retry loop. Reachable with the reject seam in principle; not yet attempted.
- `1207-1213` — the answer-only lineage sub-branch.
- `121` — the "executor panicked" arm. `execute`'s only panics are mutex
  `unwrap`s; nothing a fixture writes can poison them. OPEN until a `cfg(test)`
  panicking-executor seam exists; a manufactured poisoned lock would measure the
  harness, not the product.

#### A load flake this lane found and does not own

`tasks::tests::a_command_past_its_deadline_is_killed_and_reported_as_a_timeout`
(`host/src/tasks.rs:1639`) gives a 1 s deadline a **3 s** bound. At load 23–30 the
command's 5 s sleep outlives it: observed 5.36 s, run 1 red. It passes alone in
1.02 s and passed in the two neighbouring runs. Recorded here because a lane that
reports only its own diff's verdict would have called that run "unexplained red".

### Anchor at `1327e48ea` — the service lifecycle is measured too

| | tip | suite | `host/src` DA:0 |
|---|---|---|---:|
| previous anchor | `1c8265f69` | 2 464 passed / 0 failed / 15 ignored | 3 794 |
| **current** | **`1327e48ea`** | **2 462 passed / 0 failed / 15 ignored** (475.09 s) | **3 783** |

The two commits the previous section said were *not* folded in are in this one:
`d96ee9661` (citation rule) and `1327e48ea` (service start). Artifact
`coverage/2026-12/host9b/ledger-final.info` with `final-suite.log`
(`suite exit=0`) and `final-progress.log`. Recompute:
`python3 /tmp/tot2.py coverage/2026-12/host9b/ledger-final.info` → `host/src 3783/84353`.

Plain runs at the same tree, two consecutive greens (the discipline's closing
check): 2 462 passed / 0 failed / 15 ignored in 502.54 s and 517.57 s
(`run4.log`, `run5.log`). Run 1 earlier in the same session was red on the
`tasks.rs:1639` load flake — see below.

#### `fusion.rs:30-44` — the last product seam, now closed

`start()` looped on the process-global `STARTED`/`STOPPING`, so its body could
not run in a test. It now delegates to `start_until(started, stop)`, which takes
both flags; production passes the same two statics and `serve()` — which existed
only to bind `STOPPING` — is gone (it became dead code the moment `start_until`
spawned `serve_until(stop)` directly).

The test drives the whole lifecycle: a second start is refused **without
clearing the stop flag** (that clear is the first thing a real start does, so
leaving it set proves the guard returned early), a start spawns a loop that ends
when `stop_admission()` sets the switch, and the loop's own exit clears
`STARTED` so a later start is accepted. It may only do this while holding
`mock_agent_lock()` — that lock is what guarantees no other loop is running to
inherit either switch, and the module header now says so.

`fusion.rs` **214 → 197** under `-- 'fusion::'` (201 → 197 on the full suite,
because `execute_tests` already reached part of that region). **Line 47 is the
only line left dark in it**: the `tracing::error!` on a `serve_until` that
returns `Err`, which needs `Store::open` to fail at `future_home_root()` — the
fixture's `HomeGuard` is what prevents that. OPEN with that reason.

#### Remaining in `fusion.rs` (197 lines, largest ranges)

`885-895` (11), `872-881` (10), `367-375` (9), `423-430` (8), `856-863` (8),
`1386-1393` (8), `139-145`, `186-192`, `739-745`, `1213-1219`, `1357-1363` (7
each). All are inside the retry/consultation machinery (`866-895`: provider and
budget failure *inside* the retry loop; `1213-1219`: the answer-only lineage
sub-branch), except `121` (the panicking-executor arm), which stays OPEN until a
`cfg(test)` seam exists.

### Anchor at `8f77f77cc` — a revisit's sources, and a flake named twice

| | tip | suite | `host/src` DA:0 |
|---|---|---|---:|
| previous anchor | `1327e48ea` | 2 462 passed / 0 failed / 15 ignored | 3 783 |
| **current** | **`8f77f77cc`** | **2 463 passed / 0 failed / 15 ignored** (601.25 s) | **3 779** |

Artifact `coverage/2026-12/host9b/ledger-f3.info` with `f3-suite.log` (`suite exit=0`).
Recompute: `python3 /tmp/tot2.py coverage/2026-12/host9b/ledger-f3.info` →
`host/src 3779/84353`. `fusion.rs` **190**.

The attributable part is `fusion.rs` **197 → 190** (−7, `1213-1219` now hit); the
lane total moved −4, the rest of that being the ±3 jitter this crate shows
between passes on a loaded box.

#### `fusion.rs:1213-1219` — a sealed follow-up cites the previous request

`execute` adds `lineage.previous_input.parent_request` to the task list that
`answer::validate_sources` checks against. Nothing reached it: the only
answer-only fixture had no lineage, and `Store::prepare_with_revisit` refuses a
revisit without a **completed** compatible decision in the same conversation.

The test therefore does the whole thing: runs a first answer-only decision to
`delivering`, marks it `delivered` through the store, then prepares a sealed
follow-up whose source check quotes a phrase only the *previous* request
contains (`parity budget`). It can only pass by treating that request as
supplied — if the second task were dropped, the check would fail on line 71 of
`answer.rs`.

Three product rules surfaced and are now pinned by the fixture:

- a closed answer's scope **is** its parent request: `question` must equal
  `parent_request` or `ConsultationInput::validate` refuses the row;
- a reopen must carry `decision_update` (`Reopened decision requires
  decision_update`), and `maintain` additionally requires the answer to be
  unchanged from the prior conclusion;
- a sealed follow-up is recognised by `answer_only` + a new parent run + a
  different parent request, which is what lets the question change legally.

#### Two red passes in `tasks`, same mechanism

Two full runs in this session were red, both in a module this lane does not own:

| test | assertion | observed |
|---|---|---|
| `tasks::tests::a_command_past_its_deadline_is_killed_and_reported_as_a_timeout` (`tasks.rs:1639`) | `elapsed < 3 s` for a 1 s deadline | 5.36 s |
| `tasks::tests::a_killed_command_takes_its_children_with_it` (`tasks.rs:1694`) | same | 5.37 s |

Both observations equal the child's own lifetime (`SLEEP_FIVE`), which is the
tell: the command's kill only happens when `tokio::time::timeout` **wins** the
race (`tasks.rs:878`), so a timer that arrives late leaves `child.wait()`
resolving normally — no kill, no timeout, elapsed = the full sleep. This is
timer starvation from 2 470-way test parallelism plus other lanes' builds, not a
product defect and not this lane's tests; both pass alone (1.02 s, 0.01 s) and
both passed in the green runs. A lane reporting only its own diff's verdict
would have called these "unexplained red" twice.

#### A provider known to be down, and why the seam could not be a cache key

`with_retry` guards every attempt three times: once before it assembles one
(`fusion.rs:852-864`), and again at the top of each loop iteration
(`872-881`). All three were dead in tests, because the mock answers every
scripted prompt — no failure ever reaches `observe_failure`, so no circuit ever
opens.

The obvious seam was to insert the state `circuit()` reads, but that map is
keyed `scope:provider` where the scope is the
`database_id:agent_instance_id:config_revision` string `execute` builds
(`fusion.rs:175`). A test that replicated it compiled, ran, and silently did
nothing — the run delivered normally and the assertion was the first warning,
which is the worst failure mode a seam can have. Measured, not guessed: a
`Runtime` built with the same scope string *did* see the trip
(`probe.circuit(...).is_some()` passed) while the run itself did not, i.e. the
key a test can construct is not the key `execute` consults.

So the seam declares the provider down by name:
`resilience::declare_provider_down`, consulted by `ensure_provider` before the
cache, cleared in `forget_health()` with the rest of the process-global state.
The test moves the panel onto its own provider (`panel/advisor-N`) so the
moderator's readiness probe still passes, declares that provider down, and
drives the loop. Result: the run fails, each of the three participants has a
`step_skipped` row with `failure_kind = CircuitOpen`, and the analysis prompt
never leaves the Host. `fusion.rs` **190 → 183**.

**Left OPEN, with the reason a fixture cannot close it:**

- `fusion.rs:872-881` — the loop's defensive re-check of the circuit. It can
  only fire if the circuit opens inside the window between the entry guard and
  the first iteration; with the provider fixed down or up and `COOLDOWN` driven
  only by this run's own failures, no deterministic test produces that window.
  A test that produced it would be a race, not a measurement.
- `fusion.rs:862` — the `?` on `ctx.skip(...)`: its early-return region runs
  only if `Store::save_report` fails inside `ctx.skip`, i.e. a persistence
  error mid-run. Same class as line 47.

#### Six statuses, one or-pattern

`fusion.rs:1386-1393` looked like a single unreachable arm — a child session that
ends outside completion. It is six alternatives in one `|` pattern (`failed`,
`error`, `cancelled`, `interrupted`, `interrupted_by_restart`, `incomplete`),
and llvm-cov counts each alternative as its own region, so a test driving one
status covers one line and leaves five dark. Driving only `failed` moved the
file by three lines and looked like the arm was mostly unreachable.

Driving all six through one fixture — accept the mapping prompt, report the
status from `get_state` — produced the table the product actually implements,
which is not uniform:

| child status | run | run-level error |
|---|---|---|
| `failed` | `delivering` | none |
| `error` | `delivering` | none |
| `interrupted` | `delivering` | none |
| `interrupted_by_restart` | `delivering` | none |
| `incomplete` | `delivering` | none |
| `cancelled` | `failed` | `Inner model cancelled: null` |

Five of the six cost the map, not the run: the strategy degrades to
analysis-only and the answer is still delivered from the analyses. Only a
cancellation ends the run. The test asserts the whole table rather than a single
row, so a change that promoted any of the other five to a run-level failure
fails here. `fusion.rs` **183 → 174**, and `1386-1393` is fully covered.

## 2026-12 round 4, continued — the lane re-anchored on a tree that grew 1 141 lines

The previous anchor (3 779 / 84 353 at `8f77f77cc`) could not be carried
forward: `host/src` gained **1 141 lines** from other lanes
(`agent_bridge/observer.rs`, `application/queue.rs`,
`remote_host/business/history.rs`, `tasks.rs`, `terminal/service.rs`). The lane
was therefore re-measured at the integration tip rather than adjusted.

| tip | command | suite | `host/src` DA:0 | executable |
|---|---|---|---:|---:|
| `2e4148af8` | `cargo llvm-cov -p future-host --lib --no-report` | **2 494 passed / 0 failed / 15 ignored**, 685.45 s | **3 567** | 85 194 |

Per-file at that tip: `host/src/fusion.rs` **165**, `host/src/fusion/deliberation.rs`
**12**. Both legs that can run here are green with the instrumented build:
`remote::verify_e2e::verify_e2e_real_broker_round_trip` (0.88 s) and
`remote::verify_e2e::measure_catalog_activity_lane` (2.86 s).

The closing pair, plain `cargo test -p future-host --lib` on the same tree:
**2 494 passed / 0 failed / 15 ignored** at 506.12 s and 497.69 s — two
consecutive greens, with no `tasks.rs` timer-starvation failure in either.

### The recipe had a leg that filtered out everything

`measure_catalog_activity_lane` lives in `remote::verify_e2e`, not
`remote::catalog`. Filtered with the wrong path, cargo reports
`ok. 0 passed; 2 509 filtered out` and exits **0** — a leg that looks green
while running nothing. That is the same silent-skip class as the earlier
missing `--ignored`, which reported `0 passed; 1 ignored`. Every leg in a recipe
must therefore assert a non-zero pass count, not just an exit code.

`--ignored` also does not mean "the 15 ignored tests all run": they are the
network and measurement harnesses (`real_network`, `download_tiers_network`,
`relay_e2e`, `verify_e2e`'s four transport cases, `tasks`, `agent_bridge`,
`remote_host`'s two snapshot harnesses), and each needs a broker, a live relay,
an isolated DB snapshot or script-produced inputs. Round 3 measured them one at
a time: two green, six red at their own first fixture assertion.

### `fusion.rs` 174 → 166 — one advisor is not a panel

`configuration.validate()` accepts 2–5 panel models, but nothing guarantees the
Agent catalog offers all of them. When only one advisor remains callable,
`execute` takes the `single_advisor` strategy — skipping both the issue map and
the cross-review — and the default policy never produces that state, so the
branch was dark.

The fixture now advertises a filtered catalog (`catalog()` extracted,
`script_handshake_with_catalog` scripts `list_models` **twice**, because an
unusable `future/*` model makes the host sync the catalog and list it again) and
scripts a report with **one** disposition, since the packet then carries a single
`support:P1` objection and `deliberation::validate` rejects unknown IDs:

```
decision_audit.dispositions[1] (support:P2): unknown objection ID
decision_audit.dispositions[2] (support:P3): unknown objection ID
```

The test asserts the row reaches `delivering`, the ineligible advisor is recorded
as `participant_unavailable` rather than dropped, and the durable report carries
`strategy = "single_advisor"` with `issue_mapping` and `reviewing` in
`skipped_phases`. `fusion.rs` **174 → 166**; `359-365` all hit.

### Still OPEN in `fusion.rs`, with the reason a fixture cannot close it

| lines | why |
|---|---|
| `30-32`, `47` | `start()`'s production entry and the loop's `Err` log need `Store::open` to fail at `future_home_root()`; the fixture's `HomeGuard` exists to prevent exactly that |
| `862` | the `?` on `ctx.skip(...)` needs `Store::save_report` to fail mid-run |
| `872-881`, `885-895` | the loop's defensive circuit re-checks can only fire if a circuit opens between the entry guard and the first iteration — with the provider fixed and `COOLDOWN` driven by the run's own failures, a test would measure a race |
| `367-375`, `423-430`, `491-496` | the budget arms need `available == 0`, but `summary_reserve_ms ≤ run/3`, so it is unreachable at elapsed 0; closing them needs an aged `created_at` (SQL) or a mock delay knob |

### `application/threads.rs` 33 → 13 — the batch archive's cleanup loop

`application::threads::batch_archive_threads` is the only caller of the store's
batch archive that reads the **skip set** afterwards: it hands every selection
that was *not* held back to `archive_cleanup::thread_tree_if_enabled`. Nothing
tested that loop, so an off-by-one there would have cleaned up a live tree with
no test noticing.

A mock Agent reporting one session as streaming (`MockScript.streaming_ids`,
mapped to a thread id by `reconcile_streaming_observers` →
`find_thread_by_agent_session`) drives both branches: the streaming conversation
stays `active` and is named in `skipped`, the idle one becomes `archived`, and
`list_active_threads` shows the same reading from the other side.
`application/threads.rs` **33 → 13** (−20); `242-258` and `280-283` all run.

Lane at that tree: **`host/src` 3 546 / 85 225**, from 3 567 / 85 194 — DA:0 down
21 while the denominator rose 31 from the new test code.

**Anchor base matters here.** That figure describes `f32b670d7` + this test.
Verified: the agent-lane merge after it (`fd8b74611`) touches no file under
`host/src`, so the number describes the tip as of that moment. Two merges then
landed the terminal family (`terminal/{manager,service,session}`, +109/−16) and
`agent_bridge/reconciliation.rs` (+33), so the *current* tip's `host/src` DA:0 is
higher and must be re-measured rather than carried.

### A `DatabaseBusy` failure in `remote_host::pairing`, and what caused it

One full run in five (with the new test present) failed in
`remote_host::pairing::http_tests::response_error_defaults_and_filters`:
`expected Remote, got Database(SqliteFailure(DatabaseBusy, "database is locked"))`
at `pairing.rs:1825`. The module is green alone (37 passed, twice, 0.30 s), so it
needs full-suite parallelism.

The only delta between the all-green pair before the new test and the failing run
after it was that test, and one of its lines took a write lock for nothing —
`restore_thread_tree(...)` "for the next fixture", where the fixture's
`HomeGuard` deletes the home immediately afterwards. Removed; the following pair
was green twice (**2 495 passed / 0 failed / 15 ignored**, 490.22 s and 492.78 s).
The pairing test's own weakness stands unfixed and belongs to its owner: it
asserts an error classification that a busy database can produce, so it reports
contention as a mapping bug.

### `application/archive_cleanup.rs` 22 → 0 — a whole file closed

The highest uncovered *ratio* in the crate (22 of 57 executable lines) and the
module the batch-archive test already calls into. It decides whether an archived
conversation's Shell output may be dropped, and each of its promises was
unmeasured:

| promise | test |
|---|---|
| switched off means **nothing attempted** (the product default is **on** — `read_value(...).unwrap_or(true)`) | `cleanup_attempts_nothing_once_it_is_switched_off` |
| a conversation that never reached an Agent needs no Agent call, and still counts as purged | `a_conversation_without_a_session_id_is_counted_and_skipped` |
| a confirmed purge is recorded **only on terminal runs** | `a_confirmed_purge_marks_the_runs_and_is_not_repeated` |
| a broken store is reported against the selection, never propagated | `a_store_failure_is_recorded_against_the_selection` |

Two store behaviours had to be learned to write them, and both are worth
knowing before writing another fixture here:

- `store::create_thread` with `mode: "chat"` **always** resolves the chat
  workspace and ignores `workspace_id` (`threads.rs:145`); only workspace mode
  honours a named workspace, and the id must already exist in `workspaces`.
- `store::mark_run_logs_purged` rewrites `status IN (terminal)` only. A *queued*
  run takes the purge (the Agent was asked and confirmed) while its row stays
  unmarked — so an assertion on `logs_purged_at` after a fresh `create_run` fails
  for a real reason, not a fixture bug.

Lane at that tree: **`host/src` 3 524 / 85 360** (from 3 546 / 85 225), suite
**2 499 passed / 0 failed / 15 ignored** in 491.11 s, both legs green.

The full pass then found **one** remaining uncovered line in this file — inside my
own helper: the `"chat"` arm of a mode choice whose every caller passes a
workspace. Removed rather than covered, so the file measures **0** (verified on a
module-scoped instrumented pass, `archive_cleanup.rs: DA:0 = 0`). That removes
one executable line, so the lane reads 3 523 on a pass taken after it.

### 2026-12-10 — `terminal/mod.rs` 11 → 6, and why `install_service` is OPEN

`terminal::shutdown(grace)` had **no caller in any test**: it is the path an
entry point takes on the way out, and `MANAGER.get()` made it look unreachable
from a fixture. It is not — every terminal test builds its **own**
`Manager::new()` (`manager.rs:451,474,479`, `service.rs:226…420`), so the
process's one registry holds no shells, and `shutdown(Duration::ZERO)` is the
idle case an entry point runs when nobody ever opened a tab.

New test: `terminal::tests::shutting_down_an_idle_registry_leaves_it_installed`
— it initialises the registry, tears it down, and pins that the shutdown takes
shells down **without replacing** the registry (`Arc::ptr_eq` before/after).
Lines `76-80` now execute; the file reads **6**.

**`install_service()` (61-63, 67-69) is OPEN, on measured evidence, not
suspicion.** `terminal_service::install` is a process-global `OnceLock`
(`host/src/terminal_service.rs:148`: `SERVICE.set(service).is_ok()`), and
`remote_host::business::terminal`'s nine tests claim it first through their own
`registry()` helper (`terminal.rs:377-385`, which asserts the install succeeds
and caches its recording service). A test that calls `install_service()`
installs the **real** registry, wins that race, and makes all nine fail at
`assert!(terminal_service::install(dynamic))`.

Reproduction, run both ways:
- with the test: `cargo test -p future-host --lib -- terminal::tests` →
  `4 passed; 9 failed`, every failure `terminal.rs:381`;
- without it: `terminal::tests` **12 passed**, and
  `remote_host::business::terminal::tests` **10 passed**.

So the arm needs a seam, and the seam is in test support, not product code:
`terminal_service` would need a `#[cfg(test)]` reset (or a `install_for_test`
that replaces the service), which every one of those nine tests would then have
to cooperate with. Until that exists the six lines stay OPEN with this note; a
commented-out test was rejected as padding, and so was a test that installs a
*dummy* service — that measures the dummy.

**Lane anchor at `170ea3176`** (this tree, verified: the worktree was reset to
that commit before the pass): `host/src` **3 444 / 85 616**, down from
3 524 / 85 360. Green instrumented pass: **2 519 passed / 0 failed / 15
ignored** in 523.88 s, both `#[ignore]` legs `1 passed` each (broker 0.91 s,
catalog 6.77 s). Artifacts `coverage/2026-12/host9b/{ledger5.info,ledger5.log}`;
recompute with `python3 /tmp/tot2.py coverage/2026-12/host9b/ledger5.info`.
The recipe change this time: the catalog leg's name is
`remote::verify_e2e::measure_catalog_activity_lane` (not `remote::catalog::…`),
and the script now counts `test result: ok. 1 passed` lines instead of trusting
the leg's exit code — a leg that filters everything out exits 0.

### 2026-12-10 — `auto_archive.rs` 16 → 11: the foreground conversation is skipped

`set_foreground_thread` is the desktop's statement of which conversation a
person is looking at, and it had **no caller in any test** — the sweep's
"skip the one on screen" arm could not be exercised at all, because every
fixture passed `None` for `foreground`. It is `pub` and process-global
(`FOREGROUND_THREAD_ID: LazyLock<RwLock<Option<String>>>`), so the test sets it,
runs the sweep, and clears it:

- two idle conversations, the first announced as foreground →
  `archived_trees == 1`, the announced one stays `active`, the other is
  `archived`;
- the slot is cleared afterwards and reads `None`, because a headless host
  never announces one and a leaked id would silently pin a conversation.

Product detail the fixture had to satisfy: `auto_archive_now` returns
immediately unless `app_settings.auto_archive_enabled` is true — the opt-in is
the product's, not a test switch, and forgetting it makes the test measure the
early return (`archived_trees == 0`).

Remaining 11 lines are single-line short-circuit arms in the selector
(`53`, `56`, `68-69`, `73`: empty member list, duplicate tree key, a tree with
an active run, activity in the future or inside the idle window) and in the
per-candidate revalidation (`105`, `119`, `122`, `132`, `134`, `137`). They stay
as measured misses rather than being claimed: each needs a tree shape the store
does not make easy to build (a workspace whose members disagree about the
candidate key, or a candidate that stops being one between the two selection
passes). `remote_host/latency_probe.rs` (162) and the four `remote/*_network.rs`
files remain class C: their harness needs the isolated real snapshot the perf
runner produces.

**Lane anchor at `e403338be`** (worktree reset to that commit before the pass):
`host/src` **3 438 / 85 657**, from 3 444 / 85 616. Green instrumented pass:
**2 522 passed / 0 failed / 15 ignored** in 497.13 s, both legs `1 passed`
(0.83 s, 2.73 s), and one plain run on the same tree: **2 522 / 0** in 492.26 s.
Artifacts `coverage/2026-12/host9b/{ledger6.info,ledger6.log}`,
`coverage/2026-12/host4/{autoarch.info,p9-1.log}`; recompute with
`python3 /tmp/tot2.py coverage/2026-12/host9b/ledger6.info`.

### 2026-12-10 — `shadow_review/process.rs` 25 → 18: the guard, the poisoned lock, the early cancel

Three arms of the shadow-review command runner had no test, and all three are
deterministic once the fixture is in place:

- **`ReapedChild`'s `Deref`/`DerefMut` (22-24)** — nothing derefed the guard, so
  the two impls that let callers keep using `Child` methods were unmeasured. The
  test reads `id()` through `Deref`, takes `stdin` through `DerefMut`, and waits
  for the fixture child.
- **`with_lock`'s poisoned branch (52-54)** — the lock only serialises work, it
  protects nothing, so a poisoned mutex must still run the job. The test poisons
  it from a panicking thread and asserts the job's own result comes back.
- **`run_with_policy`'s "cancelled before it starts" return (82)** — a stop
  request that arrives first must leave **no** child behind; the test passes a
  predicate that is already true and asserts the fixture's marker file was never
  written, which is the observable difference from the existing
  "cancellation after the child starts" test.

Still uncovered, with the reason each needs something that is not a test:

- `34-35` (`Drop` kills a still-running child) — proving the child is gone needs
  a liveness probe: `kill(pid, 0)` on macOS/Linux (`terminal/pty.rs:274` uses it)
  has no Windows equivalent, and a timing assertion would measure the machine.
- `48` (`with_lock` sees a stop request) and `58` (its 30 s timeout) — the first
  needs the process-global stop flag set, which no fixture may do while other
  tests run; the second costs `COMMAND_TIMEOUT` = 30 s of suite time for one line.
- `123-126` (`try_wait` itself failing) — `waitpid` errors on a pid the kernel
  still owns are not something a test can provoke.
- `179-185` is the **test fixture's** own re-exec branch, not product code.

**Lane anchor at `936b60900`** (worktree reset to that commit before the pass):
`host/src` **3 414 / 85 756**, from 3 438 / 85 657. Green instrumented pass:
**2 530 passed / 0 failed / 15 ignored** in 517.34 s, both legs `1 passed`, and a
plain run on the same tree: **2 530 / 0** in 490.47 s. Artifacts
`coverage/2026-12/host9b/{ledger7.info,ledger7.log}`,
`coverage/2026-12/host4/{shadowproc.info,p10-1.log}`; recompute with
`python3 /tmp/tot2.py coverage/2026-12/host9b/ledger7.info`.

### 2026-12-10 — `fusion/review.rs` 28 → 11: every refusal names the field it objects to

The validator's error text is what a model is asked to repair from, and the
existing tests only asserted `is_err()` — so all nine messages were unmeasured.
One test drives them and asserts the *field*, not just the failure:

| mutation | message pinned |
|---|---|
| `responses[0].reason = "   "` | `responses[0].reason is empty` |
| an objection quoting a sentence nobody wrote | `objections[0] requires a visible attributed quote` |
| `self_review[0].original_quote = "I never wrote this"` | `… does not match` |
| `updated_position = ""` | `needs updated_position and reason` |
| expanded `summary_quote` not in the moderator map | `must identify a visible moderator statement` |
| expanded `source_quote` not in any visible excerpt | `lacks a visible original source` |
| a correction with blank text | `needs correction and reason` |
| `additions[0].content = "   "` | `content is empty` |

One incident worth recording for the next reader: the ledger's line numbers
pointed at arms that had **already moved** — `305-311` was not the
`original_quote` message but the `source_quote` one — so the first run of the
test read 22 rather than the 11 it now reads. Line numbers in a ledger describe
a commit, not a file; re-reading the source before writing the assertion is what
caught it.

The six ranges still dark are `strings`'s numeric-leaf arm (`122`) and
`select_text`'s unproduced path forms (`180-184`, `187-188`, `191`, `206`,
`209`) — each needs a packet shape the prompt builder never emits today.

**Lane anchor at `6b777adc5`** (worktree reset to that commit before the pass):
`host/src` **3 295 / 85 952**, from 3 414 / 85 756 — the denominator grew 196
lines from other lanes landing in the same window, so the two anchors are not a
like-for-like delta. Green instrumented pass: **2 534 passed / 0 failed / 15
ignored** in 491.43 s, both legs `1 passed`; plain run on the same tree:
**2 534 / 0** in 511.35 s. Artifacts
`coverage/2026-12/host9b/{ledger8.info,ledger8.log}`,
`coverage/2026-12/host4/{rev4.info,p11-1.log}`; recompute with
`python3 /tmp/tot2.py coverage/2026-12/host9b/ledger8.info`.

## Round 17 — report repair arms, and `latency_probe.rs` classified by measurement

### What was dark and is now measured

`fusion/reports.rs` had four unmeasured arms of `collect`, all reachable through
the module's own `ReportSession` mock — no seam needed:

| arm | what the test pins |
|---|---|
| a usable answer after the empty-response retry | generation 1, **no** validation errors — the recovery is clean when the second answer validates |
| a participant report whose one repair itself dies | original kept at generation 0, and **both** the first error and the retry's failure handed upstream as diagnostics (a participant report is still attributed material) |
| a moderator report whose repair dies | propagated — a moderator report is never passed on unvalidated |
| `fit_text`'s character-boundary back-off | capacities 120..200 over three-byte characters; the kept text must be a **character-aligned prefix** of the original, so a future capacity change cannot split a character |

`fusion/reports.rs` **17 → 1** DA:0 (module scope and full-suite scope agree).
The single remaining line is `94`, the second operand of the four-part guard in
`collect`'s repair-failure arm; every outcome of that guard is measured (the
recoverable path, the propagated path), so what is left is a region llvm-cov
attributes to a short-circuited operand on one of the two `&&` steps rather than
an untaken branch. Recorded here rather than waived, since a waiver needs a
reason and this one is an accounting artefact of the condition's shape.

### `remote_host/latency_probe.rs`: class C, 61 lines, split exactly

The file was previously listed at 162 and left as "the perf harness". Measured
at `ledger8.info` it is **61**, and the split is by line, not by estimate:

| lines | where | why it cannot be measured by a unit test |
|---:|---|---|
| 52 | `measure_real_snapshot` (740-810) | `#[ignore]`d harness: it needs `FUTURE_AGENT_GRPC_ADDR` on loopback, a `HOME` that carries `MEASUREMENT_ISOLATED_HOME`, and a migrated isolated app store — all produced by `scripts/perf/remote-commands/measure-remote-latency.py` |
| 6 | `derive_content_request` (269-272, 282, 288) | the skip arms of a **live** page read: they fire when an event's body is not a JSON string, does not parse, or carries no `content_refs` — only a real Agent page can present those shapes |
| 3 | `run_spec` (314, 341, 352) | the `derive_content_request` failure branch, the verbose cold line and the spacing sleep — each needs either a live page or a configured delay |

Recompute the split with
`python3 /tmp/split_lat.py coverage/2026-12/host9b/ledger8.info host/src/remote_host/latency_probe.rs`.
This is a waiver **with a runner named**, which is what the campaign asks for:
the lines are reachable, by `measure-remote-latency.py`, and not by the suite.

### Lane anchor at `438251671`

`host/src` **3 278 / 86 037**, from 3 295 / 85 952 (the denominator grew 85
lines from other lanes in the same window, so the two are not a like-for-like
delta; the measured drop is 17, of which 16 is `reports.rs` and 1 is measurement
noise in a file another lane touched).

Green instrumented pass: **2 538 passed / 0 failed / 15 ignored** in 496.64 s,
both `#[ignore]` legs `1 passed`. Artifacts
`coverage/2026-12/host9b/{ledger9.info,ledger9.log}`,
`coverage/2026-12/host4/{reports1.info,p12-1.log}`; recompute with
`python3 /tmp/tot2.py coverage/2026-12/host9b/ledger9.info`.
The pass ran in the worktree at `0e3142c38`, whose source is byte-identical to
the landed `438251671` (`git diff --stat` between them is empty).

## Round 18 — the class C set closed, and a test refused for flakiness

No DA:0 change this round. The lane anchor stands at **3 278 / 86 037** at
`438251671` because no product or test line changed; what follows is
classification by measurement, which is what the campaign's waiver rule asks
for, plus one test written, measured and **reverted**.

### `remote_host/sync_measurement.rs`: class C, 49 lines

All 49 are inside `serve_real_snapshot`:

| lines | where | gate |
|---:|---|---|
| 17 | 823-839 | reads `FUTURE_AGENT_GRPC_ADDR`, a `HOME` carrying `MEASUREMENT_ISOLATED_HOME`, `SYNC_MEASURE_SAMPLES`, `SYNC_MEASURE_WEB_ROOT`/`PORT` |
| 8 | 853-860 | installs the Agent channel runtime the entry normally installs |
| 24 | 866-889 | migrates the isolated store, binds the port, prints `SYNC_BROWSER_READY`, serves probe requests until killed |

The `#[ignore]` attribute names the runner: `scripts/measure/measure-sync-browser.py`.
Recompute with
`python3 /tmp/ranges.py coverage/2026-12/host9b/ledger9.info host/src/remote_host/sync_measurement.rs`.
With this, every file above 45 DA:0 in the lane is either class C with a named
runner or a listed OPEN arm.

### `terminal/pty.rs`: 31 lines, none of them product logic a test can reach here

| lines | count | why |
|---|---:|---|
| 158, 193-197, 656-657, 671, 677 | 12 | `cfg!(windows)` arms — the Windows literals and the ConPTY code-page block. Measured on macOS; a Linux/Windows lane is where they belong |
| 178-183 | 6 | `apply_environment`'s `PATH` prepend, which fires only when a `future` sits beside the **running** executable. In a lib test that is `target/debug/deps/future_host-<hash>`, where cargo never places one |
| 469, 491 | 2 | `wait_for_exit`'s 20 s timeout returns — needs a child that outlives its own death |
| 809-811, 862-867, 978-980 | 11 | assertion-failure arms **inside tests** (`assert!(Instant::now() < deadline, …)`). They can only execute when a teardown is broken, so a campaign that counts them is counting its own alarm paths |

The last row is a metric artefact worth naming once for the whole lane: test
code lives under `host/src/`, so every `assert!` message in a test registers as
an uncovered line that by construction never runs on a green suite.

### Cross-lane lines: measured here, exercised there

Four functions in this lane have no host-side caller — their only callers are
`desktop/src-tauri/src/*` or `cli/src/headless/mod.rs`:

| function | DA:0 | only caller |
|---|---:|---|
| `cli_tool::ProbeDeadlineGuard::without_deadline` | 3 | `desktop/src-tauri/src/{skills_bootstrap.rs,commands/update.rs}`, `cli/src/headless/mod.rs` |
| `cli_tool::ProbeDeadlineGuard::inherited` | 3 | `desktop/src-tauri/src/commands/update.rs:1716` |
| `remote_peer::runtime::sessions_page` | 6 | `desktop/src-tauri/src/commands/remote_peer.rs:139` |
| `remote_peer::runtime::request_within` | 11 | `desktop/src-tauri/src/commands/remote_peer.rs:191` |

Writing host-lane tests for these would duplicate another lane's coverage of the
same three lines through a thinner wrapper. They are recorded as cross-lane, not
as gaps — and that judgement is checkable with
`grep -rn "without_deadline\|\.inherited()\|sessions_page\|request_within" host/src desktop/src-tauri/src cli/src`.

### A test written, measured and reverted

`Attachment::write` (`terminal/session.rs:157-159`, the path a remote client's
keystrokes take) had no caller in the suite. The test spawned a `read`-then-print
fixture, typed `pong` through the attachment and asserted the child printed
`typed:pong`:

| tree | runs | result |
|---|---|---|
| with the test | 4 | 29 passed; then 5 failed; then 1 failed; then 1 failed |
| without it (`git checkout` the file) | 3 | **28 passed, 0 failed, three times** |

The failures moved between tests each run (`tail_cursor_skips_history`,
`live_output_reaches_an_activated_viewer`, `a_lagging_inactive_viewer_is_cut_loose…`,
`attaching_to_an_exited_session…`, `detach_stops_delivery…`) — always a test that
asserts on a **timing window** (drain, lag, idle). One extra live child through
`spawn_with` shifts those windows enough to miss them.

So the test was reverted rather than landed: a module that fails one run in two
would poison every measurement taken after it. The finding is the interesting
part — `terminal::session`'s suite is green only while no test there holds a
child while another measures a window, which is a latent fragility, not a
coverage gap. Whoever owns `terminal` can decide whether the windows need
widening; it is not a coverage-lane change.

## Round 19 — the buckets, derived and closing (the deferred accounting gap)

Every previous section of this file reported a single `DA:0` number and left the
campaign's switch/waived/open split to the older 2026-11 record. This round
derives it at the current tip, per line, from the source — and the derivation
asserts its own closure, so it cannot report a split that does not add up.

**Anchor at `87665219c`** (worktree reset to that commit before the pass):
`host/src` **3 256 / 86 256**. Green instrumented pass: **2 544 passed /
0 failed / 15 ignored** in 488.17 s, both `#[ignore]` legs `1 passed`.
Artifacts `coverage/2026-12/host9b/{ledger10.info,ledger10.log}`; recompute with
`python3 /tmp/tot2.py coverage/2026-12/host9b/ledger10.info`.

### The split

```
host/src DA:0 = 3 256
buckets       = 3 256   (switch 1 957 + ignored 179 + open 1 120)
closure: OK
```

| bucket | lines | how a line lands here |
|---|---:|---|
| **switch** | 1 957 | in one of six files whose own `#[ignore]` attribute names the runner that reaches it: `remote/{real_network,download_tiers_network,verify_e2e,relay_e2e}.rs`, `remote_host/{latency_probe,sync_measurement}.rs` |
| **ignored** | 179 | inside a function carrying `#[ignore]` in a file that is otherwise product code — the snapshot harnesses (`remote_host/catalog.rs`'s 600-conversation latency body at 554-638, `remote_host/session_files.rs:872-933`, `tasks.rs`'s two at 2882-2920 and 2932-2967) |
| **open** | 1 120 | everything else: product lines the suite does not reach yet. This is the lane's real debt |

Two things make this trustworthy rather than arithmetic:

- **the buckets close**: the script sums per-line attributions and refuses to
  print unless they equal the measured `host/src` total (`closure: OK` above);
- **an independent cross-check**: the `ignored` bucket is **179**, which is
  exactly the figure §14 of this file reported for `#[ignore]` bodies on a
  different tree and with a different script. Two classifiers agreeing on a
  number that neither was tuned to is the strongest evidence available here that
  the `#[ignore]` attribution is right.

The split is reproducible: `python3 /tmp/buckets_tip.py <lcov> <worktree>` (the
script is 130 lines, kept beside this artifact set). Its first version was
**wrong** and the numbers said so — it matched a doc comment that merely
mentioned `#[ignore]`, which collapsed `catalog.rs`'s 85-line harness body into a
one-line range and put 175 lines in `open` that belong to `ignored`. The fix was
a brace-depth stack (a function ends where the depth returns to its declaration
depth), and the 179-vs-175 discrepancy is why the earlier figure was not quoted.

### What this changes about the remaining work

60 % of what is left is not this lane's to write: 1 957 lines need a broker, a
live relay, an isolated DB snapshot or the perf runner. Inside the `open` 1 120,
the top files are `fusion.rs` 165, `remote/test_support.rs` 99 (the mock's own
defaults — test-support code, measured as product because it lives under
`host/src/`), `tasks.rs` 46, `git_history.rs` 39, `scheduler.rs` 35,
`terminal/pty.rs` 31, `agent_host.rs` 27.

`host-lane.json` is deliberately **not** updated to this split. Its `record` is
`host/rust-lib at cc2f93d42 — 2 370 uncovered (2 016 switch / 97 waived / 257
open)` and `lane-check.py` validates that record against a doc section **and**
against an lcov artifact when one is present on the machine; substituting a
3 256-line split would make the record disagree with the artifact it was built
from while the 97 waiver rows are still unnumbered for this tree. The split above
is therefore recorded here, with its script, until someone re-derives the 97 rows
— which is the one remaining accounting step, and a bigger job than a coverage
round.

## Round 20 — the same split at the live tip

The round-19 anchor was taken at `87665219c`. By the time it landed, another
lane had merged `agent_bridge/reconciliation.rs` (+91 lines), so the number was
precisely stale rather than roughly so: `git diff 87665219c origin/dev-huichen --
host/src` printed that one file and nothing else. Re-measured at the new tip:

**Anchor at `ad1f912cb`** (worktree reset to origin before the pass): `host/src`
**3 251 / 86 314**. Green instrumented pass **2 546 passed / 0 failed /
15 ignored** in 481.25 s, both `#[ignore]` legs `1 passed`; plain run on the same
tree **2 546 / 0 / 15 ignored** in 492.62 s — two consecutive greens.
Artifacts `coverage/2026-12/host9b/{ledger11.info,ledger11.log}`.

```
host/src DA:0 = 3 251
buckets       = 3 251   (switch 1 957 + ignored 179 + open 1 115)
closure: OK
```

Against round 19 that is **+58 executable lines and −5 uncovered**. The whole
delta is other lanes' work: the +91-line `reconciliation.rs` arrived with tests
that reach it, so it added lines without adding debt, and the −5 is drift inside
files I did not touch. Neither the switch bucket (1 957) nor the `ignored`
bucket (179) moved, which is the expected shape — a bucket is a property of a
file's own `#[ignore]` attributes, not of how much of the file runs.

So the campaign's open debt for this lane is **1 115 lines**, and 60 % of the
file's total residual (1 957 of 3 251) needs a broker, a live relay, an isolated
DB snapshot or the perf runner to measure at all.

### A ranking that keeps moving under the lane

`tasks.rs` is the clearest case: it read **46** open in the round-19 split and
reads **46** again at this tip, while the *file table* for the same artifact
prints **114** for it. The difference is that the table counts every `DA:0` line
in the file, including the 68 inside its two `#[ignore]` snapshot harnesses
(2 882-2 920, 2 932-2 967) — the buckets put those in `ignored`, the table cannot.
Two numbers for one file are not a contradiction, but only one of them is debt.
Read the bucket, not the table, when choosing a target.

## Round 21 — four OPEN rows turned into evidence, and the one that stayed open honestly

Four arms this lane has carried as `OPEN — needs X` for many rounds were read
against the code that gates them. Three are **unreachable by construction** and
are now recorded as such, with the mechanism and the line that enforces it; one
is reachable only through a race and stays open with its partner named.

### `fusion.rs` 186-192, 366-377, 486-498, 1043-1051 — dead under policy v3

Every one of these is the `Err` arm of `ctx.timeout(..)` / `step_timeout(..)`,
and `Runtime::timeout` (`fusion/resilience.rs:241-250`) has exactly two ways to
fail:

1. `ensure!(!self.store.get(..)?.terminal(), "Fusion stopped")` — the row went
   terminal between the claim and the call;
2. `future_fusion::phase_timeout_ms` returning `Err`.

Route 2 cannot happen at `GENERATION_POLICY_VERSION = 3`:

- `phase_timeout_ms` (`orchestration/fusion/src/resilience.rs:254-261`) returns
  `Ok(None)` on its **first** line whenever `config.inactivity_timeout_secs()`
  is `Some`;
- `inactivity_timeout_secs` (`orchestration/fusion/src/config.rs:79-81`) is
  `(self.version >= 3).then_some(..)` — so at v3 it is *always* `Some`;
- reaching the budget arithmetic needs `version < 3`, and `validate()`
  (`config.rs:88-93`) refuses any non-zero `step_timeout_secs`/`run_timeout_secs`,
  which is the only way `available` can reach zero;
- a v2 configuration cannot be persisted to reach it either: `update_settings`
  calls `upgrade_generation_policy()` **then** `validate()`
  (`orchestration/fusion/src/store.rs:104-105`), which rewrites v2 to v3;
- and a historical v2 row that escaped that rewrite fails `config.validate()?`
  at `host/src/fusion.rs:161`, before `Runtime::new` exists — so it never
  reaches a `timeout` call at all.

That leaves route 1 for all five ranges: the run must go terminal inside a
window that begins after the claim and ends at the next `timeout` call, with one
`rpc(get_fusion_status)` await (line 162) as the only suspension point between
them. A test cannot hit it without a seam that delays a reply until the test has
cancelled the row — and a delayed reply is not something this lane's mock
can express (`MockScript` has no per-command delay; `script_phase_reject*`
answers immediately). So these rows are recorded as **unreachable without a
delayed-reply seam**, which is a test-support gap, not product debt. That is
narrower and more useful than the "budget reserve" wording they carried before:
at v3 there is no wall deadline to reserve budget *for*.

### `git_history.rs` 579-580 — a git-version arm, measured

The `else if output.stderr.contains("does not have any commits")` fallback runs
only if `git log --branches --remotes --tags` **fails** on an unborn branch.
Measured on this machine (`git version 2.50.1 (Apple Git-155)`):

```
$ git init -q --initial-branch=main && git log --decorate=short --date-order \
    --max-count=11 --pretty=format:%x1e%h --branches --remotes --tags --
rc=0   stdout=0 bytes   stderr=(empty)
```

It **succeeds with empty output**, so `output.success` is true and the fallback
is skipped. The row is therefore a compatibility arm for gits that error here,
not dead code — and the behaviour it guards (an unborn branch reads as an empty
log) is already asserted by `a_fresh_repository_has_a_name_and_no_commits`
(`git_history/tests.rs:237`), which passes through the *success* side. It stays
OPEN as version-conditional, with this measurement as the evidence.

### `shadow_review/snapshot.rs` 458-461 — post-filter race

`StageFailure::Ignored` is produced when `git add`'s stderr names ignored paths.
`capture` runs `filter_ignored` first (`snapshot.rs:390`), so a path that is
already ignored is dropped before staging; the arm is reachable only when a path
becomes ignored **between** the check and the add — which is exactly what
`396-402` exists to merge (a named path that the re-check did not see is added to
`dropped`). A deterministic test would have to change `.gitignore` inside that
window; the merge at 396-402 is the product's own answer to it and is covered by
the round-trip tests. Recorded as a race pair, not a gap.

### What was *not* taken, and why

`remote/test_support.rs` 99 stays unclassified-but-named rather than covered:
42 of its lines are `reconnect_secure_channel` (a NATS handshake that needs a
broker and is exercised from the relay e2e harness), and the rest are the mock's
own verb answers — a test that calls a mock and asserts its canned reply
measures the harness. `fusion.rs` 1342-1346 and 1357-1363 (the `activeRun` and
`modelOutputProgress` progress arms) are reachable only by making the phase
binding report an `activeRun` that a *completed* prompt does not have — a lie in
the fixture rather than a state the product produces — so they are left dark
rather than bought with an inaccurate mock.

---

## 22. Round 22 — a held answer reaches the budget arms (2026-12-10, tip `e0a4f7bc0`)

### 22.1 The arm that needed a reply in flight

`execute` sends `get_fusion_status` and only *then* asks whether its budget is
still there, so the refusal at 185-192 fires only when the run went terminal
**between the claim and that round trip**. No fixture could produce the window:
the mock answered every command immediately, so a cancellation always landed
before or after it.

`MockAgent::delay_command(command, Duration)` holds that one command's answer.
The state lock is released before the sleep, so other commands keep flowing
while a request is held. `clear_scripts()` drops the delays with the rest of
the script, so a test cannot leave a stall behind for its neighbour — the
leak-into-the-next-test failure a process-global script table invites.

The test (`a_run_stopped_during_its_readiness_round_trip_is_refused_at_the_budget_check`)
claims a queued row, holds `get_fusion_status` for 600 ms, cancels the run
150 ms into that hold, and asserts the consequences: `execute` returns a stop
error, the row stays `cancelled` (the executor does not overwrite a stop with a
failure), no `summary_budget_reserved` degradation is recorded, and **no
`prompt` request was ever sent** — the preflight never left the Host.

| line | before | after | what it is |
|---|---|---|---|
| 185-191 | miss | **hit** | `if let Err(error) = ctx.timeout("preflight")` and the note whose `?` refuses the write |
| 192 | miss | **miss** | `return Err(error)` — see 22.2 |

`fusion.rs` **165 → 159** (−6), measured twice: under `-- 'fusion::'` (159) and
on the full suite (159), the cross-check that the scoped filter did not invent
the number.

### 22.2 Line 192 is dead under policy v3, and the chain is two methods long

Reaching 192 needs `ctx.timeout(..)` to return `Err` **and** the following
`ctx.note(..)` to succeed — because 191's `?` exits the function whenever the
note fails.

- `Runtime::timeout` (`host/src/fusion/resilience.rs:242-254`) has exactly two
  error sources at v3: `ensure!(!terminal)` and `phase_timeout_ms`. The second
  returns `Ok(None)` on its first statement once `inactivity_timeout_secs()` is
  `Some`, which is always at v3 (round 21 recorded that chain). So an `Err`
  here means **the row is terminal**.
- A terminal row makes `Store::change` return `Ok(false)`
  (`orchestration/fusion/src/store.rs:416-418`: `if run.terminal() || owner
  mismatch { return Ok(false) }`), and `save_report` converts that to
  `Err("Fusion stopped or ownership changed")` (`:441-444`). `Runtime::note`
  is `update(..)` over `save_report` (`resilience.rs:221-238`), so the note
  fails by construction in precisely the state that made `timeout` fail.

So 191 propagates and 192 never runs. That is also why the test's third
assertion ("no `summary_budget_reserved` degradation") is real rather than lucky: the degradation is refused by the
store, not skipped by the product. The measurement agrees line for line: 191
hit, 192 dark.

### 22.3 An instrumented abort, and why it is not this diff

The first attempt at this tip's anchor (`ledger12.info`) is **unusable and was
not used**. The instrumented suite died with SIGABRT after 1 454 of 2 563
tests:

```
thread 'remote::commands::bridge_tests::prompt_workspace_mode_and_prepare_failures' panicked
  at host/src/remote/commands.rs:331: bridge reply: Error { kind: TimedOut, source: Some(Elapsed(())) }
thread ... panicked at host/src/runtime.rs:215:
  test tasks must stop before changing HOME: … registered at host/src/agent_bridge/prompt.rs:346:9
thread caused non-unwinding panic. aborting.
```

Two things made it fatal rather than a red test. The bridge request hit its own
deadline (load was 17-22, and two `remote_host::business::catalog::dispatch_tests`
were already past their 60 s marker), and the panic then unwound into the
`HomeGuard`'s `cancel_test_tasks()`, which refuses to reset a registry whose
background task is still alive — a panic while unwinding aborts the process.

Discriminators, in the order collected: that test passes **alone in 0.34 s**;
the same tree's plain suite is green (**2 548 passed / 0 failed / 15 ignored**,
505.78 s); and the retry at load 5.8 is green with no abort (`ledger13`,
`suite rc=0 at=490s`, both legs `1 passed`). The abort is instrumented-run
contention, not this diff. Worth recording: an abort, unlike a red test, leaves
no per-test record of what ran — so an aborted artifact must never be read as a
measurement, which is why this round has two runs of the same suite and only one
anchor.

### 22.4 Anchor and split at this tip

| | value |
|---|---|
| `host/src` DA:0 | **3 242 / 86 354** (from 3 251 / 86 314) |
| instrumented pass | **2 548 passed / 0 failed / 15 ignored**, 490 s; both legs `1 passed` |
| buckets | switch **1 957** + ignored **179** + open **1 106** = 3 242, `closure: OK` |
| `fusion.rs` | **165 → 159** |

The denominator grew 40 executable lines from other lanes in the same window, so
the honest statement is: **−9 uncovered, 6 of it this round's `fusion.rs` arm**,
on a tree 40 lines larger. `open` fell 1 115 → 1 106.

### 22.5 What `delay_command` did *not* buy yet

- `739-745` (the panel's poll-timer arm, 7 lines): `PANEL_MINIMUM_RUNTIME` is
  **30 minutes** (`host/src/fusion/resilience.rs:41`), so an unconfigured panel
  waits half an hour for a silent worker. The configured route
  (`panel_timeout_secs`, which replaces that with a real deadline) is now
  *reachable* through `Admission::new_with` + a held `prompt`, but it needs its
  own discovery run — asserting it blind would have produced a test whose
  outcome I could not state in advance.
- `872-881` / `885-895`: the defensive re-checks need the circuit to open inside
  a two-statement window.
- `139-145` (the loop's failure cleanup): needs a step still `running` when
  `execute` returns `Err`; the fence path records its step, so it does not
  qualify.

### 22.6 The closing pair, reported as it came out

Two plain runs at this tree, and they did not form a consecutive pair:

| run | result |
|---|---|
| `p15-1.log` | **2 548 passed / 0 failed / 15 ignored**, 505.78 s |
| `p15-2.log` | **2 547 passed / 1 failed / 15 ignored**, 506.68 s |

The one failure is not this lane's file and not this diff:
`remote_peer::runtime_tests::a_supervisor_reconnect_keeps_delivering_to_the_registered_emitter`
panicked at `runtime_tests.rs:67` with *"the recovered host's event never
reached the emitter"*, and it passes **three times out of three alone** (2.25 s,
2.41 s, 2.50 s). It waits for an event that a loaded machine delivers late — the
same shape as the `tasks.rs` timer-starvation rows recorded earlier, and the
same class as the SIGABRT in 22.3. The instrumented pass on the same tree is
green with no abort, so the tree is sound; what this lane cannot claim is two
consecutive plain greens at this tip.


---

## 23. Round 23 — the panel's own deadline (2026-12-10, tip `33ab793cc`)

### 23.1 What gated the arm, and the lever that un-gated it

`fusion.rs:739-745` is the poll timer's `Err` branch: the panel computed a
wake-up, nothing arrived by it, and the stop is signalled from the timer rather
than by a worker. Reaching it needs a participant that outlasts the wake with
none finished.

`PanelDeadline::cutoff` (`resilience.rs:95-108`) makes the unconfigured route
useless for a test: `PANEL_MINIMUM_RUNTIME` is **30 minutes** (`:41`), so a
silent worker would be waited for for half an hour. The lever is
`panel_timeout_secs`: set it and `phase_deadline` is real, `cutoff` becomes
`min(legacy, phase_deadline)`, and the wake is that deadline rather than the
15-second poll.

Round 22's `delay_command` supplies the rest: hold every `prompt` past the
deadline and no participant can finish first. The test uses a one-second
deadline and a 1.8-second hold, and the arm runs: **739-745 all hit**, measured
in `coverage/2026-12/host4/paneldl{1,2,3,4}.info`.

`fusion.rs` **159 → 152** (−7).

### 23.2 What the arm does *not* leave behind — and the assertion that follows

Firing the deadline does not fail the run. The three participants had already
submitted, and the drain the loop performs after signalling
(`748-751`) accepts their answers: the run reaches `delivering`, all three
`analyzing` steps carry no error, synthesis runs on the drained analyses, and
`report.degradations` is empty. A probe run printed exactly that — no
degradation, no failed step, `strategy=direct_synthesis`, `skipped=["reviewing"]`.

So there is no durable trace of the stop, and the test must not pretend there
is. It asserts the drain contract instead, which is a real guarantee: a
deadline that fires mid-prompt neither loses an accepted answer nor fails the
run. A regression that synthesised immediately after `send_replace(true)`,
without draining, would drop participants and fail these assertions. That
`739-745` executed is established by the line measurement, not by the test —
stated in the test's comment so the next reader does not over-read it.

### 23.3 Cost, stated because it is not free

This test costs **8 s** of suite time for seven lines — the most expensive
line-per-second in the lane so far (compare `deliberation.rs`: 49 lines for
0.03 s). The 8 s is six held prompts (preflight, panel, mapping, synthesis),
because `delay_command` is per command name and every phase submits `prompt`.
Narrowing the hold below the margin between the one-second deadline and the
1.8-second delay would make the arm's *execution* timing-dependent, which is
how a coverage test turns into a flake — so the margin stays.

### 23.4 Discovery log (what the first two attempts measured)

| attempt | what it did | outcome |
|---|---|---|
| 1 | deadline 1 s, hold 1.8 s, assert the run fails | run delivered — assumption wrong |
| 2 | same, print the durable row + steps | all participants `err=None`, `degradations=[]` |
| 3 | scoped measurement of the assertion version | **739-745 hit**; nothing left to assert but the drain |

Also worth recording: `Admission::config(&run)` takes the consultation (the
configuration is snapshotted onto the row), so a probe that calls `config()`
does not compile — the same "read the signature" trap the review ledger
records for `packet`.

### 23.5 Anchor and split at this tip

| | value |
|---|---|
| `host/src` DA:0 | **3 187 / 86 701** (from 3 242 / 86 354) |
| instrumented pass | **2 565 passed / 0 failed / 15 ignored**, 528 s; both legs `1 passed` |
| buckets | switch **1 957** + ignored **179** + open **1 051** = 3 187, `closure: OK` |
| `fusion.rs` | **159 → 152** (152 scoped and on the full suite) |

The denominator grew **347** executable lines from other lanes in the same
window — the largest single-window jump recorded in this ledger — so the honest
statement is: **open fell 1 106 → 1 051 (−55), 7 of it this round's arm**, on a
tree 347 lines larger. `switch` and `ignored` are unchanged, as they must be:
those are properties of `#[ignore]` attributes, not of how much runs.

### 23.6 The closing pair, and this time it held

| run | result |
|---|---|
| `p16-2.log` | **2 565 passed / 0 failed / 15 ignored**, 507.10 s |
| `p16-3.log` | **2 565 passed / 0 failed / 15 ignored**, 523.60 s |

Two consecutive plain greens at this tip, after last round's single green and
one red in another lane's reconnect test. Recorded because the difference
matters: the earlier red was not "load" in the abstract — it was a test that
waits for an event, and this pair is the evidence that the tree can deliver it
twice running. The instrumented pass on the same tree is also green with no
abort, so all three full-suite runs at `33ab793cc` agree.

## Round 29 (2026-12) — the four network files, run instead of waived

Anchor `36f8a65ef` + one commit (`b66cc2267`), ledger
`coverage/2026-12/host37/ledger.info`, recipe `coverage/2026-12/host37/run.txt`,
write-up `coverage/2026-12/host37/NOTES.md`.

`host/src` **3 199 → 1 441** `DA:0` (executable 86 701 → 86 718). Round 15 listed
the six `#[ignore]`d remote cases as "C — external process"; that is a statement
about CI. On this machine every one of them runs: `nats-server` is a Homebrew
install, the relay is `future relay init` + `future relay serve`, the Agent is
`cargo build -p future-cli`. Each case was driven alone against loopback
processes (no `--include-ignored`, no added `#[ignore]`, no relaxed assertion).

| file | before | after |
|---|---:|---:|
| `remote/real_network.rs` | 788 | **52** |
| `remote/verify_e2e.rs` | 445 | **17** |
| `remote/download_tiers_network.rs` | 449 | **70** |
| `remote/relay_e2e.rs` | 173 | **1** |
| `remote/test_support.rs` | 99 | **57** |

Two rows of this table are not `#[ignore]`s at all: `remote/verify_e2e.rs`'s
`multi_device` pair are ordinary tests that `return` early when
`VERIFY_E2E_NATS_URL` is unset (`real_broker_or_skip`). They are 350 of that
file's lines and they had never executed in any run of the suite.

### 29.1 The one code change

`real_network`'s first assertion is `connected.agent_available`, and it was
false against a live Agent: the cross-process fixture installs the production
bridge but not the presence loop that publishes `agentAvailable`
(`publisher::presence_loop` → `DesktopHost::monitor_agent`), and a lib test is
its own entry, so the probe also needed the entry-owned Agent channel runtime
(without it: *"Entry must configure the Agent channel runtime before starting
services"*). Both now start for `real_agent` fixtures only, and the fixture
fails loudly if the live Agent never answers. No product line changed.

The Agent has to be this tree's binary, not `/opt/homebrew/bin/future`: the
readiness gate compares release cores (`packages/rpc/src/connection.rs`,
`release_core`), `0.0.2` vs `0.0.0`, and the probe answers `Incompatible` — a
failure with nothing to do with the test under it.

### 29.2 The 140 lines left in the four files, by mechanism

Every set is an arm whose sibling ran in the same pass; none is a claim about
the product.

- **`real_network.rs` (52)** — orchestrator teardown arms (`143-145 166-168
  182-184 636-637 660-661 669 683-684 694-701`), the two `wait_*` budget
  expiries (`133`, `1056`), the upload scan's no-match ending (`257-259 261`),
  the `"stream ended"` fallback when the event channel closes without `agent_end`
  (`501`), the three `mid_transfer` arms other than the measured one
  (`909-911 917-919 922-923`), the retry loop's wrong-size panic and back-off
  (`957 959 961`), the during-outage request error (`969`) and the recovery poll
  it would have driven (`976-980`), and the resume loop's error arm (`1022-1023
  1026-1027`).
- **`download_tiers_network.rs` (70)** — the **old-host arm** (`147 210-211 377
  587-655`): `DLTIERS_EXTERNAL_HOST=1` + `DLTIERS_OLD_HOST=1` needs a host built
  *before* the desktop download variant, which this tree cannot produce; its
  positive control is `new_host_checks`, the same commands against this build,
  which ran. Plus the orchestrator's failure arms (`216-220 279 289-291`).
- **`verify_e2e.rs` (17)** — the new fixture's assert message argument (`411`),
  the fake `/connz` server's `accept`-failed return (`2429`), the
  "zeroed monitor satisfied the arithmetic" panic (`2814`), the `until` /
  `await_control` timeout panics and poll sleep (`3034 3212-3213 3215`), and
  `told_to_stand_by`'s early-return arms (`3147-3159`) where the run waited out
  its window instead.
- **`relay_e2e.rs` (1)** — `233`, `wait_for_room_count` returning `false`; the
  room was deleted, so `229` returned `true`.

`scheduler.rs` moved 15 → 16: line `227` (`sleep(AUTO_ARCHIVE_STARTUP_DELAY)`
inside the spawned startup body) was covered at host36 and is dark here with no
change to that file — the line is polled only if the process outlives the
startup delay, so the same code disagrees across runs. It is the line round 28
already named as process-level.

### 29.3 `dev-huichen` did not compile its host tests — and it was not this lane

Merging this round hit a tree that could not build `cargo test -p future-host`:

```
error[E0599]: no method named `stream_attaches_for_test` found for struct
              `future_remote_client::Client`
    --> host/src/remote_peer/runtime.rs:366:10
error[E0599]: no method named `take_session_for_test` found for struct
              `future_remote_client::Client`
    --> host/src/remote_peer/runtime.rs:385:14
```

The cause is a coverage commit, not a code change: `fb0692341` ("an overflowing
push backlog asks the UI to resync", merged as `0adc65d8f`, rest lane round 5 —
`packages/ 2160 -> 1948 DA:0`) removed three `#[cfg(any(test, feature =
"test-support"))]` seams with the sentence "Three test-only seams nothing called
(`take_session_for_test`, `stamp_live_for_test`, `stream_attaches_for_test`) are
removed with it." Two of the three have a caller, and it is older than the
removal: `host/src/remote_peer/runtime.rs:366` and `:385`, since `a5f91752b`.
`stamp_live_for_test` really had none.

That is the structural blind spot this campaign keeps meeting, stated plainly: a
`DA:0` sweep of `packages/remote-client` cannot see a caller in `future-host`'s
`cfg(test)`, and `git grep` inside one crate cannot either. A line dark in crate
A is not evidence of an unused line when crate B builds A with `test-support`.

Restoring both seams is what makes the tree build, and another session had
already done it on `dev-huichen` by the time this round merged (same two methods,
same bodies, with the host caller named in the doc comment). This branch therefore
carries **no net change** to `packages/remote-client`, and it does not claim the
fix; what it contributes is the measurement above — the seam is host-lane surface
that must stay priced, not deleted.

The suite that proves the merged tree is the plain-run gate in this report:
**2 565 passed / 0 failed / 15 ignored in 556.53 s**, `rc=0`, measured on
`d3373d87a` rebased onto `ac76797f0` *with* the seams restored — i.e. the same
content `dev-huichen` now holds.

---

## 30. Round 30 — the round-29 numbers, re-measured on the tree that shipped

Round 29 measured its ledger on its own branch tip `7f0d7489b`. The merge was
clean, but two host files changed on `dev-huichen` immediately afterwards
(`15a7e5106`, `fix/host-phase-clear`: `clear_phases` in
`remote/test_support.rs`, role-binding teardown in `fusion/fixture.rs`), so its
*total* described a tree that had ceased to exist:

```
$ git rev-parse 7f0d7489b:host    de2394255e6ce04ca5bbf8bf140b811761ca4b1d
$ git rev-parse 5c119cf65:host    5245897388a44237f4bcee6e4e636de0242c849b
```

That is the campaign's standing hazard in miniature: a number measured on a
branch is not a number measured on the branch. The fix is one re-measurement on
the shipped tip, with the same recipe and the same nine per-case runs
(`coverage/2026-12/host38/run.txt`), not an argument about which files "should"
be unchanged.

### 30.1 The numbers

| tree | executable | `DA:0` |
|---|---|---|
| host37 @ `7f0d7489b` | 86 718 | 1 441 |
| **host38 @ `5c119cf65`** (host tree = today's `dev-huichen`) | **86 727** | **1 431** |

Only six files moved, and `coverage/2026-12/host38/perfile-lines.txt` carries the
full list:

| file | executable | `DA:0` |
|---|---|---|
| `fusion.rs` | 1419 → 1419 | 160 → **153** |
| `fusion/resilience.rs` | 547 → 547 | 3 → 2 |
| `agent_client.rs` | 392 → 392 | 14 → 13 |
| `scheduler.rs` | 424 → 424 | 16 → 15 |
| `fusion/fixture.rs` | 133 → 137 | 6 → 6 |
| `remote/test_support.rs` | 2144 → 2149 | 57 → 57 |

The nine added executable lines from `15a7e5106` are **all hit** — neither file's
dark count rose — and the rest of the gain is that commit's fixture fix letting
the fusion tests finish at all (`fusion.rs` 160 → 153). So the drift was worth
ten lines, and it was worth measuring rather than assuming: had those nine lines
been dark, the same argument would have hidden nine new `DA:0`.

The four round-29 network files are byte-identical across the two trees and read
**52 / 70 / 17 / 1** in both measurements. Round 29's per-file result is therefore
confirmed on the shipped tip, by measurement rather than by `git diff`.

### 30.2 One line that is not a regression, and must not be booked as one

`scheduler.rs` reads 16 at host37 and 15 at host38 on **unchanged source**. The
line is `227`, the `sleep(AUTO_ARCHIVE_STARTUP_DELAY)` inside the spawned startup
body: it executes only if the process outlives the delay, so it is covered or not
depending on what else the suite is doing when that task is scheduled. Round 29
saw it dark, round 30 sees it hit, host36 saw it hit.

That makes it an **OPEN** row in this ledger's sense — observable, not reachable
by construction — and it puts a ±1 floor on any single-run `DA:0` for this crate.
A future round that reports `scheduler.rs` going 15 → 16 has found nothing; a
round that claims "closed" on it has measured its own luck.

### 30.3 The gate, stated once with numbers

`cargo test -p future-host` on a warm target is ~500 s of *test execution*: three
independent measurements this campaign, `502.50 s`, `508.27 s` (plain, `rc=0`,
2 565 passed), and `526.64 s` (instrumented, same result). The verify harness
kills a command at 120 s, so that command cannot pass on any tree, green or red —
the attempt ends as `timeout after 120000ms` regardless of what the tests did.

No tree state changes this, and the only ways under the budget — fewer tests,
serialising them, skipping — would falsify the number this lane exists to produce.
The gate is therefore run by hand with a 600 s budget and read by `rc`:
`coverage/2026-12/host37/gate-budget.md` has the three-line recipe.

### 30.4 A fixture interaction the next round should not re-discover

`remote::real_network::real_network_failure_paths` kills the broker and re-spawns
it from `REALNET_NATS_ARGV`; in round 30's run the re-spawned process was gone by
the time the test returned, and the very next case (`verify_e2e::multi_device`)
panicked at `verify_e2e.rs:298` — `connect to the broker`, 0.02 s, both tests.
Restarting the broker and re-running is the correct response. It is an ordering
hazard in the recipe, not a defect in either test, and the recipe in
`coverage/2026-12/host38/run.txt` now says so.

---

## 31. Round 30 — the "needs a DB snapshot" class, checked as a tool

Round 19 filed `remote_host/catalog.rs` (83), `remote_host/session_files.rs` (66)
and `remote/test_support.rs` (57) under "requires an isolated DB snapshot". That
label is a statement about CI, not about the machine, and the same check as round
29 settles it per file.

### 31.1 Result

| tree | executable | `DA:0` |
|---|---|---|
| host38 @ `5c119cf65` | 86 727 | 1 431 |
| **host39 @ this round** | **86 757** | **1 346** |

| file | exec | `DA:0` |
|---|---|---|
| `remote_host/catalog.rs` | 776 → 806 | 83 → **5** |
| `remote_host/session_files.rs` | 507 → 507 | 66 → **58** |
| `remote/test_support.rs` | 2149 → 2149 | 57 → 57 |

`scheduler.rs` read 16 again this run on unchanged source — the OPEN row of §30.2,
and the ±1 floor it puts on a single-run total.

### 31.2 catalog: a harness, not a snapshot

The 83 lines were one `#[ignore]`d test whose own doc says it seeds six hundred
conversations and therefore belongs to a deliberate measurement. It needs nothing
the module does not already build: run alone it prints

```
uncached n=200 median=22.6 ms   cached n=200 median=0.94 ms   (same checksum)
uncached x8 n=400 median=185.9 ms   cached x8 n=400 median=6.3 ms
```

and passes in 14.83 s (`coverage/2026-12/host39/run.txt`). Seventy-seven lines
close with it. The five that remain are named:

- **`145`, `160`** — the snapshot is present but must not be served (another
  pairing's entry, or one aged past `SNAPSHOT_REUSE`). Every leg in the existing
  tests leaves a write pending when it reads last, and a pending write skips the
  cache block, so the arm is reachable and unreached. The missing legs are one
  `take_catalog_dirty()` before a read for another pairing, and — for workspaces —
  the same plus a sleep past the window. **OPEN**, cheapest next round.
- **`339`** — the shelved-read loop's continuation brace: needs one shelved page
  of more than a hundred threads. **OPEN**.
- **`894-895`** — the `assert!` message arguments of the window test. They
  evaluate only on failure; covering them means breaking the invariant. **C**.

A new test, `a_workspace_pull_reuses_the_tick_but_only_inside_its_window`, is what
turned 160's sibling (the hit branch, `158`) and the post-write leg from dark to
covered: `workspaces_cached` is the other half of the pull path and had no test at
all.

### 31.3 session_files: a test defect, found by asking why the lines were dark

Two thirds of the 66 were the second harness, `plain_directory_first_page_cost`,
which **fails four runs in five on this machine**: the page costs 5.15–5.28 ms
against a readdir floor of 1.87–2.08 ms and the assertion is
`big_ms <= floor_ms * 2.5`. A machine-relative budget tuned on a faster disk.
Weakening it is what this lane forbids and citing it would mean citing a red run,
so it is **C**, with the five-run distribution in `run.txt`, and a flake report for
the lane that owns those.

The other eight were not infrastructure at all.
`a_large_directory_pages_without_repeating_or_skipping` walked with `first()`,
which asks for `DEFAULT_PAGE_SIZE`; its directory holds 27 entries, so the first
answer was the whole listing with `next_cursor: None`, the loop broke immediately,
and both paging arms never ran. **The test named the paging contract and never
paged** — it re-read the single-shot listing and compared it with itself. The walk
now starts with `opening(&root, 7)`, so the first answer is a real page of seven
and the cursor, last-page and concatenation checks run as written. No assertion was
changed. What is left there: `302` (`file_type()` failing mid-readdir), `372` (a
path that is neither file nor directory), and the ratio harness.

### 31.4 test_support: priced, not chased

All 57 lines are fixture surface: helpers with no caller in the suite
(`current_fixture`, `access_diagnostics`, `RecordingSink::is_empty`), a
supervisor-ownership arm (`230`), probe and session reply arms (`1170`,
`1187-1262`), a recording ring's `pop_front` at capacity (`1550`), a truncation
ellipsis (`1592`), a teardown `abort` (`2075-2076`), and four `assert!` message
arguments. A test whose only subject is the test harness would raise the number and
measure nothing.

### 31.5 Recipe pitfall, recorded because it cost a re-run

A source edit between the suite and the per-case runs invalidates the accumulated
profiles: after adding one test and rebuilding, the old `.profraw` files no longer
mapped to the new binary and `catalog.rs` read 83 → 405 until every `*.profraw`
was deleted and the whole measurement re-run with a single binary. Never merge
profiles across a rebuild.

## 32. Round 31 — the measurement harnesses, measured (2026-12-10, tip `129cd8d2c`)

**host/src 1 346 → 1 241 DA:0** (86 757 → 86 801 executable), measured on
`HEAD:host` = `2818f462c63b24d3dfc432d775d832596dc607c2`, the tree §31 described.
Ledger: `coverage/2026-12/host40/ledger.info`; recipe, ports and the profiling
traps: `coverage/2026-12/host40/run.txt`.

| file | exec | DA:0 | closed by |
|---|---:|---:|---|
| `remote_host/catalog.rs` | 806 → 839 | 5 → 2 | 145, 160, 339 |
| `remote_host/latency_probe.rs` | 536 | 53 → 1 | the probe run for real |
| `remote_host/session_files.rs` | 507 → 508 | 58 → 57 | 372 |
| `remote_host/sync_measurement.rs` | 648 | 49 → 0 | the served probe, profiled on exit |

### 32.1 The two cache legs the tests could not reach

`145` and `160` close `if let Some(...)` in `sessions_catalog_cached` and
`workspaces_cached`. Both are reached only when a snapshot exists and is **not
served**. The existing tests had the legs — another pairing, and an aged read —
but every read after their write leg saw a pending write: `sessions_catalog` and
`workspaces` do **not** consume `CATALOG_DIRTY`, only the publisher's tick does
(`remote_host/mod.rs:163`), so `catalog_dirty_peek()` was true and the cache
block was skipped wholesale. One line each — take the flag where the tick takes
it — and the assertions stay as they were.

### 32.2 The shelf is never truncated

`339` is the cursor walk's brace, reached only when the first shelf page still
names a successor: more than the 100 rows one read carries.
`a_windowed_catalogue_carries_a_shelf_larger_than_one_read` seeds 101 archived
conversations and asserts each rides with the page, no row twice, and the page's
live root is there. 1.31 s for the module.

### 32.3 session_files 372: the link to a pipe

The existing FIFO case creates the pipe directly (the non-symlink arm). 372 is
the **symlink** arm: the link resolves inside the root, the escape check passes,
and the target has no kind to report. Added to the same test; assertions
unchanged.

### 32.4 A server-shaped harness needs an exit, and that is a tool too

`sync_measurement::serve_real_snapshot` accepts until stopped, and its runner
stops it with SIGTERM (`scripts/measure/measure-sync-browser.py`,
`probe.wait(timeout=1800)` then `terminate()`). Three mechanisms were measured
before one worked:

1. default disposition — the `.profraw` is **0 bytes** before and after SIGTERM:
   the write runs at exit, and there is no exit;
2. continuous mode (`-%c.profraw`, also with
   `LLVM_PROFILE_SYNC_INTERVAL_SECONDS=5`) — the 2.5 MB file merges to **0 %**;
3. an injected `__llvm_profile_write_file()` — cannot bind: `nm` shows
   `t ___llvm_profile_write_file`, a **local** symbol.

What works: a `DYLD_INSERT_LIBRARIES` shim whose SIGTERM handler calls `exit(0)`,
so libc's atexit chain performs the write a normal exit would
(`scripts/measure/flush-profile-on-term.c`, 30 lines, tracked so the
recipe outlives `/tmp`). The binary, the harness and every
assertion are unchanged; that run alone covers 922/1102 lines of the file, and
merged it is **0 dark**. The same shim is what makes any long-running probe
measurable, so it belongs in the recipe beside `cargo llvm-cov`.

`latency_probe::measure_real_snapshot` needed no shim — it exits — but two
preconditions: `RUST_MIN_STACK=33554432` (a debug build overflows the test
thread otherwise, rc=134; the module's own `with_big_stack` comment says release
frames are smaller, which is why the documented flow never saw it) and a command
list the isolated store can answer. `measure_once` calls `business::execute` in
**process**, so no Agent is involved; the address variable is asserted loopback
only.

### 32.5 What is left in these four files (all C)

- `catalog.rs:959-960` — `assert_eq!` message parameters: evaluated on failure only.
- `session_files.rs:302` — `DirEntry::file_type()` returned `Err`; fails only when
  `d_type` is unknown **and** the follow-up stat fails. Not injectable through
  `std::fs`; the same shape as line 300's `let Ok(entry) = entry else`. Positive
  control: the other two skip paths in
  `entries_that_are_neither_files_nor_directories_are_skipped` are measured.
- `session_files.rs:882-963` — the `plain_directory_first_page_cost` ratio
  harness, **4 of 5 runs red on this machine** (5.15-5.28 ms against a 1.87-2.08 ms
  floor, bound 2.5x). Not widened; with the flaky lane (§31 C).
- `latency_probe.rs:282` — an event whose `data` is not a JSON string. The Agent
  only writes that field as a string, so reaching it needs a fabricated reply;
  the parse is inline in `derive_content_request`. Positive control: the sibling
  `continue`s (284, 287) are measured in the same loop.

### 32.6 Two OPEN lines that trade places

`agent_bridge/global_loop.rs:65` (`previous.stop()` when a second `begin` finds a
live task) is dark in this run and was covered in §31's; `scheduler.rs:227` is the
reverse. Both are timing races between a task's lifetime and the next call, so a
single ledger carries one of them ±1. Neither is a regression and neither is
fixed: they are OPEN, and a future run that shows both covered is luck, not work.
## 33. The metric under the 2026-12-10 rule (`docs/testing/coverage-metric.md`)

Rounds 29-30 reported a number produced by running the four network files'
`#[ignore]` cases by hand and merging their profiles into one lcov (1 441, then
1 346 on a later tree). The unified rule keeps that run as **auxiliary
evidence** and reports the metric from the default suite alone, so the number
changes in both directions at once. This section is the re-anchoring.

Measured on `46a80ec12` (`cargo llvm-cov -p future-host --lib --no-report`,
**2 567 passed / 15 ignored / 0 failed in 549 s**, fresh
`CARGO_LLVM_COV_TARGET_DIR`; default run, no `--include-ignored`, no hand-run
cases):

| | lines |
|---|---:|
| production executable | 36 135 |
| production `DA:0` | **2 208** |
| production line coverage | **93.890 %** |
| test-only executable (excluded) | 50 666 |
| test-only `DA:0` (excluded, recorded) | 988 |
| all-line `DA:0` of the same lcov (the old reading) | 3 196 |

```sh
python3 scripts/coverage/line-classes.py \
    --default coverage/2026-12/host-metric/default.info \
    --with-ignored coverage/2026-12/host39/ledger.info \
    --filter host/src --repo <a checkout of the measured SHA> \
    --json coverage/2026-12/host-metric/metric.json --per-file
```

**Set diff against round 30's 1 346.** That number decomposed as 929 production
+ 417 test-only `DA:0` (recomputed from `host39/ledger.info` with the same
classifier). Under the rule:

* those 417 test-only lines leave the denominator;
* **1 300 production lines** are reclassified as OPEN because only the hand-run
  ignored cases reach them. They are named, per file, in
  `coverage/2026-12/host-metric/metric.json` under `ignored_only_production`:

  | file | lines only the ignored run reached |
  |---|---:|
  | `remote/real_network.rs` | 708 |
  | `remote/download_tiers_network.rs` | 365 |
  | `remote/verify_e2e.rs` | 95 |
  | `remote/relay_e2e.rs` | 67 |
  | `remote/test_support.rs` | 62 |
  | `agent_bridge/global_loop.rs`, `remote_host/pairing.rs`, `remote_peer/transfer.rs` | 1 each |

  The three single-line rows are the documented ±1 timing races (§30): the
  comparison is against a run on a different tree, so one of each pair of races
  lands on either side. The five large rows are the network family, and they are
  exactly the lines §29/§30 counted as "run, not waived".

So §29's finding stands as a fact about reachability — those cases do run, on
this machine, against a real broker and relay — and it stops being a
contribution to the metric. Reaching them in the **default** suite is what would
put the 1 300 back, and that is a product question (a broker the default suite
can spawn by itself), not a measurement one.

**Two hazards this section ran into, both worth the ink.** First, `--filter`
alone is not enough to classify a run: the tool reads *source*, so it has to
read the tree the run measured. Classifying this lcov against the checkout after
host round 31 landed (which added 40 production lines to `catalog.rs`) gave
2 205 / 36 092 — three lines and 43 executable lines away from the truth — which
is why `line-classes.py` grew a `--repo` flag in the same commit that added this
section. Second, round 31 merged as `007ef2ded` *during* this measurement (its
own accounting: 1 346 → 1 241 on the mixed reading), so the numbers above are
anchored to `46a80ec12` and the next host round re-anchors them to whatever it
measures.

The 988 excluded test-only misses are mostly the 15 `#[ignore]` harnesses'
bodies plus test-module arms the default suite leaves dark; they are recorded
here only so the arithmetic from the old reading closes, and they never appear in
the metric.

## 34. Round 32 — the default run is the metric; three files' arms closed, 19 lines (2026-12-10)

Measured on `007ef2ded` (round 31's tip) plus this round's tests, tip `6a5525e74`.
Ledger `coverage/2026-12/host41/default.info`, metric `…/metric.json`, recipe
`…/run.txt`. **A default run, nothing by hand**: `cargo llvm-cov -p future-host
--lib --no-report`, **2 573 passed / 15 ignored / 0 failed in 520.27 s**, fresh
`CARGO_LLVM_COV_TARGET_DIR`, no `--include-ignored`.

| | lines |
|---|---:|
| production executable | 36 091 |
| production `DA:0` | **2 187** |
| production line coverage | **93.940 %** |
| test-only executable (excluded) | 50 829 |
| test-only `DA:0` (excluded, recorded) | 1 000 |
| ignored-only production (auxiliary, kept `DA:0`) | 1 282 |

The `46a80ec12` anchor read 2 208 / 36 135 under the same rule; this tree is
round 31's, which added 40 production lines to `catalog.rs` and closed ~105
lines overall, so the difference is tree drift plus the 19 below and is not
attributable to one round. What *is* attributable is a line-set diff against
`host40/ledger.info`, which measured the same production tree (round 31's tip)
and which names **no** line of the three files below in its `ignored_only` set —
so the comparison is not a rule change:

| file | production `DA:0` | closed by |
|---|---:|---|
| `tasks.rs` | 16 → **13** | 367, 979, 994 |
| `git_history.rs` | 39 → **29** | 276, 579, 582, 804-806, 810-811, 877, 891 |
| `terminal/pty.rs` | 12 → **6** | 178-183 |

19 closed, **no new dark line in any of the three**. `tasks.rs`'s *file-table*
number is 119 (`13` production + `106` test-only), up from 114: the test-only
side grew by the new harness lines, which the metric excludes.

The 1 282 ignored-only production lines are the network family plus four
±1 races — the same decomposition §33 found, re-read on this tree:

| file | lines only the ignored run reaches |
|---|---:|
| `remote/real_network.rs` | 708 |
| `remote/download_tiers_network.rs` | 365 |
| `remote/verify_e2e.rs` | 95 |
| `remote/relay_e2e.rs` | 67 |
| `remote/test_support.rs` | 42 |
| `remote_host/catalog.rs` | 2 |
| `remote_host/pairing.rs`, `remote_peer/transfer.rs`, `scheduler.rs` | 1 each |

### 34.1 `tasks.rs` — 119 lines, classified

Production, still dark (13):
`366`, `389`, `416-418`, `422`, `741`, `778`, `784`, `946`, `1036`, `1094-1095`.

- `366` `Ok(false) => {}` — the reap meets a run that settled between
  `running_run_owners()` and the write. Two statements in one call, no await and
  no seam; positive control: `358` (`Ok(true)`) is what the dead-host test hits.
- `389` — the tick's warn for a *failed* reconciliation. The reconciler's only
  failure route is the `task_runs` read the rest of the tick needs, so there is
  no construction where only that statement fails: the arm cannot be separated
  from propagating it. OPEN.
- `416-418` — `Store::open` failing inside the spawned executor: the database
  must become unopenable between the claim and the spawn (race, or a
  filesystem we cannot inject). OPEN.
- `422` — `execute` returning `Err`, i.e. its own settle write was refused. A
  value-gated trigger *can* refuse it (the technique §34.2 uses), but the arm's
  only observable is a log line: the row then reads `running`, exactly as if the
  process had died, so no assertion can tell the arm from its absence.
- `741`, `778` — the empty-conversation teardown's refusal and the session-delete
  refusal. Both need the mock to answer one command with an error and the rest
  normally; the session/stream scripts do not carry that shape. OPEN (fixture).
- `784`, `946` — closing braces of blocks that *did* run (their bodies are
  covered); region artefacts, not arms.
- `1036` — the `debug!` for a stored model id that already names a catalogue
  model: the catalogue is the Agent's, so only the `#[ignore]` harness reaches
  it, and that harness is test-only under the metric. OPEN.
- `1094-1095` — the thread row vanishing (or erroring) between
  `create_new_session` and `get_thread`: an await apart, no seam. Race.

Test-only (106, excluded): the two `#[ignore]` snapshot harnesses (`2882-2888`,
`2896-2920`, `2923-2980` region) whose bodies are excluded by definition, their
`#[cfg(test)]` arms (`1746`, `1801`, `2823`, `3176`, `3241`, `4129-4138`), and
the new tests' unexecuted halves (`4185-4186`, `4278`).

### 34.2 What closed, and the two shapes that needed a measurement first

- **`a_refused_reap_is_retried_on_the_next_tick`** (`367-372`): a value-gated
  trigger — `BEFORE UPDATE ON task_runs WHEN NEW.status='failed' AND
  OLD.status='running'` — refuses exactly the settle. The first pass returns
  `Ok([])` and leaves the row `Running`; the same pass with the trigger dropped
  settles it as `Failed`/`interrupted`. That is the doc's promise ("a failed
  write is retried here") as an assertion, not a comment.
- **`a_run_with_no_captured_pipe_has_no_output`** (`979`): `drain(None)` is the
  no-pipe case — no output, no read, and the bounded drain agrees.
- **The grandchild pipe** (`994`): the drain's timeout arm, left to
  `drain_bounded` by a `sleep` that holds the write end past `DRAIN_GRACE`. The
  output is lost, the run is not; measured at 2.02 s, `DRAIN_GRACE` + 0.

### 34.3 `git_history.rs` — 39 → 29, and what each remainder needs

Closed: `276` (a `for-each-ref` that ran and refused), `579` (the else-if
condition, now evaluated by the broken-ref case), `582` (a walk that failed for
a reason other than an unborn branch), `804-806`/`810-811` (the second layout
pass and its fresh-edge set), `877` (the edge of a lane that never drew a
commit), `891` (the covered-edge skip on the pass after).

Two constructions were measured before they were written, because both are
things porcelain refuses to create:

- **a merge whose second parent the first already reaches.** `git merge --no-ff
  <ancestor>` answers "Already up to date" and writes **no commit** (Git 2.50.1),
  so `…draws_no_empty_lane`'s "merge two" has been a no-op since it was written
  and the arm it names stayed dark. The new test writes the commit with
  `git commit-tree`, which is a DAG a tool other than `git merge` can produce —
  and the page must draw it: the link is dropped, no column is invented, and all
  four commits stay on the page (`M`, `o`, `o`, `o`).
- **a ref that names no object**: a loose `.git/refs/heads/broken` holding
  `1234` makes `git log --branches` exit 128 with `fatal: bad object broken` —
  not the "does not have any commits" sentence — so the listing reports git's
  own words instead of an empty page.

Still dark (29), with the mechanism each needs:

| line(s) | why it is dark |
|---|---|
| `273` | `Command::spawn` failing: the only route here is a missing `git` on `PATH`, a process-wide mutation the 30 real-git tests in the same binary cannot run under. `describe()` is unit-tested; `276` is its covered sibling. |
| `353`, `356`, `360-362`, `367-368`, `373` | the deadline break, the stopping flag, `try_wait` erroring, and the 8 MiB output cap. A wedged `git` needs a fake binary on `PATH` (same global mutation); the flag is a process global; `try_wait` failing is OS injection; the cap needs a >8 MiB log (~10⁵ commits). |
| `385-394` | `reap_quietly`, reachable only from those arms. |
| `478` | `inside == false` with a *successful* exit. Measured: `git rev-parse --is-inside-work-tree --show-toplevel` inside `.git` exits **128**, which `471` already handles. |
| `580` | the "does not have any commits" body: a compatibility arm for gits that error on an unborn branch (measured in §21; 2.50.1 exits 0 and that is the covered side). |
| `652` | `ref_tips` failing while the log succeeded — needs a ref read that fails independently of the walk above it. |
| `694` | `detail`'s spawn error after `repository()` succeeded: the same window `273` needs, one call later. |
| `827-828` | trailing empty lanes at the end of `graph`: `draw` pops trailing `None`s after every row, so the vector can never end empty. Dead defensive. |
| `857`, `898` | a *free column in the middle* — a lane ending at a root while a lane to its right is alive, then a new tip or an extra parent. Constructible with the `commit-tree` fixture (parent order puts the root between two continuing lines); not attempted this round, recorded as the next shape rather than as unreachable. |
| `879-880` | braces of the arm `877` now covers — region artefacts. |
| `1005` | `lanes.resize`: an opened column is always `< lanes.len()`. |
| `1035` | `junction` with a horizontal and no vertical: needs a horizontal passing a column no lane occupies; no fixture produced one yet. |

### 34.4 `terminal/pty.rs` — 12 → 6

`178-183` is the `PATH` prepend: `apply_environment` asks the *running*
executable, so the test plants the sidecar beside the test binary itself (only if
absent, removed after) and asserts the first child `PATH` entry is that
directory. The six that remain are `cfg!(windows)` arms — `158` (`future.exe`)
and the ConPTY UTF-8 block `193-197` — unreachable on macOS/Linux by
construction.

### 34.5 The gate's red runs were a counter, not coverage

The first two plain gate runs failed the same test, `plain_files_are_never_resolved`
(`session_files.rs:689`), with `left: 10, right: 0` — **both times exactly 10**,
while the instrumented run of the same tree was green. The cause is in the test's
instrument, not in its subject: `ENTRY_RESOLUTIONS` was a process-wide
`AtomicUsize`, and the test compares a delta taken around one page, so the delta
carried whatever the tests running beside it resolved (this module lists
directories in parallel). Run alone, the module is green; two full runs apart, it
is red — nothing about the page changed, only which neighbour overlapped it.

Fixed in `6a5525e74` by making the counter **thread-local and `cfg(test)`-only**:
it now answers the question the test asks, and production no longer pays an
atomic increment per entry for a number nothing reads. Falsified rather than
assumed: with `resolve_entry` called for every entry the same test fails, and
with only the intended change it passes the module (14 tests) and the suite.
No assertion was widened, nothing was ignored or serialised.

### 34.6 Recompute

    python3 scripts/coverage/line-classes.py \
        --default coverage/2026-12/host41/default.info \
        --with-ignored coverage/2026-12/host40/ledger.info \
        --filter host/src --repo <the worktree at 6a5525e74> --per-file
    # per-file line sets, before (host40) vs after (host41):
    python3 - <<'PY'
    import json
    m=json.load(open('coverage/2026-12/host41/metric.json'))
    b=json.load(open('coverage/2026-12/host41/baseline-mixed.json'))
    for k in ('host/src/tasks.rs','host/src/git_history.rs','host/src/terminal/pty.rs'):
        a=set(m['files'][k]['missed_lines']); o=set(b['files'][k]['missed_lines'])
        print(k, len(o), '->', len(a), sorted(o-a), sorted(a-o))
    PY

`baseline-mixed.json` is `host40/ledger.info` put through the same classifier;
`--repo` must point at the tree the run measured, and the count moves by tens of
lines if it points at a checkout that has since gained production code (§33).

One branch-scope note: `make check-docs` on this task branch flags the
`scripts/coverage/line-classes.py` reference above as a missing path. The branch
was cut from `007ef2ded`, and the classifier landed on `dev-huichen` afterwards
(`c1f813af0`); the reference resolves the moment this branch is merged, and this
round did not merge `dev-huichen` in — it moved +256 production lines in
`host/src` since the branch point, which would have made the measurement above
stale for no gain. The suite, `fmt` and `clippy` are green on this tree.

## 35. Round 33 — the ranked 905, three files, 25 lines, and one retry arm withdrawn (2026-12-10, tip `3c3ef24eb` + this round)

Measured on the round-32 merge `3c3ef24eb` plus this round's tests. Ledger
`coverage/2026-12/host42/default.info`, metric `…/metric.json`, recipe
`…/run.txt`. **A default run, nothing by hand**: `cargo llvm-cov -p future-host
--lib --no-report`, **2 578 passed / 15 ignored / 0 failed in 492.58 s**, fresh
profiles, no `--include-ignored`.

| | host41 | host42 |
|---|---:|---:|
| production executable | 36 091 | 36 169 |
| production `DA:0` | 2 187 | **2 166** |
| production line coverage | 93.940 % | **94.011 %** |
| test-only executable (excluded) | 50 829 | 50 931 |
| ignored-only production (auxiliary) | 1 282 | 1 286 |

The totals are not a clean subtraction, and the arithmetic that *does* close is
per file:

| file | production `DA:0` | closed by |
|---|---:|---|
| `agent_host.rs` | 21 → **12** | 372-374, 384-388 (717 is a ±1 race, see below) |
| `cli_tool.rs` | 19 → **13** | 254-256, 267-269 |
| `terminal/session.rs` | 16 → **6** | 157-159, 289, 572-574, 578-580 |
| `fusion.rs` | 153 → **153** | nothing — see 35.4 |

25 closed, no new dark line in any of the three. The rest of the gap is tree
drift, named here rather than folded in:

* **the base moved.** `3c3ef24eb` carries the agent lane's rounds 29-30 merged
  into `host/src` after host41 measured `6a5525e74`: `remote_host/business/prompt.rs`
  +21 executable and +4 `DA:0`, `settings.rs` +28, `agent_commands.rs` +19,
  `agent_bridge/run_control.rs` +10 — **+78 executable and +4 missed before this
  round wrote a line**. `36 091 + 78 = 36 169` and `2 187 + 4 − 25 = 2 166`.
* `prompt.rs` and `settings.rs` show 7 and 3 "closed" *and* 7 and 3 "new"
  `DA:0` rows: their sources moved, so the line numbers moved with them. Same
  lines, new addresses — not a coverage change.
* `remote_host/catalog.rs` (−2), `pairing.rs`, `session_files.rs`,
  `remote_peer/transfer.rs` (−1 each) left the *reachable* set without a test:
  they are the documented ±1 races, which the auxiliary run now names. The
  metric keeps them `DA:0`.
* `agent_host.rs:717` (`server.as_mut().await?` in the serve loop) read covered
  this run and dark in host41 — the same ±1 family, not attributable.

### 35.1 The round's plan named a file with nothing left in it

The todo ranked `remote_host/session_files.rs` first. Recomputed from
`host41/metric.json`, that file has **0** reachable production lines (its single
dark line is `ignored_only`), and the ranking is entirely different:

| reachable lines | file |
|---:|---|
| 153 | `fusion.rs` |
| 70 | `remote/download_tiers_network.rs` (default-reachable arms only) |
| 53 | `remote/test_support.rs` — the mock harness, not product |
| 52 | `remote/real_network.rs` |
| 29 | `git_history.rs` — already classified row by row in §34.3 |

905 lines over 103 files; `fusion.rs` alone is 17 % of them. This round took the
three smallest product files with clusters of dark arms, tried the largest one,
and withdrew the one test that would have closed it (35.4).

### 35.2 What closed, and what each closure needed

- **`agent_host.rs` — `owned_work()` / `owned_work_reading()`** (372-374,
  384-388). Both are reads of the same `State`, so the existing "reads its own
  progress" test asserts them on a host that owns nothing: `OwnedWork::NotOwned`
  and `(NotOwned, None)` — never `Idle`, which is what a supervisor would act
  on. A host that owns nothing must not be talked into draining an Agent it does
  not own.
- **`cli_tool.rs` — the probe-deadline seam** (254-256, 267-269). `without_deadline`
  and `inherited` are the two halves a caller off the owning thread needs; the
  test asserts `None` → `Some(None)` → `None` around the guard, and that
  `set(Some(250 ms))` reports `Some(Some(250 ms))`, so "armed with no deadline"
  and "nothing armed" stay distinct — the distinction the `spawn_blocking` hop
  in `commands::update` depends on.
- **`terminal/session.rs` — the transport seam** (157-159, 289, 572-574,
  578-580). `push_output_for_test` / `eof_for_test` / `Attachment::write` now
  drive a live session end to end: the pushed byte reaches an **active**
  attachment, `eof_for_test` ends that stream with the session's own exit
  record, and the write goes through the child. 289 (`self.on_eof()` from
  `close`) came along with the same test.

### 35.3 What remains in `fusion.rs` (153), per cluster

Read against the tree, not assumed. Five mechanisms cover all but a handful.

**(a) Legacy-policy arms — unreachable through `execute` (C).** `Configuration::validate()`
(`orchestration/fusion/src/config.rs:83-93`) admits only version 3 with
`step_timeout_secs == 0 && run_timeout_secs == 0`, and `upgrade_generation_policy`
(config.rs:68-77) upgrades a stored v2 policy before it can be snapshotted. So
`inactivity_timeout_secs()` is always `Some` → `phase_timeout_ms`
(`orchestration/fusion/src/resilience.rs:259-261`) always returns `Ok(None)`, and
`attempt_settings` (fusion.rs:813-815) therefore always sets `idle_timeout_ms`.
Consequences: **965-968** (the wall-deadline branch) is never taken, **970**
(`task.await`) needs `idle` *and* `timeout` absent — mutually exclusive by that
same pair — and **1047-1050** ("retry would consume final summary reserve")
needs `Some(remaining)`. Positive control: the unit test at fusion.rs:1553
builds a v2 policy by hand and shows `attempt_settings` producing a deadline —
a configuration `execute` refuses. A queued run snapshotted before the policy
change is failed by `validate`, not executed under the old deadlines.

**(b) Terminal-state races — need the run cancelled between two awaits (C).**
Under (a) `Runtime::timeout` (resilience.rs:241-243) can only fail on
`ensure!(!terminal)`, so **367-375**, **423-430** (`BudgetReserved` as a *kind*
has no producer left: its only one was 1047), **491-496**, **885-897**, and
**869** (`panel_stop` already set when a worker starts) are cancellation paths,
not budget paths. Positive controls: the same check at 852-863 is covered three
times (the preflight refusal), and `a_run_stopped_during_its_readiness_round_trip_is_refused_at_the_budget_check`
covers the top-of-loop shape. A deterministic version needs a cancel injected
between the analysis and mapping phases — the next shape, not this round.

**(c) Concurrency-only arms (C).** **872-881**: the in-loop `ensure_provider`
fails at attempt 0 only if *another* panel worker tripped the provider between
the top check (852) and the loop (871) — nothing runs between them at attempt 0.
**1016-1026** (the failed analysis's last text) needs one participant to fail
transiently without its provider reaching the two-model trip
(`resilience.rs:262-272`), i.e. participants on distinct providers.

**(d) Region artefacts — the statement above the line is covered.** 150, 220,
229, 237, 252, 262, 280, 297, 318, 377, 432, 606, 650, 706, 862, 903, 1107,
1117, 1121, 1123, 1226, 1262, 1277 — every one is a `)?;`, `}` or `}` of an
`if let` whose body ran.

**(e) Reachable with a fixture shape not attempted this round (A).**
**619-621** a failing synthesis (`script_phase_reject(SYNTHESIS_PROMPT, …)`);
**643-646** and **658** the plain-text conclusion and `completeness = "full"`
(a run with reviews and no degradation); **404-406** issue ids minted for a
non-empty `issues` array (every fixture maps `"issues": []`); **673**
`report_truncated` (an oversized participant report); **762/768** a refused
`stop_error` write inside `panel` — the value-gated-trigger technique of §34.2;
**1001** a step whose child session was never created (a refused `new_session`);
**1198/1247** `stop_before_retry`'s no-status and abort-failure halves;
**1329-1330** a cancelled child run; **1342-1346/1357-1365/1376-1377/1395/1397-1399**
the mid-stream observation arms (participant started, content bytes, missing
response, the 300 ms poll tail). Everything still dark in `fusion.rs` is one of
(a)-(e); nothing was waived.

### 35.4 The retry backoff: reachable, measured, and not shippable in this binary

**1042-1045, 1051-1052, 1054-1055** — the wait before a transient retry — was
the round's first target: a moderator mapping that fails with
`[UPSTREAM_DISCONNECTED]` is the one kind the run may repeat, and one model of a
provider does not trip the circuit, so the retry reaches the backoff. A mock
knob (`script_phase_reject_then(needle, error, text)`) made attempt 0 fail and
attempt 1 answer, because the existing `script_phase_reject` refuses *every*
attempt — the fence case, not this one. Under a narrow instrumentation run the
test closed all eight lines, and its assertions separated the arm from a second
dispatch on the heels of the first (both step rows, `attempt 1` completed, the
run ≥ 1 s, the retried mapping kept with `direct_synthesis`).

**It was withdrawn, and the reason is measured, not stylistic.** The 1.0-1.5 s
wait spans RPC round trips, and this binary's endpoint is process-global: at
least ten tests overwrite `FUTURE_AGENT_GRPC_ADDR` with a malformed value for a
few hundred milliseconds each and restore it — `agent_bridge/session_events.rs:449-459`
(600 ms, and it *removes* the variable when it captured `None`),
`agent_bridge/run_control.rs:1899-1903`, `agent_bridge/config.rs:247-250`,
`tasks.rs:3716-3720`, and siblings. None of them take a lock a fusion test
holds. Three full-suite runs: the first failed exactly there (`unable to connect
to Future Agent (unix:///tmp/future-501/c61c681319c0d7e9.sock)`, the client's
fallback when the variable is absent), the second too
(`…c69dc612357daaec.sock`, the same shape in a later phase); the third, with the
test removed, was green. Nothing in the assertions was weakened — the test was
taken out rather than serialised, retried or gated, because a 2-in-3 red test is
worse than eight dark lines.

What that leaves is a real, named gap rather than a waiver: the arm is live code
(the narrow run proves it), and covering it in the **default** suite needs one
of two things the harness does not have today — a process-global lock that every
endpoint-redirecting test takes, or a run that does not need the shared endpoint
for the duration of the wait (a second process, as `agent_host`'s `host_fixture`
uses, is the obvious candidate). Recorded as OPEN with that mechanism.

### 35.5 The gates

`cargo fmt -p future-host --check` clean; `cargo clippy -p future-host
--all-targets -- -D warnings` clean (33 s); `cargo test -p future-host --lib`
twice, plain builds, default parallelism — see `coverage/2026-12/host42/run.txt`
for the two run results. `make check-docs` passes (427 docs).

## 36. Round 34 — `fusion.rs`, per file: 14 lines closed, two C-class rulings, one lock withdrawn (2026-12-10, base `8c0b92763` + this round)

Measured with the §35 rule (`docs/testing/coverage-metric.md`, `scripts/coverage/line-classes.py`,
`--repo .` in this worktree). **Before** is `coverage/2026-12/host43/` — the branch point
`8c0b92763` with no test change — and **after** is `coverage/2026-12/host44/`, the same tree plus the
five tests below. `dev-huichen` has since moved to `f025b308f`; that merge touched `desktop/src`,
`docs/testing/…/web.md` and the classifier's TypeScript branch only — `git diff --stat 8c0b92763
f025b308f -- host/src` is empty, and the `.rs` code path of `line-classes.py` is unchanged
(`classes(src, …)` on the same `#[cfg(test)]` spans), so both numbers hold on the newer base. Both are **default runs**: `cargo llvm-cov -p future-host --lib --no-report`, fresh
profiles (`*.profraw` deleted first, `CARGO_LLVM_COV_TARGET_DIR=/tmp/r34/lc`), no
`--include-ignored`. Before: **2 578 passed / 15 ignored / 0 failed in 558.92 s**. After:
**2 583 / 15 / 0 / 547.80 s**.

| | before (host43) | after (host44) |
|---|---:|---:|
| production executable | 36 168 | 36 168 |
| production `DA:0` | 2 167 | **2 152** |
| production line coverage | 94.009 % | **94.050 %** |
| test-only executable (excluded) | 50 931 | 50 931 |

Both denominators are identical, line for line, and that is not luck: the 462 added lines sit in
`host/src/fusion/execute_tests.rs`, a separate `#[cfg(test)] mod` file that the report does not cover at
all — 0 of the report's 481 `SF:` entries end in `tests.rs` — so the tests moved nothing but the 15
production lines they reached. The ticket's own baseline is `2 166 / 36 169` (§35, measured on `host42`);
this round re-measured its own before on this tree and got the documented ±1 difference, so both are
quoted and the arithmetic below starts from the number this tree actually produced.

### 36.1 The per-file arithmetic, which is the one that closes

| file | before | after | |
|---|---:|---:|---|
| `fusion.rs` | 153 / 1 155 | **139 / 1 155** | 404-406, 658, 673, 762, 768, 1001, 1012, 1329, 1330, 1395, 1398, 1399 |
| `fusion/fixture.rs` | 6 / 137 | **3 / 137** | 181-183 — `script_phase_reject` first caller |
| `agent_host.rs` | 12 / 496 | 13 / 496 | one line went dark: 717 (±1 race, §35) |
| `terminal/session.rs` | 6 / 308 | 7 / 308 | one line went dark: 289 (±1 race, §35.2) |

`2 167 − 14 − 3 + 1 + 1 = 2 152`. Neither of the two dark flips is in a file this round touched: their
covering tests ran and passed in the same run (`agent_host::tests::the_host_reads_its_own_progress_and_only_detaches_what_it_merely_attached_to`,
`terminal::session::tests::pushed_output_and_eof_drive_an_active_attachment` and
`on_eof_is_bounded_and_idempotent_on_a_live_child`), and both lines read covered in host43 — the same
two-way flip §35 recorded for `agent_host.rs:717` and the same `close`-versus-reader race as `session.rs:289`
(that line is only taken when `close` finds the reader still live). Recorded, not explained away.

### 36.2 What each test needed, and the line it was for

Five tests, all in `host/src/fusion/execute_tests.rs`, each holding `mock_agent_lock()` first.

- **`a_mapped_issue_is_numbered_and_a_reviewed_run_completes_full`** — 404-406, 658. Every earlier
  fixture mapped `"issues": []`; the executor numbers what it stores, so a non-empty map is what reaches
  the minting (`I{n}`). The same run has the whole panel review and nothing degrading it, which is the
  only combination `completeness` calls `full`. Asserts the three reviewed participants, empty
  `degradations` / `skipped_phases`, the stored `I1` row in `fusion_issues`, and that the audit disposed
  of exactly that minted id.
- **`a_report_larger_than_its_share_is_shortened_and_the_run_is_partial`** — 673. ~40 KiB reports are
  inside the per-report capacity the panel's window leaves (~55 KiB) and above the sixth of the
  moderator's room (~166 KiB) six packed entries have to share, so the packer shortens them and the run
  notes `report_truncated` per participant and reports itself `partial`. No assertion was relaxed to get
  there: the test asserts the note, the `partial` status, and that the synthesizing prompt received the
  shortened text rather than the full report.
- **`a_participant_failure_that_cannot_be_persisted_fails_the_run`** — 762, 768. The value-gated SQLite
  trigger of §34.2 on `fusion_runs`' UPDATE, fired only when the payload carries `participant_failed`:
  the run cannot record the participant's failure, so it must fail instead of delivering, and the
  refused note must not appear on the row. The trigger is the state the code reads, not a sleep. Run
  alone under instrumentation this test hits 762/768 and nothing else — the two lines are its own. (The
  cancel test below also lands on them, because a store refuses a note written to an already-cancelled
  run; that is the same arm reached from a second direction, not a second closure.)
- **`a_step_whose_child_session_was_never_created_is_fenced_without_an_abort`** — 1001. A one-shot
  `new_session` failure plus a unique `config_revision` (9 931) so the readiness probe cannot be skipped
  as already-proven: the step fails with no session, so there is nothing to fence — `fenced` is true for
  the empty session, no `abort` and no `prompt` is sent at all.
- **`a_run_cancelled_while_a_child_streams_fences_the_child_and_stops`** — 1329, 1330, 1395, 1398, 1399,
  and 1012. The test waits for P1's durable step row to read `running` and only then cancels the run, so
  the cancellation is entered by the state the code reads: the streaming observer's own bail
  (`Fusion cancelled`, 1329-1330) and its tail (`_ => {}`, the provider check and the 300 ms poll at
  1395/1398/1399). 1012 is the one line here that is a *behaviour* rather than an artefact: the cancelled
  step cannot confirm its child's fence, so it notes `retry_abort_unconfirmed` (1012) and stops instead of
  retrying — run alone, this test hits 1012 and leaves 1016 (`fenced == true` on a live phase) at 0, which
  is what separates the two branches. Asserts the run is `cancelled`, P1's step failed for the run's own
  reason, and the accepted child received an `abort` for its own session id.

Verified line by line against a narrow instrumentation run of just these five tests
(`/tmp/r34/narrow.info`, `cargo llvm-cov … -- fusion::execute_tests`): every line above reads a positive
hit count, and `643-646` reads **0** — which is the ruling below, not an omission.

### 36.3 Two C-class rulings, each with the mechanism and a positive control

- **`fusion.rs:643-646` — the plain-text conclusion, dead by construction.** `deliberation::packet`
  inserts a `support:<participant>` objection for every current report, so `required()` is always true and
  the run can only accept an audited (JSON) conclusion; the non-audit arm that would parse plain text is
  never taken. Positive control: the happy-path test added this round asserts the JSON-audit conclusion
  and its dispositions, i.e. the arm that *is* reachable, on the same code. Not waived — classified C.
- **`agent_host.rs:658` — the `future_logging::open` failure arm in `run_selected`, unreachable in the
  default suite.** Every embedded local Agent start lives inside the env-gated `host_fixture` child
  process (`CASE` env, `run_case`); the default tests stop before `AgentService::with_local_start`, so the
  arm that warns and continues with `None` has no default-suite caller. Positive control: `host_fixture`
  case `storage-error-chain` reads that same log path after a real local start, so the arm is live code
  with an auxiliary witness, not a rewrite candidate. (This is the ticket's item 3; it stays OPEN as
  auxiliary-only, and stays `DA:0` in the metric.)

### 36.4 Item 2 of the ticket: the endpoint lock, withdrawn with its mechanism

The ticket's other suggestion was a process-level lock so the fusion retry-backoff lines (1042-1052)
could be covered in the default suite. **Abandoned, and the reason is measured.** Redirecting the
endpoint is not one mechanism but 62 mutation sites of `FUTURE_AGENT_GRPC_ADDR` across 16 files, and the
established order is documented at `host/src/agent_bridge/config.rs`: *every caller holds the mock guard
first*, then the endpoint variable. A fusion test that held the endpoint across the mock guard would
invert that order, and the two orders crossed is a deadlock cycle rather than a serialisation. Making the
lock real would mean rewriting 62 sites in 16 files — a refactor of the harness, not a test — so §35.4's
OPEN ruling stands unchanged: the arm is live (`/tmp/r34/narrow.info` proved it in the withdrawn test),
and the default suite needs a second process or a run that never touches the shared endpoint.

### 36.5 Recompute

    python3 scripts/coverage/line-classes.py \
        --default coverage/2026-12/host44/default.info \
        --filter host/src --repo . \
        --json coverage/2026-12/host44/metric.json --per-file
    # production  : 2152 missed / 36168 executable
    # test-only   : 1000 missed / 50931 executable (excluded)

The before/after of one file is the check that matters, and it needs the missed line sets, not the counts:

    python3 - <<'PY'
    import json
    a=json.load(open('coverage/2026-12/host43/metric.json'))
    b=json.load(open('coverage/2026-12/host44/metric.json'))
    for f in ('host/src/fusion.rs','host/src/fusion/fixture.rs'):
        x,y=set(a['files'][f]['missed_lines']),set(b['files'][f]['missed_lines'])
        print(f, len(x), '->', len(y), 'closed', sorted(x-y), 'new', sorted(y-x))
    PY

`--repo` must point at the tree the run measured (§33): the same lcov read against another checkout
moves the count by tens of lines.

### 36.6 The gates

`cargo fmt -p future-host --check` clean; `cargo clippy -p future-host --all-targets -- -D warnings`
clean (17.8 s); `cargo test -p future-host --lib` twice on plain builds at default parallelism —
**2 583 passed / 0 failed / 15 ignored** both times (533.37 s and 499.15 s), see
`/tmp/r34-gate1.log`, `/tmp/r34-gate2.log` and `coverage/2026-12/host44/run.log` for the instrumented
run of the same tree).

## 37. Round 35 — seven files, 32 lines, and the inactivity gate turned into a control (2026-12-10, base `cb558bdd9` + this round)

Measured with the §35 rule (`docs/testing/coverage-metric.md`, `scripts/coverage/line-classes.py`,
`--repo .` in this worktree). **Before** is `coverage/2026-12/host45/` — this worktree at its branch
point `cb558bdd9` with no test change — and **after** is `coverage/2026-12/host46/`, the same tree plus
the ten tests below. Both are **default runs**: `cargo llvm-cov -p future-host --lib --no-report`,
fresh profiles (`cargo llvm-cov clean` plus `rm -rf target/llvm-cov-target`), no `--include-ignored`.
Before: **2 583 passed / 15 ignored / 0 failed in 503.31 s**. After: **2 593 / 15 / 0 / 563.75 s**.

| | before (host45) | after (host46) |
|---|---:|---:|
| production executable | 36 168 | 36 168 |
| production `DA:0` | 2 148 | **2 116** |
| production line coverage | 94.061 % | **94.150 %** |
| test-only executable (excluded) | 50 931 | 51 111 |

The ticket's starting number is r34's after, `2 152 / 36 168` (§36). This round's own before reads
**2 148** on a tree whose `host/src` is *identical* to r34's base — `git diff f9aa85bec cb558bdd9 --
host/src` is empty, and the test-only pair is the same to the line (50 931 / 1 000). The four-line
difference is therefore coverage variance between two runs of the same code, the class §35 recorded and
§37.1 names three members of. The r34 artifacts are not on this machine, so the four lines are not
enumerated individually; the arithmetic below starts from the number this tree produced.

### 37.1 The per-file arithmetic, and the four lines that moved sideways

Ten tests across seven files; three commits (`578981a42`, `abd43abf4`, `4138c1884`).

| file | before | after | closed |
|---|---:|---:|---|
| `fusion.rs` | 137 / 1 155 | **122 / 1 155** | 472-473, 479, 482-483, 619-621, 1042-1045, 1051-1052, 1054-1055 |
| `remote_host/business/settings.rs` | 15 / 319 | **9 / 319** | 10-11, 13, 15-17 |
| `cli_tool.rs` | 13 / 207 | **9 / 207** | 412-414, 429 |
| `store/workspaces.rs` | 12 / 312 | **9 / 312** | 220, 223, 233 |
| `application/auto_archive.rs` | 11 / 121 | **8 / 121** | 68-69, 73 |
| `git_history.rs` | 29 / 523 | **27 / 523** | 857, 898 |
| `terminal/session.rs` | 7 / 308 | **6 / 308** | 289 |
| `scheduler.rs` | 12 / 149 | 13 / 149 | — line 227 went **dark** |
| `agent_bridge/global_loop.rs` | 2 / 54 | 3 / 54 | — line 65 went **dark** |
| `fusion.rs` (same row, other direction) | — | — | line 1121 went **dark** |

`2 148 − 16 − 6 − 4 − 3 − 3 − 2 − 1 + 1 + 1 + 1 = 2 116`.

None of the four sideways lines is in code this round touched, and each is a poll-or-read race, not a
missing test:

- **`scheduler.rs:227`** is the `sleep(AUTO_ARCHIVE_STARTUP_DELAY)` inside the task `start_auto_archive`
  spawns. Nothing observes that task — it waits sixty seconds before its first store call — so whether
  the line is drawn depends on whether the runtime polled it before the test's runtime stopped.
- **`agent_bridge/global_loop.rs:65`** is `replace(previous)`, reached only when two `GlobalLoop::start`
  calls interleave through a `stop_for_test` (the module's own doc says a test that outlives its spawn
  is the hazard); `stop_for_test` takes the task out of the slot, so the single-threaded order finds
  `None` every time.
- **`fusion.rs:1121`** is the `terminal` return inside `stop_before_retry`'s five-second poll loop: it is
  taken only when the mock answers `get_state` terminally inside that loop, which the tests reach by
  timing, not by state.
- **`terminal/session.rs:289`** closed in the same direction the four above went dark (§36.2 recorded it
  dark for exactly the same reason: it is only taken when `close` finds the reader still live).

Recorded, not explained away: a ±4-line band is what the last two rounds have measured, and it is larger
than any single block this round closed.

### 37.2 What each test needed, and the line it was for

- **`cli_tool::tests::a_failed_discovery_leaves_path_untouched`** — 412-414. `prepare_path` is
  best-effort at launch; the test gives the process an empty `PATH` directory (the only remaining
  candidate is the test binary's own directory, where no `future` is staged) and asserts the variable is
  *unchanged* after the refusal instead of being rewritten to a directory that holds a broken install.
- **`cli_tool::tests::preparation_without_a_path_variable_still_installs_the_cli_directory`** — 429. The
  other half: with `PATH` *removed* from the environment, `prepare_path_for(&cli)` still installs the
  selected CLI's directory, because the list is built from what the environment has rather than from a
  required variable. Both restore the environment under `path_lock()` and return early under
  `reexec_test()`.
- **`fusion::execute_tests::a_moderator_that_cannot_synthesize_stops_the_run_with_its_own_error`** —
  619-621. A `403` on the synthesis prompt: the run stops with the phase and the moderator named, the
  provider is not tripped (a `403` is neither provider-wide nor retried, which is why the circuit cache
  other tests share stays clean), and no second synthesis is attempted.
- **`fusion::execute_tests::a_review_phase_that_answers_nothing_degrades_to_analysis_only`** — 472-473,
  479, 482-483. Every review is refused, so `panel` returns nothing: the report skips `reviewing`, notes
  `no_reviews`, sets the strategy to `analysis_only`, and the run still delivers a conclusion.
- **`fusion::execute_tests::a_transport_failure_on_the_probe_waits_before_its_one_retry`** — 1042-1045,
  1051-1052, 1054-1055. A transient transport failure on the readiness probe: the retry is entered with
  `Transient`, so the backoff branch runs — its delay and budget read (`1042-1045`, which answers `None`
  because the policy has an inactivity timeout and therefore never refuses) and its wait
  (`1052-1055`: the panel arm is idle, the sleep is what happens). Two preflight steps exist and both
  are `Transient`. This is the pair §36.4 withdrew; it closed through the probe on the fixture's own
  endpoint, not through a rewritten one (§37.6).
- **`git_history::tests::a_tip_that_is_not_waited_for_fills_the_leftmost_hole`** — 857, 898. The shape
  §34.3 recorded as "constructible, not attempted": entries are handed to `graph` directly (`Entry`
  literals plus `graph(&entries, &[])`), with a lane ending at a root while a lane to its right is
  alive, then a tip no lane waits for and an extra parent. Asserts the four rendered rows
  (`"M─┬─┐ "`, `"o │ │ "`, `"  o │ "`, `"M─│─│─┐ "`) and the order `ended == ["z1","p","c","z2"]`, so
  the free column is filled rather than the page widened, and the open lanes are carried on.
- **`store::workspaces::tests::archive_refuses_a_container_and_a_running_member_and_is_idempotent`** —
  220, 223, 233. Three answers of the same call: a non-user container is refused, a member with a live
  run blocks the shelving, and shelving twice keeps the first `archived_at` (the operation is not a
  clock).
- **`remote_host::business::settings::tests::the_fusion_settings_route_carries_the_read_and_the_patch`**
  — 10-11, 13, 15-17. The phone's read passes the Agent's snapshot through unchanged, the write carries
  the form's patch verbatim, and an Agent refusal reaches the phone as the Agent's own words.
- **`application::auto_archive::tests::a_conversation_with_a_live_run_is_never_a_candidate`** — 68-69,
  73. A chat thread whose last message is 31 days old but whose `runs` row is still `running` (seeded
  through `raw_store_connection`, since the store's own write path cannot leave a live run) is not a
  candidate: the sweep must not take a workspace out from under a turn the user is waiting on.
- **`fusion::tests::no_reachable_policy_runs_without_an_inactivity_timeout`** — the control for §37.3,
  and deliberately the only test this round that asserts a *prohibition*: it pins the mechanism that
  makes the wall-deadline arms dead instead of leaving them as "not yet reached".

### 37.3 One C-class ruling with its mechanism and its positive control

**The wall-deadline and budget arms in `fusion.rs` are dead by construction: 192, 367-377, 423-432,
885-895, 965-970, 1047-1050** (and the `!review_has_time` note at 491-496 rides the same gate).

Mechanism, all three links measured:

1. `execute` validates the run's policy snapshot before any model request (`host/src/fusion.rs:161`,
   `config.validate()?`), and `Configuration::validate` refuses every generation but the current one
   (`orchestration/fusion/src/config.rs:83-93`, "Unsupported Fusion generation policy").
2. `Configuration::inactivity_timeout_secs()` is `(version >= 3).then_some(idle.unwrap_or(300))`
   (`config.rs:79-81`) — a *successfully validated* policy therefore always has one, whatever the row
   stores.
3. `phase_timeout_ms` returns `Ok(None)` as its first statement when that is `Some`
   (`orchestration/fusion/src/resilience.rs:259-261`), so `Runtime::timeout`
   (`host/src/fusion/resilience.rs:241`) never produces the `BudgetReserved` error those arms read, and
   `attempt_settings`' `idle_timeout_ms` (`fusion.rs:811-813`) is always `Some`, which is what makes the
   `IdleProgress` branch of every attempt unconditional (965-970).

The refused generation is exactly the shape that would take those arms — `v2`, `step_timeout_secs: 300`,
`run_timeout_secs: 2 700`, `idle_timeout_secs: None` — and
`no_reachable_policy_runs_without_an_inactivity_timeout` asserts, on one configuration, all four facts:
that legacy shape has no inactivity timeout and a phase budget from the run clock, `validate()` refuses
it, the current generation stores the same `None` and still answers `Some(IDLE_TIMEOUT_SECS)`, and
`phase_timeout_ms` answers `None` for it.

**Positive control:** `deliberation::tests::single_advisor_and_consensus_without_a_map_still_require_support_dispositions`
(`host/src/fusion/deliberation.rs:613-637`) is the reachable side of the same code — a single report with
no reviews and no mapping still requires the audit. It is also what makes §37.4's second ruling
airtight.

### 37.4 Second ruling: the plain-prose synthesis arms

**`fusion.rs:544-571` (`material`, `earlier_issues`, `final_input`, `final_format`'s else branches) and
`1198`** are dead by construction too. `audit_required` is `deliberation::required(packet)`
(`fusion.rs:536`), which is `packet["lineage"].is_object() || !objections.is_empty()`
(`deliberation.rs:274-279`). `packet` inserts `support:<participant>` for every report whose
`source_phase` is not `initial_analysis` (`deliberation.rs:146-178`) — and at synthesis every analysis
carries `analysis_only` or `initial_analysis` with the review beside it, so a run with even one report
has an objection. A synthesis with *no* reports cannot happen: `analyses.is_empty()` fails the run
before the synthesizing phase (`fusion.rs:312-323`). The control is the same deliberation test as §37.3.

### 37.5 Open, with what each one needs

- **The stop-route halves of the same arms** (`367-377`, `491-496`, `885-895`): `Runtime::timeout` also
  errors on `"Fusion stopped"`, i.e. a cancel that lands before the phase gate. Reachable in principle,
  but the only durable signal a test can wait on (the previous phase's step row or the `fusion_issues`
  row) is several statements earlier, so the window is microseconds and the writing of it would be a
  race — the same class as §37.1's four lines. A product seam (a test-only `Runtime` hook that refuses
  the next phase on request) would close all three deterministically; not built this round.
- **`fusion.rs:185-192`, `862`, `869`, `872-881`, `1026`, `1247`** — the preflight refusal (one line:
  a cancel between `claim` and `Runtime::new`, which the fixture *can* produce), the entry gate, the
  panel deadline, the provider that trips between the outer and the per-attempt gate (no `await` in
  between), the `fenced` arm, and `stop_before_retry` on a retry. Individually one or two lines each;
  the fixture work is real and was not attempted after the measurement, so they stay OPEN rather than
  claimed.
- **`fusion.rs:100-102`, `113`, `127`, `131`, `139-145`** — the admission loop (`serve_until`, 93-150)
  has no test of its own in the default suite: the restart fence at 100-102 needs a store opened at
  `crate::future_home_root()` plus a scripted `abort` (the fixture's store is a `TempDir`, so it cannot
  seed it), the worker's panic/`JoinError`/save-error arms need OS-level injection, and 139-145 need a
  claimed run to fail inside the loop (two 500 ms ticks). This is the largest reachable block left in
  the file and the obvious next round.
- **`git_history.rs:827-828`, `1005`, `1035`** — unchanged from §34.3's per-line table; `857`/`898`
  closed this round, and the `1035` "horizontal with no vertical" shape is still unproduced by any
  fixture.
- **`cli_tool.rs:83`, `99`, `345`, `357`** — Windows-only, compiled out of a `cfg(test)` build, and two
  duplicate output-limit guards behind the in-loop metadata check (§34 table).
- **`scheduler.rs:227`, `agent_bridge/global_loop.rs:65`** — §37.1.

### 37.6 The withdrawn item, retried through the probe

§36.4 withdrew the retry-backoff test because making it deterministic meant redirecting
`FUTURE_AGENT_GRPC_ADDR`, a process-wide mutation with 62 sites in 16 files. It was not necessary: the
same pair (1042-1045, 1051-1052, 1054-1055) is reached by a **transient transport failure on the
readiness probe of the existing fixture**, whose endpoint is already the mock's. No endpoint was
redirected, no lock was added, and the 62 sites are untouched. The eight lines §33 recorded as withdrawn
are now closed by an ordinary test.

### 37.7 Recompute

    python3 scripts/coverage/line-classes.py \
        --default coverage/2026-12/host46/default.info \
        --filter host/src --repo . \
        --json coverage/2026-12/host46/metric.json --per-file
    # production  : 2116 missed / 36168 executable
    # test-only   : 1002 missed / 51111 executable (excluded)

`--repo` is the tree the lcov measured (§33), and this round re-measured why: the *before* lcov read
against **this** tree reads `36 169 / 2 148` (test-only `50 930 / 1 000`), one production line and one
test-only line away from the before row, because the ten tests shifted line numbers under an unchanged
profile; the same file read against the branch point reproduces `36 168 / 2 148` and `50 931 / 1 000`
exactly (`git archive cb558bdd9 | tar -x -C /tmp/host35-before`). Both before rows in §37.1 come from
the second reading.

and the per-file check, which needs the missed line sets:

    python3 - <<'PY'
    import json
    a=json.load(open('coverage/2026-12/host45/metric.json'))
    b=json.load(open('coverage/2026-12/host46/metric.json'))
    for f in ('host/src/fusion.rs','host/src/cli_tool.rs','host/src/git_history.rs'):
        x,y=set(a['files'][f]['missed_lines']),set(b['files'][f]['missed_lines'])
        print(f, len(x), '->', len(y), 'closed', sorted(x-y), 'new', sorted(y-x))
    PY
    # host/src/fusion.rs 137 -> 122 closed [472, 473, 479, 482, 483, 619, 620, 621, 1042, 1043,
    #   1044, 1045, 1051, 1052, 1054, 1055] new [1121]
    # host/src/cli_tool.rs 13 -> 9 closed [412, 413, 414, 429] new []
    # host/src/git_history.rs 29 -> 27 closed [857, 898] new []

### 37.8 The gates

`cargo fmt -p future-host --check` clean; `cargo clippy -p future-host --all-targets -- -D warnings`
clean (25.0 s); `cargo test -p future-host --lib` twice on plain builds at default parallelism —
**2 593 passed / 0 failed / 15 ignored** both times (635.29 s and 511.07 s), logs
`/private/tmp/host35cov/gate-1.log`, `gate-2.log`, and `coverage/2026-12/host46/run.log` for the
instrumented run of the same tree (563.75 s, same counts).

## 38. Round 36 — the admission loop's two dark blocks, and three brace lines that carry no counter (2026-12-10, base `5fb031851` + this round)

Measured with the §35 rule (`docs/testing/coverage-metric.md`, `scripts/coverage/line-classes.py`,
`--repo .` in this worktree). **Before** is `coverage/2026-12/host47/` (this worktree at
`5fb031851`, no test change); **after** is `coverage/2026-12/host48/` (the same tree plus the two
tests below). Both are **default runs**: `cargo llvm-cov -p future-host --lib --no-fail-fast
--no-report`, fresh profiles (`cargo llvm-cov clean` + `rm -rf target/llvm-cov-target` first), no
`--include-ignored`. Before: **2 593 passed / 15 ignored / 0 failed in 506.14 s**. After:
**2 595 / 15 / 0 / 558.14 s**.

| | before (host47) | after (host48) |
|---|---:|---:|
| production executable | 36 168 | 36 168 |
| production `DA:0` | 2 115 | **2 106** |
| production line coverage | 94.152 % | **94.177 %** |
| test-only executable (excluded) | 51 111 | 51 111 |
| test-only `DA:0` (excluded, recorded) | 1 002 | 1 002 |

The test-only row is identical to r35's, line for line, and the 174 added lines are why: they sit in
`host/src/fusion/serve_tests.rs`, and no `SF:` entry of either report ends in a `tests.rs` file — the
same finding §36 recorded for `execute_tests.rs`. Nothing but the ten production lines they reach
moved.

**The before row is 2 115, not r35's 2 116, and the ticket predicted exactly that ±1.** The whole of
it is one line: `fusion.rs:1024` (`ctx.retain(&step, text)?`) read `DA:0` in this run's before and a
positive count in the after, on byte-identical code; r35's artifact reads it covered. It is the same
two-way flip §35.2 and §37.1 recorded for `agent_host.rs:717` and `terminal/session.rs:289`, so both
before rows are quoted and the arithmetic below starts from this tree's own number.

### 38.1 The per-file arithmetic

| file | before | after | |
|---|---:|---:|---|
| `fusion.rs` | 123 / 1 155 | **113 / 1 155** | 100-101, 131, 139-140, 142-145 closed; 1024 came back |
| `scheduler.rs` | 12 / 149 | 13 / 149 | line 227 went **dark** (§37.1's poll-or-read race) |

Nine lines closed, one recovered, one lost: `2 115 − 9 − 1 + 1 = 2 106`. No other file moved — the
two reports' 191 `SF:` entries were diffed line by line, and those two are the only pair whose
missed-line sets differ.

### 38.2 What each test needed, and the line it was for

Both are in `host/src/fusion/serve_tests.rs`, the module that already drives `serve_until` directly;
both hold `mock_agent_lock()` first. Neither the fence nor the failure arm had a caller: the loop's
own tests claim *runs*, and a run's steps are only written by the executor a test does not control.

- **`the_restart_fence_aborts_the_child_a_dead_host_left_running`** — 100-101. The fence reads
  `store.reconcile()` and aborts each unfinished step that still names a child, and nothing in a
  healthy process can produce such a step: `unfinished_steps` is `status IN ('starting','running')`,
  which only a Host that died mid-participant leaves. The test seeds one with
  `Store::record_step` into the loop's **own** store (`Store::open(crate::future_home_root())`, which
  is what `Admission` already builds — the ticket's note that the fixture's store lives in a
  `TempDir` predates that fixture) and then calls `serve_until(&AtomicBool::new(true))`: the flag is
  already set, so the loop reconciles, fences and returns without claiming, and the `abort` it sends
  can only be the fence's. Asserts the abort's `session_id` (`child-orphan`), its `run_id`
  (`run-orphan` — the exact child run the Host started, not the session), the step's stored
  `interrupted` status and its own error sentence, and that the run was closed as well.
- **`a_failure_the_store_refuses_to_record_still_closes_the_steps_it_left`** — 131, 139-140,
  142-145. Two halves of one arm. The run fails inside the loop (the handshake refuses a parent from
  another Agent database), the worker tries to record that failure, and the store refuses: a
  value-gated `BEFORE UPDATE ON fusion_runs` trigger whose gate is this failure's own text
  (`restore generation`), the mechanism §34.2 established. What survives is exactly what the arm is
  for — every step the run left open is aborted and stamped `interrupted` + `FailureKind::Cancelled`
  + `finished_at`, which is the only durable evidence the attempt ended (`2` hits on 140 and 142-145:
  one per seeded step). **Positive control in the same test:** the trigger is dropped and the same
  failure is admitted again — the row *does* read `failed` with the handshake's own sentence, and its
  step is closed by the same arm. So the refusal, not a different code path, is what the first half
  measures.

Nothing was relaxed to get there: the first test asserts the durable step row and the abort request,
the second asserts a row that must *not* change (`status == "running"`, `error == None`) beside one
that must. Both pass alone (`cargo test -p future-host --lib -- fusion::serve_tests::the_restart_fence
fusion::serve_tests::a_failure_the_store_refuses`, 1.57 s), in the instrumented run of the same tree,
and in both gate runs.

### 38.3 Two C-class rulings, each with its mechanism and its positive control

- **`fusion.rs:113`** — `tracing::error!("Fusion worker failed: {error}")`, the `Err` half of
  `active.try_join_next()`. A `JoinError` exists only for a task that panicked *outside* the wrapper
  or was aborted: the worker runs `AssertUnwindSafe(execute(...)).catch_unwind()`, so a panic inside
  the executor is caught and arrives as `Ok(Err(..))` (125-127), and the only `abort_all` is after the
  loop body ends (154-155). Nothing a fixture can put in the store or the mock changes which of those
  three shapes a join produces. Positive control: `Ok(Err(..))` — the sibling arm of the same match,
  two lines up — is driven by the refused-failure test above, which is why the failure is observed at
  all.
- **`fusion.rs:127`** — the panic payload `"Fusion executor panicked; inspect diagnostics"`. Every
  panic site reachable from `execute` is one of eight `.lock().unwrap()` acquisitions on a mutex owned
  by the `Runtime` created *inside* that same future (`275`, `605`, `648`, `668`, `907`, `927`,
  `1196`, `1224`), or an infallible `serde_json` conversion; a mutex can only be poisoned by a panic
  while the same `Runtime` holds it, which is the panic being looked for. The mock Agent's answers all
  become `Err` values, never panics. This is the arm §15 recorded as `121`, OPEN "until a `cfg(test)`
  seam exists"; it stays OPEN-as-C with that mechanism rather than becoming a rewrite candidate.
  Positive control: the `Ok(Err)` arm (126) at the same `match`, covered by the same test as above.

### 38.4 Three brace lines, measured as attribution rather than reachability

`fusion.rs:102`, `141` and `150` read `DA:0` in **both** runs while every statement they enclose reads
a positive count in the same run (`100-101` = 1, `139-140` and `142-145` = 2 after this round;
`116-149` = 13-53). They are the closing braces of `if !step.session_id.is_empty()`, of the worker's
`if !step.session_id.is_empty()`, and of `if active.len() < 5` — a `}` no mutation can delete, and one
that every claim in the suite must pass through. `150` was dark in r35's artifact too, for the same
reason, and `scheduler.rs:227`'s return is the opposite direction of the same class. Recorded so the
next round does not spend a test on them: nothing in the product can change their count.

### 38.5 The per-file map for the next round, measured but not attempted

Every number below is this tree's `host47` column; the line sets come from `metric.json`, not from
reading the file, and the class is what reading those lines says. **Nothing here was attempted**, so
none of it is claimed:

| file | `DA:0` | lines | class |
|---|---:|---|---|
| `remote_host/business/providers.rs` | 15 / 42 | 52-58, 81-87 | **C** — `serde_json::to_value` failure arms on `ProvidersView` (`Vec<BuiltinProvider>`/`Vec<CustomProvider>`) and `ThinkingLevelProbeOutcome` (`String`/`bool`/`Option<String>`), i.e. infallible conversions. Control: 49-50 and 79 (the `Ok` arms) plus 61 and 90 (the *result* error arms, the agent's own refusal) are all covered, so the reply path is live and only serialization is dead |
| | | 63 | reachable — a `probe_thinking_level` payload that does not parse. One line, one test |
| `remote_host/business/catalog.rs` | 14 / 222 | 94-96, 184 | store read/write failure at the choice and fork paths — needs a store seam |
| | | 158-160, 176-182 | a fork that yields a thread with no session, and one whose id `get_thread` cannot read — needs a fork seam. **OPEN** |
| `future_login.rs` | 15 / 357 | 407-410, 546-555 | `tracing` format/field arguments: evaluated only inside the enabled callsite block. §3's W13/W25 measured that a subscriber runs them while the report can still print 0 → **attribution**, not a test target |
| | | 476 | the `authorized` arm. Reachable only if `agent_bridge::config::future_login` succeeds under the mock; every current fixture fails there. One line, real work |
| `shadow_review/snapshot.rs` | 20 / 349 | 51 | the capture that stops because the host is stopping — `request_scope::close_admission_guard_for_test()` already exists, so this is one test |
| | | 367, 396-402, 458-461 | a `StageFailure::Ignored` and the paths it names. The module's fixture already stages a path that later matches an ignore rule, so these eight are the block to take next |
| | | 294-298, 339, 450 | garbled `git check-ignore` output, an already-seen parent, and a `tracing` field (attribution) |
| `remote_peer/runtime.rs` | 19 / 238 | 213, 215 | `tracing::info` fields → attribution |
| | | 255-260, 281-291 | the `sessions_page` and `request_within` forwarders — no caller in the suite; a test needs the peer fixture's mock host to answer both. **OPEN** |
| `shutdown/services.rs` | 11 / 96 | 69, 71-72, 74, 76-77, 94, 97, 99-100 | every one is the error arm of a shutdown stage (remote cleanup, peer shutdown, agent stop, task cancel). Needs a service that refuses to stop |
| | | 82 | `stop_owned_runs` — taken only when the host does **not** own the agent; a shutdown test without an owned agent reaches it |
| `application/threads.rs` | 13 / 504 | 29-31 | `set_foreground_thread`, no caller. Two lines, one assertion |
| | | 120, 150, 198-200, 473-475, 594-595 | closing braces and `?`-tails — §38.4's class, or a store failure |

`remote/test_support.rs` (95) is the mock itself and stays; the `ignored-only` network family
(`real_network.rs` 760, `download_tiers_network.rs` 435, `verify_e2e.rs` 96, `relay_e2e.rs` 68) is out
of scope for this lane by §1.1's rule and was not touched.

### 38.6 Recompute

    python3 scripts/coverage/line-classes.py \
        --default coverage/2026-12/host47/default.info \
        --filter host/src --repo . \
        --json coverage/2026-12/host47/metric.json --per-file
    # production  : 2115 missed / 36168 executable
    # test-only   : 1002 missed / 51111 executable (excluded)

    python3 scripts/coverage/line-classes.py \
        --default coverage/2026-12/host48/default.info \
        --filter host/src --repo . \
        --json coverage/2026-12/host48/metric.json --per-file
    # production  : 2106 missed / 36168 executable
    # test-only   : 1002 missed / 51111 executable (excluded)

and the per-file check, which needs the missed line sets:

    python3 - <<'PY'
    import json
    a=json.load(open('coverage/2026-12/host47/metric.json'))['files']
    b=json.load(open('coverage/2026-12/host48/metric.json'))['files']
    for f in sorted(set(a)|set(b)):
        x=set(a.get(f,{}).get('missed_lines',[])); y=set(b.get(f,{}).get('missed_lines',[]))
        if x!=y: print(f, len(x), '->', len(y), 'closed', sorted(x-y), 'new', sorted(y-x))
    PY
    # host/src/fusion.rs 123 -> 113 closed [100, 101, 131, 139, 140, 142, 143, 144, 145, 1024] new []
    # host/src/scheduler.rs 12 -> 13 closed [] new [227]

`--repo` must point at the tree the run measured (§33). Both artifacts and their recipes are in
`coverage/2026-12/host47/` and `/host48/` (`default.info`, `metric.json`, `run.log`, `run.txt`,
`env.txt`).

### 38.7 The gates

`cargo fmt -p future-host --check` clean; `cargo clippy -p future-host --all-targets -- -D warnings`
clean (31.2 s); `cargo test -p future-host --lib` twice on plain builds at default parallelism —
**2 595 passed / 0 failed / 15 ignored** both times (520.39 s and 512.59 s), logs
`/private/tmp/host36cov/gate-1.log`, `gate-2.log`; `make check-docs` clean (427 docs).

## 39. Round 37 — 63 ranked rows closed; every remainder in the target set classified (2026-12-10, base `2fea32d8c` + this round)

Measured under `docs/testing/coverage-metric.md`, with `scripts/coverage/line-classes.py` and `--repo .`.
**Before** is `coverage/2026-12/host49/before.info`, the untouched base; **after** is
`coverage/2026-12/host49/default.info` at `c7bfbfd06`. Both are fresh-profile default runs
(`cargo llvm-cov -p future-host --lib --no-fail-fast --no-report`), with no `--include-ignored`, no
hand-run network case and no hand-started broker. Before: **2 595 passed / 15 ignored / 0 failed in
548.75 s**. After: **2 606 / 15 / 0 in 543.66 s**.

| | before | after |
|---|---:|---:|
| production executable | 36 168 | **36 183** |
| production `DA:0` | 2 105 | **2 043** |
| production line coverage | 94.180 % | **94.354 %** |
| test-only executable (excluded) | 51 111 | 51 221 |
| test-only `DA:0` (excluded) | 1 002 | 1 002 |

The ticket's starting row is host48's **2 106 / 36 168**. This checkout's own before is one lower, on
the same ranked line sets except two known timing rows: `fusion.rs:1024` is dark in this run (fusion
114 rather than 113), while `scheduler.rs:227` is hit (scheduler 12 rather than 13). The arithmetic
below starts at the measured 2 105, not at the archived number. The after denominator grew 15 rows in
`remote/test_support.rs`: its `test-support` mock now carries the running child/progress binding. Its
miss count is unchanged at 95; line-number movement there is not booked as closure.

### 39.1 The line-set arithmetic

| file | before | after | closed `file:line` |
|---|---:|---:|---|
| `fusion.rs` | 114 | **100** | 197, 1338, 1342-1346, 1357-1363 |
| `git_history.rs` | 27 | **18** | 385-391, 394, 1035 |
| `shadow_review/snapshot.rs` | 20 | **2** | 294-298, 339, 367, 396-402, 458-461 |
| `remote_peer/runtime.rs` | 19 | **2** | 255-260, 281-291 |
| `future_login.rs` | 15 | **14** | 476 |
| `remote_host/business/providers.rs` | 15 | **14** | 63 |
| `remote_host/business/catalog.rs` | 14 | **11** | 94-96 |
| `terminal/session.rs` | 6 | **5** | 322, a timing recovery, not a test in this round |
| `agent_host.rs` | 12 | **13** | 717 went dark, the known ±1 row |
| `scheduler.rs` | 12 | **13** | 227 went dark, the known startup-poll row |

The seven ranked files close **63** rows. Including the one sideways recovery and the two sideways
losses, `2 105 − 64 + 2 = 2 043`. `remote/test_support.rs` stays 95; its apparent removed/added pairs
in the raw diff are source shifts and are deliberately absent from this arithmetic.

What drove the closures:

* `a_moderator_without_a_provider_separator_is_not_a_callable_model` reaches the malformed model-id
  answer without a model request. `a_panel_deadline_refuses_a_child_that_is_still_running` makes the
  final post-deadline read observe `running` while the surviving participant completes as a single
  advisor. The cancellation test now waits for P1's **own** metrics call. The mock records the accepted
  prompt's run id by session (the metrics request has no run-id field), so `activeRun` and non-empty
  `modelOutputProgress` are truthful running-state answers. `progress.info` is the narrow auxiliary
  check that all 12 observation rows have a positive hit; only the full default lcov feeds the metric.
* `reap_quietly_kills_and_reaps_a_live_child` uses a real live `sleep` child and requires a terminal
  wait status after the bounded reap. `a_horizontal_without_a_vertical_is_a_plain_rule` tests the pure
  glyph mapping directly instead of trying to manufacture a rare DAG.
* The snapshot tests exercise `check-ignore`'s four-field protocol, an `add` refusal that names an
  ignored candidate the re-check did not find, duplicate ancestor pruning, and `StageFailure::Ignored`
  conversion. The fake git is on a guarded `PATH` only after the real repository fixture exists; the
  asserted exclusion has `rule: None`, so the test cannot pass by inventing a rule.
* `sessions_page` and `request_within` are driven over the real peer fixture. The latter uses
  `request_at`'s actual full subject (`p.<pair>.cmd.list`), not the logical lane token that times out
  on that low-level API. The pairing test installs a subscriber for the advertised-feature diagnostic.
* OAuth success queues the Agent's real `set_auth` reply and asserts provider, key, base URL and the
  `authorized` state. Provider malformed input is refused before the Agent; choice dismissal surfaces
  an unreadable store instead of misreporting `session_not_found`.

### 39.2 `fusion.rs`: all 100 remaining rows are C, by mechanism

There is no unclassified "next shape" row left in this file for this round. Each set below stays `DA:0`
in the metric; a positive control names the reachable sibling that the default suite actually checks.

| lines | mechanism (read from the current source) | positive control |
|---|---|---|
| 47 | `start_until` can log only when `serve_until` returns `Err` (store open/reconcile/heartbeat/claim); the default lifecycle fixture opens a healthy store and there is no admission-loop store-failure seam | `fusion::serve_tests::the_service_refuses_a_second_start_and_can_start_again_once_its_loop_ends` |
| 113, 127 | `JoinError` requires a panic outside the wrapper or an abort after the loop; executor panics are caught into `Ok(Err)`, and `abort_all` is after the loop | `fusion::serve_tests::a_failure_the_store_refuses_to_record_still_closes_the_steps_it_left` reaches `Ok(Err)` |
| 102, 141, 150, 220, 229, 237, 252, 262, 280, 297, 318, 606, 650, 706, 862, 903, 1107, 1226, 1262, 1365, 1397 | closing delimiters / region attribution: the statements they enclose have positive counts in the same lcov, but the `}` row has no independently changeable product behaviour | `the_restart_fence_aborts_the_child_a_dead_host_left_running`, `a_failure_the_store_refuses_to_record_still_closes_the_steps_it_left`, `a_claimed_consultation_runs_from_preflight_to_a_finished_report`, and this round's cancellation/deadline tests |
| 192 | a terminal preflight makes `ctx.note` fail at 191, so the following `return Err(error)` cannot run; v3 has no wall-budget alternative | `a_run_stopped_during_its_readiness_round_trip_is_refused_at_the_budget_check` |
| 367-377, 491-496 | after policy validation removes the budget alternative, these need cancellation between two phase gates; the durable signal is earlier and a sleep-based test would measure a race | the same preflight cancellation control, plus `a_review_phase_that_answers_nothing_degrades_to_analysis_only` for the reachable review update |
| 423-432, 965-970, 1047-1050 | legacy wall-clock / final-reserve arms: `Configuration::validate` admits only v3, v3 always has an inactivity timeout, and `phase_timeout_ms` then returns `Ok(None)` | `fusion::tests::no_reachable_policy_runs_without_an_inactivity_timeout` |
| 547, 552, 563, 570, 643-646, 1198 | plain-prose synthesis is dead by construction: every non-empty analysis packet carries `support:<participant>`, so audit is required; an empty analysis set fails before synthesis | `deliberation::tests::single_advisor_and_consensus_without_a_map_still_require_support_dispositions` and `a_mapped_issue_is_numbered_and_a_reviewed_run_completes_full` |
| 869, 1277 | the panel stop must become true between worker creation and the next attempt/generate call; the default fixture observes it only while output is in flight | `a_panel_past_its_configured_deadline_stops_the_participants_it_waits_for` and this round's running-child deadline test |
| 872-881 | the second provider check at attempt 0 has no intervening `await`; another panel worker must open the circuit in that window | `an_open_panel_circuit_is_skipped_before_any_prompt_is_dispatched` |
| 885-895 | with wall deadlines gone, this is a terminal transition between retry attempts; it is not a separately injectable budget result | `a_transport_failure_on_the_probe_waits_before_its_one_retry` plus the preflight cancellation control |
| 1024, 1026 | retaining partial text needs a failed analysis/review attempt whose last assistant text is non-empty; the phase mock returns empty text on its failed attempts | `a_failed_participant_is_retried_before_the_panel_concludes` covers successful retain/retry |
| 1117, 1121, 1123 | terminal-after-abort polling requires the Agent to change the child state after `abort`; the phase mock keeps its scripted `running` answer, so the measured sibling is the five-second refusal | `a_panel_deadline_refuses_a_child_that_is_still_running` |
| 1247, 1252 | an unvalidated generation-0 report needs different original and repair answers inside one attempt; the mock binds phase answers per attempt, not per report generation | `fusion::reports::tests::a_failed_repair_keeps_the_original_report_and_says_why` |
| 1376, 1377 | the completed child must omit `text`; the phase mock always supplies the field, while its empty-string control reaches the following empty-response arm | `an_empty_report_is_retried_once_and_then_fails_the_panel` |

### 39.3 The other ranked files: every remaining row is C

| file:line | mechanism | positive control |
|---|---|---|
| `git_history.rs:273, 353, 356, 360-362, 367-368, 373, 694` | missing-git/deadline/output-cap propagation needs a process-wide fake `PATH` beside the real-git tests; `try_wait` failure itself is OS injection | `a_missing_git_and_a_refused_spawn_each_have_their_own_sentence`, `a_pipe_past_the_limit_is_drained_marked_and_cut_at_the_limit`, `a_history_git_cannot_walk_is_reported_in_gits_own_words` |
| `git_history.rs:478` | Git 2.50.1 inside `.git` exits 128, already handled at 471; a successful `rev-parse` with `inside == false` was not produced | `a_plain_directory_is_not_a_repository` |
| `git_history.rs:580` | compatibility arm for gits that error on an unborn branch; this git succeeds with empty output | `a_fresh_repository_has_a_name_and_no_commits` |
| `git_history.rs:652` | `for-each-ref` must fail independently after the log walk succeeded; there is no separate ref-read fault seam | `a_ref_read_that_fails_answers_no_refs_rather_than_an_error` |
| `git_history.rs:827-828, 1005` | defensive graph invariants: `draw` pops trailing empty lanes, and an opened column is already inside `lanes.len()` | `a_merge_that_names_an_ancestor_twice_draws_the_ancestor_once`, `a_tip_that_is_not_waited_for_fills_the_leftmost_hole` |
| `git_history.rs:879-880` | closing-brace attribution for the covered empty-lane arm | the same duplicate-parent graph control |
| `shadow_review/snapshot.rs:51` | every `ShadowRepo::run` checks the same stopping flag during candidate discovery; closing admission before `capture` fails earlier, so this row needs a stop precisely after those subprocesses and before the candidate loop | `shadow_review::process::tests::a_cancelled_command_never_starts_its_child` and `capture_handles_oversized_too_many_and_too_many_bytes` |
| `shadow_review/snapshot.rs:450` | tracing-field attribution: the subscriber observes `paths == 3`, while llvm-cov still assigns zero to the field-expression row | `stage_warns_with_the_candidate_count_when_a_pathspec_matches_nothing` |
| `remote_peer/runtime.rs:213, 215` | the feature-join/length expressions are tracing fields inside the already-tested connected branch; the report does not credit their rows | `pairing_a_link_connects_and_reports_the_host` with an enabled subscriber |
| `future_login.rs:407-410, 546-550, 552-553, 555` | tracing format arguments at the retry/transport callsites; the status/result behaviour is independent of those field rows | `poll_retries_transient_http_status`, `poll_network_error` |
| `future_login.rs:419-420` | reqwest 0.13 mapped both a truncated `Content-Length` body and a malformed chunked body to the decode/`malformed` arm in measured probes; send failures return earlier at 395-397, so no default HTTP fixture reaches this retryable-JSON-error guard | `poll_parse_error` and `poll_network_error` |
| `remote_host/business/providers.rs:52-58, 81-87` | `serde_json::to_value` on `ThinkingLevelProbeOutcome` / `ProvidersView` is infallible for their strings, bools, options and vectors; only the `Err` reply is dark | the `Ok` arms at 49-50 and 78-79, plus `a_malformed_thinking_level_probe_is_refused_before_the_agent` |
| `remote_host/business/catalog.rs:158-160` | `fork_agent_session` refuses an empty returned session and creates the child with a non-empty session id, so `Ok(new_thread_id)` cannot produce this guard | `fork_session_creates_and_reports_the_child_conversation` and `agent_bridge::session::tests::fork_error_paths` |
| `remote_host/business/catalog.rs:176-182, 184` | the new thread must disappear or the store must fail after the multi-write fork returns but before `get_thread`; that is a race/fault seam, not a state the successful fork fixture can leave | the happy fork control and `a_fork_whose_source_lookup_fails_is_not_reported_as_a_missing_source` for the pre-fork error sibling |

### 39.4 `remote/test_support.rs`: all 95 remaining rows are C fixture surface

No `*_for_test` forwarder was called to buy coverage. The following exact sets close the file's 95-row
accounting; their controls exercise the real caller or the healthy sibling, not a test of a mock's canned
answer for its own sake.

| lines | mechanism | positive control |
|---|---|---|
| 97-103, 107, 109-115 | fixture-label/supervisor diagnostics read only by the separately launched host fixture; the in-process default lane does not evaluate that child-source string | `remote_peer::multi_host_tests::one_desktop_app_connects_to_several_headless_hosts_at_once` |
| 497-507, 509-512, 514-519, 521-531, 533-542 | `reconnect_secure_channel` is the broker-backed IK handshake, auxiliary-only under the default-run rule | `remote::real_network::real_network_failure_paths` (auxiliary) |
| 559-561 | `RecordingSink::is_empty` has no default caller; `only`/`last` are the used assertions | this round's malformed-provider test |
| 1208, 1213 | non-macOS `cfg!` answers inside the sandbox mock on this macOS run | `agent_bridge::queries::probe_tests::the_sandbox_probes_ask_the_agent_and_map_its_answer` |
| 1225-1232 | the mock's default thinking-level verb has no default caller; business tests script the verb or reject before it | `agent_bridge::config::tests::a_thinking_level_probe_forwards_the_request_and_keeps_a_refusal_as_an_answer` |
| 1280-1282, 1284-1295, 1297-1300 | the default `get_reasoning` verb is replaced by command-specific scripts in its end-to-end test | `remote::commands::bridge_tests::get_reasoning_is_reachable_only_for_a_client_that_declared_lean` |
| 1597 | the publish ring must exceed 2 048 retained packets before `pop_front` | `remote::test_support::tests::dropping_the_broker_closes_its_accepted_connections` covers the live ring |
| 1639 | timeout-description ellipsis needs a packet longer than 240 chars in the failure diagnostic | the same broker control for ordinary descriptions |
| 1803 | the no-packet arm is inside an assertion's timeout message; successful waits never evaluate it | `remote_peer::runtime_tests::catalogue_reads_are_stamped_with_the_host_and_its_pair` |
| 2122-2123 | fixture teardown closed the connection before its INFO write; aborting the writer is that race's cleanup | `dropping_the_broker_closes_its_accepted_connections` |
| 2636 | lock-order scanner's violation push is failure-only for the real source tree | `remote::test_support::tests::the_lock_order_scan_flags_an_inverted_body` |

### 39.5 The network family remains OPEN

`remote/real_network.rs` **760**, `remote/download_tiers_network.rs` **435**, `remote/verify_e2e.rs`
**96**, and `remote/relay_e2e.rs` **68** are unchanged from before: **1 359 production `DA:0` rows**.
They were not edited, no ignored case was run, and no broker was started. Their only positive evidence
remains auxiliary, so rule 2 keeps them **OPEN**, not C and not covered.

### 39.6 Recompute

```sh
python3 scripts/coverage/line-classes.py \
    --default coverage/2026-12/host49/before.info \
    --filter host/src --repo <a checkout of 2fea32d8c> \
    --json coverage/2026-12/host49/before-metric.json --per-file
python3 scripts/coverage/line-classes.py \
    --default coverage/2026-12/host49/default.info \
    --filter host/src --repo . \
    --json coverage/2026-12/host49/metric.json --per-file
```

`before-metric.json` was produced before the first source edit, so the before lcov is read against the
base it measured. `line-diff.txt` is the all-file missed-line-set comparison. The recipe, toolchain
selection and intermediate non-metric probes are in `coverage/2026-12/host49/run.txt` and `env.txt`.

### 39.7 The gates

`cargo fmt -p future-host --check` clean; `cargo clippy -p future-host --all-targets -- -D warnings`
clean (34.81 s); `make check-docs` clean (427 docs, strict pending and channel matrix included).
The instrumented default run is the 2 606-test pass above. Two consecutive plain
`cargo test -p future-host --lib` runs at default parallelism are also green: **2 606 passed / 0 failed /
15 ignored**, 541.24 s and 503.54 s. Logs are `coverage/2026-12/host49/gate-1.log` and `gate-2.log`;
there was no concurrent cargo test in this worktree. `target/llvm-cov-target` was removed after every
measurement.
