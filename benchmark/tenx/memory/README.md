# FutureOS P1 内存核算与真实环境测量基线

本目录只增加测量脚本和报告，不改产品代码。目标是回答两个问题：

1. 在当前机器上，用隔离 HOME/FUTURE_HOME、新端口测出的 FutureOS 整产品各进程底座与活跃内容各占多少？
2. 按 `docs/architecture/tenx-design.zh-CN.md` 第 8 节计算 `T = 0.1 B` 后，`F + A` 是否已经超过 `T`，下一步该保留现有架构、按需启动，还是做轻量客户端？

## 环境与方法

- 测量日期：2026-12-21（本机时间 17:52–17:54，CST）。
- 机器：macOS 26.6.2（Darwin 25.6.0），arm64，32 核，96 GiB 内存。
- 产品二进制（共享主仓 `target/`，未在 worktree 重建产品）：
  - `future`：`/Users/geilige/future-os/target/debug/future`，`future v0.0.2-b124ce465+local`
  - `futureos`：`/Users/geilige/future-os/target/debug/futureos`
- 工作树与分支：`.worktrees/tenx-memory`，`perf/tenx-memory`（基于 `48d1e4fb9`）。
- 指标口径：
  - macOS 主指标为 **physical footprint**（`vmmap -summary <pid>` 的 `Physical footprint`，与 `top -l 1 -stats mem` 的 `MEM` 一致）。
  - 每个进程连续采样 3 次取中位数；脚本同时记录 `ps` 的 RSS 作为交叉核对。
  - Linux 回退为 `/proc/<pid>/smaps_rollup` 的 PSS；再不可用则回退 RSS。本次只在 macOS 实测。
- 隔离方式：每次启动创建独立临时 `HOME` 和 `FUTURE_HOME`，设置 `FUTURE_AGENT_GRPC_ADDR`/`FUTURE_AGENT_SOCKET` 不继承，Agent/Host 使用随机空闲回环端口，桌面端启动后由启动前后 PID 差集归属新增的 WebKit `GPU` / `Networking` / `WebContent` 子进程；测量结束按进程组杀进程（含 `futureos --watchdog-helper`，防止看门狗拉起新主进程），并清理临时目录。整个过程中未干扰已运行的 FutureOS/Agent。
- 活跃内容测量：使用 `esbuild` 把产品源码 `desktop/src/features/markdown/streamingMarkdown.worker.ts` 按 `desktop/vite.shot.config.ts` 的浏览器条件与 `decode-named-character-reference` 别名打成 769,277 B 的真实 worker bundle，在独立 Node 进程中通过 `worker_fixture.mjs` 用增量协议（`init`、8 次每次 128 KiB 的 `append`、`finalize`）投影 1,048,576 字符的混合 Markdown（标题、段落、行内代码、代码围栏；最终 338 个顶层块，`requestChars = 1,048,576`，`responseJsonChars = 5,610,943`，最终块拼接与源文本完全一致）。Node 进程先测 idle，再测 active peak，再显式 GC 后测 settled（仅作为保留量参考，不把强制 GC 后的一瞬间当验收值）。

### 一键复现

```bash
cd /Users/geilige/future-os/.worktrees/tenx-memory
python3 benchmark/tenx/memory/measure_memory.py --samples 3 \
  --json-out /tmp/tenx-memory-baseline.json
```

- 脚本会自动寻找 `target/debug|release/future`、`futureos`、`node_modules/.bin/esbuild` 和 `node`；也可显式传 `--future-bin`、`--futureos-bin`。
- 需要主仓已 `npm install`（使用其中的 `esbuild` 与 `decode-named-character-reference`），并且本机有可用的 GUI 会话启动 Tauri 窗口；没有 GUI 时桌面项会返回 `status: "unavailable"` 并打印原因，Agent/Host/Worker 仍可测。
- 2026-12-21 连续两次运行（17:52、17:53）均 exit 0，单次约 47 s；运行后 `ps` 检查无 `tenx-memory-*`、`--watchdog-helper`、测试 Agent/Host 残留。
- 已知复现波动：Worker 的 V8 分配器保留页使 active/settled OS footprint 在两次运行间有几十 MiB 差异；`heapUsed` 和桌面/Agent/Host 底座很稳定。下文同时给出两次原始值和区间。

## 实测结果（隔离、真实进程）

### 1. 进程底座（两次运行与中位数，单位 MiB physical footprint）

