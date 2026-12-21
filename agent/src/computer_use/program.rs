//! Persistent JavaScript runtime for `computer_run_code`.
//!
//! Each session owns a worker thread with one Boa `Context`, so top-level
//! bindings, functions and app/window handles survive across calls. An idle
//! worker exits after [`SESSION_IDLE_TIMEOUT`] and the next call rebuilds a
//! fresh context, bounding per-session memory. The runtime exposes a `cua`
//! facade over the Computer Use helper (including DSH-style app and window
//! objects), timers, `console`, `process` and a tiny `require` for `fs` /
//! `path` / `os`.

use anyhow::{anyhow, Result};
use boa_engine::ast::declaration::{Binding, VariableList};
use boa_engine::ast::pattern::{ArrayPatternElement, ObjectPatternElement, Pattern};
use boa_engine::ast::{Declaration, Statement, StatementListItem};
use boa_engine::object::builtins::{JsArray, JsPromise};
use boa_engine::object::{JsObject, ObjectInitializer};
use boa_engine::parser::Parser;
use boa_engine::property::{Attribute, PropertyDescriptor};
use boa_engine::{js_string, Context, JsNativeError, JsResult, JsValue, NativeFunction, Source};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Screenshots attached from one program call. Kept small so a loop that
/// inspects every frame cannot blow up the next model request.
pub const MAX_PROGRAM_IMAGES: usize = 4;
/// Maximum total base64/data-URL bytes kept across the attached images of one
/// program call (and its observation slot). Older images are evicted first
/// and the output states explicitly what was omitted.
pub const MAX_PROGRAM_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// `cua.waitUntil` / `cua.expect` polling defaults and bounds.
const DEFAULT_WAIT_UNTIL_TIMEOUT_MS: u64 = 3_000;
const MAX_WAIT_UNTIL_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_WAIT_UNTIL_INTERVAL_MS: u64 = 100;
/// Remaining-time budget attached to each helper request made from one JS call.
const PROGRAM_CALL_BUDGET_MS: u64 = 25_000;

/// Text returned to the model from one program call.
const MAX_OUTPUT_CHARS: usize = 12_000;

/// Guard against accidental infinite loops inside a one-shot program.
const MAX_LOOP_ITERATIONS: u64 = 5_000_000;

/// Maximum wall-clock time a single call may spend waiting on JS timers.
const MAX_TIMER_WAIT: Duration = Duration::from_secs(30);

/// A persistent JS worker exits after this long without a call, releasing its
/// Boa context and thread. The next call starts a fresh context.
const SESSION_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone)]
pub struct ProgramResult {
    pub text: String,
    pub images: Vec<String>,
    /// Images dropped from this call's output by the image count/byte budget.
    pub images_omitted: usize,
    /// Total data-URL bytes attached to this call's output.
    pub image_bytes: usize,
}

/// Cumulative per-session image budget statistics for one JS program session.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SessionImageStats {
    pub calls: u64,
    pub images: u64,
    pub bytes: u64,
    pub omitted: u64,
    pub last_budget_images: usize,
    pub last_budget_bytes: usize,
}

pub type HelperCall = Arc<dyn Fn(&Value) -> Result<Value> + Send + Sync>;

/// Session working directory shared between a [`ProgramSession`] and its
/// worker's JS runtime. `process.cwd()` and relative `fs` paths resolve
/// against it; `None` falls back to the agent process directory.
type SharedCwd = Arc<parking_lot::RwLock<Option<PathBuf>>>;

struct ProgramEnv {
    call: HelperCall,
    output: RefCell<ProgramOutput>,
    timers: RefCell<TimerState>,
    versions: RefCell<VersionState>,
    cwd: SharedCwd,
    session_id: Option<String>,
    call_deadline: RefCell<Instant>,
}

/// Latest observation versions seen in helper responses, used to attach
/// `expectedFrameId` / `expectedTreeRevision` automatically.
#[derive(Default)]
struct VersionState {
    frame_ids: HashMap<String, u64>,
    tree_revisions: HashMap<String, u64>,
    last_frame_id: Option<u64>,
    last_tree_revision: Option<u64>,
}

#[derive(Default)]
struct ProgramOutput {
    lines: Vec<String>,
    chars: usize,
    truncated: bool,
    images: Vec<String>,
    image_bytes: usize,
    images_omitted: usize,
}

impl ProgramOutput {
    fn push(&mut self, line: String) {
        if self.chars >= MAX_OUTPUT_CHARS {
            self.truncated = true;
            return;
        }
        let remaining = MAX_OUTPUT_CHARS - self.chars;
        let kept: String = line.chars().take(remaining).collect();
        self.chars += kept.chars().count();
        if kept.chars().count() < line.chars().count() {
            self.truncated = true;
        }
        self.lines.push(kept);
    }

    fn push_image(&mut self, image: String) {
        self.push_image_with_limits(image, MAX_PROGRAM_IMAGES, MAX_PROGRAM_IMAGE_BYTES);
    }

    fn push_image_with_limits(&mut self, image: String, max_images: usize, max_bytes: usize) {
        if max_images == 0 {
            self.images_omitted += 1;
            return;
        }
        let mut omitted = 0usize;
        while !self.images.is_empty() && self.images.len() >= max_images {
            let removed = self.images.remove(0);
            self.image_bytes -= removed.len();
            omitted += 1;
        }
        while !self.images.is_empty() && self.image_bytes + image.len() > max_bytes {
            let removed = self.images.remove(0);
            self.image_bytes -= removed.len();
            omitted += 1;
        }
        if self.image_bytes + image.len() > max_bytes {
            // A single image larger than the whole budget is omitted cleanly
            // instead of being truncated (which would corrupt the base64).
            omitted += 1;
        } else {
            self.image_bytes += image.len();
            self.images.push(image);
        }
        self.images_omitted += omitted;
    }

    fn finish_text(&self) -> String {
        let mut text = self.lines.join("\n");
        if self.truncated {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str("...[inspect output truncated]");
        }
        if self.images_omitted > 0 {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!(
                "...[additional screenshots omitted to stay within the {MAX_PROGRAM_IMAGES}-image / {MAX_PROGRAM_IMAGE_BYTES}-byte image budget; oldest were evicted first]"
            ));
        }
        text
    }
}

#[derive(Default)]
struct TimerState {
    next_id: u64,
    entries: Vec<TimerEntry>,
}

struct TimerEntry {
    id: u64,
    due: Instant,
    interval: Option<Duration>,
}

impl TimerState {
    fn next_due(&self) -> Option<Instant> {
        self.entries.iter().map(|entry| entry.due).min()
    }

    fn remove(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != before
    }
}

/// Notice prepended to a call's output when the idle worker had already
/// exited and this call starts with a fresh JS context.
pub const RECYCLE_NOTICE: &str = "Note: the persistent JS context was recycled after being idle; top-level variables, functions and app/window handles were reset for this call.";

/// Persistent JS runtime owned by one agent session. Calls are serialized by
/// the worker thread; a new session starts with fresh globals.
pub struct ProgramSession {
    inner: Mutex<SessionState>,
    call: HelperCall,
    idle_timeout: Duration,
    cwd: SharedCwd,
    /// Stable helper session id: every helper request from this JS session
    /// carries it so helper frames/trees/receipts/images stay partitioned.
    session_id: String,
    image_stats: Mutex<SessionImageStats>,
    /// Per-session Computer Use opt-in. Global settings and this flag must
    /// both be enabled; the server flips it live when the user toggles the
    /// session switch, so a tool call already in flight can be fenced off.
    enabled: std::sync::atomic::AtomicBool,
}

struct SessionState {
    worker: Option<Worker>,
    /// Set after a call completed in this session, so the next worker spawn
    /// knows it replaced a recycled context and must tell the caller.
    has_run: bool,
}

struct Worker {
    tx: Sender<WorkerCommand>,
    _join: Option<JoinHandle<()>>,
}

struct WorkerCommand {
    code: String,
    reply: Sender<Result<ProgramResult>>,
}

impl Default for ProgramSession {
    fn default() -> Self {
        Self::new(Arc::new(crate::computer_use::call))
    }
}

impl ProgramSession {
    pub fn new(call: HelperCall) -> Self {
        Self::new_with_idle_timeout(call, SESSION_IDLE_TIMEOUT)
    }

    fn new_with_idle_timeout(call: HelperCall, idle_timeout: Duration) -> Self {
        Self::with_idle_timeout_and_cwd(call, idle_timeout, None)
    }

    /// A session whose `process.cwd()` and relative `require("fs")` paths
    /// resolve against the session's working directory.
    pub fn with_cwd(call: HelperCall, cwd: impl Into<PathBuf>) -> Self {
        Self::with_idle_timeout_and_cwd(call, SESSION_IDLE_TIMEOUT, Some(cwd.into()))
    }

    fn with_idle_timeout_and_cwd(
        call: HelperCall,
        idle_timeout: Duration,
        cwd: Option<PathBuf>,
    ) -> Self {
        Self {
            inner: Mutex::new(SessionState {
                worker: None,
                has_run: false,
            }),
            call,
            idle_timeout,
            cwd: Arc::new(parking_lot::RwLock::new(cwd)),
            session_id: fresh_program_session_id(),
            image_stats: Mutex::new(SessionImageStats {
                last_budget_images: MAX_PROGRAM_IMAGES,
                last_budget_bytes: MAX_PROGRAM_IMAGE_BYTES,
                ..SessionImageStats::default()
            }),
            // Standalone/test runtimes have no ServerSession gate; the owning
            // session sets this explicitly when it is created or restored.
            enabled: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// Stable helper session id for this JS program session.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Whether this session has opted into Computer Use. Callers combine this
    /// with the global setting; it is live so a mid-run toggle takes effect
    /// before the next tool call.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled
            .store(enabled, std::sync::atomic::Ordering::Release);
    }

    /// Cumulative image count/byte/omission statistics for this session.
    pub fn image_stats(&self) -> SessionImageStats {
        self.image_stats
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Keep the JS runtime's working directory in step with the session when
    /// the user switches the session's cwd mid-conversation.
    pub fn set_cwd(&self, cwd: impl Into<PathBuf>) {
        *self.cwd.write() = Some(cwd.into());
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        self.cwd.read().clone()
    }

    /// Run one program on this session's persistent JS context.
    pub fn run(&self, code: &str) -> Result<ProgramResult> {
        let mut recycled = false;
        let run_start = Instant::now();
        for _ in 0..2 {
            let lock_start = Instant::now();
            let tx = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let lock_ms = lock_start.elapsed().as_millis() as u64;
                if guard.worker.is_none() {
                    if guard.has_run {
                        recycled = true;
                    }
                    let spawn_start = Instant::now();
                    guard.worker = Some(Worker::spawn(
                        self.call.clone(),
                        self.idle_timeout,
                        self.cwd.clone(),
                        Some(self.session_id.clone()),
                    )?);
                    tracing::debug!(target: "future_agent::computer_use", lock_ms, spawn_ms = spawn_start.elapsed().as_millis() as u64, recycled, "computer_run_code worker spawned");
                } else {
                    tracing::debug!(target: "future_agent::computer_use", lock_ms, recycled, "computer_run_code reuses live worker");
                }
                guard
                    .worker
                    .as_ref()
                    .expect("worker initialized")
                    .tx
                    .clone()
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx
                .send(WorkerCommand {
                    code: code.to_string(),
                    reply: reply_tx,
                })
                .is_err()
            {
                // The worker died between calls; drop it and start a new one.
                self.inner.lock().unwrap_or_else(|e| e.into_inner()).worker = None;
                continue;
            }
            match reply_rx.recv() {
                Ok(result) => {
                    tracing::debug!(target: "future_agent::computer_use", elapsed_ms = run_start.elapsed().as_millis() as u64, "computer_run_code worker replied");
                    self.inner.lock().unwrap_or_else(|e| e.into_inner()).has_run = true;
                    let mut result = result?;
                    {
                        let mut stats = self
                            .image_stats
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        stats.calls = stats.calls.saturating_add(1);
                        stats.images = stats.images.saturating_add(result.images.len() as u64);
                        stats.bytes = stats.bytes.saturating_add(result.image_bytes as u64);
                        stats.omitted = stats.omitted.saturating_add(result.images_omitted as u64);
                        stats.last_budget_images = MAX_PROGRAM_IMAGES;
                        stats.last_budget_bytes = MAX_PROGRAM_IMAGE_BYTES;
                    }
                    if recycled {
                        result.text = if result.text.is_empty() {
                            RECYCLE_NOTICE.to_string()
                        } else {
                            format!("{RECYCLE_NOTICE}\n{}", result.text)
                        };
                    }
                    return Ok(result);
                }
                Err(_) => {
                    // The worker can exit on the idle timeout between our send
                    // and its receive; drop it and retry once with a new one.
                    self.inner.lock().unwrap_or_else(|e| e.into_inner()).worker = None;
                    continue;
                }
            }
        }
        Err(anyhow!("computer_run_code worker could not be started"))
    }
}

impl Drop for ProgramSession {
    fn drop(&mut self) {
        if let Some(worker) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .worker
            .take()
        {
            drop(worker.tx);
        }
    }
}

impl Worker {
    fn spawn(
        call: HelperCall,
        idle_timeout: Duration,
        cwd: SharedCwd,
        session_id: Option<String>,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<WorkerCommand>();
        let join = std::thread::Builder::new()
            .name("future-cua-program".to_string())
            .spawn(move || {
                let thread_start = Instant::now();
                let mut runtime = Runtime::new(call, cwd, session_id);
                tracing::debug!(target: "future_agent::computer_use", elapsed_ms = thread_start.elapsed().as_millis() as u64, ok = runtime.is_ok(), "computer_run_code worker thread ready");
                while let Ok(command) = rx.recv_timeout(idle_timeout) {
                    let result = match runtime.as_mut() {
                        Ok(runtime) => runtime.execute(&command.code),
                        Err(error) => Err(anyhow!("JS runtime setup failed: {error}")),
                    };
                    let _ = command.reply.send(result);
                }
            })
            .map_err(|error| anyhow!("could not start computer_run_code worker: {error}"))?;
        Ok(Self {
            tx,
            _join: Some(join),
        })
    }
}

/// One-shot convenience used by tests and standalone callers.
pub fn run(code: &str) -> Result<ProgramResult> {
    let call: HelperCall = Arc::new(crate::computer_use::call);
    execute_with(code, call)
}

fn execute_with(code: &str, call: HelperCall) -> Result<ProgramResult> {
    let mut runtime = Runtime::new(call, Arc::new(parking_lot::RwLock::new(None)), None)?;
    runtime.execute(code)
}

fn fresh_program_session_id() -> String {
    static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SESSION_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("cua-js-{}-{nanos}-{seq}", std::process::id())
}

struct Runtime {
    context: Context,
}

impl Runtime {
    fn new(call: HelperCall, cwd: SharedCwd, session_id: Option<String>) -> Result<Self> {
        let mut context = Context::default();
        context
            .runtime_limits_mut()
            .set_loop_iteration_limit(MAX_LOOP_ITERATIONS);
        context.insert_data(ProgramEnv {
            call,
            output: RefCell::new(ProgramOutput::default()),
            timers: RefCell::new(TimerState::default()),
            versions: RefCell::new(VersionState::default()),
            cwd,
            session_id,
            call_deadline: RefCell::new(Instant::now()),
        });
        install_globals(&mut context)
            .map_err(|error| anyhow!("JS runtime setup failed: {error}"))?;
        context
            .eval(Source::from_bytes(BOOTSTRAP_JS.as_bytes()))
            .map_err(|error| anyhow!("JS runtime bootstrap failed: {error}"))?;
        Ok(Self { context })
    }

    fn execute(&mut self, code: &str) -> Result<ProgramResult> {
        {
            let env = self
                .context
                .get_data::<ProgramEnv>()
                .ok_or_else(|| anyhow!("JS runtime state disappeared"))?;
            *env.output.borrow_mut() = ProgramOutput::default();
            *env.timers.borrow_mut() = TimerState::default();
            *env.call_deadline.borrow_mut() =
                Instant::now() + Duration::from_millis(PROGRAM_CALL_BUDGET_MS);
        }
        // Reset the callback registry while keeping the persistent globals.
        self.context
            .eval(Source::from_bytes("globalThis.__cua_timers = {};"))
            .map_err(|error| anyhow!("JS runtime setup failed: {error}"))?;

        let body = prepare_body(code, &mut self.context)?;
        let source = format!("(async () => {{\n{body}\n}})()");
        let value = self
            .context
            .eval(Source::from_bytes(source.as_bytes()))
            .map_err(|error| anyhow!("JavaScript error: {error}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| anyhow!("JavaScript program did not return a Promise"))?;
        let promise = JsPromise::from_object(object)
            .map_err(|error| anyhow!("JavaScript program did not return a Promise: {error}"))?;

        let started = Instant::now();
        let mut rounds = 0usize;
        loop {
            self.context
                .run_jobs()
                .map_err(|error| anyhow!("JavaScript error: {error}"))?;
            if !matches!(
                promise.state(),
                boa_engine::builtins::promise::PromiseState::Pending
            ) {
                break;
            }
            let next_due = self
                .context
                .get_data::<ProgramEnv>()
                .ok_or_else(|| anyhow!("JS runtime state disappeared"))?
                .timers
                .borrow()
                .next_due();
            let Some(next_due) = next_due else {
                break;
            };
            if started.elapsed() >= MAX_TIMER_WAIT {
                return Err(anyhow!(
                    "JavaScript timers did not let the program finish within {}s",
                    MAX_TIMER_WAIT.as_secs()
                ));
            }
            let now = Instant::now();
            if next_due > now {
                let wait = next_due
                    .duration_since(now)
                    .min(Duration::from_millis(100))
                    .min(MAX_TIMER_WAIT.saturating_sub(started.elapsed()));
                std::thread::sleep(wait);
                continue;
            }
            fire_due_timers(&mut self.context, Instant::now())
                .map_err(|error| anyhow!("JavaScript error: {error}"))?;
            rounds += 1;
            if rounds > 100_000 {
                return Err(anyhow!("JavaScript timer loop did not settle"));
            }
        }

        let returned = match promise.state() {
            boa_engine::builtins::promise::PromiseState::Fulfilled(value) => value,
            boa_engine::builtins::promise::PromiseState::Rejected(reason) => {
                let (text, _) = inspect_value(&reason, &mut self.context)
                    .map_err(|error| anyhow!("JavaScript error: {error}"))?;
                return Err(anyhow!("{text}"));
            }
            boa_engine::builtins::promise::PromiseState::Pending => {
                return Err(anyhow!(
                    "JavaScript program left an unawaited Promise pending; await it or return"
                ));
            }
        };

        let mut output = {
            let env = self
                .context
                .get_data::<ProgramEnv>()
                .ok_or_else(|| anyhow!("JS runtime state disappeared"))?;
            let current = env.output.borrow();
            ProgramOutput {
                lines: current.lines.clone(),
                chars: current.chars,
                truncated: current.truncated,
                images: current.images.clone(),
                image_bytes: current.image_bytes,
                images_omitted: current.images_omitted,
            }
        };
        if !returned.is_undefined() && !returned.is_null() {
            let (line, image) = inspect_value(&returned, &mut self.context)
                .map_err(|error| anyhow!("JavaScript result could not be rendered: {error}"))?;
            output.push(line);
            if let Some(image) = image {
                output.push_image(image);
            }
        }
        let mut text = output.finish_text();
        if text.trim().is_empty() {
            text = "Program completed with no inspected output.".to_string();
        }
        Ok(ProgramResult {
            text,
            image_bytes: output.image_bytes,
            images_omitted: output.images_omitted,
            images: output.images,
        })
    }
}

/// Rewrite top-level declarations so bindings assigned in this call become
/// globals that later calls can read, without losing top-level `await` or
/// `return`. Falls back to a light TypeScript annotation strip when the first
/// parse fails.
fn prepare_body(code: &str, context: &mut Context) -> Result<String> {
    match rewrite_top_level(code, context) {
        Ok(body) => Ok(body),
        Err(first_error) => {
            let stripped = strip_typescript(code);
            if stripped.trim() != code.trim() {
                if let Ok(body) = rewrite_top_level(&stripped, context) {
                    return Ok(body);
                }
            }
            Err(anyhow!("JavaScript error: {first_error}"))
        }
    }
}

fn rewrite_top_level(code: &str, context: &mut Context) -> std::result::Result<String, String> {
    let segments = split_top_level_segments(code);
    if segments.is_empty() {
        return Ok(code.to_string());
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut any_declaration = false;
    let mut index = 0usize;
    let mut last_error = String::new();
    while index < segments.len() {
        let mut end = index;
        let mut combined = String::new();
        let mut names: Option<Vec<String>> = None;
        while end < segments.len() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(segments[end]);
            match top_level_declaration_names(&combined, context) {
                Ok(found) => {
                    names = Some(found);
                    break;
                }
                Err(error) => {
                    last_error = error;
                    end += 1;
                }
            }
        }
        let Some(names) = names else {
            return Err(last_error);
        };
        if names.is_empty() {
            chunks.push(combined);
        } else {
            any_declaration = true;
            let mut wrapped = String::from("{\n");
            wrapped.push_str(&combined);
            wrapped.push('\n');
            for name in &names {
                wrapped.push_str(&format!("globalThis[{name:?}] = {name};\n"));
            }
            wrapped.push('}');
            chunks.push(wrapped);
        }
        index = end + 1;
    }
    if !any_declaration {
        // Nothing to rewrite: keep the caller's source byte-for-byte so
        // string escapes, regexes and templates are never regenerated.
        return Ok(code.to_string());
    }
    Ok(chunks.join("\n"))
}

/// Names declared by the top-level statements of `code`, parsed as the body
/// of an async function (so top-level `await` and `return` are accepted).
/// Only the AST is used for names; source text is never re-emitted from it,
/// because Boa's `ToIndentedString` writes string literal values without
/// escaping, which corrupts Windows paths, quotes, regexes and templates.
fn top_level_declaration_names(
    code: &str,
    context: &mut Context,
) -> std::result::Result<Vec<String>, String> {
    let synthetic = format!("async function __future_repl__() {{\n{code}\n}}");
    let mut parser = Parser::new(Source::from_bytes(synthetic.as_bytes()));
    let scope = context.realm().scope().clone();
    let list = parser
        .parse_script(&scope, context.interner_mut())
        .map_err(|error| error.to_string())?;
    let Some(StatementListItem::Declaration(declaration)) = list.statements().first() else {
        return Ok(Vec::new());
    };
    let Declaration::AsyncFunctionDeclaration(function) = declaration.as_ref() else {
        return Ok(Vec::new());
    };
    let interner = context.interner();
    let mut names = Vec::new();
    for item in function.body().statements() {
        match item {
            StatementListItem::Declaration(declaration) => match declaration.as_ref() {
                Declaration::FunctionDeclaration(f) => names.push(ident_name(f.name(), interner)),
                Declaration::GeneratorDeclaration(f) => names.push(ident_name(f.name(), interner)),
                Declaration::AsyncFunctionDeclaration(f) => {
                    names.push(ident_name(f.name(), interner))
                }
                Declaration::AsyncGeneratorDeclaration(f) => {
                    names.push(ident_name(f.name(), interner))
                }
                Declaration::ClassDeclaration(f) => names.push(ident_name(f.name(), interner)),
                Declaration::Lexical(lexical) => {
                    collect_variable_list(lexical.variable_list(), interner, &mut names)
                }
            },
            StatementListItem::Statement(statement) => {
                if let Statement::Var(var) = statement.as_ref() {
                    collect_variable_list(&var.0, interner, &mut names);
                }
            }
        }
    }
    Ok(names)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsTokenKind {
    Word,
    Literal,
    Punct(char),
}

struct JsToken<'a> {
    kind: JsTokenKind,
    text: &'a str,
    start: usize,
    end: usize,
}

fn is_js_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' || byte >= 0x80
}

fn is_js_ident_char(byte: u8) -> bool {
    is_js_ident_start(byte) || byte.is_ascii_digit()
}

fn skip_js_string(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b if b == quote => return i + 1,
            b'\n' | b'\r' => return i,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn skip_js_regex(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut in_class = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' if !in_class => {
                in_class = true;
                i += 1;
            }
            b']' if in_class => {
                in_class = false;
                i += 1;
            }
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                return i;
            }
            b'\n' | b'\r' => return i,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn skip_js_template(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => return i + 1,
            b'$' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                i = skip_js_template_expr(bytes, i + 2);
            }
            _ => i += 1,
        }
    }
    bytes.len()
}

