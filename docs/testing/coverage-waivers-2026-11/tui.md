# tui lane — coverage ledger, round 1 (2026-12)

Lane: crate `future-tui` (binary + lib + integration tests under `tui/tests/`).
Metric: **A** — per-line `DA:<n>,0` in the lcov file. The `summary` `Lines`
column and hit counts are not used for anything here.

| | value |
|---|---|
| result file | `/Users/geilige/future-os/coverage/2026-12/tui/final2.info` |
| counting command | `python3 coverage/tools/lcov-missed.py final2.info --filter tui/src --json final2-missed.json` |
| executable lines (tui/src) | 67 689 |
| hit | 66 472 |
| **DA:0** | **1 217** |
| line coverage (metric A) | **98.202 %** |
| files with a miss | 46 of 64 |
| baseline (`before.info`, `8567e7414`) | 1 460 DA:0 / 97.816 % |
| this round | **−243 lines** |

`--filter tui/src` is mandatory: the lcov file also carries dependency crates
whose zero rows are not this lane's.

## How the lane is measured

```bash
export PATH=/Users/geilige/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH
unset CARGO_TARGET_DIR CARGO_INCREMENTAL CARGO_ENCODED_RUSTFLAGS \
      CARGO_BUILD_TARGET CARGO_PROFILE_DEV_DEBUG CARGO_PROFILE_TEST_DEBUG RUSTFLAGS
export CARGO_HOME=/Users/geilige/.cargo           # temp HOME below would re-download the registry
export HOME=<worktree>/target/test-home
ulimit -n 8192
cargo llvm-cov clean                              # never --workspace: it wipes other lanes
cargo llvm-cov -p future-tui --no-report -- --skip a_blocked_cleanup_still_exits_on_sigterm
cargo llvm-cov report --lcov --output-path .../final2.info
```

The `PATH`/`CARGO*` scrub is not cosmetic: with Homebrew's `cargo` first on
`PATH` the instrumented build and the test binary disagree on their unit hash
and every line reports `never executed`.

### The single lane-only skip

`tui/tests/signal_shutdown.rs::a_blocked_cleanup_still_exits_on_sigterm`.

Mechanism: the test forks itself and sends `SIGTERM` to the child, expecting the
child to die by signal. `tui/build.rs` sets `cfg(coverage)` when
`--cfg coverage` is in `RUSTFLAGS` (which `cargo llvm-cov` does), and
`tui/src/terminal_posix.rs` then compiles a `#[cfg(any(test, coverage))]
fn die_with_signal` that **panics instead of re-raising `SIGTERM`** — the
instrumented binary is never killed, so the child never exits and the assertion
fails by construction. Reproduced twice with identical 15.44 s runs. Without
instrumentation the same test passes (`cargo test -p future-tui`, see below), so
the skip is a property of the instrumented build, not of the code under test.

## Per-file residual (46 files)

`before` is the same filter on `before-missed.json`.

