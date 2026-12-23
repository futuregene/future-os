# FutureOS P1 内存生命周期实验：切离长会话后的应用侧释放（10k 消息，真实桌面）

本目录测量并解释：受控 10k 消息长会话在真实 `target/debug/futureos` 桌面里打开、上翻 30 个旧页、切到短会话并等待 5 分钟后，**应用侧是否仍持有可释放状态**。结论先行：

- **应用侧已经释放了长会话的 DOM / 虚拟列表 / Markdown worker / local-process 缓存**；切离 300 s 后仅保留两个有界缓存：
  - D1 `threadMessageCache`：2 个快照，共 **994,924 B（0.949 MiB）**，上限 16 MiB；长会话快照 620 条消息 / 987,188 B（单快照上限 4 MiB 的 23.5%）。
  - `parseFutureMarkdown` LRU：512 项 / **794,516 B（0.758 MiB）**，上限 512 项 / 8 MiB（9.5%）。
  - `localProcessCache`：0 项；`workersLive`：0；DOM：447 个节点、4 个消息行、`virtualized=false`。
- 以上合计约 **1.70 MiB**，只占整树 300 s 足迹 1066.7 MiB 的 **0.16%**，也远小于基线 5 分钟足迹 1845.6 MiB 的 0.09%。
- 切离后仍保留的大头在 **WebKit 渲染/分配器侧与 GPU**：本样本 300 s 时 WebContent 436.0 MiB（比 open 323.8 高 112.2 MiB，5 分钟内未归还）、GPU 491.8 MiB；已发布基线（原生滚轮）同一口径下 WebContent 仍 1433.6 MiB，`owned unmapped (graphics)` 1126–1229 MiB 已被 swap 但物理足迹仍计入，`WebKit Malloc` resident 363–517 MiB。
- 因此 **不改产品代码**；在现有应用层清理任何缓存最多回收 <1 MiB，无法改变 WebKit 分配器/图形页高水位，且会削弱 D1/D2 快速回切复用。最小清理修复不成立，建议走渲染进程生命周期实验（WebView 重建/reload）与生产包复测，见下文。

## 环境与受控夹具

- 测量日期：2026-12-21 UTC 16:17–16:25（CST 00:17–00:25），单样本完整轨迹 ≈ 7 分 48 秒（sample `duration_sec=467.85`，wrapper 含前后处理 479.72 s）。
- 机器：macOS 26.6.2（Darwin 25.6.0）arm64，32 核 / 96 GiB。
- 二进制：`/Users/geilige/future-os/target/debug/futureos`，sha256 `7ef5d1c676cb283b0b5970c0268b7660a6f1a24300c5bc7d9640d0417b65383a`（与 m2 基线同一二进制）。
- 工作树/分支：`.worktrees/tenx-lifecycle`，`perf/tenx-lifecycle`（未推送、未合并）。
- 夹具：向隔离 `FUTURE_HOME/agent/sessions/` 写入同一合成 legacy JSONL，再让真实桌面导入（本轮复用同一夹具导入完成的模板，模板计数与 m2 基线一致：`sessions=2`、`entries=10006`、`runs=5002`、`threads=3`；长会话 `Long Session` 10,000 条消息，短会话 `Short Session` 4 条消息）。
- 隔离方式与 m2 完全相同：独立临时 `HOME`/`FUTURE_HOME`、随机 agent gRPC 端口、`FUTURE_DESKTOP_AGENT_MODE=bind`、真实桌面 + Vite dev server（脚本启动/关闭）、只终止本次启动的进程组；用户正在运行的 FutureOS（PID 25332）及其既有 WebKit PID `25380,25381,25382,68339,75978,75979,90581,90582,90583` 未被触碰。
- 阶段/口径与 m2 一致：**open**（点开 Long Session，历史传输静默 3 s 后静置 5 s，连续 3 次 `vmmap` 中位数）；**scroll**（上翻直到新增 30 个带非空 `before` 游标的旧页请求，完成后静置 3 s）；**close**（切到 Short Session，按 0/10/30/60/120/180/240/300 s 采样整棵进程树 physical footprint；300 s 连续 3 次并做持有者 profile）。

### 交互方式的兼容性说明

