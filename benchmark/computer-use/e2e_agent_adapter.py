#!/usr/bin/env python3
"""Real agent adapter for the Computer Use end-to-end A/B runner.

Drives the installed `future` CLI against the configured agent and model,
then reads exact token and tool counts from the resulting session transcript
(`future session transcript --session <id> --counts --json`) and writes the
artifact JSON consumed by `e2e.py`.  Nothing is estimated: if the run fails,
the transcript cannot be read, or token counts are absent, the adapter exits
non-zero and leaves the artifact without tokens so the runner classifies it as
`agent_error` / `adapter_contract_error`.

Environment (set by e2e.py plus variant `env`):
  CUA_E2E_PROMPT / CUA_E2E_TASK_FILE   prompt text or task JSON (uses `prompt`)
  CUA_E2E_ARTIFACT                     artifact path to write
  CUA_E2E_MODEL_ID / CUA_E2E_MODEL_VERSION
  CUA_E2E_WORKDIR                      attempt working directory
Optional:
  CUA_E2E_FUTURE_BIN       future binary (default: `future`)
  CUA_E2E_RUN_ARGS         JSON list of extra `future run` args
                           (default: ["--no-tools"] for a cheap dry-run; pass
                           ["--permission","all"] etc. for real computer tasks)
  CUA_E2E_PASS_MODEL       "1" (default) to pass --model <CUA_E2E_MODEL_ID>
  CUA_E2E_DELETE_SESSION   "1" to delete the fresh session after accounting
  CUA_E2E_AGENT_TIMEOUT_S  per-command timeout (default 300)
  CUA_E2E_HELPER_TOOLS     comma-separated tool names counted as helper calls
                           (default: computer,computer_run_code)
  CUA_E2E_DRY_RUN_PROMPT   optional prompt override for a minimal dry-run
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def _env_timeout(default=300.0):
    try:
        return float(os.environ.get("CUA_E2E_AGENT_TIMEOUT_S", default))
    except ValueError:
        return default


def load_task_prompt():
    prompt = os.environ.get("CUA_E2E_DRY_RUN_PROMPT")
    if prompt:
        return prompt
    task_file = os.environ.get("CUA_E2E_TASK_FILE")
    if task_file and Path(task_file).is_file():
        try:
            task = json.loads(Path(task_file).read_text(encoding="utf-8"))
            if isinstance(task, dict) and isinstance(task.get("prompt"), str):
                return task["prompt"]
        except (json.JSONDecodeError, OSError):
            pass
    return os.environ.get("CUA_E2E_PROMPT", "")


def parse_run_json(stdout):
    """Extract the single JSON object `future run --mode json` prints."""
    text = (stdout or "").strip()
    if not text:
        return None
    try:
        value = json.loads(text)
        if isinstance(value, dict):
            return value
    except json.JSONDecodeError:
        pass
    decoder = json.JSONDecoder()
    best = None
    index = text.find("{")
    while index != -1:
        try:
            value, end = decoder.raw_decode(text[index:])
            if isinstance(value, dict) and ("sessionId" in value or "error" in value):
                best = value
                if "sessionId" in value:
                    return value
                index = text.find("{", index + max(1, end))
                continue
            index = text.find("{", index + max(1, end))
        except json.JSONDecodeError:
            index = text.find("{", index + 1)
    return best


def run_cmd(cmd, *, cwd=None, env=None, timeout=300.0):
    started = time.perf_counter()
    try:
        proc = subprocess.run(
            cmd,
            cwd=cwd,
            env=env,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        return {
            "returncode": proc.returncode,
            "stdout": proc.stdout or "",
            "stderr": proc.stderr or "",
            "elapsed_s": time.perf_counter() - started,
            "timed_out": False,
        }
    except subprocess.TimeoutExpired as error:
        return {
            "returncode": None,
            "stdout": (error.stdout or "") if isinstance(error.stdout, str) else "",
            "stderr": (error.stderr or "") if isinstance(error.stderr, str) else "",
            "elapsed_s": time.perf_counter() - started,
            "timed_out": True,
        }


def parse_json_output(stdout):
    text = (stdout or "").strip()
    if not text:
        return None
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        decoder = json.JSONDecoder()
        index = text.find("{")
        while index != -1:
            try:
                value, _ = decoder.raw_decode(text[index:])
                if isinstance(value, dict):
                    return value
            except json.JSONDecodeError:
                pass
            index = text.find("{", index + 1)
    return None


def token_counts_from_transcript(future_bin, session_id, env, timeout):
    """Exact token/tool totals from the session transcript counts summary."""
    result = run_cmd(
        [
            future_bin,
            "session",
            "transcript",
            "--session",
            session_id,
            "--counts",
            "--json",
            "--all",
            "--max-bytes",
            "0",
        ],
        env=env,
        timeout=timeout,
    )
    if result["timed_out"] or result["returncode"] != 0:
        return None, result, "transcript --counts failed"
    payload = parse_json_output(result["stdout"])
    if not isinstance(payload, dict):
        return None, result, "transcript --counts returned non-JSON"
    counts = payload.get("counts")
    if not isinstance(counts, dict):
        return None, result, "transcript counts missing `counts`"
    tokens_raw = counts.get("tokens")
    tools_raw = counts.get("tools") or {}
    if not isinstance(tokens_raw, dict) or not isinstance(tools_raw, dict):
        return None, result, "transcript counts missing tokens/tools maps"
    if "input" not in tokens_raw or "output" not in tokens_raw:
        return None, result, f"transcript has no input/output token totals: {tokens_raw!r}"
    tokens = {
        "input": int(tokens_raw.get("input", 0)),
        "output": int(tokens_raw.get("output", 0)),
    }
    if "cacheRead" in tokens_raw:
        tokens["cached"] = int(tokens_raw.get("cacheRead") or 0)
    if "cacheWrite" in tokens_raw:
        tokens["cacheWrite"] = int(tokens_raw.get("cacheWrite") or 0)
    tools = {str(name): int(count) for name, count in tools_raw.items()}
    return {
        "tokens": tokens,
        "tools": tools,
        "counts_payload": {
            "runs": counts.get("runs"),
            "toolErrors": counts.get("toolErrors"),
            "contentBytes": counts.get("contentBytes"),
        },
        "tokens_raw": tokens_raw,
    }, result, None


def run_runs_summary(future_bin, session_id, env, timeout):
    result = run_cmd(
        [
            future_bin,
            "session",
            "transcript",
            "--session",
            session_id,
            "--runs",
            "--json",
            "--all",
        ],
        env=env,
        timeout=timeout,
    )
    if result["timed_out"] or result["returncode"] != 0:
        return None
    payload = parse_json_output(result["stdout"])
    if not isinstance(payload, dict):
        return None
    ledger = payload.get("ledger")
    if not isinstance(ledger, list) or not ledger:
        return None
    row = ledger[-1]
    return {
        "run_id": row.get("runId"),
        "status": row.get("status"),
        "duration_ms": row.get("durationMs"),
        "error": row.get("error"),
        "runs": payload.get("runs"),
        "failedRuns": payload.get("failedRuns"),
    }


def write_artifact(artifact_path, payload):
    path = Path(artifact_path)
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    tmp.replace(path)


def execute_agent_run(environ=None):
    env = os.environ.copy()
    if environ:
        env.update(environ)
    artifact_path = env.get("CUA_E2E_ARTIFACT")
    if not artifact_path:
        raise SystemExit("CUA_E2E_ARTIFACT is required")
    future_bin = env.get("CUA_E2E_FUTURE_BIN") or "future"
    timeout = _env_timeout()
    prompt = load_task_prompt()
    if not prompt.strip():
        raise SystemExit("empty prompt: set CUA_E2E_TASK_FILE or CUA_E2E_PROMPT")
    workdir = Path(env.get("CUA_E2E_WORKDIR") or os.getcwd())
    workdir.mkdir(parents=True, exist_ok=True)
    prompt_path = workdir / "cua_e2e_prompt.txt"
    prompt_path.write_text(prompt, encoding="utf-8")

    run_args_raw = env.get("CUA_E2E_RUN_ARGS", '["--no-tools"]')
    try:
        run_args = json.loads(run_args_raw)
    except json.JSONDecodeError as error:
        raise SystemExit(f"CUA_E2E_RUN_ARGS must be a JSON list: {error}")
    if not isinstance(run_args, list) or not all(isinstance(a, str) for a in run_args):
        raise SystemExit("CUA_E2E_RUN_ARGS must be a JSON list of strings")
    if "--mode" not in run_args:
        run_args = ["--mode", "json", *run_args]

    cmd = [future_bin, "run", *run_args]
    if env.get("CUA_E2E_PASS_MODEL", "1") != "0":
        model_id = env.get("CUA_E2E_MODEL_ID", "")
        if model_id:
            cmd += ["--model", model_id]
    cmd += ["--message-file", str(prompt_path)]

    started = time.perf_counter()
    run = run_cmd(cmd, cwd=str(workdir), env=env, timeout=timeout)
    wall_clock_s = time.perf_counter() - started
    if run["timed_out"]:
        sys.stderr.write(f"future run timed out after {timeout}s\n")
        return 1
    parsed = parse_run_json(run["stdout"])
    if run["returncode"] != 0 or parsed is None or "sessionId" not in parsed:
        sys.stderr.write(
            f"future run failed rc={run['returncode']} stderr={run['stderr'][-800:]}\n"
        )
        return 1
    session_id = str(parsed["sessionId"])
    counts, counts_result, counts_error = token_counts_from_transcript(
        future_bin, session_id, env, timeout
    )
    if counts is None:
        sys.stderr.write(f"{counts_error}: {counts_result['stderr'][-800:]}\n")
        return 1
    runs = run_runs_summary(future_bin, session_id, env, timeout)
    helper_names = {
        name.strip()
        for name in env.get("CUA_E2E_HELPER_TOOLS", "computer,computer_run_code").split(",")
        if name.strip()
    }
    tool_calls = sum(counts["tools"].values())
    helper_calls = sum(
        count for name, count in counts["tools"].items() if name in helper_names
    )
    model_id = parsed.get("model") or env.get("CUA_E2E_MODEL_ID", "")
    payload = {
        "model_id": model_id,
        "model_version": env.get("CUA_E2E_MODEL_VERSION", ""),
        "tokens": counts["tokens"],
        "tool_calls": tool_calls,
        "helper_calls": helper_calls,
        "session_id": session_id,
        "tool_breakdown": counts["tools"],
        "counts": counts["counts_payload"],
        "tokens_raw": counts["tokens_raw"],
        "runs": runs,
        "wall_clock_s": wall_clock_s,
        "agent_command_elapsed_s": run["elapsed_s"],
        "transcript_command_elapsed_s": counts_result["elapsed_s"],
        "result_sha256": hashlib.sha256(
            str(parsed.get("text", "")).encode("utf-8")
        ).hexdigest(),
        "result_chars": len(str(parsed.get("text", ""))),
        "tokens_source": "future session transcript --counts --json",
        "helper_calls_definition": "tool_calls whose tool name is in CUA_E2E_HELPER_TOOLS",
        "prompt_sha256": hashlib.sha256(prompt.encode("utf-8")).hexdigest(),
        "model_id_reported": parsed.get("model"),
        "model_version_source": "CUA_E2E_MODEL_VERSION (configured by the suite)",
    }
    write_artifact(artifact_path, payload)
    if env.get("CUA_E2E_DELETE_SESSION") == "1":
        run_cmd([future_bin, "session", "delete", session_id], env=env, timeout=60)
    return 0


# ---------------------------------------------------------------------------
# Self-test: a fake `future` binary exercises the adapter contract without a
# model or agent.
# ---------------------------------------------------------------------------

FAKE_FUTURE = r'''#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
mode = os.environ.get("CUA_FAKE_MODE", "normal")
if args[:1] == ["run"]:
    if mode == "no_tokens":
        print(json.dumps({"sessionId": "sess-fake-1", "model": os.environ.get("CUA_E2E_MODEL_ID", ""), "text": "ok", "messages": []}))
        sys.exit(0)
    if mode == "run_fail":
        print(json.dumps({"error": "upstream failed"}))
        sys.exit(1)
    print(json.dumps({"sessionId": "sess-fake-1", "model": os.environ.get("CUA_E2E_MODEL_ID", ""), "text": "hello", "messages": []}))
    sys.exit(0)
if args[:2] == ["session", "transcript"] and "--counts" in args:
    if mode == "no_tokens":
        print(json.dumps({"counts": {"tokens": {}, "tools": {"computer": 1}}}))
    else:
        print(json.dumps({"counts": {"tokens": {"input": 321, "output": 45, "cacheRead": 12}, "tools": {"computer": 2, "computer_run_code": 1, "read": 3}, "runs": {"completed": 1}, "toolErrors": 0, "contentBytes": 99}}))
    sys.exit(0)
if args[:2] == ["session", "transcript"] and "--runs" in args:
    print(json.dumps({"runs": 1, "failedRuns": 0, "ledger": [{"runId": "run-1", "status": "completed", "durationMs": 1234}]}))
    sys.exit(0)
if args[:2] == ["session", "delete"]:
    sys.exit(0)
sys.exit(2)
'''


def self_test():
    with tempfile.TemporaryDirectory(prefix="cua-agent-adapter-selftest.") as temp:
        root = Path(temp)
        fake = root / "future"
        fake.write_text(FAKE_FUTURE, encoding="utf-8")
        fake.chmod(0o755)
        task = {"id": "t1", "prompt": "Say hello.", "verify": ["true"]}
        task_file = root / "task.json"
        task_file.write_text(json.dumps(task), encoding="utf-8")
        artifact = root / "artifact.json"
        base_env = {
            "PATH": os.environ.get("PATH", ""),
            "CUA_E2E_FUTURE_BIN": str(fake),
            "CUA_E2E_TASK_FILE": str(task_file),
            "CUA_E2E_ARTIFACT": str(artifact),
            "CUA_E2E_MODEL_ID": "future/deepseek-flash",
            "CUA_E2E_MODEL_VERSION": "v-selftest",
            "CUA_E2E_WORKDIR": str(root / "work"),
            "CUA_E2E_RUN_ARGS": '["--mode","json","--no-tools"]',
        }
        saved = os.environ.copy()
        try:
            os.environ.clear()
            os.environ.update(base_env)
            assert execute_agent_run() == 0
            payload = json.loads(artifact.read_text(encoding="utf-8"))
            assert payload["model_id"] == "future/deepseek-flash", payload
            assert payload["model_version"] == "v-selftest"
            assert payload["tokens"] == {"input": 321, "output": 45, "cached": 12}, payload["tokens"]
            assert payload["tool_calls"] == 6, payload["tool_calls"]
            assert payload["helper_calls"] == 3, payload["helper_calls"]
            assert payload["session_id"] == "sess-fake-1"
            assert payload["runs"]["status"] == "completed"
            # Missing token totals must fail, never estimate.
            artifact.unlink()
            os.environ["CUA_FAKE_MODE"] = "no_tokens"
            assert execute_agent_run() != 0
            assert not artifact.exists()
            # Failed run must fail.
            os.environ["CUA_FAKE_MODE"] = "run_fail"
            assert execute_agent_run() != 0
        finally:
            os.environ.clear()
            os.environ.update(saved)
    print("AGENT ADAPTER SELFTEST PASS: exact transcript tokens/tools/helper mapping, failures leave no artifact")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        self_test()
        return 0
    return execute_agent_run()


if __name__ == "__main__":
    sys.exit(main())
