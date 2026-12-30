import { collectCouncilDiscovery, type CouncilDiscovery, type CouncilProject, type CouncilRequest, type CouncilSnapshot } from "@future-os/remote-protocol";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ActivityIndicator, AppState, Text, View } from "react-native";
import type { RemoteControls } from "../../remote/RemoteContext";
import { IdeaList } from "./IdeaList";
import { scanNotice, useCouncilConfirm } from "./Decider";
import type { Tab } from "./routes";
import type { Controller } from "./useCouncil";
import { Action, Content, useInk, useStyles, useWords } from "./ui";

type Command = Extract<CouncilRequest, { op: "discoverProjects" }>["action"];
type Scan = ReturnType<typeof useDiscovery>;
type Options = {
  desktopId: string; board?: CouncilSnapshot; visible: boolean; projects: boolean;
  synced: number; request: RemoteControls["councilRequest"]; refresh(): Promise<void>; live(): boolean; setTab(tab: Tab): void;
};

// Only the foreground Council workspace owns a scan. Results belong to one
// checked snapshot: after a refresh even unchanged groups need new stamps.
export function useDiscovery({ desktopId, board, visible, projects, synced, request, refresh, live, setTab }: Options) {
  const [active, setActive] = useState(AppState.currentState === "active");
  const [page, setPage] = useState<{ board: CouncilSnapshot; value: CouncilDiscovery; loaded: boolean }>();
  const [following, follow] = useState<boolean>();
  const [landing, setLanding] = useState(0);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [skipping, skip] = useState(false);
  const [pending, setPending] = useState<{ board?: CouncilSnapshot; project: CouncilProject }>();
  const decider = !!board?.decider?.enabled;
  const includeHistory = board?.projectHistoryDiscovery === true;
  const fence = useRef(0);
  const inFlight = useRef(false);
  const enabled = active && visible;
  const current = page?.board === board ? page : undefined;
  const status = current?.value ?? board?.discovery;
  const loaded = current?.loaded;
  if (pending && (!enabled || board !== pending.board)) setPending(undefined);
  if (page && !current) setPage(undefined);
  if (landing && !projects) setLanding(0);
  if (current && loaded && !projects) setPage({ ...current, loaded: false, value: { ...current.value, groups: [] } });
  const generating = !!status && (!!pending || (following ?? (status.state !== "ready" && status.state !== "skipped")));
  if (status && following === undefined) follow(generating);
  useEffect(() => {
    const sub = AppState.addEventListener("change", state => setActive(state === "active"));
    return () => sub.remove();
  }, []);
  useLayoutEffect(() => () => { fence.current++; }, [desktopId, board, enabled, projects]);

  const run = useCallback(async (action: Command, project?: CouncilProject, discoveryRevision?: number) => {
    if (!enabled || !board || !status || inFlight.current || !live()) return;
    const ticket = fence.current;
    const valid = () => ticket === fence.current && live();
    const invalid = new Error("Invalid discovery");
    const checked = (reply: CouncilSnapshot) => {
      if (!reply.signedIn || !reply.enabled || reply.scopeId !== board.scopeId) throw new Error("COUNCIL_SCOPE");
      const value = reply.discovery;
      const expected = action === "poll" ? status.targetId : project?.id;
      if (!value || value.state === "new" || (value.state !== "skipped" && value.targetId !== expected)
          || value.groups.some(g => (value.targetId && g.projectId !== value.targetId)
            || ((value.targetId || g.generation !== undefined) && g.generation !== value.generation))) {
        throw invalid;
      }
      return value;
    };
    inFlight.current = true;
    setBusy(true); setFailed(false);
    if (action === "restart") follow(true);
    let collecting = false;
    try {
      const reply = await request(desktopId, { op: "discoverProjects", action, scopeId: board.scopeId, generation: status.generation, page: 0,
        ...(project && { projectId: project.id, projectRevision: project.revision }),
        ...(discoveryRevision !== undefined && { discoveryRevision, includeProjectNames: true as const }),
        ...(discoveryRevision !== undefined && includeHistory && { includeProjectHistory: true as const }) });
      if (!valid()) return;
      const first = checked(reply);
      if (first.state === "ready" && action !== "skip") {
        // Retain the generation, not a partial list. A failed read must only
        // retry a poll, even if the first page came from a paid start.
        collecting = true;
        setPage({ board, value: { ...first, groups: [] }, loaded: false });
        const value = await collectCouncilDiscovery(first, async index => {
          if (!valid()) return;
          const part = await request(desktopId, { op: "discoverProjects", action: "poll", scopeId: board.scopeId, generation: first.generation, page: index });
          if (valid()) return checked(part);
        });
        if (!valid()) return;
        // Only a completed scan, not a routine page reload, resets the
        // Projects scroll position. Keep the landing through a board refresh.
        setTab("projects");
        if (generating || action !== "poll") setLanding(n => n + 1);
        setPage({ board, value, loaded: true });
        follow(false);
        // A long first scan may outlive the board’s confirmation window.
        if (Date.now() - synced >= 60_000) void refresh();
      } else {
        setPage({ board, value: first, loaded: false });
        if (first.state === "skipped" || action === "skip") { follow(false); setTab(board.chat ? "chat" : "today"); }
        else follow(true);
      }
    } catch (error) {
      if (valid()) {
        setFailed(true);
        const lostTarget = project && !collecting && error !== invalid;
        if (lostTarget) follow(false);
        // Reconcile an uncertain paid request or changed permission with a read, never a replay.
        if (lostTarget || (!collecting && discoveryRevision !== undefined) || (error instanceof Error && /COUNCIL_(SCOPE|AUTH|SIGN_IN|DISABLED|FORBIDDEN|ACCESS|PERMISSION|STALE)/.test(error.message))) void refresh();
      }
    } finally {
      inFlight.current = false;
      setBusy(false);
      if (action === "skip") skip(false);
    }
  }, [synced, board, desktopId, enabled, generating, includeHistory, live, refresh, request, setTab, status]);

  useEffect(() => {
    // Wait for navigation out of detail before starting. A new snapshot or
    // loss of visibility invalidates the confirmation instead of replaying it.
    if (pending) {
      const timer = setTimeout(() => { setPending(undefined); void run("restart", pending.project); }, 0);
      return () => clearTimeout(timer);
    }
    if (!enabled || busy || !status) return;
    if (failed && !skipping) return;
    const running = generating && status.state === "running";
    const start = generating && status.state === "new" && !decider;
    const load = (generating || projects) && !loaded && status.state === "ready";
    // A summary cannot finish an in-progress visit. Ask for the current
    // generation explicitly, even if another device skipped the scan.
    const skipped = generating && status.state === "skipped";
    if (!skipping && !start && !running && !load && !skipped) return;
    const timer = setTimeout(() => void run(skipping ? "skip" : start ? "start" : "poll"), running && !skipping ? 1000 : 0);
    return () => clearTimeout(timer);
  }, [enabled, busy, failed, generating, loaded, projects, run, skipping, status, decider, pending]);

  const target = board?.projects.find(p => p.id === status?.targetId);
  // Only a disclosed button can opt in. No grant lives in state, a timer or a page.
  const revision = board?.defaultDiscovery === true && board.decider?.enabled ? board.decider.revision : undefined;
  const globalScan = (action: "start" | "restart") => {
    if (!busy && !skipping) void run(action, undefined, revision);
  };
  return { status, generating, landing, busy, failed, enabled, skipping, decider, target, globalScan, usesDefault: revision !== undefined, includeHistory, run, skip: () => skip(true),
    canFind: active && !busy && !!status && status.state !== "running",
    find: (project: CouncilProject) => setPending({ project, board }),
    leave: () => { follow(false); setTab("today"); },
    results: enabled && !busy && !failed && loaded ? status : undefined };
}

