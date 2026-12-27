import { useEffect, useLayoutEffect, useRef, useState, type PropsWithChildren } from "react";
import { Text, View } from "react-native";
import { councilReviewModel, type CouncilBriefReview, type CouncilEntry, type CouncilQuestion, type CouncilReviewPolicy } from "@future-os/remote-protocol";
import { SettingsSwitch } from "../settings/SettingsPrimitives";
import { slot } from "./journal";
import type { Controller } from "./useCouncil";
import type { ScreenProps } from "./routes";
import { Action, Card, Content, Disclosure, Field, Pick, confirmAction, time, useStyles, useWords, type Words } from "./ui";

type Controls = Pick<Controller, "host" | "data" | "send" | "blocked">;
type SettingsProps = {
  c: Controls; policy: CouncilReviewPolicy;
  confirm(title: string, detail: string, proceed: () => void): void;
};
const modes = (w: Words) => ({
  off: w("关闭", "Off"), draft: w("只建议", "Suggest only"), auto: w("有限代答", "Limited auto-reply"),
  execute: w("自动批复并执行", "Auto-reply and execute"),
});
const toolUse = (w: Words) => w("批复后，原会话自动接着做。它能用工具、改文件，但只用工作区已有权限，不提升权限。",
  "The original conversation will resume the task automatically. It can use tools and edit files with existing workspace permissions only, with no extra permissions.");
const learning = (w: Words, learn: boolean) => learn ? w("学习偏好：开", "Learn preferences: on") : w("学习偏好：关", "Learn preferences: off");
const projectName = (c: Controls, id: string) => c.data.projects.find(p => p.id === id)?.name ?? id;
const clearCounts = (w: Words) => w("关闭学习或审阅会清除已记录的偏好。", "Turning off learning or review clears saved preferences.");

// Match the host's reviewer allowlist. Never offer a CLI or a routing alias,
// even when its model ID appears under the Future provider.
function reviewModel(id: string) {
  return id.length <= "future/".length + 96 && /^future\/[a-zA-Z0-9]+(?:[-._][a-zA-Z0-9]+)*$/.test(id)
    && !/[/._-](?:cli|decider|systemone)(?:$|[-._])/i.test(id);
}

function category(w: Words, key: string) {
  return new Map(Object.entries({ length: w("详略", "Length"), layout: w("排版", "Layout"), order: w("先后顺序", "Order"), format: w("格式", "Format"), prototype: w("原型", "Prototype") })).get(key);
}
function ReviewCard({ c, item, confirm, children }: PropsWithChildren<Pick<SettingsProps, "c" | "confirm"> & { item: CouncilBriefReview }>) {
  const w = useWords(); const s = useStyles();
  const topic = item.category && category(w, item.category);
  const reset = item.preference === "ask";
  const key = slot("reviewPreference", item.projectId, item.category);
  const project = projectName(c, item.projectId);
  const preference = reset ? w("恢复原设置", "Restore settings") : w("下次先问我", "Ask me next time");
  return <Card>
    <Text style={s.hint}>{project} · {time(item.updatedAtMs)}</Text>
    <Text style={s.title}>{item.title}</Text>
    <ReviewResult c={c} item={item} />
    {(item.status === "sent" || item.status === "answered") && <View style={s.wrap}>
      {(["good", "bad"] as const).map(feedback => <Action key={feedback} label={feedback === "good" ? w("合适", "Good fit") : w("不合适", "Poor fit")}
        selected={item.feedback === feedback} disabled={!!item.feedback || c.blocked(slot("reviewFeedback", item.id))}
        onPress={() => void c.send({ op: "reviewFeedback", id: item.id, feedback }, slot("reviewFeedback", item.id))} />)}
    </View>}
    {!!topic && c.data.projects.some(p => p.id === item.projectId) && <View style={s.wrap}>
      <Text style={s.hint}>{topic}{reset && w(" · 由我答复", " · I reply")}</Text>
      <Action label={preference} disabled={c.blocked(key)} onPress={() => confirm(preference,
        `${c.host} · ${project} · ${topic}\n${reset ? w("今后这类问题按现有设置处理，可能自动答复。不会重发。", "Future questions of this kind follow existing settings, which may allow automatic replies. Nothing is resent.")
          : w("仅限这台电脑的这个项目。这类问题由你答复，已发送的消息不会撤回。", "Only this project on this computer. You’ll answer this kind of question. Sent replies won’t be recalled.")}`,
        () => void c.send({ op: "reviewPreference", id: item.id, action: reset ? "reset" : "ask" }, key))} />
    </View>}
    {children}
  </Card>;
}

