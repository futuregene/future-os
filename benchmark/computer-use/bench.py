#!/usr/bin/env python3
"""Unified Computer Use component benchmark and A/B comparison runner.

The runner has no third-party dependencies.  It builds and runs the Rust
example `computer-use-helper/native/examples/cua_bench.rs` (real `App` + mock
backend, no desktop or model), summarizes raw latency samples into JSON and
Markdown reports, freezes a baseline report, compares a fresh run against that
baseline, and runs a randomized/interleaved paired A/B across git refs.

Run `python3 benchmark/computer-use/bench.py --help` or read
`benchmark/computer-use/README.md` for the full workflow.
"""

from __future__ import annotations

import argparse
import datetime as _dt
import io
import json
import math
import os
import platform
import random
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path

SCHEMA_COMPONENT = "future.cua.component.v1"
SCHEMA_REPORT = "future.cua.report.v1"
SCHEMA_COMPARE = "future.cua.compare.v1"
SCHEMA_AB = "future.cua.ab.v1"
BENCHMARK_NAME = "computer-use-helper-native"

BENCH_DIR = Path(__file__).resolve().parent
REPO_ROOT = BENCH_DIR.parents[1]
if str(BENCH_DIR) not in sys.path:
    sys.path.insert(0, str(BENCH_DIR))
import matrix as cua_matrix  # noqa: E402
EXAMPLE_REL = Path("computer-use-helper/native/examples/cua_bench.rs")
EXAMPLE_PATH = REPO_ROOT / EXAMPLE_REL
DEFAULT_BASELINE = BENCH_DIR / "baselines" / "857f70266-baseline.json"
LOCAL_DIR = BENCH_DIR / ".local"
PINNED_TOOLCHAIN = "1.99.1"


# ---------------------------------------------------------------------------
# Statistics and comparison primitives (pure, self-tested)
# ---------------------------------------------------------------------------


def percentile(values, q):
    """Linear-interpolation percentile (same convention as numpy default)."""
    if not values:
        return None
    ordered = sorted(float(value) for value in values)
    if len(ordered) == 1:
        return ordered[0]
    position = (len(ordered) - 1) * float(q)
    lower = int(math.floor(position))
    upper = int(math.ceil(position))
    if lower == upper:
        return ordered[lower]
    weight = position - lower
    return ordered[lower] * (1.0 - weight) + ordered[upper] * weight


def summarize_samples_ns(samples):
    if not samples:
        return {
            "n": 0,
            "p50_ms": None,
            "p95_ms": None,
            "mean_ms": None,
            "min_ms": None,
            "max_ms": None,
        }
    values = [float(sample) for sample in samples]
    return {
        "n": len(values),
        "p50_ms": percentile(values, 0.50) / 1_000_000.0,
        "p95_ms": percentile(values, 0.95) / 1_000_000.0,
        "mean_ms": (sum(values) / len(values)) / 1_000_000.0,
        "min_ms": min(values) / 1_000_000.0,
        "max_ms": max(values) / 1_000_000.0,
    }


def bootstrap_ratio_cis(
    baseline_samples, candidate_samples, seed, resamples=1000, alpha=0.05
):
    """Bootstrap 95% CIs for candidate/baseline P50 and P95 ratios."""
    if not baseline_samples or not candidate_samples:
        return {
            "p50_ci95": None,
            "p95_ci95": None,
            "resamples": 0,
        }
    rng = random.Random(seed)
    base = [float(sample) for sample in baseline_samples]
    cand = [float(sample) for sample in candidate_samples]
    nb, nc = len(base), len(cand)
    p50_ratios = []
    p95_ratios = []
    for _ in range(max(1, resamples)):
        sample_b = [base[rng.randrange(nb)] for _ in range(nb)]
        sample_c = [cand[rng.randrange(nc)] for _ in range(nc)]
        b50 = percentile(sample_b, 0.50)
        b95 = percentile(sample_b, 0.95)
        c50 = percentile(sample_c, 0.50)
        c95 = percentile(sample_c, 0.95)
        if b50:
            p50_ratios.append(c50 / b50)
        if b95:
            p95_ratios.append(c95 / b95)
    lo_q = alpha / 2.0
    hi_q = 1.0 - alpha / 2.0
    return {
        "p50_ci95": [
            percentile(p50_ratios, lo_q),
            percentile(p50_ratios, hi_q),
        ]
        if p50_ratios
        else None,
        "p95_ci95": [
            percentile(p95_ratios, lo_q),
            percentile(p95_ratios, hi_q),
        ]
        if p95_ratios
        else None,
        "resamples": max(1, resamples),
    }


def bootstrap_paired_ratio_ci(paired_ratios, seed, resamples=1000, alpha=0.05):
    """Bootstrap CI for the median paired candidate/baseline P50 ratio."""
    if not paired_ratios:
        return None
    rng = random.Random(seed)
    values = [float(value) for value in paired_ratios]
    n = len(values)
    stats = []
    for _ in range(max(1, resamples)):
        resampled = [values[rng.randrange(n)] for _ in range(n)]
        stats.append(percentile(resampled, 0.50))
    lo_q = alpha / 2.0
    hi_q = 1.0 - alpha / 2.0
    return [percentile(stats, lo_q), percentile(stats, hi_q)]


def balanced_pair_orders(pairs, seed):
    """Randomized, balanced interleaved pair order list.

    Each pair runs both variants back-to-back; the start variant is balanced
    across pairs and then shuffled with a seeded RNG.
    """
    if pairs < 1:
        raise ValueError("pairs must be >= 1")
    rng = random.Random(seed)
    orders = []
    for index in range(pairs):
        if pairs % 2 == 1 and index == pairs - 1:
            orders.append(
                ("baseline", "candidate")
                if rng.random() < 0.5
                else ("candidate", "baseline")
            )
        else:
            orders.append(
                ("baseline", "candidate")
                if index % 2 == 0
                else ("candidate", "baseline")
            )
    rng.shuffle(orders)
    return orders


def _ratio(candidate, baseline):
    if candidate is None or baseline in (None, 0):
        return None
    return candidate / baseline


def _verdict(ci):
    if not ci or ci[0] is None or ci[1] is None:
        return "unknown"
    if ci[1] < 1.0:
        return "faster"
    if ci[0] > 1.0:
        return "slower"
    return "inconclusive"


def summarize_process(reports):
    """Aggregate wall/CPU/RSS from one or more run processes."""
    processes = [report.get("process") or {} for report in reports]
    walls = [p["wall_seconds"] for p in processes if p.get("wall_seconds") is not None]
    cpus = [p["cpu_seconds"] for p in processes if p.get("cpu_seconds") is not None]
    rss = [
        p["peak_rss_bytes"]
        for p in processes
        if p.get("peak_rss_bytes") is not None
    ]
    return {
        "runs": len(processes),
        "wall_seconds_total": sum(walls) if walls else None,
        "wall_seconds_mean": (sum(walls) / len(walls)) if walls else None,
        "cpu_seconds_total": sum(cpus) if cpus else None,
        "cpu_seconds_mean": (sum(cpus) / len(cpus)) if cpus else None,
        "peak_rss_bytes_max": max(rss) if rss else None,
        "peak_rss_bytes_mean": (sum(rss) / len(rss)) if rss else None,
        "available": bool(cpus or rss or walls),
    }


def _scenario_map(reports):
    """name -> list of (report_index, scenario dict or None)."""
    names = {}
    for index, report in enumerate(reports):
        for scenario in report.get("scenarios", []):
            names.setdefault(scenario["name"], []).append((index, scenario))
    return names


def _variant_stats_from_reports(reports):
    stats = {}
    names = {}
    for report in reports:
        for scenario in report.get("scenarios", []):
            names.setdefault(scenario["name"], []).append(scenario)
    for name, occurrences in names.items():
        samples = []
        ok_count = 0
        details = []
        for scenario in occurrences:
            samples.extend(scenario.get("samples_ns", []))
            if scenario.get("ok"):
                ok_count += 1
            elif scenario.get("detail"):
                details.append(scenario["detail"])
        summary = summarize_samples_ns(samples)
        summary.update(
            {
                "success_rate": ok_count / len(reports) if reports else 0.0,
                "ok": ok_count == len(reports) and len(occurrences) == len(reports),
                "failures": len(reports) - ok_count,
                "failure_details": details[:5],
                "runs": len(reports),
                "samples_ns": samples,
            }
        )
        stats[name] = summary
    return stats


