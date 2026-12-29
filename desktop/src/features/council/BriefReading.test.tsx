// @vitest-environment jsdom
import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import { createHash, randomUUID } from "node:crypto";
import { councilTourKey } from "@future-os/remote-protocol";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { exampleCouncil } from "../../../shot/mock/council";
import i18n from "../../i18n";
import en from "../../i18n/locales/en/council.json";
import zh from "../../i18n/locales/zh/council.json";
import { formatDateTime } from "../../lib/date";
import { CouncilView } from "./CouncilView";
import { useCouncil } from "./useCouncil";

const ipc = vi.hoisted(() => vi.fn());
vi.mock("../../integrations/tauri/invoke", () => ({ invokeCommand: ipc }));
const open = vi.fn();
function noop() {}
let view: CouncilSnapshot;
let requests: CouncilRequest[];
let node: HTMLDivElement;
let root: ReturnType<typeof createRoot>;
let board: ReturnType<typeof useCouncil>;
const observers: Cards[] = [];
function latest() {
  return observers[observers.length - 1]!;
}

// The browser may deliver an entry after disconnect, including after React
// reused a button for a different run. Retain the callback to exercise that race.
class Cards {
  targets = new Set<Element>();
  callback: IntersectionObserverCallback;
  constructor(callback: IntersectionObserverCallback) {
    this.callback = callback;
    observers.push(this);
  }

  observe = (card: Element) => this.targets.add(card);
  unobserve = (card: Element) => this.targets.delete(card);
  disconnect = vi.fn(() => this.targets.clear());
  show(target: Element, ratio = 1) {
    act(() => this.callback([{ target, isIntersecting: ratio > 0, intersectionRatio: ratio } as IntersectionObserverEntry], this as unknown as IntersectionObserver));
  }
}

interface Props { parked?: boolean; covered?: boolean; identity?: string; withoutSyncTime?: boolean }
function Reader({ parked, covered, identity = "test", withoutSyncTime }: Props) {
  board = useCouncil(true, identity, [], true);
  const council = withoutSyncTime ? { ...board, at: undefined } : board;
  return <CouncilView council={council} covered={covered} parked={parked} onSettings={noop} onRemote={noop} onExit={noop} onTakeOver={async () => {}} onOpenLocal={open} onOpenRemote={open} />;
}
const render = (props: Props = {}) => act(async () => root.render(<Reader {...props} />));
const element = (selector: string) => node.querySelector<HTMLButtonElement>(selector)!;
const button = (label: string) => [...node.querySelectorAll("button")].find(b => !b.closest("[hidden]") && b.textContent?.trim() === label)!;
const click = (label: string) => act(async () => button(label).click());
const tap = (selector: string) => act(async () => element(selector).click());
const refresh = () => act(async () => board.refresh());
const mutations = () => requests.filter(request => "requestId" in request);
function filter(value: string) {
  const select = node.querySelector<HTMLSelectElement>(".cc-filters select[aria-label=Filter]")!;
  act(() => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("IntersectionObserver", Cards);
  vi.stubGlobal("crypto", { randomUUID, subtle: { digest: async (name: string, bytes: Uint8Array) => createHash(name).update(bytes).digest() } });
  await i18n.changeLanguage("en");
  node = document.createElement("div");
  document.body.append(node);
  root = createRoot(node);
  observers.length = 0;
  localStorage.clear();
  localStorage.setItem(councilTourKey, "1");
  requests = [];
  view = exampleCouncil("reader", true);
  view.historyPage = 0;
  view.briefKeys = ["cover-1", "search-1"];
  view.sessions[0]!.briefKey = "cover-1";
  view.sessions[1]!.briefKey = "search-1";
  ipc.mockImplementation(async (command, { input }: { input: CouncilRequest } = { input: { op: "status" } }) => {
    if (command === "list_threads")
      return [{ id: "mirror", agentSessionId: "ridge", status: "active" }];
    expect(command).toBe("council_request");
    requests.push(input);
    const snapshot = structuredClone(view);
    if (input.op === "snapshot" && snapshot.historyPage !== undefined) {
      snapshot.historyPage = input.historyPage ?? 0;
      if (snapshot.historyPage)
        snapshot.moreHistory = false;
    }
    if ("requestId" in input)
      snapshot.receipt = { requestId: input.requestId, status: "saved" };
    return snapshot;
  });
});

