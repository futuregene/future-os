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

**Status: not complete, and this file claims no completion.** After four waves
the lane measures **2480** `DA:0` lines of 90 179 executable lines (97.250 %),
down from **6678** at the start (**4198 lines closed**). Of the remainder, the
round-1 classification puts **173** in `error-edge` (§4.1) and **8** in the
`future-fd` platform/assertion rows (§4.2, §4.3); the rest is **OPEN** —
coverable work with no waiver. An OPEN row is not a waiver: it is work, and the
count is the size of it.

The two package crates that dominated the lane have come down by 88 %:
`packages/remote-client` 2144 → **385**, `packages/remote-server` 3669 →
**1230**. What is left there is no longer "no harness at all" — it is specific
decision arms inside files that now have one (§3.2, §3.3, §3.4, §4.4).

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

Round 4 hit the same class of flake once: the first lane run exited **101** with
no failure line captured (the runner's `head` truncates its own grep), and the
immediate re-run of the identical command — `lane.sh lane-final2` — was
**tests exit 0** in 142 s with the report written. Both crates touched by the
round were green in scoped runs before and after (server 247 passed / 5
ignored, client 125 passed). The lcov quoted below is the green run's.

## 2. Numbers

Four snapshots, each a full 16-crate `cargo llvm-cov` run, plus round 4. `base`
is the campaign's starting measurement (`rest3/before.info`, taken from round 2's
worktree before any of that round's edits); `r1`, `r2`, `r3`, `r4` are the four
waves' results.

| crate | base | r1 | r2 | r3 | r4 | closed (base→r4) |
|---|---:|---:|---:|---:|---:|---:|
| `channels` | 26 | 26 | 26 | 26 | 26 | 0 |
| `orchestration/fusion` | 130 | 131 | 130 | 130 | 130 | 0 |
| `orchestration/goal` | 175 | 175 | 175 | 175 | 175 | 0 |
| `orchestration/tasks` | 6 | 6 | 6 | 6 | 6 | 0 |
| `packages/app-settings` | 13 | 13 | 13 | 13 | 13 | 0 |
| `packages/app-workspaces` | 25 | 25 | 25 | 25 | 25 | 0 |
| `packages/config` | 0 | 0 | 0 | 0 | 0 | 0 |
| `packages/fd` | 8 | 8 | 8 | 8 | 8 | 0 |
| `packages/http` | 58 | 58 | 58 | 58 | 58 | 0 |
| `packages/logging` | 38 | 38 | 38 | 38 | 38 | 0 |
| `packages/relay-endpoint` | 66 | 66 | 66 | 66 | 66 | 0 |
| `packages/remote-client` | 2144 | 2144 | 1777 | **438** | **385** | 1759 |
| `packages/remote-protocol` | 1 | 1 | 1 | 1 | 1 | 0 |
| `packages/remote-server` | 3669 | 3669 | 1756 | **1546** | **1230** | 2439 |
| `packages/rpc` | 319 | 319 | 319 | 319 | 319 | 0 |
| **total** | **6678** | **6679** | **4398** | **2849** | **2480** | **4198** |

Executable lines 89 432 → 90 179; line coverage **92.533 % → 97.250 %**. Files
with any miss 94 → **93**.

Per wave: round 1 closed 176 (6855 → 6679, measured on a slightly different
executable total), round 2 closed 2280, round 3 closed **1549**, round 4 closed
**369**.

The `packages/` subtree on its own: 6341 at the start, **2512** after round 3,
**2143** after round 4 (`prefixes.py`). Round 3's own files, `DA:0` before →
after:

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
`r3` column of §2.

| crate | open | state and next step |
|---|---:|---|
| `packages/remote-server` | 1230 | `commands.rs` (**216**: `handle_command_inner` 38, `handle_pair_handshake_confirm` 25, `send_binary`/`encode_page_frame` 30, and the retire/resubscribe arms of `command_loop_with_ready` 53 — see §4.5 for why the last group is class A), `supervisor/start.rs` (**211**: `spawn_web_reconnect` 44 needs `executor.validation_enabled()` and a failing `bind_validation`; the rest is `start_slot`/`watch_generation` cooldown and early-return arms), `supervisor/transport.rs` (95), `transfer.rs` (93), `supervisor/status.rs` (92), `commands/test_support.rs` (87 — two forwarders, both called; the rest of the file was deleted in round 4), `supervisor/publisher.rs` (69: `catalog_loop`'s paged/cooldown arms, and `publish_event`'s queue-full arm, which needs a saturated `event_tx`), `fake_broker.rs` (50, test-only code inside a measured crate), `supervisor/shutdown.rs` (38), `lean.rs` (32), `services.rs` (26). |
| `packages/remote-client` | 385 | `runtime.rs` (**257**): the `*_for_test` seams (~90 one-line forwarders whose only caller is a test — class C in §4.5), `on_transport_failure` 19, `handle_push` 17, `apply_visible_lane` 16, `renew_lapsed_offline_grants` 16, `send_request_bound`/`request_at` 20; `session.rs` (71: `Session::for_test` 16, `exchange`/`exchange_for_test` 17); `transfer.rs` (36: the three `*_for_test` seams); `host.rs` (15/15). |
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
  for rounds 2 and 3, `.worktrees/cov2-rest4` for round 4), merged into
  `dev-huichen` by the supervisor and not pushed from a task.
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