// A correction after handoff is a new, tool-free discussion. Never turn it
// into a normal assignment or attach an old draft to a new session stamp.
function DecisionCorrection({ c, entry, stamp }: { c: Controller; entry: CouncilEntry; stamp: string }) {
  const s = useStyles(); const w = useWords();
  const key = slot("controlWork", entry.id, entry.projectId, entry.sessionId, entry.runId, entry.revision, entry.control!.version, "review", stamp);
  const [editing, edit] = useState<string>();
  const ticket = useRef(0);
  useLayoutEffect(() => () => { ticket.current++; }, [editing, key, c.data, c.journal]);
  const title = w("纠正这次答复", "Correct this reply");
  if (!editing) return <Action label={title} onPress={() => edit(key)} />;
  const text = c.journal.drafts[editing]?.text ?? "";
  const stale = editing !== key;
  const disabled = stale || !text.trim() || !c.data.agentAvailable || c.blocked(key);
  const hint = w("只在原会话讨论，不使用工具，不撤销已完成的操作。", "Discuss in the original conversation without tools. Completed actions won’t be undone.");
  return <View style={s.group}>
    <Field label={title} multiline value={text} editable={!stale && !c.busy} onChangeText={value => c.edit(editing, { text: value })} />
    <Text style={stale ? s.warn : s.hint}>{stale ? w("会话已变更，旧草稿不能发送。", "Conversation changed. This draft can’t be sent.") : hint}</Text>
    <View style={s.wrap}>
      <Action label={w("发送纠正意见", "Send correction")} disabled={disabled} onPress={() => {
        if (disabled) return;
        const current = ++ticket.current;
        confirmAction(w, title, `${c.host} · ${entry.title}\n${hint}\n${text}`, () => {
          if (current !== ticket.current) return;
          ticket.current++;
          void c.send({ op: "submit", projectId: entry.projectId, sessionId: entry.sessionId, sessionStamp: stamp, intent: "explore", involvement: "lead", phase: "review", text, accept: "" }, key)
            .then(receipt => { if (receipt) edit(undefined); });
        });
      }} />
      <Action label={w("收起草稿", "Close draft")} onPress={() => edit(undefined)} />
    </View>
  </View>;
}

export function RecentReplies({ c, push, reviewId }: ScreenProps & { reviewId?: string }) {
  const w = useWords(); const s = useStyles();
  const rows = c.data.reviewPolicy && c.data.briefReviews?.filter(item => item.status === "sent" && (!reviewId || item.id === reviewId)).sort((a, b) => b.updatedAtMs - a.updatedAtMs);
  return <Content testID="council-reply-history">
    <Text accessibilityRole="header" style={s.title}>{w("最近自动答复", "Recent auto-replies")}</Text>
    <Text style={s.hint}>{c.host} · {w("每条只能评价一次。选「不合适」会把当前适用范围内的自动答复改为只建议。", "Rate each reply once. Poor fit changes auto-replies to suggestions in the current review scope.")}</Text>
    {!rows?.length && <Text style={s.warn}>{w("此记录暂不可用。", "Record unavailable.")}</Text>}
    {rows?.map(item => {
      const owners = c.data.projects.filter(p => p.sessionIds.includes(item.sessionId));
      const sessions = c.data.sessions.filter(s => s.id === item.sessionId);
      const session = sessions[0];
      const current = sessions.length === 1 && owners.length === 1 && owners[0]?.id === item.projectId;
      const work = c.data.entries.filter(e => e.id === (item.nextWorkId ?? item.workId));
      const entry = current && work.length === 1 && work[0]?.kind === "work" && work[0].sessionId === item.sessionId && work[0].projectId === item.projectId && work[0];
      return <ReviewCard key={item.id} c={c} item={item} confirm={(...args) => confirmAction(w, ...args)}>
        <View style={s.wrap}>
          <Action label={w("原会话", "Source")} disabled={!current || !c.canOpen(item.sessionId)} onPress={() => { if (current) c.openSession(item.sessionId); }} />
          {entry && <Action label={w("看后续工作", "Follow-up work")} onPress={() => push({ page: "entry", entry })} />}
        </View>
        {c.data.workControl && entry && entry.control && !entry.control.active && !entry.control.paused && !entry.control.pending && !owners[0]!.paused && entry.runId && session?.runId === entry.runId && !session.question && session.submitStamp && ["completed", "idle"].includes(session.status) &&
          <DecisionCorrection c={c} entry={entry} stamp={session.submitStamp} />}
      </ReviewCard>;
    })}
  </Content>;
}

