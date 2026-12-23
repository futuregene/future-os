import type { RemotePeer, RemoteWorkspaceRow } from "./remotePeerClient";
import { Pin, Plus, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { TextInput } from "../../components/ui/TextInput";
import { SettingsList, SettingsRow, SettingsSection } from "../settings/SettingsPrimitives";
import { peerBadgeText } from "./peerIcons";
import {
  createRemoteWorkspace,
  deleteRemoteWorkspace,
  listRemoteWorkspaces,
  setRemoteWorkspacePinned,
} from "./remotePeerClient";
import { RemoteWorkspaceRenameDialog } from "./RemoteWorkspaceRenameDialog";

/**
 * Another computer's workspaces.
 *
 * A workspace is a directory on that machine, so this is where its folders are
 * named and ordered — not a way to reach into them. Creating one registers a
 * path that must already exist there, which is why the path is typed rather
 * than picked: this machine has no folder picker for another machine's disk.
 *
 * Removing one takes that workspace's conversations with it, so it confirms
 * first and says what it is about to do.
 */
export function RemoteWorkspacesPanel({
  available,
  onChanged,
  peer,
}: {
  available: boolean;
  /** A workspace change can rename or remove conversations, so the host is re-read. */
  onChanged: () => void;
  peer: RemotePeer;
}) {
  const { t } = useTranslation("remotePeer");
  const [workspaces, setWorkspaces] = useState<RemoteWorkspaceRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [path, setPath] = useState("");
  const [name, setName] = useState("");
  const [adding, setAdding] = useState(false);
  const [renaming, setRenaming] = useState<RemoteWorkspaceRow | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);

  const load = useCallback(async () => {
    setError(null);
    try {
      setWorkspaces(await listRemoteWorkspaces(peer.desktopId));
    }
    catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setLoading(false);
    }
  }, [peer.desktopId]);

  useEffect(() => {
    void load();
  }, [load]);

  async function run(action: () => Promise<void>): Promise<void> {
    setBusy(true);
    setError(null);
    try {
      await action();
      // A rename or removal changes the conversation list too, so it is re-read
      // rather than patched here.
      onChanged();
    }
    catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    }
    finally {
      setBusy(false);
    }
  }

  async function add() {
    // The button is closed without a path, so this only runs with one.
    await run(async () => {
      await createRemoteWorkspace(peer.desktopId, path, name);
      setAdding(false);
      setPath("");
      setName("");
      setWorkspaces(await listRemoteWorkspaces(peer.desktopId));
    });
  }

  const closed = !available || busy;

  const canPin = peer.features.includes("workspace_pinning_v1");
  const machine = peerBadgeText(peer, peer.desktopId);

  return (
    <SettingsSection
      title={loading ? t("workspacesLoading") : t("workspaceCount", { count: workspaces.length })}
      action={!adding && (
        <Button
          disabled={closed || loading}
          leftIcon={<Plus aria-hidden className="size-3.5" />}
          onClick={() => {
            setRemoving(null);
            setAdding(true);
          }}
          size="sm"
        >
          {t("workspaceAddAction")}
        </Button>
      )}
    >
      {error && <p className="text-xs text-danger" role="alert">{error}</p>}
      {adding && (
        <form
          className="flex flex-wrap items-end gap-3 rounded-lg border border-line-soft p-4"
          onSubmit={(event) => {
            event.preventDefault();
            if (!closed && path.trim())
              void add();
          }}
        >
          <label className="min-w-0 flex-[2_1_16rem] space-y-1 text-xs text-ink-soft">
            {t("workspacesPathLabel")}
            <TextInput
              aria-label={t("workspacesPathLabel")}
              disabled={closed}
              onChange={event => setPath(event.target.value)}
              placeholder={t("workspacesPathPlaceholder")}
              value={path}
            />
          </label>
          <label className="min-w-0 flex-[1_1_10rem] space-y-1 text-xs text-ink-soft">
            {t("workspacesNameLabel")}
            <TextInput aria-label={t("workspacesNameLabel")} disabled={closed} onChange={event => setName(event.target.value)} value={name} />
          </label>
          <div className="ml-auto flex gap-2">
            <Button
              disabled={busy}
              onClick={() => {
                setAdding(false);
                setName("");
                setPath("");
              }}
              size="sm"
              type="button"
              variant="ghost"
            >
              {t("cancel")}
            </Button>
            <Button disabled={closed || !path.trim()} size="sm" type="submit" variant="primary">{t("workspacesAdd")}</Button>
          </div>
          <p className="w-full text-xs text-ink-muted">{t("workspacesAddHint")}</p>
        </form>
      )}
      {!loading && !error && workspaces.length === 0 && <p className="text-sm text-ink-muted">{t("workspacesEmpty")}</p>}
      {workspaces.length > 0 && (
        <SettingsList>
          {workspaces.map(workspace => (
            <div key={workspace.id}>
              <SettingsRow
                compact
                description={<span className="block truncate" title={workspace.path}>{workspace.path}</span>}
                title={(
                  <span className="flex items-center gap-1.5">
                    {workspace.pinned && <Pin aria-hidden className="size-3 shrink-0 text-accent" />}
                    <span className="truncate" title={workspace.name}>{workspace.name}</span>
                  </span>
                )}
              >
                {removing !== workspace.id && (
                  <div className="flex items-center gap-1">
                    {canPin && (
                      <Button
                        disabled={closed}
                        onClick={() => void run(async () => {
                          await setRemoteWorkspacePinned(peer.desktopId, workspace.id, !workspace.pinned);
                          setWorkspaces(await listRemoteWorkspaces(peer.desktopId));
                        })}
                        size="xs"
                        variant="ghost"
                      >
                        {t(workspace.pinned ? "workspacesUnpin" : "workspacesPin")}
                      </Button>
                    )}
                    <Button
                      aria-label={t("renameWorkspaceTitle", { name: workspace.name })}
                      disabled={closed}
                      onClick={() => {
                        setRemoving(null);
                        setRenaming(workspace);
                      }}
                      size="xs"
                      variant="ghost"
                    >
                      {t("common:rename")}
                    </Button>
                    <Button
                      aria-label={`${t("workspacesRemove")} · ${workspace.name}`}
                      className="text-ink-muted hover:text-danger"
                      disabled={closed}
                      onClick={() => setRemoving(workspace.id)}
                      size="xs"
                      title={t("workspacesRemove")}
                      variant="ghost"
                    >
                      <Trash2 aria-hidden className="size-3.5" />
                    </Button>
                  </div>
                )}
              </SettingsRow>
              {removing === workspace.id && (
                <div className="flex flex-wrap items-center gap-2 px-4 pb-3">
                  <p className="min-w-0 flex-[1_1_18rem] text-xs leading-5 wrap-anywhere text-ink-soft">
                    {t("workspacesRemoveConfirm", { host: machine, workspace: workspace.name })}
                  </p>
                  <div className="ml-auto flex gap-2">
                    <Button disabled={busy} onClick={() => setRemoving(null)} size="sm" variant="ghost">{t("cancel")}</Button>
                    <Button
                      disabled={closed}
                      onClick={() => void run(async () => {
                        await deleteRemoteWorkspace(peer.desktopId, workspace.id);
                        setRemoving(null);
                        setWorkspaces(await listRemoteWorkspaces(peer.desktopId));
                      })}
                      size="sm"
                      variant="danger-soft"
                    >
                      {t("workspacesRemove")}
                    </Button>
                  </div>
                </div>
              )}
            </div>
          ))}
        </SettingsList>
      )}
      {renaming && available && (
        <RemoteWorkspaceRenameDialog
          onClose={() => setRenaming(null)}
          onRenamed={() => {
            onChanged();
            void load();
          }}
          target={{ desktopId: peer.desktopId, name: renaming.name, workspaceId: renaming.id }}
        />
      )}
    </SettingsSection>
  );
}