def compare_report_sets(baseline_reports, candidate_reports, seed, resamples=1000):
    """Compare one or more baseline runs against candidate runs."""
    baseline_stats = _variant_stats_from_reports(baseline_reports)
    candidate_stats = _variant_stats_from_reports(candidate_reports)
    names = sorted(set(baseline_stats) | set(candidate_stats))
    scenario_rows = []
    for name in names:
        base = baseline_stats.get(name) or {}
        cand = candidate_stats.get(name) or {}
        base_samples = base.get("samples_ns", [])
        cand_samples = cand.get("samples_ns", [])
        base_p50 = base.get("p50_ms")
        cand_p50 = cand.get("p50_ms")
        p50_ratio = _ratio(cand_p50, base_p50)
        p95_ratio = _ratio(cand.get("p95_ms"), base.get("p95_ms"))
        cis = bootstrap_ratio_cis(
            base_samples, cand_samples, seed=seed, resamples=resamples
        )
        paired_ratios = []
        if len(baseline_reports) == len(candidate_reports):
            for base_report, cand_report in zip(baseline_reports, candidate_reports):
                base_scenario = next(
                    (
                        item
                        for item in base_report.get("scenarios", [])
                        if item["name"] == name
                    ),
                    None,
                )
                cand_scenario = next(
                    (
                        item
                        for item in cand_report.get("scenarios", [])
                        if item["name"] == name
                    ),
                    None,
                )
                if base_scenario and cand_scenario:
                    b50 = percentile(base_scenario.get("samples_ns", []), 0.50)
                    c50 = percentile(cand_scenario.get("samples_ns", []), 0.50)
                    if b50:
                        paired_ratios.append(c50 / b50)
        paired_available = len(paired_ratios) == len(baseline_reports) and len(baseline_reports) > 0
        paired_median = percentile(paired_ratios, 0.50) if paired_ratios else None
        paired_ci = (
            bootstrap_paired_ratio_ci(paired_ratios, seed=seed + 1, resamples=resamples)
            if paired_ratios
            else None
        )
        scenario_rows.append(
            {
                "name": name,
                "baseline": {
                    key: base.get(key)
                    for key in (
                        "p50_ms",
                        "p95_ms",
                        "mean_ms",
                        "min_ms",
                        "max_ms",
                        "n",
                        "success_rate",
                        "ok",
                        "failures",
                        "failure_details",
                        "runs",
                    )
                },
                "candidate": {
                    key: cand.get(key)
                    for key in (
                        "p50_ms",
                        "p95_ms",
                        "mean_ms",
                        "min_ms",
                        "max_ms",
                        "n",
                        "success_rate",
                        "ok",
                        "failures",
                        "failure_details",
                        "runs",
                    )
                },
                "candidate_to_baseline_p50_ratio": p50_ratio,
                "candidate_to_baseline_p50_ratio_ci95": cis["p50_ci95"],
                "candidate_to_baseline_p95_ratio": p95_ratio,
                "candidate_to_baseline_p95_ratio_ci95": cis["p95_ci95"],
                "speedup_p50": _ratio(base_p50, cand_p50),
                "delta_p50_percent": ((cand_p50 / base_p50) - 1.0) * 100.0
                if base_p50 and cand_p50 is not None
                else None,
                "success_rate_delta": (cand.get("success_rate") or 0.0)
                - (base.get("success_rate") or 0.0),
                "verdict_p50": _verdict(cis["p50_ci95"]),
                "paired_p50_ratio_median": paired_median,
                "paired_p50_ratio_ci95": paired_ci,
                "paired_available": paired_available,
                "bootstrap_resamples": cis["resamples"],
            }
        )

    base_process = summarize_process(baseline_reports)
    cand_process = summarize_process(candidate_reports)
    process_comparison = {
        "available": base_process["available"] or cand_process["available"],
        "baseline": base_process,
        "candidate": cand_process,
        "candidate_to_baseline_cpu_ratio": _ratio(
            cand_process.get("cpu_seconds_total"), base_process.get("cpu_seconds_total")
        ),
        "candidate_to_baseline_rss_ratio": _ratio(
            cand_process.get("peak_rss_bytes_max"), base_process.get("peak_rss_bytes_max")
        ),
    }
    return {
        "scenarios": scenario_rows,
        "process": process_comparison,
        "baseline_success_rate": sum(
            1 for report in baseline_reports if report.get("ok")
        )
        / len(baseline_reports)
        if baseline_reports
        else 0.0,
        "candidate_success_rate": sum(
            1 for report in candidate_reports if report.get("ok")
        )
        / len(candidate_reports)
        if candidate_reports
        else 0.0,
        "baseline_scenario_success_rate": _scenario_success_rate(baseline_reports),
        "candidate_scenario_success_rate": _scenario_success_rate(candidate_reports),
    }


# Frozen baselines predate protocol metadata added later. Their binaries can
# still measure every timing scenario correctly while failing only the new
# metadata assertions; those failures must not invalidate a paired A/B. The
# candidate is always checked strictly.
LEGACY_METADATA_ONLY_CHECKS = frozenset({
    "ax_tree_identical_output",
    "screenshot_identical_output",
})


def legacy_metadata_only_failures(report):
    """Failed check names when they are *only* newer metadata assertions.

    Returns the sorted names for a legacy-compatible baseline report, or None
    when the report has any real failure. Requires every timing scenario to
    pass, no timeout, and a benchmark JSON result was produced (exit code 1 is
    expected from an older binary whose aggregate `ok` includes metadata).
    """
    process = report.get("process") or {}
    if process.get("timed_out"):
        return None
    if process.get("exit_code") not in (0, 1):
        return None
    scenarios = report.get("scenarios") or []
    if not scenarios or not all(item.get("ok") for item in scenarios):
        return None
    checks = report.get("checks") or []
    failed = sorted(
        check.get("name") for check in checks if check.get("ok") is not True
    )
    if not failed or any(not name for name in failed):
        return None
    if not set(failed).issubset(LEGACY_METADATA_ONLY_CHECKS):
        return None
    return failed


def _scenario_success_rate(reports):
    total = 0
    ok = 0
    for report in reports:
        scenarios = report.get("scenarios", [])
        total += len(scenarios)
        ok += sum(1 for scenario in scenarios if scenario.get("ok"))
    return ok / total if total else 0.0


# ---------------------------------------------------------------------------
# Report validation / rendering
# ---------------------------------------------------------------------------


def validate_report(data, label="report"):
    if not isinstance(data, dict):
        raise ValueError(f"{label}: expected a JSON object")
    if data.get("schema") != SCHEMA_REPORT:
        raise ValueError(
            f"{label}: schema must be {SCHEMA_REPORT!r}, got {data.get('schema')!r}"
        )
    scenarios = data.get("scenarios")
    if not isinstance(scenarios, list) or not scenarios:
        raise ValueError(f"{label}: missing non-empty scenarios list")
    for scenario in scenarios:
        if not isinstance(scenario, dict) or not scenario.get("name"):
            raise ValueError(f"{label}: scenario is missing a name")
        samples = scenario.get("samples_ns")
        if not isinstance(samples, list) or not samples:
            raise ValueError(
                f"{label}: scenario {scenario.get('name')} has no samples_ns"
            )
        if not all(isinstance(value, (int, float)) for value in samples):
            raise ValueError(
                f"{label}: scenario {scenario.get('name')} has non-numeric samples"
            )
        if "summary" not in scenario:
            raise ValueError(
                f"{label}: scenario {scenario.get('name')} has no summary"
            )
    return data


def _fmt_ms(value):
    if value is None:
        return "n/a"
    if value < 10.0:
        return f"{value:.4f}"
    return f"{value:.2f}"


def _fmt_ratio(value):
    if value is None:
        return "n/a"
    return f"{value:.3f}"


def _fmt_ci(ci):
    if not ci or ci[0] is None or ci[1] is None:
        return "n/a"
    return f"[{ci[0]:.3f}, {ci[1]:.3f}]"


def _fmt_bytes(value):
    if value is None:
        return "n/a"
    return f"{value / (1024 * 1024):.1f} MiB"


def _fmt_seconds(value):
    if value is None:
        return "n/a"
    return f"{value:.3f} s"


