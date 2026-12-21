# WebView / 渲染进程重建生命周期实验（benchmark/tenx/webview-reset）

本目录在隔离的真实 `futureos` 桌面里，用既有 10k/4 消息夹具复现“打开 Long Session → 上翻 30 个旧页 → 切到 Short Session”，随后对比三种生命周期动作是否能把 **WebContent / GPU / 整棵进程树** 的 physical footprint 回收下来，并验证页面可用性与当前会话恢复：

- **A：页面 reload** — 页内探针执行真实 `location.reload()`，**同一 WebContent PID、同一 main/GPU 进程**，只重建 JS 上下文与 DOM。
- **B1：替换 WebContent 进程** — `SIGKILL` 该隔离应用的 WebContent，由 WebKit/Tauri 自动拉起新 WebContent，**同一 main/GPU 进程**。
- **B2：整应用重启** — 终止隔离应用进程树后用同一二进制、同一 `FUTURE_HOME` 重启，**全部进程新建**（新 main/watchdog/GPU/Networking/WebContent）。

只新增 `benchmark/tenx/webview-reset/` 下的测量工具与报告，未修改产品源码；未推送、未合并、未触碰主工作区或用户正在运行的 FutureOS/Agent。

## 结论先行

本轮结果是一个明确的**阴性/混合结果**：在本次 dev 构建 + 页内 rAF 滚轮样本里，**reload 不释放内存，替换 WebContent 也只在最初 5–60 s 短暂降低 WebContent，整应用重启反而更高**；三种动作在 300 s 时都没有比原切离基线（545.1 MiB）回收整树足迹。

| 机制 | 300 s 整树 MiB | WebContent | GPU | main | 相对原切离 300 s（545.1） | 页面恢复/可用性 |
|---|---:|---:|---:|---:|---:|---|
| 原切离基线（不动作） | **545.1** | 364.8 | 29.7 | 116.6 | — | Short 正常，4 行，可点击 |
| A `location.reload()`（同 PID 3027） | **1072.6** | 432.6 | 494.7 | 110.7 | **+527.5 MiB（+96.8%）** | 2.29 s 就绪，Short 恢复，点击可用 |
| B1 替换 WebContent（3027→31846，同 main/GPU） | **1027.3** | 397.1 | 490.3 | 109.0 | **+482.2 MiB（+88.4%）** | 自动恢复，2.41 s 就绪，Short 可用 |
| B2 整应用重启（全部新 PID） | **1148.5** | 393.8 | 618.0 | 104.8 | **+603.4 MiB（+110.7%）** | 2.86 s 就绪，Short 从 `last_opened_at` 恢复，点击可用 |

关键观察：

1. **基线 GPU 是双态振荡的**：不动作的 300 s 轨迹里 GPU 在 28.9–29.8 与 488.5–489.2 MiB 两态间跳变，整树随之在 513.5–1023.6 MiB 间变化；300 s 恰好落在低 GPU 态（545.1）。即使与基线高 GPU 态（240 s 1023.6 MiB）相比，B1 300 s（1027.3）也只差 +3.7 MiB（几乎持平），A 仍高 +49.0 MiB，B2 高 +124.9 MiB。**不能把基线低 GPU 单点当成唯一参照**，下文列出完整轨迹。
2. **A 页面 reload 不回收 WebContent**：WebContent PID 3027 不变，300 s WebContent 从基线 364.8 变为 432.6 MiB（+67.8）；`vmmap` 中 WebKit Malloc resident 从 168.6 增至 606.4 MiB。JS 侧缓存确实被清掉（`threadMessageCache` 2 快照/990,060 B → 1 快照/7,156 B；Markdown LRU 512 项/794,592 B → 3 项/4,472 B），但进程 footprint 不降反升，并伴随 GPU 进入 494.7 MiB 高态。
3. **B1 替换 WebContent 只在早期短暂下降**：新 PID 31846 在 10 s/30 s 时 WebContent 降到 296.5/293.1 MiB（比基线 300 s 低约 68–72 MiB），但 120 s 回升到 406.0、300 s 为 397.1 MiB（仍比基线 364.8 高 +32.3）；GPU 始终是原 PID 3023 的约 490–500 MiB 高态，**替换 WebContent 不会重置 GPU**。稳定后整树 1027.3 MiB，和基线高 GPU 态几乎一样，回到起点而非回收。
4. **B2 整应用重启没有降低整树**：全部进程新建，WebContent 也回到约 394 MiB，但新 GPU 进程 40826 从 0 到 300 s 一直保持 613.6–621.6 MiB 高态（fresh-loaded 同类现象）；叠加 Short 页面的约 394 MiB WebContent，300 s 整树 1148.5 MiB，甚至比本轮 fresh-loaded 基线 961.7 高 +186.8 MiB。只有 main 降到 104.8 MiB（省约 12 MiB）。
5. **页面与当前会话恢复在所有机制下都成立**：A/B1/B2 都恢复到 Short Session（4 个消息行、`Question 1` 标记存在、`hasShortQuestion1=true`），早/晚点击 Short 和最终切 Long→Short 都成功；就绪时间 2.29 / 2.41 / 2.86 s（B2 中窗口 0.56 s）。但前端 JS 堆/DOM/已加载 30 个旧页等状态会重建，详见“前端状态丢失”一节。
6. **为什么“没得回收”**：新 WebContent（B1/PID 31846）和整应用重启后的新 WebContent（B2/PID 40828）渲染同一个 Short 页面，稳定 footprint 都是 **~394–397 MiB**（`WebKit Malloc` 约 460/447 MiB resident + `owned unmapped (graphics)` 185.1 MiB），高于原基线 364.8；fresh 空页面的 WebContent 仅 222.0 MiB。这说明本轮基线的 WebContent 并不是“Long Session 留下的 1 GiB 垃圾”，而是 Short 页面在当前 dev WebKit 里本身就要 ~394–397 MiB；主要可波动项反而是 GPU（30↔490，或整应用重启后的 ~618）。
7. **结论适用范围**：这是 1 个样本、`target/debug/futureos` + Vite dev、页内合成 rAF 滚轮驱动的结果；没有重现 m2 原生 CGEvent 滚轮下的 1.4 GiB WebContent 高水位（m2 close 300 s 1845.6 MiB）。因此**不能外推为“生产 release / 原生滚轮高水位下重建也无效”**；但在当前可复现的低基线场景里，无条件在切线程时 reload / 换 WebContent / 重启应用都不划算，应先用原生滚轮与 release 包复测高水位场景，再决定是否做阈值触发的生命周期重建。

