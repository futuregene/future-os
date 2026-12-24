import type { CliAdapterArgs } from "../../integrations/agent/providers";
import { useEffect, useMemo, useState } from "react";
import { agyAdapter, codexAdapter, opencodeAdapter } from "../../integrations/agent/providers";
import { onFutureEvent } from "../../lib/futureEvents";
import { useAsyncResource } from "../../lib/useAsyncResource";
import { useHostCatalogueInvalidation } from "../remote-peer/remoteHostCatalog";
import { remoteAgyAdapter, remoteCodexAdapter, remoteOpencodeAdapter } from "../remote-peer/remotePeerClient";

export const CLI_ADAPTERS = ["codex", "opencode", "agy"] as const;
export type CliAdapter = typeof CLI_ADAPTERS[number];

/** Providers and Models follow the same host, including discovery already in progress. */
export function useCliAdapter(adapter: CliAdapter | null, desktopId?: string, onChanged?: () => void) {
  const request = useMemo(() => {
    if (!adapter)
      return null;
    if (desktopId === undefined)
      return { codex: codexAdapter, opencode: opencodeAdapter, agy: agyAdapter }[adapter];
    const remote = { codex: remoteCodexAdapter, opencode: remoteOpencodeAdapter, agy: remoteAgyAdapter }[adapter];
    return (...args: CliAdapterArgs) => remote(desktopId, ...args);
  }, [adapter, desktopId]);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const [revision, setRevision] = useState(0);
  const { data, error, loading, reload } = useAsyncResource(
    async () => request?.("status") ?? null,
    [request, revision],
    null,
  );
  const pending = saving || loading;
  useEffect(() => desktopId ? undefined : onFutureEvent("providers-changed", reload), [desktopId, reload]);
  useHostCatalogueInvalidation(request ? desktopId ?? null : null, (domain) => {
    if (domain === "models")
      reload();
  });
  useEffect(() => {
    if (error || pending || data?.state !== "checking")
      return;
    const timer = window.setTimeout(reload, 1500);
    return () => window.clearTimeout(timer);
  }, [data, error, pending, reload]);

  async function change(...args: CliAdapterArgs) {
    if (!request || pending || error || !data)
      return;
    setFailed(false);
    setSaving(true);
    try {
      await request(...args);
      onChanged?.();
    }
    catch {
      setFailed(true);
    }
    finally {
      // A timed-out write can still have changed the host. Reconcile before
      // building the next allowlist; a silent refresh would leave stale rows active.
      setRevision(value => value + 1);
      setSaving(false);
    }
  }

  return { data, error, pending, failed, reload, change };
}
