import { useTranslation } from "react-i18next";
import { cn } from "../../../lib/cn";

/**
 * The notice under a composer that says the reply is machine-written. Drawn
 * under every composer that can start a conversation (thread, new conversation
 * and remote conversation) so the reader meets the same words wherever they type.
 */
export function AiDisclaimer({ className }: { className?: string }) {
  const { t } = useTranslation("agent");
  return (
    <p
      className={cn(
        "pointer-events-auto mx-auto w-full max-w-3xl text-center text-[11px] leading-4 text-ink-muted",
        className,
      )}
      data-ai-disclaimer=""
    >
      {t("composer.aiDisclaimer")}
    </p>
  );
}
