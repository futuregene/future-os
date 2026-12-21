// @vitest-environment jsdom
import type { AgentMessage } from "@future-os/thread-projection";
import type { RefObject } from "react";
import type { Root } from "react-dom/client";
import type { VirtualMessageListHandle } from "./useVirtualExchanges";
import type { VirtualExchangeOptions } from "./virtualMessageList";
import { act, useCallback, useRef } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MessageList } from "./MessageList";
import { buildMessageExchanges } from "./virtualMessageList";

vi.mock("./MessageBlock", () => ({
  MessageBlock: (props: {
    message: AgentMessage;
    isLast: boolean;
    recoverySource: AgentMessage | null;
    choiceAnswer?: unknown;
  }) => (
    <div
      data-choice={String(Boolean(props.choiceAnswer))}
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
let handle: VirtualMessageListHandle | null = null;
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

function user(id: string, content = `prompt ${id}`, runId?: string): AgentMessage {
  return {
    authorKey: "author.you",
    content,
    createdAt: "2026-01-01T00:00:00Z",
    id,
    role: "user",
    runId,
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
  for (let index = 1; index <= exchanges; index += 1) {
    messages.push(user(`u${index}`), assistant(`a${index}`, `answer a${index}`, `run-a${index}`));
  }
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
  onHandle?: (next: VirtualMessageListHandle | null) => void;
}

function Harness({ messages, virtualization, activeApprovalRunId, onHandle }: HarnessProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const attach = useCallback((element: HTMLDivElement | null) => {
    scrollRef.current = element;
    if (element && !element.dataset.ready) {
      element.dataset.ready = "1";
      defineScroller(element);
    }
  }, []);
  const handleVirtual = useCallback((next: VirtualMessageListHandle | null) => {
    handle = next;
    onHandle?.(next);
  }, [onHandle]);
  return (
    <div
      ref={attach}
      data-test-scroll="true"
      style={{ overflow: "auto" }}
    >
      <MessageList
        activeApprovalRunId={activeApprovalRunId}
        messages={messages}
        onVirtualHandle={handleVirtual}
        scrollRef={scrollRef as RefObject<HTMLElement | null>}
        virtualization={virtualization ?? { estimateHeight: () => ESTIMATE }}
      />
    </div>
  );
}

beforeEach(() => {
  testMessages = [];
  heightOverrides.clear();
  handle = null;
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
  handle = null;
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
  const containerTop = 0;
  for (const element of scroller!.querySelectorAll<HTMLElement>("[data-row]")) {
    const rect = element.getBoundingClientRect();
    if (rect.bottom > containerTop + 0.5)
      return { bottom: rect.bottom, id: element.dataset.row!, top: rect.top };
  }
  return null;
}

function expectAnchorPreserved(anchor: { id: string; top: number; bottom: number }) {
  const next = firstVisibleRow();
  expect(next?.id).toBe(anchor.id);
  expect(Math.abs(next!.top - anchor.top)).toBeLessThanOrEqual(1);
  expect(Math.abs(next!.bottom - anchor.bottom)).toBeLessThanOrEqual(1);
}

describe("messageList virtualization", () => {
  it("keeps a short list on the original plain rendering path", () => {
    render(longThread(3));
    expect(scroller!.querySelector("[data-virtualized=\"true\"]")).toBeNull();
    expect(scroller!.querySelectorAll("[data-virtual-spacer]")).toHaveLength(0);
    expect(rowIds()).toEqual(["u1", "a1", "u2", "a2", "u3", "a3"]);
  });

  it("mounts only the viewport and its buffer on a long session and keeps mount count bounded while scrolling up", () => {
    render(longThread(30));
    expect(scroller!.querySelector("[data-virtualized=\"true\"]")).not.toBeNull();
    const totalRows = 60;

    const counts: number[] = [];
    // 30 pages / positions up and back down: the mounted row count must not
    // accumulate with the distance scrolled.
    for (let step = 0; step <= 54; step += 1) {
      scrollTo(Math.round((step / 54) * 6500));
      counts.push(rowIds().length);
    }
    const middle = counts.slice(8, 20);
    expect(Math.min(...middle)).toBeGreaterThanOrEqual(16);
    expect(Math.max(...counts)).toBeLessThanOrEqual(24);
    expect(Math.max(...counts)).toBeLessThan(totalRows / 2);
    expect(Math.max(...middle) - Math.min(...middle)).toBeLessThanOrEqual(2);
    // Spacers preserve the full scroll height.
    const topSpacer = scroller!.querySelector<HTMLElement>("[data-virtual-spacer=\"top\"]");
    const bottomSpacer = scroller!.querySelector<HTMLElement>("[data-virtual-spacer=\"bottom\"]");
    expect(topSpacer || bottomSpacer).not.toBeNull();
  });

  it("honours configurable viewport/buffer parameters", () => {
    const messages = longThread(30);
    render(messages);
    scrollTo(3000);
    const defaultCount = rowIds().length;
    rerender(messages, { virtualization: { bufferScreens: 0.25, estimateHeight: () => ESTIMATE } });
    scrollTo(3000);
    const narrowCount = rowIds().length;
    expect(narrowCount).toBeLessThan(defaultCount);

    rerender(messages, { virtualization: { bufferPx: 0, estimateHeight: () => ESTIMATE } });
    scrollTo(3000);
    const noBuffer = rowIds().length;
    expect(noBuffer).toBeLessThan(narrowCount);
  });

  it("keeps the first visible message anchored across content rewrite and size changes, then only counts new tail content while scrolled up", () => {
    render(longThread(30));
    // Opens at the tail; go back to the middle to read.
    expect(scroller!.scrollTop).toBe(Math.max(0, testLayout().total - VIEWPORT_HEIGHT));
    scrollTo(3000);
    const anchor = firstVisibleRow();
    expect(anchor).not.toBeNull();

    // Rewriting a mounted message above the anchor gives it a new content
    // version and a taller measured height.
    heightOverrides.set("u11", 220);
    const rewritten = testMessages.map(message =>
      message.id === "u11" ? user("u11", `rewritten ${"x".repeat(120)}`) : message,
    );
    rerender(rewritten);
    expectAnchorPreserved(anchor!);
    expect(scroller!.scrollTop).toBeGreaterThan(3000);

    // A pure size change (image load / expand) above the anchor is compensated
    // through the resize observer as well.
    const beforeResizeTop = scroller!.scrollTop;
    heightOverrides.set("a11", 180);
    fireResize();
    expectAnchorPreserved(anchor!);
    expect(scroller!.scrollTop).toBeGreaterThan(beforeResizeTop);

    // New content at the tail while scrolled up must not pull the viewport.
    const afterResizeTop = scroller!.scrollTop;
    const appended = [...rewritten, user("u31"), assistant("a31")];
    rerender(appended);
    expect(scroller!.scrollTop).toBe(afterResizeTop);
    expectAnchorPreserved(anchor!);
  });

  it("follows the tail when pinned at the bottom and returns to latest from history", async () => {
    const messages = longThread(30);
    render(messages);
    scrollTo(999_999);
    expect(rowIds()).toContain("u30");
    expect(rowIds()).toContain("a30");
    expect(scroller!.querySelector("[data-virtual-spacer=\"bottom\"]")).toBeNull();

    // Appending while pinned follows the new tail.
    const appended = [...messages, user("u31"), assistant("a31")];
    rerender(appended);
    expect(scroller!.scrollTop).toBe(Math.max(0, testLayout().total - VIEWPORT_HEIGHT));
    expect(rowIds()).toContain("u31");
    expect(rowIds()).toContain("a31");

    // Jumping back to an old message mounts it before resolving its row.
    let pending: Promise<HTMLElement | null> | undefined;
    act(() => {
      pending = handle!.ensureMessageMounted("u2");
    });
    const resolved = await act(() => pending!);
    expect(resolved?.dataset.messageId).toBe("u2");
    expect(row("u2")).not.toBeNull();
    // u2 sits at content offset 240; reveal places it 16px below the top.
    expect(scroller!.scrollTop).toBe(240 - 16);
    expect(row("u30")).toBeNull();

    // Returning to the tail restores the tail-only mounted window.
    scrollTo(999_999);
    expect(rowIds()).toContain("u31");
    expect(rowIds()).not.toContain("u2");
  });

  it("keeps selected, focused and IME-composing rows mounted when scrolling far away", () => {
    render(longThread(30));
    scrollTo(3000);

    const selectedRow = row("a13")!;
    expect(selectedRow).toBeTruthy();
    const text = selectedRow.querySelector<HTMLElement>("[data-text]")!;
    const selection = window.getSelection()!;
    act(() => {
      const range = document.createRange();
      range.selectNodeContents(text);
      selection.removeAllRanges();
      selection.addRange(range);
      document.dispatchEvent(new Event("selectionchange"));
    });
    scrollTo(50);
    expect(row("a13")).not.toBeNull();
    scrollTo(999_999);
    expect(row("a13")).not.toBeNull();
    act(() => {
      selection.removeAllRanges();
      document.dispatchEvent(new Event("selectionchange"));
    });

    scrollTo(3000);
    const focusRow = row("u12")!;
    expect(focusRow).toBeTruthy();
    act(() => {
      focusRow.querySelector<HTMLButtonElement>("[data-focus]")!.focus();
    });
    scrollTo(50);
    expect(row("u12")).not.toBeNull();
    act(() => {
      (document.activeElement as HTMLElement | null)?.blur();
    });

    scrollTo(3000);
    const composingRow = row("a14")!;
    expect(composingRow).toBeTruthy();
    act(() => {
      composingRow.querySelector<HTMLElement>("[data-text]")!.dispatchEvent(
        new Event("compositionstart", { bubbles: true }),
      );
    });
    scrollTo(50);
    expect(row("a14")).not.toBeNull();
    act(() => {
      composingRow.querySelector<HTMLElement>("[data-text]")!.dispatchEvent(
        new Event("compositionend", { bubbles: true }),
      );
    });
    scrollTo(50);
    expect(row("a14")).toBeNull();
  });

  it("keeps the row for an in-flight approval mounted even when it is off-screen", () => {
    render(longThread(30), { activeApprovalRunId: "run-a20" });
    scrollTo(3000);
    // a20 would normally sit beyond the 1.5-screen buffer at this position.
    expect(row("a20")).not.toBeNull();
    scrollTo(0);
    expect(row("a20")).not.toBeNull();
  });
});
