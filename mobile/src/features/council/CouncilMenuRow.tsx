import type { ReactNode } from "react";
import { Pressable, Text, View } from "react-native";
import { useTheme } from "../../theme/ThemeContext";
import { spacing } from "../../theme/tokens";
import { CouncilIcon } from "./CouncilIcon";
import { useStyles, useWords } from "./ui";

/** A menu action, not a page heading. Leave counts and coverage to the board. */
export function CouncilMenuRow({ dot, target, onOpen, children }: {
  dot: boolean; target?: string; onOpen(): void; children?: ReactNode;
}) {
  const s = useStyles(); const w = useWords(); const { colors, font } = useTheme();
  const title = w("军机处", "Council");
  const label = dot ? w("军机处，有新待办", "Council, new to-dos") : title;
  return <View testID="council-home-entry" style={[s.row, { gap: 0, minHeight: 56 }]}>
    <Pressable accessibilityRole="button" testID="open-council" onPress={onOpen}
      accessibilityLabel={target ? `${label} · ${target}` : label}
      style={({ pressed }) => [s.row, s.fill, { minHeight: 48, gap: spacing.md, paddingHorizontal: spacing.md }, pressed && s.pressed]}>
      <View>
        <CouncilIcon size={18} color={colors.inkSoft} />
        {dot && <View testID="council-new-briefs" style={{ position: "absolute", top: -3, right: -4, width: 9, height: 9,
          borderRadius: 5, borderWidth: 1, borderColor: colors.surface, backgroundColor: colors.success }} />}
      </View>
      <Text testID="council-menu-label" numberOfLines={1} style={{ flexShrink: 1, color: colors.ink, fontSize: font(15), fontWeight: "400" }}>{title}</Text>
    </Pressable>
    {children}
  </View>;
}
