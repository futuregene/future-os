#!/usr/bin/env python3
"""Deterministic protocol-layer scenario matrix for Computer Use.

The native Rust example `cua_bench.rs` measures the real helper `App` request
path for eight core scenarios.  This module complements it with the remaining
synthesizable scenarios from the Computer Use 10x design matrix without
touching helper Rust code: cold start vs warm state, static repeat, 300/1000
node single-node change, a 10-field local form flow, 1000-character mixed
CJK/ASCII input parse/serialize, scroll, occluded dual-window geometry, a
canvas small target, and exception recovery after a lost response.

It models the protocol contract (sessionId/helperEpoch/target/deadlineMs/
requestId receipt, per-window coordinate frames, tree diffs) with deterministic
synthetic data, records per-phase nanoseconds (queue/resolve/dispatch/wait/AX/
capture/scale/encode/save/IPC/model/verify), byte and pixel counts, and process
CPU/peak RSS.  It is not a replacement for OS capture or accessibility API
timing; the README states that boundary explicitly.
"""

from __future__ import annotations

import argparse
import datetime as _dt
import hashlib
import json
import math
import platform
import sys
import time
from pathlib import Path

SCHEMA_MATRIX = "future.cua.matrix.v1"
BENCHMARK_NAME = "computer-use-protocol-matrix"
PHASES = (
    "queue",
    "resolve",
    "dispatch",
    "wait",
    "AX",
    "capture",
    "scale",
    "encode",
    "save",
    "IPC",
    "model",
    "verify",
)
ROLES = (
    "window",
    "group",
    "button",
    "textfield",
    "checkbox",
    "row",
    "static",
    "menu",
)


def percentile(values, q):
    if not values:
        return None
    ordered = sorted(float(value) for value in values)
    if len(ordered) == 1:
        return ordered[0]
    position = (len(ordered) - 1) * float(q)
    lower = math.floor(position)
    upper = math.ceil(position)
    if lower == upper:
        return ordered[lower]
    weight = position - lower
    return ordered[lower] * (1.0 - weight) + ordered[upper] * weight


def summarize_ns(samples):
    if not samples:
        return {
            "n": 0,
            "p50_ms": None,
            "p95_ms": None,
            "mean_ms": None,
            "min_ms": None,
            "max_ms": None,
        }
    values = [float(value) for value in samples]
    return {
        "n": len(values),
        "p50_ms": percentile(values, 0.50) / 1_000_000.0,
        "p95_ms": percentile(values, 0.95) / 1_000_000.0,
        "mean_ms": (sum(values) / len(values)) / 1_000_000.0,
        "min_ms": min(values) / 1_000_000.0,
        "max_ms": max(values) / 1_000_000.0,
    }


def canonical_digest(value):
    encoded = json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(encoded.encode("utf-8")).hexdigest()


class PhaseClock:
    """Collects per-phase nanoseconds using the monotonic clock."""

    def __init__(self):
        self.phases = {}
        self._start = None

    def measure(self, phase, work):
        started = time.perf_counter_ns()
        result = work()
        elapsed = time.perf_counter_ns() - started
        self.phases[phase] = self.phases.get(phase, 0) + elapsed
        return result

    def total(self):
        return sum(self.phases.values())


# ---------------------------------------------------------------------------
# Deterministic synthetic protocol fixtures (shared across scenarios)
# ---------------------------------------------------------------------------


