# macOS 桌面 WebKit GPU 高态内存诊断与空闲光标优化（benchmark/tenx/gpu-memory）

日期：2026-12-22（本地）
工作树：`/Users/geilige/future-os/.worktrees/tenx-gpu-memory`
分支：`perf/tenx-gpu-memory`（基线 `31a7c9f7d` = `dev-huichen`，含 g1 `contain: paint`；未推送、未合并）
产品提交：`1f66655048ddc43163fb37dfe719e14e8d39ec08`（`perf(desktop): replace idle composer caret to drop WebKit GPU high state`）
报告：`benchmark/tenx/gpu-memory/README.md`

## 结论

**已保留一个最小产品改动**：`desktop/src/features/agent/MentionEditor.tsx` 在编辑框空闲 1.5 s 后给包装层加 `.composer-caret-idle`，并用 `desktop/src/styles/globals.css` 把原生编辑框置为 `-webkit-user-modify: read-only`、`caret-color: transparent`；同时仅当编辑框仍持有焦点时绘制一个 2 px 的合成层光标（`.composer-idle-caret`，1.2 s `step-end` 闪烁）。任意输入（capture `pointerdown`/`mousedown`/`touchstart`/`keydown`/`beforeinput`/`input`/`compositionstart`/`compositionend`/`paste`/`cut`/`drop`/`scroll`）都会同步移除 read-only，再重新开始空闲计时；DOM mutation 也会唤醒；窗口失焦/隐藏时清除，标签页/窗口恢复后重新计时；非 WebKit 环境 no-op。

真实 release 桌面（隔离 `HOME`/`FUTURE_HOME`，1805×903 窗口，fresh 空配置）各 3 次采样：

| 指标 | 基线（原生光标） | 候选（空闲 read-only + overlay） | 降幅 |
|---|---:|---:|---:|
| WebKit GPU footprint 均值 | **610.0 MiB**（610.5 / 609.8 / 609.8） | **18.2 MiB**（18.3 / 18.2 / 18.2） | **-591.8 MiB / -97.0%** |
| 整树 footprint 均值 | **827.8 MiB**（829.48 / 827.48 / 826.46） | **231.8 MiB**（232.16 / 231.36 / 231.85） | **-596.0 MiB / -72.0%** |
| WebContent footprint 均值 | 128.6 MiB | 127.2 MiB | -1.2 MiB / -0.9% |
| main footprint 均值 | 78.1 MiB | 75.3 MiB | -2.8 MiB |
| GPU `owned unmapped (graphics)` | virtual 588.3 / resident 580.3 / dirty 580.3，count 59 | 稳态 sample #2：virtual 12.3 / resident 4.297 / dirty 4.297，count 22 | — |

候选 GPU `Physical footprint (peak)` 仍为 619.9 MiB，说明高态在启动阶段确实出现过，但空闲后稳定回落到低态 ~18 MiB；基线则一直保持高态。重复测量稳定超过“≥300 MiB 或 ≥15%”的保留门槛，且只改 composer 局部 TSX/CSS，未触碰 D1–D6、虚拟化锚点、状态模型、协议或 g1 的 `contain: paint`。

验收标记：

- `GPU_DIAGNOSED`
- `BASELINE_MEASURED`
- `OPTIMIZATION_VERIFIED`
- `NO_REGRESSION`
- `TESTS_RUN`
- `COMMIT_RECORDED`

## 诊断（GPU_DIAGNOSED）

