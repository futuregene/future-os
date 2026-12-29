import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppState } from "react-native";
import type { CouncilMutation, CouncilReceipt, CouncilRequest, CouncilResultHistory, CouncilSnapshot } from "@future-os/remote-protocol";
import { councilFetchPage, councilReadPage, councilResultHistory, councilResultWindow } from "@future-os/remote-protocol";
import type { RemoteControls } from "../../remote/RemoteContext";
import { randomId } from "../../remote/codec";
import { dutySlot, readJournal, receiptPage, reconcile, reserved, storageKey, terminalReceipt, writeJournal, type Draft, type Journal } from "./journal";
import { labels, useWords, type Words } from "./ui";

export function problem(w: Words, code: string, mutation?: CouncilMutation) {
  if (mutation?.op === "submit" && mutation.sessionId && (code === "COUNCIL_STALE" || code === "COUNCIL_CONFLICT"))
    return w("草稿已保留。请核对会话是否有新问题或已换项目，再决定是否发送。", "Your draft is saved. Check for a new question or a change of project before sending again.");
  if ((mutation?.op === "createFromSessions" || mutation?.op === "addSuggestedProjects") && /CONFLICT|STALE|NOT_FOUND/.test(code))
    return w("项目或会话已变更，请重新核对名称和所选会话。", "The project or conversations changed. Check the name and selection again.");
  if (code === "COUNCIL_EXPIRED") return w("请求已过期，请刷新后核对。", "Request expired. Refresh to check its status.");
  if (/CONFLICT|STALE|REVISION|CHANGED/.test(code)) return w("内容已变更或已处理，请刷新后核对。草稿已保留。", "Changed or already handled. Refresh to compare. Your draft is retained.");
  if (/SCOPE|AUTH|SIGN_IN|LOGIN|DISABLED|ACCESS/.test(code)) return w("账号或授权已变更，请重新核对。", "Account or access changed. Check access again.");
  if (/AGENT|BUSY|PAUSED/.test(code)) return w("助手暂时无法处理。请核对会话和项目状态。", "The assistant can’t act right now. Check the conversation and project.");
  if (/DUTY_BLOCKED/.test(code)) return w("请到原项目的「项目设置」中先解除旧版绑定。", "Remove the legacy link in the original project settings first.");
  if (/LIMIT/.test(code)) return w("这台电脑上的记录已满，请先整理旧记录。", "Host limit reached. Clear older records first.");
  if (/MODEL/.test(code)) return w("当前模型暂不可用，请稍后重试，或检查电脑上的模型连接。", "This model isn’t available yet. Try again later or check the model connection on this computer.");
  if (/TRIAL/.test(code)) return w("尚未满足试验条件，请先查看依据和设置。", "Trial requirements not met. Check evidence and policy.");
  if (/MEMORY/.test(code)) return w("请先核对项目记忆的来源和适用范围。", "Check project memory sources and scope first.");
  return w("电脑没有接受这次操作，请核对内容和所选项目。", "Host declined this action. Check the scope and input.");
}
const errorCode = (error: unknown) => error instanceof Error ? error.message.match(/\bCOUNCIL_[A-Z_]+\b/)?.[0] : undefined;
export type Controller = ReturnType<typeof useCouncil> & { data: CouncilSnapshot; journal: Journal; host: string; canOpen(id: string): boolean; openSession(id: string): void };

/** One mounted instance per authority. A mutation supersedes any old read;
 * a refresh never races the receipt, and reconnects only perform reads. */
