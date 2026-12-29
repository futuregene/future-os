import { createElement } from "react";
import { AppState } from "react-native";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import type { FusionDiscussion } from "@future-os/thread-projection";
import type { TimelineToolRow } from "../../../../remote/types";
import { FusionToolRow } from "../FusionToolRow";

jest.mock("lucide-react-native", () => ({
  Check: () => null,
  ChevronDown: () => null,
  ChevronUp: () => null,
  Circle: () => null,
  CircleAlert: () => null,
  CircleMinus: () => null,
  CirclePause: () => null,
  CircleStop: () => null,
  CircleX: () => null,
  Clock: () => null,
  TriangleAlert: () => null,
  UserRoundGroup: () => null,
}));
jest.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, unknown>) =>
      (values ? `${key}:${JSON.stringify(values)}` : key),
  }),
}));

/**
 * A fusion discussion row.
 *
 * The row is a read projection: everything it paints comes from the status
 * document the screen resolves for the call, plus a poll while the run is not
 * terminal. These tests drive the poll's three shapes — an active app, a
 * backgrounded one, and a failed read — and the painted states they produce,
 * which is what the row exists to show.
 */
describe("FusionToolRow", () => {
  let tree: ReactTestRenderer | undefined;
  const initialState = AppState.currentState;

  beforeEach(() => {
    // The native mock does not start in the foreground, even on first mount.
    AppState.currentState = "active";
  });

  afterEach(() => {
    if (tree) act(() => tree!.unmount());
    tree = undefined;
    jest.useRealTimers();
    AppState.currentState = initialState;
    jest.restoreAllMocks();
  });

  function row(overrides: Partial<TimelineToolRow> = {}): TimelineToolRow {
    return {
      name: "fusion",
      complete: false,
      status: "running",
      toolCallId: "call_1",
      runId: "run_1",
      ...overrides,
    };
  }

  function config() {
    return {
      version: 3,
      panel: [
        { model: "future/glm-5.3-flash", thinking_level: "default" },
        { model: "future/qwen3.7-plus", thinking_level: "high" },
      ],
      moderator: { model: "future/deepseek-flash", thinking_level: "default" },
      step_timeout_secs: 60,
      run_timeout_secs: 600,
    };
  }

  function discussion(overrides: Partial<FusionDiscussion["run"]> = {}, extra: Partial<FusionDiscussion> = {}): FusionDiscussion {
    return {
      run: {
        id: "run_1",
        status: "running",
        phase: "analyzing",
        completeness: "full",
        configuration: config(),
        input: { question: "Should we ship?", goal: "", background: "", constraints: [] },
        ...overrides,
      },
      steps: [],
      events: [],
      ...extra,
    };
  }

  function render(tool: TimelineToolRow, resolveTarget?: Parameters<typeof FusionToolRow>[0]["resolveTarget"]) {
    act(() => {
      tree = create(createElement(FusionToolRow, { tool, ...(resolveTarget ? { resolveTarget } : {}) }));
    });
    return tree!;
  }

  function texts(renderer: ReactTestRenderer): string[] {
    const out: string[] = [];
    const walk = (node: unknown): void => {
      if (node == null) return;
      if (typeof node === "string") { out.push(node); return; }
      if (typeof node === "number") { out.push(String(node)); return; }
      if (Array.isArray(node)) { node.forEach(walk); return; }
      walk((node as { children?: unknown }).children);
    };
    walk(renderer.toJSON());
    return out;
  }

  function openRow(renderer: ReactTestRenderer): void {
    const header = renderer.root.findAll(node =>
      typeof node.props.onPress === "function" && typeof node.props.accessibilityLabel === "string" &&
      node.props.accessibilityLabel.startsWith("chat.fusionTitle,"))[0]!;
    act(() => {
      header.props.onPress();
    });
  }

  test("without a resolver, opening the row says the status is unavailable", () => {
    const renderer = render(row());
    expect(texts(renderer)).not.toContain("chat.fusionStatusUnavailable");
    openRow(renderer);
    expect(texts(renderer)).toContain("chat.fusionStatusUnavailable");
  });

  test("a running discussion paints its question, stages and per-model states", async () => {
    const resolveTarget = jest.fn(async () => JSON.stringify(discussion()));
    const renderer = render(row(), resolveTarget);
    await act(async () => undefined);
    expect(resolveTarget).toHaveBeenCalledWith("call_1", "run_1", {});

    openRow(renderer);
    const painted = texts(renderer);
    expect(painted).toContain("Should we ship?");
    const labels = renderer.root.findAll(node => typeof node.props.accessibilityLabel === "string").map(node => node.props.accessibilityLabel as string);
    // Analyzing/reviewing are the participants' phases: the moderator's row is
    // not painted yet, and each participant is named with its number and stage.
    expect(labels.some(label => label.startsWith("chat.fusionParticipantRole:{\"number\":1} · GLM 5.3 Flash · chat.fusionPhases.analyzing"))).toBe(true);
    expect(labels.some(label => label.startsWith("chat.fusionParticipantRole:{\"number\":2} · Qwen 3.7 Plus · chat.fusionPhases.analyzing"))).toBe(true);
    expect(labels.some(label => label.includes("chat.fusionModeratorRole"))).toBe(false);
  });

  test("the mapping and synthesis phases show the moderator instead of the panel", async () => {
    const renderer = render(row(), async () => JSON.stringify(discussion({ phase: "issue_mapping" })));
    await act(async () => undefined);
    openRow(renderer);
    const labels = renderer.root.findAll(node => typeof node.props.accessibilityLabel === "string").map(node => node.props.accessibilityLabel as string);
    expect(labels.some(label => label.startsWith("chat.fusionModeratorRole:{\"number\":null} · DeepSeek Flash · chat.fusionPhases.issue_mapping"))).toBe(true);
    expect(labels.some(label => label.includes("chat.fusionParticipantRole"))).toBe(false);
  });

  test("a document without a configuration names its models from the recorded steps", async () => {
    const withoutConfig = discussion({ configuration: null });
    withoutConfig.steps = [
      {
        id: "s1", phase: "analyzing", model: "future/glm-5.3-flash", participant: "P1", attempt: 1,
        input: "", status: "completed", output: "", session_id: "", agent_run_id: "", started_at: 1, usage: null,
      },
      {
        id: "s2", phase: "analyzing", model: "future/qwen3.7-plus", participant: "moderator", attempt: 1,
        input: "", status: "running", output: "", session_id: "", agent_run_id: "", started_at: 2, usage: null,
      },
    ];
    withoutConfig.events = [{ seq: 1, kind: "created", data: { models: ["future/glm-5.3-flash", "future/qwen3.7-plus"] }, timestamp: 1 }];
    const renderer = render(row(), async () => JSON.stringify(withoutConfig));
    await act(async () => undefined);
    openRow(renderer);
    const labels = renderer.root.findAll(node => typeof node.props.accessibilityLabel === "string").map(node => node.props.accessibilityLabel as string);
    // No role on either slot, so the fallback reads the steps: the model with a
    // participant step stays, the one whose only step is the moderator's drops.
    expect(labels.some(label => label.includes("GLM 5.3 Flash"))).toBe(true);
    expect(labels.some(label => label.includes("Qwen 3.7 Plus"))).toBe(false);
  });

  test("a completed discussion drops the model list and stops polling", async () => {
    jest.useFakeTimers();
    const resolveTarget = jest.fn(async () => JSON.stringify(discussion({ status: "completed", phase: "synthesizing" })));
    const renderer = render(row({ status: "completed" }), resolveTarget);
    await act(async () => undefined);
    openRow(renderer);
    expect(texts(renderer)).not.toContain("chat.fusionPartialNotice");
    expect(renderer.root.findAll(node => node.props.testID === "fusion-models")).toHaveLength(0);
    act(() => jest.advanceTimersByTime(5_000));
    expect(resolveTarget).toHaveBeenCalledTimes(1);
  });

  test("a partial run with no notices says so, and one with degradations names them", async () => {
    const partial = discussion({
      status: "completed",
      phase: "synthesizing",
      completeness: "partial",
      report: {
        version: 1,
        strategy: "independent",
        completed_phases: ["analyzing", "reviewing", "synthesizing"],
        skipped_phases: [],
        analysis_participants: [],
        review_participants: [],
        degradations: [],
        available_results: [],
      },
    });
    const renderer = render(row({ status: "completed" }), async () => JSON.stringify(partial));
    await act(async () => undefined);
    openRow(renderer);
    expect(texts(renderer)).toContain("chat.fusionPartialNotice");
    act(() => tree!.unmount());
    tree = undefined;

    const degraded = discussion({
      status: "failed",
      phase: "synthesizing",
      completeness: "partial",
      report: {
        version: 1,
        strategy: "independent",
        completed_phases: [],
        skipped_phases: [],
        analysis_participants: [],
        review_participants: [],
        degradations: [{ code: "moderator_failed", phase: "synthesizing" }],
        available_results: [],
      },
    });
    const failed = render(row({ status: "failed" }), async () => JSON.stringify(degraded));
    await act(async () => undefined);
    openRow(failed);
    expect(texts(failed)).toContain("chat.fusionNotices.noConclusion chat.fusionNotices.moderatorFailed");
  });

  test("a failed read retries only while the run is still running", async () => {
    jest.useFakeTimers();
    const resolveTarget = jest.fn(async () => null);
    render(row(), resolveTarget);
    await act(async () => undefined);
    expect(resolveTarget).toHaveBeenCalledTimes(1);
    // `null` is a missing document, and a running call asks again.
    await act(async () => { jest.advanceTimersByTime(3_000); });
    expect(resolveTarget).toHaveBeenCalledTimes(2);
    act(() => tree!.unmount());
    tree = undefined;

    const settled = jest.fn(async () => null);
    render(row({ status: "completed" }), settled);
    await act(async () => undefined);
    act(() => jest.advanceTimersByTime(10_000));
    expect(settled).toHaveBeenCalledTimes(1);
  });

  test("an error row asks again when it is opened", async () => {
    jest.useFakeTimers();
    const resolveTarget = jest.fn(async () => null);
    const renderer = render(row({ status: "completed" }), resolveTarget);
    await act(async () => undefined);
    // Opening while errored re-arms the effect: the reader asked for a fresh read.
    openRow(renderer);
    await act(async () => undefined);
    expect(resolveTarget).toHaveBeenCalledTimes(2);
    expect(texts(renderer)).toContain("chat.fusionStatusUnavailable");
  });

  test("a backgrounded app waits for the foreground before reading", async () => {
    jest.useFakeTimers();
    AppState.currentState = "background";
    const resolveTarget = jest.fn(async () => JSON.stringify(discussion()));
    render(row(), resolveTarget);
    await act(async () => undefined);
    expect(resolveTarget).not.toHaveBeenCalled();
    AppState.currentState = "active";
    await act(async () => { jest.advanceTimersByTime(1_500); });
    expect(resolveTarget).toHaveBeenCalledTimes(1);
  });

  test("a non-terminal document keeps polling until the run ends", async () => {
    jest.useFakeTimers();
    let status = "running";
    const resolveTarget = jest.fn(async () => JSON.stringify(discussion({ status })));
    render(row(), resolveTarget);
    await act(async () => undefined);
    expect(resolveTarget).toHaveBeenCalledTimes(1);
    await act(async () => { jest.advanceTimersByTime(1_500); });
    expect(resolveTarget).toHaveBeenCalledTimes(2);
    status = "completed";
    await act(async () => { jest.advanceTimersByTime(1_500); });
    expect(resolveTarget).toHaveBeenCalledTimes(3);
    await act(async () => { jest.advanceTimersByTime(5_000); });
    expect(resolveTarget).toHaveBeenCalledTimes(3);
  });
});
