import type { ChoiceAnswer } from "../agent/composer/choiceAnswer";
import type { SendQueueChoiceItem } from "../agent/SendQueuePanel";
import type { RemoteComposerHandle } from "./RemoteComposer";
// @vitest-environment jsdom
import type { RemotePeer } from "./remotePeerClient";
import type { RemoteQueueRow } from "./remoteQueue";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { emitFutureEvent } from "../../lib/futureEvents";
import { RemoteComposer } from "./RemoteComposer";
import { clearRemoteComposerDraft } from "./remoteComposerDraft";
import { getRemoteOutbox, resetRemoteOutbox } from "./remotePromptOutbox";

/**
 * The composer's contract is about *which machine* a prompt or a stop goes to,
 * and about not losing the user's text: a prompt that failed on the wire must
 * not cost them the paragraph they wrote.
 */

const prompt = vi.fn<(
  desktopId: string,
  sessionId: string,
  message: string,
  attachments?: string[],
  workspaceId?: string | null,
  fresh?: { modelId?: string | null; thinkingLevel?: string | null } | null,
  commandId?: string,
  busyPolicy?: string,
) => Promise<{ sessionId: string; threadId: string }>>();
const abort = vi.fn<(desktopId: string, sessionId: string) => Promise<unknown>>();
const upload = vi.fn<(input: { desktopId: string; path: string }) => Promise<{ uploadId: string; name: string; contentHash: string }>>();
const previewRemote = vi.fn<(input: { desktopId: string; sessionId: string; path: string; name: string }) => Promise<{ name: string; path: string }>>();
const listSkills = vi.fn<(desktopId: string) => Promise<unknown[]>>();
const getPromptReceipt = vi.fn<(desktopId: string, commandId: string) => Promise<{ sessionId: string; threadId: string; runId: string } | null>>();
vi.mock("./remotePeerClient", () => ({
  promptRemoteConversation: (...args: Parameters<typeof prompt>) => prompt(...args),
  getRemotePromptReceipt: (...args: Parameters<typeof getPromptReceipt>) => getPromptReceipt(...args),
  abortRemoteRun: (...args: Parameters<typeof abort>) => abort(...args),
  uploadRemoteFile: (...args: Parameters<typeof upload>) => upload(...args),
  previewRemoteFile: (...args: Parameters<typeof previewRemote>) => previewRemote(...args),
  // The `/` menu's skills, which are the host's own list.
  listRemoteInstalledSkills: (...args: Parameters<typeof listSkills>) => listSkills(...args),
  // The control row carries the host's own approval mode, which the composer
  // reads on mount: a host that reports a mode shows the menu, and one that
  // cannot is a host the composer draws the other controls without.
  getRemoteApprovalSettings: async () => ({ approvalTier: "manual", sandboxAvailable: false }),
  // A host that reports its fusion settings: this one reports fusion switched off.
  requestRemotePeer: async (_desktopId: string, command: { type: string }) =>
    command.type === "get_fusion_settings" ? { enabled: false } : null,
  setRemoteApprovalTier: async (_desktopId: string, tier: string) => tier,
}));

/**
 * The host's queue, as the composer reads it.
 *
 * The hook is replaced by a mutable list so a test says what that host holds and
 * re-renders into it: what must be drawn is the host's rows, never a copy the
 * composer made. The two commands are asserted as commands — what the panel's
 * controls ask the host to do — and their wire shapes are covered by
 * `remoteQueue.test.ts`.
 */
let queueRows: RemoteQueueRow[] = [];
let queueNotice: { reason: string; count: number } | null = null;
const refreshQueue = vi.fn<() => void>();
const forgetQueued = vi.fn<(runId: string) => void>();
const cancelQueued = vi.fn<(desktopId: string, sessionId: string, runId: string) => Promise<void>>();
const releaseQueued = vi.fn<(desktopId: string, sessionId: string, runId: string) => Promise<void>>();
const editQueued = vi.fn<(desktopId: string, sessionId: string, runId: string, message: string, choice?: SendQueueChoiceItem) => Promise<void>>();
vi.mock("./remoteQueue", () => ({
  // The value the real module defines (`remoteQueue.test.ts` holds it to this).
  QUEUED_SEND_POLICY: "enqueue_coalescing",
  isParkedRemoteQueueRow: (row: { state: string }) => row.state.startsWith("stale"),
  // The real reason mapping: a test asserting the sentence wants the mapping the
  // composer uses, not a stub of it.
  remoteQueueNoticeReason: (reason: string) =>
    ["merged", "cancelled", "superseded", "session_deleted"].includes(reason) ? reason : "other",
  useRemoteQueue: () => ({ forget: forgetQueued, notice: queueNotice, refresh: refreshQueue, rows: queueRows }),
  cancelRemoteQueuedRun: (...args: Parameters<typeof cancelQueued>) => cancelQueued(...args),
  editRemoteQueuedRun: (...args: Parameters<typeof editQueued>) => editQueued(...args),
  releaseRemoteQueuedRun: (...args: Parameters<typeof releaseQueued>) => releaseQueued(...args),
}));

const openDialog = vi.fn<(options: Record<string, unknown>) => Promise<string | null>>();
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: Parameters<typeof openDialog>) => openDialog(...args),
}));

/**
 * The clipboard's file sources, mocked at the module the composer shares with the
 * local one: a Finder copy (paths recovered from WKWebView) and a screenshot
 * (bytes written to a temporary file, because the host's upload takes a path).
 */
const nativePaths = vi.fn<() => Promise<string[]>>();
const openLocalPath = vi.fn<(path: string) => Promise<void>>();
const nativeImage = vi.fn<() => Promise<{ name: string; path: string } | null>>();
const saveImage = vi.fn<(input: { bytes: number[]; extension: string }) => Promise<{ path: string }>>();
const saveFile = vi.fn<(input: { bytes: number[]; name: string }) => Promise<{ path: string }>>();
vi.mock("../../integrations/storage/threadStore", () => ({
  openPath: (path: string) => openLocalPath(path),
  readNativeClipboardFilePaths: () => nativePaths(),
  readNativeClipboardImage: () => nativeImage(),
  savePastedFile: (input: { bytes: number[]; name: string }) => saveFile(input),
  savePastedImage: (input: { bytes: number[]; extension: string }) => saveImage(input),
}));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom has no layout, so a menu cannot scroll its highlighted row into view.
Element.prototype.scrollIntoView = vi.fn();

const peer = {
  agentAvailable: true,
  bridgeInstanceId: "bridge_1",
  connected: true,
  stopped: false,
  desktopId: "desktop_a",
  error: null,
  // The capability a current host declares, which is what puts its skills in the
  // `/` menu; the tests that are about the menu without them pass their own.
  features: ["skills_v1"],
  icon: "laptop",
  name: "Studio iMac",
  pairId: "pair_1",
};

/**
 * That host's conversations, as its catalogue carries them: the `#` menu's
 * source. A chat and a workspace conversation, so the row's workspace label is
 * exercised too.
 */
const conversations = [
  { sessionId: "sess_2", title: "Fix the flaky test", mode: "chat" as const, lastMessageAt: 300 },
  {
    sessionId: "sess_3",
    title: "Release notes",
    mode: "workspace" as const,
    workspaceId: "ws_1",
    workspaceName: "future-os",
    lastMessageAt: 200,
  },
];

async function mount(props: {
  archived?: boolean;
  canCompact?: boolean;
  conversations?: typeof conversations;
  desktopId?: string;
  onCompact?: () => void;
  onChoiceChange?: (answer: ChoiceAnswer | null) => void;
  onCreated?: (sessionId: string) => void;
  onSent?: () => void;
  peer?: RemotePeer;
  ref?: React.Ref<RemoteComposerHandle>;
  sessionId?: string;
  streaming?: boolean;
  workspaceId?: string | null;
} = {}) {
  const onCreated = props.onCreated ?? vi.fn();
  const onSent = props.onSent ?? vi.fn();
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  // What one render is given, before any per-render override: a re-render (the
  // streaming tests need one) must not silently drop the other props.
  const resolved = {
    archived: props.archived ?? false,
    canCompact: props.canCompact ?? false,
    conversations: props.conversations ?? [],
    desktopId: props.desktopId ?? "desktop_a",
    onChoiceChange: props.onChoiceChange,
    onCompact: props.onCompact,
    onCreated,
    onSent,
    peer: props.peer ?? peer,
    ref: props.ref,
    sessionId: props.sessionId ?? "sess_1",
    streaming: props.streaming,
    workspaceId: props.workspaceId ?? null,
  };
  const element = (overrides: Partial<typeof resolved> = {}) => (
    <RemoteComposer {...resolved} {...overrides} />
  );
  await act(async () => {
    root.render(element());
  });
  // The field is a textarea: the local composer's editor is a contenteditable
  // div, so this is the closest markup the remote one can share — and a
  // `TextInput` put a bordered control inside the bordered shell.
  const input = container.querySelector("textarea")!;
  // By accessible name: the attach and send controls are icon buttons (as they
  // are in this app's own composer), so they have an aria-label rather than text.
  const button = (label: string) => [...container.querySelectorAll("button")]
    .find(node => node.textContent === label || node.getAttribute("aria-label") === label);
  return {
    button,
    container,
    input,
    onCreated,
    onSent,
    text: () => container.textContent ?? "",
    type: async (value: string) => {
      await act(async () => {
        // React reads the value off the event, so set it then dispatch input.
        const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
        setter.call(input, value);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    },
    press: async (key: string, init: KeyboardEventInit = {}) => {
      await act(async () => {
        input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key, ...init }));
      });
    },
    /**
     * The same component with one prop changed, as the caller does when the host
     * starts or settles a run: the composer is re-rendered, not remounted (the
     * shell's key covers desktop+session only).
     */
    rerender: async (overrides: Partial<typeof resolved>) => {
      await act(async () => root.render(element(overrides)));
    },
    unmount: async () => {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}

async function settle(): Promise<void> {
  await act(async () => {
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
  });
}

/**
 * Open the send queue's rows.
 *
 * The panel draws its header line — title, count, what will become of the waiting
 * messages — and no rows until it is pressed, the same as the phone's. A test
 * about a row crosses that press first, exactly as a reader does.
 */
async function openQueue(view: { container: HTMLElement }) {
  await act(async () => {
    const toggle = view.container.querySelector<HTMLButtonElement>("[data-queue-toggle]");
    if (!toggle)
      throw new Error("the send queue draws no toggle");
    toggle.click();
    await Promise.resolve();
  });
}

beforeEach(() => {
  // The composer persists drafts and outbox in localStorage; without this
  // tests leak queued prompts and staged uploads between cases.
  localStorage.clear();
  clearRemoteComposerDraft("desktop_a", "sess_1");
  resetRemoteOutbox();

  saveFile.mockReset();
  saveImage.mockReset();
  nativePaths.mockReset().mockResolvedValue([]);
  openLocalPath.mockReset().mockResolvedValue(undefined);
  nativeImage.mockReset().mockResolvedValue(null);
  saveFile.mockResolvedValue({ path: "/tmp/pasted" });

  listSkills.mockReset().mockResolvedValue([]);
  prompt.mockReset().mockResolvedValue({ sessionId: "sess_1", threadId: "thread_1" });
  getPromptReceipt.mockReset().mockResolvedValue(null);
  abort.mockReset().mockResolvedValue(undefined);
  upload.mockReset().mockResolvedValue({ uploadId: "upload_1", name: "notes.txt", contentHash: "abc" });
  previewRemote.mockReset().mockImplementation(async input => ({ name: input.name, path: `/cache/${input.name}` }));
  openDialog.mockReset().mockResolvedValue("/local/notes.txt");
  // The host's queue: empty unless a test says what that machine holds.
  queueRows = [];
  queueNotice = null;
  refreshQueue.mockReset();
  forgetQueued.mockReset();
  cancelQueued.mockReset().mockResolvedValue(undefined);
  releaseQueued.mockReset().mockResolvedValue(undefined);
  editQueued.mockReset().mockResolvedValue(undefined);
});

it("prompts the conversation it belongs to and clears only on success", async () => {
  const view = await mount();
  await view.type("hello host");
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(prompt).toHaveBeenCalledWith("desktop_a", "sess_1", "hello host", [], null, { modelId: null, thinkingLevel: null }, expect.any(String));
  expect(view.onSent).toHaveBeenCalledTimes(1);
  expect(view.input.value).toBe("");
  // An existing conversation was not created, so nothing adopts an id.
  expect(view.onCreated).not.toHaveBeenCalled();
  await view.unmount();
});

it.each([
  {},
  { isComposing: true },
  { keyCode: 229 },
  { code: "Enter", key: "Unidentified" },
])("requires release before sending after an IME Enter with markers %j", async (init: KeyboardEventInit) => {
  const view = await mount();
  await view.type("候选词");
  if (Object.keys(init).length === 0) {
    await act(async () => {
      view.input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
    });
  }
  await view.press("Enter", init);
  await act(async () => {
    view.input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
  });
  await view.press("Enter", { repeat: true });
  await view.press("Enter");
  expect(prompt).not.toHaveBeenCalled();
  expect(view.input.value).toBe("候选词");

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, key: "Enter" }));
  });
  await view.press("Enter");
  await settle();
  expect(prompt).toHaveBeenCalledTimes(1);
  expect(view.input.value).toBe("");
  await view.unmount();
});