def render_run_markdown(report):
    lines = []
    lines.append("# Computer Use native component benchmark")
    lines.append("")
    lines.append(f"- Overall OK: **{str(report.get('ok')).lower()}**")
    source = report.get("source") or {}
    lines.append(
        "- Source: "
        + f"{source.get('source_kind', 'unknown')} "
        + f"`{source.get('commit', 'unknown')}`"
        + (f" (requested `{source.get('ref_requested')}`)" if source.get("ref_requested") else "")
    )
    toolchain = report.get("toolchain") or {}
    lines.append(
        f"- Toolchain: {toolchain.get('cargo', 'n/a')}; {toolchain.get('rustc', 'n/a')}"
    )
    host = report.get("host") or {}
    lines.append(
        f"- Host: {host.get('system', 'n/a')} {host.get('release', '')} {host.get('machine', '')}"
    )
    lines.append(
        f"- Workload: {report.get('iterations')} measured iterations, {report.get('warmup')} warmup"
    )
    process = report.get("process") or {}
    lines.append(
        "- Process: "
        + f"wall {_fmt_seconds(process.get('wall_seconds'))}, "
        + f"CPU {_fmt_seconds(process.get('cpu_seconds'))}, "
        + f"peak RSS {_fmt_bytes(process.get('peak_rss_bytes'))}"
    )
    lines.append(
        f"- Success rate: {report.get('success_rate', 0.0) * 100:.1f}% of scenarios; "
        f"checks OK: {str(report.get('checks_ok')).lower()}"
    )
    lines.append("")
    lines.append("## Scenarios")
    lines.append("")
    lines.append(
        "| Scenario | Category | N | P50 ms | P95 ms | Mean ms | Min ms | Max ms | OK |"
    )
    lines.append("| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |")
    for scenario in report.get("scenarios", []):
        summary = scenario.get("summary") or {}
        lines.append(
            "| {name} | {category} | {n} | {p50} | {p95} | {mean} | {minv} | {maxv} | {ok} |".format(
                name=scenario.get("name"),
                category=scenario.get("category", ""),
                n=summary.get("n", 0),
                p50=_fmt_ms(summary.get("p50_ms")),
                p95=_fmt_ms(summary.get("p95_ms")),
                mean=_fmt_ms(summary.get("mean_ms")),
                minv=_fmt_ms(summary.get("min_ms")),
                maxv=_fmt_ms(summary.get("max_ms")),
                ok="yes" if scenario.get("ok") else "NO",
            )
        )
    lines.append("")
    lines.append("## Correctness checks")
    lines.append("")
    lines.append("| Check | OK | Detail |")
    lines.append("| --- | --- | --- |")
    for check in report.get("checks", []):
        detail = str(check.get("detail", "")).replace("|", "\\|").replace("\n", " ")
        lines.append(
            f"| {check.get('name')} | {'yes' if check.get('ok') else 'NO'} | {detail} |"
        )
    lines.append("")
    if report.get("failures"):
        lines.append("## Failures")
        lines.append("")
        for failure in report["failures"]:
            lines.append(f"- {failure}")
        lines.append("")
    return "\n".join(lines) + "\n"


def render_compare_markdown(comparison, title="Computer Use candidate vs baseline"):
    lines = [f"# {title}", ""]
    lines.append(f"- Paired/interleaved: **{str(comparison.get('paired')).lower()}**")
    if comparison.get("pairs") is not None:
        lines.append(
            f"- Pairs: {comparison.get('pairs')} (seed {comparison.get('seed')}, orders: {comparison.get('orders')})"
        )
    lines.append(
        f"- Workload: {comparison.get('iterations')} iterations, {comparison.get('warmup')} warmup"
    )
    base_source = comparison.get("baseline_source") or {}
    cand_source = comparison.get("candidate_source") or {}
    lines.append(
        f"- Baseline: `{base_source.get('commit', 'unknown')}` "
        f"(requested `{base_source.get('ref_requested', 'n/a')}`)"
    )
    lines.append(
        f"- Candidate: `{cand_source.get('commit', 'unknown')}` "
        f"(requested `{cand_source.get('ref_requested', cand_source.get('source_kind', 'n/a'))}`)"
    )
    lines.append(
        f"- Overall invocation success rate: baseline {comparison.get('baseline_success_rate', 0) * 100:.1f}%, "
        f"candidate {comparison.get('candidate_success_rate', 0) * 100:.1f}%"
    )
    legacy_checks = comparison.get("baseline_legacy_metadata_only_checks") or []
    accepted = sorted({
        name
        for run_checks in legacy_checks
        for name in (run_checks or [])
    })
    if accepted:
        lines.append(
            "- Legacy baseline accepted metadata-only pending checks: "
            + ", ".join(f"`{name}`" for name in accepted)
        )
    lines.append(
        f"- Scenario success rate: baseline {comparison.get('baseline_scenario_success_rate', 0) * 100:.1f}%, "
        f"candidate {comparison.get('candidate_scenario_success_rate', 0) * 100:.1f}%"
    )
    lines.append("")
    lines.append("## Latency and success")
    lines.append("")
    lines.append(
        "Ratio = candidate P50 / baseline P50 (< 1 means candidate is faster); "
        "95% CI is a seeded bootstrap percentile interval."
    )
    lines.append("")
    lines.append(
        "| Scenario | Base P50 ms | Cand P50 ms | P50 ratio | P50 95% CI | Speedup | Verdict | "
        "Base P95 ms | Cand P95 ms | P95 ratio | Base success | Cand success |"
    )
    lines.append(
        "| --- | ---: | ---: | ---: | --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |"
    )
    for row in comparison.get("scenarios", []):
        base = row.get("baseline") or {}
        cand = row.get("candidate") or {}
        lines.append(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {:.0f}% | {:.0f}% |".format(
                row.get("name"),
                _fmt_ms(base.get("p50_ms")),
                _fmt_ms(cand.get("p50_ms")),
                _fmt_ratio(row.get("candidate_to_baseline_p50_ratio")),
                _fmt_ci(row.get("candidate_to_baseline_p50_ratio_ci95")),
                _fmt_ratio(row.get("speedup_p50")),
                row.get("verdict_p50", "unknown"),
                _fmt_ms(base.get("p95_ms")),
                _fmt_ms(cand.get("p95_ms")),
                _fmt_ratio(row.get("candidate_to_baseline_p95_ratio")),
                (base.get("success_rate") or 0.0) * 100.0,
                (cand.get("success_rate") or 0.0) * 100.0,
            )
        )
    if comparison.get("paired"):
        lines.append("")
        lines.append("## Paired invocation ratios (per-pair P50)")
        lines.append("")
        lines.append("| Scenario | Paired median ratio | Paired 95% CI | Pairs |")
        lines.append("| --- | ---: | --- | ---: |")
        for row in comparison.get("scenarios", []):
            if row.get("paired_available"):
                lines.append(
                    f"| {row.get('name')} | {_fmt_ratio(row.get('paired_p50_ratio_median'))} | "
                    f"{_fmt_ci(row.get('paired_p50_ratio_ci95'))} | "
                    f"{row.get('paired_pairs', comparison.get('pairs', 'n/a'))} |"
                )
    process = comparison.get("process") or {}
    base_proc = process.get("baseline") or {}
    cand_proc = process.get("candidate") or {}
    lines.append("")
    lines.append("## Process resources")
    lines.append("")
    lines.append(
        "CPU time and peak RSS come from per-child `wait4` rusage where the platform provides it; "
        "missing values are shown as n/a."
    )
    lines.append("")
    lines.append("| Metric | Baseline | Candidate | Candidate / Baseline |")
    lines.append("| --- | ---: | ---: | ---: |")
    lines.append(
        f"| Wall time total | {_fmt_seconds(base_proc.get('wall_seconds_total'))} | "
        f"{_fmt_seconds(cand_proc.get('wall_seconds_total'))} | n/a |"
    )
    lines.append(
        f"| CPU time total | {_fmt_seconds(base_proc.get('cpu_seconds_total'))} | "
        f"{_fmt_seconds(cand_proc.get('cpu_seconds_total'))} | "
        f"{_fmt_ratio(process.get('candidate_to_baseline_cpu_ratio'))} |"
    )
    lines.append(
        f"| CPU time mean/run | {_fmt_seconds(base_proc.get('cpu_seconds_mean'))} | "
        f"{_fmt_seconds(cand_proc.get('cpu_seconds_mean'))} | n/a |"
    )
    lines.append(
        f"| Peak RSS max | {_fmt_bytes(base_proc.get('peak_rss_bytes_max'))} | "
        f"{_fmt_bytes(cand_proc.get('peak_rss_bytes_max'))} | "
        f"{_fmt_ratio(process.get('candidate_to_baseline_rss_ratio'))} |"
    )
    failures = []
    for row in comparison.get("scenarios", []):
        for variant in ("baseline", "candidate"):
            side = row.get(variant) or {}
            for detail in side.get("failure_details") or []:
                failures.append(f"{variant} / {row.get('name')}: {detail}")
    if failures:
        lines.append("")
        lines.append("## Failures")
        lines.append("")
        for failure in failures:
            lines.append(f"- {failure}")
    lines.append("")
    return "\n".join(lines) + "\n"


def write_text(path, text):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8", newline="\n")


def emit_report(report, out_dir, json_path=None, markdown_path=None):
    out_dir = Path(out_dir)
    json_path = Path(json_path) if json_path else out_dir / "report.json"
    markdown_path = Path(markdown_path) if markdown_path else out_dir / "report.md"
    write_text(json_path, json.dumps(report, indent=2, sort_keys=True) + "\n")
    write_text(markdown_path, render_run_markdown(report))
    return json_path, markdown_path


def emit_comparison(comparison, out_dir, json_path=None, markdown_path=None):
    out_dir = Path(out_dir)
    json_path = Path(json_path) if json_path else out_dir / "comparison.json"
    markdown_path = Path(markdown_path) if markdown_path else out_dir / "comparison.md"
    write_text(json_path, json.dumps(comparison, indent=2, sort_keys=True) + "\n")
    write_text(markdown_path, render_compare_markdown(comparison))
    return json_path, markdown_path


# ---------------------------------------------------------------------------
# Toolchain, git, build, and process execution
# ---------------------------------------------------------------------------


