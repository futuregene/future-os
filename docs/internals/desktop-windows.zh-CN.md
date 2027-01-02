# Windows 安装器预检

> （[English](desktop-windows.md)）

## Visual C++ 运行库

仓库的 `.cargo/config.toml` 为 `x86_64-pc-windows-msvc` 启用了 `+crt-static`，
把 CRT 静态链进桌面端与 CLI/agent。NSIS 与便携版构建都用此配置。这样
`future.exe` 在启动、探测沙箱或卸载清理沙箱权限之前，就不需要先装机器级
Visual C++ Redistributable（也免了提权）。打包构建不得用省略 `+crt-static` 的
`RUSTFLAGS` 或 `CARGO_ENCODED_RUSTFLAGS` 覆盖这些 flag。

Windows 发布验证时，用 `dumpbin /DEPENDENTS` 检查 **两个** 二进制
`future.exe` 与 `futureos.exe`：两者都不应导入 `VCRUNTIME140*.dll` 或
`MSVCP140*.dll`。在未装 VC++ Redistributable 的干净 Windows 机器上测试安装、
桌面端/agent 启动、沙箱探测与卸载。只在装了运行库的开发者机器上构建成功是不够的。

这只影响新构建的二进制。已安装的旧版本如果其卸载器调用的是旧的动态链接
`future.exe`，在"先卸载再升级"能继续之前可能仍需先修复 Microsoft 运行库。

## 进程与文件访问检查

Tauri 默认的 NSIS 运行中应用检查只覆盖主程序。捆绑的 `future.exe` 可能比桌面端
活得久，升级期间保持文件锁定。`installer-hooks.nsh` 在 Tauri 替换任何可执行文件
**之前**、以及新卸载器执行沙箱权限清理之前做文件访问检查。

- 检查 `$INSTDIR` 中的当前桌面端（`futureos.exe`）、旧桌面端（`future-desktop.exe`）、
  无头宿主（`futureos-headless.exe`）、CLI/agent（`future.exe`）以及已退役的独立 Agent（`future-agent.exe`）。持锁元数据同时核对 PID、创建时间、完整路径和数据根。
- 说明关窗不等于停止 agent。提供"是"（关闭本安装并继续）、"否"（手动退出后重查）或
  "取消"。取消是默认项，退出且不替换可执行文件。
- 关闭进程需要交互式同意，并给出任务/会话中断警告。可执行文件完整路径匹配不区分
  大小写；先关桌面端进程，再关 agent。绝不只按进程名 kill，也绝不 kill 进程树。
- 探测现有文件时不得截断它们；创建/删除一个唯一目录做写探测。即使没找到匹配进程，
  外部锁、只读文件和权限也可能阻塞安装。
- 关闭失败时提供"重试/取消"并附任务管理器与重启指引。写入/检查失败时提供
  "重试/取消"并附权限、磁盘空间、安全软件与默认目录指引。没有"忽略"通道。
- 通用静默（`/S`）与被动（`/P`）安装从不关闭程序，也不显示阻塞对话框：文件被占用
  退出 **32**，写入/检查失败退出 **5**。`scripts/release/install.ps1` 把这些码转成恢复指引，
  而不是继续初始化。
- 旧应用内更新（`/UPDATE`）会关闭本安装目录中精确路径匹配的可执行文件，以兼容旧版本未停止 sidecar 的情况。新宿主传入 `/FUTUREOS_CLEAN`，仅检查、不关闭进程；其他目录中持锁的外部宿主也阻止自动升级。只有交互安装明确选择“是”，才授权停止同一数据根且身份已核实的外部宿主。
- 在 Agent 锁租约内，先用安装包携带的本次构建维护 CLI 完整清理 Windows 沙箱权限，再备份和替换文件。清理错误或超时直接中止安装；旧 CLI 缺失/不支持维护命令不会妨碍使用新维护代码。
- 预检通过后，在 Tauri 复制新桌面端之前删除当前与退役的 sidecar 名称。替换前，把
  当前与遗留可执行文件保留在 NSIS 临时存储中。复制/解压失败时恢复原样这一组；首次
  安装失败则移除不完整的可执行文件。
