# FutureOS P1 受控长会话内存轨迹（10k 消息，真实桌面）

本目录只增加测量脚本和报告，不改产品代码。目标是在隔离 `HOME`/`FUTURE_HOME` 中预置受控长会话，启动真实 `target/debug/futureos` 桌面，测出打开、滚动翻阅、切离长会话后 5 分钟的整棵进程树 physical footprint 轨迹，并回答：

1. 受控 10k 消息长会话的 `B/F/A/T` 与相对 fresh **130.68 MiB** 基线的增量各是多少？
2. 关闭/切走后谁还持有内存？主进程、WebContent、GPU 各占多少？
3. 保留现有架构，能否在受控长会话 `B` 下达到 10%（`T = 0.1 × B`）目标？下一步做什么？

## 环境与受控夹具

- 测量日期：2026-12-21（UTC 13:23:18–13:42:23，CST 21:23–21:42），脚本完整一次运行耗时 19 分 05 秒。
- 机器：macOS 26.6.2（Darwin 25.6.0），arm64（Apple M1 Max / T6031），32 核，96 GiB。
- 测量二进制（共享主仓 `target/`，未在 worktree 重编产品）：
  - `/Users/geilige/future-os/target/debug/futureos`
  - sha256：`7ef5d1c676cb283b0b5970c0268b7660a6f1a24300c5bc7d9640d0417b65383a`
  - 版本：`0.0.0-4375094aa+local`
- 工作树与分支：`.worktrees/tenx-long-memory`，`perf/tenx-long-memory`（基线 `0f9cc5f76`）。
- 隔离方式：每个 fresh / 样本使用独立临时 `HOME` 和 `FUTURE_HOME`，设置 `FUTURE_DESKTOP_AGENT_MODE=bind`，清除继承的 `FUTURE_AGENT_SOCKET`/`FUTURE_HOME`/`FUTURE_AGENT_GRPC_ADDR`，agent gRPC 使用随机空闲回环端口；桌面用主仓 Vite dev server（`http://127.0.0.1:5173/`），脚本启动并在结束时关闭；只终止本次启动的进程组（含 `--watchdog-helper`），不触碰用户正在运行的 FutureOS（PID 25332 及既有 WebKit PID）。
- 指标口径：**physical footprint**（`/usr/bin/vmmap -summary <pid>` 的 `Physical footprint`）；每个稳定快照连续测 3 次取中位数，脚本同时记录 `ps` RSS 交叉核对。整树足迹为各进程 physical footprint 之和（未跨进程去重共享页）。持有者分析用同一 `vmmap -summary` 的 region / malloc zone 表，只对主进程与 WebContent 做完整持有者采样。
- 受控夹具：向隔离 `FUTURE_HOME/agent/sessions/` 写入合成的 legacy JSONL 长会话，再让真实桌面走产品导入流程生成 `app.db`/`agent.db`：
  - 长会话 `Long Session`：**10,000 条消息**（5,000 轮 user/assistant），正文合计 **1,428,816 字符**，JSONL **3,468,066 B**；内容含中英文 Markdown 标题、段落、行内代码、代码围栏、表格、Unicode。
  - 短会话 `Short Session`：4 条消息，524 字符，1,691 B；用于切离长会话。
  - 首次启动初始化 schema 后再写入 fixture，第二次启动触发 legacy import：`FutureOS: imported 2 session(s) (5002 runs) out of 2 agent session(s)`，导入耗时 **183.04 s**（10k 条消息的慢步骤）。
  - 导入后计数：`sessions=2`、`entries=10006`、`runs=5002`、`threads=3`（默认 `新对话` + `Long Session` + `Short Session`）。
- 交互方式：自带的 `ax_helper.swift`（Swift + Accessibility + CGEvent HID 滚轮）通过真实窗口点击 `Long Session`、发送上翻滚轮、点击 `Short Session`；脚本用 `/usr/bin/caffeinate -d -u -t 1500` 唤醒并保持显示器不休眠，否则滚轮事件不触发旧页加载。
- 三个阶段：
  - **open**：点击 `Long Session`，等待首个历史传输请求稳定并静置 5 s 采样。
  - **scroll**：每次发送 20 格、600 delta 的滚轮事件，直到新增 **30 个**携带非空 `before` 游标的旧页请求（`history_transfer_requested` 且 `span.before = Some(...)`）；在 10/20/30 个新页处记录 checkpoint；完成后静置 3 s 采样。
  - **close**：点击 `Short Session`，即**关闭/切离长会话视图但保持应用运行**，随后在 0/10/30/60/120/180/240/300 s 采样（等待短会话历史静默后开始计时，因此 0 s 样本实际在 close 后约 1–2 s 完成）；300 s 快照连续测 3 次并附带持有者 profile。这里“关闭后 5 分钟”指切离长会话视图后 5 分钟，而不是退出整个应用（退出后进程树消失，无法观察保留对象归属）。
