import type { AgentMessage } from "@future-os/thread-projection";
import { upsertUserMessage } from "@future-os/thread-projection";

/** UI ids can be optimistic; a run binds the persisted and live exchange. */
export function historyMessageKey(message: AgentMessage): string {
  return message.runId ? `${message.role}:${message.runId}` : message.id;
}

/**
 * Reconcile a tail snapshot without deleting newer writes or remounting rows.
 *
 * `truncated` is the page's own statement that it does not begin at a question:
 * the host serves a turn larger than a page from its newest rows and says so
 * (`ExchangeStart`/`trim_to_budget`). Such a page projects to a fragment, and a
 * fragment matches nothing on screen — which is why it must never be treated as
 * the whole conversation.
 */
export function reconcileThreadHistory(
  current: AgentMessage[],
  incoming: AgentMessage[],
  atRequest: AgentMessage[],
  keepOlder: boolean,
  settle: boolean,
  truncated = false,
): { messages: AgentMessage[]; keptOlder: boolean; gapBeforeId?: string } {
  if (!incoming.length && current.length)
    return { messages: current, keptOlder: true };
  const existing = new Map(current.map(message => [historyMessageKey(message), message]));
  const baseline = new Map(atRequest.map(message => [historyMessageKey(message), message]));
  const incomingKeys = new Set(incoming.map(historyMessageKey));
  const first = incoming[0];
  const anchor = keepOlder && first ? current.findIndex(message => historyMessageKey(message) === historyMessageKey(first)) : -1;
  const tail = incoming.map((message) => {
    const key = historyMessageKey(message);
    const previous = existing.get(key);
    if (!previous)
      return message;
    if (previous !== baseline.get(key) || (previous.status === "streaming" && !settle))
      return previous;
    const merged = { ...message, id: previous.id, attachments: message.attachments ?? previous.attachments };
    const fields = new Set([...Object.keys(previous), ...Object.keys(merged)]) as Set<keyof AgentMessage>;
    return [...fields].every(field => previous[field] === merged[field]) ? previous : merged;
  });
  // The page begins inside a turn the reader already has above it: a turn too
  // large for one page is served from its newest rows, so the question that
  // turn belongs to is not in the page and there is nothing on screen for it to
  // anchor to (`anchor === -1`). That makes the page a fragment, not the
  // conversation — rebuilding the transcript from it deleted every question and
  // reply already loaded and left one answer with no question above it, which is
  // the conversation that read as "all my prompts are gone".
  if (keepOlder && current.length && first && anchor === -1) {
    if (truncated) {
      // A truncated page is a slice of one turn, so it replaces nothing: fold
      // its rows into what is on screen (in place for rows already held, by time
      // for the new ones) and keep the rest. Only rows whose key is unique on
      // both sides are folded in place — a run's several replies share one key,
      // and folding by key alone would write the page's last reply over all of
      // them.
      const pageRows = uniqueRows(tail);
      const applied = new Set<string>();
      const folded = current.map((message) => {
        const row = pageRows.get(historyMessageKey(message));
        if (!row)
          return message;
        applied.add(row.id);
        return row;
      });
      const onScreen = new Set(current.map(message => message.id));
      const fresh = tail.filter(message => !applied.has(message.id) && !onScreen.has(message.id));
      return { messages: mergeLocalOnly(folded, fresh), keptOlder: true };
    }
    // A complete page above the rows on screen is a normal (if rare) tail read:
    // it is newer history, and what precedes it is still the conversation.
    const prefix = olderThan(current, first).filter(message => !incomingKeys.has(historyMessageKey(message)));
    if (prefix.length) {
      const prefixKeys = new Set(prefix.map(historyMessageKey));
      return {
        messages: placeLocalWrites([...prefix, ...tail], pendingWrites(current, incomingKeys, prefixKeys, baseline)),
        keptOlder: true,
        // A retained prefix is not evidence that the intervening pages are
        // loaded. Older reads must fill the gap immediately before this tail.
        gapBeforeId: first.id,
      };
    }
  }
  // A row before the anchor that the page's tail also carries (same run key,
  // e.g. a streaming bubble the page's divider-first fragment repeats) must not
  // stay in the prefix: `tail` resolves that key to the row already on screen,
  // and keeping both renders the same reply twice around the divider.
  const prefix = anchor > 0
    ? current.slice(0, anchor).filter(message => !incomingKeys.has(historyMessageKey(message)))
    : [];
  const prefixKeys = new Set(prefix.map(historyMessageKey));
  const placed = [...prefix, ...tail];
  const messages = placeLocalWrites(placed, pendingWrites(current, incomingKeys, prefixKeys, baseline));
  return {
    messages: messages.length === current.length && messages.every((message, index) => message === current[index]) ? current : messages,
    keptOlder: prefix.length > 0,
  };
}

