//! Tools — 1:1 compatible with Go internal/tools/

mod cmd_exe_rewrite;
pub mod computer;
pub(crate) mod shell;
pub mod view_image;
#[cfg(test)]
use shell::execution::*;

use anyhow::{anyhow, Result};
use parking_lot::Mutex;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::sandbox::{EscalationDecision, EscalationRequest, EscalationRequester, ResolvedSandbox};

/// Callback invoked when a shell command is about to run inside the OS
/// sandbox (the RPC layer wires this to a `tool_sandboxed` SSE event).
pub type SandboxedNotifier = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct ToolExecutionScope {
    workspace: PathBuf,
    approved_outside_paths: Arc<Mutex<Vec<PathBuf>>>,
    #[cfg(not(windows))]
    approved_file_permissions: Arc<Mutex<Vec<crate::sandbox::file_request::ApprovedPermissions>>>,
    #[cfg(any(windows, test))]
    approved_windows_capabilities:
        Arc<Mutex<Vec<crate::sandbox::windows_request::ApprovedWriteCapability>>>,
    /// "all" | "workspace" | "none" — controls workspace boundary enforcement
    permission_level: String,
    /// Interrupt flag for cooperative cancellation of long-running tool operations
    /// (e.g., shell commands). When set, in-flight tool work returns an "interrupted"
    /// error promptly and child processes are dropped (kill_on_drop).
    interrupt_flag: Arc<AtomicBool>,
    /// Resolved sandbox boundary: OS sandbox wrapping for shell runs, writable-roots
    /// boundary for write/edit. Shared with the approval layer so both reach
    /// the same verdicts.
    sandbox: Arc<ResolvedSandbox>,
    /// Pre-execution approval hook for explicit out-of-sandbox requests.
    /// Injected by the RPC layer; None means escalation is unavailable.
    escalation: Option<EscalationRequester>,
    /// Notifier for sandboxed shell executions (progress/event plumbing).
    on_sandboxed: Option<SandboxedNotifier>,
}

tokio::task_local! {
    static TOOL_SCOPE: ToolExecutionScope;
}

/// Full scope configuration for tool execution.
pub struct ScopeOptions {
    pub workspace: String,
    pub permission_level: String,
    pub interrupt_flag: Arc<AtomicBool>,
    pub sandbox: Arc<ResolvedSandbox>,
    pub escalation: Option<EscalationRequester>,
    pub on_sandboxed: Option<SandboxedNotifier>,
}

pub async fn with_tool_scope<F>(options: ScopeOptions, future: F) -> F::Output
where
    F: Future,
{
    let scope = ToolExecutionScope {
        workspace: crate::sandbox::paths::normalize_lexically(&PathBuf::from(options.workspace)),
        approved_outside_paths: Arc::new(Mutex::new(vec![])),
        #[cfg(not(windows))]
        approved_file_permissions: Arc::new(Mutex::new(vec![])),
        #[cfg(any(windows, test))]
        approved_windows_capabilities: Arc::new(Mutex::new(vec![])),
        permission_level: options.permission_level,
        interrupt_flag: options.interrupt_flag,
        sandbox: options.sandbox,
        escalation: options.escalation,
        on_sandboxed: options.on_sandboxed,
    };
    TOOL_SCOPE.scope(scope, future).await
}

pub async fn with_workspace_scope<F>(
    workspace: String,
    permission_level: String,
    future: F,
) -> F::Output
where
    F: Future,
{
    with_workspace_scope_with_interrupt(
        workspace,
        permission_level,
        Arc::new(AtomicBool::new(false)),
        future,
    )
    .await
}

pub async fn with_workspace_scope_with_interrupt<F>(
    workspace: String,
    permission_level: String,
    interrupt_flag: Arc<AtomicBool>,
    future: F,
) -> F::Output
where
    F: Future,
{
    // Legacy entry point: dormant sandbox (no OS wrapping, workspace-only
    // boundary) — identical to pre-sandbox behavior. The RPC layer uses
    // with_tool_scope directly with the session's resolved policy.
    let sandbox = ResolvedSandbox::disabled(&workspace);
    with_tool_scope(
        ScopeOptions {
            workspace,
            permission_level,
            interrupt_flag,
            sandbox: Arc::new(sandbox),
            escalation: None,
            on_sandboxed: None,
        },
        future,
    )
    .await
}

pub fn approve_outside_path(path: &str) {
    // Canonicalize so the later boundary check (which also canonicalizes)
    // matches regardless of symlinks/case (§3.5).
    let path = crate::sandbox::paths::canonicalize_lenient(&PathBuf::from(path));
    let _ = TOOL_SCOPE.try_with(|scope| {
        scope.approved_outside_paths.lock().push(path);
    });
}

#[cfg(not(windows))]
pub(crate) fn approve_file_permissions(receipt: crate::sandbox::file_request::ApprovedPermissions) {
    let _ = TOOL_SCOPE.try_with(|scope| scope.approved_file_permissions.lock().push(receipt));
}

#[cfg(not(windows))]
fn consume_file_permissions(prepared: &crate::sandbox::file_request::PreparedPermissions) -> bool {
    TOOL_SCOPE
        .try_with(|scope| {
            let mut receipts = scope.approved_file_permissions.lock();
            let Some(index) = receipts.iter().position(|receipt| {
                prepared.matches(receipt) && receipt.invocation_id == current_tool_call_id()
            }) else {
                return false;
            };
            receipts.remove(index);
            true
        })
        .unwrap_or(false)
}

#[cfg(any(windows, test))]
pub(crate) fn approve_windows_capability(
    receipt: crate::sandbox::windows_request::ApprovedWriteCapability,
) {
    let _ = TOOL_SCOPE.try_with(|scope| {
        scope.approved_windows_capabilities.lock().push(receipt);
    });
}

#[cfg(any(windows, test))]
fn consume_windows_capability(
    prepared: &crate::sandbox::windows_request::PreparedWritePermissions,
) -> Option<crate::sandbox::windows_request::ApprovedWriteCapability> {
    let expected_targets = &prepared.approval.as_ref()?.targets;
    TOOL_SCOPE
        .try_with(|scope| {
            let mut receipts = scope.approved_windows_capabilities.lock();
            let index = receipts.iter().position(|receipt| {
                windows_capability_receipt_matches(prepared, expected_targets, receipt)
            })?;
            Some(receipts.remove(index))
        })
        .ok()
        .flatten()
}

#[cfg(any(windows, test))]
fn windows_capability_receipt_matches(
    prepared: &crate::sandbox::windows_request::PreparedWritePermissions,
    expected_targets: &[crate::sandbox::windows_request::ApprovalTarget],
    receipt: &crate::sandbox::windows_request::ApprovedWriteCapability,
) -> bool {
    receipt.command_hash == prepared.command_hash && receipt.targets == expected_targets
}

// ─── Tool definitions ────────────────────────────────────────────────────────

use crate::types::AgentTool;
use crate::types::FunctionDef;
use crate::types::ToolDef;
use crate::types::ToolHandler;

fn make_tool(
    name: &str,
    description: &str,
    parameters: serde_json::Value,
    handler: ToolHandler,
    guidelines: Vec<&str>,
) -> AgentTool {
    AgentTool {
        def: ToolDef {
            tool_type: "function".to_string(),
            function: FunctionDef {
                name: name.to_string(),
                description: description.to_string(),
                parameters,
            },
        },
        handler,
        guidelines: guidelines.into_iter().map(String::from).collect(),
    }
}

// ─── Shell Tool ───────────────────────────────────────────────────────────────

fn shell_schema() -> serde_json::Value {
    let mut schema = serde_json::json!({
        "type": "object",
        "properties": {
            "command": {
                "type": "string",
                "minLength": 1, "maxLength": 65536,
                "description": "A shell command or script executed as one unit in the current working directory."
            },
            "timeout": {
                "type": "integer",
                "minimum": 1, "maximum": 600,
                "description": "Optional timeout in seconds"
            },
            "escalated": {
                "type": "boolean",
                "description": "Request approval to run this command outside the sandbox. Default false. Set true only after execution results show a sandbox restriction blocked a necessary operation; provide justification. Approval applies to this command only. Follow approval feedback and inspect partial effects before retrying."
            },
            "justification": {
                "type": "string",
                "description": "Explain in one sentence why this command needs to run outside the sandbox. Required when escalated is true."
            },
            "additional_permissions": {
                "type": "object",
                "description": "Windows write-protection only. Declare each additional path the command must write before execution. This never grants access by itself. Omit this field entirely when no extra write is needed; an empty object or empty arrays mean no request.",
                "properties": {
                    "write": {
                        "type": "array",
                        "maxItems": 8,
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {
                                    "type": "string",
                                    "description": "A literal path. Wildcards are not accepted."
                                },
                                "scope": {
                                    "type": "string",
                                    "enum": ["file", "subtree"],
                                    "description": "file is one existing regular file; subtree is one existing directory and its descendants."
                                },
                                "reason": {
                                    "type": "string",
                                    "description": "In one short sentence, describe what this access is needed for and why the task requires it. Shown as the purpose of the approval request; the application generates its title and scope from the validated targets."
                                }
                            },
                            "required": ["path", "scope", "reason"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["write"],
                "additionalProperties": false
            }
        },
        "additionalProperties": false,
        "required": ["command"]
    });
    schema["properties"]["timeout"]["description"] = serde_json::json!("Execution budget in seconds; default 120, maximum 600 (a larger value is clamped, not rejected). This invocation is never automatically replayed after failure.");
    if !cfg!(windows) {
        let read = schema["properties"]["additional_permissions"]["properties"]["write"].clone();
        schema["properties"]["additional_permissions"]["properties"]["read"] = read;
        schema["properties"]["additional_permissions"]["required"] = serde_json::json!([]);
        schema["properties"]["additional_permissions"]["description"] = serde_json::json!("Request precise read/write access before executing this command. At most 8 literal targets total; file means one existing regular file, subtree means an existing directory and descendants. For a new file request its existing parent directory. The host validates and requests approval where needed, then runs once inside the OS sandbox. No session grant or automatic retry. Cannot combine with escalated; requires an active sandbox. Omit this field entirely when no extra access is needed; an empty object or empty arrays mean no request.");
    }
    schema
}

fn shell_handler(args: serde_json::Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move { shell::execute(args).await })
}

pub fn shell_tool() -> AgentTool {
    // The description tells the model which shell actually interprets the
    // command on this platform — it is the model's only reliable signal for
    // generating syntax that will parse (see sandbox::shell_invocation).
    #[cfg(not(target_os = "windows"))]
    let description = "Execute a shell command in the current working directory. Commands are interpreted by the host shell identified in the system prompt. Use this for exploration and command-line programs. For ordinary file creation or edits, prefer write/edit tools, but shell redirection and heredocs may be used when they are the better fit. Returns process facts for this command and each execution attempt, with merged stdout/stderr. Execution metadata is for internal diagnosis; normally report only the task outcome and useful verification to the user. Total retained output is bounded to 500000 bytes.";
    // Version-neutral on Windows: the precise interpreter (pwsh 7 vs Windows
    // PowerShell 5.1) and its chaining rules live in the host-platform section
    // of the system prompt (prompt::os_hint), resolved at runtime.
    #[cfg(target_os = "windows")]
    let description = "Execute a shell command in the current working directory. Commands are interpreted by PowerShell — use PowerShell syntax: environment variables as $env:VAR (never %VAR%), single quotes for literal strings, and see the host-platform note for command chaining. To run an executable whose path contains spaces, use the call operator: & \"C:\\Program Files\\app\\tool.exe\" args. Use this for exploration and command-line programs. For ordinary file creation or edits, prefer write/edit tools. Returns process facts for this command and each execution attempt, with merged stdout/stderr. Execution metadata is for internal diagnosis; normally report only the task outcome and useful verification to the user. Total retained output is bounded to 500000 bytes.";

    let guidelines = shell::guidelines();

    make_tool(
        "shell",
        description,
        shell_schema(),
        shell_handler,
        guidelines,
    )
}

// ─── Read Tool ─────────────────────────────────────────────────────────────

fn read_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to the file to read"
            },
            "offset": {
                "type": "integer",
                "description": "Line number to start reading from (1-indexed)"
            },
            "limit": {
                "type": "integer",
                "description": "Maximum number of lines to read"
            }
        }
    })
}

fn read_handler(args: serde_json::Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ReadParams {
            path: String,
            offset: Option<usize>,
            limit: Option<usize>,
        }
        let params: ReadParams = serde_json::from_value(args)?;
        run_read(&params.path, params.offset, params.limit).await
    })
}

pub fn read_tool() -> AgentTool {
    make_tool(
        "read",
        "Read a file from the filesystem.",
        read_schema(),
        read_handler,
        vec![],
    )
}

// ─── Write Tool ────────────────────────────────────────────────────────────

fn write_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": { "type": "string" },
            "content": { "type": "string" }
        },
        "required": ["path", "content"]
    })
}

fn write_handler(args: serde_json::Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        #[derive(serde::Deserialize)]
        struct WriteParams {
            path: String,
            content: String,
        }
        let params: WriteParams = serde_json::from_value(args)?;
        let path = run_write(&params.path, &params.content).await?;
        Ok(format!("Written to {}", path.display()))
    })
}

pub fn write_tool() -> AgentTool {
    make_tool(
        "write",
        "Write content to a file, creating or overwriting. Prefer this for ordinary user-requested file saves.",
        write_schema(),
        write_handler,
        vec![
            "When asked to create, save, or overwrite a normal file, prefer this write tool.",
            "Emit the `path` field first, before `content`, so the target file is known while the content streams.",
        ],
    )
}

// ─── Edit Tool ─────────────────────────────────────────────────────────────

fn edit_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "properties": {
            "path": { "type": "string" },
            "oldText": { "type": "string" },
            "newText": { "type": "string" },
            "replaceAll": {
                "type": "boolean",
                "description": "Replace every match of oldText. Default false: oldText must match exactly once."
            },
            "edits": {
                "type": "array",
                "description": "Array of {oldText, newText, replaceAll?} for multi-edit mode. Each oldText must match once unless replaceAll is true.",
                "items": {
                    "type": "object",
                    "properties": {
                        "oldText": { "type": "string" },
                        "newText": { "type": "string" },
                        "replaceAll": { "type": "boolean" }
                    },
                    "required": ["oldText", "newText"]
                }
            }
        },
        "required": ["path"]
    })
}

