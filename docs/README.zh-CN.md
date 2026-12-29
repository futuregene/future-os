# FutureOS 文档

> [English index](README.md) · 使用产品从 [Wiki 首页](wiki/zh/Home.md) 开始，部署与排障查下方指南。
> 架构和设计页可能保留旧方案；核对页面状态和基线后再引用测试结果。
>
> `docs/` 下每篇面向用户的文档均为双语（`name.md`=英文，`name.zh-CN.md`=中文）；
> `testing/` 下的 agent 任务记录是刻意保留的仅英文例外。
> `scripts/docs/check-docs.py` 强制校验目录归属、双语配对、链接、脚本路径引用与代码围栏。
> `archives/` 下的历史审计文档保留原始时间与 commit 边界。

## 指南（`guide/`）

| 文档 | 内容 |
|---|---|
| [构建与安装](guide/build-and-install.zh-CN.md)（[en](guide/build-and-install.md)） | 前置条件、各平台工具链（macOS / Linux / Windows）、`make` 目标、GUI 打包、`future-goal` 安装、技能安装 |
| [持续集成](guide/ci.zh-CN.md) ([English](guide/ci.md)) | 影响范围检测、依赖图、共享 runner、合并门禁与手动专项验证 |
| [TUI](guide/tui.zh-CN.md)（[en](guide/tui.md)） | 终端界面（`future tui`）：全屏布局、键鼠、命令面板能跑的命令，以及哪些已经接上 agent |
| [渠道配置](guide/channels-config.zh-CN.md)（[en](guide/channels-config.md)） | `~/.future/channels/config.json` 统一参考（agent / providers / Feishu / DingTalk 块、默认值） |
| [通道 provider 参考](guide/channels-providers.zh-CN.md)（[en](guide/channels-providers.md)） | 共享桥上的通道：能力矩阵、逐通道配置、成熟度、诊断、主动外发 |
| [通道 provider 契约](guide/channels-provider-contract.zh-CN.md)（[en](guide/channels-provider-contract.md)） | 新增通道：provider 契约、入站/出站边界、配置、错误、测试与覆盖率要求 |
| [Rust 诊断日志](guide/logging.zh-CN.md)（[en](guide/logging.md)） | 各组件日志路径、发布配置、存储与历史事件、保留规则 |
| [Desktop Agent](guide/desktop-agent.zh-CN.md)（[en](guide/desktop-agent.md)） | 默认内置/外部服务、退出中断范围、CLI 接入、会话列表与正文页的运行状态口径、开发启动、日志与升级恢复 |
| [军机处](guide/council.zh-CN.md)（[en](guide/council.md)） | 主机选择、待办与回执、项目记忆、交付验收 |
| [主机模式](guide/desktop-host.zh-CN.md)（[en](guide/desktop-host.md)） | 前台 `future host` 启动、平台登录二维码、用 `future remote devices add` 配对、Ctrl+C、无 GUI 服务器构建与排障 |
| [本地模型 API](guide/model-api.zh-CN.md)（[en](guide/model-api.md)） | 用 `future models serve` 共享 CLI 模型、限制访问并在 FutureOS 里配置本地 provider |
| [自建中继](guide/self-hosted-relay.zh-CN.md)（[en](guide/self-hosted-relay.md)） | `future relay` 的部署、信任边界、与官方中继共存及运维 |
| [域名解析](guide/dns-resolution.zh-CN.md)（[en](guide/dns-resolution.md)） | 静态 musl 构建在没有 `/etc/resolv.conf` 时如何解析名字——哪些客户端会挂上解析器、候选路径、`FUTURE_DNS_SERVER` / `FUTURE_RESOLV_CONF`、NSS 限制，以及不覆盖的是什么（NATS 中继） |
| [客户端遥测](guide/telemetry.zh-CN.md)（[en](guide/telemetry.md)） | 仅登录 Future OS CN 时发送的默认开启、可关闭的使用统计：触发条件、字段、频率上限、崩溃上报与服务端契约 |
| [目录布局](guide/directory-layout.zh-CN.md)（[en](guide/directory-layout.md)） | 数据根、项目目录、凭据、应用、定时任务及旧文件的边界 |
| [本地应用](guide/apps.zh-CN.md)（[en](guide/apps.md)） | `~/.future/apps/` 下的应用、共享服务、访问令牌、后端接口和 `future app` |
| [数据备份与恢复](guide/data-backup.zh-CN.md)（[en](guide/data-backup.md)） | `future data`：离线备份、校验、恢复到原 home、中断恢复后的 resume/rollback，以及启动围栏 |
| [运行事件流的开销与回收](guide/run-journal.zh-CN.md)（[en](guide/run-journal.md)） | `agent.db` 里 `run_events` 的开销、4.4 GiB 与 1.3 GiB 下的实测读取耗时、`future session journal --reclaim`、一次性的 `VACUUM`，以及它永不触碰什么 |
| [会话历史召回](guide/session-history.zh-CN.md)（[en](guide/session-history.md)） | 单会话与跨会话检索、原文读取、字节分页与转录筛选 |
| [自查与设置](guide/self-inspection.zh-CN.md)（[en](guide/self-inspection.md)） | 通过 CLI 查询 Agent 设置、技能、工具、会话和对话记录，并修改全局设置 |
| [移动端延迟诊断](guide/mobile-latency-diagnosis.zh-CN.md)（[en](guide/mobile-latency-diagnosis.md)） | 移动端端到端延迟测量与诊断 |
| [截图工具](guide/screenshots.zh-CN.md)（[en](guide/screenshots.md)） | 用演示数据渲染真实桌面端 / 手机端界面，在无显示器环境产出截图、功能示意图与图文文档 |
| [UI 端到端测试](guide/ui-harness.zh-CN.md)（[en](guide/ui-harness.md)） | 在 `app.db` 副本上驱动桌面，采集操作、诊断证据与问题报告 |

