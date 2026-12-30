import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTourKey } from "@future-os/remote-protocol";
import { councilFleetHost, councilScene, councilShotRequest } from "./council";
import { shotLanguage } from "./language";
import { applyFusionSettings, fusionSettingsModels, initialFusionSettings } from "../../../scripts/screenshots/fixtures/fusion-settings";
import type { FusionSettingsPatch } from "@future-os/thread-projection";
import { fusionProgressFixture } from "../../../scripts/screenshots/fixtures/fusion-progress";
import fusionFixture from "../../../scripts/screenshots/fixtures/fusion.json";
/**
 * Screenshot harness stand-in for `src/remote/RemoteContext`.
 *
 * Supplies the same context surface the real provider does ("useRemote" /
 * "useRemoteControls") from a fixed dataset, so every screen, dialog and
 * composer under `src/` renders its real implementation while the Expo web
 * build runs with no desktop, no NATS connection and no pairing.
 *
 * Only the data source and the transport are replaced. Selection, draft state
 * and pinning are real local state here, so tapping through the UI in the
 * harness behaves like the app.
 *
 * Unknown members return a no-op async function (with a console warning) so a
 * new field added to the real context never hard-fails a capture run.
 */
import type { PropsWithChildren, ReactNode } from "react";
import type { SessionQueueSnapshot } from "../../src/remote/sessionQueue";
import type {
  AvailableSkill,
  DesktopSettings,
  DownloadInfo,
  HistoryAttachment,
  HistoryEntry,
  InstalledSkill,
  MobileAttachment,
  PairedDesktop,
  RemoteCredentials,
  RemoteModel,
  RemoteSessionUsage,
  SessionFileListing,
  GitCommitDetail,
  GitGraphListing,
} from "../../src/remote/types";
import { createContext, useContext, useMemo, useRef, useState } from "react";
import { connectionPresentation as buildConnectionPresentation } from "../../src/remote/connectionPresentation";
import type { RemoteTaskDetail, RemoteTaskRow, RemoteTaskRun } from "../../src/remote/taskTypes";
import { applyStreamEvents, timelineFromEntries } from "@future-os/remote-client/projection";
import { leanRenderMode, leanRenderTimeline, leanTargetForToolCall } from "./leanRender";
import {
  autoRoundEntries,
  choiceAnsweredEntries,
  choiceCardEntries,
  compactResumeEntries,
  demoCredentials,
  demoDesktops,
  demoEntries,
  demoFiles,
  demoGitCommitDetail,
  demoGitListing,
  demoPagedGitListing,
  demoWindowGitListing,
  demoInstalledSkills,
  demoAvailableSkills,
  demoModels,
  demoProviders,
  demoQueueRows,
  demoRefreshedSessionUsage,
  demoSessionUsage,
  demoSkills,
  demoTaskDeps,
  demoTaskDetails,
  demoTaskRuns,
  demoTasks,
  demoUnpricedSessionUsage,
  demoWorkspaces,
  multiTurnEntries,
  manyDemoModels,
  manyRecentSessions,
  multiTurnOlderEntries,
  recentOnlySessions,
  sessions,
  withListMarks,
} from "./data";
import {
  parserDesktopName,
  parserEntries,
  parserModels,
  parserSessionId,
  parserSessions,
  parserWorkspaces,
} from "./parserSession";
import {
  fleetActiveSessions,
  fleetCatalogs,
  fleetDesktops,
  fleetOtherMachines,
  fleetWorkspaces,
} from "./fleet";
import { seedComposerDraft, withApprovalRequest } from "./smallestType";

type MockValue = Record<string, any>;

const warned = new Set<string>();

/**
 * Seed the standing fixtures before the first render: a screen reads its stored
 * state in a mount effect, and a seed that landed after it would be missed.
 * Both are opt-in through the URL (`?draft=attachments`, `?approval=1`).
 */
seedComposerDraft(window.location.search);
const councilParams = new URLSearchParams(window.location.search);
if (councilParams.get("council") === "1") {
  if (councilParams.get("tour") === "1") void AsyncStorage.removeItem(councilTourKey);
  else void AsyncStorage.setItem(councilTourKey, "1");
}
const council = councilScene(shotLanguage === "zh");
const mixedCouncil = councilParams.get("council") === "1" && councilParams.get("fleet") === "1";
const councilDesktops = fleetDesktops.slice(0, 3);
const offlineRequest = async () => { throw new Error("not_connected"); };
function councilHistory(sessionId: string, host?: ReturnType<typeof councilFleetHost>) {
  const history = host?.history ?? council;
  const session = history.sessions.find(x => x.id === sessionId);
  if (!session) return;
  const cover = session.id === "cover";
  const zh = shotLanguage === "zh";
  const prompt = host?.edition === "summer"
    ? (cover ? (zh ? "帮我选一张夏刊头图。" : "Help me choose the summer lead photo.")
      : (zh ? "请做一版夏刊跨页预览。" : "Please preview the summer spread."))
    : cover ? (zh ? "春刊两张封面都不错。打样前，先帮我比较印费。" : "I like both spring covers. Compare printing costs before we order a proof.")
    : (zh ? "请帮我核对春刊内页。" : "Please check the spring page proofs.");
  const q = session.question;
  const reply = q ? [q.context, q.background, q.title, ...q.options.map(o => `${o.label} · ${o.note}`)].join("\n\n") : history.entries[0]!.text;
  return timelineFromEntries([prompt, reply].map((text, i) => ({
    id: `editorial-${sessionId}-${i}`, kind: "message", role: i ? "assistant" : "user", createdAtMs: session.updatedAtMs + i,
    runId: session.runId ?? "cover-run", blocks: [{ kind: "text", text }],
  })) as HistoryEntry[]);
}

/** Fixed at module load: the value only needs to look recent. */
const BOOT_TIME = Date.now();

/**
 * Fill in members the mock does not define: a capture run should degrade to a
 * no-op rather than crash the whole screen. Every miss is logged once so the
 * fix (adding a real value here) stays obvious.
 */
/** The list row for a stored task: the wire contract sends no prompt body. */
function taskRowOf(task: RemoteTaskDetail): RemoteTaskRow {
  const { prompt: _prompt, promptVersion: _version, ...row } = task;
  return row;
}

const textOf = (value: unknown, fallback = ""): string => (typeof value === "string" ? value : fallback);

/**
 * A stored task after the phone's form payload.
 *
 * Shared by create and update, because the two send the same shape: a field the
 * payload leaves out keeps what the task had, and a prompt that changed moves the
 * prompt version (the number the phone's draft is keyed by, so a stale edit
 * draft is dropped rather than restored over the new prompt).
 */
