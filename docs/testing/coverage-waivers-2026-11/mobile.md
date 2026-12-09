# mobile (jest) — coverage waivers, re-measured 2026-12

**Metric A** — a line counts as uncovered iff its LCOV record is `DA:<line>,0`. The
llvm-cov/istanbul *summary* percentages are not the acceptance number.

**Last measurement**: `test/cov2-mobile` at `08ae5e71b`, cut from `origin/dev-huichen@8567e7414`,
Node **v22.22.3** (mobile's jest does not start under Node 26).

**Result**: `DA:0` = **20** lines in **8** files. All twenty are rows in the table below, each
with the code that makes it unreachable and the way to falsify it. Everything else this lane
started with is now covered by the tests committed on `test/cov2-mobile`.

| run | `DA:0` lines | files | suites / tests | wall |
|---|---|---|---|---|
| baseline (`raw/`) | **342** | 33 | 175 / 3361 | 64 s |
| this re-measurement (`final/`) | **20** | 8 | 177 / 3458 | 67 s |
| confirmation re-run, 2026-12-09T06:45Z (`final/`, overwritten) | **20** | 8 | 177 / 3458 | 40 s |

The two `final/` runs produced **identical** `DA:0` line sets (`diff` of the
`file:line` lists is empty), so the 20 is a property of the tree, not of one run.
`raw/` is kept; the previous `final/lcov.info` and its log are preserved as
`final-prev-lcov.info` / `final-prev.log`.

```bash
export PATH=/opt/homebrew/opt/node@22/bin:$PATH      # v22.22.3
cd mobile
npx jest --coverage --runInBand --coverageDirectory=/Users/geilige/future-os/coverage/2026-12/mobile/final

# Metric A from the lcov file alone (works from a clean clone):
awk '/^SF:/{f=substr($0,4)} /^DA:[0-9]+,0$/{split(substr($0,4),a,","); print f":"a[1]}' \
  coverage/lcov.info | sed 's|.*/mobile/||' | sort -t: -k1,1 -k2,2n

# The campaign's own counter (grouping + totals), gitignored with the campaign tree:
python3 coverage/2026-12/mobile/remaining2.py coverage/2026-12/mobile/final/lcov.info
```

The second command prints `file count lines` per file and `TOTAL 20 FILES 8`, which is the
number accepted below. The first is the portable form: mobile's jest writes `SF:src/...`
(relative to `mobile/`), so a `--filter mobile/src` over the lcov matches nothing — a trap
that cost one measurement in this campaign. `coverage/2026-12/mobile/before.json` was first
written through that trap and read `0`; it has been re-derived with `--filter src/` and now
reads `total_missed_lines: 342`, matching `raw/lcov.info` under both counters.

Two ledger controls were re-run on this tree on 2026-12-09 rather than trusted from the
2026-11 record, and both reproduced: row 9 (`DA:140,8` / `DA:141,7` with the hoist narrowed,
named test failing) and row 10 (`DA:11,3` / `DA:12,3` with the effect cleanup removed, named
test failing). Each was a one-line edit restored from a copy; `git status --porcelain` was
empty after both.

Category names (`W1`–`W8`) are the ones defined in `.future/memory/coverage-llvm-cov.md`:
W1 cfg(windows) · **W2 defensive dead arm** · W3 OS failure injection · W4 race window ·
W5 attribution artifact · W6 ghost line · W7 mock closure · **W8 dead producer**. Only W2,
W5 and W8 map onto a jest/istanbul lane, and of the twenty rows here eighteen are W2.

The ledger convention (`docs/testing/waiver-ledger.md`) applies: **a waiver that cannot name
its own falsifier is not evidence**.

## The twenty lines

| # | file:line | category | construct | pinned by |
|---|---|---|---|---|
| 1 | `src/remote/useSessionCatalog.ts:829-830` | **W2** | `restoreSession`'s re-read `Promise.all` catch arms | `src/remote/__tests__/useSessionCatalog.test.ts` :: *a failed catalogue read resolves instead of rejecting* |
| 2 | `src/remote/useSessionCatalog.ts:849-850` | **W2** | `archiveWorkspace`'s re-read catch arms | same |
| 3 | `src/remote/useSessionCatalog.ts:865-866` | **W2** | `restoreWorkspace`'s re-read catch arms | same |
| 4 | `src/features/chat/ChatScreen.tsx:439-440` | **W2** | send-from-shelf guard "a message needs words or files" | `src/features/chat/components/__tests__/SendQueuePanel.test.ts` :: *leaves the row's own edit and bin in place beside the chip* + the panel's refused save (the gate that runs first) |
| 5 | `src/features/chat/ChatScreen.tsx:642` | **W2** | `chooseQueueAttachments`'s "row lost its files" guard | `src/features/chat/__tests__/ChatScreen.test.ts` :: *a row whose host reports no files says why its '+' adds none* |
| 6 | `src/features/chat/files/useChatFiles.ts:229` | **W2** | progress callback's "dialog not up yet" fallback | `src/features/chat/__tests__/useFileDownload.test.ts` :: *a prepare slower than the delay shows the dialog instead of a dead screen* |
| 7 | `src/features/chat/files/useChatFiles.ts:236` | **W2** | the same fallback on the waiting-for-network callback | same |
| 8 | `src/features/chat/files/useChatFiles.ts:330` | **W2** | `fetchDownload`'s no-handle progress fallback | *(static: its two call sites)* |
| 9 | `src/components/MarkdownText.tsx:140-141` | **W8** | inline `case "image"` chip for a local path | `src/components/__tests__/MarkdownText.test.ts` :: *becomes its own block wherever it sits, and the picture can still be opened* |
| 10 | `src/features/chat/useMinimumVisible.ts:11-12` | **W2** | effect-body guard clearing a timer that cannot exist | `src/features/chat/__tests__/useMinimumVisible.test.ts` :: *an armed hide is dropped by a new notice, a changed floor, and an unmount* |
| 11 | `src/remote/useTimelineController.ts:149` | **W2** | `hydrateAttachmentsRef`'s initial no-op | *(static: writer precedes every reader)* |
| 12 | `src/remote/useTimelineController.ts:277` | **W2** | `loadHistory`'s unused `laneIsCurrent` default | *(static: the engine's declared signature)* |
| 13 | `src/features/chat/components/ImageViewer.tsx:49` | **W2** | `step`'s "a lone picture has nowhere to step" guard | `src/features/chat/components/__tests__/ImageViewer.test.ts` :: *leaves a lone picture without arrows* |
| 14 | `src/remote/timeline/useCompactionOutcomes.ts:29` | **W2** | `catch` around a callee that never throws | *(static: `eventPayload`)* |

