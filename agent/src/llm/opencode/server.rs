//! A private, authenticated OpenCode child, never the user's unauthenticated
//! HTTP endpoint. The CLI keeps its own login. No prompt or API key in argv.
use super::{command, ResolvedModelTarget};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Child,
    time::timeout,
};

struct Server {
    _child: Child,
    http: Client,
    url: String,
    password: String,
}

fn address(line: &str) -> Result<String> {
    let hello: Value = serde_json::from_str(line)?;
    let port = hello["url"]
        .as_str()
        .and_then(|u| u.strip_prefix("http://127.0.0.1:"))
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .context("invalid private server address")?;
    Ok(format!("http://127.0.0.1:{port}/api"))
}

impl Server {
    async fn start(path: &Path, cwd: &Path, requests: &Path) -> Result<Self> {
        let password = crate::utils::generate_id();
        let mut child = command(path)
            .current_dir(cwd)
            .args(["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"])
            .env("FUTUREOS_REQUEST_DIR", requests)
            .env("OPENCODE_SERVER_USERNAME", "opencode")
            .env("OPENCODE_SERVER_PASSWORD", &password)
            .stdin(Stdio::piped())
            .spawn()
            .context("starting private server")?;
        let mut line = String::new();
        BufReader::new(
            child
                .stdout
                .take()
                .context("missing server output")?
                .take(4096),
        )
        .read_line(&mut line)
        .await?;
        let url = address(&line)?;
        let http = crate::http::client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        // Fail closed if a CLI build ignores the per-process password.
        let probe = http.get(format!("{url}/info")).send().await?;
        ensure!(
            probe.status() == StatusCode::UNAUTHORIZED,
            "private server did not require authentication"
        );
        Ok(Self {
            _child: child,
            http,
            url,
            password,
        })
    }

    async fn call(&self, method: Method, path: &str, body: &Value) -> Result<Value> {
        let req = self
            .http
            .request(method, format!("{}/{}", self.url, path))
            .basic_auth("opencode", Some(&self.password));
        let req = if body.is_null() { req } else { req.json(body) };
        let mut response = req
            .send()
            .await
            .context("request to private server failed")?;
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(Value::Null);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= 16 * 1024 * 1024,
                "response exceeds 16 MiB"
            );
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).context("invalid OpenCode response")?;
        if !status.is_success() {
            // Upstream errors can contain authorization headers or raw input.
            let reason = value["message"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if reason.contains("free usage limit") {
                bail!("free usage limit reached; select another model or check your OpenCode quota")
            }
            if reason.contains("model unavailable") || status == StatusCode::NOT_FOUND {
                bail!("model unavailable; check OpenCode login and model access")
            }
            if reason.contains("insufficient") || reason.contains("balance") {
                bail!("insufficient OpenCode balance or quota")
            }
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                bail!("check OpenCode login and model access")
            }
            bail!("generation failed ({status}); check OpenCode model access and quota")
        }
        value.get("data").cloned().context("missing response data")
    }
}

fn model_ref(target: &ResolvedModelTarget) -> Result<Value> {
    future_rpc::cli_adapter::CliAdapter::OpenCode
        .validate("set_models", Some(std::slice::from_ref(&target.model_id)))
        .map_err(anyhow::Error::msg)?;
    let (provider, id) = target
        .model_id
        .split_once('/')
        .context("expected a qualified OpenCode model")?;
    let mut model = json!({"providerID":provider,"id":id});
    let level = target.generation.thinking_level.trim();
    if !matches!(level, "" | "default") {
        model["variant"] = json!(level);
    }
    Ok(model)
}

const PLUGIN_PATH: &str = ".opencode/plugins/futureos-provider";

fn native_prompt(id: &str) -> bool {
    id.starts_with("opencode/") || id.ends_with("-contributor") || id.ends_with("-contributor-free")
}