it("leaves the slash menu and its command alone during composition and a held Enter", async () => {
  const onCompact = vi.fn();
  const view = await mount({ canCompact: true, onCompact });
  await view.type("/compact");
  await act(async () => {
    view.input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
  });
  await view.press("ArrowDown");
  await view.press("Enter");
  await act(async () => {
    view.input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true }));
  });
  await view.press("Enter", { repeat: true });
  expect(onCompact).not.toHaveBeenCalled();
  expect(prompt).not.toHaveBeenCalled();
  expect(view.input.value).toBe("/compact");

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keyup", { bubbles: true, key: "Enter" }));
  });
  await view.press("Enter");
  expect(onCompact).toHaveBeenCalledTimes(1);
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

/**
 * The draft case: with no session id the host creates the conversation, and the
 * ids in the ack are the only way the caller can open it.
 */
it("adopts the conversation the host created for a draft", async () => {
  prompt.mockResolvedValue({ sessionId: "sess_new", threadId: "thread_new" });
  const view = await mount({ sessionId: "" });
  await view.type("first message");
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(prompt).toHaveBeenCalledWith("desktop_a", "", "first message", [], null, { modelId: null, thinkingLevel: null }, expect.any(String));
  expect(view.onCreated).toHaveBeenCalledWith("sess_new");
  expect(view.onSent).toHaveBeenCalledTimes(1);
  await view.unmount();
});

it("keeps the text when the host refuses the prompt", async () => {
  prompt.mockRejectedValue(new Error("agent_unavailable"));
  const view = await mount();
  await view.type("do not lose me");
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(view.text()).toContain("agent_unavailable");
  expect(view.input.value).toBe("do not lose me");
  expect(view.onSent).not.toHaveBeenCalled();
  await view.unmount();
});

it("sends on Enter, but not on Shift+Enter", async () => {
  const view = await mount();
  await view.type("via keyboard");
  await view.press("Enter");
  await settle();
  expect(prompt).toHaveBeenCalledTimes(1);

  prompt.mockClear();
  await view.type("newline");
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter", shiftKey: true }));
  });
  await settle();
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

/**
 * Whitespace alone is not a prompt, and neither is nothing at all.
 *
 * Both ways in are asserted: the button is disabled, and Enter — which reaches
 * `send` even while that button is disabled — does nothing either. The second is
 * the one that would otherwise be covered by nothing at all.
 */