- 复制完成后，运行有界的 `futureos.exe --help` 与 `future.exe --version` 探测。它们
  在 GUI/Agent 初始化前就返回，同时真实走了一遍 Windows 加载器。DLL 缺失、文件损坏、
  架构不符、非零退出或超时都会中止安装并恢复之前的可执行文件。

应用内更新先下载验签，再确认中断范围，执行可失败的完整 Desktop/Agent 清理。清理失败不启动安装器。独立观察进程等待原 Desktop 句柄退出后，以 `/P /R /UPDATE /FUTUREOS_CLEAN` 启动 NSIS，检查启动错误与退出码。安装失败只有在全部原可执行文件哈希恢复、无回滚失败标记时才重新启动旧程序；否则保留修复诊断。恢复日志在 `FUTURE_HOME/app/logs/update-recovery.log`。更新检查期限 30 秒、下载请求期限 15 分钟、观察进程就绪期限 10 秒、等待 Desktop 退出期限 60 秒；安装提取过程不因超时被强杀。Windows 便携版仍不执行 NSIS 原地更新。

helper 被嵌入 NSIS 的临时插件目录，不随应用安装。即使从 32 位 NSIS 调用也要用原生
Windows PowerShell，以便检查 64 位进程路径。若 PowerShell 无法运行，fail-closed 并
给出指引。常规的当前用户/非提权安装模式不变。卸载先关闭精确路径的当前与遗留进程，
再在 Tauri 删除卸载记录之前验证每个当前与退役可执行文件都能删除。交互式移除提供
"重试/取消"；静默/被动移除遇到锁时退出 32，而不是文件还在却报告成功。临时可执行
文件备份还封住了访问检查与删除之间的竞态：删除最后失败时恢复卸载前的可执行文件
集合。这避免了 `/REBOOTOK`——其延迟删除路径需要当前用户安装器不具备的权限。沙箱
重置保持尽力而为且有时间上限，缺失、过旧或损坏的 CLI 不会挂起或阻塞移除。
Capability 元数据留在 `$INSTDIR` 之外，供后续安装/修复重试。

## 离线回归

阶段六离线 hooks 和升级观察器已在 2026-10-15 的原生 Windows CI、daily 未签名打包中通过，执行证据见[开发计划第 10.10 与 10.13 节](../architecture/embedded-agent-development.zh-CN.md)。回归使用临时模拟安装器，并验证真实产品包内容，不安装真实 FutureOS；干净 VM 的真实升级和回滚仍需单独验收。

在装有 NSIS 的 Windows 上（也会检测 Tauri NSIS 缓存）：

```powershell
& ./scripts/tests/test-windows-installer-preflight.ps1
& ./scripts/tests/test-install.ps1
```

测试用 NSIS `/WX` 编译真实的 hooks，创建无害的临时可执行文件，只按 PID 驱动测试
安装器的对话框。覆盖：全新安装、中英文指引、取消/否/是、静默/被动失败、运行中混合
安装的自动更新恢复、精确路径关闭（含两个遗留可执行文件名）、外部锁、重试、只读
文件、Agent 运行中卸载、任意清理失败、沙箱前的混合 CLI、挂起的清理、缺失的 CLI、
fail-closed 锁定卸载、复制后加载验证、复制/验证失败后的回滚。它不会启动、停止或
修改开发者机器上的真实安装。Windows 打包工作流在发布制品前运行这些检查。

发布前，还要在上一版本之上冒烟测试**完整打包安装器**，覆盖"重装"与"先卸载再升级"
两种选择。旧版本的卸载器包含的是它自己的原始 hooks，不是新的。任何预检都无法阻止
其他应用在检查之后获得锁；安装完成前避免重新打开 FutureOS。

