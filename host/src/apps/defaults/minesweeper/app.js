// Run `bun build.mjs` after edits. Remote pages cannot resolve nested JS imports.
import { appIsActive, createLifecycle } from "../shared/app-lifecycle.js";
import { createRenderLoop, detectRenderBudget } from "../shared/render-budget.js";

const LEVELS = {
  beginner: { name: "初级", cols: 9, rows: 9, mines: 10, maxCell: 46 },
  intermediate: { name: "中级", cols: 16, rows: 16, mines: 40, maxCell: 34 },
  expert: { name: "高级", cols: 30, rows: 16, mines: 99, maxCell: 26 },
};

const DEFAULTS_HINT = "左键翻开 · 右键插旗 · 双击数字快速展开";

const MINE_SVG =
  '<svg viewBox="0 0 24 24" aria-hidden="true"><g stroke="currentColor" stroke-width="2" stroke-linecap="round">' +
  '<path d="M12 2v4M12 18v4M2 12h4M18 12h4M5 5l2.8 2.8M16.2 16.2L19 19M19 5l-2.8 2.8M7.8 16.2L5 19"/>' +
  '</g><circle cx="12" cy="12" r="5" fill="currentColor"/>' +
  '<circle cx="10.2" cy="10.2" r="1.3" fill="var(--mine-shine, #fff)" opacity="0.85"/></svg>';

const FLAG_SVG =
  '<svg viewBox="0 0 24 24" aria-hidden="true">' +
  '<path d="M7 4v16" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/>' +
  '<path d="M7 5l10 4-10 4z" fill="currentColor"/>' +
  '<path d="M4 20h11" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/></svg>';

const boardEl = document.getElementById("board");
const wrapEl = document.getElementById("board-wrap");
const mineCountEl = document.getElementById("mine-count");
const timerEl = document.getElementById("timer");
const statusEl = document.getElementById("status");
const resetEl = document.getElementById("reset");
const faceMouthEl = document.getElementById("face-mouth");
const subtitleEl = document.getElementById("subtitle");
const levelButtons = Array.from(document.querySelectorAll(".level"));
const confettiCanvas = document.getElementById("confetti");
const confettiCtx = confettiCanvas ? confettiCanvas.getContext("2d") : null;

let levelKey = "intermediate";
let cfg = LEVELS[levelKey];
let bestScores = {};

let mine = new Uint8Array(0);
let adj = new Uint8Array(0);
let revealed = new Uint8Array(0);
let flagged = new Uint8Array(0);
let cells = [];
let started = false;
let over = false;
let won = false;
let revealedCount = 0;
let flagCount = 0;
let exploded = -1;

let elapsedMs = 0;
let since = null;
let tickId = null;
const renderBudget = detectRenderBudget();
let appActive = appIsActive();
let resizeQueued = false;

let confettiLoop = null;
let confettiPieces = [];
let confettiStart = 0;
let confettiDuration = 0;
let confettiSize = { w: 0, h: 0 };

function pad3(n) {
  return String(Math.max(0, Math.min(999, Math.floor(n)))).padStart(3, "0");
}

function formatBest(seconds) {
  if (typeof seconds !== "number") return "最佳 —";
  return "最佳 " + seconds + " 秒";
}

function setStatus(text, tone) {
  statusEl.textContent = text;
  if (tone) statusEl.dataset.tone = tone;
  else delete statusEl.dataset.tone;
}

function setFace(kind) {
  resetEl.dataset.face = kind;
  if (kind === "lost") {
    faceMouthEl.setAttribute("d", "M8.2 17.2 Q12 12.6 15.8 17.2");
  } else if (kind === "won") {
    faceMouthEl.setAttribute("d", "M7.6 13.6 Q12 19.6 16.4 13.6");
  } else {
    faceMouthEl.setAttribute("d", "M8 14.5 Q12 18.5 16 14.5");
  }
}

function updateMineCounter() {
  const left = cfg.mines - flagCount;
  mineCountEl.textContent = left < 0 ? "-" + pad3(-left) : pad3(left);
}

function updateTimerDisplay() {
  const total = currentElapsed();
  const text = pad3(total / 1000);
  if (timerEl.textContent !== text) timerEl.textContent = text;
}

function currentElapsed() {
  return elapsedMs + (since === null ? 0 : performance.now() - since);
}

function tick() {
  updateTimerDisplay();
}

function startInterval() {
  if (tickId !== null) return;
  tickId = setInterval(tick, 200);
}

function stopInterval() {
  if (tickId !== null) {
    clearInterval(tickId);
    tickId = null;
  }
}

