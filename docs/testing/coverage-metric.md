# The coverage metric: production lines, the default run

Decided 2026-12-10. It replaces the two ad-hoc readings that had grown apart:
the tui lane excluded `#[ignore]` spans from its denominator, while the host
lane ran its `#[ignore]` harnesses by hand and folded their coverage into the
main number. Both were defensible in isolation and neither was comparable with
the other.

## The rule

1. **The main metric counts production lines only.** `#[cfg(test)]` code (any
   cfg attribute that *requires* `test`, e.g. `#[cfg(all(test, not(miri)))]`),
   test modules, benchmarks and cost meters, and the bodies of `#[ignore]`
   functions are *test-only*: they leave the denominator whether or not a run
   executed them. Test code is not product coverage.
2. **Only the default run feeds the metric.** `cargo test` does not execute an
   `#[ignore]` function, so a production line that only an ignored case reaches
   stays `DA:0` — OPEN, not covered. Running such a case by hand (`--ignored`,
   a real broker, a real relay) is **auxiliary evidence**: it is reported next
   to the metric and never added to it.
3. **Every lane uses this rule.** Waivers still have to name a mechanism, a
   `file:line` and a positive-control test; nothing here relaxes that, and
   nothing here is a way to reach 100% by reclassification.

Two consequences worth stating plainly, because they are what the numbers move:

* Excluding test-only lines *lowers* the absolute number of misses while also
  lowering the denominator. A lane can look "better" without a single test
  having been written. That is the point of the rule — it measures product
  coverage — but any comparison across the 2026-12-10 boundary has to say which
  rule it was measured under.
* A production line that a hand-run ignored case lights up is a **regression in
  the metric** relative to the old reading. The host network family was counted
  that way in rounds 29-30; under this rule those lines are OPEN unless the
  default suite reaches them.

## The classifier

`scripts/coverage/line-classes.py` (tracked, so the numbers can be recomputed on
any machine). It reads the lane's lcov, walks the Rust source it names, and
splits every `DA:` row into production and test-only:

### Which `#[cfg]` spellings are test-only (2026-12-10, second correction)

A cfg attribute is test-only when it can only hold with `test` set: bare
`#[cfg(test)]`, and any nesting of `all(...)` that contains `test` —
`#[cfg(all(test, not(miri)))]` is the spelling that found this. Two spellings
stay **production**, deliberately:

| spelling | verdict | why |
|---|---|---|
| `#[cfg(any(test, feature = "x"))]` | production | compiles in a build without `test` |
| `#[cfg(not(test))]` | production | the non-test build is the only one it serves |

Erring toward production keeps the denominator larger, never smaller.

The rest lane's round 12 found the gap: `remote-client/src/session.rs` gates its
module `#[cfg(all(test, not(miri)))]`, `gtk`-free, and the classifier — which
matched bare `#[cfg(test)]` only — read 232 lines of that test module as
product code. Re-measuring the archived lcov with the corrected classifier moved
every lane the same direction it should (test lines out, misses unchanged unless
a dark line was itself test code):

| lane | snapshot | production miss / exec, before | after | delta |
|---|---|---:|---:|---:|
| remote-client | rest r12 `final.info` | 231 / 3 437 | 231 / **3 205** | exec −232 |
| tauri | tauri r12 `final.info` | 431 / 6 308 | **422** / **5 603** | miss −9, exec −705 |
| tui | `tui5/finalA.info` | 576 / 30 492 | 576 / **30 446** | exec −46 |
| agent | `agent2r34b/final34b.info` | 1 431 / 51 718 | **1 428** / 51 696 | miss −3, exec −22 |
| host | host r34 `default.info` | 2 152 / 36 168 | 2 152 / 36 168 | none |
| remote-server | rest r12 | 514 / 7 653 | 514 / 7 653 | none |
| web | `web7/final5/raw` | 179 / 20 164 | 179 / 20 164 | none |

The nine tauri and three agent misses were dark lines *inside* test modules —
test code that a lane had been carrying as product debt. The lanes with no
delta had no such spelling, which is the negative control: the correction
changes exactly the files that use it.

A second defect surfaced while measuring it: the classifier walks attributes a
*run* at a time (so a multi-line cfg is read whole), and the first version
checked only the run's first line for `#[ignore]`. `#[test]` followed by
`#[ignore]` therefore stopped counting as ignored, which put 199 host rows back
into the metric. The run is now searched in full, and the self-test's fixture
carries `#[test]` **before** `#[ignore]` so that regression fails the check.

