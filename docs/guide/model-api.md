# Use local CLI models from OpenAI-compatible clients

`future models serve` exposes Codex CLI, OpenCode Go and Antigravity CLI (`agy`) models on one HTTP port. Requests use the host CLI accounts and quotas. Clients do not receive those credentials. The server runs one inference per request, not a FutureOS session, and does not execute the caller's tools.

## Start locally

Install and sign in to the CLIs on the host. If you have already enabled and selected models in FutureOS, skip to the last command. The first three commands need a running Agent; run only those you want to enable.

```sh
future models codex enable
future models opencode enable
future models agy enable
future models serve --port 8787
```

The server itself does not need a running Agent. It probes enabled CLIs at startup and serves only live, selected models, never other HTTP providers. One unavailable CLI does not block the others. Stop with Ctrl+C and restart after changing selections, accounts or the key file. To revoke access immediately, stop the server first.

The base URL defaults to `http://127.0.0.1:8787/v1`. In another terminal, list models and replace `MODEL` with an exact returned `id`, including every slash:

```sh
curl -sS http://127.0.0.1:8787/v1/models
MODEL='opencode-cli/opencode-go/deepseek-v4.1-flash'
curl -N http://127.0.0.1:8787/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d "{\"model\":\"$MODEL\",\"messages\":[{\"role\":\"user\",\"content\":\"Reply only OK\"}],\"stream\":true}"
```

## Connect FutureOS as a local provider

In Settings add a custom provider using **OpenAI Chat Completions** (`openai-completions`), the base URL above and the full model `id` from `/v1/models`. Do not name the custom provider `codex-cli`, `opencode-cli` or `agy-cli`. Leave the key empty for default loopback access, or enter the **server's separate key** if authentication is enabled.

Alternatively, on a client with a running Agent, use `MODEL` from above. These commands configure `cli-local` without changing the global default:

```sh
future models provider set cli-local --name 'Local CLI' --api openai-completions --base-url http://127.0.0.1:8787/v1
future models model set "cli-local/$MODEL"
future run --model "cli-local/$MODEL" --no-tools --no-title 'Reply only OK'
```

Only FutureOS model references add the `cli-local/` prefix. Use `context_window`, `max_tokens`, `supports_images` and `thinking_levels` from the listing to configure limits, images and reasoning levels.

## Share only with trusted clients

Keyless access is for local non-browser clients only. Other local processes can also use your quota, so consider a key even on loopback on a shared machine. Binding outside loopback requires `--key-file`. Both endpoints then require `Authorization: Bearer <token>`. In this macOS/Linux example, substitute the host's LAN address and keep the key file private. Never reuse a CLI account key.

```sh
KEY_FILE=$(mktemp)
openssl rand -hex 32 > "$KEY_FILE"
future models serve --host 192.168.1.20 --port 8787 --key-file "$KEY_FILE" --model "$MODEL"
```

Clients use `http://192.168.1.20:8787/v1`. Repeat `--model` to narrow the list. If any requested ID is unavailable, startup fails. Anyone with the key can spend the host's quota for every listed model. The listener speaks plain HTTP; use a trusted network, or put a TLS reverse proxy or encrypted tunnel in front of a loopback listener.

## API scope

- `GET /v1/models` lists models. `POST /v1/chat/completions` returns JSON by default or SSE ending in `[DONE]` with `stream: true`. Set `stream_options.include_usage: true` to request a trailing usage chunk.
- Text, inline base64 images on supported models, function definitions and tool results are supported. Send complete history on every call. On `tool_calls`, the client decides whether to execute and sends back the assistant message and corresponding `role: tool` results. `tool_choice` accepts `auto`, `none`, a named function or `required` with one tool.
- Use `reasoning_effort` and either `max_tokens` or `max_completion_tokens`. Codex and Antigravity treat the output budget as guidance, not a hard cutoff. Sampling controls depend on the CLI. Single choice only; no Responses API, custom stop sequences or structured output guarantees.
- Requests are limited to 32 MiB and four at a time. HTTP 400 indicates invalid input or options, 401 a missing or incorrect key, 404 an unknown model and 429 saturation or provider rate limits. For 5xx responses check CLI login, access and availability on the host. Treat an `error` in a stream as failure, not a normal finish.
