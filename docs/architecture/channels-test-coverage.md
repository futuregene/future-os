# Channel framework test coverage

This page describes how to measure and review `future-channel` coverage. The [channel test ledger](../testing/module-channels.md) owns run identities, per-line evidence and waivers. Do not maintain a second list of line numbers here.

## Reading historical measurements

- The Windows run in §1 of the ledger used llvm-cov JSON `summary.lines`. The scripts below count LCOV `DA:<line>,0` instead. A line that ran can still have a missed region, so do not compare the totals directly.
- The macOS arm64 run on 2026-10-16 initially left 24 lines. Counterexamples and tests covered 16 of them, leaving 8 (§10.4 and §10.7). That result belongs to the measured revision, not the current branch.

## Reproducing a measurement

```bash
bash scripts/measure/chan-cov.sh                          # whole crate: report + missed list
bash scripts/measure/chan-cov.sh --check FILE [FILE...]    # fail if a named file has an uncovered line
python3 scripts/measure/chan-missed.py [substring]        # grouped list of uncovered lines
python3 scripts/measure/show-lines.py FILE LINE [LINE...] # print the lines with context
```

The script sanitises the environment (`CARGO_HOME`, `CARGO_TARGET_DIR`, `HOME`)
and takes an exclusive lock: a leaked variable changes the instrumented unit
hash and llvm-cov then reports every line as never executed, and concurrent
instrumented runs thrash the machine.

## Reviewing a gap

A test should fail if the behaviour breaks. Try to construct a counterexample before accepting a waiver. Record the revision, platform, metric, command and branch, distinguishing four cases:

- `platform-unmeasured`: the platform excludes a path, such as the non-macOS iMessage branch.
- `unreachable-by-construction`: identify the type or control-flow invariant that prevents execution.
- `unreachable-in-this-environment`: name the missing prerequisite and check whether an isolated process or fake service could supply it.
- `attribution-artifact`: show execution evidence and assertions for the adjacent region. A closing brace alone is not evidence.

For example, the [webhook exhaustion test](../../channels/tests/webhook_emfile.rs) isolates descriptor limits in a separate test process. The [iMessage send test](../../channels/tests/imessage_send_success.rs) substitutes a fake `osascript` without sending a real message.

## Keeping the guard testable

`start_all` decides each registered channel's fate in `entry_action`, which
takes a definition rather than reaching into the registry. That is what lets a
test exercise "enabled but not built is reported, not silently skipped" without
the build having to ship a planned channel:
`an_enabled_channel_that_is_not_built_is_reported_and_skipped` constructs one.

`pump_lines` takes any `BufRead`, so its read-error arm is covered by
`a_read_error_ends_the_pump_instead_of_retrying_it` rather than by breaking the
test's own stdin.
