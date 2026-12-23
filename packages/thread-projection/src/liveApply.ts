import { applyContentRange } from "./contentRange";
import { eventPayload } from "./eventPayload";
import { shellResult } from "./shellResult";
import type { RunEvent } from "./events";
import type { AgentActivityItem, AgentActivityKind, MessageSegment, StreamRetryState } from "./model";
import { isRecord, pathBasename, singleLine } from "./utils";
import {
  COLLAPSIBLE_KINDS,
  asToolKind,
  dedupeByTarget,
  foldCollapsibleRuns,
  isToolKind,
  normalizeArgs,
  targetFromArgs,
} from "./group";

export interface AssistantRunProjection {
  activityItems: AgentActivityItem[];
  content: string;
  /** Text and activity in chronological order — drives inline rendering. */
  segments: MessageSegment[];
  /**
   * Tokens this reply actually generated: summed completion tokens across
   * every LLM call in the run (0 when the provider returned no usage).
   */
  outputTokens: number;
  /** Subset of outputTokens. Absent until reported, including on legacy runs. */
  reasoningTokens?: number;
  /**
   * The model's reasoning/thinking text for this exchange (empty when none). Blocks
   * separated by blank lines. Extracted from `thinking_delta` events — always
   * captured; clients control expansion locally without a global content gate.
   */
  thinking: string;
  /**
   * The model is mid-reasoning with nothing else to show yet (no answer text, no
   * tool work). Drives the footer "thinking…" hint before inline reasoning
   * arrives; not rendered as a top-of-message line.
   */
  thinkingActive: boolean;
  reconnecting?: StreamRetryState;
  /**
   * When the run started, from the run's own `agent_start` (`started_at_ms`).
   *
   * The *run's* clock, not this client's: a client that joins a reply already in
   * flight receives no `agent_start` on the push lane (it is the run's first
   * event), so without the log it can only time the reply from the moment it
   * started watching — which reads as "0s" on a reply that has been running for
   * minutes. Absent when the log carries no start (a legacy run, or a feed that
   * begins mid-run).
   */
  startedAtMs?: number;
  /** Wall-clock duration the run reported on `agent_end` (`duration_ms`). */
  durationMs?: number;
  /**
   * The stream ended before the model finished: the agent's `agent_end` carried
   * reason "incomplete", so `content` is a truncated prefix. Mirrors desktop's
   * stream `complete` flag (responseInterrupted) — both ends must treat a
   * cut-off reply as failed, never as a clean completion.
   */
  truncated: boolean;
  /**
   * The user cancelled the run: the agent's `agent_end` carried `state:
   * "cancelled"` (distinct from a truncated stream, which is `reason:
   * "incomplete"`). The reply is a partial prefix and must not render as a
   * clean completion, but it is not a failure either.
   */
  stopped: boolean;
}

/**
 * Ordered placeholder: a text run or a reference to a tool by id. The tool's
 * latest state lives in the `toolActivities` map; the slot only fixes position.
 */
type Slot
  = | { type: "text"; text: string }
    | { type: "thinking"; text: string; blockId?: string }
    | { type: "tool"; id: string }
    | {
        type: "compaction";
        id: string;
        /** Checkpoint the committed divider renders (absent while it is pending). */
        checkpointId?: string;
        tokensBefore: number;
        /** Agent estimate of the next turn's input tokens (0 until committed). */
        tokensAfter: number;
        trigger?: string;
        status: "running" | "completed" | "failed";
        error?: string;
      };

interface ToolActivity {
  shellResult?: import("./shellResult").ShellResult;
  id: string;
  kind: Exclude<AgentActivityKind, "thinking">;
  status: AgentActivityItem["status"];
  target?: string;
  detail?: string;
  argsText?: string;
  order: number;
  /** Sequence of the first execution start. Input streaming only opens a row. */
  executionOrder?: number;
  /**
   * The call's own identity and its run, carried so a row whose target the feed
   * omitted can fetch it when opened (`get_tool_call_args`). The live lane drops
   * a shell call's arguments now, so this is what keeps the command reachable
   * there — the same contract the persisted projection has.
   */
  toolCallId?: string;
  runId?: string;
}

/**
 * A stateful, incremental projector over a run's event log. The live-preview
 * poll fetches only the events it hasn't seen (`list_run_events_since`) and
 * ingests them here, so each tick costs O(new events) for parsing plus
 * O(slots) for the snapshot — instead of re-parsing and re-projecting the
 * whole log on every update (O(n) per update, O(n²) over a run).
 */
export interface RunProjector {
  /** Highest event sequence ingested so far (-1 when none). */
  readonly lastSequence: number;
  /**
   * Ingest a batch of events and return the current projection snapshot.
   * Batches are sorted by sequence internally; events already ingested
   * (sequence <= lastSequence) are skipped, so overlapping batches are safe.
   */
  ingest: (events: RunEvent[]) => AssistantRunProjection;
  /** Append in arrival order without rebuilding a render snapshot. */
  append: (event: RunEvent) => void;
  snapshot: () => AssistantRunProjection;
  /** Independent mutable accumulator for cancellable/cooperative replay. */
  fork: () => RunProjector;
  /** Conservative size of closure-owned strings/collections for cache budgets. */
  estimatedBytes: () => number;
}

