import type { FusionSettings, FusionSettingsPatch } from "@future-os/thread-projection";
import { useCallback, useMemo, type RefObject } from "react";
import type { RemoteClient } from "./client";
import { decodeBase64Url } from "./codec";
import { requestReadPage } from "@future-os/remote-client/readPages";
import type {
  RemoteTaskDetail,
  RemoteTaskRow,
  RemoteTaskRun,
} from "./taskTypes";
import type {
  AppWidgetEntry,
  AppWidgetMetric,
  AppWidgetSummary,
  RemoteAppBundle,
  RemoteAppHttpRequest,
  RemoteAppHttpResponse,
  RemoteAppManifest,
  RemoteAppMetaInput,
  RemoteAppModifyTarget,
  RemoteAppResource,
  RemoteAppSnapshot,
} from "./appTypes";
import { parseRemoteLiteApp } from "./liteApp";
import {
  clearRemoteAppResourceCache,
  openRemoteAppWithResources,
  pruneRemoteAppResourceCache,
} from "./remoteAppResources";
import type {
  AvailableSkill,
  BuiltinProviderUpdate,
  ComputerUseStatus,
  CustomProviderUpsert,
  DesktopSettings,
  InstalledSkill,
  ModelsData,
  ProvidersView,
  RemoteCommand,
  ThinkingLevelProbeInput,
  ThinkingLevelProbeOutcome,
} from "./types";

export interface CodexAdapterStatus {
  enabled: boolean;
  state: string;
  version: string | null;
  modelCount: number;
  checkedAtMs: number | null;
}

/** Skill catalogues change only on install/uninstall; every draft send used to
 * re-read both lists from the desktop. Cache them per connection and drop the
 * cached promises when a write lands. */
type SkillCache = {
  identity: string | undefined;
  available?: Promise<AvailableSkill[]>;
  installed?: Promise<InstalledSkill[]>;
};
const skillCaches = new WeakMap<RemoteClient, SkillCache>();

function parseRemoteAppManifest(raw: unknown, appId: string, theme: "dark" | "light"): RemoteAppManifest {
  if (!raw || typeof raw !== "object") throw new Error("remote app manifest was empty");
  const row = raw as Record<string, unknown>;
  if (typeof row.revision !== "string" || !row.revision) throw new Error("remote app manifest had no revision");
  if (typeof row.entry !== "string" || !row.entry) throw new Error("remote app manifest had no entry");
  if (!Array.isArray(row.resources)) throw new Error("remote app manifest had no resources");
  const resources = row.resources.flatMap((entry): RemoteAppResource[] => {
    if (!entry || typeof entry !== "object") return [];
    const item = entry as Record<string, unknown>;
    if (typeof item.path !== "string" || typeof item.hash !== "string") return [];
    return [{
      path: item.path,
      hash: item.hash,
      size: typeof item.size === "number" ? item.size : 0,
      mime: typeof item.mime === "string" && item.mime ? item.mime : "application/octet-stream",
      url: typeof item.url === "string" ? item.url : "",
    }];
  });
  const missing = Array.isArray(row.missing)
    ? row.missing.filter((value): value is string => typeof value === "string")
    : [];
  return {
    appId: typeof row.appId === "string" && row.appId ? row.appId : appId,
    title: typeof row.title === "string" && row.title ? row.title : appId,
    theme: typeof row.theme === "string" ? row.theme : theme,
    revision: row.revision,
    entry: row.entry,
    resources,
    missing,
    unchanged: typeof row.unchanged === "number" ? row.unchanged : 0,
  };
}

/**
 * Parse the host's `app_widget_summaries` reply (`AppWidgetEntry[]`). Every
 * entry keeps its own error so one broken app never hides its siblings' cards.
 * A reply that is neither the array nor `{ entries }` is rejected: the hook
 * then keeps the last good summaries and marks them unavailable instead of
 * pretending every card is empty.
 */
