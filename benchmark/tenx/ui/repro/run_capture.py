#!/usr/bin/env python3
"""Run capture.py against this worktree's own dev server on port 5399.

The checked-in scenarios.json points at 5299, which on this machine is the
user's main-worktree server. This wrapper overrides only the harness port/URL
for the audit run.
"""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "scripts" / "screenshots"))
import capture  # noqa: E402

capture.SCENARIOS["desktop"]["port"] = 5399
capture.SCENARIOS["desktop"]["url"] = "http://localhost:5399/shot/"
capture.SCENARIOS["mobile"]["port"] = 8199
capture.SCENARIOS["mobile"]["url"] = "http://localhost:8199/"
sys.argv = [
    "capture.py",
    "--out", str(ROOT / "benchmark/tenx/ui/captures"),
    "--cdp-port", "9333",
    *sys.argv[1:],
]
raise SystemExit(capture.main())
