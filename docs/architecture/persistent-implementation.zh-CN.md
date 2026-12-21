# Persistent Mode 实现与验收记录

对应设计：[Persistent Mode 技术设计](persistent.zh-CN.md)。日期：2026-12-21。

## 已落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| 纯策略 crate | `orchestration/persistent/` | 状态机、热开关、代次失效、目标/进度、时间/轮次/Credits/停滞预算、有界上下文；零 I/O |
| Agent 适配 | `agent/src/persistent.rs` | SQLite 单会话任务、启动恢复暂停、幂等 start、人工/自动 prompt 绑定、两阶段完成、收尾决策、定时器代次、工具与事件 |
| Agent 工具 | `persistent_update` / `persistent_finish` / `persistent_wait` / `persistent_pause` | 记录证据、显式完成、用户验收命令、无模型轮询等待、交还用户；仅在当前运行属于启用中的持久任务时暴露 |
| 运行时 | `agent/src/agent/{mod,run_loop}.rs`, `rpc/session.rs`, `rpc/session_prompt.rs`, `rpc/commands/run_control.rs` | 每次模型请求重算模式上下文、工具可见性和预算 preflight；`PersistentWake`、续跑入队、运行收尾边界；入队失败暂停并清理票据；Fusion 子轮不注入 |
| RPC | `persistent_get`, `persistent_control` | 快照与 start/continueExisting/off/pause/resume/stop/setLimits/setVerification；expectedRevision 冲突、流事件 `persistent_changed` |
| Host / 远程协议 | `host/src/persistent.rs`, `host/src/remote_host/business/{mod,settings}.rs`, `packages/remote-protocol/` | 能力 `persistent_v1`；`get_persistent` / `persistent_control` 走远端设置路由并转发 Agent；协议 schema、生成类型和固定 features 同步 |
| CLI / TUI | `cli/src/commands/persistent.rs`, `tui/src/rpc/grpc_client.rs`, `tui/src/workbench/{live,mod,i18n}.rs` | `future persistent` 完整生命周期命令；TUI `/persistent [status|on <目标>|off|pause|resume|stop|verify <命令>]` |
| 本地桌面 | `desktop/src/features/agent/composer/PersistentControl.tsx` | 会话工具栏 `∞`；事件与窗口聚焦刷新，无固定轮询；轮次/Credits/暂停原因详情、目标启动、暂停/恢复/关闭/停止、`expectedRevision` |
| 远程桌面 | `desktop/src/features/remote-peer/RemotePersistentControl.tsx` | 能力门控的 `∞` 与详情面板，调用远端 `get_persistent` / `persistent_control` |
| 移动端 | `mobile/src/features/chat/composer/PersistentComposerControl.tsx`, `ComposerToolbar.tsx`, `mobile/src/remote/RemoteContext.tsx` | 能力门控的 `∞` 与状态 Modal；启动目标输入、预算/进展/暂停原因、暂停/恢复/关闭/停止；回到应用时刷新 |
| 实现文档 | 本文件 | 实现与验收证据；真实模型成本/质量对照和真机验收仍保留为发布门槛 |

默认关闭；12 轮、30 分钟、无 Credits 上限（可配置）。关闭只取消后续自动续跑，暂停/停止才会中断当前运行。目标完成自动退出持续模式。Agent 重启把 Active/Waiting 转为 Paused，保留目标和进度，必须显式 Resume 才继续；普通人工消息不会恢复已暂停任务。

## 本轮补齐的正确性边界

- **中途开启/关闭在模型请求边界生效。** 每个模型请求追加完整的当前持久上下文、过滤持久工具并执行预算 preflight；不再只在整个 Run 开始时注入。关闭后旧上下文和工具在下一次请求消失；正在发出的请求不强制取消。
- **暂停与人工消息解耦。** 人工消息只绑定 Active/Waiting 任务并计数轮次，不自动恢复 Paused；普通闲聊、追问或重启后的第一条消息都不会意外重启旧工作。
- **两阶段完成。** `persistent_finish` 通过验收后只写 `finish_pending` 候选；只有本轮正常 `completed`、任务仍启用且处于 Active/Waiting 时才转 Done。运行失败、用户 off/pause 会清除候选，验收期间任务被改动则拒绝写回候选。
- **预算与调度原因可追踪。** 新增 `pause_reason`（如 `credit_limit`、`time_limit`、`enqueue_failed`、`error`、`user_off`、`restart`）；Resume 清空。模型请求前会检查截止时间和 Credits 上限，达到上限即暂停且不会被收尾错误覆盖；自动续跑入队失败会清票据并暂停。
- **客户端状态实时化。** 本地桌面改为服务端事件驱动；远程桌面、移动端和 TUI 均接入同一服务端权威状态，并受 `persistent_v1` 能力门控。

