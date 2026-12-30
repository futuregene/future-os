import remarkParse from "remark-parse";
import { unified } from "unified";

export interface Report { agent: string | null; todo: string; evidence: string; checked?: boolean }

// supervision::flush emits one line per note. The scheduler joins queued batches
// with a blank line. Only classify intact envelopes, never arbitrary pasted JSON.
const header = /^\[future-goal\] goal (\S+): (\d+) event\(s\)\. Reconcile current status before acting; events may be stale\. Read `future goal supervisor events --goal \1` for full evidence\.$/;

function parseBatch(batch: string) {
  const reports: Array<Report | string> = [];
  const [first, ...lines] = batch.split("\n");
  const match = header.exec(first ?? "");
  if (!match || Number(match[2]) !== lines.length)
    return null;
  for (const line of lines) {
    const prefix = `[future-goal] goal ${match[1]}`;
    if (line.startsWith(`${prefix}: `) || line.startsWith(`${prefix} needs `)) {
      reports.push(line.slice(prefix.length).replace(/^:? /, ""));
      continue;
    }
    try {
      const note = JSON.parse(line);
      if (note?.type !== "task_delivery" || note.goal_id !== match[1] || note.delivery !== "awaiting_review"
        || typeof note.todo_id !== "string" || typeof note.evidence_tail !== "string"
        || (note.agent_id !== null && typeof note.agent_id !== "string")) {
        return null;
      }
      reports.push({ agent: note.agent_id, todo: note.todo_id, evidence: typeof note.evidence_markdown === "string" && note.evidence_markdown.trim() ? note.evidence_markdown : note.evidence_tail, checked: note.validation?.ok });
    }
    catch {
      return null;
    }
  }
  return reports.length ? reports : null;
}

interface PromptPart {
  offset: number;
  content: string;
  reports: Array<Report | string> | null;
}

const markdown = unified().use(remarkParse);

// Older queues could join a user's paragraphs and several supervisor batches
// in one message. Only an entire blank-line-delimited batch changes the author.
export function splitWorkerPrompts(content: string): PromptPart[] {
  if (!content.includes("[future-goal] goal "))
    return [{ offset: 0, content, reports: null }];

  // A blank line inside a fenced example is not a queue boundary. Let the
  // Markdown parser handle fence length, info strings and unclosed fences.
  const blockStarts = /```|~~~/u.test(content)
    ? new Set(markdown.parse(content).children.map(node => node.position?.start.offset))
    : null;
  const parts: PromptPart[] = [];
  let start = 0;
  for (const boundary of content.matchAll(/\n{2,}|$/gu)) {
    const end = boundary.index;
    const batch = content.slice(start, end);
    const offset = start;
    start = end + boundary[0].length;
    if (!batch)
      continue;
    const reports = batch.startsWith("[future-goal] goal ") && (!blockStarts || blockStarts.has(offset))
      ? parseBatch(batch)
      : null;
    const previous = parts[parts.length - 1];
    if (previous && Boolean(previous.reports) === Boolean(reports)) {
      if (reports)
        previous.reports?.push(...reports);
      continue;
    }
    parts.push({ offset, content: "", reports });
  }
  // Slice from the source, not reconstructed lines: only remove the queue's
  // two newlines between different authors, retaining internal blank lines.
  for (const [index, part] of parts.entries()) {
    const next = parts[index + 1];
    part.content = content.slice(index === 0 ? 0 : part.offset, next ? next.offset - 2 : undefined);
  }
  return parts;
}
