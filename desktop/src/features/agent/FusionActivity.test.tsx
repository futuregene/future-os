// @vitest-environment jsdom
import type { AgentActivityItem, FusionDiscussion, FusionExecutionReport, FusionStep } from "@future-os/thread-projection";
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import fixture from "../../../../scripts/screenshots/fixtures/fusion.json";
import { onFutureEvent } from "../../lib/futureEvents";
import { FusionActivity } from "./FusionActivity";

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: mocks.invoke }));

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let container: HTMLDivElement;

beforeEach(() => {
  mocks.invoke.mockReset();
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.useRealTimers();
});

/** The fixture is a real, completed three-model discussion; each case reshapes it. */
function discussion(): FusionDiscussion {
  return JSON.parse(JSON.stringify(fixture.discussion)) as FusionDiscussion;
}

function step(over: Partial<FusionStep> & Pick<FusionStep, "id" | "phase" | "participant" | "model">): FusionStep {
  const base = discussion().steps![0]!;
  return { ...base, attempt: 0, status: "completed", output: "", ...over };
}

function report(over: Partial<FusionExecutionReport> = {}): FusionExecutionReport {
  return {
    version: 1,
    strategy: "panel",
    completed_phases: [],
    skipped_phases: [],
    analysis_participants: [],
    review_participants: [],
    degradations: [],
    available_results: [],
    ...over,
  };
}

function configuration(models: string[], moderator = models[0]!): NonNullable<NonNullable<FusionDiscussion["run"]>["configuration"]> {
  return {
    version: 3,
    step_timeout_secs: 300,
    run_timeout_secs: 900,
    moderator: { model: moderator, thinking_level: "medium" },
    panel: models.map(model => ({ model, thinking_level: "medium" })),
  };
}

function item(over: Partial<AgentActivityItem> = {}): AgentActivityItem {
  return { id: "call-1", kind: "fusion", status: "running", ...over } as AgentActivityItem;
}

type Props = Parameters<typeof FusionActivity>[0];

async function render(props: Props) {
  await act(async () => root.render(<FusionActivity {...props} />));
}

async function expand() {
  const toggle = container.querySelector<HTMLButtonElement>("[aria-expanded]");
  expect(toggle, "the collapsed row must carry its expanded state").toBeTruthy();
  await act(async () => toggle!.click());
}

function text() {
  return container.textContent ?? "";
}

function progressbar() {
  const bar = container.querySelector<HTMLElement>("[role=progressbar]");
  expect(bar, "the row must show stage progress").toBeTruthy();
  return bar!;
}

function modelRows() {
  return [...container.querySelectorAll("[data-testid=fusion-models] [role=img]")].map(row => row.getAttribute("aria-label"));
}

it("names the parent task it cannot find instead of reading another run", async () => {
  await render({ item: item() });
  expect(mocks.invoke, "a row without a parent run must not ask this host for a discussion").not.toHaveBeenCalled();
  await expand();
  expect(text(), "the row must say the status is unavailable").toContain("Discussion status is temporarily unavailable");
  expect(text(), "no detail link is offered for a discussion that has no parent run").not.toContain("View discussion details");
});

it("reads the discussion from the parent run and expands to its resolved stages", async () => {
  const data = discussion();
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item(), runId: "r1" });
  expect(mocks.invoke).toHaveBeenCalledWith("get_fusion", { runId: "r1", toolCallId: "call-1", fusion: true });
  expect(progressbar().getAttribute("aria-valuenow"), "a completed discussion reads stage 4 of 4").toBe("4");
  expect(progressbar().getAttribute("aria-valuetext")).toBe("Discussion complete");
  expect(container.querySelector("[data-testid=fusion-topic]"), "a collapsed row shows no topic").toBeNull();
  await expand();
  expect(container.querySelector("[data-testid=fusion-topic]")?.textContent).toBe(data.run!.input.question);
  expect(modelRows(), "a completed discussion draws no in-flight roster").toEqual([]);
  expect(text()).toContain("View discussion details");
});

it("reads a remote discussion through the resolver without asking this host", async () => {
  const data = discussion();
  const resolveTarget = vi.fn(async () => JSON.stringify(data));
  await render({ item: item(), runId: "r1", resolveTarget });
  expect(resolveTarget).toHaveBeenCalledWith({ runId: "r1", toolCallId: "call-1", fusion: true });
  expect(mocks.invoke, "a remote parent is never read from the local host").not.toHaveBeenCalled();
  await expand();
  expect(container.querySelector("[data-testid=fusion-topic]")?.textContent).toBe(data.run!.input.question);
});

