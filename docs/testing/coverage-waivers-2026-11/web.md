# web (desktop vitest) — 2026-11 coverage waivers

**Metric A** — a line counts as uncovered iff its LCOV record is `DA:<line>,0`. The
summary percentages (istanbul `lines.pct`, llvm-cov "Lines") are not the acceptance number.

**Last measurement**: `test/cov-web` cut from `origin/dev-huichen@d8719bedb` (wave 3 merge),
`npx vitest run --coverage --coverage.reporter=lcov` on Node from `rust-toolchain.toml`'s
neighbour (the desk's Node 24; the suite also passes on 22).

**Result**: `DA:0` = **99** lines in **52** files for the lane as a whole (merge tree of
wave 10, `origin/dev-huichen@c35bda6ec`). **41** of them are waived here (37 `W2` + 4 `W8`);
the remote/settings group waived another **26** in `web-remote.md`; **32** remain — of which
the layout group's own residue is 8 lines, **5 declared OPEN** with the fixture each needs
(§OPEN) and 3 reachable-but-unwritten elsewhere in the lane.
wave 9, `origin/dev-huichen@5b15afe54`). **40** of them are waived here (36 `W2` + 4 `W8`);
the remote/settings group waived another **26** in `web-remote.md`; **35** are reachable and
not yet written — work items, not waivers.
tree of wave 8, `origin/dev-huichen@7c85ec1ad`). **37** of them are waived here (33 `W2` + 4
`W8`); the remote/settings group waived another **26** in `web-remote.md`; **40** are reachable
and not yet written — work items, not waivers.
(37 records: 33 `W2` + 4 `W8`); the other **114** are *reachable and not yet written*
— they are work items, listed per file in the campaign's working report, **not** waivers.

```bash
cd desktop
npx vitest run --coverage --coverage.reporter=lcov --coverage.reporter=json-summary
# Metric A with nothing but the lcov file (works from a clean clone):
awk '/^SF:/{f=substr($0,4)} /^DA:[0-9]+,0$/{split(substr($0,4),a,","); print f":"a[1]}' \
  coverage/lcov.info | sed 's|^src/|desktop/src/|'
```

Category names (`W1`–`W8`) are the ones defined in `.future/memory/coverage-llvm-cov.md`:
W1 cfg(windows) · **W2 defensive dead arm** · W3 OS failure injection · W4 race window ·
W5 attribution artifact · W6 ghost line · W7 mock closure · **W8 dead producer**.
That list was written for Rust/llvm-cov; only **W2** and **W8** map onto a vitest/istanbul
lane. **No row here is W3, W4, W5, W6 or W7** — nothing in this list needs another
platform, a broken filesystem, a race window, or a mock shape.

Each row states the code that makes it unreachable, the test that pins that code (where one
exists), and the falsifier. The ledger convention (`docs/testing/waiver-ledger.md`) applies:
**a waiver that cannot name its own falsifier is not evidence.**

## The 37 lines

| # | file:line | category | construct | pinned by |
|---|---|---|---|---|
| 1 | `desktop/src/lib/theme.ts:229` | **W2** | re-read guard: `if (mode !== "system") return` | `src/lib/theme.test.ts` :: *stops after a few attempts instead of polling for ever* |
| 2 | `desktop/src/features/terminal/tabs.ts:169` | **W2** | post-loop fallback `return used.size + 1` | `src/features/terminal/tabs.test.ts` :: *round-trips the view state* |
| 3 | `desktop/src/features/vibe/attention.ts:74` | **W2** | post-loop fallback `return waiting[0]!` | `src/features/vibe/VibeStage.test.tsx` :: *walks the queue in panel order and wraps* |
| 4 | `desktop/src/features/agent/threadMessageCache.ts:49` | **W2** | eviction's `if (oldest === undefined) break` | `src/features/agent/threadMessageCache.test.ts` :: *bounds snapshots and refreshes recency on reads* |
| 5 | `desktop/src/features/agent/NewConversation.tsx:181` | **W2** | effect's `setSelectedWorkspace(first.id)` | `src/features/agent/NewConversation.test.tsx` :: *falls back to the first workspace when the selected one disappears* |
| 6 | `desktop/src/components/layout/DeviceSelector.tsx:80` | **W2** | `takeOver`'s `if (!onTakeControl \|\| takingOver) return` | `src/components/layout/DeviceSelector.test.tsx` :: *says when another paired device is driving a machine* |
| 7 | `desktop/src/features/agent/ThreadHeader.tsx:65` | **W2** | `openUsage`'s `if (!thread?.agentSessionId) return` | `src/features/agent/ThreadHeader.test.tsx` :: *omits the button without an agent session and reports missing usage honestly* |
| 8 | `desktop/src/features/filetree/useFileTree.ts:55` | **W2** | LRU's `if (!oldest) break` | *(static: the cache is keyed by workspace path)* |
| 9 | `desktop/src/components/layout/RailViewSwitch.tsx:79` | **W2** | `viewAt`'s `if (!node) continue` | `src/components/layout/RailViewSwitch.test.tsx` :: *exchanges the two segments when one is dragged onto the other* |
| 10 | `desktop/src/features/vibe/VibeStage.tsx:437` | **W2** | `stepFocus`'s `if (slotCount === 0) return` | `src/features/vibe/VibeStage.test.tsx` :: *does not step past the ends of the row while reading* |
| 11 | `desktop/src/features/vibe/VibeStage.tsx:482` | **W2** | `vibe.open`'s `if (!focused) return` | `src/features/vibe/VibeStage.test.tsx` :: *falls back to the first cell when the tile the ring sits on has been filled* |
| 12 | `desktop/src/features/vibe/VibeStage.tsx:558` | **W2** | `vibe.queue.cancel`'s `if (!focusedLocal) return` | `src/features/vibe/VibeStage.test.tsx` :: *cancels from the input layer's own key* |
| 13 | `desktop/src/features/vibe/VibeStage.tsx:619` | **W2** | `vibe.attention`'s `if (!target) return` | `src/features/vibe/VibeStage.test.tsx` :: *jumps to the next cell that needs a human, and lands on its reading layer* |
| 14 | `desktop/src/features/vibe/VibeStage.tsx:674` | **W2** | `cellBody`'s `if (!catalog \|\| !cell.session) return null` | `src/features/vibe/VibeStage.test.tsx` :: *puts a host's pinned conversations in the grid beside this machine's* |
| 15 | `desktop/src/features/vibe/VibeStage.tsx:754` | **W8** | add-menu row's `if (cell) setFocus(cell)` — the producer is finite | `src/features/vibe/VibeStage.test.tsx` :: *adds a recent conversation from the tile's list, and rings it* |
| 16 | `desktop/src/features/vibe/VibeStage.tsx:945` | **W2** | `open-in-shell` row's `if (!focused) return` | `src/features/vibe/VibeMenu.test.tsx` :: *does not run a disabled row* |
| 17 | `desktop/src/features/vibe/VibeStage.tsx:1273` | **W2** | reading transcript's dblclick `if (!focused) return` | `src/features/vibe/VibeStage.test.tsx` :: *opens a host's conversation in the shell from the reading layer's transcript* |
| 18 | `desktop/src/features/settings/AccountPage.tsx:90` | **W2** | `handleRecharge`'s `if (!platformUrl) return` | `src/features/settings/AccountPage.test.tsx` :: *disables the recharge button until the platform URL is known* |
| 19 | `desktop/src/features/settings/EnvironmentPage.tsx:45` | **W2** | `handleSwitch`'s `if (!changed) return` | `src/features/settings/EnvironmentPage.test.tsx` :: *ignores a switch request while the picker matches the active environment* |
| 20 | `desktop/src/features/settings/CommunityEditionSection.tsx:27` | **W2** | `handleSwitch`'s `if (selected === communityEdition) return` | *(static: the save button is disabled on that same comparison)* |
| 21 | `desktop/src/features/runs/RunsPanel.tsx:167` | **W2** | `archiveFinished`'s `if (archiving \|\| finishedCount === 0) return` | `src/features/runs/RunsPanel.test.tsx` :: *renders the first page and appends another page near the bottom* |
| 22 | `desktop/src/features/terminal/TerminalPanel.tsx:469` | **W2** | `ErrorBar`'s `if (!error) return null` | `src/features/terminal/TerminalPanel.test.tsx` :: *shows a create failure with a retry and no home-fallback shortcut* |
| 23 | `desktop/src/components/layout/AppShell.tsx:1612` | **W2** | `handlePreviewLeftPanel`'s `if (showLeftPanel) return` | `src/components/layout/AppShell.test.tsx` :: *previews the collapsed rail on hover and drops it again on leave* |
| 24 | `desktop/src/components/layout/AppShell.tsx:1833` | **W2** | `openRemoteConversation`'s `if (conversation.desktopId === null) return` | `src/components/layout/AppShell.test.tsx` :: *opens a remote conversation on the machine that owns it* |
| 25 | `desktop/src/components/layout/ActivityRail.tsx:1826` | **W2** | `stepConversation`'s `if (walkableRows.length === 0) return` | `src/components/layout/ActivityRail.nav.test.tsx` :: *leaves the keys unclaimed on a section with no list* |
| 26 | `desktop/src/components/layout/ActivityRail.tsx:1844` | **W2** | `stepGroup`'s `if (groupStops.length === 0) return` | `src/components/layout/ActivityRail.nav.test.tsx` :: *walks to the next and previous conversation in the drawn order* |
| 27 | `desktop/src/components/layout/ActivityRail.tsx:1884` | **W2** | `stepDevice`'s `if (!onChangeDeviceFilter) return` | `src/components/layout/ActivityRail.remote.test.tsx` :: *shows only the chosen machine's conversations when one is filtered* |
| 28 | `desktop/src/components/layout/ActivityRail.tsx:2102` | **W8** | `featureItems.length > 0` branch's `<NavButton>` open (`featureItems` is a constant empty array, `:279` — dead producer) | `src/components/layout/ActivityRail.nav.test.tsx` :: *renders exactly the expected set of nav entries* |
| 29 | `desktop/src/components/layout/ActivityRail.tsx:2107` | **W8** | the same row's `onClick` (same dead producer) | same |
| 30 | `desktop/src/components/layout/ActivityRail.tsx:2755` | **W8** | collapsed rail's `featureItems.map((item) => { const Icon = item.icon;` | same |
| 31 | `desktop/src/components/layout/ActivityRail.tsx:2756` | **W8** | the same callback's `return (` | same |
| 32 | `desktop/src/components/layout/ActivityRail.tsx:2762` | **W8** | the same row's `onClick` | same |
| 33 | `desktop/src/components/layout/ActivityRail.tsx:2834` | **W2** | `sortThreads`' `return a.status === "active" ? -1 : 1` | `src/components/layout/ActivityRail.recent.test.tsx` :: *draws every conversation flat, with no heading for where it lives* |
| 34 | `desktop/src/components/layout/hooks/useAppSettings.ts:144` | **W2** | auto-approval fallback's `if (autoFallbackRef.current) return` | `src/components/layout/hooks/useAppSettings.test.tsx` :: *mirrors the UI language for automatic titles and preserves an explicit opt-out despite the enabled default* |
| 35 | `desktop/src/components/layout/hooks/useAppSettings.ts:155` | **W2** | sandbox fallback's `if (sandboxFallbackRef.current) return` | `src/components/layout/hooks/useAppSettings.sandboxFallback.test.tsx` :: *falls back to manual approval exactly once under StrictMode* |
| 36 | `desktop/src/features/agent/AgentThread.tsx:561` | **W2** | `thread.copyReply`'s `if (!lastReply) return` | `src/features/agent/AgentThread.test.tsx` :: *leaves the copy key unclaimed while the turn has no answer* |
| 37 | `desktop/src/features/agent/MentionEditor.tsx:284` | **W2** | the mutation effect's `if (!editor) return` | `src/features/agent/MentionEditor.placeholder.test.tsx` :: *tracks DOM edits even without an input event, without replacing the text or caret* |
| 38 | `desktop/src/features/agent/Composer.tsx:908` | **W2** | `dropSubmittedDraft`'s `if (!isCurrent() \|\| !editorRef.current \|\| draftKeyRef.current !== submittedDraftKey) return` | `src/features/agent/Composer.delivery.test.tsx` :: *keeps a draft typed after the send instead of restoring the refused message* |
| 39 | `desktop/src/features/agent/Composer.tsx:968` | **W2** | `installRecommendedSkill`'s `if (!reco?.card \|\| installingSkill) return` | `src/features/agent/Composer.skillRecommend.test.tsx` :: *installs, appends the slash command and sends on 安装并使用* |
| 40 | `desktop/src/features/agent/Composer.tsx:1006` | **W2** | `dismissRecommendedSkill`'s `if (!skillRecommendation?.card) return` | `src/features/agent/Composer.skillRecommend.test.tsx` :: *sends the original draft unchanged on dismiss* |
| 41 | `desktop/src/features/agent/Composer.tsx:511` | **W2** | `handleContextToolSelect`'s `if (toolId !== "compact" \|\| !onCompactContext \|\| compactionPending) return` | `src/features/agent/Composer.tools.test.tsx` :: *withdraws the /compact tool while a run is streaming* |

