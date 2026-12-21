# 归类：把 `origin/dev-huichen` 并入本地 `dev-huichen`（2026-11-02）

一次性分析，写下来是为了让落地时不必重推。分支对齐后即可删除。

## 结论

**合并是安全的，而且结果就是远端分支本身。** 所有冲突都取远端一侧，并把
`skills` 记到远端的 gitlink，得到的树与 `origin/dev-huichen` 完全相同：

| 树 | 值 |
| --- | --- |
| 合并结果（取远端） | `5d09693d67b8226cd3dc93fecf213a39825c5b72` |
| `origin/dev-huichen`（`414f629e8`） | `5d09693d67b8226cd3dc93fecf213a39825c5b72` |
| 本地 `dev-huichen`（`d5108052b`） | `cf2319d8181e21f2e320e5cb1bb385ab0230d42c` |

也就是说**本地这一侧没有任何远端尚未持有的内容**。本地自合并基点以来动过 69
个路径，其中逐字不在远端的行总共只有 **9 行**，而这 9 行全都是远端以演进后写法
持有的同一段代码的旧措辞（证据见下表）。没有任何一个冲突属于「两边都改了同一段、
必须人来判语义」。

- 合并方向：ours = `dev-huichen`（`d5108052b`），theirs = `origin/dev-huichen`。
- 合并基点：`dcfb9fc7c`。
- 远端在 `8ca8b7e91` 上完成分析，并在 `414f629e8`（当前 tip）复核：新增的只有
  `scripts/scan_replacement_chars.py` 及其文档，不在本地动过的 69 个路径里；
  上面的树比对是在这个 tip 上做的。

## 13 个冲突

类别：**β1** ours 是 theirs 的严格子集（取远端，无需判断）；**β2** ours 是子集，
但残留几行是远端演进代码的旧写法；**α** 两边改了同一段语义、需要人判（本次没有）；
**γ** 生成物或纯格式化差异（冲突集合里没有）。

| # | 路径 | 类别 | 理由 | 处置 |
| --- | --- | --- | --- | --- |
| 1 | `desktop/src/features/agent/AgentThread.test.tsx` | β2 | 我方新增 82 行有 98% 逐字在远端；残留 2 行是早先的两条消息夹具 —— 远端同一测试已扩成 `"queued one\n\nqueued two\n\nqueued three"` | 取远端 |
| 2 | `desktop/src/features/remote-peer/RemoteComposer.test.tsx` | β1 | 我方 92 行 100% 在远端；远端另加 123 行 | 取远端 |
| 3 | `desktop/src/features/remote-peer/mergeConversations.test.ts` | β1 | 我方 64 行 100%；远端另加 87 行 | 取远端 |
| 4 | `desktop/src/features/remote-peer/mergeConversations.ts` | β2 | 99%；唯一的残留行 `merged.set(row.sessionId, row)` 在远端被换成 `merged.set(row.sessionId, carriedWorkspace(row, previous, entry))`，旧写法会丢掉 workspace | 取远端 |
| 5 | `host/src/remote/tests.rs` | β1 | 我方 208 行 100%；远端另加 226 行 | 取远端 |
| 6 | `mobile/src/features/chat/__tests__/ChatScreen.test.ts` | β1 | 我方 89 行 100%；远端另加 126 行 | 取远端 |
| 7 | `packages/remote-client/src/catalogDelta.ts` | β2（add/add） | 96%；残留是 `if (!workspace) return row;` 和不带 `previous` 的 `withWorkspace(row, dictionary)` —— 远端带 `previous` 并把 `workspaceName/Pinned/OrderedAt` 续下去（标题闪烁修复） | 取远端 |
| 8 | `packages/remote-client/tests/catalogDelta.test.ts` | β1（add/add） | 我方 115 行 100%；远端另加 139 行 | 取远端 |
| 9 | `packages/remote-server/src/commands.rs` | β2 | 93%；残留是把 `features.any(|f| f == CATALOG_DELTA_FEATURE)` 内联进 `handshake.runtime.catalog_delta(pair_id).store(…)`；远端先绑 `let delta = features.any(...)` 再调 `.catalog_delta(pair_id)`，语义相同、写法展开 | 取远端 |
| 10 | `packages/remote-server/src/supervisor.rs` | β1 | 我方 30 行 100%；远端另加 142 行 | 取远端 |
| 11 | `packages/remote-server/src/supervisor/context.rs` | β1 | 我方 104 行 100%；远端另加 109 行 | 取远端 |
| 12 | `packages/remote-server/src/supervisor/publisher.rs` | β1 | 我方 195 行 100%；远端另加 199 行 | 取远端 |
| 13 | `skills`（子模块 gitlink） | β | 我方 `2bb5c8a9d` 是远端 `7ef1042b8` 的祖先，落后 10 个提交（#111–#120）；子模块工作树本身已经干净地停在 `7ef1042b8` | 取远端（`7ef1042b8`） |

生成物不在冲突集合里：`packages/rpc/proto/future.proto` 与
`packages/rpc/src/generated/proto.rs` 是自动合并的。落地后请跑一次
`make generate-proto` 证明生成文件仍与 proto 一致 —— 这类失配在本地看不出、只在
CI 上失败。

## 19 个"领先"提交

判定：**可丢** = 内容已在远端，取远端不损失任何东西；**需留** = 持有远端没有的
内容（本次为零）。