function applyTaskPayload(task: RemoteTaskDetail, payload: Record<string, unknown>): RemoteTaskDetail {
  const triggerKind = textOf(payload.triggerKind, task.triggerKind);
  const trigger = payload.trigger && typeof payload.trigger === "object" && !Array.isArray(payload.trigger)
    ? payload.trigger as Record<string, unknown>
    : task.trigger;
  const prompt = textOf(payload.prompt, task.prompt);
  const nullable = (value: unknown, fallback: string | null | undefined) =>
    value === undefined ? fallback ?? null : (typeof value === "string" && value ? value : null);
  return {
    ...task,
    name: textOf(payload.name, task.name),
    enabled: typeof payload.enabled === "boolean" ? payload.enabled : task.enabled,
    triggerKind,
    trigger,
    timezone: textOf(payload.timezone, task.timezone ?? "") || undefined,
    // A schedule keeps a next slot on a real desktop; an hour out is enough for
    // a row to describe, and a manual task has none.
    nextDueAt: triggerKind === "schedule" ? Date.now() + 60 * 60_000 : null,
    // A write is what the desktop's own scheduler re-arms, so a new decision does
    // not inherit the previous run's queue position.
    queued: false,
    prompt,
    promptVersion: prompt === task.prompt ? task.promptVersion : task.promptVersion + 1,
    cwd: textOf(payload.cwd, task.cwd),
    modelId: nullable(payload.modelId, task.modelId),
    thinkingLevel: nullable(payload.thinkingLevel, task.thinkingLevel),
    sessionPolicy: textOf(payload.sessionPolicy, task.sessionPolicy),
    sessionRetention: textOf(payload.sessionRetention, task.sessionRetention ?? "keep"),
    conversationMode: textOf(payload.conversationMode, task.conversationMode ?? "chat"),
  };
}

/** A task the phone just created, as the desktop would store it. */
function taskFromPayload(payload: Record<string, unknown>, taskId: string): RemoteTaskDetail {
  const created = applyTaskPayload({
    id: taskId,
    name: "",
    enabled: true,
    triggerKind: "manual",
    trigger: {},
    prompt: "",
    promptVersion: 0,
    cwd: "",
    modelId: null,
    thinkingLevel: null,
    sessionPolicy: "new",
    sessionRetention: "keep",
    conversationMode: "chat",
    nextDueAt: null,
    queued: false,
    latestRun: null,
  }, payload);
  // A task starts at its first prompt version (an edit bumps it), not at the
  // "no version yet" the blank shape carries.
  return { ...created, promptVersion: 1 };
}

function withFallback(value: MockValue): MockValue {
  return new Proxy(value, {
    get(target, property) {
      if (typeof property === "string" && property in target)
        return target[property];
      if (typeof property === "string" && !warned.has(property)) {
        warned.add(property);
        console.warn(`[shot] mock RemoteContext has no "${property}"; returning a no-op`);
      }
      return async () => undefined;
    },
  });
}

