# cli (rust, llvm-cov) — 2026-11 coverage waivers

**Metric A** — a line counts as uncovered iff its LCOV record is `DA:<line>,0`. The
llvm-cov *summary* percentages are not the acceptance number.

**Lane**: `cargo llvm-cov -p future-cli` (crate `future-cli`, lib + every integration
target), rust **1.99.1** pinned by `rust-toolchain.toml`. The relay lane also runs
`--test relay_nats_auth -- --ignored` against a real `nats-server`
(`FUTURE_RELAY_NATS_SERVER`), and the profile of both passes is merged into one report —
`coverage/2026-11/after/cli/measure17.sh` is the whole thing, `cli-lcov-17.info` the artifact
(earlier waves kept their own: `measure16.sh`/`cli-lcov-16.info`, `measure15.sh`/`cli-lcov-15.info`).

**This file's status: 26 rows / 94 lines registered, and it is not a claim of per-line 100 %.** The
lane reads **229 `DA:0`** out of 55 314 lines (99.59 %): 94 are registered here, **8 await a
product decision** (a section of their own, below), and **127 are work items** with a
falsifier each. By line shape the 229 divide into **71 closing tokens** (one class, below: 14 of
them sit inside registered rows, 2 in the decision block, 55 in work items) and **158
statements** (80 registered, 6 decision, 72 work items). Nothing in the 229 is silently
missing — the section *Not waived* exists so that "not covered" and "cannot be covered" are
never the same sentence.

> **Wave 19 (2026-12) re-read this lane on a base 8 302 lines of `cli/src` ahead of wave 18's,
> and it reads `704` — see § *Wave 19*. The 229 above is wave 18's own base (`6dd66e645`);
> the 94 registered rows below keep their wave-18 line numbers, which this lane did **not**
> re-map onto the new base (the re-mapper, `waiver_check.py`, is not in this worktree). Treat
> every row that names a line as *needing a re-read* before it is used as evidence.**

Wave 18 closes **five** lines with tests and registers **eleven** in two rows:

| what | lines | how |
|---|---:|---|
| `dns/mod.rs` **4 → 0** | 29-32 | `tcp_resolver`'s custom-plan arm. `plan()` is a process-wide `OnceLock`, so no lib test can reach `Some`: the first caller fixes the plan and every later one reads it. A new integration target (`cli/tests/dns_custom_plan.rs`) is a process of its own, sets `FUTURE_DNS_SERVER` before its first `plan()` call, and then calls the resolver it was handed. Falsified twice — `tcp_resolver` forced to `None` (panics on `expect`), and the resolver's body replaced with an empty address list (panics on the address assertion) |
| | 29 | the `}` of `if !is_custom() { return None; }` reads `DA:0` on the system plan and `DA:1` on the custom one, so this brace is the *fall-through* half of the same branch rather than a closing token: a second process is what moves it |
| `headless/mod.rs` **9 → 8** | 128 | the launch reports a log it could not open and starts anyway. The input is a data root whose `<home>/app/logs` is a **regular file** — a clobbered directory, not a permission trick, so the fixture is the same on all three platforms. Falsified twice: with the report deleted the sentence disappears (its own assertion), and with the arm made to `return Err` the "the launch continues" assertion fails |

The arithmetic is therefore −5 covered by this wave: 234 → 229. The eleven registered lines are
`commands/configure.rs`'s seven and `commands/session_transcript.rs`'s four — both were already
explained in prose below while still being counted as work items, the same bookkeeping gap row 24
closed for `commands/doctor.rs` in wave 17.

Wave 17 closes **eight** lines with tests and registers **twelve** in one row:

| what | lines | how |
|---|---:|---|
| `commands/session_journal.rs` **8 → 0** | 300, 329, 364 | the three `--json` documents: `journal --json`, `journal --reclaim --json` (the plan, printed before the "add --yes" advice), and the final slice of an applied sweep. All three were filed in this file as **W2 — serialising this module's own structs cannot fail**, which was wrong in kind: the arms cannot fail, but they had never *run*, because no test passed `--json`. The missing input was one flag. |
| | 350-353 | the `MAX_SLICES` refusal. The old row said it needed "a journal of 64+ slices"; the constant is **256**, and what a mock needs is not 256 slices of journal but 256 answers — a server that keeps saying `hasMore: true`, which is the only state the cap exists for. |
| | 367 | the `}` of `if report["hasMore"] …`, reached **512** times by that same test. Filed as a closing token, which was also wrong: llvm-cov gives this brace a counter, and it read 0 only because no run had ever left `hasMore` true. |

The arithmetic is therefore −8 covered by this wave: 242 → 234. The twelve registered lines are
`commands/doctor.rs`'s, which §*Not waived* used to carry as a work item and row 24 now carries as
a waiver — a bookkeeping gap this lane caught in its own table, not a measurement change.

Wave 16 closes **eight** lines with tests and registers **nine** more placements in four rows:

| what | lines | how |
|---|---:|---|
| `commands/session_wait.rs` **5 → 1** | 202, 215, 231, 238 | two mock-agent waits: a stream that ends with no `agent_end` at all (the text that arrived is a prefix, so the run is `interrupted`), and an `agent_end` that carries an error whatever `state` it also names (`error`) — the two `finish_of` returns and the `token()`/`detail()` arms they print |
| `commands/mcp_client.rs` **8 → 5** | 473-475 (474 and 475 are the statement and its closing token) | `ServerProcess::start` on an HTTP-endpoint spec: the refusal that names the transport instead of exec'ing an empty program name |
| `commands/mcp_servers.rs` **5 → 4** | 1136 | a `--header ': value'` pair — a colon but no name — refused, and the message quotes the pair so this arm is distinguishable from the no-colon one beside it |
| `commands/session_wait.rs` **row 20** | 208 | `detail()`'s `Answer` arm: the only caller is the non-`Answer` arm of the match that prints it |
| `commands/mcp_client.rs` **row 21** | 320-322 | `impl Rpc for Session`'s `notify` — every handshake that notifies holds a concrete `Session`, where the inherent method wins |
| `commands/mcp_http.rs` **row 22** | 314-317 | "acknowledged without answering": `exchange` answers `None` only on the notification path, and `request` never takes it |
| `commands/mcp_servers.rs` **row 23** | 351 | `mcp status`'s `let Some(spec) = … else { continue }`: `targets` is a name `resolve` has just accepted or the key list itself |

The arithmetic is therefore −8 covered by this wave: 250 → 242. `commands/configure.rs` is
**not** in the work-item table any more either, but it closed nothing — its two remaining
`DA:0` braces are the closing-token class and the other five are a test's assertion messages;
§*A brace that executes and still reads zero* below is the measurement behind that sentence.

Wave 15 closed **nine** lines with tests, registered **five** as a dead accessor, and inherited
**two** from another lane:

| what | lines | how |
|---|---:|---|
| `relay/config.rs` **4 → 0** | 116, 119, 127, 132 | three tests over `validate()`: a whitespace seed, a TTL of zero, and a certificate field that is set but empty |
| `relay/sign.rs` **2 → 0** | 80, 82 | one handler test over the roster route: a signature header that is not base64 (`signature_malformed`), and one made by another key (`signature_invalid`) — both leave through `VerifyError::code`, which only `Missing`/`Stale` had reached |
| `commands/data.rs` **21 → 19** | 638 + 1 closing token | a restore into a home nested past `PATH_MAX`, so `<home>/.restore-work-<id>` is the one path the filesystem refuses |
| `headless/mod.rs` **18 → 17** | 451 | a launch: the switch is off, a login appears under the running host, and the adopt arm reports `remote::status()` instead of starting anything |
| `relay/jwt.rs` **5, now registered** | 45-48, 50 | `Role::as_str` has no caller in this tree — row 19, a W8 row, not a test |
| `browser/safari/safari_manager.rs` **11 → 13** | 287, 357, 460-469, 625, 1110-1111, 1117, 1132 | **another lane's**: the flake workstream's rewrite (`5b6b574f5`, `4887e65fb`) landed after wave 14's report was taken, and every added line is a diagnostic arm that runs only when a launch has already failed |

Wave 15's arithmetic was −9 covered by that wave, +2 inherited, −1 closing token that the
long-home restore also re-enters: 257 → 250.

Wave 14 closes six lines of `headless/mod.rs` (24 → 18) with two **launch** arms rather than
any lib test: a `--relay` run, and a model-catalogue refresh the *Agent* refuses
(§*Two launch arms that had never run*, below). Both are integration targets, so they add no
instrumented lines of their own — every one of the six is a line a product path now really
executes. Three more come off `browser/safari/safari_manager.rs` (14 → 11) from **another
lane's** rewrite of the two launch tests (`0900e710c`, merged into the base this wave was
finally measured on); those three are that lane's test-side arms, and this file lists them
only so the total is not read as this wave's doing.

## Wave 20 (2026-12-09): a fresh worktree reproduces 704, and six files close 251 lines

Wave 20 was cut from `c848d1e4f` in a **new worktree** (`.worktrees/cov2-cli2`) because the
previous session's context was exhausted rather than because the tree was suspect, so the first
take was a re-measurement and nothing else: **704 `DA:0` of 60 119 executable lines**, the same
two numbers wave 19's `final.info` reports. Nothing in `cli/` changed between wave 19's base
(`8567e7414`) and this one (`git diff --stat 8b116d360..c848d1e4f -- cli/` is empty), so the
reproduction is a statement about the *method* — two worktrees, two toolchain invocations,
identical per-line result — not about the code.

| | `DA:0` | of |
|---|---:|---:|
| wave 19 final (`coverage/2026-12/cli/final.info`) | 704 | 60 119 |
| wave 20 before, re-measured here (`cli2/before.info`) | **704** | 60 119 |
| wave 20 after (`cli2/after.info`) | **453** | 60 360 |
| wave 20 take after the two flake fixes (`cli2/final2.info`) | **451（旧口径，已被 cli4 替换）** | 60 361（含 test-only） |

Line coverage 98.829 % → **99.250 %**; 267 lines closed and 16 opened (12 of the 16 are
`test_server.rs` line numbers shifted by the helper this wave added, one is `test_env.rs`'s
shifted closing brace, and three are test-side race arms discussed below).

```
file                                    closed opened
relay/server.rs                              0      2   (test-side clock arm, run-dependent)
browser/chromium/cdp_connection.rs           0      1   (test-side race arm, run-dependent)
test_server.rs                              12     12   (renumbered by the new `fail_after` helper)
commands/mcp_servers.rs                     3       0
commands/pin.rs                            18       0
commands/archive.rs                        19       0
test_env.rs                                 25      1   (renumbered closing brace)
lib.rs                                      28       0
rpc.rs                                      40       0
commands/model_settings.rs                 122       0
lines closed in total: 267, opened: 16
```

### What closed, and the input that reaches it

`commands/model_settings.rs` was the lane's largest single file and had **no failure-path test
at all** — 139 of its 901 lines, every refusal and every read-back. Eleven tests close 122 of
them, and the interesting part is what they needed from the fixture: a command that reads,
writes and reads again could not express "the *second* read fails" (`fail_types` refuses every
call), so [`MockAgent`](../../../cli/src/test_server.rs) gained `fail_after`
(command type → the call number from which it answers `success=false`). That is one field and
six lines of test infrastructure, and it is what closes the four read-back arms.

* `a_view_the_agent_refuses_is_reported_in_both_renderings`, `a_write_the_agent_refuses_names_the_operation_it_was_doing`,
  `a_read_after_the_write_that_fails_is_still_a_failure` — the `fail` path in both renderings,
  and the four verbs (update / update / create / save / remove) that name what was being done.
* `every_unreadable_shape_is_refused_before_any_agent_call` — 22 refusal arms over the four
  subcommands (no subcommand, an unknown one, a missing id, a reference that is not
  `provider/model`, and the four "both flags at once" pairs). None of them needs an Agent.
* `a_model_line_without_optional_settings_prints_its_defaults`,
  `editing_a_stored_model_changes_only_the_named_fields`,
  `a_write_the_saved_view_does_not_show_is_reported`,
  `a_probe_report_is_one_document_and_a_refused_probe_says_what_to_supply` — the three
  `print_model_line` defaults (no name, no levels, no modality), the edit-in-place path, the
  "the Agent accepted it but the view does not show it" arm, and the probe's JSON document plus
  its "needs `--api` and `--base-url`" refusal.

`lib.rs` (32 → 0) is one test, `bare_groups_and_auth_usage_arms_answer_without_side_effects`: five
bare group names print their page, `future mcp` with no subcommand lists what is configured,
`future logs` reads the status, the fusion group refuses an unmodelled subcommand itself, and
the three `auth` subcommands' parse-error and stray-positional arms exit `EXIT_USAGE` with
their own usage line — before anything is signed out.

`commands/pin.rs` (25 → 18) and `commands/archive.rs` (21 → 19) were both about the *second*
store shape: a workspace whose `archived_at` is set while its pin is stored (the rail filters
`archived_at IS NULL`, so flag and row are different facts), the same list in `--format toon`,
a session archive as `--json`, a store `future workspace add` created **before** the app ever
ran (no `threads` table, so the row rule is the whole rule), and a conversation the **Agent**
reports as streaming — the one source the local `runs` table cannot see.

`rpc.rs` (46 → 6) closed through the clients the new command tests drive (`delete_provider`),
plus three tests of its own: a history cursor that does not advance, a `/fusion` prompt
refused before a model turn (empty task, switch off, host unavailable), and image arguments
travelling as attachments (an absolute path that canonicalizes, and one that does not).

`test_env.rs` (25 → 1) was a test that had stopped testing: `the_descriptor_ceiling_is_raised_and_never_lowered`
guarded its body with `if before.rlim_cur <= want`, and the lane's own measurement command runs
`ulimit -n 8192` — so on exactly the invocation the file documents, `cur > want` held and the
assertions never ran. The guard is now `!=`: it lowers the ceiling to one below the target and
raises it, which is what it did on CI, and the restore at the end puts the process back where it
was.

### The subprocess question, answered with a count

`cli/tests/*` spawn the real `future` binary, and the question this wave was handed was whether
those children's profiles land where the report merges them — or whether `main()` and the relay
subprocess arms would need an in-process rewrite. They land: the before take left **202**
`*.profraw` files under `target/llvm-cov-target` after deleting every one of them first, the
after take **148**, against **37** freshly built test binaries — so most of the profiles come
from child processes, and `main()`'s dispatch and the relay subprocess arms are measured. No
rewrite was written, and none is needed.

### The eight lines that awaited a product decision — adjudicated

Wave 18 left `headless/mod.rs`'s `PhaseAction::NeedsAccount` body outside both tables ("neither
registered nor written off") and asked for a product decision: either `future remote enable`
stops refusing when signed out (the arm becomes reachable) or the arm is dead and should be
deleted. It is **neither**, and the measurement that settles it is where the *reason* comes from.

The code is at `headless/mod.rs:555-562` on this base (`if !said_signed_out { … }`, eight lines),
not at 488-495 — wave 18's numbering. `phase_action` answers `NeedsAccount` for
`Failed` + `reason == AccountAuthorization` + `!serving`, and `serving = relay.is_some() ||
account.is_some()`. `AccountAuthorization` is **not** produced by the CLI: `grep -rn
AccountAuthorization cli/src` outside `headless/` is empty. It is produced by the **host's**
remote supervisor from a start failure with `NotSignedIn`
(`host/src/future_platform.rs:144` → `start_failure`'s `account_authorization` arm,
`packages/remote-server/src/supervisor/start.rs:1151`; `host/src/remote/pairing.rs:55` and
`host/src/remote/supervisor/re_pair.rs:32,72` are the test-side twins of the same mapping).

