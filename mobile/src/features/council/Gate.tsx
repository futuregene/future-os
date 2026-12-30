import { councilAutomationNotice, type CouncilSnapshot } from "@future-os/remote-protocol";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { AppState, Pressable, ScrollView, Text, View } from "react-native";
import { ChevronRight } from "lucide-react-native";
import { useAppDialog } from "../../components/useAppDialog";
import { randomId } from "../../remote/codec";
import { computerLabel } from "../../remote/deviceName";
import { useRemoteControls } from "../../remote/RemoteContext";
import { SettingsSwitch, useSettingsStyles } from "../settings/SettingsPrimitives";
import { useTheme } from "../../theme/ThemeContext";
import { hasNewBriefs, readerKey, readStartup, saveStartup } from "./reader";
import { Policy } from "./Policy";
import { deciderHistory, DeciderSwitch } from "./Decider";
import { useCouncil } from "./useCouncil";
import { routesWork, routingNotice } from "./chatWork";
import { councilSupported } from "./availability";
import { Action, Brand, Pick, useInk, useStyles, useWords } from "./ui";

// The lightweight probe is the only passive request. Never persist a signed-in
// bit or infer access from a pairing, the agent, or a successful past mutation.
type Status = Pick<CouncilSnapshot, "scopeId" | "enabled" | "signedIn" | "briefKeys" | "automationDefaults" | "automationRevision" | "reviewFollowsMain" | "chatHome">;
export function useGate(desktopId: string) {
  const remote = useRemoteControls();
  const { councilRequest, desktopReadable, desktopOnline, desktopSettingsRevision } = remote;
  const supported = councilSupported(remote.capabilities);
  const desktop = remote.desktops.find(item => item.desktopId === desktopId);
  const target = computerLabel(remote.desktops, desktopId);
  const pairId = desktop?.pairId;
  const [probe, setProbe] = useState<{ status: Status; binding: { desktopId: string; pairId?: string } }>();
  const [checking, setChecking] = useState(true);
  const [failed, setFailed] = useState(false);
  const generation = useRef(0);
  const readable = Boolean(desktop && desktopReadable && supported && remote.phase !== "revoked" && remote.phase !== "unpaired" && remote.presence?.control !== "standby");
  const binding = useMemo(() => ({ desktopId, pairId, readable, desktopSettingsRevision }), [desktopId, pairId, readable, desktopSettingsRevision]);
  const status = probe?.binding.desktopId === desktopId && probe.binding.pairId === pairId ? probe.status : undefined;
  const verified = probe?.binding === binding && !failed;
  const refresh = useCallback(async () => {
    if (!readable) return;
    const seq = ++generation.current;
    setChecking(true);
    try {
      const { signedIn, enabled, scopeId, briefKeys, automationDefaults, automationRevision, reviewFollowsMain, chatHome } = await councilRequest(desktopId, { op: "status" });
      if (seq !== generation.current) return;
      setProbe({ status: { signedIn, enabled, scopeId, briefKeys, automationDefaults, automationRevision, reviewFollowsMain, chatHome }, binding });
      setFailed(false);
    } catch {
      if (seq === generation.current) setFailed(true);
    } finally {
      if (seq === generation.current) setChecking(false);
    }
  }, [councilRequest, desktopId, readable, binding]);
  useEffect(() => {
    const check = () => { void refresh(); };
    const handle = setTimeout(check, 0);
    const foreground = AppState.addEventListener("change", state => { if (state === "active") check(); });
    const interval = setInterval(() => { if (AppState.currentState === "active") check(); }, 45_000);
    return () => { generation.current += 1; clearInterval(interval); clearTimeout(handle); foreground.remove(); };
  }, [refresh, desktopSettingsRevision]);
  const allowed = status?.signedIn === true && status.enabled === true && !!status.scopeId;
  const reader = allowed && pairId ? readerKey(desktopId, pairId, status.scopeId) : undefined;
  return { remote, target, supported, readable, status, checking, refresh, failed, allowed, desktopOnline, verified, reader, pairId };
}

