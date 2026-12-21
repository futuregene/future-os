#!/usr/bin/env python3
"""Run capture.py against this worktree's own dev server on port 5399.

Usage: run_capture.py <out-dir> <capture.py args...>

The main worktree's server on 5299 belongs to the user; this wrapper points the
checked-in harness at this worktree's server on 5399 and writes into the given
output directory.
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
out = sys.argv[1] if len(sys.argv) > 1 else str(ROOT / "benchmark/tenx/ui-fixes/captures/after")
sys.argv = [
    "capture.py",
    "--out", out,
    "--cdp-port", "9333",
    *sys.argv[2:],
]
raise SystemExit(capture.main())
