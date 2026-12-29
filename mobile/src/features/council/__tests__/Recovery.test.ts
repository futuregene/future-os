import {
  response, setResponse, tree, api, messages, action, mount,
  press, controller, Harness, answer, screen, input, more,
  mutations, layoutTour,
} from "./harness";
import { createElement } from "react";
import { act } from "react-test-renderer";
import { AppState } from "react-native";
import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTour, councilTourKey, type CouncilSnapshot } from "@future-os/remote-protocol";
import { answerKey, composeKey, questions } from "../routes";
import { readJournal, reconcile, slot, storageKey, writeJournal } from "../journal";
import { problem } from "../useCouncil";

test("storage failure blocks sends, retry saves only the local draft, and an unreadable guide preference never blocks entry", async () => {
  const read = AsyncStorage.getItem.bind(AsyncStorage);
  jest.spyOn(AsyncStorage, "getItem").mockImplementation(async key => {
    if (key === councilTourKey) throw new Error("unavailable");
    return read(key);
  });
  await mount(screen());
  jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("full"));
  await input("Local draft", "stay here"); await press("Review target and content");
  expect(action("Send").props.disabled).toBeTruthy(); await press("Retry storage");
  expect(action("Send").props.disabled).toBeFalsy();
  expect((await readJournal(storageKey("mac", "shot"))).drafts[composeKey({})]?.text).toBe("stay here");
  expect(mutations()).toEqual([]);
  await more("guide"); layoutTour(); expect(messages()).toContain(councilTour(false, true)[0].title); await press("Skip");
  expect(action("Send").props.disabled).toBeFalsy();
});

test("restored draft data rejects wrong types and duplicate receipt IDs before anything is sent", async () => {
  const key = storageKey("mac", "shot");
  const pending = { requestId: "a", slot: "answer" };
  for (const invalid of [
    { drafts: { [slot("compose")]: { text: "Draft", intent: "unsupported" } }, pending: [] },
    { drafts: { [slot("answer")]: { text: "", selected: [1] } }, pending: [] },
    { drafts: {}, pending: [pending, pending] },
    { drafts: {}, pending: [{ ...pending, expected: "guess" }] },
    { drafts: null, pending: [] },
  ]) {
    await AsyncStorage.setItem(key, JSON.stringify(invalid));
    await expect(readJournal(key)).rejects.toThrow("invalid_journal");
  }
});

test("legacy duty editor drafts are dropped and composer duty drafts become notes and control reservations stay", async () => {
  const key = storageKey("mac", "shot");
  await AsyncStorage.setItem(key, JSON.stringify({
    drafts: { [composeKey({})]: { text: "Keep watch", intent: "duty" }, [slot("duty", "atlas")]: { text: "Preflight" } },
    pending: [{ requestId: "control", slot: "controlDuty" }],
  }));
  const journal = await readJournal(key);
  expect(journal.drafts[composeKey({})]?.intent).toBe("idea");
  expect(journal.drafts[composeKey({})]?.text).toBe("Keep watch");
  expect(journal.drafts[slot("duty", "atlas")]).toBeUndefined();
  expect(journal.pending).toEqual([{ requestId: "control", slot: "controlDuty" }]);
});

test("error messages explain safe next steps rather than echoing opaque host responses", () => {
  const submit = { op: "submit", sessionId: "press", intent: "explore", phase: "plan", text: "Try", accept: "" } as const;
  expect(problem(zh => zh, "COUNCIL_CONFLICT", submit)).toContain("会话是否有新问题或已换项目");
  expect(problem(zh => zh, "COUNCIL_EXPIRED")).toContain("请求已过期");
  expect(problem(zh => zh, "COUNCIL_EXPIRED_UNKNOWN")).not.toContain("请求已过期");
  for (const [code, phrase] of Object.entries({ CONFLICT: "already handled", ACCESS: "Account", BUSY: "Check", DUTY_BLOCKED: "legacy", LIMIT: "limit", MODEL: "model", TRIAL: "Trial", MEMORY: "memory", UNRECOGNIZED: "declined" })) {
    expect(problem((_, en) => en, `COUNCIL_${code} private text`)).toContain(phrase);
    expect(problem(zh => zh, `COUNCIL_${code} private text`)).not.toContain("private text");
  }
});

