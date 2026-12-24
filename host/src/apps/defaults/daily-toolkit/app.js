// 常用小工具 app: calculator, notes and pomodoro timer. No inline script (app CSP).

// Run `bun build.mjs` after edits. Remote pages cannot resolve nested JS imports.
import { createLifecycle } from "../shared/app-lifecycle.js";
import { detectRenderBudget } from "../shared/render-budget.js";

const renderBudget = detectRenderBudget();
document.documentElement.dataset.renderTier = renderBudget.coarse
  ? "coarse"
  : renderBudget.narrow
    ? "narrow"
    : "fine";
let lifecycle = null;

const pad2 = (n) => String(n).padStart(2, "0");
const CACHE_KEY = "daily-toolkit:cache";

const ICONS = {
  edit: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 20h4l10.5-10.5a2.1 2.1 0 0 0-3-3L5 17v3zM14 7l3 3" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>',
  trash: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M9 7V4.8h6V7M6.5 7l.8 12.2h9.4L17.5 7M10 11v5M14 11v5" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>',
};

const toastEl = document.getElementById("toast");
const clockEl = document.getElementById("clock");

let toastTimer = null;
function toast(message) {
  if (!toastEl) return;
  toastEl.textContent = message;
  toastEl.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { toastEl.hidden = true; }, 2600);
}

async function api(path, init) {
  const res = await fetch("./api" + path, init);
  // All successful routes return JSON, even if the remote bridge omits Content-Type.
  if (res.ok) return res.json();
  const body = await res.text();
  let message = body.trim();
  try {
    const data = JSON.parse(body);
    message = data?.error || data?.message || message;
  } catch { /* plain-text error */ }
  throw new Error(message || `请求失败（${res.status}）`);
}

// ── Shared cache (notes + stats) ─────────────────────────────────────────

let notes = [];
let stats = null;
let notesLoaded = false;
let notesError = "";
let cacheHydrated = false;