function beginTimer() {
  if (since !== null) return;
  since = performance.now();
  startInterval();
}

function pauseTimer() {
  if (since === null) return;
  elapsedMs += performance.now() - since;
  since = null;
  stopInterval();
  updateTimerDisplay();
}

function resumeTimer() {
  if (!started || over || since !== null || !appActive) return;
  since = performance.now();
  startInterval();
}

function stopTimer() {
  pauseTimer();
}

function neighborsOf(index) {
  const r = Math.floor(index / cfg.cols);
  const c = index % cfg.cols;
  const out = [];
  for (let dr = -1; dr <= 1; dr++) {
    for (let dc = -1; dc <= 1; dc++) {
      if (dr === 0 && dc === 0) continue;
      const nr = r + dr;
      const nc = c + dc;
      if (nr < 0 || nr >= cfg.rows || nc < 0 || nc >= cfg.cols) continue;
      out.push(nr * cfg.cols + nc);
    }
  }
  return out;
}

function placeMines(safeIndex) {
  const total = cfg.cols * cfg.rows;
  const safe = new Set([safeIndex, ...neighborsOf(safeIndex)]);
  const pool = [];
  for (let i = 0; i < total; i++) {
    if (!safe.has(i)) pool.push(i);
  }
  if (pool.length < cfg.mines) {
    pool.length = 0;
    for (let i = 0; i < total; i++) if (i !== safeIndex) pool.push(i);
  }
  for (let i = 0; i < cfg.mines; i++) {
    const j = i + Math.floor(Math.random() * (pool.length - i));
    const tmp = pool[i];
    pool[i] = pool[j];
    pool[j] = tmp;
    mine[pool[i]] = 1;
  }
  for (let i = 0; i < total; i++) {
    if (mine[i]) continue;
    let count = 0;
    for (const nb of neighborsOf(i)) count += mine[nb];
    adj[i] = count;
  }
}

function buildBoard() {
  boardEl.style.setProperty("--cols", String(cfg.cols));
  boardEl.textContent = "";
  cells = [];
  const frag = document.createDocumentFragment();
  const total = cfg.cols * cfg.rows;
  for (let i = 0; i < total; i++) {
    const el = document.createElement("div");
    el.className = "cell";
    el.dataset.index = String(i);
    el.setAttribute("role", "gridcell");
    el.setAttribute("aria-label", "未翻开");
    frag.appendChild(el);
    cells.push(el);
  }
  boardEl.appendChild(frag);
  fitBoard();
}

function updateCell(index) {
  const el = cells[index];
  const r = Math.floor(index / cfg.cols) + 1;
  const c = (index % cfg.cols) + 1;
  let cls = "cell";
  let html = "";
  let label = "未翻开";

  if (revealed[index]) {
    cls += " open";
    if (mine[index]) {
      cls += " mine";
      if (index === exploded) cls += " exploded";
      html = MINE_SVG;
      label = "地雷";
    } else {
      const n = adj[index];
      if (n > 0) {
        cls += " n" + n;
        html = String(n);
        label = n + " 颗相邻雷";
      } else {
        label = "空白";
      }
    }
  } else if (flagged[index]) {
    cls += " flagged";
    html = FLAG_SVG;
    label = "已插旗";
    if (over && !won && !mine[index]) {
      cls += " wrong";
      label = "标记错误";
    }
  } else if (over && !won && mine[index]) {
    cls += " open mine";
    html = MINE_SVG;
    label = "地雷";
  }

  el.className = cls;
  el.innerHTML = html;
  el.setAttribute("aria-label", label);
  el.setAttribute("aria-rowindex", String(r));
  el.setAttribute("aria-colindex", String(c));
}

function newGame(nextLevel) {
  if (nextLevel && LEVELS[nextLevel]) levelKey = nextLevel;
  cfg = LEVELS[levelKey];
  stopTimer();
  stopCelebration();
  elapsedMs = 0;
  since = null;
  started = false;
  over = false;
  won = false;
  revealedCount = 0;
  flagCount = 0;
  exploded = -1;

  const total = cfg.cols * cfg.rows;
  mine = new Uint8Array(total);
  adj = new Uint8Array(total);
  revealed = new Uint8Array(total);
  flagged = new Uint8Array(total);

  updateMineCounter();
  timerEl.textContent = "000";
  setFace("playing");
  setStatus(DEFAULTS_HINT);
  subtitleEl.textContent = cfg.name + " · " + cfg.cols + " × " + cfg.rows + " · " + cfg.mines + " 颗雷";

  for (const btn of levelButtons) {
    const on = btn.dataset.level === levelKey;
    btn.classList.toggle("active", on);
    btn.setAttribute("aria-pressed", on ? "true" : "false");
  }

  buildBoard();
}

