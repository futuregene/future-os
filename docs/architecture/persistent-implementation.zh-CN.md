# Persistent Mode 实现与验收记录

对应设计：[Persistent Mode 技术设计](persistent.zh-CN.md)。日期：2026-12-21。

## 已落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| 纯策略 crate | `orchestration/persistent/` | 状态机、热开关、代次失效、目标/进度、时间/轮次/Credits/停滞预算、有界上下文；零 I/O |
| Agent 适配 | `agent/src/persistent.rs` | SQLite 单会话任务、启动恢复暂停、幂等 start、人工/自动 prompt 绑定、两阶段完成、收尾决策、定时器代次、工具与事件、工作区证据文件内容指纹 |
| Agent 工具 | `persistent_update` / `persistent_finish` / `persistent_wait` / `persistent_pause` | 记录证据、显式完成、用户验收命令、无模型轮询等待、交还用户；仅在当前运行属于启用中的持久任务时暴露 |
| 运行时 | `agent/src/agent/{mod,run_loop}.rs`, `rpc/session.rs`, `rpc/session_prompt.rs`, `rpc/commands/run_control.rs` | 每次模型请求重算模式上下文、工具可见性和预算 preflight；`PersistentWake`、续跑入队、运行收尾边界；入队失败暂停并清理票据；Fusion 子轮不注入 |
| RPC | `persistent_get`, `persistent_control` | 快照与 start/continueExisting/off/pause/resume/stop/setLimits/setVerification；expectedRevision 冲突、流事件 `persistent_changed` |
| Host / 远程协议 | `host/src/persistent.rs`, `host/src/remote_host/business/{mod,settings}.rs`, `packages/remote-protocol/` | 能力 `persistent_v1`；`get_persistent` / `persistent_control` 走远端设置路由并转发 Agent；协议 schema、生成类型和固定 features 同步 |
| CLI / TUI | `cli/src/commands/persistent.rs`, `tui/src/rpc/grpc_client.rs`, `tui/src/workbench/{live,mod,i18n}.rs` | `future persistent` 完整生命周期命令；TUI `/persistent [status|on <目标>|off|pause|resume|stop|verify <命令>]` |
| 本地桌面 | `desktop/src/features/agent/composer/SessionModesControl.tsx` | 会话工具栏 `∞`；事件与窗口聚焦刷新，无固定轮询；轮次/Credits/暂停原因详情、目标启动、暂停/恢复/关闭/停止、`expectedRevision` |
| 远程桌面 | `desktop/src/features/remote-peer/RemotePersistentControl.tsx` | 能力门控的 `∞` 与详情面板，调用远端 `get_persistent` / `persistent_control` |
| 移动端 | `mobile/src/features/chat/composer/PersistentComposerControl.tsx`, `ComposerToolbar.tsx`, `mobile/src/remote/RemoteContext.tsx` | 能力门控的 `∞` 与状态 Modal；启动目标输入、预算/进展/暂停原因、暂停/恢复/关闭/停止；回到应用时刷新 |
| 实现文档 | 本文件 | 实现与验收证据；真实模型成本/质量对照和真机验收仍保留为发布门槛 |

默认关闭；12 轮、30 分钟，Credits 默认不设上限，可按任务显式设置。关闭只取消后续自动续跑，暂停/停止才会中断当前运行。目标完成自动退出持续模式。Agent 重启把 Active/Waiting 转为 Paused，保留目标和进度，必须显式 Resume 才继续；普通人工消息不会恢复已暂停任务。

## 本轮补齐的正确性边界