- 重复：脚本完整运行一次，包含 2 个独立隔离样本（复制同一 fixture 模板）；每个样本均完成 30 个新增旧页与 300 s 关闭轨迹。

### 一键复现

```bash
cd /Users/geilige/future-os/.worktrees/tenx-long-memory
python3 benchmark/tenx/long-memory/measure_long_memory.py \
  --messages 10000 --samples 2 --scroll-pages 30 \
  --trajectory 0,10,30,60,120,180,240,300 \
  --json-out /tmp/tenx-long-memory.json
```

需要 macOS 可用 GUI 会话、主仓 `npm install`、`swiftc`、`/usr/bin/vmmap`，且 `127.0.0.1:5173` 未被其他 dev server 占用（脚本可复用同端口的 Vite，但本次由脚本启动）。默认自动清理临时目录、Vite 和测试进程；`--keep-temp` 仅供调试保留。

## LONG_MEMORY_MEASURED：实测结果

### 1. fresh 对照（同一脚本 vs 上一轮已发布基线）

| 进程角色 | 已发布 fresh 基线（P1 `benchmark/tenx/memory`，空数据 idle） | 本次脚本 fresh-loaded（完整 UI 加载后 6 s） |
|---|---:|---:|
| `futureos` 主进程 | 71.30 | 104.0 |
| `--watchdog-helper` | 7.02 | 7.001 |
| WebKit GPU | 11.50 | 613.6 |
| WebKit Networking | 6.26 | 24.4 |
| WebKit WebContent | 34.60 | 293.6 |
| **进程树合计（MiB）** | **130.68** | **1042.601** |

说明：**130.68 MiB 是任务要求的 fresh 基线**（P1 在空隔离数据上等待 embedded Agent 就绪后 3 s 采样，UI 尚未完全加载）。本次脚本的 fresh-loaded 等待 UI 出现 `设置` 且 WebKit 进程齐全后再等 6 s，包含完整 Vite/React UI 与 GPU 合成缓存（本次 GPU 达 613.6 MiB、WebContent 293.6 MiB），因此合计 1042.601 MiB，比 130.68 MiB 高 911.921 MiB。它作为“同脚本 fresh 控制”记录，但不作为主 `F` 相减：fresh-loaded GPU/WebContent 甚至高于长会话 open 时的 GPU/WebContent，存在明显合成缓存噪声；下文核算以 **fresh 130.68 MiB** 为主参考，并同时标注 fresh-loaded 值。

### 2. 两样本分阶段进程树足迹（MiB physical footprint）

| 阶段 | 样本 1 | 样本 2 | 中位数 | 相对 fresh 130.68 增量（样本 1 / 样本 2 / 中位数） |
|---|---:|---:|---:|---:|
| **B_open**（点开长会话、静置） | 580.017 | 486.232 | **533.125** | +449.337 / +355.552 / **+402.445** |
| **B_scroll**（上翻新增 30 旧页） | 1604.917 | 1721.132 | **1663.025** | +1474.237 / +1590.452 / **+1532.345** |
| **B_final**（切到短会话后 5 min） | 1617.617 | 2073.632 | **1845.625** | +1486.937 / +1942.952 / **+1714.945** |

按进程角色拆分（两样本数值与中位数，MiB）：

