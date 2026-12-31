import { createContext, useCallback, useEffect, useLayoutEffect, useRef, useState, type ComponentRef, type PropsWithChildren, type ReactNode, type Ref } from "react";
import { Keyboard, Pressable, ScrollView, StyleSheet, Text, TextInput, useWindowDimensions, View, type TextInputProps } from "react-native";
import { useTranslation } from "react-i18next";
import { ChevronDown } from "lucide-react-native";
import { createThemedStyles, useTheme } from "../../theme/ThemeContext";
import type { Theme } from "../../theme/theme";
import { SelectionSheet, type SelectionSheetOption } from "../../components/SelectionSheet";
import { AppAlert } from "../../components/appAlerts";
import { CouncilHeadingMark, CouncilIcon } from "./CouncilIcon";

export type Words = (zh: string, en: string) => string;
export function useWords(): Words {
  const { i18n } = useTranslation();
  return i18n?.language?.startsWith("zh") ? (zh => zh) : ((_, en) => en);
}

// Use the app palette so system and design themes stay consistent across
// FutureOS. Accent expresses interaction; semantic colors remain for state.
function palette(theme: Theme) {
  const c = theme.colors;
  return { page: c.canvas, card: c.surface, ink: c.ink, muted: c.inkSoft, accent: c.accent,
    line: c.line, wash: c.accentSoft, warning: c.warning };
}
export const useInk = () => palette(useTheme());
// The combined view uses the app list's surface. Cards only draw an outline.
export function useFleetOutline() {
  return { backgroundColor: "transparent", borderColor: useTheme().colors.line };
}
export const useStyles = createThemedStyles(theme => {
  const c = palette(theme);
  return StyleSheet.create({
    screen: { flex: 1, backgroundColor: c.page },
    fleetScreen: { flex: 1, backgroundColor: theme.colors.surface },
    overlay: { ...StyleSheet.absoluteFill, backgroundColor: c.page },
    inset: { backgroundColor: c.wash, borderRadius: 12, paddingHorizontal: 11, paddingVertical: 8, gap: 5 },
    rule: { height: StyleSheet.hairlineWidth, backgroundColor: c.line },
    accent: { fontWeight: "600", color: c.accent, fontSize: theme.font(14), flexShrink: 1 },
    control: { minHeight: 48, minWidth: 48, justifyContent: "center", gap: 5, maxWidth: "100%" },
    fill: { flex: 1, minWidth: 0 },
    row: { flexDirection: "row", alignItems: "center", gap: 8 },
    wrap: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: 6 },
    group: { gap: 9 },
    panel: { minHeight: 48, paddingHorizontal: 12, paddingVertical: 10, borderWidth: 1, borderColor: c.line, backgroundColor: c.card, borderRadius: 12, gap: 5 },
    tabText: { fontSize: theme.font(12), color: c.muted, fontWeight: "500", textAlign: "center" },
    tabActive: { color: c.accent, fontWeight: "700" },
    subhead: { fontSize: theme.font(14), fontWeight: "600", color: c.muted, marginTop: 4 },
    summary: { fontSize: theme.font(14), lineHeight: theme.leading(21), color: c.muted, flexShrink: 1 },
    head: { flexDirection: "row", alignItems: "center", backgroundColor: c.card, paddingHorizontal: 6, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: c.line, minHeight: 48 },
    foot: { borderTopWidth: StyleSheet.hairlineWidth, borderColor: c.line, paddingVertical: 2, paddingHorizontal: 10, gap: 2, backgroundColor: c.card },
    device: { minHeight: 48, minWidth: 48, marginLeft: 8, justifyContent: "flex-end", gap: 4 },
    deviceName: { color: c.ink, fontWeight: "600", fontSize: theme.font(14), flexShrink: 1 },
    brand: { fontSize: theme.font(17), fontWeight: "700", color: c.ink, flexShrink: 1 },
    hero: { fontSize: theme.font(21), fontWeight: "700", color: c.ink },
    title: { color: c.ink, fontSize: theme.font(17), fontWeight: "700", flexShrink: 1 },
    text: { color: c.ink, fontSize: theme.font(16), lineHeight: theme.leading(24), flexShrink: 1 },
    hint: { color: c.muted, fontSize: theme.font(13), lineHeight: theme.leading(18), flexShrink: 1 },
    warn: { color: c.warning, fontSize: theme.font(14), fontWeight: "600", flexShrink: 1 },
    note: { backgroundColor: c.wash, paddingHorizontal: 12, paddingVertical: 8, gap: 4 },
    action: { minHeight: 48, minWidth: 48, maxWidth: "100%", paddingHorizontal: 10, paddingVertical: 6, flexDirection: "row", alignItems: "center", justifyContent: "center", gap: 5, borderRadius: 10, flexShrink: 1 },
    actionText: { fontWeight: "600", color: c.accent, fontSize: theme.font(15), flexShrink: 1 },
    picked: { backgroundColor: c.wash, borderWidth: 1, borderColor: c.accent },
    primary: { backgroundColor: c.accent, paddingHorizontal: 15 },
    onPrimary: { color: c.page },
    disabled: { opacity: 0.48 },
    field: { paddingHorizontal: 12, paddingVertical: 10, color: c.ink, backgroundColor: c.card, borderRadius: 13, borderWidth: 1, borderColor: c.line, minHeight: 48, fontSize: theme.font(16) },
    inputBar: { flexDirection: "row", alignItems: "center", padding: 1, borderRadius: 20, borderWidth: 1, borderColor: c.line, backgroundColor: c.card },
    flat: { borderWidth: 0, paddingHorizontal: 4, flex: 1 },
    tiles: { flexDirection: "row", flexWrap: "wrap", justifyContent: "space-between", gap: 10 },
    tile: { width: "48%" },
    boardTile: { width: "48%", flexGrow: 1 }, // A lone card fills the last row.
    touch: { minHeight: 48, minWidth: 48, justifyContent: "center", alignItems: "center" },
    pressed: { opacity: 0.65 },
  });
});

