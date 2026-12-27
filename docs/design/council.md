# Council: product and implementation design

[中文](council.zh-CN.md) · [User guide](../guide/council.md) · [Choice cards](choice-cards.md)

> Help one person sustain more work than they could manage alone, with time and freedom to create and focus.

## A brief is a decision in its own right

What needs a human decision, and what happens if it waits? Today separates decisions, creative invitations, usable results and gaps in ongoing checks. Only display deadlines, progress and reasons supported by evidence. Silence is not an all-clear. Let the reader focus on one item, return to the list and finish a fixed batch without new events rearranging it. Invitations are not blockers. Tool approvals are not business decisions.

A brief has four parts:

1. **Origin:** The executing device, project and source conversation. The reader should never have to guess where a reply will go.
2. **Background and goal:** The request, acceptance criteria, project goal and relevant explanation. Include only work from the same host, conversation, run and project. Deduplicate text. Never substitute the most recent work for a missing match.
3. **Interactive evidence:** Choices, trade-offs, estimates and version comparisons. Distinguish facts, user judgments and assumptions. Keep the original question readable even if an optional view fails.
4. **Human actions:** Snooze, skip, choose, add a note, open the conversation or explicitly submit. Keep the selection and destination in the footer. Remember the batch position and draft. On return, check the host, account, project binding and question version. An obsolete draft must not select an answer to a new question.

## One contract, native interactions

A phone can start work, review briefs, inspect results, leave feedback and manage ongoing responsibilities. Use a single reading order for narrow screens and large type. Keep infrequent actions in a menu and accommodate the keyboard, safe areas and back gestures. Desktop supports parallel comparisons, search and keyboard navigation. Remote desktop uses the same presentation but names the executing computer. Switching is not taking control, and taking control is not granting permission. Missing support must never redirect a request to localhost.

| Layer | Reuse | Boundary |
|---|---|---|
| Native screens | Introduction, summaries, details, evidence, reply bar and return path | React and React Native handle layout, motion and accessibility. The guide is skippable, replayable and never dispatches work. |
| [Shared reading model](../../packages/remote-protocol/src/councilBrief.ts) | Tour narrative, context matching and deduplication, draft selection, delivery and attention rules | Pure functions; no local directory reads or host connections. |
| [Protocol](../../packages/remote-protocol/src/council.ts) | Projects, work, questions, receipts, results, responsibilities and suggestions | Structured data, not execution authority. Optional display fields do not change ordinary replies. |
| [Host](../../host/src/council/mod.rs) | Account scope, project ledger, context, delivery, reconciliation and improvements | Local and paired clients share one authority. Clients cannot provide executor identities, bills or technical verdicts. |
| [Agent](../../agent/src/rpc/council.rs) | Check the original question, permissions, conversation settings and idle state at admission | Do not queue a decision that can expire. Unsupported Agents refuse the protected command; never retry as ordinary text. |

Discovery precedes the tour. On the first visit to Today, highlight the Council name, composer, briefs, projects, activity and settings (More on mobile). Show one tip above or below its actual control. On desktop, prefer a fully visible pending brief when there is room; otherwise use the Briefs tab. Mobile uses the actual bottom navigation. Never count a practice item as a pending decision.

Readers advance, go back or skip at their own pace. Prevent accidental activation of covered controls. Replay preserves the page, reading position and draft. Completion or dismissal is local to the device. Reposition on resize or rotation and keep the information usable without motion. Dictation belongs to the system keyboard.

### First visit: preview before committing

