# mobile (jest) — coverage waivers, re-anchored 2026-12-11

**The metric is the campaign's**, not a local one: *production lines reached by the default
run* (`docs/testing/coverage-metric.md`). A line is uncovered iff its LCOV record is
`DA:<line>,0`; istanbul's summary percentages are not the acceptance number. Test code leaves
the denominator in full (below), and nothing here is reached by a hand-run.

**This file is re-anchored, not carried over.** The previous revision recorded **20** lines in
**8** files on `test/cov2-mobile` at `08ae5e71b` (2026-12-09). This tree measures **22** in
**10** files — the difference is three product PRs landing on top, not a different reading of
the same tree. The diff is spelled out in *What moved since the 20* below.

**Measurement** — `test/cov2-mobile2`, cut from `origin/dev-huichen@e95d6b112`, Node
**v26.3.0** (this runs the suite; the previous record's "jest does not start under Node 26" no
longer holds — see `jest.environment.js`, which carries the timer restore Node 26 needs).

| run | production `DA:0` | production executable | coverage | files | test-only | suites / tests | wall |
|---|---:|---:|---:|---:|---:|---|---:|
| before (this tree, unchanged suite) | **22** | 10 556 | 99.792 % | 10 | 0 | 178 / 3 481 | 27 s |
| after (this round's tests) | **20** | 10 556 | 99.811 % | 8 | 0 | 178 / 3 482 | 33 s |

The line-set comparison is exact, both directions: **closed** = `src/remote/RemoteContext.tsx:687`
and `src/screens/DesktopsScreen.tsx:173`; **newly dark** = none. The remaining 20 are rows 1–14
below, and all twenty were already `DA:0` in the `before` run with the same line numbers.

```bash
cd mobile
npx jest --coverage --runInBand          # writes mobile/coverage/lcov.info

cd ..                                    # repo root
# Metric A. lcov's SF: paths are relative to mobile/, so --filter takes `src`
# and --repo points at the measured tree; `--filter mobile/src` matches nothing
# and exits 2.
python3 scripts/coverage/line-classes.py \
  --default .worktrees/cov2-mobile2/mobile/coverage/lcov.info \
  --filter src --repo .worktrees/cov2-mobile2/mobile --per-file

# The same lined set, from the lcov file alone (works from a clean clone):
awk '/^SF:/{f=substr($0,4)} /^DA:[0-9]+,0$/{split(substr($0,4),a,","); print f":"a[1]}' \
  mobile/coverage/lcov.info | sort -t: -k1,1 -k2,2n
```

## Why `test-only` is 0 here — a configuration guarantee, not a measurement

Mobile's coverage reports only what `collectCoverageFrom` globs, and that list already excludes
every kind of test file. Nothing in the 10 556 executable lines is test code, so there is no
test-only span to subtract (unlike a Rust lane, where the classifier has to read attributes):

| exclusion | anchor | what it keeps out |
|---|---|---|
| `!src/**/__tests__/**` | `mobile/jest.config.js:44` | every suite and fixture under a `__tests__/` directory |
| `!src/**/*.test.{ts,tsx}` | `mobile/jest.config.js:45` | a suite placed beside its source |
| `!src/**/*.d.ts` | `mobile/jest.config.js:46` | type declarations, which have no executable body |
| `!src/version.generated.ts` | `mobile/jest.config.js:47` | the build-time version stamp, generated before the run |

`testMatch` is the mirror image (`mobile/jest.config.js:17`, `**/src/**/__tests__/**/*.test.ts`):
the only files jest *runs* are excluded from what jest *counts*. This is why `line-classes.py`
reports `test-only 0 missed / 0 executable (excluded)` — there is nothing in the lcov that the
classifier could reclassify. **Do not add a pattern here to move the number**: the denominator
is already production-only.

## The twenty lines

`C` = a defensive arm whose condition is a product invariant maintained somewhere else (the
state it guards cannot be entered); `D` = code no input can reach at all (dead producer, dead
default, dead optional argument, a `catch` around a callee that cannot throw).

| # | file:line | class | construct | pinned by (positive control) |
|---|---|---|---|---|
| 1 | `src/remote/useSessionCatalog.ts:829-830` | C | `restoreSession`'s re-read `Promise.all` catch arms | `src/remote/__tests__/useSessionCatalog.test.ts` :: *a failed catalogue read resolves instead of rejecting* |
| 2 | `src/remote/useSessionCatalog.ts:849-850` | C | `archiveWorkspace`'s re-read catch arms | same |
| 3 | `src/remote/useSessionCatalog.ts:865-866` | C | `restoreWorkspace`'s re-read catch arms | same |
| 4 | `src/features/chat/ChatScreen.tsx:440-441` | C | send-from-shelf guard "a message needs words or files" | `src/features/chat/components/__tests__/SendQueuePanel.test.ts` :: *leaves the row's own edit and bin in place beside the chip* (the panel's refused save is the gate that runs first) |
| 5 | `src/features/chat/ChatScreen.tsx:643` | C | `chooseQueueAttachments`'s "row lost its files" guard | `src/features/chat/__tests__/ChatScreen.test.ts` :: *a row whose host reports no files says why its '+' adds none* |
| 6 | `src/features/chat/files/useChatFiles.ts:229` | C | progress callback's "dialog not up yet" fallback | `src/features/chat/__tests__/useFileDownload.test.ts` :: *a prepare slower than the delay shows the dialog instead of a dead screen* |
| 7 | `src/features/chat/files/useChatFiles.ts:236` | C | the same fallback on the waiting-for-network callback | same |
| 8 | `src/features/chat/files/useChatFiles.ts:330` | D | `fetchDownload`'s no-handle progress branch | *(static: its two call sites)* |
| 9 | `src/components/MarkdownText.tsx:140-141` | D | inline `case "image"` chip for a local path | `src/components/__tests__/MarkdownText.test.ts` :: *becomes its own block wherever it sits, and the picture can still be opened* |
| 10 | `src/features/chat/useMinimumVisible.ts:11-12` | C | effect-body guard clearing a timer that cannot exist | `src/features/chat/__tests__/useMinimumVisible.test.ts` :: *an armed hide is dropped by a new notice, a changed floor, and an unmount* |
| 11 | `src/remote/useTimelineController.ts:149` | D | `hydrateAttachmentsRef`'s initial no-op | *(static: the mount effect writes before any reader)* |
| 12 | `src/remote/useTimelineController.ts:277` | D | `loadHistory`'s unused `laneIsCurrent` default | *(static: the engine's declared signature)* |
| 13 | `src/features/chat/components/ImageViewer.tsx:49` | C | `step`'s "a lone picture has nowhere to step" guard | `src/features/chat/components/__tests__/ImageViewer.test.ts` :: *leaves a lone picture without arrows* |
| 14 | `src/remote/timeline/useCompactionOutcomes.ts:29` | D | `catch` around a callee that never throws | *(static: `eventPayload`)* |

