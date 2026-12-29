import type { CouncilDiscovery, CouncilSnapshot } from "@future-os/remote-protocol";
import { act } from "react-test-renderer";
import { AppState, Switch } from "react-native";
import { AppAlert } from "../../../components/appAlerts";
import { councilShotRequest } from "../../../../shot/mock/council";
import {
  action, api, compose, dialogs, field, flush, input, messages, mockRemote, more, mount, mutations, openCard, press,
  response, screen, setLanguage, setResponse, settings, tab, tree, update,
} from "./harness";

const appState = Object.getOwnPropertyDescriptor(AppState, "currentState")!;
beforeEach(() => Object.defineProperty(AppState, "currentState", { configurable: true, value: "active" }));
afterEach(() => Object.defineProperty(AppState, "currentState", appState));
const control = () => tree.root.findAllByType(Switch).find(s => s.props.accessibilityLabel === "Decider")?.props;
const scans = () => api.mock.calls.flatMap(([, r]) => r.op === "discoverProjects" ? [r] : []);
const find = "Find related conversations";
const demo = async (enabled = false) => {
  const shot = councilShotRequest(false, `?decider=1&enabled=${Number(enabled)}`);
  setResponse(await shot("mac", { op: "snapshot", scopeId: "shot" }));
  return shot;
};
const project = async () => { await mount(screen()); await tab(1); await openCard("Trail journal"); };
const discovery = (patch: Partial<CouncilDiscovery>) => ({ ...response.discovery!, generation: "scoped", targetId: "atlas", ...patch });
const next = (patch: Partial<CouncilDiscovery>) => api.mockResolvedValueOnce({ ...response, discovery: discovery(patch) });
const restart = { op: "discoverProjects" as const, scopeId: "shot", action: "restart" as const, generation: "sample", page: 0, projectId: "atlas", projectRevision: 1 };
const present = (id: string) => !!tree.root.findAllByProps({ testID: id }).length;

it("hides new controls on old hosts, including project detail", async () => {
  await mount(settings()); await press("Advanced settings"); expect(control()).toBeUndefined(); act(() => tree.unmount());
  await project(); expect(action("New project")).toBeUndefined(); expect(action(find)).toBeUndefined();
});

it("only enables Decider by explicit informed consent, versioned separately from model preferences", async () => {
  await demo(); response.discovery!.state = "new";
  const confirm = dialogs(); await mount(settings()); await press("Advanced settings");
  expect(control()!.value).toBe(false); expect(control()!.disabled).toBe(false);
  expect(api.mock.calls.map(([, r]) => r.op)).toEqual(["status", "snapshot"]);
  await act(async () => control()!.onValueChange(false)); expect(AppAlert.alert).not.toHaveBeenCalled();
  await act(async () => control()!.onValueChange(true)); expect(mutations()).toEqual([]);
  const alert = jest.mocked(AppAlert.alert).mock.calls[0]!;
  expect(alert[0]).toBe("Enable Decider?");
  for (const fact of ["Studio", "history scans", "automatic filing", "cleaned workspace names, titles", "excerpts from your requests", "project names, goals, descriptions", "workstream names", "Future platform", "account credits"]) expect(alert[1]).toContain(fact);
  for (const text of [alert[1], messages()]) {
    expect(text).toContain("without a suggestion request");
    expect(text).toContain("eligible models for new work");
    expect(text).toContain("suggestions and automatic selection");
    expect(text).toContain("draft excerpts and candidate model names to the Future platform");
    expect(text).toContain("Default and fixed models stay unchanged. Existing conversations keep their models.");
  }
  expect(alert[2]![0]).toEqual({ text: "Cancel", style: "cancel" });
  api.mockResolvedValueOnce(response); await confirm(); await confirm();
  expect(mutations()).toEqual([{ op: "setDecider", scopeId: "shot", revision: 1, requestId: expect.any(String), enabled: true }]);
  expect(control()!.disabled).toBe(true); await act(async () => control()!.onValueChange(true));
  expect(AppAlert.alert).toHaveBeenCalledTimes(1); expect(scans()).toEqual([]);
});

