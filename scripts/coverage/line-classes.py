#!/usr/bin/env python3
"""Split a lane's lcov into test-only and production lines, and count the
production lines that only an `#[ignore]` run ever reached.

The rule this implements (decided 2026-12-10, `docs/testing/coverage-metric.md`):

* The **main metric** measures production code reached by the tests the default
  run executes. `#[cfg(test)]` code (any cfg that *requires* `test`, e.g.
  `#[cfg(all(test, not(miri)))]`), test modules, benchmarks and cost meters,
  and the bodies of `#[ignore]` functions are **test-only**: they leave the
  denominator whether or not they were executed.
* A **production line** that only an `#[ignore]` / `--include-ignored` run
  reaches stays `DA:0` in the main metric. Running such a case by hand is
  auxiliary evidence, reported separately — never folded into the metric.

The same rule, expressed for a TypeScript lane (vitest/lcov, no `#[cfg(test)]`
as the unit): there, test code is a *whole file*, so `*.test.ts(x)`,
`*.spec.ts(x)`, anything under a `__tests__/` or `__mocks__/` directory, and the
`test/` support directory beside the sources are test-only in full — every line
they carry leaves the denominator. A production `.ts`/`.tsx` file has no
test-only span, so all of its lines stay in.

So the tool takes the lane's **default** run (which never executes ignored
tests) as the metric, and optionally the **with-ignored** run to name the
production lines the ignored run alone reaches.

Usage:

    python3 coverage/tools/line-classes.py --default d.info [--with-ignored w.info] \
        --filter host/src [--json out.json] [--per-file]

    python3 coverage/tools/line-classes.py --self-test      # falsifiable check

`--filter` matches the lcov `SF:` path as a substring, exactly as
`lcov-missed.py` and `ignored-lines.py` do. The source is re-anchored on the
filter prefix, because `SF:` paths point at whatever tree the run measured.
"""

from __future__ import annotations

import argparse
import collections
import json
import re
import sys
import tempfile
from pathlib import Path

ATTR_CFG = re.compile(r"#\[\s*cfg\s*\(")
ATTR_IGNORE = re.compile(r"^\s*#\[ignore", re.M)
ATTR_ITEM = re.compile(r"^\s*(pub(\([^)]*\))?\s+)?(async\s+)?(unsafe\s+)?"
                       r"(mod|fn|impl|struct|enum|union|trait|const|static|type|use)\b")

TS_SUFFIXES = (".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs")
# A test *module* (`.test.ts`) or a test *directory* (`__tests__/`, `__mocks__/`).
TS_TEST_FILE = re.compile(r"(^|/)(__tests__|__mocks__)/|\.(test|spec)\.[cm]?[jt]sx?$")
# The support directory beside the sources (`src/test/**`): setup files, render
# helpers, fixtures — test code that no product import reaches.
TS_TEST_DIR = re.compile(r"^(?:src/)?test/")


def ts_test_only(rel: str) -> bool:
    """True when the whole TypeScript file at repo-relative `rel` is test code."""
    return bool(TS_TEST_FILE.search(rel) or TS_TEST_DIR.match(rel))


def _cfg_args(expr: str) -> list[str]:
    """Top-level comma-separated arguments of an already-unwrapped cfg body."""
    args: list[str] = []
    depth = 0
    cur = ""
    for ch in expr:
        if ch in "([":
            depth += 1
        elif ch in ")]":
            depth -= 1
        if ch == "," and depth == 0:
            args.append(cur.strip())
            cur = ""
        else:
            cur += ch
    if cur.strip():
        args.append(cur.strip())
    return args


def _cfg_requires_test(expr: str) -> bool:
    """True when the predicate can only hold with `test` set.

    `test` is required under `all(test, ...)` and under any nesting of `all`.
    Under `any(test, feature = "x")` it is optional — the item also compiles in
    a production build — and under `not(test)` it is excluded, so both stay
    production. Erring that way keeps the denominator larger, never smaller.
    """
    expr = expr.strip()
    if expr == "test":
        return True
    if expr.startswith("all(") and expr.endswith(")"):
        return any(_cfg_requires_test(a) for a in _cfg_args(expr[4:-1]))
    return False