仓库根 [README](../README.zh-CN.md)（[en](../README.md)）为入口；
[wiki](wiki/zh/Home.md) 是面向用户的应用指南。

## 架构（`architecture/`）

| 文档 | 内容 |
|---|---|
| [10× 体验目标](architecture/experience-10x.zh-CN.md)（[en](architecture/experience-10x.md)） | 体验与性能目标提案；后续分项[基准测试](../benchmark/tenx/README.md)不等于整体验收 |
| [10× 技术设计](architecture/tenx-design.zh-CN.md)（[en](architecture/tenx-design.md)） | 缓存、增量渲染、历史读取、视口与远程恢复实验方案 |
| [Goal 控制面](architecture/goal-control-plane.zh-CN.md)（[en](architecture/goal-control-plane.md)） | `future-goal` — 目标/todos/门禁/监控、should-run 内核、配额、事件溯源、交付闭环、多 agent、supervisor/worker 消息、web dashboard |
| [长程证据账本](architecture/long-run-evidence-ledger.zh-CN.md)（[en](architecture/long-run-evidence-ledger.md)） | 长程 goal 目标问责记录 — 墙钟、花费、验证结果、每个已关闭目标的显式边界 |
| [定时任务](architecture/tasks.zh-CN.md)（[en](architecture/tasks.md)） | 提示词与命令任务、触发器、全权限执行、调度内核及运行台账 |
| [Persistent 持续执行设计](architecture/persistent.zh-CN.md)（[en](architecture/persistent.md)） | 已搁置的原型，见[当时的实现与验收](architecture/persistent-implementation.zh-CN.md)。不是现行命令指南 |
| [Fusion 开发设计](architecture/fusion.zh-CN.md)（[en](architecture/fusion.md)） | `/fusion` 的运行级只读讨论、共享设置、持久化记录与多端接入 |
| [机器人与群组](architecture/bots.zh-CN.md)（[en](architecture/bots.md)） | 设计草案：单机器人、群组路由、串行执行与持久化记录，非已上线功能 |
| [SQLite 迁移](architecture/sqlite-migration.zh-CN.md)（[en](architecture/sqlite-migration.md)） | Agent/Desktop SQLite 存储布局与迁移策略 |
| [精简会话存储开发计划](architecture/stream-storage-development.zh-CN.md)（[en](architecture/stream-storage-development.md)） | 2026-10-27 实现和本地验收记录、[格式契约](architecture/compact-stream-layout.zh-CN.md)及[未发布的旧方案](architecture/stream-storage-development-unreleased-2026-10-26.zh-CN.md) |
| [会话存储空间基线](architecture/stream-storage-space-baselines.zh-CN.md)（[en](architecture/stream-storage-space-baselines.md)） | 原始调查、上一版两次合成测量、实际结构审计和内存原型；旧记录保留不覆盖 |
| [Desktop 内置 Agent 开发计划](architecture/embedded-agent-development.zh-CN.md)（[en](architecture/embedded-agent-development.md)） | 进程内完整 Agent、服务与宿主生命周期、实例锁、退出清理、升级安装、开发工具及分阶段验收 |
| [自动更新事务](architecture/automatic-updates.zh-CN.md)（[en](architecture/automatic-updates.md)） | 平台执行器、关停屏障、崩溃恢复和启动确认 |
| [Agent 启动仲裁与自愈](architecture/agent-supervision.zh-CN.md)（[en](architecture/agent-supervision.md)） | 同一数据根下 `future agent` 与 `future host` 谁启动 Agent：实例锁仲裁、让位而非失败、有界等待、崩溃熔断，以及 TUI 为何只连接（D11） |
| [回复结果语义](architecture/response-outcomes.zh-CN.md)（[en](architecture/response-outcomes.md)） | 回复结束的结果语义（停止 / 拒答 / 过滤 / 暂停） |
| [goal/](architecture/goal/README.zh-CN.md) | `future-goal` crate：[架构](architecture/goal/ARCHITECTURE.zh-CN.md)（en/zh）、[上游来源](../orchestration/goal/UPSTREAM.zh-CN.md)、[决策内核快照](architecture/goal/snapshots.zh-CN.md) |
| [共享包](architecture/packages.zh-CN.md)（[en](architecture/packages.md)） | `packages/` 约定：npm/workspace 包与 crate 边界 |
| [远程组件拆分](architecture/remote-package-development.zh-CN.md)（[en](architecture/remote-package-development.md)） | 已接入的 Rust 和 TypeScript 协议、客户端、服务端及分阶段验收记录 |
| [无界面宿主](architecture/headless-package-development.zh-CN.md)（[en](architecture/headless-package-development.md)） | `future host`、共享后端、数据兼容、测试归属与构建迁移 |
| [通道测试覆盖率](architecture/channels-test-coverage.zh-CN.md)（[en](architecture/channels-test-coverage.md)） | 通道框架的测试承诺什么，以及有意不覆盖的那几行代码及每行的原因 |
| [RPC crate](architecture/rpc.zh-CN.md)（[en](architecture/rpc.md)） | `packages/rpc` — protobuf 线上契约（唯一事实来源） |
| [远程下载分档](architecture/remote-download-tiers.zh-CN.md)（[en](architecture/remote-download-tiers.md)） | 桌面保存副本不是手机下载：按客户端分档（手机 10 MiB、桌面 512 MiB）、桌面档去掉了什么、旧 host 的受匹配拒绝文案及其验收证据 |

