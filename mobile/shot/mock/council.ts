import sha256 from "sha256-universal";
import { demoChat } from "./councilChat";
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
      title: zh ? "春刊内页校样" : "Spring page proofs", text: zh ? "版心与出血线已调整。" : "Margins and bleed adjusted.", evidence: zh ? "已导出第三版校样，版心和出血线已按印厂要求调整。" : "Third proof exported with the printer’s margins and bleed." }],
    duties: [{ id: "watch", revision: 1, projectId: "atlas", title: zh ? "印刷前检查" : "Preflight check", sourceId: "press", check: zh ? "核对每版出血线" : "Check the bleed in each proof", target: "r3", freshnessMs: 86400000, expiresAtMs: now + 30 * 86400000, state: "active", health: "unknown", coverage: "missing" }],
    policy: { revision: 1, frozen: false, coordinatorModel: "", profiles: [], mode: "fixed", learning: "observe" },
    models: [], incidents: [], receipts: [], trials: [], memories: [],
  };
}

/** Two independent editions. Deliberately reuse even the brief and receipt IDs:
 * the phone must never de-duplicate them or answer on the other computer. */
export function councilFleetHost(zh: boolean, desktopId: string, edition: "spring" | "summer") {
  let scene = councilScene(zh);
  scene.scopeId = `shot-${desktopId}`;
  const project = scene.projects[0]!;
  const cover = scene.sessions[0]!;
  const press = scene.sessions[1]!;
  const proof = scene.entries[0]!;
  const duty = scene.duties[0]!;
  const updated = Date.now() - (edition === "summer" ? 4 : 2) * 60_000;
  press.updatedAtMs = updated;
  proof.updatedAtMs = updated - 60_000;
  cover.updatedAtMs = updated - 8 * 60_000;
  duty.expiresAtMs = updated + 30 * 86_400_000;
  if (edition === "summer") {
    project.participation = "decisions";
    project.goal = zh ? "完成夏刊摄影特辑的选片和配色" : "Select photos and colors for the summer issue";
    project.brief = zh ? "保留原片，先做低分辨率预览。" : "Keep the originals and preview at low resolution.";
    project.workstreams![1]!.name = zh ? "调色" : "Color";
    cover.title = zh ? "夏刊选片" : "Summer photo selection";
    cover.question = {
      id: "cover-1", mode: "single", phase: "plan", title: zh ? "夏刊头图用哪张照片？" : "Which photo should lead the summer issue?",
      context: zh ? "两张都已获授权，横版裁切后仍能看清步道。" : "Both photos are licensed and keep the trail visible in a wide crop.",
      options: [
        { id: "lake", label: zh ? "湖边栈道" : "Lakeside path", note: zh ? "右侧可以留给标题。" : "Room for a headline on the right." },
        { id: "forest", label: zh ? "林中小径" : "Forest walk", note: zh ? "光影更鲜明。" : "Stronger light and shadow." },
      ],
    };
    press.title = zh ? "校准照片色彩" : "Calibrate photo colors";
    proof.title = zh ? "夏刊跨页预览" : "Summer spread preview";
    proof.text = zh ? "已按跨页尺寸裁切六张样图。" : "Cropped six sample photos to fit the spread.";
    proof.evidence = zh ? "六张预览均已导出，原片未改动。" : "Six previews exported. Originals unchanged.";
    duty.title = zh ? "图片授权检查" : "Photo licensing check";
    duty.check = zh ? "核对新增照片的署名与使用范围" : "Check credits and usage rights for each new photo";
    duty.health = "healthy";
    duty.coverage = "fresh";
    duty.lastCheckMs = proof.updatedAtMs;
  }
  cover.runId = "cover-run";
  cover.briefKey = "cover-brief";
  scene.briefKeys = [cover.briefKey];
  scene.receipts = [{ requestId: "proof-request", status: "accepted", sessionId: press.id, entryId: proof.id, runId: proof.runId }];
  const chat = new URLSearchParams(globalThis.window?.location?.search).get("chatDemo") === "1" ? demoChat(scene, zh, edition === "summer") : undefined;
  const request = async (target: string, input: CouncilRequest): Promise<CouncilSnapshot> => {
    if (target !== desktopId) throw new Error("COUNCIL_SCOPE");
    if (input.op === "status") return { ...scene, chat: undefined, projects: [], sessions: [], entries: [], duties: [], receipts: [] };
    if (input.scopeId !== scene.scopeId) throw new Error("COUNCIL_SCOPE");
    if (input.op === "snapshot") return scene;
    const result = chat?.(scene, input);
    if (result) return result;
    if (input.op !== "answer") throw new Error("COUNCIL_READ_ONLY");
    const session = scene.sessions.find(item => item.id === input.sessionId);
    if (!session?.question || session.question.id !== input.questionId) throw new Error("COUNCIL_STALE");
    const receipt = { requestId: input.requestId, status: "accepted" as const, sessionId: session.id, runId: "layout-run" };
    scene = { ...scene, briefKeys: [], receipts: [receipt, ...scene.receipts], sessions: scene.sessions.map(item => item !== session ? item : {
      ...item, status: "running", question: undefined, briefKey: undefined, runId: receipt.runId,
    }) };
    return { ...scene, receipt };
  };
  return { request, edition, history: scene, get sessions() { return scene.sessions; } };
}

