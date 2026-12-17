//! `future auth` — 1:1 port of cli/src/commands/auth.ts.
//!
//! login (device-code OAuth), status, credential, logout, plus the shared
//! auth.json helpers (loadAuthFile / writeAuthFile / getFutureAuthEntry)
//! used by account.ts and doctor.ts.

use crate::constants::{auth_file, FUTURE_AUTH_PROVIDER};
use crate::output::Output;
#[cfg(not(test))]
use crate::rpc::{grpc_addr, RunClient};
use crate::utils::platform::get_platform_url;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::time::Duration;

const TRANSIENT_RETRY_START: Duration = Duration::from_secs(2);
const TRANSIENT_RETRY_MAX: Duration = Duration::from_secs(15);
const SLOW_DOWN_STEP: Duration = Duration::from_secs(5);
const MALFORMED_RESPONSE_RETRY_LIMIT: usize = 3;

/// `DeviceCodeResponse` from auth.ts.
#[derive(Debug, Deserialize)]
struct DeviceCodeResponse {
    #[serde(default)]
    device_code: String,
    #[serde(default)]
    user_code: String,
    #[serde(default)]
    verification_uri: String,
    #[serde(default)]
    verification_uri_complete: String,
    #[serde(default)]
    expires_in: u64,
    #[serde(default)]
    interval: u64,
}

/// `DeviceTokenResponse` from auth.ts.
#[derive(Debug, Deserialize)]
struct DeviceTokenResponse {
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    #[allow(dead_code)]
    api_key_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    token_type: String,
}

/// `DeviceErrorResponse` from auth.ts.
#[derive(Debug, Deserialize)]
struct DeviceErrorResponse {
    #[serde(default)]
    error: String,
    #[serde(default)]
    message: String,
}

/// `FutureAuthEntry` from auth.ts — the sanitized `future` provider entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FutureAuthEntry {
    pub type_: Option<String>,
    pub key: Option<String>,
    pub base_url: Option<String>,
}

/// Where the device-code login talks to.
///
/// Deliberately the SAME chain every other command uses (explicit `--url` →
/// auth.json `future.base_url` → [`DEFAULT_PLATFORM_URL`]): login used to
/// hardcode the official domain whenever `--url` was absent, which ignored the
/// platform a self-hosted install had already been pointed at — and made a
/// test fixture that labels auth.json `http://127.0.0.1:...` reach the real
/// production platform, request a real device code and open a real browser.
///
/// See [`get_platform_url`](crate::utils::platform::get_platform_url) for the
/// exact rules (an empty override counts as absent, a trailing `/api` on the
/// stored base URL is stripped).
async fn resolve_login_platform_url(platform_url_override: Option<String>) -> String {
    get_platform_url(platform_url_override.as_deref()).await
}

/// `login(platformUrlOverride?)` — device-code OAuth flow.
///
/// Works with or without a running agent: when the agent is up the key is
/// saved through its sole-writer RPC (keeping live state consistent); when it
/// is down the key is written to `auth.json` directly and the agent picks it
/// up on its next start.
pub async fn login(platform_url_override: Option<String>, out: &Output) -> Result<(), String> {
    #[cfg(test)]
    let auth_data = load_auth_file().await?;
    #[cfg(not(test))]
    let auth_data = Value::Null;
    // `get_platform_url`: `--url` override, else auth.json's `future.base_url`,
    // else the official default.
    let platform_url = resolve_login_platform_url(platform_url_override).await;

    let client = http_client();
    // The platform records this on the key it issues, so the console can say
    // which machine a key belongs to. Best-effort: a login still works when no
    // identity can be resolved (the key is then recorded as creator-less).
    let (device_id, device_name) = future_host::device_identity::login_device();
    let device: DeviceCodeResponse = post(
        &client,
        &platform_url,
        "/client/v1/oauth/device/code",
        &json!({
            "client_name": "Future OS CLI",
            "device_id": device_id,
            "device_name": device_name,
        }),
    )
    .await?;

    // `device.verification_uri_complete || device.verification_uri`
    let verification_url = if !device.verification_uri_complete.is_empty() {
        device.verification_uri_complete.clone()
    } else {
        device.verification_uri.clone()
    };
    let opened = open_browser(&verification_url).await;
    out.log(if opened {
        "Opened Future Platform Console:"
    } else {
        "Open this URL in your browser:"
    });
    out.log(&format!("  {verification_url}"));
    out.log("");
    out.log("Sign in and authorize this device code:");
    out.log(&format!("  {}", device.user_code));
    out.log("");
    out.log("Waiting for authorization...");

    // Monotonic elapsed time cannot underflow when the wall clock changes.
    let started_at = std::time::Instant::now();
    let expires_after = Duration::from_secs(device.expires_in);
    started_at
        .checked_add(expires_after)
        .ok_or("Device authorization expiry is too large")?;
    let mut poll_interval = Duration::from_secs(device.interval);
    let mut next_poll_delay = poll_interval;
    let mut transient_retry_delay = TRANSIENT_RETRY_START;
    let mut malformed_response_count = 0;
    while started_at.elapsed() < expires_after {
        let remaining = expires_after.saturating_sub(started_at.elapsed());
        tokio::time::sleep(next_poll_delay.min(remaining)).await;
        if started_at.elapsed() >= expires_after {
            break;
        }
        let response = match try_fetch_post(
            &client,
            &format!("{platform_url}/client/v1/oauth/device/token"),
            &json!({ "device_code": device.device_code }),
        )
        .await
        {
            Ok(response) => response,
            Err(_) => {
                next_poll_delay = take_transient_retry_delay(&mut transient_retry_delay);
                continue;
            }
        };
        let status = response.status();
        if is_retryable_poll_status(status) {
            next_poll_delay = take_transient_retry_delay(&mut transient_retry_delay);
            continue;
        }
        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(error) if status.is_success() => {
                // Check successful responses before generic body/transport
                // categories: classification can differ across reqwest
                // versions, but every persistent malformed success is bounded.
                malformed_response_count += 1;
                if malformed_response_count < MALFORMED_RESPONSE_RETRY_LIMIT {
                    next_poll_delay = take_transient_retry_delay(&mut transient_retry_delay);
                    continue;
                }
                return Err(format!("Network error: {error}"));
            }
            Err(error) if is_retryable_poll_error(&error) => {
                next_poll_delay = take_transient_retry_delay(&mut transient_retry_delay);
                continue;
            }
            Err(error) => return Err(format!("Network error: {error}")),
        };

        if status.is_success() {
            // `response.ok` — token granted. A valid JSON body with the wrong
            // schema remains terminal: unlike malformed JSON, there is no safe
            // way to distinguish a temporary body from a permanent API change.
            let token: DeviceTokenResponse =
                serde_json::from_value(body).map_err(|e| format!("Network error: {e}"))?;
            if token.api_key.is_empty() {
                return Err("Authorization response contained an empty API key".into());
            }
            save_auth(&auth_data, &token, &platform_url, out).await?;
            out.log(&format!(
                "Saved Future API key to {}",
                auth_file_path().display()
            ));
            return Ok(());
        }

        // `error.error === "authorization_pending" || error.error === "slow_down"`
        let error: DeviceErrorResponse =
            serde_json::from_value(body).unwrap_or(DeviceErrorResponse {
                error: String::new(),
                message: String::new(),
            });
        if error.error == "authorization_pending" || error.error == "slow_down" {
            // `process.stdout.write(".")` — no trailing newline.
            out.write_out(".");
            transient_retry_delay = TRANSIENT_RETRY_START;
            malformed_response_count = 0;
            if error.error == "slow_down" {
                poll_interval = poll_interval.saturating_add(SLOW_DOWN_STEP);
            }
            next_poll_delay = poll_interval;
            continue;
        }
        return Err(error.message);
    }

    Err("Device authorization expired.".to_string())
}

