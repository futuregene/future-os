import type { CouncilChatMessage, CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";

/** In-memory edition local to one screenshot host. IDs intentionally repeat across machines. */
export function demoChat(scene: CouncilSnapshot, zh: boolean, summer = false) {
  const project = scene.projects[0]!; const proof = scene.entries[0]!; const cover = scene.sessions[0]!;
  const question = cover.question!;
  const projectId = project.id;
  const t = (cn: string, en: string) => zh ? cn : en;
  const now = proof.updatedAtMs;
  const all: CouncilChatMessage[] = [
    { id: "early", role: "user", revision: 1, projectId, atMs: now - 86400000,
      text: t("整理一份给编辑的检查单，先不要付印。", "Prepare an editor’s checklist. Don’t print yet.") },
    { id: "plan", role: "assistant", revision: 1, projectId, atMs: now - 86380000, replyTo: "early",
      text: t("可以先检查图注、页码和出血线。", "Start with captions, pagination and bleed."),
      cards: [{ kind: "delegate", id: "early", title: t("整理检查单", "Prepare checklist") }, { kind: "project", id: project.id, revision: project.revision, title: project.name }] },
    { id: "m1", role: "user", revision: 1, projectId, atMs: now - 600000, text: summer
      ? t("夏刊的照片处理得怎么样了？", "How are the summer photos coming along?")
      : t("《山行》春刊的校样好了吗？", "Are the spring proofs ready?") },
    { id: "m2", role: "assistant", revision: 1, projectId, atMs: now - 580000, replyTo: "m1", text: summer
      ? t("六张样图都已裁好，原片没有改动。", "Six photos cropped. The originals are untouched.")
      : t("第三版已出，版心和出血线都按印厂要求调整好了。", "The third proof is ready. Margins and bleed now match the printer’s specs."),
      cards: [{ kind: "result", id: proof.id, title: proof.title, projectId, sessionId: proof.sessionId, runId: proof.runId, revision: proof.revision, buildId: proof.buildId, artifactId: proof.artifactId }] },
    { id: "m3", role: "user", revision: 1, projectId, atMs: now - 90000, text: summer
      ? t("哪张更适合做头图？", "Which photo should lead?") : t("先印 300 本，哪版封面更划算？", "For 300 copies, which cover costs less?") },
    { id: "m4", role: "assistant", revision: 1, projectId, atMs: now, replyTo: "m3", text: summer
      ? t("我选湖边栈道，右侧的留白正好放标题。", "I’d go with the lakeside path. There’s room for a headline on the right.")
      : t("暮色更划算，印 300 本要 1,500 元，比青岚省 120 元。", "Dusk costs ¥1,500 for 300 copies. That’s ¥120 less than Pine mist."),
      cards: [{ kind: "brief", id: question.id, sessionId: cover.id, projectId, runId: cover.runId, title: question.title }] },
  ];
  scene.models = ["future/gpt-6.3-astra", "future/gpt-6.2"];
  scene.chat = { automatic: true, messages: all.slice(2), more: true, before: 2, model: scene.models[0]!, revision: 1 };
  return (board: CouncilSnapshot, req: CouncilRequest): CouncilSnapshot | undefined => {
    const chat = board.chat!;
    if (req.op === "chatHistory") {
      const matches = all.filter(m => {
        const d = new Date(m.atMs);
        const day = [d.getFullYear(), String(d.getMonth() + 1).padStart(2, "0"), String(d.getDate()).padStart(2, "0")].join("-");
        return (!req.query || m.text.toLowerCase().includes(req.query.toLowerCase())) && (!req.projectId || req.projectId === m.projectId) && (!req.day || day === req.day);
      });
      const end = req.around ? matches.length : req.before ?? matches.length;
      const before = req.around ? 0 : Math.max(0, end - 4);
      return { ...board, chat: { ...chat, messages: matches.slice(before, end), more: before > 0, before } };
    }
    if (req.op !== "chat" && req.op !== "setChatModel" && req.op !== "submit") return;
    if (req.op !== "setChatModel") {
      const id = `demo-${all.length}`;
      all.push({ id, role: "user", text: req.text, revision: 1, atMs: Date.now(), projectId: req.projectId, quotes: req.op === "chat" ? req.quotes : req.chatQuotes });
      if (req.op === "chat") all.push({ id: `reply-${id}`, role: "assistant", replyTo: id, atMs: Date.now() + 1, revision: 1,
        text: t("可以先列出要核对的细节，再决定下一步。", "Let’s list the details to check before we decide what’s next.") });
    }
    board.chat = { ...chat, model: req.op === "setChatModel" ? req.model : chat.model, revision: chat.revision + 1, messages: all.slice(2) };
    return { ...board, receipt: { requestId: req.requestId, status: req.op === "submit" ? "accepted" : "saved" } };
  };
}