it("refuses to send an empty message", async () => {
  const view = await mount();
  expect(view.button("Send")!.disabled).toBe(true);

  await view.press("Enter");
  await settle();
  expect(prompt).not.toHaveBeenCalled();

  await view.type("   ");
  await act(async () => view.button("Send")!.click());
  await settle();
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

/**
 * Stop replaces Send while a run is in flight and nothing is drafted — the host
 * would refuse a second prompt.
 */
it("stops a run in flight instead of sending", async () => {
  const view = await mount({ streaming: true });

  expect(view.button("Stop")).toBeTruthy();
  expect(view.button("Send")).toBeUndefined();
  await act(async () => view.button("Stop")!.click());
  await settle();

  expect(abort).toHaveBeenCalledWith("desktop_a", "sess_1");
  expect(view.onSent).toHaveBeenCalledTimes(1);
  await view.unmount();
});

/**
 * A draft typed during a run used to wait in the field, because the host refuses
 * a second prompt while it is answering the first ("This session is still
 * running; wait for it to finish or abort it first"). It now has somewhere to
 * go: the send button asks whether to hand the draft to the conversation's
 * session — which queues it on the host — or to interrupt the run and send it
 * now. Enter asks the same question, and the draft is never taken without a
 * choice.
 */
it("asks what a send means while a run is in flight, however much is drafted", async () => {
  const view = await mount({ streaming: true });
  await view.type("a follow-up");

  expect(view.button("Send")).toBeUndefined();
  // With a draft, Stop is no longer the only control in this slot.
  expect(view.button("Stop")).toBeUndefined();
  expect(view.button("Choose what to do with this message")).toBeTruthy();

  // Enter takes the same route as the button, and the draft survives it.
  await view.press("Enter");
  await settle();
  expect(prompt).not.toHaveBeenCalled();
  expect(view.input.value).toBe("a follow-up");

  // The run ends: the question is gone, and the draft can go as it always did.
  await view.rerender({ streaming: false });
  expect(view.button("Choose what to do with this message")).toBeUndefined();
  expect(view.button("Stop")).toBeUndefined();
  expect(view.button("Send")!.disabled).toBe(false);
  await act(async () => view.button("Send")!.click());
  await settle();
  expect(prompt).toHaveBeenCalledTimes(1);
  await view.unmount();
});

it("surfaces a failed stop", async () => {
  abort.mockRejectedValue(new Error("peer_not_connected"));
  const view = await mount({ streaming: true });
  await act(async () => view.button("Stop")!.click());
  await settle();

  expect(view.text()).toContain("peer_not_connected");
  await view.unmount();
});

it("ignores a second stop while one is in flight", async () => {
  let release: (() => void) | null = null;
  abort.mockImplementation(() => new Promise((resolve) => {
    release = () => resolve(undefined);
  }));
  const view = await mount({ streaming: true });

  await act(async () => view.button("Stop")!.click());
  // The abort is outstanding, so the control is closed and says so: `disabled` is
  // the single guard against a second stop (there is no second check to make),
  // and the label changes with the state as this app's own composer's does.
  const stopping = view.button("Stopping…")!;
  expect(stopping.disabled).toBe(true);
  await act(async () => stopping.click());
  expect(abort).toHaveBeenCalledTimes(1);

  await act(async () => {
    release?.();
  });
  await settle();
  await view.unmount();
});

/**
 * The box is this app's own, down to the shape of its controls.
 *
 * The two composers sit one above the other on the same screen, so a difference
 * is not a matter of taste — it reads as two products. The field had an inner
 * border (a `TextInput` inside an already-bordered shell) and the send control
 * was a labelled button where this app's is an icon. Measured rather than
 * described: the shell's classes are the local form's, the field carries no
 * border of its own, and the send control is the local icon button.
 */
it("uses this app's own field and send control, not a control nested in the shell", async () => {
  const view = await mount();
  const form = view.container.querySelector("form")!;
  for (const part of ["rounded-lg", "border", "shadow-panel"]) {
    expect(form.className, `the shell is missing ${part}`).toContain(part);
  }

  const field = view.input;
  // Two nested borders: the shell's and the field's. The local editor has none.
  expect(field.className).not.toContain("border");
  for (const part of ["min-h-14", "px-2", "py-1", "text-sm", "leading-5", "placeholder:text-ink-muted"]) {
    expect(field.className, `the field is missing ${part}`).toContain(part);
  }

  const send = view.button("Send")!;
  expect(send.className).toContain("size-7");
  // Icon only: the label is an accessible name, not the button's content.
  expect(send.textContent).toBe("");
  expect(send.querySelector("svg")).not.toBeNull();
  await view.unmount();
});

// ── attachments ─────────────────────────────────────────────────────────────

/** A staged file is shown by the name the host gave it, not the local path. */
it("stages a chosen file on the host and shows it", async () => {
  upload.mockResolvedValue({ uploadId: "upload_7", name: "report.txt", contentHash: "h" });
  const view = await mount();

  await act(async () => view.button("Attach")!.click());
  await settle();

  expect(openDialog).toHaveBeenCalledWith(expect.objectContaining({ multiple: false }));
  expect(upload).toHaveBeenCalledWith({ desktopId: "desktop_a", path: "/local/notes.txt" });
  expect(view.text()).toContain("report.txt");
  await view.unmount();
});

/** Cancelling the file picker must not reach the host at all. */
it("uploads nothing when the picker is cancelled", async () => {
  openDialog.mockResolvedValue(null);
  const view = await mount();

  await act(async () => view.button("Attach")!.click());
  await settle();

  expect(upload).not.toHaveBeenCalled();
  await view.unmount();
});

it("reports a failed upload and stages nothing", async () => {
  upload.mockRejectedValue(new Error("remote_upload_hash_mismatch:notes.txt"));
  const view = await mount();

  await act(async () => view.button("Attach")!.click());
  await settle();

  expect(view.text()).toContain("remote_upload_hash_mismatch");
  await view.unmount();
});

/**
 * The staged files travel as *references*, in the prompt's own field: the bytes
 * are already on the host, and re-sending them would be a second copy that could
 * disagree with the first.
 */
it("sends the staged files as attachment references", async () => {
  upload.mockResolvedValue({ uploadId: "upload_7", name: "report.txt", contentHash: "h" });
  const view = await mount();
  await act(async () => view.button("Attach")!.click());
  await settle();

  await view.type("please read this");
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(prompt).toHaveBeenCalledWith("desktop_a", "sess_1", "please read this", ["upload_7"], null, { modelId: null, thinkingLevel: null }, expect.any(String));
  // And the chips are gone: they now belong to the message, not the composer.
  expect(view.text()).not.toContain("report.txt");
  await view.unmount();
});

/** A file on its own is a message: the user should not have to write a prompt. */
it("sends an attachment with no words", async () => {
  upload.mockResolvedValue({ uploadId: "upload_7", name: "report.txt", contentHash: "h" });
  const view = await mount();
  await act(async () => view.button("Attach")!.click());
  await settle();

  expect(view.button("Send")!.hasAttribute("disabled")).toBe(false);
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(prompt).toHaveBeenCalledWith("desktop_a", "sess_1", "", ["upload_7"], null, { modelId: null, thinkingLevel: null }, expect.any(String));
  await view.unmount();
});

/** A file removed before sending must not be attached. */
it("drops a removed attachment from the prompt", async () => {
  upload.mockResolvedValue({ uploadId: "upload_7", name: "report.txt", contentHash: "h" });
  const view = await mount();
  await act(async () => view.button("Attach")!.click());
  await settle();

  await act(async () => {
    view.container.querySelector<HTMLButtonElement>("button[aria-label='Remove report.txt']")!.click();
  });
  await view.type("no file after all");
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(prompt).toHaveBeenCalledWith("desktop_a", "sess_1", "no file after all", [], null, { modelId: null, thinkingLevel: null }, expect.any(String));
  await view.unmount();
});

/**
 * A prompt that failed keeps the staged file: the bytes are already on the host,
 * so re-staging them would be wasted work, and the user's intent is preserved.
 */
it("keeps the staged file when the prompt fails", async () => {
  upload.mockResolvedValue({ uploadId: "upload_7", name: "report.txt", contentHash: "h" });
  prompt.mockRejectedValue(new Error("agent_unavailable"));
  const view = await mount();
  await act(async () => view.button("Attach")!.click());
  await settle();

  await view.type("hello");
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(view.text()).toContain("agent_unavailable");
  expect(view.text()).toContain("report.txt");
  await view.unmount();
});

/**
 * While a file is uploading there is nothing to send yet, and the control says
 * so rather than swallowing the click.
 */
it("holds the send back while a file is uploading", async () => {
  let release: ((value: { uploadId: string; name: string; contentHash: string }) => void) | null = null;
  upload.mockImplementation(() => new Promise((resolve) => {
    release = resolve;
  }));
  const view = await mount();

  await act(async () => view.button("Attach")!.click());
  expect(view.button("Attach")!.disabled).toBe(true);

  await act(async () => {
    release?.({ uploadId: "upload_7", name: "report.txt", contentHash: "h" });
  });
  await settle();
  expect(view.text()).toContain("report.txt");
  await view.unmount();
});

/**
 * A file pasted into the box goes to the *host*: the machine that will read it
 * is the machine that needs the bytes. Without this the user's only way to hand
 * a file over is the attach button, which is not how anyone moves a file on a
 * desktop.
 */
it("stages a pasted file on the host, not in the draft", async () => {
  nativePaths.mockResolvedValue(["/Users/me/Desktop/report.txt"]);
  upload.mockResolvedValue({ contentHash: "h", name: "report.txt", uploadId: "upload_9" });
  const view = await mount();

  // What a Finder copy actually looks like in the webview: a `File` with no
  // usable name or type, whose real path has to be recovered off the pasteboard.
  const opaque = new File([new Uint8Array([1])], "", { type: "" });
  await act(async () => {
    view.input.dispatchEvent(pasteEvent({ files: [opaque] }));
  });
  await settle();

  // The recovered path is uploaded, not the opaque bytes: the path is the only
  // one that names the file the user actually copied.
  expect(upload).toHaveBeenCalledWith({ desktopId: "desktop_a", path: "/Users/me/Desktop/report.txt" });
  expect(saveFile).not.toHaveBeenCalled();
  expect(view.text()).toContain("report.txt");
  await view.unmount();
});

/**
 * The bytes case: a screenshot has no path, so it is written to a temporary file
 * and that is what is uploaded.
 */
it("uploads a pasted screenshot through a temporary file", async () => {
  nativePaths.mockResolvedValue([]);
  saveImage.mockResolvedValue({ path: "/tmp/pasted-1.png" });
  upload.mockResolvedValue({ contentHash: "h", name: "pasted-1.png", uploadId: "upload_10" });
  const view = await mount();

  const file = new File([new Uint8Array([1, 2, 3])], "pasted.png", { type: "image/png" });
  await act(async () => {
    view.input.dispatchEvent(pasteEvent({ files: [file] }));
  });
  await settle();

  expect(saveImage).toHaveBeenCalledWith({ bytes: [1, 2, 3], extension: "png" });
  expect(upload).toHaveBeenCalledWith({ desktopId: "desktop_a", path: "/tmp/pasted-1.png" });
  await view.unmount();
});

/**
 * A plain text paste belongs in the field. Swallowing it would be worse than the
 * feature it was added for.
 */
it("leaves a text paste to the input", async () => {
  nativePaths.mockResolvedValue([]);
  const view = await mount();

  const event = pasteEvent();
  await act(async () => {
    view.input.dispatchEvent(event);
  });
  await settle();

  expect(upload).not.toHaveBeenCalled();
  expect(event.defaultPrevented).toBe(false);
  await view.unmount();
});

it("prefers editable text when the native clipboard also holds an image", async () => {
  nativeImage.mockResolvedValue({ name: "preview.png", path: "/tmp/preview.png" });
  const view = await mount();

  const event = pasteEvent({ text: "keep this text" });
  await act(async () => {
    view.input.dispatchEvent(event);
  });
  await settle();

  expect(nativeImage).not.toHaveBeenCalled();
  expect(upload).not.toHaveBeenCalled();
  expect(event.defaultPrevented).toBe(false);
  await view.unmount();
});

/**
 * WebKitGTK reports a clipboard image as a paste with an empty `DataTransfer`,
 * so the only payload the webview never sees is read from the native pasteboard
 * and uploaded from there.
 */
it("stages a clipboard image the webview could not report", async () => {
  nativeImage.mockResolvedValue({ name: "pasted-2.png", path: "/tmp/pasted-2.png" });
  upload.mockResolvedValue({ contentHash: "h", name: "pasted-2.png", uploadId: "upload_20" });
  const view = await mount();

  const event = pasteEvent();
  await act(async () => {
    view.input.dispatchEvent(event);
  });
  await settle();

  expect(nativeImage).toHaveBeenCalledTimes(1);
  // The bytes were already written by the backend, so nothing is copied twice.
  expect(saveImage).not.toHaveBeenCalled();
  expect(upload).toHaveBeenCalledWith({ desktopId: "desktop_a", path: "/tmp/pasted-2.png" });
  expect(view.text()).toContain("pasted-2.png");
  await view.unmount();
});

/** No clipboard image means no payload at all: the field keeps the paste. */
it("leaves an empty paste to the input when the pasteboard holds no image", async () => {
  nativeImage.mockResolvedValue(null);
  const view = await mount();

  const event = pasteEvent();
  await act(async () => {
    view.input.dispatchEvent(event);
  });
  await settle();

  expect(nativeImage).toHaveBeenCalledTimes(1);
  expect(upload).not.toHaveBeenCalled();
  expect(event.defaultPrevented).toBe(false);
  await view.unmount();
});

/**
 * A clipboard carrying a file URI the platform cannot turn back into a path —
 * the case where the user's paste yields nothing to send. It must not swallow the
 * paste: the text they were copying is still theirs to paste.
 */
it("leaves a paste whose file could not be resolved to the field", async () => {
  nativePaths.mockResolvedValue([]);
  const view = await mount();

  const event = pasteEvent({ files: [], uriList: "file:///Users/me/notes.txt" });
  await act(async () => {
    view.input.dispatchEvent(event);
  });
  await settle();

  expect(upload).not.toHaveBeenCalled();
  expect(event.defaultPrevented).toBe(false);
  await view.unmount();
});

/** A copied file with no image type travels as bytes written to a temp file. */
it("writes a copied non-image file to a temporary path before uploading it", async () => {
  nativePaths.mockResolvedValue([]);
  saveFile.mockResolvedValue({ path: "/tmp/copied-report.txt" });
  upload.mockResolvedValue({ contentHash: "h", name: "report.txt", uploadId: "upload_11" });
  const view = await mount();

  const file = new File([new Uint8Array([7, 7])], "report.txt", { type: "text/plain" });
  await act(async () => {
    view.input.dispatchEvent(pasteEvent({ files: [file] }));
  });
  await settle();

  expect(saveFile).toHaveBeenCalledWith({ bytes: [7, 7], name: "report.txt" });
  expect(upload).toHaveBeenCalledWith({ desktopId: "desktop_a", path: "/tmp/copied-report.txt" });
  await view.unmount();
});

/** A file that cannot be read is reported, and nothing half-staged is left. */
it("reports a pasted file it could not read", async () => {
  nativePaths.mockResolvedValue([]);
  saveFile.mockRejectedValue(new Error("no permission"));
  const view = await mount();

  const file = new File([new Uint8Array([1])], "secret.txt", { type: "text/plain" });
  await act(async () => {
    view.input.dispatchEvent(pasteEvent({ files: [file] }));
  });
  await settle();

  expect(view.text()).toContain("secret.txt");
  expect(upload).not.toHaveBeenCalled();
  await view.unmount();
});

/**
 * A copy of more files than can be staged says so, and stages the limit rather
 * than silently dropping the rest — an attachment the user cannot see is one they
 * cannot remove.
 */
it("caps a large paste and says it did", async () => {
  nativePaths.mockResolvedValue(["/tmp/a", "/tmp/b", "/tmp/c", "/tmp/d", "/tmp/e"]);
  upload.mockResolvedValue({ contentHash: "h", name: "f", uploadId: "upload_12" });
  const view = await mount();

  await act(async () => {
    view.input.dispatchEvent(pasteEvent({ files: [new File([], "a")] }));
  });
  await settle();

  expect(upload).toHaveBeenCalledTimes(4);
  expect(view.text()).toContain("At most 4");
  await view.unmount();
});

/** More copied files than the limit: the extra ones are not read at all. */
it("stops reading a copied batch once the limit is reached", async () => {
  nativePaths.mockResolvedValue([]);
  saveFile.mockResolvedValue({ path: "/tmp/copied" });
  upload.mockResolvedValue({ contentHash: "h", name: "f", uploadId: "upload_13" });
  const view = await mount();

  const files = Array.from({ length: 6 }, (_, index) =>
    new File([new Uint8Array([index])], `file-${index}.txt`, { type: "text/plain" }));
  await act(async () => {
    view.input.dispatchEvent(pasteEvent({ files }));
  });
  await settle();

  // Four read and staged; the fifth and sixth are never turned into bytes.
  expect(saveFile).toHaveBeenCalledTimes(4);
  expect(upload).toHaveBeenCalledTimes(4);
  await view.unmount();
});

/** A transfer that fails after the read is reported, not swallowed. */
it("reports a pasted file the host refused", async () => {
  nativePaths.mockResolvedValue(["/tmp/too-big.bin"]);
  upload.mockRejectedValue(new Error("the host refused this file"));
  const view = await mount();

  await act(async () => {
    view.input.dispatchEvent(pasteEvent({ files: [new File([], "x")] }));
  });
  await settle();

  expect(view.text()).toContain("the host refused this file");
  await view.unmount();
});

/** A clipboard carrying a file URI but no `File` is still a file copy. */
function pasteEvent(input: { files?: File[]; text?: string; uriList?: string } = {}): Event {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  const data = {
    files: input.files ?? [],
    getData: (type: string) => {
      if (type === "text/uri-list")
        return input.uriList ?? "";
      if (type === "text/plain")
        return input.text ?? "";
      return "";
    },
    types: input.uriList ? ["text/uri-list"] : [],
  };
  Object.defineProperty(event, "clipboardData", { value: data });
  return event;
}

/** A paste event with no clipboard payload (some platforms fire one) is ignored. */
it("ignores a paste that carries no clipboard data", async () => {
  const view = await mount();

  const event = new Event("paste", { bubbles: true, cancelable: true });
  await act(async () => {
    view.input.dispatchEvent(event);
  });
  await settle();

  expect(upload).not.toHaveBeenCalled();
  expect(event.defaultPrevented).toBe(false);
  await view.unmount();
});

// ── the `/` commands ────────────────────────────────────────────────────────

/**
 * Compacting is a `/` command, not a header button.
 *
 * It is a conversation-level *request* — something you ask for while writing —
 * and a button in the conversation header read as a mode switch on the whole
 * conversation. It is offered only when the host would accept it, because a slash
 * menu is a list of things you can ask for.
 */
it("runs a slash command and takes its word out of the draft", async () => {
  const onCompact = vi.fn();
  const view = await mount({ canCompact: true, onCompact });

  await act(async () => view.type("/comp"));
  const row = [...view.container.querySelectorAll("button")].find(node => node.textContent?.includes("Compact context"));
  expect(row).toBeDefined();
  await act(async () => row!.click());

  expect(onCompact).toHaveBeenCalledTimes(1);
  // The word the menu was opened by is gone; the message is not sent.
  expect(view.input.value).toBe("");
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

/** Enter chooses the highlighted command rather than sending the draft. */
it("chooses the command with Enter while the menu is open", async () => {
  const onCompact = vi.fn();
  const view = await mount({ canCompact: true, onCompact });

  await act(async () => view.type("/comp"));
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
  });

  expect(onCompact).toHaveBeenCalledTimes(1);
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

/** Escape closes the menu by taking its word back out of the draft. */
it("closes the menu on Escape without running anything", async () => {
  const onCompact = vi.fn();
  const view = await mount({ canCompact: true, onCompact });

  await act(async () => view.type("hello /comp"));
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Escape" }));
  });

  expect(onCompact).not.toHaveBeenCalled();
  expect(view.input.value).toBe("hello");
  await view.unmount();
});

/** The arrows move the highlight, and wrap at both ends. */
it("moves the highlight with the arrow keys", async () => {
  const view = await mount({ canCompact: true });
  await act(async () => view.type("/comp"));

  const selected = () => [...view.container.querySelectorAll("[role='option']")].map(node => node.getAttribute("aria-selected"));
  expect(selected()).toEqual(["true"]);

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowDown" }));
  });
  // One command, so the highlight wraps back onto it.
  expect(selected()).toEqual(["true"]);

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowUp" }));
  });
  expect(selected()).toEqual(["true"]);
  await view.unmount();
});

