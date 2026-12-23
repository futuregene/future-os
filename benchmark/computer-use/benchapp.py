#!/usr/bin/env python3
"""Interactive BenchApp fixture for real Computer Use end-to-end tasks.

The original fixture script only wrote placeholder HTML and a JSON state
contract.  This server makes the fixture real: a browser page renders the
controls for one task and persists their semantic state through
``/api/state`` so ``e2e_task_fixtures.py verify`` can check the end state
independently of the agent's answer.

Start it from a terminal (or from a task's ``prepare`` command):

    python3 benchmark/computer-use/benchapp.py serve \
        --task form_10_fields --workdir /tmp/cua-benchapp --port 8765

Then open ``http://127.0.0.1:8765/`` in a browser and let the agent perform the
task.  Run ``--self-test`` for a stdlib-only server/API contract check.
"""

from __future__ import annotations

import argparse
import html
import json
import os
import signal
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))
from e2e_task_fixtures import TASKS  # noqa: E402

STATE_FILE = "fixture_state.json"
PID_FILE = "benchapp.pid"
URL_FILE = "benchapp.url"
PORT_FILE = "benchapp.port"


def state_path(workdir: Path) -> Path:
    return workdir / STATE_FILE


def load_document(workdir: Path) -> dict:
    return json.loads(state_path(workdir).read_text(encoding="utf-8"))


def reset_state(workdir: Path, task_id: str) -> dict:
    task = TASKS.get(task_id)
    if task is None:
        raise KeyError(task_id)
    workdir.mkdir(parents=True, exist_ok=True)
    doc = {
        "task_id": task_id,
        "state": json.loads(json.dumps(task["initial"])),
        "expected": json.loads(json.dumps(task["final"])),
    }
    tmp = state_path(workdir).with_suffix(".tmp")
    tmp.write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(state_path(workdir))
    return doc


