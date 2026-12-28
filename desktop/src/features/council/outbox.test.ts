// @vitest-environment jsdom
import type { CouncilMutation, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Board, Council } from "./useCouncil";
import { createHash, randomUUID } from "node:crypto";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import { questionFor, questionKey } from "./navigation";
import { Book, storageKey } from "./outbox";
import { useCouncil, useCouncilDraft } from "./useCouncil";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;
const ipc = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: ipc }));

let council: Council;
let root: ReturnType<typeof createRoot>;
let host: CouncilSnapshot;
const key = JSON.stringify(["composer", "", "", "", null, null, null]);
const change: CouncilMutation = { op: "submit", text: "original", intent: "delegate", phase: "implement", accept: "" };
const initial = { text: "", accept: "", model: "", phase: "implement", intent: "delegate", refs: [] };
let edit: (draft: typeof initial) => void;
let draft: typeof initial;
function Editor({ board }: { board: Board }) {
  [draft, edit] = useCouncilDraft(board, key, initial);
  return null;
}
function Harness({ identity = "alpha", signedIn = true }) {
  council = useCouncil(signedIn, identity, [], true);
  return council.snapshot ? createElement(Editor, { board: council as Board }) : null;
}
async function render(identity = "alpha", signedIn = true) {
  await act(async () => root.render(createElement(Harness, { identity, signedIn })));
}
async function restart() {
  act(() => root.unmount());
  root = createRoot(document.createElement("div"));
  await render();
}
const requests = () => ipc.mock.calls.map(([, args]) => args.input as CouncilRequest);
const writes = () => requests().filter(input => "requestId" in input);
const update = (accept = "") => act(() => edit({ ...initial, text: change.text, accept }));
async function submit() {
  await act(async () => {
    await council.mutate(change, key);
  });
}
beforeEach(() => {
  vi.stubGlobal("crypto", { randomUUID, subtle: { digest: async (name: string, bytes: Uint8Array) => createHash(name).update(bytes).digest() } });
  localStorage.clear();
  root = createRoot(document.createElement("div"));
  host = exampleCouncil("local", true);
  ipc.mockReset().mockImplementation(async (_, { input }: { input: CouncilRequest }) => {
    if ("requestId" in input)
      throw new Error("transport lost");
    return structuredClone(host);
  });
});
afterEach(() => {
  act(() => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it("keeps launch and read preferences local to the verified controller and host scope", async () => {
  host.briefKeys = ["opaque"];
  await render("alpha", false);
  expect(council.newBriefs).toBe(false);
  act(() => council.setHome(true));
  await render();
  expect(council.home).toBe(false);
  expect(council.newBriefs).toBe(true);
  act(() => {
    council.book!.markSeen(host.briefKeys!);
    council.setHome(true);
  });
  expect(council.startup).toBe(false);
  expect(council.home).toBe(true);
  expect(council.newBriefs).toBe(false);
  await restart();
  expect(council.startup).toBe(true);
  expect(council.newBriefs).toBe(false);
  await render("beta");
  expect(council.home).toBe(false);
  expect(council.newBriefs).toBe(true);
  host.scopeId = "other";
  await restart();
  expect(council.startup).toBe(false);
  expect(council.newBriefs).toBe(true);
  expect(writes()).toEqual([]);
});

it("isolates damaged reading history and storage limits from send authority", async () => {
  localStorage.setItem(`${await storageKey("alpha", "", "")}:home`, "bad");
  const key = `${await storageKey("alpha", "", host.scopeId)}:seen`;
  localStorage.setItem(key, "bad");
  await render();
  expect(council.book!.seen).toEqual([]);
  localStorage.setItem(key, "{}");
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
    throw new Error("full");
  });
  act(() => {
    council.book!.markSeen(["one"]);
    council.book!.markSeen(["one"]);
    council.setHome(true);
  });
  expect(council.book!.seen).toEqual(["one"]);
  expect(council.notice).toBe("loadError");
  expect(council.home).toBe(false);
  expect(council.writable).toBe(true);
});

it("reopens an uncertain draft, asks for its original ID beyond the latest 200 and never resends", async () => {
  await render();
  update();
  await submit();
  const id = writes()[0]!.requestId;
  host.receipts = Array.from({ length: 200 }, (_, i) => ({ requestId: `newer-${i}`, status: "saved" }));
  await restart();
  expect(draft.text).toBe(change.text);
  expect(council.locked(change)).toBe(true);
  expect(requests().pop()).toMatchObject({ op: "snapshot", receiptIds: [id] });
  await submit();
  host.receipts.push({ requestId: id, status: "accepted" });
  await act(async () => council.refresh());
  expect(council.locked(change)).toBe(false);
  expect(council.notice).toBe("receipt.accepted");
  expect(draft.text).toBe("");
  await restart();
  expect(council.book?.pending.size).toBe(0);
  expect(writes()).toHaveLength(1);
});

it("isolates accounts and scopes, ignores a stale writer and keeps uncertain edits on sign-out", async () => {
  await render();
  const stale = council;
  update();
  await submit();
  const id = writes()[0]!.requestId;
  update("new criteria");
  await render("alpha", false);
  await render("beta");
  expect(draft.text).toBe("");
  expect(requests().pop()).not.toHaveProperty("receiptIds");
  await act(async () => {
    await stale.mutate({ ...change, text: "stale" }, key);
  });
  const scope = host.scopeId;
  host.scopeId = "other";
  await render();
  expect(draft.text).toBe("");
  host.scopeId = scope;
  host.receipts.push({ requestId: id, status: "accepted" });
  await act(async () => council.refresh());
  expect(draft.accept).toBe("new criteria");
  expect(council.locked(change)).toBe(false);
  expect(writes()).toHaveLength(1);
});

it("does not let the caller's post-ack reset overwrite edits made while sending", async () => {
  await render();
  update();
  let finish!: () => void;
  ipc.mockImplementationOnce((_, { input }) => new Promise((resolve) => {
    finish = () => resolve({ ...host, receipt: { requestId: input.requestId, status: "accepted" } });
  }));
  let sent!: Promise<void>;
  await act(async () => {
    sent = council.mutate(change, key).then((receipt) => {
      if (receipt?.status === "accepted")
        edit(initial);
    });
  });
  update("new criteria");
  await act(async () => {
    finish();
    await sent;
  });
  await restart();
  expect(draft.accept).toBe("new criteria");
  expect(council.book?.pending.size).toBe(0);
});

it("shares project removal locks across capability and revision changes until a saved receipt", () => {
  const legacy = { op: "removeProject", projectId: "a", id: "a", revision: 1 } as const;
  const filed = { op: "removeFiledProject", projectId: "a", revision: 2 } as const;
  const pending = [{ key: JSON.stringify(legacy), op: legacy.op, requestId: "old", expected: "saved" }];
  localStorage.setItem("removals", JSON.stringify({ drafts: [], pending }));
  const book = new Book(host.scopeId, "removals", vi.fn());
  expect(book.reserve(filed, "next")).toBeUndefined();
  expect(book.hasPending({ ...filed, projectId: "b" })).toBe(false);
  book.reconcile([{ requestId: "old", status: "rejected" }]);
  expect(book.reserve(filed, "next")?.expected).toBe("saved");
  const restored = new Book(host.scopeId, "removals", vi.fn());
  expect(restored.hasPending(legacy)).toBe(true);
  expect(restored.hasPending({ ...filed, revision: 3 })).toBe(true);
  restored.reconcile([{ requestId: "next", status: "saved" }]);
  expect(restored.hasPending(filed)).toBe(false);
});

it("keeps each legacy duty request locked by ID across restarts and revision changes", async () => {
  const storage = await storageKey("alpha", "", host.scopeId);
  const resume = { op: "controlDuty", id: "first", revision: 1, action: "resume" } as const;
  const end = { ...resume, revision: 3, action: "end" } as const;
  const other = { ...end, id: "other" };
  const pending = [resume, end].map((item, index) => ({ key: JSON.stringify(item), op: item.op, requestId: `old-${index}`, expected: "saved" }));
  localStorage.setItem(storage, JSON.stringify({ drafts: [], pending }));
  await render();
  expect(council.locked(end)).toBe(true);
  expect(council.locked(other)).toBe(false);
  host.receipts = [{ requestId: "old-1", status: "saved" }];
  await restart();
  await act(async () => {
    await council.mutate(end);
  });
  expect(writes()).toEqual([]);
  host.receipts = [{ requestId: "old-0", status: "rejected", detail: "COUNCIL_EXPIRED" }];
  await restart();
  expect(council.locked(end)).toBe(false);
  expect(council.notice).toBe("expiredRequest");
  ipc.mockRejectedValueOnce(new Error("COUNCIL_EXPIRED"));
  await act(async () => {
    await council.mutate(resume);
  });
  expect(council.locked(end)).toBe(false);
  expect(council.notice).toBe("expiredRequest");
  ipc.mockRejectedValueOnce(new Error("COUNCIL_EXPIRED_UNKNOWN"));
  await act(async () => {
    await council.mutate(resume);
  });
  await restart();
  expect(council.locked(end)).toBe(true);
  expect(council.locked(other)).toBe(false);
  expect(writes()).toHaveLength(2);
});

it.each(["controlDuty", "{}"])("does not discard an old control lock without a known duty ID: %s", (key) => {
  const pending = [{ key, op: "controlDuty", requestId: "old", expected: "saved" }];
  localStorage.setItem("legacy", JSON.stringify({ drafts: [], pending }));
  const book = new Book(host.scopeId, "legacy", vi.fn());
  const pause = { op: "controlDuty", id: "a", action: "pause", revision: 1 } as const;
  expect(book.reserve(pause, "other")).toBeUndefined();
  book.reconcile([{ requestId: "old", status: "rejected" }]);
  expect(book.reserve(pause, "other")).toBeDefined();
});

it("rotates beyond 32 unresolved IDs and releases only the matching terminal", async () => {
  const storage = await storageKey("alpha", "", host.scopeId);
  const book = new Book(host.scopeId, storage, vi.fn());
  for (let i = 0; i < 34; i++)
    book.reserve({ ...change, text: `work ${i}` }, `old-${i}`);
  await render();
  expect(requests().pop()).toMatchObject({ receiptIds: Array.from({ length: 32 }, (_, i) => `old-${i}`) });
  host.receipts = [{ requestId: "old-32", status: "saved" }, { requestId: "old-33", status: "rejected" }];
  await act(async () => council.refresh());
  expect(requests().pop()).toMatchObject({ receiptIds: ["old-32", "old-33"] });
  expect(council.locked({ ...change, text: "work 32" })).toBe(true);
  expect(council.locked({ ...change, text: "work 33" })).toBe(false);
  expect(council.book?.pending.size).toBe(33);
  expect(writes()).toHaveLength(0);
});

it("restores file-only drafts and releases promoted clipboard files only after their last accepted use", () => {
  const book = new Book(host.scopeId, "files", vi.fn());
  const other = JSON.stringify(["composer", "other"]);
  const files = [{ name: "pasted.png", kind: "image", path: "/temp/pasted.png", temporary: true }, { name: "keep.pdf", kind: "file", path: "/work/keep.pdf" }];
  book.drafts.set(key, { ...initial, files });
  const restored = new Book(host.scopeId, "files", vi.fn());
  expect(restored.drafts.get(key)).toMatchObject({ files });
  restored.drafts.set(other, { ...initial, files });
  restored.reserve(change, "first", key);
  restored.reconcile([{ requestId: "first", status: "unknown" }]);
  restored.reconcile([{ requestId: "first", status: "accepted" }]);
  restored.reserve(change, "second", other);
  restored.reconcile([{ requestId: "second", status: "rejected" }]);
  expect(ipc).not.toHaveBeenCalled();
  restored.reserve(change, "third", other);
  restored.reconcile([{ requestId: "third", status: "accepted" }]);
  expect(ipc).toHaveBeenCalledExactlyOnceWith("delete_temp_attachment", { path: "/temp/pasted.png" });
});

it("restores an unsent answer only to its pairing and question, without persisting context", async () => {
  await render();
  const item = questionFor(council as Board, host.sessions[0]!)!;
  const editor = questionKey(item);
  const note = { selectedIds: [item.question.options[0]!.id], text: "short note" };
  const keyA = await storageKey("alpha", JSON.stringify(["host", "pair-a"]), host.scopeId);
  const keyB = await storageKey("alpha", JSON.stringify(["host", "pair-b"]), host.scopeId);
  const reopen = (storage: string) => new Book(host.scopeId, storage, vi.fn());
  const original = reopen(keyA);
  original.drafts.set(editor, note);
  expect(localStorage.getItem(keyA)).not.toContain(item.question.title);
  expect(reopen(keyB).drafts.get(editor)).toBeUndefined();
  const restored = reopen(keyA);
  expect(restored.drafts.get(editor)).toEqual(note);
  const revised = questionKey({ ...item, question: { ...item.question, id: "revised" } });
  expect(restored.drafts.get(revised)).toBeUndefined();
  restored.reserve({ op: "answer", sessionId: item.id, questionId: item.question.id, ...note }, "answer-id", editor);
  const newer = { ...note, text: "updated note" };
  restored.drafts.set(editor, newer);
  restored.reconcile([{ requestId: "answer-id", status: "rejected" }]);
  expect(reopen(keyA).drafts.get(editor)).toEqual(newer);
  expect(reopen(keyA).pending.size).toBe(0);
});

it("drops retired duty editor drafts and turns a legacy composer duty draft into a note", async () => {
  const storage = await storageKey("alpha", "", host.scopeId);
  const book = new Book(host.scopeId, storage, vi.fn());
  const duty = JSON.stringify(["duty", "project", null, null, "Watch"]);
  const composer = JSON.stringify(["composer", "project"]);
  book.drafts.set(duty, { title: "Watch", sourceId: "s", target: "prod", check: "probe", freshnessMs: 60_000, expiresAtMs: 500_000 });
  book.drafts.set(composer, { intent: "duty", text: "Keep an eye on print", involvement: "delegate", phase: "implement", accept: "", model: "", refs: [] });
  const reopened = new Book(host.scopeId, storage, vi.fn());
  expect(reopened.drafts.has(duty)).toBe(false);
  expect(reopened.drafts.get(composer)).toMatchObject({ intent: "idea", text: "Keep an eye on print" });
});

it("refuses dispatch without a durable reservation and does not replace corrupt data", async () => {
  await render();
  update();
  const set = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
    throw new Error("quota");
  });
  await submit();
  expect(writes()).toHaveLength(0);
  expect(draft.text).toBe(change.text);
  set.mockRestore();
  const stored = localStorage.key(0)!;
  localStorage.setItem(stored, "unreadable");
  await restart();
  expect(council.writable).toBe(false);
  await submit();
  expect(writes()).toHaveLength(0);
  expect(localStorage.getItem(stored)).toBe("unreadable");
});

