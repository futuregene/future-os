# 高水位 WebContent 自动重建（B1 产品化）验证报告

日期：2026-12-22（本地）  
工作树：`/Users/geilige/future-os/.worktrees/tenx-renderer-recycle`  
分支：`feat/tenx-renderer-recycle`（未推送、未合并）  
实现提交：`5caa16969d0cb62706e492e2bd574c3dfeaae0c3`

## 结论

把 B1（替换本应用自己的 macOS WebKit `WebContent` 子进程，由 WebKit/Tauri 自动重建页面）接入了真实产品路径，默认开启，无需环境变量。在隔离的 release 桌面（内嵌 `desktop/dist`，无 Vite、无探针）上，10k 长会话滚入 20 个旧历史页后切到 Short Session，**产品自动触发恰好一次重建**：旧 WebContent 被替换，主进程/GPU/网络/嵌入式 Agent 与后端存储均未重启；Short 页面 2.413 s（从按下侧栏算起，含切换）恢复为可操作；从按下到新 WebContent 出现 0.952 s、Rust 日志记录替换耗时 55 ms。内存从触发前总量 **1810.591 MiB**（WebContent 1228.8 MiB，GPU 高态 492.6 MiB）降到 60 s 后 **788.551 MiB**（WebContent 216.8 MiB，-56.4% / -82.4%）；即便 GPU 一直在高态，5 s 时也已是 1082.135 MiB。冷却期内再次滚 10 旧页并切走，只产生 `renderer_recycle_skipped reason=cooldown`，没有第二次 kill。用户正在运行的 FutureOS（PID 25332）及所有原有 WebKit 进程始终存活，未被触碰。

## 实现摘要

新增/改动文件：

- `desktop/src-tauri/src/renderer_recycle.rs`：纯策略、冷却/在途门、恢复/回退状态机、owned PID 校验（12 个 Rust 单元测试），以及 macOS 运行时和 Tauri 命令 `recycle_renderer`。
- `desktop/src-tauri/src/lib.rs`：注册模块与命令。
- `desktop/src/features/agent/rendererRecycle.ts`：纯触发/空闲/候选新鲜度逻辑（7 个 TS 单测）。
- `desktop/src/features/agent/useRendererRecycle.ts`：监听会话切换并每次渲染后复检候选的 hook（4 个 hook 单测）。
- `desktop/src/integrations/storage/rendererRecycle.ts`：`invokeCommand("recycle_renderer", { input })` 客户端。
- `desktop/src/features/agent/useThreadMessages.ts`：每次成功加载一页更旧历史后 `recordOlderHistoryPage(threadId)`。
- `desktop/src/features/agent/AgentThread.tsx`：发布停止确认窗口（`stopState === "stopping"`）。
- `desktop/src/components/layout/AppShell.tsx`：在 onboarding 早返回之前挂载 hook，传入流式、活跃 run、停止确认、审批、暂存 prompt、草稿、前景线程视图与 overlay 状态。
- `benchmark/tenx/renderer-recycle/measure_renderer_recycle.py`：可复现的隔离 release 验证脚本（复用 `release-memory` / `long-memory` 的 fixture、AX 与原生滚轮）。

### 触发条件与阈值

- 仅 macOS（`isMacOS` + Rust `platform_supported`）；默认启用，`FUTURE_RENDERER_RECYCLE=0|false|off|no` 可关闭。
- 离开的会话在本 renderer 生命周期内成功加载过至少 **10** 个更旧历史页（`RENDERER_RECYCLE_MIN_OLDER_PAGES = 10`，Rust `DEFAULT_MIN_OLDER_PAGES = 10`）。
- 真实切换到另一个会话；切换后 15 s 宽限内一旦满足空闲即可请求（`RENDERER_RECYCLE_SWITCH_GRACE_MS = 15000`）。`busy` 是唯一不消耗候选的跳过原因，run 结束后的下一次渲染可继续评估。
- 保守空闲：无 streaming、无未结束 run（`queued/running/waiting_approval`）、无停止确认、无活跃审批卡、无暂存 prompt、离开/目标会话都没有未发送草稿、本体会话视图在前台且无 modal/overlay。
- 导入的 legacy 会话会带 `runId = "history:*"` 且状态为 `running` 的合成占位 run；它不是真实运行（真实流式仍被 `threadStreamingStatuses` 捕获）。不忽略这种占位会让所有导入长会话永远判忙；首轮隔离验证正是因此没有触发，修正后正常触发（见“发现与修正”）。

### 主进程政策、冷却与安全边界