export function useCouncil(desktopId: string, scopeId: string, online: boolean, request: RemoteControls["councilRequest"], projectId: string | undefined, recheck: () => Promise<void>, initial?: CouncilSnapshot, chatHome = false) {
  const w = useWords();
  const key = storageKey(desktopId, scopeId);
  const [position, setPosition] = useState<{ projectId?: string; page: number; results?: CouncilResultHistory }>();
  const page = position && position.projectId === projectId ? position.page : 0;
  const prior = page ? position?.results : undefined;
  const [journal, setJournal] = useState<Journal>();
  const local = useRef<Journal | undefined>(undefined);
  const [storageError, setStorageError] = useState(false);
  const [data, setData] = useState<CouncilSnapshot>();
  const [opening, setOpening] = useState<CouncilSnapshot>();
  const display = useMemo(() => data && councilResultWindow(data, prior), [data, prior]);
  const setPage = (n: number, appendResults = false) => setPosition({
    projectId, page: n, results: appendResults && display ? councilResultHistory(display) : undefined,
  });
  const [synced, setSynced] = useState(0);
  const [fresh, setFresh] = useState(false);
  const [aging, setAging] = useState(false);
  const [busy, setBusy] = useState(false);
  const [loading, setLoading] = useState(false);
  const [notice, setNotice] = useState("");
  const [memoryProject, setMemoryProject] = useState<string>();
  const writing = useRef(false);
  const inspecting = useRef(false);
  const currentData = useRef<CouncilSnapshot | undefined>(undefined);
  const firstRead = useRef(initial);
  const firstChat = useRef(chatHome);
  const generation = useRef(0);
  const alive = useRef(false);
  const connected = useRef(false);
  const nextReceipt = useRef<string | undefined>(undefined);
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
  const expired = problem(w, "COUNCIL_EXPIRED");
  const apply = useCallback((reply: CouncilSnapshot, memoryFor?: string) => {
    const current = local.current;
    if (!current || reply.scopeId !== scopeId || !reply.enabled || !reply.signedIn) {
      currentData.current = undefined;
      setData(undefined);
      setFresh(false);
      void recheck();
      return false;
    }
    const receipts = reply.receipt ? [reply.receipt, ...reply.receipts] : reply.receipts;
    const next = reconcile(current, receipts);
    if (next !== current) {
      if (receipts.some(r => r.status === "rejected" && r.detail === "COUNCIL_EXPIRED" && current.pending.some(p => p.requestId === r.requestId)))
        setNotice(expired);
      void save(next);
    }
    // Every accepted snapshot is a new authority check, even if a transport
    // returned a cached object. Do not re-enable a prior preview or dialog.
    currentData.current = { ...reply };
    setData(currentData.current);
    setMemoryProject(memoryFor);
    setSynced(Date.now());
    setAging(false);
    setFresh(true);
    return true;
  }, [scopeId, recheck, save, expired]);
  const refresh = useCallback(async () => {
    if (!online || !ready || !local.current || writing.current || !alive.current) return;
    const cached = currentData.current ?? firstRead.current;
    firstRead.current = undefined;
    currentData.current = undefined;
    inspecting.current = false;
    setBusy(false);
    const seq = ++generation.current;
    setLoading(true);
    try {
      const receipts = receiptPage(local.current.pending, nextReceipt.current);
      const input = { ...councilReadPage(scopeId, projectId, page, cached), ...receipts.query };
      const previewChat = firstChat.current;
      firstChat.current = false;
      const reply = await councilFetchPage(input, cached, query => request(desktopId, query), previewChat ? preview => {
        if (seq === generation.current) setOpening(preview);
      } : undefined);
      if (seq === generation.current && apply(reply, projectId)) nextReceipt.current = receipts.next;
    } catch (error) {
      if (seq !== generation.current) return;
      setFresh(false);
      if (errorCode(error)) { setData(undefined); void recheck(); }
    } finally { if (seq === generation.current) { setOpening(undefined); setLoading(false); } }
  }, [apply, desktopId, online, page, projectId, ready, recheck, request, scopeId]);
  useEffect(() => {
    if (!synced) return;
    const timeout = setTimeout(() => setAging(true), 60_000);
    return () => clearTimeout(timeout);
  }, [synced]);
  useEffect(() => {
    // A lost transport may never settle its Promise. Detach its UI lock on
    // reconnect/backgrounding, not its durable reservation. Only the new
    // generation can settle the slot or change the current projection.
    const detach = () => {
      setOpening(undefined);
      currentData.current = undefined;
      generation.current += 1;
      writing.current = false;
      inspecting.current = false;
    };
    connected.current = online;
    const start = setTimeout(() => {
      if (!online) { setBusy(false); setFresh(false); setLoading(false); }
      else void refresh();
    }, 0);
    const foreground = AppState.addEventListener("change", state => {
      if (state === "active") void refresh();
      else { detach(); setBusy(false); setFresh(false); setLoading(false); }
    });
    // Reconcile uncertain sends by their original IDs; never replay their bodies.
    const poll = setInterval(() => {
      if (local.current?.pending.length && AppState.currentState === "active" && !writing.current) void refresh();
    }, 20_000);
    return () => { detach(); connected.current = false; clearTimeout(start); clearInterval(poll); foreground.remove(); };
  }, [online, refresh]);
  const locked = !online || !fresh || busy || loading || !journal || storageError;
  const blocked = (slot: string) => locked || reserved(journal, slot);
  function edit(slot: string, patch: Partial<Draft> | null) {
    const current = local.current;
    if (!current || !alive.current || (patch === null && current.pending.some(p => p.slot === slot))) return;
    const drafts = { ...current.drafts };
    if (patch === null) delete drafts[slot];
    else drafts[slot] = { ...(drafts[slot] ?? { text: "" }), ...patch, version: randomId("draft") };
    void save({ ...current, drafts });
  }
  function moveDraft(from: string, to: string, patch?: Partial<Draft>) {
    const current = local.current;
    // A confirmation can outlive a host switch or an edit. It authorizes
    // moving only the version shown when the dialog opened.
    if (!alive.current || !current || current.drafts[to] || !current.drafts[from]
        || current.drafts[from].version !== journal?.drafts[from]?.version
        || current.pending.some(p => p.slot === from || p.slot === to)) return false;
    const drafts = { ...current.drafts, [to]: { ...current.drafts[from], ...patch } };
    delete drafts[from];
    void save({ ...current, drafts });
    return true;
  }
  function preference(patch: Pick<Journal, "all" | "tiles">) {
    if (alive.current && local.current) void save({ ...local.current, ...patch });
  }
  // One-shot reads are never journaled or installed as the shared projection.
  // A newer snapshot, backgrounding, or authority change invalidates the reply.
  const live = () => !!data && data === currentData.current && connected.current && alive.current && !writing.current && !inspecting.current;
  type Query = Omit<Extract<CouncilRequest, { op: "chatHistory" }>, "scopeId"> | Omit<Extract<CouncilRequest, { op: "preview" }>, "scopeId"> | Omit<Extract<CouncilRequest, { op: "suggest" }>, "scopeId">;
  async function inspect(input: Query) {
    if (!live() || locked) return;
    const seq = generation.current;
    inspecting.current = true;
    setBusy(true); setNotice("");
    try {
      const reply = await request(desktopId, { ...input, scopeId });
      if (seq !== generation.current) return;
      if (reply.scopeId !== scopeId || !reply.enabled || !reply.signedIn) { apply(reply); return; }
      return reply;
    } catch (error) {
      if (seq !== generation.current) return;
      const code = errorCode(error);
      if (code && /SCOPE|AUTH|DISABLED|FORBIDDEN|ACCESS/.test(code)) {
        currentData.current = undefined; setData(undefined); setFresh(false); void recheck();
      } else if (code && /STALE|CONFLICT|NOT_FOUND/.test(code)) void refresh();
    } finally {
      if (seq === generation.current) { inspecting.current = false; setBusy(false); }
    }
  }
  async function send(mutation: CouncilMutation, editor: string = mutation.op): Promise<CouncilReceipt | undefined> {
    const slot = mutation.op === "controlDuty" ? dutySlot(mutation.id) : editor;
    const current = local.current;
    if (!current || blocked(slot) || !live() || reserved(current, slot)
        || current.drafts[slot]?.version !== journal?.drafts[slot]?.version) return;
    writing.current = true;
    setBusy(true); setNotice("");
    const seq = ++generation.current;
    let checkAfter = false;
    const requestId = randomId("council");
    const item: Journal["pending"][number] = { requestId, slot, version: current.drafts[slot]?.version,
      expected: mutation.op === "submit" || mutation.op === "answer" ? "accepted" : "saved" };
    const pending = [...current.pending, item];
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
      const receipt = terminalReceipt(item, reply.receipt ? [reply.receipt, ...reply.receipts] : reply.receipts);
      if (!receipt) return;
      setNotice(mutation.op === "chat" && receipt.status === "saved" ? ""
        : receipt.status === "rejected" && receipt.detail ? problem(w, receipt.detail, mutation)
        : mutation.op === "controlWork" && receipt.status === "saved" ? w("电脑已记录请求。是否停止或转交，请看工作进展。", "Request recorded. Check progress for confirmation of a stop or handoff.")
        : labels(w)[receipt.status] + (receipt.status === "accepted" ? w(" · 不代表已完成", " · not completed yet") : ""));
      if (receipt.status !== "rejected") return receipt;
    } catch (error) {
      if (!alive.current || seq !== generation.current) return;
      const code = errorCode(error);
      // A storage or projection error can happen *after* the effect. Keep
      // the reservation unless the host positively refused admission.
      if (code && ((mutation.op === "setReviewPolicy" && mutation.mode !== "off" && code === "COUNCIL_AGENT_UNAVAILABLE") || (mutation.op === "snooze" && code === "COUNCIL_LIMIT") || (mutation.op === "controlDuty" && code === "COUNCIL_EXPIRED") || /^(CONFLICT|INVALID|STALE|NOT_FOUND|AUTH_REQUIRED|FORBIDDEN|MODEL_UNAVAILABLE|PAUSED|TRIAL_BLOCKED|DUTY_BLOCKED|MEMORY_BLOCKED)$/.test(code.slice("COUNCIL_".length)))) {
        release();
        setNotice(problem(w, code, mutation));
        checkAfter = /CONFLICT|STALE|NOT_FOUND|EXPIRED/.test(code);
      } else { currentData.current = undefined; setFresh(false); }
      if (code && /SCOPE|AUTH|SIGN_IN|LOGIN|DISABLED|ACCESS/.test(code)) {
        currentData.current = undefined; setData(undefined); setFresh(false); void recheck();
      }
    } finally {
      if (alive.current && seq === generation.current) {
        writing.current = false;
        setBusy(false);
        if (projectId || page || checkAfter) void refresh();
      }
    }
  }
  return { data: display, opening: online && !display ? opening : undefined, page, setPage, journal, send, inspect, live, edit, moveDraft, preference, refresh, fresh, aging, locked, blocked, busy, loading, synced, notice, memoryProject,
    dismiss: () => setNotice(""), storageError, restore, online };
}