function snapshotGame() {
  return {
    levelKey,
    elapsedMs: currentElapsed(),
    started,
    over,
    won,
    mine: Array.from(mine),
    adj: Array.from(adj),
    revealed: Array.from(revealed),
    flagged: Array.from(flagged),
    flagCount,
    revealedCount,
    exploded,
  };
}

function restoreGame(state) {
  if (!state || typeof state !== "object" || !LEVELS[state.levelKey]) return false;
  const nextCfg = LEVELS[state.levelKey];
  const total = nextCfg.cols * nextCfg.rows;
  const validBytes = (value) => Array.isArray(value)
    && value.length === total
    && value.every((entry) => entry === 0 || entry === 1);
  if (!validBytes(state.mine) || !validBytes(state.adj) || !validBytes(state.revealed) || !validBytes(state.flagged)) {
    return false;
  }
  levelKey = state.levelKey;
  cfg = nextCfg;
  stopTimer();
  stopCelebration();
  elapsedMs = Number.isFinite(state.elapsedMs) ? Math.max(0, state.elapsedMs) : 0;
  since = null;
  started = Boolean(state.started);
  over = Boolean(state.over);
  won = Boolean(state.won);
  mine = Uint8Array.from(state.mine);
  adj = Uint8Array.from(state.adj);
  revealed = Uint8Array.from(state.revealed);
  flagged = Uint8Array.from(state.flagged);
  flagCount = Number.isFinite(state.flagCount) ? state.flagCount : 0;
  revealedCount = Number.isFinite(state.revealedCount) ? state.revealedCount : 0;
  exploded = Number.isInteger(state.exploded) ? state.exploded : -1;
  updateMineCounter();
  updateTimerDisplay();
  subtitleEl.textContent = cfg.name + " · " + cfg.cols + " × " + cfg.rows + " · " + cfg.mines + " 颗雷";
  for (const btn of levelButtons) {
    const on = btn.dataset.level === levelKey;
    btn.classList.toggle("active", on);
    btn.setAttribute("aria-pressed", on ? "true" : "false");
  }
  buildBoard();
  for (let i = 0; i < cells.length; i++) updateCell(i);
  if (won) {
    const seconds = Math.max(1, Math.floor(elapsedMs / 1000));
    setFace("won");
    setStatus("通关！用时 " + seconds + " 秒", "win");
  } else if (over) {
    setFace("lost");
    setStatus("踩到雷了，点笑脸或换一局重来", "lose");
  } else {
    setFace("playing");
    setStatus(DEFAULTS_HINT);
    if (started && appActive) resumeTimer();
  }
  return true;
}

function floodReveal(startIndex) {
  const stack = [startIndex];
  while (stack.length) {
    const i = stack.pop();
    if (revealed[i] || flagged[i]) continue;
    revealed[i] = 1;
    revealedCount++;
    updateCell(i);
    if (mine[i]) continue;
    if (adj[i] === 0) {
      for (const nb of neighborsOf(i)) {
        if (!revealed[nb] && !flagged[nb]) stack.push(nb);
      }
    }
  }
}

function revealCell(index) {
  if (over || revealed[index] || flagged[index]) return;
  if (!started) {
    started = true;
    placeMines(index);
    if (appActive) beginTimer();
  }
  if (mine[index]) {
    loseGame(index);
    return;
  }
  floodReveal(index);
  if (revealedCount === cfg.cols * cfg.rows - cfg.mines) {
    winGame();
  }
}

function toggleFlag(index) {
  if (over || revealed[index]) return;
  if (flagged[index]) {
    flagged[index] = 0;
    flagCount--;
  } else {
    flagged[index] = 1;
    flagCount++;
  }
  updateMineCounter();
  updateCell(index);
}

function chord(index) {
  if (over || !started || !revealed[index] || mine[index] || adj[index] === 0) return;
  let flags = 0;
  let hidden = 0;
  for (const nb of neighborsOf(index)) {
    if (flagged[nb]) flags++;
    else if (!revealed[nb]) hidden++;
  }
  if (flags !== adj[index] || hidden === 0) return;
  for (const nb of neighborsOf(index)) {
    if (!flagged[nb] && !revealed[nb]) {
      revealCell(nb);
      if (over) return;
    }
  }
}

