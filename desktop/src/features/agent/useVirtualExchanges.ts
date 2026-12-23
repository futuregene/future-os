import type { AgentMessage } from "@future-os/thread-projection";
import type { RefObject } from "react";
import type {
  ExchangeLayout,
  LayoutContext,
  MessageExchange,
  MessagePosition,
  MountedRange,
  VirtualExchangeOptions,
} from "./virtualMessageList";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useCommittedRef } from "../../lib/useCommittedRef";
import {
  computeExchangeLayout,
  computeMountedRange,
  DEFAULT_VIRTUAL_EXCHANGE_OPTIONS,
  estimateMessageHeight,
  groupIndexOfMessage,
  measureLayoutContext,
  messageHeightCacheKey,
  positionOfMessage,
  virtualBufferPx,
} from "./virtualMessageList";

const STICK_THRESHOLD_PX = 48;
const REVEAL_TOP_INSET_PX = 16;
const REVEAL_SETTLE_MS = 250;
const HEIGHT_EPSILON_PX = 0.5;

export interface VirtualMessageListHandle {
  /** Scroll to a message and make sure its exchange is mounted. */
  revealMessage: (messageId: string) => void;
  /** Scroll to a message and resolve with its mounted row once available. */
  ensureMessageMounted: (messageId: string) => Promise<HTMLElement | null>;
  isMessageMounted: (messageId: string) => boolean;
  mountedMessageIds: () => string[];
}

interface UseVirtualExchangesInput {
  groups: readonly MessageExchange[];
  messages: readonly AgentMessage[];
  scrollRef: RefObject<HTMLElement | null>;
  spacing: "default" | "roomy";
  options?: VirtualExchangeOptions;
  pinnedMessageIds?: readonly string[];
  activeApprovalRunId?: string | null;
  activeApprovalToolCallId?: string | null;
  onHandle?: (handle: VirtualMessageListHandle | null) => void;
}

interface UseVirtualExchangesResult {
  virtualized: boolean;
  mountedGroups: readonly MessageExchange[];
  topHeight: number;
  bottomHeight: number;
  trailingDistance: number;
  rowGap: number;
  layout: ExchangeLayout;
  context: LayoutContext;
  listRef: RefObject<HTMLDivElement | null>;
  handle: VirtualMessageListHandle;
  revision: number;
}

interface AnchorRecord {
  id: string;
  offset: number;
  contentTop: number | null;
}

function sameLayoutContext(a: LayoutContext, b: LayoutContext): boolean {
  return a.widthTier === b.widthTier
    && a.fontScale === b.fontScale
    && a.spacing === b.spacing
    && a.rowGap === b.rowGap
    && a.charsPerLine === b.charsPerLine;
}

function findRow(container: HTMLElement | null, id: string): HTMLElement | null {
  if (!container)
    return null;
  const rows = container.querySelectorAll<HTMLElement>("[data-message-id]");
  for (const row of rows) {
    if (row.dataset.messageId === id)
      return row;
  }
  return null;
}

function rowForNode(node: Node | null, container?: HTMLElement | null): HTMLElement | null {
  if (!node)
    return null;
  const element = node.nodeType === Node.ELEMENT_NODE
    ? node as Element
    : node.parentElement;
  const row = element?.closest<HTMLElement>("[data-message-id]") ?? null;
  return row && (!container || container.contains(row)) ? row : null;
}

function captureVisibleAnchor(container: HTMLElement): AnchorRecord | null {
  const containerTop = container.getBoundingClientRect().top;
  const rows = container.querySelectorAll<HTMLElement>("[data-message-id]");
  for (const row of rows) {
    const rect = row.getBoundingClientRect();
    if (rect.bottom > containerTop + 0.5) {
      return {
        id: row.dataset.messageId ?? "",
        offset: rect.top - containerTop,
        contentTop: null,
      };
    }
  }
  return null;
}

function approvalMatches(message: AgentMessage, runId: string | null, toolCallId: string | null): boolean {
  if (runId && (message.runId === runId || message.inFlightRunId === runId))
    return true;
  if (!toolCallId)
    return false;
  const segments = message.segments as unknown as Array<{ toolCallId?: string | null }> | undefined;
  if (segments?.some(segment => segment?.toolCallId === toolCallId))
    return true;
  const activity = message.activityItems as unknown as Array<{ toolCallId?: string | null }> | undefined;
  return activity?.some(item => item?.toolCallId === toolCallId) ?? false;
}