m2 基线使用 `ax_helper` 的原生 CGEvent 滚轮（依赖窗口位于前台且屏幕未锁定）。本轮运行期间 macOS 前台焦点被用户 Chrome 抢走、且出现过锁屏，AX 滚轮在 30 分钟后卡在 18 页；因此新增了**页内驱动**（`--inpage-driver`）：由探针页面接收命令，对真实 `[data-chat-scroll]` 容器逐帧（每档 600 px、20 档、每帧一次 `requestAnimationFrame`）执行 `scrollBy`/合成 `wheel` 事件，点击仍是真实侧栏按钮（`button[aria-label="Long Session"/"Short Session"]`）。它驱动同一真实 WebView、同一产品代码路径和同一阶段定义，但滚动节奏不等同于原生滚轮：

- 本样本 scroll 阶段仅到 WebContent 325.8 MiB / 整树 970.4 MiB（GPU 已到 494.6 MiB）；m2 原生滚轮 scroll 样本为 WebContent 1433.6–1536.0 / 整树 1604.9–1721.1 MiB。合成滚动没有原生惯性/overscroll 作用于已滚动页面的连续绘制，图形页高水位明显更低，**因此本样本不替代 m2 的绝对基线，只用于验证应用侧状态**。
- 为排除单一样本/滚动细节影响，另跑过一次同步 burst 版页内滚动（同一 fixture/阶段/二进制，`scrollUp` 在同一任务内连续 `scrollBy`）：open 472.6、scroll 492.4、close 300 s **998.2 MiB**（WebContent 356.8、GPU 489.2），应用侧缓存同样 ~1.7 MiB（threadCache 990,060 B、parseCache 794,592 B、DOM 421、localProcess 0）。两次页内样本的整树差异（998 vs 1067 MiB）几乎全在 WebContent 与 GPU 波动，应用侧缓存没有随滚动巨大变化。

## 探针与复现

本目录新增（均为测量工具，不改产品源码）：

- `probe.vite.config.ts`：复用 `desktop/vite.config.ts`，仅在 `index.html` 注入一个小探针并把 `threadMessageCache`、`parseFutureMarkdown` 的 `parseCache`、`localProcess.ts` 的 `cache` 统计挂到 `globalThis.__tenx*Stats`；每 500 ms 通过 `sendBeacon` 采集 DOM 节点数、`[data-message-id]` 行数、`[data-virtual-group]` 数、`[data-virtualized]`、滚动位置、Worker 创建/存活与 URL、缓存计数/字节、页面可见性/焦点、rAF tick；同时提供 `/next` 命令通道（`hasText`/`clickText`/`scrollUp`/`snapshot`）。
- `measure_lifecycle.py`：包装 `benchmark/tenx/long-memory/measure_long_memory.py`，提供本地探针收集器（`/probe`、`/next`、`/cmd-result`），把 `start_vite` 换为探针 Vite 配置，可选 `--inpage-driver` 和 `--template-from`，最后将 measurement JSON 的每个阶段 epoch 与最近探针样本对齐输出 `--probe-out`。`TENX_PROBE_DEBUG=1` 时可在日志中观察实时探针样本。
- `package.json`：`{"type":"module"}`，使 Node 能直接导入 `desktop/vite.config.ts`。

复现命令（在 `.worktrees/tenx-lifecycle` 下；不传 `--template-from` 时会先走约 183 s 的 legacy 导入）：

```bash
python3 benchmark/tenx/lifecycle/measure_lifecycle.py \
  --inpage-driver \
  --messages 10000 --short-messages 4 --samples 1 --skip-fresh \
  --scroll-pages 30 --trajectory 0,10,30,60,120,180,240,300 \
  --json-out /tmp/tenx-lifecycle.json \
  --probe-out /tmp/tenx-lifecycle-probe.json
```

本轮实际运行额外传了 `--template-from <已完成导入的模板目录>`，`template.counts` 读回仍为 `sessions=2, entries=10006, runs=5002, threads=3`。

## LIFECYCLE_VERIFIED：实测结果

### 1. 分阶段整树 physical footprint（MiB）

