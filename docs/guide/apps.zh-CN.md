# 应用

应用是一个本地小应用：一个 HTML/JS 页面，加上可选的 TypeScript 后端，存放在
`~/.future/apps/` 下的一个目录里。桌面把它挂在侧边栏（「定时任务」与「远程」之间）
的入口后面，点开时占用主区域；Agent 用 `future app` 创建与验收。没有构建步骤，
不需要打包，也不用注册。

**应用默认开启**：全新安装即有入口，并装上 `future-app` 技能与五个默认应用
（系统资源、Token 消耗、扫雷、常用小工具、快捷参考）；在 设置 → 应用 里关掉后入口消失、服务停止、技能从
Agent 的技能目录移除。

定下其余一切的那个决定是：**所有应用共用一个服务**，跑在一个回环端口上，一个应用
就是它的一个路径前缀。每个应用单独起一个 Python/Node 进程，会成倍放大启动开销、
端口与失败点，换不到任何东西——应用很小，而且它们本来就是以用户身份运行的代码。

```
http://127.0.0.1:<临时端口>/a/<id>/          静态入口与资源
http://127.0.0.1:<临时端口>/a/<id>/api/...   应用的 server.ts
http://127.0.0.1:<临时端口>/__apps/*         应用监督器控制面
```

## 磁盘上

