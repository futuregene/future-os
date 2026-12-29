import { act } from "react-test-renderer";
import type { CouncilBriefReview, CouncilReviewPolicy } from "@future-os/remote-protocol";
import { AppAlert } from "../../../components/appAlerts";
import { councilShotRequest } from "../../../../shot/mock/council";
import { readJournal, slot, storageKey, writeJournal } from "../journal";
import { answerKey, questions } from "../routes";
import {
  action, api, dialogs, field, input, messages, more, mount, mutations, openCard, pick, press, response, screen, setLanguage, setResponse, settings, tree,
} from "./harness";
import { SelectionSheet } from "../../../components/SelectionSheet";

const astra = "future/gpt-6.3-astra";
const off: CouncilReviewPolicy = { mode: "off", revision: 4, model: "", projectId: "", learn: false, dailyLimit: 3, today: 0, examples: 0 };
const openOff = "AI brief review · Off";
const openAuto = "AI brief review · Limited auto-reply";
const save = "Save review settings";
const limit = "Daily paid review limit (1–30)";
const stop = "Stop auto-reply";
const use = "Use in draft: Short";
const journal = storageKey("mac", "shot");
const visible = (id: string) => !!tree.root.findAllByProps({ testID: id }).length;
const demo = async (zh = false) => {
  const shot = councilShotRequest(zh, "?council=1&review=1");
  setResponse(await shot("mac", { scopeId: "shot", op: "snapshot" }));
  return response.briefReviews![0]!;
};
const openReader = async () => { await mount(screen()); if (action("All items")) await press("All items"); await openCard(response.sessions[0]!.question!.title); };
const execute = "Auto-reply and execute";
async function executionDemo(zh = false) {
  const shot = councilShotRequest(zh, "?council=1&review=1&execute=1");
  setResponse(await shot("mac", { scopeId: "shot", op: "snapshot" }));
  return response.briefReviews![0]!;
}

test("execution is separate consent for tool use within existing permissions, not a change to limited auto-reply", async () => {
  const confirm = dialogs(); await demo(); await mount(settings()); await press(openAuto); await press("Edit review settings");
  expect(action(execute).props.selected).toBe(false); expect(messages()).toContain("uses no tools");
  expect(messages()).not.toContain("excerpts of the original task");
  await press(execute); await press(save);
  expect(alert()[0]).toBe("Allow automatic replies and tool use?");
  for (const text of [messages(), alert()[1]]) {
    for (const fact of ["original conversation", "existing workspace permissions", "no extra permissions", "use tools", "new delegated work", "explicit acceptance criteria", "read-only", "exploration", "high confidence", "exact templates", "presentation", "reversible implementation", "at least 60 seconds", "stop", "once per assignment", "no automatic loop", "payments", "sending externally", "publishing", "destructive actions", "tool approvals", "excerpts of the original task and acceptance criteria"]) expect(text).toContain(fact);
    expect(text).not.toContain("uses no tools");
  }
  expect(alert()[2]![0]).toEqual({ text: "Cancel", style: "cancel" }); expect(mutations()).toEqual([]);
  await confirm(); await confirm();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", scopeId: "shot", revision: 2, requestId: expect.any(String), mode: "execute", projectId: "atlas", model: astra, dailyLimit: 5, learn: true }]);
});

test("execution is opt-in even with an available reviewer, and refreshed consent cannot authorize an older assignment", async () => {
  const confirm = dialogs(); response.reviewPolicy = off; response.models = [astra]; await mount(settings()); await press(openOff);
  expect(action(execute).props.selected).toBe(false); await press(execute); expect(action(save).props.disabled).toBe(true);
  await pick("Review project · Choose", "atlas"); await press(save);
  setResponse({ ...response, reviewPolicy: { ...off, revision: 5 } }); await press("Refresh"); await confirm();
  expect(action(execute).props.selected).toBe(false); expect(mutations()).toEqual([]);
});

test("a dismissed execution confirmation cannot survive a local change back to suggestions or closing the editor", async () => {
  const confirm = dialogs(); await demo(); await mount(settings()); await press(openAuto); await press("Edit review settings");
  await press(execute); await press(save); await press("Suggest only"); await confirm();
  expect(mutations()).toEqual([]); expect(messages()).not.toContain("excerpts of the original task");
  await press(execute); await input(limit, "7"); await press(save); await press("Edit review settings"); await confirm();
  expect(mutations()).toEqual([]);
  await press(openAuto); await press(openAuto); await press("Edit review settings");
  expect(field(limit).props.value).toBe("7"); expect(action(execute).props.selected).toBe(true);
  expect(mutations()).toEqual([]);
});