it("keeps distinct types of editor data through restart and refuses a competing window’s journal", () => {
  const storage = "test-council";
  const changed = vi.fn();
  const first = new Book(host.scopeId, storage, changed);
  const rows = [
    ["memory", { text: "draft", source: "review", topic: "print", build: "v2", workId: "", phases: ["plan"] }],
    ["feedback", "check this"],
    ["target", { projectId: "issue", sessionId: "cover", cwd: "" }],
    ["composer", { ...initial, refs: [{ id: "proof", title: "Proof" }] }],
  ] as const;
  for (const [type, value] of rows)
    first.drafts.set(JSON.stringify([type]), value);
  const second = new Book(host.scopeId, storage, changed);
  for (const [type, value] of rows)
    expect(second.drafts.get(JSON.stringify([type]))).toEqual(value);
  second.drafts.delete(JSON.stringify(["feedback"]));
  expect(second.reserve(change, "first")).toBeDefined();
  expect(second.reserve(change, "duplicate")).toBeUndefined();
  expect(first.reserve(change, "competing")).toBeUndefined();
  expect(first.storageError).toBe(true);
  expect(new Book(host.scopeId, storage, changed).receiptPage()).toEqual({ receiptIds: ["first"] });
});

it("never turns malformed draft data or an ambiguous reservation into a fresh writable journal", () => {
  for (const invalid of [
    {},
    { drafts: [], pending: [{}] },
    ...[["{}", {}], ["[]", {}], ["[]", 2], [JSON.stringify(["answer"]), { selectedIds: [1] }]].map(([key, value]) => ({ drafts: [[key, { version: "1", value }]], pending: [] })),
  ]) {
    const original = JSON.stringify(invalid);
    localStorage.setItem("bad", original);
    expect(() => new Book(host.scopeId, "bad", vi.fn())).toThrow();
    expect(localStorage.getItem("bad")).toBe(original);
  }
});