function readCache() {
  try {
    const raw = localStorage.getItem(CACHE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return null;
    return parsed;
  } catch {
    return null;
  }
}

function writeCache() {
  try {
    localStorage.setItem(CACHE_KEY, JSON.stringify({ notes, stats, savedAt: Date.now() }));
  } catch { /* quota or private mode: not fatal */ }
}

function hydrateFromCache() {
  const cached = readCache();
  if (!cached) return;
  if (Array.isArray(cached.notes)) {
    notes = cached.notes.filter((n) => n && typeof n.text === "string" && Number.isFinite(Number(n.id)));
    notesLoaded = true;
    cacheHydrated = true;
  }
  if (cached.stats && typeof cached.stats === "object") stats = cached.stats;
}

// ── Clock ────────────────────────────────────────────────────────────────

const WEEKDAYS = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
let clockTimer = null;

function renderClock() {
  if (!clockEl) return;
  const d = new Date();
  clockEl.textContent = `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${WEEKDAYS[d.getDay()]} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

function startClock() {
  renderClock();
  if (clockTimer) return;
  clockTimer = setInterval(renderClock, 10000);
}

function stopClock() {
  if (clockTimer) { clearInterval(clockTimer); clockTimer = null; }
}

// ── Calculator ───────────────────────────────────────────────────────────

const calcExprEl = document.getElementById("calc-expr");
const calcResultEl = document.getElementById("calc-result");
const calcKeysEl = document.getElementById("calc-keys");
const calcHistoryEl = document.getElementById("calc-history-list");
const calcHistoryClearEl = document.getElementById("calc-history-clear");

const calcState = {
  expr: "",
  lastExpr: "",
  preview: 0,
  evaluated: false,
  error: "",
  history: [],
};

function formatNumber(n) {
  if (Object.is(n, -0)) n = 0;
  if (!Number.isFinite(n)) return "超出范围";
  const rounded = Number(n.toPrecision(12));
  let s = String(rounded);
  if (s.length > 14) {
    s = rounded.toExponential(6).replace(/\.?0+e/, "e");
  }
  return s;
}

function numberToExpr(n) {
  if (Object.is(n, -0)) n = 0;
  return String(Number(n.toPrecision(12)));
}

function displayExpr(raw) {
  return raw.replace(/\*/g, "×").replace(/\//g, "÷").replace(/-/g, "−");
}

function tokenizeCalc(input) {
  const tokens = [];
  let i = 0;
  while (i < input.length) {
    const ch = input[i];
    if (ch === " ") { i++; continue; }
    if (/[0-9.]/.test(ch)) {
      let j = i;
      let dots = 0;
      while (j < input.length && /[0-9.]/.test(input[j])) {
        if (input[j] === ".") dots++;
        j++;
      }
      if (dots > 1) throw new Error("格式有误");
      if (j < input.length && (input[j] === "e" || input[j] === "E")) {
        let k = j + 1;
        if (k < input.length && (input[k] === "+" || input[k] === "-")) k++;
        let digits = 0;
        while (k < input.length && /[0-9]/.test(input[k])) { k++; digits++; }
        if (digits > 0) j = k;
      }
      const num = Number(input.slice(i, j));
      if (!Number.isFinite(num)) throw new Error("数字无效");
      tokens.push({ type: "num", value: num });
      i = j;
    } else if ("+-*/%".includes(ch)) {
      tokens.push({ type: ch });
      i++;
    } else {
      throw new Error("格式有误");
    }
  }
  return tokens;
}

function evaluateExpr(input) {
  const tokens = tokenizeCalc(input);
  if (!tokens.length) throw new Error("格式有误");
  let pos = 0;
  const peek = () => tokens[pos];

  function parseExpr() {
    let v = parseTerm();
    while (peek() && (peek().type === "+" || peek().type === "-")) {
      const op = tokens[pos++].type;
      const rhs = parseTerm();
      v = op === "+" ? v + rhs : v - rhs;
    }
    return v;
  }

  function parseTerm() {
    let v = parseUnary();
    while (peek() && (peek().type === "*" || peek().type === "/")) {
      const op = tokens[pos++].type;
      const rhs = parseUnary();
      if (op === "*") {
        v *= rhs;
      } else {
        if (rhs === 0) throw new Error("不能除以 0");
        v /= rhs;
      }
    }
    return v;
  }

  function parseUnary() {
    if (peek() && peek().type === "-") { pos++; return -parseUnary(); }
    if (peek() && peek().type === "+") { pos++; return parseUnary(); }
    return parsePostfix();
  }

  function parsePostfix() {
    const t = peek();
    if (!t || t.type !== "num") throw new Error("格式有误");
    pos++;
    let v = t.value;
    while (peek() && peek().type === "%") { pos++; v /= 100; }
    return v;
  }

  const result = parseExpr();
  if (pos < tokens.length) throw new Error("格式有误");
  if (!Number.isFinite(result)) throw new Error("结果超出范围");
  return result;
}

function calcPreview() {
  if (calcState.evaluated) return calcState.preview;
  let raw = calcState.expr;
  if (!raw) return 0;
  raw = raw.replace(/[+\-*/]+$/, "");
  if (!raw || raw === "-") return 0;
  while (raw.endsWith(".")) raw = raw.slice(0, -1);
  if (!raw) return 0;
  try {
    return evaluateExpr(raw);
  } catch {
    return null;
  }
}

function renderCalc() {
  const err = calcState.error;
  if (err) {
    calcExprEl.textContent = displayExpr(calcState.expr) || "0";
    calcResultEl.textContent = err;
    calcResultEl.classList.add("error");
    return;
  }
  calcResultEl.classList.remove("error");
  if (calcState.evaluated) {
    calcExprEl.textContent = `${displayExpr(calcState.lastExpr)} =`;
    calcResultEl.textContent = formatNumber(calcState.preview);
  } else {
    calcExprEl.textContent = calcState.expr ? displayExpr(calcState.expr) : "0";
    const preview = calcPreview();
    calcResultEl.textContent = preview === null ? "…" : formatNumber(preview);
  }
}

function calcReset() {
  calcState.expr = "";
  calcState.lastExpr = "";
  calcState.preview = 0;
  calcState.evaluated = false;
  calcState.error = "";
}

function calcClearAll() {
  calcReset();
  renderCalc();
}

function calcBackspace() {
  if (calcState.error) { calcClearAll(); return; }
  if (calcState.evaluated) { calcReset(); renderCalc(); return; }
  calcState.expr = calcState.expr.slice(0, -1);
  renderCalc();
}

function calcDigit(d) {
  if (calcState.error) calcReset();
  if (calcState.evaluated) { calcState.expr = ""; calcState.evaluated = false; calcState.lastExpr = ""; }
  const expr = calcState.expr;
  // avoid leading zeros like 007 (but keep 0.5)
  const segment = expr.split(/[+\-*/%]/).pop();
  if (segment === "0") {
    if (d !== "0") calcState.expr = expr.slice(0, -1) + d;
  } else {
    calcState.expr = expr + d;
  }
  renderCalc();
}

function calcDot() {
  if (calcState.error) calcReset();
  if (calcState.evaluated) { calcState.expr = ""; calcState.evaluated = false; calcState.lastExpr = ""; }
  const expr = calcState.expr;
  const segment = expr.split(/[+\-*/%]/).pop();
  if (segment.includes(".")) return;
  if (segment === "") {
    calcState.expr = expr + "0.";
  } else {
    calcState.expr = expr + ".";
  }
  renderCalc();
}

function calcOperator(op) {
  if (calcState.error) calcReset();
  if (calcState.evaluated) {
    calcState.evaluated = false;
    calcState.lastExpr = "";
  }
  let expr = calcState.expr;
  if (!expr) {
    if (op === "-") { calcState.expr = "-"; renderCalc(); }
    return;
  }
  if (expr.endsWith(".")) expr = expr.slice(0, -1);
  const last = expr[expr.length - 1];
  if ("+-*/".includes(last)) {
    if (expr === "-") {
      if (op !== "-") expr = op;
    } else {
      expr = expr.slice(0, -1) + op;
    }
  } else if (last === "%") {
    expr += op;
  } else {
    expr += op;
  }
  calcState.expr = expr;
  renderCalc();
}

function calcPercent() {
  if (calcState.error) calcReset();
  if (calcState.evaluated) {
    calcState.evaluated = false;
    calcState.lastExpr = "";
  }
  const expr = calcState.expr;
  if (!expr) return;
  const last = expr[expr.length - 1];
  if (/[0-9.]/.test(last)) {
    calcState.expr = expr + "%";
    renderCalc();
  }
}

function calcNegate() {
  if (calcState.error) calcReset();
  if (calcState.evaluated) {
    const value = -(calcState.preview || 0);
    calcState.expr = numberToExpr(value);
    calcState.preview = value;
    calcState.evaluated = false;
    calcState.lastExpr = "";
    renderCalc();
    return;
  }
  const expr = calcState.expr;
  const match = expr.match(/(\d+\.?\d*)$/);
  if (!match) return;
  const start = expr.length - match[1].length;
  const before = expr.slice(0, start);
  if (before.endsWith("-") && (before.length === 1 || /[+\-*/%]/.test(before[before.length - 2]))) {
    calcState.expr = before.slice(0, -1) + match[1];
  } else {
    calcState.expr = before + "-" + match[1];
  }
  renderCalc();
}

function calcEquals() {
  if (calcState.error) calcClearAll();
  if (calcState.evaluated) return;
  let raw = calcState.expr;
  while (raw.endsWith(".")) raw = raw.slice(0, -1);
  raw = raw.replace(/[+\-*/]+$/, "");
  if (!raw || raw === "-") return;
  try {
    const value = evaluateExpr(raw);
    const resultText = formatNumber(value);
    calcState.lastExpr = raw;
    calcState.preview = value;
    calcState.expr = numberToExpr(value);
    calcState.evaluated = true;
    calcState.error = "";
    calcState.history.unshift({ expr: raw, result: resultText, value });
    if (calcState.history.length > 20) calcState.history.length = 20;
    renderCalc();
    renderCalcHistory();
  } catch (err) {
    calcState.error = (err && err.message) || "无法计算";
    renderCalc();
  }
}

function pressCalcKey(key) {
  if (key === "clear") return calcClearAll();
  if (key === "back") return calcBackspace();
  if (key === "=") return calcEquals();
  if (key === "neg") return calcNegate();
  if (key === "%") return calcPercent();
  if (key === ".") return calcDot();
  if (/^[0-9]$/.test(key)) return calcDigit(key);
  if ("+-*/".includes(key) && key.length === 1) return calcOperator(key);
}

function renderCalcHistory() {
  if (!calcHistoryEl) return;
  calcHistoryEl.textContent = "";
  if (!calcState.history.length) {
    const li = document.createElement("li");
    li.className = "history-empty";
    li.textContent = "暂无记录";
    calcHistoryEl.append(li);
    return;
  }
  for (const item of calcState.history) {
    const li = document.createElement("li");
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "history-item";
    btn.title = "点击使用该结果";
    btn.textContent = "";
    const exprSpan = document.createElement("span");
    exprSpan.textContent = `${displayExpr(item.expr)} = `;
    btn.append(exprSpan, document.createTextNode(item.result));
    btn.addEventListener("click", () => {
      calcState.error = "";
      calcState.evaluated = true;
      calcState.lastExpr = item.expr;
      calcState.expr = numberToExpr(item.value);
      calcState.preview = item.value;
      renderCalc();
    });
    li.append(btn);
    calcHistoryEl.append(li);
  }
}

calcKeysEl.addEventListener("click", (e) => {
  const btn = e.target.closest("button[data-key]");
  if (!btn) return;
  pressCalcKey(btn.dataset.key);
  btn.blur();
});

if (calcHistoryClearEl) {
  calcHistoryClearEl.addEventListener("click", () => {
    calcState.history = [];
    renderCalcHistory();
  });
}

document.addEventListener("keydown", (e) => {
  if (e.ctrlKey || e.metaKey || e.altKey) return;
  if (lifecycle && !lifecycle.isActive()) return;
  const target = e.target;
  if (target && typeof target.closest === "function" && target.closest("input, textarea, select, button, a, [contenteditable]")) return;
  const key = e.key;
  if (key === "Escape") { e.preventDefault(); pressCalcKey("clear"); return; }
  if (key === "Backspace") { e.preventDefault(); pressCalcKey("back"); return; }
  if (key === "Enter" || key === "=") { e.preventDefault(); pressCalcKey("="); return; }
  if (/^[0-9]$/.test(key)) { e.preventDefault(); pressCalcKey(key); return; }
  if (key === "." || key === "+" || key === "-" || key === "*" || key === "/" || key === "%") {
    e.preventDefault();
    pressCalcKey(key);
  }
});

// ── Notes ────────────────────────────────────────────────────────────────

const noteFormEl = document.getElementById("note-form");
const noteInputEl = document.getElementById("note-input");
const noteAddBtn = document.getElementById("note-add");
const noteListEl = document.getElementById("note-list");
const noteCountEl = document.getElementById("note-count");
const notesEmptyEl = document.getElementById("notes-empty");
const notesErrorEl = document.getElementById("notes-error");
const todayFocusEl = document.getElementById("today-focus");
const totalFocusEl = document.getElementById("total-focus");

let editingId = null;
let editingText = "";
let addingNote = false;
const busyNotes = new Set();

function parseDate(iso) {
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? null : d;
}

function formatNoteTime(iso) {
  const d = parseDate(iso);
  if (!d) return "";
  const now = new Date();
  const hm = `${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  if (d.toDateString() === now.toDateString()) return `今天 ${hm}`;
  const y = new Date(now);
  y.setDate(now.getDate() - 1);
  if (d.toDateString() === y.toDateString()) return `昨天 ${hm}`;
  const md = `${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`;
  return d.getFullYear() === now.getFullYear() ? `${md} ${hm}` : `${d.getFullYear()}-${md}`;
}

function formatFullTime(iso) {
  const d = parseDate(iso);
  if (!d) return "";
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
}

function renderNotesError() {
  if (!notesErrorEl) return;
  if (!notesError) {
    notesErrorEl.hidden = true;
    notesErrorEl.textContent = "";
  } else {
    notesErrorEl.hidden = false;
    notesErrorEl.textContent = `${notesError}（点击重试）`;
  }
}

function renderNotes() {
  noteListEl.textContent = "";
  if (!notes.length) {
    notesEmptyEl.hidden = false;
    notesEmptyEl.textContent = notesLoaded ? "还没有便签，先记一条吧。" : "正在读取便签…";
  } else {
    notesEmptyEl.hidden = true;
  }

  for (const note of notes) {
    const li = document.createElement("li");
    li.className = "note-item";

    if (editingId === note.id) {
      const wrap = document.createElement("div");
      wrap.className = "note-edit";

      const input = document.createElement("input");
      input.type = "text";
      input.maxLength = 500;
      input.value = editingText;
      input.setAttribute("aria-label", "编辑便签");
      input.addEventListener("input", () => { editingText = input.value; });
      input.addEventListener("keydown", (e) => {
        if (e.key === "Enter") { e.preventDefault(); saveEdit(note.id); }
        else if (e.key === "Escape") { e.preventDefault(); editingId = null; editingText = ""; renderNotes(); }
      });

      const actions = document.createElement("div");
      actions.className = "note-edit-actions";
      const saveBtn = document.createElement("button");
      saveBtn.type = "button";
      saveBtn.className = "btn primary";
      saveBtn.textContent = "保存";
      saveBtn.disabled = busyNotes.has(note.id);
      saveBtn.addEventListener("click", () => saveEdit(note.id));
      const cancelBtn = document.createElement("button");
      cancelBtn.type = "button";
      cancelBtn.className = "btn ghost";
      cancelBtn.textContent = "取消";
      cancelBtn.addEventListener("click", () => { editingId = null; editingText = ""; renderNotes(); });
      actions.append(saveBtn, cancelBtn);

      wrap.append(input, actions);
      li.append(wrap);
      queueMicrotask(() => {
        if (!input.isConnected) return;
        input.focus();
        input.setSelectionRange(input.value.length, input.value.length);
      });
    } else {
      const p = document.createElement("p");
      p.className = "note-text";
      p.textContent = note.text;

      const foot = document.createElement("div");
      foot.className = "note-foot";

      const time = document.createElement("span");
      time.className = "note-time";
      time.textContent = formatNoteTime(note.updatedAt || note.createdAt);
      time.title = formatFullTime(note.updatedAt || note.createdAt);

      const actions = document.createElement("div");
      actions.className = "note-actions";

      const editBtn = document.createElement("button");
      editBtn.type = "button";
      editBtn.className = "icon-btn";
      editBtn.title = "编辑";
      editBtn.setAttribute("aria-label", "编辑便签");
      editBtn.innerHTML = ICONS.edit;
      editBtn.disabled = busyNotes.has(note.id);
      editBtn.addEventListener("click", () => {
        editingId = note.id;
        editingText = note.text;
        renderNotes();
      });

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "icon-btn danger";
      delBtn.title = "删除";
      delBtn.setAttribute("aria-label", "删除便签");
      delBtn.innerHTML = ICONS.trash;
      delBtn.disabled = busyNotes.has(note.id);
      delBtn.addEventListener("click", () => deleteNote(note.id));

      actions.append(editBtn, delBtn);
      foot.append(time, actions);
      li.append(p, foot);
    }
    noteListEl.append(li);
  }
  noteCountEl.textContent = notesLoaded ? `${notes.length} 条` : "—";
}

async function refreshNotes() {
  try {
    const data = await api("/notes");
    notes = Array.isArray(data.notes) ? data.notes : [];
    if (data.stats && typeof data.stats === "object") stats = data.stats;
    notesLoaded = true;
    notesError = "";
    if (editingId !== null && !notes.some((n) => n.id === editingId)) {
      editingId = null;
      editingText = "";
    }
    writeCache();
    renderNotesError();
    renderNotes();
    renderStats();
  } catch (err) {
    notesError = `读取便签失败：${(err && err.message) || "未知错误"}`;
    if (!notes.length) notesEmptyEl.hidden = true;
    renderNotesError();
    renderNotes();
  }
}

function renderStats() {
  if (!stats) {
    todayFocusEl.textContent = "—";
    totalFocusEl.textContent = "—";
    return;
  }
  todayFocusEl.textContent = `${Number(stats.todayCount) || 0} 次 · ${Number(stats.todayMinutes) || 0} 分钟`;
  totalFocusEl.textContent = `${Number(stats.totalCount) || 0} 次 · ${Number(stats.totalMinutes) || 0} 分钟`;
}

async function deleteNote(id) {
  if (busyNotes.has(id)) return;
  busyNotes.add(id);
  renderNotes();
  try {
    await api(`/notes?id=${id}`, { method: "DELETE" });
    notes = notes.filter((n) => n.id !== id);
    if (editingId === id) { editingId = null; editingText = ""; }
    writeCache();
  } catch (err) {
    toast((err && err.message) || "删除便签失败");
  } finally {
    busyNotes.delete(id);
    renderNotes();
  }
}

async function saveEdit(id) {
  const text = editingText.trim();
  if (!text) { toast("便签内容不能为空"); return; }
  if (busyNotes.has(id)) return;
  busyNotes.add(id);
  renderNotes();
  try {
    const data = await api("/notes", {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ id, text }),
    });
    if (data && data.note) {
      notes = [data.note, ...notes.filter((n) => n.id !== id)];
    }
    editingId = null;
    editingText = "";
    notesError = "";
    writeCache();
    renderNotesError();
  } catch (err) {
    toast((err && err.message) || "保存便签失败");
  } finally {
    busyNotes.delete(id);
    renderNotes();
  }
}