function ScanProgress({ status: { state, processed, total } }: { status: CouncilDiscovery }) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  if (state === "running" && total > 0 && processed >= 0 && processed < total) {
    const percent = Math.min(99, Math.round(100 * processed / total));
    const label = w(`已读取 ${processed} / ${total} 段会话`, `Read ${processed} / ${total} conversations`);
    return <>
      <View style={s.row}>
        <Text style={[s.hint, s.fill]}>{label}</Text><Text style={s.accent}>{`${percent}%`}</Text>
      </View>
      <View accessible testID="council-reading-progress" accessibilityRole="progressbar" accessibilityLabel={label}
        accessibilityValue={{ min: 0, now: processed, max: total }} style={{ height: 6, borderRadius: 3, backgroundColor: ink.line }}>
        <View style={{ height: 6, borderRadius: 3, backgroundColor: ink.accent, width: `${100 * processed / total}%` }} />
      </View>
    </>;
  }
  const grouping = state === "running" && total > 0 && processed >= total;
  return <View style={s.row}>
    <ActivityIndicator color={ink.accent} />
    <Text style={s.hint}>{grouping ? w("正在将会话归入项目…", "Grouping conversations by project…")
      : state === "ready" ? w("正在获取项目建议…", "Loading suggestions…") : w("正在读取会话…", "Reading conversations…")}</Text>
  </View>;
}