function loseGame(hitIndex) {
  over = true;
  exploded = hitIndex;
  stopTimer();
  revealed[hitIndex] = 1;
  updateCell(hitIndex);
  for (let i = 0; i < cells.length; i++) {
    if (i === hitIndex) continue;
    if (mine[i] && !flagged[i]) updateCell(i);
    else if (flagged[i] && !mine[i]) updateCell(i);
  }
  setFace("lost");
  setStatus("踩到雷了，点笑脸或换一局重来", "lose");
}

function winGame() {
  over = true;
  won = true;
  stopTimer();
  for (let i = 0; i < cells.length; i++) {
    if (mine[i] && !flagged[i]) {
      flagged[i] = 1;
      flagCount++;
      updateCell(i);
    } else if (revealed[i]) {
      updateCell(i);
    }
  }
  updateMineCounter();
  setFace("won");
  const seconds = Math.max(1, Math.floor(elapsedMs / 1000));
  setStatus("通关！用时 " + seconds + " 秒", "win");
  celebrate();
  submitScore(levelKey, seconds);
}

function prefersReducedMotion() {
  return renderBudget.reducedMotion
    || (typeof window.matchMedia === "function" && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
}

function stopCelebration() {
  if (confettiLoop) confettiLoop.stop();
  confettiPieces = [];
  if (confettiCtx && confettiCanvas) {
    confettiCtx.setTransform(1, 0, 0, 1, 0, 0);
    confettiCtx.clearRect(0, 0, confettiCanvas.width, confettiCanvas.height);
  }
}

function drawConfetti(dt, now) {
  if (!confettiPieces.length || !confettiCtx) {
    stopCelebration();
    return;
  }
  const step = Math.min(0.032, Math.max(0.001, dt));
  const t = now - confettiStart;
  const fade = Math.max(0, Math.min(1, (confettiDuration - t) / 700));
  const ctx = confettiCtx;
  ctx.clearRect(0, 0, confettiSize.w, confettiSize.h);
  ctx.globalAlpha = fade;
  for (const p of confettiPieces) {
    p.vy += 1150 * step;
    p.vx *= Math.pow(0.45, step);
    p.x += p.vx * step;
    p.y += p.vy * step;
    p.rot += p.vr * step;
    p.wobble += step * 9;
    ctx.save();
    ctx.translate(p.x, p.y);
    ctx.rotate(p.rot);
    ctx.fillStyle = p.color;
    if (p.shape === 0) {
      ctx.fillRect(-p.w / 2, -p.h / 2, p.w, p.h);
    } else if (p.shape === 1) {
      ctx.beginPath();
      ctx.arc(0, 0, p.w * 0.55, 0, Math.PI * 2);
      ctx.fill();
    } else {
      const thin = 0.35 + 0.65 * Math.abs(Math.sin(p.wobble));
      ctx.fillRect(-p.w / 2, (-p.h * thin) / 2, p.w, p.h * thin);
    }
    ctx.restore();
  }
  ctx.globalAlpha = 1;
  if (t >= confettiDuration) stopCelebration();
}

function ensureConfettiLoop() {
  if (!confettiLoop) {
    confettiLoop = createRenderLoop(drawConfetti, {
      fps: renderBudget.fps,
      idleMs: 0,
      isBusy: () => confettiPieces.length > 0,
      wakeEvents: false,
    });
  }
  return confettiLoop;
}

function celebrate() {
  stopCelebration();
  if (!confettiCtx || !confettiCanvas || prefersReducedMotion() || !appActive) return;

  const dpr = Math.min(renderBudget.dprCap, window.devicePixelRatio || 1);
  const w = Math.max(1, window.innerWidth);
  const h = Math.max(1, window.innerHeight);
  confettiCanvas.width = Math.round(w * dpr);
  confettiCanvas.height = Math.round(h * dpr);
  confettiCanvas.style.width = w + "px";
  confettiCanvas.style.height = h + "px";
  confettiCtx.setTransform(dpr, 0, 0, dpr, 0, 0);
  confettiSize = { w, h };

  const styles = getComputedStyle(document.documentElement);
  const vars = ["--accent", "--good", "--flag", "--mine", "--n4", "--n2", "--n1"];
  const fallback = ["#5b9cf6", "#42c88a", "#f0b45a", "#ef6b6b", "#c39bff", "#4fd18b", "#6ea8ff"];
  const palette = vars.map((name, i) => styles.getPropertyValue(name).trim() || fallback[i]);

  const count = Math.min(180, Math.max(90, Math.round(w / 7)));
  const pieces = [];
  for (let i = 0; i < count; i++) {
    const fromLeft = i % 2 === 0;
    const angle = -Math.PI / 2 + (fromLeft ? 1 : -1) * (0.2 + Math.random() * 0.55);
    const speed = Math.min(h, 900) * (0.75 + Math.random() * 0.85);
    pieces.push({
      x: fromLeft ? -12 : w + 12,
      y: h + 12,
      vx: Math.cos(angle) * speed,
      vy: Math.sin(angle) * speed,
      w: 5 + Math.random() * 6,
      h: 8 + Math.random() * 9,
      color: palette[i % palette.length],
      rot: Math.random() * Math.PI * 2,
      vr: (Math.random() - 0.5) * 14,
      shape: i % 3,
      wobble: Math.random() * Math.PI * 2,
    });
  }
  confettiPieces = pieces;
  confettiStart = performance.now();
  confettiDuration = 3000;
  const loop = ensureConfettiLoop();
  loop.wake();
  loop.start();
}

async function loadScores() {
  try {
    const res = await fetch("./api/scores");
    if (!res.ok) return;
    const data = await res.json();
    bestScores = data && data.scores ? data.scores : {};
    renderScores();
  } catch {
    // Scores are optional; the game stays playable offline.
  }
}

function renderScores() {
  for (const span of document.querySelectorAll("[data-best]")) {
    const key = span.dataset.best;
    span.textContent = formatBest(bestScores[key]);
  }
}

async function submitScore(level, seconds) {
  try {
    const res = await fetch("./api/scores", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ level, time: seconds }),
    });
    if (!res.ok) return;
    const data = await res.json();
    if (data && data.scores) bestScores = data.scores;
    renderScores();
    if (data && data.improved) {
      setStatus("通关！用时 " + seconds + " 秒 · 新纪录", "win");
    }
  } catch {
    // Keep the local win message when the backend is unreachable.
  }
}