interface ProjectorCheckpoint {
  contentOffsets: Map<string, number>;
  toolActivities: Map<string, ToolActivity>;
  slots: Slot[];
  slottedToolIds: Set<string>;
  openTextIndex: number;
  openThinkingIndex: number;
  activeThinkingIndices: Array<[string, number]>;
  content: string;
  thinking: boolean;
  sawVisibleWork: boolean;
  activeToolCallId: string | null;
  usageOutputSum: number;
  reasoningTokens?: number;
  sawUsageEvent: boolean;
  agentEndOutput: number;
  startedAtMs?: number;
  durationMs?: number;
  truncated: boolean;
  stopped: boolean;
  reconnecting?: StreamRetryState;
  lastSequence: number;
}

export function createRunProjector(options?: { preferEndTokens?: boolean }): RunProjector {
  return createProjector(options);
}

function createProjector(options?: { preferEndTokens?: boolean }, initial?: ProjectorCheckpoint): RunProjector {
  const contentOffsets = new Map(initial?.contentOffsets);
  const toolActivities = new Map<string, ToolActivity>();
  // Ordered timeline of the exchange. Text accumulates into the open text slot;
  // each tool call pins a slot at the point it started.
  const slots: Slot[] = [];
  const slottedToolIds = new Set<string>();
  let openText: Extract<Slot, { type: "text" }> | null = null;
  // The currently-open reasoning block; thinking_delta text appends here so each
  // block keeps its own position in the timeline (interleaved with text/tools).
  let openThinking: Extract<Slot, { type: "thinking" }> | null = null;
  // A provider can emit a trailing delta for a reasoning block after it has
  // already started answer text. Keep lifecycle identity separate from the
  // currently rendered tail so that late delta rejoins its original block.
  const activeThinking = new Map<string, Extract<Slot, { type: "thinking" }>>();
  let content = "";
  let thinking = false;
  let sawVisibleWork = false;
  let activeToolCallId: string | null = null;
  // Output tokens: prefer summing per-call `usage` events; fall back to the
  // `agent_end` total only when no per-call usage was streamed.
  let usageOutputSum = 0;
  let reasoningTokens: number | undefined;
  let sawUsageEvent = false;
  let agentEndOutput = 0;
  // The run's own clock, from the log rather than from this client's arrival
  // time: see `AssistantRunProjection.startedAtMs`.
  let startedAtMs: number | undefined;
  let durationMs: number | undefined;
  // Set when the agent's `agent_end` carries reason "incomplete" — the stream
  // was truncated before a genuine finish (mirrors the Rust bridge's
  // `agent_end_incomplete`).
  let truncated = false;
  // Set when the agent's `agent_end` carried `state: "cancelled"` — the user
  // stopped the run (distinct from a truncated stream).
  let stopped = false;
  let reconnecting: StreamRetryState | undefined;
  let lastSequence = -1;

  if (initial) {
    for (const [id, tool] of initial.toolActivities) toolActivities.set(id, { ...tool });
    for (const slot of initial.slots) slots.push({ ...slot });
    for (const id of initial.slottedToolIds) slottedToolIds.add(id);
    const textSlot = slots[initial.openTextIndex];
    const thinkingSlot = slots[initial.openThinkingIndex];
    openText = textSlot?.type === "text" ? textSlot : null;
    openThinking = thinkingSlot?.type === "thinking" ? thinkingSlot : null;
    for (const [id, index] of initial.activeThinkingIndices) {
      const slot = slots[index];
      if (slot?.type === "thinking") activeThinking.set(id, slot);
    }
    content = initial.content;
    thinking = initial.thinking;
    sawVisibleWork = initial.sawVisibleWork;
    activeToolCallId = initial.activeToolCallId;
    usageOutputSum = initial.usageOutputSum;
    reasoningTokens = initial.reasoningTokens;
    sawUsageEvent = initial.sawUsageEvent;
    agentEndOutput = initial.agentEndOutput;
    startedAtMs = initial.startedAtMs;
    durationMs = initial.durationMs;
    truncated = initial.truncated;
    stopped = initial.stopped;
    reconnecting = initial.reconnecting ? { ...initial.reconnecting } : undefined;
    lastSequence = initial.lastSequence;
  }

  function processEvent(event: RunEvent) {
    const payload = applyContentRange(eventPayload(event, event.payload), event.eventType, contentOffsets);

    if (event.eventType === "stream_retry") {
      if (isRecord(payload)) {
        const { attempt, maxRetries, delayMs } = payload;
        if (typeof attempt === "number" && Number.isSafeInteger(attempt) && attempt > 0
          && typeof maxRetries === "number" && Number.isSafeInteger(maxRetries) && maxRetries >= attempt
          && typeof delayMs === "number" && Number.isSafeInteger(delayMs) && delayMs >= 0) {
          reconnecting = { attempt, maxRetries, delayMs };
        }
      }
      return;
    }

    if (event.eventType === "stream_resumed" || event.eventType === "output_stream_continuing"
      || event.eventType === "error" || event.eventType === "agent_end")
      reconnecting = undefined;

    if (event.eventType === "usage") {
      usageOutputSum += usageOutputTokens(payload);
      const reasoning = usageReasoningTokens(payload);
      if (reasoning !== undefined)
        reasoningTokens = (reasoningTokens ?? 0) + reasoning;
      sawUsageEvent = true;
      return;
    }

    if (event.eventType === "agent_start") {
      // Zero is not a start time (`started_at_ms` absent or never set), and the
      // footer's elapsed readout must not count from the epoch.
      const start = optionalNumberFromPayload(payload, ["started_at_ms", "startedAtMs"]);
      if (start !== undefined && start > 0)
        startedAtMs = start;
      return;
    }

    if (event.eventType === "agent_end") {
      agentEndOutput = usageOutputTokens(payload);
      // The final total replaces a possibly partial sum after a late attach.
      reasoningTokens = usageReasoningTokens(payload) ?? reasoningTokens;
      // Zero *is* a duration here (a run that finished inside the same
      // millisecond), so absence and zero must not be conflated.
      const elapsed = optionalNumberFromPayload(payload, ["duration_ms", "durationMs"]);
      if (elapsed !== undefined && elapsed >= 0)
        durationMs = elapsed;
      for (const slot of slots) {
        if (slot.type === "compaction" && slot.status === "running") {
          slot.status = "failed";
          slot.error = "compaction interrupted before completion";
        }
      }
      // The run is over, so no call can still be working: one left without a
      // result was cut off with the run. Left "running" it kept the row pulsing
      // under an answer that had already been written.
      for (const [id, activity] of toolActivities) {
        if (activity.status === "running")
          toolActivities.set(id, { ...activity, status: "interrupted" });
      }
      activeToolCallId = null;
      if (isRecord(payload)) {
        if (payload.reason === "incomplete")
          truncated = true;
        // The user cancelled the run (distinct from an incomplete stream).
        if (payload.state === "cancelled")
          stopped = true;
      }
      return;
    }

    if (event.eventType === "text_start" || event.eventType === "text_end") {
      openText = null;
      return;
    }

    if (event.eventType === "text_chunk") {
      const text = textFromPayload(payload);
      content += text;
      // Text does not implicitly close reasoning. Some providers send the first
      // answer token before the final reasoning delta; only thinking_end (or a
      // new thinking_start) establishes the reasoning block boundary.
      if (!openText) {
        openText = { type: "text", text: "" };
        slots.push(openText);
      }
      openText.text += text;
      if (text.trim()) {
        sawVisibleWork = true;
      }
      return;
    }

    if (event.eventType === "thinking_start") {
      thinking = true;
      const blockId = blockIdFromPayload(payload);
      // Open a new reasoning slot at this point in the timeline. A text run ends
      // here so the block sits between the surrounding text/tools, not hoisted.
      openThinking = { type: "thinking", text: "", ...(blockId ? { blockId } : {}) };
      slots.push(openThinking);
      if (blockId) activeThinking.set(blockId, openThinking);
      openText = null;
      return;
    }

    if (event.eventType === "thinking_delta") {
      const text = textFromPayload(payload);
      if (text) {
        const blockId = blockIdFromPayload(payload);
        const identifiedBlock = blockId ? activeThinking.get(blockId) : undefined;
        if (identifiedBlock) {
          identifiedBlock.text += text;
          openThinking = identifiedBlock;
          return;
        }
        // Tolerate a delta without a preceding start by opening a block lazily.
        if (!openThinking) {
          openThinking = { type: "thinking", text: "", ...(blockId ? { blockId } : {}) };
          slots.push(openThinking);
          if (blockId) activeThinking.set(blockId, openThinking);
          openText = null;
        }
        openThinking.text += text;
      }
      return;
    }

    if (event.eventType === "thinking_end") {
      const blockId = blockIdFromPayload(payload);
      if (blockId) activeThinking.delete(blockId);
      else activeThinking.clear();
      thinking = activeThinking.size > 0;
      if (!blockId || openThinking?.blockId === blockId) openThinking = null;
      return;
    }

    if (event.eventType === "compaction_started") {
      const id = isRecord(payload) && typeof payload.operation_id === "string"
        ? payload.operation_id
        : `pending_${event.runId}_${event.sequence}`;
      if (!slots.some(slot => slot.type === "compaction" && slot.id === id)) slots.push({
        type: "compaction",
        id,
        tokensBefore: 0,
        tokensAfter: 0,
        ...(isRecord(payload) && typeof payload.trigger === "string" ? { trigger: payload.trigger } : {}),
        status: "running",
      });
      openText = null;
      openThinking = null;
      return;
    }

    // Context compaction committed durably. Replace its pending marker when
    // possible; released run journals may still contain `compaction_end`.
    if (event.eventType === "compaction_end" || event.eventType === "compaction_committed") {
      const record = isRecord(payload) ? payload : null;
      if (!record || record.aborted !== true) {
        const operationId = record && typeof record.operation_id === "string"
          ? record.operation_id
          : null;
        const id = record && typeof record.checkpoint_id === "string"
          ? record.checkpoint_id
          : `legacy_${event.runId}_${event.sequence}`;
        const pending = operationId
          ? slots.find(slot => slot.type === "compaction" && slot.id === operationId)
          : undefined;
        if (pending?.type === "compaction") {
          pending.id = id;
          if (record && typeof record.checkpoint_id === "string")
            pending.checkpointId = record.checkpoint_id;
          pending.tokensBefore = numberFromPayload(payload, ["tokens_before", "tokensBefore"]);
          pending.tokensAfter = numberFromPayload(payload, ["tokens_after", "tokensAfter"]);
          if (record && typeof record.trigger === "string")
            pending.trigger = record.trigger;
          pending.status = "completed";
          delete pending.error;
        } else if (!slots.some(slot => slot.type === "compaction" && slot.id === id)) {
          slots.push({
            type: "compaction",
            id,
            ...(record && typeof record.checkpoint_id === "string"
              ? { checkpointId: record.checkpoint_id }
              : {}),
            tokensBefore: numberFromPayload(payload, ["tokens_before", "tokensBefore"]),
            tokensAfter: numberFromPayload(payload, ["tokens_after", "tokensAfter"]),
            ...(record && typeof record.trigger === "string" ? { trigger: record.trigger } : {}),
            status: "completed",
          });
        }
        openText = null;
        openThinking = null;
      }
      return;
    }

    if (event.eventType === "compaction_unchanged") {
      const operationId = isRecord(payload) ? payload.operation_id : undefined;
      const index = slots.findIndex(slot => slot.type === "compaction" && slot.id === operationId && slot.status === "running");
      // No checkpoint was created. Do not leave a pending divider behind or
      // present a reused result as another successful compaction.
      if (index >= 0) slots.splice(index, 1);
      return;
    }

    if (event.eventType === "compaction_failed") {
      const operationId = isRecord(payload) && typeof payload.operation_id === "string"
        ? payload.operation_id
        : `failed_${event.runId}_${event.sequence}`;
      const error = isRecord(payload) && typeof payload.error === "string"
        ? payload.error
        : undefined;
      const pending = slots.find(slot => slot.type === "compaction" && slot.id === operationId);
      if (pending?.type === "compaction") {
        pending.status = "failed";
        pending.error = error;
      } else {
        slots.push({
          type: "compaction",
          id: operationId,
          tokensBefore: 0,
          tokensAfter: 0,
          ...(isRecord(payload) && typeof payload.trigger === "string" ? { trigger: payload.trigger } : {}),
          status: "failed",
          ...(error ? { error } : {}),
        });
      }
      openText = null;
      openThinking = null;
      return;
    }

    if (event.eventType === "toolcall_start" || event.eventType === "tool_start") {
      const tool = toolFromPayload(payload, event.sequence, event.runId);
      if (tool) {
        activeToolCallId = tool.id;
        const started = toolActivities.get(tool.id);
        // The same call's start can arrive twice — a replayed window, a realigned
        // event log — and its row keeps the slot it was given the first time.
        // Keep settled rows stable until a result arrives for the same call.
        if (started && started.status !== "running") {
          activeToolCallId = null;
          return;
        }
        const inputOnly = isRecord(payload) && payload.phase === "input";
        toolActivities.set(tool.id, {
          ...started,
          ...tool,
          executionOrder: started?.executionOrder ?? (inputOnly ? undefined : tool.order),
          status: "running",
        });
        if (!slottedToolIds.has(tool.id)) {
          slots.push({ type: "tool", id: tool.id });
          slottedToolIds.add(tool.id);
        }
        // A tool call ends the current text/thinking run; later output opens a
        // fresh slot so ordering is preserved.
        openText = null;
        openThinking = null;
        sawVisibleWork = true;
      }
      return;
    }

    if (event.eventType === "tool_delta" || event.eventType === "toolcall_delta") {
      if (!activeToolCallId)
        return;

      const existing = toolActivities.get(activeToolCallId);
      if (!existing)
        return;

      // Some providers periodically send the entire accumulated argument
      // string instead of a fragment. The agent preserves that distinction in
      // the wire payload, so replaying such a delta must replace rather than
      // duplicate the prior prefix.
      const deltaText = textFromPayload(payload);
      const nextArgsText = isRecord(payload) && payload.snapshot === true
        ? deltaText
        : `${existing.argsText ?? ""}${deltaText}`;
      const target = targetFromToolArgs(existing.kind, nextArgsText);
      toolActivities.set(activeToolCallId, {
        ...existing,
        argsText: nextArgsText,
        ...(target
          ? {
              detail: target,
              target: singleLine(target),
            }
          : {}),
      });
      return;
    }

    if (event.eventType === "tool_end" || event.eventType === "tool_result") {
      const tool = toolFromPayload(payload, event.sequence, event.runId);
      const explicitId = explicitToolId(payload);
      // A result may omit the tool name (some serializers drop it); resolve it
      // by the explicit id against an already-tracked tool so the row still
      // completes instead of reading "running" forever.
      const toolId = explicitId
        ?? (tool ? latestRunningToolId(toolActivities, tool.kind) : undefined)
        ?? tool?.id;
      if (!toolId)
        return;
      const existing = toolActivities.get(toolId);
      if (!tool) {
        if (!existing)
          return;
        if (activeToolCallId === toolId)
          activeToolCallId = null;
        // An explicit result supersedes an inferred interruption. Preserve
        // an existing result if this is a replay.
        if (!hasToolResult(existing))
          toolActivities.set(toolId, {
            ...existing,
            shellResult: shellResult(isRecord(payload) ? payload.shell_result : undefined),
            status: hasToolError(payload, existing.detail) ? "failed" : "completed",
          });
        // Only an end that names the call proves the calls before it stopped; a
        // result resolved by "latest running of this kind" says nothing about
        // which one it belonged to, so it settles nothing but its own row.
        if (explicitId)
          settleEarlierRunning(toolActivities, existing.executionOrder ?? existing.order);
        sawVisibleWork = true;
        return;
      }

      if (activeToolCallId === toolId)
        activeToolCallId = null;
      toolActivities.set(toolId, {
        ...existing,
        ...tool,
        id: toolId,
        shellResult: shellResult(isRecord(payload) ? payload.shell_result : undefined),
        // A call that already reported keeps that report: this is a replay of
        // its end, and a failed call must not be turned into a completed one.
        status: existing && hasToolResult(existing)
          ? existing.status
          : hasToolError(payload, existing?.detail ?? tool.detail) ? "failed" : "completed",
        order: existing?.order ?? tool.order,
        // The end event carries the result, not the args, so `tool.target` is
        // usually undefined here — keep the target/detail captured while the
        // args streamed instead of letting the spread clobber them.
        target: tool.target ?? existing?.target,
        detail: tool.detail ?? existing?.detail,
      });
      // The agent executes a step's calls strictly in order, so a call that
      // reports by id proves every call started before it has already stopped.
      // One that is still "running" there lost its own end: settle it now, at the
      // place it stopped, instead of leaving a live row wedged in the middle of
      // the work that came after it (see `settleEarlierRunning`). A result only
      // found by "latest running of this kind" names no call and proves nothing.
      if (explicitId)
        settleEarlierRunning(toolActivities, existing?.executionOrder ?? existing?.order ?? tool.order);
      // A result without a preceding start still deserves a slot.
      if (!slottedToolIds.has(toolId)) {
        slots.push({ type: "tool", id: toolId });
        slottedToolIds.add(toolId);
        // A recovered result establishes the same timeline boundary as a
        // start. Otherwise later text keeps growing the slot before this tool.
        openText = null;
        openThinking = null;
      }
      sawVisibleWork = true;
    }
  }

  function snapshot(): AssistantRunProjection {
    const segments = buildSegments(slots, toolActivities);

    // Flat activity list kept for back-compat (legacy render path / callers).
    const items = collapseToolActivities([...toolActivities.values()].sort((a, b) => a.order - b.order));
    // Mid-reasoning with nothing visible yet. Reported as a flag (consumed by the
    // footer hint) rather than injected as a top-of-message "thinking" activity.
    const thinkingActive = Boolean(thinking) && !content.trim() && !sawVisibleWork;

    // Concatenated reasoning (blocks joined by blank lines) — the inline segments
    // carry the ordered form; this is the whole-exchange text for any non-inline use.
    const thinkingText = slots
      .filter((slot): slot is Extract<Slot, { type: "thinking" }> => slot.type === "thinking")
      .map(slot => slot.text.trim())
      .filter(Boolean)
      .join("\n\n");

    return {
      activityItems: items,
      content,
      segments,
      // Desktop prefers summing per-call usage. A late-joining mobile client
      // only saw the run's tail, so its sum understates the total — it prefers
      // the authoritative agent_end total instead (opt-in via the option).
      outputTokens: options?.preferEndTokens
        ? (agentEndOutput || usageOutputSum)
        : (sawUsageEvent ? usageOutputSum : agentEndOutput),
      ...(reasoningTokens === undefined ? {} : { reasoningTokens }),
      thinking: thinkingText,
      thinkingActive,
      ...(reconnecting ? { reconnecting: { ...reconnecting } } : {}),
      ...(startedAtMs === undefined ? {} : { startedAtMs }),
      ...(durationMs === undefined ? {} : { durationMs }),
      truncated,
      stopped,
    };
  }

  return {
    append(event) {
      // Same ordering/dedup semantics as ingest([event]), including an older
      // event arriving after a newer one. Do not sort across arrival batches.
      if (!(event.sequence <= lastSequence)) processEvent(event);
      lastSequence = Math.max(lastSequence, event.sequence);
    },
    snapshot,
    estimatedBytes() {
      let bytes = 256 + content.length * 2 + slots.length * 128 + toolActivities.size * 256;
      for (const slot of slots) for (const value of Object.values(slot)) {
        if (typeof value === "string") bytes += 24 + value.length * 2;
      }
      for (const tool of toolActivities.values()) for (const value of Object.values(tool)) {
        if (typeof value === "string") bytes += 24 + value.length * 2;
      }
      for (const id of slottedToolIds) bytes += 32 + id.length * 2;
      return bytes;
    },
    fork: () => createProjector(options, {
      contentOffsets, toolActivities, slots, slottedToolIds,
      openTextIndex: openText ? slots.indexOf(openText) : -1,
      openThinkingIndex: openThinking ? slots.indexOf(openThinking) : -1,
      activeThinkingIndices: [...activeThinking].map(([id, slot]) => [id, slots.indexOf(slot)]),
      content, thinking, sawVisibleWork, activeToolCallId,
      usageOutputSum, reasoningTokens, sawUsageEvent, agentEndOutput, startedAtMs, durationMs, truncated, stopped,
      reconnecting, lastSequence,
    }),
    get lastSequence() {
      return lastSequence;
    },
    ingest(events) {
      const sorted = [...events].sort((a, b) => a.sequence - b.sequence);
      for (const event of sorted) {
        // Skip already-ingested events (overlapping batches), but compare
        // against the pre-batch watermark so two events sharing one sequence
        // within a single batch are both processed.
        if (event.sequence <= lastSequence)
          continue;
        processEvent(event);
      }
      if (sorted.length > 0) {
        lastSequence = Math.max(lastSequence, sorted[sorted.length - 1]!.sequence);
      }
      return snapshot();
    },
  };
}

