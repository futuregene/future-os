# Ten× UI/a11y fixes — I-02 / I-03 / I-04 / I-05

Follow-up to the real-UI and accessibility audit in
[`benchmark/tenx/ui/README.md`](../ui/README.md). This change set fixes the
low-risk defects recorded there with minimal, token-level edits to the existing
desktop components. No layout redesign, no copy rewrite, no mobile changes.

- Branch: `fix/tenx-ui-a11y` (worktree `.worktrees/tenx-ui-fixes`), base `74c56443d`.
- Product fix commit: `573de16cc` — `fix(desktop): resolve narrow header, status a11y, disabled primary contrast`.
- Report commit: the commit that adds this file (see `git log -- benchmark/tenx/ui-fixes/README.md`).
- Evidence (gitignored, on disk): `benchmark/tenx/ui-fixes/captures/` — **60 before PNG + 60 after PNG** in `captures/before/` and `captures/after/`, raw harness logs `before.log` / `after.log`, parsed measurements `before-full.json` / `after.json`, human-readable `before-summary.txt` / `after-summary.txt`, and the assertion log `checks.txt` (**362 PASS / 0 FAIL**).
- Repro scripts: `repro/{make_scenarios.py,run_capture.py,parse_log.py,summarize.py,verify.py}`.

## Method

The same real desktop harness as the audit was used (local headless Chrome against
the real `desktop/` UI and fixture server), on this worktree's own dev server on
port 5399 so the user's running server on 5299 was untouched.

1. Applied the audit's fixture/knob patch `benchmark/tenx/ui/repro/mock-knobs.diff` temporarily to `desktop/shot/mock/{backend,data}.ts` (reverted before committing; not part of this change).
2. Ran [the scene generator](repro/make_scenarios.py) to write the temporary 64-scene fragment `tenx-ui-fixes.json` into `scripts/screenshots/scenarios.d/`. The fragment was removed before committing.
3. Captured **before** (unmodified `desktop/src`, base `74c56443d`): `repro/run_capture.py benchmark/tenx/ui-fixes/captures/before capture-desktop …` (60 real screenshots + `before.log`).
4. Applied the minimal fixes below; captured **after** with the identical scenes into `captures/after/` (`after.log`).
5. Parsed both logs with `repro/parse_log.py` and asserted every fix and every non-regression guard with `repro/verify.py before-full.json after.json checks.txt` → **362/362 checks passed**.

Scenes cover the defects across zh/en, light/dark, desktop/narrow/phone:
- Header (I-02): 20 measurement scenes — 390/430/760/1280 × zh/en × light/dark (16) plus 4 long-title scenes (`long-zh-light-430`, `long-en-dark-430`, `long-zh-light-760`, `long-en-dark-760`), plus 4 real-Tab-order scenes at 1280/430.
- Status strip (I-04): 20 scenes — offline / partial / stopped / preview / idle across widths 1280/760/430 and themes/locales.
- Approval disabled primary (I-05): 16 scenes — offline-disabled and enabled × zh/en × light/dark × 1280/430.
- Offline notices (I-03): 4 scenes — 1280/430 × en dark / zh light.

## Results

### I-02 — Narrow `ThreadHeader` title width 0 and badge/button overlap — FIXED

Change: `ThreadHeader.tsx` title gets `sm:min-w-24 lg:min-w-0`; `MachineBadge.tsx` and `WorkspaceBadge.tsx` are `hidden … sm:inline-flex`, shrink (`shrink`) instead of `shrink-0`, and their label spans add `min-w-0` so they truncate before the title. Badges are not focusable, so hiding them below `sm` changes no keyboard stop.

| Scene | Before | After |
|---|---|---|
| 390 en/zh, light/dark (title width) | **0 px** (title invisible) | **122 px** in all 4 |
| 430 en light/dark title | **0 px** | **162 px** |
| 430 zh light/dark title | 14 px | **162 px** |
| 430 badges | visible, workspace `[244..401]` overlapped Token usage `[302..334]` (512 px²), terminal `[342..374]` (512 px²), context `[382..414]` (512 px²) at 390; workspace overlapped usage at 430 zh | `display:none` at ≤430, title clean |
| 760 en light/dark title | 107 px | **178 px**; machine 54 px text, workspace 96 px text (was 82/140), workspace right edge 620 before usage button at 632, zero overlaps |
| 760 zh light/dark title | 168 px (full) | 168 px (unchanged), badges still full size |
| 760 long en dark title | 107 px | **198 px**; badges truncate (46 / 84 px text), no title or button overlap |
| 760 long zh light title | 107 px | 173 px (full), no badge/button overlap |
| 1280 en/zh, light/dark | title 247/168, badge rects fixed | **identical rects** (title, machine, workspace all 6 coordinates equal) |

