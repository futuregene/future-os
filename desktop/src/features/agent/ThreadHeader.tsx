import type { ReactNode } from "react";
import type { AgentSessionUsage } from "../../integrations/agent/agentStateCache";
import type { StoredThread } from "../../integrations/storage/threadStore";
import { ReceiptText } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { LeftPanelTitlebarToggle } from "../../components/layout/LeftPanelTitlebarToggle";
import { IconButton } from "../../components/ui/IconButton";
import { revalidateAgentState } from "../../integrations/agent/agentStateCache";
import { startWindowDrag } from "../../lib/windowDrag";
import { useCommand } from "../keyboard/commands";
import { SessionUsageDialog } from "./SessionUsageDialog";

interface ThreadHeaderProps {
  thread: StoredThread | null;
  leftPanelExpanded: boolean;
  onToggleLeftPanel: () => void;
  /**
   * Session token usage and amount, opened by the header's spend button.
   * Absent for an agent too old to report usage; the dialog then says so
   * rather than showing a fabricated zero.
   */
  usage?: AgentSessionUsage;
  /**
   * Optional trailing affordance owned by the shell (the terminal toggle).
   * A node rather than a callback keeps this header unaware of the feature.
   */
  action?: ReactNode;
  /**
   * Which machine this conversation is on, when that is a question worth
   * answering — the shell decides, because it is the thing that knows whether
   * there is more than one machine to be on. A node, as `action` is: this
   * header draws where the badge goes, not what a machine is.
   */
  machine?: ReactNode;
  /**
   * Which workspace this conversation works in, when it is in one. A node for
   * the same reason `machine` is: only the shell knows which workspace a
   * conversation's id names, and a chat conversation has none to name.
   */
  workspace?: ReactNode;
}

export function ThreadHeader({
  thread,
  leftPanelExpanded,
  onToggleLeftPanel,
  usage,
  action,
  machine,
  workspace,
}: ThreadHeaderProps) {
  const { t } = useTranslation("agent");
  const [usageOpen, setUsageOpen] = useState(false);
  /**
   * Open the account book, reading the session first.
   *
   * The cached figure can be behind (a run that ended while this window was in
   * the background, an event missed during a reconnect), and a spend panel that
   * opens on yesterday's numbers is worse than one that opens a moment later. The
   * cached values stay on screen until the fresh read lands.
   */
  function openUsage() {
    if (!thread?.agentSessionId)
      return;
    revalidateAgentState(thread.id);
    setUsageOpen(true);
  }
  // The header's receipt, from the keyboard. `thread.usage` is enabled exactly
  // when that button is drawn: a conversation with no agent session has nothing
  // to account for, and the command must not be claimed there to open a dialog
  // that can only say so.
  useCommand("thread.usage", openUsage, Boolean(thread?.agentSessionId));
  return (
    // `pr-14` (56px) reserves the collapsed context-panel toggle's corner: its
    // 16px inset + 32px button + the same 8px gap the buttons to the left of it
    // use. ContextPanel's collapsed branch spells the same sum out.
    <header
      className="flex h-12 shrink-0 select-none items-center border-b border-line-soft/40 pl-4 pr-14"
      onMouseDown={startWindowDrag}
    >
      <div className="mr-3 flex min-w-0 flex-1 items-center" data-tauri-drag-region>
        <LeftPanelTitlebarToggle
          expanded={leftPanelExpanded}
          onToggle={onToggleLeftPanel}
        />
        <div className="flex min-w-0 flex-1 items-center">
          {/* Keep the conversation title readable when the qualifier badges
              compete for space: the title keeps a minimum width on the
              narrow/medium header (the badges truncate first, and are
              hidden below `sm`), while wide headers keep their natural
              content width. */}
          <div className="min-w-0 truncate text-sm font-semibold text-ink sm:min-w-24 lg:min-w-0">{thread?.title ?? t("thread.defaultTitle")}</div>
          {machine}
          {workspace}
        </div>
      </div>
      {/* The conversation's own account book. An icon rather than the amount:
          the header is for the conversation, and a number that changes every
          turn draws the eye away from it. A receipt (the bill for this
          conversation) rather than a coin or a wallet — those read as "money"
          in general, and the wallet already means the account balance in the
          activity rail. Hidden on a thread with no agent session — there is
          nothing to account for. */}
      {thread?.agentSessionId
        ? (
            <IconButton
              aria-haspopup="dialog"
              className="mr-2 size-8"
              data-testid="thread-usage"
              icon={<ReceiptText className="size-4" />}
              label={t("usage.open")}
              onClick={openUsage}
            />
          )
        : null}
      {action
        ? (
            <div className="flex shrink-0 items-center gap-1">
              {action}
            </div>
          )
        : null}
      <SessionUsageDialog
        onClose={() => setUsageOpen(false)}
        open={usageOpen}
        title={thread?.title ?? t("thread.defaultTitle")}
        usage={usage}
      />
    </header>
  );
}