- 基线 GPU 高态是 `owned unmapped (graphics)` 约 580 MiB 的 dirty 常驻，virt/resident/dirty 几乎相等（588.3 / 580.3 / 580.3，59 个 region），与窗口尺寸无关；而 WebContent 在 fresh 空会话只有 ~128 MiB，整树多出的 ~600 MiB 基本都来自 GPU 高态。
- 根因探针（前一阶段在本 worktree 的临时 hook / contenteditable / WKWebView 探针，以及 `canddiag-futureos` + 自然 idle 观测）：**聚焦可编辑框的原生光标闪烁本身**会固定持有约 485–611 MiB GPU graphics；窗口 blur 后掉到 ~17–18 MiB；对新应用窗口而言，即使 `document.activeElement` 落到 `BODY`，WebKit 仍会保留该光标/GPU 高态，直到 `user-modify` 改变。
- 候选 `canddiag-futureos`（同前端 + 临时 JS 诊断 hook）自然 idle 观测：`cls:true, um:"read-only", ov:true` 时 GPU 10.0 MiB / 整树 178.5 MiB；`activeElement` 变为 `BODY` 时 `cls:true, ov:false` 且仍保持 read-only；内联持续 read-only 探针 18.1–21.2 MiB / 整树约 209 MiB。最终干净候选与这些低态观测一致（18.2 MiB / 231.8 MiB）。
- 早期候选 effect 曾在“只有编辑框自己 focus 时才加 class”上失败：真实 fresh 窗口 `activeElement===BODY` 时 class 没加，GPU 仍高。最终 effect 改为只要 `document.hasFocus()` 且组件可空闲就加 class，overlay 仅当 `document.activeElement===editor` 时显示，解决了该分支。

## 假设与排除

1. **原生光标闪烁 / 持续动画**：`caret-color: transparent`、尝试 `caret-animation`、`contain: paint`、`translateZ`、`will-change`、`user-select: none` 均不能消除 GPU 高态；小 div CSS 动画 GPU 开销很低。只有改变 `-webkit-user-modify`（read-only 停止原生光标动画）稳定把 GPU 降到低态。**采用**：空闲 read-only + 自绘 2 px 合成光标。
2. **合成层 / 玻璃效果 / backdrop-filter**：移除 composer `backdrop-filter` GPU 仍高态，且 g1 已确认与 WebContent graphics 大头无关。**拒绝**。
3. **窗口配置 / 尺寸 / 移除 `will-change`**：窗口尺寸变化不改变固定成本；移除行内 `will-change` 无可靠收益且有 WKWebView stale-paint 风险（g1 已记录）。**拒绝**。

## 基线与候选测量（BASELINE_MEASURED）

- 环境：macOS 26.6.2 arm64，M3 Ultra 96 GiB，1920×1080 逻辑屏；隔离 `HOME` / `FUTURE_HOME` / 随机 agent 端口 / 独立进程组；窗口 1805×903。用户正在运行的 `futureos` PID 25332 全程存活。
- 驱动：`benchmark/tenx/gpu-memory/measure_gpu_memory.py fresh`；通过 `ps` + `lsappinfo` ASN 标签动态发现**仅本次 launch** 的 main / watchdog / WebKit GPU / Networking / WebContent，按 `vmmap -summary` 解析 `Physical footprint` 与 `owned unmapped (graphics)`；清理只杀本次进程组、watchdog 与 ASN 匹配的 WebKit，不碰用户实例。
- fresh 流程不在采样前调用 AX dump/has-text（避免 AX 改变焦点/唤醒页面）：`wait_ready` + `wait_window` 后固定等待 6 s，`ensure_frontmost` 保持前台 3 s，再在确认前台仍是本次 app 时采样 3 次（间隔 2 s），每次均保留原始 `vmmap` 文本。
- 共享桌面噪声：基线第 1 次 launch 在采样中途被其他会话关闭窗口（rc=0），脚本自动重试第 2 次成功；重试与失败记录在 JSON 的 `launch_failures`。候选一次成功。
- 原始数据：`benchmark/tenx/gpu-memory/results/baseline-fresh-final.json`、`candidate-fresh-final.json`（同目录 `results/` 为 gitignored；原始 vmmap 在运行 work 目录的 `raw-gpu-base-final/`、`raw-gpu-cand-final/`）。
- 二进制：`results/baseline-futureos`（基线 release，无 hook）；`results/candidate-futureos`（最终产品 release，仅 MentionEditor + globals.css，无 hook；`cargo build --release -p futureos --features custom-protocol`，前端 `npm run build` 嵌入生产 dist）。

## 交互与回归（NO_REGRESSION）

