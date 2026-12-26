import type { AppCommit, AppSummary, RollbackReport } from "./appsClient";
import { Check, History, Loader2, RotateCcw, TriangleAlert, Undo2 } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { appHistory, previewAppDocument, rollbackApp } from "./appsClient";

/**
 * Where an app's history and rollback come from.
 *
 * Local apps use the host's shared Git repository through `apps_history` /
 * `apps_rollback`. The seam exists so a paired desktop's app frame can hand in
 * the same two operations over the remote lane without changing this dialog.
 * Calling `rollback` with `apply = false` must be a side-effect-free dry run;
 * `apply = true` restores the files and records the forward commit.
 */
export interface AppHistoryAdapter {
  load: (appId: string, limit?: number) => Promise<AppCommit[]>;
  rollback: (appId: string, commit: string, apply?: boolean) => Promise<RollbackReport>;
  /** Optional self-contained HTML of a commit for side-by-side live preview. */
  preview?: (appId: string, commit: string) => Promise<string>;
}

const LOCAL_APP_HISTORY_ADAPTER: AppHistoryAdapter = {
  load: appHistory,
  rollback: rollbackApp,
  preview: previewAppDocument,
};

interface AppHistoryDialogProps {
  app: Pick<AppSummary, "id" | "title">;
  open: boolean;
  onClose: () => void;
  /** Refresh the app surface after a rollback committed (reload the iframe). */
  onRolledBack?: (report: RollbackReport) => void;
  /** Stable adapter; defaults to this computer's apps repository. */
  adapter?: AppHistoryAdapter;
  /**
   * Open straight into the preview of rolling back the latest commit (the
   * toolbar's "Undo last change" entry). Only takes effect once per open.
   */
  startWithPrevious?: boolean;
}

function errorText(caught: unknown): string {
  return caught instanceof Error ? caught.message : String(caught);
}

function formatCommitTime(time: string, language: string): string {
  const date = new Date(time);
  if (Number.isNaN(date.getTime()))
    return time;
  try {
    return new Intl.DateTimeFormat(language.startsWith("zh") ? "zh-CN" : "en-US", {
      dateStyle: "medium",
      timeStyle: "short",
    }).format(date);
  }
  catch {
    return time;
  }
}

function statusLabelKey(status: string): string {
  switch (status) {
    case "added":
      return "history.fileAdded";
    case "modified":
      return "history.fileModified";
    case "deleted":
      return "history.fileDeleted";
    default:
      return "history.fileChanged";
  }
}

function statusClass(status: string): string {
  switch (status) {
    case "added":
      return "bg-accent/10 text-accent";
    case "deleted":
      return "bg-danger/10 text-danger";
    default:
      return "bg-surface text-ink-muted";
  }
}

/**
 * Version history of one app, with a dry-run preview before a rollback.
 *
 * The previous version is one click away from the header; every older commit
 * can also be chosen from its row. Selecting a version first asks the host for
 * a dry-run report (files that will be added, modified or deleted) and only
 * then offers the confirmation, so the reader sees what changes before any
 * tracked file is touched. A rollback never overwrites the working tree
 * outside the app: the host validates the repository and records one new
 * forward commit, and this dialog reports that commit and asks the frame to
 * reload its page.
 */