afterEach(async () => {
  act(() => root.unmount());
  node.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  await i18n.changeLanguage("en");
});

it("only acknowledges exposed cards, not offscreen or hidden matches, and lets the reader explicitly clear filtered briefs", async () => {
  view.sessions.push({ ...view.sessions[1]!, id: "more", briefKey: "more-1" });
  view.briefKeys!.push("more-1");
  await render();
  expect(board.book?.seen).toEqual([]);
  const first = element(".cc-task");
  expect(latest().targets.size).toBe(3);
  expect(latest().targets.has(element("[data-brief-key=more-1]"))).toBe(true);
  latest().show(first, 0);
  latest().show(first, 0.01);
  expect(board.newBriefs).toBe(true);
  expect(board.book?.seen).toEqual([]);
  latest().show(first);
  expect(board.book?.seen).toEqual(["search-1"]);
  expect(latest().targets.has(first)).toBe(false);
  await click(en.all);
  const beforeFilter = latest();
  const hidden = element("[data-brief-key='more-1']");
  filter("invite");
  expect(beforeFilter.disconnect).toHaveBeenCalledOnce();
  beforeFilter.show(hidden);
  expect([...latest().targets]).toEqual([element(".cc-tile")]);
  latest().show(element(".cc-tile"));
  expect(board.book?.seen).toEqual(["cover-1", "search-1"]);
  expect(board.newBriefs).toBe(true);
  await tap(".cc-mark-all");
  expect(board.newBriefs).toBe(false);
  expect(element(".cc-mark-all")).toBeNull();
  expect(mutations()).toEqual([]);
});

it("ignores a mark-all click racing with backgrounding and never re-observes acknowledged cards on refresh", async () => {
  await render();
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  await tap(".cc-mark-all");
  expect(board.book?.seen).toEqual([]);
  expect(board.newBriefs).toBe(true);
  hidden.mockReturnValue(false);
  await tap(".cc-mark-all");
  const count = observers.length;
  await refresh();
  expect(observers).toHaveLength(count);
  expect(board.newBriefs).toBe(false);
  expect(element(".cc-mark-all")).toBeNull();
  expect(mutations()).toEqual([]);
});

it("drops delayed intersections across detail, guide, parking, visibility, settings, new runs and account changes", async () => {
  await render();
  const first = element(".cc-task");
  const original = latest();
  await tap(".cc-task");
  original.show(first);
  expect(board.book?.seen).toEqual([]);
  await click(en.back);
  const guide = latest();
  await tap(".cc-tools button[aria-label='Council guide']");
  guide.show(first);
  expect(board.book?.seen).toEqual([]);
  await click(en.tour.skip);
  for (const props of [{ parked: true }, { covered: true }]) {
    const last = latest();
    await render(props);
    last.show(first);
    expect(element(".cc-mark-all")).toBeNull();
    await render();
  }
  const settings = latest();
  await act(async () => board.setSettings(true));
  settings.show(first);
  await act(async () => board.setSettings(false));
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  latest().show(first);
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
  hidden.mockReturnValue(false);
  act(() => {
    document.dispatchEvent(new Event("visibilitychange"));
  });
  const previous = latest();
  view.sessions[1]!.briefKey = "search-2";
  view.briefKeys = ["search-2"];
  await refresh();
  previous.show(first);
  const stale = latest();
  const oldBook = board.book;
  await render({ identity: "other" });
  stale.show(first);
  expect(oldBook?.seen).toEqual([]);
  expect(board.book).not.toBe(oldBook);
  expect(board.book?.seen).toEqual([]);
  latest().show(element(".cc-task"));
  expect(board.book?.seen).toEqual(["search-2"]);
  expect(mutations()).toEqual([]);
});

