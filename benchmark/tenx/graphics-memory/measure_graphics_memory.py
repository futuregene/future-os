#!/usr/bin/env python3
"""Isolated release-desktop graphics-memory experiment (native wheel, 10k fixture).

Launched the production release desktop (embedded desktop/dist, no Vite, no
probe) under an isolated HOME/FUTURE_HOME and random agent port. Opens the
10,000-message Long Session over AX, scrolls up 30 older history pages with
native WindowServer CGEvent wheel batches, records process-tree footprints
(total / main / WebContent / GPU / Networking / watchdog) at 10/20/30 pages,
then stays on Long and samples the high-water tree over 0..300 s. At the end it
switches to Short to record post-switch values and verifies AX operability.

All measurements use vmmap -summary physical footprint. vmmap holder profiles
(regions and malloc zones) are captured at open/scroll/final. Only the
benchmark's own temporary directory, sample copy and processes are touched.
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import os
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


def sample_owned(main_pid: int, before_webkit: set[int], owned_pids: set[int], repeats: int = 1,
                 holders: bool = False) -> dict:
    return RR.sample_tree_ext(
        main_pid, before_webkit, repeats=repeats, holders=holders,
        holder_roles=("futureos_main", "webkit_webcontent", "webkit_gpu"),
        owned_pids=owned_pids,
    )


def trajectory_point(main_pid: int, before_webkit: set[int], owned_pids: set[int], label: str, offset: float,
                     t0: float, guard, end: bool = False) -> dict:
    target = t0 + offset
    wait = target - time.time()
    if wait > 0:
        time.sleep(wait)
    screen_before = guard.unlocked()
    started = time.time()
    snap = sample_owned(main_pid, before_webkit, owned_pids, repeats=3 if end else 1, holders=end)
    entry = {
        "label": f"{label}_{offset:g}s",
        "offset_sec": offset,
        "actual_elapsed_sec": round(started - t0, 2),
        "sample_seconds": round(time.time() - started, 2),
        "repeats": 3 if end else 1,
        "screen_before": RR.compact_screen(screen_before),
        "process_tree": [
            {"role": p["role"], "pid": p["pid"], "footprint_mib": p["footprint_mib"],
             "peak_mib": p["peak_mib"], "rss_mib": p["rss_mib"]}
            for p in snap["processes"]
        ],
        "by_role_mib": snap["by_role_mib"],
        "total_mib": snap["total_mib"],
        "snapshot": snap,
    }
    print(f"[graphics] {label} {offset:>5g}s actual={started - t0:6.1f}s "
          f"total={snap['total_mib']} roles={snap['by_role_mib']}", flush=True)
    return entry


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--label", default="run")
    parser.add_argument("--futureos-bin", default=None)
    parser.add_argument("--scroll-pages", type=int, default=30)
    parser.add_argument("--wheel-count", type=int, default=20)
    parser.add_argument("--wheel-delta", type=int, default=600)
    parser.add_argument("--batch-pause", type=float, default=0.35)
    parser.add_argument("--max-scroll-batches", type=int, default=400)
    parser.add_argument("--long-trajectory", default="0,10,20,30,40,50,60,70,80,90,100,110,120,150,180,210,240,270,300")
    parser.add_argument("--short-trajectory", default="2,5,10,30,60")
    parser.add_argument("--import-timeout", type=float, default=420.0)
    parser.add_argument("--messages", type=int, default=10000)
    parser.add_argument("--short-messages", type=int, default=4)
    parser.add_argument("--template-from", default=None)
    parser.add_argument("--keep-temp", action="store_true")
    parser.add_argument("--tmp-root", default=str(SCRIPT_DIR / "tmp"))
    parser.add_argument("--json-out", default=str(SCRIPT_DIR / "results" / "run.json"))
    args = parser.parse_args()

    worktree_root = SCRIPT_DIR.parents[2]
    futureos_bin = pathlib.Path(args.futureos_bin) if args.futureos_bin else (worktree_root / "target/release/futureos")
    if not futureos_bin.exists():
        raise FileNotFoundError(f"futureos binary not found at {futureos_bin}")
    paths = {"futureos_bin": futureos_bin, "worktree_root": worktree_root}

    tmp_root = pathlib.Path(args.tmp_root)
    tmp_root.mkdir(parents=True, exist_ok=True)
    work_dir = pathlib.Path(tempfile.mkdtemp(prefix="tenx-graphics-memory-", dir=str(tmp_root)))
    helper_bin = LM.compile_helper(work_dir)
    screen_bin = RR.compile_swift(WEBVIEW_NATIVE_DIR / "screen_state.swift", work_dir / "screen_state")
    wake_bin = RR.compile_swift(WEBVIEW_NATIVE_DIR / "wake_display.swift", work_dir / "wake_display")
    caffeinate_bin = pathlib.Path("/usr/bin/caffeinate") if pathlib.Path("/usr/bin/caffeinate").exists() else None
    guard = RR.ScreenGuard(screen_bin, wake_bin, caffeinate_bin)

    before_webkit = set(LM.current_webkit_pids().keys())
    before_futureos = sorted(int(x) for x in subprocess.run(
        ["pgrep", "-x", "futureos"], capture_output=True, text=True, check=False).stdout.split() if x.isdigit())
    result = {
        "meta": {
            "label": args.label,
            "started_at": LM.now_iso(),
            "script": str(pathlib.Path(__file__).resolve()),
            "work_dir": str(work_dir),
            "binary": RR.describe_binary(futureos_bin),
            "platform": subprocess.run(["uname", "-a"], capture_output=True, text=True, check=False).stdout.strip(),
            "sw_vers": subprocess.run(["sw_vers"], capture_output=True, text=True, check=False).stdout.strip(),
            "cpu": subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"], capture_output=True, text=True, check=False).stdout.strip(),
            "ncpu": subprocess.run(["sysctl", "-n", "hw.ncpu"], capture_output=True, text=True, check=False).stdout.strip(),
            "frontend": "release build embeds desktop/dist; no Vite dev server or probe",
            "user_futureos_pids_before": before_futureos,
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
            print(f"[graphics] reusing template {template_dir}", flush=True)
        else:
            print("[graphics] seeding 10k/4 fixture (legacy import) ...", flush=True)
            template = LM.seed_template(args, helper_bin, paths, work_dir)
            seeded_root = pathlib.Path(template["root"])
            if seeded_root != template_dir:
                if template_dir.exists():
                    shutil.rmtree(template_dir)
                shutil.move(str(seeded_root), str(template_dir))
            template["root"] = str(template_dir)
            print(f"[graphics] template ready in {template.get('import_seconds')} s at {template_dir}", flush=True)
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
        caffeinate_proc = LM.start_caffeinate(2400)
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
        open_snapshot = sample_owned(proc.pid, before_webkit, owned_pids, repeats=3, holders=True)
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
        print(f"[graphics] open: total={open_snapshot['total_mib']} roles={open_snapshot['by_role_mib']} ax={ax_open_ok}", flush=True)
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
        checkpoint_targets = sorted({max(1, args.scroll_pages * k // 3) for k in (1, 2, 3)})
        checkpoints = []
        next_checkpoint_index = 0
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
            while next_checkpoint_index < len(checkpoint_targets) and completed >= checkpoint_targets[next_checkpoint_index]:
                cp_pages = checkpoint_targets[next_checkpoint_index]
                cp_started = time.time()
                cp_snapshot = sample_owned(proc.pid, before_webkit, owned_pids, repeats=1, holders=False)
                checkpoints.append({
                    "pages_requested": cp_pages,
                    "elapsed_sec": round(time.time() - scroll_started, 2),
                    "request_count": len(LM.older_page_events(tail.events, long_id)),
                    "by_role_mib": cp_snapshot["by_role_mib"],
                    "total_mib": cp_snapshot["total_mib"],
                    "sample_seconds": round(time.time() - cp_started, 2),
                    "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in cp_snapshot["processes"]],
                    "snapshot": cp_snapshot,
                })
                print(f"[graphics] scroll checkpoint {cp_pages} pages: elapsed={time.time() - scroll_started:.1f}s "
                      f"total={cp_snapshot['total_mib']} MiB roles={cp_snapshot['by_role_mib']}", flush=True)
                next_checkpoint_index += 1
        scroll_elapsed = time.time() - scroll_started
        final_older = LM.older_page_events(tail.events, long_id)
        achieved_pages = len(final_older) - len(initial_older)
        if achieved_pages < args.scroll_pages:
            raise RuntimeError(f"scroll only achieved {achieved_pages}/{args.scroll_pages} older pages after {attempts} attempts")
        time.sleep(3.0)
        scroll_screen = guard.unlocked()
        scroll_started_sampling = time.time()
        scroll_snapshot = sample_owned(proc.pid, before_webkit, owned_pids, repeats=3, holders=True)
        scroll_sampling = time.time() - scroll_started_sampling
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
            "checkpoints": checkpoints,
            "screen": RR.compact_screen(scroll_screen),
            "sample_seconds": round(scroll_sampling, 2),
            "process_tree": [{"role": p["role"], "pid": p["pid"]} for p in scroll_snapshot["processes"]],
            "by_role_mib": scroll_snapshot["by_role_mib"],
            "total_mib": scroll_snapshot["total_mib"],
            "snapshot": scroll_snapshot,
            "epoch": round(time.time(), 3),
        }
        print(f"[graphics] scroll settle: pages=+{achieved_pages} batches={batches} errors={len(scroll_errors)} "
              f"elapsed={scroll_elapsed:.1f}s total={scroll_snapshot['total_mib']} roles={scroll_snapshot['by_role_mib']}", flush=True)

        # ---------------- high-water dwell on Long Session: 0..300 s ----------------
        long_times = [float(x) for x in args.long_trajectory.split(",") if x.strip()]
        long_t0 = time.time()
        long_traj = []
        for offset in sorted(set(long_times)):
            is_end = offset == max(long_times)
            long_traj.append(trajectory_point(proc.pid, before_webkit, owned_pids, "long", offset, long_t0, guard, end=is_end))
        result["phases"]["long_dwell"] = {
            "t0_epoch": round(long_t0, 3),
            "times_sec": sorted(set(long_times)),
            "trajectory": long_traj,
            "final_snapshot": long_traj[-1]["snapshot"] if long_traj else None,
            "final_total_mib": long_traj[-1]["total_mib"] if long_traj else None,
            "final_by_role_mib": long_traj[-1]["by_role_mib"] if long_traj else None,
        }

        # ---------------- switch to Short: post-switch snapshots ----------------
        tail.poll()
        short_press = press("Short Session")
        short_t0 = time.time()
        ax_short_ok, ax_short_sec = RR.ax_wait_text(helper_bin, proc.pid, "Answer 4", timeout=15)
        short_times = [float(x) for x in args.short_trajectory.split(",") if x.strip()]
        short_traj = []
        for offset in sorted(set(short_times)):
            is_end = offset == max(short_times)
            short_traj.append(trajectory_point(proc.pid, before_webkit, owned_pids, "short", offset, short_t0, guard, end=is_end))
        result["phases"]["short"] = {
            "press": short_press,
            "t0_epoch": round(short_t0, 3),
            "ax_answer4": ax_short_ok,
            "ax_answer4_sec": ax_short_sec,
            "trajectory": short_traj,
            "final_snapshot": short_traj[-1]["snapshot"] if short_traj else None,
            "final_total_mib": short_traj[-1]["total_mib"] if short_traj else None,
            "final_by_role_mib": short_traj[-1]["by_role_mib"] if short_traj else None,
        }

        # ---------------- final operability / log evidence ----------------
        ops = {}
        ops["click_long"] = press("Long Session")
        time.sleep(3.0)
        ok_long, sec_long = RR.ax_wait_text(helper_bin, proc.pid, "Answer 10000", timeout=20)
        ops["ax_long_answer10000"] = ok_long
        ops["ax_long_answer10000_sec"] = sec_long
        ops["click_short"] = press("Short Session")
        time.sleep(1.5)
        ok_short, sec_short = RR.ax_wait_text(helper_bin, proc.pid, "Answer 4", timeout=15)
        ops["ax_short_answer4"] = ok_short
        ops["ax_short_answer4_sec"] = sec_short
        ops["ax_sidebar_long"] = RR.ax_has_text(helper_bin, proc.pid, "Long Session")
        ops["ax_sidebar_short"] = RR.ax_has_text(helper_bin, proc.pid, "Short Session")
        ops["screen"] = RR.compact_screen(guard.unlocked())
        result["phases"]["post_ops"] = ops
        tail.poll()
        result["phases"]["history_summary"] = {
            "long_requests": len(LM.request_events(tail.events, long_id)),
            "long_older_pages": len(LM.older_page_events(tail.events, long_id)),
            "short_requests": len(LM.request_events(tail.events, short_id)),
            "long_prepared": [LM.truncate_event(e) for e in LM.history_events(tail.events, long_id)
                              if e["event"] == "history_transfer_prepared"][:6],
        }

        after_webkit = set(LM.current_webkit_pids().keys())
        after_futureos = sorted(int(x) for x in subprocess.run(
            ["pgrep", "-x", "futureos"], capture_output=True, text=True, check=False).stdout.split() if x.isdigit())
        result["user_processes_after"] = {
            "futureos_pids": after_futureos,
            "before_futureos_still_alive": all(LM.pid_alive(p) for p in before_futureos),
            "before_webkit_all_still_alive": all(p in after_webkit for p in before_webkit),
        }
        result["status"] = "ok"
        result["finished_at"] = LM.now_iso()
        result["duration_sec"] = round(time.time() - launch_epoch, 2)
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
        print(f"[graphics] result written to {out_path}", flush=True)
        print(json.dumps({"label": args.label, "status": result.get("status"), "error": result.get("error"),
                          "cleanup": cleanup}, ensure_ascii=False, indent=2), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
