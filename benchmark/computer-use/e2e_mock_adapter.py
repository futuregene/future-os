#!/usr/bin/env python3
"""Deterministic mock adapter for the Computer Use e2e runner dry-run.

It writes the required artifact JSON to CUA_E2E_ARTIFACT and sleeps a tiny
configurable delay so paired timing/token comparisons can be exercised without
a model or desktop. Real runs should point config variants at a wrapper that
drives the agent and writes the same artifact contract.
"""

import json
import os
import time

mode = os.environ.get("CUA_E2E_MOCK_MODE", "normal")
task = os.environ.get("CUA_E2E_TASK_ID", "")
time.sleep(float(os.environ.get("CUA_E2E_MOCK_DELAY", "0.01")))
payload = {
    "result": "fail" if task == "fail_task" else task,
    "model_id": os.environ.get("CUA_E2E_MODEL_ID", ""),
    "model_version": os.environ.get("CUA_E2E_MODEL_VERSION", ""),
    "tokens": {
        "input": int(os.environ.get("CUA_E2E_MOCK_INPUT", "100")),
        "output": int(os.environ.get("CUA_E2E_MOCK_OUTPUT", "20")),
    },
    "tool_calls": 2,
}
if mode == "missing_tokens":
    del payload["tokens"]
with open(os.environ["CUA_E2E_ARTIFACT"], "w", encoding="utf-8") as handle:
    json.dump(payload, handle)
