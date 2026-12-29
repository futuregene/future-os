import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { Text, View } from "react-native";
import type { CouncilEntry, CouncilMutation, CouncilSnapshot, CouncilWorkControl } from "@future-os/remote-protocol";
import { slot } from "./journal";
import type { Route, ScreenProps, WorkView } from "./routes";
import { Action, Card, Content, Field, confirmAction, labels, time, useFleetOutline, useStyles, useWords, type Words } from "./ui";

type Control = Extract<CouncilMutation, { op: "controlWork" }>;
type Change = Control["action"];
type Correction = "supplement" | "redirect";
export const involvementOptions = (w: Words) => [
  { value: "delegate", label: w("按原设置", "Follow settings"), description: w("沿用已有设置，不扩大权限。", "Use existing settings and permissions.") },
  { value: "decisions", label: w("答复前问我", "Ask before replying"), description: w("可以给建议，但由你答复。", "You can get suggestions, but you reply.") },
  { value: "lead", label: w("我主导", "I lead"), description: w("这次不用工具，也不自动审阅。", "No tools or automatic review for this assignment.") },
] as const;

function identity(entry: CouncilEntry) {
  return [entry.id, entry.projectId, entry.sessionId, entry.runId, entry.revision, entry.control?.version] as const;
}
const workSlot = (entry: CouncilEntry, action: Change) => slot("controlWork", ...identity(entry), action);
export function correctionRoute(key: string, entry?: CouncilEntry): Route | undefined {
  if (entry?.control) for (const view of ["supplement", "redirect"] as const) {
    if (key === workSlot(entry, view)) return { page: "work", view, entry };
  }
}

// A session alone is never a grant. Match the loaded host projection to the
// exact work the user opened, including the independent control version.
function match(data: CouncilSnapshot, original: CouncilEntry) {
  const rows = data.entries.filter(e => e.id === original.id);
  const entry = rows[0];
  if (!data.workControl || rows.length !== 1 || !entry?.id || entry.kind !== "work" || !entry.control || !entry.sessionId || !entry.runId
      || !Number.isSafeInteger(entry.revision) || entry.revision < 1 || !Number.isSafeInteger(entry.control.version) || entry.control.version < 1
      || slot(...identity(entry)) !== slot(...identity(original))) return;
  const sessions = data.sessions.filter(session => session.id === entry.sessionId);
  const owners = data.projects.filter(project => project.sessionIds.includes(entry.sessionId!));
  const session = sessions[0];
  if (sessions.length !== 1 || !session || owners.length > 1 || owners[0]?.id !== entry.projectId
      || (entry.control.active && session.runId !== entry.runId)) return;
  return { entry, control: entry.control, session, project: owners[0], sessionId: entry.sessionId, runId: entry.runId };
}
function stopText(w: Words, stop: CouncilWorkControl["stop"]) {
  return stop && { requested: w("已请求停止，尚未确认", "Stop requested, not confirmed"), ended: w("本轮已结束", "Run ended"), unknown: w("停止结果待核对", "Stop unconfirmed") }[stop];
}
function pendingText(w: Words, { state, kind }: NonNullable<CouncilWorkControl["pending"]>) {
  const status = {
    waiting: w("等待本轮结束", "Waiting for this run to end"), blocked: w("未转交，请核对", "Not forwarded. Check before continuing"),
    sending: w("正在转交", "Forwarding"), unknown: w("转交结果不明，不会重发", "Handoff unconfirmed. Won’t resend"),
  };
  return `${kind === "redirect" ? w("改方向", "Redirect") : w("补充", "Addition")} · ${status[state]}`;
}
function summary(w: Words, control: CouncilWorkControl) {
  const { mode, phase, paused, readOnly } = control;
  return [labels(w)[phase], involvementOptions(w).find(m => m.value === mode)?.label, readOnly && w("只读", "Read only"),
    paused && w("已暂停自动推进", "Automation paused")].filter(Boolean).join(" · ");
}
function actions(w: Words) {
  return { progress: w("看进展", "Progress"), source: w("原会话", "Source"), supplement: w("补充", "Add detail"), redirect: w("改方向", "Redirect"), manage: w("更多操作", "More actions"),
    pause: w("暂停自动推进", "Pause automation"), resume: w("恢复自动推进", "Resume automation"), stop: w("请求停止本轮", "Request stop"),
    lead: w("我接手", "Take over"), decisions: w("答复前问我", "Ask before replying"), delegate: w("交回助手，按原设置", "Hand back under existing settings"), cancelPending: w("取消待转交内容", "Cancel pending note") };
}
function canCorrect(control: CouncilWorkControl) {
  return control.active && !control.pending && !control.paused && !control.stop;
}

