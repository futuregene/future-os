# 通道框架的测试覆盖

本文说明 `future-channel` 的覆盖率口径和复核方法。具体运行、逐行证据和豁免统一记录在[通道测试台账](../testing/module-channels.md)，不在这里维护第二份行号清单。

## 如何读历史数据

- 台账 §1 的 Windows 结果采用 llvm-cov JSON 的 `summary.lines`。下列脚本按 LCOV `DA:<行号>,0` 统计；一个已执行行可能仍有未执行的区域，两个数字不能直接比较。
- 2026-10-16 的 macOS arm64 复测先剩 24 行。随后用反例证明其中 16 行可以执行并补上测试，最终剩 8 行（§10.4、§10.7）。这是该版本的结果，不是当前分支的覆盖率。

## 重新测量

```bash
bash scripts/measure/chan-cov.sh                          # 整个 crate：报告 + 未覆盖清单
bash scripts/measure/chan-cov.sh --check FILE [FILE...]    # 指定文件有未覆盖行就失败
python3 scripts/measure/chan-missed.py [子串]              # 分组列出未覆盖行
python3 scripts/measure/show-lines.py FILE LINE [LINE...] # 带上下文打印这些行
```

脚本会消毒环境（`CARGO_HOME`、`CARGO_TARGET_DIR`、`HOME`）并加独占锁：
变量泄漏会改变插桩单元哈希，llvm-cov 随即把所有行报成"从未执行"；并发跑插桩
构建则会把机器拖垮。

## 复核规则

测试要能在对应行为出错时失败。先尝试构造反例，再考虑豁免。记录源码版本、平台、指标、复现命令和具体分支，并区分四种原因：

- `platform-unmeasured`：本次平台不编译或不执行该路径，例如 iMessage 的非 macOS 分支。
- `unreachable-by-construction`：给出阻止执行的类型或控制流条件，不能只写“测不到”。
- `unreachable-in-this-environment`：说明缺少什么前提，并检查能否在独立进程或替身服务中复现。
- `attribution-artifact`：给出相邻区域的执行证据和断言。不要只凭缺失行是右括号就下结论。

例如，[webhook 文件描述符耗尽测试](../../channels/tests/webhook_emfile.rs) 把进程级限制隔离在单独的测试程序中；[iMessage 发送测试](../../channels/tests/imessage_send_success.rs) 用替身替代 `osascript`，无需真的发消息。

## 让守卫可测的接缝

`start_all` 把每个已注册通道的去向判定放在 `entry_action` 里，它接收"一个定义"
而不是伸手去查注册表。这正是让"启用了但未实现 → 报告，而不是静默跳过"可以被
测试的原因，且不必让本构建真的带一个 planned 通道：
`an_enabled_channel_that_is_not_built_is_reported_and_skipped` 自己构造了一个。

`pump_lines` 接受任意 `BufRead`，所以它的读取失败分支由
`a_read_error_ends_the_pump_instead_of_retrying_it` 覆盖，而不必去破坏测试自己的
标准输入。
