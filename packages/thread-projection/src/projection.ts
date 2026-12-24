import { shellResult } from "./shellResult";
import type {
  AgentActivityItem,
  AgentMessage,
  HistoryFold,
  MessageAttachment,
  MessageSegment,
} from "./model";
import type { ToolKind } from "./group";
import type { SessionEntry } from "./events";
import {
  asToolKind,
  COLLAPSIBLE_KINDS,
  dedupeByTarget,
  foldCollapsibleRuns,
  normalizeArgs,
  targetFromArgs,
} from "./group";

/** Rebuild the message's attachment chips from a user entry's meta. */
function attachmentsFromMeta(
  entry: SessionEntry,
): MessageAttachment[] | undefined {
  const items = entry.metadata?.attachments;
  if (!Array.isArray(items) || items.length === 0) return undefined;
  return items
    .filter(
      (item) =>
        item &&
        typeof item.path === "string" &&
        item.path.length > 0 &&
        typeof item.name === "string",
    )
    .map((item) => ({
      path: item.path,
      name: item.name,
      kind: item.kind ?? "file",
      thumbnail: item.thumbnail ?? null,
    }));
}

interface ExchangeAcc {
  userMessage?: AgentMessage;
  /** Canonical identity persisted on the user entry that opened this turn. */
  userRunId?: string;
  segments: MessageSegment[];
  finalText: string;
  /** Timestamp of the assistant reply (last assistant entry of the exchange wins). */
  assistantCreatedAt?: string;
  /** Key of the last assistant entry — the assistant message's stable id seed. */
  assistantEntryId?: string;
  /** Per-reply usage/timing carried on the final assistant entry. */
  outputTokens?: number;
  inputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  reasoningTokens?: number;
  durationMs?: number;
  /** Set only from an assistant entry finalized by the Agent. */
  runId?: string;
  outcome?: SessionRunOutcome;
  historyFold?: HistoryFold;
  // Results may arrive out of order. Only calls with the same wire ID
  // share a FIFO. A missing ID stays unmatched, even if its display ID
  // happens to equal another call's wire ID.
  pendingTools?: Map<string, { items: AgentActivityItem[]; next: number }>;
}

export interface SessionRunOutcome {
  status: "completed" | "failed" | "cancelled" | "incomplete" | string;
  error?: string;
  durationMs?: number;
}

export interface SessionTurn {
  key: string;
  user: AgentMessage;
  assistant?: AgentMessage;
  runId?: string;
  outcome?: SessionRunOutcome;
  identitySource: "canonical" | "legacy" | "conflict";
}

export type SessionProjectionNode =
  | { kind: "turn"; turn: SessionTurn }
  | { kind: "standalone"; message: AgentMessage };

/**
 * Collapse an uninterrupted burst of same-kind, completed tool activities into
 * one summary row ("编辑了 N 个文件"), matching the live/store path. A text or
 * thinking segment — or a failed tool — breaks the run.
 */
function collapseActivitySegments(
  segments: MessageSegment[],
): MessageSegment[] {
  const out: MessageSegment[] = [];
  const runs = foldCollapsibleRuns(segments, (seg) =>
    seg.kind === "activity" &&
    seg.item.status === "completed" &&
    COLLAPSIBLE_KINDS.has(seg.item.kind as ToolKind)
      ? (seg.item.kind as ToolKind)
      : null,
  );

  for (const run of runs) {
    if (!run.collapsed) {
      out.push(run.item);
      continue;
    }
    const items = run.group
      .filter(
        (seg): seg is Extract<MessageSegment, { kind: "activity" }> =>
          seg.kind === "activity",
      )
      .map((seg) => seg.item);
    const children = run.kind === "shell" ? items : dedupeByTarget(items);
    // Seed both ids from the first child tool-call id (stable across reloads)
    // so a re-projection reuses the collapsed row instead of remounting it.
    const base = items[0]?.id ?? segId();
    out.push({
      id: `seg_${base}`,
      kind: "activity",
      item: {
        id: `collapsed_${base}`,
        kind: run.kind,
        status: "completed",
        count: children.length,
        children,
      },
    });
  }

  return out;
}

let _seq = 0;
function segId(): string {
  return `ep_${Date.now()}_${++_seq}`;
}

/**
 * Stable key for deriving React ids from a JSONL entry. Entry ids are
 * assigned once by the agent and preserved across re-saves, so ids derived
 * from them survive re-projection (run settle, thread switch) — a fresh
 * segId() per projection used to remount the whole window. segId() stays as
 * the fallback for entries without one.
 */
