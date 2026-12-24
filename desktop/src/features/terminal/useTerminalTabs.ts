import type { TerminalApi } from "./api";
import type { TerminalTab, TerminalTabsState } from "./tabs";
/**
 * Tab controller for a conversation's terminal panel.
 *
 * The server owns the shells; this hook owns which tabs the user sees for the
 * active conversation, keeps them in `localStorage` so a reload or a panel
 * collapse does not lose the view, and reconciles against the server list when
 * the panel opens. It never creates a shell on its own initiative except for
 * the documented "open the panel with no tabs" case.
 */
import type { TerminalInfo } from "./types";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { localTerminalApi } from "./api";
import { TerminalApiError } from "./client";
import {
  clearTabsState,
  loadTabsState,
  nextTitleNumber,
  saveTabsState,
  selectTabAfterClose,

} from "./tabs";

/** Default label for a tab; the number is stable across restarts. */
export function defaultTitle(titleNumber: number): string {
  return `Terminal ${titleNumber}`;
}

export interface TerminalTabsController {
  tabs: TerminalTab[];
  activeId: string | undefined;
  activeTab: TerminalTab | undefined;
  /** The server list has been applied at least once. */
  ready: boolean;
  /**
   * Panel-level failure (the listener is unreachable); tab-level failures live
   * on the tab itself.
   */
  error: string | null;
  /** A create is in flight; the UI disables the "+" button. */
  creating: boolean;
  /** Why the last create failed, if it did. */
  createError: TerminalApiError | null;
  create: () => Promise<void>;
  /** Retry the last failed create. */
  retry: () => Promise<void>;
  dismissCreateError: () => void;
  close: (id: string) => Promise<void>;
  restart: (id: string) => Promise<void>;
  setActive: (id: string) => void;
  /** Persist view state reported by the mounted terminal. */
  save: (id: string, patch: Partial<TerminalTab>) => void;
  /** The shell exited: keep the final screen, offer a restart. */
  markExit: (id: string, exitCode: number | null) => void;
  /** The server no longer has this session. */
  markMissing: (id: string) => void;
}

function toTab(info: TerminalInfo, titleNumber: number): TerminalTab {
  return {
    id: info.id,
    title: info.title || defaultTitle(titleNumber),
    titleNumber,
    cols: info.cols || undefined,
    rows: info.rows || undefined,
    ...(info.cwd ? { cwd: info.cwd } : {}),
    missing: false,
    ...(info.status === "exited" ? { exitCode: info.exitCode } : {}),
  };
}

/**
 * Merge the server's view of this conversation into the stored tabs.
 *
 * a stored tab the server still has keeps its screen and picks up the real
 *   exit code;
 * a stored tab the server no longer has is marked `missing` (the shell is
 *   gone — the view offers a restart) instead of silently disappearing;
 * a server session this client has never seen is adopted, so a running shell
 *   survives a reload that lost `localStorage` (the app is single-instance, so
 *   it cannot belong to another window).
 */
export function reconcileTabs(stored: TerminalTabsState, live: readonly TerminalInfo[]): TerminalTabsState {
  const liveById = new Map(live.map(info => [info.id, info]));
  const known = new Set(stored.all.map(tab => tab.id));
  const existing = stored.all.map((tab) => {
    const info = liveById.get(tab.id);
    if (!info)
      return { ...tab, missing: true };
    return {
      ...tab,
      title: info.title || tab.title,
      ...(info.cwd ? { cwd: info.cwd } : {}),
      missing: false,
      ...(info.status === "exited" ? { exitCode: info.exitCode } : { exitCode: undefined }),
    };
  });
  const adoptedIds = new Set(known);
  const usedNumbers = new Set(existing.map(tab => tab.titleNumber).filter(number => number > 0));
  let counter = 1;
  const adopted = live
    .filter((info) => {
      if (adoptedIds.has(info.id))
        return false;
      adoptedIds.add(info.id);
      return true;
    })
    .map((info) => {
      while (usedNumbers.has(counter))
        counter += 1;
      const number = counter;
      usedNumbers.add(number);
      counter += 1;
      return toTab(info, number);
    });
  const all = [...existing, ...adopted];
  const active = stored.active && all.some(tab => tab.id === stored.active) ? stored.active : all[0]?.id;
  return { active, all };
}

