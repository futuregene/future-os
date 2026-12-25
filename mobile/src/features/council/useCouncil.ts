import { useCallback, useEffect, useRef, useState } from "react";
import { AppState } from "react-native";
import type { CouncilMutation, CouncilReceipt, CouncilSnapshot } from "@future-os/remote-protocol";
import type { RemoteControls } from "../../remote/RemoteContext";
import { randomId } from "../../remote/codec";
import { readJournal, reconcile, storageKey, writeJournal, type Draft, type Journal } from "./journal";
import { labels, useWords, type Words } from "./ui";

export function problem(w: Words, code: string) {
  if (/CONFLICT|STALE|REVISION|CHANGED/.test(code)) return w("内容已变更或已处理，请刷新后核对。草稿已保留。", "Changed or already handled. Refresh to compare. Your draft is retained.");
  if (/SCOPE|AUTH|SIGN_IN|LOGIN|DISABLED|ACCESS/.test(code)) return w("账号或授权已变更，请重新核对。", "Account or access changed. Check access again.");
  if (/AGENT|BUSY|PAUSED/.test(code)) return w("当前无法派工，请核对会话、项目和 Agent 状态。", "Cannot dispatch. Check the conversation, project and agent.");
  if (/DUTY_BLOCKED/.test(code)) return w("此会话仍是照看来源，请先处理相关职责。", "A duty still uses this conversation. Resolve it first.");
  if (/MODEL/.test(code)) return w("模型不可用，请检查模型池和阶段限制。", "Model unavailable. Check the pool and phase limits.");
  if (/TRIAL/.test(code)) return w("尚未满足试验条件，请核对证据与策略。", "Trial requirements not met. Check evidence and policy.");
  if (/MEMORY/.test(code)) return w("请先核对项目记忆的来源和适用范围。", "Check project memory sources and scope first.");
  return w("主机未接受此操作，请检查范围和输入。", "Host declined this action. Check the scope and input.");
}
const errorCode = (error: unknown) => error instanceof Error ? error.message.match(/\bCOUNCIL_[A-Z_]+\b/)?.[0] : undefined;
export type Controller = ReturnType<typeof useCouncil> & { data: CouncilSnapshot; journal: Journal; host: string; openSession(id: string): void };

/** One mounted instance per authority. A mutation supersedes any old read;
 * a refresh never races the receipt, and reconnects only perform reads. */