function entryKey(entry: SessionEntry): string {
  return entry.id || segId();
}

/**
 * The agent replaces summarized history with a single user message
 * "[Context compaction: …]" (compaction/mod.rs).
 */
function isCompactionDivider(entry: SessionEntry): boolean {
  return (
    entry.kind === "compaction" ||
    (entry.role === "user" &&
      entryText(entry).startsWith("[Context compaction:"))
  );
}

/** Render a compaction marker as a divider, not as a user bubble / new exchange. */
function dividerMessage(entry: SessionEntry, now: string): AgentMessage {
  const key = entry.checkpoint?.checkpointId || entryKey(entry);
  const tokensBefore =
    typeof entry.checkpoint?.tokensBefore === "number" &&
    entry.checkpoint.tokensBefore > 0
      ? entry.checkpoint.tokensBefore
      : undefined;
  // The agent's own estimate of where the next turn starts after the summary
  // replaces the covered history. Rendered next to `tokensBefore` so a divider
  // shows what the compaction actually bought; a legacy row that carries no
  // count simply keeps the before-only label.
  const tokensAfter =
    typeof entry.checkpoint?.tokensAfter === "number" &&
    entry.checkpoint.tokensAfter > 0
      ? entry.checkpoint.tokensAfter
      : undefined;
  return {
    id: `m_${key}`,
    role: "assistant",
    authorKey: "author.researchCopilot",
    content: "",
    status: "complete",
    createdAt: entryTime(entry) ?? now,
    segments: [
      {
        id: `seg_${key}_compaction`,
        kind: "compaction",
        // The checkpoint is the divider's identity: the live projection renders
        // the same checkpoint while the run is still streaming, under its own id.
        ...(entry.checkpoint?.checkpointId
          ? { checkpointId: entry.checkpoint.checkpointId }
          : {}),
        ...(tokensBefore ? { tokensBefore } : {}),
        ...(tokensAfter ? { tokensAfter } : {}),
        ...(entry.checkpoint?.trigger
          ? { trigger: entry.checkpoint.trigger }
          : {}),
      },
    ],
  };
}

function newExchangeAcc(): ExchangeAcc {
  return { segments: [], finalText: "" };
}

/**
 * Round number of an automatic Persistent Mode continuation recorded before the
 * entry carried `metadata.persistentAutoRound`: its prompt is the
 * `<persistent_round>` envelope with `Round N/M;` in the rendered context.
 */
export function autoRoundFromText(text: string): number | undefined {
  if (!text.startsWith("<persistent_round>")) return undefined;
  const match = /\bRound\s+(\d+)\s*\//.exec(text);
  const round = match ? Number(match[1]) : NaN;
  return Number.isFinite(round) && round > 0 ? round : undefined;
}

function userMessageFromEntry(entry: SessionEntry, now: string): AgentMessage {
  const autoRound = entry.metadata?.persistentAutoRound;
  const text = entryText(entry);
  const round = typeof autoRound === "number" && autoRound > 0
    ? autoRound
    : autoRoundFromText(text);
  return {
    id: `m_${entryKey(entry)}`,
    sourceEntryId: entry.id,
    role: "user",
    authorKey: "author.you",
    content: text,
    status: "complete",
    createdAt: entryTime(entry) ?? now,
    attachments: attachmentsFromMeta(entry),
    ...(round !== undefined ? { persistentAutoRound: round } : {}),
    // Run identity stays off the user bubble on purpose: runId-on-assistant is
    // the convention applyRunMetadata / streamingBubbleBase use to tell
    // settled exchanges from in-flight ones — a stamped user message would
    // suppress the live streaming bubble after a mid-run reload.
  };
}

function foldRunOutcome(acc: ExchangeAcc, entry: SessionEntry) {
  const runId = entry.runId;
  if (!runId || !entry.run?.status) return;
  if (acc.userRunId && runId !== acc.userRunId) return;
  acc.outcome = {
    status: entry.run?.status,
    ...(entry.run?.error?.trim() ? { error: entry.run?.error } : {}),
    ...(typeof entry.run?.durationMs === "number" && entry.run?.durationMs >= 0
      ? { durationMs: entry.run?.durationMs }
      : {}),
  };
}

function entryText(entry: SessionEntry): string {
  return entry.blocks
    .filter((b) => b.kind === "text")
    .slice(0, entry.role === "user" ? 1 : undefined)
    .map((b) => b.text ?? "")
    .join("");
}