// Do not reserve a second navigation bar above a small on-screen keyboard.
export function useKeyboardVisible() {
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    const show = Keyboard.addListener("keyboardDidShow", () => setVisible(true));
    const hide = Keyboard.addListener("keyboardDidHide", () => setVisible(false));
    return () => { show.remove(); hide.remove(); };
  }, []);
  return visible;
}

// The enclosing content owns the scroll offset. A note editor may need to
// reveal its original location after a list jump or a keyboard resize.
export const RevealEditor = createContext<((editor: ComponentRef<typeof View>) => void) | undefined>(undefined);

export function Content({ children, covered, testID, onViewport, end, revealEditors }: PropsWithChildren<{
  covered?: boolean; testID?: string; onViewport?(top: number, height: number): void; revealEditors?: boolean;
  end?: { key: string; load(): void };
}>) {
  const { width } = useWindowDimensions();
  const scroll = useRef<ComponentRef<typeof ScrollView>>(null);
  const offset = useRef(0);
  const paused = useRef(false);
  const viewport = useRef(0);
  const reveal = useCallback((editor: ComponentRef<typeof View>) => {
    const parent = scroll.current;
    if (!parent || !editor.measureInWindow) return;
    parent.measureInWindow((_x, y, _w, height) => {
      editor.measureInWindow((_left, top, _width, h) => {
        if (paused.current || scroll.current !== parent || !h || !height) return;
        const delta = top < y + 8 ? top - y - 8 : Math.max(0, top + h - (y + height) + 8);
        if (delta) parent.scrollTo({ y: Math.max(0, offset.current + delta), animated: false });
      });
    });
  }, []);
  const bottom = useRef<{ key: string; y: number } | undefined>(undefined);
  function checkEnd(y = bottom.current?.key === end?.key ? bottom.current?.y : undefined) {
    if (end && !paused.current && viewport.current > 0 && y !== undefined && y <= offset.current + viewport.current + 200) end.load();
  }
  // Keep the actual native view in place. Chat keyboard/layout events must
  // not overwrite the last reading position while this page is covered.
  useLayoutEffect(() => {
    if (paused.current && !covered) scroll.current?.scrollTo({ y: offset.current, animated: false });
    paused.current = !!covered;
  }, [covered]);
  return <ScrollView ref={scroll} testID={testID} scrollEventThrottle={16}
    onLayout={(onViewport || end) && (e => {
      viewport.current = e.nativeEvent.layout.height;
      onViewport?.(offset.current, viewport.current);
      checkEnd();
    })}
    onScroll={covered === undefined && !onViewport && !end && !revealEditors ? undefined : e => {
      if (paused.current) return;
      const { contentOffset, layoutMeasurement } = e.nativeEvent;
      offset.current = Math.max(0, contentOffset.y);
      onViewport?.(contentOffset.y, layoutMeasurement.height);
      if (end) {
        viewport.current = layoutMeasurement.height;
        checkEnd(e.nativeEvent.contentSize.height);
      }
    }}
    keyboardShouldPersistTaps="handled" keyboardDismissMode="on-drag" contentContainerStyle={{ paddingHorizontal: width < 360 ? 10 : 12, paddingVertical: 8, gap: 9, width: "100%", maxWidth: 840, alignSelf: "center" }}>
    {revealEditors ? <RevealEditor.Provider value={reveal}>{children}</RevealEditor.Provider> : children}
    {end && !covered && <View key={end.key} onLayout={e => {
      bottom.current = { key: end.key, y: e.nativeEvent.layout.y };
      checkEnd();
    }} />}
  </ScrollView>;
}
export function Disclosure({ label, children, summary, initiallyOpen = false }: PropsWithChildren<{ label: string; summary?: ReactNode; initiallyOpen?: boolean }>) {
  const [open, setOpen] = useState(initiallyOpen);
  const s = useStyles(); const ink = useInk();
  return <View style={open && s.group}>
    <Pressable accessibilityRole="button" accessibilityLabel={label} accessibilityState={{ expanded: open }} onPress={() => setOpen(!open)} style={[s.control, s.row]}>
      <Text style={[s.text, s.fill, { fontWeight: "500" }]}>{label}</Text><ChevronDown color={ink.muted} size={16} style={{ transform: [{ rotate: open ? "180deg" : "0deg" }] }} />
    </Pressable>
    {open ? children : summary}
  </View>;
}
// On small displays reserve the header for the actual destination, not the wordmark.
export function useCompactHeader() {
  const { width, fontScale } = useWindowDimensions();
  return width < 380 || fontScale > 1.1;
}
export function Brand({ ref, onLayout, heading }: { ref?: Ref<ComponentRef<typeof View>>; onLayout?: () => void; heading?: "unfold" | "still" }) {
  const s = useStyles(); const w = useWords(); const ink = useInk();
  const compact = useCompactHeader();
  const label = w("军机处", "Council");
  return <View ref={ref} onLayout={onLayout} accessible accessibilityRole="header" accessibilityLabel={label} style={[s.row, { flexShrink: 1 }]}>
    {heading ? <CouncilHeadingMark ink={ink.ink} accent={ink.accent} unfold={heading === "unfold"} /> : <CouncilIcon size={24} color={ink.ink} />}
    {!(heading && compact) && <Text numberOfLines={1} style={s.brand}>{label}</Text>}
  </View>;
}
export function Action({ label, onPress, disabled, primary, selected, icon, danger, testID, compact }: {
  label: string; onPress(): void; disabled?: boolean; primary?: boolean; selected?: boolean; icon?: ReactNode; danger?: boolean; testID?: string; compact?: boolean;
}) {
  const s = useStyles();
  return <Pressable accessibilityRole="button" accessibilityLabel={label} accessibilityState={{ selected, disabled }} testID={testID}
    disabled={disabled} onPress={onPress} style={({ pressed }) => [s.action, compact && { paddingHorizontal: 6, flexShrink: 0 }, selected && s.picked, primary && s.primary, disabled && s.disabled, pressed && s.pressed]}>
    {icon}<Text style={[compact ? s.accent : s.actionText, primary && s.onPrimary, danger && s.warn]}>{label}</Text>
  </Pressable>;
}
export function Field({ label, ...props }: TextInputProps & { label: string }) {
  const s = useStyles(); const c = useInk();
  return <View><Text style={s.hint}>{label}</Text><TextInput accessibilityLabel={label} placeholderTextColor={c.muted}
    style={[s.field, props.multiline && { minHeight: 76, textAlignVertical: "top" }]} {...props} /></View>;
}
export function Card({ children, onPress, label, value, surface }: PropsWithChildren<{
  onPress?(): void; label?: string; value?: string; surface?: { backgroundColor: string; borderColor: string };
}>) {
  const s = useStyles();
  return onPress ? <Pressable accessibilityLabel={label} accessibilityValue={value ? { text: value } : undefined} accessibilityRole="button" onPress={onPress} style={({ pressed }) => [s.panel, surface, pressed && s.pressed]}>{children}</Pressable>
    : <View style={s.panel}>{children}</View>;
}
export function Pick({ title, value, options, onSelect, disabled, onOpenChange, spaced, inline }: {
  title: string; value: string; options: SelectionSheetOption[]; onSelect(value: string): void; disabled?: boolean; onOpenChange?(open: boolean): void; spaced?: boolean; inline?: boolean;
}) {
  const w = useWords(); const s = useStyles(); const c = useInk();
  const [open, setOpen] = useState(false);
  const setVisible = (next: boolean) => { setOpen(next); onOpenChange?.(next); };
  const label = options.find(o => o.value === value)?.label ?? (value || w("请选择", "Choose"));
  return <View style={spaced && s.group}>{!inline && <Text style={s.hint}>{title}</Text>}
    <Pressable accessibilityRole="button" accessibilityLabel={`${title} · ${label}`} disabled={disabled} onPress={() => setVisible(true)} style={[inline ? s.control : s.field, s.row, disabled && s.disabled]}>
      <Text numberOfLines={2} style={[s.text, s.fill]}>{inline ? title : label}</Text><ChevronDown size={16} color={inline ? c.muted : c.accent} />
    </Pressable>
    {open && <SelectionSheet visible title={title} options={options} selectedValue={value} onSelect={onSelect} onClose={() => setVisible(false)}
      closeLabel={w("关闭", "Close")} emptyLabel={w("暂无可用选项", "No available options")} searchPlaceholder={options.length > 7 ? w("搜索", "Search") : undefined} />}
  </View>;
}
export function confirmAction(w: Words, title: string, target: string, onPress: () => void, label = w("确认", "Confirm")) {
  AppAlert.alert(title, target, [{ text: w("取消", "Cancel"), style: "cancel" }, { text: label, onPress }]);
}
export const time = (ms: number) => new Date(ms).toLocaleString();
export const labels = (w: Words) => ({
  delegate: w("委托执行", "Delegate"), decisions: w("关键决策", "Key decisions"), explore: w("一起探索", "Explore together"), lead: w("我主导", "I lead"),
  plan: w("规划", "Plan"), implement: w("执行", "Implement"), review: w("复核", "Review"),
  running: w("进行中", "Running"), approval: w("需要授权", "Needs permission"), waiting: w("等待回复", "Waiting"), completed: w("运行结束", "Run ended"), idle: w("空闲", "Idle"),
  saved: w("已保存", "Saved"), pending: w("待送达", "Pending"), accepted: w("已送达", "Received"), rejected: w("未接收", "Rejected"), unknown: w("待核对", "Unconfirmed"),
  delivered: w("已交付", "Delivered"), verified: w("已验收", "Verified"), rework: w("需返工", "Rework"), failed: w("失败", "Failed"),
  work: w("工作", "Work"), result: w("成果", "Result"), feedback: w("反馈", "Feedback"), idea: w("想法", "Idea"),
});
