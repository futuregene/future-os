# Desktop Agent 生命周期与恢复

[English](desktop-agent.md)

GUI 和 `future host` 默认在自身进程中运行完整 Agent。CLI、TUI、手机和其他客户端仍通过同一 RPC 使用服务，现有配置、数据库、会话和凭据格式不变。打包的 `future` CLI 继续用于技能、维护和独立 `future agent`，不再是 Desktop 默认启动 Agent 的必需进程。

## 启动与外部服务

Desktop 先检查当前系统用户、数据根及端点上的外部 Agent。兼容且就绪则连接它；默认端点没有服务且成功取得实例锁时，才启动内置 Agent。版本、协议或存储契约不兼容，以及实例锁被占用但服务不可用时，直接报告错误，不启动另一份 Agent，也不删除锁或打开第二份业务数据库。

显式设置 `FUTURE_AGENT_GRPC_ADDR` 的连接和 `FUTURE_DESKTOP_AGENT_MODE=external` 都只连接外部服务，失败不会自动接管。开发环境可先在另一终端运行 `future agent`，再以 external 模式启动 Desktop。默认 `auto` 同时支持兼容外部服务和内置服务，没有强制绕过外部 owner 的开关。

建不出 UNIX socket 的宿主（沙箱、容器、受 SELinux 限制的 Android 设备）改为在环回 TCP 端口上服务 Agent，一条命令即可：`future host --agent-grpc-addr 127.0.0.1:47200`。该地址上已有兼容 Agent 就连接它，否则内置 Agent 绑定该地址，且不创建 socket。这等同于把 `FUTURE_AGENT_GRPC_ADDR` 设为该地址并把 `FUTURE_DESKTOP_AGENT_MODE` 设为 `bind`——它是 `auto` 与 `external` 之外的第三种模式：只接受环回地址，其它地址直接拒绝，而不去猜一个本地服务。只知道同一个 FutureOS home 的客户端无需任何配置即可找到这个 Agent：Agent 把自己实际绑定的地址写进 `agent/agent-instance.json`，`auto` 发现顺序先试它（取值与 `FUTURE_AGENT_GRPC_ADDR` 相同），再退回按用户的默认端点。`FUTURE_AGENT_GRPC_ADDR` 仍然优先于它，也是连到另一个 FutureOS home 或另一台机器上 Agent 的方式。

release Desktop 配置的 Future 平台为非生产环境时拒绝连接外部 Agent；外部 owner 持有数据根时，不改写认证文件或删除 key。应独立退出该 Agent，再重开 Desktop，由本地所有者执行原有生产环境策略。开发版本保留明确选择的环境。直接账户、登录和技能指南请求也执行同一检查，不因 Agent 启动失败而绕过。Agent 正在停止时也阻止连接和本地启动，应等待它退出后重试。

CLI/TUI 连接内置服务时，必须使用同一系统用户、`FUTURE_HOME` 和端点设置。需要独立常驻服务时，先退出 Desktop，再独立启动 `future agent`，然后重新打开 Desktop。不能通过更换端口绕过同一数据根的实例锁。

CLI、TUI、Desktop 和 Channels 使用同一业务连接门禁。RPC 协议 2 要求业务命令和订阅携带完整的版本、协议、存储契约及实例/数据根信息；readiness 可先探测，但未验证客户端不能执行业务。旧客户端需同步升级，不能因为版本不匹配就启动另一份服务。数据库 schema 和文件格式不变。

Unix socket 旁的 `.owner.lock` 是端点租约文件，独立于 Agent 数据根锁。文件保留是正常现象，占用由 OS 锁判断；不要手动删除。活跃或无法判定的端点不会被替换，只有确认陈旧的 socket 才可回收；退出时只清理当前 listener 自己创建的端点。

## 选择主机上的 CLI 模型