Where the *phase* is read matters, and wave 20 read it again: the loop's `status` is
`remote::status()` → `SUPERVISOR.status()` — **this process's own** supervisor, projected over
its in-memory runtimes (`packages/remote-server/src/supervisor/status.rs:235-246`; with no
runtime it answers `stopped_status`, and `last_error_code` is annotated there as "deliberately
process-lifetime"). No phase is persisted, so neither a window Desktop nor a `future host` in
another process can hand this loop `Failed(AccountAuthorization)`; the `Observed::reported`
answer at `commands/remote.rs:1029-1053` belongs to `future remote status`, which asks the
running Desktop over the control channel — a different reader of a different object.

So the arm has no producer **today**, and the reason is the standing product decision rather than
a process precondition: every start this loop makes is gated on an account or a relay (448-463,
515-519), and both make `serving` true — the same phase then answers `Stop`. The two commands
that could ask a *signed-out* host to start refuse in their own terminal first (`future remote
enable`'s `if on && !signed_in()`, `future remote devices add`'s `if !signed_in()`,
`commands/remote.rs:1511` and `add`), which is the contract `docs/guide/desktop-host.md` states
under **Signing in comes first**. Registered as **row 27** with that decision named, not as a
plain W2 "the input cannot exist".

Falsifier: `future remote enable` storing the switch while signed out — then this loop's own
`start` reaches `account_authorization` with `serving == false`, the notice becomes the
user-visible answer, and a `cli/tests/headless_cli.rs` case (the existing `FakePlatform` +
`second_terminal` + switch-pause harness) has to assert it. Nothing else overturns this: the
second-process shape was tried and is closed by `project_status`'s process-lifetime read.

The sequence a person actually hits — sign in, `future remote enable`, `future auth logout`,
start the host — is *not* this arm: with no account and no server the phase is `Stopped`, which
`PhaseAction::Keep` passes over.

### Two dead shapes found while trying to cover them

**`rpc.rs:1468-1472` is dead, and the comment above it says the opposite.** `terminal_outcome`
reads `event["data"]["type"] == "agent_end"`, but `stream_events` merges the event's parsed
`data` into the **top level** of the object it pushes (`parse_stream_event`, 1685-1731), so no
event the client itself produces has a `data` key. Measured, not inferred: a run whose
`agent_end` carries `{"state":"error","error":"the model refused"}` returns `Ok(RunResult)`
with `text: "partial"` and the caller exits 0 — the exact bug the comment says the block fixes.
Its unit test (`terminal_outcome_reports_only_failures`) passes the *nested* shape, which is why
the unit test is green and the product path is not. The five lines are registered as **row 28**;
the fix is one line (`event.get("data").unwrap_or(event)`), and this lane does not make product
changes for a counter.

**Two test-side arms vary by run, which is why the same tree reads 452 and 453.** The first
after take of this wave printed 452; the second, on a one-line test change, printed 453. The
difference is `relay/server.rs:1109-1110` — `wait_for_a_fresh_second`'s sleep, which only runs
when the test lands late in a wall-clock second — plus `browser/chromium/cdp_connection.rs:229`,
the `CdpSendError::Closed` arm that needs a send racing a disconnect. Both are test code, both
are attribution effects (W5), and neither is a product line.

### What is left in `commands/model_settings.rs` (17 lines)

`402-407` (a provider that is not configured), `409-414` (the Agent refusing the delete),
`416-420` (the successful delete's read-back), `444` (a model with no `supportsImages`), `739`
and `749` (the two numeric refusals), and five closing tokens (`253`, `768`, `894`, and the two
braces of `420`). All eight statements are one-line tests away — a `provider_remove` of an
unknown id, a refused `delete_provider`, a successful delete, and `--context-window abc` /
`--input-cost -1` — and they are named here rather than closed because this wave's numbers were
already taken when they were found.

### How this wave was measured

```bash
cd /Users/geilige/future-os/coverage/2026-12/cli2
sh ./measure-before.sh      # profraw reset → full suite → before.info → before-missed.json
sh ./measure-after.sh       # the same on the final tree (after fmt)
python3 ctx.py after-missed.json commands/model_settings.rs     # DA:0 lines with their source
python3 delta.py before-missed.json after-missed.json           # the table above
python3 opened.py                                               # the 16 opened lines, per file
```

Both scripts pin `HOME` to `target/test-home`, unset every `CARGO_*`, put the 1.99.1 toolchain
first on `PATH`, keep `CARGO_HOME` on the real registry (home isolation is about
`~/.future/auth.json`, not about re-downloading 1.8 GB), and raise `ulimit -n 8192`.

Wall clock, on this machine with no other lane building: before **412 s** end to end (cold —
`cargo llvm-cov clean` had emptied `target/llvm-cov-target`), after **296 s** incrementally;
`cargo fmt -p future-cli --check` **1 s**, `cargo clippy -p future-cli --all-targets -- -D
warnings` **60 s**. The plain `cargo test -p future-cli` passes are below, because three of them
were not green and the reason matters more than the count.

### The plain runs: 6 green of 9, and what the other 3 were

Every run used the same pinned environment (`HOME=target/test-home`, no inherited `CARGO_*`,
1.99.1 first on `PATH`, `ulimit -n 8192`) and the logs are `test-run<N>.log` — `test-run3-failed.log` for the third
run, `test-run2-attempt1.log` for the attempt that never reached a test — in the artifact
directory. The measurement tree was `53ee28c31`; only `docs/` changed after it, so these runs
describe the tree `after.info` was taken on.

| run | result | wall | load (1 min) | failure |
|---|---|---:|---:|---|
| 1 | green (1680 lib + 1761 total) | 310 s | quiet | — |
| 2, first attempt | **build** failure, no test ran | — | — | `rustdoc --test` could not resolve `tokio`, `serde`, … (E0463) |
| 2 | green | 260 s | quiet | — |
| 3 | 1 failed | 288 s | 10–17 | `remote_start_refusal::a_reconnect_for_a_device_the_book_no_longer_holds_stops_that_runtime` |
| 4 | green | 247 s | 15 | — |
| 5 | 1 failed | 132 s | 20 | `mcp_servers::tests::process::serve_drives_a_real_stdin_session` |
| 6 | green | 240 s | 40 | — |
| 7 | 1 failed | 168 s | 28 | `logs::tests::path_prints_the_component_file_under_the_effective_home` |
| 8 | green | 242 s | 9 | — |
| 9 | green | 301 s | 10 | — |

The three failures are all *ambient*, and each was proved so by re-running the same test alone:
`flake-1..3.log` are the reconnect test **3/3 green** (8.9 / 9.6 / 8.9 s), and
`rerun-run7-1..3-…logs` are `logs::path…` **3/3 green**. None of the three is touched by this
wave — `git diff --stat c848d1e4f..HEAD -- cli/tests/` is empty and `logs.rs`/`mcp_servers.rs`
product code is untouched — and the tree was under **three other lanes' instrumented suites**
(`cov2-host2`, `cov2-rest2`, `cov2-tauri2`), which is the documented contention class
(`.future/memory/testing-gotchas.md`, "并发会话跑 llvm-cov 时'整套 lib 失败'是争用").

* The reconnect test is a live-broker fixture: 14 tests in one binary each spawn a headless
  `future` child against a broker; alone it is 9 s, inside the binary under load it was 72 s and
  missed its `critical task stopped` window.
* `serve_drives_a_real_stdin_session` is the child-process flake this lane has recorded since
  wave 18 (`cli.md:432`).
* `logs::path…` reads `future_home()` **before** the command and compares it with the command's
  answer — a plain `#[test]` that takes no env guard, so any concurrent `EnvGuard` between the
  two reads moves the expected root. That is a latent race in that test, not in `logs`; this wave
  widened the window only by adding env-guarded tests (each of which holds `ENV_LOCK`). It is
  left alone here for the same reason as the other two: a test-only flake fix would move line
  numbers after the report was taken, and the numbers this wave is answerable for are the ones
  in `after.info`.

Run 9 is the sixth green of nine runs and pairs with run 8 for the two consecutive passes the
hand-off asks for; both ran with the other lanes still building.

The passes the lane now stands on are **runs 11 and 12** (`test-run11.log` 295 s, load 16.7;
`test-run12.log` 265 s, load 20.4 — both green, on the tree with the two fixes below), not 8 and
9: the fixes changed `cli/src`, so the earlier pair describes a tree that no longer exists. Two
sessions measured this worktree at once and the first of the new passes briefly reused the name
`test-run9.log`, so run 9's artifact is gone — its row above is the record of that run.

**Correction, same day, after the two failures were reproduced on purpose.** The paragraph above
calls all three reds *ambient*, and for the reconnect test that holds — a live-broker fixture
whose window is wall clock. For the other two it does not, and the re-runs do not show what they
were asked to show: a race that is not running is silent whether it is real or not. Both were
reproduced deterministically on a quiet tree, each from **one input**:

* `logs::path…` — the old body with `FUTURE_HOME` moved between its two reads prints another
  test's tempdir (`CONTROL root=…/target/test-home/…`, `CONTROL printed=/var/folders/…/.tmpDoWhoI/…`).
  No threads, no load, no retry: run 7's message is what that body does whenever any sibling
  guard lands in the window, and 130 siblings do hold `ENV_LOCK` while they land.
* `serve_drives_a_real_stdin_session` — `FUTURE_SANDBOX_MCP_BROKER=1` in the ambient environment
  fails the child in **0.01 s** with run 5's message byte for byte
  (`…/T/.tmpw837ES/mcp/mcp.json`): the inherited marker makes the child's `load_config` skip
  `prepare_mcp_config`, which is the call that migrates the legacy `<home>/mcp.json` the loop
  writes. A sibling test sets that variable for its body, which is how it reached the child here.

Both are fixed in test code — the env lock plus a home of its own for the first; a lock across
the loop and `.env_remove(SANDBOX_MCP_BROKER_ENV)` on the child for the second — and the lane was
**re-measured** afterwards rather than left describing a tree with a known race in it. The
argument for leaving them ("a test-only fix would move line numbers after the report was taken")
buys one re-measurement against a suite that reds itself; §*Two reds, two controls, two fixes*
below is the record. This is the same rule the rest of this file applies to product lines: a
waiver needs a measurement, and "it passed when I ran it again" is not one.

## Wave 19 (2026-12): the base had moved, and four files closed 187 lines

**The first fact of this wave is that the lane's last number was not comparable to it.** Wave 18
was measured on `6dd66e645`; this wave was cut from `8567e7414`, and `git diff --stat 6dd66e645
HEAD -- cli/src` is **8 302 insertions / 850 deletions across 38 files** — `axi.rs` (442 lines),
`commands/archive.rs` (655), `commands/home.rs` (297), `commands/logs.rs` (80),
`commands/model_settings.rs` (901 + 441 of its own tests), `commands/pin.rs` (1 030),
`commands/task.rs` (+920), `lib.rs` (+488), `rpc.rs` (+264), `flags.rs` (162), `help.rs` (196) —
every one of them new *product* code with no lane history. So the re-read starts at **882
`DA:0` of 59 744 lines**, not 229, and the 229 above is not stale prose: it is another base.

| | `DA:0` | of |
|---|---:|---:|
| before (this base, `before.info`) | **882** | 59 744 |
| final (`final.info`) | **704** | 60 119 |
| closed by this wave / opened by it | 187 / 9 | |

`python3 delta.py before-missed.json final-missed.json` prints the whole table; every file not
listed is ±0:

```
file                                    closed opened
commands/fusion.rs                          57      4
commands/logs.rs                            43      0
commands/home.rs                            51      1
rpc.rs                                      30      0      (the fusion RPC client, driven by the new tests)
axi.rs                                       4      1
browser/chromium/cdp_connection.rs           1      0
commands/task.rs                             1      0
relay/cli.rs                                 0      3      (see "drift" below)
lines closed in total: 187, opened: 9
```

### What closed, and the input that reaches it

`future fusion` had **no test at all** — all 57 lines of `commands/fusion.rs` read 0. Seven tests
close 53 of them and, through the RPC client they drive, 30 more in `rpc.rs`:

* `a_bare_group_and_any_request_for_help_print_the_usage` — no subcommand, `fusion --help`,
  and `fusion show -h` all print the usage and return `Ok` without an Agent.
* `a_group_that_is_neither_settings_nor_show_is_refused_by_name` — `future fusion history` is
  refused with the sentence that names the command which exists, and prints nothing.
* `show_refuses_an_incomplete_or_unreadable_invocation_before_it_dials` — seven shapes
  (`--run` without `--tool`, a missing value, a non-numeric and a negative `--offset`, a flag
  with no session) plus an unknown flag. Each is decided *before* a socket is opened, so every
  case also proves the order.
* `show_prints_the_consultation_the_agent_answers_and_names_what_it_read` — a `MockAgent`
  answering `get_fusion`; the printed document, the parent session, `run_id`, `tool_call_id`
  (a value, not `None`), `entry_id` and the byte `offset` are all asserted from the command
  the Agent recorded. `show_without_a_run_reads_the_latest_and_sends_no_tool_call` is the other
  side of that: no `--run`/`--tool` means an empty run id and `tool_call_id: None`.
* `settings_prints_the_stored_profile_and_only_writes_when_asked` — `--json` alone prints the
  stored `future_fusion::Settings` and sends **no** `update_fusion_settings`; `--panel-timeout
  90` sends a patch whose `expected_revision` is the revision it read, whose
  `configuration.panel_timeout_secs` is 90, and whose `enabled` is null (it does not claim a
  change it was not asked for).
* `a_patch_the_settings_writer_refuses_is_reported_with_its_sentence` — `--enable --disable`
  is refused by the settings writer's own sentence, mapped through the command's `?`.

`future logs` was in the same state (44 lines, no test). Five tests close 43:

* `every_request_for_help_prints_the_usage`, `an_incomplete_or_unknown_invocation_is_refused_with_the_usage`
  (`path` with no flag, `--component` with no value, an unknown component, an unknown
  subcommand) — and the component refusal is asserted to **list** the six names.
* `path_prints_the_component_file_under_the_effective_home` — three components, each compared
  against `PathBuf::from(future_home()).join(..)` built from literals, so the assertion is about
  the home the command resolved, not about echoing its own output.
* `status_lists_every_component_and_the_profile_this_build_defaults_to` and
  `status_as_json_is_one_document_every_component_and_this_builds_version` — six rows, the
  build's own version, a lower-case profile, and a round trip through `serde_json` (never a
  substring of a hand-built document).

`future` with no arguments (`commands/home.rs`) already had two tests, but they only ever ran on
a machine where **nothing** exists: every "there is something" branch was unmeasured. One test,
`the_view_reads_a_running_agent_a_scheduled_task_and_an_installed_skill`, builds all three
pieces for real — a `MockAgent` answering `list_sessions` with a session stamped two minutes
old, a task written by `future task add --daily`, and a skill directory holding a `SKILL.md` —
and closes 50 of the file's 61 lines: the `Some` arm of the Agent report (45-48), the whole
session-count/age tail (82-95), the explicit-endpoint arm of `agent_endpoint` (108), the
scheduled-task report (128-144), the installed-skill count (154-158, 165) and `now_ms`
(183-188).

`axi.rs`: `Format::is_data` (70-72) had no caller and no test, and `hints`' empty-list guard
(135) was never taken — one assertion each (`text_is_a_view_and_the_other_two_formats_are_data`,
`hints_print_nothing_for_an_empty_list`).

### The nine lines this wave opened, and why none of them is a regression

* **Four in `commands/fusion.rs`** (205, 207, 254, 324) and **one in `axi.rs`** (462): my own
  tests' diagnostic arguments — the `panic!` inside an `unwrap_or_else` that never runs on a
  green run, and `stdout_of(&captured)` used as an `assert!` message, which is evaluated only
  when the assertion fails. They are the same class as the fifteen test-side lines in
  `commands/remote.rs` above and are counted, not waived.
* **Three in `relay/cli.rs`** (519, 520, 522): the room-purge tick of row 1. They were **covered
  in the before take and 0 in the final take** on an unchanged file. That is the strongest
  evidence this lane has produced for row 1's own words — the arm needs a second tick of a
  60-second interval, and whether a given run produces one is wall clock, not input. A lane that
  reports these as closed on one run and open on the next is measuring load.
* **One each in `browser/chromium/cdp_connection.rs` and `commands/task.rs`**: they were covered
  before and are 0 now on files this wave did not touch — the same kind of run-to-run drift, in
  the opposite direction (they are inside `test result: ok` runs of both takes).

### What is left in the four files, by class

| file | left | class |
|---|---:|---|
| `commands/home.rs` | 11 | **A**: 93 (a session with no `updatedAtMs` at all), 130 (an enabled-but-not-scheduled task set), 144 (`none scheduled`), 126 (a task store that opens but will not list). **B/C**: 102-106 is `agent_endpoint`'s `AUTO_ENDPOINT` arm — reaching it needs an Agent *and* no explicit address, i.e. a mock on the default Unix socket (Windows would need the named-pipe twin). **D**: 248, 369 are two pre-existing tests' assertion arguments |
| `commands/fusion.rs` | 4 | **D**: this wave's own test-side lines (above) |
| `commands/logs.rs` | 1 | **A**: 68 is the `"present"` half of the status table — one log file under the home being reported. The final take's tests run on the ambient measurement home, which has none |
| `axi.rs` | 6 | **A/B**: 206-208 are `toon_scalar`, whose only caller is `mcp status`'s uncovered report line (`commands/mcp_servers.rs:599`). **C**: 228 (`current_exe()` cannot fail on any platform this lane runs on — W3), 236 (`user_home()` answering `None`, i.e. no `HOME` and no passwd entry — W1). **D**: 406, 462 |

Nothing above is claimed as unreachable: each names the input or the class it needs, and 206-236's
two platform arms are the only ones this lane will never be able to move on macOS.

### How this wave was measured, and the subprocess question it answers

```bash
cd coverage/2026-12/cli
./measure-before.sh     # clean → full suite → before.info → before-missed.json
./measure-final.sh      # profraw reset → full suite → final.info → final-missed.json
python3 lines.py final-missed.json commands/fusion.rs commands/logs.rs   # DA:0 lists per file
python3 delta.py before-missed.json final-missed.json                    # the table above
```

Both scripts pin `HOME` to `target/test-home`, unset every `CARGO_*`, put the 1.99.1 toolchain
first on `PATH`, and raise `ulimit -n 8192`. They keep **`CARGO_HOME` on the real registry** on
purpose: `HOME` isolation alone relocates the 1.8 GB dependency cache and turns a 4-minute
incremental build into a full re-download, which is not what the home isolation is for
(`~/.future/auth.json` is).

**Do the processes `cli/tests/*` spawn contribute coverage?** They do. The suite is 15 test
targets, and after it runs there are **147 `*.profraw` files** in `target/llvm-cov-target` on the
final take (**202** on the first, heavier take); the counters are reset to 0 first in both. About
ten of those are the harness's own targets, so the great majority are the real `future` binary
being spawned by the process-level tests — `LLVM_PROFILE_FILE` is inherited and they all land in
the same directory the report merges. That is why `main()`'s dispatch lines and the relay
subprocess arms are measured at all, and it is the answer to this todo's "count the profraw
children" question: no in-process rewrite is needed, and none was written.

Wall clock, on this machine with another lane's `cargo llvm-cov` running at the same time:
before take **461 s** end to end — it included a cold build, because `cargo llvm-cov clean` had
just emptied `target/llvm-cov-target` — and the final take **336 s** incrementally (`lib` alone
178.98 s of it); `cargo clippy -p future-cli --all-targets -- -D warnings` **106 s**; the plain
`cargo test -p future-cli` runs are **1741 tests passed, 2 ignored** (the pair is the relay
lane's `nats` targets, unchanged) in **284 s** each — `tests.log` and `run3.log` in the artifact
directory have them.

**The verification runs were not green, and both reds are now attributed and fixed.**
Four full-suite passes recorded `run4 ok (247 s)`, `run5 red (132 s)`, `run6 ok (240 s)`,
`run7 red (168 s)`: re-running until green would have been the wrong answer to the hand-off's
"two consecutive green", because the reds were reproducible. They are two different tests with
one shared cause — process-global environment that a sibling test mutates while the failing test
is mid-body — and each fix was falsified first with a control that reproduces the red, before it
was kept. See §*Two reds, two controls, two fixes* below. The `mcp_servers` failure recorded in
this paragraph *is* `run5`'s, and it is a hypothesis no longer.

### Two reds, two controls, two fixes

Both are test code (`cli/src`), both are inside the lane's own directory, and neither changes a
product line — the discipline this lane has held since wave 1. Each was reproduced *before* it
was fixed, because a flake that is "fixed" by re-running is a flake that is still there.

**Run 7 — `commands::logs::tests::path_prints_the_component_file_under_the_effective_home`
(this lane's own wave-20 test).** It reads `future_rpc::home::future_home()` once to build the
expectation, and `run` reads the same function again a microsecond later. Some 130 tests in this
binary repoint `FUTURE_HOME` for their bodies — all of them under `ENV_LOCK` — and this one held
no lock, so a sibling's guard could land between the two reads. `run7` failed exactly so:

```
left:  /var/folders/…/T/.tmp2D3lPS/.future/agent/logs/agent.log      (printed by the command)
right: …/cov2-cli2/target/test-home/.future/agent/logs/agent.log     (read by the test)
```

*Control* (deterministic, no threads): the old body with `FUTURE_HOME` set between the two
reads printed `CONTROL root=…/target/test-home/.future/agent/logs/agent.log` and
`CONTROL printed=/var/folders/…/T/.tmpDoWhoI/agent/logs/agent.log` — the failure's shape, from
one input. *Fix*: `#[tokio::test]` + `lock_env()` + `EnvGuard::temp_home()`, so the root is this
test's own and cannot move under it.

**Run 5 — `commands::mcp_servers::tests::process::serve_drives_a_real_stdin_session`
(pre-existing; this is the failure wave 19 speculated about).** The child is a re-exec of the
test binary and is spawned with the parent's **ambient** environment, which the test re-points
at its own `FUTURE_HOME` from inside. One sibling test —
`an_unavailable_sandbox_broker_keeps_registry_reads_working_and_refuses_writes` — sets
`FUTURE_SANDBOX_MCP_BROKER` to `""` for its body. If that lands in the spawn window, the child
inherits the marker, and `load_config` then **skips `prepare_mcp_config`** — which is the call
that migrates the legacy `<home>/mcp.json` this loop writes into `<home>/mcp/mcp.json`. The child
reports the server as missing while naming the very file the parent just wrote:

```
the session runs to its end: "unknown MCP server 'fake': none are configured. Add one with
`future mcp add`, which writes /var/folders/…/T/.tmpF5XE57/mcp/mcp.json"
```

*Control*: `FUTURE_SANDBOX_MCP_BROKER=1 cargo test -p future-cli --lib <name> -- --exact`
**without** the fix fails in 0.01 s with that message byte for byte
(`…/T/.tmpw837ES/mcp/mcp.json`); with the fix, green. One measurement note worth carrying: the
first control this round exported `SANDBOX_MCP_BROKER_ENV` — the *identifier*, not its value
`FUTURE_SANDBOX_MCP_BROKER` — and passed, which is why the hypothesis above read as unfalsified
until the constant's value was checked. A control that passes is evidence only about what it
actually set.

*Fix*: the parent holds `lock_env()` across the loop (no sibling mutation can be in flight while
it spawns), and the child is spawned with `.env_remove(SANDBOX_MCP_BROKER_ENV)` — the same strip
`commands::mcp_client` already applies to its children. The second half is not belt-and-braces:
a developer running the suite from inside a sandboxed FutureOS shell has that variable set for
real, and this test then failed deterministically rather than intermittently. Measured both
ways: with the strip, `FUTURE_SANDBOX_MCP_BROKER=1` passes; all 74 `mcp_servers` tests together
(including the broker test and this one) pass.

**The take after the fixes.** The lane was re-measured rather than left describing the old tree:
`final2.info`, from a full instrumented run (`cargo llvm-cov -p future-cli --no-report`, rc=0,
**428 s** at load 12–15 with four other lanes building, **147** `*.profraw` after deleting every
one first) reports **451 `DA:0` of 60 361 lines — 99.2528 %（旧口径，含 test-only，已被 cli4 替换）**, 50 files with any miss. That is
-2 against `after.info`'s 453, and the movement is **not** the fix: `delta.py` names it, both
lines are `relay/server.rs:1109-1110`, an arm this round never touched — the same run-to-run
drift class the file already records for that global (`cache`/`metrics` reporting under load).
Test code closes no product line, and this round's whole diff is test code: `logs.rs` and
`mcp_servers.rs` read the same `DA:0` sets on both reports (`logs.rs` `[68]`, `mcp_servers.rs`'s
27 lines unchanged), with one extra `DA` record from the guard the fix added.
`recount.py` — an independent walk of the lcov, not the lane's own tool — gives
`before.info` 704, `after.info` 453, `final2.info` 451.

Not run, deliberately: the `--ignored` nats leg (`--include-ignored` on the whole package has
deadlocked `host` before) and `--test relay_nats_auth` — the credential pair needs a
`nats-server` and nothing in this wave touches the relay.


## Headline

| | `DA:0` | of |
|---|---:|---:|
| lane start, wave 1 report (`cli-lcov.info`) | **894** | 53 830 |
| wave 2 (`cli-lcov-4.info`) | **788** | — |
| wave 3 (`cli-lcov-7.info`) | **429** | 54 561 |
| wave 10 (`cli-lcov-10.info`) | **355** | 54 882 |
| wave 11 (`cli-lcov-11.info`) | **288** | 54 892 |
| wave 12 (`cli-lcov-12.info`) | **284** | 54 893 |
| wave 13 (`cli-lcov-13.info`) | **266** | 55 051 |
| **wave 14 (`cli-lcov-14.info`)** | **257** | 55 033 |
| wave 15 (`cli-lcov-15.info`) | 250 | 55 163 |
| wave 16 (`cli-lcov-16.info`) | 242 | 55 250 |
| wave 17 (`cli-lcov-17.info`) | 234 | 55 314 |
| **this wave (`cli-lcov-18.info`)** | **229** | 55 314 |
| — registered here (26 rows, 94 lines) | 94 | |
| — of those 94, closing tokens | 15 | |
| — awaiting a product decision (below) | 8 | |
| — work items named below (54 of them closing tokens) | 127 | |

Per file, wave 17 → this wave (`delta.py cli-lcov-17.info cli-lcov-18.info w17 w18` prints the
whole table and both totals; every file not listed here is +0):

```
file                                    w17    w18   delta
dns/mod.rs                                4      0      -4   (tcp_resolver's custom-plan arm, from an integration target)
headless/mod.rs                           9      8      -1   (the log that could not be opened)
```

This wave was measured on `6dd66e645` (wave 17's squash merge). The `DA:0` count moved
229 vs 234 and the instrumented total stayed at 55 314 — this wave adds one integration
target and one test inside an existing one, and the `dns_custom_plan.rs` file lives under
`cli/tests/`, which `-p future-cli` instruments per target but the lib's own file count does
not include. `diff17.py cli-lcov-17.info cli-lcov-18.info` reports **5 closed, 0 opened, 0
gone, 0 new**, and no line of this crate was renumbered.

Wave 13 was measured twice, because the integration branch moved by twelve commits between
the first report and the hand-off: on wave 12's base the lane read **254 / 55 028**, and on
wave 13's base (`origin/dev-huichen` at `71f93f804`) it reads **266 / 55 051**. The
difference is not this lane's: three upstream commits touched this crate (`9fdabcb03`,
`71f93f804`, `5d371857d`), which added the eleven `test_server.rs` lines above and moved
line numbers inside `commands/remote.rs` and `headless/mod.rs` — the registered rows below
were re-mapped onto the new numbers and re-checked (`checked=57 stale=0`), rather than left
describing the old file.

That line total grew by 158 in wave 13, and none of it is product code: the nine tests added
then live inside the lib (five in `session_journal`'s and `session`'s test modules, two in
`models`', one in `remote_peers`'), so their bodies are instrumented and the denominator
grows with them. `commands/models.rs` and `commands/session.rs` are therefore both at
metric A's floor: `models.rs` reads **0**, and `session.rs`'s single remaining line is a
closing brace. Wave 14 adds no line at all: both of its tests are **integration targets**
(`cli/tests/`), which the report does not instrument, so its whole arithmetic is the six
lines it closes.

`delta.py` keyed its rows on the absolute `SF:` path until this wave, which made every file
look new whenever the two reports were measured in different worktrees (`cov-cli`, then
`cov-cli-new`): the first run of it printed `+31` for `commands/remote.rs` and `0` for every
row on the left. It now keys on the path inside `cli/src/`.

## How this lane is measured

```bash
cd coverage/2026-11/after/cli
./measure17.sh                                # lib + every integration target, then the nats-only pass
python3 perfile.py cli-lcov-17.info           # per file, highest first
python3 missed.py cli-lcov-17.info "cli/src/headless/mod.rs"
                                              # the DA:0 lines of one file
python3 classify.py cli-lcov-17.info          # closing-token class vs statements
python3 shape17.py cli-lcov-17.info           # the same split for registered / decision / work items
python3 diff17.py cli-lcov-16.info cli-lcov-17.info          # which DA:0 lines moved, and where
python3 delta.py cli-lcov-15.info cli-lcov-16.info w15 w16   # per-file movement between two waves
python3 waiver_check.py cli-lcov-17.info "relay/cli.rs:519-522,526-528,530,532,584,588-590,421,245" \
    "relay/server.rs:239" "relay/room.rs:168-170" "prompt.rs:37,59,67-74,104,127,140,151" \
    "relay/jwt.rs:45-48,50" \
    "commands/remote.rs:533,1341,1578,2474,2432-2433,2807,2809-2810,2627-2631" \
    "commands/remote_peers.rs:684,687-690,692,985-987,991" \
    "commands/session_wait.rs:208" "commands/mcp_client.rs:320-322" \
    "commands/mcp_http.rs:314-317" "commands/mcp_servers.rs:351" \
    "commands/doctor.rs:140,173,183,186,189,197-201,387,419"
                                              # every registered row, re-read against this report
./safari-load-repro.sh 3 8                    # the gate flake's reproduction (see cli-safari-gate-flake.md)
```

`measure17.sh` pins `HOME` to `target/test-home`, clears `CARGO_BUILD_TARGET`/
`CARGO_TARGET_DIR` (they leak from other sessions' shells) and puts the 1.99.1 toolchain
first on `PATH` (Homebrew's rustup shim shadows it otherwise). It must be run as
`sh ./measure17.sh` (or after `chmod +x`): the file is checked in without the executable
bit, and `./measure17.sh` then fails in milliseconds with no output at all — which reads
exactly like "the measurement finished instantly".

The wave-17 report was taken on `923c2360f` (wave 16's squash merge): `1556 passed; 0 failed`
in **94.97 s** for the lib target, every integration target green — the same fourteen targets, and
the same counts, as the wave-16 run below — and the nats-only pass `2 passed`. The four new
tests are the `1556 − 1552`.

Two things about that run are worth more than the number. First, the nats leg **failed on its
first instrumented pass**: `relay_credentials_are_accepted_and_scoped_by_the_broker` hit
`expect_delivery`'s 5 s deadline (`Elapsed(())`, `cli/tests/relay_nats_auth.rs:337`) while
three coverage builds shared the machine; uninstrumented the same test passed **3/3**
(3.88-3.90 s), and the re-run through `measure17b-resume-nats.sh` passed too. Nothing was
retried in-process, no deadline was raised and no test was changed — this is a *real*
wall-clock dependency in that lane, unlike the TTL margin §*The relay expiry test's one
wall-clock assumption* defends, and it is recorded rather than papered over. Second, the first
take of the report counted **235**, not 234: one of this wave's *own* test lines
(`session_journal.rs:651`) read `DA:0`, because a message handed to `unwrap_or_else` is
evaluated only when the closure runs. The test was restructured (parse, then `assert!` on the
`Result` with the message on the assertion's own line) and the lane re-measured to 234 — the
same trap wave 16 hit from the other side, where five `configure.rs` assertion arguments
(1068-1072) could never be counted for the same reason.

The wave-16 report was taken on the base wave 15 merged into (`a3201a7eb`): `1552 passed;
0 failed` in **114.70 s** for the lib target, every integration target green
(`bin` 28, `headless_cli` 18, `remote_start_refusal` 14, `remote_unpair_prompt` 5,
`relay_serve` 4, `event_wire_contract` 2, `main` 2, `windows_stack` 0 — cfg-gated, so it
builds and asserts nothing — and four one-test targets: `headless_catalogue_refusal`,
`remote_peers_add_json`, `remote_peers_add_running_desktop`, `version_discovery`. This
sentence used to say "five single-test targets" and name none of them; the list has four, and
naming it here is what stops the count from drifting again), and the nats-only
pass `2 passed`. The wave was measured twice: the first report also carried a fourth test
(a unit test over the two numeric prompts in `commands/configure.rs`), and §*A brace that
executes and still reads zero* below is why it was dropped rather than kept — the first
report read 244, the re-measure 242.

The wave-15 report was taken on the base wave 14 merged into (`2b9e9ef36`): `1549 passed;
0 failed` in **179.13 s** for the lib target, every integration target green, and the
nats-only pass `2 passed`. Its predecessor waves' numbers are kept below rather than
replaced, because the runs are the record of a lane measured across a moving base.

The wave-14 report was first taken at load average **38**, and then re-taken after the
integration branch moved ~80 commits (load **45–80**): `1543 passed; 0 failed` in
**102.66 s** and then **173.75 s** for the lib target, every integration target green both
times, and the nats-only pass `2 passed`. No run of this wave had to be re-taken for a
failure, which is itself part of the answer to the safari question: the wave-13 diagnostic
is in place, and six runs of this wave (two measured, four hunted) did not produce the red
it is for — see `cli-safari-gate-flake.md` §7.

## Rows registered as waivers

Category names are `.future/memory/coverage-llvm-cov.md`'s: W1 platform, **W2 defensive
dead arm**, W3 OS failure injection, W4 race window, W5 attribution artifact, W6 ghost
line, W7 mock closure, W8 dead producer.

| # | file:line | cat | the code that would have to be defeated | falsifier | positive control |
|---|---|---|---|---|---|
| 1 | `relay/cli.rs:519-522` | **process lifetime** | the room-purge task inside `serve`'s runtime: `rooms.purge(now())`, `if dropped > 0`, the count message. The task is spawned immediately before the bind; in the only runs that reach it the bind fails and the runtime is dropped, so it is never polled — and the printing arm needs a *second* tick, i.e. ≥ 60 s of wall clock inside a process that runs until it is killed. | a `RoomStore` whose `purge` returns > 0 at the next tick, in a process that outlives one interval — reachable only by shortening the interval, which is a product change made for the test | `purge_drops_only_rooms_past_their_ttl` (`relay/room.rs`) pins `purge` itself; `serve_announces_*` pins everything up to the bind |
| 2 | `relay/cli.rs:526-528, 530, 532` | **process lifetime** | `axum::serve(listener, app).await?` / `serve_tls(..).await?` and the `Ok(())` after them. Both run until the process is stopped; `serve` installs no shutdown signal, so there is no state in which this function returns. | a graceful-shutdown seam in the product (a `oneshot` receiver and `with_graceful_shutdown`), or a test that kills the process — which also discards the coverage profile of the very lines it exercised | `serve_tls` (the loop's body) is driven end to end over a real TLS handshake by `serve_terminates_tls_with_the_configured_certificate`; the plaintext equivalent is `axum::serve`'s own |
| 3 | `relay/cli.rs:584, 588-590` | **W3** | `serve_tls`'s accept-failure arm and its 100 ms back-off: reached only when `listener.accept()` returns `Err` — in practice `EMFILE`/`ENFILE` during a burst (the code says so). | an `RLIMIT_NOFILE` ceiling low enough that the listener's `accept` fails while the test still holds descriptors — `setrlimit` is in-process and global, so it would have to be a child process | `serve_terminates_tls_with_the_configured_certificate` drives the same loop's success arm, including a refused handshake and a page after it |
| 4 | `relay/cli.rs:421` | **W1** | `path_text`'s `\\?\`-prefix strip: `Some(stripped) => stripped.to_string()`. On macOS `canonicalize` never returns a verbatim path, so the arm cannot execute on this lane's host. | the same lane on Windows (verbatim paths are the default there) | the `None` arm is what every macOS run takes, and the function's output is asserted through `relay init`'s printed setup |
| 5 | `relay/cli.rs:245` | **closing token** | `)?;` at the end of the `nats_conf(..)` call in `init` — the multi-line call's last token. | — (see the class note) | the call's arguments and its output are asserted by `the_generated_nats_config_uses_the_ports_it_advertises` |
| 6 | `relay/server.rs:239` | **W2** | `describe_room`'s `Err(_) => error(500, "internal", …)`: `serde_json::to_value(&room)` over `RoomDescription`, a struct of `String`/`i64`/`bool`/`Vec<DeviceDescription>`. Serializing it cannot fail. | a `RoomDescription` field whose `Serialize` can error (a map with non-string keys, a custom impl) — i.e. a change to the type, not an input | `the_roster_is_only_readable_by_the_desktop_that_owns_the_room` takes the `Ok` arm of the same `match` |
| 7 | `relay/room.rs:168-170` | **W8** | `impl Default for RoomStore` → `Self::new()`. Nothing in the tree constructs it: `Relay::new` uses `RoomStore::new()` and `RoomStore::open(..)` for a served relay. | a caller that needs `RoomStore: Default` (e.g. a `#[derive(Default)]` struct holding one) | `RoomStore::new()`'s own behaviour is pinned by every test in `relay/room.rs` |
| 8 | `prompt.rs:37, 59, 67-74` | **W2 + W4** | the *line* fallback: `if !stdin().is_terminal() { return ask_line(..) }`, the terminal-refused-the-mode fallthrough, and `ask_line`'s body. The only caller (`remote::ask`) checks the same predicate first and **refuses** a redirected stdin — deliberately, so "the answer to a prompt nobody saw" is never read — which makes both the fallback and the function it calls unreachable from this tree. | a second caller of `prompt::ask_yes_no` that does not pre-check; or stdin ceasing to be a terminal between `remote::ask`'s check and `ask_yes_no`'s (microseconds apart, and the reason the arm is kept) | `remove_without_yes_refuses_a_prompt_nobody_saw` pins the refusal that makes it unreachable — a piped answer is refused, not read; the pty fixtures pin the terminal path this file's module doc is about |
| 9 | `prompt.rs:104, 127, 140, 151` | **W2 + W3** | `read_keys`' end-of-input `return false` (the pty master closing under a raw read), and `Raw::enable`/`Raw::read`'s failures: `tcgetattr` != 0, `tcsetattr` != 0, `read` != 1. | an `EIO` from `read(2)` on stdin, or a `termios` call that fails on a descriptor `is_terminal()` just accepted — both are the OS refusing a descriptor it just blessed | every pty fixture (`remote_unpair_prompt.rs`) drives `read_keys`' success arms: a decided key, an ignored key, an Enter; `only_the_letters_decide` pins `decide` itself |
| 10 | `commands/remote.rs:533` | **W2** | `Book::set_controller`'s `if self.legacy { return; }` — "a legacy file has one device, which controls by virtue of being alone". Its only caller is `take_control`'s `book.edit` closure (2605), inside `if !recorded`, and a legacy book *is* one credential: `Book::read` sets `active = slots.first()` (434-435), so `recorded` is already true whenever a legacy book is in hand and the call never happens. | a second caller of `set_controller` that does not compare against `active` first — or a legacy document that yields no `Device`, which fails `read` before the caller runs | `use_persists_the_controller_and_keeps_unmodelled_fields` drives the multi-device arm of the same function; `a_legacy_single_pairing_reads_as_one_slot_that_cannot_serve` pins the single-device shape that makes the guard true |
| 11 | `commands/remote.rs:1341` | **W2** | `Observed::headline`'s `(other, _, _) => (*other).to_string()`. The match is on `self.state()`, and `state()` is `state_of(running, phase)` (1081-1083) — a `&'static str` whose every arm returns one of the eight literals matched above it (`off`, `unknown`, `on`, `connecting`, `serving`, `degraded`, `failed`, `revoked`). A phase this build does not know is `"unknown"` (1063), which has its own arm at 1333-1334. | an arm added to `state_of` — or `state()` ceasing to be its only source | `every_phase_maps_to_the_state_the_document_promises` pins the closed vocabulary, including `state_of(true, Some("draining")) == "unknown"`: the unknown phase lands on a named arm, never on this one |
| 12 | `commands/remote.rs:1578` | **W2** | `switch`'s `out.log_err(silence)` inside `"off" if on =>`. `silence` is set only on the paths where `reported` stays `None` (1523, 1534), and a running Desktop whose state is `"off"` must have answered with `phase: "stopped"` (1054) — i.e. `reported` is `Some`. With no Desktop running `silence` is never set at all (1517). The two conditions are mutually exclusive by construction, so the arm is entered (`DA:26` on 1576) and its body never is. | an answer that carries a status *and* an error, or a `state_of` that maps a missing status to `"off"` | `a_desktop_that_refuses_the_switch_still_stores_it_and_exits_one` takes the `"unknown"` arm above it (1521-1526 → 1570-1574); `enable_without_a_desktop_stores_the_switch_and_says_it_is_not_serving` takes `"off"` with no silence |
| 13 | `commands/remote.rs:2474` | **W2** | `queue_pending_revoke`'s `None => return Err(… "is not a JSON object")` on `pending.as_object_mut()`. `pending` has exactly two producers: `json!({})` for a missing file, and the document that survived `.filter(Value::is_object)` (2434-2438) — a third shape would have to be constructed below that filter. | a third way to build `pending` that is not an object (e.g. reading the queue through a helper that returns `Value`) | `an_undeliverable_platform_revoke_is_queued_for_the_next_desktop` writes the queue through this function, taking the `Some` arm, and reads the file back as an object |
| 14 | `commands/remote.rs:2432-2433, 2807, 2809-2810` | **W4** | `platform_api_key`'s `NotFound` and other-I/O arms, and `revoke`'s arm that queues the revoke for that error. The caller has already proved this file readable: `future_api_key()` (2390) returned the key out of `<home>/agent/auth.json` through `auth_store::read`, and `platform_api_key()` resolves the *same* path (`future_agent::utils::default_config_dir()` = `future_home()/agent`, the same root as `auth_store::agent_dir()`) and reads it again microseconds later, with no `await` in between. Any of these five lines needs the file to be deleted, replaced or emptied exactly in that window. | a concurrent `future auth logout` (or an editor) landing between the two reads — which a test cannot place without a seam — or the two functions resolving different paths, which would be a defect of its own rather than a line to cover | `an_undeliverable_platform_revoke_is_queued_for_the_next_desktop` pins the guard's own outcome: the "not signed in" warning is what a machine with no `auth.json` gets, and it is produced at 2391-2400, before either read can differ |
| 15 | `commands/remote.rs:2627-2631` | **W4** | `take_control`'s "no longer paired to this machine: the pairing book changed while this ran" — `book.edit`'s closure finding the wanted device gone. The book is read twice in this function (`Book::load()` at 2580, `Self::load()` inside `edit`), and nothing between them awaits: `desktop_running()` and `switch_is_on()` are file reads, so another process cannot be placed in that gap by a test. | an `await` between the two reads (the Desktop round trip moved before the write, which the comment at 2593-2595 says is deliberate), or a load seam | `use_persists_the_controller_and_keeps_unmodelled_fields` takes the `Ok` arm of the same closure — `book.edit` writing a controller that is still there; `use_accepts_a_stripped_or_partial_id` reaches the same write by prefix |
| 16 | `commands/remote_peers.rs:684, 687-690, 692` | **W2** | `add`'s `Some(live) => "The pairing is stored, but the connection did not come up{…}"`. `peer.live.connected` is `PeerSummary.connected` as `pair_with_emitter` returned it, and the only assignment to that field on an `Ok` path is `summary.connected = true` (`packages/remote-client/src/runtime.rs:1806`); every failed connection returns `Err` (1765-1789), which `add` turns into `describe_pairing_error` and a failed command instead of this arm. The arm reports a state the runtime cannot produce. | a runtime that returns an `Ok` summary with `connected == false` — i.e. stores the pairing and answers before the first connect, which is the contract this arm was written for | the connected arm is driven twice, by `add_says_which_machine_it_paired_and_who_connects_it` (text) and `add_json_prints_the_machine_it_paired_and_who_keeps_it_connected` (JSON, `cli/tests/`) |
| 17 | `commands/remote_peers.rs:985-987` | **W4** | `rename`'s `return Err("{desktop_id} is no longer paired with this machine: the book changed while this ran.")` inside `book.edit`'s closure. The id is read from a book loaded at 967 (`book.position(&selector)`), and the closure re-reads the same file; nothing between the two reads awaits — `Book::load` and `edit` are both file I/O — so the row has to be *removed* by another process in that microsecond window. The line is then the one arm `edit` cannot avoid reaching if it did. | a concurrent `remote peers remove` (or an editor, or a Desktop round trip inserted between the reads) landing between `Book::load()` and `book.edit`'s re-read, which no test can place without a seam | `rename_writes_the_label_and_keeps_the_credential` and `rename_clear_goes_back_to_the_machine_id` take the closure's success arm — the row is found, written or cleared, and the credential is read back; `an_ambiguous_prefix_asks_for_a_longer_one` pins the selector refusal that is the *other* way this arm could have been reached, and it happens in `position` before the closure runs || 18 | `commands/remote_peers.rs:991` | **W2** | `record.as_object_mut().ok_or_else(|| "The pairing book holds an entry that is not a JSON object.")` — the *entry* the `find` above returned is by construction an object: the predicate is `peer.get("desktopId").and_then(Value::as_str) == Some(id)`, and `Value::get` with a string key answers `None` for an array, a string, a number, a bool and null alike. So the row that satisfied `find` has an object at its root, and `as_object_mut` cannot be `None`. | a `find` predicate widened to something `Value::get` does not bound (e.g. matching a nested path, or `== Value::String(id)` on the peer itself) | every test in `remote_peers/tests.rs` goes through this closure: `rename_writes_the_label_and_keeps_the_credential` and `rename_clear_goes_back_to_the_machine_id` both take the `Some` side of the same `ok_or_else`, and the entries they carry came from the product's own writers |
| 19 | `relay/jwt.rs:45-48, 50` | **W8** | `Role::as_str`, the render direction of the role vocabulary. Nothing in this tree calls it: `Role::parse` is the only direction a token request uses (`server.rs` parses `role` and never renders one), and no log line, claim or error message formats a `Role`. The role string that crosses the wire is written by the *clients*, not by this crate. | a second consumer that renders a role — a log line, a JWT claim, or an error message naming the caller's role. If the honest answer is "there will never be one", the accessor is dead code and deleting it is the fix, not covering it. | `a_correctly_signed_request_verifies_and_reports_its_key` and `sign_user`'s claim assertions pin the *parse* direction and the permissions each role gets; nothing asserts the string back because nothing produces one |
| 20 | `commands/session_wait.rs:208` | **W2** | `Finish::detail`'s `Finish::Answer => "the run answered"`. The only caller of `detail()` is the `other => Err(format!("run {target_run} ended as {}: {}", other.token(), other.detail()))` arm of the match one screen below, and that arm is taken when `finish != Answer` — so the `Answer` sentence is unreachable from the one place it could be printed. | a caller that prints `detail()` for a run that *succeeded* (a `--verbose` summary, or a log line that reports every finish) — a product change, not an input | the same `match` reports `EmptyAnswer`, `Interrupted` and `Error` (all three are asserted by the three finish tests); `token()`'s `Answer` arm is covered, because the JSON document writes `finishReason` for every outcome including the successful one |
| 21 | `commands/mcp_client.rs:320-322` | **W8** | `impl Rpc for Session`'s `notify`. The trait's other verb, `request`, is live — `list_tools`/`call_tool` take `T: Rpc` and every stdio command goes through them — but `notify` is not: `Session::initialize` calls `self.notify(..)` on a **concrete** `Session`, where the inherent method wins over the trait's method, and the only `Rpc::notify` call in the tree is `HttpSession`'s own handshake (`mcp_http.rs:127`). `Connection` dispatches `list_tools`/`call_tool` through inherent methods too. | a handshake written once for both transports — a free `async fn initialize<T: Rpc>(rpc: &mut T)`, the shape `list_tools`/`call_tool` already have, or simply `Session::initialize` delegating through `Rpc::notify` as its HTTP twin does. That is one line of product change (and arguably the fix, since the duplication is what makes the arm dead), not an input a test can supply. | `Rpc::notify` for the HTTP transport is exercised by every HTTP handshake test (the `202` acknowledgement); `Session`'s inherent `notify` is exercised by every stdio handshake test, including the one that fails it |
| 22 | `commands/mcp_http.rs:314-317` | **W2** | `request`'s "the MCP server '{}' acknowledged '{method}' without answering it". `exchange` returns `Ok(None)` from exactly one place — the `let Some(id) = id else` notification branch, where nothing is awaited and the body is dropped — and `request` always calls it with `Some(id)`. On that path the answer is either `Some` (`read_json_answer`, `read_event_stream` → `Ok(Some(..))`) or an `Err`; a `202` with an empty body to a *request* leaves through `read_json_answer`'s "sent an unreadable frame" instead. | an `exchange` that answers `None` for a request — i.e. a transport that reports "accepted, no answer" as a *state* rather than an error, which is the reading this message was written for. Today the same wire shape is a parse error one frame later, so the sentence this arm prints can never be the operator's explanation. | the notification path that produces the `None` is pinned by `a_json_answered_session_handshakes_lists_and_calls` (its route table answers the notification `202` with no body); `read_event_stream`'s "closed its response before answering" and `read_json_answer`'s unreadable-frame error are what a request-shaped `202` actually produces |
| 23 | `commands/mcp_servers.rs:351` | **W2** | `mcp status`'s `let Some(spec) = config.servers.get(name) else { continue; }`. `targets` has two producers (331-337): a listed name, which `resolve(&config, name)?` has just accepted — and `resolve` is an exact lookup that errors for an unknown name *and* for a disabled one — or `config.servers.keys().cloned()`, i.e. the keys of the same map. The lookup therefore cannot miss, and `resolve`'s own refusal is what a caller naming a server that is not there actually gets. | `resolve` learning prefixes or aliases (it would then accept a name that is not a key, and this `continue` would silently report nothing for it — a defect, not a feature), or `targets` being built from anything else, e.g. a `--all` that also lists disabled entries. | `resolve_reports_a_disabled_server_and_names_the_alternatives` and the unknown-name test pin the two refusals that keep the key set honest; `mcp status` over a config with a disabled entry asserts the `disabled` report that the *earlier* branch produces |
| 24 | `commands/doctor.rs:140, 173, 183, 186, 189, 197-201, 387, 419` | **W1 + W2** | Two groups. **W1** — the OS-sandbox probe, 9 lines. `future_agent::sandbox::platform_sandbox_probe_product()` (`agent/src/sandbox/mod.rs:1082`) has a per-target arm, and on macOS that arm is a literal: `available = Path::new("/usr/bin/sandbox-exec").exists()`, `code` is `"available"` or `"binary_missing"` and nothing else, `version: None`, and it **cannot** return `Err`. So on this host `version={version}` (183) has no value to print, `available_write_only` (186) is not one of macOS's two codes, `cfg!(target_os = "linux")` is compile-time false in front of `sandbox_remedy` (189), and `Err` (197-201) has no producer — the only `?` in the function is in the **Windows** arm. `Status::Warn` (173) is the exception: it needs the probe to be unavailable, i.e. a macOS host where `/usr/bin/sandbox-exec` is absent. **W2** — 3 defensive lines: the empty-key guard (140) after an accessor that already normalises `""` to `None` (`auth.rs:525-544`, the `.filter(..)` that drops an empty key), the `Stdio::piped` pair (387) of a child spawned with `.stdout(piped()).stderr(piped())` and `take()`n once, and the drain tasks' `JoinError` (419) for tasks whose body is `tokio::io::copy(..)` with the result discarded and no abort handle kept. | **W1**: the same lane on Linux (185-189, 197-201) or Windows (197-201); for 173, a macOS host without `/usr/bin/sandbox-exec` — SIP protects it on a normal install, so removing it is not a test's move. **W2**: an accessor that stops filtering empty keys (140), a spawn that omits `.stdout(piped())` (387), or a drain task that can panic (419). | 140: `login_with_an_empty_key_reads_as_not_logged_in` asserts `key == None` for `""` **and** `""`-is-not-the-boundary by then logging in with `"k"` — the guard is unreachable *because* that assertion holds. 173: `doctor_all_checks_passed` already carries the else-branch for a host whose probe is unavailable — it expects `OS sandbox`/`code=` and **no** all-clear, which is what 173 produces. 183/186/189/197-201: the same test takes the `Ok` + `available` path and prints the `backend=/code=/available=` row (175-178). 387/419: `a_probe_that_cannot_be_started_is_reported_as_such`, `doctor_captures_partial_version_from_hanging_binary` and `binary_version_kills_a_probe_that_never_exits` all reach the drain tasks and their completed joins |
| 25 | `commands/configure.rs:660, 804, 1068-1072` | **W5 + W2** | Two groups, both of which were *explained* here for two waves while the table still counted them as work items — the same gap row 24 closed for `doctor.rs`. **W5, the two braces** — `ask_non_negative_f64` and `ask_positive_i32` end their refusal in `if let Ok(number) = … { out.log_err(..) }`-shaped arms, and llvm-cov gives each closing brace no counter: measured on `cli-lcov-18.info`, `:659` and `:661` both read nonzero around `:660` while `:660` reads 0, and `:803`/`:805` do the same around `:804`. The fall-through input is not hypothetical — `unusable_answers_are_refused_and_the_next_one_is_taken` feeds `-1` and `0` — so this is not "no test takes the path", it is "the path is taken and the brace still reads zero". **W2, the five test-side lines** (1068-1072) — the `seeded.len()` / `serde_json::from_str(..)` / `auth_json_path() == auth_path` arguments of `existing_future_token_can_keep_current_login`'s message: an assertion's arguments are evaluated only when the assertion fails, and `:1066`/`:1074` read nonzero on every run because it passes. | an unanswered prompt (the two braces) or an assertion that fails on purpose (the five arguments) — both worse than the measurement they would buy. A *third* prompt shape whose body is a tail expression rather than a statement would also move 660, which is a product change made for coverage. | `unusable_answers_are_refused_and_the_next_one_is_taken` (`configure.rs:2066`) asserts both refusal sentences, and the line after each brace is what reads nonzero; the seed-survival value the message protects is asserted by the same test's file contents right below |
| 26 | `commands/session_transcript.rs:337, 560, 279, 853` | **W5 + W2** | **W5, the two braces**, measured rather than inferred on `cli-lcov-18.info`: `:337` is the `}` of `block_arguments`' `if !value.is_null() { return … }` (`:335-336` read nonzero, `:337` reads 0), and `:560` is the `}` of the `createdAtMs` window (`:557-559` all read nonzero — `tally` *is* exercised with a timestamp and the brace still reads 0, which is the honest correction to the old work-item entry: its input was never missing). **W2, the two dead arms** — `:279`'s `_ => unreachable!("flag list checked above")` and `:853`'s `_ => unreachable!("allowed kinds enumerated above")`. Both are catch-alls behind an explicit list: the flag one is guarded by the `matches!(flag, "--session" | … | "--truncate")` refusal at 183-197 (anything else returns "unknown option" there), and the block one by the *first* match (740-787) answering `allowed = false` for every kind the projection does not model, with `if !allowed { continue; }` at 789 running before the second match. Each catch-all exists so a newly added kind fails loudly instead of silently projecting nothing. | a flag added to the value-taking list at 183 but not to the `match` at 204, or a block kind added to the first match and not the second — i.e. the two lists drifting apart, which is exactly what the `unreachable!` is there to catch; for the two braces, an input that gives the line a counter, which the measurements above say does not exist. | the four modelled block kinds are asserted by the `--paths`/`--output`/`--counts` tests, and every value-taking flag is driven by at least one parse test (`parse_basic_message` and its siblings); `counts_tally_entries_blocks_tools_and_errors` drives `tally` with the `entry()` fixture, which carries `createdAtMs` |
| 27 | `headless/mod.rs:555-562` | **W8 (dead guard) + a standing product decision** | The `PhaseAction::NeedsAccount` notice — "The remote desktop needs a FutureOS account … sign in with `future auth login` …". `phase_action` answers `NeedsAccount` only for `Failed(AccountAuthorization)` with no account and no relay (769-772), and nothing produces that pair. Every producer of the reason sits behind a **start attempt**: `future_api_key()`'s `NotSignedIn` (`host/src/future_platform.rs:144`) classified by `start_failure`'s `account_authorization` arm (`packages/remote-server/src/supervisor/start.rs:1151`). This loop only starts a desktop when an account or a relay exists (448-463, 515-519), and both make `serving` true — so the same phase from this process answers `Stop`, never `NeedsAccount`. A second process cannot supply it either: the phase read at 588 is this process's own `SUPERVISOR.status()` (`host/src/remote/supervisor/status.rs:3-5` → `project_status` over in-memory state; no phase is persisted, so a fresh process always starts from `empty()`), and the two commands that could ask a signed-out host to start refuse in their own terminal first — `future remote enable` (`commands/remote.rs:1511`, `if on && !signed_in() { return Err(login_advice()) }`) and `future remote devices add` (`add`'s `if !signed_in() { return Err(login_advice()) }`). The *window* Desktop can switch on while signed out and sit on this phase, which is what the comment at 542-547 describes — but its status is answered over the control channel to `future remote status` (`Observed::reported`, `commands/remote.rs:1029-1053`), never to this loop. | the product decision named in *A product decision, not a waiver* above, taken the other way: `future remote enable` storing the switch while signed out. Then this loop's own `start` reaches `account_authorization` with `serving == false`, the notice becomes the user-visible answer, and it must be asserted by a `cli/tests/headless_cli.rs` case built on the existing `FakePlatform` + `second_terminal` harness. The alternative — deleting the arm and the comment — is settled by the same decision. | not a claim that "the input does not exist": what is measured is that no **CLI** input exists today, and both refusals that make it so are pinned (`enable_without_a_login_points_at_auth_login_and_stores_nothing`; `add`'s signed-out refusal). The branch's own meaning is pinned by `account_authorization_is_fatal_only_when_an_account_is_serving` (1584-1603), which calls `phase_action` with exactly this phase/reason pair on both sides of `serving`. `docs/guide/desktop-host.md`'s **Signing in comes first** paragraph (line 268) documents the refusal, so the comment above the match is the statement that disagrees with the product. |
| 28 | `rpc.rs:1468-1472` | **W8 (dead producer) + a product defect** | The `the run ended {state} ({reason}); the answer above is incomplete` return. It needs `terminal_outcome` to answer `Some((_, Some(reason)))`, and `terminal_outcome` (47-72) looks for `event["data"]["type"] == "agent_end"` while the events it is handed are built by `parse_stream_event` (1685-1731), which spreads the parsed `data` over the envelope — a real `agent_end` therefore arrives flat, as `{"type":"agent_end","state":…,"error":…}`, and `get("data")` never matches. The nested shape the unit test feeds (`end()` at 2426, `json!({"type":"agent_end","data":{…}})`) is the shape this function was written against, not the shape the stream produces. Measured on a mock run whose `agent_end` is `{"state":"error","error":"the model refused"}`: `Ok(RunResult)`, exit 0 — the exact bug the comment above it (1460-1466) says this block fixed. | a `terminal_outcome` that reads the shape `stream_events` actually produces — one line, `event.get("data").unwrap_or(event)` in the `filter_map` — which is a **product change** (failed runs start exiting non-zero, and every caller that treats a streamed partial answer as success must be re-read) and therefore not this lane's to make. A test cannot supply the input: the guard and the arm fail for the same reason, and a test written against the flat shape went red, which is how the defect was found. | `terminal_outcome_reports_only_failures` (2425-2470) exercises the function itself, including the nested shape it expects; `stream_events_filtered_skips_other_runs_and_breaks_on_target_end` (2712) shows the flattened events the function is actually handed. Both pass, which *is* the finding: the function is right for a shape nobody sends, so the exit-status signal it exists for has never fired. |

> A line whose text is nothing but a closing token (`}`, `})`, `});`, `))`, `));`, `)?;`,
> `}),`, `],`) reads `DA:0` whenever the *construct it closes* is not re-entered on the last
> iteration. llvm-cov attributes the end of a multi-line expression/block to that line, and a
> statement whose only execution is "fall through to the brace" has no counter to increment.

Nothing is lost by excluding it from the numerator's accounting **as a class** — and nothing
is gained by waiving it line by line, which would turn 73 measurements into 73 assertions.
The count is printed by `classify.py` on every run so it cannot grow silently: `73` at this
measurement, `75` at wave 16, `76` at wave 15, `77` at wave 14, `79` at wave 13, `86` at
wave 10, `97` at wave 3, `119` at wave 2. The two that left the class are
`commands/mcp_client.rs:475` — the `));` of the `format!` a new test now reaches at wave 16 —
and, one wave later, `commands/session_journal.rs:367`, which wave 17 found was never a
closing token at all: it is the `}` of an `if` whose body `break`s, and llvm-cov gives it a
counter (see §*Eight lines in one file…*).

All 94 registered lines were re-read against `cli-lcov-18.info` when wave 18 landed
(`waiver_check.py`, `checked=94 stale=0`), so no row is stale. Fourteen of them
(`relay/cli.rs:245`, `relay/cli.rs:522`, `commands/remote.rs:2631`,
`commands/remote.rs:2810`, `prompt.rs:74`, `relay/room.rs:170`, `relay/jwt.rs:50`,
wave 16's `commands/mcp_client.rs:322` and `commands/mcp_http.rs:317`, row 24's
`commands/doctor.rs:201` — the `},` of the sandbox probe's `Err` arm, and wave 18's four:
row 25's `commands/configure.rs:660`, `:804` and row 26's
`commands/session_transcript.rs:337`, `:560`) are also closing tokens, which is why the class
count is 71 of the 229 and the registered statements are 80 and not 94. Two more of the 71
are the decision block's (`headless/mod.rs:494-495`), so the 229 divides as **94 registered +
8 decision + 127 work items**, and the 127 work items carry **72 statements and 55 closing
tokens**.

The class itself is one member smaller than wave 17 reported, and not because a row left it:
`dns/mod.rs:29` was counted as a closing token for two waves and is not one. On the system
plan the `if !is_custom()` body returns and the brace reads 0; on the custom plan the body is
skipped and the same brace reads `DA:1` (wave 18's new process). It is the *fall-through
side* of a branch, which is what makes the class rule — "a line whose body returns" —
insufficient on its own: what decides is whether llvm-cov gives the line a counter at all, and
only a second input can answer that. Every other member of the class was never probed from
both sides; the next wave's job is to probe rather than to assume.

That reading corrects the previous wave's arithmetic in two places, both of which the same
`shape16.py` now prints on every run: wave 15's 62 registered lines divide as **7 closing
tokens and 55 statements**, not the five and 57 written there (it counted `prompt.rs:74` and
`relay/room.rs:170` as statements), and its 180 work items were 113 statements and 67
closing tokens, not 111 and 69. The totals those two waves reported — 250 and 76/174 — were
right; only the split inside the registered rows was off by two.

### A brace that executes and still reads zero

`commands/configure.rs:660` and `:804` are the `}` of `if let Ok(number) = …` in
`ask_non_negative_f64` and `ask_positive_i32`. Their text says "closing token", so
`classify.py` files them in the class — but the class rule is an *attribution* rule, and it
was not obvious here that the lines are unreachable, because the fallthrough that reaches
them is a real input: a price that parses and is negative.

It is already exercised. `unusable_answers_are_refused_and_the_next_one_is_taken`
(`configure.rs:2066`) feeds `-1` as the input price and `0` as the context window, and
asserts both refusal sentences — `out.log_err` sits on the line *after* each brace, so on
every run of that test the source position is walked through and the counters still read 0.

Measured rather than assumed: this wave first added a dedicated unit test over the two
prompts (`FakePrompter` answering `-1` then `2.5`, and `0` then `16384`), falsified both
halves (each red on its own assertion when the input is made valid), and re-measured. The
first report was **244**: the braces were still `DA:0`, and the only lines the new test
added were two of its own assertion messages. The test was dropped and the report re-taken
(**242**), because the refusal it pinned is already pinned one function away, and paying two
permanent `DA:0` lines for no product line is the wrong trade.

So the class holds for a line whose body `return`s: llvm-cov gives the closing brace no
counter of its own, and no input can change that. What the experiment bought is the certainty
that these two are in it for that reason and not because the path is never taken. Wave 18
moved them into row 25 and added the line-number evidence (`:659`/`:661` and `:803`/`:805`
nonzero around each brace) so the claim no longer rests on the sentence above.

### What the class is, said precisely

Wave 18 found one member of the class that is not in it, and the way it found it is the
point. `dns/mod.rs:29` is the `}` of `if !future_agent::http::dns::is_custom() { return None; }`.
On the system plan the body runs and returns — exactly the shape above — and the brace reads
`DA:0`; 10 626 executions of the line before it did not move it. On the *custom* plan the body
is skipped, the function falls through past the brace, and the same line reads `DA:1`. So the
line was never a counter-less brace: it was the fall-through side of a branch that no process
on this lane had ever reached, and "the body returns" is not the test — **whether llvm-cov
gives the line a counter is**, and the only way to answer that is to make the other side of
the branch run.

That is the same lesson as `commands/session_journal.rs:367` one wave earlier (a `}` whose
body `break`s, which llvm-cov does count), reached from the opposite direction. The 71 lines
that remain in the class on this lane were each classified from the code they close, and none
of them has been probed from both sides. Wave 19's first job is to probe rather than to
assume: for each, name the input that would take the other side, and where that input exists,
run it.

Rows 17 and 18 are the last unregistered lines of `commands/remote_peers.rs`: with them the
file's 20 `DA:0` lines divide exactly into **11 closing tokens** (`411`, `671`, `692`, `806`,
`906`, `988`, `992`, `1009`, `1045`, `1065`, `1118`), **5 statements in row 16**
(684, 687-690) and **4 statements in rows 17-18** (985-987, 991). The file has no work item
left, which is why it moved from the *Not waived* table to a sentence in this one.

Four of wave 13's seven new rows were written *after* trying to cover them, and each of
them names the measurement that changed the answer rather than a guess:

* row 16 was assigned as "add's disconnected arm, build it a second bridge". The arm cannot
  be reached at all: `pair_with_emitter` returns `Ok` only from `connect_attempt`, and the
  field is set to `true` on the line that follows a successful handshake. A test that
  manufactured a `connected: false` summary would be testing a mock, not the runtime.
* row 10 was assigned to the same fixture. A legacy book already *is* the controller, so
  `take_control` skips the write entirely — the guard is reached only by a caller that does
  not exist.
* rows 14 and 15 were the two places a "live session" was expected to help. Both are two
  reads of one file in one function with nothing awaiting between them, which is a race
  window, not a scenario.

The lines that were in `commands/remote.rs`'s work-item row at wave 11 were therefore
**mis-classified as reachable-with-a-live-session**, and the wave-10 sentence that the
`host::remote_peer::testing` bridge "is what supplies one" was wrong about them: it supplies
the *pairing* (`add`), which is a different file. The file's 31 `DA:0` lines now divide
exactly: **14 registered** here (4 W2 + 10 W4: 533, 1341, 1578, 2474, 2432-2433, 2627-2631,
2807, 2809-2810), **2 closing tokens** (520, 1366) and **15 test-side lines** (below).

### The fifteen test-side lines in `commands/remote.rs`

`DA:0` inside `#[cfg(test)]` is not a coverage gap in the product, and the lane instruments
it anyway, so it is counted here rather than in a separate file:

| lines | what they are | why 0 |
|---|---|---|
| 3739, 3781, 3786, 5164, 5175, 5180 | the `recorded[0]` / `platform_requests[0]` / `relay_requests[0]` arguments of six `assert!` messages | an assertion's message arguments are evaluated **only when the assertion fails**; every one of these six assertions passes on every run |
| 5098 | `a_real_ca_bundle_builds_a_trusting_client`'s `bundle.display()` message argument | same rule: the assertion passes |
| 3895, 3904 | the closing braces of a test-side `retain` in `answer_removals` | closing tokens, in test code |
| 3946-3947, 5668-5669 | two fixture loops' "not there yet" / "claimed" arms (`answer_takeovers`, the silent-Desktop responder) | the first poll of each task already finds the request, and the loop's iteration cost is attributed to the `read_dir` line above it (the same attribution shape as the closing-token class) |
| 5092-5093 | the "no platform CA bundle on this host" fallback of the same test | macOS ships `/etc/ssl/cert.pem`, so the `let Some(..) else` never takes its else arm on this lane's host |

They are left uncovered on purpose: making them `DA:1` would mean writing assertions that
fail (to evaluate their messages) or a host with no CA store — both worse than the
measurement they would buy. `classify.py` prints them as ordinary statements, so they stay
visible in this file rather than disappearing into a class.