noteFormEl.addEventListener("submit", async (e) => {
  e.preventDefault();
  const text = noteInputEl.value.trim();
  if (!text) { noteInputEl.focus(); return; }
  if (addingNote) return;
  addingNote = true;
  noteAddBtn.disabled = true;
  try {
    const data = await api("/notes", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ text }),
    });
    notes = Array.isArray(data.notes) ? data.notes : (data.note ? [data.note, ...notes] : notes);
    notesLoaded = true;
    notesError = "";
    noteInputEl.value = "";
    writeCache();
    renderNotesError();
    renderNotes();
    noteInputEl.focus();
  } catch (err) {
    toast((err && err.message) || "保存便签失败");
  } finally {
    addingNote = false;
    noteAddBtn.disabled = false;
  }
});

notesErrorEl.addEventListener("click", () => {
  if (notesError) refreshNotes();
});

// ── Pomodoro timer ───────────────────────────────────────────────────────

const TIMER_MODES = {
  focus: { label: "专注", minutes: 25, rest: false },
  short: { label: "短休", minutes: 5, rest: true },
  long: { label: "长休", minutes: 15, rest: true },
};

const timerModesEl = document.getElementById("timer-modes");
const timerTimeEl = document.getElementById("timer-time");
const timerStateEl = document.getElementById("timer-state");
const timerProgressEl = document.getElementById("timer-progress");
const timerFillEl = document.getElementById("timer-fill");
const timerToggleEl = document.getElementById("timer-toggle");
const timerResetEl = document.getElementById("timer-reset");

