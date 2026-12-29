import type { CouncilMutation, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { invokeCommand } from "../../integrations/tauri/invoke";
import { peerRevoked } from "../remote-peer/peerStatus";
import { requestRemotePeer } from "../remote-peer/remotePeerClient";

// Absence from the refreshed pairing list is never a route to localhost.
export function peerKey(peer: RemotePeer) {
  return JSON.stringify([peer.desktopId, peer.pairId]);
}

export function targetIssue(peer: RemotePeer | undefined, target: string) {
  if (!target)
    return null;
  if (!peer || peerRevoked(peer) || peer.isSelf || !peer.desktopId || !peer.pairId || peerKey(peer) !== target)
    return "revoked";
  if (!peer.connected || peer.stopped)
    return "offline";
  if (!peer.features?.includes("council_v1"))
    return "unsupported";
  if (peer.control !== "active")
    return "standby";
  return null;
}

export function councilError(error: unknown) {
  const code = /\bCOUNCIL_[A-Z_]+\b/.exec(String(error))?.[0] ?? "";
  if (/SCOPE|AUTH|SIGN|DISABLED|FORBIDDEN/.test(code))
    return "access";
  if (/STALE|CONFLICT|REVISION|NOT_FOUND/.test(code))
    return "conflict";
  if (code === "COUNCIL_EXPIRED")
    return "expiredRequest";
  if (code === "COUNCIL_DUTY_BLOCKED")
    return "bindingBlocked";
  if (/PAUSED|BUSY|BLOCK|BUDGET|LIMIT|DENIED|PROTECTED|PERMISSION/.test(code))
    return "blocked";
  if (code === "COUNCIL_AGENT_UNAVAILABLE")
    return "agentOffline";
  if (/MODEL/.test(code))
    return "modelError";
  if (/INVALID|REQUIRED|EMPTY|BAD_REQUEST/.test(code))
    return "invalid";
  return "unconfirmed";
}

export async function councilRequest(target: string, peer: RemotePeer | undefined, input: CouncilRequest) {
  if (targetIssue(peer, target))
    throw new Error("COUNCIL_FORBIDDEN");
  const snapshot = target
    ? await requestRemotePeer<CouncilSnapshot>(peer!.desktopId, { type: "council_request", councilRequest: input }, "list")
    : await invokeCommand<CouncilSnapshot>("council_request", { input });
  if (!snapshot || typeof snapshot.signedIn !== "boolean" || typeof snapshot.enabled !== "boolean")
    throw new Error("COUNCIL_UNAVAILABLE");
  if (snapshot.signedIn && (!snapshot.scopeId || typeof snapshot.scopeId !== "string"))
    throw new Error("COUNCIL_SCOPE");
  if (input.op !== "status" && (!snapshot.signedIn || snapshot.scopeId !== input.scopeId || (input.op !== "enable" && !snapshot.enabled)))
    throw new Error("COUNCIL_SCOPE");
  if (input.op !== "status" && snapshot.enabled && (!snapshot.policy || ![snapshot.projects, snapshot.sessions, snapshot.entries, snapshot.receipts, snapshot.duties, snapshot.incidents, snapshot.memories, snapshot.trials, snapshot.models].every(Array.isArray)))
    throw new Error("COUNCIL_UNAVAILABLE");
  const keys = snapshot.briefKeys;
  if (keys !== undefined && (!Array.isArray(keys) || keys.length > 160 || !keys.every(key => typeof key === "string" && key.length > 0)))
    return { ...snapshot, briefKeys: undefined };
  return snapshot;
}

export function operationKey(change: CouncilMutation) {
  if (change.op === "answer" || change.op === "snooze")
    return JSON.stringify([change.op, change.sessionId, change.questionId]);
  if (change.op === "phaseParticipation")
    return JSON.stringify([change.op, change.projectId, change.phase, change.revision]);
  if (change.op === "resolveWork")
    return JSON.stringify([change.op, change.id, change.revision]);
  if (change.op === "submit")
    return JSON.stringify([change.op, change.projectId, change.sessionId, change.cwd, change.text.trim()]);
  return JSON.stringify(change);
}
