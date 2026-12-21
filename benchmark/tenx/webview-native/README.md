# 原生滚轮高水位下 WebView / renderer 生命周期实验（benchmark/tenx/webview-native）

本目录在隔离的真实 `futureos` 桌面里，用与 m2 基线相同的 **原生 WindowServer CGEvent 滚轮**（`ax_helper wheel 20 600`：每批 20 格、每格 600 px）打开同一 10k/4 消息夹具的 `Long Session`，上翻新增 30 个旧历史页，复现 **WebContent 1433.6 MiB 高水位**，随后切到 `Short Session`，对比四种生命周期路径在 0–300 s 的整棵进程树 / WebContent / GPU / main footprint 与 300 s `vmmap` 持有者：

- **原切离基线（不动作）**：保持 WebView 原样；
- **A `location.reload()`**：同一 WebContent PID 内重建 JS 上下文与 DOM；
- **B1 替换 WebContent**：`SIGKILL` WebContent，由 WebKit/Tauri 自动拉起新 WebContent，main/GPU 不变；
- **B2 整应用重启**：终止隔离应用进程树后在相同 `FUTURE_HOME` 重启（main/watchdog/GPU/Networking/WebContent 全部新建）。

只新增 `benchmark/tenx/webview-native/` 下的测量工具与报告，未改产品源码；未推送、未合并、未触碰主工作区或用户正在运行的 FutureOS/Agent。本轮为**高水位下的单样本完整轨迹**（debug 二进制 + Vite dev），release GUI 未复测（见“局限与未测项”）。

## 结论先行

**高水位被原生 CGEvent 滚轮稳定复现，结论与上一轮 r1 的低基线场景相反：切离后原样保留时 300 s 整树 2053.5 MiB（WebContent 1433.6 MiB）；此时 `location.reload()` 仍不回收（2174.8 MiB，+121.3）；而 B1 替换 WebContent 与 B2 整应用重启都把整树砍到约一半（1029.9 / 1041.1 MiB，相对原切离约 −1.0 GiB），页面可用性与当前会话恢复全部通过。**

| 机制（300 s） | 进程 PID 变化 | 整树 MiB | WebContent | GPU | main | Networking | watchdog | 相对原切离 |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 原切离基线（不动作） | WC 1986 / GPU 1984 / main 1973 | **2053.5** | **1433.6** | 485.4 | 102.1 | 25.4 | 7.0 | — |
| A `location.reload()` | 同 WC 1986 / GPU 1984 / main 1973 | **2174.8** | **1536.0** | 494.6 | 112.4 | 24.8 | 7.0 | **+121.3（+5.9%）** |
| B1 替换 WebContent | WC 1986→19778；GPU 1984 / main 1973 不变 | **1029.9** | **402.5** | 494.3 | 107.1 | 19.0 | 7.0 | **−1023.6（−49.8%）** |
| B2 整应用重启 | 全部新建：main 35017 / GPU 35028 / WC 35030 | **1041.1** | **291.7** | 611.5 | 105.7 | 25.2 | 7.0 | **−1012.4（−49.3%）** |

关键观察：

1. **高水位确实复现**：42 批原生滚轮、0 次错误、0 次失焦，`older_before=0 → older_after=30`，耗时 106.71 s（与 m2 的 106.26/117.45 s 同量级）；30 页 checkpoint 时 WebContent **1433.6 MiB**（与 m2 两样本 final 完全相同），基线与 A/B1/B2 切换前后 300 s 的基线 WebContent 也保持 **1433.6 MiB**。
2. **A `location.reload()` 在高水位下仍然不回收**：同一 WC PID 1986，300 s WebContent 1536.0 MiB（比基线 +102.4），总足迹 2174.8 MiB（+121.3）；`vmmap` 显示 WebKit Malloc resident 从基线 389.7 涨到 **747.2 MiB**（dirty 350.3），`owned unmapped (graphics)` 仍为 1228.8 MiB resident / 1126.4 MiB dirty。reload 只清掉 JS 侧 Long 快照（990,060→7,766 B）与 Markdown LRU（794,592→4,472 B），对 WebKit 分配器/图形页无回收作用。
3. **B1 替换 WebContent 是高水位下首个被实测有效的机制**：新 WC 19778 自动恢复（`back_forward`，`reloadCounter 3`，2.22 s 就绪，未触发原生 Restart Webview 菜单），WebContent 从 1433.6 降到 **402.5 MiB**（−71.9% WC），整树少 **1023.6 MiB**。WC 在 10–60 s 短暂 287–316 MiB，120 s 后稳定在 ~399–409 MiB；**GPU 未重置**，仍是原 PID 1984 的高态 ~494 MiB（`owned unmapped (graphics)` 459.2 MiB dirty）。
4. **B2 整应用重启同样把整树减半，但没有比 B1 更好**：新 WC 35030 仅 291.7 MiB（300 s；比 B1 新 WC 低 110.8），但新 GPU 35028 从启动起就处于 **611.5 MiB** 高态（比原 GPU 高 +126.1），两者抵消后整树 1041.1 MiB，比 B1 高 11.2 MiB。B2 还要 2.71 s 就绪（窗口 0.54 s）、打断 main/Agent、丢失 `sessionStorage` 草稿态。
5. **GPU `vmmap` 归因补齐**：GPU 的高态（旧 GPU ~485–495 MiB；新启动 GPU ~611–614 MiB）几乎全部由一个 **`owned unmapped (graphics)`** 区域解释——旧 GPU 为 **459.2 MiB resident/dirty**，新 GPU 为 **584.1 MiB resident/dirty**；低态 ~26 MiB 时该区域不存在/不驻留。`IOAccelerator (graphics)` 仅 5.1–5.6 MiB dirty，`WebKit Malloc` 3–4 MiB，`DefaultMallocZone` 10–13 MiB，均不是 GPU 大头。B1 保留原 GPU，所以只能回收 WC；B2 换 GPU 的代价是一个 611 MiB 的新高态。
6. **与上一轮 r1（页内合成滚轮、低基线）对比**：r1 原切离 545.1 MiB，B1/B2 是 1027.3/1148.5（分别 +482.2/+603.4）；本轮原切离是 **2053.5 MiB**，B1/B2 是 1029.9/1041.1（−1023.6/−1012.4）。B1/B2 的绝对 300 s 水平约 1.0 GiB 在两个场景接近（新进程渲染 Short 的稳定底座），但只有高水位场景才显示出约 1 GiB 的回收收益——**r1 的“重建不划算”不能外推到原生滚轮高水位**。
7. **仍然达不到 10% 目标**：B1/B2 后 ~1.03–1.04 GiB 与已发布 m2 fresh-loaded 1042.6 MiB、r1 fresh-loaded 961.7 MiB 同量级；其中 GPU 494–614 MiB 与 Short 页 WebContent ~292–403 MiB、main ~106 MiB 构成新底座。应用侧可清理缓存仍只有 ~1.7 MiB 量级。要进入 ~180 MiB 级仍需更轻客户端或限制/回收 GPU 合成缓存，生命周期重建本身只是把高水位拉回 fresh 底座。

