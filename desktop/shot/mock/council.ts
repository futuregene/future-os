import type { CouncilRequest, CouncilSnapshot } from "@future-os/remote-protocol";

// Opt in with ?council=1, then click the Council rail entry. A paired host
// has its own independent fixture; ?peers=held exercises the control gate.
const hosts = new Map<string, CouncilSnapshot>();

function reportVersions(en: boolean) {
  return [
    {
      id: "e49d63b2a8a78f048bafc4b4590029603a5a4165ee8bf98af15d62f24cd83479",
      title: "PDF r3",
      digest: en ? "eafafee7562e54e8e8f78758fbd8f5733cde14fe58893e681ce7c3ca95b62f5d" : "c25f7c92be9e53c8ca2befbd36f0346029d369d484da299b047fab622d5adc13",
      content: en ? "Quarterly report · Revision 3\n\nReturn visits rose from 32% to 38%, up six percentage points.\nScope: twelve monthly reports, deduplicated by customer." : "季度经营简报 · 第三版\n\n本季度回访率从 32% 升至 38%，提高了 6 个百分点。\n统计范围：12 份月报，已按客户去重。",
    },
    {
      id: "db77fd01af957221a4989b64b3770a83a3c56068405b9f0e9408feae57fd17e4",
      title: "PDF r2",
      digest: en ? "3f6280eb6d179a4f8c364fc63e136488a66beb6e29480025d9b51678d5d15107" : "1e3ab83b540274ab785702bcadbf49ac75ff8d016d1e66e55469fefce67d49fe",
      content: en ? "Quarterly report · Revision 2\n\nReturn visits reached 38%.\nScope: twelve monthly reports." : "季度经营简报 · 第二版\n\n本季度回访率达到 38%。\n统计范围：12 份月报。",
    },
  ];
}

