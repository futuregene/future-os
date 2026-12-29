# 目录布局：`~/.future/` 下各目录的职责

FutureOS 的多数持久用户状态存放在 `~/.future/` 下（Windows 为
`%USERPROFILE%\.future\`）；goal 状态默认存放在项目内。本页给出各目录、所属组件与内容。
以下路径使用 macOS/Linux 写法；Windows 布局相同，根为 `%USERPROFILE%\.future\`。

```text
~/.future/
├── agent/                     # agent 后端（future-agent）
│   ├── settings.json          # agent 设置（模型默认值、沙箱等）
│   ├── models.json            # provider/模型目录：apiKey、baseUrl、models[]
│   ├── auth.json              # 按提供商 ID 保存的凭据
│   ├── agent.db               # 会话、运行、事件和技能清单的 SQLite 权威存储
│   ├── session-backups/       # `future session reset` 的无损重置前历史快照
│   ├── sessions/              # 保留的旧 JSONL 迁移来源
│   ├── run-events/            # 保留的旧事件迁移来源
│   ├── agent-instance.lock    # 每用户 Agent 单例锁
│   ├── agent-instance.json    # 安装器可读取的进程身份信息
│   ├── skills/                # 已安装的用户技能（APP_SKILLS_DIR）
│   ├── browser/               # CLI 浏览器工具状态（config.json、profile/、artifacts/）
│   ├── images/                # CLI 图片工具输出目录
│   └── logs/agent.log         # Agent JSONL 诊断（内嵌与独立）
├── tasks/tasks.db             # 定时任务定义、提示词版本和运行记录
├── apps/                      # 本地应用、共享代码及各应用的数据
├── fusion/                    # 共享只读讨论控制面
│   ├── fusion.db              # 设置及版本、运行、阶段、参与者、议题与正文引用
│   └── snapshots/             # 有界且带哈希的讨论文件快照
├── agent-app/                 # 遗留凭据目录（auth.json），向后兼容读取
├── channels/
│   ├── config.json            # 所有通道的配置（见 channels-config.zh-CN.md）
│   ├── <channel>/             # 每通道数据：会话文件、下载的附件
│   └── feishu/                # 飞书桥数据（会话文件、接收的文件）
├── tui/                       # 终端界面（future-tui）
│   ├── settings.json          # defaultModel、defaultThinkingLevel 等（见 tui.zh-CN.md）
│   ├── keybindings.json       # 按键绑定覆盖（由 /keymap 写入，启动时读取）
│   ├── logs/tui.log           # TUI 结构化诊断日志
│   ├── write.log              # 原始屏幕写入日志（仅 PI_TUI_WRITE_LOG=1）
│   ├── stderr.log             # TUI 占用终端期间写入的 stderr
│   └── crash.log              # 崩溃时的 panic 回溯
├── app/                       # 桌面 GUI（FutureOS App）
│   ├── app.db                 # SQLite 数据库（会话线程、run、审批等）
│   ├── images/                # 每线程图片树（thumb/ + origin/）
│   ├── review/                # 每个 workspace 的影子 git 评审仓库
│   ├── relay-root-certs.pem   # 中转 TLS 客户端使用的平台信任根快照
│   ├── remote-previews/       # 从已配对主机取回用于预览的文件（按时间与数量清理）
│   └── run_events/            # 旧版每次运行的 JSONL 日志，仅兼容读取
├── workspaces/
│   └── chat/                  # 每线程聊天工作区（agent 会话 / 线程 id）
├── mcp/
│   ├── mcp.json               # 所有工作区和运行模式共用的 MCP 注册表
│   └── sandbox/               # MCP 运行时和缓存的可写存储
├── remote_pairings.json       # 桌面远程桥凭证簿：每个配对设备一个槽位
├── remote_pairing.json        # 旧的单设备桥身份（按单槽位凭证簿读取，保留不删）
├── remote_pending_revokes.json # 待补偿的远程撤销请求（不含令牌）
├── relay.json                 # 客户端旧配置，已停用；用 --relay 选择中继
├── remote_peers.json          # 客户端角色凭据簿：本机连着的每台远程桌面一条
├── approval_rule.json         # 用户级路径审批规则
├── windows-capabilities.json  # Windows 沙箱 ACL 清理元数据
├── run/
│   ├── agent.sock             # Unix IPC 端点（Windows 不使用）
│   └── remote-control/        # 瞬态设备请求（`future remote devices add|remove|use`、`future remote peers connect|disconnect|takeover|remove`）
└── bin/                       # CLI / agent 链接：`future`、`future-agent`（见下）
```

各组件日志路径与保留规则见 [Rust 诊断日志](logging.zh-CN.md)。

## `~/.future/agent/` — agent 后端

`future-agent` 在这里保存配置和历史。`future run --model` 选择会话使用的模型，不会替它配置提供商或密钥。

- `settings.json` — agent 设置（compaction、retry、`maxTurns`、
  `defaultPermissionLevel`、`defaultModel`）。用 `future config get` /
  `future config set` 读写；设置在用到时才生效，因此读取不需要重启，`set` 也不会
  动到文件里的其他键。
- `models.json` — 提供商、地址和模型配置。用 `future config` 交互配置，或用 `future models providers` 检查配置。`future auth login` 负责 Future 平台登录。
- `auth.json` — 按提供商保存凭据，例如 `{"<provider>": {"type": "api_key", "key": "…"}}`。发起请求时先查该提供商的凭据，再查所选模型配置的密钥；不会按模型 ID、名称前缀或全局默认项借用其他密钥。旧文件允许提供商 ID 仅大小写不同。显式配置的本地服务可以不设密钥；CLI 适配器则要求本机 CLI 实际检测到了该模型。见 [请求解析](../../agent/src/models/mod.rs) 中的 `resolve_for_request`。
- `agent.db` — 会话、条目、运行、回放事件及技能清单的权威存储。`skills` 保存技能历史和卸载标记，`skill_installations` 记录检测到的安装，`skill_operations` 用于操作恢复。
- `session-backups/` — 每次真正执行的 `future session reset` 对应一个 JSON 文件：
  重置**之前**该会话的完整条目列表，写在数据库旁边，并由命令打印路径。它按构造就是无损的
  （数组即存储表示，不是投影），也是将来 `--restore` 的输入。只有重置会写这里，也没有任何
  清理机制——重置本身罕见且显式，而这个文件是被删内容唯一的副本。
- `sessions/`、`run-events/<session_id>/` — 保留的旧 JSONL 迁移来源；自定义旧目录的事件来源为 `.run-events/`。迁移后不再更新这些文件。排队 prompt 仍只保存在内存中。
- `agent-instance.lock` — 当前 FutureOS home 的单例锁。测试应隔离 HOME（Windows 同时
  隔离 USERPROFILE），或用 `FUTURE_HOME` 把 Agent 指向另一个
  FutureOS home（见[多实例运行](#多实例运行future_home)）；仅更换 TCP 端口无法绕过单例锁。
- `agent-instance.json` — 记录 PID、主机名、可执行文件路径、FutureOS home，以及
  Windows 上的进程创建时间，供安装器核对进程身份；还记录 `grpcAddr`，即 Agent 实际绑定的
  地址（TCP 为实际绑定的地址与端口，按用户端点则为 `unix://…`），在监听器起来后写入。
  异常退出后文件可能残留；以操作系统锁为准。`auto` 发现顺序先读 `grpcAddr`，找不到才退回
  按用户端点——TCP Agent 不创建 socket，这是 CLI 能找到它的唯一途径；显式设置的
  `FUTURE_AGENT_GRPC_ADDR` 则单独生效。
  锁冲突时，Agent 会报告持有者 PID、主机与可执行文件——以及该主机是否在本机可达——并给出
  停止它的命令或用 `FUTURE_HOME` 另立 home 并存的命令（在 HPC 集群这类共享家目录的主机上尤为重要：
  冲突的 Agent 可能运行在另一个节点上）。