| 组件 | 运行 1 | 运行 2 | 中位数 | 构成与说明 |
|---|---:|---:|---:|---|
| Agent 单独运行（idle） | 26.10 | 25.70 | **25.90** | `future agent --grpc-addr 127.0.0.1:<free>`，隔离 home，等待 `gRPC server listening` 后静置 2 s |
| Host 单独运行（idle） | 31.80 | 31.80 | **31.80** | `future host --agent-grpc-addr 127.0.0.1:<free>`，该模式在一个进程内嵌 Agent，进程树只有 1 个进程 |
| 桌面端整进程树（idle、空隔离数据） | 129.96 | 131.40 | **130.68** | `futureos`，内嵌 Agent，隔离 home，等待 `embedded Agent ready` 后静置 3 s |
| ├─ `futureos` 主进程 | 70.60 | 72.00 | 71.30 | 含内嵌 Host/Agent |
| ├─ `futureos --watchdog-helper` | 7.02 | 7.02 | 7.02 | 看门狗辅助进程 |
| ├─ WebKit GPU | 11.50 | 11.50 | 11.50 | 归属本次启动的新增 PID |
| ├─ WebKit Networking | 6.24 | 6.28 | 6.26 | 归属本次启动的新增 PID |
| └─ WebKit WebContent | 34.60 | 34.60 | 34.60 | 归属本次启动的新增 PID；Markdown Worker 线程在真实应用里运行于此进程内 |

注：Agent 单独运行和 Host 单独运行是两种独立入口（Host 自身已内嵌 Agent），不与桌面端进程树盲目相加，避免重复计费。桌面端进程树本身包含内嵌 Host/Agent；当前隔离启动未额外出现独立 Agent 子进程。

### 2. Markdown Worker 活跃内容（生产 bundle，独立 Node 进程）

| 指标 | 运行 1 | 运行 2 | 中位数 |
|---|---:|---:|---:|
| idle footprint / heapUsed | 26.90 / 8.37 | 27.50 / 8.40 | **27.20 / 8.38** |
| active peak footprint / heapUsed | 754.10 / 578.52 | 571.50 / 392.05 | **662.80 / 485.29** |
| settled footprint（GC 后） / heapUsed | 610.60 / 23.54 | 470.30 / 22.73 | **540.45 / 23.13** |
| **活跃内容保留量（settled - idle heapUsed，A_retained）** | **15.17** | **14.33** | **14.75** |
| **活跃内容 OS footprint 增量（settled - idle footprint，A_footprint）** | **583.70** | **442.80** | **513.25** |
| 流式负载 | 1,048,576 字符 / 8 次 append / 338 块 | 同左 | — |
| `append` 中位耗时（Node，仅作负载合理性记录） | 500.10 ms | 480.30 ms | 490.20 ms |

口径说明：Worker 在真实桌面中是 WebKit WebContent 进程里的一个线程，OS 无法把它单独拆成进程。这里用独立 Node 进程加载同一生产 bundle，得到该线程的 JS 保留堆增量和进程 footprint 增量两个边界：`A_retained = 14.75 MiB` 更接近“最小活跃内容”的存活对象；`A_footprint = 513.25 MiB` 包含 V8 未归还给系统的分配器页/中间对象峰值，是保守上界。

### 3. 真实已运行桌面实例（只读观察，未干扰）

同一台机器上还有一个从 2026-12-19 12:54 开始运行的用户 `futureos`（PID 25332，主仓 2649 条会话记录）以及它对应的 WebKit 进程。只读采样（不对它发信号、不重启）：

| 进程 | 角色 | physical footprint |
|---|---|---:|
| 25332 `futureos` | 主进程（`footprint` 显示 2943 MB 来自 `MALLOC_SMALL`） | 3042 MiB |
| 25382 WebKit WebContent | WebView 渲染（552 MB WebKit malloc + 375 MB graphics） | 984.9 MiB |
| 25380 WebKit GPU | GPU 子进程 | 51.3 MiB |
| 25381 WebKit Networking | 网络子进程 | 8.5 MiB |
| **合计** | 该真实实例进程树 | **≈ 4086.7 MiB（4.0 GiB）** |

这个实例不是固定夹具：它是当前产品长期运行后的真实环境参考，不能代替受控任务基线；但它给出了一个非常强的线索——主进程的 `MALLOC_SMALL` 单项 2.94 GB、WebContent 0.95 GB，远大于隔离新启动桌面的 71.3 MiB / 34.6 MiB，说明真实环境内存很可能主要被长期持有的非底座对象/分配器保留页占据，而不是新启动底座本身。