Split: **14 lines / 9 rows C**, **6 lines / 5 rows D**, and **nothing A or B is left** — the two
rows that were reachable were closed by this round (`RemoteContext.tsx:687`,
`DesktopsScreen.tsx:173`). Rows 1–3 are three pairs of the same construct in three verbs; the
table keeps them apart so each pair can be re-measured on its own line.

## What moved since the 20

Same construct, same file, three product PRs between the two measurements. Verified against
`08ae5e71b`, not remembered:

| then (`08ae5e71b`) | now (`e95d6b112`) | why |
|---|---|---|
| 14 rows, 20 lines, 8 files | 14 rows, 20 lines, **8 files** (same rows) | unchanged |
| `ChatScreen.tsx:439-440` | `ChatScreen.tsx:440-441` | `+1`: one import line inserted at `ChatScreen.tsx:54` (`newestReplyId`, #1736). `git diff -U0 08ae5e71b HEAD` has exactly one hunk above 439 |
| `ChatScreen.tsx:642` | `ChatScreen.tsx:643` | same `+1` |
| *(row absent)* | `src/remote/RemoteContext.tsx:687` | **new code**, not drift: `uploadPromptAttachments` and its `?? (async () => [])` no-runtime fallback arrived with #1734 (`a50239d6c`). Never measured before |
| *(row absent)* | `src/screens/DesktopsScreen.tsx:173` | **new code**: `remote.credentials?.pairId ?? remote.desktops.find(…)?.pairId` arrived with #1741 (`38ae58ba6`). Never measured before |

So the honest arithmetic is **20 (carried, 3 of them renumbered) + 2 (new code nobody had
measured) = 22** — the two new ones were *not* in the old set under different line numbers, and
they are not the same batch: they are 2 of the 22, and both were reachable, which is why this
round is the one that closed them.

## Closed by this round

| line | class | test that closes it | why the line runs now |
|---|---|---|---|
| `src/remote/RemoteContext.tsx:687` | A | `src/remote/__tests__/RemoteContext.test.ts` :: *a machine with no runtime answers every verb itself* — added `await expect(remote.uploadPromptAttachments([])).resolves.toEqual([])` | the test mounts an **unpaired** phone (`remote.phase === "unpaired"`) and calls the verb, which is exactly the `runtime === null` branch; the surrounding assertions already cover every other no-runtime verb |
| `src/screens/DesktopsScreen.tsx:173` | A | `src/screens/__tests__/DesktopsScreen.test.ts` :: *a machine still starting is the one in use from the pairing, not from its credentials* | `credentials = null` while `activeDesktopId = "desktop-2"` makes the `??` fall through to the `desktops.find(…)` callback and the row for the open machine still reads `accessibilityState.selected: true` |

Both were confirmed by measurement, not by the green run: with those two tests only, targeted
runs report `DA:687,1` and `DA:173,4`, and the whole-suite `before` run had both at `0`. The
failures are self-evidencing — the `RemoteContext` assertion prints `Expected: [] Received:
undefined`, the `DesktopsScreen` one compares the whole pair
`{ desktop1: …, desktop2: … }` against `{ desktop1: false, desktop2: true }`.

## 1–3. `useSessionCatalog.ts:829-830`, `:849-850`, `:865-866` — C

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
`refreshWorkspaces`'s does the same at 491-502. The promise `refreshSessions` hands back is
`(async () => { … await readSessions(…) })().finally(…)` (378-385), whose body has no other
throw, so it never rejects. A read that threw *synchronously* would escape `Promise.all` before
any `.catch` is attached — it would not land here either.

- **Pinned by** `useSessionCatalog.test.ts` :: *a failed catalogue read resolves instead of
  rejecting* — the read is made to fail and the caller is asserted to resolve, which is the
  property the outer `.catch` was written for and never gets.
- **Control (measured, 2026-11 wave on the same construct)**: deleting the two inner `catch`
  blocks so the read rejects makes these six lines execute. It was reverted rather than kept:
  the inner catch is the behaviour other screens depend on (*keep the last snapshot on a failed
  read*), so the outer arm is what became redundant.
- **Falsifier**: any path where `refreshSessions`/`refreshWorkspaces` rejects — i.e. a future
  edit that rethrows instead of marking `failed`.

## 4. `ChatScreen.tsx:440-441` — C

The send-from-shelf path refuses a message with neither words nor files before it cancels the
queued row:

```ts
if (!text.trim() && attachments.length === 0) {
  showToast(t("chat.queue.emptyMessage"));
  return;
}
```

Every caller pre-gates that state, and there are only four (`grep -n resendQueuedMessage`):
`updateQueuedMessage`'s edit-failure fallback (529-533, `text` already trimmed and refused when
empty at 516-519), the choice-card rewrite (582, `text` is `choiceAnswerText(next)`),
`removeQueuedAttachment` (610, which refuses first when the drop would leave nothing at 606-609),
and `chooseQueueAttachments` (719, which returns before reaching here when the picker added
nothing). A row that arrives from the desktop already carries text or files: the host refuses an
empty prompt itself.

