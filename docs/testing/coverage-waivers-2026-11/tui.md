# tui lane — coverage ledger, round 3 (2026-12)

Lane: crate `future-tui` (binary + lib + integration tests under `tui/tests/`).
Metric: **A** — per-line `DA:<n>,0` in the lcov file. The `summary` `Lines`
column and hit counts are not used for anything here.

| | value |
|---|---|
| result file | `/Users/geilige/future-os/coverage/2026-12/tui3/final.info` (the run that printed 1 031; round 4 supersedes it with `coverage/2026-12/tui4/final2.info`, see the last section) |
| counting command | `python3 coverage/tools/lcov-missed.py final.info --filter tui/src --json final-missed.json` |
| executable lines (tui/src) | 68 446 |
| hit | 67 415 |
| **DA:0** | **1 031** |
| line coverage (metric A) | **98.494 %** |
| files with a miss | 41 of 64 |
| baseline (`before.info`, `94a80478a`) | 1 110 DA:0 / 98.369 % |
| this round | **−79 lines** |

`before.info` was measured on the tree this round started from (`94a80478a`,
the round-2 merge), not carried over from round 2: that round ended at 1 113 on
a different tree. Only `before` → `final2` above is comparable, and even that
comparison is per-file line sets, not totals — `live.rs` grew by 4 in an
untouched file (see *Run-to-run noise*).

`final2` is the measurement **after** the last `cargo fmt` and after the clippy
fix that followed it; `final.info` (1 031 as well) is the run before that
one-line test edit and is kept for the same reason `tui2/` kept `final2`/`final3`.

`--filter tui/src` is mandatory: the lcov file also carries dependency crates
whose zero rows are not this lane's.

### The denominator excludes `#[ignore]` meters (decided 2026-12-09)

A line is uncovered iff its LCOV record is `DA:<n>,0` **and** it is not inside a
function carrying `#[ignore]`. The four ignored functions in this crate are
benchmarks, not checks:

| function | source span | `DA:0` inside |
|---|---|---:|
| `live.rs::session_rail_cost_meter` | 9677-9740 | 62 |
| `live.rs::workspace_change_cost_meter` | 9746-9798 | 51 |
| `live.rs::a_switched_conversations_first_frame_cost_meter` | 9805-9854 | 36 |
| `git_panel.rs::dump_real_log` | 2029-2042 | 13 |
| **total** | | **162** |

Why: `cargo test` never runs an ignored function, so those lines are `DA:0` by
construction and no test written this lane can move them. Leaving them in makes
the target unreachable rather than unmet — the metric would report 0 % on a line
that is *measured*, only by a different command
(`cargo test -p future-tui --release --lib -- --ignored`). The meters stay in the
source and stay run by that command; they leave the denominator.

Reproduce the exclusion from the lcov file plus the source (no cached numbers —
the script reads both, so a moved meter changes the answer):

```bash
python3 coverage/tools/ignored-lines.py coverage/2026-12/tui5/finalA.info \
        --filter tui/src            # prints the spans above and the 162 total
```

`coverage/` is gitignored, so that script lives with the other lane tools
(`coverage/tools/lcov-missed.py`) rather than in git; both are re-created from a
lane's own recipe when a worktree is fresh.