| 阶段 | 角色 | 样本 1 | 样本 2 | 中位数 |
|---|---|---:|---:|---:|
| open | `futureos` 主进程 | 124.5 | 123.5 | 124.0 |
| open | watchdog | 7.017 | 7.032 | 7.024 |
| open | WebKit GPU | 22.2 | 22.5 | 22.35 |
| open | WebKit Networking | 25.3 | 24.8 | 25.05 |
| open | WebKit WebContent | 401.0 | 308.4 | 354.7 |
| scroll | `futureos` 主进程 | 108.3 | 120.6 | 114.45 |
| scroll | watchdog | 7.017 | 7.032 | 7.024 |
| scroll | WebKit GPU | 29.9 | 31.5 | 30.7 |
| scroll | WebKit Networking | 26.1 | 26.0 | 26.05 |
| scroll | WebKit WebContent | 1433.6 | 1536.0 | 1484.8 |
| final | `futureos` 主进程 | 120.1 | 109.1 | 114.6 |
| final | watchdog | 7.017 | 7.032 | 7.024 |
| final | WebKit GPU | 30.6 | 498.0 | 264.3 |
| final | WebKit Networking | 26.3 | 25.9 | 26.1 |
| final | WebKit WebContent | 1433.6 | 1433.6 | 1433.6 |

滚动 checkpoint（新页 10/20/30 处，每次单次采样，MiB）：

| 样本 | 新页 | 用时 s | 整树 | 主进程 | GPU | WebContent |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 10 | 35.33 | 1637.817 | 128.3 | 515.3 | 960.7 |
| 1 | 20 | 70.70 | 1871.217 | 107.6 | 501.3 | 1228.8 |
| 1 | 30 | 106.25 | 2078.817 | 108.4 | 503.7 | 1433.6 |
| 2 | 10 | 49.56 | 1489.332 | 103.9 | 497.5 | 856.6 |
| 2 | 20 | 85.48 | 1865.032 | 105.9 | 499.3 | 1228.8 |
| 2 | 30 | 117.44 | 2278.432 | 108.3 | 500.0 | 1638.4 |

滚动完成情况：

- 样本 1：`scroll_elapsed=106.26 s`，42 批滚轮，打开时长会话初始没有旧页（`older_before=0`），新增 30 页，最终 `older_after=30`，游标从 `Some(9981)` 到 `Some(9401)`，0 次滚动错误。
- 样本 2：`scroll_elapsed=117.45 s`，44 批滚轮；open 阶段应用已自动补了 3 个旧页（`older_before=3`，初始请求总数 4），滚动再新增 30 页，最终 `older_after=33`，游标 `Some(9981)`–`Some(9341)`，0 次滚动错误。样本 2 多出的 3 个旧页使 scroll 时 WebContent 高约 102.4 MiB 一档（final 两样本均为 1433.6 MiB），但两样本均满足“新增 30 个旧页”。

### 3. 切离长会话后 5 分钟轨迹（MiB，按 `offset_sec`）

样本 1（总足迹 / 主进程 / GPU / WebContent）：

| offset s | 整树 | 主进程 | GPU | WebContent |
|---:|---:|---:|---:|---:|
| 0 | 2184.417 | 110.5 | 503.5 | 1536.0 |
| 10 | 2067.617 | 110.8 | 489.4 | 1433.6 |
| 30 | 2069.117 | 112.7 | 489.6 | 1433.6 |
| 60 | 1608.417 | 110.5 | 31.0 | 1433.6 |
| 120 | 2172.417 | 113.0 | 490.1 | 1536.0 |
| 180 | 1607.517 | 110.0 | 30.6 | 1433.6 |
| 240 | 1616.917 | 119.0 | 31.0 | 1433.6 |
| 300 | **1617.617** | **120.1** | **30.6** | **1433.6** |

样本 2：

| offset s | 整树 | 主进程 | GPU | WebContent |
|---:|---:|---:|---:|---:|
| 0 | 2297.332 | 123.1 | 502.9 | 1638.4 |
| 10 | 2194.032 | 124.9 | 500.1 | 1536.0 |
| 30 | 2193.532 | 124.9 | 499.7 | 1536.0 |
| 60 | 2283.732 | 113.5 | 498.8 | 1638.4 |
| 120 | 2277.732 | 109.9 | 496.5 | 1638.4 |
| 180 | 2276.532 | 108.2 | 497.0 | 1638.4 |
| 240 | 2082.532 | 113.0 | 503.0 | 1433.6 |
| 300 | **2073.632** | **109.1** | **498.0** | **1433.6** |