| 阶段 | 整树 | 主进程 | watchdog | GPU | Networking | WebContent |
|---|---:|---:|---:|---:|---:|---:|
| open | 503.101 | 124.0 | 7.001 | 22.8 | 25.5 | 323.8 |
| scroll（新增 30 旧页） | 970.401 | 117.8 | 7.001 | 494.6 | 25.2 | 325.8 |
| close 0 s | 1110.201 | 119.8 | 7.001 | 497.0 | 25.2 | 461.2 |
| close 10 s | 973.501 | 119.8 | 7.001 | 496.7 | 25.0 | 325.0 |
| close 30 s | 971.601 | 120.0 | 7.001 | 496.7 | 24.9 | 323.0 |
| close 60 s | 972.501 | 120.0 | 7.001 | 496.8 | 24.9 | 323.8 |
| close 120 s | 964.401 | 114.0 | 7.001 | 496.5 | 24.9 | 322.0 |
| close 180 s | 1082.001 | 119.3 | 7.001 | 498.7 | 25.5 | 431.5 |
| close 240 s | 1059.201 | 106.3 | 7.001 | 491.8 | 25.5 | 428.6 |
| **close 300 s** | **1066.701** | **106.3** | **7.001** | **491.8** | **25.6** | **436.0** |

- 滚动：`achieved_new_pages=30`、`batches=51`、`scroll_elapsed_sec=128.26`、`scroll_errors=[]`，`older_before=0 → older_after=30`，旧页游标 `Some(9981)…Some(9401)`；500 ms 探针样本 892 个，`probeError`/`probeRejection` 0 个。
- 阶段对齐：open/scroll 探针样本与 footprint 采样 epoch 差 0.010/0.013 s；close 8 个轨迹点探针对齐差 0.012–0.046 s。
- 主进程全程 106.3–124.0 MiB，无增长；GPU 在 scroll 后保持约 492–499 MiB；WebContent 在 close 后 0 s 为 461.2，10–120 s 回落到 322–325，180–300 s 又为 428–436 MiB，**5 分钟内没有继续下降**。

### 2. 切离 300 s 时应用侧持有状态（探针直读）

| 项目 | scroll 完成时 | close 300 s | 说明 |
|---|---:|---:|---|
| DOM 节点总数（`*`） | 566 | **447** | 回到短会话外壳；Long Session DOM 已卸载 |
| `[data-message-id]` 行 | 8 | **4** | 只剩 Short Session 的 4 条消息 |
| `[data-virtual-group]` / `virtualized` | 4 / true | **0 / false** | 虚拟列表状态随 AgentThread unmount 消失 |
| `workersLive`（Markdown worker） | 0 | **0** | Long Session 的 streaming worker 已 terminate；本轮短会话也未留存活 worker |
| `localProcessCache` | 0 | **0** | `forgetLocalProcesses` 生效 |
| `threadMessageCache` | 1 快照 / 987,188 B | **2 快照 / 994,924 B** | 长会话 620 条 987,188 B + 短会话 4 条 7,736 B；预算 16 MiB/12 线程/单快照 4 MiB，占用 5.9% |
| `parseCache`（Markdown LRU） | 512 项 / 794,716 B | **512 项 / 794,516 B** | 预算 512 项/8 MiB，占用 9.5%；切线程不主动清空，但受 LRU 限制 |
| `performance.memory` JS 堆 | null | null | macOS WKWebView 不暴露 `performance.memory`，需靠 WebKit Inspector 另测 |

探针观察到的释放路径（与静态代码一致）：`AppShell` 的 `<AgentThread key={activeThread?.id}>` 在切线程时卸载旧线程；`MessageList`/虚拟列表组件卸载使 DOM 行和虚拟高度缓存消失；`useStreamingMarkdownBlocks` 的卸载 effect `worker.terminate()`；`AgentThread` 卸载清理 `localProcess` 缓存；`useThreadMessages` 只向有界 `threadMessageCache` 写入快照；`parseFutureMarkdown` 全局 LRU 上界 512 项/8 MiB。

## BASELINE_MEASURED：与已发布 m2 基线的对照

m2 已发布基线（`benchmark/tenx/long-memory/README.md`，2 样本中位数）：整树 open 533.125 / scroll 1663.025 / close 300 s **1845.625 MiB**；`futureos` 主进程 114–124 MiB；WebContent 300 s 仍为 **1433.6 MiB**，其中 `owned unmapped (graphics)` resident 从 1126–1229 降到 144–154 MiB、但 swapped 升到 1126–1229 MiB（physical footprint 仍计入），`WebKit Malloc` resident 363–517 MiB / dirty 168–199 MiB；GPU 在约 30 与 489–503 MiB 之间振荡（300 s 样本 1 为 30.6、样本 2 为 498.0）。

