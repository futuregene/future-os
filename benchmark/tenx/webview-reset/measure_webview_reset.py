#!/usr/bin/env python3
"""WebView reload / WebContent-replacement memory experiment (10k fixture, real desktop).

Runs the real `target/debug/futureos` desktop in an isolated HOME/FUTURE_HOME
with the controlled 10k-message fixture, opens `Long Session`, scrolls up 30
older pages, switches to `Short Session`, and then measures the process-tree
footprint trajectory across three lifecycle interventions:

  baseline          keep the WebView as-is after switching to Short Session
  reload            real `location.reload()` in the running WebView (same
                    WebContent process, same app main process, same GPU process)
  webcontent_replace
                    SIGKILL the app's WebContent PID and invoke the app's own
                    native "Restart Webview" menu item (Tauri `window.reload()`),
                    so WebKit spawns a replacement WebContent process while the
                    app main process and (normally) the GPU process stay alive
  app_relaunch      terminate the whole isolated process tree and relaunch the
                    same binary on the same FUTURE_HOME (fresh main + WebContent
                    + GPU; last-opened thread Short Session restored from DB)

Each intervention gets its own 0..300 s trajectory of whole-tree physical
footprint (main, watchdog, GPU, Networking, WebContent) from `vmmap -summary`,
with `vmmap` holder profiles (WebKit Malloc / graphics / JS JIT) on the final
sample of each trajectory. A Vite probe reports page identity, active thread,
DOM rows, caches and workers so recovery/operability can be verified.

Only measurement tools live under benchmark/tenx/webview-reset/; no product
source is modified. Reuses benchmark/tenx/long-memory/measure_long_memory.py
verbatim for fixture creation, isolated launch, tree discovery and sampling.
"""
from __future__ import annotations

import argparse
import collections
import importlib.util
import json
import os
import pathlib
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent
LONG_MEMORY_SCRIPT = SCRIPT_DIR.parent / "long-memory" / "measure_long_memory.py"
PROBE_VITE_CONFIG = SCRIPT_DIR / "probe.vite.config.ts"
MENU_HELPER_SWIFT = SCRIPT_DIR / "restart_webview.swift"

PUBLISHED_FRESH_REFERENCE_MIB = 1042.6  # m2 fresh-loaded (tree) in long-memory/README.md
PUBLISHED_OPEN_REFERENCE_MIB = 533.125  # m2 open median
PUBLISHED_SCROLL_REFERENCE_MIB = 1663.025
PUBLISHED_CLOSE_REFERENCE_MIB = 1845.625  # m2 close 300 s median (native wheel)
R1_OPEN_MIB = 503.101
R1_SCROLL_MIB = 970.401
R1_CLOSE_MIB = 1066.701  # lifecycle r1 close 300 s (in-page rAF wheel)


def load_long_memory():
    spec = importlib.util.spec_from_file_location("tenx_long_memory_for_reset", LONG_MEMORY_SCRIPT)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


class ProbeCollector:
    def __init__(self) -> None:
        self.samples: list[dict] = []
        self.lock = threading.Lock()
        self.commands: collections.deque[dict] = collections.deque()
        self.command_results: dict[int, dict] = {}
        self.command_cond = threading.Condition()
        self.next_command_id = 1
        self.debug_ticks = 0
        collector = self

        class Handler(BaseHTTPRequestHandler):
            def _cors(self) -> None:
                self.send_header("Access-Control-Allow-Origin", "*")
                self.send_header("Access-Control-Allow-Headers", "*")
                self.send_header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")

            def do_OPTIONS(self) -> None:
                self.send_response(204)
                self._cors()
                self.end_headers()

            def do_GET(self) -> None:
                if self.path.split("?")[0] == "/next":
                    with collector.command_cond:
                        command = collector.commands.popleft() if collector.commands else None
                    if command is None:
                        self.send_response(204)
                        self._cors()
                        self.end_headers()
                        return
                    body = json.dumps(command).encode("utf-8")
                    self.send_response(200)
                    self._cors()
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                self.send_response(404)
                self._cors()
                self.end_headers()

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0") or 0)
                body = self.rfile.read(length) if length > 0 else b""
                path = self.path.split("?")[0]
                try:
                    payload = json.loads(body.decode("utf-8", errors="replace"))
                except json.JSONDecodeError:
                    payload = None
                if path == "/cmd-result" and isinstance(payload, dict) and "id" in payload:
                    with collector.command_cond:
                        collector.command_results[int(payload["id"])] = payload.get("result")
                        collector.command_cond.notify_all()
                elif isinstance(payload, dict):
                    with collector.lock:
                        collector.samples.append(payload)
                    if os.environ.get("TENX_PROBE_DEBUG") == "1" and "t" in payload:
                        collector.debug_ticks += 1
                        if collector.debug_ticks % 8 == 0:
                            scroll = payload.get("scroll") or {}
                            print(
                                f"[probe] t={payload.get('t'):.1f} page={str(payload.get('pageLoadId'))[:12]} "
                                f"nav={payload.get('navType')} rc={payload.get('reloadCounter')} "
                                f"dom={payload.get('domNodes')} rows={payload.get('messageRows')} "
                                f"active={payload.get('activeLabel')!r} short={payload.get('hasShortMessageMarker')} "
                                f"cache={(payload.get('threadCache') or {}).get('bytes')} "
                                f"parse={(payload.get('parseCache') or {}).get('bytes')} top={scroll.get('scrollTop')}",
                                flush=True,
                            )
                self.send_response(204)
                self._cors()
                self.end_headers()

            def log_message(self, format, *args) -> None:  # noqa: A002
                return

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}/probe"

    def command(self, cmd: dict, timeout: float = 30.0):
        with self.command_cond:
            command_id = self.next_command_id
            self.next_command_id += 1
            self.commands.append({"id": command_id, "cmd": cmd})
            self.command_cond.notify_all()
            if os.environ.get("TENX_PROBE_DEBUG") == "1":
                print(f"[cmd] queued id={command_id} type={cmd.get('type')} t={time.time():.1f}", flush=True)
            deadline = time.time() + timeout
            while command_id not in self.command_results:
                remaining = deadline - time.time()
                if remaining <= 0:
                    if os.environ.get("TENX_PROBE_DEBUG") == "1":
                        print(f"[cmd] TIMEOUT id={command_id} type={cmd.get('type')} t={time.time():.1f}", flush=True)
                    raise TimeoutError(f"probe command timed out: {cmd}")
                self.command_cond.wait(remaining)
            if os.environ.get("TENX_PROBE_DEBUG") == "1":
                print(f"[cmd] done id={command_id} type={cmd.get('type')} t={time.time():.1f}", flush=True)
            return self.command_results.pop(command_id)

    def start(self) -> None:
        self.thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def snapshot(self) -> list[dict]:
        with self.lock:
            return list(self.samples)

    def cancel_pending_commands(self) -> int:
        with self.command_cond:
            count = len(self.commands)
            self.commands.clear()
            return count

    def latest(self) -> dict | None:
        with self.lock:
            for sample in reversed(self.samples):
                if "t" in sample:
                    return sample
        return None

    def page_ids(self) -> set[str]:
        with self.lock:
            return {str(s["pageLoadId"]) for s in self.samples if s.get("pageLoadId")}

    def wait_new_page(self, exclude_ids: set[str], predicate, timeout: float, description: str):
        deadline = time.time() + timeout
        while time.time() < deadline:
            with self.lock:
                for sample in reversed(self.samples):
                    if "t" not in sample:
                        continue
                    page_id = sample.get("pageLoadId")
                    if not page_id or str(page_id) in exclude_ids:
                        continue
                    try:
                        if predicate(sample):
                            return sample
                    except Exception:
                        pass
            time.sleep(0.2)
        return None