## 环境、夹具、隔离与交互保真证据

- 测量时间：2026-12-21T18:06:25Z–18:33:06Z（本地 2026-12-22 02:06–02:33 CST），脚本全程 **1601.33 s（26 分 41 秒）**；其中模板导入 156.31 s、原生滚轮滚动 106.71 s、四段 300 s 轨迹（每段 300 s + 末点 3 次 `vmmap` + 持有者 profile 约 9.2–9.5 s）。
- 机器：macOS 26.6.2（25G83），Darwin 25.6.0，arm64，Apple M3 Ultra，32 核 / 96 GiB，3840×2160 显示。
- 二进制：`/Users/geilige/future-os/target/debug/futureos`，sha256 `7ef5d1c676cb283b0b5970c0268b7660a6f1a24300c5bc7d9640d0417b65383a`（与 m2 / lifecycle r1 / webview-reset r1 同一二进制）。
- 工作树/分支：`.worktrees/tenx-webview-native`，`perf/tenx-webview-native`（基于 `dev-huichen` 的 `a0ab18a44`）。
- 夹具：向隔离 `FUTURE_HOME/agent/sessions/` 写入同一合成 legacy JSONL，由真实桌面产品导入；导入计数 `sessions=2, entries=10006, runs=5002, threads=3, thread_titles=['Long Session','Short Session']`；`Long Session` 10,000 条消息，`Short Session` 4 条消息。
- 隔离：独立临时 `HOME`/`FUTURE_HOME`、随机 agent gRPC 端口、`FUTURE_DESKTOP_AGENT_MODE=bind`、真实桌面 + 本脚本启动的 Vite 5173（加载本目录 `probe.vite.config.ts`）；只终止本次启动的进程。运行后 `new_webkit_pids_remaining=[]`，用户既有 WebKit PID `25380,25381,25382,68339,75978,75979,90581,90582,90583` 与用户 `futureos` PID 25332 未被触碰。
- **解锁屏与前台稳定证据**：
  - 运行前探测到 `CGSSessionScreenIsLocked=1`、`frontmost=loginwindow (pid 75695)`；用 `caffeinate -u` + 单次 HID 空格键（keycode 49）解锁后，`sessionLocked=nil`、`frontmost=Google Chrome`、`displayAsleep=0`。脚本随后激活隔离 `futureos` 并在每批滚轮/每个轨迹点前记录屏锁、显示器睡眠与前台 PID（若检测到锁屏会自动发送唤醒空格并记录 `wake_attempts`；正式运行中解锁后 `wake_attempts=0`）。
  - 原生滚轮 42 批：`wheel rc=0` 全部 42 批、`parsed.frontmost == 1973` 全部满足；`screen_locked` 为 0 的批次数 42；滚动前 `frontmost_before != pid` 的批次数 **0**；每批耗时 1.176–1.211 s（中位数 1.193 s）；`scroll_errors=[]`。
  - 四段 300 s 轨迹共 35 个采样点：所有点 `sessionLocked=null`、`displayAsleep=0`；基线/A/B1 全程前台 PID 1973，B2 全程前台 PID 35017（均为隔离 `futureos`）。
  - 探针 2903 个 500 ms 样本：`visibility=visible` 2903/2903、`hidden=false` 2903/2903、`hasFocus=true` 2903/2903；`probe_errors=0`、`probe_rejections=0`。
