import type { ApprovalAction } from "@future-os/thread-projection";
import type { StoredApprovalRequest } from "../../integrations/storage/types";
import {
  escalationTitleKey,
  formatRequestedAction,
  parseAction,
  parseSaveSuggestion,
} from "@future-os/thread-projection";
import { AlertTriangle, Check, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "../../components/ui/Button";
import { TextInput } from "../../components/ui/TextInput";
import {
  saveApprovalRule,
  saveApprovalRules,
} from "../../integrations/storage/runs";
import { isEditableTarget } from "../../lib/editableTarget";

// Localized titles per approval kind (the agent sends English). An unmapped
// kind falls back to the agent-provided title.
const KIND_I18N: Record<string, { title: string }> = {
  file_read: { title: "approval.readTitle" },
  file_write: { title: "approval.writeTitle" },
  outside_workspace_write: { title: "approval.outsideWriteTitle" },
  sandbox_escalation: { title: "approval.escalationTitle" },
  shell_command: { title: "approval.shellTitle" },
  computer_use: { title: "approval.computerUseTitle" },
};

interface ApprovalPromptProps {
  approval: StoredApprovalRequest;
  /**
   * The Agent is unreachable: the request and its consequence stay readable,
   * but confirming waits for reconnection (never auto-approved).
   */
  offline?: boolean;
  onDecision: (
    approval: StoredApprovalRequest,
    status: "approved" | "rejected",
  ) => Promise<void>;
  /// Conversation type — a plain Chat's workspace is a throwaway temp dir, so
  /// "allow in this workspace" reads as "allow in this chat" to the user.
  threadMode?: "chat" | "workspace";
}

export function ApprovalPrompt({
  approval,
  offline = false,
  onDecision,
  threadMode,
}: ApprovalPromptProps) {
  const { t } = useTranslation("agent");
  const [error, setError] = useState<string | null>(null);
  const [deciding, setDeciding] = useState<"approved" | "rejected" | null>(
    null,
  );

  const action = useMemo(
    () => parseAction(approval.actionPayload),
    [approval.actionPayload],
  );
  // Title/summary come from the agent in English; localize by kind, falling
  // back to the agent strings for any unmapped kind.
  const kindI18n = KIND_I18N[approval.kind];
  const capabilityTargets
    = (action?.category === "windows_write_capability" || action?.category === "file_permissions")
      ? action.targets
      : undefined;
  const titleText = capabilityTargets
    ? t(action?.category === "file_permissions" ? "approval.filePermissionsTitle" : "approval.capabilityTitle")
    : kindI18n
      ? t(approval.kind === "sandbox_escalation" ? escalationTitleKey(action) : kindI18n.title)
      : approval.title;
  const saveSuggestion = useMemo(
    () => parseSaveSuggestion(approval.saveSuggestion),
    [approval.saveSuggestion],
  );
  const fallbackAction = useMemo(
    () =>
      action || approval.kind === "windows_write_capability" || approval.kind === "file_permissions"
        ? null
        : formatRequestedAction(approval.requestedAction),
    [action, approval.kind, approval.requestedAction],
  );
  const malformedCapability
    = (approval.kind === "windows_write_capability" || approval.kind === "file_permissions")
      && (!capabilityTargets || action?.category !== approval.kind);

  // Inline "allow in this workspace" editor: the editable path glob to persist.
  const [editorOpen, setEditorOpen] = useState(false);
  const [pattern, setPattern] = useState("");

  const openRuleEditor = useCallback(() => {
    if (!saveSuggestion?.path || !saveSuggestion.access)
      return;
    setPattern(saveSuggestion.path);
    setEditorOpen(true);
  }, [saveSuggestion]);

  const decide = useCallback(
    async (status: "approved" | "rejected") => {
      if (deciding || offline)
        return;

      setError(null);
      setDeciding(status);
      try {
        await onDecision(approval, status);
      }
      catch (reason) {
        setError(reason instanceof Error ? reason.message : String(reason));
      }
      finally {
        setDeciding(null);
      }
    },
    [approval, deciding, offline, onDecision],
  );

  // Save the (possibly edited) rule to the workspace file, then approve once.
  const confirmRule = useCallback(async () => {
    if (deciding || offline || !editorOpen || !saveSuggestion?.access)
      return;
    const trimmed = pattern.trim();
    if (!trimmed) {
      setError(t("approval.rulePatternRequired"));
      return;
    }
    setError(null);
    setDeciding("approved");
    try {
      await saveApprovalRule({
        threadId: approval.threadId,
        path: trimmed,
        access: saveSuggestion.access,
      });
      await onDecision(approval, "approved");
    }
    catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    }
    finally {
      setDeciding(null);
    }
  }, [approval, deciding, editorOpen, offline, onDecision, pattern, saveSuggestion, t]);

  const confirmCapabilityRules = useCallback(async () => {
    if (deciding || offline || !saveSuggestion?.rules)
      return;
    setError(null);
    setDeciding("approved");
    try {
      await saveApprovalRules({
        threadId: approval.threadId,
        rules: saveSuggestion.rules,
      });
      await onDecision(approval, "approved");
    }
    catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    }
    finally {
      setDeciding(null);
    }
  }, [approval, deciding, offline, onDecision, saveSuggestion]);

  useEffect(() => {
    function handleKeyDown(event: KeyboardEvent) {
      if (deciding)
        return;
      if (offline) {
        if (event.key === "Escape" && editorOpen) {
          event.preventDefault();
          setEditorOpen(false);
        }
        return;
      }
      if (event.key === "Escape" && editorOpen) {
        event.preventDefault();
        setEditorOpen(false);
        return;
      }
      if (isEditableTarget(event.target))
        return;

      if ((event.metaKey || event.ctrlKey) && event.key === "Enter") {
        event.preventDefault();
        // With ⇧ this is the wider answer: approve and stop asking here — the
        // button beside "allow once" (`allowChat` / `allowWorkspace`). Its two
        // shapes are kept apart there too: a rule this build can write outright
        // is saved; one that needs a path opens the editor (whose own button
        // saves — the field keeps its Enter for editing).
        if (event.shiftKey) {
          if (!saveSuggestion || malformedCapability)
            return;
          if (saveSuggestion.rules)
            void confirmCapabilityRules();
          else
            openRuleEditor();
          return;
        }
        void decide("approved");
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        // With the editor closed, a second Escape rejects the request.
        void decide("rejected");
      }
    }

    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [confirmCapabilityRules, decide, deciding, editorOpen, malformedCapability, offline, openRuleEditor, saveSuggestion]);

  return (
    <section className="rounded-lg border border-line bg-surface/95 p-4 shadow-panel backdrop-blur">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2">
          <span className="size-2 shrink-0 rounded-full bg-warning" />
          <h2 className="truncate text-base font-semibold text-ink">
            {titleText}
          </h2>
        </div>
      </div>
      {action ? <ActionDetails action={action} /> : null}
      {fallbackAction
        ? (
            <pre className="mt-3 max-h-[33vh] overflow-auto whitespace-pre-wrap wrap-break-word rounded-md bg-surface-subtle p-3 text-xs leading-5 text-ink-soft">
              <code className="block min-w-0">{fallbackAction}</code>
            </pre>
          )
        : null}
      {offline
        ? (
            <div className="mt-3 flex items-center gap-2 rounded-md bg-surface-subtle px-3 py-2 text-xs leading-5 text-ink-soft" data-offline-hint="">
              <AlertTriangle className="size-3.5 shrink-0 text-warning" />
              <span>{t("approval.offlineHint")}</span>
            </div>
          )
        : null}
      {error
        ? (
            <div className="mt-3 flex items-center gap-2 text-xs leading-5 text-danger">
              <AlertTriangle className="size-3.5 shrink-0" />
              <span>{error}</span>
            </div>
          )
        : null}
      {malformedCapability
        ? (
            <div className="mt-3 flex items-center gap-2 text-xs leading-5 text-danger">
              <AlertTriangle className="size-3.5 shrink-0" />
              <span>{t("approval.invalidRequest")}</span>
            </div>
          )
        : null}
      {editorOpen && saveSuggestion?.path
        ? (
            <div className="mt-3 rounded-md border border-line-soft bg-surface-subtle p-3">
              <div className="mb-1.5 text-2xs font-medium uppercase tracking-wide text-ink-soft">
                {t("approval.ruleSaveWorkspace")}
              </div>
              <TextInput
                autoFocus
                className="font-mono text-xs"
                onChange={event => setPattern(event.target.value)}
                value={pattern}
              />
              <div className="mt-2 flex items-center justify-end gap-2">
                <Button
                  disabled={deciding !== null || offline}
                  onClick={() => setEditorOpen(false)}
                  variant="toolbar"
                >
                  {t("approval.ruleCancel")}
                </Button>
                <Button
                  disabled={deciding !== null || malformedCapability || offline}
                  leftIcon={<Check className="size-3.5" />}
                  onClick={() => void confirmRule()}
                  variant="primary"
                >
                  {t("approval.ruleConfirm")}
                </Button>
              </div>
            </div>
          )
        : null}
      <div className="mt-4 flex flex-wrap items-center justify-between gap-3">
        <Button
          className="shadow-xs"
          disabled={deciding !== null || offline}
          leftIcon={<X className="size-3.5" />}
          onClick={() => void decide("rejected")}
          variant="toolbar"
        >
          {deciding === "rejected" ? t("approval.denying") : t("approval.deny")}
        </Button>
        <div className="flex flex-wrap items-center gap-2">
          {saveSuggestion
            ? (
                <Button
                  disabled={deciding !== null || malformedCapability || offline}
                  onClick={() => saveSuggestion.rules
                    ? void confirmCapabilityRules()
                    : openRuleEditor()}
                  variant="toolbar"
                >
                  {threadMode === "chat"
                    ? t("approval.allowChat")
                    : t("approval.allowWorkspace")}
                </Button>
              )
            : null}
          <Button
            className="shadow-xs"
            disabled={deciding !== null || malformedCapability || offline}
            leftIcon={<Check className="size-3.5" />}
            onClick={() => void decide("approved")}
            variant="primary"
          >
            {deciding === "approved"
              ? t("approval.allowing")
              : t("approval.allowOnce")}
          </Button>
        </div>
      </div>
    </section>
  );
}