it("ignores unmapped, unadvertised, deferred and non-question cards and never falls back to auto-clear without an observer", async () => {
  view.attention = [{ sessionId: "cover", questionId: "cover-v2", untilMs: Date.now() + 3600000 }];
  view.sessions[2]!.briefKey = "inactive";
  view.briefKeys = ["cover-1", "inactive", "unmapped"];
  await render();
  await click(en.all);
  expect(latest().targets.size).toBe(0);
  expect(board.book?.seen).toEqual([]);
  vi.stubGlobal("IntersectionObserver", undefined);
  view.briefKeys = ["search-1"];
  await refresh();
  expect(board.newBriefs).toBe(true);
  await tap(".cc-mark-all");
  expect(board.book?.seen).toEqual(["search-1"]);
});

it("keeps real deadlines ahead of invitations even in a partial snapshot and links only same-project sent records", async () => {
  view.partial = true;
  view.attention = [{ sessionId: "cover", questionId: "cover-v2", untilMs: 0, dueMs: Date.now() + 60_000 }];
  const record = { id: "reply", title: "Pick a layout", updatedAtMs: 10, status: "sent", sessionId: "ridge", questionId: "previous", projectId: "issue", execute: true, model: "example", label: "Compact" } as const;
  view.briefReviews = [
    { ...record, id: "earlier", updatedAtMs: 5, execute: false },
    record,
    { ...record, id: "manual", title: "Human reply", status: "answered" },
    { ...record, id: "pending", title: "Still pending", status: "queued" },
    { ...record, id: "other", title: "Moved", projectId: "store" },
    { ...record, id: "missing", title: "Archived", sessionId: "missing" },
  ];
  await render();
  expect(element(".cc-status").textContent).toContain(en.partial);
  const time = formatDateTime(new Date(view.attention[0]!.dueMs!).toISOString(), "en");
  expect(element(".cc-today h1")).toBeNull();
  expect(element(".cc-today").textContent).not.toContain(time);
  expect(element(".cc-task .cc-due").textContent).toBe(en.cards.due.replace("{{time}}", time));
  expect(element(".cc-task").textContent).toContain(view.sessions[0]!.question!.title);
  expect(element(".cc-handled article").textContent).toContain(en.daily.accepted);
  expect(element(".cc-handled").hasAttribute("open")).toBe(false);
  await tap(".cc-handled summary");
  expect(element(".cc-handled article:last-child").textContent).toContain(en.daily.sent);
  expect(element(".cc-handled").textContent).toContain("Compact");
  expect(element(".cc-handled").textContent).not.toMatch(/Moved|Archived|Human reply|Still pending|Completed/);
  await tap(".cc-handled .cc-source");
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ agentSessionId: "ridge" }));
  view.attention[0]!.dueMs = 10;
  await refresh();
  expect(element(".cc-today h1")).toBeNull();
  expect(element(".cc-task .cc-due").textContent).toContain(formatDateTime(new Date(10).toISOString(), "en"));
  view.attention = [];
  await refresh();
  expect(element(".cc-summary").textContent).toContain(en.decisionCount.replace("{{n}}", "1"));
  view.sessions[1]!.status = "idle";
  await refresh();
  expect(element(".cc-summary").textContent).toContain(en.inviteCount.replace("{{n}}", "1"));
  view.sessions[0]!.status = "idle";
  await refresh();
  expect(mutations()).toEqual([]);
});

it("shows the host deadline without declaring it overdue when the snapshot has no sync time", async () => {
  const dueMs = Date.UTC(2020, 5, 1, 12);
  view.attention = [{ sessionId: "search", questionId: "search-v5", untilMs: 0, dueMs }];
  await render({ withoutSyncTime: true });
  const time = formatDateTime(new Date(dueMs).toISOString(), "en");
  expect(element(".cc-today h1")).toBeNull();
  expect(element(".cc-today").textContent).not.toContain(time);
  expect(element(".cc-task .cc-due").textContent).toBe(en.cards.due.replace("{{time}}", time));
  await render();
  expect(element(".cc-today h1")).toBeNull();
  expect(element(".cc-task .cc-due").textContent).toBe(en.cards.due.replace("{{time}}", time));
  expect(mutations()).toEqual([]);
});