- **原生滚轮确实抵达 WebView 页面的探针证据**：本轮在探针中新增 `wheelEventCount / wheelNegativeCount / wheelDeltaSum / scrollEventCount`。滚动页最终 `wheelEventCount=830`、`wheelNegativeCount=830`、`wheelDeltaSum=−504000`（**= 42 批 × 20 格 × 600 px**，即 840 格全部送达；监听回调计数 830 是相邻原生滚轮被合并成单次 DOM wheel 事件所致，总位移仍精确等于 840×600）、`scrollEventCount=325`、`scrollTop` 发生 60 次变化（0→…→5510→0 循环）；旧页游标 `Some(9981)…Some(9401)`，请求数 1→31（新增 30 个带非空 `before` 的旧页）。
- 驱动与阶段口径：`open` 点击 Long Session、历史静默 3 s + 静置 5 s、连续 3 次 `vmmap` 中位数；`scroll` 用原生 `ax_helper wheel <pid> 20 600` 每批等待旧页请求增加（3 s 上限）后暂停 0.35 s，到新增 30 旧页再静置 3 s；`close_baseline` 切 Short Session、历史静默 1 s 后在 0/10/30/60/120/180/240/300 s 采样；A/B1/B2 在 0/5/10/30/60/120/180/240/300 s 采样；每段末点连续 3 次中位数并附 `futureos_main`、`webkit_webcontent` **与 `webkit_gpu`** 的 `vmmap -summary` 持有者 profile（本脚本在 `lm.sample_tree` 之外补采 GPU holders）。整树足迹为各进程 physical footprint 直接相加，未跨进程去重共享页。

## 高水位复现与基线（BASELINE_MEASURED）

### 分阶段实测（MiB physical footprint）

| 阶段 | 整树 | main | GPU | Networking | WebContent | watchdog |
|---|---:|---:|---:|---:|---:|---:|
| open（Long Session，静置） | 466.401 | 124.6 | 22.9 | 26.2 | 285.7 | 7.001 |
| scroll checkpoint 10 旧页（35.50 s） | 1335.301 | 101.6 | 498.7 | 26.1 | 701.9 | 7.001 |
| scroll checkpoint 20 旧页（71.09 s） | 1655.001 | 102.5 | 495.8 | 25.7 | 1024.0 | 7.001 |
| scroll checkpoint 30 旧页（106.71 s） | 2066.601 | 103.0 | 497.5 | 25.5 | **1433.6** | 7.001 |
| scroll 完成静置 3 s | 1492.801 | 103.0 | 26.1 | 25.5 | 1331.2 | 7.001 |

说明：checkpoint 30 页与 m2 样本 1/2 的 scroll checkpoint 30 页（整树 2078.817/2278.432、WebContent 1433.6/1638.4、GPU 503.7/500.0）逐项吻合；静置 3 s 的 scroll 快照 GPU 恰落在低态 26.1 MiB（与 m2 的 29.9/31.5 低态对应），WebContent 1331.2 处于 m2 scroll 范围 1433.6–1536.0 附近。

### 已发布 m2 基线对照

| 基线（MiB） | 整树 | WebContent | GPU | main | 来源 |
|---|---:|---:|---:|---:|---|
| m2 open 中位数 | 533.125 | 354.7 | 22.35 | 124.0 | long-memory/README 2 样本 |
| m2 scroll 中位数 | 1663.025 | 1484.8 | 30.7 | 114.5 | 同上（原生滚轮） |
| m2 close 300 s 中位数 | 1845.625 | **1433.6** | 264.3（30.6 / 498.0 两样本） | 114.6 | 同上；样本 1=1617.6（GPU 低）、样本 2=2073.632（GPU 498.0 高） |
| **本轮原切离 300 s** | **2053.501** | **1433.6** | **485.4** | **102.1** | 原生滚轮，GPU 高态 |
| lifecycle r1（页内 rAF，低基线） | 1066.701 | 436.0 | 491.8 | 106.3 | 仅作驱动保真对照 |
| webview-reset r1 原切离（页内 rAF，低基线） | 545.1 | 364.8 | 29.7 | 116.6 | 同上 |

结论：本轮 close 300 s 的整树 2053.5 落在 m2 两样本（1617.6–2073.6）的高 GPU 态区间，WebContent 1433.6 与 m2 两样本 final 完全相同；因此 **m2 的 1433.6 MiB WebContent 高水位被原生滚轮复现**。GPU 双态（~26 MiB 低态 / ~485–498 MiB 高态）在本轮同样观测到：基线 0 s 为 26.2、10–300 s 稳定在高态 485.3–485.9；A reload 在 5–120 s 间低/高切换（26.0–28.3 与 492.3–497.4），180–300 s 固定高态 494.6。m2 中位数 1845.6 是 1617.6 与 2073.6 的中间值，本轮基线为高态单值。

## 四种机制的 0–300 s 完整轨迹（MiB）

### 原切离基线（不动作；WC 1986 / GPU 1984 / main 1973）

| offset s | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 1701.401 | 1536.0 | 26.2 | 105.8 | 26.4 | 7.001 |
| 10 | 2057.801 | 1433.6 | 485.9 | 105.8 | 25.5 | 7.001 |
| 30 | 2057.501 | 1433.6 | 485.6 | 105.8 | 25.5 | 7.001 |
| 60 | 2057.801 | 1433.6 | 485.3 | 106.4 | 25.5 | 7.001 |
| 120 | 2053.401 | 1433.6 | 485.4 | 101.9 | 25.5 | 7.001 |
| 180 | 2053.301 | 1433.6 | 485.3 | 101.9 | 25.5 | 7.001 |
| 240 | 2053.501 | 1433.6 | 485.5 | 101.9 | 25.5 | 7.001 |
| **300** | **2053.501** | **1433.6** | **485.4** | **102.1** | **25.4** | **7.001** |

### A：页内 `location.reload()`（同 WC 1986 / GPU 1984 / main 1973）

