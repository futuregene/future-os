import type { CliAdapterArgs, CliAdapterStatus } from "../../integrations/agent/providers";
import { useEffect, useState } from "react";
import { onFutureEvent } from "../../lib/futureEvents";
import { useAsyncResource } from "../../lib/useAsyncResource";
import { useHostCatalogueInvalidation } from "../remote-peer/remoteHostCatalog";

export type AdapterRequest = (...args: CliAdapterArgs) => Promise<CliAdapterStatus>;

/** Providers and Models follow the same host, including discovery already in progress. */
export function useCliAdapter(request: AdapterRequest | null, desktopId?: string, onChanged?: () => void) {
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