export interface TerminalTabsOptions {
  /**
   * Whether the host may be asked anything.
   *
   * A paired machine in standby refuses every business command with
   * `superseded`, so listing or creating before control returns would paint a
   * refusal over a panel that is merely waiting.
   */
  enabled?: boolean;
}

/**
 * The tab controller for one conversation, on whichever machine owns it.
 *
 * `scope` is both the `localStorage` key and the conversation the local API is
 * asked about; a remote conversation passes `remote:…` (see
 * `api.remoteTerminalScope`) and an API that already knows its host, so nothing
 * below this hook has to know which kind it is looking at.
 */
export function useTerminalTabs(
  threadId: string | null,
  api: TerminalApi = localTerminalApi,
  options: TerminalTabsOptions = {},
): TerminalTabsController {
  const enabled = options.enabled !== false;
  const [state, setState] = useState<TerminalTabsState>(() => (threadId ? loadTabsState(threadId) : { all: [] }));
  const [ready, setReady] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [createError, setCreateError] = useState<TerminalApiError | null>(null);
  const creatingRef = useRef(false);
  const stateRef = useRef(state);
  stateRef.current = state;
  const threadRef = useRef(threadId);
  threadRef.current = threadId;

  // Reload stored tabs whenever the conversation changes; the panel keeps one
  // controller per thread, so a switch must not leak the previous thread's tabs.
  useEffect(() => {
    if (!threadId) {
      setState({ all: [] });
      setReady(false);
      return;
    }
    setState(loadTabsState(threadId));
    setReady(false);
    setError(null);
    setCreateError(null);
  }, [threadId]);

  useEffect(() => {
    if (!threadId)
      return;
    if (!enabled) {
      // Wait for control before asking; a stale refusal or a ready flag from
      // the previous state would let the panel act on an answer it no longer
      // has.
      setReady(false);
      setError(null);
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const live = await api.list(threadId);
        if (cancelled || threadRef.current !== threadId)
          return;
        const merged = reconcileTabs(stateRef.current, live);
        stateRef.current = merged;
        saveTabsState(threadId, merged);
        setState(merged);
        setError(null);
      }
      catch (cause) {
        if (cancelled)
          return;
        setError(cause instanceof Error ? cause.message : String(cause));
      }
      finally {
        if (!cancelled && threadRef.current === threadId)
          setReady(true);
      }
    })();
    return () => {
      cancelled = true;
    };
    // `api` is part of the identity: switching to another host's conversation
    // must reconcile against *that* host, not leave the previous one's shells
    // on screen. `enabled` re-reads once control returns to this device.
  }, [threadId, api, enabled]);

  const update = useCallback((mutate: (previous: TerminalTabsState) => TerminalTabsState) => {
    const next = mutate(stateRef.current);
    stateRef.current = next;
    setState(next);
    const currentThread = threadRef.current;
    if (currentThread)
      saveTabsState(currentThread, next);
  }, []);

  const create = useCallback(async () => {
    const thread = threadRef.current;
    if (!thread || creatingRef.current || !enabled)
      return;
    creatingRef.current = true;
    setCreating(true);
    try {
      const previous = stateRef.current;
      const titleNumber = nextTitleNumber(previous.all);
      const info = await api.create(thread, { title: defaultTitle(titleNumber) });
      update((current) => {
        const tab: TerminalTab = { ...toTab(info, titleNumber), title: defaultTitle(titleNumber) };
        return { active: tab.id, all: [...current.all, tab] };
      });
      setCreateError(null);
      setError(null);
    }
    catch (cause) {
      const apiError = cause instanceof TerminalApiError
        ? cause
        : new TerminalApiError("REQUEST_FAILED", cause instanceof Error ? cause.message : String(cause), 0);
      setCreateError(apiError);
    }
    finally {
      creatingRef.current = false;
      setCreating(false);
    }
  }, [update, api, enabled]);

  const retry = useCallback(() => create(), [create]);

  const close = useCallback(async (id: string) => {
    update((current) => {
      const all = current.all.filter(tab => tab.id !== id);
      const active = current.active === id ? selectTabAfterClose(current.all, id) : current.active;
      return { active: active && all.some(tab => tab.id === active) ? active : all[0]?.id, all };
    });
    try {
      await api.remove(id);
    }
    catch {
      // The tab is gone from the UI either way: a session the server already
      // forgot (or cannot reach) must not leave a zombie tab behind.
    }
    // Drop any stored view state for the closed tab.
    const thread = threadRef.current;
    if (thread && stateRef.current.all.length === 0)
      clearTabsState(thread);
  }, [update, api]);

  const restart = useCallback(async (id: string) => {
    const thread = threadRef.current;
    if (!thread || !enabled)
      return;
    const previous = stateRef.current;
    const tab = previous.all.find(entry => entry.id === id);
    if (!tab)
      return;
    try {
      // The old session is dead or missing; remove it first so the server does
      // not keep a poisoned entry around, then start a fresh shell with the
      // same label.
      await api.remove(id).catch(() => undefined);
      const info = await api.create(thread, {
        title: tab.title || defaultTitle(tab.titleNumber || 1),
      });
      update(current => ({
        active: info.id,
        all: current.all.map(entry => (entry.id === id
          ? { ...toTab(info, entry.titleNumber || 1), title: entry.title || defaultTitle(entry.titleNumber || 1) }
          : entry)),
      }));
    }
    catch (cause) {
      const apiError = cause instanceof TerminalApiError
        ? cause
        : new TerminalApiError("REQUEST_FAILED", cause instanceof Error ? cause.message : String(cause), 0);
      setCreateError(apiError);
    }
  }, [update, api, enabled]);

  const setActive = useCallback((id: string) => {
    update(current => ({ ...current, active: id }));
  }, [update]);

  const save = useCallback((id: string, patch: Partial<TerminalTab>) => {
    // Written to storage *before* React is asked to re-render: this is called
    // from the view's unmount path (collapsing the panel, switching tabs,
    // reloading the webview), where a scheduled state update can be discarded
    // with the component. Losing the screen here would mean re-rendering
    // history on the next mount.
    const thread = threadRef.current;
    const previous = stateRef.current;
    const next: TerminalTabsState = {
      ...previous,
      all: previous.all.map(tab => (tab.id === id ? { ...tab, ...patch } : tab)),
    };
    stateRef.current = next;
    if (thread)
      saveTabsState(thread, next);
    setState(next);
  }, []);

  const markExit = useCallback((id: string, exitCode: number | null) => {
    update(current => ({
      ...current,
      all: current.all.map(tab => (tab.id === id ? { ...tab, exitCode, missing: false } : tab)),
    }));
  }, [update]);

  const markMissing = useCallback((id: string) => {
    update(current => ({
      ...current,
      all: current.all.map(tab => (tab.id === id ? { ...tab, missing: true } : tab)),
    }));
  }, [update]);

  const dismissCreateError = useCallback(() => setCreateError(null), []);

  const activeTab = useMemo(
    () => state.all.find(tab => tab.id === state.active),
    [state],
  );

  return {
    tabs: state.all,
    activeId: state.active,
    activeTab,
    ready,
    error,
    creating,
    createError,
    create,
    retry,
    dismissCreateError,
    close,
    restart,
    setActive,
    save,
    markExit,
    markMissing,
  };
}