// &next=1 runs after the review/execute demo so the portrait links to the
// actual work shown in that scene. Do not add capabilities to legacy hosts.
function nextExample(scene: CouncilSnapshot) {
  const model = "future/gpt-6.3-astra";
  if (!scene.models.includes(model)) scene.models.push(model);
  scene.reviewPolicy ??= { revision: 1, mode: "off", model, projectId: "", dailyLimit: 5, today: 0, examples: 0, learn: false };
  scene.reviewPolicy = { ...scene.reviewPolicy, supportsGlobal: true, global: true, projectId: "", shadow: { agreed: 7, compared: 9 } };
  scene.autoOrganize = true;
  scene.organizeLocalOnly = true;
  scene.runHealth = true;
  scene.modelStats = [
    { model, phase: "implement", attempts: 12, failed: 1, rework: 2, verified: 8, knownCosts: 10, totalCostMicros: 1840000 },
    { model, phase: "review", attempts: 4, failed: 0, rework: 1, verified: 2, knownCosts: 0, totalCostMicros: 0 },
  ];
  scene.briefKeys = [];
  for (const [i, session] of scene.sessions.entries()) {
    if (session.status !== "waiting" || !session.question) continue;
    session.runId ??= `demo-run-${i}`;
    session.briefKey = `demo-mobile-${i}`;
    scene.briefKeys.push(session.briefKey);
  }
  for (const project of scene.projects) {
    const work = scene.entries.filter(entry => entry.projectId === project.id && entry.kind === "work");
    project.portrait = {
      focus: (project.workstreams ?? []).slice().sort((a, b) => b.sessionIds.length - a.sessionIds.length).map(stream => stream.name),
      recent: work.slice(0, 3).map(({ id, title }) => ({ id, title })),
      workCount: work.length,
      delivered: work.filter(entry => entry.status === "verified" || entry.status === "delivered").length,
    };
  }
  scene.historyPage = 0;
  scene.moreHistory = true;
}