test("an execution queue automatically hands off to the original session, not a local draft or a completed task", async () => {
  const row = await executionDemo(); await openReader();
  expect(row).toMatchObject({ execute: true, selectedId: "tests-first", status: "queued" });
  expect(messages()).toContain("Which should I write first?"); expect(messages()).toContain("automatically resume the original task");
  expect(messages()).toContain("No action needed"); expect(messages()).toContain("at least 60 seconds");
  expect(action("Stop automatic reply")).toBeDefined(); expect(action("Use in draft: Tests first")).toBeUndefined();
  expect(action("Submit answer").props.disabled).toBe(true); expect((await readJournal(journal)).drafts).toEqual({});
  expect(messages()).toContain("No need to submit.");
  setResponse({ ...response, sessions: [{ ...response.sessions[0]!, status: "running", runId: "follow-up", question: undefined }], briefReviews: [{ ...row, status: "sent" }] });
  await act(async () => { jest.advanceTimersByTime(12_001); });
  expect(messages()).toContain("The original conversation took over"); expect(messages()).toContain("not a completion notice");
  expect(messages()).not.toContain("We can’t confirm this question"); expect(action("Stop automatic reply")).toBeUndefined();
  expect(action("Submit answer")).toBeUndefined(); expect(field("Add a note (optional)")).toBeUndefined();
  await press("Continue →"); expect(messages()).toContain("1 reply delivered"); expect(mutations()).toEqual([]);
});

test("execution queue can be stopped before handoff; a stopped decision is no longer scheduled", async () => {
  const row = await executionDemo(); await openReader();
  setResponse({ ...response, briefReviews: [{ ...row, status: "stopped" }] }); await press("Stop automatic reply");
  expect(mutations()).toEqual([{ op: "stopReview", scopeId: "shot", requestId: expect.any(String), id: row.id }]);
  expect(messages()).toContain("Stopped"); expect(messages()).not.toContain("automatically resume the original task");
  expect(action("Use in draft: Tests first")).toBeDefined(); expect(action("Submit answer").props.disabled).toBe(true);
});

test("Chinese execution history uses each review’s own scope, even after turning execution off", async () => {
  setLanguage("zh"); const confirm = dialogs(); await executionDemo(true); await mount(settings());
  await press("AI 审阅奏折 · 自动批复并执行"); await press("更改审阅设置");
  expect(action("自动批复并执行").props.selected).toBe(true); expect(action("保存审阅设置").props.disabled).toBe(true);
  await input("每日付费审阅上限（1–30）", "10"); await press("保存审阅设置");
  for (const text of ["原任务和验收标准的片段", "工作区已有权限", "不提升权限", "至少等 60 秒", "每次委托只批复一次"]) expect(alert()[1]).toContain(text);
  await confirm("自动批复并执行");
  setResponse({ ...response, reviewPolicy: off }); await press("刷新"); await press("最近的审阅");
  for (const text of ["先写测试还是先写实现代码？", "批复后自动继续执行原任务", "已批复，原会话已接手", "不代表任务已完成"]) expect(messages()).toContain(text);
  expect(action("停止自动批复")).toBeDefined(); expect(action("合适")).toBeDefined();
});
const alert = () => jest.mocked(AppAlert.alert).mock.calls.at(-1)!;

test("legacy hosts show no review controls, even with an orphan review list", async () => {
  await demo(); delete response.reviewPolicy;
  await mount(settings()); expect(visible("council-review-settings")).toBe(false);
  act(() => tree.unmount()); await openReader(); expect(visible("council-brief-review")).toBe(false);
  expect(mutations()).toEqual([]);
});

