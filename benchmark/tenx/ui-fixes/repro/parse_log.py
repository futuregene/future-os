#!/usr/bin/env python3
"""Parse a capture.py log into {scene: [{kind, value}]} JSON.

Large eval results are printed by cdp.mjs in CHUNK:<slice> pieces (the console
line is capped at 1200 chars); they are joined back here.

Usage: parse_log.py <log> <out.json>
"""
import json
import re
import sys
from pathlib import Path


def parse(path: Path) -> dict:
    scenes: dict[str, list] = {}
    cur = None
    pending: dict[str, str] = {}
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        m = re.match(r"── desktop/(\S+)", line)
        if m:
            cur = m.group(1)
            scenes.setdefault(cur, [])
            pending.pop(cur, None)
            continue
        if cur is None:
            continue
        s = line.strip()
        for prefix, kind in (("eval:", "eval"), ("shot ", "shot"), ("type ", "type"), ("tap ", "tap"), ("key ", "key")):
            if s.startswith(prefix):
                raw = s[len(prefix):].strip()
                value = raw
                if kind == "eval":
                    try:
                        value = json.loads(raw)
                    except Exception:
                        value = raw
                    if isinstance(value, str) and value.startswith("CHUNKED:"):
                        pending[cur] = ""
                        break
                    if isinstance(value, str) and value.startswith("CHUNK:"):
                        pending[cur] = pending.get(cur, "") + value[len("CHUNK:"):]
                        text = pending[cur]
                        if text.rstrip().endswith(("}", "]", "\"")):
                            try:
                                parsed = json.loads(text)
                                for _ in range(3):
                                    if isinstance(parsed, str):
                                        parsed = json.loads(parsed)
                                scenes[cur].append({"kind": "eval", "value": parsed})
                                pending.pop(cur, None)
                            except Exception:
                                pass
                        break
                    for _ in range(4):
                        if not isinstance(value, str) or not value.lstrip().startswith(("{", "[", "\"")):
                            break
                        try:
                            value = json.loads(value)
                        except Exception:
                            break
                scenes[cur].append({"kind": kind, "value": value})
                break
    return scenes


if __name__ == "__main__":
    scenes = parse(Path(sys.argv[1]))
    Path(sys.argv[2]).write_text(json.dumps(scenes, ensure_ascii=False, indent=2), encoding="utf-8")
    print("parsed", len(scenes), "scenes ->", sys.argv[2])