fn edit_handler(args: serde_json::Value) -> Pin<Box<dyn Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct EditParams {
            path: String,
            #[serde(alias = "old_text", alias = "old_string")]
            old_text: Option<String>,
            #[serde(alias = "new_text", alias = "new_string")]
            new_text: Option<String>,
            #[serde(default, rename = "replaceAll", alias = "replace_all")]
            replace_all: bool,
            edits: Option<Vec<EditOp>>,
        }
        let params: EditParams = serde_json::from_value(args)?;
        let old_text = params.old_text;
        let new_text = params.new_text;
        let edits: Option<Vec<EditOp>> = params.edits.map(|es| {
            es.into_iter()
                .map(|e| EditOp {
                    old_text: e.old_text,
                    new_text: e.new_text,
                    replace_all: e.replace_all,
                })
                .collect()
        });
        run_edit(
            &params.path,
            old_text.as_deref(),
            new_text.as_deref(),
            edits.as_deref(),
            params.replace_all,
        )
        .await?;
        Ok(format!("Edited {}", params.path))
    })
}

pub fn edit_tool() -> AgentTool {
    make_tool(
        "edit",
        "Edit a file using exact text replacement. oldText must match exactly once unless replaceAll is true. Supports multi-edit via edits array.",
        edit_schema(),
        edit_handler,
        vec![
            "By default oldText must match exactly once; multiple matches fail. Add surrounding context to disambiguate or set replaceAll: true.",
            "Use LF in oldText/newText; CRLF files match read()'s LF view and untouched line endings are preserved.",
            "Emit the `path` field first, before `oldText`/`newText`/`edits`, so the target file is known while the edit streams.",
        ],
    )
}

// ─── Tool sets ─────────────────────────────────────────────────────────────

/// Core coding tools (default set): read, write, edit, shell
pub fn coding_tools() -> Vec<AgentTool> {
    vec![read_tool(), write_tool(), edit_tool(), shell_tool()]
}

/// Default tools for a session. Keeping `computer_use` a parameter makes the
/// off-path explicit: false returns exactly the historical four tools.
pub fn coding_tools_with(computer_use: bool) -> Vec<AgentTool> {
    coding_tools_for(computer_use, false)
}

/// Coding tools with optional Computer Use and image-input tools. `view_image`
/// is only offered when the resolved model accepts image input.
pub fn coding_tools_for(computer_use: bool, view_image: bool) -> Vec<AgentTool> {
    let mut tools = coding_tools();
    if view_image {
        tools.push(view_image::view_image_tool());
    }
    if computer_use {
        tools.push(computer::computer_tool());
        tools.push(computer::computer_run_code_tool());
    }
    tools
}

/// All built-in tools
pub fn all_tools() -> Vec<AgentTool> {
    vec![read_tool(), write_tool(), edit_tool(), shell_tool()]
}

/// All built-in tools available under the current feature gate.
pub fn all_tools_with(computer_use: bool) -> Vec<AgentTool> {
    all_tools_for(computer_use, false)
}

/// All built-in tools with optional Computer Use and image-input tools.
pub fn all_tools_for(computer_use: bool, view_image: bool) -> Vec<AgentTool> {
    let mut tools = all_tools();
    if view_image {
        tools.push(view_image::view_image_tool());
    }
    if computer_use {
        tools.push(computer::computer_tool());
        tools.push(computer::computer_run_code_tool());
    }
    tools
}

// ─── Tool runners (async, using tokio) ─────────────────────────────────────

/// SIGKILL an entire process group by its group-leader PID. Used to tear down a
/// shell command's full process tree on abort/timeout, since `kill_on_drop` only
/// reaps the direct child and leaves grandchildren (e.g. `sleep`) orphaned.
#[cfg(unix)]
fn kill_process_group(pgid: Option<i32>) {
    // SAFETY: killpg is async-signal-safe and we target the group led by our
    // own just-spawned child. A stale/reaped pgid yields a harmless ESRCH.
    // (map, not if-let: a lone if-let closing brace here collected a phantom
    // zero-count coverage region.)
    let _ = pgid.map(|pgid| unsafe { libc::killpg(pgid, libc::SIGKILL) });
}

/// Polls the interrupt flag every 50ms. Returns when the flag is set to true.
/// Used by tokio::select! to cooperatively cancel long-running operations.
async fn wait_for_interrupt(flag: Arc<AtomicBool>) {
    loop {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Reject shell commands that match known-dangerous patterns.  This is a
/// defense-in-depth layer — the primary enforcement lives in the OS sandbox
/// and approval rules.  We catch the most obvious destructive patterns here
/// so they fail fast with a clear error instead of relying solely on the
/// sandbox to block them.
fn reject_dangerous_command(command: &str) -> Result<()> {
    let lower = command.to_lowercase();

    // Recursive removal (rm -r in any flag order, rmdir) targeting home or a
    // protected system root. Checked per command in a chain, so neither
    // "x && rm -rf ~" nor "sudo rm  -rf ~" can dodge the match, while quoted
    // text like `echo "rm -rf ~"` does not false-positive.
    for segment in shell_segments(&lower) {
        let tokens: Vec<&str> = segment.iter().map(String::as_str).collect();
        // Privilege wrappers don't change the target check.
        let tokens = match tokens.first() {
            Some(&"sudo") | Some(&"doas") => &tokens[1..],
            _ => &tokens[..],
        };
        if tokens.is_empty() {
            continue;
        }
        let cmd_name = tokens[0].rsplit('/').next().unwrap_or(tokens[0]);
        let recursive_rm = cmd_name == "rm"
            && tokens[1..]
                .iter()
                .take_while(|t| t.starts_with('-'))
                .any(|f| {
                    if let Some(long) = f.strip_prefix("--") {
                        long == "recursive"
                    } else {
                        // Flag cluster like -r, -rf, -fr, -rfv (already lowercased).
                        f[1..].contains('r')
                    }
                });
        if recursive_rm || cmd_name == "rmdir" {
            for target in tokens[1..].iter().skip_while(|t| t.starts_with('-')) {
                if is_protected_rm_target(target) {
                    return Err(anyhow!(
                        "Shell command rejected: destructive file removal targeting \
                         a system or home directory ('{command}'). Use targeted \
                         rm on specific project files instead."
                    ));
                }
            }
        }
    }

    // Fork-bomb / resource exhaustion patterns.
    let normalized: String = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.contains(":(){ :|:& };:")
        || normalized.contains("fork bomb")
        || (normalized.contains("while true") && normalized.contains("dd if="))
    {
        return Err(anyhow!(
            "Shell command rejected: pattern matches a known fork-bomb or \
             resource-exhaustion attack."
        ));
    }

    Ok(())
}

/// System roots that must never be recursively removed. Deeper absolute paths
/// (e.g. /tmp/build, /Users/alice/project/target) are allowed — the sandbox is
/// the primary boundary; this layer only fails fast on catastrophic targets.
const PROTECTED_RM_ROOTS: &[&str] = &[
    "/",
    "/bin",
    "/sbin",
    "/usr",
    "/etc",
    "/var",
    "/boot",
    "/proc",
    "/sys",
    "/dev",
    "/system",
    "/library",
    "/applications",
    "/users",
    "/home",
    "/root",
    "/private",
    "/private/etc",
    "/private/var",
];

/// Lexically equal (and case-insensitively so on case-insensitive filesystems),
/// without touching the filesystem.
fn same_lexical_path(a: &Path, b: &Path) -> bool {
    crate::sandbox::paths::normalize_lexically(a)
        .to_string_lossy()
        .to_lowercase()
        == crate::sandbox::paths::normalize_lexically(b)
            .to_string_lossy()
            .to_lowercase()
}

/// True if a recursive-removal target points at the user's home, a redirected
/// FutureOS home, or a protected system root. `.`/`..` are resolved lexically
/// so "/tmp/.." can't dodge the root check.
fn is_protected_rm_target(target: &str) -> bool {
    let t = target.trim().trim_end_matches('/');
    let t = if t.is_empty() { "/" } else { t };

    // Home references in any shell spelling.
    if t == "~"
        || t.starts_with("~/")
        || t == "$home"
        || t.starts_with("$home/")
        || t.starts_with("${home}")
    {
        return true;
    }

    // The FutureOS home (credentials, database, approvals, skills) is covered
    // through the user home by default; a redirected root (`FUTURE_HOME`)
    // sits outside it and has to be named explicitly.
    if t == "$future_home" || t.starts_with("$future_home/") || t.starts_with("${future_home}") {
        return true;
    }

    if std::path::Path::new(t).is_absolute()
        && crate::utils::home_dir_opt()
            .into_iter()
            .chain(crate::utils::future_home_override())
            .any(|protected| same_lexical_path(Path::new(t), &protected))
    {
        return true;
    }

    // Lexically resolve . and .. segments.
    let mut parts: Vec<&str> = Vec::new();
    for seg in t.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        // Resolves to a filesystem root or to all-dots relative path.
        return t.starts_with('/') || t.contains("..");
    }
    if t.starts_with('/') {
        let normalized = format!("/{}", parts.join("/"));
        if PROTECTED_RM_ROOTS.contains(&normalized.as_str()) {
            return true;
        }
        // Glob straight off the root: rm -rf /*
        if parts == ["*"] {
            return true;
        }
    }
    false
}

/// Minimal shell tokenizer: splits a command line into pipeline/chain
/// segments of tokens, honoring single/double quotes (quotes are stripped
/// from tokens; separators inside quotes are ignored). Not a full shell
/// parser — just enough that `echo "rm -rf ~"` doesn't false-positive while
/// `x && rm -rf ~` is still caught.
fn shell_segments(command: &str) -> Vec<Vec<String>> {
    let mut segments = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut tok = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !tok.is_empty() {
                    current.push(std::mem::take(&mut tok));
                }
            }
            '&' | ';' | '|' if !in_single && !in_double => {
                if !tok.is_empty() {
                    current.push(std::mem::take(&mut tok));
                }
                if !current.is_empty() {
                    segments.push(std::mem::take(&mut current));
                }
                // Swallow the second char of && / ||.
                if chars.peek() == Some(&c) {
                    chars.next();
                }
            }
            _ => tok.push(c),
        }
    }
    if !tok.is_empty() {
        current.push(tok);
    }
    if !current.is_empty() {
        segments.push(current);
    }
    segments
}

/// The exit code carried by a shell tool result's `[exit: N]` footer, if any.
/// `None` for non-shell results and for `[exit: signal]` (killed by a signal —
/// no numeric code).
pub fn shell_result_exit_code(result: &str) -> Option<i32> {
    result.lines().rev().find_map(|line| {
        line.strip_prefix("[exit: ")
            .and_then(|rest| rest.strip_suffix(']'))
            .and_then(|code| code.parse::<i32>().ok())
    })
}

/// A bare grep/diff/cmp/test command exiting 1 is a normal "no match / differs
/// / false" signal, not an error. Any shell operator makes the exit code
/// ambiguous (pipeline/list), so those stay failures. `findstr` is the Windows
/// grep (the shell tool runs via PowerShell there); `find` is deliberately
/// absent — it means different things on Windows vs Unix.
pub fn is_soft_fail_command(command: &str) -> bool {
    if command.contains(['|', '&', ';', '\n', '`', '<', '>']) || command.contains("$(") {
        return false;
    }
    let Some(first) = command.split_whitespace().next() else {
        return false;
    };
    // Basename of the program, tolerant of Windows paths (`\`), a `.exe`
    // suffix, and case (Windows resolves names case-insensitively).
    let base = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .to_ascii_lowercase();
    let program = base.strip_suffix(".exe").unwrap_or(base.as_str());
    matches!(
        program,
        "grep" | "egrep" | "fgrep" | "rg" | "findstr" | "diff" | "cmp" | "test" | "["
    )
}

/// The failure verdict for one finished tool call: the single definition of
/// "this tool call failed" shared by the persisted transcript (`is_error` on
/// the `tool_result` block, which the phone renders and the model reads back)
/// and the live model context.
///
/// Failure means the agent raised an error for the call, or a shell command
/// exited non-zero for a reason other than the grep/diff "no match" signal
/// ([`is_soft_fail_command`]). Everything else is not a failure — new calls use host process facts, including missing exit codes, cancellation
/// and timeout. The footer fallback applies only when structured facts are absent.
pub fn outcome_is_error(error: Option<&str>, semantics: &ToolEndSemantics) -> bool {
    if let Some(result) = &semantics.shell_result {
        return error.is_some() || result.is_error;
    }
    if error.is_some() {
        return true;
    }
    match semantics.exit_code {
        Some(code) => code != 0 && semantics.is_soft_fail != Some(true),
        None => false,
    }
}

/// Structured `tool_end` semantics for a tool result, so consumers (GUI Runs
/// panel, artifact persistence, other clients) stop re-parsing the output
/// prose. Empty object when the tool has nothing structured to report:
///
/// - `shell`: host process facts for new calls; legacy `[exit: N]` fallback, plus
///   `is_soft_fail` when exit 1 is the command's normal no-match signal (see
///   [`is_soft_fail_command`]); exit 2+ from those programs is a real error.
/// - `write` / `edit`: `target_path` from the call arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolEndSemantics {
    pub exit_code: Option<i32>,
    pub is_soft_fail: Option<bool>,
    pub target_path: Option<String>,
    pub shell_result: Option<future_rpc::shell_result::ShellResult>,
}

pub fn tool_end_semantics(
    tool_name: &str,
    tool_args: &serde_json::Value,
    result: &str,
) -> ToolEndSemantics {
    let mut semantics = ToolEndSemantics::default();
    match tool_name {
        "shell" => {
            if let Some(code) = shell_result_exit_code(result) {
                semantics.exit_code = Some(code);
                let args = tool_args_object(tool_args);
                let command = args
                    .as_ref()
                    .and_then(|args| args.get("command"))
                    .and_then(|command| command.as_str())
                    .unwrap_or_default();
                if code == 1 && is_soft_fail_command(command) {
                    semantics.is_soft_fail = Some(true);
                }
            }
        }
        "write" | "edit" => {
            let args = tool_args_object(tool_args);
            if let Some(path) = args
                .as_ref()
                .and_then(|args| args.get("path"))
                .and_then(|path| path.as_str())
                .map(str::trim)
                .filter(|path| !path.is_empty())
            {
                semantics.target_path = Some(path.to_string());
            }
        }
        _ => {}
    }
    semantics
}

/// Tool-call arguments as an object: the wire shape is either a JSON object or
/// a JSON-encoded string of one (the agent serializes args to a string field).
fn tool_args_object(tool_args: &serde_json::Value) -> Option<serde_json::Value> {
    match tool_args {
        serde_json::Value::String(s) => serde_json::from_str(s).ok(),
        other => Some(other.clone()),
    }
}

