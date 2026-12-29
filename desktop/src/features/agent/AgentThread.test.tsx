import type { AgentMessage } from "@future-os/thread-projection";
// @vitest-environment jsdom
import type { ReactNode } from "react";
import type { Root } from "react-dom/client";
import type { AgentConnectionState } from "../../components/layout/AppShell";
import type {
  StoredApprovalRequest,
  StoredThread,
} from "../../integrations/storage/threadStore";
import type { AgentQueueRow } from "./agentQueue";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { copyText } from "../../lib/clipboard";
import { onFutureEvent } from "../../lib/futureEvents";
import { installShortcuts } from "../../test/installShortcuts";
import { clearCommandHandlers } from "../keyboard/commands";
import { resetAllCommandBindings } from "../keyboard/shortcuts";
import { AgentThread } from "./AgentThread";
import { loadComposerDraft, saveComposerDraft } from "./composerDraft";

/**
 * Every child is stubbed: this file is about `AgentThread`'s own composition 鈥? * which notice it shows for which connection state, what it hands the composer,
 * and how the recovery / fork / compaction callbacks resolve. The children have
 * their own behaviour tests elsewhere.
 */
const h = vi.hoisted(() => ({
  state: {
    handleAbort: vi.fn(async () => {}),
    clearChoice: vi.fn(),
    selectChoice: vi.fn(),
    handleQueuedSend: vi.fn<(payload: unknown) => Promise<boolean>>(async () => true),
    handleSend: vi.fn<(payload: unknown, onAccepted?: () => void) => Promise<void>>(async () => {}),
    retryHistory: vi.fn(async () => {}),
  },
  paging: {
    coolingDown: false,
    handleScroll: vi.fn(),
    loadOlder: vi.fn(),
    prepareSearch: vi.fn(async () => {}),
    revealSearchMatch: vi.fn(),
    scrollToLatest: vi.fn(),
    showJumpToLatest: false,
    showLoadOlderHint: false,
    visibleMessages: [] as AgentMessage[],
  },
  scrollbar: {
    handleScroll: vi.fn(),
    handleThumbPointerDown: vi.fn(),
    scrollbar: null,
    updateFloatingScrollbar: vi.fn(),
  },
  reco: { dismiss: vi.fn(), evaluate: vi.fn(async () => null) },
  agentState: { current: null as { isCompacting?: boolean; usage?: unknown } | null },
  /** The Agent-side queue this view reads: `{ rows, notice, refresh, forget }` plus the commands. */
  queue: {
    value: {
      forget: vi.fn(),
      notice: null as { reason: string; count: number } | null,
      refresh: vi.fn(),
      rows: [] as AgentQueueRow[],
    },
    cancel: vi.fn(async (_threadId: string, _runId: string) => {}),
    edit: vi.fn(async (_threadId: string, _runId: string, _message: string) => {}),
    editChoice: vi.fn(async (_threadId: string, _runId: string, _message: string, _choice: unknown) => {}),
    release: vi.fn(async (_threadId: string, _runId: string) => {}),
  },
  store: { dismissThreadChoice: vi.fn(async (_threadId: string) => true), forkThread: vi.fn(), openPath: vi.fn(async (_path: string) => {}) },
  client: { compactThreadContext: vi.fn() },
  skills: { installRecommendedSkill: vi.fn(async () => {}) },
  /** The hook results the component reads; each test rewrites what it needs. */
  threadState: { value: {} as Record<string, unknown> },
  /** The arguments `AgentThread` handed `useMessagePaging`, for callback tests. */
  pagingArgs: { value: {} as Record<string, unknown> },
  /** Observes the promise the composer awaits from `onSend`. */
  sendProbe: { rejected: false, settled: false },
}));