- [Shared starter logic](../../packages/remote-protocol/src/councilStart.ts) provides three bilingual practice briefs with no recipient, submit stamp or answer path. Load estimates on expansion. Practice choices stay inside the component, outside the ledger, counts, review queue and learning samples. A partial snapshot retains its warning; it is not an all-clear.
- Only opening Council requests [discoverProjects](../../host/src/council/discovery.rs). Status, settings and ordinary snapshots never launch scans. Snapshots carry counters only. A new host starts at `new`; `running` allows skipping, `ready` opens Projects, `skipped` returns to Today, and `error` allows retry. Paired clients share the account’s work-computer progress. A page never replaces the board. Hosts without discovery metadata offer only loaded title and folder suggestions.
- The [history reader](../../host/src/council/gateway/history.rs) enumerates ordinary conversations across workspaces without the inbox page limit. Respect current authority, storage identity, deletion, archive, origin and revision. Read four conversations at a time, walking pages of up to 250 entries and reassembling fragments. Exclude system, tool, reasoning, hidden and duplicate text. Keep up to 24 KiB of user text and 8 KiB of assistant text per conversation, sampling across long histories. Changed versions, unreadable pages and per-conversation timeouts count as failures, not empty histories. A failed scan can be retried.
- [Local grouping](../../host/src/council/discovery/cluster.rs) is the default. It weighs explicit project names, phrases and recurring user topics above assistant text and titles. Conversations can match across folders. A shared folder or title alone is not enough. No configured model is called. Synonyms or translations may not match. Review a topic in batches of up to 32 conversations, four batches per page. The suggestion count includes split batches, not just distinct subjects. Existing members are not offered for reassignment.
- Persist progress, proposed names, identifiers and versions, not extra copies of message bodies. A generation fences concurrent starts, stale cancellation and late writes. Two minutes without progress signals interruption. Disabling Council or signing out clears suggestions. Recheck origin, visibility, revision and membership on every page. Suppress stale groups, including their names. Unstamped members are read-only.
- On confirmation the [host](../../host/src/council/create.rs) creates one project per request. Probe the sessions again, then check the observed versions, memberships, duplicate names, duties and unsettled sends in a single write transaction. A conflict rolls back the group. Replay returns the original receipt; disconnects never trigger automatic retries. Files and conversation histories stay in place.
- The global Settings → Council tab owns enablement, model roles and improvements. The desktop gear and phone menu link to that setting on the chosen host. A quick pick switches to automatic selection and replaces one phase’s candidates, preserving other phases and the local-only flags of retained models. New models are not presumed local. The host enforces eligibility in fixed, suggestion and automatic modes.

### Entry, startup and automatic filing

- The [green dot](../../host/src/council/gateway/badge.rs) covers unsnoozed questions on the current computer’s Today page. The host checks about every 45 seconds and derives opaque identifiers from the account, session and run. Status reads reuse results less than two minutes old. Clients retain the latest 512 identifiers per account, computer and pairing. Only a visible foreground brief list records the actual snapshot as shown. This never answers a question. Examples, tool approvals and completed work alone don't trigger a dot.
- The startup preference is local to the device and off by default. Open once on a normal launch only if the identity and target are verified and the user has not interacted. Explicit navigation, reconnecting and re-pairing do not trigger it. This switch does not control filing on the host.
- [Automatic filing](../../host/src/council/discovery/organize.rs) is a separate per-account host setting, off by default. Council must be enabled and initial discovery `ready`. At most once per 15 minutes, rotate through 12 IDs, add up to four recent conversations and revisit up to four earlier candidates. Skip repeated body reads for unchanged revisions. By default, only consider ordinary top-level conversations readable in one complete page (up to 64 entries). Exclude waiting, approval-blocked, queued, running, previously dispatched, manually removed and duty-bound sessions.
- For default filing, only user text can nominate a project. Titles and assistant replies can veto a match. An existing project must have a unique matching name, be active and have no project memory record. Creation requires an explicit project name, a repeated distinctive name or corroboration across two conversations. Leave sensitive or ambiguous cases to the user. Recheck session versions before writing; verify lease, account, switches, discovery generation, projects and membership in the transaction. Do not persist additional transcripts. Turning off filing clears the cursor and candidate cache without undoing assignments. Disabling Council also turns off filing.

### Let a local model decide project membership