## 1. `theme.ts:229` — W2

The re-read after the native pin is cleared re-checks the mode before touching anything.

```ts
274: export function setThemeMode(next: ThemeMode): void {
275:   ensureSystemListener();
276:   if (systemRecheck) {
277:     clearTimeout(systemRecheck);
278:     systemRecheck = null;
279:   }
280:   mode = next;
```

`mode` is module-private and this is its **only** writer, and it clears the pending
re-read *before* the assignment, so a scheduled `recheckSystemTheme` can only run while
`mode` is still `"system"` — the one state in which line 229's guard is false.

- **Pinned by** `src/lib/theme.test.ts` :: *stops after a few attempts instead of polling for ever*
  — arms the re-read, advances the clock past all four reads, and asserts nothing is left scheduled.
- **Positive control (stated)**: give `setThemeMode` a second writer of `mode` (e.g. move line 280
  above the `clearTimeout`) → the pending callback observes `mode !== "system"` and line 229
  executes. Falsifier: any code path that assigns `mode` without clearing `systemRecheck`.
- Note: the only way it could run in a real engine is a timer already dequeued by the event
  loop in the same turn — not reachable by a deterministic test, which is why it is W2 and not W4.

## 2. `tabs.ts:169` — W2

```ts
155:   const used = new Set(all.map(tab => tab.titleNumber).filter(number => number > 0));
156:   for (let index = 1; index <= used.size + 1; index += 1) {
157:     if (!used.has(index))
158:       return index;
159:   }
160:   return used.size + 1;
```

The loop enumerates `1 … used.size + 1`; `used` holds at most `used.size` distinct values, so
at least one of those indices is free and the loop always returns. Line 160 needs
`used.size + 1` distinct values in a set of size `used.size`.

- **Pinned by** `src/features/terminal/tabs.test.ts` :: *round-trips the view state* (a tab
  carrying a number is the only way `used` is non-empty).
- **Positive control (stated)**: change the bound to `index < used.size + 1` → the loop can
  exhaust without returning and line 160 executes for a fully-numbered panel.

## 3. `attention.ts:74` — W2

```ts
59:   const waiting = keys.filter(key => reasons.has(key));
62:   if (!fromKey) return waiting[0]!;
63:   const from = keys.indexOf(fromKey);
64:   if (from === -1) return waiting[0]!;
65:   for (let offset = 1; offset <= keys.length; offset++) {
66:     const candidate = keys[(from + offset) % keys.length]!;
67:     if (reasons.has(candidate)) return candidate;
68:   }
74:   return waiting[0]!;
```

`waiting ⊆ keys` by construction, and the loop visits every key, so with `waiting` non-empty
it returns inside the loop. Line 74 needs a waiting key that is not in `keys`.

- **Pinned by** `src/features/vibe/VibeStage.test.tsx` :: *walks the queue in panel order and wraps*.
- **Positive control (stated)**: pass a `reasons` map keyed by a cell that is not in `keys`
  (`nextAttention(["a"], new Map([["b","failed"]]), "a")`) → line 74 executes.

## 4. `threadMessageCache.ts:49` — W2

```ts
46:   while (snapshots.size > MAX_CACHED_THREADS) {
47:     const oldest = snapshots.keys().next().value;
48:     if (oldest === undefined)
49:       break;
50:     snapshots.delete(oldest);
```

The loop's own condition guarantees `size > MAX_CACHED_THREADS ≥ 1`, so the map is non-empty
and its key iterator always yields a value.

- **Pinned by** `src/features/agent/threadMessageCache.test.ts` :: *bounds snapshots and refreshes recency on reads*.
- **Positive control (stated)**: set `MAX_CACHED_THREADS` negative (`size > -1` is true on an
  empty map) → line 49 executes on the first read.

## 5. `NewConversation.tsx:181` — W2

```ts
143:   const activeWorkspace
144:     = workspaceOptions.find(workspace => workspace.id === selectedWorkspace) ?? workspaceOptions[0];
147:   useEffect(() => {
148:     const first = workspaceOptions[0];
149:     if (activeWorkspace || !first) return;   // ← 147-149; the body is 149's sibling
```

`activeWorkspace` already falls back to `workspaceOptions[0]`, so whenever `first` exists
`activeWorkspace` is truthy; whenever `first` is missing the guard's second half fires. The
effect body (`setSelectedWorkspace(first.id)`) therefore has no state to run in.

- **Pinned by** `src/features/agent/NewConversation.test.tsx` :: *falls back to the first workspace when the selected one disappears*.
- **Positive control (stated)**: drop the `?? workspaceOptions[0]` fallback from line 144 →
  with a selection that no longer matches, `activeWorkspace` is undefined and the body runs.

## 6. `DeviceSelector.tsx:80` — W2

```ts
153: {held && onTakeControl
154:   ? (
155:       <button
...
158:         disabled={takingOver !== null}
159:         onClick={() => void takeOver(peer.desktopId)}
```

The only caller of `takeOver` is that button, which is rendered *only* when `onTakeControl`
is provided and is `disabled` while a takeover is in flight — both halves of line 80's guard
are already enforced one layer up.

- **Pinned by** `src/components/layout/DeviceSelector.test.tsx` :: *says when another paired
  device is driving a machine* (the row that carries the control).
- **Positive control (stated)**: render the control without `disabled` (or call `takeOver`
  from a second affordance) → line 80 executes.

## 7. `ThreadHeader.tsx:65` — W2

```ts
63:   function openUsage() {
64:     if (!thread?.agentSessionId) return;
72:   useCommand("thread.usage", openUsage, Boolean(thread?.agentSessionId));
```

The command is registered with `enabled = Boolean(thread?.agentSessionId)` and the button is
drawn under the same condition, so the handler cannot be reached for a thread without a session.

- **Pinned by** `src/features/agent/ThreadHeader.test.tsx` :: *omits the button without an agent session and reports missing usage honestly*.
- **Positive control (stated)**: register the command unconditionally
  (`useCommand("thread.usage", openUsage, true)`) and run it on a session-less thread → line 65 executes.

## 8. `useFileTree.ts:55` — W2