So every `DA:0` figure quoted in this ledger is **before** the exclusion. The
round-5 number 872 (`coverage/2026-12/tui5/finalA.info`) becomes **710** under
the decision: 872 − 162. A future round quotes both, so the two series are never
compared across the change.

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
| `workbench/live.rs` | 386 | 390 | +4 | B/W5 — **149 of the 390 are `#[ignore]` meters**; the +4 is noise in an untouched file |
| `workbench/run.rs` | 124 | 124 | 0 | B/C — PTY wiring, process lifetimes |
| `workbench/screen.rs` | 84 | 84 | 0 | A/B — overlay arms |
| `workbench/git_panel.rs` | 64 | 53 | **−11** | **O2 resolved** (+12 lines); 36 left are the ignored meter |
| `components/chat_area.rs` | 63 | 63 | 0 | A — rendering arms |
| `rpc/grpc_client.rs` | 48 | 48 | 0 | B — needs a fake agent on a socket |
| `workbench/mod.rs` | 45 | 45 | 0 | A — key/action arms |
| `index.rs` | 39 | 39 | 0 | A/B — index build arms |
| `workbench/workflows.rs` | 30 | 0 | **−30** | **O1 resolved** — `detail_lines` was untested, not dead |
| `workbench/local.rs` | 24 | 24 | 0 | B |
| `lib.rs` | 22 | 22 | 0 | B — entry wiring |
| `terminal.rs` | 22 | 22 | 0 | B/C |
| `subprocess.rs` | 12 | 12 | 0 | B/C — spawn failures |
| `workbench/git.rs` | 13 | 13 | 0 | B |
| `workbench/picker.rs` | 11 | 3 | **−8** | A — row shapes (+3 moved test lines) |
| `terminal_posix.rs` | 10 | 10 | 0 | C — signals/termios |
| `workbench/theme.rs` | 9 | 4 | **−5** | A — token arms; 4 left are assert-message args |
| `stderr_log.rs` | 8 | 8 | 0 | B |
| `workbench/links.rs` | 28 | 8 | **−20** | A, remainder W6/W7 |
| `workbench/image_view.rs` | 7 | 0 | **−7** | A — `Debug` impl |
| `workbench/layout.rs` | 7 | 1 | **−6** | A — `HitMap::len`/`is_empty` |
| `rpc/types.rs` | 6 | 6 | 0 | A |
| `tui.rs` | 6 | 6 | 0 | A — `as_any` impls |
| `settings.rs` | 5 | 5 | 0 | A — `path()` |
| `workbench/ansi.rs` | 5 | 1 | **−4** | A — remainder is the empty-suffix grapheme arm |
| `workbench/i18n.rs` | 22 | 5 | **−17** | A, remainder W8 |
| `clipboard.rs` | 4 | 4 | 0 | B — spawn failure |
| `workbench/launchpad.rs` | 4 | 2 | **−2** | A — 2 left are assert-message args |
| `workbench/panels.rs` | 29 | 4 | **−25** | A, remainder W9 |
| `workbench/preferences.rs` | 4 | 4 | 0 | C (W3) |
| `workbench/widgets.rs` | 4 | 0 | **−4** | A — idle dot, count badge |
| `approval_mode.rs` | 3 | 0 | **−3** | A — the four labels/badges |
| `terminal_image.rs` | 3 | 3 | 0 | C |
| `utils.rs` | 3 | 3 | 0 | A |
| `workbench/mouse.rs` | 3 | 0 | **−3** | A — `is_left_press` on press/drag/release |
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

## O1 and O2 — closed this round (they were "no producer", not "no path")

### O1 — `workbench/workflows.rs::detail_lines` (30 lines) — **closed by a test, not waived**

The old entry argued the `"diff"`/`"worktree"`/`_` arms had no producer, because
the only caller is `workbench/screen.rs:1425` with `Overlay::Approval` and the
Diff/Worktree overlays paint inline. That is true of the *paint path* and it was
the wrong conclusion: `detail_lines` is a `pub` pure formatter over
`WorkbenchData`, and the arms are neither compiler-dead nor unreachable — every
one of them is a function of data the type carries. The question "is the arm
dead?" is answered by whether a caller *can* exist, and the module's own contract
(`pub fn`) says it can.

What the round added (`workflows.rs` tests): approval with and without each body,
the rules table, diff in its four shapes (no view, error, clean, files+patch with
only the selected row marked), worktree empty and current-badged, and an unknown
overlay name. `30 → 0`.

Falsifier that would have kept O1 open: if `detail_lines` were private and its
only caller enumerated the overlay with a `match` that cannot pass `"diff"`, the
arms would be product-dead. It is `pub`, and the enum arms live in the caller,
not in the formatter.

### O2 — `git_panel::stash_detail`'s `.or_else` fallback (12 lines) — **closed: reachable**

The old entry said a non-stash commit cannot be put on `refs/stash` because
`git stash store` validates its argument. That is true of `git stash store` and
false of the reference: `refs/stash` is an ordinary reflog, and

```
git update-ref --create-reflog -m "hand-written entry" refs/stash feature
```

puts a plain commit on `stash@{0}`. Measured on git 2.44:

```
$ git stash show --patch --no-color --no-ext-diff 'stash@{0}'
fatal: 'stash@{0}' is not a stash-like commit      # rc=128  -> the `.or_else`
$ git show --patch --stat --no-color --no-ext-diff 'stash@{0}' --
commit …  feature commit                            # rc=0    -> the fallback body
```

