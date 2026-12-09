// @vitest-environment jsdom
import type { FusionStep } from "@future-os/thread-projection";
import type { Root } from "react-dom/client";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { FusionStepBody } from "./FusionStepBody";

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: mocks.invoke }));
vi.mock("../markdown/MarkdownContent", () => ({ MarkdownContent: ({ content }: { content: string }) => <div>{content}</div> }));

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
});

function step(over: Partial<FusionStep>): FusionStep {
  return {
    id: "s1",
    phase: "reviewing",
    model: "future/deepseek-flash",
    participant: "P1",
    attempt: 0,
    input: "",
    status: "completed",
    output: "",
    session_id: "",
    agent_run_id: "",
    started_at: 0,
    usage: null,
    transcript: "",
    next_offset: 0,
    total_bytes: 0,
    ...over,
  };
}

async function render(target: FusionStep) {
  mocks.invoke.mockResolvedValue(target);
  await act(async () => root.render(<FusionStepBody step={target} runId="r1" toolCallId="t1" />));
}

function output() {
  return container.querySelector("[data-fusion-public-output]")?.textContent ?? "";
}

it("keeps a review objection in the public report", async () => {
  await render(step({ output: JSON.stringify({
    self_review: [{ original_quote: "Prefer SQLite", decision: "maintain", reason: "Constraints unchanged" }],
    objections: [{ participant: "P2", quote: "Concurrent writers are untested", reason: "No load evidence", effect: "State the limit" }],
  }) }));

  expect(output()).toContain("Concurrent writers are untested");
  expect(output()).toContain("No load evidence");
  expect(output()).toContain("State the limit");
});

it("drops a malformed evidence reference but keeps the well-formed neighbour", async () => {
  await render(step({ output: JSON.stringify({
    self_review: [{ original_quote: "Prefer SQLite", decision: "maintain" }],
    additions: [{ kind: "verified_fact", content: "Observed source line", evidence: [7, { source_id: "snapshot:src/main.rs", quote: "let count = 7;", sha256: "a".repeat(64), start_line: 12, end_line: 14 }] }],
  }) }));

  expect(output()).toContain("snapshot:src/main.rs:12-14");
  expect(output()).toContain("let count = 7;");
  expect(output(), "a number is not a citation").not.toContain("- 7");
  expect(output()).not.toContain("[object Object]");
});

it("accepts a plain-string consensus line and drops a shapeless one", async () => {
  await render(step({ phase: "issue_mapping", output: JSON.stringify({
    consensus: ["SQLite fits the single-machine constraint", 5, { point: "Keep offline" }],
    issues: [],
  }) }));

  expect(output()).toContain("SQLite fits the single-machine constraint");
  expect(output()).toContain("Keep offline");
  expect(output(), "a number carries no point to show").not.toContain("- 5");
});

it("drops a stance that names no participant", async () => {
  await render(step({ phase: "issue_mapping", output: JSON.stringify({
    consensus: [],
    issues: [{ topic: "Storage", stances: [{ position: "Untraceable claim" }, { participant: "P1", position: "Use SQLite" }] }],
  }) }));

  expect(output()).toContain("Use SQLite");
  expect(output(), "a stance without an author cannot be attributed").not.toContain("Untraceable claim");
});

it("says a truncated structured preview has no public response", async () => {
  await render(step({ phase: "reviewing", output: "{\"participant\": \"P1\", \"responses\": [" }));

  expect(output()).toContain("No public response yet");
});

it("falls back to the stored output when a transcript is not a message array", async () => {
  await render(step({ phase: "analyzing", transcript: "{\"roles\":[\"assistant\"]}", output: "Plain stored answer" }));

  expect(output()).toBe("Plain stored answer");
});