test("opening the opt-in is passive; offer only available platform models and active projects, with draft and learning off by default", async () => {
  const confirm = dialogs();
  response.reviewPolicy = off;
  response.models = ["codex-cli/gpt-6.3-astra", "future/decider", "future/", "future/x/y", "local/a", "future/other", astra,
    "future/test-CLI", "future/Decider-v2", "future/systemone", "future/cli.service", `future/${"x".repeat(97)}`, astra];
  response.projects.push({ ...response.projects[0]!, id: "held", name: "Paused", paused: true });
  await mount(settings()); expect(messages()).toContain(openOff); expect(field(limit)).toBeUndefined();
  await press(openOff); expect(action("Suggest only").props.selected).toBe(true); expect(action("Learn preferences: off").props.selected).toBe(false);
  expect(field(limit).props.value).toBe("3"); expect(action(save).props.disabled).toBe(true);
  await press(save); expect(AppAlert.alert).not.toHaveBeenCalled();
  await press("Review project · Choose");
  expect(tree.root.findByType(SelectionSheet).props.options).toEqual([{ label: "Trail journal", value: "atlas" }]);
  await act(async () => tree.root.findByType(SelectionSheet).props.onClose());
  await pick("Review project · Choose", "atlas");
  await press(`Review model · ${astra}`);
  expect(tree.root.findByType(SelectionSheet).props.options.map((o: { value: string }) => o.value)).toEqual(["future/other", astra]);
  await act(async () => tree.root.findByType(SelectionSheet).props.onClose());
  for (const invalid of ["", "0", "-1", "3.5", "1e1", "31", "20 reviews"]) {
    await input(limit, invalid); expect(action(save).props.disabled).toBe(true);
    expect(messages()).toContain("Enter a whole number");
  }
  await input(limit, "1"); expect(action(save).props.disabled).toBe(false); await press(save);
  expect(alert()[2]![0]).toEqual({ text: "Cancel", style: "cancel" });
  for (const fact of ["Studio · Trail journal", astra, "Suggest only", "Learn preferences: off", "1 paid", "Follow-ups may cost extra", "One project at a time", "single-choice", "dispatched by Council after enabling", "tool approvals", "You choose and submit", "Future platform", "cleaned title, context and options", "separately from Decider"]) expect(alert()[1]).toContain(fact);
  expect(api.mock.calls.map(([, r]) => r.op)).toEqual(["status", "snapshot"]);
  await confirm(); await confirm();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", revision: 4, mode: "draft", projectId: "atlas", model: astra, dailyLimit: 1, learn: false, scopeId: "shot", requestId: expect.any(String) }]);
});

test("an update needs fresh consent for one project, the paid cap, delegated templates, no tools and project-local preferences", async () => {
  const confirm = dialogs();
  response.reviewPolicy = { ...off, mode: "draft", projectId: "atlas", model: astra, today: 2, examples: 6 };
  response.models = [astra, "future/second"];
  response.projects.push({ ...response.projects[0]!, id: "other", name: "Postcards", sessionIds: [] });
  await mount(settings()); await press("AI brief review · Suggest only"); expect(messages()).toContain("2/3 today");
  expect(messages()).not.toContain("6 examples"); await press("Edit review settings");
  expect(action(save).props.disabled).toBe(true); await press(save); expect(AppAlert.alert).not.toHaveBeenCalled();
  await pick("Review project · Trail journal", "other"); await pick(`Review model · ${astra}`, "future/second");
  await input(limit, "30"); await press("Limited auto-reply"); await press("Learn preferences: off"); await press(save);
  for (const fact of ["Postcards · future/second", "30 paid reviews", "Learn preferences: on", "exact report length or layout templates", "delegated stages", "at least 60 seconds", "can be stopped", "no tools", "payments, publishing or deletion", "preference counts for this project only", "manual choices and explicit positive feedback", "Auto-replies alone never count"]) expect(alert()[1]).toContain(fact);
  expect(mutations()).toEqual([]);
  setResponse({ ...response, reviewPolicy: { ...response.reviewPolicy, revision: 5 } });
  await press("Refresh"); await confirm(); expect(mutations()).toEqual([]);
  expect(field(limit).props.value).toBe("3");
  await pick("Review project · Trail journal", "other"); await pick(`Review model · ${astra}`, "future/second");
  await input(limit, "30"); await press("Limited auto-reply"); await press("Learn preferences: off"); await press(save); await confirm();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", revision: 5, mode: "auto", projectId: "other", model: "future/second", dailyLimit: 30, learn: true, scopeId: "shot", requestId: expect.any(String) }]);
});

test("turning learning off discloses deletion and ends pending reviews only with confirmation", async () => {
  await demo(); const confirm = dialogs(); await mount(settings()); await press(openAuto);
  expect(messages()).toContain("clears saved preferences"); await press("Edit review settings");
  expect(action(save).props.disabled).toBe(true);
  await input(limit, "15"); expect(action(save).props.disabled).toBe(false); await input(limit, "5");
  await press("Learn preferences: on"); await press(save);
  expect(alert()[1]).toContain("clears saved preferences"); expect(alert()[1]).toContain("stops pending reviews");
  expect(mutations()).toEqual([]); await confirm();
  expect(mutations()[0]).toMatchObject({ op: "setReviewPolicy", revision: 2, mode: "auto", learn: false });
});

