# Persistent Mode 实现与验收记录

> **历史验收记录，不是现行操作指南。** 当前版本无法通过 `future persistent`、`/persistent` 或输入框的 `∞` 启动持续执行。下文的命令、路径、默认值和测试结果属于当时的原型。`--thinking persistent` 是模型相关的思考档位，不会开启自动续跑。见 [Agent 运行控制](../../agent/src/rpc/commands/run_control.rs)。

对应设计：[Persistent Mode 技术设计](persistent.zh-CN.md)。日期：2026-12-21。

## 原型实现范围

| 层 | 文件 | 内容 |
|---|---|---|
| 纯策略 crate | `orchestration/persistent/` | 状态机、热开关、代次失效、目标/进度、时间/轮次/Credits/停滞预算、请求预留与结算、软阈值、宿主轮次指纹、目标替换；零 I/O |
| Agent 适配 | `agent/src/persistent.rs` | SQLite 单会话任务、启动恢复暂停、幂等 start/control、人工/自动 prompt 绑定与目标替换、两阶段完成、收尾决策、定时器代次、工具与事件、工作区证据文件内容指纹、逐请求费用账本、预算 preflight、原子终态写入票据 |
| Agent 工具 | `persistent_update` / `persistent_finish` / `persistent_wait` / `persistent_pause` | 记录证据、显式完成、用户验收命令、无模型轮询等待、交还用户；仅在当前运行属于启用中的持久任务时暴露 |
| 运行时 | `agent/src/agent/{mod,run_loop}.rs`, `rpc/session.rs`, `rpc/session_prompt.rs`, `rpc/commands/run_control.rs` | 每次模型请求重算模式上下文、工具可见性和预算 preflight；`PersistentWake`、续跑入队、运行收尾边界；入队失败暂停并清理票据；Fusion 子轮不注入 |
| RPC | `persistent_get`, `persistent_control` | 快照与 start/continueExisting/off/pause/resume/stop/setLimits/setSoftLimit/setVerification/rebind/replace；expectedRevision、requestId/taskId/targetRunId 冲突与回执、流事件 `persistent_changed` |
| Host / 远程协议 | `host/src/persistent.rs`, `host/src/remote_host/business/{mod,settings}.rs`, `packages/remote-protocol/` | 能力 `persistent_v1`；`get_persistent` / `persistent_control` 走远端设置路由并转发 Agent；协议 schema、生成类型和固定 features 同步 |
| CLI / TUI | `cli/src/commands/persistent.rs`, `tui/src/rpc/grpc_client.rs`, `tui/src/workbench/{live,mod,i18n}.rs` | `future persistent` 完整生命周期命令；TUI `/persistent [status|on [目标]|answer <回答>|off|pause|resume|stop|verify <命令>]`；无目标时自动生成，澄清问题直接回复对话即可（`answer` 仍可用） |
| 本地桌面 | `desktop/src/features/agent/composer/SessionModesControl.tsx` | 会话工具栏 `∞`；事件与窗口聚焦刷新，无固定轮询；开启时由服务端根据已发送的消息生成目标，澄清问题直接出现在对话中，用户回复对话即可；轮次/Credits/暂停原因详情、单个开关（关闭后仍在运行的本轮自然排空）；会话通用停止会同时退出持续模式，不另设暂停/停止任务按钮；`expectedRevision` |
| 远程桌面 | `desktop/src/features/remote-peer/RemoteSessionModesControl.tsx` | 能力门控的 `∞` 与详情面板，调用远端 `get_persistent` / `persistent_control`；复用同一自动目标与对话澄清流 |
| 移动端 | `mobile/src/features/chat/composer/SessionModesComposerControl.tsx`, `ComposerToolbar.tsx`, `mobile/src/remote/RemoteContext.tsx` | 能力门控的 `∞` 与状态 Modal；点一下开启，由服务端根据已发送的消息生成目标，澄清问题在对话中回答；预算/进展/暂停原因、单个开关（无单独暂停/停止任务按钮）；会话停止后持续模式同步关闭；回到应用时刷新 |
| 实现文档 | 本文件 | 实现与验收证据；真实模型成本/质量对照和真机验收仍保留为发布门槛 |