interface ActionDetailsProps {
  action: ApprovalAction;
}

function ActionDetails({ action }: ActionDetailsProps) {
  const { t } = useTranslation("agent");
  if ((action.category === "windows_write_capability" || action.category === "file_permissions") && action.targets) {
    return (
      <div className="mt-3 space-y-2">
        {action.category === "file_permissions" ? <p className="text-xs leading-5 text-ink-soft">{t("approval.filePermissionsSummary")}</p> : null}
        {action.justification ? <p className="text-xs leading-5 text-ink-soft">{action.justification}</p> : null}
        {action.command
          ? (
              <div>
                <div className="mb-1 text-2xs font-medium uppercase tracking-wide text-ink-soft">
                  {t("approval.shellCommand")}
                </div>
                <pre className="max-h-[33vh] overflow-auto whitespace-pre-wrap wrap-break-word rounded-md bg-surface-subtle p-3 font-mono text-xs leading-5 text-ink">
                  <code className="block min-w-0">{action.command}</code>
                </pre>
              </div>
            )
          : null}
        <div>
          <div className="mb-1 text-2xs font-medium uppercase tracking-wide text-ink-soft">
            {t("approval.writablePaths")}
          </div>
          <FileTargets
            paths={action.targets.map(target => target.path)}
            scopes={action.targets.map(target => target.scope)}
            accesses={action.category === "file_permissions"
              ? action.targets.map(target => (target as { access?: "read" | "write" }).access)
              : undefined}
          />
        </div>
      </div>
    );
  }
  if (action.command) {
    const isEscalation = action.category === "sandbox_escalation";
    return (
      <div className="mt-3 space-y-2">
        <div>
          <div className="mb-1 text-2xs font-medium uppercase tracking-wide text-ink-soft">
            {t("approval.shellCommand")}
          </div>
          <pre className="max-h-[33vh] overflow-auto whitespace-pre-wrap wrap-break-word rounded-md bg-surface-subtle p-3 font-mono text-xs leading-5 text-ink">
            <code className="block min-w-0">{action.command}</code>
          </pre>
        </div>
        {isEscalation && action.justification
          ? (
              <div>
                <div className="mb-1 text-2xs font-medium uppercase tracking-wide text-ink-soft">
                  {t("approval.justification")}
                </div>
                <p className="rounded-md bg-surface-subtle p-3 text-xs leading-5 text-ink-soft">
                  {action.justification}
                </p>
              </div>
            )
          : null}
        {isEscalation
          && action.blockedPaths
          && action.blockedPaths.length > 0
          ? (
              <div>
                <div className="mb-1 text-2xs font-medium uppercase tracking-wide text-ink-soft">
                  {t("approval.blockedPaths")}
                </div>
                <ul className="rounded-md bg-surface-subtle p-3 font-mono text-xs leading-5 text-ink">
                  {action.blockedPaths.map(path => (
                    <li key={path} className="break-all">
                      {path}
                    </li>
                  ))}
                </ul>
              </div>
            )
          : null}
        {isEscalation
          ? (
              <p className="text-xs leading-5 text-warning">
                {t("approval.unsandboxedNote")}
              </p>
            )
          : null}
      </div>
    );
  }

  if (action.writes && action.writes.length > 0) {
    return (
      <div className="mt-3 space-y-2">
        <FileTargets
          paths={action.writes.map(entry => entry.path)}
        />
        {action.writes.map((entry, index) => (
          <div
            className="rounded-md bg-surface-subtle p-3"
            key={`${entry.path}-${String(index)}`}
          >
            {entry.preview
              ? (
                  <pre className="max-h-32 overflow-auto whitespace-pre-wrap wrap-break-word text-xs leading-5 text-ink-soft">
                    <code className="block min-w-0">{entry.preview}</code>
                  </pre>
                )
              : null}
          </div>
        ))}
      </div>
    );
  }

  if (action.paths && action.paths.length > 0) {
    return (
      <div className="mt-3">
        <FileTargets
          paths={action.paths}
        />
      </div>
    );
  }

  if (action.summary) {
    return (
      <p className="mt-3 rounded-md bg-surface-subtle p-3 text-xs leading-5 text-ink-soft">
        {action.summary}
      </p>
    );
  }

  return null;
}