本样本 300 s 的 WebContent `vmmap` 持有者（`holders` 单次快照）：footprint 437.5 MiB、peak 752.8 MiB、RSS 754.0 MiB；按 resident 排序前几项为 `WebKit Malloc` 634.2 MiB resident / 301.4 MiB dirty / 22.4 MiB swapped（virtual 5222.4 MiB，37 regions），`owned unmapped (graphics)` 146.6 resident / 79.0 dirty / 0.188 swapped，`JS JIT generated code` 18.0 MiB，`JS VM Gigacage` 1.97 MiB。即即使页内滚动只制造了较低图形高水位，**WebContent 的主要持有者仍是 WebKit Malloc 与图形页，而不是 JS 堆**。

两者对照的结论一致：

1. 主进程稳定在 ~106–124 MiB，不是长会话内存大头；
2. 应用侧可见缓存合计 ≤1.70 MiB，无法解释切离后数百 MiB～1.4 GiB 的保留；
3. WebContent 与 GPU 的保留量随 WebKit 绘制/合成与 allocator 行为大幅波动（本样本 436/492 MiB；m2 原生滚动 1433.6/30.6–498 MiB），切离 5 分钟都不归还；
4. 两样本的整树差（1066.7 vs 1845.6 MiB）几乎全部来自 WebContent 图形/分配器与 GPU 振荡，而不是应用对象。

## FIX_VERIFIED：是否需要改产品代码

**结论：不改产品代码，本项以证据验收（no product fix warranted）。**

- 应用侧在切离时已经把可释放的状态都释放了；剩下的 ~1.70 MiB 是 D1/D2 有意保留且有上限的缓存（总计占 16 MiB + 8 MiB 预算的 7% 左右），清空它们最多省 0.94 + 0.76 MiB，对 1.43 GiB WebContent 高水位和 300 s 整树足迹无可见影响。
- WebContent 的 `WebKit Malloc`/图形页高水位和 GPU 合成缓存由 WebKit/OS 持有，应用没有可靠、低风险、能强制归还这些页的 API；硬改产品路径风险大于收益，且可能破坏草稿、任务、审批、后台运行、分页与滚动定位。

### 已评估并驳回的低风险清理方案

| 方案 | 预估收益 | 驳回/保留原因 |
|---|---:|---|
| 切离时清空 `threadMessageCache` 长会话快照 | 0.94 MiB | D1 快照就是为快速回切设计；清空只省 <1 MiB，还要冷读历史 |
| 切离时清空 `parseFutureMarkdown` LRU | 0.76 MiB | 已有 512 项/8 MiB 上界；清空会丢失回切时已解析块与校验复用，收益可忽略 |
| 切离时强制重置虚拟列表/滚动缓存 | 0（随 unmount 已清） | 探针显示 virtualGroups=0、virtualized=false，已释放 |
| 强制 `worker.terminate()` | 0（已 terminate） | 本轮 close 300 s `workersLive=0`；即使 burst 样本中短会话一度有 1 个 worker，也随当前线程挂载，属单线程小对象 |
| 切线程时 `location.reload()` / 重建 WebView | 潜在 100 MiB–1.4 GiB | 可回收 WebKit 进程/图形页，但会丢前端状态（草稿、审批、后台运行流、滚动定位、D4/D6 状态）， должны另做架构实验而非本轮最小清理 |

## 真实原因判断与架构建议

真实原因：**WebContent 的 WebKit Malloc/图形页高水位 + GPU 合成缓存保留**，而非应用侧对象泄漏。切离后应用侧可释放状态（旧线程 DOM、虚拟列表、worker、local process、已越界缓存）均已释放，有界缓存只有 ~1.70 MiB；主进程持平；WebContent/GPU 的保留量由观看过多少渲染内容与 WebKit 分配器行为决定，切离 5 分钟不归还。

下一步建议（按优先级）：

