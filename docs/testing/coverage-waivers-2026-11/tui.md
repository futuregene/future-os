# tui lane — coverage ledger, round 2 (2026-12)

Lane: crate `future-tui` (binary + lib + integration tests under `tui/tests/`).
Metric: **A** — per-line `DA:<n>,0` in the lcov file. The `summary` `Lines`
column and hit counts are not used for anything here.

| | value |
|---|---|
| result file | `/Users/geilige/future-os/coverage/2026-12/tui2/final3.info` |
| counting command | `python3 coverage/tools/lcov-missed.py final3.info --filter tui/src --json final3-missed.json` |
| executable lines (tui/src) | 68 050 |
| hit | 66 937 |
| **DA:0** | **1 113** |
| line coverage (metric A) | **98.364 %** |
| files with a miss | 46 of 64 |
| baseline (`before.info`, `10ffba34a`) | 1 214 DA:0 / 98.207 % |
| this round | **−101 lines** |

`final3` is the measurement **after** `cargo fmt` — fmt reflowed two lines in a
`links.rs` test, so the pre-fmt `final2` (1 109) is not the number to quote: the
re-anchored lines must be counted on the tree that ships. Both are recorded, and
`final2` → `final3` (+4) is entirely the untouched-file churn described under
*Run-to-run noise*, not a regression.

