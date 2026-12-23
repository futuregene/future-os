# FutureOS Release 桌面长会话内存基线（10k/4 消息，原生 CGEvent 滚轮）

本目录只新增测量脚本和报告，**不改产品源码**。目的：把此前只覆盖 `target/debug/futureos` + Vite dev 的长会话内存结论，补到**生产 release 桌面**（嵌入了生产 Vite dist、无 Vite dev server、无探针）。在隔离 `HOME`/`FUTURE_HOME`、随机端口、隔离进程组下启动独立的 `target/release/futureos`，用同一个 10k/4 消息夹具与原生 WindowServer CGEvent 滚轮，测量 fresh／open／滚动新增 30 旧页／切离 300 s／B1（SIGKILL WebContent 后自动替换）的整棵进程树 physical footprint。

所有数值单位为 **MiB**；`total` 是整棵 owned 进程树的 `vmmap -summary` physical footprint；`GPU` 指 `com.apple.WebKit.GPU`；`WC` 指 `com.apple.WebKit.WebContent`；`net` 指 `com.apple.WebKit.Networking`。负的 `elapsed` 之类的异常没有；表格内 `—` 表示该采样中本测试拥有的 GPU 进程不存在（见 r3 说明）。

## 结论速览

- **release 的 WebContent 高水位没有下降**：上翻 30 旧页并静置后，r2、r3 的 WebContent 都稳定到 **1433.6**（r2 滚动完成瞬间 1536.0 后回落），与 debug 基线的 WebContent 高水位（约 1331.2–1536.0）同一量级。open 时 release WC 约 222（低于 debug），但翻页后主要由 WC graphics 占据。
- **release 的主要收益来自 main 进程与 fresh WC 体量**：main 在测量阶段为 **72.6–93.7**（debug m2 约 114.6，native debug 约 102.1）；fresh WebContent 约 **127**。因此 open、切离等指标比 m2 debug 中位数低 7%–35%，但滚动后的高水位并未随 release 消失。
- **GPU 是双峰且主导整树方差**：GPU 低态约 **20–29**，高态约 **486–510**；连 fresh 空启动三样本的 GPU 也都在 **480.3–498.6** 高态。B1 后 GPU 高态仍保留约 **486**，是 B1 残余约 1.06 GiB 的最大单项之一。
- **B1 在 release 仍有效且可恢复**：r2 切离 300 s 后 SIGKILL WC，0.09 s 内出现新 WC；AX `Answer 4` 1.5 s 恢复，Short 历史传输 2170 B / 3 ms，随后 Short/Long 点击与两会话内容均恢复。新 WC 最终 474.4，整树（高 GPU 态）1056.695，比同轮切离基线 1546.485 低 **489.790（−31.7%）**；5 s 低 GPU 态时整树 332.729（−78.5%）。残余仍约 1.06 GiB（GPU 486.2 + WC 474.4 + main 84.5 + 其他约 12），离 10× 目标仍远。
- **r3 的 owned GPU 进程在 open 后退出/消失**，所以 r3 的滚动、切离、B1 都是**四进程下界**（不含 GPU）；r3 用于复核 WC/main、滚轮驱动与 B1 恢复，**主基线取 r2 完整五进程样本**。r3 同机出现的外来 WebKit GPU 已由 owned-PID 过滤排除，详见限制。

## 1. 构建、二进制与可复现性

在 worktree `/Users/geilige/future-os/.worktrees/tenx-release-memory` 的 `perf/tenx-release-memory` 分支（基线 HEAD `1f5da89a5`）构建；未改动主工作区、未覆盖用户在用的 debug 二进制。

| 项 | 值 |
|---|---|
| 前端依赖 | `npm ci --no-audit --no-fund`，13 s，rc 0（`results/npm-ci.log`） |
| 生产前端 | `cd desktop && npm run build`，2.5 s；Vite 生产 bundle + `stabilize-dist-mtimes` + `check-streaming-worker`；日志末行 `Production streaming Markdown worker: DOM-free startup, incremental table parsing and finalization passed.`（`results/frontend-build.log`） |
| Rust 工具链 | rustup `1.99.1-aarch64-apple-darwin`（把 `$HOME/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin` 置于 PATH 前；Homebrew cargo 1.96 会遮蔽，见 `.future/memory/toolchain-rust-macos.md`） |
| Rust 构建 | `FUTURE_VERSION="$(node scripts/version.mjs)"`（`0.0.2-1f5da89a5+local`）；`cargo build --release -p futureos --features custom-protocol -j 12`；**191 s（3m11s），rc 0**（`results/rust-build.log`） |
| 二进制路径 | `/Users/geilige/future-os/.worktrees/tenx-release-memory/target/release/futureos`（arm64 裸二进制，无 `.app` bundle；前端 dist 已嵌入，custom protocol） |
| 大小 / mtime | 78,735,792 bytes；2026-12-21T19:56:15Z |
| SHA-256 | `e1bd0adc7639ce5d06520906020c88688078dfdd5a60f2b67b57b1afb045bfa5` |
| 版本证据 | `futureos --version` 不是受支持选项（rc 1 打印 usage）；desktop 日志实际记录 `version":"0.0.2-1f5da89a5+local"`（r2 日志 PID 2373） |