fn skip_js_template_expr(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    let mut depth = 0usize;
    let mut regex_allowed = true;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => {
                i = skip_js_string(bytes, i);
                regex_allowed = false;
            }
            b'`' => {
                i = skip_js_template(bytes, i);
                regex_allowed = false;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b'/' => {
                if regex_allowed {
                    i = skip_js_regex(bytes, i);
                    regex_allowed = false;
                } else {
                    i += 1;
                    regex_allowed = true;
                }
            }
            b'{' => {
                depth += 1;
                i += 1;
                regex_allowed = true;
            }
            b'}' => {
                if depth == 0 {
                    return i + 1;
                }
                depth -= 1;
                i += 1;
                regex_allowed = false;
            }
            b')' | b']' => {
                i += 1;
                regex_allowed = false;
            }
            b'(' | b'[' | b',' | b';' | b':' | b'?' => {
                i += 1;
                regex_allowed = true;
            }
            b if is_js_ident_start(b) => {
                let start_word = i;
                i += 1;
                while i < bytes.len() && is_js_ident_char(bytes[i]) {
                    i += 1;
                }
                let word = &bytes[start_word..i];
                regex_allowed = matches!(
                    word,
                    b"return"
                        | b"typeof"
                        | b"void"
                        | b"delete"
                        | b"in"
                        | b"of"
                        | b"new"
                        | b"case"
                        | b"throw"
                );
            }
            b if b.is_ascii_digit() => {
                i += 1;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
                {
                    i += 1;
                }
                regex_allowed = false;
            }
            _ => {
                i += 1;
                regex_allowed = true;
            }
        }
    }
    bytes.len()
}

fn js_tokens(code: &str) -> Vec<JsToken<'_>> {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        let start = i;
        if b == b'\'' || b == b'"' {
            i = skip_js_string(bytes, i);
            tokens.push(JsToken {
                kind: JsTokenKind::Literal,
                text: &code[start..i],
                start,
                end: i,
            });
            continue;
        }
        if b == b'`' {
            i = skip_js_template(bytes, i);
            tokens.push(JsToken {
                kind: JsTokenKind::Literal,
                text: &code[start..i],
                start,
                end: i,
            });
            continue;
        }
        if b == b'/' && regex_allowed_after(&tokens) {
            i = skip_js_regex(bytes, i);
            tokens.push(JsToken {
                kind: JsTokenKind::Literal,
                text: &code[start..i],
                start,
                end: i,
            });
            continue;
        }
        if b.is_ascii_digit() {
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
            tokens.push(JsToken {
                kind: JsTokenKind::Literal,
                text: &code[start..i],
                start,
                end: i,
            });
            continue;
        }
        if is_js_ident_start(b) {
            i += 1;
            while i < len && is_js_ident_char(bytes[i]) {
                i += 1;
            }
            tokens.push(JsToken {
                kind: JsTokenKind::Word,
                text: &code[start..i],
                start,
                end: i,
            });
            continue;
        }
        if b < 0x80 {
            i += 1;
            tokens.push(JsToken {
                kind: JsTokenKind::Punct(b as char),
                text: &code[start..i],
                start,
                end: i,
            });
        } else {
            let ch = code[i..].chars().next().unwrap_or('?');
            i += ch.len_utf8();
            tokens.push(JsToken {
                kind: JsTokenKind::Punct(ch),
                text: &code[start..i],
                start,
                end: i,
            });
        }
    }
    tokens
}

fn regex_allowed_after(tokens: &[JsToken<'_>]) -> bool {
    match tokens.last() {
        None => true,
        Some(token) => match token.kind {
            JsTokenKind::Literal => false,
            JsTokenKind::Punct(')') | JsTokenKind::Punct(']') | JsTokenKind::Punct('}') => false,
            JsTokenKind::Punct(_) => true,
            JsTokenKind::Word => matches!(
                token.text,
                "return"
                    | "case"
                    | "throw"
                    | "typeof"
                    | "void"
                    | "delete"
                    | "in"
                    | "instanceof"
                    | "of"
                    | "new"
                    | "yield"
                    | "await"
                    | "else"
                    | "do"
            ),
        },
    }
}

fn is_continuation_word(word: &str) -> bool {
    matches!(
        word,
        "else" | "catch" | "finally" | "while" | "in" | "instanceof" | "of"
    )
}

fn token_can_end_statement(token: &JsToken<'_>, header_close: bool) -> bool {
    match token.kind {
        JsTokenKind::Literal => true,
        JsTokenKind::Punct(')') => !header_close,
        JsTokenKind::Punct(']') | JsTokenKind::Punct('}') => true,
        JsTokenKind::Punct(_) => false,
        JsTokenKind::Word => !matches!(
            token.text,
            "const"
                | "let"
                | "var"
                | "function"
                | "class"
                | "extends"
                | "new"
                | "typeof"
                | "void"
                | "delete"
                | "await"
                | "yield"
                | "in"
                | "instanceof"
                | "of"
                | "else"
                | "do"
                | "return"
                | "case"
                | "throw"
                | "import"
                | "export"
                | "from"
                | "as"
                | "default"
        ),
    }
}

fn next_can_start_statement(token: &JsToken<'_>) -> bool {
    matches!(token.kind, JsTokenKind::Word) && !is_continuation_word(token.text)
}

/// Split `code` into top-level statement segments while keeping the original
/// source slices (so strings, regexes and templates are never rewritten).
fn split_top_level_segments(code: &str) -> Vec<&str> {
    let tokens = js_tokens(code);
    if tokens.is_empty() {
        return Vec::new();
    }
    let mut header_close = vec![false; tokens.len()];
    let mut paren_stack: Vec<bool> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind == JsTokenKind::Punct('(') {
            let prev = index.checked_sub(1).and_then(|i| tokens.get(i));
            let is_header = prev.is_some_and(|prev| {
                prev.kind == JsTokenKind::Word
                    && matches!(
                        prev.text,
                        "if" | "while" | "for" | "switch" | "catch" | "with"
                    )
            }) || (index > 1
                && tokens[index - 1].text == "await"
                && tokens[index - 2].text == "for");
            paren_stack.push(is_header);
        } else if token.kind == JsTokenKind::Punct(')') && paren_stack.pop().unwrap_or(false) {
            header_close[index] = true;
        }
    }

    let mut segments = Vec::new();
    let mut segment_start = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if let JsTokenKind::Punct(c) = token.kind {
            match c {
                '(' => paren_depth += 1,
                ')' => paren_depth = paren_depth.saturating_sub(1),
                '[' => bracket_depth += 1,
                ']' => bracket_depth = bracket_depth.saturating_sub(1),
                '{' => brace_depth += 1,
                '}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
        if paren_depth != 0 || bracket_depth != 0 || brace_depth != 0 {
            continue;
        }
        let mut boundary = token.kind == JsTokenKind::Punct(';');
        if !boundary && token.kind == JsTokenKind::Punct('}') {
            boundary = match tokens.get(index + 1) {
                None => true,
                Some(next) => next.kind == JsTokenKind::Word && !is_continuation_word(next.text),
            };
        }
        if !boundary {
            if let Some(next) = tokens.get(index + 1) {
                let newline_between = code[token.end..next.start].contains('\n');
                if newline_between
                    && token_can_end_statement(token, header_close[index])
                    && next_can_start_statement(next)
                {
                    boundary = true;
                }
            }
        }
        if boundary {
            let slice = code[segment_start..token.end].trim();
            if !slice.is_empty() {
                segments.push(slice);
            }
            segment_start = token.end;
        }
    }
    if segment_start < code.len() {
        let slice = code[segment_start..].trim();
        if !slice.is_empty() {
            segments.push(slice);
        }
    }
    segments
}

fn ident_name(
    ident: boa_engine::ast::expression::Identifier,
    interner: &boa_engine::interner::Interner,
) -> String {
    interner.resolve_expect(ident.sym()).to_string()
}

fn collect_variable_list(
    list: &VariableList,
    interner: &boa_engine::interner::Interner,
    names: &mut Vec<String>,
) {
    for variable in list.as_ref() {
        collect_binding(variable.binding(), interner, names);
    }
}

fn collect_binding(
    binding: &Binding,
    interner: &boa_engine::interner::Interner,
    names: &mut Vec<String>,
) {
    match binding {
        Binding::Identifier(ident) => names.push(interner.resolve_expect(ident.sym()).to_string()),
        Binding::Pattern(pattern) => collect_pattern(pattern, interner, names),
    }
}

fn collect_pattern(
    pattern: &Pattern,
    interner: &boa_engine::interner::Interner,
    names: &mut Vec<String>,
) {
    match pattern {
        Pattern::Object(object) => {
            for element in object.bindings() {
                match element {
                    ObjectPatternElement::SingleName { ident, .. } => {
                        names.push(interner.resolve_expect(ident.sym()).to_string());
                    }
                    ObjectPatternElement::RestProperty { ident } => {
                        names.push(interner.resolve_expect(ident.sym()).to_string());
                    }
                    ObjectPatternElement::Pattern { pattern, .. } => {
                        collect_pattern(pattern, interner, names)
                    }
                    _ => {}
                }
            }
        }
        Pattern::Array(array) => {
            for element in array.bindings() {
                match element {
                    ArrayPatternElement::SingleName { ident, .. } => {
                        names.push(interner.resolve_expect(ident.sym()).to_string());
                    }
                    ArrayPatternElement::SingleNameRest { ident } => {
                        names.push(interner.resolve_expect(ident.sym()).to_string());
                    }
                    ArrayPatternElement::Pattern { pattern, .. } => {
                        collect_pattern(pattern, interner, names)
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Light TypeScript erasure used only when plain JavaScript parsing fails.
/// Handles the annotations models commonly write in `cua_run_code` snippets.
fn strip_typescript(code: &str) -> String {
    let annotation = Regex::new(
        r"(?m)([A-Za-z_$][A-Za-z0-9_$]*)\s*\??\s*:\s*(?:string|number|boolean|any|unknown|void|never|object|bigint|symbol)(?:\[\])?",
    )
    .expect("valid TS annotation regex");
    let cast = Regex::new(
        r"\s+as\s+(?:string|number|boolean|any|unknown|void|never|object|bigint|symbol)(?:\[\])?",
    )
    .expect("valid TS cast regex");
    let return_type = Regex::new(
        r"\)\s*:\s*(?:string|number|boolean|any|unknown|void|never|object|bigint|symbol)(?:\[\])?",
    )
    .expect("valid TS return type regex");
    let stripped = annotation.replace_all(code, "$1");
    let stripped = return_type.replace_all(&stripped, ")");
    cast.replace_all(&stripped, "").to_string()
}

const BOOTSTRAP_JS: &str = r#"
globalThis.window = globalThis;
globalThis.self = globalThis;
globalThis.global = globalThis;
globalThis.__cua_last_receipt = null;
globalThis.queueMicrotask = (fn, ...args) => Promise.resolve().then(() => fn(...args));
globalThis.setImmediate = (fn, ...args) => setTimeout(fn, 0, ...args);
globalThis.clearImmediate = (id) => clearTimeout(id);
"#;

fn install_globals(context: &mut Context) -> JsResult<()> {
    let mut cua = ObjectInitializer::new(context);
    cua.function(NativeFunction::from_fn_ptr(js_call), js_string!("call"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_last_receipt),
            js_string!("lastReceipt"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_frontmost),
            js_string!("frontmost"),
            0,
        )
        .function(NativeFunction::from_fn_ptr(js_tree), js_string!("tree"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_screenshot),
            js_string!("screenshot"),
            1,
        )
        .function(NativeFunction::from_fn_ptr(js_zoom), js_string!("zoom"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_click),
            js_string!("click"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_double_click),
            js_string!("doubleClick"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_right_click),
            js_string!("rightClick"),
            3,
        )
        .function(NativeFunction::from_fn_ptr(js_drag), js_string!("drag"), 5)
        .function(
            NativeFunction::from_fn_ptr(js_scroll),
            js_string!("scroll"),
            2,
        )
        .function(NativeFunction::from_fn_ptr(js_type), js_string!("type"), 2)
        .function(NativeFunction::from_fn_ptr(js_key), js_string!("key"), 2)
        .function(NativeFunction::from_fn_ptr(js_wait), js_string!("wait"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_wait_until),
            js_string!("waitUntil"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_expect),
            js_string!("expect"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_verify),
            js_string!("verify"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_fill_form),
            js_string!("fillForm"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_image),
            js_string!("image"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_invoke),
            js_string!("invoke"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_select),
            js_string!("select"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_set_value),
            js_string!("setValue"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_perform_action),
            js_string!("performAction"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(js_select_text),
            js_string!("selectText"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_list_actions),
            js_string!("listActions"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_batch),
            js_string!("batch"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_get_capabilities),
            js_string!("getCapabilities"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_get_state),
            js_string!("getState"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_list_apps),
            js_string!("listApps"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_find_apps),
            js_string!("findApps"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_get_app),
            js_string!("getApp"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_list_windows),
            js_string!("listWindows"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_get_window),
            js_string!("getWindow"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_activate),
            js_string!("activate"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_launch_app),
            js_string!("launchApp"),
            1,
        )
        .function(NativeFunction::from_fn_ptr(js_show), js_string!("show"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_paste),
            js_string!("paste"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_mouse_move),
            js_string!("mouseMove"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_toggle_mouse),
            js_string!("toggleMouse"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_send_key_event),
            js_string!("sendKeyEvent"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_get_action_schema),
            js_string!("getActionSchema"),
            1,
        );
    let cua = cua.build();
    context.register_global_property(js_string!("cua"), cua, Attribute::all())?;

    context.register_global_builtin_callable(
        js_string!("inspect"),
        1,
        NativeFunction::from_fn_ptr(js_inspect),
    )?;
    context.register_global_builtin_callable(
        js_string!("setTimeout"),
        2,
        NativeFunction::from_fn_ptr(js_set_timeout),
    )?;
    context.register_global_builtin_callable(
        js_string!("setInterval"),
        2,
        NativeFunction::from_fn_ptr(js_set_interval),
    )?;
    context.register_global_builtin_callable(
        js_string!("clearTimeout"),
        1,
        NativeFunction::from_fn_ptr(js_clear_timeout),
    )?;
    context.register_global_builtin_callable(
        js_string!("clearInterval"),
        1,
        NativeFunction::from_fn_ptr(js_clear_timeout),
    )?;
    context.register_global_builtin_callable(
        js_string!("require"),
        1,
        NativeFunction::from_fn_ptr(js_require),
    )?;
    context.register_global_builtin_callable(
        js_string!("__cua_console"),
        1,
        NativeFunction::from_fn_ptr(js_console_log),
    )?;

    let mut console = ObjectInitializer::new(context);
    for name in ["log", "info", "warn", "error", "debug"] {
        console.function(
            NativeFunction::from_fn_ptr(js_console_log),
            js_string!(name),
            1,
        );
    }
    let console = console.build();
    context.register_global_property(js_string!("console"), console, Attribute::all())?;

    let mut process = ObjectInitializer::new(context);
    process
        .property(
            js_string!("platform"),
            js_string!(runtime_platform()),
            Attribute::all(),
        )
        .property(
            js_string!("arch"),
            js_string!(runtime_arch()),
            Attribute::all(),
        )
        .property(
            js_string!("pid"),
            js_string!(std::process::id().to_string()),
            Attribute::all(),
        )
        .property(
            js_string!("version"),
            js_string!("futureos-cua"),
            Attribute::all(),
        )
        .function(
            NativeFunction::from_fn_ptr(js_process_cwd),
            js_string!("cwd"),
            0,
        );
    let process = process.build();
    context.register_global_property(js_string!("process"), process, Attribute::all())?;
    Ok(())
}

fn runtime_platform() -> &'static str {
    if cfg!(target_os = "android") || is_android_runtime() {
        return "android";
    }
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "win32",
        "linux" => "linux",
        "android" => "android",
        other => other,
    }
}

fn is_android_runtime() -> bool {
    std::env::var_os("ANDROID_ROOT").is_some()
        || std::env::var_os("ANDROID_DATA").is_some()
        || Path::new("/system/build.prop").exists()
}

fn runtime_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        "x86" => "ia32",
        other => other,
    }
}

fn js_error(message: impl Into<String>) -> boa_engine::JsError {
    JsNativeError::error().with_message(message.into()).into()
}

fn type_error(message: impl Into<String>) -> boa_engine::JsError {
    JsNativeError::typ().with_message(message.into()).into()
}

fn arg_value(args: &[JsValue], index: usize) -> Option<&JsValue> {
    args.get(index)
        .filter(|value| !value.is_undefined() && !value.is_null())
}

fn arg_string(
    args: &[JsValue],
    index: usize,
    method: &str,
    name: &str,
    context: &mut Context,
) -> JsResult<String> {
    let value = arg_value(args, index).ok_or_else(|| {
        type_error(format!(
            "cua.{method} requires `{name}` as argument {}",
            index + 1
        ))
    })?;
    Ok(value.to_string(context)?.to_std_string_escaped())
}

fn arg_number(
    args: &[JsValue],
    index: usize,
    method: &str,
    name: &str,
    context: &mut Context,
) -> JsResult<i64> {
    let value = arg_value(args, index).ok_or_else(|| {
        type_error(format!(
            "cua.{method} requires `{name}` as argument {}",
            index + 1
        ))
    })?;
    let number = value.to_number(context)?;
    if !number.is_finite() {
        return Err(type_error(format!(
            "cua.{method}: `{name}` must be a finite number"
        )));
    }
    Ok(number.trunc() as i64)
}

fn number_arg_or(
    args: &[JsValue],
    index: usize,
    default: f64,
    context: &mut Context,
) -> JsResult<f64> {
    let Some(value) = arg_value(args, index) else {
        return Ok(default);
    };
    let number = value.to_number(context)?;
    if !number.is_finite() {
        return Err(type_error("number argument must be finite"));
    }
    Ok(number)
}

fn normalize_json_numbers(value: Value) -> Value {
    match value {
        Value::Number(number) => {
            if let Some(float) = number.as_f64() {
                if float.is_finite()
                    && float.fract() == 0.0
                    && float >= i64::MIN as f64
                    && float <= i64::MAX as f64
                {
                    return Value::Number((float as i64).into());
                }
            }
            Value::Number(number)
        }
        Value::Array(items) => {
            Value::Array(items.into_iter().map(normalize_json_numbers).collect())
        }
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, normalize_json_numbers(value)))
                .collect(),
        ),
        other => other,
    }
}

fn arg_json(args: &[JsValue], index: usize, context: &mut Context) -> JsResult<Option<Value>> {
    let Some(value) = arg_value(args, index) else {
        return Ok(None);
    };
    Ok(value.to_json(context)?.map(normalize_json_numbers))
}

fn arg_object(
    args: &[JsValue],
    index: usize,
    method: &str,
    context: &mut Context,
) -> JsResult<Option<Map<String, Value>>> {
    let Some(value) = arg_value(args, index) else {
        return Ok(None);
    };
    match value.to_json(context)? {
        Some(Value::Object(map)) => Ok(Some(
            map.into_iter()
                .map(|(k, v)| (k, normalize_json_numbers(v)))
                .collect(),
        )),
        Some(Value::Null) | None => Ok(None),
        Some(other) => Err(type_error(format!(
            "cua.{method}: argument {} must be a plain object, got {other}",
            index + 1
        ))),
    }
}

fn merge_options(request: &mut Map<String, Value>, options: Option<Map<String, Value>>) {
    if let Some(options) = options {
        request.extend(options);
    }
}

fn response_text(response: &Value) -> String {
    response
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("ok")
        .to_string()
}

fn request_target_key(request: &Value) -> String {
    if let Some(window_id) = request
        .get("windowId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        format!("w:{window_id}")
    } else if let Some(app) = request
        .get("app")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        format!("a:{app}")
    } else {
        "default".to_string()
    }
}

fn is_frame_action(command: &str) -> bool {
    matches!(
        command,
        "click"
            | "double_click"
            | "right_click"
            | "drag"
            | "scroll"
            | "mouse_move"
            | "toggle_mouse"
    )
}

fn is_tree_action(command: &str) -> bool {
    matches!(
        command,
        "invoke" | "select" | "set_value" | "perform_action" | "select_text"
    )
}

fn observed_frame_for_target(versions: &VersionState, target: &str) -> Option<u64> {
    versions.frame_ids.get(target).copied().or_else(|| {
        if target == "default" {
            versions.last_frame_id
        } else {
            None
        }
    })
}

fn observed_tree_for_target(versions: &VersionState, target: &str) -> Option<u64> {
    versions.tree_revisions.get(target).copied().or_else(|| {
        if target == "default" {
            versions.last_tree_revision
        } else {
            None
        }
    })
}

/// Effective target key for a batch item, accounting for helper batch
/// inheritance: a missing item windowId/app inherits the request-level one,
/// and windowId takes precedence over app.
fn batch_item_target_key(item: &Value, parent: &Value) -> String {
    if let Some(window_id) = item
        .get("windowId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return format!("w:{window_id}");
    }
    if let Some(window_id) = parent
        .get("windowId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return format!("w:{window_id}");
    }
    if let Some(app) = item
        .get("app")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return format!("a:{app}");
    }
    request_target_key(parent)
}