export function ReviewSettings({ c, policy, confirm }: SettingsProps) {
  const w = useWords(); const s = useStyles();
  const { mode, projectId, model, today, dailyLimit, learn, examples, revision } = policy;
  const reviews = c.data.briefReviews;
  // A host upgrade alone must never extend an existing project grant.
  const allProjects = policy.supportsGlobal === true && projectId === "" && (mode === "off" || policy.global === true);
  function turnOff() {
    if (c.blocked("setReviewPolicy")) return;
    void c.send({ op: "setReviewPolicy", revision, mode: "off", projectId: "", model: "", dailyLimit, learn: false, ...(allProjects && { global: true }) });
  }
  // Keep edits above the legacy disclosures, but not the consent ticket:
  // closing an editor invalidates its dialog, and a new revision resets the draft.
  const models = [...new Set(c.data.models.filter(reviewModel))];
  const initial = (): ReviewDraft => ({
    revision, mode: mode === "off" ? "draft" : mode, global: allProjects, projectId,
    model: model || models.find(id => id === recommended) || "", limit: String(dailyLimit),
    learn: mode !== "off" && learn, semantic: mode !== "off" && policy.semantic === true,
  });
  const [draft, setDraft] = useState(initial);
  if (draft.revision !== revision) setDraft(initial());
  const form = <ReviewForm draft={draft} edit={setDraft} models={models} key={revision} c={c} policy={policy} confirm={confirm} allProjects={allProjects} turnOff={turnOff} />;
  if (c.data.autoIntent === true) return <View testID="council-review-settings" style={s.group}>{form}</View>;
  const history = !!reviews?.length && <Disclosure label={w("最近的审阅", "Recent reviews")}>
    <Text style={s.hint}>{allProjects ? w("每条只能评价一次。标为「不合适」会让所有项目的自动批复改为只建议。", "Rate each review once. A poor fit switches automatic replies to suggestions only across all projects.")
      : w("每条只能评价一次。标为「不合适」会停止该项目的代答，改为只建议。", "Rate each review once. A poor fit switches auto-reply to suggestions only for that project.")}</Text>
    {reviews.map(item => <ReviewCard key={item.id} item={item} c={c} confirm={confirm} />)}
  </Disclosure>;
  if (policy.supportsGlobal === true) return <View testID="council-review-settings" style={s.group}>
    {form}
    {history}
  </View>;
  return <View testID="council-review-settings" style={s.panel}>
    <Disclosure label={`${w("AI 审阅奏折", "AI brief review")} · ${modes(w)[mode]}`} summary={mode !== "off" && <>
      <Text style={s.hint}>{projectName(c, projectId)} · {w(`今日付费审阅 ${today}/${dailyLimit} 次`, `${today}/${dailyLimit} paid reviews today`)}</Text>
      {mode === "execute" && <Text style={s.warn}>{toolUse(w)}</Text>}
    </>}>
      {mode !== "off" && <View style={s.inset}>
        <Text style={s.accent}>{projectName(c, projectId)} · {model}</Text>
        <Text style={s.hint}>{w(`今日 ${today}/${dailyLimit} 次`, `${today}/${dailyLimit} today`)} · {learning(w, learn)}{learn && w(` · ${examples} 条`, ` · ${examples} examples`)}</Text>
        {mode === "execute" && <Text style={s.warn}>{toolUse(w)}</Text>}
        {learn && <Text style={s.hint}>{clearCounts(w)}</Text>}
        <Action danger label={w("关闭 AI 审阅", "Turn off AI review")} disabled={c.blocked("setReviewPolicy")}
          onPress={turnOff} />
      </View>}
      {history}
      {mode === "off" ? form : <Disclosure label={w("更改审阅设置", "Edit review settings")}>{form}</Disclosure>}
    </Disclosure>
  </View>;
}