- 门控在主进程静态 `Mutex<Gate>` 中（跨 renderer 替换存活）：`min_older_pages=10`、冷却 **10 分钟**（`DEFAULT_COOLDOWN_MS = 600000`）、在途互斥；信号前失败会 `abort` 恢复上次时间戳，不浪费冷却。
- 仅替换本应用自己的 WebContent：通过本应用 `WKWebView` 的 `_webProcessIdentifier`（Objective-C runtime 消息，Swift 预研与实机均确认可用）取得 PID，再用 `proc_pidpath` 校验路径以 `/com.apple.WebKit.WebContent` 结尾，且拒绝 `<= 1`、主进程自身；不扫描/不杀其他 WebKit 进程。**未采用** `ps`/父进程扫描：实测 WebContent/GPU/Networking XPC 子进程的 ppid 为 1。
- 命令用 `tauri::async_runtime::spawn_blocking` 执行完整的 kill → 等待/回退流程，即使发起请求的 renderer 随后被替换，任务也会跑完并释放门控。
- 恢复状态机：`DEFAULT_RECOVERY_TIMEOUT_MS = 4000` 内等待一个**不同于旧 PID** 的新 WebContent；超时则调用 `window.reload()` **恰好一次**（安全 fallback，仅刷新 webview，不重启主进程/Agent/后端）；再等 `DEFAULT_FALLBACK_SETTLE_MS = 6000`，仍无新 PID 则报告 `recovery-timeout` 失败。纯测试覆盖自动恢复、回退 reload 只发一次、reload 后新 PID 接受与最终失败。
- 最小可观测日志（`desktop.log`，自定义无关 UI）：`renderer_recycle_requested`、`renderer_recycle_kill`、`renderer_recycle_recovered`、`renderer_recycle_fallback_reload`、`renderer_recycle_reload_error`、`renderer_recycle_failed`、`renderer_recycle_skipped`。前端默认还有 `console.warn("[renderer-recycle] …")` 诊断，可用 `onDiagnostic` 注入。
- 不修改 D1–D6 行为、虚拟化滚动锚点、消息/线程状态模型；只增加记录与只读状态观察。

## 隔离 release 桌面验证

环境：macOS arm64，`sw_vers` 见原始 JSON；release 二进制由 `desktop/dist`（生产 build）+ `cargo build --release -p futureos --features custom-protocol` 生成，SHA-256 `ba39350a3d23f197c5454d4ab6737dc43c28160b4000f2d2383335f6758ff084`（78,918,640 bytes）。独立 `HOME`/`FUTURE_HOME`/随机端口；10k Long / 4 Short fixture（legacy import 模板首次 156.28 s，后续复用）；验证全程屏幕已解锁、前台为本应用，无需唤醒；原生 WindowServer CGEvent 滚轮；AX（`Answer 10000` / `Answer 4`、侧栏标题）和 `desktop.log` 事件作为证据。原始结果：`benchmark/tenx/renderer-recycle/results/renderer-recycle.json`（gitignored）。

### 基线实测（BASELINE_MEASURED）

既有 release 基线（前一 todo，10k/4、原生滚轮、切离 300 s）：高水位总量 1546.485 MiB（WebContent 1433.6 MiB、GPU 25.4 MiB）；手动 SIGKILL B1 后 1056.695 MiB（WebContent 474.4、GPU 486.2），AX 恢复 1.50–2.17 s。既有 debug 对比：w2 原生滚轮后切离 300 s 2053.5 MiB，B1 1029.9 MiB；GPU 进程在低态（~20–29 MiB）与高态（~486–510 MiB）之间独立振荡，因此报告同时给出角色和总量。

本次最终样本（最终二进制）关键点（MiB）：

| 阶段 | 总量 | main | watchdog | GPU | net | WebContent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 打开 Long（静置后） | 352.413 | 94.5 | 5.406 | 20.8 | 5.907 | 225.8 |
| 滚入 +20 旧页（静置 3 s，触发前） | **1810.591** | 77.8 | 5.406 | 492.6 | 5.985 | **1228.8** |

此前两次成功样本的触发前分别为 1089.773（低 GPU 25.7，WebContent 965.4）与 1930.826（高 GPU 495.0，WebContent 1331.2）；与既有高水位基线量级一致，WebContent 是主要增长项。

### 自动触发与恢复实测（FIX_VERIFIED）

最终样本：打开 Long Session，AX `Answer 10000` 为真；原生滚轮 27 批、0 错误、64.71 s，严格新增 **20** 个旧页（`before` 游标 `Some(9981) … Some(9601)`）。静置 3 s 采样后按侧栏 Short Session，触发日志（`desktop.log`，UTC）：

- `22:51:13.910822Z` `renderer_recycle_requested`：`idle=true`, `from_older_pages=20`, 从 Long 线程切到 Short 线程；
- `22:51:13.911691Z` `renderer_recycle_kill`：`old_pid=71378`；
- `22:51:13.972510Z` `renderer_recycle_recovered`：`old_pid=71378`, `new_pid=74342`, `elapsed_ms=55`, `fallback_reload=false`。