def pinned_toolchain_dirs():
    toolchains = Path.home() / ".rustup" / "toolchains"
    if not toolchains.exists():
        return []
    return [
        path / "bin"
        for path in sorted(toolchains.glob(f"{PINNED_TOOLCHAIN}-*"))
        if (path / "bin").exists()
    ]


def build_env():
    env = os.environ.copy()
    extra = [str(path) for path in pinned_toolchain_dirs()]
    if extra:
        env["PATH"] = os.pathsep.join(extra + [env.get("PATH", "")])
    return env


def git_output(args, cwd=REPO_ROOT):
    proc = subprocess.run(
        ["git", *args], cwd=str(cwd), text=True, capture_output=True, check=False
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"git {' '.join(args)} failed in {cwd}: {proc.stderr.strip()}"
        )
    return proc.stdout.strip()


def resolve_commit(ref):
    return git_output(["rev-parse", f"{ref}^{{commit}}"])


def toolchain_versions(env):
    cargo = subprocess.run(
        ["cargo", "--version"], env=env, text=True, capture_output=True, check=False
    )
    rustc = subprocess.run(
        ["rustc", "--version"], env=env, text=True, capture_output=True, check=False
    )
    cargo_version = cargo.stdout.strip() if cargo.returncode == 0 else "unavailable"
    rustc_version = rustc.stdout.strip() if rustc.returncode == 0 else "unavailable"
    if cargo.returncode != 0 or not cargo_version.startswith(f"cargo {PINNED_TOOLCHAIN}"):
        raise RuntimeError(
            f"pinned Rust toolchain {PINNED_TOOLCHAIN} is required; "
            f"found {cargo_version!r}. Install it or prepend "
            f"$HOME/.rustup/toolchains/{PINNED_TOOLCHAIN}-<host>/bin to PATH."
        )
    return {"cargo": cargo_version, "rustc": rustc_version}


def prepare_current_source():
    commit = resolve_commit("HEAD")
    dirty = bool(git_output(["status", "--porcelain"]))
    return {
        "source_kind": "worktree",
        "path": REPO_ROOT,
        "target_dir": REPO_ROOT / "target",
        "ref_requested": "WORKTREE",
        "commit": commit,
        "dirty": dirty,
    }


def prepare_ref_source(ref):
    commit = resolve_commit(ref)
    ref_dir = LOCAL_DIR / "refs" / commit
    src_dir = ref_dir / "src"
    marker = ref_dir / ".extracted"
    if not marker.exists() or not (src_dir / "Cargo.toml").exists():
        if src_dir.exists():
            shutil.rmtree(src_dir)
        src_dir.mkdir(parents=True, exist_ok=True)
        archive = subprocess.run(
            ["git", "archive", commit],
            cwd=str(REPO_ROOT),
            capture_output=True,
            check=False,
        )
        if archive.returncode != 0:
            raise RuntimeError(
                f"git archive {commit} failed: {archive.stderr.decode(errors='replace')}"
            )
        with tarfile.open(fileobj=io.BytesIO(archive.stdout), mode="r:") as tar:
            try:
                tar.extractall(src_dir, filter="data")
            except TypeError:
                tar.extractall(src_dir)
        marker.write_text(commit + "\n", encoding="utf-8")
    # The benchmark harness itself is always taken from the current checkout so
    # a baseline ref is measured with the exact same scenarios/mock backend.
    target_example = src_dir / EXAMPLE_REL
    target_example.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(EXAMPLE_PATH, target_example)
    return {
        "source_kind": "ref",
        "path": src_dir,
        "target_dir": ref_dir / "target",
        "ref_requested": ref,
        "commit": commit,
        "dirty": False,
    }


def prepare_candidate_source(ref):
    if not ref or str(ref).upper() == "WORKTREE":
        return prepare_current_source()
    return prepare_ref_source(ref)


def build_example(source, env, verbose=False):
    toolchain = toolchain_versions(env)
    cmd = [
        "cargo",
        "build",
        "--release",
        "-p",
        "future-computer-use-helper",
        "--example",
        "cua_bench",
        "--target-dir",
        str(source["target_dir"]),
    ]
    build_env_vars = env.copy()
    encoded = build_env_vars.get("CARGO_ENCODED_RUSTFLAGS")
    if encoded:
        flags = encoded.split("\x1f")
    else:
        flags = shlex.split(build_env_vars.get("RUSTFLAGS", ""))
    # Normalize embedded source paths so identical source at different
    # checkout/extraction roots produces layout-comparable binaries.
    source_root = str(Path(source["path"]).resolve())
    flags.append(f"--remap-path-prefix={source_root}=/__cua_bench_src__")
    build_env_vars.pop("RUSTFLAGS", None)
    build_env_vars["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    proc = subprocess.run(
        cmd,
        cwd=str(source["path"]),
        env=build_env_vars,
        text=True,
        capture_output=True,
        check=False,
    )
    if verbose and proc.stderr:
        sys.stderr.write(proc.stderr)
    if proc.returncode != 0:
        raise RuntimeError(
            f"cargo build failed in {source['path']}:\n{proc.stderr[-4000:]}"
        )
    exe_name = "cua_bench.exe" if os.name == "nt" else "cua_bench"
    exe = Path(source["target_dir"]) / "release" / "examples" / exe_name
    if not exe.exists():
        raise RuntimeError(f"built benchmark binary not found at {exe}")
    return exe, toolchain


def _wait4_result(pid, timeout):
    """Wait for pid and return (exit_code, rusage-or-None, timed_out)."""
    started = time.monotonic()
    status = 0
    rusage = None
    timed_out = False
    while True:
        waited_pid, raw_status, raw_usage = os.wait4(pid, os.WNOHANG)
        if waited_pid == pid:
            status = raw_status
            rusage = raw_usage
            break
        if time.monotonic() - started > timeout:
            timed_out = True
            try:
                os.kill(pid, 15)
            except OSError:
                pass
            waited_pid, raw_status, raw_usage = os.wait4(pid, 0)
            if waited_pid == pid:
                status = raw_status
                rusage = raw_usage
            break
        time.sleep(0.02)
    if os.WIFEXITED(status):
        code = os.WEXITSTATUS(status)
    elif os.WIFSIGNALED(status):
        code = -os.WTERMSIG(status)
    else:
        code = -1
    return code, rusage, timed_out


def run_bench_binary(exe, iterations, warmup, timeout=600):
    tmp_root = LOCAL_DIR / "tmp"
    tmp_root.mkdir(parents=True, exist_ok=True)
    home = Path(tempfile.mkdtemp(prefix="cua-bench-home-", dir=tmp_root))
    env = os.environ.copy()
    env["FUTURE_HOME"] = str(home)
    cmd = [
        str(exe),
        "--iterations",
        str(iterations),
        "--warmup",
        str(warmup),
    ]
    started = time.monotonic()
    with tempfile.TemporaryFile() as stdout_file, tempfile.TemporaryFile() as stderr_file:
        proc = subprocess.Popen(
            cmd,
            cwd=str(REPO_ROOT),
            env=env,
            stdout=stdout_file,
            stderr=stderr_file,
        )
        cpu_seconds = None
        peak_rss_bytes = None
        if hasattr(os, "wait4"):
            exit_code, rusage, timed_out = _wait4_result(proc.pid, timeout)
            proc.returncode = exit_code
            if rusage is not None:
                cpu_seconds = float(rusage.ru_utime) + float(rusage.ru_stime)
                # ru_maxrss is bytes on macOS, kibibytes on Linux.
                if sys.platform.startswith("linux"):
                    peak_rss_bytes = int(rusage.ru_maxrss) * 1024
                else:
                    peak_rss_bytes = int(rusage.ru_maxrss)
        else:
            timed_out = False
            try:
                proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                timed_out = True
            exit_code = proc.returncode
        wall_seconds = time.monotonic() - started
        stdout_file.seek(0)
        stderr_file.seek(0)
        stdout = stdout_file.read().decode("utf-8", errors="replace")
        stderr = stderr_file.read().decode("utf-8", errors="replace")
    shutil.rmtree(home, ignore_errors=True)

    process = {
        "exit_code": exit_code,
        "timed_out": timed_out,
        "wall_seconds": wall_seconds,
        "cpu_seconds": cpu_seconds,
        "peak_rss_bytes": peak_rss_bytes,
    }
    bench_json = None
    parse_error = None
    if stdout.strip():
        try:
            bench_json = json.loads(stdout)
        except json.JSONDecodeError as error:
            parse_error = f"stdout is not JSON: {error}"
    else:
        parse_error = "benchmark produced empty stdout"
    return {
        "process": process,
        "bench_json": bench_json,
        "stdout": stdout,
        "stderr": stderr,
        "parse_error": parse_error,
    }


