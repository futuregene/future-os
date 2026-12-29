# D4 / D6 real-UI and accessibility audit (todo `todo_5d5df2dc8370`)

Real-render acceptance for the 10× first-round P0 changes **D4** (bounded,
virtualized long-conversation transcript) and **D6** (connection / freshness /
run / receipt execution presentation), across light + dark, 中文 + English,
desktop and narrow/phone-width viewports.

- **Worktree**: `/Users/geilige/future-os/.worktrees/tenx-ui-audit`
- **Branch**: `test/tenx-ui-audit` (local only — not pushed, not merged)
- **Base commit**: `d6130b76f` `Merge branch 'perf/tenx-webview-native' into dev-huichen` (`dev-huichen`)
- **Product change**: **one minimal fix** — `desktop/src/features/agent/ApprovalPrompt.tsx`
  (`flex-wrap` on the approval action row and its button group, issue I-01).
  Every other finding below is recorded only; no other product source was edited.
- **Screenshots**: `benchmark/tenx/ui/captures/` (kept on disk, git-ignored via
  `benchmark/tenx/ui/.gitignore`). Pre-fix copies of the affected scenes are in
  `benchmark/tenx/ui/captures/before-fix/`.
- **Repro material**: `benchmark/tenx/ui/repro/` (fixture/knob patch and the
  scenario generators actually used; the mock files are reverted in git).

## Result at a glance

| Area | Verdict | Evidence |
| --- | --- | --- |
| D4 virtualization in the real desktop render | **Pass** | 28 scenes / 7 D4 scenes: long 30-exchange thread mounts 20 of 60 messages after scrolling (10 before), keeps the scroll anchor at 0 px drift, keeps both themes and both languages, and leaves mounted row controls in the DOM. |
| D6 state presentation, 8 reachable states | **Pass** | 21 D6 PNGs: offline+cached, connecting+cached, preview, stopping, stop-failed, partial (2 failed steps), stopped, failed; each asserted via `[data-execution-status]` attributes + visible copy in zh/en × light/dark × 3 widths. |
| Visual layering / truncation / contrast | **1 bug fixed, 3 recorded** | Approval action row overflow at 430 px English fixed + before/after captured (I-01); header badge overlap at narrow width (I-02); duplicate offline notice + misleading model copy (I-03); disabled primary dark contrast 1.72:1 (I-05). |
| Keyboard / ARIA | **Pass with notes** | Real Tab order through enabled approval buttons and focus-visible outlines measured; disabled offline actions skipped; status strip has `aria-live="polite"` but no `role`/`aria-atomic` and is conditionally mounted (I-04). |
| Tests / regression | **Pass** | Desktop vitest 4 files / 152 tests, desktop `tsc --noEmit`, desktop eslint on the changed file, mobile jest 4 suites / 91 tests, tenx D6 vitest 5 tests — all exit 0; same-scene geometry unchanged outside the fixed phone-width case. |

## Method and environment

- Machine: macOS (darwin), Node `v26.3.0`, npm `11.16.0`, headless Chrome
  `/Applications/Google Chrome.app/Contents/MacOS/Google Chrome` (DPR 2, so PNGs
  are 2× the CSS viewport: 1280×860 → 2560×1720, 760×820 → 1520×1640,
  430×840 → 860×1680, 390×844 → 780×1688).
- The **real desktop React app** is served by the repository's own screenshot
  harness (`desktop/shot/` entry + `desktop/shot/mock/` Tauri-IPC mock):
  `python3 scripts/screenshots/capture.py serve-desktop --port 5399`.
  5399 was chosen so the user's server on 5299 (PID 80748) and the running
  FutureOS/Agent were never touched. Captures used `capture.py capture-desktop`
  with `--out benchmark/tenx/ui/captures --cdp-port 9333`.
- Scenarios and locators are the harness's original vocabulary (`ready`, `eval`,
  `tap`, `type`, `key`, `shot`); DOM values in the tables below are the output of
  those `eval` assertions.
- No native Tauri WebView, real Agent or real network was involved; the audit
  renders the shipped desktop components against the harness's mock backend.
  The mock was extended during capture only (reverted afterwards; diff in
  `repro/mock-knobs.diff`):
  - `desktop/shot/mock/data.ts`: fixture threads selected by `?auditUi=`:
    `long` (`th_audit_long`: 30 exchanges / 60 messages with prose, tables and
    code blocks), `simple` (`th_audit_simple`: 2 messages, used for live
    streaming), `partial` (`th_audit_partial`: last run `partial` with 2 failed
    nested tool items + visible text), `stopped` (`th_audit_stopped`: last run
    cancelled / stopped with partial reply), `failed` (`th_audit_failed`: last
    run failed, no visible assistant text).
  - `desktop/shot/mock/backend.ts`: `?auditOffline=1` makes `list_agent_models`
    throw “Unable to connect to Future Agent”; `?auditModelsDelay=<ms>` holds
    the first catalogue read (connecting state); `?auditAbortFail=1` rejects
    `abort_run` (stop-failed); `?auditAbortDelay=<ms>` holds the stop
    confirmation (stopping state).
  - `?lang=en|zh&theme=light|dark` are existing harness switches.