it("blocks inspection and dispatch with no active board, offline, or with a matching unconfirmed delivery", async () => {
  host.enabled = false;
  await render();
  await submit();
  await expect(council.inspect({ op: "suggest", phase: "plan", text: "test", intent: "delegate", references: [] }, () => null)).rejects.toThrow("COUNCIL_BLOCKED");
  host.enabled = true;
  host.agentAvailable = false;
  await act(async () => council.refresh());
  await submit();
  host.agentAvailable = true;
  host.entries[0]!.status = "unknown";
  host.entries[0]!.text = change.text;
  await act(async () => council.refresh());
  await submit();
  expect(writes()).toEqual([]);
});

it("discards an inspection whose async validation overlaps a new projection", async () => {
  await render();
  const read = council.inspect({ op: "suggest", phase: "plan", text: "test", intent: "delegate", references: [] }, async () => {
    await act(async () => council.refresh());
    return "stale";
  });
  await expect(read).rejects.toThrow("COUNCIL_STALE");
});

it("ignores a late dispatch failure after signing out", async () => {
  await render();
  let reject!: (reason: Error) => void;
  ipc.mockImplementationOnce(() => new Promise((_, fail) => {
    reject = fail;
  }));
  let result!: ReturnType<typeof council.mutate>;
  act(() => {
    result = council.mutate(change, key);
  });
  await render("alpha", false);
  await act(async () => {
    reject(new Error("COUNCIL_INVALID"));
    expect(await result).toBeUndefined();
  });
  expect(council.notice).toBeUndefined();
  expect(writes()).toHaveLength(1);
});

