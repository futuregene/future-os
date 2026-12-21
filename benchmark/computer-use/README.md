# Computer Use benchmark

Reproducible evaluation for the Computer Use follow-up work: a deterministic
native-helper component suite (no desktop, no model, no network) plus the
protocol for a future same-model end-to-end A/B.

## Layout

- `bench.py` — Python 3 stdlib runner: fast `--self-test`, component `run`,
  frozen-baseline `compare`, and paired randomized/interleaved `compare --ab`.
- `../../computer-use-helper/native/examples/cua_bench.rs` — Rust benchmark
  example that drives the real `App` request dispatcher with a deterministic
  in-process mock `Backend`, printing raw per-iteration nanoseconds and checks
  as JSON.
- `baselines/857f70266-baseline.json` — frozen measured report from the
  pre-follow-up ref `857f70266ed8d79347ed14c8b9077f456ad31b89` (20 measured
  iterations, 5 warmup, release build).
- `results/` and `.local/` are ignored execution artifacts (generated reports,
  extracted ref sources, temp screenshot homes).

Only `benchmark/computer-use/**`, `computer-use-helper/native/examples/**` and
the index bullet in `benchmark/README.md` are owned by this benchmark.

## Commands

Always use the pinned toolchain (`rust-toolchain.toml` pins `1.99.1`; the runner
prepends any `~/.rustup/toolchains/1.99.1-*/bin` it finds and fails clearly if
the `cargo` on `PATH` is not `1.99.1`):

```sh
export PATH="$HOME/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH"

# CLI help and fast deterministic runner validation (no Rust build)
python3 benchmark/computer-use/bench.py --help
python3 benchmark/computer-use/bench.py --self-test

# Smoke run from the current worktree (JSON + Markdown reports in results/latest)
python3 benchmark/computer-use/bench.py run \
  --iterations 12 --warmup 3 \
  --out benchmark/computer-use/results/latest

# Run a specific git ref without touching the main worktree:
# git archive <ref> -> benchmark/computer-use/.local/refs/<sha>/src, then
# copy the current benchmark example into it and build/run that source.
python3 benchmark/computer-use/bench.py run \
  --ref 857f70266 --iterations 20 --warmup 5 \
  --out benchmark/computer-use/results/baseline-857f70266

# Freeze a measured baseline JSON (the committed file was produced this way)
cp benchmark/computer-use/results/baseline-857f70266/report.json \
   benchmark/computer-use/baselines/857f70266-baseline.json

# Compare a fresh candidate run against the frozen baseline report
python3 benchmark/computer-use/bench.py compare \
  --baseline benchmark/computer-use/baselines/857f70266-baseline.json \
  --out benchmark/computer-use/results/compare-fresh

# Compare two already-produced report JSONs (no build, offline)
python3 benchmark/computer-use/bench.py compare \
  --baseline benchmark/computer-use/baselines/857f70266-baseline.json \
  --candidate benchmark/computer-use/results/candidate-fresh/report.json \
  --out benchmark/computer-use/results/compare-offline

# True paired A/B across git refs: randomized/interleaved pair order, both
# variants built once, each pair run back-to-back, per-invocation CPU/RSS.
python3 benchmark/computer-use/bench.py compare --ab \
  --baseline benchmark/computer-use/baselines/857f70266-baseline.json \
  --candidate-ref WORKTREE \
  --pairs 5 --iterations 12 --warmup 3 \
  --out benchmark/computer-use/results/ab-current
```

Notes:

- `run --ref <ref>` and `compare --ab` extract `git archive <ref>` into
  `benchmark/computer-use/.local/refs/<commit>/src` (ignored). They never
  checkout, edit or dirty the main worktree. The current checkout's
  `cua_bench.rs` is copied into the extracted tree so baseline and candidate
  run the identical benchmark harness; only production helper code differs.
- `compare --candidate-ref` defaults to the current worktree (`WORKTREE` is
  also accepted explicitly). `--candidate <report.json>` skips execution.
- `run` / `compare` return non-zero if the run or candidate reports failures
  (`ok: false` or any scenario/check failed); the comparison is still written
  with success rates and failure details.
- Builds are release builds into the source tree's `target/` (or the ref
  cache's `target/`). Use `--no-build` to reuse an existing example binary,
  and `--binary PATH` to run an explicit `cua_bench` binary.

## Deterministic component scenarios

Every scenario measures the real `App::handle_request` path in-process with a
mock `Backend` that generates deterministic AX nodes and a deterministic 4K
synthetic desktop image. Each iteration's wall time is recorded in nanoseconds
after a fixed warmup; the runner converts to milliseconds. Listener/toolchain
versions, host, source commit and per-child resource usage are recorded in the
report JSON.