/** No command to offer means no menu, and Enter sends as usual. */
it("sends normally when the host would not accept the command", async () => {
  const onCompact = vi.fn();
  const view = await mount({ canCompact: false, onCompact, peer: { ...peer, features: [] } });

  await act(async () => view.type("/comp"));
  expect([...view.container.querySelectorAll("[role='option']")]).toHaveLength(0);
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
  });
  expect(onCompact).not.toHaveBeenCalled();
  expect(prompt).toHaveBeenCalledWith("desktop_a", "sess_1", "/comp", [], null, { modelId: null, thinkingLevel: null }, expect.any(String));
  await view.unmount();
});

// ── the `#` conversation references ─────────────────────────────────────────

/** The rows of whichever menu is open, in the order the keyboard walks them. */
function menuRows(view: Awaited<ReturnType<typeof mount>>): HTMLElement[] {
  return [...view.container.querySelectorAll<HTMLElement>("[role='option']")];
}

/**
 * `#` offers the conversations on *that* host, and a pick becomes a link.
 *
 * The composer is a textarea, so it cannot hold the local editor's pill: the
 * draft shows the phone's compact token and the send expands it into the link
 * the agent resolves. What is asserted is both halves — the token the reader
 * sees, and the message the host receives.
 */
it("offers that host's conversations after `#` and sends the reference as a link", async () => {
  const view = await mount({ conversations });

  await act(async () => view.type("see #"));
  expect(menuRows(view).map(node => node.textContent)).toEqual([
    "Fix the flaky test",
    `Release notes${conversations[1]!.workspaceName}`,
  ]);

  await act(async () => menuRows(view)[0]!.click());
  // The compact token stays in the draft; the menu answered and closed.
  expect(view.input.value).toBe("see #Fix the flaky test ");
  expect(menuRows(view)).toHaveLength(0);

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
  });
  await settle();

  expect(prompt).toHaveBeenCalledWith(
    "desktop_a",
    "sess_1",
    "see [Fix the flaky test](futureos://session/sess_2)",
    [],
    null,
    { modelId: null, thinkingLevel: null },
    expect.any(String),
  );
  await view.unmount();
});

/** `#` filters on what is typed, and choosing the second row picks that one. */
it("filters the menu and chooses the highlighted conversation with Enter", async () => {
  const view = await mount({ conversations });

  await act(async () => view.type("see #release"));
  expect(menuRows(view)).toHaveLength(1);
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
  });

  expect(view.input.value).toBe("see #Release notes ");
  await view.unmount();
});

/** The arrows move the highlight through the conversations. */
it("walks the conversation menu with the arrow keys", async () => {
  const view = await mount({ conversations });
  await act(async () => view.type("#"));

  const selected = () => menuRows(view).map(node => node.getAttribute("aria-selected"));
  expect(selected()).toEqual(["true", "false"]);

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowDown" }));
  });
  expect(selected()).toEqual(["false", "true"]);

  // Wraps at the end, so the last row's next is the first.
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowDown" }));
  });
  expect(selected()).toEqual(["true", "false"]);
  await view.unmount();
});

/**
 * Pressing a conversation row keeps the caret in the draft.
 *
 * The reference is inserted where the `#` word was typed and the sentence
 * continues from there, so the press must not move focus to the row — a click
 * that did would put the next keystroke into a button that is about to close.
 */
it("keeps the caret in the draft when a conversation row is pressed", async () => {
  const view = await mount({ conversations });
  await act(async () => view.type("#"));

  const mousedown = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
  await act(async () => menuRows(view)[0]!.dispatchEvent(mousedown));

  expect(mousedown.defaultPrevented).toBe(true);
  // The press still chooses: preventing the focus change is not a swallowed click.
  await act(async () => menuRows(view)[0]!.click());
  expect(view.input.value).toBe("#Fix the flaky test ");
  await view.unmount();
});

/**
 * …and upwards, wrapping at the first row.
 *
 * The walk is a ring in both directions: a reader who overshoots the row they
 * wanted presses Up rather than starting over at the top. Only the downward
 * half was walked, so the upward arm — and the modulo that keeps it from
 * landing on `-1` — was never run by a test.
 */
it("walks the conversation menu upwards, wrapping at the first row", async () => {
  const view = await mount({ conversations });
  await act(async () => view.type("#"));

  const selected = () => menuRows(view).map(node => node.getAttribute("aria-selected"));
  expect(selected()).toEqual(["true", "false"]);

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowUp" }));
  });
  // Above the first row is the last one, not a wrap to `-1`.
  expect(selected()).toEqual(["false", "true"]);

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowUp" }));
  });
  expect(selected()).toEqual(["true", "false"]);
  // The draft is untouched by moving the highlight.
  expect(view.input.value).toBe("#");
  await view.unmount();
});

/** A `#` that is not the start of a word is text, never a menu. */
it("leaves a `#` inside a word or a heading alone", async () => {
  const view = await mount({ conversations });

  await act(async () => view.type("issue#12"));
  expect(menuRows(view)).toHaveLength(0);

  await act(async () => view.type("## Plan"));
  expect(menuRows(view)).toHaveLength(0);
  await view.unmount();
});

/** Escape closes the menu without taking away what was typed. */
it("closes the conversation menu on Escape and keeps the word", async () => {
  const view = await mount({ conversations });

  await act(async () => view.type("see #fix"));
  expect(menuRows(view)).toHaveLength(1);
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Escape" }));
  });

  expect(menuRows(view)).toHaveLength(0);
  // The word may be text the user wants — closing is not deleting.
  expect(view.input.value).toBe("see #fix");
  await view.unmount();
});

/** With nowhere to point, `#` opens nothing rather than an empty panel. */
it("opens no menu when there is no other conversation", async () => {
  const view = await mount({ conversations: [] });

  await act(async () => view.type("#"));

  expect(menuRows(view)).toHaveLength(0);
  await view.unmount();
});

/** The conversation being composed in is not a conversation to point at. */
it("does not offer the conversation it belongs to", async () => {
  const view = await mount({ conversations, sessionId: "sess_2" });

  await act(async () => view.type("#"));

  expect(menuRows(view).map(node => node.textContent)).toEqual([
    `Release notes${conversations[1]!.workspaceName}`,
  ]);
  await view.unmount();
});

/**
 * `/` reaches the reference on a host with nothing else to offer.
 *
 * The phone has this row for a different reason (it has no `#` key to speak of);
 * here it is what keeps `/` from opening an empty menu on a host with no
 * commands and no skills installed — the row removes the slash word and types
 * the `#`, which is the same hand-off.
 */
it("offers the conversation reference from the `/` menu and hands over to `#`", async () => {
  const view = await mount({ canCompact: false, conversations, peer: { ...peer, features: [] } });

  await act(async () => view.type("/"));
  const rows = [...view.container.querySelectorAll("button")]
    .filter(node => node.getAttribute("role") === "option");
  expect(rows.map(node => node.textContent).join(" ")).toContain("Reference a conversation");

  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
  });
  await settle();

  // The slash word is gone, the `#` it named is typed, and the conversation
  // menu opened in its place.
  expect(view.input.value).toBe("#");
  expect(menuRows(view)).toHaveLength(2);
  await view.unmount();
});

/** A reference survives a visit: the token and the id it stands for both do. */
it("restores a draft's reference and still expands it", async () => {
  const first = await mount({ conversations });
  await act(async () => first.type("see #"));
  await act(async () => menuRows(first)[0]!.click());
  await first.unmount();

  const second = await mount({ conversations });
  expect(second.input.value).toBe("see #Fix the flaky test ");
  await act(async () => {
    second.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
  });
  await settle();

  expect(prompt).toHaveBeenCalledWith(
    "desktop_a",
    "sess_1",
    "see [Fix the flaky test](futureos://session/sess_2)",
    [],
    null,
    { modelId: null, thinkingLevel: null },
    expect.any(String),
  );
  await second.unmount();
});

// ── the `/` menu's skills ───────────────────────────────────────────────────

const hostSkill = {
  id: "future-peer-review",
  name: "future-peer-review",
  nameZh: "同行评审",
  description: "Review manuscripts and proposals.",
  descriptionZh: "评审稿件与基金申请书",
  version: "1.1.0",
};

/**
 * The host's skills are in the `/` menu, listed by the name the host resolves.
 *
 * This is the half the local composer and the phone both have: a skill is used by
 * naming it, so a user who has to remember the name has no menu at all. Read from
 * the host while the menu is open — the list belongs to that machine, and a skill
 * installed there a minute ago belongs in it now.
 */