- `skills/` — 两个技能发现目录之一（`APP_SKILLS_DIR`）；另一个是
  `~/.agents/skills/`（`AGENTS_SKILLS_DIR`）。技能是含 `SKILL.md` +
  YAML frontmatter 的普通目录。
- `browser/` — CLI 浏览器工具状态（`config.json`、Chromium 的 `profile/`、
  截图的 `artifacts/`）。遵循 `FUTURE_HOME`。
- `images/` — CLI 图片生成/编辑工具（`future tools call image …`）的输出目录。
- `logs/agent.log` — 默认写入结构化诊断日志（内嵌与独立 Agent）。

## IPC、审批规则与 Windows 清理

Unix socket 依次选择：显式 `FUTURE_AGENT_SOCKET`；否则始终由实例的 FutureOS home
持有端点——`<home>/run/agent.sock`（通过 `FUTURE_HOME` 重定向，默认
`~/.future/run/agent.sock`）。刻意不使用 `$XDG_RUNTIME_DIR` 这类共享运行时目录：
它是按用户而非按实例的，且在没有 systemd 登录会话的主机上可能根本无法创建或写入。
若 FutureOS home 位于无法承载 Unix socket 的文件系统（如 NFS），请将 `FUTURE_HOME`
指向本地文件系统上的目录。Windows 使用每用户命名管道而不是 socket
文件——home 被重定向时管道名会带上该 home 的标记。`future agent --grpc-addr <host:port>`
显式开启 TCP；客户端可用 `FUTURE_AGENT_GRPC_ADDR` 覆盖（渠道使用 `agent.grpc_addr`），
显式客户端 TCP 地址具有权威性——连接失败会直接报错，不会回退本地 IPC。

