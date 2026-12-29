import type { MessageAttachment } from "@future-os/thread-projection";
import type { AgentModelOption } from "../../integrations/agent/agentClient";
import type { ApprovalTier } from "../../integrations/storage/appSettings";
import type { StoredWorkspace } from "../../integrations/storage/threadStore";
import type { ComposerDragState, ComposerSendPayload } from "./Composer";
import type { SessionMentionOption } from "./sessionMention";
import type { WorkspaceCreateRequest, WorkspaceFormMode } from "./useWorkspaceForm";
import {
  Check,
  ChevronDown,
  CircleCheck,
  Folder,
  FolderOpen,
  MessageSquare,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LeftPanelTitlebarToggle } from "../../components/layout/LeftPanelTitlebarToggle";
import { defaultAgentModelId } from "../../integrations/agent/agentClient";
import { cn } from "../../lib/cn";
import { errorMessage } from "../../lib/errors";
import { emitFutureEvent } from "../../lib/futureEvents";
import { useDismissableLayer } from "../../lib/useDismissableLayer";
import { startWindowDrag } from "../../lib/windowDrag";
import { installRecommendedSkill } from "../skills/installRecommendedSkill";
import { SkillGuideBanner } from "../skills/SkillGuideBanner";
import { fetchCoachPrompt } from "../skills/skillGuidePrompt";
import { Composer } from "./Composer";
import { AiDisclaimer } from "./composer/AiDisclaimer";
import { WorkspaceModal } from "./NewConversationWorkspaceForm";
import { useSkillRecommendation } from "./useSkillRecommendation";
import { useWorkspaceForm } from "./useWorkspaceForm";

export type ConversationMode = "workspace" | "chat";

export interface NewConversationStart {
  /** The app this conversation modifies in the shared apps workspace. */
  appId?: string;
  attachments?: MessageAttachment[];
  content: string;
  /**
   * The new-conversation composer's Computer Use switch was on, for the session
   * this first message creates. Absent leaves that session on its default (off).
   */
  computerUseEnabled?: boolean;
  multiAgentEnabled?: boolean;
  mode: ConversationMode;
  modelId: string;
  thinkingLevel: string;
  workspace?: {
    id?: string;
    label: string;
    path: string;
  };
}

interface NewConversationProps {
  initialWorkspaceForm?: WorkspaceFormMode;
  initialMode?: ConversationMode;
  initialWorkspaceId?: string | null;
  leftPanelExpanded: boolean;
  modelId: string;
  modelOptions: AgentModelOption[];
  modelsEmptyReason?: "no_models" | "all_disabled" | "needs_login";
  /**
   * Whether the shell's model probe is still unanswered.
   *
   * `false` with an empty catalogue is the state that used to be permanent: no
   * account and no provider of the user's own, so nothing was on its way and
   * the composer said "正在加载模型…" forever. Then the screen stops waiting and
   * asks for a model instead (`onNeedsModel`). `undefined` (callers that do not
   * report the probe, i.e. tests) keeps the old reading: an empty catalogue is
   * still loading.
   */
  modelsLoading?: boolean;
  /**
   * Pressing send with nothing to send it with. The shell opens the way out
   * (sign in, or configure a provider); the draft stays in the box.
   */
  onNeedsModel?: () => void;
  onModelChange: (modelId: string) => void;
  /** Open Settings → Models from the composer's picker footer. */
  onOpenModels?: () => void;
  /** One-time model-picker message (see `Composer.modelPickerHint`). */
  modelPickerHint?: { message: string } | null;
  onDismissModelPickerHint?: () => void;
  thinkingLevel: string;
  onThinkingLevelChange: (thinkingLevel: string) => void;
  approvalTier: ApprovalTier;
  onChangeApprovalTier: (value: ApprovalTier) => void;
  /**
   * May return a promise: the composer then keeps the draft until it resolves
   * (a failed thread creation must not wipe the composed first message).
   */
  onStart: (input: NewConversationStart) => void | Promise<void>;
  onAddWorkspace: (input: WorkspaceCreateRequest) => Promise<StoredWorkspace | null>;
  onToggleLeftPanel: () => void;
  /** The user closed the skill-guide banner; persisted via app settings. */
  skillGuideDismissed: boolean;
  onDismissSkillGuide: () => void;
  workspaces: StoredWorkspace[];
  /** First-turn skill recommendation toggle (appSettings.skillRecommend). */
  skillRecommend: boolean;
  /**
   * Conversations offered by the composer's `#` menu (see
   * `sessionMentionOptions`). The first message can reference another
   * conversation just like any later one, so this screen needs it too.
   */
  sessionMentions?: SessionMentionOption[];
  /** Future session status; recommendation requires an authenticated session. */
  futureSessionStatus: string;
  /** Future balance in credits; recommendation requires a positive balance. */
  futureBalance: number | null;
  /**
   * Whether the account holds a live token-plan subscription (`null` = unknown).
   * The composer greys out models the platform reserves for subscribers.
   */
  subscriptionActive?: boolean | null;
}