function createTimerState(mode) {
  const total = mode.minutes * 60;
  return {
    total,
    remaining: total,
    running: false,
    paused: false,
    finished: false,
    deadline: 0,
  };
}

const timer = {
  mode: "focus",
  tickId: null,
  modes: Object.fromEntries(
    Object.entries(TIMER_MODES).map(([key, mode]) => [key, createTimerState(mode)]),
  ),
};

function currentTimer() {
  return timer.modes[timer.mode];
}

let audioCtx = null;

function unlockAudio() {
  try {
    if (audioCtx) {
      if (audioCtx.state === "suspended") audioCtx.resume().catch(() => {});
      return;
    }
    const AC = window.AudioContext || window.webkitAudioContext;
    if (AC) {
      audioCtx = new AC();
      if (audioCtx.state === "suspended") audioCtx.resume().catch(() => {});
    }
  } catch {
    audioCtx = null;
  }
}

function beep() {
  if (!audioCtx) return;
  try {
    const now = audioCtx.currentTime;
    for (let i = 0; i < 2; i++) {
      const osc = audioCtx.createOscillator();
      const gain = audioCtx.createGain();
      const start = now + i * 0.38;
      osc.type = "sine";
      osc.frequency.value = 880;
      gain.gain.setValueAtTime(0.0001, start);
      gain.gain.exponentialRampToValueAtTime(0.16, start + 0.02);
      gain.gain.exponentialRampToValueAtTime(0.0001, start + 0.26);
      osc.connect(gain);
      gain.connect(audioCtx.destination);
      osc.start(start);
      osc.stop(start + 0.3);
    }
  } catch { /* audio is optional */ }
}