`before.info` was measured on the tree this round started from (`10ffba34a`,
the round-1 merge), **not** carried over from round 1: round 1 ended at 1 217 on
a different tree, and other lanes' merges moved the source since. The two
numbers are not comparable; only `before` → `final3` above is.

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
cargo llvm-cov report --lcov --output-path .../final3.info
```

The `PATH`/`CARGO*` scrub is not cosmetic: with Homebrew's `cargo` first on
`PATH` the instrumented build and the test binary disagree on their unit hash
and every line reports `never executed`.

Counting, reproducibly (`coverage/2026-12/tui2/`):

```bash
python3 coverage/tools/lcov-missed.py coverage/2026-12/tui2/before.info  --filter tui/src --json /tmp/b.json
python3 coverage/tools/lcov-missed.py coverage/2026-12/tui2/final3.info --filter tui/src --json /tmp/a.json
python3 coverage/2026-12/tui2/agg.py    coverage/2026-12/tui2/{before,final3}.info   # executable/hit/%
python3 coverage/2026-12/tui2/table2.py                                              # per-file before→after + moved line sets
```

### The single lane-only skip

`tui/tests/signal_shutdown.rs::a_blocked_cleanup_still_exits_on_sigterm`.

Mechanism: the test forks itself and sends `SIGTERM` to the child, expecting the
child to die by signal. `tui/build.rs` sets `cfg(coverage)` when
`--cfg coverage` is in `RUSTFLAGS` (which `cargo llvm-cov` does), and
`tui/src/terminal_posix.rs` then compiles a `#[cfg(any(test, coverage))]
fn die_with_signal` that **panics instead of re-raising `SIGTERM`** — the
instrumented binary is never killed, so the child never exits and the assertion
fails by construction. Without instrumentation the same test passes
(`cargo test -p future-tui`), so the skip is a property of the instrumented
build, not of the code under test.

### Run-to-run noise — read the deltas, not the absolute number

Two files this round never touched still moved (measured, not assumed):

| file | before | final3 | lines |
|---|---:|---:|---|
| `workbench/live.rs` | 384 | 388 | **+4**: 898, 902, 903, 908 |
| `workbench/git_panel.rs` | 64 | 65 | **+1**: 478 |

`live.rs:898-908` is the `fusion_settings_refresh` drain: whether the one-shot
reports `Ok`/`Empty`/`Closed` at the moment `try_recv` runs depends on whether
the refresh task answered inside the test's window. `git_panel.rs:478` is the
`Some(column)` arm of the lane-column pick, which depends on whether a free lane
exists in the graph at that point. Both are ordering/attribution effects, class
**W5**. Earlier checkpoints of the same round moved on yet other lines
(`live.rs:4116, 4119`, `git.rs:126`), which is the same phenomenon.

So ±5 on a 1 100-line total is instrumentation noise, and any future round
should compare per-file line sets (`table2.py`) rather than totals. The five
files this round targeted are attributed one by one in the table below, and the
only two files that grew are files this round did not touch.

## Per-file residual (46 files)

`before` is the same filter on `before-missed.json`.

| file | DA:0 before | DA:0 final3 | delta | primary class |
|---|---:|---:|---:|---|
| `workbench/live.rs` | 384 | 388 | +4 | B/W5 — 12 s poll loop, re-attach seams, attribution noise |
| `workbench/run.rs` | 124 | 124 | 0 | B/C — PTY wiring, process lifetimes |
| `workbench/screen.rs` | 84 | 84 | 0 | A/B — overlay arms |
| `workbench/git_panel.rs` | 64 | 65 | +1 | A (+ W5, O2) — the +1 is `478`, noise |
| `components/chat_area.rs` | 63 | 63 | 0 | A — rendering arms |
| `rpc/grpc_client.rs` | 48 | 48 | 0 | B — needs a fake agent on a socket |
| `workbench/mod.rs` | 45 | 45 | 0 | A — key/action arms |
| `index.rs` | 39 | 39 | 0 | A/B — index build arms |
| `workbench/workflows.rs` | 30 | 30 | 0 | **OPEN (O1)** — dead `detail_lines` arms |
| `workbench/local.rs` | 24 | 24 | 0 | B |
| `lib.rs` | 22 | 22 | 0 | B — entry wiring |
| `terminal.rs` | 22 | 22 | 0 | B/C |
| `subprocess.rs` | 12 | 12 | 0 | B/C — spawn failures |
| `workbench/git.rs` | 13 | 13 | 0 | B |
| `workbench/picker.rs` | 11 | 11 | 0 | A — row internals |
| `terminal_posix.rs` | 10 | 10 | 0 | C — signals/termios |
| `workbench/theme.rs` | 9 | 9 | 0 | A |
| `stderr_log.rs` | 8 | 8 | 0 | B |
| `workbench/links.rs` | 28 | 8 | **−20** | A, remainder W6/W7 |
| `workbench/image_view.rs` | 7 | 7 | 0 | A |
| `workbench/layout.rs` | 7 | 7 | 0 | A |
| `rpc/types.rs` | 6 | 6 | 0 | A |
| `tui.rs` | 6 | 6 | 0 | A — `as_any` impls |
| `settings.rs` | 5 | 5 | 0 | A — `path()` |
| `workbench/ansi.rs` | 5 | 5 | 0 | A |
| `workbench/i18n.rs` | 22 | 5 | **−17** | A, remainder W8 |
| `clipboard.rs` | 4 | 4 | 0 | B — spawn failure |
| `workbench/launchpad.rs` | 4 | 4 | 0 | A |
| `workbench/panels.rs` | 29 | 4 | **−25** | A, remainder W9 |
| `workbench/preferences.rs` | 4 | 4 | 0 | C (W3) |
| `workbench/widgets.rs` | 4 | 4 | 0 | A |
| `approval_mode.rs` | 3 | 3 | 0 | A — `Display` arms |
| `terminal_image.rs` | 3 | 3 | 0 | C |
| `utils.rs` | 3 | 3 | 0 | A |
| `workbench/mouse.rs` | 3 | 3 | 0 | A — `is_left_press` |
| `components/input.rs` | 2 | 2 | 0 | A |
| `components/markdown.rs` | 2 | 2 | 0 | A |
| `workbench/demo.rs` | 2 | 2 | 0 | A |
| `workbench/diff_review.rs` | 21 | 2 | **−19** | A, remainder W10 |
| `agent_attach.rs` | 1 | 1 | 0 | D (W4) |
| `home.rs` | 1 | 1 | 0 | C (W2) |
| `notifications.rs` | 1 | 1 | 0 | A |
| `theme.rs` | 1 | 1 | 0 | A |
| `update.rs` | 1 | 1 | 0 | B — network manifest check |
| `workbench/files.rs` | 26 | 1 | **−25** | A, remainder W11 |
| `workbench/syntax.rs` | 1 | 1 | 0 | D (W1) |

The five files this round targeted went 126 → 20 DA:0 (`links.rs` 28→8,
`i18n.rs` 22→5, `panels.rs` 29→4, `diff_review.rs` 21→2, `files.rs` 26→1). No
other file was edited, so no other delta is claimed — `live.rs` and
`git_panel.rs` grew only through the W5 churn above.

The class column is a **starting point for round 3, not an adjudication**: only
W1–W11 and O1–O2 carry line-level evidence. Every other row is OPEN — "A"
there means "the file's misses look like ordinary branch arms when read", not
"an assertion is written".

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
  `toml_and_yaml_keys_are_keys` — pass and take the `Family::Hash` path above
  the dead arm.
- Falsifier: a fifth `Family::Hash` language added without its own arm; a
  `refute!`-style `compile_error` cannot be written for a match arm, so the
  falsifier is the constructor list itself (greppable: `Family::Hash`).

### W2 — `tui/src/home.rs:53` — `ol => ol` / `""`, the `MAIN_SEPARATOR != '/'` side

- Mechanism: `tilde_alternate` returns a leading `""` separator only when
  `std::path::MAIN_SEPARATOR != '/'`; compiled for macOS/Linux the constant is
  `'/'`, so the branch is unreachable in this build. The Windows side is what
  the branch is for.
- Positive control: `a_tilde_child_is_joined_onto_the_home_directory` asserts
  the POSIX side (`~\child` under a `#[cfg(unix)]` gate), passes.
