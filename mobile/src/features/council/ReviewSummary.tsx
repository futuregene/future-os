import { Text, View } from "react-native";
import { useStyles, useWords } from "./ui";

// Only a matching receipt counts as delivery. A skipped item has no delivery
// to check; an unknown outcome must never invite the user to send it again.
export function ReviewSummary({ sent, pending, skipped, snoozed }: {
  sent: number; pending: number; skipped: number; snoozed: number;
}) {
  const w = useWords(); const s = useStyles();
  return <View style={s.group} accessibilityLiveRegion="polite">
    {!!sent && <>
      <Text style={s.hero}>{w(`${sent} 条答复已送达`, sent === 1 ? "1 reply delivered" : `${sent} replies delivered`)}</Text>
      <Text style={s.text}>{w("原会话已收到答复。工作进展可以在「运行中」查看。", "Your replies reached the original conversations. See Activity for progress.")}</Text>
    </>}
    {!!pending && <Text style={s.warn}>{w(`${pending} 件还没确认送达。请先看发送记录，不要重复提交。`, `Unconfirmed ${pending} · Check Receipts before doing anything else. Don’t resend.`)}</Text>}
    {!!snoozed && <Text style={s.text}>{w(`${snoozed} 件稍后提醒，还没有答复。`, `Snoozed ${snoozed} · These questions still need an answer.`)}</Text>}
    {!!skipped && <Text style={s.text}>{w(`${skipped} 件暂时跳过，没有发送答复。`, `Skipped ${skipped} · No reply sent.`)}</Text>}
  </View>;
}