All 20 header scenes: title width > 0, zero title/badge overlap, zero badge/button overlap, zero title/header-button overlap (`verify.py`: 20 scenes measured).

### I-04 — Status strip screen-reader semantics — FIXED

Change: `AgentThread.tsx` always mounts the execution-status container with `role="status"`, `aria-live="polite"`, `aria-atomic="true"`; when `showStatus` is false it is `sr-only` and empty (a stable live region for the next update); when visible it keeps the previous geometry/classes. Title, detail and disabled-reason spans are separated by explicit whitespace text nodes (`{" "}`) and `ml-1` spacing so `innerText` no longer runs sentences together.

| Check | Before | After |
|---|---|---|
| `role` on strip (16 non-idle scenes) | absent | `status` in all 16 |
| `aria-atomic` | absent | `true` in all 16 |
| `aria-live` | `polite` | `polite` (kept) |
| `innerText` separator | `离线 — 正在显示缓存内容缓存内容…` (concatenated) | `离线 — 正在显示缓存内容 缓存内容…` (1 space per boundary; 2 whitespace nodes in 3-span states) |
| Same-line gap title→detail | 8 px | 7–8 px |
| Strip rect vs baseline | — | identical in all 16 measured scenes |
| Horizontal overflow | — | `scrollWidth == clientWidth` (766/470/364 px by width) in all 16 |
| Idle state (4 scenes) | strip absent | mounted, `role=status`, `aria-live=polite`, `aria-atomic=true`, class `sr-only`, 1×1 px, empty text |

### I-05 — Disabled primary button contrast (dark 1.72:1) — FIXED

Change: `Button.tsx` removes `disabled:opacity-50` from the shared base and restores it on `danger`, `danger-soft`, `ghost`, `secondary`, `toolbar` (unchanged look for every non-primary disabled button). Primary keeps the pale `accent-fill-disabled` fill but uses full-strength `text-ink` and opacity 1, which stays clearly distinct from the enabled white-on-`accent-fill` primary while clearing AA in both themes.

| Approval offline primary (“Allow once” / “允许一次”) | Before | After |
|---|---|---|
| Dark disabled text on fill | `rgb(29,78,216)` on `rgb(30,58,95)` = **1.72:1** (effective 1.90 with opacity 0.5) | `rgb(230,235,242)` on `rgb(30,58,95)` = **9.60:1**, opacity 1 |
| Light disabled text on fill | `rgb(29,78,216)` on `rgb(191,219,254)` = 4.72:1 raw (effective 1.78 at opacity 0.5) | `rgb(23,32,51)` on `rgb(191,219,254)` = **11.45:1**, opacity 1 |
| Enabled primary (control) | white on `rgb(37,99,235)` = 5.17:1, opacity 1 | **unchanged** in all 8 enabled scenes (color/bg/contrast/opacity tuples equal) |
| Other disabled buttons (Deny / Allow in this workspace) | opacity 0.5, light 5.64 / dark 7.62 raw | **unchanged** color, bg, opacity in all 8 offline scenes; still native `disabled` |

`palettes.test.ts` now enforces an `ink` on `accent-fill-disabled` floor of 4.5:1.

### I-03 — Duplicate offline notices / misleading model copy — PARTIALLY FIXED (recorded remainder)

Change: `AgentThread.tsx` `sendBlocked` adds `&& agentConnection.status !== "disconnected"`, so the composer stops claiming the model is unconfigured (`Sign in or configure a model` / `先登录或配置模型`) while the Agent itself is unreachable.

- Before (4 offline scenes): D6 strip + yellow `FutureOS background service is not running` / `FutureOS 后台服务未启动` (with Retry) + composer status `['Sign in or configure a model']` / `['先登录或配置模型']` — three explanations.
- After: composer statuses `[]` in all 4 scenes; D6 strip is the `role=status` live region; the actionable yellow **Retry** notice is retained deliberately (it carries the only Retry action). The yellow notice and D6 strip still both describe the disconnected state — unifying or deduplicating their copy is a UX/copy decision left to a follow-up, recorded here rather than guessed at.
- Test added in `AgentThread.test.tsx`: offline `sendBlocked` does not show the model-configuration hint.

