import { createElement, useLayoutEffect } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import {
  useSendMessage,
  QUEUED_SEND_POLICY,
  SEND_FAILURE_DETAIL_LIMIT,
  sendFailureText,
  type SendMessageApi,
} from "../useSendMessage";
import { showToast } from "../utils";
import type { HistoryAttachment, MobileAttachment, TimelineItem } from "../../../remote/types";

jest.mock("../../../remote/RemoteContext", () => ({}));
jest.mock("../../../remote/files", () => ({ mimeFor: jest.fn(() => "image/png") }));
jest.mock("../utils", () => ({ showToast: jest.fn(), deferPresentation: jest.fn() }));
jest.mock("expo-file-system", () => ({
  File: class MockFile {
    uri: string;
    size = 42;
    constructor(uri: string) { this.uri = uri; }
  },
}));

const toast = showToast as jest.Mock;
const t = (key: string) => `t:${key}`;

function remoteFor(overrides: Record<string, unknown> = {}) {
  return {
    cachedAttachment: jest.fn(() => null),
    compacting: false,
    continueRun: jest.fn(async () => {}),
    forkConversation: jest.fn(async () => {}),
    downloadAttachment: jest.fn(async () => ({ uri: "file:///cache/downloaded.bin" })),
    prepareAttachment: jest.fn(async (attachment: HistoryAttachment) => ({
      mimeType: "application/pdf", name: `${attachment.name}.transfer`, path: "/tmp/x", size: 99,
    })),
    selectedSessionId: "session-1",
    sendMessage: jest.fn(async () => {}),
    timeline: { items: [] as TimelineItem[] },
    ...overrides,
  } as unknown as Parameters<typeof useSendMessage>[0]["remote"];
}

let tree: ReactTestRenderer;
let api: SendMessageApi;
function SendHarness({ input }: { input: Parameters<typeof useSendMessage>[0] }) {
  const value = useSendMessage(input);
  useLayoutEffect(() => { api = value; }, [value]);
  return null;
}
function deferred() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<void>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
function mount(options: {
  remote: Parameters<typeof useSendMessage>[0]["remote"];
  message?: string;
  attachments?: MobileAttachment[];
  sessionRefs?: import("../../../remote/types").SessionReferenceMap;
  compactionPending?: boolean;
  streaming?: boolean;
}) {
  const setMessage = jest.fn();
  const setAttachments = jest.fn();
  const setTransferProgress = jest.fn();
  const input = {
    remote: options.remote, t: t as never, message: options.message ?? "", attachments: options.attachments ?? [],
    setMessage, setAttachments, setTransferProgress, sessionRefs: options.sessionRefs ?? {},
    compactionPending: options.compactionPending ?? false,
    streaming: options.streaming ?? false,
  };
  act(() => {
    if (tree) tree.update(createElement(SendHarness, { input }));
    else tree = create(createElement(SendHarness, { input }));
  });
  return { setAttachments, setMessage, setTransferProgress };
}

const attachment: MobileAttachment = {
  kind: "image", localUri: "file:///tmp/a.png", mimeType: "image/png", name: "a.png",
  originalSize: 12, transferSize: 12,
};
const userMessage = (fields: Partial<Extract<TimelineItem, { kind: "message" }>>): TimelineItem => ({
  id: "u", kind: "message", role: "user", text: "question", ...fields,
});
const assistant = (fields: Partial<Extract<TimelineItem, { kind: "message" }>> = {}): TimelineItem => ({
  id: "a", kind: "message", role: "assistant", text: "answer", runId: "run-1", ...fields,
});

beforeEach(() => jest.clearAllMocks());
afterEach(() => {
  if (tree) act(() => tree.unmount());
  tree = undefined as never;
});

