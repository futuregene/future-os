#!/usr/bin/env python3
"""Release-GUI long-session memory baseline (macOS, real Tauri/WebKit desktop).

Runs the same controlled 10k / 4-message fixture as benchmark/tenx/long-memory and
benchmark/tenx/webview-native against the production/release build of the desktop
(embedded frontend via `--features custom-protocol`, NO Vite dev server, NO probe).
All interaction is native: Accessibility (AXPress on the real sidebar buttons,
AX text to verify the rendered session) and WindowServer CGEvent wheel batches.

Phases per sample:
  open      press Long Session, wait history quiet, settle 5 s, sample 3x + holders
  scroll    native wheel until +N older pages (log `history_transfer_requested`
            with non-null `before`), checkpoints at 10/20/30, settle 3 s, 3x + holders
  close     press Short Session (keep the app/WebView alive), verify AX text,
            sample 0..300 s; final point 3x + holders (main / WebContent / GPU)
  replace   (optional, after close baseline) SIGKILL the WebContent PID, let
            WebKit/Tauri auto-restore it, verify AX text + log history requests
            (AX-only recovery evidence; release has no probe), then 0..300 s
            trajectory + holders, and final Long->Short AX operability check.

Only writes measurement tools/results under benchmark/tenx/release-memory/; never
touches the user's running FutureOS/Agent, the main worktree, or any pre-existing
WebKit process (only PIDs started by this run are terminated).
"""
from __future__ import annotations

import argparse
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
import time

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent
WEBVIEW_NATIVE_DIR = SCRIPT_DIR.parent / "webview-native"


def load_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


LM = load_module("tenx_long_memory", SCRIPT_DIR.parent / "long-memory" / "measure_long_memory.py")


# --------------------------------------------------------------------------- screen helpers

def compile_swift(source: pathlib.Path, binary: pathlib.Path) -> pathlib.Path:
    result = subprocess.run(["swiftc", "-O", str(source), "-o", str(binary)], capture_output=True, text=True, timeout=90, check=False)
    if result.returncode != 0:
        raise RuntimeError(f"swiftc {source.name} failed:\n{result.stdout}\n{result.stderr}")
    return binary


def read_screen_state(binary: pathlib.Path) -> dict:
    try:
        res = subprocess.run([str(binary)], capture_output=True, text=True, timeout=10, check=False)
    except Exception as exc:  # noqa: BLE001
        return {"error": repr(exc)}
    if res.returncode != 0:
        return {"error": f"rc={res.returncode} {res.stderr.strip()[:200]}"}
    try:
        return json.loads(res.stdout.strip().splitlines()[-1])
    except Exception as exc:  # noqa: BLE001
        return {"error": repr(exc), "raw": res.stdout[:200]}


def screen_locked(state: dict) -> bool:
    val = state.get("sessionLocked")
    return val in (True, 1, "1", "true")


def compact_screen(state: dict) -> dict:
    return {
        "sessionLocked": state.get("sessionLocked"),
        "displayAsleep": state.get("displayAsleep"),
        "frontmostPid": state.get("frontmostPid"),
        "frontmostName": state.get("frontmostName"),
    }


