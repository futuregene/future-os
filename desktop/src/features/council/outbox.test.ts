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

it("a saved duty can clear only its own draft, not another with the same edited title", async () => {
  const storage = await storageKey("alpha", "", host.scopeId);
  const book = new Book(host.scopeId, storage, vi.fn());
  const a = JSON.stringify(["duty", "project", null, null, "A"]);
  const b = JSON.stringify(["duty", "project", null, null, "B"]);
  const fields = { title: "Watch", sourceId: "s", target: "prod", check: "probe", freshnessMs: 60_000, expiresAtMs: 500_000 };
  book.drafts.set(a, { ...fields, target: "test" });
  book.drafts.set(b, fields);
  book.reserve({ op: "saveDuty", duty: { projectId: "project", ...fields } }, "duty-id");
  book.reconcile([{ requestId: "duty-id", status: "saved" }]);
  const reopened = new Book(host.scopeId, storage, vi.fn());
  expect(reopened.drafts.get(a)).toMatchObject({ target: "test" });
  expect(reopened.drafts.get(b)).toBeUndefined();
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
