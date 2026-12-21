#!/usr/bin/env python3
"""Build the tenx UI-fixes scenario fragment (I-02 / I-03 / I-04 / I-05).

Writes scripts/screenshots/scenarios.d/tenx-ui-fixes.json. The scenarios use the
same fixture/knob patch as benchmark/tenx/ui/repro/mock-knobs.diff.
"""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]



def chunked(expr_js: str, var: str = "__tenxFixes") -> list[dict]:
    """Evaluate a JS expression whose JSON result may exceed cdp.mjs's 1200-char
    console truncation; stash it on window and return it in small chunks."""
    steps = [{"eval": f"(() => {{ const __v = {expr_js}; window.{var} = typeof __v === 'string' ? __v : JSON.stringify(__v); return 'CHUNKED:' + window.{var}.length; }})()"}]
    for start in range(0, 6000, 450):
        steps.append({"eval": f"'CHUNK:' + window.{var}.slice({start}, {start + 450})"})
    return steps


def url(query: str) -> str:
    return f"http://localhost:5399/shot/{query}"


# ── I-02: conversation header layout ────────────────────────────────────────
HEADER = r"""(() => {
  const h = document.querySelector('header');
  if (!h) return JSON.stringify({ error: 'no header' });
  const r = e => { const b = e.getBoundingClientRect(); return { l: Math.round(b.left), r: Math.round(b.right), t: Math.round(b.top), b: Math.round(b.bottom), w: Math.round(b.width), h: Math.round(b.height) }; };
  const title = h.querySelector('.truncate.text-sm');
  const badges = ['thread-machine', 'thread-workspace'].map(id => h.querySelector(`[data-testid=${id}]`));
  const badgeInfo = el => {
    if (!el) return null;
    const cs = getComputedStyle(el);
    const inner = el.querySelector('span:last-child');
    const ir = inner ? inner.getBoundingClientRect() : null;
    return { ...r(el), display: cs.display, visibility: cs.visibility, text: (el.innerText || '').trim(), innerTextW: ir ? Math.round(ir.width) : null, innerClientW: inner?.clientWidth ?? null, innerScrollW: inner?.scrollWidth ?? null, truncated: inner ? inner.scrollWidth > inner.clientWidth : null };
  };
  const buttons = [...document.querySelectorAll('button')].map(b => ({ el: b, ...r(b) })).filter(x => x.w > 0 && x.h > 0 && x.t < h.getBoundingClientRect().bottom && x.b > h.getBoundingClientRect().top).map(x => ({ label: (x.el.getAttribute('aria-label') || x.el.innerText || '').trim().slice(0, 24), l: x.l, r: x.r, t: x.t, b: x.b, w: x.w, h: x.h, inHeader: h.contains(x.el), focusable: x.el.tabIndex >= 0 && !x.el.disabled }));
  const overlap = (a, b) => (a && b ? Math.max(0, Math.min(a.r, b.r) - Math.max(a.l, b.l)) * Math.max(0, Math.min(a.b, b.b) - Math.max(a.t, b.t)) : 0);
  const tr = title ? r(title) : null;
  const b1 = badges[0] ? r(badges[0]) : null;
  const b2 = badges[1] ? r(badges[1]) : null;
  // Visible elements painted over the title's or badges' top band.
  const hitBadges = badges.map((el, i) => {
    const rr = el && el.getBoundingClientRect();
    if (!rr || rr.width === 0) return null;
    return [rr.left + 6, rr.left + rr.width / 2, rr.right - 6].map(x => {
      const px = Math.round(x), py = Math.round(rr.top + rr.height / 2);
      const hitEl = document.elementFromPoint(px, py);
      const inside = hitEl && (hitEl === el || el.contains(hitEl));
      const btn = hitEl?.closest('button');
      return { x: px, y: py, insideBadge: Boolean(inside), hit: (hitEl?.getAttribute('aria-label') || hitEl?.innerText || hitEl?.tagName || '').trim().slice(0, 20), hitButton: btn ? (btn.getAttribute('aria-label') || btn.innerText || '').trim().slice(0, 20) : null };
    });
  });
  return JSON.stringify({
    vw: window.innerWidth,
    lang: document.documentElement.lang,
    dark: document.documentElement.classList.contains('dark'),
    header: r(h),
    title: title ? { ...tr, text: (title.innerText || '').slice(0, 48), fullyVisible: title.scrollWidth <= title.clientWidth, clientW: title.clientWidth, scrollW: title.scrollWidth, hidden: tr.w === 0 } : null,
    machine: badgeInfo(badges[0]),
    workspace: badgeInfo(badges[1]),
    titleBadgeOverlap: { machine: overlap(tr, b1), workspace: overlap(tr, b2), badges: overlap(b1, b2) },
    badgeButtonOverlap: buttons.map(b => ({ label: b.label, machine: overlap(b1, b), workspace: overlap(b2, b) })).filter(x => x.machine || x.workspace),
    titleButtonOverlap: tr ? buttons.map(b => ({ label: b.label, overlap: overlap(tr, b) })).filter(x => x.overlap) : [],
    buttons,
    hits: hitBadges,
    focusOrder: buttons.filter(b => b.focusable && b.inHeader).map(b => b.label),
  });
})()"""