class ScreenGuard:
    def __init__(self, screen_bin: pathlib.Path, wake_bin: pathlib.Path, caffeinate_bin: pathlib.Path | None):
        self.screen_bin = screen_bin
        self.wake_bin = wake_bin
        self.caffeinate_bin = caffeinate_bin
        self.wake_attempts = 0

    def unlocked(self) -> dict:
        state = read_screen_state(self.screen_bin)
        attempts = 0
        while (screen_locked(state) or state.get("displayAsleep") in (1, True)) and attempts < 3:
            attempts += 1
            self.wake_attempts += 1
            if self.caffeinate_bin is not None:
                try:
                    subprocess.Popen([str(self.caffeinate_bin), "-u", "-t", "2"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                except OSError:
                    pass
                time.sleep(1.0)
            subprocess.run([str(self.wake_bin)], capture_output=True, text=True, timeout=10, check=False)
            time.sleep(1.5)
            state = read_screen_state(self.screen_bin)
        state["_wake_attempts"] = attempts
        return state


# --------------------------------------------------------------------------- sampling helpers

def sample_tree_ext(pid: int, before_webkit: set[int], repeats: int = 1, holders: bool = False,
                    holder_roles: tuple[str, ...] = ("futureos_main", "webkit_webcontent", "webkit_gpu"),
                    owned_pids: set[int] | None = None) -> dict:
    snap = LM.sample_tree(pid, before_webkit, repeats=repeats, include_holders=False)
    if owned_pids is not None:
        kept = []
        excluded = []
        for item in snap["processes"]:
            if int(item["pid"]) in owned_pids:
                kept.append(item)
            else:
                excluded.append({"role": item["role"], "pid": item["pid"], "footprint_mib": item.get("footprint_mib"),
                                 "rss_mib": item.get("rss_mib")})
        snap["all_processes_unfiltered"] = snap["processes"]
        snap["excluded_foreign_processes"] = excluded
        snap["processes"] = kept
        by_role: dict[str, float] = {}
        total = 0.0
        for item in kept:
            if item.get("footprint_mib") is not None:
                by_role[item["role"]] = round(by_role.get(item["role"], 0.0) + item["footprint_mib"], 3)
                total += item["footprint_mib"]
        snap["by_role_mib"] = by_role
        snap["total_mib"] = round(total, 3)
        snap["raw_total_mib_all_webkit"] = round(sum(p.get("footprint_mib") or 0.0 for p in snap["all_processes_unfiltered"]), 3)
    if holders:
        snap["holders"] = {}
        for item in snap["processes"]:
            if item["role"] in holder_roles and item.get("pid"):
                try:
                    snap["holders"][f"{item['role']}:{item['pid']}"] = LM.holder_profile(int(item["pid"]))
                except Exception as exc:  # noqa: BLE001
                    snap["holders"][f"{item['role']}:{item['pid']}"] = {"error": repr(exc)}
        snap["holders_epoch"] = round(time.time(), 3)
    return snap


def role_pids(snapshot: dict) -> dict:
    out: dict[str, list[int]] = {}
    for item in snapshot.get("processes", []):
        out.setdefault(item["role"], []).append(item["pid"])
    return {k: sorted(v) for k, v in out.items()}


def ax_has_text(helper_bin: pathlib.Path, pid: int, needle: str) -> bool:
    res = LM.helper(helper_bin, "has-text", pid, needle, check=False)
    return res.returncode == 0


def ax_wait_text(helper_bin: pathlib.Path, pid: int, needle: str, timeout: float, interval: float = 0.3) -> tuple[bool, float | None]:
    started = time.time()
    while time.time() - started < timeout:
        if LM.pid_alive(pid) and ax_has_text(helper_bin, pid, needle):
            return True, round(time.time() - started, 3)
        if not LM.pid_alive(pid):
            return False, round(time.time() - started, 3)
        time.sleep(interval)
    return False, round(time.time() - started, 3)


# --------------------------------------------------------------------------- experiment

class ReleaseExperiment:
    def __init__(self, args, paths: dict, work_dir: pathlib.Path, helper_bin: pathlib.Path,
                 guard: ScreenGuard, screen_bin: pathlib.Path, before_webkit: set[int]):
        self.args = args
        self.paths = paths
        self.work_dir = work_dir
        self.helper_bin = helper_bin
        self.guard = guard
        self.screen_bin = screen_bin
        self.before_webkit = before_webkit
        self.proc = None
        self.info = None
        self.tail = None
        self.root = None
        self.owned_pids: set[int] | None = None

    # -- native interaction (release has no Vite probe) --
    def activate(self, why: str = "") -> dict:
        before = self.guard.unlocked()
        LM.helper(self.helper_bin, "activate", self.proc.pid, check=False)
        time.sleep(0.25)
        after = read_screen_state(self.screen_bin)
        return {"why": why, "before": compact_screen(before), "after": compact_screen(after),
                "frontmost_is_app": after.get("frontmostPid") == self.proc.pid}

    def press(self, title: str) -> dict:
        activation = self.activate(f"press {title}")
        res = LM.helper(self.helper_bin, "press", self.proc.pid, title, check=False)
        out = {"title": title, "activation": activation, "rc": res.returncode,
               "stdout": (res.stdout or "").strip()[:300], "stderr": (res.stderr or "").strip()[:300]}
        if res.returncode != 0:
            raise RuntimeError(f"AX press {title!r} failed: {out}")
        return out

    def trajectory(self, times: list[float], t0: float, label: str, holder_at_end: bool = True,
                   holder_roles: tuple[str, ...] = ("futureos_main", "webkit_webcontent", "webkit_gpu")) -> list[dict]:
        out = []
        end = max(times) if times else 0.0
        for offset in times:
            target = t0 + offset
            wait = target - time.time()
            if wait > 0:
                time.sleep(wait)
            screen_before = self.guard.unlocked()
            started = time.time()
            is_end = offset == end
            snap = sample_tree_ext(self.proc.pid, self.before_webkit, repeats=3 if is_end else 1, holders=holder_at_end and is_end,
                                   holder_roles=holder_roles, owned_pids=self.owned_pids)
            out.append({
                "label": f"{label}_{offset}s",
                "offset_sec": offset,
                "actual_elapsed_sec": round(started - t0, 2),
                "sample_seconds": round(time.time() - started, 2),
                "repeats": 3 if is_end else 1,
                "screen_before": compact_screen(screen_before),
                "screen_wake_attempts": screen_before.get("_wake_attempts", 0),
                "process_tree": [{"role": p["role"], "pid": p["pid"], "footprint_mib": p["footprint_mib"],
                                  "peak_mib": p["peak_mib"], "rss_mib": p["rss_mib"]} for p in snap["processes"]],
                "by_role_mib": snap["by_role_mib"],
                "total_mib": snap["total_mib"],
                "snapshot": snap,
            })
            print(f"[release] {label} {offset:>5}s actual={started - t0:6.1f}s total={snap['total_mib']} MiB roles={snap['by_role_mib']}", flush=True)
        return out

    def run_sample(self, template: dict) -> dict:
        LM = sys.modules["tenx_long_memory"]
        args = self.args
        root = self.work_dir / "sample-1"
        LM.copy_template(pathlib.Path(template["root"]), root)
        self.root = root
        long_id = template["long_thread"]["id"]
        short_id = template["short_thread"]["id"]
        caffeinate_proc = LM.start_caffeinate(3600)
        port = LM.free_port()
        result = {
            "root": str(root),
            "port": port,
            "started_at": LM.now_iso(),
            "long_thread_id": long_id,
            "short_thread_id": short_id,
            "process_tree_before_webkit": sorted(self.before_webkit),
            "phases": {},
        }
        try:
            self.proc, self.info = LM.launch_app(root, self.paths["futureos_bin"], port, self.work_dir / "sample-initial.out")
            self.tail = LM.TailReader(root / "future/app/logs")
            launch_epoch = time.time()
            LM.wait_ready(self.tail, self.proc, self.info["log_path"], timeout=60)
            result["embedded_ready_sec"] = round(time.time() - launch_epoch, 2)
            result["window"] = LM.wait_window(self.helper_bin, self.proc.pid, timeout=40)
            result["window_elapsed_sec"] = round(time.time() - launch_epoch, 2)
            marker = LM.wait_ui_text(self.helper_bin, self.proc.pid, ["Long Session", "Short Session"], timeout=40)
            if marker is None:
                raise RuntimeError("release desktop UI did not expose fixture conversations over AX")
            result["ui_marker"] = marker
            result["ui_marker_elapsed_sec"] = round(time.time() - launch_epoch, 2)
            result["initial_activation"] = self.activate("initial launch")
            time.sleep(1.0)

            # ---------------- open Long Session ----------------
            open_started = time.time()
            result["phases"]["open"] = {"open_press": self.press("Long Session")}
            LM.wait_history_ready(self.tail, self.proc, long_id, timeout=30)
            LM.wait_history_quiet(self.tail, self.proc, long_id, quiet_seconds=3.0, timeout=30)
            time.sleep(5.0)
            ax_open_ok, ax_open_sec = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 10000", timeout=15)
            open_screen = self.guard.unlocked()
            open_snapshot = sample_tree_ext(self.proc.pid, self.before_webkit, repeats=3, holders=True)
            self.owned_pids = {int(p["pid"]) for p in open_snapshot["processes"]}
            initial_requests = LM.request_events(self.tail.events, long_id)
            result["phases"]["open"].update({
                "open_pressed_epoch": round(open_started, 3),
                "ax_answer_10000": ax_open_ok,
                "ax_answer_10000_sec": ax_open_sec,
                "ax_sidebar_long": ax_has_text(self.helper_bin, self.proc.pid, "Long Session"),
                "ax_sidebar_short": ax_has_text(self.helper_bin, self.proc.pid, "Short Session"),
                "screen": compact_screen(open_screen),
                "request_count": len(initial_requests),
                "history_events": [LM.truncate_event(e) for e in LM.history_events(self.tail.events, long_id)],
                "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in open_snapshot["processes"]],
                "by_role_mib": open_snapshot["by_role_mib"],
                "total_mib": open_snapshot["total_mib"],
                "snapshot": open_snapshot,
                "epoch": round(time.time(), 3),
            })
            print(f"[release] open: total={open_snapshot['total_mib']} MiB roles={open_snapshot['by_role_mib']} ax_Answer10000={ax_open_ok}", flush=True)

            # ---------------- native CGEvent wheel scroll: +30 older pages ----------------
            initial_older = LM.older_page_events(self.tail.events, long_id)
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
            while len(LM.older_page_events(self.tail.events, long_id)) < target_older and attempts < max_attempts:
                attempts += 1
                before_screen = self.guard.unlocked()
                if before_screen.get("frontmostPid") != self.proc.pid:
                    LM.helper(self.helper_bin, "activate", self.proc.pid, check=False)
                    time.sleep(0.2)
                wheel_started = time.time()
                res = LM.helper(self.helper_bin, "wheel", self.proc.pid, args.wheel_count, args.wheel_delta, check=False)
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
                    "screen_before": compact_screen(before_screen),
                    "screen_wake_attempts": before_screen.get("_wake_attempts", 0),
                }
                wheel_log.append(entry)
                ok = res.returncode == 0 and parsed.get("frontmost") == self.proc.pid
                if not ok:
                    scroll_errors.append(entry)
                    LM.helper(self.helper_bin, "activate", self.proc.pid, check=False)
                    time.sleep(0.5)
                    continue
                batches += 1
                before_count = len(LM.older_page_events(self.tail.events, long_id))
                deadline = time.time() + 3.0
                while time.time() < deadline:
                    self.tail.poll()
                    if len(LM.older_page_events(self.tail.events, long_id)) > before_count:
                        break
                    time.sleep(0.15)
                time.sleep(args.batch_pause)
                completed = len(LM.older_page_events(self.tail.events, long_id)) - len(initial_older)
                completion_log.append({"batch": batches, "elapsed_sec": round(time.time() - scroll_started, 2),
                                       "completed_new_pages": completed})
                while next_checkpoint_index < len(checkpoint_targets) and completed >= checkpoint_targets[next_checkpoint_index]:
                    cp_pages = checkpoint_targets[next_checkpoint_index]
                    cp_snapshot = sample_tree_ext(self.proc.pid, self.before_webkit, repeats=1, holders=False, owned_pids=self.owned_pids)
                    checkpoints.append({
                        "pages_requested": cp_pages,
                        "elapsed_sec": round(time.time() - scroll_started, 2),
                        "request_count": len(LM.older_page_events(self.tail.events, long_id)),
                        "by_role_mib": cp_snapshot["by_role_mib"],
                        "total_mib": cp_snapshot["total_mib"],
                        "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in cp_snapshot["processes"]],
                        "snapshot": cp_snapshot,
                    })
                    print(f"[release] scroll checkpoint {cp_pages} pages: elapsed={time.time() - scroll_started:.1f}s "
                          f"total={cp_snapshot['total_mib']} MiB roles={cp_snapshot['by_role_mib']}", flush=True)
                    next_checkpoint_index += 1
            final_requests = LM.request_events(self.tail.events, long_id)
            final_older = LM.older_page_events(self.tail.events, long_id)
            scroll_elapsed = time.time() - scroll_started
            time.sleep(3.0)
            scroll_screen = self.guard.unlocked()
            scroll_snapshot = sample_tree_ext(self.proc.pid, self.before_webkit, repeats=3, holders=True, owned_pids=self.owned_pids)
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
                "screen": compact_screen(scroll_screen),
                "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in scroll_snapshot["processes"]],
                "by_role_mib": scroll_snapshot["by_role_mib"],
                "total_mib": scroll_snapshot["total_mib"],
                "snapshot": scroll_snapshot,
                "epoch": round(time.time(), 3),
            }
            print(f"[release] scroll: pages={result['phases']['scroll']['achieved_new_pages']} batches={batches} "
                  f"attempts={attempts} errors={len(scroll_errors)} elapsed={scroll_elapsed:.1f}s "
                  f"total={scroll_snapshot['total_mib']} MiB roles={scroll_snapshot['by_role_mib']}", flush=True)
            if result["phases"]["scroll"]["achieved_new_pages"] <= 0:
                raise RuntimeError("scroll phase achieved no older pages")

            # ---------------- close/switch-away baseline ----------------
            close_pressed = time.time()
            result["phases"]["close"] = {"close_press": self.press("Short Session")}
            short_requests = LM.wait_history_ready(self.tail, self.proc, short_id, timeout=20)
            LM.wait_history_quiet(self.tail, self.proc, short_id, quiet_seconds=1.0, timeout=10)
            time.sleep(1.0)
            close_started = time.time()
            ax_short_ok, ax_short_sec = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 4", timeout=15)
            short_requests_after_ax = LM.request_events(self.tail.events, short_id)
            result["phases"]["close"].update({
                "close_pressed_epoch": round(close_pressed, 3),
                "close_started_epoch": round(close_started, 3),
                "short_requests": [LM.truncate_event(e) for e in short_requests],
                "short_request_count_total": len(short_requests_after_ax),
                "ax_short_answer4": ax_short_ok,
                "ax_short_answer4_sec": ax_short_sec,
                "ax_long_answer10000_still_visible": ax_has_text(self.helper_bin, self.proc.pid, "Answer 10000"),
                "ax_sidebar_long": ax_has_text(self.helper_bin, self.proc.pid, "Long Session"),
                "ax_sidebar_short": ax_has_text(self.helper_bin, self.proc.pid, "Short Session"),
                "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in LM.discover_tree(self.proc.pid, self.before_webkit)],
            })
            close_times = [float(x) for x in args.baseline_trajectory.split(",") if x.strip()]
            close_traj = self.trajectory(close_times, close_started, "close")
            result["phases"]["close"]["trajectory"] = close_traj
            result["phases"]["close"]["final_snapshot"] = close_traj[-1]["snapshot"] if close_traj else None
            result["phases"]["close"]["final_total_mib"] = close_traj[-1]["total_mib"] if close_traj else None
            print(f"[release] close baseline 300s: total={result['phases']['close']['final_total_mib']} MiB "
                  f"roles={close_traj[-1]['by_role_mib']} ax_Answer4={ax_short_ok}", flush=True)

            # ---------------- mechanism B1: replace WebContent ----------------
            if not args.skip_replace:
                result["phases"]["webcontent_replace"] = self.run_replace(short_id, long_id)

            # ---------------- final operability (AX only) ----------------
            final_interaction = {}
            try:
                final_interaction["click_long"] = self.press("Long Session")
                time.sleep(4.0)
                ok_long, sec_long = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 10000", timeout=20)
                final_interaction["ax_long_answer10000"] = ok_long
                final_interaction["ax_long_answer10000_sec"] = sec_long
                final_interaction["long_request_count"] = len(LM.request_events(self.tail.events, long_id))
                final_interaction["click_short"] = self.press("Short Session")
                time.sleep(2.0)
                ok_short, sec_short = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 4", timeout=15)
                final_interaction["ax_short_answer4"] = ok_short
                final_interaction["ax_short_answer4_sec"] = sec_short
                final_interaction["short_request_count"] = len(LM.request_events(self.tail.events, short_id))
                final_interaction["process_tree"] = [{"role": p["role"], "pid": p["pid"]} for p in LM.discover_tree(self.proc.pid, self.before_webkit)]
            except Exception as exc:  # noqa: BLE001
                final_interaction["error"] = repr(exc)
            result["final_interaction"] = final_interaction
            result["finished_at"] = LM.now_iso()
            result["duration_sec"] = round(time.time() - launch_epoch, 2)
            return result
        finally:
            if self.proc is not None:
                try:
                    LM.terminate_app(self.proc, self.proc.pid, self.before_webkit, self.info)
                except Exception:  # noqa: BLE001
                    pass
                self.proc = None
            LM.stop_caffeinate(caffeinate_proc)

    def run_replace(self, short_id: str, long_id: str) -> dict:
        LM = sys.modules["tenx_long_memory"]
        args = self.args
        info = {
            "mechanism": "SIGKILL WebContent PID; WebKit/Tauri auto-restores it inside the same main/GPU process (release has no Vite probe; recovery is verified by AX text + desktop.log history events)",
        }
        tree_before = LM.discover_tree(self.proc.pid, self.before_webkit)
        wc_before = [p["pid"] for p in tree_before if p["role"] == "webkit_webcontent"]
        gpu_before = [p["pid"] for p in tree_before if p["role"] == "webkit_gpu"]
        info["webcontent_pids_before"] = wc_before
        info["gpu_pids_before"] = gpu_before
        info["process_tree_before"] = [{"role": p["role"], "pid": p["pid"]} for p in tree_before]
        if len(wc_before) != 1:
            raise RuntimeError(f"expected exactly one WebContent process for isolated app, got {wc_before}")
        old_wc = wc_before[0]
        short_requests_before = len(LM.request_events(self.tail.events, short_id))
        long_requests_before = len(LM.request_events(self.tail.events, long_id))
        event_cursor = len(self.tail.events)
        self.tail.poll()
        event_cursor = len(self.tail.events)
        kill_epoch = time.time()
        os.kill(old_wc, signal.SIGKILL)
        while LM.pid_alive(old_wc) and time.time() - kill_epoch < 5:
            time.sleep(0.05)
        info["killed_pid"] = old_wc
        info["kill_epoch"] = round(kill_epoch, 3)
        info["old_pid_alive_after_kill"] = LM.pid_alive(old_wc)
        new_wc = None
        new_wc_epoch = None
        deadline = time.time() + 40
        while time.time() < deadline:
            cur = [p["pid"] for p in LM.discover_tree(self.proc.pid, self.before_webkit) if p["role"] == "webkit_webcontent" and p["pid"] != old_wc]
            if cur:
                new_wc = cur[0]
                new_wc_epoch = time.time()
                break
            time.sleep(0.05)
        if new_wc is None:
            raise RuntimeError("WebKit did not spawn a replacement WebContent within 40 s")
        info["new_webcontent_pid"] = new_wc
        if self.owned_pids is not None:
            self.owned_pids.add(int(new_wc))
            self.owned_pids.discard(int(old_wc))
        info["new_webcontent_appeared_sec"] = round(new_wc_epoch - kill_epoch, 2)
        info["ax_poll_start_epoch"] = round(time.time(), 3)
        # AX text verification: Short Session content must render again in the new process.
        recovered = None
        ax_poll_started = time.time()
        while time.time() - ax_poll_started < 60:
            if LM.pid_alive(new_wc) and ax_has_text(self.helper_bin, self.proc.pid, "Answer 4"):
                recovered = time.time()
                break
            time.sleep(0.25)
        info["ax_short_answer4_recovered"] = recovered is not None
        info["ax_short_answer4_sec_from_kill"] = round((recovered or time.time()) - kill_epoch, 2) if recovered else None
        if recovered is None:
            raise RuntimeError("replacement WebContent never rendered Short Session (AX 'Answer 4' not found within 60 s)")
        info["ax_answer10000_in_short_after_replace"] = ax_has_text(self.helper_bin, self.proc.pid, "Answer 10000")
        info["ax_sidebar_long"] = ax_has_text(self.helper_bin, self.proc.pid, "Long Session")
        info["ax_sidebar_short"] = ax_has_text(self.helper_bin, self.proc.pid, "Short Session")
        self.tail.poll()
        new_events = self.tail.events[event_cursor:]
        info["history_events_since_kill"] = [LM.truncate_event(e) for e in new_events if e["event"].startswith("history_transfer_")]
        info["short_request_count_before"] = short_requests_before
        info["short_request_count_after_recovery"] = len(LM.request_events(self.tail.events, short_id))
        info["long_request_count_before"] = long_requests_before
        info["long_request_count_after_recovery"] = len(LM.request_events(self.tail.events, long_id))
        time.sleep(1.0)
        info["activation_after"] = self.activate("post replace")
        early_click = self.press("Short Session")
        time.sleep(0.4)
        early_ok, early_sec = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 4", timeout=10)
        info["early_click_short"] = {"press": early_click, "ax_answer4": early_ok, "sec": early_sec}
        tree_after = LM.discover_tree(self.proc.pid, self.before_webkit)
        info["process_tree_after_recovery"] = [{"role": p["role"], "pid": p["pid"]} for p in tree_after]
        info["gpu_pids_after_recovery"] = [p["pid"] for p in tree_after if p["role"] == "webkit_gpu"]
        info["webcontent_pids_after_recovery"] = [p["pid"] for p in tree_after if p["role"] == "webkit_webcontent"]
        print(f"[release] B1 replace: wc={wc_before}->{info['webcontent_pids_after_recovery']} "
              f"appeared={info['new_webcontent_appeared_sec']}s AX recovered={info['ax_short_answer4_sec_from_kill']}s "
              f"gpu={gpu_before}->{info['gpu_pids_after_recovery']}", flush=True)
        replace_t0 = time.time()
        info["trajectory_t0_epoch"] = round(replace_t0, 3)
        replace_times = [float(x) for x in args.replace_trajectory.split(",") if x.strip()]
        traj = self.trajectory(replace_times, replace_t0, "post_replace")
        info["trajectory"] = traj
        info["final_snapshot"] = traj[-1]["snapshot"] if traj else None
        info["final_total_mib"] = traj[-1]["total_mib"] if traj else None
        # late operability on the replacement WebContent
        late = {}
        late["click_short"] = self.press("Short Session")
        time.sleep(0.3)
        late["ax_short_answer4"] = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 4", timeout=10)[0]
        late["click_long"] = self.press("Long Session")
        time.sleep(3.0)
        ok_long, sec_long = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 10000", timeout=20)
        late["ax_long_answer10000"] = ok_long
        late["ax_long_answer10000_sec"] = sec_long
        late["long_request_count"] = len(LM.request_events(self.tail.events, long_id))
        late["click_short_again"] = self.press("Short Session")
        time.sleep(1.0)
        ok_short, sec_short = ax_wait_text(self.helper_bin, self.proc.pid, "Answer 4", timeout=15)
        late["ax_short_answer4_again"] = ok_short
        late["ax_short_answer4_again_sec"] = sec_short
        late["short_request_count"] = len(LM.request_events(self.tail.events, short_id))
        late["process_tree"] = [{"role": p["role"], "pid": p["pid"]} for p in LM.discover_tree(self.proc.pid, self.before_webkit)]
        info["late_usability"] = late
        print(f"[release] B1 300s: total={info['final_total_mib']} MiB roles={traj[-1]['by_role_mib']} late_long={ok_long} late_short={ok_short}", flush=True)
        return info


