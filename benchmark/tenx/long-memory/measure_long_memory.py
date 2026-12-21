#!/usr/bin/env python3
"""Measure FutureOS desktop process-tree physical footprint on a controlled long session.

macOS only (uses vmmap, CGWindowList, Accessibility, WindowServer scroll events).
The script is self-contained: it starts the Vite dev server if needed, seeds an
isolated FUTURE_HOME with a 10,000-message legacy session, launches the real
target/debug/futureos binary, opens the long conversation, scrolls up 30 pages,
switches to the short conversation, samples the process tree for five minutes,
and cleans every temporary process and directory it created.

Only benchmark/tenx/long-memory/ is modified; running FutureOS/Agent instances
are left untouched. See README.md for the measured report.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import pathlib
import re
import shutil
import signal
import socket
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.request
import uuid
from datetime import datetime, timedelta, timezone

PUBLISHED_FRESH_MIB = 130.68
AUTH_FIXTURE = {
    "future": {"type": "api_key", "base_url": "https://test.future-os.cn/api", "key": "sk-test-fixture"},
    "deepseek": {"type": "api_key", "key": "sk-test-fixture"},
}
LONG_SESSION_ID = "11111111-1111-4111-8111-111111111111"
SHORT_SESSION_ID = "22222222-2222-4222-8222-222222222222"
SCRIPT_DIR = pathlib.Path(__file__).resolve().parent


def now_iso() -> str:
    return datetime.now(timezone.utc).isoformat()


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def port_open(port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.settimeout(0.3)
        return sock.connect_ex(("127.0.0.1", port)) == 0


def parse_size_mib(token: str) -> float:
    token = token.strip()
    match = re.fullmatch(r"([0-9]+(?:\.[0-9]+)?)([BKMG]?)", token)
    if not match:
        return 0.0
    value = float(match.group(1))
    unit = match.group(2)
    scale = {"": 1 / (1024 * 1024), "B": 1 / (1024 * 1024), "K": 1 / 1024, "M": 1.0, "G": 1024.0}[unit]
    return value * scale


def ps_table() -> list[dict]:
    result = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,pgid=,command="],
        capture_output=True, text=True, check=False,
    )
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


def webkit_role(command: str) -> str | None:
    if "com.apple.WebKit.GPU" in command:
        return "webkit_gpu"
    if "com.apple.WebKit.Networking" in command:
        return "webkit_networking"
    if "com.apple.WebKit.WebContent" in command:
        return "webkit_webcontent"
    if "com.apple.WebKit." in command and ".xpc/" in command:
        return "webkit_other"
    return None


def current_webkit_pids() -> dict[int, str]:
    result = {}
    for row in ps_table():
        role = webkit_role(row["command"])
        if role:
            result[row["pid"]] = role
    return result


def pid_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def rss_mib(pid: int) -> float | None:
    result = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True, check=False)
    text = result.stdout.strip()
    if not text:
        return None
    try:
        return int(text) / 1024.0
    except ValueError:
        return None


def vmmap_footprint(pid: int) -> dict:
    timeout = 20
    try:
        result = subprocess.run(["/usr/bin/vmmap", "-summary", str(pid)], capture_output=True, text=True, timeout=timeout, check=False)
    except (subprocess.TimeoutExpired, FileNotFoundError) as exc:
        return {"pid": pid, "error": str(exc), "footprint_mib": None, "peak_mib": None, "rss_mib": rss_mib(pid)}
    text = result.stdout
    footprint = None
    peak = None
    match = re.search(r"Physical footprint:\s+([0-9.]+[BKMG]?)", text)
    if match:
        footprint = parse_size_mib(match.group(1))
    match = re.search(r"Physical footprint \(peak\):\s+([0-9.]+[BKMG]?)", text)
    if match:
        peak = parse_size_mib(match.group(1))
    if footprint is None:
        return {"pid": pid, "error": f"vmmap failed rc={result.returncode}: {result.stderr.strip()[:200]}", "footprint_mib": None, "peak_mib": None, "rss_mib": rss_mib(pid)}
    return {
        "pid": pid,
        "footprint_mib": round(footprint, 3),
        "peak_mib": round(peak, 3) if peak is not None else None,
        "rss_mib": round(rss_mib(pid) or 0.0, 3),
    }


def parse_vmmap_holders(text: str) -> dict:
    regions = []
    zones = []
    in_regions = False
    in_zones = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("REGION TYPE"):
            in_regions = True
            in_zones = False
            continue
        if stripped.startswith("MALLOC ZONE"):
            in_zones = True
            in_regions = False
            continue
        if stripped.startswith("TOTAL") or stripped.startswith("TOTAL,"):
            if in_regions:
                in_regions = False
            if in_zones:
                in_zones = False
            continue
        if in_regions:
            if stripped.startswith("===") or stripped.startswith("REGION") or not stripped:
                continue
            tokens = stripped.split()
            if len(tokens) < 9:
                continue
            try:
                count = int(tokens[-1])
            except ValueError:
                continue
            fields = tokens[-8:-1]
            name = " ".join(tokens[:-8])
            try:
                regions.append({
                    "name": name,
                    "virtual_mib": round(parse_size_mib(fields[0]), 3),
                    "resident_mib": round(parse_size_mib(fields[1]), 3),
                    "dirty_mib": round(parse_size_mib(fields[2]), 3),
                    "swapped_mib": round(parse_size_mib(fields[3]), 3),
                    "count": count,
                })
            except ValueError:
                continue
        elif in_zones:
            if stripped.startswith("===") or stripped.startswith("MALLOC") or not stripped:
                continue
            tokens = stripped.split()
            if len(tokens) < 10:
                continue
            try:
                region_count = int(tokens[-1])
                frag_pct = tokens[-2]
                frag_size = tokens[-3]
                bytes_allocated = tokens[-4]
                alloc_count = int(tokens[-5])
                swapped = tokens[-6]
                dirty = tokens[-7]
                resident = tokens[-8]
                virtual = tokens[-9]
            except ValueError:
                continue
            zones.append({
                "name": " ".join(tokens[:-9]),
                "virtual_mib": round(parse_size_mib(virtual), 3),
                "resident_mib": round(parse_size_mib(resident), 3),
                "dirty_mib": round(parse_size_mib(dirty), 3),
                "swapped_mib": round(parse_size_mib(swapped), 3),
                "allocation_count": alloc_count,
                "bytes_allocated_mib": round(parse_size_mib(bytes_allocated), 3),
                "frag_size": frag_size,
                "frag_pct": frag_pct,
                "region_count": region_count,
            })
    regions.sort(key=lambda item: item["resident_mib"], reverse=True)
    regions_by_dirty = sorted(regions, key=lambda item: item["dirty_mib"] + item["swapped_mib"], reverse=True)
    zones.sort(key=lambda item: item["resident_mib"], reverse=True)
    return {
        "top_regions_by_resident": regions[:12],
        "top_regions_by_dirty_swapped": regions_by_dirty[:12],
        "malloc_zones": zones[:8],
    }


def holder_profile(pid: int) -> dict:
    result = subprocess.run(["/usr/bin/vmmap", "-summary", str(pid)], capture_output=True, text=True, timeout=25, check=False)
    base = vmmap_footprint(pid)
    profile = {"pid": pid, **base}
    if result.returncode == 0:
        profile.update(parse_vmmap_holders(result.stdout))
    else:
        profile["error"] = result.stderr.strip()[:200]
    return profile


def discover_tree(main_pid: int, before_webkit: set[int]) -> list[dict]:
    rows = ps_table()
    by_pid = {row["pid"]: row for row in rows}
    main = by_pid.get(main_pid)
    main_pgid = main["pgid"] if main else None
    processes = []
    if main:
        processes.append({"role": "futureos_main", "pid": main_pid, "command": main["command"]})
    child_seen = set()
    if main_pid in by_pid:
        for row in rows:
            if row["pid"] == main_pid:
                continue
            is_watchdog = "--watchdog-helper" in row["command"] and (row["ppid"] == main_pid or (main_pgid is not None and row["pgid"] == main_pgid))
            is_group_child = main_pgid is not None and row["pgid"] == main_pgid and "futureos" in row["command"]
            if is_watchdog:
                processes.append({"role": "watchdog", "pid": row["pid"], "command": row["command"]})
            elif is_group_child and row["ppid"] == main_pid:
                processes.append({"role": "futureos_child", "pid": row["pid"], "command": row["command"]})
            child_seen.add(row["pid"])
    webkits = []
    for row in rows:
        role = webkit_role(row["command"])
        if role and row["pid"] not in before_webkit:
            webkits.append({"role": role, "pid": row["pid"], "command": row["command"]})
    role_order = {"webkit_gpu": 0, "webkit_networking": 1, "webkit_webcontent": 2, "webkit_other": 3}
    webkits.sort(key=lambda item: (role_order.get(item["role"], 9), item["pid"]))
    processes.extend(webkits)
    return processes


def sample_tree(main_pid: int, before_webkit: set[int], repeats: int = 1, include_holders: bool = False) -> dict:
    processes = discover_tree(main_pid, before_webkit)
    by_role_values: dict[str, list[dict]] = {}
    for repeat in range(repeats):
        with concurrent.futures.ThreadPoolExecutor(max_workers=max(1, len(processes))) as pool:
            futures = {pool.submit(vmmap_footprint, item["pid"]): item for item in processes}
            for future in concurrent.futures.as_completed(futures):
                item = futures[future]
                key = f"{item['role']}:{item['pid']}"
                by_role_values.setdefault(key, []).append(future.result())
        if repeat + 1 < repeats:
            time.sleep(0.2)

    result_processes = []
    by_role_mib: dict[str, float] = {}
    total_values = []
    for item in processes:
        key = f"{item['role']}:{item['pid']}"
        values = by_role_values.get(key, [])
        footprints = [v["footprint_mib"] for v in values if v.get("footprint_mib") is not None]
        peaks = [v["peak_mib"] for v in values if v.get("peak_mib") is not None]
        rss_values = [v["rss_mib"] for v in values if v.get("rss_mib") is not None]
        median_fp = round(statistics.median(footprints), 3) if footprints else None
        entry = {
            "role": item["role"],
            "pid": item["pid"],
            "footprint_mib": median_fp,
            "peak_mib": round(max(peaks), 3) if peaks else None,
            "rss_mib": round(statistics.median(rss_values), 3) if rss_values else None,
            "samples": values,
        }
        if include_holders and item["role"] in ("futureos_main", "webkit_webcontent"):
            entry["holders"] = holder_profile(item["pid"])
        result_processes.append(entry)
        if median_fp is not None:
            by_role_mib[item["role"]] = round(by_role_mib.get(item["role"], 0.0) + median_fp, 3)
        if footprints:
            total_values.append(statistics.median(footprints))
    total = round(sum(total_values), 3) if len(total_values) == len(processes) and processes else None
    if total is None and by_role_mib:
        total = round(sum(by_role_mib.values()), 3)
    return {
        "timestamp": now_iso(),
        "epoch": round(time.time(), 3),
        "repeats": repeats,
        "processes": result_processes,
        "by_role_mib": by_role_mib,
        "total_mib": total,
    }


class TailReader:
    def __init__(self, log_dir: pathlib.Path):
        self.log_dir = log_dir
        self.offsets: dict[pathlib.Path, int] = {}
        self.buffers: dict[pathlib.Path, bytes] = {}
        self.events: list[dict] = []
        self.seen_raw: set[bytes] = set()

    def poll(self) -> list[dict]:
        new_events: list[dict] = []
        if not self.log_dir.exists():
            return new_events
        files = sorted(
            [p for p in self.log_dir.glob("desktop.log*") if not p.name.endswith(".lock")],
            key=lambda p: p.stat().st_mtime,
        )
        for path in files:
            try:
                size = path.stat().st_size
            except OSError:
                continue
            offset = self.offsets.get(path, 0)
            if size < offset:
                offset = 0
                self.buffers[path] = b""
            if size == offset:
                continue
            try:
                with path.open("rb") as handle:
                    handle.seek(offset)
                    chunk = handle.read()
            except OSError:
                continue
            self.offsets[path] = offset + len(chunk)
            data = self.buffers.get(path, b"") + chunk
            lines = data.split(b"\n")
            self.buffers[path] = lines.pop()
            for raw in lines:
                if not raw.strip():
                    continue
                if raw in self.seen_raw:
                    continue
                self.seen_raw.add(raw)
                try:
                    entry = json.loads(raw.decode("utf-8", errors="replace"))
                except json.JSONDecodeError:
                    continue
                fields = entry.get("fields") if isinstance(entry.get("fields"), dict) else {}
                event_name = fields.get("event") or entry.get("event")
                if not event_name:
                    continue
                event = {
                    "timestamp": entry.get("timestamp"),
                    "event": event_name,
                    "fields": fields,
                    "span": entry.get("span") if isinstance(entry.get("span"), dict) else {},
                    "target": entry.get("target"),
                }
                self.events.append(event)
                new_events.append(event)
        return new_events


def wait_until(predicate, timeout: float, interval: float = 0.5, description: str = "condition", on_poll=None):
    deadline = time.time() + timeout
    last_error = None
    while time.time() < deadline:
        if on_poll:
            try:
                on_poll()
            except Exception as exc:  # pragma: no cover - diagnostic only
                last_error = exc
        try:
            value = predicate()
        except Exception as exc:
            last_error = exc
            value = None
        if value:
            return value
        time.sleep(interval)
    raise TimeoutError(f"timed out after {timeout}s waiting for {description}" + (f" ({last_error})" if last_error else ""))


def truncate_event(event: dict) -> dict:
    fields = {}
    for key, value in event.get("fields", {}).items():
        if key in ("event", "message", "total_bytes", "imported", "total_runs", "total", "read_ms"):
            fields[key] = value
    return {
        "timestamp": event.get("timestamp"),
        "event": event.get("event"),
        "fields": fields,
        "span": {k: event.get("span", {}).get(k) for k in ("before", "limit", "folded", "thread_id") if k in event.get("span", {})},
    }


def history_events(events: list[dict], thread_id: str | None = None) -> list[dict]:
    out = []
    for event in events:
        if not event["event"].startswith("history_transfer_"):
            continue
        if thread_id is not None and event["span"].get("thread_id") != thread_id:
            continue
        out.append(event)
    return out


def request_events(events: list[dict], thread_id: str | None = None) -> list[dict]:
    return [e for e in history_events(events, thread_id) if e["event"] == "history_transfer_requested"]


def older_page_events(events: list[dict], thread_id: str | None = None) -> list[dict]:
    """History transfer requests that carry a non-null `before` cursor (an older page)."""
    return [
        e for e in request_events(events, thread_id)
        if e.get("span", {}).get("before") not in (None, "None", "")
    ]


def resolve_paths(args) -> dict:
    worktree_root = SCRIPT_DIR.parents[2]
    desktop_dir = worktree_root / "desktop"
    git_common = subprocess.run(
        ["git", "-C", str(worktree_root), "rev-parse", "--path-format=absolute", "--git-common-dir"],
        capture_output=True, text=True, check=False,
    )
    main_root = worktree_root
    if git_common.returncode == 0 and git_common.stdout.strip():
        common = pathlib.Path(git_common.stdout.strip())
        if common.name == ".git" or common.suffix == ".git":
            main_root = common.parent
    futureos_bin = pathlib.Path(args.futureos_bin) if args.futureos_bin else None
    if futureos_bin is None:
        for candidate in (main_root / "target/debug/futureos", worktree_root / "target/debug/futureos"):
            if candidate.exists():
                futureos_bin = candidate
                break
    if futureos_bin is None or not futureos_bin.exists():
        raise FileNotFoundError("target/debug/futureos not found; pass --futureos-bin")
    vite_bin = pathlib.Path(args.vite_bin) if getattr(args, "vite_bin", None) else None
    for candidate in (
        worktree_root / "node_modules/.bin/vite",
        desktop_dir / "node_modules/.bin/vite",
        main_root / "node_modules/.bin/vite",
    ):
        if vite_bin is not None:
            break
        if candidate.exists():
            vite_bin = candidate
            break
    if vite_bin is None:
        found = shutil.which("vite")
        if found:
            vite_bin = pathlib.Path(found)
    if vite_bin is None:
        raise FileNotFoundError("vite not found; run npm install at the repository root or pass --vite-bin")
    node = shutil.which("node") or ("/opt/homebrew/bin/node" if pathlib.Path("/opt/homebrew/bin/node").exists() else None)
    return {
        "worktree_root": worktree_root,
        "desktop_dir": desktop_dir,
        "main_root": main_root,
        "futureos_bin": futureos_bin,
        "vite_bin": vite_bin,
        "node": node,
    }


def compile_helper(work_dir: pathlib.Path) -> pathlib.Path:
    source = SCRIPT_DIR / "ax_helper.swift"
    binary = work_dir / "ax_helper"
    result = subprocess.run(["swiftc", "-O", str(source), "-o", str(binary)], capture_output=True, text=True, timeout=60, check=False)
    if result.returncode != 0:
        raise RuntimeError(f"swiftc failed:\n{result.stdout}\n{result.stderr}")
    return binary


def helper(helper_bin: pathlib.Path, command: str, *args, check: bool = True) -> subprocess.CompletedProcess:
    result = subprocess.run([str(helper_bin), command, *[str(a) for a in args]], capture_output=True, text=True, timeout=30, check=False)
    if check and result.returncode != 0:
        raise RuntimeError(f"ax_helper {command} {args} failed rc={result.returncode}: {result.stdout.strip()} {result.stderr.strip()}")
    return result


def helper_json(helper_bin: pathlib.Path, command: str, *args, check: bool = True) -> dict:
    result = helper(helper_bin, command, *args, check=check)
    try:
        return json.loads(result.stdout.strip().splitlines()[-1]) if result.stdout.strip() else {}
    except (json.JSONDecodeError, IndexError):
        return {"raw": result.stdout.strip(), "rc": result.returncode}


def start_vite(args, paths: dict, work_dir: pathlib.Path) -> dict:
    port = args.vite_port
    if port_open(port):
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=3) as response:
                body = response.read(2000).decode("utf-8", errors="replace")
            if response.status == 200 and ("<html" in body.lower() or "<!doctype" in body.lower()):
                return {"port": port, "started": False, "reused": True, "log": None}
        except Exception:
            pass
        raise RuntimeError(f"port {port} is already in use and does not look like the Vite dev server")
    command = [str(paths["node"]), str(paths["vite_bin"]), "--host", "127.0.0.1", "--port", str(port), "--strictPort"]
    log_path = work_dir / "vite.log"
    log_handle = log_path.open("w")
    proc = subprocess.Popen(
        command, cwd=str(paths["desktop_dir"]), env={**os.environ, "BROWSER": "none"},
        stdout=log_handle, stderr=subprocess.STDOUT, start_new_session=True,
    )

    def ready():
        if proc.poll() is not None:
            raise RuntimeError(f"vite exited rc={proc.returncode}: {log_path.read_text(errors='replace')[-1000:]}")
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=2) as response:
                return response.status == 200
        except Exception:
            return False

    wait_until(ready, timeout=60, interval=0.5, description="Vite dev server")
    return {"port": port, "started": True, "reused": False, "proc": proc, "log_handle": log_handle, "log": str(log_path)}


def stop_vite(vite: dict):
    proc = vite.get("proc")
    if proc is None:
        return
    try:
        os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
    except OSError:
        pass
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
        except OSError:
            pass
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            pass
    handle = vite.get("log_handle")
    if handle:
        try:
            handle.close()
        except OSError:
            pass


def isolated_env(root: pathlib.Path, port: int) -> dict:
    home = root / "home"
    future = root / "future"
    home.mkdir(parents=True, exist_ok=True)
    future.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    env.pop("FUTURE_AGENT_SOCKET", None)
    env.pop("FUTURE_HOME", None)
    env.pop("FUTURE_AGENT_GRPC_ADDR", None)
    env.pop("FUTURE_DESKTOP_AGENT_MODE", None)
    env["HOME"] = str(home)
    env["FUTURE_HOME"] = str(future)
    env["FUTURE_DESKTOP_AGENT_MODE"] = "bind"
    env["FUTURE_AGENT_GRPC_ADDR"] = f"127.0.0.1:{port}"
    return env


def write_auth(root: pathlib.Path):
    agent_dir = root / "future/agent"
    agent_dir.mkdir(parents=True, exist_ok=True)
    (agent_dir / "auth.json").write_text(json.dumps(AUTH_FIXTURE, indent=2))


def start_caffeinate(seconds: int = 1500) -> subprocess.Popen | None:
    """Wake the display and keep it awake so WindowServer delivers HID wheel events."""
    binary = pathlib.Path("/usr/bin/caffeinate")
    if not binary.exists():
        return None
    return subprocess.Popen(
        [str(binary), "-d", "-u", "-t", str(seconds)],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )


def stop_caffeinate(proc: subprocess.Popen | None):
    if proc is None:
        return
    try:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=3)
    except (OSError, subprocess.TimeoutExpired):
        try:
            proc.kill()
        except OSError:
            pass


def launch_app(root: pathlib.Path, futureos_bin: pathlib.Path, port: int, log_path: pathlib.Path) -> tuple[subprocess.Popen, dict]:
    env = isolated_env(root, port)
    log_handle = log_path.open("w")
    proc = subprocess.Popen(
        [str(futureos_bin)], env=env, cwd=str(root),
        stdout=log_handle, stderr=subprocess.STDOUT, start_new_session=True,
    )
    return proc, {"log_handle": log_handle, "log_path": log_path, "port": port, "started_epoch": time.time()}


def wait_ready(tail: TailReader, proc: subprocess.Popen, log_path: pathlib.Path, timeout: float = 60, scan: int = 0) -> tuple[dict, int]:
    def check():
        if proc.poll() is not None:
            raise RuntimeError(f"futureos exited rc={proc.returncode}: {log_path.read_text(errors='replace')[-1500:]}")
        tail.poll()
        for index in range(scan, len(tail.events)):
            event = tail.events[index]
            if event["event"] == "embedded_agent_ready":
                return event, index + 1
        return None

    return wait_until(check, timeout=timeout, interval=0.25, description="embedded_agent_ready")


def wait_window(helper_bin: pathlib.Path, pid: int, timeout: float = 40) -> dict:
    def check():
        result = helper(helper_bin, "window", pid, check=False)
        if result.returncode == 0:
            try:
                return json.loads(result.stdout.strip().splitlines()[-1])
            except Exception:
                return None
        return None

    return wait_until(check, timeout=timeout, interval=0.5, description=f"window for pid {pid}")


def wait_ui_text(helper_bin: pathlib.Path, pid: int, needles: list[str], timeout: float = 25) -> str | None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        for needle in needles:
            result = helper(helper_bin, "has-text", pid, needle, check=False)
            if result.returncode == 0:
                return needle
        time.sleep(0.5)
    return None


def terminate_app(proc: subprocess.Popen | None, main_pid: int | None, before_webkit: set[int], extra_info: dict | None = None):
    if proc is not None:
        try:
            if proc.poll() is not None and main_pid is None:
                main_pid = proc.pid
        except Exception:
            pass
    rows = ps_table()
    by_pid = {row["pid"]: row for row in rows}
    if main_pid is not None:
        main_row = by_pid.get(main_pid)
        main_pgid = main_row["pgid"] if main_row else main_pid
        watchdog_pids = [
            row["pid"] for row in rows
            if "--watchdog-helper" in row["command"] and (row["ppid"] == main_pid or row["pgid"] == main_pgid)
        ]
        for pid in watchdog_pids:
            try:
                os.kill(pid, signal.SIGTERM)
            except OSError:
                pass
        time.sleep(0.3)
        for pid in watchdog_pids:
            if pid_alive(pid):
                try:
                    os.kill(pid, signal.SIGKILL)
                except OSError:
                    pass
        for sig, wait_seconds in ((signal.SIGTERM, 4.0), (signal.SIGKILL, 2.0)):
            if pid_alive(main_pid):
                try:
                    os.kill(main_pid, sig)
                except OSError:
                    pass
            deadline = time.time() + wait_seconds
            while time.time() < deadline and pid_alive(main_pid):
                time.sleep(0.15)
            if not pid_alive(main_pid):
                break
        try:
            os.killpg(main_pgid, signal.SIGTERM)
        except OSError:
            pass
    if proc is not None:
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            pass
        handle = (extra_info or {}).get("log_handle")
        if handle:
            try:
                handle.close()
            except OSError:
                pass
    # Give WebKit XPC processes a moment to exit on their own, then clean our own new ones.
    time.sleep(0.6)
    for pid, role in current_webkit_pids().items():
        if pid in before_webkit:
            continue
        if pid_alive(pid):
            try:
                os.kill(pid, signal.SIGTERM)
            except OSError:
                pass
    time.sleep(0.5)
    for pid, role in current_webkit_pids().items():
        if pid in before_webkit:
            continue
        if pid_alive(pid):
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass


def fixture_message(i: int) -> tuple[str, str, str]:
    role = "user" if i % 2 == 1 else "assistant"
    if role == "user":
        text = (
            f"## Question {i} · 长会话\n\n"
            f"User asks about **streaming Markdown**, inline `code_span_{i}`, and 中文内容。\n\n"
            f"- point {i % 7}\n- point {(i + 3) % 11}\n"
        )
    else:
        text = (
            f"### Answer {i}\n\n"
            f"回复 {i}：with a fenced block, a table, and Unicode ✅。\n\n"
            f"```rust\nfn answer_{i}() -> usize {{ {i} }}\n```\n\n"
            f"| step | value |\n| --- | --- |\n| {i} | {i * 2} |\n"
        )
    return role, text, f"message {i}"


def write_fixture_session(path: pathlib.Path, session_id: str, count: int, name: str, cwd: str) -> dict:
    base_dt = datetime(2026, 12, 1, 8, 0, 0, tzinfo=timezone.utc)

    def stamp(offset_ms: int) -> str:
        return (base_dt + timedelta(milliseconds=offset_ms)).isoformat(timespec="milliseconds")

    total_chars = 0
    total_bytes = 0
    with path.open("w", encoding="utf-8") as handle:
        info = {
            "id": f"{session_id}-info", "type": "session_info", "role": "system", "timestamp": stamp(0),
            "content": {"cwd": cwd, "model": "fixture/model", "session_name": name, "tokens_in": 0, "tokens_out": 0},
        }
        line = json.dumps(info, ensure_ascii=False) + "\n"
        handle.write(line)
        total_bytes += len(line.encode())
        for i in range(1, count + 1):
            role, text, _ = fixture_message(i)
            entry = {
                "id": f"{session_id}-msg-{i}", "type": role, "role": role, "timestamp": stamp(i * 1000),
                "content": [{"type": "text", "text": text}],
            }
            line = json.dumps(entry, ensure_ascii=False) + "\n"
            handle.write(line)
            total_chars += len(text)
            total_bytes += len(line.encode())
    return {"messages": count, "text_chars": total_chars, "jsonl_bytes": total_bytes}


def create_fixture(root: pathlib.Path, messages: int, short_messages: int) -> dict:
    workspace_long = (root / "workspace").resolve()
    workspace_short = (root / "workspace-short").resolve()
    workspace_long.mkdir(parents=True, exist_ok=True)
    workspace_short.mkdir(parents=True, exist_ok=True)
    sessions = root / "future/agent/sessions"
    sessions.mkdir(parents=True, exist_ok=True)
    long_stats = write_fixture_session(sessions / f"{LONG_SESSION_ID}.jsonl", LONG_SESSION_ID, messages, "Long Session", str(workspace_long))
    short_stats = write_fixture_session(sessions / f"{SHORT_SESSION_ID}.jsonl", SHORT_SESSION_ID, short_messages, "Short Session", str(workspace_short))
    return {"long": long_stats, "short": short_stats, "workspace_long": str(workspace_long), "workspace_short": str(workspace_short)}


def clean_logs_and_run(root: pathlib.Path):
    for rel in ("future/run", "future/app/logs", "future/agent/logs"):
        path = root / rel
        if path.is_dir():
            shutil.rmtree(path, ignore_errors=True)
    future = root / "future"
    for path in future.glob("**/*.lock"):
        try:
            path.unlink()
        except OSError:
            pass
    crash = root / "future/app/crash.log"
    if crash.exists():
        crash.unlink()


def checkpoint_sqlite(db_path: pathlib.Path):
    if not db_path.exists():
        return
    try:
        conn = sqlite3.connect(str(db_path), timeout=5)
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        conn.commit()
        conn.close()
    except sqlite3.Error:
        pass


def query_threads(app_db: pathlib.Path) -> list[dict]:
    conn = sqlite3.connect(f"file:{app_db}?mode=ro", uri=True, timeout=5)
    try:
        rows = conn.execute("SELECT id, title, agent_session_id, workspace_id FROM threads WHERE title IN ('Long Session', 'Short Session') ORDER BY title").fetchall()
    finally:
        conn.close()
    return [{"id": row[0], "title": row[1], "agent_session_id": row[2], "workspace_id": row[3]} for row in rows]


def query_counts(agent_db: pathlib.Path, app_db: pathlib.Path) -> dict:
    result = {}
    if agent_db.exists():
        conn = sqlite3.connect(f"file:{agent_db}?mode=ro", uri=True, timeout=5)
        try:
            for table in ("sessions", "entries", "runs"):
                try:
                    result[table] = conn.execute(f"SELECT count(*) FROM {table}").fetchone()[0]
                except sqlite3.Error:
                    result[table] = None
        finally:
            conn.close()
    if app_db.exists():
        conn = sqlite3.connect(f"file:{app_db}?mode=ro", uri=True, timeout=5)
        try:
            result["threads"] = conn.execute("SELECT count(*) FROM threads").fetchone()[0]
            result["thread_titles"] = [r[0] for r in conn.execute("SELECT title FROM threads WHERE title IN ('Long Session', 'Short Session') ORDER BY title")]
        except sqlite3.Error:
            result["threads"] = None
        finally:
            conn.close()
    return result


def measure_fresh(args, helper_bin: pathlib.Path, paths: dict, work_dir: pathlib.Path) -> tuple[dict, pathlib.Path]:
    root = work_dir / "fresh"
    write_auth(root)
    before_webkit = set(current_webkit_pids().keys())
    port = free_port()
    proc, info = launch_app(root, paths["futureos_bin"], port, work_dir / "fresh-app.out")
    tail = TailReader(root / "future/app/logs")
    try:
        wait_ready(tail, proc, info["log_path"], timeout=60)
        wait_window(helper_bin, proc.pid, timeout=40)
        marker = wait_ui_text(helper_bin, proc.pid, ["新对话", "New chat", "设置", "Settings"], timeout=20)
        wait_until(lambda: len(discover_tree(proc.pid, before_webkit)) >= 4, timeout=20, interval=0.5, description="fresh WebKit processes")
        time.sleep(6.0)
        snapshot = sample_tree(proc.pid, before_webkit, repeats=3, include_holders=False)
        result = {
            "root": str(root),
            "ui_marker": marker,
            "port": port,
            "embedded_ready_at": time.time(),
            "before_webkit_pids": sorted(before_webkit),
            "snapshot": snapshot,
        }
    finally:
        terminate_app(proc, proc.pid, before_webkit, info)
    return result, root


def seed_template(args, helper_bin: pathlib.Path, paths: dict, work_dir: pathlib.Path) -> dict:
    root = work_dir / "template"
    write_auth(root)
    before_webkit = set(current_webkit_pids().keys())
    # First launch initialises the current-schema app.db / agent.db and the user Library defaults.
    port = free_port()
    proc, info = launch_app(root, paths["futureos_bin"], port, work_dir / "template-init.out")
    tail = TailReader(root / "future/app/logs")
    try:
        wait_ready(tail, proc, info["log_path"], timeout=60)
        wait_window(helper_bin, proc.pid, timeout=40)
        time.sleep(4.0)
    finally:
        terminate_app(proc, proc.pid, before_webkit, info)
    clean_logs_and_run(root)
    checkpoint_sqlite(root / "future/app/app.db")
    checkpoint_sqlite(root / "future/agent/agent.db")
    fixture = create_fixture(root, args.messages, args.short_messages)
    # Second launch imports the legacy sessions (this is the slow step for 10k messages).
    before_webkit = set(current_webkit_pids().keys())
    port = free_port()
    started = time.time()
    proc, info = launch_app(root, paths["futureos_bin"], port, work_dir / "template-import.out")
    tail = TailReader(root / "future/app/logs")
    try:
        wait_ready(tail, proc, info["log_path"], timeout=args.import_timeout)
        import_event = {}
        scan = 0

        def import_done():
            nonlocal scan
            if proc.poll() is not None:
                raise RuntimeError(f"template futureos exited during import rc={proc.returncode}")
            tail.poll()
            for index in range(scan, len(tail.events)):
                event = tail.events[index]
                if event["event"] == "import_missing_sessions" and int(event["fields"].get("total", 0) or 0) >= 2:
                    import_event.update(truncate_event(event))
                    scan = index + 1
                    return True
            scan = len(tail.events)
            return False

        wait_until(import_done, timeout=args.import_timeout, interval=1.0, description="legacy session import")
        wait_until(lambda: len(query_threads(root / "future/app/app.db")) >= 2, timeout=20, interval=0.5, description="imported thread rows")
        time.sleep(2.0)
        counts = query_counts(root / "future/agent/agent.db", root / "future/app/app.db")
        threads = query_threads(root / "future/app/app.db")
        long_thread = next((t for t in threads if t["agent_session_id"] == LONG_SESSION_ID), None)
        short_thread = next((t for t in threads if t["agent_session_id"] == SHORT_SESSION_ID), None)
        if long_thread is None or short_thread is None:
            raise RuntimeError(f"fixture threads missing after import: {threads}")
        result = {
            "root": str(root),
            "fixture": fixture,
            "import_event": import_event,
            "import_seconds": round(time.time() - started, 2),
            "counts": counts,
            "long_thread": long_thread,
            "short_thread": short_thread,
            "all_new_webkit_pids": sorted(set(current_webkit_pids().keys()) - before_webkit),
        }
    finally:
        terminate_app(proc, proc.pid, before_webkit, info)
    clean_logs_and_run(root)
    checkpoint_sqlite(root / "future/app/app.db")
    checkpoint_sqlite(root / "future/agent/agent.db")
    # Final readback after graceful stop.
    result["counts_after_stop"] = query_counts(root / "future/agent/agent.db", root / "future/app/app.db")
    return result


def copy_template(src: pathlib.Path, dst: pathlib.Path):
    def ignore(directory, names):
        ignored = []
        rel = pathlib.Path(directory).relative_to(src)
        for name in names:
            path_rel = rel / name
            text = as_posix(path_rel)
            if text.startswith("future/run") or text.startswith("future/app/logs") or text.startswith("future/agent/logs"):
                ignored.append(name)
            elif text.startswith("future/telemetry"):
                ignored.append(name)
            elif name.endswith(".lock"):
                ignored.append(name)
        return ignored

    shutil.copytree(src, dst, ignore=ignore, symlinks=True)


def as_posix(path: pathlib.Path) -> str:
    return "/".join(path.parts)


def wait_history_ready(tail: TailReader, proc: subprocess.Popen, thread_id: str, timeout: float = 30) -> list[dict]:
    scan = 0

    def check():
        nonlocal scan
        if proc.poll() is not None:
            raise RuntimeError(f"futureos exited while waiting for history: rc={proc.returncode}")
        tail.poll()
        requests = request_events(tail.events, thread_id)
        if requests:
            return requests
        return None

    return wait_until(check, timeout=timeout, interval=0.2, description=f"history transfer request for {thread_id}")


def wait_history_quiet(tail: TailReader, proc: subprocess.Popen, thread_id: str, quiet_seconds: float = 3.0, timeout: float = 30) -> list[dict]:
    deadline = time.time() + timeout
    last_change = time.time()
    last_count = len(history_events(tail.events, thread_id))
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"futureos exited while waiting for history quiet: rc={proc.returncode}")
        tail.poll()
        current = history_events(tail.events, thread_id)
        if len(current) != last_count:
            last_count = len(current)
            last_change = time.time()
        if time.time() - last_change >= quiet_seconds and last_count > 0:
            return current
        time.sleep(0.2)
    return history_events(tail.events, thread_id)


def sample_trajectory(times: list[float], close_started: float, snapshot_fn, label: str) -> list[dict]:
    trajectory = []
    for offset in times:
        target = close_started + offset
        wait = target - time.time()
        if wait > 0:
            time.sleep(wait)
        started = time.time()
        snapshot = snapshot_fn()
        trajectory.append({
            "offset_sec": offset,
            "actual_elapsed_sec": round(time.time() - close_started, 2),
            "sample_seconds": round(time.time() - started, 2),
            "label": f"{label}_{offset}s",
            "snapshot": snapshot,
        })
    return trajectory


def run_sample(args, helper_bin: pathlib.Path, paths: dict, template: dict, work_dir: pathlib.Path, index: int) -> dict:
    root = work_dir / f"sample-{index + 1}"
    copy_template(pathlib.Path(template["root"]), root)
    long_id = template["long_thread"]["id"]
    short_id = template["short_thread"]["id"]
    before_webkit = set(current_webkit_pids().keys())
    port = free_port()
    caffeinate_proc = start_caffeinate(1500)
    proc, info = launch_app(root, paths["futureos_bin"], port, work_dir / f"sample-{index + 1}.out")
    tail = TailReader(root / "future/app/logs")
    result = {
        "index": index + 1,
        "root": str(root),
        "port": port,
        "started_at": now_iso(),
        "long_thread_id": long_id,
        "short_thread_id": short_id,
        "process_tree_before_webkit": sorted(before_webkit),
    }
    phase_times = {}
    try:
        wait_ready(tail, proc, info["log_path"], timeout=60)
        window = wait_window(helper_bin, proc.pid, timeout=40)
        result["window"] = window
        marker = wait_ui_text(helper_bin, proc.pid, ["Long Session", "Short Session"], timeout=30)
        if marker is None:
            raise RuntimeError("desktop UI did not expose the fixture conversations")
        # Make sure the long conversation is the active one (the template's last_opened_at already favours it,
        # but pressing its sidebar button gives a deterministic, re-openable action for every sample).
        open_press_started = time.time()
        helper(helper_bin, "press", proc.pid, "Long Session")
        wait_history_ready(tail, proc, long_id, timeout=30)
        phase_times["open_pressed_epoch"] = round(open_press_started, 3)
        # Initial viewport fill may request several folded pages on its own; wait until it settles.
        initial_events = wait_history_quiet(tail, proc, long_id, quiet_seconds=3.0, timeout=30)
        time.sleep(5.0)
        initial_requests = request_events(tail.events, long_id)
        open_snapshot = sample_tree(proc.pid, before_webkit, repeats=3, include_holders=True)
        result["phases"] = {
            "open": {
                "ui_marker": marker,
                "request_count": len(initial_requests),
                "requests": [truncate_event(e) for e in initial_requests],
                "history_events": [truncate_event(e) for e in history_events(tail.events, long_id)],
                "snapshot": open_snapshot,
                "epoch": round(time.time(), 3),
            }
        }
        phase_times["open_sampled_epoch"] = round(time.time(), 3)

        # ---- scroll/page phase: wheel up until N additional older folded pages are requested ----
        initial_older = older_page_events(tail.events, long_id)
        target_older = len(initial_older) + args.scroll_pages
        scroll_started = time.time()
        batches = 0
        checkpoints = []
        checkpoint_targets = sorted({max(1, args.scroll_pages * k // 3) for k in (1, 2, 3)})
        next_checkpoint_index = 0
        scroll_errors = []
        while len(older_page_events(tail.events, long_id)) < target_older and batches < args.max_scroll_batches:
            batches += 1
            wheel = helper_json(helper_bin, "wheel", proc.pid, 20, 600, check=False)
            if wheel.get("rc") not in (None, 0) and wheel.get("frontmost") != proc.pid:
                scroll_errors.append({"batch": batches, "wheel": wheel})
                helper(helper_bin, "activate", proc.pid, check=False)
                time.sleep(0.5)
            before_count = len(older_page_events(tail.events, long_id))
            deadline = time.time() + 3.0
            while time.time() < deadline:
                tail.poll()
                if len(older_page_events(tail.events, long_id)) > before_count:
                    break
                time.sleep(0.15)
            # A quarter-second pause lets the page commit settle before the next scroll burst.
            time.sleep(0.35)
            completed = len(older_page_events(tail.events, long_id)) - len(initial_older)
            while next_checkpoint_index < len(checkpoint_targets) and completed >= checkpoint_targets[next_checkpoint_index]:
                cp_pages = checkpoint_targets[next_checkpoint_index]
                cp_snapshot = sample_tree(proc.pid, before_webkit, repeats=1, include_holders=False)
                checkpoints.append({
                    "pages_requested": cp_pages,
                    "elapsed_sec": round(time.time() - scroll_started, 2),
                    "request_count": len(older_page_events(tail.events, long_id)),
                    "snapshot": cp_snapshot,
                })
                next_checkpoint_index += 1
        final_requests = request_events(tail.events, long_id)
        final_older = older_page_events(tail.events, long_id)
        scroll_elapsed = time.time() - scroll_started
        time.sleep(3.0)
        scroll_snapshot = sample_tree(proc.pid, before_webkit, repeats=3, include_holders=True)
        result["phases"]["scroll"] = {
            "scroll_elapsed_sec": round(scroll_elapsed, 2),
            "batches": batches,
            "target_new_pages": args.scroll_pages,
            "achieved_new_pages": len(final_older) - len(initial_older),
            "request_count_before": len(initial_requests),
            "request_count_after": len(final_requests),
            "older_page_count_before": len(initial_older),
            "older_page_count_after": len(final_older),
            "before_cursors": [e["span"].get("before") for e in final_requests],
            "older_before_cursors": [e["span"].get("before") for e in final_older],
            "new_requests": [truncate_event(e) for e in final_requests[len(initial_requests):]],
            "new_older_requests": [truncate_event(e) for e in final_older[len(initial_older):]],
            "checkpoints": checkpoints,
            "scroll_errors": scroll_errors,
            "snapshot": scroll_snapshot,
            "epoch": round(time.time(), 3),
        }
        phase_times["scroll_elapsed_sec"] = round(scroll_elapsed, 2)

        # ---- close/switch-away phase: switch to the short conversation and sample for 5 minutes ----
        close_pressed = time.time()
        helper(helper_bin, "press", proc.pid, "Short Session")
        short_requests = wait_history_ready(tail, proc, short_id, timeout=20)
        wait_history_quiet(tail, proc, short_id, quiet_seconds=1.0, timeout=10)
        close_started = time.time()
        result["phases"]["close"] = {
            "close_pressed_epoch": round(close_pressed, 3),
            "close_started_epoch": round(close_started, 3),
            "short_requests": [truncate_event(e) for e in short_requests],
        }
        times = [float(item) for item in args.trajectory.split(",")] if args.trajectory else []
        trajectory = []
        for offset in times:
            target = close_started + offset
            wait = target - time.time()
            if wait > 0:
                time.sleep(wait)
            started = time.time()
            repeats = 3 if offset == max(times) else 1
            include_holders = offset == max(times)
            snapshot = sample_tree(proc.pid, before_webkit, repeats=repeats, include_holders=include_holders)
            trajectory.append({
                "offset_sec": offset,
                "actual_elapsed_sec": round(time.time() - close_started, 2),
                "sample_seconds": round(time.time() - started, 2),
                "repeats": repeats,
                "snapshot": snapshot,
            })
        result["phases"]["close"]["trajectory"] = trajectory
        result["phases"]["close"]["final_snapshot"] = trajectory[-1]["snapshot"] if trajectory else None
        result["finished_at"] = now_iso()
        result["duration_sec"] = round(time.time() - info["started_epoch"], 2)
        result["process_tree_at_end"] = [
            {"pid": item["pid"], "role": item["role"], "command": item["command"]}
            for item in discover_tree(proc.pid, before_webkit)
        ]
        result["all_new_webkit_pids"] = sorted(set(current_webkit_pids().keys()) - before_webkit)
        result["phase_times"] = phase_times
    finally:
        terminate_app(proc, proc.pid, before_webkit, info)
        stop_caffeinate(caffeinate_proc)
        if args.keep_temp:
            result["kept_root"] = str(root)
        else:
            shutil.rmtree(root, ignore_errors=True)
    return result


def summarize(samples: list[dict], fresh: dict | None, template: dict) -> dict:
    def phase_total(sample: dict, phase: str) -> float | None:
        return sample["phases"][phase]["snapshot"]["total_mib"] if phase in sample["phases"] else None

    def closed_total(sample: dict) -> float | None:
        final = sample["phases"].get("close", {}).get("final_snapshot")
        return final["total_mib"] if final else None

    summary = {
        "fresh_loaded_median_mib": None,
        "published_fresh_reference_mib": PUBLISHED_FRESH_MIB,
        "samples": len(samples),
        "B_open_mib": [],
        "B_scroll_mib": [],
        "B_closed_final_mib": [],
        "phase_by_role_medians": {},
    }
    if fresh:
        summary["fresh_loaded_median_mib"] = fresh["snapshot"]["total_mib"]
    for sample in samples:
        summary["B_open_mib"].append(phase_total(sample, "open"))
        summary["B_scroll_mib"].append(phase_total(sample, "scroll"))
        summary["B_closed_final_mib"].append(closed_total(sample))
    for phase in ("open", "scroll"):
        role_values: dict[str, list[float]] = {}
        for sample in samples:
            by_role = sample["phases"][phase]["snapshot"]["by_role_mib"]
            for role, value in by_role.items():
                role_values.setdefault(role, []).append(value)
        summary["phase_by_role_medians"][phase] = {
            role: round(statistics.median(values), 3) for role, values in role_values.items()
        }
    if fresh:
        summary["phase_by_role_medians"]["fresh"] = {
            role: value for role, value in fresh["snapshot"]["by_role_mib"].items()
        }
    summary["fixture"] = template["fixture"]
    summary["template_import_seconds"] = template["import_seconds"]
    summary["template_counts"] = template.get("counts_after_stop", template.get("counts"))
    return summary


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--samples", type=int, default=2, help="controlled long-session samples to run (default 2)")
    parser.add_argument("--messages", type=int, default=10000, help="messages in the controlled long session (default 10000)")
    parser.add_argument("--short-messages", type=int, default=4, help="messages in the short comparison session")
    parser.add_argument("--scroll-pages", type=int, default=30, help="older folded history pages to request while scrolling up")
    parser.add_argument("--trajectory", default="0,10,30,60,120,180,240,300", help="close-phase sample offsets in seconds")
    parser.add_argument("--settle-seconds", type=float, default=300.0, help="kept for CLI symmetry; trajectory controls close wait")
    parser.add_argument("--max-scroll-batches", type=int, default=400)
    parser.add_argument("--import-timeout", type=float, default=420.0)
    parser.add_argument("--futureos-bin", default=None)
    parser.add_argument("--vite-bin", default=None)
    parser.add_argument("--vite-port", type=int, default=5173)
    parser.add_argument("--json-out", default=None)
    parser.add_argument("--keep-temp", action="store_true")
    parser.add_argument("--skip-fresh", action="store_true", help="development shortcut; final report should include fresh baseline")
    args = parser.parse_args()

    paths = resolve_paths(args)
    work_dir = pathlib.Path(tempfile.mkdtemp(prefix="tenx-long-memory-"))
    helper_bin = compile_helper(work_dir)
    before_user_webkit = set(current_webkit_pids().keys())
    result = {
        "meta": {
            "started_at": now_iso(),
            "script": str(pathlib.Path(__file__).resolve()),
            "work_dir": str(work_dir),
            "futureos_bin": str(paths["futureos_bin"]),
            "futureos_sha256": subprocess.run(["shasum", "-a", "256", str(paths["futureos_bin"])], capture_output=True, text=True, check=False).stdout.split()[0],
            "platform": subprocess.run(["uname", "-a"], capture_output=True, text=True, check=False).stdout.strip(),
            "worktree": str(paths["worktree_root"]),
            "published_fresh_reference_mib": PUBLISHED_FRESH_MIB,
        },
        "fresh": None,
        "template": None,
        "samples": [],
        "cleanup": {},
    }
    vite = None
    template = None
    try:
        vite = start_vite(args, paths, work_dir)
        result["meta"]["vite"] = {"port": vite["port"], "started_by_script": vite["started"], "reused": vite["reused"], "log": vite["log"]}
        if not args.skip_fresh:
            fresh, fresh_root = measure_fresh(args, helper_bin, paths, work_dir)
            result["fresh"] = fresh
            if args.keep_temp:
                fresh["kept_root"] = str(fresh_root)
            else:
                shutil.rmtree(fresh_root, ignore_errors=True)
        template = seed_template(args, helper_bin, paths, work_dir)
        result["template"] = template
        for index in range(args.samples):
            print(f"[measure] sample {index + 1}/{args.samples} ...", flush=True)
            sample = run_sample(args, helper_bin, paths, template, work_dir, index)
            result["samples"].append(sample)
            print(f"[measure] sample {index + 1}: open={sample['phases']['open']['snapshot']['total_mib']} MiB, "
                  f"scroll={sample['phases']['scroll']['snapshot']['total_mib']} MiB, "
                  f"closed={sample['phases']['close']['final_snapshot']['total_mib']} MiB", flush=True)
        result["summary"] = summarize(result["samples"], result["fresh"], template)
        result["finished_at"] = now_iso()
        result["status"] = "ok"
    except Exception as exc:
        result["status"] = "failed"
        result["error"] = f"{type(exc).__name__}: {exc}"
        result["finished_at"] = now_iso()
        raise
    finally:
        if template and not args.keep_temp:
            shutil.rmtree(pathlib.Path(template["root"]), ignore_errors=True)
        if vite:
            stop_vite(vite)
        if not args.keep_temp:
            shutil.rmtree(work_dir, ignore_errors=True)
        remaining_webkit = sorted(set(current_webkit_pids().keys()) - before_user_webkit)
        result["cleanup"] = {
            "work_dir_removed": not args.keep_temp and not work_dir.exists(),
            "template_removed": template is None or args.keep_temp or not pathlib.Path(template["root"]).exists(),
            "vite_started_by_script": bool(vite and vite["started"]),
            "vite_reused": bool(vite and vite["reused"]),
            "new_webkit_pids_remaining": remaining_webkit,
            "user_webkit_pids_untouched": sorted(before_user_webkit),
        }
        if args.json_out:
            out_path = pathlib.Path(args.json_out)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(json.dumps(result, ensure_ascii=False, indent=2))
    summary = result.get("summary", {})
    print(json.dumps({
        "status": result.get("status"),
        "fresh_loaded_mib": summary.get("fresh_loaded_median_mib"),
        "B_open_mib": summary.get("B_open_mib"),
        "B_scroll_mib": summary.get("B_scroll_mib"),
        "B_closed_final_mib": summary.get("B_closed_final_mib"),
        "phase_by_role_medians": summary.get("phase_by_role_medians"),
        "cleanup": result.get("cleanup"),
    }, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