test("a missing model or paused project blocks enabling, but never prevents turning review off", async () => {
  await demo(); dialogs(); response.projects[0]!.paused = true; response.models = [];
  await mount(settings()); await press(openAuto); expect(messages()).toContain("4 examples");
  await press("Edit review settings"); expect(action(save).props.disabled).toBe(true);
  expect(messages()).toContain("Choose an active project"); expect(messages()).toContain("Choose an available Future platform model");
  await press("Turn off AI review"); expect(AppAlert.alert).not.toHaveBeenCalled();
  expect(mutations()).toEqual([{ op: "setReviewPolicy", revision: 2, mode: "off", projectId: "", model: "", dailyLimit: 5, learn: false, scopeId: "shot", requestId: expect.any(String) }]);
});

test("no fallback to a CLI, Decider or unlisted Astra; switching mode alone is not consent", async () => {
  response.reviewPolicy = off; response.models = ["future/decider", "codex-cli/gpt-6.3-astra"];
  await mount(settings()); await press(openOff); await pick("Review project · Choose", "atlas");
  await press("Limited auto-reply"); await press("Suggest only"); expect(action(save).props.disabled).toBe(true);
  await press("Review model · Choose"); expect(tree.root.findByType(SelectionSheet).props.options).toEqual([]);
  expect(mutations()).toEqual([]);
});

test("history rates only sent or answered rows, displays explicit feedback and leaves model policy changes to the host", async () => {
  const queued = await demo();
  const states: CouncilBriefReview["status"][] = ["manual", "stopped", "checking", "draft", "failed", "unknown"];
  response.briefReviews!.push(...states.map(status => ({ ...queued, id: status, status, projectId: "archived" })));
  await mount(settings()); await press(openAuto); expect(action("Good fit")).toBeUndefined();
  await press("Recent reviews");
  for (const text of ["switches auto-reply to suggestions only", "archived", "Your decision", "Stopped", "Reviewing", "Suggestion", "Review failed", "Delivery unconfirmed", "Auto-reply sent"]) expect(messages()).toContain(text);
  expect(tree.root.findAllByProps({ label: "Good fit" })).toHaveLength(1);
  const sent = response.briefReviews![1]!;
  setResponse({ ...response, briefReviews: [queued, { ...sent, feedback: "good" }] });
  await press("Good fit"); expect(action("Good fit").props.selected).toBe(true); expect(action("Good fit").props.disabled).toBe(true);
  expect(action("Poor fit").props.disabled).toBe(true);
  const manual = { ...sent, status: "answered" as const, id: "by-hand" };
  setResponse({ ...response, briefReviews: [manual] }); await press("Refresh"); expect(messages()).toContain("Answered manually");
  setResponse({ ...response, reviewPolicy: { ...response.reviewPolicy!, mode: "draft", revision: 3 }, briefReviews: [{ ...manual, feedback: "bad" }] });
  await press("Poor fit"); expect(action("Poor fit").props.selected).toBe(true); expect(messages()).toContain("AI brief review · Suggest only");
  expect(mutations()).toEqual([
    { op: "reviewFeedback", id: "report-layout", feedback: "good", scopeId: "shot", requestId: expect.any(String) },
    { op: "reviewFeedback", id: "by-hand", feedback: "bad", scopeId: "shot", requestId: expect.any(String) },
  ]);
});

test("a queued review never preselects, edits preserve notes, and stopping sends only the review ID", async () => {
  const queued = await demo(); await openReader();
  expect(messages()).toContain(queued.reason); expect(messages()).toContain("Auto-reply queued"); expect(messages()).toContain("won’t stop auto-reply");
  expect(action("Submit answer").props.disabled).toBe(true); expect((await readJournal(journal)).drafts).toEqual({});
  await input("Add a note (optional)", "Keep this"); await press(use); expect(action("Submit answer").props.disabled).toBe(false);
  const key = answerKey(questions(response)[0]!);
  expect((await readJournal(journal)).drafts[key]).toMatchObject({ text: "Keep this", selected: ["short"] });
  await press("Detailed"); expect(mutations()).toEqual([]);
  setResponse({ ...response, briefReviews: [{ ...queued, status: "stopped" }] }); await press(stop);
  expect(mutations()).toEqual([{ op: "stopReview", id: queued.id, scopeId: "shot", requestId: expect.any(String) }]);
  expect(action(stop)).toBeUndefined(); expect(action(use)).toBeDefined(); expect(messages()).toContain("Stopped");
  expect((await readJournal(journal)).drafts[key]).toMatchObject({ text: "Keep this", selected: ["detailed"] });
  await press("Submit answer"); expect(mutations()[1]).toMatchObject({ op: "answer", sessionId: "cover", questionId: "length", selectedIds: ["detailed"], text: "Keep this" });
});