## Baseline captures (28 scenes, all captured)

All under `benchmark/tenx/ui/captures/` (listed with CSS viewport):

### D4 — long conversation, virtualized transcript (7)

| File | Lang / theme | Viewport | Scene |
| --- | --- | --- | --- |
| `d4-long-zh-light.png` | zh / light | 1280×860 | scroll to 36 % of a 30-exchange thread |
| `d4-long-zh-dark.png` | zh / dark | 1280×860 | same |
| `d4-long-en-light.png` | en / light | 1280×860 | same |
| `d4-long-en-dark.png` | en / dark | 1280×860 | same |
| `d4-long-zh-light-narrow.png` | zh / light | 760×820 | same, narrow |
| `d4-long-en-dark-narrow.png` | en / dark | 760×820 | same, narrow |
| `d4-long-zh-light-phone.png` | zh / light | 430×840 | same, phone width |

### D6 — execution states (21)

| State | zh / light | en / dark | Narrow 760×820 | Phone 430×840 |
| --- | --- | --- | --- | --- |
| offline + cached (with pending approval) | `d6-offline-zh-light.png` | `d6-offline-en-dark.png` | `d6-offline-zh-light-narrow.png` | `d6-offline-en-dark-phone.png` |
| connecting + cached | `d6-connecting-zh-light.png` | — | — | — |
| preview (reply streaming) | `d6-preview-zh-light.png` | `d6-preview-en-dark.png` | `d6-preview-zh-light-narrow.png` | `d6-preview-en-dark-phone.png` |
| stopping | `d6-stopping-zh-light.png` | `d6-stopping-en-dark.png` | — | — |
| stop-failed | `d6-stop-failed-zh-light.png` | `d6-stop-failed-en-dark.png` | — | — |
| partial (2 failed steps) | `d6-partial-zh-light.png` | `d6-partial-en-dark.png` | `d6-partial-zh-light-narrow.png` | `d6-partial-en-dark-phone.png` |
| stopped | `d6-stopped-zh-light.png` | `d6-stopped-en-dark.png` | — | — |
| failed | `d6-failed-zh-light.png` | `d6-failed-en-dark.png` | — | — |

The 28 scene PNGs were first captured before the ApprovalPrompt fix; affected
offline scenes were then re-captured after the fix (03:05–03:06) with pre-fix
copies kept in `captures/before-fix/`. D4 and connecting scenes were re-run after
the fix; D4 produced the same measurements as the first run.

Supplementary probe captures (same folder): `probe-approval-*.png` (approval
card geometry at 430 / 390 / 760 / 1280), `probe-enabled-approval-*.png`
(enabled approval buttons / contrast / Tab order), and
`before-fix/probe-*.png`.

## D4 measured results

Each scene waits for the real transcript (`[data-chat-scroll]` + `[data-message-id]`),
asserts `[data-virtualized="true"]`, records the initial mount state, sets
`scrollTop = round(scrollHeight × 0.36)`, dispatches a scroll event, waits 1 s,
then measures again.

| Viewport | Theme / lang | scrollHeight | clientHeight | target top | scrollTop after | drift | mounted rows (before → after) | mounted groups | top spacer | visible rows (midpoint in viewport) | focusables in scroller | `dark` class | lang | body font |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1280×860 | light / zh | 4204 | 812 | 1513 | 1513 | 0 | 10 → 20 (of 60 msgs) | 5 → 10 (of 30 exchanges) | 1940 px | `m_au_u_25, m_au_a_25, m_au_u_26, m_au_a_26` | 42 | false | zh-CN | 16 px |
| 1280×860 | dark / zh | 4204 | 812 | 1513 | 1513 | 0 | 10 → 20 | 5 → 10 | 1940 px | same 4 | 42 | true | zh-CN | 16 px |
| 1280×860 | light / en | 4204 | 812 | 1513 | 1513 | 0 | 10 → 20 | 5 → 10 | 1940 px | same 4 | 42 | false | en | 16 px |
| 1280×860 | dark / en | 4204 | 812 | 1513 | 1513 | 0 | 10 → 20 | 5 → 10 | 1940 px | same 4 | 42 | true | en | 16 px |
| 760×820 | light / zh | 4780 | 772 | 1721 | 1721 | 0 | 8 → 16 | 4 → 8 | 2639 px | `m_au_u_25, m_au_a_25, m_au_u_26` | 34 | false | zh-CN | 16 px |
| 760×820 | dark / en | 4780 | 772 | 1721 | 1721 | 0 | 8 → 16 | 4 → 8 | 2639 px | same 3 | 34 | true | en | 16 px |
| 430×840 | light / zh | 4780 | 792 | 1721 | 1721 | 0 | 8 → 16 | 4 → 8 | 2639 px | same 3 | 34 | false | zh-CN | 16 px |

