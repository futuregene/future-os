// Lightweight client diagnostics: timing marks, counters and recent errors.

export function createDiagnostics({ appId = "app", maxErrors = 20 } = {}) {
  const started = performance.now();
  const timings = new Map();
  const counters = new Map();
  const errors = [];
  const marks = [];
  return {
    appId,
    mark(name) {
      const at = performance.now();
      marks.push({ name, at: at - started });
      return at;
    },
    measure(name, startMark) {
      const start = typeof startMark === "number" ? startMark : marks.findLast?.(mark => mark.name === startMark)?.at;
      const duration = performance.now() - started - (start ?? started);
      timings.set(name, [...(timings.get(name) ?? []), duration]);
      return duration;
    },
    time(name, fn) {
      const start = performance.now();
      try { return fn(); }
      finally {
        const duration = performance.now() - start;
        timings.set(name, [...(timings.get(name) ?? []), duration]);
      }
    },
    count(name, by = 1) { counters.set(name, (counters.get(name) ?? 0) + by); },
    error(error, context = "") {
      errors.push({ message: error?.message ?? String(error), context, at: Date.now() });
      if (errors.length > maxErrors) errors.shift();
    },
    snapshot() {
      return {
        appId,
        uptimeMs: performance.now() - started,
        timings: Object.fromEntries(timings),
        counters: Object.fromEntries(counters),
        errors: errors.slice(),
      };
    },
  };
}

/** Summarise timing samples as min/p50/p95/max (ms). */
export function summarizeTimings(samples) {
  const sorted = samples.filter(Number.isFinite).slice().sort((a, b) => a - b);
  if (sorted.length === 0) return null;
  const pick = (p) => sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil(p * sorted.length) - 1))];
  return { min: sorted[0], p50: pick(0.5), p95: pick(0.95), max: sorted[sorted.length - 1], count: sorted.length };
}
