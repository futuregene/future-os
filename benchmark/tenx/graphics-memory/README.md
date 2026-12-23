# 10k 长会话原生滚轮下的 WebContent graphics / GPU 内存诊断与优化（benchmark/tenx/graphics-memory）

日期：2026-12-22（本地）
工作树：`/Users/geilige/future-os/.worktrees/tenx-graphics-memory`
分支：`perf/tenx-graphics-memory`（基线 `ee92efa6615ba4a8216b3fce2837ac9f56124131`，未推送、未合并）
报告：`benchmark/tenx/graphics-memory/README.md`

## 结论

**已保留一个最小产品改动**：`desktop/src/styles/globals.css` 给每条消息行加一条纯 CSS

```css
[data-message-id] {
  contain: paint;
}
```

在隔离的真实 release 桌面（内嵌 `desktop/dist`，无 Vite、无探针）、同一 10k/4 消息夹具和同一原生 `CGEvent` 滚轮（30 个旧历史页）上，把 WebContent 峰值从 **1433.6 MiB 降到 630.1 MiB（-803.5 MiB / -56.1%）**，滚后静置高水位从 **1433.6 MiB 降到 539.7 MiB（-893.9 MiB / -62.4%）**，300 s 停留结束从 **1331.2 MiB 降到 343.0 MiB（-988.2 MiB / -74.2%）**。整树即使保守地补上候选 run 中未被 owned-PID 计到的 GPU 高态上限 511.1 MiB，滚动 30 页时仍从 **2029.92 MiB 降到 ≤1227.81 MiB（-802.11 MiB / -39.5%）**，300 s 时从 **1459.78 MiB 降到 ≤959.85 MiB（-499.93 MiB / -34.2%）**。

诊断结论：残余的 ~1.1 GiB 主要不是 Markdown DOM 数量或 `backdrop-filter` / `will-change` 图层，而是 **WebKit 在长可滚动层上保留了虚拟化已经卸载的消息行的 tile / graphics backing store**；给每条消息行自身建立 paint containment 后，这些行离开虚拟窗口时其 tile 可以释放。`contain: paint` 是唯一必要的属性：只给滚动容器 containment 无效，只给消息行 `contain: layout` 无效，`layout style paint` 与 `paint` 效果相同。GPU 高态（滚动检查点 ~500 MiB）**没有被这项改动单独消除**；收益是 WebContent / 整树，而不是稳定阻止 GPU 高态。

验收标记：

- `GRAPHICS_DIAGNOSED`
- `BASELINE_MEASURED`
- `OPTIMIZATION_VERIFIED`
- `NO_REGRESSION`
- `TESTS_RUN`
- `COMMIT_RECORDED`

## 环境、夹具与驱动

- 主机：macOS 26.6.2 arm64，M3 Ultra 96 GiB，3840×2160；隔离 `HOME` / `FUTURE_HOME` / 随机 agent 端口，独立进程组；不改动用户正在运行的 `futureos` PID 25332。
- 夹具：`benchmark/tenx/graphics-memory/tmp/template`（gitignored，legacy import 10k/4，`sessions=2, entries=10006, runs=5002, threads=3`，标题 `Long Session` / `Short Session`）。
- 驱动：`benchmark/tenx/graphics-memory/measure_graphics_memory.py`；打开 Long，确认 AX `Answer 10000`，用原生 `ax_helper wheel 20 600` 每批 20 格 × 600 px 上翻滚入 30 个旧历史页（`older_before_cursors` `Some(9981)` → `Some(9401)`），在 10/20/30 页记录、静置 3 s（holders）采样，再在 Long 停留 0–300 s 记录整树 / main / WebContent / GPU / Networking / watchdog 的 `vmmap -summary` physical footprint，最后切 Short 并验证 AX 可操作。JSON 与日志在 `benchmark/tenx/graphics-memory/results/`（gitignored）。
- 三个 release 二进制（均 `cargo build --release -p futureos --features custom-protocol`，前端 `npm run build` 嵌入生产 dist；`results/` 内保留副本）：