## 环境、夹具与隔离

- 分支/基线：`perf/tenx-webview-reset`，工作树 `/Users/geilige/future-os/.worktrees/tenx-webview-reset`，起始提交 `8c376f9be`。
- 二进制：`/Users/geilige/future-os/target/debug/futureos`，sha256 `7ef5d1c676cb283b0b5970c0268b7660a6f1a24300c5bc7d9640d0417b65383a`（与 lifecycle r1 / m2 同一二进制）。
- 日期：2026-12-22（本地 01:16–01:44）；macOS 26.6.2（25G83），arm64，Apple M3 Ultra，3840×2160 显示。
- 夹具：向隔离 `FUTURE_HOME/agent/sessions/` 写入同一合成 legacy JSONL，由真实桌面导入；本轮重新 seed 耗时 176.66 s。导入后计数：`sessions=2`、`entries=10006`、`runs=5002`、`threads=3`；`Long Session` 10,000 条消息，`Short Session` 4 条消息（原始 5 条含 session_info），标题 `Long Session` / `Short Session`。
- 隔离：独立临时 `HOME`/`FUTURE_HOME`、随机 agent gRPC 端口、`FUTURE_DESKTOP_AGENT_MODE=bind`、真实桌面 + 本脚本启动的 Vite 5173（加载 `benchmark/tenx/webview-reset/probe.vite.config.ts`）；只终止本次启动的进程组。运行前后用户正在运行的 FutureOS（PID 25332）及其既有 WebKit PID `25380,25381,25382,68339,75978,75979,90581,90582,90583` 未被触碰；清理字段确认本次新 WebKit 残留为 `[]`。
- 运行环境注意：首次 smoke 期间显示屏锁屏导致 `document.hidden=true`、rAF 冻结；正式运行前先解锁屏幕（space）并用 `caffeinate -d -u` 保持唤醒，正式 r1 全程 `document.hidden=false`、probe 正常。解锁后前台为隔离 `futureos`，未操作其他应用内容。
- 驱动与阶段口径与 lifecycle r1 基本一致，但滚动是页内驱动（探针命令对 `[data-chat-scroll]` 每帧 `scrollBy`/合成 `wheel`），**不是** m2 的原生 CGEvent 滚轮：
  - `open`：AX 点击 Long Session，等待历史静默 3 s 再静置 5 s，3 次 `vmmap` 中位数；
  - `scroll`：循环执行 20×600 px 页内滚动，直到新增 30 个带非空 `before` 游标的旧历史请求（本轮 59 批 / 156.8 s / 0 次滚动错误，请求数 1→31，旧页 0→30）；
  - `close_baseline`：AX 点击 Short Session，等待历史静默 1 s，再在 0/10/30/60/120/180/240/300 s 采样整棵进程树（ps 300 s 连续 3 次并做 vmmap 持有者 profile）；
  - `reload` / `webcontent_replace` / `app_relaunch`：均按 0/5/10/30/60/120/180/240/300 s 采样，300 s 连续 3 次并带 `vmmap` holders；每个点用探针 `snapshot` 命令核对当前页面状态（5 s 超时，全部成功，`probe_errors=0`、`probe_rejections=0`）。