Observations:

- The transcript is genuinely bounded in the real DOM: at most 20 rows (10
  groups) are mounted for a 60-message thread, even after jumping deep into the
  list; the top spacer takes over the fired part of the height, and the scroll
  position is stable (0 px drift after 1 s of settling).
- Both themes render correctly: `dark` follows the requested theme, tables and
  code blocks inside the virtualized rows keep their styling, the bottom
  composer gradient overlays the last visible row as designed, and the “jump to
  latest” pill / previous-next question buttons remain reachable (not part of
  the mounted rows).
- Visible window at the 36 % jump is identical across languages and themes
  (columns differ only in height because rows wrap more at 760/430 px).
- Keyboard reachability inside the virtualized list is preserved: 42 focusable
  controls (buttons, links, `[role=button]`) exist in the mounted rows at
  1280 px and 34 at narrow/phone widths. The audit did not Tab through all 42;
  this is a count of focusable elements in the live DOM, not a full keyboard
  walk.
- Narrow-width watch item: the conversation header truncates the thread title
  aggressively and, in English, overlaps the workspace badge with header
  buttons — see I-02. This is a pre-existing `ThreadHeader` layout issue, not
  caused by virtualization; it is visible in D4 narrow captures and in D6
  captures.

## D6 measured results

`STATUS` probes read the single status strip element `[data-execution-status]`
(attributes `data-connection`, `data-freshness`, `data-run`, `data-receipt`,
`data-caught-up`, `data-failed-items`, `aria-live`, `role`, bounding box,
`scrollWidth`/`clientWidth`). All values below are from the captured runs.

| State (screenshots) | How constructed | Attributes (all runs) | Visible copy zh / en | Strip geometry (CSS px) | Overflow |
| --- | --- | --- | --- | --- | --- |
| **offline + cached** (4) | `?auditOffline=1`, default loaded conversation `th_review` | `connection=disconnected`, `freshness=cached`, `run=idle`, `receipt=idle`, `caughtUp=false`, `failedItems=0` | zh: `离线 — 正在显示缓存内容` + `缓存内容仍可阅读；发送需等待连接恢复。` + `连接恢复后才能发送。` · en: `Offline — showing cached content` + `Cached content is readable; sending waits for the connection.` + `Sending is unavailable until the connection returns.` | zh light desktop **768×38** @ (400,536); en dark desktop **768×58** @ (400,516); zh light narrow **408×58** @ (320,476); en dark phone **366×78** @ (32,476) | text wraps, no horizontal clipping seen in the PNGs; box widths 768 / 408 / 366 fit their viewports (left margins 400 / 320 / 32) |
| **connecting + cached** (1) | `?auditModelsDelay=9000`, `th_audit_simple` | `connection=connecting`, `freshness=cached`, `run=idle`, `receipt=idle`, `caughtUp=false`, `failedItems=0` | zh: `连接中 — 缓存内容可能不是最新` + `正在显示连接恢复前已加载的内容。` + `连接恢复后才能发送。` | 768×38 @ (400,618) | scrollW 766 = clientW 766 |
| **preview** (4) | type + tap Send on `th_audit_simple` with `slowStream=60000` | `connection=connected`, `freshness=preview`, `run=running`, `receipt=idle`, `caughtUp=false`, `failedItems=0` | zh: `正在接收回复预览 — 尚未追平` + `新输出仍在到达；预览不代表最终状态。` · en: `Receiving a reply preview — not yet caught up` + `New output is still arriving; the preview is not the final state.` | desktop 768×38 @ y618; narrow 472×38 @ (256,578); phone 366×58 @ (32,578) | 766/766, 470/470, 364/364 |
| **stopping** (2) | send with `slowStream=90000&auditAbortDelay=8000`, tap Stop/停止 while confirmation is held | `connection=connected`, `freshness=preview`, `run=stopping`, `receipt=idle`, `caughtUp=false`, `failedItems=0` | zh: `正在停止…` + `正在等待 Agent 确认运行已停止。` · en: `Stopping…` + `Waiting for the Agent to confirm the run stopped.` | 768×38 @ (400,618) | 766/766 |
| **stop-failed** (2) | send with `slowStream=90000&auditAbortFail=1`, tap Stop/停止 (`abort_run` rejected) | `connection=connected`, `freshness=preview`, `run=running`, `receipt=idle`, `caughtUp=false`, `failedItems=0` | zh: `未能确认停止请求` + `运行可能仍在继续，请重试停止。` · en: `Could not confirm the stop request` + `The run may still be continuing. Try stopping again.` | 768×38 @ (400,618) | 766/766 |
| **partial** (4) | fixture `th_audit_partial` (`?auditUi=partial`) | `connection=connected`, `freshness=caughtUp`, `run=partial`, `receipt=idle`, `caughtUp=true`, `failedItems=2` | zh: `部分完成 · 2 个步骤失败` + `失败步骤已保留可供查看；仅对可确认未成功的范围提供重试。` · en: `Partial result · 2 failed steps` + `Failed steps are kept for review; retry only what is confirmed not to have finished.` | desktop 768×38 @ y618; narrow 472×58 @ (256,558); phone 366×58 @ (32,578) | 766/766, 470/470, 364/364 |
| **stopped** (2) | fixture `th_audit_stopped` (`?auditUi=stopped`) | `connection=connected`, `freshness=caughtUp`, `run=stopped`, `receipt=idle`, `caughtUp=true`, `failedItems=0` | zh: `运行已停止` + `已保留部分回复。` · en: `Run stopped` + `The partial reply is kept.` | 768×38 @ (400,618) | 766/766 |
| **failed** (2) | fixture `th_audit_failed` (`?auditUi=failed`) | `connection=connected`, `freshness=caughtUp`, `run=failed`, `receipt=idle`, `caughtUp=true`, `failedItems=0` | zh: `运行失败` + `失败信息保持可见，请查看后再重试。` · en: `Run failed` + `The failure is kept visible; review it before retrying.` | 768×38 @ (400,618) | 766/766 |