it("offers the host's skills, and leaves the chosen one in the draft", async () => {
  listSkills.mockResolvedValue([hostSkill]);
  const view = await mount({ canCompact: true });

  await act(async () => view.type("/peer"));
  await settle();

  expect(listSkills).toHaveBeenCalledWith("desktop_a");
  const row = [...view.container.querySelectorAll<HTMLButtonElement>("[role='option']")]
    .find(node => node.textContent?.includes("/future-peer-review"));
  expect(row).toBeDefined();
  // The displayed description follows this app's language; the name does not,
  // because the host resolves the name.
  expect(row!.textContent).toContain("Review manuscripts and proposals.");

  await act(async () => row!.click());
  // The word the menu was opened by is replaced by the skill, ready for the
  // message that follows it — and nothing is sent.
  expect(view.input.value).toBe("/future-peer-review ");
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

/** Enter chooses the highlighted skill rather than sending the draft. */
it("chooses a skill with Enter while the menu is open", async () => {
  listSkills.mockResolvedValue([hostSkill]);
  const view = await mount({ canCompact: false });

  await act(async () => view.type("/future-peer"));
  await settle();
  await act(async () => {
    view.input.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Enter" }));
  });

  expect(view.input.value).toBe("/future-peer-review ");
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

/**
 * A host that does not announce `skills_v1` is never asked for its skills, and
 * its `/` menu stays what it was: the commands it can accept.
 */
it("does not ask a host that cannot report its skills", async () => {
  const view = await mount({ canCompact: true, peer: { ...peer, features: [] } });

  await act(async () => view.type("/"));
  await settle();

  expect(listSkills).not.toHaveBeenCalled();
  expect(view.container.textContent).toContain("Compact context");
  await view.unmount();
});

/**
 * A host that refuses the read leaves the menu with the commands rather than
 * failing the composer: the user never asked to see a list, so there is nothing
 * to report to them.
 */
it("keeps the menu working when the host will not list its skills", async () => {
  listSkills.mockRejectedValue(new Error("peer_not_connected"));
  const view = await mount({ canCompact: true });

  await act(async () => view.type("/"));
  await settle();

  expect(view.container.textContent).toContain("Compact context");
  expect(view.text()).not.toContain("peer_not_connected");
  await view.unmount();
});

/**
 * The placeholder says what `/` offers, as this app's own two do — and that `#`
 * reaches another conversation.
 *
 * The local composer distinguishes a conversation ("@ to add files, / for tools
 * and skills") from a new one ("/ to use skills"), and a remote conversation is
 * the same distinction: with something to compact the menu holds a command and
 * the skills, and a draft holds only the skills. Both also carry the `#`
 * hand-off, which is the one extra way of pointing at something this side has
 * (the local screen says so in the same words). What it must never do is name
 * the machine — this app's own composers describe the task, and the machine a
 * conversation is on is the rail's business.
 */
it("describes the task, naming the `/` and `#` menus and not the machine", async () => {
  const conversation = await mount({ canCompact: true });
  expect(conversation.input.placeholder)
    .toBe("Describe the task, / for tools and skills, # to reference a conversation");
  expect(conversation.input.placeholder).not.toContain("Studio iMac");
  await conversation.unmount();

  const draft = await mount({ canCompact: false });
  expect(draft.input.placeholder).toBe("Describe the task, / to use skills, # to reference a conversation");
  await draft.unmount();
});

/** A draft started from a workspace heading names it to the host. */
it("names the workspace when the draft belongs in one", async () => {
  const view = await mount({ workspaceId: "ws_9" });
  await act(async () => view.type("hello"));
  await act(async () => view.button("Send")!.click());
  expect(prompt).toHaveBeenCalledWith("desktop_a", "sess_1", "hello", [], "ws_9", { modelId: null, thinkingLevel: null }, expect.any(String));
  await view.unmount();
});

// ── draft persistence and isolation ─────────────────────────────────────────

/**
 * Drafts are scoped to a specific host and conversation, so switching sessions
 * never leaks text between them, and the same session id on two hosts stays
 * separate.
 */
it("isolates drafts per desktop+session and clears them after send", async () => {
  // Session A on desktop_a gets its own draft.
  const a1 = await mount({ desktopId: "desktop_a", sessionId: "sess_a" });
  await a1.type("draft for A");
  await a1.unmount();

  // Session B on the same host starts empty.
  const b = await mount({ desktopId: "desktop_a", sessionId: "sess_b" });
  expect(b.input.value).toBe("");
  await b.unmount();

  // Session A on desktop_a still has its text.
  const a2 = await mount({ desktopId: "desktop_a", sessionId: "sess_a" });
  expect(a2.input.value).toBe("draft for A");

  // The same session id on a different host is isolated.
  const other = await mount({ desktopId: "desktop_b", sessionId: "sess_a" });
  expect(other.input.value).toBe("");
  await other.unmount();

  // Sending clears the draft.
  await act(async () => a2.button("Send")!.click());
  await settle();
  const a3 = await mount({ desktopId: "desktop_a", sessionId: "sess_a" });
  expect(a3.input.value).toBe("");
  await a3.unmount();
});

// ── the caret ───────────────────────────────────────────────────────────────

/**
 * The field takes the caret when it appears, the way this app's own composer
 * does.
 *
 * Regression: "New conversation" on a paired machine put that machine's composer
 * on screen with no caret in it, so the first keystrokes after the click went
 * nowhere — and for a draft the field is the only thing on the screen a prompt
 * can be typed into. The conversation case is the same rule, so both are
 * asserted here: the shell opens a draft and an existing conversation through
 * the same view.
 */
it("takes the caret on mount, for a conversation and for a draft", async () => {
  const conversation = await mount({ sessionId: "sess_1" });
  expect(document.activeElement).toBe(conversation.input);
  await conversation.unmount();

  const draft = await mount({ sessionId: "" });
  expect(document.activeElement).toBe(draft.input);
  await draft.unmount();
});

/**
 * The caret also comes back on request, which is what the device dialog asks for
 * when it closes. A draft the dialog re-opens is already on screen — same
 * desktop, same session — so nothing remounts and the mount-time autofocus above
 * would never run again.
 */
it("takes the caret back when the shell asks for it", async () => {
  const view = await mount({ sessionId: "" });
  view.input.blur();
  expect(document.activeElement).not.toBe(view.input);

  await act(async () => emitFutureEvent("focus-composer", undefined));
  expect(document.activeElement).toBe(view.input);
  await view.unmount();
});

/**
 * A run in flight keeps the screen: the host is answering, and the reader may be
 * doing something else in the meantime, so the caret is not taken from them —
 * and it arrives in the field when the answer ends. The same rule this app's own
 * composer follows with its own `sending`.
 *
 * Re-rendered rather than remounted on purpose: the shell keys this composer by
 * desktop+session, so a run starting and settling changes the prop on a mounted
 * component, and a fix that only ran on mount would pass the test above and
 * still leave the caret outside the field after every answer.
 */
it("waits for a run in flight, then takes the caret when it settles", async () => {
  const view = await mount({ streaming: true });
  expect(document.activeElement).not.toBe(view.input);

  await view.rerender({ streaming: false });
  expect(document.activeElement).toBe(view.input);
  await view.unmount();
});

/**
 * A recoverable failure is not a lost message: the prompt goes to the durable
 * outbox, and the composer says so.
 *
 * "Recoverable" is the runtime's own verdict (`peer_not_connected`,
 * `transport`, `timeout`, …) and it means the host never saw the command — so
 * the outbox keeps it and recovery re-sends it when the link is back. The user
 * has to be told *which* of the two things happened: a prompt that reached the
 * host and failed is their text to fix, while one that is queued is already on
 * its way. Reporting it as a failure (or silently) invites them to send it
 * twice.
 */
it("queues a prompt whose link was down, and says it is queued", async () => {
  prompt.mockRejectedValue(new Error("peer_not_connected"));
  const view = await mount();
  await view.type("send this when the host is back");
  await act(async () => view.button("Send")!.click());
  await settle();

  // Queued, not failed: the composer says where it is rather than showing the
  // wire's error, and the draft is still in the box so nothing is lost either
  // way (the text can be edited and re-sent, or left for the recovery pass).
  expect(view.text()).toContain("queued");
  expect(view.text()).not.toContain("peer_not_connected");
  expect(view.input.value).toBe("send this when the host is back");
  expect(view.onSent).not.toHaveBeenCalled();
  await view.unmount();
});

it("stays silent about a prompt that is not recoverable", async () => {
  // The other half of the same rule: `agent_unavailable` is the host answering
  // "no", so there is nothing to queue and the reason is what the user needs.
  prompt.mockRejectedValue(new Error("agent_unavailable"));
  const view = await mount();
  await view.type("this one the host refused");
  await act(async () => view.button("Send")!.click());
  await settle();

  expect(view.text()).toContain("agent_unavailable");
  expect(view.text()).not.toContain("Queued");
  await view.unmount();
});

/**
 * The outbox's recovery pass belongs to a *connected* host.
 *
 * It exists to re-deliver what a dropped link swallowed, so asking a host that is
 * not connected (or was stopped by the user) would open a connection as a side
 * effect of drawing a composer — exactly what the peer list refuses to do with
 * its background poll.
 */
it("does not run the outbox recovery against a host that is not connected", async () => {
  const view = await mount({ peer: { ...peer, connected: false } });
  await settle();
  // The composer still draws: it is a usable draft box, not a dead one.
  expect(view.input).not.toBeNull();
  await view.unmount();
});

/**
 * And a recovery already in flight when the composer is gone is abandoned.
 *
 * `recoverRemoteOutbox` is awaited, so it settles after an unmount whenever the
 * conversation closes while the host is answering. The window is one microtask
 * wide, so this test drives the render and the unmount *without* a flush in
 * between: the usual `mount()` helper awaits a flush, by which time the recovery
 * has already landed and the abandoned branch cannot be reached at all.
 */
it("abandons a recovery that settles after unmount", async () => {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  // Sync `act`: effects run (and start the recovery), no microtasks are drained.
  act(() => {
    root.render(
      <RemoteComposer
        canCompact={false}
        desktopId="desktop_a"
        onCreated={vi.fn()}
        onSent={vi.fn()}
        peer={peer}
        sessionId="sess_1"
        workspaceId={null}
      />,
    );
  });
  act(() => root.unmount());
  container.remove();

  // The recovery settles here, with the composer gone.
  await settle();

  // Nothing was queued or reported: the abandoned continuation returned before
  // touching state, and the outbox is exactly as the recovery found it (a state
  // update after unmount is the branch these guards exist to avoid).
  expect(getRemoteOutbox("desktop_a", "sess_1").prompt).toBeNull();
});

/**
 * A machine another paired device holds.
 *
 * The host refuses this client's business commands with `superseded` for as long
 * as someone else drives it, so every write this composer offers — the prompt,
 * the staged file, the `/compact` request — is closed here rather than sent and
 * refused afterwards. The reason travels with the closed controls; the sentence
 * that explains the machine is the notice the conversation frame puts above this
 * composer.
 */
const heldPeer: RemotePeer = { ...peer, control: "standby", holder: { name: "Hui's phone" } };

it("closes send while another device holds the machine, and says why", async () => {
  const view = await mount({ peer: heldPeer });
  await view.type("hello host");
  const send = view.button("Send")!;
  expect(send.disabled).toBe(true);
  expect(send.title).toContain("sending is closed");

  // Enter reaches the same function as the button, so the guard has to hold
  // there too: a keypress that produced a command the host refuses would be the
  // same error in a different shape.
  await view.press("Enter");
  await settle();
  expect(prompt).not.toHaveBeenCalled();
  await view.unmount();
});

it("reopens send once this computer takes the machine back", async () => {
  const view = await mount({ peer: heldPeer });
  await view.type("hello host");
  expect(view.button("Send")!.disabled).toBe(true);

  // The shell re-reads the machine after a takeover; the peer list then reports
  // this computer driving it again, and the composer is re-rendered (not
  // remounted) with that fact.
  await view.rerender({ peer: { ...peer, control: "active" } });
  const send = view.button("Send")!;
  expect(send.disabled).toBe(false);
  await act(async () => send.click());
  await settle();
  expect(prompt).toHaveBeenCalledTimes(1);
  await view.unmount();
});

it("closes attachment staging while another device holds the machine", async () => {
  const view = await mount({ peer: heldPeer });
  const attach = view.button("Attach")!;
  expect(attach.disabled).toBe(true);
  expect(attach.title).toContain("sending is closed");
  await act(async () => attach.click());
  // Nothing was staged on a host that would have refused the upload.
  expect(upload).not.toHaveBeenCalled();
  await view.unmount();
});

it("leaves compact out of the `/` menu while another device holds the machine", async () => {
  const onCompact = vi.fn();
  const view = await mount({ canCompact: true, conversations, onCompact, peer: heldPeer });
  // A bare `/` opens the whole menu: what the host could be asked for, less the
  // commands it would refuse. Typing `/compact` instead would filter the menu
  // down to nothing and prove only that the word matched no row.
  await view.type("/");
  await settle();
  // The menu is still there — referencing a conversation writes nothing — and
  // the command that would ask the host to compact is not in it.
  expect(view.text()).toContain("Reference a conversation");
  expect(view.text()).not.toContain("Compact context");
  await view.press("Escape");
  await settle();
  expect(onCompact).not.toHaveBeenCalled();
  await view.unmount();
});

describe("a send made behind a running reply", () => {
  /** A menu row, whose label is a title plus a hint inside one button. */
  const menuRow = (view: { container: HTMLElement }, text: string) =>
    [...view.container.querySelectorAll("button")].find(node => node.textContent?.includes(text));
  /** One row as that host reports it (`get_queue`'s `queued`). */
  const hostRow = (patch: Partial<RemoteQueueRow> = {}): RemoteQueueRow => ({
    acceptedAt: "2026-11-03T10:00:00Z",
    position: 1,
    runId: "run_9",
    state: "queued",
    text: "held while it runs",
    ...patch,
  });

  it("hands the message to the host's session instead of holding it here", async () => {
    const view = await mount({ streaming: true });
    await view.type("and then this");
    // Stop is not the only control in the slot: with a draft, the button asks.
    expect(view.button("Stop")).toBeUndefined();
    await act(async () => view.button("Choose what to do with this message")!.click());
    expect(view.text()).toContain("Add to the send queue");
    expect(view.text()).toContain("Interrupt and send");

    await act(async () => menuRow(view, "Add to the send queue")!.click());
    await settle();

    // The point of the change: one prompt, naming the policy that makes the
    // *session* hold it. Nothing is kept in this window's memory.
    expect(prompt).toHaveBeenCalledTimes(1);
    expect(prompt).toHaveBeenCalledWith(
      "desktop_a",
      "sess_1",
      "and then this",
      [],
      null,
      { modelId: null, thinkingLevel: null },
      expect.any(String),
      "enqueue_coalescing",
    );
    // Queueing is not interrupting: the reply goes on.
    expect(abort).not.toHaveBeenCalled();
    expect(view.onSent).toHaveBeenCalled();
    // Handed over: the field gives it up, and the panel is asked for the host's
    // rows rather than handed a row of this client's own making.
    expect(view.input.value).toBe("");
    expect(refreshQueue).toHaveBeenCalled();
    await view.unmount();
  });

  it("interrupts the reply only after the message was handed over", async () => {
    const view = await mount({ streaming: true });
    await view.type("send this now");
    await act(async () => view.button("Choose what to do with this message")!.click());
    await act(async () => menuRow(view, "Interrupt and send")!.click());
    await settle();

    expect(prompt).toHaveBeenCalledTimes(1);
    expect(prompt.mock.calls[0]![7]).toBe("enqueue_coalescing");
    expect(abort).toHaveBeenCalledWith("desktop_a", "sess_1");
    // Sent first, stopped second: the paragraph is on the host before anything
    // ends the run it was waiting behind.
    expect(prompt.mock.invocationCallOrder[0]!).toBeLessThan(abort.mock.invocationCallOrder[0]!);
    await view.unmount();
  });

  it("draws the rows the host reports and cancels one there", async () => {
    queueRows = [hostRow()];
    const view = await mount({ streaming: true });
    expect(view.container.querySelector("[data-send-queue]")).not.toBeNull();
    // The panel opens as its header line; the row is one press away.
    expect(view.container.querySelectorAll("[data-queue-item]")).toHaveLength(0);
    await openQueue(view);
    expect(view.text()).toContain("held while it runs");
    // A queued row runs by itself, so there is no "start it now" to offer — and
    // the empty-field control says the rows go with the run it stops.
    expect(view.container.querySelector("[data-queue-release]")).toBeNull();
    expect(view.button("Stop and send the queued messages")).toBeDefined();

    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-remove]")!.click());
    await settle();
    // The bin is the host's command, and the panel is re-read rather than edited
    // here: this client holds no copy to edit.
    expect(cancelQueued).toHaveBeenCalledWith("desktop_a", "sess_1", "run_9");
    expect(refreshQueue).toHaveBeenCalled();
    await view.unmount();
  });

  it("edits a waiting message where it waits, without re-sending it", async () => {
    queueRows = [hostRow()];
    const view = await mount({ streaming: true });
    await openQueue(view);
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    const box = view.container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(box, "  fixed text  ");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click());
    await settle();

    // Trimmed, addressed by the row, and NOT a re-send: a re-send would have
    // entered the queue at the back, after messages the reader wrote later.
    expect(editQueued).toHaveBeenCalledWith("desktop_a", "sess_1", "run_9", "fixed text");
    expect(cancelQueued).not.toHaveBeenCalled();
    expect(prompt).not.toHaveBeenCalled();
    expect(refreshQueue).toHaveBeenCalled();
    await view.unmount();
  });

  /**
   * A waiting row that answered a card (design §5.8.2), one machine away.
   *
   * The chip is drawn from the host's own `choice` — not re-parsed out of the
   * sentence — and changing the pick sends the answer **and** the sentence it
   * states in one in-place edit. Both, because the text is what the run actually
   * sends: a new pick beside the old sentence would send the old pick.
   */
  it("changes a waiting answer's pick, and sends the sentence it states", async () => {
    const answer: SendQueueChoiceItem = {
      mode: "single",
      options: [
        { id: "forest", label: "重画森林图" },
        { id: "flow", label: "补一张实验流程图" },
      ],
      selectedIds: ["forest"],
      title: "接下来做哪一件？",
    };
    queueRows = [hostRow({
      choice: answer,
      text: "[接下来做哪一件？ → 重画森林图] 顺便把图注也改成中文",
    })];
    const view = await mount({ streaming: true });
    await openQueue(view);

    const chip = view.container.querySelector<HTMLButtonElement>("[data-queue-choice-action=change]")!;
    // Drawn at all is the point: this field used to be dropped on arrival.
    expect(chip).not.toBeNull();
    expect(chip.getAttribute("aria-label")).toContain("重画森林图");
    await act(async () => chip.click());

    // The menu is portalled out of the row, so it is found from the document.
    const option = [...document.querySelectorAll<HTMLElement>("[role=menuitem], button, li")]
      .find(node => node.textContent === "补一张实验流程图");
    expect(option).toBeDefined();
    await act(async () => option!.click());
    await settle();

    // One command: the new sentence, the whole answer, the same row. Not a
    // cancel and a re-send — that would have put the message at the back of a
    // queue the reader ordered.
    expect(editQueued).toHaveBeenCalledWith(
      "desktop_a",
      "sess_1",
      "run_9",
      "[接下来做哪一件？ → 补一张实验流程图] 顺便把图注也改成中文",
      { ...answer, selectedIds: ["flow"] },
    );
    expect(cancelQueued).not.toHaveBeenCalled();
    // The panel is re-read from the host: this window holds no copy to edit.
    expect(refreshQueue).toHaveBeenCalled();
    await view.unmount();
  });

  it("treats a row edited down to nothing as a removal", async () => {
    queueRows = [hostRow()];
    const view = await mount({ streaming: true });
    await openQueue(view);
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    const box = view.container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(box, "   ");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click());
    await settle();
    expect(cancelQueued).toHaveBeenCalledWith("desktop_a", "sess_1", "run_9");
    // An empty message is not a message: nothing is re-sent.
    expect(prompt).not.toHaveBeenCalled();
    await view.unmount();
  });

  /**
   * A host too old for the in-place edit still gets the correction.
   *
   * It answers "Unsupported command", and the only edit that version knows is a
   * removal and a re-send — which does put the corrected message at the back, so
   * it is the fallback for an older machine, never the rule. The row's files
   * travel with that re-send: the host's path is only readable there, so the bytes
   * come down before the row is cancelled and go back up as the upload the new
   * prompt names.
   */
  it("falls back to a re-send on a host that cannot edit in place, keeping its files", async () => {
    queueRows = [hostRow({
      attachments: [{ kind: "image", name: "shot.png", path: "/Users/x/shot.png", size: 4096 }],
      text: "look at this",
    })];
    editQueued.mockRejectedValueOnce(new Error("Unsupported command: edit_queued_run"));
    upload.mockResolvedValue({ uploadId: "upload_kept", name: "shot.png", contentHash: "hash" });
    const view = await mount({ streaming: true });
    await openQueue(view);
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    const box = view.container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(box, "look at this instead");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click());
    await settle();

    // Fetched first, then staged back: the host's path is not something this
    // machine can attach.
    expect(previewRemote).toHaveBeenCalledWith({
      desktopId: "desktop_a",
      name: "shot.png",
      path: "/Users/x/shot.png",
      sessionId: "sess_1",
    });
    expect(upload).toHaveBeenCalledWith({ desktopId: "desktop_a", name: "shot.png", path: "/cache/shot.png" });
    // The cancel happens after the files are here, not before.
    expect(previewRemote.mock.invocationCallOrder[0]!)
      .toBeLessThan(cancelQueued.mock.invocationCallOrder[0]!);
    expect(cancelQueued).toHaveBeenCalledWith("desktop_a", "sess_1", "run_9");
    expect(prompt.mock.calls[0]![2]).toBe("look at this instead");
    expect(prompt.mock.calls[0]![3]).toEqual(["upload_kept"]);
    await view.unmount();
  });

  it("leaves the row alone when its files could not be fetched for an edit", async () => {
    queueRows = [hostRow({
      attachments: [{ kind: "image", name: "shot.png", path: "/Users/x/shot.png", size: 4096 }],
      text: "look at this",
    })];
    editQueued.mockRejectedValueOnce(new Error("Unsupported command: edit_queued_run"));
    previewRemote.mockRejectedValue(new Error("peer_not_connected"));
    const view = await mount({ streaming: true });
    await openQueue(view);
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    const box = view.container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(box, "still look at this");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click());
    await settle();

    // Nothing left the queue: an edit that cannot carry the photos does not get
    // to silently become "remove the photos".
    expect(cancelQueued).not.toHaveBeenCalled();
    expect(prompt).not.toHaveBeenCalled();
    expect(view.text()).toContain("peer_not_connected");
    await view.unmount();
  });

  /**
   * The files of a waiting message, named before the run takes them.
   *
   * The host's path belongs to the host, so a click fetches the bytes into this
   * app's preview cache and shows them the way a transcript chip would.
   */
  it("shows the files a waiting message carries", async () => {
    queueRows = [hostRow({
      attachments: [{ kind: "file", name: "notes.md", path: "/Users/x/notes.md", size: 12 }],
    })];
    const view = await mount({ streaming: true });
    try {
      await openQueue(view);
      const chip = view.container.querySelector<HTMLButtonElement>("[data-queue-attachment]")!;
      expect(chip.textContent).toContain("notes.md");
      await act(async () => chip.click());
      await settle();
      expect(previewRemote).toHaveBeenCalledWith({
        desktopId: "desktop_a",
        name: "notes.md",
        path: "/Users/x/notes.md",
        sessionId: "sess_1",
      });
      // Markdown has a reader in the overlay, so the fetched copy is what the
      // overlay is pointed at (the overlay's own rendering is `filepreview`'s
      // subject; here what matters is where the bytes came from).
      expect(previewRemote.mock.calls[0]![0].path).toBe("/Users/x/notes.md");
    }
    finally {
      await view.unmount();
    }
  });

  it("starts a parked row now, on the host that parked it", async () => {
    queueRows = [hostRow({ state: "stale:stale", text: "waited too long" })];
    const view = await mount({ streaming: true });
    await openQueue(view);
    const release = view.container.querySelector<HTMLButtonElement>("[data-queue-release]");
    expect(release).not.toBeNull();
    await act(async () => release!.click());
    await settle();
    // Parked is the host's decision, and only a person undoes it: the row starts
    // at the next turn boundary, not here.
    expect(releaseQueued).toHaveBeenCalledWith("desktop_a", "sess_1", "run_9");
    await view.unmount();
  });

  /**
   * A row can leave the host's queue without this window asking — folded into the
   * turn ahead, taken back on the phone, lost with a deleted conversation. Without
   * its terminal ack the row just disappears, and the reader believes the message
   * went out.
   */
  it("says why a row left the queue, even when the panel is empty again", async () => {
    queueRows = [];
    queueNotice = { count: 1, reason: "merged" };
    const view = await mount({ streaming: true });
    try {
      const notice = view.container.querySelector("[data-queue-notice]");
      expect(notice).not.toBeNull();
      expect(notice!.textContent).toContain("folded into the turn");
      // The rows are gone; the sentence is the only thing left to read.
      expect(view.container.querySelector("[data-send-queue]")).toBeNull();
    }
    finally {
      await view.unmount();
    }
  });

  it("names the count when a burst left the queue together", async () => {
    queueNotice = { count: 3, reason: "session_deleted" };
    const view = await mount({ streaming: true });
    try {
      const notice = view.container.querySelector("[data-queue-notice]")!.textContent;
      expect(notice).toContain("went with the conversation");
      expect(notice).toContain("3 messages left the queue");
    }
    finally {
      await view.unmount();
    }
  });

  /**
   * The bin is this window's own act. Its ack would otherwise come back as
   * "a waiting message was taken out of the queue" right after the reader took it
   * out, which reads as a fault rather than as confirmation.
   */
  it("does not treat its own removal as news", async () => {
    queueRows = [hostRow()];
    const view = await mount({ streaming: true });
    await openQueue(view);
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-remove]")!.click());
    await settle();
    expect(forgetQueued).toHaveBeenCalledWith("run_9");
    await view.unmount();
  });

  /**
   * The host's queue reports a message's text, never the files it was sent with,
   * so the panel says that where an edit would drop them instead of printing a
   * count it would have had to invent.
   */
  it("does not claim a file count the host never reported, and warns on edit", async () => {
    queueRows = [hostRow()];
    const view = await mount({ streaming: true });
    try {
      expect(view.container.querySelector("[data-send-queue]")!.textContent).not.toContain("Attachments:");
      await openQueue(view);
      await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
      expect(view.container.querySelector("[data-send-queue]")!.textContent)
        .toContain("Saving sends the new text only");
    }
    finally {
      await view.unmount();
    }
  });

  /**
   * The row is gone on the host once the cancel lands. A refusal of the re-send
   * must not take the reader's corrected words with it. (The re-send is the
   * fallback for a host too old to edit in place, so that host answers
   * "Unsupported command" first.)
   */
  it("keeps the corrected text when the host refuses the re-send", async () => {
    queueRows = [hostRow()];
    editQueued.mockRejectedValueOnce(new Error("Unsupported command: edit_queued_run"));
    prompt.mockRejectedValue(new Error("prompt_too_large"));
    const view = await mount({ streaming: true });
    try {
      await openQueue(view);
      await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
      const box = view.container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
      await act(async () => {
        const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
        setter.call(box, "fixed text");
        box.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click());
      await settle();

      expect(cancelQueued).toHaveBeenCalledWith("desktop_a", "sess_1", "run_9");
      expect(view.text()).toContain("prompt_too_large");
      expect(view.input.value).toBe("fixed text");
    }
    finally {
      await view.unmount();
    }
  });

  it("keeps the draft, the reply and the error when the host refuses", async () => {
    prompt.mockRejectedValue(new Error("prompt_too_large"));
    const view = await mount({ streaming: true });
    await view.type("too big");
    await act(async () => view.button("Choose what to do with this message")!.click());
    await act(async () => menuRow(view, "Interrupt and send")!.click());
    await settle();

    // The reader is told, and nothing is retried behind their back.
    expect(view.text()).toContain("prompt_too_large");
    expect(view.input.value).toBe("too big");
    // And the reply they were waiting for is not ended for a message that never
    // left.
    expect(abort).not.toHaveBeenCalled();
    await view.rerender({ streaming: true });
    await settle();
    expect(prompt).toHaveBeenCalledTimes(1);
    await view.unmount();
  });
});