| 名称 | 说明 | 字节 / SHA-256 |
|---|---|---|
| `baseline-futureos` | 基线 commit 原样 release（无产品 CSS、无 lab hook） | 78,952,336 / `6b0ca600b8a7614839d220551b87e7226f58d743bcd26b14de4693722d656729` |
| `lab-futureos` | 临时 lab release：仅用于注入候选 CSS 的 `window.eval` + 每 500 ms 检查（`FUTURE_GRAPHICS_EXPERIMENT_CSS`）；验证后已从产品源码撤掉 | 79,051,760 / `dec07692d6fbabc73b47d2fb0b5ae895b859473b40c590685e6c73dbfff894bf` |
| `candidate-futureos` | 最终产品：`globals.css` 的 `[data-message-id]{contain:paint}`，无任何 hook | 78,952,336 / `b1989ce737b2f83bc3a124b4960e94e648f2c8e61e42d6da0e9ee3af619b45c4` |

- 注意：分支自带 B1 自动重建 WebContent（`FUTURE_RENDERER_RECYCLE=0` 关闭）。基线 `baseline.json` 的 Long 阶段捕获在切 Short 之前，不受影响；它的 Short 阶段触发了自动重建，固定 owned-PID 过滤掉了新 WC/GPU，因此本报告**不使用** `baseline.json` 的 Short 数值。所有候选/lab 测量均设置 `FUTURE_RENDERER_RECYCLE=0`，Short 阶段仍按固定 owned-PID 计数。

## 基线（`baseline.json` / `baseline.log`）

真实基线 release，`FUTURE_RENDERER_RECYCLE` 未设置但 Long 阶段无自动重建，时长 530.95 s，状态 ok：

| 阶段 | 整树 MiB | WebContent MiB | GPU MiB | main MiB |
|---|---:|---:|---:|---:|
| open Long | 349.94 | 220.0 | 20.4 | 97.9 |
| 滚动 +10 页（31.2 s） | 1389.19 | 769.3 | 510.7 | 97.5 |
| 滚动 +20 页（62.4 s） | 1747.90 | 1126.4 | 511.1 | 98.7 |
| 滚动 +30 页（98.4 s） | 2029.92 | 1433.6 | 505.4 | 79.2 |
| 滚后静置 3 s | 1548.32 | 1433.6 | 23.8 | 79.2 |
| Long 停留 0 s | 1548.2 | 1433.6 | 23.7 | 79.2 |
| Long 停留 60 s | 1546.6 | 1433.6 | 23.5 | 77.8 |
| Long 停留 110 s | 1448.2 | 1331.2 | 25.0 | 80.2 |
| Long 停留 240 s | 1469.2 | 1331.2 | 29.5 | 95.7 |
| Long 停留 300 s | 1459.8 | 1331.2 | 29.4 | 86.4 |

驱动保真：30/30 旧页，40 batches / 40 attempts，0 errors；AX `Answer 10000` true，最终操作 Long `Answer 10000`、Short `Answer 4`、侧栏两项均 true。

### vmmap region 证据

- 基线滚后静置：WebContent `owned unmapped (graphics)` **virtual 1228.8 MiB / resident 1228.8 / dirty 1126.4，count 334**；`WebKit Malloc` 约 370.9 MiB resident / 232.2 dirty。每个 tile 约 3.4 MiB，334 个 tile 对应滚过的多屏历史内容；这些并不是仍挂载的 DOM（虚拟窗口只保留约 4 个视口高的 exchange 窗口）。
- Long 停留 300 s：WebContent footprint 1331.2 MiB，其中 graphics virtual 仍 1228.8 MiB，但 resident 149.1 / dirty 76.8 / swapped 1024.0（count 323）；`WebKit Malloc` 约 291 MiB resident / 163 dirty。tile backing store 仍被持有，只是被压缩/换出，因此“等久一点自然回收”并不成立。