两样本 watchdog 恒为约 7.02 MiB，Networking 恒为约 26–27 MiB；每行剩余约 33 MiB 为这两项。5 分钟内主进程、WebContent 基本不再下降：主进程稳定在 108–125 MiB；WebContent 稳定在 1433.6–1638.4 MiB。GPU 在约 30 MiB 与约 490–503 MiB 之间反复跳变（样本 1 在 60 s 降到 31、120 s 又回 490、180 s 后再降 30.6；样本 2 全程保持约 498 MiB），导致样本 2 final 比样本 1 高 456.015 MiB，其中 GPU 单独贡献 +467.4 MiB。

## MEMORY_ACCOUNTING_RECORDED：B / F / A / T 核算

口径：

- `B` = 当前产品在某一阶段的整棵进程树 physical footprint（取 2 个样本中位数，并列出原始值）。
- `F` = 完整功能必须常驻的底座；本报告主参考取 P1 已发布 fresh 隔离桌面 **130.68 MiB**。同脚本 fresh-loaded 实测 1042.601 MiB 作为噪声较高的对照单列。
- `A` 同时记录三种口径：
  - `A_retained = 14.75 MiB`：P1 用生产 Markdown Worker bundle 在独立 Node 进程测得的保留堆增量，作为“最小活跃内容”的乐观下界；
  - `A_footprint = 513.25 MiB`：P1 Worker 进程 OS footprint 增量，含 V8 分配器未归还页，作为保守上界；
  - `A_actual = B - F_published`：本次受控长会话相对 fresh 130.68 MiB 的**实测增量**（即实际长会话把整棵树推高了多少）。
- `T` = 设计第 8 节的 10% 目标。按“同一设备、同一任务”取 `T = 0.1 × B`（每个阶段自己的旧版整体足迹的 10%）；同时给出若仍用 fresh 底座作 B 时的 `T_fresh = 0.1 × 130.68 = 13.07 MiB` 供对照。

| 阶段 | B 样本 1 / 2（中位数） | 相对 fresh 130.68 增量（=A_actual，中位数） | T = 0.1×B | F（fresh） | F + A_retained | (F+A_retained) − T | F + A_actual = B | B − T（10% 目标需再降） |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| open | 580.017 / 486.232 (**533.125**) | +402.445 | **53.313** | 130.68 | 145.43（14.75 + 130.68） | **+92.118（超 T）** | 533.124 | 479.812 |
| scroll | 1604.917 / 1721.132 (**1663.025**) | +1532.345 | **166.302** | 130.68 | 145.43 | **−20.872（低于 T 20.87）** | 1663.024 | 1496.722 |
| final（5 min） | 1617.617 / 2073.632 (**1845.625**) | +1714.945 | **184.562** | 130.68 | 145.43 | **−39.132（低于 T 39.13）** | 1845.624 | 1661.062 |

补充核算：

- 相对 **fresh 130.68 MiB**：open 中位数 +402.445 MiB（+308%，样本区间 +272%–+344%）；scroll +1532.345 MiB（+1173%，区间 +1128%–+1217%）；final +1714.945 MiB（+1312%，区间 +1138%–+1487%）。
- 相对 **T_fresh = 13.07 MiB**：open 533.125 是它的 40.8×，scroll 1663.025 是 127.3×，final 1845.625 是 141.2×。
- 若把 P1 Worker 的 `A_footprint = 513.25 MiB` 代入：`F + A_footprint = 643.93 MiB`，在 open 已超 T 590.62 MiB，在 scroll 超 T 477.63 MiB，在 final 超 T 459.37 MiB。但本次真实 WebContent 在 scroll 后持有远大于 513 MiB 的图形/Malloc 区域（见下节），所以 513.25 也仍低估真实长会话持有量。
- **核算结论**：在受控长会话 `B` 下，`F + A_retained` 只有在 scroll/final 才勉强低于 `T`，余量仅 20.87/39.13 MiB；而真实 `B` 是 `T` 的 10 倍，原因是实测活跃内容 `A_actual` 达到 402–1715 MiB，并不是 14.75 MiB。open 阶段即使活跃内容为零，单是 fresh 底座 `F = 130.68` 也已超过 `T_open = 53.31`，现有桌面底座本身就无法满足 open 的 10% 目标。

## 持有者定位：关闭后谁还在持有

### WebContent（决定性持有者）

两样本各阶段 WebContent physical footprint、`vmmap` 顶部 region 与 malloc zone（MiB）：