export function exampleCouncil(host: string, en: boolean): CouncilSnapshot {
  const say = (zh: string, english: string) => en ? english : zh;
  const now = Date.UTC(2026, 11, 25, 7, 30);
  const title = say("山行编辑部", "Summit editorial");
  const shop = say("商家端", "Merchant app");
  const versions = reportVersions(en);
  return {
    scopeId: `shot-${host}`,
    enabled: true,
    signedIn: true,
    agentAvailable: true,
    projects: [
      {
        id: "issue",
        name: title,
        revision: 2,
        sessionIds: ["ridge", "cover"],
        goal: say("春季刊交付", "Deliver the spring issue"),
        description: "",
        brief: say("沿用已确认的内页版式。", "Keep the approved page layout."),
        participation: "explore",
        paused: false,
      },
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
          phase: "plan",
          background: say("印厂给了两份报价。印 100 本时青岚更省，印 600 本时暮色更省。选好后先打样，不直接付印。", "The printer sent two quotes. Mist costs less for 100 copies, Dusk for 600. We’ll order a proof first, not a print run."),
          brief: {
            kind: "estimate-v1",
            source: say("样刊报价 · 含制版和印刷，不含运费", "Printer quote · setup and printing, before shipping"),
            quantity: say("印量", "Copies"),
            unit: say("元", "CNY"),
            levels: [100, 300, 600],
            series: [
              { id: "mist", fixed: 120, each: 5, totals: [620, 1620, 3120] },
              { id: "dusk", fixed: 600, each: 3, totals: [900, 1500, 2400] },
            ],
          },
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
      {
        id: "ridge",
        title: say("山脊步道实地走访", "Ridge trail field notes"),
        status: "completed",
        updatedAtMs: now - 3600000,
        cwd: "studio",
        question: {
          id: "ridge-v1",
          mode: "single",
          title: say("从哪一侧上山？", "Which side should we climb?"),
          context: say("两条步道都通往主峰。", "Both trails reach the summit."),
          options: [
            { id: "east", label: say("东坡", "East slope"), note: say("坡度平缓。", "Gentler climb.") },
            { id: "west", label: say("西坡", "West slope"), note: say("视野开阔。", "Wider views.") },
          ],
        },
      },
    ],
    entries: [
      { id: "report", kind: "work", artifacts: versions.map(({ id, title }) => ({ id, title })), artifactId: versions[0]!.id, artifactDigest: versions[0]!.digest, revision: 2, status: "delivered", buildId: "PDF r3", projectId: "store", sessionId: "search", runId: "report-run", updatedAtMs: now, title: say("季度经营简报", "Quarterly business report"), text: say("回访率提高了 6 个百分点。", "Return visits rose six percentage points."), evidence: say("抽查 12 张月报，数据一致。", "Checked against twelve monthly reports.") },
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
    policy: { revision: 1, mode: "fixed", coordinatorModel: "", profiles: [], learning: "propose", frozen: false },
    improvements: [{ id: "proof", projectId: "issue", phase: "review", kind: "verification", sampleCount: 8, problemCount: 3, revision: 1, state: "suggested" }],
    trials: [],
    models: ["studio/editor"],
  };
}

// ?council=1&review=1: exact presentation templates, never a priced decision.
function reviewExample(state: CouncilSnapshot, en: boolean) {
  const session = state.sessions[0]!;
  state.projects[0]!.participation = "delegate";
  const model = "future/gpt-6.3-astra";
  state.models.push("future/gpt-6.3", model);
  state.reviewPolicy = { revision: 2, mode: "auto", projectId: "issue", model, dailyLimit: 5, learn: true, today: 2, examples: 4 };
  const title = en ? "How long should the report be?" : "报告要写多详细？";
  const label = en ? "Short" : "简短";
  session.question = {
    id: "length",
    mode: "single",
    kind: "decision",
    phase: "implement",
    title,
    context: en ? "Only the level of detail changes." : "只调整详略程度。",
    options: [{ id: "short", label }, { id: "detailed", label: en ? "Detailed" : "详细" }],
  };
  const common = { projectId: "issue", model, sessionId: session.id };
  state.briefReviews = [
    { ...common, id: "length-review", questionId: "length", title, status: "queued", selectedId: "short", label, reason: en ? "A short summary matches your recent choices for this project." : "你最近几次都为这个项目选了简短摘要。", updatedAtMs: session.updatedAtMs },
    { ...common, id: "layout-review", questionId: "layout", title: en ? "How should the report be formatted?" : "报告用哪种排版？", status: "sent", selectedId: "bullets", label: en ? "Bullets" : "项目符号列表", reason: en ? "Bullets make the key points easier to scan." : "分条列出，方便快速浏览要点。", updatedAtMs: session.updatedAtMs - 3600000 },
  ];
}

// Add &execute=1 for a separately delegated implementation choice and handoff.
function executeExample(state: CouncilSnapshot, en: boolean) {
  const session = state.sessions[1]!;
  const project = state.projects[1]!;
  project.participation = "delegate";
  const model = "future/gpt-6.3-astra";
  state.models.push("future/gpt-6.3", model);
  state.reviewPolicy = { revision: 3, mode: "execute", projectId: project.id, model, dailyLimit: 5, learn: true, today: 2, examples: 3 };
  const title = en ? "Which should I write first?" : "先写测试还是先写实现代码？";
  const label = en ? "Tests first" : "先写测试";
  session.question = {
    id: "order",
    mode: "single",
    kind: "decision",
    phase: "implement",
    title,
    context: en ? "Only the order changes. Both tests and implementation are required." : "只调整顺序，测试和实现代码都要写。",
    options: [{ id: "tests-first", label }, { id: "implementation-first", label: en ? "Implementation first" : "先写实现代码" }],
  };
  session.runId = "search-fix";
  const common = { projectId: project.id, sessionId: session.id };
  state.entries.unshift({
    ...common,
    id: "search-work",
    runId: session.runId,
    kind: "work",
    status: "accepted",
    revision: 1,
    title: session.title,
    text: en ? "Fix duplicate orders in local search results." : "修复本地搜索结果中订单重复显示的问题。",
    accept: en ? "Each order appears once. Existing search tests still pass." : "同一订单只显示一次，已有搜索测试全部通过。",
    updatedAtMs: session.updatedAtMs,
  });
  state.briefReviews = [
    { ...common, model, execute: true, id: "order-review", questionId: "order", title, status: "queued", selectedId: "tests-first", label, reason: en ? "A failing test can reproduce the duplicate before the fix." : "先用测试复现订单重复，修复后就能验证结果。", updatedAtMs: session.updatedAtMs },
    { ...common, model, execute: true, id: "format-review", questionId: "format", title: en ? "Which format should I use for the local draft?" : "本地草稿用哪种格式？", status: "sent", selectedId: "markdown", label: "Markdown", reason: en ? "Headings keep the test cases easy to scan." : "用标题分组，方便查看测试用例。", updatedAtMs: session.updatedAtMs - 3600000 },
  ];
}

// &next=1 adds the new host capabilities without changing legacy demos.
function nextExample(state: CouncilSnapshot, en: boolean) {
  const model = "future/gpt-6.3-astra";
  if (!state.models.includes(model))
    state.models.push(model);
  state.reviewPolicy ??= { revision: 1, mode: "off", model, projectId: "", dailyLimit: 5, today: 0, examples: 0, learn: false };
  state.reviewPolicy = { ...state.reviewPolicy, supportsGlobal: true, global: true, projectId: "", shadow: { agreed: 7, compared: 9 } };
  state.briefReviews ??= [];
  state.autoOrganize = true;
  state.organizeLocalOnly = true;
  state.runHealth = true;
  state.modelStats = [
    { model, phase: "implement", attempts: 12, failed: 1, rework: 2, verified: 8, knownCosts: 10, totalCostMicros: 1840000 },
    { model: "studio/editor", phase: "review", attempts: 4, failed: 0, rework: 1, verified: 2, knownCosts: 0, totalCostMicros: 0 },
  ];
  // The live portrait counts original work, not standalone results.
  const lake = state.entries.find(entry => entry.id === "lake")!;
  lake.kind = "work";
  lake.runId = "lake-proof";
  const topics = en ? ["Spring cover proofs", "Ridge trail map", "Lakeside photo credits"] : ["春刊封面打样", "山脊步道地图", "湖畔路线照片署名"];
  state.entries.filter(entry => entry.kind === "idea").slice(0, topics.length).forEach((entry, i) => {
    entry.title = topics[i]!;
  });
  for (const project of state.projects) {
    const entries = state.entries.filter(entry => entry.projectId === project.id && (entry.kind === "work" || entry.kind === "idea"));
    const work = entries.filter(entry => entry.kind === "work");
    project.portrait = {
      recent: entries.slice(0, 3).map(({ id, title }) => ({ id, title })),
      workCount: work.length,
      delivered: work.filter(entry => entry.status === "verified" || entry.status === "delivered").length,
    };
  }
}

// ?council=1&controls=1 keeps the existing ridge conversation available for Back.
function controlExample(state: CouncilSnapshot, en: boolean) {
  const session = state.sessions.find(item => item.id === "ridge")!;
  const now = state.sessions[0]!.updatedAtMs;
  const say = (zh: string, english: string) => en ? english : zh;
  const model = "future/gpt-6.3-astra";
  const common = { projectId: "issue", sessionId: session.id };
  const request = say("根据走访笔记，为第一次爬山的读者写一份东坡路线指南。", "Use the field notes to write an east slope guide for first-time hikers.");
  const accept = say("一页内讲清起点、路程和两处补水点。", "One page covering the trailhead, distance and both water stops.");
  session.status = "running";
  session.updatedAtMs = now;
  session.runId = "ridge-guide";
  delete session.question;
  state.workControl = true;
  const prior = { ...common, runId: "ridge-notes", revision: 1, updatedAtMs: now - 7200000 };
  state.entries.push(
    { ...prior, id: "notes", kind: "work", title: say("整理走访笔记", "Organize field notes"), text: say("整理东坡的补水点。", "List the water stops on the east slope."), status: "accepted" },
    { ...prior, id: "notes-reply", sourceId: "notes", kind: "result", title: say("东坡补水点", "Water stops on the east slope"), text: say("起点游客中心和半山亭都能接水。", "Refill your bottle at the visitor center or the pavilion halfway up."), status: "saved", seen: true },
  );
  state.entries.unshift({
    ...common,
    id: "guide",
    kind: "work",
    title: say("东坡步道 · 新手指南", "East slope · A beginner’s trail guide"),
    runId: session.runId,
    revision: 1,
    status: "accepted",
    text: request,
    accept,
    updatedAtMs: now,
    control: {
      mode: "delegate",
      paused: false,
      phase: "implement",
      readOnly: false,
      active: true,
      version: 2,
      events: [
        { kind: "submitted", atMs: now - 960000 },
        { kind: "accepted", atMs: now - 900000 },
        { kind: "answered", atMs: now - 240000, text: say("路线简介放在地图上方。", "Put the route summary above the map.") },
        { kind: "decisions", atMs: now - 180000 },
        { kind: "delegate", atMs: now },
      ],
    },
  });
  state.reviewPolicy = { revision: 2, mode: "draft", model, projectId: "issue", dailyLimit: 5, today: 2, examples: 0, learn: false, semantic: false, insights: [{ projectId: "issue", category: "layout", agreed: 3, compared: 4, repeated: 2, ask: false }] };
  state.briefReviews = [
    { ...common, id: "ridge-layout", questionId: "layout", workId: "guide", model, title: say("路线简介放在哪里？", "Where should the route summary go?"), status: "answered", category: "layout", label: say("地图上方", "Above the map"), basis: say("你在本项目中确认过的版式", "Layout you approved for this project"), shadow: "agreed", reason: say("读者可以先看距离和爬升，再对照地图选路线。", "Readers can check distance and elevation before tracing the route on the map."), updatedAtMs: now - 240000 },
    { ...common, id: "ridge-length", questionId: "length", workId: "guide", model, title: say("路线介绍写多长？", "How long should the introduction be?"), status: "answered", category: "length", label: say("详细介绍", "Detailed introduction"), shadow: "different", reason: say("新手可能需要了解更多沿途地标。", "New hikers might need extra detail on landmarks."), updatedAtMs: now - 720000 },
  ];
}

function automationExample(state: CouncilSnapshot, automate: boolean) {
  const model = "future/gpt-6.3-astra";
  state.autoIntent = true;
  state.policy.learning = "observe";
  state.autoOrganize = true;
  state.organizeLocalOnly = !automate;
  state.decider = { enabled: automate, revision: Number(automate) };
  if (!state.models.includes(model))
    state.models.push(model);
  state.reviewPolicy = { revision: 1, mode: automate ? "execute" : "off", supportsGlobal: true, global: automate, model: automate ? model : "", projectId: "", dailyLimit: 5, today: 0, examples: 0, learn: false, semantic: false };
  state.briefReviews = [];
}

// Opt-in conversations leave all legacy Council scenarios unchanged.
function chatExample(state: CouncilSnapshot, en: boolean) {
  const { projects, entries, sessions } = state;
  const cover = sessions.find(s => s.id === "cover")!;
  const report = entries.find(e => e.id === "report")!;
  const issue = projects.find(p => p.id === "issue")!;
  const at = cover.updatedAtMs;
  const model = "future/gpt-6.3-astra";
  state.models = [...new Set([model, "future/gpt-6.3", "codex-cli/gpt-6.3-astra", ...state.models])];
  state.chat = {
    routing: true,
    models: state.models,
    automatic: true,
    through: 5,
    model,
    revision: 1,
    more: false,
    messages: [
      { id: "entry:report", role: "assistant", atMs: at - 540000, projectId: "store", revision: report.revision, text: en ? "Return visits rose from 32% to 38%. I checked all twelve monthly reports." : "这季度的回访率从 32% 升到了 38%。我核对了 12 份月报，数据一致。", cards: [
        { kind: "result", id: report.id, title: report.title, revision: report.revision, projectId: report.projectId, sessionId: report.sessionId, runId: report.runId, buildId: report.buildId, artifactId: report.artifactId },
      ] },
      { id: "cover-request", role: "user", revision: 1, atMs: at - 360000, projectId: "issue", text: en ? "For the spring issue, how do the two covers compare at 100 and 600 copies?" : "《山行》春刊如果先印 100 本，和直接印 600 本，分别选哪版封面更合算？" },
      { id: "cover-help", role: "assistant", revision: 1, replyTo: "cover-request", atMs: at - 300000, projectId: "issue", text: en ? "At 100 copies, Mountain mist saves ¥280. At 600, Dusk saves ¥720. If you’re still testing demand, I’d start with a proof of Mountain mist." : "印 100 本，青岚便宜 280 元；印 600 本，暮色便宜 720 元。要是还想看看读者的反应，我建议先用青岚打样。", cards: [
        { kind: "brief", id: cover.question!.id, title: cover.question!.title, sessionId: cover.id, projectId: issue.id },
        { kind: "project", id: issue.id, revision: issue.revision, title: issue.name },
      ] },
      { id: "proof-request", role: "user", revision: 1, atMs: at - 120000, projectId: "issue", text: en ? "Draft a note to the printer. Don’t place an order." : "帮我拟一封给印厂的打样询价信，先别下单。", quotes: [{ id: "cover-help", revision: 1, excerpt: en ? "start with a proof of Mountain mist" : "先用青岚打样" }] },
      { id: "proof-help", role: "assistant", revision: 1, replyTo: "proof-request", atMs: at, projectId: "issue", text: en ? "I’d ask for the proof fee, delivery date and whether the fee counts toward a print run. Nothing has been sent." : "信里可以问清打样费、交样日期，以及正式印刷时能否抵扣打样费。目前还没有联系印厂。", cards: [
        { kind: "delegate", id: "proof-request", title: en ? "Draft the inquiry" : "起草打样询价信" },
      ] },
    ],
  };
}

export function councilShot(input: CouncilRequest, host = "local"): CouncilSnapshot {
  const params = new URLSearchParams(window.location.search);
  const controls = params.get("controls") === "1";
  const next = controls || params.get("next") === "1";
  const automation = params.has("automation");
  const empty = params.has("empty");
  const flashScan = params.get("flashScan");
  const approval = params.has("approval");
  const key = JSON.stringify([host, next, controls, automation, empty, flashScan, params.get("chatDemo"), approval]);
  const state = hosts.get(key) ?? exampleCouncil(host, params.get("lang") === "en");
  if (!hosts.has(key)) {
    state.enabled = params.has("council");
    if (host === "local")
      state.submitAttachments = true;
    if (params.has("review")) {
      const example = params.has("execute") ? executeExample : reviewExample;
      example(state, params.get("lang") === "en");
    }
    if (params.has("decider")) {
      state.decider = { enabled: false, revision: 0 };
      state.autoOrganize = false;
    }
    if (flashScan === "1" || flashScan === "ready" || flashScan === "running") {
      state.canDismissSuggestions = true;
      state.canDismissMultipleSuggestions = true;
      state.defaultDiscovery = true;
      state.projectHistoryDiscovery = true;
      state.addSuggestedProjects = true;
      state.decider = { enabled: true, revision: 1 };
    }
    if (params.has("suggestions") || state.decider) {
      const project = state.projects[0]!;
      const session = { id: "map", title: params.get("lang") === "en" ? "Trail map annotations" : "步道地图标注", cwd: "studio", updatedAtMs: state.sessions[0]!.updatedAtMs, status: "idle" as const, submitStamp: "map-v1" };
      state.discovery = {
        state: flashScan === "1" ? "new" : "ready",
        method: flashScan === "ready" ? "defaultModel" : undefined,
        generation: "spring",
        total: 1,
        processed: 1,
        messages: 2,
        failed: 0,
        partial: 0,
        excluded: 0,
        count: 1,
        stale: 0,
        page: 0,
        pages: 1,
        groups: [{ name: project.name, projectId: project.id, projectRevision: project.revision, generation: "spring", sessions: [session] }],
      };
    }
    if (state.addSuggestedProjects) {
      const en = params.get("lang") === "en";
      const scan = state.discovery!;
      state.sessions.push({ id: "mix", title: en ? "Balance interview levels" : "调整访谈音量", cwd: "audio", updatedAtMs: state.sessions[0]!.updatedAtMs, status: "idle", submitStamp: "mix-v1" });
      state.projects.push({ id: "podcast", name: en ? "Podcast production" : "播客制作", sessionIds: ["mix"], detachable: true, revision: 1, participation: "decisions", paused: false, goal: "", description: "", brief: "" });
      const batch = (name: string, size: number, offset = 0) => ({
        name,
        generation: scan.generation,
        sessions: Array.from({ length: size }, (_, i) => {
          const id = `${name}-${offset + i + 1}`;
          const topic = en ? "Design review" : "设计评审";
          return { id, title: `${name} · ${topic} ${offset + i + 1}`, cwd: name, updatedAtMs: state.sessions[0]!.updatedAtMs, status: "idle" as const, submitStamp: `${id}-v1` };
        }),
      });
      scan.groups = [
        batch("FutureOS", 32),
        batch(en ? "City walks" : "城市漫游", 16),
        batch(en ? "Studio website" : "工作室官网", 12),
        batch("FutureOS", 32, 32),
        batch(en ? "Reading club" : "读书会", 9),
        batch("FutureOS", 29, 64),
        batch(en ? "Field recordings" : "田野录音", 6),
      ];
      scan.count = scan.groups.length;
      scan.minNewSessions = 3;
      scan.pages = Math.ceil(scan.count / 4);
      scan.total = scan.processed = scan.groups.reduce((n, group) => n + group.sessions.length, 0);
      scan.messages = scan.total * 2;
      if (flashScan === "running")
        Object.assign(scan, { state: "running", total: 458, processed: 120, messages: 240, count: 0, pages: 0, groups: [] });
    }
    if (controls)
      controlExample(state, params.get("lang") === "en");
    if (next)
      nextExample(state, params.get("lang") === "en");
    if (automation) {
      if (state.enabled)
        automationExample(state, true);
      else
        state.automationDefaults = true;
    }
    if (empty) {
      state.discovery = { state: "ready", generation: "empty", total: 14, processed: 14, messages: 32, partial: 4, failed: 0, excluded: 3, eligible: 2, minNewSessions: 3, count: 0, stale: 0, page: 0, pages: 0, groups: [] };
    }
    if (params.get("chatDemo") === "1")
      chatExample(state, params.get("lang") === "en");
    if (approval) {
      const en = params.get("lang") === "en";
      const base = state.sessions[0]!;
      state.sessions.push({
        id: "gate",
        title: en ? "Allow publishing the spring issue?" : "允许发布春刊吗？",
        status: "approval",
        updatedAtMs: base.updatedAtMs,
        cwd: base.cwd,
        runId: "gate-run",
      });
    }
  }
  hosts.set(key, state);
  if (state.chat && input.op === "clearChat") {
    state.chat.messages = [];
    state.chat.more = false;
  }
  if (state.chat && input.op === "deleteChatMessage") {
    state.chat.messages = state.chat.messages.filter(m => m.id !== input.id);
    for (const m of state.chat.messages) {
      if (m.replyTo === input.id)
        delete m.replyTo;
      m.quotes = m.quotes?.filter(q => q.id !== input.id);
    }
  }
  if (state.chat && input.op === "setChatModel") {
    state.chat.model = input.model;
    state.chat.revision++;
  }
  if (state.chat && (input.op === "chat" || input.op === "submit")) {
    state.chat.messages.push({ id: input.requestId, role: "user", text: input.text, revision: 1, atMs: Date.now(), state: input.op === "chat" ? "pending" : "sent", projectId: input.projectId, quotes: input.op === "chat" ? input.quotes : input.chatQuotes });
  }
  if (input.op === "enable") {
    state.enabled = input.enabled;
    if (state.automationDefaults && input.enabled) {
      delete state.automationDefaults;
      automationExample(state, input.automationDefaults === true);
    }
    if (automation && !input.enabled) {
      automationExample(state, false);
      state.autoOrganize = state.organizeLocalOnly = false;
    }
  }
  if (input.op === "controlWork") {
    const item = state.entries.find(e => e.id === input.id)!;
    const control = item.control!;
    const { text, action } = input;
    const atMs = item.updatedAtMs + 60000;
    item.updatedAtMs = atMs;
    control.version++;
    if (action === "stop" || action === "redirect")
      control.stop = "requested";
    if (action === "pause" || action === "resume" || action === "stop")
      control.paused = action !== "resume";
    if (action === "supplement" || action === "redirect")
      control.pending = { text: text!, atMs, kind: action, state: "waiting" };
    if (action === "cancelPending")
      delete control.pending;
    if (action === "delegate" || action === "lead" || action === "decisions")
      control.mode = action;
    control.events.push({ kind: action === "pause" ? "paused" : action === "resume" ? "resumed" : action, atMs, text });
  }
  if (state.reviewPolicy && state.briefReviews) {
    const policy = state.reviewPolicy;
    const revision = policy.revision;
    if (input.op === "reviewPreference") {
      const item = state.briefReviews.find(r => r.id === input.id)!;
      item.preference = input.action === "ask" ? "ask" : undefined;
      for (const insight of policy.insights ?? []) {
        if (item.category === insight.category && item.projectId === insight.projectId)
          insight.ask = !!item.preference;
      }
    }
    if (input.op === "setReviewPolicy") {
      if (controls)
        policy.semantic = input.semantic === true;
      const { mode, projectId, model, dailyLimit, learn } = input;
      if (policy.supportsGlobal)
        policy.global = input.global === true && !projectId;
      Object.assign(policy, { mode, projectId, model, dailyLimit, learn, revision: revision + 1, examples: learn ? policy.examples : 0 });
    }
    if (input.op === "stopReview" || input.op === "reviewFeedback") {
      const item = state.briefReviews.find(r => r.id === input.id)!;
      if (input.op === "stopReview") {
        item.status = "stopped";
      }
      else {
        item.feedback = input.feedback;
        if (input.feedback === "bad" && (policy.mode === "auto" || policy.mode === "execute") && (policy.global || policy.projectId === item.projectId)) {
          policy.mode = "draft";
          policy.revision++;
        }
      }
    }
    for (const row of state.briefReviews) {
      if (policy.revision !== revision && row.status === "queued")
        row.status = "stopped";
      if (input.op === "answer" && row.sessionId === input.sessionId && row.questionId === input.questionId && row.status === "queued")
        row.status = "answered";
    }
  }
  if (input.op === "setDecider")
    state.decider = { enabled: input.enabled, revision: input.revision + 1 };
  if (input.op === "setAutoOrganize") {
    state.autoOrganize = input.enabled;
    if (state.organizeLocalOnly !== undefined)
      state.organizeLocalOnly = false;
  }
  if (input.op === "resumeLocalFiling")
    state.autoOrganize = state.organizeLocalOnly = true;
  if (input.op === "saveProject" && !input.id) {
    const { name, description, goal, brief, paused } = input;
    state.projects.unshift({ id: `project-${state.projects.length}`, name, goal, description, brief, paused, sessionIds: [], revision: 1, participation: "decisions" });
  }
  if (input.op === "discoverProjects" && state.defaultDiscovery && input.action !== "poll") {
    const scan = state.discovery!;
    scan.state = input.action === "skip" ? "skipped" : "ready";
    scan.method = input.discoveryRevision !== undefined && input.discoveryRevision === state.decider?.revision && state.decider.enabled ? "defaultModel" : undefined;
  }
  if (input.op === "discoverProjects" && input.action === "restart") {
    const scan = state.discovery!;
    const project = state.projects.find(p => p.id === input.projectId) ?? state.projects[0]!;
    scan.generation = `${scan.generation}-next`;
    scan.targetId = input.projectId;
    scan.groups = scan.groups.map(group => state.addSuggestedProjects && !input.projectId
      ? { name: group.sessions[0]!.cwd, sessions: group.sessions, generation: scan.generation }
      : { ...group, generation: scan.generation, name: project.name, projectId: project.id, projectRevision: project.revision });
  }
  if (((input.op === "dismissSuggestion" && state.canDismissSuggestions) || (input.op === "dismissSuggestions" && state.canDismissMultipleSuggestions)) && state.discovery?.generation === input.generation) {
    const scan = state.discovery;
    const names = new Set(input.op === "dismissSuggestion" ? [input.name] : input.names);
    scan.generation = `${scan.generation}-next`;
    scan.groups = scan.groups.filter(g => !names.has(g.name)).map(g => ({ ...g, generation: scan.generation }));
    scan.count = scan.groups.length;
    scan.pages = Math.ceil(scan.count / 4);
  }
  if (input.op === "removeFiledProject")
    state.projects = state.projects.filter(p => !(p.detachable && p.id === input.projectId && p.revision === input.revision));
  if ((input.op === "createFromSessions" || input.op === "addSuggestedProjects") && state.discovery) {
    const scan = state.discovery;
    for (const group of input.op === "createFromSessions" ? [input] : input.groups) {
      let project = state.projects.find(p => p.id === group.projectId);
      if (!project) {
        project = { id: `project-${state.projects.length}`, name: group.name, goal: "", description: "", brief: "", paused: false, sessionIds: [], revision: 0, participation: "decisions", detachable: true };
        state.projects.unshift(project);
      }
      const ids = new Set(group.sessions.map(s => s.id));
      for (const session of scan.groups.flatMap(g => g.sessions).filter(s => ids.has(s.id))) {
        project.sessionIds.push(session.id);
        state.sessions.push(session);
      }
      project.revision++;
      scan.groups = scan.groups.filter(g => !g.sessions.some(s => ids.has(s.id)));
    }
    scan.count = scan.groups.length;
    scan.pages = Math.ceil(scan.count / 4);
  }
  if (input.op === "improvement") {
    const item = state.improvements?.find(i => i.id === input.id && i.revision === input.revision);
    if (item) {
      item.state = input.action === "adopt" ? "active" : "withdrawn";
      item.revision++;
    }
  }
  if (input.op === "forgetEntry") {
    const item = state.entries.find(entry => entry.id === input.id && entry.revision === input.revision && entry.projectId === input.projectId);
    if (item) {
      state.entries = state.entries.filter(entry => entry.id !== item.id
        && !(entry.sourceId === item.id && entry.kind === "result" && entry.status === "saved"));
    }
  }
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
  if (input.op === "snooze") {
    state.attention = (state.attention ?? []).filter(item => item.sessionId !== input.sessionId || item.questionId !== input.questionId);
    if (input.untilMs)
      state.attention.push({ sessionId: input.sessionId, questionId: input.questionId, kind: input.kind, untilMs: input.untilMs });
  }
  if (input.op === "phaseParticipation") {
    state.phasePreferences = (state.phasePreferences ?? []).filter(item => item.projectId !== input.projectId || item.phase !== input.phase);
    state.phasePreferences.push({ projectId: input.projectId, phase: input.phase, participation: input.participation, revision: input.revision + 1 });
  }
  if (input.op === "controlDuty") {
    const duty = state.duties.find(item => item.id === input.id);
    if (duty)
      duty.state = input.action === "pause" ? "paused" : input.action === "end" ? "ended" : "active";
  }
  const result = structuredClone(state);
  if (result.chat && input.op === "chatHistory") {
    result.chat.messages = result.chat.messages.filter(m => (!input.query || m.text.toLowerCase().includes(input.query.toLowerCase()))
      && (!input.projectId || input.projectId === m.projectId) && (!input.day || new Date(m.atMs - new Date(m.atMs).getTimezoneOffset() * 60000).toISOString().startsWith(input.day)));
  }
  if (result.discovery?.state === "ready" && result.addSuggestedProjects) {
    const scan = result.discovery;
    scan.page = input.op === "discoverProjects" ? input.page ?? 0 : 0;
    scan.groups = input.op === "discoverProjects" ? scan.groups.slice(scan.page * 4, scan.page * 4 + 4) : [];
  }
  if (result.discovery?.state === "new" || result.discovery?.state === "skipped")
    Object.assign(result.discovery, { generation: "", total: 0, processed: 0, messages: 0, count: 0, pages: 0, groups: [] });
  if (next && state.enabled) {
    result.briefKeys = [];
    for (const [i, session] of result.sessions.entries()) {
      if (session.status !== "waiting" || !session.question)
        continue;
      session.runId ??= `demo-run-${i}`;
      session.briefKey = `demo-${host}-${i}`;
      if (!state.attention?.some(item => item.sessionId === session.id && item.questionId === session.question?.id && item.untilMs))
        result.briefKeys.push(session.briefKey);
    }
    if (input.op === "snapshot") {
      result.historyPage = input.historyPage ?? 0;
      result.moreHistory = !result.historyPage && (!input.projectId || input.projectId === "issue");
      result.entries = result.entries.filter(entry => entry.kind !== "idea" || (result.historyPage ? entry.id === "note-11" : entry.id !== "note-11"));
    }
  }
  if (input.op === "preview") {
    const item = state.entries.find(row => row.id === input.id && row.revision === input.revision);
    const selected = reportVersions(params.get("lang") === "en").find(row => row.id === input.artifactId);
    if (item?.runId && selected && item.artifacts?.some(a => a.id === selected.id))
      result.preview = { ...selected, workId: item.id, revision: item.revision, runId: item.runId, mime: "text/plain" };
  }
  if (input.op === "suggest") {
    const projectId = input.projectId ?? state.projects.find(p => input.text.includes(p.name))?.id;
    result.suggestion = { projectId, reason: input.projectId ? "explicit" : projectId ? "name" : "none", alternatives: [], model: state.models[0], decider: state.decider?.enabled };
  }
  if (input.op === "status" || !state.enabled) {
    delete result.chat;
    delete result.reviewPolicy;
    delete result.briefReviews;
    delete result.modelStats;
    Object.assign(result, { projects: [], sessions: [], entries: [], receipts: [], duties: [], memories: [], models: [], improvements: [] });
  }
  if ("requestId" in input)
    result.receipt = { requestId: input.requestId, status: input.op === "answer" || input.op === "submit" ? "accepted" : "saved", entryId: input.op === "saveProject" ? state.projects[0]!.id : undefined };
  return result;
}