`a_stash_entry_that_is_not_stash_shaped_still_shows_its_patch` builds exactly
that entry in the existing `repo()` fixture and asserts the fallback's lines and
that the refusal never reaches the pane. `12 lines → 0`.

Falsifier that would reopen it: a git that refuses `update-ref --create-reflog`
on `refs/stash`, or that makes `stash show` accept a plain commit. Neither holds
here; the test fails loudly if either changes.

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

## Round 3 — tests added, and what the remaining 1 031 are

**14 new `#[test]` functions, 5 commits** (`c9bc334dc`, `831604c69` amended,
`df76a297d`, `a7d3d5771`, `565af65c4`, `852a65bcf`, `c5de0eb88`):

- `workbench/workflows.rs` — O1: `an_approval_detail_names_the_tool_and_lists_its_rules`,
  `a_diff_detail_says_which_shape_it_is_in`,
  `a_worktree_detail_badges_the_current_tree_and_counts_its_rows`,
  `an_overlay_with_no_detail_body_is_empty`.
- `workbench/git_panel.rs` — O2: `a_stash_entry_that_is_not_stash_shaped_still_shows_its_patch`.
- `approval_mode.rs` — `every_mode_names_itself_its_badge_and_its_wire_value`.
- `workbench/ansi.rs` — `padding_a_styled_row_that_is_too_wide_closes_its_colour`,
  `strong_is_bold_and_the_colour_together`.
- `workbench/layout.rs` — `a_sidebar_that_would_starve_the_conversation_is_dropped`,
  `a_hit_map_counts_only_rects_it_could_resolve`.
- `workbench/mouse.rs`, `workbench/image_view.rs`, `workbench/widgets.rs`,
  `workbench/theme.rs`, `workbench/launchpad.rs`, `workbench/picker.rs`.

No product code changed. `git diff` on the round is `tui/src/**` test modules and
this ledger only.

### The remaining 1 031, by mechanism (not by guess)

| mechanism | where | lines |
|---|---|---:|
| `#[ignore]` cost meters (never run by `cargo test`) | `live.rs:9679-9798, 9807-9854`; `git_panel.rs:2007-2042` | ~185 |
| assert-message arguments (evaluated only when the assertion fails) | `theme.rs:754-755`, `launchpad.rs:633,638`, `git_panel.rs` rows, several `chat_area`/`screen` messages | ~40 |
| `cfg!(windows)` / platform branches | `preferences.rs:969-971` and peers | ~10 |
| entry points that need a process, not a test | `index.rs:957-1011` (CLI body), `lib.rs`, `agent_attach.rs` | ~60 |
| defensive arms: slice-never-empty, index-always-valid, `?`-after-already-failed | `links.rs:171,495`, `panels.rs:562,566,570,897`, `ansi.rs:136` | ~25 |
| RPC/failure surfaces a mock already reaches (unwritten tests) | `live.rs` fusion handlers, `grpc_client.rs` | ~90 |
| seams — see `coverage/2026-12/tui3/seams.md` | `live.rs`/`run.rs` loop clock, PTY exit, git runner | ~120 |
| the rest: single-line event/action arms in `screen.rs`, `chat_area.rs`, `mod.rs` | — | remainder |

The first row is the round's main measurement finding: **185 of 1 031 `DA:0`
lines are inside `#[ignore]` benchmarks**, so the metric as currently defined
cannot reach zero without either excluding ignored functions from the count or
moving the meters out of `#[cfg(test)]`. That is a decision for the goal, and it
is recorded here rather than "fixed" by deleting benchmarks.

**Decided 2026-12-09 — the meters leave the denominator.** See *The denominator
excludes `#[ignore]` meters* near the top. Round 5 re-measured the same question
at 162 lines (62 + 51 + 36 in `live.rs`, 13 in `git_panel.rs`), not 185: the
round-3 figure counted the two `git_panel` spans together and predates a re-anchor.
The exclusion is by source span, recomputed from the lcov file each round, so the
number follows the code rather than the ledger.

### Run-to-run noise, again