/** One-shot full projection (settle path, tests): project the entire log. */
export function buildAssistantRunProjection(events: RunEvent[]): AssistantRunProjection {
  return createRunProjector().ingest(events);
}

function numberFromPayload(payload: unknown, keys: string[]): number {
  return optionalNumberFromPayload(payload, keys) ?? 0;
}

/** The first numeric field of `payload`, or undefined when none is present. */
function optionalNumberFromPayload(payload: unknown, keys: string[]): number | undefined {
  if (!isRecord(payload))
    return undefined;
  for (const key of keys) {
    const value = payload[key];
    if (typeof value === "number" && Number.isFinite(value))
      return value;
  }
  return undefined;
}

function usageReasoningTokens(payload: unknown): number | undefined {
  const usage = isRecord(payload) && isRecord(payload.usage) ? payload.usage : payload;
  return optionalNumberFromPayload(usage, ["reasoning_tokens"]);
}

function blockIdFromPayload(payload: unknown): string | undefined {
  if (!isRecord(payload)) return undefined;
  return stringValue(payload.block_id) ?? stringValue(payload.blockId);
}

/**
 * Output (completion) tokens from a usage-bearing event. The gRPC StreamEvent
 * nests the raw `Usage` under a `usage` key (`{type,usage:{completion_tokens}}`),
 * matching how the TUI reads it; we also tolerate a flat shape just in case.
 */
