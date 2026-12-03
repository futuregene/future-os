# Scheduled tasks（定时任务）架构设计

> 定时任务 = 一个可复用的工作单元（prompt + 工作目录 + 模型/思考等级 + 全权限），由**触发器**决定何时运行，也可以随时手动立即运行；每次运行产生一条普通会话，并留下运行台账与 prompt 版本历史。

与 `future goal` 的边界：goal = 长期目标 + 证据 + 门禁 + 多 agent 编排；scheduled tasks = **固定动作 + 触发器**，触发即跑（也可以随时手动立即运行）。两者不共享表、不互相替代。

---

## 0. 定位

- **位置**：crate `orchestration/tasks`（crate 名 `future-tasks`）持有内核、类型与 store，与 `orchestration/goal` 同层；执行器与 tick 循环住在 `future-host`（`host/src/tasks.rs`、`host/src/tasks/service.rs`），两个 desktop 宿主与 `future task` CLI 共用这一份。
- **宿主**：desktop（GUI）与 headless desktop 已接，共用同一份 tick 循环；TUI 未接；mobile 不 host，走 desktop 远程桥。
- **分层**：确定性内核（`next_due` / 截断 / prompt 版本）全是纯函数，与 host 无关；执行器只有一份，host 差异收敛成 `Notifier` 闭包（见 §8）。

> **本版落地范围**：内核 + store + `future task` CLI（见 §9）+ desktop tick 与面板 + headless + mobile 桥与页面 + `future-scheduled-task` 技能。
> **设计保留、尚未实现**：TUI host、`threads.task_id` 徽标（§2）、实例级 `.lock`（当前靠单 host + `has_running_run` 的 overlap 判定，足以避免重复执行）。

---

## 1. 借鉴 goal 控制面的设计（该抄什么 / 不该抄什么）

| Goal 控制面的做法 | Tasks 的对应 |
|---|---|
| 内核确定性、agent 只做判断（floors/signals/bounds） | `next_due`/`truncate`、prompt 版本写入（`prompt_change_revisions`）都是纯函数 |
| "先提交、后尽力刷新"（`sync_compat`） | 通知失败不回滚已提交的运行（`notify` 不参与结果判定） |
| turn envelope：schema 头 + 完成契约 | 任务信封 `future_tasks_run_envelope_v1`（schema 头 + 身份/run/trigger/settings 块 + Instruction + 完成契约）；全文指针命令 `future task output <run-id>` |
| 独立 task class 防 frontier 误认领 | `task_runs.kind`（`main`/`manual`；`chain` 是更早运行的遗留取值）分开 |
| 独立状态根（`<cwd>/.future/goal/`） | 独立状态根 `<home>/.future/tasks/`（独立 SQLite，不进 app.db） |

**不抄**：fencing token、多 agent 竞争、claim-stealing、事件溯源 JSONL（用 SQLite ACID）、monitor cadence（goal 控制面已有）、quota/should-run（简化为 tick 的 claim 判定）。

---

## 2. 数据模型

状态根：`<home>/.future/tasks/`（`<home>` = 每个 host 自己的 FutureOS home；`FUTURE_HOME` 覆盖整根，与 agent 一致）。

> 设计中的 `<home>/.future/tasks/.lock` 实例互斥**未实现**：当前靠单一 host 执行 + `has_running_run` 的 overlap 判定避免重复跑同一条任务。两个 host 指向同一个 home 同时 tick 是已知未覆盖场景。

SQLite：`tasks.db`，WAL + `busy_timeout=5000`。