it.each(["status", "storage", "snapshot"])("discards a late %s result when the account changes mid-read", async (stage) => {
  let resume!: () => void;
  const wait = new Promise<void>((resolve) => {
    resume = resolve;
  });
  if (stage === "storage") {
    // The startup target lookup also hashes its key before polling. Delay
    // only the scoped book, after status has verified the host.
    const digest = crypto.subtle.digest.bind(crypto.subtle);
    vi.spyOn(crypto.subtle, "digest").mockImplementation(async (name, bytes) => {
      if (!requests().length)
        return digest(name, bytes);
      await wait;
      return new ArrayBuffer(32);
    });
  }
  ipc.mockImplementation(async (_, { input }: { input: CouncilRequest }) => {
    if (input.op === stage)
      await wait;
    return structuredClone(host);
  });
  await render();
  expect(council.snapshot).toBeUndefined();
  expect(requests().pop()?.op).toBe(stage === "snapshot" ? "snapshot" : "status");
  await render("alpha", false);
  await act(async () => resume());
  expect(council.book).toBeUndefined();
  expect(council.enabled).toBe(false);
  expect(council.problem).toBe("signIn");
});

it("requires sign-in on the host and drops an old board on a denied read", async () => {
  await render();
  update();
  host.signedIn = false;
  await act(async () => council.refresh());
  expect(council.problem).toBe("signIn");
  expect(council.book).toBeUndefined();
  host.signedIn = true;
  await act(async () => council.refresh());
  expect(draft.text).toBe("");
  ipc.mockRejectedValueOnce(new Error("COUNCIL_FORBIDDEN"));
  await act(async () => council.refresh());
  expect(council.problem).toBe("access");
  expect(council.snapshot).toBeUndefined();
});

