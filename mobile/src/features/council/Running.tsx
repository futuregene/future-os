import { useEffect, useState, type ReactNode } from "react";
import { AccessibilityInfo, Animated, AppState, Easing, Platform, Pressable, StyleSheet, Text, useWindowDimensions, View } from "react-native";
import type { CouncilSnapshot } from "@future-os/remote-protocol";
import { Action, labels, useInk, useStyles, useWords } from "./ui";

interface Source {
  reader: string; name: string; data: CouncilSnapshot; open(id: string): void;
}
interface Props {
  sources: Source[]; covered: boolean; partial: boolean; refresh?(): Promise<void>; details?(): ReactNode;
}
const capacity = 4;

// One native rotation, with an equal counter-rotation so labels stay upright.
// Neither the React tree nor a per-task timer participates in animation frames.
function useOrbit(moving: boolean) {
  const [turn] = useState(() => new Animated.Value(0));
  useEffect(() => {
    if (!moving) return;
    let current = true;
    const loop = Animated.loop(Animated.timing(turn, {
      toValue: 1, duration: 84_000, easing: Easing.linear, isInteraction: false, useNativeDriver: Platform.OS !== "web",
    }));
    const motion = (reduced: boolean) => { if (reduced) loop.stop(); else { loop.reset(); loop.start(); } };
    const change = AccessibilityInfo.addEventListener("reduceMotionChanged", reduced => { current = false; motion(reduced); });
    void AccessibilityInfo.isReduceMotionEnabled().then(reduced => { if (current) motion(reduced); }, () => { /* Stay still if the preference is unknown. */ });
    return () => { current = false; change.remove(); loop.stop(); };
  }, [moving, turn]);
  return turn;
}

// Android's notification shade and a background browser window can take
// focus without changing AppState. Neither should keep an orbit alive.
function useForeground() {
  const [active, setActive] = useState(AppState.currentState === "active");
  const [focused, setFocused] = useState(Platform.OS !== "web" || document.hasFocus());
  useEffect(() => {
    const state = AppState.addEventListener("change", value => setActive(value === "active"));
    return () => state.remove();
  }, []);
  useEffect(() => {
    const gain = () => setFocused(true);
    const lose = () => setFocused(false);
    if (Platform.OS === "android") {
      const focus = AppState.addEventListener("focus", gain);
      const blur = AppState.addEventListener("blur", lose);
      return () => { focus.remove(); blur.remove(); };
    }
    if (Platform.OS === "web") {
      window.addEventListener("focus", gain);
      window.addEventListener("blur", lose);
      return () => { window.removeEventListener("focus", gain); window.removeEventListener("blur", lose); };
    }
  }, []);
  return active && focused;
}

