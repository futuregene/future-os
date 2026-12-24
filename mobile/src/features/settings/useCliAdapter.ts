import { useCallback, useEffect, useRef, useState } from "react";
import { useRemoteControls } from "../../remote/RemoteContext";
import type { CliAdapterArgs } from "../../remote/useDesktopManagement";
import { useDesktopResource } from "./useDesktopResource";

export const CLI_ADAPTERS = ["codex", "opencode", "agy"] as const;
export type CliAdapter = typeof CLI_ADAPTERS[number];

/** Both settings pages use the paired desktop's adapter, never the current chat's. */
export function useCliAdapter(adapter: CliAdapter) {
  const remote = useRemoteControls();
  const supported = remote.capabilities?.has(`${adapter}_adapter_v1`) ?? false;
  const request = remote[`${adapter}Adapter`];
  const load = useCallback(() => request("status"), [request]);
  const resource = useDesktopResource(load, remote.desktopSettingsRevision, supported && remote.desktopReadable);
  const { data, failed, reload } = resource;
  const writing = useRef(false);
  const [pending, setPending] = useState<CliAdapterArgs | null>(null);
  const [saveFailed, setSaveFailed] = useState(false);
  useEffect(() => {
    if (failed || pending || data?.state !== "checking") return;
    const timer = setTimeout(() => void reload(), 1500);
    return () => clearTimeout(timer);
  }, [data, failed, pending, reload]);

  async function change(...args: CliAdapterArgs) {
    if (!data || failed || writing.current) return;
    writing.current = true;
    setPending(args);
    setSaveFailed(false);
    try {
      await request(...args);
      void remote.refreshModels();
    } catch {
      setSaveFailed(true);
    } finally {
      // A lost reply need not mean the setting was left unchanged.
      await reload();
      writing.current = false;
      setPending(null);
    }
  }

  return { ...resource, supported, change, pending, saveFailed };
}
