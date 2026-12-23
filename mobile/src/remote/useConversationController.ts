import { eventPayload , asToolKind, normalizeArgs, targetFromArgs } from "@future-os/thread-projection";
import type { Dispatch, MutableRefObject, SetStateAction } from "react";
import { useCallback, useRef, useState } from "react";
import type { RemoteClient } from "./client";
import { randomId } from "./codec";
import {
  cachedPreviewForAttachment,
  downloadPrepared,
  prepareDownload,
  rememberPreparedPreview,
  TransferCancelledError,
} from "./files";
import type { SyncEngine } from "@future-os/remote-client/syncEngine";
import { requestReadPage } from "@future-os/remote-client/readPages";
import { readExchangeEntries } from "./timeline/historyPaging";
import { loadLastModel, loadLastThinking, saveLastModel, saveLastThinking } from "./storage";
import { markApprovalDecision, timelineFromEntries } from "@future-os/remote-client/timeline";
import { DEFAULT_THINKING_LEVEL, modelProviderFromReference, modelReference, resolveModelReference, resolveModelThinkingLevel } from "./types";
import type {
  AvailableSkill,
  DownloadInfo,
  GitCommitDetail,
  GitGraphListing,
  GitRepoProbe,
  HistoryAttachment,
  TimelineSegment,
  RemoteModel,
  RemoteSessionState,
  RemoteSessionUsage,
  RemoteSkill,
  SessionFileListing,
  StreamEvent,
  ThinkingLevel,
} from "./types";

/** The platform catalogue's zh text, fetched once per connection. Installed
 * skills carry name_zh/description_zh only when their frontmatter has them
 * (builtins do not), so a Chinese UI falls back to this — and the `/` menu
 * opens often enough that it must not wait on the platform every time. */
const skillCatalogues = new WeakMap<RemoteClient, Promise<AvailableSkill[]>>();
function skillCatalogue(client: RemoteClient): Promise<AvailableSkill[]> {
  let catalogue = skillCatalogues.get(client);
  if (!catalogue) {
    // Best-effort: offline, or an old desktop without the command, only costs
    // the localization.
    catalogue = requestReadPage<{ skills: AvailableSkill[] }>(
      client, { type: "list_available_skills" }, "settings",
    ).then(response => Array.isArray(response.data.skills) ? response.data.skills : [])
      .catch(() => []);
    skillCatalogues.set(client, catalogue);
  }
  return catalogue;
}

interface ConversationControllerOptions {
  clientRef: MutableRefObject<RemoteClient | null>;
  selectedRef: MutableRefObject<string>;
  syncEngineRef: MutableRefObject<SyncEngine | null>;
  conversationEpochRef: MutableRefObject<number>;
  models: RemoteModel[];
  setSelectedSessionId: Dispatch<SetStateAction<string>>;
  setDraft: Dispatch<SetStateAction<boolean>>;
  setDraftMode: Dispatch<SetStateAction<"chat" | "workspace">>;
  setDraftWorkspaceId: Dispatch<SetStateAction<string>>;
  setUnreadSessions: Dispatch<SetStateAction<Set<string>>>;
  setApprovalTierState: Dispatch<SetStateAction<string>>;
  ensureDraftTimeline(): void;
  prepareTimelineOpen(sessionId: string): void;
  recordError(error: unknown): void;
  removeSession(sessionId: string, threadId: string): Promise<boolean>;
  removeWorkspace(workspaceId: string, scope?: "active" | "archived"): Promise<boolean>;
  /** Re-read the session catalogue so a just-forked child is selectable. */
  refreshSessions(): Promise<void>;
  closeConversation(): void;
}