export function Generating({ scan }: { scan: Scan }) {
  const w = useWords(); const s = useStyles();
  const { state, targetId } = scan.status!;
  const error = state === "error" || scan.failed;
  const prompt = scan.decider && (state === "new" || state === "error");
  const cannotRetry = !!targetId && (!scan.target || scan.target.paused);
  function proceed() {
    if (state === "new") scan.globalScan("start");
    else if (state !== "error") void scan.run("poll");
    else if (targetId) void scan.run("restart", scan.target);
    else scan.globalScan("restart");
  }
  return <Content testID="council-generating">
    <View style={s.group}>
      <Text accessibilityRole="header" style={s.title}>{error ? w("整理未完成", "Scan incomplete") : prompt ? w("整理历史会话？", "Organize past conversations?") : w("正在整理历史会话", "Organizing past conversations")}</Text>
      {scan.target && <Text style={s.title}>{scan.target.name}</Text>}
      {scan.failed && <Text accessibilityRole="alert" style={s.warn}>{w("暂时无法获取进度。", "Could not check progress.")}</Text>}
      {prompt && <Text style={s.warn}>{scanNotice(w, !targetId && scan.usesDefault, scan.includeHistory)}</Text>}
      {prompt || error ? <Action primary testID="council-discovery-start"
        label={prompt && state === "new" ? w("开始整理", "Start scan") : state === "error" && !targetId ? w("重新整理", "Rescan") : w("重试", "Retry")}
        disabled={scan.busy || scan.skipping || !scan.enabled || cannotRetry} onPress={proceed} /> : <ScanProgress status={scan.status!} />}
      <Action testID="council-discovery-skip" label={w("跳过", "Skip")} disabled={!scan.enabled || scan.skipping} onPress={scan.skip} />
      {(!scan.enabled || scan.failed) && <Action label={w("先看待办", "Open To-dos")} onPress={scan.leave} />}
    </View>
  </Content>;
}


export function Suggestions({ c, scan }: { c: Controller; scan: Scan }) {
  const s = useStyles(); const w = useWords();
  const { results, run, busy, enabled, failed } = scan;
  const rescan = w("重新整理", "Rescan");
  const scoped = !!scan.status?.targetId;
  const ask = useCouncilConfirm(c, busy || !enabled, scan.status);
  function restart() {
    if (!scan.decider && !scoped) { scan.globalScan("restart"); return; }
    const detail = scan.decider ? scanNotice(w, scan.usesDefault, scan.includeHistory) : w("将重新整理所有项目，替换上次建议。", "Rescan all projects and replace previous suggestions?");
    ask(rescan, detail, () => scan.globalScan("restart"), rescan);
  }
  const toolbar = <>
    <Text accessibilityRole="header" style={[s.title, { flexGrow: 1 }]}>{scoped ? w("相关会话", "Related conversations") : w("项目建议", "Project suggestions")}{results && ` · ${results.count}`}</Text>
    <Action compact testID="council-discovery-restart" label={rescan} disabled={busy || !enabled} onPress={restart} />
  </>;
  return <View testID="council-project-ideas" style={s.group}>
    {results?.method === "localFallback" && <Text style={s.hint}>{w("这次已改用本地整理。", "Organized locally instead.")}</Text>}
    {results?.method === "reused" && <Text style={s.hint}>{w("沿用了上次的建议。", "Reused previous suggestions.")}</Text>}
    {results ? <IdeaList key={results.generation} c={c} toolbar={toolbar} groups={results.groups} generation={results.generation} minNewSessions={results.minNewSessions} stale={results.stale} />
      : <View style={s.wrap}>{toolbar}</View>}
    {scan.target && !results?.groups.length && <Text style={s.accent} numberOfLines={1}>{scan.target.name}</Text>}
    {failed && <>
      <Text style={s.warn}>{w("未能更新建议。", "Couldn’t update suggestions.")}</Text>
      <Action label={w("重试", "Retry")} disabled={!enabled} onPress={() => void run("poll")} />
    </>}
    {busy && <Text style={s.hint}>{w("正在获取项目建议…", "Loading suggestions…")}</Text>}
    {results && !results.count && !results.stale && <Text testID="council-discovery-empty" style={s.hint}>{scoped ? w("暂无可加入的相关会话。", "No related conversations to add.") : w("没有找到新的项目。", "No new projects found.")}</Text>}
    {!!results?.failed && <Text testID="council-discovery-read-failure" style={s.warn}>{w("部分会话无法读取。", "Some conversations couldn’t be read.")}</Text>}
    {!!results?.stale && <Text style={s.warn}>{w("建议已变更，请重新整理。", "Suggestions changed. Rescan to update them.")}</Text>}
  </View>;
}
