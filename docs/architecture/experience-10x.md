# FutureOS 10× plan: from opening a conversation to using the result

[中文](experience-10x.zh-CN.md) · [Technical design and work breakdown](tenx-design.md) · 2026-12-21 · Proposal against `2ca4fa21d`. No implementation or new benchmark results.

> This page preserves the original targets. See [later D1–D6 checks and memory experiments](../../benchmark/tenx/README.md) for measurements, not evidence of overall acceptance.

## Start with one task

**Open a long conversation on desktop, type while reading it, then pick it up on a phone.** This journey crosses storage, Agent, Host, transport, rendering and user decisions. Measure waiting, memory and mistakes along that same path before optimizing six separate scores.

Next, help a first-time user get to their first deliverable. Then make disconnection, approval and failure recoverable without losing work. Demonstrate the whole task before showing component benchmarks. A client rewrite, a model change, moving features to the cloud, deleting history or stopping background work is not the starting strategy.

Fund two weeks of measurement and feasibility review before committing the remaining ten. Twelve weeks is a decision cycle, not a promise of six wins. Assign leads for research/design, desktop, mobile, Host/Agent and performance testing. Roles may overlap. With one team, serialize the work and extend the calendar rather than cutting validation.

## 1. Six claims require six kinds of evidence

B denotes the frozen baseline and C the candidate under identical conditions. **All targets are proposals. B and C are unknown.** Do not aggregate or multiply the six ratios. Visual appeal has no natural ratio scale. Measure avoidable failures and ask people for a direct judgment; ten times fewer failures does not mean ten times more delight.

| Goal | Primary criterion | Counterchecks |
|---|---|---|
| Performance | At fixed CPU, memory limit and event mix, sustain at least 10B correctly projected and displayed events/s without queue growth and with event-to-visible p95 ≤ 100 ms | Hold each load for 10 minutes. Compare order, final state and tool results. Report CPU seconds/10k events, energy and fairness |
| Speed | Both selection to a correct, readable, input-ready last screen and reconnect to a fixed watermark must have p95 C ≤ 0.1B | Separate cold/warm, readable/current, first text/completion. A skeleton, stale thread or queue notice is not a result |
| Usability | Proportion of first attempts where newcomers cannot independently finish the assigned task in three minutes ≤ 0.1B | Include help, abandonment, wrong target and timeouts. Also report time, actions and a single ease question |
| Interface | After five seconds with a randomized screen, proportion wrong about workspace, task state or next action ≤ 0.1B; any wrong answer fails the trial | Blind same-content preference ≥ 70% for C, ties not wins. Report clarity, aesthetics, focus order and contrast |
| Experience | Per 100 cross-device tasks, those forced by the product to resend, reopen, find their place or manually verify before continuing ≤ 0.1B; count once per task | Recovery time, result retrieval, voluntary reuse within seven days and trust. Deliberate cancellation is not an incident |
| Memory | For the whole product on the same device and workload, idle steady state, long-thread steady state and stress peak must each be ≤ 0.1B | Preserve features and visible content. Report paging, reloads, crashes and OS kills, not just JS heap, cache or incremental cost |

For every surface, device tier and scenario, publish B, C, ratio, 95% interval and sample size. Only claim success when the entire interval clears the threshold. A point estimate alone is inconclusive. No ratios for a zero baseline, timer-resolution noise or insufficient data. Distinguish meeting an absolute budget from achieving 10×. No product-wide claim if a primary scenario misses. Mark inapplicable criteria, such as visual preference for a headless Host, explicitly.

### Bound the opportunity first

- **Time:** if 1.4 of 2 seconds belong to unavoidable model and network waits, removing everything else yields at most 1.43×. Separate submit, local acknowledgement, Host receipt, first model text, paint and usable artifact. Use replay for attribution and live service for external claims. Measure the critical path, not the sum of stage p95s.
- **Memory:** an illustrative 800 MiB baseline implies an 80 MiB target. A 180 MiB shell and essential services already exceed it by 100 MiB. Present architecture options, migration cost and compatibility rather than relabeling a 90% cut in variable allocations as a total reduction.
- **People:** 20% to 2% failure is a tenfold reduction; success moves from 80% to 98%. A small interview study cannot establish a change from 1% to 0.1%. Report absolute differences and intervals, not silence as zero failures.