## 内存核算：B、F、A、T = 0.1B

定义：`B` = 同一设备、同一任务下的当前产品整体足迹；`F` = 完整功能必须常驻的底座；`A` = 最小可用活跃内容增量；`T = 0.1 × B`；判断 `F + A` 是否超过 `T`。

### 表 1：受控隔离新鲜桌面（本脚本默认场景，中文默认口径）

`B = F = 130.68 MiB`（隔离空数据桌面的进程树足迹，取两次中位数）；`T = 13.07 MiB`。

| 项 | 值（MiB） | 与 T 比较 |
|---|---:|---|
| B（桌面进程树） | 130.68 | — |
| F（必须常驻底座） | 130.68 | F 已是 T 的 10.0× |
| A（Worker 保留堆增量，A_retained） | 14.75 | — |
| **F + A_retained** | **145.43** | **超过 T；缺口 132.36 MiB（11.1× T）** |
| A（Worker OS footprint 增量，A_footprint，保守上界） | 513.25 | — |
| **F + A_footprint** | **643.93** | **超过 T；缺口 630.86 MiB（49.3× T）** |

**结论（受控新鲜场景）：F + A 明确超过 T。** 只要把“新鲜空桌面”当作 B，单单必须常驻的底座 `F = 130.68 MiB` 就超过了 `T = 13.07 MiB`（超出 117.61 MiB），更不用说再加活跃内容。即使所有缓存清零，当前桌面架构也不可能达到新鲜场景的 10% 目标。

### 表 2：真实已运行桌面实例（任务级长期运行参考，只读观察）

`B ≈ 4086.7 MiB`，`T ≈ 408.7 MiB`。底座 F 取上面的隔离新启动桌面中位数 130.68 MiB（真实实例里底座与长期保留对象混在同一进程，无法直接拆分，这是偏乐观的下界）。

| 项 | 值（MiB） | 与 T 比较 |
|---|---:|---|
| B（真实实例进程树） | 4086.7 | — |
| F（隔离新鲜底座，下界估计） | 130.68 | — |
| A（Worker 保留堆增量） | 14.75 | — |
| **F + A_retained** | **145.43** | **未超过 T；余量 263.24 MiB** |
| A（Worker OS footprint 增量，上界） | 513.25 | — |
| **F + A_footprint** | **643.93** | **超过 T；缺口 235.26 MiB** |
| F 单独 | 130.68 | 未超过 T；余量 278.0 MiB |

**结论（真实实例参考）：取决于 A 的口径和 B 的定义，但底座本身已落在 T 以内。** `F + A_retained` 低于 `T`，说明只要能解释并释放长期运行实例里的非必要保留（主进程 2.94 GB `MALLOC_SMALL` 与 WebContent 985 MB），保留现有架构就有机会在任务级目标内达到 10%；但如果把 V8 分配器未归还的 513 MiB 也算进活跃内容，仍会超过 T。这个 4.0 GiB 的 live 值不是固定任务/B 的严格基线，必须用受控长会话复测后才能作为放行依据。

## ARCHITECTURE_DECISION：下一步建议

1. **优先选择路径 A“保留现有架构”，但先做两件基线补测。**
   - 当前证据不支持重写 UI 或先做第二个持久化存储：隔离新鲜底座 130.68 MiB 里主进程 71.3 + WebKit 三进程 52.4 + 看门狗 7.0，全部是必需结构；D1/D2/D4 只能压缩缓存/传输/布局，不能把新鲜桌面压到 13 MiB。
   - 对真实 4.0 GiB 实例，应先定位主进程 2.94 GB `MALLOC_SMALL` 和 WebContent 985 MB 的持有者（长期运行缓存、预览/图片解码、监听器、分配器保留页），再做生命周期释放（预览/图片/后台 worker 按需释放，不中止后台任务、审批和远程接入）。如果能把非底座对象释放到接近隔离新鲜值，`F + A_retained ≈ 145 MiB` 相对 live `T ≈ 409 MiB` 有 263 MiB 余量，保留现架构即可满足任务级 10% 目标。
2. **路径 B“按需启动”作为第二层收益，不是主结论。**
   - 单测底座：独立 Agent 仅 25.90 MiB，独立 Host 仅 31.80 MiB，远小于带 WebKit 的桌面底座 130.68 MiB。对无界面 Host/TUI/远程入口，按需启动预览器、索引维护、闲置 Worker/Host 能显著降低常驻底座；对桌面端则最多省下非当前工作区与闲置 Worker 的部分，WebKit+主进程 130.68 MiB 仍是最低门槛。建议只把“没有消费者时释放 / 30 秒延迟释放”作为可回退实验，并同时测冷重开和首屏延迟。