describe("sending", () => {
  test("an empty composer sends nothing at all", async () => {
    const remote = remoteFor();
    const { setTransferProgress } = mount({ remote, message: "   " });
    await act(async () => { await api.send(); });
    expect(remote.sendMessage).not.toHaveBeenCalled();
    expect(setTransferProgress).not.toHaveBeenCalled();
  });

  test("a text send clears the composer and reports progress as the transfer advances", async () => {
    let report!: (done: number, total: number) => void;
    const remote = remoteFor({
      sendMessage: jest.fn(async (_text: string, _files: unknown, onProgress: typeof report) => { report = onProgress; }),
    });
    const { setAttachments, setMessage, setTransferProgress } = mount({ remote, message: "  hello  " });
    await act(async () => { await api.send(); });
    expect(remote.sendMessage).toHaveBeenCalledWith("hello", [], expect.any(Function), undefined);
    expect(setMessage).toHaveBeenCalledWith("");
    expect(setAttachments).toHaveBeenCalledWith([]);
    // Nailed to the end, whatever happens next.
    expect(setTransferProgress).toHaveBeenLastCalledWith(null);
    // An attachment-less send has no transfer to size.
    expect(setTransferProgress.mock.calls[0]).toEqual([null]);
    report(3, 12);
    expect(setTransferProgress).toHaveBeenCalledWith(0.25);
  });

  test("a send made while the reply streams is queued by the session, not refused here", async () => {
    const remote = remoteFor();
    mount({ remote, message: "next one", streaming: true });
    await act(async () => { await api.send(); });
    // `enqueue_coalescing`: hold it on the session and run it at the boundary.
    expect(remote.sendMessage).toHaveBeenCalledWith(
      "next one", [], expect.any(Function), { busyPolicy: QUEUED_SEND_POLICY },
    );
  });

  test("a send that names the queueing policy does not depend on this screen's streaming flag", async () => {
    // The flag the phone holds is a projection: after an interrupt the stop's
    // terminal can land before the host settles the run it was for, so a send
    // that derives its policy from the flag goes out with none and is refused
    // `session_busy` — the interrupt happened and the paragraph stayed behind.
    const remote = remoteFor();
    mount({ remote, message: "next one", streaming: false });
    await act(async () => { await api.send(undefined, { busyPolicy: QUEUED_SEND_POLICY }); });
    expect(remote.sendMessage).toHaveBeenCalledWith(
      "next one", [], expect.any(Function), { busyPolicy: QUEUED_SEND_POLICY },
    );
  });

  test("a send reports whether the session took it", async () => {
    const refusal = deferred();
    const remote = remoteFor({ sendMessage: jest.fn(() => refusal.promise) });
    const { setMessage } = mount({ remote, message: "next one", streaming: true });
    let delivered!: boolean | undefined;
    await act(async () => {
      const pending = api.send();
      refusal.reject(new Error("session_busy: still running"));
      delivered = await pending;
    });
    expect(delivered).toBe(false);
    // The refusal put the draft back: the caller must not act on this send.
    expect(setMessage).toHaveBeenCalledWith("next one");
  });

  test("an accepted send reports delivery", async () => {
    const remote = remoteFor();
    mount({ remote, message: "next one", streaming: true });
    let delivered!: boolean | undefined;
    await act(async () => { delivered = await api.send(); });
    expect(delivered).toBe(true);
  });

  test("an idle send carries no busy policy, so a busy session answers with a reason", async () => {
    const remote = remoteFor();
    mount({ remote, message: "hello", streaming: false });
    await act(async () => { await api.send(); });
    expect(remote.sendMessage).toHaveBeenCalledWith("hello", [], expect.any(Function), undefined);
  });

  test("a send with attachments starts the progress bar at zero", async () => {
    const remote = remoteFor();
    const { setTransferProgress } = mount({ remote, message: "hi", attachments: [attachment] });
    await act(async () => { await api.send(); });
    expect(setTransferProgress.mock.calls[0]).toEqual([0]);
    expect(setTransferProgress).toHaveBeenLastCalledWith(null);
  });

  test("a # reference is sent as the session link, while the draft keeps the token", async () => {
    // The composer shows `#title` (a phone TextInput cannot style part of its
    // text the way the desktop pill does), so the id it stands for has to be put
    // back on the way out — otherwise the agent receives a title and no id.
    const remote = remoteFor();
    const refs = { "#Fix the flaky test": { sessionId: "sess-1", title: "Fix the flaky test" } };
    const { setMessage } = mount({ remote, message: "ask #Fix the flaky test", sessionRefs: refs });
    await act(async () => { await api.send(); });
    expect(remote.sendMessage).toHaveBeenCalledWith(
      "ask [Fix the flaky test](futureos://session/sess-1)", [], expect.any(Function), undefined,
    );
    expect(setMessage).toHaveBeenCalledWith("");
  });

  test("a failed send restores the draft's token, not the expanded link", async () => {
    // Restoring the expanded text would put the whole markdown link back in the
    // input — exactly the display this keeps out of the composer.
    const remote = remoteFor({ sendMessage: jest.fn(async () => { throw new Error("disconnected"); }) });
    const refs = { "#Fix the flaky test": { sessionId: "sess-1", title: "Fix the flaky test" } };
    const { setMessage } = mount({ remote, message: "ask #Fix the flaky test", sessionRefs: refs });
    await act(async () => { await api.send(); });
    expect(setMessage).toHaveBeenCalledWith("ask #Fix the flaky test");
    expect(toast).toHaveBeenCalledWith("t:chat.sendFailedWith");
  });

  test("an unknown total leaves the bar indeterminate instead of dividing by zero", async () => {
    let report!: (done: number, total: number) => void;
    const remote = remoteFor({
      sendMessage: jest.fn(async (_text: string, _files: unknown, onProgress: typeof report) => { report = onProgress; }),
    });
    const { setTransferProgress } = mount({ remote, attachments: [attachment] });
    await act(async () => { await api.send(); });
    report(0, 0);
    expect(setTransferProgress).toHaveBeenCalledWith(null);
  });

  test("an override sends the composed skill command, not the stale composer text", async () => {
    const remote = remoteFor();
    mount({ remote, message: "old draft" });
    await act(async () => { await api.send("old draft /future-web"); });
    expect(remote.sendMessage).toHaveBeenCalledWith("old draft /future-web", [], expect.any(Function), undefined);
  });

  test.each([
    ["send_compacting", "t:chat.compacting"],
    ["prompt_too_large", "t:chat.promptTooLarge"],
    // Nothing this build can name: the desktop's own words ride along, so the
    // sentence does not blame a message that was never the problem.
    ["send_disconnected", "t:chat.sendFailedWith"],
    // The desktop answered for itself: a run is still in flight there.
    ["session_busy: this session is still running; wait for it to finish or abort it first.", "t:chat.sessionBusy"],
    // Nothing left this device: the pairing is gone, so the text was never sent.
    ["not_connected", "t:chat.sendOffline"],
    ["pairing_changed", "t:chat.sendOffline"],
    ["send_busy", "t:chat.sendInFlight"],
    // The desktop's own words when a waiting row left the queue before its cancel
    // reached it, and the Agent's code on a host that forwards it.
    [
      "Future Agent did not cancel the queued message: run `run_a` is not queued",
      "t:chat.queue.rowGone",
    ],
    ["run_not_queued: run `run_a` is not queued", "t:chat.queue.rowGone"],
    // A machine that takes no files at all: the sentence says what to do instead.
    ["attachment_unsupported_desktop", "t:chat.attachmentsUnsupported"],
    // A file that never got there fails as a file, not as a message: the upload
    // died on the phone, or the desktop could not claim what it was handed (it
    // had expired, it was still arriving, it had been claimed already).
    ["upload_chunk_failed", "t:chat.attachmentUploadFailed"],
    ["An uploaded attachment expired; upload it again.", "t:chat.attachmentUploadFailed"],
    ["An attachment is still uploading.", "t:chat.attachmentUploadFailed"],
    ["Upload is incomplete (4096 of 5120 bytes).", "t:chat.attachmentUploadFailed"],
    // The bytes themselves: the phone's temp copy is gone, or the desktop could
    // not decode what arrived.
    ["attachment_read_stalled", "t:chat.attachmentUnreadable"],
    ["Undecodable image: bad header", "t:chat.attachmentUnreadable"],
    // The desktop's own quotas, said with the numbers it refuses on. The phone
    // counts the same few, so this is a disagreement about a file, not a send
    // fault.
    [
      "Transfer file exceeds the 10 MiB limit (12000000 bytes).",
      "t:attachment.errors.attachment_file_too_large",
    ],
    ["A message can contain at most 10 images.", "t:attachment.errors.attachment_image_count"],
    // The connection was handed over under the send: nothing was delivered.
    ["client_closed", "t:chat.sendOffline"],
    // The link is up but the paired desktop has not proven it is there, so the
    // client answers every request with this code until its next heartbeat. The
    // outbox still holds the message, so the sentence says "not yet" rather than
    // showing the bare code as a send fault (reported 2026-12-09).
    ["communication_frozen", "t:chat.sendOffline"],
  ])("a failed send reports %s and hands the draft back", async (error, expectedToast) => {
    const remote = remoteFor({ sendMessage: jest.fn(async () => { throw new Error(error); }) });
    const { setAttachments, setMessage, setTransferProgress } = mount({ remote, message: "keep me", attachments: [attachment] });
    await act(async () => { await api.send(); });
    expect(toast).toHaveBeenCalledWith(expectedToast);
    expect(setMessage).toHaveBeenCalledWith("keep me");
    // Nothing vanishes: the attachments stay in the composer for a retry.
    expect(setAttachments).not.toHaveBeenCalled();
    expect(setTransferProgress).toHaveBeenLastCalledWith(null);
  });

  /**
   * Everything this build can name has a sentence of its own. What is left is a
   * refusal only the paired machine knows the reason for, and the old fallback
   * ("message failed to send") pointed at the words — the one part that was
   * fine. A third report of the same toast on the same path could not be
   * diagnosed at all, because the desktop that answered is another machine whose
   * log the phone cannot read: so the unknown remainder says what it was told.
   */
  test("a refusal no sentence covers carries the desktop's own words", () => {
    const failure = sendFailureText(
      new Error("Unable to cancel the queued message: transport error"),
      undefined,
    );
    expect(failure.key).toBe("chat.sendFailedWith");
    expect(failure.params).toEqual({
      detail: "Unable to cancel the queued message: transport error",
    });
  });

  test("the words ride along on one line, cut to a toast's worth", () => {
    const long = `Attachment transfer refused.\n\n${"x".repeat(400)}`;
    const failure = sendFailureText(new Error(long), undefined);
    expect(failure.key).toBe("chat.sendFailedWith");
    const detail = (failure.params as { detail: string }).detail;
    // A toast is one line: newlines and runs of spaces become single spaces.
    expect(detail.startsWith("Attachment transfer refused. x")).toBe(true);
    expect(detail.length).toBe(SEND_FAILURE_DETAIL_LIMIT + 1);
    expect(detail.endsWith("…")).toBe(true);
  });

  test("a failure with no words keeps the plain sentence", () => {
    for (const error of [new Error(""), new Error("   "), "boom", undefined])
      expect(sendFailureText(error, undefined).key).toBe("chat.sendFailed");
  });

  test("a rejection that is not an Error still restores the draft", async () => {
    const remote = remoteFor({ sendMessage: jest.fn(async () => { throw "boom"; }) });
    const { setMessage } = mount({ remote, message: "keep me" });
    await act(async () => { await api.send(); });
    expect(toast).toHaveBeenCalledWith("t:chat.sendFailed");
    expect(setMessage).toHaveBeenCalledWith("keep me");
  });

  test("a send refused because another device holds the desktop says who, not just 'failed'", async () => {
    // The composer's own notice covers the steady state; this is the race where
    // control moved between the presence push and the send. A generic
    // "message failed to send" there leaves the user with no cause at all.
    const remote = remoteFor({
      sendMessage: jest.fn(async () => { throw new Error("superseded"); }),
      presence: { control: "standby", holder: { name: "Lab MacBook Air" } },
    });
    const { setMessage } = mount({ remote, message: "keep me" });
    await act(async () => { await api.send(); });
    expect(toast).toHaveBeenCalledWith("t:chat.standbyCannotSend");
    expect(setMessage).toHaveBeenCalledWith("keep me");
  });

  test("a superseded send with no named holder still says what happened", async () => {
    const remote = remoteFor({
      sendMessage: jest.fn(async () => { throw new Error("superseded"); }),
      presence: { control: "standby", holder: null },
    });
    mount({ remote, message: "keep me" });
    await act(async () => { await api.send(); });
    expect(toast).toHaveBeenCalledWith("t:chat.standbyCannotSendUnknown");
  });

  test("a manual compaction no longer blocks the send", async () => {
    // The Agent accepts a prompt while it compacts and queues it, so the phone
    // hands it over and the draft leaves with it.
    const remote = remoteFor();
    const { setMessage } = mount({ remote, message: "keep me", compactionPending: true });
    await act(async () => { await api.send(); });
    expect(remote.sendMessage).toHaveBeenCalledTimes(1);
    expect(setMessage).toHaveBeenCalledWith("");
  });
});