- **Pinned by** the panel's own refusal (`SendQueuePanel.test.ts` :: *leaves the row's own edit
  and bin in place beside the chip* drives the same row state the guard would meet) and the bin
  path at 606-609, which is covered.
- **Falsifier**: a caller that hands this function an empty text *and* an empty attachment
  list — e.g. a host that reports a row without either.

## 5. `ChatScreen.tsx:643` — C

`chooseQueueAttachments` re-checks the row it captured when the picker opened:

```ts
const row = queueAttachRow;
setQueueAttachRow(null);
if (!row || row.attachments === undefined)
  return;
```

`queueAttachRow` is only ever set by `openQueueAttachments` (636), which returns *before*
setting it when `row.attachments === undefined` (623-626) or when the transfer capability is
missing (631-634); the sheet is mounted only while it is non-null (1102-1108). The catalogue is
not re-read while the sheet is open, and the state holds a *snapshot* of the row, so the row
cannot lose its files between the gate and the picker.

- **Pinned by** `ChatScreen.test.ts` :: *a row whose host reports no files says why its '+'
  adds none* — the toast at 624 is asserted, and the picker is asserted not to open.
- **Falsifier**: a row whose `attachments` becomes `undefined` while the attachment sheet is
  open (a catalogue refresh under the sheet).

## 6–7. `useChatFiles.ts:229` and `:236` — C

Both are the `else` of `if (handle.visible)` inside the transfer callbacks — "the dialog is not
on screen, so raise it". The dialog is raised before the transfer starts, under the same
condition that starts it:

```ts
212:          showDownload(handle, {   // reveal first …
218:        if (!file) {
219:          file = await remote.downloadAttachment(   // … then transfer
```

`handle.visible` is only cleared by `hideDownload` (`useTransferOperation.ts:121-140`), reachable
through `confirmDownloadFor` — which runs at 199-205, *before* the reveal, and is followed by the
re-reveal at 212. `cancelActiveDownload` aborts and releases the handle without touching
`visible`. Even if the arm ran, `showDownload` returns early for a handle that is no longer the
active transfer, so it could not produce an effect.

- **Pinned by** `useFileDownload.test.ts` :: *a prepare slower than the delay shows the dialog
  instead of a dead screen* (the dialog is up before the first byte) and :: *a handle that is not
  the active transfer cannot resurrect the progress dialog* (the early return above).
- **Control (measured, 2026-11 wave)**: deleting the reveal block at 212-216 makes both lines
  covered.
- **Falsifier**: a transfer that starts without the reveal above it.

## 8. `useChatFiles.ts:330` — D

`fetchDownload`'s `else` (no handle → report into the screen-level progress value) is
unreachable because the `handle` parameter is optional in the *signature* but supplied by every
caller: `useChatFiles.ts:387` (`fetchDownload(info, cachedFile, handle)`) and `:572`
(`fetchDownload(info, cachedPreview?.file ?? null, handle)`). Both scopes have already returned
when `handle` is null — `openOrShare` toasts at 357-360, `openAttachment` at 168-171 — and the
only non-handle source, `existingHandle ?? beginDownload(...)` (355-356), is a
`DownloadHandle | null` narrowed by that early return. No third caller exists.

- **Pinned by**: static — the two call sites above. No probe test.
- **Control**: none. Dropping the `handle` argument at 387 was tried in the 2026-11 wave and is
  *inconclusive*: it also changes the visibility path, so the resulting `DA:0` set is a
  different group of lines, not 330.
- **Falsifier**: a third `fetchDownload` call site without a handle.

## 9. `MarkdownText.tsx:140-141` — D (dead producer)

The arm turns an image node with a local path into a tappable chip. **No consumer can ask for
it**: `inlineRuns` splits every such picture out into its own block before the inline renderer
runs (`src/components/MarkdownText.tsx:172`):

```ts
if (node.type === "image" && (remoteMarkdownImageUrl(node.src) || localFilePath(node.src))) {
  parts = [{ image: node }];
```

The hoist predicate is a strict superset of what this arm requires (`localFilePath(node.src)`
truthy), and every `renderInline` entry point receives that split: its own seven recursive calls
are all on nodes `inlineRuns` already walked, and the only outside entry is `InlineContent`
(`:202`), which is the function that calls `inlineRuns`. So `case "image"` only ever sees an
image with neither a remote nor a local src, which `return label` at 139 handles first.

- **Pinned by** `MarkdownText.test.ts` :: *becomes its own block wherever it sits, and the
  picture can still be opened* — eight placements, each yielding exactly one `MarkdownImage`.
- **Positive control (measured 2026-12-09)**: narrow line 172 to
  `node.type === "image" && remoteMarkdownImageUrl(node.src)` → `DA:140,8` / `DA:141,7` (both
  covered) and the test above fails. Source restored from a copy, `git diff` empty.
- **Falsifier**: a call path into `renderInline` carrying an image with a local `src`.

## 10. `useMinimumVisible.ts:11-12` — C

The effect body re-checks for a stale timer before doing anything. The only assignment to
`timerRef.current` outside the timer callback is the armed path's `setTimeout` (27-33), and that
path returns its cleanup (34-37), which React runs before the next body whenever
`[active, key, minimumMs, visible]` changes; the timer callback nulls the ref itself (28-29).
At the top of every body the ref is therefore already `null`. (The 2026-11 record cited 26-33 /
34-37 / 28; those three references drifted with the file and are corrected here.)

- Counter across the full suite: the `if` at 10 evaluates whenever the effect re-runs, and has
  never been observed true.
- **Pinned by** `useMinimumVisible.test.ts` :: *an armed hide is dropped by a new notice, a
  changed floor, and an unmount* — a new notice, a changed floor, and unmounting while armed.
- **Control (re-measured 2026-12-09)**: replace the cleanup at 34-37 with `() => {}` and run
  that suite with `--collectCoverageFrom='src/features/chat/useMinimumVisible.ts'` →
  `DA:11,3` / `DA:12,3` (both covered) and the named test fails (`1 failed, 2 passed`). Source
  restored from a copy; `git status --porcelain` empty.