/**
 * A shelved conversation is read-only on its host, so the composer is closed
 * here rather than on the wire: the field takes no text, the send control is
 * disabled, and the reason is stated where the box is.
 */
describe("an archived conversation", () => {
  it("is read-only and says why", async () => {
    const view = await mount({ archived: true });

    expect(view.input.readOnly).toBe(true);
    expect(view.text()).toContain("This conversation is archived. Unarchive it to keep working in it.");
    expect(view.button("Send")?.disabled).toBe(true);

    await view.press("Enter");
    await settle();
    expect(prompt).not.toHaveBeenCalled();
    await view.unmount();
  });
});

/**
 * The answer to a reply's `futureos-choice` card, on the surface that has no room
 * for it inside the field.
 *
 * A remote composer is a plain `textarea`: it cannot hold an atomic pill the way
 * the local editor does, and nothing in the field proves an answer exists. So the
 * answer lives beside the field, and **every test that decides whether there is
 * anything to send has to count it** — otherwise the chip is drawn while Send
 * stays grey, which is exactly the defect v1 shipped (design §5.2.1, §5.4).
 */
describe("a choice card's answer", () => {
  const question = {
    mode: "single" as const,
    options: [
      { id: "forest", label: "重画森林图" },
      { id: "flow", label: "补一张流程图" },
    ],
    title: "接下来做哪一件事？",
  };

  it("is sendable with nothing typed, and goes out ahead of the words", async () => {
    const onChoiceChange = vi.fn<(answer: ChoiceAnswer | null) => void>();
    const handle: { current: RemoteComposerHandle | null } = { current: null };
    const view = await mount({ onChoiceChange, ref: handle });

    // Nothing picked yet: requirement (a), the button must stay grey.
    expect(view.button("Send")?.disabled).toBe(true);

    await act(async () => handle.current!.selectChoice("forest", question));
    await settle();

    // Requirement (d): an answer alone is a message.
    expect(view.button("Send")?.disabled).toBe(false);
    expect(onChoiceChange).toHaveBeenLastCalledWith(
      expect.objectContaining({ selectedIds: ["forest"], title: question.title }),
    );

    await act(async () => view.button("Send")!.click());
    await settle();

    expect(prompt).toHaveBeenCalledWith(
      "desktop_a",
      "sess_1",
      "[接下来做哪一件事？ → 重画森林图]",
      [],
      null,
      { modelId: null, thinkingLevel: null },
      expect.any(String),
    );
    // Sent with the words above, so it leaves the draft: a chip that outlived its
    // message would make the next send repeat the answer.
    expect(view.container.querySelector("[data-choice-chip]")).toBeNull();
    expect(onChoiceChange).toHaveBeenLastCalledWith(null);
    await view.unmount();
  });

  it("keeps the typed words, with the answer leading them", async () => {
    const handle: { current: RemoteComposerHandle | null } = { current: null };
    const view = await mount({ ref: handle });

    await act(async () => handle.current!.selectChoice("flow", question));
    await settle();
    await view.type("顺便把图注也改成中文");
    await act(async () => view.button("Send")!.click());
    await settle();

    // Requirement (c): the answer and the words travel together, answer first,
    // matching the local editor's document order so both surfaces send the same
    // bytes.
    expect(prompt).toHaveBeenCalledWith(
      "desktop_a",
      "sess_1",
      "[接下来做哪一件事？ → 补一张流程图] 顺便把图注也改成中文",
      [],
      null,
      { modelId: null, thinkingLevel: null },
      expect.any(String),
    );
    await view.unmount();
  });

  it("draws no chip, and offers nothing to send, when the last ticked row is unticked", async () => {
    // The chip answers *what was picked* (§5.7). A multi-choice answer whose rows
    // are all unticked answers nothing, so the chip goes rather than shrinking to
    // the card's question — and Send must go grey with it, or the row would send
    // `[question → ]`.
    const multi = {
      mode: "multi" as const,
      options: question.options,
      title: question.title,
    };
    const onChoiceChange = vi.fn<(answer: ChoiceAnswer | null) => void>();
    const handle: { current: RemoteComposerHandle | null } = { current: null };
    const view = await mount({ onChoiceChange, ref: handle });

    await act(async () => handle.current!.selectChoice("forest", multi));
    await settle();
    await act(async () => handle.current!.selectChoice("flow", multi));
    await settle();
    // Two ticks, in pick order: the format multi already had.
    expect(view.container.querySelector("[data-choice-chip]")!.textContent).toContain("重画森林图、补一张流程图");

    await act(async () => handle.current!.selectChoice("forest", multi));
    await settle();
    await act(async () => handle.current!.selectChoice("flow", multi));
    await settle();

    expect(view.container.querySelector("[data-choice-chip]")).toBeNull();
    expect(view.container.querySelector("[data-choice-row]")).toBeNull();
    expect(onChoiceChange).toHaveBeenLastCalledWith(null);
    expect(view.button("Send")?.disabled).toBe(true);
    await view.unmount();
  });

  it("can be changed or dropped from the chip, without touching the words", async () => {
    const onChoiceChange = vi.fn<(answer: ChoiceAnswer | null) => void>();
    const handle: { current: RemoteComposerHandle | null } = { current: null };
    const view = await mount({ onChoiceChange, ref: handle });

    await act(async () => handle.current!.selectChoice("forest", question));
    await settle();
    await view.type("keep me");
    await settle();

    const change = view.container.querySelector("[data-choice-action=change]")!;
    expect(change.getAttribute("aria-label")).toContain("接下来做哪一件事？");
    await act(async () => (change as HTMLElement).click());
    await settle();

    // The chip's pencil re-offers the card's other rows, and the card is not
    // asked again: the answer already carries its question and every option.
    // `SelectMenu` portals its panel, so the rows are found in the document.
    const rowFor = (label: string) => [...document.querySelectorAll("button")]
      .find(node => node.textContent?.trim() === label);
    expect(rowFor("补一张流程图")).toBeTruthy();
    await act(async () => rowFor("补一张流程图")!.click());
    await settle();

    expect(onChoiceChange).toHaveBeenLastCalledWith(
      expect.objectContaining({ selectedIds: ["flow"] }),
    );
    // Requirement (b): changing the answer never disturbs the typed words.
    expect(view.input.value).toBe("keep me");

    const remove = view.container.querySelector("[data-choice-action=remove]")!;
    await act(async () => (remove as HTMLElement).click());
    await settle();

    // Dropping the answer keeps the words: they were the reader's, and the chip
    // was never part of them.
    expect(view.input.value).toBe("keep me");
    expect(view.container.querySelector("[data-choice-chip]")).toBeNull();
    // With nothing typed *and* no answer, Send goes grey again — requirement (a).
    await view.type("");
    await settle();
    expect(view.button("Send")?.disabled).toBe(true);
    await view.unmount();
  });
});

