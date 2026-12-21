#!/usr/bin/env python3
"""Build the temporary scripts/screenshots/scenarios.d/tenx-ui-audit.json fragment."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]


def url(query: str) -> str:
    return f"http://localhost:5399/shot/{query}"


LONG_SETUP = (
    "(() => {"
    " const root = document.querySelector('[data-virtualized=\"true\"]');"
    " if (!root) throw new Error('transcript is not virtualized');"
    " const scroller = document.querySelector('[data-chat-scroll]');"
    " const rows = [...document.querySelectorAll('[data-message-id]')];"
    " if (rows.length === 0) throw new Error('no message rows');"
    " const total = scroller.scrollHeight;"
    " const target = Math.round(total * 0.36);"
    " scroller.scrollTop = target;"
    " scroller.dispatchEvent(new Event('scroll', { bubbles: true }));"
    " window.__auditScrollTarget = target;"
    " return JSON.stringify({ scrollHeight: total, clientHeight: scroller.clientHeight, target, rows: rows.length, groups: document.querySelectorAll('[data-virtual-group]').length, top: document.querySelector('[data-virtual-spacer=\"top\"]')?.style.height ?? null, bottom: document.querySelector('[data-virtual-spacer=\"bottom\"]')?.style.height ?? null });"
    "})()"
)

LONG_MEASURE = (
    "(() => {"
    " const scroller = document.querySelector('[data-chat-scroll]');"
    " const box = scroller.getBoundingClientRect();"
    " const rows = [...document.querySelectorAll('[data-message-id]')];"
    " const visible = rows.filter(el => { const r = el.getBoundingClientRect(); const mid = (r.top + r.bottom) / 2; return mid >= box.top && mid <= box.bottom; });"
    " const groups = document.querySelectorAll('[data-virtual-group]').length;"
    " const buttons = [...scroller.querySelectorAll('button, [role=button], a')].filter(el => { const r = el.getBoundingClientRect(); return r.width > 0 && r.height > 0; });"
    " const dark = document.documentElement.classList.contains('dark');"
    " return JSON.stringify({ rows: rows.length, groups, scrollTop: Math.round(scroller.scrollTop), scrollHeight: scroller.scrollHeight, target: window.__auditScrollTarget, visible: visible.map(el => el.dataset.messageId), focusableInScroller: buttons.length, dark, lang: document.documentElement.lang, bodyFont: getComputedStyle(document.body).fontSize });"
    "})()"
)

SIMPLE_QUERY = "?lang={lang}&theme={theme}&thread=th_audit_simple&auditUi=simple&settings=skillRecommend:false&slowStream={slow}"

SEND_PROMPT = (
    "(() => {"
    " const box = document.querySelector('[role=textbox]');"
    " if (!box) throw new Error('no composer textbox');"
    " box.focus(); box.textContent = ''; box.dispatchEvent(new Event('input', { bubbles: true }));"
    " return 'draft cleared';"
    "})()"
)

STATUS = (
    "(() => {"
    " const el = document.querySelector('[data-execution-status]');"
    " if (!el) throw new Error('no execution status strip');"
    " const r = el.getBoundingClientRect();"
    " const buttons = [...el.querySelectorAll('button, a')];"
    " return JSON.stringify({ connection: el.dataset.connection, freshness: el.dataset.freshness, run: el.dataset.run, receipt: el.dataset.receipt, caughtUp: el.dataset.caughtUp, failedItems: el.dataset.failedItems, text: el.innerText, ariaLive: el.getAttribute('aria-live'), role: el.getAttribute('role'), rect: { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }, viewport: { w: window.innerWidth, h: window.innerHeight }, buttons: buttons.length, scrollW: el.scrollWidth, clientW: el.clientWidth });"
    "})()"
)

WAIT_STATUS = (
    "async (pred) => {"
    " const deadline = Date.now() + 15000;"
    " while (Date.now() < deadline) {"
    "  const el = document.querySelector('[data-execution-status]');"
    "  if (el && pred(el)) return true;"
    "  await new Promise(r => setTimeout(r, 100));"
    " }"
    " throw new Error('status condition never met: ' + (document.querySelector('[data-execution-status]')?.innerText ?? 'no strip'));"
    "}"
)

WAIT_RUNNING = (
    "(async () => {"
    " const deadline = Date.now() + 12000;"
    " while (Date.now() < deadline) {"
    "  const el = document.querySelector('[data-execution-status]');"
    "  if (el && el.dataset.freshness === 'preview' && document.querySelector(\"button[aria-label='停止'], button[aria-label='Stop']\")) return el.innerText;"
    "  await new Promise(r => setTimeout(r, 100));"
    " }"
    " throw new Error('run never started: ' + (document.querySelector('[data-execution-status]')?.innerText ?? 'no strip'));"
    "})()"
)

status_scenes = {}


def long_scene(name: str, lang: str, theme: str, width: int, height: int, shot: str) -> None:
    query = f"?lang={lang}&theme={theme}&thread=th_audit_long&auditUi=long&settings=skillRecommend:false"
    status_scenes[name] = {
        "note": "D4 audit: a 30-exchange fixture conversation rendered in the real desktop app; asserts the transcript is virtualized and then scrolls to ~36% of its height.",
        "url": url(query),
        "width": width,
        "height": height,
        "ready": "!!document.querySelector('[data-chat-scroll]') && !!document.querySelector('[data-message-id]')",
        "steps": [
            {"wait": 1800},
            {"eval": LONG_SETUP},
            {"wait": 1000},
            {"eval": LONG_MEASURE},
            {"shot": shot},
        ],
    }


long_scene("tenx-d4-long-zh-light", "zh", "light", 1280, 860, "d4-long-zh-light.png")
long_scene("tenx-d4-long-zh-dark", "zh", "dark", 1280, 860, "d4-long-zh-dark.png")
long_scene("tenx-d4-long-en-light", "en", "light", 1280, 860, "d4-long-en-light.png")
long_scene("tenx-d4-long-en-dark", "en", "dark", 1280, 860, "d4-long-en-dark.png")
long_scene("tenx-d4-long-zh-light-narrow", "zh", "light", 760, 820, "d4-long-zh-light-narrow.png")
long_scene("tenx-d4-long-en-dark-narrow", "en", "dark", 760, 820, "d4-long-en-dark-narrow.png")
long_scene("tenx-d4-long-zh-light-phone", "zh", "light", 430, 840, "d4-long-zh-light-phone.png")

OFFLINE_CHECK = (
    "(() => {"
    " const el = document.querySelector('[data-execution-status]');"
    " if (!el) throw new Error('no status strip offline');"
    " const hint = document.querySelector('[data-offline-hint]');"
    " const approval = hint ? hint.closest('section') : document.querySelector('[data-approval]');"
    " const buttons = approval ? [...approval.querySelectorAll('button')].map(b => ({ label: b.textContent.trim(), disabled: b.disabled, ariaDisabled: b.getAttribute('aria-disabled'), color: getComputedStyle(b).color, bg: getComputedStyle(b).backgroundColor })) : [];"
    " return JSON.stringify({ connection: el.dataset.connection, freshness: el.dataset.freshness, run: el.dataset.run, receipt: el.dataset.receipt, caughtUp: el.dataset.caughtUp, text: el.innerText, approvalOffline: approval ? Boolean(approval.querySelector('[data-offline-hint]')) : null, offlineHint: hint?.innerText ?? null, approvalButtons: buttons, composerDisabled: document.querySelector('form [data-disabled]')?.getAttribute('data-disabled') ?? null, statusRect: (() => { const r = el.getBoundingClientRect(); return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }; })(), viewport: { w: window.innerWidth, h: window.innerHeight }, ariaLive: el.getAttribute('aria-live'), role: el.getAttribute('role') });"
    "})()"
)


def offline_scene(name: str, lang: str, theme: str, width: int, height: int, shot: str) -> None:
    status_scenes[name] = {
        "note": "D6 audit: Agent unreachable while the loaded conversation stays readable (offline cached); also covers the offline approval lock.",
        "url": url(f"?lang={lang}&theme={theme}&auditOffline=1&settings=skillRecommend:false"),
        "width": width,
        "height": height,
        "steps": [
            {"wait": 1800},
            {"eval": OFFLINE_CHECK},
            {"shot": shot},
        ],
    }


offline_scene("tenx-d6-offline-zh-light", "zh", "light", 1280, 860, "d6-offline-zh-light.png")
offline_scene("tenx-d6-offline-en-dark", "en", "dark", 1280, 860, "d6-offline-en-dark.png")
offline_scene("tenx-d6-offline-zh-light-narrow", "zh", "light", 760, 820, "d6-offline-zh-light-narrow.png")
offline_scene("tenx-d6-offline-en-dark-phone", "en", "dark", 430, 840, "d6-offline-en-dark-phone.png")

status_scenes["tenx-d6-connecting-zh-light"] = {
    "note": "D6 audit: the catalogue read is still in flight, so the connection is 'connecting' while the loaded conversation is cached.",
    "url": url("?lang=zh&theme=light&thread=th_audit_simple&auditUi=simple&auditModelsDelay=9000&settings=skillRecommend:false"),
    "steps": [
        {"wait": 1600},
        {"eval": STATUS},
        {"shot": "d6-connecting-zh-light.png"},
    ],
}


def preview_scene(name: str, lang: str, theme: str, width: int, height: int, shot: str) -> None:
    status_scenes[name] = {
        "note": "D6 audit: a reply is streaming (slowStream), so freshness is preview and caughtUp is false.",
        "url": url(SIMPLE_QUERY.format(lang=lang, theme=theme, slow="60000")),
        "width": width,
        "height": height,
        "ready": "!!document.querySelector('[role=textbox]')",
        "steps": [
            {"wait": 1500},
            {"eval": SEND_PROMPT},
            {"wait": 250},
            {"type": "继续核对第三组数据" if lang == "zh" else "Keep checking the third data set"},
            {"wait": 250},
            {"tap": "发送" if lang == "zh" else "Send"},
            {"eval": WAIT_RUNNING},
            {"wait": 600},
            {"eval": STATUS},
            {"shot": shot},
        ],
    }


preview_scene("tenx-d6-preview-zh-light", "zh", "light", 1280, 860, "d6-preview-zh-light.png")
preview_scene("tenx-d6-preview-en-dark", "en", "dark", 1280, 860, "d6-preview-en-dark.png")
preview_scene("tenx-d6-preview-zh-light-narrow", "zh", "light", 760, 820, "d6-preview-zh-light-narrow.png")
preview_scene("tenx-d6-preview-en-dark-phone", "en", "dark", 430, 840, "d6-preview-en-dark-phone.png")

status_scenes["tenx-d6-stopping-zh-light"] = {
    "note": "D6 audit: stop request is in flight (auditAbortDelay holds the confirmation), so the strip shows stopping while the run is still active.",
    "url": url(SIMPLE_QUERY.format(lang="zh", theme="light", slow="90000") + "&auditAbortDelay=8000"),
    "ready": "!!document.querySelector('[role=textbox]')",
    "steps": [
        {"wait": 1500},
        {"eval": SEND_PROMPT},
        {"wait": 250},
        {"type": "继续核对第三组数据"},
        {"wait": 250},
        {"tap": "发送"},
        {"eval": WAIT_RUNNING},
        {"wait": 400},
        {"tap": "停止"},
        {"wait": 500},
        {"eval": STATUS},
        {"shot": "d6-stopping-zh-light.png"},
    ],
}

status_scenes["tenx-d6-stopping-en-dark"] = {
    "note": "D6 audit (English/dark): stop request in flight.",
    "url": url(SIMPLE_QUERY.format(lang="en", theme="dark", slow="90000") + "&auditAbortDelay=8000"),
    "ready": "!!document.querySelector('[role=textbox]')",
    "steps": [
        {"wait": 1500},
        {"eval": SEND_PROMPT},
        {"wait": 250},
        {"type": "Keep checking the third data set"},
        {"wait": 250},
        {"tap": "Send"},
        {"eval": WAIT_RUNNING},
        {"wait": 400},
        {"tap": "Stop"},
        {"wait": 500},
        {"eval": STATUS},
        {"shot": "d6-stopping-en-dark.png"},
    ],
}

status_scenes["tenx-d6-stop-failed-zh-light"] = {
    "note": "D6 audit: the Agent rejects the stop request, so stopFailed stays visible while the run keeps streaming.",
    "url": url(SIMPLE_QUERY.format(lang="zh", theme="light", slow="90000") + "&auditAbortFail=1"),
    "ready": "!!document.querySelector('[role=textbox]')",
    "steps": [
        {"wait": 1500},
        {"eval": SEND_PROMPT},
        {"wait": 250},
        {"type": "继续核对第三组数据"},
        {"wait": 250},
        {"tap": "发送"},
        {"eval": WAIT_RUNNING},
        {"wait": 400},
        {"tap": "停止"},
        {"eval": "(async () => { const end = Date.now() + 8000; while (Date.now() < end) { const el = document.querySelector('[data-execution-status]'); if (el && el.innerText.includes('未能确认停止请求')) return el.innerText; await new Promise(r => setTimeout(r, 100)); } throw new Error('stop-failed never appeared'); })()"},
        {"eval": STATUS},
        {"shot": "d6-stop-failed-zh-light.png"},
    ],
}

status_scenes["tenx-d6-stop-failed-en-dark"] = {
    "note": "D6 audit (English/dark): stop request rejected.",
    "url": url(SIMPLE_QUERY.format(lang="en", theme="dark", slow="90000") + "&auditAbortFail=1"),
    "ready": "!!document.querySelector('[role=textbox]')",
    "steps": [
        {"wait": 1500},
        {"eval": SEND_PROMPT},
        {"wait": 250},
        {"type": "Keep checking the third data set"},
        {"wait": 250},
        {"tap": "Send"},
        {"eval": WAIT_RUNNING},
        {"wait": 400},
        {"tap": "Stop"},
        {"eval": "(async () => { const end = Date.now() + 8000; while (Date.now() < end) { const el = document.querySelector('[data-execution-status]'); if (el && el.innerText.includes('Could not confirm the stop request')) return el.innerText; await new Promise(r => setTimeout(r, 100)); } throw new Error('stop-failed never appeared'); })()"},
        {"eval": STATUS},
        {"shot": "d6-stop-failed-en-dark.png"},
    ],
}


def static_state_scene(name: str, state: str, lang: str, theme: str, width: int, height: int, shot: str, expect: str) -> None:
    status_scenes[name] = {
        "note": f"D6 audit: fixture thread ?auditUi={state}, expected data-run={expect}.",
        "url": url(f"?lang={lang}&theme={theme}&thread=th_audit_{state}&auditUi={state}&settings=skillRecommend:false"),
        "width": width,
        "height": height,
        "ready": "!!document.querySelector('[data-chat-scroll]') && !!document.querySelector('[data-message-id]')",
        "steps": [
            {"wait": 1800},
            {"eval": "(() => { const el = document.querySelector('[data-execution-status]'); if (!el) throw new Error('no execution status strip'); if (el.dataset.run !== '" + expect + "') throw new Error('expected run=" + expect + ", got ' + el.dataset.run + ': ' + el.innerText); const r = el.getBoundingClientRect(); return JSON.stringify({ connection: el.dataset.connection, freshness: el.dataset.freshness, run: el.dataset.run, receipt: el.dataset.receipt, failedItems: el.dataset.failedItems, text: el.innerText, ariaLive: el.getAttribute('aria-live'), role: el.getAttribute('role'), rect: { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }, viewport: { w: window.innerWidth, h: window.innerHeight }, scrollW: el.scrollWidth, clientW: el.clientWidth }); })()"},
            {"shot": shot},
        ],
    }


static_state_scene("tenx-d6-partial-zh-light", "partial", "zh", "light", 1280, 860, "d6-partial-zh-light.png", "partial")
static_state_scene("tenx-d6-partial-en-dark", "partial", "en", "dark", 1280, 860, "d6-partial-en-dark.png", "partial")
static_state_scene("tenx-d6-partial-zh-light-narrow", "partial", "zh", "light", 760, 820, "d6-partial-zh-light-narrow.png", "partial")
static_state_scene("tenx-d6-partial-en-dark-phone", "partial", "en", "dark", 430, 840, "d6-partial-en-dark-phone.png", "partial")
static_state_scene("tenx-d6-stopped-zh-light", "stopped", "zh", "light", 1280, 860, "d6-stopped-zh-light.png", "stopped")
static_state_scene("tenx-d6-stopped-en-dark", "stopped", "en", "dark", 1280, 860, "d6-stopped-en-dark.png", "stopped")
static_state_scene("tenx-d6-failed-zh-light", "failed", "zh", "light", 1280, 860, "d6-failed-zh-light.png", "failed")
static_state_scene("tenx-d6-failed-en-dark", "failed", "en", "dark", 1280, 860, "d6-failed-en-dark.png", "failed")

fragment = {"desktop": status_scenes}
out = ROOT / "scripts/screenshots/scenarios.d/tenx-ui-audit.json"
out.write_text(json.dumps(fragment, ensure_ascii=False, indent=2), encoding="utf-8")
print("wrote", out, len(status_scenes), "scenes")