/**
 * Separates the transcript's data window from its mounted window.
 *
 * The data array stays whole (copy, search and paging keep reading it); only
 * whole exchanges intersecting the viewport and its configured buffer are
 * mounted, with top/bottom spacer regions preserving off-screen height. Height
 * estimates are cached by message id, content version, width tier and font
 * scale, then replaced by measured row heights. A first-visible-message anchor
 * is compensated when those heights change, while a reader pinned to the tail
 * keeps following it.
 */
export function useVirtualExchanges({
  groups,
  messages,
  scrollRef,
  spacing,
  options,
  pinnedMessageIds,
  activeApprovalRunId,
  activeApprovalToolCallId,
  onHandle,
}: UseVirtualExchangesInput): UseVirtualExchangesResult {
  const listRef = useRef<HTMLDivElement | null>(null);
  const resolveContainer = useCallback(() => scrollRef.current
    ?? listRef.current?.closest<HTMLElement>("[data-chat-scroll], [data-test-scroll]")
    ?? null, [scrollRef]);
  const [heightCache] = useState(() => new Map<string, number>());
  const anchorRef = useRef<AnchorRecord | null>(null);
  const atBottomRef = useRef(true);
  const initializedRef = useRef(false);
  const previousLayoutRef = useRef<ExchangeLayout | null>(null);
  const pendingRevealsRef = useRef(new Map<string, Array<(row: HTMLElement | null) => void>>());
  const [viewport, setViewport] = useState({ height: 0, scrollTop: 0 });
  const [revision, setRevision] = useState(0);
  const [pinRevision, setPinRevision] = useState(0);
  const [context, setContext] = useState<LayoutContext>(() =>
    measureLayoutContext(null, spacing),
  );
  const [composingId, setComposingId] = useState<string | null>(null);
  const [revealId, setRevealId] = useState<string | null>(null);

  const estimate = options?.estimateHeight ?? estimateMessageHeight;
  const messageById = useMemo(
    () => new Map(messages.map(message => [message.id, message])),
    [messages],
  );
  const layout = useMemo(() => {
    void revision;
    return computeExchangeLayout(groups, messages, heightCache, context, estimate);
  }, [context, estimate, groups, heightCache, messages, revision]);
  const groupsRef = useCommittedRef(groups);
  const layoutRef = useCommittedRef(layout);
  const contextRef = useCommittedRef(context);
  const messageByIdRef = useCommittedRef(messageById);

  const height = viewport.height;
  const virtualized = options?.enabled !== false
    && groups.length >= (options?.minExchanges ?? DEFAULT_VIRTUAL_EXCHANGE_OPTIONS.minExchanges)
    && height > 0;

  // Selection, focus, an in-flight approval and an IME composition all keep
  // their exchanges mounted even when the window would otherwise evict them.
  const pinnedGroupIndices = (() => {
    void pinRevision;
    const pinned = new Set<number>();
    const addMessage = (id: string | null | undefined) => {
      if (!id)
        return;
      const groupIndex = groupIndexOfMessage(groups, id);
      if (groupIndex >= 0)
        pinned.add(groupIndex);
    };
    for (const id of pinnedMessageIds ?? [])
      addMessage(id);
    addMessage(revealId);
    addMessage(composingId);
    const active = document.activeElement;
    if (active)
      addMessage(active.closest?.("[data-message-id]")?.getAttribute("data-message-id"));
    const selection = typeof window.getSelection === "function" ? window.getSelection() : null;
    const anchorRow = rowForNode(selection?.anchorNode ?? null);
    const focusRow = rowForNode(selection?.focusNode ?? null);
    const anchorId = anchorRow?.dataset.messageId;
    const focusId = focusRow?.dataset.messageId;
    addMessage(anchorId);
    addMessage(focusId);
    if (anchorId && focusId) {
      const anchorGroup = groupIndexOfMessage(groups, anchorId);
      const focusGroup = groupIndexOfMessage(groups, focusId);
      if (anchorGroup >= 0 && focusGroup >= 0) {
        const from = Math.min(anchorGroup, focusGroup);
        const to = Math.max(anchorGroup, focusGroup);
        for (let index = from; index <= to; index += 1)
          pinned.add(index);
      }
    }
    if (activeApprovalRunId || activeApprovalToolCallId) {
      for (const message of messages) {
        if (approvalMatches(message, activeApprovalRunId ?? null, activeApprovalToolCallId ?? null))
          addMessage(message.id);
      }
    }
    return [...pinned].sort((a, b) => a - b);
  })();

  const bufferPx = virtualBufferPx(height, options);
  const range: MountedRange = virtualized
    ? computeMountedRange(layout, viewport.scrollTop, height, bufferPx, pinnedGroupIndices)
    : {
        start: 0,
        end: groups.length,
        topHeight: 0,
        bottomHeight: 0,
        trailingDistance: 0,
      };
  const mountedGroups = useMemo(
    () => groups.slice(range.start, range.end),
    [groups, range.end, range.start],
  );
  const mountedGroupKey = mountedGroups.map(group => group.key).join("|");

  const measureMountedRows = useCallback(() => {
    const container = scrollRef.current;
    if (!container)
      return;
    const currentContext = contextRef.current;
    const byId = messageByIdRef.current;
    const cache = heightCache;
    let changed = false;
    for (const row of container.querySelectorAll<HTMLElement>("[data-message-id]")) {
      const id = row.dataset.messageId;
      const message = id ? byId.get(id) : undefined;
      if (!id || !message)
        continue;
      const rect = row.getBoundingClientRect();
      const measured = rect.height > 0 ? rect.height : row.offsetHeight;
      if (!Number.isFinite(measured) || measured <= 0)
        continue;
      const key = messageHeightCacheKey(message, currentContext);
      const previous = cache.get(key);
      if (previous === undefined || Math.abs(previous - measured) > HEIGHT_EPSILON_PX) {
        cache.set(key, measured);
        changed = true;
      }
    }
    const limit = options?.heightCacheLimit ?? DEFAULT_VIRTUAL_EXCHANGE_OPTIONS.heightCacheLimit;
    while (cache.size > limit) {
      const oldest = cache.keys().next().value;
      if (oldest === undefined)
        break;
      cache.delete(oldest);
    }
    if (changed)
      setRevision(current => current + 1);
  }, [contextRef, heightCache, messageByIdRef, options?.heightCacheLimit, scrollRef]);

  const resolvePendingReveals = useCallback(() => {
    const container = scrollRef.current;
    if (!container)
      return;
    let resolvedId: string | null = null;
    for (const [id, resolvers] of [...pendingRevealsRef.current.entries()]) {
      const row = findRow(container, id);
      if (!row)
        continue;
      pendingRevealsRef.current.delete(id);
      resolvedId = id;
      for (const resolve of resolvers)
        resolve(row);
    }
    if (resolvedId)
      setRevealId(current => (current === resolvedId ? null : current));
  }, [scrollRef]);

  const scrollToMessage = useCallback((id: string) => {
    const container = scrollRef.current;
    if (!container)
      return;
    const row = findRow(container, id);
    let rect = row?.getBoundingClientRect();
    if (row && rect && rect.height === 0 && rect.top === 0 && rect.bottom === 0)
      rect = undefined;
    if (row && rect) {
      const containerRect = container.getBoundingClientRect();
      container.scrollTop = Math.max(0, container.scrollTop + rect.top - containerRect.top - REVEAL_TOP_INSET_PX);
    }
    else {
      const position = positionOfMessage(layoutRef.current, groupsRef.current, id);
      if (!position)
        return;
      container.scrollTop = Math.max(0, position.top - REVEAL_TOP_INSET_PX);
    }
    atBottomRef.current = false;
    if (!row)
      setRevealId(id);
    const position = positionOfMessage(layoutRef.current, groupsRef.current, id);
    if (position) {
      anchorRef.current = {
        id,
        offset: REVEAL_TOP_INSET_PX,
        contentTop: position.top,
      };
    }
    setViewport(current =>
      Math.abs(current.scrollTop - container.scrollTop) <= HEIGHT_EPSILON_PX
        ? current
        : { ...current, scrollTop: container.scrollTop },
    );
  }, [groupsRef, layoutRef, scrollRef]);

  const ensureMessageMounted = useCallback((id: string): Promise<HTMLElement | null> => {
    const container = scrollRef.current;
    if (!container)
      return Promise.resolve(null);
    const existing = findRow(container, id);
    if (existing) {
      scrollToMessage(id);
      return Promise.resolve(findRow(container, id));
    }
    return new Promise<HTMLElement | null>((resolve) => {
      let settled = false;
      let timer: number | null = null;
      const finish = (row: HTMLElement | null) => {
        if (settled)
          return;
        settled = true;
        if (timer !== null)
          window.clearTimeout(timer);
        resolve(row);
      };
      const resolvers = pendingRevealsRef.current.get(id) ?? [];
      resolvers.push(finish);
      pendingRevealsRef.current.set(id, resolvers);
      scrollToMessage(id);
      timer = window.setTimeout(() => {
        timer = null;
        const current = pendingRevealsRef.current.get(id);
        if (!current)
          return;
        const index = current.indexOf(finish);
        if (index >= 0)
          current.splice(index, 1);
        if (current.length === 0)
          pendingRevealsRef.current.delete(id);
        finish(findRow(container, id));
        setRevealId(currentId => (currentId === id ? null : currentId));
      }, REVEAL_SETTLE_MS);
    });
  }, [scrollRef, scrollToMessage]);

  const revealMessage = useCallback((id: string) => {
    void ensureMessageMounted(id);
  }, [ensureMessageMounted]);

  const handle = useMemo<VirtualMessageListHandle>(() => ({
    ensureMessageMounted,
    isMessageMounted: id => findRow(scrollRef.current, id) !== null,
    mountedMessageIds: () =>
      Array.from(scrollRef.current?.querySelectorAll<HTMLElement>("[data-message-id]") ?? [])
        .map(row => row.dataset.messageId)
        .filter((id): id is string => Boolean(id)),
    revealMessage,
  }), [ensureMessageMounted, revealMessage, scrollRef]);

  useEffect(() => {
    onHandle?.(handle);
    return () => onHandle?.(null);
  }, [handle, onHandle]);

  // Container geometry and layout context (width tier, font scale, spacing).
  // The passive pass also covers a ref attached after this child's layout
  // effects on the first commit.
  useLayoutEffect(() => {
    const container = resolveContainer();
    if (!container)
      return;
    const nextHeight = container.clientHeight;
    const nextTop = container.scrollTop;
    setViewport(current =>
      current.height === nextHeight && Math.abs(current.scrollTop - nextTop) <= HEIGHT_EPSILON_PX
        ? current
        : { ...current, height: nextHeight, scrollTop: nextTop },
    );
    const nextContext = measureLayoutContext(container, spacing);
    setContext(current => (sameLayoutContext(current, nextContext) ? current : nextContext));
  }, [resolveContainer, spacing]);

  useEffect(() => {
    const container = resolveContainer();
    if (!container)
      return;
    const nextHeight = container.clientHeight;
    const nextTop = container.scrollTop;
    setViewport(current =>
      current.height === nextHeight && Math.abs(current.scrollTop - nextTop) <= HEIGHT_EPSILON_PX
        ? current
        : { ...current, height: nextHeight, scrollTop: nextTop },
    );
    const nextContext = measureLayoutContext(container, spacing);
    setContext(current => (sameLayoutContext(current, nextContext) ? current : nextContext));
  }, [resolveContainer, spacing]);

  // Scroll updates the mounted window, follows state and the reading anchor.
  useEffect(() => {
    const container = scrollRef.current;
    if (!container)
      return;
    const onScroll = () => {
      const nextHeight = container.clientHeight;
      const nextTop = container.scrollTop;
      setViewport(current =>
        current.height === nextHeight && Math.abs(current.scrollTop - nextTop) <= HEIGHT_EPSILON_PX
          ? current
          : { ...current, height: nextHeight, scrollTop: nextTop },
      );
      const distance = container.scrollHeight - container.clientHeight - container.scrollTop;
      const atBottom = distance <= STICK_THRESHOLD_PX;
      atBottomRef.current = atBottom;
      if (atBottom) {
        anchorRef.current = null;
        return;
      }
      const visible = captureVisibleAnchor(container);
      if (!visible)
        return;
      const position = positionOfMessage(layoutRef.current, groupsRef.current, visible.id);
      anchorRef.current = position
        ? { ...visible, contentTop: position.top }
        : visible;
    };
    container.addEventListener("scroll", onScroll, { passive: true });
    return () => container.removeEventListener("scroll", onScroll);
  }, [groupsRef, layoutRef, scrollRef]);

  // Keep selection, focus and IME ownership fresh so the pin set is re-read.
  useEffect(() => {
    const bump = () => setPinRevision(current => current + 1);
    const onCompositionStart = (event: Event) => {
      const target = event.target as Element | null;
      const row = target?.closest?.("[data-message-id]") as HTMLElement | null;
      setComposingId(row?.dataset.messageId ?? null);
    };
    const onCompositionEnd = () => setComposingId(null);
    document.addEventListener("selectionchange", bump);
    document.addEventListener("focusin", bump);
    document.addEventListener("focusout", bump);
    document.addEventListener("compositionstart", onCompositionStart, true);
    document.addEventListener("compositionend", onCompositionEnd, true);
    return () => {
      document.removeEventListener("selectionchange", bump);
      document.removeEventListener("focusin", bump);
      document.removeEventListener("focusout", bump);
      document.removeEventListener("compositionstart", onCompositionStart, true);
      document.removeEventListener("compositionend", onCompositionEnd, true);
    };
  }, []);

  // Measure mounted rows once they commit (estimates are replaced by reality).
  useLayoutEffect(() => {
    if (!virtualized)
      return;
    measureMountedRows();
    resolvePendingReveals();
  }, [layout, measureMountedRows, mountedGroupKey, resolvePendingReveals, revision, virtualized, viewport.scrollTop]);

  // Anchor compensation and tail follow when the layout (heights, content,
  // width tier, font scale) changes.
  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container || !virtualized)
      return;
    const currentLayout = layout;
    const previousLayout = previousLayoutRef.current;
    if (!initializedRef.current) {
      initializedRef.current = true;
      previousLayoutRef.current = currentLayout;
      if (container.scrollTop <= 0 && currentLayout.total > height) {
        container.scrollTop = container.scrollHeight;
        atBottomRef.current = true;
        const nextTop = container.scrollTop;
        setViewport(current =>
          Math.abs(current.scrollTop - nextTop) <= HEIGHT_EPSILON_PX
            ? current
            : { ...current, scrollTop: nextTop },
        );
      }
      else {
        atBottomRef.current = container.scrollHeight - container.clientHeight - container.scrollTop
          <= STICK_THRESHOLD_PX;
      }
      return;
    }
    if (previousLayout === currentLayout) {
      previousLayoutRef.current = currentLayout;
      return;
    }
    previousLayoutRef.current = currentLayout;
    if (atBottomRef.current) {
      const target = container.scrollHeight;
      if (Math.abs(container.scrollTop - target) > HEIGHT_EPSILON_PX) {
        container.scrollTop = target;
        const nextTop = container.scrollTop;
        setViewport(current =>
          Math.abs(current.scrollTop - nextTop) <= HEIGHT_EPSILON_PX
            ? current
            : { ...current, scrollTop: nextTop },
        );
      }
      return;
    }
    const anchor = anchorRef.current;
    if (!anchor)
      return;
    const position: MessagePosition | null = positionOfMessage(currentLayout, groups, anchor.id);
    if (!position) {
      const recaptured = captureVisibleAnchor(container);
      if (recaptured) {
        const recapturedPosition = positionOfMessage(currentLayout, groups, recaptured.id);
        anchorRef.current = recapturedPosition
          ? { ...recaptured, contentTop: recapturedPosition.top }
          : recaptured;
      }
      return;
    }
    if (anchor.contentTop === null) {
      anchorRef.current = { ...anchor, contentTop: position.top };
      return;
    }
    const delta = position.top - anchor.contentTop;
    if (Math.abs(delta) > HEIGHT_EPSILON_PX) {
      container.scrollTop += delta;
      const nextTop = container.scrollTop;
      setViewport(current =>
        Math.abs(current.scrollTop - nextTop) <= HEIGHT_EPSILON_PX
          ? current
          : { ...current, scrollTop: nextTop },
      );
    }
    anchorRef.current = { ...anchor, contentTop: position.top };
  }, [groups, height, layout, scrollRef, virtualized]);

  // Observe the viewport and mounted exchanges for images, sizing and font
  // changes; a re-measure flows into anchor compensation.
  useLayoutEffect(() => {
    const container = scrollRef.current;
    if (!container || !virtualized || typeof ResizeObserver === "undefined")
      return;
    const observer = new ResizeObserver(() => {
      const nextHeight = container.clientHeight;
      const nextTop = container.scrollTop;
      setViewport(current =>
        current.height === nextHeight && Math.abs(current.scrollTop - nextTop) <= HEIGHT_EPSILON_PX
          ? current
          : { ...current, height: nextHeight, scrollTop: nextTop },
      );
      const nextContext = measureLayoutContext(container, spacing);
      setContext(current => (sameLayoutContext(current, nextContext) ? current : nextContext));
      measureMountedRows();
      resolvePendingReveals();
    });
    observer.observe(container);
    for (const element of container.querySelectorAll("[data-virtual-group]"))
      observer.observe(element);
    return () => observer.disconnect();
  }, [measureMountedRows, mountedGroupKey, resolvePendingReveals, scrollRef, spacing, virtualized]);

  useEffect(() => () => {
    for (const resolvers of pendingRevealsRef.current.values()) {
      for (const resolve of resolvers)
        resolve(null);
    }
    pendingRevealsRef.current.clear();
  }, []);

  return {
    virtualized,
    mountedGroups,
    topHeight: range.topHeight,
    bottomHeight: range.bottomHeight,
    trailingDistance: range.trailingDistance,
    rowGap: layout.rowGap,
    layout,
    context,
    listRef,
    handle,
    revision,
  };
}
