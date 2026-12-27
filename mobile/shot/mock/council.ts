import sha256 from "sha256-universal";
import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";

/** Opt-in screenshot data only. The production bundle never imports shot/. */
export function councilScene(zh: boolean): CouncilSnapshot {
  const now = Date.UTC(2026, 11, 25, 6, 10);
  return {
    signedIn: true, enabled: true, scopeId: "shot", agentAvailable: true,
    projects: [{ id: "atlas", name: zh ? "山行编辑部" : "Trail journal", revision: 1, sessionIds: ["cover", "press"], participation: "explore", paused: false,
      workstreamRevision: 4, workstreams: [
        { id: "design", name: zh ? "封面" : "Cover", sessionIds: ["cover"] },
        { id: "print", name: zh ? "印刷" : "Print", sessionIds: ["cover", "press"] },
      ], manualWorkstreams: ["press"],
      goal: zh ? "定下春刊的封面和印刷规范" : "Choose the spring cover and print specification", description: "", brief: zh ? "先看样刊，不直接付印。" : "Review a proof before printing." }],
    sessions: [
      { id: "cover", title: zh ? "春刊封面" : "Cover design", status: "waiting", cwd: "Editorial", updatedAtMs: now,
        question: { id: "cover-1", mode: "single", phase: "plan",
          background: zh ? "青岚的制版费低，暮色的单本印费低。首印数量还没确定，可以先换几个印量算算。" : "Pine mist costs less to set up. Dusk costs less per copy. Try a few quantities before deciding on the first print run.",
          brief: { kind: "estimate-v1", quantity: zh ? "印量" : "Copies", unit: zh ? "元" : "CNY",
            source: zh ? "样刊报价 · 含制版和印刷，不含运费" : "Printer quote · setup and printing, before shipping",
            levels: [100, 300, 600], series: [
              { id: "pine", fixed: 120, each: 5, totals: [620, 1620, 3120] },
              { id: "dusk", fixed: 600, each: 3, totals: [900, 1500, 2400] },
            ] }, title: zh ? "《山行》春刊，选哪版封面？" : "Which cover fits the spring issue?", context: zh ? "内页已定稿，想和你一起选。先做样刊，不直接印刷。" : "The pages are ready. We’ll proof the cover before printing.", options: [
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
export function councilShotRequest(zh: boolean, search = globalThis.window?.location?.search) {
  const scene = councilScene(zh);
  const params = new URLSearchParams(search);
  const ready = params.get("councilDiscovery") === "1";
  if (params.get("review") === "1") {
    const model = "future/gpt-6.3-astra";
    const session = scene.sessions[0]!;
    const project = scene.projects[0]!;
    project.participation = "delegate";
    session.question = { id: "length", mode: "single", phase: "review", title: zh ? "报告要写多详细？" : "How long should the report be?",
      context: zh ? "只调整详略程度。" : "Only the level of detail changes.",
      options: [{ id: "short", label: zh ? "简短" : "Short" }, { id: "detailed", label: zh ? "详细" : "Detailed" }] };
    scene.models = [model];
    scene.reviewPolicy = { revision: 2, mode: "auto", projectId: project.id, model, dailyLimit: 5, learn: true, today: 2, examples: 4 };
    scene.briefReviews = [
      { id: "report-length", projectId: project.id, sessionId: session.id, questionId: session.question.id, title: session.question.title,
        model, status: "queued", selectedId: "short", label: session.question.options[0]!.label, updatedAtMs: session.updatedAtMs,
        reason: zh ? "你之前多次选了简短版，方便快速核对。" : "You’ve often preferred a short report for a quick check." },
      { id: "report-layout", projectId: project.id, sessionId: "press", questionId: "layout", title: zh ? "报告用哪种排版？" : "How should the report be formatted?",
        model, status: "sent", selectedId: "bullets", label: zh ? "项目符号列表" : "Bullets", updatedAtMs: session.updatedAtMs - 180000,
        reason: zh ? "逐条列出，方便对照校样。" : "A list makes it easy to check the proof item by item." },
    ];
  }
  if (params.get("decider") === "1") {
    scene.decider = { enabled: params.get("enabled") === "1", revision: 1 };
    scene.autoOrganize = false;
  }
  if (ready || scene.decider) {
    scene.discovery = { state: ready ? "ready" : "skipped", generation: "sample", total: 1, processed: 1, messages: 2,
      failed: 0, partial: 0, excluded: 0, count: ready ? 1 : 0, page: 0, pages: 1, stale: 0, groups: [] };
  }
  scene.improvements = [{ id: "proof-review", revision: 3, projectId: "atlas", phase: "review", kind: "verification", sampleCount: 8, problemCount: 3, state: "suggested" }];
  scene.policy.learning = "propose";
  const proof = scene.entries[0]!;
  const versions = [
    { id: "a".repeat(64), title: zh ? "第三版 · 春刊扉页" : "R3 · Frontispiece", content: zh ? "山行 · 春\n\n雾散后，山路才露出第一道弯。" : "Spring on the trail\n\nAs the mist lifts, the first bend appears." },
    { id: "b".repeat(64), title: zh ? "第二版 · 春刊扉页" : "R2 · Frontispiece", content: zh ? "山行 · 春\n\n清晨的山路，薄雾未散。" : "Spring on the trail\n\nMorning mist lingers over the path." },
  ].map(v => {
    const hash = sha256(); hash.update(new TextEncoder().encode(v.content));
    return { ...v, digest: hash.digest("hex") };
  });
  proof.artifacts = versions.map(({ id, title }) => ({ id, title }));
  proof.artifactId = versions[0]!.id; proof.artifactDigest = versions[0]!.digest;
  return async (_desktopId: string, request: CouncilRequest): Promise<CouncilSnapshot> => {
    if (request.op === "status") return { ...scene, projects: [], sessions: [], entries: [], duties: [], reviewPolicy: undefined, briefReviews: undefined };
    if (request.scopeId !== scene.scopeId) throw new Error("COUNCIL_SCOPE");
    if (request.op === "snapshot") return scene;
    if (request.op === "discoverProjects" && scene.discovery && (request.action === "poll" || (scene.decider && request.action === "restart"))) {
      const project = scene.projects[0]!;
      const discovery = request.action === "restart" ? { ...scene.discovery, generation: "rescan", targetId: request.projectId, state: "ready" as const, count: 1 } : scene.discovery;
      return { ...scene, discovery: { ...discovery, groups: [{ name: project.name, projectId: project.id,
        projectRevision: project.revision, generation: discovery.generation, workstreams: [zh ? "印刷" : "Print"],
        sessions: [{ id: "paper", cwd: "Editorial", status: "idle", title: zh ? "春刊纸张选择" : "Spring paper stock",
          submitStamp: "sample-paper", updatedAtMs: scene.sessions[0]!.updatedAtMs }] }] } };
    }
    if (request.op === "preview" && request.id === proof.id && request.revision === proof.revision) {
      const item = versions.find(v => v.id === request.artifactId);
      if (item) return { ...scene, preview: { ...item, workId: proof.id, revision: proof.revision, runId: proof.runId!, mime: "text/plain" } };
    }
    if (request.op === "suggest") return { ...scene, suggestion: { reason: "name", decider: scene.decider?.enabled, projectId: "atlas", alternatives: [] } };
    throw new Error("COUNCIL_READ_ONLY");
  };
}