## 基线对照（本轮及已发布值）

| 基线（MiB physical footprint） | 整树 | main | WebContent | GPU | 说明 |
|---|---:|---:|---:|---:|---|
| 本轮 fresh-loaded（空隔离数据，同脚本） | **961.7** | 99.8 | 222.0 | 614.3 | Networking 18.6、watchdog 7.0；GPU 高一态使 fresh 整树反而高 |
| 本轮 `open`（Long Session） | **458.6** | 119.3 | 285.3 | 21.6 | Networking 25.4、watchdog 7.0 |
| 本轮 `scroll`（新增 30 旧页后） | **509.4** | 105.5 | 340.9 | 29.0 | Networking 27.0、watchdog 7.0；页内 rAF 驱动未制造 m2 的图形高水位 |
| 本轮原切离基线 300 s | **545.1** | 116.6 | 364.8 | 29.7 | Networking 27.0、watchdog 7.0；轨迹范围 513.5–1023.6 |
| 已发布 m2 `fresh-loaded`（long-memory/README） | 1042.601 | — | 293.6 | 613.6 | 同为等待 UI + 6 s；另一路 P1 `fresh` 为 130.68（等待条件不同，仅作参考） |
| 已发布 m2 中位数 open / scroll / close 300 s | 533.125 / 1663.025 / 1845.625 | 114–124 | 308–401 / 1433.6–1536 / 1433.6 | 22–31 / 497–515 / 30.6–498 | 原生 CGEvent 滚轮；close 300 s WebContent 1433.6（graphics 换出但计入 footprint） |
| lifecycle r1（页内 rAF）open / scroll / close 300 s | 503.101 / 970.401 / 1066.701 | 106.3 | 436.0（close） | 491.8（close） | 同一二进制；应用侧缓存 ~1.70 MiB |

说明：本轮新增 fresh-loaded 961.7 与 m2 fresh-loaded 1042.601 接近（GPU 均 ~614，WebContent 222 vs 294），差异主要是运行波动/环境；但**本轮 open/scroll/close 都明显低于 m2 原生滚轮 close**（545 vs 1846），与 lifecycle r1 的非原生滚动低图形高水位一致，所以绝对数值不能替代 m2 基线，只能用于机制对比。

## 时间轨迹（整树、WebContent、GPU、main、Networking、watchdog，单位 MiB）

### 原切离基线（不动作，保持 WebView）

| offset (s) | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 587.4 | 416.8 | 29.0 | 107.3 | 27.3 | 7.0 |
| 10 | 1000.0 | 370.4 | 488.5 | 107.3 | 26.8 | 7.0 |
| 30 | 997.1 | 371.2 | 488.6 | 103.5 | 26.8 | 7.0 |
| 60 | 513.5 | 345.1 | 28.9 | 105.7 | 26.8 | 7.0 |
| 120 | 537.4 | 363.6 | 29.3 | 110.6 | 26.9 | 7.0 |
| 180 | 549.5 | 371.0 | 29.8 | 114.4 | 27.3 | 7.0 |
| 240 | 1023.6 | 389.4 | 489.2 | 111.0 | 27.0 | 7.0 |
| 300 | 545.1 | 364.8 | 29.7 | 116.6 | 27.0 | 7.0 |

### A：页内 `location.reload()`（同 WebContent PID 3027、同 main 2997、同 GPU 3023）

| offset (s) | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 726.3 | 538.5 | 29.4 | 123.1 | 28.3 | 7.0 |
| 5 | 611.4 | 424.5 | 29.1 | 123.1 | 27.7 | 7.0 |
| 10 | 1070.1 | 422.9 | 488.7 | 123.6 | 27.9 | 7.0 |
| 30 | 580.9 | 393.2 | 29.2 | 123.6 | 27.9 | 7.0 |
| 60 | 1051.0 | 415.5 | 488.4 | 112.2 | 27.9 | 7.0 |
| 120 | 1080.2 | 433.8 | 497.9 | 113.7 | 27.8 | 7.0 |
| 180 | 1095.2 | 453.0 | 497.3 | 110.1 | 27.8 | 7.0 |
| 240 | 1073.1 | 432.8 | 494.6 | 111.1 | 27.6 | 7.0 |
| 300 | 1072.6 | 432.6 | 494.7 | 110.7 | 27.6 | 7.0 |

### B1：替换 WebContent 进程（WebContent 3027→31846；main 2997、GPU 3023、Networking 3025 不变）