`live.rs` went 386 → 390 in a file this round did not touch, at
`898,902,903,908`; `git_panel.rs`'s line numbers below 2000 all shifted by the
28 lines added to its test module, so the old anchors (1282-1295, 1984-1996)
now read at 1327-1340 and 2007-2042. Both are why the numbers above are quoted
per-file and the instruction "compare line sets, not totals" stays in force.

## Round 4 — the 73 lines `seams.md` said needed only tests, and O1/O2 re-verified

Round 4 took `coverage/2026-12/tui3/seams.md` §2 at its word: of the 510 lines
left in `live.rs`/`run.rs`, **73 needed no product surface at all** (36 in
`run.rs`, 37 in `live.rs`), and 149 were `#[ignore]` meters whose zero belongs to
the metric, not to the code. Nothing was carried over: `before.info` was measured
on this round's own start tree (`4c3aadb58`), in this round's worktree.

| | value |
|---|---|
| result file | `/Users/geilige/future-os/coverage/2026-12/tui4/final2.info` |
| counting command | `python3 coverage/tools/lcov-missed.py final2.info --filter tui/src --json final2-missed.json` |
| executable lines (tui/src) | 68 880 |
| hit | 67 952 |
| **DA:0** | **928** |
| line coverage (metric A) | **98.653 %** |
| files with a miss | 41 of 64 |
| baseline (`tui4/before.info`, `4c3aadb58`) | 1 032 DA:0 / 98.492 % |
| this round | **−104 lines** |

Only five files moved (`coverage/2026-12/tui4/table4.py` prints the exact line
sets that left each one):

| file | before | final2 | delta | what |
|---|---:|---:|---:|---|
| `workbench/live.rs` | 390 | **340** | −50 | the three `/fusion` verbs — **all 37 of theirs, 0 left** |
| `workbench/run.rs` | 124 | **92** | −32 | the no-driver git reads — **35 of 36** |
| `workbench/screen.rs` | 84 | **75** | −9 | the repository box's failed-read arm (10 lines) |
| `rpc/grpc_client.rs` | 48 | **36** | −12 | incidental: `prompt`'s `/fusion` capability gate |
| `workbench/local.rs` | 24 | **23** | −1 | incidental |

### `live.rs` — the three `/fusion` verbs (37/37, no product change)

| verb | what the tests pin |
|---|---|
| `/fusion` | the switch is read **before** anything is staged: off is `Key::FusionDisabled` and no draft; on with no subject stages `/fusion ` with the cursor at 8 and sends nothing; on with a subject submits it, which the **client** then gates on `get_fusion_status` (`available: true`) before `prompt` leaves. |
| `/fusion-settings` | no arguments prints what the agent holds (`"enabled": true`, `"revision"`) and adopts the switch; `--disable` is one `update_fusion_settings` whose *answer* is what prints; `--toppings cheese` is `settings_patch_from_args`' own error, reported with no round trip; an agent that refuses is the notice, not a settings page. |
| `/fusion-log` | a two-page walk (`next_offset` from page 1 is the offset of page 2), a stuck cursor that is read once more and then left alone, a page that fails **after** one that worked (reported inside the log the reader has), a page with no `transcript` at all, a JSON transcript that is pretty-printed, and a run the agent does not have. |

`/fusion-log`'s three formerly-open arms (2484-2485, 2496-2497, 2499-2501) were
not code problems: **the mock's answer tables are keyed by command type**, so
every read of a walk returned the same page and neither "the page advanced" nor
"a later page failed" could be expressed. `ApiMock` now also answers by
`(type, offset)` (`grpc_client::tests::api_mock_per_page`, `data_by_page` /
`fail_by_page`), which is what closed them — a test-harness seam, not a product
one.

### `run.rs` — 35 of 36, and the one line that is defensive

The `GitMore` arm (1336-1362) and `open_git_panel`'s `!started` read
(1799-1808) are the path the comments call "never in the running app". They are
reached by building the driver **without** the load channel
(`Driver::attach_at_with(addr, false)`, `attach_conversation_in_without_a_driver`),
not by changing the product: a surface that cannot hand a read over takes it
itself. The fixture is a 250-commit repository written by one `git fast-import`
stream (`COMMIT_LIMIT` is 200, so the panel has a second page to ask for) — a few
hundred `git commit` spawns would have been the reason not to write the test.