export type CouncilStartup = (desktopId: string, pairId: string, scopeId?: string, all?: boolean) => void;
export function CouncilEntryPoint({ desktopId, onOpen, onStartup, shortcut, compact, renderEntry = row => row }: {
  desktopId: string;
  onOpen(id: string): void;
  onStartup?: CouncilStartup;
  shortcut?(reader: string, target: string, checking: boolean): React.ReactNode;
  compact?: boolean;
  /** Keep the gate mounted for startup while its row lives in a dismissible menu. */
  renderEntry?(row: React.ReactNode): React.ReactNode;
}) {
  const { reader, readable, verified, status, target, pairId, failed, checking } = useGate(desktopId);
  const s = useStyles(); const c = useInk(); const w = useWords(); const { colors } = useTheme();
  const [unread, setUnread] = useState<Status>();
  const offered = useRef(false);
  useEffect(() => {
    if (!onStartup || offered.current || !pairId || checking || (!verified && !failed)) return;
    const offer = (enabled: boolean) => {
      offered.current = true;
      onStartup(desktopId, pairId, enabled ? status?.scopeId : undefined);
    };
    if (!reader || !verified) { offer(false); return; }
    let current = true;
    void readStartup(reader).catch(() => false).then(enabled => { if (current) offer(enabled); });
    return () => { current = false; };
  }, [checking, desktopId, failed, onStartup, pairId, reader, status, verified]);
  const keys = useMemo(() => {
    const hint = status?.briefKeys;
    return Array.isArray(hint) ? [...new Set(hint.filter(key => typeof key === "string" && key.length > 0))] : [];
  }, [status]);
  useEffect(() => {
    if (!reader || !verified || !keys.length) return;
    let current = true;
    void hasNewBriefs(reader, keys).then(value => { if (current && value) setUnread(status); }).catch(() => {});
    return () => { current = false; };
  }, [keys, reader, status, verified]);
  if (!reader || !readable || !verified) return renderEntry(null);
  // The status hint covers Today, not the entire inbox. Seen questions can
  // still need answers; only the dot depends on this phone's reading history.
  const dot = unread === status;
  const count = keys.length;
  const pending = count ? w(`${count} 待答`, `${count} waiting`) : undefined;
  const label = [dot ? w("军机处，有新待办", "Council, new to-dos") : w("军机处", "Council"), pending, target].filter(Boolean).join(" · ");
  return renderEntry(<View testID="council-home-entry" style={[s.row, { gap: 0, borderRadius: 14, backgroundColor: c.wash }]}>
    <Pressable accessibilityRole="button" testID="open-council" onPress={() => onOpen(desktopId)} accessibilityLabel={label}
      style={({ pressed }) => [s.row, s.fill, { minHeight: 48, gap: 6, paddingLeft: 10, paddingRight: 5 }, pressed && s.pressed]}>
      <View style={{ flexShrink: 1 }}>
        <Brand />
        {dot && <View testID="council-new-briefs" style={{ position: "absolute", top: 0, left: 19, width: 12, height: 12,
          borderRadius: 6, borderWidth: 2, borderColor: c.wash, backgroundColor: colors.success }} />}
      </View>
      {pending && <Text testID="council-waiting" style={[s.hint, { color: c.accent, fontWeight: "600" }]} numberOfLines={1}>{pending}</Text>}
      <Text testID="council-home-host" style={[s.hint, s.fill, { textAlign: "right" }]} numberOfLines={1}>{target}</Text>
      {!compact && <ChevronRight color={c.accent} size={16} />}
    </Pressable>
    {shortcut?.(reader, target, checking)}
  </View>);
}