export function AppHistoryDialog({
  app,
  open,
  onClose,
  onRolledBack,
  adapter = LOCAL_APP_HISTORY_ADAPTER,
  startWithPrevious = false,
}: AppHistoryDialogProps) {
  const { t, i18n } = useTranslation("apps");
  const [commits, setCommits] = useState<AppCommit[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [pending, setPending] = useState<AppCommit | null>(null);
  const [preview, setPreview] = useState<RollbackReport | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [previewDocs, setPreviewDocs] = useState<{ current: string; target: string } | null>(null);
  const [previewDocsLoading, setPreviewDocsLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [rollbackError, setRollbackError] = useState<string | null>(null);
  const [success, setSuccess] = useState<RollbackReport | null>(null);
  const previewSeqRef = useRef(0);
  // Only a list returned by this opening can supply an undo target. The
  // previous opening's rows still exist on the first render after reopening.
  const undoListRef = useRef<AppCommit[] | null>(null);

  useEffect(() => {
    if (!open)
      return;
    let alive = true;
    previewSeqRef.current += 1;
    undoListRef.current = null;
    setCommits(null);
    setLoading(true);
    setLoadError(null);
    setPending(null);
    setPreview(null);
    setPreviewLoading(false);
    setPreviewError(null);
    setRollbackError(null);
    setSuccess(null);
    adapter.load(app.id)
      .then((list) => {
        if (alive) {
          undoListRef.current = list;
          setCommits(list);
        }
      })
      .catch((caught) => {
        if (alive)
          setLoadError(errorText(caught));
      })
      .finally(() => {
        if (alive)
          setLoading(false);
      });
    return () => {
      alive = false;
    };
  }, [app.id, adapter, open, reloadNonce]);

  const loadPreview = useCallback(async (commit: AppCommit) => {
    const seq = previewSeqRef.current + 1;
    previewSeqRef.current = seq;
    setPreview(null);
    setPreviewError(null);
    setPreviewDocs(null);
    setPreviewDocsLoading(false);
    setPreviewLoading(true);
    try {
      const report = await adapter.rollback(app.id, commit.sha, false);
      if (seq !== previewSeqRef.current)
        return;
      setPreview(report);
      if (adapter.preview && report.files.length > 0) {
        setPreviewDocsLoading(true);
        try {
          const [current, target] = await Promise.all([
            adapter.preview(app.id, report.current),
            adapter.preview(app.id, commit.sha),
          ]);
          if (seq === previewSeqRef.current)
            setPreviewDocs({ current, target });
        }
        catch {
          // The file list still explains the change when a page cannot render.
        }
        finally {
          if (seq === previewSeqRef.current)
            setPreviewDocsLoading(false);
        }
      }
    }
    catch (caught) {
      if (seq !== previewSeqRef.current)
        return;
      setPreviewError(errorText(caught));
    }
    finally {
      if (seq === previewSeqRef.current)
        setPreviewLoading(false);
    }
  }, [adapter, app.id]);

  const askRollback = useCallback((commit: AppCommit) => {
    if (busy)
      return;
    setPending(commit);
    setRollbackError(null);
    setSuccess(null);
    void loadPreview(commit);
  }, [busy, loadPreview]);

  // The "Undo last change" entry opens the dialog with the previous version
  // selected; once the history arrives, preview that commit exactly once.
  useEffect(() => {
    if (!open || !startWithPrevious || loading || !commits || undoListRef.current !== commits)
      return;
    undoListRef.current = null;
    if (commits.length > 1)
      askRollback(commits[1]!);
  }, [askRollback, commits, loading, open, startWithPrevious]);

  function requestClose() {
    if (!busy)
      onClose();
  }

  function cancelPending() {
    previewSeqRef.current += 1;
    setPending(null);
    setPreview(null);
    setPreviewLoading(false);
    setPreviewError(null);
    setPreviewDocs(null);
    setPreviewDocsLoading(false);
    setRollbackError(null);
  }

  async function confirmRollback() {
    if (!pending || busy || previewLoading || !preview)
      return;
    setBusy(true);
    setRollbackError(null);
    try {
      const report = await adapter.rollback(app.id, pending.sha, true);
      const refreshed = await adapter.load(app.id).catch(() => null);
      if (refreshed)
        setCommits(refreshed);
      setPending(null);
      setPreview(null);
      setPreviewError(null);
      setSuccess(report);
      onRolledBack?.(report);
    }
    catch (caught) {
      // Keep the preview so the failed rollback can be retried as-is.
      setRollbackError(errorText(caught));
    }
    finally {
      setBusy(false);
    }
  }

  const previous = commits && commits.length > 1 ? commits[1] : null;
  const previewCounts = preview
    ? preview.files.reduce(
        (counts, file) => {
          if (file.status === "added")
            counts.added += 1;
          else if (file.status === "modified")
            counts.modified += 1;
          else if (file.status === "deleted")
            counts.deleted += 1;
          return counts;
        },
        { added: 0, modified: 0, deleted: 0 },
      )
    : { added: 0, modified: 0, deleted: 0 };

  return (
    <Dialog
      description={pending
        ? t("history.confirmDescription", { title: app.title })
        : t("history.description", { title: app.title })}
      footer={pending
        ? (
            <>
              <Button
                disabled={busy}
                size="sm"
                variant="secondary"
                onClick={cancelPending}
              >
                {t("history.cancel")}
              </Button>
              <Button
                data-testid="app-history-confirm-button"
                disabled={busy || previewLoading || !preview}
                leftIcon={busy ? <Loader2 className="size-3.5 animate-spin" /> : <RotateCcw className="size-3.5" />}
                size="sm"
                variant="primary"
                onClick={() => void confirmRollback()}
              >
                {busy ? t("history.rollingBack") : t("history.confirm")}
              </Button>
            </>
          )
        : (
            <Button disabled={busy} size="sm" variant="secondary" onClick={requestClose}>
              {t("history.close")}
            </Button>
          )}
      onClose={requestClose}
      open={open}
      title={pending ? t("history.confirmTitle", { sha: pending.shortSha }) : t("history.title")}
    >
      {pending
        ? (
            <div className="space-y-3" data-testid="app-history-confirm">
              <p className="text-xs leading-5 text-ink-soft">
                {t("history.confirmBody", {
                  sha: pending.shortSha,
                  subject: pending.subject,
                })}
              </p>
              <div
                className="space-y-2 rounded-md border border-line-soft bg-surface-subtle px-2.5 py-2"
                data-testid="app-history-preview"
              >
                <p className="text-[11px] font-medium text-ink-soft">{t("history.previewTitle")}</p>
                {previewLoading
                  ? (
                      <p
                        className="flex items-center gap-2 text-xs text-ink-muted"
                        data-testid="app-history-preview-loading"
                      >
                        <Loader2 className="size-3.5 animate-spin" />
                        {t("history.previewLoading")}
                      </p>
                    )
                  : null}
                {!previewLoading && previewError
                  ? (
                      <div className="space-y-2" data-testid="app-history-preview-error" role="alert">
                        <p className="flex items-start gap-1.5 text-xs text-danger">
                          <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
                          <span>{t("history.previewFailed", { error: previewError })}</span>
                        </p>
                        <Button
                          data-testid="app-history-preview-retry"
                          disabled={busy}
                          size="xs"
                          variant="secondary"
                          onClick={() => void loadPreview(pending)}
                        >
                          {t("history.retry")}
                        </Button>
                      </div>
                    )
                  : null}
                {!previewLoading && !previewError && preview
                  ? (
                      <>
                        <p className="text-xs text-ink-muted" data-testid="app-history-preview-summary">
                          {t("history.previewSummary", {
                            count: preview.files.length,
                            added: previewCounts.added,
                            modified: previewCounts.modified,
                            deleted: previewCounts.deleted,
                          })}
                        </p>
                        {preview.files.length === 0
                          ? (
                              <p className="text-xs text-ink-muted" data-testid="app-history-preview-empty">
                                {t("history.previewNoChanges")}
                              </p>
                            )
                          : (
                              <ul
                                className="max-h-40 space-y-1 overflow-y-auto pr-1"
                                data-testid="app-history-preview-files"
                              >
                                {preview.files.map(file => (
                                  <li
                                    className="flex items-start gap-2 text-[11px] text-ink-soft"
                                    data-status={file.status}
                                    data-testid="app-history-preview-file"
                                    key={file.path}
                                  >
                                    <span
                                      className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium ${statusClass(file.status)}`}
                                    >
                                      {t(statusLabelKey(file.status))}
                                    </span>
                                    <span className="min-w-0 break-all font-mono">{file.path}</span>
                                  </li>
                                ))}
                              </ul>
                            )}
                      </>
                    )
                  : null}
              </div>
              {previewDocsLoading
                ? <p className="text-xs text-ink-muted" data-testid="app-history-live-loading">{t("history.liveLoading")}</p>
                : null}
              {previewDocs
                ? (
                    <div className="grid grid-cols-2 gap-2" data-testid="app-history-live-preview">
                      {(["current", "target"] as const).map(side => (
                        <div className="min-w-0 rounded-md border border-line-soft" key={side}>
                          <div className="border-b border-line-soft px-2 py-1 text-[10px] font-medium text-ink-muted">
                            {t(side === "current" ? "history.liveCurrent" : "history.liveTarget")}
                          </div>
                          <iframe
                            className="h-48 w-full rounded-b-md bg-white"
                            data-testid={`app-history-live-${side}`}
                            sandbox="allow-scripts"
                            srcDoc={previewDocs[side]}
                            title={t(side === "current" ? "history.liveCurrent" : "history.liveTarget")}
                          />
                        </div>
                      ))}
                    </div>
                  )
                : null}
              <p className="text-xs leading-5 text-ink-muted">{t("history.confirmNote")}</p>
              {rollbackError
                ? (
                    <p
                      className="flex items-start gap-1.5 text-xs text-danger"
                      data-testid="app-history-rollback-error"
                      role="alert"
                    >
                      <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
                      <span>{t("history.rollbackFailed", { error: rollbackError })}</span>
                    </p>
                  )
                : null}
            </div>
          )
        : (
            <div className="space-y-3">
              {success
                ? (
                    <p
                      className="flex items-start gap-1.5 rounded-md border border-line-soft bg-surface-subtle px-2.5 py-2 text-xs text-ink-soft"
                      data-testid="app-history-success"
                      role="status"
                    >
                      <Check className="mt-0.5 size-3.5 shrink-0 text-accent" />
                      <span>{t("history.success", { sha: success.targetShort })}</span>
                    </p>
                  )
                : null}
              {loading
                ? (
                    <p className="flex items-center gap-2 py-6 text-xs text-ink-muted" data-testid="app-history-loading">
                      <Loader2 className="size-3.5 animate-spin" />
                      {t("history.loading")}
                    </p>
                  )
                : null}
              {!loading && loadError
                ? (
                    <div className="space-y-2 py-3" data-testid="app-history-load-error" role="alert">
                      <p className="flex items-start gap-1.5 text-xs text-danger">
                        <TriangleAlert className="mt-0.5 size-3.5 shrink-0" />
                        <span>{t("history.loadFailed", { error: loadError })}</span>
                      </p>
                      <Button size="xs" variant="secondary" onClick={() => setReloadNonce(value => value + 1)}>
                        {t("history.retry")}
                      </Button>
                    </div>
                  )
                : null}
              {!loading && !loadError && commits && commits.length === 0
                ? (
                    <p className="py-6 text-center text-xs text-ink-muted" data-testid="app-history-empty">
                      {t("history.empty")}
                    </p>
                  )
                : null}
              {!loading && !loadError && commits && commits.length > 0
                ? (
                    <>
                      {previous
                        ? (
                            <Button
                              data-testid="app-history-previous"
                              disabled={busy}
                              leftIcon={<RotateCcw className="size-3.5" />}
                              size="sm"
                              variant="secondary"
                              onClick={() => askRollback(previous)}
                            >
                              {t("history.previous")}
                            </Button>
                          )
                        : null}
                      <ul className="max-h-72 space-y-2 overflow-y-auto pr-1" data-testid="app-history-list">
                        {commits.map((commit, index) => (
                          <li
                            className="rounded-md border border-line-soft bg-surface-subtle px-2.5 py-2"
                            data-testid="app-history-commit"
                            key={commit.sha}
                          >
                            <div className="flex items-start gap-2">
                              <div className="min-w-0 flex-1">
                                <p className="truncate text-xs font-medium text-ink" title={commit.subject}>
                                  {commit.subject}
                                </p>
                                <p className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-ink-muted">
                                  <span className="font-mono">{commit.shortSha}</span>
                                  <time dateTime={commit.time}>{formatCommitTime(commit.time, i18n.language)}</time>
                                  {commit.author ? <span>{commit.author}</span> : null}
                                  {index === 0
                                    ? (
                                        <span className="rounded bg-surface px-1.5 py-0.5 text-[10px] font-medium text-ink-soft">
                                          {t("history.latest")}
                                        </span>
                                      )
                                    : null}
                                </p>
                              </div>
                              {index > 0
                                ? (
                                    <Button
                                      aria-label={t("history.rollbackTo", { sha: commit.shortSha })}
                                      data-testid={`app-history-rollback-${commit.shortSha}`}
                                      disabled={busy}
                                      size="xs"
                                      variant="secondary"
                                      onClick={() => askRollback(commit)}
                                    >
                                      {t("history.rollback")}
                                    </Button>
                                  )
                                : null}
                            </div>
                          </li>
                        ))}
                      </ul>
                    </>
                  )
                : null}
            </div>
          )}
    </Dialog>
  );
}

/** Toolbar button that opens the history dialog (shared by local/remote frames). */
export function AppHistoryButton({ onClick }: { onClick: () => void }) {
  const { t } = useTranslation("apps");
  return (
    <Button
      aria-label={t("history.open")}
      data-testid="app-history-button"
      size="xs"
      title={t("history.open")}
      variant="ghost"
      onClick={onClick}
    >
      <History className="size-3.5" />
    </Button>
  );
}

/** Toolbar shortcut into the same dialog, pre-selecting the previous version. */
export function AppUndoButton({ disabled, onClick }: { disabled?: boolean; onClick: () => void }) {
  const { t } = useTranslation("apps");
  return (
    <Button
      aria-label={t("history.undo")}
      data-testid="app-undo-button"
      disabled={disabled}
      size="xs"
      title={t("history.undo")}
      variant="ghost"
      onClick={onClick}
    >
      <Undo2 className="size-3.5" />
    </Button>
  );
}