vi.mock("./ThreadHeader", () => ({
  ThreadHeader: (props: { action?: ReactNode }) => <div data-header="">{props.action ?? null}</div>,
}));
vi.mock("./search/ThreadSearch", () => ({ ThreadSearch: () => <div data-search="" /> }));
vi.mock("./Composer", () => ({
  Composer: (props: Record<string, unknown>) => {
    // The real composer is the handle the transcript's card writes a pick through.
    // The stub publishes one so `AgentThread`'s own wiring is what a test sees.
    const api = props.ref as { current: unknown } | undefined;
    if (api)
      api.current = { clearChoice: h.state.clearChoice, selectChoice: h.state.selectChoice };
    return (
      <div
        data-composer=""
        data-compaction={typeof props.onCompactContext === "function" ? "yes" : "no"}
        data-compacting={String(props.compactionInProgress)}
        data-disabled={String(props.disabled)}
        data-empty-reason={String(props.modelsEmptyReason)}
        data-queue-count={String(props.queueCount)}
        data-send-blocked={String(Boolean(props.sendBlocked))}
        data-sending={String(props.sending)}
      >
        <button data-abort="" onClick={() => (props.onAbort as () => void)()} type="button" />
        <button
          data-install=""
          onClick={() => (props.skillRecommendation as { onInstall: (card: { description: string; name: string }) => void }).onInstall({ description: "web", name: "future-web" })}
          type="button"
        />
        <button data-compact="" onClick={() => void (props.onCompactContext as (() => Promise<void>) | undefined)?.()} type="button" />
        <button
          data-enqueue=""
          onClick={() => {
          // The real composer's "add to the send queue" choice, as AgentThread
          // hands it over: same payload shape, same one-way return.
            (props.onEnqueue as (p: unknown) => boolean)({ attachments: [], content: "hi" });
          }}
          type="button"
        />
        <button
          data-blocked-send=""
          onClick={() => (props.onSendBlocked as (() => void) | undefined)?.()}
          type="button"
        />
        <button
          data-send=""
          onClick={() => {
            (props.onSend as (p: unknown) => Promise<void>)({ attachments: [], content: "hi" }).then(
              () => {
                h.sendProbe.settled = true;
              },
              () => {
                h.sendProbe.rejected = true;
              },
            );
          }}
          type="button"
        />
      </div>
    );
  },
}));
vi.mock("./MessageList", () => ({
  MessageList: (props: {
    messages: AgentMessage[];
    choiceAnswer?: {
      onSelect: (optionId: string, picked: { mode: string; options: { id: string; label: string }[]; title: string }) => void;
      onDismiss?: () => void;
    };
    onContinue: (m: AgentMessage) => void;
    onFork: (m: AgentMessage) => void;
    onRetry: (m: AgentMessage, source: AgentMessage) => void;
  }) => (
    <div data-count={props.messages.length} data-list="">
      {props.messages.length > 0
        ? (
            <>
              <button data-continue="" onClick={() => props.onContinue(props.messages[props.messages.length - 1]!)} type="button" />
              <button data-fork="" onClick={() => void props.onFork(props.messages[props.messages.length - 1]!)} type="button" />
              <button data-retry="" onClick={() => props.onRetry(props.messages[props.messages.length - 1]!, props.messages[0]!)} type="button" />
            </>
          )
        : null}
      {props.choiceAnswer
        ? (
            <>
              <button
                data-choice-pick=""
                onClick={() => props.choiceAnswer!.onSelect("forest", {
                  mode: "single",
                  options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
                  title: "接下来做哪一件事？",
                })}
                type="button"
              />
              {props.choiceAnswer.onDismiss
                ? <button data-choice-dismiss="" onClick={() => props.choiceAnswer!.onDismiss!()} type="button" />
                : null}
            </>
          )
        : null}
    </div>
  ),
}));
vi.mock("./ApprovalPrompt", () => ({
  ApprovalPrompt: (props: { offline?: boolean; threadMode?: string }) => (
    <div data-approval="" data-offline={String(Boolean(props.offline))} data-thread-mode={props.threadMode ?? ""} />
  ),
}));
vi.mock("../../components/ui/FloatingScrollbar", () => ({
  FloatingScrollbar: () => <div data-scrollbar="" />,
}));
vi.mock("./useAgentThreadState", () => ({ useAgentThreadState: () => h.threadState.value }));
vi.mock("./agentQueue", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./agentQueue")>();
  return {
    // The panel is a view of the Agent's queue (`agentQueue.test.ts` covers the
    // reading); here it only has to be wired to the rows and the commands.
    ...actual,
    useAgentQueue: () => h.queue.value,
    agentQueueNoticeReason: (reason: string) =>
      ["merged", "cancelled", "superseded", "session_deleted"].includes(reason) ? reason : "other",
    cancelAgentQueuedRun: (threadId: string, runId: string) => h.queue.cancel(threadId, runId),
    editAgentQueuedRun: (threadId: string, runId: string, message: string) =>
      h.queue.edit(threadId, runId, message),
    editAgentQueuedRunChoice: (threadId: string, runId: string, message: string, choice: unknown) =>
      h.queue.editChoice(threadId, runId, message, choice),
    releaseAgentQueuedRun: (threadId: string, runId: string) => h.queue.release(threadId, runId),
  };
});
vi.mock("./useMessagePaging", () => ({
  useMessagePaging: (options: Record<string, unknown>) => {
    h.pagingArgs.value = options;
    return h.paging;
  },
}));
vi.mock("../../lib/useFloatingScrollbar", () => ({
  useFloatingScrollbar: () => ({ ...h.scrollbar, scrollRef: { current: null } }),
}));
vi.mock("./useComposerInset", () => ({
  useComposerInset: () => ({ composerHeight: 0, composerRef: { current: null } }),
}));
vi.mock("./useSkillRecommendation", () => ({
  useSkillRecommendation: () => ({ candidates: [], state: { recommendation: null }, ...h.reco }),
}));
vi.mock("../../integrations/agent/agentStateCache", () => ({
  useCachedAgentState: () => h.agentState.current,
}));
vi.mock("../../integrations/storage/threadStore", () => ({
  forkThread: h.store.forkThread,
  openPath: h.store.openPath,
}));
vi.mock("../../integrations/storage/runs", () => ({ dismissThreadChoice: h.store.dismissThreadChoice }));
vi.mock("../../integrations/agent/agentClient", () => ({
  compactThreadContext: h.client.compactThreadContext,
}));
vi.mock("../skills/installRecommendedSkill", () => ({
  installRecommendedSkill: h.skills.installRecommendedSkill,
}));
vi.mock("../../lib/clipboard", () => ({ copyText: vi.fn(async () => {}) }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const thread = { agentSessionId: "S1", id: "T1", mode: "workspace" } as StoredThread;
const ready: AgentConnectionState = { readiness: "ready", status: "connected" };

function user(id: string, over: Partial<AgentMessage> = {}): AgentMessage {
  return { content: `prompt ${id}`, id, role: "user", status: "complete", ...over } as AgentMessage;
}

function assistant(id: string, over: Partial<AgentMessage> = {}): AgentMessage {
  return { content: `answer ${id}`, id, role: "assistant", status: "complete", ...over } as AgentMessage;
}

let root: Root;
let container: HTMLDivElement;
let props: Parameters<typeof AgentThread>[0];

beforeEach(() => {
  vi.clearAllMocks();
  // Every test starts on an empty Agent queue; the panel tests fill it.
  h.queue.value = { forget: vi.fn(), notice: null, refresh: vi.fn(), rows: [] };
  // Command handlers outlive a mount in the module-level registry; a test that
  // left one behind would answer the next test's keystrokes.
  clearCommandHandlers();
  sessionStorage.clear();
  h.state.handleSend.mockResolvedValue(undefined);
  h.reco.evaluate.mockResolvedValue(null);
  h.agentState.current = null;
  h.store.forkThread.mockResolvedValue("T2");
  h.client.compactThreadContext.mockResolvedValue({ operationId: "op-1" });
  h.sendProbe.rejected = false;
  h.sendProbe.settled = false;
  h.paging.coolingDown = false;
  h.paging.showJumpToLatest = false;
  h.paging.showLoadOlderHint = false;
  h.paging.visibleMessages = [user("u1"), assistant("a1")];

  h.threadState.value = {
    handleAbort: h.state.handleAbort,
    handleQueuedSend: h.state.handleQueuedSend,
    handleSend: h.state.handleSend,
    historyError: null,
    loadAllHistoryForSearch: undefined,
    loadOlderHistory: undefined,
    loadingIndicator: false,
    loadingThread: false,
    messages: [user("u1"), assistant("a1")],
    renderWorkspace: { workspaceId: "W1", workspacePath: "/work" },
    retryHistory: h.state.retryHistory,
    sessionChanged: false,
  };

  props = {
    agentConnection: ready,
    approvalTier: "manual",
    futureBalance: 10,
    futureSessionStatus: "authenticated",
    headerAction: null,
    leftPanelExpanded: true,
    loadingStore: false,
    modelId: "m1",
    modelOptions: [],
    onApprovalDecision: vi.fn(async () => {}),
    onChangeApprovalTier: vi.fn(),
    onForked: vi.fn(),
    onModelChange: vi.fn(),
    onOpenAccount: vi.fn(),
    onOpenModels: vi.fn(),
    onOpenProviders: vi.fn(),
    onPromptConsumed: vi.fn(),
    onRetryAgentConnection: vi.fn(),
    onSignIn: vi.fn(),
    onThreadActivity: vi.fn(),
    onThinkingLevelChange: vi.fn(),
    onToggleLeftPanel: vi.fn(),
    pendingPrompt: null,
    skillRecommend: false,
    thinkingLevel: "high",
    thread,
  };
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

function render(over: Partial<Parameters<typeof AgentThread>[0]> = {}) {
  act(() => root.render(<AgentThread {...props} {...over} />));
}

/** Re-render after mutating what a mocked hook returns. */
function rerender(over: Partial<Parameters<typeof AgentThread>[0]> = {}) {
  render(over);
}

function setMessages(messages: AgentMessage[]) {
  // The paging hook decides what `MessageList` sees; keep them in step so a
  // callback receives the very object the transcript holds (identity matters
  // for forking, which locates the message with `indexOf`).
  h.threadState.value = { ...h.threadState.value, messages };
  h.paging.visibleMessages = messages;
}

async function click(selector: string) {
  await act(async () => {
    const element = container.querySelector<HTMLButtonElement>(selector);
    if (!element)
      throw new Error(`no element matching ${selector}`);
    element.click();
    await Promise.resolve();
  });
}

/**
 * Open the send queue's rows.
 *
 * The panel opens as its header line — title, count, what will become of the
 * waiting messages — and draws no rows until it is pressed, so a test about a row
 * has to cross that first press, exactly as a reader does.
 */
async function openQueue() {
  await click("[data-queue-toggle]");
}

function composer() {
  return container.querySelector<HTMLElement>("[data-composer]")!;
}

/** The connection notice, located by its warning surface (it is internal). */
function notice(): HTMLElement | null {
  return container.querySelector<HTMLElement>("div[class*='bg-warning-soft']:not([data-execution-status])");
}

function noticeButtonLabels() {
  return [...(notice()?.querySelectorAll("button") ?? [])].map(button => button.textContent ?? "");
}

describe("agentThread composition", () => {
  it("shows the loading state, the no-thread state, or the message list", () => {
    render();
    expect(container.querySelector("[data-list]")?.getAttribute("data-count")).toBe("2");

    h.threadState.value = { ...h.threadState.value, loadingIndicator: true };
    rerender();
    expect(container.querySelector("[data-list]")).toBeNull();
    expect(container.textContent).toContain("Loading FutureOS thread...");

    h.threadState.value = { ...h.threadState.value, loadingIndicator: false };
    rerender({ thread: null });
    expect(container.textContent).toContain("No active thread.");
  });

  it("keeps the empty state from flashing while the store is still loading a thread", () => {
    // boundary: no thread yet AND the store has not settled 鈥?the shell must not
    // claim there is no conversation while the store may still produce one.
    render({ loadingStore: true, thread: null });
    expect(container.textContent).not.toContain("No active thread.");
    expect(composer().getAttribute("data-disabled")).toBe("true");

    // Once the store has settled with nothing, the empty state is the truth.
    rerender({ loadingStore: false, thread: null });
    expect(container.textContent).toContain("No active thread.");
  });

  it("renders the search affordance only for an open conversation", () => {
    render();
    expect(container.querySelector("[data-search]")).not.toBeNull();

    rerender({ thread: null });
    expect(container.querySelector("[data-search]")).toBeNull();
  });

  it("reports a session change and a history failure with a retry", async () => {
    render();
    // The execution-status live region is always mounted (and empty while the
    // conversation is healthy); neither notice is drawn yet.
    expect(container.querySelector("[role=status]:not([data-execution-status])")).toBeNull();
    expect(container.querySelector("[role=alert]")).toBeNull();

    h.threadState.value = { ...h.threadState.value, historyError: "history is unreadable", sessionChanged: true };
    rerender();
    expect(container.querySelector("[role=status]:not([data-execution-status])")?.textContent).toContain("background session changed");
    expect(container.querySelector("[role=alert]")?.textContent).toContain("history is unreadable");

    await click("[role=alert] button");
    expect(h.state.retryHistory).toHaveBeenCalledTimes(1);
  });

  it("offers load-older while history remains and disables it during the cooldown", async () => {
    render();
    expect(container.querySelector("[aria-label='Load earlier messages']")).toBeNull();

    h.paging.showLoadOlderHint = true;
    rerender();
    expect(container.querySelector<HTMLButtonElement>("[aria-label='Load earlier messages']")!.disabled).toBe(false);
    await click("[aria-label='Load earlier messages']");
    expect(h.paging.loadOlder).toHaveBeenCalledTimes(1);

    // concurrency: a second collision while the first is still in flight must
    // not be clickable.
    h.paging.coolingDown = true;
    rerender();
    const busy = container.querySelector<HTMLButtonElement>("[aria-label='Load earlier messages']")!;
    expect(busy.disabled).toBe(true);
    expect(busy.getAttribute("aria-busy")).toBe("true");
  });

  it("offers jump-to-latest once the reader is far from the bottom", async () => {
    render();
    expect(container.querySelector("[aria-label='Jump to latest']")).toBeNull();

    h.paging.showJumpToLatest = true;
    rerender();
    await click("[aria-label='Jump to latest']");
    expect(h.paging.scrollToLatest).toHaveBeenCalledTimes(1);
  });

  it("mounts the approval prompt with this thread's mode", () => {
    render();
    expect(container.querySelector("[data-approval]")).toBeNull();

    const approval = { id: "a1", threadId: "T1", toolName: "shell" } as unknown as StoredApprovalRequest;
    rerender({ activeApproval: approval });
    expect(container.querySelector("[data-approval]")?.getAttribute("data-thread-mode")).toBe("workspace");
  });
});

describe("agentThread composer wiring", () => {
  it("passes the compaction flag through, and never invents one with no agent state", () => {
    // A mutation study found this wiring untested: replacing `?? false` with
    // `?? true` left all 51 tests green, because nothing observed the prop. The
    // `agentState = null` case is the discriminating one 鈥?the fallback must be
    // "not compacting", or a thread whose agent state has not loaded yet would
    // show the composer as mid-compaction and withdraw the compact affordance.
    h.agentState.current = { isCompacting: true };
    render();
    expect(composer().getAttribute("data-compacting")).toBe("true");

    h.agentState.current = { isCompacting: false };
    rerender();
    expect(composer().getAttribute("data-compacting")).toBe("false");

    h.agentState.current = null;
    rerender();
    expect(composer().getAttribute("data-compacting")).toBe("false");
  });

  it("marks a run in flight only from a trailing streaming assistant bubble", () => {
    render();
    expect(composer().getAttribute("data-sending")).toBe("false");

    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    rerender();
    expect(composer().getAttribute("data-sending")).toBe("true");

    // boundary: a streaming bubble BEFORE the last user message is an older
    // turn's leftover, not this turn's run.
    setMessages([assistant("old", { status: "streaming" }), user("u2")]);
    rerender();
    expect(composer().getAttribute("data-sending")).toBe("false");
  });

  it("disables the composer with no thread, while loading, or while the store loads", () => {
    render();
    expect(composer().getAttribute("data-disabled")).toBe("false");

    // `loadingThread` is the history load's own flag, not a prop.
    h.threadState.value = { ...h.threadState.value, loadingThread: true };
    rerender();
    expect(composer().getAttribute("data-disabled")).toBe("true");

    h.threadState.value = { ...h.threadState.value, loadingThread: false };
    rerender({ loadingStore: true });
    expect(composer().getAttribute("data-disabled")).toBe("true");

    rerender({ loadingStore: false, thread: null });
    expect(composer().getAttribute("data-disabled")).toBe("true");
  });

  it("explains an empty model picker differently for an all-disabled provider set", () => {
    render();
    expect(composer().getAttribute("data-empty-reason")).toBe("no_models");

    rerender({ agentConnection: { readiness: "all_disabled", status: "connected" } });
    expect(composer().getAttribute("data-empty-reason")).toBe("all_disabled");
  });

  it("settles the composer's send early once the pipeline accepts the prompt", async () => {
    // The composer waits for *delivery*, not for the whole run: `handleSend`
    // resolves the outer promise as soon as the agent accepts the prompt.
    let accepted: (() => void) | undefined;
    let release: () => void = () => {};
    h.state.handleSend.mockImplementation(async (_payload: unknown, onAccepted?: () => void) => {
      accepted = onAccepted;
      await new Promise<void>((resolve) => {
        release = resolve;
      });
    });
    render();

    await click("[data-send]");
    expect(h.state.handleSend).toHaveBeenCalledWith({ attachments: [], content: "hi" }, expect.any(Function));
    expect(h.sendProbe.settled).toBe(false);

    // The agent accepted: the composer unlocks while the run keeps streaming.
    accepted?.();
    await act(async () => {
      await Promise.resolve();
    });
    expect(h.sendProbe.settled).toBe(true);

    release();
    await act(async () => {
      await Promise.resolve();
    });
  });

  it("settles the composer's send when the pipeline resolves on its own", async () => {
    let release: () => void = () => {};
    h.state.handleSend.mockImplementation(async () => {
      await new Promise<void>((resolve) => {
        release = resolve;
      });
    });
    render();

    await click("[data-send]");
    expect(h.sendProbe.settled).toBe(false);

    release();
    await act(async () => {
      await Promise.resolve();
    });
    expect(h.sendProbe.settled).toBe(true);
  });

  it("rejects the composer's send when the pipeline refuses the prompt", async () => {
    // error-path: an "already running" refusal must reach the composer instead of
    // leaving the box silently locked.
    h.state.handleSend.mockRejectedValue(new Error("already running"));
    render();

    await click("[data-send]");
    expect(h.sendProbe.rejected).toBe(true);
    expect(h.sendProbe.settled).toBe(false);
  });

  it("forwards an abort to the run owner", async () => {
    render();
    await click("[data-abort]");
    expect(h.state.handleAbort).toHaveBeenCalledTimes(1);
  });

  it("exposes context compaction only for a session that can compact", () => {
    render();
    expect(composer().getAttribute("data-compaction")).toBe("yes");

    rerender({ thread: { ...thread, agentSessionId: null } as StoredThread });
    expect(composer().getAttribute("data-compaction")).toBe("no");
  });

  it("installs the recommended skill through the skills feature", async () => {
    render();
    await click("[data-install]");
    expect(h.skills.installRecommendedSkill).toHaveBeenCalledWith("future-web");
  });

  it("settles the scrollbar after content lands and tracks its own scroll", () => {
    render();
    // The paging hook owns the settled signal; the shell's floating scrollbar
    // must be re-measured both when content settles and while scrolling.
    (h.pagingArgs.value.onContentSettled as () => void)();
    expect(h.scrollbar.updateFloatingScrollbar).toHaveBeenCalledWith(false);

    (h.pagingArgs.value.onScroll as () => void)();
    expect(h.scrollbar.handleScroll).toHaveBeenCalledTimes(1);
    // The follow gate is the loading indicator, inverted.
    expect(h.pagingArgs.value.followEnabled).toBe(true);
    expect(h.pagingArgs.value.userExchangeCount).toBe(10);
  });
});

describe("agentThread recovery callbacks", () => {
  it("continues a failed message with the recovery prompt", async () => {
    render();
    await click("[data-continue]");
    expect(h.state.handleSend).toHaveBeenCalledWith({
      attachments: [],
      content: "继续上一个任务。\n\n上一条失败消息摘要:\nanswer a1",
    });
  });

  it("retries from the user message that prompted the reply, keeping its attachments", async () => {
    setMessages([
      user("u1", { attachments: [{ id: "att-1" }] as unknown as AgentMessage["attachments"] }),
      assistant("a1"),
    ]);
    rerender();
    await click("[data-retry]");

    expect(h.state.handleSend).toHaveBeenCalledWith({
      attachments: [{ id: "att-1" }],
      content: "prompt u1",
    }, expect.any(Function));
  });

  it("retries a message that carries no attachments with an empty list", async () => {
    // boundary: `attachments` is OPTIONAL on `AgentMessage`, so the ordinary
    // retry - a plain prompt with nothing attached - has `undefined` here. The
    // sibling test above is the only one that drives this callback, and its name
    // says it: it always supplies attachments, so the `?? []` fallback had never
    // been exercised. Asserting `toHaveBeenCalledWith({ attachments: [] })` is not
    // enough on its own, because an argument object with `attachments: undefined`
    // satisfies it under structural equality - hence the explicit `Array.isArray`,
    // which is what actually fails when the fallback is removed.
    setMessages([user("u1"), assistant("a1")]);
    rerender();
    await click("[data-retry]");

    expect(h.state.handleSend).toHaveBeenCalledTimes(1);
    const [payload] = h.state.handleSend.mock.calls[0]! as [{ attachments?: unknown; content: string }];
    expect(payload.content).toBe("prompt u1");
    expect(Array.isArray(payload.attachments)).toBe(true);
    expect(payload.attachments).toEqual([]);
  });

  it("drops the rejected-first-message draft once the retry is accepted", async () => {
    // A rejected first send is restored to this conversation's draft; retrying
    // it from the failed bubble must not leave it prefilled on the next visit.
    saveComposerDraft("T1", { text: "prompt u1", attachments: [] });
    setMessages([user("u1"), assistant("a1")]);
    rerender();
    await click("[data-retry]");

    const [, onAccepted] = h.state.handleSend.mock.calls[0]!;
    expect(loadComposerDraft("T1")).not.toBeNull();
    act(() => onAccepted?.());
    expect(loadComposerDraft("T1")).toBeNull();
  });

  it("keeps a draft that no longer matches the retried message", async () => {
    saveComposerDraft("T1", { text: "prompt u1 plus edits", attachments: [] });
    setMessages([user("u1"), assistant("a1")]);
    rerender();
    await click("[data-retry]");

    const [, onAccepted] = h.state.handleSend.mock.calls[0]!;
    act(() => onAccepted?.());
    expect(loadComposerDraft("T1")?.text).toBe("prompt u1 plus edits");
  });

  it("answers a recover-run retry with the named trigger message", async () => {
    render();
    await act(async () => {
      window.dispatchEvent(new CustomEvent("futureos:recover-run", {
        detail: { action: "retry", runId: "R9", triggerMessageId: "u1" },
      }));
      await Promise.resolve();
    });
    expect(h.state.handleSend).toHaveBeenCalledWith({ attachments: [], content: "prompt u1" });
  });

  it("does not resend a different message when the trigger id is unknown", async () => {
    // boundary/error-path: a stale trigger id must not silently retry whichever
    // message happens to precede the run's reply.
    render();
    await act(async () => {
      window.dispatchEvent(new CustomEvent("futureos:recover-run", {
        detail: { action: "retry", runId: "R9", triggerMessageId: "gone" },
      }));
      await Promise.resolve();
    });
    expect(h.state.handleSend).not.toHaveBeenCalled();
  });

  it("retries the run's own user message when no trigger id is given", async () => {
    render();
    await act(async () => {
      window.dispatchEvent(new CustomEvent("futureos:recover-run", {
        detail: { action: "retry", runId: "R9" },
      }));
      await Promise.resolve();
    });
    expect(h.state.handleSend).toHaveBeenCalledWith({ attachments: [], content: "prompt u1" });
  });

  it("does nothing for a retry whose history has no user message", async () => {
    // boundary: an assistant-only transcript has nothing to resend.
    setMessages([assistant("a1")]);
    rerender();
    await act(async () => {
      window.dispatchEvent(new CustomEvent("futureos:recover-run", {
        detail: { action: "retry", runId: "R9" },
      }));
      await Promise.resolve();
    });
    expect(h.state.handleSend).not.toHaveBeenCalled();
  });

  it("continues a run by loading its resume summary into the prompt", async () => {
    render();
    await act(async () => {
      window.dispatchEvent(new CustomEvent("futureos:recover-run", {
        detail: { action: "continue", runId: "R9" },
      }));
      await Promise.resolve();
    });
    expect(h.state.handleSend).toHaveBeenCalledTimes(1);
    expect((h.state.handleSend.mock.calls[0] as unknown[])[0]).toMatchObject({
      content: expect.stringContaining("继续上一个任务。"),
    });
  });
});

describe("agentThread forking", () => {
  it("forks from the user message that produced the reply and reports the new thread", async () => {
    setMessages([user("u1", { sourceEntryId: "entry-1" }), assistant("a1")]);
    rerender();
    await click("[data-fork]");

    expect(h.store.forkThread).toHaveBeenCalledWith("T1", "entry-1", expect.stringMatching(/^desktop-fork:/));
    expect(props.onForked).toHaveBeenCalledWith("T2");
  });

  it("reuses one idempotency key per fork intent across a failed retry", async () => {
    // concurrency: a double-click (or a UI retry after a failure) must not open
    // two branches from the same fork point.
    setMessages([user("u1", { sourceEntryId: "entry-1" }), assistant("a1")]);
    rerender();
    h.store.forkThread.mockRejectedValueOnce(new Error("backend down"));

    await click("[data-fork]");
    await click("[data-fork]");

    expect(h.store.forkThread).toHaveBeenCalledTimes(2);
    expect(h.store.forkThread.mock.calls[0]![2]).toBe(h.store.forkThread.mock.calls[1]![2]);
  });

  it("releases the idempotency key after a successful fork", async () => {
    setMessages([user("u1", { sourceEntryId: "entry-1" }), assistant("a1")]);
    rerender();
    await click("[data-fork]");
    await click("[data-fork]");

    // A deliberate second branch from the same message is a new intent.
    expect(h.store.forkThread.mock.calls[0]![2]).not.toBe(h.store.forkThread.mock.calls[1]![2]);
  });

  it("reports a fork failure with the backend's reason", async () => {
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    setMessages([user("u1", { sourceEntryId: "entry-1" }), assistant("a1")]);
    rerender();
    h.store.forkThread.mockRejectedValue(new Error("no such entry"));

    await click("[data-fork]");

    expect(toasts).toEqual([{ message: "Fork failed: no such entry", tone: "error" }]);
    off();
  });

  it("refuses to fork a message that is not persisted yet", async () => {
    // error-path: a live streaming reply has no entry id to branch from.
    const toasts: { message: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    rerender();

    await click("[data-fork]");

    expect(h.store.forkThread).not.toHaveBeenCalled();
    expect(toasts[0]?.message).toContain("not yet persisted");
    off();
  });

  it("walks back past an older reply to the user question that started the exchange", async () => {
    // boundary: the fork point is found by walking back from the selected reply
    // until a USER message is reached, so the walk must step over any earlier
    // assistant bubble. That happens for real after a retry - the thread holds the
    // failed reply and the new one - and every existing test uses a bare
    // [user, assistant] pair, so the first backward step always found the user
    // message and the "not a user message" arm never ran. Taking the immediate
    // predecessor instead would fork from the assistant bubble, which has no
    // `sourceEntryId`, and the fork would be refused as "not yet persisted".
    setMessages([
      user("u1", { sourceEntryId: "entry-1" }),
      assistant("a1", { status: "failed" }),
      assistant("a2"),
    ]);
    rerender();
    await click("[data-fork]");

    expect(h.store.forkThread).toHaveBeenCalledWith("T1", "entry-1", expect.stringMatching(/^desktop-fork:/));
    expect(props.onForked).toHaveBeenCalledWith("T2");
  });

  it("does nothing when there is no preceding user message to fork from", async () => {
    setMessages([assistant("a1")]);
    rerender();
    await click("[data-fork]");
    expect(h.store.forkThread).not.toHaveBeenCalled();
  });

  it("offers no fork affordance at all for an empty transcript", () => {
    setMessages([]);
    rerender();
    expect(container.querySelector("[data-list]")?.getAttribute("data-count")).toBe("0");
    expect(container.querySelector("[data-fork]")).toBeNull();
  });

  it("does not fork when no conversation is open", async () => {
    // The transcript can still be on screen from the cached snapshot while the
    // store has not produced a thread yet; there is nothing to branch from.
    rerender({ loadingStore: true, thread: null });
    await click("[data-fork]");
    expect(h.store.forkThread).not.toHaveBeenCalled();
  });
});

describe("agentThread compaction", () => {
  /** The agent event the backend emits when compaction reaches a terminal state. */
  function emitAgentEvent(over: Record<string, unknown> = {}) {
    window.dispatchEvent(new CustomEvent("future:agent-event", {
      detail: {
        eventType: "compaction_committed",
        payload: { operation_id: "op-1" },
        sessionId: "S1",
        threadId: "T1",
        ...over,
      },
    }));
  }

  async function flush() {
    await act(async () => {
      await Promise.resolve();
    });
  }

  it("waits for the matching committed event before settling", async () => {
    render();
    await click("[data-compact]");
    expect(h.client.compactThreadContext).toHaveBeenCalledWith("T1");

    emitAgentEvent();
    await flush();
    // A settled wait leaves no pending handle behind: the second compaction can
    // start immediately rather than being cancelled.
    await click("[data-compact]");
    expect(h.client.compactThreadContext).toHaveBeenCalledTimes(2);
  });

  it("replays a terminal event that arrived before the operation id was known", async () => {
    // concurrency: the backend can commit before `compactThreadContext` returns
    // the operation id, so the event is buffered and matched afterwards.
    let resolveCompact: (value: { operationId: string }) => void = () => {};
    h.client.compactThreadContext.mockImplementation(() => new Promise((resolve) => {
      resolveCompact = resolve;
    }));
    render();

    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-compact]")!.click();
      await Promise.resolve();
    });
    emitAgentEvent();
    resolveCompact({ operationId: "op-1" });
    await flush();

    // The buffered event matched, so the wait settled and a second compaction is
    // not blocked by the first one's cleanup.
    expect(h.client.compactThreadContext).toHaveBeenCalledTimes(1);
  });

  it("ignores events from another thread, session, shape, or operation", async () => {
    // boundary: only a matching terminal state may settle the wait, so none of
    // these may produce a toast (which is what a settle would do).
    const toasts: unknown[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await click("[data-compact]");

    emitAgentEvent({ threadId: "T2" });
    emitAgentEvent({ sessionId: "S9" });
    emitAgentEvent({ eventType: "message_delta" });
    emitAgentEvent({ payload: undefined });
    emitAgentEvent({ payload: { operation_id: "other" } });
    emitAgentEvent({ payload: {} });
    await flush();

    expect(h.client.compactThreadContext).toHaveBeenCalledTimes(1);
    expect(toasts).toEqual([]);
    off();
  });

  it("reports a failed compaction with the backend's reason", async () => {
    const toasts: { message: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await click("[data-compact]");
    emitAgentEvent({ eventType: "compaction_failed", payload: { error: "context too small", operation_id: "op-1" } });
    await flush();

    expect(toasts).toHaveLength(1);
    expect(toasts[0]!.message).toContain("context too small");
    off();
  });

  it("names an unnamed compaction failure instead of printing 'undefined'", async () => {
    const toasts: { message: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await click("[data-compact]");
    emitAgentEvent({ eventType: "compaction_failed", payload: { operation_id: "op-1" } });
    await flush();

    expect(toasts).toHaveLength(1);
    expect(toasts[0]!.message).toContain("The run failed. Please try again later.");
    off();
  });

  it.each([
    [true, "No conversation content was added after the last compaction."],
    [false, "There is no conversation context to compact."],
  ])("explains an unchanged compaction (already_compacted=%s)", async (alreadyCompacted, wording) => {
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await click("[data-compact]");
    emitAgentEvent({
      eventType: "compaction_unchanged",
      payload: { already_compacted: alreadyCompacted, operation_id: "op-1" },
    });
    await flush();

    expect(toasts).toEqual([{ message: wording, tone: "info" }]);
    off();
  });

  it("reports a compaction request the agent refused", async () => {
    // error-path: the invoke fails; the wait must settle rather than hang.
    const toasts: { message: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    h.client.compactThreadContext.mockRejectedValue(new Error("agent is busy"));
    render();
    await click("[data-compact]");
    await flush();

    expect(toasts).toHaveLength(1);
    expect(toasts[0]!.message).toContain("agent is busy");
    off();
  });

  it("times out rather than waiting forever for the agent's compaction result", async () => {
    // error-path: the backend can accept the request and never emit a terminal
    // event (a crashed worker). The wait is bounded so the composer unlocks.
    vi.useFakeTimers();
    try {
      const toasts: { message: string }[] = [];
      const off = onFutureEvent("toast", toast => void toasts.push(toast));
      render();
      await act(async () => {
        container.querySelector<HTMLButtonElement>("[data-compact]")!.click();
        await Promise.resolve();
        await vi.advanceTimersByTimeAsync(30 * 60 * 1000 + 1);
      });

      expect(toasts).toHaveLength(1);
      expect(toasts[0]!.message).toContain("Timed out waiting");
      off();
    }
    finally {
      vi.useRealTimers();
    }
  });

  it("stops waiting when the conversation is closed mid-compaction", async () => {
    // concurrency: unmounting cancels the wait, and a cancellation must not be
    // reported to the user as a failure.
    const toasts: unknown[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-compact]")!.click();
      await Promise.resolve();
    });

    act(() => root.unmount());
    await flush();

    expect(toasts).toEqual([]);
    off();
    // Recreate the root so the shared `afterEach` unmount stays valid.
    root = createRoot(container);
  });
});

describe("agentThread send with no model", () => {
  // A conversation opened in an install with no account and no provider has no
  // model to send with, and a press used to reach the Agent anyway, come back as
  // a failure and leave the reader to work out why. The click now opens the same
  // guide the new-conversation screen opens.
  it("hands the send to the shell, which opens its setup guide", async () => {
    const onNeedsModel = vi.fn();
    render({
      agentConnection: { readiness: "needs_login", status: "connected" },
      modelOptions: [],
      onNeedsModel,
    });

    expect(composer().dataset.sendBlocked).toBe("true");
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-blocked-send]")!.click();
      await Promise.resolve();
    });
    expect(onNeedsModel).toHaveBeenCalledTimes(1);
    expect(h.state.handleSend).not.toHaveBeenCalled();
  });

  it("keeps sending when there is a model to send with", () => {
    render({ onNeedsModel: vi.fn(), modelOptions: [{ id: "m1", label: "M1", provider: "future" } as never] });
    expect(composer().dataset.sendBlocked).toBe("false");
  });

  it("does not blame the model configuration while the Agent is unreachable", () => {
    // Offline the catalogue is empty because the request failed, not because
    // the user has no model: the status strip states the connection problem,
    // so the composer must not also ask to sign in or configure a model.
    render({
      agentConnection: { error: "offline", kind: "agent_unavailable", status: "disconnected" },
      modelOptions: [],
      onNeedsModel: vi.fn(),
    });
    expect(composer().dataset.sendBlocked).toBe("false");
  });

  it("does not block the panel's reading layer, which has no guide to open", () => {
    // boundary: the Vibe panel renders this view without `onNeedsModel`; a button
    // that neither sent nor explained itself would be worse than the old one.
    render();
    expect(composer().dataset.sendBlocked).toBe("false");
  });
});

describe("agentThread agent-connection notice", () => {
  const cases: [string, AgentConnectionState, string, string[]][] = [
    ["agent unreachable", { kind: "agent_unavailable", status: "disconnected" }, "FutureOS background service is not running", ["Retry"]],
    ["a model catalog error", { error: "the catalog is corrupt", kind: "model_error", status: "disconnected" }, "the catalog is corrupt", ["Retry"]],
    ["an unclassified disconnect", { kind: "unknown", status: "disconnected" }, "Connection error", ["Retry"]],
    // Both ways out, the recommendation first: an account needs nothing
    // configured, a provider needs a key from somewhere else.
    ["a login that is needed", { readiness: "needs_login", status: "connected" }, "No model configured", ["Sign in (recommended)", "Configure providers"]],
    ["every model disabled", { readiness: "all_disabled", status: "connected" }, "All models disabled", ["Model settings"]],
    ["no models configured", { readiness: "no_models", status: "connected" }, "No models available", ["Model settings"]],
  ];

  it.each(cases)("shows the notice for %s", (_case, connection, title, labels) => {
    render({ agentConnection: connection });
    expect(notice()).not.toBeNull();
    expect(notice()!.textContent).toContain(title);
    expect(noticeButtonLabels()).toEqual(labels);
  });

  it("stays silent for a healthy or still-checking connection", () => {
    render();
    expect(notice()).toBeNull();

    rerender({ agentConnection: { status: "checking" } });
    expect(notice()).toBeNull();
  });

  it("falls back to the generic detail when a disconnect carries no error text", () => {
    render({ agentConnection: { error: null, kind: "model_error", status: "disconnected" } });
    expect(notice()!.textContent).toContain("The background service is connected, but the model list couldn't be loaded");

    rerender({ agentConnection: { error: null, kind: "unknown", status: "disconnected" } });
    expect(notice()!.textContent).toContain("Please reopen FutureOS and try again.");
  });

  it("routes each notice's action to the right shell handler", async () => {
    async function clickNotice(which = 0) {
      await act(async () => {
        notice()!.querySelectorAll<HTMLButtonElement>("button")[which]!.click();
        await Promise.resolve();
      });
    }

    render({ agentConnection: { kind: "agent_unavailable", status: "disconnected" } });
    await clickNotice();
    expect(props.onRetryAgentConnection).toHaveBeenCalledTimes(1);

    // The recommendation is the first row: signing in.
    rerender({ agentConnection: { readiness: "needs_login", status: "connected" } });
    await clickNotice();
    expect(props.onSignIn).toHaveBeenCalledTimes(1);
    expect(props.onOpenProviders).not.toHaveBeenCalled();

    // The second row is the user's own provider — still one press away.
    await clickNotice(1);
    expect(props.onOpenProviders).toHaveBeenCalledTimes(1);

    rerender({ agentConnection: { readiness: "all_disabled", status: "connected" } });
    await clickNotice();
    expect(props.onOpenModels).toHaveBeenCalledTimes(1);

    expect(props.onOpenAccount).not.toHaveBeenCalled();
  });
});

describe("interrupting a run from the keyboard", () => {
  let uninstall: () => void;

  beforeEach(() => {
    resetAllCommandBindings();
    uninstall = installShortcuts();
  });
  afterEach(() => {
    uninstall();
  });

  function press() {
    const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code: "Period", ctrlKey: true, key: "." });
    act(() => {
      window.dispatchEvent(event);
    });
    return event;
  }

  it("stops the streaming reply", () => {
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    render();
    expect(press().defaultPrevented).toBe(true);
    expect(h.state.handleAbort).toHaveBeenCalledTimes(1);
  });

  it("claims nothing when there is nothing to stop", () => {
    // A finished conversation: the key stays free for the platform and for any
    // other command the user binds there.
    render();
    expect(press().defaultPrevented).toBe(false);
    expect(h.state.handleAbort).not.toHaveBeenCalled();
  });
});