```sql
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);   -- schema_version

CREATE TABLE tasks (
  id               TEXT PRIMARY KEY,          -- tsk_...
  name             TEXT NOT NULL,
  enabled          INTEGER NOT NULL DEFAULT 1,
  prompt           TEXT NOT NULL,
  prompt_version   INTEGER NOT NULL DEFAULT 1,
  cwd              TEXT NOT NULL,             -- 工作目录；conversation_mode=chat 且未指定时为空串（用会话自带的临时工作区）
  model_id         TEXT,                      -- provider/model；表单要求必选，CLI 可留空=用应用默认
  thinking_level   TEXT,                      -- off|minimal|low|medium|high|xhigh；表单要求必选
  session_policy   TEXT NOT NULL DEFAULT 'new',  -- new | existing
  session_retention TEXT NOT NULL DEFAULT 'keep', -- keep | delete（见 §6.1；只对 new 生效）
  conversation_mode TEXT NOT NULL DEFAULT 'workspace',  -- workspace | chat（新任务的表单默认 chat）
  action           TEXT NOT NULL DEFAULT 'prompt',     -- prompt | command；见 §3.1
  command          TEXT,                      -- command 任务执行的命令行；prompt 任务为 NULL
  command_timeout_secs INTEGER,               -- command 的截止秒数；NULL = 1 小时
  timezone         TEXT,                      -- 触发时间按此 IANA 时区读；NULL=本机时区，读不到则 Asia/Shanghai
  thread_id        TEXT,                      -- session_policy=existing 时的宿主会话绑定（懒建）
  trigger_kind     TEXT NOT NULL,             -- manual | schedule
  trigger_json     TEXT NOT NULL,
  dep_join         TEXT NOT NULL DEFAULT 'all',  -- 遗留列，不再读写
  next_due_at      INTEGER,                   -- 仅 schedule；NULL=不再触发
  last_run_at      INTEGER,
  pending_request_at INTEGER,                 -- 待执行的显式触发（tick 消费）
  pending_origin   TEXT,                      -- ui | cli | schedule
  pending_actor    TEXT,                      -- agent:<sid> / user / cli / task:<id>
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, deleted_at INTEGER
);
CREATE UNIQUE INDEX tasks_active_name ON tasks(name) WHERE deleted_at IS NULL;

-- `task_deps` / `task_dep_state` 是**遗留表**：依赖图已整体移除（见 §12），
-- 没有任何代码再读写它们；保留是为了不让既有库因为一次没人要求的迁移丢行。

CREATE TABLE task_runs (
  id             TEXT PRIMARY KEY,            -- trn_...
  task_id        TEXT NOT NULL REFERENCES tasks(id),
  kind           TEXT NOT NULL,               -- main | manual（chain 为遗留）
  origin         TEXT NOT NULL,               -- schedule | ui | cli（chain 为遗留）
  actor          TEXT,                        -- agent:<sid> / user / cli / task:<id>
  due_at         INTEGER,                     -- 仅 kind=main
  status         TEXT NOT NULL,               -- running|completed|failed|skipped
  thread_id      TEXT, session_id TEXT, run_id TEXT,
  prompt_version INTEGER,
  result_summary TEXT,                        -- 截断到 2000 字符（head…tail）：列表与下游注入都读它
  result_text    TEXT,                        -- 整段回答（16000 上限，head…tail）；不在共享列里，用 run_output 单独取
  session_deleted INTEGER NOT NULL DEFAULT 0,  -- 会话已按 §6.1 删除（id 同时清空）
  feedback       TEXT, feedback_note TEXT,    -- good | bad + 备注
  started_at INTEGER, finished_at INTEGER, error_message TEXT,
  UNIQUE(task_id, due_at)                     -- NULL 互不冲突：手动运行不受约束
);

CREATE TABLE task_prompt_revisions (
  id         TEXT PRIMARY KEY,
  task_id    TEXT NOT NULL REFERENCES tasks(id),
  version    INTEGER NOT NULL,
  prompt     TEXT NOT NULL,
  source     TEXT NOT NULL,                   -- user | rollback | reflection(仅历史行) | superseded
  status     TEXT NOT NULL,                   -- active | superseded
  reason     TEXT, confidence REAL, source_run_id TEXT,
  created_at INTEGER NOT NULL,
  UNIQUE(task_id, version)
);
```

桌面投影：定时任务**不进 `app.db`**。定时任务会话就是普通会话，靠标题「任务名 · 时间」在会话列表里辨认；定时任务 ↔ 会话的映射由 `task_runs.thread_id` 承担（可从任务侧反查，也可从 Runs 面板打开）。

> 待办（本版刻意未做）：在 `app.db` 的 `threads` 上加可选列 `task_id`，让侧栏直接给任务会话打徽标。它需要一条 GUI 版本化迁移（`desktop/CLAUDE.md` 规则 7）与 `ER.md` 同步，而标题已经能满足"会话出现在列表里"这一需求，所以留到有真实需要时再加。

---

## 3. 触发器

```jsonc
{ "kind": "manual" }

{ "kind": "schedule", "mode": "once",     "date": "2026-12-24", "time": "09:00" }
{ "kind": "schedule", "mode": "interval", "every_minutes": 120, "anchor": 1760000000000 }
{ "kind": "schedule", "mode": "interval", "every_seconds": 5 }            // 最小粒度：1 秒
{ "kind": "schedule", "mode": "daily",    "time": "09:00" }
{ "kind": "schedule", "mode": "weekly",   "days": ["mon","wed","fri"], "time": "10:00" }
{ "kind": "schedule", "mode": "monthly",  "day": 31, "time": "09:00" }   // 无 31 日的月份 → 当月最后一天
```

规则（纯函数 `next_due(trigger, after) -> Option<i64>`，带单测）：