构建环境：macOS 26.6.2（25G83），Darwin 25.6.0，Apple M3 Ultra / 32 核 arm64。release 没有 Vite dev 探针，也没有自定义 probe；所有交互正确性以 **macOS AX 文本、窗口/侧栏标题、desktop.log 中的 history transfer 事件** 交叉验证。

## 2. 隔离、夹具与进程保护

- 每次运行使用独立 `HOME` / `FUTURE_HOME`（在 `benchmark/tenx/release-memory/tmp/tenx-release-memory-*/sample-1/future` 下）、独立随机 gRPC 端口（r2=**58668**，r3=**59868**）、`FUTURE_DESKTOP_AGENT_MODE=bind`、独立进程组。fresh 基线在空的隔离 home 启动；正式样本复制同一已导入模板后再启动。
- **夹具**：同一 10k/4 消息夹具，legacy agent 导入后模板计数为 `sessions=2, entries=10006, runs=5002, threads=3, titles=['Long Session','Short Session']`。Long session `thread-20261222-035942-3bed7b9b135848ee`（agent session `11111111-1111-4111-8111-111111111111`，10000 条用户/历史消息），Short session `thread-20261222-035937-69eb51ce305a46a3`（`22222222-2222-4222-8222-222222222222`，4 条消息）。模板目录 `tmp/tenx-release-memory-50in471u/template`。
- 模板只在第一次（r1）导入一次：首次导入日志 `FutureOS: imported 2 session(s) (5002 runs) out of 2 agent session(s)`（19:59:43Z，应用 19:57:02Z 启动，含 agent 启动约 161 s）。r2/r3 通过 `--template-from` 复用该模板，样本内 `import_seconds=0`，避免重复等导入。
- r1 是首次完整运行的 fresh 阶段：工具调用 120 s 超时导致进程被留在后台，随后用 `tmp/cleanup_orphan.py` 结束该孤立进程并 checkpoint SQLite；r1 只用于 fresh 基线，完整轨迹取之后的 r2/r3。
- **用户进程未触碰**：运行前后 `futureos` PID 25332 一直存活；用户 WebKit PIDs `[25380, 25381, 25382, 68339, 75978, 75979, 90581, 90582, 90583]` 未被结束。r2 cleanup 新 WebKit 剩余 `[]`；r2 测试进程 `2373,2381,2384,2386,2387,17788` 已全部结束。r3 测试进程 `37470,37478,37481,37483,37484,78489` 已全部结束（见 `ps` 核对），cleanup 时新出现的外来 GPU PID `86804`（在应用退出前后被同机其他 WebKit 活动创建，非本测试 owned）保留未杀，不参与 r3 轨迹。
- 屏幕状态：r2/r3 初始 `frontmostName=Google Chrome`；测量前在脚本外做过 `caffeinate -u -t 3` + `wake_display` 解锁。脚本内 `wake_attempts_total=0`，每次激活与滚轮批次的 `screen_before` 都是 `sessionLocked=None`（未锁）、`displayAsleep=0`、`frontmostPid==本应用 main PID`。
- r2：20:01:30Z–20:14:54Z（样本 20:01:49Z–20:14:46Z，777.76 s）；r3：20:19:04Z–20:34:13Z（样本 20:19:24Z–20:34:05Z，881.56 s）。原始 JSON、日志、vmmap holders 在 gitignored 的 `results/`；样本日志与模板在 gitignored 的 `tmp/`。

## 3. 驱动保真（原生 CGEvent 滚轮 + AX）

释放版无 Vite 探针，因此不使用任何页面内 JS 状态；驱动与恢复判据全部是真实桌面事件和 AX/日志：