| 样本/阶段 | footprint | WebKit Malloc region（resident / dirty / swapped） | owned unmapped (graphics)（resident / dirty / swapped） | WebKit Malloc zone（resident / dirty / swapped / alloc 次数 / 累计 bytes） |
|---|---:|---:|---:|---:|
| S1 open | 401.0 | 411.0 / 294.0 / 0.0 | 169.8 / 67.9 / 0.0 | 426.7 / 308.8 / 0.0 / 557,303 / 4403.2 |
| S1 scroll | 1433.6 | 501.3 / 185.8 / 21.1 | 1126.4 / 1024.0 / 144.2 | 517.0 / 201.0 / 22.8 / 783,731 / 4403.2 |
| S1 final 300 s | 1433.6 | 363.2 / 198.9 / 41.9 | 143.9 / 72.9 / **1126.4** | 375.8 / 208.1 / 44.4 / 516,644 / 4300.8 |
| S2 open | 308.4 | 421.0 / 197.5 / 0.0 | 234.3 / 76.7 / 0.0 | 437.3 / 212.4 / 0.0 / 572,388 / 4300.8 |
| S2 scroll | 1536.0 | 472.8 / 230.3 / 21.2 | 1228.8 / 1126.4 / 144.2 | 489.0 / 246.2 / 22.4 / 581,781 / 4300.8 |
| S2 final 300 s | 1433.6 | 517.4 / 168.1 / 14.9 | 154.1 / 79.8 / **1228.8** | 496.5 / 172.5 / 15.8 / 502,909 / 4300.8 |

要点：

- scroll 后 WebContent 从 open 的 308–401 MiB 涨到 1433.6–1536.0 MiB（占整树 86%–90%）。最大持有项是 **`owned unmapped (graphics)` + `WebKit Malloc`**：scroll 时 graphics resident 1126.4–1228.8 MiB（dirty 1024.0–1126.4 MiB），WebKit Malloc resident 472.8–501.3 MiB（dirty 185.8–230.3 MiB）。`JS JIT generated code` 只有约 11–13 MiB resident，`JS VM Gigacage` 约 2 MiB resident，不是主要持有者。
- 切走 5 分钟后（final），WebContent footprint 仍是 1433.6 MiB，**没有归还**。`owned unmapped (graphics)` 的 resident 从 1126–1229 MiB 降到 144–154 MiB，但 swapped 升到 1126.4–1228.8 MiB；也就是图形页主要被换出而不是释放，physical footprint 仍然计入。WebKit Malloc 仍保留 363–517 MiB resident / 168–199 MiB dirty（另有 15–42 MiB swapped），malloc zone 仍有约 50 万次 allocation、约 4.3 GiB 累计分配量，说明 WebKit 分配器与图形资源在切走后仍由 WebContent 持有，JS 堆不是唯一来源。
- open 阶段 WebContent 已有 308–401 MiB，其中 WebKit Malloc zone 427–437 MiB 及大量小对象；scroll 新增的主要是 graphics 区域（约 +0.9–1.0 GiB resident）与 WebKit Malloc 增长。

### 主进程、watchdog、Networking、GPU

- **`futureos` 主进程**：open 124.5/123.5、scroll 108.3/120.6、final 120.1/109.1 MiB，全程约 110–125 MiB，不随长会话滚动增长。`vmmap` 中 dirty+swap 主要只有 Stack（open 23.3/25.2，final 7.9/21.7 MiB）、`__DATA_CONST`（约 1–5 MiB + 若干 swap）、`CG image`（约 8 MiB 或换出）、`WebKit Malloc` 2–4 MiB；malloc zone `DefaultMallocZone` resident 38–67 MiB（dirty 35–67 MiB）。`__TEXT` resident 402–442 MiB 基本是共享只读代码页，且不随阶段增长；RSS 177–266 MiB。主进程内嵌 Host/Agent 不是长会话 1.4 GiB 的主要持有者。
- **watchdog**：恒约 7.02 MiB，无变化。
- **Networking**：约 24.8–27.4 MiB，无增长；scroll 后 RSS 从约 60 MiB 降到约 20 MiB。
- **WebKit GPU**：open 约 22.3 MiB，滚动 checkpoint 时 497.5–515.3 MiB，滚动结束静置 3 s 后降回 29.9–31.5 MiB，但 5 分钟轨迹中在约 30 MiB 与 489–503.5 MiB 间振荡；峰值曾达 621–623 MiB，RSS 只有 53–61 MiB。它是合成器/图形缓存式的可波动项，不随长会话页数单调增长；两样本 final 的 456.015 MiB 差异几乎全部来自 GPU 的 467.4 MiB 跳变。本轮只对主进程与 WebContent 做了 vmmap 持有者表，GPU 的 region 归属未单独采样。

