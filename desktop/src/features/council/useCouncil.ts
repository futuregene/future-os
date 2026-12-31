import type { CouncilMutation, CouncilReceipt, CouncilRequest, CouncilResultHistory, CouncilSnapshot } from "@future-os/remote-protocol";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { councilFetchPage, councilNewBriefs, councilReadPage, councilResultHistory, councilResultWindow } from "@future-os/remote-protocol";
import { useCallback, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useAsyncResource } from "../../lib/useAsyncResource";
import { usePolling } from "../../lib/usePolling";
import { peerBadgeText } from "../remote-peer/peerIcons";
import { councilError, councilRequest, peerKey, targetIssue } from "./client";
import { runningSessions } from "./orbitState";
import { Book, lockKey, storageKey } from "./outbox";

type Inspection = {
  [Op in "preview" | "suggest" | "discoverProjects" | "chatHistory"]: Omit<Extract<CouncilRequest, { op: Op }>, "scopeId">;
}["preview" | "suggest" | "discoverProjects" | "chatHistory"];

interface Projection {
  account: Map<string, Book>;
  target: string;
  scopeId: string;
  enabled: boolean;
  automationDefaults?: true;
  automationRevision?: number;
  reviewFollowsMain?: true;
  briefKeys?: string[];
  snapshot?: CouncilSnapshot;
  running?: CouncilSnapshot["sessions"];
  memoryProject?: string;
  at?: number;
  book: Book;
}

function receiptNotice(receipt: CouncilReceipt) {
  const reason = receipt.detail && councilError(receipt.detail);
  return receipt.status === "rejected" && reason && reason !== "unconfirmed" ? reason : `receipt.${receipt.status}`;
}