## 设计（`design/`）

| 文档 | 内容 |
|---|---|
| [工作区与会话：分页加载与归档设计](design/workspace-thread-archive-and-paging.zh-CN.md)（[en](design/workspace-thread-archive-and-paging.md)） | 定稿设计：树级归档与统一的"无活跃会话"前置规则、工作区归档与容器唤醒、只读详情、首次归档引导，以及工作区列表/工作区对话/临时对话的 keyset 分页 |
| [会话归档：运行日志清理与自动归档设计](design/archive-run-log-cleanup-and-auto-archive.zh-CN.md)（[en](design/archive-run-log-cleanup-and-auto-archive.md)） | 已实现的运行日志清理与自动归档：闲置判定、排除条件和恢复宽限期 |
| [军机处设计](design/council.zh-CN.md)（[en](design/council.md)） | 待办、三端交互、上下文、执行边界与工作方式改进 |
| [回复里的选项卡](design/choice-cards.zh-CN.md)（[en](design/choice-cards.md)） | 定稿设计：模型用 `futureos-choice` 围栏挂一张选项卡，答案进输入框草稿（可不选、可改、可与文字共存、可直接发），桌面/移动/远程三端同一实现；含真实界面样张与样式三方向对比 |

## 内部文档（`internals/`）

桌面应用与移动客户端的分模块工作文档：产品语义、数据模型、各平台沙箱、连接与远程行为、上下文压缩、移动端构建与平台对齐记录，以及 TUI 测试框架约定。