function usageOutputTokens(payload: unknown): number {
  if (!isRecord(payload))
    return 0;
  const usage = isRecord(payload.usage) ? payload.usage : payload;
  return numberFromPayload(usage, ["completion_tokens", "output_tokens"]);
}

/**
 * Walk the ordered slots into renderable segments. Adjacent tool slots (ignoring
 * whitespace-only text between them) are grouped with the same collapse rules as
 * the flat list, so a burst of edits still reads as "Edited N files" — but real
 * prose between tools keeps them as separate inline lines.
 */
function buildSegments(
  slots: Slot[],
  toolActivities: Map<string, ToolActivity>,
): MessageSegment[] {
  const segments: MessageSegment[] = [];
  let index = 0;

  while (index < slots.length) {
    const slot = slots[index];
    if (!slot)
      break;

    if (slot.type === "text") {
      if (slot.text.trim()) {
        segments.push({ kind: "text", id: `text_${index}`, text: slot.text });
      }
      index += 1;
      continue;
    }

    if (slot.type === "thinking") {
      // A reasoning block is shown from its boundary alone. Under the lean feed
      // the deltas never arrive, so an empty slot is the normal case there and
      // must still produce the row — it is the only indication that the model
      // reasoned at all. (`text` stays for the full feed, which still renders
      // the body when the row is expanded.)
      segments.push({ kind: "thinking", id: `thinking_${index}`, text: slot.text });
      index += 1;
      continue;
    }

    if (slot.type === "compaction") {
      segments.push({
        kind: "compaction",
        id: slot.id,
        ...(slot.checkpointId ? { checkpointId: slot.checkpointId } : {}),
        ...(slot.tokensBefore > 0 ? { tokensBefore: slot.tokensBefore } : {}),
        ...(slot.tokensAfter > 0 ? { tokensAfter: slot.tokensAfter } : {}),
        ...(slot.trigger ? { trigger: slot.trigger } : {}),
        ...(slot.status !== "completed" ? { status: slot.status } : {}),
        ...(slot.error ? { error: slot.error } : {}),
      });
      index += 1;
      continue;
    }

    // Gather a run of adjacent tool slots, hopping over whitespace-only text.
    const run: ToolActivity[] = [];
    let cursor = index;
    while (cursor < slots.length) {
      const current = slots[cursor];
      if (!current)
        break;
      if (current.type === "tool") {
        const tool = toolActivities.get(current.id);
        if (tool)
          run.push(tool);
        cursor += 1;
        continue;
      }
      // A compaction marker breaks the tool run — it renders as its own divider.
      if (current.type === "compaction")
        break;
      // Only whitespace-only *text* is glue between tools. A reasoning slot with
      // no body is a row of its own — the lean feed never streams its deltas, so
      // treating the empty slot as glue would swallow the row (and merge the tool
      // calls on either side of it into one burst).
      if (current.type === "text" && !current.text.trim()) {
        cursor += 1;
        continue;
      }
      break;
    }

    for (const item of collapseToolActivities(run)) {
      segments.push({ kind: "activity", id: item.id, item });
    }
    index = cursor;
  }

  return segments;
}