## 2. Evidence to revisit

| Existing evidence | Implication |
|---|---|
| [November remote experiment](../testing/remote-latency/07-p1-results.md): 5,000-item listing p50 fell from 229.39 to 11.82 ms, yet 50,000 items took 144.91 ms. Legacy runs did not share all gains | The 19.4× component result is not today's end-to-end baseline. Keep extreme directories, old formats and oversize fallbacks |
| [Mobile sync history](../internals/mobile/streaming-sync-performance.md) already describes snapshot plus delta. [History diagnosis](../guide/mobile-latency-diagnosis.md) separates readable from synchronized | Measure why fallback occurs, bytes transferred and actions available before catch-up rather than proposing snapshots anew |
| [Mobile performance record](../archives/verification/remaining-performance-2026-09-16.md) describes cache accounting and bounded scheduling. [Journal measurements](../guide/run-journal.md) did not show slower point reads simply from a larger database | Charged cache bytes are not heap, and disk is not memory. Identify owners and copies before considering storage changes |
| [Harness](../../harness/README.md) covers desktop, Expo web, terminal and live remote paths. [Screenshot guide](../guide/screenshots.md) supports repeatable views | Browser comparisons do not replace native WebViews, physical phones or people |

## 3. Freeze reproducible workloads

Use fixed synthetic or de-identified copies. Record build, dataset digest, model of device, OS, refresh rate, power and temperature. Small: 20 conversations of 20 messages each. Typical: 700 conversations with 1,000 messages in the selected thread. Stress: 5,000 conversations, 10,000 selected messages, 50,000 stream events, long tables, code, images and tool output. Separate short deltas, large blocks, legacy and oversize cases. Freeze content, event order and pacing. Do not shorten answers.

Use release builds on macOS, Windows, Linux, iOS and Android, with minimum supported and mainstream tiers and applicable x86-64/arm64 combinations. Start with one mainstream desktop and a low-memory Android phone. Test local, 40 ms RTT, 150 ms RTT with 1% packet loss, and a 10-second outage. Separate process cold start, first access in process and warm hits. A new process does not imply cold disk.

| Journey | Script and endpoint | Proposed first-cycle budget, not measured |
|---|---|---|
| J1 First use | With a usable account, launch, choose the right workspace, send and open the output. Measure sign-in separately | Mainstream desktop cold input-ready p95 ≤ 1.5 s; independent completion ≥ 95% |
| J2 Resume | Search for a specific old thread, open its tail, scroll up, leave and return | Local typical warm switch p95 ≤ 100 ms, first open ≤ 500 ms; drift ≤ one line |
| J3 Live interaction | Stream for ten minutes while typing, selecting, copying and stopping. Increase from 1 to 4 to 16 streams | Input-to-paint p95 ≤ 50 ms; stop feedback ≤ 100 ms, actual stop separate; no forced scroll |
| J4 Handoff | Open a running desktop task on phone, disconnect, reconnect, catch up, follow up and verify destination and result | At 40 ms RTT, cached readable p95 ≤ 300 ms; 1,000 short deltas caught up within 2 s after restoration. Report poor network separately |
| J5 Recovery | Trigger approval, denial, tool failure and uncertain delivery. Explain and recover or safely exit | ≥ 95% identify next action within five seconds; no duplicates, lost drafts or false success |
| J6 Long session | Two hours, 100 switches, 30 preview open/close cycles, five minutes idle | Return to ≤ 110% of warmed candidate steady state and compare absolute peak against B. No inflated idle baseline |

Pilot 30 paired runs per key latency cell, then at least 200 pairs in three or more randomized alternating batches. Use at least ten independent pairs for throughput and long runs. Resample by run; show p50, p95, worst case and failures. Include every attempt. Timeouts are at least the cutoff; report only a lower bound when a percentile falls in that region. Use one clock for local spans and request IDs across machines, never subtract unsynchronized timestamps.

Start with 6–8 each of newcomers, heavy users and mobile-first users for discovery only. Size the formal trial from pilot failure rates, two-sided 5% significance, ≥ 80% power and allowance for attrition. Assign by participant; use independent groups for first use and randomize side and order for preference. Give goals, not button hints. Two observers classify friction independently and reconcile disagreements. Cluster intervals by participant, pre-adjust multiple primary comparisons and use exact bounds for rare events. Keep consented timing and categories only; no raw conversations, paths or private screenshots in public reports.