### The six test-side lines outside `commands/remote.rs`

The same rule applies to two other files, and they are listed here for the same reason — a
`DA:0` inside `#[cfg(test)]` is instrumented, so it has to be counted somewhere:

| lines | what they are | why 0 |
|---|---|---|
| `commands/configure.rs:1068-1072` | the `seeded.len()` / `serde_json::from_str(..).and_then(..)` / `auth_json_path() == auth_path` arguments of `existing_future_token_can_keep_current_login`'s "seed replaced before configure" message | an assertion's message arguments are evaluated only when the assertion fails; this one passes on every run, and the *value* it protects (the seed surviving `configure`) is asserted right below by the file's contents |
| `commands/mcp_client.rs:1296` | `process.stderr_tail()` as the argument of `the tail never reached the last line: {}` in the stderr-ring test | same rule: the assertion is the `settled` flag, which the test then proves independently by reading the tail and comparing its first and last line |

Both were re-read against `cli-lcov-18.info`; neither can be moved by an input, and making
them `DA:1` would mean writing an assertion that fails on purpose. Since wave 18 the
`commands/configure.rs` five are row 25's second half — still test-side lines, now with a
waiver row that says so, because a paragraph here does not register a line and the work-item
table went on counting them as if it did.

## The launch test that could not say why it failed (5 test-side lines, wave 13)