/** The aggregate only opens an owner-bound view. It never performs writes. */
export function WorkCard({ entry, host, project, open }: { entry: CouncilEntry; host: string; project?: string; open(view: WorkView): void }) {
  const w = useWords(); const s = useStyles(); const outline = useFleetOutline(); const names = actions(w);
  const control = entry.control!;
  const latest = control.events.at(-1);
  return <View testID="council-work-card" style={[s.panel, outline]}>
    <View style={s.wrap}><Text style={s.accent}>{[host, project].filter(Boolean).join(" · ")}</Text>
      <Text style={s.hint}>{control.active ? labels(w).running : labels(w)[entry.status]}</Text></View>
    <Text style={s.title} numberOfLines={2}>{entry.title}</Text>
    <Text style={s.hint}>{summary(w, control)}</Text>
    {!!control.stop && <Text style={s.warn}>{stopText(w, control.stop)}</Text>}
    {control.pending ? <Text style={s.warn}>{pendingText(w, control.pending)}</Text>
      : <Text style={s.text} numberOfLines={2}>{latest?.text || entry.accept || entry.text}</Text>}
    <View style={s.wrap}>{(["progress", "source", "supplement", "redirect", "manage"] as const).map(view =>
      ((view !== "supplement" && view !== "redirect") || canCorrect(control)) && <Action compact key={view} testID={`council-work-${view}`} label={names[view]} onPress={() => open(view)} />)}</View>
  </View>;
}

function Timeline({ control }: { control: CouncilWorkControl }) {
  const w = useWords(); const s = useStyles(); const l = labels(w);
  const events = new Map(Object.entries({
    submitted: w("已提交", "Submitted"), accepted: l.accepted, paused: w("已暂停自动推进", "Automation paused"), resumed: w("已恢复自动推进", "Automation resumed"),
    stop: w("已请求停止", "Stop requested"), ended: w("本轮结束", "Run ended"), supplement: w("已记录补充", "Addition recorded"), redirect: w("已记录新方向", "Redirect recorded"),
    cancelPending: w("已取消待转交内容", "Pending note cancelled"), delegate: w("按原设置", "Following settings"), decisions: w("答复前问我", "Ask before replying"), lead: w("我接手", "You took over"),
    forwarded: w("已转交原会话", "Forwarded to source"), blocked: w("未转交", "Not forwarded"), unknown: l.unknown,
    delivered: l.delivered, verified: l.verified, failed: l.failed, rework: l.rework, answered: w("已答复", "Answered"), automatic: w("已自动答复", "Auto-reply sent"),
  }));
  return <View testID="council-work-timeline" style={s.group}>
    {control.events.map(({ kind, atMs, text }, index) => <View key={index}>
      <View style={s.wrap}><Text style={s.accent}>{events.get(kind) ?? w("更新", "Update")}</Text><Text style={s.hint}>{time(atMs)}</Text></View>
      {!!text && <Text selectable style={s.text}>{text}</Text>}
    </View>)}
  </View>;
}