- **interval**：锚定网格——到期点 = `anchor + k·every`，取最小未来网格点；不漂移靠网格，不靠补跑。不足一分钟的间隔存 `every_seconds`，其余存 `every_minutes`；**1 秒是最小粒度**，没有正间隔的触发器视为没有计划，而不是替它编一个频率。
- **daily/weekly/monthly**：日历网格，墙钟按**任务自己的时区**读（见下「时区」），错过的日历点补跑一次。
- **短月**：monthly `day > 当月天数` 时顺延到当月最后一天；UI/CLI 常驻可见此规则。
- **once**：跑完 `enabled=0`。

**时区**。`tasks.timezone` 存 IANA 时区名（`Asia/Shanghai`、`Europe/Berlin`、`UTC`），上面所有墙钟时间都按它读——机器自身时区变了、或者任务由另一台设备管理，计划仍保持原意。所有写入方都落具体名字：CLI 的 `--timezone`、桌面表单、手机编辑器都会传；客户端没传时在写入时解析为本机时区，**读不到时区时用 Asia/Shanghai**（读不到不能悄悄当成 UTC，否则中文用户的早间任务会跑到下午）。没有存过时区的旧行（该设置出现之前写的）每次重算计划时按同一规则解析。选中的时区会出现在 `future task show`、运行信封（`run settings: … | timezone=…`）、`due=` 与 CLI 的日期列里；任务详情页与工作目录并列显示。无法识别的名字会直接报错，不会被替换。存下来的是 IANA 名，读到的却不必是：桌面端的选择器按界面语言给出时区名和下次运行时的偏移（`中国时间 · UTC+8`、`中欧时间 · UTC+2`），本机时区与常用区排在最前，搜索同时匹配名称、IANA 名、城市和偏移。这只是显示——保存值仍是 IANA 名，所以换界面语言不会改写计划。

### 3.1 动作：prompt 或 command

一个任务只跑一种动作（`tasks.action`）：

- **`prompt`**（默认）——原有行为：开会话、把 `prompt` 交给 agent、记下回答。模型、思考等级、会话策略、会话类型都只对它有意义。
- **`command`**——在平台 shell 里执行 `command`：Unix 是 `sh -c "<line>"`，Windows 是 `cmd /C "<line>"`，工作目录是 `tasks.cwd`（为空时用 host 自己的目录）。不调模型、不开会话；run 行记录退出码、stdout、stderr，`command_timeout_secs` 给进程设期限（默认 1 小时）。退出码非 0 → `status=failed`；到期限被杀 → `failed` + `finish_reason=timeout`；起不来 → `failed` + `finish_reason=error`。

命令行是整行交给 shell 的，host 不自己拆 argv：定时命令本来就是用户写的 shell 行（`./run.sh --flag`、`cd x && make`、管道），在 host 里重新分词等于给它一套没有文档的引号规则。进程继承 host 环境并额外拿到 `FUTURE_TASK_ID`，stdin 关闭（`/dev/null`）；管道边跑边读，所以输出超过管道缓冲也不会死锁，被杀掉的进程也仍能报告它打印过的内容。截止时间结束的是命令**以及它启动的进程**，不只是 shell：`sh -c` 与 `cmd /C` 都是 fork 而不是替换自身，所以 host 在 Unix 上把 shell 放进自己的进程组、超时后对整组发信号（Windows 用 `taskkill /T /F` 走父链）。只杀 shell 会让真正的命令越过截止时间继续跑，并继续占着两条管道。

command 任务与 prompt 任务一样不会与自己的下一个槽位重叠：到点时上一条命令还没结束，槽位就等它收尾。两端表单对 command 任务隐藏描述 agent 回合的设置（模型、思考、会话策略、会话类型），改问命令行和期限。

## 5. 执行链路（tick → claim → 执行）

```
tick（睡到下一个到期点，最长 30s；`Run now` 写入 pending_request_at 后会把循环立刻唤醒一次）
 └─ 捞出 enabled=1 且 (pending_request_at IS NOT NULL OR (schedule 且 next_due_at<=now))
      └─ claim 四步（朴素，非"事务性"）：
           1. 读 due
           2. INSERT task_runs(status='running', kind/origin/actor/due_at)
           3. 推进 next_due_at / 清 pending_request_at
           4. spawn 执行
      └─ execute：
           action=command? 直接跑命令行（shell、cwd、期限、抓输出）
              → 写 status/退出码/输出/finish_reason；不建会话
           action=prompt（下面这条路）
           1. session_policy 分支：new→新建会话 / existing→打开 tasks.thread_id（懒建）
           2. existing 模式：等会话空闲，保留现有上下文
           3. 合成信封（`future_tasks_run_envelope_v1`：身份/run/trigger/settings 块 → `Instruction:` → 完成契约）
           4. provision + run_prompt（permission="all"，sandbox tier="off"）
           5. 收尾：task_runs ← status/finished_at/result_summary
                    + result_text（整段回答；先落盘，再谈删会话）
           6. session_retention=delete 时删掉这次运行的会话，并记
              session_deleted / 清 thread_id、session_id（删失败则保留，只记日志）
           7. notify（host 决定：GUI 发事件 / headless 只写台账）
```