# Real Tab walk through the header buttons (keyboard reachability), then the
# next controlled element. Starts from the first header button.
HEADER_TAB = [
    {"eval": "(() => { const h = document.querySelector('header'); const first = [...h.querySelectorAll('button')].find(b => b.tabIndex >= 0 && !b.disabled); if (!first) return 'no header button'; first.focus(); window.__tabLog = []; return 'focused: ' + (first.getAttribute('aria-label') || first.innerText || '').trim(); })()"},
]
for _ in range(4):
    HEADER_TAB.append({"key": "Tab", "wait": 120})
    HEADER_TAB.append({"eval": "(() => { const a = document.activeElement; if (!a) return 'none'; const r = a.getBoundingClientRect(); const label = (a.getAttribute('aria-label') || a.innerText || '').trim().split('\\n')[0].slice(0, 28); const rec = JSON.stringify({ label, tag: a.tagName, l: Math.round(r.left), w: Math.round(r.width), outline: getComputedStyle(a).outlineStyle + ' ' + getComputedStyle(a).outlineWidth }); window.__tabLog.push(rec); return rec; })()"})


def header_scene(name: str, lang: str, theme: str, w: int, h: int, *, long: bool = False, tab: bool = False, shot: bool = True, delay: int = 1800) -> dict:
    if long:
        query = f"?lang={lang}&theme={theme}&thread=th_audit_long&auditUi=long&settings=skillRecommend:false"
    else:
        query = f"?lang={lang}&theme={theme}&auditOffline=1&settings=skillRecommend:false"
    steps = [{"wait": delay}, *chunked(HEADER, "__tenxHeader")]
    if tab:
        steps.extend(HEADER_TAB)
    if shot:
        steps.append({"shot": f"{name}.png"})
    return {"url": url(query), "width": w, "height": h, "steps": steps}