- 新单测 `desktop/src/features/agent/MentionEditor.idle-caret.test.tsx`（7 tests）覆盖：延迟后加 read-only/overlay 且位置正确；`activeElement===BODY` 时仍加 read-only 且不显示 overlay；keydown 同步移除 class 并在计时后重新进入空闲；blur 保留 read-only、移除 overlay、pointerdown 唤醒；window blur 清除与 focus 重新计时；DOM mutation 唤醒；Chrome/不支持 CSS 时 no-op。
- 设计上不涉及消息列表、虚拟化锚点、滚动容器、草稿/历史/审批状态或公开协议；CSS 选择器 `.composer-caret-idle > [role="textbox"]` 与 `.composer-idle-caret` 只作用于 composer 包装层。g1 的 `[data-message-id] { contain: paint; }` 保持原样。
- 第一键插入路径：read-only 类在编辑框 capture `keydown` 阶段同步移除，早于浏览器默认动作（独立 contenteditable 探针已验证；jsdom 单测验证同步 class 移除）。窗口内点击/粘贴/IME/拖放均通过对应 capture 事件与 `MutationObserver` 唤醒。
- 未在本轮重跑 g1 的 10k Long 滚动（本轮改动是 composer 局部，Long 数据仍引用 `benchmark/tenx/graphics-memory/README.md` 的 g1 基线与候选）；相关历史/滚动/审批/草稿/虚拟化测试均通过。

## 测试与构建（TESTS_RUN）

在 `perf/tenx/gpu-memory` 上执行：

- `cd desktop && npm run stylelint` → rc 0（`src/**/*.css`）。
- `cd desktop && npm run lint` → rc 0：ESLint 0 errors（10 条既有 warning，位于未改动文件）+ `tsc --noEmit` rc 0。
- `cd desktop && npm run build` → rc 0（生产 dist；`Production streaming Markdown worker: DOM-free startup, incremental table parsing and finalization passed.`）。
- 定向 Vitest（41 个文件 / 557 个 tests 全部通过）：`MentionEditor*`（含新 idle-caret）、`Composer*`、`ApprovalPrompt*`、`MessageList*`、`AgentThread*`、`useComposerInset`、`useConversationViewport`、`useRendererRecycle`。
- `cargo build --release -p futureos --features custom-protocol` → rc 0（仅用于嵌入最终 dist 生成隔离测量二进制；Rust 源码无 diff，临时诊断 hook 已从 `desktop/src-tauri/src/lib.rs` 还原，因此未改 Rust crate）。
- 日志：`results/stylelint.log`、`results/eslint-tsc.log`、`results/frontend-build.log`、`results/rust-build.log`、`results/vitest.log`（gitignored）。

## 被拒绝 / 不确定性

- 被拒绝：移除 composer `backdrop-filter`（GPU 无收益）；移除消息行 `will-change`（无可靠收益且有 stale-paint 风险）；仅靠 `caret-color: transparent` / `contain` / `translateZ` / `will-change` / `user-select`；仅在编辑器 focus 时加 read-only（fresh 的 BODY focus 分支失效）。
- 不确定性：本机 shell 无 Screen Recording TCC 权限，`screencapture` 不可用，未给真实窗口的 overlay 像素截图；overlay 位置由 Range 几何单测与 canddiag 状态观测核对。真实 IME 组合输入、粘贴、拖放的原生链路未在本轮逐项点击实测，由 capture 事件监听 + 既有 Composer/MentionEditor 测试覆盖。共享桌面下其他会话会关掉前台 app，测得的基线/候选用自动重试与前台检查保证；后续可在干净机器或安静时段补一次 g1 同款 Long 滚动 + 真实打字/粘贴 smoke。

## 复现

```bash
cd /Users/geilige/future-os/.worktrees/tenx-gpu-memory

# 基线
python3 -u benchmark/tenx/gpu-memory/measure_gpu_memory.py fresh \
  --bin benchmark/tenx/gpu-memory/results/baseline-futureos \
  --label gpu-base-final --repeats 3 --idle-wait 3 --load-wait 6 \
  --interval 2 --launch-retries 6 --work /tmp/tenx-gpu-final-base \
  --out benchmark/tenx/gpu-memory/results/baseline-fresh-final.json

# 候选（先构建桌面 dist + release futureos，或使用保留的 results/candidate-futureos）
python3 -u benchmark/tenx/gpu-memory/measure_gpu_memory.py fresh \
  --bin benchmark/tenx/gpu-memory/results/candidate-futureos \
  --label gpu-cand-final --repeats 3 --idle-wait 3 --load-wait 6 \
  --interval 2 --launch-retries 6 --work /tmp/tenx-gpu-final-cand \
  --out benchmark/tenx/gpu-memory/results/candidate-fresh-final.json
```