function formatClock(seconds) {
  const s = Math.max(0, Math.round(seconds));
  return `${pad2(Math.floor(s / 60))}:${pad2(s % 60)}`;
}

function renderTimer() {
  const mode = TIMER_MODES[timer.mode];
  const state = currentTimer();
  timerTimeEl.textContent = formatClock(state.remaining);
  timerTimeEl.classList.toggle("done", state.finished);

  const pct = state.total > 0 ? ((state.total - state.remaining) / state.total) * 100 : 0;
  timerFillEl.style.width = `${Math.max(0, Math.min(100, pct))}%`;
  timerFillEl.classList.toggle("rest", mode.rest);
  timerProgressEl.setAttribute("aria-valuenow", String(Math.round(pct)));

  if (state.running) {
    timerToggleEl.textContent = "暂停";
    timerStateEl.textContent = mode.rest ? "休息中" : "专注中";
  } else if (state.finished) {
    timerToggleEl.textContent = "再来一次";
    timerStateEl.textContent = mode.rest ? "休息结束" : "专注完成";
  } else if (state.paused) {
    timerToggleEl.textContent = "继续";
    timerStateEl.textContent = "已暂停";
  } else {
    timerToggleEl.textContent = "开始";
    timerStateEl.textContent = "准备开始";
  }

  for (const btn of timerModesEl.querySelectorAll(".mode")) {
    const active = btn.dataset.mode === timer.mode;
    btn.classList.toggle("active", active);
    btn.setAttribute("aria-pressed", active ? "true" : "false");
  }
  renderStats();
}

