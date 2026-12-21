import type { ReactNode } from "react";
import type { AgentModelOption } from "../../../integrations/agent/agentClient";
import type { ApprovalTier } from "../../../integrations/storage/appSettings";
import { ArrowUp, ChevronDown, Loader2, Paperclip, Settings2, ShieldCheck, ShieldKeyhole, ShieldOff, ShieldQuestion, Square } from "lucide-react";
import { useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { SelectMenu, SelectMenuItem } from "../../../components/ui/SelectMenu";
import { callableModelOptions, isModelLockedBySubscription, localizedModelDescription, modelKey, modelLabel, modelOption, modelThinkingLevels, resolveThinkingLevel, thinkingLevelName } from "../../../integrations/agent/agentClient";
import { automaticApprovalAvailable, effectiveApprovalTier } from "../../../integrations/agent/automaticApproval";
import { requestModelCatalogRefresh } from "../../../integrations/agent/modelCatalogRefresh";
import { FUTURE_PROVIDER_ID } from "../../../integrations/agent/providers";
import { useProviderNames } from "../../../integrations/agent/useProviderNames";
import { isWriteOnlySandbox, useSandboxAvailability } from "../../../integrations/agent/useSandboxAvailability";
import { isLinux, isWindows } from "../../../lib/platform";
import { useCommand } from "../../keyboard/commands";
import { SendChoiceMenu } from "./SendChoiceMenu";

/** Approval-tier order for the composer dropdown (availability is host-gated). */
const APPROVAL_TIERS: ApprovalTier[] = ["manual", "sandbox", "auto", "off"];

/**
 * What the composer's approval badge can render.
 *
 * `unknown` is its own state, not a fallback to the app-wide default: the badge
 * states *this session's* tier, and a session the agent reports no tier for (a
 * CLI-created one, an older agent, or a state read that has not landed yet) has
 * no honest label. Rendering the default there is exactly the wrong claim the
 * badge was fixed to stop making — it said 完全访问 while the gate asked for
 * approval on every shell command.
 */
export type ApprovalChipTier = ApprovalTier | "unknown";

/**
 * The next entry of a small ring, wrapping at both ends.
 *
 * A ring rather than "stop at the last one": these are four to six values a
 * reader cycles to compare, and a key that silently stopped working at the end
 * of a list they cannot see would read as broken. Nothing selected (`undefined`,
 * or a stored value this build dropped) enters at the end the move comes from.
 */
function stepRing<T>(ring: readonly T[], current: T | undefined, delta: 1 | -1): T | undefined {
  if (ring.length === 0)
    return undefined;
  const index = current === undefined ? -1 : ring.indexOf(current);
  if (index === -1)
    return ring[delta === 1 ? 0 : ring.length - 1];
  return ring[(index + delta + ring.length) % ring.length];
}

/**
 * Icon per approval tier, shared between the dropdown rows and the trigger so
 * the button always mirrors the selected tier. The check identifies automatic
 * review, while the keyhole identifies sandbox protection.
 */
function tierIcon(tier: ApprovalChipTier, className: string) {
  if (tier === "auto")
    return <ShieldCheck className={className} />;
  if (tier === "sandbox")
    return <ShieldKeyhole className={className} />;
  if (tier === "off")
    return <ShieldOff className={className} />;
  return <ShieldQuestion className={className} />;
}

interface Props {
  disabled?: boolean;
  /**
   * The send path is not ready yet (the model catalogue is still loading). The
   * editor stays editable — the draft must survive — so this only holds the send
   * button back and puts the reason on screen.
   */
  preparing?: boolean;
  /**
   * No model to send with at all (no account, no provider of the user's own).
   * The button stays live and the row says what pressing it does; `Composer`
   * hands the click to `onSendBlocked`.
   */
  sendBlocked?: boolean;
  modelId?: string;
  modelOptions: AgentModelOption[];
  modelsEmptyReason?: "no_models" | "all_disabled" | "needs_login";
  onModelChange?: (modelId: string) => void;
  /** Open Settings → Models, where a platform model can be turned on. */
  onOpenModels?: () => void;
  thinkingLevel?: string;
  onThinkingLevelChange?: (level: string) => void;
  approvalTier?: ApprovalChipTier;
  futureSessionStatus: string;
  /**
   * Whether the account holds a live token-plan subscription (`null` = unknown,
   * nothing is locked). A catalogue model the platform reserves for subscribers
   * is greyed out, with the reason on hover, instead of being offered.
   */
  subscriptionActive?: boolean | null;
  onChangeApprovalTier?: (tier: ApprovalTier) => void;
  /** Session-level modes (Persistent Mode + Computer Use), on the controls row. */
  sessionModes?: ReactNode;
  sending?: boolean;
  onAbort?: () => void;
  handleAttachFiles: () => Promise<void>;
  inputEmpty: boolean;
  attachmentCount: number;
  sendPending: boolean;
  recommendPending: boolean;
  compactionPending: boolean;
  /**
   * A send clicked while the context was compacting, waiting for the summary to
   * finish (`Composer`'s hold).
   *
   * The click is taken rather than refused: the draft stays in the box, the send
   * button reads busy, and the control row says why nothing has left yet — for
   * minutes, on a long conversation.
   */
  sendHolding?: boolean;
  /**
   * The send queue, while a reply is streaming (see `Composer.onEnqueue`).
   *
   * Present means the send button has something to ask: hold the draft in the
   * queue, or interrupt the run and send it now. Absent keeps the old rule — one
   * button, and while a reply streams it is Stop.
   */
  queue?: {
    count: number;
    choiceOpen: boolean;
    onChoiceOpenChange: (open: boolean) => void;
    onEnqueue: () => void;
    onInterruptAndSend: () => void;
  };
}

export function ComposerControls({ disabled, preparing, sendBlocked, modelId, modelOptions, modelsEmptyReason, onModelChange, onOpenModels, thinkingLevel, onThinkingLevelChange, approvalTier, futureSessionStatus, subscriptionActive = null, onChangeApprovalTier, sessionModes, sending, onAbort, handleAttachFiles, inputEmpty, attachmentCount, sendPending, recommendPending, compactionPending, sendHolding = false, queue }: Props) {
  const { t, i18n } = useTranslation("agent");
  const sandboxAvailability = useSandboxAvailability();
  const writeOnlySandbox = isWriteOnlySandbox(sandboxAvailability);
  const autoAvailable = automaticApprovalAvailable(futureSessionStatus);
  const visibleApprovalTier: ApprovalChipTier
    = approvalTier === "unknown"
      ? "unknown"
      // `undefined` keeps the historical default for callers with no session at
      // all (the new-conversation screen); an unknown *session* tier does not
      // fall through to it.
      : effectiveApprovalTier(approvalTier ?? "off", futureSessionStatus);
  const [modelMenuOpen, setModelMenuOpen] = useState(false);
  const [thinkingMenuOpen, setThinkingMenuOpen] = useState(false);
  const [approvalMenuOpen, setApprovalMenuOpen] = useState(false);
  const providerNames = useProviderNames();
  const activeModelId = modelId || (modelOptions[0] ? modelKey(modelOptions[0]) : "");
  const activeModel = modelOption(activeModelId, modelOptions);
  // The levels this model offers: the ring, the menu and the enabled state all
  // read this one list, so a model offering exactly one level (`default` alone)
  // is the only case with no choice to make.
  const thinkingRing = modelThinkingLevels(activeModelId, modelOptions);
  const supportsThinking = thinkingRing.length > 1;
  const activeThinkingLevel = resolveThinkingLevel(thinkingLevel, activeModelId, modelOptions);
  /**
   * Whether a tier can be picked here — the same rule the menu's rows use, so a
   * keyboard step can never land on a row the menu would refuse to offer.
   */
  function tierAvailable(tier: ApprovalTier): boolean {
    if ((tier === "sandbox" || tier === "auto") && !sandboxAvailability.available)
      return false;
    return !(tier === "auto" && !autoAvailable);
  }
  const approvalRing = APPROVAL_TIERS.filter(tierAvailable);

  // The three pickers, from the keyboard. A `SelectMenu` has no roving focus, so
  // opening one would only get a reader to a pointer target; stepping the value
  // is what hands on the keys are asking for. One pair each, because holders of
  // `⇧` walk back instead of going the long way round.
  //
  // Models the account cannot call are dropped from the ring: stepping is a
  // blind walk, so it must never land on a row the menu refuses to offer.
  const callableModels = callableModelOptions(modelOptions, subscriptionActive);
  // The picker's two runs: the platform's models, then the reader's own. Titles
  // only when both exist — a reader who never configured a provider gets the
  // same short list as before, with no headings to explain.
  const platformModels = modelOptions.filter(model => model.provider === FUTURE_PROVIDER_ID);
  const customModels = modelOptions.filter(model => model.provider !== FUTURE_PROVIDER_ID);
  const showGroupTitles = platformModels.length > 0 && customModels.length > 0;

  const renderModelRow = (model: AgentModelOption) => {
    // A model the platform reserves for subscribers stays in the list — hiding
    // it would just leave the reader wondering where it went — but cannot be
    // picked while the account has no plan. `null` (unknown) locks nothing.
    const locked = isModelLockedBySubscription(model, subscriptionActive);
    return (
      <SelectMenuItem
        className="py-1"
        key={`${model.provider}/${model.id}`}
        selected={model === activeModel}
        unavailable={locked}
        onSelect={() => {
          onModelChange?.(modelKey(model));
          setModelMenuOpen(false);
        }}
        title={locked
          ? t("composer.subscriptionRequired")
          : localizedModelDescription(model, i18n.language) ?? undefined}
      >
        <span className="min-w-0 flex-1 space-y-0.5">
          <span className="block truncate font-medium leading-tight text-ink">{model.label}</span>
          {/* Second line: the platform's own blurb (which is what tells a reader
              which model suits what), falling back to the provider name when
              the catalogue has none. */}
          <span className="block line-clamp-2 text-xs leading-tight text-ink-muted">
            {localizedModelDescription(model, i18n.language)
              ?? providerNames[model.provider]
              ?? model.provider}
          </span>
        </span>
      </SelectMenuItem>
    );
  };
  const canStepModel = !disabled && callableModels.length > 1 && Boolean(onModelChange);
  useCommand("composer.model.previous", () => {
    const next = stepRing(callableModels, activeModel, -1);
    if (next)
      onModelChange?.(modelKey(next));
  }, canStepModel);
  useCommand("composer.model.next", () => {
    const next = stepRing(callableModels, activeModel, 1);
    if (next)
      onModelChange?.(modelKey(next));
  }, canStepModel);
  const canStepThinking = !disabled && supportsThinking && thinkingRing.length > 1 && Boolean(onThinkingLevelChange);
  useCommand("composer.thinking.previous", () => {
    const next = stepRing(thinkingRing, activeThinkingLevel, -1);
    if (next)
      onThinkingLevelChange?.(next);
  }, canStepThinking);
  useCommand("composer.thinking.next", () => {
    const next = stepRing(thinkingRing, activeThinkingLevel, 1);
    if (next)
      onThinkingLevelChange?.(next);
  }, canStepThinking);
  // One available tier is no choice at all: the key stays unclaimed rather than
  // consuming a press on a ring that would only ever hold the value it has.
  const canStepApproval = !disabled && approvalRing.length > 1 && Boolean(onChangeApprovalTier);
  useCommand("composer.approval.previous", () => {
    const next = stepRing(approvalRing, visibleApprovalTier === "unknown" ? undefined : visibleApprovalTier, -1);
    if (next)
      onChangeApprovalTier?.(next);
  }, canStepApproval);
  useCommand("composer.approval.next", () => {
    const next = stepRing(approvalRing, visibleApprovalTier === "unknown" ? undefined : visibleApprovalTier, 1);
    if (next)
      onChangeApprovalTier?.(next);
  }, canStepApproval);

  return (
    <>
      {/* Wraps rather than overflows: a narrow center cannot fit the model /
          thinking / send group beside the attach / approval group, so the
          right-hand group drops to a second row instead of pushing the send
          button past the pane's edge. */}
      <div className="flex flex-wrap items-center justify-between gap-y-1 pt-1">
        <div className="flex min-w-0 items-center gap-1">
          <button
            className="inline-flex size-7 items-center justify-center rounded-md text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink disabled:cursor-not-allowed disabled:opacity-40"
            disabled={disabled}
            onClick={() => void handleAttachFiles()}
            type="button"
            aria-label={t("composer.attachFiles")}
            title={t("composer.attachFilesHint")}
          >
            <Paperclip className="size-3.5" />
          </button>
          {onChangeApprovalTier
            ? (
                <SelectMenu
                  align="left"
                  open={approvalMenuOpen}
                  onDismiss={() => setApprovalMenuOpen(false)}
                  panelClassName="w-64 overflow-hidden"
                  trigger={(
                    <button
                      className="inline-flex h-7 max-w-40 min-w-0 items-center gap-1.5 rounded-md px-2 text-xs font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink"
                      onClick={() => {
                        setModelMenuOpen(false);
                        setThinkingMenuOpen(false);
                        setApprovalMenuOpen(open => !open);
                      }}
                      type="button"
                      title={t("composer.approval")}
                    >
                      {tierIcon(visibleApprovalTier, "size-3 shrink-0")}
                      <span className="truncate">{t(`composer.approvalTier.${visibleApprovalTier}`)}</span>
                      <ChevronDown className="size-3 shrink-0" />
                    </button>
                  )}
                >
                  {APPROVAL_TIERS.map(tier => (
                    <SelectMenuItem
                      className="py-1.5"
                      disabled={!tierAvailable(tier)}
                      key={tier}
                      selected={visibleApprovalTier === tier}
                      onSelect={() => {
                        onChangeApprovalTier(tier);
                        setApprovalMenuOpen(false);
                      }}
                    >
                      {tierIcon(tier, "size-4 shrink-0 text-ink-soft")}
                      <span className="min-w-0 flex-1 space-y-0.5">
                        <span className="block truncate font-medium leading-tight text-ink">{t(`composer.approvalTier.${tier}`)}</span>
                        <span className="block text-xs leading-tight text-ink-muted">
                          {tier === "auto" && !autoAvailable
                            ? t(futureSessionStatus === "checking" ? "composer.approvalTierDesc.autoChecking" : "composer.approvalTierDesc.autoSignInRequired")
                            : (tier === "sandbox" || tier === "auto") && !sandboxAvailability.resolved
                                ? t("composer.approvalTierDesc.sandboxChecking")
                                : (tier === "sandbox" || tier === "auto") && !sandboxAvailability.available
                                    ? t("composer.approvalTierDesc.sandboxUnavailable")
                                    : (tier === "sandbox" || tier === "auto") && writeOnlySandbox
                                        ? t("composer.approvalTierDesc.sandboxLinuxWriteOnly")
                                        : tier === "off"
                                          ? <Trans t={t} i18nKey="composer.approvalTierDesc.off" components={{ em: <span className="font-semibold" /> }} />
                                          : t(tier === "sandbox" && isWindows
                                              ? "composer.approvalTierDesc.sandboxWindows"
                                              : tier === "sandbox" && isLinux
                                                ? "composer.approvalTierDesc.sandboxLinux"
                                                : `composer.approvalTierDesc.${tier}`)}
                        </span>
                      </span>
                    </SelectMenuItem>
                  ))}
                </SelectMenu>
              )
            : null}
          {sessionModes}
        </div>
        <div className="ms-auto flex min-w-0 items-center gap-2">
          {/* Widened for the platform's blurb (and for two lines of an English
              one): a truncated "适合复杂推理…" tells nobody which model to
              pick, which is the whole reason the blurb is here. */}
          <SelectMenu
            className="hidden md:block"
            open={modelMenuOpen}
            onDismiss={() => setModelMenuOpen(false)}
            panelClassName="max-h-[40vh] w-72 overflow-y-auto"
            trigger={(
              <button
                className="inline-flex h-7 max-w-48 min-w-0 items-center gap-1.5 rounded-md px-2 text-xs font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink"
                onClick={() => {
                  setThinkingMenuOpen(false);
                  setApprovalMenuOpen(false);
                  // Opening the picker is the moment a newly published model
                  // should appear: ask for a background catalogue refresh so the
                  // list updates in place while it is open, instead of waiting
                  // for the daily maintenance pass. The request is TTL-gated and
                  // never awaited, so the menu still opens immediately.
                  if (!modelMenuOpen)
                    requestModelCatalogRefresh();
                  setModelMenuOpen(open => !open);
                }}
                type="button"
                title={activeModel && isModelLockedBySubscription(activeModel, subscriptionActive)
                  ? t("composer.subscriptionRequired")
                  : t("composer.model")}
              >
                <span className="truncate">
                  {/* An empty catalogue has no label to resolve, and the raw
                      model id it would fall back to (`westlake/Qwen`) is the
                      last-used pick from another install — a model this
                      account cannot call. Say what the state actually is. */}
                  {modelOptions.length === 0
                    ? t("composer.modelNotConfigured")
                    : modelLabel(activeModelId, modelOptions) ?? t("common:modelFallback")}
                </span>
                <ChevronDown className="size-3 shrink-0" />
              </button>
            )}
          >
            {modelOptions.length === 0
              ? (
                  <div className="px-3 py-2 text-sm text-ink-muted">
                    {modelsEmptyReason === "all_disabled"
                      ? t("composer.allModelsDisabled")
                      : modelsEmptyReason === "needs_login"
                        ? t("composer.needsLoginForModels")
                        : t("composer.startAgentForModels")}
                  </div>
                )
              : null}
            {showGroupTitles
              ? (
                  <div className="px-3 pt-2 pb-1 text-[11px] font-medium text-ink-muted">
                    {t("composer.platformModels")}
                  </div>
                )
              : null}
            {platformModels.map(renderModelRow)}
            {showGroupTitles
              ? (
                  <div className="mt-1 border-t border-line-soft px-3 pt-2 pb-1 text-[11px] font-medium text-ink-muted">
                    {t("composer.myModels")}
                  </div>
                )
              : null}
            {customModels.map(renderModelRow)}
            {onOpenModels
              ? (
                  // No `border-t` here: the panel's own `divide-y` already draws
                  // the line between the last model row and this one, and the two
                  // together read as a double rule.
                  <div className="mt-1 pt-1 pb-1.5">
                    <SelectMenuItem
                      className="py-1"
                      selected={false}
                      onSelect={() => {
                        setModelMenuOpen(false);
                        onOpenModels();
                      }}
                      title={t("composer.openModelSettings")}
                    >
                      <span className="flex items-center gap-2 text-xs text-ink-muted">
                        <Settings2 className="size-3.5 shrink-0" />
                        {t("composer.openModelSettings")}
                      </span>
                    </SelectMenuItem>
                  </div>
                )
              : null}
          </SelectMenu>
          <SelectMenu
            className="hidden md:block"
            open={thinkingMenuOpen && supportsThinking}
            onDismiss={() => setThinkingMenuOpen(false)}
            panelClassName="w-40 overflow-hidden"
            trigger={(
              <button
                className="inline-flex h-7 max-w-40 min-w-0 items-center gap-1.5 rounded-md px-2 text-xs font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink disabled:cursor-not-allowed disabled:opacity-50"
                onClick={() => {
                  setModelMenuOpen(false);
                  setApprovalMenuOpen(false);
                  setThinkingMenuOpen(open => !open);
                }}
                type="button"
                aria-label={t("composer.thinkingLevel")}
                disabled={!supportsThinking}
                title={supportsThinking ? t("composer.thinkingLevel") : t("composer.thinkingUnsupported")}
              >
                <span className="truncate">{thinkingLevelName(activeThinkingLevel)}</span>
                <ChevronDown className="size-3 shrink-0" />
              </button>
            )}
          >
            {thinkingRing.map(level => (
              <SelectMenuItem
                key={level}
                selected={activeThinkingLevel === level}
                onSelect={() => {
                  onThinkingLevelChange?.(level);
                  setThinkingMenuOpen(false);
                }}
              >
                <span className="min-w-0 flex-1 truncate font-medium text-ink">{thinkingLevelName(level)}</span>
              </SelectMenuItem>
            ))}
          </SelectMenu>
          {sending
            ? (queue && (!inputEmpty || attachmentCount > 0)
                ? (
                    /* A run is streaming and there is something to send: the button
                       asks what "send" should mean here. The draft is never taken
                       away by pressing it — only by picking a row. */
                    <SendChoiceMenu
                      count={queue.count}
                      disabled={disabled || sendPending || compactionPending || recommendPending}
                      onEnqueue={queue.onEnqueue}
                      onInterruptAndSend={queue.onInterruptAndSend}
                      onOpenChange={queue.onChoiceOpenChange}
                      open={queue.choiceOpen}
                    />
                  )
                : (
                    <button
                      className="inline-flex size-7 items-center justify-center rounded-md bg-ink text-surface transition-colors hover:bg-ink-soft"
                      onClick={() => onAbort?.()}
                      type="button"
                      aria-label={queue && queue.count > 0 ? t("composer.stopAndSendQueue") : t("composer.stop")}
                      title={queue && queue.count > 0 ? t("composer.stopAndSendQueue") : t("composer.stop")}
                    >
                      <Square className="size-3 fill-current" />
                    </button>
                  ))
            : (
                <>
                  {/* A send is waiting for the compaction to finish (the
                      composer holds it; see `Composer`): the one thing that
                      needs saying, since the box still holds the words and the
                      button looks busy. */}
                  {sendHolding
                    ? (
                        <span
                          className="shrink-0 text-xs whitespace-nowrap text-ink-muted"
                          role="status"
                        >
                          {t("composer.sendAfterCompaction")}
                        </span>
                      )
                    : null}
                  {/* Compaction is not a reason to be disabled: a send clicked
                      while it runs is held by the composer and leaves when the
                      summary does, so the line explains a slow reply rather than
                      a dead button. Superseded by the hold's own line above. */}
                  {compactionPending && !sendHolding
                    ? (
                        <span
                          className="shrink-0 text-xs whitespace-nowrap text-ink-muted"
                          role="status"
                        >
                          {t("composer.compacting")}
                        </span>
                      )
                    : null}
                  {/* The recommendation wait: same reasoning as compaction,
                      with the spinner on the button itself. */}
                  {recommendPending
                    ? (
                        <span
                          className="shrink-0 text-xs whitespace-nowrap text-ink-muted"
                          role="status"
                        >
                          {t("composer.recommending")}
                        </span>
                      )
                    : null}
                  {/* The composer cannot send yet (the model catalogue is still
                      loading). Say so next to the button: a disabled button with
                      no explanation is indistinguishable from a broken one, and
                      the draft sitting in the box must not look unsendable for
                      no reason. */}
                  {preparing
                    ? (
                        <span
                          className="shrink-0 text-xs whitespace-nowrap text-ink-muted"
                          role="status"
                        >
                          {t("composer.preparing")}
                        </span>
                      )
                    : null}
                  {/* No model at all: nothing is on its way, so the row states
                      what pressing send does instead of pretending to wait for
                      a catalogue that will never arrive. */}
                  {sendBlocked && !preparing
                    ? (
                        <span
                          className="shrink-0 text-xs whitespace-nowrap text-ink-muted"
                          role="status"
                        >
                          {t("composer.needsModel")}
                        </span>
                      )
                    : null}
                  <button
                    className="inline-flex size-7 items-center justify-center rounded-md bg-accent-fill text-white transition-colors hover:bg-accent-fill-hover disabled:bg-accent-fill-disabled"
                    disabled={
                      (inputEmpty && attachmentCount === 0)
                      || disabled
                      || preparing
                      || sendPending
                      || recommendPending
                      || sendHolding
                    }
                    type="submit"
                    aria-busy={sendHolding}
                    aria-label={sendHolding
                      ? t("composer.sendAfterCompaction")
                      : recommendPending
                        ? t("composer.recommending")
                        : t("composer.send")}
                    title={sendHolding
                      ? t("composer.sendAfterCompaction")
                      : recommendPending
                        ? t("composer.recommending")
                        : preparing
                          ? t("composer.preparing")
                          : sendBlocked ? t("composer.needsModelHint") : t("composer.send")}
                  >
                    {recommendPending || sendHolding
                      ? <Loader2 className="size-3.5 animate-spin" />
                      : <ArrowUp className="size-3.5" />}
                  </button>
                </>
              )}
        </div>
      </div>
    </>
  );
}