it("releases a refused send, but keeps the original ID locked if the response lacks a receipt", async () => {
  await render();
  update();
  ipc.mockRejectedValueOnce(new Error("COUNCIL_AUTH_REQUIRED"));
  await submit();
  expect(council.locked(change)).toBe(false);
  expect(draft.text).toBe(change.text);
  ipc.mockResolvedValueOnce(structuredClone(host));
  await submit();
  expect(council.locked(change)).toBe(true);
  expect(council.notice).toBe("unconfirmed");
  expect(council.book?.receiptPage()).toMatchObject({ receiptIds: [writes()[1]!.requestId] });
  expect(draft.text).toBe(change.text);
});

it("does not start a second poll while the first host read is pending", async () => {
  vi.useFakeTimers();
  try {
    let finish!: (result: CouncilSnapshot) => void;
    ipc.mockImplementationOnce(() => new Promise((resolve) => {
      finish = resolve;
    }));
    await render();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(45000);
    });
    expect(requests()).toEqual([{ op: "status" }]);
    await act(async () => finish(host));
    expect(council.enabled).toBe(true);
    expect(writes()).toHaveLength(0);
  }
  finally {
    vi.useRealTimers();
  }
});

it("drops legacy duty editor drafts across restart without touching ordinary unsent work", async () => {
  const storage = await storageKey("alpha", "", host.scopeId);
  const book = new Book(host.scopeId, storage, vi.fn());
  const keys = ["Watch A", "Watch B"].map(title => JSON.stringify(["duty", "issue", null, null, title]));
  const fields = { title: "Check quotes", sourceId: "cover", target: "r4", check: "match quote", freshnessMs: 60000, expiresAtMs: Date.now() + 600000 };
  for (const editor of keys)
    book.drafts.set(editor, fields);
  book.drafts.set(key, { ...initial, text: "ordinary unsent work" });
  book.clearUnsent();
  const reopened = new Book(host.scopeId, storage, vi.fn());
  expect(reopened.drafts.has(key)).toBe(false);
  for (const editor of keys)
    expect(reopened.drafts.has(editor)).toBe(false);
});

