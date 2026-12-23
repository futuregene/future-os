#!/usr/bin/env python3
"""Second batch of one-off probes: header layout, enabled approval a11y, focus order."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
def url(q): return f"http://localhost:5399/shot/{q}"

HEADER = (
    "(() => {"
    " const h = document.querySelector('header');"
    " if (!h) return JSON.stringify({ error: 'no header' });"
    " const r = e => { const b = e.getBoundingClientRect(); return { l: Math.round(b.left), r: Math.round(b.right), t: Math.round(b.top), b: Math.round(b.bottom), w: Math.round(b.width) }; };"
    " const title = h.querySelector('.truncate.text-sm');"
    " const ws = h.querySelector('[data-testid=thread-workspace]');"
    " const mach = h.querySelector('[data-testid=thread-machine]');"
    " const items = [...h.querySelectorAll('button')].map(b => ({ label: (b.getAttribute('aria-label') || b.innerText || '').trim().slice(0, 20), ...r(b) }));"
    " const titleOverflow = title ? title.scrollWidth > title.clientWidth : null;"
    " const inside = document.elementFromPoint((ws ? ws.getBoundingClientRect().left + 12 : 0), 24);"
    " const atPoint = [300, 340, 380, 410].map(x => { const e = document.elementFromPoint(x, 24); return { x, tag: e?.tagName, label: (e?.closest('button')?.getAttribute('aria-label') || e?.innerText || '').trim().slice(0, 18) }; });"
    " return JSON.stringify({ vw: window.innerWidth, header: r(h), title: title ? { ...r(title), text: (title.innerText || '').slice(0, 24), overflow: titleOverflow } : null, ws: ws ? { ...r(ws), text: (ws.innerText || '').trim().slice(0, 24) } : null, mach: mach ? { ...r(mach), text: (mach.innerText || '').trim().slice(0, 24) } : null, buttons: items, atY24: atPoint });"
    "})()"
)

ACTIVE = "(() => { const a = document.activeElement; if (!a) return 'none'; const r = a.getBoundingClientRect(); return JSON.stringify({ tag: a.tagName, label: (a.getAttribute('aria-label') || a.innerText || '').trim().split('\\n')[0].slice(0, 26), disabled: a.disabled ?? null, rect: [Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)], outline: getComputedStyle(a).outlineStyle + ' ' + getComputedStyle(a).outlineWidth + ' ' + getComputedStyle(a).outlineColor, shadow: getComputedStyle(a).boxShadow.slice(0, 60) }); })()"

BTN_STYLE = (
    "(() => {"
    " const parse = c => { const m = (c || '').match(/[\\d.]+/g) || [0, 0, 0, 1]; return { r: +m[0], g: +m[1], b: +m[2], a: m.length > 3 ? +m[3] : 1 }; };"
    " const lum = p => { const f = v => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }; return 0.2126 * f(p.r) + 0.7152 * f(p.g) + 0.0722 * f(p.b); };"
    " const bgOf = el => { let e = el; while (e) { const p = parse(getComputedStyle(e).backgroundColor); if (p.a > 0.01) return p; e = e.parentElement; } return { r: 255, g: 255, b: 255, a: 1 }; };"
    " const ratio = el => { const f = parse(getComputedStyle(el).color); const b = bgOf(el); const l1 = lum(f), l2 = lum(b); return +(((Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)).toFixed(2)); };"
    " const hint = document.querySelector('[data-offline-hint]');"
    " const sec = hint ? hint.closest('section') : [...document.querySelectorAll('section')].find(s => /Allow once|允许一次/.test(s.innerText));"
    " if (!sec) return JSON.stringify({ error: 'no approval section' });"
    " const btns = [...sec.querySelectorAll('button')].map(b => ({ label: (b.innerText || '').trim().split('\\n')[0], disabled: b.disabled, color: getComputedStyle(b).color, bg: getComputedStyle(b).backgroundColor, contrast: ratio(b), opacity: getComputedStyle(b).opacity }));"
    " return JSON.stringify({ dark: document.documentElement.classList.contains('dark'), lang: document.documentElement.lang, btns });"
    "})()"
)

scenes = {}
for name, lang, theme, w, h in [
    ("probe-header-en-dark-430", "en", "dark", 430, 840),
    ("probe-header-zh-light-390", "zh", "light", 390, 844),
    ("probe-header-zh-light-760", "zh", "light", 760, 820),
    ("probe-header-en-dark-1280", "en", "dark", 1280, 860),
]:
    scenes[name] = {"url": url(f"?lang={lang}&theme={theme}&auditOffline=1&settings=skillRecommend:false"), "width": w, "height": h,
                    "steps": [{"wait": 1800}, {"eval": HEADER}]}

# enabled approval (no auditOffline): buttons enabled, keyboard focus order.
for name, lang, theme, w, h in [
    ("probe-enabled-approval-en-dark-1280", "en", "dark", 1280, 860),
    ("probe-enabled-approval-zh-light-1280", "zh", "light", 1280, 860),
    ("probe-enabled-approval-en-dark-430", "en", "dark", 430, 840),
]:
    steps = [{"wait": 1800}, {"eval": BTN_STYLE}, {"eval": HEADER}]
    if w == 1280:
        steps.append({"eval": "(() => { const sec = [...document.querySelectorAll('section')].find(s => /Allow once|允许一次/.test(s.innerText)); const b = sec.querySelector('button'); b.focus(); return 'focused first approval button'; })()"})
        for i in range(4):
            steps.append({"eval": ACTIVE})
            steps.append({"key": "Tab", "wait": 150})
    steps.append({"shot": f"{name}.png"})
    scenes[name] = {"url": url(f"?lang={lang}&theme={theme}&settings=skillRecommend:false"), "width": w, "height": h, "steps": steps}

out = ROOT / "scripts/screenshots/scenarios.d/tenx-ui-audit-probes2.json"
out.write_text(json.dumps({"desktop": scenes}, ensure_ascii=False, indent=2), encoding="utf-8")
print("wrote", out, len(scenes), "scenes")