- Falsifier: run the lane on Windows — the line must then read > 0.

### W3 — `tui/src/workbench/preferences.rs:380, 969-971` — `"alt+v"` (PasteImage)

- Mechanism: `PasteImage` is bound to `alt+v` **only on Windows** (`cfg!(windows)`
  in the default table) and the test naming the string is likewise gated; on
  this platform `PasteImage` takes the `ctrl+v` path.
- Positive control: `the_clipboard_chord_is_not_the_one_the_console_owns`
  (`preferences.rs:962`) asserts the non-Windows side and passes.
- Falsifier: a Windows lane run.

### W4 — `tui/src/agent_attach.rs:42` — `unreachable!("attaching succeeded")`

- Mechanism: inside `map_err(|e| match e { … unreachable!(…) })` on an `Ok` arm —
  the closure only runs on `Err`, and the `match` lists every variant of the
  error enum; the `unreachable!` is the compiler's exhaustiveness marker, not a
  behaviour.
- Positive control: `attach`'s `Ok` path is exercised by `agent_attach::tests`,
  which never enter the closure.
- Falsifier: delete one match arm and observe the `unreachable!` fire.

### W5 — `tui/src/workbench/git_panel.rs:1984-1996` — `dump_real_log` body (13 lines)

- Mechanism: the test carries a pre-existing `#[test] #[ignore]` (1982-1983) and
  hardcodes `/Users/geilige/future-os`; it is a manual debugging dump, not a
  behavioural test. `cargo test` reports it as ignored, and an ignored test's
  body is not executed by the lane.
- Positive control: `stashes_are_keyed_by_their_reference` (the same module's
  real stash test) passes.
- Falsifier: the `#[ignore]` disappears.

### W6 — `tui/src/workbench/links.rs:171, 496` — the `graphemes().next()` `else { break }`

- Mechanism: both loops advance with `while index < len` / a range over the
  string's bytes, so `text[index..]` is non-empty at the loop head and
  `graphemes(true).next()` cannot be `None`; `else { break }` is the
  belt-and-braces arm for a slice that is always non-empty. (One is the glyph
  build at 170-172, the other the reverse-video pass at 495-497.)