test("a stale read failure cannot displace newer data; an authorization failure clears the projection", async () => {
  await mount(createElement(Harness));
  let reject!: (error: Error) => void;
  let read!: Promise<void>;
  api.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  await act(async () => { read = controller.refresh(); });
  await act(async () => controller.refresh());
  await act(async () => { reject(new Error("old")); await read; });
  expect(controller.fresh).toBe(true);
  api.mockRejectedValueOnce(new Error("offline")); await act(async () => controller.refresh());
  expect(controller.data?.scopeId).toBe("shot"); expect(controller.locked).toBe(true);
  api.mockRejectedValueOnce(new Error("COUNCIL_FORBIDDEN")); await act(async () => controller.refresh());
  expect(controller.data).toBeUndefined();
  await act(async () => controller.refresh());
  api.mockRejectedValueOnce(new Error("COUNCIL_AUTH_REQUIRED"));
  await act(async () => { await controller.send(answer); });
  expect(controller.data).toBeUndefined(); expect(controller.journal?.pending).toEqual([]);
});

test("one-shot inspection races never install a stale projection and only an authorization error clears private material", async () => {
  const request = { op: "suggest" as const, text: "draft", intent: "delegate" as const, phase: "review" as const };
  await mount(createElement(Harness));
  let reject!: (error: Error) => void;
  let read!: Promise<CouncilSnapshot | undefined>;
  api.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  await act(async () => { read = controller.inspect(request); });
  await act(async () => { expect(await controller.inspect(request)).toBeUndefined(); });
  await act(async () => controller.refresh());
  await act(async () => { reject(new Error("COUNCIL_SCOPE")); await read; });
  expect(controller.data?.scopeId).toBe("shot");
  api.mockRejectedValueOnce("timeout").mockRejectedValueOnce(new Error("COUNCIL_STALE"));
  await act(async () => { await controller.inspect(request); });
  await act(async () => { await controller.inspect(request); });
  expect(api.mock.calls.at(-1)?.[1].op).toBe("snapshot");
  api.mockRejectedValueOnce(new Error("COUNCIL_SCOPE"));
  await act(async () => { await controller.inspect(request); });
  expect(controller.data).toBeUndefined();
  expect(mutations()).toEqual([]);
});

test("a reservation failure never reaches the host and a pending version cannot move or be submitted twice", async () => {
  const key = slot("answer", "atlas", "cover", "cover-1");
  await mount(createElement(Harness)); await act(async () => controller.edit(key, { text: "unsent" }));
  jest.spyOn(AsyncStorage, "setItem").mockRejectedValueOnce(new Error("full"));
  await act(async () => { await controller.send(answer, key); });
  expect(mutations()).toEqual([]); expect(controller.journal?.pending).toHaveLength(0);
  const old = controller.send;
  api.mockResolvedValueOnce(response);
  await act(async () => { await controller.send(answer, key); });
  expect(controller.moveDraft(key, "different")).toBe(false);
  expect(controller.journal?.drafts[key]?.text).toBe("unsent");
  await act(async () => { await old(answer, key); });
  expect(mutations()).toHaveLength(1);
});

test("expired local drafts stay unavailable until a pending receipt can be checked; old journals never clear on saved-only answers", async () => {
  const key = answerKey(questions(response)[0]!);
  const j = { drafts: { [key]: { text: "mine", version: "v1" } }, pending: [{ slot: key, requestId: "unsure", version: "v1" }] };
  expect(reconcile(j, [{ requestId: "unsure", status: "saved" }])).toBe(j);
  await writeJournal(storageKey("mac", "shot"), j);
  await mount(screen()); await more("drafts");
  expect(action("Delete draft").props.disabled).toBe(true);
  expect(action("Resume question")).toBeDefined();
  setResponse({ ...response, receipts: [{ requestId: "unsure", status: "accepted" }] });
  await more("refresh"); expect(messages()).toContain("No drafts");
  expect(mutations()).toEqual([]);
});

test("background pending receipts are polled by ID only while active; a mismatched mutation reply remains unconfirmed", async () => {
  const descriptor = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
  Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" });
  try {
    await writeJournal(storageKey("mac", "shot"), { drafts: {}, pending: [{ slot: "other", requestId: "prior" }] });
    await mount(screen()); await press("Review →");
    await press("Pine mist. Quiet hills in the morning mist.");
    api.mockResolvedValueOnce({ ...response, scopeId: "different" }); await press("Submit answer");
    expect(mutations()).toHaveLength(1);
    const id = mutations()[0]!.requestId;
    const saved = await readJournal(storageKey("mac", "shot"));
    expect(saved.pending.map(p => p.requestId)).toEqual(["prior", id]);
    await act(async () => jest.advanceTimersByTime(46_000));
    expect(api.mock.calls.filter(([, req]) => req.op === "status").length).toBeGreaterThanOrEqual(3);
    expect(api.mock.calls.some(([, req]) => req.op === "snapshot" && req.receiptIds?.includes(id))).toBe(true);
    expect(mutations()).toHaveLength(1);
  } finally { Object.defineProperty(AppState, "currentState", descriptor); }
});

