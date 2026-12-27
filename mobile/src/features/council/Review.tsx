import { useEffect, useLayoutEffect, useRef, useState, type PropsWithChildren } from "react";
import { Text, View } from "react-native";
import type { CouncilBriefReview, CouncilQuestion, CouncilReviewPolicy } from "@future-os/remote-protocol";
import { slot } from "./journal";
import type { Controller } from "./useCouncil";
import { Action, Card, Disclosure, Field, Pick, time, useStyles, useWords, type Words } from "./ui";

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

export function ReviewSettings({ c, policy, confirm }: SettingsProps) {
  const w = useWords(); const s = useStyles();
  const { mode, projectId, model, today, dailyLimit, learn, examples, revision } = policy;
  const reviews = c.data.briefReviews;
  const form = <ReviewForm key={revision} c={c} policy={policy} confirm={confirm} />;
  return <View testID="council-review-settings" style={s.panel}>
    <Disclosure label={`${w("AI 审阅奏折", "AI brief review")} · ${modes(w)[mode]}`}>
      {mode !== "off" && <View style={s.inset}>
        <Text style={s.accent}>{projectName(c, projectId)} · {model}</Text>
        <Text style={s.hint}>{w(`今日 ${today}/${dailyLimit} 次`, `${today}/${dailyLimit} today`)} · {learning(w, learn)}{learn && w(` · ${examples} 条`, ` · ${examples} examples`)}</Text>
        {mode === "execute" && <Text style={s.warn}>{toolUse(w)}</Text>}
        {learn && <Text style={s.hint}>{clearCounts(w)}</Text>}
        <Action danger label={w("关闭 AI 审阅", "Turn off AI review")} disabled={c.blocked("setReviewPolicy")}
          onPress={() => void c.send({ op: "setReviewPolicy", revision, mode: "off", projectId: "", model: "", dailyLimit, learn: false })} />
      </View>}
      {!!reviews?.length && <Disclosure label={w("最近的审阅", "Recent reviews")}>
        <Text style={s.hint}>{w("每条只能评价一次。标为「不合适」会停止该项目的代答，改为只建议。", "Rate each review once. A poor fit switches auto-reply to suggestions only for that project.")}</Text>
        {reviews.map(item => <Card key={item.id}>
          <Text style={s.hint}>{projectName(c, item.projectId)} · {time(item.updatedAtMs)}</Text>
          <Text style={s.title}>{item.title}</Text>
          <ReviewResult c={c} item={item} />
          {(item.status === "sent" || item.status === "answered") && <View style={s.wrap}>
            {(["good", "bad"] as const).map(feedback => <Action key={feedback} label={feedback === "good" ? w("合适", "Good fit") : w("不合适", "Poor fit")}
              selected={item.feedback === feedback} disabled={!!item.feedback || c.blocked(slot("reviewFeedback", item.id))}
              onPress={() => void c.send({ op: "reviewFeedback", id: item.id, feedback }, slot("reviewFeedback", item.id))} />)}
          </View>}
        </Card>)}
      </Disclosure>}
      {mode === "off" ? form : <Disclosure label={w("更改审阅设置", "Edit review settings")}>{form}</Disclosure>}
    </Disclosure>
  </View>;
}