def install_probe_driver(lm, collector: ProbeCollector) -> None:
    """Drive press/wheel through the in-page probe (same approach as lifecycle r1)."""
    original_helper = lm.helper

    def helper(helper_bin, command: str, *args, check: bool = True):
        if command == "press" and args:
            pid = int(args[0])
            title = str(args[1]) if len(args) > 1 else ""
            try:
                original_helper(helper_bin, "activate", pid, check=False)
            except Exception:
                pass
            result = None
            try:
                result = collector.command({"type": "clickText", "title": title}, timeout=6)
            except TimeoutError:
                collector.cancel_pending_commands()
            if result and result.get("ok"):
                return subprocess.CompletedProcess(args, 0, f"pressed: {title} error=0 via=probe", "")
            # Hidden WKWebView suspends its JS loop after a few idle seconds on a
            # locked display; fall back to a real AXPress on the sidebar button.
            ax = original_helper(helper_bin, "press", pid, title, check=False)
            if ax.returncode == 0:
                return subprocess.CompletedProcess(args, 0, (ax.stdout or "").strip() + " via=ax_helper", "")
            completed = subprocess.CompletedProcess(args, 2 if check else ax.returncode,
                                                    f"not found: {title} probe={result} ax={ax.stdout} {ax.stderr}", "")
            if check:
                raise RuntimeError(f"press {title} failed via probe and AX: probe={result} ax={ax.stdout} {ax.stderr}")
            return completed
        if command == "activate":
            pid = int(args[0]) if args else 0
            return subprocess.CompletedProcess(args, 0, json.dumps({"active": True, "frontmost": pid}), "")
        if command == "wheel":
            pid = int(args[0])
            count = int(args[1])
            delta = int(args[2])
            try:
                original_helper(helper_bin, "activate", pid, check=False)
            except Exception:
                pass
            try:
                result = collector.command({"type": "scrollUp", "count": count, "delta": delta}, timeout=8)
            except TimeoutError as exc:
                collector.cancel_pending_commands()
                result = {"ok": False, "error": "scrollUp command timed out (page likely reloaded or JS suspended)", "exception": repr(exc)}
            if not (result and result.get("ok")):
                # Fall back to the native CGEvent wheel (may work only while the
                # app window is reachable by WindowServer).
                native = original_helper(helper_bin, "wheel", pid, count, delta, check=False)
                return native
            ok = bool(result and result.get("ok"))
            payload = {"active": True, "frontmost": pid, "count": count, "delta": delta, "result": result, "rc": 0 if ok else 4}
            return subprocess.CompletedProcess(args, 0 if ok else 4, json.dumps(payload), "")
        return original_helper(helper_bin, command, *args, check=check)

    def wait_ui_text(helper_bin, pid: int, needles: list[str], timeout: float = 25) -> str | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            for needle in needles:
                try:
                    if collector.command({"type": "hasText", "needle": needle}, timeout=5):
                        return needle
                except TimeoutError:
                    pass
            time.sleep(0.5)
        return None

    lm.helper = helper
    lm.wait_ui_text = wait_ui_text
    lm._tenx_original_helper = original_helper


def start_probe_vite(lm, paths: dict, work_dir: pathlib.Path, collector: ProbeCollector, port: int) -> dict:
    command = [
        str(paths["node"]), str(paths["vite_bin"]), "--config", str(PROBE_VITE_CONFIG),
        "--host", "127.0.0.1", "--port", str(port), "--strictPort",
    ]
    log_path = work_dir / "vite-probe.log"
    log_handle = log_path.open("w")
    env = {**os.environ, "BROWSER": "none", "TENX_PROBE_URL": collector.url}
    proc = subprocess.Popen(
        command, cwd=str(paths["desktop_dir"]), env=env,
        stdout=log_handle, stderr=subprocess.STDOUT, start_new_session=True,
    )

    def ready():
        if proc.poll() is not None:
            raise RuntimeError(f"probe vite exited rc={proc.returncode}: {log_path.read_text(errors='replace')[-1500:]}")
        try:
            with lm.urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=2) as response:
                return response.status == 200
        except Exception:
            return False

    lm.wait_until(ready, timeout=60, interval=0.5, description="probe Vite dev server")
    return {"port": port, "started": True, "proc": proc, "log_handle": log_handle, "log": str(log_path)}


