/* eslint-disable no-console -- temporary latency probe: its output *is* the console */
/**
 * TEMPORARY — send-latency probe for the phone. Delete this file and its callers
 * before merging anything.
 *
 * Unlike the desktop probe there is nothing to switch on: a probe build of the
 * phone exists only to be measured, so it reports by default (`ENABLED`).
 *
 * The relay health gate comes first: numbers taken while the pairing's link is
 * unhealthy describe the outage, not the send. When the gate closes, nothing is
 * printed but the reason — `SUPPRESSED: …` — and no numbers exist to be quoted
 * by mistake.
 */
const ENABLED = true;
/** A link trouble older than this no longer invalidates a measurement. */
const HEALTH_WINDOW_MS = 10 * 60 * 1000;

export interface TimingRow {
  name: string;
  at: number;
  extra?: string;
}

/** What the caller already knows about the link, from the connection state. */
export interface ProbeHealth {
  phase?: string;
  error?: string | null;
  desktopOnline?: boolean;
}

const rows: TimingRow[] = [];
let origin = 0;
let suppressed: string | null = null;
let lastIssue: { at: number; why: string } | null = null;

function now(): number {
  return globalThis.performance?.now?.() ?? Date.now();
}

/** Remember a transport failure, so the next measurement is not taken on it. */
export function probeNoteLinkIssue(why: string): void {
  lastIssue = { at: Date.now(), why };
}

function healthProblem(health?: ProbeHealth): string | null {
  if (lastIssue && Date.now() - lastIssue.at < HEALTH_WINDOW_MS) {
    const seconds = Math.round((Date.now() - lastIssue.at) / 1000);
    return `relay issue ${seconds}s ago (${lastIssue.why})`;
  }
  if (!health)
    return null;
  if (health.phase && health.phase !== "ready")
    return `connection phase=${health.phase}`;
  if (health.error)
    return `connection error=${health.error}`;
  if (health.desktopOnline === false)
    return "desktop reported offline";
  return null;
}

function healthSummary(health?: ProbeHealth): string {
  if (!health)
    return "link health unknown";
  return `phase=${health.phase ?? "?"} online=${health.desktopOnline === false ? "no" : "yes"}${health.error ? ` error=${health.error}` : ""}`;
}

/** Start a measurement. With the gate closed, nothing after this prints. */
export function probeStart(health?: ProbeHealth): void {
  if (!ENABLED)
    return;
  rows.length = 0;
  origin = now();
  const problem = healthProblem(health);
  if (problem) {
    suppressed = problem;
    console.log(`[send-timing] SUPPRESSED: ${problem} — do not quote the numbers of this send`);
    return;
  }
  suppressed = null;
  probeMark("press", healthSummary(health));
}

export function probeMark(name: string, extra?: string): void {
  if (!ENABLED || suppressed)
    return;
  const at = Math.round(now() - origin);
  if (extra === undefined)
    rows.push({ name, at });
  else
    rows.push({ name, at, extra });
  console.log(`[send-timing] ${name} +${at}ms${extra === undefined ? "" : ` ${extra}`}`);
}

export function probeRows(): TimingRow[] {
  return suppressed ? [] : rows;
}

(globalThis as { __sendTiming?: () => TimingRow[] }).__sendTiming = probeRows;
