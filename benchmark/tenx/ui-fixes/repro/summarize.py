#!/usr/bin/env python3
"""Summarize parsed capture evals for the tenx UI fixes report."""
import json
import sys
from pathlib import Path


def main() -> None:
    d = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
    for name, evs in d.items():
        if name.startswith("fix-header-") and not name.startswith("fix-header-tab"):
            v = evs[0]["value"]
            if not isinstance(v, dict) or "title" not in v:
                print(f"{name}: (truncated/raw in this log)")
                continue
            t, m, w = v["title"], v["machine"], v["workspace"]
            mb = f"{m['l']}..{m['r']} disp={m['display']} txtw={m['innerTextW']}" if m else "None"
            wb = f"{w['l']}..{w['r']} disp={w['display']} txtw={w['innerTextW']}" if w else "None"
            print(f"{name}: title {t['l']}..{t['r']} w={t['w']} full={t['fullyVisible']} | machine {mb} | ws {wb} | t/b={v['titleBadgeOverlap']} | b/btn={v['badgeButtonOverlap']} | t/btn={v['titleButtonOverlap']}")
        elif name.startswith("fix-header-tab"):
            vals = [e["value"] for e in evs if e["kind"] == "eval"]
            print(name, vals)
        elif name.startswith("fix-status-"):
            evs_eval = [e["value"] for e in evs if e["kind"] == "eval"]
            v = evs_eval[-1] if evs_eval else {}
            if name.startswith("fix-status-preview"):
                v = evs_eval[-1]
            if isinstance(v, dict) and v.get("present"):
                print(f"{name}: role={v['role']} live={v['ariaLive']} atomic={v['ariaAtomic']} rect={v['rect']} spans={[(s['l'],s['r']) for s in v['spans']]} gaps={[(g['dx'],g['dy']) for g in v['gaps']]} inner={v['innerText'][:110]!r} tn={v.get('textNodesBetweenSpans')} cls={v['className'][:60]}")
            else:
                print(f"{name}: {v}")
        elif name.startswith("fix-approval-"):
            v = evs[0]["value"]
            if isinstance(v, dict) and "btns" in v:
                print(f"{name}: dark={v['dark']} " + " | ".join(f"{b['label']} dis={b['disabled']} op={b['opacity']} {b['color']} on {b['bg']} c={b['contrast']} eff={b['effectiveContrast']}" for b in v["btns"]))
            else:
                print(name, v)
        elif name.startswith("fix-notices-"):
            v = evs[0]["value"]
            print(f"{name}: strip={v['strip']} | yellow={v['yellowNotice']} | composer={v['composerStatuses']}")


if __name__ == "__main__":
    main()
