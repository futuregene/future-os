# FutureOS 10× round — independent D1–D6 verification

This directory is an independent, rerunnable verification suite for the first
10× P0 round (D1–D6). It only **reads** product source and tests behavior through
the shipped modules; nothing under product source or `docs/` is modified.

- Base commit inspected: `4bbe4b294` (`test/tenx-verify`, cut from the integrated
  D1–D6 commits `bc1ea3f48`, `857f70266`, `de561f93c`, `d38dc5382`, `ff1cbf730`,
  `54e364397` and their merge commits).
- Verification branch: `test/tenx-verify` (local only; not pushed, not merged).
- Runner: `benchmark/tenx/verify.mjs`; Vitest config: `benchmark/tenx/vitest.config.mts`.

## Related experiments

Each report records a particular build and workload, not a current performance
promise. Follow the report's own instructions; `verify.mjs` does not rerun these experiments.

- Memory: [baseline](memory/README.md), [long conversations](long-memory/README.md),
  [release build](release-memory/README.md), [graphics](graphics-memory/README.md),
  [GPU](gpu-memory/README.md).
- Renderer lifecycle: [probes](lifecycle/README.md), [WebView reset](webview-reset/README.md),
  [native scrolling](webview-native/README.md), [renderer recycling](renderer-recycle/README.md).
- Accessibility: [UI audit](ui/README.md) and [before/after checks](ui-fixes/README.md).

## How to rerun

From the repository root (the worktree root, after dependencies are installed):

```bash
# D1–D6 independent checks + JSON metrics (6 files / 33 tests)
node benchmark/tenx/verify.mjs benchmark
# or directly:
npx vitest run --config benchmark/tenx/vitest.config.mts

# Affected desktop / mobile / remote-client regression suites
node benchmark/tenx/verify.mjs regression

# Both
node benchmark/tenx/verify.mjs all
```

Prerequisites: root `npm install --no-audit --no-fund` in the worktree (hoisted
workspaces). `verify.mjs regression` runs `npm --prefix mobile run gen-version`
before Jest, matching the ordinary mobile test flow. The runner exits non-zero on
the first failing command. Metrics are printed as `[TENX_METRIC][D<n>] {...}`
lines on stdout; the logs used for this report were captured at
`/tmp/tenx-benchmark.log` and `/tmp/tenx-regression.log` (not in git).

## Results summary

| Area | What is verified | Baseline or expected problem | Current observed result |
| --- | --- | --- | --- |
| D1 | Cache quantity + byte dual limit, oversized snapshot skip, scope/binding/cursor/deletion consistency, LRU behavior | Legacy quantity-only 12-snapshot cache retained 36,003,792 estimated bytes for 12 long conversations (no byte bound) | 16 MiB default budget retains 5 snapshots / 15,001,984 estimated bytes (58.33% reduction); all invalidation and cursor pairing checks pass |
| D2 | Incremental Markdown worker transport (init/append/finalize), tail-only request text, block-patch responses, version/offset/generation resync, terminal tree equality | Legacy full-text request/response transfer re-sends the whole buffer on every chunk: 35,127,296 request text chars for a 1 MiB stream | Incremental request text 1,048,576 chars (97.0149% reduction); response text 0 (vs 35,127,296); response JSON bytes 42,481,710 vs 140,550,762 (69.77% reduction); final blocks equal full parser |
| D3 | History read overlap (page + active-run read), critical path, terminal early proof skipping end recheck/preview, stale/aborted/switched-source fencing, empty-page path | Serialized read path baseline modeled as page 30 ms + range 10 ms + run row 20 ms + preview 30 ms = 90 ms | Observed critical path 70 ms (22.22% reduction); `getRun` and page start at 0 ms, preview at 40 ms; terminal early proof calls `getRun` once and preview 0 times; fencing checks pass |
| D4 | Bounded mounted rows over 30 pages, first-visible-row anchor stability across rewrite/resize/tail append, pinned selection/approval rows, bottom-pinned tail follow | Legacy non-virtualized list mounts all 60 rows for 30 exchanges | Max 22 mounted rows over 55 scroll samples (min 22 in steady scroll, 63.33% reduction); anchor `a13` drift 0 px on rewrite/resize/append (limit 1 px); pinning and tail follow pass |
| D5 | Sync batch budget/event limit, ordered control boundary, 2 MiB backlog backpressure and reliable work, preview readable-but-not-caught-up, retrying preview, projection fallback bytes/reason, A–B–A and host-scope fencing | One unbounded slice absorbs a 1,000-event burst: 2 commits, max commit delta 999 | Defaults 4 ms / 128 events / 2,097,152 B high-water; 1,000 events commit in 8 batches, max delta 128; backpressure reports 2 MiB high-water, 244 B backlog, 11 dropped at peak, drains to 0 with reliable work preserved; preview `readable-syncing` caughtUp=false; caught-up high-water 1; retry false; fallback `replay_projection_invalid` 488 B; fenced replies true |
| D6 | Independent connection/freshness/run/receipt fields, offline cached state, send-disabled reasons, unknown receipt, stopping/stop-failed, partial failure counts + retry scope, offline approval lock, reconnect submit | Pre-D6 targeted tests: desktop `AgentThread` + `ApprovalPrompt` 6 failed / 89 passed (95); mobile approval/dock/send/chat suites 9 failed / 258 passed (267) — missing offline/cache/preview/partial/stopping/unknown-receipt states | Desktop/mobile mappings pass all matrix cases; partial run reports `partial`, failedItemCount 2, retryScope `detailsOnly` on both; offline ApprovalPrompt preserves request, disables buttons, ignores keyboard, reconnect submits once; mobile offline approval locked `{approved:true,rejected:true}` |