- **原生滚轮**：每个批次执行 `ax_helper wheel <app_pid> 20 600`（`units=pixel, count=20, delta=600`，WindowServer CGEvent，20 格 × 600 px）。批次中持续读 `screen_state` 检查前台属于本应用、未锁屏、未休眠；若锁屏则唤醒（本轮实际 0 次）。
- **r2**：`attempts=41, batches=41, scroll_errors=[], wheel rc=[0]`，41/41 批次 `frontmost==pid`，批次时长中位数 **1.193 s**，滚动总耗时 **102.45 s**。旧页游标从 `older_page_count_before=0` 到 `after=30`；`request_count 1→31`；`older_before_cursors` 为 `Some(9981), Some(9961), … , Some(9401)`（每页 20 条，共 30 页）。
- **r3**：`attempts=62, batches=62, scroll_errors=[], wheel rc=[0]`，62/62 批次 `frontmost==pid`，批次中位数 **1.195 s**，总耗时 **210.92 s**；旧页 `0→30`，同样的 `Some(9981)…Some(9401)` 游标；`request_count 1→34`（除 30 个旧页外，期间另有 3 次非旧页请求，`older_page_count` 仍严格为 30）。
- **fresh/open 交互**：空启动后 AX 看到设置界面（r3 `ui_marker=设置`）；导入模板后窗口出现 0.54 s（r2）/0.53 s（r3），embedded agent ready 0.51 s，侧栏 `Long Session` 标记 1.81 s / 1.87 s。点击 Long 后 AX 文本 `Answer 10000` 为 **True**，耗时 **0.049 s**（r2）/ **0.059 s**（r3）；两侧栏 `Long Session`、`Short Session` 都可见。
- **切离**：用 AX `press Short Session` 切到短会话；AX `Answer 4` 为 **True**（r2 0.044 s / r3 0.042 s），Long 的 `Answer 10000` 变为 **False**，两侧栏仍可见。这是“切离长会话但保持应用/WebView 存活”的判据。
- **恢复/可操作判据**：B1 后 AX 轮询 `Answer 4` 恢复；短暂等待后实际按 AX 点击 Short、Long、再 Short 都返回 `pressed: … error=0` 且对应 `Answer 4` / `Answer 10000` 再次为 True；desktop.log 同时出现 `history_transfer_requested` / `history_transfer_prepared`。release 没有 `pageLoadId` / `threadCache` 探针，因此不声称验证了内部对象标识，只声称 **AX 可见内容、切换可用性与 history 传输可用性已恢复**。

## 4. Fresh（空隔离启动，vmmap 3 次重复取中位）

| 运行 | total | main | watchdog | GPU | net | WC |
|---|---:|---:|---:|---:|---:|---:|
| r1（首次中断前 fresh） | 692.813 | 74.0 | 5.359 | 480.3 | 5.954 | 127.2 |
| r2 | 711.318 | 74.0 | 5.359 | 498.6 | 6.359 | 127.0 |
| r3 | 714.113 | 79.5 | 5.406 | 496.5 | 5.907 | 126.8 |
| **中位数** | **711.318** | **74.0** | **5.359** | **496.5** | **5.954** | **127.0** |

注意：total 中位数是三次 total 的中位数，其他列是各角色三次采样中位数，故角色中位数相加不等于 total 中位数（各样本 GPU 高态在 480.3–498.6 间波动）。release 空启动的 GPU 已处于高态，约占 fresh total 的 70%；WC 仅约 127。

## 5. Open（点击 Long Session，静置 3 s）

| 运行 | total | main | watchdog | GPU | net | WC | AX `Answer 10000`（耗时） |
|---|---:|---:|---:|---:|---:|---:|---|
| r2 | 350.069 | 93.4 | 5.359 | 20.7 | 6.110 | 224.5 | True（0.049 s） |
| r3 | 340.907 | 89.1 | 5.375 | 20.7 | 6.032 | 219.7 | True（0.059 s） |
| 中位数 | 345.488 | 91.25 | 5.367 | 20.7 | 6.071 | 222.1 | — |

r3 open 时 owned 进程树含 GPU PID **37481**（20.7，低态）；该进程之后在滚动开始前消失，因此 r3 后续不再有可归属的 GPU。open 时 GPU 低态 20.7，和 fresh 的高态形成鲜明对比。

## 6. 滚动新增 30 旧页

每批 20 格 × 600 px 原生滚轮；每 10 页 / 20 页 / 30 页记一次 vmmap，滚完立即记录的快照后再静置 3 s 取最终滚动值。

| 运行 | 阶段 | 耗时 s | total | main | watchdog | GPU | net | WC |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| r2 | checkpoint 10 页 | 35.52 | 1366.254 | 79.1 | 5.359 | 505.1 | 6.095 | 770.6 |
| r2 | checkpoint 20 页 | 71.28 | 1724.369 | 80.0 | 5.359 | 506.5 | 6.110 | 1126.4 |
| r2 | checkpoint 30 页 | 102.45 | 2134.585 | 76.9 | 5.359 | 510.2 | 6.126 | 1536.0 |
| r2 | 完成并静置 3 s | 102.45 | **1545.285** | 76.8 | 5.359 | 23.4 | 6.126 | **1433.6** |
| r3（四进程下界） | checkpoint 10 页 | 100.11 | 583.054 | 81.1 | 5.375 | — | 7.079 | 489.5 |
| r3 | checkpoint 20 页 | 175.15 | 1232.554 | 93.7 | 5.375 | — | 7.079 | 1126.4 |
| r3 | checkpoint 30 页 | 210.91 | 1424.970 | 81.3 | 5.375 | — | 7.095 | 1331.2 |
| r3 | 完成并静置 3 s | 210.92 | **1529.970** | 83.9 | 5.375 | — | 7.095 | **1433.6** |