在「设置 → 提供商」分别开启 Codex CLI 和 OpenCode CLI，然后在「设置 → 模型」搜索并开关具体模型。手动选择后，新增模型默认关闭。不筛选时打开整组开关可恢复自动启用新模型；搜索时批量切换只影响匹配行。关闭提供商、重新检查或重启 Agent 后仍保留选择。连接同一主机的客户端共享这份设置。

两种 CLI 只负责模型调用。FutureOS 提供系统指令、历史和工具协议，负责审批、执行工具。Codex 必须确认临时线程已隔离，不继承 Codex 内置指令或工具。OpenCode 必须加载下述临时插件；隔离不可用时不会回退到默认 Agent。

也可以先用 `future models opencode enable` 和 `future models opencode status` 查看主机目录，再执行 `future models opencode set_models opencode-go/subq-savant-1.4-free` 只选一个模型（请用实际列出的 ID）。`set_models` 不带 ID 表示全不选；`all_models` 恢复全选。Codex 对应 `future models codex`。TUI 中对应 `/opencode`、`/codex`。

会话历史以 FutureOS 为准。两个适配器都不接管你在 CLI 中已有的会话，也不依赖 CLI 历史恢复聊天。Codex 使用隔离的临时线程；历史前缀和配置一致时增量续接，否则从 FutureOS 上下文重建。OpenCode 可在同一次运行的多轮工具调用之间复用私有临时会话，不跨用户请求复用。切换模型、实际重置历史、删除会话或正常关闭 Agent 时，会释放对应的空闲 CLI 进程，不会重置其他会话的连接。

`future models opencode status --json` 和 `future models codex status --json` 分开报告 `contextWindow`（总窗口）、`inputLimit` / `outputLimit`（上游独立上限，未声明时为 `null`）与 `outputReserve`（Agent 预留）。输入预算取「总窗口减去输出预留」和独立输入上限的较小值，再留出安全余量；自动压缩不会晚于这个阈值。独立输入上限不重复扣减输出预留。

### Antigravity CLI (`agy-cli`)