export function councilShotRequest(zh: boolean, search = globalThis.window?.location?.search) {
  const scene = councilScene(zh);
  const params = new URLSearchParams(search);
  const discoveryScene = params.get("councilDiscovery");
  const flash = params.get("flashScan");
  const ready = discoveryScene === "1" || flash === "ready";
  const automation = params.get("automation");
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
    if (params.get("execute") === "1") {
      scene.reviewPolicy.mode = "execute";
      session.title = zh ? "校样检查工具" : "Proof checker";
      session.runId = "proof-checker-run";
      session.question = { id: "order", mode: "single", phase: "implement", title: zh ? "先写测试还是先写实现代码？" : "Which should I write first?",
        context: zh ? "只调整顺序，测试和实现代码都要写。" : "Only the order changes. Both tests and implementation are required.",
        options: [{ id: "tests-first", label: zh ? "先写测试" : "Tests first" }, { id: "implementation-first", label: zh ? "先写实现代码" : "Implementation first" }] };
      scene.entries.push({ id: "checker", revision: 1, kind: "work", status: "accepted", projectId: project.id, sessionId: session.id, runId: session.runId,
        title: session.title, updatedAtMs: session.updatedAtMs, text: zh ? "给本地校样工具加上页码检查。" : "Add a page number check to the local proofing tool.",
        accept: zh ? "能检出缺页和重号，相关测试全部通过。" : "Detect missing and duplicate pages. All related tests must pass." });
      scene.briefReviews = [
        { id: "checker-order", execute: true, projectId: project.id, sessionId: session.id, questionId: session.question.id, title: session.question.title,
          model, status: "queued", selectedId: "tests-first", label: session.question.options[0]!.label, updatedAtMs: session.updatedAtMs,
          reason: zh ? "先用缺页和重号的样例写测试，再核对实现。" : "Start with tests for missing and duplicate pages to check the implementation." },
        { ...scene.briefReviews[1]!, execute: true },
      ];
    }
  }
  if (flash === "1" || flash === "ready" || flash === "running") {
    scene.defaultDiscovery = true;
    scene.addSuggestedProjects = true;
    scene.canDismissSuggestions = true;
  }
  if (flash === "ready") {
    scene.projects.push({ id: "maps", name: zh ? "徒步地图" : "Trail maps", detachable: true, sessionIds: ["route", "signs"],
      revision: 2, participation: "explore", paused: false, goal: "", description: "", brief: "" });
    scene.sessions.push(...["route", "signs"].map((id, i) => ({ id, status: "idle" as const, cwd: "Maps", updatedAtMs: scene.sessions[0]!.updatedAtMs - 3600000,
      title: i ? (zh ? "核对路标" : "Check signs") : (zh ? "标注徒步路线" : "Map the trail") })));
  }
  if (params.get("decider") === "1" || scene.defaultDiscovery) {
    scene.decider = { enabled: scene.defaultDiscovery || params.get("enabled") === "1", revision: 1 };
    scene.autoOrganize = false;
  }
  if (ready || scene.decider) {
    const first = flash === "1";
    scene.discovery = { state: first ? "new" : flash === "running" ? "running" : ready ? "ready" : "skipped", generation: first ? "" : "sample",
      total: first ? 0 : 1, processed: first ? 0 : 1, messages: first ? 0 : 2, ...(flash === "ready" && { method: "defaultModel" }),
      failed: 0, partial: 0, excluded: 0, count: ready ? 1 : 0, page: 0, pages: first ? 0 : 1, stale: 0, groups: [],
      ...(flash === "running" && { total: 458, processed: 120, pages: 0 }),
      ...(flash === "ready" && { count: 7, pages: 2, total: 117, processed: 117, minNewSessions: 3 }) };
  }
  if (params.get("controls") === "1") {
    const now = scene.sessions[1]!.updatedAtMs;
    const model = "future/gpt-6.3-astra";
    scene.workControl = true;
    scene.projects[0]!.participation = "delegate";
    scene.sessions[1]!.runId = "check-pages";
    scene.models = [model];
    scene.reviewPolicy = { revision: 3, mode: "execute", projectId: "atlas", supportsGlobal: true, model, dailyLimit: 5, learn: false, today: 1, examples: 0, semantic: false,
      shadow: { compared: 6, agreed: 5 }, insights: [{ projectId: "atlas", category: "layout", compared: 6, agreed: 5, repeated: 4, ask: false }] };
    scene.entries.push({ id: "check", sourceId: "report", kind: "work", status: "accepted", revision: 1, projectId: "atlas", sessionId: "press", runId: "check-pages", updatedAtMs: now,
      title: zh ? "春刊印前检查" : "Spring issue preflight", text: zh ? "核对春刊校样，整理一份给编辑的检查单。" : "Check the spring proof and prepare an editor’s checklist.",
      accept: zh ? "逐页列出缺图和错页，不要直接付印。" : "List missing images and page errors by page. Don’t print.",
      control: { version: 1, mode: "delegate", paused: false, phase: "implement", readOnly: false, active: true, events: [
        { kind: "submitted", atMs: now - 90_000 }, { kind: "accepted", atMs: now - 88_000 },
      ] } });
    scene.briefReviews = [{ id: "check-layout", projectId: "atlas", sessionId: "press", questionId: "layout", workId: "report", nextWorkId: "check", category: "layout", status: "sent", execute: true,
      model, title: zh ? "检查单用哪种排版？" : "Which layout for the checklist?", selectedId: "list", label: zh ? "分点列出" : "Bullet list", updatedAtMs: now - 90_000,
      reason: zh ? "编辑可按页逐项勾选，不容易漏掉缺图。" : "Editors can check off each page without missing an image.",
      basis: zh ? "对照原任务和验收要求，比较标准选项。" : "Standard options checked against the task and acceptance criteria." }];
  }
  const next = params.get("next") === "1";
  if (next) nextExample(scene);
  scene.improvements = [{ id: "proof-review", revision: 3, projectId: "atlas", phase: "review", kind: "verification", sampleCount: 8, problemCount: 3, state: "suggested" }];
  scene.policy.learning = "propose";
  if (automation === "on") {
    const model = "future/gpt-6.3-astra";
    scene.autoIntent = true;
    scene.autoOrganize = true;
    scene.organizeLocalOnly = false;
    scene.decider = { enabled: true, revision: 1 };
    scene.models = [model];
    scene.reviewPolicy = { revision: 1, mode: "execute", supportsGlobal: true, global: true, projectId: "", model, dailyLimit: 5, today: 1, examples: 0, learn: false };
    scene.policy.learning = "observe";
  }
  if (discoveryScene === "empty" || discoveryScene === "failed") {
    scene.discovery = { state: "ready", generation: "sample", total: 8, processed: 8, messages: 36, eligible: 2,
      failed: discoveryScene === "failed" ? 1 : 0, partial: 3, excluded: 1, count: 0, page: 0, pages: 0, stale: 0, groups: [], minNewSessions: 3 };
  }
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
  const chat = params.get("chatDemo") === "1" ? demoChat(scene, zh) : undefined;
  return async (_desktopId: string, request: CouncilRequest): Promise<CouncilSnapshot> => {
    if (request.op === "status") return { ...scene, chat: undefined, projects: [], sessions: [], entries: [], duties: [], reviewPolicy: undefined, briefReviews: undefined,
      ...(automation === "first" && { enabled: false, automationDefaults: true }),
      ...(next && { modelStats: undefined, historyPage: undefined, moreHistory: undefined, models: [], improvements: [] }) };
    if (request.scopeId !== scene.scopeId) throw new Error("COUNCIL_SCOPE");
    const result = chat?.(scene, request);
    if (result) return result;
    if (request.op === "snapshot" && next && request.historyPage) {
      return { ...scene, historyPage: request.historyPage, moreHistory: false, entries: [{
        id: "stock", projectId: "atlas", revision: 1, kind: "idea", status: "saved", updatedAtMs: proof.updatedAtMs - 86400000,
        title: zh ? "春刊纸张选择" : "Spring paper stock", text: zh ? "先比较两种纸张的打样效果。" : "Compare proofs on two paper stocks first.",
      }] };
    }
    if (request.op === "snapshot") return scene;
    if (request.op === "discoverProjects" && scene.discovery && (request.action === "poll" || (scene.decider && request.action === "restart") || scene.defaultDiscovery)) {
      if (request.action === "skip") return { ...scene, discovery: { ...scene.discovery, state: "skipped", count: 0, method: undefined } };
      if (request.action === "poll" && (flash === "running" || (!scene.discovery.count && !scene.defaultDiscovery))) return scene;
      const project = scene.projects[0]!;
      const paid = scene.defaultDiscovery && !request.projectId && request.discoveryRevision === scene.decider?.revision;
      const discovery = request.action === "poll" ? scene.discovery : { ...scene.discovery, generation: "rescan", targetId: request.projectId,
        state: "ready" as const, count: 1, pages: 1, total: 1, processed: 1, messages: 2, method: paid ? "defaultModel" as const : undefined };
      if (scene.defaultDiscovery && !request.projectId) {
        const generation = request.action === "poll" ? request.generation : discovery.generation;
        const batch = (name: string, length: number, offset = 0) => ({ name, generation,
          workstreams: name === "FutureOS" ? (zh ? ["移动端体验", "远程连接"] : ["Mobile experience", "Remote connections"]) : undefined,
          sessions: Array.from({ length }, (_, i) => {
            const id = `${name}-${offset + i + 1}`;
            const examples = zh ? ["优化手机端会话列表", "修复断线重连", "调整输入框高度", "配对后同步会话"]
              : ["Improve the mobile chat list", "Reconnect after a dropout", "Resize the composer", "Sync chats after pairing"];
            const title = name === "FutureOS" && examples[offset + i] || `${name} · ${zh ? "工作记录" : "Work notes"} ${offset + i + 1}`;
            return { id, cwd: name, status: "idle" as const, title,
              submitStamp: `sample-${id}`, updatedAtMs: scene.sessions[0]!.updatedAtMs };
          }) });
        const page = request.page ?? 0;
        const groups = page === 0 ? [batch("FutureOS", 32), batch(zh ? "城市漫步" : "City walks", 9), batch("FutureOS", 32, 32), batch(zh ? "读书笔记" : "Reading notes", 7)]
          : [batch("FutureOS", 29, 64), batch(zh ? "春季影展" : "Spring exhibition", 5), batch(zh ? "周末食谱" : "Weekend recipes", 3)];
        return { ...scene, discovery: { ...discovery, generation, state: "ready", total: 117, processed: 117, count: 7, pages: 2, page, minNewSessions: 3, groups } };
      }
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
