import { councilMark } from "@future-os/remote-protocol";
import { useEffect, useState } from "react";
import { AccessibilityInfo, Animated, Easing, Platform, StyleSheet, View } from "react-native";
import Svg, { Path } from "react-native-svg";

function pages(color: string) {
  return <Path d={councilMark.pages} fill="none" stroke={color} strokeWidth={councilMark.stroke} strokeLinecap="round" strokeLinejoin="round" />;
}

function cover(color: string) {
  return <Path d={councilMark.cover} fill={color} fillRule="evenodd" />;
}

export function CouncilIcon({ size, color }: { size: number; color: string }) {
  return <Svg width={size} height={size} viewBox="0 0 24 24" aria-hidden>
    {pages(color)}{cover(color)}
  </Svg>;
}

// Keep the layout box fixed while the pages open around the cover's spine.
// The list and settings use the static mark and never start an animation.
export function CouncilHeadingMark({ ink, accent, unfold }: { ink: string; accent: string; unfold: boolean }) {
  // Completing or replaying the guide must not animate its anchor.
  const [animateOnEntry] = useState(unfold);
  const [progress] = useState(() => new Animated.Value(1));
  useEffect(() => {
    if (!animateOnEntry) return;
    let mounted = true;
    void AccessibilityInfo.isReduceMotionEnabled().then(reduced => {
      if (!mounted || reduced) return;
      progress.setValue(0);
      Animated.timing(progress, {
        toValue: 1, duration: 320, easing: Easing.out(Easing.quad),
        useNativeDriver: Platform.OS !== "web", isInteraction: false,
      }).start();
    }, () => { /* Keep the open icon when the preference is unavailable. */ });
    return () => { mounted = false; progress.stopAnimation(); };
  }, [animateOnEntry, progress]);
  const translateX = progress.interpolate({ inputRange: [0, 1], outputRange: [-2.8, 0] });
  const scaleX = progress.interpolate({ inputRange: [0, 1], outputRange: [0.6, 1] });
  return <View testID="council-heading-mark" style={styles.box}>
    <Animated.View style={{ transform: [{ translateX }] }}>
      <Animated.View style={[styles.pages, { transform: [{ scaleX }] }]}>
        <Svg width={28} height={28} viewBox="0 0 24 24" aria-hidden>{pages(ink)}</Svg>
      </Animated.View>
      <Svg width={28} height={28} viewBox="0 0 24 24" aria-hidden>{cover(accent)}</Svg>
    </Animated.View>
  </View>;
}

const styles = StyleSheet.create({
  box: { width: 28, height: 28 },
  pages: { ...StyleSheet.absoluteFill, transformOrigin: "62.5% 50%" },
});
