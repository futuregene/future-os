# 把本机 CLI 模型接到 OpenAI 兼容客户端

`future models serve` 在同一个 HTTP 端口提供 Codex CLI、OpenCode Go 和 Antigravity CLI（`agy`）的模型。它使用宿主机上各 CLI 的登录状态和额度，不会把 CLI 凭据交给客户端。服务只负责一次模型推理，不创建 FutureOS 会话，也不在服务端执行调用方声明的工具。

## 在本机启动

先在宿主机安装并登录需要的 CLI。如果已在 FutureOS 设置中启用并选好了模型，直接执行最后一行。前三条命令需要运行中的 Agent，只执行想启用的那几条。

```sh
future models codex enable
future models opencode enable
future models agy enable
future models serve --port 8787
```

服务本身不需要 Agent 常驻。它在启动时重新探测已启用的 CLI，只提供实时发现且在已选范围内的模型，不包含其他 HTTP provider。单个 CLI 不可用不影响其余模型。重选模型、切换账号或修改密钥文件后，按 Ctrl+C 停止服务再启动；需要立即撤销共享时，先停止服务。

默认地址是 `http://127.0.0.1:8787/v1`。另开终端查看模型列表，将下面的 `MODEL` 换成返回的完整 `id`（保留所有斜杠）：

```sh
curl -sS http://127.0.0.1:8787/v1/models
MODEL='opencode-cli/opencode-go/deepseek-v4.1-flash'
curl -N http://127.0.0.1:8787/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d "{\"model\":\"$MODEL\",\"messages\":[{\"role\":\"user\",\"content\":\"只回复 OK\"}],\"stream\":true}"
```

## 在 FutureOS 里用作本地 provider

在设置中新增自定义 provider，协议选 **OpenAI Chat Completions**（`openai-completions`），Base URL 填上面的地址，模型 ID 填 `/v1/models` 返回的完整 `id`。不要使用 `codex-cli`、`opencode-cli` 或 `agy-cli` 作为自定义 provider 名称。默认本机模式可留空 API key；启用鉴权时填**本服务的独立密钥**。

也可以在运行 Agent 的客户端用命令配置。以下示例沿用上面的 `MODEL`，只新增 `cli-local`，不改变全局默认模型：

```sh
future models provider set cli-local --name 'Local CLI' --api openai-completions --base-url http://127.0.0.1:8787/v1
future models model set "cli-local/$MODEL"
future run --model "cli-local/$MODEL" --no-tools --no-title '只回复 OK'
```

`cli-local/` 只在 FutureOS 选模型时加。可以按列表中的 `context_window`、`max_tokens`、`supports_images` 和 `thinking_levels` 设置上下文、输出上限、图片和思考等级。

## 只向指定用户共享

无密钥时仅允许本机非浏览器客户端，同机其他进程也能使用额度。多人机器建议同样启用密钥。绑定非回环地址必须指定 `--key-file`，两个接口均校验 `Authorization: Bearer <密钥>`。下面是 macOS/Linux 示例：将 IP 换成宿主机的局域网地址，密钥文件保存在仅自己可读的位置。不要用 CLI 账号的密钥。

```sh
KEY_FILE=$(mktemp)
openssl rand -hex 32 > "$KEY_FILE"
future models serve --host 192.168.1.20 --port 8787 --key-file "$KEY_FILE" --model "$MODEL"
```

客户端使用 `http://192.168.1.20:8787/v1`。可以重复 `--model` 限制共享范围；任一指定 ID 不可用时拒绝启动。每个持有密钥的人都能消耗所列模型的宿主机额度。服务使用明文 HTTP，只在可信网络使用，跨网络建议通过 TLS 反向代理或加密隧道访问回环地址。

## 接口范围

- `GET /v1/models`：模型列表。`POST /v1/chat/completions`：默认返回 JSON，`stream: true` 返回 SSE，以 `[DONE]` 结束；`stream_options.include_usage: true` 请求用量尾帧。
- 支持文本、模型允许的内联 base64 图片、函数声明与调用结果。每次提交完整历史；收到 `tool_calls` 后，由客户端决定是否执行，再回传 assistant 消息和对应的 `role: tool` 结果。`tool_choice` 可用 `auto`、`none`、指定函数，只有一个函数时也可用 `required`。
- 支持 `reasoning_effort`、`max_tokens` 或 `max_completion_tokens`。Codex 和 Antigravity 的输出预算是提示，不保证硬截断。采样参数取决于底层 CLI。仅支持单个候选，不提供 Responses API、自定义停止串或结构化输出保证。
- 请求体上限 32 MiB，最多同时处理 4 个请求。400 表示请求格式或选项错误，401 表示密钥不匹配，404 表示模型不可用，429 表示并发已满或上游限流。遇到 5xx 先检查宿主机 CLI 登录、模型访问权限及状态；流中出现 `error` 不能当作正常完成。