export function NewConversation({
  initialWorkspaceForm,
  initialMode,
  initialWorkspaceId,
  leftPanelExpanded,
  modelId,
  modelOptions,
  modelsEmptyReason,
  modelsLoading,
  onNeedsModel,
  onAddWorkspace,
  onModelChange,
  onOpenModels,
  modelPickerHint,
  onDismissModelPickerHint,
  thinkingLevel,
  onThinkingLevelChange,
  approvalTier,
  onChangeApprovalTier,
  onStart,
  onToggleLeftPanel,
  skillGuideDismissed,
  onDismissSkillGuide,
  workspaces,
  skillRecommend,
  sessionMentions,
  futureSessionStatus,
  futureBalance,
  subscriptionActive,
}: NewConversationProps) {
  const { t } = useTranslation("agent");
  const workspaceOptions = useMemo(
    () =>
      workspaces.map(workspace => ({
        id: workspace.id,
        label: workspace.name,
        path: workspace.path,
      })),
    [workspaces],
  );
  const initialWorkspace = workspaceOptions.find(workspace => workspace.id === initialWorkspaceId);
  const [mode, setMode] = useState<ConversationMode>(
    initialMode ?? (initialWorkspace ? "workspace" : workspaceOptions.length > 0 ? "workspace" : "chat"),
  );
  const [workspaceMenuOpen, setWorkspaceMenuOpen] = useState(false);
  const [selectedWorkspace, setSelectedWorkspace] = useState(initialWorkspace?.id ?? workspaceOptions[0]?.id ?? "");
  // The composer + quick-start footer form one card; the composer reports the
  // drag verdict so the ring wraps the whole card, not just its top half.
  const [dragState, setDragState] = useState<ComposerDragState>(null);
  // Computer Use opt-in for the session the first message creates. The screen
  // has no agent session yet, so the composer's switch edits this draft and the
  // first send carries it (`NewConversationStart.computerUseEnabled`). A fresh
  // screen starts opted out, like a new session does.
  const [multiAgentEnabled, setMultiAgentEnabled] = useState(false);
  const [computerUseEnabled, setComputerUseEnabled] = useState(false);
  const workspaceForm = useWorkspaceForm({
    initialWorkspaceForm,
    workspaces,
    onAddWorkspace,
    onSelectWorkspace: setSelectedWorkspace,
    onModeChange: setMode,
    onCloseMenu: () => setWorkspaceMenuOpen(false),
  });
  const workspaceMenuRef = useDismissableLayer<HTMLDivElement>({
    enabled: workspaceMenuOpen,
    onDismiss: () => setWorkspaceMenuOpen(false),
  });

  const activeWorkspace
    = workspaceOptions.find(workspace => workspace.id === selectedWorkspace) ?? workspaceOptions[0];
  const inWorkspace = mode === "workspace" && Boolean(activeWorkspace);

  useEffect(() => {
    const first = workspaceOptions[0];
    if (!first || activeWorkspace?.id === selectedWorkspace)
      return;

    setSelectedWorkspace(first.id);
  }, [activeWorkspace, selectedWorkspace, workspaceOptions]);

  // Adopt the caller-requested workspace exactly once (when it appears in the
  // options, which may lag the mount). Without the ref guard this effect
  // re-fires whenever `workspaceOptions` changes identity — AppShell re-renders
  // at least every run-status poll tick — and would snap a user-chosen
  // mode/workspace back to the initial one mid-composition.
  const adoptedInitialWorkspaceRef = useRef(false);
  useEffect(() => {
    if (!initialWorkspaceId || adoptedInitialWorkspaceRef.current)
      return;
    const workspace = workspaceOptions.find(item => item.id === initialWorkspaceId);
    if (!workspace)
      return;

    adoptedInitialWorkspaceRef.current = true;
    setSelectedWorkspace(workspace.id);
    setMode("workspace");
  }, [initialWorkspaceId, workspaceOptions]);

  // The model catalog decides what a send would carry. Until it lands the
  // initial modelId is empty and a send would fall back to the agent default
  // (v4-flash), so submission is held — but the *editor* stays usable: typing
  // the first message while the list loads is normal, and a locked editor drops
  // those keystrokes without a trace (see Composer's `preparing`).
  //
  // Only an unanswered probe is "loading". Once the probe has answered with an
  // empty catalogue (no account, no provider), nothing is coming on its own, so
  // holding the send button with a loading label told the reader to wait for a
  // catalogue that would never arrive. That case asks for a model instead.
  const catalogLoading = modelOptions.length === 0 && modelsLoading !== false;
  const needsModel = modelOptions.length === 0 && !catalogLoading;
  const [guideStarting, setGuideStarting] = useState(false);
  // Inline "tutorial entry hidden" notice shown in the banner's slot for a
  // few seconds after the user dismisses it (a top toast would sit far away
  // from the click and go unnoticed).
  const [guideDismissNotice, setGuideDismissNotice] = useState(false);
  useEffect(() => {
    if (!guideDismissNotice)
      return;
    const timer = window.setTimeout(setGuideDismissNotice, 4000, false);
    return () => window.clearTimeout(timer);
  }, [guideDismissNotice]);

  // "Start learning" → fetch the platform coach prompt, then create a real
  // chat session whose first message is the prompt (auto-sent by the existing
  // new-conversation flow). A fetch failure toasts and never creates a thread.
  async function handleStartGuide() {
    if (catalogLoading || guideStarting)
      return;
    if (needsModel) {
      onNeedsModel?.();
      return;
    }
    setGuideStarting(true);
    let prompt: string;
    try {
      prompt = await fetchCoachPrompt();
    }
    catch (error) {
      emitFutureEvent("toast", {
        message: t("skillGuide.loadFailed", { message: errorMessage(error) }),
        tone: "error",
      });
      setGuideStarting(false);
      return;
    }
    try {
      await onStart({
        content: prompt,
        mode: "chat",
        modelId: modelId || defaultAgentModelId,
        thinkingLevel,
      });
    }
    catch {
      // startNewConversation already surfaced a toast; keep the banner usable.
    }
    finally {
      setGuideStarting(false);
    }
  }

  function handleDismissGuide() {
    onDismissSkillGuide();
    setGuideDismissNotice(true);
    // Pulse the left-rail Skills entry so the notice's "reopen from the
    // Skills page" hint visibly points there.
    emitFutureEvent("skill-guide-dismissed", undefined);
  }

  // Skill recommendation on the message being sent: the client owns all
  // trigger rules; the agent only answers suggest_skill.
  const recommendation = useSkillRecommendation({
    enabled: skillRecommend,
    sessionStatus: futureSessionStatus,
    balance: futureBalance,
  });

  // Install the recommended skill at its latest catalogue version, then let the
  // composer append `/name` and send. Resolve false to leave the card up.
  const installRecommended = useCallback(
    (card: { name: string; description: string }) => installRecommendedSkill(card.name),
    [],
  );

  function handleSend({ attachments, content }: ComposerSendPayload) {
    // The composer refuses to submit while `preparing` (the same
    // `catalogLoading`) and hands a click with no model to `onNeedsModel`, so
    // neither branch is reachable from the UI. Keep both: a future call site
    // must not send with the wrong model, nor with none at all.
    if (catalogLoading || needsModel)
      return;
    // Return onStart's promise so the composer clears only after the thread is
    // actually created (see ComposerProps.onSend).
    const modes = {
      ...(multiAgentEnabled ? { multiAgentEnabled: true } : {}),
      ...(computerUseEnabled ? { computerUseEnabled: true } : {}),
    };
    if (mode === "workspace" && activeWorkspace) {
      return onStart({
        attachments,
        content,
        ...modes,
        mode,
        modelId: modelId || defaultAgentModelId,
        thinkingLevel,
        workspace: activeWorkspace,
      });
    }

    return onStart({
      attachments,
      content,
      ...modes,
      mode: "chat",
      modelId: modelId || defaultAgentModelId,
      thinkingLevel,
    });
  }

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden bg-surface">
      <header
        className="flex h-12 shrink-0 select-none items-center justify-between border-b border-line-soft/40 px-4"
        onMouseDown={startWindowDrag}
      >
        <div className="flex min-w-0 flex-1 items-center" data-tauri-drag-region>
          <LeftPanelTitlebarToggle
            expanded={leftPanelExpanded}
            onToggle={onToggleLeftPanel}
          />
          <div className="min-w-0 flex-1">
            <div className="truncate text-sm font-semibold text-ink">{t("newConversation.headerTitle")}</div>
            <div className="truncate text-xs text-ink-muted">
              {mode === "workspace" && activeWorkspace ? activeWorkspace.label : t("newConversation.chatSubtitle")}
            </div>
          </div>
        </div>
      </header>
      <div className="flex min-h-0 flex-1 flex-col overflow-auto px-6 py-8">
        <div className="m-auto flex w-full max-w-3xl shrink-0 flex-col items-center">
          <h1 className="mb-6 text-center text-3xl font-semibold tracking-tight text-ink">{t("newConversation.welcome")}</h1>
          <div
            className={cn(
              "w-full rounded-xl border border-line bg-surface shadow-panel",
              dragState === "accept" && "ring-2 ring-focus",
              dragState === "reject" && "ring-2 ring-danger-line",
            )}
          >
            <Composer
              portalModelMenu
              className="w-full rounded-t-xl rounded-b-none border-0 bg-surface shadow-none"
              onDragStateChange={setDragState}
              modelId={modelId}
              sessionMentions={sessionMentions}
              modelOptions={modelOptions}
              modelsEmptyReason={modelsEmptyReason}
              onModelChange={onModelChange}
              onOpenModels={onOpenModels}
              modelPickerHint={modelPickerHint}
              onDismissModelPickerHint={onDismissModelPickerHint}
              thinkingLevel={thinkingLevel}
              onThinkingLevelChange={onThinkingLevelChange}
              approvalTier={approvalTier}
              futureSessionStatus={futureSessionStatus}
              subscriptionActive={subscriptionActive}
              onChangeApprovalTier={onChangeApprovalTier}
              draftComputerUse={{
                multiAgentEnabled,
                onMultiAgentChange: setMultiAgentEnabled,
                enabled: computerUseEnabled,
                onChange: setComputerUseEnabled,
              }}
              onSend={handleSend}
              preparing={catalogLoading}
              sendBlocked={needsModel}
              onSendBlocked={onNeedsModel}
              skillRecommendation={{
                card: recommendation.state.recommendation,
                onEvaluate: recommendation.evaluate,
                onInstall: installRecommended,
                onDismiss: recommendation.dismiss,
              }}
              placeholder={t("newConversation.placeholder")}
              workspaceId={mode === "workspace" ? activeWorkspace?.id : null}
              draftKey="new"
            />
            {/* The chosen side paints `surface-selected`, not `surface`. The
                track under it is `surface-subtle/80`, and in the dark rendition
                `surface` is 1.05:1 against that track — the chip read as
                unpainted, so the toggle looked like two labels. The tinted token
                carries the palette's own accent (20% in dark, 14% in light), so
                the same class marks the chosen side in every palette. */}
            <div className="relative flex flex-wrap items-center gap-1.5 rounded-b-xl border-t border-line-soft bg-surface-subtle/80 p-2">
              <div className="relative" ref={workspaceMenuRef}>
                <button
                  className={cn(
                    "inline-flex h-8 max-w-64 items-center gap-2 rounded-md px-2.5 text-sm font-medium transition-colors",
                    inWorkspace
                      ? "bg-surface-selected text-ink shadow-xs"
                      : "text-ink-soft hover:bg-surface/70 hover:text-ink",
                  )}
                  aria-expanded={workspaceMenuOpen}
                  aria-pressed={inWorkspace}
                  onClick={() => setWorkspaceMenuOpen(open => !open)}
                  title={activeWorkspace?.label ?? t("newConversation.workspace")}
                  type="button"
                >
                  <Folder className="size-4 shrink-0" />
                  <span className="truncate">{activeWorkspace?.label ?? t("newConversation.workspace")}</span>
                  <ChevronDown aria-hidden className="size-3.5 shrink-0 text-ink-soft" />
                </button>
                {workspaceMenuOpen
                  ? (
                      <div className="absolute bottom-full left-0 z-30 mb-1.5 w-80 rounded-lg border border-line-soft bg-surface p-1.5 shadow-panel">
                        <div className="max-h-36 space-y-0.5 overflow-auto">
                          {workspaceOptions.length === 0
                            ? (
                                <div className="p-2 text-sm text-ink-muted">{t("newConversation.noWorkspaces")}</div>
                              )
                            : null}
                          {workspaceOptions.map(workspace => (
                            <button
                              key={workspace.id}
                              aria-pressed={inWorkspace && activeWorkspace?.id === workspace.id}
                              title={workspace.path}
                              className="flex h-11 w-full items-center gap-2 rounded-md px-2 text-left transition-colors hover:bg-surface-subtle"
                              onClick={() => {
                                setSelectedWorkspace(workspace.id);
                                setMode("workspace");
                                setWorkspaceMenuOpen(false);
                              }}
                              type="button"
                            >
                              <Folder className="size-4 shrink-0 text-ink-soft" />
                              <span className="min-w-0 flex-1">
                                <span className="block truncate text-sm font-medium text-ink">{workspace.label}</span>
                                <span className="block truncate text-xs text-ink-muted">{workspace.path}</span>
                              </span>
                              {inWorkspace && activeWorkspace?.id === workspace.id ? <Check className="size-4 text-ink-soft" /> : null}
                            </button>
                          ))}
                        </div>
                        <div className="mt-1 space-y-0.5 border-t border-line-soft pt-1">
                          <button
                            className="flex h-8 w-full items-center gap-2 rounded-md px-2 text-sm font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink"
                            onClick={workspaceForm.begin}
                            type="button"
                          >
                            <FolderOpen className="size-3.5" />
                            <span>{t("newConversation.openExisting")}</span>
                          </button>
                          <button
                            className="flex h-8 w-full items-center gap-2 rounded-md px-2 text-sm font-medium text-ink-soft transition-colors hover:bg-surface-subtle hover:text-ink"
                            onClick={() => {
                              setMode("chat");
                              setWorkspaceMenuOpen(false);
                            }}
                            type="button"
                          >
                            <MessageSquare className="size-3.5" />
                            <span>{t("newConversation.chat")}</span>
                          </button>
                        </div>
                      </div>
                    )
                  : null}
              </div>
              <button
                aria-pressed={!inWorkspace}
                className={cn(
                  "inline-flex h-8 items-center gap-2 rounded-md px-3 text-sm font-medium transition-colors",
                  !inWorkspace
                    ? "bg-surface-selected text-ink shadow-xs"
                    : "text-ink-soft hover:bg-surface/70 hover:text-ink",
                )}
                onClick={() => {
                  setMode("chat");
                  setWorkspaceMenuOpen(false);
                }}
                type="button"
              >
                <MessageSquare className="size-4" />
                <span>{t("newConversation.chat")}</span>
              </button>
              <div className="min-w-56 flex-1 px-1 text-xs leading-5 text-ink-muted">
                {mode === "workspace" && activeWorkspace
                  ? t("newConversation.workspaceHint")
                  : t("newConversation.chatHint")}
              </div>
            </div>
          </div>
          <div className="mt-5 flex flex-wrap justify-center gap-x-5 gap-y-2 text-xs text-ink-soft">
            {inWorkspace && <ShortcutHint shortcut="@" label={t("newConversation.files")} />}
            <ShortcutHint shortcut="/" label={t("newConversation.skills")} />
            {Boolean(sessionMentions?.length) && <ShortcutHint shortcut="#" label={t("newConversation.sessions")} />}
          </div>
          {skillGuideDismissed
            ? (guideDismissNotice
                ? (
                    <div className="mt-3 flex w-full max-w-3xl items-center gap-2 rounded-lg border border-success-line bg-success-soft px-4 py-2.5">
                      <CircleCheck className="size-4 shrink-0 text-success" />
                      <span className="text-sm font-medium text-ink">{t("skillGuide.dismissed")}</span>
                    </div>
                  )
                : null)
            : (
                <SkillGuideBanner
                  starting={guideStarting}
                  onDismiss={handleDismissGuide}
                  onStart={() => void handleStartGuide()}
                />
              )}
        </div>
        <AiDisclaimer className="mt-6 shrink-0" />
      </div>
      {workspaceForm.mode
        ? (
            <WorkspaceModal
              creating={workspaceForm.creating}
              error={workspaceForm.error}
              notice={workspaceForm.notice}
              displayName={workspaceForm.displayName}
              path={workspaceForm.path}
              onCancel={workspaceForm.cancel}
              onDisplayNameChange={workspaceForm.setDisplayName}
              onPickFolder={() => void workspaceForm.pickFolder()}
              onSubmit={workspaceForm.submit}
            />
          )
        : null}
    </div>
  );
}

function ShortcutHint({ shortcut, label }: { shortcut: string; label: string }) {
  return (
    <span className="inline-flex items-center gap-1.5">
      <kbd className="inline-flex size-5 items-center justify-center rounded border border-line bg-surface-subtle font-mono text-xs text-ink">{shortcut}</kbd>
      {label}
    </span>
  );
}
