import type { CouncilChat, CouncilChatCard, CouncilChatMessage, CouncilChatQuote } from "@future-os/remote-protocol";
import type { Desk } from "./navigation";
import type { Filters } from "./useChatHistory";
import type { Board } from "./useCouncil";
import { ArrowDown, ArrowLeft, BookOpen, BriefcaseBusiness, ChevronRight, FileCheck, Folder, History, LoaderCircle, MessageCircle, Package, Quote, Reply, Search, Trash2, X } from "lucide-react";
import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatDateTime, formatTime } from "../../lib/date";
import { usePolling } from "../../lib/usePolling";
import { MarkdownContent } from "../markdown/MarkdownContent";
import { cardPage, chatDraft, chatSubmission, emptyChat, originalRequest, unique, withQuote } from "./chat";
import { ChatComposer } from "./ChatComposer";
import { ChatWork } from "./ChatWork";
import { chatKey } from "./outbox";
import { useChatHistory } from "./useChatHistory";
import { useCouncilDraft } from "./useCouncil";
import "./chat.css";

const symbols = { brief: FileCheck, result: Package, work: BriefcaseBusiness, project: Folder, session: MessageCircle, delegate: BriefcaseBusiness, memory: BookOpen };
type ChatHistory = ReturnType<typeof useChatHistory>;

function LinkedCard({ desk, card, message, history }: { desk: Desk; card: CouncilChatCard; message: CouncilChatMessage; history: ChatHistory }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const [proposal, setProposal] = useState<CouncilChatMessage>();
  const [accepted, setAccepted] = useState(false);
  const [missing, setMissing] = useState(false);
  const Icon = symbols[card.kind];
  if (!Icon)
    return null;
  const destination = cardPage(board, card);
  const delegate = card.kind === "delegate";
  const unavailable = !delegate && !destination;
  const projectId = proposal?.projectId;
  const project = unique(board.snapshot.projects, projectId ?? "");
  const change = proposal && chatSubmission(board, { text: proposal.text, quotes: proposal.quotes ?? [], projectId: projectId ?? "" });
  const original = delegate && history.lookup(card.id);
  const changed = proposal && (!original || !originalRequest(card, message, [original]) || original.text !== proposal.text || original.revision !== proposal.revision || JSON.stringify(original.quotes) !== JSON.stringify(proposal.quotes));
  function review(messages: CouncilChatMessage[]) {
    const original = originalRequest(card, message, messages);
    setMissing(!original);
    setProposal(original);
  }
  function open() {
    if (destination) {
      history.remember();
      desk.go(destination);
    }
    else if (delegate && !accepted) {
      const source = history.lookup(card.id);
      if (source)
        review([source]);
      else void history.load({ around: card.id }, page => review(page.messages));
    }
  }
  async function confirm() {
    if (!change || !proposal || board.settings || board.problem || changed || accepted)
      return;
    const receipt = await board.mutate({ ...change, chatSource: proposal.id });
    if (receipt?.status === "accepted")
      setAccepted(true);
  }
  return (
    <div className="cc-chat-link">
      <button type="button" className="cc-chat-card" data-kind={card.kind} disabled={!!board.problem || unavailable || accepted || history.busy} onClick={open}>
        <Icon size={18} />
        <span className="cc-grow">
          <small>{t(accepted ? "chat.started" : unavailable ? "chat.unavailable" : `chat.cards.${card.kind}`)}</small>
          <b dir="auto">{card.title}</b>
        </span>
        <ChevronRight size={15} />
      </button>
      {missing && <small role="alert">{t("chat.unavailable")}</small>}
      {proposal && change && !accepted && (
        <section className="cc-panel cc-pad cc-stack cc-chat-confirm">
          <strong>{t("chat.review")}</strong>
          <p dir="auto">{proposal.text}</p>
          {proposal.quotes?.map(q => (
            <button type="button" key={q.id} className="cc-chat-ref" onClick={() => void history.jump(q)}>
              <Quote size={13} />
              <span>{q.excerpt || history.lookup(q.id)?.text || t("chat.original")}</span>
            </button>
          ))}
          <small>{[board.host, project?.name ?? t(projectId ? "conflict" : "newProject"), t("newSession"), t(project?.participation === "lead" || project?.participation === "explore" ? "steer.noTools" : "steer.limits")].join(" · ")}</small>
          <div className="cc-row">
            {changed
              ? <small>{t("chat.unavailable")}</small>
              : (
                  <button type="button" className="cc-primary" disabled={!board.canSend || board.locked(change) || !!(projectId && !project) || project?.paused} onClick={() => void confirm()}>{t("chat.confirm")}</button>
                )}
            <button type="button" onClick={() => setProposal(undefined)}>{t("cancel")}</button>
          </div>
        </section>
      )}
    </div>
  );
}