完整清单见[目录布局](directory-layout.zh-CN.md#futureapps--本地应用)。
`~/.future/apps/` 本身就是所有应用（包括预装默认应用）共用的一个 FutureOS 工作区和
一个 Git 仓库：每个应用仍是它的一个子目录 `<id>/`，根目录放着 `AGENTS.md`、存放公共
页面组件与后端辅助代码的 `shared/`，以及 `.gitignore`。应用页面用 `_shared/<path>`
引用公共资源（映射到 `shared/`），后端可以用 `../shared/<file>` 导入。

每个应用真正要紧的两个文件：

`~/.future/apps/<id>/app.json`

```json
{
  "id": "system-monitor",
  "title": "系统资源",
  "description": "实时 CPU、GPU 与内存占用",
  "icon": "gauge",
  "entry": "index.html",
  "backend": "server.ts",
  "createdAt": "2026-12-14T10:00:00Z",
  "version": 1
}
```

- `id` 必须等于目录名，同时是 URL 段：`^[a-z0-9][a-z0-9-]{1,47}$`（小写短横线，
  2–48 字符）。
- `entry` 与 `backend` 是应用目录内的相对路径；`..` 与绝对路径会被拒绝，文件必须
  存在。
- 纯页面应用省略 `backend`（`nebula` 就是这样一个）。
- `actions` 可选，声明 Agent 或 CLI 可按 id 调用的动作（`future app actions <id>` /
  `future app action <id> <action>`）。每个动作的 `id` 在应用内唯一（1–48 位小写字母、
  数字和短横线），`method` 默认 `GET`，只能是 `GET`、`POST`、`PUT`、`PATCH` 或
  `DELETE`，`path` 必须是以 `/api/` 开头的应用内后端路径（不能含 `..` 段、`//`、`#`
  或空白）。`title`（≤80）与 `description`（≤240）可选。声明动作必须有 `backend`；
  任何非法或重复声明都会让清单校验失败，`future app check` 会报出来。
- `isolate`（可选，默认 `false`）让该应用的 `server.ts` 跑在独立 worker 线程里而
  不是共享的宿主事件循环——见下方「Worker 隔离」。
- `icon` 取自固定名单（`host/src/apps/` 下的 `appIcons.ts`），未知名字回退到
  通用图标。一个拼错的图标不能把列表弄坏。
- 根目录的 `AGENTS.md` 告诉 Agent 每个应用有自己的子目录，修改请求会指明应用 id，
  只能改对应子目录；`shared/` 放跨应用公共组件和工具，通过 `_shared/` 或 `../shared/` 使用。

`~/.future/apps/apps.json` 只存界面状态：置顶的 id 及其顺序、每个应用最近一次的
打开时间。有哪些应用始终以目录扫描为准，所以写一个目录就等于加一个应用。

### Lite 应用（声明式原生渲染）

应用可以在 `app.json` 里声明自己是 **lite** 应用，不必提供页面：FutureOS 用原生
组件直接渲染声明的组件（没有 iframe、不需要 `index.html`，也不跑前端 JS）。该字段
可选，普通 HTML/JS 应用完全不受影响：

```json
{
  "id": "quick-reference",
  "title": "快捷参考",
  "icon": "book",
  "version": 1,
  "lite": {
    "title": "速览",
    "refreshSeconds": 30,
    "components": [
      { "type": "metric", "label": "待办", "unit": "项", "source": { "api": "/api/summary", "path": "issues.open" } },
      { "type": "text", "title": "说明", "text": "读取本应用自己的后端。" },
      { "type": "list", "title": "下一步", "items": ["查看今天的日志"] },
      { "type": "table", "title": "明细", "columns": ["键", "值"], "rows": [["a", 1]] },
      { "type": "bar", "title": "统计", "items": [{ "label": "A", "value": 3 }] },
      { "type": "line", "title": "趋势", "points": [1, 2, 3] }
    ]
  }
}
```

- 支持的组件类型只有只读的 `metric`、`text`、`list`、`table`、`bar`、`line`，
  未知字段或未知类型都会被校验拒绝；`lite.components` 需 1–32 个组件，
  `lite.title` 可选（≤80 字符），`lite.refreshSeconds` 可选（5–3600，不写表示只手动
  刷新）。
- 每个组件必须有 **内联数据** 或 **恰好一个 `source`**，不能同时有或都没有。
  `source.api` 必须以 `/api/` 开头、是应用内只读路由（不能含 `..`、`//`、`#` 或
  空白），并且要求应用声明 `backend`。`source.path` 可选，用点号从 JSON 响应里取
  值（`summary.today.tokens`、`rows.0.value`；每段只允许 `[A-Za-z0-9_-]`，总长 ≤160）。
  桌面用正常的应用会话发 `GET` 读取；lite 页面不能写数据。
- 内联限制：metric 的 `label` 1–60、`unit` ≤16、`hint` ≤160、`value` 为字符串/
  数字/布尔且 ≤80；text 1–2000（允许换行和制表符）；list ≤50 项、每项 ≤200 字符；
  table 1–8 列（列名 ≤40）、≤100 行、每行格数必须等于列数、每格 ≤200；bar ≤50 项、
  标签 ≤60、值为有限数字；line ≤200 个有限数值点。所有单行字段都不允许控制字符。
- lite 应用不请求 `entry`，所以不要求也不检查 `index.html` 是否存在；声明了
  `backend` 时仍按普通应用校验。
- `future app check` 对 lite 应用的规则：静态 lite 应用（无后端）只校验清单，不启动
  服务；带后端的 lite 应用还会检查后端 health、要求每个不同的 `source.api` 都是后
  端声明的 `GET` 路由，并逐个请求，必须是 2xx 且返回 JSON。
- 桌面用 `LiteAppFrame` 原生渲染：跟随浅/深色语义主题 token、移动端优先的 1/2/3 列
  响应式网格、加载/空/错误状态、手动刷新和仅在应用激活时运行的自动刷新。lite 应用
  不走 iframe，也不占用 kept-alive 槽位。传入 `onSendModify` 与历史适配器（本机默认
  用共享应用仓库）时，顶栏还提供「修改」以及历史/撤销按钮：「修改」打开纯文本修改框，
  可粘贴图片附件，发送同样的 `Modify the app …` 消息后关闭；历史按钮复用
  `AppHistoryButton`/`AppHistoryDialog`/`AppUndoButton` 的 dry-run 预览、前向提交
  回滚与撤销上次修改，完成后刷新 lite 数据和列表快照。制作中/草稿状态会隐藏这些入口；
  列表中的 lite 应用卡片带「轻量」标签。
- **手机端**用 `LiteAppView` 以 React Native 原生组件渲染配对桌面上的 lite 应用
  （不用 WebView）：内联组件立即绘制；带 `source` 的组件通过 `renew_app_token` 签发
  应用会话，再经 `app_http` 读取每个 `source.api`，并显示加载/空/数据格式非法/单源
  错误等状态。应用顶栏保留返回、刷新和「修改」（宿主声明 `apps_edit_v1` 且应用不在
  草稿/制作中状态时显示）。「修改」打开同一个可上下拖动的底部修改框，但 lite 应用
  没有可点选的页面元素，所以只提供纯文本修改输入和可选图片附件，没有元素点选和
  「添加」按钮；发送复用相同的 `prepare_app_modify` 流程，消息写明 lite 应用的标题和
  id（只发图片时发送同样的图片修改提示），随后关闭并清空修改框。普通 HTML 应用仍走
  WebView 的 bundle/清单路径和元素点选批注流程。

### 把工作成果保存为应用

桌面端的工作成果详情面板可以把文本或 HTML 工作成果一键变成纯页面本地应用
（「保存为应用」）。按钮只对文本/代码/Markdown/HTML 工作成果（文件型或内联
`content`）显示，图片、PDF 与空内容不显示。

- **宿主接口**：`future_host::apps::save_as_app(title, html)`（别名
  `create_from_html`；字节版 `save_as_app_bytes` 会拒绝非法 UTF-8）创建新应用目录，
  写入 `app.json`（`id`、`title`、`entry: "index.html"`、`version: 1`、
  `draft: false`，没有 `backend`）和 `index.html`，尽量提交到共享应用仓库并返回新
  应用 id。可执行的 `<script>` 块会拆成相邻的 `saved-script-N.js`，内联 `on*=` 事件属性
  也会改成 `data-future-saved-handler` 并生成 `saved-handlers.js` 统一绑定，因此交互
  不会被应用 CSP 的 `script-src 'self'` 拦截。
- **id 与冲突**：id 取自标题的小写短横线 slug（最多 40 字符，纯非 ASCII 标题回退为
  `app`）；目录已存在时自动追加 `-2`、`-3`……后缀，总长不超过 48 字符。目录用原子
  `create_dir` 抢占，绝不覆盖已有应用。标题会去掉首尾空白、截到 80 字符，空标题
  使用 `Saved app`。
- **内容规则**：只接受 UTF-8 文本，去空白后不能为空，不能含 NUL，最大 2 MiB。
  完整 HTML 文档（`<!doctype html>` / `<html>`）原样写入；HTML 片段会包进带转义标题
  的最小响应式文档；纯文本会转义后放进 `<pre>`，不会执行其中的标记。
- **桌面接线**：`apps_save_as_app` Tauri 命令调用宿主函数。`ArtifactDetailPanel`
  用工作成果标题和已加载的文件预览内容（没有时回退到内联 `content`）调用它，成功
  时显示带新 id 的提示或错误信息，触发 `onChanged`，并派发 `future:apps-changed`
  事件让 `useApps` 立即重新扫描列表，不必等轮询。

## 服务

`host/src/apps/runtime/main.ts` 是一个无依赖的 TypeScript 文件。它被编译进二进制，
首次使用时释放到 `~/.future/apps/.runtime/<n>/`，因此打包版与开发版跑的是逐字节
相同的代码，`future app new` 生成的骨架也对着同一个运行时。

**解释器。** Node ≥ 22.6（类型擦除；22.6–23.5 需要 `--experimental-strip-types`，
23.4 以下读 SQLite 还要 `--experimental-sqlite`，监督器会补上）或 Bun。监督器既查
`PATH`，也查绝对位置与版本管理器：`/opt/homebrew/bin`、`/usr/local/bin`、
`~/.bun/bin`、`~/.local/bin`、`~/.volta/bin`、`~/.asdf/shims`、`~/.nvm/versions/node`
里最新的一个、fnm / mise 的默认目录，以及 Android/Termux 常见位置（`$PREFIX/bin`、
`$TERMUX_PREFIX/bin`、`/data/data/com.termux/files/usr/bin`、`/data/local/tmp/usr/bin`、
`/data/local/tmp/futureos`）——Windows 上还查 `Program Files\nodejs` 与 `%APPDATA%\nvm`——
由 GUI 启动的进程拿到的是很短的 `PATH`，而它是长驻的，用户后来装的 Node 不会出现在
它的环境里。`FUTURE_APPS_RUNTIME` 可以指定。找不到解释器是唯一会让所有后端一起
失效的问题：`future app doctor` 会说明，桌面也显示同一句话。

**启动握手。** 服务绑定 `127.0.0.1:0`，打印一行
`{"event":"ready","port":…}`，监督器从子进程 stdout 读到它；之后的所有输出都被写进
日志。端口是临时的是有意的：固定端口会撞上用户机器上别的东西，而访问范围已经由
token 限定。

**生命周期。** 桌面懒启动它（第一次打开应用时），并传 `--watch-parent`，所以 App 的
stdin 管道一关，服务自己退出——崩溃后不会留下孤儿进程。CLI 反过来：`future app
open` 打印一个 URL 就返回，那个 URL 要等人在浏览器里打开，所以它传的是不带
`--watch-parent` 的分离启动——服务活到显式关闭（桌面那边停止/重启，或者结束
`.state/server.json` 里的 pid）。`.state/server.json` 记录 pid、端口与控制 token，第二个
客户端（CLI、另一个窗口）据此复用健康服务，而不是再起一个；服务自己退出时会把这份
记录删掉（只在记录里的 pid 仍是自己时），任何客户端读到一份指向已死服务的记录也会
把它清掉，所以过期文件不会留在磁盘上。`future app serve` 在前台跑同一个运行时，用于
调试。

**热更新。** 静态文件每次请求都从磁盘读，带 `no-cache`。后端每个应用导入一次，文件
修改时间变了就重新导入；应用自己的工具栏也能换一个 session 并重载整个 frame。

## 鉴权与隔离

不用 cookie：App 自己的页面是 `tauri://`，回环 iframe 对它来说是第三方上下文，
基于 cookie 的 session 正是浏览器会丢掉的东西。

1. 打开应用时，向应用监督器要一个**应用 session token**：随机、绑定该应用 id、12 小时
   有效、存在内存里（上限 256 个）。
2. iframe 的 URL 把它放在 fragment 里：
   `/a/<id>/#__token=<session>&__theme=dark`。fragment 不会发给服务端，因此不进请求
   日志、不进 `Referer`。
3. 注入的 `/a/<id>/__future_app.js` 读取 fragment，把 token 移进
   `sessionStorage`（重载后仍在），从地址栏抹掉 fragment，并包装
   `fetch`/`XMLHttpRequest`，使发往 `/a/<id>/api/…` 的请求带上
   `Authorization: Bearer <session>`。应用代码自己不用处理登录。
4. 静态文件在回环上无需 token 即可读——但 `api/`、`data/`、`app.json`、
   `server.ts` 与点文件不可直接取，路径穿越与符号链接逃逸会被拒绝。
5. API 要求 token 绑定的应用等于路径中的应用，因此 A 的 token 调不到 B。`Host` 必须
   是 `127.0.0.1:<port>`，对端必须是回环，这是防 DNS rebinding 的那一层。

lite 应用完全跳过页面：桌面仍通过 `apps_open` 签发同一个按应用绑定的会话，然后从
原生 frame 直接带 `Authorization: Bearer <session>` 请求每个 `source.api` 的 `GET`
路由。API 响应因此带 CORS 头（`Access-Control-Allow-Origin: *`，`OPTIONS` 预检返回
204），让原生回环 fetch 合法；token 绑定与路径范围保持不变。

页面带着一份让模型保持简单、离线可用的 CSP：`script-src 'self'`、
`connect-src 'self'`、`frame-ancestors` 只允许本 App 的来源。没有 CDN、没有内联
脚本、没有 eval。需要联网的数据由后端取，不由页面取。

`iframe sandbox="allow-scripts allow-same-origin allow-forms allow-modals
allow-downloads allow-popups"`（没有 `allow-top-navigation`）：应用无法导航整个 App，
也够不到 Tauri 的 IPC。这里要把诚实的部分说清楚：**后端**就是以用户身份运行的普通
代码。安装一个应用等于运行一段脚本，这也是技能拒绝把不可信代码原样塞进应用的原因。

## 后端契约

```ts
export const routes = {
  "GET /quotes": (req) => ({ items: [] }),
  "POST /watch": (req) => ({ ok: true }),
};

export function health() {
  return { ok: true }; // 可选
}
```

`req` 带 `method`、`path`（不含 `/api`）、`query`、`headers`、`body`、`json()`、
`text()`、`appId`、`dataDir` 和 `openDb(name?)`。`openDb` 打开 `data/<name>.db`
（默认 `app.db`），启用 WAL 与 `busy_timeout = 5000`，用解释器自带的
`node:sqlite` 或 `bun:sqlite`，返回 `{ all, get, run, close }`。处理函数返回对象/数组
（JSON）、字符串（text/plain）、`Buffer`，或 `Response`。抛异常只让那一次请求
500——服务与其他应用照常。请求跑在同一个 Node 事件循环上，所以请求里的同步工作
（大的解析、同步 SQLite 扫描）也会拖住其他所有应用的请求；把它压在约 50 ms 内，
更重的移到预热、子进程或 worker 里。

后端可以导出 `dispose()` 释放模块级资源（定时器、监听器）。运行时在 `server.ts`
被改写并重新导入时、应用被卸载（删除）时、以及空闲后端被回收时调用它。

限制：请求体 32 MiB、只用标准库、一个进程。

**卸载。** 控制面 `POST /__apps/unload {app}` 会丢掉一个应用的已导入模块、路由
缓存、清单缓存、远程包/资源缓存与会话，而不停掉整个服务——删除应用就用它，所以其他已打开应用的页面
继续可用。应用 API 返回 401 时，注入的运行时会向应用发 `future-app:unauthorized`，
应用重新换取 session 再把新 token 通过 `future-app:token` 交给同一个页面。

**空闲回收。** 已加载的后端在超过 `FUTURE_APP_IDLE_UNLOAD_MS`（默认 15 分钟，`0`
表示关闭）没有 API、页面或远程 bundle/资源清单/资源请求后会被自动回收（隔离应用的 worker
也一样）：调用 `dispose()`、关闭通过 `openDb` 打开的数据库、清掉模块/清单/路由/HTML/远程包/
远程资源缓存，但会话保持有效——下一次请求会透明地重新导入 `server.ts`。有在途请求或模块/路由/远程包/远程资源请求的应用不会
被回收。`GET /__apps/health` 在原有字段之外新增
`idle: { thresholdMs, unloaded, dbsClosed, loadedApps }`，并给出
`caches.budgets`（路由、HTML 与远程资源缓存的条目/字节预算：`routeEntries`、
`routeAppBytes`、`routeTotalBytes`、`htmlEntries`、`htmlBytes`、
`remoteResourceEntries`、`remoteResourceBytes`）；回收定时器已 unref 并在
关闭时清理，不会阻止进程退出。

**页面状态不跨重启保存。** 应用页面的来源是 `http://127.0.0.1:<端口>`，端口每次启动都
会变，所以 `localStorage` 每次服务启动都是空的（服务运行期间所有应用还共享这一个
来源）。需要保留的用户数据（成绩、设置、进度）放在应用的 `data/` 目录里、由后端读写；
`localStorage` 只做当前这次运行的短期缓存，并用应用 id 给键加前缀。桌面隐藏的
iframe 达到休眠时间（普通应用 60 秒、带后端应用 20 秒、内存压力下 10 秒）后会先收到
`future-app:flush-state` 请求；接入 `_shared/app-lifecycle.js` 且确认状态已写入的应用才
会卸载并释放 DOM/JS 内存，重新打开时从同一服务进程内的短期状态恢复。未接入、使用旧版
共享 SDK、保存失败或 1 秒内未确认的页面会保持挂载，避免丢掉未保存的输入；常驻数量超过
上限时也只在确认后淘汰，等待期间可能暂时多于三个。新版 SDK 会保护用户改过的共享文件，
只升级此前原样发布的副本。隔离
worker 在请求发出后崩溃时，GET/HEAD/OPTIONS 会安全回退到共享进程重试；其他方法可能
已经产生写入，运行时返回 503 让调用方先核对结果，避免重复记账等副作用。

**慢读在路由上缓存。** 路由项可以是对象而不是函数：`{ handler, cacheMs, staleMs,
cacheKey }`。`cacheMs` 内直接返回渲染好的字节、不运行 handler；接下来的 `staleMs`
内先返回旧数据、后台刷新一次（并发请求共享同一次刷新）。`cacheKey` 默认是方法 +
路径 + 查询串；后端重载会清掉该应用的缓存；响应带 `X-App-Cache:
hit|stale|miss|refresh`，请求头 `x-app-refresh: 1` 强制刷新。`token-usage` 这类
慢查询应用就用它缓存 SQLite 读取结果。缓存的渲染结果同时受字节预算约束：单应用
4 MiB、全部应用 32 MiB（保留单应用 64 条目上限作为兜底），按最久未使用淘汰；
超过 4 MiB 的响应照常返回但不长期驻留。HTML 页面另有 8 MiB 的 LRU 缓存（32 条目
上限），淘汰不影响 ETag 与 Content-Length。

**打开速度是产品指标。** 应用一打开（换 session 或请求入口页）运行时就会预加载它的
`server.ts`，与第一次请求共享同一次导入，导入期做的预热与浏览器加载页面重叠。每次
API 请求都按耗时与缓存状态记一行日志（`[app:<id>] GET /overview 346ms (miss)`，
之后 `0ms (hit)`），在 `future app logs` 里能看到；`future app check` 会打印入口
与首次后端的耗时（毫秒），`future app bench <id>` 则在不打扰运行中服务的前提下，为
列表、打开和每个 GET 路由记录可重复的冷/热基线。五个默认应用就是范例：`system-monitor` 从 `ioreg` 读 GPU
动态数据（约 20 ms），慢的 `system_profiler` 放后台刷新；`token-usage` 在导入时做一次
30 天 SQLite 扫描（单飞，第一次 `/overview` 共用）并从它派生各时间范围，路由层和
`localStorage` 各缓存一层。后续刷新先核对已覆盖历史的内容摘要，只有纯追加的新记录
才复用旧行并只扫描新段；旧记录被修改、删除、补写晚结算记录或窗口移动时自动回退一次
完整重建，避免为提速留下过期统计。

## 设置里的开关

应用默认开启（`app_settings.apps_enabled = true`）。全新安装会执行这套初始化；关掉后
再打开 设置 → 应用 里的开关会：

1. 安装 `future-app` 技能到 `~/.future/skills/future-app/SKILL.md`（内容相同就不
   重写；升级改了技能正文会替换旧的），并刷新 Agent 的技能缓存，所以技能页与模型
   立刻看得到；
2. 写入五个默认应用（`system-monitor`、`token-usage`、`minesweeper`、`daily-toolkit`、`quick-reference`），只写目录不存在的那些——
   用户或 Agent 改过的默认应用不会被覆盖；它们随二进制内嵌，离线也能装。已有默认
   应用在 `data/.future-default-state.json` 记录源码指纹：内置版本更新时，未改过的
   源码原地刷新（保留 `data/` 和额外文件），源码被修改或回滚过的应用保留用户版本并
   记下已看过的内置版本，避免反复覆盖；
3. 探测 TypeScript 运行时。找到了就完成；没找到时设置页显示缺失，并新建一个对话，
   由 Agent 安装 Node ≥ 22.6 或 Bun、再跑 `future app doctor` 与
   `future app list` 验收（对话里写明「安装系统软件前先告诉用户」）。

无窗口的宿主机（`future host`，例如手机或电视盒子）启动时也会执行同一套初始化；
如果开关开着但仍没有可用运行时，它会自动新建一个对话请 Agent 安装运行时，并在
`~/.future/apps/.state/runtime-setup.json` 记下标记，避免每次重启都重复开会话；检测到
运行时后标记自动清除。

### 内嵌默认应用

五个默认应用展示了其他应用应接入的能力：

- `quick-reference` 是只带 `app.json` 的静态 lite 应用：演示全部只读组件类型
  （`text`、`metric`、`list`、`table`、`bar`、`line`），不需要 `index.html`、脚本或后端。

- `token-usage` 设置 `"isolate": true`，重型的 30 天 SQLite 扫描跑在独立 worker
  线程里，不会拖住其他应用；`/overview` 继续使用共享路由缓存
  （`cacheMs`/`staleMs`），`/__health` 返回数据库路径。
- `daily-toolkit` 与 `minesweeper` 以 ES module 加载 `app.js`，接入共享
  `_shared/app-lifecycle.js`（`createLifecycle`：隐藏/重载时保存与恢复状态、离屏
  暂停）和 `_shared/render-budget.js`：`minesweeper` 用渲染预算限制庆祝彩屑画布的
  DPR/帧率并走感知可见性的渲染循环，`daily-toolkit` 根据探测到的档位在触屏设备上
  放大计算器按键与按钮的触控目标。两者都保留 `<meta name="viewport">`、窄屏媒体
  查询和 `prefers-reduced-motion` 适配。
- 每个默认应用都在 `app.json` 声明安全动作——`system-monitor`（`refresh` POST
  `/api/refresh`、`summary` GET `/api/summary`）、`token-usage`（`refresh` POST
  `/api/refresh`、`summary` GET `/api/summary`）、`daily-toolkit`（`stats`、
  `notes`）与 `minesweeper`（`scores`）。`refresh` 只重新采样或读取、不修改应用
  数据；`token-usage` 的 `refresh` 绕过两层缓存并返回指定 `range`（默认
  `today`）。
- `system-monitor` 还在现有的只读 `GET /api/summary` 路由上声明了卡片
  `widget`（`cpu`、`memory`、`gpu`、`disk` 与 `at` 时间），列表卡片不打开应用
  也能显示实时占用。
- 内嵌版本号已提升（`system-monitor` 6、`token-usage` 7、`minesweeper` 3、
  `daily-toolkit` 2、`quick-reference` 1），已有安装会在原位刷新内嵌文件，同时保留 `data/` 与用户新增
  文件。

开关只跟随设置：入口显示与否看开关，不看在盘的应用数量——开启后即使一个应用都没有，
入口也在，列表页有自己的空态与引导。关掉开关会停止应用服务并卸载技能（目录空了就
一起删掉），应用目录本身保留，重新打开开关就回来。启动 App 时也会按开关对一遍磁盘
（两个方向都幂等，已经对了就不写任何东西）：关闭状态下技能不在 Agent 的技能目录里，
所以 Agent 不会推荐一个用户打不开的应用。

## CLI

```text
future app list [--json]                全部应用、状态、服务是否在跑
future app status [<id>...] [--json]    实时状态：健康、缓存、空闲/worker、数据大小
future app new <id> --title "…"         生成骨架（app.json + 页面 + server.ts 存根）
future app check [<id>…] [--json]       清单 → 入口 HTTP → 后端导入 → health → 声明的 widget/actions 路由（lite 跳过入口），并显示毫秒耗时
future app open <id> [--theme dark]     启动/复用服务，打印带 token 的 URL
future app api <id> [<path>] [--method M] [--data JSON] [--raw]
                                           读取应用后端的数据（空路径 = 路由列表）
future app actions <id> [--json]        列出 app.json 中声明的动作
future app action <id> <action> [--json-body JSON] [--raw]
                                           通过应用本地路由调用一个已声明的动作
future app pin|unpin <id>               置顶/取消置顶
future app rm <id> --yes                删除：应用目录、data/ 与相关定时任务；保留共享工作区
future app serve [--port N]             前台运行运行时
future app doctor [--json]              解释器、运行时文件、服务、日志路径
future app logs [--lines N] [--follow]  服务日志
future app history <id> [--lines N] [--json]
                                          某个应用子目录的提交历史（默认 20 条）
future app rollback <id> <commit> [--yes]
                                          把应用恢复到较早提交并记成一次新的前向提交
future app bench <id> [--iterations N] [--json] [--timeout MS] [--baseline FILE]
                                          应用列表、打开与 API 的冷/热耗时基线
future app skill [--print]              安装 future-app 技能
```

`check` 是验收步骤：技能跑的就是它，CI 也可以拿它跑一个示例应用。它在第一个失败的
步骤上以非零退出，并说明是哪一步。对 lite 应用会跳过入口 HTTP 检查；静态 lite 应用
只凭清单校验即通过，不启动运行时；带后端的 lite 应用必须把每个 `source.api` 暴露为
返回 JSON 的 `GET` 路由。

后端健康检查之后，`check` 还会核对清单声明的路由：人类输出逐条显示 `declared`，
`--json` 输出 `declaredRoutes`（`[{kind, id, method, path, ok, error?}]`，每个
widget 或 action 一条）。`widget.path` 必须在后端路由表中以 `GET` 路由声明，并以只读
`GET` 实际请求一次，要求 2xx JSON；每个 action 的 `method` 与 `path` 必须与方法一起
出现在路由表中，只做声明匹配而不调用，避免副作用。没有后端的静态 lite 应用不能声明
widget 或 actions（清单校验会报 `requires a backend`）。

`status [<id>...]` 只读取正在运行的服务，不会启动它。不带 id 时列出全部应用；每个
应用给出清单/健康状态、后端是否已加载、是否开启隔离以及 worker 是否在运行，以及
`data/` 目录的文件数与字节数。快照还包含服务 pid/端口/启动时间、各缓存条目与字节
相对预算的用量（路由：64 条目 / 单应用 4 MiB / 总计 32 MiB；HTML：32 条目 / 8 MiB；
远程资源：16 条目 / 16 MiB）、空闲回收计数与 worker 隔离计数。服务未运行时以非零
退出并提示 `app service is not running`；未知应用报 `app <id> does not exist`，
非法参数会被拒绝。`--json` 输出稳定的 camelCase 对象
`{server, caches, idle, isolation, apps}`，其中 `caches` 含 `route`、`html`、
`remoteResource` 三组（`entries`、`bytes`、`budgetEntries`、`budgetBytes`；`route`
另有 `budgetAppBytes`、`budgetTotalBytes`），每个应用含 `{id, title, status,
draft, hasBackend, ok, error, isolated, loaded, workerRunning, data: {path,
bytes, files}}`。

## 应用动作

应用可以在 `app.json` 里声明具名动作，让 Agent 或其他对话不必知道路由就能调用某个
后端操作。一个动作就是该应用后端上的一个请求方法与 `/api/...` 路径，通过同一个回环
服务和为该应用新签发的会话调用，不改变应用的鉴权边界和路径范围。内嵌默认应用已声明
只读或刷新类安全动作（`refresh`、`summary`、`stats`、`notes`、`scores`），新应用可
照此只暴露非破坏性、不依赖后台长任务的动作。

```text
future app actions system-monitor --json
future app action system-monitor refresh
future app action system-monitor refresh --json-body '{"force":true}'
```

调用超时为 15 秒（面向单条路由，不是后台任务）；非 2xx 响应、超时或网络错误都会以
非零退出，并报告动作名与状态，有响应体时一并输出。JSON 响应会格式化打印，`--raw`
原样输出响应体。

桌面命令面板除打开应用外，也会把健康且非草稿的本地及已配对桌面应用声明的动作列为
条目（远程动作经 `app_action` 命令在对方宿主执行）；选择后在结果弹窗里显示动作名、
`app · HTTP 状态` 和格式化后的响应，支持复制。动作仍应尽量是非破坏性的，非 GET 动作
会直接在应用后端执行，不额外弹确认。

`bench <id>` 测量桌面实际要付的真实耗时：应用列表快照（`list`）、打开应用——换
session 加读取入口页（`open`）——以及后端的 `__health` 和它声明的每个 `GET` 路由
（`api`）。冷值会先卸载应用，让模块导入、HTML/路由缓存和 session 都清掉；热值把同一
请求重复 `--iterations N` 次（默认 5，最大 100），报告最小/中位/`p50`/`p95`/`p99`/最大
和每个样本（分位数用线性插值）。请求
发往独立、临时端口的应用宿主进程，所以正在运行的桌面服务、它的端口和已打开应用的
session 不受影响；每个请求有 `--timeout MS` 预算（默认 10000）。非 GET 路由列在
`skippedRoutes` 里而不调用，测量不会改应用数据。`--json` 输出稳定报告
`{id, iterations, timeoutMs, isolated, runtime, list, open, api, ok}`，耗时字段是
`coldMs`、`hotMedianMs`、`hotP50Ms`、`hotP95Ms`、`hotP99Ms`、`hotMinMs`、`hotMaxMs` 与
`samplesMs`；失败或超时的路由带 `ok: false`、`status` 和 `error`。未知应用、非法参数、
缺少运行时或 health 失败会非零退出；路由失败仍打印报告并以 1 退出。

把一次 `--json` 报告保存后，用 `--baseline FILE` 对比当前结果：文本输出列出 `list`、
`open`、`api health` 和各路由的冷/热中位数绝对差与百分比（正值表示变慢），并标明新增
或删除的路由；`--json` 报告会多出一个 `baseline` 对象，包含同样的逐项 `deltaMs`、
`deltaPercent`、基线/当前值及路由存在标记。

## 应用卡片摘要

应用可以在 `app.json` 声明 `widget`，在应用列表的卡片上展示一块只读摘要——不创建
iframe、不开页面会话、也不进入常驻帧。宿主用应用正常的后端会话请求声明的路由，只
提取列出的字段并缓存结果：

```json
{
  "id": "system-monitor",
  "title": "系统资源",
  "backend": "server.ts",
  "widget": {
    "path": "/api/summary",
    "ttlSeconds": 60,
    "text": "note",
    "updatedAt": "at",
    "fields": [
      { "label": "CPU", "key": "cpu", "suffix": "%" },
      { "label": "内存", "key": "memory", "suffix": "%" }
    ]
  }
}
```

- `path` 必须是应用自己的只读 `GET /api/...` 路由（路径规则同应用动作：不能有 `..`、
  `//`、`#` 或空白），且应用必须有后端。宿主用新签发的单应用会话调用它，鉴权与
  loopback 边界不变。
- `ttlSeconds` 默认 60，范围 5–3600；宿主按此缓存该应用的摘要，命中缓存时不会
  触发后端。修改 `path` 或 `ttlSeconds` 会让旧缓存立即失效。
- `fields` 最多 6 项指标；每项 `key` 是摘要 JSON 的平铺或点分路径（如 `stats.today`、
  `items.0.value`），`prefix`/`suffix` 可选且各不超过 12 个字符。`text` 与
  `updatedAt` 指定可选的文本行和更新时间字段（ISO 8601 或秒/毫秒时间戳）。缺失、
  null 与对象值会被跳过；只渲染字符串、数字与布尔值，指标值上限 48 个字符，文本
  上限 160 个字符。
- 宿主接口在 `future_host::apps::widget`：`summary(id)` 读取单个应用，`summaries(ids)`
  返回一批 `{ appId, summary?, error? }`（单个应用失败不影响整批）。桌面通过
  `apps_widget_summaries` 调用，只请求列表快照里 `hasWidget`、状态正常且不是草稿的
  应用。
- 桌面卡片用摘要渲染指标、可选文本与更新时间：首次加载显示小骨架；首次读取失败
  回退为普通卡片加一行简短提示；刷新失败时保留上一次成功的摘要。刷新按 60 秒的
  慢节奏批量进行（外加窗口聚焦/可见与列表刷新按钮），窗口隐藏、列表不在屏幕上或
  已打开应用时暂停；列表里没有声明 widget 的应用时不发请求。
- 远程桌面列表也使用同一套摘要：`list_apps` 返回 `hasWidget`，桌面只对列表中可见且声明 widget 的应用向配对宿主分批发送 `app_widget_summaries` 请求（`{ ids: [...] }`，每批最多 32 个非空字符串 id、最多并发 4 批，属于 `apps_v1` 能力）；某一批失败不影响其他批次已经拿到的摘要。宿主逐项返回 `{ appId, summary?, error? }`，复用同一份 TTL 缓存（命中缓存不启动后端），单个应用失败只落在自己的条目里。桌面按桌面分别缓存上一次成功摘要，仍用同一张卡片渲染；旧宿主不支持该命令或请求失败时回退为简短的不可用提示，不阻塞列表。列表隐藏、已打开应用或切换到别的桌面时，远程 widget 轮询暂停。
- 手机端应用列表也在配对桌面的卡片上原生渲染同一套摘要块（指标、可选文本与更新时间，不创建 WebView）：手机按桌面把可见、状态正常且非草稿的 `hasWidget` 应用分批（每批最多 32 个 id）调用 `app_widget_summaries`，同一批在途请求去重，并按桌面分别缓存上一次成功摘要。刷新按 60 秒慢节奏并在应用回到前台时立即进行，应用页被已打开的应用遮住或应用进入后台时暂停；刷新失败保留上一次摘要并标记不可用，首次失败只在普通卡片上显示简短的不可用提示。

## 桌面

- 入口是侧边栏里的一行常住项，排在「定时任务」之后、「远程」之前——应用是你会反复
  回来的地方，而它通常正是为这两者之一做的。显示与否只看设置里的开关
  （`appsEnabled`），不看应用数量；侧栏收起时它在图标列的同一个位置。关闭开关后
  若正停在应用页，会切回对话。
- 新建的应用先带着 `app.json` 的 `"draft": true`：卡片上标「制作中」，点开显示「应用正在制作中」而不是脚手架的计数器页面，也不发接口请求；Agent 完成后把 `"draft": false` 写回，列表下一次刷新（5 秒轮询）就自动打开真正的应用，`future app check` 对草稿会直接失败，提醒 Agent 别漏掉这一步。
- 删除：卡片右上角有删除按钮（悬停可见），确认框列出会删掉的东西——应用目录和 `data/`、指向它的定时任务——确认后清理（把该应用从共享服务里卸载而不停掉服务，其他已打开应用的会话照常；删任务、向共享应用仓库提交一次删除、删目录并清掉置顶/顺序记录）。共享应用工作区及其中的对话会保留。
- 版本历史与回滚：应用工具栏的历史按钮打开该应用的提交列表（提交摘要、短 SHA、作者时间），数据来自共享应用仓库。点「回滚到上一版本」或某条旧提交上的回滚按钮会先通过宿主做一次 dry-run（`apply=false`），展示将新增、修改、删除的文件清单与数量，确认前不改动任何文件；确认后才执行前向提交回滚。预览/回滚期间禁用重复操作，回滚失败会保留上一次预览以便直接重试；预览失败、加载失败和回滚失败都在弹窗里提示，成功后用新会话刷新 iframe。工具栏还有「撤销上次修改」按钮，直接打开同一弹窗并预览上一版本。保持活跃的其他应用 iframe 不受影响，只刷新被回滚的那一个。弹窗接受一个历史适配器，后续宿主通过远程通道提供这些操作后，已配对桌面的应用页可以直接复用。
- 历史版本并排实时预览：打开回滚或某条历史版本时，弹窗会并排显示当前页面与目标版本的页面（由宿主生成内联资源的预览文档），确认前即可对比实际界面。
- 修改后的更新确认：通过应用内修改框发送请求后，页面会记录发送时的最新提交作为基线并检查该应用的新提交。Agent 提交新版本后当前页面不会自动刷新，而是在顶部提示新版本可用；用户可以打开历史弹窗与上一版并排对比并选择回滚，或点「加载新版本」重载。回滚成功或接受新版本后清除提示；切到其他应用不会把别的提交当成更新。
- Widget 与首页卡片：Widget 卡片显示声明的指标、可选文本和基于 `widget.series` 的 SVG 趋势线，支持按应用持久化紧凑 / 常规 / 宽三档宽度，并可直接执行应用声明的安全动作（非 GET 动作会先确认）。大列表按视口刷新 Widget、卡片渐进渲染。
- 应用 UI SDK：共享目录新增 `app-ui.js`、`app-chart.js`、`app-table.js`、`app-form.js`、`app-storage.js`、`app-tasks.js`、`app-diagnostics.js`，与生命周期、查询工具一起安装到 `shared/`，新应用无需额外依赖即可获得主题化控件、趋势线与降采样、虚拟表格、表单校验、容量受限存储、限流/后台任务和耗时错误诊断。
- 命令面板：搜索本机和已配对桌面的应用并直接打开；健康、非草稿的本机和远程应用
  声明的动作也出现在结果中（副标题标明来源应用/桌面），执行结果显示在弹窗内。
- 应用诊断：应用列表顶部的诊断按钮打开只读诊断弹窗，本机列表走桌面端的 `apps_status` 命令，选中已配对桌面的列表时走该宿主的远程 `app_status` 命令（两者都通过弹窗的适配器接缝提供与 `future app status` 同源的数据）。弹窗展示应用服务的状态、PID、端口和启动时间；路由、HTML、远程资源缓存的条目数与字节数及其预算；空闲卸载计数；工作进程隔离计数与已加载/运行进程的应用；以及每个应用的状态、健康、后端/隔离/已加载/工作进程标记、错误和 `data/` 的字节数、文件数与路径。支持刷新和关闭。打开弹窗不会启动服务；应用服务未运行、桌面没有应用运行时、应用列表为空这三种情况都有独立清晰的空态，读取失败时提供重试。远程列表上的按钮调用该宿主的 `app_status` 请求全部应用，切换桌面时关闭弹窗；弹窗同时显示运行时内存快照、Worker 总容量预算与淘汰计数，并提供释放已加载应用资源的按钮（不停止其他应用会话，非 GET 动作执行前先确认）。
- 保存产物：对话产物「保存为应用」成功后，产物面板会提供「打开应用」直接进入新应用。
- 手机端：应用列表缓存上次目录用于离线查看并显示离线提示，卡片菜单可直接执行声明的动作（非 GET 动作先确认）。
- 列表：按 id/标题/描述搜索；置顶区在前，其后按最近打开、再按标题。卡片是固定宽度，
  三个应用就是三张卡片；卡片带图标、标题和描述，坏掉的应用会说明原因，
  而不是消失。按住卡片拖动（移动超过一点距离才进入拖拽）可以调整顺序、跨区置顶或
  取消置顶；搜索收窄列表时禁用拖拽。卡片本身没有「修改」按钮。
- 改名 / 改描述：悬停卡片出现铅笔按钮（在置顶、删除旁边），点击后在卡片内就地修改
  名称和描述（Esc 或「取消」退出，名称不能为空）。保存后写回 `app.json` 的
  `title`/`description`（其余字段原样保留，整份清单重新校验），并在共享应用仓库里提交
  一条 `Update app name and description`；列表随刷新更新。
- 列表里有一张「创建应用」卡片（虚线边框，排在卡片区最前），点击后新建对话并预填
  「请创建应用实现功能：」；搜索收窄列表时它让位给匹配的卡片，没有应用时的空态页
  也有同样的入口。
- 打开后应用视图会记住是在列表还是某个具体应用（localStorage）：暂时切到别的栏目再点
  侧栏「应用」，会回到上次打开的应用；点返回列表则记住列表；应用被删掉时回落到列表。
- **快捷键。** 应用页面在屏幕上时接管裸键（设置 → 快捷键 →「应用页面」可改）：`←`/`→`
  在列表里移动选中卡片，或打开应用时切换到上一个/下一个应用；`↩` 打开选中的卡片；
  `f` 切换全屏；`Esc` 逐层后退——退出全屏、收起修改框、返回列表。焦点在应用 iframe
  里时，注入的运行时会把这些键转发给应用；焦点在输入框或按钮上时键留给控件本身。
- **Lite 应用原生渲染。** `app.json` 里有 `lite` 块时，桌面打开 `LiteAppFrame` 而不是
  iframe：组件使用当前语义主题 token 和移动端优先网格（窄屏 1 列、`sm` 起 2 列、
  `lg` 起 3 列），显示加载、空数据、数据形状不对和单个数据源错误等状态，支持手动
  刷新、仅在激活时自动刷新、返回和全屏。传入 `onSendModify` 时顶栏显示「修改」，
  打开纯文本修改框（可粘贴截图附件），发送与普通应用相同的修改消息；传入历史适配器
  （本机默认用共享应用仓库）时还显示版本历史和「撤销上次修改」，回滚前先做 dry-run
  预览，回滚后刷新 lite 数据和列表快照。制作中/草稿状态隐藏这些入口，列表中 lite
  卡片带「轻量」标签。lite 应用不进入 kept-alive iframe 池，既不
  占用也不淘汰三个 iframe 槽位；从列表或命令面板打开时，没有后端 `source` 就不签发
  `apps_open` 会话。草稿状态的 lite 应用同样显示「制作中」。配对桌面上的 lite 应用在
  远程视图里也以相同方式原生渲染（见「远程使用」）；远程 lite 默认隐藏修改和历史，
  除非宿主提供相应适配器。
- 打开后主区域整块换成应用，顶部一条细工具栏（修改、关闭、标题、重载、全屏、在
  浏览器中打开）。应用页面铺满这一整列。列表在背后保留查询与滚动位置。
- **状态保留。** 打开过的应用页面在休眠前不会卸载：返回列表、切到别的应用、或暂时切到别的
  栏目再回来时，原来的 iframe 只是被隐藏，再显示时滚动位置、输入内容、图表状态和正在
  跑的脚本都还在，不会重新加载或重新换 session。最近活跃的 3 个应用构成常驻池
  （打开或切换到它都算激活，已常驻的应用重新激活不会重建 iframe），内存紧张或低内存
  设备上池更小。内存压力同时参考浏览器提示和桌面宿主对系统可用物理内存的探测
  （可用内存 ≤ 总量的 8%，只要还有保温中的页面就每 10 秒采样一次），所以 WebKit
  和机器上其他进程造成的压力也能触发回收。超过上限或达到休眠时间（普通应用 60 秒、带后端应用 20 秒、内存压力下
  10 秒）时，宿主先向隐藏页面发送 `future-app:flush-state`；只有收到明确成功确认的页面
  才会卸载，失败、超时或未确认的页面继续挂载，因此等待确认时常驻数可能暂时超过上限。
  离开应用栏目时，所有已确认保存的页面（包括当前页面）都可被回收。再次打开时重新挂载，
  新版 `createLifecycle` 在同一服务进程内恢复状态；旧版或未接入的页面不冒险卸载，未确认
  前一直保留。旧版共享 SDK 的原样副本会自动升级，用户改过的副本保持不变。
  失活的应用不会响应快捷键，修改框也会自动收起，并且会被告知
  自己不在屏幕上：运行时把 `window.futureApp.active` 置为 `false` 并派发
  `futureapp:visibilitychange`，页面据此暂停轮询、重新显示时再刷新一次。
- **切主题、续会话都不重载。** 切换浅/深色会向活着的页面发 `future-app:theme`
  （运行时改 `data-theme` 并派发 `futureapp:themechange`），不再重新换 session；
  URL 只在打开和点重载按钮时生成。常驻应用超过 12 小时会话过期后，运行时在 401 时
  报告 `future-app:unauthorized`，应用重新换取 session 并通过 `future-app:token`
  把新 token 交给同一个文档，页面原地恢复。
- **页内修改与元素注释。** 顶栏点「修改」后，注入的应用运行时会进入元素选择模式：
  悬停画出元素边框，点击元素会在元素旁边直接弹出一个小输入框（Shadow DOM，不受应用
  自己的 CSS 影响；配色与字体由应用在发注释消息时一并推送解析后的主题 token，跟随
  当前浅/深色与调色板，而不是写死的样式）；写好意见点「添加」，就把它收进页面底部的注释列表，然后可以继续
  点下一个元素。底部输入框也可以直接写整体要求并点「添加」，或者直接粘贴图片（保留为
  随消息发送的附件，最多 4 张）；最后点「发送给 Agent」把所有元素注释、整体要求和
  图片一起发出。
- 全屏占满整个窗口：侧边栏、App 自己的外框和应用自己的标题栏都让开，同时窗口进入
  系统全屏，macOS 的标题栏也一起消失。`Esc` 退出（应用窗口或焦点在应用 iframe 里都
  可以，应用运行时会把该按键转发上来），关闭应用也退出；读者自己按绿键进入的系统
  全屏不会被我们退出。
- 列表每 5 秒轮询一次（外加窗口获得焦点、回到窗口时），因为应用是 Agent 写目录写
  出来的——没有事件可听。轮询只在「应用」栏目可见且窗口未隐藏时运行，快照内容没变时
  不替换状态（不触发重渲染）。宿主对每个应用根目录在每个进程里只做一次共享文件和
  默认应用的准备，之后按 `app.json` 的大小/修改时间以及声明的入口、后端文件是否仍
  存在复用清单摘要；无效清单不缓存，修好后下一次轮询就能显示。首次进入「应用」栏目
  时会在后台预热应用宿主（`apps_warm`），第一次点开卡片不用等解释器启动。
- **首次打开引导。** 第一次进入应用列表会弹出五步引导：添加应用、置顶、修改名称和
  描述、删除、拖动排序；第一次打开某个应用会弹出四步引导：点「修改」→ 点选元素 →
  粘贴截图 → 发送，走到「点选元素」这一步时会自动打开修改框。引导层只拦截自身按钮，
  不挡页面操作，可随时「跳过」；按 `Esc` 退出。每个引导只看一次（记录在
  `localStorage` 的 `future.apps.guide.list` / `future.apps.guide.app`），
  之后可以用列表页和应用顶栏的「?」按钮重新查看。

## 应用工作区与默认模型

整个 `~/.future/apps/` 目录是所有应用（含预装默认应用）共用的一个 FutureOS 工作区
（名为「应用」）和一个 Git 仓库：安装或新建应用时把它的子目录提交进这个仓库，
`.gitignore` 排除 `data/` 和运行时临时文件；根目录有 `AGENTS.md` 与 `shared/` 公共组件。
升级时旧版本为每个应用建的工作区与独立 Git 仓库会折叠进这个根工作区，原有对话一起迁入。

从修改输入框发给 Agent 的消息落在共享的应用工作区里：消息会写明目标应用及子目录
（`请修改应用「…」（子目录 \`<id>/\`）`），避免 Agent 改错应用。每个应用有自己的对话：
第一次修改某个应用会在工作区新建一个对话，并通过 `threads.app_id` 把它绑定到该应用；
之后对同一应用的修改复用这个对话里最近一个活跃对话，不同应用则各用各的对话，互不混用。
如果绑定对话的展示条目超过 400 条，就在同一工作区里新起一个对话，并把这条修改消息发过去
（新对话同样绑定到该应用）。升级前在共享工作区里产生的旧对话没有应用绑定，不会被任何应用
复用；升级后第一次修改某个应用会为它新建一个绑定对话。对话使用 Agent 的默认模型（即
`~/.future/agent/settings.json` 的 `defaultModel`）：在 设置 → 模型 顶部的「默认模型」
下拉里选择，也可用 `future config set defaultModel provider/model` 或 TUI 的模型选择器；
选过之后以本地选择为准（即使平台目录声明了自己的默认模型，也以你选的为准），只有没有
选过、或选中的模型已不可用/被隐藏时，才由 Agent 依次回落到平台声明的默认模型和第一个
可用模型。应用对话
跑完后，应用的修改就是共享仓库里一次可以 `git diff -- <id>/` / `git log -- <id>/`
查看的提交。

`future app history <id>` 列出只涉及某个应用子目录的提交（短 SHA、作者时间、作者和
标题；`--lines N` 限制条数，默认 20；`--json` 输出
`{sha, shortSha, time, author, subject, body}` 数组）。`future app rollback <id> <commit>`
把该应用子目录下的受追踪文件恢复到指定提交，并作为一次新的前向提交记录
（`app(<id>): rollback to <short>`）：不改写历史、不执行 reset、不动其他应用子目录，
也不会把其他应用已暂存或未暂存的改动带进回滚提交。默认只做 dry-run 摘要，加 `--yes`
才应用；应用自身不能有未提交改动，目标提交必须包含该应用目录，被忽略/未追踪的
`data/` 会原样保留；任何校验失败都不会改动工作树。

## 远程使用

已配对桌面的远程客户端也能使用应用（能力 `apps_v1`）。应用运行时只监听回环地址，
所以由远程宿主机来做桥接：

- `list_apps` 返回宿主机的应用目录（`apps::list()`）。
- `open_app` 返回单个应用的自包含 HTML 包：本地 CSS、JS 与资源都内联进去，并装上一小段
  远程桥，接管页面的 `fetch`/`XMLHttpRequest` 并暴露应用接口；桥里也带上元素标注选择器，
  触摸屏上同样可以点选元素写修改意见。这个完整 HTML 路由（`/a/<id>/__future_remote`）
  继续兼容旧客户端。
- 远程增量资源同步在不改动完整包的前提下提供：
  - `GET /a/<id>/__future_remote_manifest?token=…&theme=…&have=<hash,...>` 返回
    `{ appId, title, theme, revision, entry, resources, missing, unchanged }`。每个资源为
    `{ path, hash, size, mime, url }`：`hash` 是资源内容的 SHA-256 十六进制，`path` 是相对
    应用的逻辑路径（共享文件为 `_shared/...`），`url` 为
    `/a/<id>/__future_remote_asset/<hash>`。`have` 列出客户端已缓存的哈希，响应里只有不在
    `have` 中的哈希出现在 `missing`（无效或未知项会被忽略）。响应带
    `ETag: W/"<revision>"`，应用未变化时带 `If-None-Match` 的请求得到 `304` 和空响应体。
  - `GET /a/<id>/__future_remote_asset/<sha256>` 返回单个资源的原始字节，带
    `ETag: "<hash>"` 与 `Cache-Control: public, max-age=31536000, immutable`，
    `If-None-Match` 返回 `304`。只接受 64 位小写十六进制哈希，并通过应用的内容寻址资源表
    查找，因此 `../app.json`、`server.ts`、`data/`、点文件都无法被寻址，未知哈希返回 `404`。
  - 资源清单覆盖与完整包相同的被引用静态文件：入口 HTML、链接的样式与脚本、图片、CSS
    `url()` 资源以及 `_shared/...` 文件；未被引用的文件不会列出。资源缓存条目按内容指纹
    （mtime/size + 清单）失效：单个文件变化、后端重载、应用卸载或空闲回收都会清除它，在途
    清单构建像完整包构建一样受保护。容量上限由
    `FUTURE_APP_REMOTE_RESOURCE_CACHE_ENTRIES`（默认 16）与
    `FUTURE_APP_REMOTE_RESOURCE_CACHE_BYTES`（默认 16 MiB）控制，
    `GET /__apps/remote-resource-cache` 报告
    `{ entries, bytes, maxEntries, maxBytes, hits, misses, builds, evictions }`。
    单个资源变化只会改变它的 `hash` 与 revision，客户端复用未变化缓存、只下载变化的哈希。
  - `GET /a/<id>/__future_remote_bridge?token=…&theme=…` 返回完整包里注入的远程桥脚本
    （含 token、主题、fetch/XHR 接管和元素标注选择器），带 `Cache-Control: no-store`，
    便于增量客户端自行拼装页面而不必下载完整包。
  - 宿主机辅助函数 `apps::remote_manifest(id, theme, have)`、
    `apps::remote_resource(id, hash)` 与 `apps::remote_bridge(id, token, theme)`
    封装这些路由并校验 id 与哈希。
- 增量客户端命令（对应上面的路由）：
  - `app_manifest`（`{ appId, appTheme, appRequest: { have } }`）返回校验后的资源清单，
    含 `missing` 与 `unchanged`。
  - `app_resource`（`{ appId, appRequest: { hash } }`）返回 `{ appId, hash, size, body }`，
    `body` 为 base64url，单个资源上限 512 KiB。
  - `app_bridge`（`{ appId, appToken, appTheme }`）返回 `{ appId, script }` 页面桥脚本。
- 桌面远程应用也走 `app_manifest` / `app_resource` / `app_bridge`：按「配对桌面 + 应用」在
  IndexedDB 里缓存内容寻址资源（不可用时退到 16 MiB 内存 LRU），把已有哈希作为 `have`
  发送，只下载缺失哈希并校验 SHA-256，拼成与完整包相同的自包含 HTML；成功后清理旧版本
  blob，任一步失败回退到完整 `open_app` 包。
- `renew_app_token` 只重新签发应用 session token，不重建整个 HTML 包；客户端收到 401 时
  可原地换 token（旧宿主机回退到 `open_app`）。
- `app_http` 把页面发来的一次请求代理到宿主机的回环运行时（`{method, path, headers?, body}`，
  body 为 base64url），返回 `{status, headers, body}`，单次回复的 body 上限为 512 KiB。
- 声明了 `apps_edit_v1` 时：`update_app_meta` 重写 `app.json` 里的名称和描述（`{title, description?}`）；
  `prepare_app_modify` 解析共享应用工作区，并返回属于该应用的最近一段可继续修改的对话
  （上下文过长、没有或旧对话未绑定应用时返回空，由客户端新建对话）。
- 声明了 `apps_manage_v1` 时：`set_app_pinned` 置顶/取消置顶，`move_app` 在分组内调整顺序
  （`{pinned, index}`），`delete_app` 删除应用文件与任务，保留共享工作区和对话，并提交删除。
- `app_status` 返回实时诊断快照（`apps::status::status`）：不带 `appRequest`，或
  `appRequest: { ids }`（最多 64 个非空字符串 id；空列表表示全部应用）。返回与
  `future app status --json` 相同的服务、缓存、空闲、隔离与逐应用数据；非法/未知 id 和应用服务未运行
  时返回与本地命令一致的错误，并且不会启动服务。

**桌面端**：应用页默认总是显示本机（即使本机没有应用），切换过的远程桌面只在当前视图停留期间保持选择。
只要有已配对桌面声明了 `apps_v1`，顶部就会出现桌面选择器；远程桌面列表为空时显示与本机相同的空缺状态和
「创建应用」卡片，点击会在该远程桌面打开新对话并填入创建应用的提示。远程列表与本机共用卡片样式和操作：
拖拽排序、置顶/取消置顶、修改名称和描述、删除（按 `apps_edit_v1` / `apps_manage_v1` 能力显示）。
打开远程应用时，以 sandbox iframe 渲染这个包，并把桥请求经 `app_http` 转发。
远程 **lite** 应用在 `listRemoteApps` 映射里保留 `lite` 声明，改用 `LiteAppFrame` 原生渲染而不是
iframe：静态 lite 应用完全不调用宿主的 open/token 命令（不启动宿主运行时）；带 `source` 路由的
lite 应用通过 `renew_app_token` 签发应用会话（旧宿主回退到 `open_app`），再经 `app_http` 读取每个
不同的路由，并显示加载、空数据、数据形状不对和单个数据源错误状态。声明了 `hasWidget` 的远程应用卡片也会显示摘要块，经 `app_widget_summaries` 从该宿主读取，不打开应用包也不创建页面会话。远程列表顶部同样显示诊断按钮，打开同一弹窗并用 `app_status` 读取该宿主的状态，提供相同的服务未运行、空列表与失败重试状态。

**手机端**：会话列表右上角的「更多」（`⋯`）菜单里有「应用」入口；只要至少一个已配对桌面声明了
`apps_v1`（即使其应用列表为空）就显示。进入后会探测每个声明了 `apps_v1` 的已配对桌面，设备下拉菜单
列出所有这些桌面，只在当前有应用的桌面中自动选中当前桌面或第一个；所有桌面都没有应用或之前有应用的
桌面断开时，不默认选中任何桌面，而是显示没有应用的空白页（可继续用下拉菜单选择桌面）。
选中没有应用的桌面时，点击「让 Agent 创建应用」；已有应用时，点击列表顶部的虚线「创建应用」卡片。
两个入口都会在所选桌面的应用共享 Git 工作区（默认 `~/.future/apps`）新建会话，预填创建提示，等你补充需求后再发送。
`list_apps` 会返回共享工作区的 `workspaceId`，并保留每个应用的 `lite` 块：点开 lite 应用时用原生 `LiteAppView` 渲染，
不进 WebView，也不下载清单、资源缓存或 `open_app` 包——内联组件直接显示，带 `source` 的组件经
`renew_app_token` 与 `app_http` GET 读取（返回/刷新/「修改」照常：宿主声明 `apps_edit_v1` 且非草稿时，
「修改」为纯文本加可选图片的修改框，不含页面元素点选）。点开普通 HTML 应用仍在 WebView 里渲染这个包，桥消息经
`app_http` 转发，收到 `future-app:unauthorized` 时自动续 token，并跟随手机主题切换；打开远程
应用时优先走增量清单/资源命令：手机按「桌面 + 应用」在 AsyncStorage 里缓存内容寻址资源
（`futureos.remote.app-resource.v1:<desktop>:<appId>:meta` 与 `:blob:<hash>`），把已有哈希作为
`have` 发送，只下载缺失哈希，使用前校验 SHA-256，再通过 `app_bridge` 注入新续的 token 与主题
拼装成同一份自包含 HTML。增量路径任一步失败都会回退到完整 `open_app` 包（兼容旧宿主机）；
清单失败会清掉该应用缓存，每次成功打开会清理过期 blob，`list_apps` 会删除已不在桌面目录里的
应用缓存。声明了 `hasWidget` 的远程应用卡片还用原生组件渲染摘要块（指标、文本和更新时间），经 `app_widget_summaries` 从该桌面读取，不打开应用包也不创建 WebView；只请求可见、状态正常且非草稿的 widget 应用，每台桌面按 32 个 id 分批，并按桌面缓存上一次成功摘要。左滑 / 系统返回
会先退出当前应用回到该桌面的应用列表，再返回才离开应用页。

声明了 `apps_manage_v1` 后，手机端每个应用卡片带置顶/取消置顶按钮和拖拽把手，可在置顶或未置顶分组内调整顺序（`set_app_pinned` / `move_app`）。
声明了 `apps_edit_v1` 后，手机端也能像桌面本地一样编辑应用：列表里每张应用卡片标题旁有一个小铅笔，
可修改名称和描述（`update_app_meta`）；应用内顶栏有「修改」，HTML 应用打开和桌面一致的页内元素选择器，
可写整体要求或附带图片；lite 应用的同一个修改框只接收纯文本请求和可选图片，没有元素批注和「添加」按钮，
制作中/草稿状态时隐藏入口。修改框可以按住上下拖动，避免遮住后面的应用内容。发送时先调用 `prepare_app_modify` 取得该应用绑定的目标对话，继续同一应用的已有对话或为它新建对话（不同应用各用各的对话），并在消息里写明目标应用子目录，再经正常消息通道把修改要求发给宿主机 Agent，完成后回到手机的对话页。

## 安全一览

| 面 | 信任级别 |
|---|---|
| 应用页面 | 不完全可信：独立来源、sandbox、CSP `'self'`、够不到 Tauri IPC |
| 应用后端 | 可信本地代码：同一用户、同一文件系统、只用标准库 |
| 静态文件 | 回环可读、无 token；密钥不能放在这里 |
| API | 绑定应用的 session token，回环 + `Host` 校验 |
| 控制面 | 进程 token 只在监督器里，状态文件权限 `0600` |

这套模型**没有**做到的是在操作系统层面把应用彼此隔离：它们共享一个进程，所以调用
`process.exit()` 的应用会把服务对所有应用带下去，直到监督器把它拉起来。重启是自动
的；反复崩溃的应用会体现在列表和日志里。

## 从别的会话读取应用数据

应用里的数据在应用页面之外也有用：某个应用暴露了其他系统的问题时，可以在任意对话里
查看它。`future app api` 访问的就是应用页面用的那套 API——自动启动或复用服务、自己
换一个 session，然后把响应体打印出来（JSON 会格式化）：

```bash
future app api future-server            # health：列出后端暴露的路由
future app api future-server /overview  # GET /a/future-server/api/overview
future app api token-usage '/overview?range=7d'
future app api <id> /refresh --method POST --data '{"force":true}'
```

`--raw` 原样输出响应体；非 2xx 状态会以非零退出并输出状态码和响应体。`future app
api` 是只读用途——它把数字交给 Agent，不是让 Agent 去改应用。没有后端（没有
`server.ts`）的应用没有 API，数据文件在 `~/.future/apps/<id>/data/` 下，可直接读取。

## 排障

1. `future app list` —— 清单无效？原因打印在 id 下面。
2. `future app check <id>` —— 是哪一步失败：入口、导入、health、lite 的 `source`，
   还是声明的 widget/action 路由（未声明、方法不匹配、widget 未返回 JSON）。
3. `future app logs --follow` —— 后端的异常与调用栈。
4. `future app doctor` —— 找不到解释器是会让所有后端失效的那个问题。
5. `future app open <id>` —— 拿一个带 token 的 URL 在真浏览器里试，那里有 devtools。

## 测试

- `host/src/apps/runtime/main.ts` 由 `future app check` 对着真实服务端到端跑；
  冒烟路径是 `FUTURE_HOME=/tmp/x future app new demo && future app check demo`。
- Rust：清单校验与扫描（`host/src/apps/manifest.rs`，含 lite schema/限制与
  `AppSummary.lite`）、界面状态排序（`state.rs`）、技能是否随包（`skill.rs`），以及
  `mod.rs` 里 `future app check` 的行为（静态 lite 不启服务直接通过，非法声明失败，
  并校验声明的 widget/action 路由是否按方法/路径在路由表中、widget 是否返回 JSON）。
  CLI 的 `declared` 人类输出与 `declaredRoutes` JSON 由 `cli/tests/app_cli.rs` 覆盖。
- 桌面：`desktop/src/features/apps/*.test.tsx` 覆盖排序/搜索、入口的显隐规则
  （跟随设置开关）、置顶、以及 frame 的 sandbox 属性。Lite 应用新增
  `liteData.test.ts`（source 收集、会话/路径解析、请求与错误隔离）、
  `LiteAppFrame.test.tsx`（全部组件、主题 token、网格、加载/空/非法/错误、刷新、
  自动刷新、草稿、修改框文本与粘贴图片发送、历史打开/回滚/撤销与数据刷新、宿主未
  提供适配器/`onSendModify` 时隐藏入口）和 AppsView 覆盖（lite 不走
  `apps_open`/iframe，也不占 kept-alive 槽位，带「轻量」标签，能发送 lite 修改请求，
  并通过共享应用仓库回滚/撤销 lite 应用）。
  远程 lite 覆盖新增 `remotePeerClient.test.ts` 的 `listRemoteApps` 保留 `lite` 映射、
  `remoteLiteData.test.ts`（会话签发、`app_http` 解码、token 回退、逐路由错误），以及
  `RemoteAppFrame.test.tsx` / `AppsView.test.tsx` 的远程 lite 用例（静态与 source 远程 lite
  都原生渲染、不创建 iframe）。
- 手机端：`mobile/src/remote/__tests__/liteApp.test.ts` 覆盖 `lite` 解析、source 收集、
  路径取值、会话 + `app_http` 读取与错误隔离；`components/__tests__/LiteAppView.test.ts`
  覆盖六种组件、加载/空/非法/错误与刷新；`screens/__tests__/AppsScreen.test.ts` 覆盖
  lite 原生打开（不调 `open_app`、不渲染 WebView）、source 刷新/错误、草稿交接，以及
  lite 纯文本修改框（`prepare_app_modify`、提示内容、发送后关闭清空，草稿或无
  `apps_edit_v1` 时隐藏），同时 HTML 应用仍走 WebView 与元素批注；
  `remote/__tests__/useDesktopManagement.test.ts` 覆盖
  `list_apps` 保留 `lite` 并丢弃非法声明。
- 设置：`host/src/apps/setup.rs` 与 `defaults/mod.rs` 覆盖开启时装技能与默认应用、
  不覆盖已有目录、关闭时卸载技能但保留应用。
- 卡片摘要：`host/src/apps/widget.rs` 覆盖声明字段提取、值截断、时间戳解析、TTL
  缓存复用与逐项批量错误，`manifest.rs` 覆盖 `widget` 校验，远程命令的 id 校验、
  逐项错误与“命中缓存不启动后端”在 `host/src/remote_host/business/apps.rs` 覆盖。桌面
  `useAppWidgets.test.tsx`、`AppWidgetCard.test.tsx` 与 `AppsView.test.tsx` 的
  widget 用例覆盖批量缓存、慢轮询、隐藏窗口暂停、失败回退、不创建 iframe 的渲染，
  以及远程桌面批量摘要（按桌面隔离缓存、打开应用时暂停、不可用回退）。
- 应用诊断：`AppDiagnosticsDialog.test.tsx` 与 `AppsView.test.tsx` 覆盖本机弹窗和远程
  列表的 `app_status` 流程（服务/缓存/空闲/隔离/逐应用内容、空态、服务未运行与读取失败重试）；
  `remotePeerClient.test.ts` 覆盖 `app_status` 命令形状、指定 ids 与防御式解析；
  `host/src/remote_host/business/apps.rs` 覆盖 id 校验/上限、实时快照以及与本地状态命令一致的错误。
- 手机端 Widget：`useDesktopManagement.test.ts` 覆盖 `list_apps` 的 `hasWidget` 与
  `app_widget_summaries` 的空批次/解析/逐项错误，`useAppWidgets.test.ts`、
  `AppWidgetCard.test.ts` 与 `AppsScreen.test.ts` 的 widget 用例覆盖 32 个 id 分块、
  按桌面缓存、同批去重、后台/打开应用暂停与回前台刷新、失败回退、原生卡片渲染，
  以及不创建 WebView、不调用 `open_app` 包。
- 默认应用：`host/src/apps/defaults/mod.rs` 与
  `host/src/apps/defaults_contract.test.mjs` 覆盖内嵌版本、清单动作与后端路由的
  对应、`daily-toolkit` 与 `minesweeper` 对生命周期与渲染预算的接入、静态 lite
  默认应用 `quick-reference`，以及用
  SQLite 夹具在隔离 worker 中实际运行 `token-usage`（健康检查、路由缓存命中/
  未命中、绕过缓存的 `POST /api/refresh`）。`workspace_app_query.test.mjs` 覆盖
  `createLifecycle` 的状态恢复、隐藏与 pagehide 持久化和 `createPoller`。
- 截图：`scripts/screenshots/scenarios.d/apps.json` 对着真实应用服务拍入口、列表
  与五个默认应用。
