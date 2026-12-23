import type { BuiltinProvider, CliAdapterArgs, CustomProvider, ProvidersView } from "../../integrations/agent/providers";
import type { CustomProviderSubmit } from "../settings/CustomProviderDialog";
import type { RemotePeer } from "./remotePeerClient";
import { KeyRound, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { BuiltinProviderKeyDialog } from "../settings/BuiltinProviderKeyDialog";
import { CliAdapterSettings } from "../settings/CliAdapterSettings";
import { CustomProviderDialog } from "../settings/CustomProviderDialog";
import { SettingsList, SettingsRow, SettingsSection } from "../settings/SettingsPrimitives";
import { peerBadgeText } from "./peerIcons";
import { forgetHostCatalogue, hostModels } from "./remoteHostCatalog";
import {
  deleteRemoteCustomProvider,
  listRemoteProviders,
  probeRemoteThinkingLevel,
  remoteCodexAdapter,
  remoteOpencodeAdapter,
  updateRemoteBuiltinProvider,
  upsertRemoteCustomProvider,
} from "./remotePeerClient";

/**
 * Another computer's providers and API keys.
 *
 * The two dialogs are this app's own — the shape of a write to a host is the
 * same shape this app writes locally, and the validation is the same backend
 * code either way. What differs is where the write lands, which is the only
 * thing this panel supplies. The custom-provider dialog's "detect thinking
 * levels" button is wired the same way: the probe runs on the host, so the
 * answer is about the request that host will send.
 *
 * A key is never read back: the view carries `hasApiKey`, so a key can be set or
 * cleared from here but never displayed. That is the host's contract, not a
 * choice made here.
 */
export function RemoteProvidersPanel({
  available,
  peer,
}: {
  available: boolean;
  peer: RemotePeer;
}) {
  const { t } = useTranslation("remotePeer");
  const { t: tSettings } = useTranslation("settings");
  const [view, setView] = useState<ProvidersView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [hint, setHint] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [editing, setEditing] = useState<CustomProvider | null>(null);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [editingBuiltin, setEditingBuiltin] = useState<BuiltinProvider | null>(null);
  const [removing, setRemoving] = useState<CustomProvider | null>(null);

  const codex = useCallback((...args: CliAdapterArgs) => remoteCodexAdapter(peer.desktopId, ...args), [peer.desktopId]);
  const opencode = useCallback((...args: CliAdapterArgs) => remoteOpencodeAdapter(peer.desktopId, ...args), [peer.desktopId]);
  const load = useCallback(async () => {
    setError(null);
    try {
      setView(await listRemoteProviders(peer.desktopId));
    }
    catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    }
  }, [peer.desktopId]);

  useEffect(() => {
    void load();
  }, [load]);

  async function write(run: () => Promise<ProvidersView>): Promise<boolean> {
    setBusy(true);
    setHint(null);
    setError(null);
    try {
      setView(await run());
      return true;
    }
    catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
      return false;
    }
    finally {
      setBusy(false);
    }
  }

  async function submitCustom(input: CustomProviderSubmit) {
    await write(() => upsertRemoteCustomProvider(peer.desktopId, input));
    setDialogOpen(false);
  }

  /**
   * One built-in write, key and base URL together.
   *
   * `updateApiKey` follows whether the dialog touched the key at all: the host
   * reads an absent key as "leave it", so a save that only changed the base URL
   * must not clear the key by sending it empty.
   */
  async function submitBuiltin(
    provider: BuiltinProvider,
    payload: { apiKey?: string | null; baseUrl?: string },
  ) {
    const saved = await write(() => updateRemoteBuiltinProvider(peer.desktopId, {
      apiKey: payload.apiKey,
      baseUrl: payload.baseUrl,
      id: provider.id,
      updateApiKey: payload.apiKey !== undefined,
    }));
    setEditingBuiltin(null);
    if (!saved)
      return;
    setHint(payload.apiKey === null
      ? tSettings("providers.keyCleared", { provider: provider.name })
      : tSettings("providers.keySaved", { provider: provider.name }));
  }

  async function removeCustom(provider: CustomProvider) {
    await write(() => deleteRemoteCustomProvider(peer.desktopId, provider.id));
    setRemoving(null);
  }

  const custom = view?.custom ?? [];
  const builtin = view?.builtin ?? [];

  const machine = peerBadgeText(peer, peer.desktopId);
  const adapters = (["codex", "opencode"] as const).filter(adapter => available && peer.features.includes(`${adapter}_adapter_v1`));
  const disabled = !available || busy;

  function providerTitle(provider: CustomProvider | BuiltinProvider) {
    const count = "models" in provider ? provider.models.length : provider.modelCount;
    const status = "requiresBaseUrl" in provider && provider.requiresBaseUrl
      ? t("providersBaseUrlNeeded")
      : tSettings(provider.hasApiKey ? "providers.hasApiKey" : "providers.noApiKey");
    return (
      <span className="flex flex-wrap items-baseline gap-x-4 gap-y-0.5">
        <span className="min-w-0 flex-auto truncate" title={provider.name}>{provider.name}</span>
        <span className="flex flex-wrap gap-x-4 text-xs font-normal text-ink-muted">
          <span className="w-20 tabular-nums">{tSettings("providers.modelsCount", { count })}</span>
          <span className="w-28 text-ink-soft">{provider.id === "future" ? t("providersManaged") : status}</span>
        </span>
      </span>
    );
  }

  return (
    <div className="space-y-5">
      <p className="flex items-center gap-2 text-xs leading-5 text-ink-soft">
        <KeyRound aria-hidden className="size-3.5 shrink-0" />
        {t("providersKeyPrivacy", { name: machine })}
      </p>
      {error && <p className="text-xs text-danger" role="alert">{error}</p>}
      {hint && <p className="text-xs text-ink-muted" role="status">{hint}</p>}
      {!view && !error && <p className="text-xs text-ink-muted">{tSettings("providers.loading")}</p>}

      {view && (
        <SettingsSection
          title={t("providersCustom")}
          action={(
            <Button
              disabled={disabled}
              onClick={() => {
                setEditing(null);
                setDialogOpen(true);
              }}
              size="sm"
            >
              {t("providersAdd")}
            </Button>
          )}
        >
          {custom.length === 0 && <p className="text-xs text-ink-muted">{t("providersNone")}</p>}
          {custom.length > 0 && (
            <SettingsList>
              {custom.map(provider => removing?.id === provider.id
                ? (
                    <SettingsRow
                      compact
                      key={provider.id}
                      title={<span className="wrap-anywhere">{t("providersRemoveConfirm", { host: machine, name: provider.name })}</span>}
                    >
                      <Button disabled={busy} onClick={() => setRemoving(null)} size="xs" variant="ghost">
                        {tSettings("providers.cancel")}
                      </Button>
                      <Button disabled={disabled} onClick={() => void removeCustom(provider)} size="xs" variant="danger-soft">
                        {tSettings("providers.confirmRemove")}
                      </Button>
                    </SettingsRow>
                  )
                : (
                    <SettingsRow compact key={provider.id} title={providerTitle(provider)}>
                      <div className="flex w-28 justify-end gap-1">
                        <Button
                          disabled={disabled}
                          onClick={() => {
                            setEditing(provider);
                            setDialogOpen(true);
                          }}
                          size="xs"
                          variant="ghost"
                        >
                          {tSettings("providers.edit")}
                        </Button>
                        <Button
                          aria-label={`${tSettings("providers.remove")} · ${provider.name}`}
                          className="text-ink-muted hover:text-danger"
                          disabled={disabled}
                          onClick={() => setRemoving(provider)}
                          size="xs"
                          title={tSettings("providers.remove")}
                          variant="ghost"
                        >
                          <Trash2 aria-hidden className="size-3.5" />
                          <span className="sr-only">{tSettings("providers.remove")}</span>
                        </Button>
                      </div>
                    </SettingsRow>
                  ))}
            </SettingsList>
          )}
        </SettingsSection>
      )}

      {adapters.length > 0 && (
        <SettingsSection title={tSettings("providers.cliTitle")}>
          <SettingsList>
            {adapters.map(adapter => (
              <CliAdapterSettings
                key={`${peer.desktopId}:${adapter}`}
                adapter={adapter}
                desktopId={peer.desktopId}
                request={adapter === "codex" ? codex : opencode}
                onChanged={() => {
                  forgetHostCatalogue(peer.desktopId, "models");
                  void hostModels(peer.desktopId).catch(() => undefined);
                }}
              />
            ))}
          </SettingsList>
        </SettingsSection>
      )}

      {builtin.length > 0 && (
        <SettingsSection title={t("providersBuiltin")}>
          <SettingsList>
            {builtin.map(provider => (
              <SettingsRow compact key={provider.id} title={providerTitle(provider)}>
                <div className="flex min-h-7 w-28 justify-end">
                  {provider.id !== "future" && (
                    <Button disabled={disabled} onClick={() => setEditingBuiltin(provider)} size="xs" variant="ghost">
                      {provider.hasApiKey ? t("providersChangeKey") : tSettings("providers.set")}
                    </Button>
                  )}
                </div>
              </SettingsRow>
            ))}
          </SettingsList>
        </SettingsSection>
      )}

      <CustomProviderDialog
        existing={[...builtin, ...custom].map(provider => ({ id: provider.id, name: provider.name }))}
        initial={editing}
        onClose={() => setDialogOpen(false)}
        // Thinking-level detection runs on the host, against the provider being
        // edited there — the same probe this app runs for its own — so the
        // levels offered are the ones that host will accept after a save.
        // Without a live connection the control is hidden rather than failing
        // on the first round trip.
        onProbe={available ? input => probeRemoteThinkingLevel(peer.desktopId, input) : undefined}
        onSubmit={submitCustom}
        open={dialogOpen}
      />

      {/* Rendered only with a provider in hand, so the write is bound to the
          provider the dialog was opened for rather than to whatever is in state
          when it is submitted. */}
      {editingBuiltin
        ? (
            <BuiltinProviderKeyDialog
              description={t("providersKeyOnHost", { name: machine })}
              onClose={() => setEditingBuiltin(null)}
              onSubmit={payload => submitBuiltin(editingBuiltin, payload)}
              open
              provider={editingBuiltin}
            />
          )
        : null}
    </div>
  );
}