```ts
44:   while (cache.size > CACHE_MAX_ROOTS) {
45:     const oldest = cache.keys().next().value;
46:     if (!oldest) break;
47:     cache.delete(oldest);
```

`cache` is keyed by workspace root (an absolute path), so no key is the empty string — the
only falsy value a `string` key can take — and the loop's condition guarantees the iterator
yields. Line 47 (the `break`) needs an empty-string root.

- **Pinned by** *(static: `stateFor(root)` is only called with a resolved workspace path; `FileTreePanel.test.tsx` mounts the panel for that root)*.
- **Positive control (stated)**: mount a tree for the root `""` after filling the cache past
  `CACHE_MAX_ROOTS` → the eviction loop meets the falsy key and breaks.

## 9. `RailViewSwitch.tsx:79` — W2

```ts
76:   for (const id of order) {
77:     const node = nodesRef.current.get(id);
78:     if (!node) continue;
```

`nodesRef` is filled by the two segments' own ref callbacks, and the segments are rendered by
mapping the same `order` — a key in `order` therefore always has a node.

- **Pinned by** `src/components/layout/RailViewSwitch.test.tsx` :: *exchanges the two segments when one is dragged onto the other*.
- **Positive control (stated)**: render one segment without registering its ref → the drag
  walks past it and line 78 executes.

## 10–17. `VibeStage.tsx` — W2 ×7, W8 ×1

The panel registers a command for its **layer**, and the thing the command acts on can be
absent; each guard below is the case its own registration rule already excludes.

- **435 `stepFocus`, W2** — `slotCount = shown.length + (addSlot ? 1 : 0)` and
  `addSlot = hasAddSlot(shown.length) && columns*rows > shown.length`. With
  `shown.length === 0`, `hasAddSlot(0)` is true (`emptySlot.ts:49-51`) and the grid is at
  least 1×1, so `slotCount ≥ 1` always. Pinned by *does not step past the ends of the row
  while reading*. Control: make `hasAddSlot` false for an empty page.
- **480 `vibe.open`, W2** — `focused` is null only when `focusIndex === shown.length`, and the
  only branch producing that value is `ADD_SLOT_KEY` with `addSlot` true (`278-281`), in which
  case `addFocused` is true and the command returns at 475. Pinned by *falls back to the first
  cell when the tile the ring sits on has been filled*. Control: let `focusIndex` exceed
  `shown.length` while `addSlot` is false.
- **556 `vibe.queue.cancel`, W2** — registered as
  `useCommand("vibe.queue.cancel", …, layer === "input" && queue.queued.has(focusedLocal?.id ?? ""))`;
  with `focusedLocal` null the key is `""`, which no queue holds. Pinned by *cancels from the
  input layer's own key*. Control: register it unconditionally.
- **617 `vibe.attention`, W2** — `attention` is built only from `shown` (`344-360`), so
  `attentionCount > 0` implies a shown cell with a reason, and `nextAttention` necessarily
  returns one of `shown`'s keys. Pinned by *jumps to the next cell that needs a human, and
  lands on its reading layer*. Control: hand `nextAttention` a reason for a key outside `shown`.
- **672 `cellBody`, W2** — `members = vibeCellsOf(threads, catalogs, …)`: a member with a
  `desktopId` came from a catalogue in *this* render's `catalogs`. Measured 2026-11-01:
  withdrawing `catalogs` removes the member entirely, so the function is never called. Pinned
  by *puts a host's pinned conversations in the grid beside this machine's*. Control: keep a
  member across the render that drops its catalogue.
- **752 add-menu row, W8** — the row is produced by `recentChoices(threads, catalogs, new
  Set(members.map(cell => cell.key)))`, i.e. from conversations that are *not* members, so
  `cells.find(item => item.key === choice.key)` is `undefined` for every row it can emit: the
  producer is dead, not the consumer. Pinned by *adds a recent conversation from the tile's
  list, and rings it* (which shows the pin happening and the ring staying put). Control: pass
  `members` to `recentChoices` unfiltered.
- **943 `open-in-shell` row, W2** — the row carries `disabled: !focused`, and the menu's walk
  stops only on `:not(:disabled)` items (`VibeMenu.tsx:78-83`) and runs a row only when
  `!row.disabled` (`:84-88`). Pinned by `VibeMenu.test.tsx` :: *does not run a disabled row*.
  Control: let the walk land on a disabled row.
- **1271 transcript dblclick, W2** — the reading layer is only drawn when `shown.length > 0`
  (`1215-1217`), and no key moves the ring to "no cell" while that layer is open: the
  `ADD_SLOT_KEY` state is produced by the add tile, which exists only in the grid layer.
  Pinned by *opens a host's conversation in the shell from the reading layer's transcript*.
  Control: allow the reading layer to survive its last cell.

## 18–22. Settings, runs and the terminal — W2 ×5

Each is a handler whose only caller is a control disabled (or hidden) under the same
condition as the guard.

- **`AccountPage.tsx:60`** — `disabled={balanceStatus !== "unavailable" && !platformUrl}`
  (`:190`), and when `balanceStatus === "unavailable"` the same button calls `onRefreshBalance`
  instead (`:191`). **Measured 2026-11-01**: with `disabled` removed and the suite re-run,
  `DA:60` stays **0** (line 61 executes instead — the clicks that reach the handler all have a
  URL) and the two tests asserting the disabled state fail. So the arm needs *both* the
  attribute removed and a click the suite does not make; the falsifier is a click on a
  disabled button, which jsdom and every browser swallow.
- **`EnvironmentPage.tsx:45`** — the only caller is `disabled={!changed || busy}` (`:84`).
- **`CommunityEditionSection.tsx:27`** — the only caller is
  `disabled={selected === communityEdition || saving}` (`:52`). *(No dedicated test file:
  the page is exercised through `SettingsDialog`.)*
- **`RunsPanel.tsx:155`** — the only caller is `disabled={archiving || finishedCount === 0}` (`:182-184`).
- **`TerminalPanel.tsx:239`** — `ErrorBar` is rendered only under
  `{tabs.createError ? <ErrorBar tabs={tabs} /> : null}` (`:139`).

## Wave 11 (layout group's closeout) — row 41 added, five OPEN

The lane's residual went **100 → 99**: `MentionEditor:449` is covered (a conversation pick
whose `#` was edited away inserts nothing), and the context-tool guard joined the ledger as
row 41. Five work items are declared **OPEN** with the fixture each one needs — see the table
below the numbered rows.

## Wave 10 (layout group) — rows 38-40 added

The lane's residual went **103 → 101** (`Composer:422` — the queue taking the whole sentence
clears the stored draft with the box — and `Composer:498` — an answer about an earlier draft
must not send text the reader has since edited). Three `Composer` guards joined the ledger
(`:516`, `:573`, `:606`), each with its caller's own condition quoted as the evidence.

## Wave 9 (layout group) — no new rows

The lane's residual went **105 → 103** on the merged tree: `useRemotePeers:764` (one host's
snapshot must not rebuild another machine's catalogue — asserted by object identity) and
`TasksView:376` (a confirmation whose task was deleted under it deletes nothing). The
`Composer` six lines were triaged this wave and are **not** waived — they are four separate
interaction fixtures (the context-tool menu, the queue hand-back, the stale-evaluated-text
guard and the skill-card install/dismiss guards), which is work for a session that has the
menu fixtures open. `useRemotePeers:467` likewise stays a work item: the suite's
"version is not an object" case does not reach `readNumber` because the version gate refuses
the payload earlier.

## Wave 8 (layout group's wrap-up) — rows 36-37 added

The lane's residual went **157 → 151**: four guards on the way in and out of a draft are now
covered (`useComposerAttachments`' locked pasteboard and its stale native image,
`AgentThread`'s refused copy and its input-layer leave, `MentionEditor`'s zero-height caret),
and two further guards joined the ledger as `W2`.

## Wave 7 (layout group) — rows 34-35 added

The lane's residual went **159 → 157**: the rail's own deep-lineage walk (`ActivityRail:1038`)
and its "chain already open" branch (`:476`) are **reachable and now covered** — a looping
`parentSessionId` pair and a leaf → middle step both drive them, so no waiver was needed for
either. Two fallback guards in `useAppSettings` joined the ledger (`:144`, `:155`), and
`useAppSettings:55` was examined and is **not** waived (see the note below).

## Wave 6 (layout group) — rows 25-33 added

The lane's residual went **168 → 159** with three adapters covered (`ActivityRail`'s host row
from the keyboard, `VibeRemoteCell`'s five actions, `useNewConversation`'s pin flow), and nine
lines in `ActivityRail` were proven unreachable: one `W2` for each of the three walk guards
(their commands are registered only while they have somewhere to go), and the four-row block
driven by a module constant that is deliberately empty — one `W2` for the branch, three `W8`
for the mapper body. `sortThreads`' status tiebreak is the ninth (`W2`: its only caller
pre-filters to `status === "active"`).

## Wave 5 (layout group) — rows 23-24 added

The layout-and-interaction group's own residual went **76 → 57** in this wave (the lane's total
188 → 168), and two of its lines turned out to be guards no caller can reach, so this file gains
rows **23** and **24** (`AppShell.tsx:1058`, `:1261`) — both proven by their call sites being
rendered/called only under the opposite condition. One line was
examined closely and is recorded here as **reachable**, because the difference matters:

- `desktop/src/features/tasks/TasksView.tsx:376` — `confirmDelete`'s `if (!selected) return`.
  `selected` is `store.tasks.find(task => task.id === selectedId) ?? null` (`:261-264`), and the
  dialog that calls this stays up while the store keeps reloading: a task deleted by another
  client (or by the same schedule finishing) removes the row under an open confirmation. That is
  a state a test can build by changing the store between opening the dialog and pressing Delete,
  which is exactly why it is a work item and not a W2 arm.