def make_nodes(count):
    nodes = []
    for index in range(count):
        depth = 0 if index == 0 else min(((index % 14) // 2), 7)
        node = {
            "depth": depth,
            "role": ROLES[index % len(ROLES)],
            "id": str(1000 + index) if (index % 3 == 0 or index < 4) else None,
            "title": f"Item {index}",
            "value": f"value-{index % 17}" if index % 5 == 0 else None,
            "description": f"description {index}" if index % 11 == 0 else None,
            "focused": index % 13 == 0,
            "automationId": f"Auto{index}" if index % 17 == 0 else None,
            "className": "BenchControl" if index % 17 == 0 else None,
            "patterns": ["Invoke", "Value"] if index % 17 == 0 else [],
            "enabled": index % 19 != 0,
        }
        nodes.append(node)
    return nodes


def render_ax_line(node):
    indent = "  " * node["depth"]
    parts = [f"{indent}- {node['role']}"]
    if node["id"] is not None:
        parts.append(f"[{node['id']}]")
    if node["title"]:
        parts.append(json.dumps(node["title"], ensure_ascii=False))
    if node["description"]:
        parts.append(f"desc {json.dumps(node['description'], ensure_ascii=False)}")
    if node["value"] is not None:
        parts.append(f"= {json.dumps(node['value'], ensure_ascii=False)}")
    if not node["enabled"]:
        parts.append("(disabled)")
    if node["focused"]:
        parts.append("(focused)")
    if node["automationId"]:
        parts.append(f"automationId={node['automationId']}")
    if node["className"]:
        parts.append(f"class={node['className']}")
    if node["patterns"]:
        parts.append("patterns=" + ",".join(node["patterns"]))
    return " ".join(parts)


def render_tree(nodes):
    lines = [render_ax_line(node) for node in nodes]
    body = "\n".join(lines)
    return f"Accessibility tree — {len(nodes)} elements\n{body}", body


def diff_ax_lines(old_lines, new_lines):
    removed = [line for line in old_lines if line not in new_lines]
    added = [line for line in new_lines if line not in old_lines]
    return [f"- {line}" for line in removed] + [f"+ {line}" for line in added]


def json_bytes(value):
    return len(json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))


def fresh_session(seed_nodes=1000):
    session_id = "sess-0001"
    helper_epoch = 7
    tree = {
        "app": "BenchApp",
        "windowId": "win-main",
        "nodes": make_nodes(seed_nodes),
        "revision": 1,
        "sessionId": session_id,
        "helperEpoch": helper_epoch,
        "target": {"app": "BenchApp", "pid": 4242, "windowId": "win-main"},
    }
    text = render_tree(tree["nodes"])
    return {
        "sessionId": session_id,
        "helperEpoch": helper_epoch,
        "tree": tree,
        "treeText": text,
        "receipts": {},
        "scroll": {"x": 0, "y": 0},
        "frames": {},
    }


# ---------------------------------------------------------------------------
# Scenario implementations.  Each returns a dict with:
#   ok, detail, phases {phase: ns}, bytes, pixels, metadata, result_digest
# ---------------------------------------------------------------------------


def scenario_cold_start_initialize():
    clock = PhaseClock()
    state = clock.measure("queue", lambda: {"sessionId": "sess-cold", "helperEpoch": 1, "ready": True})
    session = clock.measure("resolve", lambda: fresh_session(1000))
    rendered, body = clock.measure("AX", lambda: session["treeText"])
    response = clock.measure(
        "encode",
        lambda: json.dumps(
            {
                "sessionId": session["sessionId"],
                "helperEpoch": session["helperEpoch"],
                "frameId": 1,
                "treeRevision": session["tree"]["revision"],
                "text": rendered,
            },
            ensure_ascii=False,
            separators=(",", ":"),
        ),
    )
    ok = (
        state["sessionId"] == "sess-cold"
        and session["sessionId"] == "sess-0001"
        and session["helperEpoch"] == 7
        and "— 1000 elements" in rendered
        and "win-main" == session["tree"]["target"]["windowId"]
    )
    digest = canonical_digest(
        {
            "sessionId": session["sessionId"],
            "helperEpoch": session["helperEpoch"],
            "elements": len(session["tree"]["nodes"]),
            "bodyLen": len(body),
            "responseBytes": len(response.encode("utf-8")),
        }
    )
    return {
        "ok": ok,
        "detail": "cold session init builds the 1000-node tree and capability context",
        "phases": clock.phases,
        "bytes": len(response.encode("utf-8")),
        "pixels": 0,
        "metadata": {"sessionId": session["sessionId"], "helperEpoch": session["helperEpoch"], "nodes": 1000},
        "result_digest": digest,
    }


def make_warm_state():
    session = fresh_session(300)
    session["treeText"] = render_tree(session["tree"]["nodes"])
    session["frames"]["win-main"] = {
        "frameId": 10,
        "windowId": "win-main",
        "width": 3840,
        "height": 2160,
        "scaledWidth": 1280,
        "scaledHeight": 720,
        "payloadBytes": 120_000,
        "signature": "frame-signature-0001",
    }
    return session


def scenario_warm_static_repeat():
    session = make_warm_state()
    clock = PhaseClock()

    def observe():
        frame = session["frames"]["win-main"]
        # Static state: the monotonic frame generation did not advance, so the
        # observation reuses the cached frame/tree revision and reports changed=false.
        cached = frame["frameId"]
        tree = session["tree"]
        previous_revision = tree["revision"]
        changed = False
        summary = {
            "frameId": cached,
            "treeRevision": previous_revision,
            "changed": changed,
            "cacheHit": True,
            "sessionId": session["sessionId"],
            "target": tree["target"],
        }
        return summary, json.dumps(summary, separators=(",", ":"))

    summary, payload = clock.measure("resolve", observe)
    clock.measure("capture", lambda: session["frames"]["win-main"]["signature"])
    clock.measure("verify", lambda: summary["changed"] is False)
    ok = (
        summary["cacheHit"] is True
        and summary["changed"] is False
        and summary["treeRevision"] == 1
        and summary["frameId"] == 10
        and session["tree"]["target"]["windowId"] == "win-main"
    )
    return {
        "ok": ok,
        "detail": "warm static repeat reuses frame/tree revision with changed=false",
        "phases": clock.phases,
        "bytes": len(payload.encode("utf-8")),
        "pixels": session["frames"]["win-main"]["scaledWidth"] * session["frames"]["win-main"]["scaledHeight"],
        "metadata": {"cacheHit": True, "frameId": 10, "treeRevision": 1},
        "result_digest": canonical_digest(summary),
    }


def scenario_single_node_change(count):
    def run():
        clock = PhaseClock()
        session = fresh_session(count)
        old_body = session["treeText"][1].splitlines()
        idx = (count * 7 + 3) % count
        state = session["tree"]

        def mutate():
            state["nodes"][idx]["title"] = f"Item {idx} changed"
            state["revision"] += 1
            return state

        clock.measure("dispatch", mutate)
        new_text, new_body = clock.measure("AX", lambda: render_tree(state["nodes"]))
        lines = clock.measure("verify", lambda: diff_ax_lines(old_body, new_body.splitlines()))
        payload = json.dumps(
            {
                "changed": bool(lines),
                "treeRevision": state["revision"],
                "text": "\n".join(lines),
                "sessionId": session["sessionId"],
            },
            ensure_ascii=False,
        )
        removed = [line for line in lines if line.startswith("- ")]
        added = [line for line in lines if line.startswith("+ ")]
        ok = (
            len(lines) == 2
            and len(removed) == 1
            and len(added) == 1
            and f"Item {idx}" in removed[0]
            and "changed" in added[0]
            and "— {count} elements".format(count=count) in new_text
            and state["revision"] == 2
        )
        digest = canonical_digest({"idx": idx, "lines": lines, "revision": state["revision"]})
        return {
            "ok": ok,
            "detail": f"one changed node in a {count}-node tree yields exactly one removed/added pair",
            "phases": clock.phases,
            "bytes": len(payload.encode("utf-8")),
            "pixels": 0,
            "metadata": {"nodes": count, "changedNode": idx, "diffLines": len(lines)},
            "result_digest": digest,
        }

    return run()


def scenario_form_10_fields():
    clock = PhaseClock()
    fields = []
    labels = ["Name", "Email", "Phone", "City", "Postcode", "Company", "Role", "Notes", "Country", "Plan"]
    for index, label in enumerate(labels):
        fields.append(
            {
                "id": str(2000 + index),
                "role": "textfield" if index != 9 else "popupbutton",
                "label": label,
                "value": "",
                "writable": True,
                "enabled": True,
            }
        )
    raw_request = {
        "command": "batch",
        "sessionId": "sess-form",
        "helperEpoch": 3,
        "target": {"app": "BenchApp", "windowId": "form-win"},
        "actions": [
            {"command": "set_value", "id": str(2000 + i), "value": labels[i].lower() + "-value"}
            for i in range(10)
        ],
    }

    def parse():
        return json.loads(json.dumps(raw_request, ensure_ascii=False))

    request = clock.measure("queue", parse)

    def resolve():
        by_id = {field["id"]: field for field in fields}
        by_label = {field["label"]: field for field in fields}
        return [(by_id.get(action["id"]) or by_label.get(action["id"]), action) for action in request["actions"]]

    resolved = clock.measure("resolve", resolve)
    writable = all(field is not None and field["writable"] and field["enabled"] for field, _ in resolved)
    clock.measure("dispatch", lambda: None)
    for field, action in resolved:
        field["value"] = action["value"]
    clock.measure("wait", lambda: None)
    clock.measure("AX", lambda: [field["value"] for field in fields])

    def verify():
        mismatches = [
            field["label"]
            for field in fields
            if field["value"] != field["label"].lower() + "-value"
        ]
        summary = {"ok": not mismatches, "updated": len(fields) - len(mismatches), "mismatches": mismatches}
        return summary

    summary = clock.measure("verify", verify)
    response = json.dumps(summary, separators=(",", ":"))
    ok = writable and summary["ok"] and summary["updated"] == 10 and not summary["mismatches"]
    return {
        "ok": ok,
        "detail": "10-field local batch resolves stable ids, writes, reads back and summarizes all 10 fields",
        "phases": clock.phases,
        "bytes": json_bytes(request) + len(response.encode("utf-8")),
        "pixels": 0,
        "metadata": {"fields": 10, "updated": summary["updated"], "mismatches": len(summary["mismatches"])},
        "result_digest": canonical_digest({"summary": summary, "values": [f["value"] for f in fields]}),
    }


def mixed_1000_text():
    unit = "中文输入abc123，测试滚动与文本框："
    text = (unit * (1000 // len(unit) + 1))[:1000]
    assert len(text) == 1000
    return text


def scenario_input_1000_mixed():
    clock = PhaseClock()
    text = mixed_1000_text()
    request = {
        "command": "type",
        "text": text,
        "sessionId": "sess-input",
        "target": {"app": "BenchApp", "windowId": "form-win"},
        "deadlineMs": 5000,
    }

    def serialize():
        return json.dumps(request, ensure_ascii=False, separators=(",", ":"))

    encoded = clock.measure("encode", serialize)

    def parse_roundtrip():
        return json.loads(encoded)

    decoded = clock.measure("resolve", parse_roundtrip)
    accepted = clock.measure("dispatch", lambda: decoded["text"])
    clock.measure("IPC", lambda: encoded.encode("utf-8"))
    ok = (
        decoded["text"] == text
        and len(accepted) == 1000
        and len(accepted.encode("utf-8")) > 1000
        and decoded["deadlineMs"] == 5000
        and decoded["target"]["windowId"] == "form-win"
    )
    payload_bytes = len(encoded.encode("utf-8"))
    return {
        "ok": ok,
        "detail": "1000-character mixed Chinese/ASCII text survives JSON parse/serialize with exact length",
        "phases": clock.phases,
        "bytes": payload_bytes,
        "pixels": 0,
        "metadata": {
            "chars": len(text),
            "utf8Bytes": len(text.encode("utf-8")),
            "payloadBytes": payload_bytes,
        },
        "result_digest": canonical_digest({"chars": len(text), "text": text, "bytes": payload_bytes}),
    }


def scenario_scroll_observation():
    clock = PhaseClock()
    viewport = {"width": 800, "height": 600}
    content = {"height": 4000, "width": 1200}
    state = {"x": 0, "y": 0}
    request = {"command": "scroll", "x": 400, "y": 300, "dy": -480, "dx": 60, "sessionId": "sess-scroll"}

    parsed = clock.measure("queue", lambda: json.loads(json.dumps(request)))
    point = clock.measure(
        "resolve",
        lambda: (
            max(0, min(content["width"] - 1, parsed["x"])),
            max(0, min(content["height"] - 1, parsed["y"])),
        ),
    )

    def dispatch():
        state["x"] = max(0, min(content["width"] - viewport["width"], state["x"] + parsed["dx"]))
        # dy is wheel delta: negative scrolls down, so content offset increases.
        state["y"] = max(0, min(content["height"] - viewport["height"], state["y"] - parsed["dy"]))
        return dict(state)

    after = clock.measure("dispatch", dispatch)
    clock.measure("wait", lambda: None)

    def visible_slice():
        top = after["y"]
        bottom = top + viewport["height"]
        return {"top": top, "bottom": bottom, "clamped": bottom <= content["height"]}

    visible = clock.measure("verify", visible_slice)
    ok = (
        point == (400, 300)
        and after["y"] == 480
        and after["x"] == 60
        and visible["clamped"] is True
        and visible["top"] == 480
    )
    response = json.dumps({"scroll": after, "visible": visible}, separators=(",", ":"))
    return {
        "ok": ok,
        "detail": "scroll clamps target point and content offset, returning the visible slice",
        "phases": clock.phases,
        "bytes": json_bytes(request) + len(response.encode("utf-8")),
        "pixels": viewport["width"] * viewport["height"],
        "metadata": {"scrollX": after["x"], "scrollY": after["y"], "viewportPixels": viewport["width"] * viewport["height"]},
        "result_digest": canonical_digest({"after": after, "visible": visible}),
    }


def scenario_occluded_dual_window():
    clock = PhaseClock()
    windows = {
        "win-a": {"app": "DualApp", "pid": 5151, "x": 100, "y": 80, "w": 800, "h": 600, "z": 1},
        "win-b": {"app": "DualApp", "pid": 5151, "x": 500, "y": 200, "w": 800, "h": 600, "z": 2},
    }
    shot = {"target": {"app": "DualApp", "windowId": "win-b"}, "pixel": (50, 50), "scale": 2.0}

    request = clock.measure("resolve", lambda: json.loads(json.dumps(shot)))

    def map_to_screen():
        target = windows[request["target"]["windowId"]]
        px, py = request["pixel"]
        scale = request["scale"]
        sx = target["x"] + px / scale
        sy = target["y"] + py / scale
        return sx, sy, target

    sx, sy, target = clock.measure("dispatch", map_to_screen)

    def occlusion_and_hit():
        overlap = not (
            windows["win-a"]["x"] + windows["win-a"]["w"] <= windows["win-b"]["x"]
            or windows["win-b"]["x"] + windows["win-b"]["w"] <= windows["win-a"]["x"]
            or windows["win-a"]["y"] + windows["win-a"]["h"] <= windows["win-b"]["y"]
            or windows["win-b"]["y"] + windows["win-b"]["h"] <= windows["win-a"]["y"]
        )
        # The coordinate frame belongs to the addressed window, never a swapped
        # foreground window that happens to cover the same point.
        hit_target = (
            windows["win-a"]["x"] <= sx <= windows["win-a"]["x"] + windows["win-a"]["w"]
            and windows["win-a"]["y"] <= sy <= windows["win-a"]["y"] + windows["win-a"]["h"]
        )
        return {"overlap": overlap, "hitA": hit_target, "winAId": windows["win-a"]["app"] + ":win-a"}

    geometry = clock.measure("verify", occlusion_and_hit)
    ok = (
        (sx, sy) == (525.0, 225.0)
        and target["w"] == 800
        and geometry["overlap"] is True
        and geometry["hitA"] is True
        and request["target"]["windowId"] == "win-b"
    )
    response = json.dumps(
        {"screen": [sx, sy], "windowId": request["target"]["windowId"], "geometry": geometry},
        separators=(",", ":"),
    )
    return {
        "ok": ok,
        "detail": "overlapping same-app windows keep per-window coordinate frames under occlusion",
        "phases": clock.phases,
        "bytes": json_bytes(shot) + len(response.encode("utf-8")),
        "pixels": sum(w["w"] * w["h"] for w in windows.values()),
        "metadata": {"windows": 2, "overlap": True, "windowPixels": sum(w["w"] * w["h"] for w in windows.values())},
        "result_digest": canonical_digest({"screen": [sx, sy], "geometry": geometry}),
    }


def scenario_canvas_small_target():
    clock = PhaseClock()
    canvas = {"width": 3840, "height": 2160}
    max_width = 1280
    target = {"x": 3000, "y": 2000, "w": 9, "h": 9}
    request = {"command": "click", "x": 0, "y": 0, "canvas": canvas, "maxWidth": max_width, "sessionId": "sess-canvas"}

    parsed = clock.measure("queue", lambda: json.loads(json.dumps(request)))

    def scale_geometry():
        scale = min(1.0, max_width / canvas["width"])
        frame_w = int(round(canvas["width"] * scale))
        frame_h = int(round(canvas["height"] * scale))
        cx = (target["x"] + target["w"] / 2.0) * scale
        cy = (target["y"] + target["h"] / 2.0) * scale
        box = [target["x"] * scale, target["y"] * scale, target["w"] * scale, target["h"] * scale]
        return {"scale": scale, "frame": (frame_w, frame_h), "center": (cx, cy), "box": box}

    geometry = clock.measure("scale", scale_geometry)

    def hit_test(px, py):
        x0, y0, w, h = geometry["box"]
        return x0 <= px <= x0 + w and y0 <= py <= y0 + h

    center_x, center_y = geometry["center"]
    hit = clock.measure("verify", lambda: hit_test(center_x, center_y))
    miss = hit_test(center_x + 10.0, center_y)
    ok = (
        geometry["frame"] == (1280, 720)
        and abs(geometry["scale"] - 1 / 3) < 1e-9
        and hit is True
        and miss is False
        and abs(center_x - (3000 + 4.5) / 3.0) < 1e-9
    )
    payload = json.dumps({"center": [center_x, center_y], "hit": hit, "frame": geometry["frame"]}, separators=(",", ":"))
    return {
        "ok": ok,
        "detail": "9x9px target on a 4K canvas maps into the scaled frame with an exact center hit and neighbor miss",
        "phases": clock.phases,
        "bytes": json_bytes(request) + len(payload.encode("utf-8")),
        "pixels": target["w"] * target["h"],
        "metadata": {"scale": geometry["scale"], "targetPixels": target["w"] * target["h"], "frame": list(geometry["frame"])},
        "result_digest": canonical_digest({"center": [center_x, center_y], "hit": hit, "miss": miss}),
    }


def scenario_exception_recovery():
    clock = PhaseClock()
    backend = {
        "sessionId": "sess-recover",
        "helperEpoch": 9,
        "dispatchCount": 0,
        "field": "before",
        "receipts": {},
        "lost": False,
    }
    request = {
        "command": "set_value",
        "id": "3001",
        "value": "after",
        "requestId": "req-42",
        "sessionId": backend["sessionId"],
        "helperEpoch": backend["helperEpoch"],
    }

    def dispatch():
        if request["requestId"] not in backend["receipts"]:
            backend["dispatchCount"] += 1
            backend["field"] = request["value"]
            response = {
                "ok": True,
                "requestId": request["requestId"],
                "sessionId": backend["sessionId"],
                "helperEpoch": backend["helperEpoch"],
                "verified": backend["field"] == "after",
            }
            backend["receipts"][request["requestId"]] = response
        # The transport drops the first response after dispatch.
        backend["lost"] = True
        return None

    clock.measure("queue", lambda: json.loads(json.dumps(request)))
    clock.measure("resolve", lambda: request["requestId"])
    first = clock.measure("dispatch", dispatch)
    clock.measure("wait", lambda: None)

    def receipt_lookup():
        return backend["receipts"].get(request["requestId"])

    recovered = clock.measure("IPC", receipt_lookup)
    clock.measure("verify", lambda: backend["dispatchCount"] == 1 and backend["field"] == "after")
    retry = backend["receipts"].get(request["requestId"])
    ok = (
        first is None
        and recovered is not None
        and recovered["requestId"] == "req-42"
        and recovered["verified"] is True
        and retry is recovered
        and backend["dispatchCount"] == 1
        and backend["field"] == "after"
        and backend["sessionId"] == "sess-recover"
        and backend["helperEpoch"] == 9
    )
    response = json.dumps({"outcome": "unknown_then_receipt", "dispatchCount": backend["dispatchCount"]})
    return {
        "ok": ok,
        "detail": "lost response recovers via requestId receipt without replaying the mutating action",
        "phases": clock.phases,
        "bytes": json_bytes(request) + len(response.encode("utf-8")),
        "pixels": 0,
        "metadata": {"dispatchCount": backend["dispatchCount"], "receiptHit": True, "outcome": "completed"},
        "result_digest": canonical_digest({"recovered": recovered, "dispatchCount": backend["dispatchCount"]}),
    }


SCENARIOS = (
    ("cold_start_initialize", "lifecycle", scenario_cold_start_initialize, {}),
    ("warm_static_repeat", "lifecycle", scenario_warm_static_repeat, {}),
    (
        "ax_tree_300_single_node_change",
        "ax_tree_diff",
        scenario_single_node_change,
        {"count": 300},
    ),
    (
        "ax_tree_1000_single_node_change",
        "ax_tree_diff",
        scenario_single_node_change,
        {"count": 1000},
    ),
    ("form_10_fields_local_flow", "local_flow", scenario_form_10_fields, {}),
    ("input_1000_char_mixed_parse_serialize", "input", scenario_input_1000_mixed, {}),
    ("scroll_observation", "input", scenario_scroll_observation, {}),
    ("occluded_dual_window_geometry", "geometry", scenario_occluded_dual_window, {}),
    ("canvas_small_target", "geometry", scenario_canvas_small_target, {}),
    ("exception_recovery_lost_response", "recovery", scenario_exception_recovery, {}),
)


def run_scenario(name, category, function, kwargs, warmup, iterations):
    samples = []
    phase_samples = {phase: [] for phase in PHASES}
    details = []
    bytes_values = []
    pixel_values = []
    metadata = {}
    digests = set()
    ok = True
    detail = "ok"
    i = 0
    while i < warmup + iterations:
        result = function(**kwargs)
        if i >= warmup:
            samples.append(sum(result["phases"].values()))
            for phase in PHASES:
                if phase in result["phases"]:
                    phase_samples[phase].append(result["phases"][phase])
            bytes_values.append(result.get("bytes", 0))
            pixel_values.append(result.get("pixels", 0))
            metadata = result.get("metadata", {})
            digests.add(result.get("result_digest"))
            if not result.get("ok"):
                ok = False
                detail = result.get("detail", "scenario failed")
        elif not result.get("ok"):
            ok = False
            detail = result.get("detail", "scenario failed in warmup")
        i += 1
    if ok and len(digests) != 1:
        ok = False
        detail = f"non-deterministic result digests across iterations: {len(digests)}"
    phase_report = {}
    for phase in PHASES:
        values = phase_samples[phase]
        if values:
            phase_report[phase] = {
                "samples_ns": values,
                "total_ms": sum(values) / 1_000_000.0,
                "mean_ms": (sum(values) / len(values)) / 1_000_000.0,
                "p50_ms": percentile(values, 0.50) / 1_000_000.0,
                "p95_ms": percentile(values, 0.95) / 1_000_000.0,
            }
    scenario = {
        "name": name,
        "category": category,
        "iterations": iterations,
        "warmup": warmup,
        "unit": "ns",
        "samples": samples,
        "ok": ok and len(samples) == iterations,
        "detail": detail,
        "phases": phase_report,
        "resources": {
            "bytes": max(bytes_values) if bytes_values else 0,
            "bytesMean": (sum(bytes_values) / len(bytes_values)) if bytes_values else 0,
            "pixels": max(pixel_values) if pixel_values else 0,
        },
        "metadata": metadata,
        "result_digest": next(iter(digests)) if len(digests) == 1 else None,
    }
    return scenario


def run_matrix(iterations=12, warmup=3):
    started = time.time()
    started_cpu = time.process_time()
    scenarios = [
        run_scenario(name, category, function, kwargs, warmup, iterations)
        for name, category, function, kwargs in SCENARIOS
    ]
    cpu_seconds = time.process_time() - started_cpu
    wall_seconds = time.time() - started
    try:
        import resource

        usage = resource.getrusage(resource.RUSAGE_SELF)
        peak_rss = int(usage.ru_maxrss)
        if sys.platform.startswith("linux"):
            peak_rss *= 1024
    except ImportError:
        peak_rss = None
    checks = [
        {
            "name": "deterministic_result_digests",
            "ok": all(scenario["result_digest"] is not None for scenario in scenarios),
            "detail": "every scenario produced one stable result digest across all iterations",
        },
        {
            "name": "phase_breakdown_present",
            "ok": all(len(scenario["phases"]) >= 3 for scenario in scenarios),
            "detail": "every scenario records per-phase timings",
        },
        {
            "name": "byte_and_pixel_accounting",
            "ok": all("bytes" in scenario["resources"] and "pixels" in scenario["resources"] for scenario in scenarios),
            "detail": "every scenario records byte and pixel resource fields",
        },
    ]
    scenarios_ok = all(scenario["ok"] for scenario in scenarios)
    checks_ok = all(check["ok"] for check in checks)
    return {
        "schema": SCHEMA_MATRIX,
        "benchmark": BENCHMARK_NAME,
        "generated_at": _dt.datetime.now(_dt.timezone.utc).isoformat(),
        "host": {
            "system": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        },
        "iterations": iterations,
        "warmup": warmup,
        "unit": "ns",
        "ok": scenarios_ok and checks_ok,
        "checks": checks,
        "scenarios": scenarios,
        "process": {
            "wall_seconds": wall_seconds,
            "cpu_seconds": cpu_seconds,
            "peak_rss_bytes": peak_rss,
        },
    }


def render_markdown(report):
    lines = [
        "# Computer Use protocol scenario matrix",
        "",
        f"- Overall OK: **{str(report.get('ok')).lower()}**",
        f"- Host: {report['host'].get('system')} {report['host'].get('release')} {report['host'].get('machine')} (Python {report['host'].get('python')})",
        f"- Workload: {report.get('iterations')} measured iterations, {report.get('warmup')} warmup",
        f"- Process: wall {report['process']['wall_seconds']:.3f} s, CPU {report['process']['cpu_seconds']:.3f} s, "
        f"peak RSS {((report['process']['peak_rss_bytes'] or 0) / (1024 * 1024)):.1f} MiB",
        "",
        "## Scenarios",
        "",
        "| Scenario | Category | N | P50 ms | P95 ms | Bytes | Pixels | Phases (mean ms) | OK |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | --- | --- |",
    ]
    for scenario in report["scenarios"]:
        summary = summarize_ns(scenario["samples"])
        phase_text = ", ".join(
            f"{phase}={entry['mean_ms']:.4f}" for phase, entry in scenario["phases"].items()
        )
        lines.append(
            "| {name} | {category} | {n} | {p50} | {p95} | {bytes} | {pixels} | {phases} | {ok} |".format(
                name=scenario["name"],
                category=scenario["category"],
                n=summary["n"],
                p50=f"{summary['p50_ms']:.4f}",
                p95=f"{summary['p95_ms']:.4f}",
                bytes=int(scenario["resources"]["bytes"]),
                pixels=int(scenario["resources"]["pixels"]),
                phases=phase_text,
                ok="yes" if scenario["ok"] else "NO",
            )
        )
    lines += ["", "## Checks", "", "| Check | OK | Detail |", "| --- | --- | --- |"]
    for check in report["checks"]:
        lines.append(f"| {check['name']} | {'yes' if check['ok'] else 'NO'} | {check['detail']} |")
    lines += [
        "",
        "Phase names: queue, resolve, dispatch, wait, AX, capture, scale, encode, save, IPC, model, verify. "
        "Missing phases mean that scenario does not exercise them. "
        "This is a deterministic Python protocol simulation; it does not measure OS capture, "
        "accessibility APIs, input injection or the Rust helper itself (see bench.py run).",
        "",
    ]
    return "\n".join(lines) + "\n"


def write_report(report, out_dir):
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    json_path = out_dir / "matrix.json"
    md_path = out_dir / "matrix.md"
    json_path.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    md_path.write_text(render_markdown(report), encoding="utf-8")
    return json_path, md_path


def self_test(verbose=True):
    """Fast deterministic validation used by bench.py --self-test."""
    checks = []
    required = {
        "cold_start_initialize",
        "warm_static_repeat",
        "ax_tree_300_single_node_change",
        "ax_tree_1000_single_node_change",
        "form_10_fields_local_flow",
        "input_1000_char_mixed_parse_serialize",
        "scroll_observation",
        "occluded_dual_window_geometry",
        "canvas_small_target",
        "exception_recovery_lost_response",
    }
    names = {name for name, _, _, _ in SCENARIOS}
    checks.append(("matrix_required_scenarios", required.issubset(names), sorted(required - names)))
    first = run_scenario("form_10_fields_local_flow", "local_flow", scenario_form_10_fields, {}, 0, 2)
    second = run_scenario("form_10_fields_local_flow", "local_flow", scenario_form_10_fields, {}, 0, 2)
    checks.append(
        (
            "matrix_deterministic_digest",
            first["ok"] and second["ok"] and first["result_digest"] == second["result_digest"],
            f"{first['result_digest']} vs {second['result_digest']}",
        )
    )
    checks.append(
        (
            "matrix_phase_and_resources",
            first["phases"] and first["resources"]["bytes"] > 0 and first["resources"]["pixels"] == 0,
            str(first["resources"]),
        )
    )
    for scenario_name, _, function, kwargs in SCENARIOS:
        result = function(**kwargs)
        checks.append(
            (
                f"matrix_scenario_{scenario_name}",
                bool(result["ok"]) and bool(result["phases"]) and bool(result["result_digest"]),
                result["detail"],
            )
        )
    all_ok = all(ok for _, ok, _ in checks)
    if verbose:
        for name, ok, detail in checks:
            print(f"self-test: {name} {'ok' if ok else 'FAIL ' + str(detail)}")
    return all_ok, checks


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iterations", type=int, default=12)
    parser.add_argument("--warmup", type=int, default=3)
    parser.add_argument("--out", default=str(Path(__file__).resolve().parent / "results" / "matrix"))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        ok, _ = self_test()
        return 0 if ok else 1
    report = run_matrix(args.iterations, args.warmup)
    json_path, md_path = write_report(report, args.out)
    print(f"matrix: ok={report['ok']} scenarios={len(report['scenarios'])}")
    for scenario in report["scenarios"]:
        summary = summarize_ns(scenario["samples"])
        print(
            f"  {scenario['name']}: p50={summary['p50_ms']:.4f} ms "
            f"p95={summary['p95_ms']:.4f} ms bytes={int(scenario['resources']['bytes'])} "
            f"pixels={int(scenario['resources']['pixels'])} ok={scenario['ok']}"
        )
    print(f"json: {json_path}")
    print(f"markdown: {md_path}")
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