/// Conservative single guard shared by all items of a batch: every matching
/// item must resolve to the same version (explicit item guard or the latest
/// observed version for that item's target), otherwise the batch is left
/// unguarded rather than guarding against the wrong target.
fn batch_shared_version(
    actions: &[Value],
    parent: &Value,
    versions: &VersionState,
    frame: bool,
) -> Option<u64> {
    let mut shared: Option<u64> = None;
    for item in actions {
        let command = item
            .get("command")
            .or_else(|| item.get("action"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let relevant = if frame {
            is_frame_action(&command)
        } else {
            is_tree_action(&command)
        };
        if !relevant {
            continue;
        }
        let key = if frame {
            "expectedFrameId"
        } else {
            "expectedTreeRevision"
        };
        let explicit = item
            .get(key)
            .and_then(Value::as_u64)
            .or_else(|| parent.get(key).and_then(Value::as_u64));
        let target = batch_item_target_key(item, parent);
        let candidate = explicit.or_else(|| {
            if frame {
                observed_frame_for_target(versions, &target)
            } else {
                observed_tree_for_target(versions, &target)
            }
        })?;
        match shared {
            Some(value) if value != candidate => return None,
            None => shared = Some(candidate),
            _ => {}
        }
    }
    shared
}

fn prepare_guarded_request(env: &ProgramEnv, request: &Value) -> Value {
    let command = request
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let Some(map) = request.as_object() else {
        return request.clone();
    };
    let versions = env.versions.borrow();
    if command == "batch" {
        let Some(actions) = map.get("actions").and_then(Value::as_array) else {
            return request.clone();
        };
        let mut guarded = map.clone();
        if !guarded.contains_key("expectedFrameId") {
            if let Some(frame_id) = batch_shared_version(actions, request, &versions, true) {
                guarded.insert("expectedFrameId".into(), json!(frame_id));
            }
        }
        if !guarded.contains_key("expectedTreeRevision") {
            if let Some(revision) = batch_shared_version(actions, request, &versions, false) {
                guarded.insert("expectedTreeRevision".into(), json!(revision));
            }
        }
        return Value::Object(guarded);
    }
    let inject_frame = is_frame_action(&command);
    let inject_tree = is_tree_action(&command);
    if !inject_frame && !inject_tree {
        return request.clone();
    }
    let target = request_target_key(request);
    let mut guarded = map.clone();
    if inject_frame && !guarded.contains_key("expectedFrameId") {
        if let Some(frame_id) = observed_frame_for_target(&versions, &target) {
            guarded.insert("expectedFrameId".into(), json!(frame_id));
        }
    }
    if inject_tree && !guarded.contains_key("expectedTreeRevision") {
        if let Some(revision) = observed_tree_for_target(&versions, &target) {
            guarded.insert("expectedTreeRevision".into(), json!(revision));
        }
    }
    Value::Object(guarded)
}

fn record_response_versions(env: &ProgramEnv, request: &Value, response: &Value) {
    let target = request_target_key(request);
    let mut versions = env.versions.borrow_mut();
    if let Some(frame_id) = response.get("frameId").and_then(Value::as_u64) {
        versions.frame_ids.insert(target.clone(), frame_id);
        versions.last_frame_id = Some(frame_id);
    }
    if let Some(revision) = response.get("treeRevision").and_then(Value::as_u64) {
        versions.tree_revisions.insert(target, revision);
        versions.last_tree_revision = Some(revision);
    }
}

fn inject_program_context(env: &ProgramEnv, request: &Value) -> Value {
    let mut enriched = request.clone();
    let Some(object) = enriched.as_object_mut() else {
        return enriched;
    };
    if let Some(session_id) = env.session_id.as_deref() {
        object.insert("sessionId".into(), json!(session_id));
    }
    if !object.contains_key("deadlineMs") {
        let remaining = env
            .call_deadline
            .borrow()
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        object.insert("deadlineMs".into(), json!(remaining.max(1)));
    }
    enriched
}

fn invoke_helper(context: &mut Context, request: &Value) -> Result<Value, String> {
    let env = context
        .get_data::<ProgramEnv>()
        .ok_or_else(|| "internal error: program runtime missing".to_string())?;
    let prepared = prepare_guarded_request(env, request);
    let prepared = inject_program_context(env, &prepared);
    let response = (env.call)(&prepared).map_err(|error| error.to_string())?;
    record_response_versions(env, &prepared, &response);
    Ok(response)
}

fn store_last_receipt_value(context: &mut Context, value: JsValue) -> JsResult<()> {
    context
        .global_object()
        .set(js_string!("__cua_last_receipt"), value, false, context)?;
    Ok(())
}

/// Convert the response to its JS value once and keep that same value as the
/// session's `lastReceipt`; no second copy of the base64 image is retained.
fn store_last_receipt_json(context: &mut Context, response: &Value) -> JsResult<JsValue> {
    let value = JsValue::from_json(response, context)?;
    store_last_receipt_value(context, value.clone())?;
    Ok(value)
}

fn call_raw(context: &mut Context, request: &Value) -> JsResult<Value> {
    let response = invoke_helper(context, request).map_err(js_error)?;
    let _ = store_last_receipt_json(context, &response)?;
    Ok(response)
}

fn js_last_receipt(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    context
        .global_object()
        .get(js_string!("__cua_last_receipt"), context)
}

fn call_text(context: &mut Context, request: &Value) -> JsResult<JsValue> {
    let response = call_raw(context, request)?;
    Ok(js_string!(response_text(&response)).into())
}

fn call_json(context: &mut Context, request: &Value) -> JsResult<JsValue> {
    let response = invoke_helper(context, request).map_err(js_error)?;
    store_last_receipt_json(context, &response)
}

fn stripped_response(context: &mut Context, request: &Value) -> JsResult<JsValue> {
    let mut response = invoke_helper(context, request).map_err(js_error)?;
    if let Some(object) = response.as_object_mut() {
        object.remove("ok");
    }
    store_last_receipt_json(context, &response)
}

fn text_request(
    context: &mut Context,
    command: &str,
    args: &[JsValue],
    id_index: usize,
    id_name: &str,
    options_index: usize,
) -> JsResult<JsValue> {
    let id = arg_string(args, id_index, command, id_name, context)?;
    let mut request = Map::new();
    merge_options(
        &mut request,
        arg_object(args, options_index, command, context)?,
    );
    request.insert("command".into(), json!(command));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn pointer_request_map(
    context: &mut Context,
    command: &str,
    args: &[JsValue],
) -> JsResult<Map<String, Value>> {
    let mut request = Map::new();
    if let Some(Value::Array(items)) = arg_json(args, 0, context)? {
        if items.len() != 2 {
            return Err(type_error(format!(
                "cua.{command}([x, y]): array must contain exactly two numbers"
            )));
        }
        let x = items[0]
            .as_i64()
            .ok_or_else(|| type_error(format!("cua.{command}: x must be a number")))?;
        let y = items[1]
            .as_i64()
            .ok_or_else(|| type_error(format!("cua.{command}: y must be a number")))?;
        merge_options(&mut request, arg_object(args, 1, command, context)?);
        request.insert("x".into(), json!(x));
        request.insert("y".into(), json!(y));
    } else if let Some(Value::Object(map)) = arg_json(args, 0, context)? {
        request.extend(map);
        merge_options(&mut request, arg_object(args, 1, command, context)?);
    } else {
        let x = arg_number(args, 0, command, "x", context)?;
        let y = arg_number(args, 1, command, "y", context)?;
        merge_options(&mut request, arg_object(args, 2, command, context)?);
        request.insert("x".into(), json!(x));
        request.insert("y".into(), json!(y));
    }
    request.insert("command".into(), json!(command));
    Ok(request)
}

fn pointer_request(context: &mut Context, command: &str, args: &[JsValue]) -> JsResult<JsValue> {
    let request = pointer_request_map(context, command, args)?;
    call_text(context, &Value::Object(request))
}

fn drag_request_map(context: &mut Context, args: &[JsValue]) -> JsResult<Map<String, Value>> {
    let mut request = Map::new();
    if let Some(Value::Object(map)) = arg_json(args, 0, context)? {
        request.extend(map);
        merge_options(&mut request, arg_object(args, 1, "drag", context)?);
    } else {
        let x1 = arg_number(args, 0, "drag", "x1", context)?;
        let y1 = arg_number(args, 1, "drag", "y1", context)?;
        let x2 = arg_number(args, 2, "drag", "x2", context)?;
        let y2 = arg_number(args, 3, "drag", "y2", context)?;
        merge_options(&mut request, arg_object(args, 4, "drag", context)?);
        request.insert("x1".into(), json!(x1));
        request.insert("y1".into(), json!(y1));
        request.insert("x2".into(), json!(x2));
        request.insert("y2".into(), json!(y2));
    }
    request.insert("command".into(), json!("drag"));
    Ok(request)
}

fn scroll_request_map(context: &mut Context, args: &[JsValue]) -> JsResult<Map<String, Value>> {
    let mut request = Map::new();
    if let Some(Value::Object(map)) = arg_json(args, 0, context)? {
        request.extend(map);
        merge_options(&mut request, arg_object(args, 1, "scroll", context)?);
    } else {
        let dy = arg_number(args, 0, "scroll", "dy", context)?;
        merge_options(&mut request, arg_object(args, 1, "scroll", context)?);
        request.insert("dy".into(), json!(dy));
    }
    request.insert("command".into(), json!("scroll"));
    Ok(request)
}

fn type_request_map(
    _context: &mut Context,
    text: String,
    options: Option<Map<String, Value>>,
) -> Map<String, Value> {
    let mut request = Map::new();
    merge_options(&mut request, options);
    request.insert("command".into(), json!("type"));
    request.insert("text".into(), json!(text));
    request
        .entry("refreshTree".to_string())
        .or_insert(json!(true));
    request
}

fn key_request_map(
    _context: &mut Context,
    key: String,
    options: Option<Map<String, Value>>,
) -> Map<String, Value> {
    let mut request = Map::new();
    merge_options(&mut request, options);
    request.insert("command".into(), json!("key"));
    request.insert("key".into(), json!(key));
    request
        .entry("refreshTree".to_string())
        .or_insert(json!(true));
    request
}

fn js_call(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = match arg_json(args, 0, context)? {
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(type_error(
                "cua.call(request): request must be a plain object",
            ))
        }
        None => return Err(type_error("cua.call(request): request is required")),
    };
    if !request.contains_key("command") {
        if let Some(action) = request.remove("action") {
            request.insert("command".into(), action);
        }
    }
    call_json(context, &Value::Object(request))
}

fn js_frontmost(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let response = call_raw(context, &json!({"command": "frontmost"}))?;
    let frontmost = response.get("frontmost").cloned().unwrap_or(response);
    JsValue::from_json(&frontmost, context)
}

fn js_tree(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = Map::new();
    match arg_value(args, 0) {
        Some(value) if value.is_string() => {
            let app = value.to_string(context)?.to_std_string_escaped();
            request.insert("app".into(), json!(app));
        }
        _ => merge_options(&mut request, arg_object(args, 0, "tree", context)?),
    }
    request.insert("command".into(), json!("tree"));
    call_text(context, &Value::Object(request))
}

fn js_screenshot(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = Map::new();
    match arg_value(args, 0) {
        Some(value) if value.is_string() => {
            let app = value.to_string(context)?.to_std_string_escaped();
            request.insert("app".into(), json!(app));
        }
        _ => merge_options(&mut request, arg_object(args, 0, "screenshot", context)?),
    }
    request.insert("command".into(), json!("screenshot"));
    call_json(context, &Value::Object(request))
}

fn js_zoom(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = arg_object(args, 0, "zoom", context)?
        .ok_or_else(|| type_error("cua.zoom({x, y, w, h, ...}): argument 1 must be an object"))?;
    request.insert("command".into(), json!("zoom"));
    call_json(context, &Value::Object(request))
}

fn js_click(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    pointer_request(context, "click", args)
}

fn js_double_click(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    pointer_request(context, "double_click", args)
}

fn js_right_click(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    pointer_request(context, "right_click", args)
}

fn js_drag(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let request = drag_request_map(context, args)?;
    call_text(context, &Value::Object(request))
}

fn js_scroll(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let request = scroll_request_map(context, args)?;
    call_text(context, &Value::Object(request))
}

fn js_type(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let text = arg_string(args, 0, "type", "text", context)?;
    let options = arg_object(args, 1, "type", context)?;
    let request = type_request_map(context, text, options);
    call_text(context, &Value::Object(request))
}

fn js_key(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let key = arg_string(args, 0, "key", "key", context)?;
    let options = arg_object(args, 1, "key", context)?;
    let request = key_request_map(context, key, options);
    call_text(context, &Value::Object(request))
}

fn js_wait(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ms = arg_number(args, 0, "wait", "ms", context)?;
    call_text(context, &json!({"command": "wait", "ms": ms}))
}

#[derive(Default)]
struct WaitCondition {
    tree_contains: Vec<String>,
    tree_not_contains: Vec<String>,
    value_equals: Vec<(String, String)>,
    frontmost: Option<String>,
    window_title: Option<String>,
}

impl WaitCondition {
    fn needs_tree(&self) -> bool {
        !self.tree_contains.is_empty()
            || !self.tree_not_contains.is_empty()
            || !self.value_equals.is_empty()
            || self.window_title.is_some()
    }
}

struct WaitOptions {
    app: Option<String>,
    window_id: Option<String>,
    max_elements: Option<u64>,
    max_depth: Option<u64>,
    timeout_ms: u64,
    interval_ms: u64,
}

fn wait_condition_strings(value: &Value, key: &str, method: &str) -> JsResult<Vec<String>> {
    match value {
        Value::String(text) if !text.is_empty() => Ok(vec![text.clone()]),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::String(text) if !text.is_empty() => out.push(text.clone()),
                    _ => {
                        return Err(type_error(format!(
                            "cua.{method}: condition `{key}` must contain non-empty strings"
                        )))
                    }
                }
            }
            if out.is_empty() {
                return Err(type_error(format!(
                    "cua.{method}: condition `{key}` must not be an empty array"
                )));
            }
            Ok(out)
        }
        _ => Err(type_error(format!(
            "cua.{method}: condition `{key}` must be a string or an array of strings"
        ))),
    }
}

fn parse_wait_condition(condition: &Value, method: &str) -> JsResult<WaitCondition> {
    let Some(map) = condition.as_object() else {
        return Err(type_error(format!(
            "cua.{method}: condition must be a plain declarative object"
        )));
    };
    let mut parsed = WaitCondition::default();
    let mut recognized = 0usize;
    for (key, value) in map {
        match key.as_str() {
            "treeContains" => {
                parsed.tree_contains = wait_condition_strings(value, key, method)?;
                recognized += 1;
            }
            "treeNotContains" => {
                parsed.tree_not_contains = wait_condition_strings(value, key, method)?;
                recognized += 1;
            }
            "valueEquals" => {
                let Some(object) = value.as_object() else {
                    return Err(type_error(format!(
                        "cua.{method}: condition `valueEquals` must be an object {{id, value}}"
                    )));
                };
                let id = object
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| {
                        type_error(format!(
                            "cua.{method}: condition `valueEquals` requires a non-empty `id`"
                        ))
                    })?;
                let expected = object.get("value").ok_or_else(|| {
                    type_error(format!(
                        "cua.{method}: condition `valueEquals` requires a `value`"
                    ))
                })?;
                let expected = match expected {
                    Value::String(text) => text.clone(),
                    Value::Null => "null".to_string(),
                    other => other.to_string(),
                };
                parsed.value_equals.push((id.to_string(), expected));
                recognized += 1;
            }
            "frontmost" => {
                let app = value
                    .as_str()
                    .map(str::trim)
                    .filter(|app| !app.is_empty())
                    .ok_or_else(|| {
                        type_error(format!(
                            "cua.{method}: condition `frontmost` must be a non-empty app name or bundle id"
                        ))
                    })?;
                parsed.frontmost = Some(app.to_string());
                recognized += 1;
            }
            "windowTitle" => {
                let title = value
                    .as_str()
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .ok_or_else(|| {
                        type_error(format!(
                            "cua.{method}: condition `windowTitle` must be a non-empty string"
                        ))
                    })?;
                parsed.window_title = Some(title.to_string());
                recognized += 1;
            }
            other => {
                return Err(type_error(format!(
                    "cua.{method}: unknown condition `{other}` (use treeContains, treeNotContains, valueEquals, frontmost, windowTitle)"
                )))
            }
        }
    }
    if recognized == 0 {
        return Err(type_error(format!(
            "cua.{method}: condition object must contain at least one condition"
        )));
    }
    Ok(parsed)
}

fn wait_option_number(
    options: &Map<String, Value>,
    key: &str,
    method: &str,
) -> JsResult<Option<f64>> {
    let Some(value) = options.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let number = value
        .as_f64()
        .or_else(|| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<f64>().ok())
        })
        .ok_or_else(|| type_error(format!("cua.{method}: option `{key}` must be a number")))?;
    if !number.is_finite() {
        return Err(type_error(format!(
            "cua.{method}: option `{key}` must be a finite number"
        )));
    }
    Ok(Some(number))
}

fn parse_wait_options(options: Option<Map<String, Value>>, method: &str) -> JsResult<WaitOptions> {
    let options = options.unwrap_or_default();
    let app = match options.get("app") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if value.trim().is_empty() => None,
        Some(Value::String(value)) => Some(value.trim().to_string()),
        Some(_) => {
            return Err(type_error(format!(
                "cua.{method}: option `app` must be a string"
            )))
        }
    };
    let window_id = match options.get("windowId") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if value.trim().is_empty() => None,
        Some(Value::String(value)) => Some(value.trim().to_string()),
        Some(Value::Number(number)) => Some(number.to_string()),
        Some(_) => {
            return Err(type_error(format!(
                "cua.{method}: option `windowId` must be a string or number"
            )))
        }
    };
    let max_elements = wait_option_number(&options, "maxElements", method)?
        .map(|value| value.trunc().clamp(1.0, 2000.0) as u64);
    let max_depth = wait_option_number(&options, "maxDepth", method)?
        .map(|value| value.trunc().clamp(0.0, 64.0) as u64);
    let timeout_ms = wait_option_number(&options, "timeoutMs", method)?
        .map(|value| value.trunc().clamp(0.0, MAX_WAIT_UNTIL_TIMEOUT_MS as f64) as u64)
        .unwrap_or(DEFAULT_WAIT_UNTIL_TIMEOUT_MS);
    let interval_ms = wait_option_number(&options, "intervalMs", method)?
        .map(|value| value.trunc().clamp(1.0, 10_000.0) as u64)
        .unwrap_or(DEFAULT_WAIT_UNTIL_INTERVAL_MS);
    Ok(WaitOptions {
        app,
        window_id,
        max_elements,
        max_depth,
        timeout_ms,
        interval_ms,
    })
}

fn extract_tree_value(tree_text: &str, id: &str) -> Option<String> {
    let needle = format!("[{id}]");
    for line in tree_text.lines() {
        let Some(position) = line.find(&needle) else {
            continue;
        };
        let rest = &line[position + needle.len()..];
        let eq = rest.find(" = \"")?;
        let after = &rest[eq + 4..];
        let mut out = String::new();
        let mut chars = after.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => out.push(other),
                    None => break,
                },
                '"' => return Some(out),
                other => out.push(other),
            }
        }
        return Some(out);
    }
    None
}

fn frontmost_matches(frontmost: &Value, expected: &str) -> bool {
    let expected = expected.trim().to_ascii_lowercase();
    if expected.is_empty() {
        return false;
    }
    match frontmost {
        Value::String(app) => app.trim().eq_ignore_ascii_case(&expected),
        Value::Object(map) => {
            for key in ["app", "bundleId", "id"] {
                if let Some(value) = map.get(key).and_then(Value::as_str) {
                    if value.trim().eq_ignore_ascii_case(&expected) {
                        return true;
                    }
                }
            }
            if let Some(pid) = map.get("pid").and_then(Value::as_u64) {
                return pid.to_string() == expected;
            }
            false
        }
        _ => false,
    }
}

fn wait_condition_once(
    context: &mut Context,
    condition: &WaitCondition,
    options: &WaitOptions,
) -> (bool, Map<String, Value>) {
    let mut matched = true;
    let mut observation = Map::new();
    if condition.needs_tree() {
        let mut request = Map::new();
        request.insert("command".into(), json!("tree"));
        if let Some(app) = &options.app {
            request.insert("app".into(), json!(app));
        }
        if let Some(window_id) = &options.window_id {
            request.insert("windowId".into(), json!(window_id));
        }
        if let Some(max_elements) = options.max_elements {
            request.insert("maxElements".into(), json!(max_elements));
        }
        if let Some(max_depth) = options.max_depth {
            request.insert("maxDepth".into(), json!(max_depth));
        }
        match invoke_helper(context, &Value::Object(request)) {
            Ok(response) => {
                let tree_text = response
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let window_title = response
                    .get("windowTitle")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                observation.insert("tree".into(), json!(tree_text));
                if let Some(revision) = response.get("treeRevision").and_then(Value::as_u64) {
                    observation.insert("treeRevision".into(), json!(revision));
                }
                if let Some(title) = &window_title {
                    observation.insert("windowTitle".into(), json!(title));
                }
                for needle in &condition.tree_contains {
                    if !tree_text.contains(needle) {
                        matched = false;
                    }
                }
                for needle in &condition.tree_not_contains {
                    if tree_text.contains(needle) {
                        matched = false;
                    }
                }
                for (id, expected) in &condition.value_equals {
                    if extract_tree_value(&tree_text, id).as_deref() != Some(expected.as_str()) {
                        matched = false;
                    }
                }
                if let Some(expected_title) = &condition.window_title {
                    if window_title
                        .as_deref()
                        .map(str::trim)
                        .map(|title| title == expected_title.as_str())
                        != Some(true)
                    {
                        matched = false;
                    }
                }
            }
            Err(error) => {
                matched = false;
                observation.insert("lastError".into(), json!(error));
            }
        }
    }
    if let Some(expected_front) = &condition.frontmost {
        match invoke_helper(context, &json!({"command": "frontmost"})) {
            Ok(response) => {
                let frontmost = response.get("frontmost").cloned().unwrap_or(response);
                if !frontmost_matches(&frontmost, expected_front) {
                    matched = false;
                }
                observation.insert("frontmost".into(), frontmost);
            }
            Err(error) => {
                matched = false;
                observation.insert("lastError".into(), json!(error));
            }
        }
    }
    (matched, observation)
}

fn verification_status(matched: bool, observation: &Map<String, Value>) -> &'static str {
    if matched {
        "verified"
    } else if observation.contains_key("lastError") {
        "unknown"
    } else {
        "mismatch"
    }
}

fn verification_summary(
    status: &str,
    matched: bool,
    attempts: u64,
    waited_ms: u64,
    condition: &Value,
    observation: &Map<String, Value>,
) -> Value {
    json!({
        "kind": "observation",
        "status": status,
        "matched": matched,
        "attempts": attempts,
        "waitedMs": waited_ms,
        "condition": condition,
        "observation": Value::Object(observation.clone()),
    })
}

fn wait_until_evaluate(
    context: &mut Context,
    args: &[JsValue],
    method: &str,
) -> JsResult<(Value, Value)> {
    let condition_value = arg_json(args, 0, context)?.ok_or_else(|| {
        type_error(format!(
            "cua.{method}(condition, options?): condition is required"
        ))
    })?;
    let condition = parse_wait_condition(&condition_value, method)?;
    let options_map = arg_object(args, 1, method, context)?;
    let options = parse_wait_options(options_map, method)?;
    let started = Instant::now();
    let timeout = Duration::from_millis(options.timeout_ms);
    let interval = Duration::from_millis(options.interval_ms.max(1));
    let mut attempts = 0u64;
    loop {
        attempts += 1;
        let (matched, observation) = wait_condition_once(context, &condition, &options);
        if matched {
            let waited = started.elapsed().as_millis() as u64;
            let status = verification_status(true, &observation);
            let verification = verification_summary(
                status,
                true,
                attempts,
                waited,
                &condition_value,
                &observation,
            );
            return Ok((
                json!({
                    "ok": true,
                    "matched": true,
                    "attempts": attempts,
                    "waitedMs": waited,
                    "observation": Value::Object(observation),
                    "verification": verification,
                }),
                condition_value,
            ));
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            let waited = started.elapsed().as_millis() as u64;
            let status = verification_status(false, &observation);
            let verification = verification_summary(
                status,
                false,
                attempts,
                waited,
                &condition_value,
                &observation,
            );
            return Ok((
                json!({
                    "ok": false,
                    "matched": false,
                    "attempts": attempts,
                    "waitedMs": waited,
                    "observation": Value::Object(observation),
                    "verification": verification,
                }),
                condition_value,
            ));
        }
        let remaining = timeout.saturating_sub(elapsed);
        std::thread::sleep(interval.min(remaining));
    }
}

/// `cua.verify(condition, options?)` evaluates an observable condition once
/// and returns a structured verification summary. It never equates a screen
/// change with task completion: only the declared observable values decide.
fn js_verify(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let condition_value = arg_json(args, 0, context)?
        .ok_or_else(|| type_error("cua.verify(condition, options?): condition is required"))?;
    let condition = parse_wait_condition(&condition_value, "verify")?;
    let options_map = arg_object(args, 1, "verify", context)?;
    let options = parse_wait_options(options_map, "verify")?;
    let started = Instant::now();
    let (matched, observation) = wait_condition_once(context, &condition, &options);
    let waited = started.elapsed().as_millis() as u64;
    let status = verification_status(matched, &observation);
    let verification =
        verification_summary(status, matched, 1, waited, &condition_value, &observation);
    let result = json!({
        "ok": matched,
        "verified": matched,
        "status": status,
        "condition": condition_value,
        "attempts": 1,
        "waitedMs": waited,
        "observation": Value::Object(observation),
        "verification": verification,
    });
    JsValue::from_json(&result, context)
}

fn js_wait_until(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (result, _) = wait_until_evaluate(context, args, "waitUntil")?;
    JsValue::from_json(&result, context)
}

fn js_expect(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (result, condition_value) = wait_until_evaluate(context, args, "expect")?;
    if result.get("matched").and_then(Value::as_bool) == Some(true) {
        return JsValue::from_json(&result, context);
    }
    let attempts = result.get("attempts").and_then(Value::as_u64).unwrap_or(0);
    let waited = result.get("waitedMs").and_then(Value::as_u64).unwrap_or(0);
    let condition_text =
        serde_json::to_string(&condition_value).unwrap_or_else(|_| condition_value.to_string());
    let observation = result
        .get("observation")
        .map(|value| serde_json::to_string(value).unwrap_or_default())
        .unwrap_or_default();
    let observation: String = observation.chars().take(500).collect();
    Err(js_error(format!(
        "cua.expect condition not matched after {waited}ms ({attempts} attempt(s)): {condition_text}. Last observation: {observation}"
    )))
}

fn js_image(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let image_id = arg_string(args, 0, "image", "imageId", context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 1, "image", context)?);
    request.insert("command".into(), json!("image"));
    request.insert("imageId".into(), json!(image_id));
    let response = invoke_helper(context, &Value::Object(request)).map_err(js_error)?;
    if response.get("ok").and_then(Value::as_bool) == Some(false) {
        let code = response
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("image_not_found");
        let message = response
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("image handle is expired or evicted");
        return Err(js_error(format!(
            "cua.image({image_id}): {message} ({code}); image handles are short-lived and bounded — take a fresh screenshot"
        )));
    }
    store_last_receipt_json(context, &response)
}

