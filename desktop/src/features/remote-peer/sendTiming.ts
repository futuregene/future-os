/* eslint-disable no-console -- temporary latency probe: its output *is* the console */
/**
 * TEMPORARY — send-latency probe. Delete this file and its callers before
 * merging anything.
 *
 * Turn it on in the app's devtools console:
 *
 * ```js
 * localStorage.setItem("future.sendTiming", "1")                 // marks on
 * localStorage.setItem("future.sendTiming.legacyReceipt", "1")   // A: the old
 *                                                                // "ask for a
 *                                                                // receipt first"
 *                                                                // behaviour
 * ```
 *
 * Then send one message and read the numbers back with `__sendTiming()` (they
 * are also printed as `[send-timing] <name> +<ms>` lines). Remove both keys to
 * return to normal. `at` is milliseconds since the press, so one table answers
 * "where did the seconds go".
 */
export interface TimingRow {
  name: string;
  at: number;
  extra?: string;
}

const FLAG = "future.sendTiming";
const LEGACY_RECEIPT = "future.sendTiming.legacyReceipt";
const rows: TimingRow[] = [];
let origin = 0;

function store(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  }
  catch {
    return null;
  }
}

export function probeOn(): boolean {
  return store()?.getItem(FLAG) === "1";
}

/** A/B switch: true reproduces the old always-ask-first behaviour. */
export function probeLegacyReceipt(): boolean {
  return store()?.getItem(LEGACY_RECEIPT) === "1";
}

export function probeStart(): void {
  if (!probeOn())
    return;
  rows.length = 0;
  origin = performance.now();
  probeMark("press");
}

export function probeMark(name: string, extra?: string): void {
  if (!probeOn())
    return;
  const at = Math.round(performance.now() - origin);
  if (extra === undefined)
    rows.push({ name, at });
  else
    rows.push({ name, at, extra });
  console.log(`[send-timing] ${name} +${at}ms${extra === undefined ? "" : ` ${extra}`}`);
}

export function probeRows(): TimingRow[] {
  return rows;
}

(globalThis as { __sendTiming?: () => TimingRow[] }).__sendTiming = probeRows;