## ARCHITECTURE_DECISION：保留现有架构能否达到 10%？

**结论：在当前受控长会话行为下，保留现有架构不能直接达到 10% 目标。** 不是“稍差一点”，而是必须把整树足迹再降约 90%：

1. **open 阶段已判定不可能**：`B_open` 中位数 533.13 MiB，`T_open = 53.31 MiB`，而 fresh 底座 `F = 130.68 MiB` 单独就超过 T 77.37 MiB；加上最小活跃内容 `A_retained=14.75` 后 `F+A=145.43` 超 T 92.12 MiB。除非把底座 `F` 本身压到 53 MiB 以下，否则保留当前桌面底座无解。
2. **scroll/final 阶段只在账面上有窄余量**：`T_scroll=166.30`、`T_final=184.56`，`F+A_retained=145.43` 分别低于 T 20.87/39.13 MiB。但实测 `B` 是 1663.03/1845.62 MiB，`A_actual` 为 1532.35/1714.95 MiB；差额几乎全部在 WebContent 的 `owned unmapped (graphics)`（physical footprint 计入了约 1.13–1.23 GiB swapped 图形页）和 WebKit Malloc（约 0.36–0.52 GiB resident）里，主进程只约 115 MiB。要进入 T，需要将 WebContent 从约 1433.6 MiB 压回“fresh 130.68 + 15–40 MiB 活跃”量级，即释放约 1.3–1.4 GiB，现有 D1 缓存字节预算与 D2 增量传输本身不足以自动释放这些 WebKit 图形/分配器页。
3. **`A_retained=14.75 MiB` 不能直接当作真实长会话活跃内容**：它只测了生产 Markdown Worker 的 JS 保留堆，遗漏了真实 WebContent 的 DOM/布局/绘制图形缓存与 WebKit 分配器保留页；P1 的 `A_footprint=513.25 MiB` 仍低于本次实际 scroll/final 增量（1532/1715 MiB）。

### 下一步建议（按优先级）

1. **先做路径 A/B 的“切离即释放”生命周期实验，不改架构**：在切离/关闭长会话时显式卸载长会话 DOM、释放折叠页与 Markdown 解析结果，并验证 WebContent 的 `owned unmapped (graphics)` 与 `WebKit Malloc` 是否真正归还/回收（而不仅是 swap 出），同时给 GPU 合成缓存设上限或主动触发回收。以本脚本同一 fixture 做 A/B：目标先看能否把 `B_scroll`/`B_final` 从 1.6–2.1 GiB 压到数百 MiB；若要达到 `T_scroll/T_final`，WebContent 需接近 fresh 水平。D1 的字节预算、D2 的增量传输与 D4 的视口/折叠策略应逐项独立开关后按本脚本复测，不能只看 JS 缓存估值下降。
2. **把“主进程底座”和“WebKit 渲染底座”分开决策**：主进程约 110–125 MiB 且不随长会话增长，优化收益有限；优化重点应放在 WebContent 的图形 surfaces、WebKit Malloc 生命周期以及 GPU 缓存。open 阶段 T=53.3 MiB 低于当前 `F=130.68`，若要覆盖 open 目标，最终仍需降低桌面底座（或走轻量客户端）。
3. **路径 C（独立轻量原型）的启动门槛已明确**：如果生命周期实验后 WebContent 仍长期保留 >1 GiB（或切离 5 分钟仍保持 1.4 GiB），就应做最小原生会话列表/正文/输入/审批原型，对同一 Host、同一 10k 会话测空壳与滚动/关闭轨迹；P1 的独立 Host 31.8 MiB、独立 Agent 25.9 MiB 均低于 `T_open=53.3`，说明轻量客户端在 open 场景有理论空间，而当前 Tauri+WebKit 桌面底座没有。原型未覆盖 Markdown/附件/无障碍前只作为下限。
4. **补两项观测再下最终架构结论**：① 对 WebKit GPU 做 `vmmap` 持有者 profile，解释 30↔500 MiB 振荡并决定是否计入可回收预算；② 在 WebContent 内用 WebKit Inspector/强制 GC 区分“存活 DOM/JS 对象”与“已释放未归还的分配器/图形页”，并测长会话重新打开与二次滚动（冷重开成本）。当前 vmmap 只能证明 OS region/zone 由谁持有，不能单独证明是应用缓存对象还是 WebKit 分配器保留页。