| # | SHA | 类型 | 标题 | 判定 | 依据 |
| --- | --- | --- | --- | --- | --- |
| 1 | `5261881ba` | commit | fix(remote): a standby device is not handed the directory at handshake time | 可丢 | 最终内容 100% 在远端（`context.rs` 残留 0） |
| 2 | `26603f6bf` | commit | perf(remote): compress the catalogue lanes before sealing | 可丢 | `reply.rs` / `secure.rs` 残留 0 |
| 3 | `e98783049` | commit | feat(remote): the handshake stops carrying the directory | 可丢 | 残留 0 |
| 4 | `3f80e4a18` | commit | feat(remote): row-level catalogue deltas | 可丢 | 新增 718 行，仅 6 行作为旧写法残留（`catalogDelta.ts` 4 行、`commands.rs` 2 行），已被演进写法取代 |
| 5 | `f355a4e57` | merge | merge: feat/catalog-delta | 可丢 | 结构提交（父 3 + 4） |
| 6 | `433179fd4` | commit | feat(remote-protocol): raise the reader's JSON bound to 8 MiB | 可丢 | 残留 0 |
| 7 | `95202f1d3` | merge | merge: feat/client-json-ceiling | 可丢 | 结构提交 |
| 8 | `63f7061a6` | commit | perf(remote): derive the catalogue rank instead of sending it | 可丢 | 残留 0 |
| 9 | `1e9c0d09d` | merge | merge: fix/derive-catalogue-rank | 可丢 | 结构提交 |
| 10 | `c00313ed4` | commit | test(remote): pin the handshake confirmation's size | 可丢 | 残留 0 |
| 11 | `ada2066e5` | merge | merge: test/handshake-confirmation-size | 可丢 | 结构提交 |
| 12 | `c47bb7154` | commit | fix(mobile): declare applySessionDelta as a connection dependency | 可丢 | 1 行，残留 0 |
| 13 | `84f76597a` | commit | perf(remote): compress catalogue pushes, and put the desktop on the delta lane | 可丢 | 补丁等价上游；残留 1 行，已被 `carriedWorkspace` 取代 |
| 14 | `2ab76f2fe` | merge | merge: feat/delta-everywhere | 可丢 | 结构提交 |
| 15 | `37c0cf871` | commit | perf(remote): stop a send asking for a receipt the host cannot have | 可丢 | 补丁等价上游；残留 0 |
| 16 | `8297eb190` | merge | merge: perf/remote-send-prelude | 可丢 | 结构提交 |
| 17 | `e71c2f6e7` | commit | feat(agent,remote-peer,mobile): queue a send while a reply is running | 可丢 | 补丁等价上游；残留 2 行，已被三条消息的夹具取代 |
| 18 | `9647076cb` | merge | merge: feat/send-queue | 可丢 | 结构提交（父 16 + 17） |
| 19 | `d5108052b` | commit | chore(skills): bump the skills submodule to the nine-category registry | 可丢 | gitlink `2bb5c8a9d` 已被远端的 `7ef1042b8` 取代 |

可丢 19 个，需留 0 个。

## 测量方法

不动任何 ref，仓库内即可复现：

```bash
base=$(git merge-base dev-huichen origin/dev-huichen)
git cherry origin/dev-huichen dev-huichen          # 逐提交补丁等价性
git diff --name-only "$base" dev-huichen           # 本地动过 69 个路径
git diff --name-only "$base" origin/dev-huichen    # 远端动过 108 个路径
git merge-tree --write-tree -X theirs dev-huichen origin/dev-huichen
git rev-parse 'origin/dev-huichen^{tree}'          # 比对两棵树
```

「被包含」的定义：本地相对合并基点**新增**的每一行，都逐字出现在远端该文件的版本
里。残留 = 远端没有的那些行，在全部 69 个路径上合计 9 行，即上表 β2 各行列出的。
决定性的检查是树比对：合并结果树与远端树完全相同。

本仓库上 `git merge-tree --write-tree` 会以非零退出，因为 `skills` 这个 gitlink 需要
手工裁决；它的树输出仍然会写出来，子模块那一行需手工解析为 `7ef1042b8`。

## 剩下的只是落地方式

技术上没有待决项。同一份内容有两种落地方式：

- **A. 收缩到远端** —— `git fetch origin`，然后在持有 `dev-huichen` 的工作树里
  `git reset --hard origin/dev-huichen`。与任何正确合并同树，历史干净，`M skills`
  这条漂移随之消失（记录的 gitlink 变成 `7ef1042b8`，正是子模块工作树已有的）。
  `AGENTS.md` 里的守卫（`git status --porcelain -uno` 必须为空）目前会因为那一条
  `M skills` 不通过 —— 但那不是别人在途的编辑，而是工作树比记录新，reset 只是把记录
  补成现状。
- **B. 真做一个合并提交** —— `git merge -X theirs origin/dev-huichen`，再把
  `skills` 记成 `git update-index --cacheinfo 160000,7ef1042b8…,skills`。19 个提交
  的历史得以保留，但分支随即变成「内容与远端相同、却领先 20 个提交」，正是
  `AGENTS.md` 点名的 stranded branch：PR 会列出已经落地的提交。

推荐 A。两种方式之后分支都还需要 `origin/main`——它比分支多一个提交
（`fbaf948c4`，#1465 fusion），那是 PR 巡检的 BEHIND 步骤，不属于本次对齐。