| offset s | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 2373.401 | 1740.8 | 492.3 | 107.2 | 26.1 | 7.001 |
| 5 | 1599.701 | 1433.6 | 26.0 | 107.3 | 25.8 | 7.001 |
| 10 | 1601.901 | 1433.6 | 28.3 | 107.2 | 25.8 | 7.001 |
| 30 | 1598.501 | 1433.6 | 25.9 | 106.4 | 25.6 | 7.001 |
| 60 | 1600.501 | 1433.6 | 28.2 | 106.4 | 25.3 | 7.001 |
| 120 | 1601.701 | 1433.6 | 28.2 | 107.6 | 25.3 | 7.001 |
| 180 | 2276.017 | 1638.4 | 497.4 | 108.3 | 24.9 | 7.017 |
| 240 | 2273.617 | 1638.4 | 494.3 | 109.0 | 24.9 | 7.017 |
| **300** | **2174.817** | **1536.0** | **494.6** | **112.4** | **24.8** | **7.017** |

reload 完成后 5–120 s WebContent 仍 1433.6，180 s 后升到 1638.4/1536.0（同一 PID 未释放，反而增长）；180 s 起探针还观察到 DOM 421→452、threadCache 7,156→7,766 B 的短会话内容变化，属页面重挂/数据刷新噪声，不改变“不回收”的结论。GPU 在 5–120 s 落到低态 26–28，180 s 后回到高态 494.6；总足迹因此早期 1.60 GiB、后期 2.17 GiB，始终不低于基线的高态 2.05 GiB。

### B1：替换 WebContent（WC 1986→19778；GPU 1984 / main 1973 不变）

| offset s | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 992.717 | 356.7 | 494.9 | 115.0 | 19.1 | 7.017 |
| 5 | 966.417 | 331.0 | 494.5 | 114.9 | 19.0 | 7.017 |
| 10 | 926.917 | 291.3 | 494.5 | 115.1 | 19.0 | 7.017 |
| 30 | 917.017 | 287.4 | 494.3 | 109.3 | 19.0 | 7.017 |
| 60 | 945.917 | 316.4 | 494.2 | 109.3 | 19.0 | 7.017 |
| 120 | 1038.817 | 408.8 | 494.2 | 109.8 | 19.0 | 7.017 |
| 180 | 1026.417 | 399.2 | 494.2 | 107.1 | 18.9 | 7.017 |
| 240 | 1026.417 | 399.1 | 494.3 | 107.1 | 18.9 | 7.017 |
| **300** | **1029.917** | **402.5** | **494.3** | **107.1** | **19.0** | **7.017** |

新 WebContent 在 10–30 s 短暂到 287–291 MiB，60 s 回升到 316，120 s 后稳定在 399–409（与 r1 的“先低后涨、120 s 后 ~394–406”同形）。原 GPU 1984 全程保持高态 ~494，所以整树下限约 0.92–1.04 GiB。main 约 107–115 MiB 无增长；Networking 从 25 降到 19。

### B2：整应用重启（新 main 35017 / watchdog 35025 / GPU 35028 / Networking 35029 / WC 35030）

| offset s | 整树 | WebContent | GPU | main | Networking | watchdog |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 1129.501 | 362.8 | 617.2 | 116.5 | 26.0 | 7.001 |
| 5 | 1105.401 | 339.7 | 616.8 | 116.3 | 25.6 | 7.001 |
| 10 | 1066.001 | 300.6 | 616.8 | 116.1 | 25.5 | 7.001 |
| 30 | 1041.001 | 294.1 | 613.6 | 101.0 | 25.3 | 7.001 |
| 60 | 1041.701 | 292.0 | 613.6 | 103.8 | 25.3 | 7.001 |
| 120 | 1041.601 | 291.6 | 613.6 | 104.2 | 25.2 | 7.001 |
| 180 | 1043.201 | 292.2 | 613.5 | 105.3 | 25.2 | 7.001 |
| 240 | 1043.201 | 291.6 | 613.8 | 105.6 | 25.2 | 7.001 |
| **300** | **1041.101** | **291.7** | **611.5** | **105.7** | **25.2** | **7.001** |

新进程从 0 s 起 GPU 就处 611.5–617.2 高态（peak 623.3），WebContent 30 s 后稳定在 ~292 MiB；两者相加使总足迹与 B1 几乎持平（+11.2 MiB），而不是 r1 低基线时的 +121.2（r1 的新 WC 393.8、新 GPU 618.0）。

### 汇总增量（相对原切离 300 s = 2053.501 MiB）

- A reload：总 +121.3 / WC +102.4 / GPU +9.2 / main +10.3 / Networking −0.6 MiB。
- B1 替换 WC：总 **−1023.6** / WC **−1031.1** / GPU +8.9 / main +5.0 / Networking −6.4 MiB。
- B2 整应用重启：总 **−1012.4** / WC **−1141.9** / GPU +126.1 / main +3.6 / Networking −0.2 MiB。
- 轨迹范围：基线 1701.4–2057.8（WC 1433.6–1536.0）；A 1598.5–2373.4（WC 1433.6–1740.8）；B1 917.0–1038.8（WC 287.4–408.8）；B2 1041.0–1129.5（WC 291.6–362.8）。

## 300 s `vmmap` 持有者（含 GPU 归因）

### WebContent / 主进程