describe("reading the transcript from the keyboard", () => {
  let uninstall: () => void;

  beforeEach(() => {
    resetAllCommandBindings();
    uninstall = installShortcuts();
  });
  afterEach(() => {
    uninstall();
  });

  function press(code: string, key: string) {
    const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, code, ctrlKey: true, altKey: true, key });
    act(() => {
      window.dispatchEvent(event);
    });
    return event;
  }

  it("copies the last reply", async () => {
    const toasts: { message: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    expect(press("KeyC", "c").defaultPrevented).toBe(true);
    await act(async () => {
      await Promise.resolve();
    });
    expect(vi.mocked(copyText)).toHaveBeenCalledWith("answer a1");
    expect(toasts[0]?.message).toBe("Copied the last reply");
    off();
  });

  it("says so when the clipboard refuses the copy", async () => {
    // A locked keyring or a WebView without clipboard permission: the key did its job
    // (it found the answer) and the write failed. Silence would look like the copy
    // worked, and the reader would paste nothing.
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast as { message: string }));
    vi.mocked(copyText).mockRejectedValueOnce(new Error("clipboard denied"));
    render();

    expect(press("KeyC", "c").defaultPrevented).toBe(true);
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(copyText).toHaveBeenCalledWith("answer a1");
    expect(toasts[0]?.tone).toBe("error");
    off();
  });

  it("leaves the copy key unclaimed while the turn has no answer", () => {
    // Nothing to copy: a key that fired on an empty transcript would take the
    // press and give nothing back. Walking back skips an interrupted reply.
    setMessages([user("u1")]);
    render();
    expect(press("KeyC", "c").defaultPrevented).toBe(false);
    expect(vi.mocked(copyText)).not.toHaveBeenCalled();
  });

  it("jumps to the live end", () => {
    // The corner's button from the keys; registered whether or not the button is
    // showing, since the button hides while the view is already at the bottom.
    render();
    expect(press("KeyG", "g").defaultPrevented).toBe(true);
    expect(h.paging.scrollToLatest).toHaveBeenCalledTimes(1);
  });
});