function parseRemoteWidgetEntries(raw: unknown): AppWidgetEntry[] {
  const rows = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as { entries?: unknown }).entries)
      ? (raw as { entries: unknown[] }).entries
      : null;
  if (!rows) throw new Error("remote widget summaries were empty");
  return rows.flatMap((entry): AppWidgetEntry[] => {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) return [];
    const row = entry as Record<string, unknown>;
    if (typeof row.appId !== "string" || !row.appId) return [];
    let summary: AppWidgetSummary | null = null;
    const rawSummary = row.summary;
    if (rawSummary && typeof rawSummary === "object" && !Array.isArray(rawSummary)) {
      const summaryRow = rawSummary as Record<string, unknown>;
      const metrics = (Array.isArray(summaryRow.metrics) ? summaryRow.metrics : [])
        .flatMap((metric): AppWidgetMetric[] => {
          if (!metric || typeof metric !== "object" || Array.isArray(metric)) return [];
          const item = metric as Record<string, unknown>;
          if (typeof item.label !== "string" || typeof item.value !== "string") return [];
          return [{ label: item.label, value: item.value }];
        });
      summary = {
        appId: typeof summaryRow.appId === "string" && summaryRow.appId ? summaryRow.appId : row.appId,
        metrics,
        text: typeof summaryRow.text === "string" ? summaryRow.text : null,
        updatedAt: typeof summaryRow.updatedAt === "number" && Number.isFinite(summaryRow.updatedAt)
          ? summaryRow.updatedAt
          : null,
        fetchedAt: typeof summaryRow.fetchedAt === "number" && Number.isFinite(summaryRow.fetchedAt)
          ? summaryRow.fetchedAt
          : Date.now(),
      };
    }
    return [{
      appId: row.appId,
      summary,
      error: typeof row.error === "string" ? row.error : null,
    }];
  });
}

/** Commands act on one connected desktop. No local preference storage or offline
 * write queue; a result from a replaced connection is never applied to the UI. */