type ReviewMode = Exclude<CouncilReviewPolicy["mode"], "off">;
const recommended = "future/gpt-6.3-astra";
type ReviewDraft = {
  revision: number; mode: ReviewMode; global: boolean; projectId: string; model: string; limit: string; learn: boolean; semantic: boolean;
};
function ReviewForm({ c, policy, confirm, allProjects, turnOff, draft: current, edit, models }: SettingsProps & {
  allProjects: boolean; turnOff(): void; draft: ReviewDraft; edit(value: ReviewDraft): void; models: string[];
}) {
  const w = useWords(); const s = useStyles();
  const projects = c.data.projects.filter(p => !p.paused);
  const { mode, global, projectId, limit, learn, semantic } = current;
  const simple = c.data.autoIntent === true;
  const model = simple ? councilReviewModel(c.data) ?? "" : current.model;
  const execute = mode === "execute";
  const advice = w("也为非标准问题提供建议", "Suggest answers to non-standard questions");
  const adviceScope = w("仅提供建议，并与你的选择对照。使用同一审阅额度，不扩大自动答复或工具权限。", "Advice and comparison with your choices only. Uses the same review budget. No additional automatic replies or tool permissions.");
  const project = projects.find(p => p.id === projectId);
  const validLimit = /^(?:[1-9]|[12]\d|30)$/.test(limit);
  const changed = mode !== policy.mode || global !== allProjects || (!global && projectId !== policy.projectId) || model !== policy.model || Number(limit) !== policy.dailyLimit || learn !== policy.learn || semantic !== !!policy.semantic;
  const blocked = c.blocked("setReviewPolicy");
  const invalid = blocked || (!global && !project) || !models.includes(model) || !validLimit;
  const disabled = invalid || !changed;
  const scope = global ? w("适用于这台电脑上本账号的所有项目。仅审阅开启后由军机处派工产生的新单选奏折，跳过你主导和一起探索的工作，不处理工具授权。",
    "All projects for this account on this computer. Only new single-choice briefs from work dispatched by Council after enabling. Skips work you lead or explore together. Never handles tool approvals.")
    : w("一次只审阅一个项目。仅限开启后由军机处派工产生的新单选奏折，不处理工具授权。",
    "One project at a time. Only new single-choice briefs from work dispatched by Council after enabling. Never handles tool approvals.");
  const sharing = (next: ReviewMode) => w("清理后的题目、背景和选项会发给所选的 Future 平台模型，与 Decider 无关。",
    "The selected Future platform model receives the cleaned title, context and options, separately from Decider.")
    + (next === "execute" ? w("仅在此模式下，审阅模型还会收到原任务和验收标准的片段。",
      " Only this mode also sends the selected reviewer excerpts of the original task and acceptance criteria.") : "");
  const preferences = global ? w("各项目单独统计，只向审阅模型发送同项目中你亲自选择或明确认可的偏好次数。代答不算认可。",
    "Learning sends preference counts from the same project only, based on manual choices and explicit positive feedback. Auto-replies alone never count.")
    : w("开启学习后，只统计本项目中你亲自选的或明确认可的选项，并发送偏好计数。自动代答本身不算认可。",
    "Learning sends preference counts for this project only, based on your manual choices and explicit positive feedback. Auto-replies alone never count.");
  const effect = (next: ReviewMode) => next === "execute" ? w("仅限写明验收标准的新委托，跳过探索和只读任务。只选展示方式或可撤销的实现细节，例如先写测试还是先写代码。题目须完全匹配预设模板，且模型有充分把握。至少等 60 秒，期间可停止。每次委托只批复一次，不会循环。绝不代办付款、对外发送、发布、破坏性操作或工具授权。",
    "Only new delegated work with explicit acceptance criteria. Skips exploration and read-only work. Requires high confidence and exact templates for presentation or reversible implementation choices, like writing tests first. Waits at least 60 seconds; you can stop it. Replies once per assignment, with no automatic loop. Never for payments, sending externally, publishing, destructive actions or tool approvals.")
    : next === "auto" ? w("仅在委托阶段遇到完全匹配的报告详略或排版模板时才可代答。至少等 60 秒，可停止。后续不用工具。绝不代答付款、发布或删除。",
    "Auto-reply is limited to exact report length or layout templates in delegated stages. It waits at least 60 seconds and can be stopped. The follow-up uses no tools. Never for payments, publishing or deletion.")
    : w("只给建议，由你选择并提交。", "Suggestions only. You choose and submit.");
  const cost = w("审阅消耗账号额度，后续回复可能另行计费。", "Reviews use account credits. Follow-ups may cost extra.");
  const save = w("保存审阅设置", "Save review settings");
  const changes = policy.mode !== "off" && w("保存后，原设置下未完成的审阅会停止。", "Saving stops pending reviews under the previous settings.");
  // A native dialog may finish dismissing after the user changed the draft.
  // Only the exact settings that were displayed can authorize tool use.
  const consent = useRef(0);
  useLayoutEffect(() => () => { consent.current++; }, [mode, model, projectId, limit, learn, semantic, global, invalid, c.data, c.host]);
  function requestConsent(next: ReviewMode) {
    if (invalid || (next === mode && !changed)) return;
    const ticket = ++consent.current;
    const target = global ? w("所有项目", "All projects") : project?.name;
    const details = [`${c.host} · ${target} · ${model}`, `${modes(w)[next]} · ${learning(w, learn)}`,
      next === "execute" && toolUse(w), w(`每天最多 ${limit} 次付费审阅。`, `Up to ${limit} paid reviews a day.`), cost,
      scope, effect(next), sharing(next), semantic && `${advice} · ${adviceScope}`, learn && preferences, changes, policy.learn && !learn && clearCounts(w)];
    const title = next === "execute" ? w("允许自动批复并使用工具？", "Allow automatic replies and tool use?") : w("保存审阅设置？", "Save review settings?");
    confirm(title, details.filter(Boolean).join("\n"), () => {
      if (ticket !== consent.current) return;
      consent.current++;
      void c.send({ op: "setReviewPolicy", revision: policy.revision, mode: next, model, dailyLimit: Number(limit), learn, ...(policy.semantic !== undefined && { semantic }), ...(global ? { global: true, projectId: "" } : { projectId }) });
    });
  }
  const projectPicker = <>
    <Pick title={w("审阅项目", "Review project")} value={projectId} options={projects.map(p => ({ label: p.name, value: p.id }))} onSelect={projectId => edit({ ...current, projectId })} />
    {!simple && !project && <Text style={s.warn}>{w("请选择未暂停的项目。", "Choose an active project.")}</Text>}
  </>;
  const modelPicker = !simple &&
    <Pick title={w("审阅模型", "Review model")} value={model} options={models.map(value => ({ label: policy.supportsGlobal && value === recommended ? `${value} · ${w("推荐", "Recommended")}` : value, value }))} onSelect={model => edit({ ...current, model })} />;
  const modelWarning = !models.includes(model) && <Text style={s.warn}>{w("请选择可用的 Future 平台模型。", "Choose an available Future platform model.")}</Text>;
  const budgetField = <>
    <Field label={w("每日付费审阅上限（1–30）", "Daily paid review limit (1–30)")} keyboardType="number-pad" value={limit} onChangeText={limit => edit({ ...current, limit })} />
    <Text style={validLimit ? s.hint : s.warn}>{validLimit ? cost : w("请输入 1 到 30 的整数。", "Enter a whole number from 1 to 30.")}</Text>
  </>;
  const options = !simple && <>
    {budgetField}
    <Action label={learning(w, learn)} selected={learn} onPress={() => edit({ ...current, learn: !learn })} />
    <Text style={s.hint}>{preferences}</Text>
    {policy.semantic !== undefined && <SettingsSwitch label={advice} description={adviceScope} value={semantic} onChange={semantic => edit({ ...current, semantic })} />}
    {!!policy.insights?.length && <Disclosure label={w("我常做的决定", "Recurring decisions")}>
      <Text style={s.hint}>{w("只统计你亲自答复的记录。重复指同项目、同阶段再次遇到这类问题。", "Manual replies only. Repeats count later decisions of the same kind in the same project and stage.")}</Text>
      {policy.insights.map(row => <View key={slot(row.projectId, row.category)}>
        <Text style={s.accent}>{projectName(c, row.projectId)} · {category(w, row.category) ?? w("其他", "Other")}{row.ask && w(" · 由我答复", " · I reply")}</Text>
        <Text style={s.hint}>{w(`共 ${row.compared} 次，与建议一致 ${row.agreed} 次，重复 ${row.repeated} 次`, `${row.agreed} of ${row.compared} matched suggestions · ${row.repeated} repeats`)}</Text>
      </View>)}
    </Disclosure>}
    {!!changes && <Text style={s.hint}>{changes}</Text>}
  </>;
  if (simple || policy.supportsGlobal === true) {
    const { shadow, today, dailyLimit } = policy;
    const all = w("所有项目", "All projects");
    const target = global ? all : project?.name || w("请选择项目", "Choose a project");
    const savedTarget = allProjects ? all : projectName(c, policy.projectId);
    const active = policy.mode !== "off";
    const budget = validLimit ? w(`每天最多 ${limit} 次付费审阅`, `Up to ${limit} paid reviews a day`) : w("请核对审阅上限", "Check the review limit");
    const summary = active ? `${savedTarget} · ${w(`今日付费审阅 ${today}/${dailyLimit} 次`, `${today}/${dailyLimit} paid reviews today`)}` : `${target} · ${budget}`;
    const description = simple
      ? `${summary}\n${w("仅限新委托。原会话可使用已有工具权限继续工作，可能另行计费。", "New assignments only. The conversation can continue with existing tool permissions. Follow-ups may cost extra.")}`
      : `${execute ? savedTarget : target} · ${w("仅限符合条件的新委托。原会话可用已有工具权限继续工作。审阅消耗积分。",
        "Eligible new assignments only. The original conversation can resume with existing tool permissions. Reviews use credits.")}`;
    const permission = <SettingsSwitch label={modes(w).execute} value={execute} disabled={execute ? blocked : invalid}
      description={description} onChange={enabled => {
        if (enabled === execute) return;
        if (enabled) requestConsent("execute");
        else turnOff();
      }} />;
    const stop = active && !execute && <Action danger label={w("关闭 AI 审阅", "Turn off AI review")} disabled={blocked} onPress={turnOff} />;
    if (simple) return <View testID="council-review-permission" style={s.group}>
      {permission}
      {!model && <Text style={s.warn}>{w("没有可用的审阅模型，请检查电脑上的 Future 平台模型。", "No eligible reviewer. Check Future models on this computer.")}</Text>}
      {!global && !project && <Text style={s.warn}>{w("请在「适用项目与每日上限」中选择未暂停的项目。", "Choose an active project under Scope and daily limit.")}</Text>}
      {active && !execute && <Text style={s.accent}>{modes(w)[policy.mode]} · {cost}</Text>}
      {policy.learn && <Text style={s.hint}>{learning(w, true)} · {clearCounts(w)}</Text>}
      {policy.semantic && <Text style={s.hint}>{advice} · {adviceScope}</Text>}
      {stop}
      <Disclosure label={w("适用项目与每日上限", "Scope and daily limit")}>
        {policy.supportsGlobal && <SettingsSwitch label={w("审阅所有项目", "Review all projects")} value={global} onChange={global => edit({ ...current, global })} />}
        {!global && projectPicker}
        {budgetField}
        {policy.learn && <SettingsSwitch label={w("学习偏好", "Learn preferences")} value={learn} onChange={learn => edit({ ...current, learn })} />}
        {policy.semantic && <SettingsSwitch label={advice} description={adviceScope} value={semantic} onChange={semantic => edit({ ...current, semantic })} />}
      </Disclosure>
      {active && changed && !!model && <>
        <Text style={s.hint}>{w("待保存", "Unsaved")} · {target} · {budget}</Text>
        <Action primary label={save} disabled={disabled} onPress={() => requestConsent(mode)} />
      </>}
    </View>;
    return <View testID="council-review-form" style={s.group}>
      {permission}
      {modelWarning}
      {active && <>
        <Text style={s.accent}>{modes(w)[policy.mode]} · {savedTarget} · {w(`今日 ${today}/${dailyLimit} 次`, `${today}/${dailyLimit} today`)} · {policy.model}</Text>
        {policy.learn && <Text style={s.hint}>{clearCounts(w)}</Text>}
        {stop}
        {changed && <>
          <Text style={s.hint}>{w("待保存", "Unsaved")} · {target} · {model} · {budget} · {learning(w, learn)}</Text>
          <Action primary label={save} disabled={disabled} onPress={() => requestConsent(mode)} />
        </>}
      </>}
      <Disclosure label={w("审阅详情与对照", "Review details and comparison")} summary={!active && models.includes(model) && <Text style={s.hint}>{model} · {budget}</Text>}>
        {modelPicker}
        {shadow && <View style={s.inset}>
          <Text style={s.accent}>{shadow.compared
            ? w(`手动答复 ${shadow.compared} 次，与建议一致 ${shadow.agreed} 次`, `${shadow.agreed} of ${shadow.compared} manual replies matched the suggestion`)
            : w("暂无可对照的手动答复", "No manual replies to compare yet")}</Text>
          <Text style={s.hint}>{w("只对照建议和你的实际选择。一致不代表正确，也不会自动开启执行。", "Compares suggestions with your choices. Agreement doesn’t prove correctness or enable execution.")}</Text>
        </View>}
        <SettingsSwitch label={w("审阅所有项目", "Review all projects")} value={global} onChange={global => edit({ ...current, global })} />
        {!global && projectPicker}
        <Text style={s.hint}>{scope}</Text>
        {execute && <Text style={s.warn}>{toolUse(w)}</Text>}
        <Text style={s.hint}>{effect(mode)}</Text>
        <Text style={s.hint}>{sharing(mode)}</Text>
        {policy.learn && <Text style={s.hint}>{w(`已记录 ${policy.examples} 条偏好`, `${policy.examples} examples`)}</Text>}
        {options}
        {policy.mode !== "draft" && <Action label={w("只建议，由我答复", "Suggest only, I’ll reply")} disabled={invalid} onPress={() => requestConsent("draft")} />}
      </Disclosure>
    </View>;
  }
  return <View testID="council-review-form" style={s.group}>
    <Text style={s.hint}>{scope}</Text>
    <View style={s.wrap}>{(["draft", "auto", "execute"] as const).map(value => <Action key={value} label={modes(w)[value]} selected={mode === value} onPress={() => edit({ ...current, mode: value })} />)}</View>
    {execute && <Text style={s.warn}>{toolUse(w)}</Text>}
    <Text style={s.hint}>{effect(mode)}</Text>
    {projectPicker}
    {modelPicker}
    {modelWarning}
    <Text style={s.hint}>{sharing(mode)}</Text>
    {options}
    <Action primary label={save} disabled={disabled} onPress={() => requestConsent(mode)} />
  </View>;
}

