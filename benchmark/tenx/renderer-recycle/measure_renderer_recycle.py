#!/usr/bin/env python3
"""Isolated release-desktop verification of automatic WebContent recycling.

Uses the same controlled 10k / 4-message fixture and native Accessibility /
WindowServer CGEvent wheel interaction as benchmark/tenx/release-memory. The
change under test is the product path: open Long Session, scroll through 20
older pages, press Short Session, and let the renderer-side trigger ask the
Tauri main process to replace this app's own WebContent process once.

Evidence collected:
  * before/after owned process-tree footprints and holders (vmmap)
  * desktop.log `renderer_recycle_*` events (single kill, new PID, recovery)
  * AX text for Short recovery and Long/Short operability after recovery
  * desktop.log history requests before and after the replacement
  * user's pre-existing futureos / WebKit processes left alive and unchanged

Only writes under benchmark/tenx/renderer-recycle/tmp and results (gitignored).
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent


def load_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


RR = load_module("tenx_release_memory", SCRIPT_DIR.parent / "release-memory" / "measure_release_memory.py")
LM = sys.modules["tenx_long_memory"]
WEBVIEW_NATIVE_DIR = SCRIPT_DIR.parent / "webview-native"


def recycle_events(events: list[dict]) -> list[dict]:
    return [e for e in events if e["event"].startswith("renderer_recycle_")]


def serialize_recycle_event(event: dict) -> dict:
    return {
        "timestamp": event.get("timestamp"),
        "event": event["event"],
        "fields": {k: v for k, v in event.get("fields", {}).items() if k not in ("message",)},
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--futureos-bin", default=None)
    parser.add_argument("--scroll-pages", type=int, default=20)
    parser.add_argument("--wheel-count", type=int, default=20)
    parser.add_argument("--wheel-delta", type=int, default=600)
    parser.add_argument("--batch-pause", type=float, default=0.35)
    parser.add_argument("--max-scroll-batches", type=int, default=400)
    parser.add_argument("--post-trajectory", default="0,5,10,30,60")
    parser.add_argument("--cooldown-scroll-pages", type=int, default=10)
    parser.add_argument("--import-timeout", type=float, default=400.0)
    parser.add_argument("--messages", type=int, default=10000)
    parser.add_argument("--short-messages", type=int, default=4)
    parser.add_argument("--template-from", default=None)
    parser.add_argument("--keep-temp", action="store_true")
    parser.add_argument("--tmp-root", default=str(SCRIPT_DIR / "tmp"))
    parser.add_argument("--json-out", default=str(SCRIPT_DIR / "results" / "renderer-recycle.json"))
    args = parser.parse_args()

    worktree_root = SCRIPT_DIR.parents[2]
    futureos_bin = pathlib.Path(args.futureos_bin) if args.futureos_bin else (worktree_root / "target/release/futureos")
    if not futureos_bin.exists():
        raise FileNotFoundError(f"futureos binary not found at {futureos_bin}; pass --futureos-bin")
    paths = {"futureos_bin": futureos_bin, "worktree_root": worktree_root}

    tmp_root = pathlib.Path(args.tmp_root)
    tmp_root.mkdir(parents=True, exist_ok=True)
    work_dir = pathlib.Path(tempfile.mkdtemp(prefix="tenx-renderer-recycle-", dir=str(tmp_root)))
    helper_bin = LM.compile_helper(work_dir)
    screen_bin = RR.compile_swift(WEBVIEW_NATIVE_DIR / "screen_state.swift", work_dir / "screen_state")
    wake_bin = RR.compile_swift(WEBVIEW_NATIVE_DIR / "wake_display.swift", work_dir / "wake_display")
    caffeinate_bin = pathlib.Path("/usr/bin/caffeinate") if pathlib.Path("/usr/bin/caffeinate").exists() else None
    guard = RR.ScreenGuard(screen_bin, wake_bin, caffeinate_bin)

    before_webkit = set(LM.current_webkit_pids().keys())
    before_futureos = sorted(int(x) for x in subprocess.run(
        ["pgrep", "-x", "futureos"], capture_output=True, text=True, check=False).stdout.split() if x.isdigit())
    before_futureos_details = {}
    for pid in before_futureos:
        try:
            before_futureos_details[str(pid)] = LM.holder_profile(pid)
        except Exception as exc:  # noqa: BLE001
            before_futureos_details[str(pid)] = {"error": repr(exc)}

    result = {
        "meta": {
            "started_at": LM.now_iso(),
            "script": str(pathlib.Path(__file__).resolve()),
            "work_dir": str(work_dir),
            "binary": RR.describe_binary(futureos_bin),
            "platform": subprocess.run(["uname", "-a"], capture_output=True, text=True, check=False).stdout.strip(),
            "sw_vers": subprocess.run(["sw_vers"], capture_output=True, text=True, check=False).stdout.strip(),
            "cpu": subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True, check=False).stdout.strip(),
            "ncpu": subprocess.run(["sysctl", "-n", "hw.ncpu"], capture_output=True, text=True, check=False).stdout.strip(),
            "frontend": "release build embeds desktop/dist (vite build + streaming worker check); no Vite dev server/probe. Trigger verified via main-process desktop.log events + AX recovery.",
            "user_futureos_pids_before": before_futureos,
            "user_futureos_profiles_before": before_futureos_details,
            "before_webkit_pids": sorted(before_webkit),
        },
        "template": None,
        "phases": {},
        "status": "failed",
    }

    template = None
    caffeinate_proc = None
    proc = None
    info = None
    tail = None
    owned_pids: set[int] = set()
    sample_root = work_dir / "sample-1"
    cleanup: dict = {}
    try:
        screen_initial = guard.unlocked()
        result["meta"]["screen_initial"] = RR.compact_screen(screen_initial)
        result["meta"]["screen_initial_wake_attempts"] = guard.wake_attempts

        template_dir = pathlib.Path(args.template_from).resolve() if args.template_from else (tmp_root / "template")
        if template_dir.exists():
            threads = LM.query_threads(template_dir / "future/app/app.db")
            long_thread = next((t for t in threads if t["agent_session_id"] == LM.LONG_SESSION_ID), None)
            short_thread = next((t for t in threads if t["agent_session_id"] == LM.SHORT_SESSION_ID), None)
            if long_thread is None or short_thread is None:
                raise RuntimeError(f"template {template_dir} missing fixture threads: {threads}")
            template = {
                "root": str(template_dir), "reused": True, "import_seconds": 0,
                "counts": LM.query_counts(template_dir / "future/agent/agent.db", template_dir / "future/app/app.db"),
                "counts_after_stop": LM.query_counts(template_dir / "future/agent/agent.db", template_dir / "future/app/app.db"),
                "long_thread": long_thread, "short_thread": short_thread,
            }
            print(f"[recycle] reusing template {template_dir}", flush=True)
        else:
            print("[recycle] seeding 10k/4 fixture (legacy import) ...", flush=True)
            template = LM.seed_template(args, helper_bin, paths, work_dir)
            seeded_root = pathlib.Path(template["root"])
            if seeded_root != template_dir:
                if template_dir.exists():
                    shutil.rmtree(template_dir)
                shutil.move(str(seeded_root), str(template_dir))
            template["root"] = str(template_dir)
            print(f"[recycle] template ready in {template.get('import_seconds')} s at {template_dir}", flush=True)
        result["template"] = {
            "root": template["root"], "reused": template.get("reused", False),
            "import_seconds": template.get("import_seconds"),
            "counts": template.get("counts"),
            "counts_after_stop": template.get("counts_after_stop"),
        }

        LM.copy_template(pathlib.Path(template["root"]), sample_root)
        long_id = template["long_thread"]["id"]
        short_id = template["short_thread"]["id"]
        result["long_thread_id"] = long_id
        result["short_thread_id"] = short_id
        caffeinate_proc = LM.start_caffeinate(1800)
        port = LM.free_port()
        result["port"] = port

        proc, info = LM.launch_app(sample_root, futureos_bin, port, work_dir / "sample-initial.out")
        tail = LM.TailReader(sample_root / "future/app/logs")
        launch_epoch = time.time()
        LM.wait_ready(tail, proc, info["log_path"], timeout=60)
        result["embedded_ready_sec"] = round(time.time() - launch_epoch, 2)
        result["window"] = LM.wait_window(helper_bin, proc.pid, timeout=40)
        marker = LM.wait_ui_text(helper_bin, proc.pid, ["Long Session", "Short Session"], timeout=40)
        if marker is None:
            raise RuntimeError("release desktop UI did not expose fixture conversations over AX")
        result["ui_marker"] = marker
        result["ui_marker_elapsed_sec"] = round(time.time() - launch_epoch, 2)
        class Ctx(RR.ReleaseExperiment):
            def __init__(self):
                self.guard = guard
                self.helper_bin = helper_bin
                self.proc = proc
                self.screen_bin = screen_bin

        ctx = Ctx()
        result["initial_activation"] = ctx.activate("initial launch")
        time.sleep(1.0)

        def press(title: str) -> dict:
            deadline = time.time() + 15.0
            last_error = None
            while time.time() < deadline:
                try:
                    return ctx.press(title)
                except RuntimeError as exc:
                    last_error = exc
                    time.sleep(0.5)
            raise last_error

        # ---------------- open Long Session ----------------
        open_phase = {"open_press": press("Long Session")}
        LM.wait_history_ready(tail, proc, long_id, timeout=30)
        LM.wait_history_quiet(tail, proc, long_id, quiet_seconds=3.0, timeout=30)
        time.sleep(5.0)
        ax_open_ok, ax_open_sec = RR.ax_wait_text(helper_bin, proc.pid, "Answer 10000", timeout=15)
        open_tree = LM.discover_tree(proc.pid, before_webkit)
        owned_pids = {int(p["pid"]) for p in open_tree}
        open_snapshot = RR.sample_tree_ext(proc.pid, before_webkit, repeats=3, holders=True, owned_pids=owned_pids)
        open_phase.update({
            "ax_answer_10000": ax_open_ok,
            "ax_answer_10000_sec": ax_open_sec,
            "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in open_tree],
            "owned_pids": sorted(owned_pids),
            "by_role_mib": open_snapshot["by_role_mib"],
            "total_mib": open_snapshot["total_mib"],
            "snapshot": open_snapshot,
            "epoch": round(time.time(), 3),
        })
        result["phases"]["open"] = open_phase
        print(f"[recycle] open: total={open_snapshot['total_mib']} roles={open_snapshot['by_role_mib']} ax={ax_open_ok}", flush=True)
        if not ax_open_ok:
            raise RuntimeError("Long Session did not render Answer 10000")

        # ---------------- native wheel scroll: +N older pages ----------------
        initial_older = LM.older_page_events(tail.events, long_id)
        target_older = len(initial_older) + args.scroll_pages
        scroll_started = time.time()
        batches = 0
        attempts = 0
        scroll_errors = []
        wheel_log = []
        completion_log = []
        while len(LM.older_page_events(tail.events, long_id)) < target_older and attempts < args.max_scroll_batches * 3:
            attempts += 1
            before_screen = guard.unlocked()
            if before_screen.get("frontmostPid") != proc.pid:
                LM.helper(helper_bin, "activate", proc.pid, check=False)
                time.sleep(0.2)
            wheel_started = time.time()
            res = LM.helper(helper_bin, "wheel", proc.pid, args.wheel_count, args.wheel_delta, check=False)
            try:
                parsed = json.loads(res.stdout.strip().splitlines()[-1]) if res.stdout.strip() else {}
            except (json.JSONDecodeError, IndexError):
                parsed = {"raw": res.stdout.strip()[:300]}
            entry = {
                "batch": batches + 1, "attempt": attempts, "epoch": round(wheel_started, 3),
                "duration_sec": round(time.time() - wheel_started, 3), "pid": proc.pid,
                "rc": res.returncode, "parsed": parsed, "stderr": (res.stderr or "").strip()[:200],
                "screen_before": RR.compact_screen(before_screen),
            }
            wheel_log.append(entry)
            ok = res.returncode == 0 and parsed.get("frontmost") == proc.pid
            if not ok:
                scroll_errors.append(entry)
                LM.helper(helper_bin, "activate", proc.pid, check=False)
                time.sleep(0.5)
                continue
            batches += 1
            before_count = len(LM.older_page_events(tail.events, long_id))
            deadline = time.time() + 3.0
            while time.time() < deadline:
                tail.poll()
                if len(LM.older_page_events(tail.events, long_id)) > before_count:
                    break
                time.sleep(0.15)
            time.sleep(args.batch_pause)
            completed = len(LM.older_page_events(tail.events, long_id)) - len(initial_older)
            completion_log.append({"batch": batches, "elapsed_sec": round(time.time() - scroll_started, 2),
                                   "completed_new_pages": completed})
        scroll_elapsed = time.time() - scroll_started
        final_older = LM.older_page_events(tail.events, long_id)
        achieved_pages = len(final_older) - len(initial_older)
        if achieved_pages < args.scroll_pages:
            raise RuntimeError(f"scroll only achieved {achieved_pages}/{args.scroll_pages} older pages after {attempts} attempts")
        time.sleep(3.0)
        scroll_screen = guard.unlocked()
        scroll_snapshot = RR.sample_tree_ext(proc.pid, before_webkit, repeats=3, holders=True, owned_pids=owned_pids)
        tree_before_trigger = LM.discover_tree(proc.pid, before_webkit)
        wc_before = [p["pid"] for p in tree_before_trigger if p["role"] == "webkit_webcontent"]
        gpu_before = [p["pid"] for p in tree_before_trigger if p["role"] == "webkit_gpu"]
        result["phases"]["scroll"] = {
            "driver": "native WindowServer CGEvent wheel via ax_helper (units=pixel, count=%d, delta=%d)" % (
                args.wheel_count, args.wheel_delta),
            "scroll_elapsed_sec": round(scroll_elapsed, 2),
            "batches": batches,
            "attempts": attempts,
            "target_new_pages": args.scroll_pages,
            "achieved_new_pages": achieved_pages,
            "older_before_cursors": [e["span"].get("before") for e in final_older],
            "scroll_errors": scroll_errors,
            "wheel_log": wheel_log,
            "completion_log": completion_log,
            "screen": RR.compact_screen(scroll_screen),
            "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in tree_before_trigger],
            "gpu_pids_before": gpu_before,
            "webcontent_pids_before": wc_before,
            "by_role_mib": scroll_snapshot["by_role_mib"],
            "total_mib": scroll_snapshot["total_mib"],
            "snapshot": scroll_snapshot,
            "epoch": round(time.time(), 3),
        }
        result["phases"]["before_trigger"] = {
            "by_role_mib": scroll_snapshot["by_role_mib"],
            "total_mib": scroll_snapshot["total_mib"],
            "snapshot": scroll_snapshot,
            "epoch": round(time.time(), 3),
        }
        print(f"[recycle] before trigger: pages=+{achieved_pages} batches={batches} errors={len(scroll_errors)} "
              f"total={scroll_snapshot['total_mib']} roles={scroll_snapshot['by_role_mib']} wc={wc_before}", flush=True)
        if len(wc_before) != 1:
            raise RuntimeError(f"expected exactly one owned WebContent PID before trigger, got {wc_before}")
        old_wc = wc_before[0]

        # ---------------- switch to Short: expect one automatic recycle ----------------
        tail.poll()
        event_cursor = len(tail.events)
        short_requests_before = len(LM.request_events(tail.events, short_id))
        long_requests_before = len(LM.request_events(tail.events, long_id))
        press_epoch = time.time()
        switch_phase = {"switch_press": press("Short Session"), "press_epoch": round(press_epoch, 3)}
        kill_event = None
        recovered_event = None
        skipped_events: list[dict] = []
        fallback_events: list[dict] = []
        kill_seen_epoch = None
        recovered_seen_epoch = None
        deadline = time.time() + 20.0
        while time.time() < deadline:
            tail.poll()
            new_events = recycle_events(tail.events[event_cursor:])
            for ev in new_events:
                name = ev["event"]
                if name == "renderer_recycle_kill" and kill_event is None:
                    kill_event = ev
                    kill_seen_epoch = time.time()
                elif name == "renderer_recycle_recovered" and recovered_event is None:
                    recovered_event = ev
                    recovered_seen_epoch = time.time()
                elif name == "renderer_recycle_skipped":
                    skipped_events.append(ev)
                elif name in ("renderer_recycle_fallback_reload", "renderer_recycle_reload_error", "renderer_recycle_failed"):
                    fallback_events.append(ev)
            if kill_event is not None and recovered_event is not None:
                break
            if proc.poll() is not None:
                raise RuntimeError(f"isolated futureos exited during recycle rc={proc.returncode}")
            time.sleep(0.05)
        switch_phase["tail_poll_seconds_to_kill"] = round(kill_seen_epoch - press_epoch, 3) if kill_seen_epoch else None
        switch_phase["tail_poll_seconds_to_recovered"] = round(recovered_seen_epoch - press_epoch, 3) if recovered_seen_epoch else None
        switch_phase["recycle_events_all_since_press"] = [serialize_recycle_event(e) for e in recycle_events(tail.events[event_cursor:])]
        switch_phase["kill_event"] = serialize_recycle_event(kill_event) if kill_event else None
        switch_phase["recovered_event"] = serialize_recycle_event(recovered_event) if recovered_event else None
        switch_phase["skipped_events"] = [serialize_recycle_event(e) for e in skipped_events]
        switch_phase["fallback_events"] = [serialize_recycle_event(e) for e in fallback_events]
        if kill_event is None:
            # Dump last desktop log tail for diagnostics.
            log_dir = sample_root / "future/app/logs"
            dump = []
            for p in sorted(log_dir.glob("desktop.log*")):
                if not p.name.endswith(".lock"):
                    dump.append({"file": p.name, "tail": p.read_text(errors="replace")[-6000:]})
            switch_phase["desktop_log_tail"] = dump
            result["phases"]["switch"] = switch_phase
            raise RuntimeError("no renderer_recycle_kill event after switching Long -> Short")
        if recovered_event is None:
            result["phases"]["switch"] = switch_phase
            raise RuntimeError("renderer_recycle_kill logged but no renderer_recycle_recovered event within 20 s")

        logged_old_pid = kill_event["fields"].get("old_pid")
        logged_new_pid = recovered_event["fields"].get("new_pid")
        switch_phase["logged_old_pid"] = logged_old_pid
        switch_phase["logged_new_pid"] = logged_new_pid
        old_dead_epoch = time.time()
        while LM.pid_alive(old_wc) and time.time() - old_dead_epoch < 5:
            time.sleep(0.05)
        switch_phase["old_wc_alive_after_recovery"] = LM.pid_alive(old_wc)
        switch_phase["old_wc_was_logged_old_pid"] = (logged_old_pid == old_wc)
        # AX: Short Session content must render in the replacement WebContent.
        ax_recovered_ok, ax_recovered_sec_from_now = RR.ax_wait_text(helper_bin, proc.pid, "Answer 4", timeout=20)
        # Recompute from the original press epoch for a comparable recovery time.
        recovered_epoch = time.time() if ax_recovered_ok else None
        switch_phase.update({
            "ax_short_answer4_recovered": ax_recovered_ok,
            "ax_short_answer4_sec_from_press": round(recovered_epoch - press_epoch, 3) if recovered_epoch else None,
            "ax_wait_after_log_sec": ax_recovered_sec_from_now,
            "ax_short_answer4_epoch": round(recovered_epoch, 3) if recovered_epoch else None,
        })
        if not ax_recovered_ok:
            result["phases"]["switch"] = switch_phase
            raise RuntimeError("Short Session did not recover (AX 'Answer 4' missing) after automatic recycle")
        tree_after = LM.discover_tree(proc.pid, before_webkit)
        wc_after = [p["pid"] for p in tree_after if p["role"] == "webkit_webcontent"]
        gpu_after = [p["pid"] for p in tree_after if p["role"] == "webkit_gpu"]
        switch_phase.update({
            "process_tree_after_recovery": [{"role": p["role"], "pid": p["pid"]} for p in tree_after],
            "webcontent_pids_after": wc_after,
            "gpu_pids_after": gpu_after,
            "new_wc_appeared_and_matches_log": (logged_new_pid in wc_after),
            "main_pid_unchanged": (proc.pid == proc.pid and proc.poll() is None),
            "main_pid": proc.pid,
            "gpu_pid_unchanged": (gpu_before == gpu_after),
            "new_webcontent_appeared_sec_from_press": round(
                (recovered_seen_epoch - press_epoch), 3) if recovered_seen_epoch else None,
            "recovered_elapsed_ms_logged": recovered_event["fields"].get("elapsed_ms"),
            "fallback_reload_logged": recovered_event["fields"].get("fallback_reload"),
            "ax_sidebar_long": RR.ax_has_text(helper_bin, proc.pid, "Long Session"),
            "ax_sidebar_short": RR.ax_has_text(helper_bin, proc.pid, "Short Session"),
            "tail_poll_epoch": round(time.time(), 3),
        })
        if logged_new_pid not in wc_after:
            result["phases"]["switch"] = switch_phase
            raise RuntimeError(f"logged new WebContent {logged_new_pid} not in live tree {wc_after}")
        if len(wc_after) != 1:
            raise RuntimeError(f"expected exactly one WebContent after recovery, got {wc_after}")
        if gpu_before != gpu_after:
            raise RuntimeError(f"GPU process changed across recycle: {gpu_before} -> {gpu_after}")
        print(f"[recycle] automatic recycle: old_wc={logged_old_pid} -> new_wc={logged_new_pid} "
              f"tail_elapsed={recovered_seen_epoch - press_epoch:.2f}s "
              f"AX recovered from press={switch_phase['ax_short_answer4_sec_from_press']}s "
              f"fallback_reload={recovered_event['fields'].get('fallback_reload')}", flush=True)

        # ---------------- post-recovery memory trajectory ----------------
        owned_after = (owned_pids - {int(old_wc)}) | {int(logged_new_pid)}
        traj = []
        t0 = recovered_epoch if recovered_epoch is not None else time.time()
        times = [float(x) for x in args.post_trajectory.split(",") if x.strip()]
        for offset in sorted(set(times)):
            target = t0 + offset
            wait = target - time.time()
            if wait > 0:
                time.sleep(wait)
            screen_before = guard.unlocked()
            started = time.time()
            is_end = offset == max(times)
            snap = RR.sample_tree_ext(proc.pid, before_webkit, repeats=3 if is_end else 1, holders=is_end,
                                      owned_pids=owned_after)
            entry = {
                "label": f"post_recycle_{offset:g}s",
                "offset_sec": offset,
                "actual_elapsed_sec": round(started - t0, 2),
                "sample_seconds": round(time.time() - started, 2),
                "screen_before": RR.compact_screen(screen_before),
                "process_tree": [{"role": p["role"], "pid": p["pid"], "footprint_mib": p["footprint_mib"],
                                  "peak_mib": p["peak_mib"], "rss_mib": p["rss_mib"]} for p in snap["processes"]],
                "by_role_mib": snap["by_role_mib"],
                "total_mib": snap["total_mib"],
                "snapshot": snap,
            }
            traj.append(entry)
            print(f"[recycle] post {offset:>4g}s actual={started - t0:5.1f}s total={snap['total_mib']} MiB "
                  f"roles={snap['by_role_mib']}", flush=True)
        switch_phase["trajectory"] = traj
        switch_phase["final_snapshot"] = traj[-1]["snapshot"] if traj else None
        switch_phase["final_total_mib"] = traj[-1]["total_mib"] if traj else None
        switch_phase["final_by_role_mib"] = traj[-1]["by_role_mib"] if traj else None
        result["phases"]["switch"] = switch_phase

        # ---------------- operability + cooldown + persistence ----------------
        tail.poll()
        history_events_after_recovery = LM.history_events(tail.events, short_id)
        post_ops = {}
        post_ops["click_long"] = press("Long Session")
        time.sleep(4.0)
        ok_long, sec_long = RR.ax_wait_text(helper_bin, proc.pid, "Answer 10000", timeout=20)
        post_ops["ax_long_answer10000"] = ok_long
        post_ops["ax_long_answer10000_sec"] = sec_long
        post_ops["long_request_count_after"] = len(LM.request_events(tail.events, long_id))
        # The new renderer has a fresh page tracker, so scroll Long through
        # enough older pages again and switch away inside the cooldown window.
        # The main process must log `renderer_recycle_skipped` (cooldown) and
        # must not signal a second WebContent.
        cooldown_scroll = {"target_new_pages": args.cooldown_scroll_pages}
        if args.cooldown_scroll_pages > 0 and ok_long:
            time.sleep(2.0)
            cd_initial = len(LM.older_page_events(tail.events, long_id))
            cd_target = cd_initial + args.cooldown_scroll_pages
            cd_started = time.time()
            cd_attempts = 0
            cd_errors = 0
            while len(LM.older_page_events(tail.events, long_id)) < cd_target and cd_attempts < args.max_scroll_batches * 3:
                cd_attempts += 1
                before_screen = guard.unlocked()
                if before_screen.get("frontmostPid") != proc.pid:
                    LM.helper(helper_bin, "activate", proc.pid, check=False)
                    time.sleep(0.2)
                res = LM.helper(helper_bin, "wheel", proc.pid, args.wheel_count, args.wheel_delta, check=False)
                try:
                    parsed = json.loads(res.stdout.strip().splitlines()[-1]) if res.stdout.strip() else {}
                except (json.JSONDecodeError, IndexError):
                    parsed = {}
                if res.returncode != 0 or parsed.get("frontmost") != proc.pid:
                    cd_errors += 1
                    LM.helper(helper_bin, "activate", proc.pid, check=False)
                    time.sleep(0.5)
                    continue
                before_count = len(LM.older_page_events(tail.events, long_id))
                deadline = time.time() + 3.0
                while time.time() < deadline:
                    tail.poll()
                    if len(LM.older_page_events(tail.events, long_id)) > before_count:
                        break
                    time.sleep(0.15)
                time.sleep(args.batch_pause)
            time.sleep(3.0)
            tail.poll()
            cooldown_scroll.update({
                "attempts": cd_attempts,
                "errors": cd_errors,
                "elapsed_sec": round(time.time() - cd_started, 2),
                "achieved_new_pages": len(LM.older_page_events(tail.events, long_id)) - cd_initial,
            })
            print(f"[recycle] cooldown prep: +{cooldown_scroll['achieved_new_pages']} older pages "
                  f"in {cooldown_scroll['elapsed_sec']}s errors={cd_errors}", flush=True)
        post_ops["cooldown_scroll"] = cooldown_scroll
        cooldown_cursor = len(tail.events)
        post_ops["click_short_again"] = press("Short Session")
        cooldown_deadline = time.time() + 6.0
        while time.time() < cooldown_deadline:
            tail.poll()
            if any(e["event"] == "renderer_recycle_skipped" for e in recycle_events(tail.events[cooldown_cursor:])):
                break
            time.sleep(0.05)
        ok_short, sec_short = RR.ax_wait_text(helper_bin, proc.pid, "Answer 4", timeout=20)
        time.sleep(1.5)
        tail.poll()
        cooldown_events = recycle_events(tail.events[cooldown_cursor:])
        post_ops["ax_short_answer4_again"] = ok_short
        post_ops["ax_short_answer4_again_sec"] = sec_short
        post_ops["short_requests_after_recovery"] = len(LM.request_events(tail.events, short_id))
        post_ops["cooldown_events"] = [serialize_recycle_event(e) for e in cooldown_events]
        post_ops["cooldown_skipped_reason"] = next(
            (e["fields"].get("reason") for e in cooldown_events if e["event"] == "renderer_recycle_skipped"), None)
        post_ops["cooldown_kill_count"] = sum(1 for e in cooldown_events if e["event"] == "renderer_recycle_kill")
        post_ops["short_history_events_since_press"] = [
            LM.truncate_event(e) for e in LM.history_events(tail.events, short_id)
        ]
        post_ops["ax_sidebar_long"] = RR.ax_has_text(helper_bin, proc.pid, "Long Session")
        post_ops["ax_sidebar_short"] = RR.ax_has_text(helper_bin, proc.pid, "Short Session")
        post_ops["screen"] = RR.compact_screen(guard.unlocked())
        post_ops["process_tree"] = [{"role": p["role"], "pid": p["pid"]} for p in LM.discover_tree(proc.pid, before_webkit)]
        post_ops["main_pid_still_alive"] = proc.poll() is None
        post_ops["webcontent_pid_still_same"] = [p["pid"] for p in LM.discover_tree(proc.pid, before_webkit) if p["role"] == "webkit_webcontent"] == wc_after
        history_after = LM.history_events(tail.events, short_id)
        post_ops["short_history_event_count_before_recovery"] = len(history_events_after_recovery)
        post_ops["short_history_event_count_after_ops"] = len(history_after)
        result["phases"]["post_ops"] = post_ops
        print(f"[recycle] post-ops: Long AX={ok_long} Short AX={ok_short} cooldown_reason={post_ops['cooldown_skipped_reason']} "
              f"second_kills={post_ops['cooldown_kill_count']} short_reqs={post_ops['short_requests_after_recovery']}", flush=True)

        # ---------------- user processes / cleanup ----------------
        after_webkit = set(LM.current_webkit_pids().keys())
        result["user_processes_after"] = {
            "futureos_pids": sorted(int(x) for x in subprocess.run(
                ["pgrep", "-x", "futureos"], capture_output=True, text=True, check=False).stdout.split() if x.isdigit()),
            "before_futureos_still_alive": all(LM.pid_alive(p) for p in before_futureos),
            "before_futureos_profiles_after": {
                str(p): LM.holder_profile(p) for p in before_futureos if LM.pid_alive(p)
            },
            "before_webkit_all_still_alive": all(p in after_webkit for p in before_webkit),
            "new_webkit_pids_since_start": sorted(after_webkit - before_webkit),
        }
        result["status"] = "ok"
        result["finished_at"] = LM.now_iso()
        result["duration_sec"] = round(time.time() - launch_epoch, 2)
        post_counts = LM.query_counts(sample_root / "future/agent/agent.db", sample_root / "future/app/app.db")
        result["phases"]["post_ops"]["counts_while_running"] = post_counts
    except Exception as exc:  # noqa: BLE001
        result["error"] = f"{type(exc).__name__}: {exc}"
        result["finished_at"] = LM.now_iso()
        raise
    finally:
        if proc is not None:
            try:
                LM.terminate_app(proc, proc.pid, before_webkit, info)
            except Exception as exc:  # noqa: BLE001
                cleanup["terminate_error"] = repr(exc)
        LM.stop_caffeinate(caffeinate_proc)
        if sample_root.exists():
            try:
                cleanup["counts_after_stop"] = LM.query_counts(
                    sample_root / "future/agent/agent.db", sample_root / "future/app/app.db")
            except Exception as exc:  # noqa: BLE001
                cleanup["counts_after_stop_error"] = repr(exc)
        after_futureos = sorted(int(x) for x in subprocess.run(
            ["pgrep", "-x", "futureos"], capture_output=True, text=True, check=False).stdout.split() if x.isdigit())
        after_webkit = set(LM.current_webkit_pids().keys())
        cleanup.update({
            "work_dir": str(work_dir),
            "work_dir_kept": args.keep_temp and work_dir.exists(),
            "template_dir": str(tmp_root / "template"),
            "template_dir_kept": (tmp_root / "template").exists(),
            "futureos_pids_after": after_futureos,
            "user_futureos_still_alive": all(p in after_futureos for p in before_futureos),
            "user_webkit_still_alive": all(p in after_webkit for p in before_webkit),
            "new_webkit_pids_remaining": sorted(after_webkit - before_webkit),
            "wake_attempts_total": guard.wake_attempts,
            "sample_root": str(sample_root),
        })
        result["cleanup"] = cleanup
        if not args.keep_temp:
            shutil.rmtree(work_dir, ignore_errors=True)
            cleanup["work_dir_kept"] = False
        out_path = pathlib.Path(args.json_out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(result, ensure_ascii=False, indent=2))
        print(f"[recycle] result written to {out_path}", flush=True)
        print(json.dumps({"status": result.get("status"), "error": result.get("error"), "cleanup": cleanup},
                         ensure_ascii=False, indent=2), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
