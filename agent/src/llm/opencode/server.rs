//! A private, authenticated OpenCode child, never the user's unauthenticated
//! HTTP endpoint. The CLI keeps its own login. No prompt or API key in argv.
use super::{command, events, Output, ResolvedModelTarget};
use crate::llm::schema::FinishReason;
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
    // Never launch in a conversation directory. Locations are selected
    // explicitly, and each receives a separate plugin and private spool.
    base: tempfile::TempDir,
    locations: usize,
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
    async fn start(path: &Path) -> Result<Self> {
        let base = private_dir()?;
        let password = crate::utils::generate_id();
        let mut child = command(path)
            .current_dir(base.path())
            .args(["serve", "--stdio", "--hostname", "127.0.0.1", "--port", "0"])
            .env_remove("FUTUREOS_REQUEST_DIR")
            .env_remove("OPENCODE_PASSWORD")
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
            base,
            locations: 0,
            http,
            url,
            password,
        })
    }

    async fn subscribe(&self) -> Result<reqwest::Response> {
        let response = self
            .http
            .get(format!("{}/event", self.url))
            .basic_auth("opencode", Some(&self.password))
            .header("accept", "text/event-stream")
            .send()
            .await?;
        ensure!(
            response.status().is_success()
                && response
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.starts_with("text/event-stream")),
            "OpenCode SSE unavailable"
        );
        Ok(response)
    }

    async fn identity(&self, workspace: &Path) -> Option<String> {
        identity(&self.at("integration", workspace).await.ok()?)
    }

    async fn at(&self, path: &str, workspace: &Path) -> Result<Value> {
        self.call_at(Method::GET, path, &Value::Null, Some(workspace))
            .await
    }

    async fn call(&self, method: Method, path: &str, body: &Value) -> Result<Value> {
        self.call_at(method, path, body, None).await
    }

    async fn call_at(
        &self,
        method: Method,
        path: &str,
        body: &Value,
        location: Option<&Path>,
    ) -> Result<Value> {
        let interrupt = method == Method::POST && path.ends_with("/interrupt");
        let req = self
            .http
            .request(method, format!("{}/{}", self.url, path))
            .basic_auth("opencode", Some(&self.password));
        let req = match location {
            Some(dir) => req.query(&[("location[directory]", dir)]),
            None => req,
        };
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
        let mut value: Value =
            serde_json::from_slice(&bytes).context("invalid OpenCode response")?;
        if !status.is_success() {
            // Upstream errors can contain authorization headers or raw input.
            let reason = value["message"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let detail = value
                .get("error")
                .filter(|v| v.is_object())
                .unwrap_or(&value);
            if let Some(message) = provider_diagnostic(detail, Some(status.as_u16())) {
                bail!("{message}")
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
        if let Some(dir) = location {
            ensure!(
                value["location"]["directory"]
                    .as_str()
                    .is_some_and(|p| same_directory(p, dir)),
                "unexpected OpenCode location"
            );
        }
        // The interrupt acknowledgement is a bare object, unlike other v2 responses.
        if interrupt && value["interrupted"].is_boolean() {
            return Ok(value);
        }
        value
            .get_mut("data")
            .map(Value::take)
            .context("missing response data")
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

fn plugin_source(root: &Path) -> Result<String> {
    // A process-wide environment variable cannot distinguish Locations.
    // Quote the host path as JSON, including quotes and Windows separators.
    Ok(include_str!("provider.js").replacen(
        "__FUTUREOS_REQUEST_DIR__",
        &serde_json::to_string(root)?,
        1,
    ))
}

// Public integration metadata only. Do not read credentials. Ambiguous
// identity (multiple accounts or environment overrides) rules out reuse.
fn identity(value: &Value) -> Option<String> {
    let mut ids = value
        .as_array()?
        .iter()
        .filter(|i| matches!(i["id"].as_str(), Some("opencode" | "opencode-go")))
        .filter_map(|i| i["connections"].as_array())
        .flatten();
    let item = ids.next()?;
    if ids.next().is_some() || item["type"] != "credential" || !item["status"].is_null() {
        return None;
    }
    item["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

// prompt_cache_key is a routing hint, not a transport handle. Scope it to
// the host conversation, selected account and route, never to a step or to
// the text of the request. Neither account nor session ID goes on the wire.
fn cache_hint(session: &str, account: Option<&str>, model: &Value) -> Option<Value> {
    use sha2::{Digest, Sha256};
    let account = account.filter(|a| !a.is_empty())?;
    if session.is_empty() {
        return None;
    }
    let scope = serde_json::to_vec(&(
        "futureos/opencode/v1",
        session,
        account,
        model["providerID"].as_str()?,
        model["id"].as_str()?,
        model["variant"].as_str(),
    ))
    .ok()?;
    let hash = format!("{:x}", Sha256::digest(scope));
    Some(json!({"key":format!("fos_{hash:.48}"),"id":model["id"],"providerID":model["providerID"]}))
}

async fn current_account(binary: &Path) -> Option<String> {
    let bytes = super::output(binary, &["api", "GET", "/api/integration"], 4 * 1024 * 1024)
        .await
        .ok()?;
    let snapshot: Value = serde_json::from_slice(&bytes).ok()?;
    identity(&snapshot["data"])
}

// A transport is never recovered from a session list or a FutureOS history
// entry. Only a live owner can retire the random ID it just allocated.
struct Transport {
    id: String,
    nonce: String,
    last_reply: Option<String>,
    prior_replies: Vec<String>,
}

impl Transport {
    fn new(retired_id: Option<String>) -> Self {
        Self {
            id: retired_id.unwrap_or_else(|| format!("ses_{}", uuid::Uuid::new_v4().simple())),
            nonce: crate::utils::generate_id(),
            last_reply: None,
            prior_replies: Vec::new(),
        }
    }

    fn metadata(&self) -> Value {
        json!({"futureosTransport":self.nonce})
    }

    fn owns(&self, info: &Value, workspace: &Path) -> bool {
        info["id"] == self.id
            && info["metadata"] == self.metadata()
            && info["title"] == "FutureOS"
            && info["parentID"].is_null()
            && info["fork"].is_null()
            && info["location"]["directory"]
                .as_str()
                .is_some_and(|path| same_directory(path, workspace))
    }

    fn at_checkpoint(&self, messages: &Value) -> bool {
        self.last_reply.as_ref().is_some_and(|id| {
            messages[0]["type"] == "idle"
                && messages[1]["type"] == "assistant"
                && messages[1]["id"].as_str() == Some(id.as_str())
        })
    }

    fn removable(&self, info: &Value, workspace: &Path, children: &Value) -> bool {
        self.owns(info, workspace)
            && info["time"]["archived"].is_number()
            && children.as_array().is_some_and(Vec::is_empty)
    }
}

fn same_policy(info: &Value, model: &Value, permissions: &Value) -> bool {
    info["model"]["providerID"] == model["providerID"]
        && info["model"]["id"] == model["id"]
        && (model["variant"].is_null() || info["model"]["variant"] == model["variant"])
        && info["permissions"] == *permissions
}

fn same_directory(path: &str, expected: &Path) -> bool {
    Path::new(path).is_absolute()
        && std::fs::canonicalize(path).is_ok_and(|p| expected.canonicalize().is_ok_and(|d| d == p))
}

fn private_dir() -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    Ok(builder.prefix("futureos-provider-").tempdir()?)
}

// Only the process may be reused between conversations. No old directory,
// plugin path, cache hint, tool schema, transport ID or message is handed out.
pub(super) struct Spare {
    server: Server,
    binary: std::path::PathBuf,
    modified: std::time::SystemTime,
    account: String,
}

impl Spare {
    pub(super) async fn warm() -> Result<Self> {
        let binary = super::executable().context("missing OpenCode CLI")?;
        let modified = binary.metadata()?.modified()?;
        let server = Server::start(&binary).await?;
        let account = loop {
            let rows = server.at("integration", server.base.path()).await?;
            if let Some(account) = identity(&rows) {
                break account;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        Ok(Self {
            server,
            binary,
            modified,
            account,
        })
    }
}

pub(super) struct Worker {
    server: Server,
    transport: Option<Transport>,
    // Some upstream routers also use the CLI transport ID for cache affinity.
    // Recycle its random name only within this exclusive worker, after DELETE
    // and a confirmed 404. Never reuse an object, its nonce, or its history.
    retired_id: Option<String>,
    dir: tempfile::TempDir,
    model: Value,
    tools: Value,
    account: Option<String>,
    binary: std::path::PathBuf,
    modified: Option<std::time::SystemTime>,
    pub(super) steps: usize,
}
impl Worker {
    pub(super) fn reusable(&self) -> bool {
        self.transport.is_none() && self.steps < 32 && self.account.is_some()
    }

    pub(super) fn can_continue(&self) -> bool {
        self.steps < 32
            && self.account.is_some()
            && self
                .transport
                .as_ref()
                .is_some_and(|t| t.last_reply.is_some())
    }

    pub(super) fn recycle(self) -> Option<Spare> {
        // Bound the number of Location services/watchers retained by a child.
        // Only release() sets retired_id, after DELETE and a confirmed 404.
        if !self.reusable() || self.retired_id.is_none() || self.server.locations >= 8 {
            return None;
        }
        Some(Spare {
            server: self.server,
            binary: self.binary,
            modified: self.modified?,
            account: self.account?,
        })
    }

    async fn identity(&self) -> Option<String> {
        self.server
            .identity(&self.dir.path().join("workspace"))
            .await
    }

    pub(super) async fn matches(&mut self, target: &ResolvedModelTarget, tools: &Value) -> bool {
        if self.tools != *tools
            || !model_ref(target).is_ok_and(|m| m == self.model)
            || !matches!(self.server._child.try_wait(), Ok(None))
            || super::executable().as_ref() != Some(&self.binary)
            || self.modified.is_none()
            || self.modified != self.binary.metadata().and_then(|m| m.modified()).ok()
        {
            return false;
        }
        let Some(account) = &self.account else {
            return false;
        };
        let (current, child) = tokio::join!(current_account(&self.binary), self.identity());
        current.as_ref() == Some(account) && child.as_ref() == Some(account)
    }
    pub(super) async fn new(
        target: &ResolvedModelTarget,
        tools: Value,
        session: &str,
        epoch: u64,
    ) -> Result<Self> {
        let path = super::executable().context("install OpenCode CLI v2 on the host")?;
        let model = model_ref(target)?;
        // No global plugin installation or project config. Only the child can
        // see this overlay. The private spool is outside its work directory.
        let spare = if session.is_empty() {
            None
        } else {
            super::take_spare(epoch).await
        };
        let account = if session.is_empty() {
            None
        } else {
            timeout(Duration::from_secs(2), current_account(&path))
                .await
                .ok()
                .flatten()
        };
        let modified = path.metadata().and_then(|m| m.modified()).ok();
        let server = spare
            .filter(|child| {
                child.binary == path
                    && modified == Some(child.modified)
                    && account.as_ref() == Some(&child.account)
            })
            .and_then(|mut child| {
                matches!(child.server._child.try_wait(), Ok(None)).then_some(child)
            })
            .map(|child| child.server);
        let dir = private_dir()?;
        let cwd = dir.path().join("workspace");
        let plugin = cwd.join(PLUGIN_PATH);
        tokio::fs::create_dir_all(&plugin).await?;
        tokio::fs::write(plugin.join("index.js"), plugin_source(dir.path())?).await?;
        tokio::fs::write(dir.path().join("tools.json"), serde_json::to_vec(&tools)?).await?;
        let hint = cache_hint(session, account.as_deref(), &model);
        tokio::fs::write(dir.path().join("cache.json"), serde_json::to_vec(&hint)?).await?;
        let warm = server.is_some();
        let mut server = match server {
            Some(server) => server,
            None => start_with_retry(Duration::from_secs(15), || Server::start(&path)).await?,
        };
        server.locations += 1;
        tracing::debug!(
            warm,
            location_number = server.locations,
            "OpenCode private server acquired"
        );

        // OpenCode publishes the unauthenticated model list before the Go
        // catalogue. Wait for the exact route *before* issuing any inference.
        let ready = async {
            loop {
                let catalog = server.at("model", &cwd).await?;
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
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        timeout(Duration::from_secs(12), ready)
            .await
            .context("model unavailable; check OpenCode login and model access")??;
        Ok(Self {
            server,
            transport: None,
            retired_id: None,
            dir,
            model,
            tools,
            binary: path,
            modified,
            account,
            steps: 0,
        })
    }

    fn permissions(&self) -> Result<Value> {
        let mut permissions = vec![json!({"action":"*","resource":"*","effect":"deny"})];
        // Only inert namespaced declarations are visible. No native permission
        // is ever granted; all real work passes through the FutureOS gate.
        for alias in self.tools.as_object().context("tool schema")?.keys() {
            permissions.push(json!({"action":alias,"resource":"*","effect":"ask"}));
        }
        Ok(Value::Array(permissions))
    }

    // Only a live run can return this worker with a transport still attached.
    // Recheck the actual archived session, not just the local child and account.
    async fn session_for_step(&mut self) -> Result<String> {
        let permissions = self.permissions()?;
        let model = &self.model;
        if let Some(transport) = &self.transport {
            let route = format!("session/{}", transport.id);
            let children = format!("session?parentID={}&limit=1", transport.id);
            let tail = format!("{route}/message?limit=2");
            let (info, children, messages) = tokio::try_join!(
                self.server.call(Method::GET, &route, &Value::Null),
                self.server.call(Method::GET, &children, &Value::Null),
                self.server.call(Method::GET, &tail, &Value::Null),
            )?;
            if !transport.removable(&info, &self.dir.path().join("workspace"), &children)
                || !same_policy(&info, model, &permissions)
                || !transport.at_checkpoint(&messages)
            {
                // Do not interrupt or delete a session that someone else may
                // have taken over while the host tool was running.
                self.transport = None;
                bail!("OpenCode transport changed between steps");
            }
            return Ok(transport.id.clone());
        }
        // Register ownership before sending. A cancelled POST can still commit.
        let transport = self
            .transport
            .insert(Transport::new(self.retired_id.take()));
        let create = json!({"location":{"directory":self.dir.path().join("workspace")},"id":transport.id,"metadata":transport.metadata(),"title":"FutureOS","model":model,"permissions":permissions});
        let info = self.server.call(Method::POST, "session", &create).await?;
        let id = &transport.id;
        ensure!(
            transport.owns(&info, &self.dir.path().join("workspace")),
            "unverified OpenCode transport"
        );
        ensure!(
            same_policy(&info, model, &permissions),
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

    // Cleanup runs outside the inference select, including receiver drop and
    // timeout. A failure never causes a billed request to be retried or a
    // successful answer to be lost. Never search for stale sessions by title.
    pub(super) async fn release(&mut self, interrupted: bool) {
        let Some(transport) = self.transport.as_ref() else {
            return;
        };
        let started = std::time::Instant::now();
        let cleanup = async {
            let route = format!("session/{}", transport.id);
            let workspace = self.dir.path().join("workspace");
            if interrupted && transport.last_reply.is_none() {
                let info = self.server.call(Method::GET, &route, &Value::Null).await?;
                ensure!(
                    transport.owns(&info, &workspace) && info["time"]["archived"].is_number(),
                    "unexpected transport owner"
                );
                self.server
                    .call(Method::POST, &format!("{route}/interrupt"), &Value::Null)
                    .await?;
                self.server
                    .call(
                        Method::POST,
                        &format!("experimental/{route}/wait"),
                        &Value::Null,
                    )
                    .await?;
            }
            // OpenCode deletes children recursively. A transport must be a leaf
            // in the same private workspace and still carry its exact marker.
            let child_query = format!("session?parentID={}&limit=1", transport.id);
            let (info, children) = tokio::try_join!(
                self.server.call(Method::GET, &route, &Value::Null),
                self.server.call(Method::GET, &child_query, &Value::Null)
            )?;
            ensure!(
                transport.removable(&info, &workspace, &children),
                "transport no longer private"
            );
            self.server
                .call(Method::DELETE, &route, &Value::Null)
                .await?;
            let check = self
                .server
                .http
                .get(format!("{}/{}", self.server.url, route))
                .basic_auth("opencode", Some(&self.server.password))
                .send()
                .await?;
            ensure!(
                check.status() == StatusCode::NOT_FOUND,
                "transport removal unconfirmed"
            );
            Ok::<_, anyhow::Error>(())
        };
        match timeout(Duration::from_secs(3), cleanup).await {
            Ok(Ok(())) => {
                self.retired_id = self.transport.take().map(|t| t.id);
                tracing::debug!(
                    interrupted,
                    cleanup_ms = started.elapsed().as_millis(),
                    "OpenCode temporary session released"
                );
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "OpenCode temporary session cleanup unconfirmed; dropping worker")
            }
            Err(_) => {
                tracing::warn!("OpenCode temporary session cleanup timed out; dropping worker")
            }
        }
    }

    async fn verify_plugin(&self) -> Result<()> {
        let root = self.dir.path();
        let dir = root.join("workspace").join(PLUGIN_PATH);
        // On a cold start the built-in model list can precede local plugin
        // registration. Never submit anything until setup and registration agree.
        let ready = async {
            loop {
                let plugins = self.server.at("plugin", &root.join("workspace")).await?;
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

    pub(super) async fn generate(
        &mut self,
        mut body: Value,
        output: &mut Output,
    ) -> Result<NativeReply> {
        let started = std::time::Instant::now();
        if self.steps == 0 {
            let (verified, child) = tokio::join!(self.verify_plugin(), self.identity());
            verified?;
            ensure!(
                self.account.is_none() || self.account == child,
                "OpenCode account changed during startup; retry"
            );
            self.account = child;
        } else {
            self.verify_plugin().await?;
        }
        self.steps += 1;
        // /prompt publishes deltas. Only the one-shot plugin input supplies
        // history, including on an existing run-scoped transport.
        let session = self.session_for_step().await?;
        let route = format!("session/{session}");
        let id = format!("futureos-{}", crate::utils::generate_id());
        body["kind"] = json!("context");
        body["model"] = self.model.clone();
        body["session"] = json!(session);
        // Only IDs from this transport, never from persisted host history.
        if let Some(transport) = &mut self.transport {
            if let Some(id) = &transport.last_reply {
                transport.prior_replies.push(id.clone());
                body["checkpoints"] = json!(transport.prior_replies);
            }
        }
        let files = body["files"].take();
        let input = self.dir.path().join(&id);
        let receipt = self.dir.path().join(format!("{id}.used"));
        let payload = serde_json::to_vec(&body)?;
        drop(body);
        // Both must succeed before the only billable POST. The event feed
        // does not consume the payload, so its handshake need not wait for I/O.
        let (written, response) =
            tokio::join!(tokio::fs::write(&input, payload), self.server.subscribe());
        written?;
        let mut response = response?;
        tracing::debug!(
            prepare_ms = started.elapsed().as_millis(),
            "OpenCode transport ready"
        );
        // Until this point cancellation concerns a completed previous step,
        // not an in-flight inference that needs an interrupt.
        if let Some(transport) = &mut self.transport {
            transport.last_reply = None;
        }
        self.server
            .call(
                Method::POST,
                &format!("{route}/prompt"),
                &json!({"text":id,"files":files}),
            )
            .await?;
        let wait = format!("experimental/{route}/wait");
        let guard = self.tools.as_object().is_some_and(|m| !m.is_empty());
        let mut stream = events::Stream::default();
        let complete = self.server.call(Method::POST, &wait, &Value::Null);
        tokio::pin!(complete);
        let mut decoder = crate::llm::sse::SseDecoder::default();
        // Race only reads, not downstream sends. Once counted as delivered,
        // a delta must not be cancelled when /wait wins under backpressure.
        loop {
            let chunk = tokio::select! {
                result=&mut complete=>{result?; break;}
                chunk=response.chunk()=>chunk,
            };
            let Ok(Some(bytes)) = chunk else {
                // A lost feed must not resubmit an already billed generation.
                complete.await?;
                break;
            };
            for frame in decoder.push(&bytes)? {
                let event: Value =
                    serde_json::from_str(&frame.data).context("invalid OpenCode event")?;
                let deltas = stream.push(&event, &session, &self.model, guard)?;
                if !deltas.is_empty() {
                    ensure!(receipt.is_file(), "missing provider isolation receipt");
                }
                for delta in deltas {
                    output.send(delta).await?;
                }
            }
        }
        ensure!(
            receipt.is_file() && !input.try_exists()?,
            "OpenCode did not confirm provider-only dispatch"
        );
        tokio::fs::remove_file(receipt).await?;
        let messages = self
            .server
            .call(
                Method::GET,
                &format!("{route}/message?limit=5"),
                &Value::Null,
            )
            .await?;
        let reply = native_reply(&self.model, current_step(&messages, &id)?)?;
        let NativeReply::Complete(data) = reply else {
            // Do not reconcile unconfirmed content or checkpoint this transport.
            for event in stream.end_prefix() {
                output.send(event).await?;
            }
            return Ok(reply);
        };
        let reconciled = match stream.finish(&data, guard) {
            Ok(events) => events,
            Err(error) => {
                // A rejected wrapper or inconsistent suffix still consumed tokens.
                output
                    .send(super::Event::Usage(super::protocol::usage(&data)?))
                    .await?;
                return Err(error);
            }
        };
        for event in reconciled {
            output.send(event).await?;
        }
        if let Some(transport) = &mut self.transport {
            transport.last_reply = data["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned);
        }
        Ok(NativeReply::Complete(data))
    }
}

async fn start_with_retry<T, F>(budget: Duration, mut start: impl FnMut() -> F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>>,
{
    match timeout(budget, start()).await {
        Ok(result) => result,
        Err(_) => {
            // The timed-out child is dropped with the startup future. No
            // prompt or session has been submitted on either connection.
            tracing::debug!("retrying OpenCode private server startup once");
            timeout(budget, start())
                .await
                .context("private server startup timed out")?
        }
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
        && plugin["source"]["path"]
            .as_str()
            .is_some_and(|p| same_directory(p, dir))
}

// Never forward arbitrary errors, request bodies, headers, account IDs or URLs.
// Free is a catalogue price, not a guarantee of access. Classify only signals
// actually present on this route, never infer account-wide exhaustion.
fn provider_diagnostic(error: &Value, http: Option<u16>) -> Option<String> {
    let kind = error["type"].as_str().unwrap_or_default();
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let (code, action) = match kind {
        "provider.go-active" => (
            "provider.go-active",
            "OpenCode Go is active; select a Go model explicitly",
        ),
        "provider.go-limit" => (
            "provider.go-limit",
            "Go plan allowance reached; wait or check your OpenCode Go plan",
        ),
        "provider.go-access" => (
            "provider.go-access",
            "check Go subscription and workspace access",
        ),
        "provider.budget-limit" => ("provider.budget-limit", "OpenCode workspace budget reached"),
        "provider.model-budget-limit" => (
            "provider.model-budget-limit",
            "OpenCode model budget reached",
        ),
        "provider.quota" => (
            "provider.quota",
            "check OpenCode usage allowance or balance",
        ),
        "provider.auth" => (
            "provider.auth",
            "model access refused; check your OpenCode account and plan",
        ),
        "provider.invalid-request" => (
            "provider.invalid-request",
            "provider rejected this request or model variant",
        ),
        "provider.rate-limit" => (
            "provider.rate-limit",
            "request rate limited; wait before retrying",
        ),
        _ if kind == "provider.free-limit" || message.contains("free usage limit") => {
            let action = if message.contains("opencode go is active") {
                "OpenCode Go is active; select a Go model explicitly"
            } else {
                "the public free route is not supported by this adapter; choose an OpenCode Go model"
            };
            ("provider.free-limit", action)
        }
        _ => return None,
    };
    let mut msg = format!("{code}: {action}");
    if let Some(status) = http
        .map(u64::from)
        .or_else(|| error["statusCode"].as_u64())
        .or_else(|| error["status"].as_u64())
        .filter(|s| (400..600).contains(s))
    {
        msg.push_str(&format!(" (HTTP {status})"));
    }
    // OpenCode 2.6.7 jitters free-tier retry-after intentionally. It is
    // not a reset time; do not lock models or schedule automatic retries.
    if !matches!(code, "provider.go-active" | "provider.free-limit") {
        let seconds = error["retryAfterMs"]
            .as_u64()
            .map(|ms| ms.div_ceil(1000))
            .or_else(|| error["retryAfterSeconds"].as_u64());
        if let Some(seconds) = seconds.filter(|s| (1..=45 * 86_400).contains(s)) {
            msg.push_str(&format!("; retry after {seconds}s"));
        }
    }
    Some(msg)
}

// v2 returns newest first. A previous assistant is never a fallback for
// an empty/failed step, even when the SSE connection closed before its start.
fn current_step<'a>(messages: &'a Value, id: &str) -> Result<&'a [Value]> {
    let rows = messages.as_array().context("missing messages")?;
    let boundary = rows
        .iter()
        .position(|m| m["type"] == "user")
        .context("missing OpenCode request marker")?;
    ensure!(
        rows[boundary]["text"] == id,
        "unexpected OpenCode request marker"
    );
    Ok(&rows[..boundary])
}

#[derive(Debug)]
pub(super) enum NativeReply {
    Complete(Value),
    Unfinished(FinishReason),
}

fn native_reply(model: &Value, messages: &[Value]) -> Result<NativeReply> {
    let interrupted = messages
        .iter()
        .find(|m| m["type"] == "idle")
        .is_some_and(|m| m["outcome"] == "interrupted");
    let unfinished = |interrupted| {
        Ok(NativeReply::Unfinished(if interrupted {
            FinishReason::Cancelled
        } else {
            FinishReason::Incomplete
        }))
    };
    let mut replies = messages.iter().filter(|m| m["type"] == "assistant");
    let Some(reply) = replies.next() else {
        return unfinished(interrupted);
    };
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
    if let Some(message) = provider_diagnostic(&reply["error"], None) {
        bail!("{message}")
    }
    if interrupted || reply["error"]["type"] == "aborted" {
        return unfinished(true);
    }
    if !reply["error"].is_null()
        || !matches!(
            reply["finish"].as_str(),
            Some("stop" | "tool-calls" | "length")
        )
    {
        return unfinished(false);
    }
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls = Vec::new();
    for item in reply["content"]
        .as_array()
        .context("missing assistant content")?
    {
        match item["type"].as_str() {
            Some("text") => text.push_str(item["text"].as_str().context("missing assistant text")?),
            Some("reasoning") => reasoning.push_str(item["text"].as_str().unwrap_or_default()),
            Some("tool") if reply["finish"] == "tool-calls" => calls.push(item),
            _ => bail!("unexpected OpenCode action"),
        }
    }
    Ok(NativeReply::Complete(
        json!({"id":reply["id"],"text":text,"reasoning":reasoning,"calls":calls,"finish":reply["finish"],"tokens":reply["tokens"],"cost":reply["cost"]}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plugin_paths_are_per_location_json_literals() {
        let root = Path::new(r#"space ' " C:\folder\子目录 ${variable}"#);
        let source = plugin_source(root).unwrap();
        assert!(source.contains(&format!(
            "const root = {}",
            serde_json::to_string(root).unwrap()
        )));
        assert!(!source.contains("__FUTUREOS_REQUEST_DIR__"));
        assert_ne!(source, plugin_source(Path::new("different")).unwrap());
    }

    #[test]
    fn transport_cleanup_never_targets_a_foreign_session_or_a_parent() {
        let work = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let owned = Transport::new(None);
        let info = json!({"id":owned.id,"title":"FutureOS","metadata":owned.metadata(),
            "location":{"directory":work.path()},"time":{"archived":123}});
        let empty = json!([]);
        assert!(owned.removable(&info, work.path(), &empty));
        let next = Transport::new(Some(owned.id.clone()));
        assert_eq!(owned.id, next.id);
        assert_ne!(owned.nonce, next.nonce);
        assert!(!next.owns(&info, work.path()));
        assert!(!next.removable(&info, work.path(), &empty));
        assert_ne!(owned.id, Transport::new(None).id);
        assert!(!owned.removable(&info, other.path(), &empty));
        for children in [Value::Null, json!({}), json!([{"id":"child"}])] {
            assert!(!owned.removable(&info, work.path(), &children));
        }
        for (field, value) in [
            ("id", json!("ses_other")),
            ("title", json!("resumed")),
            ("metadata", Transport::new(None).metadata()),
            ("time", json!({})),
            ("location", Value::Null),
            ("fork", json!({})),
            ("parentID", json!("ses_parent")),
        ] {
            let mut foreign = info.clone();
            foreign[field] = value;
            assert!(!owned.removable(&foreign, work.path(), &empty), "{field}");
        }
    }

    #[test]
    fn cache_key_follows_the_host_session_not_the_temporary_transport() {
        let model = json!({"providerID":"opencode-go","id":"demo","variant":"low"});
        let key = |s: &str, a: &str, m: &Value| {
            cache_hint(s, Some(a), m).unwrap()["key"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let first = key("host-id", "account-a", &model);
        assert!(!first.contains("host-id") && !first.contains("account-a") && first.len() <= 64);
        assert_eq!(first, key("host-id", "account-a", &model));
        assert_ne!(first, key("host-id", "account-b", &model));
        assert_ne!(first, key("other-id", "account-a", &model));
        for (field, value) in [
            ("providerID", "opencode"),
            ("id", "other"),
            ("variant", "high"),
        ] {
            let mut changed = model.clone();
            changed[field] = json!(value);
            assert_ne!(first, key("host-id", "account-a", &changed));
        }
        assert!(cache_hint("", Some("account-a"), &model).is_none());
        assert!(cache_hint("host-id", None, &model).is_none());
    }

    #[test]
    fn reusable_workers_require_one_unambiguous_account() {
        let item = json!({"type":"credential","id":"connection"});
        let meta = |rows: Value| json!([{"id":"opencode","connections":rows},{"id":"opencode-go","connections":[]}]);
        assert_eq!(
            identity(&meta(json!([item]))).as_deref(),
            Some("connection")
        );
        for rows in [
            json!([]),
            json!([item, item]),
            json!([{"type":"env"}]),
            json!([{"type":"credential","id":"connection","status":{"status":"needs_auth"}}]),
        ] {
            assert!(identity(&meta(rows)).is_none());
        }
    }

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
    fn a_continuation_never_consumes_a_previous_reply_or_usage() {
        let model = json!({"providerID":"opencode-go","id":"demo"});
        let old = json!({"type":"assistant","id":"old","model":model,"finish":"stop","content":[{"type":"text","text":"old answer"}],"tokens":{"input":800}});
        let new = json!({"type":"assistant","id":"new","model":model,"finish":"stop","content":[{"type":"text","text":"new answer"}],"tokens":{"input":50}});
        let marker = json!({"type":"user","text":"current"});
        let idle = json!({"type":"idle"});
        let read = |messages: Value| native_reply(&model, current_step(&messages, "current")?);
        let NativeReply::Complete(reply) = read(json!([idle, new, marker, idle, old])).unwrap()
        else {
            panic!("current response should be complete");
        };
        assert_eq!(reply["text"], "new answer");
        assert_eq!(reply["tokens"]["input"], 50);
        assert!(matches!(
            read(json!([idle, marker, {"type":"idle","outcome":"interrupted"}, old])).unwrap(),
            NativeReply::Unfinished(FinishReason::Incomplete)
        ));
        for messages in [
            json!([idle, new, old, marker]),
            json!([idle,new,{"type":"user","text":"foreign"},old,marker]),
            json!([idle, old]),
            Value::Null,
        ] {
            assert!(read(messages).is_err());
        }
    }

    #[test]
    fn only_the_exact_idle_tail_and_unchanged_policy_allow_continuation() {
        let mut transport = Transport::new(None);
        let tail = json!([{"type":"idle"},{"type":"assistant","id":"previous"}]);
        assert!(!transport.at_checkpoint(&tail));
        transport.last_reply = Some("previous".into());
        assert!(transport.at_checkpoint(&tail));
        for changed in [
            json!([]),
            json!([{"type":"user"},{"type":"assistant","id":"previous"}]),
            json!([{"type":"idle"},{"type":"assistant","id":"other"}]),
            json!([{"type":"idle"},{"type":"user","id":"previous"}]),
        ] {
            assert!(!transport.at_checkpoint(&changed));
        }
        let model = json!({"providerID":"opencode-go","id":"demo","variant":"high"});
        let deny = json!([{"action":"*","resource":"*","effect":"deny"}]);
        let mut info = json!({"model":model,"permissions":deny});
        assert!(same_policy(&info, &model, &deny));
        for key in ["providerID", "id", "variant"] {
            let mut changed = info.clone();
            changed["model"][key] = json!("changed");
            assert!(!same_policy(&changed, &model, &deny));
        }
        info["permissions"][0]["effect"] = json!("allow");
        assert!(!same_policy(&info, &model, &deny));
    }

    #[test]
    fn native_messages_are_bound_to_one_response_and_exact_model() {
        let model = json!({"id":"a-free","providerID":"opencode","variant":"low"});
        let mut reply = json!({"model":model,"type":"assistant","finish":"stop","content":[{"type":"reasoning","text":"hidden"},{"type":"text","text":"yes"}],"cost":0,"tokens":{"input":12}});
        let NativeReply::Complete(data) =
            native_reply(&model, &[json!({"type":"idle"}), reply.clone()]).unwrap()
        else {
            panic!("matching response should be complete");
        };
        assert_eq!(data["text"], "yes");
        assert_eq!(data["tokens"]["input"], 12);
        assert!(native_reply(&model, &[reply.clone(), reply.clone()]).is_err());
        for key in ["id", "providerID", "variant"] {
            let mut other = model.clone();
            other[key] = json!("other");
            assert!(native_reply(&other, std::slice::from_ref(&reply)).is_err());
        }
        reply["content"] = json!([{"type":"tool","name":"read"}]);
        assert!(native_reply(&model, std::slice::from_ref(&reply)).is_err());
        reply["error"] = json!({"type":"provider.auth","message":"do not echo"});
        let error = native_reply(&model, std::slice::from_ref(&reply))
            .unwrap_err()
            .to_string();
        assert!(error.contains("access refused") && !error.contains("do not echo"));
        reply["error"]["type"] = json!("provider.go-active");
        let error = native_reply(&model, std::slice::from_ref(&reply))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Go is active") && !error.contains("do not echo"));
    }
    #[test]
    fn confirmed_interrupt_does_not_publish_tools_or_guess_quota() {
        let model = json!({"providerID":"opencode-go","id":"demo"});
        let mut reply = json!({"type":"assistant","id":"step","model":model,
            "content":[{"type":"tool","name":"read"}],"finish":"tool-calls","error":{"type":"aborted"}});
        assert!(matches!(
            native_reply(&model, &[reply.clone()]).unwrap(),
            NativeReply::Unfinished(FinishReason::Cancelled)
        ));
        reply["error"] = Value::Null;
        let idle = json!({"type":"idle","outcome":"interrupted"});
        assert!(matches!(
            native_reply(&model, &[idle.clone(), reply.clone()]).unwrap(),
            NativeReply::Unfinished(FinishReason::Cancelled)
        ));
        assert!(matches!(
            native_reply(&model, std::slice::from_ref(&idle)).unwrap(),
            NativeReply::Unfinished(FinishReason::Cancelled)
        ));
        reply["finish"] = Value::Null;
        assert!(matches!(
            native_reply(&model, &[reply.clone()]).unwrap(),
            NativeReply::Unfinished(FinishReason::Incomplete)
        ));
        reply["error"] = json!({"type":"provider.auth","message":"private"});
        let error = native_reply(&model, &[idle, reply])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("access refused") && !error.contains("private"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn cold_start_retries_once_only_on_timeout() {
        let mut attempts = 0;
        let result = start_with_retry(Duration::from_millis(1), || {
            attempts += 1;
            let first = attempts == 1;
            async move {
                if first {
                    std::future::pending().await
                } else {
                    Ok("ready")
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(result, "ready");
        assert_eq!(attempts, 2);

        let mut attempts = 0;
        let error = start_with_retry::<(), _>(Duration::from_millis(1), || {
            attempts += 1;
            std::future::pending()
        })
        .await
        .unwrap_err();
        assert_eq!(attempts, 2);
        assert_eq!(error.to_string(), "private server startup timed out");

        let mut attempts = 0;
        let error = start_with_retry::<(), _>(Duration::from_secs(1), || {
            attempts += 1;
            async { bail!("private server did not require authentication") }
        })
        .await
        .unwrap_err();
        assert_eq!(attempts, 1);
        assert_eq!(
            error.to_string(),
            "private server did not require authentication"
        );
    }

    #[test]
    fn quota_diagnostics_are_route_specific_and_redacted() {
        let mut error = json!({"type":"provider.free-limit", "statusCode":429,"retryAfterSeconds":60,
            "message":"free usage limit; private", "headers":{"X":"private"},"accountID":"private"});
        let msg = provider_diagnostic(&error, None).unwrap();
        for part in ["provider.free-limit", "OpenCode Go model", "HTTP 429"] {
            assert!(msg.contains(part));
        }
        assert!(!msg.contains("private"));
        assert!(!msg.contains("60s"));
        error["retryAfterMs"] = json!(3_880_001);
        assert!(!provider_diagnostic(&error, None).unwrap().contains("3881"));
        error["message"] = json!("OpenCode Go is active. private");
        let msg = provider_diagnostic(&error, None).unwrap();
        assert!(msg.contains("Go is active") && !msg.contains("private"));
        assert!(provider_diagnostic(&json!({"message":"private"}), None).is_none());
        assert!(
            provider_diagnostic(&json!({"message":"Free usage limit: private"}), Some(429))
                .unwrap()
                .contains("HTTP 429")
        );
    }

    #[test]
    fn separate_quota_and_plan_errors_keep_real_retry_delays_only() {
        for kind in [
            "provider.rate-limit",
            "provider.go-limit",
            "provider.budget-limit",
            "provider.model-budget-limit",
            "provider.go-access",
            "provider.quota",
        ] {
            let mut err = json!({"type":kind,"retryAfterMs":61001,"retryAfterSeconds":3,"response":{"body":"private"}});
            let msg = provider_diagnostic(&err, None).unwrap();
            assert!(msg.starts_with(kind) && msg.contains("62s") && !msg.contains("private"));
            err["retryAfterMs"] = json!(u64::MAX);
            assert!(!provider_diagnostic(&err, None)
                .unwrap()
                .contains("retry after"));
            err["retryAfterMs"] = Value::Null;
            assert!(provider_diagnostic(&err, None).unwrap().contains("3s"));
        }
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
        assert!(model_ref(&target).is_err());
    }
}