Additional state evidence:

- **Offline approval lock**: in all four offline runs the pending approval card
  keeps its request visible, shows the hint `离线 — 重连后核对并确认此审批。`
  (zh) / `Offline — reconnect to confirm this approval. It will be checked
  again after reconnecting.` (en) via `[data-offline-hint]`, and all three
  buttons — Deny/拒绝, Allow in this workspace/本工作区允许, Allow once/允许一次 —
  are native `disabled` buttons (`disabled=true`, no `aria-disabled` needed).
  The approval card's own title/justification come from fixture data; see I-07.
- **Stopped and failed states** also keep their inline thread-level markers in
  the transcript: `你已停止本次回复` with Retry/Continue controls under the
  stopped reply, and the inline failure reason `无法连接到模型服务` with Retry
  under the failed run. The bottom status strip and the inline marker are
  complementary and do not overlap (verified visually in
  `d6-stopped-zh-light.png`, `d6-failed-zh-light.png`).
- **Preview and stopping** keep the Send control swapped to the Stop control
  (`aria-label="停止"` / `"Stop"`): both preview runs were asserted by waiting
  for that button after tapping Send, and both stopping runs tapped it
  successfully. The status strip never covers the stop button or composer
  (strip sits above the navigation row + composer).
- **Phone-width text wrapping** is clean: long English details wrap inside the
  366 px strip (heights 58–78 px), no horizontal overflow was measured, and the
  card/notice stack stays above the composer band.

### Contrast and text metrics (computed from `getComputedStyle` in the real DOM)

| Element | Light theme | Dark theme | AA 4.5:1 (normal text) |
| --- | --- | --- | --- |
| Status strip title (`text-ink`, 12 px, weight 500) | `rgb(23,32,51)` on `rgb(255,255,255)` → **16.27:1** | `rgb(230,235,242)` on `rgb(22,27,34)` → **14.44:1** | pass |
| Status strip detail / disabled reason (`text-ink-soft`, 12 px, weight 400) | `rgb(93,104,122)` on `rgb(255,255,255)` → **5.64:1** | `rgb(163,173,187)` on `rgb(22,27,34)` → **7.62:1** | pass |
| Approval toolbar button, enabled (Deny / Allow in this workspace) | `rgb(93,104,122)` on white → **5.64:1** | `rgb(163,173,187)` on `rgb(22,27,34)` → **7.62:1** | pass |
| Approval primary button, enabled (Allow once) | white on `rgb(37,99,235)` → **5.17:1** | same → **5.17:1** | pass |
| Approval toolbar button, disabled (offline) | same colors → **5.64:1** | same colors → **7.62:1** | pass (disabled exempt) |
| Approval primary button, disabled (offline) | `rgb(29,78,216)` on `rgb(191,219,254)` → **4.72:1** | `rgb(29,78,216)` on `rgb(30,58,95)` → **1.72:1** | dark is low — I-05 |

Status strip typography: 12 px / 20 px line-height in both themes; title is
`font-medium` (500), details regular (400). Inline title→detail visual gap is
8 px on one line (desktop and narrow); on the 430 px phone width the two detail
sentences wrap onto separate lines.

### Keyboard and ARIA findings