- [desktop/](internals/desktop/PRODUCT.zh-CN.md) — 产品语义、数据模型（`ER.md`）、颜色、沙箱（macOS/Windows/Linux）、连接与远程、嵌入式终端、压缩（文档地图见 `desktop/CLAUDE.md`）
- [compaction/](internals/compaction/compaction.zh-CN.md) — 运行时上下文压缩：两个策略及其参数、生产请求形状、开发指南（`compaction-development.zh-CN.md`）、检索接口，以及两个实验——闭卷（`compaction-closed-book-experiment.zh-CN.md`）与开卷（`compaction-open-book-experiment.zh-CN.md`）
- [mobile/](internals/mobile/README.zh-CN.md) — 移动端构建/TestFlight、iOS 平台对齐、流式同步设计与测量、鸿蒙兼容（带日期的审计与测量报告见 `archives/verification/`）
- [skill_reco/](internals/skill_reco/harness.zh-CN.md) — 技能推荐：[评测](internals/skill_reco/evaluation.zh-CN.md)、[运行框架](internals/skill_reco/harness.zh-CN.md)、[集成方案](internals/skill_reco/integration-plan.zh-CN.md)（历史设计记录），以及[换一个决策模型在同一批题上打分](internals/skill_reco/decider-comparison.zh-CN.md)
- [agent/](internals/agent/README.zh-CN.md) — gRPC 后端（`agent/`）的模块地图：turn loop、工具、LLM 层、会话、沙箱，以及改每一项前该读什么
- [host](internals/host.zh-CN.md) — `future-host`（无 GUI 的共享后端：store、agent bridge、tasks、remote、identity）的模块地图
- [Desktop NATS 桥](internals/desktop-nats.zh-CN.md)
- [Windows 安装/更新](internals/desktop-windows.zh-CN.md)
- [Provider 协议测试](internals/provider-protocol.zh-CN.md)
- 桌面专题：[Vibe 面板](internals/desktop/VIBE.zh-CN.md)、[早期压缩设计](internals/desktop/CONTEXT_COMPACTION.zh-CN.md)；现行检索见[历史检索机制](internals/compaction/compaction-retrieval-mechanisms.zh-CN.md)。
- 移动专题：[用 FutureOS 打开文件](internals/mobile/open-in.zh-CN.md)、[对话框审计](internals/mobile/dialog-audit.zh-CN.md)。

## TUI 设计（`tui/`）

| 文档 | 内容 |
|---|---|
| [Workbench TUI 规格](tui/workbench-spec.zh-CN.md)（[English](tui/workbench-spec.md)） | 历史设计记录：布局、键鼠、类型与当时的验收命令。现行操作见 [TUI 指南](guide/tui.zh-CN.md) |
| [工作台截图与验证](tui/verification.zh-CN.md)（[en](tui/verification.md)） | 旧版截图索引与复现步骤。当前操作见 [TUI 指南](guide/tui.zh-CN.md) |
| [没进表的界面文案](tui/i18n-homeless-strings.zh-CN.md) （[English](tui/i18n-homeless-strings.md)） | 当 workbench 绘制了取自 `workbench/i18n.rs` 之外的文案时会失败的检查：它读什么、看不见什么、顺带冻住的既有纯英文文案，以及在引入这张表之前离开的分支要移植的清单 |

## Wiki（面向用户的应用指南）