function latestRunningToolId(
  toolActivities: Map<string, ToolActivity>,
  kind: ToolActivity["kind"],
) {
  const latestRunning = [...toolActivities.values()]
    .filter(item => item.kind === kind && item.status === "running")
    .sort((a, b) => b.order - a.order);
  return latestRunning.find(item => item.executionOrder !== undefined)?.id ?? latestRunning[0]?.id;
}

/**
 * Settle the calls that started before a call that just reported and never
 * reported themselves.
 *
 * The agent runs a step's calls strictly in order (`execute_tools_sequential` is
 * its only mode, because parallel tools would need write-conflict semantics it
 * does not have), so a call that reported proves everything started before it
 * has already stopped. One still marked "running" there is not live progress; it
 * lost its own end — a replayed window, a realigned log, an interrupted call
 * whose result was never written. It is reported as `interrupted`, which is what
 * the row is: neither running, nor completed, nor failed.
 */
function settleEarlierRunning(toolActivities: Map<string, ToolActivity>, order: number) {
  for (const [id, activity] of toolActivities) {
    // A batch can announce every call's inputs before executing the first.
    if (activity.status === "running" && activity.executionOrder !== undefined && activity.executionOrder < order)
      toolActivities.set(id, { ...activity, status: "interrupted" });
  }
}