function Activation({ target, disabled, bundled, follow, enable }: { follow?: true; target: string; disabled: boolean; bundled: boolean; enable(automate: boolean): void }) {
  const s = useStyles(); const w = useWords();
  return <View testID="council-activation" style={s.panel}>
    <Text accessibilityRole="header" style={s.title}>{w(`在 ${target} 上启用军机处`, `Enable Council on ${target}`)}</Text>
    <Text style={s.text}>{bundled ? w("军机处会为这台电脑上当前和未来的项目分派工作，并在后台整理会话。",
      "Council routes work for current and future projects on this computer and organizes conversations in the background.") : w("对本账号在这台电脑上的当前和未来项目，启用 Decider 判断意图、选择模型。电脑可借助本机模型或 Decider 在后台自动整理会话、创建项目。",
      "For your current and future projects on this computer, Decider interprets requests and helps choose models. Local models or Decider can help file conversations and create projects automatically in the background.")}</Text>
    <Text style={s.text}>{w("新建执行会话默认完全访问，可读写工作区外的文件、运行命令，无需逐次授权。只读任务不使用工具。",
      "New execution sessions default to full access. Tools can run commands and modify files outside the workspace without per-action approval. Read-only tasks use no tools.")}</Text>
    <Text style={s.text}>{follow ? w("主模型会审阅符合条件的新委托，每天最多 5 次。自动批复后，原会话可按已有权限继续工作。",
      "The main model reviews eligible new assignments up to 5 times a day. After an automatic reply the original session can continue with existing permissions.") : w("有可用的 Future 模型时，军机处可自动批复新委托中符合条件的问题，按已有工具权限继续执行。每天最多 5 次付费审阅。",
      "When a Future model is available, Council can auto-reply to eligible questions on new assignments and continue with existing tool permissions. Up to 5 paid reviews a day.")}</Text>
    <Text style={s.hint}>{follow ? w("Future 会收到清理后的工作区名称、会话标题、需求片段和项目信息。主模型审阅时只接收问题、背景、选项及任务和验收要求的摘录。Future 服务消耗账号额度，其他模型和后续执行可能另行计费。",
      "Future receives cleaned workspace names, titles, request excerpts and project details. The main model receives only the question, context, options and excerpts from the task and acceptance criteria for review. Future services use account credits. Other providers and continued work may cost extra.") : w("Future 会收到清理后的工作区名称、会话标题、需求片段、项目信息，以及审阅所需的问题、背景、选项、原任务和验收标准片段。使用模型消耗账号额度，继续执行可能另行计费。",
      "Future receives cleaned workspace names, titles, request excerpts and project details. Reviews also send questions, context, options and excerpts from the original task and acceptance criteria. Model use costs account credits. Continued work may cost extra.")}</Text>
    <Action testID="council-enable-automation" primary label={bundled ? w("启用军机处", "Enable Council") : w("启用军机处和自动化", "Enable Council with automation")} disabled={disabled} onPress={() => enable(true)} />
    {!bundled && <Action testID="council-enable-local" label={w("仅启用本地整理", "Enable with local filing only")} disabled={disabled} onPress={() => enable(false)} />}
  </View>;
}