观察：r2 与 r3 最终 WebContent 都恰好为 **1433.6**（r2 checkpoint 30 页时曾到 1536.0，静置后回落到 1433.6）；GPU 在 r2 的 checkpoint 是 505–510 高态，静置 3 s 时落到 23.4 低态，因此 r2 滚动最终 total（1545.285）比 checkpoint 30 页（2134.585）低 589.3。r3 没有 owned GPU，耗时 210.92 s / 62 批比 r2 慢约一倍，最终四进程 total 1529.970。

## 7. 切离基线（Short Session 保持存活，0–300 s）

### r2 主样本（完整五进程；30 s / 60 s 为按 owned PID 过滤后的值）

| offset s | total | main | watchdog | GPU | net | WC |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 1546.685 | 77.4 | 5.359 | 24.2 | 6.126 | 1433.6 |
| 10 | 1548.385 | 77.3 | 5.359 | 26.0 | 6.126 | 1433.6 |
| 30 | **2027.185** | 78.7 | 5.359 | 503.4 | 6.126 | 1433.6 |
| 60 | **2025.485** | 74.2 | 5.359 | 506.2 | 6.126 | 1433.6 |
| 120 | 1542.185 | 72.6 | 5.359 | 24.5 | 6.126 | 1433.6 |
| 180 | 1442.685 | 74.5 | 5.359 | 25.5 | 6.126 | 1331.2 |
| 240 | 1442.085 | 74.9 | 5.359 | 24.5 | 6.126 | 1331.2 |
| 300 | **1546.485** | 76.0 | 5.359 | 25.4 | 6.126 | 1433.6 |

- r2 原始 JSON 在 30 s / 60 s 混入了同机外来的 WebKit XPC 子进程（r2 跑在加入 owned-PID 过滤之前的脚本版本）：30 s raw total **2536.863** = 本应用 2027.185 + 外来 GPU 482.4（PID 6389）+ 外来 net 4.578（6390）+ 外来 WC 11.6/11.1（6391/6392）；60 s raw **2035.985** 含外来 GPU 10.5（6389）等。表中为只保留本测试进程 `main=2373, wd=2381, GPU=2384, net=2386, WC=2387` 的修正值；raw 值保留在原始 JSON / `r2-analysis.txt`。
- 300 s 中位数采样后紧接着的 holder 采样抓到 WC **1331.2**、GPU **24.4**、main **76.0**；WC 在同一轮 1331.2 ↔ 1433.6 之间切换（180/240 s 为 1331.2，0/10/30/60/120/300 s 为 1433.6），GPU 10–60 s 高态 ~503–506，120–300 s 回落低态 24–25。r2 切离 300 s total 1546.485 比 **m2 debug 中位数 1845.625 低 299.140（−16.2%）**，比 **native debug 原切离 2053.501 低 507.016（−24.7%）**。

### r3 第二样本（owned GPU 已退出，四进程下界）

| offset s | total（不含 GPU） | main | watchdog | GPU | net | WC |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 1533.563 | 87.4 | 5.375 | — | 7.188 | 1433.6 |
| 10 | 1431.670 | 88.0 | 5.375 | — | 7.095 | 1331.2 |
| 30 | 1419.970 | 76.3 | 5.375 | — | 7.095 | 1331.2 |
| 60 | 1421.270 | 77.6 | 5.375 | — | 7.095 | 1331.2 |
| 120 | 1420.670 | 77.0 | 5.375 | — | 7.095 | 1331.2 |
| 180 | 1420.470 | 76.8 | 5.375 | — | 7.095 | 1331.2 |
| 240 | 1427.001 | 83.3 | 5.375 | — | 7.126 | 1331.2 |
| 300 | **1425.485** | 81.8 | 5.375 | — | 7.110 | 1331.2 |

r3 从 10 s 起 WC 就稳定在 1331.2；切离 300 s 比 r3 自身滚动完成值 1529.970 低 104.485（WC 由 1433.6 落到 1331.2）。r3 轨迹期间额外出现但被 owned 过滤排除的外来 GPU PID 采样：`47587`(None)/`48845`(10.6)、`52568`(~498–518)/`53141`(~20–22)、`77332`(~515.5)/`77342`(21.5) 等；它们不属于测试进程树，不计入四进程 total。即使把低态 ~20–22 加上，r3 仍低于两个 debug 切离基线，但 r3 不能代表 GPU 高态整树。