function hasToolResult(activity: ToolActivity) {
  return activity.status === "completed" || activity.status === "failed";
}

function collapseToolActivities(tools: ToolActivity[]): AgentActivityItem[] {
  const items: AgentActivityItem[] = [];
  const runs = foldCollapsibleRuns(tools, tool =>
    tool.status === "completed" && COLLAPSIBLE_KINDS.has(tool.kind) ? tool.kind : null);

  for (const run of runs) {
    if (!run.collapsed) {
      items.push(toActivityItem(run.item));
      continue;
    }
    // Shell counts every call (each command stands on its own); file tools count
    // distinct files so "Edited 3 files" matches the expanded list even when the
    // same file was touched several times in the burst. The kept children back
    // both the collapsed preview and the expanded rows.
    const childTools = run.kind === "shell" ? run.group : dedupeByTarget(run.group);
    items.push({
      id: `${run.kind}_${run.group[0]!.order}_group`,
      kind: run.kind,
      status: "completed",
      count: childTools.length,
      children: childTools.map(toActivityItem),
    });
  }

  return items;
}

function toActivityItem(tool: ToolActivity): AgentActivityItem {
  return {
    id: tool.id,
    kind: tool.kind,
    status: tool.status,
    target: tool.target,
    detail: tool.detail,
    shellResult: tool.shellResult,
    ...(tool.toolCallId && tool.runId
      ? { toolCallId: tool.toolCallId, runId: tool.runId }
      : {}),
  };
}

