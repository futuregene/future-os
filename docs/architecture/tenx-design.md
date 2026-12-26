# FutureOS 10× technical design: bound the work per interaction

[中文](tenx-design.zh-CN.md) · [Goals and J1–J6 acceptance](experience-10x.md) · Reference `1f4903b13` · Proposal only; no implementation or new measurements

> This page preserves the original targets. See [later D1–D6 checks and memory experiments](../../benchmark/tenx/README.md) for measurements, not evidence of overall acceptance.

**Start with three independent experiments: bound inactive desktop snapshots, reduce Markdown Worker copies, and shorten serial waits when opening a thread.** All three can be compared with the old path without a database migration or a public protocol change. Do not start with a UI rewrite, second persistent store or universal request cache.

All proposed capacities, time limits and gates below are experimental parameters, not current settings or demonstrated gains. Local acceptance is not proof of the [six overall goals](experience-10x.md).

## 1. Trace one journey

Open a 10,000-message thread on desktop, stream 1 MiB of Markdown, scroll up 30 pages, copy code, switch away and return. Join from a phone, disconnect for ten seconds, recover and follow up. Close previews on both and idle. Run a 20-message control. Freeze content, network, event order and model output. Measure live models separately.

| Span | Record | Decision |
|---|---|---|
| Selection to history page | Hit, queue time, SQL prepare/execute, rows and bytes read, IPC chunks | Small reads and large transfers suggest serialization; change queries only on read amplification |
| Page to correct input-ready tail | Projection, run enrichment, commit-to-paint, longest main-thread task, mounted rows | Separate blocked rendering from waiting; time stale preview separately |
| Delta to visible text | Sequence range, queue, estimated Worker traffic, parse, commit, paint | Charge delay to every source event, not just the last in a frame |
| Reconnect to catch-up | Fixed watermark, gaps, trips, snapshot decision, replay bytes, peak buffer | Separate network, Host read, decode and list commit |
| Open to five minutes after close | Process footprint, live workers, cache bytes, decoded pixels, subscriptions and active tasks | Distinguish floor, retained objects and allocator retention |

Correlate local action IDs, window and binding generations and run sequences. Never subtract clocks on different machines. Record counts and categories, not messages, paths or arguments. Compare detailed experimental tracing with tracing disabled. In the first two days chart the ten slowest traces, then use the parent plan's paired trials. Eliminating a stage worth 8% of elapsed time yields at most about 1.09×.

## 2. D1: bound desktop cache by count and bytes

[threadMessageCache](../../desktop/src/features/agent/threadMessageCache.ts) keys by thread, checks the Agent session and retains up to 12 arrays and cursors in access order. [useThreadMessages](../../desktop/src/features/agent/useThreadMessages.ts) seeds from cache then revalidates. Twelve short threads differ greatly from twelve long tool transcripts. Do not assume deep copies; inspect retainers.

1. The view owns active data. Charge reconstructible inactive snapshots. Keep the count cap and compare 8, 16 and 32 MiB totals with a per-item cap of one quarter. Initially skip oversized snapshots entirely. Never retain a `before` cursor that would skip missing recent messages.
2. Estimate strings, arrays, attachment metadata and structures on creation or replacement. Memoize only immutable objects; deduplicate references within a snapshot. Conservative overcharging across snapshots is acceptable if labeled. No full traversal per token or serialization just to weigh objects. Calibrate with sampled heap captures.
3. Subtract the old charge, insert and evict least recently used items to satisfy both caps. Hits only reorder. Invalidate on rebinding, deletion, sign-out and changes of Host or data root. Eviction drops references, never tasks, drafts or history.
4. If oversize misses hurt reopening, cache only complete tail exchanges with authoritative page boundaries. Bind messages, source, history state and previous cursor atomically. Miss rather than guess a cursor.

Cycle through twelve large conversations 100 times. Choose the smallest budget meeting J2 by hits, settled footprint and reopen p95. If estimated bytes fall but footprint does not, inspect other owners. Revert for wrong threads, missing history or > 5% warm-switch regression.

## 3. D2: transfer appended text and changed blocks only

The [Worker](../../desktop/src/features/markdown/streamingMarkdown.worker.ts) takes full text and returns text plus blocks. The [caller](../../desktop/src/features/markdown/useStreamingMarkdownBlocks.ts) already bounds work, reuses unchanged ASTs and accepts compatible older prefixes. Reuse after receipt cannot remove earlier structured cloning. Measure each engine.

If 1 MiB arrives in 1,024 equal submissions, sending the full prefix each time represents 512.5 MiB of logical one-way text versus about 1 MiB appended. Existing coalescing reduces submissions and engines may share storage. This is arithmetic, not a forecast of memory or speed.