**崩溃残留**：启动对账把 `status='running'` 且进程已死的 run 标 `failed("interrupted")`。

**重叠**：任务在跑时新触发记 `skipped`（不排队）。

### 5.1 运行信封（`future_tasks_run_envelope_v1`）

每次运行的首条 prompt = 信封 + 任务自己的 prompt + 完成契约，格式与 goal 控制面的 turn envelope 同构（纯文本块，非 XML 标签）：

```
── future_tasks_run_envelope_v1 ──
task: 每周进展周报 | id: tsk_... | prompt-version: 3
run: kind=main | due=2026-10-07T09:00:00+08:00
trigger: {"mode":"weekly","days":["mon","fri"],"time":"10:00"}
run settings: cwd=/Users/... | timezone=Asia/Shanghai | conversation=workspace | session=new (fresh conversation per run) | model=... | thinking=high

- upstream tsk_a "upstream" [run trn_b status=completed finished=...]: …
Full output of one source: future task output <run-id> …

Instruction:
<任务 prompt 原文>

Completion contract:
- 本次运行无人应答（unattended），要自行选择并记录，不要以提问结尾。
- 结尾写一份简短报告（它就是本次 run 的 result_summary）：做了什么、产物与路径、与之前运行的新增、仍不确定的事。
```

要点：**身份与运行上下文的唯一可信来源**（"什么时候跑的""跑在哪个模型/目录"）；chat 任务没有目录时**不打印空 `cwd=`**；`session=existing` 标明复用同一会话，保留现有上下文。

## 6. 会话策略

| `session_policy` | 语义 |
|---|---|
| `new`（默认） | 每次触发新开会话，标题 `任务名 · 2026-10-07 09:00` |
| `existing` | 复用同一条会话（首次懒建 `tasks.thread_id`），每次运行**直接接在同一会话后**——不压缩（见下） |

会话类型（`conversation_mode`）决定归档位置与工作目录：`workspace` 会话归档在工作目录下（必须有 `cwd`，服务端空值直接报错）；`chat` 会话出现在「对话」里、用会话自带的临时工作区，**不需要目录**（表单默认 chat，两个客户端一致；CLI 仍可给 `--cwd`，给了就沿用）。

**为什么不再预压缩**：`existing` 的意义就是承接前几轮的结果，而压缩既花一遍全历史，又把这次运行回来要用的上下文丢掉。需要短上下文时用户自己在会话里压缩（手动 `compact` RPC 仍在，与 run 互斥）。

### 6.1 运行会话保留

`session_retention` 仅适用于 `session_policy=new`：`keep`（默认）保留会话，`delete` 在运行收尾时删除本次会话。先保存 `result_text` 再删除，因此台账正文不会随会话消失。删除成功后设置 `session_deleted` 并清空 thread/session/run 绑定；删除失败时保留绑定并记录错误。`existing` 策略必须使用 `keep`。

## 7. prompt 版本历史

改 prompt（CLI 的 `edit --prompt`、桌面面板、手机）都会记一条版本并保留被替换的那一版，所以 `prompt revert` 能一路退回任务的第一版 prompt。写入只有一个入口：`kernel::prompt_change_revisions`（纯函数，返回要写的那一两行，调用方负责落库并采用最后一行给的新版本号——调用方**不要**自己 `prompt_version += 1`）。

- **回填**：任务写进库时如果历史里没有当前版本那一行，第一次修改会先补记它（老库的 v1 缺口就这样自动补齐，不需要迁移）。
- **版本来源**（`task_prompt_revisions.source`）：`user`（手动编辑）、`rollback`（重新应用某个历史版本）、`reflection`（**仅历史行**：旧版本曾内置的 prompt 优化建议功能的产物，见下）、`superseded`（被替换下来的那一版，来源无从考证所以只说确定的事）。
- **只有一个版本生效**：`store.insert_revision` 在同一次写入里把该任务更早的 `active` 行降为 `superseded`。
- **应用历史版本**：只有 CLI 的 `prompt apply` 走 `tasks::accept_revision`（写一条新的 `rollback` 版本，被替换那版留成 `superseded`）；已经是生效版本时是 no-op，不会白涨一个版本号。桌面与手机曾各自带一个「应用」按钮，现在两端都不再读版本列表（见 §11）——回退 prompt 是 CLI / 技能的操作。