- 中文: [首页](wiki/zh/Home.md), [安装](wiki/zh/Installation.md),
  [快速开始](wiki/zh/Quick-Start.md), [使用 FutureOS](wiki/zh/Using-FutureOS.md),
  [设置](wiki/zh/Settings.md), [审批与沙箱](wiki/zh/Sandbox.md), [手机远程](wiki/zh/Remote.md), [技能](wiki/zh/Skills.md),
  [定时任务](wiki/zh/Scheduled-Tasks.md),
  [命令行工具](wiki/zh/CLI.md), [FAQ](wiki/zh/FAQ.md),
  [飞书](wiki/zh/Feishu.md), [钉钉](wiki/zh/DingTalk.md),
  [模型目录](wiki/zh/Models.md) *(自动生成)*
- English: [Home](wiki/en/Home.md), [Installation](wiki/en/Installation.md),
  [Quick Start](wiki/en/Quick-Start.md), [Using FutureOS](wiki/en/Using-FutureOS.md),
  [Settings](wiki/en/Settings.md), [Sandbox](wiki/en/Sandbox.md), [Remote](wiki/en/Remote.md), [Skills](wiki/en/Skills.md),
  [Scheduled tasks](wiki/en/Scheduled-Tasks.md), [CLI](wiki/en/CLI.md), [FAQ](wiki/en/FAQ.md),
  [Feishu](wiki/en/Feishu.md), [DingTalk](wiki/en/DingTalk.md),
  [Models](wiki/en/Models.md) *(auto-generated — do not edit by hand)*

两种语言还各有 `_Sidebar.md` / `_Footer.md` 导航页。

## 发布包内附说明（`dist/`）

这些文件在打包时逐字复制为发布包中的 `Readme.txt`：未签名的 macOS 测试
DMG、Windows 便携 zip 与 Linux 便携 tarball。它们是**活文档**——只与打包
流水线同步修改；发布工作流与 `scripts/build/` 下的脚本引用的就是这个确切
路径，因此不经同步修改
`.github/workflows/build-{macos-signed,windows-signed,linux}.y*ml` 就不得改名该目录。

- [readme-macos.txt](dist/readme-macos.txt) / [en](dist/readme-macos-en.txt)
- [readme-windows.txt](dist/readme-windows.txt) / [en](dist/readme-windows-en.txt)
- [readme-linux.txt](dist/readme-linux.txt) / [en](dist/readme-linux-en.txt)

## 历史档案（`archives/`）

历史审计快照；其结论仅适用于记录的日期/commit，不代表当前源码。保留
溯源用途——不要为对齐当前代码而改写。

- 模型目录：[回归测试使用的来源样本](archives/bughunt/model-output-provenance-20260911.json)和[未匹配记录](archives/bughunt/model-output-unmatched-20260911.json)。
- 安全核查：[Unix 沙箱](archives/verification/unix-sandbox-audit-2026-09-14.zh-CN.md)、[远程端到端加密](archives/verification/remote-e2ee-20260913.zh-CN.md)。
- 移动端验证：[Markdown 渲染](archives/verification/markdown-rendering-audit.zh-CN.md)、[浏览器同步](archives/verification/streaming-sync-browser-measurement.zh-CN.md)、[缓存重开](archives/verification/streaming-sync-warm-measurement.zh-CN.md)、[性能与能耗](archives/verification/performance-energy-2026-09-16.zh-CN.md)、[缓存和调度](archives/verification/remaining-performance-2026-09-16.zh-CN.md)。
- [testing/](archives/testing/) — 被取代的覆盖率战役任务记录快照，整体移出
  `testing/`；同属非用户文档仅英文例外

## 提案（`proposals/`）

- [superagent-borrowing.zh-CN.md](proposals/superagent-borrowing.zh-CN.md)（[en](proposals/superagent-borrowing.md)）—
  借鉴 `deepseek-ai/dsh-superagent-prototype` 的哪些部分、不借哪些，以及每条的
  代价、验收与回退。**未立项**：各项等 owner 决定。

## 维护者文档（`maintainers/`）