# ── I-04: status strip semantics + geometry ─────────────────────────────────
STATUS = r"""(() => {
  const el = document.querySelector('[data-execution-status]');
  const live = document.querySelector('[role=status][data-execution-status], [data-execution-status]');
  const target = el || live;
  const r = e => { const b = e.getBoundingClientRect(); return { l: Math.round(b.left), r: Math.round(b.right), t: Math.round(b.top), b: Math.round(b.bottom), w: Math.round(b.width), h: Math.round(b.height) }; };
  if (!target) return JSON.stringify({ present: false, roleStatusCount: document.querySelectorAll('[role=status]').length });
  const cs = getComputedStyle(target);
  const spans = [...target.querySelectorAll(':scope > span')];
  const sr = spans.map(s => ({ ...r(s), text: (s.innerText || '').slice(0, 40), cls: s.className }));
  const gaps = [];
  for (let i = 1; i < sr.length; i += 1) {
    const prev = sr[i - 1], cur = sr[i];
    gaps.push({ from: i - 1, to: i, dx: cur.l - prev.r, dy: cur.t - prev.b });
  }
  return JSON.stringify({
    present: true,
    role: target.getAttribute('role'),
    ariaLive: target.getAttribute('aria-live'),
    ariaAtomic: target.getAttribute('aria-atomic'),
    className: target.className,
    dataset: { ...target.dataset },
    textContent: target.textContent,
    innerText: target.innerText,
    textNodesBetweenSpans: (() => { const out = []; for (const n of target.childNodes) { if (n.nodeType === 3 && n.textContent.trim() !== '') out.push(JSON.stringify(n.textContent)); else if (n.nodeType === 3 && n.textContent) out.push('ws:' + JSON.stringify(n.textContent)); } return out; })(),
    spans: sr,
    gaps,
    rect: r(target),
    scrollW: target.scrollWidth,
    clientW: target.clientWidth,
    rectsCount: target.getClientRects().length,
    viewport: { w: window.innerWidth, h: window.innerHeight },
  });
})()"""


def status_scene(name: str, query: str, w: int, h: int, *, shot: bool = True, wait: int = 1800, ready: str | None = None) -> dict:
    steps = [{"wait": wait}, *chunked(STATUS, "__tenxStatus")]
    if shot:
        steps.append({"shot": f"{name}.png"})
    scene = {"url": url(query), "width": w, "height": h, "steps": steps}
    if ready:
        scene["ready"] = ready
    return scene


# ── I-05: approval button colors / contrast ────────────────────────────────
BTN_STYLE = r"""(() => {
  const parse = c => { const m = (c || '').match(/[\d.]+/g) || [0, 0, 0, 1]; return { r: +m[0], g: +m[1], b: +m[2], a: m.length > 3 ? +m[3] : 1 }; };
  const lum = p => { const f = v => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); }; return 0.2126 * f(p.r) + 0.7152 * f(p.g) + 0.0722 * f(p.b); };
  const blend = (fg, bg) => ({ r: fg.r * fg.a + bg.r * (1 - fg.a), g: fg.g * fg.a + bg.g * (1 - fg.a), b: fg.b * fg.a + bg.b * (1 - fg.a), a: 1 });
  const bgOf = el => { let e = el; while (e) { const p = parse(getComputedStyle(e).backgroundColor); if (p.a > 0.01) return p; e = e.parentElement; } return { r: 255, g: 255, b: 255, a: 1 }; };
  const ratioOf = (f, b) => { const l1 = lum(f), l2 = lum(b); return +(((Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)).toFixed(2)); };
  const hint = document.querySelector('[data-offline-hint]');
  const sec = hint ? hint.closest('section') : [...document.querySelectorAll('section')].find(s => /Allow once|允许一次/.test(s.innerText));
  if (!sec) return JSON.stringify({ error: 'no approval section' });
  const parse2 = c => { const m = (c || '').match(/[\d.]+/g) || [0, 0, 0, 1]; return { r: +m[0], g: +m[1], b: +m[2], a: m.length > 3 ? +m[3] : 1 }; };
  const btns = [...sec.querySelectorAll('button')].map(b => {
    const cs = getComputedStyle(b);
    const fg = parse2(cs.color), bg = bgOf(b);
    const op = +cs.opacity;
    // Effective colors after the button's own opacity is composited over the
    // surface behind it (approximation: uses the resolved opaque background).
    const effFg = op < 1 ? blend({ ...fg, a: fg.a * op }, bg) : fg;
    const effBg = op < 1 ? blend({ ...bg, a: bg.a * op }, parse2(getComputedStyle(sec).backgroundColor)) : bg;
    return { label: (b.innerText || '').trim().split('\n')[0], disabled: b.disabled, color: cs.color, bg: cs.backgroundColor, opacity: cs.opacity, contrast: ratioOf(fg, bg), effectiveContrast: ratioOf(effFg, effBg) };
  });
  return JSON.stringify({ dark: document.documentElement.classList.contains('dark'), lang: document.documentElement.lang, vw: window.innerWidth, btns });
})()"""