1. **WebView 生命周期实验**：在隔离样本中对比“切离后保留 WebView”与“切离后重建/reload WKWebView（应用状态保存在 store、进入短会话前完成水合）/释放窗口”。用同一夹具与 0/10/30/60/120/180/240/300 s 轨迹测 WebContent `owned unmapped (graphics)`、`WebKit Malloc` 与 GPU；同时验证草稿、审批、后台运行、任务、分页和滚动位置恢复。目标看能否把 5 分钟整树从 1.0–1.8 GiB 压到 0.5 GiB 以下；若目标要 10%（~180 MiB），可能需 Path C 轻量客户端。
2. **WebKit Inspector 对照**：本探针拿不到 `performance.memory`/JS 堆与 GC 状态；用 WKWebView remote inspector 在切离后强制 GC 并记录 JS 堆、DOM 树节点与层数量，区分“存活 JS/DOM 对象”和“已释放未归还的分配器页”；同时测长会话二次打开（冷重开）成本。
3. **生产包与 dev server 对比**：m2 的 fresh-loaded GPU/WebContent 已达 613.6/293.6 MiB（整树 1042.6 MiB），本样本 open 也有 503.1 MiB；dev Vite 模块/源映射与 GPU 合成缓存影响底座。应在打包后的 release GUI 上用同一夹具复测 open/scroll/final，判断底座和图形高水位是否随构建方式变化。
4. **GPU 单独归因**：给 WebKit GPU 做 `vmmap` 持有者采样，解释 30 ↔ 490–500 MiB 振荡及 300 s 时长期维持 ~492 MiB 的原因（本样本 GPU 在 300 s 为 491.8 MiB，占整树 46%），决定是否把它计入可回收预算。
5. **滚动驱动保真度**：若要把页内驱动与原生 AX 滚轮严格对齐，可在屏幕解锁/焦点稳定的窗口期用原生 CGEvent 滚轮复测同一探针样本；已有 m2 原生样本与本轮页内样本均指向同一结论。

## 不确定性与限制

- 探针样本为 1 个（m2 基线为 2 个）：页内驱动 + 10k 夹具的完整 300 s 轨迹运行约 8 分钟，本轮受 macOS 前台焦点/锁屏干扰改用页内驱动；另有一次同步 burst 页内样本（998.2 MiB final、应用侧 ~1.7 MiB、DOM 421）作为交叉检查，但两者滚动节奏都不等同原生 CGEvent 滚轮，故绝对 footprint 不直接与 m2 的 1663/1845 MiB 等值替换。
- 本样本 WebContent final 436.0 MiB，比 m2 的 1433.6 MiB 低约 1 GiB，原因判断是合成滚动未产生原生滚轮下的图形页高水位；应用侧状态在两样本都只有 ~1.7 MiB，结论方向不受影响，但“WebKit 图形高水位”的规模证据以 m2 的 `vmmap` 持有者表为主。
- burst 样本曾出现 close 300 s `workersLive=1`（短会话打开时创建的 worker，age 308.9 s）；本轮 rAF 样本 close 全程 `workersLive=0`。两者都远小于 1.7 MiB 缓存量级；是否为短会话最后一轮短暂 streaming 状态导致，需另查（未改产品代码）。
- `performance.memory` 在 WKWebView 中为 `null`，无法直接读取 JS 堆；`vmmap` 的 region/zone 只能证明 OS 层持有者，不能区分 WebKit 内部存活对象与分配器保留页。

## TESTS_RUN

- `node benchmark/tenx/verify.mjs benchmark`：`6 passed (6)` 文件 / `33 passed (33)` 测试，20.9 s，rc=0（D1–D6 独立验证）。
- `cd desktop && npx vitest run src/features/agent src/features/markdown src/components/layout/AppShell.test.tsx`：`144 passed (144)` 文件 / `2188 passed (2188)` 测试，7.36 s，rc=0。
- `cd desktop && npx tsc --noEmit`：rc=0，无输出。
- `python3 -m py_compile benchmark/tenx/lifecycle/measure_lifecycle.py`：通过。
- 未修改任何产品源码，故未改动的 desktop eslint 不适用；本轮改动仅 `benchmark/tenx/lifecycle/`。

## 验收标记

- LIFECYCLE_VERIFIED — 真实桌面页内驱动 + 探针同口径测得切离 300 s 应用侧状态仅 ~1.70 MiB，生命周期释放路径成立。
- BASELINE_MEASURED — 对照 m2 已发布基线（533.125 / 1663.025 / 1845.625 MiB）并记录本轮同口径样本（503.101 / 970.401 / 1066.701 MiB）与 vmmap 持有者。
- FIX_VERIFIED — 证据成立且改动低风险，结论为无需改产品代码（证据验收）；已评估驳回项与后续架构实验见上文。
- NO_REGRESSION — 未修改产品源码；`benchmark/tenx/verify.mjs benchmark` 与 desktop vitest、tsc 全部通过。
- TESTS_RUN — benchmark verify 33/33、desktop vitest 2188/2188、`tsc --noEmit`、`py_compile`。
- COMMIT_RECORDED — 本地分支 `perf/tenx-lifecycle` 提交 `perf(benchmark): measure long-session memory lifecycle with probe`（仅本地，未推送、未合并；SHA 由交接回复给出）。
