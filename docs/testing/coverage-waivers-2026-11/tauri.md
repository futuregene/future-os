# tauri (`desktop/src-tauri`) — 2026-11 coverage waivers

**Metric A** — a line counts as uncovered iff its LCOV record is `DA:<line>,0`. The llvm-cov
summary's `Lines` column is not the acceptance number.

**Lane** — `desktop/src-tauri` (crate `futureos`). Two legs, both `--features test-support`:
`cargo llvm-cov -p futureos --lib` (the default `gui` feature) and the `harness = false`
main-thread driver `cargo llvm-cov -p futureos --test gui_main_thread_drive`. The lib is a
single target, so this is the whole crate's unit-test surface — there are no integration
binaries beyond the driver.

**Last measurement**: round 20 (2026-12-10) on branch `test/cov2-tauri11` cut from `348357c80` —
**544 → 529** `DA:0` (§16), both legs, `FUTUREOS_DRIVE_SETTLE_SECS=70`,
`FUTUREOS_DRIVE_RECOVERY_SECS=45` and the round's new `FUTUREOS_DRIVE_INSTALLED_APP=1`. Fourteen of
the fifteen lines are code (the platform adapters, the production update wrappers, and the three
`APP_HANDLE` arms); the fifteenth is the `terminal/server.rs:553` fluctuation this ledger tracks.
Round 19 (2026-12-10) on branch `test/cov2-tauri10` at `063e0dab9` + this round's case — **544 → 544**
`DA:0` (§15): no product line moved, and the one line that appeared to be
cleared in an earlier run of the same tree was the `terminal/server.rs:553` fluctuation. The round's
substance is the line-by-line judgement of every remaining small file (§15.2) and the measured finding
that an `async` command's `#[tauri::command]` attribute line is not countable even when the wrapper
runs (§15.3). Round 18 (2026-12-10) on branch `test/cov2-tauri9` at `e38482177` + this
round's tests — **551 → 544** `DA:0` (§14), both legs, `FUTUREOS_DRIVE_SETTLE_SECS=70` +
`FUTUREOS_DRIVE_RECOVERY_SECS=45`. That 551 is round 17's 550 plus the `terminal/server.rs:553`
fluctuation, because this tree contains round 17's test; §14.1 does the accounting line for line, and
also records that the rebase's five `#[cfg]` attribute lines in `update.rs` were measured as
non-executable. Round 17 (2026-12-10) read **551 → 550** `DA:0` (§13) and re-measured 550 by its
machine gate. The 551 it starts from is
round 16's `final.info` line for line (§13.1), so the delta is code. §13.2 corrects §12.5: the
`tracing` field line is a region-attribution artifact (41 of the lane's 550, measured), not a disabled
event. Round 16 (2026-12-10) read **560 → 551** (§12), both legs, `FUTUREOS_DRIVE_SETTLE_SECS=70` +
`FUTUREOS_DRIVE_RECOVERY_SECS=45`. The 560 it starts from is round 15's `final.info` line for line
(§12.1), so this delta is code; §11.1's fluctuation (the eight `agent_supervisor.rs` quit-path lines)
was dark in both runs and cancels. Round 15 (2026-12-10) read **600 → 560** (§11) from a 600
baseline that sits 8 above round 14's 592 (§10) for those same eight lines. Round 13 (2026-12-09, `4a24f744d`) read **655 → 625** (§9); its 625 is 7 above this round's *before*
on the same knob, for the two interleaving reasons §10.1 lists line for line. Round 12's span — the
lane entered it at **689** and its ladder read 678 / 661 / 655 at the 2 s / 12 s / 70 s points — is
§8.1. §6 also corrects the command below. The wave 6-11 numbers in §1-§5 came from
`test/tauri-cov2`, rustc **1.99.1** (`rust-toolchain.toml`), `ulimit -n 8192`, raw profiles
deleted first (`--no-report` accumulates). Artifacts (gitignored) in `coverage/2026-11/tauri/`:
`wave14-lcov.info` (the numbers quoted below; wave 13 re-measures wave 11's tests on the base
that landed under them, `d3b2c58fd`, and wave 14 is the same run repeated after the rebase onto
`9f6722e22` — identical per file and for the lane, and no `desktop/src-tauri` source changed
between the two bases),
`wave14-lib.log` / `wave14-driver.log` / `wave14-report.log`, the run script `wave14.sh`, the
per-wave records `wave6.md` (waves 6-7), `wave9.md` (waves 8-9) and `wave11.md` (waves 10-11), the
classification `classification.md`, and the diff tools `diff_lane.py` / `da0_lane.py` /
`da0_lines.py` / `da0_file.py`.

`da0_file.py` takes **one** file by its whole record path; `da0_lines.py` matches a suffix, which
silently unions `desktop/src-tauri/src/lib.rs` with `host/src/lib.rs` and `packages/*/src/lib.rs`
(546 lines against the real 48). Quote `da0_file.py` for a per-file row.

```bash
# One measurement, both legs, fresh profiles (the script does the rm for you).
coverage/2026-11/tauri/wave14.sh
python3 coverage/2026-11/tauri/da0_lane.py  coverage/2026-11/tauri/wave14-lcov.info           # lane total
python3 coverage/2026-11/tauri/da0_file.py  coverage/2026-11/tauri/wave14-lcov.info \
        desktop/src-tauri/src/lib.rs                                                         # per line, one file
cargo test -p futureos --lib                                  # gate: 423 passed, ulimit -n 8192
cargo test -p futureos --test gui_main_thread_drive --features test-support
```

## 1. Where the lane stands

| | `DA:0` | note |
|---|---:|---|
| baseline (wave 1, `05a260c6f`) | **1427** | `coverage/2026-11/rust/tauri-lcov.info` |
| wave 5 (`963`) | 963 | preparation chain moved into the driver |
| wave 6 | **864** | the real update worker end to end (−99) |
| wave 7 | **819** | worker failure arms, `confirm`, `update_process` refusals (−45) |
| wave 9 (first measurement) | 639 | the transfer commands, the host-event sink, the two open update items (−180), on the pre-`a8669c8b3` base |
| wave 10 | **638** | the same tests after `a8669c8b3` landed under them; per-file identical except the interleaving line below |
| wave 11 | **635** | one arm of each update wrapper that a mock can reach; the rest of `update.rs` classified per cluster in §2.8 (the first round that measured its own unreachability instead of asserting it) |
| round 9, `wave14-lcov.info` | **624** | the supervisor's fault / login-gate / quit-confirmation arms and `run()` itself, at the **default** driver settle window (2 s) |
| round 9, `wave15-lcov.info` | **608** | the same tests with `FUTUREOS_DRIVE_SETTLE_SECS=12`: the app now outlives the watchdog's first 3 s sleep, so its loop body runs (§2.9.1) |
| round 9, `wave16-lcov.info` | **604** | settle 70 s: the watchdog reaches `Attached::Stable` (60 s, `STABLE_AFTER`) and `confirm_update_startup` runs (§2.9.1). **Quote this one for the round**, with the knob named; a plain suite run still reads 624 |
| round 9, `wave17-lcov.info` | **606** | the same tests and the same knob on `72d870b14` — the base the branch was rebased onto after `fix/win-desktop-cases` landed. The +2 against `wave16` is that merge's own lines (`ipc_harness.rs` +1, `update_journal.rs` +1), in files this round does not touch; `agent_supervisor.rs` 63, `lib.rs` 44 and `update.rs` 187 are identical on both bases. **Quote this one**: it is the first measurement on a base another session's work has landed on |

The lane is **not** at per-line 0 and does not claim to be. What it does claim: every remaining
line in the files this table covers is either registered below or named as a work item in §4;
nothing in §2 is claimed as "covered". **The per-file table below is the wave-17/round-9 state;
§10 now records `update.rs` 172, `update_adapters.rs` 7 and `update_macos.rs` 2 on the current
tree.**

| file | `DA:0` | disposition |
|---|---:|---|
| `src/commands/update.rs` | 187 | §2.8 — every cluster classified; 129 of them are a **product decision** (§2.8.1) |
| `src/agent_supervisor.rs` | 63 | §2.9 — the watchdog's remaining states, the cfg(test) login constant, the recovery flag and two dialog answers |
| `src/lib.rs` | 44 | §2.6 registered (real handle / mock-always-Ok / startup) + the menu and close handlers |
| `src/terminal/server.rs` | 56-57 | known ±1 fluctuation (§2.5) + interleaving-dependent test arms; `wave16` reads 57 |
| `src/main.rs`, `src/terminal/pty.rs`, … | 429 | work items (see `classification.md` for the wave-1 bucket split) |
| `src/commands/history_transfer.rs` | 2 | 1 measured-unreachable command arm (§2.7) + 1 scaffolding arm |
| `src/commands/update_journal.rs` | 12 | 2 real items (§4.2) + attribution (§2.4) |
| `src/commands/update_process.rs` | **0** | closed in wave 9 (§4.1) |
| `src/commands/update_macos.rs` | 5 | 3 registered (§2.1) + 2 attribution (§2.4) |
| `src/commands/update_adapters.rs` | 15 | platform facades the worker leg reaches only on another OS |

## 2. Registered waivers

Codes used by this lane (the other lanes' `W*` codes are listed in their own files):

- `T1` — **production-only entry**: the unit derives its input from `current_exe()` being inside
  a built `.app`. A test process is never that, and no seam may change the production path to
  make it so.
- `T4` — **attribution artifact**: the statement demonstrably ran (its neighbours read `DA>0`,
  and its observable effect is asserted elsewhere), but this line's own record stays `0`.
- `T5` — test code whose body only runs when an assertion fails.
- `T6` — **environment-bound arm**: the error the line handles cannot be produced in a test
  process on the platforms CI runs (the syscall returns a *different* errno, or the mocks
  always succeed). Coupled with a positive control stating what *is* produced.

### 2.1 `src/commands/update_macos.rs` — `T1`

| line | code | mechanism (citation) | positive control | pinned by |
|---|---|---|---|---|
| 86-88 | `T1` | `Prepared::new` → `Self::prepare_at(bytes, operation, bundle()?)`, and `bundle()` is `tauri_plugin_updater::extract_path_from_executable(&current_exe())` (`update_macos.rs:11-17`): from a test binary it refuses, which is why the chain behind it takes the path as a parameter (`prepare_at`, `update_macos.rs:74-80`) | run the driver from a staged `.app` whose `current_exe()` is inside it — every line behind `prepare_at` then runs, and already does in the libtests | `prepared_case`-based libtests (`a_payload_must_hold_exactly_one_application_bundle` …) cover `prepare_at`; `production_hands_the_prepared_bundle_to_this_executable` pins the only thing `new` adds, `bundle()` |
| 187 | `T1` | `None => update_helper_program()?` — the production hand-off target; every test path passes `Some(helper)` (`prepare_with`, `update_macos.rs:118-146`), and the `None` caller is `Prepared::new` (line 86) | same `.app` host as above | `production_hands_the_prepared_bundle_to_this_executable`; deliberately **not** written as `helper.map_or_else(...)`, which would mark the line covered while the production arm never ran (wave5 §5.1) |
| 376-378 | `T1` | `confirm(id)` = `confirm_at(&bundle()?, id)`: the production wrapper, whose path again comes from `current_exe()` | a confirmed installation inside a real `.app` | `confirm_at` itself is covered by the driver's confirm step (10/10 check "a confirmed installation removes the staging directory it kept for rollback"); the wrapper adds only `bundle()` |

### 2.4 `src/commands/update_macos.rs` — `T4`

| line | code | mechanism | positive control | pinned by |
|---|---|---|---|---|
| 285 | `T4` | the `)?);` of `drop(Prepared::prepare_with_helper(...)?)` in `prepare_and_drop` — llvm attributes the multi-line call's closing line to the `?` *error* path, which cannot run on success | make `prepare_with_helper` fail after the operation begins | `prepare_and_cancel_update_for_tests` ran green in the driver (wave5 §4.2: "a prepared update that is cancelled leaves no staging directory either") — the call executed, its effect is asserted |
| 387 | `T4` | the closing brace of `confirm_at` | — | same as above: the driver's confirm step fails if this body does not run |

### 2.5 `src/terminal/server.rs` — the known ±1

`DA:0` here moves by one line between identical runs (56 ↔ 57). The two real-shell end-to-end
fixtures answer a shell's cursor query and read frames on an **interleaving**: which match arms
and which DSR branch execute depends on how the shell splits its output across reads. Measured
both directions (`wave5-lcov.info` 56 → `wave6-lcov.info` 57 → `wave7-lcov.info` 56) with no
change to the arms in between; wave5 §5.2 recorded the same family earlier. Round 9 measured the
same file at **57** with the driver's 2 s settle (`wave14-lcov.info`), **55** at 12 s
(`wave15-lcov.info`) and **57** again at 70 s (`wave16-lcov.info`) with no test touching it — the
interleaving responds to the settle window, which is one more reason to quote the run.

This is **not** registered as a waiver — the lines are reachable — but a round that quotes this
file's number should quote the run it came from, not the field.

`src/lib.rs:808` belongs to the same family and was measured on both sides: the drain loop's
100 ms idle arm read `DA>0` in `wave8-lcov.info` (47 lines, no test had ever started the thread)
and `0` in `wave9-lcov.info` (48), because wave 9's event case is the first to start it. Nothing
in the arm changed — and `wave10-lcov.info` has it back at `DA>0` (47), which is what a ±1 looks
like.

### 2.6 `src/lib.rs` — `T1` / `T6`

`present_host_event` is the only sink `future_host::events::attach` registers, so the case list in
`gui::host_event_tests` covers all eleven variants and asserts the one that has a payload-free side
effect (the runtime revision only advances inside `emit_thread_runtime_updated`). The remaining
lines in the file:

| line | code | class | mechanism | positive control |
|---|---|---|---|---|
| 133 | `activate_main_window(app)` in the `ControlClaimed` arm | `T1` | reads the process-global `APP_HANDLE`, whose only writer is `run_with`'s setup; the handle has no reset, so a test may not set it | `activate_main_window` itself is covered both ways (`activate_main_window_restores_shows_and_focuses_the_main_window`, `…tolerates_a_missing_main_window`) |
| 526, 817 | `handle.emit(…)` inside the `APP_HANDLE` arms | `T1` | same global | `emit_tasks_updated` / `emit_runtime_updates_on` bodies are covered through their `_on(handle, …)` siblings; `the_emit_entry_points_are_noops_before_a_window_exists` pins the `None` half |
| 168, 171, 200 | `unminimize` / `show` / `set_focus` error arms | `T6` | the mock runtime answers `Ok(())` to all three (`tauri-2.12.5/src/test/mock_runtime.rs:695-707`) | `activate_main_window_restores_shows_and_focuses_the_main_window` runs the `Ok` half on the same window |
| 892-948 (the menu handler's body) | `activate_main_window`, the `open-settings` / `menu-command` emits, the webview reload | `T1` | a `Builder::on_menu_event` listener is dispatched only from `RuntimeRunEvent::UserEvent(EventLoopMessage::MenuEvent)` (`tauri-2.12.5/src/app.rs:2755-2771`), which `muda` posts through the event-loop proxy (`app.rs:2520-2522`). The mock runtime's `EventProxy::send_event` returns `Ok(())` and **drops** the event (`src/test/mock_runtime.rs:1158-1165`), so no menu event can reach a listener on a mock app — measured, not inferred from "needs a real handle" | `gui_builder::<MockRuntime>()` is built by `quit_admission_closed_before_the_ready_event_withholds_the_window_work` (`lib.rs:2787`), so the *registration* is covered; only these bodies are not |
| 933, 937, 939-948 (the window handler's body) | the `main`-label guard and the two `QuitDecision` arms | `T1` | `Builder::on_window_event` handlers live in the window manager and are invoked from the per-window `on_window_event` closure (`tauri-2.12.5/src/manager/window.rs:98-110`); the mock runtime **discards** that closure — `MockWindowDispatcher::on_window_event` returns a fresh id without storing `f` (`src/test/mock_runtime.rs:722-723`). The mock's `close()` delivers `RunEvent::WindowEvent { CloseRequested }` to the `app.run` callback instead (`mock_runtime.rs:1360-1382`), which is a different seam than the builder's handler | `agent_supervisor::on_close_requested` and both arms it answers are covered by their own cases; only the routing from a window event is not |
| 972-1000, 1249, 1260, 1293-1294 | `run_with()`'s host-environment, menu-setup, host-log, terminal-bind and Agent-start failure arms | `T1` | each needs the real `Wry` event loop *and* an induced failure inside it (an unwritable host log, a terminal port already bound, an Agent that cannot start); `run_with` also writes the process-global `APP_HANDLE`, so it cannot be re-entered in one process to try a second flavour | — (the `Ok` halves of all five are covered by the driver leg) |
| 1751, 2827 | test bodies | `T5` | their own `return` / `panic!` arms | — |

> **Superseded by §6.3 (round 10)**: the two rows above about `Builder::on_menu_event` (892-948)
> and `Builder::on_window_event` (933-948) were right that the *listeners* cannot run in a test
> process, and wrong to conclude the bodies are unreachable — both bodies are now split out
> (`dispatch_menu_event`, `close_action`) and covered. The citations in those rows are still the
> mechanism for why the listeners stay out.

**No longer in this table (round 9): `863-865`, `run()` itself.** It was listed as "needs the real
`Wry` event loop" while the driver called its inner `run_with`, i.e. the leg that already starts the
app skipped the one function `src/main.rs` calls. The driver now calls `futureos_lib::run()`
(`tests/gui_main_thread_drive/body.rs`), so the wrapper is covered by the same run and the entry
point the leg covers is the production one.

### 2.7 `src/commands/history_transfer.rs:69` — `T1`-adjacent, **measured**

`begin_session_history_transfer`'s `#[tauri::command]` line carries the async wrapper's
argument-deserialization error arm. It was measured rather than assumed: the command's arguments
are `WebviewWindow`, `thread_id: String`, `before: Option<i64>`, `limit: i64`,
`history_source: Option<String>`, and
`the_transfer_command_refuses_a_raw_bytes_payload` sends an `InvokeBody::Raw` request precisely
because `CommandItem::deserialize_option` rejects a raw payload
(`tauri-2.12.5/src/ipc/command.rs:139-151`). The request *is* refused — the assertion pins the
`bytes payload` message so a "command not found" could not pass for it — and the record lands on
the **signature** line: the first JSON argument (`threadId`) fails first. The attribute line can
therefore only be reached with a body that satisfies `threadId`, `before` and `limit` and still
fails, and no such body exists (`Option` accepts a missing key; a raw payload fails one argument
earlier). Same family as the `bootstall_builtin_skills` note in `commands/skills.rs`.

### 2.8 `src/commands/update.rs` — 187 lines, classified per cluster

Until wave 11 this file's row said "the IPC wrappers this lane has not reached yet". That is no
longer an adequate description: wave 11 measured each boundary, and every line below is now either
registered here with the mechanism that keeps it out of a test process, or filed as a **product
decision** (§2.8.1) with the seam that would make it observable. The `DA:0` set is 37 runs; the
groups below sum to 187: round 9 moved `confirm_update_startup`'s call out of the table
(four of its five lines are covered, §2.9.1).

| lines | n | class | mechanism | positive control |
|---|---:|---|---|---|
| 159 | 1 | `T6` | `confirm_update_startup`'s error report. The function is `#[cfg(not(test))] pub(crate)` and no leg could call it while the driver ended 2 s after `Ready`; round 9 reached it through the watchdog's `Attached::Stable` arm (§2.9.1), and what remains is the `journal::confirm_startup` **failure** arm — the journal write succeeds in the fixture, so the report itself has no test process that produces it | the call is covered and asserted: the driver's 70 s run records 157, 158, 160, 161 while `confirm_update_startup`'s only input, the journal, is already exercised by `update_journal.rs`'s cases |
| 454-457, 460-461 | 6 | `T1`-adjacent | `check_app_update`'s wrapper and body. Both routes are refused: the product's `generate_handler!` list is built on a `Wry` builder inside `run_with` (`lib.rs:1030`), and any invocation resolves its own manifest URL from the build channel — **measured**: dispatching it from a mock IPC fixture answered with a real `0.0.2-104+nightly` manifest fetched from `dl.future-os.cn` | `perform_app_update_check` (same body, endpoint injected) is covered by `the_scheduled_check_body_passes_its_endpoint_through` |
| 479 | 1 | platform-unmeasured | the `!platform_allows_updates()` return. This host's build answers `true` — measured, because line 482 (the `Dev`/`Local` branch behind it) is `DA>0` in the same run. Reaching 479 needs a platform where the check fails: a Windows portable ZIP (`bundle_type() == None`) or an unwritable bundle (`access(parent, W_OK)`, `update_macos.rs:27-38`) | `check_manual_update`, which it returns, is covered directly |
| 760-763 | 4 | `T5` | the install closure of `cleanup_failure_never_enters_installation`. It running **is** the failure that case asserts | `installation_failure_requires_process_recovery_after_successful_cleanup` runs the sibling closure |
| 1325, 1441, 1456 | 3 | `T5` | `panic!` arms of three restart cases | each case passes on its `Ok` half |
| 1490-1492 | 3 | platform-unmeasured | `relaunched.set(true)` for a `failed-restored` record. macOS reaches the block only through `recovery::ProgramFingerprint::verify_saved` (1977), which refuses — **measured**: 1977 is `DA>0` in this run, so the arm runs and the relaunch does not | `a_failed_restored_record_requires_platform_recovery_verification` asserts both iterations; Windows and Linux reach 1490-1492 |
| 1633 | 1 | `T4`-adjacent | `install_app_update`'s `#[tauri::command]` attribute. Same family as §2.7, and now measured for this command: a raw-bytes request is refused on the **signature** line ("expected a value for key `language` … the IPC call used a bytes payload"), and a dispatch that reaches the body leaves the attribute at `0` | `the_install_command_refuses_a_manual_only_build_over_ipc` reaches the body over IPC with `{}` — the shape the frontend sends — and gets the wrapper's own refusal |
| 1689, 2005 | 2 | `T4` | closing braces of `install_app_update_impl` and `restart_after_app_update_with`. Every statement inside both blocks is `DA>0` in the same run, so the record is the block end, not an arm | — |
| 1716-1723, 1726-1727, 1729-1751 | 33 | `T1` | `acknowledge_update_repair` takes `app: tauri::AppHandle`, i.e. `AppHandle<Wry>` — the runtime parameter is not generic, so there is nothing to substitute, and `tauri::test` only ever builds `AppHandle<MockRuntime>`. The body then opens a blocking native dialog | `journal::acknowledge_repair`, the only thing the body changes, is covered by the `update_journal.rs` cases |
| 1973, 1975-1977 | 4 | `T1` | `restart_after_app_update`: same concrete handle, and its body calls `app.restart()`, which re-execs the process | the injectable body `restart_after_app_update_with` has four cases |
| 1802-1867 (6 runs, 58 lines), 1872-1962 (13 runs, 70), 1968 (1) | 129 | **product decision** | §2.8.1 — the `DA:0` set is not contiguous inside these blocks, so the counts are the runs, not the spans | — |

#### 2.8.1 The 129 lines behind `download` — a product decision, not a test-writing problem

`install_app_update_inner` is covered down to its `.map_err("Failed to download and verify the
update")` (1801) and not one line past it. That boundary is not arbitrary; it is where three
things this crate cannot inject begin:

1. **`update.download()` verifies a minisign signature.** `mock_app_with_updater` pins
   `pubkey: "dummy"`, and `minisign-verify` is verify-only — there is no signing crate anywhere in
   `Cargo.lock`. The closest existing arm,
   `install_app_update_downloads_and_fails_signature_verification`, stops exactly at 1801.
   **Corrected in round 14 (§10.2):** the two premises hold but "no fixture can pass" does not —
   a signature made *once, elsewhere* can be replayed over its own fixed payload, and the updater
   plugin ships exactly such a vector. The wall falls without a seam; the binding wall is
   `adapters::prepare`'s `current_exe()` lookup, not this one.
2. **Past `prepare`, the flow blocks on a native dialog.** `confirmation_app.dialog()…
   .blocking_show()` (1839-1848) needs the dialog plugin's real native handle; the mock runtime's
   sentinel is precisely what `agent_supervisor::prepare_quit_confirmation` keeps out of `rfd`
   (`lib.rs:2803-2805`). The result is a hang, not a failure. (§10.2: this is behind wall 1′ —
   a successful `prepare` — so it is not the next wall a round meets.)
3. **Past the dialog, `adapters::commit` performs a real platform installation** of the running
   bundle — a test binary is not inside one (`T1`), and driving it from one would be destructive.

Reaching any of it therefore needs production seams, and this campaign's rule is that a lane files
the decision rather than changing the product to raise a number:

| seam | would cover | shape |
|---|---|---|
| a `download` injection point beside the existing `prepare_with_helper` / `confirm_at` | 31 lines (1802-1817, 1820-1835) | the idiom this lane already uses: `#[cfg(any(test, feature = "test-support"))]` facade, production path unchanged |
| a `confirm` answer beside it | 23 lines (1837-1856, 1859-1861) plus the 4 at 1864-1867 | same |
| a `commit` injection point | 71 lines (1872-1962, 1968) | same, and the riskiest of the three |

Until one exists these 129 lines are unreachable **by construction**, and no amount of test
writing moves them. That is the honest reading of a 191-line gap in a 2 000-line file whose second
half is glue between an updater plugin, a native dialog and a platform installer: the file's own
unit-test surface is already 1 226 executable lines, and 33 of the remaining 191 are a single
command that cannot be handed a mock handle.

### 2.9 `src/agent_supervisor.rs` — 63 lines, every one classified

Round 9 took this file from 88 to 63 (and to 65 with the driver at its default settle window),
by covering four things it had been calling "work items":

| lines | case | commit |
|---|---|---|
| 186-188 | `agent_status`'s `Phase::Failed(error)` arm. A launch mode the host refuses fails on the calling thread, so `Phase::Failed` carries the text and the status page prints it — `a_launch_that_cannot_select_a_mode_reports_its_error_on_the_status` runs it with `FUTURE_DESKTOP_AGENT_MODE=not-a-mode` and asserts both the phase and `status.error` | `9f72992af` |
| 283, 284, 290 | `confirm_quit`'s own body (`a_quit_confirmation_is_asked_once_and_the_second_request_answers_it`) and 297, the **owned** message branch (`the_quit_confirmation_of_an_owned_agent_is_built_and_armed`) | `9f72992af` |
| 72-83, 86-88 | the watchdog's first iteration: probe → `Attached` → `loss.reset` → `reachable_since` → `Attached::of` → `last_notice = None` → `continue`, plus two block-end braces (72, 86) that come with it (§2.9.1) | `637a27981` |
| 84-85 | the same loop's `Attached::Stable` arm — reachable only after `STABLE_AFTER` (60 s, `packages/rpc/src/supervision.rs:200`), which the settle override makes affordable for a measurement | `637a27981` |

Both confirmations are asserted through the flag the builder arms before it touches the dialog:
`on_close_requested()` then answers `Confirm { open_dialog: false }` instead of queueing a second
question. A mock app cannot present a dialog, and `confirm_quit`'s measured behaviour is that it
returns at once and the plugin's queued show task neither blocks nor presents — the closure inside
`show` (`285-288`) is the part that needs an answer a test cannot give.

#### 2.9.1 The watchdog: `#[cfg(not(test))]`, one probe every 3 s, and a driver that ended first

`spawn_agent_watchdog` is compiled **out** of the lib leg (`#[cfg(not(test))]`,
`agent_supervisor.rs:45-51`), so the main-thread driver is its only host. Until this round the
driver ended two seconds after the `embedded Agent ready` evidence, and the watchdog's first probe
comes at three: measured with a temporary probe line, one iteration begins at ~0.2 s and the
process is gone at 2.6-3.0 s (`wave14-driver.log`: `elapsed=2.6s`, `2.7s`). The loop body was
therefore unreachable **by timing**, which is why every line in it read `0` even though the lines
around it did not.

> Attribution warning, measured twice: lines 69-71 (`sleep`, `if is_stopping`, `return`) read
> `DA>0` in every run of that period while the process never lived long enough to execute them.
> That is the loop head's region count, not an execution. Reading "the check ran and returned" out
> of those three lines produces the opposite of the truth — the same lesson as `1998`/`2005` in
> §2.8 (closing braces), one level deeper.

The driver now takes `FUTUREOS_DRIVE_SETTLE_SECS` (default 2 s, the suite's cost unchanged, the
same shape as the existing `FUTUREOS_DRIVE_READY_BUDGET_SECS`). Measured ladder:

| settle | lane `DA:0` | what it buys |
|---|---:|---|
| 2 s (default, `wave14-lcov.info`) | 624 | nothing in the loop body |
| 12 s (`wave15-lcov.info`) | 608 | one full iteration while the embedded Agent is up: 72-83, 86-88 (−14 here, +1/−2 interleaving elsewhere) |
| 70 s (`wave16-lcov.info`) | 604 | `Attached::of ≥ 60 s` is `Stable`, so 84-85 run and call `confirm_update_startup` — which covers four of that function's five lines in `update.rs` |

What is left in this file, by class:

| lines | n | class | mechanism | positive control |
|---|---:|---|---|---|
| 59-61 | 3 | `T6` | the watchdog's `tokio` runtime build failure (`Builder::build` on a current-thread runtime): it fails only under resource exhaustion | the `Ok` half runs on the same thread in every driver run |
| 89 | 1 | `T4` | the closing brace of the `Attached` block. Every statement inside it is `DA>0` in `wave15-lcov.info`, and 84-85 in `wave16` — the record is the block end, not an arm | — |
| 90-98 | 9 | `T1`-adjacent | the `LocalAgentState::Blocked` arm: needs an Agent that answers the RPC *and* fails the readiness handshake. The driver starts the app's own embedded Agent, which is attached (`embedded Agent ready` at ~0.3 s), so `observed` is never `Blocked` there; producing one means a second process holding the socket with a mismatched version | `probe_local_agent`'s own classification is covered in `packages/rpc`; `agent_status`'s `incompatible` arm is covered by `agent_status_requires_the_running_agent_version_to_match` |
| 101-130 | 23 | `T1`-adjacent | the recovery branch: `Startable` (or an owned host) after `loss.confirmed` and `budget.allow`. The driver's embedded Agent is alive for the whole run, so the probe never reports it gone; killing it mid-run would be a *different* driver, not a longer one | `host.recover` and `restart_delay`/`RestartBudget` have their own cases in `host` and `packages/rpc` |
| 147, 151 | 2 | `C` | `ensure_agent_ready_for_login`'s refuse arm. `ensure_agent_running` is `Ok(())` unconditionally under `#[cfg(test)]` (`agent_supervisor.rs:139-146`, "Mock Tauri apps must never launch a real default-home Agent"), so `!matches!(…, Ok(Ok(())))` is always false in the lib leg; the login gate's *other* refusal (no ready Agent → `false`) is covered by `an_unreachable_agent_is_an_error_not_a_ready_status` | the same case asserts `ensure_agent_ready_for_login` is `false` without an Agent |
| 176-178 | 3 | `T1`-adjacent | `agent_status`'s `restart_required` arm. `AgentHost::recovery_requires_restart` (`host/src/agent_host.rs:125-133`) turns true only inside `recover()`, after an **owned** Agent's stop leaves `finished`/`retirement` incomplete (`host/src/agent_host.rs:154-180`) — i.e. a stop that exceeds `STOP_TIMEOUT` (10 s). The fixture can arm a lock or a dead endpoint, but nothing public makes an owned Agent's retirement incomplete | `host/src/agent_host/tests.rs:909` sets the flag directly (same crate), which is what pins the reader; the status arm has no such seam from the desktop crate |
| 285-289 | 5 | `T1` | the body of the closure `confirm_quit` hands to `MessageDialogBuilder::show`. It runs only when a native dialog is **answered**; the flag its first line clears is asserted from outside (§2.9), the answer is not producible without a window server | `a_quit_confirmation_is_asked_once_and_the_second_request_answers_it` covers the call and the armed flag |
| 331, 335-336 | 3 | `T6`/`T4` | `force_exit_process`'s body is `#[cfg(not(test))] std::process::exit(0)`, and its only caller is `arm_force_exit`'s **thread-spawn-failure** fallback (342-343). Under `cfg(test)` the function is empty, so 335-336 have no test-leg code and 342-343 need `thread::Builder::spawn` to fail | `forced_exit_deadline_does_not_depend_on_agent_cleanup_or_the_ui_loop` runs the watchdog half that does not need the fallback |
| 378-382 | 5 | `T1` | the "cleanup failed — exit anyway?" dialog's answer closure inside `request_quit`: needs a native dialog answered *and* a stop that failed (`desktop_shutdown::fail_for_test` produces the latter, but not the former) | `a_failed_stop_is_a_stopping_status_with_its_reason` covers the failed stop itself |
| 387-389 | 3 | `T6` | the quit waiter's `thread::Builder::spawn` failure arm — the same resource-exhaustion condition as 342-343 | the `Ok` path is the one every quit case runs |
| 717-722, 756 | 7 | `T5` | test code whose body runs only when the fixture fails: `run_case`'s timeout report and the `accept` probe's error arm | their `Ok` halves are what every green run does |

Nothing in this file is a product decision in the §2.8.1 sense: the remaining blocks are either a
state the app cannot enter from a test (Blocked, gone, retirement-incomplete, dialog answered) or a
call the test build compiles out. Two of them — 101-130 and 176-178 — would become reachable with
one seam each (a probe result, a retirement) and are candidates for a future round's decision table
rather than for a waiver.

## 3. Products of the coverage work (not waivers)

Two production seams were required and are gated, behaviour unchanged. Both are the same 1:1
split the coverage campaign approved for this lane (README §"已批准的三处 tauri 例外"):

| seam | why | gate |
|---|---|---|
| `probe` → `pub(super)` | its 10 s deadline can only be *expired* by a candidate that outlives it (+10 s, unaffordable beside 400 instrumented libtests) | `#[cfg(any(test, feature = "test-support"))]` facade in `commands::update` |
| `Prepared::prepare_with_helper` / `confirm_at` | the chain and the confirmation derive their bundle path from `current_exe()`; injecting it is what makes every step behind them observable | same |

## 4. Work items

### 4.1 `update_process.rs:288-289` — **closed in wave 9**

`agent_lease`'s "another Agent started before installation" arm: `try_lock_exclusive()` fails
because a **live holder** exists. **Closed in wave 9** —
`the_agent_lease_refuses_while_another_agent_holds_the_instance_lock`. No child process is
needed and no dependency had to move: `flock(2)` locks belong to the open file description, so
two descriptors on one file *in one process* are two holders, and `fs2` is already a normal
dependency of this crate (a test target sees those too — the note that it was missing from
`[dev-dependencies]` was wrong, and adding it would have been redundant). The same call succeeds
once the holder unlocks, which is what makes the arm the lock rather than the fixture.

### 4.2 `update_journal.rs` — 12 lines left, 5 of them attribution

Closed in wave 9: the `latest()` permission arm (196-200) via an operation directory that cannot
be written into; its sibling `Err(..)` arm (202) via an `observer.lock` that is a **directory**
(`EISDIR`, not `PermissionDenied`); the "interrupted after shutdown began" branch (212-215) via a
seeded record at stage `installing`; `confirm_startup`'s lease refusal (233) with the transaction
lock held by the case, its observer refusal (252-253) with `observer.lock` held, and its body
(237-266) through to `installed`.

What is left:

| line | class | mechanism |
|---|---|---|
| 170-173 | `T6` | `acquire_transaction_lease`'s **non-`WouldBlock`** `flock` error arm. `transaction_lock()` opens the file read+write (so no `EBADF`), on a regular filesystem (so no `ENOLCK`/`EOPNOTSUPP`); the mock-free way to reach it does not exist on the CI filesystems. Positive control: the `WouldBlock` arm on the same call is covered by every `Operation::begin` collision test |
| 249-250 | `T6` | `raw_os_error() == Some(32)` in `confirm_startup`: Windows' `ERROR_SHARING_VIOLATION`. On Unix errno 32 is `EPIPE`, which `open` never returns. Positive control: the other two arms of the same `match` run in `latest_hands_back_an_undecided_record…` and `latest_refuses_an_observer_lock…` |
| 217, 261-263, 266 | `T4` | closing braces and the multi-line `host_environment::report(&format!(…))` in the cleanup-failed branch: line 260 (`DA=1`) is the statement, 261-263 are its continuation |
| 403 | `T4` | the `)?;` of `acknowledge_repair`'s `OpenOptions::open(…)`, attributed to the error path of a call that succeeded |

### 4.3 The rest of the lane

`update.rs` (187) is now classified cluster by cluster in §2.8, and 129 of it is filed as a product
decision there rather than work for a later round — the largest single finding of wave 11 is that
this file has no reachable lines left that a test can take without a production seam.
`agent_supervisor.rs` (63) is classified in §2.9 — its two largest remaining blocks (90-98 and
101-130) need a probe result and an incomplete retirement the desktop crate cannot arm, so they are
future decision-table entries, not work items. Then the startup paths in `lib.rs` (§2.6).
`history_transfer.rs` (2) and `update_process.rs` (0) are closed. See `classification.md` for
the wave-1 class split (R reachable / E error arms / P platform-bound / C `cfg(not(test))` /
A attribution / T test code) over the original 1427.

## 5. How the wave 6-11 and round-9 numbers were produced and falsified

Every scenario added in these rounds was made red before it was trusted, and each failure named
the derived value it was built on (`coverage/2026-11/tauri/wave6.md` §4,
`coverage/2026-11/tauri/wave9.md` §4):

| scenario | falsification | result |
|---|---|---|
| worker install (driver) | worker dispatch disabled | `0/6`, first line is the child's own marker |
| probe timeout | fast candidate | `after 0.2s` instead of 10 s |
| persist failure | directory left readable | `ok: true` from a worker that succeeded |
| agent-lease failure | `agent` made a directory | `ok: true`, journal `pending-validation` |
| `confirm` | staging kept | "staging left behind" |
| Agent lease held (wave 9) | `try_lock_exclusive` removed | the live-holder case goes red |
| journal observer/confirm arms (wave 9) | each guard broken in turn (5 mutations) | each case goes red |
| transfer commands (wave 9) | owner check dropped, error code renamed, publish skipped | each case goes red |
| host-event routing (wave 9) | the runtime-update arm dropped | the revision stops advancing |
| install refuses a stopping Desktop (wave 11) | `is_stopping() && false` | the call falls through to `app.updater_builder()`, which with a plugin-less mock app **panics** (`state() called before manage() for tauri_plugin_updater::UpdaterState`) — the guard is also what keeps this fixture off the updater |
| the install flag comes back on a refusal (wave 11) | `std::mem::forget(install_guard)` on the return path | the flag is still claimed, so the follow-up `compare_exchange` fails |
| the wrapper reaches its own guard over IPC (wave 11) | `automatic_install_supported(channel)` → `true` | same updater panic instead of the manual-only refusal |
| the status carries a failed launch's own text (round 9) | `Phase::Failed(error)` → `Phase::Failed(_)` | the fixture child goes red on `the status carries the worker's own refusal, not a substitute` |
| a quit confirmation records that one is open (round 9) | `QUIT_DIALOG_OPEN.store(true, …)` removed | `confirm_quit must leave exactly one question open` |
| an unknown fixture case is refused (round 9) | `panic!("unknown case {case}")` removed | the unknown-case case asserts the child must fail, and it exits 0 |

One check had to be rewritten because it passed for the wrong reason: the persist-failure
scenario first failed on a *missing record*, not on the directory permission (wave6.md §4.3).
Wave 9's "another window cannot read it" case was the same shape — both mock windows were labelled
`main`, so the ownership assertion could never fail — and went red as soon as the second window
was given its own label (wave9.md §4).

## 6. Round 10 (2026-12-09) — the lane's second leg did not compile, and the shell's event seams

Branch `test/cov2-tauri`, base `8567e7414` (rustc 1.99.1, `ulimit -n 8192`, `HOME` isolated to
`<worktree>/target/test-home`). Artifacts (gitignored) in `coverage/2026-12/tauri/`:
`before.info` / `after.info` (the two quoted runs), `measure.sh` (the whole measurement, tagged
`before` or `after`), `before-run.log` / `after-run.log` plus the per-leg and per-report logs and
`*-da0.txt` / `*-da0.json` from `coverage/tools/lcov-missed.py`.

### 6.1 The command, corrected: `--features test-support` on both legs, all targets

The command in the header of this file is right about the feature and wrong about the targets in
the shape it is usually re-run, and round 10 found both halves of that the hard way:

```bash
coverage/2026-12/tauri/measure.sh before      # or `after`
# = cargo llvm-cov clean --manifest-path desktop/src-tauri/Cargo.toml   (no --workspace)
#   cargo llvm-cov --no-report --manifest-path desktop/src-tauri/Cargo.toml --features test-support
#   cargo llvm-cov --no-report --manifest-path desktop/src-tauri/Cargo.toml \
#                   --no-default-features --features test-support
#   cargo llvm-cov report --lcov --manifest-path desktop/src-tauri/Cargo.toml --output-path …
#   python3 coverage/tools/lcov-missed.py … --filter desktop/src-tauri
```

* **Without `--features test-support` the number is 1071, not 865** (measured: the same script
  with the flag removed, `before-da0.txt` of that run read 1071 with `leg2` failing). The
  `--no-default-features` leg is what makes the difference — that leg's lib tests are only 23 of
  them, and the driver target in the *first* leg reaches the `#[cfg(any(test, feature =
  "test-support"))]` facades in `commands::update` only when the feature is on, because a test
  target links the lib built **without** `cfg(test)`. Quote the feature in the run, not just in
  the table.
* **`--filter desktop/src-tauri` is not optional** for the same reason it always was: the merged
  lcov carries `host/`, `agent/` and `packages/*`, and the lane's own record is the `src-tauri`
  subtree (58 files here).

### 6.2 Two pre-existing defects the second leg exposed — fixed in this round

The GUI-disabled leg had been failing to **compile** on this base, so its profile never merged
and §1's numbers silently came from one leg. Both are test-only code that only the
`--no-default-features` lib test target compiles (CI runs `--test desktop_entry`, which does
not), which is why nothing caught them:

| file | defect | fix |
|---|---|---|
| `src/commands/files.rs:452` | `use std::fs;` was `#[cfg(feature = "gui")]`, but `reveal_path_validates_before_reaching_the_os` and `reveal_falls_back_to_the_nearest_existing_folder` (not gui-gated) call `fs::write` / `fs::create_dir` → `E0433: cannot find module or crate fs` | the import is unconditional; the two cases are not UI paths |
| `src/host_environment.rs:57` (test) | `future_logging::prepare(…, crate::build_info::VERSION, …)`, and `mod build_info` is `#[cfg(feature = "gui")]` (`lib.rs:12-13`) → `E0433: cannot find build_info in the crate root` | the case now reads `future_host::build_info::VERSION` — the same constant, from the module that exists in both flavours |

`cargo test --no-default-features --features test-support` then reads `23 passed` (lib) +
`2 passed` (`tests/desktop_entry.rs`) + `1 passed` (`tests/windows_stack.rs`), 0 failed.

### 6.3 What the round covered: the shell's two event seams

Both listener bodies in `gui_builder` were registered in §2.6 as "needs the real `Wry` event
loop". They cannot be reached that way (the citations below are the mechanism, re-read at
tauri 2.12.7 in this round), but the *bodies* never needed the event loop — only the two
listeners did, and each listener is now a one-line call into the body:

| seam | split | why the listener itself stays out |
|---|---|---|
| menu routing | `dispatch_menu_event<R: Runtime>(app, id)` (`lib.rs`), called as `dispatch_menu_event(app, event.id().as_ref())` | `muda` posts through the event-loop proxy; `EventProxy::send_event` returns `Ok(())` and drops the event (`tauri-2.12.7/src/test/mock_runtime.rs:1158-1165`) |
| quit policy behind a window close | `close_action(QuitDecision, exit_authorized) -> CloseAction`, a pure function; the listener keeps only the `prevent_close` / `request_quit` / `confirm_quit` calls | the per-window listener closure is never stored (`MockWindowDispatcher::on_window_event` returns a fresh id, `mock_runtime.rs:722-723`), and `WindowEvent::CloseRequested` cannot be constructed outside tauri (`CloseRequestApi(Sender<bool>)`, private field, `app.rs:96-108`) |

Five cases in `gui::shell_event_tests` (`src/lib.rs`), each asserting the routing and the
*absence* of the other route:

| case | asserts |
|---|---|
| `the_about_item_opens_settings_instead_of_a_native_dialog` | `MENU_ABOUT` emits `open-settings` exactly once and no `menu-command` |
| `the_new_conversation_and_settings_items_name_their_own_commands` | the two items emit `chat.new` then `settings.open`, in that order |
| `restarting_the_webview_emits_nothing_and_tolerates_a_missing_window` | the arm emits nothing, reloads the fixture's `main` window, and survives an app with no window |
| `an_unknown_menu_id_is_ignored` | an id this build does not know emits nothing |
| `a_close_request_is_held_open_exactly_when_the_quit_policy_says_so` | all four `(decision, exit_authorized)` pairs of `close_action` |

`exit_authorized` and the decision are **arguments** of `close_action`, not reads of
`QUIT_CONFIRMED` / `QUIT_DIALOG_OPEN`: a case that moved those would change what every other
`agent_supervisor` case observes (they are process globals with no reset), and the policy is the
part with a decision to get wrong. The three side-effect calls stay in the listener, which is
why 992-1019 below remains `DA:0`.

Falsified before it was trusted (`measure.sh` re-run, then the mutation reverted):

| mutation | result |
|---|---|
| `"chat.new"` / `"settings.open"` swapped | `left: [String("settings.open"), String("chat.new")] right: [String("chat.new"), String("settings.open")]` |
| `Proceed if exit_authorized => CloseAction::Nothing` → `Prevent` | `an authorized quit must let the window close — left: Prevent, right: Nothing` |

### 6.4 The number, before → after (both legs merged, same script, same host)

| | `DA:0` | executable lines | line coverage | wall clock |
|---|---:|---:|---:|---:|
| `before.info` | **865** | 13 682 | 93.678 % | 5 m 22 s |
| `after.info` | **855** | 13 772 | 93.792 % | 5 m 57 s |

`desktop/src-tauri/src/lib.rs` **53 → 43** (−10: the 19-line menu match and the 16-line close
match became 4 covered functions/cases plus a 10-line listener), `update_macos.rs` 6 → 5 and
`terminal/server.rs` 65 → 66 (the ±1 interleaving of §2.5 — no test in this round touches either
file). The lane is **not** at per-line 0 and this round does not claim it is.

Not comparable with §1's 604-624: that run was `--lib` + `--test gui_main_thread_drive` with
`FUTUREOS_DRIVE_SETTLE_SECS` at 12 s / 70 s on `72d870b14`. This one is every target in both
legs at the driver's default 2 s settle on `8567e7414`, three weeks of unrelated work later —
`agent_supervisor.rs` reads 150 here against 63 there, and §2.9.1 is the record of what the knob
buys. **Next measurement should re-run with the knob before comparing the two rounds.**

## 7. Round 11 (2026-12-09) — the `commands/` surface, and what a wrong-typed `Option` buys

Branch `test/cov2-tauri` (worktree `cov2-tauri2`), base `c848d1e4f`, tip `73005da71`. rustc
1.99.1, `ulimit -n 8192`, `HOME` isolated to `<worktree>/target/test-home`, both legs with
`--features test-support` and the merged report filtered to `desktop/src-tauri` (§6.1 —
`measure.sh`, unchanged, now at `coverage/2026-12/tauri/r2/measure.sh`).

Artifacts (gitignored) in `coverage/2026-12/tauri/r2/`: `before.info` / `final2.info` (the two
quoted runs; `after.info`, `after2.info` and the abandoned `final.info` are the intermediate
rounds), the per-run logs, `measure.sh`, `show.py` (one file's `DA:0` lines with their source,
grouped into runs) and `diff.py` (per-file delta between two report dumps).

### 7.1 The number, before → after (both legs, same script, same host)

| | `DA:0` | executable lines | line coverage | wall clock |
|---|---:|---:|---:|---:|
| `before.info` (`c848d1e4f`) | **855** | 13 772 | 93.792 % | 6 m 44 s (cold) |
| `final2.info` (`73005da71`) | **689** | 14 467 | 95.237 % | 4 m 10 s |

The round-1 number reproduces exactly on the merged base: **855** on `c848d1e4f`, per file
identical to §6.4's `after.info`, so nothing of round 10's own work had to be re-derived and the
166 closed lines below are this round's. `desktop/src-tauri/src/host_environment.rs` reads
**0** in both runs — the failure arms the todo named as this round's target are already covered
(the GUI-disabled compile fix and the `future_host::build_info::VERSION` swap in §6.2 are what
changed that file, and its case runs in both legs); nothing was left to register there.

`terminal/server.rs` reads 67 against 66 before (the ±1 interleaving of §2.5 — no test in this
round touches that file).

### 7.2 What was covered, and by which case

| file | `DA:0` | case |
|---|---:|---|
| `src/commands/threads.rs` | 47 → **2** | `the_paged_shelf_and_tree_commands_forward_their_arguments`: the paged list (limit + cursor, the `total_roots` count, an unknown scope refused), the pinned section and its absence from a page, the approval tier read back from the store (an unknown tier normalises), `archive_thread_tree`/`restore_thread_tree`, the batch archive **twice** — once with a running member, which is skipped and named, and once after the run finishes, when the same call takes the tree — the active stretch, search (a word no title holds answers nothing), and `set_foreground_thread` through the auto-archive sweep: backdated past the idle period, run with the conversation as foreground (0 taken) and again with it cleared (1 taken) |
| `src/commands/runs.rs` | 35 → **2** | `the_status_and_queue_commands_forward_their_arguments`: the choice mark's false answer, `update_run_status`'s terminal guard (a late writer is answered with the status the run already reached) and its unknown-run refusal, the queue snapshot from a scripted `get_state` (and the empty queue of a conversation the store does not hold), each of the three queue mutations proven by the scripted refusal that names the command it was sent as, a run id belonging to another conversation refused before any RPC, and `stop_threads` both empty and populated |
| `src/commands/workspaces.rs` | 32 → **0** | `the_shelf_page_and_summary_commands_forward_their_arguments`: `get_workspace` for the chat scratch workspace the list deliberately omits (and `None` for an unknown id), the page's limit/cursor with the exhausted-list answer, the pinned section, archive→shelf→restore, and the delete summary on one live + one shelved conversation, which answers **different numbers for the two scopes** |
| `src/commands/git_history.rs` | 25 → **0** | `the_history_commands_read_the_repository_the_caller_named`: a real one-commit repository built by the fixture (identity passed per invocation, so no `~/.gitconfig` is required), the listing's repo name/commit/subject, the commit's patch, a plain directory answering `is_repo: false`, and both refusals |
| `src/commands/agent.rs` | 20 → **3** | `the_fusion_commands_forward_the_run_and_the_settings_patch`: the per-run answer from a scripted `get_fusion`, the unknown run's refusal, the settings pair, and a scripted rejection carried to the caller |
| `src/commands/debug.rs` | 15 → **8** | `organizing_the_agent_database_names_its_phase`: a known phase reaches the scripted Agent, an unknown one is refused by the service's vocabulary |
| `src/commands/update_state.rs` | 8 → **0** | `every_stage_writes_the_label_it_reads_back_from`: every `Stage` label round-tripped through `parse`, plus a distinctness check |

Nine new cases; the mode that made most of them possible is the harness entry below.

### 7.3 The harness rule this round measured: an `Option` is not failed by a missing key

Six of the residual attribute lines were *registered wrong* rather than unreachable. The rule the
harness documents ("fail the **last** argument") has an exception: an `Option<T>` argument
accepts a missing key as `None`, so a body that omits it is **valid** — the command then ran, and
its attribute line stayed `DA:0`. `list_runs` (`before`), `edit_queued_run` (`choice`),
`delete_workspace` (`deleteScope`), `get_git_history` (`cursor`) and `organize_agent_database`
(`sessionId`) are all in that family; a **wrong-typed** value is what reaches the final `?`. The
same mistake, in the other direction, was writing `{"path": "/tmp"}` for `get_git_history`: the
case passed its rejection assertion only because the *body* was valid and the command failed for
a different reason — the assertion is on `is_err()`, which is why the harness comment now says
which argument must fail rather than which body to send.

`update_fusion_settings(input: serde_json::Value)` is the opposite: `Value` accepts every body, so
its attribute line has no reachable error arm at all (`651`, registered in §7.4).

### 7.4 The residue in the files this round touched, classified

| file:line | n | class | mechanism | positive control |
|---|---:|---|---|---|
| `threads.rs:52-53`, `runs.rs:13-14` | 4 | **OPEN** | `desktop_storage_completed`'s `elapsed_ms` / `success` fields. The event is a `debug!` and its field values are only evaluated when a subscriber has that level enabled; the subscriber the app installs process-wide is at `info!`, so the call is covered while these two lines are not. **Measured, not assumed**: a thread-local `tracing` default at DEBUG was installed around the creating call in both cases and the lcov run of that commit read the same four lines `DA:0`; the scaffolding was removed rather than left behind claiming a mechanism the measurement contradicts | the call itself is covered and its effect asserted (the row exists, and the storage event's siblings in `files.rs`/`history_transfer.rs` are registered the same way) |
| `agent.rs:5` | 1 | `W5` | `get_agent_status<R: Runtime>(app: AppHandle<R>)` — `AppHandle::from_command` is always `Ok`, so the async wrapper's only `?` has no reachable error arm (the `AppHandle<R>`-only family §2.6 names) | the function body is covered by its own cases |
| `agent.rs:88` | 1 | race window | the ACK send of the `accepted` branch in `agent_prompt`'s `select!`. The biassed poll takes the prompt's own branch whenever both are ready, and the sibling send in the `result` branch is what runs in practice (line 91 is `DA>0` in the same run) | both branches are exercised; which of the two sends the ACK is the ordering |
| `agent.rs:651` | 1 | attribution-equivalent | `update_fusion_settings(input: Value)`: `Value` deserialises every body, so the wrapper's `?` has no error to take | `update_fusion_settings` is covered by its two cases |
| `debug.rs:9, 23, 105`, `25-27, 107-109` | 8 | `W5` | `clear_app_data` / `set_future_environment` take `app: tauri::AppHandle` — the concrete `AppHandle<Wry>`, which no mock webview can satisfy, and their bodies end in `app.restart()`, which re-execs the process. `organize_agent_database`'s attribute line (9) was in this list before the wrong-typed `sessionId` body reached it | `clear_app_data_with` / `set_future_environment_with` are covered with an injected relaunch (`clear_app_data_and_set_future_environment_run_end_to_end`) |

### 7.5 Falsified before it was trusted

Each mutation was applied to the wrapper the case drives, the case run, and the mutation reverted.

| mutation | result |
|---|---|
| `workspace_delete_summary` ignores its scope (`DeleteScope::Active` always) | `the shelf scope takes the shelved half and keeps the live one: WorkspaceDeleteSummary { deleted_threads: 1, kept_live_threads: 0, … }` |
| `Stage::Prepared` labelled `"preparing"` | `the label "preparing" reads back as its own stage` |
| `list_threads_page` forwards `None` instead of the cursor | the second page is the first page again (`assert_ne!` on the two ids) |
| `set_foreground_thread` drops its argument | `the foreground conversation is not a candidate: AutoArchiveReport { archived_trees: 1, … }` |
| `cancel_queued_run` sends `release_queued_run` instead | the scripted cancel refusal does not arrive |
| `get_git_commit` asks for an empty key | `the commit's patch: Message("The commit is not a commit id.")` |
| `get_fusion` ignores the run id | `fusion answer: Message("Parent run not found")` |
| `organize_agent_database` ignores the phase | the unknown-phase refusal stops happening |

One failure was **not** falsification but a real defect this round introduced and fixed: the git
history case drives a wrapper that admits through the host's command gate, and the desktop's own
stop path closes that gate for the rest of the process — so the case failed
(`Host background task admission is closed`) whenever the desktop-shutdown fixture ran first,
which is what the instrumented run did. It now takes the environment lock that fixture holds (a
`HomeGuard`) and reopens the gate under it. Verified two ways: the failing instrumented run, and
`--test-threads=1`, where the modules run in name order and the shutdown fixture comes first.

### 7.6 What is still not measured (the work list, unchanged by this round)

`update.rs` 190 (§2.8.1's product decision is 129 of them), `agent_supervisor.rs` 150 (§2.9, and
§7.1's knob), `terminal/server.rs` 67 (±1), `lib.rs` 43 (§2.6), `remote_peer.rs` 32,
`history_transfer.rs` 30, `files.rs` 29, `remote.rs` 16, `update_adapters.rs` 15, `launch.rs` 14,
`license.rs` 12, `update_journal.rs` 11, `skills_bootstrap.rs` 11, `desktop_shutdown.rs` 10,
`app.rs` 7, `main.rs` 7, `update_macos.rs` 5, `update_recovery.rs` 5, and 10 lines spread over
seven files.

Two of those are cheap and were simply out of this round's scope: `remote.rs` 71-76 and 115-118
(`remote_disconnect_device`, `remote_takeover`, both plain `remote::supervisor` delegations), and
`app.rs` 39-43/50/52 (`set_window_caption_colors` — an `AppHandle<Wry>` command whose non-Windows
body is one `Ok(())`, i.e. the same `W5` family as `debug.rs`). The rest of `remote_peer.rs` and
`history_transfer.rs` want the remote-runtime fixture, not another store case.

## 8. Round 12 (2026-12-09) — the watchdog knob on one commit, two delegations, and a line that cannot be measured

Branch `test/cov2-tauri` (worktree `cov2-tauri3`), base `1da54ce14`, tip `f1187ffdd`. rustc
1.99.1, both legs with `--features test-support`, `ulimit -n 8192`, `HOME` isolated to
`<worktree>/target/test-home`, merged report filtered to `desktop/src-tauri`. Script
`coverage/2026-12/tauri/r3/measure.sh` runs the same two legs as round 11 with one change: the
reset between runs deletes `*.profraw` instead of `cargo llvm-cov clean`, so a three-point ladder
costs three *executions* rather than three rebuilds. `recount.py` in the same directory recomputes
every number below from the `.info` with its own parser and agrees with `lcov-missed.py` line for
line (the `MATCH` line it prints).

### 8.1 The ladder: three runs, one commit

| settle | lane `DA:0` | executable | line cov | `agent_supervisor.rs` | `update.rs` | `terminal/server.rs` | wall clock |
|---|---:|---:|---:|---:|---:|---:|---|
| 2 s (default) | **678** | 14 521 | 95.331 % | **158** | 190 | 67 | 4 m 41 s (rebuild) |
| 12 s | **661** | 14 521 | 95.448 % | **142** | 190 | 66 | 2 m 42 s |
| 70 s | **655** | 14 521 | 95.489 % | **140** | 186 | 66 | 4 m 16 s |

What each step buys, named:

* **12 s → 16 lines in the watchdog file.** The driver now outlives the watchdog's first 3 s
  probe, so one full iteration runs while the embedded Agent is up: probe → `Attached` →
  `loss.reset` → `reachable_since` → `Attached::of` → `last_notice = None` → `continue`. The lane
  moves 17, the extra line being `terminal/server.rs` 67 → 66 — §2.5's ±1 interleaving, a file no
  case in this round touches.
* **70 s → 2 more in the watchdog, 4 in `update.rs`.** `Attached::of ≥ STABLE_AFTER` (60 s) is
  `Stable`, so `confirm_update_startup` runs; its four lines in `update.rs` are the −4. Lane −6.

So the knob is worth **23 lane lines, 18 of them the watchdog file itself**. It is not free: a
suite run with the override takes 2 m 42 s–4 m 16 s instead of ~2 m, and the 70 s point only pays
for `update.rs`'s four lines.

**§2.9's table is stale, not wrong.** Its numbers (63 → 59 → 55) belong to an `agent_supervisor.rs`
that has since been rewritten: the watchdog now lives at 365-568, not 72-130, and the file reads
**158** at the default settle, not 63. The classes §2.9 records still hold line for line where the
construct still exists; every line number in it is superseded by this section.

**Run-to-run variance, measured.** Round 11's `final2` read **150** in this same, untouched file at
the same default settle; this round's `settle2` reads **158**. The watchdog's iteration count is a
function of how long the driver's app outlives the 3 s probe under whatever load the machine was
carrying, so an absolute per-file number is timing-sensitive and the ladder's deltas are the honest
reading (one script, one machine, three runs). A future round that wants a tighter number should
widen the driver's probe clock, not compare two lone runs.

### 8.2 `commands/remote.rs` — 16 → 8

`remote_disconnect_device` and `remote_takeover` had no caller. Both are plain
`remote::supervisor` delegations, so the case
(`the_per_device_actions_are_the_supervisors_answers`) asserts the *supervisor's* refusal for a
device this machine is not serving — `device_offline`. That string comes from
`packages/remote-server/src/supervisor/shutdown.rs:153`, i.e. from behind the delegation; a wrapper
that never called it could not produce it.

Closed: 72-76 and 116-118 (8 statements). Still `0`: 71 and 115 (the `#[tauri::command]`
attribute lines — an argument-deserialization failure is the only thing that attributes to one, and
neither command has a fallible body), 57 (the same, for `remote_unpair_device`), 29/32/33 (the
start-failure arms) and 150-151 (the OS opener's failure closure).

### 8.3 `commands/remote_peer.rs` — 32 → 21

Closed: **31-32** and **293-301** (11 lines).

* 31-32 is the body of the closure `emitter()` hands the runtime — the only path a decrypted
  peer push takes into the webview. Round 11 had covered *only* the failure reporter beside it
  (`report_emit_failure`, `an_undeliverable_push_is_reported_not_raised`), which is the arm a
  mock app's `emit` never takes. `the_emitter_hands_a_push_to_the_app` builds the emitter on a
  mock app and delivers a real `PeerEvent`.
* 293-301 is the named-variant download. `a_named_variant_is_the_one_the_host_prepares` is the
  phone reader's branch end to end: the host prepares the variant it was asked for and the bytes
  land where the caller chose.

Still open, and why (both are the fixture's reach, not a missing case):

| lines | what it needs |
|---|---|
| 159, 169-173 | one **successful** history read through the bridge: `remote_peer_request`'s history arm takes the transfer lease, asks, and hands the value to `remote_reply` |
| 186-198 | `remote_peer_probe_thinking_level`, whose answer is only the host's Agent's |
| 81 | `remote_peer_list`'s `#[tauri::command]` attribute line (a zero-argument command has no fallible argument to attribute an error to) |
| 367 | the preview fallback's `?` on the second variant |

§8.5 records the two attempts at the first two rows and what they measured.

### 8.4 `commands/history_transfer.rs` — 30 → 30, and what the thirty are

No line closed, and the round's main negative result is *why*: these are not arms waiting for a
case.

| lines | n | class | mechanism | positive control |
|---|---:|---|---|---|
| 24-25, 86, 104, 136, 147, 234, 245-246, 254-256, 299, 304-306, 308 | **17** | `T4` | `tracing` field lines. The event *runs* — only its field-expression region is attributed to the statement line above it, never to its own line | `retirement_logs_distinguish_completion_and_expiry_without_recording_bodies` parses the captured JSON of `history_transfer_retired` and asserts `fields.reason`, `fields.transfer_id`, `fields.offset`; those fields are recorded only if `total_bytes`, `chunks` and `elapsed_ms` on the next lines were evaluated. And the probe in §8.6 captured `history_transfer_admitted` with `queued_ms: 0` while the run's own lcov still read line 86 `DA:0` |
| 79, 117 | 2 | arm not entered | 79 is the admission **timeout** `warn!` (needs `ACTIVE` held for 5 s); 117 is the read-failed `warn!` (needs `get_session_entries_page` to fail) | `waiting_for_an_encoding_slot_expires_after_its_deadline` covers the timeout machinery, `a_full_queue_is_refused_without_touching_the_history` the queue-full refusal |
| 128-130 | 3 | `T6` | `spawn_blocking`'s join error: the closure would have to panic | the same closure's `Ok` runs in every transfer case |
| 132-133 | 2 | arm not entered | the encode-failure `warn!`: a page whose JSON exceeds the 16 MiB budget. On the host side that page needs a real Agent (§8.5) | `encoding_refuses_over_budget_before_appending_that_write` pins `BoundedJson`'s cap directly |
| 94, 275 | 2 | attribute lines | `#[tauri::command]` on the two async transfer commands. The raw-bytes refusal that exists (`the_transfer_command_refuses_a_raw_bytes_payload`) lands on the *signature*, because the first argument is the `WebviewWindow`, not the last `Option<String>` | both bodies are covered by the transfer cases |
| 333-335, 409 | 4 | `T5` | test scaffolding that cannot run: the capturing writer's `flush` (the fmt layer never flushes it) and `reply_bytes`'s `Json` arm (the adapter always answers `Response::new(Vec<u8>)`, i.e. `Raw`) | the `Raw` arm is what every chunk case asserts |

### 8.5 Two client commands the in-process fixture cannot reach

`remote_peer_request`'s history arm (169-173) and `remote_peer_probe_thinking_level` (186-198) both
need an answer *from the host's Agent*, and the fixture's host bridge does not consult either mock
that is available from a desktop test:

* `future_host::remote::test_support::ensure_mock_agent()` — the mock the **host** crate's own
  bridge tests use — is never consulted: a scripted `probe_thinking_level` answers
  `RemoteTransport("Remote request failed: request timed out: deadline has elapsed")` after 12.42 s
  (the request deadline), i.e. the bridge accepted the request and waited on some other Agent.
* `crate::commands::agent_mock::script_mock_agent` (the one `commands::threads`/`commands::runs`
  drive, taken under `mock_agent_lock()` before the `HomeGuard`) makes a forwarded
  `get_session_entries` **abort the test process**: `thread 'tokio-rt-worker' has overflowed its
  stack`, SIGABRT, reproduced with a 40 KiB page, with one entry, and with `{"entries": []}`.
  `list_workspaces` through the same fixture and the same mock is answered normally, so the
  trigger is the history command's path through the bridge, not the mock's presence.

Both are **OPEN**. The next useful check is to reproduce the overflow inside `future_host`'s own
bridge test (where the Agent mock is reachable) and see whether the recursion is in the bridge's
history handler — that is a defect, not a coverage problem, and it should be filed as one.

### 8.6 Rejected: the process-wide TRACE subscriber

Round 11 left four lines (`threads.rs:52-53`, `runs.rs:13-14`) **OPEN** on the finding that their
`debug!` fields are never evaluated because the app installs an `info` subscriber, and recorded that
a thread-local DEBUG subscriber measured as a no-op. This round implemented the stronger form —
`tracing::subscriber::set_global_default` at TRACE, which rebuilds `tracing-core`'s per-callsite
interest cache, so every callsite reached afterwards on any thread is enabled — called from the
cases that drive those lines and from the transfer module.

**It closed zero lines.** `history_transfer.rs` read 30 before and 30 after (the two-line shift in
its test scaffolding cancelled out), and neither `threads.rs` nor `runs.rs` changed. A temporary
probe then answered the question the number could not: with a capturing global subscriber in a
single case, `admit()` emitted

```
{"level":"DEBUG","fields":{"event":"history_transfer_admitted","queued_ms":0}, …}
```

— the field expression ran, and the lcov of that same commit still read line 86 `DA:0`. So §7.4's
mechanism was wrong in both directions: there is no info-level subscriber in the lib test process at
all (§7.4's "the subscriber the app installs process-wide" is the app's, which only the driver
leg installs), and the field lines are unmeasurable at any level. The install was reverted rather
than left claiming a mechanism the measurement contradicts — the same rule round 11 applied to its
own subscriber, applied to this one.

The lines stay classified as what they are: `T4` attribution artifacts (§8.4), not open work.

### 8.7 What these cases assert, and what they do not

Round 11 falsified every case it added by mutating the wrapper. Three of this round's cases do not
carry that kind of assertion, and saying so is the honest form:

| case | assertion | a mutation that would still pass |
|---|---|---|
| `the_per_device_actions_are_the_supervisors_answers` | the refusal is `device_offline`, a string only `packages/remote-server/src/supervisor/shutdown.rs` produces — a wrapper that answered `Ok` could not produce it | sending the *wrong* pair id: the supervisor refuses any device it is not serving, so the assertion does not pin the argument |
| `a_named_variant_is_the_one_the_host_prepares` | the bytes arrive at the chosen destination through the variant branch (§8.3) | dropping the variant and calling `download_for_desktop`: the host substitutes the original bytes for a variant it cannot prepare, so the bytes are identical. The *branch* is covered; the argument is pinned only by the IPC-shape case |
| `the_emitter_hands_a_push_to_the_app` | the closure body runs on a real `PeerEvent` | dropping the event inside the closure: a mock app's `emit` answers `Ok` with no webview, so nothing observable changes |

None of the three is a behaviour test that would catch a regression in what the user sees; they are
coverage cases whose value is that the statement runs at all, and the ledger does not dress them up
as more.

### 8.8 What is still not measured

`update.rs` **186** (190 at default settle − 4 for `confirm_update_startup`; §2.8.1 still owns the
129-line product decision), `agent_supervisor.rs` **140** (§2.9's classes, at the 70 s point),
`terminal/server.rs` 66 (±1), `lib.rs` 43 (§2.6), `history_transfer.rs` 30 (§8.4),
`files.rs` 29, `remote_peer.rs` 21 (§8.5 for 12 of them), `update_adapters.rs` 15, `launch.rs` 14,
`license.rs` 12, `runs.rs` 2, `threads.rs` 2, `remote.rs` 8, `app.rs` 7, `main.rs` 7,
`update_macos.rs` 5, `update_recovery.rs` 5, `update_journal.rs` 11, `skills_bootstrap.rs` 11,
`desktop_shutdown.rs` 10, and the single-line files.

Nothing in this round is pushed: the three commits stay on `test/cov2-tauri` for the supervisor to
merge.

## 9. Round 13 (2026-12-09) — the watchdog's absence, and a class for every remaining line

Branch `test/cov2-tauri`, worktree `.worktrees/cov2-tauri4`, base `353e7b785`, rustc 1.99.1,
`ulimit -n 8192`, `HOME` isolated to `<worktree>/target/test-home`, both legs with
`--features test-support`. Script `coverage/2026-12/tauri/r4/measure.sh` — round 12's shape plus
one environment variable (`FUTUREOS_DRIVE_RECOVERY_SECS`), and `classify.py` in the same
directory is the ledger's judgement table checked against the profile: it refuses to print a
file whose classes do not add up to that file's measured count.

Round 12 took the lane **689 → 655** (its base's number → the 70 s point of §8.1's ladder) and
left it with two blocks marked "waiting for a product decision". This
round answered that by measurement rather than by more cases, and closed what the answer
allowed:

| | round 12 (70 s settle) | round 13 (+ the recovery phase) |
|---|---:|---:|
| lane `DA:0` | 655 | **625** |
| executable lines | 14 521 | 14 540 |
| line coverage | 95.489 % | **95.702 %** |
| `agent_supervisor.rs` | 140 | **124** |
| `commands/files.rs` | 29 | **15** |
| `update.rs`, `terminal/server.rs`, `lib.rs`, `history_transfer.rs`, `remote_peer.rs` | 186 / 66 / 43 / 30 / 21 | unchanged |

Wall clock: the first run rebuilt the instrumented tree (10 m 27 s, `run.log` 12:17:30→12:27:57);
the run that produced the numbers above is a warm one (4 m 20 s, `run3.log`
12:35:58→12:40:18), of which the driver is 89.5 s — 70 s settle plus the 19 s the loss window
needs before the watchdog may act.

### 9.1 The judgement, before the code: none of the 485 remaining lines is class `A`

`classify.py` over the seven largest files (485 of the lane's 625) gives this split. `A` is
empty on purpose: an `A` row is "an existing harness can execute and assert this", and after
twelve rounds there is no such row left in these files — every one of them needs something that
does not exist yet (`B`), a platform or lane (`C`), or is unreachable by construction or already
waived (`D`, `T4`-`T6`).

| file | `DA:0` | A | B | C | D | T4 | T5 | T6 | what `B` needs |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `commands/update.rs` | 186 | 0 | **128** | 4 | 42 | 4 | 7 | 1 | three seams: `download`, `confirm`, `commit` (§2.8.1) |
| `agent_supervisor.rs` | 124 | 0 | **71** | 34 | 3 | 5 | 8 | 3 | a busy spell (owned Agent reporting work), a give-up episode, a shutdown while the driver runs |
| `terminal/server.rs` | 66 | 0 | 0 | 11 | 0 | 3 | 44 | 8 | — (nothing: the reachable lines are covered; §2.5's ±1) |
| `lib.rs` | 43 | 0 | 0 | 0 | **37** | 2 | 1 | 3 | — (the `Wry`-only global and the listener bodies the mock runtime discards) |
| `commands/history_transfer.rs` | 30 | 0 | **4** | 0 | 0 | 19 | 4 | 3 | a failing `get_session_entries_page`; a page over the 16 MiB budget |
| `commands/remote_peer.rs` | 21 | 0 | **19** | 0 | 0 | 2 | 0 | 0 | a history read and a thinking-level probe the host's *own* Agent answers (§8.5) |
| `commands/files.rs` | 15 | 0 | 0 | 7 | 0 | 0 | 8 | 0 | — (the OS arms launch a file manager) |

The `B` rows are not one shape, and the difference is the whole point of this section:

* **update.rs's 128** are behind a *product* decision. §2.8.1's three seams are still the only
  way in, and nothing in this round found a fourth: the block is `install_app_update_inner` from
  `.map_err("Failed to download and verify")` to its end, and its three walls (a minisign
  signature no fixture can produce, a native dialog answer, a real platform installation) are
  properties of the product, not of the harness.
* **agent_supervisor.rs's 71** are behind a *harness* decision, and this round spent 24 of them
  (§9.3). What remains needs an Agent that misbehaves in ways a clean stop does not: an owned
  Agent that reports work while unresponsive (`BusyDecision::Wait`, 489-515, and `Stall`,
  522-538), a give-up episode (three attempts and their cooldowns → 542-546, 606, 621-643,
  662-676), or a shutdown that starts while the driver is still alive (378).
* **remote_peer.rs's 19** are behind a *defect*, not a fixture: §8.5 measured that the in-process
  bridge answers neither mock, and that a forwarded `get_session_entries` aborts the test
  process with a stack overflow. The round-3 fixture the work list named for this block is the
  fixture that already fails; another one cannot help until that recursion is located inside
  `future_host`.

### 9.2 What closed: 30 lines, and the 8 that moved the other way

`agent_supervisor.rs` 140 → 124 closed exactly the recovery branch:
`419, 422-423, 439, 444-447, 452, 461-462, 468, 473, 485-487, 541, 547, 551-554, 566, 568`.
`files.rs` 29 → 15 closed the command wrapper (232-234) and the macOS OS layer's failure arm
(350-360).

Eight lines read `DA:0` in this run that read `DA>0` in round 12's `settle70`:
`972-978, 982` — `request_quit`'s exit-cleanup failure and its `QUIT_PENDING` reset. No source
change touches that path; it is the same interleaving sensitivity §8.1 recorded for
`agent_supervisor.rs` (150 → 158 at a fixed settle between rounds), and this round's own two
runs show it again: `gated-recovery` reads 116 for the file, `gated-recovery3` 124, and the
only difference between the dumps is that same 972-983 region. **The watchdog closure is stable
across both runs; the quit path is not.** A future round should quote the run, as §2.5 says.

### 9.2.1 One run is discarded, and the flake it exposed

`gated-recovery2` is **not** a measurement and its 1063 is not a number to quote: leg 1 failed,
`cargo llvm-cov` stops at a failed test binary, the driver never ran, and the report covers a
suite that did not finish. The failure was
`commands::agent::tests::sandbox_maintenance_commands_parse_agent_results` —
`Invalid Windows sandbox reset response.` at `commands/agent.rs:423`, i.e. the scripted mock
answering the default script between `script_mock_agent(...)` and the call. It passed alone, and
it passed in two full `--lib` runs at 393 tests (85 s and 117 s) on this same tree, so it is a
**flake under the instrumented suite's load**, not a regression: the same class this lane has
recorded before (§2.9's `±1`, §8.1's 150 → 158). Seen once in three instrumented runs; worth a
watch, not a fix on this evidence.

### 9.3 `agent_supervisor.rs` — 140 → 124, and why the shared lock was the wrong instrument

The work list asked whether these lines could be taken "by holding one lock so a sibling fixture
cannot rewrite the process-global state between two polls" — the round-5 rework of
`the_recovery_poll_reports_the_same_phase_as_the_plain_poll`, which flaked to
`left="ready" right="incompatible"` under the parallel suite. **They could not, and the reason
is structural, not a matter of locking:** every line in that block is `#[cfg(not(test))]`. The
lib leg does not compile the watchdog at all, so no lock across two reads can execute it; the
lock fixes a *different* test (a lib-leg case over `agent_status`'s poll), and that case is
green this round without any change to it.

What the block needed was **an absence**. `spawn_agent_watchdog` is the only code in the crate
that acts on a dead Agent, and until this round the one host that runs it — the main-thread
driver — never let the Agent die: `probe_local_agent` answered `Attached` on every look, so
`ReadinessLoss::confirmed` (≥3 failed probes **and** ≥15 s) never returned true.

The seam is `test_support::stop_agent_for_tests`: the production `AgentHost::stop` (the same
full cleanup `quit` runs), not a simulated absence. The driver grows one opt-in phase
(`FUTUREOS_DRIVE_RECOVERY_SECS`, unset in every ordinary run) that stops the Agent and waits for
the replacement, and the assertion is the replacement — `agent_phase_for_tests()` must read
`Ready` again, so a watchdog that logged a restart without performing one fails rather than
passing on its own log line. That failure is a **panic in the driver**, not a printed warning:
the phase's non-recovery arms `assert!`/`panic!`, so the run exits non-zero and the target is
red. (The first cut printed instead and would have passed a non-recovery; caught while
re-reading §9.6 against the code, corrected in the same round.) The phase lives in the driver's
own test file, which the lane does not instrument — none of the 58 `SF:` records is under
`tests/` — so making the failure loud costs the lane no lines. Measured, from
`gated-recovery3-leg1.log`:

```
Agent readiness loss confirmed: … state="startable" failures=6 lost_for_ms=15024
Agent recovery: the Agent is gone; starting a replacement (attempt 1/3)
embedded Agent ready                                       (+47 ms)
gui_main_thread_drive: the watchdog confirmed the loss and recovered the Agent within 45s
```

Two details the numbers show that the code comments predicted: `430-431` (the "did not finish
its cleanup" notice) stays `DA:0` **while 436-439, the branch it lives in, closed** — the branch
ran and its 30 s rate limit suppressed the line, because `last_notice` had been set 15 s earlier
by the loss confirmation; and `468`/`473` closed although the loss was confirmed, because the
first two looks of the spell were unconfirmed and took the `continue`.

### 9.4 `commands/files.rs` — 29 → 15

Two cases, both asserting a refusal rather than a launch:

* `the_reveal_command_refuses_a_blank_path_before_the_file_manager` calls the *command*
  (`reveal_in_file_manager`), not its injectable seam — the wrapper the webview reaches, which
  no test had ever called. A blank path is refused by the shared validation before the OS layer
  is consulted, so nothing opens.
* `revealing_a_path_that_vanished_reports_the_opens_own_words` runs the macOS OS arm against a
  path that is gone. `open -R` answers with an error and opens no window (`The file … does not
  exist.`), which is what a user's "Show in folder" reports for a moved file. The file already
  had this shape (`open_path_runs_the_real_os_fallback_chain`), so it is not a new kind of case.

What is left is the two arms that *succeed* at opening something — `open_folder_with_system`
(286-289) and the `native_separators` (306-308) it calls — i.e. `C`: they launch the OS file
manager, and the wrapper takes the OS layer as a parameter only for its callers, not for
itself. Eight assertion-failure closures are `T5`.

### 9.5 The blocks this round did not move, and what each is waiting for

* `terminal/server.rs` **66**: `classify.py` assigns **44 of them to `T5`** — the end-to-end
  fixtures' own socket readers and DSR responders (a `Message::Text` arm the server never sends,
  the frame decoder). The production rows are `T6` (a listener that cannot register, a transient
  accept error) and `C` (a client that vanishes mid-stream, a `Lagged` subscriber). Nothing here
  is "a case nobody wrote": §2.5's ±1 is the whole story of this file's number.
* `lib.rs` **43**: 37 `D` (the process-global `APP_HANDLE`, the menu/window listener bodies the
  mock runtime discards, `run_with`'s five failure arms), which is §2.6 unchanged.
* `history_transfer.rs` **30**: 19 `T4` — 17 field lines plus the two `#[tauri::command]`
  attribute lines — with §8.4's per-line table and §8.6's falsification still the evidence.
  The 4 `B` rows need a failing page read or an over-budget page, i.e. a host Agent that fails.
* `remote_peer.rs` **21**: 19 `B`, all behind §8.5's defect.
* `update.rs` **186**: unchanged, and §9.1 says why. The file's 42 `D` rows include the 33-line
  `acknowledge_update_repair` (concrete `AppHandle<Wry>` and a blocking native dialog), whose
  only alternative is a product seam as large as the ones §2.8.1 lists.

### 9.6 What these cases assert, and what they do not

| case | assertion | a mutation that would still pass |
|---|---|---|
| the driver's recovery phase | the host reaches `Ready` again after a production `stop`, having logged both the confirmation and the attempt; otherwise the phase `assert!`/`panic!`s, so a watchdog that only logged fails the run. This is the driver's **only** failing arm: `report_checks` states the target's contract is "never fail", which holds for every environment-dependent observation it reports (the update-installation rows print `MISMATCH` and pass). The exception is safe because the phase cannot run without `FUTUREOS_DRIVE_RECOVERY_SECS`, so no default suite run reaches it — and a measurement run that reported a failed recovery while exiting 0 would be quoted as a recovery | `host.recover` replaced by a no-op *that also* left the phase `Ready`; it does not, which is why this one is an assertion and not a log scrape |
| `the_reveal_command_refuses_a_blank_path_before_the_file_manager` | the command's own wrapper refuses before the OS layer (the seam's `unreachable!` closures are not on this path) | none that matters: the line it closes is one call |
| `revealing_a_path_that_vanished_reports_the_opens_own_words` | `open -R`'s non-zero status becomes the message the user sees | a path that exists: the case would then open a window, so the input is the assertion |

### 9.7 What is still not measured

`update.rs` **186** (§2.8.1's three seams), `agent_supervisor.rs` **124** (§9.1's three harness
shapes), `terminal/server.rs` 66, `lib.rs` 43, `history_transfer.rs` 30, `remote_peer.rs` 21
(§8.5's defect), `update_adapters.rs` 15, `launch.rs` 14, `license.rs` 12, `update_journal.rs`
11, `skills_bootstrap.rs` 11, `desktop_shutdown.rs` 10, `files.rs` 15, `remote.rs` 8, `app.rs`
7, `main.rs` 7, `update_macos.rs` 5, `update_recovery.rs` 5, `debug.rs` 8, `threads.rs` 2,
`runs.rs` 2, `scheduler/mod.rs` 3, `tasks.rs` 4, and the single-line files.

Nothing in this round is pushed: the commits stay on `test/cov2-tauri` for the supervisor to
merge.

### 9.8 A caveat this round measured about earlier rounds' evidence

Re-running the driver to verify §9.3's phase printed, on this host, mismatches in a scenario an
**earlier** round used as evidence:

```
gui_main_thread_drive: update installation ran the real worker against temporary bundles
  (5/10) derived values match; failed: the real worker announces READY, takes COMMIT and
  completes the install, a successful install reports no restore, so the old bundle stays
  staged, the installed bundle now carries the candidate, the bundle it replaced is retained
  beside it, for rollback, the worker records the install as awaiting validation
```

This is by design, and the design predates this round: `report_checks` states the driver's
contract is to "never fail this target — its contract is that it adds no red to a suite whose
subject is not its own code". So the target passed with five of ten derived values disagreeing.
The consequence for the ledger is narrow but real: **lines closed by the driver's
update-installation scenarios are closed by *execution*, not by agreement** — the code ran, and
the run said the install did not do what the scenario expected. Anyone reading §2/§7's install
rows as "behaviour verified" should read them as "reached, and the probe currently disagrees".

Not fixed here (it is not this round's block, and the mismatch may be an artefact of the
headless fixture rather than a product defect — `Candidate executable probe timed out` appears
in the same output, which points at the environment). It is the first thing a round that touches
the install path should re-measure.

### 9.9 A run this round does not count: `ENOENT` on re-exec under load, not a red lane

Verifying the commit after the assertion change, one `cargo test -p futureos` run exited **101**
with three (and in that run, five) lib tests failing at the same line:

```
thread '…terminal_server_info_reports_not_ready_before_bind' panicked at
  desktop/src-tauri/src/commands/terminal.rs:60:14:
  spawn the isolated test process: Os { code: 2, kind: NotFound, message: "No such file or directory" }
```

Every one is the same failure: the "isolated environment" helper re-execs `current_exe()` and the
**spawn** fails with `ENOENT` — no assertion, no product code under test. At that moment the host
was at **load 28.7** with four sibling lanes compiling (`future-agent` ×2, `future-host` ×2), and
the worktree's `target/debug/deps/` came back empty afterwards, so `cargo` had to relink for the
next invocation.

What settles it as environmental, measured rather than assumed:

- the same three tests pass alone on the same tree (`3 passed; 390 filtered out`, 0.10 s);
- three full `cargo test -p futureos` runs on the same commit are green — 393 + 2 + 2, exit 0,
  142 s / 112 s / 107 s — including one immediately after the red run;
- the red run's wall clock was *shorter* (80 s) because it died early, and its failures are
  spawn errors, while the three green runs' lib leg finished in 107.70 / 82.65 / 83.88 s.

So: **a lane run that reports `spawn … NotFound` is not a lane result.** Re-run it; do not touch
the tests and do not treat it as a regression. (Same family as §9.2.1's mock-script flake, but
this one is the filesystem, not a fixture script.)

## 10. Round 14 (2026-12-10) — the download wall falls, and the three files it was hiding

Branch `test/cov2-tauri5`, worktree `.worktrees/cov2-tauri5`, base `36f8a65ef`, rustc 1.99.1,
`ulimit -n 8192`, `HOME` isolated to `<worktree>/target/test-home`, both legs with
`--features test-support` (`cargo llvm-cov --no-report … --lib` then `--no-default-features
--features test-support`, one merged `cargo llvm-cov report`). Script
`coverage/2026-12/tauri/r5/measure.sh <tag> 70 45`; every number below is from this tree, measured
in this round — no artifact from an earlier round is quoted. Files: `before.info` (before the
code change), `final.info` (after), the per-line diffs `da0diff.py` / `spans.py` in the same
directory, and `gates.log` + `gate-*.log` for the checks.

| | `DA:0` | executable lines | line coverage |
|---|---:|---:|---:|
| round 13 (doc §9), 70 s + 45 s | 625 | 14 540 | 95.702 % |
| **this round, before** (same knob, current tree) | **618** | 14 542 | 95.750 % |
| **this round, final** | **592** | 14 604 | **95.946 %** |

The executable-line count rises by 62 because the round's own case is 62 executable lines; the
lane counts what it adds, as every round does.

| file | before | final | what moved |
|---|---:|---:|---|
| `commands/update.rs` | 186 | **172** | the download-success path (§10.2) |
| `commands/update_adapters.rs` | 15 | **7** | `prepare`'s facade — nobody had ever called it (§10.2) |
| `commands/update_macos.rs` | 5 | **2** | `Prepared::new`'s first three lines (§10.2) |
| `terminal/server.rs` | 67 | 66 | `553` closed; §2.5's ±1, see §10.1 |
| `agent_supervisor.rs`, `lib.rs`, `history_transfer.rs`, `files.rs`, `remote_peer.rs` | 116 / 43 / 30 / 15 / 21 | unchanged | §10.4, §10.5 |

### 10.1 Why `before` reads 618 and not round 13's 625

`da0diff.py ../r4/gated-recovery3.info before.info` prints exactly two rows, and both are
fluctuations that round 13 documented about itself:

* `agent_supervisor.rs` 124 → 116: **972-978 and 982 closed** — `request_quit`'s exit-cleanup
  failure report and its `QUIT_PENDING` reset. §9.2 already recorded that these eight lines read
  `DA:0` in that round's quoted run and `DA>0` in its sibling, with no source change between them.
  This run took the covered side.
* `terminal/server.rs` 66 → 67: **553 opened** — §2.5's ±1.

Nothing else differs, per file or in total. So the content of the branch's base and of round 13's
is the same and the two numbers are two looks at it; **618 is what this tree reads at this knob**,
and the round's own delta is quoted against it.

### 10.2 `update.rs` — the wall that was said to be unclimbable, climbed

`§2.8.1` filed 129 lines behind three walls and called the first one a property of the product:

> **`update.download()` verifies a minisign signature.** `mock_app_with_updater` pins
> `pubkey: "dummy"`, and `minisign-verify` is verify-only — there is no signing crate anywhere in
> `Cargo.lock`, so no fixture can produce a payload that passes.

Both premises are true. The conclusion is not: `tauri-plugin-updater` 2.14.1 ships, in its own
`src/updater.rs` `mod offline_tests`, a throwaway key pair and the signature it made **of the
four-byte payload `test` for version 2.0.0** (`PUBLIC_KEY` / `SIGNATURE`, "generated with
`tauri signer generate`"). A fixture needs no signing code to use it — a signature made once,
elsewhere, can be replayed over its own fixed payload. That is what
`install_app_update_carries_a_verified_download_into_preparation` does: it pins that public key
(`mock_app_with_signed_updater`), serves `test` as the download body and that signature in the
manifest (`signed_manifest_json`), and `install_app_update_impl` then walks the production path
past the line that used to be the end of the world.

What the case asserts, in the order the run reaches them:

| assertion | what it pins |
|---|---|
| the error does **not** contain `Failed to download and verify the update` | the signature check passed — the one thing the payload and the pinned key prove |
| the error contains `Update preparation failed; current services are still running` | the run continued through both stage records, the `spawn_blocking`, the join, and stopped at `adapters::prepare`, which refuses the four bytes |
| `journal::latest()` reads `targetVersion == "2.0.0"`, `outcome == "failed"`, and a diagnostic carrying that same refusal | the record's version can only come from the manifest the check accepted, and the refusal is what was persisted — a journal that never reached `downloading` cannot produce it |

**What closed: 26 lines, 25 of them behind the download wall and one interleaving line.**

| lines (post-change numbering) | n | what they are |
|---|---:|---|
| `update.rs` 1930-1942, 1944 | 14 | `stage("verified")`, `stage("preparing")`, the operation and signature clones, the `spawn_blocking` closure and its `adapters::prepare` call, the join `map_err`, and the two-line preparation `map_err` |
| `update_adapters.rs` 10-16, 25, 31 | 8 | `prepare`'s own signature, the `let _ = signature` line, the `Prepared::new(bytes, operation)` macOS dispatch and the closing brace. **No case had ever called this facade**: its only caller is `install_app_update_inner`, so the wall was hiding the adapter too |
| `update_macos.rs` 86-88 | 3 | `Prepared::new` — the first three lines of the chain's entry |

The surprise is the second row. A "product decision" was masking an *untested facade* in a
different file; a judgement written from reading the blocked region alone would have kept saying
so. That is the general lesson for this ledger: when a wall falls, re-read the *callers* the wall
was hiding, not just the block behind it.

**What it does not close, and where the next wall actually is.** `1945` (`stage("prepared")`) and
everything after it — the confirmation block (`1948-1982`) and the install worker
(`1985-2104`) — stay dark, and the reason is sharper than §2.8.1 had it. Wall 2 is not "the flow
blocks on a native dialog *after* `prepare`"; it is `prepare` itself:

```
Prepared::new(bytes, operation) → Self::prepare_at(…, bundle()?)
bundle()  = extract_path_from_executable(std::env::current_exe())     update_macos.rs:12-17
```

A test binary is not inside an `.app`, so `bundle()` refuses **before the payload is looked at**.
A successful `prepare` therefore needs a bundle-shaped `current_exe()` that the lane can be
*installed into* — a production-shaped fixture, not a payload. So:

* the native dialog (`1951-1955`'s `blocking_show`, wall 2 of §2.8.1) is no longer the binding
  wall; it is behind one that is harder to move;
* `adapters::commit` (wall 3) is untouched: `update_adapters.rs` 32-35, 42-43, 45 are the seven
  lines of the refusal to install, and they need a real platform installation to run.

The three-line seam table in §2.8.1 stays a **product decision** for the remaining 103 lines, with
one correction: the `download` row of that table would close 14 lines *for free*, without any
seam, which is what this round did.

### 10.3 The remaining `update.rs` lines, class `C` where they are class `C`

`§2.8`'s per-cluster table is unchanged for every group it lists — the `#[tauri::command]`
attributes (`1761`, `1817`), the `T5` panic arms of the restart cases (`1438`, `1554`, `1569`),
the platform-unmeasured `relaunch` set (`1603-1605`), `check_app_update`'s wrapper and body
(`454-457`, `460-461`), the platform gate (`479`), and the `T5` install closure (`760-763`). The
remaining 172 lines group as follows, all in this round's numbering:

| lines | n | class | mechanism | positive control |
|---|---:|---|---|---|
| `1844-1851`, `1854-1855`, `1857-1879` | 33 | `T1` | `acknowledge_update_repair`: a concrete `AppHandle<Wry>` (`tauri::test` only builds `MockRuntime`) and a body that opens a blocking native dialog — §2.8's row, unchanged | `journal::acknowledge_repair`, the only thing the body changes, has the `update_journal.rs` cases |
| `1945`, `1948-1962`, `1964-1983`, `1986-2132` | **119** | product decision (§2.8.1) | a **successful `prepare`** — which needs `current_exe()` inside an installed `.app` (§10.2) — and past it `adapters::commit`'s real platform installation. The confirmation block in between is reachable only behind that same `prepare`, so it is not the binding wall it was called | `adapters::prepare`'s refusal is now asserted end to end (§10.2); `install_after_cleanup`'s restore / no-restore arms have their own cases |
| `159` | 1 | `T6` | `confirm_update_startup`'s `journal::confirm_startup` **failure** report: the journal write succeeds in the fixture | the call itself is covered by the driver's `Stable` arm (§2.9.1) |

### 10.4 `agent_supervisor.rs` — 116 lines, and the judgement the work list asked for

The work list asked for a ruling on the arms this file has been calling "waiting for a product
decision" since round 12. The ruling is: **not a product decision, and not drivable by a test
either.** Every remaining block that is not `T1`/`T4`/`T5`/`T6` needs a *state the host cannot be
put in from the driver*, so those lines are `C` — a lane the harness does not have — and the busy
spell's 29 would need a **fourth seam in `future_host`**, which this campaign has not approved
(§3 lists the three that were).

| lines | n | class | mechanism (why the driver cannot get there) | positive control |
|---|---:|---|---|---|
| `489-490`, `492-493`, `497-498`, `501-502`, `504`, `508-510`, `512-515` | 16 | `C` | `BusyDecision::Wait`'s logging. The decision needs `busy.observe(work, activity, now)` to see **work in flight while the probe is unconfirmed**: `host.owned_work_reading()` (`agent_supervisor.rs:485` → `host/src/agent_host.rs:384`) reads the live Agent, so a stopped Agent reports no work and a running one answers the probe. An RPC that answers while the handshake times out is a wedged Agent the driver cannot manufacture | `BusyWatch`'s own cases (`agent_supervisor.rs:1020-1094`) pin `Wait` / `Stalled` / `NotBusy` and the no-progress limit; only the *rendering* of that struct is unmeasured |
| `524-525`, `529`, `532-533`, `536`, `538` | 7 | `C` | `BusyDecision::Stalled`'s log: the same reading after `BUSY_NO_PROGRESS_LIMIT` with nothing moved. Same seam | same |
| `542-546`, `606`, `621-624`, `630-643`, `662-670`, `672`, `676` | 35 | `C` | the give-up episode: three restart attempts, their cooldowns, then `give_up`. Round 13's recovery phase performs **one** recovery; a give-up needs three *failures* — a replacement Agent that starts and dies again, three times, across wall-clock cooldowns — and the driver's own assertions would then run on a host that is deliberately dead | `RestartBudget`'s own cases (`packages/rpc/src/supervision.rs`) and the reference phase's single recovery (§9.3) |
| `378` | 1 | `C` | `if crate::desktop_shutdown::is_stopping() { return; }` inside the loop: the driver would have to be *quitting* for a whole 3 s look, and everything the run exists to measure is gone once it is | the stopping check's other call sites are covered by the quit cases |
| `393`, `395-396` | 3 | `C` | the busy spell's *end* notice — needs a spell to have started, i.e. the seam above | `busy.clear()`'s return is asserted by `BusyWatch`'s cases |
| `415-416` | 2 | `C` | `LocalAgentState::Blocked`'s notice: an Agent that answers the RPC and fails the readiness handshake | `agent_status_requires_the_running_agent_version_to_match` covers the status side |
| `430-431`, `436-438` | 5 | `C` / `T4` | the "did not finish its cleanup" notice and its 30 s rate limit. Measured again: the branch (`436-439`) closes in the recovery run while `430-431` stay dark, because `last_notice` was set 15 s earlier by the loss confirmation — §9.3's finding, unchanged | the recovery run itself |
| `851-858`, `979-981`, `983` | 12 | `T1` | `confirm_quit`'s and `request_quit`'s dialog-answer closures: they run only when a native dialog is **answered** | `a_quit_confirmation_is_asked_once_and_the_second_request_answers_it` covers the call and the armed flags behind them |
| `365-367`, `908`, `912-913`, `919-920`, `988-990` | 11 | `T6` | the watchdog's `tokio` runtime build failing, `force_exit_process`'s body (compiled to `std::process::exit` under `#[cfg(not(test))]`) and the two `thread::Builder::spawn` failure arms | their `Ok` halves are what every driver run and every quit case does |
| `108`, `457`, `556-557`, `563-564`, `567` | 7 | `T4` | a pattern alternative no value selects (`Unresponsive(detail)`) and `tracing` field-expression lines of events that do run | the events are captured and parsed by §2.9's cases |
| `713-715`, `723-725`, `1029`, `1066`, `1127`, `1596-1598`, `1600-1601`, `1635`, `1785-1786` | 17 | `T5` | the fixtures' own failure-only arms and assertion-message expressions: they execute only when a case fails | every green run is their `Ok` half |

So: **nothing in this file is a product decision**; 69 of its 116 lines are class `C`, and 29 of
those (the busy spell's wait and its end) would become reachable with **one** seam in
`future_host` — a probe result that fails while the activity read still reports work in flight.
The other 40 `C` lines need a looped failure (the give-up episode), a quit that lasts a look, or an
Agent that answers one RPC and not the other; the remaining 47 are `T1`/`T4`/`T5`/`T6` as §2.9
classified them. Whether to add the fourth seam is a decision for the campaign, not for a test
writer.

### 10.5 `commands/remote_peer.rs` — the overflow reproduces on this tree; the arm stays OPEN

§8.5 left `159`, `169-173` as `B` because the fixture it named aborted the process. This round
measured both halves of that sentence again, and got a cleaner answer than either the ledger or
the work list had:

* **The arm runs when *some* Agent mock is up.** A `get_session_entries` forwarded through
  `remote_peer_request` in the peer fixture answered
  `{"offset":0,"nextOffset":0,"total":0,"hasMore":false,"entries":[]}`, and the profile of that
  (failed, see below) run reads **`159`, `169`, `170`, `171`, `172`, `173` all `DA>0`** — the lease,
  the request and the `remote_reply` hand-off. The lines are not unreachable; they are
  *unreliably* reachable, because which mock answers depends on what else the process is running.
* **The abort also reproduces, from a case that owns its mock.** Alone, without a sibling's mock,
  the same request answered
  `Err("unable to connect to Future Agent (unix:///tmp/future-501/…sock: transport error)")` —
  no abort. With `mock_agent_lock()` + `ensure_mock_agent()` + `script_mock_agent` answering
  `get_session_entries` (the fixture §8.5 named), the process died exactly as §8.5 recorded:

  ```
  thread 'tokio-rt-worker' has overflowed its stack
  fatal runtime error: stack overflow, aborting
  … (signal: 6, SIGABRT: process abort signal)
  ```

  Same base, same crate, same command; the recursion is still unlocated and still inside
  `future_host`'s forwarding path.

Therefore **no case is committed for this arm**: one that owns the mock aborts the suite, and one
that does not is green or red depending on which sibling test happens to be running — the
non-determinism §9.2.1 and §2.9 warn about, in its worst form. `159`, `169-173` stay `B`, and
`186-198` (`remote_peer_probe_thinking_level`) with them. The next useful check is unchanged from
§8.5 and does not belong to this lane: reproduce the overflow inside `future_host`'s own bridge
test, where the Agent mock is reachable without the peer fixture, and fix the recursion.

The run that produced the line evidence above is **not a measurement**: leg 1 exited 101 on the
case that answered (it had been written to assert the error), `cargo llvm-cov` stopped there, and
`after2.info` covers a suite that did not finish — the failure mode §9.2.1 documents. Its profile
is quoted for **individual `remote_peer.rs` lines only**, never as a lane total (`1032` there is
not a number to quote; the round's number is `final.info`'s 592).

### 10.6 Gates

`gates.log` on this tree: `cargo fmt -p futureos --check` **0**, `cargo clippy -p futureos
--all-targets --features test-support -- -D warnings` **0**, the same clippy with
`--no-default-features` **0**, `cargo test -p futureos --lib --features test-support` **394 passed
/ 0 failed** (66.9 s), `cargo test -p futureos --lib --no-default-features --features test-support`
**25 passed / 0 failed**, `cargo test -p futureos --test gui_main_thread_drive --features
test-support` **0** (its own reported contract, at the default 2 s settle). One earlier gate run in
this round failed on `fmt` (the new assertion's line exceeded rustfmt's 100-column width) — fixed
before the run whose logs are quoted, and the failing log was overwritten.

### 10.7 What is still not measured

`update.rs` **172** (103 behind §2.8.1's two remaining walls, 11 a `C` download-failure report),
`agent_supervisor.rs` **116** (§10.4), `terminal/server.rs` 66, `lib.rs` 43, `history_transfer.rs`
30, `remote_peer.rs` 21 (§10.5), `update_adapters.rs` 7, `launch.rs` 14, `license.rs` 12,
`update_journal.rs` 11, `skills_bootstrap.rs` 11, `desktop_shutdown.rs` 10, `files.rs` 15,
`remote.rs` 8, `debug.rs` 8, `app.rs` 7, `main.rs` 7, `update_macos.rs` 2 (187, 285),
`update_recovery.rs` 5, `threads.rs` 2, `runs.rs` 2, `scheduler/mod.rs` 3, `tasks.rs` 4, and the
single-line files.

Nothing in this round is pushed: the commits stay on `test/cov2-tauri5` for the supervisor to
merge.

## 11. Round 15 (2026-12-10) — four fixtures that had only ever been entered from one side

Branch `test/cov2-tauri6`, cut `--no-track` from round 14's tip `fdcaa679c` (round 14 was still
unmerged when this round started: `origin/dev-huichen` was at `1b65c249a`). Artifacts in
`coverage/2026-12/tauri/r6/`: `before.info` / `final.info` (the numbers below), `measure.sh` (the
two-leg runner; it fails if either leg fails, §9.2.1), `gates.sh`, `da0lines.py`, `filezeros.py`,
`da0diff.py` (line-set diff **by source text**, not by number).

### 11.1 The baseline was 600, not the 592 the previous round reported

`before.info` on this tree with no source change reads **600** `DA:0` (14 604 executable lines,
95.892 %). §10's `final.info` read 592. The difference is the same eight lines §9.2 and §10.1
already name: `agent_supervisor.rs` 972-978 and 982 — the quit-request region whose dialog callback
runs or does not run depending on how the driver's quit lands — here **dark again**, so
`agent_supervisor.rs` reads 124 (final: 116). This is the third observation of that same
fluctuation and the reason a lane number is only comparable within one tree: `da0diff.py` against
`fdcaa679c` reports those eight lines as *cleared* with no code change anywhere (their texts are
`.buttons(MessageDialogButtons::OkCancelCustom(...))`, `if !FORCE_QUIT_REQUESTED.load(...)`, …).

So this round measures **600 → 560**, and the eight quit-path lines are counted as what they are:
a measurement artifact, not progress. Subtracting them, the code-only improvement is 600 − 8 −
560 = **32** lines.

A second run of the same tree (the machine gate re-running `measure.sh final 70 45` after the
ledger was written) reads **561**: the extra line is `terminal/server.rs:553`, a `break;` in the
quit-wait loop — the single-line interleaving §2.5 already documents, which flips between runs on
unchanged code. `da0diff.txt` is that run's diff and reports it as the *only* newly dark line
(`terminal/server.rs: dark 66 -> 67, NEW DARK x1: break;`), so the lane number for this tree is
**560-561**, and the round's progress is stated against the same-tree `before` of 600 either way.

### 11.2 What moved, by content

`da0diff.py` (text-aligned: it reads each dark line's source text out of `fdcaa679c` and the
working tree, so a test inserted above a dark line does not read as a change) reports **cleared 40,
newly dark 0**:

| file | before | final | what the cleared lines are |
|---|---:|---:|---|
| `license.rs` | 12 | **1** | `refresh_from`'s commercial write (31, 33-42) |
| `launch.rs` | 14 | **3** | `apply_relay_from_argv`'s two flag arms and `_ => {}` (93-102, 104) |
| `commands/files.rs` | 15 | **8** | `open_folder_with_system` and the non-Windows `native_separators` (286-289, 306-308) |
| `desktop_shutdown.rs` | 10 | **7** | `perform_stop`'s runtime-build-failure arm (37-39) |
| `agent_supervisor.rs` | 124 | 116 | the §11.1 fluctuation — no code |

The four cases, each one a fixture path that had only ever been entered from its *other* side:

- `license::tests::an_undecided_installation_records_what_the_endpoint_answers` — the existing
  `explicit_editions_do_not_send_a_request` covers `refresh_from`'s early return (`edition.is_some()`),
  so the request, the community answer and the commercial write had never run. Same one-shot HTTP
  fixture, state left null: a `community` answer must leave the installation **undecided** (that is
  the module header's "a later launch asks again"), a `commercial` answer must be written down.
- `launch::tests::the_relay_flags_on_the_command_line_reach_this_launch` — `apply_relay_from_argv`
  reads `std::env::args()`, which a body cannot forge; the case re-execs the test binary with
  `-- --relay http://relay.test:1234 --relay-ca /tmp/relay-ca.pem` (the `in_child_process` pattern
  `lib.rs:2290` uses) and asserts both getters. **Negative control run**: with the expected
  endpoint deliberately changed to `http://WRONG.test:9` the child fails at the assertion, printing
  `left: Some("http://relay.test:1234")` — proof the child really executes these lines and the
  flag really arrives (a test that passes without the child would be worthless here). The
  environment is cleared inside the child because `relay::endpoint()` and `ca_path()` both let
  `FUTURE_RELAY_*` win over the flags.
- `commands::files::tests::the_folder_fallback_reports_the_opens_own_words_when_the_folder_is_gone`
  — `reveal_falls_back_to_the_nearest_existing_folder` covers the successful fallback; the arm
  where the *folder* has gone too was unentered. Calls the private `open_folder_with_system` on a
  path under `/futureos-no-such-root-cov100` (verified: `open` exits 1, "does not exist", opens no
  window) and asserts the message prefix.
- `desktop_shutdown::coordinator::tests::a_stop_without_a_cleanup_runtime_still_completes` — the
  `build` closure is already a parameter of `begin_with`, so no seam was needed: pass a builder
  that returns `Err`, then assert the stop still reaches the end of its work
  (`wait_for_worker_for_test`) and that the snapshot carries
  `Desktop cleanup runtime unavailable: …`. That text can only exist if this arm ran, which is the
  positive control; the contract it pins is "a quit does not hang because the OS refused a thread".

One line was made dark *by* this round and removed again: the first version of the launch case
built its failure report lazily, and `String::from_utf8_lossy(&output.stderr)` inside an
`assert!` message is a line no passing run evaluates. The report is now hoisted before the
assertion, the same rule `skills_bootstrap.rs:408`'s comment states, and `da0diff.py` reports
**newly dark 0**.

### 11.3 The judgements that stay dark

Each row states the mechanism, the `file:line`, and a positive control — a line that *is* executed
and would change if the mechanism were different.

**`update_adapters.rs` 7 (32-35, 42-43, 45) — `C`, the `commit` façade.** `commit` takes a
`Prepared`, and the only producer is `prepare` (20-21), which reaches
`Prepared::new → bundle() → extract_path_from_executable(current_exe())` (`update_macos.rs:12-17`,
86-88): the test executable is not inside an installed `.app`, so it refuses before unpacking.
Positive control: `Prepared::commit` itself is covered by the `gui_main_thread_drive` driver's
`prepare_and_commit` path, so the arm is not "never executed code" — it is code whose *only*
entrance needs a bundle-shaped `current_exe()`. Building one (copy the binary into a fake
`.app/Contents/MacOS`) would make the app believe it is installed while the bundle has no
`Info.plist`-declared payload, and the packaging path that consumes it is what the product
decision covers, not the test.

**`update.rs` 172 — product decision, unchanged from §10.** 103 lines sit behind the same bundle
wall and 11 are the `C` download-failure report. Nothing in this round moved them.

**`update_journal.rs` 11.** 170-173 is the lease-acquisition `Err` arm (a lock file that cannot be
created or locked); 269 is Windows-only (`raw_os_error() == Some(32)`, a sharing violation) and
270 the generic open error, both for `observer.lock`; 281 is the `warn!` for a failed
`cleanup_confirmed`; 419 is the `?` at the end of the journal constructor's `write_json_atomic`
call; 237/284 are block terminators whose regions are the `save_record(...)?` tail; 855 is the
Windows half of a `cfg!(windows)` **runtime** branch in a test — on macOS/Linux it is dead by
platform, not by logic. Positive control: 853 (`expect_err("a directory can never be opened as
the lock file")`) is executed in this run and proves the "directory in place of the lock file"
shape the 269-270/170-173 rows would need; it is applied to a *different* function, and reaching
those three needs the journal's own constructor path with that shape, which no entry point exposes
without also failing the earlier `latest.json` write (419).

**`skills_bootstrap.rs` 11.** 51-53: `kill()` on a child that `is_some()` — std's `Child::kill`
succeeds on a zombie and only errors once the pid is reaped, and the reaping path clears the slot
this arm tests, so no schedule lands there without a seam. 111: the `_ => {}` that
`#[non_exhaustive]` on `CommandEvent` requires — unreachable while the released enum has no further
variants (the comment above it says so). 240/273/301: the `None` arm of a `PATH` restore in three
**test** fixtures — reachable only in a process whose `PATH` was already unset. 405: the
`if !finished { child.kill() }` timeout arm. 478: an `assert!` message argument, evaluated only on
failure. 623-624: `panic!("unknown case {case}")` for a case id the same test's `match` cannot
produce. Positive control: 404/407 (`child.wait_with_output().unwrap()`, the finished path) run in
this measurement, so the *loop* is exercised and only its timeout arm is dark.

**`desktop_shutdown.rs` 7 (33, 47-52).** `#[cfg(all(feature = "gui", not(test)))]`: in the lib
**test** build `cfg(test)` is set, so these lines are not compiled at all; they exist only in the
driver's non-test compilation of the same crate, and the function that owns them (`perform_stop`,
26) is module-private, called from `coordinator.rs:24` — the driver cannot reach it. Positive
control: 37-39 in the same function are now executed by §11.2's case, so the function is measured
in both compilations and only the `not(test)` arm is out of reach. Making it reachable would mean
exporting the terminal-manager freeze/shutdown to a non-test build, i.e. a `pub` seam whose only
consumer is a test — the thing §10.4's rule forbids.

**`commands/files.rs` 8 (604, 612, 625, 626, 645, 660, 682, 683).** Every one is a `panic!` or
`unreachable!` *closure* passed into an already-covered function by an existing test — e.g. 645
`|_| panic!("a missing file must not be revealed as-is")` inside
`reveal_falls_back_to_the_nearest_existing_folder`. They are the tests' own failure branches: they
run only if the code under test does the wrong thing. Positive control: the sibling arm on the same
call (the `|folder| { … }` closure at 646-659, executed) covers the same call site.

**`launch.rs` 3 (136-138) and `license.rs` 1 (12).** `interactive_terminal()` returns "stdin *and*
stdout is a terminal". Under `cargo test` the answer depends on whether the suite was started from
a terminal, so any assertion bakes the developer's shell into the result; the deterministic half
(redirect both to pipes) would pass even if the function dropped one conjunct, so it cannot
discriminate the mutation it would claim to catch. `license.rs:12` is `refresh()`'s
`tracing::warn!` for a failed `refresh_from` — `refresh()` pins the production URL (`LICENSE_URL`,
8) and is called by the launcher, so driving it means a real request to `dl.future-os.cn` and the
assertion would be "a network failure was logged": environment-dependent, and the ten-second
timeout it can spend is worth more than the line. Positive control for both: the *covered* siblings
(`launch.rs:104` now executed; `license.rs:31-42` now executed) show the surrounding function runs.

### 11.4 The busy seam — proposal only, not applied

§10.4 lists 29 `agent_supervisor.rs` lines that need the supervisor to observe an agent that is
already busy. This round adds no fourth seam (the rule §9 set). The proposal for the campaign's
decision:

> **Where**: `host/src/agent_host.rs:384` (`owned_work_reading`) — the existing reading of "this
> host has owned work in flight". **What**: expose that reading through the bridge the desktop
> already holds (one accessor on the client side, returning the same boolean the host computes),
> so `agent_supervisor` can ask "is the agent busy" through a path a test can answer without
> starting an agent. **Why one seam and not a test hook**: the supervisor's busy branch is the
> product behaviour that keeps a restart from killing a running turn; a `#[cfg(test)]` override
> would measure the override, while an accessor that production also uses measures the real
> reading. **Cost**: one public method plus its wiring; four supervisor arms (489-515) become
> drivable. **Blast radius**: `host/` public surface — hence the campaign's call, not this lane's.

### 11.5 `commands/remote_peer.rs` 21 — still OPEN, and now with a smaller recipe

Unchanged from §10.5 and **not** worked around: the forwarded `get_session_entries` over
`mock_agent_lock` + `script_mock_agent` reproduces `thread 'tokio-rt-worker' has overflowed its
stack` (SIGABRT) on this tree, so the fixture cannot produce a *deterministic* pass — the arm is
reached, the process dies. Without a mock the same request answers `Err(unable to connect to
Future Agent)`, which the lane's failure run already profiles (the six executable lines have a
count there). The overflow belongs to the host lane's stack depth, not to this crate's tests.

### 11.6 Gates

`gates.sh` on this tree (`gates.log`): `cargo fmt -p futureos --check` **0**; `cargo clippy -p
futureos --all-targets --features test-support -- -D warnings` **0**; the same clippy with
`--no-default-features --features test-support` **0**; `cargo test -p futureos --lib --features
test-support` **398 passed / 0 failed** (78.3 s); `--no-default-features` **27 passed / 0 failed**;
`cargo test -p futureos --test gui_main_thread_drive --features test-support` **0**. The two legs
count 394 → 398 and 25 → 27 because this round adds four cases (two of them gui-only: the child
re-exec, which needs the real argv plumbing, and the shutdown case).

### 11.7 What is still not measured

`update.rs` **172**, `agent_supervisor.rs` **116** (§10.4 + §11.4), `terminal/server.rs` 66,
`lib.rs` 43, `history_transfer.rs` 30, `remote_peer.rs` 21 (§11.5), `update_journal.rs` 11,
`skills_bootstrap.rs` 11, `files.rs` 8, `debug.rs` 8, `remote.rs` 8, `desktop_shutdown.rs` 7,
`update_adapters.rs` 7, `app.rs` 7, `main.rs` 7, `launch.rs` 3, `update_macos.rs` 2, `threads.rs`
2, `runs.rs` 2, `license.rs` 1, `menu.rs` 2, `ipc_harness.rs` 1, `skills.rs` 1, and the
single-line files.

Lane total: **560** `DA:0` of 14 690 executable lines (**96.188 %**; the machine gate's re-run of
the same tree reads 561 — `terminal/server.rs:553`, §11.1), from 600 / 14 604 (95.892 %) on the
same tree, same knob.

Nothing in this round is pushed: the commits stay on `test/cov2-tauri6` for the supervisor to
merge.

## 12. Round 16 (2026-12-10) — the command shims, and why the cheapest-looking file was the one that could not be driven

Branch `test/cov2-tauri7`, cut `--no-track` from round 15's tip `800abdd89` (round 15 was unmerged:
`origin/dev-huichen` was at `9025949bc`). Artifacts in `coverage/2026-12/tauri/r7/`: `before.info` /
`final.info`, `measure.sh`, `gates.sh`, `da0diff.py` (text-aligned), `filezeros.py`, `da0lines.py`,
and the logs named below.

### 12.1 The baseline was 560, and two of the three `before` runs were not measurements

`before.info` on `800abdd89` reads **560** `DA:0` (14 690 executable lines, 96.188 %) — line for
line round 15's `final.info`, which is the point of cutting from that tip: the number is
reproducible *on that tree*, so the round's delta is real and not a knob difference.

Two earlier `before` runs were discarded, and both are worth recording because each has a different
lesson:

- **leg 2 exited 101 because the tree was dirty.** The first run started on the pristine tree, but
  this session edited `app.rs`/`remote.rs`/`main.rs` while it was in flight; `cargo llvm-cov` recompiled
  mid-leg and the new `main.rs` case failed in the headless leg (`dispatch_update_helper` is
  `#[cfg(feature = "gui")]`, so without the feature the binary never reaches the worker and
  `Launch::parse` takes over). Executable lines read 14 708 instead of 14 690 — the tree, not the
  suite — which is how the contamination was caught. **Rule: nothing in `desktop/src-tauri` is
  edited while `measure.sh` runs**, and the case now carries the `feature = "gui"` gate it was
  missing.
- **leg 1 exited 101 on the pristine tree**, 397 passed / 1 failed:
  `commands::agent::tests::sandbox_maintenance_commands_parse_agent_results` panicked at
  `commands/agent.rs:417` with `Invalid sandbox probe response: missing field 'available'`. The
  product `probe_sandbox()` was answered by a mock that did not carry the field, i.e. **another
  case's `script_mock_agent` answered this one** — the process-wide mock slot the agent-mock
  fixtures share, the same shape §10.5 records for `remote_peer`. Round 15 measured the same
  commit green twice, so it is intermittent, not a regression; the log is kept as
  `before-run.flaked.log`. No assertion was weakened for it: the third run passed and is the
  measurement.

### 12.2 What moved, by content

`da0diff.py` against `800abdd89`: **cleared 9, newly dark 0** (560 → 551, 14 725 executable lines,
96.258 %).

| file | before | final | cleared |
|---|---:|---:|---|
| `commands/remote.rs` | 8 | **5** | the three device commands' `#[tauri::command]` attribute lines (57, 71, 115) |
| `main.rs` | 7 | **3** | the update-worker dispatch (34, 36, 37, 38) |
| `commands/update_journal.rs` | 11 | **9** | `confirm_startup`'s observer-lock open arm (269's guard, 270) |

- **`remote.rs`** — `async_command_wrapper_rejects_malformed_body` listed only `remote_start`, so
  `remote_unpair_device`, `remote_disconnect_device` and `remote_takeover` were never rejected and
  their attribute lines (the macro's argument-deserialization `?`, class W5, see
  `commands/ipc_harness.rs`'s header) stayed dark. The same fixture now covers all four; nothing
  new was added, the list was completed.
- **`main.rs`** — `a_malformed_update_worker_invocation_is_reported_by_the_entry_point` runs the
  real launcher (`launcher_binary`, the fixture `main.rs`'s own tests already use) with
  `--app-update-macos-worker` and no arguments: the worker refuses at
  `commands/update_macos.rs:309-312` before touching the filesystem, so the entry point's dispatch
  and its error arm (`console::eprintln!` + `ExitCode::FAILURE`) are executed, and the case also
  asserts the data directory was never resolved.
- **`update_journal.rs`** — `confirm_startup_reports_an_observer_lock_it_cannot_open` reuses the
  `seed(...)` fixture the three existing `confirm_startup` cases use and turns `observer.lock` into
  a **directory**: the open fails with `EISDIR`, whose raw code is not Windows' 32, so the generic
  arm must report rather than return "nothing to confirm". The positive control is right beside it:
  `latest_refuses_an_observer_lock_that_fails_for_an_unexpected_reason` drives the same arm in
  `latest()`, and the new case's assertion is on the reported cause (`contains("directory")`), which
  only that arm can produce.

### 12.3 `commands/app.rs` — the file that looked cheapest and could not be driven at all

`set_window_caption_colors` (39-52: signature, the non-Windows `Ok(())` and the closing brace) was
this round's first target: a sync command, no side effects off Windows, and `commands/ipc_harness.rs`
exists to invoke commands through real IPC. It does not work, and the compiler says why:
the command takes **`tauri::AppHandle`** — the concrete `Wry` runtime — not `AppHandle<R>`, so
`tauri::generate_handler![set_window_caption_colors]` on a `MockRuntime` app fails with
`AppHandle: CommandArg<'_, MockRuntime>` unsatisfied (E0277). There is no `_with` body to call
either: the non-Windows arm *is* the whole body.

Positive control, and the reason this is a `C` row rather than a "no fixture" one: the commands that
*are* generic over the runtime are drivable — `remote.rs`'s four were driven this round through the
same harness — so the boundary is the concrete runtime type, not a missing harness.

### 12.4 The judgements that stay dark

**`commands/app.rs` 7 (39-43, 50, 52)** — as above: concrete `AppHandle`, E0277 from the compiler,
no `_with` seam.

**`main.rs` 3 (25, 35, 61)** — 25 is `dispatch_agent_helper` answering `Ok(())`: the only argv that
enters it is `--linux-sandbox-helper`, and on macOS `future_agent::cli::run_from_args` refuses by
design (the existing case asserts that refusal and its `FAILURE` exit), so the success half exists
only on Linux where the same argv runs the real helper. 35 is the same shape for the update worker:
`Ok(())` means a **privileged** hand-off completed. 61 is `futureos_lib::run()` returning `Ok` —
a real GUI session that starts and quits cleanly; every test path is a refusal assertion.

**`commands/remote.rs` 5 (29, 32, 33, 150, 151)** — 29-33 is `remote_start`'s uncategorized local
fault: `remote::enable()` reports every failure it can produce as an `Ok` status carrying a
`reason` (the `RemoteFailureReason` table), and `remote_start_surfaces_a_degraded_status` drives that
categorized arm through this very command as the positive control. 150-151 is `open_url`'s opener
closure: there is no injectable opener at this entry point, and the four existing calls
(`remote.rs:222-225`) all fail the scheme guard *before* it — a validation-passing URL would hand a
real `http(s)` URL to the user's browser during the suite.

**`commands/update_journal.rs` 9.** 170-173 is `acquire_transaction_lease`'s non-`WouldBlock`
failure: `transaction_lock()` opens the file first (so "directory instead of file" fails there, at
145), and the remaining cause is a filesystem that refuses `flock` outright (`EOPNOTSUPP` on
NFS/SMB) — APFS does not, which is why the code's own comment (158-162) describes the 2026-11 red
run that made it report *which* failure it was. 237/284 are block terminators of the `save_record(...)?`
tails; **419** sits behind an ordering wall that is worth stating precisely: any shape that breaks
`write_json_atomic(<root>/latest.json)` at 415-419 also breaks an earlier step of the same
function — `read_latest()` at 92-103 runs first and reads that very path (a directory there fails
`fs::read`, a malformed file fails the record validation at 123-131), and `tempdir_in(root())` at
388-390 fails on a root that cannot create files. 281 is the `warn!` of a failed
`cleanup_confirmed`; 855 is the Windows half of a `cfg!(windows)` runtime branch in a test.

**`menu.rs` 2 (59, 66)** — the `?` of `PredefinedMenuItem::hide` / `::quit` with a formatted title.
Those constructors fail only if the OS refuses the menu item; no fixture makes AppKit refuse.

**`commands/ipc_harness.rs` 1 (29)** — `"http://tauri.localhost"`, the Windows/Android half of a
`cfg!` runtime branch; dead on macOS/Linux by platform, exactly like `update_journal.rs:855`.

**`commands/skills.rs` 1 (70)** — already documented and *measured* in the file itself
(`commands/skills.rs:87-92` in this tree): the only argument is `AppHandle<R>` and
`AppHandle::from_command` is infallible, so no body reaches that error region — the harness's own
assertion ("should reject a malformed body") fails for this command because the malformed body is
accepted. The line moved 96 → 70 with the file; the row is unchanged.

### 12.5 `history_transfer.rs` 30 and `terminal/server.rs` 66 — a class, not thirty judgements

> **Corrected by §13.2.** The class is real and the recipe below runs, but its conclusion is wrong:
> with `debug` enabled the event *is* emitted and the field lines still count 0 — the mechanism is
> region attribution through the uninstrumented `tracing` crate, so those lines are unmeasurable
> (41 lane-wide, §13.3). Read §13.2 before acting on this section.

`history_transfer.rs`'s 30 dark lines are almost entirely the **field expressions of `tracing`
events**: 22-25 inside `prune_expired`'s `tracing::debug!`, 76-80 (`admission_failed`), 84-86
(`admitted`), 103-105 (the `debug_span!`), 116-117 (`prepare_failed`, stage=read), 128-130
(stage=encode_join), 132-133 (stage=encode), 135-137 (`prepared`), 146-147 (`created`), and the same
pattern at 234-256, 275, 299-308, 333-335, 409. The *functions* are covered — the events are not
emitted, because a disabled event never evaluates its fields, and the test process has either no
subscriber or one filtered above `debug`.

The mechanism is verified in `packages/logging/src/lib.rs`: `prepare(component, version, console,
verbose)` installs the subscriber **once per process** (`STATE.get_or_init`, 132), picks
`Profile::Detailed` when `verbose` **or when the version starts with `0`** (`for_version`, 60-66),
and builds its filter from `EnvFilter::try_from_default_env()` falling back to
`Profile::filter()` — whose `Detailed` arm is `debug` for `futureos_lib` (68-82). So the recipe for
the next round is concrete rather than speculative: run the case that drives the transfer in a
**child of the test binary** (`lib.rs:2290`'s `in_child_process` already calls
`prepare(Desktop, "0.0.0", true, false)`, which by `for_version` is `Detailed`), or set
`RUST_LOG=debug` in that child, and the same body lights these lines. This round did not spend the
remaining budget on it; it is the first item of §12.7's successor.

`terminal/server.rs` 66 is *not* one class: 140-168 and 512-559 are the pre-bind/quit-wait arms
already grouped in §2.5 (553's `break;` is the documented ±1, dark again in this measurement's
`final.info` — `da0diff.py` did not flag it, because it was dark in `before.info` too), while
1390-1401, 2006-2051 and 2693-2707 look like the `tracing` shape above and are ungrouped until
measured under a detailed subscriber.

### 12.6 Gates

`gates.sh` on this tree (`gates.log`), all six: `cargo fmt -p futureos --check` 0; `cargo clippy -p
futureos --all-targets --features test-support -- -D warnings` 0; the same with
`--no-default-features --features test-support` 0; `cargo test -p futureos --lib --features
test-support` **399 passed / 0 failed** (68.1 s); `--no-default-features` **27 passed / 0 failed**;
driver 0 (`driver completed`, hand-off on the first spawn). The lib count moved 398 → 399 for the one
new case; the headless leg stays 27 because `commands/update*` — and therefore
`confirm_startup_reports_an_observer_lock_it_cannot_open` — is behind the `gui` feature, and the
`remote.rs`/`main.rs` extensions add no case of their own (`main.rs`'s new case is `gui`-gated in a
bin target the headless leg does not run).

### 12.7 What is still not measured

`update.rs` **172**, `agent_supervisor.rs` **116** (§10.4; the `future_host` accessor proposal in
§11.4 still awaits the campaign's decision and no fourth seam was added), `terminal/server.rs` 67,
`lib.rs` 43, `history_transfer.rs` 30 (§12.5's recipe), `remote_peer.rs` 21 (§11.5, host lane),
`skills_bootstrap.rs` 11, `files.rs` 8, `debug.rs` 8, `update_journal.rs` 9, `app.rs` 7,
`update_adapters.rs` 7, `remote.rs` 5, `launch.rs` 3, `main.rs` 3, `update_macos.rs` 2, `threads.rs`
2, `runs.rs` 2, `menu.rs` 2, `license.rs` 1, `ipc_harness.rs` 1, `skills.rs` 1, and the
single-line files.

Lane total: **551** `DA:0` of 14 725 executable lines (**96.258 %**), from 560 / 14 690 (96.188 %) on
the same tree, same knob.

Nothing in this round is pushed: the commits stay on `test/cov2-tauri7` for the supervisor to merge.

## 13. Round 17 (2026-12-10) — the tracing field line is not a "disabled event", and 41 of the lane's lines are that shape

Branch `test/cov2-tauri8`, cut `--no-track` from round 16's tip `f886e62fe` (still unmerged:
`origin/dev-huichen` was at `5c119cf65`). Artifacts in `coverage/2026-12/tauri/r8/`: `before.info` /
`final.info`, `measure.sh`, `gates.sh`, `da0diff.py` (text-aligned), `lanesum.py`, `da0ranges.py`,
`classify-tracing.py` + `tracing-class.json`, `trace-region.txt`, and the logs named below.

### 13.1 Baseline, and the first `before` that was not a measurement

`before.info` on `f886e62fe` reads **551** `DA:0` of 14 725 executable lines (96.258 %) — line for
line round 16's `final.info`, which is what cutting from that tip is for. Both legs exited 0.

One earlier `before` at 04:10:03Z was **discarded for the reason §12.1 records**: this session edited
`history_transfer.rs` while leg 2 was in flight, leg 2 recompiled the lib, and the headless leg exited
101. The tell was again the executable-line count. The rule stands and was followed after that:
nothing under `desktop/src-tauri` is touched while `measure.sh` runs; the test below was written
*between* the pristine `before` and the `final`.

### 13.2 §12.5's recipe works, its conclusion does not — measured, not argued

§12.5 claimed the 30 `history_transfer.rs` lines were dark **because the events were disabled** and
that enabling `debug` would light them. This round ran that recipe exactly: a child of the
instrumented test binary with `future_logging::prepare(Component::Desktop, "0.0.0", true, false)`
installed, `Profile::for_version` (`packages/logging/src/lib.rs:60-66`) selecting `Detailed` and the
filter reaching `futureos_lib::commands::history_transfer` (`:68-82`, `:132` via `STATE.get_or_init`).

The event **is emitted** — the child printed 31 DEBUG lines, including
`event="history_transfer_retired" transfer_id=… reason="expired" age_ms=120000 total_bytes=2` — and
`llvm-cov show` on the child's own profile (`trace-region.txt`) reads:

```
   22|      1|            tracing::debug!(event = "history_transfer_retired", transfer_id = id,
   23|       |                window = %snapshot.owner, reason = "expired",
   24|      0|                age_ms = snapshot.created.elapsed().as_millis() as u64,
   25|      0|                total_bytes = snapshot.bytes.len());
```

Head counts 1, field lines count 0, with the values demonstrably formed. So the mechanism is **region
attribution, not filtering**: `tracing`'s macro expands the field expressions into code inlined from an
*uninstrumented* crate, and the region llvm-cov maps to those source lines is never incremented.
Enabling the event cannot fix it and neither can `RUST_LOG`; a class the lane had been carrying as
"drivable" is in fact **unmeasurable**. (The full suite agrees: the child case covered 36 lines of
*test* code and **0** product lines, so it was reverted rather than kept.)

### 13.3 The lane, classified by that measurement

`classify-tracing.py` scans each file, masks string literals, balances parentheses forward from every
`tracing::*!(` / `log::*!(` invocation, and asks of each dark line whether it falls inside such a span.
On `before.info` (551 dark):

| shape | lines |
|---|---:|
| `tracing` field continuation (unmeasurable, §13.2) | **41** |
| `tracing`/`log` macro head (statement never reached — an ordinary arm) | 24 |
| real code | 486 |

By file (`tracing-class.json`): `agent_supervisor.rs` 19 field + 7 head, `commands/history_transfer.rs`
18 field + 3 head, `commands/runs.rs` 2, `commands/threads.rs` 2. That reclassifies **65 of the lane's
551** lines — 41 permanently, 24 as unentered statements — and it applies inside `lib.rs` and
`terminal/server.rs` too, where field lines are part of those files' totals.

### 13.4 What moved

`da0diff.py` against `f886e62fe`: **cleared 1, newly dark 0** (551 → 550, 14 725 executable lines,
96.265 %).

- `commands/history_transfer.rs` 30 → **29**: `the_release_command_drops_only_the_callers_own_snapshot`
  now releases the same descriptor twice. The second release finds the cache entry gone, so
  `release_session_history_transfer` takes its `else` arm (`history_transfer.rs:307-309`) — the
  `history_transfer_release_missing` head is counted, and the assertion is a contract a frontend needs:
  unmount plus a user action can both release the same id, and the second must answer `Ok` rather than
  a refusal the panel would surface. Executable lines did not move, so this is a covered-arm gain, not
  a fixture gain.

### 13.5 `commands/debug.rs` 8 = **C**

23/25/26/27 and 105/107/108/109 are the `app.restart()` shims. `App::restart(&self)` is
`tauri-2.12.7/src/app.rs:606-634`, declared `-> !`: it either re-execs the process (after
`request_exit`) or, off the main thread, loops on `sleep(Duration::MAX)`. A child process therefore
never returns to flush a `.profraw` — no test, in-process or re-exec'd, can count those lines. Control:
the same file's non-restart commands *are* covered, so the shim is what blocks.

### 13.6 `skills_bootstrap.rs` 240/273/301 = **C**

These are the test fixtures' "restore the PATH we found" arms, which run only when the binary started
with **no** `PATH` at all. The only re-exec helper available, `future_host::test_support::reexec_test`
(`host/src/test_support.rs:39-69`), passes the parent's environment through verbatim — it can add or
override variables but cannot delete one, and cargo's harness needs `PATH` to find the child. Control:
`skills_bootstrap.rs:408` is a covered arm of the same fixture, so the fixture is instrumented and
reachable.

### 13.7 `terminal/server.rs` 66, grouped

- **Product failure arms — C.** 140-142 (`TcpListener::from_std` on a listener we just bound), 149 (the
  accept semaphore is never closed), 157 (`SERVER.get()` inside the accept task is `None` only before
  the cell is filled), 163-168 (transient accept error, `EMFILE`/`ECONNABORTED`), 512-513 (`activate()`
  returns `None` for an attachment that had already exited), 539-545 (lagged or closed event stream),
  555/559 (the viewer's socket dies mid-write), 724 (a request line the parser rejects). Each needs an
  OS- or peer-level failure the harness does not produce; the positive control for the *shape* is the
  covered sibling at 522-527, the same `send` failure on the exit frame.
- **Test-fixture arms — W-fixture.** 1175, 1229, 1390-1401, 1805, 1953, 2006-2051, 2080-2117, 2678,
  2693-2707: the in-file client that drives the server, on frame shapes (a text frame, a 126/127-length
  frame) its own suite never sends. Driving them means teaching the fixture to emit those frames —
  coverage of test code, with no assertion about the product.
- **553 is covered this run** (`break;` after a failed write to a terminal that has gone away): the ±1
  line §2.5 and §11.1 track, whose state co-varies with the quit-path fluctuation (§13.1), which is why
  the lane reads 66 here and 67 there.

### 13.8 Carried forward unchanged

`update_journal.rs` 9 (170-173 `flock` `EOPNOTSUPP`; 237/284 block terminators; 419's order wall — any
shape that breaks `write_json_atomic(<root>/latest.json)` first breaks `read_latest` or `tempdir_in`;
281; 855's Windows half), `commands/remote.rs` 5 (29-33 unclassified local failures against the covered
degraded case at 461-475; 150-151 an opener closure all four callers refuse before), `main.rs` 3 (25
Linux-only helper success, 35 privileged worker success, 61 `run()` returning `Ok`), `app.rs` 7 (§12.3:
concrete `AppHandle`, E0277 against `MockRuntime`), `update.rs` 172 and `update_adapters.rs` 7 (§11.5,
needs `.app`-shaped `current_exe()`), `agent_supervisor.rs` 116 (§10.4; the `future_host` accessor
proposal in §11.4 still awaits a campaign decision and **no fourth seam was added**), `remote_peer.rs`
21 still **OPEN** for the host lane (§11.5: `mock_agent_lock` + `script_mock_agent` + a forwarded
`get_session_entries` still aborts with `thread 'tokio-rt-worker' has overflowed its stack`).

### 13.9 Gates

`gates.sh` on this tree (`gates.log`): `cargo fmt -p futureos --check` 0; `cargo clippy -p futureos
--all-targets --features test-support -- -D warnings` 0; the same with `--no-default-features
--features test-support` 0; `cargo test -p futureos --lib --features test-support` **399 passed / 0
failed** (68.3 s); `--no-default-features` **27 passed / 0 failed**; driver 0. The lib count stays 399
because this round extended an existing case instead of adding one.

### 13.10 What is still not measured

`update.rs` 172, `agent_supervisor.rs` 116, `terminal/server.rs` 66, `lib.rs` 43,
`commands/history_transfer.rs` 29, `commands/remote_peer.rs` 21, `skills_bootstrap.rs` 11,
`commands/update_journal.rs` 9, `commands/files.rs` 8, `commands/debug.rs` 8, `desktop_shutdown.rs` 7,
`commands/update_adapters.rs` 7, `commands/app.rs` 7, `commands/update_recovery.rs` 5,
`commands/remote.rs` 5, and the single-digit files.

**Of those 550, 41 are field continuations that no test can move (§13.2-13.3)**; the rest are grouped
as above.

Lane total: **550** `DA:0` of 14 725 executable lines (**96.265 %**), from 551 on the same tree, same
knob.

Nothing in this round is pushed: the commit stays on `test/cov2-tauri8` for the supervisor to merge.

### 13.11 The lane's `--verify` cannot be `measure.sh`, and that is a gate bug, not a red lane
The todo for this round declared `--verify "bash coverage/2026-12/tauri/r8/measure.sh final 70 45 &&
cargo fmt -p futureos --check"`. Run by hand that command returns `MEASURE_EXIT=0` / `GATE_EXIT=0`
(`machine-gate.log`, twice). Run by the goal harness it was rejected with **`validator failed to run:
timeout after 120000ms`** — because the measurement is two instrumented llvm-cov legs plus the driver,
~4 minutes warm (04:28:54 → 04:32:32 in `final-run.log`), and a verify command is killed at 120 s.

Two consequences worth carrying:

- `future goal todo update` accepts `--text/--priority/--blocks/--acceptance/--owner` but **not
  `--verify`**, so a todo created with an unrunnable verify can only be closed with `--force` (this
  round's todo_3c7fb065a07b was, with the artifact evidence quoted) or superseded. The successor
  todo_5a2b536f7eb8 carried the same string and was superseded for that reason; todo_84e509579c6d
  replaces it.
- The gate that *can* run is **`coverage/2026-12/tauri/verify-round.sh <out-dir>`** (0.2 s): it asserts
  both legs' lcov exist, `final DA:0 <= before DA:0`, the executable-line count is *identical* between
  the two (a same-tree before/final whose exec count moved is a contaminated measurement — §12.1/§13.1
  caught two that way), `da0diff.txt` reports no newly dark line, all six gates recorded `exit=0` with
  passing test results, and every `cov2-tauri*` worktree is clean. Optional positional args pin the
  numbers the ledger claims. It re-measures nothing: `measure.sh` re-derives the lcov and
  `lanesum.py`/`da0diff.py`/`classify-tracing.py` re-derive every table from it.

## 14. Round 18 (2026-12-10) — on the merged tree, two fixtures that had only ever been entered one way

Branch `test/cov2-tauri9`, cut `--no-track` from `e38482177` (round 17's merge into `dev-huichen`,
which is also `origin/dev-huichen`). Artifacts in `coverage/2026-12/tauri/r9/`: `before.info` /
`final.info`, `da0diff.txt`, `gates.log`, `measure.sh`, `gates.sh`, `da0diff.py`, `lanesum.py`,
`da0ranges.py`, `darktext.py` (dark line + source text, mapped by suffix so a recording worktree can
be gone), `classify-tracing.py`, and the run logs.

### 14.1 Baseline on the merged tree, and what 551 there means

`before.info` on `e38482177` reads **551** `DA:0` of 14 725 executable lines (96.258 %) — the same
executable-line count as round 17, and the number needs one sentence of care: round 17's `final` was
550, and this tree *contains* that round's test, so the baseline is 550 + 1.

The extra line is `terminal/server.rs:553` (the `break;` after a failed write to a departed terminal),
which §2.5/§11.1 track as a ±1 fluctuation: it was covered in round 17's `final` and in its machine-gate
re-run, and dark in this round's `before`. `da0diff.py` between round 17's `final.info` and this
`before.info` says `terminal/server.rs: dark 66 -> 67` and reports `update.rs` as 172 → 172 despite
pairing 34 cleared against 37 newly dark **by text** — that is alignment noise: the rebase brought five
`#[cfg(...)]` attribute lines into `update.rs` from another session's Linux-CI fix, they shift every
following line, and the text-aligned diff then pairs a comment with a comment. The per-file DA:0 count
(172 → 172) is the reliable comparison; §13.1's "same tree only" rule is what keeps this honest.

The rebase also confirms a claim round 17 could only infer: those five added lines are attributes, not
executable lines, and the executable count stayed at 14 725 — **measured**, not argued.

### 14.2 What moved

**551 → 544** `DA:0` (14 738 executable lines, 96.309 %); `da0diff.py`: **cleared 7, newly dark 0**,
all seven in `lib.rs`. The `terminal/server.rs:553` line stayed dark in this run, so it is not part of
the delta — an earlier run of the same tree read 543 with 553 covered, which is exactly the ±1
fluctuation §2.5/§11.1 track, and both readings are in `final-run.log`/`final.info` history rather
than being averaged away.

Both are the same shape as round 16's `remote.rs` find: a fixture that only ever took one side.

- **`lib.rs` 557** — `emit_archive_changed_via`. `emit_via_helpers_route_both_arms` covers the Some arm
  of `emit_review_updated_via`, `emit_remote_activity_via`, `emit_thread_activity_via`,
  `emit_approvals_updated_via` and `emit_threads_updated_via`, and the None arm of each — but
  `emit_archive_changed_via` was missing from both the import list and the body, so its `Some` body had
  never run. The same fixture now does both arms.
- **`lib.rs` 1364-1369** — `retire_logging`. New `logging_retirement_tests`: with `HostLogging` in
  managed state, retiring must *take* the guard out and drop it (asserted by reading the state back and
  finding `None`), a second retirement on the same state must still be fine — exit paths can overlap —
  and a manager that never opened a log must take the `try_state` `None` arm instead of panicking. That
  is the contract behind "the next launch can reopen the file", and it covers the `Err` branch of the
  mutex lock only if the mutex were poisoned, so that stays dark (see §14.4).

### 14.3 `lib.rs`'s remaining 36, judged

- **`MockRuntime` cannot fail the window calls — C.** 169 (`unminimize`), 172 (`show`), 202
  (`set_focus`) are the error arms of `activate_main_window`, whose success path *is* covered (161-167
  and 131's caller). `tauri-2.12.7/src/test/mock_runtime.rs:986-988`, `:990-992`, `:1061-1063` return
  `Ok(())` unconditionally, so no fixture can reach them; the real Wry handle is the only producer.
- **Callbacks the mock runtime never delivers — W-callback.** 992/995 (`on_menu_event`), 1001 and
  1005-1019 (`on_window_event`: the non-`main` early return and all four `CloseAction` arms). These
  closures are registered on the builder; the mock runtime has no event loop and no OS to deliver a
  menu or close event, so they run only in a real app. Positive control: `close_action` itself is a
  pure function with its own unit tests, i.e. the decision is covered and only the wiring is not.
- **`APP_HANDLE`-Some arms — C for now.** 131 (`Event::ControlClaimed` → `activate_main_window`), 541
  (`emit_tasks_updated`), 840 (`emit_runtime_updates_on`). The existing suite relies on the
  process-global `APP_HANDLE` being *unset* (1872 asserts the None arm deliberately), so a test that
  set it would make other cases order-dependent — the same process-global hazard §10.5/§12.1 record for
  the mock-agent slot. The file's own `_via` convention is what makes 557 drivable; `emit_tasks_updated`
  has no `_via` sibling, so it stays unmeasured rather than becoming a flaky global.
- **Startup-failure arms — C.** 1042-1043 (`host_environment::initialize` failing inside `run_with`),
  1078-1081 (macOS menu build failing), 1402-1403 (`start_logging` failing inside `refuse_no_display`),
  1415 (terminal server bind failing inside `initialize_process_state`), 1455-1456 (Agent startup
  failing inside `dispatch_run_event_with_confirmation`). Each needs a broken environment at process
  scope while `run_with` builds a real app; the surrounding success paths are covered.
- **1353/1355** are the closing braces of `refuse_no_display`'s `if let Ok(lock)` / `if let Ok(logging)`
  chain (region ends), **1925** is a `return;` whose guard arm needs the same broken environment, and
  **3182** is `panic!("the Confirm arm must have run")` — the arm exists so a violated invariant is
  loud; a test that executed it would be asserting the bug. None of the four is a missed test.

### 14.4 Shape of the lane after this round

`classify-tracing.py` on `final.info`: **41 tracing field lines, 23 macro heads, 480 real code** (544
total). The macro-head count dropped 24 → 23 because round 17's `history_transfer_release_missing` head
is now covered; field lines are unchanged, which is the point of §13.2 — no test moves them.

Lane total: **544** `DA:0` of 14 738 executable lines (**96.309 %**), from 551 / 14 725 (96.258 %) on
the same tree, same knob. Of the 544, 41 are field continuations no test can move and 23 are macro
heads; the rest are the groups above.

Nothing in this round is pushed: the commit stays on `test/cov2-tauri9` for the supervisor to merge.
The round's gate is `coverage/2026-12/tauri/verify-round.sh coverage/2026-12/tauri/r9` (§13.11), which
runs in 0.2 s; the measurement itself is `measure.sh final 70 45`, ~4 minutes, and is not a verify
command because the harness kills those at 120 s.


Two corrections to the gate this round forced (§13.11's script): the worktree check is now scoped to
**this round's** `cov2-tauri<N>`, because `.worktrees/cov2-tauri8` came back as a checkout of
`dev-huichen` held by another session with ` M skills` / `?? supervision/` staged there — its dirt is
that session's work, not a defect in this round's artifacts; and the executable-line check now requires
`final >= before` with the delta printed instead of `==`, because a round that *adds a test* legitimately
grows the count (here +13), while §12.1/§13.1's contamination still shows up as the pinned numbers
failing.
## 15. Round 19 (2026-12-10) — every remaining small-file line judged, and one attribute line that no dispatch can count

Branch `test/cov2-tauri10`, cut `--no-track` from `063e0dab9` (round 18's tip, unmerged;
`origin/dev-huichen` was at `dae3caf42`). Artifacts in `coverage/2026-12/tauri/r10/`.

### 15.1 Baseline

`before.info` on `063e0dab9` reads **544** `DA:0` of 14 738 executable lines (96.309 %) — round 18's
`final.info` line for line, including the `terminal/server.rs:553` state the previous round recorded as
a fluctuation. Third reproduction of the same number on the same tree.

### 15.2 The unjudged small files, line by line

- **`commands/update_recovery.rs` 36-37 = C (`capture()`).** The wrapper welds `std::env::current_exe()`
  to the resolved CLI and hands both to `capture_under`; on macOS that path goes through
  `tauri_plugin_updater::extract_path_from_executable`, which (`updater.rs:1793-1815`) returns the
  executable's **parent directory** and only special-cases a path containing `Contents/MacOS`. Under
  `cargo test` the parent is `target/llvm-cov-target/debug/deps`, so driving `capture()` would sha256
  the entire build-output directory. The file's own doc comment says this: the two probes are split
  out so a test can fingerprint a throwaway tree "instead of the running build tree, which is what
  `capture` itself would hash". Positive control: `capture_under` has three cases.
- **`commands/update_recovery.rs` 181 / 214 = C (the test's own failure report).** 181 is
  `Ok(_) => panic!("a FIFO in the program tree is not a program file")` — the arm runs only when the
  invariant breaks; 214 is a format argument of `assert!`, evaluated only on failure. Same class as
  §14.3's 3182.
- **`tasks.rs` 85-89 = C, same class.** A `panic!` inside the woken-loop deadline check plus the three
  `{…}` arguments that build its message: a passing run never evaluates any of it. Positive control:
  the loop's `break run` and the `sleep` on either side are covered.
- **`menu.rs` 59, 66 = C (`?` regions).** The closing `)?)` of `PredefinedMenuItem::hide(app,
  Some(&format!(…)))` and `quit(…)`: the call's success half is counted on the line above, and what
  sits on 59/66 is the error-conversion region, which the mock runtime never enters (it builds items
  without a display server). Positive control: the single-line siblings 54/60/61 (`services`,
  `hide_others`, `show_all`) are covered, so the builder itself is exercised.
- **`commands/ipc_harness.rs` 29 = C (the other platform's spelling).** `"http://tauri.localhost"` is
  the Windows/Android half of a `cfg!` that const-folds away on macOS; the `else` half, line 31, is
  covered. Same shape as `update_journal.rs:269`.
- **`commands/skills.rs` 70 = C, measured.** The attribute line is `#[tauri::command]`'s wrapper for
  `bootstrap_builtin_skills`, a command that takes no arguments. Adding it to
  `command_wrappers_reject_malformed_bodies`' `assert_all_reject_bad_body` list was tried and **failed
  with `command bootstrap_builtin_skills should reject a malformed body`**: a zero-argument command
  accepts a raw-bytes payload, so the only body that reaches the wrapper is a valid one — and a valid
  one runs `spawn_native(run_builtin_skills)`, a real CLI child process. The one case that covers the
  body isolates that behind a re-exec precisely because it must clear the process-global `PATH`
  (`EnvGuard` is per-process); a second IPC-driven case would either race that global or install skills
  into the real home. Positive control: the other four commands in this file have counted attribute
  lines, because *their* malformed bodies are refused.

### 15.3 `commands/history_transfer.rs`'s non-tracing eleven

18 of its 29 dark lines are §13.2 field continuations. Of the rest:

- **94 and 275 are `#[tauri::command]` attribute lines, and 275 is now measured as uncountable.** A new
  case, `the_read_command_is_dispatched_through_its_attribute_line`, sends a well-formed IPC request
  (`InvokeBody::Json`, camelCase `transferId`/`offset`) to `read_session_history_transfer` for a
  descriptor that does not exist. The request **reaches the command body** — the assertion is the
  body's own refusal, `history_transfer_expired`, not a dispatch error — and `history_transfer.rs`
  stayed at **29 dark**, `275` included. So the attribute line of an `async` command is not counted
  even when the wrapper runs; §12.2's `remote.rs` result (malformed bodies count the attribute line)
  is a *different* macro shape. That is the second measured correction to a "class" in this ledger,
  and it is why the case is kept even though it moves no product line: it pins the IPC contract the
  panel depends on (command name, camelCase argument names, error string) and its measurement is the
  evidence.
- **128-133 = C.** 128-130 is the `spawn_blocking` **join** arm (the encoder task panicked); 132-133 is
  `inspect_err` for an encode that exceeded `BoundedJson`'s budget on the *command* path, which needs a
  history large enough to overflow it (~10 MB through the mock agent) while the direct `BoundedJson`
  case already covers the refusal itself.
- **333-335 and 409 = W-fixture.** `flush()` of the test's own `Capture` writer (tracing's fmt writer
  never flushes it) and the `InvokeResponseBody::Json` arm of a test-side helper.

### 15.4 What this round did not move, and why that is the finding

The lane went from **544 to 544** `DA:0` — no product line moved. `da0diff`: cleared 0, newly dark 0.
An earlier run of the same round read 543 with `terminal/server.rs:553` covered; that `break;` is the
±1 fluctuation §2.5/§11.1 track, and the run that is `final.info` has it dark. Both readings are in
`final-run.log`; neither is averaged.

That is the honest result: **the lane's measurable surface is exhausted short of two decisions.**
Of the residual:

- **41** lines are `tracing` field continuations, unmeasurable by construction (§13.2).
- **23** are macro heads whose statements are not reached; the reachable ones were taken in rounds
  17-18.
- The large files' remainders are arms that need a decision, not a test: `update.rs` 172 and
  `update_adapters.rs` 7 need a `.app`-shaped `current_exe()` (product scope, §11.5);
  `agent_supervisor.rs`'s busy region needs the `future_host` probe proposed in §11.4; `lib.rs`'s
  `APP_HANDLE`-Some arms need either a `_via` seam on `present_host_event`/`emit_tasks_updated` or
  acceptance that they stay dark, because the suite depends on the process-global being unset;
  `remote_peer.rs` 21 is the host lane's stack overflow (§11.5).
- The rest are platform halves (`cfg!`/`cfg(test)`), OS failures the mock runtime never produces, and
  test fixtures' own failure reports — each line named in §14-§15.

Lane total: **544** `DA:0` of 14 767 executable lines (**96.316 %**), from 544 / 14 738 on the same
tree. The 29 executable lines added are the new IPC case; its product coverage is zero, which is the
measurement §15.3 reports.

## 16. Round 20 (2026-12-10) — four rulings, three landed, and the one that turned out not to be a visibility problem

Branch `test/cov2-tauri11`, cut `--no-track` from `348357c80` (round 19's merge into `dev-huichen`)
and **rebased onto `75926900c`** (the tip `dev-huichen` had reached meanwhile) before the handoff; the
rebase was clean, and `git diff 348357c80 75926900c -- desktop/src-tauri` is empty, so this lane's crate
is byte-identical on both bases and the numbers below carry over without a re-measurement of `before`.
The gates were re-run on the rebased tree (all six green, §16.7).
Artifacts in `coverage/2026-12/tauri/r11/`: `before.info` / `final.info`, `da0diff.txt`
(`da0diff-raw.txt` is the unabridged text-aligned output), `gates.log` with `gate-*.log`, and the two
runners — `measure.sh` now takes a fourth argument, the opt-in installed-app phase
(`measure.sh final 70 45 1`).

### 16.1 Baseline

`before.info` on `348357c80`, no source change, reads **544** `DA:0` of **14 780** executable lines
(96.319 %). Per file and per line it is round 19's `final.info`; the executable count is 13 above the
14 767 §15 quotes, which is the merge that landed round 19's own IPC case rather than a line moving —
the `DA:0` set is unchanged, and the merge added no product line this lane did not measure.

### 16.2 What moved

`da0diff.py` (text-aligned: each dark line is paired with its own source text in the base commit and
in the working tree): **cleared 15, newly dark 0**, 544 → 529 of **14 864** executable lines
(96.441 %).

| file | before | final | what the cleared lines are |
|---|---:|---:|---|
| `commands/update_adapters.rs` | 7 | **0** | `commit`'s whole body (§16.4) |
| `commands/update_recovery.rs` | 5 | **2** | `capture()` and its call, 36-38 |
| `lib.rs` | 36 | **33** | 131, 541, 840 — the three `APP_HANDLE`-Some arms (§16.3) |
| `commands/update_macos.rs` | 2 | **1** | 187, `None => update_helper_program()?` |
| `terminal/server.rs` | 66 | **65** | the `break;` §2.5/§11.1 track — **not** progress |

`classify-tracing.py` on `final.info`: **41 field lines, 23 macro heads, 465 real code** (529). Field
lines and macro heads are unchanged (41/23) — this round moved only real code, which is what a round
that drives production wrappers should look like.

Measured **twice** on this tree (07:13Z and 07:26Z, each a full two-leg run from fresh profiles): both
read 529 / 14 864, and both `da0diff`s read cleared 15 / newly dark 0. The second run is the one
`final.info` holds — it followed the round's last source edit (§16.7).

The one line in that table that is not this round's work is `terminal/server.rs:553`: it was dark in
`before.info` and covered in `final.info` on unchanged code, which is the ±1 interleaving §2.5/§11.1
track. Counting it as progress would be the mistake §11.1 already corrected once, so the code-only
improvement is **544 − 15 + 1 = 530 → 529**, i.e. 14 lines.

### 16.3 `lib.rs` 131/541/840 — the `_via` convention extended, and the global stays unset

The three arms were `C` in §14.3 because the only way to enter them was to set the process-global
`APP_HANDLE`, which `1872`-and-friends depend on being **unset**. The file already had the answer in
its own idiom: `emit_review_updated_via(Option<&AppHandle<R>>)` and its siblings. Extended:

- `present_host_event` → the attached sink is now `present_host_event_via(handle, event)`; the sink
  the host bus holds is the one-line wrapper that passes `APP_HANDLE.get()`. `ControlClaimed`'s
  `activate_main_window` (131) and `Notification`'s emit read the parameter, and `AgentSettings` now
  forwards that same handle instead of re-reading the global — one handle per event, not two reads
  that could disagree.
- `emit_tasks_updated` → `_via` + `_on`; 541 is the `_on` body.
- `runtime_update_drain_loop` → the per-frame `if let Some(handle) = APP_HANDLE.get()` moved into
  `emit_runtime_updates()`, which passes what it read into `emit_runtime_updates_via`. The read is
  still **per frame**, which is production's timing: the global is published by `setup`, after the
  drain thread is spawned, so a value captured at start-up would be `None` for the life of the
  process. A comment on the function says exactly that, because the next reader's instinct is to hoist
  it.

The case is `present_host_event_via_routes_through_a_caller_supplied_handle`, plus four lines in
`emit_via_helpers_route_both_arms`; it drives both arms of all three through a mock handle and ends
with `assert!(APP_HANDLE.get().is_none())` — the invariant the rest of the suite needs, and the reason
the arm had to be entered by parameter rather than by setting anything.

### 16.4 The `.app`-shaped `current_exe()` — a fixture, not a product seam

The ruling approved putting the **driver binary inside a fake `Foo.app/Contents/MacOS`** so
`current_exe()` answers a bundle, and refused any product change if that turned out not to work. It
works, and nothing in the product path was touched to make it:

- The wrapper chain needs `bundle()` = `extract_path_from_executable(current_exe())`
  (`tauri-plugin-updater/src/updater.rs:1793-1815`): the executable's parent, except that a path
  containing `Contents/MacOS` resolves two levels up. From `target/llvm-cov-target/debug/deps` that
  is a build-output directory, and `prepare_with` refuses a target whose extension is not `app` before
  a single step of the chain runs — precisely why 86-88, 187 and 376-378 read as `T1`.
- `tests/gui_main_thread_drive` now copies itself into `<root>/installed-app/Foo.app/Contents/MacOS/
  gui_main_thread_drive` (with a four-key `Info.plist`) and re-executes it there. The copy is this
  same instrumented binary, so its profile merges; it starts no app, so it costs ~1 s. The phase is
  opt-in (`FUTUREOS_DRIVE_INSTALLED_APP=1`), the same shape as `RECOVERY_ENV`: copying a 213 MB
  binary is not something every `cargo test` should do.
- Measured, from `final-leg1.log`:

  ```
  gui_main_thread_drive: installed-app child ran the production wrappers (6/6)
  gui_main_thread_drive: installed-app phase ran the bundle-derived wrappers (2/2)
  ```

  The six are `installed_bundle()` (the `.app` really is what `current_exe()` names),
  `Prepared::new` (production: derives the target, stages beside it, probes the candidate, hands the
  bundle to *this executable* as `--app-update-macos-worker`; dropped, so the staging directory must
  not survive), `confirm(id)` (arms a staging directory and requires it gone), `capture()`
  (`ProgramFingerprint::capture` over `Contents/MacOS` and the host's CLI, not over the build tree),
  and the pair `adapters::prepare` + `adapters::commit` — the two calls `install_app_update_inner`
  actually makes, which is what took `update_adapters.rs` from 7 to **0**.
- What it does **not** buy, measured: `update.rs` is still **172**. The `.app` shape only moves the
  boundary; behind it sit the three walls §2.8.1 already filed as a product decision (a signed
  download, the native install dialog, the platform installer against the running bundle). This round
  did not reopen them.
- 86-88 and 376-378 were already counted covered in `before.info` (attribution from `prepare_at`, and
  the `?` region §2.4 names), so the lines this route actually cleared in those files are 187 and
  36-38 — recorded as such rather than as a larger win the route did not deliver.

### 16.5 `remote_peer.rs` 21 — moved out of this lane's account, one line pointing at the host lane

The ruling moved these 21 lines to the host lane (they are the `mock_agent_lock` stack overflow §10.5
and §11.5 reproduce; the code that overflows is `host/src/remote_peer/`'s). This ledger now carries
them as **host lane's**, not this lane's:

| lines | DA:0 here | owner |
|---|---:|---|
| `desktop/src-tauri/src/commands/remote_peer.rs` (the forwarded `get_session_entries` and its callers) | 21 | host lane — `host.md`'s "Cross-lane lines: measured here, exercised there" (`sessions_page` 6 + `request_within` 11, whose only callers are `commands/remote_peer.rs:139` and `:191`) |

The lcov number above still contains them, because the lcov is a per-file count and the file is in
`desktop/src-tauri`; the lane's own account is therefore **529 − 21 = 508** of 14 864. That
subtraction is bookkeeping, not coverage, and nothing here is claimed as measured.

### 16.6 The busy region — the approved accessor was already there; the state is the blocker (`C`)

The ruling approved one read-only accessor for `agent_supervisor.rs`'s busy region, on the condition
that it be the very `activity_snapshot` the watchdog already uses, promoted in visibility. Measured
first, then answered:

- **There is no promotion left to do.** `AgentHandle::activity_snapshot` is `pub`
  (`agent/src/service/activity.rs:43`), `AgentHost::activity` and `AgentHost::owned_work_reading` are
  `pub` (`host/src/agent_host.rs:356`, `:384`), and `classify_owned_work` is the only mapping from a
  snapshot to the verdict. This crate already reaches all of it through `crate::agent_host::host()`,
  and `test_support` already exposes a host action (`stop_agent_for_tests`). Nothing in the region was
  hidden by visibility.
- **What is missing is the state, and it is two-sided.** The region needs `busy.observe` to see
  `OwnedWork::Busy | Unknown` on a look whose probe is neither `Attached` (the spell is cleared,
  line 392) nor `Blocked` (413: `busy.clear(); continue`). So the host must be (a) owned, (b) its
  endpoint failing the readiness handshake, and (c) its control handle still reporting work — a
  stream or run in flight. The driver can produce (a) and the *absence* of (c): that is what its
  recovery phase measures, and its own comment records the reading as empty once the Agent is stopped.
  (c) together with (b) is the wedged-but-working Agent §10.4 describes, and this lane has no client
  seam that holds work open across a 15 s `ReadinessLoss` window.
- So the 16 + 7 + 3 lines stay `C`, and the class is unchanged from §10.4: not a product decision, not
  a visibility problem, a missing *fixture state*. What a future round would need is named here so it
  is not re-derived: an owned Agent with an open streaming RPC plus an endpoint that accepts and never
  answers the handshake — the probe reports `Unresponsive` for exactly that shape
  (`packages/rpc/src/supervision.rs:147-160`), and only `Blocked`/`Attached` are excluded.
- Positive control, unchanged: `BusyWatch`'s own cases pin `Wait`/`Stalled`/`NotBusy` and the
  no-progress limit; what is unmeasured is the loop's *rendering* of them.

### 16.7 Gates

`bash coverage/2026-12/tauri/gates.sh` (this round's copy in `r11/`): fmt, clippy gui, clippy headless,
`test-gui` **402 passed**, `test-headless` **27 passed**, and the driver — all six `exit=0`
(`gates.log`). The suite is one case above round 19's 401:
`present_host_event_via_routes_through_a_caller_supplied_handle`.

The gates recorded there are the ones that ran **after** this round's last source edit: the installed-
app knob's two constants carry `#[cfg(feature = "test-support")]`, because without it a
default-feature `cargo clippy --all-targets -- -D warnings` sees them as dead code — measured by
running clippy both ways (clean now, and the default-feature run is the one that would have failed).
The lane was re-measured after that edit, which is the `final.info` quoted above.

Machine gate: `bash coverage/2026-12/tauri/verify-round.sh coverage/2026-12/tauri/r11 544 529 14864`.

### 16.8 What is still not measured

- `update.rs` 172 and `update_adapters.rs`'s *flow* (only the wrapper moved) — §2.8.1's product
  decision, unchanged.
- `agent_supervisor.rs`'s busy region (§16.6) and its give-up episode, which needs three looped
  failures across wall-clock cooldowns.
- `lib.rs`'s callbacks the mock runtime never delivers (§14.3), the startup-failure arms, and the test
  fixtures' own `assert!`/`panic!` messages.
- `remote_peer.rs` 21, by decision (§16.5), owned by the host lane.
## 17. Round 21 (2026-12-10) — the `Blocked` arm was filed `C` and is not `C`, and the busy region is now pinned by measurement instead of by argument

### 17.1 Baseline

`before`: **530 `DA:0` / 14 864 executable** (96.434 %, 30 files with a miss), measured on this
round's start commit (`bad4bec1b`, round 20's merge) with
`bash coverage/2026-12/tauri/r12/measure.sh before 70 45 1` — the installed-app knob **on**, which is
what makes it comparable to round 20's 529; the first run of the day forgot it and read 573 (kept as
`before-da0-noinstalledapp.txt`, not used here).

### 17.2 What moved

`final`: **523 `DA:0` / 14 874 executable** (96.484 %, 29 files with a miss).
`da0diff.py … --base bad4bec1b` and the line-set diff (`da0lines.py before.info final.info`):
**cleared 7, newly dark 0**.

| lines | from |
|---|---|
| `scheduler/mod.rs` 79-81 | the new signed-in catalogue case (§17.5) |
| `agent_supervisor.rs` 415, 416 (and 412-414, 417-418 in any run without the new phase) | the stub endpoint (§17.3) |
| `agent_supervisor.rs` 108, 567 | run-to-run: dark in `before`, `DA>0` in both `final` runs on the same source — the same fluctuation §9.2 records |

The phase's own contribution is **7 lines**, isolated by the round's first final (`final-v1.info`, the
same tree without it): `agent_supervisor.rs` 119 → **112**, its whole `Blocked` arm dark there. Against
`before` the same phase shows as 2, because `before`'s run happened to catch a transient `Blocked` look
at 412-414/417-418 — precisely the nondeterminism the phase replaces. Executable lines moved
14 864 → 14 874: the stub's two-method `FutureAgent` impl and the phase body, nothing else.

### 17.3 `agent_supervisor.rs` 412-418 — §10.4's class was wrong, and the fixture is not a seam

§10.4 filed 415-416 `C` with a mechanism that was already correct — *"an Agent that answers the RPC and
fails the readiness handshake"* — and concluded that the driver cannot manufacture it. The state was
looked for in the *Agent*; it lives in the *endpoint*:

- `read_readiness` maps tonic's `UNIMPLEMENTED` on `get_agent_readiness` to
  `ConnectionError::Incompatible` (`packages/rpc/src/connection.rs:236-241`), and
  `classify_selection` turns every refusal that is neither transport-level nor an instance-lock yield
  into `LocalAgentState::Blocked` (`packages/rpc/src/supervision.rs:170`). A foreign or stale service
  on the endpoint is that state.
- `exercise_agent_blocked_wait` (`desktop/src-tauri/tests/gui_main_thread_drive/body.rs`) serves a
  `future_agent_server::FutureAgent` stub in-process whose `execute_command` returns
  `Status::unimplemented`, then diverts `FUTURE_AGENT_GRPC_ADDR` to it for at most 20 s — the same
  lever §16.6's busy phase uses (`host/src/agent_client.rs:106` re-reads the variable on every look).
  No product change, no seam: the stub is in the test target, and the real Agent keeps serving on its
  own endpoint.
- Measured (`final-run3.log`, leg1): `blocked=true warns=2 phase=Ready`. `warns=2` is **one** log line:
  the `warn!` carries the reason twice (field `%reason` and the message `{reason}`).
- The rate-limit path is a separate line: 417 (`}` after `last_notice = Some(now)`) is only counted
  when the body is *skipped*, so the phase holds the refusal across a second look (6 s). Measured:
  `final-v2` 113 → `final-v3` 112 with 417 the only line that moved.
- Control: 430-431/436-438 — the **other** Blocked-shaped notice, `recovery_requires_restart` — stay
  dark, so what the phase exercises is this arm's predicate, not "a log line near it".

So the class becomes **A**, measured. This is the third measured correction of a class in this ledger
(after §12.3 and §15.3's attribute lines), and the first where the class was wrong because a *fixture*
was assumed impossible rather than because a line's own record was misread.

### 17.4 §16.6, pinned: the busy region keeps `C`, now with a measurement behind it

§16.6 named the fixture a future round would need. The round built the first two halves and measured
the third to be absent:

- **owned**: the driver's embedded Agent, `AgentHost::phase()` reports it running.
- **probe unconfirmed**: a loopback listener that accepts and never answers gives
  `state=unresponsive detail="Agent readiness could not be verified: … Timeout expired …; local startup
  is forbidden" failures=3 lost_for_ms≈19 523` (`ReadinessLoss::confirmed`, supervision.rs:185-195).
- **work in flight**: absent, measured twice — `wait=false`, `owned_work_reading()` = `Idle` →
  `NotBusy` → the same look goes on to `Agent recovery: the Agent is gone; starting a replacement
  (attempt 1/3)`.

Two mechanisms the ledger had assumed are now measured and recorded so they are not re-derived:
`stream_events`' `WorkGuard` is dropped when the function returns (not tied to the stream), so **an
open streaming RPC does not make `activity_snapshot()` report busy**; and `recover()` blocks the
starting thread, so in the `owned && handle == None` window (`Err("Agent is still starting")` →
`Unknown`) the loop never reaches a look. What would produce work in flight is a run inside the driver
process — i.e. a model provider there — which is a product seam this campaign has not approved.

The 16 + 7 + 3 lines stay `C`. What changed is the status of the judgement: from "the state cannot be
built" (a claim) to "two of three halves are built and the third is a run" (a measurement). Positive
control unchanged: `BusyWatch`'s own cases pin `Wait`/`Stalled`/`NotBusy`; what is unmeasured is the
loop's rendering of them.

### 17.5 The audit: every one of the 523 dark lines has a class

Checked file by file against the sections that enumerate them; six files had lines that no section had
judged, or whose judgement had been implicit. **No `OPEN` line remains** (`remote_peer.rs` 21 is a
decision, §16.5, owned by the host lane), and **no `B` line remains**: the `_via` extension approved in
§16.3 was the last form a seam could take here, and it is applied.

| file | dark | class | evidence |
|---|---:|---|---|
| `commands/update.rs` | 172 | `C` / `T1` / product decision | §2.8's groups (187 then; later rounds closed 15), §10.2, §16.4 |
| `agent_supervisor.rs` | 112 | `C` | §10.4 (busy 16+7, give-up 35, `is_stopping` 1, spell end 3, cleanup 5, older groups), §17.3/§17.4 |
| `terminal/server.rs` | 66 | `C` (product failure arms) + `W-fixture` | §13.7 |
| `lib.rs` | 33 | `C` / `T4` | §14.3, §16.3 |
| `commands/history_transfer.rs` | 29 | `C` + `W-fixture` (18 tracing field lines) | §13.2, §15.3 |
| `commands/remote_peer.rs` | 21 | decision — host lane | §16.5 |
| `skills_bootstrap.rs` | 11 | `C` | §11.3, §13.6 |
| `commands/update_journal.rs` | 10 | `C` (+ 968 judged here: the `cfg!(windows)` half, control 970) | §11.3, §17.5 |
| `commands/files.rs` | 8 | `C` (tests' own `panic!`/`unreachable!` closures) | §11.3 |
| `commands/debug.rs` | 8 | `C` (`App::restart() -> !`) | §13.5 |
| `desktop_shutdown.rs` | 7 | `C` (`cfg(all(gui, not(test)))`) | §11.3 |
| `commands/app.rs` | 7 | `C` (mock-runtime handle) | §12.3 |
| `commands/remote.rs` | 5 | `C` (`#[tauri::command]` attribute lines) | §12.2 |
| `tasks.rs` | 4 | `C` (`T5`: `panic!` + its arguments) | §15.2 |
| `main.rs` | 3 | `C` (update-worker dispatch) | §12.2 |
| `launch.rs` | 3 | `C` (a TTY is not a fixture) | §11.3 |
| `commands/login.rs` | 3 | `C` (9 attribute; 228/244 `matches!(` macro lines, the assertion itself runs) | §17.5 |
| `commands/agent.rs` | 3 | `C` (5/651 attribute; 88 a very short run's race) | §15.3, §17.5 |
| `menu.rs` | 2 | `C` (`?` regions) | §15.2 |
| `gui_session.rs` | 2 | `C` (100 background session; 205 fixture guard) | §17.5 |
| `commands/update_recovery.rs` | 2 | `C` (`capture()` hashes the build tree; the other is a test's `assert!` argument) | §15.2 |
| `commands/update_process.rs` | 2 | `C` (85 silent-exit arm, control 86; 268 an `assert!` argument) | §17.5 |
| `commands/threads.rs` | 2 | `C` (tracing macro heads) | §13.3 |
| `commands/runs.rs` | 2 | `C` (tracing macro heads) | §13.3 |
| `commands/review.rs` | 2 | `C` (`#[tauri::command]` attribute lines) | §17.5 |
| `license.rs` | 1 | `C` (network-bound `warn!`) | §11.3 |
| `commands/update_macos.rs` | 1 | `C` (285, the `)?)` error region) | §17.5 |
| `commands/skills.rs` | 1 | `C`, measured (a zero-argument command accepts any body) | §15.2 |
| `commands/ipc_harness.rs` | 1 | `C` (the other platform's spelling) | §15.2 |

The 17 lines judged for the first time in this round, with what was read to judge them:

- `scheduler/mod.rs` 79-81 — **A, and written**: `run_models_job`'s round had no case that takes the
  signed-in branch. `a_signed_in_catalogue_round_asks_the_bridge_and_reports_its_answer` sets
  `crate::auth_store::set_future_login("sekret", "127.0.0.1:1/api")` under the existing `HomeGuard`,
  runs one round, and asserts the reported outcome — three lines, three covered.
- `commands/agent.rs` 5, 651 — attribute lines (`C`, §15.3's shape); 88 — `let _ = channel.send(())`
  in a race only a run shorter than the subscription can produce (`C`).
- `commands/login.rs` 9 (attribute), 228/244 (`matches!(` region lines whose assertion does execute).
- `commands/review.rs` 12/24 — attribute lines of `async` commands (the shape §15.3 measured).
- `commands/update_process.rs` 85 (the "helper exited silently" arm; 86, its sibling, is covered) and
  268 (`started.elapsed()`, an `assert!` argument).
- `gui_session.rs` 100 (a session classified `Background` — the classifier's input needs a run record
  the mock does not model) and 205 (a fixture's early return).
- `commands/update_macos.rs` 285 — the `?` region of a `)?)` whose success half is on the line above.
- `commands/update_journal.rs` 968 — the Windows half of a `cfg!(windows)` runtime branch (control 970).

### 17.6 Gates

`bash coverage/2026-12/tauri/r12/gates.sh` (`gates.log`, `gate-*.log`) — all six `exit=0`:
`cargo fmt -p futureos --check`; clippy with `--features test-support` and with
`--no-default-features --features test-support`, both `--all-targets -- -D warnings`; `cargo test
--lib` **403 passed** (guarded leg) and **27 passed** (headless); the driver target **0**.

`tonic` and `tokio-stream` were added to the crate's **dev**-dependencies for the stub; they are
workspace-pinned versions already compiled for the agent, so the headless leg gains build time but no
code, and the shipped binary gains neither.

Machine gate: `bash coverage/2026-12/tauri/verify-round.sh coverage/2026-12/tauri/r12 530 523 14874`.

### 17.7 What is still not measured

- `update.rs`'s product-decision blocks (§2.8.1) and `update_adapters.rs`'s flow — unchanged: the
  `.app` fixture of §16.4 runs the wrappers, not the packaging path.
- `agent_supervisor.rs`'s busy region and give-up episode — §17.4's measurement, `C`.
- `lib.rs`'s callbacks the mock runtime never delivers (§14.3) and its startup-failure arms.
- `remote_peer.rs` 21 — §16.5's decision, host lane.
- `terminal/server.rs` 553 — the ±1 line: dark in this `final`, covered in `final-v1` and in `before`;
  the lane's total is quoted with it dark (66 in this file).

## 18. The metric under the 2026-12-10 rule (`docs/testing/coverage-metric.md`)

Every number in §9-§17 is the all-line reading: every `DA:0` in the lcov, test
modules included. Re-anchored on the round-21 lcov
(`coverage/2026-12/tauri/r12/final.info`, 14 874 executable rows):

| | lines |
|---|---:|
| production executable (`desktop/src-tauri/src`) | 6 279 |
| production `DA:0` | **431** |
| production line coverage | **93.136 %** |
| test-only executable (excluded) | 8 595 |
| test-only `DA:0` (excluded, recorded) | 92 |
| all-line `DA:0` of the same lcov (the old reading) | 523 |

```sh
python3 scripts/coverage/line-classes.py \
    --default coverage/2026-12/tauri/r12/final.info \
    --filter desktop/src-tauri/src --repo <a checkout of the measured SHA>
```

431 − 523 = the 92 test-only misses leave the denominator; no production line
moves in the other direction, because this lane runs no `#[ignore]` case by hand
— its ignored rows are the driver's `INSTALLED_APP` phase, which is part of the
measurement build rather than a separate run.

**The lane is at its ceiling for this campaign.** The remaining 431 are the
classes §17.7 names: `update.rs`'s decision blocks (a native dialog and a commit
on a half-downloaded bundle), `agent_supervisor.rs`'s wedged-but-working state
(§17.4: needs an owned Agent with a streaming RPC against an endpoint that
accepts and never answers the handshake), `lib.rs`'s callbacks the mock runtime
never delivers, and the 41 `tracing` field continuations plus 23 macro heads that
§13.2/§13.3 measured as uncountable. Each carries a mechanism, a `file:line` and
a positive control in §9-§17; `remote_peer.rs`'s 21 belong to the host ledger.