it("refuses a discussion the host cannot resolve instead of retrying locally", async () => {
  const resolveTarget = vi.fn(async () => null);
  await render({ item: item(), runId: "r1", resolveTarget });
  expect(resolveTarget).toHaveBeenCalledTimes(1);
  expect(mocks.invoke, "an unresolvable remote parent must not fall back to a local read").not.toHaveBeenCalled();
  await expand();
  expect(text()).toContain("Discussion status is temporarily unavailable");
});

it("keeps a failed run's semantic notices and its retained material visible", async () => {
  const data = discussion();
  data.run!.status = "failed";
  data.run!.completeness = "partial";
  data.run!.report = report({
    degradations: [{ code: "participant_failed", phase: "analyzing", participant: "P2" }],
    available_results: [{ step_id: "analyzing-P1", phase: "analyzing", participant: "P1", model: "future/deepseek-flash", text: "kept", truncated: false }],
  });
  data.steps = [step({ id: "analyzing-P1", phase: "analyzing", participant: "P1", model: "future/deepseek-flash" })];
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item({ status: "failed" }), runId: "r1" });
  await expand();
  expect(text(), "the failed run must say why it is incomplete").toContain("Some models did not finish; continuing with valid results.");
  expect(text()).toContain("No synthesized conclusion was produced.");
  expect(text()).toContain("Existing analyses and degradation reasons were preserved for review.");
  expect(text(), "a run with notices does not need the generic partial line").not.toContain("Some models did not complete the discussion");
});

it("says a partial run may be incomplete when it carries no finer notice", async () => {
  const data = discussion();
  data.run!.status = "interrupted";
  data.run!.completeness = "partial";
  data.run!.phase = "reviewing";
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item({ status: "interrupted" }), runId: "r1" });
  await expand();
  expect(text()).toContain("Some models did not complete the discussion");
  expect(progressbar().getAttribute("aria-valuetext"), "an interrupted run's stage label is the state, not a phase").toBe("Discussion interrupted");
});

it("draws only the moderator while the issue map is being assembled", async () => {
  const data = discussion();
  data.run!.status = "running";
  data.run!.phase = "issue_mapping";
  data.run!.configuration = configuration(["future/deepseek-flash", "future/glm-5.3-flash", "future/qwen3.7-plus"], "future/deepseek-flash");
  data.steps = [step({ id: "issue_mapping-moderator", phase: "issue_mapping", participant: "moderator", model: "future/deepseek-flash", status: "running" })];
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item(), runId: "r1" });
  await expand();
  expect(modelRows(), "mapping is the moderator's stage alone").toEqual(["Thinking"]);
  expect(text()).toContain("Moderator · DeepSeek Flash · Mapping issues");
  expect(text(), "participants do not appear while the moderator maps").not.toContain("Participant 2");
});

it("draws only the participants while they think and review", async () => {
  const data = discussion();
  data.run!.status = "running";
  data.run!.phase = "analyzing";
  data.run!.configuration = configuration(["future/deepseek-flash", "future/glm-5.3-flash", "future/qwen3.7-plus"]);
  data.steps = [
    step({ id: "analyzing-P1", phase: "analyzing", participant: "P1", model: "future/deepseek-flash", status: "running" }),
    step({ id: "analyzing-P2", phase: "analyzing", participant: "P2", model: "future/glm-5.3-flash", status: "completed" }),
    step({ id: "analyzing-P3", phase: "analyzing", participant: "P3", model: "future/qwen3.7-plus", status: "failed", failure_kind: "timeout" }),
  ];
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item(), runId: "r1" });
  await expand();
  expect(modelRows(), "each participant reports its own state").toEqual(["Thinking", "Thinking complete", "Timed out"]);
  expect(text()).toContain("Participant 1 · DeepSeek Flash · Independent thinking");
  expect(text(), "the moderator's slot is not part of a participant stage").not.toContain("Moderator ·");
});

it("narrows a configuration-less discussion by the steps that name its roles", async () => {
  const data = discussion();
  data.run!.status = "running";
  data.run!.phase = "reviewing";
  data.run!.configuration = null;
  data.steps = [
    step({ id: "reviewing-P1", phase: "reviewing", participant: "P1", model: "future/deepseek-flash" }),
    step({ id: "reviewing-P2", phase: "reviewing", participant: "P2", model: "future/glm-5.3-flash" }),
  ];
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item(), runId: "r1" });
  await expand();
  // Without a configuration the roster is derived from the steps, so only the two
  // participants that actually produced a review are drawn.
  expect(modelRows()).toEqual(["Thinking complete", "Thinking complete"]);
  expect(text(), "identification comes from the steps, not from a slot number").toContain("DeepSeek Flash · Cross discussion");
  expect(text()).not.toContain("Participant 1 ·");
});