#[derive(Debug, Clone)]
struct AxFieldInfo {
    id: String,
    title: String,
    automation_id: Option<String>,
    value: Option<String>,
}

#[derive(Debug, Clone)]
enum FieldLocator {
    AutomationId(String),
    Id(String),
}

impl FieldLocator {
    fn pass_id(&self) -> &str {
        match self {
            FieldLocator::AutomationId(value) | FieldLocator::Id(value) => value,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            FieldLocator::AutomationId(value) => json!({"automationId": value}),
            FieldLocator::Id(value) => json!({"id": value}),
        }
    }

    fn matches(&self, info: &AxFieldInfo) -> bool {
        match self {
            FieldLocator::AutomationId(value) => info.automation_id.as_deref() == Some(value),
            FieldLocator::Id(value) => info.id == *value,
        }
    }
}

fn parse_ax_quoted_at(text: &str) -> Option<(String, usize)> {
    let mut chars = text.char_indices();
    let (_, first) = chars.next()?;
    if first != '"' {
        return None;
    }
    let mut out = String::new();
    let mut escaped = false;
    for (index, ch) in chars {
        if escaped {
            match ch {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                other => out.push(other),
            }
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            '"' => return Some((out, index + 1)),
            other => out.push(other),
        }
    }
    None
}

fn parse_ax_quoted_attr(text: &str, key: &str) -> Option<String> {
    let marker = format!("{key}=\"");
    let start = text.find(&marker)?;
    parse_ax_quoted_at(&text[start + key.len() + 1..]).map(|(value, _)| value)
}

fn parse_ax_field_line(line: &str) -> Option<AxFieldInfo> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix('[')?;
    let close = rest.find(']')?;
    let id = rest[..close].trim();
    if id.is_empty() || id.chars().any(char::is_whitespace) {
        return None;
    }
    let after = rest[close + 1..].trim_start();
    let role_end = after
        .find(|ch: char| ch.is_whitespace() || ch == '"')
        .unwrap_or(after.len());
    if role_end == 0 {
        return None;
    }
    let mut tail = &after[role_end..];
    tail = tail.trim_start();
    let mut title = String::new();
    if tail.starts_with('"') {
        if let Some((parsed, consumed)) = parse_ax_quoted_at(tail) {
            title = parsed;
            tail = &tail[consumed..];
        }
    }
    let automation_id = parse_ax_quoted_attr(tail, "automationId");
    let value = tail
        .find(" = \"")
        .and_then(|index| parse_ax_quoted_at(&tail[index + 3..]).map(|(parsed, _)| parsed));
    Some(AxFieldInfo {
        id: id.to_string(),
        title,
        automation_id,
        value,
    })
}

fn parse_ax_field_lines(text: &str) -> Vec<AxFieldInfo> {
    text.lines().filter_map(parse_ax_field_line).collect()
}

#[derive(Debug, Clone)]
struct FillFieldSpec {
    label: String,
    id: Option<String>,
    automation_id: Option<String>,
    name: Option<String>,
    value: Value,
    expected: String,
}

fn scalar_expected_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn fill_optional_string(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key).and_then(|value| match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

fn parse_fill_fields(raw: &Value) -> JsResult<Vec<FillFieldSpec>> {
    let mut specs = Vec::new();
    match raw {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                let Some(map) = item.as_object() else {
                    return Err(type_error(format!(
                        "cua.fillForm: fields[{index}] must be an object"
                    )));
                };
                let value = map.get("value").cloned().ok_or_else(|| {
                    type_error(format!("cua.fillForm: fields[{index}] requires `value`"))
                })?;
                let id = fill_optional_string(map, "id");
                let automation_id = fill_optional_string(map, "automationId");
                let name = fill_optional_string(map, "field")
                    .or_else(|| fill_optional_string(map, "label"))
                    .or_else(|| fill_optional_string(map, "name"))
                    .or_else(|| fill_optional_string(map, "title"));
                if id.is_none() && automation_id.is_none() && name.is_none() {
                    return Err(type_error(format!(
                        "cua.fillForm: fields[{index}] needs `id`, `automationId` or a field label/name"
                    )));
                }
                let label = name
                    .clone()
                    .or_else(|| automation_id.clone())
                    .or_else(|| id.clone())
                    .unwrap_or_else(|| format!("field-{}", index + 1));
                let expected = scalar_expected_string(&value);
                specs.push(FillFieldSpec {
                    label,
                    id,
                    automation_id,
                    name,
                    value,
                    expected,
                });
            }
        }
        Value::Object(map) => {
            for (name, value) in map {
                let expected = scalar_expected_string(value);
                specs.push(FillFieldSpec {
                    label: name.clone(),
                    id: None,
                    automation_id: None,
                    name: Some(name.clone()),
                    value: value.clone(),
                    expected,
                });
            }
        }
        _ => {
            return Err(type_error(
                "cua.fillForm(fields, options?): fields must be an array of {id?, automationId?, label?, value} or an object map",
            ))
        }
    }
    if specs.is_empty() {
        return Err(type_error("cua.fillForm: fields must not be empty"));
    }
    Ok(specs)
}

fn resolve_fill_field<'a>(
    lines: &'a [AxFieldInfo],
    spec: &FillFieldSpec,
) -> Option<(FieldLocator, &'a AxFieldInfo)> {
    let selected = if let Some(automation_id) = spec.automation_id.as_deref() {
        lines
            .iter()
            .find(|info| info.automation_id.as_deref() == Some(automation_id))?
    } else if let Some(id) = spec.id.as_deref() {
        lines.iter().find(|info| info.id == id)?
    } else {
        let name = spec.name.as_deref()?;
        lines
            .iter()
            .find(|info| info.title == name)
            .or_else(|| {
                lines
                    .iter()
                    .find(|info| info.automation_id.as_deref() == Some(name))
            })
            .or_else(|| lines.iter().find(|info| info.id == name))?
    };
    let locator = match selected.automation_id.as_deref() {
        Some(automation_id) if !automation_id.is_empty() => {
            FieldLocator::AutomationId(automation_id.to_string())
        }
        _ => FieldLocator::Id(selected.id.clone()),
    };
    Some((locator, selected))
}

fn fill_target_options(options: &Map<String, Value>) -> Map<String, Value> {
    let mut target = Map::new();
    for key in ["app", "windowId", "maxElements", "maxDepth"] {
        if let Some(value) = options.get(key) {
            if !value.is_null() {
                target.insert(key.to_string(), value.clone());
            }
        }
    }
    target
}

fn app_identity(response: &Value) -> Option<String> {
    let app = response.get("app")?.as_object()?;
    let name = app.get("bundleId").and_then(Value::as_str).unwrap_or("");
    let label = app.get("app").and_then(Value::as_str).unwrap_or("");
    let pid = app.get("pid").and_then(Value::as_i64).unwrap_or(0);
    if name.is_empty() && label.is_empty() {
        return None;
    }
    Some(format!("{label}|{name}|{pid}"))
}

/// `cua.fillForm(fields, options?)` closes the loop locally: read the tree
/// once to resolve stable locators (preferring automationId), write each field
/// with a refresh and read its value back, stop on a new page or failure, and
/// return per-field results plus a verification summary. It never throws for
/// a field-level failure; the structured result carries the reason.
fn js_fill_form(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let fields_raw = arg_json(args, 0, context)?
        .ok_or_else(|| type_error("cua.fillForm(fields, options?): fields is required"))?;
    let specs = parse_fill_fields(&fields_raw)?;
    let options = arg_object(args, 1, "fillForm", context)?.unwrap_or_default();
    let stop_on_new_page = options
        .get("stopOnNewPage")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let target = fill_target_options(&options);
    let total = specs.len();

    let mut tree_request = target.clone();
    tree_request.insert("command".into(), json!("tree"));
    let tree_response = match invoke_helper(context, &Value::Object(tree_request)) {
        Ok(response) => response,
        Err(error) => {
            return JsValue::from_json(
                &json!({
                    "ok": false,
                    "filled": 0,
                    "total": total,
                    "results": [],
                    "changedFields": [],
                    "stoppedReason": "tree_error",
                    "skipped": total,
                    "error": error,
                    "observation": Value::Null,
                    "verification": {
                        "kind": "fillForm",
                        "status": "unknown",
                        "verifiedFields": 0,
                        "totalFields": total,
                    },
                }),
                context,
            );
        }
    };
    let initial_text = tree_response
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("");
    let initial_lines = parse_ax_field_lines(initial_text);
    let initial_title = tree_response
        .get("windowTitle")
        .and_then(Value::as_str)
        .map(str::to_string);
    let initial_identity = app_identity(&tree_response);
    let initial_tree_revision = tree_response
        .get("treeRevision")
        .cloned()
        .unwrap_or(Value::Null);
    let initial_app = tree_response.get("app").cloned().unwrap_or(Value::Null);

    let mut results: Vec<Value> = Vec::new();
    let mut changed_fields: Vec<String> = Vec::new();
    let mut filled = 0usize;
    let mut verified_fields = 0usize;
    let mut failed_fields = 0usize;
    let mut stopped_reason: Option<&'static str> = None;

    for spec in &specs {
        let Some((locator, info)) = resolve_fill_field(&initial_lines, spec) else {
            failed_fields += 1;
            results.push(json!({
                "field": spec.label,
                "ok": false,
                "verified": false,
                "error": "not_found",
                "expected": spec.expected,
                "actual": Value::Null,
            }));
            stopped_reason = Some("not_found");
            break;
        };
        let initial_value = info.value.clone().unwrap_or_default();
        let mut set_request = target.clone();
        set_request.insert("command".into(), json!("set_value"));
        set_request.insert("id".into(), json!(locator.pass_id()));
        set_request.insert("value".into(), spec.value.clone());
        set_request.insert("refreshTree".into(), json!(true));
        match invoke_helper(context, &Value::Object(set_request)) {
            Ok(response) => {
                let new_text = response.get("text").and_then(Value::as_str).unwrap_or("");
                let new_lines = parse_ax_field_lines(new_text);
                let new_title = response
                    .get("windowTitle")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let new_identity = app_identity(&response);
                let new_page =
                    (initial_title.is_some() && new_title.is_some() && new_title != initial_title)
                        || (initial_identity.is_some()
                            && new_identity.is_some()
                            && new_identity != initial_identity);
                let readback = new_lines
                    .iter()
                    .find(|candidate| locator.matches(candidate))
                    .map(|candidate| candidate.value.clone().unwrap_or_default());
                let changed = initial_value != spec.expected;
                if new_page && stop_on_new_page {
                    filled += 1;
                    if changed {
                        changed_fields.push(spec.label.clone());
                    }
                    results.push(json!({
                        "field": spec.label,
                        "ok": true,
                        "verified": false,
                        "navigated": true,
                        "locator": locator.to_json(),
                        "expected": spec.expected,
                        "actual": readback,
                        "changed": changed,
                        "windowTitle": new_title,
                    }));
                    stopped_reason = Some("new_page");
                    break;
                }
                let Some(actual) = readback else {
                    failed_fields += 1;
                    results.push(json!({
                        "field": spec.label,
                        "ok": false,
                        "verified": false,
                        "error": "element_missing",
                        "locator": locator.to_json(),
                        "expected": spec.expected,
                        "actual": Value::Null,
                    }));
                    stopped_reason = Some("element_missing");
                    break;
                };
                if actual != spec.expected {
                    failed_fields += 1;
                    results.push(json!({
                        "field": spec.label,
                        "ok": false,
                        "verified": false,
                        "error": "readback_mismatch",
                        "locator": locator.to_json(),
                        "expected": spec.expected,
                        "actual": actual,
                        "changed": changed,
                    }));
                    stopped_reason = Some("readback_mismatch");
                    break;
                }
                filled += 1;
                verified_fields += 1;
                if changed {
                    changed_fields.push(spec.label.clone());
                }
                results.push(json!({
                    "field": spec.label,
                    "ok": true,
                    "verified": true,
                    "locator": locator.to_json(),
                    "expected": spec.expected,
                    "actual": actual,
                    "changed": changed,
                    "treeRevision": response.get("treeRevision").cloned().unwrap_or(Value::Null),
                }));
            }
            Err(error) => {
                failed_fields += 1;
                results.push(json!({
                    "field": spec.label,
                    "ok": false,
                    "verified": false,
                    "error": "set_value_failed",
                    "message": error,
                    "locator": locator.to_json(),
                    "expected": spec.expected,
                    "actual": Value::Null,
                }));
                stopped_reason = Some("error");
                break;
            }
        }
    }
    let skipped = total.saturating_sub(results.len());
    let verification_status = match stopped_reason {
        None => "verified",
        Some(_) if filled > 0 => "partial",
        Some(_) => "failed",
    };
    let result = json!({
        "ok": stopped_reason.is_none() && filled == total,
        "filled": filled,
        "total": total,
        "results": results,
        "changedFields": changed_fields,
        "stoppedReason": stopped_reason,
        "skipped": skipped,
        "observation": {
            "kind": "tree",
            "treeRevision": initial_tree_revision,
            "windowTitle": initial_title,
            "app": initial_app,
        },
        "verification": {
            "kind": "fillForm",
            "status": verification_status,
            "verifiedFields": verified_fields,
            "failedFields": failed_fields,
            "totalFields": total,
            "stoppedReason": stopped_reason,
        },
    });
    JsValue::from_json(&result, context)
}

fn js_invoke(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    text_request(context, "invoke", args, 0, "id", 1)
}

fn js_select(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    text_request(context, "select", args, 0, "id", 1)
}

fn js_list_actions(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    text_request(context, "list_actions", args, 0, "id", 1)
}

fn js_set_value(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = arg_string(args, 0, "setValue", "id", context)?;
    let value = arg_json(args, 1, context)?
        .ok_or_else(|| type_error("cua.setValue(id, value): argument 2 is required"))?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 2, "setValue", context)?);
    request.insert("command".into(), json!("set_value"));
    request.insert("id".into(), json!(id));
    request.insert("value".into(), value);
    call_text(context, &Value::Object(request))
}

fn js_perform_action(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let id = arg_string(args, 0, "performAction", "id", context)?;
    let action = arg_string(args, 1, "performAction", "axAction", context)?;
    let argument = arg_json(args, 2, context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 3, "performAction", context)?);
    request.insert("command".into(), json!("perform_action"));
    request.insert("id".into(), json!(id));
    request.insert("axAction".into(), json!(action));
    if let Some(argument) = argument {
        request.insert("argument".into(), argument);
    }
    call_text(context, &Value::Object(request))
}

fn js_select_text(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = arg_string(args, 0, "selectText", "id", context)?;
    let text = arg_string(args, 1, "selectText", "text", context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 2, "selectText", context)?);
    request.insert("command".into(), json!("select_text"));
    request.insert("id".into(), json!(id));
    request.insert("text".into(), json!(text));
    call_text(context, &Value::Object(request))
}

fn js_batch(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(actions) = arg_json(args, 0, context)? else {
        return Err(type_error(
            "cua.batch(actions, options?): argument 1 must be an array",
        ));
    };
    let Value::Array(items) = actions else {
        return Err(type_error(
            "cua.batch(actions, options?): argument 1 must be an array",
        ));
    };
    if items.is_empty() {
        return Err(type_error("cua.batch: actions must not be empty"));
    }
    let mut normalized = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let Some(mut map) = item.as_object().cloned() else {
            return Err(type_error(format!(
                "cua.batch: actions[{}] must be an object",
                index + 1
            )));
        };
        if !map.contains_key("command") {
            if let Some(action) = map.remove("action") {
                map.insert("command".into(), action);
            } else {
                return Err(type_error(format!(
                    "cua.batch: actions[{}] needs `action` or `command`",
                    index + 1
                )));
            }
        }
        map.remove("refreshTree");
        if map.get("command").and_then(Value::as_str).is_none() {
            return Err(type_error(format!(
                "cua.batch: actions[{}].action must be a string",
                index + 1
            )));
        }
        normalized.push(Value::Object(map));
    }

    let mut request = Map::new();
    let mut observe = "auto".to_string();
    if let Some(value) = arg_value(args, 1) {
        if value.is_string() {
            observe = value.to_string(context)?.to_std_string_escaped();
        } else {
            let mut options = arg_object(args, 1, "batch", context)?.unwrap_or_default();
            if let Some(value) = options.remove("observe") {
                observe = value
                    .as_str()
                    .ok_or_else(|| type_error("cua.batch: observe must be a string"))?
                    .to_string();
            }
            request.extend(options);
        }
    }
    let observe = observe.trim().to_ascii_lowercase();
    if !matches!(observe.as_str(), "auto" | "ax" | "screenshot") {
        return Err(type_error(
            "cua.batch: observe must be one of auto, ax, screenshot",
        ));
    }
    let all_ax = normalized.iter().all(|item| {
        matches!(
            item.get("command").and_then(Value::as_str),
            Some("invoke" | "select" | "type" | "key" | "wait")
        )
    });
    let refresh_tree = observe == "ax" || (observe == "auto" && all_ax);
    request.insert("command".into(), json!("batch"));
    request.insert("actions".into(), Value::Array(normalized));
    request.insert("observe".into(), json!(observe));
    request.insert("refreshTree".into(), json!(refresh_tree));
    if refresh_tree {
        call_text(context, &Value::Object(request))
    } else {
        let receipt = invoke_helper(context, &Value::Object(request)).map_err(js_error)?;
        // Internal post-batch refresh: do not persist the JPEG to disk.
        let shot_request = json!({
            "command": "screenshot",
            "waitForNewFrameMs": 50,
            "followApp": true,
            "persist": false
        });
        let merged = match invoke_helper(context, &shot_request) {
            Ok(shot) => crate::computer_use::merge_action_observation_owned(receipt, shot),
            Err(error) => {
                crate::computer_use::action_receipt_with_observation_error(&receipt, &error)
            }
        };
        store_last_receipt_json(context, &merged)
    }
}

fn js_inspect(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut parts = Vec::with_capacity(args.len());
    let mut images = Vec::new();
    for arg in args {
        let (text, image) = inspect_value(arg, context)?;
        parts.push(text);
        if let Some(image) = image {
            images.push(image);
        }
    }
    let line = parts.join(" ");
    let env = context
        .get_data::<ProgramEnv>()
        .ok_or_else(|| js_error("internal error: program runtime missing"))?;
    let mut output = env.output.borrow_mut();
    output.push(line);
    for image in images {
        output.push_image(image);
    }
    Ok(JsValue::undefined())
}

fn js_console_log(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut parts = Vec::with_capacity(args.len());
    for arg in args {
        let (text, _) = inspect_value(arg, context)?;
        parts.push(text);
    }
    let env = context
        .get_data::<ProgramEnv>()
        .ok_or_else(|| js_error("internal error: program runtime missing"))?;
    env.output.borrow_mut().push(parts.join(" "));
    Ok(JsValue::undefined())
}

fn inspect_value(value: &JsValue, context: &mut Context) -> JsResult<(String, Option<String>)> {
    let json = value.to_json(context).ok().flatten();
    if let Some(json) = json {
        let has_image = json
            .get("image")
            .and_then(Value::as_str)
            .is_some_and(|image| !image.is_empty());
        if has_image {
            if let Some(observation) = crate::computer_use::observation_from_response_owned(0, json)
            {
                return Ok((
                    observation.caption,
                    observation.image_data_urls.into_iter().next(),
                ));
            }
            return Ok(("Screenshot attached.".to_string(), None));
        }
        return Ok((render_value(value, Some(&json), context), None));
    }
    Ok((render_value(value, None, context), None))
}

fn render_value(value: &JsValue, json: Option<&Value>, context: &mut Context) -> String {
    match json {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Object(map)) if map.is_empty() => stringify_js(value, context),
        Some(other) => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
        None => stringify_js(value, context),
    }
}

fn stringify_js(value: &JsValue, context: &mut Context) -> String {
    value
        .to_string(context)
        .map(|text| text.to_std_string_escaped())
        .unwrap_or_else(|_| format!("{}", value.display()))
}

// ─── DSH-style app / window objects and new cua methods ────────────────────

struct Bound {
    app: String,
    window_id: Option<String>,
}

impl Bound {
    fn insert(&self, request: &mut Map<String, Value>) {
        request.insert("app".into(), json!(self.app));
        if let Some(window_id) = &self.window_id {
            request.insert("windowId".into(), json!(window_id));
        }
    }
}

fn define_hidden(obj: &JsObject, key: &str, value: JsValue, context: &mut Context) -> JsResult<()> {
    let descriptor = PropertyDescriptor::builder()
        .value(value)
        .writable(false)
        .enumerable(false)
        .configurable(false)
        .build();
    obj.define_property_or_throw(js_string!(key), descriptor, context)
        .map(|_| ())
}

fn hidden_string(this: &JsValue, key: &str, context: &mut Context) -> JsResult<Option<String>> {
    let Some(obj) = this.as_object() else {
        return Ok(None);
    };
    let value = obj.get(js_string!(key), context)?;
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    Ok(Some(value.to_string(context)?.to_std_string_escaped()))
}

fn bound_from_this(this: &JsValue, context: &mut Context) -> JsResult<Bound> {
    let app = hidden_string(this, "__cua_app", context)?
        .ok_or_else(|| type_error("this is not a cua app/window handle"))?;
    let window_id = hidden_string(this, "__cua_window", context)?;
    Ok(Bound { app, window_id })
}

fn app_selector_from_value(
    value: &JsValue,
    method: &str,
    context: &mut Context,
) -> JsResult<Option<String>> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    if let Some(obj) = value.as_object() {
        if let Ok(hidden) = hidden_string(value, "__cua_app", context) {
            if hidden.is_some() {
                return Ok(hidden);
            }
        }
        let _ = obj;
        if let Ok(Some(json)) = value.to_json(context) {
            if let Some(id) = json
                .get("bundleId")
                .or_else(|| json.get("id"))
                .and_then(Value::as_str)
            {
                if !id.is_empty() {
                    return Ok(Some(id.to_string()));
                }
            }
        }
    }
    let text = value
        .to_string(context)
        .map(|s| s.to_std_string_escaped())
        .map_err(|_| {
            type_error(format!(
                "cua.{method}: app selector must be a string or app object"
            ))
        })?;
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}

fn js_string_array(values: &[Value], context: &mut Context) -> JsResult<JsValue> {
    JsValue::from_json(&Value::Array(values.to_vec()), context)
}

fn make_app_object(info: &Value, selector: &str, context: &mut Context) -> JsResult<JsValue> {
    let bundle_id = info
        .get("bundleId")
        .or_else(|| info.get("id"))
        .and_then(Value::as_str)
        .unwrap_or(selector)
        .to_string();
    let display_name = info
        .get("displayName")
        .or_else(|| info.get("app"))
        .or_else(|| info.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(selector)
        .to_string();
    let pid = info.get("pid").cloned().unwrap_or(Value::Null);
    let identity = info
        .get("identity")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let is_running = info
        .get("isRunning")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let pid_value = JsValue::from_json(&pid, context)?;
    let mut builder = ObjectInitializer::new(context);
    builder
        .property(
            js_string!("id"),
            js_string!(bundle_id.clone()),
            Attribute::all(),
        )
        .property(
            js_string!("bundleId"),
            js_string!(bundle_id.clone()),
            Attribute::all(),
        )
        .property(
            js_string!("name"),
            js_string!(display_name.clone()),
            Attribute::all(),
        )
        .property(
            js_string!("displayName"),
            js_string!(display_name),
            Attribute::all(),
        )
        .property(
            js_string!("identity"),
            js_string!(identity),
            Attribute::all(),
        )
        .property(
            js_string!("isRunning"),
            JsValue::from(is_running),
            Attribute::all(),
        )
        .property(js_string!("pid"), pid_value, Attribute::all())
        .function(
            NativeFunction::from_fn_ptr(js_app_get_windows),
            js_string!("getWindows"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_get_window),
            js_string!("getWindow"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_tree),
            js_string!("getAccessibilityTree"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_screenshot),
            js_string!("getScreenshot"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_invoke),
            js_string!("invoke"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_select),
            js_string!("select"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_set_value),
            js_string!("setValue"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_perform_action),
            js_string!("performAction"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_select_text),
            js_string!("selectText"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_list_actions),
            js_string!("listActions"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_click),
            js_string!("click"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_double_click),
            js_string!("doubleClick"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_right_click),
            js_string!("rightClick"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_drag),
            js_string!("drag"),
            5,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_scroll),
            js_string!("scroll"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_type_text),
            js_string!("typeText"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_press_key),
            js_string!("pressKey"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_paste),
            js_string!("paste"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_send_key_event),
            js_string!("sendKeyEvent"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_mouse_move),
            js_string!("mouseMove"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_toggle_mouse),
            js_string!("toggleMouse"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_get_action_schema),
            js_string!("getActionSchema"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_activate),
            js_string!("activate"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_launch),
            js_string!("launch"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_app_show),
            js_string!("show"),
            0,
        );
    let object = builder.build();
    let selector = if bundle_id.is_empty() {
        selector.to_string()
    } else {
        bundle_id
    };
    define_hidden(
        &object,
        "__cua_app",
        JsValue::from(js_string!(selector)),
        context,
    )?;
    Ok(JsValue::from(object))
}