用户路径规则位于 `~/.future/approval_rule.json`，项目规则位于
`<workspace>/.future/approval_rule.json`，见[审批与沙箱](../wiki/zh/Sandbox.md)。
Windows 将 capability/ACL 清理元数据保存在 `~/.future/windows-capabilities.json`；
使用 `future agent --reset-windows-sandbox` 清理，不要在 ACL 尚存时手动删除元数据。
权限仍被活动沙箱使用时，reset 会拒绝清理。

## 多实例运行（`FUTURE_HOME`）

`FUTURE_HOME` 替换整个 FutureOS home（即 `~/.future` 根目录本身），
这正是第二个完全隔离实例的基础：

```bash
# 实例 A：默认 home
future agent

# 实例 B：自己的锁、数据库、会话、日志、技能与 IPC 端点
FUTURE_HOME=/tmp/futureos-b future agent

# 客户端设置同一个 home，即接入实例 B
FUTURE_HOME=/tmp/futureos-b future tui
```

以下实例数据随配置移动：`<home>/agent`（settings、models、`auth.json`、
`agent.db`、sessions、`agent-instance.lock`、skills、images、logs）、
`<home>/run/agent.sock`、`<home>/app/`（桌面应用的数据库、图片、评审仓、预览与日志）、
`<home>/apps/`、`<home>/fusion/`、`<home>/tasks/tasks.db`、`<home>/workspaces/chat/`、`<home>/channels/`、`<home>/tui/`、
`<home>/bin/`、`<home>/mcp/`、`<home>/approval_rule.json`、远程配对凭据簿与
`<home>/windows-capabilities.json`。因此两个实例不会共享锁、数据库或端点，相互也无需停掉。

