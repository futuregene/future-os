# Goal 控制面（`future goal`）

> （[English](goal-control-plane.md)）本地控制面，让长程 AI Agent 工作变得持久、可治理、可验收——目标、门禁、任务、证据与配额在聊天之外稳定存在，Agent 每次只执行一个有界回合，一个确定性内核决定下一步做什么。

> **归属声明。** `future goal` 含有派生自
> [LoopX](https://github.com/huangruiteng/loopx)（Apache-2.0）的代码——见
> `orchestration/goal/NOTICE` 与 `orchestration/goal/UPSTREAM.md`。Future Goal
> 是 FutureGene 维护的独立下游实现，不是 LoopX 官方发行版，也未经 LoopX 项目
> 认证或背书。

## 为什么需要

一次对话会丢失上下文；一个"帮我盯一周"的请求不该靠聊天记录撑着。`future goal` 把请求变成一个**持久化目标**：拆成任务图、挂上人工门禁、每步留证据、完成的定义是可验证的——跨会话、跨重启、跨多个并行 worker 都不会丢。

## 一张图看懂

```
目标 objective
   │
   ├─ 任务图 todos（advancement / user-gate / monitor，--blocks 依赖）
   │
   ├─ 需要人拍板？ ──▶ 提出一个具体问题并等待（user gate）
   │
   ├─ 可以安全推进？ ──▶ 内核发出决策包：run 这个 todo / wait / replan / terminal
   │
   ▼
Agent 执行一个有界回合（gRPC）→ 写证据 → 内核据此决定下一回合
```

> **编排者是 AI agent，goal 控制面是它的看板 + 操纵杆。** 设计原则——kanban 而非
> 规则引擎、带可观测/操纵杆的 agent 编排者、用户经 skill 驱动、CLI 单一接口、
> 持久状态优于 session 记忆——统一维护在
> [`goal/ARCHITECTURE.zh-CN.md`](goal/ARCHITECTURE.zh-CN.md)，
> 此处不再重复；本页只讲运维模型。

## 核心概念

| 概念 | 命令 | 说明 |
|---|---|---|
| 目标 goal | `init` | 项目本地状态 `<cwd>/.future/goal/`，事件溯源 + 可重放 |
| 任务 todo | `todo add/update/claim/complete/archive/supersede` | 类别：advancement（推进）/ user-gate（人工门禁）/ user-action（不冻结的人待办）/ monitor（监视）/ blocker（阻塞）/ coordination（编排记账）；`--blocks` 依赖链；`--priority`；`todo add --parent T` 在同一目标内建立不可变的组织父链（最多三层，与依赖/完成无关） |
| 证据 evidence | `todo complete --evidence` | **非空强制**：关单必须写明实际落地了什么（路径、attempt id、测量结果），`--force` 是操作者显式覆盖；关 advancement 任务还要求交代退出意图——`--no-follow-up` 或 `--successor <todo>`，静默关单会被拒绝 |
| 验收契约 acceptance | `todo add --acceptance "tok1,tok2"` | 关单证据必须包含全部 token（大小写不敏感）——"done ≠ delivered" 的硬形式 |
| 验证器 verify | `todo add --verify "cmd"` | 每个 **run 回合边界**后内核执行命令，exit 0 才算完成；上限 `--max-validation-attempts`。用于机器可判的确定性交付物。**不适用于探索性任务**（检索/报告）——内核判不了其正确性，正确性由编排 agent 读工件判断；手动 `todo complete` 也刻意不重跑 `--verify` |
| 写作用域 write scope | `todo add --required-write-scope` | 任务声明的写集合，检查两次：claim 时对比同行的有效 lease，**add 时对比所有未完成 todo 的声明**——若新 todo 的作用域与未完成的 todo 重叠（相同路径，或一个是另一个的祖先目录）则直接拒绝，并在报错里点名占位方（todo id、状态、占用者、作用域），让派工方改名重派。唯一放行口是派工方主动共用：`--role supervisor --note "为什么"`。每个 todo 还记录 `created_by`（角色 token 或 `--created-by <id>`）——只看 `role` 分不出“supervisor 派的”和“worker 自建的” |
| 租约 lease | `lease claim/renew/release/expire/status` | 任务被谁租用、多久过期。**租约活性自愈**：记录持有进程 pid，进程死了自动回收——杀掉 worker 后无需手动清理 |
| 门禁 gate | `gate resolve` | 普通门禁只阻塞依赖它的任务，无关工作可继续执行和完成；`--global-gate` 才全局冻结。门禁是决策点不是工作项：对 gate 用 `todo complete` 会**报错并指向 `gate resolve`**（决策被记录，绝不默默标 done）；user-action（不冻结的人待办）展示给用户但不阻塞 agent |
| 交付闭环 delivery | `delivery status/record/followthrough` | 完成 = `delivered` 待验证态；操作者用 `verified/failed/rework` 结案；3 回合未验证自动派生跟进任务 |
| 终局与前沿 terminal | `frontier show` | 验证式闭环：todos 完成/被取代 + 闭环意图 + 无验收缺口 + 无待决 deferred 工作，并给出缺口明细；同时投影成果连续段（outcome segments）、结构化 replan 规则与有界语义历史（N=50） |
| 仪表盘 dashboard | `ui` | 本地只读 Web 仪表盘，监听 127.0.0.1：目标卡片、关注队列、内核决策、todo DAG、worker/成本、运行/事件账本——经 SSE 实时更新；所有变更仍留在 CLI |
| 配额 quota | `quota should-run/usage/spend/decisions/evaluate` | 确定性 should-run 内核：每个回合的调度、拒绝原因、花费全部可审计 |
| 调度器 scheduler | `scheduler tick/show/record-host-failure/ack/liveness/relay` | 监视器节奏、宿主故障记录、活性心跳 |
| 多 agent | `agent onboard/list` | 注册并行 worker 身份与 workspace 写集合，通过 owner、依赖和租约协作 |
| worker 可观测 | `worker tail` | 把 worker 的实时回合日志（`.live.jsonl`）渲染成浓缩 tool/用量视图（`--raw` 看原始）——编排者观察 worker 实际在做什么的窗口，据此 steer / stop / 放行 |

## 用技能驱动 goal（推荐入口）

绝大多数情况下，你不需要手敲下面的 CLI——**用 `/future-goal` 技能让 Agent 自己驾驶**：

```
你（用户）说 "/future-goal 帮我盯着 X 一周"
   │
   ▼
Agent 加载 future-goal 技能（v4 驾驶手册）
   ├─ 1. 先 `future goal status` 查是否已有同类目标（有则续做，不重复建）
   ├─ 2. 与你确认计划（步骤/模型/thinking level）——除非你的指令已含完整目标与约束
   ├─ 3. `init` + 拆 todos（依赖 --blocks、硬校验 --verify/--acceptance 一起挂）
   ├─ 4. detached 派发；watchdog 通知唤醒后，核对证据与预算再决定下一轮
   ├─ 5. 用 `todo update --text` 纠正跑偏的 worker（下一回合生效）
   ├─ 6. 常规 steer 等回合边界注入；只有紧急纠偏才加 `--interrupt`
   ├─ 7. 遇到不可逆/昂贵/用户专属决策 → 挂 user gate 等你拍板（普通 gate 只冻结下游；global gate 冻结全部）
   └─ 8. 收尾：验收 todo 拷贝交付物到项目根 → validated closure（terminal）
```

**技能与 CLI 的分工**：技能负责"何时该做什么、如何拆解、如何驾驶"（编排层）；
CLI 是底层机制（状态内核 + 硬校验 + 决策）。技能是 v4 持续维护的驾驶手册，
与本页同步更新。其内容源头在 **`skills` git submodule** 的
`skills/builtin/future-goal/SKILL.md`（仓库 [future-skills](https://github.com/futuregene/future-skills)）；
改 `~/.future/agent/skills/` 的安装副本只对本地机器生效——要随仓库分发文档改动，
请改 submodule 源（向 future-skills 提 PR，再回本仓库 bump 指针）。

## 用户工作流（从零到闭环）

```bash
# 1. 从项目目录执行（或设置 FUTURE_GOAL_ROOT），创建并注册
future goal init --objective "..."
future goal supervisor register --goal G --session-id YOUR_CURRENT_SESSION_ID

# 2. 拆任务（依赖 + 硬校验一起挂上）
future goal todo add --goal G --text "..." --priority P0 --verify "cargo check -p X"
future goal todo add --goal G --text "..." --blocks T1 --acceptance "attempt,scored"
future goal todo add --goal G --role user --class user_gate --text "发布门禁" --gate-question "是否发布？"

# 3. 派发回合（每个并行 worker 独立 --agent-id；检查证据后再决定重启）
# 新 worker 会话默认继承已注册的 supervisor 作为父会话。
# 嵌套委派可用 --parent-session CURRENT_SESSION_ID 覆盖 lineage。
# 这不会复制上下文，也不会改变显式 resume 会话的父会话。
future goal run --goal G --agent-id mac-worker --model M --thinking-level L --max-turns 1

# 4. 人工拍板
future goal gate resolve --goal G --todo-id GATE --decision "approve"

# 5. 观察与闭环
future goal ui                           # 实时 Web 仪表盘（http://127.0.0.1:7717）
future goal status --goal G
future goal worker tail --goal G --agent-id mac-worker   # 观察 worker 实时回合
future goal frontier show --goal G        # 终局判定 + 缺口明细
future goal delivery record --goal G ...  # verified / failed / rework
```

## Web 仪表盘（`future goal ui`）

`future goal ui [--port N] [--root DIR] [--no-open]` 在 `127.0.0.1`（默认端口 7717）
起一个本地、**严格只读**的仪表盘。它每次请求都重放与 CLI 相同的事件账本，并通过
SSE 推送变更，因此页面始终是 `.future/goal/` 的忠实、实时投影——仅此而已：服务端
只读取 goal 状态根，且只存在 GET 端点（其他任何方法都返回 405）。所有变更（gate
resolve、cancel 等）仍留在 CLI——页面只显示对应的 `future goal` 命令。

- **总览（Overview）**：目标群（fleet）总数（活跃/终局/已取消目标、未决闸门、24h/7d
  运行/成本/quota 槽位）、关注队列（严重度、等待项、建议动作），以及按 triage 排序
  的目标卡片。
- **目标详情（Goal detail，多标签页）**：Board —— 内核的 should-run 决策（原因 + 代码
  + 等待项）、下一步动作、花费/吞吐（14 天 sparkline、token/成本/槽位分桶、7 天结果
  拆分）、未决闸门，以及 todo 依赖 DAG（分层、可点选检查器，含 verify/acceptance/lease/
  evidence 明细）；Todos —— 完整表格，含每个 todo 的 runs/token/成本汇总与活动窗口；
  Workers —— agent 租约、心跳、活性告警、每个 worker 的成本/token 汇总、交付闭环、
  replan 义务、验收缺口；Runs —— 运行账本（验证回执、失败类型、token、成本、证据）+
  语义历史；Events —— 原始事件账本。
- 所有状态在每次请求时都从 `.future/goal/` 投影出来；仪表盘不持有独立状态，也不写入
  任何内容。

## 有界接力与离线评测

```sh
future goal quota evaluate --goal G --compare G2,G3
future goal report --goal G --agent-id A --to B --message "See table.md"
future goal report --goal G --agent-id A --kind blocker --message "Waiting for data"
future goal scheduler relay --goal G --agents A,B --todos T,U --max-turns 2 --max-parallel 2 --execute
```

前三条不调用模型。评测以第一个目标为基准，比较账本记录的运行、耗时、失败、推断重试、交付和费用；缺计量时总额与差值为 `null`，局部金额见 `observed`。这不是因果评估，也不是账单。`--compare` 可省略。

`--to` 定向消息及 `--kind finding|blocker` 报告在下一轮读取，不强制中断或唤醒。路由不等于保密；消息、任务快照与增量记录是待核实的信息，不授予权限。交付保留旧摘要，并带有界 Markdown 和完整日志指针。

最后一条会消耗模型额度，必须显式指定已注册智能体、任务、总轮数（1–64）、并行上限（1–16）和 `--execute`。写入范围须在目标授权内；推荐给并行写任务分配互不重叠的工作树。前台调度器按优先级和依赖深度选择可运行任务，保留指定负责人，空闲身份可承接共享工作，但不自动复用旧会话。每项最多尝试一次；失败后停止补位，等待在途任务收尾。没有合格任务时可返回空列表，不代表目标已完成。

同一存储下同模型的限流或网关故障触发共享冷却。无法确认已接收运行的结果时，先查看原运行和产物，不自动重发。明确的上下文窗口溢出可在现有轮数内换一次新会话，不删除原历史。监视器合并普通通知（500 ms），紧急通知无需等待此窗口；进程内用变更事件，跨进程检查文件元数据，15 秒兜底巡检。增量回放仍校验完整文件前缀。

## 完成回执与契约执行

手动和自动推进任务关单都要求非空证据及全部 acceptance token；自动 run 还要求已配置的
验证器通过。缺证据属于交接被拒绝，不因模型正常结束就算成功。手动 `--force` 仍是有明确
记录的覆盖；token 出现本身不证明事实正确。

自动交付携带 JSON `task_delivery` 回执：goal/todo/worker/run/session 身份、验证结果、
最近证据、全文日志路径，以及所有 owner/class 中其他未完成任务数。阅读产物后再记录
`verified`。结束一个切片不自动编造后继关系，也不宣布全局完成；全局状态用 `frontier show`
检查。新 live 日志保留完整回复 `text_chunk.text`，内存和账本摘要保留有界的最近文字。

watchdog 投递 goal 事件；外部评分和算力结果需显式监控任务／适配器。外部请求已入队
不等于结果已验证。

## 硬校验优先（约定靠不住，闸门靠得住）

- 空证据关单会被**拒绝**（默认 fail-closed，`--force` 才放行）
- advancement 任务关单必须声明退出意图：`--no-follow-up` 或 `--successor <todo>`。内核不会替你发明后继，也不接受静默关单
- `--verify` 校验确定性交付物（如能编译、产物存在）；只在存在有意义的机器检查时使用，不要用它替代对研究正确性的审阅
- `--acceptance` 把"验收以外部可观测信号为准"变成硬校验
- 租约活性自愈：死进程的租约自动回收，重启 worker 不再需要手动 release
- 工作区守卫：多 agent 写冲突自动降级串行
- 缺少 write/edit 活动只作提示，不等于没有进展；shell 调用不自动算写入，provider input/execution 不重复计数。先读产物、验证和里程碑，再决定干预。
- 验证器异步执行、排空双管道、保留有界诊断尾部，独立默认 120 秒超时（正数 `FUTURE_GOAL_VALIDATOR_TIMEOUT_SECS` 可配置）。Unix 用 `sh -c`，Windows 用 `cmd.exe /D /S /C`。
- 手动完成在 delivery note 标记 `completion_basis`：人工审阅或显式覆盖，不伪装机器验证通过。

## 双向消息（supervisor ↔ worker）

supervisor（运行 `/future-goal` 技能的编排 agent）与其 worker 通过目标账本交换消息——
没有进程内推送通道。两个方向都走同一份事件源状态：

- **注册 supervisor**（每个目标一次）：
  `future goal supervisor register --goal G --session-id <supervisor-agent-session>`
  这把 supervisor 的 agent 会话 id 绑定到目标；worker 在 `replay` 时读到它，并把报告
  定向到它。

- **下行（supervisor → worker，持久指导）：**
  `future goal supervisor steer --goal G [--agent-id A] [--interrupt] --instruction "..."`。
  默认下一回合边界注入；`--interrupt` 才额外中断当前会话。`ControlIssued` 使用 UUID，
  按接收者确认，避免跨 worker 覆盖和广播被第一个消费者清空。完成回合持久写回后才确认；
  崩溃可重投，因此指导必须幂等。旧单槽 steer 账本保留兼容读取。

- **上行（worker → supervisor，持久合批报告）：**
  gate/完成/失败/基础设施通知先落账，Agent 离线也不丢。独立 watchdog 每批合并最多
  32 条，固定请求 key 和正文后以 `enqueue_coalescing` 推送，失败恢复重试。合批是
  fire-and-forget 的状态同步而非提问，所以编排者忙时排在它后面的多批会折叠成**一个**
  后续回合，而不是各自起一个 run（然后多半被 supersede）；编排者空闲时到达的单批仍立即
  执行。队列接收不代表
  supervisor 已行动；旧通知只触发当前状态核对。`supervisor events` 展示待送状态和控制/
  合批回执。

- **基础设施停止 + 死 worker：** 传输层丢失（agent 宿主重启、事件流被 reset）不再让
  worker 退出：这一回合记成基础设施失败（花费、失败原因都入账，不消耗修复预算），循环继续
  重试。同一个 todo 上连续三次传输失败才停 run，并上报 `infra_stopped`
  （`transport_budget`）；不完整重试预算耗尽同理。此前这类回合根本到不了写回：worker
  在任务中途死掉，回合在台账里没有记录，supervisor 只能重新派一个（实测：一个 goal 有 31
  次启动是这样凭空消失的）。
  直接死掉的 worker 不执行代码。detached run / supervisor 注册启动的独立 watchdog
  即使在最后一个 worker 死亡后也会检查死租约，且会提醒超过五分钟未验证的交付，
  不依赖新的付费回合。`scheduler tick` 保留为补充。宿主重启后重新注册，或用系统服务
  管理器运行 `supervisor watch --goal G`（`--once` 单次核对）；它不是自动安装的开机服务。

- **回合中观察 worker：** 上述消息都是回合边界驱动的。要看 worker *此刻*在做什么
  （在调哪些工具、token/成本消耗），用 `future goal worker tail --goal G [--agent-id A]
  [--lines N] [--raw]`——它把 worker 的 `.live.jsonl` 回合流渲染成浓缩 tool/用量视图。
  这是 steer/stop 操纵杆的可观测补充：先观察，再带完整上下文打断或纠正。

## goal 状态以 CLI 为准

控制面通过 **`future goal` CLI** 驱动与观察——目标状态是项目本地的
（`<cwd>/.future/goal/`），不属于任何一个客户端。TUI、桌面 GUI、移动端 App
与 IM 机器人目前没有内置的 goal 视图；它们通过 **`/future-goal` 技能**驱动
同一控制面（技能替 agent 编排 `future goal` 命令）。因为状态在项目里、技能
经 agent 服务运行，所以在一个客户端（如 TUI）启动的目标可以在任何其他客户端
（如飞书聊天）继续驾驶。

## CLI 全景（7 组 43 命令）

```bash
future goal registry        # 全部命令（组/命令）
future goal commands        # 按操作者旅程分组视图
```

多动词命令（`supervisor`、`worker`、`todo`）暴露逐动词用法：`<cmd> <sub> --help`
渲染该动词的精确签名（如 `supervisor steer --help` → `--agent-id` +
`--instruction`），`<cmd> --help` 列出其子命令——编排者无需解析合并后的顶层
usage 即可发现参数。

- **goal 组**（7）：`init` `cancel` `delete` `status` `ui` `models` `diagnose`
- **todo 组**（6）：`todo` `gate` `replan` `frontier` `lease` `task-graph`
- **agent 组**（6）：`agent` `scope` `lane` `supervisor` `report` `worker`（list / stop / **tail**）
- **ops 组**（18）：`version` `doctor` `history` `turn` `todo-event` `evidence-log` `backup` `authority` `profile` `quota` `scheduler` `store` `backfill` `privacy` `runs` `heartbeat-prompt` `worker-bridge` `run`
- **work-items 组**（3）：`attention` `inbox` `delivery`
- **cli 组**（2）：`registry` `commands`
- **canary 组**（1）：`canary`

## 与 FutureOS 其他部件的关系

- **Agent 服务**（`future agent`，默认按用户隔离的本地 IPC，`--grpc-addr` 可切 TCP）：`run` 通过它与 TUI/CLI 客户端相同的共享传输发现执行每个回合——默认走每用户本地 IPC，`FUTURE_GOAL_AGENT_ADDR` 指定显式 TCP 地址（显式地址是权威的：连接失败会如实报错，不会静默改道本地 IPC）
- **任何客户端都可经技能驱动**（TUI、桌面、移动端、飞书 / 钉钉）：goal 目标由 `/future-goal` 技能编排 `future goal` 命令驱动——桥与 goal 之间没有原生集成；门禁以 agent 消息形式提出一个具体问题
- **技能 `/future-goal`**：编排 Agent 使用本控制面的驾驶手册（v4 与本文档同步维护）
- **状态位置**：`<cwd>/.future/goal/`（加入项目 `.gitignore`）

## 更多

- 安装与构建：[build-and-install.zh-CN.md](../guide/build-and-install.zh-CN.md)
- 证据账本：[long-run-evidence-ledger.zh-CN.md](long-run-evidence-ledger.zh-CN.md)
- TUI 使用：[tui.zh-CN.md](../guide/tui.zh-CN.md)
- 技能源码：[`skills/builtin/future-goal`](../../skills/builtin/future-goal)（git submodule → [future-skills](https://github.com/futuregene/future-skills/tree/main/builtin/future-goal)）
