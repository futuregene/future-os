#!/usr/bin/env python3
"""Measure FutureOS desktop WebKit GPU high/low-state memory in isolation.

macOS only. Launches a release `futureos` binary with a unique file name and an
isolated HOME/FUTURE_HOME, discovers only the WebKit processes belonging to that
application through `lsappinfo` ASN matching, and records `vmmap -summary`
physical footprint plus `owned unmapped (graphics)` for every role. Cleanup is
limited to this run's process group and ASN-matched WebKit processes, so a user
running FutureOS/Agent is never touched.

Modes:
  fresh  Launch an empty isolated profile and sample after the initial idle.
  long   Copy a seeded 10k/4-message template, open Long Session, scroll 30
         older history pages with native CGEvent wheel batches, then switch to
         Short Session and sample the close trajectory.
  seed   Create a reusable 10k/4-message template (slow: legacy import).

Examples:
  python3 benchmark/tenx/gpu-memory/measure_gpu_memory.py fresh \
      --bin results/baseline-futureos --label gpu-base --out results/baseline-fresh.json
  python3 benchmark/tenx/gpu-memory/measure_gpu_memory.py long \
      --bin results/candidate-futureos --label gpu-idle --template /tmp/template \
      --scroll-pages 30 --close-seconds 30 --out results/candidate-long.json
"""
from __future__ import annotations

import argparse
import concurrent.futures
import importlib.util
import json
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
WORKTREE = HERE.parents[2]
LONG_SCRIPT = WORKTREE / "benchmark/tenx/long-memory/measure_long_memory.py"


def load_long_module():
    spec = importlib.util.spec_from_file_location("tenx_long_memory", LONG_SCRIPT)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    sys.modules["tenx_long_memory"] = module
    spec.loader.exec_module(module)
    return module


LM = load_long_module()


def front_pid() -> int | None:
    front = subprocess.run(["lsappinfo", "front"], capture_output=True, text=True, check=False)
    asn = front.stdout.strip()
    if not asn:
        return None
    info = subprocess.run(["lsappinfo", "info", "-only", "pid", asn], capture_output=True, text=True, check=False)
    match = re.search(r'"pid"=(\d+)', info.stdout)
    return int(match.group(1)) if match else None


def ps_rows() -> list[dict]:
    result = subprocess.run(["ps", "-axo", "pid=,ppid=,pgid=,command="], capture_output=True, text=True, check=False)
    rows = []
    for line in result.stdout.splitlines():
        parts = line.strip().split(None, 3)
        if len(parts) < 4:
            continue
        try:
            pid, ppid, pgid = int(parts[0]), int(parts[1]), int(parts[2])
        except ValueError:
            continue
        rows.append({"pid": pid, "ppid": ppid, "pgid": pgid, "command": parts[3]})
    return rows


def lsappinfo_for_pid(pid: int) -> str:
    result = subprocess.run(["lsappinfo", "find", f"pid={pid}"], capture_output=True, text=True, check=False)
    return result.stdout.strip()


def discover_owned(main_pid: int, label: str) -> list[dict]:
    """Return this launch's main, watchdog and WebKit processes via ASN label."""
    rows = ps_rows()
    by_pid = {row["pid"]: row for row in rows}
    main = by_pid.get(main_pid)
    processes = [{"role": "futureos_main", "pid": main_pid, "command": main["command"] if main else ""}]
    main_pgid = main["pgid"] if main else None
    for row in rows:
        pid = row["pid"]
        if pid == main_pid:
            continue
        command = row["command"]
        is_watchdog = "--watchdog-helper" in command
        is_webkit = "com.apple.WebKit." in command and ".xpc/" in command
        if not (is_watchdog or is_webkit):
            continue
        asn = lsappinfo_for_pid(pid)
        owned = label in asn
        if not owned and is_watchdog:
            owned = row["ppid"] == main_pid or (main_pgid is not None and row["pgid"] == main_pgid)
        if not owned:
            continue
        if is_watchdog:
            role = "watchdog"
        elif "com.apple.WebKit.GPU" in command:
            role = "webkit_gpu"
        elif "com.apple.WebKit.Networking" in command:
            role = "webkit_networking"
        elif "com.apple.WebKit.WebContent" in command:
            role = "webkit_webcontent"
        else:
            role = "webkit_other"
        processes.append({"role": role, "pid": pid, "command": command, "asn": asn})
    order = {"futureos_main": 0, "watchdog": 1, "webkit_gpu": 2, "webkit_networking": 3, "webkit_webcontent": 4, "webkit_other": 5}
    processes.sort(key=lambda item: (order.get(item["role"], 9), item["pid"]))
    return processes