function stopTicker() {
  if (timer.tickId) {
    clearInterval(timer.tickId);
    timer.tickId = null;
  }
}

function anyTimerRunning() {
  return Object.values(timer.modes).some((state) => state.running);
}

function ensureTicker() {
  if (!timer.tickId) timer.tickId = setInterval(timerTick, 250);
}

function persistTimerState() {
  if (lifecycle) lifecycle.save();
}

function timerTick() {
  const now = Date.now();
  for (const [modeKey, state] of Object.entries(timer.modes)) {
    if (!state.running) continue;
    // Keep counting while another page or section hides the app: the deadline
    // decides the remaining time, so throttled timers do not pause the session.
    const left = Math.max(0, Math.ceil((state.deadline - now) / 1000));
    if (left !== state.remaining) {
      state.remaining = left;
      if (modeKey === timer.mode) renderTimer();
    }
    if (left <= 0) finishTimer(modeKey);
  }
  if (!anyTimerRunning()) stopTicker();
}

function startTimer() {
  const state = currentTimer();
  if (state.running) return;
  if (state.remaining <= 0) {
    state.remaining = state.total;
    state.finished = false;
  }
  unlockAudio();
  state.running = true;
  state.paused = false;
  state.deadline = Date.now() + state.remaining * 1000;
  ensureTicker();
  renderTimer();
  persistTimerState();
}