function entryTime(entry: SessionEntry): string | undefined {
  return Number.isFinite(entry.createdAtMs)
    ? new Date(entry.createdAtMs).toISOString()
    : undefined;
}

/** An assistant message the system posted on its own (no user prompt). */
function standaloneAssistantMessage(entry: SessionEntry, now: string): AgentMessage | null {
  const text = entryText(entry);
  if (!text.trim()) return null;
  const key = entryKey(entry);
  return {
    id: `m_${key}`,
    sourceEntryId: entry.id,
    role: "assistant",
    authorKey: "author.researchCopilot",
    content: text,
    status: "complete",
    createdAt: entryTime(entry) ?? now,
    segments: [{ id: `seg_${key}_0`, kind: "text", text }],
  };
}

/** Preserve the actual reasoning/text/tool interleaving, including text after tools. */
function foldAssistantEntry(acc: ExchangeAcc, entry: SessionEntry) {
  const key = entryKey(entry);
  const fold = entry.metadata?.historyFold;
  if (fold && typeof fold === "object") {
    const raw = fold as Record<string, unknown>;
    if (
      typeof raw.startOrdinal === "number" &&
      typeof raw.endOrdinal === "number"
    ) {
      acc.historyFold = {
        startOrdinal: raw.startOrdinal,
        endOrdinal: raw.endOrdinal,
        toolCalls: typeof raw.toolCalls === "number" ? raw.toolCalls : 0,
        thinking: typeof raw.thinking === "number" ? raw.thinking : 0,
        ...(raw.failed === true ? { failed: true } : {}),
        ...(raw.hasProcess === true ? { hasProcess: true } : {}),
      };
    }
  }
  acc.assistantEntryId = key;
  acc.assistantCreatedAt = entryTime(entry);
  if (entry.usage?.outputTokens != null)
    acc.outputTokens = entry.usage.outputTokens;
  if (entry.usage?.inputTokens != null)
    acc.inputTokens = entry.usage.inputTokens;
  if (entry.usage?.cacheReadTokens != null)
    acc.cacheReadTokens = entry.usage.cacheReadTokens;
  if (entry.usage?.cacheWriteTokens != null)
    acc.cacheWriteTokens = entry.usage.cacheWriteTokens;
  if (entry.usage?.reasoningTokens != null)
    acc.reasoningTokens = entry.usage.reasoningTokens;
  if (entry.run?.durationMs != null) acc.durationMs = entry.run.durationMs;
  if (entry.runId) acc.runId = entry.runId;
  for (const [index, block] of entry.blocks.entries()) {
    const id = `seg_${key}_${index}`;
    if (block.kind === "reasoning") {
      // Shown from the block's presence alone, matching the live lane: a lean
      // history page carries the block with no body, and the row is still the
      // only indication that the model reasoned. (`text` is kept for a full
      // history page, which still renders the body when the row is expanded.)
      acc.segments.push({ id, kind: "thinking", text: block.text ?? "" });
    } else if (block.kind === "text" && block.text?.trim()) {
      acc.segments.push({ id, kind: "text", text: block.text });
      acc.finalText = block.text;
    } else if (block.kind === "tool_call") {
      const kind = asToolKind(block.name ?? "");
      const target = targetFromArgs(kind, normalizeArgs(block.arguments));
      const item: AgentActivityItem = {
        id: block.toolCallId || id,
        kind,
        // Started, not finished: the result entry is what settles this row, and
        // `turnFromAcc` reports a call that never got one as `interrupted`
        // rather than this default claiming it ran.
        status: "running",
        target,
        detail: target,
        // Identity for a row whose target is absent: a lean page omits a shell
        // call's arguments, and the row fetches them when it is opened.
        ...(block.toolCallId ? { toolCallId: block.toolCallId } : {}),
        ...(entry.runId ? { runId: entry.runId } : {}),
      };
      acc.segments.push({ id, kind: "activity", item });
      const callId = block.toolCallId ?? "";
      const pending = acc.pendingTools ??= new Map();
      const queue = pending.get(callId);
      if (queue) queue.items.push(item);
      else pending.set(callId, { items: [item], next: 0 });
    }
  }
}

