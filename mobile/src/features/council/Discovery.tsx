import type { CouncilDiscovery, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AppState, Text, View } from "react-native";
import type { RemoteControls } from "../../remote/RemoteContext";
import { ProjectIdea } from "./GettingStarted";
import type { Tab } from "./routes";
import type { Controller } from "./useCouncil";
import { Action, Card, Content, useInk, useStyles, useWords } from "./ui";

type Command = Extract<CouncilRequest, { op: "discoverProjects" }>["action"];
type Scan = ReturnType<typeof useDiscovery>;
type Options = {
  desktopId: string; board?: CouncilSnapshot; visible: boolean; projects: boolean;
  synced: number; request: RemoteControls["councilRequest"]; refresh(): Promise<void>; setTab(tab: Tab): void;
};

// Only the foreground Council workspace owns a scan. A page belongs to one
// checked snapshot: after a refresh even its unchanged groups need new stamps.
export function useDiscovery({ desktopId, board, visible, projects, synced, request, refresh, setTab }: Options) {
  const [active, setActive] = useState(AppState.currentState === "active");
  const [page, setPage] = useState<{ board: CouncilSnapshot; value: CouncilDiscovery; loaded: boolean }>();
  const [following, follow] = useState<boolean>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [skipping, skip] = useState(false);
  const fence = useRef(0);
  const inFlight = useRef(false);
  const enabled = active && visible;
  const current = page?.board === board ? page : undefined;
  const status = current?.value ?? board?.discovery;
  const loaded = current?.loaded;
  if (page && !current) setPage(undefined);
  if (current && loaded && !projects) setPage({ ...current, loaded: false, value: { ...current.value, groups: [] } });
  const generating = !!status && (following ?? (status.state !== "ready" && status.state !== "skipped"));
  if (status && following === undefined) follow(generating);
  useEffect(() => {
    const sub = AppState.addEventListener("change", state => setActive(state === "active"));
    return () => sub.remove();
  }, []);
  useLayoutEffect(() => () => { fence.current++; }, [board, enabled, projects]);

  const run = useCallback(async (action: Command, index = 0) => {
    if (!enabled || !board || !status || inFlight.current) return;
    const ticket = fence.current;
    inFlight.current = true;
    setBusy(true); setFailed(false);
    if (action === "restart") follow(true);
    try {
      const reply = await request(desktopId, { op: "discoverProjects", action, scopeId: board.scopeId, generation: status.generation, page: index });
      if (ticket !== fence.current) return;
      if (!reply.signedIn || !reply.enabled || reply.scopeId !== board.scopeId) {
        setFailed(true); void refresh(); return;
      }
      const value = reply.discovery;
      if (!value || value.state === "new") { setFailed(true); return; }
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
        if (error instanceof Error && /COUNCIL_(SCOPE|AUTH|SIGN_IN|DISABLED|FORBIDDEN|ACCESS)/.test(error.message)) void refresh();
      }
    } finally {
      inFlight.current = false;
      setBusy(false);
      if (action === "skip") skip(false);
    }
  }, [synced, board, desktopId, enabled, refresh, request, setTab, status]);

  useEffect(() => {
    if (!enabled || busy || !status) return;
    if (failed && !skipping) return;
    const running = generating && status.state === "running";
    const start = generating && status.state === "new";
    const load = (generating || projects) && !loaded && status.state === "ready";
    // A summary cannot finish an in-progress visit. Ask for the current
    // generation explicitly, even if another device skipped the scan.
    const skipped = generating && status.state === "skipped";
    if (!skipping && !start && !running && !load && !skipped) return;
    const timer = setTimeout(() => void run(skipping ? "skip" : start ? "start" : "poll"), running && !skipping ? 1000 : 0);
    return () => clearTimeout(timer);
  }, [enabled, busy, failed, generating, loaded, projects, run, skipping, status]);

  return { status, generating, busy, failed, enabled, skipping, run, skip: () => skip(true),
    leave: () => { follow(false); setTab("today"); },
    results: enabled && !busy && !failed && loaded ? status : undefined };
}