```sh
# the metric (default run only)
python3 scripts/coverage/line-classes.py \
    --default coverage/2026-12/host-metric/default.info \
    --filter host/src --repo <a checkout of the measured SHA> \
    --json coverage/2026-12/host-metric/metric.json --per-file

# the auxiliary evidence: which production lines only the ignored run reached
python3 scripts/coverage/line-classes.py \
    --default coverage/2026-12/host-metric/default.info \
    --with-ignored coverage/2026-12/host39/ledger.info \
    --filter host/src --repo <a checkout of the measured SHA> \
    --json coverage/2026-12/host-metric/ignored-only.json
```

`--repo` matters: the classifier reads *source*, so it must read the tree the
run measured, not whatever the checkout has become. Pointing it at a tree that
moved after the run shifts the count (it cost 3 lines and 43 executable lines in
the host re-anchor).

`--filter` matches the lcov `SF:` path as a substring, exactly like
`lcov-missed.py`. `SF:` paths point at whatever tree the run measured, so the
tool re-anchors them on the filter prefix before reading the source.

A *test-only span* is the region from a `#[cfg(test)]` attribute through the end
of the item it decorates (brace-matched; a bodyless `mod foo;` ends at its
semicolon), and likewise from any `#[ignore]` attribute. Everything else is
production.

### `#[cfg(any(test, feature = "test-support"))]` is not test-only

Decided 2026-12-10 (campaign ruling, rest lane round 9). The classifier treats
`#[cfg(test)]` as test-only, and that is right for code compiled only into a test
build. A line behind `#[cfg(any(test, feature = "test-support"))]` is different:
`test-support` is part of the crate's shipping surface — a consumer that enables
it compiles that code into the product, and the desktop app does. Such a line is
therefore a **production line** and stays in the denominator.

What follows:

* A line reachable *only* under the feature is not quietly excluded. It is a
  **class-C waiver**: mechanism "only compiles under the `test-support` feature,
  and no production call site reaches it", with `file:line` and the positive
  control (a real caller, or the test that proves the behaviour) named.
* Calling a `*_for_test` forwarder from the lane to make such a line execute is
  **coverage theatre**, not coverage: it moves the record without measuring
  product behaviour. The admissible ways out are a real production caller (the
  `future-host` lane) or deleting the seam after a workspace-wide grep for
  callers.

## The check is falsifiable

`--self-test` builds two synthetic files and asserts both halves of the rule; it
prints `self-test ok` and exits 0 only when the classifier gets both right:

```sh
python3 scripts/coverage/line-classes.py --self-test
```

1. A production line that only the ignored case reached (`DA:0` in the default
   run, `DA:1` in the with-ignored run) must stay in `missed_lines`, and must be
   listed under `ignored_only_production`.
2. An ignored test's own body (`#[ignore] fn a_meter()`) must land in
   `test_only_missed_lines` and must **not** appear in `missed_lines`.

Both were verified by mutation, not just by the green run: with the classifier
patching `test_only_spans` to return nothing, the self-test fails with "ignored
fn body line 23 was not classified test-only"; with it folding the with-ignored
hits into the default run, it fails with "production line 4 reached only by an
ignored case was counted as covered". A check that cannot fail for the two
misclassifications it exists to catch is not a check.

## Lane numbers under this rule

The two lanes that had grown apart are re-anchored; each ledger carries the run
recipe and the set diff.

| lane | old reading | metric (production `DA:0`) | production executable | coverage | test-only excluded | ignored-only production |
|---|---|---:|---:|---:|---:|---:|
| host (`46a80ec12`) | 1 346 (mixed run, all lines) | **2 208** | 36 135 | 93.890 % | 988 | 1 300 |
| tui (`tui5/finalA.info`) | 872 all lines / 710 minus meters | **576** | 30 492 | 98.111 % | 296 | 0 |

Host's number goes **up** because 1 300 production lines the round-29 hand-run
ignored cases lit up are OPEN in the default suite — that is rule 2 working, not
a regression. tui's number goes **down** because 296 of its 872 were test code,
162 of them the meters it had already excluded and 134 ordinary test-module
lines that the old arithmetic left in.

Lanes not yet re-anchored (agent, rest, cli, tauri, web, mobile) keep their
previous numbers, labelled with the rule they were measured under; they adopt
this one at their next round, and a cross-lane total must not mix the two.