const pending = (item: CouncilBriefReview) => item.status === "checking" || item.status === "queued";
function ReviewResult({ c, item, children }: PropsWithChildren<{ c: Controls; item: CouncilBriefReview }>) {
  const w = useWords(); const s = useStyles();
  const status = {
    checking: w("审阅中", "Reviewing"), draft: w("只建议", "Suggestion"), manual: w("请你决定", "Your decision"),
    queued: item.execute ? w("批复后自动继续执行原任务", "Will automatically resume the original task after replying") : w("等待自动发送", "Auto-reply queued"),
    sent: item.execute ? w("已批复，原会话已接手", "Replied. The original conversation took over") : w("已自动发送", "Auto-reply sent"),
    unknown: w("发送结果待核对", "Delivery unconfirmed"),
    failed: w("审阅失败", "Review failed"), answered: w("已手动答复", "Answered manually"), stopped: w("已停止", "Stopped"),
  }[item.status];
  const key = slot("stopReview", item.id);
  const stop = item.execute ? w("停止自动批复", "Stop automatic reply") : w("停止代答", "Stop auto-reply");
  const decision = item.execute && (item.status === "queued" || item.status === "sent");
  return <>
    <View style={s.wrap}>
      <Text style={s.accent}>AI · {status}</Text>
      <Text style={s.hint}>{item.model}</Text>
    </View>
    {!!item.label && <Text style={s.title}>{decision ? w("选择：", "Choice: ") : w("建议：", "Suggestion: ")}{item.label}</Text>}
    {!!item.reason && <Text selectable style={s.text}>{item.reason}</Text>}
    {!!item.basis && <Text style={s.hint}>{item.basis}</Text>}
    {!!item.shadow && <Text style={s.hint}>{item.shadow === "agreed" ? w("你的选择与建议一致", "Your choice matched the suggestion") : w("你的选择与建议不同", "Your choice differed from the suggestion")}</Text>}
    {item.execute && item.status === "sent" && <Text style={s.hint}>{w("不代表任务已完成。请在原会话查看进度。", "This is not a completion notice. Check progress in the original conversation.")}</Text>}
    {item.status === "queued" && <Text style={s.warn}>{item.execute
      ? w("无需点选。排队至少 60 秒后自动批复，原会话可使用工具。编辑草稿不会停止批复。", "No action needed. After at least 60 seconds in the queue, the original conversation can resume with tools. Editing won’t stop it.")
      : w("排队至少 60 秒后才会发送。编辑草稿不会停止代答。", "Waits at least 60 seconds from queueing. Editing your draft won’t stop auto-reply.")}</Text>}
    {(pending(item) || children) && <View style={s.wrap}>
      {pending(item) && <Action danger testID="council-review-stop" label={item.status === "queued" ? stop : w("停止本次审阅", "Stop this review")} disabled={c.blocked(key)}
        onPress={() => void c.send({ op: "stopReview", id: item.id }, key)} />}
      {children}
    </View>}
  </>;
}

