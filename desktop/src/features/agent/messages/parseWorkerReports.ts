export interface Report { agent: string | null; todo: string; evidence: string; checked?: boolean }

// supervision::flush emits one line per note. The scheduler joins queued batches
// with a blank line. Only classify intact envelopes, never arbitrary pasted JSON.
const header = /^\[future-goal\] goal (\S+): (\d+) event\(s\)\. Reconcile current status before acting; events may be stale\. Read `future goal supervisor events --goal \1` for full evidence\.$/;

export function parseWorkerReports(content: string) {
  if (!content.startsWith("[future-goal] goal "))
    return null;
  const reports: Array<Report | string> = [];
  for (const batch of content.split("\n\n")) {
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
  }
  return reports.length ? reports : null;
}