3. **路径 C“独立轻量原型”暂不启动，仅在任务级 B 也证明底座主导时再做。**
   - 即使做最小原生客户端，仍需要 Host（单独 31.80 MiB）或内嵌 Agent（25.90 MiB）；若目标仍用新鲜 B=130.7 → T=13.1 MiB，连单 Host 都超过 T，因此轻量原型只有在固定长会话 B 较大时才有比较意义。下一步先测受控 10k 消息 / 1 MiB Markdown 真实桌面（打开、上翻、关闭 5 分钟）的 B，再决定是否投入原型。
4. **验收口径修正建议：** 不要拿“刚启动、空数据”的 B 作为 10× 内存放行基线；应按设计与 J6 统一场景，固定长会话/压力任务测 B 与 F+A，否则任何多进程桌面底座都会被 10× 规则判为必败。本次 live 观察也提示应把“分配器保留页”和“存活对象”分开报告。

## 未测项与复现命令

| 未测项 | 原因 | 复现命令 / 下一步 |
|---|---|---|
| 真实 Tauri 桌面里的长会话（例如 10k 消息 / 1 MiB Markdown）活跃 DOM 增量 | 隔离新 `FUTURE_HOME` 没有预置长会话，脚本不向 `app.db`/`agent.db` 写入合成数据；当前 A 只测了生产 Worker bundle 的活跃内容 | 在隔离 `FUTURE_HOME` 预置长会话后启动 `futureos` 并复用本脚本的 `vmmap -summary` 采样；或在主仓 `npm install` 后跑截图夹具：`python3 scripts/screenshots/capture.py serve-desktop` 与 `capture-desktop steps-folded --out /tmp/out`（注意截图夹具是 Chrome，不是 Tauri WebKit，且需要 `matplotlib` 才能生成全部演示图） |
| 真实浏览器 WebView 内的 Markdown Worker 线程独立 footprint | Worker 是 WebContent 进程内线程，OS 无独立进程；本脚本用独立 Node 进程加载同一生产 bundle 给出上下界 | 构建前端后跑 `npm --prefix desktop run build`，再 `node --expose-gc desktop/scripts/profile-streaming-worker.mjs list baseline`（需要 `desktop/dist/assets/streamingMarkdown.worker-*.js`）；或在 WebKit Inspector 里看 Worker 线程内存 |
| 移动端（iOS/Android）真实设备 PSS/footprint | 本机无移动模拟器/真机，未启动移动构建 | `make run-mobile-android` / `make run-mobile-ios`；或用 Expo web 截图 `python3 scripts/screenshots/capture.py serve-mobile`（web 近似，不等同真机） |
| Windows / Linux 物理内存 | 本次只在 macOS arm64 实测；脚本在 Linux 回退 PSS、其他平台回退 RSS | 在目标平台运行同一命令 `python3 benchmark/tenx/memory/measure_memory.py --samples 3 --json-out ...` |
| 远程 Host 传输/并发负载、TUI/CLI 入口、图片/预览解码峰值 | 这些是独立场景，超出本轮隔离空闲底座基线 | 分别用 `future host --agent-grpc-addr ...` 加压导入/远程连接，以及 `future tui`/`future run` 记录进程树 footprint；按 10× 设计第 8 节“预览峰值/关闭后 5 分钟”补测 |

## 可复现性验证记录

- 运行 1（2026-12-21 17:52:20 CST）：exit 0，约 47.7 s；`agent=26.10`、`host=31.80`、`desktop=129.96`、`worker settled heap delta=15.17`、`worker settled footprint delta=583.70` MiB。
- 运行 2（2026-12-21 17:53:15 CST）：exit 0，约 47.5 s；`agent=25.70`、`host=31.80`、`desktop=131.40`、`worker settled heap delta=14.33`、`worker settled footprint delta=442.80` MiB。
- 两次运行都没有留下测试进程或临时目录；原始 JSON 输出在 `/tmp/tenx-memory-run1.json`、`/tmp/tenx-memory-run2.json`（不入库）。
- 验证脚本与这份报告位于 `benchmark/tenx/memory/`：`measure_memory.py`、`worker_fixture.mjs`、`README.md`。
