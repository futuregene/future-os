import AsyncStorage from "@react-native-async-storage/async-storage";
import { councilTour, councilTourKey } from "@future-os/remote-protocol";
import { createRef, useEffect, useLayoutEffect, useReducer, useRef, useState, type ComponentRef } from "react";
import { AccessibilityInfo, BackHandler, Keyboard, Platform, ScrollView, StyleSheet, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import Svg, { Path } from "react-native-svg";
import { Action, useInk, useStyles, useWords } from "./ui";
import { StatusBadge } from "./StatusCard";

// Installation preference only. It must never be part of the account journal.
export function useTips(key: string) {
  const [requested, show] = useState<boolean | "replay">();
  useEffect(() => {
    let current = true;
    void AsyncStorage.getItem(key).then(value => {
      if (current) show(value === null);
    }, () => { if (current) show(false); });
    return () => { current = false; };
  }, [key]);
  function close() {
    show(false);
    // Failure here should not prevent someone from reading their briefs.
    void AsyncStorage.setItem(key, "1").catch(() => {});
  }
  return { requested, replay: () => show("replay"), close };
}

export function useGuide(ready: boolean, deferAutomatic: boolean) {
  const { requested, replay, close } = useTips(councilTourKey);
  const visible = requested && ready && (!deferAutomatic || requested === "replay");
  const [anchors] = useState(() => ({
    start: createRef<ComponentRef<typeof View>>(), compose: createRef<ComponentRef<typeof View>>(), brief: createRef<ComponentRef<typeof View>>(),
    project: createRef<ComponentRef<typeof View>>(), watch: createRef<ComponentRef<typeof View>>(), more: createRef<ComponentRef<typeof View>>(),
  }));
  const [revision, measure] = useReducer((n: number) => n + 1, 0);
  return { visible, unfold: requested === false, replay, close, anchors, revision, measure: visible ? measure : undefined };
}

type GuideState = ReturnType<typeof useGuide>;
type Anchor = keyof GuideState["anchors"];
type Box = { key: Anchor; width: number; height: number; left: number; top: number; right: number; bottom: number };

// Measure both native views in the same coordinate space. The workspace may be
// inset within the window, and layout can change while a measurement is in flight.
function useSpotlight({ anchors, revision }: GuideState, key: Anchor) {
  const layer = useRef<ComponentRef<typeof View>>(null);
  const [box, setBox] = useState<Box>();
  useLayoutEffect(() => {
    let current = true;
    const target = anchors[key].current!;
    layer.current!.measureInWindow((x, y, width, height) => {
      target.measureInWindow((tx, ty, w, h) => {
        if (!current || !width || !height || !w || !h) return;
        setBox({ key, width, height, left: Math.max(0, tx - x - 4), top: Math.max(0, ty - y - 4),
          right: Math.min(width, tx - x + w + 4), bottom: Math.min(height, ty - y + h + 4) });
      });
    });
    return () => { current = false; };
  }, [anchors, key, revision]);
  return { layer, box: box?.key === key ? box : undefined };
}

function Spotlight({ box }: { box: Box }) {
  const ink = useInk();
  const { width, height, left, top, right, bottom } = box;
  const r = Math.min(15, (right - left) / 2, (bottom - top) / 2);
  // An even-odd path leaves the actual control completely clear, including on
  // Android where a large CSS box-shadow is not a portable cutout.
  const hole = `M${left + r} ${top} H${right - r} Q${right} ${top} ${right} ${top + r}
    V${bottom - r} Q${right} ${bottom} ${right - r} ${bottom} H${left + r}
    Q${left} ${bottom} ${left} ${bottom - r} V${top + r} Q${left} ${top} ${left + r} ${top} Z`;
  return <View pointerEvents="none" style={StyleSheet.absoluteFill} accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
    <Svg width={width} height={height}>
      <Path d={`M0 0 H${width} V${height} H0 Z ${hole}`} fill="#0A1718" fillOpacity={0.42} fillRule="evenodd" />
    </Svg>
    <View testID="tour-spotlight" style={{ position: "absolute", left, top, width: right - left, height: bottom - top,
      borderRadius: r, borderColor: ink.accent, borderWidth: 2 }} />
  </View>;
}

export function Guide({ guide }: { guide: GuideState }) {
  const w = useWords(); const s = useStyles(); const ink = useInk();
  const insets = useSafeAreaInsets();
  const zh = w("zh", "en") === "zh";
  const steps = councilTour(zh, true);
  const [index, setIndex] = useState(0);
  const step = steps[index]!;
  const last = index === steps.length - 1;
  const { close } = guide;
  const { layer, box } = useSpotlight(guide, step.key);
  const progress = `${index + 1} / ${steps.length}`;
  useEffect(() => { Keyboard.dismiss(); }, []);
  useEffect(() => {
    if (Platform.OS === "ios") AccessibilityInfo.announceForAccessibility(`${progress}. ${step.title}. ${step.body}`);
  }, [progress, step.title, step.body]);
  useEffect(() => {
    const sub = BackHandler.addEventListener("hardwareBackPress", () => {
      if (index) setIndex(index - 1); else close();
      return true;
    });
    return () => sub.remove();
  }, [close, index]);

  // No transitions, autoplay or animated scrolling. Pin the near edge of the
  // tip; only its copy scrolls when landscape or large text limits the space.
  const skip = <Action testID="tour-skip" label={w("跳过", "Skip")} onPress={close} />;
  function tip(rect: Box) {
    const below = rect.key === "start" || rect.key === "more";
    const width = Math.min(324, rect.width - insets.left - insets.right - 24);
    const center = (rect.left + rect.right) / 2;
    const left = Math.max(insets.left + 12, Math.min(center - width / 2, rect.width - insets.right - 12 - width));
    const edge = below ? rect.bottom + 14 : rect.height - rect.top + 14;
    const maxHeight = rect.height - edge - (below ? insets.bottom : insets.top) - 8;
    const arrow = Math.max(21, Math.min(width - 21, center - left));
    return <View testID="tour-tip" style={{ position: "absolute", left, width, maxHeight, ...(below ? { top: edge } : { bottom: edge }),
      borderRadius: 18, backgroundColor: ink.card, paddingHorizontal: 14, paddingTop: 14, paddingBottom: 9, gap: 8,
      boxShadow: "0 5px 18px rgba(0,0,0,0.16)" }}>
      <View style={{ position: "absolute", left: arrow - 10, borderLeftWidth: 10, borderRightWidth: 10, borderColor: "transparent",
        ...(below ? { top: -9, borderBottomWidth: 10, borderBottomColor: ink.card } : { bottom: -9, borderTopWidth: 10, borderTopColor: ink.card }) }} />
      <ScrollView key={step.key} bounces={false} style={{ flexGrow: 0, flexShrink: 1 }} contentContainerStyle={{ gap: 7 }}>
        <View style={s.row} accessible accessibilityLiveRegion="polite" accessibilityRole="header">
          <Text style={[s.title, s.fill]}>{step.title}</Text>
          <Text style={s.hint}>{progress}</Text>
        </View>
        {step.key === "brief" && <View style={s.wrap}><StatusBadge status="decision" /><StatusBadge status="invitation" /></View>}
        <Text style={[s.hint, { fontSize: s.actionText.fontSize, lineHeight: s.text.lineHeight }]}>{step.body}</Text>
      </ScrollView>
      <View style={s.row}>
        {skip}<View style={s.fill} />
        {index > 0 && <Action testID="tour-back" label={w("上一步", "Back")} onPress={() => setIndex(index - 1)} />}
        <Action testID="tour-next" primary label={last ? w("完成", "Done") : w("下一步", "Next")} onPress={last ? close : () => setIndex(index + 1)} />
      </View>
    </View>;
  }
  return <View ref={layer} testID="council-tour" onLayout={guide.measure} style={StyleSheet.absoluteFill} accessibilityViewIsModal onAccessibilityEscape={close}>
    {box ? <><Spotlight box={box} />{tip(box)}</> : <View style={{ alignSelf: "flex-end", marginTop: insets.top }}>{skip}</View>}
  </View>;
}