export function WorkProcess({ c, push, route }: ScreenProps & { route: Extract<Route, { page: "work" }> }) {
  const w = useWords(); const s = useStyles(); const names = actions(w);
  const [view, show] = useState(route.view);
  const [pinned, pin] = useState<CouncilEntry | undefined>(route.entry);
  const latest = c.data.entries.find(row => row.id === route.entry.id && row.sessionId === route.entry.sessionId && row.runId === route.entry.runId && row.projectId === route.entry.projectId);
  // Only follow the same run after a saved receipt. Opening an editor pins
  // its version again; a refresh cannot retarget the draft or a dialog.
  const selected = pinned ?? latest ?? route.entry;
  const bound = match(c.data, selected);
  const opened = useRef(false);
  const consent = useRef(0);
  useLayoutEffect(() => () => { consent.current++; }, [view, c.data, c.journal, c.host]);
  useEffect(() => {
    if (view !== "source" || opened.current || !bound) return;
    opened.current = true;
    c.openSession(bound.sessionId);
  }, [view, bound, c]);
  const correction: Correction | undefined = view === "supplement" || view === "redirect" ? view : undefined;
  const draftKey = correction && workSlot(selected, correction);
  const draft = draftKey ? c.journal.drafts[draftKey]?.text ?? "" : "";
  if (!bound) return <Content>
    <Text style={s.warn}>{w("工作已变更或不可用。请返回核对最新记录，不会自动发送。", "Work changed or unavailable. Go back to check the latest record. Nothing will be resent.")}</Text>
    {!!draft && <Text selectable style={s.text}>{draft}</Text>}
    {latest && match(c.data, latest) && <Action label={w("查看最新进展", "View latest progress")} onPress={() => { pin(latest); show("progress"); }} />}
  </Content>;
  const { entry, control, sessionId, runId, project, session } = bound;
  const { paused, mode, stop, pending, active } = control;
  const prompt = !!session.question || session.status === "waiting" || session.status === "approval";
  const unavailable = prompt || !!project?.paused || !c.data.agentAvailable || !canCorrect(control);
  const target = [c.host, project?.name, session.title].filter(Boolean).join(" · ");
  const effects: Record<Change, string> = {
    pause: w("从下一轮起暂停自动推进，不会停止正在使用的工具。", "Pause future automatic steps. Running tools won’t stop."),
    resume: w("仅解除暂停，不重发任何内容。", "Lift the pause only. Nothing will be resent."),
    stop: w("请求停止本轮并暂停后续自动推进。等电脑确认，已经完成的操作不会撤销。", "Ask this run to stop and pause future automation. Wait for confirmation. Completed actions won’t be undone."),
    lead: w("不再自动审阅或答复，不会停止正在使用的工具。", "No automatic review or replies. Running tools won’t stop."),
    decisions: w("可以给建议，但由你答复。", "Suggestions are allowed, but only you reply."),
    delegate: w("如果原设置允许，助手可以自动答复并继续工作。不增加权限。", "Existing settings may allow automatic replies and further work. No new permissions."),
    cancelPending: w("只取消尚未转交的内容，不撤回已发送的消息或停止请求。", "Cancel only the pending note. This won’t recall a message or undo a stop request."),
    supplement: w("电脑先保存，本轮结束后才转交原会话。", "The computer saves this and waits for the run to end before forwarding it to the original conversation."),
    redirect: w("先请求停止本轮，确认结束且可以继续后，才把新方向交给原会话。", "Request a stop first. The new direction goes to the original conversation only after a confirmed end and safety checks."),
  };
  const continuation = control.readOnly || mode === "lead" ? w("只读，不用工具。", "Read only, without tools.") : w("后续工作可能按已有权限使用工具、修改文件。", "Further work may use tools and change files within existing permissions.");
  const blocked = (action: Change) => pending?.state === "sending" || pending?.state === "unknown"
    || (action === "stop" && !c.data.agentAvailable) || c.blocked(workSlot(entry, action));
  function request(action: Change) {
    const key = workSlot(entry, action);
    const text = action === correction ? draft.trim() : undefined;
    if (blocked(action) || (action === correction && (unavailable || !text))) return;
    const ticket = ++consent.current;
    const hold = pending?.state === "waiting" && action !== "cancelPending" && w("待转交的内容也会暂停，不会自动重发。", "The pending note will also be held and won’t be resent automatically.");
    confirmAction(w, names[action], [target, entry.title, effects[action], hold, text && continuation, text].filter(Boolean).join("\n"), () => {
      if (ticket !== consent.current) return;
      consent.current++;
      void c.send({ op: "controlWork", action, sessionId, runId, projectId: entry.projectId, id: entry.id, revision: entry.revision, version: control.version, ...(text && { text }) }, key)
        .then(receipt => { if (receipt) { show("progress"); pin(undefined); } });
    });
  }
  const button = (action: Change) => ({ label: names[action], danger: action === "stop", disabled: blocked(action) });
  return <Content testID="council-work-process">
    <View style={s.row}><Text accessibilityRole="header" style={[s.title, s.fill]}>{entry.title}</Text><Action compact label={w("刷新", "Refresh")} disabled={c.busy} onPress={() => void c.refresh()} /></View>
    <Text style={s.hint}>{target}</Text>
    <Card>
      <Text style={s.accent}>{summary(w, control)}</Text>
      {entry.text !== entry.title && <Text selectable style={s.text}>{entry.text}</Text>}
      {!!entry.accept && <Text selectable style={s.hint}>{w("验收要求", "Done when")} · {entry.accept}</Text>}
      {!!stop && <Text style={s.warn}>{stopText(w, stop)}</Text>}
      {prompt && <Text style={s.warn}>{w("请先到原会话处理待答问题或授权。", "Handle the question or permission in the original conversation first.")}</Text>}
      <View style={s.wrap}>
        <Action compact label={names.source} disabled={!c.canOpen(sessionId)} onPress={() => c.openSession(sessionId)} />
        {(["progress", "supplement", "redirect", "manage"] as const).map(next => next !== view && (next !== "supplement" && next !== "redirect" || canCorrect(control)) &&
          <Action compact key={next} label={names[next]} onPress={() => { pin(entry); show(next); }} />)}
      </View>
    </Card>
    {pending && <Card>
      <Text style={s.warn}>{pendingText(w, pending)}</Text>
      <Text selectable style={s.text}>{pending.text}</Text><Text style={s.hint}>{time(pending.atMs)}</Text>
      {(pending.state === "waiting" || pending.state === "blocked") && <Action {...button("cancelPending")} onPress={() => request("cancelPending")} />}
    </Card>}
    {correction && draftKey && <View style={s.group}>
      <Field label={names[correction]} multiline value={draft} editable={!c.busy} onChangeText={text => c.edit(draftKey, { text })} />
      <Text style={s.hint}>{effects[correction]} {continuation}</Text>
      <Action primary testID="council-work-confirm" label={correction === "redirect" ? w("请求停止并改方向", "Request stop and redirect") : w("本轮后补充", "Add after this run")} disabled={unavailable || !draft.trim() || c.blocked(draftKey)} onPress={() => request(correction)} />
    </View>}
    {view === "manage" && <Card>
      <Text style={s.hint}>{effects[paused ? "resume" : "pause"]}</Text>
      <View style={s.wrap}>
        <Action {...button(paused ? "resume" : "pause")} onPress={() => request(paused ? "resume" : "pause")} />
        {active && !stop && <Action {...button("stop")} onPress={() => request("stop")} />}
      </View>
      <View style={s.rule} />
      <Text style={s.hint}>{effects[mode]}</Text>
      <View style={s.wrap}>{(["lead", "decisions", "delegate"] as const).map(next => mode !== next && <Action key={next} {...button(next)} onPress={() => request(next)} />)}</View>
    </Card>}
    <Timeline control={control} />
    <Action label={w("查看交付与验收", "Delivery and verification")} onPress={() => push({ page: "entry", entry })} />
  </Content>;
}