## 局限与未测项

- 只在 macOS arm64（单机）实测；未测 Windows/Linux。
- 受控 fixture 是合成 Markdown 长会话（10k 条消息、1.43M 字符、3.47 MB JSONL），不等同真实用户含图片/附件/大量工具输出的会话；滚动只加载 30 个旧页（约 600 条消息），未滚到最早历史。
- 测量使用主仓 Vite dev bundle 驱动 `target/debug/futureos`，不是生产打包前端；开发模式的解析/渲染开销可能高于生产构建。
- 整树合计为各进程 physical footprint 直接相加，未按共享页去重；`vmmap` 的 region resident 与 physical footprint 口径不完全相加（尤其共享只读 `__TEXT`），持有者表用于相对定位而非逐字节闭合。
- GPU 合成缓存波动大（约 30 与约 500 MiB 两态），两样本 final 相差 456 MiB；脚本只有 2 个样本，不能把单次 final 当作稳定收敛值。脚本未对 GPU 做 vmmap 持有者表。
- “关闭/切离”使用点击 `Short Session` 使长会话退出活动视图，应用本身仍运行；未测退出应用、重启后重开、或保留长会话窗口但隐藏。样本 2 open 时 WebContent 自动多补了 3 个旧页，使两样本加载页数略有差异（30 vs 33 总旧页），但两样本都新增了 30 个旧页。
- `fresh-loaded`（1042.601 MiB）与 P1 发布 fresh（130.68 MiB）的等待条件不同，只作控制参考；主核算按任务要求以 130.68 MiB 为 fresh 基线。
- 未测移动端、远程 Host 传输并发、图片/预览解码峰值；Worker 线程在 WebContent 内无法按进程隔离，真实 Worker footprint 仍引用 P1 独立 Node 测量上/下界。

## 可复现性验证记录与 COMMIT_RECORDED

- 最终有效运行：2026-12-21 13:23:18Z–13:42:23Z（19 分 05 秒），`status=ok`，exit 0；template import 183.04 s；样本 1 445.86 s、样本 2 459.62 s；两样本均完成 30 个新增旧页、0 次 scroll error、300 s 关闭轨迹；运行后脚本停止 Vite 并终止所有测试进程，`new_webkit_pids_remaining=[]`，原有用户 WebKit PID 未被触碰；`--keep-temp` 保留的临时根目录在提取本报告数据后已清理。
- 脚本修复并验证的两个测量问题：① 日志轮转时 `TailReader` 会从 `.log.1`/`.log.2` 重读导致旧页请求计数虚高（修复前样本 2 曾报 58 个新页、实际 29 个独特旧页；现按原始日志行去重，最终样本均精确达到 30 个新页）；② `parse_vmmap_holders` 适配 macOS 26 `vmmap -summary` 的两行表头（`REGION TYPE` 与 `MALLOC ZONE` 各自独立成行，`VIRTUAL` 在上一行），已用真实 pid 输出验证 region/malloc zone 非空。
- 修复前同一脚本的一次完整运行（无持有者表、样本 2 旧页计数有重复）给出同量级结果：样本 1 open/scroll/final = 572.901/1593.501/1955.101 MiB，样本 2 = 580.717/1618.117/2073.317 MiB，验证了场景与结论可重复；最终报告以上述去重+持有者修复后的运行为准。
- 交付文件（均位于 `benchmark/tenx/long-memory/`）：`measure_long_memory.py`、`ax_helper.swift`、本 `README.md`。
- **COMMIT_RECORDED**：改动提交在 `perf/tenx-long-memory` 分支，Conventional Commit 标题为 `perf(benchmark): add controlled long-session memory trajectory`；不推送、不合并；提交 SHA 记录在本次交付回复中（避免提交哈希自引用，README 不回写 SHA）。