**不**随之移动的是操作系统的 home：针对 `~/.ssh` 的沙箱守卫、iMessage 渠道读取的
Messages.app 数据库、TUI 的 stderr 重定向，以及共享的 `~/.agents/skills` 目录仍指向真实用户 home。
项目级状态（`<workspace>/.future/approval_rule.json`、`<workspace>/.future/goal/`）
留在各自项目里。该值必须是绝对路径——相对路径或空值会被忽略；目录不存在时会自动创建。
客户端通过设置同一个 `FUTURE_HOME` 选择实例，它自己的 UI 状态
（`<home>/tui/`、桌面应用的 `<home>/app/`）也随之移动。

## `~/.future/agent-app/` — 遗留凭据目录

agent 解析 `auth.json` 时会先读 `~/.future/agent/auth.json`，只有该文件无法加载时
才回退到 `~/.future/agent-app/auth.json`（向后兼容旧版 GUI 写入的凭据）。
规范位置的空对象仍然是权威配置，不会重新启用旧密钥；GUI 的文件访问
守卫把 `agent/` 与 `agent-app/` 都视为凭据位置。新的写入都落到 `~/.future/agent/`。
这不表示沙箱隔离了凭据：`auth.json` 当前为 CLI 技能保留了硬拒绝例外，见
[SECURITY](../../SECURITY.md)。

## `~/.future/channels/` — 渠道桥

归 `future-channel` 所有。所有通道——[通道 provider](channels-providers.zh-CN.md)
里列出的框架通道，以及自建桥的两个——都配在同一份 `config.json` 里：一个 `agent`
块、每个通道一个 `providers.<id>` 块，另有遗留的顶层 `feishu` / `dingtalk` 块。
完整 schema 与默认值见 [channels-config.zh-CN.md](channels-config.zh-CN.md)。
若文件不存在，桥会写入默认模板并退出，提示编辑后重启。

`<channel>/` 保存该通道自己持久化的东西：会话映射文件，以及它下载过的附件。
`feishu/` 是飞书桥的目录，其中还保留了从平台收到的文件。整个目录遵循
`FUTURE_HOME`（见上文），因此隔离实例拥有自己的渠道配置、队列与状态。

## `~/.future/tui/` — 终端界面

`settings.json` 记录模型、思考等级、权限、主题、语言、侧栏布局、置顶会话和上次选择的工作区等。`/keymap` 将非默认快捷键写入 `keybindings.json`。字段见 [TUI 设置](../../tui/src/settings.rs)，操作见 [TUI 指南](tui.zh-CN.md)。

`logs/tui.log` 是诊断日志，`crash.log` 记录崩溃回溯，只有 `PI_TUI_WRITE_LOG=1` 才会把原始屏幕写入记录到 `write.log`。注意：TUI 占用终端时的 [stderr 重定向](../../tui/src/stderr_log.rs) 使用用户主目录下的 `.future/tui/stderr.log`，不跟随 `FUTURE_HOME`。需要隔离这份日志时还要隔离 `HOME` / `USERPROFILE`。

## `~/.future/app/` — 桌面 GUI

归 Tauri 桌面应用所有（见 `desktop/`）：

- `app.db` — SQLite 数据库（线程、run、审批请求等）。其中的 `app_settings` 表存放
  桌面端自己的偏好，`future desktop settings` 可以读写；`workspaces` 表存放工作区会话
  归档到的那些工作区，`future workspace` 可以读取并新增（见
  [自我认知](self-inspection.zh-CN.md)）。
- `images/` — 持久化的每线程图片树（`<thread_id>/thumb/`，工作区对话另有
  `<thread_id>/origin/`）。放在 `~/.future` 而非系统缓存目录，是因为 macOS
  可能清理缓存目录。
- `review/` — 评审功能使用的影子 git 仓库，每个 workspace 的 run 共享一个
  `<workspace_id>` 子目录。