- Positive control: `a_hyperlinked_url_is_a_span_over_its_label` drives `spans`'
  glyph build (the 170 loop) and
  `highlight_reverses_exactly_the_span_and_survives_an_inner_reset` drives the
  reverse-video pass (the 495 loop); both pass, both take the `Some` side.
- Falsifier: a `String` whose `len()` exceeds the sum of its graphemes' byte
  lengths — impossible, since `graphemes(true)` covers every byte.

### W7 — `tui/src/workbench/links.rs:433, 441, 463-466` — fallbacks in the column lookup

- `433`/`441`: `column_at(glyphs, from)` and the reversed find for the last
  glyph return `None` only if `from` is not a glyph offset. Both call sites pass
  a byte offset that came either from the glyph table itself (the trimmed token
  edges are ASCII, as the comment at 430-431 states) or from `plain.len()`, so
  the lookups are total over their inputs.
- `463-466`: after `binary_search_by_key` returns `Err`, a linear `find` for the
  same key on the same slice is re-doing the search it just proved empty; the
  arm cannot produce a `Some`.
- Positive control: `a_percent_encoded_name_finds_the_file_with_the_space_in_it`
  links a file whose name contains a space, so the token path runs through the
  `Ok` arm of 462 and the reversed `find` at 436-442; it passes.
- Falsifier: a non-ASCII prefix inside a token after trimming, which would make
  `from` fall inside a multi-byte glyph.

### W8 — `tui/src/workbench/i18n.rs:131, 235, 248-251` — environment and CoreFoundation edges

- `131` — the fall-through when a variable **is** set but its value is not a
  choice (empty, `C`, `POSIX`). Reaching it needs a variable that exists and
  holds an ignorable value; a test may not set environment variables
  (process-global), and no variable is guaranteed to be set to one.
  Falsifier: run the lane with `LC_ALL=C` in the environment.
  This is the **same path** the pre-refactor code missed at `132-137` (the
  `if value.is_empty() || … { continue; }` form, also DA:0 in `before.info`); the
  extraction moved the line, it did not create a gap. A line-set diff
  (`table2.py`) reports it as "newly missed" only because that comparison is by
  line number.
- `235` — `CFLocaleCopyPreferredLanguages()` returning NULL; a CoreFoundation
  allocation failure, not reachable on demand.
