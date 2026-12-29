import { councilEstimate, type CouncilQuestion } from "@future-os/remote-protocol";
import { useState } from "react";
import { Text, View } from "react-native";
import { Action, Disclosure, useInk, useStyles, useWords } from "./ui";

export function Estimate({ question, example }: { question: CouncilQuestion; example?: boolean }) {
  const [index, choose] = useState(0);
  const s = useStyles(); const ink = useInk(); const w = useWords();
  const brief = councilEstimate(question);
  if (!brief || index >= brief.levels.length) return null;
  const { quantity, levels, unit, series, source } = brief;
  const values = series.map(row => row.totals[index]!);
  const scale = Math.max(1, ...values);
  const lowest = Math.min(...values);
  const leaders = question.options.filter((_, i) => values[i] === lowest);
  const minimum = leaders.length > 1 ? w("并列最低", "Tied for lowest") : w("预估最低", "Lowest estimate");
  const format = new Intl.NumberFormat(w("zh-CN", "en-US")).format;
  const amount = (n: number) => `${format(n)} ${unit}`;
  const saving = amount([...values].sort((a, b) => a - b)[1]! - lowest);
  const comparison = leaders.length > 1 ? amount(lowest) : w(`比次低方案少 ${saving}`, `${saving} less than the next option`);
  return <View style={[s.note, { borderRadius: 14, paddingHorizontal: 10 }]}>
    <View style={s.wrap}>
      <Text style={s.accent}>{w("算一算", "Compare estimates")} · {quantity}</Text>
      {levels.map((n, i) => <Action compact key={n} selected={index === i} label={format(n)} onPress={() => choose(i)} />)}
    </View>
    {!example && <Text style={s.hint}>{w("试算不会替你选择。要采用这个数量，请写在补充里。", "Estimates don’t select an option. To use a quantity, add it to your note.")}</Text>}
    <View style={{ gap: 9 }}>
      <Text accessibilityLiveRegion="polite" style={s.accent}>{`${quantity} ${format(levels[index]!)} · ${minimum}: ${leaders.map(option => option.label).join(" / ")} · ${comparison}`}</Text>
      {series.map((row, i) => <View key={row.id} style={{ gap: 5 }}>
        <View style={[s.wrap, { justifyContent: "space-between" }]}>
          <Text style={s.text}>{question.options[i]!.label}</Text>
          {values[i] !== lowest && <Text style={s.hint}>{w(`比最低多 ${amount(values[i]! - lowest)}`, `${amount(values[i]! - lowest)} above lowest`)}</Text>}
          <Text style={[s.title, { fontVariant: ["tabular-nums"] }]}>{amount(values[i]!)}</Text>
        </View>
        <View style={{ backgroundColor: ink.line, borderRadius: 6 }}>
          <View style={{ height: 6, borderRadius: 6, backgroundColor: i % 2 ? ink.warning : ink.accent, width: `${100 * values[i]! / scale}%` }} />
        </View>
      </View>)}
    </View>
    <Text selectable style={s.hint}>{w("来源由作者提供，未经独立核实", "Source provided by the author, not independently verified")} · {source}</Text>
    <Disclosure label={w("查看来源与算式", "Source and calculations")}>
      {series.map((row, i) => <Text key={row.id} style={s.hint}>{question.options[i]!.label} · {`${format(row.fixed)} + ${format(levels[index]!)} × ${format(row.each)} ${unit}`}</Text>)}
      <Text style={s.hint}>{w("仅供比较。调整数量不会下单。", "For comparison only. Changing the quantity doesn’t place an order.")}</Text>
    </Disclosure>
  </View>;
}