function pauseTimer() {
  const state = currentTimer();
  if (!state.running) return;
  state.remaining = Math.max(0, Math.ceil((state.deadline - Date.now()) / 1000));
  state.running = false;
  state.paused = true;
  state.deadline = 0;
  if (!anyTimerRunning()) stopTicker();
  renderTimer();
  persistTimerState();
}

function finishTimer(modeKey = timer.mode) {
  const state = timer.modes[modeKey];
  if (!state) return;
  state.running = false;
  state.remaining = 0;
  state.finished = true;
  state.paused = false;
  state.deadline = 0;
  if (!anyTimerRunning()) stopTicker();
  if (modeKey === timer.mode) renderTimer();
  persistTimerState();
  beep();
  if (modeKey === "focus") {
    toast("专注完成，休息一下");
    recordSession(TIMER_MODES.focus.minutes);
  } else {
    toast("休息结束，继续加油");
  }
}

function resetTimer() {
  const state = currentTimer();
  state.running = false;
  state.finished = false;
  state.paused = false;
  state.remaining = state.total;
  state.deadline = 0;
  if (!anyTimerRunning()) stopTicker();
  renderTimer();
  persistTimerState();
}

async function recordSession(minutes) {
  try {
    const data = await api("/sessions", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ minutes }),
    });
    if (data && data.stats && typeof data.stats === "object") {
      stats = data.stats;
      writeCache();
      renderStats();
    }
  } catch (err) {
    toast(`专注记录未保存：${(err && err.message) || "未知错误"}`);
  }
}

async function refreshStats() {
  try {
    const data = await api("/stats");
    if (data && data.stats && typeof data.stats === "object") {
      stats = data.stats;
      writeCache();
      renderStats();
    }
  } catch { /* keep the last known stats */ }
}

timerToggleEl.addEventListener("click", () => {
  if (currentTimer().running) pauseTimer();
  else startTimer();
});

timerResetEl.addEventListener("click", resetTimer);

timerModesEl.addEventListener("click", (e) => {
  const btn = e.target.closest("button[data-mode]");
  if (!btn) return;
  const modeKey = btn.dataset.mode;
  if (!TIMER_MODES[modeKey] || modeKey === timer.mode) return;
  // Each mode keeps its own state; switching only changes what is displayed.
  timer.mode = modeKey;
  renderTimer();
  persistTimerState();
});

// ── Visibility / lifecycle ───────────────────────────────────────────────