`run.rs:1361` is the one line of the 36 still DA:0, and it is the `None` side of
`if let Some(git) = live.git().cloned()`: every producer of `WbAction::GitMore`
(`Workbench::move_git`, the page keys) reads `data.git` first, so no surface can
hand the loop a `GitMore` with no panel installed. **Defensive**; falsifier: any
producer of `GitMore` that does not consult `git.more`.

### The round's cost, stated against itself

15 of the lines that appear in `final2.info` are **assert-message arguments
inside the new tests** (`run.rs` 4906, 4940, 4991, 7031, 7036; `live.rs` 11662,
11675, 12175; `screen.rs` 4647-4648, 4805, 4817, 4842-4843, 4878) — the class the
mechanism table above already counts as "evaluated only when the assertion
fails". So the product-side closure is **119 lines**, of which 104 show as the
net delta.

`screen.rs`'s diff box (`2248-2249` too-short box, `2256-2258` failed read) is
the cheap A-class residue this round did **not** write: the repository box's
failed-read arm was written first because it shares the fixture.

### O1 and O2 — adjudicated on a tree they were not written on

Round 3 closed both by test. Round 4 re-measured them, because "closed" is a
claim about the tree it was closed on, and this tree is two merges later:

| entry | verdict | evidence in `final2.info` |
|---|---|---|
| **O1** `workbench/workflows.rs::detail_lines` (30 lines) | **closed, final — reachable and covered, no waiver** | `workflows.rs` is **absent from the miss list**: 0 DA:0 |
| **O2** `git_panel::stash_detail`'s `.or_else` fallback (12 lines) | **closed, final — reachable and covered, no waiver** | the fallback's lines do not appear; `git_panel.rs`'s 54 residuals are the `#[ignore]` meter (2007, 2030-2042), assert-message arguments and unrelated arms (1327-1329 is `read()`'s failed-git arm, W10's shape) |

Neither entry needs a waiver and neither is re-opened. The falsifiers given in
the round-3 entries stand unchanged: a *private* `detail_lines` whose only
caller cannot pass `"diff"`, and a git that refuses `update-ref --create-reflog`
on `refs/stash`. Both are still false here.