function FiltersBar({ board, filters, search, disabled }: { board: Board; filters?: Filters; search: (values: Filters) => void; disabled: boolean }) {
  const { t } = useTranslation("council");
  return (
    <form
      className="cc-wrap cc-tight cc-row cc-chat-filters"
      onSubmit={(event) => {
        event.preventDefault();
        const form = new FormData(event.currentTarget);
        if (!disabled)
          search({ query: String(form.get("query")), day: String(form.get("day")), projectId: String(form.get("projectId")) });
      }}
    >
      <input name="query" type="search" className="cc-grow" aria-label={t("chat.search")} placeholder={t("chat.search")} defaultValue={filters?.query} />
      <input name="day" type="date" aria-label={t("chat.day")} defaultValue={filters?.day} />
      <select name="projectId" aria-label={t("chat.filterProject")} defaultValue={filters?.projectId}>
        <option value="">{t("chat.allProjects")}</option>
        {board.snapshot.projects.map(p => <option value={p.id} key={p.id}>{p.name}</option>)}
      </select>
      <button type="submit" className="cc-sub" disabled={disabled}>{t("chat.find")}</button>
    </form>
  );
}

function PendingReply({ sent }: { sent?: number }) {
  const { t } = useTranslation("council");
  // A paired host's clock can differ from ours. Count the observed wait there.
  const [start] = useState(() => sent ?? Date.now());
  const [elapsed, setElapsed] = useState(0);
  usePolling(() => setElapsed(Math.floor((Date.now() - start) / 1000)), 1000);
  return (
    <small role="status">
      <LoaderCircle size={13} className="inline-block motion-safe:animate-spin" aria-hidden="true" />
      {" "}
      {t("chat.pending")}
      {elapsed > 0 && <span aria-hidden="true" className="tabular-nums">{t("chat.elapsed", { seconds: elapsed })}</span>}
    </small>
  );
}

function Message({ desk, message, history, quote, remove }: { remove?: (m: CouncilChatMessage) => void; desk: Desk; message: CouncilChatMessage; history: ChatHistory; quote: (q: CouncilChatQuote) => void }) {
  const { t, i18n } = useTranslation("council");
  const bodyRef = useRef<HTMLDivElement>(null);
  const { id, revision, role, atMs, text, state, replyTo } = message;
  const source = replyTo && history.lookup(replyTo);
  const work = role === "user" && message.workReturn;
  const cards = message.cards?.map(card => <LinkedCard key={JSON.stringify(card)} desk={desk} card={card} message={message} history={history} />);
  const time = new Date(atMs).toISOString();
  function select() {
    const selection = window.getSelection();
    const selected = selection && bodyRef.current?.contains(selection.anchorNode) && bodyRef.current.contains(selection.focusNode) && selection.toString();
    const excerpt = selected && selected.trim() && text.includes(selected) ? selected : undefined;
    quote({ id, revision, excerpt });
  }
  return (
    <article className="cc-chat-message" data-role={role} data-message={id} data-focus={history.focus === id || undefined} tabIndex={-1}>
      <div className="cc-row cc-chat-meta">
        <b>{t(`chat.${role}`)}</b>
        <time dateTime={time} title={formatDateTime(time, i18n.language)}>{formatTime(time, i18n.language)}</time>
        <button type="button" className="cc-chat-quote" title={t("chat.select")} aria-label={t("chat.quote")} onMouseDown={e => e.preventDefault()} onClick={select}>
          <Quote size={13} />
          {t("chat.quote")}
        </button>
        {remove && (
          <button type="button" className="cc-chat-delete" title={t("chat.delete")} aria-label={t("chat.delete")} disabled={!desk.board.writable || history.busy} onClick={() => remove(message)}>
            <Trash2 size={13} />
          </button>
        )}
        {history.filters && <button type="button" className="cc-link" onClick={() => void history.jump({ id, revision })}>{t("chat.context")}</button>}
      </div>
      {replyTo && (
        <button type="button" className="cc-chat-reply" onClick={() => void history.jump({ id: replyTo })}>
          <Reply size={13} />
          <span>{source ? t("chat.reply", { text: source.text }) : t("chat.original")}</span>
        </button>
      )}
      {message.quotes?.map((q) => {
        const original = history.lookup(q.id);
        return (
          <button key={q.id} className="cc-chat-ref" type="button" onClick={() => void history.jump(q)}>
            <Quote size={13} />
            <span>{q.excerpt || (original?.revision === q.revision && original.text) || t("chat.original")}</span>
          </button>
        );
      })}
      {text && <div ref={bodyRef} dir="auto" className="cc-chat-body"><MarkdownContent content={text} /></div>}
      {!work && state && state !== "sent" && (id.startsWith("entry:")
        ? <small role="status">{t(`state.${state}`)}</small>
        : state === "pending"
          ? <PendingReply sent={desk.board.target ? undefined : atMs} />
          : <small role="status">{state === "failed" && message.failure ? t(`chat.failure.${message.failure}`, { defaultValue: t("chat.failed") }) : t(`chat.${state}`)}</small>)}
      {work ? <ChatWork work={work}>{cards}</ChatWork> : !!cards?.length && <div className="cc-chat-cards">{cards}</div>}
    </article>
  );
}