/** Results match by identity, never by whichever call happens to be first. */
function foldToolEntry(acc: ExchangeAcc | null, entry: SessionEntry) {
  const pending = acc?.pendingTools;
  if (!pending?.size) return;
  for (const block of entry.blocks) {
    if (block.kind !== "tool_result" || !block.toolCallId) continue;
    const queue = pending.get(block.toolCallId);
    if (!queue) continue;
    const item = queue.items[queue.next++]!;
    if (queue.next === queue.items.length) pending.delete(block.toolCallId);
    const facts = shellResult(entry.metadata?.shell_result);
    if (facts) {
      item.shellResult = facts;
      item.status = facts.is_error ? "failed" : "completed";
    } else {
      // A result without shell facts still reported: it completed unless it
      // came back as an error. Leaving the row as it started would make every
      // such call read `interrupted`.
      item.status = block.isError ? "failed" : "completed";
    }
  }
}

/** Finalize one user-led exchange without losing a reply-less terminal run. */
function turnFromAcc(acc: ExchangeAcc): SessionTurn | null {
  if (!acc.userMessage) return null;
  // A call that never reported cannot claim to have run. Its exchange's terminal
  // is what decides: once the run is over the call was cut off with it
  // (`interrupted`); while the run is still going it is still running and the
  // live lane is what shows it.
  if (acc.outcome && acc.pendingTools) {
    for (const { items, next } of acc.pendingTools.values()) {
      for (let i = next; i < items.length; i++) items[i]!.status = "interrupted";
    }
  }
  const textSegments = acc.segments.filter((s) => s.kind === "text") as {
    kind: "text";
    id: string;
    text: string;
  }[];
  // Collapse same-kind tool bursts only after statuses are final (a failing
  // tool result, processed later, must break the group).
  const segments = collapseActivitySegments(acc.segments);
  // Skip the assistant message for incomplete exchanges — the user message is
  // the last entry and the assistant reply hasn't been written to the JSONL
  // yet (the agent is still streaming). An empty completed bubble would steal
  // the runId in applyRunMetadata and block upsertStreamingPreview from
  // inserting the live preview when the user returns to this thread.
  const canonicalConflict =
    !!acc.userRunId && !!acc.runId && acc.userRunId !== acc.runId;
  const turnRunId = canonicalConflict
    ? undefined
    : (acc.userRunId ?? acc.runId);
  const outcome = canonicalConflict ? undefined : acc.outcome;
  // A queued prompt withdrawn before it ran is not an exchange at all.
  //
  // The prompt was accepted while another turn ran and then deleted from the
  // send queue. It never started, so there is no reply to report: not a stopped
  // one (which is what `cancelled` used to claim here — a "你已停止本次回复" divider
  // with a `0s` footer under a message the reader had just taken back) and not a
  // failed one. Both halves go, the user entry with them: a message deleted from
  // the queue was never sent.
  if (outcome?.status === "withdrawn") return null;
  const terminalWithoutReply =
    outcome?.status === "failed" ||
    outcome?.status === "interrupted" ||
    outcome?.status === "cancelled";
  const hasContent =
    acc.finalText ||
    textSegments.length > 0 ||
    segments.length > 0 ||
    acc.outputTokens !== undefined ||
    acc.durationMs !== undefined ||
    terminalWithoutReply;
  let assistant: AgentMessage | undefined;
  if (hasContent) {
    const stopped = outcome?.status === "cancelled";
    const failed =
      outcome?.status === "failed" || outcome?.status === "interrupted";
    assistant = {
      id: acc.assistantEntryId
        ? `m_${acc.assistantEntryId}`
        : turnRunId
          ? `${failed ? "failed" : "stopped"}_${turnRunId}`
          : segId(),
      sourceEntryId: acc.assistantEntryId,
      role: "assistant",
      authorKey: "author.researchCopilot",
      content: acc.finalText || textSegments.map((s) => s.text).join("\n"),
      segments: segments.length > 0 ? segments : undefined,
      status: failed ? "failed" : "complete",
      // An aborted exchange has no assistant entry, so no recorded reply time —
      // fall back to the user message's time (a real timestamp) rather than
      // `now`, which would re-stamp the reply "just now" on every reload.
      createdAt: acc.assistantCreatedAt ?? acc.userMessage.createdAt,
      outputTokens: acc.outputTokens,
      inputTokens: acc.inputTokens,
      cacheReadTokens: acc.cacheReadTokens,
      cacheWriteTokens: acc.cacheWriteTokens,
      reasoningTokens: acc.reasoningTokens,
      durationMs: acc.durationMs ?? outcome?.durationMs,
      runId: canonicalConflict
        ? undefined
        : (acc.runId ?? (outcome ? turnRunId : undefined)),
      ...(stopped ? { stopped: true } : {}),
      ...(outcome?.error ? { runError: outcome.error } : {}),
      ...(acc.historyFold ? { historyFold: acc.historyFold } : {}),
    };
  }
  return {
    key: acc.userMessage.id,
    user: acc.userMessage,
    ...(assistant ? { assistant } : {}),
    ...(turnRunId ? { runId: turnRunId } : {}),
    ...(outcome ? { outcome } : {}),
    identitySource: canonicalConflict
      ? "conflict"
      : turnRunId
        ? "canonical"
        : "legacy",
  };
}