def cfg_is_test_only(attr: str) -> bool:
    """True when a `#[cfg(...)]` attribute requires `test` (so: test-only code).

    Covers `#[cfg(test)]`, `#[cfg(all(test, not(miri)))]` and friends. Bare
    `#[cfg(test)]` was the only accepted spelling until a rest-lane round found
    a `#[cfg(all(test, not(miri)))]` test module counted as production code.
    """
    m = ATTR_CFG.search(attr)
    if not m:
        return False
    i = m.end()
    depth = 1
    body = ""
    while i < len(attr) and depth:
        ch = attr[i]
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                break
        body += ch
        i += 1
    return _cfg_requires_test(body)


def _attr_run(lines: list[str], start: int) -> tuple[str, int]:
    """Text of the attribute run beginning at `start`, and the index after it.

    Multi-line attributes (`#[cfg(all(\n    test,\n    not(miri),\n))]`) are
    accumulated until their brackets balance, so the predicate is read whole.
    """
    text = ""
    i = start
    while i < len(lines) and lines[i].lstrip().startswith("#["):
        text += lines[i] + "\n"
        while text.count("[") > text.count("]") and i + 1 < len(lines):
            i += 1
            text += lines[i] + "\n"
        i += 1
    return text, i


def _brace_region(lines: list[str], start: int) -> tuple[int, int]:
    """0-based `[start, end]` for the item whose attributes begin at `start`."""
    i = start
    while i < len(lines) and lines[i].lstrip().startswith("#["):
        i += 1
    if i >= len(lines):
        return start, len(lines) - 1
    # A module declaration is a single line ending in `;`.
    depth = 0
    j = i
    while j < len(lines):
        s = lines[j]
        for ch in s:
            if ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    return start, j
        if depth == 0 and ";" in s and ("{" not in s):
            return start, j  # `mod foo;` / a bodyless item
        j += 1
    return start, len(lines) - 1


def test_only_spans(path: Path) -> list[tuple[int, int]]:
    """1-based inclusive spans of test-only items and `#[ignore]` fns."""
    lines = path.read_text(encoding="utf-8").split("\n")
    spans: list[tuple[int, int]] = []
    i = 0
    while i < len(lines):
        if not lines[i].lstrip().startswith("#["):
            i += 1
            continue
        run, after = _attr_run(lines, i)
        # `#[ignore]` may sit after other attributes (`#[test]\n#[ignore]`), so the
        # whole run is searched, not just its first line.
        if cfg_is_test_only(run) or ATTR_IGNORE.search(run):
            a, b = _brace_region(lines, i)
            spans.append((a + 1, b + 1))
        i = after
    return spans


def classes(path: Path, lines: list[int]) -> tuple[list[int], list[int]]:
    """(production line numbers, test-only line numbers) among `lines`."""
    spans = test_only_spans(path)
    prod, test = [], []
    for n in lines:
        (test if any(a <= n <= b for a, b in spans) else prod).append(n)
    return prod, test


def read_lcov(lcov: Path, filt: str) -> dict[str, dict[int, int]]:
    """`SF:` path -> {line: hits}, restricted to `filt`."""
    per: dict[str, dict[int, int]] = collections.defaultdict(dict)
    cur: str | None = None
    for line in lcov.read_text(encoding="utf-8").split("\n"):
        if line.startswith("SF:"):
            cur = line[3:].strip()
        elif line.startswith("DA:") and cur and filt in cur:
            parts = line[3:].split(",")
            try:
                per[cur][int(parts[0])] = int(parts[1])
            except (ValueError, IndexError):
                continue
    return dict(per)


def by_identity(per: dict[str, dict[int, int]], filt: str) -> dict[str, dict[int, int]]:
    """Re-key `SF:` paths on `<filter>/<rel>`, so two runs that measured
    different trees (this checkout, a worktree, a temp dir) line up."""
    marker = filt.rstrip("/") + "/"
    out: dict[str, dict[int, int]] = {}
    for sf, hits in per.items():
        idx = sf.rfind(marker)
        key = filt.rstrip("/") + "/" + sf[idx + len(marker):] if idx >= 0 else sf
        out.setdefault(key, {}).update(hits)
    return out


def anchor(sf: str, filt: str, repo: Path) -> Path | None:
    marker = filt.rstrip("/") + "/"
    idx = sf.rfind(marker)
    if idx >= 0:
        cand = repo / filt / sf[idx + len(marker):]
        if cand.is_file():
            return cand
    return Path(sf) if Path(sf).is_file() else None


