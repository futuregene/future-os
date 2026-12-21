import type { AgentMessage } from "@future-os/thread-projection";

/**
 * One layout unit of the transcript: a complete question/answer exchange.
 *
 * The data layer decides how many messages it has loaded; the view layer mounts
 * these units around the viewport. A unit starts at a user prompt and carries
 * every message that follows it up to the next prompt, so a question is never
 * separated from its answer by a virtual boundary. Leading messages before the
 * first prompt (a restored reply, a compaction divider) form one unit, and a
 * tail without a prompt stays in the last exchange.
 */
export interface MessageExchange {
  /** Stable React key: first message id plus its position. */
  key: string;
  /** Index of the first message in the full visible message array. */
  start: number;
  /** Exclusive end index in the full visible message array. */
  end: number;
  messageIds: string[];
}

export function buildMessageExchanges(
  messages: readonly AgentMessage[],
): MessageExchange[] {
  if (messages.length === 0)
    return [];
  const groups: MessageExchange[] = [];
  const pushGroup = (start: number, end: number) => {
    if (end <= start)
      return;
    const messageIds = messages.slice(start, end).map(message => message.id);
    groups.push({
      key: `${start}:${messageIds[0] ?? ""}`,
      start,
      end,
      messageIds,
    });
  };
  const firstUser = messages.findIndex(message => message.role === "user");
  if (firstUser < 0) {
    pushGroup(0, messages.length);
    return groups;
  }
  pushGroup(0, firstUser);
  let start = firstUser;
  for (let index = firstUser + 1; index < messages.length; index += 1) {
    if (messages[index]!.role === "user") {
      pushGroup(start, index);
      start = index;
    }
  }
  pushGroup(start, messages.length);
  return groups;
}

export type MessageListSpacing = "default" | "roomy";

export const MESSAGE_LIST_ROW_GAP: Record<MessageListSpacing, number> = {
  default: 20,
  roomy: 32,
};

export interface LayoutContext {
  /** Quantized content width (64px buckets) so resize does not churn the cache. */
  widthTier: number;
  /** Font scale relative to 16px, quantized to quarter steps. */
  fontScale: number;
  spacing: MessageListSpacing;
  rowGap: number;
  charsPerLine: number;
}

export function widthTierFor(width: number): number {
  if (!Number.isFinite(width) || width <= 0)
    return 1;
  return Math.max(1, Math.round(width / 64));
}

export function fontScaleFor(px: number): number {
  if (!Number.isFinite(px) || px <= 0)
    return 1;
  return Math.max(0.5, Math.round((px / 16) * 4) / 4);
}

function resolvedWidth(container: HTMLElement | null, fallback: number): number {
  if (!container)
    return fallback;
  if (container.clientWidth > 0)
    return container.clientWidth;
  const rectWidth = container.getBoundingClientRect().width;
  return rectWidth > 0 ? rectWidth : fallback;
}

function resolvedFontSize(container: HTMLElement | null): number {
  if (!container)
    return 16;
  try {
    const parsed = Number.parseFloat(getComputedStyle(container).fontSize);
    if (Number.isFinite(parsed) && parsed > 0)
      return parsed;
  }
  catch {
    // Detached or non-DOM containers have no computed style.
  }
  return 16;
}

export function measureLayoutContext(
  container: HTMLElement | null,
  spacing: MessageListSpacing,
  fallbackWidth = 720,
): LayoutContext {
  const width = resolvedWidth(container, fallbackWidth);
  const fontScale = fontScaleFor(resolvedFontSize(container));
  const contentWidth = Math.min(width, 768);
  const charsPerLine = Math.max(
    16,
    Math.floor((Math.max(contentWidth, 240) - 64) / (8 * fontScale)),
  );
  return {
    widthTier: widthTierFor(width),
    fontScale,
    spacing,
    rowGap: MESSAGE_LIST_ROW_GAP[spacing],
    charsPerLine,
  };
}

