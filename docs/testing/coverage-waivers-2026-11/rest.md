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

**Status: not complete, and this file claims no completion.** The lane measures
**6679** `DA:0` lines of 89 613 executable lines (92.547 %). Of those, **173** are
`error-edge` artifacts with per-line evidence, **8** are the `future-fd`
platform/assertion rows below, and **6506** are **OPEN** — coverable work with no
waiver. An OPEN row is not a waiver: it is work, and the count is the size of it.

This wave closed **176** lines (6855 → 6679). The bulk of what remains (5813
lines, 87 %) is `packages/remote-client` and `packages/remote-server` — 3981-line
and 1895-line files whose supervisor/session/transfer halves have no test harness
at all yet; that is the next wave's subject, not a waiver's.

## 1. How this lane is measured

```bash
cd /Users/geilige/future-os
./coverage/2026-12/rest/run-cov.sh          # writes coverage/2026-12/rest/before.info
./coverage/2026-12/rest/run-after.sh        # writes coverage/2026-12/rest/after.info
python3 coverage/tools/lcov-missed.py coverage/2026-12/rest/after.info \
    --filter channels/src --filter orchestration/ --filter packages/ \
    --json coverage/2026-12/rest/after-missed.json
python3 coverage/2026-12/rest/classify.py coverage/2026-12/rest/after.info \
    .worktrees/cov2-rest --json coverage/2026-12/rest/after-classified.json
```

Both scripts sanitize the environment first (`PATH` pinned to the 1.99.1
toolchain, every `CARGO*` variable unset, `HOME` under the worktree,
`ulimit -n 8192`): a stray `CARGO_TARGET_DIR` or a Homebrew `rustc` on `PATH`
silently measures a different build, and `HOME` decides where the stores a test
opens actually live.

**The after run uses `--no-fail-fast`.** `future-channel`'s `channel_bin`
integration target failed **once** under this machine's load (four other
coverage lanes were running; the crate's process tests bind loopback ports),
which without the flag aborts the target and leaves a truncated report. Measured
in isolation immediately after: **16 passed, 0 failed**. The assertion was not
touched and no `#[ignore]` was added — the fix is in how the measurement is
invoked, which is the documented rule for this campaign
(`docs/testing/module-goal.md` §1).

## 2. Numbers

| crate | before | after | closed | of the after: `error-edge` | open |
|---|---:|---:|---:|---:|---:|
| `channels` | 26 | 26 | 0 | 4 | 22 |
| `orchestration/fusion` | 240 | 131 | 109 | 23 | 108 |
| `orchestration/goal` | 175 | 175 | 0 | 33 | 142 |
| `orchestration/tasks` | 14 | 6 | 8 | 5 | 1 |
| `packages/app-settings` | 27 | 13 | 14 | 11 | 2 |
| `packages/app-workspaces` | 34 | 25 | 9 | 11 | 14 |
| `packages/config` | 18 | **0** | 18 | 0 | 0 |
| `packages/fd` | 23 | 8 | 15 | 0 | 8 |
| `packages/http` | 58 | 58 | 0 | 9 | 49 |
| `packages/logging` | 38 | 38 | 0 | 4 | 34 |
| `packages/relay-endpoint` | 66 | 66 | 0 | 1 | 65 |
| `packages/remote-client` | 2144 | 2144 | 0 | 13 | 2131 |
| `packages/remote-protocol` | 4 | 1 | 3 | 1 | 0 |
| `packages/remote-server` | 3669 | 3669 | 0 | 37 | 3632 |
| `packages/rpc` | 319 | 319 | 0 | 21 | 298 |
| **total** | **6855** | **6679** | **176** | **173** | **6506** |

Line coverage over the lane's 89 613 executable lines: **92.293 % → 92.547 %**.