| offset (s) | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 1060.1 | 415.3 | 500.0 | 113.1 | 24.7 | 7.0 |
| 5 | 981.4 | 337.6 | 499.7 | 112.9 | 24.2 | 7.0 |
| 10 | 940.2 | 296.5 | 499.7 | 112.8 | 24.2 | 7.0 |
| 30 | 936.9 | 293.1 | 499.5 | 113.1 | 24.2 | 7.0 |
| 60 | 938.8 | 308.5 | 490.2 | 109.0 | 24.1 | 7.0 |
| 120 | 1040.6 | 406.0 | 494.6 | 108.9 | 24.1 | 7.0 |
| 180 | 1031.7 | 396.8 | 494.8 | 109.0 | 24.1 | 7.0 |
| 240 | 1027.1 | 396.8 | 490.2 | 109.0 | 24.1 | 7.0 |
| 300 | 1027.3 | 397.1 | 490.3 | 109.0 | 23.9 | 7.0 |

### B2：整应用重启（新 main 40815、watchdog 40823、GPU 40826、Networking 40827、WebContent 40828）

| offset (s) | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 1107.9 | 335.6 | 621.6 | 118.0 | 25.7 | 7.0 |
| 5 | 1106.7 | 335.3 | 621.4 | 117.7 | 25.3 | 7.0 |
| 10 | 1066.8 | 295.6 | 621.0 | 118.0 | 25.2 | 7.0 |
| 30 | 1045.6 | 291.0 | 620.9 | 101.7 | 25.0 | 7.0 |
| 60 | 1065.1 | 315.1 | 613.6 | 104.5 | 24.9 | 7.0 |
| 120 | 1149.2 | 396.8 | 615.8 | 104.7 | 24.9 | 7.0 |
| 180 | 1146.6 | 394.2 | 615.7 | 104.8 | 24.9 | 7.0 |
| 240 | 1148.4 | 393.9 | 617.8 | 104.8 | 24.9 | 7.0 |
| 300 | 1148.5 | 393.8 | 618.0 | 104.8 | 24.9 | 7.0 |

补充汇总：
- 相对原切离 300 s：A total +527.5 / WC +67.8 / GPU +465.0 / main −5.9；B1 +482.2 / +32.3 / +460.6 / −7.6；B2 +603.4 / +29.0 / +588.3 / −11.8 MiB。
- 轨迹范围：基线 513.5–1023.6；A 580.9–1095.2（WC 393.2–538.5，最大 WC 在 0 s 重载瞬态）；B1 936.9–1060.1（WC 293.1–415.3）；B2 1045.6–1149.2（WC 291.0–396.8）。B1/B2 的 WC 低点都在 10–30 s，120 s 后回到 ~394–406，说明新进程也有“先低后涨”的分配阶段，不能把 30 s 低点当成稳定回收。
- GPU 进程 peak 累计值：基线 GPU 625.2、A 625.2、B1 625.2（同 PID）、B2 629.1 MiB；证实 GPU 本来就有 ~618–625 MiB 的峰值能力，基线 300 s 处于低态。

### 300 s `vmmap` 持有者（MiB；3 次采样中位数）

| 进程/指标 | 基线 WC 3027 | A reload WC 3027 | B1 新 WC 31846 | B2 新 WC 40828 |
|---|---:|---:|---:|---:|
| WebContent footprint | 364.8 | 432.6 | 397.1 | 393.8 |
| `WebKit Malloc` resident / dirty / swapped | 168.6 / 142.3 / 62.0 | 606.4 / 297.0 / 21.5 | 459.9 / 293.1 / 0 | 446.8 / 290.1 / 0 |
| `owned unmapped (graphics)` resident / dirty | 130.9 / 97.2 | 146.6 / 79.1 | 185.1 / 79.1 | 185.1 / 79.1 |
| `JS JIT generated code` resident | 9.2 | 17.3 | 10.5 | 10.4 |
| `WebKit Malloc` zone resident / dirty | 180.5 / 154.1 | 628.6 / 316.0 | 474.5 / 306.8 | 461.0 / 303.6 |
| main footprint | 116.6 | 110.7 | 109.0 | 104.8 |
| main Stack dirty / swapped | 7.3 / 20.4 | 23.7 / 6.9 | 28.5 / 3.4 | 25.6 / 0 |

解读：A 把新页面的分配叠加在旧 WebContent 进程上，WebKit Malloc resident 翻了三倍多；B1/B2 的新进程回到同一套“干净的 Short 页”分配形态（WebKit Malloc ~450–460 + graphics 185.1），合计 footprint 393.8–397.1，和基线 364.8 同一量级且略高。`JS JIT` 只有 ~10 MiB，不是大头；主进程始终 105–117 MiB，不是生命周期重建的主要收益来源。注意 `vmmap` 只能证明 OS 层 region/zone 由谁持有，不能区分 WebKit 内部存活对象与分配器保留页。

## 页面可用性、当前会话恢复与探针状态

探针采集正式 sample 的页面共 4 个（collector 另有 3 个 fresh/template 引导页，不计入 sample）：