async fn run_read(path: &str, offset: Option<usize>, limit: Option<usize>) -> Result<String> {
    let path = workspace_path(path)?;
    // A file that is not text is a fact about the file, not a failed call.
    // Failing here with a decoder error left the model guessing whether the
    // path was wrong or the tool was broken; 38 calls in one Agent database
    // ended that way. Name the file and the tools that can show it instead.
    let content = match String::from_utf8(tokio::fs::read(&path).await?) {
        Ok(content) => content,
        Err(error) => {
            let total = error.as_bytes().len();
            let first_invalid = error.utf8_error().valid_up_to();
            return Ok(format!(
                "[binary file: {total} bytes, first invalid UTF-8 byte at offset {first_invalid}. \
                 Not shown as text; for an image use `view_image` when available, otherwise inspect it with `file`, `xxd`, or `head -c <bytes> | xxd`.]"
            ));
        }
    };

    let offset = offset.unwrap_or(1).saturating_sub(1); // 1-indexed → 0-indexed
    let limit = limit.unwrap_or(usize::MAX);

    let lines: Vec<&str> = content.lines().skip(offset).take(limit).collect();
    let result = lines.join("\n");

    Ok(result)
}

async fn run_write(path: &str, content: &str) -> Result<PathBuf> {
    let path = workspace_path(path)?;
    let cwd = active_workspace()?;
    ensure_workspace_access(&cwd, &path)?;
    let _guard = file_lock(&path).lock_owned().await;
    // parent() is always Some for a canonical workspace path; the eager
    // fallback keeps the None edge branchless (a lone if-let closing brace
    // collected a phantom zero-count coverage region here).
    tokio::fs::create_dir_all(path.parent().unwrap_or(&path))
        .await
        .ok();
    tokio::fs::write(&path, content).await?;
    Ok(path)
}

async fn run_edit(
    path: &str,
    old_text: Option<&str>,
    new_text: Option<&str>,
    edits: Option<&[EditOp]>,
    replace_all: bool,
) -> Result<()> {
    let path = workspace_path(path)?;
    let cwd = active_workspace()?;
    ensure_workspace_access(&cwd, &path)?;
    let _guard = file_lock(&path).lock_owned().await;
    let current = tokio::fs::read_to_string(&path).await?;

    let final_content = if let Some(edits) = edits {
        // Multi-edit mode — all-or-nothing: if any edit fails to match,
        // the file is not modified and the error lists every failed edit.
        let mut result = current.clone();
        let mut failures: Vec<String> = Vec::new();
        for (i, edit) in edits.iter().enumerate() {
            match apply_edit(&result, &edit.old_text, &edit.new_text, edit.replace_all) {
                Ok(replaced) => result = replaced,
                Err(error) => failures.push(format!(
                    "edit {}: {error} \"{}\"",
                    i + 1,
                    truncate_for_error(&edit.old_text),
                )),
            }
        }
        if !failures.is_empty() {
            return Err(anyhow!(
                "Edit failed: {} of {} edit(s) could not be applied.\n{}",
                failures.len(),
                edits.len(),
                failures.join("\n"),
            ));
        }
        result
    } else if let (Some(old), Some(new)) = (old_text, new_text) {
        apply_edit(&current, old, new, replace_all)
            .map_err(|reason| anyhow!("Edit failed: {reason}"))?
    } else {
        return Err(anyhow!(
            "Edit failed: missing required parameters. Provide either \
             oldText + newText for a simple replacement, or an edits \
             array for structured changes."
        ));
    };

    tokio::fs::write(path, &final_content).await?;
    Ok(())
}

/// Serialize read/prepare/write transactions for one resolved file within
/// this host. External writers and shell commands do not take this lock.
fn file_lock(path: &Path) -> Arc<tokio::sync::Mutex<()>> {
    use std::{
        collections::HashMap,
        sync::{OnceLock, Weak},
    };
    static LOCKS: OnceLock<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let key = crate::sandbox::paths::canonicalize_lenient(path)
        .to_string_lossy()
        .to_lowercase();
    let mut locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new())).lock();
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

/// Read shows `\r\n` as `\n`; map those match offsets back to the original
/// bytes so untouched line endings stay byte-for-byte unchanged.
fn line_feed_view(source: &str) -> (String, Vec<usize>) {
    let mut view = String::with_capacity(source.len());
    let mut offsets = vec![0usize];
    let mut chars = source.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if ch == '\r' && matches!(chars.peek(), Some(&(_, '\n'))) {
            continue;
        }
        view.push(ch);
        let end = start + ch.len_utf8();
        offsets.extend(std::iter::repeat_n(end, ch.len_utf8()));
    }
    debug_assert_eq!(offsets.len(), view.len() + 1);
    (view, offsets)
}