### 7a. 已删除：prompt 优化建议（反省）

这个功能已经**整体移除**：运行结束后自动再跑一次「反省」、让模型提议改写 prompt、面板/手机上的建议卡片与一键采纳、CLI 的 `--reflection` 与 `prompt log` 的建议区，全部删除。移除的原因不需要写在这里，但**留下的东西必须说清楚**，否则下一次读代码的人会把它们当成半成品：

- **老库会被清理**（`store::MIGRATIONS` 的 `Exec` 条目）：删掉 `tasks.reflection` 列、删掉 `kind='reflection'` 的 run 行、删掉 `status='proposed'` 的建议行。第一条是"彻底删除"本身；第二条是必需的——残留一条还在 `running` 的反省行会让 `has_running_run` 永远为真，任务再也跑不起来；第三条是清理一个用户已经看不到也操作不了的状态。
- **旧版本采纳过的版本行保留**：`source='reflection'` 的 `active`/`superseded` 行是 prompt 真实历史的一部分，删掉它等于改写历史，所以 `prompt log` 仍会标出这个来源，Rust 侧也只保留一个只读常量。
- **`kernel::LEGACY_PROPOSED_STATUS`**：版本写入判断"当前版本是否已记录"时会跳过 `proposed` 行——老库里可能还有，而建议从来不是版本。新代码不会再写这个状态。
- **wire/UI 上的移除**：`pendingProposals`、`list_task_revisions` 的 `sourceRunId`、CLI `list/show --json` 的 `reflection` 字段、两端文案里的建议相关 key 都已删除。两个客户端的界面已完全不读版本列表（见 §11），版本历史的唯一读者又回到 `prompt log|apply`；桌面 host 仍保留 `list_task_revisions`/`apply_task_revision` 两条远程命令，因为旧版本的手机会发。

## 8. Host 抽象（实际实现：`Notifier`，不是 Executor trait）

执行器只有一份，住在 `future_host::tasks`（`host/src/tasks.rs`）；同名的 desktop 模块只是通知适配器。host 差异只有「跑完之后怎么通知」，因此抽象是一个闭包而不是 trait：

```rust
pub type Notifier = Arc<dyn Fn(Option<&str /* thread_id */>) + Send + Sync>;

// future-host：执行器与其循环
pub fn start_with_notifier(notify: Notifier)       // 常驻监管，30s tick
pub fn start_headless()                            // 无 GUI：通知降级为空，台账就是信号
async fn run_loop(notify: Notifier)                // 启动对账 + 每 30s tick

// desktop/src-tauri/src/tasks.rs：GUI 适配器
pub fn start<R: tauri::Runtime>(app: AppHandle<R>) // emit_remote_activity + emit_threads_updated
```

理由：`Executor` trait 需要 5 个方法，但它们全部只被这一份实现调用，且都是对 `agent_bridge` 既有函数的薄包装——加一层 trait 只增加间接性。tick 循环本身与 GUI 无关（`start_headless` 与 GUI 走同一个 `run_loop`），所以"headless 也支持"是同一份代码少一个通知出口，而不是第二套实现。

host 现状：
- **GUI desktop**：已接（`desktop/src-tauri/src/lib.rs` setup 里调用本地的 `tasks::start`，它装上 notifier 后再调 `future_host::tasks::start_with_notifier`）。
- **headless desktop**：已接（`cli/src/headless/mod.rs` 里 `future_host::tasks::start_headless`）。
- **mobile**：不 host；经 remote 桥管理（能力 `tasks_v1`）。
- **TUI**：**未接**。crate 与 CLI 已经可用，TUI 面板是后续增量。

## 9. CLI（`future task`）

```
future task list [--all] [--json]
future task show <id|name> [--json] [--prompt]
future task add --name N --prompt P|--prompt-file F [--cwd D]
                [--model M] [--thinking L] [--session new|existing]
                [--conversation workspace|chat]
                (--manual | --at | --every | --daily | --weekly | --monthly)
future task edit <id|name> [any add flag] [--enable|--disable]
future task enable|disable <id|name>
future task remove <id|name> [--yes]
future task run <id|name> [--wait] [--timeout 15m] [--json]
future task runs <id|name> [--limit N] [--json]
future task output <run-id> [--tail N] [--json]
future task feedback <run-id> good|bad [--note "…"]
future task prompt log|apply|revert <id|name> [revision-id]
```