## 无终端的启动没有可写的 stderr

由资源管理器启动、安装器"立即运行"或开机自启拉起的进程没有控制台窗口，fd 2 要么不存在，
要么指向一个本进程无写权限的句柄。`eprintln!` 在这种情况下不是"丢掉这行"：
`std::io::stdio::print_to` 在写入失败时 panic，直接结束发射它的那个任务。

2026-11-01 在同一个 `futureos.exe` 进程的 `app/logs/crash.log` 里实测到 **699** 条
`panicked ... failed printing to stderr: 拒绝访问 (os error 5)`，全部在 `tokio-rt-worker`
上，且每一条都固定出现在中继报出 `authorization violation` 之后 **11.1 秒**。当天两件后果
都发生了：远程桌面停掉的原因在磁盘上查不到，而 panic 可能杀掉本来要去重建那条链路的任务。

两层措施，缺一不可：

- **`future_agent::console::redirect_windowless_standard_streams`**，由
  `future_host::environment::prepare_process` 最先调用：`GetConsoleWindow()` 为空时，把本进程的
  stdout/stderr 指向 `~/.future/app/logs/desktop.stdio.log`，于是**任何**
  `eprintln!`（std、依赖、没人审过的代码）都会写进文件而不是 panic。从终端启动的进程保持原终端。
  长驻 launch 内该文件同样保持在 4 MiB 以内：后台轮转线程把当前文件复制到
  `desktop.stdio.1.log` 后原地截断（只保留一份轮转文件，被重定向的追加句柄始终指向同一个
  活动文件）；上次 launch 留下的超限文件则在启动时改名让开。
- **容错写入器**，用于运行**中途**失效的流：`console::eprintln!` / `console::println!` 丢弃失败的写入，
  `logfile::eprintln_log!` 同时镜像进 `desktop.log`，remote 栈则统一走
  `future_remote_protocol::diagnostics`（host 把它接到 `environment::report`）。启动之后才断掉的终端
  在启动时无法检测，所以长生命周期任务里的诊断不能再用裸 `eprintln!`。

本仓库新代码的规矩：长生命周期任务里的诊断必须走上面三者之一；如果 `grep -rn 'eprintln!'`
能搜到你那行，就说明它没有。

## 更正（2026-11-02）：有控制台不等于 stderr 可写

上面那段重定向以 `GetConsoleWindow()` 为门禁，这个门禁是错的：它在生产里**从未生效**。同一个桌面进程的证据（`app/logs/desktop.prev.log`，构建 `bbfee50e`）：

```
06:22:07.572Z host starting ... pid=30816 mode=auto          # 计划任务隐藏窗口启动
06:22:08.780Z WARN terminal stream is unusable; ... error=拒绝访问 (os error 5)
06:22:08.936Z Agent host finished ... phase=Failed("Embedded Agent worker panicked")
```

- 那次启动**是有控制台的**（计划任务的 PowerShell 创建的隐藏控制台），但它的 stderr 每次写入都返回 `os error 5`。「有控制台」和「流可写」是两个问题，于是重定向恰好在最需要它的地方被跳过。
- **`desktop.stdio.log` 从未出现过**——这是最直接的证据：重定向一旦执行就会无条件创建该文件。
- 之后发生的事：启动 1.4 秒 panic，看门狗每 10 分钟重启一次，持续 **13 小时**（84 次恢复，06:22:26Z 至 19:28:38Z），**全程没有告诉用户**，界面上看不出 Agent 已经死了。

三项改动回答它，其中第一项是让另外两项有意义的前提：

