import { useEffect, useMemo, useState } from "react";
import { AppState, Pressable, Text, useWindowDimensions, View } from "react-native";
import { councilBrief, councilPick, type CouncilQuestion } from "@future-os/remote-protocol";
import type { Step } from "./fleet";
import { acknowledgeBriefs } from "./reader";
import { Estimate } from "./Estimate";
import { BriefReview } from "./Review";
import { slot } from "./journal";
import { answerKey, currentQuestion, questions, useReminderClock, wakeAt, type Question, type ScreenProps } from "./routes";
import { Action, Card, Content, Disclosure, Field, labels, time, useStyles, useWords } from "./ui";

function Context({ brief }: { brief: ReturnType<typeof councilBrief> }) {
  const s = useStyles(); const w = useWords();
  const { request, accept, goal, background, brief: scope } = brief;
  return <>
    {!!background && <View style={s.inset}>
      <Text style={s.accent}>{w("事情的来龙去脉", "What led here")}</Text>
      <Text selectable style={s.text}>{background}</Text>
    </View>}
    {!!request && <View><Text style={s.accent}>{w("原来的委托", "Your request")}</Text><Text selectable style={s.text}>{request}</Text></View>}
    {!!accept && <View><Text style={s.accent}>{w("怎样才算做好", "What the result needs to meet")}</Text><Text selectable style={s.text}>{accept}</Text></View>}
    {!!(goal || scope) && <Disclosure label={w("项目目标与约定", "Project goals and limits")}>
      {!!goal && <Text selectable style={s.text}>{goal}</Text>}
      {!!scope && <Text selectable style={s.text}>{scope}</Text>}
    </Disclosure>}
  </>;
}

function Choices({ question, disabled, selected, choose }: {
  question: CouncilQuestion; disabled: boolean; selected: string[]; choose(ids: string[]): void;
}) {
  const s = useStyles(); const w = useWords(); const { width, fontScale } = useWindowDimensions();
  const [expanded, expand] = useState(false);
  const canCompare = question.options.length === 2 && width >= 365 && fontScale <= 1.15 && s.text.fontSize <= 17;
  const pair = canCompare && !expanded;
  const multi = question.mode === "multi";
  return <View style={s.group}>
    <View style={s.wrap}>
      <Text style={s.title}>{multi ? w("可多选", "Choose one or more") : w("选一个方案", "Choose one")}</Text>
      {canCompare && <Action label={expanded ? w("并排看", "Side by side") : w("展开对比", "Expand")} onPress={() => expand(!expanded)} />}
    </View>
    <View style={pair ? s.tiles : s.group}>{question.options.map(option => {
      const active = selected.includes(option.id);
      return <Pressable key={option.id} accessibilityRole={multi ? "checkbox" : "radio"} aria-checked={active} accessibilityState={{ checked: active, disabled }}
        accessibilityLabel={[option.label, option.note].filter(Boolean).join(". ")} disabled={disabled} style={[s.panel, pair && s.tile, active && s.picked]}
        onPress={() => choose(councilPick(question, selected, option.id))}>
        <Text style={s.title}>{active ? "✓ " : "○ "}{option.label}</Text>
        {!!option.note && <Text style={s.text}>{option.note}</Text>}
      </Pressable>;
    })}</View>
  </View>;
}