it("ignores approval for a superseded host snapshot; disabling costs no extra confirmation", async () => {
  await demo(); response.autoOrganize = true;
  const confirm = dialogs(); await mount(settings()); await press("Advanced settings");
  await act(async () => control()!.onValueChange(true));
  setResponse({ ...response, decider: { enabled: true, revision: 9 } }); await press("Refresh");
  await confirm(); expect(mutations()).toEqual([]);
  await press("Automatic"); expect(messages()).toContain("Decider can use a draft excerpt");
  expect(messages()).toContain("During automatic filing");
  await act(async () => control()!.onValueChange(false));
  expect(AppAlert.alert).toHaveBeenCalledTimes(1);
  expect(mutations()).toEqual([{ op: "setDecider", scopeId: "shot", revision: 9, requestId: expect.any(String), enabled: false }]);
  mockRemote.presence.control = "standby"; await act(async () => tree.update(settings())); expect(control()).toBeUndefined();
});

it("requires a unique trimmed name, submits only saveProject, opens the receipt’s project and waits for an explicit search", async () => {
  await demo(); await mount(screen()); await tab(1); await press("New project");
  expect(messages()).toContain("Creating a project won’t scan history");
  await input("Project name (required)", "  "); expect(action("Create project").props.disabled).toBe(true);
  await press("Create project"); expect(mutations()).toEqual([]);
  await input("Project name (required)", " TRAIL Journal "); expect(messages()).toContain("name is already in use");
  await input("Project name (required)", " Iris ");
  const optional = "Goal and description (optional)";
  expect(field("Short goal")).toBeUndefined(); await press(optional);
  await input("Short goal", " Paint "); await input("Description", " Flowers ");
  await press(optional); expect(messages()).toContain("Flowers"); expect(mutations()).toEqual([]);
  await press(optional); expect(field("Short goal").props.value).toBe(" Paint "); await press(optional);
  const submit = action("Create project").props.onPress;
  api.mockImplementationOnce(async (_, req) => ({ ...response, projects: [...response.projects, { ...response.projects[0]!, id: "new", name: "Iris", sessionIds: [] }],
    receipt: { requestId: "requestId" in req ? req.requestId : "", status: "saved", entryId: "new" } }));
  await act(async () => { submit(); submit(); }); await flush();
  expect(mutations()).toEqual([{ op: "saveProject", scopeId: "shot", requestId: expect.any(String), name: "Iris", goal: "Paint", description: "Flowers", brief: "", paused: false }]);
  expect(present("council-project")).toBe(true); expect(messages()).toContain("For future conversations");
  expect(action(find).props.disabled).toBe(false); expect(scans()).toEqual([]);
  await press("Back"); expect(field("Short goal")).toBeUndefined();
});

it("keeps failed input, handles no project ID, and never reopens the form after leaving while saving", async () => {
  await demo(); await mount(screen()); await tab(1); await press("New project"); await press("Cancel");
  await press("New project"); await input("Project name (required)", "Linen");
  api.mockRejectedValueOnce(new Error("COUNCIL_INVALID")); await press("Create project");
  expect(field("Project name (required)").props.value).toBe("Linen");
  await press("Create project"); expect(field("Short goal")).toBeUndefined(); expect(present("council-project")).toBe(false);
  await press("New project"); await input("Project name (required)", "Birch");
  let resolve!: (reply: CouncilSnapshot) => void;
  api.mockReturnValueOnce(new Promise(done => { resolve = done; })); await press("Create project"); await press("Back");
  await act(async () => resolve({ ...response, receipt: { requestId: mutations().at(-1)!.requestId, status: "saved", entryId: "atlas" } }));
  expect(present("council-project")).toBe(false); expect(scans()).toEqual([]);
});

it("uses a single scoped restart, plain polls, then the existing stamped append confirmation", async () => {
  const shot = await demo(); const confirm = dialogs(); await project();
  await press(find); expect(scans()).toEqual([]);
  expect(jest.mocked(AppAlert.alert).mock.calls[0]![1]).toContain("replaces previous suggestions");
  next({ state: "running" }); await confirm("search runs on your work computer"); await confirm(); await flush();
  expect(scans()).toEqual([restart]); expect(present("council-project")).toBe(false); expect(present("council-generating")).toBe(true);
  api.mockResolvedValueOnce(await shot("mac", restart));
  await act(async () => { jest.advanceTimersByTime(1000); });
  expect(scans()[1]).toEqual({ op: "discoverProjects", scopeId: "shot", generation: "scoped", page: 0, action: "poll" });
  expect(messages()).toContain("Related conversations"); expect(messages()).not.toContain("Spring paper stock");
  await press("Add to Trail journal · 1 chat"); expect(messages()).toContain("Spring paper stock");
  expect(present("council-project")).toBe(false); expect(mutations()).toEqual([]);
  await press("Add to Trail journal"); expect(mutations()).toEqual([]); await confirm("Spring paper stock");
  expect(mutations()).toEqual([{ op: "createFromSessions", requestId: expect.any(String), scopeId: "shot", generation: "rescan",
    projectId: "atlas", projectRevision: 1, name: "Trail journal", sessions: [{ id: "paper", stamp: "sample-paper" }] }]);
});