## 4. Work packages conditional on evidence

| Priority / owner | Experiment and possible intervention | Acceptance and reversal |
|---|---|---|
| P0 Host / Agent | Split J2 into query preparation, rows, decoding, projection, IPC bytes and paint. If cost scales with total history, compare tail paging, on-demand detail and cancellation of obsolete reads | Aim for ≤ 2× initial read volume at 10× history. Search, paging and export must agree. Revert on missing, duplicate or reordered rows |
| P0 Desktop / shared rendering | Use the [list](../../desktop/src/features/agent/MessageList.tsx), [stream benchmark](../../desktop/scripts/streaming-markdown-benchmark.tsx) and [decode benchmark](../../desktop/scripts/storage-read-benchmark.ts) to isolate repeated work. Test stable block reuse, visible-region updates and frame batching separately | Check throughput, input and first text together. Preserve tables, code, IME, selection, copy, screen reader order and final text. Never coalesce away approval or terminal signals |
| P0 Mobile / remote | In the [sync engine](../../packages/remote-client/src/syncEngine.ts), separate hits, gaps, oversize snapshots and legacy replay. Measure serial trips, decode peak and stale responses. Remove unnecessary trips before testing byte limits | Cross old/new clients and hosts. Verify A→B→A, reordering and reconnect. Stale reads must not overwrite new state. Preserve drafts and flag uncertainty |
| P0 Runtime / clients | Account for J6 as below. Look for retained images, listeners, projections and previews before full copies across layers | Change one owner at a time. Reopening must meet J2. Revert on reload storms, interrupted background tasks or paging regressions |
| P1 Startup / Host | Compare empty and large workspaces. Defer only nonessential preview, index maintenance or secondary panels. Measure the second action too | Improve J1 without harming J2. Preserve migration, identity, permission and durability. Reject waits simply moved to the first click |
| P1 Terminal / CLI / channels | Reuse the event trace to measure TUI redraw, CLI first useful output, bridge acknowledgement and delivery. Measure headless Host idle and concurrency separately | Preserve responsive input, scripting contracts and single delivery. Never extrapolate desktop results |

### The memory ledger

1. Include application, attributable WebView renderer/GPU processes, Host, Agent and product helpers. Count embedded services once. Itemize phone and remote Host separately and show a combined task ledger. Disclose work moved to external tools.
2. Measure shell, essential services, empty thread, long thread, concurrent streams, preview peak and post-close idle. Use the final 60-second median for steady state and per-run maxima plus worst observed peak; check OS high-water counters for short spikes. Use physical footprint on macOS, PSS on Linux/Android, private working set plus commit on Windows and process footprint on iOS. Fix shared-page attribution, report ranges for uncertain shared costs and never compare raw MiB across OSes.
3. Per scenario, T = 0.1B. Subtract measured floor F. Initially allocate the remainder to active content 40%, rendering/media 30%, transport 15%, inactive caches 10% and reserve 5%. Reconcile with allocation traces. List unexplained differences; do not add heap to process footprint.
4. Release unused objects, remove duplicate representations, then bound in-flight bytes, decoded thumbnail size and inactive caches. Compare MiB saved per added reopen millisecond. Under pressure, discard reconstructible previews before inactive projections. Never discard drafts, unconfirmed actions or unique results.
5. If F ≥ T, stop fine-tuning. Compare the current architecture, on-demand nonessential services and a lightweight client prototype on floor, startup, offline use, package size and maintenance. Require room for active content before advancing. Decide major changes separately or publish the best feasible ratio and remaining gap.

## 5. Review three screens

**Workspace.** The desktop rail answers where, the center answers what is happening, and details expand on demand. Keep workspace and thread identifiable. Give a newcomer one clear starting action. Find recent work by name or artifact and preserve position on return. On mobile, default to a one-line title and status with rare actions in a menu; allow large text to wrap rather than hiding the target. Keep TUI shortcuts and keyboard paths visible.