| 阶段 | pageLoadId / navType / reloadCounter | 就绪耗时 | 会话与消息 | DOM / workers | threadCache / parseCache | 可操作性 |
|---|---|---|---:|---|---|---|
| 基线（原页） | `hh2lhy8o2g-mxxjik8y` / navigate / rc=1 | 初始页 | Short：`hasShortQuestion1=true`、`hasShortMessageMarker=true`、4 行（切离前 Long 打开时 8 行、旧页 30 后为虚拟列表） | 421 / 1 | 2 快照 990,060 B（Long 620 条 982,904 B + Short 4 条 7,156 B）；parse 512 项 794,592 B | 全程 Short 可操作；300 s 状态与 0 s 一致 |
| A reload | `49cnmkr4j5u-mxxjtcut` / **reload** / **rc=2** | **2.29 s**（同 WC PID 3027→3027；GPU 3023 不变） | Short 自动恢复：4 行、`hasShortQuestion1=true`；`threadMessageCache` 只有 Short | 421→452 / 1→0 | 1 快照 7,156→7,766 B；parse 3 项 4,472 B（旧 Long 缓存消失） | 早/晚点击 Short 均 `{ok:true, via:"probe"}`；`after_click_probe` 仍 4 行、Short 标记 |
| B1 替换 WC | `tovcpufqfok-mxxk019y` / **back_forward** / **rc=3** | **2.41 s**（3027→31846；`auto_restored_without_reload=true`，**未触发**原生 Restart Webview 菜单） | Short 自动恢复：4 行、`hasShortQuestion1=true` | 448 / 0 | 1 快照 7,736 B；parse 4 项 6,008 B | 早/晚点击 Short 均 ok；300 s probe 仍 Short、4 行 |
| B2 整应用重启 | `dc4qz94ly3j-mxxk6vtu` / navigate / rc=1 | **2.86 s**（窗口 0.56 s） | Short 由 `last_opened_at` 恢复：4 行、`hasShortQuestion1=true`；日志 17:38:46.097Z 有 Short `history_transfer_requested`（limit 10） | 447 / 0 | 1 快照 7,736 B；parse 4 项 6,008 B | 早/晚点击 Short 均 ok；最终点 Long ok → 切回 Short ok；300 s probe 仍 Short、4 行 |

补充核对：

- **当前会话恢复**：A/B1/B2 的 probe 都显示 Short 的 `Question 1` 标记和 4 个 `[data-message-id]` 行；B2 的 App 日志明确记录启动时按 `last_opened_at` 请求 Short 历史。切到 Short 后 `threads.last_opened_at` 已更新（隔离 DB 中 Short 晚于 Long），因此 reload/重启能恢复 Short。探针的 `activeLabel` 为 `null`（该 UI 中 `[aria-current="true"]` 未命中侧栏标签），故用 Short 内容标记 + threadCache 键 + 日志三重确认，不依赖 `activeLabel`。
- **最终交互**：B2 后点击 Long Session，探针显示 `hasShortQuestion1=false`、6 行、`virtualized=true`、`threadCache` Long 20 条/37,304 B，桌面日志在 17:43:57.195Z 记录 Long `history_transfer_requested`；随后点击 Short 回到 4 行、Short 缓存 7,796 B（日志 17:44:01.258Z 记录 Short 请求）。脚本 JSON 的 `long_history_requests_after_relaunch=0` 是 `TailReader` 在该字段计算前未再次 poll 的计数假象，probe 与原始日志均已证明 Long 成功加载。
- **sessionStorage 观察**：探针 `reloadCounter` 存在 `sessionStorage["tenxWebviewReloadCount"]`，其值为 1（基线）→2（reload）→3（WebContent 替换自动恢复）→1（整应用重启）。这说明在该隔离 WKWebView 中，**同源 sessionStorage 跨页面 reload 与 WebContent 崩溃自动恢复都保留，整应用重启则丢失**。
- 统计：3018 个 collector samples，`probe_errors=0`、`probe_rejections=0`；探针每 500 ms 上报一次，300 s 轨迹点全部拿到 live `snapshot`。B1 时旧 PID 3027 `pid_alive=false`，1.5 s 内已有新 PID 31846；新页面 `navType=back_forward` 且 `reloadCounter=3`，是 WebKit/Tauri 自动恢复路径（菜单 fallback 未用到；若自动恢复失败脚本会用 `restart_webview.swift` AX 按应用菜单 “Restart Webview”，对应 Tauri `window.reload()`）。

## 哪些前端状态会丢失，现有架构是否值得接入生命周期重建

### 状态丢失/保留对照（结合代码与探针）