/** One active execution host. The shell retains unsent text, never credentials or a second live feed. */
export function useCouncil(signedIn: boolean, identity: string | null, peers: RemotePeer[], open: boolean) {
  const { t } = useTranslation("council");
  const [selection, setSelection] = useState<{ account: Map<string, Book>; target: string }>();
  const [settings, setSettings] = useState(false);
  const [project, setProject] = useState<string>();
  const [position, setPosition] = useState<{ project?: string; page: number; book?: Book; results?: CouncilResultHistory }>();
  const [projection, setProjection] = useState<Projection>();
  const [opening, setOpening] = useState<CouncilSnapshot>();
  const [notice, setNotice] = useState<string>();
  const [failure, setFailure] = useState<string>();
  const [busy, setBusy] = useState(false);
  const { account } = useMemo(() => ({ account: new Map<string, Book>(), signedIn, identity }), [signedIn, identity]);
  // Read the launch target before the first poll. Never try localhost while
  // waiting for a saved pairing, and never retarget when the switch changes.
  const { data: loaded, error: preferenceError } = useAsyncResource(async () => {
    if (!signedIn)
      return null;
    const key = `${await storageKey(identity, "", "")}:home`;
    try {
      const saved: { target?: unknown; binding?: unknown } | null = JSON.parse(localStorage.getItem(key) ?? "null");
      if (typeof saved?.target === "string" && typeof saved.binding === "string")
        return { account, key, target: saved.target, binding: saved.binding };
    }
    catch {
      // Ignore a damaged preference; the next explicit choice can repair it.
    }
    return { account, key, target: "", binding: null };
  }, [account], null);
  const preference = loaded?.account === account ? loaded : null;
  const [updated, setUpdated] = useState<{ account: Map<string, Book>; binding: string | null }>();
  const target = selection?.account === account ? selection.target : preference?.target ?? "";
  const lastAccountRef = useRef(account);
  const liveRef = useRef<Projection | undefined>(undefined);
  const [, storageChanged] = useReducer((n: number) => n + 1, 0);
  const peer = peers.find(item => peerKey(item) === target);
  const issue = targetIssue(peer, target);
  const active = open || settings;
  const host = target ? t("remote", { name: peer ? peerBadgeText(peer, peer.desktopId) : t("revoked") }) : t("local");
  const current = signedIn && projection?.account === account && projection.target === target && issue !== "revoked" && issue !== "unsupported" ? projection : undefined;
  const page = position && position.project === project && position.book === current?.book ? position.page : 0;
  const prior = page ? position?.results : undefined;
  const snapshot = useMemo(() => current?.snapshot && councilResultWindow(current.snapshot, prior), [current?.snapshot, prior]);
  const setPage = (n: number, appendResults = false) => setPosition({
    project,
    page: n,
    book: current?.book,
    results: appendResults && snapshot ? councilResultHistory(snapshot) : undefined,
  });
  const epochRef = useRef(0);
  const sendingRef = useRef(false);
  const readingRef = useRef(false);
  const invalidate = useCallback(() => {
    epochRef.current++;
  }, []);
  const [checking, setChecking] = useState(true);
  const [reload, setReload] = useState(0);
  const refresh = useCallback(() => setReload(token => token + 1), []);

  // Any reply in flight belongs to the old binding. Reconnecting must recheck
  // the scope and obtain a fresh projection before controls become writable.
  useLayoutEffect(() => {
    epochRef.current++;
    readingRef.current = false;
    sendingRef.current = false;
    setBusy(false);
    setOpening(undefined);
    setFailure(undefined);
    setNotice(undefined);
    setChecking(true);
    if (!signedIn) {
      lastAccountRef.current.forEach(book => book.clearUnsent());
      setProjection(undefined);
    }
    lastAccountRef.current = account;
    if (issue === "revoked" || issue === "unsupported") {
      account.delete(target);
      setProjection(undefined);
    }
    return () => {
      invalidate();
    };
  }, [account, signedIn, target, peer?.bridgeInstanceId, issue, invalidate]);

  useLayoutEffect(() => {
    setOpening(undefined);
    if (!sendingRef.current) {
      epochRef.current++;
      readingRef.current = false;
    }
  }, [active, project, page, reload]);

  const chatActive = snapshot?.chat?.messages.some(m => m.workReturn
    ? m.workReturn.phase === "queued" || m.workReturn.phase === "running"
    : m.state === "pending" && !m.id.startsWith("entry:"));
  usePolling(async () => {
    if (readingRef.current || sendingRef.current)
      return;
    readingRef.current = true;
    const token = epochRef.current;
    try {
      const status = await councilRequest(target, peer, { op: "status" });
      if (token !== epochRef.current)
        return;
      if (!status.signedIn) {
        account.get(target)?.clearUnsent();
        account.delete(target);
        setProjection(undefined);
        setFailure("signIn");
        return;
      }
      const { scopeId, enabled } = status;
      let book = account.get(target);
      if (current && current.scopeId !== scopeId) {
        liveRef.current = undefined;
        setProjection(undefined);
        setNotice(undefined);
      }
      if (book?.scopeId !== scopeId) {
        const storage = await storageKey(identity, target, scopeId);
        if (token !== epochRef.current)
          return;
        book = new Book(scopeId, storage, storageChanged);
        account.set(target, book);
      }
      if (!enabled)
        book.clearUnsent();
      const base = { account, target, scopeId, enabled, book, automationDefaults: status.automationDefaults, automationRevision: status.automationRevision, reviewFollowsMain: status.reviewFollowsMain, briefKeys: status.briefKeys };
      if (current?.scopeId !== scopeId || !enabled || !active)
        setProjection(base);
      if (enabled && active) {
        const memoryProject = current?.scopeId === scopeId ? project : undefined;
        const cached = current?.scopeId === scopeId && current.memoryProject === memoryProject ? current.snapshot : undefined;
        const input = { ...councilReadPage(scopeId, memoryProject, page, cached), ...book.receiptPage() };
        function showChat(preview: CouncilSnapshot) {
          if (token === epochRef.current)
            setOpening(preview);
        }
        const preview = open && !settings && status.chatHome === true && !current?.snapshot;
        const snapshot = await councilFetchPage(input, cached, request => councilRequest(target, peer, request), preview ? showChat : undefined);
        if (token !== epochRef.current)
          return;
        const settled = book.reconcile(snapshot.receipts);
        if (settled)
          setNotice(settled.status === "saved" ? undefined : receiptNotice(settled));
        const running = runningSessions(snapshot, memoryProject, current?.book === book ? current.running : undefined);
        setProjection({ ...base, snapshot, running, briefKeys: snapshot.briefKeys, memoryProject, at: Date.now() });
      }
      setFailure(undefined);
    }
    catch (error) {
      if (token === epochRef.current) {
        const problem = councilError(error);
        setFailure(problem === "unconfirmed" ? "loadError" : problem);
        if (problem === "access")
          setProjection(undefined);
      }
    }
    finally {
      if (token === epochRef.current) {
        readingRef.current = false;
        setOpening(undefined);
        setChecking(false);
      }
    }
  }, active ? (chatActive ? 2500 : 15_000) : 60_000, {
    enabled: signedIn && !issue && !!(preference || preferenceError),
    deps: [account, target, peer?.bridgeInstanceId, project, page, active, reload],
  });

  const problem = !signedIn ? "signIn" : issue ?? failure ?? (current?.book.storageError ? "loadError" : checking || opening ? "checking" : undefined);
  const writable = !problem && !busy && !!current;
  useLayoutEffect(() => {
    liveRef.current = writable ? current : undefined;
    return () => {
      liveRef.current = undefined;
    };
  }, [writable, current]);
  const canSend = writable && !!snapshot?.agentAvailable && (!peer || peer.agentAvailable);
  const locked = (change: CouncilMutation) => {
    if (change.op === "submit" && snapshot?.entries.some(item => item.kind === "work" && (item.status === "pending" || item.status === "unknown") && item.text.trim() === change.text.trim() && (!change.sessionId || item.sessionId === change.sessionId) && (!change.projectId || item.projectId === change.projectId)))
      return true;
    return current?.book.hasPending(change) || current?.book.answered.has(lockKey(change));
  };

  // Read on demand only. A preview or suggestion must never replace the live
  // projection (in particular, its receipts and project-scoped memory).
  async function inspect<T>(request: Inspection, read: (view: CouncilSnapshot) => T | Promise<T>): Promise<T> {
    if (!current?.enabled || liveRef.current !== current || !snapshot || !writable || sendingRef.current)
      throw new Error("COUNCIL_BLOCKED");
    const token = epochRef.current;
    try {
      const view = await councilRequest(target, peer, { ...request, scopeId: current.scopeId });
      const check = () => {
        const live = liveRef.current;
        // A background board refresh can land between any two suggestion
        // pages. Only read-only polls of the same scan can outlive a projection.
        const scan = live?.snapshot?.discovery;
        const sameScan = request.op === "discoverProjects" && request.action === "poll"
          && live?.enabled && live.book === current.book && scan?.state === "ready"
          && view.discovery?.state === "ready" && view.discovery.generation === scan.generation
          && view.discovery.targetId === scan.targetId;
        if (token !== epochRef.current || (live !== current && !sameScan))
          throw new Error("COUNCIL_STALE");
      };
      check();
      const value = await read(view);
      check();
      return value;
    }
    catch (error) {
      if (token === epochRef.current && councilError(error) === "access") {
        invalidate();
        readingRef.current = false;
        setProjection(undefined);
        setFailure("access");
        refresh();
      }
      throw error;
    }
  }

  async function mutate(change: CouncilMutation, draftKey?: string): Promise<CouncilReceipt | undefined> {
    if (!current || liveRef.current !== current || !writable || sendingRef.current || locked(change))
      return;
    if (change.op !== "enable" && (!current.enabled || !snapshot))
      return;
    if ((change.op === "chat" || change.op === "setChatModel") && !snapshot?.chat)
      return;
    if ((change.op === "answer" || change.op === "submit" || change.op === "chat") && !canSend)
      return;
    const { scopeId, book } = current;
    const requestId = crypto.randomUUID();
    const message = (code: string) => code === "conflict" && change.op === "submit" && change.sessionId ? "submitChanged" : code;
    const item = book.reserve(change, requestId, draftKey);
    if (!item)
      return;
    const token = ++epochRef.current;
    readingRef.current = false;
    sendingRef.current = true;
    setBusy(true);
    setNotice(undefined);
    try {
      const result = await councilRequest(target, peer, { ...change, requestId, scopeId });
      if (token !== epochRef.current)
        return;
      const receipts = result.receipt ? [result.receipt, ...result.receipts] : result.receipts;
      const receipt = receipts.find(r => r.requestId === requestId && (r.status === item.expected || r.status === "rejected"))
        ?? receipts.find(r => r.requestId === requestId && (r.status === "pending" || r.status === "unknown"));
      const unchanged = book.unchanged(item);
      book.reconcile(receipts);
      if (!result.enabled)
        book.clearUnsent();
      setProjection({ ...current, running: result.enabled ? runningSessions(result) : undefined, enabled: result.enabled, automationDefaults: result.automationDefaults, automationRevision: result.automationRevision, reviewFollowsMain: result.reviewFollowsMain, briefKeys: result.briefKeys, snapshot: result.enabled ? result : undefined, memoryProject: undefined, at: Date.now() });
      if (!receipt)
        throw new Error("COUNCIL_NO_RECEIPT");
      setNotice(receipt.status === "saved" ? undefined : message(receiptNotice(receipt)));
      // A successful caller may reset its editor or navigate away. A later
      // edit owns this slot now; the receipt still belongs on the board.
      return unchanged ? receipt : undefined;
    }
    catch (error) {
      if (token !== epochRef.current)
        return;
      const code = councilError(error);
      // Scope/transport/projection failures are possible after admission.
      // Only explicit pre-admission refusals can release without a receipt.
      const reason = /\bCOUNCIL_[A-Z_]+\b/.exec(String(error))?.[0].slice("COUNCIL_".length);
      // These model probes precede receipt reservation. A failure after
      // admission is always reported as unknown, never as a catalog error.
      const catalogOffline = reason === "AGENT_UNAVAILABLE" && ((change.op === "setReviewPolicy" && change.mode !== "off") || change.op === "chat" || change.op === "setChatModel");
      if (reason && (catalogOffline || /^(?:CONFLICT|INVALID|STALE|NOT_FOUND|AUTH_REQUIRED|FORBIDDEN|MODEL_UNAVAILABLE|PAUSED|TRIAL_BLOCKED|DUTY_BLOCKED|MEMORY_BLOCKED)$/.test(reason) || (change.op === "snooze" && reason === "LIMIT") || (change.op === "controlDuty" && reason === "EXPIRED")))
        book.reconcile([{ requestId, status: "rejected" }]);
      if (code === "access")
        setProjection(undefined);
      setNotice(message(code));
    }
    finally {
      if (token === epochRef.current) {
        sendingRef.current = false;
        setBusy(false);
        refresh();
      }
    }
  }

  function select(value: string) {
    if (value !== target) {
      liveRef.current = undefined;
      invalidate();
      setProject(undefined);
      setProjection(undefined);
      setSelection({ account, target: value });
    }
  }

  function setHome(value: boolean) {
    if (!current?.enabled || !writable || !preference)
      return;
    const binding = value ? current.book.storage : null;
    try {
      if (value)
        localStorage.setItem(preference.key, JSON.stringify({ target, binding }));
      else
        localStorage.removeItem(preference.key);
      setUpdated({ account, binding });
    }
    catch {
      setNotice("loadError");
    }
  }

  return {
    home: !!current && current.book.storage === (updated?.account === account ? updated.binding : preference?.binding),
    setHome,
    startup: !!current?.enabled && !problem && current.book.storage === preference?.binding,
    newBriefs: !!current?.enabled && !problem && councilNewBriefs(current.briefKeys, current.book.seen),
    target,
    peer,
    peers,
    select,
    host,
    problem,
    notice,
    busy,
    refresh,
    inspect,
    mutate,
    writable,
    canSend,
    settings,
    setSettings,
    enabled: !!current?.enabled,
    automationDefaults: !current?.enabled && (current?.automationDefaults === true || current?.automationRevision !== undefined),
    automationRevision: current?.automationRevision,
    reviewFollowsMain: current?.reviewFollowsMain,
    snapshot,
    running: problem || peer?.agentAvailable === false ? undefined : current?.running,
    opening: open && !settings && !issue && !snapshot && current?.scopeId === opening?.scopeId ? opening : undefined,
    at: current?.at,
    locked,
    setProject,
    page,
    setPage,
    memoryProject: current?.memoryProject,
    binding: JSON.stringify([target, current?.scopeId]),
    book: current?.book,
  };
}

export type Council = ReturnType<typeof useCouncil>;
export type Board = Council & { snapshot: CouncilSnapshot; book: Book };

/** Mount each editor keyed by its immutable receiver and revision. */
export function useCouncilDraft<T>(board: Board, key: string, initial: T) {
  const { drafts } = board.book;
  const [, redraw] = useReducer((n: number) => n + 1, 0);
  const value = drafts.has(key) ? drafts.get(key) as T : initial;
  function update(next: T) {
    drafts.set(key, next);
    redraw();
  }
  return [value, update] as const;
}