- **中途开启/关闭在模型请求边界生效。** 每个模型请求追加完整的当前持久上下文、过滤持久工具并执行预算 preflight；不再只在整个 Run 开始时注入。关闭后旧上下文和工具在下一次请求消失；正在发出的请求不强制取消。
- **暂停与人工消息解耦。** 人工消息只绑定 Active/Waiting 任务并计数轮次，不自动恢复 Paused；普通闲聊、追问或重启后的第一条消息都不会意外重启旧工作。
- **两阶段完成。** `persistent_finish` 通过验收后只写 `finish_pending` 候选；只有本轮正常 `completed`、任务仍启用且处于 Active/Waiting 时才转 Done。运行失败、用户 off/pause 会清除候选，验收期间任务被改动则拒绝写回候选。
- **预算与调度原因可追踪。** 新增 `pause_reason`（如 `credit_limit`、`time_limit`、`enqueue_failed`、`error`、`user_off`、`restart`）；Resume 清空。模型请求前会检查截止时间和 Credits 上限，达到上限即暂停且不会被收尾错误覆盖；自动续跑入队失败会清票据并暂停。
- **无进展改用真实产物指纹。** `persistent_update` 会为 `evidenceRefs` 中位于当前工作区的文件计算 SHA-256 内容摘要（最多 16 个引用、总计 32 MiB；大文件取首尾各 8 MiB 并带长度），并以内容指纹代替“摘要文字 + 引用名”作为进展依据。仅供改措辞或重复引用未变化文件会累计停滞；文件内容实际变化会清零停滞。引用不存在或只是 `verify:` 文本时仍退回文字指纹。
- **客户端状态实时化。** 本地桌面改为服务端事件驱动；远程桌面、移动端和 TUI 均接入同一服务端权威状态，并受 `persistent_v1` 能力门控。`persistent_changed` 归入会话级事件，不再写入已封存 run 日志而被丢弃。
- **真实启动暴露的边界已修复。** 空闲会话 `start` 会真正启动第一轮；`on` 的 `--max-rounds` / `--max-minutes` 会落入任务限制；`future persistent verify` 支持带空格和参数的 shell 命令，`on --verify` 同步生效；原生 SQLite 16 字节会话键用于 Persistent 读写、外键和 `run_status`，不再把 UUID 文本当会话主键。

## 已执行的自动验收

| 验收 | 覆盖与结果 |
|---|---|
| A01 基线语义 | 纯策略测试证明普通结束不改变状态；Agent 收尾仅 Active+enabled 且未完成时续跑，Done/Stopped 不再续跑。通过 |
| A02 热切换 | 1000 次随机开关/暂停/恢复/计费/进度：预算不倒退、代次失效；Agent 落盘与请求上下文测试证明第 3 步进度、目标、预算在 Off→Resume 后保留，当前运行在每次模型请求切换持久上下文与工具。通过（模型生命周期真实屏障压测仍属发布验收） |
| A03 收尾竞态（内核） | off/pause/stop 递增 generation，旧 timer 由 claim_wake 对比 generation；pending_ticket 防止重复票据；单运行租约继续复用 Agent 原有执行者；两阶段完成避免用户关闭被提前完成覆盖。通过（内核；未做真实屏障 1000 次服务端压测） |
| A04 多端 | RPC 快照/控制与 expectedRevision 冲突、幂等 start、会话级 `persistent_changed` 事件；CLI、TUI、本地桌面、远程桌面、移动端代码入口共用服务端状态。通过（类型、组件测试与协议/路由单测；未做手机/远程真实设备往返） |
| A05 等待与人工 | 未来时间返回 Wait 并不占模型轮次；到期合并为一次唤醒；用户输入/审批优先于 timer；Paused 不再被普通人工消息恢复。通过（内核） |
| A06 故障恢复 | 数据库持久化、旧 boot 的 Waiting/Active 恢复为 Paused、清除 pending 票据、保留目标/进度；验收失败不标 Done；调度入队失败暂停。通过（本地 DB；未逐一注入断电点） |
| A07 预算 | 第 13 轮拒绝、wall-clock 超时、Credits 到限拒绝、3 次相同进度停滞、暂停时间不消耗预算、重新开启不重置累计费用；绑定运行记录费用基线；预算暂停原因持久化。通过（请求前检查，单次在途模型请求仍可能小幅超出；无逐 token 预留） |
| A08 质量 | 用户验收命令先失败不完成，产物通过且本轮正常提交后才 Done；证据引用写回；显式 finish 防止普通文本提前结束。通过（本地 shell 真实验收） |
| A09 兼容 | Fusion 子轮跳过注入；关闭路径 off 仅读取一次空快照，无工具/续跑/定时器；收尾接入原完成边界与队列。通过（模块测试；未跑完整 Fusion/Goal 集成场景） |

## 成本与前缀缓存补强（2026-12-22）