def report(lcov: Path, filt: str, repo: Path, with_ignored: Path | None,
           per_file: bool) -> dict:
    default = read_lcov(lcov, filt)
    others = by_identity(read_lcov(with_ignored, filt), filt) if with_ignored else {}
    out = {
        "filter": filt,
        "default_lcov": str(lcov),
        "with_ignored_lcov": str(with_ignored) if with_ignored else None,
        "production_exec": 0,
        "production_missed": 0,
        "test_only_exec": 0,
        "test_only_missed_excluded": 0,
        "ignored_only_production": [],
        "files": {},
    }
    for sf, hits in sorted(default.items()):
        src = anchor(sf, filt, repo)
        if src is None:
            continue
        rel = str(src.relative_to(repo)) if str(src).startswith(str(repo)) else sf
        if src.suffix == ".rs":
            prod, test = classes(src, sorted(hits))
        elif src.suffix in TS_SUFFIXES:
            # No `#[cfg(test)]` in TypeScript: the file is the unit.
            numbers = sorted(hits)
            prod, test = ([], numbers) if ts_test_only(rel) else (numbers, [])
        else:
            # The `.exp`-style pseudo files llvm-cov emits carry no source.
            continue
        out["production_exec"] += len(prod)
        out["test_only_exec"] += len(test)
        pm = [n for n in prod if hits[n] == 0]
        tm = [n for n in test if hits[n] == 0]
        out["production_missed"] += len(pm)
        out["test_only_missed_excluded"] += len(tm)
        only = []
        ident = filt.rstrip("/") + "/" + sf[sf.rfind(filt.rstrip("/") + "/") + len(filt.rstrip("/")) + 1:] \
            if (filt.rstrip("/") + "/") in sf else sf
        if ident in others:
            only = [n for n in prod if hits[n] == 0 and others[ident].get(n, 0) > 0]
        out["files"][rel] = {
            "production_exec": len(prod),
            "production_missed": len(pm),
            "test_only_exec": len(test),
            "test_only_missed_excluded": len(tm),
            "missed_lines": pm,
            "test_only_missed_lines": tm,
            "ignored_only_lines": only,
        }
        for n in only:
            out["ignored_only_production"].append({"file": rel, "line": n})
    if per_file:
        ranked = sorted(out["files"].items(), key=lambda kv: -kv[1]["production_missed"])
        for rel, f in ranked[:25]:
            if f["production_missed"]:
                print(f"{f['production_missed']:5d}  {rel}")
    print(f"production  : {out['production_missed']} missed / {out['production_exec']} executable")
    print(f"test-only   : {out['test_only_missed_excluded']} missed / {out['test_only_exec']} executable (excluded)")
    if not out["files"]:
        # A `--repo` that is not the tree the run measured anchors nothing, and
        # "0 missed / 0 executable" would read as perfect coverage. Say so.
        print(f"error: no lcov record under --filter {filt!r} was found in --repo "
              f"{repo}; the filter path is relative to that tree", file=sys.stderr)
    if with_ignored:
        n = len(out["ignored_only_production"])
        print(f"ignored-only: {n} production line(s) reached only by the ignored run (kept DA:0)")
        for row in out["ignored_only_production"][:20]:
            print(f"    {row['file']}:{row['line']}")
    return out


# --------------------------------------------------------------------------
# Self-test: two fixtures, each of which must produce the OPPOSITE verdict if
# the classifier mislabels it. Run with --self-test.
# --------------------------------------------------------------------------

FIXTURE_SRC = '''\
pub fn production() -> u32 {
    let a = 1;
    let b = 2;
    let c = 3;
    let d = 4;
    a + b + c + d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_case() {
        assert_eq!(production(), 10);
    }

    #[ignore = "meter, not a check"]
    fn a_meter() {
        let meter = production();
        assert_eq!(meter, 10);
    }

    #[test]
    #[ignore = "needs a relay"]
    fn an_ignored_case() {
        assert_eq!(production(), 10);
    }
}

#[cfg(all(test, not(miri)))]
mod non_miri_tests {
    fn a_fixture_only_for_tests() -> u32 {
        7
    }
}

#[cfg(any(test, feature = "instrumented"))]
pub fn also_ships_when_the_feature_is_on() -> u32 {
    8
}
'''

