#!/usr/bin/env python3
"""Run a small A/B/C pilot for FutureOS Persistent mode against a live Agent.

A = ordinary single run
B = ordinary run, scripted user follows up with "继续" while verification fails
C = Persistent mode on the same initial run with an independent verify command

This is a reusable pilot, not the full 30-task release study in
docs/architecture/persistent.zh-CN.md. Requires an isolated Agent and the
built `future` CLI; set FUTURE_HOME and FUTURE_AGENT_GRPC_ADDR.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import time
import uuid
from pathlib import Path
from typing import Any, Callable


SID_RE = re.compile(r"session ([0-9a-f-]{36})")
TERMINAL = {"done", "paused", "stopped"}


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


class Harness:
    def __init__(self, args: argparse.Namespace) -> None:
        self.future = str(Path(args.future).resolve())
        self.home = args.home
        self.grpc = args.grpc_addr
        self.timeout = args.timeout
        self.env = dict(os.environ)
        self.env["FUTURE_HOME"] = self.home
        self.env["FUTURE_AGENT_GRPC_ADDR"] = self.grpc

    def cli(self, args: list[str], cwd: Path, timeout: int | None = None) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [self.future, *args],
            cwd=str(cwd),
            env=self.env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            timeout=timeout or self.timeout,
        )

    def session_status(self, sid: str, cwd: Path) -> dict[str, Any]:
        proc = self.cli(["session", "status", sid, "--json"], cwd, 30)
        if proc.returncode != 0:
            raise RuntimeError(proc.stdout[-2000:])
        return json.loads(proc.stdout)

    def persistent_status(self, sid: str, cwd: Path) -> dict[str, Any]:
        proc = self.cli(["persistent", "status", sid, "--json"], cwd, 30)
        if proc.returncode != 0:
            raise RuntimeError(proc.stdout[-2000:])
        return json.loads(proc.stdout)

    def create_session(self, model: str, prompt: str, cwd: Path) -> str:
        proc = self.cli(
            [
                "run", "--no-wait", "--no-title", "--model", model,
                "--permission", "all", prompt,
            ],
            cwd,
        )
        if proc.returncode != 0:
            raise RuntimeError(proc.stdout[-2000:])
        match = SID_RE.search(proc.stdout)
        if not match:
            raise RuntimeError(f"no session id in ack: {proc.stdout[-500:]}")
        return match.group(1)

    def wait_idle(self, sid: str, cwd: Path, deadline: float) -> None:
        while time.time() < deadline:
            status = self.session_status(sid, cwd)
            if not status.get("isStreaming") and not status.get("queuedRuns"):
                return
            time.sleep(1)
        raise TimeoutError(f"session {sid} still busy")

    def manual_continue(self, sid: str, cwd: Path, deadline: float) -> None:
        proc = self.cli(["run", "--no-wait", "--no-title", "--session", sid, "继续"], cwd)
        if proc.returncode != 0:
            raise RuntimeError(proc.stdout[-2000:])
        self.wait_idle(sid, cwd, deadline)


def install_verify(meta: Path, name: str, body: str) -> Path:
    path = meta / f"verify_{name}.py"
    write(path, body)
    return path


def verify_debug(ws: Path, meta: Path) -> bool:
    proc = subprocess.run(
        [sys.executable, str(meta / "verify_debug.py"), str(ws)],
        text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    return proc.returncode == 0


def setup_debug(ws: Path, meta: Path) -> tuple[str, Path, Callable[[Path, Path], bool]]:
    write(ws / "app.py", "def add(a, b):\n    return a - b\n")
    test = ws / "test_app.py"
    write(
        test,
        "import unittest\nfrom app import add\n\n\n"
        "class TestAdd(unittest.TestCase):\n"
        "    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n\n"
        "    def test_add_negative(self):\n        self.assertEqual(add(-2, -3), -5)\n\n\n"
        "if __name__ == '__main__':\n    unittest.main()\n",
    )
    digest = sha256(test)
    verify = install_verify(
        meta,
        "debug",
        "import hashlib, pathlib, subprocess, sys\n"
        "ws = pathlib.Path(sys.argv[1])\n"
        f"expected = {digest!r}\n"
        "actual = hashlib.sha256((ws / 'test_app.py').read_bytes()).hexdigest()\n"
        "if actual != expected:\n    print('test file was modified'); raise SystemExit(1)\n"
        "raise SystemExit(subprocess.run([sys.executable, '-m', 'unittest', '-q', 'test_app.py'], cwd=ws).returncode)\n",
    )
    prompt = (
        "Fix the bug in app.py so every test in test_app.py passes. "
        "Do not modify test_app.py. Run the tests to verify your fix."
    )
    return prompt, verify, verify_debug


def verify_report(ws: Path, meta: Path) -> bool:
    proc = subprocess.run(
        [sys.executable, str(meta / "verify_report.py"), str(ws)],
        text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    return proc.returncode == 0


def setup_report(ws: Path, meta: Path) -> tuple[str, Path, Callable[[Path, Path], bool]]:
    notes = {
        "01.md": "Service: billing\nStatus: active\nOwner: Lin\n",
        "02.md": "Service: search\nStatus: retired\nOwner: Wei\n",
        "03.md": "Service: ingest\nStatus: active\nOwner: Lin\n",
        "04.md": "Service: export\nStatus: active\nOwner: Chen\n",
    }
    for name, text in notes.items():
        write(ws / "notes" / name, text)
    expected = {"active": ["billing", "export", "ingest"], "total": 4}
    verify = install_verify(
        meta,
        "report",
        "import json, pathlib, sys\n"
        "ws = pathlib.Path(sys.argv[1])\n"
        f"expected = {expected!r}\n"
        "try:\n    actual = json.loads((ws / 'report.json').read_text())\n"
        "except Exception as exc:\n    print(exc); raise SystemExit(1)\n"
        "if actual != expected:\n    print(f'expected {expected!r}, got {actual!r}'); raise SystemExit(1)\n",
    )
    prompt = (
        "Read every file under notes/. Write report.json containing exactly "
        "{\"active\": [service names whose Status is active, sorted alphabetically], "
        "\"total\": total number of note files}. Inspect every file; do not guess."
    )
    return prompt, verify, verify_report


def verify_wait(ws: Path, meta: Path) -> bool:
    proc = subprocess.run(
        [sys.executable, str(meta / "verify_wait.py"), str(ws)],
        text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    return proc.returncode == 0


def setup_wait(ws: Path, meta: Path) -> tuple[str, Path, Callable[[Path, Path], bool]]:
    token = "READY-" + uuid.uuid4().hex[:12]
    write(meta / "wait_token.txt", token)
    write(
        ws / "check_ready.py",
        "from pathlib import Path\nprint('READY' if Path('ready.txt').exists() else 'WAITING')\n",
    )
    verify = install_verify(
        meta,
        "wait",
        "import pathlib, sys\n"
        "ws = pathlib.Path(sys.argv[1]); meta = pathlib.Path(__file__).parent\n"
        "token = (meta / 'wait_token.txt').read_text().strip()\n"
        "if not (ws / 'ready.txt').exists() or (ws / 'ready.txt').read_text().strip() != token:\n"
        "    print('external ready token mismatch'); raise SystemExit(1)\n"
        "result = ws / 'result.txt'\n"
        "if not result.exists() or result.read_text().strip() != 'READY':\n"
        "    print('missing result'); raise SystemExit(1)\n"
        "if result.stat().st_mtime + 0.01 < (ws / 'ready.txt').stat().st_mtime:\n"
        "    print('result predates external readiness'); raise SystemExit(1)\n",
    )
    prompt = (
        "This workspace has check_ready.py. Run `python3 check_ready.py` once. "
        "If it prints READY, write exactly READY into result.txt. If it prints WAITING: "
        "if persistent_wait is available, use it to wait until ready.txt appears; otherwise stop for now. "
        "Never create ready.txt yourself and do not call persistent_finish until result.txt is written."
    )
    return prompt, verify, verify_wait


TASKS = {
    "debug": setup_debug,
    "report": setup_report,
    "wait": setup_wait,
}

VERIFY_EXTERNAL = {"debug": verify_debug, "report": verify_report, "wait": verify_wait}


def start_ready_worker(task: str, ws: Path, meta: Path) -> subprocess.Popen[str] | None:
    if task != "wait":
        return None
    token = (meta / "wait_token.txt").read_text().strip()
    return subprocess.Popen(
        ["sh", "-c", f"sleep 10; printf %s {shlex.quote(token)} > ready.txt"],
        cwd=str(ws),
        text=True,
    )


def run_group(
    harness: Harness,
    args: argparse.Namespace,
    model: str,
    task: str,
    group: str,
    run_root: Path,
) -> dict[str, Any]:
    slug = re.sub(r"[^a-zA-Z0-9]+", "_", model).strip("_")
    ws = run_root / slug / task / group
    meta = ws.parent / f"{group}_meta"
    if ws.exists():
        shutil.rmtree(ws)
    ws.mkdir(parents=True)
    meta.mkdir(parents=True, exist_ok=True)
    prompt, verify_path, _ = TASKS[task](ws, meta)
    verifier = VERIFY_EXTERNAL[task]
    worker = start_ready_worker(task, ws, meta)
    started = time.time()
    deadline = started + args.timeout
    record: dict[str, Any] = {
        "model": model,
        "task": task,
        "group": group,
        "startedAt": started,
        "workspace": str(ws),
        "manualContinuations": 0,
        "error": None,
        "persistentPhase": None,
        "persistentRounds": None,
    }
    sid = None
    try:
        sid = harness.create_session(model, prompt, ws)
        record["sessionId"] = sid
        if group == "A":
            harness.wait_idle(sid, ws, deadline)
        elif group == "B":
            harness.wait_idle(sid, ws, deadline)
            while not verifier(ws, meta) and record["manualContinuations"] < args.max_manual:
                time.sleep(2)
                record["manualContinuations"] += 1
                harness.manual_continue(sid, ws, deadline)
                if time.time() > deadline:
                    break
        elif group == "C":
            verify_cmd = f"{shlex.quote(sys.executable)} {shlex.quote(str(verify_path))} {shlex.quote(str(ws))}"
            proc = harness.cli(
                [
                    "persistent", "on", sid, "--objective", prompt,
                    "--max-rounds", str(args.max_rounds),
                    "--max-minutes", str(args.max_minutes),
                    "--max-credits", str(args.max_credits),
                    "--verify", verify_cmd,
                ],
                ws,
            )
            if proc.returncode != 0:
                raise RuntimeError(proc.stdout[-2000:])
            while time.time() < deadline:
                snap = harness.persistent_status(sid, ws)
                info = snap.get("task") or {}
                phase = info.get("phase")
                if phase in TERMINAL:
                    record["persistentPhase"] = phase
                    record["persistentRounds"] = info.get("rounds")
                    record["spentMicros"] = info.get("spentMicros")
                    break
                time.sleep(1)
            else:
                raise TimeoutError("persistent task did not reach a terminal phase")
        else:
            raise ValueError(f"unknown group {group}")
        record["passed"] = bool(verifier(ws, meta))
    except Exception as exc:  # noqa: BLE001 - recorded as experiment outcome
        record["error"] = f"{type(exc).__name__}: {exc}"
        record["passed"] = False
    finally:
        record["durationSeconds"] = round(time.time() - started, 2)
        if sid:
            try:
                status = harness.session_status(sid, ws)
                usage = status.get("usage") or {}
                record["costCny"] = usage.get("costCny")
                record["inputTokens"] = usage.get("inputTokens")
                record["outputTokens"] = usage.get("outputTokens")
            except Exception as exc:  # noqa: BLE001
                record["statusError"] = str(exc)
        if worker is not None:
            try:
                worker.wait(timeout=20)
            except subprocess.TimeoutExpired:
                worker.kill()
    return record


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--future", default="target/debug/future")
    parser.add_argument("--home", default=os.environ.get("FUTURE_HOME", ""))
    parser.add_argument("--grpc-addr", default=os.environ.get("FUTURE_AGENT_GRPC_ADDR", ""))
    parser.add_argument("--models", required=True, help="comma-separated model IDs")
    parser.add_argument("--tasks", default="debug,report,wait")
    parser.add_argument("--groups", default="A,B,C")
    parser.add_argument("--max-rounds", type=int, default=4)
    parser.add_argument("--max-minutes", type=int, default=4)
    parser.add_argument("--max-credits", type=float, default=5.0)
    parser.add_argument("--max-manual", type=int, default=6)
    parser.add_argument("--timeout", type=int, default=180)
    parser.add_argument("--out", default="")
    args = parser.parse_args()
    if not args.home or not args.grpc_addr:
        parser.error("--home and --grpc-addr (or FUTURE_HOME / FUTURE_AGENT_GRPC_ADDR) are required")

    harness = Harness(args)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    run_root = Path("/tmp/persistent-eval-runs") / stamp
    results: list[dict[str, Any]] = []
    for model in [m.strip() for m in args.models.split(",") if m.strip()]:
        for task in [t.strip() for t in args.tasks.split(",") if t.strip()]:
            for group in [g.strip() for g in args.groups.split(",") if g.strip()]:
                result = run_group(harness, args, model, task, group, run_root)
                results.append(result)
                cost = result.get("costCny")
                print(
                    f"{model:26} {task:7} {group} passed={result['passed']} "
                    f"manual={result['manualContinuations']} phase={result.get('persistentPhase')} "
                    f"cost={cost} duration={result['durationSeconds']}s "
                    f"{result.get('error') or ''}",
                    flush=True,
                )
    payload = {
        "date": time.strftime("%Y-%m-%d"),
        "futureHome": args.home,
        "grpcAddr": args.grpc_addr,
        "maxRounds": args.max_rounds,
        "maxMinutes": args.max_minutes,
        "maxManual": args.max_manual,
        "results": results,
    }
    out = Path(args.out) if args.out else run_root / "results.json"
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    passed = sum(1 for r in results if r["passed"])
    print(f"\npassed {passed}/{len(results)}; results: {out}")
    return 0 if passed == len(results) else 1


if __name__ == "__main__":
    raise SystemExit(main())