def vmmap_summary(pid: int, save_to: pathlib.Path | None = None) -> dict:
    try:
        result = subprocess.run(["/usr/bin/vmmap", "-summary", str(pid)], capture_output=True, text=True, timeout=30, check=False)
    except subprocess.TimeoutExpired:
        if save_to is not None:
            save_to.write_text("")
        return {
            "pid": pid,
            "footprint_mib": None,
            "peak_mib": None,
            "rss_mib": None,
            "owned_unmapped_graphics": None,
            "vmmap_rc": -1,
            "vmmap_error": "timeout",
        }
    text = result.stdout
    if save_to is not None:
        save_to.write_text(text)
    footprint = peak = None
    match = re.search(r"Physical footprint:\s+([0-9.]+[BKMG]?)", text)
    if match:
        footprint = round(LM.parse_size_mib(match.group(1)), 3)
    match = re.search(r"Physical footprint \(peak\):\s+([0-9.]+[BKMG]?)", text)
    if match:
        peak = round(LM.parse_size_mib(match.group(1)), 3)
    graphics = None
    for line in text.splitlines():
        if not line.startswith("owned unmapped (graphics)"):
            continue
        tokens = line.split()
        # VIRTUAL RESIDENT DIRTY SWAPPED ... COUNT
        fields = tokens[-8:-1]
        try:
            graphics = {
                "virtual_mib": round(LM.parse_size_mib(fields[0]), 3),
                "resident_mib": round(LM.parse_size_mib(fields[1]), 3),
                "dirty_mib": round(LM.parse_size_mib(fields[2]), 3),
                "swapped_mib": round(LM.parse_size_mib(fields[3]), 3),
                "count": int(tokens[-1]),
            }
        except (ValueError, IndexError):
            pass
    rss = LM.rss_mib(pid)
    return {
        "pid": pid,
        "footprint_mib": footprint,
        "peak_mib": peak,
        "rss_mib": round(rss, 3) if rss is not None else None,
        "owned_unmapped_graphics": graphics,
        "vmmap_rc": result.returncode,
    }


def ensure_frontmost(helper_bin: pathlib.Path, pid: int, settle: float, max_wait: float = 15.0) -> dict:
    """Hold the isolated app frontmost through `settle` seconds.

    Another session or the user can steal focus at any moment on a shared
    desktop; WebKit drops a focused editable's GPU high state as soon as its
    window is backgrounded. Re-activate only when focus is actually elsewhere,
    then require `settle` quiet seconds so the candidate's idle timer can fire.
    """
    started = time.time()
    last_activate = 0.0
    activations = 0
    while time.time() - started < max_wait:
        if not LM.pid_alive(pid):
            return {"frontmost": front_pid(), "activations": activations, "seconds": round(time.time() - started, 2), "settled": False, "app_dead": True}
        current = front_pid()
        if current != pid:
            LM.helper_json(helper_bin, "activate", pid, check=False)
            activations += 1
            last_activate = time.time()
        elif time.time() - last_activate >= settle:
            return {"frontmost": current, "activations": activations, "seconds": round(time.time() - started, 2), "settled": True}
        time.sleep(0.25)
    return {"frontmost": front_pid(), "activations": activations, "seconds": round(time.time() - started, 2), "settled": False}


