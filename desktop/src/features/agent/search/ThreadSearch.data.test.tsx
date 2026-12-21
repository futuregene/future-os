// @vitest-environment jsdom
import type { AgentMessage } from "@future-os/thread-projection";
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { installShortcuts } from "../../../test/installShortcuts";
import { ThreadSearch } from "./ThreadSearch";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;
let thread: HTMLDivElement;
let frames: Map<number, FrameRequestCallback>;
let nextFrame: number;
let uninstallShortcuts: () => void;

function message(id: string, content: string): AgentMessage {
  return {
    authorKey: "author.researchCopilot",
    content,
    createdAt: "2026-01-01T00:00:00Z",
    id,
    role: "assistant",
    status: "complete",
  } as AgentMessage;
}

const MESSAGES = [
  message("m1", "first alpha match"),
  message("m2", "no needle here"),
  message("m3", "second alpha match"),
  message("m4", "beta only"),
];

function stubFrameScheduler() {
  frames = new Map();
  nextFrame = 0;
  vi.stubGlobal("requestAnimationFrame", vi.fn((callback: FrameRequestCallback) => {
    nextFrame += 1;
    frames.set(nextFrame, callback);
    return nextFrame;
  }));
  vi.stubGlobal("cancelAnimationFrame", vi.fn((frame: number) => frames.delete(frame)));
}

function flushFrame() {
  const callbacks = [...frames.values()];
  frames.clear();
  act(() => callbacks.forEach(callback => callback(0)));
}

async function flushAsyncSearch() {
  for (let round = 0; round < 4; round += 1) {
    await act(async () => {
      await Promise.resolve();
    });
    flushFrame();
  }
}

function openSearch() {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ctrlKey: true, key: "f" }));
  });
}

function input() {
  return container.querySelector<HTMLInputElement>("input")!;
}

function setQuery(value: string) {
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setValue.call(input(), value);
    input().dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function settleSearch(query: string) {
  setQuery(query);
  await act(async () => {
    await vi.advanceTimersByTimeAsync(300);
  });
  await flushAsyncSearch();
}

function iconButton(label: string) {
  return container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
}

beforeEach(() => {
  uninstallShortcuts = installShortcuts();
  vi.useFakeTimers();
  stubFrameScheduler();
  container = document.createElement("div");
  thread = document.createElement("div");
  document.body.append(container, thread);
  root = createRoot(container);
});

afterEach(() => {
  uninstallShortcuts();
  act(() => root.unmount());
  container.remove();
  thread.remove();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function mount() {
  const revealed: Range[] = [];
  const ensure = vi.fn(async (id: string) => {
    const existing = [...thread.querySelectorAll<HTMLElement>("[data-message-id]")]
      .find(row => row.dataset.messageId === id);
    if (existing)
      return existing;
    const messageForRow = MESSAGES.find(candidate => candidate.id === id);
    if (!messageForRow)
      return null;
    const row = document.createElement("div");
    row.dataset.messageId = id;
    row.textContent = messageForRow.content;
    thread.append(row);
    return row;
  });
  act(() => root.render(
    <ThreadSearch
      contentKey={MESSAGES}
      onEnsureMessageMounted={ensure}
      onPrepareSearch={async () => {}}
      onRevealMatch={range => void revealed.push(range)}
      rootRef={{ current: thread }}
      searchMessages={MESSAGES}
    />,
  ));
  return { ensure, revealed };
}

function revealedMessageId(range: Range): string | null {
  const node = range.startContainer;
  const element = node.nodeType === Node.ELEMENT_NODE ? node as Element : node.parentElement;
  return element?.closest<HTMLElement>("[data-message-id]")?.dataset.messageId ?? null;
}

it("locates matches by message id from the data source, mounts the target, then highlights it", async () => {
  const { ensure, revealed } = mount();
  expect(thread.querySelectorAll("[data-message-id]")).toHaveLength(0);
  openSearch();
  await settleSearch("alpha");

  expect(container.textContent).toContain("1 / 2");
  expect(ensure).toHaveBeenCalledWith("m1");
  expect(revealed.length).toBeGreaterThan(0);
  expect(revealedMessageId(revealed[0]!)).toBe("m1");
  expect(revealed[0]!.toString()).toContain("alpha");

  // Walking to the next data match mounts and reveals that row instead.
  act(() => iconButton("Next result").click());
  await flushAsyncSearch();
  expect(ensure).toHaveBeenCalledWith("m3");
  expect(revealedMessageId(revealed[revealed.length - 1]!)).toBe("m3");
  expect(container.textContent).toContain("2 / 2");

  // Wrapping reaches the first matching message again.
  act(() => iconButton("Next result").click());
  await flushAsyncSearch();
  expect(revealedMessageId(revealed[revealed.length - 1]!)).toBe("m1");
  expect(container.textContent).toContain("1 / 2");
});

it("reports zero matches from the data source and does not mount anything", async () => {
  const { ensure } = mount();
  openSearch();
  await settleSearch("missing");
  expect(container.textContent).toContain("0 / 0");
  expect(ensure).not.toHaveBeenCalled();
  expect(thread.querySelectorAll("[data-message-id]")).toHaveLength(0);
});