Rows 1–3 are three pairs of the same construct in three verbs; the table keeps them apart so
each pair can be re-measured on its own line.

## 1–3. `useSessionCatalog.ts:829-830`, `:849-850`, `:865-866` — W2

The three shelf verbs re-read both catalogues after the host accepts the command, and each
re-read is wrapped in `.catch(() => undefined)`:

```ts
await Promise.all([
  refreshSessions().catch(() => undefined),
  refreshWorkspaces().catch(() => undefined),
]);
```

Those arms cannot run: both readers swallow their own failures and resolve. `readSessions`'s
try/catch ends at `markSync("sessions", "failed")` (lines 342-351) and returns `void`;
`readWorkspaces`'s does the same at 491-502. Their promise therefore never rejects, and a
read that throws *synchronously* would escape `Promise.all` before any `.catch` is attached —
it would not land here either.

- **Pinned by** `src/remote/__tests__/useSessionCatalog.test.ts` :: *a failed catalogue read
  resolves instead of rejecting* — the read is made to fail and the caller is asserted to
  resolve, which is the property the outer `.catch` was written for and never gets.
- **Control (measured, 2026-11 wave on the same construct)**: deleting the two inner
  `catch` blocks so the read rejects makes these six lines execute. It was reverted rather
  than kept: the inner catch is the behaviour other screens depend on (*keep the last
  snapshot on a failed read*), so the outer arm is what became redundant.
