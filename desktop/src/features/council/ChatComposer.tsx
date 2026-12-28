import type { CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import type { RefObject } from "react";
import type { ChatDraft } from "./chat";
import type { Board } from "./useCouncil";
import { ArrowUp, BriefcaseBusiness, MessageCircle, Quote, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { chatDraft, chatMutation, unique } from "./chat";
import { useCouncilAttachments } from "./CouncilAttachments";
import { chatKey } from "./outbox";

interface Props {
  board: Board;
  draft: ChatDraft;
  edit: (draft: ChatDraft) => void;
  editor: RefObject<HTMLTextAreaElement | null>;
  lookup: (id: string) => CouncilChatMessage | undefined;
  jump: (link: CouncilChatQuote) => void;
  latest: () => void;
}

export function ChatComposer({ board, draft, edit, editor, lookup, jump, latest }: Props) {
  const { t } = useTranslation("council");
  const { projects, phasePreferences } = board.snapshot;
  const { projectId, text, quotes, files = [], work } = draft;
  const sources = quotes.map(q => lookup(q.id));
  const scopes = new Set(sources.filter(Boolean).map(m => m?.projectId ?? ""));
  const inferred = scopes.size === 1 && sources.every(Boolean) ? sources[0]?.projectId : undefined;
  const project = unique(projects, projectId || inferred || "");
  const mode = phasePreferences?.find(p => p.projectId === project?.id && p.phase === "implement")?.participation ?? project?.participation;
  const restricted = mode === "lead" || mode === "explore";
  const supportsFiles = !board.target && !!board.snapshot.submitAttachments;
  const patch = (change: Partial<ChatDraft>) => edit({ ...chatDraft(board), ...change });
  const attachments = useCouncilAttachments({
    files,
    enabled: work && supportsFiles,
    disabled: board.busy,
    retained: path => board.book.retainsFile(path),
    onChange: files => patch({ files }),
  });
  const mutation = chatMutation(board, draft);
  const stale = quotes.some((q, i) => sources[i] && (sources[i]!.revision !== q.revision || (q.excerpt && !sources[i]!.text.includes(q.excerpt))));
  const mixed = scopes.size > 1 || (!!projectId && scopes.size > 0 && !scopes.has(projectId));
  const warning = (quotes.length > 8 && "chat.limit")
    || ((projectId || inferred) && !project && "conflict")
    || (project?.paused && "blocked")
    || (stale && "chat.unavailable")
    || (mixed && "chat.scope")
    || (!!files.length && (!work || !supportsFiles) && "fileConflict")
    || (!board.busy && board.locked(mutation) && "unconfirmed");
  const disabled = !board.canSend || !text.trim() || attachments.busy || !!warning;

  async function send() {
    if (disabled || board.settings || editor.current?.closest("[hidden], [inert]") || chatDraft(board) !== draft)
      return;
    const receipt = await board.mutate(mutation, chatKey);
    if (receipt?.status === (work ? "accepted" : "saved")) {
      latest();
      editor.current?.focus({ preventScroll: true });
    }
  }

  return (
    <footer className="cc-footer cc-chat-composer">
      {attachments.tray}
      <div className="cc-compose">
        {!!quotes.length && (
          <div className="cc-chat-quotes">
            {quotes.map((q, index) => {
              const quoted = sources[index];
              const entry = q.id.startsWith("entry:") && unique(board.snapshot.entries, q.id.slice(6));
              const label = q.excerpt || quoted?.text || (entry && entry.title) || t("chat.original");
              return (
                <div className="cc-row" key={q.id}>
                  <button className="cc-grow" type="button" onClick={() => jump(q)} title={label}>
                    <Quote size={13} />
                    {quoted && <b>{t(`chat.${quoted.role}`)}</b>}
                    <span>{label}</span>
                  </button>
                  <button type="button" aria-label={t("chat.remove")} onClick={() => patch({ quotes: quotes.filter(item => item.id !== q.id) })}><X size={14} /></button>
                </div>
              );
            })}
          </div>
        )}
        <textarea
          ref={editor}
          aria-label={t("chat.input")}
          placeholder={t(board.problem ? "draftOnly" : work ? "prompt.delegate" : "chat.input")}
          rows={1}
          value={text}
          onChange={e => patch({ text: e.target.value })}
          onPaste={attachments.onPaste}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229 && (!work || e.ctrlKey || e.metaKey)) {
              e.preventDefault();
              if (!e.repeat)
                void send();
            }
          }}
        />
        <div className="cc-row cc-chat-controls">
          <div className="cc-chat-modes">
            <button type="button" aria-pressed={!work} disabled={!!files.length} onClick={() => patch({ work: false })}>
              <MessageCircle size={14} />
              {t("chat.tab")}
            </button>
            <button type="button" aria-pressed={work} onClick={() => patch({ work: true })}>
              <BriefcaseBusiness size={14} />
              {t("chat.work")}
            </button>
          </div>
          {attachments.button}
          <select aria-label={t("project")} value={projectId} onChange={e => patch({ projectId: e.target.value })}>
            <option value="">{inferred && !projectId && project ? t("chat.quotedProject", { project: project.name }) : t(quotes.length ? "chat.follow" : work ? "newProject" : "chat.general")}</option>
            {projectId && !project && <option disabled value={projectId}>{t("conflict")}</option>}
            {projects.map(p => <option key={p.id} value={p.id} disabled={p.paused}>{p.name}</option>)}
          </select>
          <button type="button" className="cc-primary cc-end" disabled={disabled} aria-label={t(work ? "submit.delegate" : "chat.send")} onClick={() => void send()}>
            {work && t("submit.delegate")}
            <ArrowUp size={17} />
          </button>
        </div>
      </div>
      {(warning || work) && <small className="cc-footnote" role="status">{warning ? t(warning) : [board.host, t("newSession"), t(restricted ? "steer.noTools" : "steer.limits")].join(" · ")}</small>}
    </footer>
  );
}