describe("agentThread send while the reply streams", () => {
  it("hands the message to the Agent's queue instead of holding it here", async () => {
    // A run in flight: the bubble streams and the run row is still open.
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    h.threadState.value = { ...h.threadState.value, activeRunId: "R1" };
    render();

    // The composer's send during a run is the queue action, not an interrupt.
    await click("[data-enqueue]");

    // The Agent holds it (`enqueue_coalescing`), so the run is not interrupted
    // and nothing stays behind in this window.
    expect(h.state.handleAbort).not.toHaveBeenCalled();
    expect(h.state.handleQueuedSend).toHaveBeenCalledWith({ attachments: [], content: "hi" });
    expect(h.state.handleSend).not.toHaveBeenCalled();
    // No client-side panel: the row lives in `get_state`'s `queuedRuns`, and a
    // second copy here would be a guess about the Agent's own order.
    expect(container.querySelector("[data-send-queue]")).toBeNull();
  });

  it("shows the Agent's waiting rows, and takes one back through the Agent", async () => {
    h.queue.value = {
      forget: vi.fn(),
      notice: null,
      refresh: vi.fn(),
      rows: [{ acceptedAt: "2026-11-03T10:00:00Z", position: 1, runId: "run-7", state: "queued", text: "waiting" }],
    };
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    render();

    const panel = container.querySelector("[data-send-queue]");
    expect(panel).not.toBeNull();
    // The panel opens as its header line: what waits is readable there, and the
    // rows are one press away.
    expect(panel!.textContent).toContain("1 waiting");
    expect(container.querySelectorAll("[data-queue-item]")).toHaveLength(0);
    await openQueue();
    expect(panel!.textContent).toContain("waiting");

    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-queue-remove]")!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    // Addressed by conversation and run id: the queue belongs to the session,
    // and a row the Agent accepted from somewhere else has no local run to look
    // the conversation up from.
    expect(h.queue.cancel).toHaveBeenCalledWith("T1", "run-7");
  });

  /**
   * The stop control is told what it carries, because it does carry it.
   *
   * Rows are the session's and start at the turn boundary, so ending the run is
   * also what lets them go. The count driving that wording is the Agent's own
   * queue (`agentQueue`), not a copy held here — this is the prop
   * `ComposerControls` already reads to decide between "Stop" and "Stop and send
   * the queued messages", and before it was supplied the control said plain
   * "Stop" however many rows were waiting.
   */
  it("tells the composer how many waiting rows a stop would carry", async () => {
    h.queue.value = {
      forget: vi.fn(),
      notice: null,
      refresh: vi.fn(),
      rows: [
        { acceptedAt: "2026-11-03T10:00:00Z", position: 1, runId: "run-3", state: "queued", text: "waiting" },
        { acceptedAt: "2026-11-03T10:00:01Z", position: 2, runId: "run-4", state: "queued", text: "also waiting" },
      ],
    };
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    render();

    expect(composer().dataset.queueCount).toBe("2");
  });

  /**
   * A parked row is not carried by a stop: it waits for a person to release it
   * (`hintParked`), so counting it would promise a send that never happens.
   */
  it("leaves a row that waits for a release out of what a stop carries", async () => {
    h.queue.value = {
      forget: vi.fn(),
      notice: null,
      refresh: vi.fn(),
      rows: [
        { acceptedAt: "2026-11-03T10:00:00Z", position: 1, runId: "run-4", state: "stale-waiting", text: "parked" },
        { acceptedAt: "2026-11-03T10:00:01Z", position: 2, runId: "run-5", state: "queued", text: "waiting" },
      ],
    };
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    render();

    expect(composer().dataset.queueCount).toBe("1");
  });

  /**
   * Fixing a typo in a waiting message corrects it where it waits.
   *
   * The queue is an order the reader built: editing used to be a removal and a
   * re-send, and a re-send enters at the back — so the corrected message left
   * after everything written behind it (reported 2026-11-14). The edit now names
   * the row and the new words, and the Agent keeps the run id, the place and the
   * files the message carries.
   */
  it("corrects a waiting message in place instead of re-sending it", async () => {
    h.queue.value = {
      forget: vi.fn(),
      notice: null,
      refresh: vi.fn(),
      rows: [{
        acceptedAt: "2026-11-03T10:00:00Z",
        attachments: [
          { kind: "image", name: "shot.png", path: "/Users/x/shot.png", size: 4096 },
          { kind: "file", name: "doc.pdf", path: "/Users/x/doc.pdf", size: 0 },
        ],
        position: 1,
        runId: "run-9",
        state: "queued",
        text: "look at this",
      }],
    };
    render();

    await openQueue();
    // The files the message carries are still shown; the edit keeps them without
    // naming them again.
    expect(container.querySelectorAll("[data-queue-attachment]")).toHaveLength(2);

    await act(async () => container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    const box = container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(box, "look at this instead");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click();
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(h.queue.edit).toHaveBeenCalledWith("T1", "run-9", "look at this instead");
    // Not a re-send: the row was not taken back, and nothing was queued again
    // behind it.
    expect(h.queue.cancel).not.toHaveBeenCalled();
    expect(h.state.handleQueuedSend).not.toHaveBeenCalled();
    expect(h.queue.value.refresh).toHaveBeenCalled();
  });

  /**
   * An emptied row is a deletion, and the bin says so.
   *
   * Saving it used to remove the row while the reader believed they were editing,
   * so the message they meant to correct was gone with nothing said.
   */
  it("says an empty edit is a removal instead of quietly taking the row", async () => {
    h.queue.value = {
      forget: vi.fn(),
      notice: null,
      refresh: vi.fn(),
      rows: [{ acceptedAt: "2026-11-03T10:00:00Z", position: 1, runId: "run-10", state: "queued", text: "waiting" }],
    };
    render();
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));

    await openQueue();
    await act(async () => container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    const box = container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(box, "   ");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    off();

    expect(h.queue.cancel).not.toHaveBeenCalled();
    expect(h.state.handleQueuedSend).not.toHaveBeenCalled();
    // Said, not done: the row is where it was and the reader learns why.
    expect(toasts).toEqual([{ message: "A message needs some text. Use the bin to remove it.", tone: "error" }]);
  });

  it("offers a parked row a start, because the Agent will not run it alone", async () => {
    h.queue.value = {
      forget: vi.fn(),
      notice: null,
      refresh: vi.fn(),
      rows: [{ acceptedAt: "2026-11-03T10:00:00Z", position: 1, runId: "run-8", state: "stale:stale", text: "too old" }],
    };
    render();

    await openQueue();
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-queue-release]")!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(h.queue.release).toHaveBeenCalledWith("T1", "run-8");
  });

  /**
   * A row can leave the Agent's queue without this window asking — folded into
   * the turn ahead, taken back on the phone, lost with a deleted conversation.
   * Without its terminal ack the row just disappears, and the reader believes the
   * message went out.
   */
  it("says why a row left the Agent's queue, even with no rows left to show", async () => {
    h.queue.value = { forget: vi.fn(), notice: { count: 1, reason: "merged" }, refresh: vi.fn(), rows: [] };
    render();

    const notice = container.querySelector("[data-queue-notice]");
    expect(notice).not.toBeNull();
    expect(notice!.textContent).toContain("folded into the turn");
    expect(container.querySelector("[data-send-queue]")).toBeNull();
  });

  it("shows the AI-generated content notice under the composer", () => {
    render();
    const notice = container.querySelector("[data-ai-disclaimer]");
    expect(notice?.textContent).toBe("Content is generated by AI. Please check it carefully.");
  });

  /**
   * The bin is this window's own act: its ack would otherwise come back as "a
   * waiting message was taken out of the queue" right after the reader took it
   * out, which reads as a fault rather than as confirmation.
   */
  it("takes its own removal out of the news, and names no file count it does not have", async () => {
    const forget = vi.fn();
    h.queue.value = {
      forget,
      notice: null,
      refresh: vi.fn(),
      rows: [{ acceptedAt: "2026-11-03T10:00:00Z", position: 1, runId: "run-9", state: "queued", text: "waiting" }],
    };
    render();

    // The Agent's queue reports a message's text, never the files it was sent
    // with, so the panel must not claim the message carried none.
    expect(container.querySelector("[data-send-queue]")!.textContent).not.toContain("Attachments:");

    await openQueue();
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-queue-remove]")!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(forget).toHaveBeenCalledWith("run-9");

    // An edit is the only kind there is — a removal and a re-send — so the trade
    // is named in the editor, before the save.
    act(() => container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    expect(container.querySelector("[data-send-queue]")!.textContent).toContain("Saving sends the new text only");
  });

  /**
   * A row can be the Agent's without this app ever having recorded a run for it
   * (a goal-plane note, a CLI prompt into the same conversation). When taking it
   * back fails, the row stays, and a click that leaves everything exactly as it
   * was and says nothing reads as a dead button.
   */
  it("says why a waiting row could not be taken back, instead of nothing", async () => {
    const forget = vi.fn();
    h.queue.value = {
      forget,
      notice: null,
      refresh: vi.fn(),
      rows: [{ acceptedAt: "2026-11-03T10:00:00Z", position: 1, runId: "run-10", state: "queued", text: "waiting" }],
    };
    h.queue.cancel.mockRejectedValueOnce(new Error("That queued message could not be found."));
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();

    await openQueue();
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-queue-remove]")!.click();
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    off();

    expect(toasts).toHaveLength(1);
    expect(toasts[0]?.tone).toBe("error");
    expect(toasts[0]?.message).toContain("That queued message could not be found.");
    // It is still in the queue, so whatever becomes of it later is still news.
    expect(forget).not.toHaveBeenCalled();
  });

  it("hands one message per send to the Agent, never a joined one", async () => {
    // The join is the Agent's (`enqueue_coalescing` folds the burst into one
    // turn); this window must hand each message over as it was written.
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    render();
    await click("[data-enqueue]");
    await click("[data-enqueue]");
    expect(h.state.handleQueuedSend).toHaveBeenCalledTimes(2);
    expect(h.state.handleQueuedSend.mock.calls.map(call => call[0])).toEqual([
      { attachments: [], content: "hi" },
      { attachments: [], content: "hi" },
    ]);
    expect(h.state.handleSend).not.toHaveBeenCalled();
  });
});