it("warns about credit use, names an empty project scan, and distinguishes Rescan all", async () => {
  await demo(true); response.autoOrganize = true;
  const confirm = dialogs(); await project(); expect(messages()).toContain("Automatic filing is on");
  await press(find); next({ state: "ready", count: 1 }); await confirm("Future platform"); await flush();
  expect(messages()).toContain("No related conversations to add"); expect(messages()).toContain("Rescanning sends conversation excerpts");
  next({ state: "ready", targetId: undefined }); await press("Rescan all"); expect(scans()).toHaveLength(1); await confirm("account credits");
  expect(scans()[1]).toEqual({ op: "discoverProjects", action: "restart", generation: "scoped", page: 0, scopeId: "shot" });
  expect(messages()).toContain("No new projects found");
});

it("requires confirmation to replace local scoped results, and recovers from a stale project without an automatic restart", async () => {
  await demo(); const confirm = dialogs(); await project(); await press(find);
  api.mockRejectedValueOnce(new Error("COUNCIL_CONFLICT")); await confirm(); await flush();
  expect(messages()).toContain("Couldn’t update suggestions"); expect(scans()).toEqual([restart]);
  await openCard("Trail journal"); await press(find); next({ state: "ready" }); await confirm(); await flush();
  await press("Rescan all"); expect(scans()).toHaveLength(2);
  next({ state: "ready", targetId: undefined }); await confirm("replace previous suggestions"); expect(scans()).toHaveLength(3);
});

it("does not scan after closing detail, losing the snapshot or pausing a project", async () => {
  await demo(); const confirm = dialogs(); await project(); await press(find); await press("Back"); await confirm(); await flush();
  await openCard("Trail journal"); await press(find); await more("refresh"); await confirm(); await flush();
  setResponse({ ...response, projects: [{ ...response.projects[0]!, paused: true }] }); await more("refresh");
  expect(action(find).props.disabled).toBe(true); await press(find); expect(AppAlert.alert).toHaveBeenCalledTimes(2);
  expect(scans()).toEqual([]);
});

it("invalidates a confirmation when a conversation covers the project, even after returning", async () => {
  await demo(); const confirm = dialogs(); await project(); await press(find); await press("Print proof");
  expect(action(find).props.disabled).toBe(true); await press("Back"); expect(action(find).props.disabled).toBe(false);
  await confirm(); await flush(); expect(scans()).toEqual([]);
});

it("cancels a queued search on disconnection before the board reappears", async () => {
  await demo(); const confirm = dialogs(); await project(); await press(find); await confirm();
  mockRemote.desktopOnline = false; await update(); await flush(); expect(scans()).toEqual([]);
});

it("asks before the first paid scan and skips without sending scoped fields", async () => {
  await demo(true); response.discovery!.state = "new"; await mount(screen()); await flush();
  expect(messages()).toContain("Future platform"); expect(messages()).not.toContain("organizes suggestions locally"); expect(scans()).toEqual([]);
  next({ state: "running", targetId: undefined }); await press("Start scan");
  next({ state: "skipped", targetId: undefined }); await press("Skip"); await flush();
  expect(scans().map(r => r.action)).toEqual(["start", "skip"]); expect(present("council-generating")).toBe(false);
});

it("retries the scoped scan only, without letting stale or cross-project groups through", async () => {
  await demo(); const confirm = dialogs(); await project(); await press(find);
  next({ state: "error" }); await confirm(); await flush();
  next({ state: "ready", groups: [{ name: "Unrelated", projectId: "wrong", generation: "scoped", sessions: [] }] }); await press("Retry");
  expect(scans()[1]).toEqual({ ...restart, generation: "scoped" }); expect(messages()).not.toContain("Unrelated");
  expect(messages()).toContain("Could not check progress");
  next({ state: "ready", targetId: "wrong" }); await press("Retry"); expect(messages()).toContain("Could not check progress");
  next({ state: "ready", groups: [{ name: "Expired", projectId: "atlas", generation: "old", sessions: [] }] }); await press("Retry");
  expect(messages()).not.toContain("Expired");
  next({ state: "running" }); await press("Retry"); next({ state: "skipped", targetId: undefined }); await press("Skip"); await flush();
  expect(scans().at(-1)).toEqual({ op: "discoverProjects", action: "skip", generation: "scoped", page: 0, scopeId: "shot" });
});