- **Status strip**: `aria-live="polite"`, `role` absent (`null`), `aria-atomic`
  absent. Three inline `<span>` children (title, detail, disabled reason); CSS
  gap 8 px visually separates them but text content is concatenated
  (`innerText` = `Stopping…Waiting for the Agent…`, `部分完成 · 2 个步骤失败失败步骤已保留…`).
  Conditionally mounted (`showStatus`), so a newly inserted live region may not
  be announced by every screen reader — recorded as I-04.
- **Approval card (enabled, keyboard)**: real CDP `Tab` key traversal from
  initially focusing the first approval button produced:
  `Deny` → `Allow in this workspace` → `Allow once` → `Previous question`
  (next composer control). After keyboard focus, outline is the browser
  default `auto 1px` in a visible color (`rgb(163,173,187)` toolbar /
  `rgb(255,255,255)` primary in dark; `rgb(93,104,122)` / white in light).
  Programmatic `focus()` without keyboard does not trigger `:focus-visible`
  (outline `none`), as expected.
- **Approval card (offline, disabled)**: all approval buttons are native
  `disabled`, skipped by Tab order; programmatic `.focus()` on the first button
  is a no-op (`activeElement` stays `body`), and Tab traversal starts from the
  sidebar controls (`Collapse sidebar`/`Show sidebar` → `New Chat` → `Models` →
  `Skills` → …). Disabled state is therefore exposed through the native
  disabled attribute, and the offline hint explains why they cannot be pressed.
- **Composer offline**: the textbox reports `contenteditable="false"` and the
  Send button has native `disabled=true` (aria-label `Send`/`发送`). Its status
  notice is exposed as `role="status"` with text `Sign in or configure a model`
  (en) / `先登录或配置模型` (zh).
- **Icon-only controls** all had accessible names in the live DOM:
  `Show sidebar`/`显示侧边栏`, `Token usage and amount`/`Token 用量与金额`,
  `Show terminal (⌘J)`/`展开终端（⌘J）`, `Expand context panel`,
  `Previous question`/`上一个问题`, `Next question`/`下一个问题`,
  `Attach files`/`添加附件`, `Full access`/`完全访问`, `Send`/`发送`,
  `Stop`/`停止`.
- **Focus visibility** was verified through computed styles after Tab; a
  dedicated focus-ring screenshot was not kept.

## Issues recorded