export function useConversationController({
  clientRef,
  selectedRef,
  syncEngineRef,
  conversationEpochRef,
  models,
  setSelectedSessionId,
  setDraft,
  setDraftMode,
  setDraftWorkspaceId,
  setUnreadSessions,
  setApprovalTierState,
  ensureDraftTimeline,
  prepareTimelineOpen,
  recordError,
  removeSession,
  removeWorkspace,
  refreshSessions,
  closeConversation,
}: ConversationControllerOptions) {
  const [modelId, setModelId] = useState("");
  const [draftPersistent, setDraftPersistent] = useState(false);
  const [thinkingLevel, setThinkingLevelState] = useState<ThinkingLevel>(DEFAULT_THINKING_LEVEL);
  // Session token usage + amount, refreshed by every get_state read (open,
  // run settle, reconnect). Null until the first read for this session.
  const [sessionUsage, setSessionUsage] = useState<RemoteSessionUsage | null>(null);
  const [openingSession, setOpeningSession] = useState(false);
  const settingsRevision = useRef(0);
  /**
   * Targets already fetched for lean history rows, keyed by
   * `session\u0000run\u0000call`. One conversation's worth of user-opened rows,
   * so it is bounded by taps rather than by history size.
   */
  const toolTargetsRef = useRef(new Map<string, string | null>());
  /**
   * Reasoning bodies already fetched for lean rows, keyed by
   * `session\u0000run\u0000index`. Like the tool targets above, one
   * conversation's worth of rows the reader actually opened.
   */
  const reasoningBodiesRef = useRef(new Map<string, string | null>());
  /** Process segments already expanded from folded history, keyed by session + ordinal range. */
  const processBodiesRef = useRef(new Map<string, TimelineSegment[]>());
  /**
   * One idempotency key belongs to one fork intent (a parent session + source
   * entry), not permanently to that point: it survives failed retries so a
   * lost reply cannot create a second child, then is released on success so the
   * user may deliberately branch from the same message again later.
   */
  const pendingForkRequestsRef = useRef(new Map<string, string>());

  const applySessionSettings = useCallback((sessionId: string, state: Pick<RemoteSessionState, "model" | "thinkingLevel" | "usage">) => {
    if (!sessionId || sessionId !== selectedRef.current) return;
    settingsRevision.current += 1;
    if (typeof state.model === "string") setModelId(state.model);
    if (state.thinkingLevel !== undefined) setThinkingLevelState(state.thinkingLevel);
    if (state.usage !== undefined) setSessionUsage(state.usage ?? null);
  }, [selectedRef]);

  const handleSessionSettingsEvent = useCallback((event: StreamEvent, sessionId: string) => {
    if (event.type !== "model_changed" && event.type !== "thinking_level_changed") return;
    try {
      const data: unknown = eventPayload(event, event.data);
      if (!data || typeof data !== "object") return;
      if (event.type === "model_changed" && "model" in data && typeof data.model === "string") {
        applySessionSettings(sessionId, { model: data.model });
      } else if ("level" in data && typeof data.level === "string" && data.level.trim()) {
        // The host declares the levels it accepts, so any non-empty value is a
        // level it may legitimately run at (`default`, `max`, a provider token).
        applySessionSettings(sessionId, { thinkingLevel: data.level });
      }
    } catch { /* Ignore malformed notifications; the next state read recovers. */ }
  }, [applySessionSettings]);

  /**
   * Re-read the open conversation's state.
   *
   * The amount is only as fresh as the last `get_state` (open, run settle,
   * reconnect), so a session that spent tokens while this phone was idle — or
   * whose settle event was missed — would otherwise show the old figure. Called
   * when the amount is about to be shown, where being right matters. Failures
   * are swallowed: the previously known figures stay on screen.
   */
  const refreshSessionUsage = useCallback(async () => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    if (!client || !sessionId) return;
    try {
      const { data } = await client.requestRetry<RemoteSessionState>(
        { type: "get_state", sessionId },
        sessionId,
      );
      applySessionSettings(sessionId, { usage: data.usage });
    } catch { /* Keep the last known figures rather than blanking the sheet. */ }
  }, [applySessionSettings, clientRef, selectedRef]);

  const selectSession = useCallback(
    async (sessionId: string) => {
      const client = clientRef.current;
      if (!client) return;
      setOpeningSession(true);
      const epoch = ++conversationEpochRef.current;
      const isCurrent = () => conversationEpochRef.current === epoch
        && selectedRef.current === sessionId && clientRef.current === client;
      prepareTimelineOpen(sessionId);
      setSelectedSessionId(sessionId);
      selectedRef.current = sessionId;
      client.setVisibleSession?.(sessionId);
      setDraft(false);
      setUnreadSessions(previous => {
        if (!previous.has(sessionId)) return previous;
        const next = new Set(previous);
        next.delete(sessionId);
        return next;
      });
      const revision = settingsRevision.current;
      try {
        const engine = syncEngineRef.current;
        const state = engine
          ? await engine.open(sessionId)
          : (await client.requestRetry<RemoteSessionState>({ type: "get_state", sessionId }, sessionId)).data;
        if (!isCurrent() || settingsRevision.current !== revision) return;
        const currentModel = state.model ?? "";
        // A stored reference the catalogue names can be upgraded to the exact
        // catalogue key (which keeps the right provider when two expose one id);
        // one it does not name stays as the session reported it, since a guess
        // here would change the endpoint behind the conversation.
        const matchingModel = resolveModelReference(currentModel, models);
        setModelId(matchingModel ? modelReference(matchingModel) : currentModel);
        setThinkingLevelState(state.thinkingLevel ?? DEFAULT_THINKING_LEVEL);
        // A conversation opened from the list shows its running amount right
        // away, before any stream event arrives.
        setSessionUsage(state.usage ?? null);
      } catch (nextError) {
        if (isCurrent()) recordError(nextError);
      } finally {
        if (isCurrent()) setOpeningSession(false);
      }
      // The engine's history request includes attachments. An extra hydration
      // here doubled history reads on warm opens and raced the paging cursor.
    },
    [
      clientRef,
      conversationEpochRef,
      models,
      prepareTimelineOpen,
      recordError,
      selectedRef,
      setDraft,
      setSelectedSessionId,
      setUnreadSessions,
      syncEngineRef,
    ],
  );

  const newConversation = useCallback(
    async (mode: "chat" | "workspace" = "chat", workspaceId = "") => {
      const epoch = ++conversationEpochRef.current;
      setOpeningSession(false);
      setSelectedSessionId("");
      selectedRef.current = "";
      setDraft(true);
      setDraftPersistent(false);
      setDraftMode(mode);
      setDraftWorkspaceId(workspaceId);
      ensureDraftTimeline();
      const [lastModel, lastThinking] = await Promise.all([loadLastModel(), loadLastThinking()]);
      if (conversationEpochRef.current !== epoch || selectedRef.current !== "") return;
      const defaultOption = models.find(model => model.isDefault);
      const defaultModel =
        (lastModel && models.some(model => modelReference(model) === lastModel)
          ? lastModel
          : null) ??
        (defaultOption ? modelReference(defaultOption) : null) ??
        (models[0] ? modelReference(models[0]) : "");
      setModelId(defaultModel);
      const remembered = lastThinking ?? DEFAULT_THINKING_LEVEL;
      setThinkingLevelState(
        resolveModelThinkingLevel(remembered, models.find(model => modelReference(model) === defaultModel))
          ?? remembered,
      );
    },
    [
      conversationEpochRef,
      ensureDraftTimeline,
      models,
      selectedRef,
      setDraft,
      setDraftMode,
      setDraftWorkspaceId,
      setSelectedSessionId,
    ],
  );

  const listSkills = useCallback(async () => {
    const client = clientRef.current;
    const epoch = conversationEpochRef.current;
    if (!client) throw new Error("skills_not_connected");
    const [response, catalogue] = await Promise.all([
      client.request<{ skills: RemoteSkill[] }>({ type: "list_skills" }),
      skillCatalogue(client),
    ]);
    if (clientRef.current !== client || conversationEpochRef.current !== epoch) {
      throw new Error("skills_context_changed");
    }
    if (!Array.isArray(response.data.skills)) throw new Error("skills_invalid_response");
    const zhById = new Map(catalogue.map(entry => [entry.id, entry]));
    return response.data.skills.map(skill => {
      const zh = zhById.get(skill.name);
      if (!zh || (skill.nameZh && skill.descriptionZh)) return skill;
      return {
        ...skill,
        nameZh: skill.nameZh || zh.nameZh || null,
        descriptionZh: skill.descriptionZh || zh.descriptionZh || null,
      };
    });
  }, [clientRef, conversationEpochRef]);

  /**
   * Fetch the display target of one tool call whose arguments a lean history
   * page omitted, and remember it for the rest of this conversation.
   *
   * The page carries the call's identity but not its arguments, so the row asks
   * for them when the user opens it. A hit is answered from the cache — a
   * remounted row (the list virtualizes) must not re-ask for the same command —
   * and a call whose arguments yield no target is remembered as such, so a tap
   * on a miss cannot turn into a request per render. Keyed by session too: the
   * same call id in another conversation must never answer here.
   */
  const resolveToolCallTarget = useCallback(async (toolCallId: string, runId: string, fusion?: { stepId?: string; offset?: number }) => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    if (!client || !sessionId) throw new Error("not_connected");
    if (fusion) {
      const response = await client.requestRetry({ type: "get_fusion", sessionId, runId, toolCallId, entryId: fusion.stepId, offset: fusion.offset }, sessionId);
      if (!response.success) throw new Error(response.error ?? "fusion_read_failed");
      return JSON.stringify(response.data);
    }
    const key = `${sessionId}\u0000${runId}\u0000${toolCallId}`;
    const cached = toolTargetsRef.current.get(key);
    if (cached !== undefined) return cached;
    const response = await client.requestRetry<{
      toolCallId?: string;
      name?: string;
      arguments?: unknown;
    }>({ type: "get_tool_call_args", sessionId, runId, toolCallId }, sessionId);
    const target = targetFromArgs(
      asToolKind(response.data?.name ?? ""),
      normalizeArgs(response.data?.arguments ?? null),
    );
    toolTargetsRef.current.set(key, target ?? null);
    return target ?? null;
  }, [clientRef, selectedRef]);

  /**
   * Fetch one reasoning block's text on demand, and remember it.
   *
   * The lean lanes send a reasoning row's boundaries without its body (that is
   * the single largest thing a reply carries that nobody has opened yet), so a
   * row with no text asks for it the first time the reader opens it.
   * `index` counts reasoning blocks across the run — the order the reply renders
   * them in — which is the identity the Agent resolves.
   *
   * Only a *settled* reply's read is cached: a block still being written keeps
   * growing, and a cached partial body would freeze what the reader sees. A miss
   * is cached too (as `null`), so a row that resolved to nothing cannot turn
   * into a request per tap.
   */
  const resolveReasoning = useCallback(async (runId: string, index: number, settled = true) => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    if (!client || !sessionId) return null;
    const key = `${sessionId}\u0000${runId}\u0000${index}`;
    if (settled) {
      const cached = reasoningBodiesRef.current.get(key);
      if (cached !== undefined) return cached;
    }
    const response = await client.requestRetry<{ text?: string | null }>(
      { type: "get_reasoning", sessionId, runId, offset: index },
      sessionId,
    );
    const text = typeof response.data?.text === "string" ? response.data.text : null;
    if (settled) reasoningBodiesRef.current.set(key, text);
    return text;
  }, [clientRef, selectedRef]);

  /**
   * Expand one folded reply: fetch its exchange's display rows on demand and
   * project them into the same assistant segments the full page would carry.
   * Cached per conversation/range because a virtualized row may remount.
   */
  const resolveReplyProcess = useCallback(async (startOrdinal: number, endOrdinal: number) => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    if (!client || !sessionId) return [];
    const key = `${sessionId}\u0000${startOrdinal}\u0000${endOrdinal}`;
    const cached = processBodiesRef.current.get(key);
    if (cached) return cached;
    const epoch = conversationEpochRef.current;
    try {
      const entries = await readExchangeEntries(
        client,
        sessionId,
        startOrdinal,
        endOrdinal,
        () => clientRef.current === client && selectedRef.current === sessionId
          && conversationEpochRef.current === epoch,
      );
      if (clientRef.current !== client || conversationEpochRef.current !== epoch) return [];
      const timeline = timelineFromEntries(entries);
      const assistant = timeline.items.find(item => item.kind === "message" && item.role === "assistant");
      const segments = assistant && assistant.kind === "message" ? assistant.segments ?? [] : [];
      if (processBodiesRef.current.size >= 32) processBodiesRef.current.clear();
      processBodiesRef.current.set(key, segments);
      return segments;
    } catch (error) {
      if (clientRef.current === client && selectedRef.current === sessionId) {
        console.error("[remote] expand folded reply failed", { sessionId, startOrdinal, endOrdinal, error });
      }
      return [];
    }
  }, [clientRef, conversationEpochRef, selectedRef]);

  const listSessionFiles = useCallback(async (path = "", cursor = "") => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    const epoch = conversationEpochRef.current;
    if (!client || !sessionId) throw new Error("attachment_no_session");
    const response = await requestReadPage<SessionFileListing>(
      client,
      {
        type: "list_session_files",
        sessionId,
        filePath: path,
        limit: 200,
        ...(cursor ? { cursor } : {}),
      },
      sessionId,
      () => clientRef.current === client && selectedRef.current === sessionId
        && conversationEpochRef.current === epoch,
    );
    return response.data;
  }, [clientRef, selectedRef, conversationEpochRef]);

  /** The conversation's Git history, drawn as a lane graph.
   *
   * The workspace is the *desktop's* for this session — the request names the
   * session and the host resolves the directory — so the phone never has to know
   * where the checkout is. A workspace that is not a repository answers
   * `isRepo: false` with an empty list rather than an error, which is what lets
   * the sheet decide to offer Nothing.
   *
   * `cursor` is where the sheet's last page stopped, empty for the first one: the
   * history is read a page at a time, so a repository with 10⁵ commits is never
   * one reply — and the page is read from that cursor, so a deep one costs what
   * the first did.
   */
  const listGitCommits = useCallback(async (cursor = "") => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    const epoch = conversationEpochRef.current;
    if (!client || !sessionId) throw new Error("git_no_session");
    const response = await requestReadPage<GitGraphListing>(
      client,
      { type: "list_git_commits", sessionId, cursor },
      sessionId,
      () => clientRef.current === client && selectedRef.current === sessionId
        && conversationEpochRef.current === epoch,
    );
    return response.data;
  }, [clientRef, selectedRef, conversationEpochRef]);

  /** Fast repository probe for the conversation menu: no log read. */
  const probeGitRepo = useCallback(async (): Promise<GitRepoProbe> => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    const epoch = conversationEpochRef.current;
    if (!client || !sessionId) throw new Error("git_no_session");
    try {
      const response = await client.requestRetry<GitRepoProbe>(
        { type: "probe_git_repo", sessionId },
        sessionId,
      );
      if (clientRef.current !== client || selectedRef.current !== sessionId
        || conversationEpochRef.current !== epoch) {
        throw new Error("stale_sync_lane");
      }
      return response.data;
    } catch (error) {
      // Older hosts do not know the probe; fall back to the listing they do
      // know, once, so the menu still works while upgrading.
      const message = error instanceof Error ? error.message : String(error);
      if (!/unsupported|unknown command/i.test(message)) throw error;
      const listing = await listGitCommits();
      return { isRepo: listing.isRepo, repoName: listing.repoName, path: listing.path };
    }
  }, [clientRef, conversationEpochRef, listGitCommits, selectedRef]);

  /** One commit's stat and patch. `gitRef` is a sha, never a path. */
  const getGitCommit = useCallback(async (gitRef: string) => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    const epoch = conversationEpochRef.current;
    if (!client || !sessionId) throw new Error("git_no_session");
    const response = await client.requestRetry<GitCommitDetail>(
      { type: "get_git_commit", sessionId, gitRef },
      sessionId,
    );
    if (clientRef.current !== client || selectedRef.current !== sessionId
      || conversationEpochRef.current !== epoch) {
      throw new Error("stale_sync_lane");
    }
    return response.data;
  }, [clientRef, selectedRef, conversationEpochRef]);

  const prepareAttachment = useCallback(
    async (
      attachment: HistoryAttachment,
      variant: "preview" | "original" = "preview",
      signal?: AbortSignal,
      onWaiting?: () => void,
    ) => {
      const client = clientRef.current;
      const sessionId = selectedRef.current;
      if (!client || !sessionId) throw new Error("attachment_no_session");
      const epoch = conversationEpochRef.current;
      const info = await prepareDownload(client, sessionId, attachment, variant, signal, onWaiting);
      if (clientRef.current !== client || selectedRef.current !== sessionId ||
          conversationEpochRef.current !== epoch) {
        void client.request({ type: "download_cancel", transferId: info.transferId }, "transfer").catch(() => undefined);
        throw new TransferCancelledError();
      }
      rememberPreparedPreview(client, sessionId, attachment, info);
      return info;
    },
    [clientRef, selectedRef, conversationEpochRef],
  );

  const cachedAttachment = useCallback(
    (attachment: HistoryAttachment, variant: "preview" | "original" = "preview") => {
      const client = clientRef.current;
      const sessionId = selectedRef.current;
      return client && sessionId ? cachedPreviewForAttachment(client, sessionId, attachment, variant) : null;
    },
    [clientRef, selectedRef],
  );

  const downloadAttachment = useCallback(
    async (
      info: DownloadInfo,
      onProgress?: (completedBytes: number, totalBytes: number) => void,
      signal?: AbortSignal,
      onWaiting?: () => void,
    ) => {
      const client = clientRef.current;
      if (!client) throw new Error("attachment_not_connected");
      return downloadPrepared(client, info, onProgress, signal, onWaiting);
    },
    [clientRef],
  );

  /**
   * Ask the Desktop to compact this conversation's context. The Agent accepts
   * the operation asynchronously and reports the outcome on the session event
   * stream, so callers correlate the returned operation id against
   * `awaitCompactionOutcome`. A rejection (busy run, unknown session) throws
   * with the Desktop's message instead of reporting a false acceptance.
   */
  const compactContext = useCallback(async () => {
    const client = clientRef.current;
    const sessionId = selectedRef.current;
    if (!client || !sessionId) throw new Error("not_connected");
    const response = await client.request<{ accepted?: boolean; operationId?: string }>(
      { type: "compact_context", sessionId },
      sessionId,
    );
    const operationId = response.data?.operationId;
    if (response.data?.accepted !== true || typeof operationId !== "string" || !operationId.trim()) {
      throw new Error("compaction_invalid_ack");
    }
    return { sessionId, operationId };
  }, [clientRef, selectedRef]);

  const abort = useCallback(async () => {    const client = clientRef.current;
    const sessionId = selectedRef.current;
    if (!sessionId) return;
    // Do not acknowledge a stop that was never sent after a disconnect.
    if (!client) throw new Error("not_connected");
    await client.request({ type: "abort", sessionId }, sessionId);
  }, [clientRef, selectedRef]);

  /**
   * Stop another conversation's run, by its session.
   *
   * The list's "stop and archive" acts on a row the reader has not opened, so
   * the command names its session rather than using the selected one. The
   * connection is the same client; only the lane changes.
   */
  const abortSession = useCallback(async (sessionId: string) => {
    const client = clientRef.current;
    if (!sessionId.trim()) return;
    if (!client) throw new Error("not_connected");
    await client.request({ type: "abort", sessionId }, sessionId);
  }, [clientRef]);

  const setModel = useCallback(
    async (nextModelId: string) => {
      const client = clientRef.current;
      const sessionId = selectedRef.current;
      settingsRevision.current += 1;
      setModelId(nextModelId);
      await saveLastModel(nextModelId);
      if (client && clientRef.current === client && sessionId) {
        await client.request(
          {
            type: "set_model",
            sessionId,
            modelId: nextModelId,
            providerId: modelProviderFromReference(nextModelId),
          },
          sessionId,
        );
      }
    },
    [clientRef, selectedRef],
  );

  const setThinkingLevel = useCallback(
    async (level: ThinkingLevel) => {
      const client = clientRef.current;
      const sessionId = selectedRef.current;
      settingsRevision.current += 1;
      setThinkingLevelState(level);
      await saveLastThinking(level);
      if (client && clientRef.current === client && sessionId) {
        await client.request(
          { type: "set_thinking_level", sessionId, level },
          sessionId,
        );
      }
    },
    [clientRef, selectedRef],
  );

  const setApprovalTier = useCallback(
    async (tier: string) => {
      const client = clientRef.current;
      if (!client) throw new Error("not_connected");
      const sessionId = selectedRef.current;
      const response = await client.request<{ approvalTier: string }>(
        { type: "set_approval_tier", tier, ...(sessionId ? { sessionId } : {}) },
        "list",
      );
      if (clientRef.current === client) setApprovalTierState(response.data.approvalTier);
    },
    [clientRef, selectedRef, setApprovalTierState],
  );

  const deleteSession = useCallback(
    async (sessionId: string, threadId: string) => {
      if (await removeSession(sessionId, threadId)) closeConversation();
    },
    [closeConversation, removeSession],
  );

  const deleteWorkspace = useCallback(
    async (workspaceId: string, scope?: "active" | "archived") => {
      // Deleting the workspace removes every thread inside it, so a
      // conversation the user is reading may be gone with it.
      if (await removeWorkspace(workspaceId, scope)) closeConversation();
    },
    [closeConversation, removeWorkspace],
  );

  /**
   * Fork the open conversation through the settled turn started by a persisted
   * user entry, then open the child. The Desktop owns the fork (same path as
   * its own Fork button) and answers the new session + thread; a stable request
   * id makes a retry converge on the same child instead of branching twice.
   */
  const forkConversation = useCallback(
    async (sourceEntryId: string) => {
      const client = clientRef.current;
      const parentSessionId = selectedRef.current;
      if (!client || !parentSessionId) throw new Error("not_connected");
      const source = sourceEntryId.trim();
      if (!source) throw new Error("fork_source_missing");
      const intentKey = `${parentSessionId}:${source}`;
      let requestId = pendingForkRequestsRef.current.get(intentKey);
      if (!requestId) {
        requestId = `mobile-fork:${randomId("fork")}`;
        pendingForkRequestsRef.current.set(intentKey, requestId);
      }
      const response = await client.request<{ sessionId?: string; threadId?: string }>(
        {
          type: "fork_session",
          id: requestId,
          sessionId: parentSessionId,
          sourceEntryId: source,
        },
        parentSessionId,
        60_000,
      );
      const forkedSessionId = response.data?.sessionId?.trim();
      if (!forkedSessionId) throw new Error("fork_missing_session");
      pendingForkRequestsRef.current.delete(intentKey);
      // The child is a Desktop store row; pull the catalogue so the session is
      // selectable (and titled) before the transcript opens onto it.
      await refreshSessions();
      // Only navigate while this phone is still reading the parent; a fork that
      // resolved after the user moved on must not yank them elsewhere.
      if (clientRef.current === client && selectedRef.current === parentSessionId) {
        await selectSession(forkedSessionId);
      }
    },
    [clientRef, refreshSessions, selectSession, selectedRef],
  );

  const decideApproval = useCallback(
    async (id: string, decision: "approved" | "rejected") => {
      const client = clientRef.current;
      const sessionId = selectedRef.current;
      if (!client || !sessionId) return;
      await client.request(
        { type: "approval_decision", sessionId, entryId: id, mode: decision },
        sessionId,
      );
      if (clientRef.current !== client) return;
      syncEngineRef.current?.mutate(sessionId, timeline =>
        markApprovalDecision(timeline, id, decision),
      );
    },
    [clientRef, selectedRef, syncEngineRef],
  );

  return {
    draftPersistent,
    setDraftPersistent,
    modelId,
    thinkingLevel,
    sessionUsage,
    applySessionSettings,
    handleSessionSettingsEvent,
    refreshSessionUsage,
    openingSession,
    selectSession,
    newConversation,
    listSessionFiles,
    listGitCommits,
    probeGitRepo,
    getGitCommit,
    listSkills,
    resolveToolCallTarget,
    resolveReasoning,
    resolveReplyProcess,
    prepareAttachment,
    cachedAttachment,
    downloadAttachment,
    abort,
    abortSession,
    compactContext,
    setModel,
    setThinkingLevel,
    setApprovalTier,
    deleteSession,
    deleteWorkspace,
    forkConversation,
    decideApproval,
  };
}