describe("retrying a failed answer", () => {
  test("a retry re-attaches the local file the user picked", async () => {
    const remote = remoteFor();
    remote.timeline.items = [
      userMessage({
        id: "u1",
        text: "look at this",
        attachments: [{ kind: "image", name: "shot.png", path: "file:///tmp/shot.png" }],
      }),
      assistant({ id: "a1" }),
    ];
    mount({ remote });
    await act(async () => { api.retryMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(remote.prepareAttachment).not.toHaveBeenCalled();
    expect(remote.sendMessage).toHaveBeenCalledWith("look at this", [
      expect.objectContaining({
        localUri: "file:///tmp/shot.png", name: "shot.png", kind: "image", mimeType: "image/png",
      }),
    ], undefined, undefined);
  });

  test("a retry of a desktop-side file asks the desktop for it and reuses its cache", async () => {
    const remote = remoteFor({
      cachedAttachment: jest.fn(() => ({ file: { uri: "file:///cache/kept.pdf" } })),
    });
    remote.timeline.items = [
      userMessage({ id: "u1", text: "here", attachments: [{ kind: "file", name: "doc.pdf", path: "/desktop/doc.pdf" }] }),
      assistant({ id: "a1" }),
    ];
    mount({ remote });
    await act(async () => { api.retryMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(remote.prepareAttachment).toHaveBeenCalledWith(expect.objectContaining({ path: "/desktop/doc.pdf" }));
    expect(remote.downloadAttachment).not.toHaveBeenCalled();
    expect(remote.sendMessage).toHaveBeenCalledWith("here", [
      expect.objectContaining({
        localUri: "file:///cache/kept.pdf", name: "doc.pdf",
        transferName: "doc.pdf.transfer", mimeType: "application/pdf",
        originalSize: 99, transferSize: 99,
      }),
    ], undefined, undefined);
  });

  test("a retry downloads a file the phone has not cached yet", async () => {
    const remote = remoteFor();
    remote.timeline.items = [
      userMessage({ id: "u1", text: "here", attachments: [{ name: "doc.pdf", path: "/desktop/doc.pdf" }] }),
      assistant({ id: "a1" }),
    ];
    mount({ remote });
    await act(async () => { api.retryMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(remote.downloadAttachment).toHaveBeenCalledTimes(1);
    expect(remote.sendMessage).toHaveBeenCalledWith("here", [
      expect.objectContaining({ localUri: "file:///cache/downloaded.bin" }),
    ], undefined, undefined);
  });

  test("a retry that cannot re-attach the file says so instead of failing silently", async () => {
    const remote = remoteFor({
      prepareAttachment: jest.fn(async () => { throw new Error("desktop offline"); }),
    });
    remote.timeline.items = [
      userMessage({ id: "u1", text: "here", attachments: [{ name: "doc.pdf", path: "/desktop/doc.pdf" }] }),
      assistant({ id: "a1" }),
    ];
    mount({ remote });
    await act(async () => { api.retryMessage(assistant({ id: "a1" })); await Promise.resolve(); await Promise.resolve(); });
    // Not one sentence for every refusal: the desktop's word is what the reader
    // can act on, and a retry that could not re-attach its file is not the text's
    // fault.
    expect(toast).toHaveBeenCalledWith("t:chat.sendFailedWith");
    expect(remote.sendMessage).not.toHaveBeenCalled();
  });

  test("a retry walks back to the nearest user message, not the first one", async () => {
    const remote = remoteFor();
    remote.timeline.items = [
      userMessage({ id: "u1", text: "first" }),
      assistant({ id: "a1" }),
      userMessage({ id: "u2", text: "second" }),
      assistant({ id: "a2" }),
    ];
    mount({ remote });
    await act(async () => { api.retryMessage(assistant({ id: "a2" })); await Promise.resolve(); });
    expect(remote.sendMessage).toHaveBeenCalledWith("second", [], undefined, undefined);
  });

  test("a retry while the reply streams is queued by the session, not refused", async () => {
    const remote = remoteFor();
    remote.timeline.items = [userMessage({ id: "u1", text: "again" }), assistant({ id: "a1" })];
    mount({ remote, streaming: true });
    await act(async () => { api.retryMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(remote.sendMessage).toHaveBeenCalledWith(
      "again", [], undefined, { busyPolicy: QUEUED_SEND_POLICY },
    );
  });

  test("a retry with no user message above it does nothing", async () => {
    const remote = remoteFor();
    remote.timeline.items = [assistant({ id: "a1" })];
    mount({ remote });
    await act(async () => { api.retryMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(remote.sendMessage).not.toHaveBeenCalled();
  });

  test.each([
    ["a user message", userMessage({ id: "u1" })],
    ["a notice", { id: "n1", kind: "notice", tone: "warning", text: "careful" } as TimelineItem],
  ])("a retry of %s is ignored", async (_label, item) => {
    const remote = remoteFor();
    remote.timeline.items = [userMessage({ id: "u1" }), item];
    mount({ remote });
    await act(async () => { api.retryMessage(item); await Promise.resolve(); });
    expect(remote.sendMessage).not.toHaveBeenCalled();
  });

  test("a retry while a compaction is pending goes out like any other send", async () => {
    const remote = remoteFor();
    remote.timeline.items = [userMessage({ id: "u1" }), assistant({ id: "a1" })];
    mount({ remote, compactionPending: true });
    await act(async () => { api.retryMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(remote.sendMessage).toHaveBeenCalledTimes(1);
  });
});

describe("forking a settled turn", () => {
  test("a fork points at the preceding user entry's persisted identity, not its text", async () => {
    const remote = remoteFor();
    remote.timeline.items = [
      userMessage({ id: "u1", text: "first", sourceEntryId: "entry-1" }),
      assistant({ id: "a1" }),
      userMessage({ id: "u2", text: "second", sourceEntryId: "entry-2" }),
      assistant({ id: "a2" }),
    ];
    mount({ remote });
    await act(async () => { api.forkMessage(assistant({ id: "a2" })); await Promise.resolve(); });
    expect(remote.forkConversation).toHaveBeenCalledWith("entry-2");
  });

  test("a prompt that was never persisted says so instead of forking the wrong turn", async () => {
    const remote = remoteFor();
    remote.timeline.items = [userMessage({ id: "u1", text: "second" }), assistant({ id: "a1" })];
    mount({ remote });
    await act(async () => { api.forkMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(remote.forkConversation).not.toHaveBeenCalled();
    expect(toast).toHaveBeenCalledWith("t:chat.forkFailed");
  });

  test("a fork the desktop refuses reports the desktop's own reason", async () => {
    const remote = remoteFor({
      forkConversation: jest.fn(async () => { throw new Error("Fork did not return a session."); }),
    });
    remote.timeline.items = [userMessage({ id: "u1", sourceEntryId: "entry-1" }), assistant({ id: "a1" })];
    mount({ remote });
    await act(async () => { api.forkMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(toast).toHaveBeenCalledWith("t:chat.forkFailed");
  });

  test.each([
    ["a user message", userMessage({ id: "u1", sourceEntryId: "entry-1" })],
    ["a notice", { id: "n1", kind: "notice", tone: "warning", text: "careful" } as TimelineItem],
  ])("a fork of %s is ignored", async (_label, item) => {
    const remote = remoteFor();
    remote.timeline.items = [userMessage({ id: "u1", sourceEntryId: "entry-1" }), item];
    mount({ remote });
    await act(async () => { api.forkMessage(item); await Promise.resolve(); });
    expect(remote.forkConversation).not.toHaveBeenCalled();
  });
});

describe("continuing a truncated answer", () => {
  test("a continue resumes the run on the selected session", async () => {
    const remote = remoteFor();
    mount({ remote });
    await act(async () => { api.continueMessage(assistant({ id: "a1", runId: "run-9" })); await Promise.resolve(); });
    expect(remote.continueRun).toHaveBeenCalledWith("session-1", "run-9");
  });

  test("a continue that fails tells the user", async () => {
    const remote = remoteFor({ continueRun: jest.fn(async () => { throw new Error("nope"); }) });
    mount({ remote });
    await act(async () => { api.continueMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(toast).toHaveBeenCalledWith("t:chat.sendFailedWith");
  });

  // The desktop answered "no" instead of dropping the request: the reply is no
  // longer resumable, so the toast must not read as a send/network failure.
  test("a continuation the desktop refuses says why, not \"send failed\"", async () => {
    const remote = remoteFor({
      continueRun: jest.fn(async () => {
        throw new Error("continue_unavailable: Only a run that failed or was interrupted can be continued.");
      }),
    });
    mount({ remote });
    await act(async () => { api.continueMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(toast).toHaveBeenCalledWith("t:chat.continueUnavailable");
  });

  test("an answer with no run to resume is not continued", async () => {
    const remote = remoteFor();
    mount({ remote });
    await act(async () => { api.continueMessage(assistant({ id: "a1", runId: undefined })); await Promise.resolve(); });
    expect(remote.continueRun).not.toHaveBeenCalled();
  });

  test("a continue while a compaction is pending only tells the user why", async () => {
    const remote = remoteFor();
    mount({ remote, compactionPending: true });
    await act(async () => { api.continueMessage(assistant({ id: "a1" })); await Promise.resolve(); });
    expect(toast).toHaveBeenCalledWith("t:chat.compacting");
    expect(remote.continueRun).not.toHaveBeenCalled();
  });
});


describe("send completion ownership", () => {
  test.each(["success", "failure"])("late %s cannot change another conversation's draft", async outcome => {
    const pending = deferred();
    let progress!: (done: number, total: number) => void;
    const remote = remoteFor({ sendMessage: jest.fn((_text, _files, report) => {
      progress = report;
      return pending.promise;
    }) });
    const original = mount({ remote, message: "message for A", attachments: [attachment] });
    let sending!: Promise<boolean>;
    act(() => { sending = api.send(); });
    const next = mount({ remote: remoteFor({ selectedSessionId: "session-2" }), message: "B draft" });
    original.setTransferProgress.mockClear();
    await act(async () => {
      progress(1, 2);
      if (outcome === "success") pending.resolve();
      else pending.reject(new Error("offline"));
      await sending;
    });
    for (const callbacks of [original, next]) {
      expect(callbacks.setMessage).not.toHaveBeenCalled();
      expect(callbacks.setAttachments).not.toHaveBeenCalled();
      expect(callbacks.setTransferProgress).not.toHaveBeenCalled();
    }
    expect(toast).not.toHaveBeenCalled();
  });

  test("acknowledgment keeps newer edits and attachments in the same conversation", async () => {
    const pending = deferred();
    const remote = remoteFor({ sendMessage: jest.fn(() => pending.promise) });
    const original = mount({ remote, message: "submitted", attachments: [attachment] });
    let sending!: Promise<boolean>;
    act(() => { sending = api.send(); });
    const extra = { ...attachment, localUri: "file:///b.png", name: "b.png" };
    mount({ remote, message: "next message", attachments: [attachment, extra] });
    await act(async () => { pending.resolve(); await sending; });
    expect(original.setMessage).not.toHaveBeenCalled();
    expect(original.setAttachments).toHaveBeenCalledWith([extra]);
  });

  test("binding a sent new conversation preserves the operation's navigation epoch", async () => {
    const pending = deferred();
    const captureConversationOperation = () => () => true;
    const remote = remoteFor({ selectedSessionId: "", draft: true, captureConversationOperation,
      sendMessage: jest.fn(() => pending.promise) });
    const original = mount({ remote, message: "new conversation" });
    let sending!: Promise<boolean>;
    act(() => { sending = api.send(); });
    mount({ remote: remoteFor({ selectedSessionId: "acknowledged", draft: false, captureConversationOperation }),
      message: "new conversation" });
    await act(async () => { pending.resolve(); await sending; });
    expect(original.setMessage).toHaveBeenCalledWith("");
  });
});

describe("the desktop's file quotas, said with its own numbers", () => {
  test("each quota sentence maps to the limit it names", () => {
    expect(sendFailureText(new Error("Attachment transfer refused: the total is over 20 MiB"), undefined))
      .toEqual({ key: "attachment.errors.attachment_total_size" });
    expect(sendFailureText(new Error("a message may carry at most 10 attachments"), undefined))
      .toEqual({ key: "attachment.errors.attachment_count" });
  });
});

describe("D6 unknown delivery receipts", () => {
  test("a different conversation cannot check or reuse a previous delivery", async () => {
    const error = Object.assign(new Error("not_connected"), { commandId: "cmd-original" });
    const original = remoteFor({ sendMessage: jest.fn().mockRejectedValue(error) });
    mount({ remote: original, message: "hello", attachments: [attachment] });
    await act(async () => { await api.send(); });
    expect(api.delivery.status).toBe("unknown");
    const check = api.checkDelivery;
    const next = remoteFor({ selectedSessionId: "session-2" });
    mount({ remote: next, message: "hello" });
    await act(async () => { await check(); });
    expect(next.sendMessage).not.toHaveBeenCalled();
    expect(api.delivery.status).toBe("idle");
    await act(async () => { await api.send(); });
    expect(next.sendMessage).toHaveBeenCalledWith("hello", [], expect.any(Function), undefined);
  });

  test("editing the files on an image-only draft does not reuse the first image's receipt", async () => {
    const error = Object.assign(new Error("not_connected"), { commandId: "cmd-first" });
    const sendMessage = jest.fn().mockRejectedValueOnce(error).mockResolvedValueOnce(undefined);
    const remote = remoteFor({ sendMessage });
    mount({ remote, attachments: [attachment] });
    await act(async () => { await api.send(); });
    const replacement = { ...attachment, localUri: "file:///tmp/second.png" };
    mount({ remote, attachments: [replacement] });
    await act(async () => { await api.send(); });
    expect(sendMessage).toHaveBeenLastCalledWith("", [replacement], expect.any(Function), undefined);
  });

  test("a recorded request interrupted by the link is unknown, keeps its command id and offers a check", async () => {
    const error = Object.assign(new Error("not_connected"), { commandId: "cmd-1" });
    const remote = remoteFor({ sendMessage: jest.fn(async () => { throw error; }) });
    const { setMessage } = mount({ remote, message: "keep me" });
    let delivered: boolean | undefined;
    await act(async () => { delivered = await api.send(); });
    expect(delivered).toBe(false);
    expect(toast).not.toHaveBeenCalled();
    expect(setMessage).toHaveBeenCalledWith("keep me");
    expect(api.delivery).toMatchObject({ status: "unknown", commandId: "cmd-1" });
    // Nothing is re-sent until the reader asks to check.
    expect(remote.sendMessage).toHaveBeenCalledTimes(1);
    await act(async () => { await api.checkDelivery?.(); });
    expect(remote.sendMessage).toHaveBeenLastCalledWith(
      "keep me", [], expect.any(Function), { commandId: "cmd-1" },
    );
  });

  test("a status check that finds the accepted prompt clears the unknown state without a false failure", async () => {
    const error = Object.assign(new Error("not_connected"), { commandId: "cmd-2" });
    const sendMessage = jest.fn()
      .mockRejectedValueOnce(error)
      .mockResolvedValueOnce(undefined);
    const remote = remoteFor({ sendMessage });
    const { setMessage } = mount({ remote, message: "hello" });
    await act(async () => { await api.send(); });
    expect(api.delivery).toMatchObject({ status: "unknown", commandId: "cmd-2" });
    setMessage.mockClear();
    await act(async () => { await api.checkDelivery?.(); });
    expect(api.delivery?.status).toBe("delivered");
    expect(toast).not.toHaveBeenCalled();
    expect(setMessage).toHaveBeenCalledWith("");
  });
});