| 前端/应用状态 | A 页面 reload | B1 替换 WebContent（自动恢复） | B2 整应用重启 | 证据/代码依据 |
|---|---|---|---|---|
| React 树、JS 堆、DOM、事件监听、滚动位置/已挂载虚拟列表 | 重建/丢失 | 重建/丢失 | 重建/丢失 | 新 `pageLoadId`；DOM 行从 Long 8 行/虚拟化 → Short 4 行；探针 `navType` 分别 reload/back_forward/navigate |
| `threadMessageCache`（D1 内存快照）、`parseFutureMarkdown` LRU、`localProcess` 内存缓存 | **丢失** | **丢失** | **丢失** | 实测 2 快照/990,060 B + 512 parse 项 → 1 Short 快照/7–8 KB + 3–4 parse 项；`localProcess` 全程 count=0 |
| Long Session 已上翻的 30 个旧历史页/分页游标/滚动位置 | 丢失（只剩默认首屏 Short） | 丢失 | 丢失 | reload 后只恢复 Short 4 条；threadCache 只剩 Short 7,156 B；旧页请求不再可见于新页面状态 |
| 后台 Markdown Worker/正在生成的流式局部状态 | 旧 worker/上下文销毁，靠重新挂载重建 | 同上 | 同上 | 探针 observed workers：基线 1（Short 也保留/新建 1 个 worker），reload 初 1、点击后 0；B1/B2 0；旧 Worker 的 JS 堆与增量传输状态不会跨 reload 保留 |
| `sessionStorage` 中的会话草稿（`composerDraft.ts` 的 `composer-draft:<thread>`，含文本、@ 提及、附件、choice 答案） | **保留** | **保留**（自动恢复路径） | **丢失**（新会话） | 探针 reloadCounter 1→2→3 证明 sessionStorage 跨 A/B1 保留、B2 重置为 1；未单独键入草稿做 UI 端到端断言，属同一存储推断 |
| 后端已持久化数据：threads/messages、`last_opened_at`、run/approval/task 状态、Agent/Host 内存 | 保留 | 保留（main 2997 不重启） | 从 SQLite/gRPC 重新加载 | B2 恢复 Short；最终 Long/Short 都可用；B1 main PID 2997、GPU 3023 未变 |
| `localStorage` 偏好/布局类设置 | 保留（推测） | 保留（推测） | 保留（推测） | 代码中使用 localStorage 持久化（如快捷键/偏好），但本探针未设置 localStorage 哨兵，未端到端验证；不能视为本轮实测 |
| 临时 UI 状态：打开的 modal/选择项、未提交的审批展开、即时通知、面板选中态 | 重置为持久化默认 | 重置 | 重置 | React 本地 state；本轮只验证了 Short/Long 会话切换和消息行恢复，未逐项覆盖审批/任务/终端面板 |

### 架构判断

- **不建议现在做“每次切线程就 reload/重建”**：本轮三个重建方向在 300 s 都没有比“保持 WebView”基线（545.1 MiB）更低；A 反而 +527.5 MiB，B1 稳定后 +482.2 MiB（仅比基线高 GPU 态的 1023.6 略低 3.7 MiB），B2 +603.4 MiB。切一次页面带来 2.3–2.9 s 白屏/重建和前端状态清空，却换不来可证明的稳定回收，风险收益不成立。
- **A vs B1 的区别很关键**：A 只是重新创建 DOM/JS，WebContent 进程的 WebKit Malloc 高水位不归还，且旧分配器与旧 GPU 组合在该页上表现更差（432.6 MiB WC / 494.7 GPU）。B1 换掉 WebContent 能把 WC 从 A 的 432.6 拉到 397.1（−35.5）、早期 30 s 短暂到 293.1，但仍高于原基线 364.8；**GPU 3023 一直保留高态 ~490**，所以 B1 不能当作完整的“渲染内存重置”。
- **B2 才能换 GPU，但新 GPU 高态本身 ~614–622**：整应用重启把 WebContent 降到 393.8（比基线高 +29），却把 GPU 从 29.7 拉到 618.0（+588.3），整树反而最高。对当前 dev 构建，换 GPU 进程的代价大于收益；如果未来要回收 GPU 高水位，需要验证能否只重建 GPU/窗口而不付 fresh GPU 高态，或确认高水位场景（m2 原生滚轮 1845 MiB）下 B1 不动 GPU、B2 换 GPU 的相对值。
- **为什么 D1/D2/应用缓存优化仍不是答案**：lifecycle r1 已测得应用侧可清理缓存只有 ~1.70 MiB；本轮 reload 后清掉 Long 的 982,904 B 快照 + 512 项 parse LRU（794,592 B），但 WC footprint 依旧 432.6 MiB（且新 WC 渲染 Short 本身要 ~394 MiB）。真正底座是 WebKit 分配器/图形页与 GPU 生命周期，而不是 JS 缓存字节数。
- **若要接入，建议阈值触发而非无条件**：只在“看过重长会话/滚动出很高图形高水位后切到轻量会话”时尝试重建；优先 B1（页面 reload/replace WebContent）保留 main/Agent/后台提交不打断，且 sessionStorage 草稿可保留；避免 B2 整应用重启对正在运行流/审批的打断与更高 fresh GPU 底噪。接入前需用 m2 同口径原生滚轮复测，验证 B1 在 1433 MiB WebContent 高水位下能否把 WC 稳定压到 ~400 且 GPU 仍低/可回落，否则收益 ~0–1 GiB 但整树受 GPU 490–618 主导，10% 目标（~184 MiB）仍达不到，可能需更轻的客户端/原生会话视图。