/** Rows whose history key names exactly this row (a run's replies share one key). */
function uniqueRows(messages: AgentMessage[]): Map<string, AgentMessage> {
  const counts = new Map<string, number>();
  for (const message of messages) {
    const key = historyMessageKey(message);
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  const rows = new Map<string, AgentMessage>();
  for (const message of messages) {
    const key = historyMessageKey(message);
    if (counts.get(key) === 1)
      rows.set(key, message);
  }
  return rows;
}

/** Rows on screen the page does not hold and that arrived after (or during) the read. */
function pendingWrites(
  current: AgentMessage[],
  incomingKeys: Set<string>,
  keptKeys: Set<string>,
  baseline: Map<string, AgentMessage>,
): AgentMessage[] {
  return current.filter((message) => {
    const key = historyMessageKey(message);
    return !incomingKeys.has(key) && !keptKeys.has(key)
      && (message !== baseline.get(key) || message.status === "streaming"
        || message.id.startsWith("pending") || message.id.startsWith("local_assistant"));
  });
}

/**
 * Put rows the page does not carry back into the transcript.
 *
 * A prompt the page does not hold goes above the reply that answers it, and the
 * clock cannot say where that is: a live bubble is stamped with its run's start,
 * which precedes the prompt's own entry time by a few milliseconds, so a prompt
 * that arrived while this reload was in flight landed BELOW the empty answer
 * being written for it (prompt sent from the phone, read on the desktop). The
 * run id can — it is the same pairing `upsertUserMessage` uses when the prompt
 * arrives as an event instead.
 */
function placeLocalWrites(messages: AgentMessage[], pending: AgentMessage[]): AgentMessage[] {
  if (!pending.length)
    return messages;
  const pendingPrompts: AgentMessage[] = [];
  const pendingRest: AgentMessage[] = [];
  for (const message of pending) {
    if (message.role === "user" && message.runId)
      pendingPrompts.push(message);
    else
      pendingRest.push(message);
  }
  // Prompts go in first: a reply the page already carries is what places them,
  // and an optimistic bubble of the same local exchange must stay *below* its
  // prompt (a reply above a nameless reply reads as that reply's snapshot).
  let placed = messages;
  for (const prompt of pendingPrompts) {
    // Only a prompt whose reply is already on screen can be placed by identity;
    // one whose run never reached the agent still belongs at its own time.
    const answered = placed.some(existing => existing.role === "assistant"
      && (existing.runId === prompt.runId || existing.inFlightRunId === prompt.runId));
    placed = answered ? upsertUserMessage(placed, prompt) : mergeLocalOnly(placed, [prompt]);
  }
  return mergeLocalOnly(placed, pendingRest);
}

/**
 * The leading rows of `current` that predate `first`, i.e. the history above a
 * page that starts mid-conversation. Stops at the first row the page may carry;
 * an undated row does not end the run (its position in `current` is the better
 * evidence, and dropping it would lose a row for a missing timestamp).
 */
function olderThan(current: AgentMessage[], first: AgentMessage): AgentMessage[] {
  const at = Date.parse(first.createdAt);
  if (!Number.isFinite(at))
    return [];
  const index = current.findIndex((message) => {
    const time = Date.parse(message.createdAt);
    return Number.isFinite(time) && time >= at;
  });
  return index === -1 ? current : current.slice(0, index);
}

/**
 * Merge rows the history page does not contain at their own place in time.
 *
 * Such a row is usually the newest write — the optimistic bubble of a send still
 * in flight — and belongs last. But it can also be an OLD one: a send whose
 * prompt never reached the agent (network/IPC failure) is persisted nowhere, so
 * its bubble stays local-only for good, and appending it on every reload moved
 * an exchange from hours ago below the newest reply — the transcript then read
 * newest-first. Insert by `createdAt` instead, stably, so an undated row still
 * lands last and rows that share a timestamp keep their order.
 */
function mergeLocalOnly(
  messages: AgentMessage[],
  localOnly: AgentMessage[],
): AgentMessage[] {
  if (!localOnly.length)
    return messages;
  const out = [...messages];
  for (const message of localOnly) {
    const at = Date.parse(message.createdAt);
    const index = Number.isFinite(at)
      ? out.findIndex((existing) => {
          const other = Date.parse(existing.createdAt);
          return Number.isFinite(other) && other > at;
        })
      : -1;
    if (index === -1)
      out.push(message);
    else
      out.splice(index, 0, message);
  }
  return out;
}