- CLI 只是同一份 `tasks.db` 的客户端：写立即落盘，desktop 下个 tick 生效；**CLI 从不自己执行 run**。
- `run` 默认只排队并如实说明；`--wait` 轮询台账到终态，`--json` 给出 `status` / `runId` / `threadId` / `resultSummary`。
- `output <run-id>` 是信封里“全文指针”的实现：优先读取台账保存的该次运行正文，删除会话后仍可读取；仅没有保存正文的旧运行回退到会话最后一条 assistant 文本。先打印任务/状态/prompt 版本/会话身份，再打印正文；回退读取复用会话时，如果它后来被其它 run 使用，会提示那个 run 的 id，避免归属误认。`--tail N` 只看结尾。
- **prompt 版本**：`prompt log` 按版本号列出全部版本，标出生效中的那版；`prompt apply <revision-id>` 把任一历史版本重新生效（写一条新的 `rollback` 版本，被替换那版留成 `superseded`），已经是生效版本时是 no-op；`prompt revert` 回到上一版。
- `runs` 与 `prompt log` 对**已删除任务**仍可读（按 id 或名字）：`remove` 是软删，台账与版本历史正是审计要的东西；`list` 里则不再出现。
- `enable` 会为 schedule 重算下次时间（暂停跨过时间点的任务否则永不触发）；`remove` 软删（它的运行记录与会话都保留）。
- 帮助里明确与 `future goal todo` 区分。

**实现与文档必须一致**：`cli/src/commands/task.rs` 有一个测试逐行解析 `help::TASK_HELP`，
要求它与分发器列出**同一批**子命令（双向集合相等）。这是为已经真实发生过的一类缺陷设的闸门：
命令面被描述给用户/技能/其它 agent，而分发器没有对应分支，文档里的调用直接报 `Unknown argument`。

## 10. 技能 `future-scheduled-task`

`skills/builtin/future-scheduled-task/SKILL.md`（skills 子模块，独立 PR）。内容以"prompt 怎么写"为主：无人值守下的 8 条约束、触发器选择（含短月顺延必须告知用户）、`run → 判读 → feedback → 改 → 再跑` 的迭代闭环、以及其它 agent 用 `future task run --wait --json` 触发的约定（有外部副作用的先取得用户同意）。

**端到端验证**（真实 agent + 真实模型，不进 CI）：`desktop/src-tauri/src/tasks.rs` 里两个 `#[ignore]` 测试——`a_queued_run_against_a_real_agent_*` 自检跑一段真 run 并断言总结，`serve_pending_runs_until_idle` 是个一次性 host（与 headless 同一套 `tick`，不要登录/远程桥），用来配合 CLI 手测：

```bash
# 一个一次性实例：agent 与 host 共用同一个 HOME（否则 chat 工作区与 agent 的托管根不一致）
HOME=/tmp/try FUTURE_HOME=/tmp/try/.future future agent --grpc-addr 127.0.0.1:5099 &
FUTURE_AGENT_GRPC_ADDR=127.0.0.1:5099 future task add … && future task run NAME
HOME=/tmp/try FUTURE_AGENT_GRPC_ADDR=127.0.0.1:5099 \
  cargo test --lib tasks::tests::serve_pending_runs_until_idle -- --ignored --nocapture
```

- 技能里引用的命令必须限定在 §9 已实现的那批——首版技能描述了一批不存在的子命令（`edit`/`feedback`/`prompt log`），
  已按实际实现修正。
- **技能与 CLI 的版本对齐没有自动化守卫**：skills 是独立仓库且父仓库的 CI 不检出该 submodule，
  所以"技能写了、CLI 没有"只能靠人核对（或本文件的 §9 与技能一起改）。父仓库里那条帮助/分发一致性测试覆盖不了跨仓库这一层。
- 内置反省已整体移除（见 §7a）；技能不得承诺自动生成提示词优化提案。

**已实现的配套命令（与技能同步）**：`edit` / `enable` / `disable` / `remove` / `feedback` / `prompt log|apply|revert`。

## 11. UI

