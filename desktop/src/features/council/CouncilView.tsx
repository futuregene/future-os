import type { ReactNode } from "react";
import type { StoredThread } from "../../integrations/storage/threadStore";
import type { Desk, Detail, Tab } from "./navigation";
import type { Council } from "./useCouncil";
import { councilTourKey } from "@future-os/remote-protocol";
import { ArrowLeft, CircleHelp, Folder, History, ListTodo, MessageCircle, Orbit, Package, Quote, RefreshCw, Settings, X } from "lucide-react";
import { Activity as KeepAlive, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { listThreads } from "../../integrations/storage/threadStore";
import { isMacOS } from "../../lib/platform";
import { startWindowDrag } from "../../lib/windowDrag";
import { ActivityList, All, Today } from "./Briefs";
import { cardPage, withQuote } from "./chat";
import { Chat } from "./ChatThread";
import { targetIssue } from "./client";
import { Composer } from "./Composer";
import { CouncilIcon } from "./CouncilIcon";
import { RecentDecisions } from "./DecisionHistory";
import { Generating } from "./Discovery";
import { EntryDetail, Receipts, ResultPage } from "./Entries";
import { owner } from "./navigation";
import { runningSessions } from "./orbitState";
import { chatKey } from "./outbox";
import { ProjectDetail, Projects, SessionDetail } from "./Projects";
import { currentEntry } from "./proof";
import { Results } from "./Results";
import { Review } from "./Review";
import { Running } from "./Running";
import { Confirm, HostPicker, Row, Status } from "./Shared";
import { Tour } from "./Tour";
import { useDiscovery, useReaderVisible } from "./useDiscovery";
import "./council.css";

function firstVisit() {
  try {
    return !localStorage.getItem(councilTourKey);
  }
  catch {
    return true;
  }
}

function finishTour() {
  try {
    localStorage.setItem(councilTourKey, "1");
  }
  catch {
    // A storage restriction must never trap the reader in the guide.
  }
}

interface Props {
  council: Council;
  parked?: boolean;
  covered?: boolean;
  workspacePaths?: string[];
  onExit: () => void;
  onSettings: () => void;
  onRemote: () => void;
  onTakeOver: (desktopId: string) => Promise<void>;
  onOpenLocal: (thread: StoredThread) => void;
  onOpenRemote: (desktopId: string, sessionId: string) => void;
}

function DetailPage({ desk, detail }: { desk: Desk; detail: Exclude<Detail, { kind: "review" }> }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const { entries, projects, sessions } = board.snapshot;
  const unavailable = <p>{t("conflict")}</p>;
  switch (detail.kind) {
    case "session": {
      const item = sessions.find(s => s.id === detail.id);
      return item ? <SessionDetail key={owner(board, item.id)?.id ?? ""} desk={desk} session={item} /> : unavailable;
    }
    case "project": {
      const item = projects.find(p => p.id === detail.id);
      return item ? <ProjectDetail desk={desk} project={item} /> : unavailable;
    }
    case "activity": return <ActivityList desk={desk} />;
    case "decisions": return <RecentDecisions desk={desk} />;
    case "receipts": return <Receipts desk={desk} />;
    case "entry": return detail.result ? <ResultPage desk={desk} entry={detail.entry} options={detail.result === "options"} /> : <EntryDetail desk={desk} entry={detail.entry} artifactId={detail.artifactId} projectOutput={detail.projectOutput} />;
    case "memory": {
      const memory = board.snapshot.memories.find(item => item.id === detail.card.id);
      return memory && cardPage(board, detail.card)
        ? (
            <>
              <h1>{memory.topic || detail.card.title}</h1>
              <p dir="auto">{memory.text}</p>
              <small>{memory.source}</small>
            </>
          )
        : unavailable;
    }
    case "pile": {
      const folded = entries.filter(e => e.folded);
      return (
        <>
          <h2>{t("pile", { n: folded.length })}</h2>
          {folded.map(entry => <Row key={entry.id} title={entry.title} note={t(`state.${entry.status}`)} onClick={() => desk.go({ kind: "entry", entry })} />)}
        </>
      );
    }
  }
}

function Body({ desk, tab, navigate, detail, hidden, reading = false, orbit }: { desk: Desk; tab: Tab; navigate: (tab: Tab) => void; detail?: Detail; hidden?: boolean; reading?: boolean; orbit?: ReactNode }) {
  const { t } = useTranslation("council");
  const { board } = desk;
  const entry = detail?.kind === "entry" ? detail.entry : undefined;
  const projectId = detail?.kind === "project" ? detail.id : entry?.projectId;
  const sessionId = detail?.kind === "session" ? detail.id : undefined;
  const session = board.snapshot.sessions.find(item => item.id === sessionId);
  const group = sessionId ? owner(board, sessionId)?.id : projectId;
  if (!detail && tab === "chat" && board.snapshot.chat)
    return <Chat desk={desk} chat={board.snapshot.chat} hidden={hidden} />;
  const result = detail?.kind === "entry" && detail.result;
  const compose = !detail
    ? tab !== "results"
    : result && entry
      ? projectId && currentEntry(entry, board.snapshot)
      : !entry?.control && (projectId || (session && !session.question && session.status !== "approval"));
  return (
    <>
      {detail && (
        <div className="cc-wrap cc-tight cc-back cc-row">
          <button className="cc-back-button" type="button" onClick={desk.back}>
            <ArrowLeft size={17} />
            {t("back")}
          </button>
          {!result && desk.quote && entry && currentEntry(entry, board.snapshot) && (
            <button className="cc-link" type="button" onClick={() => desk.quote?.({ id: `entry:${entry.id}`, revision: entry.revision })}>
              <Quote size={15} />
              {t("chat.discuss")}
            </button>
          )}
          <small className="cc-end">{board.host}</small>
        </div>
      )}
      {detail?.kind === "review"
        ? <Review desk={desk} questions={detail.questions} />
        : (
            <div key={tab} className={detail?.kind === "pile" ? "cc-scroll cc-drawer" : "cc-scroll"}>
              {detail
                ? <article className={detail.kind === "activity" ? "cc-wrap" : "cc-wrap cc-tight cc-panel cc-detail cc-stack"}><DetailPage detail={detail} desk={desk} /></article>
                : (
                    <div className={tab === "all" ? "cc-wrap cc-wide" : "cc-wrap"}>
                      {tab === "today" && <Today desk={desk} navigate={navigate} reading={reading} />}
                      {tab === "all" && <All desk={desk} navigate={navigate} reading={reading} />}
                      {tab === "projects" && <Projects desk={desk} />}
                      {tab === "results" && <Results desk={desk} active={reading} />}
                      {orbit}
                    </div>
                  )}
            </div>
          )}
      {!hidden && compose && <Composer key={JSON.stringify([group, sessionId])} desk={desk} projectId={group} sessionId={sessionId} entry={entry} result={!!result} />}
    </>
  );
}

function Surface({ council, parked = false, covered, workspacePaths = [], onExit, onRemote, onTakeOver, onOpenLocal, onOpenRemote, onSettings }: Props) {
  const { t } = useTranslation("council");
  const { peer, opening, problem } = council;
  const snapshot = council.snapshot ?? opening;
  const [tab, setTab] = useState<Tab>(() => snapshot?.chat ? "chat" : council.book?.drafts.get("all") ? "all" : "today");
  const [pages, setPages] = useState<Detail[]>([]);
  const [error, setError] = useState("");
  const generationRef = useRef(0);
  const openersRef = useRef<HTMLElement[]>([]);
  const rootRef = useRef<HTMLDivElement>(null);
  const detail = pages[pages.length - 1];
  const [tour, setTour] = useState<boolean>();
  const [first] = useState(firstVisit);
  const visible = useReaderVisible() && !parked && !covered;
  const discovery = useDiscovery(council, visible, tab === "projects" && !detail, navigate);
  const generating = discovery?.generating;
  const wasParkedRef = useRef(false);
  const { refresh } = council;
  useLayoutEffect(() => {
    if (wasParkedRef.current && !parked && !generating)
      refresh(); // The reader may have answered directly in the conversation.
    wasParkedRef.current = parked;
  }, [parked, refresh, generating]);
  const guiding = (tour ?? (first && (!discovery || tab === "today" || tab === "chat"))) && !!council.snapshot && council.enabled && !generating;
  const reading = visible && !council.settings && !guiding && !generating && !detail && !council.memoryProject
    && (snapshot?.historyPage ?? 0) === council.page && (tab === "today" || tab === "all");
  // Keep the project's page while a child detail is open. KeepAlive suspends
  // effects inside ProjectDetail, which would otherwise unload its sources.
  const { setProject } = council;
  const project = pages.find(page => page.kind === "project");
  const projectId = project?.kind === "project" && snapshot?.projects.some(item => item.id === project.id) ? project.id : undefined;
  useEffect(() => {
    if (projectId) {
      setProject(projectId);
      return () => setProject(undefined);
    }
  }, [projectId, setProject]);
  const bookmarkRef = useRef<{ focus: HTMLElement; scroll: number } | null>(null);
  const readerRef = useRef<HTMLDivElement>(null);
  const guideButtonRef = useRef<HTMLButtonElement>(null);
  function closeTour() {
    finishTour();
    if (!bookmarkRef.current && guideButtonRef.current)
      remember(guideButtonRef.current);
    setTour(false);
  }
  function remember(focus: HTMLElement) {
    bookmarkRef.current = { focus, scroll: readerRef.current?.querySelector(":scope > .cc-layer:not([hidden]) > .cc-scroll")?.scrollTop ?? 0 };
  }
  useLayoutEffect(() => {
    if (parked || guiding || !bookmarkRef.current)
      return;
    const { focus, scroll } = bookmarkRef.current;
    bookmarkRef.current = null;
    const page = readerRef.current?.querySelector(":scope > .cc-layer:not([hidden]) > .cc-scroll");
    if (page)
      page.scrollTop = scroll;
    const target = focus.isConnected && !focus.matches(":disabled") ? focus : rootRef.current?.querySelector<HTMLElement>(".cc-layer:not([hidden]) .cc-back-button");
    target?.focus({ preventScroll: true });
  }, [parked, guiding]);
  useLayoutEffect(() => {
    if (openersRef.current.length > pages.length) {
      const opener = openersRef.current.pop();
      opener?.focus({ preventScroll: true });
    }
    else if (detail && detail.kind !== "review") {
      rootRef.current?.querySelector<HTMLElement>(".cc-layer:not([hidden]) .cc-back-button")?.focus();
    }
  }, [detail, pages.length]);
  useLayoutEffect(() => {
    const next = ++generationRef.current;
    return () => {
      generationRef.current = next + 1;
    };
  }, [detail, problem, snapshot, peer?.bridgeInstanceId, guiding, parked, generating]);
  function navigate(next: Tab) {
    openersRef.current = [];
    setError("");
    setPages([]);
    if (council.page && (next !== tab || detail))
      council.setPage(0);
    setTab(next);
    if (next === "today" || next === "all")
      council.book?.drafts.set("all", next === "all");
  }
  function go(page: Detail) {
    setError("");
    openersRef.current.push(document.activeElement as HTMLElement);
    setPages([...pages, page]);
  }
  function back() {
    setError("");
    setPages(pages.slice(0, -1));
  }
  async function conversation(id: string, button: HTMLElement) {
    if (problem || !id || targetIssue(peer, council.target) || snapshot?.sessions.filter(item => item.id === id).length !== 1) {
      setError("conflict");
      return;
    }
    if (peer) {
      remember(button);
      onOpenRemote(peer.desktopId, id);
      return;
    }
    const token = generationRef.current;
    const rows = await listThreads().catch(() => []);
    if (token !== generationRef.current || !button.isConnected)
      return;
    const threads = rows.filter(item => item.agentSessionId === id && item.status === "active");
    if (threads.length === 1) {
      remember(button);
      onOpenLocal(threads[0]!);
    }
    else {
      setError("noThread");
    }
  }
  const desk: Desk | undefined = snapshot && council.enabled && council.book ? { board: { ...council, snapshot, book: council.book }, workspacePaths, go, back, conversation, discovery } : undefined;
  if (desk && snapshot?.chat) {
    desk.quote = (message) => {
      desk.board.book.drafts.set(chatKey, withQuote(desk.board, message));
      navigate("chat");
    };
    desk.chat = () => navigate("chat");
  }
  const tabs = [["chat", MessageCircle], ["today", ListTodo], ["projects", Folder], ["results", Package], ["running", Orbit]] as const;
  const running = desk && runningSessions(desk.board);
  const orbit = desk && tab === "running" && <Running desk={desk} sessions={running} visible={visible && !detail && !guiding && !council.settings} />;
  return (
    <div
      ref={rootRef}
      hidden={parked}
      className="cc cc-page"
      data-testid="council"
      onKeyDown={(e) => {
        if (e.key !== "Escape" || e.nativeEvent.isComposing || document.querySelector("[aria-modal=\"true\"]"))
          return;
        e.stopPropagation();
        if (guiding)
          closeTour();
        else if (detail)
          back();
        else onExit();
      }}
    >
      <div className="cc-layer" inert={guiding}>
        <header className="cc-bar" onMouseDown={startWindowDrag}>
          <div className={isMacOS ? "cc-top cc-mac" : "cc-top"}>
            <button type="button" className="cc-brand" onClick={() => guiding ? closeTour() : navigate(snapshot?.chat ? "chat" : "today")}>
              <CouncilIcon size={32} className={first ? undefined : "cc-opening"} />
              {t("brand")}
            </button>
            {desk && !generating && (
              <nav>
                {tabs.filter(([name]) => name !== "chat" || snapshot?.chat).map(([name, Icon]) => (
                  <button
                    key={name}
                    disabled={!!opening}
                    data-tip={name === "running" ? "activity" : name}
                    type="button"
                    title={name === "running" && !running ? t("activityUnknown") : undefined}
                    aria-current={tab === name || (tab === "all" && name === "today") ? "page" : undefined}
                    onClick={() => navigate(name === "today" && council.book?.drafts.get("all") ? "all" : name)}
                  >
                    <Icon size={17} />
                    {t(name === "chat" ? "chat.tab" : name === "today" ? "briefs" : name === "running" ? "orbit.tab" : name)}
                    {name === "running" && !!running?.length && <span className="cc-orbit-count">{running.length}</span>}
                  </button>
                ))}
              </nav>
            )}
            <div className="cc-end cc-tools">
              <HostPicker council={council} />
              <button type="button" aria-label={t("refresh")} title={t("refresh")} onClick={council.refresh}><RefreshCw size={17} /></button>
              {desk && !generating && <button type="button" disabled={!!opening} aria-label={t("receipts")} title={t("receipts")} onClick={() => go({ kind: "receipts" })}><History size={18} /></button>}
              {desk && !generating && (
                <button
                  type="button"
                  ref={guideButtonRef}
                  disabled={!!opening}
                  aria-label={t("tour.open")}
                  title={t("tour.open")}
                  onClick={(e) => {
                    remember(e.currentTarget);
                    setTour(true);
                  }}
                >
                  <CircleHelp size={18} />
                </button>
              )}
              <button
                data-tip="settings"
                type="button"
                aria-label={t("settings")}
                title={t("settings")}
                onClick={onSettings}
              >
                <Settings size={18} />
              </button>
              <button type="button" aria-label={t("exit")} title={t("exit")} onClick={onExit}><X size={19} /></button>
            </div>
          </div>
        </header>
        <Status council={council} />
        {(error || (peer && problem)) && (
          <div className="cc-row cc-status">
            {error && <span role="alert">{t(error)}</span>}
            {peer && problem === "standby" && (
              <Confirm label={t("takeOver")} detail={t("takeHint", { host: council.host })} onConfirm={() => void onTakeOver(peer.desktopId).catch(() => setError("loadError"))} />
            )}
            {peer && <button type="button" onClick={onRemote}>{t("manage")}</button>}
          </div>
        )}
        {desk && generating && <Generating discovery={discovery} host={council.host} />}
        {desk && !generating && (
          <div className="cc-layer" ref={readerRef}>
            <div className="cc-layer" hidden={!!detail && !guiding}><Body desk={desk} tab={tab} navigate={navigate} hidden={!!detail && !guiding} reading={tab === "results" ? visible && !detail && !guiding && !council.settings : reading} orbit={orbit} /></div>
            {/* Park projects and Activity while reading a child page. Keep scroll and edits, but suspend effects. */}
            {pages.map(page => (page === detail || page.kind === "project" || page.kind === "activity") && (
              <KeepAlive key={page.kind === "project" ? `project:${page.id}` : page.kind === "activity" ? "activity" : pages.length} mode={page === detail ? "visible" : "hidden"}>
                <div className="cc-layer" hidden={guiding || page !== detail}><Body desk={desk} tab={tab} navigate={navigate} detail={page} hidden={page !== detail} /></div>
              </KeepAlive>
            ))}
          </div>
        )}
        {!desk && (
          <div className="cc-wrap cc-heading cc-stack">
            <h1>{t("brand")}</h1>
            <p>{t(!problem && !council.enabled ? "disabled" : problem ?? "checking")}</p>
            <button className="cc-primary" type="button" onClick={onSettings}>{t("settings")}</button>
          </div>
        )}
      </div>
      {guiding && <Tour close={closeTour} chat={tab === "chat" ? council.snapshot?.chat : undefined} />}
    </div>
  );
}

export function CouncilView(props: Props) {
  const { binding, peer, enabled, snapshot, opening } = props.council;
  // The scoped chat preview and the full board share one editor and scroll position.
  const key = JSON.stringify([binding, peer?.bridgeInstanceId, enabled, !!(opening || snapshot?.discovery), !!(opening || snapshot?.chat)]);
  return <Surface key={key} {...props} />;
}