1. **写日志失败绝不能杀死写它的任务。** `console::write_err` / `write_out` 改为降级：文本转写进 host 日志，只在第一次记一行「输出不可用」，连日志也写失败就丢弃。Agent 自己的诊断不再用 `eprintln!`/`println!`（16 处生产代码改走容错宏），这类 panic 是被移除而不是被绕过。
2. **门禁问的是"这条流有没有自己的去处"，而不是"有没有控制台"。** `redirect_windowless_standard_streams` 只把**没有去处**的流搬到 `app/logs/desktop.stdio.log`；调用方自己捕获的流原样留在原处（`NUL` 设备与已关闭的管道对同一个问题的回答相同，而被捕获的管道是别人的读者，搬走它等于弄坏 `futureos | tee`）。桌面端在进程准备阶段就走这条路径，不论启动时继承了什么控制台。
3. **恢复有终点。** `future_rpc::supervision::RestartBudget` 只允许三次始终未达到 `Attached::Stable` 的启动；第三次就把预算用尽，任何冷却、更晚的唤醒或 `reset()` 都不能再放行。看门狗随即停止，只记一行（`Agent recovery gave up after N/3 attempts: <原因>; automatic retries stopped, restart FutureOS`），状态页显示 `phase=restart_required` 并带上原因，并**每个 episode 只弹一次**对话框，按钮一键重启。headless 不弹窗：只记日志与状态。

验收标准不是「在窗口里能起来」，而是：**由计划任务以隐藏窗口启动**时，进程必须创建 `app/logs/desktop.stdio.log`、`crash.log` 条目数不变，并在 `host starting` 行里写清流类型。单测刻意让子进程**带控制台**运行（`console::tests::a_launch_with_a_console_still_redirects_its_streams_to_a_file`）；先前那条用 `CREATE_NO_WINDOW`，覆盖的正是生产里不会出现的那一支。

### 装上新构建之前的临时约定

在仍跑旧构建的机器上，唯一稳定的启动方式是**从一个保持打开的终端启动**（实测：`WindowsTerminal` → `powershell` → `futureos.exe`，19:21:44 起存活，而它之前四次启动都在一秒内死掉）。**关掉那个终端，stderr 就再次不可写，会重新进入静默重启循环。** 这是应急约定而不是修复：装上包含上述改动的构建后，启动方式就不再是变量。

### 踩坑：先读 `origin/dev-huichen` 再动手，而不是写完再合

这次工作是在一个已经变过的基点上写的。等它写好时，另一个会话已经把重定向门禁换成了上面的
"有没有去处"判断——那个版本更对，因为它把调用方捕获的流留在原处——并且顺手迁移了裸
`eprintln!`。之后 rebase 恰好在最要紧的几个文件上冲突，解冲突比当初读一眼 `origin` 贵得多：
动手前执行一次 `git show origin/dev-huichen:<文件>` 就会看到门禁已经变了，于是这件事只需要写一次，
而不是两次。

由此留下的规矩：动一个仓库最近很忙的文件之前，**先读远端那份**
（`git show origin/<branch>:<path>`），而不是工作树里那份，更不是等代码写完再读。

## 启动、审阅与退出的边界（2026-11-03）

GUI 在启动工作线程前，将缺失或不可写的非管道标准句柄重定向；调用方捕获的管道保留原目的地。`desktop.stdio.log` 无法打开时，缺失的流仍指向 `NUL`，通过结构化日志报告文件错误。桌面保留已连接的终端至进程结束，不再在日志准备后调用 `FreeConsole`。内嵌线程失败会把原始 panic 内容带入状态和日志。

启动不遍历历史 Review。打开上一轮变更时，仅从当前对话最近一条已结束 Run 的已保存 before/after 补算；缺少 after 显示不完整。已保存 diff 无须访问当前工作区或 Git。影子 Git 和锁等待有期限并响应关闭，不再靠关闭预算等待全部历史维护完成。

Agent 就绪后，账号验证超过 5 秒按暂不可用处理；模型服务设置超过 15 秒进入可重试的错误界面。设置加载失败与 Agent 启动失败分别展示。

