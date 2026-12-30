import { useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  Modal,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View,
} from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { Search, X } from "lucide-react-native";
import { layout, radius, spacing } from "../theme/tokens";
import { createThemedStyles, useTheme } from "../theme/ThemeContext";

export interface MenuAction {
  label: string;
  icon?: ReactNode;
  destructive?: boolean;
  disabled?: boolean;
  /** Navigate within this sheet without discarding its pending payload. */
  keepOpen?: boolean;
  /** A label for the actions under it, not a choice of its own: the share
   * sheet's workspace tree, where conversations sit under their workspace. */
  heading?: boolean;
  /** Filed under the heading above it, so the tree's levels read as levels. */
  nested?: boolean;
  onPress?(): void;
}

/** Filter field for a long action list. The caller owns the query and does the
 * filtering, so the sheet stays a plain presenter of whatever it is handed. */
export interface MenuSearch {
  value: string;
  label: string;
  placeholder: string;
  onChangeText(value: string): void;
}

/** App-styled action sheet. Release the native modal before navigation or an alert. */
export function ActionMenu({ title, visible, actions, onClose, onBack, search, children }: {
  title: string;
  visible: boolean;
  actions: MenuAction[];
  /** Optional compound row above the standard actions. */
  children?: ReactNode;
  onClose(): void;
  /** Pop an inner step on system back; explicit cancel still closes the sheet. */
  onBack?(): void;
  search?: MenuSearch;
}) {
  const styles = useStyles();
  const { colors } = useTheme();
  const { t } = useTranslation();
  // A Modal is its own native window, so a `SafeAreaView` inside it resolves no
  // insets (see `features/chat/components/previewInsets.ts`); the provider's
  // context is the only source that describes the window this sheet is drawn in.
  const insets = useSafeAreaInsets();
  const [expandedTitle, setExpandedTitle] = useState<string | null>(null);
  if (expandedTitle !== null && (!visible || expandedTitle !== title)) setExpandedTitle(null);
  const titleExpanded = expandedTitle !== null && expandedTitle === title;
  const pending = useRef<(() => void) | null>(null);
  const dismiss = () => {
    setExpandedTitle(null);
    pending.current = null;
    onClose();
  };
  const flush = () => {
    const action = pending.current;
    pending.current = null;
    action?.();
  };
  return (
    <Modal transparent animationType="slide" visible={visible} onRequestClose={onBack ?? dismiss} onDismiss={flush}>
      <View
        style={[styles.overlay, {
          paddingTop: insets.top + layout.gutter,
          paddingBottom: insets.bottom + layout.gutter,
          paddingLeft: insets.left + layout.gutter,
          paddingRight: insets.right + layout.gutter,
        }]}
      >
        <Pressable accessible={false} style={StyleSheet.absoluteFill} onPress={dismiss} />
        <View accessibilityViewIsModal onAccessibilityEscape={onBack ?? dismiss} style={styles.menu}>
          <View style={styles.header}>
            <Pressable
              accessibilityRole="button"
              accessibilityLabel={title}
              accessibilityHint={t(titleExpanded ? "common.hideFullTitle" : "common.showFullTitle")}
              accessibilityState={{ expanded: titleExpanded }}
              onPress={() => setExpandedTitle(titleExpanded ? null : title)}
              style={styles.titleButton}
            >
              <Text accessibilityRole="header" numberOfLines={1} ellipsizeMode="middle" style={styles.title}>{title}</Text>
            </Pressable>
            <Pressable accessibilityRole="button" accessibilityLabel={t("common.close")} onPress={dismiss} style={styles.close}>
              <X color={colors.inkSoft} size={20} />
            </Pressable>
          </View>
          {search && (
            <View style={styles.search}>
              <Search size={16} color={colors.inkMuted} />
              <TextInput
                accessibilityLabel={search.label}
                placeholder={search.placeholder}
                placeholderTextColor={colors.inkMuted}
                value={search.value}
                onChangeText={search.onChangeText}
                returnKeyType="search"
                autoCapitalize="none"
                autoCorrect={false}
                style={styles.searchInput}
              />
              {!!search.value && (
                <Pressable
                  accessibilityRole="button"
                  accessibilityLabel={t("sessions.clearSearch")}
                  onPress={() => search.onChangeText("")}
                  style={styles.searchClear}
                >
                  <X size={16} color={colors.inkMuted} />
                </Pressable>
              )}
            </View>
          )}
          <ScrollView bounces={false} keyboardShouldPersistTaps="handled" contentContainerStyle={styles.options}>
            {titleExpanded && <Text selectable={Platform.OS === "ios"} style={styles.fullTitle}>{title}</Text>}
            {visible && children}
            {actions.map((action, index) => action.heading ? (
              <View key={`${index}:${action.label}`} accessibilityRole="header" style={styles.groupHeading}>
                {action.icon}
                <Text numberOfLines={1} style={styles.headingLabel}>{action.label}</Text>
              </View>
            ) : (
              <Pressable
                key={`${index}:${action.label}`}
                accessibilityRole="button"
                accessibilityLabel={action.label}
                accessibilityState={{ disabled: !!action.disabled }}
                disabled={action.disabled}
                onPress={() => {
                  if (!action.onPress || pending.current) return;
                  if (action.keepOpen) {
                    action.onPress();
                    return;
                  }
                  pending.current = action.onPress;
                  onClose();
                  if (Platform.OS !== "ios") setTimeout(flush, 0);
                }}
                style={({ pressed }) => [
                  styles.option,
                  action.nested && styles.nested,
                  pressed && styles.pressed,
                  action.disabled && styles.disabled,
                ]}
              >
                {action.icon}
                <Text style={[styles.label, action.destructive && styles.danger]}>{action.label}</Text>
              </Pressable>
            ))}
            <Pressable accessibilityRole="button" accessibilityLabel={t("chat.cancel")} onPress={dismiss} style={styles.option}>
              <Text style={styles.cancel}>{t("chat.cancel")}</Text>
            </Pressable>
          </ScrollView>
        </View>
      </View>
    </Modal>
  );
}

