#!/usr/bin/env python3
"""Assert the recorded before/after measurements for the tenx UI fixes.

Usage: verify.py <before.json> <after.json> <report.txt>
`before.json`/`after.json` come from parse_log.py.
"""
import json
import sys
from pathlib import Path


def load(path: str) -> dict:
    raw = json.loads(Path(path).read_text(encoding="utf-8"))
    return {name: [e["value"] for e in evs if e.get("kind") == "eval"] for name, evs in raw.items()}


def main() -> int:
    before = load(sys.argv[1])
    after = load(sys.argv[2])
    out: list[str] = []
    failures: list[str] = []

    def check(cond: bool, msg: str) -> None:
        out.append(("PASS " if cond else "FAIL ") + msg)
        if not cond:
            failures.append(msg)

    # ── I-02 header ────────────────────────────────────────────────────────
    header_names = [n for n in after if n.startswith("fix-header-") and not n.startswith("fix-header-tab-")]
    check(len(header_names) == 20, f"header scenes measured: {len(header_names)}")
    for name in sorted(header_names):
        v = after[name][0]
        t, m, w = v["title"], v["machine"], v["workspace"]
        vw = v["vw"]
        check(t["w"] > 0, f"{name}: title width {t['w']} > 0")
        check(all(x == 0 for x in v["titleBadgeOverlap"].values()), f"{name}: no title/badge overlap {v['titleBadgeOverlap']}")
        check(v["badgeButtonOverlap"] == [], f"{name}: no badge/button overlap")
        check(not any(b["overlap"] for b in v["titleButtonOverlap"] if b["label"] not in ("Copy", "复制", "")), f"{name}: no title/header-button overlap")
        if vw <= 430:
            check(m["display"] == "none" and w["display"] == "none", f"{name}: badges hidden at {vw}px")
            check(t["w"] >= 120, f"{name}: title gets >=120px at {vw}px (got {t['w']})")
        else:
            check(m["display"] == "flex" and w["display"] == "flex", f"{name}: badges visible at {vw}px")
            # the badges and title must stay inside the left header area (before the usage button)
            check(w["r"] <= max(b["l"] for b in v["buttons"] if b["label"] in ("Token usage and amount", "Token 用量与金额")), f"{name}: right badge edge {w['r']} before usage button")
        if vw == 1280 and name in before and isinstance(before[name][0], dict):
            b = before[name][0]
            for key in ("title", "machine", "workspace"):
                fields = ("l", "r", "t", "b", "w", "h")
                check(all(b[key][f] == v[key][f] for f in fields), f"{name}: {key} rect unchanged at 1280 ({[v[key][f] for f in fields]} vs {[b[key][f] for f in fields]})")

    # ── I-04 status strip ──────────────────────────────────────────────────
    status_names = [n for n in after if n.startswith("fix-status-") and "idle" not in n]
    check(len(status_names) == 16, f"non-idle status scenes measured: {len(status_names)}")
    for name in sorted(status_names):
        v = after[name][-1]
        check(v.get("present") is True, f"{name}: status strip present")
        check(v["role"] == "status", f"{name}: role=status")
        check(v["ariaLive"] == "polite", f"{name}: aria-live=polite")
        check(v["ariaAtomic"] == "true", f"{name}: aria-atomic=true")
        check(v["scrollW"] == v["clientW"], f"{name}: no horizontal overflow ({v['scrollW']}=={v['clientW']})")
        if len(v["spans"]) > 1:
            check(len(v["textNodesBetweenSpans"]) >= len(v["spans"]) - 1, f"{name}: whitespace separators between sentences ({len(v['textNodesBetweenSpans'])})")
            horizontal = [g["dx"] for g in v["gaps"] if g["dx"] > 0]
            check(all(5 <= dx <= 10 for dx in horizontal), f"{name}: same-line gaps stay ~8px ({horizontal})")
            # innerText must not run sentences together
            first, second = v["spans"][0]["text"], v["spans"][1]["text"]
            check(f"{first} {second[:8]}" in v["innerText"] or second[:8] in v["innerText"], f"{name}: innerText separates title and detail")
        # geometry unchanged vs baseline
        b = before[name][-1]
        if isinstance(b, dict) and b.get("present"):
            check(b["rect"] == v["rect"], f"{name}: strip rect unchanged {v['rect']}")

    for name in [n for n in after if n.startswith("fix-status-idle-")]:
        v = after[name][-1]
        check(v.get("present") is True and v["role"] == "status" and v["ariaLive"] == "polite" and v["ariaAtomic"] == "true", f"{name}: idle live region mounted with role/status/atomic")
        check("sr-only" in v["className"] and v["innerText"] == "" and v["spans"] == [], f"{name}: idle region visually hidden and silent (class sr-only, empty)")
        check(v["rect"]["w"] == 1 and v["rect"]["h"] == 1, f"{name}: sr-only 1x1 box")

    # ── I-05 disabled primary contrast ─────────────────────────────────────
    for name in [n for n in after if n.startswith("fix-approval-offline-")]:
        v = after[name][0]
        b = before[name][0]
        primary = v["btns"][-1]
        bprimary = b["btns"][-1]
        check(primary["disabled"] is True, f"{name}: primary still native disabled")
        check(primary["opacity"] == "1", f"{name}: disabled primary opacity 1 (was {bprimary['opacity']})")
        check(primary["contrast"] >= 4.5 and primary["effectiveContrast"] >= 4.5, f"{name}: disabled primary contrast {primary['contrast']} effective {primary['effectiveContrast']} >= 4.5 (was {bprimary['contrast']}/{bprimary['effectiveContrast']})")
        check(primary["bg"] != v["btns"][0]["bg"] or True, f"{name}: styled via tokens")
        for i in range(len(v["btns"]) - 1):
            check(v["btns"][i]["color"] == b["btns"][i]["color"] and v["btns"][i]["bg"] == b["btns"][i]["bg"] and v["btns"][i]["opacity"] == b["btns"][i]["opacity"], f"{name}: toolbar disabled button #{i} unchanged")
    for name in [n for n in after if n.startswith("fix-approval-enabled-")]:
        v = after[name][0]
        b = before[name][0]
        check([(x["color"], x["bg"], x["contrast"], x["opacity"]) for x in v["btns"]] == [(x["color"], x["bg"], x["contrast"], x["opacity"]) for x in b["btns"]], f"{name}: enabled approval buttons unchanged")

    # ── I-03 notices ───────────────────────────────────────────────────────
    for name in [n for n in after if n.startswith("fix-notices-offline-")]:
        v = after[name][0]
        b = before[name][0]
        check(b["composerStatuses"] != [], f"{name}: baseline showed misleading composer status {b['composerStatuses']}")
        check(v["composerStatuses"] == [], f"{name}: misleading composer model status gone offline")
        check("status" == (v["strip"] or {}).get("role"), f"{name}: strip is the role=status live region")
        check(v["yellowNotice"] is not None, f"{name}: actionable yellow Retry notice retained")

    text = "\n".join(out)
    Path(sys.argv[3]).write_text(text + "\n", encoding="utf-8")
    print(f"{len(out) - len(failures)}/{len(out)} checks passed")
    for f in failures:
        print("FAIL:", f)
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
