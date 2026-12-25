import type { CouncilMutation, CouncilReceipt, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";
import type { RemotePeer } from "../remote-peer/remotePeerClient";
import { useCallback, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { usePolling } from "../../lib/usePolling";
import { peerBadgeText } from "../remote-peer/peerIcons";
import { councilError, councilRequest, operationKey, peerKey, targetIssue } from "./client";

type Inspection = Omit<Extract<CouncilRequest, { op: "preview" }>, "scopeId"> | Omit<Extract<CouncilRequest, { op: "suggest" }>, "scopeId">;

interface Book {
  scopeId: string;
  drafts: Map<string, unknown>;
  pending: Map<string, { requestId: string; op: CouncilMutation["op"]; draftKey?: string; draft?: unknown }>;
  answered: Set<string>;
}

interface Projection {
  account: Map<string, Book>;
  target: string;
  scopeId: string;
  enabled: boolean;
  snapshot?: CouncilSnapshot;
  memoryProject?: string;
  at?: number;
  book: Book;
}

function reconcile(book: Book, receipts: CouncilReceipt[]) {
  for (const [key, { requestId, op, draftKey, draft }] of book.pending) {
    const receipt = receipts.find(item => item.requestId === requestId);
    const confirmed = op === "answer" || op === "submit" ? "accepted" : "saved";
    if (receipt && (receipt.status === confirmed || receipt.status === "rejected")) {
      book.pending.delete(key);
      // A late confirmation may clear the original draft, never a newer edit.
      if (receipt.status === confirmed && draftKey && book.drafts.get(draftKey) === draft)
        book.drafts.delete(draftKey);
      if (receipt.status === "accepted" && op === "answer")
        book.answered.add(key);
    }
  }
}

/** One active execution host. The shell retains unsent text, never credentials or a second live feed. */
export function useCouncil(signedIn: boolean, identity: string | null, peers: RemotePeer[], open: boolean) {
  const { t } = useTranslation("council");
  const [target, setTarget] = useState("");
  const [settings, setSettings] = useState(false);
  const [project, setProject] = useState<string>();
  const [projection, setProjection] = useState<Projection>();
  const [notice, setNotice] = useState<string>();
  const [failure, setFailure] = useState<string>();
  const [busy, setBusy] = useState(false);
  const { account } = useMemo(() => ({ account: new Map<string, Book>(), signedIn, identity }), [signedIn, identity]);
  const peer = peers.find(item => peerKey(item) === target);
  const issue = targetIssue(peer, target);
  const active = open || settings;
  const host = target ? t("remote", { name: peer ? peerBadgeText(peer, peer.desktopId) : t("revoked") }) : t("local");
  const current = signedIn && projection?.account === account && projection.target === target && issue !== "revoked" && issue !== "unsupported" ? projection : undefined;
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
    setFailure(undefined);
    setNotice(undefined);
    setChecking(true);
    if (!signedIn) {
      setTarget("");
      setProjection(undefined);
    }
    if (issue === "revoked" || issue === "unsupported") {
      account.delete(target);
      setProjection(undefined);
    }
    return () => {
      invalidate();
    };
  }, [account, signedIn, target, peer?.bridgeInstanceId, issue, invalidate]);

  useLayoutEffect(() => {
    if (!sendingRef.current) {
      epochRef.current++;
      readingRef.current = false;
    }
  }, [active, project, reload]);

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
        account.delete(target);
        setProjection(undefined);
        setFailure("signIn");
        return;
      }
      const { scopeId, enabled } = status;
      const oldBook = account.get(target);
      if (current && current.scopeId !== scopeId)
        setNotice(undefined);
      const book: Book = oldBook?.scopeId === scopeId && enabled ? oldBook : { scopeId, drafts: new Map(), pending: new Map(), answered: new Set() };
      account.set(target, book);
      const base = { account, target, scopeId, enabled, book };
      if (current?.scopeId !== scopeId || !enabled || !active)
        setProjection(base);
      if (enabled && active) {
        const memoryProject = current?.scopeId === scopeId ? project : undefined;
        const snapshot = await councilRequest(target, peer, { op: "snapshot", scopeId, projectId: memoryProject });
        if (token !== epochRef.current)
          return;
        reconcile(book, snapshot.receipts);
        setProjection({ ...base, snapshot, memoryProject, at: Date.now() });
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
        setChecking(false);
      }
    }
  }, active ? 15_000 : 60_000, {
    enabled: signedIn && !issue,
    deps: [account, target, peer?.bridgeInstanceId, project, active, reload],
  });

  const snapshot = current?.snapshot;
  const problem = !signedIn ? "signIn" : issue ?? failure ?? (checking ? "checking" : undefined);
  const writable = !problem && !busy && !!current;
  const canSend = writable && !!snapshot?.agentAvailable && (!peer || peer.agentAvailable);
  const locked = (change: CouncilMutation) => {
    const key = operationKey(change);
    if (change.op === "submit" && snapshot?.entries.some(item => item.kind === "work" && (item.status === "pending" || item.status === "unknown") && item.text.trim() === change.text.trim() && (!change.sessionId || item.sessionId === change.sessionId) && (!change.projectId || item.projectId === change.projectId)))
      return true;
    return current?.book.pending.has(key) || current?.book.answered.has(key);
  };

  // Read on demand only. A preview or suggestion must never replace the live
  // projection (in particular, its receipts and project-scoped memory).
  async function inspect<T>(request: Inspection, read: (view: CouncilSnapshot) => T | Promise<T>): Promise<T> {
    if (!current?.enabled || !snapshot || !writable || sendingRef.current)
      throw new Error("COUNCIL_BLOCKED");
    const token = epochRef.current;
    try {
      const view = await councilRequest(target, peer, { ...request, scopeId: current.scopeId });
      const value = await read(view);
      if (token !== epochRef.current)
        throw new Error("COUNCIL_STALE");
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
    if (!current || !writable || sendingRef.current || locked(change))
      return;
    if (change.op !== "enable" && (!current.enabled || !snapshot))
      return;
    if ((change.op === "answer" || change.op === "submit") && !canSend)
      return;
    const token = ++epochRef.current;
    readingRef.current = false;
    sendingRef.current = true;
    setBusy(true);
    setNotice(undefined);
    const { scopeId, book } = current;
    const key = operationKey(change);
    const requestId = crypto.randomUUID();
    book.pending.set(key, { requestId, op: change.op, draftKey, draft: draftKey ? book.drafts.get(draftKey) : undefined });
    try {
      const result = await councilRequest(target, peer, { ...change, requestId, scopeId });
      if (token !== epochRef.current)
        return;
      const receipt = result.receipt;
      if (!result.enabled)
        account.delete(target);
      setProjection({ ...current, enabled: result.enabled, snapshot: result.enabled ? result : undefined, memoryProject: undefined, at: Date.now() });
      if (!receipt || receipt.requestId !== requestId)
        throw new Error("COUNCIL_NO_RECEIPT");
      reconcile(book, [receipt]);
      const reason = receipt.detail && councilError(receipt.detail);
      setNotice(receipt.status === "rejected" && reason && reason !== "unconfirmed" ? reason : `receipt.${receipt.status}`);
      return receipt;
    }
    catch (error) {
      if (token !== epochRef.current)
        return;
      const code = councilError(error);
      if (code !== "unconfirmed")
        book.pending.delete(key);
      if (code === "access")
        setProjection(undefined);
      setNotice(code);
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
      setProject(undefined);
      setProjection(undefined);
      setTarget(value);
    }
  }

  return {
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
    setSettings,
    enabled: !!current?.enabled,
    snapshot,
    at: current?.at,
    locked,
    setProject,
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
