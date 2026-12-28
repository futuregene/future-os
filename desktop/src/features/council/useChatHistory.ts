import type { CouncilChat, CouncilChatMessage, CouncilChatQuote, CouncilRequest } from "@future-os/remote-protocol";
import type { Board } from "./useCouncil";
import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { unique } from "./chat";

export interface Filters { query: string; day: string; projectId: string }
type HistoryRequest = Omit<Extract<CouncilRequest, { op: "chatHistory" }>, "scopeId" | "op">;
interface Reading {
  page?: CouncilChat;
  filters?: Filters;
  focus?: string;
}
interface Bookmark { reading: Reading; top: number }

type Link = Pick<CouncilChatMessage, "id"> & Partial<CouncilChatQuote>;
function resolve(messages: CouncilChatMessage[], { id, revision, excerpt }: Link) {
  const message = unique(messages, id);
  return message && (revision === undefined || revision === message.revision) && (!excerpt || message.text.includes(excerpt)) ? message : undefined;
}

// History is a reader, never a replacement board. Only the live snapshot
// can supply model settings, receipts and current card destinations.
export function useChatHistory(board: Board, chat: CouncilChat, hidden?: boolean) {
  const [reading, setReading] = useState<Reading>({});
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [away, setAway] = useState(false);
  const historyRef = useRef<Bookmark[]>([]);
  const paneRef = useRef<HTMLDivElement>(null);
  const positionRef = useRef<number | "end" | "focus" | undefined>("end");
  const attemptRef = useRef(0);
  const followRef = useRef(true);
  const [known, setKnown] = useState<Map<string, CouncilChatMessage>>(() => new Map());
  const { page, filters, focus } = reading;
  const current = page ?? chat;
  const messages = current.messages;
  const lookup = (id: string) => unique(chat.messages, id) ?? known.get(id);

  function invalidate() {
    attemptRef.current++;
  }

  useLayoutEffect(() => {
    setBusy(false);
    return invalidate;
  }, [hidden]);

  const scroll = useCallback(() => {
    const el = paneRef.current;
    if (!el || hidden)
      return;
    followRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
    setAway(!followRef.current);
  }, [hidden]);

  useLayoutEffect(() => {
    const el = paneRef.current;
    if (!el || hidden)
      return;
    const target = positionRef.current;
    positionRef.current = undefined;
    if (typeof target === "number") {
      el.scrollTop = target;
    }
    else if (target === "focus") {
      const row = Array.from(el.querySelectorAll<HTMLElement>("[data-message]")).find(node => node.dataset.message === focus);
      if (row) {
        el.scrollTop += row.getBoundingClientRect().top - el.getBoundingClientRect().top - Math.max(8, (el.clientHeight - row.offsetHeight) / 2);
        row.focus({ preventScroll: true });
      }
    }
    else if (target === "end" || (!page && followRef.current)) {
      el.scrollTop = el.scrollHeight;
    }
    scroll();
  }, [reading, messages, hidden, focus, page, scroll]);

  function remember() {
    positionRef.current = paneRef.current?.scrollTop;
  }

  function visit(next: Reading, target: "end" | "focus" | number) {
    historyRef.current.push({ reading, top: paneRef.current?.scrollTop ?? 0 });
    positionRef.current = target;
    setReading(next);
    setError("");
  }

  function back(latest = false) {
    attemptRef.current++;
    setBusy(false);
    setError("");
    const prior = latest ? undefined : historyRef.current.pop();
    if (!prior)
      historyRef.current = [];
    positionRef.current = prior?.top ?? "end";
    setReading(prior?.reading ?? {});
  }

  async function load(input: HistoryRequest, apply: (page: CouncilChat) => void) {
    const token = ++attemptRef.current;
    setBusy(true);
    setError("");
    try {
      const result = await board.inspect({ op: "chatHistory", ...input }, view => view.chat);
      if (token !== attemptRef.current)
        return;
      if (!result)
        throw new Error("COUNCIL_STALE");
      setKnown(prev => new Map([...prev, ...result.messages.map(m => [m.id, m] as const)]));
      apply(result);
    }
    catch {
      if (token === attemptRef.current)
        setError("chat.unavailable");
    }
    finally {
      if (token === attemptRef.current)
        setBusy(false);
    }
  }

  function search(next: Filters, before?: number) {
    const { query, projectId, day } = next;
    return load({ query: query.trim() || undefined, projectId: projectId || undefined, day: day || undefined, before }, page => visit({ page, filters: next }, 0));
  }

  function older() {
    if (!current.more || current.before === undefined)
      return;
    if (filters)
      return search(filters, current.before);
    return load({ before: current.before }, page => visit({ page }, "end"));
  }

  function jump(link: Link) {
    if (!filters && resolve(messages, link)) {
      visit({ page, focus: link.id }, "focus");
      return;
    }
    return load({ around: link.id }, (page) => {
      if (!resolve(page.messages, link))
        setError("chat.unavailable");
      else visit({ page, focus: link.id }, "focus");
    });
  }

  function forget() {
    setKnown(new Map());
    back(true);
  }

  return { forget, pane: paneRef, scroll, remember, messages, focus, filters, older, jump, search, back, load, lookup, busy, error, away, more: current.more && current.before !== undefined, browsing: !!(focus || page) };
}