`browser::safari::safari_manager::tests::launch_then_become_reachable_reports_started`
waited 20 s for its driver script's marker and then panicked with its **own** sentence —
"the driver was never spawned, so the poll was never reached" — while throwing away
whatever `safari_start` had actually answered. That is why the two red runs in wave 12
could not say whether the product refused before the spawn or the host starved it
([`cli-safari-gate-flake.md`](cli-safari-gate-flake.md) is the conclusion record).

Its sibling `start_launch_success_against_fake_driver` has checked
`started.is_finished()` since its driver-port record replaced a sleep. This wave ported
that check (test code only; no product line, no timeout, no seam). The five lines it adds
(`safari_manager.rs:508-513`) read `DA:0` in every green run **by construction**: they are
the arms reached only when the launch has already failed, so a passing run can never
execute them. They are counted here rather than waived, exactly like `commands/remote.rs`'s
assertion-message arguments: `classify.py` prints them as ordinary statements, so they stay
visible instead of disappearing into a class.

Measured, not assumed: with the platform gate forced false for one run, the same test now
reports `safari_start failed before spawning a driver: Safari is only available on macOS.`
in **0.04 s**; before the change the same input printed the marker-wait sentence after the
full 20 s. That is the diagnostic's positive control, and the reason this wave's per-file
count for the file went *up* by five while the lane's went down by thirty.

**Where that landed (wave 14).** The flake workstream closed the item on a different branch
(`0900e710c`, in this wave's final base): the 20 s wait is gone, the wait now ends when the
fixture's record appears *or* when the launch task finishes, and its bound is the product's
probe budget — a count, not a duration. Its injected control (a driver that sleeps 25 s
before touching its marker) was **2/2 red** with the old shape and green with the new one, so
the arm was (e), `/bin/sh` starved past the test's own clock, and never a foreign listener.
The `DA:0` lines this section counted moved with that rewrite: the file reads 11, not 14, on
the base this wave is measured against, and they remain test-side arms. `$2` was therefore
not ported — see `cli-safari-gate-flake.md` §7.



## Two launch arms that had never run (6 lines, wave 14)

Both of these are in `headless::session`, and both were registered as "needs the whole
heavyweight `headless_cli` fixture, not a unit test". They were right about the *shape* and
wrong about the cost: the fixture existed, and each arm is **one** more launch in it.

**`--relay` (302/306).** The flag had only ever been *parsed*:
`relay_flags_are_accepted_in_both_spellings` stops at `--help`, and no test in this crate had
started a relay run. A launch now really runs: `future host --relay
http://127.0.0.1:1` serves, prints "Self-hosted relay (…). No Future account is used for phone
pairing", takes the `None` account branch and stays up (`No device is paired yet`), then
stops cleanly on SIGINT. The port is a loopback one nothing listens on **on purpose**: the
decision is printed before any connection is attempted, so a reachable relay would add a race
without adding a property. The test asserts the *absence* of the signed-out sentence (the
other branch of the same decision) and reads the credential file back — the embedded Agent
writes a placeholder `auth.json` of its own, so the file's existence means nothing, while a
key in it would prove the account branch had run. Measured: the first version asserted the
file's *non-existence* and failed in 5.42 s on that placeholder; the key is the assertion
that measures the decision.

**The catalogue the *Agent* refuses (656-658).** This one is not reachable by an unreachable
Agent: `host::agent_bridge::queries::sync_future_models` answers a **zeroed result**
(`synced: false`) for an Agent it cannot connect to — "best-effort" by its own doc comment,
pinned by `sync_future_models_variants` (`Down agent → zeroed result`). The only input that
reaches the error arm is an Agent that answers and *rejects*, which is exactly what
`future_host::test_support::agent`'s scripted mock is for. So the test pins
`FUTURE_AGENT_GRPC_ADDR` at that mock, scripts
`reject_default("sync_future_models", …)`, serves the platform's profile endpoint from a
loopback listener (the account must be adopted for a refresh to happen at all), and waits for
the product's own sentence:

```
Model catalog refresh failed; existing configured models remain available: the platform\
catalogue is unavailable
```

It then asserts the run went on to `Preparing the remote connection...`, that it did not call
itself signed out, and that SIGINT still stops it cleanly. The target is
`cli/tests/headless_catalogue_refusal.rs` and it holds **one** test: `mock_agent()` points a
process-wide `FUTURE_AGENT_GRPC_ADDR` at itself, and a single-test process is the only way to
use it without the value leaking into another test's child. Row 16's lesson, applied instead
of re-learned.

Neither target adds an instrumented line: both live in `cli/tests/`, which the report does
not cover. So the wave's arithmetic is the six lines it closes and nothing else.

## Rows this wave closed

Deleted from the work-item list, not reworded — each is now `DA:1` and each has a test that
names the input that reaches it:

| was | now covered by |
|---|---|
| `dns/mod.rs` **4 → 0** (wave 18): `tcp_resolver`'s `Some(Arc::new(..))` arm, its `Box::pin` body and the two braces around them (29-32) | `a_configured_nameserver_attaches_the_grpc_resolver` (`cli/tests/dns_custom_plan.rs`) — its own process, so its `FUTURE_DNS_SERVER` is the plan; it then calls the resolver `tcp_resolver()` returned and asserts the address it answers. Falsified twice: `tcp_resolver` forced to `None` (panics on `expect`), and the resolver body replaced with an empty list (panics comparing addresses). The line 29 result also **corrected the closing-token class**: the brace reads 0 on the system plan and 1 on the custom one, so it was never counter-less |
| `headless/mod.rs` **9 → 8** (wave 18): 128, `start_logging`'s failure being reported rather than returned | `a_host_whose_log_cannot_be_opened_reports_it_and_still_starts` (`cli/tests/headless_cli.rs`): `<home>/app/logs` is a regular file, so `create_dir_all` refuses it; the launch prints `host log unavailable: …` and reaches the line after it. Falsified twice: the `report` deleted (sentence gone) and the arm turned into `return Err(..)` (the launch no longer continues) |
| `commands/session_journal.rs` **8 → 0** (wave 17): the three `--json` documents (300, 329, 364), the `MAX_SLICES` refusal (350-353), and the `}` of `if report["hasMore"] …` (367) | four `MockAgent` tests, one per branch: `a_report_as_json_is_the_agents_payload_verbatim` (`--json`), `a_dry_run_as_json_prints_the_plan_then_the_advice` (`--reclaim --json`, asserting the document precedes the advice), `an_applied_sweep_as_json_prints_the_final_slice` (a response *sequence* so the plan and the slice carry different counts — otherwise the plan's document satisfies every assertion on the slice's), and `a_sweep_that_never_finishes_stops_at_the_cap_and_says_how_to_resume` (a server answering `hasMore: true` for ever; 257 recorded commands = one plan + 256 slices). Falsified one mutant each: the branch deleted, the plan branch deleted, the slice branch deleted, and `MAX_SLICES` set to 255 — each turned exactly one test red on its own assertion. The fourth mutation is also the assertion that the constant is load-bearing rather than decorative. |
| `commands/session_wait.rs` **5 → 1** (wave 16): `finish_of`'s `let Some(terminal) = … else { return Finish::Interrupted }` (231) and its `error` return (238), plus the `Finish::Error` arms of `token()` (202) and `detail()` (215) whose sentences those returns produce | `a_stream_that_closes_without_an_end_is_reported_as_interrupted` and `an_error_terminal_is_reported_as_an_error` — two `MockAgent` runs: one whose event list ends after a `text_chunk` (no `agent_end` at all), one whose `agent_end` carries `"error": "the model refused"` *and* `"state": "completed"`. The first asserts the token, the detail sentence and that the partial text is still printed; the second asserts the error token wins over the completed state. Both falsified first: giving the first run a terminal event, and dropping the `error` field from the second, each turned the same test red on its `expect_err`. |
| `commands/mcp_client.rs` **8 → 5** (wave 16): `ServerProcess::start_with_frame_cap`'s "server … has no \"command\" — it is configured as an HTTP endpoint" (473-475; 475 is the `));` of its `format!`) | `an_http_endpoint_is_not_started_as_a_stdio_server`: a `ServerSpec` whose only transport setting is `url`, handed to the stdio starter. Falsified: with a `command` in the spec the same call answers "could not start the MCP server …: No such file or directory", so the assertion is about the transport and not about a missing binary. |
| `commands/mcp_servers.rs` **5 → 4** (wave 16): `mcp_add`'s empty-key `--header` refusal (1136) | one more row in `add_stores_an_http_endpoint_and_its_headers`'s table: `--header ': value'`, asserted with the offending pair in the message (`got ': value'`) so it cannot be the no-colon arm beside it answering. Falsified: with the empty-key guard removed the same call stores a header with an empty name, i.e. the row panics on `unwrap_err()` of an `Ok`. |
| `relay/config.rs` **4 → 0** (wave 15): the seed refusal (116), the two TTL refusals (119, 127), and the empty certificate field (132) | `an_account_seed_nobody_generated_is_refused_by_name`, `a_ttl_that_has_already_elapsed_is_refused`, `a_certificate_field_that_is_set_but_empty_is_refused` — three tests over `validate()`, each asserting the sentence *and* the field it names, because an operator reads the sentence and greps for the field. None of them is a new rule: the four refusals existed and had never been run. |
| `relay/sign.rs` **2 → 0** (wave 15): `VerifyError::code`'s `Malformed` (80) and `BadSignature` (82) arms | `an_unreadable_or_foreign_signature_is_named_on_the_wire` — two requests to the roster route: a signature header that is not base64, and a genuine signature made by a key other than the one the header names. `Missing` and `Stale` were already on the wire; these two were the codes no test had asked for. The same test then takes the host's own signature and gets `200`, so both refusals are about the signature and not the request. |
| `commands/data.rs` **21 → 19** (wave 15): `work`'s `symlink_metadata` error arm (638) and one closing token | `a_restore_work_directory_the_filesystem_cannot_name_is_an_error_not_an_absence` — a restore target home nested to 985 bytes, so `<home>/.restore-work-<id>` (46 bytes below it) is the one path the filesystem refuses while the home, its `app`/`agent` children and the pending marker all still resolve. Falsified before it was kept: at 300 bytes the same test panics on `unwrap_err()` of an `Ok`, i.e. the restore really succeeds and the assertion is not vacuous. |
| `headless/mod.rs` **18 → 17** (wave 15): 451, `AccountAction::Adopt`'s `remote::status()` — the switch-off arm of "a login appeared" | `a_login_adopted_while_the_switch_is_off_serves_nothing_until_the_switch_returns` (`cli/tests/headless_cli.rs`) — a launch: the switch is stored off, the entry starts signed out, `auth.json` appears under the running host, and the run adopts it **without** asking the platform for a token; `future remote enable` afterwards starts serving from the same process, which is what proves the adopted account is still there. Falsified: with the switch left on, the same test fails on the no-token assertion because the arm took `remote::enable()` instead. |
| `headless/mod.rs` **24 → 18** (wave 14): the `--relay` sentence and the `None` account it decides (302, 306), and the catalogue-refusal report (656-657; 658 `);` and 456 `}` are closing tokens) | `a_relay_launch_serves_without_a_future_account` (`cli/tests/headless_cli.rs`) and `a_catalogue_refresh_the_agent_refuses_is_reported_and_the_run_keeps_serving` (`cli/tests/headless_catalogue_refusal.rs`) — see *Two launch arms that had never run*. |
| `commands/models.rs` **12 lines → 0** (wave 13): `refresh_failure_reason`'s platform-failure sentence (380-381), the arm that reports it (350), and the `source: "cache"` document a script reads instead of the sentence (354-362) | `a_failed_platform_fetch_is_reported_as_the_network_not_the_login` — a credential pointing at a refused port, so the local fetch fails *and* the credential exists, which is the only input that separates the network sentence from the login one (the file's existing tests reached neither: one has no credential, the other's fetch succeeds). `a_local_refresh_reports_itself_as_the_cache_in_json` — the same real platform fixture, asking for the document. The file now reads 0 `DA:0`. |
| `commands/session.rs` **11 → 1** (wave 13): `session prune`'s dispatch (1471), `list`'s own argument shape — `--parent` with no value (1514-1515), `--help` (1520-1522), an unknown option (1524-1526) — and `option_label`'s unmodelled-key label (1427) | `the_dispatcher_reaches_prune`, `list_refuses_its_own_unknown_and_valueless_options`, `an_unmodelled_setting_keeps_a_generic_label`. The one line left is a closing brace (1338). |
| `commands/session_journal.rs` **15 → 8** (wave 13): `number`'s string arm and its unknown-shape arm (121-122), `short`'s truncation (134), `local_time`'s "never" (140), the report's "never" and "none recorded" rows (222, 260), and a kept journal's reason (273) | `counters_read_a_string_and_degrade_an_unknown_shape_to_zero`, `long_run_ids_are_shortened_and_short_ones_are_not`, `an_absent_instant_reads_as_never`, `a_report_with_no_history_says_never_and_none_recorded`, `a_kept_journal_prints_the_reason_it_was_kept`. All five are pure functions of a report document, so none of them needs an Agent. |
| `commands/remote_peers.rs` **1105-1108** (wave 13) — `remove`'s "Could not remove the pairing: … The book is unchanged", the arm behind a client that cannot rewrite the book | `a_book_only_this_command_can_read_is_not_reported_as_removed`: a `remote_peers.json` whose row carries a `desktopId` and nothing else — readable by this command's own loader (which needs only the id to print a row) and rejected by the client's typed book. No race and no permission trick: the row is on disk for the whole command, and the test asserts the file came back byte-identical. |
| `commands/remote_peers.rs` **668-672** (wave 12) — `add --json`'s document: `desktopRunning`, the `paired` row and the return that keeps the document whole | `add_json_prints_the_machine_it_paired_and_who_keeps_it_connected` (`cli/tests/remote_peers_add_json.rs`): the same **real** pairing as the lib's text test, then `serde_json::from_str` over the *whole* of stdout — which is also the assertion that nothing follows the document on this branch. |
| `commands/remote_peers.rs` **694-695** (wave 12) — "The Desktop running here keeps it connected from now on." | `add_with_a_desktop_running_says_who_keeps_it_connected` (`cli/tests/remote_peers_add_running_desktop.rs`): one real pairing while this process holds `<future>/app/desktop.lock`, which is the file `desktop_running()` opens; the test asserts the sentence **and** the absence of its opposite. |
| `commands/remote_peers.rs` 78 → 29 (49 lines) — `add`'s pairing and its report (638-700), `takeover` on an empty book (862-866), `remove` on a Desktop that holds the lock and never answers (1084-1087), and the row a Desktop reports that the book does not hold (545) | `add_says_which_machine_it_paired_and_who_connects_it` — a **real** pairing: a host bridge on the in-process broker, a claim the mock platform grants, one Noise handshake, and the book written where the next start reads it. Plus `takeover` in `an_action_on_an_empty_book_names_the_paired_command`, `remove_proceeds_here_when_the_desktop_never_answers`, `list_keeps_a_pairing_the_book_and_the_desktop_disagree_about`. |
| `headless/mod.rs` 42 → 24 (18 lines) — the switch-off report (382/387), the idle notice (511-517), the refused-key refusal (326/329/330) and the transport failure while verifying (334) | `a_switched_off_remote_desktop_stays_up_and_comes_back_without_a_restart` (one run: the switch is off, nothing is served, and `future remote enable` from another terminal starts serving **without a restart**), `a_stored_key_the_platform_refuses_leaves_the_machine_serving_locally`, `an_unreachable_platform_while_verifying_is_reported_as_a_failure`. |
| `headless/mod.rs` 249 + 951-953 — the loop's own stop cause | `a_loop_that_returns_is_its_own_stop_cause`: the session arm of `until_shutdown` returns `StopCause::Session`, whose reason is `headless_exit` and whose terminal words are "an internal stop" — not one of the three signal names. |

## Nine lines in four places, and the arms that stayed out of reach (wave 15)

Each of these was a *statement* that read `DA:0` and that no wave had written down, so the
finding worth keeping is not the test — it is which part of the arm was the obstacle.

**The relay's four config refusals and its two signature codes had never run.**
`RelayConfig::validate` refuses a whitespace `account_seed`, a TTL of zero and a certificate
field that is set but empty; every one of the four `bail!` lines was uncovered, because the
file's tests cover the *other* four refusals (empty endpoint, long-lived JWT, half a
certificate, and the round trip). Nothing new is measured by running them — which is exactly
why they had drifted, and why the tests assert the sentence *and* the field name: the sentence
is what an operator reads and the field is what they grep for.