function toolFromPayload(payload: unknown, sequence: number, runId?: string): ToolActivity | null {
  if (!isRecord(payload))
    return null;

  const name = stringValue(payload.tool_name)
    ?? stringValue(payload.toolName)
    ?? stringValue(payload.name);
  if (!name || !isToolKind(name))
    return null;

  const kind = asToolKind(name);
  const args = normalizeArgs(payload.tool_args ?? payload.toolArgs ?? payload.arguments);
  const target = targetFromArgs(kind, args);
  const toolCallId = explicitToolId(payload);

  return {
    id: toolCallId ?? `${name}_${sequence}`,
    kind,
    status: "running",
    target: target ? singleLine(target) : undefined,
    detail: target,
    order: sequence,
    // The identity a row needs to ask the desktop for a target the feed dropped.
    // Absent for a synthetic id (no `tool_id` on the event), which nothing can
    // look up: the row then renders what it has rather than a dead affordance.
    ...(toolCallId ? { toolCallId } : {}),
    ...(toolCallId && runId ? { runId } : {}),
  };
}

function targetFromToolArgs(
  kind: Exclude<AgentActivityKind, "thinking">,
  argsText: string,
) {
  const parsed = targetFromArgs(kind, normalizeArgs(argsText));
  if (parsed)
    return parsed;

  // Mid-stream the args JSON is still incomplete (e.g. write's `content` is
  // half-emitted), so `JSON.parse` fails and we'd show no target until the tool
  // finishes. The path/command sits at the front of the object and is usually
  // complete already — pull it straight out of the partial text.
  return partialTargetFromArgsText(kind, argsText);
}