it("keeps a queued auto-reply separate from a decision, receipt or delivery and still opens the original brief", async () => {
  await i18n.changeLanguage("zh");
  const session = view.sessions[1]!;
  view.sessions = [session];
  view.briefReviews = [{ id: "queue", status: "queued", sessionId: session.id, projectId: "store", questionId: session.question!.id, model: "example", execute: true, title: session.question!.title, updatedAtMs: 42 }];
  await render();
  expect(element(".cc-today h1")).toBeNull();
  expect(element(".cc-automatic details").hasAttribute("open")).toBe(false);
  expect(element(".cc-automatic summary").textContent).toContain(zh.daily.queued.replace("{{n}}", "1"));
  expect(element(".cc-task").textContent).toContain(zh.briefReview.status.queued);
  expect(element(".cc-summary").textContent).not.toContain(zh.decisionCount.replace("{{n}}", "1"));
  expect(element(".cc-handled")).toBeNull();
  await tap(".cc-automatic summary");
  await tap(".cc-task[data-tone=queued]");
  expect(element(".cc-brief h1").textContent).toBe(session.question!.title);
  expect(mutations()).toEqual([]);
});

it("does not offer history paging for an empty Results tab", async () => {
  view.entries = [];
  view.moreHistory = true;
  await render();
  await click(en.results);
  expect(element(".cc-outcomes").textContent).toContain(en.noOutputs);
  expect(element(".cc-history-pages")).toBeNull();
  expect(element(".cc-outcomes").textContent).not.toContain("this page");
});

it("keeps the running badge across results pages and paints the orbit before the home read returns", async () => {
  view.moreHistory = true;
  const session = view.sessions[0]!;
  view.runningSessionIds = [session.id];
  await render();
  await click(en.results);
  view.sessions = [];
  view.runningSessionIds = [];
  view.partial = true;
  view.readIncomplete = false;
  await act(async () => latest().show(element("[data-results-end]")));
  expect(board.snapshot?.historyPage).toBe(1);
  expect(element(".cc-orbit-count")?.textContent).toBe("1");
  let release!: () => void;
  ipc.mockImplementationOnce(() => new Promise((resolve) => {
    release = () => resolve(structuredClone(view));
  }));
  await tap("nav [data-tip=activity]");
  expect(element(".cc-planet")?.textContent).toBe(session.title);
  await act(async () => release());
  expect(element(".cc-orbit-core b").textContent).toBe("0");
  expect(element(".cc-orbit-count")).toBeNull();
});

it("keeps quick history reads silent and signals a slow results page until it arrives", async () => {
  view.moreHistory = true;
  await render();
  await click(en.results);
  const end = element(".cc-outcomes [data-results-end]");
  const request = ipc.getMockImplementation()!;
  let release!: () => void;
  const gate = new Promise<void>((resolve) => {
    release = resolve;
  });
  ipc.mockImplementation(async (...args) => {
    if (args[1]?.input?.historyPage)
      await gate;
    return request(...args);
  });
  vi.useFakeTimers();
  try {
    await act(async () => latest().show(end));
    expect(board.page).toBe(1);
    expect(end.textContent).toBe("");
    await act(async () => vi.advanceTimersByTimeAsync(600));
    expect(end.textContent).toBe(en.checking);
    await act(async () => release());
    expect(element(".cc-outcomes [data-results-end]")).toBeNull();
  }
  finally {
    vi.useRealTimers();
  }
});