`VerifyError::code` had the same shape from the other side. `Missing` and `Stale` reach the
wire (the roster route answers `401 signature_missing` / `401 signature_stale`), so the two
arms that a client-visible code had never produced were `Malformed` and `BadSignature`. Both
are input-driven: a signature header that is not base64, and a genuine signature made by a key
other than the one the header names. The test drives the real handler twice and then takes the
host's own signature to a `200`, so the refusals cannot be about the room or the request.

**A restore work directory the filesystem cannot name (`commands/data.rs:638`).** `work` reads
an absent `.restore-work-<id>` as "no restore has started", so the arm between that and a real
error needs an OS failure other than `NotFound`. `ENAMETOOLONG` is one a *path* produces
without any injection: on macOS the limit is 1023 bytes, the work directory is 46 bytes below
the home, and the pending marker is 25, so a home of 985 bytes leaves the work directory as the
single path over the limit while everything around it still resolves. The test builds exactly
that (`nested_home`) and calls `begin_restore`; the error is `File name too long (os error 63)`.

It was falsified before it was kept: at 300 bytes the same test panics on `unwrap_err()` of an
`Ok` — the restore really succeeds — so the assertion is not "some error happened".

**Why the same trick does not reach the other three (`293`, `359`, `591`).** This is the
measurement this wave adds to `commands/data.rs`'s row, and it is negative on purpose. All four
lines look alike — `Err(error) => return Err(error.into())` after a `symlink_metadata` — but only
`work`'s is reachable that way. `collect` and `inventory` both resolve their path through
`relative(..)`, which calls `without_links`, and `without_links` `lstat`s *every component in
order*: at the component where the path crosses the limit it returns its own error, one frame
before the arm under discussion. `root_digest`'s caller (`finish_restore_with`) builds its path
from `work(home, ..)`, which is under the limit or the restore never started. So those three
need a *transient* failure of a path the filesystem just resolved — `EIO`, `ESTALE`, or the
directory disappearing between two reads — which is a race window (W4), not an input. The row
now says so instead of implying the whole family is one `ENAMETOOLONG` away.

**The login that arrives while the switch is off (`headless/mod.rs:451`).** The adopt arm has
two halves — `remote::enable()` when the switch is on, `remote::status()` when it is off — and
only the first had a launch. The new target is the existing switched-off test crossed with the
existing login-appears test: start signed out with the switch stored off, write `auth.json`
under the running host, and require that nothing is asked of the platform for the next three
seconds. Falsified the same way: with the switch left on, the identical test fails on precisely
that assertion (`["/client/v1/remote/auth/token", …]`), because the arm took `enable`. Then
`future remote enable` from another terminal starts serving from the same process, which is what
proves the adopted account was kept rather than merely reported.

**What that test cannot say.** The sentence this arm prints is
"Platform account signed in (…): starting the remote desktop for it." — and when the switch is
off it starts nothing (see observation 5 below). The test therefore does not assert the sentence;
it asserts the two effects that distinguish the arms (no token request now, a token request after
the switch returns). A message can lie about which line ran; the platform's request log cannot.

## Eight lines in three files, and a fourth test that was thrown away (wave 16)