默认关闭；12 轮、30 分钟，Credits 默认不设上限，可按任务显式设置。关闭开关只取消后续自动续跑；会话的通用停止（或 Esc）取消当前运行并把持续模式关停为 `stopped`，不再自动续跑。目标完成自动退出持续模式。Agent 重启把 Active/Waiting 转为 Paused，保留目标和进度，必须显式 Resume 才继续；普通人工消息不会恢复已暂停任务。

## 自动生成目标与澄清

- **无目标启动。** 客户端调用 `persistent_control` 的 `start` 时可省略 `objective`；服务端在会话写锁之外读取最近对话，用会话模型生成一句具体目标，再走正常控制路径启动首轮。请求指纹与 `requestId` 回执仍按客户端原始载荷记录，重放不会再次调用模型。
- **一键开启。** 桌面、远程桌面和手机在会话模式菜单中提供与 Computer Use 并排的开关。开启时不读取未发送的草稿、不弹出目标表单。空会话先开启模式，等用户发出第一条消息再提炼目标。
- **在对话中澄清。** 目标不明确时，任务保留空 `objective` 和待答的 `clarification`，不自动续跑。服务端在空闲时或本轮结束后写入独立的助手消息（`meta.persistentClarification=true`）。只有新问题写入后，`persistent_changed` 才带非空 `clarificationEntryId`，通知客户端显示这条消息。
- **结合上下文理解回复。** 用户正常发送消息，服务端结合前文、问题和回答重新提炼目标。仍不明确就继续提问，澄清不计执行轮次。目标明确后清除澄清状态，用当前轮直接执行，不要求再次发送或确认。
- **命令行兼容。** CLI 的 `--objective` 可选，保留 `--answer`；TUI 支持 `/persistent on [目标]`，也可直接回复对话或使用 `/persistent answer <回答>`。
- **模型调用失败。** 启动命令可回退到最近一条非“继续”的请求或显式指定的回答。普通聊天中的澄清调用失败时保留待定目标，不把简短回答直接当作任务执行。

## 本轮补齐的正确性边界