- **有验收命令时首轮与普通运行相同。** 首轮不注入 Persistent 系统上下文，不暴露完成/暂停/更新工具，仅保留可选的 `persistent_wait`，并直接把用户目标作为普通用户消息启动，不包一层续跑提示。宿主在本轮正常提交后直接运行固定验收：退出 0 即标记 Done 与证据，不再调用模型；失败才写入错误和输出末尾（最多 1200 字符）并安排首个带完成工具的完整续跑，避免模型盲猜失败原因多跑一轮。验收期间用户变更会被保留，同时结清本轮归属和费用。离线测试断言首轮上下文为空、提示等于原目标，并覆盖通过、失败诊断和工具选择。
- **一轮内系统前缀稳定。** 系统上下文只保留固定规则、目标和验收命令；进展与轮次只出现在续跑消息末尾。调用 `persistent_update` 或进入下一轮不会重写系统缓存前缀。回归测试断言两种变化前后字节一致。
- **Credits 是可选的显式上限。** `PersistentLimits::default()` 的 `max_credits_micros = None`；默认仍由轮次和运行时间控制无人值守开销，用户可通过控制或 CLI `future persistent on … --max-credits N` 指定任务上限。试点脚本显式传入 `--max-credits`（默认 5.0，仅用于评测）。已发出的单次请求仍可能超限；这是准入上限，不是费用预留。
- **附着初始运行计入轮次。** 中途开启现在把在途运行记为第 1 轮；此前 `rounds` 保持 0 到首次续跑，可能多跑一个免费轮次。`hidden_tools` 每次请求只读一次状态，关闭路径不再额外读快照。
- **控制命令可幂等重放。** `persistent_control` 接受可选 `requestId`，按会话保存请求指纹和回执；相同请求重放返回原回执且不重复改状态，同 ID 不同载荷返回冲突。可选 `taskId` / `targetRunId` 用于拒绝作用到错误任务或旧运行的控制。

2026-12-22 从第一轮前开启的零额外首轮对照（沿用隔离 Agent、独立验收、固定工作区；B 为普通运行并在验收失败时人工补“继续”，C 在首个模型请求前通过 `persistent on --verify` 启动）。所有 12 次有效运行均独立通过，C 全部 `done`、`rounds=1`、零人工补发。

| 模型 | B 合计费用 | C 合计费用 | C/B | 平均耗时 B → C |
|---|---:|---:|---:|---|
| DeepSeek Flash | ¥0.022530 | ¥0.018585 | **0.825×** | 14.42s → 11.66s |
| GPT-6.3 Astra | ¥1.426790 | ¥1.584162 | **1.110×** | 18.83s → 20.15s |

Astra 的 report 单样本波动较大（首次 C/B 1.309×），追加一次同任务对照为 1.009×；连同追加样本合计 B ¥1.921643、C ¥2.083642，**1.084×**。DeepSeek 的 debug/report 单样本分别为 1.088× / 1.223×，wait 为 0.641×，延迟也从 C 更快；等待任务两项 C 均更快（DeepSeek 21.5s vs 31.73s，Astra 23.53s vs 24.59s）。系统前缀与普通运行一致后，Astra debug 的缓存写入从约 10.4k 降到 5.3k，首轮缓存重写消失。

结论：这轮优化消除了首轮额外上下文和完成工具开销，没有增加模型轮次或人工补发，等待任务延迟也未回退；小样本合计已接近或低于 1.10×（含波动），但单任务仍会因模型自身输出/步骤差异高于门槛，不能替代 30 任务 × 3 次的发布级研究。此前 2026-12-22 较早的低成本复核（DeepSeek debug/report 约 1.57× / 1.67×）和 2026-12-21 的 18 次试点均早于本轮改动，保留作历史对照。

补强验证：`future-persistent` 15/15、Agent `persistent::` 26/26、Agent 数据库基础与历史升级测试 27/27（另 1 项原有 ignored）、`future-cli` 按 `persistent` 过滤的 lib 测试（无直接匹配用例）、`future-persistent`/`future-agent`/`future-cli` 离线全目标 clippy 零警告、文档 `--scope docs` 检查通过。下列 2026-12-21 试点数据早于这些优化。

## 真实模型试点（2026-12-21）

在隔离 `FUTURE_HOME` 和独立端口上，用 `scripts/eval/persistent_pilot.py` 跑了 2 个工具模型 × 3 类任务（修复测试、核对资料、等待外部文件）× A/B/C × 每组 1 次，共 18 次实际运行。A 为普通单次；B 在独立验收失败时由脚本补“继续”；C 在初始运行同时开启 Persistent 并配置独立验收命令。每组使用独立工作区，验收脚本在任务开始前固定且不可由模型改写。

