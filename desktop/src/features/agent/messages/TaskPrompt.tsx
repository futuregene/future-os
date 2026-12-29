import type { splitTaskPrompt } from "./taskEnvelope";
import { ArrowUpRight, CalendarClock } from "lucide-react";
import { use } from "react";
import { useTranslation } from "react-i18next";
import { MarkdownContent } from "../../markdown/MarkdownContent";
import { OpenTaskContext } from "./taskEnvelope";

export function TaskPrompt({ task, workspaceId }: {
  task: NonNullable<ReturnType<typeof splitTaskPrompt>>;
  workspaceId?: string | null;
}) {
  const open = use(OpenTaskContext);
  const { t } = useTranslation("tasks");
  return (
    <>
      <div className="mb-3 flex items-center gap-2 border-b border-accent/20 pb-2 font-semibold">
        <CalendarClock aria-hidden className="size-4 shrink-0 text-accent" />
        {open
          ? (
              <button
                type="button"
                className="flex min-w-0 items-center gap-1 text-left text-accent hover:underline"
                title={t("openTask")}
                onClick={() => open(task.id)}
              >
                <span className="wrap-anywhere">{task.name}</span>
                <ArrowUpRight aria-hidden className="size-4 shrink-0" />
              </button>
            )
          : task.name}
      </div>
      <MarkdownContent content={task.prompt} workspaceId={workspaceId} />
      <details className="mt-3 border-t border-accent/20 pt-2 text-13 text-ink-muted">
        <summary className="cursor-pointer hover:text-ink">{t("runDetails")}</summary>
        <pre className="my-2 whitespace-pre-wrap text-xs wrap-anywhere">{task.header}</pre>
        <MarkdownContent content={task.contract} workspaceId={workspaceId} />
      </details>
    </>
  );
}
