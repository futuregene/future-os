import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";

/** Opt-in screenshot data only. The production bundle never imports shot/. */
export function councilScene(zh: boolean): CouncilSnapshot {
  const now = Date.UTC(2026, 11, 25, 6, 10);
  return {
    signedIn: true, enabled: true, scopeId: "shot", agentAvailable: true,
    projects: [{ id: "atlas", name: zh ? "山行编辑部" : "Trail journal", revision: 1, sessionIds: ["cover", "press"], participation: "explore", paused: false,
      goal: zh ? "定下春刊的封面和印刷规范" : "Choose the spring cover and print specification", description: "", brief: zh ? "先看样刊，不直接付印。" : "Review a proof before printing." }],
    sessions: [
      { id: "cover", title: zh ? "春刊封面" : "Cover design", status: "waiting", cwd: "Editorial", updatedAtMs: now,
        question: { id: "cover-1", mode: "single", title: zh ? "《山行》春刊，选哪版封面？" : "Which cover fits the spring issue?", context: zh ? "内页已定稿，想和你一起选。先做样刊，不直接印刷。" : "The pages are ready. We’ll proof the cover before printing.", options: [
          { id: "pine", label: zh ? "青岚" : "Pine mist", note: zh ? "晨雾与远山，更安静。" : "Quiet hills in the morning mist." },
          { id: "dusk", label: zh ? "暮色" : "Dusk", note: zh ? "暖色夕阳，色彩更浓。" : "Warmer and more saturated." },
        ] } },
      { id: "press", title: zh ? "打样检查" : "Print proof", status: "running", cwd: "Editorial", updatedAtMs: now },
    ],
    entries: [{ id: "proof", kind: "work", status: "delivered", buildId: "r3", projectId: "atlas", sessionId: "press", runId: "proof-run", updatedAtMs: now, revision: 2,
      title: zh ? "春刊内页校样" : "Spring page proofs", text: zh ? "版心与出血线已调整。" : "Margins and bleed adjusted.", evidence: zh ? "已生成第三版校样，待核对。" : "Third proof ready to review." }],
    duties: [{ id: "watch", revision: 1, projectId: "atlas", title: zh ? "印刷前检查" : "Preflight check", sourceId: "press", check: zh ? "核对每版出血线" : "Check the bleed in each proof", target: "r3", freshnessMs: 86400000, expiresAtMs: now + 30 * 86400000, state: "active", health: "unknown", coverage: "missing" }],
    policy: { revision: 1, frozen: false, coordinatorModel: "", profiles: [], mode: "fixed", learning: "observe" },
    models: [], incidents: [], receipts: [], trials: [], memories: [],
  };
}
export function councilShotRequest(zh: boolean) {
  const scene = councilScene(zh);
  return async (_desktopId: string, request: CouncilRequest): Promise<CouncilSnapshot> => {
    if (request.op === "status") return { ...scene, projects: [], sessions: [], entries: [], duties: [] };
    if (request.op === "snapshot") return scene;
    throw new Error("COUNCIL_READ_ONLY");
  };
}
