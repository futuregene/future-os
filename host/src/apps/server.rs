//! Supervises the one app-host process and talks to its control plane.
//!
//! The desktop starts the service lazily; the CLI reuses a healthy server it
//! finds in `.state/server.json` (so `future app check` validates the same
//! process the user is looking at). The service is loopback-only and every
//! control call carries a per-process token.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{manifest, runtime, state};
use crate::NoWindow;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub url: String,
    pub port: u16,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub kind: String,
    pub program: String,
    pub version: String,
}

#[derive(Clone, Debug)]
struct Interpreter {
    kind: &'static str,
    program: PathBuf,
    version: String,
    extra_args: Vec<String>,
}

impl Interpreter {
    fn info(&self) -> RuntimeInfo {
        RuntimeInfo {
            kind: self.kind.to_string(),
            program: self.program.display().to_string(),
            version: self.version.clone(),
        }
    }
}

struct Supervisor {
    child: Option<Child>,
    info: Option<ServerInfo>,
    token: String,
    log_path: PathBuf,
}

static SUPERVISOR: OnceLock<Mutex<Supervisor>> = OnceLock::new();
static INTERPRETER: OnceLock<Mutex<Option<Interpreter>>> = OnceLock::new();
/// Last failed probe: (when, `FUTURE_APPS_RUNTIME` value, error). A machine
/// with an older Node on PATH would otherwise spawn `node --version` again on
/// every app-list poll.
static INTERPRETER_MISS: OnceLock<Mutex<Option<(std::time::Instant, String, String)>>> =
    OnceLock::new();
const INTERPRETER_MISS_TTL: Duration = Duration::from_secs(15);

fn supervisor() -> &'static Mutex<Supervisor> {
    SUPERVISOR.get_or_init(|| {
        Mutex::new(Supervisor {
            child: None,
            info: None,
            token: String::new(),
            log_path: PathBuf::new(),
        })
    })
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn state_path(root: &Path) -> PathBuf {
    root.join(".state").join("server.json")
}

fn log_path(root: &Path) -> PathBuf {
    root.join("logs").join("app-host.log")
}

fn rotate_log(path: &Path) {
    const MAX: u64 = 5 * 1024 * 1024;
    if let Ok(metadata) = std::fs::metadata(path) {
        if metadata.len() > MAX {
            let _ = std::fs::rename(path, path.with_extension("log.1"));
        }
    }
}

/// Parse `v26.3.0` / `1.3.11` into a comparable tuple.
fn parse_version(raw: &str) -> Option<(u32, u32, u32)> {
    let cleaned = raw.trim().trim_start_matches('v');
    let mut parts = cleaned.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts
        .next()
        .and_then(|value| value.split('-').next())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    Some((major, minor, patch))
}

fn probe(program: &Path) -> Option<String> {
    let output = Command::new(program)
        .arg("--version")
        .no_window()
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Some(if stdout.is_empty() { stderr } else { stdout })
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// The newest version directory under `parent`, resolved with `suffix` — how a
/// version manager stores every Node release side by side
/// (`~/.nvm/versions/node/v24.1.0/bin/node`). Names sort by version, so the
/// last directory is the newest one the manager installed.
fn newest_in(parent: &Path, suffix: &[&str]) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter()
        .rev()
        .map(|dir| suffix.iter().fold(dir, |path, part| path.join(part)))
        .find(|path| path.is_file())
}

fn candidate_paths() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !candidates.iter().any(|existing| existing == &path) {
            candidates.push(path);
        }
    };
    for name in [exe("node"), exe("bun")] {
        if let Some(path) = which(&name) {
            push(path);
        }
    }
    if let Some(home) = crate::home_dir().map(PathBuf::from) {
        for dir in [
            ".bun/bin",
            ".volta/bin",
            ".asdf/shims",
            ".local/bin",
            // Version managers: the desktop is long-lived and its PATH never
            // sees a Node installed while it runs, so look inside them too.
            ".local/share/fnm/aliases/default/bin",
            "Library/Application Support/fnm/aliases/default/bin",
        ] {
            for name in [exe("node"), exe("bun")] {
                let path = home.join(dir).join(&name);
                if path.is_file() {
                    push(path);
                }
            }
        }
        for (parent, suffix) in [
            (".nvm/versions/node", ["bin", "node"]),
            (".asdf/installs/nodejs", ["bin", "node"]),
            (".local/share/mise/installs/node", ["bin", "node"]),
        ] {
            let suffix: Vec<String> = suffix.iter().map(|part| exe(part)).collect();
            let suffix: Vec<&str> = suffix.iter().map(String::as_str).collect();
            if let Some(path) = newest_in(&home.join(parent), &suffix) {
                push(path);
            }
        }
    }
    #[cfg(windows)]
    {
        let mut roots: Vec<PathBuf> = Vec::new();
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(value) = std::env::var_os(var) {
                roots.push(PathBuf::from(value));
            }
        }
        for root in roots {
            let path = root.join("nodejs").join("node.exe");
            if path.is_file() {
                push(path);
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let path = PathBuf::from(local).join("Programs/nodejs/node.exe");
            if path.is_file() {
                push(path);
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            if let Some(path) = newest_in(&PathBuf::from(appdata).join("nvm"), &["node.exe"]) {
                push(path);
            }
        }
    }
    // Termux / proot prefixes are often not on a system service's PATH even
    // when the user installed Node or Bun there.
    for variable in ["PREFIX", "TERMUX_PREFIX"] {
        if let Some(prefix) = std::env::var_os(variable) {
            for name in [exe("node"), exe("bun")] {
                let path = PathBuf::from(&prefix).join("bin").join(&name);
                if path.is_file() {
                    push(path);
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        for path in [
            "/opt/homebrew/bin/node",
            "/opt/homebrew/bin/bun",
            "/usr/local/bin/node",
            "/usr/local/bin/bun",
            "/usr/bin/node",
            "/home/linuxbrew/.linuxbrew/bin/node",
            "/data/data/com.termux/files/usr/bin/node",
            "/data/data/com.termux/files/usr/bin/bun",
            "/data/local/tmp/usr/bin/node",
            "/data/local/tmp/usr/bin/bun",
            "/data/local/tmp/futureos/node",
            "/data/local/tmp/futureos/bun",
            "/data/local/tmp/futureos/tools/bin/node",
            "/data/local/tmp/futureos/tools/bin/bun",
        ] {
            let path = PathBuf::from(path);
            if path.is_file() {
                push(path);
            }
        }
    }
    candidates
}

fn which(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn runtime_env_key() -> String {
    explicit_runtime().unwrap_or_default()
}

/// The runtime override. `FUTURE_PANELS_RUNTIME` is the pre-rename name and
/// still works for scripts that set it.
fn explicit_runtime() -> Option<String> {
    std::env::var("FUTURE_APPS_RUNTIME")
        .or_else(|_| std::env::var("FUTURE_PANELS_RUNTIME"))
        .ok()
}

fn discover() -> Result<Interpreter, String> {
    let cache = INTERPRETER.get_or_init(|| Mutex::new(None));
    if let Some(found) = cache.lock().unwrap().clone() {
        return Ok(found);
    }
    let key = runtime_env_key();
    let misses = INTERPRETER_MISS.get_or_init(|| Mutex::new(None));
    if let Some((at, cached_key, error)) = misses.lock().unwrap().clone() {
        if cached_key == key && at.elapsed() < INTERPRETER_MISS_TTL {
            return Err(error);
        }
    }
    match probe_runtime() {
        Ok(found) => {
            *cache.lock().unwrap() = Some(found.clone());
            *misses.lock().unwrap() = None;
            Ok(found)
        }
        Err(error) => {
            *misses.lock().unwrap() = Some((std::time::Instant::now(), key, error.clone()));
            Err(error)
        }
    }
}

/// Probe every candidate now, ignoring the success and failure caches. Used by
/// `future app doctor` so it always reports the machine as it is right now,
/// including right after the user installed a runtime.
fn discover_uncached() -> Result<Interpreter, String> {
    let key = runtime_env_key();
    let result = probe_runtime();
    let cache = INTERPRETER.get_or_init(|| Mutex::new(None));
    let misses = INTERPRETER_MISS.get_or_init(|| Mutex::new(None));
    match &result {
        Ok(found) => {
            *cache.lock().unwrap() = Some(found.clone());
            *misses.lock().unwrap() = None;
        }
        Err(error) => {
            *cache.lock().unwrap() = None;
            *misses.lock().unwrap() = Some((std::time::Instant::now(), key, error.clone()));
        }
    }
    result
}

fn probe_runtime() -> Result<Interpreter, String> {
    let mut errors = Vec::new();
    if let Some(explicit) = explicit_runtime() {
        let path = PathBuf::from(&explicit);
        if let Some(version) = probe(&path) {
            if let Some(found) = interpreter_from(path, version) {
                return Ok(found);
            }
        }
        errors.push(format!(
            "FUTURE_APPS_RUNTIME={explicit} is not a usable Node 22.6+ or Bun"
        ));
    }
    for path in candidate_paths() {
        let Some(version) = probe(&path) else {
            continue;
        };
        if let Some(found) = interpreter_from(path.clone(), version.clone()) {
            return Ok(found);
        }
        errors.push(format!(
            "{} ({version}) is too old or unsupported",
            path.display()
        ));
    }
    if errors.is_empty() {
        Err("No Node.js 22.6+ or Bun found. Install Node.js 22.6 or newer, or set FUTURE_APPS_RUNTIME.".to_string())
    } else {
        Err(format!(
            "No usable app runtime found ({}). Install Node.js 22.6+ or Bun, or set FUTURE_APPS_RUNTIME.",
            errors.join("; ")
        ))
    }
}

fn interpreter_from(program: PathBuf, version: String) -> Option<Interpreter> {
    let is_bun = program
        .file_name()
        .map(|name| name.to_string_lossy().starts_with("bun"))
        .unwrap_or(false);
    if is_bun {
        return Some(Interpreter {
            kind: "bun",
            program,
            version,
            extra_args: Vec::new(),
        });
    }
    let parsed = parse_version(&version)?;
    if parsed < (22, 6, 0) {
        return None;
    }
    // Node 22.6–23.5 needs the strip-types flag; 23.6+ strips by default.
    // `node:sqlite` was flag-gated until 23.4, so the apps that read a
    // SQLite file need `--experimental-sqlite` on those early versions.
    let extra_args = if parsed < (23, 6, 0) {
        let mut args = vec!["--experimental-strip-types".to_string()];
        if parsed < (23, 4, 0) {
            args.push("--experimental-sqlite".to_string());
        }
        args
    } else {
        Vec::new()
    };
    Some(Interpreter {
        kind: "node",
        program,
        version,
        extra_args,
    })
}

/// A loopback HTTP response, decoded far enough for the control plane and
/// `future app check`.
///
/// This deliberately does not use reqwest: the control plane is plain HTTP on
/// 127.0.0.1, reqwest's blocking client cannot be built from inside the CLI's
/// tokio runtime, and its rustls backend wants a crypto provider that a
/// loopback call never needs.
pub(crate) struct LoopbackResponse {
    pub status: u16,
    /// Response headers in the order the runtime sent them, names lowercased.
    pub headers: Vec<(String, String)>,
    /// The declared Content-Length, kept out of `headers` because it frames
    /// this loopback leg rather than the response the app page sees.
    #[cfg(test)]
    pub content_length: Option<usize>,
    pub body: Vec<u8>,
}

impl LoopbackResponse {
    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(|error| format!("not JSON: {error}"))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Parse `http://127.0.0.1:PORT/path?query` into (port, path-and-query).
fn split_url(url: &str) -> Result<(u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("app host URL must be loopback http: {url}"))?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let port = authority
        .rsplit(':')
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| format!("app host URL has no port: {url}"))?;
    Ok((port, path.to_string()))
}

pub(crate) fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<LoopbackResponse, String> {
    request_with_timeout(method, url, headers, body, Duration::from_secs(10))
}

pub(crate) fn request_with_timeout(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<LoopbackResponse, String> {
    use std::net::TcpStream;
    let (port, path) = split_url(url)?;
    let started = std::time::Instant::now();
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|error| format!("app host unreachable: {error}"))?;
    let io_timeout = Some(timeout);
    let _ = stream.set_read_timeout(io_timeout);
    let _ = stream.set_write_timeout(io_timeout);
    let timed_out = |error: std::io::Error| match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            format!("app host timed out after {} ms", timeout.as_millis())
        }
        _ => format!("app host write failed: {error}"),
    };
    let mut head =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(bytes) = body {
        head.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).map_err(timed_out)?;
    if let Some(bytes) = body {
        stream.write_all(bytes).map_err(timed_out)?;
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).map_err(|error| {
        if started.elapsed() >= timeout {
            format!("app host timed out after {} ms", timeout.as_millis())
        } else {
            format!("app host read failed: {error}")
        }
    })?;
    decode_response(&raw)
}

fn decode_response(raw: &[u8]) -> Result<LoopbackResponse, String> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "app host sent no HTTP headers".to_string())?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let body = &raw[split + 4..];
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "app host sent no HTTP status".to_string())?;
    let mut chunked = false;
    let mut length: Option<usize> = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let name = name.to_ascii_lowercase();
        match name.as_str() {
            "transfer-encoding" => chunked = value.eq_ignore_ascii_case("chunked"),
            "content-length" => length = value.parse().ok(),
            _ => {}
        }
        // Hop-by-hop framing headers describe this loopback leg, not the
        // response the remote app page should see.
        if !matches!(
            name.as_str(),
            "transfer-encoding" | "content-length" | "connection"
        ) {
            headers.push((name, value.to_string()));
        }
    }
    let body = if chunked {
        decode_chunked(body)?
    } else if let Some(length) = length {
        body[..body.len().min(length)].to_vec()
    } else {
        body.to_vec()
    };
    Ok(LoopbackResponse {
        status,
        headers,
        #[cfg(test)]
        content_length: length,
        body,
    })
}

fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") else {
            return Err("app host chunked body ended early".to_string());
        };
        let size_text = String::from_utf8_lossy(&body[..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|_| "app host sent a bad chunk size".to_string())?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if body.len() < size + 2 {
            return Err("app host chunked body ended early".to_string());
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

fn health_with(url: &str, token: &str) -> Result<Value, String> {
    health_with_timeout(url, token, Duration::from_secs(3))
}

fn health_with_timeout(url: &str, token: &str, timeout: Duration) -> Result<Value, String> {
    let response = request_with_timeout(
        "GET",
        &format!("{url}/__apps/health"),
        &[("x-app-host-token", token)],
        None,
        timeout,
    )?;
    if !(200..300).contains(&response.status) {
        return Err(format!("app host health returned {}", response.status));
    }
    response
        .json()
        .map_err(|error| format!("app host health: {error}"))
}

fn mint_with(url: &str, token: &str, app: &str) -> Result<String, String> {
    let body = serde_json::to_vec(&json!({ "app": app })).expect("session request serializes");
    let response = request(
        "POST",
        &format!("{url}/__apps/session"),
        &[
            ("x-app-host-token", token),
            ("content-type", "application/json"),
        ],
        Some(&body),
    )?;
    if !(200..300).contains(&response.status) {
        return Err(format!(
            "app session for {app} returned {}",
            response.status
        ));
    }
    response
        .json()
        .map_err(|error| format!("app session: {error}"))?
        .get("token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "app session response had no token".to_string())
}

impl Supervisor {
    fn alive(&mut self) -> bool {
        let Some(child) = self.child.as_mut() else {
            return false;
        };
        match child.try_wait() {
            Ok(None) => true,
            _ => {
                self.child = None;
                self.info = None;
                false
            }
        }
    }

    fn ensure(&mut self, root: &Path, watch_parent: bool) -> Result<(ServerInfo, bool), String> {
        if self.alive() {
            if let Some(info) = &self.info {
                return Ok((info.clone(), false));
            }
        }
        // Another process (usually the desktop) may already serve this app
        // root. Reuse it when its state file names a healthy service.
        if let Some(recorded) = read_state(root) {
            if health_with(&recorded.info.url, &recorded.token).is_ok() {
                self.info = Some(recorded.info.clone());
                self.token = recorded.token;
                self.log_path = log_path(root);
                return Ok((recorded.info, false));
            }
            forget_state(root, &recorded.raw);
        }
        let info = self.start(root, watch_parent)?;
        Ok((info, true))
    }

    fn start(&mut self, root: &Path, watch_parent: bool) -> Result<ServerInfo, String> {
        std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
        // `ensure()` already reused a healthy recorded runtime. Reaching here
        // means this root has no usable service, so any runtime still holding
        // the old port is an orphan — a detached host whose state record was
        // lost, or one whose record `ensure()` just discarded as stale. Left
        // alive it would keep listening forever beside the new one.
        reclaim_runtime_processes(root);
        let main = runtime::ensure_runtime(root).map_err(|error| error.to_string())?;
        let interpreter = discover()?;
        let token = random_token();
        let log = log_path(root);
        if let Some(parent) = log.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        rotate_log(&log);
        let mut command = Command::new(&interpreter.program);
        command
            .args(&interpreter.extra_args)
            .arg(&main)
            .arg("--port")
            .arg("0")
            .arg("--home")
            .arg(root)
            .arg("--token")
            .arg(&token)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(if watch_parent {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .no_window();
        if watch_parent {
            command.arg("--watch-parent");
        }
        // The host outlives the command that started it, so it must not come
        // away with a copy of this process's stdout: on Windows that copy is the
        // pipe a caller captured us with, and it would stay open for as long as
        // the host runs.
        let mut child =
            crate::proc::spawn_inheriting_only_stdio(&mut command).map_err(|error| {
                format!(
                    "cannot start app host ({}): {error}",
                    interpreter.program.display()
                )
            })?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let (ready_tx, ready_rx) = mpsc::channel::<String>();
        let stdout_log = log.clone();
        std::thread::spawn(move || {
            let mut file = None;
            let mut reader = BufReader::new(stdout);
            let mut first = String::new();
            if reader.read_line(&mut first).is_ok() {
                let _ = ready_tx.send(first.clone());
            }
            append_log(&stdout_log, &mut file, &first);
            for line in reader.lines().map_while(Result::ok) {
                append_log(&stdout_log, &mut file, &line);
            }
        });
        let stderr_log = log.clone();
        std::thread::spawn(move || {
            let mut file = None;
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                append_log(&stderr_log, &mut file, &line);
            }
        });
        let ready = ready_rx
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| {
                let _ = child.kill();
                format!("app host did not become ready (see {})", log.display())
            })?;
        let port = serde_json::from_str::<Value>(ready.trim())
            .ok()
            .and_then(|value| value.get("port").and_then(Value::as_u64))
            .map(|port| port as u16)
            .ok_or_else(|| {
                let _ = child.kill();
                format!("app host startup line was not understood: {}", ready.trim())
            })?;
        let info = ServerInfo {
            url: format!("http://127.0.0.1:{port}"),
            port,
        };
        // The handshake says the listener is bound; a health call proves the
        // token round-trips before the UI is told the server is ready.
        if let Err(error) = health_with(&info.url, &token) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        let state = json!({
            "pid": child.id(),
            "port": port,
            "token": token,
            "startedAt": now_millis(),
        });
        if let Err(error) = crate::config_io::with_config_lock(&state_path(root), || {
            crate::config_io::write_json_atomic(&state_path(root), &state, true)
        }) {
            let _ = child.kill();
            return Err(format!("cannot record app host state: {error}"));
        }
        self.child = Some(child);
        self.info = Some(info.clone());
        self.token = token;
        self.log_path = log;
        Ok(info)
    }

    fn stop(&mut self, root: &Path) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let owned_token = std::mem::take(&mut self.token);
        self.info = None;
        // Remove the state file only when it names the service this process
        // stopped. A CLI process that never started (or adopted) the host has
        // no token of its own, and deleting the file then would erase another
        // process's live record — the desktop's, usually.
        if owned_token.is_empty() {
            return;
        }
        let Some(recorded) = read_state(root) else {
            return;
        };
        if recorded.token != owned_token {
            return;
        }
        // An adopted service that this process did not spawn (usually a
        // detached `future app open` host) is not our `Child`; killing only
        // `self.child` would delete its record while leaving it listening.
        if let Some(pid) = recorded.pid {
            if runtime_process_pids(root).contains(&pid) {
                terminate_runtime_pid(pid);
            }
        }
        forget_state(root, &recorded.raw);
    }
}

/// A private app-host process on its own ephemeral port, for `future app
/// bench`. It writes no `.state/server.json` and never reuses the shared
/// supervisor, so measuring cold/hot paths cannot disturb a running desktop
/// service or the sessions of its open apps.
pub(crate) struct IsolatedService {
    child: Child,
    info: ServerInfo,
    token: String,
    runtime: RuntimeInfo,
}

impl IsolatedService {
    pub(crate) fn start(root: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(root).map_err(|error| error.to_string())?;
        let main = runtime::ensure_runtime(root).map_err(|error| error.to_string())?;
        let interpreter = discover()?;
        let token = random_token();
        let mut command = Command::new(&interpreter.program);
        command
            .args(&interpreter.extra_args)
            .arg(&main)
            .arg("--port")
            .arg("0")
            .arg("--home")
            .arg(root)
            .arg("--token")
            .arg(&token)
            .arg("--isolated")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .no_window();
        let mut child = command.spawn().map_err(|error| {
            format!(
                "cannot start app host ({}): {error}",
                interpreter.program.display()
            )
        })?;
        let stdout = child.stdout.take().expect("piped stdout");
        let (ready_tx, ready_rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut first = String::new();
            if reader.read_line(&mut first).is_ok() {
                let _ = ready_tx.send(first);
            }
            // Keep draining so a chatty host never blocks on a full pipe.
            for _ in reader.lines() {}
        });
        let ready = ready_rx
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| {
                let _ = child.kill();
                let _ = child.wait();
                "app host did not become ready".to_string()
            })?;
        let port = serde_json::from_str::<Value>(ready.trim())
            .ok()
            .and_then(|value| value.get("port").and_then(Value::as_u64))
            .map(|port| port as u16)
            .ok_or_else(|| {
                let _ = child.kill();
                let _ = child.wait();
                format!("app host startup line was not understood: {}", ready.trim())
            })?;
        let info = ServerInfo {
            url: format!("http://127.0.0.1:{port}"),
            port,
        };
        if let Err(error) = health_with(&info.url, &token) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(Self {
            child,
            info,
            token,
            runtime: interpreter.info(),
        })
    }

    pub(crate) fn url(&self) -> &str {
        &self.info.url
    }

    pub(crate) fn runtime(&self) -> &RuntimeInfo {
        &self.runtime
    }

    pub(crate) fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<LoopbackResponse, String> {
        request_with_timeout(method, url, headers, body, timeout)
    }

    pub(crate) fn session(&self, app: &str) -> Result<String, String> {
        mint_with(&self.info.url, &self.token, app)
    }

    pub(crate) fn unload(&self, app: &str) -> Result<(), String> {
        let body = serde_json::to_vec(&json!({ "app": app })).expect("unload body serializes");
        let response = request_with_timeout(
            "POST",
            &format!("{}/__apps/unload", self.info.url),
            &[
                ("x-app-host-token", self.token.as_str()),
                ("content-type", "application/json"),
            ],
            Some(&body),
            Duration::from_secs(5),
        )?;
        if !(200..300).contains(&response.status) {
            return Err(format!("app host unload returned {}", response.status));
        }
        Ok(())
    }
}

