// @vitest-environment jsdom
import type { CouncilSnapshot } from "@future-os/remote-protocol";
import { createHash, randomUUID } from "node:crypto";
import { councilTourKey } from "@future-os/remote-protocol";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import i18n from "../../i18n";
import en from "../../i18n/locales/en/council.json";
import zh from "../../i18n/locales/zh/council.json";
import { CouncilView } from "./CouncilView";
import { useCouncil } from "./useCouncil";

const ipc = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: ipc }));
let snapshot: CouncilSnapshot;
let node: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
function noop() {}
function Reader({ covered }: { covered: boolean }) {
  const council = useCouncil(true, "test", [], true);
  return <CouncilView council={council} covered={covered} onExit={noop} onOpenLocal={noop} onOpenRemote={noop} onSettings={noop} onRemote={noop} onTakeOver={async () => {}} />;
}
const render = (covered = false) => act(async () => root.render(<Reader covered={covered} />));
const find = (selector: string) => node.querySelector<HTMLButtonElement>(selector)!;
const click = (selector: string) => act(async () => find(selector).click());
const tab = "nav [data-tip=activity]";
const refresh = `button[aria-label="${en.refresh}"]`;
const running = { id: "trail", title: "Trail guide", status: "running", runId: "now", cwd: "/Users/geilige/future-os", updatedAtMs: 42 } as const;

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("crypto", { randomUUID, subtle: { digest: async (name: string, bytes: Uint8Array) => createHash(name).update(bytes).digest() } });
  await i18n.changeLanguage("en");
  localStorage.clear();
  localStorage.setItem(councilTourKey, "1");
  node = document.createElement("div");
  document.body.append(node);
  root = createRoot(node);
  snapshot = exampleCouncil("orbit", true);
  snapshot.sessions = [running];
  snapshot.entries = [];
  snapshot.duties = [];
  ipc.mockImplementation(async () => structuredClone(snapshot));
});

afterEach(async () => {
  act(() => root.unmount());
  node.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  await i18n.changeLanguage("en");
});