def take_snapshot(main_pid: int, label: str, raw_dir: pathlib.Path | None = None, tag: str = "") -> dict:
    processes = discover_owned(main_pid, label)

    def profile(item: dict) -> dict:
        save = None
        if raw_dir is not None:
            raw_dir.mkdir(parents=True, exist_ok=True)
            save = raw_dir / f"{tag}-{item['role']}-{item['pid']}.vmmap.txt"
        base = vmmap_summary(item["pid"], save)
        return {**item, **base}

    with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, len(processes))) as pool:
        profiled = list(pool.map(profile, processes))
    by_role: dict[str, float] = {}
    total = 0.0
    complete = True
    for item in profiled:
        if item["footprint_mib"] is None:
            complete = False
            continue
        by_role[item["role"]] = round(by_role.get(item["role"], 0.0) + item["footprint_mib"], 3)
        total += item["footprint_mib"]
    return {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "frontmost_pid": front_pid(),
        "processes": profiled,
        "by_role_mib": by_role,
        "total_mib": round(total, 3) if complete and profiled else round(total, 3),
        "all_roles_sampled": complete,
    }


def terminate_owned(proc: subprocess.Popen | None, main_pid: int | None, label: str, before_asn_pids: set[int]):
    """Terminate only this launch: watchdog, main process group, ASN-owned WebKit."""
    owned = discover_owned(main_pid, label) if main_pid else []
    watchdog = [p["pid"] for p in owned if p["role"] == "watchdog"]
    webkits = [p["pid"] for p in owned if p["role"].startswith("webkit_")]
    for pid in watchdog:
        try:
            os.kill(pid, signal.SIGTERM)
        except OSError:
            pass
    if main_pid:
        try:
            os.kill(main_pid, signal.SIGTERM)
        except OSError:
            pass
        deadline = time.time() + 5
        while time.time() < deadline and LM.pid_alive(main_pid):
            time.sleep(0.1)
        if LM.pid_alive(main_pid):
            try:
                os.kill(main_pid, signal.SIGKILL)
            except OSError:
                pass
        try:
            os.killpg(os.getpgid(main_pid), signal.SIGTERM)
        except OSError:
            pass
    if proc is not None:
        try:
            proc.wait(timeout=4)
        except Exception:
            pass
    time.sleep(0.6)
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for pid in webkits:
            if pid not in before_asn_pids and LM.pid_alive(pid):
                try:
                    os.kill(pid, sig)
                except OSError:
                    pass
        time.sleep(0.4)
        # Re-discover in case WebKit respawned while main was exiting.
        if main_pid:
            for item in discover_owned(main_pid, label):
                if item["role"].startswith("webkit_") and LM.pid_alive(item["pid"]) and item["pid"] not in webkits:
                    webkits.append(item["pid"])


class Launch:
    def __init__(self, work: pathlib.Path, label: str, binary: pathlib.Path, root: pathlib.Path, extra_env: dict | None = None):
        self.extra_env = extra_env or {}
        self.work = work
        self.label = label
        self.root = root
        self.bin = work / f"{label}-futureos"
        shutil.copy2(binary, self.bin)
        LM.write_auth(root)
        self.port = LM.free_port()
        self.before_asn = set()
        self.proc = None
        self.log_handle = None
        self.info = None
        self.tail = None

    def start(self, log_name: str):
        env = LM.isolated_env(self.root, self.port)
        env["CFFIXED_USER_HOME"] = str(self.root / "home")
        env.update(self.extra_env)
        log_path = self.work / log_name
        self.log_handle = log_path.open("w")
        self.proc = subprocess.Popen(
            [str(self.bin)], env=env, cwd=str(self.root),
            stdout=self.log_handle, stderr=subprocess.STDOUT, start_new_session=True,
        )
        self.info = {"log_handle": self.log_handle, "log_path": log_path, "port": self.port}
        self.tail = LM.TailReader(self.root / "future/app/logs")
        return self

    def wait_ready(self, helper_bin: pathlib.Path, timeout: float = 90):
        LM.wait_ready(self.tail, self.proc, self.info["log_path"], timeout=timeout)
        LM.wait_window(helper_bin, self.proc.pid, timeout=45)

    def stop(self):
        terminate_owned(self.proc, self.proc.pid if self.proc else None, self.label, self.before_asn)
        if self.log_handle:
            try:
                self.log_handle.close()
            except OSError:
                pass