D6 baseline counts come from the D6 implementation session's captured pre-change
runs (`/tmp/tenx-d6-baseline-desktop.log`, `/tmp/tenx-d6-baseline-mobile.log`);
the current suite re-verifies the behavioral contract rather than re-running the
pre-D6 tree.

## D1–D6 checks in this suite

- `tests/d1-cache.test.ts` (5 tests): dual-limit eviction, oversized whole-entry
  skip without orphan cursor, scope/binding/cursor/invalidate consistency, default
  budget baseline comparison, short-conversation LRU retention.
- `tests/d2-markdown-transport.test.ts` (5 tests): 1 MiB incremental vs legacy
  transport measurement, parser equivalence for prose/tables/code/split
  Chinese+emoji, invalidated-suffix patch reuse, version/offset/generation resync,
  finalize terminal equality. The ~19 s runtime is dominated by the 1 MiB parser
  comparison.
- `tests/d3-history-read.test.ts` (7 tests): overlapped dispatch + critical path,
  terminal early proof, newer terminal range preference, late early-response
  ignore, authoritative terminal end-check precedence, aborted partial recovery +
  source fence, empty page before range/preview scheduling.
- `tests/d4-virtual-list.test.tsx` (4 tests): 30-page scroll mount bound, anchor
  drift under rewrite/resize/tail growth, pinned selection/approval mounts,
  bottom-pinned tail follow.
- `tests/d5-sync-scheduling.test.ts` (7 tests): bounded batching + baseline mode,
  ordered control boundary, 2 MiB backpressure drain, preview not caught up until
  replay settles, retrying preview, fallback reason/bytes/no hole crossing, A–B–A
  and scope fencing.
- `tests/d6-execution-presentation.test.tsx` (5 tests): state-field separation
  matrix (desktop + mobile), stopping/stop-failed, nested failure counting and
  retry scope, distinct disabled reasons, offline approval lock + reconnect
  desktop render.

## Current run results

### Benchmark suite

```
Test Files  6 passed (6)
Tests       33 passed (33)
Duration    19.54s
```

### Regression suites (all exit 0, 38.4 s)

| Target | Command scope | Result |
| --- | --- | --- |
| Desktop (Vitest) | `src/features/agent`, `src/features/markdown`, `src/i18n`, `useFutureAccount*`, `useThreadDialogs*`, `AppShell.test.tsx` | 149 files / 2,263 tests passed |
| Mobile (Jest) | `src/features/chat`, `approvalState.test.ts`, `PendingApprovalCard.test.ts`, `useTimelineController.test.ts` (after `gen-version`) | 63 suites / 1,090 tests passed |
| Remote client (Jest) | full `packages/remote-client` suite | 34 suites / 741 tests passed |

No real product regression was found; no product code or docs were changed.

## Known boundaries

- **D1**: Byte accounting uses the shipped `estimateThreadMessagesBytes`
  heuristic (not heap/V8 measurement). The baseline is a simulated legacy
  unbounded 12-snapshot policy using the same estimator, not a checkout of the
  pre-D1 code. No p95 lookup latency or process RSS measurement.
- **D2**: The 1 MiB fixture uses 64 appends of 16 KiB (not 1,024 small chunks)
  to keep the O(n²) full-parser comparison around ~19 s. Legacy measurements come
  from the existing full-text responder implementation in the protocol module,
  invoked directly. JSON byte counts are a wire-size proxy, not structured-clone
  or worker heap cost. Response JSON reduction is 69.77% (not 97%) because block
  patches still carry parsed block objects.
- **D3**: Deterministic fake-timer latencies model the design's serial waits
  (page 30 ms, range 10 ms, `getRun` 20 ms, preview 30 ms). Not a real SQLite or
  host cold-start p95 measurement and does not exercise 10× history database size.
- **D4**: jsdom test with synthetic scroller geometry, mocked `MessageBlock`,
  fixed 100 px estimates and a fake `ResizeObserver`. Does not measure real
  browser layout, React Native/WebView mounting or image decode cost.
- **D5**: Deterministic in-memory fake-timer sync engine with a fake replay
  journal. No real NATS/Host interop, network bytes, or end-to-end device timing.
- **D6**: Pure state-mapping tests plus a jsdom render of desktop `ApprovalPrompt`
  and mobile `approvalDecisionDisabled`. Component/hook wiring (desktop
  `AgentThread`, mobile `ComposerDock` / `useSendMessage` / `ChatScreen`) is
  covered by the regression suites, not re-asserted in the independent file. No
  real-device visual/a11y or 5-second recognition measurements.
- Metrics are single-run deterministic fixture measurements, not statistical
  distributions; CI machines will show some timing variance for D2/D3 wall-clock
  figures.

## Regression guard

Re-run `node benchmark/tenx/verify.mjs all` before accepting future changes to
D1–D6. Any failure indicates either a behavioral regression or a contract change
that must be reflected in both the implementation tests and this independent
suite.