it("appends older results once, keeps details available and resets history on returning to Today", async () => {
  view.sessions = [];
  view.duties = [];
  view.briefKeys = [];
  view.moreHistory = true;
  await render();
  expect(element(".cc-result-count")).toBeNull();
  await click(en.results);
  expect(element(".cc-outcomes h2").textContent).toContain(en.outputCount.replace("{{n}}", "2"));
  expect(element(".cc-outcomes .cc-output").textContent).toContain(view.entries[0]!.title);
  expect(element(".cc-history-pages")).toBeNull();
  const first = view.entries;
  view.entries = [first[1]!, { ...first[0]!, id: "older", title: "Older report", updatedAtMs: 1 }];
  const end = element(".cc-outcomes [data-results-end]");
  const observer = latest();
  expect(observer.targets.has(end)).toBe(true);
  await act(async () => {
    observer.show(end);
    observer.show(end);
  });
  expect(requests.filter(req => req.op === "snapshot" && req.historyPage === 1)).toHaveLength(1);
  expect(node.querySelectorAll(".cc-outcomes .cc-output")).toHaveLength(3);
  expect(element(".cc-outcomes").textContent).toContain("Older report");
  expect(element(".cc-outcomes [data-results-end]")).toBeNull();
  await tap(".cc-outcomes .cc-output");
  expect(element(".cc-detail").textContent).toContain(first[0]!.title);
  expect(element(".cc-detail").textContent).not.toContain(en.conflict);
  await click(en.back);
  view.entries = first;
  await click(en.results);
  expect(board.page).toBe(1);
  await click(en.briefs);
  expect(board.page).toBe(0);
  expect(board.snapshot?.historyPage).toBe(0);
  expect(element(".cc-result-count")).toBeNull();
  await click(en.results);
  expect(element(".cc-outcomes h2").textContent).toContain(en.outputCount.replace("{{n}}", "2"));
  expect(mutations()).toEqual([]);
});

it("shows the first page without a page echo and returns to Today", async () => {
  delete view.historyPage;
  view.moreHistory = true;
  await render();
  await click(en.all);
  expect(element(".cc-history-pages [role=status]").textContent).toBe(en.daily.history.replace("{{n}}", "1"));
  expect(button(en.scan.previous).disabled).toBe(true);
  await click(en.today);
  expect(element(".cc-today")).not.toBeNull();
  expect(mutations()).toEqual([]);
});

function projectRow(name: string) {
  return [...node.querySelectorAll<HTMLButtonElement>(".cc-project-card")].find(item => item.querySelector("h2")?.textContent === name)!;
}

it("pages global history only and retains the focused project while visiting its entries", async () => {
  view.moreHistory = true;
  view.projects[0]!.sessionIds.push("not-loaded");
  await render();
  await click(en.all);
  expect(button(en.scan.previous).disabled).toBe(true);
  await click(en.scan.next);
  expect(board.page).toBe(1);
  expect(button(en.scan.next).disabled).toBe(true);
  await click(en.scan.previous);
  expect(board.page).toBe(0);
  await click(en.projects);
  await act(async () => projectRow(view.projects[0]!.name).click());
  expect(button(en.detach)).toBeUndefined();
  expect(button(en.scan.previous)).toBeUndefined();
  expect(button(en.scan.next)).toBeUndefined();
  expect(requests[requests.length - 1]).toMatchObject({ op: "snapshot", projectId: "issue" });
  expect(element(".cc-history").textContent).not.toContain("not-loaded");
  await tap(".cc-history button");
  expect(board.memoryProject).toBe("issue");
  await click(en.back);
  expect(board.page).toBe(0);
  view.moreHistory = false;
  view.partial = true;
  await refresh();
  expect(button(en.detach)).toBeUndefined();
  view.partial = false;
  await refresh();
  await click(en.detach);
  expect(mutations()).toEqual([]);
  await tap(".cc-history .cc-primary");
  expect(mutations()).toMatchObject([{ op: "assign", sessionId: "not-loaded", previousProjectId: "issue", projectId: null }]);
});

it("shows host aggregates but only quotes traceable current project sources, never stale titles or private notes", async () => {
  const project = view.projects[1]!;
  const entry = view.entries[0]!;
  entry.text = "Private body";
  view.entries[2]!.projectId = project.id;
  view.entries[2]!.folded = true;
  project.portrait = { recent: [view.entries[1]!, view.entries[2]!, entry], workCount: 72, delivered: 15 };
  Object.assign(project.portrait, { focus: ["Indexing"] });
  await render();
  await click(en.projects);
  const card = projectRow(project.name);
  expect(card.textContent).toContain("1 conversation");
  expect(card.textContent).not.toContain(entry.title);
  expect(card.textContent).not.toContain("Private body");
  await act(async () => card.click());
  const sources = element(".cc-project-sources");
  expect(sources.textContent).toContain("Assignments: 72");
  expect(sources.textContent).toContain("Results: 15");
  expect(sources.textContent).toContain(entry.title);
  expect(sources.textContent).not.toContain("Private body");
  expect(sources.textContent).not.toContain("Indexing");
  expect(node.querySelectorAll(".cc-project-sources button")).toHaveLength(1);
  await tap(".cc-project-sources button");
  expect(element(".cc-layer:not([hidden]) > .cc-scroll > .cc-detail h1").textContent).toBe(entry.title);
  await click(en.back);
  project.portrait.recent = [{ id: entry.id, title: "Stale title" }];
  await refresh();
  expect(element(".cc-project-sources").textContent).not.toContain("Stale title");
  expect(element(".cc-project-sources button")).toBeNull();
});