- **Falsifier**: any path where `refreshSessions`/`refreshWorkspaces` rejects — i.e. a future
  edit that rethrows instead of marking `failed`.

## 4. `ChatScreen.tsx:439-440` — W2

The send-from-shelf path refuses a message with neither words nor files before it cancels the
queued row:

```ts
if (!text.trim() && attachments.length === 0) {
  showToast(t("chat.queue.emptyMessage"));
  return;
}
```

The panel that can edit a waiting row refuses to *save* that state first (`ChatScreen.tsx:605-608`,
`chat.queue.removeLastAttachment`), and a row that arrives from the desktop already carries
text or files (the host refuses an empty prompt itself). So the guard is a second line of
defence behind the editor.

- **Pinned by** the panel's own refusal (`SendQueuePanel.test.ts` :: *leaves the row's own edit
  and bin in place beside the chip* drives the same row state the guard would meet) and the
  bin path at 605-608, which is covered.
- **Falsifier**: a caller that hands this function an empty text *and* an empty attachment
  list — e.g. a host that reports a row without either.

## 5. `ChatScreen.tsx:642` — W2

`chooseQueueAttachments` re-checks the row it captured when the picker opened:

```ts
const row = queueAttachRow;
setQueueAttachRow(null);
if (!row || row.attachments === undefined)
  return;
```

`queueAttachRow` is only ever set by `openQueueAttachments`, which returns *before* setting it
when `row.attachments === undefined` (line 622) or when the transfer capability is missing
(630). The catalogue is not re-read while the sheet is open, so the row cannot lose its files
between the gate and the picker.

- **Pinned by** `ChatScreen.test.ts` :: *a row whose host reports no files says why its '+'
  adds none* — the toast at 623 is asserted, and the picker is asserted not to open.
- **Falsifier**: a row whose `attachments` becomes `undefined` while the attachment sheet is
  open (a catalogue refresh under the sheet).

## 6–7. `useChatFiles.ts:229` and `:236` — W2

Both are the `else` of `if (handle.visible)` inside the transfer callbacks — "the dialog is not
on screen, so raise it". The dialog is raised before the transfer starts, under the same
condition that starts it:

```ts
212:          showDownload(handle, {   // reveal first …
218:        if (!file) {
219:          file = await remote.downloadAttachment(   // … then transfer
```

`handle.visible` is only cleared by `hideDownload`, reachable through `confirmDownloadFor`,
which runs *before* the reveal and is followed by a re-reveal; `cancelActiveDownload` aborts
and releases the handle without touching `visible`. Even if the fallback ran, `showDownload`
returns early for a handle that is no longer the active transfer, so it could not produce an
effect.

- **Pinned by** `useFileDownload.test.ts` :: *a prepare slower than the delay shows the dialog
  instead of a dead screen* (the dialog is up before the first byte) and :: *a handle that is not
  the active transfer cannot resurrect the progress dialog* (the early return above).
- **Control (measured, 2026-11 wave)**: deleting the reveal block at 212-216 makes both lines
  covered.
- **Falsifier**: a transfer that starts without the reveal above it.

## 8. `useChatFiles.ts:330` — W2

`fetchDownload`'s `else` (no handle → report into the screen-level progress value) is
unreachable because both call sites pass a handle — `useChatFiles.ts:387`
(`fetchDownload(info, cachedFile, handle)`) and `:572`
(`fetchDownload(info, cachedPreview?.file ?? null, handle)`) — and the only non-handle source,
`openOrShare`'s `existingHandle ?? beginDownload(...)` (355-361), returns with a toast when
`beginDownload` yields null.