- [wiki-prompt.md](maintainers/wiki-prompt.md)（[中文](maintainers/wiki-prompt.zh-CN.md)）—
  （重新）生成 wiki 页面的提示词；定义范围、风格与页面清单。

## 审计（`audits/`）

`audits/` 用于正在进行的文档核查。结论落实后更新对应指南；只有仍需复现或追溯的证据才放入 `archives/verification/`。一次性排查和交接记录可从 Git 历史查阅。

## 测试任务记录（`testing/`）

- [Headless unsigned 下载与结果](testing/headless-unsigned-results.zh-CN.md)（[en](testing/headless-unsigned-results.md)） — 实际 dev 包、公开地址、SHA-256、CLI/sidecar 和静态/旧 Linux 验证
- [Headless 发布验收](testing/headless-release-acceptance.zh-CN.md)（[en](testing/headless-release-acceptance.md)） — 最终成功 CI、打包签名、真实安装升级、性能与同候选验收遗留清单

- [testing/](testing/README.zh-CN.md)（[en](testing/README.md)）— 逐模块覆盖率
  战役的任务记录：运行身份、测量命令、未覆盖行、各维度证据、waiver 与未解决项。
  面向 agent 的工作笔记，不是用户文档；按 `scripts/docs/check-docs.py` 中刻意的
  `PAIR_EXEMPT` 例外只有英文；被取代的快照保存在 `archives/testing/`。

## 文档如何保持正确

- `docs/wiki/{en,zh}/Models.md` 由 `make generate-models`
  （scripts/docs/generate_models.py）生成——切勿手工编辑。
- wiki 页面按 [wiki-prompt.md](maintainers/wiki-prompt.md) 的范围撰写：
  macOS/Windows/Linux 桌面、Android/iOS 远程、各平台沙箱、无独立 TUI 页、
  CLI 名为 `future`。传输细节归入排障/CLI 与仓库指南。
- 变更声明须对照当前源码核验并同时更新两种语言。索引只要列出一篇双语文档，两份索引就都要链接到各自语言的版本。
  历史核验记录保留原始证据，而非永久 PASS。
- [文档检查](../scripts/docs/check-docs.py)：`make check-docs`（或
  `python3 scripts/docs/check-docs.py`）强制校验目录归属、双语配对、本地链接、
  wiki 目标、代码围栏，以及现行文档中每个仓库内 `scripts/` 路径都真实存在
  （Windows 分隔符先归一化处理；文档中的 glob 必须至少匹配一个文件；
  `docs/archives/**` 作为冻结历史豁免）。两种模式：
  - 默认——问题即错误；`BILINGUAL_PENDING` 中的条目允许存在并只报告数量，
    因此迁移途中的文档树仍可校验。
  - `--strict-pending`——终验模式：债务清单必须为空，即每篇文档确实都有两种语言。
  - `--scope docs/guide,docs/architecture`——只报告这些路径下的问题，便于分片工作。
    过滤依据是问题**所属文件**，而不是报错文本。
- `docs/` 下的每个 `.md` 都需要两种语言（新增的 `docs/` 子目录自动继承该要求；
  `docs/wiki/` 按 `en/`+`zh/` 配对，`docs/dist/` 按 `-en` 后缀配对）。
  `docs/testing/` 与 `docs/archives/testing/` 作为非用户文档（覆盖率战役的
  agent 任务记录）被豁免；`BILINGUAL_PENDING` 债务清单必须为空。`docs/` 之外的
  Markdown 只允许 `WHITELIST` 中列出的路径；`EXTRA_PAIR_SCOPED` 要求其中少数
  文件也配对（`SECURITY*`、`THIRD_PARTY_NOTICES*`、`orchestration/goal/UPSTREAM*`、`scripts/README*` 和 `scripts/measure/mutation/README*`）。
- `make test-docs-check` 运行该校验器自身的回归测试，含反向用例
  （一旦校验器不再能发现问题，测试就会失败）。
- 当前没有任何流程自动运行它：**未接入 CI，也未接入 `make lint`**。
  若要接入流水线，应当作为一次明确的决定。