/// `status(json)` — show login state.
///
/// Three states, because "not logged in" used to cover two different facts and
/// the difference decides what the reader should do: no entry at all (log in),
/// an entry whose `key` is gone (the credential was cleared — log in; this is
/// exactly the state the 2026-11-10 incident left behind), or a live
/// credential. `--json` reports the same three as one machine-readable object.
pub async fn status(json: bool, out: &Output) -> Result<(), String> {
    let auth_file_path = auth_file_path();
    let state: Result<Option<(String, String)>, String> = async {
        let auth_file = load_auth_file().await?;
        let Some(auth) = get_future_auth_entry(&auth_file) else {
            return Ok(None);
        };
        if auth.key.is_none() {
            return Ok(None);
        }
        // `auth.base_url ? auth.base_url.replace(/\/api\/?$/, "") : await getPlatformUrl()`
        let platform_url = match &auth.base_url {
            Some(base_url) => strip_api_suffix(base_url),
            None => get_platform_url(None).await,
        };
        Ok(Some((
            platform_url.clone(),
            format!("{platform_url}/api/v1"),
        )))
    }
    .await;

    // A `key`-less entry is a fourth case: the file exists and names the
    // provider, but holds no credential.
    let has_entry = load_auth_file()
        .await
        .ok()
        .map(|file| get_future_auth_entry(&file).is_some())
        .unwrap_or(false);
    let state = state.ok().flatten();

    if json {
        let document = match &state {
            Some((platform, api)) => json!({
                "loggedIn": true,
                "platform": platform,
                "api": api,
                "authFile": auth_file_path.display().to_string(),
            }),
            None => json!({
                "loggedIn": false,
                "reason": if has_entry { "credential-cleared" } else { "no-credential" },
                "authFile": auth_file_path.display().to_string(),
            }),
        };
        out.log(&serde_json::to_string_pretty(&document).expect("json serializes"));
        return Ok(());
    }

    match state {
        Some((platform, api)) => {
            out.log(&format!("Platform: {platform}"));
            out.log(&format!("API: {api}"));
        }
        None if has_entry => {
            // The entry survived but its key did not: say which file, and what
            // fixes it, instead of the ambiguous "Not logged in."
            out.log(&format!(
                "Not logged in: {} has a future entry with no credential.",
                auth_file_path.display()
            ));
            out.log("Run `future auth login` to sign in again.");
        }
        None => out.log("Not logged in."),
    }
    Ok(())
}

/// `credential({ json })` — output the API key + endpoint for scripting.
pub async fn credential(json: bool, out: &Output) -> Result<(), String> {
    let result: Result<(), String> = async {
        let auth_file = load_auth_file().await?;
        let auth = get_future_auth_entry(&auth_file);
        let Some(auth) = auth else {
            if json {
                out.log(&json!({ "error": "Not logged in." }).to_string());
            } else {
                out.log("Not logged in.");
            }
            return Ok(());
        };
        let Some(key) = auth.key else {
            if json {
                out.log(&json!({ "error": "Not logged in." }).to_string());
            } else {
                out.log("Not logged in.");
            }
            return Ok(());
        };
        let platform_url = match &auth.base_url {
            Some(base_url) => strip_api_suffix(base_url),
            None => get_platform_url(None).await,
        };
        let output = json!({
            "api_key": key,
            "endpoint": format!("{platform_url}/api/v1"),
        });
        out.log(&output.to_string());
        Ok(())
    }
    .await;
    match result {
        Ok(()) => Ok(()),
        Err(err) => {
            if json {
                out.log(&json!({ "error": err }).to_string());
            } else {
                out.log("Not logged in.");
            }
            Ok(())
        }
    }
}

/// `logout()` — remove the stored Future API key.
///
/// Same probe-and-fallback shape as [`login`]: when the agent is running the
/// key is cleared through its sole-writer RPC (keeping live state
/// consistent); when it is down the key is dropped from `auth.json`
/// directly.
pub async fn logout(out: &Output) -> Result<(), String> {
    #[cfg(not(test))]
    {
        let client = RunClient::new(&grpc_addr());
        if client.probe_agent().await.is_ok() {
            return logout_via_agent(&client, out).await;
        }
    }
    logout_via_file(out).await
}

/// Agent-online logout: verify the credential exists, then clear it through
/// the sole-writer RPC so the running agent's live state stays consistent.
#[cfg(not(test))]
async fn logout_via_agent(client: &RunClient, out: &Output) -> Result<(), String> {
    let providers = client
        .list_providers()
        .await
        .map_err(|error| format!("Future Agent did not list providers: {error}"))?;
    let logged_in = providers
        .get("builtin")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|provider| {
            provider.get("id").and_then(Value::as_str) == Some(FUTURE_AUTH_PROVIDER)
                && provider
                    .get("hasApiKey")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
        });
    if !logged_in {
        out.log("Not logged in.");
        return Ok(());
    }
    client
        .set_auth(future_rpc::proto::AuthUpdate {
            provider: FUTURE_AUTH_PROVIDER.to_string(),
            clear_key: true,
            ..Default::default()
        })
        .await
        .map_err(|error| format!("Future Agent did not clear the credential: {error}"))?;
    out.log("Removed Future API key through Future Agent.");
    Ok(())
}

/// File-based logout: drop `key` from the sanitized `future` entry (keeping
/// `type` / `base_url`), leaving every other provider untouched.
async fn logout_via_file(out: &Output) -> Result<(), String> {
    let auth_file = load_auth_file().await?;
    let current = get_future_auth_entry(&auth_file);

    let Some(current) = current.filter(|c| c.key.is_some()) else {
        out.log("Not logged in.");
        return Ok(());
    };
    // `const next = { ...current }; delete next.key;` — the sanitized
    // entry (type/key/base_url only) minus the key.
    let mut next = Map::new();
    if let Some(type_) = current.type_ {
        next.insert("type".to_string(), Value::String(type_));
    }
    if let Some(base_url) = current.base_url {
        next.insert("base_url".to_string(), Value::String(base_url));
    }
    let mut auth_file = auth_file;
    if let Some(obj) = auth_file.as_object_mut() {
        obj.insert(FUTURE_AUTH_PROVIDER.to_string(), Value::Object(next));
    }
    write_auth_file(&auth_file).await?;
    out.log(&format!(
        "Removed Future API key from {}",
        auth_file_path().display()
    ));
    out.log("Run `future auth login` to sign in again.");
    Ok(())
}

/// `auth.baseUrl.replace(/\/api\/?$/, "")` — strip a trailing `/api` or
/// `/api/` (nothing else, no trailing-slash trim).
pub fn strip_api_suffix(base_url: &str) -> String {
    base_url
        .strip_suffix("/api/")
        .or_else(|| base_url.strip_suffix("/api"))
        .unwrap_or(base_url)
        .to_string()
}

// ── HTTP helpers ──────────────────────────────────────────────────────────

fn is_retryable_poll_status(status: reqwest::StatusCode) -> bool {
    status == reqwest::StatusCode::REQUEST_TIMEOUT
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
}

fn is_retryable_poll_error(error: &reqwest::Error) -> bool {
    error.is_connect()
        || error.is_timeout()
        || error.is_request()
        || error.is_body()
        || error.is_redirect()
}

fn take_transient_retry_delay(delay: &mut Duration) -> Duration {
    let current = *delay;
    *delay = (*delay * 2).min(TRANSIENT_RETRY_MAX);
    current
}

/// Requests set an explicit timeout covering both headers and body.
fn http_client() -> reqwest::Client {
    crate::dns::client()
}

/// `tryFetch(url, init)` — network failures are wrapped in
/// `Network error: <msg>` (single-part form; reqwest exposes no separate
/// cause message like Node's fetch does).
async fn try_fetch_post(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
) -> Result<reqwest::Response, String> {
    match client
        .post(url)
        .timeout(std::time::Duration::from_secs(30))
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .send()
        .await
    {
        Ok(response) => Ok(response),
        Err(error) => Err(format!("Network error: {}", crate::dns::describe(&error))),
    }
}

/// `post<T>(apiUrl, path, body)` — throws `data.message ?? "Request failed
/// with {status}"` when the response is not ok.
async fn post<T: for<'de> Deserialize<'de>>(
    client: &reqwest::Client,
    api_url: &str,
    path: &str,
    body: &Value,
) -> Result<T, String> {
    let response = try_fetch_post(client, &format!("{api_url}{path}"), body).await?;
    let status = response.status();
    let data: Value = response
        .json()
        .await
        .map_err(|e| format!("Network error: {}", crate::dns::describe(&e)))?;
    let message = data
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_string);
    if !status.is_success() {
        return Err(message.unwrap_or_else(|| format!("Request failed with {}", status.as_u16())));
    }
    serde_json::from_value(data).map_err(|e| format!("Network error: {e}"))
}

