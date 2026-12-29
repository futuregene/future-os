import { INPUT_MIN_HEIGHT } from "./composerMetrics";
import { StyleSheet } from "react-native";
import { layout, radius, spacing } from "../../../theme/tokens";
import { createThemedStyles } from "../../../theme/ThemeContext";
import { COMPOSER_FADE_CLEARANCE } from "../utils";

export const useStyles = createThemedStyles(theme => StyleSheet.create({
  composerDock: {
    flexShrink: 0,
    backgroundColor: theme.colors.surface,
  },
  composerFade: {
    position: "absolute",
    top: -COMPOSER_FADE_CLEARANCE,
    right: 0,
    left: 0,
    height: COMPOSER_FADE_CLEARANCE + 4,
  },
  backToLatest: { top: -56 },
  /**
   * The "this conversation is archived" line, where the composer would be.
   *
   * Muted ink on the subtle surface rather than the warning pair: being archived
   * is a state the reader asked for, not a fault to fix.
   */
  archivedBanner: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    marginHorizontal: spacing.md,
    marginBottom: spacing.xs,
    paddingLeft: spacing.lg,
    paddingRight: spacing.sm,
    paddingVertical: spacing.xs,
    borderRadius: radius.md,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  archivedBannerText: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.inkSoft,
    fontSize: theme.font(12),
    lineHeight: theme.font(17),
  },
  /** The banner's one control: a pill, so it reads as an action, not a link. */
  archivedRestore: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.xs,
    minHeight: 32,
    paddingHorizontal: spacing.md,
    borderRadius: radius.pill,
    borderWidth: 1,
    borderColor: theme.colors.accent,
  },
  archivedRestoreDim: { opacity: 0.6 },
  archivedRestoreLabel: {
    color: theme.colors.accent,
    fontSize: theme.font(12),
    fontWeight: "600",
  },
  offlineComposer: {
    marginHorizontal: spacing.md,
    marginBottom: spacing.xs,
    paddingHorizontal: spacing.lg,
    paddingVertical: spacing.sm,
    borderRadius: radius.md,
    color: theme.colors.warning,
    backgroundColor: theme.colors.warningSoft,
    fontSize: theme.font(12),
    textAlign: "center",
  },
  dockedApproval: {
    marginHorizontal: spacing.md,
    marginBottom: spacing.sm,
  },
  composerArea: {
    paddingHorizontal: layout.gutter,
    paddingTop: spacing.xs,
    paddingBottom: spacing.sm,
    backgroundColor: "transparent",
  },
  aiDisclaimer: {
    marginTop: spacing.xs,
    color: theme.colors.inkMuted,
    fontSize: theme.font(11),
    lineHeight: theme.font(16),
    textAlign: "center",
  },
  /**
   * A row left the queue without running: muted, above the panel it used to be
   * in, and outside it so it is still there when the panel is empty.
   */
  queueNotice: {
    marginHorizontal: spacing.md,
    marginBottom: spacing.xs,
    color: theme.colors.inkMuted,
    fontSize: theme.font(11),
    lineHeight: theme.font(16),
  },
  composer: {
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.lg,
    backgroundColor: theme.colors.surface,
    shadowColor: theme.colors.inkStrong,
    shadowOpacity: 0.05,
    shadowRadius: 12,
    shadowOffset: { width: 0, height: 3 },
    elevation: 2,
  },
  pendingAttachments: {
    gap: spacing.sm,
    paddingHorizontal: spacing.lg,
    paddingTop: spacing.sm,
  },
  pendingAttachment: {
    maxWidth: 260,
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    paddingHorizontal: spacing.sm,
    paddingVertical: spacing.xs,
    borderWidth: 1,
    borderColor: theme.colors.lineSoft,
    borderRadius: radius.md,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  pendingAttachmentCopy: { maxWidth: 155, flexShrink: 1 },
  removeAttachment: {
    width: layout.touchTarget,
    height: layout.touchTarget,
    alignItems: "center",
    justifyContent: "center",
  },
  pendingAttachmentName: { color: theme.colors.ink, fontSize: theme.font(12), fontWeight: "600" },
  pendingAttachmentSize: { color: theme.colors.inkMuted, fontSize: theme.font(10) },
  attachmentWarning: {
    paddingHorizontal: spacing.lg,
    paddingTop: spacing.xs,
    color: theme.colors.warning,
    fontSize: theme.font(11),
  },
  /**
   * The chosen answer to a `futureos-choice` card (design §5.7): a row above the
   * field, the same slot an attachment uses. The chip wears `line`+
   * `surfaceSubtle` rather than a focus-blue border — one state must not spend two
   * blues (§5.7.1) — and its two actions are drawn 24pt inside a transparent
   * hotspot (`slopToTouchTarget` lifts them to 44pt on a device).
   */
  choiceRow: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: spacing.sm,
    paddingHorizontal: spacing.lg,
    paddingTop: spacing.sm,
  },
  choiceChip: {
    minHeight: 32,
    maxWidth: "100%",
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.xs,
    paddingLeft: 9,
    paddingRight: spacing.xs,
    paddingVertical: spacing.xs,
    borderWidth: 1,
    borderColor: theme.colors.line,
    borderRadius: radius.sm + 2,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  choiceChipTitle: {
    maxWidth: "40%",
    color: theme.colors.inkMuted,
    fontSize: theme.font(12),
    lineHeight: theme.leading(18),
  },
  choiceChipDot: { color: theme.colors.line, fontSize: theme.font(12) },
  choiceChipAnswer: {
    minWidth: 0,
    flexShrink: 1,
    color: theme.colors.ink,
    fontSize: theme.font(12),
    fontWeight: "600",
    lineHeight: theme.leading(18),
  },
  choiceChipAction: {
    width: 24,
    height: 24,
    alignItems: "center",
    justifyContent: "center",
  },
  inputMeasure: { position: "absolute", top: 0, left: 0, right: 0, opacity: 0 },
  inputText: {
    color: theme.colors.ink,
    ...theme.chat,
    includeFontPadding: false,
    paddingHorizontal: spacing.lg,
    paddingTop: spacing.md,
    paddingBottom: spacing.sm,
  },
  input: {
    minHeight: INPUT_MIN_HEIGHT,
    textAlignVertical: "top",
  },
  composerToolbar: {
    minHeight: layout.touchTarget + spacing.sm,
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: spacing.xs,
    paddingHorizontal: spacing.sm,
    paddingBottom: spacing.sm,
  },
  composerSelectors: {
    minWidth: 0,
    flex: 1,
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.xs,
  },
  // Keep both selectors visible even on small screens / with large type.
  // Toolbar 8 + trigger 8 matches the text/attachment inset of 16.
  composerToolbarCompact: { gap: spacing.xs },
  composerSelectorsCompact: { gap: spacing.xs },
  selectorTriggerCompact: { gap: spacing.xs },
  modelThinkingTrigger: { flex: 1, maxWidth: 230 },
  selectorTrigger: {
    minWidth: 0,
    maxWidth: 154,
    flexShrink: 1,
    minHeight: 44,
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.xs,
    paddingHorizontal: spacing.sm,
    borderRadius: radius.sm,
  },
  selectorTriggerPressed: { backgroundColor: theme.colors.surfaceSubtle },
  selectorText: {
    flexShrink: 1,
    color: theme.colors.inkSoft,
    fontSize: theme.font(12),
    fontWeight: "600",
  },
  selectorMetaText: {
    flexShrink: 0,
    paddingHorizontal: 4,
    paddingVertical: 2,
    borderRadius: radius.sm,
    backgroundColor: theme.colors.surfaceSubtle,
    color: theme.colors.inkMuted,
    fontSize: theme.font(10),
    fontWeight: "600",
  },
  attachmentButton: {
    width: 44,
    height: 44,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: radius.md,
    flexShrink: 0,
  },
  skillButton: { width: 32 },
  controlDisabled: { opacity: 0.5 },
  sendButton: {
    width: 44,
    height: 44,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: radius.md,
    backgroundColor: theme.colors.accent,
  },
  stopButton: { backgroundColor: theme.colors.danger, overflow: "hidden" },
  executionStatus: {
    gap: 2,
    marginHorizontal: spacing.md,
    marginBottom: spacing.xs,
    paddingHorizontal: spacing.lg,
    paddingVertical: spacing.sm,
    borderRadius: radius.md,
    backgroundColor: theme.colors.warningSoft,
  },
  executionStatusText: {
    color: theme.colors.warning,
    fontSize: theme.font(12),
    lineHeight: theme.font(17),
    textAlign: "center",
  },
  executionDetail: {
    color: theme.colors.inkSoft,
    fontSize: theme.font(11),
    lineHeight: theme.font(16),
    textAlign: "center",
  },
  deliveryUnknown: {
    flexDirection: "row",
    alignItems: "center",
    gap: spacing.sm,
    marginHorizontal: spacing.md,
    marginBottom: spacing.xs,
    paddingHorizontal: spacing.lg,
    paddingVertical: spacing.sm,
    borderRadius: radius.md,
    backgroundColor: theme.colors.surfaceSubtle,
  },
  deliveryUnknownText: {
    flex: 1,
    color: theme.colors.inkSoft,
    fontSize: theme.font(12),
    lineHeight: theme.font(17),
  },
  deliveryCheck: {
    paddingHorizontal: spacing.sm,
    paddingVertical: 4,
    borderRadius: radius.sm,
    backgroundColor: theme.colors.accentSoft,
  },
  deliveryCheckText: {
    color: theme.colors.accent,
    fontSize: theme.font(12),
    fontWeight: "600",
  },
  sendDisabled: { backgroundColor: theme.colors.accentDisabled },
  sendPressed: { opacity: 0.78 },
}));