- `run_events/` — 只兼容读取旧的 `<run_id>.jsonl`。当前版本把新回放事件写入 `agent/agent.db`，见[运行日志](run-journal.zh-CN.md)。
- `relay-root-certs.pem` — 平台信任根的 PEM 快照，仅作为远程桥连接中转的 TLS 信任库。
  每次连接都会重写，可以安全删除：下次连接会重建。见
  [桌面 NATS 内部说明](../internals/desktop-nats.zh-CN.md)。

## 远程凭据与中继

旧的 `~/.future/relay.json` 已停用。客户端每次启动用 `--relay` / `--relay-ca` 选择中继。不要和 `future relay init --dir` 在服务端目录中创建的同名配置混淆，后者仍由 `future relay serve` 使用。见[自建中继](self-hosted-relay.zh-CN.md)。

桌面远程桥把配对身份（`nkey_seed` + `user_jwt` + NATS 地址）保存在
`~/.future/remote_pairings.json`（位于 `~/.future` 根，而非 `app/` 下）——每台已配对
设备一个槽位，并记录当前在控制的是哪个 `pair_id`。多设备之前配对的安装把单条凭证留
在 `~/.future/remote_pairing.json`，该文件会按单槽位凭证簿读取并保留不删，这样降级
回旧版本仍能找到一个配对，而不是另发邀请（那会吊销凭证簿里的那一条）。显式解除配对
会同时删除两个文件。

## `~/.future/tasks/tasks.db` — 定时任务

桌面和 `future host` 从这里读取计划并记录运行。`future task` 读写同一个数据库，但不执行任务。它与项目内的 Goal 账本不同，也不在 `future data backup` 范围内。见[定时任务](../architecture/tasks.zh-CN.md)和[备份范围](data-backup.zh-CN.md)。

## `~/.future/council/` — 军机处

执行主机按平台及账号分别维护 SQLite 账本，保存项目归属、回执、记忆和长期职责等记录。Agent 的原始会话不存放在这里。见[军机处](council.zh-CN.md)。

## `~/.future/apps/` — 本地应用

由 `future-host` 的应用监督器（`host/src/apps/`）和它启动的唯一一个
TypeScript 服务管理（见[应用](apps.zh-CN.md)）。根目录是所有应用共用的一个
FutureOS 工作区和一个 Git 仓库；每个应用是它的子目录，旁边还有公共组件和服务自己的
临时空间：

- `AGENTS.md` — 共享仓库里改应用时按子目录定位的规则；`shared/` — 跨应用公共页面组件与
  后端辅助代码（页面用 `_shared/<path>`，后端用 `../shared/<file>`）。
- `<id>/app.json` — 清单：`id`（必须等于目录名）、`title`、`description`、
  `icon`、`entry`、可选的 `backend`、`createdAt`、`version`。
- `<id>/index.html` 及资源 — 应用页面。所有 URL 都是相对的，因为页面挂在
  `/a/<id>/` 下。
- `<id>/server.ts` — 可选后端，不复制到别处：原地导入，文件修改时间变了就重新加载。
- `<id>/data/` — 应用自己的文件。`future app rm <id> --yes` 会一起删掉。
- `apps.json` — 桌面的界面状态：置顶的 id 与最近打开时间。只是界面状态；有哪些
  应用始终以目录扫描为准。
- `.runtime/<version>/` — 从二进制释放出来的服务与其 `package.json`，首次使用时写入。
  不要手改；升级会写一个新的版本目录。
- `.state/server.json` — 运行中服务的 pid、端口和控制 token，第二个客户端据此复用，
  而不是再起一个服务。
- `logs/app-host.log` — 服务的 stdout 与 stderr，5 MB 轮转。
- `package.json` — `{"type":"module"}`，让 Node 把每个应用的 `.ts` 当 ES 模块；
  `.gitignore` 排除 `data/`、运行时临时文件和生成的 `package.json`。

## `~/.future/run/` — 瞬态运行时状态

这里没有数据，只有「运行中的进程」和「终端」互相找到对方的方式。

