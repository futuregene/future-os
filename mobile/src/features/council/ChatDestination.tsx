import type { CouncilChatCard, CouncilChatMessage, CouncilSnapshot } from "@future-os/remote-protocol";
import { useEffect, useRef, useState } from "react";
import { Text } from "react-native";
import { ChatDelegate } from "./ChatDelegate";
import { slot } from "./journal";
import { currentQuestion, questions, type Route, type ScreenProps } from "./routes";
import { Action, Content, useStyles, useWords } from "./ui";

function one<T extends { id: string }>(rows: T[], id: string) {
  const matches = rows.filter(row => row.id === id);
  return matches.length === 1 ? matches[0] : undefined;
}

/** Resolve IDs against this host only. Never guess from a title, fall back to
 * another version, or use a session's current question in place of the link. */
export function destination(data: CouncilSnapshot, card: CouncilChatCard): Route | undefined {
  const { kind, id, revision, projectId, sessionId, runId, buildId, artifactId } = card;
  if (!id || !data.chat || !data.signedIn || !data.enabled) return;
  if (projectId && !one(data.projects, projectId)) return;
  switch (kind) {
    case "brief": case "session": {
      const sid = kind === "brief" ? sessionId : id;
      if (!sid || (sessionId && sessionId !== sid)) return;
      const session = one(data.sessions, sid);
      const owners = data.projects.filter(p => p.sessionIds.includes(sid));
      if (!session || owners.length > 1 || (projectId && owners[0]?.id !== projectId) || (runId && session.runId !== runId)) return;
      if (kind === "session") return { page: "session", sessionId: sid };
      const item = questions(data).find(q => q.session.id === sid && q.session.question?.id === id);
      if (item && currentQuestion(data, item)) return { page: "focus", batch: [item] };
      return;
    }
    case "project": {
      const project = one(data.projects, id);
      if (project && (!projectId || projectId === id) && (revision === undefined || project.revision === revision)) return { page: "project", projectId: id };
      return;
    }
    case "memory": {
      const memory = one(data.memories, id);
      if (memory && memory.access === "shareable" && memory.projectId === projectId && (revision === undefined || memory.revision === revision))
        return { page: "memory", projectId, memoryId: id };
      return;
    }
    case "work": case "result": {
      const entry = one(data.entries, id);
      if (!entry || entry.kind !== "work" || (revision !== undefined && entry.revision !== revision)
          || (sessionId && sessionId !== entry.sessionId) || (projectId && projectId !== entry.projectId)
          || (runId && runId !== entry.runId) || (buildId && buildId !== entry.buildId)
          || (artifactId && !one(entry.artifacts ?? [], artifactId))) return;
      if (kind === "work" && !artifactId && entry.control && data.workControl) return { page: "work", view: "progress", entry };
      return { page: "entry", entry, artifactId };
    }
  }
}

type Visit = Extract<Route, { page: "chatCard" }>;
export function ChatDestination({ c, back, visit, render }: ScreenProps & { visit: Visit; render(route: Route): React.ReactNode }) {
  const w = useWords(); const s = useStyles();
  const { message, card } = visit;
  const delegate = card.kind === "delegate" && message.role === "assistant" && message.replyTo === card.id && !card.id.startsWith("entry:");
  const [past, setPast] = useState<CouncilChatMessage>();
  const originals = c.data.chat?.messages.filter(item => item.id === card.id) ?? [];
  const original = delegate && originals.length <= 1 ? originals[0] ?? past : undefined;
  const tried = useRef(false);
  useEffect(() => {
    if (delegate && !original && !originals.length && !tried.current && !c.locked && c.live()) {
      tried.current = true;
      void c.inspect({ op: "chatHistory", around: card.id }).then(result => setPast(one(result?.chat?.messages ?? [], card.id)));
    }
  }, [delegate, original, originals.length, c, card.id]);
  // These views already revalidate against the live board. Keep the original
  // target so a successful answer can finish its review instead of disappearing.
  const [pinned] = useState(() => {
    const route = destination(c.data, card);
    return route?.page === "focus" || route?.page === "entry" ? route : undefined;
  });
  const route = pinned ?? destination(c.data, card);
  if (c.fresh && c.online && c.data.chat) {
    if (delegate && original?.role === "user" && (!original.state || original.state === "sent") && original.projectId === message.projectId && (!card.projectId || original.projectId === card.projectId)
      && (card.revision === undefined || original.revision === card.revision))
      return <ChatDelegate c={c} draftKey={slot("chatDelegate", original.id)} original={original} back={back} />;
    if (route) return render(route);
  }
  const older = (card.kind === "result" || card.kind === "work") && !c.data.entries.some(row => row.id === card.id) && c.data.moreHistory;
  return <Content>
    <Text style={s.hint}>{card.title}</Text>
    <Text style={s.warn}>{c.loading || c.busy ? w("正在核对…", "Checking…") : w("原记录已变更或未载入，无法打开这个版本。", "The original changed or isn’t loaded. This version can’t be opened.")}</Text>
    {older && <Action label={w("查找更早的记录", "Check earlier records")} disabled={c.locked} onPress={() => c.setPage(c.page + 1)} />}
    <Action label={w("返回对话", "Back to chat")} onPress={back} />
  </Content>;
}