def sample_fresh(args, binary: pathlib.Path, helper_bin: pathlib.Path, work: pathlib.Path, attempt: int = 0) -> dict:
    label = f"gpu-{args.label}-a{attempt}"
    root = work / f"fresh-{args.label}-a{attempt}"
    launch = Launch(work, label, binary, root, parse_env(args.env)).start(f"fresh-{args.label}-a{attempt}.out")
    result = {"label": args.label, "mode": "fresh", "binary": str(binary), "root": str(root), "window": None, "samples": []}
    try:
        launch.wait_ready(helper_bin)
        result["window"] = LM.wait_window(helper_bin, launch.proc.pid, timeout=10)
        LM.wait_until(lambda: len(discover_owned(launch.proc.pid, label)) >= 4, timeout=20, interval=0.5, description="fresh WebKit processes")
        if launch.proc.poll() is not None:
            raise RuntimeError(f"fresh app exited early rc={launch.proc.returncode}")
        # Let the fresh window settle without touching the accessibility tree:
        # AX queries can blur/move focus and must not run before sampling.
        time.sleep(args.load_wait)
        if launch.proc.poll() is not None:
            raise RuntimeError(f"fresh app exited during load wait rc={launch.proc.returncode}")
        result["editor_ready"] = "not-queried-before-sampling"
        # Idle period: candidate's caret suppression fires at 1.5 s; baseline
        # native caret keeps blinking. Hold the window frontmost and do not
        # touch the UI during sampling, so helper calls cannot wake the page.
        result["front_hold"] = ensure_frontmost(helper_bin, launch.proc.pid, args.idle_wait, max_wait=25.0)
        result["frontmost_before"] = front_pid()
        for index in range(args.repeats):
            accepted = None
            for attempt in range(4):
                if launch.proc.poll() is not None:
                    raise RuntimeError(f"fresh app exited before sample {index} rc={launch.proc.returncode}")
                hold = ensure_frontmost(helper_bin, launch.proc.pid, args.idle_wait, max_wait=12.0)
                if not hold["settled"] or front_pid() != launch.proc.pid:
                    result.setdefault("front_holds", []).append({"phase": "retry", "sample": index, "attempt": attempt, **hold})
                    time.sleep(0.5)
                    continue
                snapshot = take_snapshot(launch.proc.pid, label, work / f"raw-{args.label}", f"fresh-{index}-{attempt}")
                snapshot["front_most_at_sample"] = front_pid()
                snapshot["hold"] = hold
                if snapshot["front_most_at_sample"] == launch.proc.pid:
                    accepted = snapshot
                    break
                result.setdefault("front_holds", []).append({"phase": "sample-lost-focus", "sample": index, "attempt": attempt, **hold})
            if accepted is None:
                if launch.proc.poll() is not None:
                    raise RuntimeError(f"fresh app exited before fallback sample {index} rc={launch.proc.returncode}")
                accepted = take_snapshot(launch.proc.pid, label, work / f"raw-{args.label}", f"fresh-{index}-fallback")
                accepted["front_most_at_sample"] = front_pid()
            result["samples"].append(accepted)
            if args.dump_ax:
                result["ax_dump"] = LM.helper(helper_bin, "dump", launch.proc.pid, check=False).stdout
                for needle in ["DIAG", "ACTIVE", "gpu-diag", "not-found"]:
                    res = LM.helper(helper_bin, "has-text", launch.proc.pid, needle, check=False)
                    if res.returncode == 0:
                        result["ax_diag_text"] = needle
            if index + 1 < args.repeats:
                time.sleep(args.interval)
        result["frontmost_after"] = front_pid()
        result["processes_after"] = discover_owned(launch.proc.pid, label)
    finally:
        launch.stop()
    return result