pub(super) struct Worker {
    server: Server,
    dir: tempfile::TempDir,
    model: Value,
    session: Option<String>,
    native: bool,
}
impl Worker {
    pub(super) fn matches(&self, target: &ResolvedModelTarget) -> bool {
        model_ref(target).is_ok_and(|model| self.model == model)
    }
    pub(super) async fn new(target: &ResolvedModelTarget) -> Result<Self> {
        let path = super::executable().context("install OpenCode CLI v2 on the host")?;
        let model = model_ref(target)?;
        // No global plugin installation or project config. Only the child can
        // see this overlay. The private spool is outside its work directory.
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let dir = builder.prefix("futureos-provider-").tempdir()?;
        let cwd = dir.path().join("workspace");
        let plugin = cwd.join(PLUGIN_PATH);
        tokio::fs::create_dir_all(&plugin).await?;
        tokio::fs::write(plugin.join("index.js"), include_str!("provider.js")).await?;
        let server = timeout(
            Duration::from_secs(15),
            Server::start(&path, &cwd, dir.path()),
        )
        .await
        .context("private server startup timed out")??;

        // OpenCode publishes the unauthenticated model list before the Go
        // catalogue. Wait for the exact route *before* issuing any inference.
        let ready = async {
            loop {
                let catalog = server.call(Method::GET, "model", &Value::Null).await?;
                let rows = catalog
                    .as_array()
                    .context("invalid OpenCode model catalogue")?;
                if rows.iter().any(|row| {
                    row["enabled"] == true
                        && row["providerID"] == model["providerID"]
                        && row["id"] == model["id"]
                }) {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
        };
        timeout(Duration::from_secs(12), ready)
            .await
            .context("model unavailable; check OpenCode login and model access")??;
        // Standard OpenCode and contributor offers use the CLI's native prompt
        // workflow. Go supports a cheaper transient generation without history.
        let native = native_prompt(&target.model_id);
        Ok(Self {
            server,
            dir,
            model,
            session: None,
            native,
        })
    }

    async fn create_session(&self) -> Result<String> {
        let model = &self.model;
        // The generate route also advertises tools when permissions are ask.
        let permissions = json!([{"action":"*","resource":"*","effect":"deny"}]);
        let create = json!({"title":"FutureOS","model":model,"permissions":permissions});
        let info = self.server.call(Method::POST, "session", &create).await?;
        let id = info["id"]
            .as_str()
            .filter(|id| {
                id.starts_with("ses")
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .context("invalid session ID")?;
        ensure!(
            info["model"]["providerID"] == model["providerID"]
                && info["model"]["id"] == model["id"]
                && (model["variant"].is_null() || info["model"]["variant"] == model["variant"])
                && info["permissions"] == permissions,
            "unexpected model, variant or permissions"
        );
        if info["time"]["archived"].is_null() {
            self.server
                .call(
                    Method::PATCH,
                    &format!("session/{id}"),
                    &json!({"archived":true}),
                )
                .await?;
        }
        Ok(id.to_owned())
    }

    async fn verify_plugin(&self) -> Result<()> {
        let root = self.dir.path();
        let dir = root.join("workspace").join(PLUGIN_PATH);
        // On a cold start the built-in model list can precede local plugin
        // registration. Never submit anything until setup and registration agree.
        let ready = async {
            loop {
                let plugins = self
                    .server
                    .call(Method::GET, "plugin", &Value::Null)
                    .await?;
                if root.join("ready").is_file() && active_plugin(&plugins, &dir) {
                    return Ok::<_, anyhow::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        };
        timeout(Duration::from_secs(10), ready)
            .await
            .context("provider isolation unavailable; check OpenCode CLI plugin support")??;
        Ok(())
    }

    pub(super) async fn generate(&mut self, mut body: Value) -> Result<Value> {
        // Only a one-shot handle and the supplied attachments enter the CLI prompt. Never fall
        // back to ordinary agent prompts, even for Free/contributor offers.
        self.verify_plugin().await?;
        if self.native || self.session.is_none() {
            self.session = Some(self.create_session().await?);
        }
        let session = self.session.as_deref().context("missing session")?;
        let route = format!("session/{session}");
        let id = format!("futureos-{}", crate::utils::generate_id());
        body["kind"] = json!(if self.native { "context" } else { "generate" });
        body["model"] = self.model.clone();
        body["session"] = json!(session);
        let files = body["files"].take();
        let root = self.dir.path();
        let input = root.join(&id);
        let receipt = root.join(format!("{id}.used"));
        tokio::fs::write(&input, serde_json::to_vec(&body)?).await?;
        drop(body);
        let data = if self.native {
            self.native_reply_for(&route, &id, files).await?
        } else {
            self.server
                .call(
                    Method::POST,
                    &format!("{route}/generate"),
                    &json!({"prompt":id,"files":files}),
                )
                .await?
        };
        ensure!(
            receipt.is_file() && !input.try_exists()?,
            "OpenCode did not confirm provider-only dispatch"
        );
        Ok(data)
    }

    async fn native_reply_for(&self, route: &str, id: &str, files: Value) -> Result<Value> {
        self.server
            .call(
                Method::POST,
                &format!("{route}/prompt"),
                &json!({"text":id,"files":files}),
            )
            .await?;
        let wait = format!("experimental/{route}/wait");
        let pending = format!("{route}/permission");
        let complete = self.server.call(Method::POST, &wait, &Value::Null);
        tokio::pin!(complete);
        loop {
            tokio::select! {
                result = &mut complete => {
                    result?;
                    break;
                }
                _ = tokio::time::sleep(Duration::from_millis(400)) => {
                    let requests = self.server.call(Method::GET, &pending, &Value::Null).await?;
                    ensure!(requests.as_array().is_some_and(Vec::is_empty),
                        "native tool refused; use FutureOS tools only");
                }
            }
        }
        let messages = self
            .server
            .call(
                Method::GET,
                &format!("{route}/message?limit=5"),
                &Value::Null,
            )
            .await?;
        native_reply(&self.model, &messages)
    }
}

fn active_plugin(plugins: &Value, dir: &Path) -> bool {
    let Some(entries) = plugins.as_array() else {
        return false;
    };
    let mut matching = entries.iter().filter(|p| p["id"] == "futureos-provider");
    let Some(plugin) = matching.next() else {
        return false;
    };
    matching.next().is_none()
        && plugin["features"]["server"] == true
        && plugin["state"]["status"] == "active"
        && plugin["source"]["type"] == "local"
        && plugin["source"]["path"].as_str().is_some_and(|p| {
            Path::new(p).is_absolute()
                && std::fs::canonicalize(p)
                    .is_ok_and(|path| dir.canonicalize().is_ok_and(|d| d == path))
        })
}

fn native_reply(model: &Value, messages: &Value) -> Result<Value> {
    let mut replies = messages
        .as_array()
        .context("missing messages")?
        .iter()
        .filter(|m| m["type"] == "assistant");
    let reply = replies.next().context("missing assistant reply")?;
    ensure!(
        replies.next().is_none(),
        "unexpected additional OpenCode steps"
    );
    ensure!(
        reply["model"]["id"] == model["id"]
            && reply["model"]["providerID"] == model["providerID"]
            && (model["variant"].is_null() || reply["model"]["variant"] == model["variant"]),
        "unexpected reply model"
    );
    // Never relay arbitrary provider error bodies (may contain request data).
    match reply["error"]["type"].as_str() {
        Some("provider.go-active") => {
            bail!("OpenCode Go is active (429); select a Go model explicitly")
        }
        Some("provider.free-limit") => bail!("free usage limit reached; check OpenCode quota"),
        Some("provider.auth") => {
            bail!("model access refused; check your OpenCode account and plan")
        }
        Some("provider.invalid-request") => {
            bail!("provider rejected this request or model variant")
        }
        _ => (),
    }
    ensure!(
        reply["finish"] == "stop" && reply["error"].is_null(),
        "generation did not finish; check model access and quota"
    );
    let mut text = String::new();
    for item in reply["content"]
        .as_array()
        .context("missing assistant content")?
    {
        match item["type"].as_str() {
            Some("text") => text.push_str(item["text"].as_str().context("missing assistant text")?),
            Some("reasoning") => (),
            _ => bail!("unexpected OpenCode action"),
        }
    }
    Ok(json!({"text":text,"tokens":reply["tokens"],"cost":reply["cost"]}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_our_active_local_hook_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let plugin = json!({"id":"futureos-provider","source":{"type":"local","path":dir.path()},"features":{"server":true},"state":{"status":"active"}});
        assert!(active_plugin(&json!([plugin]), dir.path()));
        assert!(!active_plugin(&json!([plugin]), other.path()));
        for list in [json!([]), json!([plugin, plugin]), Value::Null] {
            assert!(!active_plugin(&list, dir.path()));
        }
        for key in ["id", "source", "features", "state"] {
            let mut changed = plugin.clone();
            changed[key] = Value::Null;
            assert!(!active_plugin(&json!([changed]), dir.path()));
        }
    }

    #[test]
    fn native_messages_are_bound_to_one_response_and_exact_model() {
        let model = json!({"id":"a-free","providerID":"opencode","variant":"low"});
        let mut reply = json!({"model":model,"type":"assistant","finish":"stop","content":[{"type":"reasoning","text":"hidden"},{"type":"text","text":"yes"}],"cost":0,"tokens":{"input":12}});
        let data = native_reply(&model, &json!([{"type":"idle"},reply,{"type":"user"}])).unwrap();
        assert_eq!(data["text"], "yes");
        assert_eq!(data["tokens"]["input"], 12);
        assert!(native_reply(&model, &json!([reply, reply])).is_err());
        for key in ["id", "providerID", "variant"] {
            let mut other = model.clone();
            other[key] = json!("other");
            assert!(native_reply(&other, &json!([reply])).is_err());
        }
        reply["content"] = json!([{"type":"tool","name":"read"}]);
        assert!(native_reply(&model, &json!([reply])).is_err());
        reply["error"] = json!({"type":"provider.auth","message":"do not echo"});
        let error = native_reply(&model, &json!([reply]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("access refused") && !error.contains("do not echo"));
        reply["error"]["type"] = json!("provider.go-active");
        let error = native_reply(&model, &json!([reply]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Go is active") && !error.contains("do not echo"));
    }
    #[test]
    fn accept_only_a_numeric_loopback_port() {
        assert_eq!(
            address(r#"{"url":"http://127.0.0.1:4012"}"#).unwrap(),
            "http://127.0.0.1:4012/api"
        );
        for url in [
            "http://127.0.0.1:0",
            "http://localhost:4020",
            "https://example.com",
            "http://127.0.0.1:80/other",
            "http://127.0.0.1:70000",
        ] {
            assert!(address(&json!({"url":url}).to_string()).is_err());
        }
    }
    #[test]
    fn variant_and_provider_are_separate_from_the_slug() {
        let mut target = ResolvedModelTarget::openai_chat_compatible(
            "opencode-go/foo",
            super::super::ENDPOINT,
            "",
            None,
            None,
        );
        assert_eq!(
            model_ref(&target).unwrap(),
            json!({"providerID":"opencode-go","id":"foo"})
        );
        target.generation.thinking_level = "none".into();
        assert_eq!(model_ref(&target).unwrap()["variant"], "none");
        target.model_id = "opencode/foo".into();
        assert_eq!(model_ref(&target).unwrap()["providerID"], "opencode");
        target.model_id = "other/foo".into();
        assert!(model_ref(&target).is_err());
    }
}