fn apply_edit(
    current: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> std::result::Result<String, String> {
    if old.is_empty() {
        return Err("oldText must not be empty".into());
    }
    let search = old.replace("\r\n", "\n");
    let replacement = new.replace("\r\n", "\n");
    let (view, offsets) = line_feed_view(current);
    let matches: Vec<(usize, usize)> = view
        .match_indices(&search)
        .map(|(start, found)| (start, start + found.len()))
        .collect();
    if matches.is_empty() {
        return Err("could not find the text to replace. The file may have changed since it was last read; read it again and re-apply the edit".into());
    }
    if matches.len() > 1 && !replace_all {
        return Err(format!(
            "found {} matches for oldText, expected exactly one. Add more surrounding context to make it unique, or set replaceAll: true to replace every occurrence",
            matches.len()
        ));
    }
    let selected = if replace_all {
        &matches[..]
    } else {
        &matches[..1]
    };
    let file_ending = dominant_line_ending(current, "\n");
    let mut result = String::with_capacity(current.len());
    let mut cursor = 0;
    for &(start, end) in selected {
        let (source_start, source_end) = (offsets[start], offsets[end]);
        result.push_str(&current[cursor..source_start]);
        let region = &current[source_start..source_end];
        let fallback = dominant_line_ending(region, file_ending);
        result.push_str(&with_region_endings(region, &replacement, fallback));
        cursor = source_end;
    }
    result.push_str(&current[cursor..]);
    Ok(result)
}

fn dominant_line_ending(text: &str, fallback: &'static str) -> &'static str {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    if crlf == 0 {
        if lf > 0 {
            "\n"
        } else {
            fallback
        }
    } else if crlf == lf {
        fallback
    } else if crlf > lf {
        "\r\n"
    } else {
        "\n"
    }
}

/// Keep a matched line's ending when a replacement keeps that line, preserving
/// mixed-ending files; new or changed lines take the region's ending.
fn with_region_endings(region: &str, replacement: &str, fallback: &'static str) -> String {
    if !replacement.contains('\n') {
        return replacement.to_owned();
    }
    if !region.contains('\n') {
        return replacement.replace('\n', fallback);
    }
    let has_crlf = region.contains("\r\n");
    let has_bare_lf = region
        .match_indices('\n')
        .any(|(i, _)| i == 0 || region.as_bytes()[i - 1] != b'\r');
    if fallback == "\n" && !has_crlf {
        return replacement.to_owned();
    }
    if fallback == "\r\n" && !has_bare_lf {
        return replacement.replace('\n', "\r\n");
    }
    let before = split_lf_lines(region);
    let after: Vec<&str> = replacement.split('\n').collect();
    // Very large multi-line replacements fall back to the region's dominant
    // ending rather than allocating a quadratic alignment table.
    if before.len().saturating_mul(after.len()) > 1_000_000 {
        return replacement.replace('\n', fallback);
    }
    let endings: Vec<&'static str> = region
        .match_indices('\n')
        .map(|(i, _)| {
            if i > 0 && region.as_bytes()[i - 1] == b'\r' {
                "\r\n"
            } else {
                "\n"
            }
        })
        .collect();
    let alignment = align_lines(&before, &after);
    let mut result = String::with_capacity(replacement.len());
    for (index, line) in after.iter().enumerate() {
        result.push_str(line);
        if index + 1 < after.len() {
            let ending = alignment[index]
                .and_then(|source| endings.get(source).copied())
                .unwrap_or(fallback);
            result.push_str(ending);
        }
    }
    result
}

fn split_lf_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, ch) in text.char_indices() {
        if ch == '\n' {
            let end = if i > start && text.as_bytes()[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            lines.push(&text[start..end]);
            start = i + 1;
        }
    }
    lines.push(&text[start..]);
    lines
}

/// For each replacement line, the matched-region line it keeps or replaces.
fn align_lines(before: &[&str], after: &[&str]) -> Vec<Option<usize>> {
    let width = after.len() + 1;
    let first: Vec<&str> = before.iter().map(|line| line.trim_end()).collect();
    let second: Vec<&str> = after.iter().map(|line| line.trim_end()).collect();
    let mut table = vec![0u32; (before.len() + 1) * width];
    for i in (0..before.len()).rev() {
        for j in (0..after.len()).rev() {
            table[i * width + j] = if first[i] == second[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut result = vec![None; after.len()];
    let mut gap_before = Vec::new();
    let mut gap_after = Vec::new();
    let flush = |gap_before: &mut Vec<usize>,
                 gap_after: &mut Vec<usize>,
                 result: &mut Vec<Option<usize>>| {
        for (&source, &target) in gap_before.iter().zip(gap_after.iter()) {
            result[target] = Some(source);
        }
        gap_before.clear();
        gap_after.clear();
    };
    let (mut i, mut j) = (0, 0);
    while i < before.len() && j < after.len() {
        if first[i] == second[j] {
            flush(&mut gap_before, &mut gap_after, &mut result);
            result[j] = Some(i);
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            gap_before.push(i);
            i += 1;
        } else {
            gap_after.push(j);
            j += 1;
        }
    }
    gap_before.extend(i..before.len());
    gap_after.extend(j..after.len());
    flush(&mut gap_before, &mut gap_after, &mut result);
    result
}

/// Truncate a string for error messages — keeps the first 80 chars so the
/// error is readable without dumping an entire file into the log.
fn truncate_for_error(s: &str) -> String {
    match s.char_indices().nth(80) {
        Some((idx, _)) => format!("{}…", &s[..idx]),
        None => s.to_string(),
    }
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct EditOp {
    #[serde(alias = "old_text", alias = "old_string")]
    old_text: String,
    #[serde(alias = "new_text", alias = "new_string")]
    new_text: String,
    #[serde(default, rename = "replaceAll", alias = "replace_all")]
    replace_all: bool,
}

fn workspace_path(path: &str) -> Result<PathBuf> {
    let cwd = active_workspace()?;
    // `~` resolves to the real home directory (NOT the workspace — the legacy
    // behavior disagreed with what the OS sandbox enforces, see §3.5).
    let absolute_path = crate::sandbox::paths::resolve_against(&cwd, path);
    let normalized_path = crate::sandbox::paths::normalize_lexically(&absolute_path);
    Ok(normalized_path)
}

fn active_workspace() -> Result<PathBuf> {
    if let Ok(workspace) = TOOL_SCOPE.try_with(|scope| scope.workspace.clone()) {
        return Ok(workspace);
    }
    Ok(std::env::current_dir()?)
}

/// Workspace used to resolve path-taking tool arguments for concurrency
/// conflict detection. Falls back to an empty path when the process cwd is
/// unavailable, which simply skips conflict detection for that call.
pub(crate) fn active_tool_workspace() -> PathBuf {
    active_workspace().unwrap_or_default()
}

fn ensure_workspace_access(_workspace: &Path, path: &Path) -> Result<()> {
    if TOOL_SCOPE.try_with(|_| ()).is_err() {
        return Ok(());
    }

    // "all" permission: no workspace restrictions
    if TOOL_SCOPE
        .try_with(|scope| scope.permission_level.clone())
        .unwrap_or_default()
        == "all"
    {
        return Ok(());
    }

    // §3.5 normalization: symlinks resolve to their final target, `..` cannot
    // escape, comparison is case-insensitive on macOS.
    let candidate = crate::sandbox::paths::canonicalize_lenient(path);
    if is_approved_outside_path(&candidate) {
        return Ok(());
    }

    let sandbox = TOOL_SCOPE
        .try_with(|scope| scope.sandbox.clone())
        .unwrap_or_default();
    // Disabled (non-GUI) sessions run fully open; otherwise the write must
    // resolve to Allow (the before_tool_call hook already prompted for Ask and
    // recorded approved paths above).
    if !sandbox.enabled() {
        return Ok(());
    }
    match sandbox.evaluate(&candidate, crate::sandbox::rules::Op::Write) {
        crate::sandbox::rules::Decision::Allow => Ok(()),
        crate::sandbox::rules::Decision::Deny => Err(anyhow!(
            "Writing {} is denied by an approval rule.",
            candidate.display()
        )),
        crate::sandbox::rules::Decision::Ask => Err(anyhow!(
            "Path is outside the writable area and requires approval: {}",
            candidate.display()
        )),
    }
}

pub(crate) fn is_approved_outside_path(path: &Path) -> bool {
    TOOL_SCOPE
        .try_with(|scope| {
            scope
                .approved_outside_paths
                .lock()
                .iter()
                .any(|approved_path| crate::sandbox::paths::path_within(path, approved_path))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capability_binding_fixture() -> (
        crate::sandbox::windows_request::PreparedWritePermissions,
        Vec<crate::sandbox::windows_request::ApprovalTarget>,
        crate::sandbox::windows_request::ApprovedWriteCapability,
    ) {
        use crate::sandbox::windows_request::{
            ApprovalTarget, ApprovedWriteCapability, CapabilityApprovalSemantics,
            PreparedWritePermissions, WriteScope,
        };
        let targets = vec![ApprovalTarget {
            path: r"D:\release".to_owned(),
            scope: WriteScope::Subtree,
        }];
        let prepared = PreparedWritePermissions {
            command_hash: "expected-command".to_owned(),
            targets: vec![],
            approval: Some(CapabilityApprovalSemantics {
                behavior: "manage_files",
                targets: targets.clone(),
            }),
        };
        let receipt = ApprovedWriteCapability {
            request_id: "request-1".to_owned(),
            command_hash: prepared.command_hash.clone(),
            targets: targets.clone(),
        };
        (prepared, targets, receipt)
    }

    #[test]
    fn windows_capability_receipt_binds_exact_command_and_scope() {
        let (prepared, targets, receipt) = capability_binding_fixture();
        assert!(windows_capability_receipt_matches(
            &prepared, &targets, &receipt
        ));

        let mut wrong_command = receipt.clone();
        wrong_command.command_hash = "tampered-command".to_owned();
        assert!(!windows_capability_receipt_matches(
            &prepared,
            &targets,
            &wrong_command
        ));

        let mut wrong_scope = receipt;
        wrong_scope.targets[0].scope = crate::sandbox::windows_request::WriteScope::File;
        assert!(!windows_capability_receipt_matches(
            &prepared,
            &targets,
            &wrong_scope
        ));
    }

    #[test]
    fn windows_capability_receipt_binds_complete_ordered_target_set() {
        let (prepared, targets, mut receipt) = capability_binding_fixture();
        receipt
            .targets
            .push(crate::sandbox::windows_request::ApprovalTarget {
                path: r"D:\unexpected".to_owned(),
                scope: crate::sandbox::windows_request::WriteScope::Subtree,
            });
        assert!(!windows_capability_receipt_matches(
            &prepared, &targets, &receipt
        ));
    }

    #[tokio::test]
    async fn approve_and_consume_windows_capability_roundtrip() {
        let (prepared, _targets, receipt) = capability_binding_fixture();
        let sandbox = Arc::new(ResolvedSandbox::disabled("/tmp"));
        with_tool_scope(
            ScopeOptions {
                workspace: "/tmp".to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox,
                escalation: None,
                on_sandboxed: None,
            },
            async {
                // Nothing approved yet → consume returns None.
                assert!(consume_windows_capability(&prepared).is_none());
                // Approve, then consume returns the exact receipt and drains it.
                approve_windows_capability(receipt.clone());
                assert_eq!(consume_windows_capability(&prepared), Some(receipt.clone()));
                assert!(consume_windows_capability(&prepared).is_none());
                // A prepared permission with no approval is also None.
                let no_approval = crate::sandbox::windows_request::PreparedWritePermissions {
                    command_hash: "h".into(),
                    targets: vec![],
                    approval: None,
                };
                assert!(consume_windows_capability(&no_approval).is_none());
            },
        )
        .await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn shell_handler_additional_permissions_without_approval() {
        // A target inside the workspace (disabled sandbox → Allow) needs no
        // approval: the handler runs the command with no capability receipt.
        let workspace = test_path("shell-additional-allow");
        std::fs::create_dir_all(&workspace).unwrap();
        let target = workspace.join("target.txt");
        std::fs::write(&target, "x").unwrap();
        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async {
                shell_handler(serde_json::json!({
                    "command": "echo ok",
                    "additional_permissions": {
                        "write": [{
                            "path": target.to_string_lossy(),
                            "scope": "file",
                            "reason": "test"
                        }]
                    }
                }))
                .await
            },
        )
        .await;
        assert!(result.is_ok());
        assert!(result.unwrap().contains("ok"));
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn shell_handler_additional_permissions_require_approval_receipt() {
        // An enabled (Manual) sandbox marks a write outside the workspace and
        // outside /tmp as Ask → needs_approval. Without a receipt it fails fast.
        let workspace = test_path("shell-additional-ask");
        std::fs::create_dir_all(&workspace).unwrap();
        let outside = std::env::current_dir()
            .unwrap()
            .join(format!("__cov_outside_{}.txt", std::process::id()));
        std::fs::write(&outside, "x").unwrap();
        let sandbox = Arc::new(ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Manual,
                model_reviewer: false,
            },
            &workspace.to_string_lossy(),
        ));
        let result = with_tool_scope(
            ScopeOptions {
                workspace: workspace.to_string_lossy().to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox,
                escalation: None,
                on_sandboxed: None,
            },
            async {
                shell_handler(serde_json::json!({
                    "command": "echo ok",
                    "additional_permissions": {
                        "write": [{
                            "path": outside.to_string_lossy(),
                            "scope": "file",
                            "reason": "test"
                        }]
                    }
                }))
                .await
            },
        )
        .await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("approval receipt"), "{error}");
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn shell_handler_additional_permissions_consumes_approved_receipt() {
        let workspace = test_path("shell-additional-approved");
        std::fs::create_dir_all(&workspace).unwrap();
        let outside = std::env::current_dir()
            .unwrap()
            .join(format!("__cov_approved_{}.txt", std::process::id()));
        std::fs::write(&outside, "x").unwrap();
        let sandbox = Arc::new(ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Manual,
                model_reviewer: false,
            },
            &workspace.to_string_lossy(),
        ));
        let permissions = crate::sandbox::windows_request::AdditionalPermissions {
            read: vec![],
            write: vec![crate::sandbox::windows_request::WritePermissionRequest {
                path: outside.to_string_lossy().to_string(),
                scope: crate::sandbox::windows_request::WriteScope::File,
                reason: "test".to_string(),
            }],
        };
        let result = with_tool_scope(
            ScopeOptions {
                workspace: workspace.to_string_lossy().to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox: sandbox.clone(),
                escalation: None,
                on_sandboxed: None,
            },
            async {
                // Pre-approve by deriving the receipt from the same command+target.
                let prepared =
                    crate::sandbox::windows_request::prepare(&sandbox, "echo ok", &permissions)
                        .unwrap();
                let receipt = prepared.approved_receipt("req-1".to_string()).unwrap();
                approve_windows_capability(receipt);

                shell_handler(serde_json::json!({
                    "command": "echo ok",
                    "additional_permissions": {
                        "write": [{
                            "path": outside.to_string_lossy(),
                            "scope": "file",
                            "reason": "test"
                        }]
                    }
                }))
                .await
            },
        )
        .await;
        assert!(result.is_ok());
        assert!(result.unwrap().contains("ok"));
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    #[cfg(windows)]
    fn clixml_lines_are_stripped_but_real_text_survives() {
        let input = "Cannot find path 'C:\\nope.txt' because it does not exist.\n\
                     #< CLIXML\n\
                     <Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><Obj S=\"progress\">x</Obj></Objs>\n\
                     real trailing error line";
        let out = strip_powershell_clixml(input);
        assert!(out.contains("Cannot find path"));
        assert!(out.contains("real trailing error line"));
        assert!(!out.contains("CLIXML"));
        assert!(!out.contains("<Objs"));
        // No CLIXML marker → returned unchanged.
        assert_eq!(
            strip_powershell_clixml("plain error text"),
            "plain error text"
        );
    }

    fn test_path(name: &str) -> PathBuf {
        crate::test_support::unique_temp_path(&format!("tools-{name}"))
    }

    #[tokio::test]
    async fn edit_handler_accepts_camel_case_batch_edits() {
        let path = test_path("batch-edit");
        std::fs::write(&path, "alpha beta gamma").unwrap();

        let result = edit_handler(serde_json::json!({
            "path": path.to_string_lossy(),
            "edits": [
                { "oldText": "alpha", "newText": "one" },
                { "oldText": "gamma", "newText": "three" }
            ]
        }))
        .await;

        assert!(result.is_ok(), "camelCase batch edit failed: {result:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one beta three");
        std::fs::remove_file(path).ok();
    }

    // ─── reject_dangerous_command ──────────────────────────────────────────

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_shell_reports_exit_status_and_timeout_kills_descendants() {
        let output = run_shell("cmd /c exit /b 7", 15, false, "").await.unwrap();
        assert!(output.contains("[exit: 7]"), "{output}");
        // 10s against a 30s sleep: the deadline must not encode how fast a
        // loaded machine can spawn PowerShell + a child (2s did).
        let output = run_shell("$p = Start-Process -FilePath (Get-Process -Id $PID).Path -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 30' -PassThru; Write-Output ('child_pid=' + $p.Id); Start-Sleep -Seconds 30", 10, false, "").await.unwrap();
        assert!(output.contains("[exit: signal]"), "{output}");
        let pid: u32 = output
            .lines()
            .find_map(|line| line.trim().strip_prefix("child_pid="))
            .unwrap()
            .parse()
            .unwrap();
        // Only inspect the child created by this test, never a running agent.
        unsafe {
            use windows_sys::Win32::{
                Foundation::CloseHandle,
                System::Threading::{OpenProcess, WaitForSingleObject},
            };
            let handle = OpenProcess(0x0010_0000, 0, pid); // SYNCHRONIZE
            if !handle.is_null() {
                // 15s: WAIT_OBJECT_0 is only ever returned once the child has
                // actually exited, so a leaked descendant still fails the
                // assertion — the wait length only absorbs a loaded machine's
                // cleanup latency (2s was not enough under a saturated suite).
                let waited = WaitForSingleObject(handle, 15_000);
                CloseHandle(handle);
                assert_eq!(waited, 0, "test descendant survived Job cleanup");
            }
        }
    }

    // ── Windows restricted runner (tools → ACL/token/Job end to end) ───────

    /// A tool scope whose resolved sandbox is the real Windows write
    /// restriction, or `None` on a host where the capability is unavailable
    /// (the same precondition `sandbox::windows::integration_tests` runs
    /// under). Resolving through the production probe is what makes this a
    /// real end-to-end path: the tools layer only forwards to the restricted
    /// runner when the receipt says the sandbox is usable.
    #[cfg(windows)]
    fn restricted_tool_scope(workspace: &str) -> Option<ScopeOptions> {
        let sandbox = ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            workspace,
        );
        sandbox.wraps_shell().then(|| ScopeOptions {
            workspace: workspace.to_string(),
            permission_level: "all".to_string(),
            interrupt_flag: Arc::new(AtomicBool::new(false)),
            sandbox: Arc::new(sandbox),
            escalation: None,
            on_sandboxed: None,
        })
    }

    /// `runner::spawn` fails with this when another process already holds the
    /// machine-global write-restriction capability lock — a sibling test run on
    /// this shared checkout, or the release script. The lock serializes a
    /// host-wide resource, so contention is an environment precondition rather
    /// than behaviour under test; any other error is a real failure.
    #[cfg(windows)]
    fn capability_lock_contended(error: &str) -> bool {
        error.contains("permissions are in use") || error.contains("os error 33")
    }

    /// Run one restricted command, briefly retrying while the machine-global
    /// capability lock is held by a sibling test that runs in parallel in this
    /// same binary (its sandbox job only holds the lock for its own lifetime).
    /// A non-contention error is returned immediately — it is a real result
    /// (timeout, abort) or a real failure, never turned into a skip.
    #[cfg(windows)]
    async fn run_restricted(command: &str, timeout_secs: u64) -> Result<String, String> {
        let mut last = String::new();
        for _ in 0..20 {
            match run_shell(command, timeout_secs, false, "").await {
                Ok(output) => return Ok(output),
                Err(error) => {
                    last = error.to_string();
                    if !capability_lock_contended(&last) {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            }
        }
        Err(last)
    }

    /// The Windows sandbox tier must run the command through the restricted
    /// runner — a WRITE_RESTRICTED token in a Job Object — and still report
    /// the child's exit code, while in-workspace writes keep working.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_restricted_runner_runs_and_reports_the_child_exit_code() {
        let workspace = test_path("restricted-runner");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace_string = workspace.to_string_lossy().to_string();
        let Some(options) = restricted_tool_scope(&workspace_string) else {
            crate::console::eprintln!(
                "Windows write restriction unavailable on this host; restricted runner not exercised"
            );
            return;
        };
        let output = with_tool_scope(options, async {
            match run_restricted(
                "Set-Content -Path restricted.txt -Value sandboxed-ok; Write-Output done; exit 3",
                60,
            )
            .await
            {
                Ok(output) => Some(output),
                Err(error) if capability_lock_contended(&error) => {
                    crate::console::eprintln!("capability lock held by another process; skipped");
                    None
                }
                Err(error) => panic!("restricted run failed: {error}"),
            }
        })
        .await;
        let Some(output) = output else {
            return;
        };
        assert!(output.contains("done"), "{output}");
        assert!(output.contains("[exit: 3]"), "{output}");
        // The write really reached the workspace through the ACE + token path
        // (the policy grants the workspace root as a writable carve-out).
        assert_eq!(
            std::fs::read_to_string(workspace.join("restricted.txt"))
                .unwrap()
                .trim(),
            "sandboxed-ok"
        );
    }

    /// Timeout, partial-output, empty-output and interrupt arms of the
    /// restricted runner. Each returns a distinct error shape, and the killed
    /// child must not keep the drain tasks waiting.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_restricted_runner_reports_timeout_partial_output_and_abort() {
        let workspace = test_path("restricted-timeout");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace_string = workspace.to_string_lossy().to_string();
        let Some(options) = restricted_tool_scope(&workspace_string) else {
            crate::console::eprintln!(
                "Windows write restriction unavailable on this host; restricted runner not exercised"
            );
            return;
        };
        let outcome = with_tool_scope(options, async {
            // Deadline with output already drained → partial output is kept.
            // 20s (against a 60s sleep): a shorter deadline measures how fast a
            // loaded machine starts PowerShell and flushes its first write, not
            // the drain behaviour — at 5s this failed while the suite ran under
            // a heavily loaded shared machine.
            let error = match run_restricted(
                "Write-Output partial-restricted; Start-Sleep -Seconds 60",
                20,
            )
            .await
            {
                Ok(output) => panic!("expected a deadline, got {output:?}"),
                Err(error) => error,
            };
            if capability_lock_contended(&error) {
                crate::console::eprintln!("capability lock held by another process; skipped");
                return None;
            }
            assert!(error.contains("timed out"), "{error}");
            assert!(error.contains("Partial output"), "{error}");
            assert!(error.contains("partial-restricted"), "{error}");

            // Deadline with nothing captured → the shorter error form.
            let error = match run_restricted("Start-Sleep -Seconds 60", 5).await {
                Ok(output) => panic!("expected a deadline, got {output:?}"),
                Err(error) => error,
            };
            assert!(error.contains("no output captured"), "{error}");
            Some(())
        })
        .await;
        if outcome.is_none() {
            return;
        }

        // A pre-set abort flag cancels the wait without waiting for the deadline.
        let Some(mut options) = restricted_tool_scope(&workspace_string) else {
            return;
        };
        options.interrupt_flag = Arc::new(AtomicBool::new(true));
        let outcome = with_tool_scope(options, async {
            let error = match run_restricted("Start-Sleep -Seconds 60", 60).await {
                Ok(output) => panic!("expected an abort, got {output:?}"),
                Err(error) => error,
            };
            if capability_lock_contended(&error) {
                crate::console::eprintln!("capability lock held by another process; skipped");
                return None;
            }
            assert!(error.contains("interrupted by abort"), "{error}");
            Some(())
        })
        .await;
        // `None` means the shared capability lock was contended (already
        // reported above); the assertions ran whenever the lock was free.
        let _ = outcome;
    }

    #[test]
    fn rejects_recursive_rm_of_home_and_roots() {
        // `home_dir()` and the guard inside `is_protected_rm_target` each read
        // `HOME` from the process environment, so a `TestHome` fixture created
        // by a neighbouring test on another thread can move the home between
        // this read and the guard's. Measured 2026-11-02: a full parallel run
        // failed here with the command naming the *old* home while the guard
        // compared against the new one. Hold the same lock the fixtures hold.
        let _home_lock = crate::test_support::home_env_lock();
        let home = crate::utils::home_dir();
        assert!(reject_dangerous_command(&format!("rm -rf '{}'", home.display())).is_err());
        for cmd in [
            "rm -rf ~",
            "rm -rf ~/",
            "rm -r $HOME",
            "rm -rf ${HOME}/src",
            "rm -rf /",
            "rm -rf /etc",
            "rm -rf /Users",
            "rm -rf /*",
            "rmdir ~",
            "rm -rf /tmp/..", // dot-segment traversal to root
            "rm -rf /private/var",
        ] {
            assert!(
                reject_dangerous_command(cmd).is_err(),
                "should reject: {cmd}"
            );
        }
    }

    /// A redirected FutureOS home sits outside the user home, so the recursive
    /// rm guard has to name it explicitly: it holds credentials, approvals and
    /// the session database exactly like the default `~/.future` does.
    #[test]
    fn rejects_recursive_rm_of_a_redirected_futureos_home() {
        let _guard = crate::test_support::home_env_lock();
        let isolated = std::env::temp_dir().join("futureos-redirected-home");
        let _redirect =
            crate::test_support::EnvVar::set(future_rpc::home::FUTURE_HOME_ENV, &isolated);

        let path = isolated.to_string_lossy().to_string();
        assert!(reject_dangerous_command(&format!("rm -rf {path}")).is_err());
        assert!(reject_dangerous_command(&format!("rm -rf {path}/")).is_err());
        assert!(reject_dangerous_command("rm -rf $FUTURE_HOME").is_err());
        // Deeper paths stay removable — the sandbox is the primary boundary.
        assert!(reject_dangerous_command(&format!("rm -rf {path}/agent/logs")).is_ok());
    }

    #[test]
    fn rejects_bypass_spellings_of_recursive_rm() {
        for cmd in [
            "rm -fr ~",            // reordered flag cluster
            "rm -f -r ~",          // split flags
            "rm --recursive ~",    // long flag
            "rm  -rf  ~",          // extra whitespace
            "sudo rm -rf /",       // privilege wrapper
            "echo ok && rm -rf ~", // chained command
            "true; rm -r $HOME/x", // semicolon chain
            "RM -RF ~",            // case
        ] {
            assert!(
                reject_dangerous_command(cmd).is_err(),
                "should reject: {cmd}"
            );
        }
    }

    #[test]
    fn allows_legitimate_rm_targets() {
        for cmd in [
            "rm -rf target",
            "rm -rf ./node_modules",
            "rm -rf /tmp/future-build-cache",
            "rm -rf /Users/alice/project/target",
            "rm -f /tmp/stale.lock",
            "rm file.txt",
            "rmdir /tmp/empty-dir",
            "echo \"rm -rf ~\"", // quoted text is not a command
            "echo 'rm -rf /'",
        ] {
            assert!(reject_dangerous_command(cmd).is_ok(), "should allow: {cmd}");
        }
    }

    #[test]
    fn rejects_fork_bomb_patterns() {
        assert!(reject_dangerous_command(":(){ :|:& };:").is_err());
        assert!(reject_dangerous_command("while true; do dd if=/dev/zero; done").is_err());
        assert!(reject_dangerous_command("echo hello world").is_ok());
    }

    #[tokio::test]
    async fn scoped_workspace_writes_inside_workspace() {
        let workspace = test_path("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace_string = workspace.to_string_lossy().to_string();
        let inside = workspace.join("poem.txt");

        let written_path =
            with_workspace_scope(workspace_string.clone(), "all".to_string(), async {
                run_write(&inside.to_string_lossy(), "inside workspace").await
            })
            .await
            .unwrap();

        assert_eq!(written_path, inside);
        assert_eq!(
            std::fs::read_to_string(&inside).unwrap(),
            "inside workspace"
        );
    }

    /// A path outside every writable root (workspace, tmp). Never created.
    fn outside_root_path(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        dirs::home_dir()
            .unwrap()
            .join(format!("futureos-tools-test-{name}-{stamp}"))
            .join("outside.txt")
    }

    /// A tool scope with the sandbox ENABLED (rules active), OS wrapping off so
    /// only the application-layer boundary check is exercised. Mirrors GUI.
    fn active_policy_scope(workspace: &Path) -> ScopeOptions {
        let mut sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            workspace.to_string_lossy().as_ref(),
        );
        sandbox.set_backend_available_for_test(false);
        ScopeOptions {
            workspace: workspace.to_string_lossy().to_string(),
            permission_level: "workspace".to_string(),
            interrupt_flag: Arc::new(AtomicBool::new(false)),
            sandbox: Arc::new(sandbox),
            escalation: None,
            on_sandboxed: None,
        }
    }

    #[tokio::test]
    async fn enabled_scope_rejects_unapproved_absolute_outside_write() {
        let workspace = test_path("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let outside = outside_root_path("reject");
        let outside_string = outside.to_string_lossy().to_string();

        let result = with_tool_scope(active_policy_scope(&workspace), async {
            run_write(&outside_string, "no").await
        })
        .await;

        assert!(result.is_err());
        assert!(!outside.exists());
    }

    #[tokio::test]
    async fn disabled_scope_is_fully_open() {
        // Non-GUI sessions (no policy) run fully open: even an outside write
        // succeeds (v2 decision — the sandbox is dormant unless GUI enables it).
        let workspace = test_path("ws-disabled");
        std::fs::create_dir_all(&workspace).unwrap();
        let tmp_target = test_path("open-write.txt");

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "workspace".to_string(),
            async { run_write(&tmp_target.to_string_lossy(), "ok").await },
        )
        .await;

        assert!(
            result.is_ok(),
            "disabled scope should allow any write: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&tmp_target).unwrap(), "ok");
    }

    #[tokio::test]
    async fn active_policy_scope_allows_temp_dir_writes() {
        // With an active sandbox policy (GUI opt-in), temp dirs are writable
        // roots (docs/internals/desktop/SANDBOX/COMMON.md).
        let workspace = test_path("ws-tmp");
        std::fs::create_dir_all(&workspace).unwrap();
        let tmp_target = test_path("tmp-write.txt");

        let result = with_tool_scope(active_policy_scope(&workspace), async {
            run_write(&tmp_target.to_string_lossy(), "tmp ok").await
        })
        .await;

        assert!(
            result.is_ok(),
            "temp-dir write should be allowed under an active policy: {result:?}"
        );
        assert_eq!(std::fs::read_to_string(&tmp_target).unwrap(), "tmp ok");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn scoped_workspace_rejects_symlink_escape() {
        // A symlink inside the workspace pointing outside must not be treated
        // as an inside-workspace write (§3.5 rule 3).
        let workspace = test_path("ws-symlink");
        std::fs::create_dir_all(&workspace).unwrap();
        let outside_dir = dirs::home_dir()
            .unwrap()
            .join(format!("futureos-symlink-escape-{}", std::process::id()));
        // Target dir does not need to exist for the boundary check to resolve.
        let link = workspace.join("escape");
        std::os::unix::fs::symlink(&outside_dir, &link).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        let target = link.join("file.txt");

        let result = with_tool_scope(active_policy_scope(&workspace), async {
            run_write(&target.to_string_lossy(), "no").await
        })
        .await;

        std::fs::remove_dir_all(&outside_dir).ok();
        assert!(result.is_err(), "symlink escape should be rejected");
    }

    /// Scope with a sandbox forced "available" and a mock escalation requester
    /// that records calls and returns a fixed decision.
    fn escalation_scope(
        workspace: &Path,
        available: bool,
        decision: EscalationDecision,
        calls: Arc<Mutex<Vec<EscalationRequest>>>,
    ) -> ScopeOptions {
        let mut sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            workspace.to_string_lossy().as_ref(),
        );
        sandbox.set_backend_available_for_test(available);
        let requester: EscalationRequester = Arc::new(move |request: &EscalationRequest| {
            calls.lock().push(request.clone());
            decision.clone()
        });
        ScopeOptions {
            workspace: workspace.to_string_lossy().to_string(),
            permission_level: "workspace".to_string(),
            interrupt_flag: Arc::new(AtomicBool::new(false)),
            sandbox: Arc::new(sandbox),
            escalation: Some(requester),
            on_sandboxed: None,
        }
    }

    #[tokio::test]
    async fn escalated_shell_denied_returns_error_without_running() {
        let workspace = test_path("escalate-denied");
        std::fs::create_dir_all(&workspace).unwrap();
        let marker = workspace.join("ran.marker");
        let calls = Arc::new(Mutex::new(vec![]));

        let result = with_tool_scope(
            escalation_scope(
                &workspace,
                true,
                EscalationDecision::Denied("not needed".to_string()),
                calls.clone(),
            ),
            async {
                run_shell(
                    &format!("touch {}", marker.to_string_lossy()),
                    30,
                    true,
                    "test needs it",
                )
                .await
            },
        )
        .await;

        assert!(result.is_err(), "denied escalation should error");
        assert!(!marker.exists(), "command must not run when denied");
        let recorded = calls.lock();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].justification, "test needs it");
        assert_eq!(
            recorded[0].trigger,
            crate::sandbox::EscalationTrigger::ModelRequest
        );
    }

    #[tokio::test]
    async fn escalated_shell_approved_runs_unsandboxed() {
        let workspace = test_path("escalate-approved");
        std::fs::create_dir_all(&workspace).unwrap();
        let calls = Arc::new(Mutex::new(vec![]));

        let result = with_tool_scope(
            escalation_scope(
                &workspace,
                true,
                EscalationDecision::Approved,
                calls.clone(),
            ),
            async { run_shell("echo escalated-ok", 30, true, "why").await },
        )
        .await;

        assert!(result.unwrap().contains("escalated-ok"));
        assert_eq!(calls.lock().len(), 1);
    }

    #[tokio::test]
    async fn escalated_flag_is_ignored_when_sandbox_unavailable() {
        // Degraded mode: pre-execution approval already covered this command;
        // honoring `escalated` would double-prompt the user.
        let workspace = test_path("escalate-degraded");
        std::fs::create_dir_all(&workspace).unwrap();
        let calls = Arc::new(Mutex::new(vec![]));

        let result = with_tool_scope(
            escalation_scope(
                &workspace,
                false,
                EscalationDecision::Denied("should never be asked".to_string()),
                calls.clone(),
            ),
            async { run_shell("echo degraded-ok", 30, true, "why").await },
        )
        .await;

        assert!(result.unwrap().contains("degraded-ok"));
        assert!(
            calls.lock().is_empty(),
            "escalation must not be raised in degraded mode"
        );
    }

    #[tokio::test]
    async fn enabled_scope_denies_unapproved_workspace_secret_write() {
        // `.env` inside the workspace is a built-in ask; a direct write that
        // never went through approval is rejected by ensure_workspace_access.
        let workspace = test_path("ws-secret");
        std::fs::create_dir_all(&workspace).unwrap();
        let env_file = workspace.join(".env");

        let result = with_tool_scope(active_policy_scope(&workspace), async {
            run_write(&env_file.to_string_lossy(), "SECRET=1").await
        })
        .await;

        assert!(result.is_err(), "unapproved .env write should be rejected");
        assert!(!env_file.exists());
    }

    #[tokio::test]
    async fn run_shell_abort_interrupt() {
        let workspace = test_path("abort-test");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace_string = workspace.to_string_lossy().to_string();
        let interrupt_flag = Arc::new(AtomicBool::new(false));

        let flag_clone = interrupt_flag.clone();
        let shell_task = tokio::spawn(async move {
            with_workspace_scope_with_interrupt(
                workspace_string,
                "all".to_string(),
                flag_clone,
                async { run_shell("sleep 30", 60, false, "").await },
            )
            .await
        });

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        interrupt_flag.store(true, Ordering::SeqCst);

        let result = shell_task.await.unwrap();
        assert!(
            result.is_err(),
            "run_shell should return Err when interrupted"
        );
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("interrupted") || err.contains("Interrupted") || err.contains("abort"),
            "Error message should mention interruption: got '{err}'"
        );
    }

    // Aborting a shell command must kill its whole process group, not just the shell.
    // The command backgrounds a `sleep` that writes a marker file after it wakes;
    // if the grandchild survived the abort, the marker would appear.
    #[cfg(unix)]
    #[tokio::test]
    async fn run_shell_abort_kills_grandchildren() {
        let workspace = test_path("abort-grandchild");
        std::fs::create_dir_all(&workspace).unwrap();
        let workspace_string = workspace.to_string_lossy().to_string();
        let marker = workspace.join("survived.marker");
        let marker_string = marker.to_string_lossy().to_string();
        let interrupt_flag = Arc::new(AtomicBool::new(false));

        // `sh -c 'sleep 2; touch MARKER' &` — a grandchild that outlives the shell's
        // own exit unless the process group is killed.
        let command = format!("sh -c 'sleep 2; touch {marker_string}' & wait");
        let flag_clone = interrupt_flag.clone();
        let shell_task = tokio::spawn(async move {
            with_workspace_scope_with_interrupt(
                workspace_string,
                "all".to_string(),
                flag_clone,
                async move { run_shell(&command, 60, false, "").await },
            )
            .await
        });

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        interrupt_flag.store(true, Ordering::SeqCst);
        let result = shell_task.await.unwrap();
        assert!(
            result.is_err(),
            "run_shell should return Err when interrupted"
        );

        // Wait past the grandchild's sleep; if the group was killed, no marker.
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        assert!(
            !marker.exists(),
            "grandchild process survived abort and wrote the marker file"
        );
    }

    // ─── parse_result_failure ──────────────────────────────────────────────

    #[test]
    fn parse_result_failure_extracts_exit_code() {
        assert_eq!(
            parse_result_failure("some output\n[exit: 1]"),
            (1, "some output\n[exit: 1]".to_string())
        );
        assert_eq!(
            parse_result_failure("[exit: 0]"),
            (0, "[exit: 0]".to_string())
        );
        assert_eq!(
            parse_result_failure("no exit code here"),
            (0, "no exit code here".to_string())
        );
        // Long output gets tail-truncated
        let long = "a".repeat(5000) + "\n[exit: 5]";
        let (code, tail) = parse_result_failure(&long);
        assert_eq!(code, 5);
        assert!(tail.len() <= 2100);
        assert!(tail.contains("[exit: 5]"));
    }

    #[test]
    fn failure_tail_stays_bounded_at_multibyte_boundaries() {
        let output = "中".repeat(3_000) + "\nError: EPERM: 本地化错误\n[exit: 1]";
        let (exit, tail) = parse_result_failure(&output);
        assert_eq!(exit, 1);
        assert!(tail.len() <= 2_000);
        assert!(tail.contains("EPERM"));
        assert!(tail.ends_with("[exit: 1]"));
    }

    // ─── tool_end_semantics ────────────────────────────────────────────────

    #[test]
    fn tool_end_semantics_shell_exit_code_and_soft_fail() {
        // Non-zero exit of a plain grep is a normal signal, not a failure.
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "grep -r pattern src"}),
            "no matches\n[exit: 1]",
        );
        assert_eq!(semantics.exit_code, Some(1));
        assert_eq!(semantics.is_soft_fail, Some(true));

        // A pipeline makes the exit code ambiguous — no soft-fail conclusion.
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "grep -r pattern src | head"}),
            "[exit: 1]",
        );
        assert_eq!(semantics.exit_code, Some(1));
        assert_eq!(semantics.is_soft_fail, None);

        // Real failure keeps its code, no soft-fail.
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "cargo build"}),
            "error[E0308]: mismatched types\n[exit: 101]",
        );
        assert_eq!(semantics.exit_code, Some(101));
        assert_eq!(semantics.is_soft_fail, None);

        // Exit 2 from grep is a real error (only exit 1 is "no match").
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "grep -r pattern src"}),
            "grep: src: Permission denied\n[exit: 2]",
        );
        assert_eq!(semantics.exit_code, Some(2));
        assert_eq!(semantics.is_soft_fail, None);

        // Exit 0 carries the code but no failure semantics.
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "ls"}),
            "file.txt\n[exit: 0]",
        );
        assert_eq!(semantics.exit_code, Some(0));
        assert_eq!(semantics.is_soft_fail, None);

        // Killed by a signal: no numeric code, no semantics.
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "sleep 99"}),
            "[exit: signal]",
        );
        assert_eq!(semantics, ToolEndSemantics::default());

        // Windows: findstr is the grep analogue; `.exe` suffix and case
        // tolerated.
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "C:\\Bin\\FINDSTR.exe pattern file"}),
            "[exit: 1]",
        );
        assert_eq!(semantics.is_soft_fail, Some(true));

        // Args may arrive as a JSON-encoded string (the agent's wire shape).
        let semantics = tool_end_semantics(
            "shell",
            &serde_json::Value::String(r#"{"command":"diff a b"}"#.to_string()),
            "1c1\n[exit: 1]",
        );
        assert_eq!(semantics.is_soft_fail, Some(true));
    }

    // ─── outcome_is_error ──────────────────────────────────────────────────

    #[test]
    fn tool_outcome_is_error_records_real_failures_and_soft_fails() {
        // An agent-side error is a failure even without an exit code.
        assert!(outcome_is_error(
            Some("file not found"),
            &ToolEndSemantics::default()
        ));

        // Bare grep exiting 1 is its normal no-match signal, not a failure.
        let grep = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "grep -r pattern src"}),
            "no matches\n[exit: 1]",
        );
        assert!(!outcome_is_error(None, &grep));

        // Exit 2 from grep is a real error (only exit 1 is "no match").
        let grep_denied = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "grep -r pattern src"}),
            "grep: src: Permission denied\n[exit: 2]",
        );
        assert!(outcome_is_error(None, &grep_denied));

        // A pipeline removes the soft-fail reading: exit 1 is a failure.
        let piped = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "grep -r pattern src | head"}),
            "[exit: 1]",
        );
        assert!(outcome_is_error(None, &piped));

        // Any other non-zero exit is a failure.
        let build = tool_end_semantics(
            "shell",
            &serde_json::json!({"command": "cargo build"}),
            "error[E0308]: mismatched types\n[exit: 101]",
        );
        assert!(outcome_is_error(None, &build));

        // Success, non-shell tools without an error, and signal-killed runs
        // carry no failure verdict.
        let ok = tool_end_semantics("shell", &serde_json::json!({"command": "ls"}), "[exit: 0]");
        assert!(!outcome_is_error(None, &ok));
        assert!(!outcome_is_error(None, &ToolEndSemantics::default()));
    }

    #[test]
    fn tool_end_semantics_target_path_for_write_and_edit() {
        let semantics = tool_end_semantics(
            "write",
            &serde_json::json!({"path": "/ws/report.md", "content": "..."}),
            "Written to /ws/report.md",
        );
        assert_eq!(semantics.target_path.as_deref(), Some("/ws/report.md"));

        // String-encoded args work too.
        let semantics = tool_end_semantics(
            "edit",
            &serde_json::Value::String(r#"{"path":"C:\\ws\\main.rs"}"#.to_string()),
            "Edited C:\\ws\\main.rs",
        );
        assert_eq!(semantics.target_path.as_deref(), Some("C:\\ws\\main.rs"));

        // Other tools report nothing structured.
        let semantics = tool_end_semantics(
            "read",
            &serde_json::json!({"path": "/ws/main.rs"}),
            "fn main() {}",
        );
        assert_eq!(semantics, ToolEndSemantics::default());
    }

    // ─── shell_segments ────────────────────────────────────────────────────

    #[test]
    fn shell_segments_splits_pipes() {
        let segments = shell_segments("echo hello | grep h");
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0], vec!["echo", "hello"]);
        assert_eq!(segments[1], vec!["grep", "h"]);
    }

    #[test]
    fn shell_segments_single_command() {
        let segments = shell_segments("echo hello world");
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0], vec!["echo", "hello", "world"]);
    }

    // ─── human_size ────────────────────────────────────────────────────────

    #[test]
    fn human_size_formats_correctly() {
        assert_eq!(human_size(0), "0B");
        assert_eq!(human_size(500), "500B");
        assert_eq!(human_size(1024), "1KB");
        assert_eq!(human_size(1536), "1KB");
        assert_eq!(human_size(2048), "2KB");
        assert_eq!(human_size(1048576), "1.0MB");
        assert_eq!(human_size(1572864), "1.5MB");
    }

    // ─── format_shell_output ───────────────────────────────────────────────

    #[test]
    fn format_shell_output_includes_exit_code() {
        let output = format_shell_output("hello world", 11, 0);
        assert!(output.contains("hello world"));
        assert!(output.contains("[exit: 0]"));
    }

    #[test]
    fn format_shell_output_signal_exit() {
        let output = format_shell_output("killed", 6, -1);
        assert!(output.contains("[exit: signal]"));
    }

    /// Truncation keeps the *last* `MAX_KEEP` bytes, the boundary is `>` (not
    /// `>=`), and a cut that would land inside a multi-byte character is
    /// pushed to the next char boundary instead of panicking or emitting a
    /// replacement character. (`human_size` floors, so the 500 000-byte keep
    /// window is reported as "488KB".)
    #[test]
    fn format_shell_output_truncates_at_the_max_keep_boundary() {
        const MAX_KEEP: usize = 500_000;

        // Exactly at the limit: shown in full, no header, verbatim body.
        let exact = "a".repeat(MAX_KEEP);
        let shown = format_shell_output(&exact, exact.len(), 0);
        assert!(!shown.contains("truncated"));
        assert_eq!(shown, format!("{exact}\n[exit: 0]"));

        // One byte over: the head byte is dropped, everything else survives.
        let over = format!("0{}", "a".repeat(MAX_KEEP));
        let shown = format_shell_output(&over, over.len(), 0);
        assert!(
            shown.starts_with("[output: 488KB total, showing last 488KB; 1B truncated]\n"),
            "{shown:.80}"
        );
        // The retained slice is exactly the last MAX_KEEP bytes — the leading
        // '0' sentinel is gone, not merely somewhere past the header.
        let body = shown.split_once('\n').expect("header line").1;
        assert_eq!(body, format!("{}\n[exit: 0]", "a".repeat(MAX_KEEP)));

        // The cut lands strictly inside the leading 2-byte 'é' (its byte range
        // is 0..2 and `raw.len() - MAX_KEEP == 1`), so the retained slice must
        // start at byte 2 — dropping the character whole, never half of it.
        let straddling = format!("é{}", "b".repeat(MAX_KEEP - 1));
        let shown = format_shell_output(&straddling, straddling.len(), 0);
        assert_eq!(
            shown,
            format!(
                "[output: 488KB total, showing last 488KB; 1B truncated]\n{}\n[exit: 0]",
                "b".repeat(MAX_KEEP - 1)
            ),
            "a straddled character must be dropped whole"
        );
        assert!(!shown.contains('\u{fffd}'), "no replacement character");
    }

    // ─── truncate_for_error ────────────────────────────────────────────────

    #[test]
    fn truncate_for_error_shortens() {
        assert_eq!(truncate_for_error("hello"), "hello");
        assert!(truncate_for_error("").is_empty());
        let long = "a".repeat(500);
        let truncated = truncate_for_error(&long);
        assert!(truncated.len() < 500);
        assert!(truncated.ends_with('…'));
    }

    // ─── make_tool / tool schemas ──────────────────────────────────────────

    #[test]
    fn shell_tool_has_correct_name() {
        let tool = shell_tool();
        assert_eq!(tool.def.function.name, "shell");
        assert!(tool.def.function.description.contains("command"));
    }

    #[test]
    fn read_tool_has_correct_name() {
        let tool = read_tool();
        assert_eq!(tool.def.function.name, "read");
    }

    #[test]
    fn write_tool_has_correct_name() {
        let tool = write_tool();
        assert_eq!(tool.def.function.name, "write");
    }

    #[test]
    fn edit_tool_has_correct_name() {
        let tool = edit_tool();
        assert_eq!(tool.def.function.name, "edit");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn make_tool_includes_guidelines() {
        let tool = make_tool(
            "test_tool",
            "A test tool",
            serde_json::json!({"type": "object"}),
            |_: serde_json::Value| Box::pin(async { Ok("ok".to_string()) }),
            vec!["guideline 1"],
        );
        assert_eq!(tool.def.function.name, "test_tool");
        assert_eq!(tool.guidelines.len(), 1);
        // Invoke the handler once: an never-called test closure leaves its
        // creation line uncovered.
        let output = (tool.handler)(serde_json::json!({})).await.unwrap();
        assert_eq!(output, "ok");
    }

    #[tokio::test]
    async fn run_read_returns_file_contents() {
        let workspace = test_path("read-ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("test.txt");
        std::fs::write(&file, "line1\nline2\nline3").unwrap();

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async { run_read("test.txt", None, None).await },
        )
        .await;

        assert!(result.is_ok());
        let content = result.unwrap();
        assert!(content.contains("line1"));
        assert!(content.contains("line3"));
    }

    #[tokio::test]
    async fn run_read_with_offset_and_limit() {
        let workspace = test_path("read-offset");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("test.txt");
        std::fs::write(&file, "line1\nline2\nline3\nline4\nline5").unwrap();

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async { run_read("test.txt", Some(2), Some(2)).await },
        )
        .await;

        assert!(result.is_ok());
        let content = result.unwrap();
        assert!(!content.contains("line1"));
        assert!(content.contains("line2"));
        assert!(content.contains("line3"));
        assert!(!content.contains("line4"));
    }

    #[tokio::test]
    async fn run_read_missing_file_errors() {
        let workspace = test_path("read-missing");
        std::fs::create_dir_all(&workspace).unwrap();

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async { run_read("nonexistent.txt", None, None).await },
        )
        .await;

        assert!(result.is_err());
    }

    /// A binary file is reported as one, with its size and where the text ends.
    /// Failing the call instead (the old behaviour) told the model nothing it
    /// could act on: it could not tell a wrong path from an unreadable one.
    #[tokio::test]
    async fn run_read_names_a_binary_file_instead_of_failing() {
        let workspace = test_path("read-binary");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("image.bin");
        // "ok" then a lone 0x8b byte: valid UTF-8 ends after two bytes.
        std::fs::write(&file, [b'o', b'k', 0x8b, 0x00, 0xff]).unwrap();

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async { run_read("image.bin", None, None).await },
        )
        .await;

        let content = result.expect("a binary file is a result, not a failure");
        assert!(content.contains("binary file"), "{content}");
        assert!(content.contains("view_image"), "{content}");
        assert!(content.contains("5 bytes"), "{content}");
        assert!(content.contains("offset 2"), "{content}");
    }

    #[tokio::test]
    async fn approve_outside_path_adds_to_approved_list() {
        let approved = crate::sandbox::paths::canonicalize_lenient(
            &std::env::temp_dir().join("futureos-cov100-approved-outside.txt"),
        );
        let approved_str = approved.to_string_lossy().to_string();

        // Outside any tool scope there is no list to record into (the
        // `try_with` + `unwrap_or(false)` arm): the call must stay a no-op
        // instead of panicking or leaking into a later scope.
        approve_outside_path(&approved_str);
        assert!(
            !is_approved_outside_path(&approved),
            "a path approved with no active scope must not be visible to a later one"
        );

        let workspace = std::env::temp_dir().to_string_lossy().to_string();
        let sandbox = Arc::new(ResolvedSandbox::disabled(&workspace));
        let never_approved = std::env::temp_dir().join("futureos-cov100-never-approved.txt");
        with_tool_scope(
            ScopeOptions {
                workspace,
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox,
                escalation: None,
                on_sandboxed: None,
            },
            async {
                // A fresh scope starts with nothing approved.
                assert!(!is_approved_outside_path(&approved));
                approve_outside_path(&approved_str);
                assert!(
                    is_approved_outside_path(&approved),
                    "approve_outside_path must record the path in the active scope"
                );
                // Approval is per path, not a blanket "anything goes".
                assert!(!is_approved_outside_path(&never_approved));

                // The stored path is normalized, so a `..`-spelled spelling of
                // the same file is matched by its plain spelling afterwards.
                let normalized = crate::sandbox::paths::canonicalize_lenient(
                    &std::env::temp_dir().join("futureos-cov100-dotted.txt"),
                );
                let dotted = std::env::temp_dir()
                    .join("cov100-sub")
                    .join("..")
                    .join("futureos-cov100-dotted.txt");
                assert!(!is_approved_outside_path(&normalized));
                approve_outside_path(&dotted.to_string_lossy());
                assert!(
                    is_approved_outside_path(&normalized),
                    "approve_outside_path must store the normalized path, not the raw spelling"
                );
            },
        )
        .await;
    }

    #[test]
    fn shell_schema_is_valid() {
        let schema = shell_schema();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["command"].is_object());
        assert!(schema["properties"]["additional_permissions"].is_object());
        assert_eq!(
            schema["properties"]["additional_permissions"]["properties"]
                .get("read")
                .is_some(),
            !cfg!(windows)
        );
        assert!(schema["properties"]["escalated"].is_object());
        assert!(schema["properties"]["justification"].is_object());
    }

    #[test]
    fn read_schema_is_valid() {
        let schema = read_schema();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["path"].is_object());
    }

    #[test]
    fn write_schema_is_valid() {
        let schema = write_schema();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["path"].is_object());
    }

    #[test]
    fn edit_schema_is_valid() {
        let schema = edit_schema();
        assert_eq!(schema["type"], "object");
    }

    #[tokio::test]
    async fn shell_handler_executes_command() {
        let workspace = test_path("shell-hdl");
        std::fs::create_dir_all(&workspace).unwrap();
        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async { shell_handler(serde_json::json!({"command": "echo handler-works"})).await },
        )
        .await;
        assert!(result.is_ok());
        assert!(result.unwrap().contains("handler-works"));
    }

    #[tokio::test]
    async fn read_handler_reads_file() {
        let workspace = test_path("read-hdl");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("data.txt");
        std::fs::write(&file, "file contents").unwrap();

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async { read_handler(serde_json::json!({"path": "data.txt"})).await },
        )
        .await;
        assert!(result.is_ok());
        assert!(result.unwrap().contains("file contents"));
    }

    #[tokio::test]
    async fn write_handler_writes_file() {
        let workspace = test_path("write-hdl");
        std::fs::create_dir_all(&workspace).unwrap();

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async {
                write_handler(serde_json::json!({
                    "path": "output.txt",
                    "content": "written content"
                }))
                .await
            },
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(
            std::fs::read_to_string(workspace.join("output.txt")).unwrap(),
            "written content"
        );
    }

    #[tokio::test]
    async fn edit_matches_read_crlf_view_and_requires_a_unique_match() {
        let workspace = tempfile::tempdir().unwrap();
        let file = workspace.path().join("edit.txt");
        std::fs::write(&file, "alpha\r\nbeta\r\nalpha\r\nbeta\r\n").unwrap();
        with_workspace_scope(
            workspace.path().to_string_lossy().into_owned(),
            "all".into(),
            async {
                let read = run_read("edit.txt", None, None).await.unwrap();
                assert!(read.contains("alpha\nbeta"));
                let error = edit_handler(serde_json::json!({"path":"edit.txt", "oldText":"alpha\nbeta", "newText":"one\ntwo"}))
                .await.unwrap_err().to_string();
                assert!(error.contains("2 matches"), "{error}");
                assert!(!file.exists() || std::fs::read_to_string(&file).unwrap() == "alpha\r\nbeta\r\nalpha\r\nbeta\r\n");
                edit_handler(serde_json::json!({"path":"edit.txt", "oldText":"alpha\nbeta", "newText":"one\ntwo", "replaceAll":true}))
                .await.unwrap();
            },
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            "one\r\ntwo\r\none\r\ntwo\r\n"
        );
    }

    /// The replacement's lines should preserve the endings of the region lines they keep.
    #[test]
    fn region_endings_follow_the_matching_lines_not_the_whole_file() {
        assert_eq!(
            with_region_endings("old\r\nold\n", "new\nold", "\n"),
            "new\r\nold"
        );
        assert_eq!(
            with_region_endings("a\r\nb\n", "a\nNEW\nb", "\n"),
            "a\r\nNEW\nb"
        );
        assert_eq!(dominant_line_ending("a\r\nb\n", "\n"), "\n");
        assert_eq!(dominant_line_ending("a\r\nb", "\n"), "\r\n");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn edit_rejects_ambiguous_matches_and_preserves_each_regions_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mixed.txt");
        let original = "A: flag=0\r\nB: flag=0\r\nmiddle\nend\r\n";
        std::fs::write(&file, original).unwrap();
        with_workspace_scope(dir.path().to_string_lossy().into_owned(), "all".into(), async {
            let error = edit_handler(serde_json::json!({"path": "mixed.txt", "oldText": "flag=0", "newText": "flag=1"}))
                .await.unwrap_err().to_string();
            assert!(error.contains("2 matches") && error.contains("replaceAll"), "{error}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
            edit_handler(serde_json::json!({"path": "mixed.txt", "oldText": "flag=0", "newText": "flag=1", "replaceAll": true}))
                .await.unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "A: flag=1\r\nB: flag=1\r\nmiddle\nend\r\n");
            // An LF read view can span CRLF and LF regions; unchanged context keeps each ending.
            edit_handler(serde_json::json!({"path": "mixed.txt", "oldText": "middle\nend", "newText": "middle\nEND"}))
                .await.unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "A: flag=1\r\nB: flag=1\r\nmiddle\nEND\r\n");
            // A partial replacement adopts its matched region's LF, not the file's CRLF.
            edit_handler(serde_json::json!({"path": "mixed.txt", "oldText": "middle\nEND", "newText": "MIDDLE\nEND"}))
                .await.unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "A: flag=1\r\nB: flag=1\r\nMIDDLE\nEND\r\n");
            // A failed batch leaves the file byte-for-byte unchanged, including an ambiguous item.
            let before = std::fs::read_to_string(&file).unwrap();
            let error = edit_handler(serde_json::json!({"path": "mixed.txt", "edits": [
                {"oldText": "MIDDLE", "newText": "changed"},
                {"oldText": "flag=1", "newText": "z"}
            ]})).await.unwrap_err().to_string();
            assert!(error.contains("1 of 2") && error.contains("2 matches"), "{error}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        }).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_edits_do_not_lose_each_others_changes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("race.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();
        let edits = (0..10).map(|_| {
            let ws = dir.path().to_string_lossy().into_owned();
            with_workspace_scope(ws, "all".into(), async {
                edit_handler(
                    serde_json::json!({"path": "race.txt", "oldText": "one", "newText": "ONE"}),
                )
                .await
                .ok();
                edit_handler(
                    serde_json::json!({"path": "race.txt", "oldText": "two", "newText": "TWO"}),
                )
                .await
                .ok();
            })
        });
        futures::future::join_all(edits).await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "ONE\nTWO\n");
    }

    #[tokio::test]
    async fn edit_handler_edits_file() {
        let workspace = test_path("edit-hdl");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("edit.txt");
        std::fs::write(&file, "before text").unwrap();

        let result = with_workspace_scope(
            workspace.to_string_lossy().to_string(),
            "all".to_string(),
            async {
                edit_handler(serde_json::json!({
                    "path": "edit.txt",
                    "oldText": "before",
                    "newText": "after"
                }))
                .await
            },
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "after text");
    }

    // ─── coding_tools / all_tools ──────────────────────────────────────────

    #[test]
    fn coding_tools_includes_four_tools() {
        let tools = coding_tools();
        assert_eq!(tools.len(), 4);
        let names: Vec<&str> = tools.iter().map(|t| t.def.function.name.as_str()).collect();
        assert!(names.contains(&"shell"));
        assert!(names.contains(&"read"));
        assert!(names.contains(&"write"));
        assert!(names.contains(&"edit"));
    }

    #[test]
    fn all_tools_equals_coding_tools() {
        let coding = coding_tools();
        let all = all_tools();
        assert_eq!(coding.len(), all.len());
    }

    #[test]
    fn computer_tools_only_appear_when_gated_on() {
        let off: Vec<_> = coding_tools_with(false)
            .iter()
            .map(|tool| tool.def.function.name.clone())
            .collect();
        let baseline: Vec<_> = coding_tools()
            .iter()
            .map(|tool| tool.def.function.name.clone())
            .collect();
        assert_eq!(off, baseline);

        let on = coding_tools_with(true);
        assert_eq!(on.len(), baseline.len() + 2);
        let computer = on
            .iter()
            .find(|tool| tool.def.function.name == "computer")
            .expect("computer tool present");
        let action = &computer.def.function.parameters["properties"]["action"];
        assert!(action["enum"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "screenshot"));
        assert!(computer.def.function.parameters["properties"]
            .get("w")
            .is_some());
        let run_code = on
            .iter()
            .find(|tool| tool.def.function.name == "computer_run_code")
            .expect("computer_run_code tool present");
        assert_eq!(
            run_code.def.function.parameters["properties"]["code"]["type"],
            "string"
        );
        assert_eq!(
            run_code.def.function.parameters["properties"]["codeFile"]["type"],
            "string"
        );
        assert_eq!(all_tools_with(false).len(), all_tools().len());
        assert_eq!(all_tools_with(true).len(), all_tools().len() + 2);
        assert!(!coding_tools_for(false, false)
            .iter()
            .any(|t| t.def.function.name == "view_image"));
        assert!(coding_tools_for(false, true)
            .iter()
            .any(|t| t.def.function.name == "view_image"));
        assert_eq!(coding_tools_for(false, true).len(), baseline.len() + 1);
        assert!(all_tools_for(false, true)
            .iter()
            .any(|t| t.def.function.name == "view_image"));
    }

    // ── coverage batch: shell timeouts, truncation, edit/write errors ──────

    #[tokio::test(flavor = "current_thread")]
    async fn shell_timeout_kills_process_and_reports_partial_output() {
        // Both platforms drain and report the partial output of a killed run;
        // they differ in the return shape. Unix reports a timeout error;
        // Windows returns the killed run's output with an `[exit: signal]`
        // footer (see `windows_shell_reports_exit_status_and_timeout_kills_descendants`).
        //
        // The deadline is 10s against a 30s sleep: a 1s deadline measured how
        // fast a loaded CI box can spawn PowerShell, not the kill-and-drain
        // behaviour under test (it failed when the suite ran at full
        // parallelism next to other work).
        #[cfg(unix)]
        {
            let result = run_shell("echo partial-out; sleep 30", 10, false, "").await;
            let error = result.unwrap_err().to_string();
            assert!(error.contains("timed out"), "{error}");
            assert!(error.contains("partial-out"), "{error}");
        }
        #[cfg(windows)]
        {
            let result = run_shell(
                "Write-Output partial-out; Start-Sleep -Seconds 30",
                10,
                false,
                "",
            )
            .await
            .unwrap();
            assert!(result.contains("partial-out"), "{result}");
            assert!(result.contains("[exit: signal]"), "{result}");
        }

        // No output at all → the shorter error form.
        #[cfg(unix)]
        let silent = run_shell("sleep 30", 10, false, "").await;
        #[cfg(windows)]
        let silent = run_shell("Start-Sleep -Seconds 30", 10, false, "").await;
        let error = silent.unwrap_err().to_string();
        assert!(error.contains("no output captured"), "{error}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn shell_output_is_truncated_beyond_max_keep() {
        // Output ≈ 0.6 MB > MAX_KEEP (500 KB); the tail marker is what the
        // kept slice must still carry.
        //
        // Windows emits the payload as ONE expression (`'y' * 600000`) rather
        // than a 40 000-line `cmd /c for` loop: under a loaded parallel suite
        // the loop could still be running when the command deadline hit, and
        // the deadline arm returns the partial output with no truncation
        // header — which made this assertion flaky on a busy machine. A single
        // string allocation makes the amount produced independent of machine
        // load, so the test measures truncation, not CPU contention.
        // Both platforms emit a HEAD marker first and a TAIL marker last, so the two
        // assertions below prove WHICH END survived without depending on the payload's
        // characters. (The previous form counted 'y' bytes, which only exist in the
        // PowerShell payload -- the unix command produces digits, so the assertion could
        // never hold on Linux. CI caught it; only a Windows build could not.)
        #[cfg(unix)]
        let command = "echo HEAD-MARKER; seq 1 120000; echo TAIL-MARKER";
        #[cfg(windows)]
        let command = "'HEAD-MARKER' + ('y' * 600000) + 'TAIL-MARKER'";
        let result = run_shell(command, 120, false, "").await.unwrap();
        assert!(result.contains("truncated"), "{result:.200}");
        assert!(result.contains("TAIL-MARKER"), "tail kept: {result:.200}");
        assert!(
            !result.contains("HEAD-MARKER"),
            "the head must be dropped, but it survived: {result:.200}"
        );
        // Sanity bound on top of the marker evidence: the retained slice is the last
        // MAX_KEEP (500_000) bytes, so the body must be close to that. It also has to be
        // smaller than the full payload (600_024+ bytes on unix, 600_024 on Windows),
        // which independently confirms the head was removed. Both bounds read the
        // length once into a binding, so the numbers in the messages are the ones the
        // assertions compared rather than a re-evaluation guarded by the panic arm.
        let kept = result.len();
        assert!(kept >= 490_000, "kept too little: {kept} bytes kept");
        assert!(kept < 600_000, "head not dropped: {kept} bytes kept");
    }

    #[test]
    fn soft_fail_command_detection() {
        assert!(!is_soft_fail_command(""));
        assert!(!is_soft_fail_command("grep foo | head"));
        assert!(is_soft_fail_command("grep foo file.txt"));
        assert!(is_soft_fail_command("diff a b"));
    }

    #[test]
    fn dangerous_command_rejection_tolerates_empty_segments() {
        // Trailing operator → empty final segment takes the continue arm.
        assert!(reject_dangerous_command("ls && ").is_ok());
        assert!(reject_dangerous_command("echo hi").is_ok());
        assert!(reject_dangerous_command("rm -rf ~").is_err());
        assert!(reject_dangerous_command("sudo rm -rf ~").is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn edit_handler_reports_missing_and_unmatched_edits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("edit-me.txt");
        std::fs::write(&file, "hello world").unwrap();

        // Missing parameters entirely.
        let result = edit_handler(serde_json::json!({
            "path": file.to_string_lossy()
        }))
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("missing required parameters"));

        // oldText not present in the file.
        let result = edit_handler(serde_json::json!({
            "path": file.to_string_lossy(),
            "oldText": "not there",
            "newText": "x"
        }))
        .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("could not find the text to replace"));

        // Batch edits: one applies, one doesn't → aggregated error.
        let result = edit_handler(serde_json::json!({
            "path": file.to_string_lossy(),
            "edits": [
                {"oldText": "hello", "newText": "goodbye"},
                {"oldText": "missing", "newText": "x"}
            ]
        }))
        .await;
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("1 of 2 edit(s) could not be applied"),
            "{error}"
        );
        assert!(error.contains("missing"), "{error}");

        // All batch edits apply.
        let result = edit_handler(serde_json::json!({
            "path": file.to_string_lossy(),
            "edits": [
                {"oldText": "hello", "newText": "goodbye"},
                {"oldText": "world", "newText": "there"}
            ]
        }))
        .await;
        assert!(result.is_ok());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "goodbye there");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn write_handler_creates_missing_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b/c/deep.txt");
        let result = write_handler(serde_json::json!({
            "path": file.to_string_lossy(),
            "content": "deep"
        }))
        .await;
        assert!(result.is_ok());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "deep");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn shell_escalated_prequest_approval_paths() {
        let ws = std::env::temp_dir().join(format!("futureos-esc-{}", crate::utils::generate_id()));
        std::fs::create_dir_all(&ws).unwrap();
        let sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            ws.to_string_lossy().as_ref(),
        );
        // Force availability so the wrap check holds on platforms without
        // sandbox-exec: the approved/denied legs exercise escalation LOGIC
        // (the approved re-run is unsandboxed), not the OS boundary. An
        // early-return guard would be a dead line where Seatbelt exists.
        let mut sandbox = sandbox;
        sandbox.set_backend_available_for_test(true);
        // Approved pre-execution escalation runs unsandboxed.
        let approve: crate::sandbox::EscalationRequester =
            Arc::new(|_request| crate::sandbox::EscalationDecision::Approved);
        let result = with_tool_scope(
            ScopeOptions {
                workspace: ws.to_string_lossy().to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox: Arc::new(sandbox),
                escalation: Some(approve),
                on_sandboxed: None,
            },
            run_shell("echo escalated-ok", 10, true, "because test"),
        )
        .await;
        assert!(result.unwrap().contains("escalated-ok"));

        // Denied escalation is an error, not a silent fallback.
        let sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            ws.to_string_lossy().as_ref(),
        );
        let mut sandbox = sandbox;
        sandbox.set_backend_available_for_test(true);
        let deny: crate::sandbox::EscalationRequester =
            Arc::new(|_request| crate::sandbox::EscalationDecision::Denied("no way".to_string()));
        let result = with_tool_scope(
            ScopeOptions {
                workspace: ws.to_string_lossy().to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox: Arc::new(sandbox),
                escalation: Some(deny),
                on_sandboxed: None,
            },
            run_shell("echo nope", 10, true, "because test"),
        )
        .await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("not approved: no way"), "{error}");
    }

    /// The two *interrupted* pre-execution decisions, which the approved and
    /// denied legs above do not reach: a cancelled or context-invalidated
    /// escalation must name its own end state and must not run the command.
    #[cfg(unix)]
    #[tokio::test(flavor = "current_thread")]
    async fn shell_escalation_records_cancelled_and_invalidated_end_states() {
        for (decision, status, needle) in [
            (
                crate::sandbox::EscalationDecision::Cancelled("user stopped it".to_string()),
                "cancelled",
                "Shell approval cancelled: user stopped it",
            ),
            (
                crate::sandbox::EscalationDecision::ContextInvalidated(
                    "the run was replaced".to_string(),
                ),
                "context_invalidated",
                "Shell approval context invalidated: the run was replaced",
            ),
        ] {
            let ws = std::env::temp_dir()
                .join(format!("futureos-esc-end-{}", crate::utils::generate_id()));
            std::fs::create_dir_all(&ws).unwrap();
            let mut sandbox = crate::sandbox::ResolvedSandbox::resolve(
                &crate::sandbox::SandboxPolicy {
                    tier: crate::sandbox::SandboxTier::Sandbox,
                    model_reviewer: false,
                },
                ws.to_string_lossy().as_ref(),
            );
            sandbox.set_backend_available_for_test(true);
            let requester: crate::sandbox::EscalationRequester =
                Arc::new(move |_request| decision.clone());
            let error = with_tool_scope(
                ScopeOptions {
                    workspace: ws.to_string_lossy().to_string(),
                    permission_level: "all".to_string(),
                    interrupt_flag: Arc::new(AtomicBool::new(false)),
                    sandbox: Arc::new(sandbox),
                    escalation: Some(requester),
                    on_sandboxed: None,
                },
                run_shell("echo never-runs", 10, true, "because test"),
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(error.contains(needle), "{status}: {error}");
            let _ = std::fs::remove_dir_all(ws);
        }
    }

    #[tokio::test]
    async fn suspected_denial_returns_original_failure_without_requesting_approval() {
        let workspace = test_path("on-request-denial");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let scope = escalation_scope(
            &workspace,
            true,
            EscalationDecision::Approved,
            calls.clone(),
        );
        let output = "Error: EPERM: operation not permitted, open '/outside/report'\n[exit: 1]";
        let result = sandbox_failure_result(&scope.sandbox, 10, output, ShellRetry::ClassifyOutput)
            .await
            .unwrap()
            .unwrap();
        assert!(result.contains(output));
        assert!(result.contains("was not replayed"));
        assert!(calls.lock().is_empty());
        for output in [
            "Permission denied\n[exit: 0]",
            "No such file\n[exit: 1]",
            "network error\n[exit: 6]",
        ] {
            assert!(
                sandbox_failure_result(&scope.sandbox, 10, output, ShellRetry::ClassifyOutput)
                    .await
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn linux_denial_diagnostics_never_execute_or_approve_a_command() {
        let ws = test_path("linux-on-request");
        std::fs::create_dir_all(&ws).unwrap();
        let mut sandbox = ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            &ws.to_string_lossy(),
        );
        sandbox.set_linux_backend_available_for_test();
        let output = "touch: Permission denied\n[exit: 1]";
        let result = sandbox_failure_result(&sandbox, 10, output, ShellRetry::ClassifyOutput)
            .await
            .unwrap()
            .unwrap();
        assert!(result.contains(output));
        assert!(
            sandbox_failure_result(&sandbox, 10, output, ShellRetry::Blocked)
                .await
                .is_none()
        );
        let _ = std::fs::remove_dir_all(ws);
    }

    // ─── coverage batch 14: residual shell/sandbox arms ────────────────────

    #[test]
    fn reject_dangerous_command_skips_bare_privilege_wrapper() {
        // A segment that is ONLY the privilege wrapper strips to no tokens;
        // the segment is skipped rather than flagged.
        assert!(reject_dangerous_command("sudo").is_ok());
        assert!(reject_dangerous_command("doas").is_ok());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn write_handler_rule_file_deny_surfaces_error() {
        let ws =
            std::env::temp_dir().join(format!("futureos-deny-{}", crate::utils::generate_id()));
        std::fs::create_dir_all(&ws).unwrap();
        let sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Manual,
                model_reviewer: false,
            },
            ws.to_string_lossy().as_ref(),
        );
        // The layer-0 builtin denies writes to the approval rule file.
        let rule_file = ws.join(".future/approval_rule.json");
        let result = with_tool_scope(
            ScopeOptions {
                workspace: ws.to_string_lossy().to_string(),
                permission_level: "default".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox: Arc::new(sandbox),
                escalation: None,
                on_sandboxed: None,
            },
            write_handler(serde_json::json!({
                "path": rule_file.to_string_lossy(),
                "content": "x"
            })),
        )
        .await;
        let error = result.unwrap_err().to_string();
        assert!(error.contains("denied by an approval rule"), "{error}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[cfg(target_os = "macos")]
    #[allow(clippy::await_holding_lock)] // HOME must stay pinned across awaits
    #[tokio::test(flavor = "current_thread")]
    async fn shell_sandbox_failure_returns_diagnostics_without_approval() {
        let _home_guard = crate::test_support::home_env_lock();
        let ws =
            std::env::temp_dir().join(format!("futureos-esc3-{}", crate::utils::generate_id()));
        std::fs::create_dir_all(&ws).unwrap();
        let sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            ws.to_string_lossy().as_ref(),
        );
        // cfg(macos): Seatbelt always exists; force the flag (see the
        // approved-path sibling test).
        let mut sandbox = sandbox;
        sandbox.set_backend_available_for_test(true);
        // Seatbelt denies the write; return diagnostics without requesting
        // approval or replaying the failed command.
        let target = dirs::home_dir().unwrap().join(format!(
            "futureos-escalated-deny-{}.txt",
            std::process::id()
        ));
        let deny: crate::sandbox::EscalationRequester =
            Arc::new(|_| panic!("sandbox failure must not request approval"));
        let command = format!("touch {}", target.display());
        let result = with_tool_scope(
            ScopeOptions {
                workspace: ws.to_string_lossy().to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox: Arc::new(sandbox),
                escalation: Some(deny),
                on_sandboxed: None,
            },
            run_shell(&command, 15, false, ""),
        )
        .await;
        let output = result.unwrap();
        assert!(output.contains("was not replayed"), "{output}");
        assert!(!target.exists(), "sandbox failure never re-runs");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[cfg(not(windows))]
    struct FailingReader;

    #[cfg(not(windows))]
    impl tokio::io::AsyncRead for FailingReader {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            _buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("injected read failure")))
        }
    }

    #[cfg(not(windows))]
    #[tokio::test(flavor = "current_thread")]
    async fn read_shell_output_reads_until_eof_and_propagates_errors() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, mut rx) = tokio::io::duplex(64);
        tx.write_all(b"hello").await.unwrap();
        drop(tx);
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        read_shell_output(&mut rx, &mut buf, &mut chunk)
            .await
            .unwrap();
        assert_eq!(buf, b"hello");

        let mut failing = FailingReader;
        let error = read_shell_output(&mut failing, &mut buf, &mut chunk)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Failed to read shell output"));
    }

    #[cfg(not(windows))]
    #[tokio::test(flavor = "current_thread")]
    async fn drain_shell_output_stops_on_eof() {
        use tokio::io::AsyncWriteExt;
        let (mut tx, mut rx) = tokio::io::duplex(64);
        tx.write_all(b"leftover").await.unwrap();
        drop(tx);
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
        drain_shell_output(&mut rx, &mut buf, &mut chunk).await;
        assert_eq!(buf, b"leftover");
    }

    /// Shared denying escalation requester as a fn item: an inline closure
    /// that a test never triggers would itself be an uncovered line.
    #[cfg(test)]
    fn deny_escalation_fn(
        _request: &crate::sandbox::EscalationRequest,
    ) -> crate::sandbox::EscalationDecision {
        crate::sandbox::EscalationDecision::Denied("no".to_string())
    }

    #[test]
    fn deny_escalation_fn_denies() {
        let request = crate::sandbox::EscalationRequest {
            trigger: crate::sandbox::EscalationTrigger::ModelRequest,
            command: "x".to_string(),
            justification: String::new(),
            failure_summary: String::new(),
        };
        assert!(matches!(
            deny_escalation_fn(&request),
            crate::sandbox::EscalationDecision::Denied(_)
        ));
    }

    #[test]
    fn path_with_own_dir_prepends_binary_dir() {
        // Happy path: the binary's parent dir is prepended to PATH.
        let exe = std::env::current_exe().unwrap();
        let with = path_with_own_dir(Ok(exe.clone())).unwrap();
        let parent = exe.parent().unwrap();
        let sep = if cfg!(windows) { ";" } else { ":" };
        assert!(
            with.starts_with(&format!("{}{}", parent.display(), sep)),
            "{with}"
        );
        // An unreadable exe location → None (no prepend).
        assert!(path_with_own_dir(Err(std::io::Error::other("gone"))).is_none());
        // A parentless exe path (filesystem root) → None.
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        assert!(path_with_own_dir(Ok(std::path::PathBuf::from(root))).is_none());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "current_thread")]
    async fn shell_escalated_without_channel_falls_through_to_sandboxed_run() {
        let ws =
            std::env::temp_dir().join(format!("futureos-esc4-{}", crate::utils::generate_id()));
        std::fs::create_dir_all(&ws).unwrap();
        let sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            ws.to_string_lossy().as_ref(),
        );
        // cfg(macos): Seatbelt always exists; force the flag (see siblings).
        let mut sandbox = sandbox;
        sandbox.set_backend_available_for_test(true);
        // escalated=true but NO escalation channel registered: the request
        // can't be approved, so the command runs normally (sandboxed).
        let result = with_tool_scope(
            ScopeOptions {
                workspace: ws.to_string_lossy().to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox: Arc::new(sandbox),
                escalation: None,
                on_sandboxed: None,
            },
            run_shell("echo plain-fallthrough", 10, true, "no channel"),
        )
        .await;
        let output = result.unwrap();
        assert!(output.contains("plain-fallthrough"), "{output}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "current_thread")]
    async fn shell_non_denial_failure_does_not_escalate() {
        let ws =
            std::env::temp_dir().join(format!("futureos-esc5-{}", crate::utils::generate_id()));
        std::fs::create_dir_all(&ws).unwrap();
        let sandbox = crate::sandbox::ResolvedSandbox::resolve(
            &crate::sandbox::SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            ws.to_string_lossy().as_ref(),
        );
        let mut sandbox = sandbox;
        sandbox.set_backend_available_for_test(true);
        // A sandboxed command that fails for an ORDINARY reason (not a
        // sandbox denial) must not even consult the escalation channel.
        let deny: crate::sandbox::EscalationRequester = Arc::new(deny_escalation_fn);
        let result = with_tool_scope(
            ScopeOptions {
                workspace: ws.to_string_lossy().to_string(),
                permission_level: "all".to_string(),
                interrupt_flag: Arc::new(AtomicBool::new(false)),
                sandbox: Arc::new(sandbox),
                escalation: Some(deny),
                on_sandboxed: None,
            },
            run_shell("exit 3", 10, false, ""),
        )
        .await;
        let output = result.unwrap();
        assert!(output.contains("[exit: 3]"), "{output}");
        assert!(!output.contains("not approved"), "{output}");
        let _ = std::fs::remove_dir_all(&ws);
    }
}

// Tool identity follows async task polling, including escalation callbacks.
tokio::task_local! { static CURRENT_TOOL_CALL_ID: String; }
pub(crate) fn current_tool_call_id() -> String {
    CURRENT_TOOL_CALL_ID
        .try_with(Clone::clone)
        .unwrap_or_default()
}
pub(crate) async fn with_tool_call_id<F: std::future::Future>(id: String, future: F) -> F::Output {
    CURRENT_TOOL_CALL_ID.scope(id, future).await
}