## Lab 对照与假设验证

先用临时 lab 二进制（仅注入 CSS，不改产品）筛假设，`--long-trajectory 0,10,30,60 --short-trajectory 2,5`，每条约 220 s。**重要对照**：lab 二进制即使不注入任何 CSS（`lab-control`），WC 也比首次 vanilla 基线更高（峰值 WC 1740.8 vs 1433.6、停留 1536 vs 1331–1434，且 GPU 停留 ~492 MiB 高态）；因此 CSS 候选必须与**同二进制 lab-control**比较，最终结论再以干净的 `candidate-futureos` 对 `baseline-futureos` 复核。

| 实验 | CSS / 做法 | open WC | +10 页 WC | +20 页 WC | +30 页 WC | settle WC | 停留 10/30/60 s WC | 结论 |
|---|---|---:|---:|---:|---:|---:|---:|---|
| lab-control | 无 CSS | 235.0 | 983.7 | 1331.2 | 1740.8 | 1638.4 | 1536 / 1536 / 1536 | 对照 |
| H1 | `[class*="will-change-"]{will-change:auto!important}` | 233.2 | 964.9 | 1331.2 | 1638.4 | 1638.4 | 1331.2 / 1331.2 / 1331.2 | 拒绝：峰值同量级，停留降幅 <15%，GPU 仍高；且注释警告移除 copy 按钮 `will-change` 有 stale-paint 风险 |
| H2 | `.backdrop-blur{backdrop-filter:none!important;-webkit-backdrop-filter:none!important}` | 255.8 | 964.0 | 1331.2 | 1740.8 | 1536.0 | 1433.6 / 1433.6 / 1433.6 | 拒绝：无 WC 收益，GPU 仍高 |
| H3 | `[data-chat-scroll]{contain:layout style paint}[data-message-id]{contain:layout style paint}` | 205.9 | 610.3 | 607.0 | 592.6 | 460.0 | 329.8 / 328.0 / 328.1 | 保留方向；相对 control，+30 页 WC -65.9%，整树 1212.6 vs 2353.1（-48.5%） |
| H3a | 只 `[data-chat-scroll]{contain:layout style paint}` | 231.9 | 927.5 | 1331.2 | 1740.8 | 1740.8 | 1331.2 / 1331.2 / 1331.2 | 拒绝：滚动容器 containment 不是原因 |
| H3b | 只 `[data-message-id]{contain:layout}` | 228.1 | 977.6 | 1331.2 | 1638.4 | 1638.4 | 1331.2 / 1331.2 / 1331.2 | 拒绝：layout containment 不是原因 |
| H3c | 只 `[data-message-id]{contain:paint}` | 208.1 | 611.5 | 596.7 | 616.4 | 506.8 | 247.4 / 246.6 / 324.2 | **保留**：paint 单独复现全部收益（相对 control，+30 页 WC -64.6%，整树 1212.6 vs 2353.1，-48.5%） |

H3c 的 Short 阶段 AX4 true；Long 停留 60 s 起该 lab run 的 GPU owned-PID 也出现换 PID/角色缺失（整树 426.3 是不含 GPU 的下界；WC 仍 324.2，Short WC 293.4）。H3c 清理时报告留下新 WebKit PID 43284。

## 最终产品候选（`candidate-contain-full.json` / `.log`）

干净 `candidate-futureos`（仅 CSS 改动，无 lab hook），同一模板、同一原生驱动，`--long-trajectory 0,10,20,30,40,50,60,90,120,150,180,210,240,270,300 --short-trajectory 2,5`，状态 ok，512.31 s：