Explicitly set `FUTURE_COUNCIL_LOCAL_MODEL=8010/flash` before launching the work computer’s host process (example: `port/model`). This is process-wide and affects all accounts it serves. Do not enable it on a shared computer without consent. Only use a trusted, keyless local Chat Completions service with tool support. The host connects directly to `http://127.0.0.1:<port>/v1/chat/completions` without proxies, redirects or cloud fallback. Ensure the service itself neither forwards nor retains private records. Unset the variable and restart to revert. Rescan manually if initial discovery already finished. This does not turn on automatic filing.

- The [planner](../../host/src/council/discovery/planner.rs) uses temporary batch numbers. The starting context contains titles, the first 150 and up to 90 non-overlapping trailing characters of user text, and available project names. `read` pages through sampled text (400 user and 200 assistant characters), not unfiltered Agent records. `finish` submits names, member numbers and deferrals. Incomplete, duplicate, out-of-range or unsafe proposals cannot write. The model has no other tools, project memory or dispatch capability.
- Initial discovery processes windows of 32 eligible conversations with earlier proposed names, coalescing identical names. No lexical threshold is required. The user reviews proposals. Periodic filing uses the same rotation as before but samples long conversations across pages, without demanding a literal name match. Paused and memory-bearing destinations remain protected. Cache deferrals by model, available project names and history revision.
- Allow at most six inferences per batch, with a 30-second deadline per request. The periodic pass still has a 35-second overall deadline. Recheck the job before each inference. Failure never switches models or authorizes lexical auto-filing. New projects receive a name and memberships, not automatically inferred durable decisions.

## Interactive briefs: separate calculation from presentation

A brief does not need its own server. The host reads a versioned declaration, verifies the question and inputs, and returns bounded results. A list does not start an interactive instance. Mount controls only for the current question and release them on exit. Scenario changes cannot change the selection or send a response.

For example, place this block immediately before a regular single-choice `futureos-choice` with IDs `mist` and `dusk`. The question must make sense without the calculator.

```futureos-estimate
{"version":1,"source":"Printer quote before shipping","quantity":"Copies","unit":"CNY","levels":[100,300,600],"rows":[{"id":"mist","fixed":120,"each":5},{"id":"dusk","fixed":600,"each":3}]}
```

The [estimate adapter](../../host/src/council/gateway/choice/brief.rs) aligns rows by option ID and computes `fixed + level × each`. Limit input to 2 KiB, 2–5 strictly increasing levels and 2–6 options. Use nonnegative integers and minor currency units for fractions. Reject overflow, duplicates, missing rows, unknown fields and scripts. Clients recheck the calculation. There are at most 30 totals, with no request when switching levels. The source is the author's statement, not an independently verified quote.

A 3D view requires a pinned, trusted renderer, static alternatives and terminable isolated computation. Allow at most one active scene per visible client, with no frames while stationary, hidden or backgrounded. Dispose of geometry, textures and listeners on exit. Three.js is not a list dependency. [Apps](../guide/apps.md) provide useful packaging and lifecycle patterns, but their general TypeScript service is not an isolation boundary for generated code. Briefs cannot install scripts, read arbitrary paths, expose private ports or acquire device credentials.

## One coordinator, separate projects and deliveries

One entry point coordinates multiple projects without combining all their conversations. A work item can span runs. A follow-up inherits its requirements without overwriting the original receipt. References send verified IDs and titles only; crossing a project boundary requires an explicit destination and consent. Keep workspace rules, project memory, personal preferences and working methods separate.

