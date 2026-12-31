import { action, field, flush, input, messages, more, mount, api, mutations, openCard, press, props, response, screen, setResponse, tab, tree } from "./harness";
import { OutcomeRow } from "../Outcomes";
import { act } from "react-test-renderer";
import { ScrollView } from "react-native";

const deliveries = () => tree.root.findAllByType(OutcomeRow).map(row => row.props.entry.id);
const count = () => tree.root.findByProps({ testID: "council-running-count" }).props.accessibilityValue.text;

test("Running has its own tab, counts only live sessions, keeps failures visible and restores All filters", async () => {
  const session = response.sessions[1]!;
  response.sessions.push({ ...session, id: "permission", status: "approval" }, { ...session, id: "error", status: "failed", title: "Paper jam" });
  await mount(screen());
  expect(tree.root.findAll(x => x.props.accessibilityRole === "tab" && !!x.props.onPress).map(x => x.props.testID))
    .toEqual(["council-tab-today", "council-tab-projects", "council-tab-results", "council-activity"]);
  expect(messages()).toContain("Paper jam");
  expect(tree.root.findAllByProps({ testID: "council-running-count" })).toHaveLength(0);
  await press("All to-dos"); await press("History");
  const search = "Search items or projects";
  await input(search, "r3"); await press("Running");
  expect(count()).toBe("1"); expect(messages()).toContain("Print proof");
  expect(messages()).toContain("Needs permission"); expect(messages()).toContain("Failed");
  expect(action("Receipts")).toBeUndefined(); await press("Back");
  expect(field(search).props.value).toBe("r3"); expect(action("History").props.selected).toBe(true);
  expect(props.onBack).not.toHaveBeenCalled(); expect(mutations()).toEqual([]);
});

test("Results retains read work, puts excerpts below deliveries, and never treats superseded, folded or failed work as delivery", async () => {
  const entry = response.entries[0]!;
  entry.seen = true;
  const accepted = { ...entry, id: "source", status: "accepted" as const, runId: "another", buildId: undefined, evidence: undefined };
  response.entries.push(accepted, { ...accepted, id: "quote", kind: "result", sourceId: accepted.id, status: "saved", text: "Only a note", updatedAtMs: entry.updatedAtMs + 5 },
    { ...entry, id: "old" }, { ...entry, id: "redo", sourceId: "old", status: "rework" }, { ...entry, id: "failed", status: "failed" },
    { ...entry, id: "hidden", folded: true }, { ...entry, id: "missing", evidence: "" }, { ...entry, id: "new", title: "Revised proof", updatedAtMs: entry.updatedAtMs + 1 });
  await mount(screen()); expect(deliveries()).toEqual([]);
  await tab(2); expect(deliveries()).toEqual(["new", "proof", "quote"]);
  for (const text of ["Studio", "Trail journal", "Read", entry.evidence!, "Reply excerpts · unverified", "Only a note"]) expect(messages()).toContain(text);
  expect(messages()).not.toContain("Studio · Trail journal · Print proof");
  expect(messages()).not.toContain("Which cover"); await openCard("Revised proof");
  expect(action("Record outcome")).toBeUndefined(); expect(field("Feedback · r3")).toBeUndefined();
  await press("Leave feedback"); expect(field("Feedback · r3")).toBeDefined();
  await press("Back"); expect(deliveries()).toEqual(["new", "proof", "quote"]); expect(mutations()).toEqual([]);
});

test("Results shows no paging controls when only unrelated history remains", async () => {
  response.entries = []; response.moreHistory = true;
  await mount(screen()); await tab(2);
  expect(messages()).toContain("No deliveries in the loaded records");
  expect(action("Next page")).toBeUndefined();
  expect(action("Previous page")).toBeUndefined();
});

