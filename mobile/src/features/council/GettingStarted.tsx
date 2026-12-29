import { councilExamples, type CouncilQuestion } from "@future-os/remote-protocol";
import { ChevronDown } from "lucide-react-native";
import { useState } from "react";
import { Pressable, Text, View } from "react-native";
import { Estimate } from "./Estimate";
import { Action, useInk, useStyles, useWords } from "./ui";

// These cards deliberately have no controller, draft slot or route into a real brief.
function Example({ question, index }: { question: CouncilQuestion; index: number }) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const [choice, choose] = useState<string>();
  const [open, toggle] = useState(false);
  const label = `${w("示例", "Example")} ${index + 1}`;
  const option = question.options.find(o => o.id === choice);
  return <View style={[s.panel, { paddingVertical: 8 }]}>
    <Pressable testID={`council-example-${index}`} accessibilityRole="button" accessibilityState={{ expanded: open }}
      accessibilityLabel={`${label} · ${question.title}`} onPress={() => toggle(!open)} style={[s.row, s.control]}>
      <Text style={s.accent}>{label}</Text>
      <Text style={[s.title, s.fill]}>{question.title}</Text>
      <ChevronDown color={ink.accent} size={18} style={{ transform: [{ rotate: open ? "180deg" : "0deg" }] }} />
    </Pressable>
    {open && <>
      <Text style={s.hint}>{question.context}</Text>
      {!!question.brief && <Estimate question={question} example />}
      <View style={s.wrap}>
        {question.options.map((o, i) => <Action key={o.id} testID={`council-example-${index}-option-${i}`} label={o.label} selected={choice === o.id} onPress={() => choose(o.id)} />)}
      </View>
      {option && <Text accessibilityLiveRegion="polite" style={s.accent}>{option.note}</Text>}
    </>}
  </View>;
}

export interface ExampleState { examplesHidden: boolean; hideExamples(hidden: boolean): void }
export function Examples({ examplesHidden, hideExamples }: ExampleState) {
  const w = useWords(); const s = useStyles();
  if (examplesHidden) return <Action label={w("显示示例待办", "Show examples")} onPress={() => hideExamples(false)} />;
  return <View testID="council-examples" style={s.group}>
    <View style={s.row}>
      <Text style={[s.hint, s.fill]}>{w("试选一下，不会发送，也不计入待办。", "Try a choice. Nothing is sent or added to your tasks.")}</Text>
      <Action label={w("隐藏示例", "Hide examples")} onPress={() => hideExamples(true)} />
    </View>
    {councilExamples(w("zh", "en") === "zh").map((question, index) => <Example key={question.id} question={question} index={index} />)}
  </View>;
}