- **中途开启/关闭在模型请求边界生效。** 每个模型请求追加完整的当前持久上下文、过滤持久工具并执行预算 preflight；不再只在整个 Run 开始时注入。关闭后旧上下文和工具在下一次请求消失；正在发出的请求不强制取消。
- **暂停与人工消息解耦。** 人工消息只绑定 Active/Waiting 任务并计数轮次，不自动恢复 Paused；普通闲聊、追问或重启后的第一条消息都不会意外重启旧工作。
- **两阶段完成。** `persistent_finish` 通过验收后只写 `finish_pending` 候选；只有本轮正常 `completed`、任务仍启用且处于 Active/Waiting 时才转 Done。运行失败、用户 off/pause 会清除候选，验收期间任务被改动则拒绝写回候选。
- **预算与调度原因可追踪。** 新增 `pause_reason`（如 `credit_limit`、`time_limit`、`enqueue_failed`、`error`、`user_off`、`restart`）；Resume 清空。模型请求前会检查截止时间和 Credits 上限，达到上限即暂停且不会被收尾错误覆盖；自动续跑入队失败会清票据并暂停。
- **无进展由宿主每轮收尾判定。** `persistent_update` 会为 `evidenceRefs` 中位于当前工作区的文件计算 SHA-256 内容摘要（最多 16 个引用、总计 32 MiB；大文件取首尾各 8 MiB 并带长度）；模型仍可用它以更细粒度记录证据。宿主在每轮正常收尾时另行计算 `RoundSettled` 指纹（基于本轮真实 tool call/tool result 证据与工作区证据文件内容），连续三轮相同即累计停滞并暂停为 `no_progress`。模型不调用 `persistent_update`、只改措辞或重复空转无法阻止停滞计数；文件或工具证据真实变化会清零。
- **目标替换规则。** `persistent_control` 的 `rebind` / `replace` 会清空旧进度、证据、停滞计数、完成候选、等待和票据，递增 generation 并转回 Active。普通人工消息通过 `bind_human_run` 进入：任务处于 Active/Waiting 时，非“继续/continue/go on/keep going/接着做”等纯续跑词会自动把目标替换为该消息，避免用户换题后旧目标继续占票；只有 Paused/关闭任务才保持不恢复的旧规则。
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
| A06 故障恢复 | 数据库持久化、旧 boot 的 Waiting/Active 恢复为 Paused、清除 pending 票据、保留目标/进度；验收失败不标 Done；调度入队失败暂停。原子终态事务与提交前/失败回滚故障注入通过（本地 DB；服务端并发屏障和完整断电矩阵仍属发布验收） |
| A07 预算 | 第 13 轮拒绝、wall-clock 超时、硬 Credits 预留校验、软阈值警告、3 次相同宿主轮次指纹停滞、暂停时间不消耗预算、重新开启不重置累计费用；逐请求费用账本与快照、绑定运行费用基线、预算暂停原因持久化。通过（请求前预留并结算；并发子请求/原生子代理统一预留仍待补） |
| A08 质量 | 用户验收命令先失败不完成，产物通过且本轮正常提交后才 Done；证据引用写回；显式 finish 防止普通文本提前结束。通过（本地 shell 真实验收） |
| A09 兼容 | Fusion 子轮跳过注入；关闭路径 off 仅读取一次空快照，无工具/续跑/定时器；收尾接入原完成边界与队列。通过（模块测试；未跑完整 Fusion/Goal 集成场景） |

## 成本与前缀缓存补强（2026-12-22）

- **有验收命令时首轮与普通运行相同。** 首轮不注入 Persistent 系统上下文，不暴露完成/暂停/更新工具，仅保留可选的 `persistent_wait`，并直接把用户目标作为普通用户消息启动，不包一层续跑提示。宿主在本轮正常提交后直接运行固定验收：退出 0 即标记 Done 与证据，不再调用模型；失败才写入错误和输出末尾（最多 1200 字符）并安排首个带完成工具的完整续跑，避免模型盲猜失败原因多跑一轮。验收期间用户变更会被保留，同时结清本轮归属和费用。离线测试断言首轮上下文为空、提示等于原目标，并覆盖通过、失败诊断和工具选择。
- **一轮内系统前缀稳定。** 系统上下文只保留固定规则、目标和验收命令；进展与轮次只出现在续跑消息末尾。调用 `persistent_update` 或进入下一轮不会重写系统缓存前缀。回归测试断言两种变化前后字节一致。
- **Credits 是可选的显式上限，并有逐请求预留与账本。** `PersistentLimits::default()` 的 `max_credits_micros = None`；默认仍由轮次和运行时间控制无人值守开销。存在硬上限时，每次模型请求前按本次输入估算 token 与模型最大输出定价预留 `reserved_micros`，检查 `spent + reserved + new_reserve <= limit`，请求结算后把实际增量计入 `spent_micros` 并释放预留；`persistent_cost_entries` 保存每次预留/结算，快照返回 `costLedger`（每会话最多保留 200 条已结算记录）。默认不封顶也会记录实际花费与预留；`soft_credit_limit_micros`（CLI `--soft-credits` 或 `future persistent soft`、RPC `setSoftLimit`）只设置可见警告 `softLimitWarned`，不会暂停任务。试点脚本仍可显式传入 `--max-credits`（默认 5.0，仅用于评测）。
- **主运行、任务、下一轮票据与费用一次提交。** 收尾准备阶段先计算验收结果、目标/费用状态和确定性票据 `persistent-{task_id}-{generation}-{round}`，然后把 run terminal entries、`persistent_tasks`、`persistent_wake_tickets` 与费用账本结算放进同一个 SQLite 事务；票据 ID 由任务、generation 和下一轮次确定，作为续跑入队的 `client_request_id`，重试不会重复启动。提交前不存在票据/任务变更；提交后重放只消费同一票据。rewrite fallback 路径同样携带持久写入。
- **故障注入已覆盖事务边界。** 测试在终端事务提交前断言无票据/无任务变更，事务成功后四类记录同时可见；重复 `prepare_terminal` 返回空，`after_run` 重放返回同一 ticket，`bind_run` 幂等不重复计轮；畸形 terminal entry 让事务失败时，run 状态、任务当前运行、花费与票据全部回滚。
- **请求前预算预留。** 模型请求发出前由 Agent 估算本次输入和最大输出对应 micros，调用持久 preflight 原子检查硬上限并写入预留；模型请求结算增量后再释放预留。没有硬上限时仍记录预留和花费，用于看板和软阈值。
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