/**
 * The card's two writes, through the transcript.
 *
 * The answer lives in the composer (its pill and the conversation draft), so the
 * transcript only hands the pick over — but "only" is the whole contract: the
 * composer must be told, and the card closed must also tell the store, or the
 * conversation keeps a badge for a question the reader dismissed.
 */
describe("the choice card's two writes", () => {
  beforeEach(() => {
    h.state.selectChoice.mockClear();
    h.state.clearChoice.mockClear();
    h.store.dismissThreadChoice.mockClear();
    h.store.dismissThreadChoice.mockResolvedValue(true);
  });

  it("hands a pick to the composer rather than keeping it", async () => {
    render();
    await click("[data-choice-pick]");

    expect(h.state.selectChoice).toHaveBeenCalledWith("forest", expect.objectContaining({ title: "接下来做哪一件事？" }));
  });

  it("drops the answer in the composer and clears the store's mark on the way out", async () => {
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();

    await click("[data-choice-dismiss]");
    await act(async () => {
      await Promise.resolve();
    });

    // Both halves, in the order that matters: the draft first (a pill claiming an
    // answer nobody sent), then the store's row the lists draw from.
    expect(h.state.clearChoice).toHaveBeenCalledTimes(1);
    expect(h.store.dismissThreadChoice).toHaveBeenCalledWith("T1");
    expect(toasts[0]?.message).toBe("Dismissed — nothing was sent to the model");
    off();
  });

  it("says so when the store will not clear the mark", async () => {
    h.store.dismissThreadChoice.mockRejectedValueOnce(new Error("agent offline"));
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();

    await click("[data-choice-dismiss]");
    await act(async () => {
      await Promise.resolve();
    });

    // The draft is already gone, so silence here would leave the lists claiming a
    // question is still open with nothing on screen to answer it.
    expect(toasts[0]).toEqual({ message: "Could not close this choice — try again", tone: "error" });
    off();
  });
});