- **desktop（已实现）**：左侧导航「定时任务」（`ActivityRail` 展开/收起两种形态都有；位置在「技能」之后、「手机遥控」之前，与需要长期维护的条目同类）；面板含列表、编辑器（prompt/cwd/模型/思考等级/会话策略/5 种触发 + 短月提示）与运行台账。定时任务页是自己的两栏视图（列表 + 详情），所以**不显示右侧上下文面板**（那描述的是当前会话，不是定时任务）。
- **详情页默认顺序**：打开一个任务先看到**它做过什么**——运行记录（每条一张卡）；任务的**定义**（设置、提示词正文）另作一层。理由：详情页是被点开来看结果的，定义是低频的、且改定义有专门的编辑器（「编辑」按钮 / 新建表单），不该把历史挤出首屏。新建定时任务没有历史可放，所以表单直接展开。
  - **桌面**：定义收在最后一条「设置」折叠行后面，点开才渲染（不是滚过去，折叠时那些节点根本不在 DOM 里）。
  - **mobile**：定义是**单独一页**（详情页的「设置」按钮推上去，即 `TaskForm` 的 `settingsOpen` 一层），进去后不再渲染运行记录；系统返回手势（Android）或头部返回箭头退回详情，保存成功也回到详情（保存失败留在表单上，草稿即重试）。手机不照搬折叠：折叠行虽在运行记录上方，展开的字段却排在运行记录**之后**，而定义本身有两三屏，等于把「改设置」埋在一长段历史下面。
- **mobile（已实现）**：Settings 栈内「定时任务」页（入口文案就是「定时任务」——不加「设置」二字，和桌面端左侧导航同名；它与「模型」「提供商」这类设置项同形，点进去是设置而不是导航），由 `tasks_v1` 能力门控；列表不带 prompt 正文（wire 预算），详情单独取；含运行记录。

四个客户端共用同一套表单规则：新建定时任务默认**对话会话**（因此不要求目录；切到工作区会话才要），模型与思考等级**必须显式选择**（没有“默认”选项，未选时保存被拒并说明缺哪项），模型列表只给用户在「模型」页启用的那批（任务已绑定但被停用的模型仍保留可选，避免编辑其它字段时静默改写）。**触发器同样必须选**：新建任务不预设任何模式（见下「手机表单与桌面端对齐」）。

**即时性**：远程命令 `run_task` 写 `pending_request_at` 后调用 `tasks::wake()` 唤醒 tick 循环（tick 仍是唯一的 claim 者），所以一次显式触发在毫秒级开始，而不是等下一个 30s 节拍；运行开始/结束时 host 既有 `threads-updated` 事件，任务面板据此重读列表与已打开的详情（否则会一直停在“已排队”）。**两端的「立即运行」按钮都已移除**：任务在触发器到点时运行，显式触发只剩 `future task run`。

**定义被别处改了也要刷新**：`threads-updated` 只说明会话变了，而手机在「定时任务」页停用/改定义/删除时，写的是同一个进程里的同一个 store，桌面面板却没有任何信号，只能手动刷新才看到——一次真机反馈就是这么来的。因此远程任务的写入命令（create / update / delete / set_enabled / run / apply_revision）成功后在 host 发 `tasks-updated`，桌面的 `useTasks` 监听它重读列表（只对本地后端生效：远端面板由那台宿主自己推）。

**手机表单的四条硬要求**（2026-10-22，来自真机反馈）：

- **时间是选出来的，不是打出来的**。桌面端是 `<input type="time">`，由系统给出选择器；手机端没有这个元素，原先的文本框既要用键盘、又会被键盘挡住表单底部（Android 边到边下窗口不缩，见 `lib/useKeyboardHeight`）。现在 `TimeField` 用两排芯片：0–23 时全展开，0–59 分横向一条（打开时滚到当前分钟），点选即写回 `HH:MM`，没有键盘参与。设置栈整体也补上了键盘避让，所以名称、提示词这些仍要打字的字段不会再把「保存」压在键盘下面。
- **草稿跟冷启动与返回一起活**。表单有十几个字段，而手机随时会在中途被系统杀掉。草稿按「Desktop + 任务（新建是 `create`）」写在 AsyncStorage（`features/settings/taskDraftStorage.ts`），打开表单时读回、输入后 250 ms 落盘。**只有两种有意的结束会清掉它**：取消（`tasks.form.cancel`）与落地的保存；**逐层返回（系统手势 / 头部箭头）不清**——返回是手机离开一屏的方式，接个电话回来要重新打一遍正是草稿要防的事（2026-10-22 按真机反馈改正，之前返回也清）。删除任务同样清它的草稿。编辑草稿带 `promptVersion`：prompt 在别处被改过就不恢复，直接丢弃。读回来的内容逐字段校验类型，坏数据只让那个字段回默认值。
- **入口按钮叫「编辑」**，与桌面端一致（`tasks.edit`），不再叫「设置」。

**手机表单与桌面端对齐**（2026-10-22，同一批真机反馈）。手机端编辑器一度只是桌面表单的近似物，五个细节各说各的；现在一律按桌面端裁决：