export function CouncilSettings({ desktopId, targetInHeader }: { desktopId: string; targetInHeader?: boolean }) {
  const gate = useGate(desktopId);
  const { status, readable, supported, failed, target, remote, refresh, checking } = gate;
  const w = useWords(); const s = useSettingsStyles();
  const [lastChange, setLastChange] = useState<{ scope: string; enabled: boolean; confirmed: boolean }>();
  const notice = lastChange && lastChange.scope === status?.scopeId
    ? lastChange.confirmed && lastChange.enabled === status.enabled ? "saved" : "unknown"
    : undefined;
  const [saving, setSaving] = useState(false);
  const lock = useRef(false);
  const canEdit = !!status?.signedIn && !!status.scopeId && gate.verified && readable && !checking && !saving;
  const bundled = status?.automationRevision !== undefined;
  const offer = status?.signedIn && !status.enabled && (bundled || status.automationDefaults === true);
  // A delayed press must not grant automation after a new status or account arrives.
  const editable = useRef<Status | undefined>(undefined);
  useLayoutEffect(() => {
    editable.current = canEdit ? status : undefined;
    return () => { editable.current = undefined; };
  }, [canEdit, status]);
  async function toggle(enabled: boolean, automate = false) {
    if (!status || editable.current !== status || !canEdit || lock.current || enabled === status.enabled) return;
    lock.current = true;
    setSaving(true);
    const requestId = randomId("council");
    try {
      const reply = await remote.councilRequest(desktopId, { op: "enable", enabled, scopeId: status.scopeId, requestId,
        ...(enabled && offer && automate && { automationDefaults: true, automationRevision: status.automationRevision }) });
      const confirmed = reply.scopeId === status.scopeId && reply.receipt?.requestId === requestId && reply.receipt.status === "saved";
      setLastChange({ scope: status.scopeId, enabled, confirmed });
    } catch { setLastChange({ scope: status.scopeId, enabled, confirmed: false }); }
    finally { await refresh(); lock.current = false; setSaving(false); }
  }
  return <ScrollView testID="council-device-settings" keyboardShouldPersistTaps="handled" keyboardDismissMode="on-drag" contentContainerStyle={s.content}>
    {!offer && !targetInHeader && <Text style={s.label} numberOfLines={1}>{w("工作电脑", "Work computer")} · {target}</Text>}
    {offer ? <Activation follow={status.reviewFollowsMain} bundled={bundled} target={target} disabled={!canEdit} enable={automate => void toggle(true, automate)} />
      : <SettingsSwitch label={w("启用军机处", "Enable Council")} value={gate.verified && gate.allowed} disabled={!canEdit} onChange={value => void toggle(value)}
      description={gate.allowed ? w("新建执行会话默认完全访问，无需逐次授权。关闭不会终止已开始的工作。", "New workers default to full access without per-tool approval. Turning off won’t stop work in progress.")
        : w("首次进入时，电脑根据工作区、标题和你的需求提出项目建议，供你确认。之后可自动整理新会话。", "On first open, your computer suggests projects from workspaces, titles and your requests for you to confirm. Later conversations may be filed automatically.")} />}
    {(!canEdit || notice) && <Text style={s.description}>{!supported ? w("请更新工作电脑上的 FutureOS。", "Update the host to use Council.")
      : !readable || failed ? w("暂时无法连接这台电脑。", "Cannot verify host access right now.")
      : checking ? w("正在核对…", "Checking…")
      : !status?.signedIn ? w("请先在这台电脑上登录 FutureOS 账号，再刷新。配对不等于登录。", "Sign in to FutureOS on this computer, then refresh. Pairing is not sign-in.")
      : notice === "unknown" ? w("尚未确认设置是否保存，请检查开关状态。", "Receipt unavailable. Check the switch state.")
      : notice === "saved" ? w("已在电脑上保存", "Saved on host") : w("已登录", "Signed in")}</Text>}
    {status && gate.reader && readable && gate.verified && !saving
      ? <DevicePolicy key={gate.reader} reader={gate.reader} desktopId={desktopId} scopeId={status.scopeId} gate={gate} />
      : <Action label={w("刷新", "Refresh")} disabled={!readable || saving} onPress={() => void refresh()} />}
  </ScrollView>;
}