| 进程/指标（MiB） | 基线 WC 1986 | A reload WC 1986 | B1 新 WC 19778 | B2 新 WC 35030 |
|---|---:|---:|---:|---:|
| physical footprint（300 s 采样中位数） | 1433.6 | 1536.0 | 402.5 | 291.7 |
| 持有者 profile 当时的 footprint / peak | 1433.6 / 1638.4 | 1536.0 / 1740.8 | 399.0 / 530.4 | 245.5 / 518.9 |
| `WebKit Malloc` region resident / dirty / swapped | 389.7 / 183.4 / 0 | **747.2 / 350.3 / 0** | 453.7 / 295.4 / 0 | 317.4 / 142.1 / 0 |
| `owned unmapped (graphics)` resident / dirty / swapped | **1228.8 / 1126.4 / 0**（311 regions） | **1228.8 / 1126.4 / 0**（303 regions） | 185.1 / 79.1 / 0（23） | 159.9 / 79.1 / 0（22） |
| `JS JIT generated code` resident / dirty | 14.0 / 13.2 | 22.6 / 2.3 | 10.3 / 10.2 | 10.3 / 10.2 |
| `WebKit Malloc` zone resident / dirty / allocs / 累计 bytes | 408.3 / 199.9 / 569,207 / 4300.8 | **776.0 / 357.1** / 364,351 / 4505.6 | 463.9 / 308.8 / 446,710 / 4403.2 | 336.7 / 155.4 / 374,071 / 4198.4 |
| `DefaultMallocZone` zone resident / dirty | 13.4 / 4.8 | 29.0 / 4.9 | 20.0 / 4.8 | 10.0 / 4.8 |
| main footprint / Stack dirty | 102.1 / 27.6 | 112.4 / 32.1 | 107.1 / 34.0 | 105.7 / 25.3 |
| main `DefaultMallocZone` zone resident / dirty | 72.2 / 44.6 | 79.2 / 50.3 | 81.0 / 43.2 | 65.7 / 51.2 |

解读：高水位 WebContent 的两大持有者是 `owned unmapped (graphics)`（resident 1228.8 / dirty 1126.4，即 30 页滚动的图形页；本轮 300 s 时 **swapped=0**，全部仍 resident）与 `WebKit Malloc`（resident 389.7 / dirty 183.4，zone 仍有 56.9 万次活分配、4.3 GiB 累计分配）。A reload 在同一进程上把 WebKit Malloc resident 推到 747.2（+357.5）、zone 到 776.0，图形区域仍 1228.8，说明 reload 只重建 JS/DOM，不释放 WebKit 分配器/图形页；B1 新进程回到“干净 Short 页”形态（WebKit Malloc 453.7 + graphics 185.1，合计 footprint 402.5）；B2 新 WC 更低（291.7，WebKit Malloc 317.4 + graphics 159.9）。主进程全程 102–112 MiB，Stack、DefaultMalloc 各 ~70–81/44–51 MiB，不随长会话增长。

补充 open/scroll 持有者：
- open（WC 285.7）：`WebKit Malloc` resident 304.9 / dirty 186.0，`owned unmapped (graphics)` 164.0 / 94.2，zone resident 320.8（472,370 allocs）。
- scroll 静置 3 s（WC 1331.2）：`owned unmapped (graphics)` resident **1331.2** / dirty 1126.4（361 regions），`WebKit Malloc` 383.4 / 181.9，zone 401.7 / 198.1（591,819 allocs）。由 open 到 scroll 增量 ~1.0 GiB 主要就是 graphics region，与 m2 一致。

### WebKit GPU 持有者归因

| GPU 状态 / 阶段 | 采样 footprint | peak | holder snapshot footprint | 主要 region / zone（MiB） |
|---|---:|---:|---:|---|
| 原 GPU 1984 低态（scroll 静置 26.1；open 采样 22.9） | 22.9–26.1 | 628.9 | 26.1（scroll 快照） | 无大 graphics region；仅 `__TEXT` 331.3（共享只读）、`owned unmapped` 等小项；`DefaultMallocZone` 12.8 / 6.8，`WebKit Malloc` 3.6 / 1.3 |
| 原 GPU 1984 高态（A reload 300 s，494.6） | 494.6 | 628.9 | **497.0** | **`owned unmapped (graphics)` 459.2 resident / 459.2 dirty / 0 swap（51 regions）**；`owned unmapped` 17.0 / 17.0（136）；`IOAccelerator (graphics)` 5.56 dirty；`WebKit Malloc` 3.34；`DefaultMallocZone` 13.1 / 6.8 |
| 原 GPU 1984 高态（B1 300 s，同 PID，494.3） | 494.3 | 628.9 | **494.4** | **`owned unmapped (graphics)` 459.2 / 459.2（51）**；`owned unmapped` 17.0 / 17.0；`IOAccelerator (graphics)` 5.56；`WebKit Malloc` 3.38；`DefaultMallocZone` 13.1 / 6.7 |
| 新 GPU 35028 高态（B2 300 s，611.5） | 611.5 | 623.3 | **613.9** | **`owned unmapped (graphics)` 584.1 resident / 584.1 dirty / 0 swap（59 regions）**；`owned unmapped` 9.75 / 9.75（78）；`IOAccelerator (graphics)` 5.14；`WebKit Malloc` 2.67；`DefaultMallocZone` 10.5 / 6.4 |