def _line_of(needle: str, nth: int = 1) -> int:
    """1-based line of the `nth` occurrence of `needle` in FIXTURE_SRC.

    The line map used to be written out by hand beside the fixture, and it had
    drifted: two constants pointed at blank lines inside `mod tests`, so both
    "must be test-only" checks passed for a reason that had nothing to do with
    the case they claimed to test. Deriving them keeps the check pointed at the
    line it names.
    """
    hits = [i for i, l in enumerate(FIXTURE_SRC.split("\n"), 1) if needle in l]
    if len(hits) < nth:
        raise SystemExit(f"self-test fixture lost the line {needle!r}")
    return hits[nth - 1]


PRODUCTION_LINE = _line_of("let c = 3;")
DEFAULT_CASE_LINE = _line_of("assert_eq!(production(), 10);", 1)
METER_BODY_LINE = _line_of("let meter = production();")
IGNORED_CASE_LINE = _line_of("assert_eq!(production(), 10);", 2)
ALL_TEST_LINE = _line_of("        7")
ANY_TEST_LINE = _line_of("    8")


def self_test(repo: Path) -> int:
    tmp = Path(tempfile.mkdtemp(prefix="line-classes-"))
    (tmp / "src").mkdir()
    src = tmp / "src" / "lib.rs"
    src.write_text(FIXTURE_SRC, encoding="utf-8")

    def lcov(name: str, hits: dict[int, int]) -> Path:
        p = tmp / name
        body = "".join(f"DA:{n},{h}\n" for n, h in sorted(hits.items()))
        p.write_text(f"TN:\nSF:{src}\n{body}end_of_record\n", encoding="utf-8")
        return p

    # The default run never executes an ignored case, so line 4 is dark and the
    # ignored bodies are dark too. The with-ignored run lights line 4.
    default = lcov("default.info", {
        PRODUCTION_LINE: 0,
        PRODUCTION_LINE + 1: 1,
        DEFAULT_CASE_LINE: 3,
        METER_BODY_LINE: 0,
        IGNORED_CASE_LINE: 0,
        IGNORED_CASE_LINE + 1: 0,
    })
    with_ign = lcov("ignored.info", {
        PRODUCTION_LINE: 2,
        PRODUCTION_LINE + 1: 1,
        DEFAULT_CASE_LINE: 3,
        METER_BODY_LINE: 1,
        IGNORED_CASE_LINE: 1,
        IGNORED_CASE_LINE + 1: 1,
    })

    got = report(default, "src", tmp, with_ign, per_file=False)
    row = got["files"]["src/lib.rs"]
    failures: list[str] = []

    # (1) A production line reached only by an ignored test must stay missed.
    if PRODUCTION_LINE not in row["missed_lines"]:
        failures.append(
            f"production line {PRODUCTION_LINE} reached only by an ignored case was "
            "counted as covered — the metric must keep it DA:0")
    if not got["ignored_only_production"]:
        failures.append("the ignored-only production line was not reported separately")

    # (2) An ignored test's own body must be test-only, hence excluded.
    if METER_BODY_LINE not in row["test_only_missed_lines"]:
        failures.append(
            f"ignored fn body line {METER_BODY_LINE} was not classified test-only")
    if METER_BODY_LINE in row["missed_lines"]:
        failures.append(
            f"ignored fn body line {METER_BODY_LINE} leaked into the production metric")
    # A negative control: an ordinary `#[test]` body is test-only as well.
    prod17, test17 = classes(src, [DEFAULT_CASE_LINE])
    if test17 != [DEFAULT_CASE_LINE] or prod17:
        failures.append("the default case body was not recognised as test code")
    # `#[cfg(all(test, _))]` requires `test`, so it is test-only too...
    prod35, test35 = classes(src, [ALL_TEST_LINE])
    if test35 != [ALL_TEST_LINE] or prod35:
        failures.append(
            f"`#[cfg(all(test, not(miri)))]` line {ALL_TEST_LINE} was counted as "
            "production code")
    # ...but `#[cfg(any(test, feature = ...))]` compiles without `test`, so the
    # fixture must stay in the denominator: excluding it would shrink the metric.
    prod41, test41 = classes(src, [ANY_TEST_LINE])
    if prod41 != [ANY_TEST_LINE] or test41:
        failures.append(
            f"`#[cfg(any(test, feature = ...))]` line {ANY_TEST_LINE} was excluded "
            "as test-only")
    # And a covered production line must not be reported as missed.
    if PRODUCTION_LINE + 1 in row["missed_lines"]:
        failures.append("a covered production line was reported as missed")
    if got["production_exec"] != 2:
        failures.append(f"production denominator is {got['production_exec']}, expected 2")

    if failures:
        print("SELF-TEST FAILED")
        for f in failures:
            print("  -", f)
        return 1
    print("self-test ok: ignored-only production line stays DA:0 (and is listed "
          "separately); ignored fn body is test-only and excluded")
    return 0