- `agent.sock` —— Agent 的 Unix IPC 端点（Windows 用命名管道；指定 `--grpc-addr` 时走 TCP）。见上文的端点章节。
- `remote-control/` —— `future remote devices add|remove|use`、`future remote peers connect|disconnect|takeover|remove` 用来请求运行中的 Desktop 签发邀请、停止服务某台设备、或把机器交给某台设备的请求/回复文件。请求里写的是发起进程自己在系统临时目录建好的回复路径，所以这个目录除了「即将被打印出来的邀请」之外没有别的秘密，也从不进入备份：被恢复的请求只指向一个早已退出的读者。超过两分钟的请求会被 Desktop 删除而不是执行；这个「多老」按文件名里发起进程自己的毫秒时钟判断，文件系统的修改时间只在名字里没有时间戳时兜底——共享文件系统（例如时钟慢了几分钟的 NFS 家目录）盖的戳不能把刚写出的请求当成早就没人等的。见 [desktop-host.zh-CN.md](desktop-host.zh-CN.md) §3.1。

## `~/.future/workspaces/chat/` — 聊天工作区

GUI 与 TUI 的每线程聊天工作区，每个子目录以 agent 会话 id（已知时，例如从导入
获得）或 GUI 线程 id 命名。TUI 会自己生成聊天会话的 id，并在 agent 打开会话之前
创建 `<chat root>/<id>`，所以两个界面把同一段对话归在同一个目录下。用户自选的
工作区位于别处，清理本目录时绝不会触碰它们。

## goal 控制面 — 项目本地，不在 `~/.future/` 下

`future-goal` 的状态是**项目本地**的：在项目目录运行它，全部状态存放在
`<cwd>/.future/goal/` 下（`FUTURE_GOAL_ROOT` 可为特殊场景覆盖状态根；
`~/.future/goal/` 不是默认位置）。见
[goal-control-plane.zh-CN.md](../architecture/goal-control-plane.zh-CN.md)。

```text
<cwd>/.future/goal/
├── registry.json                  # 目标注册表（每个目标一条）
├── goals/<goal_id>/
│   ├── events.jsonl               # 事件源账本（权威状态）
│   ├── runs.jsonl                 # 权威花费/运行账本
│   ├── next_action.txt            # 内核 should-run 决策快照
│   ├── next_action.stamp          # 该快照写入时刻（本机时钟）
│   ├── schema.json                # 事件 store schema 版本戳
│   ├── ACTIVE_GOAL_STATE.md       # 人可读的活跃状态投影
│   ├── status-cache.json          # status 投影缓存
│   ├── read_diagnostics.json      # 账本读取诊断（未知事件类型）
│   ├── scheduler-state/           # 调度器状态（随目标一起备份）
│   └── runs/                      # run-history（compaction/retention，LoopX 风格）
│       └── index.jsonl            # 追加式 run 索引
├── runs/
│   └── <run_id>.live.jsonl        # live 进行中 worker run 日志
├── inbox/
│   └── *.json                     # operator inbox（活性告警等）
└── backups/
    └── <ts>-<goal_id>/            # 每目标备份（账本 + scheduler-state + 注册表项）
```

## `~/.future/bin/` — CLI 链接

`future init` 只补装没有安装或卸载记录的内置技能，并在 macOS/Linux 上把 `future`（以及位于
`future` 可执行文件旁时的 `future-agent`）符号链接到 `~/.future/bin/`，
同时打印 PATH 配置提示。默认安装只链接 `future`（独立二进制已不再默认安装）。
Windows 安装版同样安装到 `%USERPROFILE%\.future\bin`。

## 相关

- `~/.agents/skills/` — 第二个技能发现目录（`AGENTS_SKILLS_DIR`），
  例如存放机器级技能。
- 项目内的 `.future/` 保存项目审批规则和 Goal 状态，建议加入 `.gitignore`。临时聊天工作区在用户数据根下，不在项目内。