function DevicePolicy({ desktopId, scopeId, gate, reader }: { desktopId: string; scopeId: string; gate: ReturnType<typeof useGate>; reader: string }) {
  const w = useWords(); const s = useStyles();
  const c = useCouncil(desktopId, scopeId, gate.desktopOnline, gate.remote.councilRequest, undefined, gate.refresh);
  const chat = c.data?.chat;
  const notice = c.data && councilAutomationNotice(c.data);
  const [startup, setStartup] = useState<boolean>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState(false);
  useEffect(() => { void readStartup(reader).then(setStartup, () => setError(true)); }, [reader]);
  async function changeStartup(value: boolean) {
    setSaving(true);
    try { await saveStartup(reader, value); setStartup(value); setError(false); }
    catch { setError(true); }
    finally { setSaving(false); }
  }
  return <View style={s.group}>
    {notice && <Text style={s.hint}>{notice === "legacyGrant"
      ? w("这台电脑仍沿用旧设置，部分功能受限。如需使用新版默认设置，请关闭后重新启用军机处。", "Some features are limited by earlier settings on this computer. Turn Council off and back on to use the new defaults.")
      : c.data?.reviewFollowsMain ? w("主模型暂不可用。你可以自己答复待办，也可以切换主模型。", "The main model is unavailable. Answer to-dos yourself or switch the main model.")
      : w("暂未找到可用的 Future 文本模型。待办可由你处理，模型可用后会恢复审阅。", "No Future text model is available right now. You can answer to-dos yourself. Reviews resume when a model is available.")}</Text>}
    <SettingsSwitch label={w("启动时打开军机处", "Open Council on startup")} value={!!startup} disabled={startup === undefined || saving || gate.checking}
      description={w("仅在这部手机连接这台电脑时生效。", "Only on this phone with this computer selected.")}
      onChange={value => void changeStartup(value)} />
    {error && <Text accessibilityRole="alert" style={s.warn}>{w("无法读写手机上的启动设置，请稍后再试。", "Couldn’t access startup settings on this phone. Try again later.")}</Text>}
    {chat && <View style={s.group}>
      <Pick spaced title={w("主模型", "Main model")} value={chat.model} disabled={gate.checking || c.blocked("setChatModel")}
        options={[{ value: "", label: w("跟随电脑默认模型", "Computer default") }, ...Array.from(new Set((chat.models ?? c.data?.models)?.filter(Boolean)), value => ({ value, label: value }))]}
        onSelect={model => { if (chat.model !== model && (!model || c.data?.models.includes(model))) void c.send({ op: "setChatModel", model, revision: chat.revision }); }} />
      {(routesWork(chat) || !c.data?.reviewFollowsMain) && <Text style={s.hint}>{routesWork(chat)
        ? w(`在「${gate.target}」上，主模型可以回答问题、新建或继续任务、转达补充要求。${routingNotice(w)}新任务默认使用主模型，也可由主模型从已启用的模型中另选。`,
          `On ${gate.target}, this model can answer questions, start or continue tasks, and pass along instructions. ${routingNotice(w)} New tasks use this model unless it selects another enabled model.`)
        : w(`只用于「${gate.target}」的军机处对话，不改变执行工作的模型。`, `Only for Council chat on ${gate.target}. The model for delegated work stays the same.`)}</Text>}
      {c.data?.reviewFollowsMain && <Text style={s.hint}>{w("自动审阅跟随主模型，不调用工具。", "Reviews use the main model without tools.")}</Text>}
      {c.journal?.pending.some(p => p.slot === "setChatModel") && <Text style={s.warn}>{w("尚未确认保存，请刷新核对。", "Save unconfirmed. Refresh to check.")}</Text>}
    </View>}
    {c.data?.autoOrganize && c.data.organizeLocalOnly && !c.data.autoIntent && <Text style={s.hint}>{w("自动整理仅在电脑本地进行，不调用模型。可在高级设置中关闭。", "Automatic filing runs locally without models. Turn it off in Advanced settings.")}</Text>}
    {c.data && <Policy c={{ ...c, data: c.data, host: gate.target, blocked: key => gate.checking || c.blocked(key) }}>
      {c.data.automationRevision === undefined && c.data.autoOrganize !== undefined && <Filing c={c} host={gate.target} checking={gate.checking} enabled={c.data.autoOrganize} />}
      {c.data.automationRevision === undefined && c.data.decider && <DeciderSwitch c={c} host={gate.target} checking={gate.checking} setting={c.data.decider} />}
    </Policy>}
    {!!c.notice && <Text accessibilityLiveRegion="polite" style={s.accent}>{c.notice}</Text>}
    <Action label={w("刷新", "Refresh")} disabled={!c.online || c.busy || c.loading} onPress={() => { void gate.refresh(); void c.refresh(); }} />
    {c.storageError && <Action label={w("重试存储", "Retry storage")} onPress={() => void c.restore()} />}
    {!c.fresh && !c.loading && <Text style={s.warn}>{w("模型设置尚未同步。", "Model settings not synced.")}</Text>}
  </View>;
}