def run_component(source, iterations, warmup, no_build=False, binary=None, verbose=False):
    env = build_env()
    toolchain = toolchain_versions(env)
    if binary:
        exe = Path(binary).resolve()
        if not exe.exists():
            raise RuntimeError(f"binary does not exist: {exe}")
    else:
        if no_build:
            exe_name = "cua_bench.exe" if os.name == "nt" else "cua_bench"
            exe = Path(source["target_dir"]) / "release" / "examples" / exe_name
            if not exe.exists():
                raise RuntimeError(
                    f"--no-build requested but binary not found at {exe}"
                )
        else:
            exe, toolchain = build_example(source, env, verbose=verbose)
    execution = run_bench_binary(exe, iterations, warmup)
    bench_json = execution["bench_json"]
    process = execution["process"]
    failures = []
    if process["timed_out"]:
        failures.append("benchmark process timed out")
    if process["exit_code"] != 0:
        failures.append(
            f"benchmark exited with code {process['exit_code']}; stderr tail: "
            + execution["stderr"][-500:].strip()
        )
    if bench_json is None:
        failures.append(execution["parse_error"] or "missing benchmark JSON")
        bench_json = {"ok": False, "checks": [], "scenarios": []}
    report = build_run_report(
        bench_json=bench_json,
        process=process,
        source=source,
        toolchain=toolchain,
        iterations=iterations,
        warmup=warmup,
        failures=failures,
    )
    return report


def source_info(source):
    return {
        "source_kind": source.get("source_kind"),
        "ref_requested": source.get("ref_requested"),
        "commit": source.get("commit"),
        "dirty": source.get("dirty"),
    }


def build_run_report(
    bench_json, process, source, toolchain, iterations, warmup, failures=None
):
    checks = bench_json.get("checks") or []
    checks_ok = bool(checks) and all(check.get("ok") is True for check in checks)
    scenarios = []
    for scenario in bench_json.get("scenarios") or []:
        samples = [int(sample) for sample in scenario.get("samples") or []]
        entry = {
            "name": scenario.get("name"),
            "category": scenario.get("category"),
            "ok": bool(scenario.get("ok")) and len(samples) == iterations,
            "detail": scenario.get("detail", ""),
            "metadata": scenario.get("metadata") or {},
            "samples_ns": samples,
            "summary": summarize_samples_ns(samples),
        }
        if not entry["ok"]:
            entry["detail"] = entry["detail"] or "scenario marked failed"
        scenarios.append(entry)
    success_rate = (
        sum(1 for scenario in scenarios if scenario["ok"]) / len(scenarios)
        if scenarios
        else 0.0
    )
    all_failures = list(failures or [])
    if not bench_json.get("ok"):
        all_failures.append("benchmark reported overall ok=false")
    for check in checks:
        if not check.get("ok"):
            all_failures.append(f"check {check.get('name')}: {check.get('detail')}")
    for scenario in scenarios:
        if not scenario["ok"]:
            all_failures.append(
                f"scenario {scenario['name']}: {scenario.get('detail')}"
            )
    report = {
        "schema": SCHEMA_REPORT,
        "benchmark": BENCHMARK_NAME,
        "generated_at": _dt.datetime.now(_dt.timezone.utc).isoformat(),
        "source": {
            "source_kind": source.get("source_kind"),
            "ref_requested": source.get("ref_requested"),
            "commit": source.get("commit"),
            "dirty": source.get("dirty"),
        },
        "toolchain": toolchain,
        "host": {
            "system": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        },
        "iterations": iterations,
        "warmup": warmup,
        "process": process,
        "ok": bool(
            bench_json.get("ok")
            and process.get("exit_code") == 0
            and not process.get("timed_out")
            and scenarios
            and all(entry["ok"] for entry in scenarios)
            and checks_ok
        ),
        "success_rate": success_rate,
        "checks_ok": checks_ok,
        "checks": checks,
        "scenarios": scenarios,
        "failures": all_failures,
    }
    return report


# ---------------------------------------------------------------------------
# Commands
# ---------------------------------------------------------------------------


def cmd_run(args):
    env = build_env()
    if args.ref:
        source = prepare_ref_source(args.ref)
    else:
        source = prepare_current_source()
    report = run_component(
        source,
        iterations=args.iterations,
        warmup=args.warmup,
        no_build=args.no_build,
        binary=args.binary,
        verbose=args.verbose,
    )
    if getattr(args, "with_matrix", False):
        matrix_report = cua_matrix.run_matrix(args.iterations, args.warmup)
        cua_matrix.write_report(matrix_report, args.out)
        report["matrix"] = {
            "ok": matrix_report["ok"],
            "scenarios": [
                {
                    "name": scenario["name"],
                    "category": scenario["category"],
                    "ok": scenario["ok"],
                    "summary": summarize_samples_ns(scenario["samples"]),
                    "phases": scenario["phases"],
                    "resources": scenario["resources"],
                    "detail": scenario["detail"],
                }
                for scenario in matrix_report["scenarios"]
            ],
            "matrix_json": str(Path(args.out) / "matrix.json"),
            "matrix_markdown": str(Path(args.out) / "matrix.md"),
        }
        report["ok"] = bool(report["ok"] and matrix_report["ok"])
    json_path, markdown_path = emit_report(
        report, args.out, json_path=args.json, markdown_path=args.markdown
    )
    print(
        f"run: ok={report['ok']} success_rate={report['success_rate']:.2f} "
        f"source={source['source_kind']}:{source['commit'][:12]}"
    )
    for scenario in report["scenarios"]:
        summary = scenario["summary"]
        print(
            "  {name}: p50={p50} ms p95={p95} ms ok={ok}".format(
                name=scenario["name"],
                p50=_fmt_ms(summary.get("p50_ms")),
                p95=_fmt_ms(summary.get("p95_ms")),
                ok=scenario["ok"],
            )
        )
    print(f"json: {json_path}")
    print(f"markdown: {markdown_path}")
    return 0 if report["ok"] else 1


def cmd_compare(args):
    if args.bootstrap < 1:
        raise ValueError("--bootstrap must be >= 1")
    baseline = validate_report(
        json.loads(Path(args.baseline).read_text(encoding="utf-8")), "baseline"
    )
    iterations = args.iterations if args.iterations is not None else baseline["iterations"]
    warmup = args.warmup if args.warmup is not None else baseline["warmup"]
    if iterations < 1:
        raise ValueError("--iterations must be >= 1")
    if warmup < 0:
        raise ValueError("--warmup must be >= 0")

    if args.ab:
        return run_ab(args, baseline, iterations, warmup)

    if args.candidate:
        candidate = validate_report(
            json.loads(Path(args.candidate).read_text(encoding="utf-8")), "candidate"
        )
        candidate_source = candidate.get("source") or {}
        candidate_reports = [candidate]
        baseline_reports = [baseline]
    else:
        env = build_env()
        if args.candidate_ref:
            source = prepare_candidate_source(args.candidate_ref)
        else:
            source = prepare_current_source()
        candidate = run_component(
            source,
            iterations=iterations,
            warmup=warmup,
            no_build=args.no_build,
            verbose=args.verbose,
        )
        # Freeze a full candidate report beside the comparison for inspection.
        if args.candidate_out:
            emit_report(candidate, args.candidate_out)
        candidate_source = candidate["source"]
        candidate_reports = [candidate]
        baseline_reports = [baseline]

    computed = compare_report_sets(
        baseline_reports,
        candidate_reports,
        seed=args.seed,
        resamples=args.bootstrap,
    )
    baseline_legacy = legacy_metadata_only_failures(baseline)
    computed["baseline_raw_success_rate"] = computed["baseline_success_rate"]
    computed["baseline_success_rate"] = sum(
        1 for report in baseline_reports
        if report.get("ok") or legacy_metadata_only_failures(report) is not None
    ) / len(baseline_reports)
    comparison = {
        "schema": SCHEMA_COMPARE,
        "paired": False,
        "bootstrap_resamples": args.bootstrap,
        "seed": args.seed,
        "iterations": iterations,
        "warmup": warmup,
        "baseline_source": baseline.get("source") or {},
        "candidate_source": candidate_source,
        "baseline_ok": bool(baseline.get("ok"))
        or baseline_legacy is not None,
        "baseline_legacy_metadata_only_checks": baseline_legacy or [],
        "candidate_ok": bool(candidate.get("ok")),
        **computed,
    }
    json_path, markdown_path = emit_comparison(
        comparison, args.out, json_path=args.json, markdown_path=args.markdown
    )
    print(
        f"compare: paired=false baseline_ok={baseline.get('ok')} "
        f"candidate_ok={candidate.get('ok')} "
        f"candidate={candidate_source.get('commit', 'unknown')[:12]}"
    )
    _print_comparison(comparison)
    print(f"json: {json_path}")
    print(f"markdown: {markdown_path}")
    return 0 if comparison["candidate_ok"] else 1