test("Results expands on scroll, appends distinct older records and returns to today's snapshot", async () => {
  response.sessions = []; response.duties = [];
  response.entries = Array.from({ length: 31 }, (_, n) => ({ ...response.entries[0]!, id: `proof-${n}` }));
  await mount(screen()); await press("Running"); expect(count()).toBe("0"); await press("Back");
  setResponse({ ...response, moreHistory: true, historyPage: 0 }); await more("refresh");
  await tab(3); expect(count()).toBe("Loaded: 0"); await tab(2); expect(deliveries()).toHaveLength(30);
  expect(action("Show more")).toBeUndefined(); expect(action("Next page")).toBeUndefined();
  const scroll = async (y: number, height: number) => act(async () => {
    const list = tree.root.findAllByType(ScrollView).find(item => item.props.testID === "council-results")!;
    list.props.onScroll({ nativeEvent: { contentOffset: { y }, layoutMeasurement: { height: 500 }, contentSize: { height } } });
  });
  await scroll(0, 3000); expect(deliveries()).toHaveLength(30);
  await scroll(2500, 3000); expect(deliveries()).toHaveLength(31);
  const latest = response;
  setResponse({ ...response, moreHistory: false, historyPage: 1, entries: [response.entries[0]!, { ...response.entries[0]!, id: "older", title: "Earlier proof", updatedAtMs: 1 }] });
  await scroll(2600, 3100); await flush();
  expect(api.mock.calls.at(-1)?.[1]).toMatchObject({ op: "snapshot", historyPage: 1 });
  expect(deliveries()).toHaveLength(32); expect(deliveries().at(-1)).toBe("older");
  expect(deliveries()[0]).toBe("proof-0");
  setResponse(latest); await tab(0); await flush();
  expect(api.mock.calls.at(-1)?.[1]).toEqual({ op: "snapshot", scopeId: "shot" }); expect(mutations()).toEqual([]);
});

test("a decision leads Today, followed by invitations but not deliveries", async () => {
  const invite = response.sessions[0]!;
  response.sessions.push({ ...invite, id: "manual", question: { ...invite.question!, id: "manual", title: "Choose paper", kind: "decision" } });
  await mount(screen());
  const copy = messages();
  expect(copy.indexOf("Choose paper")).toBeGreaterThan(-1);
  expect(copy.indexOf("Choose paper")).toBeLessThan(copy.indexOf("Which cover"));
  expect(copy).not.toContain("Spring page proofs");
  expect(copy).not.toContain("1 result ›");
  await press("All to-dos");
  expect(messages()).not.toContain("Spring page proofs");
  await tab(2); expect(deliveries()).toEqual(["proof"]);
});

test("a finished file without a plain excerpt can be opened without first registering a delivery", async () => {
  response.entries = [{ ...response.entries[0]!, title: "A photo", status: "accepted", buildId: undefined, evidence: undefined,
    artifacts: [{ id: "1".repeat(64), title: "Trail map" }] }];
  await mount(screen()); await tab(2);
  expect(messages()).toContain("Available previews · Not delivered");
  expect(messages()).toContain("Trail map");
  expect(messages().replace(/\s+/g, " ")).toContain("Results · 0");
  await openCard("A photo");
  expect(action("Preview 1 · Trail map")).toBeDefined();
  expect(api.mock.calls.filter(([, req]) => req.op === "preview")).toHaveLength(0);
  expect(mutations()).toEqual([]);
});

test("a quiet day leaves deliveries to Results without a sign-off request", async () => {
  response.duties = []; response.sessions = response.sessions.filter(s => s.status === "running");
  await mount(screen());
  expect(messages()).toContain("Nothing needs your decision right now.");
  expect(deliveries()).toEqual([]);
  expect(messages()).not.toContain("Daily briefing");
  await tab(2); expect(deliveries()).toEqual(["proof"]);
  await tab(3); expect(count()).toBe("1");
  expect(mutations()).toEqual([]);
});

test("reading results and activity gives the composer space back without losing the draft", async () => {
  await mount(screen()); await input("Local draft", "For tomorrow");
  await tab(2); expect(field("Local draft")).toBeUndefined();
  await tab(0); expect(field("Local draft").props.value).toBe("For tomorrow");
  await press("Running"); expect(field("Local draft")).toBeUndefined();
  await press("Back"); expect(field("Local draft").props.value).toBe("For tomorrow");
  expect(mutations()).toEqual([]);
});