function Filing({ c, host, checking, enabled }: {
  c: ReturnType<typeof useCouncil>; host: string; checking: boolean; enabled: boolean;
}) {
  const w = useWords(); const s = useStyles();
  const { alert, dialog } = useAppDialog();
  const localOnly = c.data?.organizeLocalOnly;
  const simple = c.data?.autoIntent === true;
  const disabled = checking || c.blocked("setAutoOrganize");
  const consent = useRef(0);
  useLayoutEffect(() => () => { consent.current++; }, [disabled, c.data, host]);
  const effect = w("首次整理后，电脑约每 15 分钟在后台检查一批会话，可新建项目或加入已有项目。不会移动已归入项目的会话。",
    "After the first scan, your computer checks conversations in the background about every 15 minutes. It can create projects or file conversations, but won’t move conversations between projects.");
  const models = w("自动整理可使用电脑已配置的本机模型。只有另行开启 Decider 后，才会使用平台模型。",
    "Automatic filing may use a local model configured on this computer. Platform use requires separately enabling Decider.");
  function change(next: boolean) {
    if (disabled || (next === enabled && !localOnly)) return;
    if (!simple && next && !enabled && localOnly !== undefined) {
      void c.send({ op: "resumeLocalFiling" }, "setAutoOrganize");
      return;
    }
    const ticket = ++consent.current;
    const apply = () => {
      if (ticket !== consent.current) return;
      consent.current++;
      void c.send({ op: "setAutoOrganize", enabled: next });
    };
    // Explicitly enabling (even when already locally enabled) authorizes
    // configured models. Never derive that authorization from Decider.
    if (!next || (!simple && localOnly === undefined && !c.data?.decider?.enabled)) { apply(); return; }
    const title = simple ? w("开启模型辅助的后台整理？", "Enable model-assisted background filing?")
      : w("允许自动整理使用模型？", "Allow models for automatic filing?");
    const sharing = !simple ? undefined : c.data?.decider?.enabled
      ? w("Decider 已开启，可在后台使用，无需逐次确认。", "Decider is on and may run in the background without asking each time.")
      : w("如果之后开启 Decider：", "If you later enable Decider:");
    alert(title, [host, effect, models, sharing, deciderHistory(w)].filter(Boolean).join("\n"), [
      { text: w("取消", "Cancel"), style: "cancel" }, { text: w("允许", "Allow"), onPress: apply },
    ]);
  }
  const background = w("在后台定期整理会话，必要时新建项目。", "File conversations in the background and create projects as needed.");
  const assistance = enabled && localOnly ? w("仅在电脑上整理，不调用模型。", "Local matching only. No model calls.")
    : c.data?.decider?.enabled ? w("可使用本机模型或通过 Decider 将会话片段和项目信息发给 Future，消耗账号额度。", "May use a local model or send conversation excerpts and project details to Future via Decider, using account credits.") : models;
  const toggle = <SettingsSwitch label={w("自动整理会话", "Organize conversations automatically")} value={enabled} disabled={disabled}
    onChange={value => { if (value !== enabled) change(value); }} description={simple ? `${background} ${assistance}` : effect} />;
  if (simple) return <>{dialog}{toggle}</>;
  return <View style={s.group}>
    {dialog}{toggle}
    {enabled && localOnly === false && <Action label={w("改用本地整理，不调用模型", "Use local matching without models")} disabled={disabled} onPress={() => void c.send({ op: "resumeLocalFiling" }, "setAutoOrganize")} />}
    {enabled && localOnly ? <>
      <Text style={s.hint}>{w("仅按本地文字线索整理，不调用模型，即使已开启 Decider。", "Uses local text matching only, even with Decider on. No model calls.")}</Text>
      <Action label={w("允许自动整理使用模型", "Allow models for automatic filing")} disabled={disabled} onPress={() => change(true)} />
    </> : <Text style={s.hint}>{!enabled && localOnly !== undefined ? w("重新开启时只用本地文字，不调用模型。", "Reopening uses local matching, not a model.") : models}</Text>}
    {enabled && !localOnly && c.data?.decider?.enabled && <Text style={s.hint}>{w("自动整理时，Decider 可将会话和项目信息片段发给 Future 平台，消耗账号额度。", "During automatic filing, Decider may send request excerpts and project details to the Future platform and use account credits.")}</Text>}
  </View>;
}