**Corrected:** the round-3 table on this page cited `tui3/final2.info` as the
result file while quoting 1 031; the run that printed 1 031 is `tui3/final.info`
(round 3's own report said so). The row now names it.

### Tests added this round — 5 new functions, 4 commits, no product code

- `workbench/run.rs` — `a_surface_with_no_driver_reads_the_log_and_its_next_page_itself`
  (+ `repo_with_a_long_log`, `Driver::attach_at_with`, `attach_conversation_in_without_a_driver`).
- `workbench/live.rs` — `the_fusion_verb_reads_the_switch_before_it_opens_the_composer`,
  `the_fusion_settings_verb_prints_the_settings_and_sends_a_patch`,
  `the_fusion_log_verb_pages_the_discussion_and_reports_a_refusal` (+ `fusion_settings`, `live_and_seen`).
- `workbench/screen.rs` — `the_repository_box_names_a_missing_repository_and_a_failed_read`.
- `rpc/grpc_client.rs` — `api_mock_per_page` and the `(type, offset)` answer
  tables (test harness only; the plain tables are unchanged and every existing
  test still uses them).

`git diff --stat 4c3aadb58 <round-4 tip>` is four test modules and nothing else.

### Verification

```
cargo fmt -p future-tui --check                            # clean
cargo clippy -p future-tui --all-targets -- -D warnings    # clean
cargo test -p future-tui                                   # twice, consecutively, 0 failed
```

`final2.info` is the run **after** the last commit; `final.info` (the previous
attempt, 934) is kept because it measured the tree before the screen.rs test was
replaced — it is not a number for this round's result.

### Still open in this lane, by mechanism

| item | lines | why it is not closed |
|---|---:|---|
| `#[ignore]` meters (`live.rs` 9679-9854, `git_panel.rs` 2007-2042) | ~185 | the metric counts functions `cargo test` never runs |
| `run.rs:1361` | 1 | defensive: no producer of `GitMore` without a view |
| `screen.rs` diff box 2248-2249, 2256-2258 | 5 | cheap A-class, not written this round |
| `seams.md` S1-S4 (clock, PTY exit, git runner, …) | ~120 | product surface; waiting on the supervisor's decision |
| the rest | — | single-line event/action arms, platform branches, assert-message arguments |

## Round 5 — the residue round 4's table called "cheap A-class", and what is left

Round 5 worked the three rows the round-4 table named as *cheap A-class, not
written this round* (`screen.rs` review box, `chat_area.rs`'s fold and stream
edges, `workbench/mod.rs`'s cursor) plus everything else in those three files
that a key press, or an API call a live run already makes, can reach. No product
code was touched: `git diff --stat 1da54ce14 <round-5 tip>` is three test
modules.

| | value |
|---|---|
| result file | `/Users/geilige/future-os/coverage/2026-12/tui5/finalA.info` |
| counting command | `python3 coverage/tools/lcov-missed.py finalA.info --filter tui/src --json finalA-missed.json` |
| executable lines (tui/src) | 69 165 |
| hit | 68 293 |
| **DA:0** | **872** |
| line coverage (metric A) | **98.739 %** |
| files with a miss | 41 of 64 |
| baseline (`tui4/final2.info`, tree `a37eea767`) | 928 DA:0 / 98.653 % / 68 880 executable |
| this round | **−56 lines** |

The baseline is round 4's run, not a fresh one, and that is checked rather than
assumed: between `a37eea767` and this round's start tree `1da54ce14` the only
change under `tui/` is `links.rs` (−5/+2), and `links.rs` misses **the same
eight lines** in both runs (171, 433, 441, 463-466, 496 — waivers W6/W7). No
baseline line moved for a reason other than this round. `workflows.rs` is still
absent from the miss list (O1 stays closed).

| file | before | finalA | delta | what |
|---|---:|---:|---:|---|
| `components/chat_area.rs` | 63 | **21** | −42 | the transcript's state edges: queue, thought, compact run, opened tree, patch helpers |
| `workbench/mod.rs` | 45 | **37** | −8 | the conversation cursor's two ends, the delete box with no target, `/fusion` in the draft, the rail's page keys without a rail |
| `workbench/screen.rs` | 75 | **69** | −6 | the review box's two empty states, plus `sidebar_rows`' zero-row band |

No other file moved: `live.rs` reads 340 in both runs. (Round 5's aborted
instrumented pass read 334 there — the run-to-run noise this page already
documents. The green run is the one quoted.)

### What the 56 were, and the test that reaches each

| lines | mechanism |
|---|---|
| `chat_area.rs` 2545-2547, 2586-2587, 2593-2594, 2601-2602 | the compact view's run never starts on a row that is not on screen: a message the reading level already folded (`heads[i] != i`), the slice a summary rides on (`folds`), a row under an opened fold's header (`trees`). Two renders at the default level with `ctrl+d` on: one as it settles, one with the reply's process row opened first. |
| `chat_area.rs` 2008, 2021-2025 | `end_thinking` from its three states: no thought at all, a slice still empty (pending flag moved / did not move), prose already written. |
| `chat_area.rs` 1750, 1757, 2812 | a run state naming a card the transcript does not hold, a card leaving the queue (rebuild, not splice), and the splice a queued card refuses. |
| `chat_area.rs` 818, 826, 923-924, 928-929, 962, 973, 980, 1064, 1091 | an `edit` call's arguments: a bad escape skipped rather than fatal, whitespace stepped over before the `:` decides key-or-value, an insertion with no old side, a trailing newline that must not become an empty row, a replacement that replaced itself, and a badge that counts only the side that changed. |
| `chat_area.rs` 3003, 3598-3603, 3289, 3855-3859, 4045 | an opened tree's blank row carries the rail; an opened reasoning block streams through the cache and settles to the same text; a picture in a three-column frame; a `fusion` call names its question; a caption with no file name falls back on the path. |
| `workbench/mod.rs` 1940-1941, 1945 | the conversation cursor dropped when its rows are gone, pulled back when the list got shorter. |
| `workbench/mod.rs` 2502 | `enter` on a delete box whose target is gone: the box closes, nothing is deleted. |
| `workbench/mod.rs` 2293, 2302 | the rail's page keys with the rail not drawn. |
| `workbench/mod.rs` 4322, 4330 | `/fusion <question>` typed into the draft, gated by the switch the agent reported (refusal with the reason / submission). |
| `screen.rs` 2248-2249, 2256-2258 | the review box on a three-row frame (it still closes over its hint) and on a read that failed (git's words are the body). |
| `screen.rs` 1566 | `sidebar_rows`' `area.h == 0`: a three-row frame leaves the rail no rows. Reached by the same test, not aimed at. |

Cost, stated against itself: the round added 285 executable lines (68 880 →
69 165) and **none of them is DA:0** — every new test line runs, so this round
pays no "assert-message argument" tax, unlike rounds 3 and 4. The 56 is
therefore all product-side closure.

### What is left in these three files, and why it is not A-class

`chat_area.rs` 21 and `workbench/mod.rs` 37 remain. Read line by line after this
round they are five kinds, none of them reachable from a keystroke or an API call
the surface already has:

| kind | lines | why not a test |
|---|---|---|
| **defensive duplicates** | `chat_area.rs:3206`, `mod.rs:1479` | two guards for one state, and the outer one always answers first: `rerender_message` refuses a queued card at 2812 (which this round covered), so the guard inside `render_user_message` never runs; the first `Action::Quit` dispatch at 1470 returns before the second at 1479. |
| **no producer** | `chat_area.rs:3696`, `3729`, `3124`, `3153-3154`, `3317-3320`, `3800` | the state cannot be built: `open_tree` has one caller and it passes `RowKind::Process` (never `Burst`); `fold_reply_segment` returns before a fold with no counts, so the empty summary label is unreachable; the surface draws exactly one chip, so the second-chip `position > 0` arm never runs; a markdown link never renders as an empty line; and a tool body drops its blank line, so the empty-row arm (3800) is dead — measured this round, not assumed. |
| **`checked_sub` / index guards** | `chat_area.rs:3071`, `3172`, `mod.rs:1075`, `1386`, `1810`, `1886`, `2049`, `2089`, `2099`, `2116`, `2128`, `2515`, `2844`, `3099`, `3108`, `3156`, `3431`, `3494`, `3508`, `3559`, `3612`, `3822-3823`, `3890`, `4064`, `4072-4073` | each is the "the row / span / region this came from is not there" side of an index whose producer always supplies it. |
| **line-mapping artifact** | `mod.rs:1569` | `match key {` carries no counter of its own; the match runs on every unclaimed chord, which `a_refusal_hands_back_no_edit_no_draft_and_no_switch` sends. Not a code path. |
| **test code** | `chat_area.rs` 4401, 4404, 5467, 5578, 6995, 9165; `mod.rs` 4826, 6153, 6191, 6567, 8368, 9635, 12466, 14802 | assert-message arguments and helper arms inside the tests module. |

`index.rs` (53 DA:0) is still the process entry point — argument parsing, dial,
the `future agent` hand-off — i.e. **B class**, untouched, as round 5 was told to
do.

Not touched either, by instruction: the `#[ignore]` meters (`live.rs`
9679-9854, `git_panel.rs` 2007-2042) and `seams.md` S1-S4.

### Verification

```
cargo fmt -p future-tui --check                            # clean
cargo clippy -p future-tui --all-targets -- -D warnings    # clean, 23.9 s
cargo test -p future-tui                                   # twice, consecutively:
                                                           #   1 974 lib + 24 integration, 0 failed, 4 ignored
                                                           #   18:45:53-18:47:13, 18:47:13-18:49:08
```

Instrumented pass `coverage/2026-12/tui5/run-lane.sh finalA`: tree `b6153c9a9`,
18:39:23 → 18:42:43 (**3 min 20 s** wall clock, `cargo llvm-cov -p future-tui
--no-report -- --skip a_blocked_cleanup_still_exits_on_sigterm`), rc=0,
`1974 lib passed / 0 failed / 4 ignored` and every integration target green.

**One attempt was discarded, not counted.** The first instrumented pass
(`after.log`, 18:26-18:27) died in
`crash::tests::dropping_the_guard_restores_the_hook_that_was_installed_before`
— the pre-existing flake this page already records from round 2 — and because a
failing lib target stops the rest, `cargo test` never ran `driver_run`,
`cli_smoke`, `perf_loop_probe` or `signal_shutdown`. The report it produced read
**1 029** DA:0, and those 101 extra lines are exactly the driver/git fixtures
that never ran (`run.rs` 92 → 182, `live.rs` 340 → 366). It is kept as
`after.info` for the record and is **not** a number for this round; `after2.info`
(18:29-18:31, green) and `finalA.info` (18:39-18:42, green) are.

### Artifacts

`coverage/2026-12/tui5/` — `before-src/` (the three files at `1da54ce14`, so a
before-line list stays readable after this worktree is gone), `run-lane.sh`,
`compare5.py` (compares miss sets by line *content*, so a file whose numbering
shifted by an insertion is not mistaken for a changed one), `table5.py`,
`lines5.py`, `finalA.info` + `-missed.json` + `finalA.log`, `after.info` (the
discarded run), `after2.info`, `final.info`, `REPORT.md`.

### Tests added this round — 17 functions, 5 commits, no product code

- `chat_area.rs` (12): `a_queued_prompt_is_not_a_card_until_its_run_starts`,
  `a_finished_thought_stops_the_stream_and_keeps_written_prose`,
  `the_compact_view_never_runs_through_a_folded_row`,
  `an_opened_reply_tree_is_not_part_of_a_compact_run`,
  `an_edit_call_is_a_patch_only_when_something_changed`,
  `a_patch_badge_counts_only_the_side_that_changed`,
  `a_fusion_call_names_the_question_it_asked`,
  `an_opened_reasoning_block_streams_its_text`,
  `a_tool_body_keeps_the_lines_after_a_paragraph_break`,
  `a_spliced_message_asks_for_a_frame_once`,
  `a_picture_caption_falls_back_on_the_name_and_then_the_path`,
  `a_picture_in_a_narrow_frame_keeps_the_one_column_gutter`.
- `screen.rs` (1): `the_review_box_closes_on_a_short_frame_and_names_a_failed_read`.
- `mod.rs` (4): `the_conversation_cursor_is_pulled_back_or_dropped_when_its_rows_move`,
  `the_delete_box_closes_when_its_target_is_gone`,
  `the_rail_page_keys_answer_nothing_without_a_rail`,
  `a_fusion_prompt_in_the_draft_is_gated_by_the_switch`.

**One test's title was corrected against the measurement.** The body test was
first named "keeps its blank rows blank"; `chat_area.rs:3800` (the empty-row arm)
stayed DA:0, i.e. the body renderer drops the blank line rather than drawing it,
so the name and the comment now say what the renderer does. The line stays open
and is listed above with the other dead arms.

## The metric under the 2026-12-10 rule (`docs/testing/coverage-metric.md`)

This lane used to report `DA:0` over every line in `tui/src` (872) and then, from
2026-12-09, minus the 162 lines inside `#[ignore]` meters (710). Both readings
count test code in the denominator. The unified rule splits the lcov by the code
it belongs to instead, and keeps only the production half:

| | lines |
|---|---:|
| production executable | 30 492 |
| production `DA:0` | **576** |
| production line coverage | **98.111 %** |
| test-only executable (excluded) | 38 673 |
| test-only `DA:0` (excluded, recorded) | 296 |

Recompute (default run only — `cargo test -p future-tui`, which never runs the
meters):

```sh
python3 scripts/coverage/line-classes.py \
    --default coverage/2026-12/tui5/finalA.info --filter tui/src \
    --json coverage/2026-12/tui-metric/metric.json --per-file
```

**The set diff against the old readings.** 872 − 576 = 296 lines left the
denominator, and every one of them is test-only: 162 inside the four `#[ignore]`
spans (the meters this lane already excluded, recomputable with
`coverage/tools/ignored-lines.py`) and 134 inside ordinary `#[cfg(test)]` test
modules. The 162 is therefore a *subset* of the 296, not a separate deduction —
adding them, which the earlier 872 − 162 = 710 arithmetic effectively implied
was correct, double-counts nothing but hides 134 test-module lines in the
metric.

**No production line in this lane depends on an ignored run.** The auxiliary
check ran the four meters under instrumentation
(`cargo llvm-cov -p future-tui --lib --no-report -- --ignored`, 4 passed in
5.13 s, `coverage/2026-12/tui-metric/ignored.info`) and compared it with the
default lcov: `ignored_only_production` is **0**. The meters exercise exactly the
production code the default suite already covers, so rule 2 costs this lane
nothing — unlike host, where the same check names a set of lines.

The remaining 576 are the ledger's per-file entries above; the ledger's older
sections keep their numbers and are now labelled "rule of 2026-12-09" where they
differ.