| 阶段 | 整树 MiB | WebContent MiB | GPU 角色 MiB | main MiB | 相对基线 WC |
|---|---:|---:|---:|---:|---:|
| open Long | 337.66 | 208.2 | 21.1 | 97.3 | -11.8 (-5.4%) |
| 滚动 +10 页（78.6 s） | 725.34* | 617.5 | 未计* | 95.7 | -151.8 (-19.7%) |
| 滚动 +20 页（110.5 s） | 728.34* | 630.1 | 未计* | 86.1 | -496.3 (-44.1%) |
| 滚动 +30 页（144.1 s） | 716.71* | 622.8 | 未计* | 81.8 | **-810.8 (-56.6%)** |
| 滚后静置 3 s | 639.61* | 539.7 | 未计* | 87.8 | **-893.9 (-62.4%)** |
| Long 停留 0 s | 670.8* | 569.1 | 未计* | 89.7 | -864.5 (-60.3%) |
| Long 停留 60 s | 678.6* | 574.9 | 未计* | 91.7 | -858.7 (-59.9%) |
| Long 停留 120 s | 686.6* | 587.2 | 未计* | 87.4 | -744.0 (-55.9%) |
| Long 停留 210 s | 703.3* | 607.3 | 未计* | 84.0 | -723.9 (-54.4%) |
| Long 停留 240 s | 406.2* | 308.5 | 未计* | 85.7 | **-1022.7 (-76.8%)** |
| Long 停留 300 s | 448.7* | 343.0 | 未计* | 93.7 | **-988.2 (-74.2%)** |
| 切 Short 2 s / 5 s | 455.1* / 456.8* | 347.0 / 348.3 | 未计* | 95.9 / 96.4 | — |

\* 候选 run 的 WebKit GPU 进程在滚动早期换了 PID：open 时记录的 owned GPU PID 退出，新 GPU PID（实测 55097，停留时 RSS 约 34 MiB；清理阶段又见新 GPU 87963）不在固定 `owned_pids` 内，因此 `by_role_mib` 没有 `webkit_gpu`，整树列是**不含 GPU 的下界**。为给出保守整树对照，下表把基线 GPU 高态上限 511.1 MiB 加到候选整树上（候选停留期实测新 GPU 为低 RSS，这个加法只会高估候选）：

| 阶段 | 基线整树 | 候选整树下界 | 候选 + 最坏 GPU 511.1 | 保守整树降幅 |
|---|---:|---:|---:|---:|
| +30 页峰值 | 2029.92 | 716.71 | 1227.81 | **-802.11 (-39.5%)** |
| 滚后静置 | 1548.32 | 639.61 | 1150.71 | -397.61 (-25.7%) |
| Long 0 s | 1548.2 | 670.8 | 1181.9 | -366.3 (-23.7%) |
| Long 300 s | 1459.78 | 448.75 | 959.85 | -499.93 (-34.2%) |

无论 WC 单独看还是整树保守看，都超过“≥15% 且绝对 ≥300 MiB”的保留门槛；峰值 WC 最大值为 630.1（+20 页），相比基线峰值 1433.6 降 **803.5 MiB / 56.1%**。候选停留 60→210 s WC 缓升 574.9→607.3 MiB（慢速增长），240 s 回落到 308.5 MiB，300 s 343.0 MiB，仍远低于基线 1331–1434 MiB。GPU 高态在滚动检查点仍存在（H3/H3c 同二进制实测 ~500 MiB），候选长停留期未计到高态；本改动只宣称 WebContent / 整树的下降，不宣称稳定阻止 GPU 高态。

### 驱动与交互（候选 run）

- 30/30 旧历史页，游标 `Some(9981)` → `Some(9401)`，0 errors。候选 run 用了 48 batches、144.27 s（基线 40 batches、98.36 s）；H3/H3c lab run 都是 39 batches / 94 s 左右，因此这次慢更可能来自 GPU 进程换 PID / 当次调度，而不是 containment 必然后果；这是尚未完全解释的波动。
- AX：open `Answer 10000` true（0.059 s）；最终 Long `Answer 10000` true、Short `Answer 4` true（0.036 s）、侧栏 Long/Short 都 true；`history_summary` 记录 Long 35 次请求 / 30 个旧页 / 2 次 Short 请求。
- 清理：`futureos_pids_after=[25332]`，用户主进程存活；但 `user_webkit_still_alive=false`、`new_webkit_pids_remaining=[87963]`：WebKit 在测量/清理期间自己换过进程，旧脚本的固定 before-PID 判定因此为 false，且清理后新 GPU 进程 87963 仍在（`lsof`/进程时间显示为 WebKit XPC；未再杀以免影响用户 App）。后续实验最好把清理范围缩小到本次 app 的 PID/进程组并允许 WebKit 自行退出。

