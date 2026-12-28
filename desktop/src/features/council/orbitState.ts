import type { CouncilSession, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Board } from "./useCouncil";

/** A cached or project-scoped page isn't a live host-wide count. */
export function runningSessions({ snapshot, problem, peer, memoryProject }: Board) {
  if (problem || !snapshot.agentAvailable || peer?.agentAvailable === false || memoryProject || snapshot.historyPage || snapshot.runningIncomplete || (snapshot.readIncomplete ?? snapshot.partial))
    return;
  const verified = snapshot.runningSessionIds && new Set(snapshot.runningSessionIds);
  const live = new Map<string, CouncilSession>();
  for (const item of snapshot.sessions) {
    if (item.id.trim() && (verified ? verified.has(item.id) : item.status === "running"))
      live.set(item.id, item);
  }
  return [...live.values()];
}

// The wall contains finished outcomes, not in-flight previews. Pass plain data.
export function withoutRunningEntries(snapshot: Pick<CouncilSnapshot, "sessions" | "entries">) {
  return { ...snapshot, entries: briefEntries({ snapshot }) };
}

/** Keep earlier work in the same conversation readable. Match both identities. */
export function briefEntries({ snapshot: { sessions, entries } }: { snapshot: Pick<CouncilSnapshot, "sessions" | "entries"> }) {
  const runs = new Set(sessions.filter(s => s.status === "running" && s.runId).map(s => JSON.stringify([s.id, s.runId])));
  for (const entry of entries) {
    if (entry.control?.active && entry.sessionId && entry.runId)
      runs.add(JSON.stringify([entry.sessionId, entry.runId]));
  }
  return entries.filter(entry => !entry.control?.active && !runs.has(JSON.stringify([entry.sessionId, entry.runId])));
}