- **Identity and storage:** The executing host keeps a SQLite ledger per platform and account under `~/.future/council/` (root overridable via `FUTURE_HOME`). The Agent still owns conversations in `agent.db`. Ledger separation is not OS user isolation. Disabling or signing out does not undo external actions.
- **Durability:** Scope drafts and outstanding IDs to account, device, question and version. Persist before sending. Request at most 32 original receipt IDs per refresh. Reject changed content under the same ID and accept identical answers from two devices only once. No record does not prove non-execution. An unconfirmed parent blocks a reply: exploration must not become a writable assignment.
- **Project memory:** Retrieve by project, applicable scope, time and visibility. Never silently omit mandatory constraints for capacity or permission reasons. Explicit reviews and rework can yield local suggestions, at most one per work and 20 outstanding per project. The user confirms a suggestion. Forgetting does not edit conversation history. If an old conversation cannot safely continue, use a clean one.
- **Delivery:** Distinguish saved, received, run ended, delivered and accepted by a user. Even manual delivery requires a successful, current terminal run that did not end in a question. A text preview is capped at 64 KiB and bound to work, run, evidence revision and byte digest. A reply is not an installable build. An old verdict cannot verify a new version. Feedback does not trigger deployment.
- **Responsibilities:** Draft, active, paused, expired and ended are independent from coverage, measured health and incident recovery. User satisfaction is not a technical pass. Only `council:inline-sha256:v1` checks host inline text against a pre-dispatch target of `sha256:<64 lowercase hex digits>`. It does not verify behavior, performance or installation. Repeated reports do not count as new checks. Unknown remains unknown without independent evidence.

### Workstreams within a project (accepted design, not yet shipped)

A project describes what the user is building over time. A workstream helps them pick up one part of it. For example, FutureOS is the project; Council, remote desktop, and release quality can be workstreams. **A workstream is a filtered view within a project, not a subproject.** It does not introduce another coordinator, budget, memory store or permission boundary.

- **Everyday use:** Open a project on all conversations. Pick a workstream to focus on related conversations, decisions and deliverables. Use a single-line filter on mobile and the same names and counts on both desktop surfaces. Restore the filter, position and draft when returning from the source conversation. Unclassified work remains in All and its briefs remain visible.
- **Overlap:** A discussion about a phone losing its remote connection can belong to both Mobile and Remote connections. Keep one conversation. Deduplicate by the original conversation, question or deliverable identity rather than adding workstream counts. Filtering alone must not change the green dot, read state, recipient or project membership.
- **Discovery:** A workspace is evidence, not ownership. Give the model the project goal, current workstreams, titles and chronological meaningful user turns. Let it request later user turns. Do not treat assistant replies as user intent or count relays, system notifications or a bare “continue” as new goals. The model may reuse, propose, merge or omit workstreams. No fixed taxonomy or quota. Initial excerpt depth controls reading cost, not which later turns may be read.
- **Corrections and reversal:** Give each workstream a stable identity within its project. Renaming preserves links; removing a workstream never deletes conversations. Respect explicit user assignments, exclusions and names on later passes. Remove a conversation from the old views when it leaves the project. Recheck membership and revision before applying an old suggestion. Splitting out an independent project requires separate confirmation.

Evaluate project assignment and the ability to find work within a project separately, varying input depth on the same cohort. Measure time to find the right conversation, missed conversations and manual corrections. Correct project assignment is not evidence of good workstream discovery. Initial and periodic filing currently produce only project-level suggestions or memberships.

### Start from what the reader saw

| Action | What the host checks | When state differs |
|---|---|---|
| Continue a conversation | The client supplies the observed session version and project, including an unassigned destination. Check membership generation, memory revision and Agent state. The Agent checks the last visible reply again at admission. | Moving away and back is a change. Never continue automatically with a missing version, changed ownership or new question. Refresh and review the destination and draft. |
| Review a delivery | Match the work, conversation, run and version. If the terminal marker or actual text indicates a question, this is not a delivery verdict. | Return to that brief and add a note to the reply. Missing or damaged files can still be reported. Do not count a comment on a question as a workflow failure. |
| Pause or end a check | Separate pending controls by responsibility ID. Record a definite rejection for an expired resume under its original request ID. | The reader can still end that check or pause a different one. A missing network response remains unknown, not rejected. |
| Snooze | Keep the question version separate from the wake time. The question returns on wake; cancelling the reminder does not erase a known deadline. | During retention, restore the deadline only to the same question. Never infer one from prose or carry it to the next question. |
| Read a large brief remotely | On a capable connection, responses above 512 KiB use 192 KiB chunks, up to 16 MiB per snapshot. Check the connection, account, enabled state and original access version for each chunk. | Do not finish an old read after account changes, disabling, unassignment or deletion of relevant records. Fetch a new view. Never route back to localhost or resubmit a change. Already delivered data cannot be recalled. |

