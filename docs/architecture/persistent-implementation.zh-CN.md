# Persistent Mode 实现与验收记录

对应设计：[Persistent Mode 技术设计](persistent.zh-CN.md)。日期：2026-12-21。

## 已落地范围

| 层 | 文件 | 内容 |
|---|---|---|
| 纯策略 crate | `orchestration/persistent/` | 状态机、热开关、代次失效、目标/进度、时间/轮次/Credits/停滞预算、有界上下文；零 I/O |
| Agent 适配 | `agent/src/persistent.rs` | SQLite 单会话任务、启动恢复暂停、幂等 start、人工/自动 prompt 绑定、收尾决策、定时器代次、工具与事件 |
| Agent 工具 | `persistent_update` / `persistent_finish` / `persistent_wait` / `persistent_pause` | 记录证据、显式完成、用户验收命令、无模型轮询等待、交还用户 |
| 运行时 | `rpc/session.rs`, `session_prompt.rs`, `runtime/session_runtime.rs` | `PersistentWake`、续跑入队、运行收尾边界、注入工具和世界状态；Fusion 子轮不注入 |
| RPC | `persistent_get`, `persistent_control` | 快照与 start/continueExisting/off/pause/resume/stop/setLimits/setVerification；expectedRevision 冲突、流事件 `persistent_changed` |
| Host/桌面 | `host/src/persistent.rs`, `Composer`, `PersistentControl.tsx` | 会话工具栏 ∞ 开关、轮次/Credits 状态、暂停/恢复/关闭/停止；服务端权威 |
| CLI | `future persistent` | status/on/continue/off/pause/resume/stop/verify，供 TUI 和其他客户端复用 |

默认关闭；12 轮、30 分钟、无 Credits 硬上限（可配置）；关闭只取消后续自动续跑，暂停/停止才会中断当前运行。目标完成自动退出持续模式。Agent 重启把 Active/Waiting 转为 Paused，保留目标和进度，用户 Resume 后继续。关闭/暂停/停止递增 generation，旧定时票据失效；同目标 start 幂等。

## 本次执行的自动验收

| 验收 | 覆盖与结果 |
|---|---|
| A01 基线语义 | 纯策略测试证明普通结束不改变状态；Agent 收尾仅 Active+enabled 且未完成时续跑，Done/Stopped 不再续跑。通过 |
| A02 热切换 | 1000 次随机开关/暂停/恢复/计费/进度：预算不倒退、代次失效；Agent 落盘测试证明第 3 步进度、目标、预算在 Off→Resume 后保留，明确完成的 resume 被拒。通过 |
| A03 收尾竞态（内核） | off/pause/stop 递增 generation，旧 timer 由 claim_wake 对比 generation；pending_ticket 防止重复票据；单运行租约继续复用 Agent 原有执行者。通过（内核；未做真实屏障 1000 次服务端压测） |
| A04 多端（协议基础） | RPC 快照/控制与 expectedRevision 冲突、幂等 start、`persistent_changed` 事件；CLI 和桌面调用同一服务端状态。通过（本地；未做手机/远程真实设备往返） |
| A05 等待与人工 | 未来时间返回 Wait 并不占模型轮次；到期合并为一次唤醒；到点时若已过期直接继续；用户输入/审批优先于 timer，Paused 收到人工消息自动恢复。通过（内核） |
| A06 故障恢复 | 数据库持久化、旧 boot 的 Waiting/Active 恢复为 Paused、清除 pending 票据、保留目标/进度；验收失败不标 Done。通过（本地 DB；未逐一注入断电点） |
| A07 预算 | 第 13 轮拒绝、wall-clock 超时、Credits 到限拒绝、3 次相同进度停滞、暂停时间不消耗预算、重新开启不重置累计费用；绑定运行记录费用基线。通过（内核） |
| A08 质量 | 用户验收命令先失败不完成，产物通过后才 Done；证据引用写回；显式 finish 防止普通文本提前结束。通过（本地 shell 真实验收） |
| A09 兼容 | Fusion 子轮跳过注入；关闭路径 off 仅读取一次空快照，无工具/续跑/定时器；收尾接入原完成边界与队列。通过（静态与模块测试；未跑完整 Fusion/Goal 集成场景） |

## 扩充测试与回归修复

补充真实 `ServerSession` + SQLite 夹具、RPC 契约和策略边界测试，并修复测试暴露的问题：

- `persistent_get` / `persistent_control` 补登记共享命令策略，避免客户端在分发前被拒绝。
- RPC 控制请求补 camelCase 字段映射，确保 `expectedRevision`、`rootUserEntryId` 真正生效。
- 重复关闭保持幂等；中文验收证据截断按字符而非字节，避免 UTF-8 边界 panic。
- 新增 completed turn 续跑、Waiting 转等待、热关闭清理运行、单票据与 generation 绑定、未到期/禁用不唤醒、版本冲突等测试。

## 已执行命令

- `cargo test -p future-persistent --offline`：12/12 通过。
- `cargo test -p future-agent --lib --offline persistent:: -- --test-threads=1`：13/13 通过。
- `cargo test -p future-agent --lib --offline -- --test-threads=4`：3462 通过，0 失败，7 忽略。
- `cargo test -p future-rpc --offline`：297 项及集成测试通过。
- `cargo clippy -p future-rpc -p future-persistent -p future-agent --all-targets --offline -- -D warnings`：通过。
- `cargo check -p future-cli -p futureos --offline`：通过。
- `npm --prefix desktop exec vitest -- run src/features/agent/Composer.tools.test.tsx src/features/agent/Composer.compaction.test.tsx`：31/31 通过。
- `npm --prefix desktop exec tsc -- --noEmit`：通过。

## 尚未完成的发布级验收

设计中的 30 个任务 × A/B/C × 3 次的真实模型对照，以及 Windows/macOS/Linux Host 与 Android/iOS/远程桌面真实控制往返，需要运行中的模型和真实设备，本次没有产出成本/质量数字，不能宣称达到 10 个百分点提升。移动端和远程桌面的专用 UI 入口、截图与真实设备验证仍属于后续发布门槛；服务端协议和 CLI 已可直接驱动这些客户端接入。