| ID | Severity | Status | Area | Finding and evidence |
| --- | --- | --- | --- | --- |
| **I-01** | Medium | **Fixed** (ApprovalPrompt flex-wrap) | Approval card action row overflow at narrow widths | At 430×840 English/dark (`d6-offline-en-dark-phone.png`, `probe-approval-en-dark-phone.png` before fix in `captures/before-fix/`), the action row had `flexWrap: nowrap`, `clientWidth 332` but `scrollWidth 402`; buttons were Deny `[49..131]`, Allow in this workspace `[143..323]`, Allow once `[331..451]` against card right edge 398 (viewport 430) → **53 px clipped past the card** (21 px past the viewport); the primary button's right side and label were cut off. Chinese at 430 px fit (`scrollWidth 332 = clientWidth`), so the defect needed the longer English labels. Fixed by wrapping. See before/after below. |
| **I-02** | Medium | Recorded only | Conversation header (`ThreadHeader` / `WorkspaceBadge` / `MachineBadge`) at narrow widths | At 430 px English dark (`d6-offline-en-dark-phone.png`, `probe-enabled-approval-en-dark-430.png`), the thread-title box (`div.truncate.text-sm`) has **width 0** (title completely invisible; `scrollWidth > clientWidth`), while the workspace badge sits at `[244..401]` and overlaps right-side header buttons: Token usage `[302..334]`, terminal `[342..374]`, with the context panel toggle at `[~402..430]`. At 390 px Chinese light (`probe-approval-zh-light-390.png`), title width is also 0 and workspace badge `[186..276]` overlaps Token usage `[262..294]`. At 760 px the badges fit, but long English titles truncate to a few characters (`d4-long-en-dark-narrow.png` shows `Lon…`). At 1280 px it is fine (en title 247 px, zh title 168 px, no overlaps). Suggested direction (not applied — layout design decision): keep a minimum width for the title and let machine/workspace badges truncate or hide below a breakpoint. |
| **I-03** | Low–Medium | Recorded only | Duplicate offline notices / misleading model copy | When the Agent is unreachable with cached content, the D6 strip says `Offline — showing cached content` while the pre-existing yellow `AgentConnectionNotice` simultaneously says `FutureOS background service is not running` / `Please reopen FutureOS, then click Retry.` (zh: `FutureOS 后台服务未启动` / `请重新打开 FutureOS，然后点击重试。`), and the composer footer shows `Sign in or configure a model` / `先登录或配置模型` even though the only failed call is the model-catalogue request. Three different explanations for the same disconnected state are visible at once (`d6-offline-*.png`). `AgentThread.tsx` `shouldShowAgentNotice` shows the yellow notice for any `disconnected`; `agentNotice` maps `kind === "agent_unavailable"` to the “service is not running” copy. Not changed (copy/state UX decision). |
| **I-04** | Low | Recorded only | Status strip screen-reader semantics | Strip has `aria-live="polite"` but no `role="status"` and no `aria-atomic`; it is mounted only when `showStatus` is true; title/detail/disabled-reason are adjacent inline spans with visual margin but no whitespace/comma separator, so `innerText` reads `Stopping…Waiting for…` / `部分完成 · 2 个步骤失败失败步骤已保留…`. Recommend `role="status"` (implicit atomic) and an explicit separator. Verified `role=null` in every D6 run. |
| **I-05** | Low (note) | Recorded only | Disabled primary button contrast in dark theme | Offline primary “Allow once” in dark: text `rgb(29,78,216)` on `rgb(30,58,95)` = **1.72:1** (light: 4.72:1). Disabled controls are exempt from WCAG 1.4.3 and the button carries native `disabled`, so this is a readability note only; the disabled state is still perceivable from color/shape. |
| **I-06** | Info | Recorded only | `receipt: "unknown"` (发送未知) is not reachable on desktop | `executionPresentation` supports `receipt` values `idle/sending/unknown/delivered/refused`, but `AgentThread.tsx` passes `receipt: pendingPrompt ? "sending" : "idle"` and never `unknown`; every desktop D6 run measured `data-receipt="idle"`. The unknown-delivery UI lives in mobile `ComposerDock` (`testID="composer-delivery-unknown"`, `t("chat.executionDeliveryUnknown")`). A native mobile-app capture was not run in this pass; desktop “发送中” (`sending`) was also not sampled. |
| **I-07** | Info (fixture) | Recorded only | Approval title/justification language in English captures | The shared harness fixture `pendingApproval` uses `kind: "shell"` with Chinese `title`/`justification`; `ApprovalPrompt`'s `KIND_I18N` maps `shell_command` (what the real agent emits — `agent/src/rpc/approval/shape.rs`), so the mock falls back to the fixture title `运行 shell 命令` even in English runs and the action payload shows Chinese justification text. This is mock data, not a product i18n regression; a real `shell_command` approval is localized by `KIND_I18N` and covered by `ApprovalPrompt.actions.test.tsx`. |
| **I-08** | Info | Observation | Narrow-width wrapping is healthy | All long D6 copy wraps without horizontal overflow at 760 and 430 px (strip heights grow from 38 px to 58–78 px; `scrollWidth == clientWidth`). Status strip keeps 12 px font in both themes. No truncation of status copy observed. |

## Fixed bug I-01 — minimal product change

**File**: `desktop/src/features/agent/ApprovalPrompt.tsx` (only file changed, 2 lines):

```diff
-      <div className="mt-4 flex items-center justify-between gap-3">
+      <div className="mt-4 flex flex-wrap items-center justify-between gap-3">
...
-        <div className="flex items-center gap-2">
+        <div className="flex flex-wrap items-center gap-2">
```

Why this is sufficient and low risk: the row is purely a layout container for
the Deny / Allow-in-workspace / Allow-once buttons. `flex-wrap` lets the button
group move to a second line when the English labels no longer fit (430 px) and
lets the inner group wrap again at 390 px, without changing labels, handlers,
disabled logic, order or keyboard behavior.

### Before/after on the same scenes (Approval card geometry, CSS px)