fn make_window_object(
    info: &Value,
    app: &str,
    fallback_id: &str,
    context: &mut Context,
) -> JsResult<JsValue> {
    let window_id = info
        .get("windowId")
        .or_else(|| info.get("id"))
        .and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| fallback_id.to_string());
    let title = info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let app_name = info
        .get("appName")
        .and_then(Value::as_str)
        .unwrap_or(app)
        .to_string();
    let bounds = info.get("bounds").cloned().unwrap_or(Value::Null);
    let is_on_screen = info
        .get("isOnScreen")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let bounds_value = JsValue::from_json(&bounds, context)?;
    let mut builder = ObjectInitializer::new(context);
    builder
        .property(
            js_string!("windowId"),
            js_string!(window_id.clone()),
            Attribute::all(),
        )
        .property(
            js_string!("id"),
            js_string!(window_id.clone()),
            Attribute::all(),
        )
        .property(
            js_string!("appName"),
            js_string!(app_name),
            Attribute::all(),
        )
        .property(js_string!("title"), js_string!(title), Attribute::all())
        .property(js_string!("bounds"), bounds_value, Attribute::all())
        .property(
            js_string!("isOnScreen"),
            JsValue::from(is_on_screen),
            Attribute::all(),
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_tree),
            js_string!("getAccessibilityTree"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_screenshot),
            js_string!("getScreenshot"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_invoke),
            js_string!("invoke"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_select),
            js_string!("select"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_set_value),
            js_string!("setValue"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_perform_action),
            js_string!("performAction"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_select_text),
            js_string!("selectText"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_list_actions),
            js_string!("listActions"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_click),
            js_string!("click"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_double_click),
            js_string!("doubleClick"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_right_click),
            js_string!("rightClick"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_drag),
            js_string!("drag"),
            5,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_scroll),
            js_string!("scroll"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_type_text),
            js_string!("typeText"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_press_key),
            js_string!("pressKey"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_paste),
            js_string!("paste"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_send_key_event),
            js_string!("sendKeyEvent"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_mouse_move),
            js_string!("mouseMove"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_toggle_mouse),
            js_string!("toggleMouse"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_get_action_schema),
            js_string!("getActionSchema"),
            1,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_show),
            js_string!("show"),
            0,
        )
        .function(
            NativeFunction::from_fn_ptr(js_window_activate),
            js_string!("activate"),
            0,
        );
    let object = builder.build();
    define_hidden(
        &object,
        "__cua_app",
        JsValue::from(js_string!(app)),
        context,
    )?;
    define_hidden(
        &object,
        "__cua_window",
        JsValue::from(js_string!(window_id)),
        context,
    )?;
    Ok(JsValue::from(object))
}

fn apps_from_response(response: &Value) -> Vec<Value> {
    response
        .get("apps")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| response.as_array().cloned())
        .unwrap_or_default()
}

fn windows_from_response(response: &Value) -> Vec<Value> {
    response
        .get("windows")
        .and_then(Value::as_array)
        .cloned()
        .or_else(|| response.as_array().cloned())
        .unwrap_or_default()
}

fn app_info_for_selector(selector: &str, context: &mut Context) -> JsResult<Value> {
    let response = call_raw(context, &json!({"command": "find_apps", "query": selector}))
        .unwrap_or_else(|_| json!({"ok": true, "apps": []}));
    let apps = apps_from_response(&response);
    let lower = selector.to_lowercase();
    let matched = apps
        .iter()
        .find(|app| {
            ["id", "bundleId", "displayName", "app", "identity"]
                .iter()
                .filter_map(|key| app.get(*key).and_then(Value::as_str))
                .any(|value| value.to_lowercase() == lower)
        })
        .or_else(|| apps.first())
        .cloned();
    Ok(matched.unwrap_or_else(|| {
        json!({
            "id": selector,
            "bundleId": selector,
            "displayName": selector,
            "app": selector,
            "isRunning": false,
            "pid": null,
            "identity": ""
        })
    }))
}

fn js_get_capabilities(
    _this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    stripped_response(context, &json!({"command": "capabilities"}))
}

fn js_get_state(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    stripped_response(context, &json!({"command": "state"}))
}

fn js_list_apps(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let response = call_raw(context, &json!({"command": "list_apps"}))?;
    js_string_array(&apps_from_response(&response), context)
}

fn js_find_apps(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let query = args
        .first()
        .filter(|value| !value.is_undefined() && !value.is_null())
        .map(|value| value.to_string(context).map(|s| s.to_std_string_escaped()))
        .transpose()?
        .unwrap_or_default();
    let response = call_raw(context, &json!({"command": "find_apps", "query": query}))?;
    js_string_array(&apps_from_response(&response), context)
}

fn js_get_app(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let selector = app_selector_from_value(
        args.first().unwrap_or(&JsValue::undefined()),
        "getApp",
        context,
    )?
    .ok_or_else(|| type_error("cua.getApp(identifier): identifier is required"))?;
    let info = app_info_for_selector(&selector, context)?;
    make_app_object(&info, &selector, context)
}

fn js_list_windows(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let app = app_selector_from_value(
        args.first().unwrap_or(&JsValue::undefined()),
        "listWindows",
        context,
    )?;
    let mut request = json!({"command": "list_windows"});
    if let Some(app) = &app {
        request["app"] = json!(app);
    }
    let response = call_raw(context, &request)?;
    js_string_array(&windows_from_response(&response), context)
}

fn js_get_window(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let window_id = arg_string(args, 0, "getWindow", "windowId", context)?;
    let undefined = JsValue::undefined();
    let second = args.get(1).unwrap_or(&undefined);
    let app = if second.as_object().is_some() {
        let options = second.to_json(context)?;
        match options
            .as_ref()
            .and_then(|value| value.get("app"))
            .and_then(Value::as_str)
        {
            Some(app) => Some(app.to_string()),
            None => app_selector_from_value(second, "getWindow", context)?,
        }
    } else {
        app_selector_from_value(second, "getWindow", context)?
    };
    let mut request = json!({"command": "list_windows"});
    if let Some(app) = &app {
        request["app"] = json!(app);
    }
    let response =
        call_raw(context, &request).unwrap_or_else(|_| json!({"ok": true, "windows": []}));
    let info = windows_from_response(&response).into_iter().find(|window| {
        window
            .get("windowId")
            .and_then(|value| match value {
                Value::String(text) => Some(text.as_str()),
                _ => None,
            })
            .is_some_and(|id| id == window_id)
    });
    let resolved_app = app
        .or_else(|| {
            info.as_ref()
                .and_then(|window| window.get("appName"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    make_window_object(
        &info.unwrap_or_else(|| json!({"windowId": window_id, "appName": resolved_app})),
        &resolved_app,
        &window_id,
        context,
    )
}

fn js_activate(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let app = app_selector_from_value(
        args.first().unwrap_or(&JsValue::undefined()),
        "activate",
        context,
    )?
    .ok_or_else(|| type_error("cua.activate(app): app is required"))?;
    call_json(context, &json!({"command": "activate", "app": app}))
}

fn js_launch_app(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let app = app_selector_from_value(
        args.first().unwrap_or(&JsValue::undefined()),
        "launchApp",
        context,
    )?
    .ok_or_else(|| type_error("cua.launchApp(app): app is required"))?;
    let response = call_raw(context, &json!({"command": "launch_app", "app": app}))?;
    let info = response
        .get("app")
        .cloned()
        .unwrap_or_else(|| response.clone());
    make_app_object(&info, &app, context)
}

fn js_show(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let undefined = JsValue::undefined();
    let argument = args.first().unwrap_or(&undefined);
    let app = app_selector_from_value(argument, "show", context)?
        .ok_or_else(|| type_error("cua.show(app): app or window is required"))?;
    let mut request = json!({"command": "show", "app": app});
    if let Some(window_id) = hidden_string(argument, "__cua_window", context)? {
        request["windowId"] = json!(window_id);
    }
    call_json(context, &request)
}

fn js_paste(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let text = arg_string(args, 0, "paste", "text", context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 1, "paste", context)?);
    request.insert("command".into(), json!("paste"));
    request.insert("text".into(), json!(text));
    call_text(context, &Value::Object(request))
}

fn direction_from_str(direction: &str, method: &str) -> JsResult<bool> {
    match direction.to_ascii_lowercase().as_str() {
        "down" => Ok(true),
        "up" => Ok(false),
        other => Err(type_error(format!(
            "{method}: direction must be \"down\" or \"up\", got {other:?}"
        ))),
    }
}

fn direction_from_json(value: &Value, method: &str) -> JsResult<bool> {
    match value {
        Value::Bool(down) => Ok(*down),
        Value::String(text) => direction_from_str(text, method),
        _ => Err(type_error(format!(
            "{method}: direction must be a boolean or \"down\"/\"up\""
        ))),
    }
}

fn mouse_move_request_map(
    context: &mut Context,
    args: &[JsValue],
    method: &str,
) -> JsResult<Map<String, Value>> {
    let mut request = Map::new();
    match arg_json(args, 0, context)? {
        Some(Value::Object(map)) => {
            request.extend(map);
            merge_options(&mut request, arg_object(args, 1, method, context)?);
        }
        Some(Value::Array(items)) => {
            if items.len() != 2 {
                return Err(type_error(format!(
                    "{method}([x, y]): array must contain exactly two numbers"
                )));
            }
            let x = items[0]
                .as_i64()
                .ok_or_else(|| type_error(format!("{method}: x must be a number")))?;
            let y = items[1]
                .as_i64()
                .ok_or_else(|| type_error(format!("{method}: y must be a number")))?;
            merge_options(&mut request, arg_object(args, 1, method, context)?);
            request.insert("x".into(), json!(x));
            request.insert("y".into(), json!(y));
        }
        _ => {
            let x = arg_number(args, 0, method, "x", context)?;
            let y = arg_number(args, 1, method, "y", context)?;
            merge_options(&mut request, arg_object(args, 2, method, context)?);
            request.insert("x".into(), json!(x));
            request.insert("y".into(), json!(y));
        }
    }
    request.insert("command".into(), json!("mouse_move"));
    Ok(request)
}

fn normalize_toggle_mouse_map(
    request: &mut Map<String, Value>,
    method: &str,
    context: &mut Context,
) -> JsResult<()> {
    if let Some(button) = request.remove("mouseButton") {
        request.entry("button".to_string()).or_insert(button);
    }
    if let Some(direction) = request.remove("direction") {
        let down = direction_from_json(&direction, method)?;
        request.insert("down".into(), json!(down));
    }
    if let Some(Value::String(direction)) = request.get("down").cloned() {
        let down = direction_from_str(&direction, method)?;
        request.insert("down".into(), json!(down));
    }
    if !request.contains_key("down") {
        request.insert("down".into(), json!(true));
    }
    if !request.contains_key("button") {
        request.insert("button".into(), json!("left"));
    }
    let _ = context;
    Ok(())
}

fn toggle_mouse_request_map(
    context: &mut Context,
    args: &[JsValue],
    method: &str,
) -> JsResult<Map<String, Value>> {
    let mut request = Map::new();
    match arg_json(args, 0, context)? {
        Some(Value::Object(map)) => {
            request.extend(map);
            merge_options(&mut request, arg_object(args, 1, method, context)?);
        }
        Some(Value::String(button)) => {
            request.insert("button".into(), json!(button));
            if let Some(Value::String(direction)) = arg_json(args, 1, context)? {
                request.insert(
                    "down".into(),
                    json!(direction_from_str(&direction, method)?),
                );
                merge_options(&mut request, arg_object(args, 2, method, context)?);
            } else {
                merge_options(&mut request, arg_object(args, 1, method, context)?);
            }
        }
        Some(Value::Bool(down)) => {
            request.insert("down".into(), json!(down));
            merge_options(&mut request, arg_object(args, 1, method, context)?);
        }
        _ => {
            merge_options(&mut request, arg_object(args, 0, method, context)?);
        }
    }
    normalize_toggle_mouse_map(&mut request, method, context)?;
    request.insert("command".into(), json!("toggle_mouse"));
    Ok(request)
}

fn send_key_event_request_map(
    context: &mut Context,
    args: &[JsValue],
    method: &str,
) -> JsResult<Map<String, Value>> {
    let key = arg_string(args, 0, method, "key", context)?;
    let mut request = Map::new();
    request.insert("key".into(), json!(key));
    match arg_json(args, 1, context)? {
        Some(Value::String(direction)) => {
            request.insert(
                "down".into(),
                json!(direction_from_str(&direction, method)?),
            );
            merge_options(&mut request, arg_object(args, 2, method, context)?);
        }
        Some(Value::Object(mut map)) => {
            if let Some(direction) = map.remove("direction") {
                map.insert(
                    "down".into(),
                    json!(direction_from_json(&direction, method)?),
                );
            }
            request.extend(map);
            merge_options(&mut request, arg_object(args, 2, method, context)?);
        }
        Some(Value::Bool(down)) => {
            request.insert("down".into(), json!(down));
            merge_options(&mut request, arg_object(args, 2, method, context)?);
        }
        _ => {
            merge_options(&mut request, arg_object(args, 1, method, context)?);
        }
    }
    if let Some(Value::String(direction)) = request.get("down").cloned() {
        let down = direction_from_str(&direction, method)?;
        request.insert("down".into(), json!(down));
    }
    if !request.contains_key("down") {
        request.insert("down".into(), json!(true));
    }
    request.insert("command".into(), json!("send_key_event"));
    Ok(request)
}

fn js_mouse_move(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let request = mouse_move_request_map(context, args, "mouseMove")?;
    call_text(context, &Value::Object(request))
}

fn js_toggle_mouse(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let request = toggle_mouse_request_map(context, args, "toggleMouse")?;
    call_text(context, &Value::Object(request))
}

fn js_send_key_event(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let request = send_key_event_request_map(context, args, "sendKeyEvent")?;
    call_text(context, &Value::Object(request))
}

fn js_get_action_schema(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let schema = action_schema();
    let selected = if let Some(name) = args
        .first()
        .filter(|value| !value.is_undefined() && !value.is_null())
    {
        let name = name.to_string(context)?.to_std_string_escaped();
        schema.get(&name).cloned().unwrap_or(Value::Null)
    } else {
        schema
    };
    JsValue::from_json(&selected, context)
}

pub(crate) fn action_schema() -> Value {
    let mut schema = json!({
        "getCapabilities": {"returns": "platform, permissions, systemInput, sessionLocked, methods"},
        "getState": {"returns": "capabilities plus frontmost application and screen"},
        "listApps": {"returns": "running applications"},
        "findApps": {"args": ["query"], "returns": "matching running or installed applications, including UWP AUMIDs"},
        "getApp": {"args": ["identifier"], "returns": "app handle with getWindows/getWindow/getAccessibilityTree/getScreenshot/invoke/select/setValue/performAction/selectText/listActions/click/typeText/pressKey/paste/sendKeyEvent/mouseMove/toggleMouse/activate/launch/show/getActionSchema"},
        "listWindows": {"args": ["app?"], "returns": "window info list"},
        "getWindow": {"args": ["windowId", "app?"], "returns": "window handle with getAccessibilityTree/getScreenshot/invoke/select/setValue/performAction/selectText/listActions/click/typeText/pressKey/paste/sendKeyEvent/mouseMove/toggleMouse/scroll/drag/show/activate/getActionSchema"},
        "activate": {"args": ["app"], "note": "brings the app to the foreground"},
        "launchApp": {"args": ["app"], "returns": "app handle"},
        "show": {"args": ["app or window"], "note": "restores a minimized window"},
        "click": {"args": ["x, y, options?", "object", "[x, y]"], "options": ["input: auto|app|system", "modifiers", "windowId", "app", "relative", "leaseMs"], "note": "coordinates in the latest screenshot (or in that window's scoped screenshot when windowId/app is given); relative:true uses 0..999. Returns text; cua.lastReceipt() has dispatch, dispatched/route/foregroundChanged/heldInput, observation and verification"},
        "doubleClick": {"args": ["x, y, options?", "object", "[x, y]"], "note": "same options and receipt fields as click"},
        "rightClick": {"args": ["x, y, options?", "object", "[x, y]"], "note": "same options and receipt fields as click"},
        "drag": {"args": ["x1, y1, x2, y2, options?", "object"], "note": "integer pixels or relative:true thousandths; returns dispatch receipt"},
        "scroll": {"args": ["dy, options?", "object"], "note": "positive dy scrolls up; options include x, y, dx, app, windowId, relative"},
        "invoke": {"args": ["id", "options?"], "note": "accessibility default action on a tree element id; returns refreshed tree when available"},
        "select": {"args": ["id", "options?"], "note": "selects a selectable row/cell/list item by element id"},
        "setValue": {"args": ["id", "value", "options?"], "note": "writes a control value and refreshes the tree"},
        "performAction": {"args": ["id", "axAction", "argument?", "options?"], "note": "runs an advertised accessibility action from listActions"},
        "selectText": {"args": ["id", "text", "options?"], "note": "selects a literal text occurrence or places a caret beside it"},
        "listActions": {"args": ["id", "options?"], "note": "lists the accessibility action names advertised by an element"},
        "type": {"args": ["text", "options?"]},
        "key": {"args": ["combo", "options?"]},
        "pressKey": {"args": ["key, modifiers?, options?"], "note": "available on app and window handles; modifiers array is combined with key, third options object is forwarded (input, windowId, app, refreshTree)"},
        "getActionSchema": {"args": ["name?"], "returns": "this schema or one action's entry"},
        "lastReceipt": {"args": [], "returns": "raw response of the most recent helper call (dispatched, route, foregroundChanged, heldInput, path, frameId, treeRevision, axUnavailable, ...); cua only"},
        "paste": {"args": ["text", "options?"]},
        "mouseMove": {"args": ["x, y, options?", "[x, y]", "object"]},
        "toggleMouse": {"args": ["button, direction, options?", "down, options?", "object"]},
        "sendKeyEvent": {"args": ["key, \"down\"|\"up\", options?", "key, boolean"]}
    });
    let rest = json!({
        "tree": {"args": ["app? or options"], "options": ["app", "windowId", "maxElements", "maxDepth", "includeScreenshot", "showDiff", "expectedTreeRevision"], "fields": ["treeRevision", "automationId", "class", "patterns", "valueWritable"], "note": "showDiff diffs against the previous tree of the same app/window target only"},
        "screenshot": {"args": ["app? or options"], "options": ["app", "windowId", "maxWidth (default 2048)", "stream (macOS short-burst SCStream, falls back)", "includeImage (default true; false omits base64 and returns imageId)"], "returns": "text, image (unless includeImage:false), imageId, path, width, height, frameId, observation; app/window getScreenshot covers that target"},
        "image": {"args": ["imageId", "options?"], "returns": "base64 image for a short-lived imageId; throws a clear expired/evicted error (image_not_found) when the handle is gone"},
        "zoom": {"args": ["x, y, w, h, options?"]},
        "batch": {"args": ["actions", "options?"], "options": ["observe: auto|ax|screenshot", "expectedFrameId", "expectedTreeRevision", "deadlineMs"], "returns": "text, treeRevision or image, completedSteps, failedStep, dispatch, observation, verification"},
        "wait": {"args": ["ms"]},
        "waitUntil": {
            "args": ["condition", "options?"],
            "condition": [
                "treeContains: string | string[] (all listed strings present in the tree text)",
                "treeNotContains: string | string[] (none of the listed strings present)",
                "valueEquals: {id, value} (element line's `= \"value\"` matches)",
                "frontmost: string (app name or bundle id equals the frontmost app)",
                "windowTitle: string (target window title equals)"
            ],
            "options": ["app", "windowId", "maxElements", "maxDepth", "timeoutMs (default 3000, max 10000)", "intervalMs (default 100)"],
            "returns": "{ok, matched, attempts, waitedMs, observation, verification}; polls tree/frontmost only, stops on first match, never throws on timeout"
        },
        "expect": {
            "args": ["condition", "options?"],
            "note": "same declarative condition/options as waitUntil, but throws a clear Error when the condition is not matched within timeoutMs"
        },
        "verify": {
            "args": ["condition", "options?"],
            "condition": ["treeContains", "treeNotContains", "valueEquals", "frontmost", "windowTitle"],
            "returns": "{ok, verified, status: verified|mismatch|unknown, condition, attempts:1, waitedMs, observation, verification}; evaluates only observable values once and never treats screen change alone as completion"
        },
        "fillForm": {
            "args": ["fields", "options?"],
            "fields": "[{id?, automationId?, label?/name?/title?, value}] or {label: value}; reads the tree once to resolve stable locators (preferring automationId), writes each value with refreshTree:true and reads it back",
            "options": ["app", "windowId", "maxElements", "maxDepth", "stopOnNewPage (default true)"],
            "returns": "{ok, filled, total, results, changedFields, stoppedReason, skipped, observation, verification}; stops at the first new page or failure, never throws for field failures"
        },
        "frontmost": {"returns": "frontmost application"},
        "call": {"args": ["raw helper request object"]}
    });
    if let (Value::Object(target), Value::Object(rest)) = (&mut schema, rest) {
        target.extend(rest);
    }
    schema
}

// ─── App handle methods ────────────────────────────────────────────────────

fn bound_options(
    this: &JsValue,
    args: &[JsValue],
    index: usize,
    method: &str,
    context: &mut Context,
) -> JsResult<(Bound, Map<String, Value>)> {
    let bound = bound_from_this(this, context)?;
    let mut request = arg_object(args, index, method, context)?.unwrap_or_default();
    bound.insert(&mut request);
    Ok((bound, request))
}

fn js_app_get_windows(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let response = call_raw(
        context,
        &json!({"command": "list_windows", "app": bound.app}),
    )?;
    js_string_array(&windows_from_response(&response), context)
}

fn js_app_get_window(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let window_id = arg_string(args, 0, "getWindow", "windowId", context)?;
    let response = call_raw(
        context,
        &json!({"command": "list_windows", "app": bound.app}),
    )
    .unwrap_or_else(|_| json!({"ok": true, "windows": []}));
    let info = windows_from_response(&response)
        .into_iter()
        .find(|window| {
            window
                .get("windowId")
                .and_then(|value| match value {
                    Value::String(text) => Some(text.clone()),
                    Value::Number(number) => Some(number.to_string()),
                    _ => None,
                })
                .is_some_and(|id| id == window_id)
        })
        .unwrap_or_else(|| json!({"windowId": window_id, "appName": bound.app}));
    make_window_object(&info, &bound.app, &window_id, context)
}

fn js_app_tree(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, request) = bound_options(this, args, 0, "getAccessibilityTree", context)?;
    let mut request = request;
    request.insert("command".into(), json!("tree"));
    call_text(context, &Value::Object(request))
}

fn js_app_screenshot(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, request) = bound_options(this, args, 0, "getScreenshot", context)?;
    let mut request = request;
    request.insert("command".into(), json!("screenshot"));
    call_json(context, &Value::Object(request))
}

fn js_app_invoke(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "invoke", context)?;
    let id = arg_string(args, 0, "invoke", "id", context)?;
    request.insert("command".into(), json!("invoke"));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn js_app_select(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "select", context)?;
    let id = arg_string(args, 0, "select", "id", context)?;
    request.insert("command".into(), json!("select"));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn js_app_list_actions(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "listActions", context)?;
    let id = arg_string(args, 0, "listActions", "id", context)?;
    request.insert("command".into(), json!("list_actions"));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn js_app_set_value(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 2, "setValue", context)?;
    let id = arg_string(args, 0, "setValue", "id", context)?;
    let value = arg_json(args, 1, context)?
        .ok_or_else(|| type_error("app.setValue(id, value): argument 2 is required"))?;
    request.insert("command".into(), json!("set_value"));
    request.insert("id".into(), json!(id));
    request.insert("value".into(), value);
    call_text(context, &Value::Object(request))
}