| file | DA:0 before | DA:0 after | primary class |
|---|---:|---:|---|
| `workbench/live.rs` | 388 | 386 | B — 12 s poll loop / re-attach seams |
| `workbench/run.rs` | 124 | 124 | B/C — PTY wiring, process lifetimes |
| `workbench/screen.rs` | 84 | 84 | A/B — overlay arms |
| `workbench/git_panel.rs` | 77 | 65 | A (+ E, see below) |
| `components/chat_area.rs` | 84 | 63 | A — rendering arms |
| `rpc/grpc_client.rs` | 48 | 48 | B — needs a fake agent on a socket |
| `workbench/mod.rs` | 45 | 45 | A — key/action arms |
| `index.rs` | 39 | 39 | A/B — index build arms |
| `workbench/workflows.rs` | 30 | 30 | D/OPEN — dead `detail_lines` arms |
| `workbench/panels.rs` | 29 | 29 | A |
| `workbench/links.rs` | 28 | 28 | A/B |
| `workbench/files.rs` | 26 | 26 | A — tree state arms |
| `workbench/local.rs` | 24 | 24 | B |
| `lib.rs` | 22 | 22 | B — entry wiring |
| `terminal.rs` | 22 | 22 | B/C |
| `workbench/i18n.rs` | 22 | 22 | A — one table row per key |
| `workbench/diff_review.rs` | 21 | 21 | A |
| `workbench/git.rs` | 13 | 13 | B — git error arms |
| `subprocess.rs` | 12 | 12 | B/C — spawn failures |
| `workbench/picker.rs` | 28 | 11 | A — row internals |
| `terminal_posix.rs` | 10 | 10 | C — signals/termios |
| `workbench/theme.rs` | 9 | 9 | A |
| `stderr_log.rs` | 8 | 8 | B |
| `workbench/image_view.rs` | 7 | 7 | A |
| `workbench/layout.rs` | 7 | 7 | A |
| `rpc/types.rs` | 6 | 6 | A |
| `tui.rs` | 6 | 6 | A — `as_any` impls |
| `settings.rs` | 5 | 5 | A — `path()` |
| `workbench/ansi.rs` | 5 | 5 | A |
| `clipboard.rs` | 4 | 4 | B — spawn failure |
| `workbench/launchpad.rs` | 4 | 4 | A |
| `workbench/preferences.rs` | 18 | 4 | C (see W3) |
| `workbench/widgets.rs` | 4 | 4 | A |
| `approval_mode.rs` | 3 | 3 | A — `Display` arms |
| `terminal_image.rs` | 3 | 3 | C |
| `utils.rs` | 3 | 3 | A |
| `workbench/mouse.rs` | 3 | 3 | A — `is_left_press` |
| `components/input.rs` | 2 | 2 | A |
| `components/markdown.rs` | 2 | 2 | A |
| `workbench/demo.rs` | 2 | 2 | A |
| `agent_attach.rs` | 1 | 1 | D (see W4) |
| `home.rs` | 24 | 1 | C (see W2) |
| `notifications.rs` | 1 | 1 | A |
| `theme.rs` | 1 | 1 | A |
| `update.rs` | 1 | 1 | B — network manifest check |
| `workbench/syntax.rs` | 46 | 1 | D (see W1) |

Fully covered after this round (were 13–326 lines before, now 0 misses):
`workbench/fusion.rs` (56), `workbench/editor.rs` (13), `workbench/state.rs`
(16), `session_rows.rs` (24). 

The class column is a **starting point for round 2, not an adjudication**: only
the entries below (W1–W4, O1–O2) carry line-level evidence this round. Every
other row is OPEN — "A" there means "the file's misses look like ordinary
branch arms when read", not "an assertion is written".

## Waived — evidence attached

Each row states the mechanism in the code's own terms, the case that executes
the surrounding code (**positive control**), and what would falsify the waiver.

### W1 — `tui/src/workbench/syntax.rs:1039` — `_ => {}` in `Family::hash`

- Mechanism: the arm exists because a `match self` over `Family` must be
  exhaustive. `Family::Hash` is constructed at exactly four call sites —
  `syntax.rs:704` (Python), `716` (Shell), `728` (Toml), `740` (Yaml) — and all
  four are matched by explicit arms above the `_`, so no value reaches it.
- Positive control: the four languages' own cases —
  `a_python_docstring_and_decorator`, `shell_comments_parameters_and_commands`,
  `toml_and_yaml_keys_are_keys` — all pass and all take the `Family::Hash`
  path above the dead arm.
- Falsifier: a fifth `Family::Hash` language added without its own arm; a
  `refute!`-style `compile_error` cannot be written for a match arm, so the
  falsifier is the constructor list itself (greppable: `Family::Hash`).

### W2 — `tui/src/home.rs:53` — `ol => ol` / `""`, the `MAIN_SEPARATOR != '/'` side

- Mechanism: `tilde_alternate` returns a leading `""` separator only when
  `std::path::MAIN_SEPARATOR != '/'`; compiled for macOS/Linux the constant is
  `'/'`, so the branch is unreachable in this build. The Windows side is what
  the branch is for.
- Positive control: `a_tilde_child_is_joined_onto_the_home_directory` asserts
  the POSIX side (`~\child` under a `#[cfg(unix)]` gate at `home.rs:110`),
  passes.
- Falsifier: run the lane on Windows — the line must then read > 0. (This is
  why it is a platform waiver, not a dead-code waiver.)

### W3 — `tui/src/workbench/preferences.rs:380, 969-971` — `"alt+v"` (PasteImage)

- Mechanism: `PasteImage` is bound to `alt+v` **only on Windows**
  (`cfg!(windows)` in the default table) and the test that names the string is
  likewise `cfg!(windows)`-gated; on this platform `PasteImage` takes the
  `ctrl+v` path asserted at line 974's sibling.
- Positive control: `the_clipboard_chord_is_not_the_one_the_console_owns`
  (`preferences.rs:961`) asserts the non-Windows side (`ctrl+v`) and passes.
- Falsifier: a Windows lane run.