impl Drop for IsolatedService {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn append_log(path: &Path, file: &mut Option<std::fs::File>, line: &str) {
    if line.trim().is_empty() {
        return;
    }
    if file.is_none() {
        *file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok();
    }
    if let Some(file) = file {
        let _ = writeln!(file, "{}", line.trim_end());
        let _ = file.flush();
    }
}

#[derive(Deserialize)]
struct StateFile {
    port: u16,
    token: String,
    #[serde(default)]
    pid: Option<u32>,
}

/// A readable `server.json` and the bytes it was read from. Keeping the bytes
/// lets a client drop a state file it has proved stale without deleting one
/// another process wrote in between.
struct RecordedState {
    raw: String,
    info: ServerInfo,
    token: String,
    pid: Option<u32>,
}

fn read_state(root: &Path) -> Option<RecordedState> {
    let raw = std::fs::read_to_string(state_path(root)).ok()?;
    let state: StateFile = serde_json::from_str(&raw).ok()?;
    if state.port == 0 || state.token.is_empty() {
        return None;
    }
    Some(RecordedState {
        raw,
        info: ServerInfo {
            url: format!("http://127.0.0.1:{}", state.port),
            port: state.port,
        },
        token: state.token,
        pid: state.pid,
    })
}

/// Verify that one argv token is the runtime entry `<root>/.runtime/<v>/main.ts`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn argv_names_runtime(args: &[String], root: &Path) -> bool {
    if args.iter().any(|arg| arg == "--isolated") {
        return false;
    }
    let home = args
        .windows(2)
        .any(|pair| pair[0] == "--home" && Path::new(&pair[1]) == root);
    if !home {
        return false;
    }
    args.iter().any(|arg| runtime_entry_matches(arg, root))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn runtime_entry_matches(arg: &str, root: &Path) -> bool {
    let path = Path::new(arg);
    let Ok(relative) = path.strip_prefix(root.join(".runtime")) else {
        return false;
    };
    let mut components = relative.components();
    let Some(version) = components.next() else {
        return false;
    };
    if !matches!(version, std::path::Component::Normal(_)) {
        return false;
    }
    let Some(main) = components.next() else {
        return false;
    };
    main.as_os_str() == "main.ts" && components.next().is_none()
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn command_has_home(command: &str, root: &Path) -> bool {
    let value = root.to_string_lossy();
    for pattern in [
        format!("--home {value}"),
        format!("--home \"{value}\""),
        format!("--home '{value}'"),
    ] {
        let mut start = 0;
        while let Some(offset) = command[start..].find(pattern.as_str()) {
            let index = start + offset;
            let end = index + pattern.len();
            if command[end..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
            {
                return true;
            }
            start = end;
        }
    }
    false
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn command_line_names_runtime(command: &str, root: &Path) -> bool {
    if command.split_whitespace().any(|arg| arg == "--isolated") {
        return false;
    }
    if !command_has_home(command, root) {
        return false;
    }
    let runtime_dir = root.join(".runtime").to_string_lossy().into_owned();
    let separator = std::path::MAIN_SEPARATOR;
    let mut start = 0;
    while let Some(offset) = command[start..].find(runtime_dir.as_str()) {
        let index = start + offset;
        let after = &command[index + runtime_dir.len()..];
        if let Some(after) = after.strip_prefix(separator) {
            let mut pieces = after.splitn(2, separator);
            let version = pieces.next().unwrap_or("");
            let tail = pieces.next().unwrap_or("");
            if !version.is_empty() {
                if tail == "main.ts" {
                    return true;
                }
                if let Some(rest) = tail.strip_prefix("main.ts") {
                    if rest
                        .chars()
                        .next()
                        .is_none_or(|c| c.is_whitespace() || c == '"' || c == '\'')
                    {
                        return true;
                    }
                }
            }
        }
        start = index + runtime_dir.len();
    }
    false
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn runtime_process_pids(root: &Path) -> Vec<u32> {
    let mut pids = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        let args: Vec<String> = raw
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        if argv_names_runtime(&args, root) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
fn runtime_process_pids(root: &Path) -> Vec<u32> {
    let Ok(output) = Command::new("ps")
        .args(["-axww", "-o", "pid=,command="])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut pids = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let Some((pid, command)) = line.split_once(|c: char| c.is_whitespace()) else {
            continue;
        };
        let Ok(pid) = pid.parse::<u32>() else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        if command_line_names_runtime(command, root) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

#[cfg(windows)]
fn runtime_process_pids(root: &Path) -> Vec<u32> {
    let script = "Get-CimInstance Win32_Process | ForEach-Object { [string]$_.ProcessId + \"`t\" + [string]$_.CommandLine }";
    let Ok(output) = Command::new("powershell")
        .no_window()
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut pids = Vec::new();
    for line in text.lines() {
        let Some((pid, command)) = line.split_once('\t') else {
            continue;
        };
        let Ok(pid) = pid.trim().parse::<u32>() else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        if command_line_names_runtime(command, root) {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

#[cfg(not(any(unix, windows)))]
fn runtime_process_pids(_root: &Path) -> Vec<u32> {
    Vec::new()
}

#[cfg(unix)]
fn runtime_pid_alive(pid: u32) -> bool {
    // `kill(pid, 0)` keeps answering for a zombie until its parent reaps it.
    // A detached runtime is reaped by init (or, in tests, by a wait thread),
    // so wait for the pid to disappear rather than merely stop running: a
    // caller returning from `stop()` or `start()` must leave no pid that can
    // still be observed alive.
    future_rpc::instance_lock::process_alive(pid)
}

fn terminate_runtime_pid(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    #[cfg(unix)]
    {
        // SAFETY: signalling a pid already identified as this root's runtime.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while std::time::Instant::now() < deadline {
            if !runtime_pid_alive(pid) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if runtime_pid_alive(pid) {
            // SAFETY: SIGKILL after the graceful window for the same pid.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while std::time::Instant::now() < deadline && runtime_pid_alive(pid) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(windows)]
    {
        let _ = future_rpc::instance_lock::terminate_process(pid);
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

fn reclaim_runtime_processes(root: &Path) {
    for pid in runtime_process_pids(root) {
        terminate_runtime_pid(pid);
    }
}

/// Drop a state file that names a service nobody answers for, but only while it
/// is still the file that was read: the next client must find a clean slate
/// instead of inheriting a dead port, and must never delete a fresh record.
fn forget_state(root: &Path, stale: &str) {
    let path = state_path(root);
    if std::fs::read_to_string(&path).ok().as_deref() == Some(stale) {
        let _ = std::fs::remove_file(path);
    }
}

/// Start the service if it is not running. `watch_parent` ties the child to this
/// process (the desktop); CLI callers pass false so a foreground `serve` can
/// outlive the command that started it.
pub fn ensure_started(watch_parent: bool) -> Result<ServerInfo, String> {
    let root = manifest::root();
    let mut guard = supervisor().lock().unwrap();
    guard
        .ensure(&root, watch_parent)
        .map(|(info, _)| info)
        .map_err(|error| error.to_string())
}

pub fn ensure_started_tracked(watch_parent: bool) -> Result<(ServerInfo, bool), String> {
    let root = manifest::root();
    let mut guard = supervisor().lock().unwrap();
    guard.ensure(&root, watch_parent)
}

pub fn stop() {
    let root = manifest::root();
    let mut guard = supervisor().lock().unwrap();
    guard.stop(&root);
}

pub fn restart() -> Result<ServerInfo, String> {
    let root = manifest::root();
    let mut guard = supervisor().lock().unwrap();
    guard.stop(&root);
    guard.start(&root, true)
}

pub fn server_info() -> Option<ServerInfo> {
    let mut guard = supervisor().lock().unwrap();
    if guard.child.is_some() && !guard.alive() {
        return None;
    }
    guard.info.clone()
}

pub fn health() -> Result<Value, String> {
    let root = manifest::root();
    let mut guard = supervisor().lock().unwrap();
    let (info, _) = guard.ensure(&root, true)?;
    health_with(&info.url, &guard.token)
}

/// The URL and control token of a service that is already running — never
/// starts one and never holds the supervisor lock across network I/O.
fn live_endpoint() -> Option<(ServerInfo, String)> {
    let mut guard = supervisor().lock().unwrap();
    if guard.child.is_some() {
        if !guard.alive() {
            return None;
        }
        let info = guard.info.clone()?;
        return Some((info, guard.token.clone()));
    }
    let root = manifest::root();
    let recorded = read_state(&root)?;
    Some((recorded.info, recorded.token))
}

/// Drop one app from a running service (module, caches, sessions) without
/// stopping it — the other apps' kept-alive pages keep their sessions.
pub fn unload(app: &str) -> Result<(), String> {
    let Some((info, token)) = live_endpoint() else {
        return Ok(());
    };
    let body = serde_json::to_vec(&json!({ "app": app })).expect("unload body serializes");
    let response = request_with_timeout(
        "POST",
        &format!("{}/__apps/unload", info.url),
        &[
            ("x-app-host-token", token.as_str()),
            ("content-type", "application/json"),
        ],
        Some(&body),
        Duration::from_secs(5),
    )?;
    if !(200..300).contains(&response.status) {
        return Err(format!("app host unload returned {}", response.status));
    }
    Ok(())
}

/// Start the host ahead of the first open (the desktop calls this when the
/// apps page is opened) so clicking a card does not wait for the interpreter
/// to boot and shake hands.
pub fn warm() -> Result<ServerInfo, String> {
    ensure_started(true)
}

/// Health of a server that is already running — never starts one. `None` means
/// "no live server"; `Some(Err(..))` means it is there but not answering.
///
/// The HTTP call runs with the supervisor lock released: a stuck host must not
/// block `apps_open` (which needs that lock) or any other supervisor call.
pub fn running_health() -> Option<Result<Value, String>> {
    enum Source {
        Own,
        Recorded { raw: String },
    }
    let (info, token, source) = {
        let mut guard = supervisor().lock().unwrap();
        if guard.child.is_some() {
            if !guard.alive() {
                return None;
            }
            let info = guard.info.clone()?;
            let token = guard.token.clone();
            (info, token, Source::Own)
        } else {
            let root = manifest::root();
            let recorded = read_state(&root)?;
            (
                recorded.info,
                recorded.token,
                Source::Recorded { raw: recorded.raw },
            )
        }
    };
    match health_with_timeout(&info.url, &token, Duration::from_secs(3)) {
        Ok(value) => {
            if !matches!(source, Source::Own) {
                let mut guard = supervisor().lock().unwrap();
                if guard.child.is_none() {
                    guard.info = Some(info);
                    guard.token = token;
                }
            }
            Some(Ok(value))
        }
        Err(error) => {
            if let Source::Recorded { raw } = source {
                // The file names a service that is gone. Prune it here too, so
                // `future app list` and `future app doctor` heal the same way
                // a start does, instead of leaving the next reader a dead port.
                forget_state(&manifest::root(), &raw);
            }
            Some(Err(error))
        }
    }
}

/// Mint a session against the service, starting it if needed.
///
/// This process keeps the host alive, which is what the desktop wants: the
/// service exits with the app's stdin, so a crash leaves no orphan. A caller
/// that prints a URL for later use wants [`session_detached`] instead.
pub fn session(id: &str) -> Result<(String, String), String> {
    session_with(true, id)
}

/// Mint a session against a host that outlives this process.
///
/// `future app open` prints a URL and returns; the browser that follows it
/// has to find a live service, so the host cannot die with the CLI's stdin.
fn session_detached(id: &str) -> Result<(String, String), String> {
    session_with(false, id)
}

fn session_with(watch_parent: bool, id: &str) -> Result<(String, String), String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let root = manifest::root();
    manifest::load(&root, id).map_err(|error| format!("{id}: {error}"))?;
    let mut guard = supervisor().lock().unwrap();
    let (info, _) = guard.ensure(&root, watch_parent)?;
    let token = mint_with(&info.url, &guard.token, id)?;
    Ok((info.url, token))
}

pub fn open(id: &str, theme: Option<&str>) -> Result<String, String> {
    open_with(false, id, theme)
}

/// The URL `future app open` prints.
///
/// Same service, same token, one difference: a person opens the printed URL
/// after the command has returned, so the host it starts is detached from this
/// process — the desktop keeps [`open`], whose `--watch-parent` tie leaves no
/// orphan behind when the app crashes.
pub fn open_detached(id: &str, theme: Option<&str>) -> Result<String, String> {
    open_with(true, id, theme)
}

fn open_with(detached: bool, id: &str, theme: Option<&str>) -> Result<String, String> {
    let root = manifest::root();
    let (url, token) = if detached {
        session_detached(id)?
    } else {
        session(id)?
    };
    // Recording "last opened" does not need to finish before the URL is handed
    // back: an atomic file write on the click path only adds latency.
    let touch_root = root.clone();
    let touch_id = id.to_string();
    let _ = std::thread::Builder::new()
        .name("apps-touch".to_string())
        .spawn(move || {
            let _ = state::touch(&touch_root, &touch_id);
        });
    let theme = match theme {
        Some("dark") => "&__theme=dark",
        Some("light") => "&__theme=light",
        _ => "",
    };
    Ok(format!("{url}/a/{id}/#__token={token}{theme}"))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Doctor {
    pub root: String,
    pub runtime_path: String,
    pub interpreter: Option<RuntimeInfo>,
    pub error: Option<String>,
    pub server: Option<ServerInfo>,
    pub log: String,
}

pub fn doctor() -> Doctor {
    let root = manifest::root();
    let (interpreter, error) = match discover_uncached() {
        Ok(found) => (Some(found.info()), None),
        Err(error) => (None, Some(error)),
    };
    Doctor {
        root: root.display().to_string(),
        runtime_path: runtime::runtime_main(&root).display().to_string(),
        interpreter,
        error,
        server: server_info(),
        log: log_path(&root).display().to_string(),
    }
}

pub fn runtime_info() -> Option<RuntimeInfo> {
    discover().ok().map(|found| found.info())
}

pub fn log_file() -> PathBuf {
    log_path(&manifest::root())
}

/// Foreground service for `future app serve` (debugging without the desktop).
pub fn serve_foreground(port: u16) -> Result<(), String> {
    let root = manifest::root();
    std::fs::create_dir_all(&root).map_err(|error| error.to_string())?;
    let main = runtime::ensure_runtime(&root).map_err(|error| error.to_string())?;
    let interpreter = discover()?;
    let token = random_token();
    let mut command = Command::new(&interpreter.program);
    command
        .args(&interpreter.extra_args)
        .arg(&main)
        .arg("--port")
        .arg(port.to_string())
        .arg("--home")
        .arg(&root)
        .arg("--token")
        .arg(&token)
        .stdin(Stdio::null())
        .no_window();
    let status = command
        .status()
        .map_err(|error| format!("cannot start app host: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("app host exited with {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_versions_get_the_flags_they_need() {
        let node = || PathBuf::from("/usr/bin/node");
        assert!(interpreter_from(node(), "22.5.1".into()).is_none());
        let early = interpreter_from(node(), "v22.6.0".into()).unwrap();
        assert_eq!(early.kind, "node");
        assert_eq!(
            early.extra_args,
            vec!["--experimental-strip-types", "--experimental-sqlite"]
        );
        let v23 = interpreter_from(node(), "v23.4.0".into()).unwrap();
        assert_eq!(v23.extra_args, vec!["--experimental-strip-types"]);
        let v23_6 = interpreter_from(node(), "v23.6.0".into()).unwrap();
        assert!(v23_6.extra_args.is_empty());
        let v26 = interpreter_from(node(), "v26.3.0".into()).unwrap();
        assert!(v26.extra_args.is_empty());
    }

    #[test]
    fn bun_runs_typescript_without_flags() {
        let bun = interpreter_from(PathBuf::from("/Users/x/.bun/bin/bun"), "1.2.0".into()).unwrap();
        assert_eq!(bun.kind, "bun");
        assert!(bun.extra_args.is_empty());
    }

    #[test]
    fn an_unreadable_version_is_not_an_interpreter() {
        assert!(interpreter_from(PathBuf::from("/usr/bin/node"), "not-a-version".into()).is_none());
    }

    #[test]
    fn split_url_reads_the_loopback_port_and_path() {
        assert_eq!(
            split_url("http://127.0.0.1:4321/a/demo/api/x?y=1").unwrap(),
            (4321, "/a/demo/api/x?y=1".to_string())
        );
        assert_eq!(
            split_url("http://127.0.0.1:9").unwrap(),
            (9, "/".to_string())
        );
        assert!(split_url("https://example.com/x").is_err());
        assert!(split_url("http://127.0.0.1/no-port").is_err());
    }

    #[test]
    fn remote_bundle_cache_contract() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let script = manifest_dir.join("src/apps/runtime/remote_bundle_cache.test.mjs");
        let main = manifest_dir.join("src/apps/runtime/main.ts");
        let interpreter = discover().expect("app runtime interpreter");
        let args = serde_json::to_string(&interpreter.extra_args).expect("runtime args serialize");
        let output = std::process::Command::new(&interpreter.program)
            .args(&interpreter.extra_args)
            .arg(&script)
            .arg(&main)
            .env("FUTURE_REMOTE_TEST_RUNTIME_ARGS", args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run remote bundle cache test");
        assert!(
            output.status.success(),
            "remote bundle cache test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn remote_resource_sync_contract() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let script = manifest_dir.join("src/apps/runtime/remote_resource_sync.test.mjs");
        let main = manifest_dir.join("src/apps/runtime/main.ts");
        let interpreter = discover().expect("app runtime interpreter");
        let args = serde_json::to_string(&interpreter.extra_args).expect("runtime args serialize");
        let output = std::process::Command::new(&interpreter.program)
            .args(&interpreter.extra_args)
            .arg(&script)
            .arg(&main)
            .env("FUTURE_REMOTE_TEST_RUNTIME_ARGS", args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run remote resource sync test");
        assert!(
            output.status.success(),
            "remote resource sync test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn remote_resource_manifest_and_content_addressed_assets() {
        let host = IsolatedHost::start("remote-resource");
        host.write_app("deltaapp", "export const routes = {};\n");
        host.write_file(
            "deltaapp",
            "index.html",
            br#"<!doctype html><html><head><link rel="stylesheet" href="style.css"><link rel="stylesheet" href="_shared/theme.css"></head><body><script src="app.js"></script><img src="pic.svg"></body></html>"#,
        );
        host.write_file(
            "deltaapp",
            "style.css",
            b"body { background: url(\"_shared/tile.svg\"); }",
        );
        host.write_file("deltaapp", "app.js", b"console.log(\"delta-v1\");");
        host.write_file("deltaapp", "pic.svg", b"<svg>pic</svg>");
        host.write_file("deltaapp", "secret.txt", b"not referenced");
        let shared = host.root.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("tile.svg"), b"<svg>shared-tile</svg>").unwrap();
        std::fs::write(shared.join("theme.css"), b":root { --accent: red; }").unwrap();

        let first = host.get("/a/deltaapp/__future_remote_manifest");
        assert_eq!(first.status, 200);
        let first = first.json().unwrap();
        assert_eq!(first["appId"], "deltaapp");
        assert_eq!(first["entry"], "index.html");
        let revision = first["revision"].as_str().unwrap();
        assert_eq!(revision.len(), 64);
        let resources = first["resources"].as_array().unwrap();
        let path_of = |resources: &[Value], path: &str| {
            resources
                .iter()
                .find(|resource| resource["path"] == path)
                .cloned()
                .unwrap_or_else(|| panic!("missing resource {path}"))
        };
        let app_js = path_of(resources, "app.js");
        let asset_url = app_js["url"].as_str().unwrap().to_string();
        let asset_hash = app_js["hash"].as_str().unwrap().to_string();
        assert_eq!(asset_hash.len(), 64);
        for path in [
            "index.html",
            "style.css",
            "pic.svg",
            "_shared/tile.svg",
            "_shared/theme.css",
        ] {
            path_of(resources, path);
        }
        for absent in ["app.json", "server.ts", "secret.txt"] {
            assert!(resources.iter().all(|resource| resource["path"] != absent));
        }
        let unique: Vec<String> = {
            let mut hashes: Vec<String> = resources
                .iter()
                .map(|resource| resource["hash"].as_str().unwrap().to_string())
                .collect();
            hashes.sort();
            hashes.dedup();
            hashes
        };
        let missing: Vec<String> = first["missing"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hash| hash.as_str().unwrap().to_string())
            .collect();
        assert_eq!(missing.len(), unique.len());
        assert_eq!(first["unchanged"], 0);

        // Content-addressed asset route serves the exact bytes and is immutable.
        let asset = host.get(&asset_url);
        assert_eq!(asset.status, 200);
        assert_eq!(asset.body, b"console.log(\"delta-v1\");");
        let asset_etag = format!("\"{asset_hash}\"");
        assert_eq!(header(&asset, "etag"), Some(asset_etag.as_str()));
        assert!(header(&asset, "cache-control")
            .unwrap_or("")
            .contains("immutable"));
        let not_modified = host.get_with(
            &asset_url,
            &[("if-none-match", &format!("\"{asset_hash}\""))],
        );
        assert_eq!(not_modified.status, 304);
        let manifest_not_modified = host.get_with(
            "/a/deltaapp/__future_remote_manifest",
            &[("if-none-match", &format!("W/\"{revision}\""))],
        );
        assert_eq!(manifest_not_modified.status, 304);

        // A client that cached every hash sees an empty missing list.
        let have = unique.join(",");
        let cached = host
            .get(&format!("/a/deltaapp/__future_remote_manifest?have={have}"))
            .json()
            .unwrap();
        assert!(cached["missing"].as_array().unwrap().is_empty());
        assert_eq!(cached["unchanged"].as_u64().unwrap(), unique.len() as u64);

        // Single resource change: only app.js changes hash and is reported missing.
        host.write_file("deltaapp", "app.js", b"console.log(\"delta-v2-longer\");");
        let second = host
            .get(&format!("/a/deltaapp/__future_remote_manifest?have={have}"))
            .json()
            .unwrap();
        assert_ne!(second["revision"].as_str().unwrap(), revision);
        let second_resources = second["resources"].as_array().unwrap();
        let changed = path_of(second_resources, "app.js");
        assert_ne!(changed["hash"].as_str().unwrap(), asset_hash);
        for path in [
            "index.html",
            "style.css",
            "pic.svg",
            "_shared/tile.svg",
            "_shared/theme.css",
        ] {
            assert_eq!(
                path_of(second_resources, path)["hash"],
                path_of(resources, path)["hash"],
                "{path} must keep its hash"
            );
        }
        let second_missing: Vec<&str> = second["missing"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hash| hash.as_str().unwrap())
            .collect();
        assert_eq!(second_missing, vec![changed["hash"].as_str().unwrap()]);
        let changed_asset = host.get(changed["url"].as_str().unwrap());
        assert_eq!(changed_asset.status, 200);
        assert_eq!(changed_asset.body, b"console.log(\"delta-v2-longer\");");

        // Path traversal and unknown/uppercase hashes are rejected.
        let bridge = host.get("/a/deltaapp/__future_remote_bridge?token=abc&theme=dark");
        assert_eq!(bridge.status, 200);
        let bridge_body = String::from_utf8_lossy(&bridge.body);
        assert!(bridge_body.contains("\"token\":\"abc\""), "{bridge_body}");
        assert!(bridge_body.contains("\"theme\":\"dark\""), "{bridge_body}");
        assert_eq!(host.get("/a/deltaapp/__future_remote_bridge").status, 200);
        for bad in [
            "/a/deltaapp/__future_remote_asset/../app.json",
            "/a/deltaapp/__future_remote_asset/%2e%2e%2fapp.json",
            "/a/deltaapp/__future_remote_asset/..%2F..%2Fserver.ts",
            "/a/deltaapp/__future_remote_asset/",
            "/a/deltaapp/__future_remote_asset/0000000000000000000000000000000000000000000000000000000000000000",
        ] {
            let response = host.get(bad);
            assert_eq!(response.status, 404, "{bad} returned {}", response.status);
        }
        let upper = changed["hash"].as_str().unwrap().to_uppercase();
        assert_eq!(
            host.get(&format!("/a/deltaapp/__future_remote_asset/{upper}"))
                .status,
            404
        );
        let with_query = host.get(&format!(
            "{}?path=../../server.ts",
            changed["url"].as_str().unwrap()
        ));
        assert_eq!(with_query.status, 200);
        assert_eq!(with_query.body, b"console.log(\"delta-v2-longer\");");

        // Cache stats route, backend reload invalidation and unload invalidation.
        let stats = host
            .get_with(
                "/__apps/remote-resource-cache",
                &[("x-app-host-token", &host.token)],
            )
            .json()
            .unwrap();
        assert_eq!(stats["entries"], 1);
        assert!(stats["bytes"].as_u64().unwrap() > 0);
        let token = host.session("deltaapp");
        assert_eq!(host.api("deltaapp", &token, "/__health").status, 200);
        std::thread::sleep(std::time::Duration::from_millis(20));
        host.write_file(
            "deltaapp",
            "server.ts",
            b"export const routes = {};\n// reloaded backend\n",
        );
        assert_eq!(host.api("deltaapp", &token, "/__health").status, 200);
        let stats = host
            .get_with(
                "/__apps/remote-resource-cache",
                &[("x-app-host-token", &host.token)],
            )
            .json()
            .unwrap();
        assert_eq!(stats["entries"], 0, "backend reload clears resource cache");
        assert_eq!(host.get("/a/deltaapp/__future_remote_manifest").status, 200);
        host.unload("deltaapp");
        let stats = host
            .get_with(
                "/__apps/remote-resource-cache",
                &[("x-app-host-token", &host.token)],
            )
            .json()
            .unwrap();
        assert_eq!(stats["entries"], 0, "unload clears resource cache");
    }

    #[test]
    fn worker_isolation_contract() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let script = manifest_dir.join("src/apps/runtime/worker_isolation.test.mjs");
        let main = manifest_dir.join("src/apps/runtime/main.ts");
        let interpreter = discover().expect("app runtime interpreter");
        let args = serde_json::to_string(&interpreter.extra_args).expect("runtime args serialize");
        let output = std::process::Command::new(&interpreter.program)
            .args(&interpreter.extra_args)
            .arg(&script)
            .arg(&main)
            .env("FUTURE_WORKER_TEST_RUNTIME_ARGS", args)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run worker isolation test");
        assert!(
            output.status.success(),
            "worker isolation test failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn isolated_slow_sync_route_does_not_block_other_apps() {
        let host = IsolatedHost::start("worker-slow");
        host.write_app_isolated(
            "slowapp",
            r#"
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { isMainThread } from "node:worker_threads";
export const routes = {
  "GET /slow": (req) => {
    writeFileSync(join(req.dataDir, "started"), "1");
    const end = Date.now() + 900;
    while (Date.now() < end) {}
    return { ok: true, isMainThread };
  },
};
"#,
        );
        host.write_app(
            "fastapp",
            r#"
import { isMainThread } from "node:worker_threads";
export const routes = {
  "GET /fast": () => ({ ok: true, isMainThread }),
};
"#,
        );
        let slow_token = host.session("slowapp");
        let fast_token = host.session("fastapp");
        let base = host.base();
        let auth = format!("Bearer {slow_token}");
        let slow_thread = std::thread::spawn(move || {
            let url = format!("{base}/a/slowapp/api/slow");
            request("GET", &url, &[("authorization", &auth)], None).expect("slow request")
        });
        let marker = host.root.join("slowapp").join("data").join("started");
        let started = std::time::Instant::now();
        while !marker.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "slow handler did not start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let fast_started = std::time::Instant::now();
        let fast = host.api("fastapp", &fast_token, "/fast");
        let fast_elapsed = fast_started.elapsed();
        assert_eq!(fast.status, 200);
        assert_eq!(fast.json().unwrap()["isMainThread"], true);
        assert!(
            fast_elapsed < Duration::from_millis(500),
            "fast route took {fast_elapsed:?} while the isolated worker was blocked"
        );
        let slow = slow_thread.join().unwrap();
        assert_eq!(slow.status, 200);
        let slow_body = slow.json().unwrap();
        assert_eq!(slow_body["ok"], true);
        assert_eq!(slow_body["isMainThread"], false);
        let health = host.health();
        assert_eq!(health["isolation"]["enabled"], true);
        let workers = health["isolation"]["workers"].as_array().unwrap();
        assert!(workers.iter().any(|id| id == "slowapp"), "{health}");
        assert!(health["isolation"]["spawns"].as_u64().unwrap() >= 1);
    }

    #[test]
    fn isolated_worker_crash_falls_back_to_in_process() {
        let host = IsolatedHost::start("worker-fallback");
        host.write_app_isolated(
            "crashapp",
            r#"
import { isMainThread } from "node:worker_threads";
if (!isMainThread) process.exit(1);
export const routes = {
  "GET /ping": () => ({ ok: true, isMainThread }),
};
"#,
        );
        let token = host.session("crashapp");
        let response = host.api("crashapp", &token, "/ping");
        assert_eq!(response.status, 200);
        let body = response.json().unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["isMainThread"], true);
        let health = host.health();
        let isolation = &health["isolation"];
        assert!(isolation["fallbacks"].as_u64().unwrap() >= 1, "{health}");
        assert!(isolation["crashes"].as_u64().unwrap() >= 1, "{health}");
        let workers = isolation["workers"].as_array().unwrap();
        assert!(!workers.iter().any(|id| id == "crashapp"), "{health}");
        let second = host.api("crashapp", &token, "/ping");
        assert_eq!(second.status, 200);
    }

    #[test]
    fn health_reports_cache_budgets_and_keeps_existing_fields() {
        let host = IsolatedHost::start("status-budgets");
        let health = host.health();
        assert_eq!(health["ok"], true);
        assert!(health["pid"].as_u64().is_some(), "{health}");
        assert!(health["port"].as_u64().unwrap_or(0) > 0, "{health}");
        assert!(health["startedAt"].as_u64().is_some(), "{health}");
        for key in [
            "routeEntries",
            "routeBytes",
            "htmlEntries",
            "htmlBytes",
            "remoteResourceEntries",
            "remoteResourceBytes",
        ] {
            assert!(
                health["caches"][key].as_u64().is_some(),
                "missing caches.{key}: {health}"
            );
        }
        let budgets = &health["caches"]["budgets"];
        assert_eq!(budgets["routeEntries"], 64);
        assert_eq!(budgets["routeAppBytes"], 4 * 1024 * 1024);
        assert_eq!(budgets["routeTotalBytes"], 32 * 1024 * 1024);
        assert_eq!(budgets["htmlEntries"], 32);
        assert_eq!(budgets["htmlBytes"], 8 * 1024 * 1024);
        assert_eq!(budgets["remoteResourceEntries"], 16);
        assert_eq!(budgets["remoteResourceBytes"], 16 * 1024 * 1024);
        assert!(health["idle"]["thresholdMs"].as_u64().is_some(), "{health}");
        assert!(health["isolation"]["enabled"].is_boolean(), "{health}");
    }

    #[test]
    fn versions_compare_like_versions() {
        assert_eq!(parse_version("v26.3.0"), Some((26, 3, 0)));
        assert_eq!(parse_version("22.6.0"), Some((22, 6, 0)));
        assert_eq!(parse_version("22.5.1"), Some((22, 5, 1)));
        assert_eq!(parse_version("1.3.11"), Some((1, 3, 11)));
        assert!(parse_version("22.6.0") >= Some((22, 6, 0)));
    }

    const MIB: usize = 1024 * 1024;

    fn header<'a>(response: &'a LoopbackResponse, name: &str) -> Option<&'a str> {
        response
            .headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn cache_state(response: &LoopbackResponse) -> &str {
        header(response, "x-app-cache").expect("X-App-Cache header")
    }

    /// A private app-host process with its own home and port, so cache tests
    /// never share state with each other or with the user's running service.
    struct IsolatedHost {
        child: Child,
        root: PathBuf,
        port: u16,
        token: String,
    }

    impl IsolatedHost {
        fn start(name: &str) -> Self {
            Self::start_with(name, &[], false)
        }

        fn start_with_env(name: &str, env: &[(&str, &str)]) -> Self {
            Self::start_with(name, env, false)
        }

        fn start_with(name: &str, env: &[(&str, &str)], watch_parent: bool) -> Self {
            let root = std::env::temp_dir()
                .join(format!("futureos-app-cache-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let main = runtime::ensure_runtime(&root).unwrap();
            let interpreter = discover().expect("app runtime interpreter");
            let token = format!("cache-test-token-{name}");
            let mut command = Command::new(&interpreter.program);
            command
                .args(&interpreter.extra_args)
                .arg(&main)
                .arg("--port")
                .arg("0")
                .arg("--home")
                .arg(&root)
                .arg("--token")
                .arg(&token)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .stdin(if watch_parent {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .no_window();
            for (key, value) in env {
                command.env(key, value);
            }
            if watch_parent {
                command.arg("--watch-parent");
            }
            let mut child = command.spawn().expect("start app host");
            let stdout = child.stdout.take().expect("piped stdout");
            let mut line = String::new();
            BufReader::new(stdout)
                .read_line(&mut line)
                .expect("ready line");
            let port = serde_json::from_str::<Value>(line.trim())
                .ok()
                .and_then(|value| value.get("port").and_then(Value::as_u64))
                .expect("ready port") as u16;
            Self {
                child,
                root,
                port,
                token,
            }
        }

        fn base(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        fn write_app(&self, id: &str, backend: &str) {
            let dir = self.root.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let manifest = serde_json::to_vec(&json!({
                "id": id,
                "title": id,
                "backend": "server.ts",
            }))
            .unwrap();
            std::fs::write(dir.join("app.json"), manifest).unwrap();
            std::fs::write(dir.join("server.ts"), backend).unwrap();
        }

        fn write_app_isolated(&self, id: &str, backend: &str) {
            let dir = self.root.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let manifest = serde_json::to_vec(&json!({
                "id": id,
                "title": id,
                "backend": "server.ts",
                "isolate": true,
            }))
            .unwrap();
            std::fs::write(dir.join("app.json"), manifest).unwrap();
            std::fs::write(dir.join("server.ts"), backend).unwrap();
        }

        fn write_file(&self, id: &str, name: &str, bytes: &[u8]) {
            std::fs::write(self.root.join(id).join(name), bytes).unwrap();
        }

        fn health(&self) -> Value {
            health_with(&self.base(), &self.token).expect("app host health")
        }

        fn cache_stats(&self) -> (u64, u64, u64, u64) {
            let value = self.health();
            let caches = value.get("caches").expect("cache stats in health");
            (
                caches["routeEntries"].as_u64().unwrap(),
                caches["routeBytes"].as_u64().unwrap(),
                caches["htmlEntries"].as_u64().unwrap(),
                caches["htmlBytes"].as_u64().unwrap(),
            )
        }

        fn session(&self, id: &str) -> String {
            mint_with(&self.base(), &self.token, id).expect("app session")
        }

        fn api(&self, id: &str, token: &str, path: &str) -> LoopbackResponse {
            let url = format!("{}/a/{id}/api{path}", self.base());
            let auth = format!("Bearer {token}");
            request("GET", &url, &[("authorization", &auth)], None).expect("api request")
        }

        fn get(&self, path: &str) -> LoopbackResponse {
            self.get_with(path, &[])
        }

        fn get_with(&self, path: &str, headers: &[(&str, &str)]) -> LoopbackResponse {
            request("GET", &format!("{}{path}", self.base()), headers, None).expect("get")
        }

        fn post(&self, path: &str, body: &Value) -> LoopbackResponse {
            let bytes = serde_json::to_vec(body).unwrap();
            request(
                "POST",
                &format!("{}{path}", self.base()),
                &[
                    ("x-app-host-token", &self.token),
                    ("content-type", "application/json"),
                ],
                Some(&bytes),
            )
            .expect("post")
        }

        fn unload(&self, id: &str) {
            let response = self.post("/__apps/unload", &json!({ "app": id }));
            assert_eq!(response.status, 200, "unload {id}");
        }

        fn idle(&self) -> Value {
            self.health()
                .get("idle")
                .cloned()
                .expect("idle stats in health")
        }

        fn wait_for_idle_unloaded(&self, at_least: u64) -> Value {
            let started = std::time::Instant::now();
            loop {
                let idle = self.idle();
                if idle["unloaded"].as_u64().unwrap_or(0) >= at_least {
                    return idle;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "idle unload did not reach {at_least}: {idle}"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    impl Drop for IsolatedHost {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    const BLOB_BACKEND: &str = r#"
const routes = {
  "GET /blob": {
    cacheMs: 600000,
    handler: (req) => Buffer.alloc(Number(req.query.get("bytes") ?? 1024), 97),
  },
  "GET /tiny": { cacheMs: 600000, handler: () => "ok" },
};
export { routes };
"#;

    #[test]
    fn route_cache_respects_byte_budgets_lru_and_oversize() {
        let host = IsolatedHost::start("route-budget");
        host.write_app("cacheapp", BLOB_BACKEND);
        let token = host.session("cacheapp");
        let blob = |key: &str, bytes: usize| {
            let response = host.api(
                "cacheapp",
                &token,
                &format!("/blob?key={key}&bytes={bytes}"),
            );
            assert_eq!(response.status, 200);
            assert_eq!(response.body.len(), bytes);
            cache_state(&response).to_string()
        };
        // Four 1 MiB responses fill the per-app 4 MiB budget.
        for key in ["a", "b", "c", "d"] {
            assert_eq!(blob(key, MIB), "miss");
        }
        assert_eq!(host.cache_stats(), (4, 4 * MIB as u64, 0, 0));
        // A hit moves "a" to newest, so adding "e" evicts "b".
        assert_eq!(blob("a", MIB), "hit");
        assert_eq!(blob("e", MIB), "miss");
        assert_eq!(host.cache_stats(), (4, 4 * MIB as u64, 0, 0));
        assert_eq!(blob("b", MIB), "miss");
        assert_eq!(blob("a", MIB), "hit");
        // Larger than the per-app budget: not kept, and leaves current entries alone.
        let oversize = 4 * MIB + 1;
        assert_eq!(blob("huge", oversize), "miss");
        assert_eq!(blob("huge", oversize), "miss");
        assert_eq!(blob("a", MIB), "hit");
        // Exactly the per-app budget fits, evicting the other entries of the app.
        assert_eq!(blob("exact", 4 * MIB), "miss");
        assert_eq!(blob("exact", 4 * MIB), "hit");
        assert_eq!(host.cache_stats(), (1, 4 * MIB as u64, 0, 0));
    }

    #[test]
    fn route_cache_keeps_the_entry_cap_as_a_fallback() {
        let host = IsolatedHost::start("route-entry-cap");
        host.write_app("tinyapp", BLOB_BACKEND);
        let token = host.session("tinyapp");
        let tiny = |key: usize| {
            let response = host.api("tinyapp", &token, &format!("/tiny?key={key}"));
            assert_eq!(response.status, 200);
            assert_eq!(response.body, b"ok");
            cache_state(&response).to_string()
        };
        for key in 0..64 {
            assert_eq!(tiny(key), "miss");
        }
        assert_eq!(host.cache_stats(), (64, 128, 0, 0));
        assert_eq!(tiny(64), "miss");
        assert_eq!(host.cache_stats(), (64, 128, 0, 0));
        assert_eq!(tiny(0), "miss");
        assert_eq!(tiny(64), "hit");
    }

    const FOUR_MIB_BACKEND: &str = r#"
const payload = Buffer.alloc(4 * 1024 * 1024, 97);
export const routes = {
  "GET /blob": { cacheMs: 600000, handler: () => payload },
};
"#;

    #[test]
    fn route_cache_respects_the_global_byte_budget() {
        let host = IsolatedHost::start("route-global");
        let tokens: Vec<String> = (0..9)
            .map(|index| {
                let id = format!("app{index}");
                host.write_app(&id, FOUR_MIB_BACKEND);
                host.session(&id)
            })
            .collect();
        let fetch = |index: usize| {
            let id = format!("app{index}");
            let response = host.api(&id, &tokens[index], "/blob");
            assert_eq!(response.status, 200);
            assert_eq!(response.body.len(), 4 * MIB);
            cache_state(&response).to_string()
        };
        for index in 0..8 {
            assert_eq!(fetch(index), "miss");
        }
        assert_eq!(host.cache_stats(), (8, 32 * MIB as u64, 0, 0));
        // The ninth app pushes the cache past 32 MiB; the oldest app is evicted.
        assert_eq!(fetch(8), "miss");
        assert_eq!(host.cache_stats(), (8, 32 * MIB as u64, 0, 0));
        assert_eq!(fetch(2), "hit");
        assert_eq!(fetch(0), "miss");
        assert_eq!(fetch(1), "miss");
        assert_eq!(host.cache_stats(), (8, 32 * MIB as u64, 0, 0));
    }

    #[test]
    fn unloading_an_app_clears_its_route_cache() {
        let host = IsolatedHost::start("route-unload");
        host.write_app("unloadapp", BLOB_BACKEND);
        let token = host.session("unloadapp");
        let path = "/blob?key=x&bytes=1024";
        assert_eq!(cache_state(&host.api("unloadapp", &token, path)), "miss");
        assert_eq!(cache_state(&host.api("unloadapp", &token, path)), "hit");
        host.unload("unloadapp");
        assert_eq!(host.cache_stats(), (0, 0, 0, 0));
        let fresh_token = host.session("unloadapp");
        assert_eq!(
            cache_state(&host.api("unloadapp", &fresh_token, path)),
            "miss"
        );
    }

    #[test]
    fn reloading_a_backend_drops_the_app_route_cache() {
        let host = IsolatedHost::start("route-reload");
        host.write_app("reloadapp", BLOB_BACKEND);
        let token = host.session("reloadapp");
        let path = "/blob?key=x&bytes=1024";
        assert_eq!(cache_state(&host.api("reloadapp", &token, path)), "miss");
        assert_eq!(cache_state(&host.api("reloadapp", &token, path)), "hit");
        host.write_file(
            "reloadapp",
            "server.ts",
            br#"
const routes = {
  "GET /blob": { cacheMs: 600000, handler: () => Buffer.alloc(2048, 98) },
};
export { routes };
"#,
        );
        let server = host.root.join("reloadapp").join("server.ts");
        let modified = std::fs::metadata(&server).unwrap().modified().unwrap()
            + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&server)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let after = host.api("reloadapp", &token, path);
        assert_eq!(after.status, 200);
        assert_eq!(after.body.len(), 2048);
        assert_eq!(cache_state(&after), "miss");
        assert_eq!(host.cache_stats(), (1, 2048, 0, 0));
    }

    fn html_document(size: usize) -> Vec<u8> {
        let head = "<head></head>";
        let mut html = String::with_capacity(size);
        html.push_str(head);
        html.push_str(&"x".repeat(size - head.len()));
        html.into_bytes()
    }

    #[test]
    fn html_cache_enforces_byte_budget_lru_and_etag() {
        let host = IsolatedHost::start("html-budget");
        host.write_app("htmlapp", "export const routes = {};\n");
        let sizes: Vec<usize> = (0..9)
            .map(|index| if index == 1 { 700_000 } else { 1_000_000 })
            .collect();
        for (index, size) in sizes.iter().enumerate() {
            let name = format!("page-{index}.html");
            host.write_file("htmlapp", &name, &html_document(*size));
        }
        let fetch = |index: usize| {
            let response = host.get(&format!("/a/htmlapp/page-{index}.html"));
            assert_eq!(response.status, 200);
            assert_eq!(response.content_length, Some(response.body.len()));
            assert!(header(&response, "etag").is_some());
            response
        };
        let mut rendered = Vec::new();
        for index in 0..8 {
            rendered.push(fetch(index).body.len());
        }
        let initial: u64 = rendered.iter().map(|size| *size as u64).sum();
        assert_eq!(host.cache_stats(), (0, 0, 8, initial));
        // Touch page 0, then add a ninth page: memory budget evicts page 1.
        assert_eq!(fetch(0).body.len(), rendered[0]);
        let ninth = fetch(8).body.len();
        let expected: u64 = rendered[0] as u64
            + rendered[2..].iter().map(|size| *size as u64).sum::<u64>()
            + ninth as u64;
        assert_eq!(host.cache_stats(), (0, 0, 8, expected));
        let first = fetch(0);
        let etag = header(&first, "etag").unwrap().to_string();
        let not_modified = host.get_with("/a/htmlapp/page-0.html", &[("if-none-match", &etag)]);
        assert_eq!(not_modified.status, 304);
        assert!(not_modified.body.is_empty());
        // The evicted page still serves with matching Content-Length and ETag.
        assert_eq!(fetch(1).body.len(), rendered[1]);
        // Unload clears this app's HTML cache entries.
        host.unload("htmlapp");
        assert_eq!(host.cache_stats(), (0, 0, 0, 0));
        assert_eq!(fetch(0).body.len(), rendered[0]);
        assert_eq!(host.cache_stats(), (0, 0, 1, rendered[0] as u64));
    }

    fn logged_backend(log: &Path) -> String {
        let log_json = serde_json::to_string(&log.display().to_string()).unwrap();
        format!(
            r#"
import {{ appendFileSync }} from "node:fs";
const logFile = {log_json};
appendFileSync(logFile, "import\n");
export function dispose() {{ appendFileSync(logFile, "dispose\n"); }}
let db = null;
export const routes = {{
  "GET /ping": async (req) => {{
    if (!db) db = await req.openDb("app");
    db.run("CREATE TABLE IF NOT EXISTS hits (x INTEGER)");
    db.run("INSERT INTO hits (x) VALUES (1)");
    return {{ ok: true, rows: db.get("SELECT COUNT(*) AS n FROM hits").n }};
  }},
}};
"#
        )
    }

    fn loaded_contains(idle: &Value, id: &str) -> bool {
        idle["loadedApps"]
            .as_array()
            .map(|apps| apps.iter().any(|value| value == id))
            .unwrap_or(false)
    }

    #[test]
    fn idle_reclaims_backend_module_closes_db_and_reloads_with_same_session() {
        let host =
            IsolatedHost::start_with_env("idle-reclaim", &[("FUTURE_APP_IDLE_UNLOAD_MS", "150")]);
        let log = host.root.join("events.log");
        host.write_app("idleapp", &logged_backend(&log));
        let token = host.session("idleapp");
        let first = host.api("idleapp", &token, "/ping");
        assert_eq!(first.status, 200);
        assert_eq!(first.json().unwrap()["rows"], 1);
        let idle = host.idle();
        assert_eq!(idle["thresholdMs"], 150);
        assert_eq!(idle["unloaded"], 0);
        assert_eq!(idle["dbsClosed"], 0);
        assert!(loaded_contains(&idle, "idleapp"), "{idle}");

        let idle = host.wait_for_idle_unloaded(1);
        assert_eq!(idle["dbsClosed"], 1, "{idle}");
        assert!(!loaded_contains(&idle, "idleapp"), "{idle}");
        let events = std::fs::read_to_string(&log).unwrap();
        assert_eq!(events.matches("import").count(), 1, "{events}");
        assert_eq!(events.matches("dispose").count(), 1, "{events}");

        // The session survives idle reclaim; the next request re-imports the
        // backend transparently and the persisted rows are still there.
        let second = host.api("idleapp", &token, "/ping");
        assert_eq!(second.status, 200);
        assert_eq!(second.json().unwrap()["rows"], 2);
        let events = std::fs::read_to_string(&log).unwrap();
        assert_eq!(events.matches("import").count(), 2, "{events}");
        let idle = host.idle();
        assert_eq!(idle["unloaded"], 1);
        assert!(loaded_contains(&idle, "idleapp"), "{idle}");
    }

    #[test]
    fn an_active_request_is_not_reclaimed_until_it_finishes() {
        let host =
            IsolatedHost::start_with_env("idle-active", &[("FUTURE_APP_IDLE_UNLOAD_MS", "120")]);
        host.write_app(
            "slowapp",
            r#"
export const routes = {
  "GET /slow": async () => {
    await new Promise((resolve) => setTimeout(resolve, 450));
    return { ok: true };
  },
};
"#,
        );
        let token = host.session("slowapp");
        let base = host.base();
        let auth = format!("Bearer {token}");
        let request_thread = std::thread::spawn(move || {
            let url = format!("{base}/a/slowapp/api/slow");
            request("GET", &url, &[("authorization", &auth)], None).expect("slow request")
        });
        // Well past the 120 ms threshold while the request is still running.
        std::thread::sleep(Duration::from_millis(250));
        let idle = host.idle();
        assert_eq!(idle["unloaded"], 0, "in-flight request protected: {idle}");
        assert!(loaded_contains(&idle, "slowapp"), "{idle}");
        let response = request_thread.join().unwrap();
        assert_eq!(response.status, 200);

        let idle = host.wait_for_idle_unloaded(1);
        assert!(!loaded_contains(&idle, "slowapp"), "{idle}");
    }

    #[test]
    fn page_and_remote_bundle_requests_refresh_activity_and_unload_interoperates() {
        // A wide idle window leaves enough slack for CI scheduler jitter: the
        // reads still span past the threshold, but one late wake-up cannot
        // reclaim the app between two reads.
        let host =
            IsolatedHost::start_with_env("idle-touch", &[("FUTURE_APP_IDLE_UNLOAD_MS", "600")]);
        let log = host.root.join("events.log");
        host.write_app("touchapp", &logged_backend(&log));
        host.write_file(
            "touchapp",
            "index.html",
            b"<!doctype html><html><head></head><body>hi</body></html>",
        );
        host.session("touchapp");
        // Static page reads every 100 ms stretch past the 600 ms idle window.
        for _ in 0..7 {
            let page = host.get("/a/touchapp/");
            assert_eq!(page.status, 200);
            std::thread::sleep(Duration::from_millis(100));
        }
        let idle = host.idle();
        assert_eq!(
            idle["unloaded"], 0,
            "static reads refreshed activity: {idle}"
        );
        // A remote bundle request also refreshes activity.
        let remote = host.get("/a/touchapp/__future_remote?token=x");
        assert_eq!(remote.status, 200);
        std::thread::sleep(Duration::from_millis(90));
        let idle = host.idle();
        assert_eq!(
            idle["unloaded"], 0,
            "remote bundle refreshed activity: {idle}"
        );
        // Remote resource manifest and asset requests refresh activity too.
        let manifest = host
            .get("/a/touchapp/__future_remote_manifest")
            .json()
            .expect("remote manifest");
        let first_url = manifest["resources"][0]["url"]
            .as_str()
            .expect("resource url")
            .to_string();
        assert_eq!(host.get(&first_url).status, 200);
        std::thread::sleep(Duration::from_millis(90));
        let idle = host.idle();
        assert_eq!(
            idle["unloaded"], 0,
            "remote resource sync refreshed activity: {idle}"
        );
        // Stop touching the app: it is reclaimed once the threshold passes.
        host.wait_for_idle_unloaded(1);
        // Manual control-plane unload after idle reclaim, then reload; the
        // reloaded app is itself reclaimed again — the two paths do not break
        // each other.
        host.unload("touchapp");
        let fresh = host.session("touchapp");
        assert_eq!(host.api("touchapp", &fresh, "/ping").status, 200);
        let idle = host.wait_for_idle_unloaded(2);
        assert!(!loaded_contains(&idle, "touchapp"), "{idle}");
        let events = std::fs::read_to_string(&log).unwrap();
        assert!(events.matches("dispose").count() >= 2, "{events}");
    }

    #[test]
    fn idle_sweeper_does_not_block_stdin_shutdown() {
        let mut host = IsolatedHost::start_with(
            "idle-shutdown",
            &[("FUTURE_APP_IDLE_UNLOAD_MS", "100")],
            true,
        );
        host.write_app(
            "shutdownapp",
            "export const routes = { \"GET /ping\": () => \"ok\" };\n",
        );
        let token = host.session("shutdownapp");
        assert_eq!(host.api("shutdownapp", &token, "/ping").status, 200);
        drop(host.child.stdin.take());
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = host.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                started.elapsed() < Duration::from_secs(4),
                "app host stayed alive after stdin closed"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "exit status {status}");
    }

    struct ReclaimRoot {
        root: PathBuf,
    }

    impl ReclaimRoot {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock after the epoch")
                .as_nanos();
            let root = std::env::temp_dir().join(format!(
                "futureos-app-runtime-{name}-{}-{stamp}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self { root }
        }

        fn path(&self) -> &Path {
            &self.root
        }
    }

    impl Drop for ReclaimRoot {
        fn drop(&mut self) {
            for pid in test_runtime_pids(&self.root) {
                let _ = future_rpc::instance_lock::terminate_process(pid);
            }
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Runtime processes whose argv names this apps root, for the regression
    /// assertion that exactly one survives. Kept independent of production
    /// helpers so the same test also runs against the old supervisor code.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn test_runtime_pids(root: &Path) -> Vec<u32> {
        let mut pids = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return pids;
        };
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
                continue;
            };
            if raw.is_empty() {
                continue;
            }
            let args: Vec<String> = raw
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect();
            let home = args
                .windows(2)
                .any(|pair| pair[0] == "--home" && Path::new(&pair[1]) == root);
            let entry = args.iter().any(|arg| {
                let path = Path::new(arg);
                path.file_name().and_then(|name| name.to_str()) == Some("main.ts")
                    && path.starts_with(root.join(".runtime"))
            });
            if home && entry {
                pids.push(pid);
            }
        }
        pids.sort_unstable();
        pids
    }

    #[cfg(all(unix, not(any(target_os = "linux", target_os = "android"))))]
    fn test_runtime_pids(root: &Path) -> Vec<u32> {
        let Ok(output) = Command::new("ps")
            .args(["-axww", "-o", "pid=,command="])
            .output()
        else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let root_text = root.to_string_lossy();
        let home = format!("--home {root_text}");
        let runtime_dir = root.join(".runtime");
        let runtime_text = runtime_dir.to_string_lossy();
        let mut pids = Vec::new();
        for line in text.lines() {
            let line = line.trim_start();
            let Some((pid, command)) = line.split_once(|c: char| c.is_whitespace()) else {
                continue;
            };
            let Ok(pid) = pid.parse::<u32>() else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            if command.contains(home.as_str())
                && command.contains(runtime_text.as_ref())
                && command.contains("main.ts")
            {
                pids.push(pid);
            }
        }
        pids.sort_unstable();
        pids
    }

    #[cfg(windows)]
    fn test_runtime_pids(root: &Path) -> Vec<u32> {
        let output = Command::new("powershell")
            .no_window()
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_Process | ForEach-Object { [string]$_.ProcessId + \"`t\" + [string]$_.CommandLine }",
            ])
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let root_text = root.to_string_lossy();
        let home = format!("--home {root_text}");
        let runtime_dir = root.join(".runtime");
        let runtime_text = runtime_dir.to_string_lossy();
        let mut pids = Vec::new();
        for line in text.lines() {
            let Some((pid, command)) = line.split_once('\t') else {
                continue;
            };
            let Ok(pid) = pid.trim().parse::<u32>() else {
                continue;
            };
            if pid == std::process::id() {
                continue;
            }
            if command.contains(home.as_str())
                && command.contains(runtime_text.as_ref())
                && command.contains("main.ts")
            {
                pids.push(pid);
            }
        }
        pids.sort_unstable();
        pids
    }

    #[cfg(not(any(unix, windows)))]
    fn test_runtime_pids(_root: &Path) -> Vec<u32> {
        Vec::new()
    }

    struct DetachedRuntime {
        pid: u32,
        port: u16,
        token: String,
    }

    fn spawn_detached_runtime(root: &Path) -> DetachedRuntime {
        std::fs::create_dir_all(root).unwrap();
        let main = runtime::ensure_runtime(root).unwrap();
        let interpreter = discover().expect("app runtime interpreter");
        let token = random_token();
        let mut command = Command::new(&interpreter.program);
        command
            .args(&interpreter.extra_args)
            .arg(&main)
            .arg("--port")
            .arg("0")
            .arg("--home")
            .arg(root)
            .arg("--token")
            .arg(&token)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .no_window();
        let mut child = command.spawn().expect("spawn detached runtime");
        let stdout = child.stdout.take().expect("piped stdout");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("ready line");
        let port = serde_json::from_str::<Value>(line.trim())
            .ok()
            .and_then(|value| value.get("port").and_then(Value::as_u64))
            .expect("ready port") as u16;
        let pid = child.id();
        // Reap it when it exits just as init would for a detached CLI host.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        DetachedRuntime { pid, port, token }
    }

    fn record_runtime_state(root: &Path, runtime: &DetachedRuntime, token: &str) {
        let state = json!({
            "pid": runtime.pid,
            "port": runtime.port,
            "token": token,
            "startedAt": now_millis(),
        });
        let path = state_path(root);
        std::fs::create_dir_all(path.parent().expect("state parent")).unwrap();
        std::fs::write(path, state.to_string()).unwrap();
    }

    fn empty_supervisor() -> Supervisor {
        Supervisor {
            child: None,
            info: None,
            token: String::new(),
            log_path: PathBuf::new(),
        }
    }

    #[test]
    fn healthy_recorded_runtime_is_reused_without_spawning_or_replacing_it() {
        let root = ReclaimRoot::new("reuse");
        let old = spawn_detached_runtime(root.path());
        record_runtime_state(root.path(), &old, &old.token);
        let mut supervisor = empty_supervisor();
        let (info, started) = supervisor.ensure(root.path(), true).unwrap();
        assert!(!started, "a healthy recorded runtime must be reused");
        assert_eq!(info.port, old.port);
        assert_eq!(supervisor.token, old.token);
        assert_eq!(test_runtime_pids(root.path()), vec![old.pid]);
        assert!(future_rpc::instance_lock::process_alive(old.pid));
    }

    #[test]
    fn stopping_an_adopted_detached_runtime_reclaims_it_before_restart() {
        let root = ReclaimRoot::new("adopted-stop");
        let old = spawn_detached_runtime(root.path());
        record_runtime_state(root.path(), &old, &old.token);
        let mut supervisor = empty_supervisor();
        let (info, started) = supervisor.ensure(root.path(), true).unwrap();
        assert!(!started);
        assert_eq!(info.port, old.port);
        assert_eq!(supervisor.token, old.token);

        // This is what `restart()` does after the desktop adopted a detached
        // CLI instance: stop the adopted service, then start a fresh one.
        supervisor.stop(root.path());
        assert!(
            !future_rpc::instance_lock::process_alive(old.pid),
            "stopping an adopted runtime left pid {} running",
            old.pid
        );
        let info = supervisor.start(root.path(), true).unwrap();
        assert_ne!(info.port, old.port);
        let new_pid = supervisor.child.as_ref().expect("owned child").id();
        assert_eq!(test_runtime_pids(root.path()), vec![new_pid]);
        supervisor.stop(root.path());
    }

    #[test]
    fn starting_without_state_reclaims_orphaned_runtime_for_same_root() {
        let root = ReclaimRoot::new("lost-state");
        let old = spawn_detached_runtime(root.path());
        // Simulate a lost state record: nothing names the old process.
        let mut supervisor = empty_supervisor();
        let (_, started) = supervisor.ensure(root.path(), true).unwrap();
        assert!(started);
        assert!(
            !future_rpc::instance_lock::process_alive(old.pid),
            "starting a new runtime left orphaned pid {} running",
            old.pid
        );
        let new_pid = supervisor.child.as_ref().expect("owned child").id();
        assert_eq!(test_runtime_pids(root.path()), vec![new_pid]);
        supervisor.stop(root.path());
    }

    #[test]
    fn starting_after_a_stale_record_reclaims_the_recorded_runtime() {
        let root = ReclaimRoot::new("stale-record");
        let old = spawn_detached_runtime(root.path());
        // A readable record whose token no longer answers: ensure() treats it
        // as stale and must not orphan the process it replaces.
        record_runtime_state(root.path(), &old, "wrong-token");
        let mut supervisor = empty_supervisor();
        let (_, started) = supervisor.ensure(root.path(), true).unwrap();
        assert!(started, "a stale record should start a fresh runtime");
        assert!(
            !future_rpc::instance_lock::process_alive(old.pid),
            "replacing a stale record left old pid {} running",
            old.pid
        );
        let new_pid = supervisor.child.as_ref().expect("owned child").id();
        assert_eq!(test_runtime_pids(root.path()), vec![new_pid]);
        supervisor.stop(root.path());
    }
}