test("storage reads and old draft move confirmations are inert after the user edits or leaves the originating workspace", async () => {
  let finish!: (value: string | null) => void;
  jest.spyOn(AsyncStorage, "getItem").mockImplementationOnce(() => new Promise(done => { finish = done; }));
  await mount(createElement(Harness)); act(() => tree.unmount());
  await act(async () => { finish(null); });
  expect(api).not.toHaveBeenCalled();
  await mount(createElement(Harness));
  const key = composeKey({ projectId: "atlas" });
  await act(async () => controller.edit(key, { text: "v1" })); const previous = controller.moveDraft;
  await act(async () => controller.edit(key, { text: "v2" }));
  expect(previous(key, "elsewhere")).toBe(false);
  act(() => tree.unmount());
  expect(controller.moveDraft(key, "elsewhere")).toBe(false);
  controller.preference({ all: true });
  const saved = await readJournal(storageKey("mac", "shot"));
  expect(saved.all).toBeUndefined(); expect(saved.drafts[key]?.text).toBe("v2");
});

test("only an exact duty expiry releases the control, and a similar transport error never resends", async () => {
  const resume = { op: "controlDuty", id: "watch", revision: 1, action: "resume" } as const;
  const key = slot("controlDuty", "watch");
  await mount(createElement(Harness));
  api.mockImplementationOnce(async (_, req) => {
    if (req.op !== "controlDuty") throw new Error("expected resume");
    return { ...response, receipt: { requestId: req.requestId, status: "rejected", detail: "COUNCIL_EXPIRED" } };
  });
  await act(async () => { expect(await controller.send(resume)).toBeUndefined(); });
  expect(controller.blocked(key)).toBe(false);
  expect(controller.notice).toContain("Request expired. Refresh to check its status.");
  api.mockRejectedValueOnce(new Error("COUNCIL_EXPIRED"));
  await act(async () => { await controller.send(resume); });
  expect(controller.blocked(key)).toBe(false);
  expect(controller.notice).toContain("Request expired. Refresh to check its status.");
  api.mockRejectedValueOnce(new Error("COUNCIL_EXPIRED_UNKNOWN"));
  await act(async () => { await controller.send(resume); });
  await act(async () => controller.refresh());
  expect(controller.blocked(key)).toBe(true);
  expect(controller.blocked(slot("controlDuty", "another"))).toBe(false);
  await act(async () => { await controller.send({ ...resume, action: "end" }); });
  expect(mutations()).toHaveLength(3);
});

test("a rejected reminder limit releases only that reservation; another pending destination stays protected", async () => {
  const key = composeKey({}); const destination = composeKey({ projectId: "atlas" });
  await writeJournal(storageKey("mac", "shot"), { drafts: { [key]: { text: "unsent" } }, pending: [{ slot: destination, requestId: "unresolved" }] });
  await mount(createElement(Harness));
  expect(controller.moveDraft(key, destination)).toBe(false);
  api.mockRejectedValueOnce(new Error("COUNCIL_LIMIT"));
  await act(async () => { await controller.send({ op: "snooze", sessionId: "cover", questionId: "cover-1", untilMs: 0 }); });
  expect(controller.journal?.pending).toEqual([{ slot: destination, requestId: "unresolved" }]);
  expect(controller.notice).toContain("limit");
});

test.each([true, false])("closing while reserving suppresses the wire operation even if storage settles with success=%s", async success => {
  await mount(createElement(Harness));
  let settle!: () => void;
  jest.spyOn(AsyncStorage, "setItem").mockImplementationOnce(() => new Promise((resolve, reject) => {
    settle = () => success ? resolve() : reject(new Error("full"));
  }));
  let sent!: Promise<unknown>;
  await act(async () => { sent = controller.send(answer); });
  act(() => tree.unmount());
  await act(async () => { settle(); await sent; });
  expect(mutations()).toHaveLength(0);
});

test("a late storage failure after leaving cannot unlock or dispatch anything", async () => {
  let fail!: (e: Error) => void;
  jest.spyOn(AsyncStorage, "getItem").mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
  await mount(createElement(Harness)); act(() => tree.unmount());
  await act(async () => { fail(new Error("closed")); });
  expect(api).not.toHaveBeenCalled();
});