The group this wave was handed was "one or two refusal/report arms per place" — `configure.rs`,
`mcp_client.rs`, `session_wait.rs`, `mcp_http.rs`, `mcp_servers.rs`, 30 lines between them.
By shape they are 21 statements and 9 closing tokens, and each line is now in exactly one
bucket: of the statements, **8 run under a test** and **7 became rows 20-23**; **6 are test-side**
(5 of them `configure.rs`'s assertion arguments, 1 in `mcp_client.rs`); and of the 9 closing
tokens, 2 are inside the new rows and the other 7 are the class. What is left of `configure.rs`
— 2 closing tokens and 5 test-side lines — is written down in two paragraphs below and in
§*A brace that executes and still reads zero*, which is the measurement behind the first two.

**`session_wait`'s two dead finishes were the real gap.** `finish_of` returns
`Interrupted` for a stream that closed with no `agent_end` and `Error` for a terminal event
carrying an error; the whole three-state vocabulary around them (`token()`'s `error`,
`detail()`'s `error`) existed for those two returns, and every existing test streamed an
`agent_end` with `{}` or a `state`, which is the `Answer`/`EmptyAnswer`/`Interrupted` path.
Two `MockAgent` runs closed it — the event list is a *replay*, so "the stream ends here" is
written by simply not appending a terminal event, which is what makes the arm reachable
without a seam.

**`mcp_client`'s refusal and `mcp_servers`'s header pair were one refusal each.** The first is
the transport mix-up a user actually makes (`--url` entry, stdio starter); the second is a
`--header ': value'` pair, which is the *second* refusal in that loop — the no-colon one
already had a test, so the new row asserts the message *including* the offending pair, which
is the only way to tell the two arms apart from outside.

**`mcp_http`'s "acknowledged without answering" is a message nothing can print.** It reads
like the right thing to say when a server answers `202` to a request, and that is exactly why
it was worth checking rather than waiving on sight: `exchange` returns `Ok(None)` from the
notification branch alone, and `request` always passes an id, so the arm is dead — while a
`202` to a request really leaves through `read_json_answer`'s "sent an unreadable frame"
one frame later. Row 22 records both halves, because the interesting finding is that the
sentence an operator would want is unreachable *and* something else is what they get.

**`mcp_client`'s `impl Rpc for Session` is half live** (row 21), the same shape one level
down: the trait exists so stdio and HTTP share one handshake, the HTTP side goes through
`Rpc::notify`, and the stdio side calls the inherent method on a concrete `Session`, where
the trait's method can never win. One line (`Rpc::notify(self, …)` in `Session::initialize`,
as its twin already writes) would make it live; that is a product edit this lane does not
make for a counter, so it is written down as the falsifier instead.

## Eight lines in one file, and twelve that were never going to run (wave 17)

The group was `commands/session_journal.rs`'s eight lines and `commands/doctor.rs`'s twelve.
The first eight closed with four tests. The second twelve did not close, and the reason is the
substance of this wave: every one of them had already been explained in this file, in full
prose, under a heading that claims *reachable* — and the prose said otherwise on every line.

**The three `--json` arms were misfiled as W2.** `journal --json`, `journal --reclaim --json`
and the applied sweep's final slice all end in
`serde_json::to_string_pretty(..).map_err(|e| e.to_string())?`, and the old row read that as a
*defensive* arm: "serialising this module's own structs cannot fail". That is true and it was
the wrong sentence, because the arm is not a failure path — it is the success path of a flag.
`Value` came from the Agent, and the `?` is reached by *every* `--json` run that succeeds.
Nothing had ever passed `--json` to this module, so the arm had never run at all. Three tests,
one flag each. The general lesson, which is what makes it worth writing down: **"this cannot
fail" is a property of the line; "this never ran" is a property of the input** — and a W2
waiver for the first is not evidence for the second.

**The cap had a number wrong and a class wrong.** The old row said the `MAX_SLICES` refusal
(350-353) needed "a journal of 64+ slices". The constant is **256**
(`session_journal.rs:345`), so the row named an input that would still have read `DA:0` at
64. And what the state actually needs is not slices of journal at all: the cap fires on a
server that answers `hasMore: true` for ever, which a `MockAgent` supplies in one line and
256 local round trips — 0.3 s for the whole test, no sleep, no seam. The same run then also
closed 367, which had been filed as a **closing token**: it is the `}` of `if report["hasMore"]
…`, llvm-cov gives it a counter, and it was dark for the same reason the body was — no run had
ever left `hasMore` true. So this wave closes one line this file treated as a closing token
(a class it does not promise to cover) and four more that it described with an input that could
not have reached them.

**`doctor.rs`'s twelve are a bookkeeping gap, not a measurement.** They were in the
*Not waived — reachable* table, whose preamble says "each names the input that would make the
line run; none of them is claimed as unreachable" — while its own cell for `doctor.rs` named
`W1` and `W2`, cited `cfg!(target_os = "linux")` for 189, and said the `Err` arm "has no macOS
producer". Every sentence there is a waiver argument. Moving them to row 24 changed no
measurement and no count of lines; it changed which bucket twelve lines sit in, and it took
the work-item table from ten rows to eight. The *Not waived* heading is now true of everything
under it.

**A flake in the lane's own relay pass, recorded rather than fixed.** The nats leg failed once
on its first instrumented run (`expect_delivery`'s 5 s deadline, 3/3 green uninstrumented) —
see §*How this lane is measured*. It is a genuine wall-clock dependency in a test this lane
does not own, and raising the deadline would have hidden it rather than answered it.

## The `future-host/test-support` decision — taken, in this wave

Wave 10 left this open and framed it as a lane decision. It is settled:

1. **The feature was already on.** `cli`'s `[dev-dependencies]` has carried
   `future-host = { features = ["test-support"] }` since `a5f91752b` (the host extraction),
   and this crate already consumed it (`test_support::configure_entry_fixture`,
   `test_support::agent::mock_agent`). Using `remote_peer::testing` adds no dependency, no
   feature, no `pub` and no seam: the product source is untouched, which is why it is not
   "changing the product for a test". The whole diff is test code.
2. **It works, and it was worth 49 lines** in `remote_peers.rs` alone — `add`'s claim and
   handshake cannot be faked, and a mocked platform answers only the HTTP half. In wave 12 it
   was worth 5 more `DA:0` lines off the count (`add --json`'s document and the
   running-Desktop sentence — six lines of code, one of which is a closing token that stays 0),
   reached from two **integration** targets that share a copy of the fixture in
   `cli/tests/support/mod.rs`.
3. **Three properties of the fixture cost real time and are now recorded** where a reader
   will hit them (`cli/src/commands/remote_peers/tests.rs`, above `Served`, and
   `cli/tests/support/mod.rs`):
   * `testing::fixture` **claims** the bridge for a device; a second claim against the same
     bridge answers `peer_mismatch`. `add` *is* the claim, so the fixture has to be rebuilt
     one step earlier (`start_host` without `claim`).
   * **One bridge per process.** `add` shuts the peer runtime down before it returns (it is
     a one-shot command), and a second `start_host` in the same process then fails. That is
     why the `--json` branch and the running-Desktop sentence live in two integration
     targets of their own: one pairing per binary, three binaries for three reports. (An
     integration target satisfies this *without* a child process — it links the crate's own
     `dispatch`, and the lib it calls is the same instrumented one, so the counters land in
     the same report.)
   * **The runtime the bridge spawns on must outlive the test that installed it.**
     `future_host::runtime::set` is a `OnceLock`, so a test-scoped handle stays installed and
     goes dead with the test. Measured: with a test-scoped handle, a full lib run failed
     three `headless::tests` CLI-discovery probes with "discovery timed out"; with a leaked
     process-lifetime runtime the same run passes 1532/1532. Both fixtures install the latter
     and say so.

## Not waived — reachable, and how

These are work items. Each names the input that would make the line run; none of them is
claimed as unreachable. `commands/remote.rs` is **not** in this table any more: its 31
`DA:0` lines are 14 registered rows, 2 closing tokens and 15 test-side lines, all accounted
above. Neither is `commands/remote_peers.rs`: wave 14 registered its last four statements
(rows 17-18), and its 20 lines now divide into 11 closing tokens, 5 registered statements in
row 16 and 4 in rows 17-18 — every one of them named above. Wave 17 took two more files out:
`commands/session_journal.rs` closed all 8 of its lines with tests, and `commands/doctor.rs`
moved to row 24 — the second is the bookkeeping gap this lane had left in its own table, where
twelve lines were explained in full prose under a heading that says *reachable* while every
sentence in them said otherwise. Wave 18 finished that cleanup (**`commands/configure.rs` →
row 25, `commands/session_transcript.rs` → row 26**) and closed two files outright:
`dns/mod.rs` reads 0 with a second process, and `headless/mod.rs:128` turned out to be
reachable after all — a data root whose `logs` path is a regular file is the read-only install
the comment describes, and one subprocess takes the arm.

| area | `DA:0` | the input that would take it |
|---|---:|---|
| `headless/mod.rs` | 16 | three groups, after the `NeedsAccount` notice (8 lines, below) and the login-while-off arm (451, **closed in wave 15**) are out of this table. (a) 523 (`Stopped` with the switch on and something to serve), 857-859 (`stop`'s runtime build failing — W2), and 951-953 plus 1183, which are two test-side arms: the closure body a "startup was dropped" test must never poll, and a fixture-discovery `panic!` (covered until wave 13; an upstream commit re-shaped the fixture that used to take it, so it is uncovered again and belongs to that commit's owner). Two closing tokens (`494-495`) belong to the decision block rather than here. **Wave 14 closed 302/306 and 656-658; wave 15 closed 451; wave 18 closed 128** — see *Two launch arms that had never run*, *The login that arrives while the switch is off* and *The log the launch did without*. |
| `test_server.rs` | 14 | **another lane's** (upstream `9fdabcb03`/`71f93f804`): the mock listener's fd-pressure report and its platform gates — diagnostic arms a passing run cannot execute. Listed so this lane's total is fully accounted for; it is not a work item here. |
| `commands/data.rs` | 19 | **3 statements** are the `Err(error) => return Err(error.into())` arms of `symlink_metadata` in `root_digest`/`collect`/`inventory` (293, 359, 591), plus **16 closing tokens**. Wave 15 closed the fourth of that family (`work`, 638) with a long home *and* measured why the same trick does not reach these three — see *A restore work directory the filesystem cannot name* below: `relative`/`without_links` refuses the identical path one frame earlier, so the arm behind them needs a *transient* OS error (`EIO`, `ESTALE`), not a long one. Permission denial does not reach them either, and that was measured in wave 12, not assumed. |
| `relay/cli.rs` | 15 | registered above (rows 1-5): process lifetime, W3, W1 |
| `relay/jwt.rs` | 5 | registered above (row 19), `Role::as_str`: a dead accessor, not a work item |
| `relay/config.rs`, `relay/sign.rs` | 0 + 0 | at metric A's floor since wave 15 (both were work items with no row: a validation refusal never run and two error codes never asked for) |
| `commands/session.rs`, `models.rs` | 1 + 0 | both are now at metric A's floor (`session.rs` has one closing brace left) — no work item remains in either |
| `browser/*`, `headless/agent.rs` | 14 + 14 | one refusal/report arm each. `headless/agent.rs`'s 14 are named in the `supervise` section below. Wave 16 took the three `mcp_*` files out of this row — see the paragraph below and rows 20-23 — and wave 18 took `commands/configure.rs` and `commands/session_transcript.rs` out into rows 25-26. |

Wave 16 finishes the group that shared that row. `commands/session_wait.rs` (1), the three
`mcp_*` files (5 + 5 + 4) and `commands/configure.rs` (7) now divide exactly, with nothing
left as a work item: 4 registered statements and 1 registered closing token plus 4 covered
lines in `session_wait.rs`; 2 registered statements, 1 registered closing token, 1 covered
line and 1 test-side line in `mcp_client.rs`; 4 registered statements and 1 closing token in
`mcp_http.rs`; 1 registered statement, 1 covered statement and 3 closing tokens in
`mcp_servers.rs`; and in `configure.rs` **2 closing tokens** (660, 804 — the braces of the two
numeric prompts, whose fall-through input an existing test already supplies; §*A brace that
executes and still reads zero* is the measurement) and **5 test-side lines** (1068-1072, an
assertion's message arguments). Row 25 is where that sentence now lives as a row.

### The log the launch did without (`headless/mod.rs:128`, wave 18)

`start_logging` is called from the entry point and its failure is *reported*, not returned:
"a read-only install or a full disk must not stop a headless host: the terminal still reports
what happens, and the log is a convenience, not a prerequisite" (the comment above it). No
test on this lane had ever made it fail, so the sentence was a claim about intent.

The input is a data root whose `<home>/app/logs` is a **regular file**: `start_logging` calls
`create_dir_all` on that path, which answers `EEXIST`/`ENOTDIR`, and the entry reports
`host log unavailable: …` and carries on to the next startup line. It is a clobbered data
directory rather than a permission trick, so it is the same fixture on macOS, Linux and
Windows — which matters, because the alternative reading of the line (a read-only install)
needs a `chmod` and would be W1 platform besides.

`a_host_whose_log_cannot_be_opened_reports_it_and_still_starts` (`cli/tests/headless_cli.rs`)
asserts both halves: the sentence is printed, and the launch reaches the line *after* it
("startup progress is logged to …"). Falsified twice before it was kept — with the `report`
deleted the first assertion fails, and with the arm turned into `return Err(..)` the second
one does. The first attempt at this fixture made `<home>/app` itself the file instead of
`logs`, and the launch stopped one call earlier with `Create Desktop directory: File exists`,
which is what the instance lock needs; that attempt reached nothing and is why the fixture
clobbers the child path rather than the root.

`browser/*` keeps its 14 because they are another lane's diagnostic arms (the sitemap and
Chromium-manager report paths), and `headless/agent.rs`'s 14 stay named in `supervise` below.

### A product decision, not a waiver: `headless/mod.rs:488-495`

> **Settled in wave 20 — the answer is "neither arm nor test", and these eight lines are now
> row 27.** They sit at `headless/mod.rs:555-562` on the 2026-12 base (the surrounding comment,
> 542-554, is what the heading's old line range named). Wave 20 re-measured the producer chain
> instead of repeating the question: `AccountAuthorization` needs a **start attempt** on a run
> with no account (`host/src/future_platform.rs:144` → `start_failure`,
> `packages/remote-server/src/supervisor/start.rs:1151`); every start this loop makes is gated on
> an account or a relay, which sets `serving` and turns the same phase into `Stop`; the loop's
> `status` is **its own** supervisor's in-memory projection (`host/src/remote/supervisor/status.rs`,
> no phase persisted), so a window Desktop's `Failed(AccountAuthorization)` never arrives here;
> and both CLI commands that could drive a signed-out start refuse in their own terminal
> (`future remote enable`, `future remote devices add`). The *window*'s switch-while-signed-out
> is the only producer, and it is in another process — which is why row 27 records the decision
> rather than a W2 "the input cannot exist". The text below is kept as the record of the
> question; row 27 is the measured answer, including the falsifier that would overturn it.

Eight lines that are **neither registered as unreachable nor written off as a work item**,
because they are only unreachable while a product decision stands as it does:

```rust
PhaseAction::NeedsAccount => {            // Failed(AccountAuthorization) && !serving
    if !said_signed_out { ... "The remote desktop needs a FutureOS account" ... }
}
```

1. **What reaches the phase.** `phase_action` answers `NeedsAccount` for
   `RemotePhase::Failed(AccountAuthorization)` on a run with no account and no relay — the
   comment above the match calls this "this run's ordinary signed-out state (the remote
   desktop was switched on by `future remote enable` while nothing could serve it)".
2. **Why a CLI process cannot produce it.** Every CLI path that could put a remote desktop
   into that phase requires an account first:
   * `future remote enable` refuses before the host is asked — `remote.rs:1511`,
     `if on && !signed_in() { return Err(login_advice()) }`, pinned by
     `enable_without_a_login_points_at_auth_login_and_stores_nothing`;
   * `future remote devices add` cannot claim an invitation without an account
     (`describe_pairing_error`'s `NotSignedIn` arm);
   * the headless entry only calls `remote::enable()` when an account or a relay exists
     (388-396), and when a pinned account disappears mid-run `account_action` answers
     `Close`, which exits the entry with its own sentence (433-437) rather than looping on
     this one.
   * `docs/guide/desktop-host.md` states the same model, in the paragraph that begins
     **Signing in comes first** (line 268): "a switch that is on but unsigned-in serves
     nobody" — which is *why* `enable` refuses.
3. **What does produce it.** A **window** Desktop, which can switch the remote desktop on
   while signed out and then sits on `Failed(AccountAuthorization)`. **Corrected in wave 20:**
   that phase never arrives at this loop — its `status` is its own process's
   `project_status` over in-memory runtimes (`packages/remote-server/src/supervisor/status.rs:235-246`),
   and no phase is persisted, so the window's read is not this loop's read. The wave-18
   statement ("its status is the one this loop prints") was a claim about
   `future remote status`, which asks the Desktop over the control channel.
4. **The decision, and who settles it.** Two of these three statements must be wrong, and
   which one is a product question this lane does not get to answer:
   * if the comment at 476-479 is the intended model, `future remote enable` should *not*
     refuse when signed out (the switch would then be storable without an account), this arm
     becomes reachable, and it must get a test;
   * if the refusal is the model (what `desktop-host.md` documents, and what
     `enable_without_a_login_points_at_auth_login_and_stores_nothing` pins), the arm is dead
     and the notice should be deleted rather than covered.

   **Who to confirm with**: whoever owns the remote control channel's signed-out contract —
   concretely the author of `future remote enable`'s refusal and of the window's Remote page
   (`desktop/src/features/remote/`), which is the only producer. There is no `CODEOWNERS`
   entry for this; the confirmation route is to state the conflict in the next remote or
   headless PR (and against the **Signing in comes first** paragraph of
   `docs/guide/desktop-host.md`, which is the document that would have to change) rather than
   to register a
   waiver here that presumes the answer. Recorded as a decision so it cannot quietly become
   a W2 row: a W2 row would claim "the input does not exist", and what is measured is
   narrower — "no CLI input exists *today*".

For the arithmetic: on wave 18's base these 8 lines were neither in the 94 registered nor in
the 127 work items — a third category (**94 registered + 8 decision-pending + 127 work items =
229**), two of them (`494`, `495`) closing tokens. **Wave 20 closed that category**: the eight
lines are now the registered **row 27**, on a base where the lane's own total is 453 `DA:0`, so
the 229 is a historical count and the 94/127 split does not describe the current tree.

### `supervise` — the wave-3 plan, executed in wave 10

The three children live in `headless::agent::block_fixtures` and every arm they drive is a
**real** transition, not a setter:

* `startable` — a free lock and no answer. Two rounds open the grace window
  (`UNSEEN_TOLERANCE`, the product's 3 s), the third `repair`s into a real embedded Agent;
  the assertions are `owns_agent()` and `Phase::Ready`, i.e. an Agent that serves.
* `waiting` — another process holds the lock. The wait is recorded once and not restarted
  per round; a wait past `WAIT_NOTICE_AFTER` prints why; a wait past `WAIT_FOR_OWNER` is
  refused by name. The two long arms **age the recorded start** instead of sleeping 30 s and
  180 s — the probe still runs for real against a lock this process holds, and the aged
  `Instant` is the same state a long wait produces.
* `blocked` — an explicit, unreachable endpoint is returned to the caller as the probe
  described it, and no Agent is started behind it.

What is left in the file (14 lines): `check_running`'s `Failed`-and-restart arm (43), the
*owned*-Agent `Busy`/`Unresponsive` repair (79-84, needs an Agent this host owns to stop
answering), restart-budget exhaustion (124, needs several real restarts to burn the budget),
the two `recovery_requires_restart` arms (146, 151), and the fixture's own 120 s timeout
handler (394-395, 399) which is unreachable while the children pass.

### The relay expiry test's one wall-clock assumption

`room_ttl_seconds: 1` and a 1.1 s sleep are the only wall clock this file depends on, and
they are on the correct side of it rather than racing it: `expires_at = t + 1` for the whole
second `t` the registration lands in, the refusal fires at `now >= expires_at`, and `now()`
is whole seconds — so `floor(t + 1.1) >= t + 1` for **every** `t`. The sleep is a lower bound
(tokio never returns early), so a loaded host widens the margin; nothing retries or polls,
so there is no window in which a slower run flips the result. What would make it a flake is
a clock that could return early or a fractional `now()` — neither is in this code.

## Four product observations made while writing these tests

None is a coverage matter, and none was fixed here (no product semantics were changed in
this lane):

1. `remote peers remove --json` prints the JSON document **and then** the sentence "… is no
   longer paired with this machine" on the Desktop-removed path, while every other `--json`
   path returns after the document. A script that parses `stdout` as one JSON document
   breaks on that branch. The test reads the first document with
   `serde_json::Deserializer::into_iter()` and says why.
2. `serve` installs no shutdown signal, so the relay cannot be stopped except by a signal
   whose handler does not exist. That is what makes registered rows 2 and 3 unmeasurable, and
   it is worth a decision independent of coverage.
3. `prompt`'s module doc says "a redirected stdin still reads a line, which keeps `printf 'y\n'
   | future …` scripts working" — but the only caller refuses a redirected stdin before it
   calls `ask_yes_no` (`remote::ask`), and a test pins that refusal. One of the two sentences
   is wrong; the refusal is the deliberate one (rows 8 and 9 are waivers because of it), so
   the module doc is the statement to fix.
4. `remote peers add` tells the reader "The pairing is stored, but the connection did not
   come up: …" (wave 12, row 16) — a state the client runtime cannot produce, because a
   failed first connect is an `Err` and the command reports it as a failure with a `PA0xx`
   sentence. The two contracts disagree about what "paired but not reachable" *is*: a stored
   pairing with a warning, or a failed command. Whoever owns `packages/remote-client` should
   pick one; the coverage row follows from the answer, and the arm is the only place the
   first contract is written down.
5. `headless`'s adopt arm prints "Platform account signed in (…): starting the remote desktop
   for it." on **both** halves of its own decision — and the switch-off half starts nothing
   (it re-reads `remote::status()`). An operator who turns the switch off, then signs in from
   another terminal, is told the remote desktop is starting when it is not, and the next line
   they see is `Remote desktop is off (the switch is off)`. The sentence is the one place the
   contract is written down: either it should say "…: the switch is off, so nothing started"
   on that branch, or the branch itself is wrong. Wave 15's test asserts the *effects* (no
   token request while the switch is off, one afterwards) rather than the sentence, so fixing
   the wording does not invalidate the measurement.

## What this file cannot claim

- **Not per-line 100 %.** 229 lines read 0. The lane's compliance statement is the one
  `docs/testing/coverage-waivers-2026-11/README.md` makes for the web lane: no silent gap
  (94 registered + 8 decision-pending + 127 work items = 229, of which 71 are closing
  tokens), no stale row (all 94 registered lines re-read against `cli-lcov-18.info` by
  `waiver_check.py`, `checked=94 stale=0`), no product change made for coverage (no seam, no
  `pub`, no signature — the `test-support` decision is a dev-dependency this crate already
  had, and its whole diff is test code: the five integration targets added in waves 12, 14
  and 18, one more test inside the existing `headless_cli.rs` in wave 15, one more in wave 18,
  five unit tests inside the lib in wave 15, three tests plus one case inside an existing test
  in wave 16, and four unit tests inside `commands/session_journal.rs` in wave 17).
- **No stale exemptions.** If a later wave covers a registered line, the row is wrong rather
  than old and must be deleted, not reworded: `classify.py` prints the registered lines'
  current counts on every run, so the check is one command.
- **Two of this lane's own claims were falsified before they were kept**, and the file says
  so rather than hiding the retries: the long-wait notice is asserted on the child's stderr
  only because swapping the expected string for a sentinel makes the test fail, and two
  permission-based data tests were **written, run, and deleted** once they proved to reach
  `entry?` instead of the `lstat` arms they were meant for. In wave 11, the first version
  of the `add` test drove **two** pairings in one process and failed with
  `remote_client_stopped`; the cause was not the command but the fixture's one-bridge rule,
  and the test is now one pairing with that rule written down where it bit. Wave 15's two new
  arms were falsified the same way before they were kept: the long-home restore test panics on
  an `Ok` at 300 bytes, and the switch-off login test fails on its own no-token assertion when
  the switch is left on. Wave 17 repeated the exercise four times: each of its `--json`
  branches and the slice cap were deleted in turn, and each deletion turned exactly one test
  red — the third of those four took *two* attempts, because the first version of the slice
  test passed with its branch deleted (the mock answered the plan and the slice with the same
  payload, so the plan's document satisfied every assertion on the slice's), which is what
  the response *sequence* in the kept test exists to prevent.
- **Wave 13's own first attempt broke a neighbouring test, and the fix is in the test, not in
  the report**: the new `remove` test reached `install_runtime()` before any test had
  installed a *process-lifetime* handle, so `future_host::runtime::set`'s `OnceLock` took the
  test-scoped one and `add_says_which_machine_it_paired_and_who_connects_it` then failed with
  `host shows an invitation`. The instrumented run that caught it is `run13.log` from the
  first attempt (1 failed of 1543); the test now installs the durable handle first, the same
  way `Served::start` does, and three consecutive module runs plus two full instrumented runs
  are green. This is the second time this lane has paid for that `OnceLock` (see the
  `test-support` section) — the rule is written where the next test will read it.
- **Wave 12 falsified this file's own plan for `commands/remote.rs`**, which is why its row
  moved out of *Not waived*: the eleven lines left there were each traced to the invariant
  that confines them (rows 10-15) instead of to a scenario, and the scenario the wave-10 text
  predicted — a live session through the `remote_peer::testing` bridge — cannot reach any of
  them. Writing five rows for one file and *not* writing tests for them is the honest version
  of that finding; a test would have needed a seam (a second `Book::load`, an `await` between
  two reads, a `platform_api_key` hook) and the rule for this lane is no seam.
- **The gate flake has a record of its own**, because it decides the gate and none of this
  lane's numbers: [`cli-safari-gate-flake.md`](cli-safari-gate-flake.md) carries the red
  runs — including one **plain** full `--lib` run of this wave that failed both launch tests
  together (1541/2, 141 s) and the three identical runs after it that were green —, the five
  loaded rounds that did **not** reproduce them, the arms of `safari_start` that each were
  forced (platform gate: refused in 0.04 s; `ulimit -n 64`: still green; the poll window: a
  different message by construction), and the one thing still missing — a red run *with* the
  new `started.is_finished()` diagnosis captured to a file, which is what will name whether
  the spawn, an external listener on the port, or the host's scheduler is what beat the
  bound. The reproduction is therefore open, not "fixed by a retry".

## cli lane round 4 (`test/cov2-cli4`, 2026-12-11): production-only re-anchor and A-class closure

This section **appends**, rather than rewrites, the wave-20 record. The wave-20 **451 / 60 361** was the old all-line reading: test bodies were in both the numerator and the denominator. The authority for this round is `docs/testing/coverage-metric.md` and `scripts/coverage/line-classes.py`; only the default suite feeds the metric, and an ignored run is auxiliary evidence.

The old lcov is archived as `coverage/2026-12/cli4/old-final2.info`. Its source was `d7325ab49`; `git diff --quiet d7325ab49 533a16c9f -- cli/src` succeeds, so classifying it against this round's base is an exact re-read, not a line-number guess. The new baseline (`base.info`) independently reproduced all 451 old `DA:0` rows at `533a16c9f`. The final default report (`default.info`) was measured on **`62b958d99`**, this round's test-only commit.

| reading | production `DA:0` | production executable | production coverage | test-only executable (excluded) | test-only `DA:0` (excluded) | all-line `DA:0`, old shape |
|---|---:|---:|---:|---:|---:|---:|
| old `final2.info`, reclassified / new base | 376 | 25 676 | 98.5348 % | 34 685 | 75 | **451** |
| **final `default.info`** | **233** | **25 676** | **99.0925 %** | **35 138** | **78** | 311 |

The production denominator did not move because the whole code diff is tests. The 453 additional test-only executable rows are the new inline tests; three failure-only diagnostic rows join the excluded test-only misses. **Final production misses divide exactly into 223 C-class rows + 10 ignored-only OPEN rows. There is no A-class or undecided residue.** Against the same base, this round closed **143** production rows and opened **0**.

### Recompute the two readings

Run from the measured tree, `/Users/geilige/future-os/.worktrees/cov2-cli4`; in particular, `--repo` is this tree, not the main checkout. `measure-final.sh` checks for at least 10 GiB free, removes stale instrumented artifacts and profraws, then runs the complete package with no ignored tests:

```bash
cd /Users/geilige/future-os/.worktrees/cov2-cli4
export PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH
export CARGO_HOME=/Users/geilige/.cargo
export HOME=$PWD/target/test-home-cli4
ulimit -n 8192
bash coverage/2026-12/cli4/measure-final.sh
python3 scripts/coverage/line-classes.py \
  --default coverage/2026-12/cli4/default.info \
  --filter cli/src --repo "$PWD" \
  --json coverage/2026-12/cli4/metric.json --per-file

# Auxiliary only: two real NATS cases; never union this into the metric.
FUTURE_RELAY_NATS_SERVER="$(command -v nats-server)" \
  cargo llvm-cov -p future-cli --test relay_nats_auth --no-report -- --include-ignored
cargo llvm-cov report -p future-cli --lcov \
  --output-path coverage/2026-12/cli4/ignored-final.info
python3 scripts/coverage/line-classes.py \
  --default coverage/2026-12/cli4/default.info \
  --with-ignored coverage/2026-12/cli4/ignored-final.info \
  --filter cli/src --repo "$PWD" \
  --json coverage/2026-12/cli4/metric-with-ignored.json
```

The final default run was green in **300 s**, all 15 targets (1,694 lib tests included), with **203** profraw files. The ignored run passed **2/2** in 3.97 s. No custom child-profile prefix was necessary: cargo-llvm-cov's inherited `LLVM_PROFILE_FILE` already collects the real `future` children. The new real-host storage-mode test and the process-level dispatch records are positive evidence of that; no contract test was rewritten as an in-process substitute. `base.log`, `default.log`, `ignored-final.log`, both lcov pairs, the JSON class maps and `set-diff.txt` are all under `coverage/2026-12/cli4/`.

### Set diff against the old 451

The 451 decomposes exactly as **376 production + 75 test-only**. These 75 test-only misses leave the denominator (the complete test-only denominator is 34 685 on the old/base report):

| file | old `DA:0` rows now classified test-only |
|---|---|
| `cli/src/axi.rs` | 406, 462 |
| `cli/src/browser/chromium/cdp_transport.rs` | 257 |
| `cli/src/browser/chromium/chromium_manager.rs` | 244, 248, 251-252, 255 |
| `cli/src/browser/chromium/socket_http.rs` | 244 |
| `cli/src/browser/discovery.rs` | 180 |
| `cli/src/browser/safari/safari_manager.rs` | 460, 465-469, 636, 1121-1122, 1128, 1143 |
| `cli/src/commands/auth.rs` | 879, 885, 898 |
| `cli/src/commands/configure.rs` | 1084-1088, 1870, 1931 |
| `cli/src/commands/data.rs` | 1513, 1521, 1529, 1535-1537 |
| `cli/src/commands/fusion.rs` | 205, 207, 254, 324 |
| `cli/src/commands/home.rs` | 248, 369 |
| `cli/src/commands/mcp_client.rs` | 1195 |
| `cli/src/commands/remote.rs` | 3908, 3950, 3955, 4064, 4073, 4115-4116, 5261-5262, 5267, 5333, 5344, 5349, 5837-5838 |
| `cli/src/commands/run.rs` | 975, 980 |
| `cli/src/commands/task.rs` | 1999, 2109 |
| `cli/src/headless/agent.rs` | 401-402, 406, 671 |
| `cli/src/headless/mod.rs` | 1023, 1081, 1131-1133, 1363 |
| `cli/src/test_env.rs` | 485 |
| `cli/src/utils/files.rs` | 161 |

The other rule-driven difference is **10 production rows reached only by the ignored NATS run**. They stay `DA:0` and OPEN in the main metric:

| file:line | mechanism | positive control (auxiliary, not merged) |
|---|---|---|
| `cli/src/relay/room.rs:469` | `authorize_refresh`'s wrong public-key/refresh-hash refusal is reached by the real client credential renewal, not by the default in-process roster cases. | `relay_credentials_are_accepted_and_scoped_by_the_broker` |
| `cli/src/relay/server.rs:392-400` | the successful `Role::Client` refresh answer (issue a user JWT and return the credential document) is reached by the real restarted relay. | `a_restarted_relay_reissues_from_the_persisted_registry` |

`set-diff.json` and `summarize.py` assert the arithmetic and these set relations: 451 = 376 + 75, closed = 143, opened = 0, ignored-only = 10 and is a subset of the final 233.

### The 143 rows closed by this round

Every row below is nonzero in `default.info` and zero in `base.info`. Tests named here assert the behaviour and print the actual output/error on failure.

| file:line | default-suite positive control |
|---|---|
| `cli/src/axi.rs:206-208` | `list_rejects_an_extra_argument_and_prints_the_document_on_request` now checks `mcp list --format toon`, including `toon_scalar`. |
| `cli/src/browser/chromium/cdp_connection.rs:229` | existing `concurrent_send_and_disconnect_never_orphans_requests` re-entered the close-during-send arm in this run; no new product or test seam. |
| `cli/src/commands/auth.rs:167-168` | `a_retryable_poll_status_keeps_the_same_device_authorization_alive`: 503, then a grant; the saved key must be the post-retry one. |
| `cli/src/commands/auth.rs:270-274` | `status_logged_in` now parses the JSON document and checks `loggedIn`, platform, API and camelCase `authFile`. |
| `cli/src/commands/data.rs:122` | `every_documented_form_runs_through_the_dispatcher` adds an extra restore operand and requires the usage refusal without changing the home. |
| `cli/src/commands/desktop.rs:146` | `a_long_list_is_summarised_without_losing_the_stored_members`: nine hidden models produce the summary, while a single-key read returns all nine. |
| `cli/src/commands/doctor.rs:136` | `storage_damage_is_an_issue_that_names_every_counter` now parses `--json` and requires `Sessions.status == "issue"` and a nonzero issue count. |
| `cli/src/commands/home.rs:93,102-106,130,144` | `the_view_handles_a_timestamp_less_session_and_an_unscheduled_task`: no `updatedAtMs`, a disabled-only store, an enabled manual task, and the auto endpoint. |
| `cli/src/commands/logs.rs:68` | `status_marks_a_log_that_exists_as_present` creates the CLI log and checks its row and path. |
| `cli/src/commands/mcp_servers.rs:73-74,91-94` | `a_sandbox_mutation_crosses_the_authenticated_broker_boundary` and `a_managed_launch_reports_the_brokers_probe_refusal` implement one authenticated TCP exchange each and inspect the mutation/refusal. |
| `cli/src/commands/mcp_servers.rs:535-536,587-595,597-601` | the extended `list_rejects_an_extra_argument_and_prints_the_document_on_request` checks list help and both TOON rows. |
| `cli/src/commands/mcp_servers.rs:620` | `terminal_lists_sandbox_registrations_but_does_not_launch_them` now checks the text row's `[sandbox required]`. |
| `cli/src/commands/mcp_servers.rs:1000` | `call_writes_a_short_result_to_out_and_says_where_it_went` adds `--json`; stdout remains one JSON document and the path note goes to stderr. |
| `cli/src/commands/model_settings.rs:402-405,409-412,416-418` | `provider_removal_distinguishes_an_unknown_id_a_refusal_and_a_success`: no delete for an unknown id, the Agent's refusal, then exactly one successful delete. |
| `cli/src/commands/model_settings.rs:444,739,749` | `model_defaults_and_numeric_refusals_are_explicit`: text-only/default reasoning, zero context window and negative price. |
| `cli/src/commands/models.rs:137-142` | `provider_model_and_probe_are_dispatched_from_the_models_group` drives all four subcommand returns through `models()`. |
| `cli/src/commands/run.rs:319-320,381` | `parse_image_attachments` checks the missing `--image` value; `an_empty_prompt_builder_has_no_work_to_send` checks empty input and no output. |
| `cli/src/commands/session.rs:214-218,270,1598-1599` | `list_rejects_a_positional_and_renders_an_empty_toon_result`: usage before an Agent call, `sessions[0]`, and group help. |
| `cli/src/commands/session_control.rs:217,235-239` | `recover_reports_a_clean_journal_and_can_return_json` checks the non-degraded sentence and the JSON document. |
| `cli/src/commands/session_journal.rs:331-335,339-342,346-349,353-356,360-363,367-370,374-377,381-384,388-391` | `a_dry_run_names_every_kind_of_work_the_plan_found` supplies all nine nonzero plan categories and asserts every formatted line. |
| `cli/src/commands/task.rs:116` | `missing_value_detection_does_not_reject_equals_values` covers `--session=abc`, a positional, and both missing-value shapes. |
| `cli/src/commands/task.rs:605-606,613-617` | `list_flags_are_declared_and_toon_is_data_only` now checks list help and an extra positional's exit-2 refusal. |
| `cli/src/commands/task.rs:660,662,810` | `remove_keeps_the_runs`, `edit_enable_and_disable_round_trip`, and `add_stores_a_command_action_and_show_reports_it` check `deleted`, `off`, and `(host default)` respectively. |
| `cli/src/commands/task.rs:1392-1395,1404,1408,1423` | `edit_switches_between_a_command_and_a_prompt` now rejects two actions, an empty command and a prompt-only timeout, then accepts a command with no timeout. |
| `cli/src/commands/task.rs:1778,1781` | `run_wait_reports_the_finished_run` stores and prints a finish reason and note. |
| `cli/src/commands/workspace.rs:47` | `archived_workspaces_leave_the_default_list` restores through `workspace(Some("restore"))` and checks the active shelf. |
| `cli/src/headless/mod.rs:158` | `a_storage_mode_flag_is_applied_and_recorded_by_the_running_host` starts the real binary with `--storage-mode nfs`, reads `storage-mode = nfs`, then stops it with SIGINT. |

### Final C-class terminal states (223 rows)

Each row names the actual mechanism, every current `file:line`, and a positive control. Closing-token rows are not guessed from their text alone: where a test exercises the construct, the test is named; the others sit beside covered success/refusal arms in the same report. `metric.json` is the machine-readable line list.

| file:line | C mechanism | positive control |
|---|---|---|
| `cli/src/axi.rs:228,236` | `current_exe()`'s OS refusal and `user_home()` finding neither `HOME` nor a passwd entry; the ordinary macOS process supplies both. | `tilde_shortens_the_home_prefix_only`; `no_args_prints_the_home_view`. |
| `cli/src/browser/safari/safari_manager.rs:287` | the `#[cfg(not(test))]` deadline expression is not the test build's polling expression. | `start_stops_polling_when_the_test_closes_its_window` drives the test-cfg window. |
| `cli/src/browser/safari/safari_manager.rs:357` | the outer `tokio::time::timeout` elapsed arm needs the HTTP future to outlive its wall-clock budget. | `status_times_out_when_the_peer_never_answers`; `status_reports_a_non_timeout_transport_error`. |
| `cli/src/commands/archive.rs:164,255` | span-end attribution on the multiline JSON `?` and the restore/update guard's closing brace. | `json_reports_the_record_and_the_shelf_it_landed_on`; `archiving_and_restoring_a_workspace_flips_the_marker`. |
| `cli/src/commands/auth.rs:183-185,187,454-460` | post-header `response.json()` retry classification and its terminal neighbour. A retry needs reqwest to classify that read as connect/timeout/request/body/redirect. A deliberate truncated 400 body produced **terminal decode**, not a retryable body error; the remaining classes require transport/OS failure injection after headers. | `transient_poll_errors_retry_until_authorized`; `login_poll_failure_arms`; `a_retryable_poll_status_keeps_the_same_device_authorization_alive`. |
| `cli/src/commands/browser_tools.rs:290` | closing-token attribution after the endpoint error match. | `status_reachable_http_error_and_unreachable`. |
| `cli/src/commands/browser_tools.rs:609` | unreachable by construction: the preceding `matches!(EndpointTarget::parse(..), Ok(Socket(_)))` already excludes every arm this second identical parse could otherwise take. | `status_over_a_live_socket_reports_the_reachable_version`. |
| `cli/src/commands/configure.rs:660,804` | the closing braces of the two numeric-prompt refusal blocks have no independent llvm-cov counter although invalid numbers take the path. | `unusable_answers_are_refused_and_the_next_one_is_taken`. |
| `cli/src/commands/data.rs:84-85` | help is asserted through the real dispatcher, but llvm-cov leaves the two-line early-return region at zero. | `every_documented_form_runs_through_the_dispatcher`. |
| `cli/src/commands/data.rs:311,377,622` | non-`NotFound` `symlink_metadata` failures in `root_digest`/`collect`/`inventory`; path resolution happens immediately before, so these need transient `EIO`/`ESTALE` or disappearance in that window, not a long-path or permission fixture. | `a_restore_work_directory_the_filesystem_cannot_name_is_an_error_not_an_absence`; `complete_backup_restores_both_databases_and_managed_files`. |
| `cli/src/commands/data.rs:347,357,571,602,641,695,706,711,714,722,725,727,880,887,895,902,944` | closing-token/span-end rows in backup verification and durable restore expressions. | `complete_backup_restores_both_databases_and_managed_files`; `version_one_pending_restores_remain_resumable`. |
| `cli/src/commands/doctor.rs:182` | the no-entry `let … else` return is executed but its early-return region reads zero. | `doctor_login_platform_url_fallback_and_no_entry`. |
| `cli/src/commands/doctor.rs:215,225,228,231,239-243` | macOS's product sandbox probe has no version, no `available_write_only`, no Linux remedy and no `Err` producer; `Warn` needs a host without `/usr/bin/sandbox-exec`. | `doctor_all_checks_passed`; `sandbox_remedy_follows_the_diagnostic_code`. |
| `cli/src/commands/doctor.rs:429,461` | defensive dead arms: the child was spawned with both pipes piped and each is taken once; the drain tasks contain only non-panicking copies and are not aborted. | `a_probe_that_cannot_be_started_is_reported_as_such`; `binary_version_kills_a_probe_that_never_exits`. |
| `cli/src/commands/home.rs:126` | `open_existing_read_only` already calls `list_tasks` and returns `None` on error; the second identical read can fail only if the store changes between those calls. | `task_and_skill_lines_state_their_empty_case`; `the_view_handles_a_timestamp_less_session_and_an_unscheduled_task`. |
| `cli/src/commands/mcp_client.rs:218-220` | dead producer: stdio `Session::initialize` calls its inherent `notify`, so the `Rpc for Session::notify` forwarder has no production caller; generic list/call use `request`, not this method. | `handshake_sends_initialize_then_the_initialized_notification`; HTTP's `a_json_answered_session_handshakes_lists_and_calls`. |
| `cli/src/commands/mcp_client.rs:432` | closing-token attribution after handshake-error cleanup. | `a_closed_output_is_reported_instead_of_hanging`. |
| `cli/src/commands/mcp_http.rs:289` | span-end attribution after the final decoded SSE event. | `a_stream_that_ends_mid_event_reads_its_last_event`. |
| `cli/src/commands/mcp_http.rs:314-317` | dead arm: `exchange` returns `Ok(None)` only for a notification, while `request` always supplies an id; a request-shaped empty 202 instead becomes the unreadable-frame error. | `a_json_answered_session_handshakes_lists_and_calls`; `an_answer_that_is_not_json_is_an_unreadable_frame`. |
| `cli/src/commands/mcp_servers.rs:263` | dead `continue`: `targets` is either a name `resolve` just accepted or the keys of the same map, so `get(name)` cannot miss here. | `resolve_reports_a_disabled_server_and_names_the_alternatives`. |
| `cli/src/commands/mcp_servers.rs:336,1070` | closing-token attribution on multiline failure output and `parse_flags(..)?`. | `a_server_that_dies_reports_its_stderr`; `add_stores_an_http_endpoint_and_its_headers`. |
| `cli/src/commands/model_settings.rs:253,768,894` | span-end attribution on two multiline `parse_flags(..)?` calls and the failed-calibration brace. | `every_unreadable_shape_is_refused_before_any_agent_call`; `a_failed_calibration_is_a_command_failure`. |
| `cli/src/commands/pin.rs:273-277,297,300` | defensive notes for an out-of-band database inconsistency: a pinned row is active, its workspace is active, yet the rail omitted it. Product writers preserve that invariant; reaching the fallback requires another writer to corrupt the row/shelf relationship. | `a_pin_the_section_does_not_show_says_so`; `a_workspace_pin_the_rail_cannot_draw_says_why`. |
| `cli/src/commands/remote.rs:520,1382` | closing-token attribution around `Book` editing and the observed-state renderer. | `use_persists_the_controller_and_keeps_unmodelled_fields`; `every_phase_maps_to_the_state_the_document_promises`. |
| `cli/src/commands/remote.rs:533,1357,1651,2547` | defensive dead arms: a legacy book already has its active controller; `state()` returns only the named vocabulary; the switch's `silence` and `off/running` states are mutually exclusive; `pending` was filtered to an object before `as_object_mut`. | `a_legacy_single_pairing_reads_as_one_slot_that_cannot_serve`; `every_phase_maps_to_the_state_the_document_promises`; `a_desktop_that_refuses_the_switch_still_stores_it_and_exits_one`; `a_corrupt_revoke_queue_is_reported_not_overwritten`. |
| `cli/src/commands/remote.rs:2505-2506,2700-2704,2880,2882-2883` | race/I/O failure between two non-awaiting reads of the same auth/pairing file; a test cannot place a deletion or replacement there without a product seam. | `an_undeliverable_platform_revoke_is_queued_for_the_next_desktop`; `use_persists_the_controller_and_keeps_unmodelled_fields`. |
| `cli/src/commands/remote_peers.rs:411,671,806,906,988,992,1009,1045,1065,1118` | closing-token/span-end rows in JSON writes, book edits and reports. | `add_json_prints_the_machine_it_paired_and_who_keeps_it_connected`; `rename_writes_the_label_and_keeps_the_credential`. |
| `cli/src/commands/remote_peers.rs:684,687-690,692` | dead reporting arms: `live` is always constructed as `Some`, and the runtime returns `Ok` only after setting `connected = true`; failed handshakes return `Err` instead. | `add_says_which_machine_it_paired_and_who_connects_it`; `add_json_prints_the_machine_it_paired_and_who_keeps_it_connected`. |
| `cli/src/commands/remote_peers.rs:985-987` | the selected peer must disappear between `Book::load` and `book.edit`'s immediate re-read, with no await between them. | `rename_writes_the_label_and_keeps_the_credential`. |
| `cli/src/commands/remote_peers.rs:991` | dead type guard: the `find` predicate used `peer.get("desktopId").and_then(Value::as_str)`, which can match only a JSON object. | `rename_clear_goes_back_to_the_machine_id`. |
| `cli/src/commands/session.rs:1489` | closing-token attribution after a failed live-setting update. | `set_reports_each_failed_option_and_keeps_the_successful_ones`. |
| `cli/src/commands/session_status.rs:84` | dead duplicate-`--` guard: every `--` has already returned through the preceding unknown-option arm. | `options_are_strict_and_require_a_session`. |
| `cli/src/commands/session_transcript.rs:279,853` | defensive `unreachable!` arms behind explicit flag/block allowlists; reaching one requires the two lists to drift. | `transcript_option_errors_name_the_flag_they_belong_to`; `the_text_view_skips_block_kinds_it_cannot_render`. |
| `cli/src/commands/session_transcript.rs:337,560` | closing-token attribution on the argument-null guard and the `createdAtMs` window. | `counts_tally_entries_blocks_tools_and_errors`; `text_paths_render_compact_lists_and_an_empty_one_on_purpose`. |
| `cli/src/commands/session_wait.rs:208` | dead `Finish::Answer` detail arm: the only caller prints `detail()` from the match arm for non-`Answer` finishes. | `wait_for_explicit_run_streams_answer`; `an_error_terminal_is_reported_as_an_error`. |
| `cli/src/commands/settings.rs:187` | closing-token attribution on the settings write. | `every_key_round_trips_through_its_reader_and_writer`. |
| `cli/src/commands/skills.rs:564` | closing-token attribution in catalogue error handling. | `fetch_skills_reports_http_and_parse_failures`. |
| `cli/src/commands/task.rs:550` | `json!`-macro attribution: the command-timeout arm is actually evaluated and asserted, but its `DA` row remains zero. | `add_stores_a_command_action_and_show_reports_it` requires `commandTimeoutSecs == 300`. |
| `cli/src/commands/tools.rs:891` | closing-token attribution in image-output error handling. | `image_output_parent_dots_and_write_errors`. |
| `cli/src/commands/workspace.rs:298` | closing-token attribution after the workspace-store open guard. | `a_refused_filing_names_the_store_as_what_could_not_be_written`. |
| `cli/src/headless/agent.rs:43,67` | host/process supervision states: `Failed + recovery_requires_restart`, and the explicit-endpoint probe rather than the local lock probe. | `a_busy_lock_leaves_the_host_restartable`; `a_non_auto_agent_mode_never_starts_an_embedded_agent`. |
| `cli/src/headless/agent.rs:86-91,131` | an owned Agent must remain Busy/Unresponsive past the loss window with restart budget left, or exhaust that budget; the default healthy children never produce those process failures. | `a_gone_agent_is_restarted_only_after_the_grace_window`; `a_busy_lock_is_waited_out_instead_of_restarted`. |
| `cli/src/headless/agent.rs:153,158` | recovery must return an error whose host then requires restart; ordinary recovery errors are deliberately reported as `Ok` to supervision. | `a_gone_agent_is_restarted_only_after_the_grace_window`; `a_failed_shutdown_reports_the_loop_cause_as_well`. |
| `cli/src/headless/mod.rs:555-562` | dead under the signed-out-start contract: every start is gated on account/relay (hence `serving`), and both CLI commands that could start signed out refuse first; this process does not read a window Desktop's in-memory phase. | `account_authorization_is_fatal_only_when_an_account_is_serving`; `enable_without_a_login_points_at_auth_login_and_stores_nothing`. |
| `cli/src/headless/mod.rs:603` | needs the supervisor to report `Stopped` while the switch is on and this process still has something to serve — an external failure/race, not an ordinary stable launch. | `an_enable_that_lands_between_the_phase_and_the_switch_read_does_not_stop_the_host`. |
| `cli/src/headless/mod.rs:845-847` | the spawn-error region stays at zero even though the fixture removes the discovered script's interpreter and proves `init` never runs. | `a_cli_whose_interpreter_vanished_after_discovery_is_reported_and_skipped`. |
| `cli/src/headless/mod.rs:966-968,980-981` | OS/process failure during construction of the shutdown runtime or checked terminal shutdown; the ordinary in-process runtime and terminal cleanup succeed. | `a_failed_shutdown_reports_the_loop_cause_as_well`; `a_clean_shutdown_adds_nothing_to_the_loop_cause`. |
| `cli/src/help.rs:82-87` | release-only filtering is not executed by this development build; the release predicate is compile-time input to `main_help`. | `help_invocations_print_main_help`; `release_and_bundle_version_split_the_documented_way`. |
| `cli/src/lib.rs:308-309,396-397` | branch-region attribution: the MCP/models help calls and returns are asserted, but these four rows still read zero while neighbouring rows are nonzero. | `bare_groups_and_auth_usage_arms_answer_without_side_effects`. |
| `cli/src/prompt.rs:37,55,59,67-74` | the line fallback is unreachable from the sole production caller because `remote::ask` refuses redirected stdin before calling it; the terminal-mode race is the only remaining route. | `remove_refuses_a_redirected_stdin_without_yes`; `a_single_key_answers_without_enter`. |
| `cli/src/prompt.rs:104,127,140,151` | pty EOF and `tcgetattr`/`tcsetattr`/`read` failures on a descriptor the terminal check just accepted require OS failure injection. | `a_key_that_means_nothing_keeps_the_prompt_waiting`; `enter_alone_is_a_no`; `only_the_letters_decide`. |
| `cli/src/relay/cli.rs:245` | closing-token attribution on the multiline NATS-config call. | `the_generated_nats_config_uses_the_ports_it_advertises`. |
| `cli/src/relay/cli.rs:421` | the Windows verbatim-path (`\\?\`) strip cannot result from macOS `canonicalize`. | `init_writes_a_trust_setup_and_refuses_to_clobber_it`. |
| `cli/src/relay/cli.rs:519-522` | the purge task needs a process that survives to a second 60-second tick with an expired room; bind-failure fixtures drop the runtime before it is polled. | `purge_drops_only_rooms_past_their_ttl`; `serve_announces_the_plaintext_listener_behind_an_https_url`. |
| `cli/src/relay/cli.rs:526-528,530,532` | both axum serve loops run until process termination and install no graceful return path; killing the process also discards the very profile being measured. | `serve_terminates_tls_with_the_configured_certificate`; `serve_announces_the_plaintext_listener_behind_an_https_url`. |
| `cli/src/relay/cli.rs:584,588-590` | `listener.accept()` must fail (normally `EMFILE`/`ENFILE`) and then retry after 100 ms. | `serve_terminates_tls_with_the_configured_certificate`. |
| `cli/src/relay/jwt.rs:45-48,50` | dead accessor: `Role::as_str` has no caller; tokens parse a role but no producer renders one. | `an_operator_and_account_jwt_carry_the_nats_claim_shape`; `bridge_and_client_permissions_are_disjoint_where_it_matters`. |
| `cli/src/relay/room.rs:168-170` | dead `Default` implementation: production constructors call `RoomStore::new/open` directly, never `RoomStore::default()`. | `a_host_registers_and_re_registers_the_same_room`. |
| `cli/src/relay/server.rs:239` | defensive serialization error: `RoomDescription` contains only infallibly serializable strings/integers/bools/vectors. | `the_roster_is_only_readable_by_the_desktop_that_owns_the_room`. |
| `cli/src/rpc.rs:1016` | closing-token attribution on the attachment-building closure. | `image_arguments_travel_as_attachments`. |
| `cli/src/rpc.rs:1468-1472` | dead producer plus recorded product defect: `terminal_outcome` expects nested `data.type == agent_end`, while `parse_stream_event` flattens `data` into the event, so the real stream never supplies this guard. No test-only change was made to disguise that mismatch. | `terminal_outcome_reports_only_failures`; `stream_events_filtered_skips_other_runs_and_breaks_on_target_end`. |
| `cli/src/test_server.rs:364-368,370-372,374,377-378,381,383,386` | mock-listener accept diagnostics execute only after the fixture's accept loop fails; `getrlimit` failure is a second OS-failure arm inside that diagnostic. A healthy mock cannot execute them without failing the test that owns it. | `http_shutdown_stops_accept_loop`; `http_201_reason_and_aborted_connections`; `http_header_read_loop_exhaustion`. |

### Two experiments that did **not** become coverage edits

* `desktop settings`'s help says `--full` prints list members, and `get` computes that flag, but its argument loop currently rejects `--full` as an unknown option. The first version of the long-list test failed on exactly that input. This test-only lane did not change product parsing; the kept test proves the current summary and the single-key full read. This is a real documentation/implementation mismatch for the desktop-command owner, not a waiver.
* A truncated non-success OAuth body did not reach the retryable-body arm: reqwest classified it as terminal decode and `auth login` exited 1 with `Network error: error decoding response body`. That incorrect fixture was removed, not kept by relaxing the assertion. The C row above records the remaining mechanism and its actual controls.

No production statement, signature, visibility, feature gate or test `#[ignore]` was changed in this round. The instrumented target is disposable; the archived reports above, not `target/`, are the durable evidence.
