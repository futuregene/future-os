import type { AgentModelOption } from "../../../integrations/agent/agentClient";
import type { ApprovalTier } from "../../../integrations/storage/appSettings";
import type { StoredThread } from "../../../integrations/storage/threadStore";
import { useEffect, useRef, useState } from "react";
import i18n from "../../../i18n";
import { defaultThinkingLevel, modelKey, modelOption, modelThinkingLevel, normalizeThinkingLevel, readLastUsedThinkingLevel, rememberLastUsedModel, rememberLastUsedThinkingLevel, resolveInitialModelId, resolveInitialThinkingLevel, resolveThinkingLevel } from "../../../integrations/agent/agentClient";
import { updateCachedAgentState, useCachedAgentState } from "../../../integrations/agent/agentStateCache";
import { isApprovalTier } from "../../../integrations/storage/appSettings";
import { updateThreadModel, updateThreadThinkingLevel } from "../../../integrations/storage/threadStore";
import { errorMessage } from "../../../lib/errors";
import { emitFutureEvent } from "../../../lib/futureEvents";

interface UseModelSelectionParams {
  activeThread: StoredThread | null;
  selectedModelId: string;
  setSelectedModelId: (modelId: string) => void;
  modelOptions: AgentModelOption[];
  visibleModelOptions: AgentModelOption[];
  refreshStore: (nextActiveThreadId?: string) => Promise<void>;
}

export interface ModelSelection {
  selectedThinkingLevel: string;
  /**
   * Why the composer's model picker is empty: nothing loaded vs. everything the
   * user disabled. Only meaningful when the visible set is empty.
   */
  modelsEmptyReason: "no_models" | "all_disabled" | undefined;
  /** Active thread's model, falling back to the default pick when unavailable. */
  activeThreadModelId: string;
  /** Active thread's thinking level, or the draft selection when no thread. */
  activeThinkingLevel: string;
  /** Active-thread model change: persists model + its default thinking level. */
  changeModel: (modelId: string) => Promise<void>;
  /** Draft (no thread yet) model change: updates the local selection only. */
  changeDraftModel: (modelId: string) => void;
  /** Draft (no thread yet) thinking-level change: local selection only. */
  changeDraftThinkingLevel: (thinkingLevel: string) => void;
  /** Thinking-level change: persists it when a thread is active. */
  changeThinkingLevel: (thinkingLevel: string) => Promise<void>;
  /**
   * The approval tier this session runs in, as the agent reports it.
   *
   * Read-only on purpose: this is the tier the gate actually enforces, so the
   * composer must not "correct" it — writing the app-wide default onto the
   * session belongs to the approval flow, not to rendering.
   *
   * Undefined when the session never chose one (`get_state` omits it), when the
   * agent is too old to report it, or before the first state read lands.
   */
  sessionApprovalTier: ApprovalTier | undefined;
  /** Prime the selection to a just-created thread's model + thinking level. */
  syncSelection: (modelId: string, thinkingLevel: string) => void;
}

function thinkingLevelForModel(modelId: string, modelOptions: AgentModelOption[]) {
  return normalizeThinkingLevel(modelThinkingLevel(modelId, modelOptions));
}

/**
 * Owns the model + thinking-level selection. When no thread is active the
 * selection is a draft (used by the new-conversation flow); the draft thinking
 * level follows the selected model's default. When a thread is active, changes
 * persist to it and refresh the store.
 */
