#!/usr/bin/env python3
"""Lifecycle probe wrapper around the controlled long-session measurement.

Reuses `benchmark/tenx/long-memory/measure_long_memory.py` verbatim for the
fixture, isolated FUTURE_HOME, real `target/debug/futureos` launch, interactions
and process-tree / vmmap sampling. The only additions are:

1. A local HTTP collector and a measurement-only Vite config
   (`probe.vite.config.ts`) that exposes the bounded app-side caches and DOM /
   worker counts from inside the running WebView.
2. A combined JSON output that aligns each probe sample with the measurement's
   phase snapshot epochs.

No product source is modified; Vite serves the worktree desktop source through
the probe config just as the long-memory script serves it through the default
config.
"""
from __future__ import annotations

import argparse
import collections
import importlib.util
import json
import os
import pathlib
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent
LONG_MEMORY_SCRIPT = SCRIPT_DIR.parent / "long-memory" / "measure_long_memory.py"
PROBE_VITE_CONFIG = SCRIPT_DIR / "probe.vite.config.ts"


def load_long_memory():
    spec = importlib.util.spec_from_file_location("tenx_long_memory", LONG_MEMORY_SCRIPT)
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
                        if collector.debug_ticks % 4 == 0:
                            scroll = payload.get("scroll") or {}
                            print(
                                f"[probe] t={payload.get('t'):.1f} hidden={payload.get('hidden')} focus={payload.get('hasFocus')} "
                                f"raf={payload.get('rafTicks')} dom={payload.get('domNodes')} rows={payload.get('messageRows')} "
                                f"virt={payload.get('virtualized')} top={scroll.get('scrollTop')}/{scroll.get('scrollHeight')} "
                                f"ov={scroll.get('overflowY')} cache={(payload.get('threadCache') or {}).get('bytes')} "
                                f"parse={(payload.get('parseCache') or {}).get('bytes')} workers={payload.get('workersLive')}",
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
            deadline = time.time() + timeout
            while command_id not in self.command_results:
                remaining = deadline - time.time()
                if remaining <= 0:
                    raise TimeoutError(f"probe command timed out: {cmd}")
                self.command_cond.wait(remaining)
            return self.command_results.pop(command_id)

    def start(self) -> None:
        self.thread.start()

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()

    def snapshot(self) -> list[dict]:
        with self.lock:
            return list(self.samples)


def install_probe_driver(lm, collector: ProbeCollector) -> None:
    """Drive press/wheel/activate through the in-page probe when AX is unavailable."""
    original_helper = lm.helper

    def helper(helper_bin, command: str, *args, check: bool = True):
        if command == "press" and args:
            pid = int(args[0])
            title = str(args[1]) if len(args) > 1 else ""
            try:
                original_helper(helper_bin, "activate", pid, check=False)
            except Exception:
                pass
            result = collector.command({"type": "clickText", "title": title}, timeout=30)
            ok = bool(result and result.get("ok"))
            stdout = f"pressed: {title} error=0" if ok else f"not found: {title}"
            completed = subprocess.CompletedProcess(args, 0 if ok else 2, stdout, "")
            if check and completed.returncode != 0:
                raise RuntimeError(f"probe clickText {title} failed: {result}")
            return completed
        if command == "activate":
            pid = int(args[0]) if args else 0
            return subprocess.CompletedProcess(args, 0, json.dumps({"active": True, "frontmost": pid}), "")
        if command == "wheel":
            pid = int(args[0])
            count = int(args[1])
            delta = int(args[2])
            # Let the in-page scroll drive the real WebView even while the user's
            # other windows take focus; raising the window keeps it visible (not
            # occluded/throttled) without depending on wheel targeting.
            try:
                original_helper(helper_bin, "activate", pid, check=False)
            except Exception:
                pass
            result = collector.command({"type": "scrollUp", "count": count, "delta": delta}, timeout=60)
            ok = bool(result and result.get("ok"))
            payload = {
                "active": True,
                "frontmost": pid,
                "count": count,
                "delta": delta,
                "result": result,
            }
            return subprocess.CompletedProcess(args, 0 if ok else 3, json.dumps(payload), "")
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


def install_probe_vite(lm, collector: ProbeCollector):
    original_start_vite = lm.start_vite

    def start_vite_with_probe(args, paths: dict, work_dir: pathlib.Path) -> dict:
        port = args.vite_port
        if lm.port_open(port):
            return original_start_vite(args, paths, work_dir)
        command = [
            str(paths["node"]),
            str(paths["vite_bin"]),
            "--config",
            str(PROBE_VITE_CONFIG),
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "--strictPort",
        ]
        log_path = work_dir / "vite-probe.log"
        log_handle = log_path.open("w")
        env = {
            **lm.os.environ,
            "BROWSER": "none",
            "TENX_PROBE_URL": collector.url,
        }
        proc = lm.subprocess.Popen(
            command,
            cwd=str(paths["desktop_dir"]),
            env=env,
            stdout=log_handle,
            stderr=lm.subprocess.STDOUT,
            start_new_session=True,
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
        return {
            "port": port,
            "started": True,
            "reused": False,
            "proc": proc,
            "log_handle": log_handle,
            "log": str(log_path),
            "probe_config": str(PROBE_VITE_CONFIG),
        }

    lm.start_vite = start_vite_with_probe


def nearest_probe(samples: list[dict], epoch: float | None) -> dict | None:
    if epoch is None or not samples:
        return None
    best = min(samples, key=lambda sample: abs(float(sample.get("t", 0)) - epoch))
    delta = abs(float(best.get("t", 0)) - epoch)
    return {"delta_sec": round(delta, 3), "sample": best}


def summarize_probe(result: dict, samples: list[dict]) -> dict:
    phases: dict[str, dict] = {}
    open_snapshot = result.get("samples", [{}])[0].get("phases", {}).get("open", {}).get("snapshot") if result.get("samples") else None
    scroll_snapshot = result.get("samples", [{}])[0].get("phases", {}).get("scroll", {}).get("snapshot") if result.get("samples") else None
    if open_snapshot:
        phases["open"] = nearest_probe(samples, open_snapshot.get("epoch"))
    if scroll_snapshot:
        phases["scroll"] = nearest_probe(samples, scroll_snapshot.get("epoch"))
    trajectory = []
    for sample in result.get("samples", []):
        for entry in sample.get("phases", {}).get("close", {}).get("trajectory", []):
            epoch = entry.get("snapshot", {}).get("epoch")
            trajectory.append({
                "sample_index": sample.get("index"),
                "offset_sec": entry.get("offset_sec"),
                "probe": nearest_probe(samples, epoch),
            })
    return {
        "collector_samples": len(samples),
        "first_sample_epoch": samples[0].get("t") if samples else None,
        "last_sample_epoch": samples[-1].get("t") if samples else None,
        "phases": phases,
        "close_trajectory": trajectory,
        "max_cache_bytes": {
            "thread_cache": max(
                ((s.get("threadCache") or {}).get("bytes") or 0) for s in samples
            ) if samples else None,
            "parse_cache": max(
                ((s.get("parseCache") or {}).get("bytes") or 0) for s in samples
            ) if samples else None,
        },
    }


def install_template_reuse(lm, source: pathlib.Path) -> None:
    """Reuse an already-imported fixture template (skips the slow 10k import)."""
    def seed_template(args, helper_bin, paths: dict, work_dir: pathlib.Path) -> dict:
        root = work_dir / "template"
        lm.copy_template(source, root)
        lm.clean_logs_and_run(root)
        lm.checkpoint_sqlite(root / "future/app/app.db")
        lm.checkpoint_sqlite(root / "future/agent/agent.db")
        threads = lm.query_threads(root / "future/app/app.db")
        long_thread = next((t for t in threads if t["agent_session_id"] == lm.LONG_SESSION_ID), None)
        short_thread = next((t for t in threads if t["agent_session_id"] == lm.SHORT_SESSION_ID), None)
        if long_thread is None or short_thread is None:
            raise RuntimeError(f"fixture threads missing in reused template: {threads}")
        counts = lm.query_counts(root / "future/agent/agent.db", root / "future/app/app.db")
        return {
            "root": str(root),
            "fixture": {"reused_from": str(source), "messages": args.messages, "short_messages": args.short_messages},
            "import_event": {"reused": True},
            "import_seconds": 0.0,
            "counts": counts,
            "long_thread": long_thread,
            "short_thread": short_thread,
            "all_new_webkit_pids": [],
        }

    lm.seed_template = seed_template


def main() -> int:
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--probe-out", default=None)
    parser.add_argument("--inpage-driver", action="store_true")
    parser.add_argument("--template-from", default=None)
    known, passthrough = parser.parse_known_args()
    lm = load_long_memory()
    if known.template_from:
        install_template_reuse(lm, pathlib.Path(known.template_from).resolve())
    collector = ProbeCollector()
    collector.start()
    install_probe_vite(lm, collector)
    if known.inpage_driver:
        install_probe_driver(lm, collector)
    sys.argv = [str(LONG_MEMORY_SCRIPT), *passthrough]
    started = time.time()
    try:
        rc = lm.main()
    except BaseException:
        rc = 1
        raise
    finally:
        # Give in-flight beacons a moment to arrive before closing the collector.
        time.sleep(1.0)
        samples = collector.snapshot()
        collector.stop()
        if known.probe_out:
            json_out = None
            for index, token in enumerate(passthrough):
                if token == "--json-out" and index + 1 < len(passthrough):
                    json_out = pathlib.Path(passthrough[index + 1])
                elif token.startswith("--json-out="):
                    json_out = pathlib.Path(token.split("=", 1)[1])
            if json_out and json_out.exists():
                result = json.loads(json_out.read_text())
                probe_result = {
                    "wrapper": str(pathlib.Path(__file__).resolve()),
                    "long_memory_script": str(LONG_MEMORY_SCRIPT),
                    "probe_vite_config": str(PROBE_VITE_CONFIG),
                    "duration_sec": round(time.time() - started, 2),
                    "probe": summarize_probe(result, samples),
                    "samples": samples,
                }
                out_path = pathlib.Path(known.probe_out)
                out_path.parent.mkdir(parents=True, exist_ok=True)
                out_path.write_text(json.dumps(probe_result, ensure_ascii=False, indent=2))
                summary = json.dumps(probe_result["probe"], ensure_ascii=False, indent=2)
                print(summary)
    return rc


if __name__ == "__main__":
    sys.exit(main())
