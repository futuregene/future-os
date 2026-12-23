#!/usr/bin/env python3
"""One-off accessibility/overflow probes for the tenx UI audit (temporary)."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]


def url(query: str) -> str:
    return f"http://localhost:5399/shot/{query}"


APPROVAL = (
    "(() => {"
    " const hint = document.querySelector('[data-offline-hint]');"
    " const sec = hint ? hint.closest('section') : document.querySelector('section');"
    " if (!sec) throw new Error('no approval section');"
    " const sr = sec.getBoundingClientRect();"
    " const btns = [...sec.querySelectorAll('button')];"
    " const row = btns[0]?.parentElement;"
    " const rr = row.getBoundingClientRect();"
    " const cs = getComputedStyle(row);"
    " const right = Math.min(sr.right, window.innerWidth);"
    " const out = { viewport: [window.innerWidth, window.innerHeight], section: { l: Math.round(sr.left), r: Math.round(sr.right), w: Math.round(sr.width) }, row: { w: Math.round(rr.width), scrollW: row.scrollWidth, clientW: row.clientWidth, h: Math.round(rr.height), scrollH: row.scrollHeight, clientH: row.clientHeight, flexWrap: cs.flexWrap, overflowX: cs.overflowX }, buttons: btns.map(b => { const r = b.getBoundingClientRect(); return { t: (b.innerText || '').trim().slice(0, 14), l: Math.round(r.left), r: Math.round(r.right), w: Math.round(r.width), h: Math.round(r.height), disabled: b.disabled, clippedPx: Math.max(0, Math.round(r.right - right)) }; }) };"
    " return JSON.stringify(out);"
    "})()"
)

STATUS_STYLE = (
    "(() => {"
    " const parse = c => { const m = (c || '').match(/[\\d.]+/g) || [0, 0, 0, 1]; return { r: +m[0], g: +m[1], b: +m[2], a: m.length > 3 ? +m[3] : 1 }; };"
    " const lum = p => { const f = v => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }; return 0.2126 * f(p.r) + 0.7152 * f(p.g) + 0.0722 * f(p.b); };"
    " const bgOf = el => { let e = el; while (e) { const p = parse(getComputedStyle(e).backgroundColor); if (p.a > 0.01) return p; e = e.parentElement; } return parse(getComputedStyle(document.body).backgroundColor); };"
    " const ratio = el => { const f = parse(getComputedStyle(el).color); const b = bgOf(el); const l1 = lum(f), l2 = lum(b); return +(((Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)).toFixed(2)); };"
    " const strip = document.querySelector('[data-execution-status]');"
    " if (!strip) throw new Error('no strip');"
    " const spans = [...strip.querySelectorAll(':scope > span')];"
    " const card = strip.closest('.pointer-events-auto') || strip.parentElement;"
    " const dark = document.documentElement.classList.contains('dark');"
    " return JSON.stringify({ dark, lang: document.documentElement.lang, stripBg: getComputedStyle(strip).backgroundColor, stripColor: getComputedStyle(strip).color, role: strip.getAttribute('role'), ariaLive: strip.getAttribute('aria-live'), ariaAtomic: strip.getAttribute('aria-atomic'), spans: spans.map(s => ({ cls: s.className, color: getComputedStyle(s).color, weight: getComputedStyle(s).fontWeight, size: getComputedStyle(s).fontSize, contrast: ratio(s), text: s.innerText.slice(0, 24) })), sentenceGap: spans.length > 1 ? Math.round(spans[1].getBoundingClientRect().left - spans[0].getBoundingClientRect().right) : null });"
    "})()"
)

COMPOSER = (
    "(() => {"
    " const box = document.querySelector('[role=textbox]');"
    " const editable = box ? (box.getAttribute('contenteditable') ?? box.getAttribute('aria-disabled') ?? box.getAttribute('disabled')) : null;"
    " const send = [...document.querySelectorAll('button')].find(b => /发送|Send|停止|Stop/.test(b.getAttribute('aria-label') || ''));"
    " const labels = [...document.querySelectorAll('button')].filter(b => { const r = b.getBoundingClientRect(); return r.width > 0 && r.height > 0; }).map(b => (b.getAttribute('aria-label') || b.innerText || '').trim().split('\\n')[0]).filter(Boolean);"
    " const notices = [...document.querySelectorAll('[role=alert], [role=status]')].map(n => ({ role: n.getAttribute('role'), text: (n.innerText || '').trim().slice(0, 90) }));"
    " const title = [...document.querySelectorAll('header *')].filter(e => e.children.length === 0 && (e.innerText || '').includes('Dopamine')).map(e => { const r = e.getBoundingClientRect(); return { t: e.innerText.trim().slice(0, 40), l: Math.round(r.left), r: Math.round(r.right), top: Math.round(r.top), clipped: e.scrollWidth > e.clientWidth }; });"
    " return JSON.stringify({ editable, boxDisabled: box?.getAttribute('aria-disabled'), send: send ? { label: send.getAttribute('aria-label'), disabled: send.disabled, ariaDisabled: send.getAttribute('aria-disabled') } : null, labels, notices, title, bodyDark: document.documentElement.classList.contains('dark') });"
    "})()"
)

ACTIVE = (
    "(() => { const a = document.activeElement; if (!a) return 'none'; return JSON.stringify({ tag: a.tagName, role: a.getAttribute('role'), label: (a.getAttribute('aria-label') || a.innerText || '').trim().split('\\n')[0].slice(0, 32), disabled: a.disabled ?? null, outline: getComputedStyle(a).outlineStyle + ' ' + getComputedStyle(a).outlineWidth, shadow: getComputedStyle(a).boxShadow.slice(0, 40) }); })()"
)

scenes = {}

scenes["probe-approval-en-dark-phone"] = {
    "url": url("?lang=en&theme=dark&auditOffline=1&settings=skillRecommend:false"),
    "width": 430, "height": 840,
    "steps": [{"wait": 1800}, {"eval": APPROVAL}, {"shot": "probe-approval-en-dark-phone.png"}],
}
scenes["probe-approval-zh-light-phone"] = {
    "url": url("?lang=zh&theme=light&auditOffline=1&settings=skillRecommend:false"),
    "width": 430, "height": 840,
    "steps": [{"wait": 1800}, {"eval": APPROVAL}, {"shot": "probe-approval-zh-light-phone.png"}],
}
scenes["probe-approval-en-dark-390"] = {
    "url": url("?lang=en&theme=dark&auditOffline=1&settings=skillRecommend:false"),
    "width": 390, "height": 844,
    "steps": [{"wait": 1800}, {"eval": APPROVAL}, {"shot": "probe-approval-en-dark-390.png"}],
}
scenes["probe-approval-zh-light-390"] = {
    "url": url("?lang=zh&theme=light&auditOffline=1&settings=skillRecommend:false"),
    "width": 390, "height": 844,
    "steps": [{"wait": 1800}, {"eval": APPROVAL}, {"shot": "probe-approval-zh-light-390.png"}],
}
scenes["probe-approval-zh-light-narrow"] = {
    "url": url("?lang=zh&theme=light&auditOffline=1&settings=skillRecommend:false"),
    "width": 760, "height": 820,
    "steps": [{"wait": 1800}, {"eval": APPROVAL}, {"shot": "probe-approval-zh-light-narrow.png"}],
}
scenes["probe-approval-en-dark-desktop"] = {
    "url": url("?lang=en&theme=dark&auditOffline=1&settings=skillRecommend:false"),
    "width": 1280, "height": 860,
    "steps": [{"wait": 1800}, {"eval": APPROVAL}, {"shot": "probe-approval-en-dark-desktop.png"}],
}
scenes["probe-approval-zh-light-desktop"] = {
    "url": url("?lang=zh&theme=light&auditOffline=1&settings=skillRecommend:false"),
    "width": 1280, "height": 860,
    "steps": [{"wait": 1800}, {"eval": APPROVAL}, {"shot": "probe-approval-zh-light-desktop.png"}],
}
scenes["probe-offline-en-dark-phone-meta"] = {
    "url": url("?lang=en&theme=dark&auditOffline=1&settings=skillRecommend:false"),
    "width": 430, "height": 840,
    "steps": [{"wait": 1800}, {"eval": STATUS_STYLE}, {"eval": COMPOSER}],
}
scenes["probe-offline-en-dark-desktop-meta"] = {
    "url": url("?lang=en&theme=dark&auditOffline=1&settings=skillRecommend:false"),
    "width": 1280, "height": 860,
    "steps": [{"wait": 1800}, {"eval": STATUS_STYLE}, {"eval": COMPOSER}],
}
scenes["probe-offline-zh-light-narrow-meta"] = {
    "url": url("?lang=zh&theme=light&auditOffline=1&settings=skillRecommend:false"),
    "width": 760, "height": 820,
    "steps": [{"wait": 1800}, {"eval": STATUS_STYLE}, {"eval": COMPOSER}],
}
scenes["probe-partial-en-dark-meta"] = {
    "url": url("?lang=en&theme=dark&thread=th_audit_partial&auditUi=partial&settings=skillRecommend:false"),
    "width": 1280, "height": 860,
    "steps": [{"wait": 1800}, {"eval": STATUS_STYLE}],
}
scenes["probe-partial-zh-light-meta"] = {
    "url": url("?lang=zh&theme=light&thread=th_audit_partial&auditUi=partial&settings=skillRecommend:false"),
    "width": 1280, "height": 860,
    "steps": [{"wait": 1800}, {"eval": STATUS_STYLE}],
}
scenes["probe-failed-en-dark-meta"] = {
    "url": url("?lang=en&theme=dark&thread=th_audit_failed&auditUi=failed&settings=skillRecommend:false"),
    "width": 1280, "height": 860,
    "steps": [{"wait": 1800}, {"eval": STATUS_STYLE}],
}

# Keyboard/Tab walk: focus the first approval action button, then press Tab and
# record the focused element each time.
TAB_STEPS = [{"wait": 1800}]
TAB_STEPS.append({"eval": "(() => { const hint = document.querySelector('[data-offline-hint]'); const sec = hint.closest('section'); const first = sec.querySelector('button'); first.focus(); return 'focused: ' + (document.activeElement.innerText || '').trim().slice(0, 20); })()"})
for _ in range(8):
    TAB_STEPS.append({"key": "Tab", "wait": 120})
    TAB_STEPS.append({"eval": ACTIVE})
scenes["probe-tab-offline-en-dark-desktop"] = {
    "url": url("?lang=en&theme=dark&auditOffline=1&settings=skillRecommend:false"),
    "width": 1280, "height": 860,
    "steps": TAB_STEPS,
}

fragment = {"desktop": scenes}
out = ROOT / "scripts/screenshots/scenarios.d/tenx-ui-audit-probes.json"
out.write_text(json.dumps(fragment, ensure_ascii=False, indent=2), encoding="utf-8")
print("wrote", out, len(scenes), "scenes")