`channels` is unchanged on purpose: its 8 known rows are the round-2b ledger in
`docs/architecture/channels-test-coverage.md` §10.4 (`imessage.rs` 282,
`mattermost.rs` 527, `slack.rs` 733, `qq.rs` 626, `outbox.rs` 210,
`test_support.rs` 770, `feishu/mod.rs` 95, `dingtalk/mod.rs` 94 — that
measurement's line numbers), and this wave did **not** re-classify them. The
other 18 are error-edge artifacts and OPEN rows; no test was written for the
session-loop `None` arm, which that ledger pins as unreachable (a server that
drops the socket without a close frame ends the stream as `Err`, not `None`).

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

## 4. Residual rows, by class

### 4.1 `error-edge` — 173 lines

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

### 4.4 OPEN — 6506 lines, by crate

No waiver is claimed for any of these; each is coverable work. Counts are the
`open` column of §2.

| crate | open | state and next step |
|---|---:|---|
| `packages/remote-client` | 2131 | `runtime.rs` (1234), `session.rs` (549), `transfer.rs` (325). No harness drives a client against a real host yet: next wave needs the `remote-server` fixture plus a client runtime loop. |
| `packages/remote-server` | 3632 | `commands.rs` (806), `supervisor/{start,publisher,transport,shutdown,status,context,runtime}.rs` (2213), `secure.rs` (85), `events.rs` (66), `lean.rs` (34). The crate ships `test_support` (`commands/test_support.rs`, itself 98 uncovered): the supervisor's start/shutdown state machine is the first target. |
| `packages/rpc` | 298 | 16 files, each with one or two untested helpers (`supervision.rs` 55, `storage.rs` 39, `transport.rs` 36, `history.rs` 26, `shell_result.rs` 25, `content_body.rs` 24, `content_range.rs` 18, `connection.rs` 21, `encode.rs`/`decode.rs` 25, `tool_arguments.rs` 16). Mechanical: one test per file. |
| `orchestration/goal` | 142 | `console.rs` (74) plus 15 integration suites' worth of edge arms; the crate has 70 test files already, so this is thin per-file work. |
| `orchestration/fusion` | 108 | `files.rs` (51: snapshot write/read edges), `resilience.rs` (38), `store.rs` (32), `config.rs` (12), `types.rs` (13). |
| `packages/relay-endpoint` | 65 | The custom-DNS branches of `for_connect` need `future_http::dns::is_custom()` to be true, and that plan is a process-global `OnceLock` built from the environment at first use (`packages/http/src/dns/mod.rs:141`). Re-planning it in-process would need `set_var`, which the house rules forbid, so **this needs a seam** (`for_connect_with(plan, …)`) rather than a test. The TLS verifier methods (240–262) need a real handshake. |
| `packages/http` | 49 | `dns/query.rs` (23: DNS packet edge cases — malformed/truncated responses are constructible from bytes), plus resolver branches behind the same global plan as above. |
| `packages/logging` | 34 | `lib.rs` (30) is `prepare()`/`FileGuard` around a process-global `STATE: OnceLock` installed once per process: the `verbose` profile arm and the failure arms cannot be reached in a process that already prepared. Needs the same seam treatment, or a dedicated test **binary** per arm (the pattern `remote-protocol/tests/no_sink_diagnostics.rs` uses). `file.rs` (5) is `RollingFile`'s remove/rename error arms. |
| `packages/app-workspaces` | 14 | `329–332` is the concurrent-create adoption path (needs a racing writer at the exact moment the `INSERT … WHERE NOT EXISTS` reports 0 rows); `618` is a `_ => unreachable!` arm whose match only sees the two variants the code above returned. Both need a seam or are unreachable by construction; recorded here rather than waived because the evidence is a reading of the code, not a measurement. |
| `channels` | 22 | 8 rows are the round-2b ledger (`docs/architecture/channels-test-coverage.md` §10.4) and are **not** re-classified here; the rest are error-edge and small OPEN arms in `bridge/{queue,sink}.rs`, `config.rs`, `lib.rs`, `test_support.rs`. |
| `packages/app-settings` | 1 | `473`: the non-`NotFound` IO error of the restore-sentinel `symlink_metadata` — needs a parent directory this process cannot stat. |
| `orchestration/tasks` | 1 | `kernel.rs:501`: `local_slot`'s `None` after `MAX_GAP_DAYS`. A civil DST gap is one day by construction; no `chrono-tz` zone has a multi-day gap, so the loop bound is defensive. Evidence is a property of the data, not a measurement — recorded as OPEN, not waived. |

## 5. What was deliberately not done

- **No `assert!(true)`, no `#[ignore]`, no `--test-threads=1`, no relaxed
  assertion, no product-semantics change.** Two tests were rejected during this
  wave because they would have been coverage theatre: a test of the
  session-loop `None` arm (pinned unreachable in the channels ledger) and a test
  that merely calls `limits()` to bump a counter.
- The `future-fd` child-process pattern (`reexec_test`) was reused rather than
  inventing a new isolation scheme: the limits are process-global and a lowered
  hard limit cannot be raised again.
- Nothing was edited in the main worktree; every change is on `test/cov2-rest`
  in `.worktrees/cov2-rest`.
