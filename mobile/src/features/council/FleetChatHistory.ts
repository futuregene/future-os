import { useLayoutEffect, useRef, useState } from "react";
import type { CouncilChat, CouncilChatMessage } from "@future-os/remote-protocol";
import type { Feed, HistoryQuery, HistoryReader } from "./fleet";

export type ChatFeed = Feed & { data: { chat: CouncilChat }; history: HistoryReader };
export function hasThread(feed: Feed): feed is ChatFeed {
  return !!feed.history && Array.isArray(feed.data.chat?.messages);
}
export interface Line { feed: ChatFeed; message: CouncilChatMessage }
export const lineKey = (line: Line) => JSON.stringify([line.feed.reader, line.message.id]);

// Merge inside one grant first. A refreshed head wins over an overlapping
// history page, and a reply can only resolve IDs in its own local index.
export function combine(...pages: CouncilChatMessage[][]) {
  const byId = new Map<string, CouncilChatMessage>();
  for (const page of pages) for (const m of page) byId.set(m.id, m);
  return [...byId.values()].sort((a, b) => a.atMs - b.atMs);
}
interface Page { messages: CouncilChatMessage[]; before?: number; failed?: boolean; loading?: boolean }
const cursor = (chat: CouncilChat) => chat.more ? chat.before : undefined;

/** Paging above the shared timeline sends only each computer's own cursor.
 * A text query is always a separate, explicitly addressed search. */
export function useFleetHistory(feeds: ChatFeed[], covered: boolean) {
  const [pages, setPages] = useState(new Map<HistoryReader, Page>());
  const live = useRef(new Set<HistoryReader>());
  const busy = useRef(new Set<HistoryReader>());
  const readers = new Set(feeds.map(f => f.history));
  if ([...pages.keys()].some(read => !readers.has(read))) {
    setPages(new Map([...pages].filter(([read]) => readers.has(read))));
  }
  useLayoutEffect(() => {
    live.current = covered ? new Set() : readers;
    return () => { live.current = new Set(); };
  });
  const sources = feeds.map(feed => {
    const chat = feed.data.chat;
    const page = pages.get(feed.history) ?? { messages: [], before: cursor(chat) };
    return { feed, page, messages: combine(page.messages, chat.messages) };
  });
  const lines = sources.flatMap(({ feed, messages }) => messages.map(message => ({ feed, message })))
    .sort((a, b) => a.message.atMs - b.message.atMs);
  async function load({ feed: { history }, page, messages }: (typeof sources)[number]) {
    const { before } = page;
    if (before === undefined || busy.current.has(history) || !live.current.has(history)) return;
    const put = (value: Page) => setPages(old => new Map(old).set(history, value));
    busy.current.add(history);
    put({ ...page, loading: true, failed: false });
    const result = await history({ before });
    busy.current.delete(history);
    if (!result || !live.current.has(history) || cursor(result) === before) put({ ...page, failed: true });
    else put({ messages: combine(result.messages, messages), before: cursor(result) });
  }
  return { sources, lines, earlier: () => { for (const source of sources) void load(source); } };
}

export interface SearchPage {
  reader: HistoryReader; query: HistoryQuery; page?: Page;
}
export function useHostSearch(feed?: ChatFeed) {
  const [state, set] = useState<SearchPage>();
  const active = useRef<SearchPage | undefined>(undefined);
  const turn = useRef(0);
  const reader = feed?.history;
  if (state && state.reader !== reader) set(undefined);
  useLayoutEffect(() => { turn.current++; }, [reader]);
  const visible = state && state.reader === reader ? state : undefined;
  useLayoutEffect(() => {
    active.current = visible;
    return () => { active.current = undefined; };
  }, [visible]);
  const close = () => { turn.current++; set(undefined); };
  const start = (selected = reader) => { turn.current++; if (selected) set({ reader: selected, query: {} }); };
  async function find(query: HistoryQuery, previous?: Page) {
    if (!reader || !visible || active.current !== visible) return;
    const generation = ++turn.current;
    const page = previous ?? { messages: [] };
    set({ reader, query, page: { ...page, loading: true, failed: false } });
    const result = await reader({ ...query, before: previous?.before });
    if (turn.current !== generation) return;
    if (!result || (previous?.before !== undefined && cursor(result) === previous.before)) {
      set({ reader, query, page: { ...page, failed: true } });
    } else set({ reader, query, page: { messages: combine(result.messages, page.messages), before: cursor(result) } });
  }
  return { visible, start, close, find };
}