it("does not offer a global retry for a missing scoped project", async () => {
  await demo(); response.discovery = discovery({ state: "error", targetId: "gone" }); await mount(screen());
  expect(action("Retry").props.disabled).toBe(true);
});

it("warns before requesting routing, labels Decider without bypassing model, session or project checks", async () => {
  const shot = await demo(true); response.models = ["team/A"];
  response.policy.profiles = [{ model: "team/A", phases: ["implement"], localOnly: false }];
  const suggestion = { ...(await shot("mac", { op: "suggest", scopeId: "shot", text: "Proof", intent: "delegate", phase: "implement" })).suggestion!, model: "team/A" };
  const confirm = dialogs(); await compose("Proof"); expect(messages()).toContain("candidate model names to the Future platform");
  expect(messages()).toContain("even if you don’t ask for a suggestion"); expect(api).toHaveBeenCalledTimes(2);
  await press("More options");
  await press("Suggest project and model"); await input("What do you need?", "Second proof"); await confirm("draft excerpts");
  expect(api).toHaveBeenCalledTimes(2);
  for (const patch of [{ projects: [] }, { models: [] }, { decider: { enabled: true, revision: 2 } }, { policy: { ...response.policy, revision: 3 } },
    { policy: { ...response.policy, profiles: [{ model: "team/A", phases: ["implement" as const], localOnly: true }] } },
    { policy: { ...response.policy, profiles: [{ model: "team/A", phases: ["plan" as const], localOnly: false }] } },
    { suggestion: { ...suggestion, sessionId: "cover" } }]) {
    api.mockResolvedValueOnce({ ...response, suggestion, ...patch }); await press("Suggest project and model"); await confirm();
    expect(action("Confirm suggestion")).toBeUndefined();
  }
  api.mockResolvedValueOnce({ ...response, suggestion }); await press("Suggest project and model"); await confirm();
  expect(messages()).toContain("Refined by Decider"); expect(messages()).not.toContain("Project named in your text");
  await press("Confirm suggestion"); expect(messages()).toContain("team/A"); expect(mutations()).toEqual([]);
});

it.each([[], ["atlas", "other"]].map(alternatives => ({ alternatives })))("accepts a checked Decider tie-break with alternatives $alternatives", async ({ alternatives }) => {
  await demo(true); const confirm = dialogs(); await compose("Which one?");
  await press("More options");
  const suggestion = { reason: "ambiguous" as const, projectId: "atlas", alternatives, decider: true };
  for (const invalid of [{ ...suggestion, decider: false }, { ...suggestion, projectId: undefined }, { ...suggestion, projectId: "missing" }]) {
    api.mockResolvedValueOnce({ ...response, suggestion: invalid }); await press("Suggest project and model"); await confirm();
    expect(action("Confirm suggestion")).toBeUndefined();
  }
  api.mockResolvedValueOnce({ ...response, suggestion }); await press("Suggest project and model"); await confirm();
  expect(messages()).not.toContain("other");
  await press("Confirm suggestion"); expect(messages()).toContain("Trail journal"); expect(mutations()).toEqual([]);
});

it("keeps the mobile Decider demo read-only on an unknown proof or a mutation", async () => {
  const shot = await demo(true);
  const proof = response.entries[0]!;
  await expect(shot("mac", { op: "preview", scopeId: "shot", id: proof.id, revision: proof.revision, artifactId: "gone" })).rejects.toThrow("COUNCIL_READ_ONLY");
  await expect(shot("mac", { op: "setDecider", scopeId: "shot", requestId: "deny", revision: 1, enabled: false })).rejects.toThrow("COUNCIL_READ_ONLY");
});

it("shows Chinese consent and no scan on opening settings", async () => {
  setLanguage("zh"); await demo(); const confirm = dialogs(); await mount(settings()); await press("高级设置");
  await act(async () => control()!.onValueChange(true));
  for (const text of [jest.mocked(AppAlert.alert).mock.calls[0]![1], messages()]) {
    expect(text).toContain("自动选派"); expect(text).toContain("无需先请求建议");
    expect(text).toContain("草稿片段和候选模型名称"); expect(text).toContain("默认模型、固定模型和已有会话的模型");
  }
  await confirm("消耗账号额度"); expect(scans()).toEqual([]);
});