### W4 — `tui/src/agent_attach.rs:42` — `unreachable!("attaching succeeded")`

- Mechanism: inside `map_err(|e| match e { … unreachable!(…) })` attached to an
  `Ok` arm — the closure only runs on `Err`, and the `match` is on the error
  enum's variants, all of which are listed; the `unreachable!` guards the
  exhaustiveness of a `#[non_exhaustive]`-less enum, i.e. it is the compiler's
  "I enumerated them all" marker, not a behaviour.
- Positive control: `attach`'s `Ok` path is exercised by the TUI's attach tests
  (`agent_attach::tests`), which never enter the closure.
- Falsifier: delete one match arm and observe the `unreachable!` fire.

### W5 — `tui/src/workbench/git_panel.rs:1984-1996` — `dump_real_log` body (13 lines)

- Mechanism: the test carries a pre-existing `#[test] #[ignore]` (lines
  1982-1983) and hardcodes `/Users/geilige/future-os`; it is a manual debugging
  dump, not a behavioural test. `cargo test` reports `4 ignored`, this is one of
  them, and an ignored test's body is not executed by the lane.
- Positive control: `stashes_are_keyed_by_their_reference` (the same module's
  real stash test) passes.
- Falsifier: the `#[ignore]` disappears (then the line must be covered or the
  test must be deleted).

## OPEN — evidence incomplete, do not waive yet

### O1 — `tui/src/workbench/workflows.rs:114-162` — `detail_lines` "diff", "worktree" and `_` arms (30 lines)

The only caller is `workbench/screen.rs:1425` with `Overlay::Approval`. The
Diff overlay paints `Vec::new()` at `screen.rs:1426` and the Worktree overlay is
painted inline at `screen.rs:1427-1449` (its own `_ => Vec::new()` sits at
1450), so the
`"diff"`/`"worktree"` arms of `detail_lines` have **no producer**: they are
either dead product code (delete) or an unfinished feature (wire up). Writing a
test that calls `detail_lines(…, "diff")` directly would pin a path the UI
never takes — that is the "test the dead branch" anti-pattern, so this stays
OPEN as a product question. Same for the `_ => Vec::new()` fallback.

### O2 — `tui/src/workbench/git_panel.rs:1282-1292` — `stash_detail`'s `.or_else` fallback

The fallback shows raw `git show` output for an entry `git stash show` refuses.
`git stash store` validates its argument ("is not a stash-like commit", measured
against a plain commit), so no such entry can be created through git; the test
written to reach it was deleted rather than weakening the code. Falsifier: a
`git` version or a
hand-written `refs/stash` entry that accepts a non-stash commit. Until then this
is B (needs a seam over the git command) or D (delete the fallback) — a product
decision, not a test.

## Tests added this round — 58 new `#[test]` functions in 5 commits

| file | cases | what they pin |
|---|---:|---|
| `workbench/syntax.rs` | 13 | family/comment/string detection per language, span invariants |
| `workbench/fusion.rs` | 11 | step state machine, plan/merge projection, phase-loss marking |
| `workbench/preferences.rs` | 8 | key map defaults, validation, save-into-directory |
| `workbench/state.rs` | 6 | tab/section/selection data transitions, fold words |
| `home.rs` | 4 | tilde expansion, absolute paths, base joins |
| `session_rows.rs` | 4 | divider text, skipped rows, throwaway ids |
| `components/chat_area.rs` | 4 | folded tool-call words, run↔card binding |
| `workbench/picker.rs` | 3 | row internals, prefix/selection |
| `workbench/editor.rs` | 3 | buffer edit/undo data paths |
| `workbench/git_panel.rs` | 2 | graph row focus, stash detail |

All fixtures build their own repositories/files in a temporary directory
(`tempfile::tempdir()`); none reads the checkout, its branch name or its
history depth. No `set_var`/`set_current_dir`/`HOME` mutation: `HOME` is only
*read* by the code under test, and the platform-specific assertions are
`#[cfg(unix)]`/`cfg!(windows)`-gated with a compiling twin on the other side.

## Verification (this round)

```
cargo fmt -p future-tui --check                      # clean
cargo clippy -p future-tui --all-targets -- -D warnings   # clean
cargo test -p future-tui                             # 1907 passed / 0 failed / 4 ignored, twice in a row
```

Baseline `before.info` and checkpoints (`ck1` 1 346, `ck2` 1 306, `ck3` 1 267,
`final` 1 224, `final2` 1 217) plus their `-missed.json` sit next to this file
in `coverage/2026-12/tui/`.
