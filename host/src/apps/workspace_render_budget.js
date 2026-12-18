/**
 * Render budget and frame loop for FutureOS canvas / WebGL apps.
 *
 * A phone opens apps in a real WebView, so the device renders locally. An
 * uncapped requestAnimationFrame loop on a 120 Hz display can overheat it:
 * detectRenderBudget() caps frame rate, device pixel ratio and shadow-map size
 * on touch/narrow hosts, and createRenderLoop() parks the loop when the scene
 * is idle or off screen (including futureApp.active / futureapp:visibilitychange).
 *
 * Usage:
 *   const budget = detectRenderBudget();
 *   renderer.setPixelRatio(Math.min(devicePixelRatio, budget.dprCap));
 *   const loop = createRenderLoop((dt) => draw(dt), {
 *     fps: budget.fps,
 *     isBusy: () => autoRotate || dragging,
 *   });
 *   loop.start();
 */

export function detectRenderBudget(options = {}) {
  const {
    narrowWidth = 700,
    coarseDpr = 1.3,
    narrowDpr = 1.6,
    desktopDpr = 2,
    coarseFps = 30,
    desktopFps = 60,
    coarseShadow = 1024,
    narrowShadow = 2048,
    desktopShadow = 4096,
  } = options;

  const media = (query) => {
    try {
      return typeof window.matchMedia === "function" && window.matchMedia(query).matches;
    } catch {
      return false;
    }
  };
  const coarse = media("(pointer: coarse)")
    || ((navigator.maxTouchPoints || 0) > 0 && !media("(any-pointer: fine)"));
  const narrow = (window.innerWidth || 0) < narrowWidth;
  return {
    coarse,
    narrow,
    reducedMotion: media("(prefers-reduced-motion: reduce)"),
    dprCap: coarse ? coarseDpr : narrow ? narrowDpr : desktopDpr,
    fps: coarse ? coarseFps : desktopFps,
    shadowSize: coarse ? coarseShadow : narrow ? narrowShadow : desktopShadow,
  };
}

/** Resolve once the browser has painted the current DOM state. */
export function nextPaint() {
  return new Promise((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(resolve));
  });
}

/**
 * Create a capped, idle-aware requestAnimationFrame loop.
 *
 * @param {(dt: number, now: number) => void} render called at most `fps` times/s.
 * @param {{
 *   fps?: number,
 *   idleMs?: number,
 *   isBusy?: () => boolean,
 *   wakeEvents?: boolean,
 * }} options
 *   idleMs 0 disables idle parking. isBusy() returning true keeps the loop alive.
 */
export function createRenderLoop(render, options = {}) {
  const {
    fps = 60,
    idleMs = 20000,
    isBusy = () => false,
    wakeEvents = true,
  } = options;

  let fpsCap = fps > 0 ? fps : 0;
  let rafId = 0;
  let started = false;
  let disposed = false;
  let idle = false;
  let lastFrame = 0;
  let lastActivity = performance.now();
  let hostActive = window.futureApp?.active !== false;
  let active = hostActive && !document.hidden;

  function schedule() {
    if (!rafId && started && active && !disposed) {
      rafId = requestAnimationFrame(tick);
    }
  }

  function wake() {
    if (disposed) return;
    lastActivity = performance.now();
    if (!started || !active) return;
    if (!rafId) {
      idle = false;
      lastFrame = 0;
      schedule();
    }
  }

  function tick(now) {
    rafId = 0;
    if (disposed || !started || !active) return;
    if (fpsCap && lastFrame && now - lastFrame < 1000 / fpsCap - 1.6) {
      schedule();
      return;
    }
    const dt = lastFrame ? Math.min((now - lastFrame) / 1000, 0.05) : 0.016;
    lastFrame = now;
    render(dt, now);
    if (disposed || !started || !active) return;
    if (idleMs > 0 && !isBusy() && now - lastActivity >= idleMs) {
      idle = true;
      return;
    }
    schedule();
  }

  function syncActive() {
    const next = hostActive && !document.hidden && !disposed;
    if (next === active) return;
    active = next;
    if (!active) {
      if (rafId) cancelAnimationFrame(rafId);
      rafId = 0;
      idle = false;
    } else {
      wake();
    }
  }

  const onFutureVisibility = (event) => {
    const detail = event && event.detail;
    hostActive = detail && typeof detail.active === "boolean"
      ? detail.active
      : window.futureApp?.active !== false;
    syncActive();
  };
  const onDocumentVisibility = () => {
    lastFrame = 0;
    syncActive();
  };
  const onWake = () => wake();

  window.addEventListener("futureapp:visibilitychange", onFutureVisibility);
  document.addEventListener("visibilitychange", onDocumentVisibility);
  if (wakeEvents) {
    for (const type of ["pointerdown", "keydown", "wheel", "touchstart"]) {
      window.addEventListener(type, onWake, { passive: true });
    }
    window.addEventListener("resize", onWake);
    window.addEventListener("orientationchange", onWake);
  }

  return {
    start() {
      if (disposed) return;
      started = true;
      lastActivity = performance.now();
      if (!rafId) {
        idle = false;
        lastFrame = 0;
        schedule();
      }
    },
    stop() {
      started = false;
      idle = false;
      if (rafId) cancelAnimationFrame(rafId);
      rafId = 0;
    },
    wake,
    setFps(next) {
      fpsCap = next > 0 ? next : 0;
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      started = false;
      if (rafId) cancelAnimationFrame(rafId);
      rafId = 0;
      window.removeEventListener("futureapp:visibilitychange", onFutureVisibility);
      document.removeEventListener("visibilitychange", onDocumentVisibility);
      if (wakeEvents) {
        for (const type of ["pointerdown", "keydown", "wheel", "touchstart"]) {
          window.removeEventListener(type, onWake);
        }
        window.removeEventListener("resize", onWake);
        window.removeEventListener("orientationchange", onWake);
      }
    },
    get running() { return rafId !== 0; },
    get active() { return active; },
    get idle() { return idle; },
  };
}
