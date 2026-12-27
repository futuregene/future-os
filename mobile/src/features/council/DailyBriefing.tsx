import { useState, type PropsWithChildren } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import type { Controller } from "./useCouncil";
import { Action, time, useStyles, useWords } from "./ui";

export function DailyBriefing({ c, headline, children }: PropsWithChildren<{ c: Controller; headline: string }>) {
  const w = useWords(); const s = useStyles();
  const [expanded, expand] = useState(false);
  // The host returns recent reviews, not a daily total. Only confirmed
  // automatic replies belong here; neither queued nor manually answered do.
  const sent = (c.data.briefReviews ?? []).filter(item => item.status === "sent");
  return <View testID="council-daily" style={[s.inset, { gap: 2, paddingBottom: 5 }]}>
    <Text style={s.hint}>{w("今日简报", "Daily briefing")}  ·  {new Date(c.synced).toLocaleDateString()}
      {(c.data.partial || c.data.moreHistory || c.page > 0) && w(" · 仅显示部分记录", " · Loaded only")}</Text>
    <Text accessibilityRole="header" style={s.hero}>{headline}</Text>
    <ScrollView horizontal testID="council-counts" showsHorizontalScrollIndicator={false} contentContainerStyle={[s.row, { gap: 2 }]}>
      {children}
    </ScrollView>
    {!!sent.length && <>
      <View style={s.rule} />
      <View style={s.row}>
        <Text style={[s.hint, s.fill]}>{w(`最近自动答复 ${sent.length} 条 · 已发送不代表完成`, `${sent.length} recent ${sent.length === 1 ? "auto-reply" : "auto-replies"} · Sent, not proof of completion`)}</Text>
        {sent.length > 1 && <Action compact label={expanded ? w("收起", "Less") : w("展开", "Show all")} onPress={() => expand(!expanded)} />}
      </View>
      {sent.slice(0, expanded ? sent.length : 1).map(item => {
        const owners = c.data.projects.filter(p => p.sessionIds.includes(item.sessionId));
        const current = owners.length === 1 && owners[0]?.id === item.projectId && c.canOpen(item.sessionId);
        const title = [item.title, item.label].filter(Boolean).join(" · ");
        const label = current ? w("原会话", "Source") : w("原会话不可用", "Source unavailable");
        return <Pressable key={item.id} accessibilityRole="button" accessibilityLabel={`${label} · ${title}`}
          accessibilityState={{ disabled: !current }} disabled={!current} onPress={() => { if (current) c.openSession(item.sessionId); }}
          style={({ pressed }) => [s.control, s.row, pressed && s.pressed]}>
          <View style={s.fill}>
            <Text numberOfLines={2} style={s.accent}>{title}</Text>
            <Text style={s.hint}>{time(item.updatedAtMs)}</Text>
          </View>
          <Text style={s.hint}>{label}{current && " ›"}</Text>
        </Pressable>;
      })}
    </>}
  </View>;
}