def compile_menu_helper(work_dir: pathlib.Path) -> pathlib.Path:
    binary = work_dir / "restart_webview"
    result = subprocess.run(
        ["swiftc", "-O", str(MENU_HELPER_SWIFT), "-o", str(binary)],
        capture_output=True, text=True, timeout=90, check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(f"swiftc restart_webview failed:\n{result.stdout}\n{result.stderr}")
    return binary


def run_trajectory(lm, pid: int, before_webkit: set[int], times: list[float], t0: float,
                   label: str, collector: ProbeCollector | None = None,
                   final_repeats: int = 3, final_holders: bool = True) -> list[dict]:
    trajectory = []
    last_offset = max(times) if times else None
    for offset in times:
        target = t0 + offset
        wait = target - time.time()
        if wait > 0:
            time.sleep(wait)
        started = time.time()
        is_last = offset == last_offset
        snapshot = lm.sample_tree(
            pid, before_webkit,
            repeats=final_repeats if is_last else 1,
            include_holders=final_holders and is_last,
        )
        probe_live = None
        probe_error = None
        if collector is not None:
            try:
                probe_live = summarize_page(collector.command({"type": "snapshot"}, timeout=5))
            except Exception as exc:
                probe_error = repr(exc)
        trajectory.append({
            "offset_sec": offset,
            "actual_elapsed_sec": round(time.time() - t0, 2),
            "sample_seconds": round(time.time() - started, 2),
            "label": f"{label}_{offset}s",
            "snapshot": snapshot,
            "probe_live": probe_live,
            "probe_live_error": probe_error,
        })
    return trajectory


def live_probe_snapshot(collector: ProbeCollector, timeout: float = 5.0):
    try:
        sample = collector.latest()
        reply = collector.command({"type": "snapshot"}, timeout=timeout)
        out = summarize_page(reply) if isinstance(reply, dict) else summarize_page(sample)
        if out is not None:
            out["via"] = "probe_snapshot_command"
        return out
    except Exception as exc:
        sample = summarize_page(collector.latest())
        if sample is not None:
            sample["via"] = "latest_beacon"
            sample["command_error"] = repr(exc)
        return sample


def wait_page_stable(collector: ProbeCollector, rows_min: int, timeout: float, stable_sec: float = 3.0):
    deadline = time.time() + timeout
    current_id = None
    since = time.time()
    last = None
    while time.time() < deadline:
        sample = collector.latest()
        if sample is not None:
            last = sample
            if (int(sample.get("messageRows") or 0) >= rows_min
                    and sample.get("hasLongSessionButton") and sample.get("hasShortSessionButton")
                    and sample.get("scroll") is not None):
                page_id = sample.get("pageLoadId")
                if page_id != current_id:
                    current_id = page_id
                    since = time.time()
                elif time.time() - since >= stable_sec:
                    return sample
        time.sleep(0.25)
    return last


def short_page_ready(sample: dict) -> bool:
    return bool(
        int(sample.get("messageRows") or 0) == 4
        and sample.get("hasShortSessionButton")
        and sample.get("hasLongSessionButton")
        and sample.get("hasShortQuestion1")
        and int(sample.get("domNodes") or 0) > 50
        and float(sample.get("rafTicks") or 0) > 0
    )


def webcontent_pids(lm, main_pid: int, before_webkit: set[int]) -> list[int]:
    return [
        int(item["pid"]) for item in lm.discover_tree(main_pid, before_webkit)
        if item["role"] == "webkit_webcontent"
    ]


def summarize_page(sample: dict | None) -> dict | None:
    if not sample:
        return None
    keys = (
        "t", "pageLoadId", "probeBootEpoch", "navigationStartEpoch", "navType", "reloadCounter",
        "activeLabel", "hasShortSessionButton", "hasLongSessionButton", "hasShortQuestion1",
        "hasShortMessageMarker", "messageRows", "domNodes", "virtualGroups", "virtualized",
        "workersLive", "rafTicks", "threadCache", "parseCache", "localProcessCache", "scroll",
    )
    return {key: sample.get(key) for key in keys if key in sample}


def nearest_probe(samples: list[dict], epoch: float | None) -> dict | None:
    if epoch is None or not samples:
        return None
    timed = [s for s in samples if "t" in s]
    if not timed:
        return None
    best = min(timed, key=lambda sample: abs(float(sample.get("t", 0)) - epoch))
    return {"delta_sec": round(abs(float(best.get("t", 0)) - epoch), 3), "sample": summarize_page(best)}


def summarize_pages(samples: list[dict]) -> list[dict]:
    pages: dict[str, dict] = {}
    for sample in samples:
        if "t" not in sample or not sample.get("pageLoadId"):
            continue
        page_id = str(sample["pageLoadId"])
        entry = pages.setdefault(page_id, {
            "pageLoadId": page_id,
            "first_t": sample.get("t"),
            "last_t": sample.get("t"),
            "samples": 0,
            "navType": sample.get("navType"),
            "reloadCounter": sample.get("reloadCounter"),
            "probeBootEpoch": sample.get("probeBootEpoch"),
            "navigationStartEpoch": sample.get("navigationStartEpoch"),
            "max_messageRows": sample.get("messageRows"),
            "activeLabels": [],
            "max_threadCacheBytes": 0,
            "max_parseCacheBytes": 0,
        })
        entry["last_t"] = sample.get("t")
        entry["samples"] += 1
        entry["max_messageRows"] = max(int(entry["max_messageRows"] or 0), int(sample.get("messageRows") or 0))
        active = sample.get("activeLabel")
        if active and active not in entry["activeLabels"]:
            entry["activeLabels"].append(active)
        entry["max_threadCacheBytes"] = max(
            entry["max_threadCacheBytes"], int((sample.get("threadCache") or {}).get("bytes") or 0)
        )
        entry["max_parseCacheBytes"] = max(
            entry["max_parseCacheBytes"], int((sample.get("parseCache") or {}).get("bytes") or 0)
        )
    return sorted(pages.values(), key=lambda item: item["first_t"] or 0)


def build_probe_summary(samples: list[dict], phases: dict) -> dict:
    phase_points: dict[str, dict] = {}
    for phase_name, phase in phases.items():
        entries = {}
        for key, value in phase.items():
            if key.endswith("_epoch") and isinstance(value, (int, float)):
                entries[key] = nearest_probe(samples, value)
        for trajectory_name in ("trajectory",):
            if trajectory_name in phase:
                entries[trajectory_name] = [
                    {
                        "offset_sec": item.get("offset_sec"),
                        "actual_elapsed_sec": item.get("actual_elapsed_sec"),
                        "probe": nearest_probe(samples, item.get("snapshot", {}).get("epoch")),
                    }
                    for item in phase[trajectory_name]
                ]
        phase_points[phase_name] = entries
    return {
        "collector_samples": len(samples),
        "probe_errors": sum(1 for s in samples if s.get("probeError")),
        "probe_rejections": sum(1 for s in samples if s.get("probeRejection")),
        "pages": summarize_pages(samples),
        "phase_points": phase_points,
    }


class Experiment:
    def __init__(self, args, lm, paths: dict, work_dir: pathlib.Path, helper_bin: pathlib.Path,
                 menu_bin: pathlib.Path, collector: ProbeCollector, before_webkit: set[int]):
        self.args = args
        self.lm = lm
        self.paths = paths
        self.work_dir = work_dir
        self.helper_bin = helper_bin
        self.menu_bin = menu_bin
        self.collector = collector
        self.before_webkit = before_webkit
        self.proc = None
        self.info = None
        self.tail = None
        self.root = None

    def launch(self, root: pathlib.Path, log_name: str):
        port = self.lm.free_port()
        proc, info = self.lm.launch_app(root, self.paths["futureos_bin"], port, self.work_dir / log_name)
        return proc, info, port

    def click_via_probe_or_ax(self, title: str, timeout: float = 12.0) -> dict:
        """Probe click when the hidden page still polls; AXPress fallback otherwise."""
        probe_error = None
        try:
            result = self.collector.command({"type": "clickText", "title": title}, timeout=timeout)
            if result and result.get("ok"):
                return {"ok": True, "via": "probe", "result": result}
            probe_error = f"probe returned {result}"
        except Exception as exc:
            probe_error = repr(exc)
            self.collector.cancel_pending_commands()
        original = getattr(self.lm, "_tenx_original_helper", None)
        if original is None:
            return {"ok": False, "via": "none", "probe_error": probe_error}
        try:
            ax = original(self.helper_bin, "press", self.proc.pid, title, check=False)
            return {
                "ok": ax.returncode == 0,
                "via": "ax_helper_fallback",
                "rc": ax.returncode,
                "stdout": (ax.stdout or "").strip()[:300],
                "stderr": (ax.stderr or "").strip()[:300],
                "probe_error": probe_error,
            }
        except Exception as exc:
            return {"ok": False, "via": "ax_helper_fallback", "probe_error": probe_error, "ax_error": repr(exc)}

    def run(self, template: dict) -> dict:
        lm = self.lm
        args = self.args
        root = self.work_dir / "sample-1"
        lm.copy_template(pathlib.Path(template["root"]), root)
        self.root = root
        long_id = template["long_thread"]["id"]
        short_id = template["short_thread"]["id"]
        caffeinate_proc = lm.start_caffeinate(2400)
        result = {
            "root": str(root),
            "long_thread_id": long_id,
            "short_thread_id": short_id,
            "process_tree_before_webkit": sorted(self.before_webkit),
            "phases": {},
        }
        try:
            self.proc, self.info, port = self.launch(root, "sample-initial.out")
            self.tail = lm.TailReader(root / "future/app/logs")
            result["initial_port"] = port
            lm.wait_ready(self.tail, self.proc, self.info["log_path"], timeout=60)
            result["window"] = lm.wait_window(self.helper_bin, self.proc.pid, timeout=40)
            marker = lm.wait_ui_text(self.helper_bin, self.proc.pid, ["Long Session", "Short Session"], timeout=40)
            if marker is None:
                raise RuntimeError("desktop UI did not expose fixture conversations through the probe")
            result["ui_marker"] = marker
            result["initial_probe"] = summarize_page(self.collector.latest())
            # Vite dev may still be pre-bundling lazily imported chat modules on a
            # cold cache; wait until the initial document id has been stable so
            # the first click does not race a dev-server full reload.
            initial_stable = wait_page_stable(self.collector, rows_min=0, timeout=20, stable_sec=2.0)
            result["initial_stable_page"] = summarize_page(initial_stable)

            # ---------- open Long Session ----------
            open_pressed = time.time()
            lm.helper(self.helper_bin, "press", self.proc.pid, "Long Session")
            lm.wait_history_ready(self.tail, self.proc, long_id, timeout=30)
            lm.wait_history_quiet(self.tail, self.proc, long_id, quiet_seconds=3.0, timeout=30)
            time.sleep(5.0)
            open_stable = wait_page_stable(self.collector, rows_min=4, timeout=30, stable_sec=3.0)
            if open_stable is not None:
                lm.wait_history_quiet(self.tail, self.proc, long_id, quiet_seconds=1.5, timeout=10)
            initial_requests = lm.request_events(self.tail.events, long_id)
            open_snapshot = lm.sample_tree(self.proc.pid, self.before_webkit, repeats=3, include_holders=True)
            result["phases"]["open"] = {
                "open_pressed_epoch": round(open_pressed, 3),
                "stable_page": summarize_page(open_stable),
                "request_count": len(initial_requests),
                "history_events": [lm.truncate_event(e) for e in lm.history_events(self.tail.events, long_id)],
                "snapshot": open_snapshot,
                "epoch": round(time.time(), 3),
            }
            print(f"[reset] open: total={open_snapshot['total_mib']} MiB roles={open_snapshot['by_role_mib']}", flush=True)

            # ---------- scroll up 30 older pages (in-page driver) ----------
            initial_older = lm.older_page_events(self.tail.events, long_id)
            target_older = len(initial_older) + args.scroll_pages
            scroll_started = time.time()
            batches = 0
            scroll_errors = []
            while len(lm.older_page_events(self.tail.events, long_id)) < target_older and batches < args.max_scroll_batches:
                batches += 1
                wheel = lm.helper_json(self.helper_bin, "wheel", self.proc.pid, 20, 600, check=False)
                wheel_result = wheel.get("result") if isinstance(wheel.get("result"), dict) else None
                wheel_ok = wheel_result.get("ok", True) if wheel_result is not None else (wheel.get("rc") in (None, 0))
                if wheel.get("rc") not in (None, 0) or wheel_ok is False:
                    scroll_errors.append({"batch": batches, "wheel": wheel})
                    # A Vite dev full reload or suspended hidden-page JS can drop
                    # the in-page command; wait for the next stable page and retry.
                    wait_page_stable(self.collector, rows_min=4, timeout=15, stable_sec=1.0)
                    time.sleep(0.5)
                    continue
                before_count = len(lm.older_page_events(self.tail.events, long_id))
                deadline = time.time() + 3.0
                while time.time() < deadline:
                    self.tail.poll()
                    if len(lm.older_page_events(self.tail.events, long_id)) > before_count:
                        break
                    time.sleep(0.15)
                time.sleep(0.35)
            final_requests = lm.request_events(self.tail.events, long_id)
            final_older = lm.older_page_events(self.tail.events, long_id)
            scroll_elapsed = time.time() - scroll_started
            time.sleep(3.0)
            scroll_snapshot = lm.sample_tree(self.proc.pid, self.before_webkit, repeats=3, include_holders=True)
            result["phases"]["scroll"] = {
                "scroll_elapsed_sec": round(scroll_elapsed, 2),
                "batches": batches,
                "target_new_pages": args.scroll_pages,
                "achieved_new_pages": len(final_older) - len(initial_older),
                "request_count_before": len(initial_requests),
                "request_count_after": len(final_requests),
                "older_page_count_before": len(initial_older),
                "older_page_count_after": len(final_older),
                "scroll_errors": scroll_errors,
                "snapshot": scroll_snapshot,
                "epoch": round(time.time(), 3),
            }
            print(f"[reset] scroll: pages={result['phases']['scroll']['achieved_new_pages']} batches={batches} "
                  f"elapsed={scroll_elapsed:.1f}s total={scroll_snapshot['total_mib']} MiB roles={scroll_snapshot['by_role_mib']}",
                  flush=True)
            if result["phases"]["scroll"]["achieved_new_pages"] <= 0 and not args.allow_zero_scroll:
                raise RuntimeError(f"scroll phase achieved no older pages: {result['phases']['scroll']}")

            # ---------- baseline: switch to Short Session, keep WebView ----------
            close_pressed = time.time()
            lm.helper(self.helper_bin, "press", self.proc.pid, "Short Session")
            short_requests = lm.wait_history_ready(self.tail, self.proc, short_id, timeout=20)
            lm.wait_history_quiet(self.tail, self.proc, short_id, quiet_seconds=1.0, timeout=10)
            time.sleep(1.0)
            close_started = time.time()
            baseline_probe = live_probe_snapshot(self.collector)
            baseline_traj = run_trajectory(
                lm, self.proc.pid, self.before_webkit,
                [float(x) for x in args.baseline_trajectory.split(",") if x.strip()],
                close_started, "baseline", collector=self.collector,
            )
            wc_before_reload = webcontent_pids(lm, self.proc.pid, self.before_webkit)
            gpu_before_reload = [
                int(p["pid"]) for p in lm.discover_tree(self.proc.pid, self.before_webkit) if p["role"] == "webkit_gpu"
            ]
            result["phases"]["close_baseline"] = {
                "close_pressed_epoch": round(close_pressed, 3),
                "close_started_epoch": round(close_started, 3),
                "short_requests": [lm.truncate_event(e) for e in short_requests],
                "probe": baseline_probe,
                "webcontent_pids": wc_before_reload,
                "gpu_pids": gpu_before_reload,
                "trajectory": baseline_traj,
                "final_snapshot": baseline_traj[-1]["snapshot"] if baseline_traj else None,
            }
            print(f"[reset] baseline {baseline_traj[-1]['offset_sec']}s: total={baseline_traj[-1]['snapshot']['total_mib']} "
                  f"MiB roles={baseline_traj[-1]['snapshot']['by_role_mib']}", flush=True)

            # ---------- mechanism A: real location.reload() in same WebContent ----------
            pre_reload_pages = self.collector.page_ids()
            reload_command_epoch = time.time()
            reload_method = "probe_location_reload"
            try:
                reload_reply = self.collector.command({"type": "reload"}, timeout=args.reload_command_timeout)
                reload_issued_epoch = time.time()
                reload_sample = self.collector.wait_new_page(
                    pre_reload_pages, short_page_ready, timeout=args.reload_timeout, description="reload page ready",
                )
            except TimeoutError as exc:
                # Hidden WKWebView timers can throttle the probe after minutes of
                # idle; check whether the reload happened anyway, else use the
                # app's own native Restart Webview action (same page reload path).
                self.collector.cancel_pending_commands()
                already = self.collector.wait_new_page(pre_reload_pages, lambda s: True, timeout=1.5, description="reload arrived")
                if already is not None:
                    reload_method = "probe_location_reload_result_lost"
                    reload_reply = {"ok": True, "result_lost": repr(exc)}
                    reload_issued_epoch = time.time()
                    reload_sample = self.collector.wait_new_page(
                        pre_reload_pages, short_page_ready, timeout=args.reload_timeout, description="reload page ready",
                    )
                else:
                    reload_method = "native_menu_reload_fallback"
                    menu = subprocess.run(
                        [str(self.menu_bin), str(self.proc.pid), "Restart Webview"],
                        capture_output=True, text=True, timeout=40, check=False,
                    )
                    reload_reply = {
                        "ok": menu.returncode == 0,
                        "via": "restart_webview_menu",
                        "rc": menu.returncode,
                        "output": ((menu.stdout or "").strip() + " " + (menu.stderr or "").strip()).strip()[:400],
                        "probe_timeout": repr(exc),
                    }
                    reload_issued_epoch = time.time()
                    if menu.returncode != 0:
                        raise RuntimeError(f"probe reload timed out and native Restart Webview failed: {reload_reply}")
                    reload_sample = self.collector.wait_new_page(
                        pre_reload_pages, short_page_ready, timeout=args.reload_timeout, description="reload page ready",
                    )
            reload_ready_epoch = time.time()
            if reload_sample is None:
                raise RuntimeError("probe did not report a ready Short Session page after location.reload()")
            # Give the restored page a short settle so offset-0 is the restored UI, not a first-paint transient.
            time.sleep(1.0)
            reload_settled_epoch = time.time()
            reload_wc_pids = webcontent_pids(lm, self.proc.pid, self.before_webkit)
            early_click_after_reload = self.click_via_probe_or_ax("Short Session", timeout=8)
            reload_traj = run_trajectory(
                lm, self.proc.pid, self.before_webkit,
                [float(x) for x in args.reload_trajectory.split(",") if x.strip()],
                reload_settled_epoch, "post_reload", collector=self.collector,
            )
            click_short_after_reload = self.click_via_probe_or_ax("Short Session", timeout=10)
            time.sleep(1.0)
            after_reload_click_sample = summarize_page(self.collector.latest())
            result["phases"]["reload"] = {
                "mechanism": "page reload in place — same WebContent PID, same main/GPU process; JS context & DOM recreated",
                "method": reload_method,
                "command_epoch": round(reload_command_epoch, 3),
                "issued_epoch": round(reload_issued_epoch, 3),
                "reply": reload_reply,
                "ready_epoch": round(reload_ready_epoch, 3),
                "settled_epoch": round(reload_settled_epoch, 3),
                "ready_elapsed_sec": round(reload_ready_epoch - reload_issued_epoch, 2),
                "page": summarize_page(reload_sample),
                "webcontent_pids_before": wc_before_reload,
                "webcontent_pids_after": reload_wc_pids,
                "gpu_pids_before": gpu_before_reload,
                "trajectory": reload_traj,
                "final_snapshot": reload_traj[-1]["snapshot"] if reload_traj else None,
                "usability": {
                    "early_click_short_session": early_click_after_reload,
                    "click_short_session": click_short_after_reload,
                    "after_click_probe": after_reload_click_sample,
                },
                "short_request_events_total": len(lm.request_events(self.tail.events, short_id)),
            }
            print(f"[reset] post_reload ({reload_method}) ready in {reload_ready_epoch - reload_issued_epoch:.2f}s "
                  f"{reload_traj[-1]['offset_sec']}s: total={reload_traj[-1]['snapshot']['total_mib']} MiB "
                  f"roles={reload_traj[-1]['snapshot']['by_role_mib']} early_click={early_click_after_reload} click={click_short_after_reload}", flush=True)

            # ---------- mechanism B1: replace WebContent process, native Restart Webview ----------
            pre_replace_pages = self.collector.page_ids()
            replace_info = {
                "mechanism": "SIGKILL WebContent PID, then app native menu 'Restart Webview' (Tauri window.reload) in the same main/GPU process",
            }
            wc_before = webcontent_pids(lm, self.proc.pid, self.before_webkit)
            gpu_before = [
                int(p["pid"]) for p in lm.discover_tree(self.proc.pid, self.before_webkit) if p["role"] == "webkit_gpu"
            ]
            replace_info["webcontent_pids_before"] = wc_before
            replace_info["gpu_pids_before"] = gpu_before
            if len(wc_before) != 1:
                raise RuntimeError(f"expected exactly one WebContent process for isolated app, got {wc_before}")
            old_wc = wc_before[0]
            kill_epoch = time.time()
            os.kill(old_wc, signal.SIGKILL)
            while lm.pid_alive(old_wc) and time.time() - kill_epoch < 5:
                time.sleep(0.05)
            replace_info["killed_pid"] = old_wc
            replace_info["kill_epoch"] = round(kill_epoch, 3)
            replace_info["old_pid_alive_after_kill"] = lm.pid_alive(old_wc)
            # Does WebKit spawn a fresh WebContent on its own, and does the probe come back?
            time.sleep(1.5)
            auto_pids = webcontent_pids(lm, self.proc.pid, self.before_webkit)
            replace_info["after_kill_1_5s_webcontent_pids"] = auto_pids
            auto_sample = self.collector.wait_new_page(pre_replace_pages, short_page_ready, timeout=2.0, description="auto")
            replace_info["auto_restored_without_reload"] = bool(auto_sample)
            menu_stdout = ""
            menu_rc = None
            if auto_sample is None:
                menu = subprocess.run(
                    [str(self.menu_bin), str(self.proc.pid), "Restart Webview"],
                    capture_output=True, text=True, timeout=40, check=False,
                )
                menu_stdout = (menu.stdout or "").strip() + (" | stderr=" + menu.stderr.strip() if menu.stderr.strip() else "")
                menu_rc = menu.returncode
                replace_info["menu_helper_rc"] = menu_rc
                replace_info["menu_helper_output"] = menu_stdout
                if menu_rc != 0:
                    raise RuntimeError(f"native Restart Webview menu press failed rc={menu_rc}: {menu_stdout}")
            replace_info["native_reload_issued_epoch"] = round(time.time(), 3)
            replace_sample = auto_sample or self.collector.wait_new_page(
                pre_replace_pages, short_page_ready, timeout=args.replace_timeout, description="post-replace page ready",
            )
            replace_ready_epoch = time.time()
            if replace_sample is None:
                raise RuntimeError("probe did not report a ready Short Session page after WebContent replacement")
            time.sleep(1.0)
            replace_settled_epoch = time.time()
            replace_info["ready_epoch"] = round(replace_ready_epoch, 3)
            replace_info["settled_epoch"] = round(replace_settled_epoch, 3)
            replace_info["ready_elapsed_sec"] = round(replace_ready_epoch - kill_epoch, 2)
            replace_info["page"] = summarize_page(replace_sample)
            replace_info["webcontent_pids_after"] = webcontent_pids(lm, self.proc.pid, self.before_webkit)
            replace_info["gpu_pids_after"] = [
                int(p["pid"]) for p in lm.discover_tree(self.proc.pid, self.before_webkit) if p["role"] == "webkit_gpu"
            ]
            replace_info["process_tree_after"] = [
                {"role": p["role"], "pid": p["pid"]} for p in lm.discover_tree(self.proc.pid, self.before_webkit)
            ]
            early_click_after_replace = self.click_via_probe_or_ax("Short Session", timeout=8)
            replace_traj = run_trajectory(
                lm, self.proc.pid, self.before_webkit,
                [float(x) for x in args.replace_trajectory.split(",") if x.strip()],
                replace_settled_epoch, "post_replace", collector=self.collector,
            )
            click_short_after_replace = self.click_via_probe_or_ax("Short Session", timeout=10)
            time.sleep(1.0)
            replace_info["usability"] = {
                "early_click_short_session": early_click_after_replace,
                "click_short_session": click_short_after_replace,
                "after_click_probe": summarize_page(self.collector.latest()),
            }
            replace_info["trajectory"] = replace_traj
            replace_info["final_snapshot"] = replace_traj[-1]["snapshot"] if replace_traj else None
            result["phases"]["webcontent_replace"] = replace_info
            print(f"[reset] post_replace ready in {replace_ready_epoch - kill_epoch:.2f}s "
                  f"wc={replace_info['webcontent_pids_before']}->{replace_info['webcontent_pids_after']} "
                  f"gpu={gpu_before}->{replace_info['gpu_pids_after']} "
                  f"{replace_traj[-1]['offset_sec']}s: total={replace_traj[-1]['snapshot']['total_mib']} MiB "
                  f"roles={replace_traj[-1]['snapshot']['by_role_mib']}", flush=True)

            # ---------- mechanism B2: full isolated app relaunch on same FUTURE_HOME ----------
            pre_relaunch_pages = self.collector.page_ids()
            relaunch_info = {
                "mechanism": "terminate isolated app tree, relaunch same binary on same FUTURE_HOME (fresh main + WebContent + GPU; Short Session restored from last_opened_at)",
            }
            lm.terminate_app(self.proc, self.proc.pid, self.before_webkit, self.info)
            self.proc = None
            self.info = None
            lm.clean_logs_and_run(root)
            lm.checkpoint_sqlite(root / "future/app/app.db")
            lm.checkpoint_sqlite(root / "future/agent/agent.db")
            relaunch_launch_epoch = time.time()
            self.proc, self.info, port2 = self.launch(root, "sample-relaunch.out")
            relaunch_info["launch_epoch"] = round(relaunch_launch_epoch, 3)
            relaunch_info["port"] = port2
            self.tail = lm.TailReader(root / "future/app/logs")
            lm.wait_ready(self.tail, self.proc, self.info["log_path"], timeout=60)
            relaunch_info["window"] = lm.wait_window(self.helper_bin, self.proc.pid, timeout=40)
            relaunch_info["window_elapsed_sec"] = round(time.time() - relaunch_launch_epoch, 2)
            relaunch_sample = self.collector.wait_new_page(
                pre_relaunch_pages, short_page_ready, timeout=args.relaunch_timeout, description="relaunch page ready",
            )
            if relaunch_sample is None:
                raise RuntimeError("probe did not report a ready Short Session page after app relaunch")
            relaunch_ready_epoch = time.time()
            relaunch_info["ready_epoch"] = round(relaunch_ready_epoch, 3)
            relaunch_info["ready_elapsed_sec"] = round(relaunch_ready_epoch - relaunch_launch_epoch, 2)
            try:
                relaunch_short_requests = lm.wait_history_ready(self.tail, self.proc, short_id, timeout=15)
                lm.wait_history_quiet(self.tail, self.proc, short_id, quiet_seconds=1.0, timeout=10)
            except Exception as exc:
                relaunch_short_requests = [{"warning": f"short history wait: {exc!r}"}]
            time.sleep(1.0)
            relaunch_settled_epoch = time.time()
            relaunch_info["settled_epoch"] = round(relaunch_settled_epoch, 3)
            relaunch_info["short_requests"] = [lm.truncate_event(e) for e in relaunch_short_requests]
            relaunch_info["page"] = summarize_page(relaunch_sample)
            relaunch_info["process_tree_after"] = [
                {"role": p["role"], "pid": p["pid"]} for p in lm.discover_tree(self.proc.pid, self.before_webkit)
            ]
            early_click_after_relaunch = self.click_via_probe_or_ax("Short Session", timeout=8)
            relaunch_traj = run_trajectory(
                lm, self.proc.pid, self.before_webkit,
                [float(x) for x in args.relaunch_trajectory.split(",") if x.strip()],
                relaunch_settled_epoch, "post_relaunch", collector=self.collector,
            )
            relaunch_info["trajectory"] = relaunch_traj
            relaunch_info["final_snapshot"] = relaunch_traj[-1]["snapshot"] if relaunch_traj else None
            click_short_after_relaunch = self.click_via_probe_or_ax("Short Session", timeout=10)
            time.sleep(1.0)
            relaunch_info["usability"] = {
                "early_click_short_session": early_click_after_relaunch,
                "click_short_session": click_short_after_relaunch,
                "after_click_probe": summarize_page(self.collector.latest()),
            }
            result["phases"]["app_relaunch"] = relaunch_info
            print(f"[reset] post_relaunch ready in {relaunch_ready_epoch - relaunch_launch_epoch:.2f}s "
                  f"{relaunch_traj[-1]['offset_sec']}s: total={relaunch_traj[-1]['snapshot']['total_mib']} MiB "
                  f"roles={relaunch_traj[-1]['snapshot']['by_role_mib']}", flush=True)

            # ---------- final operability: open Long Session, then back to Short ----------
            final_interaction = {}
            try:
                click_long = self.click_via_probe_or_ax("Long Session", timeout=10)
                final_interaction["click_long"] = click_long
                time.sleep(4.0)
                long_probe = self.collector.latest()
                final_interaction["after_long_probe"] = summarize_page(long_probe)
                history_long_count = len(lm.request_events(self.tail.events, long_id))
                final_interaction["long_history_requests_after_relaunch"] = history_long_count
                click_short = self.click_via_probe_or_ax("Short Session", timeout=10)
                final_interaction["click_short"] = click_short
                time.sleep(2.0)
                final_interaction["after_short_probe"] = summarize_page(self.collector.latest())
            except Exception as exc:
                final_interaction["error"] = repr(exc)
            result["final_interaction"] = final_interaction
            result["finished_at"] = lm.now_iso()
            result["duration_sec"] = round(time.time() - relaunch_launch_epoch, 2)
            return result
        finally:
            if self.proc is not None:
                try:
                    lm.terminate_app(self.proc, self.proc.pid, self.before_webkit, self.info)
                except Exception:
                    pass
                self.proc = None
            lm.stop_caffeinate(caffeinate_proc)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--samples", type=int, default=1)
    parser.add_argument("--messages", type=int, default=10000)
    parser.add_argument("--short-messages", type=int, default=4)
    parser.add_argument("--scroll-pages", type=int, default=30)
    parser.add_argument("--max-scroll-batches", type=int, default=400)
    parser.add_argument("--import-timeout", type=float, default=420.0)
    parser.add_argument("--baseline-trajectory", default="0,10,30,60,120,180,240,300")
    parser.add_argument("--reload-trajectory", default="0,5,10,30,60,120,180,240,300")
    parser.add_argument("--replace-trajectory", default="0,5,10,30,60,120,180,240,300")
    parser.add_argument("--relaunch-trajectory", default="0,5,10,30,60,120,180,240,300")
    parser.add_argument("--reload-timeout", type=float, default=90.0)
    parser.add_argument("--reload-command-timeout", type=float, default=8.0)
    parser.add_argument("--replace-timeout", type=float, default=90.0)
    parser.add_argument("--relaunch-timeout", type=float, default=90.0)
    parser.add_argument("--futureos-bin", default=None)
    parser.add_argument("--vite-bin", default=None)
    parser.add_argument("--vite-port", type=int, default=5173)
    parser.add_argument("--json-out", default=None)
    parser.add_argument("--probe-out", default=None)
    parser.add_argument("--template-from", default=None, help="reuse an already-imported fixture template directory")
    parser.add_argument("--skip-fresh", action="store_true", help="skip the fresh empty-start baseline")
    parser.add_argument("--keep-temp", action="store_true")
    parser.add_argument("--tmp-root", default=str(SCRIPT_DIR / "tmp"))
    parser.add_argument("--no-driver", action="store_true", help="disable in-page driver (then native AX wheel is used)")
    parser.add_argument("--allow-zero-scroll", action="store_true", help="development smoke: do not fail when scroll adds no older page")
    args = parser.parse_args()

    tmp_root = pathlib.Path(args.tmp_root)
    tmp_root.mkdir(parents=True, exist_ok=True)
    work_dir = pathlib.Path(tempfile.mkdtemp(prefix="tenx-webview-reset-", dir=str(tmp_root)))
    lm = load_long_memory()
    paths = lm.resolve_paths(args)
    helper_bin = lm.compile_helper(work_dir)
    menu_bin = compile_menu_helper(work_dir)
    collector = ProbeCollector()
    collector.start()
    if not args.no_driver:
        install_probe_driver(lm, collector)
    before_user_webkit = set(lm.current_webkit_pids().keys())
    started = time.time()
    result = {
        "meta": {
            "started_at": lm.now_iso(),
            "script": str(pathlib.Path(__file__).resolve()),
            "probe_vite_config": str(PROBE_VITE_CONFIG),
            "menu_helper_swift": str(MENU_HELPER_SWIFT),
            "work_dir": str(work_dir),
            "futureos_bin": str(paths["futureos_bin"]),
            "futureos_sha256": subprocess.run(
                ["shasum", "-a", "256", str(paths["futureos_bin"])], capture_output=True, text=True, check=False
            ).stdout.split()[0],
            "platform": subprocess.run(["uname", "-a"], capture_output=True, text=True, check=False).stdout.strip(),
            "worktree": str(paths["worktree_root"]),
            "published_references_mib": {
                "fresh_loaded_long_memory": PUBLISHED_FRESH_REFERENCE_MIB,
                "open_long_memory_median": PUBLISHED_OPEN_REFERENCE_MIB,
                "scroll_long_memory_median": PUBLISHED_SCROLL_REFERENCE_MIB,
                "close_long_memory_median": PUBLISHED_CLOSE_REFERENCE_MIB,
                "open_lifecycle_r1": R1_OPEN_MIB,
                "scroll_lifecycle_r1": R1_SCROLL_MIB,
                "close_lifecycle_r1": R1_CLOSE_MIB,
            },
            "args": {k: v for k, v in vars(args).items()},
        },
        "fresh": None,
        "template": None,
        "sample": None,
        "probe": None,
        "cleanup": {},
    }
    vite = None
    template = None
    try:
        vite = start_probe_vite(lm, paths, work_dir, collector, args.vite_port)
        result["meta"]["vite"] = {"port": args.vite_port, "log": vite["log"]}
        if not args.skip_fresh:
            fresh, fresh_root = lm.measure_fresh(args, helper_bin, paths, work_dir)
            result["fresh"] = fresh
            print(f"[reset] fresh: total={fresh['snapshot']['total_mib']} MiB roles={fresh['snapshot']['by_role_mib']}", flush=True)
            if not args.keep_temp:
                shutil.rmtree(fresh_root, ignore_errors=True)
        if args.template_from:
            source = pathlib.Path(args.template_from).resolve()
            if not source.exists():
                raise FileNotFoundError(f"--template-from not found: {source}")
            template_root = work_dir / "template"
            lm.copy_template(source, template_root)
            lm.clean_logs_and_run(template_root)
            lm.checkpoint_sqlite(template_root / "future/app/app.db")
            lm.checkpoint_sqlite(template_root / "future/agent/agent.db")
            threads = lm.query_threads(template_root / "future/app/app.db")
            long_thread = next((t for t in threads if t["agent_session_id"] == lm.LONG_SESSION_ID), None)
            short_thread = next((t for t in threads if t["agent_session_id"] == lm.SHORT_SESSION_ID), None)
            if long_thread is None or short_thread is None:
                raise RuntimeError(f"fixture threads missing in reused template: {threads}")
            template = {
                "root": str(template_root),
                "fixture": {"reused_from": str(source), "messages": args.messages, "short_messages": args.short_messages},
                "import_event": {"reused": True},
                "import_seconds": 0.0,
                "counts": lm.query_counts(template_root / "future/agent/agent.db", template_root / "future/app/app.db"),
                "long_thread": long_thread,
                "short_thread": short_thread,
            }
            print(f"[reset] template reused from {source} counts={template['counts']}", flush=True)
        else:
            template = lm.seed_template(args, helper_bin, paths, work_dir)
            print(f"[reset] template seeded in {template['import_seconds']}s counts={template.get('counts_after_stop', template.get('counts'))}", flush=True)
        result["template"] = {
            "root": template["root"],
            "fixture": template["fixture"],
            "import_event": template["import_event"],
            "import_seconds": template["import_seconds"],
            "counts": template.get("counts_after_stop", template.get("counts")),
            "long_thread": template["long_thread"],
            "short_thread": template["short_thread"],
        }
        experiment = Experiment(args, lm, paths, work_dir, helper_bin, menu_bin, collector, before_user_webkit)
        sample = experiment.run(template)
        result["sample"] = sample
        result["status"] = "ok"
    except Exception as exc:
        result["status"] = "failed"
        result["error"] = f"{type(exc).__name__}: {exc}"
        result["traceback"] = traceback.format_exc()
        print(result["traceback"], file=sys.stderr, flush=True)
    finally:
        time.sleep(0.8)
        samples = collector.snapshot()
        collector.stop()
        if vite:
            lm.stop_vite(vite)
        if template and not args.keep_temp:
            shutil.rmtree(pathlib.Path(template["root"]), ignore_errors=True)
        remaining_webkit = sorted(set(lm.current_webkit_pids().keys()) - before_user_webkit)
        if result.get("sample"):
            try:
                result["probe"] = build_probe_summary(samples, result["sample"]["phases"])
            except Exception as exc:
                result["probe_summary_error"] = repr(exc)
        else:
            result["probe"] = {"collector_samples": len(samples), "pages": summarize_pages(samples)}
        result["duration_sec"] = round(time.time() - started, 2)
        result["finished_at"] = lm.now_iso()
        result["cleanup"] = {
            "work_dir": str(work_dir),
            "work_dir_removed": False,
            "new_webkit_pids_remaining": remaining_webkit,
            "user_webkit_pids_untouched": sorted(before_user_webkit),
            "template_removed": template is None or not args.keep_temp,
        }
        if not args.keep_temp:
            shutil.rmtree(work_dir, ignore_errors=True)
            result["cleanup"]["work_dir_removed"] = not work_dir.exists()
        if args.probe_out:
            out = pathlib.Path(args.probe_out)
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(json.dumps(samples, ensure_ascii=False))
        if args.json_out:
            out = pathlib.Path(args.json_out)
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_text(json.dumps(result, ensure_ascii=False, indent=2))
        print(json.dumps({
            "status": result.get("status"),
            "error": result.get("error"),
            "duration_sec": result.get("duration_sec"),
            "probe_samples": len(samples),
            "pages": len(summarize_pages(samples)),
            "cleanup": result.get("cleanup"),
            "json_out": args.json_out,
        }, ensure_ascii=False, indent=2), flush=True)
    return 0 if result.get("status") == "ok" else 1


if __name__ == "__main__":
    sys.exit(main())