export function RemoteProvider({ children }: PropsWithChildren) {
  // `?parser=1` swaps the whole demo catalogue for the scripted session the TUI
  // frames were captured with (`shot/mock/parserSession.ts`): the machine's name,
  // the three workspace groups, the conversation. Everything else — screens,
  // projection, i18n — is untouched, so a capture is still the real phone UI.
  const parserDemo = new URLSearchParams(window.location.search).get("parser") === "1";
  // A workspace that is a plain directory: the conversation menu then has no Git
  // row at all, which is the case worth a capture of its own.
  const noRepo = new URLSearchParams(window.location.search).get("norepo") === "1";
  // Which history the sheet opens onto. `?gitlanes=window` is eleven branches of
  // work: rows only as wide as their own lanes, and the lines past the ten-column
  // window folded into its last column.
  const gitLanes = new URLSearchParams(window.location.search).get("gitlanes");
  // `?gitpaged=1` answers the history in two pages: the last six rows of the
  // demo log are the second one. The first page is longer than a phone screen, so
  // the sheet opens on it alone and the second page is reached by scrolling — the
  // entry is the swipe, not a mount that finds nothing to scroll. The cut is at a
  // row boundary of one real read, which keeps the second page's lanes
  // continuing the first one's.
  const gitPaged = new URLSearchParams(window.location.search).get("gitpaged") === "1";
  const PAGED_CURSOR = "1|demo-page-2|";
  // `?fleet=1` pairs the phone with five desktops and merges their conversations
  // into the home screen's recency page (`shot/mock/fleet.ts`). The product
  // already draws a merged list — the picker's "all desktops", a machine glyph per
  // row — but the default demo is one machine, which is the one shape that page
  // cannot show.
  const councilDemo = new URLSearchParams(window.location.search).get("council") === "1";
  const councilRequest = useMemo(() => councilShotRequest(shotLanguage === "zh"), []);
  // Only the combined demo has actual independent Council runtimes. The last
  // pairing is offline: no request handler or cached Council documents.
  const hosts = useMemo(() => mixedCouncil ? new Map(councilDesktops.slice(0, 2).map(({ desktopId }, i) =>
    [desktopId, councilFleetHost(shotLanguage === "zh", desktopId, i ? "summer" : "spring")])) : undefined, []);
  const fleetDemo = new URLSearchParams(window.location.search).get("fleet") === "1";
  // `?single=1` leaves the phone with one pairing. It is the state where the
  // list has no other machine to fall back to, so `?held=1&single=1` is the one
  // that asks for the takeover page instead of the conversations.
  // The original Council fixture represents a single host. Do not let a
  // second generic demonstration pairing count the same inbox twice.
  const singlePairing = councilParams.get("single") === "1" || (councilDemo && councilParams.get("peers") !== "1");
  // The machine's name is the user's own label, and it is drawn in the chat's
  // top bar — so a frame pinned to English needs one in English too.
  const pairedDesktops = (mixedCouncil ? councilDesktops : fleetDemo
    ? fleetDesktops
    : singlePairing
      ? demoDesktops.slice(0, 1)
      : demoDesktops).map(
    (desktop, index) => (parserDemo && index === 0 ? { ...desktop, name: parserDesktopName } : desktop),
  );
  const [modelId, setModelId] = useState(parserDemo ? "future/deepseek-flash" : "future/deepseek-v4-pro");
  const [thinkingLevel, setThinkingLevel] = useState("medium");
  const selectionEpoch = useRef(0);
  const [selectedSessionId, setSelectedSessionId] = useState(
    // `?session=<id>` opens that conversation directly. A capture that is about
    // the conversation itself then does not have to walk the list first (whose
    // rows, and the update reminder over them, are a different screen's story).
    new URLSearchParams(window.location.search).get("session") ?? "",
  );
  const [draft, setDraft] = useState(false);
  const [draftMultiAgent, setDraftMultiAgent] = useState(false);
  const [teamSessions, setTeamSessions] = useState<Record<string, boolean>>({});
  const [draftMode, setDraftMode] = useState<"chat" | "workspace">("chat");
  const [draftWorkspaceId, setDraftWorkspaceId] = useState("");
  const newConversation = async (mode: "chat" | "workspace" = "chat", workspaceId = "") => {
    selectionEpoch.current++;
    setSelectedSessionId("");
    setDraftMode(mode);
    setDraftWorkspaceId(workspaceId);
    setDraftMultiAgent(false);
    setDraft(true);
  };
  /**
   * Whether the demo conversation is mid-run, and whether its host refuses what
   * the composer sends.
   *
   * `?streaming=1` starts it running (the states a reader sees *while* a reply is
   * written — the send-while-running control and the send queue — only exist
   * during one), and the stop control ends it, which is what makes the queue
   * leave. `?queueFail=1` makes the host refuse that delivery, so the queue's
   * "could not send, try again" state is reachable at all.
   */
  const [streamingLive, setStreamingLive] = useState(
    new URLSearchParams(window.location.search).get("streaming") === "1",
  );
  // `?cua=on` seeds the first render; the setter keeps the menu's toggle
  // authoritative.
  const [computerUseEnabled, setComputerUseEnabled] = useState(
    new URLSearchParams(window.location.search).get("cua") === "on",
  );
  const [desktopId, setDesktopId] = useState(pairedDesktops[0]?.desktopId ?? "");
  const host = hosts?.get(desktopId);
  // The phone's own labels for its desktops (name and icon): stored state here
  // so the device page and the list it sits on move together, as they do once
  // the real store answers.
  const [desktops, setDesktops] = useState<PairedDesktop[]>(pairedDesktops);
  const [sessionPins, setSessionPins] = useState<Record<string, boolean>>({});
  const [workspacePins, setWorkspacePins] = useState<Record<string, boolean>>({});
  const [usageOverride, setUsageOverride] = useState<RemoteSessionUsage | null>(null);
  const [fusionSettings, setFusionSettings] = useState(initialFusionSettings);
  const codexAdapter = useMemo(() => demoAdapter("codex"), []);
  const opencodeAdapter = useMemo(() => demoAdapter("opencode"), []);
  const agyAdapter = useMemo(() => demoAdapter("agy"), []);
  const [providers, setProviders] = useState(demoProviders);
  /**
   * The paired desktop's tasks.
   *
   * Held so a write lands: the form, the enable/disable toggle and the delete
   * button all change what the list reads afterwards, the way the desktop store
   * does. The read-only stub this replaces answered every write with the same
   * fixed detail, so "did the phone's edit reach the machine" could not be asked
   * at all.
   *
   * A ref rather than state, because the page keeps the callbacks from the render
   * that drew it and reloads through those: a handler closing over a state value
   * would answer the reload that follows a write with the list from before it.
   * The counter is what makes the new list render.
   */
  const taskStore = useRef<RemoteTaskDetail[]>(demoTaskDetails);
  const [, setTasksRevision] = useState(0);
  const readTasks = () => taskStore.current;
  const writeTasks = (next: RemoteTaskDetail[]) => {
    taskStore.current = next;
    setTasksRevision(revision => revision + 1);
  };
  const [desktopSettings, setDesktopSettings] = useState<DesktopSettings>({
    autoUpgradeSkills: true,
    autoTitleFirstTurn: true,
    autoConnectRemote: true,
    // The desktop always reports this one; omitting it would make the harness
    // exercise the phone's older-desktop fallback instead of the real path.
    skillRecommend: true,
    // Captures show the card, so the demo settings leave the switch on.
    choiceCards: true,
    hiddenModels: [],
  });

  // A cheap stand-in for the real per-session timeline: the demo conversation
  // is fully projected, any other session shows its first turns.
  // `?compacted=1` additionally folds the exact wire sequence a manual
  // compaction produces (standalone phase, stamped with the session's last run
  // id) through the *real* reducer, so the composer state in a capture is the
  // state the app would have.
  const delayedCompaction = new URLSearchParams(window.location.search).get("compactionDelay") === "1";
  // `?peers=1` makes the second paired desktop answer as well — see
  // `peerMachines` below. It is what puts the new-conversation dialog on its
  // machine step, which only exists while more than one machine can take the
  // conversation.
  const withPeers = new URLSearchParams(window.location.search).get("peers") === "1";
  // `?recent=1` adds the states the recency page exists to separate: a second
  // run producing output, and a run blocked on the reader's approval. Every
  // other capture keeps the catalogue it had.
  const withRecent = new URLSearchParams(window.location.search).get("recent") === "1";
  // `?recentMany=1` adds forty older conversations, which is what the recency
  // page's window is for: it draws the newest and offers the rest.
  const withRecentMany = new URLSearchParams(window.location.search).get("recentMany") === "1";
  // `?listMarks=1` gives two rows the run states a list badges: one parked on an
  // approval, one whose reply closed with a choice card (see `withListMarks`).
  const listMarks = new URLSearchParams(window.location.search).get("listMarks") === "1";
  const catalogue = [
    ...(withRecent ? recentOnlySessions : []),
    ...sessions,
    ...(withRecentMany ? manyRecentSessions : []),
  ].map(row => (listMarks ? withListMarks(row) : row));
  // The catalogue and the conversation a capture opens come from one branch, so
  // `?parser=1` cannot pair the TUI's transcript with the dopamine rail.
  const councilCatalogs = hosts && desktops.map(({ desktopId: id, name }) => {
    const machine = hosts.get(id);
    return {
      desktopId: id, label: name ?? id, status: machine ? "connected" : "offline",
      sessions: machine?.sessions.map(session => ({
        sessionId: session.id, threadId: `th_${session.id}`, title: session.title, mode: "workspace" as const,
        workspaceId: "editorial", workspaceName: session.cwd, createdAt: session.updatedAtMs - 600_000,
        streaming: session.status === "running", lastMessageAt: session.updatedAtMs,
      })) ?? [],
      workspaces: machine ? [{ id: "editorial", name: "Editorial", path: "/Editorial" }] : [],
    };
  });
  const currentCatalog = councilCatalogs?.find(catalog => catalog.desktopId === desktopId);
  const activeSessions = currentCatalog ? currentCatalog.sessions : fleetDemo
    ? fleetActiveSessions
    : parserDemo
      ? parserSessions
      : catalogue;
  const activeWorkspaces = currentCatalog ? currentCatalog.workspaces : fleetDemo
    ? fleetWorkspaces(pairedDesktops[0]?.desktopId ?? "")
    : parserDemo
      ? parserWorkspaces
      : demoWorkspaces;
  const primarySessionId = parserDemo ? parserSessionId : "sess_dopamine_review";
  const [compactionFinished, setCompactionFinished] = useState(false);
  const scriptedCompaction = compactionFinished || new URLSearchParams(window.location.search).get("compacted") === "1";
  // `?queue=<n>` puts that many messages behind the conversation's running turn.
  // The send queue's panel only exists while rows wait, and the state behind the
  // report it exists for — a burst long enough to cover the conversation — needs a
  // queue to draw.
  const queueSize = Number(new URLSearchParams(window.location.search).get("queue") ?? "") || 0;
  // `?queueFiles=1` gives those rows the files a message sent with a photo really
  // carries, so the panel's attachment chips can be drawn.
  const queueFiles = new URLSearchParams(window.location.search).get("queueFiles") === "1";
  // `?multiTurnOlder=1` keeps one page of history above the multi-turn
  // conversation: the question-nav ↑ can then page it in for real.
  const withOlder = new URLSearchParams(window.location.search).get("multiTurnOlder") === "1";
  // `?connection=dropped` makes the paired desktop answer as one that has gone
  // away: the phone keeps its pairing and its cached catalogue, but the badge
  // and its sheet have to say the connection is gone and offer a retry. Every
  // other capture runs against a live desktop, so this is opt-in.
  const connectionDropped = hosts ? !host : new URLSearchParams(window.location.search).get("connection") === "dropped";
  // `?revoked=1` is the other ending: the desktop unpaired this phone (or the
  // platform refused to renew the credentials). The pairing is gone, so the page
  // must say so and offer to drop it — a retry against a dead pairing cannot
  // succeed, and the reports behind this fixture were read as "已断开 / 重试"
  // forever.
  const pairingRevoked = new URLSearchParams(window.location.search).get("revoked") === "1";
  // `?held=1` makes another paired device the one driving this desktop: the
  // phone is connected and in standby, so it can show who holds the machine and
  // offer to take it back. This is the state connecting must NOT silently
  // resolve, so it needs a fixture of its own. It is state, not a constant, so
  // the takeover the page offers actually happens — a mock that answered the
  // button with nothing would make "can the phone take its machine back" an
  // untestable question.
  const [heldByAnother, setHeldByAnother] = useState(
    new URLSearchParams(window.location.search).get("held") === "1",
  );
  const [olderLoaded, setOlderLoaded] = useState(false);
  // `?leanRender=<mode>` renders a lean (or, for the control, full) lane slice
  // instead of the demo conversation — see shot/mock/leanRender.ts.
  const renderMode = leanRenderMode(window.location.search);
  const baseTimeline = useMemo(() => {
    // `?compactHistory=1` swaps in the history of a run that compacted
    // mid-turn, so a capture can assert the reply after the divider survives
    // the durable projection (the schemaVersion 3 path). `?multiTurn=1` swaps in
    // a several-turn conversation, which is what the controls that jump between
    // questions need in order to have somewhere to jump.
    const search = new URLSearchParams(window.location.search);
    const renderFixture = leanRenderTimeline(renderMode);
    if (renderFixture) return renderFixture;
    const historyEntries = search.has("fusion") ? fusionFixture.entries : parserDemo
      ? parserEntries
      : search.get("compactHistory") === "1"
        ? compactResumeEntries
        : search.get("autoRound") === "1"
          ? autoRoundEntries
        : search.get("multiTurn") === "1"
          ? olderLoaded
            ? [...multiTurnOlderEntries, ...multiTurnEntries]
            : multiTurnEntries
          : search.get("choiceCard") === "1"
            ? (search.get("choiceAnswer") === "1" ? choiceAnsweredEntries : choiceCardEntries)
            : demoEntries;

    const history = timelineFromEntries(historyEntries as unknown as HistoryEntry[]);
    // `?approval=1` docks a run blocked on the reader's approval (see
    // `smallestType.ts`); every other capture gets the demo timeline untouched.
    if (!scriptedCompaction) return withApprovalRequest(search.toString(), history);
    const manualRun = "run_1";
    return withApprovalRequest(search.toString(), applyStreamEvents(history, [
      { type: "compaction_started", runId: manualRun, idx: 900, data: JSON.stringify({ operation_id: "cmp_shot", trigger: "manual", phase: "standalone" }) },
      { type: "compaction_committed", runId: manualRun, idx: 901, data: JSON.stringify({ operation_id: "cmp_shot", checkpoint_id: "cp_shot", trigger: "manual", phase: "standalone", tokens_before: 33064, tokens_after: 9250 }) },
    ]));
  }, [scriptedCompaction, renderMode, olderLoaded, parserDemo]);
  const timeline = useMemo(
    () => draft ? timelineFromEntries([]) : (councilDemo ? councilHistory(selectedSessionId, host) : undefined) ?? (selectedSessionId === "" || selectedSessionId === primarySessionId
      ? baseTimeline
      : { ...baseTimeline, items: baseTimeline.items.slice(0, 2) }),
    [baseTimeline, draft, selectedSessionId, primarySessionId, councilDemo, host],
  );

  // Switching desktops moves the whole pairing, as the real `switchDesktop`
  // does: screens read `credentials.pairId` to tell which machine is current,
  // and the settings modal is keyed by it. The real app reconnects nothing —
  // every paired desktop keeps its own runtime — so a switch here is the
  // pointer this state holds; the harness has one catalogue, not one per
  // machine, which is what its `catalogs` below reflects.
  const pairedDesktop = desktops.find(desktop => desktop.desktopId === desktopId);
  const credentials: RemoteCredentials = {
    ...demoCredentials,
    expectedDesktopId: desktopId,
    pairId: pairedDesktop?.pairId ?? demoCredentials.pairId,
  };

  // The second machine, live or absent — see the `machines` note below. Its
  // commands are the same answers the open machine gives, which is what a
  // paired desktop really offers its client, so a capture can act on a peer's
  // row exactly as it can on the phone's own.
  const peerId = demoDesktops[1]?.desktopId ?? "";
  // `?held=1` also makes the *other* machine the one that is driving, which is
  // what the picker has to show: the open machine connected and in standby, the
  // peer holding it. Without a second machine there is nothing to pick between.
  const peerMachines = withPeers && peerId
    ? [{
        desktopId: peerId,
        label: demoDesktops[1]!.name,
        active: false,
        status: "connected" as const,
        control: "active" as const,
      }]
    : [];
  const peerCommands = {
    capabilities: new Set<string>(),
    renameSession: async () => {},
    generateTitle: async () => {},
    setSessionPinned: async () => {},
    deleteSession: async () => {},
    renameWorkspace: async () => {},
    setWorkspacePinned: async () => {},
    deleteWorkspace: async () => {},
  };

  const computerUseState = () => ({
    enabled: computerUseEnabled,
    globalEnabled: true,
    effective: computerUseEnabled,
  });
  const computerUseStatus = () => ({
    enabled: computerUseEnabled,
    platformSupported: true,
    permissionsRequired: true,
    helperInstalled: true,
    helperPath: "/Applications/FutureOS Computer Use.app",
    socketPath: "/Users/me/.future/run/computer-use.sock",
    running: computerUseEnabled,
    permissions: { screenRecording: true, accessibility: true, secureInput: false },
    helperVersion: "1.0.0",
    frontmost: null,
    error: null,
  });

  const value = withFallback({
    // Connection
    councilRequest: hosts ? host?.request ?? offlineRequest : councilRequest,
    desktopReadable: !connectionDropped && !pairingRevoked && !heldByAnother,
    phase: pairingRevoked ? "revoked" : connectionDropped ? "stopped" : "ready",
    error: null,
    credentials,
    desktops,
    presence: {
      online: !connectionDropped && !pairingRevoked,
      pairId: credentials.pairId,
      bridgeInstanceId: "bridge_1",
      lastHeartbeatTs: BOOT_TIME,
      agentAvailable: true,
      control: heldByAnother ? "standby" : "active",
      holder: heldByAnother
        ? { pairId: "pair_lab_desktop", name: "实验室的 MacBook Air", kind: "desktop" }
        : null,
      ...(connectionDropped ? { disconnected: true } : {}),
    },
    // Taking over is an action, not a state: the mock answers it the way the
    // desktop does (success, and the control packet that says so), so the
    // standby page gives way to the machine's own conversations. A button that
    // answered with nothing would leave the one behaviour this fixture exists
    // for unprovable.
    takeControl: async () => {
      setHeldByAnother(false);
    },
    desktopOnline: !connectionDropped && !pairingRevoked,
    // A revoked pairing has nothing to show: the phone is not paired to that
    // machine any more, so the disconnected page is the whole screen.
    hasConnectedContent: !pairingRevoked,
    agentAvailable: !pairingRevoked,
    connectionPresentation: buildConnectionPresentation(
      pairingRevoked
        ? {
            // The pairing ended on the other side (the desktop unpaired this
            // phone, or the platform refused to renew its credentials).
            phase: "revoked",
            desktopOnline: false,
            agentAvailable: false,
          }
        : connectionDropped
        ? {
            // The desktop stopped answering and said so: the pairing survives,
            // the cached content is still readable, and the only way forward is
            // to ask again. This is the state the badge and its sheet describe.
            phase: "stopped",
            desktopOnline: false,
            agentAvailable: true,
            desktopDisconnected: true,
          }
        : { phase: "ready", desktopOnline: true, agentAvailable: true },
    ),

    // Catalogue
    catalogSync: { state: "ready", epoch: "epoch_1" },
    sessions: activeSessions.map(session =>
      sessionPins[session.sessionId] === undefined
        ? session
        : { ...session, pinned: sessionPins[session.sessionId] },
    ),
    workspaces: activeWorkspaces.map(workspace =>
      workspacePins[workspace.id] === undefined
        ? workspace
        : { ...workspace, pinned: workspacePins[workspace.id] },
    ),
    ...(hosts && { hasMoreSessions: false, remainingSessionRoots: 0, loadingMoreSessions: false }),
    unreadSessions: new Set<string>(["sess_dopamine_review"]),
    models: new URLSearchParams(window.location.search).has("manyModels")
      ? manyDemoModels
      : parserDemo ? parserModels : demoModels,
    /**
     * Every *other* machine's catalogue, as the merged list reads it.
     *
     * The real provider reads these from the runtime each paired desktop has;
     * the harness has one machine's data, so this is the open machine's own
     * entry and no peers — the list then renders its workspace tree exactly as
     * it does on a phone paired to one desktop.
     */
    catalogs: {
      catalogs: councilCatalogs ?? (fleetDemo
        ? fleetCatalogs
        : [{
          desktopId,
          label: pairedDesktop?.name ?? desktopId,
          // The harness always renders a machine that is answering: its catalogue
          // is the one this file builds, not a mirror of a connection that could
          // be down. The merged list draws only `connected` machines.
          status: "connected" as const,
          sessions: activeSessions,
        }]),
      // `?peers=1` gives the second paired desktop a live connection, the state
      // that puts the dialog below on its machine step; every other capture
      // wants the ordinary one-machine phone this file describes above. `?fleet=1`
      // lists the other four machines instead, all connected.
      machines: councilCatalogs ? councilCatalogs.filter(row => row.desktopId !== desktopId).map(({ desktopId: id, label, status }) => ({
        desktopId: id, label, status, active: false, control: status === "connected" ? "active" : undefined,
        icon: desktops.find(d => d.desktopId === id)?.icon,
      })) : fleetDemo ? fleetOtherMachines : peerMachines,
      refresh: async () => {},
      reconnect: () => {},
      commandsFor: (id: string) => ((hosts ? hosts.has(id) : fleetDemo) || (withPeers && id === peerId) ? peerCommands : null),
      takeControlFor: async () => undefined,
      readWorkspaces: async (id: string) => councilCatalogs?.find(catalog => catalog.desktopId === id)?.workspaces ?? (fleetDemo ? fleetWorkspaces(id) : activeWorkspaces),
    },
    skillsRevision: 0,
    desktopSettingsRevision: fusionSettings.revision,

    // Conversation
    selectedSessionId,
    selectedTitle: (councilDemo && !hosts ? council.sessions.find(x => x.id === selectedSessionId)?.title : undefined) ?? activeSessions.find(session => session.sessionId === selectedSessionId)?.title ?? "",
    draft,
    draftMultiAgent,
    setDraftMultiAgent,
    draftMode,
    draftWorkspaceId,
    timeline,
    // Read once when the conversation opens, so the panel is drawn without a run
    // having to be in flight.
    getQueue: async (): Promise<SessionQueueSnapshot> => ({ acks: [], rows: demoQueueRows(queueSize, queueFiles) }),
    timelinePending: false,
    timelineSyncStatus: "idle",
    timelineError: null,
    canLoadOlderTimeline: withOlder && !olderLoaded,
    loadingOlderTimeline: false,
    loadOlderTimeline: async (): Promise<false | string[]> => {
      if (!withOlder || olderLoaded) return false;
      setOlderLoaded(true);
      // In conversation order, matching the remote contract: the *host* reverses
      // its own descending scan before replying, so a backward page is
      // oldest-first and its first id is the row the page-up jump lands on.
      return multiTurnOlderEntries.map(entry => entry.id);
    },
    streaming: baseTimeline.streaming || streamingLive,
    /** The host ends the run when the reader stops it; the queue then leaves. */
    abort: async () => setStreamingLive(false),
    /** `?queueFail=1`: refuse what the composer sends, so the queue's retry shows. */
    sendMessage: async () => {
      if (new URLSearchParams(window.location.search).get("queueFail") === "1")
        throw new Error("session_busy");
    },
    compacting: scriptedCompaction ? baseTimeline.compacting === true : new URLSearchParams(window.location.search).get("compacting") === "1",

    // Composer settings
    modelId,
    thinkingLevel,
    setModel: async (value: string) => setModelId(value),
    setThinkingLevel: async (value: string) => setThinkingLevel(value),
    // The amount in the top bar, refreshed by every state read in the app.
    sessionUsage: selectedSessionId === "sess_chat_pvalue" ? demoUnpricedSessionUsage : (usageOverride ?? demoSessionUsage),
    approvalTier: "off",
    sandboxAvailable: true,
    busy: false,
    fileTransferSupported: true,
    capabilities: new Set<string>([
      "file_transfer_v1",
      "prompt_receipt_v1",
      "selective_events_v1",
      "session_files_v1",
      "git_graph_v1",
      "skills_v1",
      "desktop_settings_v1",
      "skill_management_v1",
      "provider_management_v1",
      "codex_adapter_v1",
      "opencode_adapter_v1",
      "agy_adapter_v1",
      "workspace_pinning_v1",
      "compaction_v1",
      "fusion_v1",
      "fusion_settings_v1",
      ...(councilDemo ? ["council_v1"] : []),
      "fork_v1",
      "tasks_v1",
      "multi_agent_v1",
      "computer_use_v1",
      "computer_use_settings_v1",
      // What the shipping client declares (src/remote/client.ts); the lean
      // fixtures are the feed a desktop serves a client that asked for it.
      "lean_events_v1",
    ]),

    // Computer Use on the paired desktop.
    getSessionMultiAgent: async (id: string) => ({ available: true, enabled: !!teamSessions[id] }),
    setSessionMultiAgent: async (id: string, enabled: boolean) => {
      setTeamSessions(prev => ({ ...prev, [id]: enabled }));
      return { available: true, enabled };
    },
    getSessionComputerUse: async () => computerUseState(),
    setSessionComputerUse: async (_sessionId: string, enabled: boolean) => {
      setComputerUseEnabled(enabled);
      return { enabled, globalEnabled: true, effective: enabled };
    },
    getComputerUseStatus: async () => computerUseStatus(),
    setComputerUseEnabled: async (enabled: boolean) => {
      setComputerUseEnabled(enabled);
      return { ...computerUseStatus(), enabled };
    },
    requestComputerUsePermissions: async () => computerUseStatus(),
    openComputerUseSettings: async () => computerUseStatus(),

    captureConversationOperation: () => {
      const epoch = selectionEpoch.current;
      return () => selectionEpoch.current === epoch;
    },
    // Actions the harness drives for real
    openSessionOnDesktop: async (id: string, sessionId: string, guard?: { pairId: string; current(): boolean }) => {
      const desktop = desktops.find(item => item.desktopId === id);
      if (!desktop || (hosts && !hosts.has(id))) throw new Error("desktop_unavailable");
      if (guard && (guard.pairId !== desktop.pairId || !guard.current())) throw new Error("stale_desktop");
      setDesktopId(id);
      selectionEpoch.current++;
      setDraft(false);
      setSelectedSessionId(sessionId);
    },
    selectSession: async (sessionId: string) => {
      selectionEpoch.current++;
      setDraft(false);
      setSelectedSessionId(sessionId);
    },
    // The app re-reads the session when the usage sheet opens. Answer with a
    // larger figure, the way a session that spent more since the last read
    // would — the top bar and the sheet share this state, so a capture shows
    // both moving to the refreshed amount.
    refreshSessionUsage: async () => {
      if (selectedSessionId !== "sess_chat_pvalue") setUsageOverride(demoRefreshedSessionUsage);
    },
    newConversation,
    // Creating on a machine that was named outright. The harness holds one
    // desktop's catalogue, so the machine is what moves and the draft opens there
    // — the same two things the real provider does (see `newConversationOn`).
    newConversationOn: async (desktopId: string, mode?: "chat" | "workspace", workspaceId?: string) => {
      if (desktopId) setDesktopId(desktopId);
      await newConversation(mode, workspaceId);
    },
    closeConversation: () => {
      selectionEpoch.current++;
      setDraft(false);
      setSelectedSessionId("");
    },
    // A lean history row with no target fetches its command on open: the app
    // goes through the bridge (`get_tool_call_args`), the harness answers from
    // the full-feed fixture with the shipping target derivation.
    resolveToolCallTarget: async (toolCallId: string, _run?:string, fusion?:{stepId?:string;offset?:number}) => {
      if (!fusion) return leanTargetForToolCall(toolCallId);
      if (!fusion.stepId) return JSON.stringify(fusionProgressFixture(new URLSearchParams(window.location.search).get("fusion")));
      const step=fusionFixture.discussion.steps.find(s=>s.id===fusion.stepId);
      const transcript=JSON.stringify([{role:"user",content:[{type:"text",text:step?.input}]},{role:"assistant",content:[{type:"text",text:step?.output}]}]);
      return JSON.stringify({...step,transcript,next_offset:transcript.length,total_bytes:transcript.length});
    },
    switchDesktop: async (id: string) => setDesktopId(id),
    // Local-only labels, like the real store: a blank value clears the field.
    renameDesktop: async (id: string, name: string) => setDesktops(current => current.map(item =>
      item.desktopId === id ? { desktopId: item.desktopId, pairId: item.pairId, ...(name.trim() ? { name: name.trim() } : {}), ...(item.icon ? { icon: item.icon } : {}) } : item)),
    labelDesktop: async (id: string, patch: { name?: string; icon?: string }) => setDesktops(current => current.map((item) => {
      if (item.desktopId !== id) return item;
      const name = patch.name === undefined ? item.name : patch.name.trim() || undefined;
      const icon = patch.icon === undefined ? item.icon : patch.icon || undefined;
      return { desktopId: item.desktopId, pairId: item.pairId, ...(name ? { name } : {}), ...(icon ? { icon } : {}) };
    })),
    setSessionPinned: async (sessionId: string, _threadId: string, pinned: boolean) =>
      setSessionPins(current => ({ ...current, [sessionId]: pinned })),
    setWorkspacePinned: async (workspaceId: string, pinned: boolean) =>
      setWorkspacePins(current => ({ ...current, [workspaceId]: pinned })),

    // Desktop settings & skills pages
    getFusionSettings: async () => fusionSettings,
    updateFusionSettings: async (patch: FusionSettingsPatch) => {
      const next = applyFusionSettings(fusionSettings, patch);
      setFusionSettings(next);
      return next;
    },
    getDesktopSettings: async () => desktopSettings,
    updateDesktopSettings: async (patch: Partial<DesktopSettings>) => {
      setDesktopSettings(current => ({ ...current, ...patch }));
      return { ...desktopSettings, ...patch };
    },
    listSettingsModels: async (): Promise<RemoteModel[]> => {
      // Like the host, the ordinary catalogue contains only allowed CLI rows.
      const rows: RemoteModel[] = [...demoModels];
      if (new URLSearchParams(window.location.search).has("fusionSettings")) rows.push(...fusionSettingsModels);
      for (const [provider, adapter] of [["codex-cli", codexAdapter], ["opencode-cli", opencodeAdapter], ["agy-cli", agyAdapter]] as const) {
        const status = await adapter("status");
        if (status.enabled) {
          for (const { id, label, enabled, supportsImages } of status.models)
            if (enabled) rows.push({ provider, id, label, supportsImages });
        }
      }
      return rows;
    },
    // Providers and models, as the desktop reports them. Mutations are applied
    // locally so the harness shows the same list a real write would produce.
    activeDesktopId: desktopId,
    refreshModels: async () => {},
    codexAdapter,
    opencodeAdapter,
    agyAdapter,
    listProviders: async () => providers,
    updateBuiltinProvider: async (provider: any) => {
      setProviders(current => ({
        ...current,
        builtin: current.builtin.map(item => item.id === provider.id
          ? { ...item, hasApiKey: provider.updateApiKey ? !!provider.apiKey : item.hasApiKey, baseUrl: provider.baseUrl ?? item.baseUrl }
          : item),
      }));
      return providers;
    },
    upsertCustomProvider: async (provider: any) => {
      const entry = { id: provider.id, name: provider.name || provider.id, api: provider.api, baseUrl: provider.baseUrl, hasApiKey: providers.custom.find(item => item.id === provider.id)?.hasApiKey ?? false, models: provider.models };
      setProviders(current => ({
        ...current,
        custom: current.custom.some(item => item.id === provider.id)
          ? current.custom.map(item => (item.id === provider.id ? entry : item))
          : [...current.custom, entry],
      }));
      return providers;
    },
    deleteCustomProvider: async (providerId: string) => {
      setProviders(current => ({ ...current, custom: current.custom.filter(item => item.id !== providerId) }));
      return providers;
    },
    // Tasks: the phone manages the paired desktop's tasks (list rows carry no
    // prompt body, matching the wire contract; the detail does). The writes are
    // applied to `taskStore`, so what the list reads after one is what the
    // desktop would have after the same write.
    listTasks: async (): Promise<RemoteTaskRow[]> => readTasks().map(taskRowOf),
    getTask: async (taskId: string): Promise<RemoteTaskDetail> =>
      readTasks().find(task => task.id === taskId) ?? readTasks()[0]!,
    listTaskRuns: async (taskId: string): Promise<RemoteTaskRun[]> =>
      // Only the demo task that has history has any; a task the phone just
      // created has never run.
      taskId === demoTasks[0]!.id ? (demoTaskRuns.filter(Boolean) as RemoteTaskRun[]) : [],
    listTaskDeps: async () => demoTaskDeps,
    createTask: async (payload: Record<string, unknown>): Promise<RemoteTaskDetail> => {
      const created = taskFromPayload(payload, `tsk_created_${readTasks().length + 1}`);
      writeTasks([created, ...readTasks()]);
      return created;
    },
    updateTask: async (taskId: string, payload: Record<string, unknown>): Promise<RemoteTaskDetail> => {
      const found = readTasks().find(task => task.id === taskId) ?? readTasks()[0]!;
      const updated = applyTaskPayload(found, payload);
      writeTasks(readTasks().map(task => (task.id === updated.id ? updated : task)));
      return updated;
    },
    deleteTask: async (taskId: string) => {
      writeTasks(readTasks().filter(task => task.id !== taskId));
    },
    setTaskEnabled: async (taskId: string, enabled: boolean): Promise<RemoteTaskDetail> => {
      const found = readTasks().find(task => task.id === taskId) ?? readTasks()[0]!;
      const updated = { ...found, enabled };
      writeTasks(readTasks().map(task => (task.id === taskId ? updated : task)));
      return updated;
    },
    runTask: async (taskId: string): Promise<RemoteTaskDetail> =>
      readTasks().find(task => task.id === taskId) ?? readTasks()[0]!,
    listInstalledSkills: async (): Promise<InstalledSkill[]> => demoInstalledSkills,
    listAvailableSkills: async (): Promise<AvailableSkill[]> => demoAvailableSkills,
    installSkill: async () => undefined,
    uninstallSkill: async () => true,

    // Files
    listSessionFiles: async (): Promise<SessionFileListing> => demoFiles,
    // Git. The listing doubles as the repository probe: `isRepo` is what the
    // top bar's menu reads before it offers the entry at all. `?norepo=1`
    // answers as a plain directory would, which is the case a capture has to
    // show the menu *without* the Git row.
    listGitCommits: async (cursor?: string): Promise<GitGraphListing> => {
      if (noRepo) return { isRepo: false, repoName: "", path: "", commits: [], truncated: false };
      const listing = gitLanes === "window" ? demoWindowGitListing
        : gitPaged ? demoPagedGitListing
          : demoGitListing;
      if (!gitPaged) return listing;
      // Two pages, cut at a row boundary (see `gitPaged`): the cursor says which
      // half is being asked for. The first page is thirty-one rows, three screens
      // of them, so the sheet opens on part of the history only — the second page
      // is reached by the reader, not by a mount that finds nothing to scroll.
      const second = cursor === PAGED_CURSOR;
      return {
        ...listing,
        commits: second ? listing.commits.slice(-6) : listing.commits.slice(0, -6),
        truncated: !second,
        cursor: second ? "" : PAGED_CURSOR,
      };
    },
    getGitCommit: async (gitRef: string): Promise<GitCommitDetail> => ({
      ...demoGitCommitDetail,
      short: gitRef,
    }),
    listSkills: async () => demoSkills,

    // Attachments: hand back an inline preview image so image rendering
    // (auto-load, zoom, preview overlay) can be captured without a desktop.
    prepareAttachment: async (_attachment: HistoryAttachment, variant?: string): Promise<DownloadInfo> => ({
      transferId: "t1",
      name: "effect-size.png",
      mimeType: "image/png",
      size: 43_309,
      contentHash: "shot",
      previewKind: "image",
      variant: variant === "original" ? "original" : "preview",
      chunkBytes: 1024,
    }),
    cachedAttachment: () => null,
    // Absolute URL: the capture script serves the demo figures over HTTP
    // (see `assetsPort` in scripts/screenshots/scenarios.json).
    downloadAttachment: async () => ({ uri: "http://127.0.0.1:7392/effect-size.png" }) as any,

    rename: async () => undefined,
    // Fork is a Desktop write; the harness only needs the affordance to exist.
    forkConversation: async () => undefined,
    generateTitle: async () => "多巴胺与风险决策：任务不确定性下的效应方向",
    // Manual compaction: the harness shows the request being accepted, then
    // reports the outcome the divider cannot (here: nothing to compact).
    compactContext: async () => {
      if (delayedCompaction) await new Promise(resolve => setTimeout(resolve, 1500));
      return { sessionId: selectedSessionId, operationId: "cmp_shot" };
    },
    awaitCompactionOutcome: async (_session: string, _operation: string, _timeout?: number, signal?: AbortSignal) => {
      if (!delayedCompaction) return { status: "unchanged", alreadyCompacted: false, reused: false };
      // No started event: the real hook must show pending before the mock ACK,
      // and keep it until the scenario explicitly completes the operation.
      return new Promise(resolve => {
        const cleanup = () => {
          window.removeEventListener("shot:complete-compaction", complete);
          signal?.removeEventListener("abort", cancel);
        };
        const complete = () => {
          cleanup(); setCompactionFinished(true); resolve({ status: "committed" });
        };
        const cancel = () => { cleanup(); resolve({ status: "cancelled" }); };
        window.addEventListener("shot:complete-compaction", complete);
        signal?.addEventListener("abort", cancel, { once: true });
        if (signal?.aborted) cancel();
      });
    },
  });

  const timelineValue = useMemo(() => ({
    timeline,
    timelinePending: false,
    timelineSyncStatus: "idle",
    timelineError: null,
    canLoadOlderTimeline: withOlder && !olderLoaded,
    loadingOlderTimeline: false,
  }), [timeline, withOlder, olderLoaded]);

  // A scope changes which machine answers, not the active chat. Only
  // openSessionOnDesktop moves the active ID, selection and shared timeline.
  const scopes = new Map<string, MockValue>();
  for (const catalog of councilCatalogs ?? []) {
    const id = catalog.desktopId;
    if (id === desktopId) { scopes.set(id, value); continue; }
    const machine = hosts?.get(id);
    const online = !!machine;
    const phase = online ? "ready" : "stopped";
    const pairId = desktops.find(item => item.desktopId === id)!.pairId;
    scopes.set(id, withFallback({
      ...value, credentials: { ...demoCredentials, expectedDesktopId: id, pairId },
      phase, desktopOnline: online, desktopReadable: online, agentAvailable: online, hasConnectedContent: online,
      presence: { online, pairId, control: "active", agentAvailable: online, disconnected: !online },
      connectionPresentation: buildConnectionPresentation({ phase, desktopOnline: online, agentAvailable: online, desktopDisconnected: !online }),
      councilRequest: machine?.request ?? offlineRequest,
      sessions: catalog.sessions, workspaces: catalog.workspaces, selectedSessionId: "", selectedTitle: "", draft: false,
    }));
  }
  return (
    <ScopesContext.Provider value={scopes}>
      <ControlsContext.Provider value={value}>
        <TimelineContext.Provider value={timelineValue}>{children}</TimelineContext.Provider>
      </ControlsContext.Provider>
    </ScopesContext.Provider>
  );
}