def sample_long(args, binary: pathlib.Path, helper_bin: pathlib.Path, work: pathlib.Path, template_root: pathlib.Path) -> dict:
    label = f"gpu-{args.label}"
    root = work / f"long-{args.label}"
    LM.copy_template(template_root, root)
    long_id = args.long_id
    short_id = args.short_id
    if long_id is None or short_id is None:
        threads = LM.query_threads(root / "future/app/app.db")
        long_thread = next(t for t in threads if t["title"] == "Long Session")
        short_thread = next(t for t in threads if t["title"] == "Short Session")
        long_id = long_id or long_thread["agent_session_id"]
        short_id = short_id or short_thread["agent_session_id"]
    launch = Launch(work, label, binary, root, parse_env(args.env)).start(f"long-{args.label}.out")
    result = {"label": args.label, "mode": "long", "binary": str(binary), "root": str(root), "long_thread_id": long_id, "short_thread_id": short_id, "phases": {}}
    try:
        launch.wait_ready(helper_bin)
        result["window"] = LM.wait_window(helper_bin, launch.proc.pid, timeout=10)
        marker = LM.wait_ui_text(helper_bin, launch.proc.pid, ["Long Session", "Short Session"], timeout=30)
        if marker is None:
            raise RuntimeError("desktop UI did not expose fixture conversations")
        LM.helper(helper_bin, "press", launch.proc.pid, "Long Session")
        LM.wait_history_ready(launch.tail, launch.proc, long_id, timeout=30)
        LM.wait_history_quiet(launch.tail, launch.proc, long_id, quiet_seconds=3.0, timeout=30)
        time.sleep(args.open_wait)
        hold = ensure_frontmost(helper_bin, launch.proc.pid, args.idle_wait)
        result["phases"]["open"] = {
            "front_hold": hold,
            "frontmost": front_pid(),
            "snapshots": [take_snapshot(launch.proc.pid, label, work / f"raw-{args.label}", f"open-{i}") for i in range(args.repeats)],
        }
        # Native wheel scroll until the requested number of older pages load.
        older_before = len(LM.older_page_events(launch.tail.events, long_id))
        target = older_before + args.scroll_pages
        scroll_started = time.time()
        batches = 0
        scroll_errors = []
        while len(LM.older_page_events(launch.tail.events, long_id)) < target and time.time() - scroll_started < args.scroll_timeout:
            batches += 1
            before_count = len(LM.older_page_events(launch.tail.events, long_id))
            wheel = LM.helper_json(helper_bin, "wheel", launch.proc.pid, 20, 600, check=False)
            if wheel.get("frontmost") != launch.proc.pid and front_pid() != launch.proc.pid:
                scroll_errors.append({"batch": batches, "wheel": wheel, "frontmost": front_pid()})
            deadline = time.time() + 3.0
            while time.time() < deadline:
                launch.tail.poll()
                if len(LM.older_page_events(launch.tail.events, long_id)) > before_count:
                    break
                time.sleep(0.1)
            time.sleep(0.35)
        launch.tail.poll()
        older_after = len(LM.older_page_events(launch.tail.events, long_id))
        result["phases"]["scroll"] = {
            "older_before": older_before,
            "older_after": older_after,
            "batches": batches,
            "seconds": round(time.time() - scroll_started, 2),
            "errors": scroll_errors[:10],
            "snapshots": [take_snapshot(launch.proc.pid, label, work / f"raw-{args.label}", f"scroll-{i}") for i in range(args.repeats)],
        }
        if args.scroll_pages:
            LM.helper(helper_bin, "press", launch.proc.pid, "Short Session")
            close_started = time.time()
            trajectory = []
            offsets = [0] + [int(x) for x in args.close_offsets.split(",") if x]
            for offset in offsets:
                wait = close_started + offset - time.time()
                if wait > 0:
                    time.sleep(wait)
                trajectory.append({
                    "offset_sec": round(time.time() - close_started, 2),
                    "frontmost": front_pid(),
                    "snapshot": take_snapshot(launch.proc.pid, label, work / f"raw-{args.label}", f"close-{offset}"),
                })
            result["phases"]["close"] = trajectory
    finally:
        launch.stop()
    return result