| Scene | Viewport / lang / theme | Before | After |
| --- | --- | --- | --- |
| `probe-approval-en-dark-phone` (= `d6-offline-en-dark-phone`) | 430×840, en, dark | row `clientW 332`, `scrollW 402`, `flexWrap nowrap`, h **36**; Allow once `[331..451]` → **53 px past card right (398)**, 21 px past viewport; clipped (see `captures/before-fix/probe-approval-en-dark-phone.png`) | row `clientW 332 = scrollW 332`, `flexWrap wrap`, h **84** (two lines); Deny `[49..131]`, Allow in this workspace `[49..229]`, Allow once `[237..357]` → rightmost 357 inside card inner edge 374; **clippedPx 0** (`captures/probe-approval-en-dark-phone.png`) |
| `probe-approval-zh-light-phone` | 430×840, zh, light | row 332 = 332, h 36; 拒绝 `[49..125]`, 本工作区允许 `[159..269]`, 允许一次 `[277..381]` | identical: h 36, same positions, clipped 0 |
| `probe-approval-en-dark-390` | 390×844, en, dark | (not captured pre-fix; row basis 292 vs buttons 308+ → would overflow) | row `292 = 292`, h **128** (three lines); Deny `[49..131]`, Allow in this workspace `[49..229]`, Allow once `[49..169]`; clipped 0 |
| `probe-approval-zh-light-390` | 390×844, zh, light | (not captured pre-fix) | row `292 = 292`, h **84**; 拒绝 `[49..125]`, 本工作区允许 `[49..159]`, 允许一次 `[167..271]`; clipped 0 |
| `probe-approval-zh-light-narrow` (= `d6-offline-zh-light-narrow`) | 760×820, zh, light | row 438 = 438, h 36; 拒绝 `[273..349]`, 本工作区允许 `[489..599]`, 允许一次 `[607..711]` | identical h 36, same positions (`captures/before-fix/probe-approval-zh-light-narrow.png` vs `captures/probe-approval-zh-light-narrow.png`) |
| `probe-approval-en-dark-desktop` (= `d6-offline-en-dark`) | 1280×860, en, dark | row 734 = 734, h 36; Deny `[385..467]`, Allow in this workspace `[811..991]`, Allow once `[999..1119]` | identical h 36, same positions (`captures/before-fix/d6-offline-en-dark.png` vs `captures/d6-offline-en-dark.png`) |
| `probe-approval-zh-light-desktop` | 1280×860, zh, light | row 734 = 734, h 36; 拒绝 `[385..461]`, 本工作区允许 `[897..1007]`, 允许一次 `[1015..1119]` | identical h 36, same positions |

Enabled-state check after fix (`probe-enabled-approval-en-dark-430.png`):
buttons are enabled and also wrap cleanly inside the 430 px card (two-line
layout visible in the screenshot).

All other scenes were unaffected by the change: the ApprovalPrompt file renders
only the approval card, and same-scene geometry at zh 430/760 and en/zh desktop
is unchanged.

## Regression checks and tests run

| Check | Command | Result |
| --- | --- | --- |
| Desktop tests | `cd desktop && npx vitest run src/features/agent/ApprovalPrompt.test.tsx src/features/agent/ApprovalPrompt.actions.test.tsx src/features/agent/approvalPayload.test.ts src/features/agent/AgentThread.test.tsx` | **4 files / 152 tests passed**, exit 0 (includes all offline-approval / keyboard / action tests) |
| Desktop typecheck | `cd desktop && npx tsc --noEmit` | exit 0 |
| Desktop lint (changed file) | `cd desktop && npx eslint src/features/agent/ApprovalPrompt.tsx` | exit 0 |
| Mobile tests | `cd mobile && npx jest --runInBand src/features/chat/__tests__/ComposerDock.test.ts src/features/chat/__tests__/executionPresentation.test.ts src/components/__tests__/PendingApprovalCard.test.ts src/components/__tests__/approvalState.test.ts` | **4 suites / 91 tests passed**, exit 0 |
| Independent D6 verification | `npx vitest run --config benchmark/tenx/vitest.config.mts tests/d6-execution-presentation.test.tsx` | **1 file / 5 tests passed**, exit 0 |
| Screenshot regression | Before/after captures of the same approval scenes at 430 / 390 / 760 / 1280 px; D4 scenes re-run after the fix | Identical at zh 430 / zh 760 / en 1280 / zh 1280; fixed at en 430; D4 metrics identical |
| Post-change capture UI evidence | `captures/d6-offline-*.png`, `captures/d4-long-*.png`, `captures/probe-*` recaptured from the fixed tree | all 28 audit scenes + 19 probe scenes ran with their assertions passing |

Not run: the full repository screenshot suite (standard scenarios on this
worktree had unrelated pre-existing failures when accidentally triggered
earlier), full desktop workspace lint (scoped eslint on the changed file was
used per the worktree guidance), and native mobile/Tauri builds.

## Reproduce

From the worktree root (after `npm install --no-audit --no-fund`):