fn js_app_perform_action(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 3, "performAction", context)?;
    let id = arg_string(args, 0, "performAction", "id", context)?;
    let action = arg_string(args, 1, "performAction", "axAction", context)?;
    let argument = arg_json(args, 2, context)?;
    request.insert("command".into(), json!("perform_action"));
    request.insert("id".into(), json!(id));
    request.insert("axAction".into(), json!(action));
    if let Some(argument) = argument {
        request.insert("argument".into(), argument);
    }
    call_text(context, &Value::Object(request))
}

fn js_app_select_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 2, "selectText", context)?;
    let id = arg_string(args, 0, "selectText", "id", context)?;
    let text = arg_string(args, 1, "selectText", "text", context)?;
    request.insert("command".into(), json!("select_text"));
    request.insert("id".into(), json!(id));
    request.insert("text".into(), json!(text));
    call_text(context, &Value::Object(request))
}

fn js_app_click(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = pointer_request_map(context, "click", args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_double_click(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = pointer_request_map(context, "double_click", args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_right_click(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = pointer_request_map(context, "right_click", args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_drag(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = drag_request_map(context, args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_scroll(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = scroll_request_map(context, args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_type_text(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let text = arg_string(args, 0, "typeText", "text", context)?;
    let options = arg_object(args, 1, "typeText", context)?;
    let mut request = type_request_map(context, text, options);
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_press_key(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut key = arg_string(args, 0, "pressKey", "key", context)?;
    let mut options = None;
    if let Some(value) = arg_value(args, 1) {
        if let Some(Value::Array(mods)) = value.to_json(context)?.map(normalize_json_numbers) {
            let mut parts: Vec<String> = mods
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            parts.push(key);
            key = parts.join("+");
            // Third argument is the options object when argument 2 was the
            // modifiers array (e.g. pressKey('a', ['ctrl'], {input:'system'})).
            options = arg_object(args, 2, "pressKey", context)?;
        } else {
            options = arg_object(args, 1, "pressKey", context)?;
        }
    }
    let mut request = key_request_map(context, key, options);
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_paste(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "paste", context)?;
    let text = arg_string(args, 0, "paste", "text", context)?;
    request.insert("command".into(), json!("paste"));
    request.insert("text".into(), json!(text));
    call_text(context, &Value::Object(request))
}

fn js_app_mouse_move(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = mouse_move_request_map(context, args, "mouseMove")?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_toggle_mouse(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = toggle_mouse_request_map(context, args, "toggleMouse")?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_send_key_event(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = send_key_event_request_map(context, args, "sendKeyEvent")?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_app_activate(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    call_json(context, &json!({"command": "activate", "app": bound.app}))
}

fn js_app_launch(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let response = call_raw(context, &json!({"command": "launch_app", "app": bound.app}))?;
    let info = response
        .get("app")
        .cloned()
        .unwrap_or_else(|| response.clone());
    make_app_object(&info, &bound.app, context)
}

fn js_app_show(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    call_json(context, &json!({"command": "show", "app": bound.app}))
}

// ─── Window handle methods ────────────────────────────────────────────────

fn js_window_tree(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 0, "getAccessibilityTree", context)?;
    request.insert("command".into(), json!("tree"));
    call_text(context, &Value::Object(request))
}

fn js_window_screenshot(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 0, "getScreenshot", context)?;
    request.insert("command".into(), json!("screenshot"));
    call_json(context, &Value::Object(request))
}

fn js_window_invoke(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "invoke", context)?;
    let id = arg_string(args, 0, "invoke", "id", context)?;
    request.insert("command".into(), json!("invoke"));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn js_window_select(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "select", context)?;
    let id = arg_string(args, 0, "select", "id", context)?;
    request.insert("command".into(), json!("select"));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn js_window_list_actions(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "listActions", context)?;
    let id = arg_string(args, 0, "listActions", "id", context)?;
    request.insert("command".into(), json!("list_actions"));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn js_window_set_value(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 2, "setValue", context)?;
    let id = arg_string(args, 0, "setValue", "id", context)?;
    let value = arg_json(args, 1, context)?
        .ok_or_else(|| type_error("window.setValue(id, value): argument 2 is required"))?;
    request.insert("command".into(), json!("set_value"));
    request.insert("id".into(), json!(id));
    request.insert("value".into(), value);
    call_text(context, &Value::Object(request))
}

fn js_window_perform_action(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 3, "performAction", context)?;
    let id = arg_string(args, 0, "performAction", "id", context)?;
    let action = arg_string(args, 1, "performAction", "axAction", context)?;
    let argument = arg_json(args, 2, context)?;
    request.insert("command".into(), json!("perform_action"));
    request.insert("id".into(), json!(id));
    request.insert("axAction".into(), json!(action));
    if let Some(argument) = argument {
        request.insert("argument".into(), argument);
    }
    call_text(context, &Value::Object(request))
}

fn js_window_select_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 2, "selectText", context)?;
    let id = arg_string(args, 0, "selectText", "id", context)?;
    let text = arg_string(args, 1, "selectText", "text", context)?;
    request.insert("command".into(), json!("select_text"));
    request.insert("id".into(), json!(id));
    request.insert("text".into(), json!(text));
    call_text(context, &Value::Object(request))
}

fn js_window_click(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = pointer_request_map(context, "click", args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_double_click(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = pointer_request_map(context, "double_click", args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_right_click(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = pointer_request_map(context, "right_click", args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_drag(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = drag_request_map(context, args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_scroll(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = scroll_request_map(context, args)?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_type_text(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let text = arg_string(args, 0, "typeText", "text", context)?;
    let options = arg_object(args, 1, "typeText", context)?;
    let mut request = type_request_map(context, text, options);
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_press_key(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut key = arg_string(args, 0, "pressKey", "key", context)?;
    let mut options = None;
    if let Some(value) = arg_value(args, 1) {
        if let Some(Value::Array(mods)) = value.to_json(context)?.map(normalize_json_numbers) {
            let mut parts: Vec<String> = mods
                .into_iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            parts.push(key);
            key = parts.join("+");
            options = arg_object(args, 2, "pressKey", context)?;
        } else {
            options = arg_object(args, 1, "pressKey", context)?;
        }
    }
    let mut request = key_request_map(context, key, options);
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_paste(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let (_, mut request) = bound_options(this, args, 1, "paste", context)?;
    let text = arg_string(args, 0, "paste", "text", context)?;
    request.insert("command".into(), json!("paste"));
    request.insert("text".into(), json!(text));
    call_text(context, &Value::Object(request))
}

fn js_window_mouse_move(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = mouse_move_request_map(context, args, "mouseMove")?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_toggle_mouse(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = toggle_mouse_request_map(context, args, "toggleMouse")?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_send_key_event(
    this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = send_key_event_request_map(context, args, "sendKeyEvent")?;
    bound.insert(&mut request);
    call_text(context, &Value::Object(request))
}

fn js_window_show(this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    let mut request = json!({"command": "show", "app": bound.app});
    if let Some(window_id) = bound.window_id {
        request["windowId"] = json!(window_id);
    }
    call_json(context, &request)
}

fn js_window_activate(
    this: &JsValue,
    _args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let bound = bound_from_this(this, context)?;
    call_json(context, &json!({"command": "activate", "app": bound.app}))
}

// ─── Timers, process and minimal Node globals ──────────────────────────────

fn schedule_timer(args: &[JsValue], repeat: bool, context: &mut Context) -> JsResult<JsValue> {
    let callback = args
        .first()
        .cloned()
        .ok_or_else(|| type_error("setTimeout/setInterval requires a callback"))?;
    if callback.as_callable().is_none() {
        return Err(type_error(
            "setTimeout/setInterval callback must be a function",
        ));
    }
    let delay_ms = number_arg_or(args, 1, 0.0, context)?.clamp(0.0, 60_000.0);
    let delay = Duration::from_millis(if repeat && delay_ms < 1.0 {
        1
    } else {
        delay_ms as u64
    });
    let id = {
        let env = context
            .get_data::<ProgramEnv>()
            .ok_or_else(|| js_error("internal error: program runtime missing"))?;
        let mut timers = env.timers.borrow_mut();
        let id = timers.next_id + 1;
        timers.next_id = id;
        timers.entries.push(TimerEntry {
            id,
            due: Instant::now() + delay,
            interval: repeat.then_some(delay),
        });
        id
    };
    let extra = JsArray::from_iter(args.iter().skip(2).cloned(), context);
    let registry = context
        .global_object()
        .get(js_string!("__cua_timers"), context)?;
    let Some(registry) = registry.as_object() else {
        return Err(js_error("timer registry is missing"));
    };
    let entry = ObjectInitializer::new(context)
        .property(js_string!("fn"), callback, Attribute::all())
        .property(js_string!("args"), JsValue::from(extra), Attribute::all())
        .build();
    registry.set(js_string!(id.to_string()), entry, true, context)?;
    Ok(JsValue::from(id as i32))
}

fn js_set_timeout(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    schedule_timer(args, false, context)
}

fn js_set_interval(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    schedule_timer(args, true, context)
}

fn js_clear_timeout(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = number_arg_or(args, 0, -1.0, context)?;
    if id >= 0.0 {
        let id = id as u64;
        if let Some(env) = context.get_data::<ProgramEnv>() {
            env.timers.borrow_mut().remove(id);
        }
        if let Ok(registry) = context
            .global_object()
            .get(js_string!("__cua_timers"), context)
        {
            if let Some(registry) = registry.as_object() {
                let _ = registry.set(
                    js_string!(id.to_string()),
                    JsValue::undefined(),
                    true,
                    context,
                );
            }
        }
    }
    Ok(JsValue::undefined())
}

fn fire_due_timers(context: &mut Context, now: Instant) -> JsResult<()> {
    let due_ids: Vec<u64> = {
        let Some(env) = context.get_data::<ProgramEnv>() else {
            return Ok(());
        };
        let timers = env.timers.borrow();
        timers
            .entries
            .iter()
            .filter(|entry| entry.due <= now)
            .map(|entry| entry.id)
            .collect()
    };
    for id in due_ids {
        let interval = {
            let Some(env) = context.get_data::<ProgramEnv>() else {
                return Ok(());
            };
            let mut timers = env.timers.borrow_mut();
            if let Some(entry) = timers.entries.iter_mut().find(|entry| entry.id == id) {
                if let Some(interval) = entry.interval {
                    entry.due = Instant::now() + interval;
                    Some(interval)
                } else {
                    timers.remove(id);
                    None
                }
            } else {
                None
            }
        };
        let key = js_string!(id.to_string());
        let creation = context
            .global_object()
            .get(js_string!("__cua_timers"), context)?;
        let Some(registry) = creation.as_object() else {
            continue;
        };
        let entry = registry.get(js_string!(key.clone()), context)?;
        let Some(entry_obj) = entry.as_object() else {
            continue;
        };
        let callback = entry_obj.get(js_string!("fn"), context)?;
        let args_value = entry_obj.get(js_string!("args"), context)?;
        let mut call_args = Vec::new();
        if let Some(array) = args_value.as_object() {
            let len = array.get(js_string!("length"), context)?.to_u32(context)?;
            for index in 0..len {
                call_args.push(array.get(js_string!(index.to_string()), context)?);
            }
        }
        if interval.is_none() {
            let _ = registry.set(js_string!(key.clone()), JsValue::undefined(), true, context);
        }
        if let Some(callback) = callback.as_callable() {
            callback.call(&JsValue::undefined(), &call_args, context)?;
        }
    }
    Ok(())
}

fn js_process_cwd(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let session_cwd = context
        .get_data::<ProgramEnv>()
        .and_then(|env| env.cwd.read().clone());
    let cwd = match session_cwd {
        Some(path) => path,
        None => std::env::current_dir().unwrap_or_default(),
    };
    Ok(JsValue::from(js_string!(cwd.display().to_string())))
}

/// Resolve an `fs` path argument against the session working directory when
/// it is relative, the way Node resolves relative paths against `process.cwd()`.
fn resolve_fs_path(context: &mut Context, path: &str) -> PathBuf {
    let candidate = PathBuf::from(path);
    if candidate.is_absolute() {
        return candidate;
    }
    let session_cwd = context
        .get_data::<ProgramEnv>()
        .and_then(|env| env.cwd.read().clone());
    match session_cwd {
        Some(cwd) => cwd.join(candidate),
        None => candidate,
    }
}

fn native_fn(context: &Context, function: NativeFunction) -> JsValue {
    JsValue::from(function.to_js_function(context.realm()))
}

fn js_require(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let name = arg_string(args, 0, "require", "module", context)?;
    let normalised = name.strip_prefix("node:").unwrap_or(&name);
    match normalised {
        "fs" => {
            let read_file = native_fn(context, NativeFunction::from_fn_ptr(js_fs_read_file_sync));
            let write_file = native_fn(context, NativeFunction::from_fn_ptr(js_fs_write_file_sync));
            let exists = native_fn(context, NativeFunction::from_fn_ptr(js_fs_exists_sync));
            let readdir = native_fn(context, NativeFunction::from_fn_ptr(js_fs_readdir_sync));
            let mkdir = native_fn(context, NativeFunction::from_fn_ptr(js_fs_mkdir_sync));
            let mut builder = ObjectInitializer::new(context);
            builder
                .property(js_string!("readFileSync"), read_file, Attribute::all())
                .property(js_string!("writeFileSync"), write_file, Attribute::all())
                .property(js_string!("existsSync"), exists, Attribute::all())
                .property(js_string!("readdirSync"), readdir, Attribute::all())
                .property(js_string!("mkdirSync"), mkdir, Attribute::all());
            Ok(JsValue::from(builder.build()))
        }
        "path" => {
            let join = native_fn(context, NativeFunction::from_fn_ptr(js_path_join));
            let basename = native_fn(context, NativeFunction::from_fn_ptr(js_path_basename));
            let dirname = native_fn(context, NativeFunction::from_fn_ptr(js_path_dirname));
            let extname = native_fn(context, NativeFunction::from_fn_ptr(js_path_extname));
            let mut builder = ObjectInitializer::new(context);
            builder
                .property(js_string!("join"), join, Attribute::all())
                .property(js_string!("basename"), basename, Attribute::all())
                .property(js_string!("dirname"), dirname, Attribute::all())
                .property(js_string!("extname"), extname, Attribute::all())
                .property(
                    js_string!("sep"),
                    js_string!(std::path::MAIN_SEPARATOR.to_string()),
                    Attribute::all(),
                );
            Ok(JsValue::from(builder.build()))
        }
        "os" => {
            let homedir = native_fn(context, NativeFunction::from_fn_ptr(js_os_homedir));
            let tmpdir = native_fn(context, NativeFunction::from_fn_ptr(js_os_tmpdir));
            let platform = native_fn(context, NativeFunction::from_fn_ptr(js_os_platform));
            let arch = native_fn(context, NativeFunction::from_fn_ptr(js_os_arch));
            let cpus = native_fn(context, NativeFunction::from_fn_ptr(js_os_cpus));
            let mut builder = ObjectInitializer::new(context);
            builder
                .property(js_string!("homedir"), homedir, Attribute::all())
                .property(js_string!("tmpdir"), tmpdir, Attribute::all())
                .property(js_string!("platform"), platform, Attribute::all())
                .property(js_string!("arch"), arch, Attribute::all())
                .property(js_string!("cpus"), cpus, Attribute::all());
            Ok(JsValue::from(builder.build()))
        }
        other => Err(js_error(format!(
            "require: module '{other}' is not available (supported: fs, path, os)"
        ))),
    }
}

fn js_fs_read_file_sync(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "fs.readFileSync", "path", context)?;
    let resolved = resolve_fs_path(context, &path);
    std::fs::read_to_string(&resolved)
        .map(|s| JsValue::from(js_string!(s)))
        .map_err(|error| js_error(format!("fs.readFileSync({path}): {error}")))
}

fn js_fs_write_file_sync(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "fs.writeFileSync", "path", context)?;
    let data = arg_string(args, 1, "fs.writeFileSync", "data", context)?;
    let resolved = resolve_fs_path(context, &path);
    std::fs::write(&resolved, data)
        .map_err(|error| js_error(format!("fs.writeFileSync({path}): {error}")))?;
    Ok(JsValue::undefined())
}

fn js_fs_exists_sync(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "fs.existsSync", "path", context)?;
    let resolved = resolve_fs_path(context, &path);
    Ok(JsValue::from(resolved.exists()))
}

fn js_fs_readdir_sync(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "fs.readdirSync", "path", context)?;
    let resolved = resolve_fs_path(context, &path);
    let mut names: Vec<String> = std::fs::read_dir(&resolved)
        .map_err(|error| js_error(format!("fs.readdirSync({path}): {error}")))?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let array = JsArray::from_iter(
        names.into_iter().map(|s| JsValue::from(js_string!(s))),
        context,
    );
    Ok(JsValue::from(array))
}

fn js_fs_mkdir_sync(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "fs.mkdirSync", "path", context)?;
    let resolved = resolve_fs_path(context, &path);
    std::fs::create_dir_all(&resolved)
        .map_err(|error| js_error(format!("fs.mkdirSync({path}): {error}")))?;
    Ok(JsValue::undefined())
}

fn js_path_join(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut path = String::new();
    for (index, value) in args.iter().enumerate() {
        let part = value.to_string(context)?.to_std_string_escaped();
        if index == 0 {
            path = part;
        } else {
            path = Path::new(&path).join(part).display().to_string();
        }
    }
    Ok(JsValue::from(js_string!(path)))
}

fn js_path_basename(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "path.basename", "path", context)?;
    Ok(JsValue::from(js_string!(Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default())))
}

fn js_path_dirname(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "path.dirname", "path", context)?;
    Ok(JsValue::from(js_string!(Path::new(&path)
        .parent()
        .map(|parent| parent.display().to_string())
        .unwrap_or_default())))
}

fn js_path_extname(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let path = arg_string(args, 0, "path.extname", "path", context)?;
    let ext = Path::new(&path)
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    Ok(JsValue::from(js_string!(ext)))
}

fn js_os_homedir(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    let home = preferred_home_dir(
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
    );
    Ok(JsValue::from(js_string!(home)))
}

fn preferred_home_dir(home: Option<String>, userprofile: Option<String>) -> String {
    home.filter(|value| !value.is_empty())
        .or_else(|| userprofile.filter(|value| !value.is_empty()))
        .unwrap_or_default()
}

fn js_os_tmpdir(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(js_string!(std::env::temp_dir()
        .display()
        .to_string())))
}

fn js_os_platform(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(js_string!(runtime_platform())))
}

fn js_os_arch(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    Ok(JsValue::from(js_string!(runtime_arch())))
}

fn android_cpu_model() -> String {
    if let Ok(text) = std::fs::read_to_string("/proc/cpuinfo") {
        for line in text.lines() {
            let lower = line.to_ascii_lowercase();
            if lower.starts_with("model name") || lower.starts_with("hardware") {
                if let Some((_, value)) = line.split_once(':') {
                    let value = value.trim();
                    if !value.is_empty() {
                        return value.to_string();
                    }
                }
            }
        }
    }
    runtime_arch().to_string()
}

fn cpu_speed_mhz() -> i64 {
    std::fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .map(|khz| khz / 1000)
        .unwrap_or(0)
}

fn js_os_cpus(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let count = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1)
        .min(64);
    let model = android_cpu_model();
    let speed = cpu_speed_mhz();
    let mut cpus = Vec::with_capacity(count);
    for _ in 0..count {
        let times = ObjectInitializer::new(context)
            .property(js_string!("user"), 0, Attribute::all())
            .property(js_string!("nice"), 0, Attribute::all())
            .property(js_string!("sys"), 0, Attribute::all())
            .property(js_string!("idle"), 0, Attribute::all())
            .property(js_string!("irq"), 0, Attribute::all())
            .build();
        let cpu = ObjectInitializer::new(context)
            .property(
                js_string!("model"),
                js_string!(model.clone()),
                Attribute::all(),
            )
            .property(js_string!("speed"), speed, Attribute::all())
            .property(js_string!("times"), times, Attribute::all())
            .build();
        cpus.push(JsValue::from(cpu));
    }
    let array = JsArray::from_iter(cpus, context);
    Ok(JsValue::from(array))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn mock_call<F>(handler: F) -> (HelperCall, Arc<Mutex<Vec<Value>>>)
    where
        F: Fn(&Value) -> Result<Value> + Send + Sync + 'static,
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let call: HelperCall = Arc::new(move |request| {
            seen.lock().unwrap().push(request.clone());
            handler(request)
        });
        (call, requests)
    }

    fn run_mock<F>(code: &str, handler: F) -> (Result<ProgramResult>, Vec<Value>)
    where
        F: Fn(&Value) -> Result<Value> + Send + Sync + 'static,
    {
        let (call, requests) = mock_call(handler);
        let result = execute_with(code, call);
        let recorded = requests.lock().unwrap().clone();
        (result, recorded)
    }

    fn ok_text(request: &Value) -> Result<Value> {
        let text = request
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                request
                    .get("value")
                    .map(|value| value.to_string().trim_matches('"').to_string())
            })
            .unwrap_or_else(|| "ok".to_string());
        Ok(json!({"ok": true, "text": text}))
    }

    #[test]
    fn loops_and_top_level_await_call_helper() {
        let (result, requests) = run_mock(
            r#"
            let total = 0;
            for (let i = 1; i <= 3; i++) {
              const text = await cua.setValue("field-" + i, i);
              total += Number(text);
            }
            inspect("sum", await Promise.resolve(total));
            "#,
            ok_text,
        );
        let result = result.unwrap();
        assert!(result.text.contains("sum 6"), "{}", result.text);
        assert!(result.images.is_empty());
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0]["command"], "set_value");
        assert_eq!(requests[0]["id"], "field-1");
        assert_eq!(requests[0]["value"], 1);
        assert_eq!(requests[2]["id"], "field-3");
        assert_eq!(requests[2]["value"], 3);
    }

    #[test]
    fn state_persists_across_session_calls() {
        let (call, _) = mock_call(ok_text);
        let session = ProgramSession::new(call);
        let first = session
            .run(
                r#"
                const app = await cua.getApp("com.apple.calculator");
                let count = 1;
                function bump(n) { count += n; return count; }
                inspect("first", count);
                "#,
            )
            .unwrap();
        assert!(first.text.contains("first 1"), "{}", first.text);
        let second = session
            .run(
                r#"
                inspect("app", app.id, typeof app.invoke);
                inspect("count", bump(2), count);
                "#,
            )
            .unwrap();
        assert!(
            second.text.contains("app com.apple.calculator function"),
            "{}",
            second.text
        );
        assert!(second.text.contains("count 3 3"), "{}", second.text);
        let third = session
            .run("inspect(typeof app.getWindow, typeof bump);")
            .unwrap();
        assert!(third.text.contains("function function"), "{}", third.text);
    }

    #[test]
    fn idle_worker_is_recycled_with_a_fresh_context() {
        let (call, _) = mock_call(ok_text);
        let session = ProgramSession::new_with_idle_timeout(call, Duration::from_millis(30));
        let first = session.run("globalThis.kept = 7; inspect(kept);").unwrap();
        assert!(first.text.contains("7"), "{}", first.text);
        assert!(
            !first.text.contains(RECYCLE_NOTICE),
            "first call must not claim a recycle: {}",
            first.text
        );
        std::thread::sleep(Duration::from_millis(250));
        let second = session.run("inspect(typeof kept);").unwrap();
        assert!(second.text.contains("undefined"), "{}", second.text);
        assert!(
            second.text.contains(RECYCLE_NOTICE),
            "the call that rebuilds an idle-recycled worker must say state was reset: {}",
            second.text
        );
        let third = session
            .run("inspect(typeof kept); kept = 9; inspect(kept);")
            .unwrap();
        assert!(third.text.contains("undefined"), "{}", third.text);
        assert!(third.text.contains("9"), "{}", third.text);
        assert!(
            !third.text.contains(RECYCLE_NOTICE),
            "a hot worker must not repeat the recycle notice: {}",
            third.text
        );
    }

    #[test]
    fn homedir_prefers_home_then_userprofile() {
        assert_eq!(
            preferred_home_dir(
                Some("C:\\Users\\Ada".to_string()),
                Some("C:\\Users\\Other".to_string())
            ),
            "C:\\Users\\Ada"
        );
        assert_eq!(
            preferred_home_dir(None, Some("C:\\Users\\Ada".to_string())),
            "C:\\Users\\Ada"
        );
        assert_eq!(
            preferred_home_dir(Some(String::new()), Some("C:\\Users\\Ada".to_string())),
            "C:\\Users\\Ada"
        );
        assert_eq!(preferred_home_dir(None, None), "");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_process_path_os_globals_match_the_platform() {
        let (result, _) = run_mock(
            r#"
            const path = require("path");
            const os = require("os");
            inspect(process.platform, os.platform(), path.sep, path.join("dir", "file.txt"));
            inspect(path.basename("C:\\tmp\\notes.txt"), path.dirname("C:\\tmp\\notes.txt"), path.extname("C:\\tmp\\notes.txt"));
            inspect(os.homedir().length > 0, process.cwd().length > 0);
            "#,
            ok_text,
        );
        let result = result.unwrap();
        assert!(
            result.text.contains("win32 win32 \\ dir\\file.txt"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("notes.txt C:\\tmp .txt"),
            "{}",
            result.text
        );
        assert!(result.text.contains("true true"), "{}", result.text);
    }

    #[test]
    fn inspect_attaches_screenshot_objects_and_caps_images() {
        let (result, requests) = run_mock(
            r#"
            inspect("first", await cua.screenshot({ app: "Calculator" }));
            inspect(await cua.zoom({ x: 0, y: 0, w: 10, h: 10 }));
            inspect(await cua.screenshot());
            inspect(await cua.screenshot());
            inspect(await cua.screenshot());
            "#,
            |_request| {
                Ok(json!({
                    "ok": true,
                    "text": "Screenshot 10x10",
                    "image": "aGVsbG8=",
                    "imageWidth": 10,
                    "imageHeight": 10
                }))
            },
        );
        let result = result.unwrap();
        assert!(
            result.text.contains("first Screenshot 10x10"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("additional screenshots omitted"),
            "{}",
            result.text
        );
        assert_eq!(result.images.len(), MAX_PROGRAM_IMAGES);
        assert!(result
            .images
            .iter()
            .all(|image| image.starts_with("data:image/jpeg;base64,")));
        assert_eq!(requests[0]["command"], "screenshot");
        assert_eq!(requests[0]["app"], "Calculator");
        assert!(requests[0].get("persist").is_none(), "{:?}", requests[0]);
        assert_eq!(requests[1]["command"], "zoom");
        assert!(requests[1].get("persist").is_none(), "{:?}", requests[1]);
        assert_eq!(requests[1]["w"], 10);
    }

    #[test]
    fn facade_maps_arguments_and_batch_options_to_helper_requests() {
        let (result, requests) = run_mock(
            r#"
            inspect(await cua.click(10, 20, { app: "Calculator" }));
            inspect(await cua.click({ x: 500, y: 250, relative: true }));
            inspect(await cua.click([12, 34]));
            inspect(await cua.doubleClick(1, 2));
            inspect(await cua.rightClick(3, 4));
            inspect(await cua.drag(1, 2, 3, 4, { relative: true }));
            inspect(await cua.scroll(-2, { x: 5, y: 6, relative: true }));
            inspect(await cua.type("hi", { app: "TextEdit" }));
            inspect(await cua.key("return"));
            inspect(await cua.wait(50));
            inspect(await cua.invoke("7", { app: "Calc" }));
            inspect(await cua.select("10"));
            inspect(await cua.setValue("8", "Ada"));
            inspect(await cua.performAction("9", "AXShowMenu", { "key": "value" }));
            inspect(await cua.selectText("9", "Ada", { prefix: "N", selectionType: "cursor_after" }));
            inspect(await cua.listActions("9"));
            inspect(await cua.batch([
              { action: "click", x: 1, y: 2 },
              { action: "type", text: "x" }
            ]));
            inspect(await cua.batch([
              { action: "invoke", id: "1" },
              { action: "wait", ms: 5 }
            ], { observe: "ax" }));
            inspect(await cua.tree("Notes"));
            inspect(await cua.frontmost());
            "#,
            |request| match request["command"].as_str() {
                Some("frontmost") => Ok(json!({
                    "ok": true,
                    "frontmost": {"app": "Calculator", "bundleId": "com.apple.calculator"}
                })),
                Some("screenshot") => Ok(json!({
                    "ok": true,
                    "text": "Screenshot 10x10",
                    "image": "aGVsbG8=",
                    "imageWidth": 10,
                    "imageHeight": 10
                })),
                _ => ok_text(request),
            },
        );
        let result = result.unwrap();
        assert!(result.text.contains("Calculator"), "{}", result.text);
        assert_eq!(requests.len(), 21);
        assert_eq!(result.images.len(), 1);

        assert_eq!(requests[0]["command"], "click");
        assert_eq!(requests[0]["x"], 10);
        assert_eq!(requests[0]["app"], "Calculator");
        assert_eq!(requests[1]["relative"], true);
        assert_eq!(requests[2]["x"], 12);
        assert_eq!(requests[2]["y"], 34);
        assert_eq!(requests[3]["command"], "double_click");
        assert_eq!(requests[4]["command"], "right_click");
        assert_eq!(requests[5]["command"], "drag");
        assert_eq!(requests[5]["x2"], 3);
        assert_eq!(requests[5]["relative"], true);
        assert_eq!(requests[6]["command"], "scroll");
        assert_eq!(requests[6]["dy"], -2);
        assert_eq!(requests[6]["relative"], true);
        assert_eq!(requests[7]["refreshTree"], true);
        assert_eq!(requests[8]["refreshTree"], true);
        assert_eq!(requests[9]["ms"], 50);
        assert_eq!(requests[10]["command"], "invoke");
        assert_eq!(requests[10]["app"], "Calc");
        assert_eq!(requests[11]["command"], "select");
        assert_eq!(requests[12]["command"], "set_value");
        assert_eq!(requests[13]["argument"]["key"], "value");
        assert_eq!(requests[14]["command"], "select_text");
        assert_eq!(requests[14]["prefix"], "N");
        assert_eq!(requests[15]["command"], "list_actions");

        let pixel_batch = &requests[16];
        assert_eq!(pixel_batch["command"], "batch");
        assert_eq!(pixel_batch["refreshTree"], false);
        assert_eq!(pixel_batch["actions"][0]["command"], "click");
        assert_eq!(pixel_batch["actions"][1]["command"], "type");
        assert_eq!(requests[17]["command"], "screenshot");
        assert_eq!(requests[17]["followApp"], true);
        assert_eq!(requests[17]["persist"], false);
        assert_eq!(requests[19]["command"], "tree");
        assert_eq!(requests[19]["app"], "Notes");
        assert_eq!(requests[20]["command"], "frontmost");
        let ax_batch = &requests[18];
        assert_eq!(ax_batch["refreshTree"], true);
        assert_eq!(ax_batch["observe"], "ax");
    }

    #[test]
    fn pixel_batch_preserves_receipt_and_reports_screenshot_failure() {
        let shots = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let shots_for_handler = shots.clone();
        let (result, requests) = run_mock(
            r#"
            const first = await cua.batch([{ action: "click", x: 1, y: 2 }]);
            inspect("first", first.actionsRun, first.dispatched, first.route, first.imageWidth);
            const afterFirst = cua.lastReceipt();
            inspect("receipt", afterFirst.actionsRun, afterFirst.dispatched, afterFirst.imageWidth);
            const second = await cua.batch([{ action: "click", x: 3, y: 4 }]);
            inspect("second", second.actionsRun, second.dispatched, second.observationFailed);
            const afterSecond = cua.lastReceipt();
            inspect("last", afterSecond.actionsRun, afterSecond.dispatched, afterSecond.observationFailed);
            "#,
            move |request| match request["command"].as_str() {
                Some("batch") => Ok(json!({
                    "ok": true, "text": "ok", "actionsRun": 1,
                    "dispatched": true, "route": "background"
                })),
                Some("screenshot") => {
                    let n = shots_for_handler.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n == 0 {
                        Ok(json!({
                            "ok": true, "text": "Screenshot 4x4",
                            "image": "aGVsbG8=", "imageWidth": 4, "imageHeight": 4
                        }))
                    } else {
                        Err(anyhow!("[capture_failed] display lost"))
                    }
                }
                _ => ok_text(request),
            },
        );
        let result = result.unwrap();
        let text = result.text;
        assert!(text.contains("first 1 true background 4"), "{text}");
        assert!(text.contains("receipt 1 true 4"), "{text}");
        assert!(text.contains("second 1 true true"), "{text}");
        assert!(text.contains("last 1 true true"), "{text}");
        assert_eq!(requests[0]["command"], "batch");
        assert_eq!(requests[1]["command"], "screenshot");
        assert_eq!(requests[1]["persist"], false);
        assert_eq!(requests[1]["followApp"], true);
        assert_eq!(requests[2]["command"], "batch");
        assert_eq!(requests[3]["command"], "screenshot");
        assert_eq!(requests[3]["persist"], false);
    }

    #[test]
    fn helper_errors_can_be_caught_and_surface_when_uncaught() {
        let (caught, _) = run_mock(
            r#"
            try { await cua.invoke("bad"); }
            catch (error) { inspect("caught", error.message); }
            "#,
            |_| Err(anyhow!("[stale_element] tree changed")),
        );
        let caught = caught.unwrap();
        assert!(caught.text.contains("caught"), "{}", caught.text);
        assert!(
            caught.text.contains("[stale_element] tree changed"),
            "{}",
            caught.text
        );

        let (uncaught, _) = run_mock("await cua.invoke('bad');", |_| {
            Err(anyhow!("[stale_element] tree changed"))
        });
        let error = uncaught.unwrap_err().to_string();
        assert!(error.contains("[stale_element] tree changed"), "{error}");
    }

    #[test]
    fn syntax_error_empty_program_and_returned_values_are_reported() {
        let (syntax, _) = run_mock("const = ;", ok_text);
        assert!(syntax.unwrap_err().to_string().contains("JavaScript"));
        let (empty, _) = run_mock("", ok_text);
        assert_eq!(
            empty.unwrap().text,
            "Program completed with no inspected output."
        );
        let (returned, _) = run_mock("return { answer: 42, ok: true };", ok_text);
        let text = returned.unwrap().text;
        assert!(text.contains("\"answer\": 42"), "{text}");
        assert!(text.contains("\"ok\": true"), "{text}");
        let (ret_screenshot, _) = run_mock("return await cua.screenshot();", |_| {
            Ok(json!({
                "ok": true, "text": "Screenshot 4x5",
                "image": "aGVsbG8=", "imageWidth": 4, "imageHeight": 5
            }))
        });
        let ret_screenshot = ret_screenshot.unwrap();
        assert_eq!(ret_screenshot.images.len(), 1);
        assert!(ret_screenshot.text.contains("Screenshot 4x5"));
        assert!(!ret_screenshot.text.contains("aGVsbG8="));
    }

    #[test]
    fn infinite_loops_hit_the_runtime_limit() {
        let (result, _) = run_mock("while (true) {}", ok_text);
        assert!(result.is_err());
    }

    #[test]
    fn app_and_window_objects_map_methods_and_capabilities() {
        let (result, requests) = run_mock(
            r#"
            const caps = await cua.getCapabilities();
            inspect(caps.platform, caps.methods.length);
            const apps = await cua.listApps();
            inspect(apps.length, apps[0].displayName);
            const calc = await cua.getApp("com.apple.calculator");
            const wins = await calc.getWindows();
            inspect(wins.length);
            const win = await calc.getWindow("15604");
            inspect(win.windowId, win.title);
            const winByApp = await cua.getWindow("15604", "com.apple.calculator");
            inspect("win-by-app", winByApp.windowId, winByApp.title);
            const winByOptions = await cua.getWindow("15604", { app: "com.apple.calculator" });
            inspect("win-by-options", winByOptions.windowId);
            inspect(await calc.getAccessibilityTree({ details: true }));
            inspect(await win.getScreenshot());
            await win.invoke("3");
            await win.typeText("hi");
            await win.pressKey("s", ["cmd"]);
            await calc.activate();
            inspect((await cua.findApps("Calculator"))[0].id);
            inspect(await cua.getActionSchema("getApp"));
            await win.paste("bye");
            await win.sendKeyEvent("s", "up");
            await win.sendKeyEvent("s", { direction: "down" });
            await win.mouseMove([12, 34]);
            await win.toggleMouse("left", "down");
            await calc.paste("calc");
            "#,
            |request| match request["command"].as_str() {
                Some("capabilities") => Ok(json!({
                    "ok": true, "platform": "macos",
                    "permissions": {"accessibility": true, "screenRecording": true},
                    "methods": ["activate", "click", "getCapabilities"]
                })),
                Some("list_apps") => Ok(json!({"ok": true, "apps": [{
                    "id": "com.apple.calculator", "displayName": "Calculator", "pid": 42, "isRunning": true
                }]})),
                Some("find_apps") => Ok(json!({"ok": true, "apps": [{
                    "id": "com.apple.calculator", "displayName": "Calculator", "pid": 42, "isRunning": true
                }]})),
                Some("list_windows") => Ok(json!({"ok": true, "windows": [{
                    "windowId": "15604", "appName": "Calculator", "title": "Calculator",
                    "bounds": {"x": 0, "y": 0, "width": 200, "height": 300}, "isOnScreen": true
                }]})),
                Some("screenshot") => Ok(json!({
                    "ok": true, "text": "Screenshot 10x10", "image": "aGVsbG8=",
                    "imageWidth": 10, "imageHeight": 10
                })),
                Some("activate") => Ok(json!({"ok": true, "activated": true})),
                _ => ok_text(request),
            },
        );
        let result = result.unwrap();
        assert!(result.text.contains("macos 3"), "{}", result.text);
        assert!(result.text.contains("1 Calculator"), "{}", result.text);
        assert!(result.text.contains("15604"), "{}", result.text);
        assert!(
            result.text.contains("win-by-app 15604 Calculator"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("win-by-options 15604"),
            "{}",
            result.text
        );
        assert!(result.text.contains("Screenshot 10x10"), "{}", result.text);
        assert!(
            result.text.contains("com.apple.calculator"),
            "{}",
            result.text
        );
        assert_eq!(result.images.len(), 1);

        let tree = requests
            .iter()
            .find(|r| r["command"] == "tree")
            .expect("tree request");
        assert_eq!(tree["app"], "com.apple.calculator");
        let invoke = requests
            .iter()
            .find(|r| r["command"] == "invoke")
            .expect("invoke request");
        assert_eq!(invoke["id"], "3");
        assert_eq!(invoke["app"], "com.apple.calculator");
        assert_eq!(invoke["windowId"], "15604");
        let key = requests
            .iter()
            .find(|r| r["command"] == "key")
            .expect("key request");
        assert_eq!(key["key"], "cmd+s");
        assert_eq!(key["app"], "com.apple.calculator");
        assert!(requests.iter().any(|r| r["command"] == "activate"));

        let pastes: Vec<_> = requests
            .iter()
            .filter(|r| r["command"] == "paste")
            .collect();
        assert_eq!(pastes.len(), 2);
        assert_eq!(pastes[0]["text"], "bye");
        assert_eq!(pastes[0]["app"], "com.apple.calculator");
        assert_eq!(pastes[0]["windowId"], "15604");
        assert_eq!(pastes[1]["text"], "calc");
        assert!(pastes[1].get("windowId").is_none());

        let key_events: Vec<_> = requests
            .iter()
            .filter(|r| r["command"] == "send_key_event")
            .collect();
        assert_eq!(key_events.len(), 2);
        assert_eq!(key_events[0]["down"], false);
        assert_eq!(key_events[1]["down"], true);
        assert_eq!(key_events[1]["windowId"], "15604");

        let mouse_move = requests
            .iter()
            .find(|r| r["command"] == "mouse_move")
            .expect("mouse move request");
        assert_eq!(mouse_move["x"], 12);
        assert_eq!(mouse_move["y"], 34);
        assert_eq!(mouse_move["windowId"], "15604");
        let toggle = requests
            .iter()
            .find(|r| r["command"] == "toggle_mouse")
            .expect("toggle mouse request");
        assert_eq!(toggle["button"], "left");
        assert_eq!(toggle["down"], true);
        assert_eq!(toggle["windowId"], "15604");
    }

    #[test]
    fn press_key_options_and_last_receipt_expose_the_raw_helper_outcome() {
        let (result, requests) = run_mock(
            r#"
            inspect("initial", cua.lastReceipt() === null);
            const calc = await cua.getApp("Fake");
            const win = await calc.getWindow("7");
            inspect("win-text", await win.pressKey("a", ["ctrl"], { input: "system" }));
            const first = cua.lastReceipt();
            inspect("win", first.route, first.foregroundChanged, first.dispatched, first.heldInput.mouse[0]);
            inspect("app-text", await calc.pressKey("b", ["shift"], { input: "app", refreshTree: false }));
            const second = cua.lastReceipt();
            inspect("app", second.route, second.foregroundChanged, second.dispatched);
            const schema = cua.getActionSchema("lastReceipt");
            inspect("schema", typeof schema.returns);
            "#,
            |request| match request["command"].as_str() {
                Some("list_windows") => Ok(json!({"ok": true, "windows": [{
                    "windowId": "7", "appName": "Fake", "title": "Fake Window"
                }]})),
                Some("key") => Ok(json!({
                    "ok": true, "text": "Pressed", "dispatched": true,
                    "route": "system", "foregroundChanged": false,
                    "heldInput": {"mouse": ["left"], "keys": []}
                })),
                _ => ok_text(request),
            },
        );
        let result = result.unwrap();
        assert!(result.text.contains("initial true"), "{}", result.text);
        assert!(result.text.contains("win-text Pressed"), "{}", result.text);
        assert!(
            result.text.contains("win system false true left"),
            "{}",
            result.text
        );
        assert!(result.text.contains("app-text Pressed"), "{}", result.text);
        assert!(
            result.text.contains("app system false true"),
            "{}",
            result.text
        );
        assert!(result.text.contains("schema string"), "{}", result.text);

        let keys: Vec<_> = requests.iter().filter(|r| r["command"] == "key").collect();
        assert_eq!(keys.len(), 2, "{requests:?}");
        assert_eq!(keys[0]["key"], "ctrl+a");
        assert_eq!(keys[0]["input"], "system");
        assert_eq!(keys[0]["app"], "Fake");
        assert_eq!(keys[0]["windowId"], "7");
        assert_eq!(keys[1]["key"], "shift+b");
        assert_eq!(keys[1]["input"], "app");
        assert_eq!(keys[1]["refreshTree"], false);
        assert!(keys[1].get("windowId").is_none(), "{:?}", keys[1]);
    }

    #[test]
    fn timers_console_process_and_require_work() {
        let (result, _) = run_mock(
            r#"
            console.log("hello", 42);
            await new Promise((resolve) => setTimeout(resolve, 15));
            inspect("timer done");
            inspect(process.platform, process.arch, typeof process.cwd());
            const fs = require("fs");
            const path = require("path");
            const os = require("os");
            inspect(typeof fs.readFileSync, typeof path.join, typeof os.homedir);
            inspect(Object.keys(fs).includes("readFileSync"), Object.keys(fs).includes("existsSync"), Object.keys(path).includes("join"), Object.keys(os).includes("cpus"));
            inspect(typeof os.arch, os.arch().length > 0, Array.isArray(os.cpus()), os.cpus().length > 0, os.cpus()[0].times ? "times" : "no-times");
            inspect(path.basename("/tmp/a.txt"), path.extname("/tmp/a.txt"));
            "#,
            ok_text,
        );
        let result = result.unwrap();
        assert!(result.text.contains("hello 42"), "{}", result.text);
        assert!(result.text.contains("timer done"), "{}", result.text);
        assert!(
            result.text.contains("function function function"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("true true true true"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("function true true true times"),
            "{}",
            result.text
        );
        assert!(result.text.contains("a.txt .txt"), "{}", result.text);
    }

    #[test]
    fn typescript_annotations_are_tolerated() {
        let (result, _) = run_mock(
            r#"
            const label = (t: string): string => t.toUpperCase();
            const value: number = 41;
            inspect(label("ok"), value as number + 1);
            "#,
            ok_text,
        );
        let result = result.unwrap();
        assert!(result.text.contains("OK 42"), "{}", result.text);
    }

    #[test]
    fn top_level_strings_regexes_and_templates_keep_their_escapes() {
        let (result, _) = run_mock(
            r#"
            const windowsPath = "C:\\temp\\notes.txt";
            const pattern = /^a\d+$/;
            const label = `path: ${windowsPath}`;
            const quoted = "say \"hi\"";
            inspect(windowsPath, pattern.test("a12"), label, quoted);
            inspect(new RegExp("\\\\d").test("5"));
            "#,
            ok_text,
        );
        let result = result.unwrap();
        assert!(
            result
                .text
                .contains("C:\\temp\\notes.txt true path: C:\\temp\\notes.txt say \"hi\""),
            "{}",
            result.text
        );
        assert!(result.text.contains("true"), "{}", result.text);
    }

    #[test]
    fn top_level_declarations_keep_asi_and_nested_scopes_intact() {
        let (result, _) = run_mock(
            r#"
            const a = 1
            const b = 2
            const sum = a
              + b
            let items = [1, 2].map((n) => {
              const doubled = n * 2;
              return doubled;
            });
            inspect(a, b, sum, items.join(","));
            "#,
            ok_text,
        );
        let result = result.unwrap();
        assert!(result.text.contains("1 2 3 2,4"), "{}", result.text);
    }

    #[test]
    fn top_level_return_still_saves_declared_binding() {
        let (call, _) = mock_call(ok_text);
        let session = ProgramSession::new(call);
        let first = session
            .run("const answer = 40; return answer + 2;")
            .unwrap();
        assert!(first.text.contains("42"), "{}", first.text);
        let second = session.run("inspect(answer);").unwrap();
        assert!(second.text.contains("40"), "{}", second.text);
    }

    #[test]
    fn session_cwd_drives_process_cwd_and_relative_fs_paths() {
        let dir = std::env::temp_dir().join(format!("future-cua-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (call, _) = mock_call(ok_text);
        let session = ProgramSession::with_cwd(call, dir.clone());
        assert_eq!(session.cwd().as_deref(), Some(dir.as_path()));
        let first = session
            .run(r#"const fs = require("fs"); fs.writeFileSync("note.txt", "hello"); inspect(process.cwd());"#)
            .unwrap();
        assert!(
            first.text.contains(&dir.display().to_string()),
            "{}",
            first.text
        );
        let second = session
            .run(r#"const fs = require("fs"); inspect(fs.existsSync("note.txt"), fs.readFileSync("note.txt"));"#)
            .unwrap();
        assert!(second.text.contains("true hello"), "{}", second.text);

        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        session.set_cwd(&moved);
        let third = session
            .run(r#"const fs = require("fs"); inspect(process.cwd(), fs.existsSync("note.txt"));"#)
            .unwrap();
        assert!(
            third.text.contains(&moved.display().to_string()),
            "{}",
            third.text
        );
        assert!(third.text.ends_with("false"), "{}", third.text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wait_until_returns_early_and_polls_only_observations() {
        let calls = Arc::new(Mutex::new(0usize));
        let calls_ref = calls.clone();
        let (result, requests) = run_mock(
            r#"
            const res = await cua.waitUntil({ treeContains: "Ready" }, { timeoutMs: 2000, intervalMs: 10 });
            inspect("wait", res.ok, res.matched, res.attempts, typeof res.waitedMs, res.observation.tree.includes("Ready"), res.verification.status);
            "#,
            move |request| {
                assert_eq!(request["command"], "tree");
                let mut count = calls_ref.lock().unwrap();
                *count += 1;
                if *count == 1 {
                    Ok(
                        json!({"ok": true, "text": "window\n [0] button \"Loading\"", "windowTitle": "Demo", "treeRevision": 1}),
                    )
                } else {
                    Ok(
                        json!({"ok": true, "text": "window\n [0] button \"Ready\"", "windowTitle": "Demo", "treeRevision": 2}),
                    )
                }
            },
        );
        let result = result.unwrap();
        assert!(
            result
                .text
                .contains("wait true true 2 number true verified"),
            "{}",
            result.text
        );
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(requests.iter().all(|request| request["command"] == "tree"));
    }

    #[test]
    fn wait_until_timeout_is_bounded_forwards_options_and_never_throws() {
        let (result, requests) = run_mock(
            r#"
            const res = await cua.waitUntil(
              { treeContains: "Missing", treeNotContains: "Loading", windowTitle: "Expected" },
              { app: "Demo", windowId: 42, maxElements: 50, maxDepth: 3, timeoutMs: 60, intervalMs: 10 }
            );
            inspect("timeout", res.ok, res.matched, res.attempts >= 1, res.waitedMs >= 40, res.observation.windowTitle, res.verification.status);
            "#,
            |_request| {
                Ok(
                    json!({"ok": true, "text": "window\n [0] button \"Loading\"", "windowTitle": "Other", "treeRevision": 7}),
                )
            },
        );
        let result = result.unwrap();
        assert!(
            result
                .text
                .contains("timeout false false true true Other mismatch"),
            "{}",
            result.text
        );
        assert!(requests.len() >= 2, "{requests:?}");
        for request in &requests {
            assert_eq!(request["command"], "tree", "{request:?}");
            assert_eq!(request["app"], "Demo", "{request:?}");
            assert_eq!(request["windowId"], "42", "{request:?}");
            assert_eq!(request["maxElements"], 50, "{request:?}");
            assert_eq!(request["maxDepth"], 3, "{request:?}");
            assert!(request.get("expectedTreeRevision").is_none(), "{request:?}");
        }
        // Polling only observed the tree; no action commands were issued.
        assert!(requests.iter().all(|request| request["command"] == "tree"));
    }

    #[test]
    fn wait_until_supports_value_equals_frontmost_and_expect_throws() {
        let (result, requests) = run_mock(
            r#"
            const ok = await cua.waitUntil({ valueEquals: { id: "1", value: "Ada" } }, { timeoutMs: 500, intervalMs: 5 });
            inspect("value", ok.matched, ok.attempts, ok.verification.status);
            const front = await cua.waitUntil({ frontmost: "Calculator" }, { intervalMs: 5, timeoutMs: 500 });
            inspect("front", front.matched, front.observation.frontmost.app);
            const expected = await cua.expect({ treeContains: "button" }, { timeoutMs: 500, intervalMs: 5 });
            inspect("expect", expected.ok, expected.matched, expected.verification.status);
            try {
              await cua.expect({ valueEquals: { id: "1", value: "Bob" } }, { timeoutMs: 30, intervalMs: 5 });
              inspect("stale false");
            } catch (error) {
              inspect("threw", String(error).includes("cua.expect condition not matched"), String(error).includes("valueEquals"));
            }
            "#,
            |request| match request["command"].as_str() {
                Some("tree") => Ok(json!({
                    "ok": true,
                    "text": "window\n  [1] textfield \"Name\" = \"Ada\"\n  [2] button \"OK\"",
                    "windowTitle": "Demo",
                    "treeRevision": 3
                })),
                Some("frontmost") => Ok(json!({
                    "ok": true,
                    "frontmost": {"app": "Calculator", "bundleId": "com.apple.calculator", "pid": 9}
                })),
                other => panic!("unexpected command {other:?}"),
            },
        );
        let result = result.unwrap();
        assert!(
            result.text.contains("value true 1 verified"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("front true Calculator"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("expect true true verified"),
            "{}",
            result.text
        );
        assert!(result.text.contains("threw true true"), "{}", result.text);
        assert!(requests
            .iter()
            .any(|request| request["command"] == "frontmost"));
        assert!(requests
            .iter()
            .all(|request| matches!(request["command"].as_str(), Some("tree" | "frontmost"))));
    }

    #[test]
    fn facade_automatically_attaches_latest_frame_and_tree_versions() {
        let (result, requests) = run_mock(
            r#"
            const tree = await cua.tree({ app: "Demo" });
            inspect("tree", tree.includes("treeRevision"));
            await cua.invoke("0", { app: "Demo" });
            await cua.invoke("1", { app: "Demo", expectedTreeRevision: 6 });
            const shot = await cua.screenshot({ app: "Demo" });
            inspect("frame", shot.frameId);
            await cua.click({ x: 5, y: 6, app: "Demo" });
            try {
              await cua.invoke("2", { app: "Demo", expectedTreeRevision: 1 });
            } catch (error) {
              inspect("stale", String(error).includes("stale_target"));
            }
            "#,
            |request| match request["command"].as_str() {
                Some("tree") => Ok(json!({
                    "ok": true, "text": "tree text\ntreeRevision: 5", "windowTitle": "Demo", "treeRevision": 5
                })),
                Some("invoke") => {
                    if request.get("expectedTreeRevision").and_then(Value::as_u64) == Some(1) {
                        Err(anyhow!(
                            "[stale_target] expectedTreeRevision 1 does not match 6"
                        ))
                    } else {
                        Ok(json!({"ok": true, "text": "Invoked.", "treeRevision": 6}))
                    }
                }
                Some("screenshot") => Ok(json!({
                    "ok": true, "text": "Screenshot", "image": "aGVsbG8=",
                    "imageWidth": 10, "imageHeight": 10, "frameId": 9
                })),
                Some("click") => Ok(json!({"ok": true, "text": "ok", "dispatched": true})),
                other => panic!("unexpected command {other:?}"),
            },
        );
        let result = result.unwrap();
        assert!(result.text.contains("tree true"), "{}", result.text);
        assert!(result.text.contains("frame 9"), "{}", result.text);
        assert!(result.text.contains("stale true"), "{}", result.text);
        let invoke_requests: Vec<&Value> = requests
            .iter()
            .filter(|request| request["command"] == "invoke")
            .collect();
        assert_eq!(invoke_requests.len(), 3, "{requests:?}");
        assert_eq!(invoke_requests[0]["expectedTreeRevision"], 5);
        assert_eq!(invoke_requests[1]["expectedTreeRevision"], 6);
        assert_eq!(invoke_requests[2]["expectedTreeRevision"], 1);
        let click = requests
            .iter()
            .find(|request| request["command"] == "click")
            .expect("click request");
        assert_eq!(click["expectedFrameId"], 9, "{click:?}");
        let tree_request = requests
            .iter()
            .find(|request| request["command"] == "tree")
            .expect("tree request");
        assert!(tree_request.get("expectedTreeRevision").is_none());
        let screenshot_request = requests
            .iter()
            .find(|request| request["command"] == "screenshot")
            .expect("screenshot request");
        assert!(screenshot_request.get("expectedFrameId").is_none());
    }

    #[test]
    fn facade_attaches_batch_version_guards_conservatively() {
        let (result, requests) = run_mock(
            r#"
            const tree = await cua.tree({ app: "Demo" });
            const shot = await cua.screenshot({ app: "Demo" });
            await cua.batch([
              { action: "click", x: 1, y: 2, app: "Demo" },
              { action: "invoke", id: "0", app: "Demo" },
              { action: "wait", ms: 1 }
            ]);
            await cua.batch([
              { action: "invoke", id: "0", expectedTreeRevision: 6 },
              { action: "invoke", id: "1" }
            ], { observe: "ax" });
            await cua.batch([
              { action: "invoke", id: "0", expectedTreeRevision: 6 },
              { action: "invoke", id: "1", expectedTreeRevision: 6 }
            ], { observe: "ax" });
            inspect("batches");
            "#,
            |request| match request["command"].as_str() {
                Some("tree") => Ok(json!({
                    "ok": true, "text": "tree text\ntreeRevision: 5", "treeRevision": 5
                })),
                Some("screenshot") => Ok(json!({
                    "ok": true, "text": "Screenshot", "image": "aGVsbG8=",
                    "imageWidth": 10, "imageHeight": 10, "frameId": 9
                })),
                Some("batch") => Ok(json!({"ok": true, "text": "Batch done."})),
                other => panic!("unexpected command {other:?}"),
            },
        );
        assert!(result.unwrap().text.contains("batches"));
        let batches: Vec<&Value> = requests
            .iter()
            .filter(|request| request["command"] == "batch")
            .collect();
        assert_eq!(batches.len(), 3, "{requests:?}");
        assert_eq!(batches[0]["expectedFrameId"], 9, "{:?}", batches[0]);
        assert_eq!(batches[0]["expectedTreeRevision"], 5, "{:?}", batches[0]);
        // Conflicting explicit per-item tree guards cannot be represented as
        // one top-level guard; the batch is left unguarded for that version.
        assert!(
            batches[1].get("expectedFrameId").is_none(),
            "{:?}",
            batches[1]
        );
        assert!(
            batches[1].get("expectedTreeRevision").is_none(),
            "{:?}",
            batches[1]
        );
        // Agreeing explicit item guards become the shared top-level guard.
        assert_eq!(batches[2]["expectedTreeRevision"], 6, "{:?}", batches[2]);
    }

    #[test]
    fn program_output_enforces_image_byte_budget_with_explicit_marker() {
        let mut output = ProgramOutput::default();
        output.push_image_with_limits("aaaa".to_string(), 2, 10);
        output.push_image_with_limits("bbbb".to_string(), 2, 10);
        output.push_image_with_limits("cccc".to_string(), 2, 10);
        assert_eq!(output.images, vec!["bbbb".to_string(), "cccc".to_string()]);
        assert_eq!(output.image_bytes, 8);
        assert_eq!(output.images_omitted, 1);
        let text = output.finish_text();
        assert!(text.contains("additional screenshots omitted"), "{text}");
        assert!(text.contains("oldest were evicted first"), "{text}");

        // A single image bigger than the cap is omitted, never truncated.
        let mut huge = ProgramOutput::default();
        huge.push_image_with_limits("x".repeat(11), 2, 10);
        assert!(huge.images.is_empty());
        assert_eq!(huge.images_omitted, 1);
        const { assert!(MAX_PROGRAM_IMAGE_BYTES > 0) };
    }

    #[test]
    fn inspect_evicts_oldest_screenshot_when_base64_budget_is_exceeded() {
        let large = MAX_PROGRAM_IMAGE_BYTES / 2 + 32;
        let (result, _) = run_mock(
            r#"
            inspect("first", await cua.screenshot());
            inspect("second", await cua.screenshot());
            "#,
            move |_request| {
                Ok(json!({
                    "ok": true,
                    "text": "Screenshot",
                    "image": "A".repeat(large),
                    "imageWidth": 10,
                    "imageHeight": 10,
                    "frameId": 1
                }))
            },
        );
        let result = result.unwrap();
        assert_eq!(result.images.len(), 1, "budget must evict the oldest image");
        assert!(result.text.contains("first Screenshot"), "{}", result.text);
        assert!(result.text.contains("second Screenshot"), "{}", result.text);
        assert!(
            result.text.contains("additional screenshots omitted"),
            "{}",
            result.text
        );
    }

    #[test]
    fn verify_returns_structured_verification_for_match_mismatch_and_unknown() {
        let (result, requests) = run_mock(
            r#"
            const matched = await cua.verify({
              treeContains: "Name",
              valueEquals: { id: "4", value: "Ada" },
              windowTitle: "Form",
              frontmost: "Notes"
            });
            inspect("match", JSON.stringify(matched));
            const mismatch = await cua.verify({ valueEquals: { id: "4", value: "Grace" } });
            inspect("mismatch", JSON.stringify(mismatch));
            const unknown = await cua.verify({ treeContains: "X" }, { app: "Missing" });
            inspect("unknown", JSON.stringify(unknown));
            "#,
            |request| match request["command"].as_str().unwrap_or("") {
                "tree" => {
                    if request["app"] == "Missing" {
                        Err(anyhow!("helper transport down"))
                    } else {
                        Ok(json!({
                            "ok": true,
                            "text": "[4] textfield \"Name\" = \"Ada\"",
                            "windowTitle": "Form",
                            "treeRevision": 7
                        }))
                    }
                }
                "frontmost" => Ok(json!({
                    "ok": true,
                    "frontmost": {"app": "Notes", "bundleId": "com.apple.Notes"}
                })),
                other => panic!("unexpected command {other}"),
            },
        );
        let result = result.unwrap();
        let line = |prefix: &str| -> Value {
            let raw = result
                .text
                .lines()
                .find_map(|line| line.strip_prefix(prefix))
                .unwrap_or_else(|| panic!("missing line {prefix} in {}", result.text));
            serde_json::from_str(raw).unwrap()
        };
        let matched = line("match ");
        assert_eq!(matched["ok"], true);
        assert_eq!(matched["verified"], true);
        assert_eq!(matched["status"], "verified");
        assert_eq!(matched["attempts"], 1);
        assert_eq!(matched["verification"]["kind"], "observation");
        assert_eq!(matched["verification"]["status"], "verified");
        assert_eq!(matched["observation"]["windowTitle"], "Form");
        assert_eq!(matched["observation"]["frontmost"]["app"], "Notes");

        let mismatch = line("mismatch ");
        assert_eq!(mismatch["ok"], false);
        assert_eq!(mismatch["verified"], false);
        assert_eq!(mismatch["status"], "mismatch");
        assert_eq!(mismatch["verification"]["status"], "mismatch");

        let unknown = line("unknown ");
        assert_eq!(unknown["ok"], false);
        assert_eq!(unknown["status"], "unknown");
        assert_eq!(unknown["verification"]["status"], "unknown");
        let last_error = unknown["observation"]["lastError"].as_str().unwrap();
        assert!(last_error.contains("helper transport down"), "{last_error}");
        assert_eq!(requests.len(), 4);
    }

    #[test]
    fn fill_form_reads_tree_once_writes_by_automation_id_and_verifies_readback() {
        let values: Arc<Mutex<HashMap<String, String>>> = Arc::new(Mutex::new(HashMap::new()));
        let handler_values = values.clone();
        let (result, requests) = run_mock(
            r#"
            const result = await cua.fillForm([
              { automationId: "first", value: "Ada" },
              { label: "Last", value: "Lovelace" },
              { label: "Email", value: "ada@example.com" }
            ]);
            inspect("fill", JSON.stringify(result));
            "#,
            move |request| {
                let tree_text = |values: &HashMap<String, String>| {
                    let value = |key: &str| values.get(key).cloned().unwrap_or_default();
                    format!(
                        "[10] textfield \"First\" automationId=\"first\" = \"{}\"\n[11] textfield \"Last\" automationId=\"last\" = \"{}\"\n[12] textfield \"Email\" automationId=\"email\" = \"{}\"",
                        value("first"),
                        value("last"),
                        value("email")
                    )
                };
                match request["command"].as_str().unwrap_or("") {
                    "tree" => {
                        let values = handler_values.lock().unwrap();
                        Ok(json!({
                            "ok": true,
                            "text": tree_text(&values),
                            "windowTitle": "Profile",
                            "treeRevision": 1,
                            "app": {"app": "Mock", "bundleId": "mock.app", "pid": 7}
                        }))
                    }
                    "set_value" => {
                        let id = request["id"].as_str().unwrap().to_string();
                        let value = request["value"].as_str().unwrap().to_string();
                        let mut values = handler_values.lock().unwrap();
                        values.insert(id, value);
                        Ok(json!({
                            "ok": true,
                            "text": tree_text(&values),
                            "windowTitle": "Profile",
                            "treeRevision": 2,
                            "app": {"app": "Mock", "bundleId": "mock.app", "pid": 7}
                        }))
                    }
                    other => panic!("unexpected command {other}"),
                }
            },
        );
        let result = result.unwrap();
        let raw = result
            .text
            .lines()
            .find_map(|line| line.strip_prefix("fill "))
            .expect("fill output");
        let fill: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(fill["ok"], true);
        assert_eq!(fill["filled"], 3);
        assert_eq!(fill["total"], 3);
        assert!(fill["stoppedReason"].is_null());
        assert_eq!(fill["skipped"], 0);
        assert_eq!(fill["changedFields"], json!(["first", "Last", "Email"]));
        assert_eq!(fill["verification"]["status"], "verified");
        assert_eq!(fill["verification"]["verifiedFields"], 3);
        assert_eq!(fill["results"][0]["locator"]["automationId"], "first");
        assert_eq!(fill["results"][0]["actual"], "Ada");
        assert_eq!(fill["results"][1]["locator"]["automationId"], "last");

        // One initial tree read, then one set_value with refreshTree per field.
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[0]["command"], "tree");
        let set_ids: Vec<&str> = requests[1..]
            .iter()
            .map(|request| request["id"].as_str().unwrap())
            .collect();
        assert_eq!(set_ids, vec!["first", "last", "email"]);
        assert!(requests[1..]
            .iter()
            .all(|request| request["refreshTree"] == true));
    }

    #[test]
    fn fill_form_stops_on_new_page_and_reports_readback_mismatch() {
        let (page_result, _) = run_mock(
            r#"
            const result = await cua.fillForm([
              { label: "First", value: "Ada" },
              { label: "Last", value: "Go" },
              { label: "Email", value: "later@example.com" }
            ]);
            inspect("page", JSON.stringify(result));
            "#,
            |request| match request["command"].as_str().unwrap_or("") {
                "tree" => Ok(json!({
                    "ok": true,
                    "text": "[10] textfield \"First\" = \"\"\n[11] textfield \"Last\" = \"\"\n[12] textfield \"Email\" = \"\"",
                    "windowTitle": "Profile",
                    "app": {"app": "Mock", "bundleId": "mock.app", "pid": 7}
                })),
                "set_value" => {
                    if request["id"] == "11" {
                        Ok(json!({
                            "ok": true,
                            "text": "[20] button \"Done\"",
                            "windowTitle": "Success",
                            "app": {"app": "Mock", "bundleId": "mock.app", "pid": 7}
                        }))
                    } else {
                        Ok(json!({
                            "ok": true,
                            "text": "[10] textfield \"First\" = \"Ada\"\n[11] textfield \"Last\" = \"\"\n[12] textfield \"Email\" = \"\"",
                            "windowTitle": "Profile",
                            "app": {"app": "Mock", "bundleId": "mock.app", "pid": 7}
                        }))
                    }
                }
                other => panic!("unexpected command {other}"),
            },
        );
        let page_result = page_result.unwrap();
        let raw = page_result
            .text
            .lines()
            .find_map(|line| line.strip_prefix("page "))
            .expect("page output");
        let page: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(page["ok"], false);
        assert_eq!(page["filled"], 2);
        assert_eq!(page["total"], 3);
        assert_eq!(page["skipped"], 1);
        assert_eq!(page["stoppedReason"], "new_page");
        assert_eq!(page["results"].as_array().unwrap().len(), 2);
        assert_eq!(page["results"][1]["navigated"], true);
        assert_eq!(page["results"][1]["verified"], false);
        assert_eq!(page["verification"]["status"], "partial");

        let (mismatch_result, _) = run_mock(
            r#"
            const result = await cua.fillForm({ Name: "Ada" });
            inspect("mismatch", JSON.stringify(result));
            "#,
            |request| match request["command"].as_str().unwrap_or("") {
                "tree" | "set_value" => Ok(json!({
                    "ok": true,
                    "text": "[10] textfield \"Name\" = \"old\"",
                    "windowTitle": "Profile",
                    "app": {"app": "Mock", "bundleId": "mock.app", "pid": 7}
                })),
                other => panic!("unexpected command {other}"),
            },
        );
        let mismatch_result = mismatch_result.unwrap();
        let raw = mismatch_result
            .text
            .lines()
            .find_map(|line| line.strip_prefix("mismatch "))
            .expect("mismatch output");
        let mismatch: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(mismatch["ok"], false);
        assert_eq!(mismatch["filled"], 0);
        assert_eq!(mismatch["stoppedReason"], "readback_mismatch");
        assert_eq!(mismatch["results"][0]["error"], "readback_mismatch");
        assert_eq!(mismatch["results"][0]["expected"], "Ada");
        assert_eq!(mismatch["results"][0]["actual"], "old");
        assert_eq!(mismatch["verification"]["status"], "failed");
    }

    #[test]
    fn image_facade_include_image_last_receipt_and_session_stats() {
        let (call, requests) = mock_call(|request| {
            match request["command"].as_str().unwrap_or("") {
                "screenshot" => {
                    if request.get("includeImage").and_then(Value::as_bool) == Some(false) {
                        Ok(json!({
                            "ok": true,
                            "text": "Screenshot attached (image omitted).",
                            "imageId": "img-1",
                            "imageOmitted": true,
                            "observation": {"kind": "screenshot", "imageId": "img-1", "included": false}
                        }))
                    } else {
                        Ok(json!({
                            "ok": true,
                            "text": "Screenshot attached: 4x2 pixels.",
                            "image": "aGVsbG8=",
                            "imageId": "img-2",
                            "imageWidth": 4,
                            "imageHeight": 2,
                            "observation": {"kind": "screenshot", "imageId": "img-2", "included": true}
                        }))
                    }
                }
                "image" => {
                    if request["imageId"] == "img-1" {
                        Ok(json!({
                            "ok": true,
                            "text": "Image img-1 attached.",
                            "image": "aGVsbG8=",
                            "imageId": "img-1"
                        }))
                    } else {
                        Ok(json!({
                            "ok": false,
                            "code": "image_not_found",
                            "error": "image handle expired or evicted"
                        }))
                    }
                }
                other => panic!("unexpected command {other}"),
            }
        });
        let session = ProgramSession::new(call);
        let session_id = session.session_id().to_string();
        assert!(session_id.starts_with("cua-js-"), "{session_id}");
        let result = session
            .run(
                r#"
                const shot = await cua.screenshot({ includeImage: false });
                const receipt = cua.lastReceipt();
                inspect("meta", shot.imageId, shot.imageOmitted, "image" in shot, receipt.imageId, receipt === shot);
                const fetched = await cua.image("img-1");
                inspect("fetched", fetched.imageId, fetched.image);
                const full = await cua.screenshot();
                inspect("sameReceipt", cua.lastReceipt() === full, "image" in full);
                inspect(full);
                try {
                  await cua.image("img-old");
                } catch (error) {
                  inspect("expired", error.message);
                }
                "#,
            )
            .unwrap();
        assert!(
            result.text.contains("meta img-1 true false img-1 true"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("fetched img-1 aGVsbG8="),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("sameReceipt true true"),
            "{}",
            result.text
        );
        assert!(result.text.contains("expired"), "{}", result.text);
        assert!(result.text.contains("image_not_found"), "{}", result.text);
        assert!(
            result.text.contains("expired or evicted"),
            "{}",
            result.text
        );
        assert_eq!(result.images.len(), 1);
        assert_eq!(result.images[0], "data:image/jpeg;base64,aGVsbG8=");
        let requests = requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 4);
        assert!(requests
            .iter()
            .all(|request| request["sessionId"] == session_id));
        assert!(requests.iter().all(|request| {
            let deadline = request["deadlineMs"].as_u64().unwrap_or(0);
            deadline > 0 && deadline <= PROGRAM_CALL_BUDGET_MS
        }));
        assert_eq!(requests[0]["command"], "screenshot");
        assert_eq!(requests[0]["includeImage"], false);
        assert_eq!(requests[1]["command"], "image");
        assert_eq!(requests[1]["imageId"], "img-1");
        assert_eq!(requests[2]["command"], "screenshot");
        assert!(requests[2].get("includeImage").is_none());
        assert_eq!(requests[3]["imageId"], "img-old");

        let stats = session.image_stats();
        assert_eq!(stats.calls, 1);
        assert_eq!(stats.images, 1);
        assert!(stats.bytes > 0);
        assert_eq!(stats.omitted, 0);
        assert_eq!(stats.last_budget_images, MAX_PROGRAM_IMAGES);
        assert_eq!(stats.last_budget_bytes, MAX_PROGRAM_IMAGE_BYTES);
    }

    #[test]
    fn action_schema_exposes_verify_fill_form_image_and_facade_actions() {
        let schema = action_schema();
        for key in [
            "verify",
            "fillForm",
            "image",
            "waitUntil",
            "expect",
            "doubleClick",
            "drag",
            "invoke",
            "setValue",
            "performAction",
            "selectText",
            "listActions",
        ] {
            assert!(schema.get(key).is_some(), "action schema missing {key}");
        }
    }
}