function ReviewForm({ c, policy, confirm }: SettingsProps) {
  const w = useWords(); const s = useStyles();
  const projects = c.data.projects.filter(p => !p.paused);
  const models = [...new Set(c.data.models.filter(reviewModel))];
  const [mode, setMode] = useState<Exclude<CouncilReviewPolicy["mode"], "off">>(policy.mode === "off" ? "draft" : policy.mode);
  const execute = mode === "execute";
  const [projectId, setProject] = useState(policy.projectId);
  const [model, setModel] = useState(policy.model || models.find(id => id === "future/gpt-6.3-astra") || "");
  const [limit, setLimit] = useState(String(policy.dailyLimit));
  const [learn, setLearn] = useState(policy.mode !== "off" && policy.learn);
  const project = projects.find(p => p.id === projectId);
  const validLimit = /^(?:[1-9]|[12]\d|30)$/.test(limit);
  const changed = mode !== policy.mode || projectId !== policy.projectId || model !== policy.model || Number(limit) !== policy.dailyLimit || learn !== policy.learn;
  const disabled = c.blocked("setReviewPolicy") || !changed || !project || !models.includes(model) || !validLimit;
  const scope = w("一次只审阅一个项目。仅限开启后由军机处派工产生的新单选奏折，不处理工具授权。",
    "One project at a time. Only new single-choice briefs from work dispatched by Council after enabling. Never handles tool approvals.");
  const sharing = w("清理后的题目、背景和选项会发给所选的 Future 平台模型，与 Decider 无关。",
    "The selected Future platform model receives the cleaned title, context and options, separately from Decider.")
    + (execute ? w("仅在此模式下，审阅模型还会收到原任务和验收标准的片段。",
      " Only this mode also sends the selected reviewer excerpts of the original task and acceptance criteria.") : "");
  const preferences = w("开启学习后，只统计本项目中你亲自选的或明确认可的选项，并发送偏好计数。自动代答本身不算认可。",
    "Learning sends preference counts for this project only, based on your manual choices and explicit positive feedback. Auto-replies alone never count.");
  const effect = execute ? w("仅限写明验收标准的新委托，跳过探索和只读任务。只选展示方式或可撤销的实现细节，例如先写测试还是先写代码。题目须完全匹配预设模板，且模型有充分把握。至少等 60 秒，期间可停止。每次委托只批复一次，不会循环。绝不代办付款、对外发送、发布、破坏性操作或工具授权。",
    "Only new delegated work with explicit acceptance criteria. Skips exploration and read-only work. Requires high confidence and exact templates for presentation or reversible implementation choices, like writing tests first. Waits at least 60 seconds; you can stop it. Replies once per assignment, with no automatic loop. Never for payments, sending externally, publishing, destructive actions or tool approvals.")
    : mode === "auto" ? w("仅在委托阶段遇到完全匹配的报告详略或排版模板时才可代答。至少等 60 秒，可停止。后续不用工具。绝不代答付款、发布或删除。",
    "Auto-reply is limited to exact report length or layout templates in delegated stages. It waits at least 60 seconds and can be stopped. The follow-up uses no tools. Never for payments, publishing or deletion.")
    : w("只给建议，由你选择并提交。", "Suggestions only. You choose and submit.");
  const cost = w("审阅消耗账号额度，后续回复可能另行计费。", "Reviews use account credits. Follow-ups may cost extra.");
  const save = w("保存审阅设置", "Save review settings");
  const changes = policy.mode !== "off" && w("保存后，原设置下未完成的审阅会停止。", "Saving stops pending reviews under the previous settings.");
  // A native dialog may finish dismissing after the user changed the draft.
  // Only the exact settings that were displayed can authorize tool use.
  const consent = useRef(0);
  useLayoutEffect(() => () => { consent.current++; }, [mode, model, projectId, limit, learn, disabled]);
  function requestConsent() {
    if (disabled) return;
    const ticket = ++consent.current;
    const details = [`${c.host} · ${project.name} · ${model}`, `${modes(w)[mode]} · ${learning(w, learn)}`,
      execute && toolUse(w), w(`每天最多 ${limit} 次付费审阅。`, `Up to ${limit} paid reviews a day.`), cost, scope, effect, sharing, learn && preferences, changes, policy.learn && !learn && clearCounts(w)];
    const title = execute ? w("允许自动批复并使用工具？", "Allow automatic replies and tool use?") : w("保存审阅设置？", "Save review settings?");
    confirm(title, details.filter(Boolean).join("\n"), () => {
      if (ticket !== consent.current) return;
      consent.current++;
      void c.send({ op: "setReviewPolicy", revision: policy.revision, mode, model, projectId, dailyLimit: Number(limit), learn });
    });
  }
  return <View testID="council-review-form" style={s.group}>
    <Text style={s.hint}>{scope}</Text>
    <View style={s.wrap}>{(["draft", "auto", "execute"] as const).map(value => <Action key={value} label={modes(w)[value]} selected={mode === value} onPress={() => setMode(value)} />)}</View>
    {execute && <Text style={s.warn}>{toolUse(w)}</Text>}
    <Text style={s.hint}>{effect}</Text>
    <Pick title={w("审阅项目", "Review project")} value={projectId} options={projects.map(p => ({ label: p.name, value: p.id }))} onSelect={setProject} />
    {!project && <Text style={s.warn}>{w("请选择未暂停的项目。", "Choose an active project.")}</Text>}
    <Pick title={w("审阅模型", "Review model")} value={model} options={models.map(value => ({ label: value, value }))} onSelect={setModel} />
    {!models.includes(model) && <Text style={s.warn}>{w("请选择可用的 Future 平台模型。", "Choose an available Future platform model.")}</Text>}
    <Text style={s.hint}>{sharing}</Text>
    <Field label={w("每日付费审阅上限（1–30）", "Daily paid review limit (1–30)")} keyboardType="number-pad" value={limit} onChangeText={setLimit} />
    <Text style={validLimit ? s.hint : s.warn}>{validLimit ? cost : w("请输入 1 到 30 的整数。", "Enter a whole number from 1 to 30.")}</Text>
    <Action label={learning(w, learn)} selected={learn} onPress={() => setLearn(!learn)} />
    <Text style={s.hint}>{preferences}</Text>
    {!!changes && <Text style={s.hint}>{changes}</Text>}
    <Action primary label={save} disabled={disabled} onPress={requestConsent} />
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
