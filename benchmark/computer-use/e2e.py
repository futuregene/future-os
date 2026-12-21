#!/usr/bin/env python3
"""Same-model end-to-end A/B runner for Computer Use.

The runner is deliberately model-agnostic: a small adapter command starts one
agent attempt for a frozen task and writes an artifact JSON. The runner owns
task order, pairing, fixture resets, timeouts, verification, token accounting
and paired bootstrap statistics so baseline and candidate are compared under
identical settings.

No third-party packages are required. Run ``--self-test`` for a complete
mock/dry-run of the protocol.
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import json
import math
import os
import platform
import random
import shlex
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any

SCHEMA = "futureos.cua.e2e.v1"
RUNNER_VERSION = 1
DEFAULT_PAIRS = 5
DEFAULT_TIMEOUT_S = 120.0
DEFAULT_BOOTSTRAP = 1000


def canonical_json(value: Any) -> str:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def digest(value: Any) -> str:
    return hashlib.sha256(canonical_json(value).encode("utf-8")).hexdigest()


def percentile(samples: list[float], q: float) -> float | None:
    if not samples:
        return None
    ordered = sorted(samples)
    if len(ordered) == 1:
        return ordered[0]
    pos = (len(ordered) - 1) * q
    lo = math.floor(pos)
    hi = math.ceil(pos)
    if lo == hi:
        return ordered[lo]
    weight = pos - lo
    return ordered[lo] * (1 - weight) + ordered[hi] * weight


def balanced_pair_orders(pairs: int, seed: int) -> list[list[str]]:
    """Alternate the starting variant, then shuffle deterministically."""
    rng = random.Random(seed)
    orders: list[list[str]] = []
    for index in range(pairs):
        if index % 2 == 0:
            orders.append(["baseline", "candidate"])
        else:
            orders.append(["candidate", "baseline"])
    rng.shuffle(orders)
    return orders


def substitute(value: str, context: dict[str, str]) -> str:
    # str.replace avoids interpreting braces that are not placeholders (for
    # example jq/python snippets passed to sh -c).
    out = value
    for key, replacement in context.items():
        out = out.replace("{" + key + "}", replacement)
    return out


def command_for(spec: Any, context: dict[str, str]) -> list[str]:
    if isinstance(spec, str):
        spec = shlex.split(spec)
    if not isinstance(spec, list) or not spec or not all(isinstance(part, str) for part in spec):
        raise ValueError(f"command must be a non-empty string or string list, got {spec!r}")
    return [substitute(part, context) for part in spec]


def run_command(
    command: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    timeout_s: float,
    capture_limit: int = 4000,
) -> dict[str, Any]:
    started = time.perf_counter()
    try:
        proc = subprocess.run(
            command,
            cwd=str(cwd),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout_s,
        )
        return {
            "returncode": proc.returncode,
            "timed_out": False,
            "elapsed_s": time.perf_counter() - started,
            "stdout": (proc.stdout or "")[-capture_limit:],
            "stderr": (proc.stderr or "")[-capture_limit:],
        }
    except subprocess.TimeoutExpired as error:
        stdout = error.stdout.decode("utf-8", "replace") if isinstance(error.stdout, bytes) else (error.stdout or "")
        stderr = error.stderr.decode("utf-8", "replace") if isinstance(error.stderr, bytes) else (error.stderr or "")
        return {
            "returncode": None,
            "timed_out": True,
            "elapsed_s": time.perf_counter() - started,
            "stdout": stdout[-capture_limit:],
            "stderr": stderr[-capture_limit:],
        }


def parse_tokens(raw: Any) -> dict[str, int] | None:
    if not isinstance(raw, dict):
        return None
    parsed: dict[str, int] = {}
    for key in ("input", "output"):
        value = raw.get(key)
        if isinstance(value, bool) or not isinstance(value, int) or value < 0:
            return None
        parsed[key] = value
    for key in ("reasoning", "cached"):
        if key in raw:
            value = raw[key]
            if isinstance(value, bool) or not isinstance(value, int) or value < 0:
                return None
            parsed[key] = value
    parsed["total"] = parsed["input"] + parsed["output"] + parsed.get("reasoning", 0)
    return parsed


def nonnegative_int(raw: Any) -> int | None:
    if isinstance(raw, bool) or not isinstance(raw, int) or raw < 0:
        return None
    return raw


class Runner:
    def __init__(self, config: dict[str, Any], run_dir: Path, bootstrap: int):
        self.config = config
        self.run_dir = run_dir.resolve()
        self.project_root = Path.cwd()
        self.bootstrap = bootstrap
        self.model = config["model"]
        self.tasks = config["tasks"]
        self.variants = config["variants"]
        self.pairs = int(config.get("pairs", DEFAULT_PAIRS))
        self.seed = int(config.get("seed", 1))
        self.timeout_s = float(config.get("timeout_s", DEFAULT_TIMEOUT_S))
        self.prepare_timeout_s = float(config.get("prepare_timeout_s", 60.0))
        self.verify_timeout_s = float(config.get("verify_timeout_s", 60.0))
        self.attempts: list[dict[str, Any]] = []

    def validate(self) -> None:
        if "baseline" not in self.variants or "candidate" not in self.variants:
            raise ValueError("config.variants requires baseline and candidate entries")
        if not isinstance(self.model, dict) or not self.model.get("id"):
            raise ValueError("config.model requires id")
        if not isinstance(self.tasks, list) or not self.tasks:
            raise ValueError("config.tasks must be a non-empty list")
        seen: set[str] = set()
        for task in self.tasks:
            if not isinstance(task, dict) or not task.get("id") or not task.get("prompt"):
                raise ValueError(f"task requires id and prompt: {task!r}")
            if task["id"] in seen:
                raise ValueError(f"duplicate task id: {task['id']}")
            seen.add(task["id"])
            if not task.get("verify"):
                raise ValueError(f"task {task['id']} requires a verify command")
        if self.pairs < 1:
            raise ValueError("pairs must be >= 1")

    def task_context(self, task: dict[str, Any], variant: str, pair: int, artifact: Path, artifact_dir: Path, workdir: Path) -> dict[str, str]:
        return {
            "task_id": str(task["id"]),
            "prompt": str(task["prompt"]),
            "variant": variant,
            "pair": str(pair),
            "run_dir": str(self.run_dir),
            "project_root": str(self.project_root),
            "artifact": str(artifact),
            "artifact_dir": str(artifact_dir),
            "workdir": str(workdir),
        }

    def base_env(self, variant: str, task: dict[str, Any], pair: int, artifact: Path, artifact_dir: Path, workdir: Path, task_file: Path) -> dict[str, str]:
        env = os.environ.copy()
        variant_env = self.variants[variant].get("env") or {}
        if not isinstance(variant_env, dict):
            raise ValueError(f"variant {variant} env must be an object")
        for key, value in variant_env.items():
            env[str(key)] = substitute(str(value), self.task_context(task, variant, pair, artifact, artifact_dir, workdir))
        env.update(
            {
                "CUA_E2E_RUNNER_VERSION": str(RUNNER_VERSION),
                "CUA_E2E_TASK_ID": str(task["id"]),
                "CUA_E2E_PROMPT": str(task["prompt"]),
                "CUA_E2E_TASK_FILE": str(task_file),
                "CUA_E2E_VARIANT": variant,
                "CUA_E2E_PAIR": str(pair),
                "CUA_E2E_MODEL_ID": str(self.model["id"]),
                "CUA_E2E_MODEL_VERSION": str(self.model.get("version", "")),
                "CUA_E2E_ARTIFACT": str(artifact),
                "CUA_E2E_ARTIFACT_DIR": str(artifact_dir),
                "CUA_E2E_WORKDIR": str(workdir),
                "CUA_E2E_RUN_DIR": str(self.run_dir),
            }
        )
        return env

    def run_attempt(self, task: dict[str, Any], variant: str, pair: int, order_index: int) -> dict[str, Any]:
        task_id = str(task["id"])
        attempt_dir = self.run_dir / "attempts" / f"pair-{pair:03d}-{task_id}-{variant}-{order_index:02d}"
        artifact_dir = attempt_dir / "artifacts"
        workdir = attempt_dir / "work"
        artifact_dir.mkdir(parents=True, exist_ok=True)
        workdir.mkdir(parents=True, exist_ok=True)
        artifact = artifact_dir / "result.json"
        task_file = attempt_dir / "task.json"
        task_file.write_text(json.dumps(task, ensure_ascii=False, indent=2), encoding="utf-8")
        context = self.task_context(task, variant, pair, artifact, artifact_dir, workdir)
        env = self.base_env(variant, task, pair, artifact, artifact_dir, workdir, task_file)
        row: dict[str, Any] = {
            "task_id": task_id,
            "variant": variant,
            "pair": pair,
            "order_index": order_index,
            "success": False,
            "failure_class": None,
            "wall_clock_s": 0.0,
            "tokens": None,
            "tool_calls": None,
            "helper_calls": None,
            "model_id": None,
            "model_version": None,
            "artifact": str(artifact),
            "verifier": None,
            "adapter": None,
            "prepare": None,
            "cleanup": None,
        }
        variant_spec = self.variants[variant]
        try:
            # Fixture preparation is outside the measured task wall clock.
            for spec in task.get("prepare") or []:
                prepared = run_command(
                    command_for(spec, context), cwd=workdir, env=env, timeout_s=self.prepare_timeout_s
                )
                row["prepare"] = prepared
                if prepared["timed_out"] or prepared["returncode"] != 0:
                    row["failure_class"] = "harness_error"
                    return self.finish_attempt(row, task, context, workdir, env, skip_cleanup=False)
            adapter = variant_spec.get("adapter")
            if not adapter:
                raise ValueError(f"variant {variant} requires adapter")
            started = time.perf_counter()
            step = run_command(
                command_for(adapter, context),
                cwd=workdir,
                env=env,
                timeout_s=float(task.get("timeout_s", self.timeout_s)),
            )
            row["adapter"] = step
            if step["timed_out"]:
                row["failure_class"] = "timeout"
                row["wall_clock_s"] = time.perf_counter() - started
                return self.finish_attempt(row, task, context, workdir, env, skip_verifier=True)
            # Read the adapter artifact even on non-zero exit so tokens/model
            # evidence is retained whenever the adapter produced it.
            payload: dict[str, Any] | None = None
            if artifact.is_file():
                try:
                    raw_payload = json.loads(artifact.read_text(encoding="utf-8"))
                    if isinstance(raw_payload, dict):
                        payload = raw_payload
                except (json.JSONDecodeError, OSError):
                    payload = None
            if payload is not None:
                row["tokens"] = parse_tokens(payload.get("tokens"))
                row["tool_calls"] = nonnegative_int(payload.get("tool_calls"))
                row["helper_calls"] = nonnegative_int(payload.get("helper_calls"))
                row["model_id"] = payload.get("model_id") if isinstance(payload.get("model_id"), str) else None
                row["model_version"] = payload.get("model_version") if isinstance(payload.get("model_version"), str) else None
            if step["returncode"] != 0:
                row["failure_class"] = "agent_error"
                row["wall_clock_s"] = time.perf_counter() - started
                return self.finish_attempt(row, task, context, workdir, env, skip_verifier=True)
            if payload is None:
                row["failure_class"] = "adapter_contract_error"
                row["wall_clock_s"] = time.perf_counter() - started
                return self.finish_attempt(row, task, context, workdir, env, skip_verifier=True)
            expected_model_id = str(self.model["id"])
            expected_model_version = str(self.model.get("version", ""))
            contract_errors: list[str] = []
            if row["tokens"] is None:
                contract_errors.append("tokens must contain non-negative integer input/output")
            if row["tool_calls"] is None:
                contract_errors.append("tool_calls must be a non-negative integer")
            if row["model_id"] != expected_model_id:
                contract_errors.append(f"model_id {row['model_id']!r} != {expected_model_id!r}")
            if expected_model_version and row["model_version"] != expected_model_version:
                contract_errors.append(f"model_version {row['model_version']!r} != {expected_model_version!r}")
            if contract_errors:
                row["failure_class"] = "adapter_contract_error"
                row["contract_errors"] = contract_errors
                row["wall_clock_s"] = time.perf_counter() - started
                return self.finish_attempt(row, task, context, workdir, env, skip_verifier=True)
            verifier = run_command(
                command_for(task["verify"], context),
                cwd=workdir,
                env=env,
                timeout_s=float(task.get("verify_timeout_s", self.verify_timeout_s)),
            )
            row["verifier"] = verifier
            row["wall_clock_s"] = time.perf_counter() - started
            if verifier["timed_out"]:
                row["failure_class"] = "verifier_timeout"
            elif verifier["returncode"] != 0:
                row["failure_class"] = "wrong_result"
            else:
                row["success"] = True
            return self.finish_attempt(row, task, context, workdir, env)
        except Exception as error:  # keep one bad attempt from losing the run
            row["failure_class"] = "harness_error"
            row["error"] = f"{type(error).__name__}: {error}"
            return self.finish_attempt(row, task, context, workdir, env, skip_verifier=True)

    def finish_attempt(
        self,
        row: dict[str, Any],
        task: dict[str, Any],
        context: dict[str, str],
        workdir: Path,
        env: dict[str, str],
        *,
        skip_cleanup: bool = False,
        skip_verifier: bool = False,
    ) -> dict[str, Any]:
        if skip_cleanup:
            row["cleanup"] = None
        else:
            for spec in task.get("cleanup") or []:
                cleaned = run_command(command_for(spec, context), cwd=workdir, env=env, timeout_s=self.prepare_timeout_s)
                row["cleanup"] = cleaned
                if cleaned["timed_out"] or cleaned["returncode"] != 0:
                    if row["success"]:
                        row["success"] = False
                        row["failure_class"] = "cleanup_error"
        self.attempts.append(row)
        return row

    def execute(self) -> list[dict[str, Any]]:
        orders = balanced_pair_orders(self.pairs, self.seed)
        task_ids = [str(task["id"]) for task in self.tasks]
        by_id = {str(task["id"]): task for task in self.tasks}
        for pair, order in enumerate(orders, start=1):
            pair_tasks = list(task_ids)
            random.Random(self.seed * 1009 + pair).shuffle(pair_tasks)
            for task_id in pair_tasks:
                for order_index, variant in enumerate(order):
                    self.run_attempt(by_id[task_id], variant, pair, order_index)
        return self.attempts


def attempt_metric_row(row: dict[str, Any]) -> dict[str, Any]:
    return {
        "task_id": row["task_id"],
        "variant": row["variant"],
        "pair": row["pair"],
        "success": bool(row["success"]),
        "failure_class": row["failure_class"],
        "wall_clock_s": float(row["wall_clock_s"]),
        "tokens_total": row["tokens"]["total"] if row["tokens"] else 0,
        "tokens": row["tokens"],
        "tool_calls": row["tool_calls"],
        "helper_calls": row["helper_calls"],
    }


def variant_summary(rows: list[dict[str, Any]]) -> dict[str, Any]:
    successful = [row for row in rows if row["success"]]
    walls = [float(row["wall_clock_s"]) for row in rows]
    success_walls = [float(row["wall_clock_s"]) for row in successful]
    token_rows = [row["tokens"] for row in rows if row["tokens"]]
    tokens_total = sum(token["total"] for token in token_rows)
    successes = len(successful)
    failures_by_class: dict[str, int] = {}
    for row in rows:
        if row["failure_class"]:
            failures_by_class[row["failure_class"]] = failures_by_class.get(row["failure_class"], 0) + 1
    return {
        "attempts": len(rows),
        "correct_successes": successes,
        "success_rate": (successes / len(rows)) if rows else None,
        "failure_counts": failures_by_class,
        "total_wall_clock_all_attempts_s": sum(walls),
        "wall_clock_per_correct_success_s": (sum(walls) / successes) if successes else None,
        "wall_clock_successful_p50_s": percentile(success_walls, 0.50),
        "wall_clock_successful_p95_s": percentile(success_walls, 0.95),
        "wall_clock_all_p50_s": percentile(walls, 0.50),
        "wall_clock_all_p95_s": percentile(walls, 0.95),
        "tokens_total": tokens_total,
        "tokens_per_correct_success": (tokens_total / successes) if successes else None,
        "tokens_by_kind": {
            kind: sum(token.get(kind, 0) for token in token_rows)
            for kind in ("input", "output", "reasoning", "cached")
        },
        "tool_calls_total": sum(row["tool_calls"] or 0 for row in rows),
        "helper_calls_total": sum(row["helper_calls"] or 0 for row in rows),
    }


def summarize(attempts: list[dict[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {
        "baseline": variant_summary([row for row in attempts if row["variant"] == "baseline"]),
        "candidate": variant_summary([row for row in attempts if row["variant"] == "candidate"]),
        "per_task": {},
    }
    task_ids = sorted({row["task_id"] for row in attempts})
    for task_id in task_ids:
        result["per_task"][task_id] = {
            variant: variant_summary([row for row in attempts if row["task_id"] == task_id and row["variant"] == variant])
            for variant in ("baseline", "candidate")
        }
    return result


def primary_metric(summary: dict[str, Any], key: str) -> float | None:
    baseline = summary["baseline"].get(key)
    candidate = summary["candidate"].get(key)
    if baseline is None or candidate is None or baseline <= 0:
        return None
    return candidate / baseline


def paired_bootstrap(attempts: list[dict[str, Any]], metric: str, seed: int, resamples: int) -> dict[str, Any]:
    blocks: dict[tuple[int, str], dict[str, dict[str, Any]]] = {}
    for row in attempts:
        key = (int(row["pair"]), str(row["task_id"]))
        blocks.setdefault(key, {}).setdefault(row["variant"], row)
    usable = [block for block in blocks.values() if "baseline" in block and "candidate" in block]
    if not usable:
        return {"point_ratio": None, "ci_low": None, "ci_high": None, "verdict": "no_data", "resamples": 0}
    point = primary_metric(summarize(attempts), metric)
    rng = random.Random(seed + 7919)
    values: list[float] = []
    for _ in range(resamples):
        sample = [usable[rng.randrange(len(usable))] for _ in usable]
        rows = [block[variant] for block in sample for variant in ("baseline", "candidate")]
        ratio = primary_metric(summarize(rows), metric)
        if ratio is not None:
            values.append(ratio)
    if point is None or not values:
        low = high = None
        verdict = "no_data"
    else:
        low = percentile(values, 0.025)
        high = percentile(values, 0.975)
        if low is not None and high is not None and high < 1:
            verdict = "faster"
        elif low is not None and high is not None and low > 1:
            verdict = "slower"
        else:
            verdict = "inconclusive"
    return {
        "point_ratio": point,
        "ci_low": low,
        "ci_high": high,
        "verdict": verdict,
        "resamples": len(values),
    }


def comparison_payload(attempts: list[dict[str, Any]], seed: int, resamples: int) -> dict[str, Any]:
    summary = summarize(attempts)
    primary = paired_bootstrap(attempts, "wall_clock_per_correct_success_s", seed, resamples)
    tokens = paired_bootstrap(attempts, "tokens_per_correct_success", seed, resamples)
    base = summary["baseline"]
    cand = summary["candidate"]
    success_delta = (
        cand["success_rate"] - base["success_rate"]
        if base["success_rate"] is not None and cand["success_rate"] is not None
        else None
    )
    return {
        "primary_endpoint": "wall_clock_per_correct_success_s",
        "wall_clock_per_correct_success": primary,
        "tokens_per_correct_success": tokens,
        "success_rate_delta": success_delta,
        "p50_successful_ratio": (
            cand["wall_clock_successful_p50_s"] / base["wall_clock_successful_p50_s"]
            if base["wall_clock_successful_p50_s"] and cand["wall_clock_successful_p50_s"]
            else None
        ),
        "p95_successful_ratio": (
            cand["wall_clock_successful_p95_s"] / base["wall_clock_successful_p95_s"]
            if base["wall_clock_successful_p95_s"] and cand["wall_clock_successful_p95_s"]
            else None
        ),
    }


def render_markdown(report: dict[str, Any]) -> str:
    lines = [
        "# Computer Use end-to-end A/B",
        "",
        f"- suite: `{report['suite']}`",
        f"- tasks digest: `{report['tasks_digest']}`",
        f"- config digest: `{report['config_digest']}`",
        f"- model: `{report['model']['id']}` / `{report['model'].get('version', '')}`",
        f"- pairs: {report['pairs']} · seed: {report['seed']} · attempts: {len(report['attempts'])}",
        f"- host: {report['host']}",
        "",
        "## Summary",
        "",
        "| variant | attempts | correct | success rate | wall/correct (s) | tokens/correct | tool calls |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for variant in ("baseline", "candidate"):
        s = report["summary"][variant]
        wall = "n/a" if s["wall_clock_per_correct_success_s"] is None else f"{s['wall_clock_per_correct_success_s']:.3f}"
        tokens = "n/a" if s["tokens_per_correct_success"] is None else f"{s['tokens_per_correct_success']:.1f}"
        rate = "n/a" if s["success_rate"] is None else f"{s['success_rate']:.2%}"
        lines.append(
            f"| {variant} | {s['attempts']} | {s['correct_successes']} | {rate} | {wall} | {tokens} | {s['tool_calls_total']} |"
        )
    comp = report["comparison"]
    primary = comp["wall_clock_per_correct_success"]
    ratio = "n/a" if primary.get("point_ratio") is None else f"{primary['point_ratio']:.3f}"
    ci = (
        "n/a"
        if primary.get("ci_low") is None or primary.get("ci_high") is None
        else f"[{primary['ci_low']:.3f}, {primary['ci_high']:.3f}]"
    )
    lines += [
        "",
        f"- primary wall/correct ratio (candidate/baseline): **{ratio}** · 95% CI {ci} · **{primary['verdict']}**",
        f"- tokens/correct ratio: {fmt_ratio(comp['tokens_per_correct_success'].get('point_ratio'))}",
        f"- success rate delta: {comp['success_rate_delta']}",
        f"- successful P50 ratio: {fmt_ratio(comp['p50_successful_ratio'])}",
        f"- successful P95 ratio: {fmt_ratio(comp['p95_successful_ratio'])}",
        "",
        "## Per task",
        "",
        "| task | baseline correct | candidate correct | baseline wall/correct | candidate wall/correct | ratio |",
        "| --- | ---: | ---: | ---: | ---: | ---: |",
    ]
    for task_id, pair in report["summary"]["per_task"].items():
        base = pair["baseline"]
        cand = pair["candidate"]
        wall_ratio = (
            cand["wall_clock_per_correct_success_s"] / base["wall_clock_per_correct_success_s"]
            if base["wall_clock_per_correct_success_s"] and cand["wall_clock_per_correct_success_s"]
            else None
        )
        lines.append(
            f"| {task_id} | {base['correct_successes']}/{base['attempts']} | {cand['correct_successes']}/{cand['attempts']} | "
            f"{fmt_seconds(base['wall_clock_per_correct_success_s'])} | {fmt_seconds(cand['wall_clock_per_correct_success_s'])} | {fmt_ratio(wall_ratio)} |"
        )
    lines += ["", "## Failures", ""]
    failed = [row for row in report["attempts"] if row["failure_class"]]
    if not failed:
        lines.append("None.")
    else:
        for row in failed:
            lines.append(
                f"- pair {row['pair']} · `{row['task_id']}` · {row['variant']} · `{row['failure_class']}`"
            )
    return "\n".join(lines) + "\n"


def fmt_ratio(value: float | None) -> str:
    return "n/a" if value is None else f"{value:.3f}"


def fmt_seconds(value: float | None) -> str:
    return "n/a" if value is None else f"{value:.3f}"


def write_reports(report: dict[str, Any], out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "report.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    (out_dir / "report.md").write_text(render_markdown(report), encoding="utf-8")


def run_from_config(config: dict[str, Any], out_dir: Path, bootstrap: int) -> dict[str, Any]:
    runner = Runner(config, out_dir, bootstrap)
    runner.validate()
    runner.run_dir.mkdir(parents=True, exist_ok=True)
    started = time.time()
    attempts = runner.execute()
    report = {
        "schema": SCHEMA,
        "runner_version": RUNNER_VERSION,
        "suite": config.get("suite", "cua-e2e"),
        "tasks_digest": digest(config["tasks"]),
        "config_digest": digest(
            {
                "model": config["model"],
                "tasks": config["tasks"],
                "variants": config["variants"],
                "pairs": config.get("pairs", DEFAULT_PAIRS),
                "seed": config.get("seed", 1),
            }
        ),
        "model": config["model"],
        "pairs": int(config.get("pairs", DEFAULT_PAIRS)),
        "seed": int(config.get("seed", 1)),
        "started_at": started,
        "host": platform.platform(),
        "variants": {
            variant: {key: value for key, value in spec.items() if key != "env"}
            for variant, spec in config["variants"].items()
        },
        "attempts": attempts,
        "summary": summarize(attempts),
        "comparison": comparison_payload(attempts, int(config.get("seed", 1)), bootstrap),
        "ok": all(row["failure_class"] is None for row in attempts),
    }
    write_reports(report, out_dir)
    return report


def load_config(path: Path) -> dict[str, Any]:
    data = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError("config must be a JSON object")
    return data


MOCK_ADAPTER = r'''
import json, os, sys, time
mode = os.environ.get("CUA_E2E_MOCK_MODE", "normal")
task = os.environ.get("CUA_E2E_TASK_ID", "")
delay = float(os.environ.get("CUA_E2E_MOCK_DELAY", "0.01"))
time.sleep(delay)
artifact = os.environ.get("CUA_E2E_ARTIFACT", "")
model_id = os.environ.get("CUA_E2E_MODEL_ID", "")
model_version = os.environ.get("CUA_E2E_MODEL_VERSION", "")
result = "fail" if task == "fail_task" else task
payload = {
    "result": result,
    "model_id": model_id,
    "model_version": model_version,
    "tokens": {"input": int(os.environ.get("CUA_E2E_MOCK_INPUT", "100")),
               "output": int(os.environ.get("CUA_E2E_MOCK_OUTPUT", "20"))},
    "tool_calls": 2,
}
if mode == "missing_tokens":
    del payload["tokens"]
with open(artifact, "w", encoding="utf-8") as handle:
    json.dump(payload, handle)
'''


def self_test() -> None:
    with tempfile.TemporaryDirectory(prefix="cua-e2e-selftest.") as temp:
        root = Path(temp)
        adapter = root / "mock_adapter.py"
        adapter.write_text(MOCK_ADAPTER, encoding="utf-8")
        verify = ["sh", "-c", "grep -q '\"result\": \"{task_id}\"' '{artifact}'"]
        tasks = [
            {"id": f"task_{index}", "prompt": f"Do task {index}", "verify": verify, "timeout_s": 5}
            for index in range(3)
        ] + [{"id": "fail_task", "prompt": "Always fails", "verify": verify, "timeout_s": 5}]
        config = {
            "suite": "cua-e2e-selftest",
            "seed": 17,
            "pairs": 4,
            "timeout_s": 5,
            "model": {"id": "future/deepseek-flash", "version": "selftest-v1"},
            "tasks": tasks,
            "variants": {
                "baseline": {
                    "adapter": [sys.executable, str(adapter)],
                    "env": {"CUA_E2E_MOCK_DELAY": "0.03", "CUA_E2E_MOCK_INPUT": "100"},
                },
                "candidate": {
                    "adapter": [sys.executable, str(adapter)],
                    "env": {"CUA_E2E_MOCK_DELAY": "0.005", "CUA_E2E_MOCK_INPUT": "60"},
                },
            },
        }
        out_a = root / "run-a"
        report = run_from_config(copy.deepcopy(config), out_a, bootstrap=50)
        assert report["schema"] == SCHEMA
        assert len(report["attempts"]) == 4 * 4 * 2, len(report["attempts"])
        assert report["summary"]["baseline"]["correct_successes"] == 12
        assert report["summary"]["candidate"]["correct_successes"] == 12
        assert report["summary"]["baseline"]["success_rate"] == 12 / 16
        assert report["comparison"]["wall_clock_per_correct_success"]["verdict"] == "faster", report["comparison"]
        assert report["comparison"]["tokens_per_correct_success"]["point_ratio"] < 1
        assert report["ok"] is False  # fail_task intentionally fails verification
        orders = {}
        for row in report["attempts"]:
            orders.setdefault(row["pair"], []).append((row["task_id"], row["variant"]))
        for pair, rows in orders.items():
            for task in tasks:
                variants = [variant for task_id, variant in rows if task_id == task["id"]]
                assert sorted(variants) == ["baseline", "candidate"], (pair, task["id"], variants)
        # Determinism: same seed reproduces the pair ordering and attempt rows.
        report_b = run_from_config(copy.deepcopy(config), root / "run-b", bootstrap=50)
        assert [(r["pair"], r["task_id"], r["variant"]) for r in report["attempts"]] == [
            (r["pair"], r["task_id"], r["variant"]) for r in report_b["attempts"]
        ]
        assert (out_a / "report.json").is_file() and (out_a / "report.md").is_file()
        # Adapter contract failure: missing tokens is classified, not estimated.
        bad = copy.deepcopy(config)
        bad["tasks"] = [tasks[0]]
        bad["pairs"] = 1
        bad["variants"]["candidate"]["env"]["CUA_E2E_MOCK_MODE"] = "missing_tokens"
        bad_report = run_from_config(bad, root / "bad-run", bootstrap=10)
        assert all(
            row["failure_class"] == "adapter_contract_error"
            for row in bad_report["attempts"]
            if row["variant"] == "candidate"
        ), bad_report["attempts"]
        assert bad_report["summary"]["candidate"]["tokens_per_correct_success"] is None
        # The real agent adapter's exact-accounting contract, exercised through
        # a fake `future` binary (no model or desktop required).
        adapter_path = Path(__file__).resolve().parent / "e2e_agent_adapter.py"
        proc = subprocess.run(
            [sys.executable, str(adapter_path), "--self-test"],
            capture_output=True,
            text=True,
            check=False,
        )
        assert proc.returncode == 0, proc.stdout + proc.stderr
        # The design-matrix suite config is valid and its fixture script works.
        suite_path = Path(__file__).resolve().parent / "e2e.suite.example.json"
        suite = load_config(suite_path)
        suite_runner = Runner(copy.deepcopy(suite), root / "suite-check", 10)
        suite_runner.validate()
        task_ids = {task["id"] for task in suite["tasks"]}
        for required in (
            "form_10_fields",
            "scroll_list",
            "occluded_dual_window",
            "exception_recovery_reconnect",
        ):
            assert required in task_ids, task_ids
        fixtures_path = Path(__file__).resolve().parent / "e2e_task_fixtures.py"
        workdir = root / "fixture-work"
        for task_id in task_ids:
            for command in (
                ["prepare", task_id, "--workdir", str(workdir)],
                ["cleanup", task_id, "--workdir", str(workdir)],
            ):
                done = subprocess.run(
                    [sys.executable, str(fixtures_path), *command],
                    capture_output=True,
                    text=True,
                    check=False,
                )
                assert done.returncode == 0, done.stdout + done.stderr
        benchapp_path = Path(__file__).resolve().parent / "benchapp.py"
        benchapp = subprocess.run(
            [sys.executable, str(benchapp_path), "--self-test"],
            capture_output=True,
            text=True,
            check=False,
        )
        assert benchapp.returncode == 0, benchapp.stdout + benchapp.stderr
        print(
            "E2E SELFTEST PASS: paired ordering, verification, token/wall metrics, "
            "paired bootstrap, deterministic replay, adapter contract failure, "
            "real agent adapter + design-matrix suite fixtures + BenchApp state server"
        )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("self-test", help="run the mock/dry-run protocol self-test")
    run = sub.add_parser("run", help="run a paired same-model A/B suite")
    run.add_argument("--config", required=True, type=Path, help="suite JSON config")
    run.add_argument("--out", required=True, type=Path, help="output directory for report.json/report.md")
    run.add_argument("--bootstrap", type=int, default=DEFAULT_BOOTSTRAP, help="paired bootstrap resamples")
    args = parser.parse_args(argv)
    if args.command == "self-test":
        self_test()
        return 0
    try:
        config = load_config(args.config)
        report = run_from_config(config, args.out, args.bootstrap)
    except Exception as error:
        print(f"error: {error}", file=sys.stderr)
        return 2
    print(json.dumps({"ok": report["ok"], "out": str(args.out), "summary": report["summary"], "comparison": report["comparison"]}, ensure_ascii=False, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