## UI / 布局 / 回归

- 视觉前后对照用仓库标准截图 harness（headless Chrome 渲染真实 desktop 前端 + demo 数据，`capture-desktop thread-usage --port 5399`；为跑通临时改场景端口后已还原）：`results/ui-before.png` 与 `results/ui-after.png`（同目录 `ui-before-dir/`、`ui-after-dir/` 含 dialog 图）。两者布局、列宽、消息卡片、边框、文字均无可见变化；唯一像素差是截图时刻跨分钟导致相对时间文本变化（`3分钟前`→`2分钟前`）。注：本机 shell 没有 Screen Recording TCC 权限，`screencapture` 与 `CGWindowListCreateImage` 都取不到显示器像素，所以真实 release 窗口用 AX 与内存轨迹验证，像素对照用仓库截图 harness。
- `contain: paint` 仅建立绘制隔离/裁剪，不设 `contain: size`，不改变布局、虚拟化高度缓存、滚动锚点逻辑或状态模型；只对带 `data-message-id` 的转录行生效（`MessageFrame`/`MessageBlock`/远端视图共用的行根包装；测试中的行也带此属性，但测试是布局结构断言）。潜在风险是行内绝对定位元素超出行 padding box 会被裁剪；现有消息内控件（复制/Fork/用量）均在行内，`thread-usage` 场景与 200 个相关测试通过。后续可补一条真实窗口 hover/焦点 ring 的视觉巡检。

## 测试与构建（TESTS_RUN）

在候选 worktree 上执行：

- `cd desktop && npm run stylelint` → rc 0（全部 `src/**/*.css`）。
- `cd desktop && npm run lint` → rc 0：ESLint 0 errors（10 条既有 warning，位于未改动的 `choiceAnswer.test.ts` / `liveRunProjection.ts` / `AppFrame.tsx` / `LiteAppFrame.tsx`）+ `tsc --noEmit` rc 0。
- `cd desktop && npm run build` → rc 0，3.40 s，产出生产 `dist`，`Production streaming Markdown worker: DOM-free startup, incremental table parsing and finalization passed.`
- `cargo build --release -p futureos --features custom-protocol -j 12` → rc 0，1m16s（仅用于把新 dist 嵌入隔离测量二进制，Rust 源码无 diff）。
- 相关 Vitest（11 个文件 / 200 个 tests 全部通过，1.65 s）：`MessageList.test.tsx`、`MessageList.virtual.test.tsx`、`MessageBlock.behaviour.test.tsx`、`MessageBlock.states.test.tsx`、`AgentThread.test.tsx`、`AgentThread.chrome.test.tsx`、`AgentThread.questionNav.test.tsx`、`useStickyAutoScrollHook.test.ts`、`virtualMessageList.test.ts`、`rendererRecycle.test.ts`、`useRendererRecycle.test.tsx`。覆盖虚拟化滚动窗口/高度缓存/sticky 锚点、消息行渲染、审批/草稿/历史入口、B1 触发逻辑。日志：`results/stylelint.log`、`results/eslint-tsc.log`、`results/frontend-build-candidate.log`、`results/vitest.log`。

## 被拒绝 / 未采用