export function useModelSelection({
  activeThread,
  selectedModelId,
  setSelectedModelId,
  modelOptions,
  visibleModelOptions,
  refreshStore,
}: UseModelSelectionParams): ModelSelection {
  const [selectedThinkingLevel, setSelectedThinkingLevel] = useState(() => readLastUsedThinkingLevel() ?? defaultThinkingLevel);
  const draftThinkingModelRef = useRef("");

  // Why the composer's model picker is empty: nothing loaded vs. everything the
  // user disabled. Only meaningful when the visible set is empty.
  const modelsEmptyReason: "no_models" | "all_disabled" | undefined
    = visibleModelOptions.length > 0
      ? undefined
      : modelOptions.length > 0
        ? "all_disabled"
        : "no_models";
  // Visibility limits new choices, not the identity of an existing session.
  // Reactive read: a background prefetch re-renders us the moment it lands, so
  // switching to an old thread doesn't briefly show the model default.
  const agentState = useCachedAgentState(activeThread?.id);
  const sessionApprovalTier = isApprovalTier(agentState?.sandboxTier)
    ? agentState.sandboxTier
    : undefined;
  const sessionModel = agentState?.model;
  const activeThreadModel = sessionModel
    ? modelOption(sessionModel, modelOptions)
    : modelOption(selectedModelId, visibleModelOptions);
  const activeThreadModelId = activeThreadModel
    ? modelKey(activeThreadModel)
    : resolveInitialModelId(visibleModelOptions);
  // A stored level the model no longer offers (picked on another model, or a
  // leftover from before the model narrowed its list) is displayed as the
  // model's own starting level — the running agent clamps it the same way.
  const effectiveDraftThinkingLevel = resolveThinkingLevel(selectedThinkingLevel, selectedModelId, visibleModelOptions);
  const activeThinkingLevel = activeThread
    ? resolveThinkingLevel(
        agentState?.thinkingLevel ?? modelThinkingLevel(activeThreadModelId, modelOptions),
        activeThreadModelId,
        modelOptions,
      )
    : effectiveDraftThinkingLevel;

  useEffect(() => {
    if (activeThread || draftThinkingModelRef.current === selectedModelId)
      return;

    draftThinkingModelRef.current = selectedModelId;
    // Restore the last user-picked level on the initial draft resolution; an
    // explicit model switch (changeDraftModel) sets the ref first, so this
    // effect early-returns there and the new model's default wins instead.
    setSelectedThinkingLevel(resolveInitialThinkingLevel(selectedModelId, visibleModelOptions));
  }, [activeThread, selectedModelId, visibleModelOptions]);

  async function changeModel(modelId: string) {
    setSelectedModelId(modelId);
    rememberLastUsedModel(modelId);
    // Follow the new model's default thinking level (same as the draft flow), so
    // switching models can't leave a thread on a level the model doesn't fit.
    const nextLevel = thinkingLevelForModel(modelId, visibleModelOptions);
    setSelectedThinkingLevel(nextLevel);
    draftThinkingModelRef.current = modelId;
    if (!activeThread)
      return;

    try {
      await updateThreadModel({
        threadId: activeThread.id,
        modelId,
      });
      await updateThreadThinkingLevel({
        threadId: activeThread.id,
        thinkingLevel: nextLevel,
      });
      updateCachedAgentState(activeThread.id, { model: modelId, thinkingLevel: nextLevel });
      await refreshStore(activeThread.id);
    }
    catch (error) {
      await reconcileAfterFailure(error, activeThread.id);
    }
  }

  function changeDraftModel(modelId: string) {
    setSelectedModelId(modelId);
    rememberLastUsedModel(modelId);
    setSelectedThinkingLevel(thinkingLevelForModel(modelId, visibleModelOptions));
    draftThinkingModelRef.current = modelId;
  }

  // Draft counterpart of changeThinkingLevel. The new-chat screen is shown
  // while `activeThread` may STILL point at the previous conversation
  // (centerMode flips independently of activeThreadId), so wiring it to
  // changeThinkingLevel would persist the draft pick into that thread's
  // cache AND its agent session. Draft changes must stay local.
  function changeDraftThinkingLevel(thinkingLevel: string) {
    const nextLevel = normalizeThinkingLevel(thinkingLevel);
    setSelectedThinkingLevel(nextLevel);
    rememberLastUsedThinkingLevel(nextLevel);
  }

  async function changeThinkingLevel(thinkingLevel: string) {
    const nextLevel = normalizeThinkingLevel(thinkingLevel);
    setSelectedThinkingLevel(nextLevel);
    rememberLastUsedThinkingLevel(nextLevel);
    if (!activeThread)
      return;

    updateCachedAgentState(activeThread.id, { thinkingLevel: nextLevel });
    try {
      await updateThreadThinkingLevel({
        threadId: activeThread.id,
        thinkingLevel: nextLevel,
      });
      await refreshStore(activeThread.id);
    }
    catch (error) {
      await reconcileAfterFailure(error, activeThread.id);
    }
  }

  // A persist failed after the optimistic local update: toast, then reload the
  // store so the derived active-thread model/level revert to the stored value
  // (and so the rejection never bubbles up as an unhandled promise rejection).
  async function reconcileAfterFailure(error: unknown, threadId: string) {
    emitFutureEvent("toast", {
      message: i18n.t("layout:model.updateFailed", { message: errorMessage(error) }),
      tone: "error",
    });
    await refreshStore(threadId).catch(() => {});
  }

  function syncSelection(modelId: string, thinkingLevel: string) {
    setSelectedModelId(modelId);
    setSelectedThinkingLevel(normalizeThinkingLevel(thinkingLevel));
    draftThinkingModelRef.current = modelId;
  }

  return {
    selectedThinkingLevel: effectiveDraftThinkingLevel,
    modelsEmptyReason,
    activeThreadModelId,
    activeThinkingLevel,
    changeModel,
    changeDraftModel,
    changeDraftThinkingLevel,
    changeThinkingLevel,
    sessionApprovalTier,
    syncSelection,
  };
}
