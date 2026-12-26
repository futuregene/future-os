import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTour, councilTourKey } from "@future-os/remote-protocol";
import { useEffect, useState } from "react";
import { AccessibilityInfo, Animated, BackHandler, Platform, Text, View } from "react-native";
import { Activity, Folder, Mountain, PackageOpen, ScrollText } from "lucide-react-native";
import { Action, Brand, Content, useInk, useStyles, useWords } from "./ui";

// Installation preference only. It must never be part of the account journal.
export function useGuide() {
  const [visible, show] = useState<boolean>();
  useEffect(() => {
    let current = true;
    void AsyncStorage.getItem(councilTourKey).then(value => {
      if (current) show(value === null);
    }, () => { if (current) show(false); });
    return () => { current = false; };
  }, []);
  function close() {
    show(false);
    // Failure here should not prevent someone from reading their briefs.
    void AsyncStorage.setItem(councilTourKey, "1").catch(() => {});
  }
  return { visible, replay: () => show(true), close };
}

type Step = ReturnType<typeof councilTour>[number];
const icons = { start: Mountain, brief: ScrollText, project: Folder, watch: Activity, result: PackageOpen };

function Illustration({ step, motion }: { step: Step; motion: boolean }) {
  const s = useStyles(); const ink = useInk(); const Icon = icons[step.key];
  const [progress] = useState(() => new Animated.Value(1));
  useEffect(() => {
    if (!motion) { progress.setValue(1); return; }
    progress.setValue(0);
    const animation = Animated.timing(progress, { toValue: 1, duration: 650, useNativeDriver: Platform.OS !== "web" });
    animation.start();
    return () => animation.stop();
  }, [motion, progress]);
  const slide = (from: number, to: number) => progress.interpolate({ inputRange: [0, 1], outputRange: [from, to] });
  return <View style={[s.note, { borderRadius: 22, paddingVertical: 22, alignItems: "center", gap: 16 }]}>
    <View accessibilityElementsHidden importantForAccessibility="no-hide-descendants" style={{ width: 160, height: 88, alignItems: "center", justifyContent: "center" }}>
      {[-1, 1].map(side => <Animated.View key={side} style={{ position: "absolute", backgroundColor: ink.page, borderRadius: 10, width: 54, height: 70,
        transform: [{ translateX: slide(side * (step.key === "project" ? 54 : 6), side * (step.key === "brief" ? 47 : 20)) }, { rotate: `${side * 12}deg` }] }} />)}
      <Animated.View style={[s.panel, { alignItems: "center", padding: 10, width: 64, transform: [{ translateY: slide(12, 0) }] }]}>
        <Icon size={30} color={ink.accent} />
        {[34, 20].map(width => <Animated.View key={width} style={{ height: 4, width, backgroundColor: width === 34 ? ink.accent : ink.seal, borderRadius: 3, transform: [{ scaleX: progress }] }} />)}
      </Animated.View>
    </View>
    <Text style={[s.title, { textAlign: "center" }]}>{step.example}</Text>
    <Text style={s.hint}>{step.action}</Text>
  </View>;
}

export function Guide({ close }: { close(): void }) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const steps = councilTour(w("zh", "en") === "zh");
  const [index, setIndex] = useState(0);
  const [motion, allow] = useState(false);
  const step = steps[index]!;
  const last = index === steps.length - 1;
  useEffect(() => {
    let waiting = true;
    const change = AccessibilityInfo.addEventListener("reduceMotionChanged", reduced => { waiting = false; allow(!reduced); });
    void AccessibilityInfo.isReduceMotionEnabled().then(reduced => { if (waiting) allow(!reduced); }, () => {});
    return () => { waiting = false; change.remove(); };
  }, []);
  useEffect(() => {
    const sub = BackHandler.addEventListener("hardwareBackPress", () => {
      if (index) setIndex(index - 1); else close();
      return true;
    });
    return () => sub.remove();
  }, [close, index]);
  return <View testID="council-tour" style={s.screen} accessibilityViewIsModal>
    <View style={[s.head, { paddingLeft: 16 }]}><Brand /><View style={s.fill} />
      <Action testID="tour-skip" label={w("跳过", "Skip")} onPress={close} />
    </View>
    <Content key={step.key}>
      <View style={s.row}>
        <Text style={s.hint}>{w("示例", "Example")} · {index + 1} / {steps.length}</Text>
        {steps.map((item, i) => <View key={item.key} style={[s.fill, { height: 4, borderRadius: 4, backgroundColor: i <= index ? ink.accent : ink.line }]} />)}
      </View>
      <Illustration step={step} motion={motion} />
      <Text accessibilityRole="header" accessibilityLiveRegion="polite" style={s.hero}>{step.title}</Text>
      <Text style={s.text}>{step.body}</Text>
      <View style={s.wrap}>
        {index > 0 && <Action testID="tour-back" label={w("上一步", "Back")} onPress={() => setIndex(index - 1)} />}
        <View style={s.fill} />
        <Action testID="tour-next" primary label={last ? w("完成", "Done") : w("下一步", "Next")} onPress={last ? close : () => setIndex(index + 1)} />
      </View>
    </Content>
  </View>;
}