// ── auth.json ─────────────────────────────────────────────────────────────

/// `~/.future/agent/auth.json` (resolved per call, see constants.rs).
fn auth_file_path() -> PathBuf {
    auth_file()
}

/// `loadAuthFile()` — ENOENT → `{}`; non-object JSON → error.
pub async fn load_auth_file() -> Result<Value, String> {
    match tokio::fs::read_to_string(auth_file_path()).await {
        Ok(contents) => match serde_json::from_str::<Value>(&contents) {
            Ok(value) if value.is_object() => Ok(value),
            Ok(_) => Err(format!(
                "{} must contain a JSON object.",
                auth_file_path().display()
            )),
            Err(e) => Err(e.to_string()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e.to_string()),
    }
}

/// `saveAuth(authFile, token, platformUrl)` — merge into the `future` entry
/// and write `auth.json` directly (mkdir -p, pretty JSON, 0600).
async fn save_auth_to_file(
    auth_file: &Value,
    token: &DeviceTokenResponse,
    platform_url: &str,
) -> Result<(), String> {
    let current = get_future_auth_entry(auth_file).unwrap_or_default();
    let mut next = Map::new();
    next.insert(
        "type".to_string(),
        Value::String(current.type_.unwrap_or_else(|| "api_key".to_string())),
    );
    next.insert("key".to_string(), Value::String(token.api_key.clone()));
    next.insert(
        "base_url".to_string(),
        Value::String(format!("{platform_url}/api")),
    );
    let mut auth_file = auth_file.clone();
    if let Some(obj) = auth_file.as_object_mut() {
        obj.insert(FUTURE_AUTH_PROVIDER.to_string(), Value::Object(next));
    }
    write_auth_file(&auth_file).await
}

#[cfg(test)]
async fn save_auth(
    auth_file: &Value,
    token: &DeviceTokenResponse,
    platform_url: &str,
    _out: &Output,
) -> Result<(), String> {
    save_auth_to_file(auth_file, token, platform_url).await
}

/// Save through the agent's sole-writer RPC when it is running (keeps the
/// live registry / credentials consistent and emits the provider-config
/// event); otherwise write `auth.json` directly — the agent loads it on its
/// next start and syncs the Future model list lazily from there.
#[cfg(not(test))]
async fn save_auth(
    _auth_file: &Value,
    token: &DeviceTokenResponse,
    platform_url: &str,
    out: &Output,
) -> Result<(), String> {
    let client = RunClient::new(&grpc_addr());
    if client.probe_agent().await.is_ok() {
        return client
            .set_auth(future_rpc::proto::AuthUpdate {
                provider: FUTURE_AUTH_PROVIDER.to_string(),
                key: token.api_key.clone(),
                base_url: format!("{platform_url}/api"),
                ..Default::default()
            })
            .await
            .map(|_| ())
            .map_err(|error| format!("Future Agent did not save the login credential: {error}"));
    }
    let auth_file = load_auth_file().await?;
    save_auth_to_file(&auth_file, token, platform_url).await?;
    out.log("Future Agent is not running — it will pick up the key when it starts.");
    Ok(())
}

/// `writeAuthFile(authFile)` — mkdir -p, write pretty JSON + newline, 0600.
async fn write_auth_file(auth_file: &Value) -> Result<(), String> {
    let path = auth_file_path();
    // Invariant: auth_file_path() is always `<home>/.future/agent/auth.json`.
    let parent = path.parent().expect("auth file path has a parent");
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| e.to_string())?;
    // Serializing plain JSON values is infallible.
    let contents = format!(
        "{}\n",
        serde_json::to_string_pretty(auth_file).expect("auth json serializes")
    );
    let mut opts = tokio::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        // tokio's OpenOptions has an inherent `mode` on unix.
        opts.mode(0o600);
    }
    let mut file = opts.open(&path).await.map_err(|e| e.to_string())?;
    tokio::io::AsyncWriteExt::write_all(&mut file, contents.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `getFutureAuthEntry(authFile)` — sanitized `future` provider entry.
pub fn get_future_auth_entry(auth_file: &Value) -> Option<FutureAuthEntry> {
    let value = auth_file.get(FUTURE_AUTH_PROVIDER)?;
    let obj = value.as_object()?;
    Some(FutureAuthEntry {
        type_: obj.get("type").and_then(Value::as_str).map(str::to_string),
        key: obj
            .get("key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
            .map(str::to_string),
        base_url: obj
            .get("base_url")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

// ── Misc ──────────────────────────────────────────────────────────────────

/// `openBrowser(url)` — spawn the platform opener detached with stdio
/// ignored; resolves true when the process spawned.
async fn open_browser(url: &str) -> bool {
    let (command, args) = opener_command(url);
    std::process::Command::new(command)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

/// The platform opener command. `#[cfg]` (not `cfg!`) so off-platform arms
/// are never compiled into this target.
#[cfg(target_os = "macos")]
fn opener_command(url: &str) -> (&'static str, Vec<String>) {
    ("open", vec![url.to_string()])
}

/// Windows opener: `cmd /c start "" <url>`.
#[cfg(windows)]
fn opener_command(url: &str) -> (&'static str, Vec<String>) {
    (
        "cmd",
        vec![
            "/c".to_string(),
            "start".to_string(),
            String::new(),
            url.to_string(),
        ],
    )
}

/// Linux/other opener: xdg-open.
#[cfg(not(any(target_os = "macos", windows)))]
fn opener_command(url: &str) -> (&'static str, Vec<String>) {
    ("xdg-open", vec![url.to_string()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::DEFAULT_PLATFORM_URL;
    use crate::output::Output;
    use crate::test_env::EnvGuard;

    async fn run(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let (out, cap) = Output::memory();
        let code = crate::dispatch(&args, &out).await;
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        let stderr = String::from_utf8(cap.err.lock().unwrap().clone()).unwrap();
        (code, stdout, stderr)
    }

    #[tokio::test]
    async fn status_not_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let (code, stdout, stderr) = run(&["auth", "status"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");
        assert_eq!(stderr, "");
    }

    #[tokio::test]
    async fn status_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "future": { "type": "api_key", "key": "k123", "base_url": "https://future-os.cn/api" }
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let (code, stdout, _) = run(&["auth", "status"]).await;
        assert_eq!(code, 0);
        assert_eq!(
            stdout,
            "Platform: https://future-os.cn\nAPI: https://future-os.cn/api/v1\n"
        );

        let (code, stdout, stderr) = run(&["auth", "status", "--json"]).await;
        assert_eq!(code, 0, "{stderr}");
        let document: Value = serde_json::from_str(&stdout).expect("one status document");
        assert_eq!(document["loggedIn"], true);
        assert_eq!(document["platform"], "https://future-os.cn");
        assert_eq!(document["api"], "https://future-os.cn/api/v1");
        assert!(
            document.get("auth_file").is_none(),
            "the JSON key should remain camelCase: {document}"
        );
        assert_eq!(
            document["authFile"],
            auth_file().display().to_string(),
            "{document}"
        );
    }

    #[tokio::test]
    async fn credential_variants() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();

        // Not logged in, plain.
        let (code, stdout, _) = run(&["auth", "credential"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");

        // Not logged in, --json.
        let (code, stdout, _) = run(&["auth", "credential", "--json"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "{\"error\":\"Not logged in.\"}\n");

        // Logged in (base_url without /api suffix).
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "future": { "key": "k456", "base_url": "https://example.com" }
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        let (code, stdout, _) = run(&["auth", "credential"]).await;
        assert_eq!(code, 0);
        assert_eq!(
            stdout,
            "{\"api_key\":\"k456\",\"endpoint\":\"https://example.com/api/v1\"}\n"
        );

        // Invalid auth.json (parse failure → outer Err), plain output.
        tokio::fs::write(&path, "{not json").await.unwrap();
        let (code, stdout, _) = run(&["auth", "credential"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");
        // Same, with --json.
        let (code, stdout, _) = run(&["auth", "credential", "--json"]).await;
        assert_eq!(code, 0);
        assert!(stdout.contains("\"error\""), "{stdout}");
    }

    #[tokio::test]
    async fn logout_without_any_future_entry_reports_not_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, r#"{"openai":{"key":"keep"}}"#)
            .await
            .unwrap();
        let (code, stdout, _) = run(&["auth", "logout"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");
        // The other provider's entry was left alone.
        let after: Value =
            serde_json::from_str(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap();
        assert_eq!(after["openai"]["key"], "keep");
    }

    #[tokio::test]
    async fn write_auth_file_failures() {
        let _guard = crate::test_env::lock_env().await;

        // HOME points at a regular FILE → create_dir_all(parent) fails.
        let tmp = tempfile::tempdir().unwrap();
        let file_home = tmp.path().join("home-file");
        tokio::fs::write(&file_home, "x").await.unwrap();
        let _env = EnvGuard::set(&[("HOME", file_home.as_os_str().to_os_string())]);
        let err = write_auth_file(&json!({})).await.unwrap_err();
        assert!(!err.is_empty());
        drop(_env);

        // auth.json exists as a DIRECTORY → the write fails.
        let _home = EnvGuard::temp_home();
        tokio::fs::create_dir_all(auth_file()).await.unwrap();
        let err = write_auth_file(&json!({})).await.unwrap_err();
        assert!(!err.is_empty());
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_device_code_bad_shape_errors() {
        // 200 with a type-incompatible body → the post() deserialize arm.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/oauth/device/code",
            200,
            "{\"device_code\": 42}",
        )])
        .await;
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1);
        assert!(stderr.contains("Network error"), "{stderr}");
    }

    #[tokio::test]
    async fn login_with_invalid_auth_file_propagates_load_error() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, "{not json").await.unwrap();
        let (code, _, _) = run(&["auth", "login", "--url", "http://127.0.0.1:1"]).await;
        assert_eq!(code, 1);
    }

    /// Read one HTTP request through the end of its body.
    ///
    /// A single `read` can return headers only; the device identity this test
    /// looks for lives in the JSON body, so wait for `content-length` bytes.
    #[cfg(not(windows))]
    async fn read_http_request(socket: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut data = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = match socket.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data);
            let Some(head_end) = text.find("\r\n\r\n") else {
                continue;
            };
            let length = text[..head_end]
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if data.len() >= head_end + 4 + length {
                break;
            }
        }
        String::from_utf8_lossy(&data).into_owned()
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_declares_this_device_to_the_platform() {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
        let seen = captured.clone();
        let server = tokio::spawn(async move {
            // First request: the device-code POST. Capture it and answer with
            // a valid code so login reaches the poll loop.
            let (mut socket, _) = listener.accept().await.unwrap();
            *seen.lock().await = read_http_request(&mut socket).await;
            let body = "{\"device_code\":\"dc\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"verification_uri_complete\":\"\",\"expires_in\":60,\"interval\":0}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
            // The first poll connection is dropped unread; the retry receives
            // a permanent denial so this test still ends after exercising the
            // initial transport failure.
            let (socket, _) = listener.accept().await.expect("poll connection");
            drop(socket);
            let (mut socket, _) = listener.accept().await.expect("retried poll connection");
            let _ = read_http_request(&mut socket).await;
            let body = "{\"error\":\"access_denied\",\"message\":\"stop test\"}";
            let response = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });

        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);
        let (code, _, _) = run(&["auth", "login", "--url", &format!("http://{addr}")]).await;
        assert_eq!(code, 1);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(4), server).await;

        let request = captured.lock().await.clone();
        assert!(
            request.contains("\"device_id\":\"desktop_"),
            "the installation id is declared: {request}"
        );
        assert!(
            request.contains("\"device_name\":\""),
            "a readable device name is declared: {request}"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_poll_failure_arms() {
        // Token poll returns a non-JSON body.
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "{\"device_code\":\"dc-1\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"verification_uri_complete\":\"\",\"expires_in\":60,\"interval\":0}",
            ),
            crate::test_server::HttpRoute::json("/client/v1/oauth/device/token", 200, "not json"),
        ])
        .await;
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);
        let (code, stdout, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1, "code={code} stdout={stdout:?} stderr={stderr:?}");
        assert!(stderr.contains("Network error"), "{stderr}");

        // Token poll returns JSON in the wrong shape.
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "{\"device_code\":\"dc-1\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"verification_uri_complete\":\"\",\"expires_in\":60,\"interval\":0}",
            ),
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/token",
                200,
                "{\"api_key\": 42}",
            ),
        ])
        .await;
        let (code, _, _) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1);

        // Token poll dies at the transport level (server drops the request).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            // First request: the device/code POST → a valid response.
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await;
            let body = "{\"device_code\":\"dc\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"verification_uri_complete\":\"\",\"expires_in\":60,\"interval\":0}";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.shutdown().await;
            // The first token poll is dropped unread. Its retry receives a
            // permanent denial, keeping this failure-path test bounded.
            let (socket, _) = listener.accept().await.expect("poll connection");
            drop(socket);
            let (mut socket, _) = listener.accept().await.expect("retried poll connection");
            let _ = socket.read(&mut buf).await;
            let body = "{\"error\":\"access_denied\",\"message\":\"stop test\"}";
            let response = format!(
                "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        });
        let (code, _, _) = run(&["auth", "login", "--url", &format!("http://{addr}")]).await;
        assert_eq!(code, 1);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(4), server).await;
    }

    #[tokio::test]
    async fn logout_entry_without_key_reports_not_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        // The future entry exists but has no key field.
        tokio::fs::write(&path, r#"{"future":{"type":"api_key"}}"#)
            .await
            .unwrap();
        let (code, stdout, _) = run(&["auth", "logout"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");
    }

    #[tokio::test]
    async fn logout_removes_key_and_reports_not_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(
            &path,
            serde_json::to_string_pretty(&json!({
                "openai": { "key": "keep-me" },
                "future": { "type": "api_key", "key": "drop-me", "base_url": "https://x/api" }
            }))
            .unwrap(),
        )
        .await
        .unwrap();

        let (code, stdout, _) = run(&["auth", "logout"]).await;
        assert_eq!(code, 0);
        // Logging out names the way back in: after this the next command anyone
        // runs is `auth login`, so the command says it.
        assert_eq!(
            stdout,
            format!(
                "Removed Future API key from {}\nRun `future auth login` to sign in again.\n",
                path.display()
            )
        );
        // Other providers untouched; future entry keeps type + base_url.
        let after: Value =
            serde_json::from_str(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap();
        assert_eq!(after["openai"]["key"], "keep-me");
        assert_eq!(after["future"]["key"], Value::Null);
        assert_eq!(after["future"]["type"], "api_key");
        assert_eq!(after["future"]["base_url"], "https://x/api");

        // Second logout: no key left.
        let (code, stdout, _) = run(&["auth", "logout"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");
    }

    #[tokio::test]
    async fn invalid_auth_file_reports_not_logged_in() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, "not json{").await.unwrap();
        let (code, stdout, _) = run(&["auth", "status"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");
    }

    #[test]
    fn retryable_poll_statuses_exclude_permanent_oauth_errors() {
        for status in [408, 429, 500, 502, 503] {
            assert!(
                is_retryable_poll_status(reqwest::StatusCode::from_u16(status).unwrap()),
                "HTTP {status} should be retryable"
            );
        }
        for status in [400, 401, 403, 404] {
            assert!(
                !is_retryable_poll_status(reqwest::StatusCode::from_u16(status).unwrap()),
                "HTTP {status} must remain terminal"
            );
        }
    }

    #[test]
    fn transient_poll_backoff_is_bounded() {
        let mut delay = TRANSIENT_RETRY_START;
        assert_eq!(
            take_transient_retry_delay(&mut delay),
            Duration::from_secs(2)
        );
        assert_eq!(
            take_transient_retry_delay(&mut delay),
            Duration::from_secs(4)
        );
        assert_eq!(
            take_transient_retry_delay(&mut delay),
            Duration::from_secs(8)
        );
        assert_eq!(
            take_transient_retry_delay(&mut delay),
            Duration::from_secs(15)
        );
        assert_eq!(
            take_transient_retry_delay(&mut delay),
            Duration::from_secs(15)
        );
    }

    #[tokio::test]
    async fn strip_api_suffix_behavior() {
        assert_eq!(strip_api_suffix("https://x/api"), "https://x");
        assert_eq!(strip_api_suffix("https://x/api/"), "https://x");
        assert_eq!(strip_api_suffix("https://x"), "https://x");
        assert_eq!(strip_api_suffix("https://x/apix"), "https://x/apix");
    }

    #[tokio::test]
    async fn auth_file_permissions_are_0600() {
        #[cfg(unix)]
        {
            let _guard = crate::test_env::lock_env().await;
            let _home = EnvGuard::temp_home();
            let path = auth_file();
            let auth = json!({ "future": { "key": "k" } });
            // Write through the private helper path directly.
            write_auth_file(&auth).await.unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mode = tokio::fs::metadata(&path)
                .await
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[tokio::test]
    async fn get_future_auth_entry_edge_cases() {
        assert!(get_future_auth_entry(&json!({"future":{"key":""}}))
            .unwrap()
            .key
            .is_none());
        assert!(get_future_auth_entry(&json!({})).is_none());
        assert!(get_future_auth_entry(&json!({ "future": 5 })).is_none());
        assert!(get_future_auth_entry(&json!({ "future": null })).is_none());
        let entry = get_future_auth_entry(&json!({
            "future": { "key": "k", "type": 7, "base_url": ["x"] }
        }))
        .unwrap();
        // Non-string fields are dropped.
        assert_eq!(entry.key.as_deref(), Some("k"));
        assert_eq!(entry.type_, None);
        assert_eq!(entry.base_url, None);
    }

    // ── Device-code login flow (HTTP mock) ─────────────────────────
    //
    // All login tests manipulate PATH so the browser opener is a fake (or
    // missing) binary — never a real browser. Unix-only: on Windows the
    // opener is `cmd /c start`, which CreateProcess finds in System32 even
    // with an empty PATH (and would really open a browser).

    /// A temp dir holding a fake `open`/`xdg-open` that exits 0.
    #[cfg(not(windows))]
    fn fake_opener_dir() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["open", "xdg-open"] {
            let bin = dir.path().join(name);
            std::fs::write(&bin, "#!/bin/sh\nexit 0\n").expect("write");
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        dir
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_rejects_extreme_expiry_and_empty_granted_key() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);
        for (expires, expected) in [(u64::MAX, "expiry is too large"), (60, "empty API key")] {
            let device = json!({"device_code":"d","user_code":"U","verification_uri":"https://example.invalid","expires_in":expires,"interval":0}).to_string();
            let base = crate::test_server::spawn_http(vec![
                crate::test_server::HttpRoute::json("/client/v1/oauth/device/code", 200, &device),
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/token",
                    200,
                    r#"{"api_key":""}"#,
                ),
            ])
            .await;
            let (out, _) = Output::memory();
            assert!(login(Some(base), &out)
                .await
                .unwrap_err()
                .contains(expected));
            assert!(
                !auth_file().exists(),
                "failed authorization must not create credentials"
            );
        }
    }

    #[tokio::test]
    async fn auth_request_timeout_includes_response_body() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            // Finish receiving the POST before replying; an unsolicited early
            // response can fail the send instead of exercising the body timeout.
            let mut request = BufReader::new(&mut socket);
            loop {
                let mut line = String::new();
                assert!(request.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = [0u8; 2];
            request.read_exact(&mut body).await.unwrap();
            assert_eq!(&body, b"{}");
            drop(request);
            // The head promises 1000 bytes and the body is one byte: the answer
            // this mock stands in for is a *response that never completes, which
            // is what the timeout has to cover. The release (not an abort) ends
            // the task, so its own closing lines execute too.
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n{")
                .await
                .unwrap();
            let _ = released.await;
        });
        let response = try_fetch_post(
            &http_client(),
            &format!("http://{address}/auth"),
            &json!({}),
        )
        .await
        .unwrap();
        let result =
            tokio::time::timeout(std::time::Duration::from_secs(35), response.bytes()).await;
        release
            .send(())
            .expect("the mock is still holding the body");
        server.await.expect("the mock must run to its own end");
        assert!(result.expect("request timeout must cover body").is_err());
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn malformed_success_responses_stop_after_retry_limit() {
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let base = crate::test_server::spawn_http_recording(
            vec![
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/code",
                    200,
                    "{\"device_code\":\"dc-malformed\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"expires_in\":15,\"interval\":0}",
                ),
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/token",
                    200,
                    "not json",
                ),
            ],
            Some(requests.clone()),
        )
        .await;
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);

        let started = std::time::Instant::now();
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        let elapsed = started.elapsed();
        assert_eq!(code, 1);
        let requests = requests.lock().unwrap();
        let poll_count = requests
            .iter()
            .filter(|request| request.starts_with("POST /client/v1/oauth/device/token "))
            .count();
        assert_eq!(
            poll_count, MALFORMED_RESPONSE_RETRY_LIMIT,
            "persistent malformed responses must stop before expiry; elapsed: {elapsed:?}, stderr: {stderr}"
        );
        assert!(
            elapsed < Duration::from_secs(12),
            "the retry limit must win before the 15-second device expiry: {elapsed:?}"
        );
        assert!(stderr.contains("Network error"), "{stderr}");
        assert!(!stderr.contains("expired"), "{stderr}");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn transient_poll_errors_retry_until_authorized() {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let polls = std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let seen = polls.clone();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut socket).await;
            let body = "{\"device_code\":\"dc-retry\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"expires_in\":60,\"interval\":0}";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();

            // A response lost at the transport layer must not consume the
            // device code or terminate the login attempt.
            let (mut socket, _) = listener.accept().await.unwrap();
            seen.lock().await.push(read_http_request(&mut socket).await);
            drop(socket);

            for (status, body) in [
                (200, "not json"),
                (400, "{\"error\":\"authorization_pending\"}"),
                (200, "{\"api_key\":\"sk-after-retry\"}"),
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                seen.lock().await.push(read_http_request(&mut socket).await);
                let response = format!(
                    "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(), body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });

        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);
        let (code, _, stderr) = run(&["auth", "login", "--url", &format!("http://{addr}")]).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        server.await.unwrap();

        let polls = polls.lock().await;
        assert_eq!(
            polls.len(),
            4,
            "transport, malformed and pending retries: {polls:?}"
        );
        assert!(
            polls
                .iter()
                .all(|request| request.contains("\"device_code\":\"dc-retry\"")),
            "every retry must reuse the original device code: {polls:?}"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_retryable_poll_status_keeps_the_same_device_authorization_alive() {
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "{\"device_code\":\"dc-503\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"expires_in\":30,\"interval\":0}",
            ),
            crate::test_server::HttpRoute::sequence(
                "/client/v1/oauth/device/token",
                vec![
                    (503, "{\"error\":\"temporarily unavailable\"}"),
                    (200, "{\"api_key\":\"sk-after-503\"}"),
                ],
            ),
        ])
        .await;
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);

        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 0, "a 503 followed by a grant must succeed: {stderr}");
        let auth = load_auth_file().await.expect("saved auth");
        assert_eq!(
            get_future_auth_entry(&auth).and_then(|entry| entry.key),
            Some("sk-after-503".to_string())
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn slow_down_increases_poll_delay() {
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "{\"device_code\":\"dc-slow\",\"user_code\":\"U\",\"verification_uri\":\"https://x\",\"expires_in\":30,\"interval\":0}",
            ),
            crate::test_server::HttpRoute::sequence(
                "/client/v1/oauth/device/token",
                vec![
                    (400, "{\"error\":\"slow_down\"}"),
                    (200, "{\"api_key\":\"sk-after-slow-down\"}"),
                ],
            ),
        ])
        .await;
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);

        let started = std::time::Instant::now();
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        let elapsed = started.elapsed();
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            elapsed >= std::time::Duration::from_millis(4_900),
            "slow_down must add five seconds before the next poll, elapsed: {elapsed:?}"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_success_after_pending_poll() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        // Pre-existing entry with a custom type — save_auth preserves it.
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(
            &path,
            "{\"future\": {\"type\": \"oauth\"}, \"openai\": {\"key\": \"keep\"}}",
        )
        .await
        .unwrap();

        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "{\"device_code\":\"dc-1\",\"user_code\":\"ABCD-EFGH\",\"verification_uri\":\"https://x/verify\",\"verification_uri_complete\":\"https://x/verify?c=1\",\"expires_in\":60,\"interval\":0}",
            ),
            crate::test_server::HttpRoute::sequence(
                "/client/v1/oauth/device/token",
                vec![
                    (400, "{\"error\":\"authorization_pending\"}"),
                    (400, "{\"error\":\"authorization_pending\"}"),
                    (200, "{\"api_key\":\"sk-new\",\"api_key_id\":\"id1\",\"token_type\":\"bearer\"}"),
                ],
            ),
        ])
        .await;
        let opener = fake_opener_dir();
        let _env = EnvGuard::set(&[("PATH", opener.path().as_os_str().to_os_string())]);

        let (code, stdout, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert!(
            stdout.contains("Opened Future Platform Console:"),
            "stdout: {stdout}"
        );
        assert!(
            stdout.contains("  https://x/verify?c=1\n"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("  ABCD-EFGH"), "stdout: {stdout}");
        assert!(
            stdout.contains("Waiting for authorization..."),
            "stdout: {stdout}"
        );
        // Two pending polls printed dots before the grant.
        assert!(stdout.contains(".."), "stdout: {stdout}");
        assert!(
            stdout.contains("Saved Future API key to"),
            "stdout: {stdout}"
        );

        let saved: Value =
            serde_json::from_str(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap();
        assert_eq!(saved["future"]["key"], "sk-new");
        assert_eq!(saved["future"]["type"], "oauth");
        assert_eq!(saved["future"]["base_url"], format!("{base}/api"));
        assert_eq!(saved["openai"]["key"], "keep");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_browser_open_failure_and_plain_verification_uri() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "{\"device_code\":\"dc-1\",\"user_code\":\"WXYZ\",\"verification_uri\":\"https://x/verify\",\"expires_in\":60,\"interval\":0}",
            ),
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/token",
                200,
                "{\"api_key\":\"sk-2\"}",
            ),
        ])
        .await;
        // Empty PATH → no opener binary → manual-open message.
        let empty = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[("PATH", empty.path().as_os_str().to_os_string())]);
        let (code, stdout, _) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 0);
        assert!(
            stdout.contains("Open this URL in your browser:"),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("  https://x/verify\n"), "stdout: {stdout}");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_expired_device_code() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/oauth/device/code",
            200,
            "{\"device_code\":\"dc-1\",\"user_code\":\"WXYZ\",\"verification_uri\":\"https://x/verify\",\"expires_in\":0,\"interval\":0}",
        )])
        .await;
        let empty = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[("PATH", empty.path().as_os_str().to_os_string())]);
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1);
        assert_eq!(stderr, "Device authorization expired.\n");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_device_code_deadline_break_stops_before_polling() {
        // `expires_in: 1` with `interval: 1` is the only shape that reaches the
        // poll loop's "the deadline passed while sleeping" break: the loop body
        // runs, the sleep eats the whole expiry, and the token endpoint must
        // then NOT be polled (there is no route for it, so a poll would fail
        // with a transport message instead of the expiry one).
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/oauth/device/code",
            200,
            "{\"device_code\":\"dc-1\",\"user_code\":\"WXYZ\",\"verification_uri\":\"https://x/verify\",\"expires_in\":1,\"interval\":1}",
        )])
        .await;
        let empty = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[("PATH", empty.path().as_os_str().to_os_string())]);
        let started = std::time::Instant::now();
        let (code, stdout, stderr) = run(&["auth", "login", "--url", &base]).await;
        let elapsed = started.elapsed();
        assert_eq!(code, 1, "stdout: {stdout}");
        assert_eq!(stderr, "Device authorization expired.\n");
        assert!(
            elapsed >= std::time::Duration::from_millis(900),
            "the one-second interval was slept, not skipped: {elapsed:?}"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_device_code_post_error_variants() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let empty = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[("PATH", empty.path().as_os_str().to_os_string())]);
        // message field.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/oauth/device/code",
            500,
            "{\"message\":\"broken server\"}",
        )])
        .await;
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1);
        assert_eq!(stderr, "broken server\n");
        // No message → status fallback.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/oauth/device/code",
            500,
            "{}",
        )])
        .await;
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1);
        assert_eq!(stderr, "Request failed with 500\n");
        // Non-JSON body → Network error.
        let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
            "/client/v1/oauth/device/code",
            200,
            "not json",
        )])
        .await;
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1);
        assert!(stderr.contains("Network error"), "stderr: {stderr}");
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_token_error_other_than_pending() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let base = crate::test_server::spawn_http(vec![
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "{\"device_code\":\"dc-1\",\"user_code\":\"WXYZ\",\"verification_uri\":\"https://x/verify\",\"expires_in\":60,\"interval\":0}",
            ),
            crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/token",
                403,
                "{\"error\":\"access_denied\",\"message\":\"Denied by user\"}",
            ),
        ])
        .await;
        let empty = tempfile::tempdir().expect("tempdir");
        let _env = EnvGuard::set(&[("PATH", empty.path().as_os_str().to_os_string())]);
        let (code, _, stderr) = run(&["auth", "login", "--url", &base]).await;
        assert_eq!(code, 1);
        assert_eq!(stderr, "Denied by user\n");
    }

    #[cfg(windows)]
    mod windows_device_code_flow {
        //! The device-code flow on Windows.
        //!
        //! The unix login tests above fake the browser opener by emptying
        //! `PATH`. That cannot work here: the Windows opener is
        //! `cmd /c start`, which `CreateProcess` finds in System32 even with an
        //! empty `PATH`, so those tests are `cfg(not(windows))` and a real
        //! browser window would open.
        //!
        //! Instead the *request* is made unspawnable: Windows refuses a command
        //! line longer than ~32 KiB with "The filename or extension is too
        //! long", so a device-code response carrying a 40 000-character
        //! verification URL makes `open_browser` fail deterministically, with
        //! no browser and no other side effect. That is exactly the
        //! "Open this URL in your browser:" arm the unix tests reach, so the
        //! rest of `login` — polling, the pending dots, `save_auth`, the
        //! expiry guard and every error arm — runs identically here.
        use super::*;

        /// Long enough that Windows cannot build the opener's command line
        /// (the limit is ~32 767 characters).
        const UNSPAWNABLE_URL_LEN: usize = 40_000;

        fn unspawnable_url(prefix: &str) -> String {
            format!("{prefix}{}", "x".repeat(UNSPAWNABLE_URL_LEN))
        }

        /// A temp HOME holding `auth.json` with `body`, with `HOME` and
        /// `USERPROFILE` pointed at it for as long as the guard lives.
        ///
        /// Without the redirect `auth_file()` resolves to the real user's
        /// `~/.future/agent/auth.json`: nextest runs each test in its own
        /// process, so the in-process env lock does not serialize these tests,
        /// and their `write` truncations race with each other's `login()`
        /// reading the file.
        struct SeededHome {
            _env: EnvGuard,
            _dir: tempfile::TempDir,
        }

        async fn seeded_home(body: &str) -> SeededHome {
            let dir = tempfile::tempdir().expect("tempdir");
            let env = EnvGuard::set(&[
                ("HOME", dir.path().as_os_str().to_owned()),
                ("USERPROFILE", dir.path().as_os_str().to_owned()),
            ]);
            let path = auth_file();
            tokio::fs::create_dir_all(path.parent().expect("parent"))
                .await
                .expect("mkdir");
            tokio::fs::write(&path, body)
                .await
                .expect("write auth.json");
            SeededHome {
                _env: env,
                _dir: dir,
            }
        }

        /// The happy path: the granted key is saved into the existing entry
        /// (preserving its `type` and every other provider), the pending polls
        /// print a dot each, and the browser-open failure is reported as the
        /// plain URL instead of an error.
        #[tokio::test]
        async fn a_granted_key_is_saved_and_pending_polls_are_reported() {
            let _guard = crate::test_env::lock_env().await;
            let dir = tempfile::tempdir().expect("tempdir");
            let _env = EnvGuard::set(&[
                ("HOME", dir.path().as_os_str().to_owned()),
                ("USERPROFILE", dir.path().as_os_str().to_owned()),
            ]);
            let path = auth_file();
            tokio::fs::create_dir_all(path.parent().expect("parent"))
                .await
                .expect("mkdir");
            tokio::fs::write(
                &path,
                r#"{"future":{"type":"oauth"},"openai":{"key":"keep"}}"#,
            )
            .await
            .expect("write");

            let complete = unspawnable_url("https://x/verify?c=");
            let device = format!(
                r#"{{"device_code":"dc-1","user_code":"ABCD-EFGH","verification_uri":"https://x/verify","verification_uri_complete":"{complete}","expires_in":60,"interval":0}}"#
            );
            let base = crate::test_server::spawn_http(vec![
                crate::test_server::HttpRoute::json("/client/v1/oauth/device/code", 200, &device),
                crate::test_server::HttpRoute::sequence(
                    "/client/v1/oauth/device/token",
                    vec![
                        (400, r#"{"error":"authorization_pending"}"#),
                        (400, r#"{"error":"authorization_pending"}"#),
                        (
                            200,
                            r#"{"api_key":"sk-new","api_key_id":"id1","token_type":"bearer"}"#,
                        ),
                    ],
                ),
            ])
            .await;

            let (out, cap) = Output::memory();
            login(Some(base.clone()), &out)
                .await
                .expect("login succeeds");
            let stdout = String::from_utf8(cap.out.lock().expect("out").clone()).expect("utf8");
            assert!(
                stdout.contains("Open this URL in your browser:"),
                "the spawn failed, so the URL is printed: {}",
                &stdout[..stdout.len().min(200)]
            );
            assert!(stdout.contains(&complete), "the complete URI is preferred");
            assert!(stdout.contains("  ABCD-EFGH"), "the user code is shown");
            assert!(stdout.contains("Waiting for authorization..."));
            assert!(stdout.contains(".."), "one dot per pending poll: {stdout}");
            assert!(stdout.contains("Saved Future API key to"), "{stdout}");

            let saved: Value =
                serde_json::from_str(&tokio::fs::read_to_string(&path).await.expect("read"))
                    .expect("json");
            assert_eq!(saved["future"]["key"], "sk-new");
            assert_eq!(saved["future"]["type"], "oauth", "the existing type wins");
            assert_eq!(saved["future"]["base_url"], format!("{base}/api"));
            assert_eq!(saved["openai"]["key"], "keep", "other providers survive");
        }

        /// With no `verification_uri_complete` the plain `verification_uri` is
        /// the one printed — the other side of that choice.
        #[tokio::test]
        async fn an_empty_complete_uri_falls_back_to_the_plain_one() {
            let _guard = crate::test_env::lock_env().await;
            let _home = seeded_home(r#"{"future":{"key":"old"}}"#).await;
            let plain = unspawnable_url("https://x/plain?");
            let device = format!(
                r#"{{"device_code":"dc-2","user_code":"WXYZ","verification_uri":"{plain}","verification_uri_complete":"","expires_in":60,"interval":0}}"#
            );
            let base = crate::test_server::spawn_http(vec![
                crate::test_server::HttpRoute::json("/client/v1/oauth/device/code", 200, &device),
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/token",
                    200,
                    r#"{"api_key":"sk-plain"}"#,
                ),
            ])
            .await;

            let (out, cap) = Output::memory();
            login(Some(base), &out).await.expect("login succeeds");
            let stdout = String::from_utf8(cap.out.lock().expect("out").clone()).expect("utf8");
            assert!(stdout.contains(&plain), "the plain URI is printed");
            assert!(stdout.contains("  WXYZ"));
        }

        /// The expiry guard: an `expires_in` that cannot be added to `now` is
        /// refused before polling, and a zero expiry ends the loop with the
        /// expiry error rather than polling once.
        #[tokio::test]
        async fn expiry_guards_are_enforced_before_polling() {
            let _guard = crate::test_env::lock_env().await;
            let _home = seeded_home(r#"{"future":{"key":"old"}}"#).await;
            let huge = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                r#"{"device_code":"d","user_code":"U","verification_uri":"https://x/v","expires_in":18446744073709551615,"interval":0}"#,
            )])
            .await;
            let (out, _cap) = Output::memory();
            let err = login(Some(huge), &out)
                .await
                .expect_err("an unrepresentable expiry is refused");
            assert!(err.contains("expiry is too large"), "{err}");

            // expires_in = 0 → the loop body never runs.
            let expired = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                r#"{"device_code":"d","user_code":"U","verification_uri":"https://x/v","expires_in":0,"interval":0}"#,
            )])
            .await;
            let (out, _cap) = Output::memory();
            let err = login(Some(expired), &out)
                .await
                .expect_err("a zero expiry expires");
            assert_eq!(err, "Device authorization expired.");
        }

        /// Every failure of the two HTTP calls is reported with the server's
        /// own words: a `message` field, a bare status, a non-JSON body, a
        /// granted-but-empty key, and a token error that is neither
        /// `authorization_pending` nor `slow_down`.
        #[tokio::test]
        async fn http_and_grant_failures_are_reported() {
            let _guard = crate::test_env::lock_env().await;
            let _home = seeded_home(r#"{"future":{"key":"old"}}"#).await;

            // device/code: message field, then the status fallback, then a
            // non-JSON body.
            for (body, expect) in [
                (r#"{"message":"broken server"}"#, "broken server"),
                ("{}", "Request failed with 500"),
            ] {
                let base =
                    crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
                        "/client/v1/oauth/device/code",
                        500,
                        body,
                    )])
                    .await;
                let (out, _cap) = Output::memory();
                let err = login(Some(base), &out).await.expect_err("500 fails");
                assert_eq!(err, expect, "body={body}");
            }
            let base = crate::test_server::spawn_http(vec![crate::test_server::HttpRoute::json(
                "/client/v1/oauth/device/code",
                200,
                "not json",
            )])
            .await;
            let (out, _cap) = Output::memory();
            let err = login(Some(base), &out).await.expect_err("bad JSON fails");
            assert!(err.contains("Network error"), "{err}");

            // A granted key that is empty is refused, not saved.
            let empty_key = crate::test_server::spawn_http(vec![
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/code",
                    200,
                    r#"{"device_code":"d","user_code":"U","verification_uri":"https://x/v","expires_in":60,"interval":0}"#,
                ),
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/token",
                    200,
                    r#"{"api_key":""}"#,
                ),
            ])
            .await;
            let (out, _cap) = Output::memory();
            let err = login(Some(empty_key), &out)
                .await
                .expect_err("an empty key is not a login");
            assert!(err.contains("empty API key"), "{err}");

            // A terminal token error is the server's message.
            let denied = crate::test_server::spawn_http(vec![
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/code",
                    200,
                    r#"{"device_code":"d","user_code":"U","verification_uri":"https://x/v","expires_in":60,"interval":0}"#,
                ),
                crate::test_server::HttpRoute::json(
                    "/client/v1/oauth/device/token",
                    403,
                    r#"{"error":"access_denied","message":"Denied by user"}"#,
                ),
            ])
            .await;
            let (out, _cap) = Output::memory();
            let err = login(Some(denied), &out)
                .await
                .expect_err("a denial is terminal");
            assert_eq!(err, "Denied by user");
        }

        /// `open_browser` reports whether the opener could be started, and the
        /// Windows opener is `cmd /c start "" <url>` — the empty argument is
        /// the window title `start` would otherwise consume the URL for.
        #[test]
        fn the_windows_opener_command_shape_is_exact() {
            let (command, args) = opener_command("https://x/v");
            assert_eq!(command, "cmd");
            assert_eq!(args, vec!["/c", "start", "", "https://x/v"]);

            // A URL too long for a Windows command line cannot be spawned at
            // all, which is the property these tests rely on.
            let long = unspawnable_url("https://x/");
            assert!(
                !futures_util_block_on(open_browser(&long)),
                "40k chars cannot spawn"
            );
        }

        /// Minimal executor for the one `open_browser` call in a plain `#[test]`
        /// (it takes no runtime of its own — it just spawns a process).
        fn futures_util_block_on(future: impl std::future::Future<Output = bool>) -> bool {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(future)
        }
    }

    #[tokio::test]
    async fn status_and_credential_remaining_variants() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();

        // Logged in WITHOUT base_url → default platform URL fallback.
        tokio::fs::write(&path, "{\"future\": {\"key\": \"k\"}}")
            .await
            .unwrap();
        let (code, stdout, _) = run(&["auth", "status"]).await;
        assert_eq!(code, 0);
        assert_eq!(
            stdout,
            format!("Platform: {DEFAULT_PLATFORM_URL}\nAPI: {DEFAULT_PLATFORM_URL}/api/v1\n")
        );

        // Entry present but key missing is its own state — the one the
        // 2026-11-10 incident left behind — and it names the file and the fix
        // instead of the ambiguous "Not logged in."
        tokio::fs::write(&path, "{\"future\": {\"type\": \"api_key\"}}")
            .await
            .unwrap();
        let (code, stdout, _) = run(&["auth", "status"]).await;
        assert_eq!(code, 0);
        assert_eq!(
            stdout,
            format!(
                "Not logged in: {} has a future entry with no credential.\nRun `future auth login` to sign in again.\n",
                path.display()
            )
        );
        // The machine-readable form says which of the two states it is.
        let (code, stdout, _) = run(&["auth", "status", "--json"]).await;
        assert_eq!(code, 0);
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(document["loggedIn"], serde_json::json!(false));
        assert_eq!(document["reason"], "credential-cleared");
        let (code, stdout, _) = run(&["auth", "credential"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "Not logged in.\n");

        // Credential --json while logged in.
        tokio::fs::write(
            &path,
            "{\"future\": {\"key\": \"k9\", \"base_url\": \"https://x/api\"}}",
        )
        .await
        .unwrap();
        let (code, stdout, _) = run(&["auth", "credential", "--json"]).await;
        assert_eq!(code, 0);
        assert_eq!(
            stdout,
            "{\"api_key\":\"k9\",\"endpoint\":\"https://x/api/v1\"}\n"
        );

        // Credential --json with a corrupt auth file → error JSON.
        tokio::fs::write(&path, "{oops").await.unwrap();
        let (code, stdout, _) = run(&["auth", "credential", "--json"]).await;
        assert_eq!(code, 0);
        assert!(stdout.starts_with("{\"error\":\""), "stdout: {stdout}");
    }

    // ── Remainder coverage ────────────────────────────────────────────

    #[tokio::test]
    async fn resolve_login_platform_url_arms() {
        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file_path();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();

        // An explicit `--url` wins and loses its trailing slash.
        assert_eq!(
            resolve_login_platform_url(Some("http://x/".to_string())).await,
            "http://x"
        );

        // Otherwise the stored platform is honored (this is the arm that keeps
        // a self-hosted install — and an offline test fixture — off the
        // official domain), with `/api` stripped like every other command.
        tokio::fs::write(&path, r#"{"future":{"base_url":"http://127.0.0.1:1/api"}}"#)
            .await
            .unwrap();
        assert_eq!(resolve_login_platform_url(None).await, "http://127.0.0.1:1");

        // No stored base URL → the official default.
        tokio::fs::write(&path, r#"{"future":{"key":"k"}}"#)
            .await
            .unwrap();
        assert_eq!(resolve_login_platform_url(None).await, DEFAULT_PLATFORM_URL);
    }

    /// Regression guard for the production-traffic bug: with auth.json
    /// pointing at an unreachable LOCAL platform the flow must fail before it
    /// ever opens a browser. A recording `open` stub on PATH makes "did not
    /// open a browser" an observation instead of an assumption — the fixture
    /// used to sail past the failed POST straight into the real one.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn login_against_a_local_platform_never_opens_a_browser() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = crate::test_env::lock_env().await;
        let _home = EnvGuard::temp_home();
        let path = auth_file_path();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, r#"{"future":{"base_url":"http://127.0.0.1:1/api"}}"#)
            .await
            .unwrap();

        // A stub `open` records every invocation instead of launching a
        // browser; PATH is replaced so the real one cannot be found.
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("opened.txt");
        for name in ["open", "xdg-open"] {
            let bin = dir.path().join(name);
            std::fs::write(
                &bin,
                format!("#!/bin/sh\nprintf '%s\\n' \"$1\" >> {}\n", marker.display()),
            )
            .expect("write");
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let _env = EnvGuard::set(&[("PATH", dir.path().as_os_str().to_os_string())]);

        let (out, _cap) = Output::memory();
        let err = login(None, &out).await.expect_err("port 1 refuses");
        assert!(err.contains("Network error"), "{err}");
        assert!(
            !marker.exists(),
            "an unreachable platform must not open a browser"
        );
        // And no credentials were invented from the failed flow.
        let stored: Value = serde_json::from_str(&tokio::fs::read_to_string(&path).await.unwrap())
            .expect("valid json");
        assert!(
            stored["future"].get("key").is_none(),
            "a failed login must not write a key: {stored}"
        );
    }

    #[tokio::test]
    async fn credential_json_entry_without_key_and_without_base_url() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let path = auth_file_path();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();

        // Entry exists but has NO key → JSON "Not logged in.".
        tokio::fs::write(&path, r#"{"future": {"base_url": "http://p/api"}}"#)
            .await
            .unwrap();
        let (out, cap) = Output::memory();
        credential(true, &out).await.unwrap();
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        assert_eq!(stdout.trim(), r#"{"error":"Not logged in."}"#);

        // Key but NO base_url → get_platform_url fallback for the endpoint.
        tokio::fs::write(&path, r#"{"future": {"key": "k"}}"#)
            .await
            .unwrap();
        let (out, cap) = Output::memory();
        credential(true, &out).await.unwrap();
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        assert!(stdout.contains("\"api_key\":\"k\""), "{stdout}");
        assert!(stdout.contains("/api/v1"), "{stdout}");
    }

    #[tokio::test]
    async fn logout_full_entry_arm_coverage() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let path = auth_file_path();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        // Entry with key + type + base_url → all insert arms run.
        tokio::fs::write(
            &path,
            r#"{"future": {"type": "oauth", "key": "k", "base_url": "http://p/api"}}"#,
        )
        .await
        .unwrap();
        let (out, cap) = Output::memory();
        logout(&out).await.unwrap();
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        assert!(stdout.contains("Removed Future API key"), "{stdout}");
        // The entry survives sans key (type + base_url kept).
        let remaining: Value =
            serde_json::from_str(&tokio::fs::read_to_string(&path).await.unwrap()).unwrap();
        let entry = remaining.get("future").unwrap();
        assert!(entry.get("key").is_none());
        assert_eq!(entry.get("type").and_then(Value::as_str), Some("oauth"));
        assert_eq!(
            entry.get("base_url").and_then(Value::as_str),
            Some("http://p/api")
        );

        // Entry without a key → "Not logged in." (nothing removed).
        let (out, cap) = Output::memory();
        logout(&out).await.unwrap();
        let stdout = String::from_utf8(cap.out.lock().unwrap().clone()).unwrap();
        assert!(stdout.contains("Not logged in."), "{stdout}");
    }

    #[tokio::test]
    async fn load_auth_file_non_object_and_unreadable() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let path = auth_file_path();
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();

        // Valid JSON but not an object → "must contain a JSON object".
        tokio::fs::write(&path, "[1,2]").await.unwrap();
        let err = load_auth_file().await.unwrap_err();
        assert!(err.contains("must contain a JSON object"), "{err}");

        // Unreadable (chmod 000) → raw IO error string.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::write(&path, "{}").await.unwrap();
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
                .await
                .unwrap();
            let err = load_auth_file().await.unwrap_err();
            assert!(!err.is_empty());
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn write_auth_file_mkdir_failure() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        // $HOME/.future is a REGULAR FILE → create_dir_all(agent) fails.
        tokio::fs::write(dir.path().join(".future"), "x")
            .await
            .unwrap();
        let _home =
            crate::test_env::EnvGuard::set(&[("HOME", dir.path().as_os_str().to_os_string())]);
        let err = write_auth_file(&json!({})).await.unwrap_err();
        assert!(!err.is_empty());
    }

    #[tokio::test]
    async fn write_auth_file_write_failure() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let _home =
            crate::test_env::EnvGuard::set(&[("HOME", dir.path().as_os_str().to_os_string())]);
        // auth.json as a DIRECTORY: mkdir succeeds, the file write fails.
        let agent_dir = dir.path().join(".future").join("agent");
        tokio::fs::create_dir_all(agent_dir.join("auth.json"))
            .await
            .unwrap();
        let err = write_auth_file(&json!({})).await.unwrap_err();
        assert!(!err.is_empty());
    }
}