## 已执行的自动验收

| 验收 | 覆盖与结果 |
|---|---|
| A01 基线语义 | 纯策略测试证明普通结束不改变状态；Agent 收尾仅 Active+enabled 且未完成时续跑，Done/Stopped 不再续跑。通过 |
| A02 热切换 | 1000 次随机开关/暂停/恢复/计费/进度：预算不倒退、代次失效；Agent 落盘与请求上下文测试证明第 3 步进度、目标、预算在 Off→Resume 后保留，当前运行在每次模型请求切换持久上下文与工具。通过（模型生命周期真实屏障压测仍属发布验收） |
| A03 收尾竞态（内核） | off/pause/stop 递增 generation，旧 timer 由 claim_wake 对比 generation；pending_ticket 防止重复票据；单运行租约继续复用 Agent 原有执行者；两阶段完成避免用户关闭被提前完成覆盖。通过（内核；未做真实屏障 1000 次服务端压测） |
| A04 多端 | RPC 快照/控制与 expectedRevision 冲突、幂等 start、`persistent_changed` 事件；CLI、TUI、本地桌面、远程桌面、移动端代码入口共用服务端状态。通过（类型、组件测试与协议/路由单测；未做手机/远程真实设备往返） |
| A05 等待与人工 | 未来时间返回 Wait 并不占模型轮次；到期合并为一次唤醒；用户输入/审批优先于 timer；Paused 不再被普通人工消息恢复。通过（内核） |
| A06 故障恢复 | 数据库持久化、旧 boot 的 Waiting/Active 恢复为 Paused、清除 pending 票据、保留目标/进度；验收失败不标 Done；调度入队失败暂停。通过（本地 DB；未逐一注入断电点） |
| A07 预算 | 第 13 轮拒绝、wall-clock 超时、Credits 到限拒绝、3 次相同进度停滞、暂停时间不消耗预算、重新开启不重置累计费用；绑定运行记录费用基线；预算暂停原因持久化。通过（请求前检查，单次在途模型请求仍可能小幅超出；无逐 token 预留） |
| A08 质量 | 用户验收命令先失败不完成，产物通过且本轮正常提交后才 Done；证据引用写回；显式 finish 防止普通文本提前结束。通过（本地 shell 真实验收） |
| A09 兼容 | Fusion 子轮跳过注入；关闭路径 off 仅读取一次空快照，无工具/续跑/定时器；收尾接入原完成边界与队列。通过（模块测试；未跑完整 Fusion/Goal 集成场景） |

## 已执行命令

- `cargo test -p future-persistent --offline`：13/13 通过。
- `cargo test -p future-agent --lib --offline persistent:: -- --test-threads=1`：19/19 通过。
- `cargo test -p future-remote-protocol --offline`：通过。
- `cargo test -p future-host --lib persistent_route`：通过。
- `cargo test -p future-tui --lib every_palette_entry_has_a_handler`：通过。
- `cargo fmt -p future-persistent -p future-agent -p future-host -p future-tui -p future-remote-protocol -- --check`：通过。
- `cargo clippy -p future-persistent -p future-agent -p future-host -p future-tui -p future-remote-protocol --all-targets --offline --locked -- -D warnings`：通过。
- Desktop `tsc --noEmit`、相关 `eslint` 通过；PersistentControl 专项 Vitest 2/2，RemoteComposer 107/107 与 i18n 键检查 2/2 通过。
- Mobile `tsc --noEmit`、相关 `eslint` 通过；PersistentComposerControl 专项 Jest 4/4，ComposerDock 与 RemoteContext 回归合计 94/94 通过。
- 移动端入口补测覆盖能力门控、运行中暂停附带 revision、关闭后可恢复、已完成任务可重新填写目标启动。

## 尚未完成的发布级验收

1. 设计中的 30 个任务 × A/B/C × 3 次的真实模型对照，尚未产出完成率、人工补发和 Credits 数据，不能宣称达到 10 个百分点提升。
2. Windows/macOS/Linux Host 与 Android/iOS/远程桌面的真实控制往返、断线重连和截图尚未执行；目前跨端证据是类型检查、组件测试和协议/路由测试。
3. 真实模型生命周期中的并发收尾屏障、逐故障点断电注入、完整 Fusion/Goal 集成场景尚未补齐。
4. 无进展检测目前仍主要比较最新摘要与证据引用，尚未升级为文件/测试结果等确定性产物指纹；Credits 为请求前检查而非严格单请求封顶。