## 23. `AppShell.tsx:1612` — W2

（重锚：合并 `dev-huichen@573f2eb27` 后该文件在上方多出 4 行，守卫现在在 **1612**；
下文引用的行号是采集时的。）

The left panel's hover-preview is armed by two elements, and **both are rendered only
while the panel is collapsed**:

```ts
1655:               {!showLeftPanel
1657:                     <div
1660:                       onMouseEnter={() => handlePreviewLeftPanel(true)}
1664:               {!showLeftPanel && leftOverlayOpen
1669:                       onMouseEnter={() => handlePreviewLeftPanel(true)}
1670| onMouseLeave={() => handlePreviewLeftPanel(false)}
```

`handlePreviewLeftPanel` (`1056-1060`) starts with `if (showLeftPanel) return;`, so the
only states that can call it are states where the guard is false by construction. It is
a guard written for a third caller that does not exist yet.

- **Pinned by** `src/components/layout/AppShell.test.tsx` :: *previews the collapsed rail on
  hover and drops it again on leave* — the two elements that call it exist only while the
  panel is collapsed.
- **Positive control (stated)**: render the hover edge unconditionally (drop the
  `!showLeftPanel &&` on line 1664) → with the panel shown, a hover reaches line 1058.
- **Falsifier**: any call site outside a `!showLeftPanel` branch.

## 24. `AppShell.tsx:1833` — W2

（重锚：同上 +4，守卫现在在 **1833**。）

The rail's merged-row opener splits the two kinds before it calls this shell handler:

```ts
ActivityRail.tsx:946:   const openRow = useCallback((row: MergedConversation) => {
947:     if (row.desktopId === null) {
948:       const thread = threadById.get(row.id);
950:         onSelectThread(thread);
951:       return;                       // ← this machine's rows never leave here
952:     }
953| onOpenRemoteConversation?.(row);
```

and `onOpenRemoteConversation` is only ever fed from that `else` branch (`AppShell.tsx:1474`
binds it). So `openRemoteConversation` (`1259-1262`) can only be called with a non-null
`desktopId`.