it("reports the moderator's unreported turn as failed while the run is alive", async () => {
  const data = discussion();
  data.run!.status = "running";
  data.run!.phase = "synthesizing";
  data.run!.configuration = configuration(["future/deepseek-flash", "future/glm-5.3-flash"]);
  data.steps = [step({ id: "synthesizing-moderator", phase: "synthesizing", participant: "moderator", model: "future/deepseek-flash", status: "interrupted" })];
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item(), runId: "r1" });
  await expand();
  expect(modelRows(), "a moderator that never reported is a failure, not a pause").toEqual(["Thinking failed"]);
});

it("names every terminal state a participant can report", async () => {
  const data = discussion();
  data.run!.status = "cancelled";
  data.run!.phase = "reviewing";
  const models = ["future/a", "future/b", "future/c", "future/d"];
  data.run!.configuration = configuration(models);
  data.steps = [
    step({ id: "reviewing-P1", phase: "reviewing", participant: "P1", model: "future/a", status: "cancelled" }),
    step({ id: "reviewing-P2", phase: "reviewing", participant: "P2", model: "future/b", status: "skipped" }),
    step({ id: "reviewing-P3", phase: "reviewing", participant: "P3", model: "future/c", status: "failed", failure_kind: "output_limit" }),
    step({ id: "reviewing-P4", phase: "reviewing", participant: "P4", model: "future/d", status: "completed", report_quality: { validation_errors: ["truncated"], source_run_id: "r1" } }),
  ];
  mocks.invoke.mockResolvedValue(data);
  await render({ item: item({ status: "interrupted" }), runId: "r1" });
  await expand();
  expect(modelRows()).toEqual(["Stopped", "Skipped", "Output limit reached", "Partially complete"]);
});

it("retries a failed read when the panel is opened", async () => {
  const data = discussion();
  mocks.invoke.mockRejectedValueOnce(new Error("ipc down"));
  mocks.invoke.mockResolvedValueOnce(data);
  await render({ item: item(), runId: "r1" });
  expect(mocks.invoke, "the first read failed before the panel opened").toHaveBeenCalledTimes(1);
  await expand();
  expect(mocks.invoke, "opening a failed panel retries the read").toHaveBeenCalledTimes(2);
  expect(container.querySelector("[data-testid=fusion-topic]")?.textContent).toBe(data.run!.input.question);
  expect(text()).not.toContain("Discussion status is temporarily unavailable");
});

it("publishes the discussion detail with the parent it belongs to", async () => {
  mocks.invoke.mockResolvedValue(discussion());
  const events: { runId: string; toolCallId: string; status?: string }[] = [];
  const off = onFutureEvent("inspect-fusion", detail => void events.push(detail));
  try {
    await render({ item: item(), runId: "r1" });
    await expand();
    const open = [...container.querySelectorAll("button")].find(button => button.textContent === "View discussion details");
    expect(open, "an expanded discussion offers its detail view").toBeTruthy();
    await act(async () => open!.click());
    expect(events).toEqual([{ runId: "r1", toolCallId: "call-1", status: "running", resolveTarget: undefined }]);
  }
  finally {
    off();
  }
});

it("polls while the discussion is in flight and stops once it is terminal", async () => {
  vi.useFakeTimers();
  const running = discussion();
  running.run!.status = "running";
  running.run!.phase = "reviewing";
  running.run!.result = null;
  const finished = discussion();
  mocks.invoke.mockResolvedValueOnce(running).mockResolvedValue(finished);
  await render({ item: item(), runId: "r1" });
  expect(mocks.invoke).toHaveBeenCalledTimes(1);
  await act(async () => {
    await vi.advanceTimersByTimeAsync(1500);
  });
  expect(mocks.invoke, "an in-flight discussion is re-read once its poll fires").toHaveBeenCalledTimes(2);
  expect(progressbar().getAttribute("aria-valuenow"), "the re-read moved the run to its final stage").toBe("4");
  await act(async () => {
    await vi.advanceTimersByTimeAsync(5000);
  });
  expect(mocks.invoke, "a terminal discussion schedules no further read").toHaveBeenCalledTimes(2);
});