主进程轮询 `desktop.log` 在按下后 0.844 s 看到 kill、0.952 s 看到 recovered；旧 WebContent 71378 已退出；主进程 71285、watchdog 71346、GPU 71374、networking 71377 全部 PID 不变，新 WebContent 74342 在树中且与日志一致；没有 `renderer_recycle_skipped` / fallback / failed。AX `Answer 4` 在按下后 **2.413 s** 恢复（新 PID 出现后约 1.46 s），侧栏 Long/Short 标题均可见。

恢复后内存轨迹（最终样本，MiB；时间从 AX 恢复起算）：

| 偏移 | 总量 | main | watchdog | GPU | net | WebContent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 0 s | 1155.982 | 80.5 | 5.406 | 511.0 | 5.876 | 553.2 |
| 5 s | 1082.135 | 80.4 | 5.406 | 495.6 | 5.829 | 494.9 |
| 10 s | 1081.035 | 77.6 | 5.406 | 492.4 | 5.829 | 499.8 |
| 30 s | 791.951 | 79.9 | 5.406 | 485.9 | 5.845 | 214.9 |
| 60 s | **788.551** | 75.4 | 5.406 | 485.1 | 5.845 | **216.8** |

相对触发前：5 s 总量 -728.456 MiB（-40.2%）、WebContent -733.9 MiB（-59.7%）；60 s 总量 -1022.04 MiB（**-56.4%**）、WebContent -1012.0 MiB（**-82.4%**）。GPU 始终保持高态（485–511 MiB），下降完全来自 WebContent。此前两次样本同样下降且 WebContent 稳定回到 ~180–250 MiB：run2 1089.773→297.370（60 s，低 GPU 26.3；WebContent 965.4→181.9，-81.2%），run3 1930.826→835.070（60 s，高 GPU 489.1；WebContent 1331.2→249.0，-81.3%）。

### 可操作性、冷却与状态保留（NO_REGRESSION）

- 恢复后点击 Long Session：AX `Answer 10000` 为真（0.041 s），点击 Short Session：AX `Answer 4` 为真（0.042 s）；侧栏两个标题均在。
- 新 renderer 的页计数从 0 开始；为验证主进程冷却，恢复后再滚 Long +10 个旧页（14 批、0 错误、37.43 s）并按 Short：日志出现 `renderer_recycle_requested (from_older_pages=10, idle=true)` 紧接 `renderer_recycle_skipped reason=cooldown`；kill 次数 0，WebContent 仍是 74342，Short 仍可操作（AX 0.042 s）。10 分钟冷却默认生效。
- 后端与存储未重启：嵌入式 Agent/主进程 PID 全程为 71285；恢复后 Short 的 `history_transfer_requested/prepared` 在新 renderer 上继续出现（如 `22:51:15.250`、`22:53:09.854` UTC 的请求/准备对）；运行中与优雅退出后查询到的计数一致：sessions 2、entries 10006、runs 5002、threads 3（Long Session / Short Session）。未修改草稿/审批/后台任务存储；空闲守卫保证只在没有流式输出、停止确认、等待审批、暂存 prompt、未发送草稿或 overlay 时触发（单测覆盖这些条件；未在实机强制制造审批/草稿场景）。
- 用户运行实例：验证前后 `futureos` PID 25332 一直存活，原有 WebKit PID 集合全部存活；隔离实例新增的 WebKit PID 在退出后清零（仅剩 25332）；隔离主进程的 VACUUM/临时目录与模板留在 `benchmark/tenx/renderer-recycle/tmp/`（gitignored）。用户进程 footprint 从 3584.0 到 3686.4 MiB（约 4 分钟自然波动，未收到任何信号）。

### 发现与修正、被否决方案

- **首轮无触发**：`renderer_recycle_requested`/`skipped` 均无日志，说明前端未请求。原因：legacy import 为 5002 个合成 run 写了 `runId="history:*"`、`status="running"` 的占位行，`threadRunStatuses` 把它们当活跃 run，`activeRunThreadIds` 永远判忙。修正为忽略 `running` 且 `runId` 以 `history:` 开头的占位 run（真实运行仍由非 history run id 与 `threadStreamingStatuses` 捕获），并在共享逻辑测试中加入导入占位/真实运行用例。第二轮即自动触发成功。
- **否决整应用重启 / 手动 pid 扫描**：整应用重启会重启嵌入式 Agent 并可能丢前台/未提交状态；`ps` 父进程扫描因 XPC 子进程 reparent 到 pid 1 不可靠，改为 `WKWebView._webProcessIdentifier` + `proc_pidpath` 校验，非本应用/异常 PID 一律拒绝并恢复门控。
- **否决直接 reload 作为首选**：先让 WebKit 自动重建（实测 55–61 ms 内出现新 PID、AX ~2.4 s 恢复）；只有 4 s 内没有新 PID 才 reload，避免无谓刷新页面状态。