## No-regression evidence

- 362/362 `verify.py` assertions pass, covering: all header scenes (no overlap, title width, badge visibility, 1280 geometry equal), all status scenes (semantics, separators, geometry equal, no overflow, idle silent), approval scenes (contrast, native disabled, enabled and toolbar unchanged), notice scenes (misleading status gone, yellow Retry retained).
- Real keyboard check in `ThreadHeader.test.tsx` + 4 captured Tab sequences: order identical before/after — 1280 en `Token usage and amount → Show terminal (⌘J) → transcript entry buttons`; 430 en `Show sidebar → Token usage → terminal → transcript`; zh mirrors; focus outline `auto 1px` present; badges never receive focus.
- Screenshots visually inspected before/after at: en dark 430 and 760, zh light 390, long en dark 760, approval zh light 1280 — title readable, no overlap, disabled primary readable yet pale, layout intact.
- No mobile files changed, so no jest runs required.
- Working tree clean; captures are gitignored (`benchmark/tenx/ui-fixes/.gitignore` = `/captures/`).

## Tests run

All in `desktop/` on the worktree's pinned toolchain after the final edit:

| Command | Result |
|---|---|
| `npx vitest run src/components/ui/ui.test.tsx src/theme/palettes.test.ts src/features/agent/AgentThread.test.tsx src/features/agent/ThreadHeader.test.tsx src/features/agent/ApprovalPrompt.test.tsx src/features/agent/ApprovalPrompt.actions.test.tsx src/features/agent/executionPresentation.test.ts` | **7 files / 221 tests passed** |
| `npx vitest run src/features/agent` (full agent feature) | **112 files / 1628 tests passed** |
| `npx tsc --noEmit` | exit 0 |
| `npx eslint` on all 9 changed TS/TSX files | exit 0 |
| `npx vitest run --config benchmark/tenx/vitest.config.mts tests/d6-execution-presentation.test.tsx` (independent audit check) | **5 tests passed** |

Tests added/adjusted:
- `ui.test.tsx`: primary disabled uses readable `text-ink` + no opacity; toolbar disabled keeps opacity.
- `palettes.test.ts`: `ink` on `accent-fill-disabled` ≥ 4.5:1.
- `AgentThread.test.tsx`: status region always mounted with `role=status`/`aria-atomic`, whitespace separators, offline `sendBlocked`; old `[role=status]` query narrowed to the non-execution-status strip.
- `ThreadHeader.test.tsx`: narrow-width title minimum and badge hide/shrink classes.

## Files changed

Product: `desktop/src/features/agent/ThreadHeader.tsx`, `desktop/src/components/layout/MachineBadge.tsx`, `desktop/src/components/layout/WorkspaceBadge.tsx`, `desktop/src/features/agent/AgentThread.tsx`, `desktop/src/components/ui/Button.tsx`.
Tests: `desktop/src/components/ui/ui.test.tsx`, `desktop/src/theme/palettes.test.ts`, `desktop/src/features/agent/AgentThread.test.tsx`, `desktop/src/features/agent/ThreadHeader.test.tsx`.
Evidence tooling (no captures committed): `benchmark/tenx/ui-fixes/repro/*.py`, `benchmark/tenx/ui-fixes/.gitignore`, this README.

## Acceptance

- **UI_FIXES_VERIFIED** — I-02, I-04, I-05 fixed and I-03 partially fixed with before/after measurements and component tests; remaining I-03 copy duplication explicitly recorded.
- **BASELINE_CAPTURED** — 60 before screenshots + raw/parsed measurements on unmodified base `74c56443d` in `captures/before/` and `captures/before-full.json`.
- **BEFORE_AFTER_VERIFIED** — 60 after screenshots and 362/362 `verify.py` checks comparing before vs after across zh/en, light/dark, 390/430/760/1280.
- **NO_REGRESSION** — 1280 header rects unchanged, enabled/other disabled buttons unchanged, real Tab order and focus outlines unchanged, strip geometry unchanged, no horizontal overflow, full agent suite green.
- **TESTS_RUN** — targeted vitest 7 files/221 tests, full `src/features/agent` 112 files/1628 tests, tsc, eslint on 9 files, independent D6 audit test 5 tests — all passed.
- **COMMIT_RECORDED** — product fix committed as `573de16cc` on `fix/tenx-ui-a11y`; no push, no merge.