def run_ab(args, baseline, iterations, warmup):
    env = build_env()
    baseline_ref = args.baseline_ref
    if not baseline_ref:
        source_commit = (baseline.get("source") or {}).get("commit")
        if not source_commit:
            raise RuntimeError(
                "--ab needs --baseline-ref or a baseline report with source.commit"
            )
        baseline_ref = source_commit
    baseline_source = prepare_ref_source(baseline_ref)
    if args.candidate_ref:
        candidate_source = prepare_candidate_source(args.candidate_ref)
    else:
        candidate_source = prepare_current_source()

    if args.no_build:
        exe_name = "cua_bench.exe" if os.name == "nt" else "cua_bench"
        baseline_exe = baseline_source["target_dir"] / "release" / "examples" / exe_name
        candidate_exe = candidate_source["target_dir"] / "release" / "examples" / exe_name
        toolchain = toolchain_versions(env)
        for exe in (baseline_exe, candidate_exe):
            if not Path(exe).exists():
                raise RuntimeError(f"--no-build requested but binary not found at {exe}")
    else:
        baseline_exe, toolchain = build_example(
            baseline_source, env, verbose=args.verbose
        )
        candidate_exe, toolchain = build_example(
            candidate_source, env, verbose=args.verbose
        )
        baseline_exe = Path(baseline_exe)
        candidate_exe = Path(candidate_exe)

    pairs = args.pairs
    orders = balanced_pair_orders(pairs, args.seed)
    runs = []
    baseline_reports = []
    candidate_reports = []
    for pair_index, order in enumerate(orders):
        pair_records = {}
        for position, variant in enumerate(order):
            source = baseline_source if variant == "baseline" else candidate_source
            exe = baseline_exe if variant == "baseline" else candidate_exe
            execution = run_bench_binary(exe, iterations, warmup)
            bench_json = execution["bench_json"]
            failures = []
            if execution["process"]["timed_out"]:
                failures.append("benchmark process timed out")
            if execution["process"]["exit_code"] != 0:
                failures.append(
                    f"benchmark exited with code {execution['process']['exit_code']}; "
                    + execution["stderr"][-500:].strip()
                )
            if bench_json is None:
                failures.append(execution["parse_error"] or "missing benchmark JSON")
                bench_json = {"ok": False, "checks": [], "scenarios": []}
            report = build_run_report(
                bench_json=bench_json,
                process=execution["process"],
                source=source,
                toolchain=toolchain,
                iterations=iterations,
                warmup=warmup,
                failures=failures,
            )
            if variant == "baseline":
                baseline_reports.append(report)
            else:
                candidate_reports.append(report)
            pair_records[variant] = report
            runs.append(
                {
                    "pair": pair_index,
                    "order_index": position,
                    "variant": variant,
                    "source": source,
                    "report": report,
                }
            )
        print(
            f"pair {pair_index + 1}/{pairs}: order={list(order)} "
            f"ok={pair_records['baseline']['ok']}/{pair_records['candidate']['ok']}"
        )

    computed = compare_report_sets(
        baseline_reports,
        candidate_reports,
        seed=args.seed,
        resamples=args.bootstrap,
    )
    for row in computed["scenarios"]:
        row["paired_pairs"] = len(baseline_reports)
    baseline_legacy = [
        legacy_metadata_only_failures(report) for report in baseline_reports
    ]
    baseline_ok = all(
        report.get("ok") or legacy is not None
        for report, legacy in zip(baseline_reports, baseline_legacy)
    )
    # A frozen baseline's raw process exits 1 only because its binary predates
    # metadata assertions. Once those are accepted above, count that invocation
    # as successful so the summary does not contradict baseline_ok=True.
    computed["baseline_raw_success_rate"] = computed["baseline_success_rate"]
    computed["baseline_success_rate"] = sum(
        1 for report, legacy in zip(baseline_reports, baseline_legacy)
        if report.get("ok") or legacy is not None
    ) / len(baseline_reports)
    comparison = {
        "schema": SCHEMA_AB,
        "paired": True,
        "pairs": pairs,
        "seed": args.seed,
        "orders": [list(order) for order in orders],
        "bootstrap_resamples": args.bootstrap,
        "iterations": iterations,
        "warmup": warmup,
        "baseline_source": source_info(baseline_source),
        "candidate_source": source_info(candidate_source),
        "baseline_ok": baseline_ok,
        "baseline_legacy_metadata_only_checks": [
            names or [] for names in baseline_legacy
        ],
        "candidate_ok": all(report.get("ok") for report in candidate_reports),
        **computed,
        "runs": [
            {
                "pair": run["pair"],
                "order_index": run["order_index"],
                "variant": run["variant"],
                "commit": run["source"]["commit"],
                "ok": run["report"]["ok"],
                "process": run["report"]["process"],
                "scenario_ok": {
                    scenario["name"]: scenario["ok"]
                    for scenario in run["report"]["scenarios"]
                },
            }
            for run in runs
        ],
    }
    json_path, markdown_path = emit_comparison(
        comparison, args.out, json_path=args.json, markdown_path=args.markdown
    )
    print(
        f"ab: pairs={pairs} orders={[list(order) for order in orders]} "
        f"baseline_ok={comparison['baseline_ok']} candidate_ok={comparison['candidate_ok']}"
    )
    _print_comparison(comparison)
    print(f"json: {json_path}")
    print(f"markdown: {markdown_path}")
    return 0 if comparison["baseline_ok"] and comparison["candidate_ok"] else 1


def _print_comparison(comparison):
    for row in comparison["scenarios"]:
        base = row["baseline"]
        cand = row["candidate"]
        print(
            "  {name}: base_p50={b} ms cand_p50={c} ms ratio={r} CI={ci} "
            "verdict={v} success={bs:.2f}->{cs:.2f}".format(
                name=row["name"],
                b=_fmt_ms(base.get("p50_ms")),
                c=_fmt_ms(cand.get("p50_ms")),
                r=_fmt_ratio(row.get("candidate_to_baseline_p50_ratio")),
                ci=_fmt_ci(row.get("candidate_to_baseline_p50_ratio_ci95")),
                v=row.get("verdict_p50"),
                bs=base.get("success_rate") or 0.0,
                cs=cand.get("success_rate") or 0.0,
            )
        )
    process = comparison.get("process") or {}
    base_proc = process.get("baseline") or {}
    cand_proc = process.get("candidate") or {}
    print(
        "  process: cpu={b}->{c} ratio={r} peak_rss={br}->{cr}".format(
            b=_fmt_seconds(base_proc.get("cpu_seconds_total")),
            c=_fmt_seconds(cand_proc.get("cpu_seconds_total")),
            r=_fmt_ratio(process.get("candidate_to_baseline_cpu_ratio")),
            br=_fmt_bytes(base_proc.get("peak_rss_bytes_max")),
            cr=_fmt_bytes(cand_proc.get("peak_rss_bytes_max")),
        )
    )


# ---------------------------------------------------------------------------
# Self-test (fast, deterministic, no build)
# ---------------------------------------------------------------------------


def _fixture_report(samples_by_scenario, ok=True, cpu=1.5, rss=64_000_000):
    scenarios = []
    for name, samples in samples_by_scenario.items():
        scenario_ok = not (isinstance(samples, tuple))
        if isinstance(samples, tuple):
            samples = samples[0]
        scenarios.append(
            {
                "name": name,
                "category": "fixture",
                "ok": scenario_ok,
                "detail": "ok" if scenario_ok else "forced failure",
                "metadata": {},
                "samples_ns": list(samples),
                "summary": summarize_samples_ns(samples),
            }
        )
    return {
        "schema": SCHEMA_REPORT,
        "benchmark": BENCHMARK_NAME,
        "generated_at": "2026-01-01T00:00:00+00:00",
        "source": {
            "source_kind": "fixture",
            "ref_requested": "fixture",
            "commit": "0" * 40,
            "dirty": False,
        },
        "toolchain": {"cargo": "cargo 1.99.1", "rustc": "rustc 1.99.1"},
        "host": {"system": "Test", "release": "1", "machine": "test"},
        "iterations": len(
            next(iter(samples_by_scenario.values()))[0]
            if isinstance(next(iter(samples_by_scenario.values())), tuple)
            else next(iter(samples_by_scenario.values()))
        ),
        "warmup": 0,
        "process": {
            "exit_code": 0,
            "timed_out": False,
            "wall_seconds": 1.0,
            "cpu_seconds": cpu,
            "peak_rss_bytes": rss,
        },
        "ok": ok and all(item["ok"] for item in scenarios),
        "success_rate": sum(1 for item in scenarios if item["ok"]) / len(scenarios),
        "checks_ok": True,
        "checks": [{"name": "fixture_check", "ok": True, "detail": "ok"}],
        "scenarios": scenarios,
        "failures": [],
    }


