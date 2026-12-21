// Visibility-aware, bounded background task scheduler for app backends/pages.

/** Run at most `concurrency` async tasks, preserving result order. */
export async function runPool(tasks, concurrency = 2) {
  const results = new Array(tasks.length);
  let cursor = 0;
  const worker = async () => {
    while (cursor < tasks.length) {
      const index = cursor++;
      results[index] = await tasks[index]();
    }
  };
  await Promise.all(Array.from({ length: Math.min(Math.max(1, concurrency), tasks.length) }, worker));
  return results;
}

/** Create a scheduler that coalesces triggers, pauses when hidden, and cancels on dispose. */
export function createBackgroundTasks({ intervalMs = 60_000, isVisible = () => !document.hidden } = {}) {
  const jobs = new Map();
  let timer = null;
  let disposed = false;
  const run = async (name) => {
    if (disposed) return;
    const job = jobs.get(name);
    if (!job || job.running) return;
    if (!isVisible()) { job.pending = true; return; }
    job.running = true;
    try { await job.fn(); job.error = null; }
    catch (error) { job.error = error; }
    finally { job.running = false; }
  };
  const tick = () => { for (const name of jobs.keys()) void run(name); };
  const onVisibility = () => {
    if (!isVisible()) return;
    for (const [name, job] of jobs) if (job.pending) { job.pending = false; void run(name); }
  };
  if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibility);
  return {
    register(name, fn) {
      jobs.set(name, { fn, running: false, pending: false, error: null });
    },
    run,
    start() {
      if (timer !== null || disposed) return;
      timer = setInterval(tick, intervalMs);
      tick();
    },
    stop() { if (timer !== null) { clearInterval(timer); timer = null; } },
    status() { return Object.fromEntries([...jobs].map(([name, job]) => [name, { running: job.running, error: job.error?.message ?? null }])); },
    dispose() {
      disposed = true;
      if (timer !== null) clearInterval(timer);
      timer = null;
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibility);
      jobs.clear();
    },
  };
}