it("requires a current named, unassigned conversation and explicit consent, invalidating stale confirmations", async () => {
  const session = { id: "proofs", title: "Print proofs", updatedAtMs: 42, cwd: "private-path", status: "idle", submitStamp: "one" } as const;
  view.sessions.push({ ...session });
  view.filingSuggestions = ["proofs", "cover", "missing"].map(sessionId => ({ sessionId, projectId: "issue", stamp: "ticket" }));
  await render();
  await click(en.projects);
  expect(node.querySelectorAll(".cc-filing-suggestions .cc-sub")).toHaveLength(1);
  expect(element(".cc-filing-suggestions").textContent).toContain(session.title);
  expect(element(".cc-filing-suggestions").textContent).not.toContain(session.cwd);
  await tap(".cc-filing-suggestions .cc-link");
  expect(element(".cc-detail h1").textContent).toBe(session.title);
  expect(mutations()).toEqual([]);
  await click(en.back);
  await tap(".cc-filing-suggestions .cc-sub");
  expect(element(".cc-filing-suggestions").textContent).toContain("shareable memory");
  view.sessions[view.sessions.length - 1]!.submitStamp = "changed";
  await refresh();
  expect(element(".cc-filing-suggestions .cc-primary")).toBeNull();
  await tap(".cc-filing-suggestions .cc-sub");
  view.filingSuggestions[0]!.stamp = "renewed-ticket";
  await refresh();
  expect(element(".cc-filing-suggestions .cc-primary")).toBeNull();
  view.agentAvailable = false;
  await refresh();
  expect(element(".cc-filing-suggestions .cc-sub").disabled).toBe(true);
  view.agentAvailable = true;
  await refresh();
  await tap(".cc-filing-suggestions .cc-sub");
  expect(mutations()).toEqual([]);
  await tap(".cc-filing-suggestions .cc-primary");
  expect(mutations()).toMatchObject([{ op: "confirmFiling", sessionId: "proofs", projectId: "issue", stamp: "renewed-ticket" }]);
  view.projects[0]!.sessionIds.push("proofs");
  await refresh();
  expect(element(".cc-filing-suggestions")).toBeNull();
});

it("keeps decisions and invitations on the to-do wall and both deliveries in Results", async () => {
  await render();
  const wall = element(".cc-board .cc-wall");
  const tones = () => [...wall.children].map(card => card.getAttribute("data-tone"));
  expect(tones()).toEqual(["decision", "invite"]);
  expect(wall.dataset.layout).toBe("grid");
  expect(wall.querySelectorAll("button button")).toHaveLength(0);
  expect(wall.querySelectorAll(".cc-card-foot")).toHaveLength(2);
  expect(element(".cc-main-wall [data-tone=invite] .cc-link").textContent).toBe(en.cards.join);
  expect(node.querySelector(".cc-output, .cc-result-count")).toBeNull();
  expect(element(".cc-today h2").textContent).toContain(" · 2");
  await click(en.cards.list);
  expect(wall.dataset.layout).toBe("list");
  expect(tones()).toEqual(["decision", "invite"]);
  await click(en.all);
  expect(node.querySelectorAll(".cc-tile")).toHaveLength(2);
  expect(node.querySelector(".cc-tile[data-tone=delivered], .cc-tile[data-tone=verified]")).toBeNull();
  await click(en.results);
  expect(node.querySelectorAll(".cc-output")).toHaveLength(2);
  await tap(".cc-outcomes .cc-output");
  expect(element(".cc-detail h1").textContent).toBe(view.entries[0]!.title);
  expect(mutations()).toEqual([]);
});