```bash
git apply benchmark/tenx/ui/repro/mock-knobs.diff          # temporary harness knobs/fixtures
python3 scripts/screenshots/capture.py serve-desktop --port 5399   # own port; 5299 is the user's
python3 benchmark/tenx/ui/repro/make_scenarios.py          # writes ignored scenarios.d/tenx-ui-audit.json

# D4 (7) and D6 (21) — names are listed in repro/make_scenarios.py
python3 benchmark/tenx/ui/repro/run_capture.py capture-desktop \
  tenx-d4-long-zh-light tenx-d4-long-zh-dark tenx-d4-long-en-light tenx-d4-long-en-dark \
  tenx-d4-long-zh-light-narrow tenx-d4-long-en-dark-narrow tenx-d4-long-zh-light-phone \
  tenx-d6-offline-zh-light tenx-d6-offline-en-dark tenx-d6-offline-zh-light-narrow tenx-d6-offline-en-dark-phone \
  tenx-d6-connecting-zh-light \
  tenx-d6-preview-zh-light tenx-d6-preview-en-dark tenx-d6-preview-zh-light-narrow tenx-d6-preview-en-dark-phone \
  tenx-d6-stopping-zh-light tenx-d6-stopping-en-dark \
  tenx-d6-stop-failed-zh-light tenx-d6-stop-failed-en-dark \
  tenx-d6-partial-zh-light tenx-d6-partial-en-dark tenx-d6-partial-zh-light-narrow tenx-d6-partial-en-dark-phone \
  tenx-d6-stopped-zh-light tenx-d6-stopped-en-dark \
  tenx-d6-failed-zh-light tenx-d6-failed-en-dark

# Optional geometry / contrast / Tab probes
python3 benchmark/tenx/ui/repro/make_probes.py
python3 benchmark/tenx/ui/repro/make_probes2.py
python3 benchmark/tenx/ui/repro/run_capture.py capture-desktop \
  probe-approval-en-dark-phone probe-approval-zh-light-phone probe-approval-en-dark-390 probe-approval-zh-light-390 \
  probe-approval-zh-light-narrow probe-approval-en-dark-desktop probe-approval-zh-light-desktop \
  probe-offline-en-dark-phone-meta probe-offline-en-dark-desktop-meta probe-offline-zh-light-narrow-meta \
  probe-partial-en-dark-meta probe-partial-zh-light-meta probe-failed-en-dark-meta probe-tab-offline-en-dark-desktop \
  probe-header-en-dark-430 probe-header-zh-light-390 probe-header-zh-light-760 probe-header-en-dark-1280 \
  probe-enabled-approval-en-dark-1280 probe-enabled-approval-zh-light-1280 probe-enabled-approval-en-dark-430

# Restore the tree (captures are written to benchmark/tenx/ui/captures/, ignored)
git apply -R benchmark/tenx/ui/repro/mock-knobs.diff
# Remove only the fragments generated above, including the optional probes if run.
scenes=scripts/screenshots/scenarios.d
rm -f "$scenes/tenx-ui-audit.json" "$scenes/tenx-ui-audit-probes.json" "$scenes/tenx-ui-audit-probes2.json"
# stop the harness server started above (the node child pid is printed by serve-desktop)
```

`repro/run_capture.py` is a tiny wrapper that points the checked-in capture
harness at port 5399 (instead of the user's 5299) and writes to
`benchmark/tenx/ui/captures/` on CDP port 9333. The temporary fixture/knob
patch is `repro/mock-knobs.diff`; the generators are the exact scripts used.
`/scripts/screenshots/scenarios.d/*-audit.json` is already git-ignored by the
repository; the two `-probes*.json` fragments were removed after capture.

## Limitations and uncertainties

- **Chrome, not packaged Tauri**: the real React desktop app (including real
  `AgentThread`, `ThreadHeader`, `ApprovalPrompt`, `MessageList`, thread
  projection and virtualization) is rendered in headless Chrome through the
  repository's Vite shot harness. The packaged Tauri WebView, native macOS
  menus/shortcuts and OS-level dark-mode switching were not exercised;
  themes/languages were selected with the harness's `?theme=` / `?lang=`.
- **Mock data**: long/partial/stopped/failed threads are synthetic fixtures;
  offline/connecting/stopping/stop-failed are produced by the mock backend
  knobs in `repro/mock-knobs.diff` (reverted from git). Real network/Agent
  timing may differ (e.g. real stop rejection messages), but the D6 presentation
  mapping is pure and covered by the independent D6 tests.
- **Mobile app not launched**: the 430×840 and 760×820 viewports are the real
  desktop UI at narrow widths — the responsive layout a resized desktop window
  gets — not the React Native mobile app. Mobile D6 behavior (including
  unknown-delivery UI, which desktop cannot reach — I-06) is covered here only
  by mobile unit tests and the D6 mapping test. Native Android/iOS screenshot
  rendering remains unverified in this pass.
- **States not sampled**: `receipt=sending` (in-flight prompt), `receipt=unknown`
  (desktop lacks it), `freshness=loading/error/empty`, archived read-only state,
  approval rule editor open and multi-request approval queue were not part of
  this audit's screenshots (they are covered by unit tests or are not part of
  the D4/D6 surfaces requested).
- **Probe caveat**: contrast ratios are computed from `getComputedStyle` colors
  of the real DOM, not from a pixel sampler; opacity, gradients and backdrop
  blur are not accounted for. The Tab walk covered the approval buttons into
  the next composer control only; the full page tab order was not enumerated.
- **I-07** is a fixture-data artifact (legacy `kind: "shell"`); real agent
  `shell_command` records should localize via `KIND_I18N`, but no real Agent
  approval was exercised here.

## Acceptance

- UI_AUDIT_VERIFIED
- BASELINE_CAPTURED
- ISSUES_RECORDED
- REGRESSION_CHECKED
- TESTS_RUN
- COMMIT_RECORDED