function partialTargetFromArgsText(
  kind: Exclude<AgentActivityKind, "thinking">,
  argsText: string,
) {
  const keys = kind === "shell" ? ["command"] : ["path", "file_path", "filePath"];
  for (const key of keys) {
    const value = matchJsonStringField(argsText, key);
    if (value)
      return value;
  }
  return undefined;
}

function matchJsonStringField(text: string, key: string) {
  // Match `"key": "<complete quoted value>"` — only fires once the value's
  // closing quote has streamed in, so we never surface a truncated path.
  const match = new RegExp(`"${key}"\\s*:\\s*("(?:[^"\\\\]|\\\\.)*")`).exec(text);
  if (!match?.[1])
    return undefined;
  try {
    const parsed = JSON.parse(match[1]) as unknown;
    return typeof parsed === "string" ? parsed : undefined;
  }
  catch {
    return undefined;
  }
}

function explicitToolId(payload: unknown) {
  if (!isRecord(payload))
    return undefined;

  return stringValue(payload.tool_id)
    ?? stringValue(payload.toolID)
    ?? stringValue(payload.tool_call_id);
}

function textFromPayload(payload: unknown) {
  if (!isRecord(payload))
    return "";

  return stringValue(payload.text)
    ?? stringValue(payload.delta)
    ?? stringValue(payload.content)
    ?? "";
}

// Bare grep/diff/cmp/test exiting 1 is a normal "no match / differs / false"
// signal, not an error — exempt only that exact case so it isn't shown failed.
// `findstr` is the Windows grep (the shell tool runs via PowerShell there); `find` is
// deliberately absent — it means different things on Windows vs Unix.
const SOFT_FAIL_COMMANDS = new Set(["grep", "egrep", "fgrep", "rg", "findstr", "diff", "cmp", "test", "["]);

function hasToolError(payload: unknown, command: string | undefined) {
  if (isRecord(payload) && typeof payload.is_error === "boolean") return payload.is_error;
  if (!isRecord(payload))
    return false;
  const facts = shellResult(payload.shell_result);
  if (facts)
    return facts.is_error;
  const error = stringValue(payload.error) ?? stringValue(payload.errorText);
  if (error?.trim())
    return true;
  // A lean feed does not carry the captured output, so the agent's structured
  // outcome is the whole signal: a non-zero exit code is a failure, with the
  // same soft-fail exemption the footer path applies. `is_soft_fail` is the
  // agent's own verdict (it had the command too); it only ever exempts.
  const structured = numberValue(payload.exit_code) ?? numberValue(payload.exitCode);
  if (structured !== undefined) {
    if (structured === 0)
      return false;
    if (payload.is_soft_fail === true || payload.isSoftFail === true)
      return false;
    return !isSoftExit(structured, command);
  }
  // A shell command that runs is returned as a *successful* tool result (no
  // error field) with the exit code in a footer line at the end of the output
  // ("[exit: N]"). Treat a non-zero code as a failure so the row isn’t
  // shown as completed, except for the soft-fail exemption below.
  const exitCode = nonZeroExitCode(stringValue(payload.text) ?? stringValue(payload.result));
  if (exitCode === null)
    return false;
  return !isSoftExit(exitCode, command);
}

/** The non-zero code from the "[exit: N]" footer line, or null (exit 0 / not a shell result). */
export function nonZeroExitCode(output: string | undefined) {
  if (!output)
    return null;
  const lines = output.trimEnd().split("\n");
  const match = /^\[exit: (-?\d+)\]$/.exec(lines[lines.length - 1] ?? "");
  if (!match)
    return null;
  const code = Number(match[1]);
  return code === 0 ? null : code;
}

export function isSoftExit(exitCode: number, command: string | undefined) {
  // Only exit 1 from a *bare* soft-fail command is exempt. Any shell operator
  // makes the exit code ambiguous (pipeline/list), so those stay failures.
  if (exitCode !== 1 || !command || /[|&;\n`<>]|\$\(/.test(command))
    return false;
  // Basename of the program, tolerant of Windows paths (`\`), a `.exe` suffix,
  // and case (Windows resolves names case-insensitively).
  const token = command.trim().split(/\s+/)[0] ?? "";
  const program = pathBasename(token).toLowerCase().replace(/\.exe$/, "");
  return program ? SOFT_FAIL_COMMANDS.has(program) : false;
}

function stringValue(value: unknown) {
  return typeof value === "string" ? value : undefined;
}

function numberValue(value: unknown) {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}