| Proposed private message | Fields | Rule |
|---|---|---|
| Initialize/reset | Generation, revision, full source, live flag | First use, rewrite, new document or restart; discard previous boundaries |
| Append | Generation, base revision, end offset, new revision, suffix | UTF-16 code units as in JS indexing. Reset on version or length mismatch |
| Block patch | Generation, base and new revisions, first invalid block, replacement suffix, consumed length | Preserve earlier objects. Read text from main-thread source, no echo |
| Finish/resync | Final revision, terminal state or reset reason | Process completion even without text changes. Validate against a full final parse |

Allow one request in flight and one pending target per document. Derive pending data from the last acknowledgement, never just the newest token. Require provable append semantics or reset. Discard stale generations but show compatible prefixes to avoid starvation. Retain bounded fallback on failure; never synchronously parse an enormous document on the UI thread.

First change transport only, using the [existing parser](../../desktop/src/features/markdown/streamingMarkdownBlocks.ts) for boundaries and comparing trees. Consider incremental parsing separately. Table delimiters, list continuation, open fences, math and reference definitions can change earlier content. Invalidate from the earliest affected block, including a full reparse when uncertain.

Test short replies, 1 MiB streams, giant code fences, split CJK and emoji, rewrites, early completion and Worker crashes. Target ≥ 90% lower logical round-trip bytes for long streams, identical final text, links, copied output and tree, with no J3 typing or first-text regression. Stop if lower traffic has no critical-path benefit.

## 4. D3: shorten serial reads without losing recovery

[loadThreadHistory](../../desktop/src/features/agent/history/loadThreadHistory.ts) already pages, projects, calls `listRuns` over a time range, recovers aborted and failed runs, verifies `getRun` and merges the live preview. Failed runs may have no message; visible run IDs cannot replace the time-range query.

- **No protocol change first.** If active ID is known, try fetching tentative status alongside history. Query the time range after page boundaries arrive. Newer terminal evidence wins. Check source generation, run ID, intervening events and authoritative state at commit. Without reliable freshness keep the final verification; never resurrect a stopped run. Drop speculative reads if they merely duplicate work.
- **If large fields dominate**, compare existing [Host folded and single-exchange reads](../../host/src/agent_bridge/queries.rs) and [Agent handlers](../../agent/src/rpc/commands/session_lifecycle.rs). Verify semantics, permissions, old clients and detail retrieval. Compare three lightweight complete exchanges with the explicit ten setting; continue until the viewport fills. Summarize large tools only if details can reliably be reopened. Otherwise keep the existing page.
- **Only if SQL dominates**, separate preparation, execution, temporary sorting, decoding and rows. Inspect the actual plan for session and order bounds on 1×/10× history. Prefer existing indexes. Any new index must justify write, migration and disk costs. No new table this round.
- Validate ownership after waits and before caching or committing. Read cancellation must not cancel sends. Commit history and preview together. Preserve `hasMore`, `truncated`, retry, continue, stopped and model metadata. Never present a preview as complete.

Target ≥ 30% lower cold p95, ≤ 2× initial bytes at 10× history and no slower J2 warm switch. Check empty threads, failure before response, partial abort, settlement during read, rebinding and one huge tool result. Compare identities, order, state and actions, not text alone.

## 5. D4: separate fetched history from mounted views

[useMessagePaging](../../desktop/src/features/agent/useMessagePaging.ts) pins the expanded start and slices to the tail. Measure mounted nodes and layout time before introducing virtualization.

Use complete exchanges as layout units. Keep a pageable ordered index, mounting the viewport plus 1.5 screens each side with spacers elsewhere. Estimate by content type and cache measured heights by message, content revision, width bucket and font size. For image loads, resize and expansion, preserve the first visible message and its top offset. Follow only at the bottom; otherwise count new content.

Pin selection, keyboard focus, active approval and IME rows. For spanning selections pin the range or restore the original list. Mount search targets by ID before highlighting; copy-all and export use data, not DOM. Segment giant replies by stable blocks. Keep original paging for screen readers if order cannot be guaranteed. After 30 pages normal mounted count should plateau, drift ≤ one line, with identical copy and search results.

## 6. D5: reconcile gaps without mislabeling previews

[SyncEngine](../../packages/remote-client/src/syncEngine.ts) already supports full, incremental and snapshot recovery and navigation pruning at eight sessions / 16 MiB by default, exempting the selected session from eviction. Retain one reconciliation path. The UI must not advance a separate cursor.

| Condition | Action | Completion rule |
|---|---|---|
| Same source and run, contiguous prefix | Show validated cache; fill through fixed watermark H | Only mark that watermark current after contiguous application |
| Cold or replaced run | Read recent history, apply a supported valid snapshot then its tail | Match history and run; no cursor reuse across runs |
| Legacy, oversize or invalid snapshot | Existing paged replay, recording cause and bytes | Never skip holes; restart at confirmed prefix |
| Live arrivals during replay | Merge in run order, deduplicate and queue beyond H. Reconcile gaps | Compare with authoritative log. No duplicate actions |
| Host, account or thread switch | Fence generations; drafts stay with original target | Revalidate on return; titles are not identity |