function fitBoard() {
  const availW = Math.max(120, wrapEl.clientWidth - 4);
  const top = wrapEl.getBoundingClientRect().top;
  const availH = Math.max(140, window.innerHeight - top - 62);
  const gap = 2;
  const pad = 14;
  const byW = (availW - pad - (cfg.cols - 1) * gap) / cfg.cols;
  const byH = (availH - pad - (cfg.rows - 1) * gap) / cfg.rows;
  const cell = Math.max(14, Math.floor(Math.min(byW, byH, cfg.maxCell)));
  boardEl.style.setProperty("--cell", cell + "px");
  boardEl.style.setProperty("--gap", gap + "px");
}

function queueFit() {
  if (resizeQueued) return;
  resizeQueued = true;
  requestAnimationFrame(() => {
    resizeQueued = false;
    fitBoard();
  });
}

function cellIndexFromEvent(event) {
  const target = event.target instanceof Element ? event.target.closest(".cell") : null;
  if (!target || !boardEl.contains(target)) return -1;
  const index = Number(target.dataset.index);
  return Number.isInteger(index) && index >= 0 && index < cells.length ? index : -1;
}

boardEl.addEventListener("click", (event) => {
  const index = cellIndexFromEvent(event);
  if (index < 0) return;
  if (!revealed[index]) revealCell(index);
});

boardEl.addEventListener("contextmenu", (event) => {
  const index = cellIndexFromEvent(event);
  if (index < 0) return;
  event.preventDefault();
  toggleFlag(index);
});

boardEl.addEventListener("dblclick", (event) => {
  const index = cellIndexFromEvent(event);
  if (index < 0) return;
  event.preventDefault();
  chord(index);
});

boardEl.addEventListener("auxclick", (event) => {
  if (event.button !== 1) return;
  const index = cellIndexFromEvent(event);
  if (index < 0) return;
  event.preventDefault();
  chord(index);
});

resetEl.addEventListener("click", () => newGame());

for (const btn of levelButtons) {
  btn.addEventListener("click", () => newGame(btn.dataset.level));
}

window.addEventListener("resize", queueFit);

function setAppActive(active) {
  appActive = active;
  if (active) {
    resumeTimer();
    queueFit();
  } else {
    pauseTimer();
    stopCelebration();
  }
}

// Persist the board across hide/reload and pause the timer and confetti while
// the app is off screen (shared helper tracks futureApp.active and document).
let restoredGame = false;
createLifecycle({
  storageKey: "game",
  saveState: snapshotGame,
  restoreState: (state) => {
    restoredGame = restoreGame(state);
  },
  onSuspend: () => setAppActive(false),
  onResume: () => setAppActive(true),
});

if (!restoredGame) newGame();
loadScores();