# ── I-03: duplicate / misleading offline notices ───────────────────────────
NOTICES = r"""(() => {
  const strip = document.querySelector('[data-execution-status]');
  const yellow = [...document.querySelectorAll('div')].find(d => /bg-warning-soft/.test(d.className || '') && /Retry|重试/.test(d.innerText || ''));
  const statuses = [...document.querySelectorAll('[role=status], [role=alert]')].map(n => ({ role: n.getAttribute('role'), hidden: n.classList.contains('sr-only'), text: (n.innerText || '').trim().slice(0, 160) })).filter(x => x.text);
  const composerStatuses = [...document.querySelectorAll('form [role=status]')].map(n => (n.innerText || '').trim()).filter(Boolean);
  return JSON.stringify({
    strip: strip ? { text: (strip.innerText || '').trim().slice(0, 160), role: strip.getAttribute('role') } : null,
    yellowNotice: yellow ? (yellow.innerText || '').replace(/\n+/g, ' | ').trim() : null,
    composerStatuses,
    statuses,
  });
})()"""


scenes: dict[str, dict] = {}

# I-02: full matrix 4 widths x zh/en x light/dark (offline thread: machine +
# workspace badges and the usage/terminal buttons are all present).
for w, h in [(390, 844), (430, 840), (760, 820), (1280, 860)]:
    for lang in ("zh", "en"):
        for theme in ("light", "dark"):
            name = f"fix-header-{lang}-{theme}-{w}"
            scenes[name] = header_scene(name, lang, theme, w, h)

# Long-title D4 fixture at narrow widths (title truncation with badges).
for w, h in [(430, 840), (760, 820)]:
    for lang, theme in [("zh", "light"), ("en", "dark")]:
        name = f"fix-header-long-{lang}-{theme}-{w}"
        scenes[name] = header_scene(name, lang, theme, w, h, long=True)

# Keyboard walk through the header (desktop + phone, both languages).
for w, h, lang, theme in [(1280, 860, "en", "light"), (430, 840, "en", "dark"), (1280, 860, "zh", "light"), (430, 840, "zh", "light")]:
    name = f"fix-header-tab-{lang}-{theme}-{w}"
    scenes[name] = header_scene(name, lang, theme, w, h, tab=True, shot=False)

# I-04: status strip semantics + geometry in representative states.
STATUS_CASES = [
    ("offline", "?lang={lang}&theme={theme}&auditOffline=1&settings=skillRecommend:false", 1280, 860),
    ("partial", "?lang={lang}&theme={theme}&thread=th_audit_partial&auditUi=partial&settings=skillRecommend:false", 1280, 860),
    ("stopped", "?lang={lang}&theme={theme}&thread=th_audit_stopped&auditUi=stopped&settings=skillRecommend:false", 1280, 860),
]
for state, q, w, h in STATUS_CASES:
    for lang, theme in [("zh", "light"), ("en", "dark")]:
        name = f"fix-status-{state}-{lang}-{theme}-{w}"
        ready = None if state == "offline" else "!!document.querySelector('[data-chat-scroll]') && !!document.querySelector('[data-message-id]')"
        scenes[name] = status_scene(name, q.format(lang=lang, theme=theme), w, h, ready=ready)
for lang, theme in [("en", "dark"), ("zh", "light")]:
    for w, h in [(430, 840), (760, 820)]:
        name = f"fix-status-offline-{lang}-{theme}-{w}"
        scenes[name] = status_scene(name, f"?lang={lang}&theme={theme}&auditOffline=1&settings=skillRecommend:false", w, h)
        name = f"fix-status-partial-{lang}-{theme}-{w}"
        scenes[name] = status_scene(name, f"?lang={lang}&theme={theme}&thread=th_audit_partial&auditUi=partial&settings=skillRecommend:false", w, h, ready="!!document.querySelector('[data-chat-scroll]') && !!document.querySelector('[data-message-id]')")