解读：
- GPU 的 ~460–584 MiB 高态几乎 100% 由 **`owned unmapped (graphics)` dirty region** 构成；低态 ~26 MiB 时该大区域不存在/不驻留。高/低切换是这一大块图形区域被映射/驻留与释放/解除的动态，而不是 malloc 或 `IOAccelerator` 小对象增长。
- 基线 300 s 的 `sample_tree` 连续 3 次中位数抓到 GPU 高态 485.4（轨迹 10–300 s 均 485 左右），但紧随其后的 `holder_profile` 单次快照恰好抓到低态 26.0（因此 baseline 行的 holder snapshot footprint=26.0、不见 459 MiB region）；同一 PID 在高态的可靠 profile 来自 A reload（494.6）与 B1（494.3）以及 open 时先低后高的 455.7，均为同一个 `owned unmapped (graphics)` 大区域。
- **B1 不会重置 GPU**（PID 1984 不变，高态 459.2 MiB graphics 保持）；**B2 把 GPU 换新，但新 GPU 直接进入 584.1 MiB graphics 的更高高态**（611.5 vs 原 GPU 485–495），这是 B2 整树没有比 B1 更低的原因。
- 主进程/WebContent 的 `vmmap` resident 与 physical footprint 口径不完全可加（共享 `__TEXT` 等），上表用于归因相对持有者；GPU 的 resident 459.2/584.1 dirty 与 footprint 差（~35/27 MiB）来自共享只读代码页与共享页。

## 页面可用性、当前会话恢复与前端状态

| 阶段 | pageLoadId / navType / reloadCounter | 就绪耗时 | 会话与消息恢复 | 前端可观察状态（300 s） | 可操作性 |
|---|---|---:|---|---|---|
| 基线（原页） | `9i0wsfwxb2-mxxlabf8` / navigate / rc=1 | 初始页 | Short：4 行、`hasShortQuestion1=true` | DOM 421、rows 4、virtualized false、vgroups 0；`threadCache` 2 快照 990,060 B（Long 620 条 982,904 + Short 4 条 7,156）；parse 512 项 794,592 B；workers 0 | 全程显示 Short，300 s 状态与切离时一致 |
| A reload | `nu9q15l86nb-mxxlk55y` / **reload** / **rc=2** | **1.65 s**（WC 1986→1986、GPU 1984、main 1973 不变） | Short 自动恢复：4 行、`hasShortQuestion1=true`；threadCache 仅 1 个 Short 快照 7,766 B；parse 4 项 4,472 B（Long 快照与 512 项 LRU 被清） | DOM 452、rows 4、virtualized false、workers 0；GPU 高态 494.6 | 尽早与稍后点击 Short 均 `{ok:true, via:"probe"}`；点击后探针仍 4 行、Short 标记存在 |
| B1 替换 WC | `fwgkhsd4a68-mxxlqupi` / **back_forward** / **rc=3** | **2.22 s**（1986→19778；`auto_restored_without_reload=true`，旧 PID 已死，1.5 s 内已有新 PID；未触发 Restart Webview 菜单 fallback） | Short 自动恢复：4 行、`hasShortQuestion1=true`；threadCache 1 个 Short 快照 7,736 B；parse 4 项 6,008 B | DOM 448、rows 4、virtualized false、workers 0 | 早/晚点击 Short 均 ok；点击后探针仍 4 行、Short 标记存在 |
| B2 整应用重启 | `twgqfosj3gr-mxxlxr10` / navigate / rc=1 | **2.71 s**（窗口 0.54 s；全部新 PID） | Short 由 `last_opened_at` 恢复：4 行、`hasShortQuestion1=true`；隔离桌面日志在 18:27:39.187Z 记录 Short `history_transfer_requested`（limit 10, folded Some(true)）；threadCache 1 快照 7,736 B；parse 4 项 6,008 B | DOM 447、rows 4、virtualized false、workers 0；新 GPU 高态 611.5 | 早/晚点击 Short 均 ok；点击后探针仍 4 行、Short 标记存在 |

最终交互（B2 之后）：点击 Long Session 成功（probe），4 s 后探针 `messageRows=6`、`hasShortQuestion1=false`、`virtualized=true`、DOM 530，`threadCache` 含 Long 20 条 37,304 B 与 Short 4 条 7,736 B；隔离桌面日志在 **18:32:52.033Z** 记录 Long `history_transfer_requested`（limit 10）。随后点击 Short 成功（probe），探针回到 4 行、`hasShortQuestion1=true`、virtualized false、DOM 447，threadCache 45,100 B（Long 37,304 + Short 7,796）；日志 **18:32:56.099Z** 记录 Short 请求。脚本 JSON 的 `long_history_requests_after_relaunch=0` 同样是 `TailReader` 未再次 poll 的计数假象，原始 `desktop.log` 与 probe 已证明 Long/Short 均加载。

**状态丢失/保留对照（与 r1 一致）**：

- `sessionStorage` 哨兵 `tenxWebviewReloadCount` 实测 1（基线）→2（reload）→3（WebContent 替换自动恢复）→1（整应用重启）：sessionStorage 跨 A/B1 保留、B2 丢失；草稿类状态（`composerDraft.ts` 存于 sessionStorage）按同一机制推断保留/丢失（本轮未逐项 UI 键入草稿验证）。
- `threadMessageCache`、parse LRU、localProcess 内存缓存、React 树/JS 堆/DOM/已翻的 30 个旧页与滚动位置：A/B1/B2 全部丢失并重建（实测 990,060 B + 794,592 B → 7,736–7,766 B + 4,472–6,008 B；rows 从 Long 虚拟化恢复为 Short 4 条；B1/B2 重新打开 Long 只拿到首屏 20 条、37,304 B）。
- 后端持久化状态（threads/messages、`last_opened_at`、Agent/DB）：B1 保留原 main 1973 不重启；B2 通过 SQLite/gRPC 重载并恢复 Short；最终 Long→Short 交互成功。
- 未逐项覆盖：审批批准/拒绝、运行中流式输出的瞬态、终端/面板 state、localStorage 哨兵 UI 端到端；结论按已验证的 Short 会话/消息行/点击与代码存储位置给出。