## 8. B1：SIGKILL WebContent 后自动替换与 0–300 s 轨迹

B1 方法：在切离基线 300 s 后，仅 `SIGKILL` 当前 Short 会话的 WebContent PID；保持 main / watchdog / GPU / Networking 与 Short 会话选中状态不变，测量 WebKit/Tauri 自动拉起的**新 WebContent** 内存，以及 AX 是否恢复 Short 内容、是否能再切到 Long/Short。没有注入任何 JS 或 probe。

### 恢复证据

| 项 | r2 | r3 |
|---|---|---|
| 被 kill 的 WC → 新 WC | 2387 → **17788**，0.09 s 出现，旧 PID 0.09 s 后已死 | 37484 → **78489**，0.09 s 出现，旧 PID 已死 |
| main / GPU / net 是否换 PID | main 2373、GPU 2384、net 2386 均不变 | main 37470、net 37483 不变；原 GPU 37481 在滚动前已消失（现在看到的是外来 GPU） |
| AX `Answer 4` 从 kill 恢复 | **1.50 s**，`ax_answer10000_in_short=False`，两侧栏可见 | **2.17 s**，`ax_answer10000_in_short=False`，两侧栏可见 |
| 恢复后立即点 Short | rc 0，`Answer 4=True`，0.044 s | rc 0，`Answer 4=True`，0.035 s |
| 后期交互（全部 AX 验证） | Short→True、Long→`Answer 10000` True（0.043 s）、再 Short→True（0.041 s）；最终 Long=True、Short=True | Short→True、Long→True（0.041 s）、再 Short→True；最终 Long=True、Short=True |
| Short history 传输日志 | `history_transfer_requested` 20:09:20.035Z → `prepared` 20:09:20.038Z：**2170 B，read_ms=3**；JSON 中 short request 计数 1→2 | `requested` 20:28:40.650Z → `prepared` 20:28:40.658Z：**2170 B，read_ms=8**；short request 计数 1→2 |
| 额外重放/刷新（raw 日志；JSON 轮询未覆盖） | 20:09:55Z 又有 3 条 Short prepared（均 2170 B，read_ms=7/4/7 ms）；结尾点击导致 20:14:34Z Long、:38 Short、:40 Long、:44 Short 请求（10011/2170 B） | 同样有 Short/Long 切换日志；最终交互计数未作内存依据 |

说明：r2 的 `history_events_since_kill` 在恢复早期（20:09:20Z）读取，短会话恢复完成时只含 1 次重放；20:09:55Z 的三条 JSON 轮询没纳入，已用各 rotated log 的原始行核对。AX 判据不依赖这些计数。

### r2 B1 内存轨迹（完整五进程）

| offset s | total | main | watchdog | GPU | net | WC（新） |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 812.076 | 81.1 | 5.359 | 496.9 | 6.017 | 222.7 |
| 5 | 332.729 | 81.0 | 5.359 | 25.4 | 5.970 | 215.0 |
| 10 | 837.329 | 81.0 | 5.359 | 510.1 | 5.970 | 234.9 |
| 30 | 805.229 | 78.3 | 5.359 | 502.8 | 5.970 | 212.8 |
| 60 | 1075.044 | 78.3 | 5.359 | 501.5 | 5.985 | 483.9 |
| 120 | 1052.144 | 79.1 | 5.359 | 486.5 | 5.985 | 475.2 |
| 180 | 1051.460 | 79.6 | 5.375 | 485.7 | 5.985 | 474.8 |
| 240 | 1056.995 | 84.5 | 5.375 | 486.5 | 6.220 | 474.4 |
| 300 | **1056.695** | 84.5 | 5.375 | 486.2 | 6.220 | **474.4** |

- 与同轮切离 300 s 基线 1546.485 对比：total **−489.790（−31.7%）**；WC **−959.2（−66.9%）**；GPU **+460.8**；main +8.5；net +0.094；watchdog +0.016。
- 5 s 时 GPU 处于低态 25.4，total 仅 **332.729**（比基线低 1213.756，**−78.5%**）；但之后 GPU 回到 ~486–510 的高态，不能把 332.729 当作 B1 300 s 的稳定整树。new WC 在 60 s 时从 ~213 增到 483.9 并稳定在 474 左右。
- 残余构成（300 s high-GPU 态）：GPU 486.2 + WC 474.4 + main 84.5 + net 6.22 + watchdog 5.375 = 1056.695；即 B1 的残余 ~1.06 GiB 仍主要是 GPU 与新的 WebContent 各约 0.47 GiB。

### r3 B1 内存轨迹（四进程下界，不含 GPU）

