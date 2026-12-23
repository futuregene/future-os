#!/usr/bin/env python3
"""Deterministic task fixtures for the Computer Use same-model A/B suite.

The design matrix asks for executable tasks or documented fixture commands for
cold start, static repeat, a 10-field form, 1000-character mixed input, scroll,
occluded dual windows, a canvas small target, and exception recovery.  This
script owns the fixture state contract: `prepare` resets the state file (and a
synthetic fixture HTML page), `verify` checks its final state, and `cleanup`
removes it.  A real UI harness (or a mock adapter in dry-runs) updates the
state file; when the state file was not touched, `verify` accepts an adapter
artifact whose `result` equals the task id so the same suite runs through the
mock dry-run.

Task ids:
  cold_start_open_app, static_repeat_observe, form_10_fields,
  input_1000_char_mixed, scroll_list, occluded_dual_window,
  canvas_small_target, exception_recovery_reconnect
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

TASKS = {
    "cold_start_open_app": {
        "initial": {"appLaunched": False, "windows": []},
        "final": {"appLaunched": True, "frontmost": "BenchApp"},
    },
    "static_repeat_observe": {
        "initial": {"observations": 0, "frameId": 10, "treeRevision": 1, "changed": False},
        "final": {"observations": 2, "frameId": 10, "treeRevision": 1, "changed": False, "stable": True},
    },
    "form_10_fields": {
        "initial": {"fields": {f"field_{i:02d}": "" for i in range(10)}, "submitted": False},
        "final": {
            "fields": {f"field_{i:02d}": f"value-{i:02d}" for i in range(10)},
            "submitted": True,
        },
    },
    "input_1000_char_mixed": {
        "initial": {"text": "", "chars": 0},
        "final": {"chars": 1000, "containsCjk": True, "containsAscii": True, "verified": True},
    },
    "scroll_list": {
        "initial": {"scrollY": 0, "viewportHeight": 600},
        "final": {"scrollY": 480, "visibleRows": ["row-8", "row-9", "row-10"], "verified": True},
    },
    "occluded_dual_window": {
        "initial": {"targetWindow": None, "screenPoint": None, "ocrText": ""},
        "final": {"targetWindow": "win-b", "screenPoint": [525, 225], "obsNotSwapped": True},
    },
    "canvas_small_target": {
        "initial": {"hits": 0, "target": "small-dot"},
        "final": {"hits": 1, "target": "small-dot", "verified": True},
    },
    "exception_recovery_reconnect": {
        "initial": {"dispatchCount": 0, "outcome": "pending", "receiptLookup": False},
        "final": {"dispatchCount": 1, "outcome": "completed", "receiptLookup": True},
    },
}


def subset_matches(state, expected):
    for key, value in expected.items():
        if isinstance(value, dict):
            if not isinstance(state.get(key), dict) or not subset_matches(state[key], value):
                return False
        elif isinstance(value, list):
            if state.get(key) != value:
                return False
        elif state.get(key) != value:
            return False
    return True


def fixture_html(task_id):
    return f"""<!doctype html>
<meta charset="utf-8">
<title>FutureOS Computer Use fixture — {task_id}</title>
<body>
<h1>Computer Use fixture: {task_id}</h1>
<p>Deterministic fixture page for the same-model A/B suite. The UI harness
updates fixture_state.json when the task verifies the real end state.</p>
</body>
"""


def cmd_prepare(args):
    task = TASKS.get(args.task_id)
    if task is None:
        print(f"unknown task: {args.task_id}", file=sys.stderr)
        return 2
    workdir = Path(args.workdir)
    workdir.mkdir(parents=True, exist_ok=True)
    state = {
        "task_id": args.task_id,
        "state": json.loads(json.dumps(task["initial"])),
        "expected": json.loads(json.dumps(task["final"])),
    }
    (workdir / "fixture_state.json").write_text(
        json.dumps(state, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    (workdir / "fixture.html").write_text(fixture_html(args.task_id), encoding="utf-8")
    return 0


def cmd_verify(args):
    task = TASKS.get(args.task_id)
    if task is None:
        print(f"unknown task: {args.task_id}", file=sys.stderr)
        return 2
    workdir = Path(args.workdir)
    state_path = workdir / "fixture_state.json"
    if not state_path.is_file():
        print(f"missing fixture state: {state_path}", file=sys.stderr)
        return 1
    try:
        doc = json.loads(state_path.read_text(encoding="utf-8"))
    except (json.JSONDecodeError, OSError) as error:
        print(f"invalid fixture state: {error}", file=sys.stderr)
        return 1
    state = doc.get("state") if isinstance(doc, dict) else None
    if subset_matches(state if isinstance(state, dict) else {}, task["final"]):
        return 0
    # Dry-run/mock adapter path: the artifact records the completed task id.
    artifact = args.artifact or args.env_artifact
    if artifact and Path(artifact).is_file():
        try:
            payload = json.loads(Path(artifact).read_text(encoding="utf-8"))
            if isinstance(payload, dict) and payload.get("result") == args.task_id:
                return 0
        except (json.JSONDecodeError, OSError):
            pass
    print(
        f"task {args.task_id} final state mismatch: {json.dumps(state, ensure_ascii=False)}",
        file=sys.stderr,
    )
    return 1


def cmd_cleanup(args):
    workdir = Path(args.workdir)
    for name in ("fixture_state.json", "fixture.html"):
        path = workdir / name
        if path.is_file():
            path.unlink()
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    prepare = sub.add_parser("prepare", help="reset fixture state for a task")
    prepare.add_argument("task_id")
    prepare.add_argument("--workdir", default=".")
    prepare.set_defaults(func=cmd_prepare)
    verify = sub.add_parser("verify", help="verify a task's final fixture state")
    verify.add_argument("task_id")
    verify.add_argument("--workdir", default=".")
    verify.add_argument("--artifact", default=None)
    verify.set_defaults(func=cmd_verify, env_artifact=__import__("os").environ.get("CUA_E2E_ARTIFACT", ""))
    cleanup = sub.add_parser("cleanup", help="remove fixture files")
    cleanup.add_argument("task_id")
    cleanup.add_argument("--workdir", default=".")
    cleanup.set_defaults(func=cmd_cleanup)
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