# Idle/healthy state: the live region must be present but visually silent.
for lang, theme in [("en", "light"), ("zh", "dark")]:
    name = f"fix-status-idle-{lang}-{theme}-1280"
    scenes[name] = status_scene(name, f"?lang={lang}&theme={theme}&settings=skillRecommend:false", 1280, 860)
    name = f"fix-status-idle-{lang}-{theme}-430"
    scenes[name] = status_scene(name, f"?lang={lang}&theme={theme}&settings=skillRecommend:false", 430, 840)

# Preview / stopping states (dynamic): measure only, plus a phone preview shot.
SEND_PROMPT = "(() => { const box = document.querySelector('[role=textbox]'); box.focus(); box.textContent = ''; box.dispatchEvent(new Event('input', { bubbles: true })); return 'draft cleared'; })()"
WAIT_RUNNING = "(async () => { const deadline = Date.now() + 12000; while (Date.now() < deadline) { const el = document.querySelector('[data-execution-status]'); if (el && el.dataset.freshness === 'preview' && document.querySelector(\"button[aria-label='停止'], button[aria-label='Stop']\")) return el.innerText; await new Promise(r => setTimeout(r, 100)); } throw new Error('run never started: ' + (document.querySelector('[data-execution-status]')?.innerText ?? 'no strip')); })()"
for lang, theme, w, h in [("en", "dark", 430, 840), ("zh", "light", 1280, 860)]:
    name = f"fix-status-preview-{lang}-{theme}-{w}"
    text = "继续核对第三组数据" if lang == "zh" else "Keep checking the third data set"
    send = "发送" if lang == "zh" else "Send"
    scenes[name] = {
        "url": url(f"?lang={lang}&theme={theme}&thread=th_audit_simple&auditUi=simple&settings=skillRecommend:false&slowStream=60000"),
        "width": w, "height": h,
        "ready": "!!document.querySelector('[role=textbox]')",
        "steps": [
            {"wait": 1500}, {"eval": SEND_PROMPT}, {"wait": 250}, {"type": text}, {"wait": 250},
            {"tap": send}, {"eval": WAIT_RUNNING}, {"wait": 600}, *chunked(STATUS, "__tenxStatus"), {"shot": f"{name}.png"},
        ],
    }

# I-05: approval buttons disabled (offline) + enabled reference, light/dark.
for lang, theme in [("zh", "light"), ("en", "dark"), ("en", "light"), ("zh", "dark")]:
    for w, h in [(1280, 860), (430, 840)]:
        name = f"fix-approval-offline-{lang}-{theme}-{w}"
        scenes[name] = {
            "url": url(f"?lang={lang}&theme={theme}&auditOffline=1&settings=skillRecommend:false"),
            "width": w, "height": h,
            "steps": [{"wait": 1800}, {"eval": BTN_STYLE}, {"shot": f"{name}.png"}],
        }
        name = f"fix-approval-enabled-{lang}-{theme}-{w}"
        scenes[name] = {
            "url": url(f"?lang={lang}&theme={theme}&settings=skillRecommend:false"),
            "width": w, "height": h,
            "steps": [{"wait": 1800}, {"eval": BTN_STYLE}, {"shot": f"{name}.png"}],
        }

# I-03: duplicate offline notices (desktop + phone, zh/en, light/dark).
for lang, theme in [("en", "dark"), ("zh", "light")]:
    for w, h in [(1280, 860), (430, 840)]:
        name = f"fix-notices-offline-{lang}-{theme}-{w}"
        scenes[name] = {
            "url": url(f"?lang={lang}&theme={theme}&auditOffline=1&settings=skillRecommend:false"),
            "width": w, "height": h,
            "steps": [{"wait": 1800}, {"eval": NOTICES}, {"shot": f"{name}.png"}],
        }

fragment = {"desktop": scenes}
out = ROOT / "scripts/screenshots/scenarios.d/tenx-ui-fixes.json"
out.write_text(json.dumps(fragment, ensure_ascii=False, indent=2), encoding="utf-8")
print("wrote", out, len(scenes), "scenes")
