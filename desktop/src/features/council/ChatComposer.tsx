import type { CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import type { RefObject } from "react";
import type { ChatDraft } from "./chat";
import type { Board } from "./useCouncil";
import { ArrowUp, Folder, LoaderCircle, Paperclip, Plus, Quote, X } from "lucide-react";
import { useState } from "react";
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
  const { projects, phasePreferences, chat } = board.snapshot;
  const { projectId, text, quotes, files = [] } = draft;
  const [options, setOptions] = useState(false);
  const [review, setReview] = useState<ChatDraft>();
  const sources = quotes.map(q => lookup(q.id));
  const origins = quotes.map((q, i) => sources[i] ?? (q.id.startsWith("entry:") ? unique(board.snapshot.entries, q.id.slice(6)) : undefined));
  const scopes = new Set(origins.filter(Boolean).map(m => m?.projectId ?? ""));
  const inferred = scopes.size === 1 && origins.every(Boolean) ? origins[0]?.projectId : undefined;
  const project = unique(projects, projectId || inferred || "");
  const mode = phasePreferences?.find(p => p.projectId === project?.id && p.phase === "implement")?.participation ?? project?.participation;
  const restricted = mode === "lead" || mode === "explore";
  const supportsFiles = !board.target && board.snapshot.submitAttachments === true;
  const canChooseProject = !board.opening && (!!projects.length || !!projectId);
  const optionsLabel = t(!supportsFiles ? "chat.chooseProject" : canChooseProject ? "chat.options" : "agent:composer.attachFiles");
  const hint = t(chat?.automatic === true ? "chat.automatic" : "chat.legacy");
  const patch = (change: Partial<ChatDraft>) => edit({ ...chatDraft(board), ...change });
  const attachments = useCouncilAttachments({
    files,
    enabled: supportsFiles,
    // A downgraded local host can still have drafts with removable files.
    showSavedFiles: !board.target,
    disabled: board.busy,
    retained: path => board.book.retainsFile(path),
    onChange: files => patch({ files }),
  });
  const mutation = chatMutation(board, draft);
  const stale = quotes.some((q, i) => (origins[i] && origins[i].revision !== q.revision) || (q.excerpt && sources[i] && !sources[i].text.includes(q.excerpt)));
  const mixed = scopes.size > 1 || (!!projectId && scopes.size > 0 && !scopes.has(projectId));
  const warning = !board.opening && ((quotes.length > 8 && "chat.limit")
    || ((projectId || inferred) && !project && "conflict")
    || (project?.paused && "blocked")
    || (stale && "chat.unavailable")
    || (mixed && "chat.scope")
    || (!!files.length && !supportsFiles && "fileConflict")
    || (!board.busy && board.locked(mutation) && "unconfirmed"));
  const disabled = !board.canSend || !text.trim() || attachments.busy || !!warning;

  const reviewing = mutation.op === "submit" && review === draft;

  async function send(confirmed = false) {
    if (disabled || board.settings || editor.current?.closest("[hidden], [inert]") || chatDraft(board) !== draft)
      return;
    setOptions(false);
    // Only the explicit confirmation button can hand off a file-bearing draft.
    // Enter, a double click and restored drafts never count as confirmation.
    if (mutation.op === "submit" && !(confirmed && reviewing)) {
      setReview(draft);
      return;
    }
    setReview(undefined);
    const receipt = await board.mutate(mutation, chatKey);
    if (receipt?.status === (mutation.op === "submit" ? "accepted" : "saved")) {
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
              const origin = origins[index];
              const label = q.excerpt || quoted?.text || (origin && "title" in origin && origin.title) || t("chat.original");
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
          placeholder={board.problem ? t("draftOnly") : files.length ? t("prompt.delegate") : hint}
          aria-description={files.length ? t("chat.files") : hint}
          rows={1}
          value={text}
          onChange={e => patch({ text: e.target.value })}
          onPaste={attachments.onPaste}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing && e.keyCode !== 229) {
              e.preventDefault();
              if (!e.repeat)
                void send();
            }
          }}
        />
        {reviewing && (
          <div className="cc-row cc-chat-handoff">
            <div className="cc-grow" role="status">
              {t("chat.reviewFiles")}
              <small>{[board.host, project?.name ?? t(quotes.length ? "chat.follow" : "newProject"), t("newSession"), t(restricted ? "steer.noTools" : "steer.limits")].join(" · ")}</small>
            </div>
            <button type="button" onClick={() => setReview(undefined)}>{t("cancel")}</button>
            <button type="button" className="cc-primary" disabled={disabled} onClick={() => void send(true)}>{t("chat.startTask")}</button>
          </div>
        )}
        <div className="cc-row cc-chat-controls">
          {(supportsFiles || canChooseProject) && (
            <button
              ref={attachments.triggerRef}
              type="button"
              className="cc-toggle"
              title={optionsLabel}
              aria-label={optionsLabel}
              aria-expanded={canChooseProject ? options : undefined}
              aria-busy={attachments.busy}
              data-cc-drop={attachments.dragging || undefined}
              disabled={!canChooseProject && (board.busy || attachments.busy)}
              onClick={() => canChooseProject ? setOptions(!options) : attachments.pick()}
            >
              {attachments.busy ? <LoaderCircle size={18} className="animate-spin" /> : <Plus size={18} />}
            </button>
          )}
          {options && supportsFiles && (
            <button
              type="button"
              disabled={board.busy || attachments.busy}
              onClick={() => {
                setOptions(false);
                attachments.pick();
              }}
            >
              <Paperclip size={15} />
              {t("agent:composer.attachFiles")}
            </button>
          )}
          {options && canChooseProject && (
            <label>
              {t("project")}
              <select
                aria-label={t("project")}
                value={projectId}
                onChange={(e) => {
                  patch({ projectId: e.target.value });
                  setOptions(false);
                  editor.current?.focus();
                }}
              >
                <option value="">{inferred && !projectId && project ? t("chat.quotedProject", { project: project.name }) : t(quotes.length ? "chat.follow" : "chat.general")}</option>
                {projectId && !project && <option disabled value={projectId}>{t("conflict")}</option>}
                {projects.map(p => <option key={p.id} value={p.id} disabled={p.paused}>{p.name}</option>)}
              </select>
            </label>
          )}
          {!board.opening && !options && (projectId || inferred) && (
            <span className="cc-chat-project" title={project?.name}>
              <Folder size={14} />
              <span>{!project ? t("conflict") : projectId ? project.name : t("chat.quotedProject", { project: project.name })}</span>
              {projectId && <button type="button" aria-label={t("chat.clearProject")} onClick={() => patch({ projectId: "" })}><X size={14} /></button>}
            </span>
          )}
          {!!files.length && !reviewing && <span className="cc-grow" role="status">{t("chat.files")}</span>}
          <button type="button" className="cc-primary cc-end" disabled={disabled || reviewing} aria-label={t("chat.send")} title={files.length ? t("chat.files") : hint} onClick={() => void send()}>
            <ArrowUp size={17} />
          </button>
        </div>
      </div>
      {warning && <small className="cc-footnote" role="status">{t(warning)}</small>}
    </footer>
  );
}