export function Chat({ desk, chat, hidden }: { desk: Desk; chat: CouncilChat; hidden?: boolean }) {
  const { board } = desk;
  const { t, i18n } = useTranslation("council");
  const [draft, edit] = useCouncilDraft(board, chatKey, emptyChat);
  const editorRef = useRef<HTMLTextAreaElement>(null);
  const [searching, setSearching] = useState(false);
  const [removal, setRemoval] = useState<{ through: number; message?: CouncilChatMessage }>();
  const history = useChatHistory(board, chat, hidden);
  const { messages, browsing, filters, error, busy } = history;
  const date = new Intl.DateTimeFormat(i18n.language, { dateStyle: "medium" });
  const latest = () => {
    setSearching(false);
    history.back(true);
  };
  const target = removal?.message;
  const change = target
    ? { op: "deleteChatMessage" as const, id: target.id, revision: target.revision }
    : { op: "clearChat" as const, through: removal?.through ?? 0 };
  async function confirmRemoval() {
    if (!removal || hidden)
      return;
    const receipt = await board.mutate(change);
    setRemoval(undefined);
    if (receipt?.status !== "saved")
      return;
    const current = chatDraft(board);
    edit({ ...current, quotes: current.quotes.filter(q => target && q.id !== target.id) });
    history.forget();
    setSearching(false);
  }
  function quote(q: CouncilChatQuote) {
    edit(withQuote(board, q));
    editorRef.current?.focus({ preventScroll: true });
  }
  return (
    <>
      <div className="cc-wrap cc-tight cc-row cc-chat-tools" data-testid="council-chat">
        {browsing && (
          <button
            type="button"
            className="cc-link"
            onClick={() => {
              history.back();
              setSearching(false);
            }}
          >
            <ArrowLeft size={15} />
            {t("chat.return")}
          </button>
        )}
        {history.more && (
          <button type="button" disabled={busy || !board.writable} onClick={() => void history.older()}>
            <History size={15} />
            {t("chat.older")}
          </button>
        )}
        {busy && <span role="status">{t("checking")}</span>}
        {error && <span className="cc-warn" role="alert">{t(error)}</span>}
        {(browsing || history.away) && (
          <button type="button" onClick={latest}>
            <ArrowDown size={15} />
            {t("chat.latest")}
          </button>
        )}
        <button type="button" className="cc-end" disabled={!!board.opening} aria-expanded={searching} onClick={() => setSearching(!searching)}>
          {searching ? <X size={15} /> : <Search size={15} />}
          {t("chat.search")}
        </button>
        {chat.through !== undefined && (
          <button type="button" disabled={!board.writable || busy || !chat.messages.length} onClick={() => setRemoval({ through: chat.through! })}>
            <Trash2 size={15} />
            {t("chat.clear")}
          </button>
        )}
      </div>
      {removal && (
        <section className="cc-wrap cc-tight cc-chat-removal" role="alertdialog" aria-label={t(target ? "chat.deleteTitle" : "chat.clearTitle")}>
          <strong>{t(target ? "chat.deleteTitle" : "chat.clearTitle")}</strong>
          {target && <p dir="auto">{target.text.slice(0, 120)}</p>}
          <p>{t(target ? "chat.deleteHint" : "chat.clearHint")}</p>
          <div className="cc-row">
            <button type="button" onClick={() => setRemoval(undefined)}>{t("cancel")}</button>
            <button type="button" className="cc-warn" disabled={!board.writable || busy || board.locked(change)} onClick={() => void confirmRemoval()}>{t(target ? "chat.deleteConfirm" : "chat.clearConfirm")}</button>
          </div>
        </section>
      )}
      {searching && <FiltersBar key={JSON.stringify(filters)} board={board} filters={filters} search={history.search} disabled={busy || !board.writable} />}
      <div ref={history.pane} className="cc-scroll cc-chat-scroll" onScroll={history.scroll}>
        <div className="cc-wrap cc-tight cc-chat-thread">
          {!messages.length && <p className="cc-chat-empty">{t(filters ? "chat.noMatches" : "chat.empty")}</p>}
          {messages.map((message, i) => (
            <div key={message.id}>
              {(!i || date.format(messages[i - 1]!.atMs) !== date.format(message.atMs)) && <small className="cc-chat-date">{date.format(message.atMs)}</small>}
              <Message desk={desk} message={message} history={history} quote={quote} remove={chat.through === undefined ? undefined : m => setRemoval({ through: chat.through!, message: m })} />
            </div>
          ))}
        </div>
      </div>
      <ChatComposer board={board} draft={draft} edit={edit} editor={editorRef} jump={history.jump} lookup={history.lookup} latest={latest} />
    </>
  );
}
