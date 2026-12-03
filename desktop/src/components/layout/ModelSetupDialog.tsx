import type { AgentConnectionState } from "./hooks/useAgentConnection";
import { useTranslation } from "react-i18next";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";

/** Why the composer's model list is empty (see `useModelSelection`). */
export type ModelSetupReason = "needs_login" | "no_models" | "all_disabled";

interface ModelSetupDialogProps {
  open: boolean;
  connection: AgentConnectionState;
  reason: ModelSetupReason | undefined;
  loggedIn: boolean;
  /** Community builds never advertise account sign-in (see `OnboardingGate`). */
  communityEdition: boolean;
  onClose: () => void;
  /** Start the FutureOS sign-in flow by reopening the onboarding gate. */
  onSignIn: () => void;
  onOpenModels: () => void;
  onOpenProviders: () => void;
  onRetry: () => void;
}

/**
 * What a send means when there is no model to send with.
 *
 * The new-conversation composer used to hold the send button with "正在加载模型…"
 * while its catalogue was empty — which, for an install with no account and no
 * provider of its own, was forever. The wait is over in that case and what is
 * left is a choice, so this dialog states it: sign in to FutureOS (the strong
 * one — it is the only path that unlocks the platform's models and its free
 * credits) or configure a model service with the user's own key.
 *
 * A dialog rather than a disabled button with an explanation beside it: the
 * reader has something to do, and doing it is one click from here instead of a
 * hunt through Settings. Signing in is also the *recommended* row, so it comes
 * first and carries the stronger variant.
 */
export function ModelSetupDialog({
  open,
  connection,
  reason,
  loggedIn,
  communityEdition,
  onClose,
  onSignIn,
  onOpenModels,
  onOpenProviders,
  onRetry,
}: ModelSetupDialogProps) {
  const { t } = useTranslation("agent");
  const offline = connection.status === "disconnected";
  // The probe has to say there are no credentials at all before the account is
  // offered as the answer: a user who already configured a provider has a
  // different problem, and telling them to sign in would miss it.
  const needsLogin = !offline && reason === "needs_login" && !communityEdition;
  const communitySetup = !offline && reason === "needs_login" && communityEdition;

  const copy = offline
    ? {
        title: t("modelSetup.offlineTitle"),
        detail: connection.error ?? t("modelSetup.offlineDetail"),
      }
    : needsLogin
      ? { title: t("modelSetup.title"), detail: t("modelSetup.detail") }
      : communitySetup
        ? { title: t("modelSetup.communityTitle"), detail: t("modelSetup.communityDetail") }
        : reason === "all_disabled"
          ? { title: t("modelSetup.disabledTitle"), detail: t("modelSetup.disabledDetail") }
          : { title: t("modelSetup.noModelTitle"), detail: t("modelSetup.noModelDetail") };

  // One row per way out, strongest first. `primary` is the recommendation.
  const actions: { label: string; onClick: () => void; variant: "primary" | "secondary" }[] = offline
    ? [
        { label: t("modelSetup.retry"), onClick: onRetry, variant: "primary" },
        {
          label: t("modelSetup.openModels"),
          onClick: onOpenModels,
          variant: "secondary",
        },
      ]
    : needsLogin
      ? [
          { label: t("modelSetup.signInRecommended"), onClick: onSignIn, variant: "primary" },
          { label: t("modelSetup.configureOwn"), onClick: onOpenProviders, variant: "secondary" },
        ]
      : communitySetup
        ? [
            { label: t("modelSetup.configureOwn"), onClick: onOpenProviders, variant: "primary" },
            { label: t("modelSetup.openModels"), onClick: onOpenModels, variant: "secondary" },
          ]
        : [
            { label: t("modelSetup.openModels"), onClick: onOpenModels, variant: "primary" },
            { label: t("modelSetup.configureOwn"), onClick: onOpenProviders, variant: "secondary" },
          ];

  return (
    <Dialog
      // No body: the title and the one sentence under it say what the two rows
      // are, and a second paragraph between them and the buttons only pushed the
      // choice further from the reader's eye.
      bodyClassName="mt-0"
      description={copy.detail}
      footer={(
        <>
          <Button onClick={onClose} type="button" variant="ghost">
            {t("common:cancel")}
          </Button>
          {actions.map(action => (
            <Button
              key={action.label}
              onClick={action.onClick}
              type="button"
              variant={action.variant}
            >
              {action.label}
            </Button>
          ))}
          {/* A signed-out user who landed on a "model settings" answer can still
              take the recommendation — it would otherwise be unreachable from
              this dialog. */}
          {!offline && !needsLogin && !communityEdition && !loggedIn
            ? (
                <Button onClick={onSignIn} type="button" variant="secondary">
                  {t("modelSetup.signIn")}
                </Button>
              )
            : null}
        </>
      )}
      onClose={onClose}
      open={open}
      title={copy.title}
    >
      {null}
    </Dialog>
  );
}
