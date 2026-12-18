# 客户端遥测

FutureOS 桌面端和 TUI 会向 Future OS CN 上报一份频率低、范围窄的使用汇总，
用于理解激活、留存、功能采用和崩溃情况；平台已经能统计的数据（`usage_events`、
`tool_call_events`、`remote_pairings`、订单等）不重复上报。

## 何时上报

以下条件同时满足：

- 用户已登录 Future OS CN（`https://future-os.cn`）并持有平台 API key；
  测试/开发环境不上报；
- 设置 → 关于里的「发送使用统计」开关打开（默认打开）；
- 每个 surface（`desktop`、`tui`）每个本地日最多一次成功请求。

接口缺失、返回 404/401 或网络失败都静默处理：保留当日汇总，之后再重试。
开关保存在桌面设置中，同时镜像到 `~/.future/telemetry/config.json`，同机 TUI
读取同一开关。

## 上报内容

请求体（`POST /client/v1/telemetry`，Bearer future API key）：

- 信封：`schema_version`、`surface`、`device_id`（共享的 `~/.future/device_id`）、
  `app_version`、`channel`、`os`、`arch`、`locale`、
  `timezone_offset_minutes`；首次成功上报还带 `install_day`、
  `pre_login_launches`；
- `daily`：`active_seconds`（10 秒活跃桶，聚焦且 5 分钟内有输入）、
  `launch_count`、`models`（`future|own|both|none`）、`modules_used`
  （固定枚举）、`remote_distinct_peers`、`upgrade_page_targets`，以及计数器
  （用户消息、成功/失败 run、失败分类、撞额度提示、升级引导曝光/点击/打开、
  定时任务、远程连接 host/client、技能数、启用 app 数），`prefs` 仅在首次或
  变化时带；
- `milestone` 一次性里程碑（首条消息、首次成功 run、首个技能/定时任务、首次
  升级点击等），带 `days_since_install`；
- `crash`：桌面/TUI panic、启动失败、WebView 未捕获错误和 unhandled rejection，
  按指纹合并（每次最多 5 条，文本截断并脱敏）。

不包含对话内容、提问、文件名、路径、命令或自由文本。本地状态位于
`~/.future/telemetry/<surface>.json`；桌面崩溃同时写入
`~/.future/app/logs/crash.log`。

## 服务端契约

平台接口按 `(user_id, device_id, surface, event, day)` upsert
`client_events`（里程碑按 name、崩溃按 kind + fingerprint），请求体上限 8 KB /
50 条事件，忽略未知字段和 null 字段。客户端代码在 `packages/telemetry`，
host 接线在 `host/src/telemetry.rs`，TUI 接线在 `tui/src/telemetry.rs`。