export function useCouncil(desktopId: string, scopeId: string, online: boolean, request: RemoteControls["councilRequest"], projectId: string | undefined, recheck: () => Promise<void>) {
  const w = useWords();
  const key = storageKey(desktopId, scopeId);
  const [journal, setJournal] = useState<Journal>();
  const local = useRef<Journal | undefined>(undefined);
  const [storageError, setStorageError] = useState(false);
  const [data, setData] = useState<CouncilSnapshot>();
  const [synced, setSynced] = useState(0);
  const [fresh, setFresh] = useState(false);
  const [aging, setAging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(false);
  const [notice, setNotice] = useState("");
  const [memoryProject, setMemoryProject] = useState<string>();
  const writing = useRef(false);
  const generation = useRef(0);
  const alive = useRef(false);
  const connected = useRef(false);
  const currentRefresh = useRef<(() => Promise<void>) | undefined>(undefined);
  const save = useCallback(async (next: Journal) => {
    local.current = next;
    setJournal(next);
    try { await writeJournal(key, next); if (alive.current) setStorageError(false); return true; }
    catch { if (alive.current) setStorageError(true); return false; }
  }, [key]);
  const restore = useCallback(async () => {
    if (local.current) { await save(local.current); return; }
    try {
      const restored = await readJournal(key);
      if (!alive.current || local.current) return;
      local.current = restored;
      setJournal(restored);
      setStorageError(false);
    } catch { if (alive.current) setStorageError(true); }
  }, [key, save]);
  useEffect(() => {
    alive.current = true;
    void restore();
    return () => { alive.current = false; generation.current += 1; };
  }, [restore]);
  const ready = !!journal;
  const apply = useCallback((reply: CouncilSnapshot, memoryFor?: string) => {
    if (reply.scopeId !== scopeId || !reply.enabled || !reply.signedIn) {
      setData(undefined);
      setFresh(false);
      void recheck();
      return false;
    }
    const current = local.current;
    if (current) {
      const next = reconcile(current, reply.receipt ? [reply.receipt, ...reply.receipts] : reply.receipts);
      if (next !== current) void save(next);
    }
    setData(reply);
    setMemoryProject(memoryFor);
    setSynced(Date.now());
    setAging(false);
    setFresh(true);
    return true;
  }, [scopeId, recheck, save]);
  const refresh = useCallback(async () => {
    if (!online || !ready || writing.current || !alive.current) return;
    const seq = ++generation.current;
    setLoading(true);
    try {
      const reply = await request(desktopId, { op: "snapshot", scopeId, projectId });
      if (seq === generation.current) apply(reply, projectId);
    } catch (error) {
      if (seq !== generation.current) return;
      setFresh(false);
      if (errorCode(error)) { setData(undefined); void recheck(); }
    } finally { if (seq === generation.current) setLoading(false); }
  }, [apply, desktopId, online, projectId, ready, recheck, request, scopeId]);
  useEffect(() => {
    if (!synced) return;
    const timeout = setTimeout(() => setAging(true), 60_000);
    return () => clearTimeout(timeout);
  }, [synced]);
  useEffect(() => {
    connected.current = online;
    currentRefresh.current = refresh;
    const start = setTimeout(() => {
      if (!online) { setFresh(false); setLoading(false); }
      else void refresh();
    }, 0);
    const foreground = AppState.addEventListener("change", state => {
      if (state === "active") void refresh();
      else { generation.current += 1; setFresh(false); setLoading(false); }
    });
    // Reconcile uncertain sends by their original IDs; never replay their bodies.
    const poll = setInterval(() => {
      if (local.current?.pending.length && AppState.currentState === "active" && !writing.current) void refresh();
    }, 20_000);
    return () => { connected.current = false; generation.current += 1; clearTimeout(start); clearInterval(poll); foreground.remove(); };
  }, [online, refresh]);
  const locked = !online || !fresh || busy || loading || !journal || storageError;
  const blocked = (slot: string) => locked || !!journal?.pending.some(item => item.slot === slot);
  function edit(slot: string, patch: Partial<Draft> | null) {
    const current = local.current;
    if (!current) return;
    const drafts = { ...current.drafts };
    if (patch === null) delete drafts[slot];
    else drafts[slot] = { ...(drafts[slot] ?? { text: "" }), ...patch, version: randomId("draft") };
    void save({ ...current, drafts });
  }
  function moveDraft(from: string, to: string) {
    const current = local.current;
    if (!current || current.drafts[to] || !current.drafts[from] || current.pending.some(p => p.slot === from)) return;
    const drafts = { ...current.drafts, [to]: current.drafts[from] };
    delete drafts[from];
    void save({ ...current, drafts });
  }
  function preference(patch: Pick<Journal, "all" | "tiles">) {
    if (local.current) void save({ ...local.current, ...patch });
  }
  async function send(mutation: CouncilMutation, slot: string = mutation.op): Promise<CouncilReceipt | undefined> {
    const current = local.current;
    if (!current || blocked(slot) || writing.current || !alive.current || !connected.current || current.pending.some(p => p.slot === slot)) return;
    writing.current = true;
    setBusy(true); setNotice("");
    const seq = ++generation.current;
    let checkAfter = false;
    const requestId = randomId("council");
    const pending = [...current.pending, { requestId, slot, version: current.drafts[slot]?.version }];
    const release = () => {
      const state = local.current;
      if (state && alive.current) void save({ ...state, pending: state.pending.filter(p => p.requestId !== requestId) });
    };
    try {
      // Durably reserve before the wire call. Even a force-quit between send
      // and reply must reopen into reconciliation, not another Send button.
      if (!await save({ ...current, pending }) || seq !== generation.current || !connected.current) { release(); return; }
      const reply = await request(desktopId, { ...mutation, scopeId, requestId });
      if (seq !== generation.current || !apply(reply)) return;
      const receipt = reply.receipt?.requestId === requestId ? reply.receipt : reply.receipts.find(r => r.requestId === requestId);
      if (!receipt || receipt.status === "unknown" || receipt.status === "pending") return;
      setNotice(receipt.status === "rejected" && receipt.detail ? problem(w, receipt.detail)
        : labels(w)[receipt.status] + (receipt.status === "accepted" ? w(" · 不代表已完成", " · not completed yet") : ""));
      if (receipt.status !== "rejected") return receipt;
    } catch (error) {
      if (!alive.current) return;
      const code = errorCode(error);
      // A storage or projection error can happen *after* the effect. Keep
      // the reservation unless the host positively refused admission.
      if (code && /^(CONFLICT|INVALID|STALE|NOT_FOUND|SCOPE|AUTH_REQUIRED|DISABLED|FORBIDDEN|MODEL_UNAVAILABLE|PAUSED|TRIAL_BLOCKED|DUTY_BLOCKED|MEMORY_BLOCKED)$/.test(code.slice("COUNCIL_".length))) {
        release();
        setNotice(problem(w, code));
        checkAfter = /CONFLICT|STALE|NOT_FOUND|SCOPE/.test(code);
        if (/SCOPE|AUTH|SIGN_IN|LOGIN|DISABLED|ACCESS/.test(code)) { setData(undefined); setFresh(false); void recheck(); }
      } else setFresh(false);
    } finally {
      writing.current = false;
      if (alive.current) {
        setBusy(false);
        if (projectId || checkAfter || generation.current !== seq) void currentRefresh.current?.();
      }
    }
  }
  return { data, journal, send, edit, moveDraft, preference, refresh, fresh, aging, locked, blocked, busy, loading, synced, notice, memoryProject,
    dismiss: () => setNotice(""), storageError, restore, online };
}