## 未决/限制

- 实机只在 macOS release 隔离环境验证；Windows/Linux 走平台跳过路径（有单测）。`_webProcessIdentifier` 是 WebKit 私有 selector；未来 WebKit 若不响应会走 `webview-pid-unavailable` 失败并保持原页面，不 kill。
- fallback `window.reload()` 的触发与耗时由纯状态机单测验证（在 4 s 超时点只发一次、6 s 后失败）；本次实机自动恢复太快（55 ms），未在真实桌面强制制造“自动恢复失败”场景。
- 未在实机自动化中制造活跃审批/草稿/后台运行来观察 busy 跳过；这些守卫由 TS 纯逻辑、hook 单测与代码路径覆盖。冷却、阈值、平台、禁用开关均有单测，冷却另有实机日志验证。
- 验证过程中第一次最终二进制采样（run4）在 60 s 轨迹后的 AX 侧栏点击遇到一次 `not found: Long Session`，重试后同一版本再次跑完整流程 `status=ok`；这是测量脚本点击未重试的瞬时 AX 现象，不是产品重建失败（那次重建与内存下降已成功）。脚本现已对侧栏 press 做 15 s 重试。

## 测试记录（TESTS_RUN）

Rust 工具链 `1.99.1-aarch64-apple-darwin`（前置 Homebrew rustc 遮蔽）。前端/后端命令都在工作树：

- `desktop && npm test`：**506 files / 7132 tests passed**（24.13 s）；包含 `rendererRecycle.test.ts` 7 个 + `useRendererRecycle.test.tsx` 4 个 + 相关 agent/AppShell 115 files / 1821 tests。
- `desktop && npm run lint`：eslint 0 errors（10 个既有 warning 在未改文件；改动文件定向 eslint 0 errors）+ `tsc --noEmit` rc 0。
- `desktop && npm run build`：production build rc 0，streaming worker 检查通过。
- `cargo fmt -p futureos --check`：rc 0。
- `cargo clippy -p futureos --all-targets -- -D warnings`：rc 0。
- `cargo test -p futureos -j 12`：**429 lib + 3 + 3 integration = 435 passed, 0 failed**（lib 66.31 s；含 `renderer_recycle` 12 个单测）。
- `python3 -m py_compile benchmark/tenx/renderer-recycle/measure_renderer_recycle.py`：rc 0。
- 隔离 release 实测（最终二进制）：`benchmark/tenx/renderer-recycle/measure_renderer_recycle.py --futureos-bin <worktree>/target/release/futureos --keep-temp --scroll-pages 20` → `status=ok`，221.14 s；原始日志/结果保留在 `results/`（已 gitignore）。

## 验收

- RENDERER_RECYCLE_IMPLEMENTED：macOS 默认开启的产品路径已完成（TS 触发 + Tauri 命令 + owned WebContent PID 校验/替换 + 冷却 + reload fallback + 日志），未改变 D1–D6/锚点/状态模型。
- BASELINE_MEASURED：既有 release 高水位基线 1546.485 MiB（WebContent 1433.6）/手动 B1 1056.695 MiB；本次触发前样本 1810.591 MiB（WebContent 1228.8，GPU 492.6），另两样本 1089.773 / 1930.826 MiB。
- FIX_VERIFIED：10k 长会话 +20 旧页切 Short 自动触发恰一次（日志 old 71378 → new 74342，55 ms，fallback=false），AX 恢复 2.413 s，短会话可操作，60 s 后总量 788.551 MiB / WebContent 216.8 MiB（-56.4% / -82.4%）。
- NO_REGRESSION：主进程/Agent/GPU/networking PID 不变，Long/Short AX 正常，冷却实机日志 `reason=cooldown` 无第二次 kill，sessions/entries/runs/threads 计数不变，用户 running FutureOS 与原有 WebKit PID 始终存活；desktop 全量 7132 测试、lint/tsc、Rust 435 测试、fmt/clippy 全绿。
- TESTS_RUN：见上（506 files/7132 tests，429+3+3 Rust tests，fmt/clippy/tsc/eslint/build/py_compile 与隔离 release 实测）。
- COMMIT_RECORDED：实现提交 `5caa16969d0cb62706e492e2bd574c3dfeaae0c3`（`feat/tenx-renderer-recycle`，本报告随后单独提交；未 push、未 merge）。