function FileTargets({
  paths,
  scopes,
  accesses,
}: {
  paths: string[];
  scopes?: Array<"file" | "subtree">;
  accesses?: Array<"read" | "write" | undefined>;
}) {
  const { t } = useTranslation("agent");
  return (
    <ul className="max-h-[33vh] space-y-1 overflow-auto rounded-md bg-surface-subtle p-3 font-mono text-xs leading-5 text-ink">
      {paths.map((path, index) => (
        <li className="flex items-start justify-between gap-3" key={`${path}-${String(index)}`}>
          <span className="break-all">{displayTargetPath(path)}</span>
          {accesses?.[index]
            ? (
                <span className="shrink-0 text-ink-soft">
                  {t(accesses[index] === "read" ? "approval.readAccess" : "approval.writeAccess")}
                  {" "}
                  ·
                  {" "}
                  {t(scopes?.[index] === "subtree" ? "approval.directoryScope" : "approval.fileScope")}
                </span>
              )
            : null}
          {scopes?.[index] === "subtree" && !accesses?.[index]
            ? (
                <span
                  aria-label={t("approval.folderScopeWarning")}
                  className="shrink-0 cursor-pointer text-warning"
                  title={t("approval.folderScopeWarning")}
                >
                  <AlertTriangle className="size-4" />
                </span>
              )
            : null}
        </li>
      ))}
    </ul>
  );
}

/**
 * Windows uses the extended-length prefix internally for exact path handling.
 * It is not useful to an approver, so remove it only from the rendered copy.
 */
function displayTargetPath(path: string) {
  const extendedPrefix = "\\\\?\\";
  if (!path.startsWith(extendedPrefix))
    return path;

  const ordinary = path.slice(extendedPrefix.length);
  return ordinary.startsWith("UNC\\")
    ? `\\\\${ordinary.slice("UNC\\".length)}`
    : ordinary;
}
