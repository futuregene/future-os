import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";

// Opt in with ?council=1, then click the Council rail entry. A paired host
// has its own independent fixture; ?peers=held exercises the control gate.
const hosts = new Map<string, CouncilSnapshot>();

export function exampleCouncil(host: string, en: boolean): CouncilSnapshot {
  const say = (zh: string, english: string) => en ? english : zh;
  const now = Date.UTC(2026, 11, 25, 7, 30);
  const title = say("山行编辑部", "Summit editorial");
  const shop = say("商家端", "Merchant app");
  return {
    scopeId: `shot-${host}`,
    enabled: true,
    signedIn: true,
    agentAvailable: true,
    projects: [
      { id: "issue", name: title, revision: 2, sessionIds: ["cover"], goal: say("春季刊交付", "Deliver the spring issue"), description: "", brief: say("沿用已确认的内页版式。", "Keep the approved page layout."), participation: "explore", paused: false },
      { id: "store", name: shop, revision: 1, sessionIds: ["search"], goal: say("改善订单搜索，不改变匹配结果", "Improve search without changing matches"), description: "", brief: "", participation: "decisions", paused: false },
    ],
    sessions: [
      {
        id: "cover",
        title,
        status: "waiting",
        updatedAtMs: now,
        cwd: "studio",
        question: {
          id: "cover-v2",
          title: say("《山行》春刊，选哪版封面？", "Which cover for the spring issue?"),
          context: say("内页已定稿，封面想和你一起选。", "The inside pages are ready. Let’s choose the cover together."),
          mode: "single",
          options: [
            { id: "mist", label: say("青岚", "Mountain mist"), note: say("晨雾与远山，更安静。", "A quiet horizon in the morning mist.") },
            { id: "dusk", label: say("暮色", "Dusk"), note: say("暖阳照山，颜色更浓。", "Warm sun and richer colors.") },
          ],
        },
      },
      {
        id: "search",
        title: shop,
        status: "waiting",
        updatedAtMs: now,
        cwd: "shop",
        question: {
          id: "search-v5",
          title: say("旧机型要保留离线搜索吗？", "Keep offline search on older phones?"),
          context: say("离线版内存超出上限。可以先保留旧版，继续优化。", "Offline search exceeds the memory budget. We can keep optimizing the old version."),
          mode: "single",
          options: [
            { id: "keep", label: say("保留旧版", "Keep old version"), note: say("继续优化，目前峰值 224 MiB。", "Continue optimizing. Current peak: 224 MiB.") },
            { id: "online", label: say("仅在线版", "Online only"), note: say("峰值 198 MiB，离线无法搜索。", "Peak: 198 MiB. Search unavailable offline.") },
          ],
        },
      },
    ],
    entries: [
      { id: "report", kind: "work", revision: 2, status: "delivered", buildId: "PDF r3", projectId: "store", sessionId: "search", runId: "report-run", updatedAtMs: now, title: say("季度经营简报", "Quarterly business report"), text: say("回访率提高了 6 个百分点。", "Return visits rose six percentage points."), evidence: say("抽查 12 张月报，数据一致。", "Checked against twelve monthly reports.") },
      { id: "lake", kind: "result", revision: 1, status: "verified", buildId: "Web r4", projectId: "issue", sessionId: "cover", updatedAtMs: now, title: say("湖畔路线 · 春日特辑", "Lakeside walk · Spring edition"), text: say("从北岸沿湖步行至松林。", "Walk from the north shore to the pine grove."), evidence: say("步行 4.6 公里，约 80 分钟。", "4.6 km on foot, about 80 minutes.") },
      ...Array.from({ length: 12 }, (_, index) => ({ id: `note-${index}`, kind: "idea" as const, revision: 1, status: "saved" as const, updatedAtMs: now - index * 3600000, title: `${say("春刊编辑笔记", "Editorial notes")} ${index + 1}`, projectId: "issue", text: say("保留原版作为排版对照。", "Keep the original for comparison.") })),
    ],
    receipts: [{ requestId: "receipt-1", status: "accepted", entryId: "report", sessionId: "search", runId: "report-run" }],
    duties: [say("搜索性能", "Search performance"), say("数据备份", "Backups"), say("行业动态", "Industry updates")].map((name, index) => ({
      id: `duty-${index}`,
      revision: 2,
      title: name,
      sourceId: "search",
      target: `build-${index}`,
      projectId: "store",
      check: say("核对最近一次验收报告。", "Check the latest verification report."),
      freshnessMs: 3600000,
      expiresAtMs: now + 86400000 * 60,
      state: "active",
      coverage: index ? "fresh" : "missing",
      health: index ? "healthy" : "unknown",
      lastCheckMs: now - (index ? 10000 : 7200000),
    })),
    incidents: [],
    memories: [{ id: "decision-1", revision: 1, projectId: "issue", kind: "decision", source: say("编辑会议", "Editorial meeting"), text: say("保留内页留白。", "Keep white space on inside pages."), access: "shareable", state: "active", required: true }],
    policy: { revision: 1, mode: "fixed", coordinatorModel: "", profiles: [], learning: "observe", frozen: false },
    trials: [],
    models: ["studio/editor"],
  };
}

export function councilShot(input: CouncilRequest, host = "local"): CouncilSnapshot {
  const params = new URLSearchParams(window.location.search);
  const state = hosts.get(host) ?? exampleCouncil(host, params.get("lang") === "en");
  if (!hosts.has(host))
    state.enabled = params.has("council");
  hosts.set(host, state);
  if (input.op === "enable")
    state.enabled = input.enabled;
  if (input.op === "answer") {
    const session = state.sessions.find(item => item.id === input.sessionId);
    if (session?.question?.id === input.questionId) {
      session.status = "running";
      delete session.question;
    }
  }
  if (input.op === "participation") {
    const project = state.projects.find(item => item.id === input.id);
    if (project)
      project.participation = input.participation;
  }
  if (input.op === "controlDuty") {
    const duty = state.duties.find(item => item.id === input.id);
    if (duty)
      duty.state = input.action === "pause" ? "paused" : input.action === "end" ? "ended" : "active";
  }
  const result = structuredClone(state);
  if (input.op === "status" || !state.enabled)
    Object.assign(result, { projects: [], sessions: [], entries: [], receipts: [], duties: [], memories: [], models: [] });
  if ("requestId" in input)
    result.receipt = { requestId: input.requestId, status: input.op === "answer" ? "accepted" : "saved" };
  return result;
}