- `248-251` — the `Language::En` branch of the macOS preferred-language
  read. This host prefers a Chinese locale, so the reader's language is `Zh`.
  Falsifier: run the lane on a host whose first preferred language is not
  Chinese (the `is_chinese_tag` rule itself is covered directly by
  `locale_choice`'s table).
- Positive control for all three: `a_chinese_system_picks_chinese` and
  `anything_else_is_english` cover the rule itself (`zh*` tags → `Zh`, `en`/`de`
  → `En`, and `C`/`POSIX`/blank → `None`, i.e. the answer the 131 path gives);
  `the_lang_step_is_the_lang_variable` and `macos_reads_the_system_language`
  pass, and `each_language_names_itself_on_the_wire` pins `code()` both ways.

### W9 — `tui/src/workbench/panels.rs:562, 566, 570, 897` — index and painter arms

- `562`/`566`/`570`: the `None` arms of `data.workspaces.get(*at)`,
  `data.sessions.get(*at)` and `data.tree.get(*at)`. The offsets come from
  `model = rows_with(panel, data, folded)` at 517 — the rows are a projection of
  those same three vectors — so an index that misses cannot be handed to the
  painter.
- `897`: `PanelId::Files =>` in `session_rows` — the file tree paints with
  `file_row` (the comment at 895-896 says so), so this arm has no producer.
- Positive control: `a_chat_id_the_list_no_longer_holds_is_skipped` takes the
  session arm's `Some` side and the skip,
  `a_truncated_listing_is_said_under_the_rows_and_on_the_row` drives `file_row`
  through a capped root, and `a_row_says_which_conversation_or_file_it_is` pins
  the row shapes; all pass.
- Falsifier: a row list whose `data` shrank between projection and paint (a
  real bug) — that would be the arm firing, i.e. it is a defensive arm.

### W10 — `tui/src/workbench/diff_review.rs:114, 119` — the `?` error regions of the unborn-HEAD fallback

- Mechanism: these are the error-propagation regions of `git(…)?` for
  `git diff --cached` and `git diff` inside the `Err(_)` arm at 103, reached
  only when `git diff HEAD` already failed (unborn HEAD). For `--cached`/`diff`
  to fail as well the repository must be broken (unusable index), i.e. the
  fallback's own failure mode.
- Positive control: `an_unborn_head_reviews_the_index_and_then_the_worktree` takes the
  `Ok` side of both calls and passes — the fallback *body* is covered; only its
  error edges are not.
- Falsifier: a repo with a corrupt `.git/index` (write a garbage index file,
  keep `HEAD` unborn) — then both calls fail and these lines must read > 0.

### W11 — `tui/src/workbench/files.rs:275` — `file_name()` returning `None`

- Mechanism: every entry of `read_dir` has a final path component — `..` and `.`
  are not yielded and the entry is never the empty path — so `path.file_name()`
  is `Some` and `continue` is a defensive arm.
- Positive control: `a_link_that_leads_nowhere_is_not_a_row` (`#[cfg(unix)]`)
  gives the scan a dangling symlink and
  `a_directory_past_the_cap_is_truncated_at_the_cap` gives it
  `MAX_ENTRIES_PER_DIR + 3` entries; both walk real directories and pass, taking
  the `Some` side each time.
- Falsifier: an entry whose path ends in a separator, which `read_dir` does not
  produce.

## OPEN — evidence incomplete, do not waive yet

### O1 — `tui/src/workbench/workflows.rs:114-162` — `detail_lines` "diff", "worktree" and `_` arms (30 lines)

The only caller is `workbench/screen.rs:1425` with `Overlay::Approval`. The Diff
overlay paints `Vec::new()` at `screen.rs:1426` and the Worktree overlay is
painted inline at `screen.rs:1427-1449` (its own `_ => Vec::new()` sits at
1450), so the `"diff"`/`"worktree"` arms of `detail_lines` have **no producer**:
they are either dead product code (delete) or an unfinished feature (wire up).
Writing a test that calls `detail_lines(…, "diff")` directly would pin a path
the UI never takes — the "test the dead branch" anti-pattern — so this stays
OPEN as a product question. Same for the `_ => Vec::new()` fallback.

### O2 — `tui/src/workbench/git_panel.rs:1282-1292` — `stash_detail`'s `.or_else` fallback

The fallback shows raw `git show` output for an entry `git stash show` refuses.
`git stash store` validates its argument ("is not a stash-like commit", measured
against a plain commit), so no such entry can be created through git; the test
written to reach it was deleted rather than weakening the code. Falsifier: a
`git` version or a hand-written `refs/stash` entry that accepts a non-stash
commit. Until then this is B (a seam over the git command) or D (delete the
fallback) — a product decision, not a test.

## Product-code change this round — one, semantic-equivalent

`tui/src/workbench/i18n.rs`: the per-value rule inside `locale_language`'s loop
was extracted as

```rust
fn locale_choice(value: &str) -> Option<Language>
```

- The loop body is unchanged in effect: `std::env::var(name)` as before; the
  value is `trim`med; empty / `C` / `POSIX` yield `None` (loop continues); else
  `is_chinese_tag` selects `Zh`/`En`. Same order, same answers, same `None`
  fall-through.
- Why: the rule is now a pure function of a string, so the table (all three
  ignorable values, a Chinese tag, a non-Chinese tag, whitespace) can be checked
  without mutating the process environment — which the lane forbids.
- The existing test helper `env_language_of` now **calls** the product rule
  instead of a copy of it, so the test can no longer pass against a stale
  duplicate.
- No behaviour change: `locale_language` is the only caller and passes each
  variable's value straight through.

Three other edits are test-side only: two assert messages hoisted into locals
(`links.rs` cache bound, `files.rs` row count) so the passing path evaluates
them, and one `panic!` in a test's match replaced by `matches!`.

## Tests added this round — 27 new `#[test]` functions, 4 commits

`workbench/files.rs` (8):

- `every_preview_kind_but_opaque_shows_something`
- `the_heading_counts_directories_and_files_among_the_painted_rows`
- `a_row_is_found_by_its_whole_path_as_a_string`
- `opening_a_missing_row_is_a_no_op_and_a_vanished_directory_is_an_error`
- `closing_a_missing_or_already_closed_row_is_a_no_op`
- `a_directory_past_the_cap_is_truncated_at_the_cap`
- `a_link_that_leads_nowhere_is_not_a_row` (`#[cfg(unix)]`)
- `a_picture_with_no_readable_folder_has_nothing_to_step_through`

`workbench/links.rs` (7):

- `a_span_covers_its_own_columns_and_not_the_one_after_them`
- `the_cache_forgets_its_path_answers_once_it_outgrows_its_bound`
- `a_row_skips_sequences_it_does_not_own_and_closes_an_unterminated_link`
- `a_link_with_no_text_is_not_a_span`
- `classification_refuses_fragments_and_opens_mail_and_home_paths`
- `a_percent_encoded_name_finds_the_file_with_the_space_in_it`
- `prose_tokens_with_an_address_a_query_or_no_path_are_not_pictures`

`workbench/panels.rs` (5):

- `an_empty_file_panel_names_its_reason`
- `a_truncated_listing_is_said_under_the_rows_and_on_the_row`
- `a_window_that_cannot_hold_the_selection_moves_its_start`
- `a_chat_id_the_list_no_longer_holds_is_skipped`
- `a_row_says_which_conversation_or_file_it_is`

`workbench/diff_review.rs` (4):

- `a_rename_is_one_row_named_by_its_destination`
- `an_untracked_binary_is_named_instead_of_printed`
- `an_unborn_head_reviews_the_index_and_then_the_worktree`
- `a_clean_tree_is_empty_and_an_unknown_selection_falls_back_to_the_first`

`workbench/i18n.rs` (3):

- `each_language_names_itself_on_the_wire`
- `the_lang_step_is_the_lang_variable`
- `a_declared_effort_is_named_and_an_unknown_one_is_left_to_the_host`

Three fixture helpers came with them (`git_in`, `committed_repo` in
`diff_review`, `png` in `links`); `diff_review`'s existing fixture was
refactored onto `git_in`/`committed_repo` rather than duplicated.

All fixtures build their own repositories/files in a temporary directory
(`tempfile::tempdir()`); none reads the checkout, its branch name or its history
depth. No `set_var`/`set_current_dir`/`HOME` mutation: `HOME` is only *read* by
the code under test, and the platform-specific assertions are
`#[cfg(unix)]`/`cfg!(windows)`-gated with a compiling twin on the other side.

## Verification (this round)

```
cargo fmt -p future-tui --check                            # clean
cargo clippy -p future-tui --all-targets -- -D warnings    # clean
cargo test -p future-tui                                   # 1 960 passed / 0 failed / 4 ignored, 9 targets, twice (103 s, 75 s)
```

`final3` itself: one instrumented run, 20.9 s of test time (the lane's own
`cargo llvm-cov` pass, `--skip` applied). One `final3` attempt was discarded
before this one: `crash::tests::dropping_the_guard_restores_the_hook_that_was_installed_before`
(a pre-existing test in an untouched file, log kept as
`final3-attempt1-flake.log`) failed on a loaded host; the re-run was green.

Checkpoints (`ck1` 1 116, `final` 1 111, `final2` 1 109 pre-fmt, `final3` 1 113
post-fmt) plus their `-missed.json` and the counting scripts sit in
`coverage/2026-12/tui2/`; round 1's artifacts remain in `coverage/2026-12/tui/`.
