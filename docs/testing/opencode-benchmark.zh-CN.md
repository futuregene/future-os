# 对照评测：FutureOS 与原生 OpenCode

使用 Python 3.9 以上版本，无需安装 pip 依赖。六道修复题沿用原 Flash 对照实验的提示词和随机种子 20261223。每条调用路径使用新目录和新会话，只放入 `SPEC.md` 与待修复的 `solution.py`。每题 100 个隐藏用例，涵盖 5,000 节点的链、超出浮点精度的整数分配、取消、平局及转义分隔符等情况。短答题单独计分。

## 运行

在一次性测试环境中登录 OpenCode v2，启动**待测版本的 Agent**，选中对应的 OpenCode 模型，并用 `future models` 核对。`--future` 只选择 CLI 客户端，不选择 Agent 版本。使用隔离 Agent 时，在客户端指定 `FUTURE_HOME` 和 `FUTURE_AGENT_GRPC_ADDR`，发起付费调用前核实连接目标。两组保持 CLI 安装、账号、推理档位、权限和技能一致，记录 Agent 提交、`future version --json`、`opencode --version` 和运行平台。

```sh
# 从仓库根目录运行，选择仓库外的新输出路径。
B=scripts/eval/opencode/bench.py
python3 -B scripts/eval/opencode/test_bench.py
python3 -B "$B" --run /tmp/oc-study --echo 4 --repeat 3 > timings.jsonl
# 审阅生成的解答后，离线回放评分，不再调用模型。
python3 -B "$B" --replay /tmp/oc-study --echo 4 --repeat 3 --grade --csv > results.csv
```

- `--run` 实际调用模型，示例启动 60 次 CLI，每次可能多轮推理。原生 CLI 会归档会话。`--replay` 读取已有的 `data/` 和 `work/` 目录；默认参数兼容原六题存档。回放要使用相同的 `--tasks`、`--echo`、`--repeat`、`--model` 和 `--level`。可先用 `--tasks ledger bucket` 试跑，或用 `--echo 4 --tasks` 仅运行短答。macOS 桌面安装可指定 `--opencode /Applications/OpenCode.app/Contents/Resources/opencode-cli`。
- 默认使用 `opencode-go/deepseek-v4.1-flash` 和 `high` 档，运行一次，不做短答，单次 CLI 超时 150 秒。每题每次交替先后顺序。两条路径都可能已有预热进程，第一条短答不一定是冷启动；比较不同构建的首轮延迟时应分别重启隔离 Agent。
- `--grade` 在单独的解释器执行生成的 Python，超时 8 秒。`-I` **不是安全沙箱**，仅在审阅代码后或一次性隔离机器上评分。不评分时修复题为 `ungraded`，不算通过。评分器检查规格未改、输出、对输入的修改及部分类型约束，不证明算法复杂度或无副作用。`reply_ok` 单独核对最终回复。
- `fo` 代表 FutureOS 的 `opencode-cli`，`o` 代表原生 CLI。耗时按单调时钟统计，不含准备数据和评分。每轮对应一条 `usage` 或 `step_finish` 事件。输入含缓存读写，推理只计入输出一次。FutureOS 会报告模型和档位，原生端记录请求的 `-m model#level`，不能独立证明上游实际路由。
- 标准输出为 JSON Lines 或 `--csv`，标准错误输出汇总和中位数。出现失败记录时退出码非零。应报告失败，并对照两组均成功的同题记录，而非只比较各自中位数。原始输出可能含解答正文，不要提交到 Git。