export function Focus({ c, batch, back, covered, step }: ScreenProps & { batch: Question[]; covered: boolean; step?: Step }) {
  const w = useWords(); const s = useStyles(); const { width, fontScale } = useWindowDimensions();
  const [index, setIndex] = useState(0);
  const [sent, setSent] = useState(0);
  const [pending, setPending] = useState(0);
  const [snoozed, setSnoozed] = useState(0);
  const live = useMemo(() => questions(c.data), [c.data]);
  const now = useReminderClock(live, c.synced);
  const item = batch[index];
  const reader = step?.reader;
  const liveKey = item?.session.briefKey;
  const visible = reader && liveKey && !covered && c.fresh && !c.locked && currentQuestion(c.data, item)
    && c.data.briefKeys?.includes(liveKey) && live.some(x => x.session.id === item.session.id && x.session.briefKey === liveKey && wakeAt(x) <= now);
  useEffect(() => {
    if (visible && AppState.currentState === "active") void acknowledgeBriefs(reader!, [liveKey!]).catch(() => {});
  }, [visible, reader, liveKey]);
  if (!item?.session.question) return <Content><Card>
    <Text style={s.hero}>{w("本批到这里", "End of this batch")}</Text>
    <Text style={s.text}>{w(`已送达 ${sent} · 待核对 ${pending} · 已稍后 ${snoozed} · 跳过 ${index - sent - pending - snoozed}`, `Received ${sent} · Unconfirmed ${pending} · Snoozed ${snoozed} · Skipped ${index - sent - pending - snoozed}`)}</Text>
    {!!snoozed && <Text style={s.hint}>{w("稍后不代表答复，可在全部奏折中恢复。", "Snoozed questions are unanswered. Find them in All items.")}</Text>}
    <Action primary label={w("返回", "Back")} onPress={back} />
  </Card></Content>;
  const key = answerKey(item);
  const { session, projectId } = item;
  const q = item.session.question;
  const project = c.data.projects.find(p => p.id === projectId);
  const selected = c.journal.drafts[key]?.selected ?? [];
  const text = c.journal.drafts[key]?.text ?? "";
  const review = c.data.reviewPolicy && q.mode === "single" && c.data.briefReviews?.find(x =>
    x.sessionId === session.id && x.questionId === q.id && x.projectId === projectId);
  const stale = !currentQuestion(c.data, item);
  const current = live.find(x => answerKey(x) === key) ?? item;
  const wake = wakeAt(current);
  const sleeping = wake > now;
  const dueMs = current.reminder?.dueMs;
  const tooLate = !sleeping && dueMs !== undefined && dueMs <= now + 3_600_000;
  const reminderKey = slot("snooze", session.id, q.id);
  const waiting = c.journal.pending.some(p => p.slot === key || p.slot === reminderKey);
  const noSnooze = stale || waiting || tooLate || !c.data.agentAvailable || c.blocked(reminderKey);
  const checked = q.options.filter(o => selected.includes(o.id));
  const disabled = stale || waiting || !c.data.agentAvailable || project?.paused || c.blocked(key) || !checked.length || checked.length !== selected.length;
  const compact = width < 365 || fontScale > 1.15 || s.text.fontSize > 17;
  const brief = councilBrief(c.data, session);
  const next = (outcome: "sent" | "snoozed" | "skipped") => {
    if (step) step.next(outcome === "skipped" && waiting ? "pending" : outcome);
    else setIndex(index + 1);
  };
  const position = step?.index ?? index;
  const size = step?.total ?? batch.length;
  const source = <View style={s.row}>
    <Text style={[s.hint, s.fill]}>{brief.sourceTitle}</Text>
    <Action testID="council-source" label={w("查看原会话", "Open conversation")} disabled={!c.canOpen(session.id)} onPress={() => c.openSession(session.id)} />
  </View>;
  const result = review && <BriefReview c={c} item={review} question={q} draftKey={key} waiting={waiting} covered={covered} />;
  // A successful handoff normally removes the question from the live list.
  // Keep its matching receipt visible, never the old draft or send controls.
  if (review && review.execute && review.status === "sent") return <Content key={key} testID="council-brief" covered={covered}>
    <Text accessibilityRole="header" style={s.hero}>{q.title}</Text>
    {result}
    {source}
    <Action label={w("继续查看 →", "Continue →")} onPress={() => { setSent(n => n + 1); next("sent"); }} />
  </Content>;
  const queued = !stale && review && review.execute && review.status === "queued";
  async function remind() {
    if (noSnooze) return;
    const untilMs = sleeping ? 0 : Date.now() + 3_600_000;
    const receipt = await c.send({ op: "snooze", sessionId: session.id, questionId: q.id, untilMs,
      kind: current.invitation ? "invitation" : "decision", dueMs }, reminderKey);
    if (receipt?.status === "saved" && untilMs) { setSnoozed(n => n + 1); next("snoozed"); }
  }
  async function answer() {
    if (disabled) return;
    const receipt = await c.send({ op: "answer", sessionId: session.id, questionId: q.id, selectedIds: selected, text }, key);
    if (receipt?.status === "accepted") { setSent(n => n + 1); next("sent"); }
  }
  return <>
    <Content key={key} testID="council-brief" covered={covered}>
      <View style={s.wrap}>
        <Text style={s.accent}>{[current.invitation ? w("一起选", "Invitation") : w("待决定", "Decision"), project?.name, brief.phase && labels(w)[brief.phase]].filter(Boolean).join(" · ")}</Text>
        {size > 1 && <Text style={s.hint}>{position + 1} / {size}</Text>}
      </View>
      <Text accessibilityRole="header" style={s.hero}>{q.title}</Text>
      {sleeping && <Text style={s.hint}>{w("稍后至", "Snoozed until")} {time(wake)}</Text>}
      {dueMs !== undefined && <Text style={s.warn}>{w("截止", "Due")} {time(dueMs)}{tooLate && w(" · 一小时后会错过期限", " · An hour would miss the deadline")}</Text>}
      {stale && <Text accessibilityRole="alert" style={s.warn}>{w("暂时无法确认原题。它可能已被回复或移到别处。原稿已保留，不会带到新题。", "We can’t confirm this question. It may have been answered or moved. Your draft stays here, not on a new question.")}</Text>}
      {project?.paused && <Text style={s.warn}>{w("项目已暂停，请先恢复项目。", "Resume this project before replying.")}</Text>}
      {!!q.context && q.context.trim() !== q.title.trim() && <Text selectable style={s.text}>{q.context}</Text>}
      {!stale && result}
      {!stale && <Context brief={brief} />}
      {source}
      {!stale && q.brief && <Estimate question={q} />}
      <Choices question={q} disabled={stale || waiting || c.busy} selected={selected} choose={ids => c.edit(key, { selected: ids })} />
      <Field multiline label={w("补充一句", "Add a note")} value={text} editable={!c.busy && !stale} onChangeText={value => c.edit(key, { text: value })} />
      <Text style={s.hint}>{w("选好后再提交。不写补充也可以。", "Submit to send your own choice. A note is optional.")}</Text>
      <View style={s.wrap}>
        <Action label={sleeping ? w("取消稍后", "Unsnooze") : w("一小时后提醒", "Snooze for 1 hour")} disabled={noSnooze} onPress={() => void remind()} />
        <Action label={w("本批跳过", "Skip this time")} disabled={c.busy} onPress={() => { if (waiting) setPending(n => n + 1); next("skipped"); }} />
      </View>
    </Content>
    <View style={[s.foot, !compact && s.row]}>
      <View style={!compact && s.fill}>
        <Text numberOfLines={2} style={s.title}>{checked.map(o => o.label).join(" · ") || (queued ? w("等待自动批复，无需提交", "Automatic reply queued. No need to submit.") : w("尚未选择", "Nothing selected"))}</Text>
        <Text style={s.hint} numberOfLines={2}>{[c.host, project?.name, session.title].filter(Boolean).join(" · ")}</Text>
      </View>
      <Action primary testID="answer-council" label={waiting ? w("待核对", "Unconfirmed") : position + 1 < size ? w("提交并看下一件 →", "Submit & next →") : w("提交答复", "Submit answer")} disabled={disabled} onPress={() => void answer()} />
    </View>
  </>;
}