- **Pinned by**: static — the two call sites above. No probe test.
- **Control**: none. Dropping the `handle` argument at 387 was tried in the 2026-11 wave and is
  *inconclusive*: it also changes the visibility path, so the resulting `DA:0` set is a
  different group of lines, not 330.
- **Falsifier**: a third `fetchDownload` call site without a handle.

## 9. `MarkdownText.tsx:140-141` — W8 (dead producer)

The arm turns an image node with a local path into a tappable chip. **No consumer can ask for
it**: `inlineRuns` splits every such picture out into its own block before the inline renderer
runs (`src/components/MarkdownText.tsx:172`):

```ts
if (node.type === "image" && (remoteMarkdownImageUrl(node.src) || localFilePath(node.src))) {
  parts = [{ image: node }];
```

The hoist predicate is a strict superset of what this arm requires (`localFilePath(node.src)`
truthy), and every `renderInline` entry point receives that split. So `case "image"` only ever
sees an image with neither a remote nor a local src, which `return label` at 139 handles first.

- **Pinned by** `MarkdownText.test.ts` :: *becomes its own block wherever it sits, and the
  picture can still be opened* — eight placements, each yielding exactly one `MarkdownImage`.
- **Positive control (measured 2026-12-09)**: narrow line 172 to
  `node.type === "image" && remoteMarkdownImageUrl(node.src)` → `DA:140,8` / `DA:141,7` (both
  covered) and the test above fails. Source restored from a copy, `git diff` empty.
- **Falsifier**: a call path into `renderInline` carrying an image with a local `src`.

## 10. `useMinimumVisible.ts:11-12` — W2

The effect body re-checks for a stale timer before doing anything. The only assignment to
`timerRef.current` outside the timer callback is the armed path's `setTimeout` (33-38), and that
path returns its cleanup (40-43), which React runs before the next body whenever
`[active, key, minimumMs, visible]` changes; the timer callback nulls the ref itself (34). At
the top of every body the ref is therefore already `null`. (The 2026-11 record cited 26-33 /
34-37 / 28; those three references drifted with the file and are corrected here.)

- Counter across the full suite: the `if` at 10 evaluates whenever the effect re-runs, and has
  never been observed true.
- **Pinned by** `useMinimumVisible.test.ts` :: *an armed hide is dropped by a new notice, a
  changed floor, and an unmount* — a new notice, a changed floor, and unmounting while armed.
- **Control (re-measured 2026-12-09)**: replace the cleanup at 40-43 with `() => {}` and run
  that suite with `--collectCoverageFrom='src/features/chat/useMinimumVisible.ts'` →
  `DA:11,3` / `DA:12,3` (both covered) and the named test fails
  (`1 failed, 2 passed`). Source restored from a copy; `git status --porcelain` empty.
- **Falsifier**: a React effect re-run that skips its own cleanup.

## 11. `useTimelineController.ts:149` — W2

`hydrateAttachmentsRef`'s initial value (`async () => undefined`). Its only reader is inside
`handleEvent`, guarded by the event type (`if (event.type === "user_message")`), and the ref is
replaced in the mount effect before any connection callback can run. Nothing resets `.current`
back to the initial value, and the hook's result is the only other holder.

- **Pinned by**: static — writer before reader; `grep -rn hydrateAttachmentsRef mobile/src`
  lists this file and its tests only.
- **Falsifier**: a `handleEvent` invocation during the same commit, before the mount effect.

## 12. `useTimelineController.ts:277` — W2

`loadHistory`'s default parameter `laneIsCurrent: () => boolean = () => true`. The function is
handed to the sync engine as `requestHistory`, whose declared type takes both arguments
(`packages/remote-client/src/syncEngine.ts:93`) and whose two call sites both pass the second
(`:654`, `:673`).

- **Pinned by**: static — the engine's signature.
- **Falsifier**: a one-argument `requestHistory(sessionId)` call.