原生 Windows 仍需验收：资源管理器、隐藏计划任务、不可写日志路径、终端启动和管道捕获、数百条历史对话，以及 Git 执行中关闭。确认 `crash.log` 不新增 stderr 写失败 panic，历史按需加载，正常退出不再因全量审阅维护超时。

## 重定向 stdio 日志的轮转与启动句柄（2027-01-02）

原地轮转依赖写入方的句柄处于追加模式（Windows `FILE_APPEND_DATA`，Unix `O_APPEND`）：轮转线程用自己的读写句柄截断活动文件后，写入方的下一次写才会落到新的文件末尾。PowerShell 的 `Start-Process -RedirectStandardError/-RedirectStandardOutput` 打开的句柄**不是**追加模式，它保留自己的文件指针；截断后下一次写仍落在旧偏移，从字节 0 到该偏移之间全是 NUL 填充，文件瞬间又超过 4 MiB。旧实现在这种启动方式下会每个 tick 把 NUL 填充复制到 `desktop.stdio.1.log` 再截断，真实历史被冲掉并持续占用 CPU。

轮转线程现在会识别这种形态：截断后的下一次超限检查里，如果活动文件开头是 NUL 填充，或长度与截断前偏移相近且没有从偏移 0 正常写起，就判定写入方非追加模式，**停止轮转**（不再复制或覆盖 `.1`）并只记一条结构化告警，指明是启动句柄问题。

启动侧的正确做法二选一：

- **让进程自己打开日志（推荐）**：用没有可用标准句柄的 GUI 宿主启动，例如隐藏的 `wscript.exe` 运行 `.vbs`（`CreateObject("WScript.Shell").Run "futureos.exe", 0, False`），或从资源管理器/无标准句柄的计划任务启动。进程自己的重定向用 `OpenOptions::new().append(true)` 打开，句柄带 `FILE_APPEND_DATA`，轮转安全。
- **启动器必须预开日志时**：用 `CreateFileW` 以 `FILE_APPEND_DATA (0x0004)`（按需加 `SYNCHRONIZE (0x00100000)`、`FILE_READ_ATTRIBUTES`）、共享 `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE (0x7)`、`OPEN_ALWAYS (4)` 打开，句柄设为可继承，再用 `STARTF_USESTDHANDLES` 传给子进程。不要用 `Start-Process -RedirectStandardError/-RedirectStandardOutput`（非追加句柄），也不要用 `cmd` 的 `>`/`>>`（`cmd` 打开的句柄拒绝写共享，轮转线程的第二个句柄每个 tick 都会共享冲突）。

Windows 侧复验步骤：

1. 用当前构建从目标启动方式拉起 `futureos.exe`，记录 pid 与 `%USERPROFILE%\.future\app\logs\desktop.stdio.log`。先清空或备份原有 `desktop.stdio.log` / `desktop.stdio.1.log`，便于对照。
2. 进程运行中向活动日志追加 5 MiB（保持写入方句柄打开并持续写），等待 2–3 秒：确认 `.1` 收到轮转出的旧内容，活动文件回到小于 4 MiB 且开头是正常文本（前 64 字节不是全 `0x00`）；用 `fsutil sparse queryflag` 或十六进制查看确认不是 NUL 填充。
3. 继续让日志自然增长或再追加超过 4 MiB 的内容，观察至少 30 秒：`.1` 的 mtime 只在确实有新内容超过阈值时变化，不应每秒多次变化；`desktop.stdio.log` 不应出现 NUL 文件头；`futureos.exe` 的 CPU 时间不应出现每秒级额外消耗。
4. 用非追加启动方式（`Start-Process` 重定向）重复一次，确认安全保护生效：第一次轮转后 `.1` 保持真实历史不再被覆盖，活动文件不再被再次截断，结构化日志里只出现一条 `stopped rotating redirected stdio log` 告警；随后改用上面的正确启动方式再按第 2、3 步验收。