| Scenario | What it exercises | Correctness/quality checks |
| --- | --- | --- |
| `ax_tree_300_render` / `ax_tree_1000_render` | 300- and 1000-node accessibility tree traversal/formatting + full tree response rendering | `elementCount`, non-truncated, header count |
| `ax_tree_300_diff` / `ax_tree_1000_diff` | Real `diff_ax_lines` / tree comparison path on 300/1000 nodes; alternates changed and unchanged observations | `changed` flag matches mutation, diff includes updated node marker, unchanged re-observation reports no changes |
| `screenshot_4k_persist_off` | 3840x2160 synthetic screenshot -> scale to 2048 -> JPEG encode -> base64, `persist: false` | output dimensions, JPEG base64 prefix, no saved path |
| `screenshot_4k_persist_on` | Same 4K path with `persist: true` (disk write + prune hot path) | saved file exists and is non-trivial, `Saved image:` text, path returned |
| `screenshot_4k_native_persist_off` | 3840x2160 screenshot -> native-size JPEG encode without downscale | dimensions, JPEG base64 prefix, no saved path |
| `batch_32_actions` | One maximum-size batch of 32 mixed actions (clicks, scroll, type, key, invoke, drag, double-click, waits) | `actionsRun == 32` and exactly 30 backend calls (2 waits are timer-only) |

Additional correctness checks run before timing: exact AX diff changed lines
(unchanged lines omitted), identical tree/JPEG output across independent `App`
instances, and failure detection (click without screenshot, out-of-bounds
click, batch failure naming the step, over-limit batch, malformed JSON line,
backend capture failure).

A built smoke run (`--iterations 12 --warmup 3`, 8 scenarios) takes a few
seconds on the reference macOS host, well under one minute.

## Statistics and comparison semantics

- Latency P50/P95 use linear interpolation between ordered samples (numpy
  default convention); mean/min/max and sample count are included.
- `compare` (frozen baseline or offline reports) pools each variant's raw
  samples and reports `candidate / baseline` P50 and P95 ratios. The 95% CI is
  a seeded bootstrap percentile interval (`--bootstrap` resamples, default
  1000) resampling each variant's samples independently. Ratio < 1 means the
  candidate is faster; verdict is `faster` when the whole CI is < 1, `slower`
  when the whole CI is > 1, otherwise `inconclusive`.
- `compare --ab` runs `--pairs N` pairs with a balanced randomized order
  (seeded; each pair runs baseline and candidate back-to-back and the start
  variant is balanced then shuffled), keeps one report per invocation, pools
  samples for overall P50/P95 and success rates, and also reports the median
  per-pair P50 ratio with a paired bootstrap CI. Pair orders are logged in
  JSON/Markdown.
- Success/failure rate is reported per scenario (fraction of invocations where
  that scenario's checks passed) and at invocation level (`ok` for the whole
  run); failure details are listed. Scenario failures still count in latency
  statistics and are never silently dropped.
- CPU time (user+system) and peak RSS come from `os.wait4` per-child rusage on
  Unix (macOS `ru_maxrss` bytes, Linux KiB converted to bytes). Where a
  platform cannot provide them they are `null` / `n/a`. CPU is whole-process
  time across the reported invocation(s), not per-scenario attribution.
- Component runs are deterministic in inputs and outputs; tiny timing
  differences between same-code runs reflect normal host noise (pin a quiet
  machine, compare with CI and enough iterations/pairs).

## Same-model end-to-end A/B runner

`e2e.py` implements the protocol below as a model-agnostic paired runner
(Python 3 stdlib only). It freezes the task list and config digests, balances
and randomizes variant order per pair, resets fixtures per attempt, enforces
fixed model id/version, records verifier outcomes and exact token counts, and
reports wall-clock-per-correct-success and tokens-per-correct-success ratios
with paired bootstrap confidence intervals.

```bash
# Complete mock/dry-run of the protocol (no model or desktop required)
python3 benchmark/computer-use/e2e.py self-test

# Real run from a suite config
python3 benchmark/computer-use/e2e.py run \
  --config benchmark/computer-use/e2e.example.json \
  --out benchmark/computer-use/results/e2e-latest
```

The runner invokes each variant's `adapter` command once per task per pair in
the current attempt workdir. The adapter receives the task and model metadata
through environment variables:

- `CUA_E2E_TASK_ID`, `CUA_E2E_PROMPT`, `CUA_E2E_TASK_FILE` — frozen task identity
  and full task JSON;
- `CUA_E2E_VARIANT`, `CUA_E2E_PAIR`, `CUA_E2E_MODEL_ID`,
  `CUA_E2E_MODEL_VERSION` — paired run context;
- `CUA_E2E_ARTIFACT` — path where the adapter **must** write a UTF-8 JSON
  object (also available as `CUA_E2E_ARTIFACT_DIR` for screenshots/files);
- `CUA_E2E_WORKDIR`, `CUA_E2E_RUN_DIR` — isolated working/run directories.

Required adapter artifact fields:

```json
{
  "model_id": "future/deepseek-flash",
  "model_version": "the-version-under-test",
  "tokens": {"input": 1234, "output": 56, "reasoning": 0, "cached": 0},
  "tool_calls": 7,
  "helper_calls": 5
}
```

