import { createElement, useEffect } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import AsyncStorage from "@react-native-async-storage/async-storage";
import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import { councilScene } from "../../../../shot/mock/council";
import { readJournal, slot, storageKey, writeJournal } from "../journal";
import { useCouncil } from "../useCouncil";

let mockId = 0;
jest.mock("../../../remote/codec", () => ({ randomId: (prefix: string) => `${prefix}-${++mockId}` }));
jest.mock("../ui", () => ({ useWords: () => (_: string, en: string) => en, labels: () => ({ accepted: "Received" }) }));
const api = jest.fn<Promise<CouncilSnapshot>, [string, CouncilRequest]>();
const check = async () => {};
const key = storageKey("host", "shot");
const compose = slot("compose");
const submission = { op: "submit" as const, intent: "delegate" as const, phase: "implement" as const, text: "draft", accept: "" };
let controller: ReturnType<typeof useCouncil>;
let tree: ReactTestRenderer | undefined;
let host: CouncilSnapshot;
function Harness({ online = true }) {
  const current = useCouncil("host", "shot", online, api, undefined, check);
  useEffect(() => { controller = current; }, [current]);
  return null;
}
async function render(online = true) {
  await act(async () => {
    const element = createElement(Harness, { online });
    if (tree) tree.update(element);
    else tree = create(element);
  });
  await act(async () => { jest.advanceTimersByTime(1); });
}
beforeEach(async () => {
  jest.useFakeTimers();
  await AsyncStorage.clear();
  host = councilScene(false);
  api.mockReset().mockImplementation(async () => host);
});
afterEach(() => {
  act(() => tree?.unmount());
  tree = undefined;
  jest.useRealTimers();
});

test("polling reaches old receipts in bounded pages even when the first 32 have no answer", async () => {
  const pending = Array.from({ length: 34 }, (_, i) => ({ slot: slot("compose", i), requestId: `old-${i}`, version: "v" }));
  const drafts = Object.fromEntries(pending.map(p => [p.slot, { text: "keep", version: "v" }]));
  await writeJournal(key, { drafts, pending });
  const recent = Array.from({ length: 200 }, (_, i) => ({ requestId: `other-${i}`, status: "saved" as const }));
  const lookedUp = new Set<string>();
  api.mockImplementation(async (_, input) => {
    if (input.op !== "snapshot") throw new Error("unexpected write");
    const ids = input.receiptIds ?? [];
    ids.forEach(id => lookedUp.add(id));
    return { ...host, receipts: [...recent, ...ids.map(requestId => ({ requestId, status: requestId === "old-33" ? "accepted" as const : requestId === "old-32" ? "rejected" as const : "unknown" as const }))] };
  });
  await render();
  await act(async () => controller.refresh());
  expect(lookedUp.size).toBe(34);
  for (const [, input] of api.mock.calls) {
    expect(input.op).toBe("snapshot");
    if (input.op === "snapshot") expect(input.receiptIds!.length).toBeLessThanOrEqual(32);
  }
  expect(controller.blocked(pending[33]!.slot)).toBe(false);
  expect(controller.blocked(pending[32]!.slot)).toBe(false);
  expect(controller.blocked(pending[0]!.slot)).toBe(true);
  const journal = await readJournal(key);
  expect(journal.drafts[pending[33]!.slot]).toBeUndefined();
  expect(journal.drafts[pending[32]!.slot]?.text).toBe("keep");
});

test("a saved reservation or foreign projection cannot settle a dispatch, rejection retains edits", async () => {
  await render();
  await act(async () => controller.edit(compose, { text: "draft" }));
  api.mockImplementationOnce(async (_, req) => {
    if (req.op !== "submit") throw new Error("expected dispatch");
    return { ...host, receipt: { requestId: req.requestId, status: "saved" } };
  });
  await act(async () => { expect(await controller.send(submission, compose)).toBeUndefined(); });
  const { requestId } = controller.journal!.pending[0]!;
  await act(async () => controller.edit(compose, { text: "new note" }));
  await act(async () => controller.edit(compose, null));
  api.mockResolvedValueOnce({ ...host, scopeId: "foreign", receipts: [{ requestId, status: "accepted" }] });
  await act(async () => controller.refresh());
  expect(controller.journal!.pending).toHaveLength(1);
  expect(controller.blocked(compose)).toBe(true);
  host.receipts = [{ requestId, status: "rejected" }];
  await act(async () => controller.refresh());
  expect(controller.blocked(compose)).toBe(false);
  expect((await readJournal(key)).drafts[compose]?.text).toBe("new note");
  expect(api.mock.calls.filter(([, req]) => "requestId" in req)).toHaveLength(1);
});

test("after reconnect, terminal lookup unlocks a hung write; a late error cannot change the projection", async () => {
  await render();
  await act(async () => controller.edit(compose, { text: "draft" }));
  let fail!: (error: Error) => void;
  api.mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
  let sent!: Promise<unknown>;
  await act(async () => { sent = controller.send(submission, compose); });
  const requestId = controller.journal!.pending[0]!.requestId;
  await render(false);
  await act(async () => controller.edit(compose, { text: "newer edit" }));
  host = { ...host, receipts: [{ requestId, status: "accepted" }] };
  await render(true);
  expect(api.mock.calls.at(-1)?.[1]).toEqual({ op: "snapshot", scopeId: "shot", receiptIds: [requestId] });
  expect(controller.blocked(compose)).toBe(false);
  await act(async () => { fail(new Error("COUNCIL_SCOPE")); await sent; });
  expect(controller.data?.scopeId).toBe("shot");
  expect(controller.notice).toBe("");
  expect(controller.journal?.drafts[compose]?.text).toBe("newer edit");
  expect(api.mock.calls.filter(([, req]) => "requestId" in req)).toHaveLength(1);
});


test("a failed reviewer model probe does not strand the switch for turning off execution", async () => {
  await render();
  const edit = { op: "setReviewPolicy", model: "future/test", projectId: "", global: true, revision: 3, mode: "execute", learn: false, dailyLimit: 7 } as const;
  api.mockRejectedValueOnce(new Error("COUNCIL_AGENT_UNAVAILABLE"));
  await act(async () => { await controller.send(edit); });
  expect(controller.blocked("setReviewPolicy")).toBe(false);
  await render(false); await render(true);
  api.mockImplementationOnce(async (_, req) => {
    if (req.op !== "setReviewPolicy" || req.mode !== "off") throw new Error("unexpected request");
    return { ...host, receipt: { requestId: req.requestId, status: "saved" } };
  });
  await act(async () => { expect(await controller.send({ ...edit, mode: "off" })).toMatchObject({ status: "saved" }); });
  expect((await readJournal(key)).pending).toEqual([]);
});

test("an unchanged page keeps its data and a mismatched tag never unlocks a stale page", async () => {
  host.snapshotTag = "a"; host.historyPage = 0;
  await render();
  api.mockResolvedValueOnce({ ...host, entries: [], sessions: [], unchanged: true });
  await act(async () => { await controller.refresh(); });
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ ifSnapshot: "a" });
  expect(controller.data?.sessions.length).toBeGreaterThan(0);
  api.mockResolvedValueOnce({ ...host, snapshotTag: "another", unchanged: true });
  await act(async () => { await controller.refresh(); });
  expect(controller.locked).toBe(true);
});