### Limits

- Today is a synchronized summary, not a complete audit log or an exact delta since the last visit. Directory reads are bounded. Flag incomplete results. Search covers loaded records only.
- New assignments use the project brief and applicable shareable memory. Opening a result does not automatically transfer notes for that specific build to new work. Put durable constraints at project or stage level. Memory cannot change tool permissions.
- Ongoing checks depend on actual reports. Without a connected source, do not promise automated tests, release or repair. Estimates use a built-in calculator, not arbitrary executable code. Workflow changes need separate consent. One user's verdict cannot establish that one model is better than another.

## Improving how work is done

An incident may teach two different lessons. The project retains its own constraints; independent work outcomes inform whether to change handoffs or reviews. Model pools restrict planning, implementation and review, including the implicit default. A temporary assignment must not change an existing conversation's model. Unknown cost is not zero. A user's approval is not automatically a model quality score.

Explain what went wrong, which work informed the suggestion, what will change, which projects it affects and how to stop or reverse it. Compare like with like and keep doing nothing as an option. Removing a step also requires evidence. Separate proposing, adopting, observing outcomes and withdrawing. Never grant new permissions, widen data access, raise budgets, rewrite acceptance criteria or certify a change from its own output. No generated code without isolation and independent review. No paid trials or automatic repairs by default.

### From recurring rework to a reversible change

[Workflow improvements](../../host/src/council/learning/mod.rs) change a short instruction on future assignments. They are separate from project memory and model trials. They do not run assistant-written scripts. Suppose two magazine proofs omit the back cover. **Include a back cover** is a project requirement. **Check each requirement against evidence from this version** is a method worth trying.

1. **Observe.** Register new assignments only while observation, suggestions or managed trials are on and unfrozen. Do not backfill earlier work. Retain the latest 256 unpinned work IDs, not copies of conversations, evidence or quotes. Follow-ups count as part of the original assignment. Follow only an unambiguous, acknowledged chain in the same conversation, project and stage, up to 32 levels. Count its last step once.
2. **Suggest.** Observation alone makes no suggestions. When allowed, consider up to eight comparable assignments per project and stage over 30 days. Two requests for rework suggest checking evidence before delivery. Otherwise, two explicit failures suggest checking goals, limits, inputs and acceptance criteria before starting. Interruptions do not establish a cause. Limit each account to 64 open suggestions and trials. Display the sample and problem counts, not a causal claim.
3. **Try.** Adoption requires a person. Apply the change only to new assignments in that project and stage. Rebuild the full message before dispatch, refuse a mismatch and record the trial in the same transaction. An unknown receipt consumes a slot but cannot count as success. Replies do not consume more slots.
4. **Stop.** Stop after six admissions or 30 days, whichever comes first. Rework, failure or interruption stops further use. Pausing a project, freezing changes or disabling learning suppresses the instruction. The user can withdraw it at any time. Forgetting a source or moving it out of the project revokes affected suggestions. Do not propose the same version again in that project and stage after withdrawal. No negative signal is not proof of benefit or permission to expand the trial to other projects.

## Acceptance

Measure the coordination time a person must spend per acceptable delivery, excluding creative time they choose. Check correctness, performance, rework, total cost and waiting time alongside it. A tenfold reduction in required coordination time is a target, not a claim. Cover simultaneous replies, host changes, reconnects, replaced questions, revoked memories, wrong versions, missing checks, read-only requests, older clients, reduced motion and one-handed use. Report passing tests, unit coverage, simulated screenshots and hardware checks separately.