`model_id`/`model_version` must match the config (and therefore both variants);
`tokens.input`/`tokens.output` and `tool_calls` must be non-negative integers.
Tokens are taken only from the artifact, never estimated. The runner then runs
`verify`; exit 0 is a verified success. Failure classes are `timeout`,
`agent_error`, `adapter_contract_error`, `verifier_timeout`, `wrong_result`,
`harness_error` and `cleanup_error`. Prepare commands run before the task
clock starts; adapter + verifier wall time is the primary endpoint. Outputs are
`report.json` (raw per-attempt rows + summaries + comparison) and `report.md`.

Example config shape (`e2e.example.json` is a runnable dry-run using
`e2e_mock_adapter.py`; point each adapter command at a wrapper that runs
`future`/the agent under that variant's helper and writes the artifact JSON
and screenshots for real runs):

```json
{
  "suite": "cua-e2e-v1",
  "seed": 17,
  "pairs": 5,
  "timeout_s": 180,
  "model": {"id": "future/deepseek-flash", "version": "fixed-version"},
  "tasks": [
    {
      "id": "fill-form",
      "prompt": "Fill the form with ... and submit it.",
      "prepare": [["sh", "-c", "fixture reset ..."]],
      "verify": ["sh", "-c", "fixture verify ..."],
      "cleanup": [["sh", "-c", "fixture cleanup ..."]],
      "verify_timeout_s": 60
    }
  ],
  "variants": {
    "baseline": {
      "adapter": ["python3", "path/to/adapter.py"],
      "env": {"FUTURE_COMPUTER_USE_HELPER": "/path/to/baseline-helper"}
    },
    "candidate": {
      "adapter": ["python3", "path/to/adapter.py"],
      "env": {"FUTURE_COMPUTER_USE_HELPER": "/path/to/candidate-helper"}
    }
  }
}
```

## Future same-model end-to-end A/B protocol

The component suite covers helper hot paths; it does not replace an end-to-end
agent evaluation. When the follow-up has a model-driven benchmark, use this
fixed protocol (implemented by `e2e.py`):

1. **Freeze tasks and verifiers.** Commit a task suite (task prompt, initial
   app/fixture state, deterministic success predicate or verifier script,
   timeout, expected artifact hash where applicable) with a content digest.
   Never edit, drop or cherry-pick tasks after seeing results. Separate a
   small regression subset from the held-out set.
2. **Fix everything except the candidate.** Same model ID and version, same
   temperature/top-p/max tokens/reasoning level, same system prompt, same tool
   schema (except the Computer Use follow-up under test), same agent/helper
   versions besides the candidate diff, same OS/display scale/CI host. Record
   model ID/version, agent commit, helper commit, prompt/tool schema hash and
   runner version in the report. Fail the run if the model version cannot be
   confirmed fixed.
3. **Paired randomized/interleaved execution.** Each task is attempted once
   per variant per pair. Run baseline and candidate for a pair back-to-back,
   randomize/balance the starting variant with a recorded seed (same
   `balanced_pair_orders` idea), and interleave across tasks/pairs to spread
   thermal/network drift. Reset app state, screenshot cache, workspace and
   helper process between attempts; no warmup attempt counts as a measured
   sample; use at least 5 pairs (more for noisy suites) and a fixed per-task
   timeout.
4. **Metrics.** Primary endpoint: **task wall clock per correct success** —
   elapsed time from task start until the verifier accepts the correct end
   state, including model latency and all tool/helper calls, excluding harness
   overhead; timeouts/failures are counted as failures, not as fast successes.
   Also record, per attempt: verified correctness (1/0), failure class
   (wrong result, verifier timeout, model/API error, helper error), total
   task wall clock for failed attempts, input/output/reasoning/cached tokens
   from the model response (never estimate), tool-call count, and optional
   helper call latency. Report **success rate**, **failures**, **tokens per
   attempt and per correct success** (total tokens across all attempts,
   including failures, divided by correct successes; zero successes reports
   `n/a`), and wall clock **P50/P95** over successful runs alongside a
   censored/all-attempts view.
5. **Analysis.** Report per-task and aggregate candidate/baseline ratios
   with seeded 95% bootstrap CIs (paired by task/pair where applicable),
   success-rate deltas, failure counts by class and token totals. Treat the
   task set as fixed; do not remove failures. Decide the candidate on both
   the primary wall-clock-per-correct-success ratio and non-inferior success
   rate/token guardrails; publish raw per-attempt rows and the frozen task
   digest so the comparison is reproducible.

## Limitations

- The mock backend is in-process and synthetic: it measures real helper
  request/AX-diff/scaling/JPEG/batch/persist code, not OS capture calls,
  accessibility API traversal, input injection, display refresh or transport
  latency.
- CPU time/peak RSS are whole-process metrics; per-scenario attribution is
  not attempted.
- Timings are host-specific (the frozen baseline was measured on macOS arm64
  with the pinned 1.99.1 release toolchain). Compare on the same host/toolchain
  or treat cross-host ratios as indicative only.
- The end-to-end protocol above is a documented protocol; its model runner is
  future work, so no model measurements are invented here.