| offset s | total（不含 GPU） | main | watchdog | net | WC（新） |
|---:|---:|---:|---:|---:|---:|
| 0 | 321.832 | 85.9 | 5.375 | 7.157 | 223.4 |
| 5 | 313.538 | 85.8 | 5.375 | 7.063 | 215.3 |
| 10 | 306.038 | 85.8 | 5.375 | 7.063 | 207.8 |
| 30 | 265.007 | 75.9 | 5.375 | 7.032 | 176.7 |
| 60 | 299.201 | 78.2 | 5.375 | 7.126 | 208.5 |
| 120 | 334.632 | 78.4 | 5.406 | 7.126 | 243.7 |
| 180 | 375.932 | 78.5 | 5.406 | 7.126 | 284.9 |
| 240 | 282.332 | 78.5 | 5.406 | 7.126 | 191.3 |
| 300 | **281.432** | 80.2 | 5.406 | 7.126 | **188.7** |

- 与 r3 切离 300 s（1425.485、WC 1331.2）对比：四进程 total **−1144.053（−80.3%）**，WC **−1142.5（−85.8%）**。r3 的新 WC 在 300 s 仅 188.7，与 r2 新 WC 474.4 不同——说明 B1 新 WC 自身也有状态/页面缓存波动；r3 total 不含 GPU，r3 raw 若加入当时被排除的外来 GPU（~29.4 + ~22.6）则 final raw 333.432，但仍不是本测试 owned GPU 高态。
- r3 同样通过最终 AX Long/Short 双 True、连续切换，证明功能恢复。

## 9. vmmap holder 归因（r2）

以下为 r2 关键点的 vmmap `-summary` 与 region holders 摘要（单位 MiB；`res`=resident，`dirty`=dirty；详细在 `results/r2-holders.txt`）：

- **open**：main holder footprint 93.5，`DefaultMallocZone` res 60.4 / dirty 60.4、~206k allocs；WC holder footprint **248.8**（同时刻中位采样 224.5），其中 `WebKit Malloc` region res 196.8 / dirty 135.2、graphics res 186.5 / dirty 92.6、zone res 209.2 / dirty 146.6（~328k allocs，allocated 4198.4）；GPU 低态 20.5（peak 521.5）。
- **scroll（30 页静置）**：main 76.8；WC **1433.6**，`WebKit Malloc` region res 380.8 / dirty 250.1 / swap 0（virtual 4608），graphics res **1126.4** / dirty **1126.4** / swap 35.5，zone res 401.0 / dirty 260.4（~364k allocs），JS JIT res 15.7；GPU 低态 23.3（peak 527.3）。**滚动增量约 1.0 GiB 基本是 WC 的 graphics region**，与 debug 结论一致。
- **close 300 s**：main 76.0；WC 中位采样 1433.6、紧接 holder 抓到 1331.2（振荡）；`WebKit Malloc` region res 386.5 / dirty 248.0，graphics res 1228.8 / dirty 1126.4 / swap 35.5，zone res 406.7 / dirty 258.2（~399k allocs）；GPU 低态 24.4（peak 527.3），GPU graphics res 168.8 / dirty 8.75。
- **B1 300 s**：main 84.5；新 WC **474.4**，`WebKit Malloc` region res 524.7 / dirty 371.3（virtual 4710.4），graphics res 145.5 / dirty 76.9，zone res 541.6 / dirty 386.2（~511k allocs），JIT res 12.5；GPU 高态 **486.3**（peak 527.3），其中 `owned unmapped (graphics)` res **457.3** / dirty **457.3**（51 regions），IOAccelerator 5.609 dirty，WebKit Malloc 2.969。即 B1 后 GPU 的高态本身主要也是 graphics region 457.3，叠在新 WC 的 zone 541.6 之上。

## 10. release 日志中的 history 读取延迟（补充 D3 观测）

从 r2 样本 `desktop.log*` 所有轮转文件按 `transfer_id` 去重（release 无 probe，以服务端日志计）：

- 共 40 条 `history_transfer_requested`（30 条 `before=Some(...)` 旧页 + 10 条 `before=None`）与 40 条 `history_transfer_prepared`。
- 滚动期间 30 条旧页传输：每页 **10002–10003 B**，`read_ms` min **55** / p50 **63** / max **88** ms。
- 全部 40 条 prepared：`read_ms` min 1 / p50 62 / max 88 ms。
- open 首次 Long 历史 prepared：**10011 B，read_ms 69**（r2；r3 为 60 ms）。B1 后 Long 再次 prepared：10011 B，read_ms 80 / 54 ms。
- Short（4 消息，2170 B）在 r2 共有 7 次 prepared（恢复、重复刷新、结尾切换），`read_ms` **1–7** ms（中位 3 ms）。r3 Short 恢复为 2170 B / 8 ms。

