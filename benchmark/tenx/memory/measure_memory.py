#!/usr/bin/env python3
"""Measure a reproducible, isolated FutureOS memory baseline on this machine.

P1 / FutureOS 10x memory accounting: launches real product binaries with an
isolated HOME/FUTURE_HOME and fresh loopback ports so an already running
FutureOS/Agent is never disturbed, samples their OS footprint, measures the
production streaming-Markdown worker bundle in a fresh Node process, and writes
the B/F/A/T accounting table. No product code is modified.

Usage:
  python3 benchmark/tenx/memory/measure_memory.py \
      --json-out /tmp/tenx-memory-baseline.json

Useful options:
  --future-bin PATH / --futureos-bin PATH   explicit product binaries
  --samples N                              footprint samples per process (median)
  --keep-temp                              keep the isolated HOME/FUTURE_HOME
  --skip-cleanup-on-error                  leave processes alive for debugging

Primary metric is macOS physical footprint (`vmmap -summary`, matching Activity
Monitor/top MEM). On Linux it is PSS from /proc/<pid>/smaps_rollup; RSS from
`ps` is always recorded as a cross-check.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
MEMORY_DIR = Path(__file__).resolve().parent


def log(message: str) -> None:
    print(message, file=sys.stderr, flush=True)


def run_ps_table() -> list[dict]:
    """Return [{pid, ppid, rss_kib, command}] for every process."""
    if sys.platform == "darwin":
        args = ["ps", "-ww", "-axo", "pid=,ppid=,rss=,command="]
    elif os.name == "posix":
        args = ["ps", "-ww", "-eo", "pid=,ppid=,rss=,args="]
    else:
        raise SystemExit("measure_memory.py currently needs a POSIX ps/vmmap or /proc environment")
    output = subprocess.check_output(args, text=True, stderr=subprocess.DEVNULL)
    rows: list[dict] = []
    for line in output.splitlines():
        parts = line.strip().split(None, 3)
        if len(parts) < 4:
            continue
        try:
            pid, ppid, rss = int(parts[0]), int(parts[1]), int(parts[2])
        except ValueError:
            continue
        rows.append({"pid": pid, "ppid": ppid, "rss_kib": rss, "command": parts[3]})
    return rows


def descendants(root_pid: int, table: list[dict]) -> list[dict]:
    by_parent: dict[int, list[dict]] = {}
    by_pid = {}
    for row in table:
        by_parent.setdefault(row["ppid"], []).append(row)
        by_pid[row["pid"]] = row
    found: list[dict] = []
    queue = [root_pid]
    seen: set[int] = set()
    while queue:
        pid = queue.pop(0)
        if pid in seen:
            continue
        seen.add(pid)
        row = by_pid.get(pid)
        if row is None:
            continue
        found.append(row)
        queue.extend(child["pid"] for child in by_parent.get(pid, []))
    return found


def parse_footprint_bytes(vmmap_line: str) -> int | None:
    match = re.search(r"Physical footprint:\s+([0-9.]+)\s*([KMG]?)", vmmap_line)
    if not match:
        return None
    value = float(match.group(1))
    unit = match.group(2)
    scale = {"": 1, "K": 1024, "M": 1024**2, "G": 1024**3}[unit]
    return int(value * scale)


def pid_footprint_mib(pid: int, rss_kib: int) -> tuple[float, str]:
    """Primary footprint in MiB and the metric name."""
    if sys.platform == "darwin" and shutil.which("vmmap"):
        try:
            out = subprocess.check_output(
                ["vmmap", "-summary", str(pid)],
                text=True,
                stderr=subprocess.DEVNULL,
                timeout=20,
            )
            for line in out.splitlines():
                if line.strip().startswith("Physical footprint:"):
                    value = parse_footprint_bytes(line)
                    if value is not None:
                        return value / 1024**2, "physical_footprint"
                    break
        except (subprocess.SubprocessError, OSError, ValueError):
            pass
    if sys.platform.startswith("linux"):
        try:
            with open(f"/proc/{pid}/smaps_rollup", encoding="utf-8") as handle:
                for line in handle:
                    if line.startswith("Pss:"):
                        pss_kib = int(line.split()[1])
                        return pss_kib / 1024, "pss"
        except OSError:
            pass
    return rss_kib / 1024, "rss"


def sample_processes(pids: list[int], samples: int = 3, interval: float = 0.5) -> list[dict]:
    """Median OS footprint/RSS per pid over `samples` reads."""
    if not pids:
        return []
    collected: dict[int, list[tuple[float, str, float, str]]] = {pid: [] for pid in pids}
    for index in range(samples):
        if index:
            time.sleep(interval)
        table = {row["pid"]: row for row in run_ps_table()}
        for pid in pids:
            row = table.get(pid)
            if row is None:
                continue
            footprint, metric = pid_footprint_mib(pid, row["rss_kib"])
            collected[pid].append((footprint, metric, row["rss_kib"] / 1024, row["command"]))
    result = []
    for pid, readings in collected.items():
        if not readings:
            continue
        result.append(
            {
                "pid": pid,
                "footprint_mib": round(statistics.median(r[0] for r in readings), 2),
                "footprint_metric": readings[0][1],
                "rss_mib": round(statistics.median(r[2] for r in readings), 2),
                "command": readings[0][3],
            }
        )
    return result


def role_for_command(command: str) -> str:
    lower = command.lower()
    if "com.apple.webkit.gpu" in lower:
        return "webkit_gpu"
    if "com.apple.webkit.networking" in lower:
        return "webkit_networking"
    if "com.apple.webkit.webcontent" in lower:
        return "webkit_webcontent"
    if "--watchdog-helper" in command:
        return "watchdog_helper"
    return "process"


def wait_for_tcp(port: int, timeout: float = 30.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                return True
        except OSError:
            time.sleep(0.2)
    return False


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for_log(path: Path, needles: tuple[str, ...], timeout: float = 30.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError:
            text = ""
        if all(needle in text for needle in needles):
            return True
        time.sleep(0.25)
    return False


def stop_process_tree(proc: subprocess.Popen, extra_pids: tuple[int, ...] = ()) -> None:
    """Terminate a process group started with start_new_session, then extra PIDs."""

    def alive(pid: int) -> bool:
        try:
            os.kill(pid, 0)
            return True
        except OSError:
            return False

    groups = [proc.pid]
    for sig in (signal.SIGTERM, signal.SIGKILL):
        for pgid in groups:
            try:
                os.killpg(pgid, sig)
            except OSError:
                pass
        for pid in extra_pids:
            if alive(pid):
                try:
                    os.kill(pid, sig)
                except OSError:
                    pass
        try:
            proc.wait(timeout=4)
        except subprocess.TimeoutExpired:
            pass
        if proc.poll() is not None and not any(alive(pid) for pid in extra_pids):
            break
    time.sleep(0.3)


class IsolatedRun:
    def __init__(self, tag: str, env_bin: Path, futureos_bin: Path | None, args: argparse.Namespace):
        self.tag = tag
        self.env_bin = env_bin
        self.futureos_bin = futureos_bin
        self.args = args
        self.tempdir = Path(tempfile.mkdtemp(prefix=f"tenx-memory-{tag}-"))
        (self.tempdir / "home").mkdir(parents=True, exist_ok=True)
        (self.tempdir / "future").mkdir(parents=True, exist_ok=True)
        self.env = os.environ.copy()
        self.env["HOME"] = str(self.tempdir / "home")
        self.env["FUTURE_HOME"] = str(self.tempdir / "future")
        # An inherited endpoint would point at the user's running Agent; force
        # clients (if any) and spawned services to use this isolated home.
        self.env.pop("FUTURE_AGENT_GRPC_ADDR", None)
        self.env.pop("FUTURE_AGENT_SOCKET", None)
        self.log_path = self.tempdir / "service.log"

    def spawn(self, argv: list[str]) -> subprocess.Popen:
        log_handle = open(self.log_path, "w", encoding="utf-8")
        proc = subprocess.Popen(
            argv,
            env=self.env,
            cwd=str(self.tempdir),
            stdout=log_handle,
            stderr=subprocess.STDOUT,
            start_new_session=True,
            text=True,
        )
        log_handle.close()
        return proc

    def cleanup(self) -> None:
        if self.args.keep_temp:
            log(f"[{self.tag}] kept {self.tempdir}")
        else:
            shutil.rmtree(self.tempdir, ignore_errors=True)


def measure_single_service(
    name: str,
    argv_builder,
    ready_log: tuple[str, ...],
    args: argparse.Namespace,
    future_bin: Path,
    futureos_bin: Path | None,
    settle: float = 2.0,
) -> dict:
    run = IsolatedRun(name, future_bin, futureos_bin, args)
    port = free_port()
    argv = argv_builder(port)
    log(f"[{name}] starting: {' '.join(argv)} (isolated {run.tempdir})")
    proc = run.spawn(argv)
    try:
        ready = wait_for_tcp(port, timeout=40) if port else wait_for_log(run.log_path, ready_log, timeout=40)
        if ready and ready_log:
            ready = wait_for_log(run.log_path, ready_log, timeout=15)
        if not ready:
            raise RuntimeError(f"{name} did not become ready (log: {run.log_path})")
        time.sleep(settle)
        table = run_ps_table()
        tree = descendants(proc.pid, table)
        if not tree:
            raise RuntimeError(f"{name} exited before sampling")
        samples = sample_processes([row["pid"] for row in tree], samples=args.samples)
        for sample in samples:
            sample["role"] = role_for_command(sample["command"])
        total = round(sum(sample["footprint_mib"] for sample in samples), 2)
        return {
            "status": "measured",
            "port": port,
            "processes": samples,
            "total_footprint_mib": total,
            "footprint_metric": samples[0]["footprint_metric"] if samples else None,
        }
    finally:
        stop_process_tree(proc)
        run.cleanup()


def measure_desktop(args: argparse.Namespace, future_bin: Path, futureos_bin: Path | None) -> dict:
    if futureos_bin is None or not futureos_bin.exists():
        return {"status": "unavailable", "reason": f"futureos binary not found: {futureos_bin}"}
    run = IsolatedRun("desktop", future_bin, futureos_bin, args)
    before_table = run_ps_table()
    before_webkit = {
        row["pid"] for row in before_table if "/WebKit.framework/" in row["command"] and role_for_command(row["command"]).startswith("webkit_")
    }
    log(f"[desktop] starting: {futureos_bin} (isolated {run.tempdir})")
    proc = run.spawn([str(futureos_bin)])
    extra_pids: list[int] = []
    try:
        ready = wait_for_log(run.log_path, ("embedded Agent ready",), timeout=40)
        if not ready:
            # Some builds may log readiness only to the file log under FUTURE_HOME.
            deadline = time.time() + 15
            while time.time() < deadline:
                table = run_ps_table()
                new_webkit = [
                    row for row in table
                    if row["pid"] not in before_webkit and role_for_command(row["command"]).startswith("webkit_")
                ]
                if any(role_for_command(row["command"]) == "webkit_webcontent" for row in new_webkit):
                    ready = True
                    break
                time.sleep(0.3)
        if not ready:
            raise RuntimeError(f"desktop did not report embedded Agent ready (log: {run.log_path})")
        time.sleep(3.0)
        table = run_ps_table()
        own_tree = descendants(proc.pid, table)
        new_webkit = [
            row for row in table
            if row["pid"] not in before_webkit and role_for_command(row["command"]).startswith("webkit_")
        ]
        extra_pids = [row["pid"] for row in new_webkit]
        processes = sample_processes([row["pid"] for row in own_tree + new_webkit], samples=args.samples)
        for sample in processes:
            sample["role"] = role_for_command(sample["command"])
        total = round(sum(sample["footprint_mib"] for sample in processes), 2)
        roles = {}
        for sample in processes:
            roles[sample["role"]] = round(roles.get(sample["role"], 0.0) + sample["footprint_mib"], 2)
        return {
            "status": "measured",
            "processes": processes,
            "roles_footprint_mib": roles,
            "total_footprint_mib": total,
            "footprint_metric": processes[0]["footprint_metric"] if processes else None,
            "webkit_new_pids": [row["pid"] for row in new_webkit],
        }
    except Exception as error:  # keep a reason so a headless CI can report it explicitly
        log(f"[desktop] measurement unavailable: {error}")
        return {"status": "unavailable", "reason": str(error)}
    finally:
        stop_process_tree(proc, tuple(extra_pids))
        # WebKit XPC processes are children of launchd, not the app's process
        # group; make sure our attributed ones are gone.
        for pid in extra_pids:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
        run.cleanup()


def locate_node_modules() -> tuple[Path | None, Path | None]:
    candidates = [ROOT / "node_modules"]
    try:
        common = subprocess.check_output(
            ["git", "-C", str(ROOT), "rev-parse", "--git-common-dir"], text=True
        ).strip()
        main_root = Path(common).resolve().parent
        candidates.append(main_root / "node_modules")
    except (subprocess.SubprocessError, OSError):
        pass
    esbuild = None
    alias = None
    for base in candidates:
        if esbuild is None and (base / ".bin" / "esbuild").exists():
            esbuild = base / ".bin" / "esbuild"
        if alias is None and (base / "decode-named-character-reference" / "index.js").exists():
            alias = base / "decode-named-character-reference" / "index.js"
    if esbuild is None:
        found = shutil.which("esbuild")
        if found:
            esbuild = Path(found)
    return esbuild, alias


def measure_worker(args: argparse.Namespace, future_bin: Path, futureos_bin: Path | None) -> dict:
    esbuild, alias = locate_node_modules()
    if esbuild is None:
        return {"status": "unavailable", "reason": "esbuild not found (run npm install at the repository root)"}
    worker_source = ROOT / "desktop" / "src" / "features" / "markdown" / "streamingMarkdown.worker.ts"
    if not worker_source.exists():
        return {"status": "unavailable", "reason": f"worker source missing: {worker_source}"}
    bundle_dir = Path(tempfile.mkdtemp(prefix="tenx-memory-worker-bundle-"))
    bundle = bundle_dir / "streamingMarkdown.worker.js"
    cmd = [
        str(esbuild),
        str(worker_source),
        "--bundle",
        "--format=iife",
        "--platform=browser",
        f"--outfile={bundle}",
        "--log-level=warning",
    ]
    if alias is not None:
        cmd.append(f"--alias:decode-named-character-reference={alias}")
    run = IsolatedRun("worker", future_bin, futureos_bin, args)
    proc = None
    try:
        subprocess.run(cmd, check=True, cwd=str(ROOT), capture_output=True, text=True)
        node = shutil.which("node")
        if node is None:
            raise RuntimeError("node not found on PATH")
        fixture = MEMORY_DIR / "worker_fixture.mjs"
        log(f"[worker] running production bundle in fresh Node process ({node} --expose-gc)")
        proc = subprocess.Popen(
            [node, "--expose-gc", str(fixture), str(bundle)],
            env=run.env,
            cwd=str(run.tempdir),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
            start_new_session=True,
        )
        assert proc.stdout is not None and proc.stdin is not None

        def read_phase(expected: str) -> dict:
            assert proc.stdout is not None
            while True:
                line = proc.stdout.readline()
                if not line:
                    stderr = proc.stderr.read() if proc.stderr else ""
                    raise RuntimeError(f"worker fixture ended before {expected}: {stderr.strip()}")
                try:
                    message = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if message.get("phase") == expected:
                    return message

        idle = read_phase("idle")
        idle_sample = sample_processes([proc.pid], samples=args.samples)[0]
        proc.stdin.write("run\n")
        proc.stdin.flush()
        active = read_phase("active")
        active_sample = sample_processes([proc.pid], samples=args.samples)[0]
        # "settled" is the same live worker after an explicit GC: distinguishes
        # retained active content from uncollected garbage in the peak sample.
        proc.stdin.write("gc\n")
        proc.stdin.flush()
        settled = read_phase("settled")
        settled_sample = sample_processes([proc.pid], samples=args.samples)[0]
        proc.stdin.write("exit\n")
        proc.stdin.flush()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            pass
        return {
            "status": "measured",
            "bundle": str(bundle.relative_to(bundle_dir)),
            "bundle_bytes": bundle.stat().st_size,
            "idle": {
                "footprint_mib": idle_sample["footprint_mib"],
                "rss_mib": idle_sample["rss_mib"],
                "heap_used_mib": round(idle["heapUsedMiB"], 2),
                "heap_total_mib": round(idle["heapTotalMiB"], 2),
            },
            "active": {
                "footprint_mib": active_sample["footprint_mib"],
                "rss_mib": active_sample["rss_mib"],
                "heap_used_mib": round(active["heapUsedMiB"], 2),
                "heap_total_mib": round(active["heapTotalMiB"], 2),
                "document_chars": active["documentChars"],
                "updates": active["updates"],
                "request_count": active["requestCount"],
                "request_chars": active["requestChars"],
                "response_json_chars": active["responseJsonChars"],
                "final_block_count": active["finalBlockCount"],
                "append_median_ms": round(active["appendMedianMs"], 3),
                "append_max_ms": round(active["appendMaxMs"], 3),
                "final_blocks_match_source": active["finalBlocksMatchSource"],
            },
            "settled": {
                "footprint_mib": settled_sample["footprint_mib"],
                "rss_mib": settled_sample["rss_mib"],
                "heap_used_mib": round(settled["heapUsedMiB"], 2),
                "heap_total_mib": round(settled["heapTotalMiB"], 2),
                "note": "live worker after an explicit GC; retained active content, not a forced-GC acceptance number",
            },
            "delta": {
                "active_peak_footprint_mib": round(active_sample["footprint_mib"] - idle_sample["footprint_mib"], 2),
                "active_peak_heap_used_mib": round(active["heapUsedMiB"] - idle["heapUsedMiB"], 2),
                "active_peak_rss_mib": round(active_sample["rss_mib"] - idle_sample["rss_mib"], 2),
                "settled_footprint_mib": round(settled_sample["footprint_mib"] - idle_sample["footprint_mib"], 2),
                "settled_heap_used_mib": round(settled["heapUsedMiB"] - idle["heapUsedMiB"], 2),
                "settled_rss_mib": round(settled_sample["rss_mib"] - idle_sample["rss_mib"], 2),
            },
            "footprint_metric": idle_sample["footprint_metric"],
        }
    except Exception as error:
        return {"status": "unavailable", "reason": str(error)}
    finally:
        if proc is not None:
            try:
                proc.stdin.close()  # type: ignore[union-attr]
            except Exception:
                pass
            stop_process_tree(proc)
        shutil.rmtree(bundle_dir, ignore_errors=True)
        run.cleanup()


def resolve_binary(explicit: str | None, env_name: str, names: tuple[str, ...]) -> Path | None:
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit).expanduser())
    if os.environ.get(env_name):
        candidates.append(Path(os.environ[env_name]).expanduser())
    for name in names:
        candidates.extend(
            [
                ROOT / "target" / "debug" / name,
                ROOT / "target" / "release" / name,
            ]
        )
    try:
        common = subprocess.check_output(
            ["git", "-C", str(ROOT), "rev-parse", "--git-common-dir"], text=True
        ).strip()
        main_root = Path(common).resolve().parent
        for name in names:
            candidates.extend(
                [
                    main_root / "target" / "debug" / name,
                    main_root / "target" / "release" / name,
                ]
            )
    except (subprocess.SubprocessError, OSError):
        pass
    for name in names:
        found = shutil.which(name)
        if found:
            candidates.append(Path(found))
    for candidate in candidates:
        if candidate.exists():
            return candidate
    return None


def binary_version(path: Path) -> str | None:
    try:
        out = subprocess.check_output([str(path), "version"], text=True, stderr=subprocess.STDOUT, timeout=10)
        return out.strip().splitlines()[0] if out.strip() else None
    except (subprocess.SubprocessError, OSError):
        try:
            out = subprocess.check_output([str(path), "--version"], text=True, stderr=subprocess.STDOUT, timeout=10)
            return out.strip().splitlines()[0] if out.strip() else None
        except (subprocess.SubprocessError, OSError):
            return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--future-bin")
    parser.add_argument("--futureos-bin")
    parser.add_argument("--samples", type=int, default=3)
    parser.add_argument("--json-out")
    parser.add_argument("--keep-temp", action="store_true")
    parser.add_argument("--skip-desktop", action="store_true")
    parser.add_argument("--skip-worker", action="store_true")
    parser.add_argument("--json", action="store_true", help="print the full JSON result to stdout")
    args = parser.parse_args()
    args.samples = max(1, args.samples)

    future_bin = resolve_binary(args.future_bin, "FUTURE_BIN", ("future", "future-cli"))
    futureos_bin = resolve_binary(args.futureos_bin, "FUTUREOS_BIN", ("futureos",))
    if future_bin is None:
        raise SystemExit("error: future binary not found (build it or pass --future-bin)")

    log(f"host: {sys.platform} {os.uname().release if hasattr(os, 'uname') else ''}")
    log(f"future binary: {future_bin} ({binary_version(future_bin)})")
    log(f"futureos binary: {futureos_bin} ({binary_version(futureos_bin) if futureos_bin else None})")

    result: dict = {
        "environment": {
            "platform": sys.platform,
            "machine": os.uname().machine if hasattr(os, "uname") else None,
            "release": os.uname().release if hasattr(os, "uname") else None,
            "python": sys.version.split()[0],
            "node": shutil.which("node"),
            "host_cpu_count": os.cpu_count(),
            "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        },
        "binaries": {
            "future": {"path": str(future_bin), "version": binary_version(future_bin)},
            "futureos": {
                "path": str(futureos_bin) if futureos_bin else None,
                "version": binary_version(futureos_bin) if futureos_bin else None,
            },
        },
        "components": {},
    }

    result["components"]["agent_idle"] = measure_single_service(
        "agent",
        lambda port: [str(future_bin), "agent", "--grpc-addr", f"127.0.0.1:{port}"],
        ("gRPC server listening",),
        args,
        future_bin,
        futureos_bin,
    )
    result["components"]["host_idle"] = measure_single_service(
        "host",
        lambda port: [str(future_bin), "host", "--agent-grpc-addr", f"127.0.0.1:{port}"],
        (),
        args,
        future_bin,
        futureos_bin,
        settle=3.0,
    )
    if args.skip_desktop:
        result["components"]["desktop_idle"] = {"status": "skipped"}
    else:
        result["components"]["desktop_idle"] = measure_desktop(args, future_bin, futureos_bin)
    if args.skip_worker:
        result["components"]["markdown_worker"] = {"status": "skipped"}
    else:
        result["components"]["markdown_worker"] = measure_worker(args, future_bin, futureos_bin)

    desktop = result["components"]["desktop_idle"]
    worker = result["components"]["markdown_worker"]
    desktop_total = desktop.get("total_footprint_mib") if desktop.get("status") == "measured" else None
    worker_delta = worker.get("delta", {}) if worker.get("status") == "measured" else None
    if desktop_total is not None:
        base = desktop_total
        total_b = base
        target = total_b * 0.1
        retained = max(0.0, worker_delta.get("settled_heap_used_mib", 0.0)) if worker_delta else 0.0
        retained_footprint = max(0.0, worker_delta.get("settled_footprint_mib", 0.0)) if worker_delta else 0.0
        combined_retained = base + retained
        combined_footprint = base + retained_footprint
        accounting = {
            "scenario": "isolated fresh desktop idle + 1 MiB incremental Markdown worker active",
            "B_total_mib": round(total_b, 2),
            "F_base_mib": round(base, 2),
            "A_active_mib": round(retained, 2),
            "A_active_footprint_delta_mib": round(retained_footprint, 2),
            "A_source": "A_active = live worker retained heap delta after GC (settled - idle); A_active_footprint_delta = same live worker OS footprint delta (includes allocator-retained pages)",
            "T_10pct_mib": round(target, 2),
            "F_plus_A_mib": round(combined_retained, 2),
            "F_plus_A_exceeds_T": combined_retained > target,
            "gap_mib": round(combined_retained - target, 2),
            "F_plus_A_footprint_mib": round(combined_footprint, 2),
            "F_plus_A_footprint_exceeds_T": combined_footprint > target,
            "gap_footprint_mib": round(combined_footprint - target, 2),
            "ratio_F_plus_A_to_T": round(combined_retained / target, 2) if target else None,
            "note": "Controlled fresh baseline: B equals F because the fresh isolated desktop has no prior content; use the README live-instance and long-session rows for a task-level B.",
        }
        result["accounting"] = accounting
    else:
        result["accounting"] = {"status": "incomplete", "reason": "desktop measurement unavailable"}

    text = json.dumps(result, indent=2, ensure_ascii=False)
    if args.json_out:
        Path(args.json_out).write_text(text + "\n", encoding="utf-8")
        log(f"wrote {args.json_out}")
    if args.json:
        print(text)
    else:
        print("\n=== FutureOS memory baseline (MiB, physical footprint) ===")
        for name, component in result["components"].items():
            if component.get("status") != "measured":
                print(f"{name:18} {component.get('status')}: {component.get('reason', '')}")
                continue
            if "total_footprint_mib" in component:
                print(f"{name:18} {component['total_footprint_mib']:8.2f}")
                for proc in component["processes"]:
                    print(f"  - {proc['role']:18} {proc['footprint_mib']:8.2f} (rss {proc['rss_mib']:.2f}) pid={proc['pid']}")
            elif name == "markdown_worker":
                print(f"{name:18} idle {component['idle']['footprint_mib']:.2f} -> active peak {component['active']['footprint_mib']:.2f} -> settled {component['settled']['footprint_mib']:.2f} (peak delta {component['delta']['active_peak_footprint_mib']:.2f}, settled delta {component['delta']['settled_footprint_mib']:.2f}; heap settled delta {component['delta']['settled_heap_used_mib']:.2f})")
        accounting = result.get("accounting", {})
        if "B_total_mib" in accounting:
            print("\n=== Accounting ===")
            print(f"B total = {accounting['B_total_mib']} MiB | F base = {accounting['F_base_mib']} MiB | A active (retained heap) = {accounting['A_active_mib']} MiB | A footprint delta = {accounting['A_active_footprint_delta_mib']} MiB")
            print(f"T = 0.1 B = {accounting['T_10pct_mib']} MiB | F + A(retained) = {accounting['F_plus_A_mib']} MiB | exceeds T: {accounting['F_plus_A_exceeds_T']} (gap {accounting['gap_mib']} MiB)")
            print(f"F + A(footprint delta) = {accounting['F_plus_A_footprint_mib']} MiB | exceeds T: {accounting['F_plus_A_footprint_exceeds_T']} (gap {accounting['gap_footprint_mib']} MiB)")
    return 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except KeyboardInterrupt:
        raise SystemExit(130)