export function BriefReview({ c, item, question, draftKey, waiting, covered }: {
  c: Controller; item: CouncilBriefReview; question: CouncilQuestion; draftKey: string; waiting: boolean; covered: boolean;
}) {
  const w = useWords(); const s = useStyles();
  // Only the host decides if/when to send. Refresh an open, unobscured brief
  // while its review is in flight; never count down from a phone clock.
  const watch = pending(item) && !covered && !c.locked;
  const { refresh } = c;
  useEffect(() => {
    if (!watch) return;
    const timer = setTimeout(() => void refresh(), 12_000);
    return () => clearTimeout(timer);
  }, [watch, refresh, c.synced]);
  const matches = question.options.filter(o => o.id === item.selectedId);
  const choice = matches.length === 1 && matches[0]!;
  const applicable = choice && (!item.label || item.label === choice.label)
    && (item.status === "draft" || item.status === "stopped" || (item.status === "queued" && !item.execute));
  return <View testID="council-brief-review" style={s.inset}>
    <ReviewResult c={c} item={item}>
      {applicable && <Action label={w(`选入草稿：${choice.label}`, `Use in draft: ${choice.label}`)} disabled={waiting || c.blocked(draftKey)}
        onPress={() => c.edit(draftKey, { selected: [choice.id] })} />}
    </ReviewResult>
  </View>;
}