这解释了 release 打开/恢复在交互层面很快（AX 0.05 s 内、Short 恢复 1.5–2.2 s），但滚动页的内存增量仍由 WebContent graphics 决定。

## 11. 与 debug 基线对比

| 指标 | release | debug 对照 | 差值 |
|---|---:|---:|---:|
| open | r2 350.069 / r3 340.907，中位 **345.488** | m2 中位 **533.125**（long-memory） | **−187.637（−35.2%）** |
| open | 同上 | native debug **466.401**（webview-native） | **−120.913（−25.9%）** |
| scroll 30 旧页静置 3 s | r2 **1545.285**（五进程）/ r3 1529.970（四进程） | m2 中位 **1663.025** | r2 **−117.740（−7.1%）**；r3 −133.055（−8.0%） |
| scroll 静置 3 s | r2 1545.285 | native debug 静置 **1492.801**（WC 1331.2、GPU 26.1、main 103.0） | r2 **+52.484（+3.5%）**；r3 +37.169（四进程，不含 GPU） |
| 切离 300 s | r2 **1546.485** | m2 中位 **1845.625** | **−299.140（−16.2%）** |
| 切离 300 s | r2 **1546.485** | native debug 原切离 **2053.501** | **−507.016（−24.7%）** |
| 切离 300 s | r3 1425.485（四进程下界） | native debug 2053.501 | −628.016（−30.6%，不含 GPU） |

说明：相对 native debug 滚动静置值 +52.5 MiB（+3.5%）来自 WC 1433.6 vs 1331.2（+102.4）的页面内存状态差异，被 main（76.8 vs 103.0，−26.2）、net（6.126 vs 25.5）、GPU（23.4 vs 26.1）抵消；不是 release main/GPU 回归。相对 m2 三指标与 native debug open/close 300 s，release 全部更低。

## 12. 发现与限制

1. **release 没有把 WebContent 翻页内存变小**：30 页后 r2/r3 WC 均到 1433.6（r2 checkpoint 1536.0），graphics region 1126.4 dirty 占绝对主体。Debug→Release 的明显收益主要来自 main 约 −25~−35 MiB、open/fresh WC 更小，以及滚动完成时 GPU/net 恰好处于低态。
2. **GPU 双峰决定“整树”数字**：低态 ~20–29 vs 高态 ~486–510（差约 460 MiB），甚至在 5 s 内切换（r2 B1 0 s 496.9 → 5 s 25.4 → 10 s 510.1）；r2 切离 0–300 s 与 B1 0–300 s 都出现这一振荡。GPU 高态还包含 `owned unmapped (graphics)` 457.3，B1 后依然存在。
3. **B1 是有效的 WebContent 替换降内存，但单次结果仍约 1 GiB**：r2 新 WC 474.4（−959.2）、高 GPU 态整树 1056.695（−31.7%）；5 s 低 GPU 态 332.729；r3 四进程 281.432 / WC 188.7。新 WC 在 60–120 s 会重新增长到 ~474（r2）或保持 ~189（r3），加上 GPU 高态，10× 目标需要继续处理 WC 与 GPU 的 graphics/zone 预算（以及本任务范围之外的产品代码优化）。
4. **r3 GPU owned 进程消失的原因未定**：r3 open 的 GPU 37481 在滚动前退出；之后同机周期出现两两成对的外来 GPU（~500 高态 + ~21 低态，随时间换 PID），由 owned-PID 过滤排除。无法断言 37481 是同机共享 GPU、正常回收还是其他进程替代；所以 **r3 仅作四进程下界/重复性证据**，不把任何外来 GPU 加进 r3 数字。也没有第二次“完整五进程且 GPU 全程在树”的样本，故不报告双样本中位 total；r2 raw 30/60 s 的跨进程污染已显式修正。
5. **无 Vite probe 的验证边界**：release 以 AX 文本、窗口/侧栏标题、desktop.log 传输事件为准；不能像 debug probe 那样读 `pageLoadId` / `threadCache`，也不能在 release 内直接观察 React 渲染帧。B1 核心恢复证据（1.5/2.17 s AX Answer 4、Short/Long 反复切换、2170 B history prepared）已具备；额外 20:09:55Z 的重复刷新说明恢复后短时间内可能有不止一次重放，但未导致崩溃或不可用。
6. **环境与打包边界**：同一宿主机同时有其他 WebKit 活动（外来 XPC PIDs），已用固定 owned-PID 集合过滤；屏幕是真实桌面，测量时锁屏/休眠检查均通过。构建产物是 release 裸二进制（嵌入 dist），未打 `.app` 包；包签名/沙箱相关差异未在此轮覆盖。r1 仅 fresh（工具超时中断后清理），完整轨迹仅 r2/r3。

