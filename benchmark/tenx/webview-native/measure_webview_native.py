#!/usr/bin/env python3
"""Native-wheel WebView high-water lifecycle experiment (10k fixture, real desktop).

Extends benchmark/tenx/webview-reset/ by driving the real desktop with the
same native WindowServer CGEvent scroll wheel as the m2 baseline
(`ax_helper wheel 20 600`: 20 pixel wheel notches per batch, repeated until 30
additional older history pages are requested). Requires an unlocked display
and the isolated `futureos` window to be frontmost; screen state (session
lock, frontmost pid, display sleep) is recorded for every batch and trajectory
point.

After the high-water scroll, switches to `Short Session` and compares:

  close_baseline    keep the WebView untouched for 0..300 s
  reload            real `location.reload()` in the same WebContent process
  webcontent_replace  SIGKILL WebContent -> WebKit/Tauri auto-restore (fresh
                    WebContent, same main/GPU process)
  app_relaunch      restart the whole isolated app process tree on the same
                    FUTURE_HOME (fresh main/GPU/WebContent; Short restored)

Each phase records whole-tree physical footprint per role and, at 300 s,
`vmmap -summary` holder profiles for main, WebContent AND the WebKit GPU
process (the webview-reset run only profiled main + WebContent). A Vite probe
records page identity, DOM rows, caches, workers and native wheel event
counters from inside the real WebView.

Only tools under benchmark/tenx/webview-native/ are added; no product source
is modified. Reuses benchmark/tenx/long-memory/measure_long_memory.py for
fixture/launch/sampling and benchmark/tenx/webview-reset/measure_webview_reset.py
for the probe collector/trajectory helpers.
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import traceback

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent
RESET_SCRIPT = SCRIPT_DIR.parent / "webview-reset" / "measure_webview_reset.py"
PROBE_VITE_CONFIG = SCRIPT_DIR / "probe.vite.config.ts"
MENU_HELPER_SWIFT = SCRIPT_DIR / "restart_webview.swift"
SCREEN_STATE_SWIFT = SCRIPT_DIR / "screen_state.swift"
WAKE_DISPLAY_SWIFT = SCRIPT_DIR / "wake_display.swift"


def load_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


def compile_swift(source: pathlib.Path, binary: pathlib.Path) -> pathlib.Path:
    result = subprocess.run(
        ["swiftc", "-O", str(source), "-o", str(binary)],
        capture_output=True, text=True, timeout=90, check=False,
    )
    if result.returncode != 0:
        raise RuntimeError(f"swiftc {source.name} failed:\n{result.stdout}\n{result.stderr}")
    return binary


def read_screen_state(binary: pathlib.Path) -> dict:
    try:
        result = subprocess.run([str(binary)], capture_output=True, text=True, timeout=10, check=False)
        text = result.stdout.strip().splitlines()
        if result.returncode == 0 and text:
            return json.loads(text[-1])
        return {"error": f"rc={result.returncode}", "stderr": (result.stderr or "").strip()[:200]}
    except Exception as exc:
        return {"error": repr(exc)}


def screen_locked(state: dict) -> bool:
    locked = state.get("sessionLocked")
    return locked is True or locked == 1 or locked == "1"


def display_asleep(state: dict) -> bool:
    return bool(state.get("displayAsleep"))


def ensure_unlocked(screen_bin: pathlib.Path, wake_bin: pathlib.Path, attempts: int = 3) -> dict:
    """Wake/unlock the display if the lock screen or display sleep was observed."""
    state = read_screen_state(screen_bin)
    before = dict(state)
    tries = 0
    while (screen_locked(state) or display_asleep(state)) and tries < attempts:
        tries += 1
        subprocess.run([str(wake_bin)], capture_output=True, text=True, timeout=10, check=False)
        time.sleep(1.2)
        state = read_screen_state(screen_bin)
    state["before"] = before
    state["wake_attempts"] = tries
    state["was_locked_or_asleep"] = tries > 0
    return state


def sample_tree_native(lm, pid: int, before_webkit: set[int], repeats: int = 1,
                       include_holders: bool = False) -> dict:
    """lm.sample_tree plus a vmmap holder profile for the WebKit GPU process."""
    snapshot = lm.sample_tree(pid, before_webkit, repeats=repeats, include_holders=include_holders)
    if include_holders:
        for proc in snapshot["processes"]:
            if proc["role"] == "webkit_gpu" and "holders" not in proc:
                try:
                    proc["holders"] = lm.holder_profile(int(proc["pid"]))
                except Exception as exc:
                    proc["holders_error"] = repr(exc)
    snapshot["holder_roles"] = sorted({
        proc["role"] for proc in snapshot["processes"] if "holders" in proc
    })
    return snapshot


def probe_live_snapshot(reset, collector) -> dict | None:
    try:
        reply = collector.command({"type": "snapshot"}, timeout=5)
        out = reset.summarize_page(reply) if isinstance(reply, dict) else None
        if out is not None:
            out["via"] = "probe_snapshot_command"
            return out
    except Exception as exc:
        sample = reset.summarize_page(collector.latest())
        if sample is not None:
            sample["via"] = "latest_beacon"
            sample["command_error"] = repr(exc)
            return sample
    return reset.summarize_page(collector.latest())


def compact_wheel(entry: dict) -> dict:
    parsed = entry.get("parsed") or {}
    return {
        "batch": entry.get("batch"),
        "epoch": entry.get("epoch"),
        "rc": entry.get("rc"),
        "frontmost": parsed.get("frontmost"),
        "requested_pid": entry.get("pid"),
        "count": parsed.get("count"),
        "delta": parsed.get("delta"),
        "screen_locked": entry.get("screen_locked"),
        "frontmost_before": entry.get("frontmost_before"),
    }


def run_trajectory(reset, lm, pid: int, before_webkit: set[int], times: list[float], t0: float,
                   label: str, collector, screen_bin: pathlib.Path, wake_bin: pathlib.Path,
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
        screen = ensure_unlocked(screen_bin, wake_bin)
        snapshot = sample_tree_native(
            lm, pid, before_webkit,
            repeats=final_repeats if is_last else 1,
            include_holders=final_holders and is_last,
        )
        probe_live = probe_live_snapshot(reset, collector)
        trajectory.append({
            "offset_sec": offset,
            "actual_elapsed_sec": round(time.time() - t0, 2),
            "sample_seconds": round(time.time() - started, 2),
            "label": f"{label}_{offset}s",
            "screen": screen,
            "snapshot": snapshot,
            "probe_live": probe_live,
        })
    return trajectory


class ExperimentNative:
    def __init__(self, args, reset, lm, paths: dict, work_dir: pathlib.Path,
                 helper_bin: pathlib.Path, menu_bin: pathlib.Path, screen_bin: pathlib.Path,
                 wake_bin: pathlib.Path, collector, before_webkit: set[int]):
        self.args = args
        self.reset = reset
        self.lm = lm
        self.paths = paths
        self.work_dir = work_dir
        self.helper_bin = helper_bin
        self.menu_bin = menu_bin
        self.screen_bin = screen_bin
        self.wake_bin = wake_bin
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

    def activate(self, why: str = "") -> dict:
        screen = ensure_unlocked(self.screen_bin, self.wake_bin)
        self.lm.helper(self.helper_bin, "activate", self.proc.pid, check=False)
        time.sleep(0.25)
        after = read_screen_state(self.screen_bin)
        return {
            "why": why,
            "before": screen,
            "after": after,
            "frontmost_is_app": after.get("frontmostPid") == self.proc.pid,
        }

    def press_button(self, title: str) -> dict:
        """Real AXPress on the sidebar button while the isolated app is frontmost."""
        activation = self.activate(f"press {title}")
        press = self.lm.helper(self.helper_bin, "press", self.proc.pid, title, check=False)
        info = {
            "title": title,
            "activation": activation,
            "rc": press.returncode,
            "stdout": (press.stdout or "").strip()[:300],
            "stderr": (press.stderr or "").strip()[:300],
        }
        if press.returncode != 0:
            # Probe click fallback (same real sidebar button, in-page DOM click).
            try:
                result = self.collector.command({"type": "clickText", "title": title}, timeout=6)
                info["probe_click_fallback"] = result
                if result and result.get("ok"):
                    return info
            except Exception as exc:
                self.collector.cancel_pending_commands()
                info["probe_click_error"] = repr(exc)
            raise RuntimeError(f"press {title} failed: ax={info['stdout']} {info['stderr']} probe={info.get('probe_click_fallback')}")
        return info

    def click_via_probe_or_ax(self, title: str, timeout: float = 12.0) -> dict:
        probe_error = None
        try:
            result = self.collector.command({"type": "clickText", "title": title}, timeout=timeout)
            if result and result.get("ok"):
                return {"ok": True, "via": "probe", "result": result}
            probe_error = f"probe returned {result}"
        except Exception as exc:
            probe_error = repr(exc)
            self.collector.cancel_pending_commands()
        try:
            activation = self.activate(f"click {title}")
            ax = self.lm.helper(self.helper_bin, "press", self.proc.pid, title, check=False)
            return {
                "ok": ax.returncode == 0,
                "via": "ax_helper_fallback",
                "rc": ax.returncode,
                "stdout": (ax.stdout or "").strip()[:300],
                "stderr": (ax.stderr or "").strip()[:300],
                "probe_error": probe_error,
                "activation": activation,
            }
        except Exception as exc:
            return {"ok": False, "via": "none", "probe_error": probe_error, "ax_error": repr(exc)}

    def trajectory(self, times: list[float], t0: float, label: str):
        return run_trajectory(
            self.reset, self.lm, self.proc.pid, self.before_webkit, times, t0, label,
            self.collector, self.screen_bin, self.wake_bin,
        )

    def run(self, template: dict) -> dict:
        lm = self.lm
        reset = self.reset
        args = self.args
        root = self.work_dir / "sample-1"
        lm.copy_template(pathlib.Path(template["root"]), root)
        self.root = root
        long_id = template["long_thread"]["id"]
        short_id = template["short_thread"]["id"]
        caffeinate_proc = lm.start_caffeinate(3600)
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
                raise RuntimeError("desktop UI did not expose fixture conversations")
            result["ui_marker"] = marker
            result["initial_activation"] = self.activate("initial launch")
            result["initial_probe"] = reset.summarize_page(self.collector.latest())
            initial_stable = reset.wait_page_stable(self.collector, rows_min=0, timeout=25, stable_sec=2.0)
            result["initial_stable_page"] = reset.summarize_page(initial_stable)

            # ---------- open Long Session ----------
            open_pressed = time.time()
            result["open_press"] = self.press_button("Long Session")
            lm.wait_history_ready(self.tail, self.proc, long_id, timeout=30)
            lm.wait_history_quiet(self.tail, self.proc, long_id, quiet_seconds=3.0, timeout=30)
            time.sleep(5.0)
            open_stable = reset.wait_page_stable(self.collector, rows_min=4, timeout=30, stable_sec=3.0)
            if open_stable is not None:
                lm.wait_history_quiet(self.tail, self.proc, long_id, quiet_seconds=1.5, timeout=10)
            initial_requests = lm.request_events(self.tail.events, long_id)
            open_screen = ensure_unlocked(self.screen_bin, self.wake_bin)
            open_snapshot = sample_tree_native(lm, self.proc.pid, self.before_webkit, repeats=3, include_holders=True)
            open_probe = probe_live_snapshot(reset, self.collector)
            result["phases"]["open"] = {
                "open_pressed_epoch": round(open_pressed, 3),
                "stable_page": reset.summarize_page(open_stable),
                "probe_live": open_probe,
                "request_count": len(initial_requests),
                "history_events": [lm.truncate_event(e) for e in lm.history_events(self.tail.events, long_id)],
                "screen": open_screen,
                "snapshot": open_snapshot,
                "epoch": round(time.time(), 3),
            }
            print(f"[native] open: total={open_snapshot['total_mib']} MiB roles={open_snapshot['by_role_mib']}", flush=True)

            # ---------- native CGEvent wheel scroll: 30 older pages ----------
            initial_older = lm.older_page_events(self.tail.events, long_id)
            target_older = len(initial_older) + args.scroll_pages
            scroll_started = time.time()
            batches = 0
            attempts = 0
            scroll_errors = []
            wheel_log = []
            completion_log = []
            checkpoint_targets = sorted({max(1, args.scroll_pages * k // 3) for k in (1, 2, 3)})
            checkpoints = []
            next_checkpoint_index = 0
            max_attempts = args.max_scroll_batches * 3
            while len(lm.older_page_events(self.tail.events, long_id)) < target_older and attempts < max_attempts:
                attempts += 1
                before_screen = ensure_unlocked(self.screen_bin, self.wake_bin)
                if not before_screen.get("frontmostPid") == self.proc.pid:
                    lm.helper(self.helper_bin, "activate", self.proc.pid, check=False)
                    time.sleep(0.2)
                wheel_started = time.time()
                res = lm.helper(
                    self.helper_bin, "wheel", self.proc.pid, args.wheel_count, args.wheel_delta, check=False,
                )
                try:
                    parsed = json.loads(res.stdout.strip().splitlines()[-1]) if res.stdout.strip() else {}
                except (json.JSONDecodeError, IndexError):
                    parsed = {"raw": res.stdout.strip()[:300]}
                entry = {
                    "batch": batches + 1,
                    "attempt": attempts,
                    "epoch": round(wheel_started, 3),
                    "duration_sec": round(time.time() - wheel_started, 3),
                    "pid": self.proc.pid,
                    "rc": res.returncode,
                    "parsed": parsed,
                    "stderr": (res.stderr or "").strip()[:200],
                    "screen_locked": screen_locked(before_screen),
                    "display_asleep": display_asleep(before_screen),
                    "frontmost_before": before_screen.get("frontmostPid"),
                    "frontmost_name_before": before_screen.get("frontmostName"),
                }
                wheel_log.append(entry)
                ok = res.returncode == 0 and parsed.get("frontmost") == self.proc.pid
                if not ok:
                    scroll_errors.append(entry)
                    lm.helper(self.helper_bin, "activate", self.proc.pid, check=False)
                    time.sleep(0.5)
                    continue
                batches += 1
                before_count = len(lm.older_page_events(self.tail.events, long_id))
                deadline = time.time() + 3.0
                while time.time() < deadline:
                    self.tail.poll()
                    if len(lm.older_page_events(self.tail.events, long_id)) > before_count:
                        break
                    time.sleep(0.15)
                time.sleep(args.batch_pause)
                completed = len(lm.older_page_events(self.tail.events, long_id)) - len(initial_older)
                completion_log.append({
                    "batch": batches,
                    "elapsed_sec": round(time.time() - scroll_started, 2),
                    "completed_new_pages": completed,
                })
                while next_checkpoint_index < len(checkpoint_targets) and completed >= checkpoint_targets[next_checkpoint_index]:
                    cp_pages = checkpoint_targets[next_checkpoint_index]
                    cp_snapshot = sample_tree_native(lm, self.proc.pid, self.before_webkit, repeats=1, include_holders=False)
                    cp_probe = probe_live_snapshot(reset, self.collector)
                    checkpoints.append({
                        "pages_requested": cp_pages,
                        "elapsed_sec": round(time.time() - scroll_started, 2),
                        "request_count": len(lm.older_page_events(self.tail.events, long_id)),
                        "snapshot": cp_snapshot,
                        "probe_live": cp_probe,
                    })
                    print(f"[native] scroll checkpoint {cp_pages} pages: elapsed={time.time() - scroll_started:.1f}s "
                          f"total={cp_snapshot['total_mib']} MiB roles={cp_snapshot['by_role_mib']}", flush=True)
                    next_checkpoint_index += 1
            final_requests = lm.request_events(self.tail.events, long_id)
            final_older = lm.older_page_events(self.tail.events, long_id)
            scroll_elapsed = time.time() - scroll_started
            time.sleep(3.0)
            scroll_screen = ensure_unlocked(self.screen_bin, self.wake_bin)
            scroll_snapshot = sample_tree_native(lm, self.proc.pid, self.before_webkit, repeats=3, include_holders=True)
            scroll_probe = probe_live_snapshot(reset, self.collector)
            result["phases"]["scroll"] = {
                "driver": "native WindowServer CGEvent wheel via ax_helper (units=pixel, count=%d, delta=%d)" % (
                    args.wheel_count, args.wheel_delta),
                "scroll_elapsed_sec": round(scroll_elapsed, 2),
                "batches": batches,
                "attempts": attempts,
                "target_new_pages": args.scroll_pages,
                "achieved_new_pages": len(final_older) - len(initial_older),
                "request_count_before": len(initial_requests),
                "request_count_after": len(final_requests),
                "older_page_count_before": len(initial_older),
                "older_page_count_after": len(final_older),
                "older_before_cursors": [e["span"].get("before") for e in final_older],
                "scroll_errors": scroll_errors,
                "wheel_log": wheel_log,
                "completion_log": completion_log,
                "checkpoints": checkpoints,
                "screen": scroll_screen,
                "probe_live": scroll_probe,
                "snapshot": scroll_snapshot,
                "epoch": round(time.time(), 3),
            }
            print(f"[native] scroll: pages={result['phases']['scroll']['achieved_new_pages']} batches={batches} "
                  f"attempts={attempts} errors={len(scroll_errors)} elapsed={scroll_elapsed:.1f}s "
                  f"total={scroll_snapshot['total_mib']} MiB roles={scroll_snapshot['by_role_mib']}", flush=True)
            if result["phases"]["scroll"]["achieved_new_pages"] <= 0 and not args.allow_zero_scroll:
                raise RuntimeError(f"scroll phase achieved no older pages: {result['phases']['scroll']}")

            # ---------- baseline: switch to Short Session, keep WebView untouched ----------
            close_pressed = time.time()
            result["close_press"] = self.press_button("Short Session")
            short_requests = lm.wait_history_ready(self.tail, self.proc, short_id, timeout=20)
            lm.wait_history_quiet(self.tail, self.proc, short_id, quiet_seconds=1.0, timeout=10)
            time.sleep(1.0)
            close_started = time.time()
            baseline_probe = probe_live_snapshot(reset, self.collector)
            baseline_traj = self.trajectory(
                [float(x) for x in args.baseline_trajectory.split(",") if x.strip()], close_started, "baseline",
            )
            wc_before_reload = reset.webcontent_pids(lm, self.proc.pid, self.before_webkit)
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
            print(f"[native] baseline {baseline_traj[-1]['offset_sec']}s: total={baseline_traj[-1]['snapshot']['total_mib']} "
                  f"MiB roles={baseline_traj[-1]['snapshot']['by_role_mib']}", flush=True)

            # ---------- mechanism A: real location.reload() in the same WebContent ----------
            if not args.skip_reload:
                pre_reload_pages = self.collector.page_ids()
                reload_command_epoch = time.time()
                reload_method = "probe_location_reload"
                try:
                    reload_reply = self.collector.command({"type": "reload"}, timeout=args.reload_command_timeout)
                    reload_issued_epoch = time.time()
                    reload_sample = self.collector.wait_new_page(
                        pre_reload_pages, reset.short_page_ready, timeout=args.reload_timeout,
                        description="reload page ready",
                    )
                except TimeoutError as exc:
                    self.collector.cancel_pending_commands()
                    already = self.collector.wait_new_page(pre_reload_pages, lambda s: True, timeout=1.5, description="reload arrived")
                    if already is not None:
                        reload_method = "probe_location_reload_result_lost"
                        reload_reply = {"ok": True, "result_lost": repr(exc)}
                        reload_issued_epoch = time.time()
                        reload_sample = self.collector.wait_new_page(
                            pre_reload_pages, reset.short_page_ready, timeout=args.reload_timeout,
                            description="reload page ready",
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
                            pre_reload_pages, reset.short_page_ready, timeout=args.reload_timeout,
                            description="reload page ready",
                        )
                reload_ready_epoch = time.time()
                if reload_sample is None:
                    raise RuntimeError("probe did not report a ready Short Session page after location.reload()")
                time.sleep(1.0)
                reload_settled_epoch = time.time()
                reload_wc_pids = reset.webcontent_pids(lm, self.proc.pid, self.before_webkit)
                early_click_after_reload = self.click_via_probe_or_ax("Short Session", timeout=8)
                reload_traj = self.trajectory(
                    [float(x) for x in args.reload_trajectory.split(",") if x.strip()], reload_settled_epoch, "post_reload",
                )
                click_short_after_reload = self.click_via_probe_or_ax("Short Session", timeout=10)
                time.sleep(1.0)
                after_reload_click_sample = reset.summarize_page(self.collector.latest())
                result["phases"]["reload"] = {
                    "mechanism": "page reload in place — same WebContent PID, same main/GPU process; JS context & DOM recreated",
                    "method": reload_method,
                    "command_epoch": round(reload_command_epoch, 3),
                    "issued_epoch": round(reload_issued_epoch, 3),
                    "reply": reload_reply,
                    "ready_epoch": round(reload_ready_epoch, 3),
                    "settled_epoch": round(reload_settled_epoch, 3),
                    "ready_elapsed_sec": round(reload_ready_epoch - reload_issued_epoch, 2),
                    "page": reset.summarize_page(reload_sample),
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
                print(f"[native] post_reload ({reload_method}) ready in {reload_ready_epoch - reload_issued_epoch:.2f}s "
                      f"{reload_traj[-1]['offset_sec']}s: total={reload_traj[-1]['snapshot']['total_mib']} MiB "
                      f"roles={reload_traj[-1]['snapshot']['by_role_mib']} early_click={early_click_after_reload} click={click_short_after_reload}",
                      flush=True)

            # ---------- mechanism B1: replace WebContent process ----------
            if not args.skip_replace:
                pre_replace_pages = self.collector.page_ids()
                replace_info = {
                    "mechanism": "SIGKILL WebContent PID; WebKit/Tauri auto-restores (native Restart Webview menu as fallback) in same main/GPU process",
                }
                wc_before = reset.webcontent_pids(lm, self.proc.pid, self.before_webkit)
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
                time.sleep(1.5)
                auto_pids = reset.webcontent_pids(lm, self.proc.pid, self.before_webkit)
                replace_info["after_kill_1_5s_webcontent_pids"] = auto_pids
                auto_sample = self.collector.wait_new_page(pre_replace_pages, reset.short_page_ready, timeout=2.0, description="auto")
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
                    pre_replace_pages, reset.short_page_ready, timeout=args.replace_timeout,
                    description="post-replace page ready",
                )
                replace_ready_epoch = time.time()
                if replace_sample is None:
                    raise RuntimeError("probe did not report a ready Short Session page after WebContent replacement")
                time.sleep(1.0)
                replace_settled_epoch = time.time()
                replace_info["ready_epoch"] = round(replace_ready_epoch, 3)
                replace_info["settled_epoch"] = round(replace_settled_epoch, 3)
                replace_info["ready_elapsed_sec"] = round(replace_ready_epoch - kill_epoch, 2)
                replace_info["page"] = reset.summarize_page(replace_sample)
                replace_info["webcontent_pids_after"] = reset.webcontent_pids(lm, self.proc.pid, self.before_webkit)
                replace_info["gpu_pids_after"] = [
                    int(p["pid"]) for p in lm.discover_tree(self.proc.pid, self.before_webkit) if p["role"] == "webkit_gpu"
                ]
                replace_info["process_tree_after"] = [
                    {"role": p["role"], "pid": p["pid"]} for p in lm.discover_tree(self.proc.pid, self.before_webkit)
                ]
                replace_info["activation_after"] = self.activate("post replace")
                early_click_after_replace = self.click_via_probe_or_ax("Short Session", timeout=8)
                replace_traj = self.trajectory(
                    [float(x) for x in args.replace_trajectory.split(",") if x.strip()], replace_settled_epoch, "post_replace",
                )
                click_short_after_replace = self.click_via_probe_or_ax("Short Session", timeout=10)
                time.sleep(1.0)
                replace_info["usability"] = {
                    "early_click_short_session": early_click_after_replace,
                    "click_short_session": click_short_after_replace,
                    "after_click_probe": reset.summarize_page(self.collector.latest()),
                }
                replace_info["trajectory"] = replace_traj
                replace_info["final_snapshot"] = replace_traj[-1]["snapshot"] if replace_traj else None
                result["phases"]["webcontent_replace"] = replace_info
                print(f"[native] post_replace ready in {replace_ready_epoch - kill_epoch:.2f}s "
                      f"wc={replace_info['webcontent_pids_before']}->{replace_info['webcontent_pids_after']} "
                      f"gpu={gpu_before}->{replace_info['gpu_pids_after']} "
                      f"{replace_traj[-1]['offset_sec']}s: total={replace_traj[-1]['snapshot']['total_mib']} MiB "
                      f"roles={replace_traj[-1]['snapshot']['by_role_mib']}", flush=True)

            # ---------- mechanism B2: full isolated app relaunch ----------
            if not args.skip_relaunch:
                pre_relaunch_pages = self.collector.page_ids()
                relaunch_info = {
                    "mechanism": "terminate isolated app tree, relaunch same binary on same FUTURE_HOME (fresh main + WebContent + GPU; Short restored from last_opened_at)",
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
                relaunch_info["activation"] = self.activate("post relaunch")
                relaunch_sample = self.collector.wait_new_page(
                    pre_relaunch_pages, reset.short_page_ready, timeout=args.relaunch_timeout,
                    description="relaunch page ready",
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
                relaunch_info["page"] = reset.summarize_page(relaunch_sample)
                relaunch_info["process_tree_after"] = [
                    {"role": p["role"], "pid": p["pid"]} for p in lm.discover_tree(self.proc.pid, self.before_webkit)
                ]
                early_click_after_relaunch = self.click_via_probe_or_ax("Short Session", timeout=8)
                relaunch_traj = self.trajectory(
                    [float(x) for x in args.relaunch_trajectory.split(",") if x.strip()], relaunch_settled_epoch, "post_relaunch",
                )
                relaunch_info["trajectory"] = relaunch_traj
                relaunch_info["final_snapshot"] = relaunch_traj[-1]["snapshot"] if relaunch_traj else None
                click_short_after_relaunch = self.click_via_probe_or_ax("Short Session", timeout=10)
                time.sleep(1.0)
                relaunch_info["usability"] = {
                    "early_click_short_session": early_click_after_relaunch,
                    "click_short_session": click_short_after_relaunch,
                    "after_click_probe": reset.summarize_page(self.collector.latest()),
                }
                result["phases"]["app_relaunch"] = relaunch_info
                print(f"[native] post_relaunch ready in {relaunch_ready_epoch - relaunch_launch_epoch:.2f}s "
                      f"{relaunch_traj[-1]['offset_sec']}s: total={relaunch_traj[-1]['snapshot']['total_mib']} MiB "
                      f"roles={relaunch_traj[-1]['snapshot']['by_role_mib']}", flush=True)

            # ---------- final operability: open Long Session, then back to Short ----------
            final_interaction = {}
            try:
                click_long = self.click_via_probe_or_ax("Long Session", timeout=10)
                final_interaction["click_long"] = click_long
                time.sleep(4.0)
                final_interaction["after_long_probe"] = reset.summarize_page(self.collector.latest())
                final_interaction["long_history_requests_after_relaunch"] = len(lm.request_events(self.tail.events, long_id))
                click_short = self.click_via_probe_or_ax("Short Session", timeout=10)
                final_interaction["click_short"] = click_short
                time.sleep(2.0)
                final_interaction["after_short_probe"] = reset.summarize_page(self.collector.latest())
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
    parser.add_argument("--wheel-count", type=int, default=20, help="CGEvent wheel notches per batch (m2 used 20)")
    parser.add_argument("--wheel-delta", type=int, default=600, help="CGEvent wheel pixel delta per notch (m2 used 600)")
    parser.add_argument("--batch-pause", type=float, default=0.35, help="pause after each batch (m2 used 0.35)")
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
    parser.add_argument("--skip-reload", action="store_true")
    parser.add_argument("--skip-replace", action="store_true")
    parser.add_argument("--skip-relaunch", action="store_true")
    parser.add_argument("--allow-zero-scroll", action="store_true")
    parser.add_argument("--require-unlocked", action="store_true", default=True)
    args = parser.parse_args()

    tmp_root = pathlib.Path(args.tmp_root)
    tmp_root.mkdir(parents=True, exist_ok=True)
    work_dir = pathlib.Path(tempfile.mkdtemp(prefix="tenx-webview-native-", dir=str(tmp_root)))
    reset = load_module("tenx_webview_reset_for_native", RESET_SCRIPT)
    reset.PROBE_VITE_CONFIG = PROBE_VITE_CONFIG
    reset.MENU_HELPER_SWIFT = MENU_HELPER_SWIFT
    lm = reset.load_long_memory()
    helper_bin = lm.compile_helper(work_dir)
    menu_bin = compile_swift(MENU_HELPER_SWIFT, work_dir / "restart_webview")
    screen_bin = compile_swift(SCREEN_STATE_SWIFT, work_dir / "screen_state")
    wake_bin = compile_swift(WAKE_DISPLAY_SWIFT, work_dir / "wake_display")
    collector = reset.ProbeCollector()
    collector.start()
    before_user_webkit = set(lm.current_webkit_pids().keys())
    started = time.time()
    initial_screen = ensure_unlocked(screen_bin, wake_bin)
    result = {
        "meta": {
            "started_at": lm.now_iso(),
            "script": str(pathlib.Path(__file__).resolve()),
            "probe_vite_config": str(PROBE_VITE_CONFIG),
            "menu_helper_swift": str(MENU_HELPER_SWIFT),
            "screen_state_swift": str(SCREEN_STATE_SWIFT),
            "wake_display_swift": str(WAKE_DISPLAY_SWIFT),
            "work_dir": str(work_dir),
            "futureos_bin": str(paths_futureos := lm.resolve_paths(args)["futureos_bin"]),
            "futureos_sha256": subprocess.run(
                ["shasum", "-a", "256", str(paths_futureos)], capture_output=True, text=True, check=False
            ).stdout.split()[0],
            "platform": subprocess.run(["uname", "-a"], capture_output=True, text=True, check=False).stdout.strip(),
            "worktree": str(lm.resolve_paths(args)["worktree_root"]),
            "initial_screen": initial_screen,
            "args": {k: v for k, v in vars(args).items()},
        },
        "fresh": None,
        "template": None,
        "sample": None,
        "probe": None,
        "cleanup": {},
    }
    paths = lm.resolve_paths(args)
    if not initial_screen.get("frontmostPid") == 0 and screen_locked(initial_screen):
        raise RuntimeError(f"display still locked before launch: {initial_screen}")
    vite = None
    template = None
    try:
        vite = reset.start_probe_vite(lm, paths, work_dir, collector, args.vite_port)
        result["meta"]["vite"] = {"port": args.vite_port, "log": vite["log"]}
        if not args.skip_fresh:
            fresh, fresh_root = lm.measure_fresh(args, helper_bin, paths, work_dir)
            result["fresh"] = fresh
            print(f"[native] fresh: total={fresh['snapshot']['total_mib']} MiB roles={fresh['snapshot']['by_role_mib']}", flush=True)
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
            print(f"[native] template reused from {source} counts={template['counts']}", flush=True)
        else:
            template = lm.seed_template(args, helper_bin, paths, work_dir)
            print(f"[native] template seeded in {template['import_seconds']}s counts={template.get('counts_after_stop', template.get('counts'))}", flush=True)
        result["template"] = {
            "root": template["root"],
            "fixture": template["fixture"],
            "import_event": template["import_event"],
            "import_seconds": template["import_seconds"],
            "counts": template.get("counts_after_stop", template.get("counts")),
            "long_thread": template["long_thread"],
            "short_thread": template["short_thread"],
        }
        experiment = ExperimentNative(args, reset, lm, paths, work_dir, helper_bin, menu_bin,
                                      screen_bin, wake_bin, collector, before_user_webkit)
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
                result["probe"] = reset.build_probe_summary(samples, result["sample"]["phases"])
            except Exception as exc:
                result["probe_summary_error"] = repr(exc)
        else:
            result["probe"] = {"collector_samples": len(samples), "pages": reset.summarize_pages(samples)}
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
            "pages": len(reset.summarize_pages(samples)),
            "cleanup": result.get("cleanup"),
            "json_out": args.json_out,
        }, ensure_ascii=False, indent=2), flush=True)
    return 0 if result.get("status") == "ok" else 1


if __name__ == "__main__":
    sys.exit(main())