Separate transport limits from UI work. Keep hard limits. Yield at 4 ms or 128 events, whichever comes first; compare 2/4/8 ms. Batch paint notifications only, preserving approval, failure and completion order. At an experimental 2 MiB high-water mark, pause pull where supported. For unpausable push, discard local copies only with guaranteed authoritative replay and trigger reconciliation. Preserve non-replayable operations in a separate reliable queue. Reduce the next page if native parsing alone exceeds budget; yielding cannot preempt a parse.

Inject duplicates, gaps, outages, late connections, replacement and A→B→A into 1,000 deltas. Measure preview, catch-up and follow-up acknowledgement separately. Match Host order, run and result digest, with zero wrong destinations. Observe and tune scheduling before proposing protocol changes.

## 7. D6: show actual execution state

Read connection, freshness, run state and send receipt separately. Map to title, explanation, primary action and disabled reason. Offline does not imply failed; readable does not imply safe to send. Integrate at desktop [AgentThread](../../desktop/src/features/agent/AgentThread.tsx), mobile [ComposerDock](../../mobile/src/features/chat/components/ComposerDock.tsx) and [submission](../../mobile/src/features/chat/composer/useComposerSubmission.ts). Share state semantics and cases before sharing UI components.

| Situation | Emphasis | Constraint |
|---|---|---|
| First use | Workspace, composer, one example | Start immediately when ready; show only the next missing prerequisite |
| Reading above live tail | Count and jump to latest | Preserve focus, selection and composer position |
| Offline approval | Target, consequence and reconnect | Disable confirmation, revalidate approval on reconnect |
| Lost connection after submit | Unknown delivery and check status | Reconcile by existing request identity. No automatic resend without proof of non-execution |
| Partial completion | Openable results and failed count | Retry only confirmed unsuccessful scope; otherwise show details |

Compare desktop navigation, work and optional details at 1280×800 and 1024×768. Collapse details before squeezing text. At mobile widths 360/390 default to a single title/status line and send or stop, rare actions in a menu; allow larger type to wrap. Compare stills before interactions. Measure five-second recognition, independent completion, mistaps and handoff interruptions. Apply the parent plan's theme, locale, keyboard, screen reader and 200% type gates. Never hide failures to lift preference.

## 8. Architecture decision for 10% footprint

Per OS, device and task, T = 10% of whole baseline footprint. Measure essential floor F and minimum incremental active content A on the same process tree without double counting. If F + A exceeds T, report the gap for this architecture immediately.

| Route | Experiment | Trade-off |
|---|---|---|
| A Current architecture | D1, D2, D4; release preview decoders and subscriptions on close, decode thumbnails to display size and originals on demand | Other windows or native owners may retain memory even when JS shrinks |
| B Reduce optional residency | Trial previews, inactive workspace indexing and idle Workers. Reuse under demand; compare immediate release with 30 seconds after last consumer | Reopen, reinitialization and wakeups may offset savings. Preserve background work, approvals and remote access |
| C Separate lightweight prototype | Only if the floor dominates, compare minimal native list, body, input and approval on the same Host with empty and long threads | A lower bound only, not product acceptance without Markdown, attachments, accessibility and platform maintenance |

Check phone image decoding, simultaneous JS/native retention and resume peaks. Attribute desktop WebView/GPU and embedded Agent correctly. Publish client, Host and combined costs for offloading. Separate live objects from allocator retention before platform experiments. Do not accept a forced-GC instant as steady state.

## 9. Delivery and stop rules

| Order | Unit | Tentative engineering days | Gate |
|---|---|---:|---|
| 0 | Traces, fixtures, baseline and floor | 4–6 | Explain tails and include short controls |
| 1A / 1B / 1C | D1 cache / D2 transport / D3 reads | 2–4 / 4–7 / 3–5 | Three independent switches; test separately then combined |
| 2A / 2B | D4 viewport / D5 scheduling | 5–9 / 4–7 | Only with evidence of layout or backlog cost |
| 2C | D6 state mapping and prototypes | 4–6 | Parallel; formal user study separate |
| 3 | Fault injection, devices, compatibility and combined regression | 5–8 | Same build and full journeys before staged release |

Excludes recruitment, design system replacement, native rewrite and migrations. Component owners maintain independent switches. Disable to restore the old path on next open. Caches are disposable; no persistent data depends on experimental formats. Stop for wrong threads, lost drafts, duplicate actions, missed approvals or false terminal states. Apply the parent 5% retest rule otherwise.

**First review:** Where is the largest wait? What survives close and who owns it? Which state most often prompts the wrong action? Answer before committing to two-sided virtualization, protocol changes or architecture replacement.
