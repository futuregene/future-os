// @vitest-environment jsdom
import type { CouncilQuestion, CouncilSnapshot } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import type { Board } from "./useCouncil";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import i18n from "../../i18n";
import { DutyDetail, DutyForm, DutyList } from "./Duties";
import { Estimate } from "./Estimate";
import { Book } from "./outbox";

const watch = "Watch for run errors";
const runCheck = { check: "council:run-health:v1", target: "run-health" };
let node: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let data: CouncilSnapshot;
let desk: Desk;
const mutate = vi.fn<Board["mutate"]>();

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  await i18n.changeLanguage("en");
  node = document.createElement("div");
  document.body.append(node);
  root = createRoot(node);
  data = { ...exampleCouncil("studio", true), runHealth: true };
  localStorage.clear();
  const book = new Book(data.scopeId, "test-duty", vi.fn());
  const board: Board = {
    snapshot: data,
    book,
    host: "Studio",
    writable: true,
    mutate,
    locked: change => book.hasPending(change),
    home: false,
    setHome: vi.fn(),
    startup: false,
    newBriefs: false,
    target: "",
    peer: undefined,
    peers: [],
    select: vi.fn(),
    problem: undefined,
    notice: undefined,
    busy: false,
    refresh: vi.fn(),
    inspect: async () => { throw new Error("Unexpected read"); },
    canSend: false,
    settings: false,
    setSettings: vi.fn(),
    enabled: true,
    automationDefaults: false,
    at: Date.now(),
    setProject: vi.fn(),
    page: 0,
    setPage: vi.fn(),
    memoryProject: undefined,
    binding: data.scopeId,
  };
  desk = { board, go: vi.fn(), back: vi.fn(), conversation: vi.fn(), workspacePaths: [] };
});
afterEach(() => {
  act(() => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
  mutate.mockReset();
});
const button = (text: string) => [...node.querySelectorAll("button")].find(b => b.textContent?.trim() === text)!;
const click = (text: string) => act(async () => button(text).click());
const form = () => act(() => root.render(<DutyForm desk={desk} projectId="issue" title="" />));
const detail = () => act(() => root.render(<DutyDetail desk={desk} duty={data.duties[0]!} />));
function change(selector: string, value: string) {
  const element = node.querySelector<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(selector)!;
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new Event(element.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  });
}

it("preserves custom edits, requires an explicit source and saves only the run check, never an activation", async () => {
  form();
  change("label:nth-of-type(3) input", "r5");
  change("textarea", "Custom proof");
  await click(watch);
  expect(node.textContent).toContain("doesn’t verify the result");
  expect(node.querySelector("textarea")).toBeNull();
  expect(node.querySelector("input")!.value).toBe(watch);
  expect(node.querySelector<HTMLInputElement>("[type=datetime-local]")!.value).not.toBe("");
  expect(button("Save draft").disabled).toBe(true);
  change("select", "cover");
  change("input", "Watch proofs");
  change("input[type=datetime-local]", "2035-01-01T13:45");
  // A repeated tap must not overwrite the saved custom check with the run template.
  await click(watch);
  expect(button(watch).getAttribute("aria-pressed")).toBe("true");
  expect(node.querySelector<HTMLInputElement>("[type=datetime-local]")!.value).toBe("2035-01-01T13:45");
  await click("Custom version check");
  expect(node.querySelector("textarea")!.value).toBe("Custom proof");
  expect(node.querySelector<HTMLInputElement>("label:nth-of-type(3) input")!.value).toBe("r5");
  await click(watch);
  expect(mutate).not.toHaveBeenCalled();
  mutate.mockResolvedValue({ status: "saved", requestId: "draft" });
  await click("Save draft");
  expect(mutate).toHaveBeenCalledTimes(1);
  expect(mutate).toHaveBeenCalledWith({ op: "saveDuty", duty: { projectId: "issue", sourceId: "cover", title: "Watch proofs", ...runCheck, freshnessMs: 86400000, expiresAtMs: Date.parse("2035-01-01T13:45") } }, expect.any(String));
  expect(desk.back).toHaveBeenCalledOnce();
});

it("never silently falls back to a custom check on old hosts or missing/ambiguous membership", async () => {
  delete data.runHealth;
  form();
  expect(button(watch)).toBeUndefined();
  expect(node.querySelector("textarea")).not.toBeNull();
  data.runHealth = true;
  form();
  await click(watch);
  change("select", "cover");
  data.projects[1]!.sessionIds.push("cover");
  form();
  expect(button("Save draft").disabled).toBe(true);
  expect(node.textContent).toContain("Refresh and check");
  data.projects[1]!.sessionIds.pop();
  delete data.runHealth;
  form();
  expect(button(watch).disabled).toBe(true);
  expect(button("Save draft").disabled).toBe(true);
  expect(node.textContent).toContain("Update the work computer");
  Object.assign(data.duties[0]!, runCheck, { state: "paused" });
  detail();
  expect(button("Resume").disabled).toBe(true);
  expect(button("End").disabled).toBe(false);
  expect(mutate).not.toHaveBeenCalled();
});