def run_self_test():
    passed = 0

    def check(name, condition, detail=""):
        nonlocal passed
        if not condition:
            raise AssertionError(f"self-test {name} failed: {detail}")
        passed += 1
        print(f"self-test: {name} ok")

    # Quantiles / summaries.
    values = [5, 1, 4, 2, 3]
    check("percentile_p50", percentile(values, 0.50) == 3.0)
    check("percentile_p95", abs(percentile(values, 0.95) - 4.8) < 1e-9)
    check("percentile_empty", percentile([], 0.5) is None)
    summary = summarize_samples_ns([1_000_000, 2_000_000, 3_000_000])
    check(
        "summary_units",
        summary["n"] == 3
        and summary["p50_ms"] == 2.0
        and abs(summary["p95_ms"] - 2.9) < 1e-9
        and summary["min_ms"] == 1.0
        and summary["max_ms"] == 3.0,
        str(summary),
    )

    # Bootstrap ratio CI with constant samples is exact and deterministic.
    ci = bootstrap_ratio_cis([10_000_000] * 20, [5_000_000] * 20, seed=7, resamples=50)
    check(
        "bootstrap_constant_ci",
        ci["p50_ci95"] == [0.5, 0.5] and ci["p95_ci95"] == [0.5, 0.5],
        str(ci),
    )
    ci_again = bootstrap_ratio_cis([10_000_000] * 20, [5_000_000] * 20, seed=7, resamples=50)
    check("bootstrap_deterministic", ci == ci_again)
    noisy = bootstrap_ratio_cis(
        [10_000_000 + i * 100_000 for i in range(25)],
        [8_000_000 + i * 90_000 for i in range(25)],
        seed=11,
        resamples=80,
    )
    check(
        "bootstrap_ci_ordered",
        noisy["p50_ci95"][0] <= noisy["p50_ci95"][1] and noisy["p50_ci95"][1] < 1.0,
        str(noisy),
    )
    paired_ci = bootstrap_paired_ratio_ci([0.8, 0.9, 1.0, 1.1], seed=3, resamples=50)
    check("paired_ci_ordered", paired_ci[0] <= paired_ci[1], str(paired_ci))

    # Randomized balanced pair orders.
    orders_a = balanced_pair_orders(4, 2026)
    orders_b = balanced_pair_orders(4, 2026)
    check("pair_orders_deterministic", orders_a == orders_b)
    check(
        "pair_orders_complete",
        len(orders_a) == 4
        and all(set(order) == {"baseline", "candidate"} for order in orders_a)
        and sum(1 for order in orders_a if order[0] == "baseline") == 2,
        str(orders_a),
    )
    variation = {tuple(balanced_pair_orders(5, seed)[0]) for seed in range(20)}
    check("pair_orders_randomized", len(variation) == 2, str(variation))
    odd_orders = balanced_pair_orders(5, 99)
    check(
        "pair_orders_odd_balanced",
        len(odd_orders) == 5
        and abs(
            sum(1 for order in odd_orders if order[0] == "baseline") * 2 - 5
        )
        <= 1,
    )

    # Validation and report rendering.
    baseline_fixture = _fixture_report(
        {
            "alpha": [10_000_000 + i * 200_000 for i in range(20)],
            "beta": [20_000_000 + i * 100_000 for i in range(20)],
        }
    )
    validate_report(baseline_fixture, "fixture")
    passed += 1
    print("self-test: validate_report_valid ok")
    try:
        validate_report({"schema": "wrong"}, "broken")
        raise AssertionError("missing fields should fail validation")
    except ValueError:
        passed += 1
        print("self-test: validate_report_rejects_bad ok")
    markdown = render_run_markdown(baseline_fixture)
    check(
        "run_markdown_contains_table_and_checks",
        "| alpha |" in markdown
        and "Correctness checks" in markdown
        and "fixture_check" in markdown,
    )

    # Frozen-baseline comparison: ratio, CI, success rate, CPU/RSS.
    candidate_fixture = _fixture_report(
        {
            "alpha": [5_000_000 + i * 100_000 for i in range(20)],
            "beta": [25_000_000 + i * 100_000 for i in range(20)],
        },
        cpu=2.5,
        rss=32_000_000,
    )
    computed = compare_report_sets(
        [baseline_fixture], [candidate_fixture], seed=5, resamples=100
    )
    rows = {row["name"]: row for row in computed["scenarios"]}
    alpha = rows["alpha"]
    beta = rows["beta"]
    check("compare_ratio", abs(alpha["candidate_to_baseline_p50_ratio"] - 0.5) < 1e-6)
    check(
        "compare_speedup_and_verdict",
        abs(alpha["speedup_p50"] - 2.0) < 1e-6
        and alpha["verdict_p50"] == "faster",
        str(alpha),
    )
    check(
        "compare_slower_verdict",
        beta["verdict_p50"] == "slower"
        and abs(
            beta["candidate_to_baseline_p50_ratio"]
            - beta["candidate"]["p50_ms"] / beta["baseline"]["p50_ms"]
        )
        < 1e-9
        and beta["candidate_to_baseline_p50_ratio"] > 1.2,
        str(beta),
    )
    check(
        "compare_ci_present",
        alpha["candidate_to_baseline_p50_ratio_ci95"]
        and alpha["candidate_to_baseline_p50_ratio_ci95"][0]
        <= alpha["candidate_to_baseline_p50_ratio"]
        <= alpha["candidate_to_baseline_p50_ratio_ci95"][1],
        str(alpha["candidate_to_baseline_p50_ratio_ci95"]),
    )
    check(
        "compare_cpu_rss",
        abs(computed["process"]["candidate_to_baseline_cpu_ratio"] - 2.5 / 1.5)
        < 1e-6
        and computed["process"]["candidate_to_baseline_rss_ratio"] == 0.5,
        str(computed["process"]),
    )
    check(
        "compare_success_rates",
        computed["baseline_success_rate"] == 1.0
        and computed["candidate_success_rate"] == 1.0,
    )

    # Failure detection in comparison and markdown.
    failed_fixture = _fixture_report(
        {
            "alpha": ([5_000_000] * 20,),
            "beta": [25_000_000] * 20,
        },
        ok=True,
    )
    failed_computed = compare_report_sets(
        [baseline_fixture], [failed_fixture], seed=5, resamples=20
    )
    failed_rows = {row["name"]: row for row in failed_computed["scenarios"]}
    check(
        "compare_failure_success_rate",
        failed_rows["alpha"]["candidate"]["success_rate"] == 0.0
        and failed_rows["alpha"]["candidate"]["ok"] is False
        and failed_computed["candidate_success_rate"] == 0.0
        and failed_computed["candidate_scenario_success_rate"] == 0.5,
        str(failed_rows["alpha"]["candidate"]),
    )
    comparison = {
        "schema": SCHEMA_COMPARE,
        "paired": False,
        "bootstrap_resamples": 100,
        "seed": 5,
        "iterations": 20,
        "warmup": 0,
        "baseline_source": baseline_fixture["source"],
        "candidate_source": candidate_fixture["source"],
        "baseline_ok": True,
        "candidate_ok": True,
        **computed,
    }
    compare_md = render_compare_markdown(comparison)
    check(
        "compare_markdown",
        "| alpha |" in compare_md
        and "faster" in compare_md
        and "Process resources" in compare_md
        and "95% CI" in compare_md,
    )
    failed_comparison = dict(comparison)
    failed_comparison.update(failed_computed)
    failed_md = render_compare_markdown(failed_comparison)
    check("compare_markdown_failures", "forced failure" in failed_md)

    # Legacy baseline compatibility: only newer metadata assertions may fail on
    # the baseline; any timing scenario or other check failure stays fatal.
    legacy = _fixture_report({"alpha": [10_000_000 + i for i in range(10)]})
    legacy["checks"] = [
        {"name": "ax_diff_initial_full_tree", "ok": True, "detail": "ok"},
        {"name": "ax_tree_identical_output", "ok": False, "detail": "missing helperEpoch"},
        {"name": "screenshot_identical_output", "ok": False, "detail": "missing imageId"},
    ]
    legacy["checks_ok"] = False
    legacy["ok"] = False
    legacy["process"]["exit_code"] = 1
    check(
        "legacy_metadata_only_compatible",
        legacy_metadata_only_failures(legacy)
        == ["ax_tree_identical_output", "screenshot_identical_output"],
        str(legacy_metadata_only_failures(legacy)),
    )
    other_failure = json.loads(json.dumps(legacy))
    other_failure["checks"].append({"name": "failure_bad_json_line", "ok": False, "detail": "broken"})
    check("legacy_real_failure_still_fails", legacy_metadata_only_failures(other_failure) is None)
    failed_scenario = json.loads(json.dumps(legacy))
    failed_scenario["scenarios"][0]["ok"] = False
    check("legacy_timing_failure_still_fails", legacy_metadata_only_failures(failed_scenario) is None)
    timed_out = json.loads(json.dumps(legacy))
    timed_out["process"]["timed_out"] = True
    check("legacy_timeout_still_fails", legacy_metadata_only_failures(timed_out) is None)
    clean = _fixture_report({"alpha": [10_000_000 + i for i in range(10)]})
    check("legacy_clean_report_not_flagged", legacy_metadata_only_failures(clean) is None)

    # Paired multi-run aggregation and paired ratio summary.
    base_runs = [
        _fixture_report({"alpha": [10_000_000 + i for i in range(10)]}, cpu=1.0, rss=10),
        _fixture_report({"alpha": [12_000_000 + i for i in range(10)]}, cpu=1.0, rss=10),
    ]
    cand_runs = [
        _fixture_report({"alpha": [5_000_000 + i for i in range(10)]}, cpu=0.6, rss=12),
        _fixture_report({"alpha": [6_000_000 + i for i in range(10)]}, cpu=0.6, rss=12),
    ]
    paired = compare_report_sets(base_runs, cand_runs, seed=1, resamples=30)
    paired_row = paired["scenarios"][0]
    check(
        "paired_runs_aggregate",
        paired_row["paired_available"] is True
        and paired_row["baseline"]["runs"] == 2
        and paired_row["candidate"]["runs"] == 2
        and paired_row["paired_p50_ratio_median"] < 0.6,
        str(paired_row),
    )
    check(
        "paired_process_totals",
        abs(paired["process"]["candidate"]["cpu_seconds_total"] - 1.2) < 1e-9
        and abs(paired["process"]["baseline"]["cpu_seconds_total"] - 2.0) < 1e-9,
        str(paired["process"]),
    )

    # Protocol matrix complement: deterministic scenarios, phases and resource fields.
    matrix_ok, matrix_checks = cua_matrix.self_test(verbose=False)
    check(
        "protocol_matrix_self_test",
        matrix_ok,
        "; ".join(name for name, ok, _ in matrix_checks if not ok),
    )
    check(
        "protocol_matrix_coverage",
        len(cua_matrix.SCENARIOS) >= 10
        and set(cua_matrix.PHASES) >= {"queue", "resolve", "dispatch", "wait", "AX", "capture", "scale", "encode", "save", "IPC", "model", "verify"},
        str(len(cua_matrix.SCENARIOS)),
    )

    # Repository layout and frozen baseline contract.
    check("rust_example_exists", EXAMPLE_PATH.exists() and EXAMPLE_PATH.stat().st_size > 1000)
    check(
        "frozen_baseline_exists",
        DEFAULT_BASELINE.exists(),
        f"missing {DEFAULT_BASELINE}",
    )
    frozen = validate_report(
        json.loads(DEFAULT_BASELINE.read_text(encoding="utf-8")), "frozen baseline"
    )
    frozen_names = {scenario["name"] for scenario in frozen["scenarios"]}
    required = {
        "ax_tree_300_render",
        "ax_tree_1000_render",
        "ax_tree_300_diff",
        "ax_tree_1000_diff",
        "screenshot_4k_persist_off",
        "screenshot_4k_persist_on",
        "screenshot_4k_native_persist_off",
        "batch_32_actions",
    }
    check(
        "frozen_baseline_contract",
        frozen["ok"] is True
        and frozen["checks_ok"] is True
        and required.issubset(frozen_names)
        and frozen.get("source", {}).get("source_kind") == "ref",
        f"names={sorted(frozen_names)}",
    )

    print(f"self-test passed: {passed} checks")
    return 0


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def build_parser():
    parser = argparse.ArgumentParser(
        prog="bench.py",
        description=(
            "Computer Use native helper component benchmark: deterministic scenarios, "
            "JSON+Markdown reports, frozen-baseline comparison, and paired A/B across git refs."
        ),
        epilog=(
            "Examples:\n"
            "  python3 benchmark/computer-use/bench.py --self-test\n"
            "  python3 benchmark/computer-use/bench.py run --out benchmark/computer-use/results/latest\n"
            "  python3 benchmark/computer-use/bench.py compare --baseline benchmark/computer-use/baselines/857f70266-baseline.json --out benchmark/computer-use/results/compare\n"
            "  python3 benchmark/computer-use/bench.py compare --ab --baseline benchmark/computer-use/baselines/857f70266-baseline.json --candidate-ref WORKTREE --pairs 5 --out benchmark/computer-use/results/ab\n"
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="run the fast deterministic Python runner self-test (no build) and exit",
    )
    sub = parser.add_subparsers(dest="command")

    run_parser = sub.add_parser(
        "run", help="build/run the Rust component benchmark and write JSON+Markdown reports"
    )
    run_parser.add_argument(
        "--ref",
        default=None,
        help="git ref to extract/build/run (default: current worktree)",
    )
    run_parser.add_argument(
        "--iterations", type=int, default=12, help="measured iterations per scenario (default 12)"
    )
    run_parser.add_argument(
        "--warmup", type=int, default=3, help="warmup iterations per scenario (default 3)"
    )
    run_parser.add_argument(
        "--out",
        default=str(BENCH_DIR / "results" / "latest"),
        help="output directory for report.json and report.md",
    )
    run_parser.add_argument("--json", default=None, help="override JSON report path")
    run_parser.add_argument("--markdown", default=None, help="override Markdown report path")
    run_parser.add_argument(
        "--no-build", action="store_true", help="reuse the existing release example binary"
    )
    run_parser.add_argument(
        "--binary", default=None, help="run an existing cua_bench binary directly (no build)"
    )
    run_parser.add_argument("--verbose", action="store_true", help="print build logs to stderr")
    run_parser.add_argument(
        "--with-matrix",
        action="store_true",
        help="also run the deterministic protocol matrix and write matrix.json/matrix.md beside the report",
    )
    run_parser.set_defaults(func=cmd_run)

    matrix_parser = sub.add_parser(
        "matrix",
        help="run the deterministic protocol-layer scenario matrix (no build, no desktop)",
    )
    matrix_parser.add_argument("--iterations", type=int, default=12)
    matrix_parser.add_argument("--warmup", type=int, default=3)
    matrix_parser.add_argument(
        "--out",
        default=str(BENCH_DIR / "results" / "matrix"),
        help="output directory for matrix.json and matrix.md",
    )

    def _cmd_matrix(matrix_args):
        matrix_report = cua_matrix.run_matrix(matrix_args.iterations, matrix_args.warmup)
        json_path, md_path = cua_matrix.write_report(matrix_report, matrix_args.out)
        print(
            f"matrix: ok={matrix_report['ok']} scenarios={len(matrix_report['scenarios'])}"
        )
        for scenario in matrix_report["scenarios"]:
            summary = summarize_samples_ns(scenario["samples"])
            print(
                f"  {scenario['name']}: p50={_fmt_ms(summary['p50_ms'])} ms "
                f"p95={_fmt_ms(summary['p95_ms'])} ms bytes={int(scenario['resources']['bytes'])} "
                f"pixels={int(scenario['resources']['pixels'])} ok={scenario['ok']}"
            )
        print(f"json: {json_path}")
        print(f"markdown: {md_path}")
        return 0 if matrix_report["ok"] else 1

    matrix_parser.set_defaults(func=_cmd_matrix)

    compare_parser = sub.add_parser(
        "compare",
        help="compare a fresh/candidate report against a frozen baseline report, or run paired A/B",
    )
    compare_parser.add_argument(
        "--baseline",
        default=str(DEFAULT_BASELINE),
        help=f"frozen baseline report JSON (default: {DEFAULT_BASELINE})",
    )
    compare_parser.add_argument(
        "--candidate",
        default=None,
        help="existing candidate report JSON to compare (skips a fresh run)",
    )
    compare_parser.add_argument(
        "--candidate-ref",
        default=None,
        help="git ref for candidate (default: current worktree; also selects ref in --ab)",
    )
    compare_parser.add_argument(
        "--baseline-ref",
        default=None,
        help="git ref for baseline in --ab (default: baseline report source commit)",
    )
    compare_parser.add_argument(
        "--ab",
        action="store_true",
        help="paired A/B: build both refs and run randomized interleaved pairs",
    )
    compare_parser.add_argument(
        "--pairs", type=int, default=5, help="number of paired runs in --ab (default 5)"
    )
    compare_parser.add_argument(
        "--iterations",
        type=int,
        default=None,
        help="measured iterations per scenario (default: baseline report iterations)",
    )
    compare_parser.add_argument(
        "--warmup",
        type=int,
        default=None,
        help="warmup iterations per scenario (default: baseline report warmup)",
    )
    compare_parser.add_argument(
        "--seed", type=int, default=20261221, help="seed for pair order and bootstrap"
    )
    compare_parser.add_argument(
        "--bootstrap",
        type=int,
        default=1000,
        help="bootstrap resamples for 95%% CIs (default 1000)",
    )
    compare_parser.add_argument(
        "--out",
        default=str(BENCH_DIR / "results" / "compare"),
        help="output directory for comparison.json and comparison.md",
    )
    compare_parser.add_argument(
        "--candidate-out",
        default=None,
        help="optional directory to save the fresh candidate report.json/report.md",
    )
    compare_parser.add_argument("--json", default=None, help="override JSON comparison path")
    compare_parser.add_argument(
        "--markdown", default=None, help="override Markdown comparison path"
    )
    compare_parser.add_argument(
        "--no-build", action="store_true", help="reuse existing release example binaries"
    )
    compare_parser.add_argument("--verbose", action="store_true", help="print build logs to stderr")
    compare_parser.set_defaults(func=cmd_compare)
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.self_test:
        try:
            return run_self_test()
        except AssertionError as error:
            print(f"self-test FAILED: {error}", file=sys.stderr)
            return 1
    if not getattr(args, "command", None):
        parser.print_help()
        return 2
    try:
        return args.func(args)
    except (RuntimeError, ValueError, FileNotFoundError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