## 13. 复现

```bash
cd /Users/geilige/future-os/.worktrees/tenx-release-memory
npm ci --no-audit --no-fund
(cd desktop && npm run build)
export PATH="$HOME/.rustup/toolchains/1.99.1-aarch64-apple-darwin/bin:$PATH"
export FUTURE_VERSION="$(node scripts/version.mjs)"
cargo build --release -p futureos --features custom-protocol -j 12

# 首次会导入 10k/4 模板（约 2–3 分钟）；之后可 --template-from 复用；耗时约 13–15 分钟/轮
python3 -u benchmark/tenx/release-memory/measure_release_memory.py \
  --keep-temp \
  --template-from "$PWD/benchmark/tenx/release-memory/tmp/tenx-release-memory-50in471u/template" \
  --json-out benchmark/tenx/release-memory/results/<run>.json \
  > benchmark/tenx/release-memory/results/<run>.log 2>&1
```

脚本只用隔离 `HOME`/`FUTURE_HOME`、随机端口、独立进程组和本测试 own 的 PID；不接管用户正在运行的 FutureOS/Agent。结果归档：`results/r2.json` / `r2.log` / `r2-analysis.txt` / `r2-holders.txt`（主样本），`r3.json` / `r3.log` / `r3-analysis.txt`（第二样本），`r1.log`（仅 fresh），`results/{npm-ci,frontend-build,rust-build}.log`（构建）；原始样本日志在 `tmp/tenx-release-memory-*/sample-1/future/app/logs/`（均 gitignored）。分析辅助脚本 `analyze_r2.py`、`analyze_r3.py`、`holders_r2.py` 也在 `results/`。

## 14. 交付校验

- **RELEASE_MEMORY_VERIFIED** — 生产 release 二进制 `target/release/futureos`（sha256 `e1bd0adc…bfa5`）在隔离 HOME/FUTURE_HOME、随机端口、真实桌面下完成 fresh/open/原生 CGEvent 滚轮 30 旧页/切离 300 s/B1 300 s 全流程（r2 完整五进程、r3 四进程复核），无 Vite 探针依赖，AX 与日志恢复判据齐全。
- **BASELINE_MEASURED** — fresh 三样本（692.813 / 711.318 / 714.113，中位 711.318）；open r2/r3 350.069 / 340.907（中位 345.488）；滚动静置 r2 1545.285（WC 1433.6）/ r3 1529.970（四进程，WC 1433.6）；切离 300 s r2 1546.485（WC 1433.6，GPU 25.4）/ r3 1425.485（四进程，WC 1331.2）；B1 300 s r2 1056.695（WC 474.4、GPU 486.2）/ r3 281.432（四进程，WC 188.7）。所有原始快照与 holders 已归档。
- **FINDINGS_RECORDED** — release WC 高水位未降（graphics region 1126.4 dirty 主导）；main/fresh WC 与 open/close 降低；GPU 20–29 ↔ 486–510 双峰主导方差；B1 有效（r2 −31.7% total，−66.9% WC；5 s 低 GPU 态 332.729）但高 GPU 态残余约 1.06 GiB；r2 raw 30/60 s 外来 PID 污染与 r3 owned GPU 消失已记录并量化；history 读取延迟（旧页 10002–10003 B，55–88 ms；Short 2170 B，1–7 ms）已记录。
- **NO_REGRESSION** — 相对已发布 m2 debug 中位数：open −35.2%、scroll −7.1%、切离 300 s −16.2%；相对 native debug：open −25.9%、切离 300 s −24.7%；仅 scroll 静置相对 native debug +52.5 MiB（+3.5%），归因于 WC 1433.6 vs 1331.2 的页面内存状态而非 main/GPU 回归（main 76.8 vs 103.0，GPU 23.4 vs 26.1）。B1 后 AX 内容/切换/Short history 恢复，无功能回归证据。
- **TESTS_RUN** — `python3 -m py_compile benchmark/tenx/release-memory/measure_release_memory.py` 通过；`node benchmark/tenx/verify.mjs benchmark` → 6 个测试文件 / **33 tests passed**，`benchmark: all commands passed in 20.6s`，rc 0（改前/改后同一套 D2/D4 等 benchmark 测试；本轮未改产品源码，前端生产 build 与 streaming worker 自检已通过）。
- **COMMIT_RECORDED** — 本轮只新增 `benchmark/tenx/release-memory/` 下的脚本、`.gitignore`、`README.md`（`results/`、`tmp/` 由 `.gitignore` 忽略），在 worktree `perf/tenx-release-memory` 做本地 Conventional Commit；**提交 SHA 见本次交接回复**（避免 README 自引用 SHA）。分支未推送、未合并，主工作区未触碰；`git status --short` 除新目录外干净。
