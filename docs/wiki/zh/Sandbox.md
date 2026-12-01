# 审批与沙箱

FutureOS 可以在文件访问前询问并限制 shell 命令，但**桌面默认是完全访问（`off`）模式**。
在让不可信任务访问文件前，请通过**设置 → 权限 → 审批模式**或输入框盾牌选择保护方式。
可用性在实际运行 Agent 的机器上检测。

## 模式与默认值

| 模式 | 行为 |
|---|---|
| **完全访问**（`off`，桌面默认） | 无审批规则、无 OS 沙箱，命令以当前用户权限执行。 |
| **手动审批**（`manual`） | 路径规则决定 Allow/Ask/Deny；普通读取、workspace/temp 写入可不询问。敏感路径及外部写入可能询问或拒绝。shell 除只读白名单外先询问。 |
| **沙箱保护**（`sandbox`） | 文件工具继续遵循路径规则；shell 在可用的 OS 后端中执行，通常不逐次预先询问。 |
| **自动审批**（`auto`） | 沙箱与路径规则同“沙箱保护”，但本会询问你的请求改由模型审核器决定：它批准或拒绝，并把理由返回给 agent。它同时需要 OS 沙箱和已登录的 FutureOS 账号，两种缺失的回退并不相同。**OS 沙箱不可用** → 请求改走手动审批，`auto` 设置仍保留，沙箱恢复后自动生效。**已登出或凭据失效** → 已保存的设置被持久降级为 `sandbox`（仍是沙箱档，走人工审批流程）；重新登录不会恢复 `auto`，而临时性的账号验证失败会保留原设置。 |

新 Agent 会话的旧式权限级别默认是 `all`。TUI、CLI、渠道客户端不会为新会话主动开启桌面
沙箱策略；继续已有会话时可能保留其策略。`future run --permission` 是独立设置：`all`
完全访问，`workspace` 启用审批门控，`none` 拒绝**所有**工具调用；它不选择 OS 沙箱。

## 平台支持

| 平台 | 后端 | 重要限制 |
|---|---|---|
| macOS | Seatbelt（`sandbox-exec`） | 文件系统规则；网络仍开放。 |
| 原生 Linux | 系统 Bubblewrap（按实际能力探测） | 基于快照的文件系统挂载；网络开放、没有 seccomp filter。WSL 不在支持的验证范围内。 |
| Windows | 非提权受限令牌 + 文件系统 ACL | 仅写保护；shell 读取和网络开放。既有 ACL 和父目录删除权限可能削弱保护。 |

Linux 在命令启动时保护已有匹配路径。尚不存在的受保护名称，以及命令执行中产生的新 glob
匹配，可能仅在结束后检测。检测不阻止创建、不回滚修改，也不能证明是谁创建的文件。
复杂重叠规则可能无法安全准备。平台可用不代表所有发行版、架构都完成了发布与独立安全验证。

## Linux 安装与诊断

通过发行版可信软件源安装 Bubblewrap：

```bash
# Debian / Ubuntu
sudo apt update
sudo apt install bubblewrap
# Fedora: sudo dnf install bubblewrap
future agent --probe-sandbox
future doctor
```

FutureOS 不捆绑或下载 Bubblewrap。基本写保护可用但读保护不足时，保留原模式并仅提示升级；缺少基本写保护时不提供沙箱。
请使用受维护、包含安全修复的可信系统包，不要换成来源不明的二进制。
安装或修复后，请完全退出并重启 FutureOS。

Linux 沙箱选项在检测中或不可用时仍显示但禁用。设置页提供原因、建议操作和诊断 code：

| code | 检查方向 |
|---|---|
| `binary_missing` | 安装系统包，并确保所在系统目录在 PATH 中。 |
| `path_rejected` / `binary_invalid` | 使用可信、可执行、root-owned 的系统程序，而非工作区副本。 |
| `version_too_old` / `version_unreadable` / `required_feature_missing` | 升级或修复发行版软件包。 |
| `user_namespace_disabled` / `proc_mount_restricted` | 请管理员评估主机/容器策略是否支持所需 namespace/mount；不要绕过组织安全策略。 |
| `probe_timeout` / `probe_failed` | 查看 `future doctor` 和本机日志。 |
| `probe_transport_error` | 恢复应用到 Agent 的连接；不表示平台永久不兼容。 |

明确不可用时回退到手动审批；瞬时连接错误保留设置。实际命令准备失败时，该次调用失败，
不会静默改为完全访问执行。Agent 可对必要的替代操作显式申请审批。

## 批准卡片与保存规则

卡片可提供**允许一次**、**拒绝**，或保存当前 workspace/chat 的路径规则。请核对真实
命令、路径与范围。Cmd/Ctrl+Enter 批准；Esc 拒绝，若规则编辑器已打开则先关闭它。
待审批请求没有超时。

规则保存在 `~/.future/approval_rule.json` 和 workspace 的 `.future/approval_rule.json`。
内置保护优先于用户规则。并非所有普通读取都会被拦截；允许一条规则不代表其中内容可信。

各运行模式共用 `<FUTURE_HOME>/mcp/mcp.json`。在操作系统沙箱内，`future mcp add`
和 `future mcp remove` 会自动向 FutureOS Agent 提交更新，无需添加用户审批规则。
注册表仍受保护，沙箱内的 shell 无法直接写入。FutureOS 在
`<FUTURE_HOME>/mcp/sandbox/` 下为 MCP 运行时和缓存准备可写存储，显式路径规则可以
限制该目录。服务器的启动权限见 [[命令行工具|CLI]]。

沙盒失败直接返回模型，不自动弹审批或重跑。模型先检查已完成操作，再提交剩余操作。
macOS/Linux 可在执行前声明具体文件读写权限，批准后命令仍在沙盒内执行一次；Windows
只支持具体写权限，仍受现有 ACL 限制。file 为已有文件，subtree 为已有目录及其内容；
创建文件可能需要父目录权限。卡片展示命令、用途、完整路径与读写范围，沿用允许一次/拒绝。
显式 macOS/Linux 脱沙盒申请仍可能授权整条命令，不能将批准当作安全重放保证。

## 不保证什么

沙箱不是网络过滤器、加密凭据库、回滚系统或完整的提示注入防线。Agent 的 `auth.json`
当前为 CLI 技能保留了硬拒绝例外，任意 shell 命令也可能读到它；不能认为沙箱隔离了所有
凭据。已保存规则和完全访问模式允许操作不再询问。应核对产物和文件改动，不要把秘密交给
不可信任务。

另见 [[使用 FutureOS|Using-FutureOS]]、[[设置|Settings]]、[[命令行工具|CLI]] 和
[[常见问题|FAQ]]。仓库 SECURITY.md 与各平台设计文档记录了进一步的边界和对应候选版本的
验证证据。