主机需安装 [Antigravity CLI](https://antigravity.google/docs/install?tab=cli) 1.6.3 或更新的 1.x，单独安装桌面应用不够。运行 `agy` 登录，用 `agy models` 确认可用模型。在提供商页开启，或执行 `future models agy enable`。用 `future models agy status --json` 查看目录，`future models agy set_models <id>` 选用模型。TUI 对应 `/agy`。模型和思考档位分开选择：目录中的 `gemini-4-neon-high` 会归并为模型 `gemini-4-neon` 和思考档位 `high`，运行时引用为 `agy-cli/gemini-4-neon`，档位由会话的思考等级决定。旧组合引用（如 `agy-cli/gemini-4-neon-high`）仍会解析到基础模型并恢复对应档位。

FutureOS 管理会话历史。模型、工具、系统指令、历史和附件前缀一致时复用本会话的独占进程，只追加新消息和媒体。最多保留 4 个空闲进程，普通会话闲置 5 分钟后回收，长会话 15 分钟，优先淘汰较小的会话。切换 CLI 账号后请重新检查。重新检查会释放空闲进程，不中断正在推理的请求。复用进程不等于命中缓存：实际命中率用最终用量的缓存读取总和除以输入总和。逐请求记录中 `agyContinued`、`agyFragments` 和 `agyNativeCompaction` 分别表示续接、分段数和检测到的原生压缩。

回收时，支持关闭的 ACP 进程先接收 `session/close`（若正在生成先请求取消），超时则终止进程。关闭不等于清除磁盘记录。主机等待子进程退出，核对本进程启动日志中的新会话 UUID 和预检结果，只有唯一匹配时才用 `agy conversations clean` 按完整 ID 删除。不扫描清理目录，不续接个人聊天。强制终止、缺失归属证据或清理失败时仍可能留存本地记录。这不代表远端删除或安全擦除。

[套餐用量](https://antigravity.google/docs/cli/commands/usage/)：启用或重新检查会复用一次 `agy usage --json` 探测，不发送推理。`future models agy status --json` 的 `agyQuota` 是上次检查时的快照。仅接受能识别的模型组、剩余比例 `remainingFraction` 和可选的重置时间 `resetAtMs`。`reported` 表示有可解析的记录，不代表包含全部组。`api_key` 表示此登录方式不支持套餐查询，`unavailable` 表示无法取得或解析，不等于零。未登录或未启用时可能没有这个字段。套餐剩余量与 API 估价、缓存命中率互不等价。

额外积分：工具和媒体使用 [ACP](https://antigravity.google/docs/ide/extensions/acp/)，不能仅依靠命令行覆盖全局设置。每次 ACP 请求会检查主机 `~/.gemini/antigravity-cli/settings.json` 中的 `useG1Credits`（未设置时官方默认关闭）。如果已启用或无法安全检查，就不发起请求。请在原生 `agy` 的 `/config` 中确认 **Use AI Credits** 关闭。不会替你改设置。这不免除 API Key 或云项目本身的计费。

内联媒体按实际发送的二进制大小计算：单个文件最多 20 MiB，每次 ACP 请求合计最多 30 MiB。续接仅计算新增附件，重建需计算全部重发附件。文件符合大小要求也可能超过模型可用上下文。按请求记录的 `agyContextUsed` 和 `agyContextWindow` 仅取有效的原生占用量和窗口值，不是累计输入、缓存命中率或自动压缩阈值。

纯文本且关闭工具时使用 `stream-json`，按累计用量差值记账。其他请求走 ACP，历史作为内嵌上下文传递。新进程首次带媒体时先提交不含业务数据的控制步骤。**CLI 仍可能另用模型生成标题，本机或服务端也可能留存记录。** 标题用量不含在主请求估价中。若不能接受，请勿启用。

发送历史前核验自定义 Agent。临时本机 MCP 接口只提供工具定义，不能执行操作。FutureOS 取消原生工具执行，接收并校验整批调用，按主机权限审批和执行。已识别的 Gemini 档位支持图片、WAV/MP3、MP4。支持的音视频附件在接受消息时保留快照。不会自动上传普通 PDF 文件。

要把 PDF 作为原生附件发送，请先选择支持图片的 AGY 模型，在本条消息添加 PDF 文件并以 `/agy-pdf` 开头，例如 `/agy-pdf 请对比这两份报告`。这将授权当前任务把所附 PDF 发给模型；纯文本中的路径不会触发上传。只对当前任务保存文件内容快照，不写入 FutureOS 历史；下次需要原文时须重新附加并授权。已排队的 PDF 任务请取消并重发，不要编辑。CLI 仍可能保留自己的记录。若 ACP 提供可展示的推理摘要，会与回答分开呈现；不会从推理 Token 数推导摘要。

桌面、远程管理与手机的提供商设置只显示连接状态与登录引导，不显示用量百分比。请用 `agy usage` 或单独安装的「Antigravity 用量」应用查看额度。模型发现和请求前都核对 CLI 登录状态。检测到账号变化会停止复用并要求重新检查。登录成功但未提供稳定账号标识时，不跨轮复用；同一 API 路由下无法识别不同密钥。

可选价格覆盖：`~/.future/agent/agy-prices.json`（设置 `FUTURE_HOME` 时相应调整）。按模型解析时检查，刷新间隔 5 秒，不联网。只接受已知基础模型的完整美元费率，单位为每百万 Token。已有长上下文档位的模型还需提供同结构的 `long`，不能修改阈值。缺失或无效项使用内置快照，个人人民币覆盖值优先，历史估价不追溯更新。

```json
{"unit":"USD/1M_tokens","models":{"gemini-4-neon":{"base":{"inputUsd":3,"outputUsd":15,"cachedUsd":0.15}}}}
```

`agy` 1.6.3 单条文本约 192,000 字节时可能截断。长输入按 UTF-8 边界编号分段，每段最多 156,000 字节。独立工作目录中的 `PreInvocation` 钩子在中间步骤推理前停止，逐段确认；不执行会话文字，也不将其提升为系统指令。首次获得真实用量前，原生端可能淘汰较早的历史。为此，单次新增或重建的序列化文本，ACP 限 560,000 字节（另扣媒体开销），纯文本限 1,120,000 字节。带工具历史的冷启动超限时可尝试一次本地证据压缩。仍放不下时需要拆分输入或压缩会话，不再静默省略早期轮次。

Gemini API 档位报告 1,048,576 Token，但不保证全程保留原文。原生端可能更早压缩；高负载 ACP 续问会在可见请求中保留最新问题或其首尾，避免摘要只剩文件名。其他路由在 ACP 返回窗口前，Neon 和 Helium 默认 512,000，其余默认 128,000，尊重用户较小的上限。输出仍是软预算：Carbon 和 Argon 为 32,768，3.1 Pro 为 65,535，其他目录内 Gemini 模型为 65,536。模型发现不发起推理。

API 估价取自 [models.dev](https://models.dev/api.json) 的 Google 目录快照 `agent/src/models/builtin/agy-usd.json`，按每百万 Token 美元价和公共汇率换算。3.1 Pro 单次输入含缓存超过 200,000 时按长上下文计费。缓存读取只计一次，输出已含推理。已有人民币单价覆盖优先，包括零价。未知价格不按免费处理，估价不是订阅扣款。

### OpenCode CLI

需要主机上的 OpenCode CLI v2（包括 macOS 桌面版内置的 CLI）。沿用 CLI 的登录状态，仅导入付费的 `opencode-go/` 组。公开的 `opencode/` 免费模型不会列出，也不能选择：FutureOS 会替换 CLI 的系统提示，该免费路由会拒绝这种请求。完整模型名包含 `opencode-go/` 前缀，例如 `opencode-cli/opencode-go/subq-savant-1.4-free`。Go 组内目录基础价及所有阶梯的输入、输出、缓存读写费率均明确为零时仍显示免费标记，这不保证账号有权限或剩余额度。

`provider.go-active` 表示上游要求手动选择 Go，`provider.go-limit` 表示 Go 套餐额度已用尽，`provider.auth` 表示访问被拒。普通限流和 Go 额度错误可显示上游给出的重试秒数。遇到拒绝不会自动重发、换模型或回传原始响应体和请求头。

「Token 消耗」将 OpenCode 会话记录的美元金额与 FutureOS 的人民币 API 估价、平台积分分开显示，不相加。OpenCode 优先使用服务方上报的金额（包括零），否则也可能按目录估算。未记录不等于零；这些数字都不能代替订阅账单。

FutureOS 在专用子进程的临时工作目录里加载 OpenCode v2 服务端插件，不改全局配置。Go 使用 `/prompt`，订阅 `/event` 接收正文和模型公开的推理文字。只报告推理 token 的模型不会显示推理过程。事件流意外关闭时，用最终消息补齐文本，不重复提交请求。用量只按最终消息记一次，目录估价不是订阅扣款，输出预算不是服务端硬限制。

插件用一次性编号读取并移除请求文件，用 FutureOS 的指令和结构化历史替换 CLI 上下文。OpenCode 自带工具禁用；模型看见的 `fos_` 工具只是声明，实际调用由 FutureOS 校验、审批和执行。同一 FutureOS 会话在账号、模型、推理档位和工具一致时可复用后台进程（最多 4 个空闲进程，10 分钟超时）。复用进程并不保证上游缓存命中。

选中可用的 `opencode-cli` 模型后，如果没有可用的空闲进程，FutureOS 可以提前启动一个私有服务。预热只在空目录查询集成信息，不创建会话，也不请求模型。未使用的备用进程两分钟后过期。确认旧临时会话已删除、CLI 和账号匹配后，其他会话才能借用该进程。新会话使用独立的临时目录、插件、工具、缓存提示和传输编号，不沿用此前的消息或连接。每个进程同一时间只服务一个会话，最多加载 8 个独立工作目录。

使用 Responses 接口时，插件可在同一临时会话内保留 OpenCode 自己的协议项，以便增量发送。只有消息编号、工具调用及参数均匹配时才会保留；若历史不匹配，插件不改变 FutureOS 提供的历史。是否可以增量发送由 OpenCode 判断。无需另加提供商或 API 密钥。

对支持 `prompt_cache_key` 的路由，FutureOS 使用按会话、账号、普通版或 Go、模型及推理档位区分的缓存键，而不是让缓存键跟随临时会话编号。工具名称和参数对象按稳定顺序发送，不改变消息和数组的顺序。账号不明确、模型不支持或用户已配置缓存键时，不添加该覆盖项。缓存键只是给上游的提示，不写入会话内容，也不会强制延长缓存时间或额外发请求预热。命中率按缓存读取 token 除以总输入 token 计算，首次输入、上下文压缩和上游调度都会影响结果。

OpenCode 子进程使用 CLI 原有的登录状态。新建的临时会话先归档。工具调用通过校验后，适配器在工具执行期间最多保留连接 60 秒，供同一次运行继续使用。续用前再次核对账号、CLI、模型、工具、权限、归属和上一条已完成的消息。每轮仍完整替换模型上下文，并使用新的一次性请求标记。超时、被移出进程池或达到 32 步上限时释放连接。运行结束、失败或取消后，适配器会尝试通过 API 移除本次创建的会话。只处理当前请求持有的随机 ID，核对独立标记、临时目录、归档及子会话状态，不扫描或清理旧归档。只有删除后再查询返回 404，且仍在同一会话的同一个独占进程里，下一步才会沿用这个随机编号。新会话必须返回本次新生成的归属标记；不会恢复旧会话或沿用旧标记。若进程崩溃、清理超时或无法确认归属，OpenCode 仍可能保留记录。移除会话不等于安全擦除，也不影响服务端留存。

## Codex CLI 模型与附件

在「设置 → 提供商」启用 Codex CLI 后，主机按当前登录账号发现模型。关闭时，`models.json` 中 `providers.codex-cli.models` 的覆盖项会保留，但不会单独出现在模型列表中。再次启用时，只对当前可用的同名模型应用覆盖项。

- `contextWindow` 表示有效上下文。Agent 按模型报告的比例换算，只设置本次 Codex 线程，不改全局配置。`maxTokens` 用于预留上下文；较小的预算也会作为回复长度指引发给模型。Codex CLI 不提供硬性输出上限，实际用量可能超过预算。
- `future models --json` 中的 `supportsAudio` 和 `supportsVideo` 表示直接输入能力。音频只发给声明支持的 Codex 模型。支持原图的模型可接收长边不超过 6,000 像素、总像素不超过 1,000 万的图片，仍受文件和编码大小限制。
- 视频按路径传递。询问画面时，若模型可看图、主机装有 FFmpeg 且会话允许 `shell` 和 `view_image`，Agent 可自行抽帧检查。抽帧可能遗漏短暂动作，不能据此判断声音。

### 更新 Codex 估价

默认价来自 [GPT 价格目录](../../agent/src/models/builtin/gpt-usd.json)。要在不编译的情况下更新价格，在 `~/.future/agent/models.json` 的 `providers.codex-cli.models` 数组中合并对应模型的 `pricingUsd`，不要替换整个文件。例如：

```json
{"id":"gpt-6-luna","pricingUsd":{"input":0.1,"output":0.5,"cacheRead":0.01,"cacheWrite":0.125,"cacheWrite12h":0.25,"longContext":{"after":272000,"input":2,"output":1.5},"fast":2,"flex":0.5}}
```

重载模型配置或重启 Agent 后生效。`pricingUsd` 整行替换，不补齐可选档位。前四项必填，单位为美元/百万 token，`cacheWrite` 是短期写入价；未填 `cacheWrite12h` 时沿用短期价格。单次总输入（含缓存）严格超过 `after` 后，输入和缓存乘 `input`，输出乘 `output`。速度倍率 `fast`、`ultrafast`、`flex` 可选，默认 1。无效价格行回退到内置目录；已有 `cost` 字段按人民币终价逐项优先，包括零值。更新不改历史或进行中请求的估价，也不更改订阅扣费。

## 退出、重启与升级

- 内置宿主退出会停止所有客户端的活动、排队和审批任务，包括从 CLI/TUI 发起的对话。GUI 检测到工作或无法确认活动状态时会提示；选择强制退出会先执行清理，再退出。其他客户端会观察到取消或断线。
- 连接外部 Agent 时，只取消本 Desktop 提交的运行并关闭自身远程入口，外部服务和其他客户端继续运行。
- 排队中或状态无法确认的运行保留所有权，直到收到终态事件或核实终态；collector 失败不会让这些任务从退出取消范围中静默消失。
- 外部模式取消后必须核实对应 run 的终态；超时、断线或错误 run 的终态不能算成功。未确认的任务保留诊断并阻止更新、重置和重启。用户强制结束 Desktop 不能保证一个失联外部服务已停止这些任务。
- 主机模式的 Ctrl+C，以及 Unix 的 SIGTERM/SIGHUP，走有界停止流程。登录和配对数据保留，再次启动通常无需重新配对。
- 更新先下载、验签并确认中断范围，再完整清理。清理失败不启动安装器，也不在同一进程启动第二份 Agent。重启同样要求上一实例完成清理。
- 系统强杀、崩溃或开发工具链中断可能绕过正常退出；下次启动按已有事务恢复和权限回收机制处理。不要手动删除数据库、WAL、锁文件或 capability metadata 来“修复”启动。

Windows 自动更新使用独立观察进程等待 Desktop 退出，再运行安装器。安装失败且原程序完整恢复时才重启旧程序；回滚不完整时保留诊断，用户可重新运行可信完整安装器修复。便携版手动完整替换文件，避免混用不同版本的 Desktop 和 CLI。详细安装门禁见 [Windows 安装器预检](../internals/desktop-windows.zh-CN.md)。

退出、更新、重置和重启共享同一次停止操作，后来的请求不会重新清理或延长期限。清理在后台进行，主窗口保持响应并显示当前阶段；主机模式在 stderr 报告阶段。停止结果有 20 秒总期限，超时会报告失败并继续禁止安装或进程内重启，不会为了满足期限强杀写入线程或提前解锁。正常退出遇到失败时可选择是否结束整个进程；已确认的强制退出会记录失败后退出。维护动作执行到安装器接管期间，关窗不会抢先结束 Desktop。

启动时可在旧会话导入期间请求退出。取消会保留已经提交的会话，不把未读完的源记成损坏或提前标记全部导入完成；未提交事务回滚，下次启动继续导入。无法立即打断的系统 I/O 仍受安全门禁约束，不应手动删除 WAL 或锁来催促退出。

## 运行状态：会话列表与正文页

“回复是否还在到达”由两个时钟分别供给，而同一个窗口同时显示两者。

会话列表跟随宿主的 `thread-streaming-updated` 通知：`thread_streaming_monitor_loop` **每秒**采样一次 Agent 的 `list_streaming_sessions`，只在集合变化时发通知（`desktop/src-tauri/src/lib.rs`）。所以一个运行结束后，最多约一秒该会话就落到「更早」。

正文页原先只靠这次运行的 `thread-runtime-updated` 终态推送收掉自己的实时气泡（计时、思考中、停止按钮），另有两个兜底：本地发送的看门狗每 **15 秒**重读一次运行行（`useAgentThreadState.ts`），重新附着的运行每 **30 秒**重读一次（`useRunReattach.ts`）。终态推送一旦丢失，正文页就会把一个已经结束的运行继续画成进行中 15–30 秒，而侧边栏已经说这个会话结束了；2026-11-19 实测：某条回复的运行结束后，正文页的计时仍跳了 **47 秒**。现在外壳把同一条每秒答案作为 `streaming` 传给正文页，它变成 `false` 时正文页重读运行行。没有会话列表可读的界面（面板格）不传这个属性，仍只用推送加那两个兜底。

**权威是运行行，不是 streaming 集合。** `reconcile_streaming_observers`（`host/src/agent_bridge/observer.rs`）在 Agent RPC 失败时返回空集，`sample_thread_streaming_with` 对取集合失败也一视同仁（`unwrap_or_default`）。空答案的意思是“我们看不到有运行在 streaming”，不是“没有运行在 streaming”：据此收掉一条真的还在跑的回复，会把文本定稿、拿掉停止按钮，而运行仍在计费。所以这条答案只用来触发一次运行行读取，由行里的状态决定。

## 排障与日志

默认数据根是 `~/.future`；有效绝对 `FUTURE_HOME` 替换整个根。Desktop 写入 `<数据根>/app/logs/desktop.log`，前台 Host 写入 `app/logs/host.log`，内嵌与独立 Agent 都写入 `agent/logs/agent.log`。文件统一为有界 JSONL，测试版详细、正式版精简；路径、保留与启动过滤见 [Rust 诊断日志](logging.zh-CN.md)。宿主每次启动另存上次尾部到 `*.prev.log`。启动过程 panic 时会追加写入 `<数据根>/app/logs/crash.log`（UTC 时间、进程、线程、`file:line`、payload、启动阶段、尽力而为的 backtrace），该文件不裁剪——GUI 没有控制台，panic 的退出码 101 也不是 Windows 错误报告会记录的东西。Windows 更新恢复日志在 `<数据根>/app/logs/update-recovery.log`。

Desktop 的 `app/app.db`、`app/desktop.lock`、GUI 单实例范围、聊天临时工作区、配对和设备身份也遵循同一数据根。默认路径和存储格式不变。旧版本在使用覆盖目录时，可能仍把 Desktop 数据放在默认目录，而 Agent 数据位于覆盖目录；这些旧文件原样保留，本次不复制、合并或搬迁。选择默认数据根可访问其中的 Desktop 数据；覆盖目录使用自己的隔离状态。

| 现象 | 处理 |
| --- | --- |
| 外部服务版本不兼容 | 核对报错中的版本/协议，正常退出或升级外部服务，再重开 Desktop |
| 实例锁占用、服务无响应 | 确认是否还有 GUI、主机模式或独立 Agent 使用同一数据根；正常退出它，必要时重启系统；不删除锁 |
| 显式端点不可达 | 检查地址、对应服务和用户环境；不需要远端时取消显式覆盖，再重开 |
| 缺少 CLI，但 Agent 正常 | 放回匹配 `future` 或加入绝对 PATH；这影响技能和维护，不代表内置服务需要另一个 Agent 进程 |
| 清理失败，更新未安装 | 保存报错和日志，正常退出相关客户端后重试；持续失败时重启系统并运行完整安装器 |
| 宿主把进程杀掉（没有任何报错输出） | 主机的 OOM killer 或按用户 CPU/内存配额会直接发 SIGKILL，进程内无法报告。日志会保留被杀前记录的每个启动阶段；再查主机侧记录（`dmesg -T`、`journalctl -k`，或节点自己的配额/作业日志） |
| 安装失败且没有自动重开 | 查看恢复日志与安装诊断，完整修复安装；不强行启动混合或不完整回滚的程序 |

更新设置页会显示实际选择的 CLI 路径和版本。Desktop 通过只读 `future version --json` 核验连接契约及工具能力；开发提交后缀不同不必然不兼容。CLI 缺失、不兼容或缺少技能初始化能力时，修正该路径或放回匹配版本，不通过启动另一份 Agent 解决。

每次更新的阶段和结果保存在 `<数据根>/app/updates/<操作 ID>/result.json`，`latest.json` 指向最近操作。Windows 观察进程 ready 只表示接管就绪；最终结果以持久记录为准。停止页面也可查看更新结果，并在已安装或原程序完整恢复且门禁允许时重启。结果未知或回滚不完整时，不自动重试安装或重启；先检查记录和恢复日志，使用可信完整安装器修复。完成手工修复后可在更新设置页明确确认；这保留原失败记录，不代表自动验证成功，活跃观察进程仍会阻止确认。重试会重新下载、验签和清理，不直接执行遗留暂存包。

反馈时提供版本、平台、服务模式、错误和相关日志片段，去除 API key、配对链接等凭据。`future doctor` 可辅助检查环境；它不授权绕过实例锁。

## 开发启动入口

macOS/Linux 使用 `scripts/dev/start-desktop-macos.sh` 或 `scripts/dev/start-desktop-linux.sh`；Windows 使用 `scripts/dev/start-desktop-windows.bat`（委托 PowerShell）。它们构建/暂存 CLI，再启动 Tauri，服务选择由 Desktop 完成。移动端的 iOS/Android 脚本只管理移动开发会话，不启动 Desktop Agent。

`DRY_RUN=1` 只打印配置；`BUILD_CLI=0` 跳过 CLI 构建；`RUN_CHECKS=1` 运行静态检查，不跑单元测试；`DESKTOP_DEV_PORT` 指定 Vite 端口。端口占用直接失败，不自动换端口或结束占用者。相对 `CARGO_TARGET_DIR` 从仓库根解析并转换为绝对路径。

三个桌面端启动入口都会在构建前恢复 Cargo 编译器信息中残留的 sccache 失败记录。Cargo 可能把失败的 `sccache rustc -vV` 写入 `<target>/.rustc_info.json`，之后即使 sccache 已恢复，也会直接重放旧错误。CLI 与 Desktop 默认使用不同的 target，因此可能出现 CLI 持续失败、Desktop 正常构建的现象。

脚本检查两个默认 target，或显式设置的 `CARGO_TARGET_DIR`；只有发现失败探测中包含明确的 `sccache: error:` 诊断，才把这一个元数据文件改名为同目录的 `.sccache-failure-<id>.bak`，保存原始错误，让 Cargo 重新生成元数据。恢复路径和诊断记录在 `.logs/rust-cache-preflight.log`。

该处理不会关闭 sccache、清空编译缓存、停止共享服务或修改全局配置；正常元数据、无关编译错误和自定义 wrapper 保持原样。如果当前仍有权限或服务故障，需要修复实际运行环境，脚本不会通过无缓存编译掩盖问题。从 agent 的受限沙箱调用 Cargo 时，应为构建提供访问所配置缓存目录及本地缓存服务所需的权限。

应用内退出用于协调清理。开发脚本的 Ctrl+C 中断开发工具链；Unix 清理仅作用于本次启动的进程组，超时可能强杀。它不保证等同应用内正常退出，不扫描、终止外部 Agent，也不改写数据库或锁。真实主机程序直接处理 Ctrl+C，参见[主机模式指南](desktop-host.zh-CN.md)。

## 验收范围

Desktop 默认在自身进程内托管完整 Agent；外部连接、独立 CLI/TUI 使用、工具能力与存储格式都仍然可用，退出内置宿主会中断该宿主的其他客户端。

三平台原生生命周期 CI、Windows 离线更新 fixture、macOS ad-hoc 包和 Linux/Windows daily 未签名包已有通过记录。正式签名/公证、真实安装升级/回滚、完整 GUI 工具交互、原生 Linux Bubblewrap 及性能对比仍需验收；代码收尾不等于发布批准。证据与剩余清单见[开发计划](../architecture/embedded-agent-development.zh-CN.md)。