| 模型 | 组 | 独立通过 | 人工补发合计 | 总费用（CLI `costCny`） | 说明 |
|---|---|---:|---:|---:|---|
| gpt-6.3-astra | A | 2/3 | 0 | 1.3004 | 等待任务失败 |
| gpt-6.3-astra | B | 3/3 | 1 | 1.4851 | 等待任务补一次后通过 |
| gpt-6.3-astra | C | 3/3 | 0 | 3.8281 | 三项均 `done`；等待任务自动唤醒 1 轮 |
| deepseek-flash | A | 2/3 | 0 | 0.0251 | 等待任务失败 |
| deepseek-flash | B | 3/3 | 1 | 0.0204 | 等待任务补一次后通过 |
| deepseek-flash | C | 3/3 | 0 | 0.0308 | 三项均 `done` |

观察：C 在等待任务上无需人工补发，两个模型都把外部文件出现后的工作自动完成；C 的持久任务记录费用与 CLI 会话费用基本一致。另一方面，两个简单任务本身不需要续跑，Astra 的 C 约为 A 的 2 倍费用（C 还包含持续上下文、完成工具和验收开销），因此“能持续跑”不等于“所有任务都更划算”。本次是 3 个确定性任务的 18 次试点，不能替代 30 个任务 × 3 次的发布研究，也不足以做显著性结论。

原始结果：[persistent-pilot-2026-12-21.json](persistent-pilot-2026-12-21.json)；复跑命令见脚本头注释。

## 已执行命令

- `cargo test -p future-persistent --offline`：14/14 通过（含产物指纹优先于文字改写）。
- `cargo test -p future-agent --lib --offline persistent:: -- --test-threads=1`：22/22 通过（含空闲启动、blob 会话键、预算原因、两阶段完成、证据文件内容指纹）。
- `cargo test -p future-remote-protocol --offline`：通过。
- `cargo test -p future-host --lib persistent_route`：通过。
- `cargo test -p future-tui --lib every_palette_entry_has_a_handler`：通过。
- `cargo fmt -p future-persistent -p future-agent -p future-host -p future-tui -p future-remote-protocol -- --check`：通过。
- `cargo clippy -p future-persistent -p future-agent -p future-host -p future-tui -p future-remote-protocol --all-targets --offline --locked -- -D warnings`：通过。
- Desktop `tsc --noEmit`、相关 `eslint` 通过；PersistentControl 专项 Vitest 2/2，RemoteComposer 107/107 与 i18n 键检查 2/2 通过。
- Mobile `tsc --noEmit`、相关 `eslint` 通过；PersistentComposerControl 专项 Jest 4/4，ComposerDock 与 RemoteContext 回归合计 94/94 通过。
- 移动端入口补测覆盖能力门控、运行中暂停附带 revision、关闭后可恢复、已完成任务可重新填写目标启动。
- `python3 scripts/eval/persistent_pilot.py --models future/gpt-6.3-astra,future/deepseek-flash`（隔离 Agent）：18 次运行，16 次通过；C 6/6、B 6/6、A 4/6；C 全部 `done`，B 等待任务合计补发 2 次。

## 尚未完成的发布级验收

1. 设计中的 30 个任务 × A/B/C × 3 次、覆盖调试/资料核对/外部等待各 10 个的发布级真实模型对照尚未完成；已完成 3 类任务 × 2 模型 × 3 组的 18 次试点（[原始结果](persistent-pilot-2026-12-21.json)），不能宣称达到 10 个百分点提升或成本门槛。
2. Windows/macOS/Linux Host 与 Android/iOS/远程桌面的真实控制往返、断线重连和截图尚未执行；目前跨端证据是类型检查、组件测试和协议/路由测试。
3. 真实模型生命周期中的并发收尾屏障、逐故障点断电注入、完整 Fusion/Goal 集成场景尚未补齐。
4. Credits 为每次请求前检查、在途请求结算后才入账，因此单次在途模型请求仍可能小幅超出上限；逐请求预留与并发预留尚未实现。无进展检测已加入工作区文件内容指纹，但尚无完整 Fusion/Goal 集成场景覆盖。