test("refresh a checking brief until a draft arrives, not after, without sending any answer or overwriting an existing choice", async () => {
  const queued = await demo(); response.briefReviews = [{ ...queued, status: "checking", label: undefined, reason: undefined }];
  await openReader(); await press("Detailed"); expect(action("Stop this review")).toBeDefined(); expect(action(use)).toBeUndefined();
  setResponse({ ...response, briefReviews: [{ ...queued, status: "draft", label: undefined }] });
  await act(async () => { jest.advanceTimersByTime(12_001); });
  expect(action("Stop this review")).toBeUndefined(); expect(action(use)).toBeDefined();
  expect((await readJournal(journal)).drafts[answerKey(questions(response)[0]!)]?.selected).toEqual(["detailed"]);
  await act(async () => { jest.advanceTimersByTime(25_000); });
  expect(api.mock.calls.map(([, req]) => req.op)).toEqual(["status", "snapshot", "snapshot"]);
});

test("reader requires the same live project, session and question, rejects multi-select and stale options, and respects the newest matching row", async () => {
  const row = await demo();
  response.briefReviews = [{ ...row, sessionId: "other" }, { ...row, projectId: "other" }, { ...row, questionId: "other" }];
  await openReader(); expect(visible("council-brief-review")).toBe(false);
  for (const patch of [{ selectedId: "gone" }, { label: "Different" }, { status: "manual" as const }]) {
    setResponse({ ...response, briefReviews: [{ ...row, ...patch }, row] }); await more("refresh");
    expect(visible("council-brief-review")).toBe(true); expect(action(use)).toBeUndefined();
  }
  setResponse({ ...response, sessions: [{ ...response.sessions[0]!, status: "approval" }], briefReviews: [row] }); await more("refresh");
  expect(visible("council-brief-review")).toBe(false); expect(action(stop)).toBeUndefined();
  act(() => tree.unmount()); await demo(); response.sessions[0]!.question!.mode = "multi"; await openReader();
  expect(visible("council-brief-review")).toBe(false); expect(mutations()).toEqual([]);
});

test("pending answer blocks draft application; an unconfirmed stop reserves just this review, including in history", async () => {
  const item = await demo();
  await writeJournal(journal, { drafts: {}, pending: [{ requestId: "answer", slot: answerKey(questions(response)[0]!) }] });
  await openReader(); expect(action(use).props.disabled).toBe(true); expect(action(stop).props.disabled).toBe(false);
  api.mockResolvedValueOnce(response); await press(stop); expect(action(stop).props.disabled).toBe(true);
  expect((await readJournal(journal)).pending.at(-1)?.slot).toBe(slot("stopReview", item.id));
  act(() => tree.unmount()); await mount(settings()); await press(openAuto); await press("Recent reviews");
  expect(action(stop).props.disabled).toBe(true); expect(action("Poor fit").props.disabled).toBe(false);
  expect(mutations()).toHaveLength(1);
});

test("Chinese shot shows actual templates, queue and sent history; demo cannot send mutations", async () => {
  setLanguage("zh-CN"); const item = await demo(true); const confirm = dialogs();
  await mount(screen()); await press("1 件待自动批复 ›");
  expect(messages()).toContain("报告要写多详细？"); expect(messages()).toContain("等待自动发送"); expect(action("选入草稿：简短")).toBeDefined();
  act(() => tree.unmount()); await mount(settings()); await press("AI 审阅奏折 · 有限代答"); await press("最近的审阅");
  expect(messages()).toContain("报告用哪种排版？"); expect(messages()).toContain("已自动发送");
  await press("更改审阅设置"); await input("每日付费审阅上限（1–30）", "10"); await press("保存审阅设置"); await confirm("不处理工具授权");
  expect(alert()[1]).toContain("至少等 60 秒"); expect(alert()[1]).toContain("偏好计数");
  const shot = councilShotRequest(true, "?council=1&review=1");
  const status = await shot("mac", { op: "status" });
  expect(status.briefReviews).toBeUndefined(); expect(status.reviewPolicy).toBeUndefined();
  await expect(shot("mac", { op: "stopReview", id: item.id, scopeId: "shot", requestId: "demo" })).rejects.toThrow("COUNCIL_READ_ONLY");
});


test("Today's pending automatic choice is not another human decision", async () => {
  await executionDemo(); await mount(screen());
  expect(messages()).toContain("1 auto-replies pending ›");
  expect(messages()).not.toContain("Council is replying for you.");
  expect(action("Review →")).toBeUndefined();
  expect(messages()).not.toContain("1 to decide");
  await press("1 auto-replies pending ›");
  expect(visible("council-review-stop")).toBe(true);
  expect(mutations()).toHaveLength(0);
});