### 下一步建议

1. **原生 CGEvent 滚轮 + 解锁屏保的完整复跑**：本轮页内 rAF 滚动只把 WC 推到 340.9、基线 close 364.8；m2 原生滚轮为 1433.6/1845.6。应在屏幕解锁、前台稳定窗口用 `--no-driver` 或原生滚轮版本对同一 A/B1/B2 重跑（至少 2 个样本，记录 GPU 双态），验证高水位下 B1 的真实回收上限。
2. **release 包复测**：当前是 `target/debug/futureos` + Vite dev；生产构建的 WebKit 图形/Malloc 基线和 fresh-loaded GPU ~614 可能不同，需在 release GUI 上用同一夹具复测 fresh、scroll、B1/B2。
3. **GPU 单独归因**：给 GPU 进程做 `vmmap` region/zone profile（本轮仅 main/WebContent 做了持有者表），解释 30↔490 与 614 高态；决定是否值得只重建 GPU/窗口或限制合成缓存。
4. **阈值与恢复策略原型**：若高水位复测显示 B1 有回收，再在切离重会话时试验 threshold（例如 WC 超阈且切到 Short）触发 native reload/WebContent replacement；保留 sessionStorage 草稿、`last_opened_at` Short 恢复，补做草稿/审批/运行中流/滚动位置的端到端恢复测试。若高水位下仍无改善，则保持当前架构，转向轻量客户端或 release/GPU 优化。

### 已评估并驳回/未采用

- 切线程时清理 `threadMessageCache` / parse LRU 作为修复：只省 ~1.7 MiB 且损害 D1/D2 回切复用（lifecycle r1 已驳回，本轮再次观察到 reload 清掉 ~1.78 MiB JS 缓存对 WC 无改善）。
- 每次切到 Short 无条件 `location.reload()`：ready 2.29 s 但 300 s 整树 +527.5 MiB，且 GPU 保持高态；本轮数据不支持。
- 无条件整应用重启：ready 2.86 s，整树 +603.4 MiB，fresh GPU ~618 抵消 WC 下降，且打断 main/Agent 状态。
- 改产品源码/加入生命周期重建开关：本任务要求只加测量工具与报告，先以证据验收；产品改动留待高水位/ release 复测后决定。

## 测量工具与文件

- `measure_webview_reset.py`：主实验脚本；复用 `benchmark/tenx/long-memory/measure_long_memory.py` 的启动、夹具 seed、`sample_tree`（含 vmmap holders）、AX/进程树工具，新增探针 collector、四阶段轨迹、reload/WebContent kill/relaunch 恢复与可用性检查。默认 10000/4 消息、30 旧页、完整 0–300 s 轨迹、fresh 基线；`--keep-temp` 保留工作目录和模板供检查。
- `probe.vite.config.ts`：测量专用 Vite 配置；在生命周期探针基础上新增 `pageLoadId`、`navigationStartEpoch`、`navType`、`reloadCounter`、Short/Long 内容标记、页内 `reload` 命令、同步/可见两种滚动路径，注入 `__tenxThreadCacheStats` / `__tenxParseStats` / `__tenxLocalProcessStats`；不修改产品源码，只在 Vite transform 中附测量钩子。
- `restart_webview.swift`：AX 按应用菜单 “Restart Webview”（Tauri `window.reload()`）的备用 helper；仅当 WebContent kill 后未自动恢复时使用。本轮 B1 自动恢复成功（`auto_restored_without_reload=true`），实际未调用它，但已编译验证。
- `package.json`（`type: module`）与 `.gitignore`（忽略 `tmp/`、`results/`、`*.log`）；原始 JSON/probe 轨迹保存在 `results/r1.json`、`results/r1-probe.json`（被 gitignore，报告数值均来自它们；工作目录 `tmp/tenx-webview-reset-7cwdq04i/` 保留用作复核，最终提交前可清理 scratch）。

复现命令（在 worktree 根目录；需要可用的 `target/debug/futureos`、Vite 依赖与已解锁的桌面会话）：

```bash
cd /Users/geilige/future-os/.worktrees/tenx-webview-reset
python3 benchmark/tenx/webview-reset/measure_webview_reset.py \
  --keep-temp \
  --json-out benchmark/tenx/webview-reset/results/r1.json \
  --probe-out benchmark/tenx/webview-reset/results/r1-probe.json
```

## 局限与不确定项

