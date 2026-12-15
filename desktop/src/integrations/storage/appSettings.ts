import { invokeCommand } from "../tauri/invoke";

/** Approval tier: fully open (default), ask everything, or use the available OS sandbox. */
export type ApprovalTier = "off" | "manual" | "sandbox" | "auto";

/**
 * Whether an agent-reported tier is one this UI can render.
 *
 * The agent reports the session's own mode (`get_state.sandboxTier`,
 * `sandbox_policy_changed`); an unknown or absent value must fall back to the
 * app default rather than invent a tier.
 */
export function isApprovalTier(value: string | null | undefined): value is ApprovalTier {
  return value === "off" || value === "manual" || value === "sandbox" || value === "auto";
}

export interface AppSettings {
  approvalTier: ApprovalTier;
  /**
   * Model keys (`provider/id`) the user turned off. An explicit off beats every
   * on below, including a platform-recommended model and one the user enabled.
   */
  hiddenModels: string[];
  /**
   * Platform model keys (`provider/id`) the user turned on beyond the
   * recommended set. The picker shows a platform model when it is recommended
   * or listed here; user-configured models ignore this list (they are visible
   * unless hidden).
   */
  enabledModels: string[];
  /**
   * The model a panel's modification conversation starts on (`provider/id`).
   * Empty follows the platform/agent default model.
   */
  defaultModel: string;
  /**
   * The one-time composer hint telling a new account that a default model is
   * already selected and where model settings live. Never shown to an
   * anonymous user.
   */
  modelPickerGuideSeen: boolean;
  /**
   * The one-time notice explaining that non-recommended platform models are
   * hidden from the picker rather than withdrawn.
   */
  modelPickerNoticeSeen: boolean;
  /**
   * Silently upgrade installed skills to their latest version on app open (and
   * immediately when toggled on). Off by default.
   */
  autoUpgradeSkills: boolean;
  /**
   * Whether the remote desktop is on: the Remote page's switch stores its own
   * state here, so the machine serves its paired devices again after a restart.
   * On by default — an empty machine is "on and empty" and mints no invitation.
   */
  autoConnectRemote: boolean;
  /**
   * The user closed the skill-onboarding banner on the new-conversation
   * screen. Off by default (the banner shows until dismissed).
   */
  skillGuideDismissed: boolean;
  /**
   * The user acknowledged the Skills nav-entry intro bubble (去看看 / 知道了
   * / click-outside). Off by default; once set, the bubble and its blue dot
   * never show again (until app data is wiped).
   */
  skillIntroDismissed: boolean;
  /**
   * The first-archive guide (button pulse + coachmark bubble) was shown. Off
   * by default; once set, archiving never re-teaches the destination.
   */
  archiveGuideSeen: boolean;
  /** Clear Shell output and replay when a conversation is archived. On by default. */
  archiveRunLogCleanup: boolean;
  /** The one-time destructive-cleanup explanation was acknowledged. */
  archiveRunLogNoticeSeen: boolean;
  /** Automatically archive idle conversation trees. Off by default. */
  autoArchiveEnabled: boolean;
  /** Minimum meaningful-activity idle time before automatic archiving. */
  autoArchiveIdleDays: number;
  /**
   * Play a completion bell and request window attention when an agent run
   * finishes. On by default.
   */
  bellOnComplete: boolean;
  /** Generate and save a title after the first answer, without compacting context. On by default. */
  autoTitleFirstTurn: boolean;
  /** UI language mirrored for backend title generation while the webview is suspended. */
  titleLanguage: "en" | "zh";
  /** Community-edition UI hides billing surfaces and treats Future like a normal builtin provider. */
  communityEdition: boolean;
  /**
   * Recommend at most one uninstalled skill when a message is sent (PRD v1.6
   * §3, any turn — not just a conversation's first). **Off by default**; the
   * Settings toggle opts in.
   */
  skillRecommend: boolean;
  /**
   * Draw `futureos-choice` cards and teach the model the fence. **Off by
   * default**: while off the card is not drawn at all (not even the raw fenced
   * block) and the system prompt leaves out the section that tells the model the
   * fence exists.
   */
  choiceCards: boolean;
  /**
   * Local panels: the left-rail entry, the `future-panel` skill and the starter
   * panels. **Off by default** — turning it on installs the skill and the
   * starter panels, and checks for a TypeScript runtime.
   */
  panelsEnabled: boolean;
}

/** Fallback used before the persisted settings load. */
export const DEFAULT_APP_SETTINGS: AppSettings = {
  approvalTier: "off",
  hiddenModels: [],
  enabledModels: [],
  defaultModel: "",
  modelPickerGuideSeen: false,
  modelPickerNoticeSeen: false,
  autoUpgradeSkills: false,
  autoConnectRemote: true,
  skillGuideDismissed: false,
  skillIntroDismissed: false,
  archiveGuideSeen: false,
  archiveRunLogCleanup: true,
  archiveRunLogNoticeSeen: false,
  autoArchiveEnabled: false,
  autoArchiveIdleDays: 30,
  bellOnComplete: true,
  autoTitleFirstTurn: true,
  titleLanguage: "en",
  communityEdition: false,
  skillRecommend: false,
  choiceCards: true,
  panelsEnabled: false,
};

export async function getAppSettings() {
  return invokeCommand<AppSettings>("get_app_settings");
}

export async function updateAppSettings(input: {
  approvalTier?: ApprovalTier;
  hiddenModels?: string[];
  enabledModels?: string[];
  defaultModel?: string;
  modelPickerGuideSeen?: boolean;
  modelPickerNoticeSeen?: boolean;
  autoUpgradeSkills?: boolean;
  autoConnectRemote?: boolean;
  skillGuideDismissed?: boolean;
  skillIntroDismissed?: boolean;
  archiveGuideSeen?: boolean;
  archiveRunLogCleanup?: boolean;
  archiveRunLogNoticeSeen?: boolean;
  autoArchiveEnabled?: boolean;
  autoArchiveIdleDays?: number;
  bellOnComplete?: boolean;
  autoTitleFirstTurn?: boolean;
  titleLanguage?: "en" | "zh";
  communityEdition?: boolean;
  skillRecommend?: boolean;
  choiceCards?: boolean;
  panelsEnabled?: boolean;
}) {
  return invokeCommand<AppSettings>("update_app_settings", { input });
}