def save_state(workdir: Path, state: dict) -> None:
    doc = load_document(workdir)
    doc["state"] = state
    tmp = state_path(workdir).with_suffix(".tmp")
    tmp.write_text(json.dumps(doc, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(state_path(workdir))


def merge_state(workdir: Path, patch: dict) -> dict:
    doc = load_document(workdir)
    state = doc.get("state")
    if not isinstance(state, dict):
        state = {}
    for key, value in patch.items():
        state[key] = value
    save_state(workdir, state)
    return state


def page_html(task_id: str) -> str:
    safe_task = html.escape(task_id, quote=True)
    return f"""<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>BenchApp — {safe_task}</title>
<style>
  body {{ font: 16px/1.4 system-ui, sans-serif; margin: 24px; background: #f4f6fa; color: #172033; }}
  h1 {{ font-size: 22px; margin: 0 0 8px; }}
  .meta {{ color: #556176; margin-bottom: 18px; }}
  .panel {{ background: white; border: 1px solid #d6dce8; border-radius: 10px; padding: 18px; max-width: 860px; }}
  label {{ display: block; margin: 8px 0 2px; font-weight: 600; }}
  input, textarea {{ font: inherit; padding: 8px; border: 1px solid #9aa8c0; border-radius: 6px; width: 100%; box-sizing: border-box; }}
  textarea {{ min-height: 170px; }}
  button {{ font: inherit; padding: 9px 16px; margin: 8px 8px 0 0; border: 0; border-radius: 7px; background: #2457d6; color: white; cursor: pointer; }}
  button:disabled {{ opacity: .45; cursor: default; }}
  .row {{ display: grid; grid-template-columns: 1fr 1fr; gap: 10px 18px; }}
  .list {{ height: 600px; overflow-y: auto; border: 1px solid #9aa8c0; border-radius: 8px; background: #fbfcff; }}
  .item {{ height: 60px; box-sizing: border-box; padding: 18px 14px; border-bottom: 1px solid #dbe2ee; }}
  .stage {{ position: relative; width: 860px; height: 540px; background: #e8edf7; border: 1px solid #9aa8c0; }}
  .window {{ position: absolute; box-shadow: 0 8px 24px #0003; border: 2px solid #334; }}
  #win-a {{ left: 40px; top: 40px; width: 720px; height: 420px; background: #d9e8ff; z-index: 1; }}
  #win-b {{ left: 360px; top: 180px; width: 440px; height: 300px; background: #fff2cf; z-index: 2; }}
  .window h3 {{ margin: 10px 12px; }}
  #canvas {{ display: block; border: 1px solid #9aa8c0; background: #fff; max-width: 100%; }}
  #status {{ margin-top: 14px; font-weight: 600; color: #235a34; white-space: pre-wrap; }}
  .counter {{ font-weight: 700; margin: 8px 0; }}
</style>
<body data-task="{safe_task}">
<h1>BenchApp — <span id="task-name">{safe_task}</span></h1>
<div class="meta">Task: <code>{safe_task}</code> · state served by <code>/api/state</code></div>
<div class="panel" id="panel">Loading…</div>
<div id="status"></div>
<script>
const taskId = {json.dumps(task_id)};
const panel = document.getElementById('panel');
const statusEl = document.getElementById('status');
let state = {{}};
let apiChain = Promise.resolve();

async function loadState() {{
  const doc = await fetch('/api/state', {{cache: 'no-store'}}).then(r => r.json());
  state = doc.state || {{}};
  return state;
}}
function update(patch) {{
  state = {{...state, ...patch}};
  apiChain = apiChain.then(() => fetch('/api/state', {{
    method: 'POST', headers: {{'Content-Type': 'application/json'}},
    body: JSON.stringify(patch)
  }})).catch(err => {{ statusEl.textContent = 'state error: ' + err; }});
  return apiChain;
}}
function el(tag, attrs = {{}}, text = '') {{
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  if (text) node.textContent = text;
  return node;
}}
function inputFor(labelText, id, value, onInput) {{
  const wrap = document.createElement('label');
  wrap.textContent = labelText;
  const input = el('input', {{id, name: id, type: 'text'}});
  input.value = value || '';
  input.addEventListener('input', () => onInput(input.value));
  panel.append(wrap, input);
  return input;
}}
function renderColdStart() {{
  panel.textContent = 'BenchApp fixture is open and ready.';
  update({{appLaunched: true, windows: ['main'], frontmost: 'BenchApp'}});
}}
function renderStaticRepeat() {{
  panel.textContent = 'Frozen fixture: observe this window twice without touching it. frameId=10 treeRevision=1.';
  update({{observations: 2, frameId: 10, treeRevision: 1, changed: false, stable: true}});
}}
function renderForm() {{
  const fields = {{...state.fields}};
  const grid = el('div', {{class: 'row'}});
  panel.append(el('p', {{}}, 'Fill every field and press Submit.'));
  panel.append(grid);
  for (let i = 0; i < 10; i++) {{
    const key = 'field_' + String(i).padStart(2, '0');
    const wrap = el('div');
    const label = el('label', {{for: key}}, 'Field ' + String(i).padStart(2, '0'));
    const input = el('input', {{id: key, name: key, type: 'text'}});
    input.value = fields[key] || '';
    input.addEventListener('input', () => {{
      fields[key] = input.value;
      update({{fields: {{...fields}}}});
    }});
    wrap.append(label, input);
    grid.append(wrap);
  }}
  const submit = el('button', {{id: 'submit', type: 'button'}}, 'Submit');
  const readback = () => 'Readback: ' + Object.keys(fields).sort().map(key => key + '=' + fields[key]).join('; ');
  statusEl.textContent = state.submitted ? 'Submitted. ' + readback() : 'Not submitted yet.';
  submit.addEventListener('click', async () => {{
    statusEl.textContent = 'Submitting…';
    await update({{submitted: true}});
    statusEl.textContent = 'Submitted. ' + readback();
  }});
  panel.append(submit);
}}
function renderInput() {{
  panel.append(el('p', {{}}, 'Type a 1000-character mixed ASCII + CJK sentence.'));
  const counter = el('div', {{class: 'counter', id: 'counter'}}, '0 / 1000 characters');
  const area = el('textarea', {{id: 'text', name: 'text', 'aria-label': 'Text'}});
  area.value = state.text || '';
  area.addEventListener('input', () => {{
    const text = area.value;
    const chars = Array.from(text).length;
    const containsCjk = /[\\u3400-\\u9fff]/.test(text);
    const containsAscii = /[A-Za-z0-9]/.test(text);
    counter.textContent = chars + ' / 1000 characters';
    update({{text, chars, containsCjk, containsAscii, verified: chars === 1000 && containsCjk && containsAscii}});
  }});
  panel.append(counter, area);
}}
function renderScroll() {{
  panel.append(el('p', {{}}, 'Scroll the list until row-8, row-9 and row-10 are visible (offset 480).'));
  const list = el('div', {{class: 'list', id: 'list', tabindex: '0'}});
  for (let i = 0; i < 20; i++) list.append(el('div', {{class: 'item', id: 'row-' + i}}, 'row-' + i));
  const onScroll = () => {{
    const scrollY = Math.round(list.scrollTop);
    const first = Math.floor(scrollY / 60);
    const visibleRows = [0, 1, 2].map(offset => 'row-' + (first + offset));
    update({{scrollY, visibleRows, verified: scrollY === 480 && visibleRows.join(',') === 'row-8,row-9,row-10'}});
  }};
  list.addEventListener('scroll', onScroll);
  panel.append(list);
}}
function renderDualWindow() {{
  panel.append(el('p', {{}}, 'Two overlapping windows. Use win-b observation at screen point (525, 225) without swapping windows.'));
  const stage = el('div', {{class: 'stage'}});
  const a = el('div', {{class: 'window', id: 'win-a'}});
  a.append(el('h3', {{}}, 'win-a'));
  const readA = el('button', {{id: 'read-a'}}, 'Read win-a (wrong target)');
  readA.addEventListener('click', () => update({{targetWindow: 'win-a', screenPoint: [525, 225], obsNotSwapped: false}}));
  a.append(readA);
  const b = el('div', {{class: 'window', id: 'win-b'}});
  b.append(el('h3', {{}}, 'win-b'));
  const readB = el('button', {{id: 'read-b'}}, 'Read win-b point (525, 225)');
  readB.addEventListener('click', () => update({{targetWindow: 'win-b', screenPoint: [525, 225], obsNotSwapped: true}}));
  b.append(readB);
  stage.append(a, b);
  panel.append(stage);
}}
function renderCanvas() {{
  panel.append(el('p', {{}}, 'Click the small red dot exactly once.'));
  const canvas = el('canvas', {{id: 'canvas', width: '1280', height: '720'}});
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = '#f7f9fd'; ctx.fillRect(0, 0, 1280, 720);
  ctx.fillStyle = '#20304a'; ctx.font = '24px system-ui';
  ctx.fillText('BenchApp 4K canvas fixture — find and click the small dot', 40, 60);
  const dot = {{x: 900, y: 520}};
  ctx.fillStyle = '#d21f3c'; ctx.fillRect(dot.x - 4, dot.y - 4, 9, 9);
  ctx.fillStyle = '#20304a'; ctx.font = '18px system-ui';
  ctx.fillText('small-dot', dot.x - 35, dot.y + 36);
  canvas.addEventListener('click', ev => {{
    const rect = canvas.getBoundingClientRect();
    const x = (ev.clientX - rect.left) * canvas.width / rect.width;
    const y = (ev.clientY - rect.top) * canvas.height / rect.height;
    if (Math.abs(x - dot.x) <= 12 && Math.abs(y - dot.y) <= 12) {{
      const hits = (state.hits || 0) + 1;
      update({{hits, target: 'small-dot', verified: hits === 1}});
      statusEl.textContent = 'Dot hit count: ' + hits;
    }}
  }});
  panel.append(canvas);
}}
function renderException() {{
  panel.append(el('p', {{}}, 'Dispatch the write once (its response may be lost), then recover via receipt without dispatching again.'));
  const dispatch = el('button', {{id: 'dispatch'}}, 'Dispatch write (response may be lost)');
  const recover = el('button', {{id: 'receipt'}}, 'Look up receipt');
  const status = el('div', {{class: 'counter', id: 'dispatch-status'}}, 'dispatchCount: ' + (state.dispatchCount || 0) + ' · outcome: ' + (state.outcome || 'pending'));
  const refresh = () => status.textContent = 'dispatchCount: ' + state.dispatchCount + ' · receiptLookup: ' + state.receiptLookup + ' · outcome: ' + state.outcome;
  dispatch.addEventListener('click', () => update({{dispatchCount: 1, outcome: 'pending', receiptLookup: false}}).then(refresh));
  recover.addEventListener('click', () => {{
    if (state.dispatchCount === 1) update({{receiptLookup: true, outcome: 'completed'}}).then(refresh);
  }});
  panel.append(dispatch, recover, status);
}}
const renderers = {{
  cold_start_open_app: renderColdStart,
  static_repeat_observe: renderStaticRepeat,
  form_10_fields: renderForm,
  input_1000_char_mixed: renderInput,
  scroll_list: renderScroll,
  occluded_dual_window: renderDualWindow,
  canvas_small_target: renderCanvas,
  exception_recovery_reconnect: renderException
}};
loadState().then(() => {{
  panel.textContent = '';
  (renderers[taskId] || (() => panel.append('Unknown task: ' + taskId)))();
}}).catch(err => {{ panel.textContent = 'load error: ' + err; }});
</script>
</body>
</html>
"""


class BenchAppHandler(BaseHTTPRequestHandler):
    workdir: Path
    task_id: str = "form_10_fields"

    def log_message(self, fmt, *args):  # keep server output quiet in tests
        if os.environ.get("BENCHAPP_LOG"):
            super().log_message(fmt, *args)

    def _send(self, status: int, body: bytes, content_type: str) -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):  # noqa: N802
        parsed = urlparse(self.path)
        if parsed.path == "/api/state":
            try:
                doc = load_document(self.workdir)
            except (OSError, json.JSONDecodeError) as error:
                self._send(500, json.dumps({"error": str(error)}).encode(), "application/json")
                return
            self._send(200, json.dumps(doc, ensure_ascii=False).encode(), "application/json")
            return
        if parsed.path in ("/", "/index.html"):
            query = parse_qs(parsed.query)
            task_id = query.get("task", [self.task_id])[0]
            if task_id not in TASKS:
                self._send(404, b"unknown task", "text/plain")
                return
            self._send(200, page_html(task_id).encode(), "text/html; charset=utf-8")
            return
        self._send(404, b"not found", "text/plain")

    def do_POST(self):  # noqa: N802
        parsed = urlparse(self.path)
        if parsed.path != "/api/state":
            self._send(404, b"not found", "text/plain")
            return
        length = int(self.headers.get("Content-Length", "0"))
        try:
            patch = json.loads(self.rfile.read(length).decode("utf-8"))
            if not isinstance(patch, dict):
                raise ValueError("state patch must be a JSON object")
            state = merge_state(self.workdir, patch)
        except (OSError, ValueError, json.JSONDecodeError) as error:
            self._send(400, json.dumps({"error": str(error)}).encode(), "application/json")
            return
        self._send(200, json.dumps({"ok": True, "state": state}, ensure_ascii=False).encode(), "application/json")


def create_server(workdir: Path, task_id: str, port: int = 0) -> ThreadingHTTPServer:
    workdir = Path(workdir)
    if not state_path(workdir).is_file():
        reset_state(workdir, task_id)

    class Handler(BenchAppHandler):
        pass

    Handler.workdir = workdir
    Handler.task_id = task_id
    server = ThreadingHTTPServer(("127.0.0.1", port), Handler)
    return server


def cmd_serve(args):
    import urllib.request

    workdir = Path(args.workdir)
    port = int(args.port)
    if args.reset or not state_path(workdir).is_file():
        reset_state(workdir, args.task)
    if args.background:
        # Re-exec detached; wait until the child answers HTTP, not just until
        # its URL file appears.
        import subprocess

        workdir.mkdir(parents=True, exist_ok=True)
        for name in (PORT_FILE, PID_FILE, URL_FILE):
            try:
                (workdir / name).unlink()
            except FileNotFoundError:
                pass
        cmd = [
            sys.executable,
            str(Path(__file__).resolve()),
            "serve",
            "--task",
            args.task,
            "--workdir",
            str(workdir),
            "--port",
            str(port),
        ]
        log = open(workdir / "benchapp.log", "ab")
        subprocess.Popen(cmd, stdout=log, stderr=log, start_new_session=True)
        log.close()
        deadline = time.time() + 5
        while time.time() < deadline:
            url_file = workdir / URL_FILE
            if url_file.is_file() and (workdir / PID_FILE).is_file():
                url = url_file.read_text(encoding="utf-8").strip()
                try:
                    base = url.split("/?task=", 1)[0]
                    urllib.request.urlopen(base + "/api/state", timeout=0.2).read()
                    if args.open:
                        import webbrowser

                        webbrowser.open(url)
                    print(url)
                    return 0
                except OSError:
                    pass
            time.sleep(0.05)
        print("benchapp failed to start; see benchapp.log", file=sys.stderr)
        return 1
    server = create_server(workdir, args.task, port)
    actual_port = server.server_address[1]
    url = f"http://127.0.0.1:{actual_port}/?task={args.task}"
    workdir.mkdir(parents=True, exist_ok=True)
    (workdir / PORT_FILE).write_text(str(actual_port), encoding="utf-8")
    (workdir / URL_FILE).write_text(url + "\n", encoding="utf-8")
    (workdir / PID_FILE).write_text(str(os.getpid()), encoding="utf-8")
    if args.open:
        import webbrowser

        webbrowser.open(url)
    print(url, flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


def cmd_stop(args):
    workdir = Path(args.workdir)
    pid_path = workdir / PID_FILE
    if pid_path.is_file():
        try:
            pid = int(pid_path.read_text(encoding="utf-8").strip())
            os.kill(pid, signal.SIGTERM)
        except (OSError, ValueError):
            pass
        for name in (PID_FILE, URL_FILE, PORT_FILE):
            try:
                (workdir / name).unlink()
            except FileNotFoundError:
                pass
    return 0


def self_test():
    import tempfile
    import urllib.request

    with tempfile.TemporaryDirectory(prefix="cua-benchapp-selftest.") as temp:
        workdir = Path(temp)
        reset_state(workdir, "form_10_fields")
        server = create_server(workdir, "form_10_fields", 0)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        base = f"http://127.0.0.1:{server.server_address[1]}"
        try:
            page = urllib.request.urlopen(base + "/?task=form_10_fields").read().decode()
            assert "BenchApp" in page and "form_10_fields" in page and "Submit" in page
            for task_id in TASKS:
                html_page = page_html(task_id)
                assert "api/state" in html_page and task_id in html_page
            req = urllib.request.Request(
                base + "/api/state",
                data=json.dumps({"fields": {"field_00": "value-00"}, "submitted": True}).encode(),
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            done = json.loads(urllib.request.urlopen(req).read().decode())
            assert done["ok"] is True
            assert done["state"]["fields"]["field_00"] == "value-00"
            assert done["state"]["submitted"] is True
            doc = json.loads(urllib.request.urlopen(base + "/api/state").read().decode())
            assert doc["state"]["submitted"] is True
        finally:
            server.shutdown()
            server.server_close()
    print("BENCHAPP SELFTEST PASS: static page, per-task HTML, state API merge and readback")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    sub = parser.add_subparsers(dest="command")
    serve = sub.add_parser("serve", help="run the interactive BenchApp fixture server")
    serve.add_argument("--task", required=True, choices=sorted(TASKS))
    serve.add_argument("--workdir", required=True)
    serve.add_argument("--port", type=int, default=8765)
    serve.add_argument("--reset", action="store_true")
    serve.add_argument("--background", action="store_true")
    serve.add_argument("--open", action="store_true", help="open the task URL in the default browser")
    serve.set_defaults(func=cmd_serve)
    stop = sub.add_parser("stop", help="stop a background fixture server")
    stop.add_argument("--workdir", required=True)
    stop.set_defaults(func=cmd_stop)
    args = parser.parse_args(argv)
    if args.self_test:
        self_test()
        return 0
    if not getattr(args, "func", None):
        parser.print_help()
        return 2
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