- **单样本**：r1 为 1 个完整样本；GPU 30↔490 与整应用重启 GPU ~618 的波动/初态对 300 s 单点影响很大，已用全轨迹与高/低态对照解释，但不应把 545.1 或 1148.5 当成唯一稳定值；m2 才是双样本发布基线。
- **滚动驱动保真度**：页内 rAF 驱动（59 批、30 旧页、零错误）没有原生 CGEvent 惯性/连续绘制，WC 与 GPU 高水位低于 m2 原生滚轮；因此本轮“无回收”结论主要适用于本轮低基线/dev 场景，不能直接否定 m2 高水位下的 lifecycle rebuild；这正是下一步原生滚轮复跑的原因。
- **构建方式**：debug 二进制 + Vite dev（模块/源映射/热更新代码路径）；未测 release 包。
- **恢复路径**：B1 观察到的是 WebKit/Tauri 自动恢复（`back_forward`、sessionStorage 保留），不是手动“Restart Webview”菜单路径；后者虽已写 helper 并在脚本中作为 fallback，但本轮未触发，不能把自动恢复的 2.41 s、sessionStorage 保留直接等同所有崩溃/重建路径。
- **状态覆盖**：证明 Short 当前会话恢复、早/晚点击 Short、最终 Long→Short；未逐项 UI 自动化验证草稿文本、审批批准/拒绝、运行中流式输出的每个瞬态、终端/面板 state；草稿/ localStorage 结论部分来自代码与 sessionStorage 哨兵推断（已标注）。
- **探针字段**：`activeLabel` 为 null（选择器未命中）；`long_history_requests_after_relaunch=0` 是 TailReader 未 poll 的脚本计数假象，已用原始日志和 probe 状态纠正；`vmmap` region/zone 只能说明 OS 持有者，不能区分 WebKit 存活对象/保留页。

## TESTS_RUN

- **完整实验运行**：`python3 benchmark/tenx/webview-reset/measure_webview_reset.py --keep-temp --json-out ... --probe-out ...`，JSON `status="ok"`、`duration_sec=1681.43`（约 28 分钟）、`probe_samples=3018`、`pages=7`（含 fresh/template 引导页；sample 页 4 个）；`probe_errors=0`、`probe_rejections=0`；清理 `new_webkit_pids_remaining=[]`，用户 WebKit PIDs 保持不变；退出码 0。
- **Python 语法**：`python3 -m py_compile benchmark/tenx/webview-reset/measure_webview_reset.py` → 通过。
- **Swift helper**：`swiftc -O benchmark/tenx/webview-reset/restart_webview.swift -o benchmark/tenx/webview-reset/tmp/restart_webview_check` → 通过（仅有 macOS 14 `activateIgnoringOtherApps` 弃用警告）；主脚本内也成功编译并生成了 `restart_webview`。
- **基准回归**：`node benchmark/tenx/verify.mjs benchmark` → `6 passed (6)` 测试文件、`33 passed (33)` 测试，22.9 s，rc=0（在 worktree 内用指向主仓 node_modules 的只读 symlink 运行，未改产品源码）。
- **未改产品代码**：`git status --short` 仅显示新增 `benchmark/tenx/webview-reset/`；无 `desktop/`、`packages/`、`host/` 改动，因此不适用 desktop eslint/tsc 重跑，`benchmark/tenx/verify.mjs benchmark` 已覆盖 D1–D6 独立验证。

## 验收标记

- **WEBVIEW_EXPERIMENT_VERIFIED** — 真实隔离桌面 + 10k 夹具完成 A `location.reload()`、B1 SIGKILL WebContent 自动替换、B2 同 home 整应用重启的完整 0–300 s 轨迹与可用性/会话恢复验证；status=ok，3018 probe samples，0 error。
- **BASELINE_MEASURED** — 本轮 fresh-loaded 961.7 / open 458.6 / scroll 509.4 / 原切离 300 s 545.1 MiB（完整 0–300 s 双态 GPU 轨迹与 vmmap holders），并对照 m2 基线（1042.601 / 533.125 / 1663.025 / 1845.625）与 lifecycle r1（503.101 / 970.401 / 1066.701）。
- **FINDINGS_RECORDED** — A 300 s 1072.6（+527.5）、B1 1027.3（+482.2，早期 WC 293.1 但 120 s 后回 397.1、GPU 不变）、B2 1148.5（+603.4，GPU 618）；记录前端状态丢失、架构判断、局限与下一步原生滚轮/release 复测。
- **NO_REGRESSION** — 未修改任何产品源码；只新增 `benchmark/tenx/webview-reset/` 测量工具与报告；`benchmark/tenx/verify.mjs benchmark` 33/33 通过，实验进程清理无残留。
- **TESTS_RUN** — 完整实验 status=ok（1681.43 s）、`python3 -m py_compile`、`swiftc -O restart_webview.swift`、`node benchmark/tenx/verify.mjs benchmark`（6 files / 33 tests passed，22.9 s，rc=0）。
- **COMMIT_RECORDED** — 本地分支 `perf/tenx-webview-reset`，提交 `perf(benchmark): measure WebView reload and WebContent replacement lifecycle`（仅本地，未推送、未合并；完整 SHA 见交接回复）。
