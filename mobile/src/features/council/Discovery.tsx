import type { CouncilDiscovery, CouncilProject, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AppState, Pressable, Text, View } from "react-native";
import { ChevronDown } from "lucide-react-native";
import type { RemoteControls } from "../../remote/RemoteContext";
import { ProjectIdea } from "./GettingStarted";
import { deciderHistory, useCouncilConfirm } from "./Decider";
import type { Tab } from "./routes";
import type { Controller } from "./useCouncil";
import { Action, Card, Content, useInk, useStyles, useWords, type Words } from "./ui";

type Command = Extract<CouncilRequest, { op: "discoverProjects" }>["action"];
type Scan = ReturnType<typeof useDiscovery>;
type Options = {
  desktopId: string; board?: CouncilSnapshot; visible: boolean; projects: boolean;
  synced: number; request: RemoteControls["councilRequest"]; refresh(): Promise<void>; live(): boolean; setTab(tab: Tab): void;
};

// Only the foreground Council workspace owns a scan. A page belongs to one
// checked snapshot: after a refresh even its unchanged groups need new stamps.
export function useDiscovery({ desktopId, board, visible, projects, synced, request, refresh, live, setTab }: Options) {
  const [active, setActive] = useState(AppState.currentState === "active");
  const [page, setPage] = useState<{ board: CouncilSnapshot; value: CouncilDiscovery; loaded: boolean }>();
  const [following, follow] = useState<boolean>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [skipping, skip] = useState(false);
  const [pending, setPending] = useState<{ board?: CouncilSnapshot; project: CouncilProject }>();
  const decider = !!board?.decider?.enabled;
  const fence = useRef(0);
  const inFlight = useRef(false);
  const enabled = active && visible;
  const current = page?.board === board ? page : undefined;
  const status = current?.value ?? board?.discovery;
  const loaded = current?.loaded;
  if (pending && (!enabled || board !== pending.board)) setPending(undefined);
  if (page && !current) setPage(undefined);
  if (current && loaded && !projects) setPage({ ...current, loaded: false, value: { ...current.value, groups: [] } });
  const generating = !!status && (!!pending || (following ?? (status.state !== "ready" && status.state !== "skipped")));
  if (status && following === undefined) follow(generating);
  useEffect(() => {
    const sub = AppState.addEventListener("change", state => setActive(state === "active"));
    return () => sub.remove();
  }, []);
  useLayoutEffect(() => () => { fence.current++; }, [board, enabled, projects]);

  const run = useCallback(async (action: Command, index = 0, project?: CouncilProject, flashRevision?: number) => {
    if (!enabled || !board || !status || inFlight.current) return;
    const ticket = fence.current;
    inFlight.current = true;
    setBusy(true); setFailed(false);
    if (action === "restart") follow(true);
    try {
      const reply = await request(desktopId, { op: "discoverProjects", action, scopeId: board.scopeId, generation: status.generation, page: index,
        ...(project && { projectId: project.id, projectRevision: project.revision }),
        ...(flashRevision !== undefined && { flashRevision }) });
      if (ticket !== fence.current) return;
      if (!reply.signedIn || !reply.enabled || reply.scopeId !== board.scopeId) {
        setFailed(true); void refresh(); return;
      }
      const value = reply.discovery;
      const expected = action === "poll" ? status.targetId : project?.id;
      if (!value || value.state === "new" || (expected && value.targetId !== expected && value.state !== "skipped")
          || (value.targetId && value.groups.some(g => g.projectId !== value.targetId || g.generation !== value.generation))) {
        setFailed(true);
        if (flashRevision !== undefined) void refresh();
        return;
      }
      setPage({ board, value, loaded: value.state === "ready" });
      if (value.state === "skipped") { follow(false); setTab("today"); }
      else if (value.state === "ready") {
        follow(false); setTab("projects");
        // A long first scan may outlive the board’s confirmation window.
        if (Date.now() - synced >= 60_000) void refresh();
      }
      else follow(true);
    } catch (error) {
      if (ticket === fence.current) {
        setFailed(true);
        if (project) follow(false);
        // Reconcile an uncertain paid request or changed permission with a read, never a replay.
        if (project || flashRevision !== undefined || (error instanceof Error && /COUNCIL_(SCOPE|AUTH|SIGN_IN|DISABLED|FORBIDDEN|ACCESS|PERMISSION|STALE)/.test(error.message))) void refresh();
      }
    } finally {
      inFlight.current = false;
      setBusy(false);
      if (action === "skip") skip(false);
    }
  }, [synced, board, desktopId, enabled, refresh, request, setTab, status]);

  useEffect(() => {
    // Wait for navigation out of detail before starting. A new snapshot or
    // loss of visibility invalidates the confirmation instead of replaying it.
    if (pending) {
      const timer = setTimeout(() => { setPending(undefined); void run("restart", 0, pending.project); }, 0);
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
  const revision = board?.flashDiscovery === true && board.decider?.enabled ? board.decider.revision : undefined;
  const flash = revision === undefined ? undefined : (action: "start" | "restart") => {
    if (!busy && !skipping && live()) void run(action, 0, undefined, revision);
  };
  return { status, generating, busy, failed, enabled, skipping, decider, target, flash, run, skip: () => skip(true),
    canFind: active && !busy && !!status && status.state !== "running",
    find: (project: CouncilProject) => setPending({ project, board }),
    leave: () => { follow(false); setTab("today"); },
    results: enabled && !busy && !failed && loaded ? status : undefined };
}

function Counts({ status }: { status: CouncilDiscovery }) {
  const w = useWords(); const s = useStyles();
  const { processed, total, messages, partial, failed, excluded, eligible } = status;
  const details = [eligible !== undefined && w(`可归入项目的未分配会话 ${eligible} 段`, `${eligible} eligible unassigned`),
    partial && w(`${partial} 段抽样读取`, `${partial} sampled`), failed && w(`${failed} 段无法读取`, `${failed} unreadable`),
    excluded && w(`${excluded} 段已排除`, `${excluded} excluded`)].filter(Boolean);
  return <View style={{ gap: 4 }}>
    <Text style={s.accent}>{w(`已处理 ${processed} / ${total} 段会话 · ${messages} 条消息`, `${processed} / ${total} conversations · ${messages} messages`)}</Text>
    {!!details.length && <Text style={s.hint}>{details.join(" · ")}</Text>}
  </View>;
}

function flashNotice(w: Words) {
  return w("本次通过 Future 付费调用一次 DeepSeek Flash，在全部会话中查找项目，只更新建议。仅发送脱敏后的工作区简称、会话标题和你的消息摘录（每段会话最多取前两条）。",
    "This scan makes one paid DeepSeek Flash call via Future to find projects across your history. It sends sanitized workspace short names, chat titles and excerpts from your first one or two messages per chat. Only suggestions change.");
}

export function Generating({ scan }: { scan: Scan }) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const status = scan.status!;
  const { state, total, processed } = status;
  const error = state === "error" || scan.failed;
  const flash = !status.targetId && (state === "new" || state === "error") ? scan.flash : undefined;
  const prompt = scan.decider && state === "new" && !error;
  const cannotRetry = !!status.targetId && (!scan.target || scan.target.paused);
  return <Content testID="council-generating">
    <View style={s.group}>
      <Text accessibilityRole="header" style={s.title}>{prompt || flash ? w("整理历史会话？", "Organize conversation history?") : w("正在整理历史会话", "Organizing conversation history")}</Text>
      {scan.target && <Text style={s.title}>{scan.target.name}</Text>}
      <Text style={s.text}>{w("工作电脑先看工作区、会话标题和你最早说明需求的两条消息，不足两条也可以。需要时再看你后续的消息，不读助手回复。", "Your work computer starts with the workspace, title and up to two of your earliest messages that describe the task. It can read more of your messages if needed, never assistant replies.")}</Text>
      <Card>
        {(!flash || state !== "new") && <>
          <Counts status={status} />
          <View accessibilityRole="progressbar" accessibilityValue={total ? { min: 0, max: total, now: processed } : undefined}
            style={{ height: 6, borderRadius: 3, backgroundColor: ink.wash }}>
            <View style={{ flex: 1, width: `${total ? 100 * processed / total : 0}%`, borderRadius: 3, backgroundColor: ink.accent }} />
          </View>
        </>}
        {flash ? <Text testID="council-flash-notice" style={s.warn}>{flashNotice(w)}</Text>
          : !scan.decider ? <Text style={s.hint}>{w("在工作电脑上整理。", "Your computer organizes suggestions locally.")}</Text>
          : (!scan.flash || !!status.targetId) && <Text style={s.warn}>{deciderHistory(w)}</Text>}
        <Text style={s.hint}>{w("你确认后才会创建项目或加入会话。已有会话不会换项目。", "You confirm before creating projects or adding conversations. Conversations already in a project stay there.")}</Text>
      </Card>
      {error && <Text accessibilityRole="alert" style={s.warn}>{flash && scan.failed
        ? w("未能确认本次整理的状态。再次使用 Flash 需要重新确认。", "Couldn’t verify the scan. Using Flash again requires your confirmation.")
        : scan.failed ? w("暂时无法获取进度，请重试。", "Could not check progress. Please retry.") : w("整理未完成，可以重新开始。", "The scan stopped before it finished.")}</Text>}
      {flash && <Action primary testID="council-discovery-start" label={state === "new" ? w("用 Flash 开始整理", "Start with Flash") : w("用 Flash 重新整理", "Rescan with Flash")}
        disabled={scan.busy || scan.skipping || !scan.enabled} onPress={() => flash(state === "new" ? "start" : "restart")} />}
      {!flash && prompt && <Action primary label={w("开始整理", "Start scan")} disabled={scan.busy || !scan.enabled} onPress={() => void scan.run("start")} />}
      {!flash && error && <Action primary label={w("重试", "Retry")} disabled={scan.busy || !scan.enabled || cannotRetry}
        onPress={() => void (state === "error" ? scan.run("restart", 0, scan.target) : scan.run(state === "new" ? "start" : "poll"))} />}
      <Action testID="council-discovery-skip" label={w("跳过", "Skip")} disabled={!scan.enabled || scan.skipping} onPress={scan.skip} />
      {(!scan.enabled || scan.failed) && <Action label={w("先看奏折", "Go to Today")} onPress={scan.leave} />}
    </View>
  </Content>;
}

// Render just the chosen review. Unmounting the previous ProjectIdea also
// revokes its native confirmation, even if the new group reuses session IDs.
export function IdeaList({ c, groups, generation, minNewSessions }: { c: Controller } & Pick<CouncilDiscovery, "groups" | "minNewSessions"> & { generation?: string }) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const [selected, select] = useState<string>();
  return <View>{groups.map((group, index) => {
    const distinct = new Map<string, typeof group.sessions[number]>();
    for (const session of group.sessions) {
      const previous = distinct.get(session.id);
      // Conflicting stamps cannot authorize a write.
      if (!previous) distinct.set(session.id, session);
      else if (previous.submitStamp !== session.submitStamp) distinct.set(session.id, { ...previous, submitStamp: undefined });
    }
    const sessions = [...distinct.values()];
    const key = JSON.stringify([generation, minNewSessions, group.generation, group.projectId, group.projectRevision,
      group.name, group.workstreams, sessions.map(x => [x.id, x.submitStamp])]);
    const open = selected === key;
    const title = c.data.projects.find(p => p.id === group.projectId)?.name ?? group.name;
    const label = group.projectId === undefined ? w(`新建 · ${title}`, `New · ${title}`) : w(`加入「${title}」`, `Add to ${title}`);
    const count = w(`${sessions.length} 段会话`, sessions.length === 1 ? "1 chat" : `${sessions.length} chats`);
    return <View key={key}>
      <Pressable testID={`council-suggestion-${index}`} accessibilityRole="button" accessibilityLabel={`${label} · ${count}`}
        accessibilityState={{ expanded: open }} onPress={() => select(open ? undefined : key)} style={[s.row, s.control]}>
        <Text style={[s.actionText, s.fill]} numberOfLines={2}>{label}</Text>
        <Text style={s.hint}>{count}</Text>
        <ChevronDown color={ink.accent} size={18} style={{ transform: [{ rotate: open ? "180deg" : "0deg" }] }} />
      </Pressable>
      {open && <ProjectIdea c={c} {...group} sessions={sessions} minNewSessions={minNewSessions} />}
    </View>;
  })}</View>;
}

function ScanSummary({ results }: { results: CouncilDiscovery }) {
  const s = useStyles(); const w = useWords();
  const { targetId, groups, minNewSessions, stale, failed } = results;
  const empty = !groups.length && !stale;
  return <>
    {results.method === "flash" && <Text testID="council-discovery-method" style={s.hint}>{w("本次建议由 DeepSeek Flash 生成。", "DeepSeek Flash generated these suggestions.")}</Text>}
    {results.method === "localFallback" && <Text testID="council-discovery-method" style={s.warn}>{w("Flash 不可用或返回了无效结果，已改用本地整理。不会自动重试。", "Flash was unavailable or returned an invalid result. Your computer used local suggestions and won’t retry automatically.")}</Text>}
    {results.method === "local" && <Text testID="council-discovery-method" style={s.hint}>{w("可用线索不足，已在本地整理，未调用 Flash。", "Not enough usable evidence. Your computer scanned locally without calling Flash.")}</Text>}
    {(empty || !!(results.partial || failed || results.excluded)) && <Counts status={results} />}
    {groups.length > 0 && <Text style={s.hint}>{w("点开核对，确认后才归入项目。原会话保留。", "Open to review. Confirm to file. History stays in place.")}</Text>}
    {empty && <View testID="council-discovery-empty" style={s.group}>
      <Text style={s.hint}>{targetId ? w("暂无可加入的相关会话。", "No related conversations to add.") : w("没有找到新的项目。", "No new projects found.")}</Text>
      {!targetId && minNewSessions !== undefined && minNewSessions > 1 && <Text style={s.hint}>{w(
        `至少要有 ${minNewSessions} 段相关的未分配会话，才会建议新建项目。`,
        `New project suggestions need at least ${minNewSessions} related conversations not yet in a project.`)}</Text>}
    </View>}
    {failed > 0 && <Text testID="council-discovery-read-failure" style={s.warn}>{targetId
      ? w("部分会话无法读取。稍后可在项目中再次查找相关会话。", "Some conversations couldn’t be read. Try Find related conversations again in this project later.")
      : w("部分会话无法读取，稍后可点「重新整理」重试。", "Some conversations couldn’t be read. Choose Rescan to retry later.")}</Text>}
    {stale > 0 && <Text style={s.warn}>{w(`本页有 ${stale} 组会话已变更或隐藏，请重新整理。`, `${stale} groups on this page changed or were hidden. Rescan to update them.`)}</Text>}
  </>;
}

export function Suggestions({ c, scan }: { c: Controller; scan: Scan }) {
  const s = useStyles(); const w = useWords();
  const { results, run, busy, enabled, failed, flash } = scan;
  const rescan = scan.status?.targetId
    ? flash ? w("用 Flash 整理全部", "Rescan all with Flash") : w("整理全部", "Rescan all")
    : flash ? w("用 Flash 重新整理", "Rescan with Flash") : w("重新整理", "Rescan");
  const ask = useCouncilConfirm(c, busy || !enabled);
  function restart() {
    if (!scan.decider && !scan.status?.targetId) { void run("restart"); return; }
    const detail = w("将重新整理所有项目，替换上次的建议。", "Rescan all projects and replace previous suggestions?");
    if (flash) ask(rescan, `${detail}\n${flashNotice(w)}`, () => flash("restart"), rescan);
    else ask(rescan, scan.decider ? `${detail}\n${deciderHistory(w)}` : detail, () => void run("restart"));
  }
  return <View testID="council-project-ideas" style={s.group}>
    <View style={s.row}>
      <Text style={[s.title, s.fill]}>{scan.status?.targetId ? w("相关会话", "Related conversations") : w("项目整理建议", "Project suggestions")}{results && ` · ${results.count}`}</Text>
      <Action testID="council-discovery-restart" label={rescan} disabled={busy || !enabled} onPress={restart} />
    </View>
    {scan.target && !results?.groups.length && <Text style={s.accent} numberOfLines={1}>{scan.target.name}</Text>}
    {scan.decider && !flash && <Text style={s.hint}>{w("重新整理会消耗账号额度，并将会话和项目信息片段发给 Future 平台的 Decider。", "Rescanning sends conversation excerpts and project details to Decider on the Future platform and uses account credits.")}</Text>}
    {failed && <>
      <Text style={s.warn}>{w("未能更新建议。请重新核对项目后再查找。", "Couldn’t update suggestions. Check the project before searching again.")}</Text>
      <Action label={w("重试", "Retry")} disabled={!enabled} onPress={() => void run("poll")} />
    </>}
    {busy && <Text style={s.hint}>{w("正在获取项目建议…", "Loading suggestions…")}</Text>}
    {results && <>
      <ScanSummary results={results} />
      {results.pages > 1 && <View style={s.wrap}>
        <Action label={w("上一页", "Previous")} disabled={!results.page} onPress={() => void run("poll", results.page - 1)} />
        <Text style={s.hint}>{`${results.page + 1} / ${results.pages}`}</Text>
        <Action label={w("下一页", "Next")} disabled={results.page + 1 >= results.pages} onPress={() => void run("poll", results.page + 1)} />
      </View>}
      <IdeaList c={c} groups={results.groups} generation={results.generation} minNewSessions={results.minNewSessions} />
    </>}
  </View>;
}