/**
 * What a waiting message's own controls do when the Agent refuses.
 *
 * The panel is a view of the Agent's queue, so every control here is a command to
 * the Agent followed by a re-read — and a failure is said out loud with the row
 * left where it was, because a queue that empties on a refusal is a lie about what
 * will be sent.
 */
describe("a waiting message whose command fails", () => {
  const waitingRow: AgentQueueRow = {
    acceptedAt: "2026-12-09T10:00:00Z",
    attachments: [{ kind: "file", name: "notes.md", path: "/work/notes.md", size: 0 }],
    position: 1,
    runId: "run_7",
    state: "queued",
    text: "the paragraph it was accepted with",
  };

  function fillQueue(row: AgentQueueRow = waitingRow) {
    h.queue.value = { forget: vi.fn(), notice: null, refresh: vi.fn(), rows: [row] };
  }

  it("keeps the message and says why the bin did nothing", async () => {
    fillQueue();
    h.queue.cancel.mockRejectedValueOnce(new Error("queue is gone"));
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await openQueue();

    await click("[data-queue-remove]");
    await act(async () => {
      await Promise.resolve();
    });

    expect(h.queue.cancel).toHaveBeenCalledWith("T1", "run_7");
    expect(toasts[0]).toEqual({ message: "That waiting message could not be changed: queue is gone", tone: "error" });
    // Nothing is forgotten locally on a refusal: the Agent still holds it, and
    // the panel is re-read rather than guessed at.
    expect(h.queue.value.forget).not.toHaveBeenCalled();
    expect(h.queue.value.refresh).toHaveBeenCalled();
    off();
  });

  it("says why a parked message could not be released", async () => {
    fillQueue({ ...waitingRow, state: "stale_agent_restarted" });
    h.queue.release.mockRejectedValueOnce(new Error("no such run"));
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await openQueue();

    await click("[data-queue-release]");
    await act(async () => {
      await Promise.resolve();
    });

    expect(h.queue.release).toHaveBeenCalledWith("T1", "run_7");
    expect(toasts[0]).toEqual({ message: "That waiting message could not be changed: no such run", tone: "error" });
    expect(h.queue.value.refresh).toHaveBeenCalled();
    off();
  });

  it("names the file a waiting message carries when it is no longer there", async () => {
    fillQueue();
    h.store.openPath.mockRejectedValueOnce(new Error("ENOENT"));
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await openQueue();

    await click("[data-queue-attachment]");
    await act(async () => {
      await Promise.resolve();
    });

    // The path belongs to this machine, so a missing file is this machine's news —
    // and the message is still queued either way.
    expect(h.store.openPath).toHaveBeenCalledWith("/work/notes.md");
    expect(toasts[0]?.message).toContain("notes.md");
    expect(toasts[0]?.tone).toBe("error");
    off();
  });

  it("refuses to save an empty edit rather than turning it into a delete", async () => {
    fillQueue();
    const toasts: { message: string; tone?: string }[] = [];
    const off = onFutureEvent("toast", toast => void toasts.push(toast));
    render();
    await openQueue();

    await click("[data-queue-edit]");
    const field = container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    const setValue = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
    await act(async () => {
      setValue.call(field, "   ");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click("[data-queue-save]");

    expect(h.queue.edit).not.toHaveBeenCalled();
    expect(toasts[0]).toEqual({ message: "A message needs some text. Use the bin to remove it.", tone: "error" });
    off();
  });

  it("rewrites the sentence around a changed answer in one edit", async () => {
    fillQueue({
      ...waitingRow,
      choice: {
        mode: "single",
        options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
        selectedIds: ["forest"],
        title: "接下来做哪一件事？",
      },
      text: "[接下来做哪一件事？ → 重画森林图]",
    });
    render();
    await openQueue();

    await click("[data-queue-choice-action=change]");
    const rowFor = (label: string) => [...document.querySelectorAll<HTMLElement>("button")]
      .find(node => node.textContent?.trim() === label);
    await act(async () => rowFor("补一张流程图")!.click());
    await act(async () => {
      await Promise.resolve();
    });

    // The row's words are what the run sends, so the pick and the sentence it
    // describes go to the Agent together; the row keeps its place in the queue.
    expect(h.queue.editChoice).toHaveBeenCalledTimes(1);
    const [threadId, runId, content, choice] = h.queue.editChoice.mock.calls[0]!;
    expect(threadId).toBe("T1");
    expect(runId).toBe("run_7");
    expect(content).toContain("补一张流程图");
    expect(choice).toEqual(expect.objectContaining({ selectedIds: ["flow"] }));
    expect(h.queue.value.refresh).toHaveBeenCalled();
  });
});

/**
 * The queue's controls, and the restore button, in the states where they are
 * drawn but there is nothing for them to act on.
 *
 * A queue panel is a view of what the Agent holds, and the Agent can hold rows
 * for a conversation this window has not opened yet; a control pressed then must
 * do nothing rather than address a thread id that is not there.
 */
describe("the queue's controls with no conversation open", () => {
  it("queues nothing and removes nothing without a thread", async () => {
    h.queue.value = {
      forget: vi.fn(),
      notice: null,
      refresh: vi.fn(),
      rows: [{
        acceptedAt: "2026-12-09T10:00:00Z",
        position: 1,
        runId: "run_7",
        state: "queued",
        text: "waiting",
      }],
    };
    render({ thread: null });
    await act(async () => {
      await Promise.resolve();
    });

    // The queue is still the Agent's to show; only the commands need an owner.
    await click("[data-enqueue]");
    await openQueue();
    await click("[data-queue-remove]");

    expect(h.state.handleQueuedSend).not.toHaveBeenCalled();
    expect(h.queue.cancel).not.toHaveBeenCalled();
    expect(h.queue.value.refresh).not.toHaveBeenCalled();
  });

  it("brings an archived conversation back on one press", async () => {
    const onRestoreArchived = vi.fn();
    render({ onRestoreArchived, thread: { ...thread, status: "archived" } as StoredThread });
    await act(async () => {
      await Promise.resolve();
    });

    const restore = [...container.querySelectorAll("button")]
      .find(button => button.textContent?.trim() === "Unarchive");
    expect(restore).toBeDefined();
    await act(async () => restore!.click());

    expect(onRestoreArchived).toHaveBeenCalledWith(expect.objectContaining({ id: "T1" }));
  });
});

describe("d6 execution presentation", () => {
  it("marks cached content offline and disables sending with a reason until the agent is reachable", () => {
    render({ agentConnection: { error: "offline", kind: "agent_unavailable", status: "disconnected" } });
    const status = container.querySelector<HTMLElement>("[data-execution-status]");
    expect(status?.dataset.connection).toBe("disconnected");
    expect(status?.dataset.freshness).toBe("cached");
    expect(status?.dataset.caughtUp).toBe("false");
    expect(status?.textContent).toContain("Offline — showing cached content");
    expect(composer().getAttribute("data-disabled")).toBe("true");
    expect(status?.textContent).toContain("Sending is unavailable until the connection returns.");
  });

  it("does not call a streaming reply preview caught up", () => {
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    render();
    const status = container.querySelector<HTMLElement>("[data-execution-status]");
    expect(status?.dataset.freshness).toBe("preview");
    expect(status?.dataset.caughtUp).toBe("false");
    expect(status?.textContent?.trim()).toBe("Generating a reply…");
  });

  it("passes the offline state to the approval prompt without auto-approving", () => {
    const approval = { id: "a1", threadId: "T1", toolName: "shell" } as unknown as StoredApprovalRequest;
    render({ activeApproval: approval, agentConnection: { error: "offline", kind: "agent_unavailable", status: "disconnected" } });
    expect(container.querySelector("[data-approval]")?.getAttribute("data-offline")).toBe("true");
    expect(props.onApprovalDecision).not.toHaveBeenCalled();
  });

  it("surfaces stopping and a failed stop request instead of hiding them", async () => {
    setMessages([user("u1"), assistant("a1", { status: "streaming" })]);
    let reject!: (error: Error) => void;
    h.state.handleAbort.mockImplementationOnce(() => new Promise<void>((_, no) => {
      reject = no;
    }));
    render();
    await act(async () => {
      container.querySelector<HTMLButtonElement>("[data-abort]")!.click();
      await Promise.resolve();
    });
    let status = container.querySelector<HTMLElement>("[data-execution-status]");
    expect(status?.dataset.run).toBe("stopping");
    await act(async () => {
      reject(new Error("stop failed"));
      await Promise.resolve();
      await Promise.resolve();
    });
    status = container.querySelector<HTMLElement>("[data-execution-status]");
    expect(status?.dataset.run).not.toBe("stopping");
    expect(status?.textContent).toContain("Could not confirm the stop request");
  });

  it("keeps one atomic status live region mounted, and separates its sentences", () => {
    // Healthy: the region exists (so the first update after a state change is
    // an update, not an insertion) but is visually hidden and silent.
    render();
    const live = container.querySelector<HTMLElement>("[role=status][data-execution-status]")!;
    expect(live).not.toBeNull();
    expect(live.getAttribute("aria-live")).toBe("polite");
    expect(live.getAttribute("aria-atomic")).toBe("true");
    expect(live.className).toContain("sr-only");
    expect(live.textContent).toBe("");

    // Offline + cached: the same node becomes visible and reads as three
    // separate sentences instead of running the words together.
    rerender({ agentConnection: { error: "offline", kind: "agent_unavailable", status: "disconnected" } });
    const shown = container.querySelector<HTMLElement>("[role=status][data-execution-status]")!;
    expect(shown).toBe(live);
    expect(shown.className).not.toContain("sr-only");
    expect(shown.textContent).toBe(
      "Offline — showing cached content Cached content is readable; sending waits for the connection. Sending is unavailable until the connection returns.",
    );
  });

  it("counts failed steps in a partial reply while keeping the result visible", () => {
    setMessages([
      user("u1"),
      assistant("a1", {
        activityItems: [{
          id: "t1",
          kind: "shell",
          status: "failed",
        }] as AgentMessage["activityItems"],
        content: "Partial result",
        status: "complete",
      }),
    ]);
    render();
    const status = container.querySelector<HTMLElement>("[data-execution-status]");
    expect(status?.dataset.run).toBe("partial");
    expect(status?.dataset.failedItems).toBe("1");
    expect(status?.textContent).toContain("Partial result");
    expect(container.querySelector("[data-list]")?.getAttribute("data-count")).toBe("2");
  });
});