## 可靠性与费用补强（2026-12-22）

- **逐请求费用预留与完整账本。** 模型请求前估算输入 + 最大输出费用，按 `spent + reserved + estimated <= max_credits` 预留并写入 `persistent_cost_entries`；请求或轮次结算时以会话最终计费增量入账并释放预留。账本快照含每次预留、已结算金额、run/任务 ID 与状态；默认无硬上限时也照常记录。新增 `soft_credit_limit_micros`（`--soft-credits`、`future persistent soft`、`setSoftLimit`），只置 `softLimitWarned`，不暂停任务。
- **原子终态与票据。** `prepare_terminal` 在运行 terminal 提交前计算验收、目标状态、费用结算与确定性 ticket；`persistent_tasks`、`persistent_wake_tickets`、run terminal 和费用账本在同一个 SQLite 事务写入。票据 ID 是续跑入队的 `client_request_id`，事务提交前不可见，提交后重放只消费同一票据。定时器唤醒的 `claim_wake` 也在同一事务写任务状态与票据，`bind_run` 在同一事务消费票据并绑定运行。
- **宿主侧无进展。** 每轮收尾由宿主基于本轮真实 tool call / tool result 证据和证据文件内容计算 `RoundSettled` 指纹并更新停滞计数；`persistent_update` 仍负责更细粒度证据记录，但不再单独决定停滞。连续重复三轮进入 `no_progress`。
- **目标替换。** `rebind`/`replace` 清空旧进度、证据、停滞、完成候选、等待与票据，递增 generation；普通人工消息在 Active/Waiting 任务上若不是纯续跑词，自动替换目标。Paused/关闭任务仍不因闲聊恢复。
- **故障注入。** 测试覆盖终端事务提交前无票据、事务后 run/task/ticket/账本同时可见、重复 prepare 无写入、after_run 重放同一 ticket、bind_run 幂等；畸形 terminal entry 导致事务失败时全部回滚。
- 当前验证：`future-persistent` 17/17；Agent `persistent::` 33/33；Agent `session::database::` 56 passed / 1 ignored；Agent `session::persistence` 29/29；`future-persistent`/`future-agent`/`future-cli` 离线全目标 clippy 零警告；`scripts/docs/check-docs.py --scope docs` 通过；Desktop 与 Mobile `tsc --noEmit` 通过，相关组件测试 Desktop 11/11、Mobile 7/7。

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
3. 真实模型生命周期中的并发收尾屏障、逐一断电点注入（目前为终端事务提交前/失败回滚的故障注入）、完整 Fusion/Goal 集成场景尚未补齐。
4. 逐请求费用预留、结算账本与宿主轮次无进展检测已实现并通过本地测试；Fusion/Goal 完整集成和并发子请求统一预留仍需发布级覆盖。