/**
 * Convert raw agent session entries into AgentMessage[] for the GUI pipeline.
 * Each user→assistant exchange yields 1 user + 1 assistant message with
 * segments for thinking, tool activity, and text.
 *
 * Grouping is positional: a user entry always opens a new exchange (each run
 * has exactly one user message, so journal order is conversation order).
 */
export function entriesToTurns(
  entries: SessionEntry[],
): SessionProjectionNode[] {
  const nodes: SessionProjectionNode[] = [];
  const now = new Date().toISOString();

  const flush = (acc: ExchangeAcc) => {
    const turn = turnFromAcc(acc);
    if (turn) nodes.push({ kind: "turn", turn });
  };

  let acc: ExchangeAcc | null = null;
  for (const entry of entries) {
    if (isCompactionDivider(entry)) {
      const divider = dividerMessage(entry, now);
      const phase = entry.checkpoint?.phase;
      // Durable checkpoints do not end the current turn. Flushing here would
      // orphan (and drop) every following assistant/tool entry until the next
      // user message. Keep automatic checkpoints inline, including released
      // checkpoints without a phase. Manual standalone compaction and the old
      // destructive summary format remain exchange boundaries.
      //
      // The gate is "v2 or newer", not "=== 2": the agent bumps its checkpoint
      // schema (v2 → v3 in #715) independently of this projector, and pinning a
      // literal version silently reclassified every newer in-turn checkpoint as
      // an exchange boundary — the reply that followed it disappeared from the
      // rendered transcript even though the journal still had it.
      const inTurn =
        (entry.checkpoint?.schemaVersion ?? 0) >= 2 &&
        phase !== "standalone" &&
        (phase === "pre_turn" ||
          phase === "mid_turn" ||
          entry.checkpoint?.trigger !== "manual");
      if (acc?.userMessage && inTurn) {
        acc.segments.push(...(divider.segments ?? []));
        // A reload may stop at the checkpoint before any reply is persisted.
        // Give that marker-only snapshot a stable identity as well.
        acc.assistantEntryId ??= entry.checkpoint?.checkpointId || entryKey(entry);
        acc.assistantCreatedAt ??= divider.createdAt;
      } else {
        if (acc) {
          flush(acc);
          acc = null;
        }
        nodes.push({ kind: "standalone", message: divider });
      }
      continue;
    }
    if (entry.role === "user") {
      if (acc) {
        flush(acc);
        acc = null;
      }
      acc = newExchangeAcc();
      acc.userMessage = userMessageFromEntry(entry, now);
      if (typeof entry.runId === "string" && entry.runId)
        acc.userRunId = entry.runId;
      foldRunOutcome(acc, entry);
    } else if (entry.role === "assistant") {
      if (entry.metadata?.persistentClarification === true) {
        // A Persistent Mode clarification question is an assistant turn with
        // no user prompt: it opens the conversation so the user can answer it
        // like any other reply. Close the previous exchange first so the
        // previous reply keeps its own bubble.
        if (acc) {
          flush(acc);
          acc = null;
        }
        const message = standaloneAssistantMessage(entry, now);
        if (message) nodes.push({ kind: "standalone", message });
        continue;
      }
      if (!acc) acc = newExchangeAcc();
      foldAssistantEntry(acc, entry);
      foldRunOutcome(acc, entry);
    } else if (entry.role === "tool") {
      foldToolEntry(acc, entry);
      if (acc) foldRunOutcome(acc, entry);
    }
  }
  if (acc) flush(acc);
  return nodes;
}

export function turnsToMessages(
  nodes: SessionProjectionNode[],
): AgentMessage[] {
  return nodes.flatMap((node) =>
    node.kind === "standalone"
      ? [node.message]
      : [node.turn.user, ...(node.turn.assistant ? [node.turn.assistant] : [])],
  );
}

export function entriesToMessages(entries: SessionEntry[]): AgentMessage[] {
  return turnsToMessages(entriesToTurns(entries));
}
