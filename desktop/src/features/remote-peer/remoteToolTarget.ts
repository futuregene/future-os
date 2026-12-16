import { asToolKind, normalizeArgs, targetFromArgs } from "@future-os/thread-projection";
import { requestRemotePeer } from "./remotePeerClient";

/**
 * What a tool call actually did, for a transcript that only received its identity.
 *
 * A lean history page strips a shell call's arguments: the row keeps the call id
 * and the run, and the command is fetched back when it is opened. This client
 * declares the trimmed lane, so that is the shape it reads — and a long
 * conversation is byte-budgeted on top, so a row can arrive with its identity and
 * nothing else even for a host that trims less. Which is why this asks.
 *
 * The parsing is the *shared projection package's*, not a second copy: mobile
 * derives a row's target from exactly these three functions, and two
 * implementations of "where did this tool act" would drift into disagreeing
 * about which field carries the path.
 */

/** One fetched call's arguments, as the host reports them. */
interface ToolCallArgs {
  arguments?: unknown;
  name?: string;
}

/**
 * A fetched target per `(desktop, session, run, call)`.
 *
 * Cached because a transcript re-renders on every streaming push, and a row that
 * A fetched target is cached, but a failure or an empty answer is not: a lean
 * page can be opened before its call is persisted yet, and a transient error
 * must not leave the row permanently blank. Two rows asking at once still share
 * one request through the cached promise.
 */
const targets = new Map<string, Promise<string | null>>();

function cacheKey(desktopId: string, sessionId: string, runId: string, toolCallId: string): string {
  return `${desktopId}::${sessionId}::${runId}::${toolCallId}`;
}

/**
 * The target for one tool call: a shell command, or the path a file tool touched.
 *
 * `null` means the host did not report one, which is not an error — a tool with
 * no target is a tool this UI simply shows by name.
 */
export function fetchRemoteToolTarget(input: {
  desktopId: string;
  sessionId: string;
  runId: string;
  toolCallId: string;
  fusion?: boolean;
  stepId?: string;
  offset?: number;
}): Promise<string | null> {
  if (input.fusion) {
    return requestRemotePeer(input.desktopId, { type: "get_fusion", sessionId: input.sessionId, runId: input.runId, toolCallId: input.toolCallId, entryId: input.stepId, offset: input.offset }, input.sessionId).then(data => JSON.stringify(data));
  }
  const key = cacheKey(input.desktopId, input.sessionId, input.runId, input.toolCallId);
  const cached = targets.get(key);
  if (cached)
    return cached;
  const pending = requestRemotePeer<ToolCallArgs>(
    input.desktopId,
    {
      type: "get_tool_call_args",
      sessionId: input.sessionId,
      runId: input.runId,
      toolCallId: input.toolCallId,
    },
    input.sessionId,
  ).then((data) => {
    const name = typeof data?.name === "string" ? data.name : "";
    const args = normalizeArgs(data?.arguments ?? null);
    return targetFromArgs(asToolKind(name), args) ?? null;
  }).catch(() => null).then((target) => {
    // Only a real target is worth remembering. Dropping a failed or empty read
    // means opening the row again retries it; the next render inside an already
    // open row still reads the same settled promise, so there is no request
    // storm. Identity check keeps a stale settle from evicting a newer request.
    if (!target && targets.get(key) === pending)
      targets.delete(key);
    return target;
  });
  targets.set(key, pending);
  return pending;
}

/** Drop a conversation's cached targets, so a fresh open re-reads them. */
export function forgetRemoteToolTargets(desktopId: string, sessionId: string): void {
  const prefix = `${desktopId}::${sessionId}::`;
  for (const key of [...targets.keys()]) {
    if (key.startsWith(prefix))
      targets.delete(key);
  }
}