function setActive(active) {
  if (active) {
    startClock();
    refreshStats();
  } else {
    stopClock();
  }
  if (lifecycle) lifecycle.save();
}

function snapshotState() {
  return {
    calc: {
      expr: calcState.expr,
      lastExpr: calcState.lastExpr,
      preview: calcState.preview,
      evaluated: calcState.evaluated,
      error: calcState.error,
      history: calcState.history.slice(0, 20),
    },
    timer: {
      mode: timer.mode,
      modes: Object.fromEntries(
        Object.entries(timer.modes).map(([modeKey, state]) => {
          let remaining = state.remaining;
          if (state.running && state.deadline) {
            remaining = Math.max(0, Math.ceil((state.deadline - Date.now()) / 1000));
          }
          return [modeKey, {
            total: state.total,
            remaining,
            running: state.running,
            paused: state.paused,
            finished: state.finished,
            deadline: state.running ? state.deadline : 0,
          }];
        }),
      ),
    },
  };
}

function restoreTimerState(modeKey, saved) {
  const mode = TIMER_MODES[modeKey];
  const state = timer.modes[modeKey];
  state.total = Number.isFinite(saved.total) && saved.total > 0 ? saved.total : mode.minutes * 60;
  const savedDeadline = Number.isFinite(saved.deadline) && saved.deadline > 0 ? saved.deadline : 0;
  const wasRunning = Boolean(saved.running) && !saved.finished && !saved.paused;
  let remaining = Number.isFinite(saved.remaining)
    ? Math.max(0, Math.min(state.total, saved.remaining))
    : state.total;
  // A suspended page was saved while the timer was running: its absolute
  // deadline tells how much time passed even if the iframe was unloaded.
  if (wasRunning && savedDeadline) {
    remaining = Math.max(0, Math.min(state.total, Math.ceil((savedDeadline - Date.now()) / 1000)));
  }
  state.remaining = remaining;
  state.finished = Boolean(saved.finished);
  state.paused = Boolean(saved.paused);
  state.running = false;
  state.deadline = 0;
  if (wasRunning) {
    if (state.remaining > 0) {
      state.running = true;
      state.deadline = savedDeadline || Date.now() + state.remaining * 1000;
    } else {
      finishTimer(modeKey);
    }
  } else if (state.remaining < state.total && !state.finished) {
    state.paused = true;
  }
}

function applyState(state) {
  if (!state || typeof state !== "object") return false;
  let restored = false;
  const calc = state.calc;
  if (calc && typeof calc === "object") {
    if (typeof calc.expr === "string") {
      calcState.expr = calc.expr;
      restored = true;
    }
    if (typeof calc.lastExpr === "string") calcState.lastExpr = calc.lastExpr;
    if (Number.isFinite(calc.preview)) calcState.preview = calc.preview;
    calcState.evaluated = Boolean(calc.evaluated);
    calcState.error = typeof calc.error === "string" ? calc.error : "";
    if (Array.isArray(calc.history)) {
      calcState.history = calc.history
        .filter((item) => item
          && typeof item.expr === "string"
          && typeof item.result === "string"
          && Number.isFinite(item.value))
        .slice(0, 20);
    }
  }
  const saved = state.timer;
  if (saved && typeof saved === "object") {
    if (TIMER_MODES[saved.mode]) timer.mode = saved.mode;
    stopTicker();
    const savedModes = saved.modes && typeof saved.modes === "object"
      ? saved.modes
      : TIMER_MODES[saved.mode] ? { [saved.mode]: saved } : null;
    if (savedModes) {
      for (const modeKey of Object.keys(TIMER_MODES)) {
        const entry = savedModes[modeKey];
        if (!entry || typeof entry !== "object") continue;
        restoreTimerState(modeKey, entry);
        restored = true;
      }
      if (anyTimerRunning()) ensureTicker();
    }
    renderTimer();
  }
  return restored;
}

// ── Init ─────────────────────────────────────────────────────────────────

function init() {
  hydrateFromCache();
  lifecycle = createLifecycle({
    storageKey: "workspace",
    saveState: snapshotState,
    restoreState: (state) => {
      applyState(state);
    },
    onSuspend: () => setActive(false),
    onResume: () => setActive(true),
  });
  renderCalc();
  renderCalcHistory();
  renderNotesError();
  renderNotes();
  renderStats();
  renderTimer();
  startClock();
  refreshNotes();
  if (!lifecycle.isActive()) {
    setActive(false);
  }
}

init();