const ScopesContext = createContext<Map<string, MockValue> | null>(null);
const ControlsContext = createContext<MockValue | null>(null);
const TimelineContext = createContext<MockValue | null>(null);

export type RemoteControls = MockValue;

/** Navigation and controls should not subscribe to streamed text deltas. */
export function useRemoteControls(): any {
  const value = useContext(ControlsContext);
  if (!value)
    throw new Error("useRemote must be used inside RemoteProvider");
  return value;
}

/** Ordinary demos share one surface; mixed Council binds the requested runtime. */
export function DesktopScope({ desktopId, children }: { desktopId: string; children?: ReactNode }) {
  const machine = useContext(ScopesContext)?.get(desktopId);
  return machine ? <ControlsContext.Provider value={machine}>{children}</ControlsContext.Provider> : children ?? null;
}

/** Compatibility surface for consumers that render the transcript. */
export function useRemote(): any {
  const controls = useRemoteControls();
  const timeline = useContext(TimelineContext);
  if (!timeline)
    throw new Error("useRemote must be used inside RemoteProvider");
  return useMemo(() => ({ ...controls, ...timeline }), [controls, timeline]);
}

export type { MobileAttachment };

function demoAdapter(adapter: "codex" | "opencode" | "agy") {
  const catalog = {
    codex: [["gpt-5.4", "GPT-5.4"], ["gpt-5.3-codex", "GPT-5.3 Codex"]],
    opencode: [
      ["opencode-go/subq-savant-1.4-free", "OpenCode Go · SubQ Savant 1.4"],
      ["opencode-go/glm-5.4", "OpenCode Go · GLM-5.4"],
    ],
    agy: [
      ["gemini-4-neon-high", "Antigravity · Gemini 4 Neon (High)"],
      ["gemini-4-neon-low", "Antigravity · Gemini 4 Neon (Low)"],
    ],
  } as const;
  const params = new URLSearchParams(window.location.search);
  const initial = params.get(adapter) ?? (params.has("cliModels") ? "first" : null);
  let enabled = initial !== null;
  let selection: string[] | undefined = initial === "first" ? [catalog[adapter][0][0]] : undefined;
  return async (action: string, modelIds?: string[]) => {
    if (action === "enable" || action === "disable")
      enabled = action === "enable";
    if (action === "set_models" || action === "all_models")
      selection = action === "all_models" ? undefined : modelIds;
    const models = catalog[adapter].map(([id, label]) => ({
      id,
      label,
      supportsImages: adapter === "codex" || adapter === "agy",
      supportsAudio: adapter === "agy",
      supportsVideo: adapter === "agy",
      enabled: selection?.includes(id) ?? true,
      free: id.endsWith("-free"),
    }));
    return {
      enabled,
      state: enabled ? "ready" : "disabled",
      version: { codex: "0.179.0", opencode: "2.6.7", agy: "1.6.3" }[adapter],
      checkedAtMs: null,
      modelCount: enabled ? models.filter(model => model.enabled).length : 0,
      allModels: selection === undefined,
      models,
    };
  };
}