it("matches an unconfirmed dispatch to the requested project and session, not to similar work elsewhere", async () => {
  const work = host.entries[0]!;
  work.status = "pending";
  work.text = ` ${change.text} `;
  await render();
  const target = { ...change, sessionId: work.sessionId, projectId: work.projectId };
  expect(council.locked(target)).toBe(true);
  expect(council.locked({ ...target, projectId: "other" })).toBe(false);
  expect(council.locked({ ...target, sessionId: "elsewhere" })).toBe(false);
  expect(writes()).toHaveLength(0);
});

it("does not invalidate a dispatch when the device is reselected or a refresh requested before the receipt", async () => {
  await render();
  update();
  let finish!: () => void;
  ipc.mockImplementationOnce((_, { input }) => new Promise((resolve) => {
    finish = () => resolve({ ...host, receipt: { requestId: input.requestId, status: "accepted" } });
  }));
  let sent!: ReturnType<typeof council.mutate>;
  act(() => {
    sent = council.mutate(change, key);
  });
  const reads = requests().length;
  await act(async () => {
    council.select(council.target);
    council.refresh();
  });
  expect(requests()).toHaveLength(reads);
  expect(council.busy).toBe(true);
  await act(async () => {
    finish();
    expect(await sent).toMatchObject({ status: "accepted" });
  });
  expect(writes()).toHaveLength(1);
  expect(council.locked(change)).toBe(false);
  expect(draft.text).toBe("");
});

it("ignores a failed account probe after the new account has already synced", async () => {
  let refuse!: (error: Error) => void;
  ipc.mockImplementationOnce(() => new Promise((_, reject) => {
    refuse = reject;
  }));
  await render();
  host.scopeId = "beta-scope";
  await render("beta");
  expect(council.snapshot?.scopeId).toBe("beta-scope");
  await act(async () => refuse(new Error("COUNCIL_FORBIDDEN")));
  expect(council.snapshot?.scopeId).toBe("beta-scope");
  expect(council.problem).toBeUndefined();
  expect(council.writable).toBe(true);
});

it("restores participation and control drafts without treating them as authorization", async () => {
  await render();
  const control = JSON.stringify(["control", "work", 1, "session", "run", "project", 2, "supplement"]);
  council.book!.drafts.set(key, { ...initial, text: "Read only", involvement: "lead" });
  council.book!.drafts.set(control, "Next step");
  await restart();
  expect(draft).toMatchObject({ involvement: "lead" });
  expect(council.book!.drafts.get(control)).toBe("Next step");
  expect(writes()).toEqual([]);
});