- **Pinned by** `src/components/layout/AppShell.test.tsx` :: *opens a remote conversation on
  the machine that owns it* (the positive half: a host's row does reach the shell).
- **Positive control (stated)**: route `openRow`'s local branch through
  `onOpenRemoteConversation` as well → a local row reaches line 1261 and returns.
- **Falsifier**: a second caller of `onOpenRemoteConversation` that can pass a local row.

## 25-33. `ActivityRail.tsx` — W2 ×5, W8 ×3

### 25-27 — the three walk guards

Each walk command is registered only while it has somewhere to go, so its own
empty-list guard cannot be reached:

```ts
1140:  useCommand("thread.previous", () => stepConversation(-1), listShowing && walkableRows.length > 0);
1141:  useCommand("thread.next", () => stepConversation(1), listShowing && walkableRows.length > 0);
1144:  useCommand("group.previous", () => stepGroup(-1), listShowing && groupStops.length > 1);
1145:  useCommand("group.next", () => stepGroup(1), listShowing && groupStops.length > 1);
1181:  useCommand("rail.device.next", stepDevice, listShowing && Boolean(onChangeDeviceFilter) && remotePeers.length > 0);
```

`stepConversation` (`1105-1107`), `stepGroup` (`1123-1125`) and `stepDevice` (`1163-1165`) are
their own only callers' targets — the guard inside each is the registration condition
repeated. The `thread.*`/`group.*` keys are absent with no rows at all, and
`rail.device.next` is absent without `onChangeDeviceFilter` or any paired machine.

- **Pinned by** `ActivityRail.nav.test.tsx` :: *leaves the keys unclaimed on a section with no
  list* (the key does not even fire, and is not consumed), *walks to the next and previous
  conversation in the drawn order* (the positive half), and `ActivityRail.remote.test.tsx` ::
  *shows only the chosen machine's conversations when one is filtered*.
- **Positive control (stated)**: register each command unconditionally (`useCommand(id, fn)`)
  → pressing the key on an empty list reaches line 1107 / 1125 / 1165.
- **Falsifier**: a second caller of `stepConversation`, `stepGroup` or `stepDevice`.

### 28-32 — the feature rows (one W2, three W8)

`featureItems` is a module constant, deliberately empty:

```ts
166: // Data / Skill entries are temporarily hidden from the navigation:
167: // these modules have been deprioritised (see PLAN.md "Next Priorities").
168: const featureItems: Array<{ id: ActivitySection; label: string; icon: LucideIcon }> = [];
```

so `featureItems.length > 0` (`1356`) is always false and `featureItems.map(...)` (`1683`)
never calls its callback. Lines 1360/1365 are the dead branch (W2); 1684/1685/1691 are the
never-invoked mapper body (W8 — the producer is the constant, and it produces nothing).

- **Pinned by** `ActivityRail.nav.test.tsx` :: *renders exactly the expected set of nav entries*
  — the labelled set is asserted verbatim, so a re-enabled feature row makes that test
  fail before it can silently appear.
- **Positive control (stated)**: give the constant one entry → both blocks render and all
  five lines execute.
- **Falsifier**: any assignment to `featureItems` besides the empty literal.

### 33 — `sortThreads`' status tiebreak

`sortThreads` is only ever called on threads already filtered to one status:

```ts
371:   const visibleThreads = useMemo(
372:     () => sortThreads(threads.filter(thread => thread.status === "active")),
373:     [threads],
374:   );
```

so the comparator's `a.status !== b.status` (`1760`) cannot be true and the `-1 : 1` arm
(`1761`) is unreachable. The tiebreak stays as defence for a second caller that does not
pre-filter.

- **Pinned by** `ActivityRail.recent.test.tsx` :: *draws every conversation flat, with no
  heading for where it lives* (the list's own order is what those assertions read).
- **Positive control (stated)**: call `sortThreads` with an unfiltered list (one active, one
  archived) → line 1761 executes.
- **Falsifier**: a caller of `sortThreads` that does not pre-filter by status.

## 34-35. `useAppSettings.ts:144`, `:155` — W2 (one measured)

Both fallback effects write their tier once and then guard against writing it again:

```ts
138:   useEffect(() => {
139:     if (!autoFallbackRequired) { autoFallbackRef.current = false; return; }
143:     if (autoFallbackRef.current) return;          // 144
145:     autoFallbackRef.current = true;
146:     void changeSettings({ approvalTier: "sandbox" });

149:   useEffect(() => {
150:     if (!sandboxFallbackRequired) { sandboxFallbackRef.current = false; return; }
154:     if (sandboxFallbackRef.current) return;        // 155
156:     sandboxFallbackRef.current = true;
```

Both requirements are tier predicates — `approvalTier === "auto"` with a signed-out session
(`automaticApproval.ts:12-13`) and `approvalTier === "sandbox"` on an unavailable probe
(`useSandboxAvailability.ts:44-53`) — and the write in between changes that very tier
optimistically, so the next render's requirement is already false and the ref is reset by the
`if (!…Required)` branch before the guard could be reached. The suite's own header says the
same in prose (*"What keeps the count at one is the optimistic update inside `changeSettings`
… not the `sandboxFallbackRef` guard"*).

- **Pinned by** `useAppSettings.sandboxFallback.test.tsx` :: *falls back to manual approval
  exactly once under StrictMode* (155's half) and `useAppSettings.test.tsx` :: *mirrors the UI
  language for automatic titles…* (the write path that both arms depend on).
- **Positive control (measured, 2026-11-01)**: delete the optimistic
  `setAppSettings(current => ({ ...current, ...patch }))` from `changeSettings` and re-run the
  sandbox suite → **`DA:155` becomes 1** (the guard executes) with both tests still green;
  restore it and the line returns to `DA:0`. For `:144` the same edit in a suite that drives the
  auto → sandboxfallback is the control (stated, not run: no such suite yet).
- **Falsifier**: a render in which the requirement is still true after the write — i.e. a
  fallback whose target tier satisfies its own predicate.

## Not waived, and why: `useAppSettings.ts:55`

`adoptSettings(loadedAppSettings)` in the load-mirroring effect. Two attempts to reach it
failed: (a) a load that resolves late with a non-default payload — the hook's own mount-time
title-language sync calls `changeSettings`, which sets `dirtyRef.current = true` synchronously
(`useAppSettings.ts:61`), so the effect skips; (b) the same test with the mount sync deleted
from the source — `DA:55` stayed 0, so the arm is blocked a second way as well (the resource's
`loadedAppSettings === DEFAULT_APP_SETTINGS` short-circuit is the other half). It stays a
**work item** until someone finds the seam that produces "loaded, not default, not dirty";
calling it W2 here would be an assertion this file cannot back.

## 36-37. Two guards whose subject the same commit already provided

### 36 — `AgentThread.tsx:349`

```ts
347:   useCommand("thread.copyReply", () => {
348:     if (!lastReply)
349:       return;
...
354:   }, ownsCommands && lastReply !== null);
```

The command is registered with `enabled = ownsCommands && lastReply !== null`, so the handler
only exists in the renders where `lastReply` is non-null; the guard is the registration
condition written a second time.

- **Pinned by** `AgentThread.test.tsx` :: *leaves the copy key unclaimed while the turn has no
  answer* — with no answer the key is not even claimed (`defaultPrevented` false), which is the
  observable half of that condition; *copies the last reply* is the positive half.
- **Positive control (stated)**: register it unconditionally (`useCommand("thread.copyReply", fn)`)
  → pressing `⌘⇧C` on a transcript with no answer reaches line 349.
- **Falsifier**: a caller of the handler that is not the registry.

### 37 — `MentionEditor.tsx:201`

```ts
198:   useEffect(() => {
199:     const editor = editorRef.current;
200:     if (!editor)
201:       return;
```

`editorRef` is attached by the `[role=textbox]` element this component renders in the same
commit the effect belongs to, so by the time the effect runs the ref is always set: the
component has no branch that renders without it.

- **Pinned by** `MentionEditor.placeholder.test.tsx` :: *tracks DOM edits even without an input
  event, without replacing the text or caret* — the effect's real job, driven through the
  element the ref points at.
- **Positive control (stated)**: return `null` from one render path (e.g. behind a prop) without
  changing the effect's deps → the effect runs with `editorRef.current === null` and line 201
  executes.
- **Falsifier**: a render in which the editor element is absent while the effect still runs.

## 38-40. `Composer.tsx` — three guards whose subject the caller already checked

### 38 — `:516`, the submitted draft's drop

```ts
499:     const submittedDraftKey = draftKeyRef.current;
503:     const isCurrent = captureOperation();
514:     const dropSubmittedDraft = () => {
515:       if (!isCurrent() || !editorRef.current || draftKeyRef.current !== submittedDraftKey)
516| return;
...
545| dropSubmittedDraft();
```

The function is called **synchronously at 545**, in the same block that captured the token
(`503`) and read the ref (`499`); between the capture and the call no render, unmount or
draft switch can happen, so all three disjuncts are false by construction. The guard is the
shape the *other* sibling (`restoreComposer`, `:533`) genuinely needs — it runs from a promise
continuation — written on the one that does not.

- **Pinned by** `Composer.delivery.test.tsx` :: *keeps a draft typed after the send instead of
  restoring the refused message* (the box is emptied at send; a draft typed later survives).
- **Positive control (stated)**: move the `dropSubmittedDraft()` call into the send promise's
  `.then` (its sibling's position) → a draft switch during delivery reaches line 516.
- **Falsifier**: an asynchronous call site for `dropSubmittedDraft`.

### 39 — `:573`, install

```ts
626:       {skillRecommendation?.card
628:             <SkillRecommendCard
630:               installing={installingSkill}
633:               onInstall={() => void installRecommendedSkill()}
SkillRecommendCard.tsx:45:          disabled={installing}
```

`installRecommendedSkill`'s only caller is the card's install button, which exists only while
`card` is truthy (`626`) and is `disabled={installing}` while the install runs
(`SkillRecommendCard.tsx:45`) — both halves of the guard are enforced one layer up.

- **Pinned by** `Composer.skillRecommend.test.tsx` :: *installs, appends the slash command and
  sends on 安装并使用*.
- **Positive control (stated)**: call `onInstall` from a second affordance that is not disabled
  while installing → `installingSkill` is true and line 573 executes.
- **Falsifier**: an install trigger outside the card.

### 40 — `:606`, dismiss

```ts
446:       if (reco.card && !cardHandledRef.current) {
449:         dismissRecommendedSkill();
626:       {skillRecommendation?.card
632:               onDismiss={dismissRecommendedSkill}
```

Two call sites, both already conditional on a card: the send path checks `reco.card` before
calling (`448`), and the button is rendered under `skillRecommendation?.card` (`626`). So the
guard's condition cannot be true.

- **Pinned by** `Composer.skillRecommend.test.tsx` :: *sends the original draft unchanged on
  dismiss*.
- **Positive control (stated)**: call `dismissRecommendedSkill()` from a path that does not
  check the card (e.g. an unmount cleanup) → line 606 executes.
- **Falsifier**: a dismiss trigger while no card is on screen.

## 41. `Composer.tsx:511` — W2

```ts
237:   const contextTools = useMemo<ContextToolOption[]>(() => {
238:     if (!onCompactContext || sending || compactionPending)
239:       return [];
240:     return [{
241:       id: "compact",
```

The handler's only caller is a row of that list, and the list is built under the *negation*
of all three disjuncts: it is empty without `onCompactContext`, empty while `sending`, empty
while `compactionPending`, and its one entry is always `id: "compact"`. So a row can only be
selected in a state where the guard is false — and the suite already asserts the withdrawal
(`type("/compact")` finds no row while pending).

- **Pinned by** `Composer.tools.test.tsx` :: *withdraws the /compact tool while a run is
  streaming* and *offers the /compact tool only when the session can compact, and runs it once*.
- **Positive control (stated)**: call `handleContextToolSelect("compact")` from a pending
  compaction (e.g. through a second entry point) → line 249 executes.
- **Falsifier**: a context tool whose id is not `compact`, or a menu that lists rows while the
  guard's conditions hold.

## OPEN — work items this campaign could not close

These are **not** waivers: each needs a fixture that does not exist yet, and the reason is
recorded so the next session starts where this one stopped.

| file:line | what is missing |
|---|---|
| `desktop/src/features/vibe/VibeStage.tsx:754` | With the add menu's exclusion of what the panel already shows (`:736`) opened, the row's `cells.find` still misses: the existing pin clicks a recent row that is not yet a cell. Needs a click on a conversation that **is** already a cell. Round 6 measured the gate (it is that exclusion) and could not make the existing test click through it — `coverage/2026-12/web6/adjudication.md`. |
| `desktop/src/features/vibe/VibeStage.tsx:945` | The cell menu is only drawn on a focused cell, so `disabled: !focused` is dead where it is drawn. Needs a seam or a second entry point that draws the menu with no focus — not a fixture. |
| `desktop/src/features/agent/Composer.tsx:908` | The call at `:936` runs synchronously after `captureOperation()` with the editor mounted, so all three disjuncts are invariants of the call site. Needs a product seam (or a send that outlives the editor) — `coverage/2026-12/web6/adjudication.md`. |
| `desktop/src/components/layout/hooks/useAppSettings.ts:55` | `adoptSettings(loadedAppSettings)`. Two attempts failed (a late-resolving load; the mount-time language sync removed) and both left the line at `DA:0`; the seam that produces "loaded, not default, not dirty" has not been found. |

Three rows that stood here in the previous version are gone, and for the reason the audit can
check rather than because the text got old: `AppShell.tsx:573-575` (the `pinCreated` callback
behind a wholesale hook mock) and its dialog flows read `DA:573 = 728`, `DA:574 = 181`,
`DA:1790 = 3` in the current lcov — covered by tests added in rounds 1/2 — and
`useRemotePeers.ts:467` was re-anchored to the ledger's own row for `readNumber` (`:612`,
adjudicated by pin repair in round 4).

**Row 5 is not a waiver either, and it is not a fixture gap:** `NewConversation.tsx:176-182` is
dead code. Opening the `?? workspaceOptions[0]` fallback above it executes the effect's
`setSelectedWorkspace(first.id)` (`DA:181 = 2`) and the whole `NewConversation` suite stays green,
i.e. nothing depends on the effect. Work item: delete it (product change, needs review).

**Row 5 is not a waiver either, and it is not a fixture gap:** `NewConversation.tsx:176-182` is
dead code. Opening the `?? workspaceOptions[0]` fallback above it executes the effect's
`setSelectedWorkspace(first.id)` (`DA:181 = 2`) and the whole `NewConversation` suite stays green,
i.e. nothing depends on the effect. Work item: delete it (product change, needs review).


## How to retire a row

A row leaves this file only together with the change that makes its line reachable, and the
change must be accompanied by a test that executes it. Re-run the command in the header and
confirm the line is gone from the `DA:0` list; a row whose line has disappeared *without* such
a test means the measurement moved, not the code — check the denominator (`lines.total`, which
is 16331 for this lane and identical across the campaign's four runs so far).

---

# 2026-12-09 复核（本轮，`test/cov2-web`）

上一版的数字测于 `d8719bedb`/wave 10 前后，源码此后改过一轮。本轮在同一分支上
**先重测、再动手**，本节记录的每个数字都来自下面这条命令的输出，不是估算。

```bash
cd desktop
node --version   # v26.3.0
npx vitest run --coverage \
  --coverage.reportsDirectory=/Users/geilige/future-os/coverage/2026-12/web/final/raw \
  --coverage.reporter=lcov --coverage.reporter=json-summary
# 456 files / 6494 tests 全绿，墙钟 21 s（coverage 结束后 --coverage 汇总另计）
python3 /Users/geilige/future-os/coverage/tools/lcov-missed.py \
  /Users/geilige/future-os/coverage/2026-12/web/final/raw/lcov.info --filter src/ \
  --json /Users/geilige/future-os/coverage/2026-12/web/final.json
```

**结果（口径 A，`DA:<line>,0`）**：开工 `668` 行 / `106` 文件 → 收工 `481` 行 / `100`
文件；可执行行 `20093`，命中 `19612`，即 `97.606%`。逐文件差值的和恰好是 `-187`，
没有文件变差（`coverage/2026-12/web/{before,final}.json` 可复算）。

## 本轮清掉的行（8 个文件，187 行）

| 文件 | before → after | 由谁覆盖 |
|---|---|---|
| `features/agent/FusionActivity.tsx` | 46 → 0 | 新增 `FusionActivity.test.tsx`（14 例） |
| `components/layout/AppShell.tsx` | 82 → 37 | `AppShell.test.tsx` 159 → 172 例 + 新 `AppShellDialogs.test.tsx`（3 例） |
| `features/settings/FusionSettingsPage.tsx` | 33 → 0 | `FusionSettingsPage.test.tsx` 7 → 18 例（含远端页） |
| `features/terminal/remoteTerminal.ts` | 22 → 0 | 新增 `remoteTerminal.api.test.ts`（15 例）+ `remoteTerminal.test.ts` 14 → 23 例 |
| `components/layout/AppShellDialogs.tsx` | 17 → 0 | 新增 `AppShellDialogs.test.tsx` |
| `integrations/storage/threads.ts` | 13 → 1 | 新增 `threads.commands.test.ts`（15 例，表驱动钉命令名与参数） |
| `features/fusion/FusionStepBody.tsx` | 7 → 0 | 新增 `FusionStepBody.malformed.test.tsx`（6 例） |
| `integrations/fusion/queries.ts` | 5 → 0 | 新增 `queries.test.ts`（8 例） |

## 台账审计：41 行里 20 行的行号已经不存在

用本轮 lcov 逐行回查本文件表格里的 41 条记录，结果是三类，**"没有 DA 记录"不是"已豁免"**：

| 状态 | 条数 | 处理 |
|---|---|---|
| 该行现在有命中 | 12 | 记录已失效，删除（见下） |
| 该行仍是 `DA:x,0` | 9 | 豁免仍成立，原样保留 |
| **该行在这份 lcov 里没有 DA 记录** | **20** | 源码/`v8 ignore` 改动使行号漂移，**按原文无法复验** |

重锚成功的只有 3 条（构造原文在当前文件里唯一命中，且新行仍是 `DA:0`）：

| 旧 | 新 | 构造 |
|---|---|---|
| `features/terminal/tabs.ts:160` | `:169` | post-loop fallback `return used.size + 1` |
| `features/agent/NewConversation.tsx:149` | `:181` | effect's `setSelectedWorkspace(first.id)` |
| `components/layout/ActivityRail.tsx:1761` | `:2834` | `sortThreads` 的 `return a.status === "active" ? -1 : 1` |

其余 17 条（VibeStage ×4、ActivityRail ×5、Composer ×3、AccountPage、TerminalPanel、
AppShell:1058、MentionEditor、useFileTree）标 **OPEN：需重锚**，本轮不引用它们作为证据。

复验脚本（可复跑，drifted 非零时以退出码 1 结束，防止把"漂移"读成"已豁免"）：

```bash
python3 coverage/2026-12/web/waiver-audit.py \
  coverage/2026-12/web/final/raw/lcov.info \
  --docs docs/testing/coverage-waivers-2026-11
# 输出：rows 83  closed 22  missed 24  drifted 37（两份台账合计）
# 日志：coverage/2026-12/web/waiver-audit.log
```

## 本轮剩余 481 行的分布（分类只用本轮实际读过的行）

| 文件 | 剩余 | 分类 / 判据 |
|---|---|---|
| `components/layout/ActivityRail.tsx` | 59 | **未分类（OPEN）** — 约 40 个簇、平均 1.5 行，需要独立一段逐簇读；本轮未读，不写成豁免 |
| `components/layout/AppShell.tsx` | 37 | 混合，已读部分：`817-819` pinCreated（台账已登记 OPEN）；`2691-2702` 模型设置对话框的四个回调、`2157-2172` 审批档位下发、`1130-1131` handleSignIn、`402-411` 远端选项清除 —— 都**可达**（本轮已有 dialog stub，只差调用），属待写用例 |
| `features/remote-peer/RemoteComposer.tsx` | 30 | **未分类（OPEN）** |
| `features/agent/AgentThread.tsx` | 22 | **未分类（OPEN）** |
| `features/agent/Composer.tsx` | 18 | **未分类（OPEN）** |
| `components/layout/ArchivedRows.tsx` | 15 | **未分类（OPEN）** |
| `components/layout/hooks/useThreadStore.ts` | 14 | **未分类（OPEN）** |
| `features/agent/runtime/liveRunProjection.ts` | 14 | 已读：`46/50/51`、`139-143` 是 LRU 淘汰的 `oldest` 取值（`v8 ignore` 已标在不可达的 `if` 上，但 `delete` 行本身可达——需 >64 个 runId）；`686-692`、`764-770`、`802-810` 是 projection 抛错/give-up 的落点，**可达**，待写（喂一个会抛的投影函数即可） |
| `components/layout/hooks/useArchiveView.ts` | 13 | **未分类（OPEN）** |
| `components/layout/ActivityRailMenus.tsx` | 12 | **可达**（已读）：`218/308/311/314/319/324` 是工作区右键菜单的六个动作行；`264-267/285-286` 是菜单开合与焦点归位；`448` 是一个 `return`。该文件没有测试，补一个菜单夹具即可 |
| `components/layout/hooks/useThreadDialogs.ts` | 11 | **可达**（已读）：`324` 归档失败 toast、`353-354` 成功后关窗、`372/384` 守卫、`393` cleanup 通知回调、`398-399` 批量归档窗、`472/494` 空列表兜底 |
| `features/agent/agentQueue.ts` | 11 | **未分类（OPEN）** |
| `features/agent/SendQueuePanel.tsx` | 10 | **未分类（OPEN）** |
| `features/terminal/TerminalView.tsx` | 10 | **未分类（OPEN）** |
| `features/remote-peer/remotePeerClient.ts` | 10 | **未分类（OPEN）** |

"未分类"是诚实的结论：这 481 行里本轮只读了约 120 行，剩下的既没有写成豁免，也没有
算作已交付。下一段入手成本最低的四个：`ActivityRailMenus`（12）、`useThreadDialogs`（11）、
`liveRunProjection`（14，其中 6 行要一个会抛的投影）、`threads.ts` 最后 1 行。


## 2026-12-09 第二轮复核（`test/cov2-web`，第 2 轮）

上一节停在"481 行、34 行台账待重锚"。本节是接着它做的一轮：**先重测、再重锚、最后清可测行**，
下面每个数字都来自文末那条可复跑的命令。

### 测量

```bash
cd desktop
node --version   # v26.3.0（vitest 5.1.1）
npx vitest run --coverage \
  --coverage.reportsDirectory=/Users/geilige/future-os/coverage/2026-12/web2/raw \
  --coverage.reporter=lcov --coverage.reporter=json-summary
python3 /Users/geilige/future-os/coverage/tools/lcov-missed.py \
  /Users/geilige/future-os/coverage/2026-12/web2/raw/lcov.info --filter src/ \
  --json /Users/geilige/future-os/coverage/2026-12/web2/before.json
# 收工同一条命令，输出目录 .../web2/final：
python3 /Users/geilige/future-os/coverage/tools/lcov-missed.py \
  /Users/geilige/future-os/coverage/2026-12/web2/final/lcov.info --filter src/ \
  --json /Users/geilige/future-os/coverage/2026-12/web2/final.json
```

**开工**：`DA:0` = **481** 行 / **100** 文件；可执行行 **20093**，命中 **19612** → **97.606%**。
**收工**：`DA:0` = **427** 行 / **97** 文件；命中 **19666** → **97.875%**。
分母两次都是 **20093**：本轮只写测试与文档，没有改产品代码，所以差值可以和行数直接相加。

### 清掉的行（5 个文件，54 行）

| 文件 | before → after | 新增/扩充的测试 |
|---|---|---|
| `components/layout/ArchivedRows.tsx` | 15 → 0 | 新增 `ArchivedRows.actions.test.tsx`（8 例）：整行打开、批量勾选不误开、行菜单的开合与三个动作、Escape/外点两条关闭路径、工作区标题右键、组的三种空态与"更多"一行 |
| `components/layout/hooks/useArchiveView.ts` | 13 → 0 | 新增 `useArchiveView.edges.test.ts`（7 例）：未加载时的 refresh/翻页 no-op、`archive-changed` 触发重读、工作区列表第二页、组读失败画空且不重试、宿主回同一个游标就停、无游标不翻页 |
| `components/layout/hooks/useThreadDialogs.ts` | 11 → 0 | 新增 `useThreadDialogs.failures.test.tsx`（9 例）：单条归档失败发 toast、确认失败把原因写回对话框、提交中再点只写一次、空选择 no-op、批量成功后回执 cleanup、停流失败保留对话框、活动读取失败按"空闲"处理 |
| `components/layout/ActivityRailMenus.tsx` | 12 → 1 | `railMenus.test.tsx` 补 `ArchivedWorkspaceMenu` 整个 describe + 表头的"归档工作区"行（`kind='user'` 才有） |
| `features/agent/agentQueue.ts` | 11 → 7 | `agentQueue.test.ts` 补一条"宿主答案里有洞"的用例（数组里的 `null`、缺 path 的附件、非对象的选项） |

合计 **−54**，没有文件变差（`before.json` 与 `final.json` 逐文件求差，和恰好 −54）。
`ActivityRailMenus.tsx:448`（菜单里一个可选行都没有时 `handleMenuKeyDown` 的 `return`）与
`agentQueue.ts` 剩下的 7 行仍是**未分类**，不冒充已交付。

### 台账：上一节的"已命中"其实是漂移，不是收口

用本轮的 lcov 跑同一支审计脚本，开工时读到 **rows 83 / closed 22 / missed 24 / drifted 37**。
逐条打开源码后，那 22 条"该行现在有命中"里 **21 条不是收口**：旧行号落在同一函数上移
一两行后的**签名或注释**上，守卫本身仍在下面一行且是 `DA:0`。三个抽样：

| 台账行 | 旧行号上的实际代码 | 守卫的真实位置 |
|---|---|---|
| `VibeStage.tsx:435` | `435 const stepFocus = useCallback(...)`（有命中） | `436 if (slotCount === 0)` → **437** `return;`，`DA:0` |
| `RailViewSwitch.tsx:78` | `78 if (!node)`（有命中） | **79** `continue;`，`DA:0` |
| `Composer.tsx:516` | `516 result.catch(...)`（有命中） | `907 if (!isCurrent() ...)` → **908** `return;`，`DA:0` |

判据：**"该行有命中"不等于"这个守卫被走到"**，只有当命中行本身就是台账写的那条构造时才算收口。
按这条判据处理的结果：

- **重锚 58 条**（本文件 32、`web-remote.md` 26）：每一条都在当前源码里定位到同一构造，且新行在
  本轮 lcov 里是 `DA:0`。表里的行号是新的；文中引用的代码块保留采集时的左侧行号，**以表为准**。
- **退役 1 条**（`web-remote.md` 的 `useRemoteTimeline.ts:834`）：`settleRunsInPage` 现在用
  `streams?.knownRuns()` 的可选链，`if (!streams) return` 这个构造已经不存在，行留着就是假证据。
- **保留 24 条**：仍是 `DA:0`，豁免原样成立。
- 其中 2 条改了台账文字：`RemoteComposer.tsx` 的 `attach` 守卫现在是 `if (locked) return`
  （`locked = held || archived`）；`ActivityRail.tsx` 的 `featureItems` 两条从 **W2 改判 W8** —
  `:279` 是 `const featureItems: ... = []`，一个常量空数组，`length > 0` 的分支没有生产者。

收工时同一支脚本的输出：

```
$ python3 coverage/2026-12/web/waiver-audit.py coverage/2026-12/web2/final/lcov.info \
    --docs docs/testing/coverage-waivers-2026-11
rows 82  closed 0  missed 82  drifted 0
```

`drifted` 非零时脚本退出码是 1，所以这行可以当门禁：**没有一条台账行需要靠"没有记录"来蒙混**。

## 2026-12-09 第 6 轮复核（`test/cov2-web`，第 6 轮）

第 4/5 轮把 82 条台账分成"measured / pin-repaired / dead producer / OPEN"，第 5 轮结束时
OPEN 还有 **29** 条。本轮把这 29 条逐条裁决完：**16 条成为 measured 豁免**（本组 4 条，其余 12 条属远端组，
明细在 `web-remote.md`）、**1 条根本不是豁免**（死代码）、**12 条仍需夹具**且每条都写明了
下一步要跑的实验。本轮只退役了「该行已有命中」的 2 条（见 `web-remote.md`），其余条目原样
保留，所以 `drifted 0` / `closed 0` 照旧。

完整证据、每一条的 gate 补丁与 `DA` 读数：`coverage/2026-12/web6/adjudication.md`；
每次实验的覆盖率与日志：`coverage/2026-12/web6/control/row<N>[bcd]/`。

### 测量（口径 A）

| | 开工（`1da54ce14`） | 收工（`1da54ce14`） | 合并前重测（`573f2eb27`） |
|---|---|---|---|
| `DA:0` | **233** 行 / 85 文件 | **232** 行 / 85 文件 | **232** 行 / 85 文件 |
| 可执行行 | 20 125 | 20 125 | 20 149 |
| 命中 | 19 892 | 19 893 | 19 917 |
| 行覆盖（口径 A） | 98.842 % | 98.847 % | 98.849 % |
| 套件 | 460 文件 / 6 650 例 | 460 文件 / **6 652** 例 | 460 文件 / 6 655 例 |
| 墙钟 | 42.87 s | 30.67 s | 38.85 s |

第三列是合并前在 `origin/dev-huichen@573f2eb27` 上重测的：这期间另一条 lane 改了
`desktop/src`（`AppShell.tsx`、`ContextPanel.tsx`、`useContextData.ts`、`useFutureSubscription.ts`，
+172/−47），所以分母从 20 125 涨到 20 149、用例从 6 652 涨到 6 655，而 `DA:0` 仍是 **232**。
代价是 `AppShell.tsx` 上方多出 4 行：本文件第 23、24 行已重锚（1608→1612、1829→1833），
重锚后审计回到 `drifted 0`。

分母两次相同，所以 −1 是一行：`useRemoteTimeline.ts:1085`（`readRaw` 的 catch），由新加的
用例钉住。**另外 15 条裁决一行都不动**，而这正是结论：它们背后的行不是"暂时没人写"，
而是生产代码永远不会画出那条路径。

### 本轮成为 measured 豁免的 16 条（按文件）

| 构造 | 被哪个 gate 关掉 | 开 gate 后 `DA` | 行自带用例 |
|---|---|---|---|
| `lib/theme.ts:229` | `setThemeMode` 先清掉待重读的定时器（`:276-279`） | **1** | 绿 |
| `features/vibe/VibeStage.tsx:674` | 单元的宿主总在 `catalogs` 里 | **42** | 绿 |
| `components/layout/ActivityRail.tsx:2107` | `featureItems` 是常量 `[]`（`:279`） | **1** | **红** |
| `components/layout/ActivityRail.tsx:2762` | 同一死生产者（收起态） | **1** | **红** |
| `features/remote-peer/RemoteComposer.tsx:578` | `disabled={uploading \|\| locked}` | **1** | **红** |
| `features/remote-peer/RemoteComposer.tsx:1231` | 文本框恒挂载（`:1637` 的 ref） | **202** | 绿 |
| `features/remote-peer/DeviceChoiceDialog.tsx:104` | `listRef` 恒挂载（`:165`） | **28** | 绿 |
| `features/remote-peer/DeviceChoiceDialog.tsx:107` | 本机那一行恒可用，`rows.length === 0` 画不出来 | **1** | 绿 |
| `features/remote-peer/DeviceChoiceDialog.tsx:198` | `chosenRows` 只在非空 list 上调用（`:76`、`:105`） | **9** | 绿 |
| `features/remote-peer/RemoteWorkspaceCreateDialog.tsx:42` | `disabled={busy \|\| !path.trim()}` | **1** | **红** |
| `features/remote-peer/useRemoteTimeline.ts:1075` | 监听器的 desktop/session/type 三重过滤（`:936`、`:815-818`） | **6** | — |
| `features/remote-peer/useRemoteTimeline.ts:1188` | 同上 | **79** | — |
| `features/remote-peer/useRemoteTimeline.ts:1196` | `eventPayload` 自己 catch 了 `JSON.parse`（`eventPayload.ts:22-23`） | **1** | — |
| `features/settings/CustomProviderDialog.tsx:316` | 探测循环自己的过期检查（`:297`）先生效 | **3** | **红** |
| `features/settings/UpdatePage.tsx:91` | `{status.hasUpdate ? … }`（`:236`） | **1** | 绿 |
| `features/settings/UpdatePage.tsx:154` | `{presentation.repair && !downloading ? … }`（`:211`） | **1** | 绿 |

### 被推翻的三个说法（本轮实测）

1. **"无花括号 `if` 下一行的 `DA:0` 是 v8 的归属假象"**（第 5 轮对 `:810` 的结论）——
   不成立。把同一条语句改写成带花括号的三行（行号不变）后 `DA:1191` 仍是 **0**，
   把该臂改成 `throw` 既不报错也不改变任何用例：那一臂是真的没跑到。
2. **"解码后的 body 会走到 `readJson` 的对象分支"**——不会：监听器在 `:940`
   （`data: readRaw(value.payload, "data") ?? ""`）先把 body 重新编码成字符串，
   `readJson` 只见过字符串。`:1191` 的 gate 就是这个重编码。
3. **第 5 条是防御性守卫**——不是。打开 `?? workspaceOptions[0]` 上面的 gate 后该行执行
   （`DA:181 = 2`）而 `NewConversation` 全套仍是绿的：这个 effect 是死代码，应该删。

### 仍 OPEN 的本文件条目

`VibeStage.tsx:754`、`VibeStage.tsx:945`、`Composer.tsx:908`、`useAppSettings.ts:55`——
四条的原因与下一步实验写在上面「OPEN — work items」表里。远端文件的 8 条见 `web-remote.md`。

## 2026-12-10 第 7 轮复核（`test/cov2-web7`，第 7 轮）

第 6 轮收在 **232 行 / 85 文件**，并把 16 条裁决成 measured 豁免。本轮换了一件更基础的事：
**先把"分母里到底有多少行"这件事钉死**，再按新口径清理。结论：本轮 lcov 里的
**test-only 行是 0**，所以 `DA:0` 与"生产 `DA:0`"是同一个数；`232` 那份快照里同样没有
测试文件行，它一直就是生产数。口径定义见 `docs/testing/coverage-metric.md`（Metric A）。

### 口径：生产行 / test-only 行（`scripts/coverage/line-classes.py`）

```bash
# 注意 --repo 必须锚到 desktop/：lcov 的 SF 是相对 desktop 的 `src/...`
python3 scripts/coverage/line-classes.py \
  --default ../coverage/2026-12/web7/final5/raw/lcov.info \
  --filter src/ --repo "$PWD/desktop" --json .../metric.json --per-file
```

| 类别 | `DA:0` | 可执行行 |
|---|---|---|
| production | **179** | **20 164** |
| test-only（被排除） | 0 | 0 |

三条支持证据：

1. **默认口径本身就不含测试文件。** `desktop/vite.config.ts` 的 coverage 配置里
   `exclude: ["src/**/*.test.{ts,tsx}", "src/test/**", "src/**/*.d.ts"]`，而 vitest/v8 的
   默认 `exclude` 也会剔掉 `**/*.{test,spec}.*`。本轮 lcov 的 461 个 `SF:` 中，匹配
   `.test.` / `.spec.` / `__tests__` / `/test/` 的是 **0** 个。
2. **对照实验。** 把 `--coverage.exclude` 收窄成 `src/**/*.d.ts` 再跑一次
   （`coverage/2026-12/web7/control-all/`）：多出 2 个文件（`src/test/installShortcuts.tsx`、
   `src/test/renderHook.ts`）共 **25 可执行 / 0 未命中**，而**生产侧仍是 233 / 20 164**。
   也就是说"把测试辅助代码算进分母"只会让分母 +25、`DA:0` 一动不动。
3. **旧快照复核。** 第 6 轮合并前重测的 `coverage/2026-12/web6/rebased/lcov.info`：460 个
   `SF:`，其中匹配测试路径的是 **0** 个。所以第 6 轮那句"20 149 / 232 含测试文件行"是**错的**，
   它一开始就是生产数；本轮不需要"扣掉测试行"这一步，只需要把口径写下来。

### 工具改动（本轮唯一非测试改动）

`scripts/coverage/line-classes.py`：

- 新增 TS 分支：`*.test.*` / `*.spec.*` / `__tests__/` / `__mocks__/` / `src/test/` 判为
  test-only 整文件，其余 `.ts/.tsx` 整文件算生产；`.rs` 的 span 判据与两个 self-test 未改。
- 新增 `ts_self_test()` 夹具（一个生产文件 + 三个测试位置），并用变异验证过
  （把函数改成恒 `False` 会打印 `TS SELF-TEST FAILED`）。
- **修正一件会骗人的事**：一份 lcov 若在 `--repo` 下锚不到任何记录，过去会算出
  想当然的 `0 missed / 0 executable`；现在打印
  `error: no lcov record under --filter ... was found in --repo ...` 并以 **2** 退出。
  工单里那条 `--repo .worktrees/cov2-web7` 现在就是这条路（它锚不到 `src/`），
  正确写法是 `--repo <worktree>/desktop`。

### 测量

| | 开工（`531707a59`，`web7/raw`） | 收工（`531707a59`，`web7/final5/raw`） |
|---|---|---|
| 生产 `DA:0` | **233** 行 / 86 文件 | **179** 行 / 67 文件 |
| 可执行行 | 20 164 | 20 164 |
| 命中 | 19 931 | 19 985 |
| 行覆盖（口径 A） | 98.844 % | **99.112 %** |
| 套件 | 461 文件 / 6 668 例 | **471** 文件 / **6 716** 例 |
| 墙钟 | 20.44 s | 21.90 s |

分母一行没动（同一棵树、同一版 `vite.config.ts`），所以 **−54 就是 54 行真的被跑到**，
不是分母缩水也不是重新归属。

### 与旧 232 的差集

以第 6 轮快照（460 SF / 20 149 / 232）为基准，三个集合都算了：**新命中的 0 条**、
**新漏掉的 0 条**、净实收 53 条。

| | 第 6 轮 | 第 7 轮 | 差 |
|---|---|---|---|
| 可执行行 | 20 149 | 20 164 | **+15** |
| `DA:0` | 232 | 179 | **−53** |
| 只在第 7 轮可执行 | — | 26 行 | +26 |
| 只在第 6 轮可执行 | 11 行 | — | −11 |
| 第 7 轮新漏（`DA:0` 只在收工侧） | — | **0 条** | — |

+26 / −11 全部落在两个**产品文件的行号位移**上（不是本轮写的测试）：`newestReply.ts` +14、
`MessageList.tsx` +12/−11（这两处是 `web6` 快照之后、本工作树基线上的改动，与本轮无关）。
本轮是纯测试改动，一条产品行都没增删——`git status --short` 里没有任何 `.tsx` 生产文件。

### 清掉的行（25 文件 / 54 行）

| 文件 | 行 | 钉住它的用例 |
|---|---|---|
| `components/layout/WorkspaceDialogs.tsx` | 39-43, 52 | `WorkspaceDialogs.description.test.tsx`（名称/描述框的禁用与提交守卫） |
| `components/layout/ActivityRailAccountFooter.tsx` | 216, 217 | `ActivityRailAccountFooter.plan.test.tsx`（套餐行点到订阅页） |
| `components/layout/hooks/useFutureSubscription.ts` | 67, 68 | `useFutureSubscription.test.ts`（运行结束后重读失败 → 清掉套餐） |
| `components/layout/hooks/useRemotePeers.ts` | 397, 905, 918, 930, 931, 961 | `useRemotePeers.test.ts`（两台主机的推送分块 + 标签重读） |
| `components/ui/SelectMenu.tsx` | 69, 70, 71 | `SelectMenu.scroll.test.tsx`（页面滚动关面板、面板内滚动不关） |
| `features/agent/AgentActivityList.tsx` | 61, 370 | `AgentActivityList.test.tsx`（fusion 分发、`interrupted` 文案） |
| `features/agent/ThinkingBlock.tsx` | 78, 89 | `ThinkingBlock.test.tsx`（加载中折叠再展开、读取被拒） |
| `features/agent/composer/SendChoiceMenu.tsx` | 58, 91, 109, 125 | `SendChoiceMenu.test.tsx`（方向键走行 + Enter、输入法/已被处理才放行、指针跟随、层被 dismiss） |
| `features/agent/composer/mentionDom.ts` | 165, 166 | `mentionDom.choicePill.test.ts`（选择卡的 pill 属性） |
| `features/agent/composerDraft.ts` | 112 | `composerDraft.test.ts`（`restoreComposerDraft(undefined, …)`） |
| `features/agent/messages/newestReply.ts` | 44 | `newestReply.test.ts`（空 answer 不算回复） |
| `features/filetree/FileTreePanel.tsx` | 148 | `FileTreePanel.test.tsx`（目录行的 Show in folder 指目录本身） |
| `features/git-history/GitHistoryPanel.tsx` | 209, 299, 408, 409 | `GitHistoryPanel.test.tsx`（刷新重读、双击只翻一页、patch 读失败） |
| `features/git-history/LaneGraph.tsx` | 50 | `LaneGraph.test.tsx`（null 几何不画 `<svg>`；`o │ ` 画 1 线 1 圆） |
| `features/markdown/MarkdownContent.tsx` | 118 | `MarkdownContent.test.tsx` |
| `features/markdown/renderers/MarkdownImageView.tsx` | 103, 147 | `imageGallery.test.tsx`（3 图二次滑动节流、单图 ArrowRight） |
| `features/remote-peer/useRemoteChoiceCards.ts` | 47, 48 | `useRemoteChoiceCards.invalidation.test.tsx` |
| `features/remote-peer/useRemoteFusionAvailability.ts` | 16, 17 | `useRemoteFusionAvailability.invalidation.test.tsx` |
| `features/review/ReviewPanel.tsx` | 220 | `ReviewPanel.test.tsx`（读别的页签后回到 History） |
| `features/settings/AccountPage.tsx` | 106, 117, 144 | `AccountPage.test.tsx`（套餐/计划链接 + 失败告警、缺 `windowEnd`） |
| `features/settings/useFutureTokenPlan.ts` | 34, 46 | `useFutureTokenPlan.test.ts`（不计费时运行结束不读、过期请求的失败被丢弃） |
| `features/terminal/localTransport.ts` | 72 | `localTransport.test.ts`（未知帧类型按种类丢弃，绝不把帧头敲进 shell） |
| `integrations/storage/runs.ts` | 48, 72 | `runs.commands.test.ts`（`dismiss_thread_choice` / `stop_threads` 的线协议） |
| `integrations/storage/threads.ts` | 152 | `threads.commands.test.ts` 表里新增 `list_threads_page` 一行 |

### 本轮试过但写不出用例的 5 条（下一次的候选，不是豁免）

| 行 | 机制 |
|---|---|
| `features/settings/AccountPage.tsx:101`、`:112` | 行内 `if (!platformUrl) return`；但这两个按钮的 `onClick` 与 `disabled` 由同一个 `platformUrl` 决定，测试里把 `disabled` 去掉再 `click()` 也进不到 handler——守卫在 UI 之后 |
| `features/remote-peer/RemotePeersView.tsx:589` | `save()` 首行 `if (busy \|\| (!nameChanged && !iconChanged)) return`；保存按钮 `disabled={busy \|\| (!nameChanged && !iconChanged)}`，同一表达式已经把这条路关掉 |
| `features/artifacts/ArtifactsPanel.tsx:166` | `if (!artifact.path) return`；"Attach to context" 菜单项只在有 `path` 时渲染 |
| `features/filetree/FileTreePanel.tsx:108` | `handleOpenFile` 的 `if (entry.isDir) return`；双击目录走的是展开，不是 `handleOpenFile` |
| `features/agent/threadMessageCache.ts:49`、`useFileTree.ts:55`、`tabs.ts:169` 等 | 已在台账里按 `W2`/`W8` 记着（eviction 的 `break`、`used.size + 1` 等），本轮没动 |

这 5 条本轮**没有**写进台账新行：它们的机制是"同一条件已在调用方求过值"，
但要把它们写成豁免，得先有各自的正控用例把那个条件钉住 —— 那是下一轮的事。

### 台账审计

```
python3 coverage/2026-12/web/waiver-audit.py --docs docs/testing/coverage-waivers-2026-11 \
  coverage/2026-12/web7/final5/raw/lcov.info
rows 80  closed 0  missed 80  drifted 0
```

80 条行号全部仍指向同一构造（`drifted 0`），且本轮清掉的 54 行**没有一条落在豁免行上**
（`closed 0`、`missed 80`）——豁免与被清的集合互不相交，这是本轮刻意保持的。
未豁免的 `DA:0` = 179 − 80 = **99 行**。

### 门禁

- `npx vitest run`（`desktop/`，全量 + coverage）：**471 文件 / 6 716 例全绿**。
- `npx tsc --noEmit`：仓库根与 `desktop/` 均无输出。
- `git status --short`：只有测试文件、本文件、以及 `scripts/coverage/line-classes.py`。
- 生产代码零改动；无 `istanbul ignore` / `c8 ignore`。