**Working.** Stabilize the composer. Show new-content feedback instead of dragging a reader back to the bottom. Summarize tools by action, target and result with expandable detail. Show full target and consequences before approval. Expose openable artifacts and their locations. Use type, spacing, alignment and contrast for hierarchy; reserve emphasis for primary actions and pair status text with symbols.

**Blocked.** Explain what happened, whether it executed and what comes next at the point of failure. These are proposed messages, not claims of current behavior.

| State | Candidate copy | Behavior |
|---|---|---|
| Cached, not reconnected | “Syncing. Showing the last available version.” | Read and draft; do not claim current data |
| Sent, receipt unknown | “Delivery not yet confirmed.” | Check status first; do not silently resend side effects |
| Decision required | “Confirm saving to…” | Show target and effects, allow refusal, never auto-approve |
| Stop requested | “Stopping…” | Confirm stopped only after terminal state. Keep completed work |
| Partial success | “Two ready, one failed.” | Open successful items; retry only when scope is known |

Compare a dense and a guided variant of each screen blind using identical content. Cover empty, loading, long text, error, offline and complete states, English and Chinese, both themes, narrow screens, 200% type, soft keyboard, reduced motion and screen readers. Require 4.5:1 body and 3:1 large text contrast, 44 pt iOS and 48 dp Android touch areas, full keyboard paths, visible focus and focus return after dialogs. Future implementation needs real before/after captures and task recordings. No fabricated screens in this proposal.

## 6. Milestones and exit criteria

| Weeks | Lead and deliverable | Decision |
|---|---|---|
| 1–2 | QA freezes J1–J6, devices and data. Engineering supplies critical paths and memory floor. Research classifies failures and compares anonymous screens | Baseline or documented gap per goal. Choose two largest user-time costs, largest memory owner and most common misunderstanding. No speculative rewrite |
| 3–4 | Desktop and Host isolate J2 changes. Design tests workspace and artifact access. Runtime tests reclamation | Expand if at least one primary metric improves 30% without guardrail regression on initial devices; otherwise change hypothesis |
| 5–6 | Rendering and mobile cover J3/J4, legacy and weak networks. Research retests state recognition | Same task continues correctly across devices. Report readable and current separately, including tails |
| 7–8 | Experience leads J1/J5. Runtime completes J6 and architecture review | Publish actual ratios, headroom and a written architecture decision. Highlight misses |
| 9–10 | QA expands device, accessibility and formal user trials. Terminal and channels verify compatibility | Retest one combined candidate for interactions. Extend sampling instead of relaxing thresholds |
| 11–12 | Release lead stages internal, volunteer and broader trials, each ≥ 48 hours and predefined sample size | Separate shipping value from proving 10×. Ship stable net gains with honest labels |

Prioritize lost data, wrong threads, duplicate execution and false states. Otherwise rank weekly affected tasks × recoverable seconds / engineering person-weeks. Rank memory separately by excess MiB and share of constrained devices affected. Saving 0.4 seconds on 20,000 weekly switches yields about 2.2 hours versus 13 minutes for eight seconds on 100 exports. Prefer switching at equal cost unless rare harms dominate.

**Stop immediately** for lost content, skipped approval, duplicates, wrong destination or false success. Restore the previous path. Pause expansion on a reproduced > 5% regression in unrelated p95, peak memory, energy/task or bytes transferred. Track crashes, hangs, OS kills and model cost separately. Preserve quality. Name a rollback owner and old-data-compatible route before each trial. Do not bundle irreversible migrations with experiments.

### Fortnightly decision record

Copy a row per metric, surface and tier. Attach build, environment, sample location, failure recording or redacted image, memory attribution, reviewer and rollback criteria. Never backfill a baseline with a target.

| Scenario / metric | B → C | Sample / interval | Budget / 10× | Costs and gaps | Decision / lead |
|---|---|---|---|---|---|
| J2 desktop long-thread p95 | TBD → TBD ms | Pending | Open / open | Cold, warm and bytes read | Measure / desktop |
| J4 phone catch-up p95 | TBD → TBD ms | Pending | Open / open | Legacy and weak network | Measure / remote |
| J6 whole-product peak | TBD → TBD MiB | Pending | Open / open | Floor and shared pages | Measure / runtime |

The final report should answer: **How much less do people wait and which errors do they avoid? What did it cost? Which goals remain out of reach, and can the next investment change that?**