## FINDINGS_RECORDED：解释、已驳回方案与架构含义

1. **高水位下 A reload 应驳回**：它清掉了 JS 缓存（1.78 MiB）但 WebKit Malloc resident 从 389.7 涨到 747.2，WebContent 1536.0 > 基线 1433.6，整树 +121.3 MiB，且同样丢前端状态。与 r1 低基线时 +527.5 的方向一致（都不回收），高水位下略差。
2. **B1 替换 WebContent 在高水位下有效**：相对原切离回收 1023.6 MiB 整树（WebContent −1031.1）。它保留了 main/Agent、GPU 与 `sessionStorage` 草稿态，2.22 s 自动恢复，当前 Short 会话与点击均可用。若产品接入，建议**阈值触发**（例如切离一个已滚动高水位的长会话时）优先 B1，而不是无条件每次切线程重建。
3. **B2 整应用重启不再是“唯一能换 GPU 的选择”但也不优于 B1**：总足迹 1041.1 vs B1 1029.9（高 11.2）；新 GPU 高态 611.5（`owned unmapped (graphics)` 584.1）抵消了新 WC 更低（291.7 vs 402.5）的收益；还打断 main/Agent 并丢 sessionStorage。只有需要重置 GPU/全进程状态时才值得 B2；高水位回收本身用 B1 即可。
4. **为什么整树仍 ~1.03 GiB**：B1 后 GPU 494.3（48.0%）+ WC 402.5（39.1%）+ main 107.1（10.4%）+ 其他 ~26 MiB；B2 后 GPU 611.5（58.7%）+ WC 291.7（28.0%）+ main 105.7（10.2%）+ 其他 ~32 MiB。GPU 与 Short 页 WebKit 底座 ~1 GiB 是新的下限；D1/D2 的 JS 缓存 ~1.7 MiB 对 1.4 GiB WebContent 高水位无可见作用（reload/B1 都清掉了它们，只有换进程才回收 ~1 GiB）。
5. **已评估并驳回/不推荐**：切线程时只在应用层清 `threadMessageCache`/parse LRU（≤1.7 MiB，且破坏回切复用）；每次切线程无条件 A reload（高水位下 +121.3、状态丢失）；用 B2 替代 B1 做常规高水位回收（整树不更低、代价更大）。产品源码与阈值开关本任务不改，留待接入任务。
6. **与上一轮结论修正**：r1 页内 rAF 只到 WebContent 340.9/基线 364.8，无法制造 1.4 GiB graphics 高水位，故其“B1/B2 不划算”只适用于低基线；本轮原生 CGEvent 滚轮证实 B1/B2 在高水位可回收 ~1.0 GiB。r1 关于 A reload 不回收、GPU 未被 B1 重置、sessionStorage 保留/丢失的结论在高水位下同样成立。

## 局限与未测项

- **单样本**：本轮为 1 个完整高水位样本（42 批原生滚轮、0 错误）；m2 为 2 样本、r1 为 1 样本。GPU 双态在时间上异步振荡，基线 300 s 的 sample 中位数（485.4 高态）与其后 holder 单次快照（26.0 低态）不同，已用同 PID 高态（A/B1）与轨迹解释；未估计高低态在 300 s 的占空比分布。
- **构建方式**：`target/debug/futureos` + Vite dev；**release GUI 未复测**（主仓 `target/release/futureos` 当前不存在，本任务只允许在 `benchmark/tenx/webview-native/` 增加测量工具，未构建 release 包）。release 下 WebKit 图形/内存底座与 fresh GPU 高态可能不同，B1/B2 回收绝对量需另行复测。
- 只在 macOS arm64 单机实测，未测 Windows/Linux；10k 夹具是合成英文/中文 Markdown 会话，不含图片/附件/大量工具输出的真实图形负载；滚动只加载 30 个旧页（约 600 条消息），未滚到最早历史。
- 恢复路径：B1 只观察到 WebKit/Tauri **自动恢复**（`back_forward`，sessionStorage 保留），手动 “Restart Webview” 菜单 fallback 已提供但本轮未触发（`auto_restored_without_reload=true`），不能把自动恢复的 2.22 s/状态保留直接等同菜单 reload 路径。
- 状态覆盖：验证了 Short 当前会话恢复、4 行与 `Question 1` 标记、早/晚点击 Short、最终 Long→Short 与后台日志；未逐项自动化草稿文本、审批批准/拒绝、运行中流式输出、终端面板瞬态；草稿/ localStorage 部分是代码+sessionStorage 哨兵推断，已在表中标注。
- 探针 500 ms 采样（sendBeacon/命令长轮询），wheel 计数为 DOM 合并后回调次数（830 vs 原始 840 格，deltaSum 精确 −504000 已核对）；`activeLabel` 在 r1 已知为 null，本轮同样用 Short 内容标记 + threadCache 键 + 日志三重确认。
- `vmmap -summary` region resident 与 physical footprint 口径不完全相加（共享 `__TEXT`/共享页），持有者表用于相对归因；GPU 低态/高态的 holder 快照各自单次采样，未做多时刻平均。

## 复现命令与文件

在 worktree 根目录（需要已解锁 GUI 会话、`swiftc`、`/usr/bin/vmmap`、可用的 `target/debug/futureos`、主仓 `npm install` 与空闲 5173 端口；脚本会 `caffeinate -d -u` 保持唤醒并在锁屏时发送单次 HID 空格唤醒，但仍建议先手动解锁）：