TS_FIXTURE = {
    # production: one dark line (2) and two covered ones
    "src/lib/theme.ts": {1: 4, 2: 0, 3: 4},
    # a test module: every line is test code, and dark here
    "src/lib/theme.test.ts": {1: 0, 2: 0, 3: 0},
    # a test directory
    "src/__tests__/helper.ts": {1: 0, 2: 0},
    # the support directory beside the sources
    "src/test/i18nTestSetup.ts": {1: 0},
}


def ts_self_test() -> int:
    """The TypeScript half of the rule: test files leave the denominator whole.

    Falsifiable in one direction only, which is the direction that matters: if
    the file classifier returned False, the test files would be counted as
    production and the dark lines inside them would land in `missed_lines` — the
    failure below fires exactly then.
    """
    tmp = Path(tempfile.mkdtemp(prefix="line-classes-ts-"))
    for rel in TS_FIXTURE:
        p = tmp / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text("// fixture source; only the lcov line map matters\n" * 8,
                     encoding="utf-8")
    body = ""
    for rel, hits in TS_FIXTURE.items():
        body += f"SF:{tmp / rel}\n"
        body += "".join(f"DA:{n},{h}\n" for n, h in sorted(hits.items()))
        body += "end_of_record\n"
    lcov = tmp / "ts.info"
    lcov.write_text("TN:\n" + body, encoding="utf-8")

    got = report(lcov, "src/", tmp, None, per_file=False)
    prod_row = got["files"]["src/lib/theme.ts"]
    test_row = got["files"]["src/lib/theme.test.ts"]
    failures: list[str] = []
    if prod_row["production_missed"] != 1:
        failures.append(
            f"the production file reports {prod_row['production_missed']} missed, expected 1")
    if test_row["production_exec"] != 0:
        failures.append("a `.test.ts` file was counted as production code")
    if test_row["test_only_missed_lines"] != [1, 2, 3]:
        failures.append(
            f"`theme.test.ts` test-only lines are {test_row['test_only_missed_lines']}, "
            "expected [1, 2, 3]")
    for rel in ("src/__tests__/helper.ts", "src/test/i18nTestSetup.ts"):
        if got["files"][rel]["production_exec"] != 0:
            failures.append(f"{rel} was counted as production code")
    if got["production_exec"] != 3:
        failures.append(f"production denominator is {got['production_exec']}, expected 3")
    if got["test_only_exec"] != 6:
        failures.append(f"test-only denominator is {got['test_only_exec']}, expected 6")

    if failures:
        print("TS SELF-TEST FAILED")
        for f in failures:
            print("  -", f)
        return 1
    print("ts self-test ok: `.test.ts`, `__tests__/` and `test/` files are test-only "
          "in full; a production `.ts` keeps its dark line in the metric")
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--default", help="lcov of the default run (no ignored tests)")
    ap.add_argument("--with-ignored", help="lcov of a run that executed ignored cases")
    ap.add_argument("--filter", default="src")
    ap.add_argument("--json")
    ap.add_argument("--per-file", action="store_true")
    ap.add_argument("--repo", help="the tree the run measured (default: this checkout)")
    ap.add_argument("--self-test", action="store_true")
    args = ap.parse_args()
    repo = Path(args.repo).resolve() if args.repo else Path(__file__).resolve().parents[2]

    if args.self_test:
        return self_test(repo) or ts_self_test()
    if not args.default:
        ap.error("--default is required (or use --self-test)")

    out = report(Path(args.default), args.filter, repo,
                 Path(args.with_ignored) if args.with_ignored else None,
                 args.per_file)
    if args.json:
        Path(args.json).write_text(json.dumps(out, indent=1, ensure_ascii=False) + "\n",
                                   encoding="utf-8")
    return 0 if out["files"] else 2


if __name__ == "__main__":
    sys.exit(main())