/** A cheap content signature; full hashing is only done for modest text. */
function sampleHash(text: string): string {
  if (text.length <= 4096) {
    let hash = 2166136261;
    for (let index = 0; index < text.length; index += 1) {
      hash ^= text.charCodeAt(index);
      hash = Math.imul(hash, 16777619);
    }
    return (hash >>> 0).toString(36);
  }
  const middle = Math.floor(text.length / 2);
  const sample = [
    text.slice(0, 64),
    text.slice(Math.max(0, middle - 32), middle + 32),
    text.slice(-64),
  ].join("\u0001");
  let hash = 2166136261;
  for (let index = 0; index < sample.length; index += 1) {
    hash ^= sample.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return `${(hash >>> 0).toString(36)}:${text.length}`;
}

/**
 * Content version used in the height cache key. It is deliberately O(text
 * segments) and bounded for very long streaming replies: a changed length,
 * status, segment text, attachment/activity count or fold state all produce a
 * new version, so rewritten content never reuses a stale measured height.
 */
export function messageContentVersion(message: AgentMessage): string {
  const content = message.content ?? "";
  const segments = message.segments?.map((segment) => {
    const text = "text" in segment && typeof segment.text === "string" ? segment.text : "";
    const status = "status" in segment && typeof segment.status === "string" ? segment.status : "";
    return `${segment.kind}:${status}:${text.length}:${sampleHash(text)}`;
  }).join(",") ?? "";
  const fold = message.historyFold
    ? `${message.historyFold.startOrdinal}:${message.historyFold.endOrdinal}:${message.historyFold.toolCalls}:${message.historyFold.thinking}:${message.historyFold.failed ? 1 : 0}:${message.historyFold.hasProcess ? 1 : 0}`
    : "";
  return [
    message.status ?? "",
    content.length,
    sampleHash(content),
    segments,
    message.activityItems?.length ?? 0,
    message.attachments?.length ?? 0,
    message.terminationNotice?.length ?? 0,
    message.stopped ? "s" : "",
    message.truncated ? "t" : "",
    fold,
  ].join("|");
}

export function messageHeightCacheKey(
  message: AgentMessage,
  context: LayoutContext,
): string {
  return [
    message.id,
    messageContentVersion(message),
    context.widthTier,
    context.fontScale,
    context.spacing,
  ].join("#");
}

function messageTextLength(message: AgentMessage): number {
  if (message.segments?.length) {
    let length = 0;
    for (const segment of message.segments) {
      if ("text" in segment && typeof segment.text === "string")
        length += segment.text.length;
    }
    if (length > 0)
      return length;
  }
  return message.content?.length ?? 0;
}

/** Initial height by content type; replaced by a measured value on mount. */
export function estimateMessageHeight(
  message: AgentMessage,
  context: LayoutContext,
): number {
  const lineHeight = 24 * context.fontScale;
  if (
    message.segments?.length === 1
    && message.segments[0]!.kind === "compaction"
  ) {
    return Math.round(40 * context.fontScale);
  }
  const textLength = messageTextLength(message);
  const lines = Math.max(
    1,
    Math.ceil(textLength / Math.max(1, context.charsPerLine)),
  );
  const chrome = message.role === "user" ? 54 : 72;
  let height = chrome * context.fontScale + lines * lineHeight;
  if (message.attachments?.length)
    height += message.attachments.length * 96 * context.fontScale;
  if (message.activityItems?.length)
    height += Math.min(message.activityItems.length, 12) * 26 * context.fontScale;
  if (message.terminationNotice)
    height += lineHeight;
  return Math.max(32, Math.round(height));
}

export interface ExchangeLayout {
  groupHeights: number[];
  /** groupTops[i] is the content offset of exchange i; length is n + 1. */
  groupTops: number[];
  /** Per-exchange offset of each message relative to the exchange's top. */
  messageOffsets: number[][];
  messageHeights: number[][];
  total: number;
  rowGap: number;
}

export function computeExchangeLayout(
  groups: readonly MessageExchange[],
  messages: readonly AgentMessage[],
  heightCache: ReadonlyMap<string, number>,
  context: LayoutContext,
  estimate: (message: AgentMessage, context: LayoutContext) => number = estimateMessageHeight,
): ExchangeLayout {
  const groupHeights: number[] = [];
  const groupTops: number[] = [];
  const messageOffsets: number[][] = [];
  const messageHeights: number[][] = [];
  let top = 0;
  for (let groupIndex = 0; groupIndex < groups.length; groupIndex += 1) {
    const group = groups[groupIndex]!;
    const heights: number[] = [];
    const offsets: number[] = [];
    let offset = 0;
    for (let index = group.start; index < group.end; index += 1) {
      const message = messages[index];
      if (!message)
        continue;
      const cached = heightCache.get(messageHeightCacheKey(message, context));
      const height = cached !== undefined && Number.isFinite(cached) && cached > 0
        ? cached
        : estimate(message, context);
      heights.push(height);
      offsets.push(offset);
      offset += height + context.rowGap;
    }
    const groupHeight = heights.length > 0
      ? heights.reduce((sum, height) => sum + height, 0) + context.rowGap * (heights.length - 1)
      : 0;
    groupTops.push(top);
    groupHeights.push(groupHeight);
    messageOffsets.push(offsets);
    messageHeights.push(heights);
    top += groupHeight + context.rowGap;
  }
  const total = groups.length > 0
    ? Math.max(0, top - context.rowGap)
    : 0;
  groupTops.push(total);
  return {
    groupHeights,
    groupTops,
    messageOffsets,
    messageHeights,
    total,
    rowGap: context.rowGap,
  };
}

export interface MessagePosition {
  groupIndex: number;
  /** Offset of the message relative to the exchange's top. */
  messageOffset: number;
  /** Absolute content offset of the message's top. */
  top: number;
}

export function positionOfMessage(
  layout: ExchangeLayout,
  groups: readonly MessageExchange[],
  messageId: string,
): MessagePosition | null {
  for (let groupIndex = 0; groupIndex < groups.length; groupIndex += 1) {
    const group = groups[groupIndex]!;
    const index = group.messageIds.indexOf(messageId);
    if (index < 0)
      continue;
    const messageOffset = layout.messageOffsets[groupIndex]?.[index] ?? 0;
    return {
      groupIndex,
      messageOffset,
      top: layout.groupTops[groupIndex]! + messageOffset,
    };
  }
  return null;
}

export function groupIndexOfMessage(
  groups: readonly MessageExchange[],
  messageId: string,
): number {
  for (let groupIndex = 0; groupIndex < groups.length; groupIndex += 1) {
    if (groups[groupIndex]!.messageIds.includes(messageId))
      return groupIndex;
  }
  return -1;
}

export interface MountedRange {
  start: number;
  end: number;
  topHeight: number;
  bottomHeight: number;
  /** Space from the last mounted exchange's bottom to the content end. */
  trailingDistance: number;
}

export function computeMountedRange(
  layout: ExchangeLayout,
  scrollTop: number,
  viewportHeight: number,
  bufferPx: number,
  pinnedGroupIndices: Iterable<number> = [],
): MountedRange {
  const count = layout.groupHeights.length;
  if (count === 0) {
    return { start: 0, end: 0, topHeight: 0, bottomHeight: 0, trailingDistance: 0 };
  }
  const viewportStart = Math.max(0, scrollTop - Math.max(0, bufferPx));
  const viewportEnd = scrollTop + Math.max(0, viewportHeight) + Math.max(0, bufferPx);
  let start = 0;
  while (
    start < count - 1
    && layout.groupTops[start]! + layout.groupHeights[start]! <= viewportStart
  ) {
    start += 1;
  }
  let end = start;
  while (end < count && layout.groupTops[end]! < viewportEnd)
    end += 1;
  if (end <= start)
    end = Math.min(count, start + 1);
  for (const pinned of pinnedGroupIndices) {
    if (pinned < 0 || pinned >= count)
      continue;
    start = Math.min(start, pinned);
    end = Math.max(end, pinned + 1);
  }
  const gap = layout.rowGap;
  const topOffset = layout.groupTops[start] ?? 0;
  const topHeight = start > 0 ? Math.max(0, topOffset - gap) : 0;
  const lastMountedEnd = (layout.groupTops[end - 1] ?? 0) + (layout.groupHeights[end - 1] ?? 0);
  const remaining = Math.max(0, layout.total - lastMountedEnd);
  const bottomHeight = end < count ? Math.max(0, remaining - gap) : 0;
  return {
    start,
    end,
    topHeight,
    bottomHeight,
    trailingDistance: remaining,
  };
}

export interface VirtualExchangeOptions {
  /** Set false to disable windowing and render the plain list. */
  enabled?: boolean;
  /** Viewport-height multiplier kept mounted above and below (default 1.5). */
  bufferScreens?: number;
  /** Explicit buffer in px; wins over `bufferScreens` when set. */
  bufferPx?: number;
  /** Below this many exchanges the plain list stays mounted (default 8). */
  minExchanges?: number;
  /** Override the content-type height estimate (tests, experiments). */
  estimateHeight?: (message: AgentMessage, context: LayoutContext) => number;
  /** Cap for the measured-height cache (default 4000 entries). */
  heightCacheLimit?: number;
}

export const DEFAULT_VIRTUAL_EXCHANGE_OPTIONS = {
  enabled: true,
  bufferScreens: 1.5,
  minExchanges: 8,
  heightCacheLimit: 4000,
} as const;

export function virtualBufferPx(
  viewportHeight: number,
  options: VirtualExchangeOptions | undefined,
): number {
  if (options?.bufferPx !== undefined)
    return Math.max(0, options.bufferPx);
  const screens = options?.bufferScreens ?? DEFAULT_VIRTUAL_EXCHANGE_OPTIONS.bufferScreens;
  return Math.max(0, viewportHeight * Math.max(0, screens));
}