it("explains missing reports and opens only the unique source of the unresolved incident", async () => {
  const duty = data.duties[0]!;
  Object.assign(duty, runCheck, { health: "healthy", coverage: "missing" });
  data.incidents = [{ id: "i", dutyId: duty.id, evidence: "Stopped", openedAtMs: 10 }];
  detail();
  expect(node.textContent).toContain("No current report");
  expect(node.textContent).not.toContain("No run error reported");
  expect(node.textContent).toContain("Stopped");
  expect(node.textContent).toContain("pending permissions");
  const source = () => node.querySelector<HTMLButtonElement>(".cc-source")!;
  expect(source().textContent).toContain("Investigate in conversation");
  await act(async () => source().click());
  expect(desk.conversation).toHaveBeenCalledWith(duty.sourceId, source());
  data.sessions.push({ ...data.sessions.find(s => s.id === duty.sourceId)! });
  detail();
  expect(source().disabled).toBe(true);
  expect(button("Pause").disabled).toBe(false);
  expect(mutate).not.toHaveBeenCalled();
});

it("confirms the monitored source before activation and never calls a clean run a verified delivery", async () => {
  const duty = data.duties[0]!;
  Object.assign(duty, runCheck, { state: "draft" });
  detail();
  await click("Activate");
  expect(node.textContent).toContain("Merchant app · Watch for run errors");
  expect(mutate).not.toHaveBeenCalled();
  await click("Confirm: Activate");
  expect(mutate).toHaveBeenCalledWith({ op: "controlDuty", action: "activate", id: duty.id, revision: duty.revision });
  Object.assign(duty, { state: "active", coverage: "fresh", health: "healthy", evidence: "Run completed" });
  detail();
  expect(node.textContent).toContain("No run error reported");
  expect(node.textContent).not.toContain(runCheck.check);
  act(() => root.render(<DutyList desk={desk} duties={[duty]} />));
  expect(node.textContent).toContain("No run error reported");
});

it("retains the exact source and revision on a refused edit and blocks duplicate pending saves", async () => {
  const duty = data.duties[0]!;
  Object.assign(duty, runCheck);
  detail();
  await click("Custom version check");
  expect(node.querySelector("textarea")!.value).toBe("");
  await click(watch);
  change("input[type=datetime-local]", "2035-01-01T13:45");
  mutate.mockResolvedValue({ status: "rejected", requestId: "save" });
  await click("Save draft");
  const [command] = mutate.mock.calls[0]!;
  expect(command).toMatchObject({ op: "saveDuty", duty: { ...runCheck, sourceId: duty.sourceId, revision: duty.revision, id: duty.id } });
  expect(desk.back).not.toHaveBeenCalled();
  desk.board.book.reserve(command, "outstanding");
  detail();
  expect(button("Save draft").disabled).toBe(true);
  expect(button(watch).getAttribute("aria-pressed")).toBe("true");
});

it("keeps an all-zero comparison legible without suggesting a winner", async () => {
  const question = data.sessions[0]!.question!;
  for (const row of question.brief!.series)
    Object.assign(row, { fixed: 0, each: 0, totals: [0, 0, 0] });
  await i18n.changeLanguage("zh");
  act(() => root.render(<Estimate question={question} />));
  expect(node.textContent).toContain("并列最低: Mountain mist / Dusk · 0 CNY");
  expect(node.querySelector<HTMLElement>(".cc-track span")!.style.width).toBe("0%");
  expect(node.textContent).not.toContain("比次低方案少");
});

it("compares each total with the minimum, preserves ties, exposes the author’s source and ignores malformed totals", async () => {
  const question: CouncilQuestion = data.sessions[0]!.question!;
  question.options.push({ id: "c", label: "Third" });
  question.brief!.series.push({ id: "c", fixed: 20, each: 6, totals: [620, 1820, 3620] });
  const show = () => act(() => root.render(<Estimate question={question} />));
  show();
  const summary = () => node.querySelector("[role=status]")!.textContent;
  expect(summary()).toContain("Copies 100 · Tied for lowest: Mountain mist / Third · 620 CNY");
  expect(node.textContent).toContain("280 CNY above lowest");
  expect(node.textContent).toContain(question.brief!.source);
  expect(node.textContent).toContain("not independently verified");
  await click("600");
  show();
  expect(button("600").getAttribute("aria-pressed")).toBe("true");
  expect(summary()).toContain("Copies 600 · Lowest estimate: Dusk · 720 CNY less");
  expect(node.textContent).toContain("1,220 CNY above lowest");
  expect(node.textContent).toContain("600 + 600 × 3 CNY");
  question.brief!.series[0]!.totals[0] = 0;
  show();
  expect(node.childElementCount).toBe(0);
});