```bash
cd /Users/geilige/future-os/.worktrees/tenx-webview-native
python3 benchmark/tenx/webview-native/measure_webview_native.py \
  --skip-fresh --keep-temp \
  --json-out benchmark/tenx/webview-native/results/r1.json \
  --probe-out benchmark/tenx/webview-native/results/r1-probe.json
```

（不传 `--skip-fresh` 会先测 fresh 空载基线；`--template-from <已导入模板目录>` 可跳过约 156 s 的 legacy 导入；`--skip-reload/--skip-replace/--skip-relaunch` 可按需裁剪阶段。默认 `--wheel-count 20 --wheel-delta 600 --batch-pause 0.35` 与 m2 相同。）

新增文件（均位于 `benchmark/tenx/webview-native/`）：

- `measure_webview_native.py`：主脚本；复用 `long-memory/measure_long_memory.py` 的夹具/启动/采样与 `webview-reset/measure_webview_reset.py` 的 ProbeCollector/探针摘要，新增原生 CGEvent 滚轮循环（每批记录 rc/frontmost/屏锁状态）、屏锁/前台采样与唤醒、GPU `vmmap` holders、可裁剪 A/B1/B2 轨迹。
- `probe.vite.config.ts`：复用 webview-reset 探针并新增 `wheelEventCount/wheelNegativeCount/wheelDeltaSum/lastWheelEpoch/scrollEventCount` 字段；其余 `pageLoadId/navType/reloadCounter/threadCache/parseCache/localProcessCache/scroll` 同前。
- `screen_state.swift`：输出 `sessionLocked/displayAsleep/frontmostPid/frontmostName/onscreenWindows`（JSON）。
- `wake_display.swift`：锁屏/显示器睡眠时向 HID event tap 发送单次空格唤醒。
- `restart_webview.swift`：AX 按应用 “Restart Webview” 菜单的 fallback helper（本轮 B1 自动恢复，未实际调用）。
- `package.json`（`{"type":"module"}`）与 `.gitignore`（忽略 `tmp/`、`results/`、`*.log`、`__pycache__/`）。
- 原始证据保存在被忽略的 `results/r1.json`、`results/r1-probe.json`、`results/r1.log`、`results/r1-analysis.txt`、`results/analyze_r1.py`（报告数值全部来自它们；工作目录/模板临时文件已清理）。

## TESTS_RUN

- **完整高水位实验**：`python3 benchmark/tenx/webview-native/measure_webview_native.py --skip-fresh --keep-temp --json-out ... --probe-out ...`，`status="ok"`、`duration_sec=1601.33 s`、exit 0；`probe_samples=2903`、`probe_errors=0`、`probe_rejections=0`、`pages=6`（含 fresh 启动两引导页；样本页 4 个），`new_webkit_pids_remaining=[]`，用户既有 FutureOS/WebKit PID 未被触碰。
- `python3 -m py_compile benchmark/tenx/webview-native/measure_webview_native.py`：通过。
- `node benchmark/tenx/verify.mjs benchmark`（worktree 内）：`6 passed (6)` 文件 / `33 passed (33)` 测试，20.4 s，rc=0。
- `cd desktop && npx vitest run src/features/agent src/features/markdown src/components/layout/AppShell.test.tsx`：`144 passed (144)` 文件 / `2188 passed (2188)` 测试，6.55 s，rc=0。
- `cd desktop && npx tsc --noEmit`：rc=0，无输出。
- 未修改产品源码；desktop eslint 不适用（仅新增 benchmark/tenx/webview-native/ 文件）。

## 验收标记

- **HIGHWATER_EXPERIMENT_VERIFIED** — 解锁屏 + 隔离 `futureos` 前台稳定，原生 CGEvent 滚轮 42 批/0 错误/0 失焦，新增 30 旧页，WebContent 达 1433.6 MiB 高水位，与 m2 基线一致；四段 0–300 s 轨迹、vmmap holders（含 GPU）与页面可用性/会话恢复均完成。
- **BASELINE_MEASURED** — 对照已发布 m2 中位数/两样本并记录本轮原生滚轮实测：open 466.401 / scroll 30 页 2066.601（WC 1433.6）/ 原切离 300 s 2053.501（WC 1433.6、GPU 485.4、main 102.1）MiB。
- **FINDINGS_RECORDED** — 高水位下 A reload 不回收（2174.8，+121.3）；B1 替换 WebContent 回收 1023.6 MiB（1029.9，−49.8%）；B2 整应用重启 1041.1（−49.3%）但不优于 B1；GPU 高态由 `owned unmapped (graphics)` 459.2/584.1 MiB dirty 解释；已列出与 r1 的修正、驳回方案与未测项。
- **NO_REGRESSION** — 未修改产品源码；benchmark verify 33/33、desktop vitest 2188/2188、tsc、py_compile 全部通过，实验清理无残留 WebKit 进程。
- **TESTS_RUN** — 完整实验运行 status=ok/1601.33 s、Swift helper 编译运行、benchmark verify 33/33、desktop vitest 2188/2188、`tsc --noEmit`、`py_compile`。
- **COMMIT_RECORDED** — 本地分支 `perf/tenx-webview-native` 提交 `perf(benchmark): measure native-wheel WebView high-water lifecycle`（仅本地，未推送、未合并；提交 SHA 由交接回复给出，避免 README 自引用）。