/**
 * What a host's refusal leaves behind, and what a draft refuses to do.
 *
 * Every control this composer draws over a *host's* queue writes to that host,
 * so each of them has a failure arm: the write comes back refused and the reader
 * has to be told, while the row, the draft and the reply stay exactly as they
 * were. The same is true of the two guards on a draft that cannot be sent.
 */
describe("a host that refuses", () => {
  const queuedRow = (patch: Partial<RemoteQueueRow> = {}): RemoteQueueRow => ({
    acceptedAt: "2026-11-03T10:00:00Z",
    position: 1,
    runId: "run_9",
    state: "queued",
    text: "held while it runs",
    ...patch,
  });

  it("says why a waiting message could not be taken back, and keeps the row", async () => {
    queueRows = [queuedRow()];
    cancelQueued.mockRejectedValue(new Error("session_finished"));
    const view = await mount({ streaming: true });
    await openQueue(view);

    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-remove]")!.click());
    await settle();

    // The refusal is the news: it is drawn, and the row is NOT forgotten locally —
    // this window does not get to pretend a message it could not cancel is gone.
    expect(view.text()).toContain("session_finished");
    expect(forgetQueued).not.toHaveBeenCalled();
    // The queue is still re-read, because the host may have moved it anyway.
    expect(refreshQueue).toHaveBeenCalled();
    await view.unmount();
  });

  it("says why a parked row could not be started", async () => {
    queueRows = [queuedRow({ state: "stale_parked" })];
    releaseQueued.mockRejectedValue(new Error("run already retired"));
    const view = await mount({ streaming: true });
    await openQueue(view);

    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-release]")!.click());
    await settle();

    expect(releaseQueued).toHaveBeenCalledWith("desktop_a", "sess_1", "run_9");
    expect(view.text()).toContain("run already retired");
    await view.unmount();
  });

  it("says why a waiting answer could not be changed, and leaves the row as it was", async () => {
    const answer: SendQueueChoiceItem = {
      mode: "single",
      options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张实验流程图" }],
      selectedIds: ["forest"],
      title: "接下来做哪一件？",
    };
    queueRows = [queuedRow({ choice: answer, text: "[接下来做哪一件？ → 重画森林图]" })];
    editQueued.mockRejectedValue(new Error("row is no longer queued"));
    const view = await mount({ streaming: true });
    await openQueue(view);

    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-choice-action=change]")!.click());
    const option = [...document.querySelectorAll<HTMLElement>("button")]
      .find(node => node.textContent === "补一张实验流程图")!;
    await act(async () => option.click());
    await settle();

    // One refused command and no follow-up: no cancel, no re-send, nothing that
    // would leave two copies of one message for the reader to tell apart.
    expect(view.text()).toContain("row is no longer queued");
    expect(cancelQueued).not.toHaveBeenCalled();
    expect(prompt).not.toHaveBeenCalled();
    await view.unmount();
  });

  /**
   * A refused in-place edit is reported, and stops there.
   *
   * Only "Unsupported command" may fall back to a re-send, because only that
   * answer says the command does not exist on that host. Any other refusal (a run
   * that took the row, a link that dropped) is the reader's answer, and re-sending
   * through it would enter the corrected message at the back of a queue the reader
   * ordered.
   */
  it("reports a failed edit instead of re-sending the message", async () => {
    queueRows = [queuedRow()];
    editQueued.mockRejectedValue(new Error("edit refused"));
    const view = await mount({ streaming: true });
    await openQueue(view);

    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-edit]")!.click());
    const box = view.container.querySelector<HTMLTextAreaElement>("[data-queue-item] textarea")!;
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
      setter.call(box, "corrected words");
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => view.container.querySelector<HTMLButtonElement>("[data-queue-save]")!.click());
    await settle();

    expect(view.text()).toContain("edit refused");
    expect(cancelQueued).not.toHaveBeenCalled();
    expect(prompt).not.toHaveBeenCalled();
    await view.unmount();
  });
});

