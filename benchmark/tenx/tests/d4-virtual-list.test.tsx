// @vitest-environment jsdom
import type { AgentMessage } from "@future-os/thread-projection";
import type { RefObject } from "react";
import type { Root } from "react-dom/client";
import type { VirtualExchangeOptions } from "../../../desktop/src/features/agent/virtualMessageList";
import { act, useCallback, useRef } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MessageList } from "../../../desktop/src/features/agent/MessageList";
import { buildMessageExchanges } from "../../../desktop/src/features/agent/virtualMessageList";

vi.mock("../../../desktop/src/features/agent/MessageBlock", () => ({
  MessageBlock: (props: {
    message: AgentMessage;
    isLast: boolean;
    recoverySource: AgentMessage | null;
  }) => (
    <div
      data-last={String(props.isLast)}
      data-message-id={props.message.id}
      data-recovery={props.recoverySource?.id ?? ""}
      data-row={props.message.id}
    >
      <span data-text={props.message.id}>{props.message.content}</span>
      <button data-focus={props.message.id} type="button">focus</button>
    </div>
  ),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const VIEWPORT_HEIGHT = 600;
const ESTIMATE = 100;
const ROW_GAP = 20;

let testMessages: AgentMessage[] = [];
const heightOverrides = new Map<string, number>();
let root: Root | null = null;
let host: HTMLDivElement | null = null;
let scroller: HTMLDivElement | null = null;
const originalGetBoundingClientRect = HTMLElement.prototype.getBoundingClientRect;

function domRect(top: number, height: number, width = 720): DOMRect {
  return {
    bottom: top + height,
    height,
    left: 0,
    right: width,
    toJSON: () => ({}),
    top,
    width,
    x: 0,
    y: top,
  } as DOMRect;
}

function heightOf(id: string): number {
  return heightOverrides.get(id) ?? ESTIMATE;
}

function testLayout() {
  const groups = buildMessageExchanges(testMessages);
  const rowTops = new Map<string, number>();
  let top = 0;
  for (const group of groups) {
    let offset = 0;
    for (const id of group.messageIds) {
      rowTops.set(id, top + offset);
      offset += heightOf(id) + ROW_GAP;
    }
    const groupHeight = offset - ROW_GAP;
    top += Math.max(0, groupHeight) + ROW_GAP;
  }
  const total = groups.length > 0 ? Math.max(0, top - ROW_GAP) : 0;
  return { total, rowTops };
}

function user(id: string, content = `prompt ${id}`): AgentMessage {
  return {
    authorKey: "author.you",
    content,
    createdAt: "2026-01-01T00:00:00Z",
    id,
    role: "user",
    status: "complete",
  } as AgentMessage;
}

function assistant(id: string, content = `answer ${id}`, runId?: string): AgentMessage {
  return {
    authorKey: "author.researchCopilot",
    content,
    createdAt: "2026-01-01T00:00:00Z",
    id,
    role: "assistant",
    runId,
    status: "complete",
  } as AgentMessage;
}

function longThread(exchanges: number): AgentMessage[] {
  const messages: AgentMessage[] = [];
  for (let index = 1; index <= exchanges; index += 1)
    messages.push(user(`u${index}`), assistant(`a${index}`, `answer a${index}`, `run-a${index}`));
  return messages;
}

function defineScroller(element: HTMLDivElement) {
  let scrollTopValue = 0;
  Object.defineProperty(element, "clientHeight", {
    configurable: true,
    get: () => VIEWPORT_HEIGHT,
  });
  Object.defineProperty(element, "clientWidth", {
    configurable: true,
    get: () => 720,
  });
  Object.defineProperty(element, "scrollHeight", {
    configurable: true,
    get: () => Math.max(VIEWPORT_HEIGHT, testLayout().total),
  });
  Object.defineProperty(element, "scrollTop", {
    configurable: true,
    get: () => scrollTopValue,
    set: (value: number) => {
      const max = Math.max(0, Math.max(VIEWPORT_HEIGHT, testLayout().total) - VIEWPORT_HEIGHT);
      scrollTopValue = Math.max(0, Math.min(value, max));
    },
  });
  element.getBoundingClientRect = () => domRect(0, VIEWPORT_HEIGHT);
}

class FakeResizeObserver {
  static active = new Set<FakeResizeObserver>();
  private targets = new Set<Element>();
  constructor(private readonly callback: ResizeObserverCallback) {
    FakeResizeObserver.active.add(this);
  }

  observe(target: Element) {
    this.targets.add(target);
  }

  unobserve(target: Element) {
    this.targets.delete(target);
  }

  disconnect() {
    this.targets.clear();
    FakeResizeObserver.active.delete(this);
  }

  deliver() {
    const entries = [...this.targets].map(target => ({ target }) as ResizeObserverEntry);
    this.callback(entries, this as unknown as ResizeObserver);
  }
}

function fireResize() {
  act(() => {
    for (const observer of [...FakeResizeObserver.active])
      observer.deliver();
  });
}

interface HarnessProps {
  messages: AgentMessage[];
  virtualization?: VirtualExchangeOptions;
  activeApprovalRunId?: string | null;
  pinnedMessageIds?: readonly string[];
}

function Harness({ messages, virtualization, activeApprovalRunId, pinnedMessageIds }: HarnessProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const attach = useCallback((element: HTMLDivElement | null) => {
    scrollRef.current = element;
    if (element && !element.dataset.ready) {
      element.dataset.ready = "1";
      defineScroller(element);
    }
  }, []);
  return (
    <div ref={attach} data-test-scroll="true" style={{ overflow: "auto" }}>
      <MessageList
        activeApprovalRunId={activeApprovalRunId}
        messages={messages}
        pinnedMessageIds={pinnedMessageIds}
        scrollRef={scrollRef as RefObject<HTMLElement | null>}
        virtualization={virtualization ?? { estimateHeight: () => ESTIMATE }}
      />
    </div>
  );
}

beforeEach(() => {
  testMessages = [];
  heightOverrides.clear();
  FakeResizeObserver.active.clear();
  vi.stubGlobal("ResizeObserver", FakeResizeObserver);
  HTMLElement.prototype.getBoundingClientRect = function mockedRect(this: HTMLElement) {
    if (this.matches?.("[data-test-scroll]"))
      return domRect(0, VIEWPORT_HEIGHT);
    const id = this.dataset?.messageId;
    if (id && this.hasAttribute("data-row")) {
      const layout = testLayout();
      const contentTop = layout.rowTops.get(id);
      if (contentTop === undefined)
        return domRect(0, 0, 0);
      const owner = this.closest<HTMLElement>("[data-test-scroll]");
      const scrollTop = owner?.scrollTop ?? 0;
      return domRect(contentTop - scrollTop, heightOf(id));
    }
    return originalGetBoundingClientRect.call(this);
  };
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  if (root)
    act(() => root?.unmount());
  host?.remove();
  host = null;
  root = null;
  scroller = null;
  HTMLElement.prototype.getBoundingClientRect = originalGetBoundingClientRect;
  vi.unstubAllGlobals();
  document.getSelection()?.removeAllRanges();
});

function render(messages: AgentMessage[], props: Omit<HarnessProps, "messages"> = {}) {
  testMessages = messages;
  act(() => root!.render(<Harness messages={messages} {...props} />));
  scroller = host!.querySelector<HTMLDivElement>("[data-test-scroll]")!;
}

function rerender(messages: AgentMessage[], props: Omit<HarnessProps, "messages"> = {}) {
  testMessages = messages;
  act(() => root!.render(<Harness messages={messages} {...props} />));
}

function scrollTo(top: number) {
  act(() => {
    scroller!.scrollTop = top;
    scroller!.dispatchEvent(new Event("scroll"));
  });
}

function rowIds(): string[] {
  return [...scroller!.querySelectorAll<HTMLElement>("[data-row]")].map(element => element.dataset.row!);
}

function row(id: string): HTMLElement | null {
  return scroller!.querySelector<HTMLElement>(`[data-row="${id}"]`);
}

function firstVisibleRow(): { id: string; top: number; bottom: number } | null {
  for (const element of scroller!.querySelectorAll<HTMLElement>("[data-row]")) {
    const rect = element.getBoundingClientRect();
    if (rect.bottom > 0.5)
      return { bottom: rect.bottom, id: element.dataset.row!, top: rect.top };
  }
  return null;
}

function metric(payload: Record<string, unknown>) {
  console.log(`[TENX_METRIC][D4] ${JSON.stringify(payload)}`);
}

describe("D4 independent verification: virtualized exchanges, mounting and anchors", () => {
  it("keeps the mounted row count bounded while scrolling through 30 pages", () => {
    render(longThread(30));
    expect(scroller!.querySelector("[data-virtualized=\"true\"]")).not.toBeNull();
    const totalRows = 60;
    const counts: number[] = [];
    // 30 pages up and back down, matching the design's 30-page scroll sample.
    for (let step = 0; step <= 54; step += 1) {
      scrollTo(Math.round((step / 54) * 6500));
      counts.push(rowIds().length);
    }
    const middle = counts.slice(8, 20);
    const maxMounted = Math.max(...counts);
    const minMounted = Math.min(...middle);
    expect(maxMounted).toBeLessThanOrEqual(24);
    expect(maxMounted).toBeLessThan(totalRows / 2);
    expect(Math.max(...middle) - Math.min(...middle)).toBeLessThanOrEqual(2);
    const topSpacer = scroller!.querySelector<HTMLElement>("[data-virtual-spacer=\"top\"]");
    const bottomSpacer = scroller!.querySelector<HTMLElement>("[data-virtual-spacer=\"bottom\"]");
    expect(topSpacer || bottomSpacer).not.toBeNull();
    metric({
      legacyMountedRows: totalRows,
      maxMountedRows: maxMounted,
      minMountedRowsInSteadyScroll: minMounted,
      mountReductionPct: Number(((1 - maxMounted / totalRows) * 100).toFixed(2)),
      samples: counts.length,
    });
  });

  it("keeps the first visible row anchored across rewrite, resize and tail growth", () => {
    render(longThread(30));
    expect(scroller!.scrollTop).toBe(Math.max(0, testLayout().total - VIEWPORT_HEIGHT));
    scrollTo(3000);
    const anchor = firstVisibleRow();
    expect(anchor).not.toBeNull();

    // Rewrite above the anchor and change the measured height.
    heightOverrides.set("u11", 220);
    const rewritten = testMessages.map(message =>
      message.id === "u11" ? user("u11", `rewritten ${"x".repeat(120)}`) : message,
    );
    rerender(rewritten);
    const afterRewrite = firstVisibleRow()!;
    const rewriteDrift = Math.abs(afterRewrite.top - anchor!.top);
    expect(afterRewrite.id).toBe(anchor!.id);
    expect(rewriteDrift).toBeLessThanOrEqual(1);
    const scrollAfterRewrite = scroller!.scrollTop;
    expect(scrollAfterRewrite).toBeGreaterThan(3000);

    // A pure size change (image load / detail expand) is compensated too.
    heightOverrides.set("a11", 180);
    fireResize();
    const afterResize = firstVisibleRow()!;
    const resizeDrift = Math.abs(afterResize.top - anchor!.top);
    expect(afterResize.id).toBe(anchor!.id);
    expect(resizeDrift).toBeLessThanOrEqual(1);
    expect(scroller!.scrollTop).toBeGreaterThan(scrollAfterRewrite);

    // Growth at the tail while reading up does not pull the viewport.
    const scrollBeforeAppend = scroller!.scrollTop;
    rerender([...rewritten, user("u31"), assistant("a31")]);
    expect(scroller!.scrollTop).toBe(scrollBeforeAppend);
    const afterAppend = firstVisibleRow()!;
    const appendDrift = Math.abs(afterAppend.top - anchor!.top);
    expect(afterAppend.id).toBe(anchor!.id);
    expect(appendDrift).toBeLessThanOrEqual(1);
    metric({
      anchorId: anchor!.id,
      rewriteDriftPx: rewriteDrift,
      resizeDriftPx: resizeDrift,
      appendDriftPx: appendDrift,
      anchorDriftLimitPx: 1,
    });
  });

  it("keeps pinned selection/search and in-flight approval rows mounted off-screen", () => {
    render(longThread(30), { pinnedMessageIds: ["u5"] });
    scrollTo(999_999);
    expect(row("u5")).not.toBeNull();
    expect(row("u30")).not.toBeNull();

    rerender(longThread(30), { activeApprovalRunId: "run-a20" });
    scrollTo(0);
    expect(row("a20")).not.toBeNull();
    expect(row("a20")).not.toBeNull();
  });

  it("follows the tail when pinned at the bottom", () => {
    const messages = longThread(30);
    render(messages);
    scrollTo(999_999);
    expect(rowIds()).toContain("a30");
    expect(scroller!.querySelector("[data-virtual-spacer=\"bottom\"]")).toBeNull();
    rerender([...messages, user("u31"), assistant("a31")]);
    expect(scroller!.scrollTop).toBe(Math.max(0, testLayout().total - VIEWPORT_HEIGHT));
    expect(rowIds()).toContain("u31");
    expect(rowIds()).toContain("a31");
  });
});
