import { councilEstimate, type CouncilQuestion } from "@future-os/remote-protocol";
import { useState } from "react";
import { Text, View } from "react-native";
import { Action, useInk, useStyles, useWords } from "./ui";

export function Estimate({ question, example }: { question: CouncilQuestion; example?: boolean }) {
  const [index, choose] = useState(0);
  const [details, expand] = useState(false);
  const s = useStyles(); const ink = useInk(); const w = useWords();
  const brief = councilEstimate(question);
  if (!brief || index >= brief.levels.length) return null;
  const { quantity, levels, unit, series, source } = brief;
  const values = series.map(row => row.totals[index]!);
  const scale = Math.max(1, ...values);
  const format = new Intl.NumberFormat(w("zh-CN", "en-US")).format;
  return <View style={[s.note, { borderRadius: 14, paddingHorizontal: 10 }]}>
    <View style={s.wrap}>
      <Text style={s.title}>{w("算一算", "Compare estimates")}</Text>
      {!example && <Text style={s.hint}>{w("试算不会替你选择。要采用这个数量，请写在补充里。", "Estimates don’t select an option. To use a quantity, add it to your note.")}</Text>}
    </View>
    <View style={s.wrap}>
      <Text style={s.text}>{quantity}</Text>
      {levels.map((n, i) => <Action key={n} selected={index === i} label={format(n)} onPress={() => choose(i)} />)}
    </View>
    <View accessibilityLiveRegion="polite" style={{ gap: 9 }}>
      {series.map((row, i) => <View key={row.id} style={{ gap: 5 }}>
        <View style={s.wrap}>
          <Text style={[s.text, s.fill]}>{question.options[i]!.label}</Text>
          <Text style={[s.title, { fontVariant: ["tabular-nums"] }]}>{`${format(values[i]!)} ${unit}`}</Text>
        </View>
        <View style={{ backgroundColor: ink.line, borderRadius: 6 }}>
          <View style={{ height: 6, borderRadius: 6, backgroundColor: i % 2 ? ink.warning : ink.accent, width: `${100 * values[i]! / scale}%` }} />
        </View>
        {details && <Text style={s.hint}>{`${format(row.fixed)} + ${format(levels[index]!)} × ${format(row.each)} ${unit}`}</Text>}
      </View>)}
    </View>
    <Action selected={details} label={w("查看来源与算式", "Source and calculations")} onPress={() => expand(!details)} />
    {details && <Text selectable style={s.hint}>{source}</Text>}
  </View>;
}
