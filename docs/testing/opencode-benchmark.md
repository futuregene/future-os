# FutureOS vs native OpenCode

Paired Python 3.9+ benchmark, no pip packages. The six repair tasks, prompt and seed (20261223) match the original Flash comparison. Each route gets a fresh directory and session. Only `SPEC.md` and the broken `solution.py` are staged. Cases include a 5,000-node chain, integer apportionment beyond float precision, cancellations, ties and escaped delimiters. Each task has 100 hidden cases. Short answers are scored separately.

## Run

Use a disposable test account/environment with OpenCode v2 logged in. Start the **Agent build under test**, select the same OpenCode model in that Agent and verify availability with `future models`. `--future` selects a CLI client, not an Agent build. For an isolated Agent set `FUTURE_HOME` and `FUTURE_AGENT_GRPC_ADDR` in the client environment and verify the target before spending calls. Use the same CLI installation, account, thinking level, permissions and skills across runs. Record the Agent revision, `future version --json`, `opencode --version` and platform alongside the results.

```sh
# From the repository root. Choose new output paths outside the checkout.
B=scripts/eval/opencode/bench.py
python3 -B scripts/eval/opencode/test_bench.py
python3 -B "$B" --run /tmp/oc-study --echo 4 --repeat 3 > timings.jsonl
# After reviewing generated solutions, grade without new model calls:
python3 -B "$B" --replay /tmp/oc-study --echo 4 --repeat 3 --grade --csv > results.csv
```

- `--run` makes real requests (the example launches 60 CLI runs, each potentially multi-turn). The native CLI archives its sessions. `--replay` reads existing `data/` and `work/` pairs, including the original six-task archive with defaults. Supply the same `--tasks`, `--echo`, `--repeat`, `--model` and `--level`. Use `--tasks ledger bucket` for a pilot, or `--echo 4 --tasks` for only short answers. For macOS app installs pass `--opencode /Applications/OpenCode.app/Contents/Resources/opencode-cli` if needed.
- Default: `opencode-go/deepseek-v4.1-flash`, `high`, one repetition, no short answers, 150 s per CLI run. Routes alternate first position across tasks and repetitions. Both routes may have warm processes; echo 0 is the first observed sample, not proof of a cold start. Restart the isolated Agent between builds to measure its first request separately.
- `--grade` runs generated Python in a separate interpreter with an 8 s timeout. `-I` is **not** a security sandbox. Grade only reviewed solutions or use an isolated disposable machine. Without grading, repair rows are `ungraded`, never passes. The grader checks the unchanged spec, outputs, input mutation and selected type constraints; it does not prove complexity or absence of side effects. `reply_ok` separately checks the requested final text.
- `fo` is FutureOS via `opencode-cli`, `o` is native. Timings are monotonic CLI wall seconds, excluding setup of the fixtures and grading. A round is one `usage` / `step_finish` event. Input includes cache reads and writes; output includes reasoning once. FutureOS reports model and level; native records the requested `-m model#level`, not independent confirmation of upstream routing.
- JSON Lines (or `--csv`) go to stdout, aggregate counts and medians to stderr. Nonzero exit on failed rows. Report failures and compare only matched successful pairs, not just per-route medians. Raw outputs may contain solution text; keep them outside Git.