/**
 * A waiting message's file, before the run takes it.
 *
 * The path belongs to the host, so the bytes are fetched here first; what the
 * overlay cannot show is handed to this machine's own applications instead of
 * being refused, because "I cannot render this" is not "you cannot look at it".
 */
describe("looking at a waiting message's file", () => {
  it("hands a file the overlay cannot render to this machine", async () => {
    queueRows = [{
      acceptedAt: "2026-11-03T10:00:00Z",
      attachments: [{ kind: "file", name: "archive.bin", path: "/Users/x/archive.bin", size: 12 }],
      position: 1,
      runId: "run_9",
      state: "queued",
      text: "with a file",
    }];
    previewRemote.mockResolvedValue({ name: "archive.bin", path: "/cache/archive.bin" });
    const view = await mount({ streaming: true });
    await openQueue(view);

    await act(async () => view.container.querySelector<HTMLElement>("[data-queue-attachment]")!.click());
    await settle();

    // The fetched copy is what is opened — the host's path does not exist here.
    expect(openLocalPath).toHaveBeenCalledWith("/cache/archive.bin");
    expect(view.text()).not.toContain("archive.bin could not");
    await view.unmount();
  });

  it("says why a file could not be fetched at all", async () => {
    queueRows = [{
      acceptedAt: "2026-11-03T10:00:00Z",
      attachments: [{ kind: "image", name: "shot.png", path: "/Users/x/shot.png", size: 12 }],
      position: 1,
      runId: "run_9",
      state: "queued",
      text: "with a picture",
    }];
    previewRemote.mockRejectedValue(new Error("host unreachable"));
    const view = await mount({ streaming: true });
    await openQueue(view);

    await act(async () => view.container.querySelector<HTMLElement>("[data-queue-attachment]")!.click());
    await settle();

    expect(view.text()).toContain("host unreachable");
    expect(openLocalPath).not.toHaveBeenCalled();
    await view.unmount();
  });
});

/**
 * A `/fusion` draft is checked before it is sent, because the answer depends on
 * the *host*: an older machine has no fusion at all, a configured one may have it
 * switched off, and neither case may cost the reader the words they typed.
 */
describe("a fusion prompt on a host that cannot run one", () => {
  it("refuses on a host that does not declare fusion, keeping the words", async () => {
    const view = await mount();
    await view.type("/fusion compare the two drafts");
    await view.press("Enter");
    await settle();

    expect(prompt).not.toHaveBeenCalled();
    expect(view.text()).toContain("Fusion is unavailable on this host");
    expect(view.input.value).toBe("/fusion compare the two drafts");
    await view.unmount();
  });

  it("refuses on a host whose fusion is switched off", async () => {
    const view = await mount({
      peer: { ...peer, features: ["skills_v1", "fusion_v1", "fusion_settings_v1"] },
    });
    await settle();
    await view.type("/fusion compare the two drafts");
    await view.press("Enter");
    await settle();

    expect(prompt).not.toHaveBeenCalled();
    // A different sentence from the one above: this host HAS fusion, so telling
    // the reader it is unavailable there would send them to the wrong machine.
    expect(view.text()).toContain("turned off in settings");
    expect(view.input.value).toBe("/fusion compare the two drafts");
    await view.unmount();
  });

  it("puts the task caret back when the command arrives empty", async () => {
    // A host that HAS fusion: on the others the command is refused above, and
    // this rule is the one that applies once there is nothing left to refuse.
    const view = await mount({ peer: { ...peer, features: ["skills_v1", "fusion_v1"] } });
    // Trailing space: the slash menu closes on it, so Enter reaches the send
    // rather than picking a menu row.
    await view.type("/fusion ");
    await view.press("Enter");
    await settle();

    // Nothing to compare yet: the command stays, with the space its task belongs
    // after, rather than being sent as a prompt that asks for nothing.
    expect(prompt).not.toHaveBeenCalled();
    expect(view.input.value).toBe("/fusion ");
    await view.unmount();
  });
});

/**
 * Two moments where the draft stopped being sendable between the menu opening
 * and the row being pressed.
 *
 * The menu is a decision made about a draft; the draft can change under it (the
 * host's control moves to another device, the reader clears the box). Neither may
 * send what is no longer there.
 */
/**
 * A row of the send-choice menu: its label is a title plus a hint inside one
 * button, so the row is found by the words it carries.
 */
function choiceRow(view: { container: HTMLElement }, label: string): HTMLElement | undefined {
  return [...view.container.querySelectorAll<HTMLElement>("button")]
    .find(node => node.textContent?.includes(label));
}

describe("a hand-off whose draft moved on", () => {
  it("sends nothing when the draft is only an answer to a card", async () => {
    const handle: { current: RemoteComposerHandle | null } = { current: null };
    const view = await mount({ ref: handle, streaming: true });
    // An answer alone is what there is to send: the field itself is empty.
    await act(async () => handle.current!.selectChoice("forest", {
      mode: "single",
      options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
      title: "接下来做哪一件事？",
    }));
    await settle();

    await act(async () => view.button("Choose what to do with this message")!.click());
    await act(async () => choiceRow(view, "Add to the send queue")!.click());
    await settle();

    // There is no paragraph to hand over: the answer is not turned into an empty
    // prompt on the host's session, and it is still the reader's to send.
    expect(prompt).not.toHaveBeenCalled();
    expect(view.container.querySelector("[data-choice-chip]")).not.toBeNull();
    await view.unmount();
  });
});

/**
 * The `/fusion` row of the slash menu.
 *
 * It is the mouse's way into the same command the keyboard can type, and it must
 * therefore produce the same draft: the token, the space, and the task the reader
 * had already worded before the slash word.
 */
it("places the /fusion command with the words already typed as its task", async () => {
  const view = await mount({ peer: { ...peer, features: ["skills_v1", "fusion_v1"] } });
  await act(async () => view.type("compare the two drafts /fu"));
  const row = menuRows(view).find(node => node.textContent?.includes("/fusion"));
  expect(row).toBeDefined();
  await act(async () => row!.click());
  await settle();

  // The sentence keeps its place and becomes the command's task: the slash word
  // was a way to say "/fusion" with the mouse, not a new draft.
  expect(view.input.value).toBe("/fusion compare the two drafts");
  await view.unmount();
});

/**
 * A waiting row's answer menu closes on a press outside it.
 *
 * The menu is a decision about a message that is already on its way; a press
 * anywhere else means "leave the answer as it is". A menu that could only be left
 * by picking something would put a change on the reader's queue they did not ask
 * for.
 */
it("closes a waiting row's answer menu on a press outside it", async () => {
  queueRows = [{
    acceptedAt: "2026-11-03T10:00:00Z",
    choice: {
      mode: "single",
      options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张实验流程图" }],
      selectedIds: ["forest"],
      title: "接下来做哪一件？",
    },
    position: 1,
    runId: "run_9",
    state: "queued",
    text: "[接下来做哪一件？ → 重画森林图]",
  }];
  const view = await mount({ streaming: true });
  await openQueue(view);

  const chip = view.container.querySelector<HTMLButtonElement>("[data-queue-choice-action=change]")!;
  await act(async () => chip.click());
  const rowNamed = (label: string) => [...document.querySelectorAll<HTMLElement>("button")]
    .find(node => node.textContent === label);
  expect(rowNamed("补一张实验流程图")).toBeDefined();

  await act(async () => {
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  });

  expect(rowNamed("补一张实验流程图")).toBeUndefined();
  expect(editQueued).not.toHaveBeenCalled();
  await view.unmount();
});

/**
 * The card's answer is refused on a machine another device drives.
 *
 * `selectChoice` is the transcript card's own entry point (the composer is
 * reached through `ref`, because the card is drawn beside the field, not in it),
 * and it is the same write the chip's pencil makes. A locked host cannot send the
 * message the answer belongs to, so the answer must not be taken there — the card
 * stays read-only rather than filling a field that cannot be sent.
 */
describe("an answer taken on a machine that moved on", () => {
  const card = {
    mode: "single" as const,
    options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
    title: "接下来做哪一件事？",
  };

  it("is not taken while another device holds this session", async () => {
    const onChoiceChange = vi.fn<(answer: ChoiceAnswer | null) => void>();
    const handle: { current: RemoteComposerHandle | null } = { current: null };
    const view = await mount({ onChoiceChange, peer: heldPeer, ref: handle });

    await act(async () => handle.current!.selectChoice("forest", card));
    await settle();

    expect(onChoiceChange).not.toHaveBeenCalledWith(expect.objectContaining({ selectedIds: ["forest"] }));
    expect(view.container.querySelector("[data-choice-chip]")).toBeNull();
    await view.unmount();
  });

  it("is dropped whole when the card is closed without an answer", async () => {
    const onChoiceChange = vi.fn<(answer: ChoiceAnswer | null) => void>();
    const handle: { current: RemoteComposerHandle | null } = { current: null };
    const view = await mount({ onChoiceChange, ref: handle });

    await act(async () => handle.current!.selectChoice("forest", card));
    await settle();
    expect(view.container.querySelector("[data-choice-chip]")).not.toBeNull();

    // Closing the card (§5.9.4) is the same write as unticking its last row: the
    // host is told there is no answer, and nothing is sent for it.
    await act(async () => handle.current!.clearChoice());
    await settle();

    expect(onChoiceChange).toHaveBeenLastCalledWith(null);
    expect(view.container.querySelector("[data-choice-chip]")).toBeNull();
    expect(prompt).not.toHaveBeenCalled();
    await view.unmount();
  });
});

/**
 * The two menus the field itself opens close on a press outside them.
 *
 * Both are decisions about a draft that is already worded — "which answer", and
 * "queue it or interrupt" — so a press anywhere else means "leave it as it is".
 * Neither may leave a panel up over a field the reader has moved on from.
 */
it("closes the answer menu on a press outside it", async () => {
  const handle: { current: RemoteComposerHandle | null } = { current: null };
  const view = await mount({ ref: handle });
  await act(async () => handle.current!.selectChoice("forest", {
    mode: "single",
    options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
    title: "接下来做哪一件事？",
  }));
  await settle();

  const change = view.container.querySelector<HTMLElement>("[data-choice-action=change]")!;
  await act(async () => change.click());
  const rowNamed = (label: string) => [...document.querySelectorAll<HTMLElement>("button")]
    .find(node => node.textContent?.trim() === label);
  expect(rowNamed("补一张流程图")).toBeDefined();

  await act(async () => {
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  });
  await settle();

  // Closed, and the answer untouched: the press said nothing about the choice.
  expect(rowNamed("补一张流程图")).toBeUndefined();
  expect(view.container.querySelector("[data-choice-chip]")?.getAttribute("data-choice-title"))
    .toBe("接下来做哪一件事？");
  await view.unmount();
});

it("closes the queue-or-interrupt menu on a press outside it", async () => {
  const view = await mount({ streaming: true });
  await view.type("held while it runs");
  await act(async () => view.button("Choose what to do with this message")!.click());
  expect(choiceRow(view, "Interrupt and send")).toBeDefined();

  await act(async () => {
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  });
  await settle();

  expect(choiceRow(view, "Interrupt and send")).toBeUndefined();
  // And nothing was decided on the reader's behalf.
  expect(prompt).not.toHaveBeenCalled();
  expect(abort).not.toHaveBeenCalled();
  expect(view.input.value).toBe("held while it runs");
  await view.unmount();
});