- **新建任务没有「手动」**。桌面端去掉「立即运行」时也去掉了这个新选项（`TriggerKind::Manual` 没有 `next_due`），手机端却仍以它作为新建默认——于是手机上按默认建出来的任务永远不会自己跑，而手机也没有「立即运行」。现在新建任务不预设触发方式，未选时保存被拒并说明（`tasks.form.problem.trigger`）；**已经是 manual 的旧任务**编辑时保留这一项，一次编辑不会把它悄悄改成会跑的任务。
- **每周是七个勾选，不是一行文本**。之前要在文本框里写 `mon, fri`，而没有任何东西说明它接受哪些名字；现在与桌面同样七个开关，写回时按周序排序，两端对同一个集合产生同一个 payload。
- **一次性日期是选出来的**。桌面端把文本框换成原生日期选择器，正是因为占位符 `2026-12-24` 会被读成“已经选好了”。手机端补上同样的事：`DateField` 用年/月/日三排芯片，日排随月份变（不会出现 2 月 31 日），点选即写回 `YYYY-MM-DD`。
- **时区在触发器里，且只在读时钟的模式下出现**。时区是计划的属性（它说明刚选的时间按哪个钟读），不是任务的属性：桌面把它放在触发器内部、只有 `once/daily/weekly/monthly/yearly` 才问，手机之前把它常显在「定时任务信息」区、只有四个写死的选项加一个自由输入框。现在位置、出现条件与文案都与桌面一致，候选是运行时认识的全部 IANA 名字（`features/settings/timezones.ts`；取不到 `Intl.supportedValuesOf` 时用一份常用列表），带搜索框；列表里没有、但任务已经存着的时区会被加进候选，编辑不会静默改写它。空值仍是「桌面端时区」，由桌面解析并落具体名字。
- **列表行的下次运行时间按任务的钟显示**。`nextDueAt` 是一个瞬间：手机之前用手机自己的时区格式化，桌面用 `task.timezone`，同一个任务在两端显示成不同的钟点，而手机的注释还写着“与桌面端一致”。现在 `list_tasks` 的行自带 `timezone`（`host/src/remote_host/business/tasks.rs`），列表按任务的时区渲染——顺带也让手机不必为显示一个时间点去逐个取任务详情。

**版本区不在客户端**：两端的界面都不列版本、也不给回退入口——生效中的是哪一版是 CLI / 技能的事（`prompt log|apply|revert`），一个只列版本却无法核对某次运行到底用了哪版的客户端只会误导人。从任一端改 prompt 仍会在服务端记一条版本，CLI 看到的历史不缺（见 §7）。运行记录仍是每条运行一张独立卡片（头部是状态 · 类型 · `v版本` · 时间 + 「打开会话」，卡片之间有间距）——以前所有运行共用一个框、用细线分隔，一条带大段总结的运行会顶到下一次运行的表头上。手机同样是每条一张卡片。
- **回顾一次运行**：桌面的「打开会话」按 thread 打开；手机按 session 打开（`run.sessionId`，老桌面端不发这个字段，因此那条链接只在有值时出现），由 `SessionsScreen` 关掉设置弹窗后再 `selectSession`——手机没有导航库，聊天是另一个顶层屏幕。
- **版本区与折叠/分层**：桌面端折叠的「设置」行排在运行记录之前，手机端的定义在另一页（见上）。
- **手机上的返回**：定时任务页有自己的一层（列表 → 详情 → 设置表单）。它把这个层级注册给设置栈（`SettingsPageBack`，见 `features/settings/pageBack.ts`）：系统返回手势（Android）与头部返回箭头每次只退一层，所以在表单里返回/左滑回到的是**任务详情**，在详情里回到的是**任务列表**，都不是设置首页（信息也被保留，因为列表与详情都没有卸载）。

## 12. 明确不做

**已移除**：任务之间的依赖（边、join、链式运行、`--depends-on`/`--join-any` 两个 flag，以及两端编辑器里的依赖块）——定时任务只由自己的计划或手动触发。host 的 `list_task_deps`、`set_task_dep`、`remove_task_dep` 三条 IPC 命令仍为旧版本客户端作答（空列表；明确拒绝），等没有已发布客户端再问时再删（`host/src/tasks/service.rs`）。**不在范围内**：cron 表达式；任务之间的编排；OS 常驻服务；goal/skill 类动作（动作只有 prompt 和 command 两种，见 §3.1）；系统通知；每任务工具白名单（全权限是唯一策略）。

---

## 13. 关键不变量（不改）

- desktop 是唯一执行者（headless desktop 是同实现少通知）；CLI/mobile 只排队/读写状态。
- 全权限是 v1 唯一策略（`permission_level="all"` + `sandbox tier="off"`）。
- 五种触发 + 短月顺延月末。
- 手动 run 不消费任何标记：依赖边已不存在。
- prompt 版本写入只有一个入口（`prompt_change_revisions`），任何时刻只有一个版本生效。