it("excludes live work from to-dos and history, keeping a pinned previous run in history", async () => {
  const work = { id: "work", sessionId: running.id, runId: running.runId, status: "accepted", kind: "work", pinned: true, revision: 1, title: "Active assignment", text: "draft", updatedAtMs: 42 } as const;
  snapshot.entries = [work, { ...work, kind: "result", id: "reply", sourceId: work.id, title: "Unfinished reply", status: "saved" }, { ...work, id: "old", runId: "previous", title: "Saved history" }];
  await render();
  expect(find(".cc-today [data-tip=activity]")).toBeNull();
  expect(find(".cc-board").textContent).not.toContain("Saved history");
  expect(find(".cc-board").textContent).not.toMatch(/Active assignment|Unfinished reply/);
  await click(".cc-wall-tools button");
  expect(find(".cc-grid").textContent).not.toMatch(/Trail guide|Active assignment|Unfinished reply|Saved history/);
  const filter = node.querySelector<HTMLSelectElement>(`select[aria-label="${en.filter}"]`)!;
  await act(async () => {
    filter.value = "records";
    filter.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(find(".cc-grid").textContent).not.toMatch(/Trail guide|Active assignment|Unfinished reply/);
  expect(find(".cc-grid").textContent).toContain("Saved history");
  await click(tab);
  expect(find(".cc-planet").textContent).toBe(running.title);
});

it("orbits real conversations only, separates permissions and exceptions, and restores keyboard focus after inspection", async () => {
  snapshot.sessions.push({ ...running, id: "a", status: "approval" }, { ...running, id: "b", status: "unknown" }, { ...running, id: "c", status: "failed" });
  await render();
  expect(find(tab)).not.toBeNull();
  await click(tab);
  expect(find(tab).getAttribute("aria-current")).toBe("page");
  expect(find(".cc-orbit-core b").textContent).toBe("1");
  expect(node.querySelectorAll(".cc-planet")).toHaveLength(1);
  expect(find(".cc-orbit").textContent).not.toContain(en.exceptions);
  expect(find(".cc-orbit").textContent).not.toContain(en.approvalCount.replace("{{n}}", "1"));
  expect(find(".cc-orbit").textContent).not.toContain(en.orbit.details);
  expect(node.querySelectorAll(".cc-orbit button")).toHaveLength(2);
  expect(find(".cc-orbit").textContent).not.toContain(running.runId);
  const planet = find(".cc-planet");
  planet.focus();
  await click(".cc-planet");
  expect(find(".cc-detail h1").textContent).toBe(running.title);
  expect(node.querySelector(".cc-detail select, .cc-assignment")).toBeNull();
  expect(find(".cc-detail .cc-digest").textContent).toBe(running.runId);
  expect(find(".cc-detail").textContent).not.toContain(running.cwd);
  expect(find(".cc-orbit").dataset.moving).toBe("false");
  await click(".cc-back-button");
  expect(document.activeElement).toBe(planet);
  await click("nav [data-tip=today]");
  expect(find(".cc-summary").textContent).toContain(en.exceptions);
  expect(find(".cc-summary").textContent).toContain(en.approvalCount.replace("{{n}}", "1"));
  await click(".cc-summary .cc-warn");
  expect(find(".cc-group").textContent).toContain(en.state.approval);
  expect(ipc.mock.calls.every(([, args]) => !args.input.requestId)).toBe(true);
});

it("keeps blocked controls accessible without inventing a live session or exposing interim results", async () => {
  snapshot.workControl = true;
  const work = exampleCouncil("control", true).entries[0]!;
  work.status = "accepted";
  work.pinned = true;
  work.control = { active: true, paused: false, mode: "delegate", phase: "implement", version: 1, readOnly: false, events: [], pending: { state: "blocked", atMs: 42, kind: "redirect", text: "Hold this change" } };
  snapshot.entries = [work, { ...work, control: undefined, id: "reply", kind: "result", status: "saved", sourceId: work.id, title: "In progress" }];
  snapshot.sessions = [];
  await render();
  expect(find(".cc-board").textContent).not.toContain("In progress");
  await click("nav [data-tip=results]");
  expect(find(".cc-replies")).toBeNull();
  await click(tab);
  expect(find(".cc-orbit-core b").textContent).toBe("0");
  expect(find(".cc-orbit").textContent).not.toContain(en.exceptions);
  expect(find(".cc-orbit-core button").title).toBe(en.orbit.details);
  await click(".cc-orbit-core button");
  expect(find(".cc-work-actions").textContent).toContain("Hold this change");
  expect(find("[data-action=cancelPending]")).not.toBeNull();
});

it("never claims zero on an unavailable feed and distinguishes normal paginated history from a partial read", async () => {
  await render();
  await click(tab);
  for (const state of [{ agentAvailable: false }, { agentAvailable: true, partial: true }, { partial: false, readIncomplete: true }, { readIncomplete: false, historyPage: 1 }]) {
    Object.assign(snapshot, state);
    await click(refresh);
    expect(find(".cc-orbit [role=status]").textContent).toContain(en.activityUnknown);
    expect(find(".cc-planet, .cc-orbit-core b")).toBeNull();
  }
  Object.assign(snapshot, { partial: true, moreHistory: true, historyPage: 0 });
  await click(refresh);
  expect(find(".cc-orbit-core b").textContent).toBe("1");
  snapshot.sessions = [];
  await click(refresh);
  expect(find(".cc-orbit-core b").textContent).toBe("0");
  expect(find(".cc-planet")).toBeNull();
  await act(async () => {
    await i18n.changeLanguage("zh");
  });
  expect(find(tab).textContent).toBe(zh.orbit.tab);
  expect(find(".cc-orbit").textContent).toContain(zh.orbit.empty);
});

it("counts only verified parent conversations and never falls back to stale child flags", async () => {
  snapshot.sessions = [{ ...running, status: "completed" }, ...Array.from({ length: 9 }, (_, i) => ({ ...running, id: `part-${i}`, title: `Child ${i}` }))];
  snapshot.runningSessionIds = [running.id];
  await render();
  await click(tab);
  expect(find(".cc-orbit-core b").textContent).toBe("1");
  expect(find(".cc-planet").textContent).toBe(running.title);
  expect(find(".cc-orbit-more")).toBeNull();
  await click(".cc-planet");
  expect(find(".cc-detail h1").textContent).toBe(running.title);
  await click(".cc-back-button");
  snapshot.runningSessionIds = [];
  await click(refresh);
  expect(find(".cc-orbit-core b").textContent).toBe("0");
  expect(find(".cc-planet")).toBeNull();
  snapshot.runningIncomplete = true;
  await click(refresh);
  expect(find(".cc-orbit-core b")).toBeNull();
  expect(find(".cc-orbit").textContent).toContain(en.activityUnknown);
});

it.each([6, 8, 9, 17])("shows all %i sessions as planets in tracks of at most eight", async (count) => {
  snapshot.sessions = Array.from({ length: count }, (_, i) => ({ ...running, id: `job-${i}`, title: `Job ${i}` }));
  await render();
  await click(tab);
  expect(find(".cc-orbit-core b").textContent).toBe(String(count));
  expect(node.querySelectorAll(".cc-planet")).toHaveLength(count);
  const tracks = node.querySelectorAll(".cc-orbit-track");
  expect(tracks).toHaveLength(Math.ceil(count / 8));
  for (const track of tracks) {
    const planets = track.querySelectorAll<HTMLButtonElement>(".cc-planet");
    expect(planets.length).toBeLessThanOrEqual(8);
    expect(new Set(Array.from(planets, p => p.style.animationDelay)).size).toBe(planets.length);
  }
  await click(".cc-orbit-track:last-child .cc-planet:last-child");
  expect(find(".cc-detail h1").textContent).toBe(`Job ${count - 1}`);
});

it("retains every session and pauses while covered, hidden or blurred", async () => {
  const focus = vi.spyOn(document, "hasFocus").mockReturnValue(true);
  snapshot.sessions.push(...Array.from({ length: 8 }, (_, index) => ({ ...running, id: String(index), title: index ? `Task ${index}` : "" })));
  await render();
  await click(tab);
  const scene = find(".cc-orbit");
  expect(find(".cc-orbit-core b").textContent).toBe("9");
  expect(node.querySelectorAll(".cc-planet")).toHaveLength(9);
  expect(find(".cc-orbit-more")).toBeNull();
  expect(scene.dataset.moving).toBe("true");
  await render(true);
  expect(scene.dataset.moving).toBe("false");
  await render();
  focus.mockReturnValue(false);
  act(() => {
    window.dispatchEvent(new Event("blur"));
  });
  expect(scene.dataset.moving).toBe("false");
  focus.mockReturnValue(true);
  act(() => {
    window.dispatchEvent(new Event("focus"));
  });
  expect(scene.dataset.moving).toBe("true");
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(scene.dataset.moving).toBe("false");
  hidden.mockReturnValue(false);
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
  expect(scene.dataset.moving).toBe("true");
  await click(".cc-planet[title=\"Task 3\"]");
  expect(find(".cc-detail h1").textContent).toBe("Task 3");
});

it("uses the active app accent rather than a separate green palette for actions and running", async () => {
  const fs = await import("node:fs/promises");
  const css = await fs.readFile("src/features/council/council.css", "utf8");
  const runningCss = await fs.readFile("src/features/council/running.css", "utf8");
  const globals = await fs.readFile("src/styles/globals.css", "utf8");
  const accent = globals.match(/--color-accent:\s*(#[0-9a-fA-F]{6})/)?.[1];
  expect(accent).toBeTruthy();
  expect(css).toContain("--cc-action: var(--color-accent-fill)");
  expect(css).toContain("--cc-jade: var(--color-accent)");
  expect(css).not.toContain("--cc-serif");
  expect(runningCss).not.toContain("var(--cc-jade)");
  expect(runningCss).not.toContain("var(--cc-vermilion)");
  const theme = globals;
  const dark = theme.slice(theme.indexOf(":root.dark {"), theme.indexOf(":root.dark {") + 4500);
  expect(dark).toContain("--color-accent:");
  expect(theme).toContain("--color-success: #15803d");
  expect(css).toMatch(/--cc-paper: var\(--color-surface\)/);
  expect(css).not.toContain(".dark .cc {");
});