## 13. `ImageViewer.tsx:49` — W2

`step`'s guard `if (count < 2) return;`. The surface only draws the pager's controls when there
is more than one picture — `ImageViewer.test.ts` :: *leaves a lone picture without arrows*
asserts no `common.nextImage`/`common.previousImage` control exists for a single-picture target
— so a one-picture gallery has no way to call `step`.

- **Control (measured 2026-12-09)**: open the gate (`if (count < 0)`) and run the whole viewer
  suite with coverage for this file → `DA:49,0` still, i.e. no existing interaction reaches
  `step` at all with one entry; the surface is what hides it. Source restored, `git diff` empty.
- **Falsifier**: a pager control rendered for a one-picture gallery (or a caller of `step`
  outside the pager).

## 14. `useCompactionOutcomes.ts:29` — W2

The `catch` around `eventPayload(event, event.data)`. The callee swallows parse failures itself
(`packages/thread-projection/src/eventPayload.ts`), and cannot throw for the input it gets here:
`compactionTerminalOf` reads `event.type` first (19-24), so `event` is a non-null object by the
time the try starts.

- **Pinned by**: static — the callee.
- **Falsifier**: any `eventPayload` input that throws from inside the try.

## Cross-check against the 2026-11 ledger

Same subtree, same metric, line numbers drifted by this wave's product changes:

| this file | 2026-11 record | note |
|---|---|---|
| `MarkdownText.tsx:140-141` | `MarkdownText.tsx` **139-140** | same construct; the hoist moved 171 → 172 |
| `useMinimumVisible.ts:11-12` | **11-12** | unchanged |
| `useChatFiles.ts:229,236` | **217, 224** | the reveal block grew by 12 lines |
| `useChatFiles.ts:330` | **318** | same call, +12 lines |
| `useTimelineController.ts:149` | **108** | same ref, the file grew above it |
| `useTimelineController.ts:277` | **236** | same default, +41 lines |
| `useCompactionOutcomes.ts:29` | **29** | unchanged |

Seven rows are **new to this ledger** — the three `useSessionCatalog` catch pairs (six lines)
and `ChatScreen.tsx:439-440`/`:642` — because the 2026-11 measurement predates the shelf verbs
and the send-from-shelf path. They are measured here for the first time, not carried over.
Conversely, `SessionsScreen` carried no row in either ledger: this wave covered its five
(lines 976, 1136, 1150, 1157, 1238) with tests, and they are measured, not waived.

## Reproducing a control

Every control is a one-line edit, a targeted jest run with `--coverage`, and the `DA:0`
count above — e.g. for row 9:

```bash
cd mobile
# narrow the hoist at MarkdownText.tsx:172 to remote urls only
npx jest --runInBand --coverage --coverageReporters=lcov \
  --collectCoverageFrom='src/components/MarkdownText.tsx' \
  --coverageDirectory=/tmp/cov-md src/components/__tests__/MarkdownText.test.ts
grep -E '^DA:(140|141),' /tmp/cov-md/lcov.info   # → 8 and 7, i.e. covered
git checkout -- src/components/MarkdownText.tsx  # restore
```

## Gate state at the measurement commit

Verified on this tree 2026-12-09 (`HEAD` = the commit carrying this file's previous revision):

- `npx tsc --noEmit` → exit 0
- `npm run lint` (the package script is plain `eslint .`) → exit 0
- `npx jest --runInBand` → 177 suites / 3458 tests green, exit 0
- `npx jest --coverage --runInBand` → 177 / 3458 green, 40 s wall, `DA:0` = 20
- `git status --porcelain` → empty

## Known limit of this ledger

Four rows (8, 11, 12, 14) rest on static reasoning rather than a probe, because the honest probe
was tried and was inconclusive: it changed a group of lines rather than the line under test.
They are kept as waivers with their falsifier named, not as "verified impossible"; a reader who
disagrees can run the falsifier in minutes.