def seed_template(args, binary: pathlib.Path, helper_bin: pathlib.Path, work: pathlib.Path) -> dict:
    label = f"gpu-{args.label}"
    root = work / "template"
    launch = Launch(work, label, binary, root).start("template.out")
    try:
        launch.wait_ready(helper_bin)
        time.sleep(4.0)
    finally:
        launch.stop()
    LM.clean_logs_and_run(root)
    LM.checkpoint_sqlite(root / "future/app/app.db")
    LM.checkpoint_sqlite(root / "future/agent/agent.db")
    fixture = LM.create_fixture(root, args.messages, args.short_messages)
    # Reuse the long-memory import wait but with this launch helper.
    launch = Launch(work, label, binary, root).start("template-import.out")
    try:
        launch.wait_ready(helper_bin, timeout=args.import_timeout)
        scan = 0
        def import_done():
            nonlocal scan
            if launch.proc.poll() is not None:
                raise RuntimeError("template futureos exited during import")
            launch.tail.poll()
            for index in range(scan, len(launch.tail.events)):
                event = launch.tail.events[index]
                if event["event"] == "import_missing_sessions" and int(event["fields"].get("total", 0) or 0) >= 2:
                    scan = index + 1
                    return True
            scan = len(launch.tail.events)
            return False
        LM.wait_until(import_done, timeout=args.import_timeout, interval=1.0, description="legacy session import")
        LM.wait_until(lambda: len(LM.query_threads(root / "future/app/app.db")) >= 2, timeout=20, interval=0.5, description="imported thread rows")
        time.sleep(2.0)
    finally:
        launch.stop()
    LM.clean_logs_and_run(root)
    LM.checkpoint_sqlite(root / "future/app/app.db")
    LM.checkpoint_sqlite(root / "future/agent/agent.db")
    threads = LM.query_threads(root / "future/app/app.db")
    return {"root": str(root), "fixture": fixture, "threads": threads, "counts": LM.query_counts(root / "future/agent/agent.db", root / "future/app/app.db")}


def parse_env(items: list[str] | None) -> dict:
    out = {}
    for item in items or []:
        if "=" in item:
            key, value = item.split("=", 1)
            out[key] = value
    return out


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["fresh", "long", "seed"])
    parser.add_argument("--bin", required=True, help="path to release futureos binary")
    parser.add_argument("--label", default="gpu", help="unique launch label (also the binary file name)")
    parser.add_argument("--out", default=None, help="write JSON result here")
    parser.add_argument("--template", default=None, help="seeded template root for long mode")
    parser.add_argument("--long-id", default=None)
    parser.add_argument("--short-id", default=None)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--interval", type=float, default=1.5)
    parser.add_argument("--idle-wait", type=float, default=5.0)
    parser.add_argument("--open-wait", type=float, default=5.0)
    parser.add_argument("--load-wait", type=float, default=8.0, help="seconds to let fresh window settle before sampling")
    parser.add_argument("--launch-retries", type=int, default=4, help="relaunch fresh app if shared desktop closes it")
    parser.add_argument("--scroll-pages", type=int, default=30)
    parser.add_argument("--scroll-timeout", type=float, default=180.0)
    parser.add_argument("--close-offsets", default="0,10,30")
    parser.add_argument("--messages", type=int, default=10000)
    parser.add_argument("--short-messages", type=int, default=4)
    parser.add_argument("--import-timeout", type=float, default=300.0)
    parser.add_argument("--work", default=None, help="keep artifacts in this directory")
    parser.add_argument("--env", action="append", default=[], help="extra KEY=VALUE environment for the app")
    parser.add_argument("--dump-ax", action="store_true")
    args = parser.parse_args()

    binary = pathlib.Path(args.bin).resolve()
    if not binary.exists():
        raise FileNotFoundError(binary)
    work = pathlib.Path(args.work).resolve() if args.work else pathlib.Path(tempfile.mkdtemp(prefix=f"tenx-gpu-memory-{args.label}-"))
    work.mkdir(parents=True, exist_ok=True)
    helper_bin = LM.compile_helper(work)
    if args.mode == "fresh":
        failures = []
        result = None
        for attempt in range(args.launch_retries):
            try:
                result = sample_fresh(args, binary, helper_bin, work, attempt=attempt)
                break
            except Exception as exc:
                failures.append({"attempt": attempt, "error": f"{type(exc).__name__}: {exc}"})
                print(f"fresh attempt {attempt} failed: {exc}", file=sys.stderr, flush=True)
                time.sleep(1.0)
        if result is None:
            raise RuntimeError(f"fresh sampling failed after {args.launch_retries} attempts: {failures}")
        result["launch_failures"] = failures
    elif args.mode == "seed":
        result = seed_template(args, binary, helper_bin, work)
    else:
        template = pathlib.Path(args.template).resolve() if args.template else None
        if template is None:
            raise SystemExit("--template is required for long mode (run seed first)")
        result = sample_long(args, binary, helper_bin, work, template)
    result["work"] = str(work)
    if args.out:
        out = pathlib.Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps(result, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