- 移除转录内所有 `will-change`（H1）：无可靠收益，且可能破坏 copy/fork 按钮在 WKWebView 的 stale-paint 规避，不保留。
- 去掉 composer 的 `backdrop-blur`（H2）：对 WC/GPU 均无收益，不保留。
- 只在滚动容器加 containment（H3a）、只加 layout containment（H3b）：均无效，不保留。
- `content-visibility:auto` / 降低 `bufferScreens` / 改 WKWebView 配置：未测，因 `contain:paint` 单条已超过保留门槛且改动最小、不动 TS/虚拟化逻辑，按“最小改动”停止追加候选（至多 3 个优先假设：图层/will-change、backdrop-filter、行 containment；共 7 次隔离测量）。
- 不修改公开协议、不改 Rust/TS 产品代码、不推送、不合并。

## 不确定性与后续检查

1. 候选 run GPU owned-PID 换进程导致整树未含 GPU；结论用了“WC 直接 + 整树加最坏 GPU”双重口径，仍超过门槛。若后续要让整树精确，应让采样器在滚动中重新发现本 app 的 WebKit PID（但避免把用户 FutureOS 的 WebKit 混入/清理）。
2. H3/H3c 显示 GPU 在滚动期间仍高态 ~500 MiB；本次未找到能稳定阻止 GPU 高态的 CSS 改动。B1 自动重建仍是高水位后的回收路径；`contain:paint` 与 B1 并存（本轮候选测量关闭 B1，未在同一次 run 同时验证两者交互，CSS 不触碰 recycle 逻辑，B1 单测通过）。
3. 候选滚动批次 48 vs 基线 40、耗时 144 vs 98 s，原因未定（GPU 换 PID / 当次调度 / lab run 未复现）；建议在干净机器上重复一次候选与基线的 wheel 批次/耗时，确认滚动流畅度不回退。
4. `contain:paint` 的裁剪边界只在 `thread-usage` demo 场景与单测核对；建议后续用真实 release 窗口在有 Screen Recording 权限的环境补 hover/focus ring 截图。
5. 实验脚本沿用 `measure_long_memory.terminate_app` 的“清理所有非 before WebKit PID”策略，可能触到用户 App 新建的 WebKit PID；本轮用户 `futureos` PID 25332 始终存活。后续可改为只清理本次进程树/进程组。

## 复现

```bash
cd /Users/geilige/future-os/.worktrees/tenx-graphics-memory

# 模板已缓存；否则首次会 legacy import 10k/4（约 170 s）
FUTURE_RENDERER_RECYCLE=0 python3 -u benchmark/tenx/graphics-memory/measure_graphics_memory.py \
  --label candidate-contain-full \
  --futureos-bin "$PWD/benchmark/tenx/graphics-memory/results/candidate-futureos" \
  --template-from "$PWD/benchmark/tenx/graphics-memory/tmp/template" \
  --long-trajectory 0,10,20,30,40,50,60,90,120,150,180,210,240,270,300 \
  --short-trajectory 2,5 \
  --json-out benchmark/tenx/graphics-memory/results/candidate-contain-full.json

# lab 假设筛选（临时 lab 二进制，环境变量注入 CSS；候选对照需跑无 CSS 的 lab-control）
FUTURE_RENDERER_RECYCLE=0 FUTURE_GRAPHICS_EXPERIMENT_CSS='[data-message-id]{contain:paint}' \
  python3 -u benchmark/tenx/graphics-memory/measure_graphics_memory.py \
  --label h3c-row-paint --futureos-bin "$PWD/benchmark/tenx/graphics-memory/results/lab-futureos" \
  --template-from "$PWD/benchmark/tenx/graphics-memory/tmp/template" \
  --long-trajectory 0,10,30,60 --short-trajectory 2,5 \
  --json-out benchmark/tenx/graphics-memory/results/h3c-row-paint-screen.json
```

所有二进制、JSON、日志、截图都在 `benchmark/tenx/graphics-memory/results/`（gitignored）；提交包含本 README、`.gitignore`、`measure_graphics_memory.py` 和 `desktop/src/styles/globals.css` 的 9 行改动。提交 SHA 见交接回复（README 不写自身 SHA）。