export function Running({ sources, covered, partial, refresh, details }: Props) {
  const w = useWords(); const ink = useInk(); const s = useStyles(); const l = labels(w);
  const [expanded, expand] = useState(false);
  const [focused, focus] = useState(false);
  const [paused, pause] = useState(false);
  const visible = useForeground() && !covered && !expanded;
  // Fleet already refreshes its own readers. Never start a second fleet poll,
  // overlap a pending request or keep polling behind another screen.
  useEffect(() => {
    if (!visible || !refresh) return;
    const timer = setInterval(() => void refresh(), 30_000);
    return () => clearInterval(timer);
  }, [visible, refresh]);

  const planets: { key: string; title: string; host: string; open(): void }[] = [];
  const attention: string[] = [];
  let count = 0;
  const available = sources.filter(source => source.data.agentAvailable);
  for (const source of available) {
    const seen = new Set<string>();
    const verified = source.data.runningSessionIds && new Set(source.data.runningSessionIds);
    for (const session of source.data.sessions) {
      if (session.status === "approval" || session.status === "failed" || session.status === "unknown" || (session.status === "waiting" && !session.question)) {
        if (!attention.includes(l[session.status])) attention.push(l[session.status]);
      }
      const running = verified ? verified.has(session.id) : session.status === "running";
      if (!running || !session.id.trim() || seen.has(session.id)) continue;
      seen.add(session.id);
      count++;
      if (planets.length < capacity) planets.push({ key: JSON.stringify([source.reader, session.id]), host: source.name,
        title: session.title || session.id, open: () => source.open(session.id) });
    }
    if (source.data.receipts.some(r => r.status === "unknown" || r.status === "rejected")
      && !attention.includes(w("请核对发送记录", "Check receipts"))) attention.push(w("请核对发送记录", "Check receipts"));
  }
  const turn = useOrbit(visible && !focused && !paused && !!count);
  const rotate = (end: string) => turn.interpolate({ inputRange: [0, 1], outputRange: ["0deg", end] });
  const { width, height } = useWindowDimensions();
  const size = Math.min(width - 28, 432, Math.max(288, height * 0.55));
  const radius = size * 0.335;
  const label = w("运行中", "Running");
  const incomplete = partial || available.some(source => source.data.runningIncomplete) || attention.includes(l.unknown);
  const unavailable = !available.length || (!count && available.some(source => source.data.runningIncomplete || source.data.readIncomplete));
  const value = unavailable ? w("暂时无法核对", "Unavailable") : incomplete ? w(`已载入 ${count}`, `Loaded: ${count}`) : String(count);
  return <>
    {!expanded && <View testID="council-orbit" style={[styles.sky, { width: size, height: size }]}>
      <View style={[styles.ring, { borderColor: ink.line, width: radius * 2, height: radius * 2 }]} />
      <View style={[styles.ring, { borderColor: ink.line, width: radius * 1.42, height: radius * 1.42, borderStyle: "dashed" }]} />
      <View accessible accessibilityRole="header" accessibilityLiveRegion="polite" accessibilityLabel={label} accessibilityValue={{ text: value }}
        testID="council-running-count" style={[styles.core, { backgroundColor: ink.wash, borderColor: ink.line }]}>
        <Text maxFontSizeMultiplier={1.15} style={[s.hero, { fontSize: 26 }]}>{unavailable ? "—" : count}</Text>
        <Text maxFontSizeMultiplier={1.15} style={s.hint}>{label}</Text>
      </View>
      <Animated.View pointerEvents="box-none" style={[StyleSheet.absoluteFill, { transform: [{ rotate: rotate("360deg") }] }]}>
        {planets.map(({ host, title, open, key }, i) => {
          const angle = 2 * Math.PI * i / planets.length - 1.06;
          return <Animated.View key={key} style={{ position: "absolute", width: size * 0.31, left: size * 0.345 + radius * Math.cos(angle),
            top: size / 2 - 46 + radius * Math.sin(angle), transform: [{ rotate: rotate("-360deg") }] }}>
            <Pressable accessibilityRole="button" accessibilityLabel={`${host} · ${title}`} onPress={open} onFocus={() => focus(true)} onBlur={() => focus(false)} style={styles.satellite}>
              <View style={[styles.halo, { backgroundColor: ink.wash }]}><View style={[styles.planet, { backgroundColor: ink.card, borderColor: ink.line }]}>
                <View style={[styles.seed, { backgroundColor: i % 2 ? ink.muted : ink.accent }]} />
              </View></View>
              <View style={[styles.caption, { backgroundColor: ink.card }]}>
                <Text numberOfLines={2} maxFontSizeMultiplier={1.1} style={[s.accent, styles.name]}>{title}</Text>
                <Text numberOfLines={1} maxFontSizeMultiplier={1.1} style={[s.hint, styles.device]}>{host}</Text>
              </View>
            </Pressable>
          </Animated.View>;
        })}
      </Animated.View>
    </View>}
    {unavailable ? <Text style={s.warn}>{w("暂时无法核对运行状态", "Running status unavailable")}</Text>
      : incomplete ? <Text style={[s.warn, styles.center]}>{w("仅统计已核对的会话", "Only confirmed conversations are counted")}</Text>
      : !count && <Text style={[s.hint, styles.center]}>{w("当前没有运行中的工作", "Nothing is running right now")}</Text>}
    {!!attention.length && <View testID="council-running-attention" style={[s.wrap, styles.attention]}>
      {attention.map(item => <Text key={item} style={[s.warn, styles.alert, { borderColor: ink.line }]}>{item}</Text>)}
    </View>}
    {!expanded && count > capacity && <Text style={[s.hint, styles.center]}>{w(`另有 ${count - capacity} 件，展开详情查看`, `${count - capacity} more in details`)}</Text>}
    {details && <View style={[s.wrap, { justifyContent: "center" }]}>
      <Action testID="council-running-details" label={expanded ? w("返回运行中", "Back to running") : w("详情与发送记录", "Details and receipts")} onPress={() => expand(!expanded)} />
      {!expanded && !!count && <Action compact label={paused ? w("继续动画", "Resume motion") : w("暂停动画", "Pause motion")} onPress={() => pause(!paused)} />}
    </View>}
    {expanded && details?.()}
  </>;
}

const styles = StyleSheet.create({
  sky: { alignSelf: "center", justifyContent: "center", alignItems: "center", marginVertical: 12 },
  ring: { position: "absolute", borderRadius: 999, borderWidth: 1 },
  core: { width: 82, height: 82, borderRadius: 41, borderWidth: 1, justifyContent: "center", alignItems: "center" },
  satellite: { height: 92, justifyContent: "center", alignItems: "center", gap: 3 },
  halo: { width: 44, height: 44, borderRadius: 22, alignItems: "center", justifyContent: "center" },
  planet: { width: 36, height: 36, borderRadius: 18, borderWidth: 1, alignItems: "center", justifyContent: "center" },
  seed: { width: 13, height: 13, borderRadius: 7 },
  caption: { maxWidth: "100%", borderRadius: 7, paddingHorizontal: 5, paddingVertical: 2 },
  name: { fontSize: 13, lineHeight: 16, textAlign: "center" },
  device: { fontSize: 11, lineHeight: 14, textAlign: "center" },
  center: { textAlign: "center" },
  attention: { justifyContent: "center", paddingHorizontal: 8 },
  alert: { borderWidth: 1, borderColor: "transparent", borderRadius: 6, paddingHorizontal: 7, paddingVertical: 3 },
});