export function useDesktopManagement(
  clientRef: RefObject<RemoteClient | null>,
  desktopId = "default",
) {
  const request = useCallback(async <T,>(command: RemoteCommand, mutation = false): Promise<T> => {
    const client = clientRef.current;
    if (!client) throw new Error("not_connected");
    const identity = client.accessIdentity;
    const isCurrent = () => clientRef.current === client && client.accessIdentity === identity;
    const result = mutation
      ? await client.request<T>(command, "settings", 60_000)
      : await requestReadPage<T>(client, command, "settings", isCurrent);
    if (!isCurrent()) throw new Error("stale_desktop");
    return result.data;
  }, [clientRef]);

  const skillCache = useCallback((client: RemoteClient | null): SkillCache | null => {
    if (!client) return null;
    const identity = client.accessIdentity;
    const existing = skillCaches.get(client);
    if (existing && existing.identity === identity) return existing;
    const fresh: SkillCache = { identity };
    skillCaches.set(client, fresh);
    return fresh;
  }, []);

  const invalidateSkills = useCallback((client: RemoteClient | null) => {
    if (!client) return;
    const cache = skillCaches.get(client);
    if (cache) {
      delete cache.available;
      delete cache.installed;
    }
  }, []);

  const appManifest = useCallback(
    async (appId: string, theme: "dark" | "light", have: readonly string[]) => {
      const raw = await request<unknown>({
        type: "app_manifest",
        appId,
        appTheme: theme,
        appRequest: { have: [...have] },
      });
      return parseRemoteAppManifest(raw, appId, theme);
    },
    [request],
  );
  const appResource = useCallback(async (appId: string, hash: string) => {
    const raw = await request<{ body?: unknown } | null>({
      type: "app_resource",
      appId,
      appRequest: { hash },
    });
    if (!raw || typeof raw.body !== "string") throw new Error("remote app resource was empty");
    const bytes = decodeBase64Url(raw.body);
    if (!bytes) throw new Error("remote app resource was not base64url");
    return bytes;
  }, [request]);
  const appBridge = useCallback(async (appId: string, appToken: string, theme: "dark" | "light") => {
    const raw = await request<{ script?: unknown } | null>({
      type: "app_bridge",
      appId,
      appToken,
      appTheme: theme,
    });
    if (!raw || typeof raw.script !== "string" || !raw.script) {
      throw new Error("remote app bridge was empty");
    }
    return raw.script;
  }, [request]);

  return useMemo(() => ({
    getFusionSettings: () => request<FusionSettings>({ type: "get_fusion_settings" }),
    updateFusionSettings: (settings: FusionSettingsPatch) => request<FusionSettings>({ type: "update_fusion_settings", fusionSettings: { ...settings } }, true),
    getDesktopSettings: () => request<DesktopSettings>({ type: "get_desktop_settings" }),
    updateDesktopSettings: (settings: Partial<DesktopSettings>) =>
      request<DesktopSettings>({ type: "update_desktop_settings", settings }, true),
    listSettingsModels: async () => (await request<ModelsData>({ type: "list_settings_models" })).models,
    listInstalledSkills: async () => {
      const client = clientRef.current;
      const cache = skillCache(client);
      if (cache?.installed) return cache.installed;
      const pending = request<{ skills: InstalledSkill[] }>({ type: "list_skills" })
        .then(result => result.skills)
        .catch(error => {
          if (cache && cache.installed === pending) delete cache.installed;
          throw error;
        });
      if (cache) cache.installed = pending;
      return pending;
    },
    listAvailableSkills: async () => {
      const client = clientRef.current;
      const cache = skillCache(client);
      if (cache?.available) return cache.available;
      const pending = request<{ skills: AvailableSkill[] }>({ type: "list_available_skills" })
        .then(result => result.skills)
        .catch(error => {
          if (cache && cache.available === pending) delete cache.available;
          throw error;
        });
      if (cache) cache.available = pending;
      return pending;
    },
    installSkill: async (skillId: string, version: string) => {
      const client = clientRef.current;
      const result = await request<void>({ type: "install_skill", skillId, version }, true);
      invalidateSkills(client);
      return result;
    },
    uninstallSkill: async (skillId: string) => {
      const client = clientRef.current;
      const result = (await request<{ removed: boolean }>({ type: "uninstall_skill", skillId }, true)).removed;
      invalidateSkills(client);
      return result;
    },
    /**
     * At most one skill that fits `query`, or null when the desktop's agent
     * declines, times out, has no key, or the request fails. Best-effort by
     * contract: every failure is "no recommendation", never an error the caller
     * has to handle (see the desktop's `agent_bridge::suggest_skill`).
     */
    suggestSkill: async (query: string, candidates: { name: string; description: string }[]) =>
      (await request<{ skill: { name: string; description: string } | null }>(
        { type: "suggest_skill", query, candidates },
      )).skill,
    /** Today's recommendation state, for the phone's own daily budget. */
    skillRecoToday: async () =>
      (await request<{ today: { count: number; skillIds: string[]; messageHashes: string[] } }>(
        { type: "skill_reco_today" },
      )).today,
    /** Record one recommendation the phone has shown; only shown ones count. */
    recordSkillReco: (skillId: string, messageHash: string) =>
      request<void>({ type: "record_skill_reco", skillId, messageHash }, true),
    codexAdapter: (action: NonNullable<RemoteCommand["action"]>) =>
      request<CodexAdapterStatus>({ type: "codex_adapter", action }, true),
    getComputerUseStatus: () => request<ComputerUseStatus>({ type: "get_computer_use_status" }),
    setComputerUseEnabled: (enabled: boolean) =>
      request<ComputerUseStatus>({ type: "set_computer_use_enabled", enabled }, true),
    requestComputerUsePermissions: () =>
      request<ComputerUseStatus>({ type: "request_computer_use_permissions" }, true),
    openComputerUseSettings: async (pane: "screen_recording" | "accessibility") => {
      await request<void>({ type: "open_computer_use_settings", mode: pane }, true);
      return request<ComputerUseStatus>({ type: "get_computer_use_status" });
    },
    listProviders: () => request<ProvidersView>({ type: "list_providers" }),
    // One atomic built-in write: the key (set or cleared) and the Base URL
    // override are applied together, exactly like the desktop dialog.
    updateBuiltinProvider: (provider: BuiltinProviderUpdate) =>
      request<ProvidersView>({ type: "update_builtin_provider", provider }, true),
    upsertCustomProvider: (provider: CustomProviderUpsert) =>
      request<ProvidersView>({ type: "upsert_custom_provider", provider }, true),
    deleteCustomProvider: (providerId: string) =>
      request<ProvidersView>({ type: "delete_custom_provider", providerId }, true),
    /**
     * Ask the host whether one thinking level works for the provider being
     * edited there.
     *
     * One level per call, on the settings lane: the host waits for the
     * provider's first stream frame, which outlives the ordinary command
     * budget. `ok: false` is an answer about the level; a rejection here means
     * the call itself failed, and the caller stops detecting.
     */
    probeThinkingLevel: (probe: ThinkingLevelProbeInput) =>
      request<ThinkingLevelProbeOutcome>({ type: "probe_thinking_level", probe }, true),
    // Tasks: the phone manages them and reads run ledgers; execution stays on
    // the paired desktop's tick loop.
    listTasks: async () => (await request<{ tasks: RemoteTaskRow[] }>({ type: "list_tasks" })).tasks,
    getTask: (taskId: string) => request<RemoteTaskDetail>({ type: "get_task", taskId }),
    createTask: (task: Record<string, unknown>) =>
      request<RemoteTaskDetail>({ type: "create_task", task }, true),
    updateTask: (taskId: string, task: Record<string, unknown>) =>
      request<RemoteTaskDetail>({ type: "update_task", taskId, task }, true),
    deleteTask: (taskId: string) => request<void>({ type: "delete_task", taskId }, true),
    setTaskEnabled: (taskId: string, enabled: boolean) =>
      request<RemoteTaskDetail>({ type: "set_task_enabled", taskId, enabled }, true),
    runTask: (taskId: string) => request<RemoteTaskDetail>({ type: "run_task", taskId }, true),
    listTaskRuns: async (taskId: string, limit = 20) =>
      (await request<{ runs: RemoteTaskRun[] }>({ type: "list_task_runs", taskId, limit })).runs,
    // Remote apps: the catalogue and the self-contained pages the paired
    // desktop's app runtime serves over its loopback endpoint. The page's own
    // API calls come back through `requestAppHttp`.
    listApps: async () => {
      const raw = await request<Record<string, unknown> | null>({ type: "list_apps" });
      if (!raw || typeof raw !== "object") throw new Error("remote apps list was empty");
      const rows = Array.isArray(raw.apps) ? raw.apps : [];
      const apps = rows.flatMap((entry): RemoteAppSnapshot["apps"] => {
        if (typeof entry !== "object" || entry === null) return [];
        const row = entry as Record<string, unknown>;
        if (typeof row.id !== "string" || !row.id) return [];
        return [{
          id: row.id,
          title: typeof row.title === "string" && row.title ? row.title : row.id,
          description: typeof row.description === "string" ? row.description : null,
          icon: typeof row.icon === "string" ? row.icon : null,
          hasBackend: row.hasBackend === true,
          hasWidget: row.hasWidget === true,
          pinned: row.pinned === true,
          status: row.status === "ok" || row.status === "invalid" || row.status === "backendError" ? row.status : "ok",
          error: typeof row.error === "string" ? row.error : null,
          lastOpened: typeof row.lastOpened === "number" ? row.lastOpened : null,
          draft: row.draft === true,
          actions: (Array.isArray(row.actions) ? row.actions : []).flatMap((entry) => {
            if (!entry || typeof entry !== "object" || Array.isArray(entry)) return [];
            const action = entry as Record<string, unknown>;
            if (typeof action.id !== "string" || !action.id) return [];
            if (typeof action.method !== "string" || typeof action.path !== "string") return [];
            return [{
              id: action.id,
              title: typeof action.title === "string" ? action.title : null,
              description: typeof action.description === "string" ? action.description : null,
              method: action.method,
              path: action.path,
            }];
          }),
          lite: parseRemoteLiteApp(row.lite),
        }];
      });
      await pruneRemoteAppResourceCache(desktopId, apps.map(app => app.id));
      return {
        apps,
        workspaceId: raw.workspaceId === undefined ? undefined
          : typeof raw.workspaceId === "string" && raw.workspaceId.trim() ? raw.workspaceId : null,
        serverRunning: raw.serverRunning === true,
        error: typeof raw.error === "string" ? raw.error : null,
      };
    },
    appManifest,
    appResource,
    appBridge,
    /**
     * Card widget summaries for a batch of remote apps. An empty batch sends
     * no command; the host caps one batch at 32 ids (the hook chunks at that
     * size) and answers `{ appId, summary?, error? }` per app.
     */
    listAppWidgetSummaries: async (ids: string[]): Promise<AppWidgetEntry[]> => {
      const requested = Array.from(new Set(
        ids
          .filter(id => typeof id === "string" && id.trim().length > 0)
          .map(id => id.trim()),
      ));
      if (requested.length === 0) return [];
      const raw = await request<unknown>({
        type: "app_widget_summaries",
        appRequest: { ids: requested },
      });
      return parseRemoteWidgetEntries(raw);
    },
    /** Run one manifest action on the paired desktop; returns its HTTP-like result. */
    callAppAction: async (appId: string, actionId: string, body = "") => {
      const raw = await request<Record<string, unknown> | null>({
        type: "app_action",
        appId,
        appActionId: actionId,
        appActionBody: body,
      }, true);
      if (!raw || typeof raw !== "object") throw new Error("remote app action returned no result");
      const action = raw.action && typeof raw.action === "object" ? raw.action as Record<string, unknown> : {};
      return {
        app: typeof raw.app === "string" ? raw.app : appId,
        action: {
          id: typeof action.id === "string" ? action.id : actionId,
          title: typeof action.title === "string" ? action.title : null,
          description: typeof action.description === "string" ? action.description : null,
          method: typeof action.method === "string" ? action.method : "GET",
          path: typeof action.path === "string" ? action.path : "",
        },
        status: typeof raw.status === "number" ? raw.status : 0,
        ok: raw.ok === true,
        body: typeof raw.body === "string" ? raw.body : "",
      };
    },
    // Prefer the incremental resource protocol; an older host answers the new
    // commands with an unsupported-command error, so every failure falls back to
    // the full `open_app` bundle and the app still opens.
    openApp: async (appId: string, theme: "dark" | "light"): Promise<RemoteAppBundle> => {
      let manifestLoaded = false;
      try {
        return await openRemoteAppWithResources({
          scope: desktopId,
          appId,
          theme,
          loader: {
            manifest: async (id, nextTheme, have) => {
              const manifest = await appManifest(id, nextTheme, have);
              manifestLoaded = true;
              return manifest;
            },
            resource: appResource,
            bridge: appBridge,
            renewToken: async (id) => {
              const raw = await request<{ token?: string } | null>({ type: "renew_app_token", appId: id });
              const token = typeof raw?.token === "string" ? raw.token : "";
              if (!token) throw new Error("remote app token renewal was empty");
              return token;
            },
          },
        });
      } catch {
        if (!manifestLoaded) await clearRemoteAppResourceCache(desktopId, appId);
        return request<RemoteAppBundle>({ type: "open_app", appId, appTheme: theme });
      }
    },
    renewAppToken: async (appId: string) => {
      const raw = await request<{ token?: string } | null>({ type: "renew_app_token", appId });
      const token = typeof raw?.token === "string" ? raw.token : "";
      if (!token) throw new Error("remote app token renewal was empty");
      return token;
    },
    requestAppHttp: (appId: string, appToken: string, appRequest: RemoteAppHttpRequest) =>
      request<RemoteAppHttpResponse>({ type: "app_http", appId, appToken, appRequest: { ...appRequest } }),
    updateAppMeta: (appId: string, meta: RemoteAppMetaInput) =>
      request<Record<string, unknown>>({
        type: "update_app_meta",
        appId,
        appMeta: {
          title: meta.title,
          ...(meta.description !== undefined ? { description: meta.description } : {}),
        },
      }, true),
    setAppPinned: (appId: string, pinned: boolean) =>
      request<void>({ type: "set_app_pinned", appId, appPinned: pinned }, true),
    moveApp: (appId: string, pinned: boolean, index: number) =>
      request<void>({ type: "move_app", appId, appPinned: pinned, appIndex: index }, true),
    prepareAppModify: async (appId: string): Promise<RemoteAppModifyTarget> => {
      const raw = await request<Record<string, unknown> | null>({ type: "prepare_app_modify", appId });
      const workspace = raw && typeof raw.workspace === "object" && raw.workspace !== null
        ? raw.workspace as Record<string, unknown>
        : null;
      if (!workspace || typeof workspace.id !== "string" || typeof workspace.name !== "string" || typeof workspace.path !== "string") {
        throw new Error("remote app modification target was empty");
      }
      return {
        workspace: {
          id: workspace.id,
          name: workspace.name,
          path: workspace.path,
          description: typeof workspace.description === "string" ? workspace.description : null,
          pinned: workspace.pinned === true,
          archived: workspace.archivedAt != null,
        },
        sessionId: typeof raw?.sessionId === "string" && raw.sessionId ? raw.sessionId : null,
        threadId: typeof raw?.threadId === "string" && raw.threadId ? raw.threadId : null,
      };
    },
  }), [appBridge, appManifest, appResource, clientRef, desktopId, invalidateSkills, request, skillCache]);
}