# --------------------------------------------------------------------------- main

def describe_binary(path: pathlib.Path) -> dict:
    sha = subprocess.run(["shasum", "-a", "256", str(path)], capture_output=True, text=True, check=False).stdout.split()
    stat = path.stat()
    version_out = ""
    try:
        res = subprocess.run([str(path), "--version"], capture_output=True, text=True, timeout=10, check=False)
        version_out = (res.stdout + res.stderr).strip()[:300]
        version_out += f" rc={res.returncode}"
    except Exception as exc:  # noqa: BLE001
        version_out = f"error {exc!r}"
    return {
        "path": str(path),
        "sha256": sha[0] if sha else None,
        "size_bytes": stat.st_size,
        "mtime_iso": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(stat.st_mtime)),
        "version_probe": version_out,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--samples", type=int, default=1)
    parser.add_argument("--messages", type=int, default=10000)
    parser.add_argument("--short-messages", type=int, default=4)
    parser.add_argument("--scroll-pages", type=int, default=30)
    parser.add_argument("--wheel-count", type=int, default=20)
    parser.add_argument("--wheel-delta", type=int, default=600)
    parser.add_argument("--batch-pause", type=float, default=0.35)
    parser.add_argument("--max-scroll-batches", type=int, default=400)
    parser.add_argument("--import-timeout", type=float, default=420.0)
    parser.add_argument("--baseline-trajectory", default="0,10,30,60,120,180,240,300")
    parser.add_argument("--replace-trajectory", default="0,5,10,30,60,120,180,240,300")
    parser.add_argument("--futureos-bin", default=None)
    parser.add_argument("--json-out", default=None)
    parser.add_argument("--template-from", default=None, help="reuse an already-imported fixture template directory")
    parser.add_argument("--keep-temp", action="store_true")
    parser.add_argument("--tmp-root", default=str(SCRIPT_DIR / "tmp"))
    parser.add_argument("--skip-fresh", action="store_true")
    parser.add_argument("--skip-replace", action="store_true")
    args = parser.parse_args()

    worktree_root = SCRIPT_DIR.parents[2]
    futureos_bin = pathlib.Path(args.futureos_bin) if args.futureos_bin else (worktree_root / "target/release/futureos")
    if not futureos_bin.exists():
        raise FileNotFoundError(f"release futureos binary not found at {futureos_bin}; pass --futureos-bin")
    paths = {"futureos_bin": futureos_bin, "worktree_root": worktree_root}

    tmp_root = pathlib.Path(args.tmp_root)
    tmp_root.mkdir(parents=True, exist_ok=True)
    work_dir = pathlib.Path(tempfile.mkdtemp(prefix="tenx-release-memory-", dir=str(tmp_root)))
    helper_bin = LM.compile_helper(work_dir)
    screen_bin = compile_swift(WEBVIEW_NATIVE_DIR / "screen_state.swift", work_dir / "screen_state")
    wake_bin = compile_swift(WEBVIEW_NATIVE_DIR / "wake_display.swift", work_dir / "wake_display")
    caffeinate_bin = pathlib.Path("/usr/bin/caffeinate") if pathlib.Path("/usr/bin/caffeinate").exists() else None
    guard = ScreenGuard(screen_bin, wake_bin, caffeinate_bin)

    before_webkit = set(LM.current_webkit_pids().keys())
    before_futureos = [int(x) for x in subprocess.run(["pgrep", "-x", "futureos"], capture_output=True, text=True, check=False).stdout.split() if x.isdigit()]
    result = {
        "meta": {
            "started_at": LM.now_iso(),
            "script": str(pathlib.Path(__file__).resolve()),
            "work_dir": str(work_dir),
            "binary": describe_binary(futureos_bin),
            "platform": subprocess.run(["uname", "-a"], capture_output=True, text=True, check=False).stdout.strip(),
            "sw_vers": subprocess.run(["sw_vers"], capture_output=True, text=True, check=False).stdout.strip(),
            "cpu": subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True, check=False).stdout.strip(),
            "ncpu": subprocess.run(["sysctl", "-n", "hw.ncpu"], capture_output=True, text=True, check=False).stdout.strip(),
            "frontend": "release build embeds desktop/dist (vite build + streaming worker check); no Vite dev server, no probe",
            "build": {
                "frontend_log": str(SCRIPT_DIR / "results/frontend-build.log"),
                "rust_log": str(SCRIPT_DIR / "results/rust-build.log"),
                "command": "PATH=<rust 1.99.1> FUTURE_VERSION=$(node scripts/version.mjs) cargo build --release -p futureos --features custom-protocol",
            },
            "user_futureos_pids_before": before_futureos,
            "before_webkit_pids": sorted(before_webkit),
        },
        "fresh": None,
        "template": None,
        "samples": [],
    }
    template = None
    template_reused = False
    try:
        screen_initial = guard.unlocked()
        result["meta"]["screen_initial"] = compact_screen(screen_initial)
        result["meta"]["screen_initial_wake_attempts"] = guard.wake_attempts
        if not args.skip_fresh:
            print("[release] fresh empty-start baseline ...", flush=True)
            fresh, fresh_root = LM.measure_fresh(args, helper_bin, paths, work_dir)
            fresh["binary"] = str(futureos_bin)
            result["fresh"] = fresh
            print(f"[release] fresh loaded: total={fresh['snapshot']['total_mib']} MiB roles={fresh['snapshot']['by_role_mib']}", flush=True)
            if not args.keep_temp:
                shutil.rmtree(fresh_root, ignore_errors=True)
        if args.template_from:
            troot = pathlib.Path(args.template_from).resolve()
            conn_threads = LM.query_threads(troot / "future/app/app.db")
            long_thread = next((t for t in conn_threads if t["agent_session_id"] == LM.LONG_SESSION_ID), None)
            short_thread = next((t for t in conn_threads if t["agent_session_id"] == LM.SHORT_SESSION_ID), None)
            if long_thread is None or short_thread is None:
                raise RuntimeError(f"template {troot} missing fixture threads: {conn_threads}")
            template = {"root": str(troot), "fixture": {"reused": True}, "import_seconds": 0,
                        "counts": LM.query_counts(troot / "future/agent/agent.db", troot / "future/app/app.db"),
                        "long_thread": long_thread, "short_thread": short_thread, "reused": True}
            template_reused = True
            print(f"[release] reusing template {troot}", flush=True)
        else:
            print("[release] seeding 10k/4 fixture (legacy import) ...", flush=True)
            template = LM.seed_template(args, helper_bin, paths, work_dir)
            print(f"[release] template import done in {template['import_seconds']} s counts={template.get('counts_after_stop', template.get('counts'))}", flush=True)
        result["template"] = {k: v for k, v in template.items() if k != "root"}
        result["template"]["root"] = template["root"]
        for index in range(args.samples):
            print(f"[release] sample {index + 1}/{args.samples} ...", flush=True)
            experiment = ReleaseExperiment(args, paths, work_dir, helper_bin, guard, screen_bin, before_webkit)
            sample = experiment.run_sample(template)
            result["samples"].append(sample)
        result["finished_at"] = LM.now_iso()
        result["status"] = "ok"
    except Exception as exc:  # noqa: BLE001
        result["status"] = "failed"
        result["error"] = f"{type(exc).__name__}: {exc}"
        result["finished_at"] = LM.now_iso()
        raise
    finally:
        if template and not args.keep_temp and not template_reused:
            shutil.rmtree(pathlib.Path(template["root"]), ignore_errors=True)
        if not args.keep_temp:
            shutil.rmtree(work_dir, ignore_errors=True)
        remaining = sorted(set(LM.current_webkit_pids().keys()) - before_webkit)
        after_futureos = sorted(int(x) for x in subprocess.run(["pgrep", "-x", "futureos"], capture_output=True, text=True, check=False).stdout.split() if x.isdigit())
        result["cleanup"] = {
            "work_dir_removed": not args.keep_temp and not work_dir.exists(),
            "template_removed": template is None or template_reused or args.keep_temp or not pathlib.Path(template["root"]).exists(),
            "new_webkit_pids_remaining": remaining,
            "user_webkit_pids_untouched": sorted(before_webkit),
            "user_futureos_pids_before": before_futureos,
            "futureos_pids_after": after_futureos,
            "user_futureos_still_alive": all(p in after_futureos for p in before_futureos),
            "wake_attempts_total": guard.wake_attempts,
        }
        if args.json_out:
            out_path = pathlib.Path(args.json_out)
            out_path.parent.mkdir(parents=True, exist_ok=True)
            out_path.write_text(json.dumps(result, ensure_ascii=False, indent=2))
    print(json.dumps({"status": result.get("status"), "cleanup": result.get("cleanup")}, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