function Counts({ status }: { status: CouncilDiscovery }) {
  const w = useWords(); const s = useStyles();
  const { processed, total, messages, partial, failed, excluded } = status;
  const details = [partial && w(`${partial} 段过长，只读了部分`, `${partial} truncated`), failed && w(`${failed} 段无法读取`, `${failed} unreadable`),
    excluded && w(`${excluded} 段已排除`, `${excluded} excluded`)].filter(Boolean);
  return <View style={{ gap: 4 }}>
    <Text style={s.accent}>{w(`已处理 ${processed} / ${total} 段会话 · ${messages} 条消息`, `${processed} / ${total} conversations · ${messages} messages`)}</Text>
    {!!details.length && <Text style={s.hint}>{details.join(" · ")}</Text>}
  </View>;
}

export function Generating({ scan }: { scan: Scan }) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const status = scan.status!;
  const { state, total, processed } = status;
  const error = state === "error" || scan.failed;
  return <Content testID="council-generating">
    <View style={[s.group, { paddingTop: 36 }]}>
      <Text accessibilityRole="header" style={s.hero}>{w("正在整理历史会话", "Organizing conversation history")}</Text>
      <Text style={s.text}>{w("工作电脑正在逐一阅读可见的历史会话，按讨论的内容整理项目。", "Your work computer reads the messages in your conversation history and groups related conversations into projects.")}</Text>
      <Card>
        <Counts status={status} />
        <View accessibilityRole="progressbar" accessibilityValue={total ? { min: 0, max: total, now: processed } : undefined}
          style={{ height: 6, borderRadius: 3, backgroundColor: ink.wash }}>
          <View style={{ flex: 1, width: `${total ? 100 * processed / total : 0}%`, borderRadius: 3, backgroundColor: ink.accent }} />
        </View>
        <Text style={s.hint}>{w("仅在工作电脑上分析，不上传会话，不调用付费模型。已有项目不会改动。", "Analysis stays on your work computer. No uploads or paid models. Existing projects stay as they are.")}</Text>
      </Card>
      {error && <Text accessibilityRole="alert" style={s.warn}>{scan.failed ? w("暂时无法获取进度，请重试。", "Could not check progress. Please retry.") : w("整理未完成，可以重新开始。", "The scan stopped before it finished.")}</Text>}
      {error && <Action primary label={w("重试", "Retry")} disabled={scan.busy || !scan.enabled} onPress={() => void scan.run(state === "error" ? "restart" : state === "new" ? "start" : "poll")} />}
      <Action testID="council-discovery-skip" label={w("跳过", "Skip")} disabled={!scan.enabled || scan.skipping} onPress={scan.skip} />
      {(!scan.enabled || scan.failed) && <Action label={w("先看奏折", "Go to Today")} onPress={scan.leave} />}
    </View>
  </Content>;
}

export function Suggestions({ c, scan }: { c: Controller; scan: Scan }) {
  const s = useStyles(); const w = useWords();
  const { results, run, busy, enabled, failed } = scan;
  return <View testID="council-project-ideas" style={s.group}>
    <View style={s.row}>
      <Text style={[s.title, s.fill]}>{w("建议创建的项目", "Suggested projects")}{results && ` · ${results.count}`}</Text>
      <Action testID="council-discovery-restart" label={w("重新整理", "Rescan")} disabled={busy || !enabled} onPress={() => void run("restart")} />
    </View>
    {failed && <Action label={w("重试", "Retry")} disabled={!enabled} onPress={() => void run("poll")} />}
    {busy && <Text style={s.hint}>{w("正在获取项目建议…", "Loading suggestions…")}</Text>}
    {results && <>
      <Counts status={results} />
      <Text style={s.hint}>{results.count ? w("按会话内容整理。确认后才会创建，原会话保留。", "Grouped by message content. Confirm to create a project. History stays in place.") : w("没有找到新的项目。", "No new projects found.")}</Text>
      {results.stale > 0 && <Text style={s.warn}>{w(`本页有 ${results.stale} 组会话已变更或隐藏，请重新整理。`, `${results.stale} groups on this page changed or were hidden. Rescan to update them.`)}</Text>}
      {results.pages > 1 && <View style={s.wrap}>
        <Action label={w("上一页", "Previous")} disabled={!results.page} onPress={() => void run("poll", results.page - 1)} />
        <Text style={s.hint}>{`${results.page + 1} / ${results.pages}`}</Text>
        <Action label={w("下一页", "Next")} disabled={results.page + 1 >= results.pages} onPress={() => void run("poll", results.page + 1)} />
      </View>}
      {results.groups.map(group => <ProjectIdea key={JSON.stringify(group.sessions.map(x => x.id))} c={c} {...group} />)}
    </>}
  </View>;
}