- **Falsifier**: a React effect re-run that skips its own cleanup.

## 11. `useTimelineController.ts:149` — D

`hydrateAttachmentsRef`'s initial value (`async () => undefined`). Its only reader is inside
`handleEvent`, guarded by the event type (`if (event.type === "user_message")`, cited at 240),
and the ref is replaced in the mount effect (750) before any connection callback can run:
nothing resets `.current` back to the initial value, and the hook's result (1001) is the only
other holder.

- **Pinned by**: static — writer before reader; `grep -rn hydrateAttachmentsRef mobile/src`
  lists this file and its tests only.
- **Falsifier**: a `handleEvent` invocation during the same commit, before the mount effect.

## 12. `useTimelineController.ts:277` — D

`loadHistory`'s default parameter `laneIsCurrent: () => boolean = () => true`. The function is
handed to the sync engine as `requestHistory`, whose declared type takes both arguments
(`packages/remote-client/src/syncEngine.ts:93`) and whose two call sites both pass the second
(`:654`, `:673`). Re-checked on this tree: those are the only two, and `requestHistory` appears
nowhere else in `mobile/src`.

- **Pinned by**: static — the engine's signature.
- **Falsifier**: a one-argument `requestHistory(sessionId)` call.

## 13. `ImageViewer.tsx:49` — C

`step`'s guard `if (count < 2) return;`. The surface only draws the pager's controls when there
is more than one picture: the arrows are behind `count > 1` (88-109) and the swipe handler is
handed `count > 1 ? step : undefined` (87), so a one-picture gallery has no way to call `step`.
`ImageViewer.test.ts` :: *leaves a lone picture without arrows* asserts no
`common.nextImage`/`common.previousImage` control exists for a single-picture target.

- **Control (measured 2026-12-09)**: open the gate (`if (count < 0)`) and run the whole viewer
  suite with coverage for this file → `DA:49,0` still, i.e. no existing interaction reaches
  `step` at all with one entry; the surface is what hides it. Source restored, `git diff` empty.
- **Falsifier**: a pager control rendered for a one-picture gallery (or a caller of `step`
  outside the pager).

## 14. `useCompactionOutcomes.ts:29` — D

The `catch` around `eventPayload(event, event.data)`. The callee swallows parse failures itself
— `packages/thread-projection/src/eventPayload.ts:20-24` guards `JSON.parse` in its own
`try/catch` and returns `null` — and cannot throw for the input it gets here:
`compactionTerminalOf` reads `event.type` first (19-24), so `event` is a non-null object by the
time the try starts, and `hasEventPayload` only tests a property.

- **Pinned by**: static — the callee.
- **Falsifier**: any `eventPayload` input that throws from inside the try.

## Reproducing a control

Every control is a one-line edit, a targeted jest run with `--coverage`, and the `DA:0` count
above — e.g. for row 9:

```bash
cd mobile
# narrow the hoist at MarkdownText.tsx:172 to remote urls only
npx jest --runInBand --coverage --coverageReporters=lcov \
  --collectCoverageFrom='src/components/MarkdownText.tsx' \
  --coverageDirectory=/tmp/cov-md src/components/__tests__/MarkdownText.test.ts
grep -E '^DA:(140|141),' /tmp/cov-md/lcov.info   # → 8 and 7, i.e. covered
git checkout -- src/components/MarkdownText.tsx  # restore
```

The two rows this round closed have the same shape, in reverse: run
`--collectCoverageFrom='src/remote/RemoteContext.tsx'` over `RemoteContext.test.ts` and
`grep '^DA:687,'` reads `687,1` with the new assertion and nothing at all without it.

## Gate state at this measurement

Verified on this tree 2026-12-11 (`HEAD` = the commit carrying this file's revision):

- `npm run gen-version` → exit 0
- `npx tsc --noEmit` → exit 0
- `npx eslint .` → exit 0
- `npx jest --runInBand` → 178 suites / 3 482 tests green, exit 0, 45 s
- `npx jest --coverage --runInBand` → 178 / 3 482 green, exit 0, 33 s, `DA:0` = 20
- `git status --porcelain` → empty

## Known limit of this ledger

Five rows (8, 11, 12, 14 and row 9's *producer* argument) rest on static reasoning rather than a
probe, because the honest probe was tried and was inconclusive: it changed a group of lines
rather than the line under test. They are kept as waivers with their falsifier named, not as
"verified impossible"; a reader who disagrees can run the falsifier in minutes. Rows 8, 11, 12
and 14 were re-decided on this tree (not carried over from the old record), and all four are
`D` for the reasons given above.