const useStyles = createThemedStyles(theme => StyleSheet.create({
  overlay: { flex: 1, justifyContent: "flex-end", backgroundColor: theme.colors.overlay },
  menu: { width: "100%", maxWidth: layout.formMaxWidth, alignSelf: "center", maxHeight: "85%", overflow: "hidden", padding: spacing.sm, borderRadius: radius.xl, backgroundColor: theme.colors.surface },
  header: { flexDirection: "row", alignItems: "center", paddingLeft: spacing.md, marginBottom: spacing.sm },
  titleButton: { flex: 1, minWidth: 0, minHeight: layout.touchTarget, justifyContent: "center", paddingVertical: spacing.sm },
  title: { color: theme.colors.inkStrong, fontSize: theme.font(18), fontWeight: "700" },
  fullTitle: { paddingHorizontal: spacing.md, paddingVertical: spacing.sm, color: theme.colors.inkSoft, fontSize: theme.font(14), lineHeight: theme.leading(21) },
  close: { width: layout.touchTarget, height: layout.touchTarget, alignItems: "center", justifyContent: "center" },
  search: {
    flexDirection: "row",
    alignItems: "center",
    marginHorizontal: spacing.md,
    marginBottom: spacing.sm,
    paddingLeft: spacing.md,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  searchInput: { flex: 1, minWidth: 0, minHeight: 44, paddingHorizontal: spacing.sm, paddingVertical: spacing.sm, fontSize: theme.font(14), color: theme.colors.ink },
  searchClear: { width: 44, minHeight: 44, alignItems: "center", justifyContent: "center" },
  options: { gap: spacing.xs, paddingBottom: spacing.sm },
  option: { minHeight: 56, flexDirection: "row", alignItems: "center", gap: spacing.md, paddingHorizontal: spacing.md, paddingVertical: spacing.sm, borderRadius: radius.md },
  // The group's own row: a label, not a choice, so it is lighter than an option
  // and carries no touch target of its own.
  groupHeading: { minHeight: 32, flexDirection: "row", alignItems: "center", gap: spacing.md, marginTop: spacing.sm, paddingHorizontal: spacing.md },
  headingLabel: { flexShrink: 1, color: theme.colors.inkSoft, fontSize: theme.font(13), fontWeight: "700" },
  // Start a nested row where its heading's label starts — the option's inset
  // plus the heading's icon column (18) and gap — so the tree's levels line up
  // the way they do in the session list. See `option` and `groupHeading`.
  nested: { paddingLeft: spacing.md + 18 + spacing.md },
  label: { flexShrink: 1, color: theme.colors.ink, fontSize: theme.font(15), fontWeight: "600" },
  cancel: { color: theme.colors.inkMuted, fontSize: theme.font(15) },
  danger: { color: theme.colors.danger },
  pressed: { backgroundColor: theme.colors.surfaceSubtle },
  disabled: { opacity: 0.4 },
}));
