//! OS-level sandbox + path-based approval rules.
//! Shared contract: docs/internals/desktop/SANDBOX/COMMON.md; backend details live in
//! MACOS.md, LINUX.md and WINDOWS.md in the same directory.
//!
//! Every approval is about a file-path access: [`rules::RuleSet`] resolves a
//! path + op to `Ask | Allow | Deny`. That verdict is enforced two ways:
//!   - read/write/edit tools: the approval layer prompts (Ask) / proceeds
//!     (Allow) / errors (Deny) before the in-process op runs.
//!   - shell: the rules compile into a Seatbelt profile (macOS) or Bubblewrap
//!     mount plan (Linux); Ask and Deny become supported OS-level denials
//!     (write-only on limited Linux backends), and
//!     a resulting failure returns directly to the model without approval or replay.
//!
//! Network is unrestricted. The whole system is gated by `enabled`: only GUI
//! sessions opt in; everything else runs fully open.

pub mod backend;
pub(crate) mod diagnostics;
#[cfg(not(windows))]
pub(crate) mod file_request;
pub mod linux;
mod mcp_broker;
mod mcp_storage;
pub mod paths;
pub mod rules;
mod seatbelt;
#[cfg(windows)]
pub mod windows;
#[path = "windows/capability.rs"]
mod windows_capability;
mod windows_plan;
pub(crate) mod windows_request;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use backend::PreparedShell;
pub(crate) use mcp_broker::McpBroker;
pub use mcp_broker::{
    mutate_mcp_via_broker, sandbox_mcp_broker_for_home, verify_mcp_broker, SANDBOX_MCP_BROKER_ENV,
};
pub use mcp_storage::{
    apply_mcp_mutation, load_mcp_config, prepare_mcp_config, sandbox_mcp_dir, user_mcp_config_path,
    valid_mcp_server_name, McpConfig, McpMutation, ServerSpec, Transport,
};
use rules::{Decision, Op, RuleSet};

/// Set by the Agent for an OS-sandboxed shell that has a dedicated MCP registry.
pub const SANDBOX_MCP_DIR_ENV: &str = "FUTURE_SANDBOX_MCP_DIR";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxBackendReceipt {
    Unavailable,
    MacosSeatbelt {
        executable: PathBuf,
    },
    LinuxBubblewrap {
        probe: linux::probe::LinuxSandboxProbe,
    },
    WindowsRestricted,
}

impl SandboxBackendReceipt {
    pub fn is_available(&self) -> bool {
        !matches!(self, Self::Unavailable)
    }
}

/// The user-selected approval tier (composer / settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SandboxTier {
    /// Off — no approval, no sandbox, everything runs.
    Off,
    /// Manual — approval rules on; shell asks (read-only allowlist bypass); no OS
    /// sandbox. The default, all platforms.
    #[default]
    Manual,
    /// Sandbox — approval rules on; shell runs inside the available OS sandbox.
    Sandbox,
}

impl SandboxTier {
    pub fn parse(value: &str) -> Self {
        match value {
            "off" => Self::Off,
            "sandbox" => Self::Sandbox,
            _ => Self::Manual,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Manual => "manual",
            Self::Sandbox => "sandbox",
        }
    }
}

/// Session sandbox policy from the frontend.
#[derive(Debug, Clone, Default)]
pub struct SandboxPolicy {
    pub tier: SandboxTier,
    /// Orthogonal to OS enforcement; never retained after an unavailable probe.
    pub model_reviewer: bool,
}

impl SandboxPolicy {
    pub fn from_mode(mode: &str) -> Self {
        Self {
            tier: SandboxTier::parse(if mode == "auto" { "sandbox" } else { mode }),
            model_reviewer: mode == "auto",
        }
    }
    pub fn mode(&self) -> &'static str {
        if self.model_reviewer {
            "auto"
        } else {
            self.tier.as_str()
        }
    }
}

/// A resolved sandbox for one session/workspace: the layered rule set plus the
/// selected tier and whether the OS sandbox is usable here.
#[derive(Debug, Clone)]
pub struct ResolvedSandbox {
    pub tier: SandboxTier,
    /// Verified backend identity/capability receipt. Availability is derived
    /// from this receipt rather than maintained as an independent boolean.
    pub backend_receipt: SandboxBackendReceipt,
    /// Canonicalized workspace directory.
    pub workspace: PathBuf,
    rules: RuleSet,
}

impl ResolvedSandbox {
    /// Resolve rules for `workspace`. The tier comes from the session policy.
    pub fn resolve(policy: &SandboxPolicy, workspace: &str) -> Self {
        Self::resolve_with_session(policy, workspace, rules::SessionRules::default())
    }

    /// Resolve sharing a session-rules handle so same-run "allow in this
    /// workspace/chat" injections reach this live sandbox.
    pub fn resolve_with_session(
        policy: &SandboxPolicy,
        workspace: &str,
        session: rules::SessionRules,
    ) -> Self {
        let mut rules = RuleSet::resolve_with_session(Path::new(workspace), session);
        let backend_receipt = platform_backend_receipt();
        let tier = effective_tier(policy.tier, &backend_receipt);
        if tier == SandboxTier::Sandbox {
            if let Some(home) = crate::utils::future_home_opt() {
                rules.prepare_sandbox_mcp(&home);
            }
        }
        Self {
            tier,
            backend_receipt,
            workspace: rules.workspace.clone(),
            rules,
        }
    }

    /// Whether approval rules apply at all (tools + evaluate). Off = fully open.
    pub fn enabled(&self) -> bool {
        self.tier != SandboxTier::Off
    }

    /// Whether shell commands run pre-approval-gated (manual tier, or a sandbox tier on a
    /// platform without the OS sandbox). When true, the shell asks (allowlist bypass);
    /// when false and enabled, the shell is OS-sandboxed instead.
    pub fn shell_needs_approval(&self) -> bool {
        self.enabled() && !self.wraps_shell()
    }

    /// Whether `path` (canonicalized internally) is a built-in secret — used to
    /// suppress persistence of "allow in this workspace" for secret files.
    pub fn is_secret_path(&self, path: &Path) -> bool {
        self.rules
            .is_secret_path(&paths::canonicalize_lenient(path))
    }

    /// Fully-open sandbox (Off tier): no rules, no OS wrapping, no approval.
    /// Used for non-GUI clients and bare unit tests.
    pub fn disabled(workspace: &str) -> Self {
        let rules = RuleSet::resolve(Path::new(workspace));
        Self {
            tier: SandboxTier::Off,
            backend_receipt: SandboxBackendReceipt::Unavailable,
            workspace: rules.workspace.clone(),
            rules,
        }
    }

    /// Evaluate a file access. `path` is canonicalized internally.
    pub fn evaluate(&self, path: &Path, op: Op) -> Decision {
        if !self.enabled() {
            return Decision::Allow;
        }
        self.rules.evaluate(&paths::canonicalize_lenient(path), op)
    }

    /// Convenience: is a write to `candidate` (relative/`~`/absolute) allowed
    /// without prompting? Non-Allow verdicts (Ask/Deny) return false.
    pub fn write_allowed(&self, candidate: &str) -> bool {
        let path = paths::resolve_against(&self.workspace, candidate);
        matches!(self.evaluate(&path, Op::Write), Decision::Allow)
    }

    /// Add a runtime "allow in this workspace" rule for the rest of this run.
    /// Returns `false` when the pattern is refused as malformed (see
    /// [`rules::MAX_RULE_PATTERN_BYTES`]); the previous verdict then stands, so
    /// a refused grant can never widen access.
    pub fn add_session_allow(&self, abs_pattern: &str, op: Op) -> bool {
        let access = match op {
            Op::Read => rules::Access::Read,
            Op::Write => rules::Access::Write,
        };
        self.rules
            .add_session_rule(abs_pattern, access, Decision::Allow)
    }

    /// Whether shell commands use the resolved OS sandbox backend (Sandbox
    /// tier with an available backend receipt).
    pub fn wraps_shell(&self) -> bool {
        self.tier == SandboxTier::Sandbox && self.backend_receipt.is_available()
    }

    #[cfg(test)]
    pub(crate) fn set_backend_available_for_test(&mut self, available: bool) {
        self.backend_receipt = if available {
            self.tier = SandboxTier::Sandbox;
            SandboxBackendReceipt::MacosSeatbelt {
                executable: PathBuf::from("/usr/bin/sandbox-exec"),
            }
        } else {
            SandboxBackendReceipt::Unavailable
        };
    }

    #[cfg(all(test, not(windows)))]
    pub(crate) fn with_rules_for_test(rules: RuleSet) -> Self {
        let mut sandbox = Self {
            workspace: rules.workspace.clone(),
            rules,
            ..Self::default()
        };
        sandbox.set_backend_available_for_test(true);
        sandbox
    }

    #[cfg(test)]
    pub(crate) fn set_linux_backend_available_for_test(&mut self) {
        self.tier = SandboxTier::Sandbox;
        self.backend_receipt = SandboxBackendReceipt::LinuxBubblewrap {
            probe: linux::probe::LinuxSandboxProbe {
                available: true,
                code: linux::probe::LinuxSandboxProbeCode::Available,
                path: Some(PathBuf::from("/usr/bin/bwrap")),
                version: Some("test".into()),
                identity: Some(linux::probe::BwrapIdentity {
                    device: 1,
                    inode: 2,
                    size: 3,
                    modified_nanos: 4,
                }),
                capabilities: Some(linux::probe::LinuxSandboxCapabilities::baseline(true)),
                expires_at_unix_ms: None,
                diagnostic: None,
            },
        };
    }

    /// Read access to the resolved rule set (Seatbelt profile builder).
    pub fn rule_set(&self) -> &RuleSet {
        &self.rules
    }

    #[cfg(windows)]
    pub(crate) fn sandbox_mcp_dir(&self) -> Option<&Path> {
        self.rules.sandbox_mcp_dir()
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn with_sandbox_mcp_env(&self, mut invocation: PreparedShell) -> PreparedShell {
        invocation.env_delta.insert(
            SANDBOX_MCP_DIR_ENV.into(),
            Some(
                self.rules
                    .sandbox_mcp_dir()
                    .map(|path| path.as_os_str().to_owned())
                    .unwrap_or_default(),
            ),
        );
        invocation
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn linux_read_protection(&self) -> bool {
        matches!(&self.backend_receipt, SandboxBackendReceipt::LinuxBubblewrap { probe }
            if probe.capabilities.as_ref().is_some_and(|caps| caps.read_protection))
    }

    /// Prepare a structured shell invocation. Backend construction failures
    /// are infrastructure errors: callers must return them directly rather
    /// than feeding them into sandbox-denial escalation.
    pub fn prepare_shell_for_cwd(
        &self,
        command: &str,
        escalated: bool,
        cwd: &Path,
    ) -> anyhow::Result<PreparedShell> {
        self.prepare_shell_for_cwd_with_cancel(command, escalated, cwd, &|| false)
    }

    pub(crate) fn prepare_shell_for_cwd_with_cancel(
        &self,
        command: &str,
        escalated: bool,
        cwd: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<PreparedShell> {
        #[cfg(not(target_os = "linux"))]
        let _ = (cwd, cancelled);
        if !escalated && self.wraps_shell() {
            #[cfg(target_os = "macos")]
            {
                if let Some(error) = self.rules.snapshot().resolution_errors.first() {
                    anyhow::bail!("approval rule layer could not be loaded: {error}");
                }
                return Ok(self.with_sandbox_mcp_env(seatbelt::prepare(self, command)));
            }
            #[cfg(target_os = "linux")]
            if let SandboxBackendReceipt::LinuxBubblewrap { probe } = &self.backend_receipt {
                let plan = linux::plan::LinuxSandboxPlan::compile_with_read_protection(
                    &self.rules.snapshot(),
                    self.linux_read_protection(),
                    cancelled,
                )?;
                return Ok(
                    self.with_sandbox_mcp_env(linux::runner::prepare(probe, plan, command, cwd)?)
                );
            }
        }
        Ok(PreparedShell::plain(command))
    }

    pub fn prepare_shell(&self, command: &str, escalated: bool) -> PreparedShell {
        self.prepare_shell_for_cwd(command, escalated, &self.workspace)
            .expect("sandbox backend preparation failed")
    }

    /// Compatibility adapter for callers that need a Tokio command.
    pub fn build_shell_command(&self, command: &str, escalated: bool) -> tokio::process::Command {
        self.prepare_shell(command, escalated)
            .into_command()
            .expect("prepared shell command construction failed")
    }

    /// Convert bash-style escaped double quotes (\") to single-quoted form
    /// so PowerShell can parse the arguments correctly. Also handles
    /// PowerShell backtick escapes (`", `{, `}) and strips any explicit
    /// powershell -Command wrapper the model may have generated (the agent
    /// already wraps commands in PowerShell).
    #[cfg(any(windows, test))]
    fn normalize_shell_quoting(command: &str) -> String {
        let command = command.trim();

        // Strip explicit powershell -Command "..." wrapper if the model
        // generated it — the agent already wraps commands in PowerShell.
        let command = if let Some(rest) = command.strip_prefix("powershell ") {
            let inner = rest.trim();
            let inner = inner
                .trim_start_matches("-Command ")
                .trim_start_matches("-c ")
                .trim();
            if inner.len() >= 2
                && ((inner.starts_with('"') && inner.ends_with('"'))
                    || (inner.starts_with('\'') && inner.ends_with('\'')))
            {
                &inner[1..inner.len() - 1]
            } else {
                inner
            }
        } else {
            command
        };

        // Unescape PowerShell backtick escapes (backtick is PowerShell's
        // escape character; the model sometimes generates `" instead of \").
        let command = command
            .replace("`\"", "\"")
            .replace("`{", "{")
            .replace("`}", "}");

        let chars: Vec<char> = command.chars().collect();
        let mut result = String::with_capacity(command.len());
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '"' && i + 1 < chars.len() && chars[i + 1] == '{' {
                // Potential JSON argument in double quotes — find closing quote
                let end = match Self::find_closing_quote(&chars, i) {
                    Some(e) => e,
                    None => {
                        result.push(chars[i]);
                        i += 1;
                        continue;
                    }
                };
                let inner: String = chars[i + 1..end].iter().collect();
                if inner.contains("\\\"") {
                    // Bash-style: unescape and re-wrap in single quotes
                    result.push('\'');
                    result.push_str(&inner.replace("\\\"", "\""));
                    result.push('\'');
                } else {
                    // No escapes, pass through
                    result.extend(&chars[i..=end]);
                }
                i = end + 1;
            } else {
                result.push(chars[i]);
                i += 1;
            }
        }
        result
    }

    /// Find the closing double quote for a JSON-like argument starting at
    /// `start`, skipping over bash-style \" escaped quotes inside.
    #[cfg(any(windows, test))]
    fn find_closing_quote(chars: &[char], start: usize) -> Option<usize> {
        let mut i = start + 1;
        while i < chars.len() {
            if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == '"' {
                i += 2; // skip \"
            } else if chars[i] == '"' {
                return Some(i);
            } else {
                i += 1;
            }
        }
        None
    }

    /// Structured `sandbox_boundary` payload for approval events.
    pub fn boundary_json(
        &self,
        violation: Option<&str>,
        inside_sandbox: bool,
    ) -> serde_json::Value {
        let backend = match self.backend_receipt {
            SandboxBackendReceipt::Unavailable => "none",
            SandboxBackendReceipt::MacosSeatbelt { .. } => "macos_seatbelt",
            SandboxBackendReceipt::LinuxBubblewrap { .. } => "linux_bubblewrap",
            SandboxBackendReceipt::WindowsRestricted => "windows_restricted",
        };
        let policy_digest = linux::plan::policy_digest(&self.rules.snapshot()).ok();
        serde_json::json!({
            "inside_sandbox": inside_sandbox,
            "sandbox_available": self.backend_receipt.is_available(),
            "backend": backend,
            "policy_digest": policy_digest,
            "tier": self.tier.as_str(),
            "violation": violation,
            "cwd": self.workspace.to_string_lossy(),
        })
    }
}

fn effective_tier(requested: SandboxTier, receipt: &SandboxBackendReceipt) -> SandboxTier {
    if requested == SandboxTier::Sandbox && !receipt.is_available() {
        tracing::warn!(
            "OS sandbox requested but unavailable; explicitly falling back to manual approval"
        );
        SandboxTier::Manual
    } else {
        requested
    }
}

impl Default for ResolvedSandbox {
    fn default() -> Self {
        ResolvedSandbox::disabled(
            &std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("/"))
                .to_string_lossy(),
        )
    }
}

/// The platform shell invocation for one command string — the single source of
/// truth for how a shell command is executed on this OS.
///
/// Unix: `bash -c <command>` — the command arrives pre-wrapped by the caller
/// when stderr merging is wanted (`( … ) 2>&1`).
///
/// Windows: the resolved PowerShell (pwsh 7+ when available, else Windows
/// PowerShell 5.1 — see [`windows_shell`]) with a wrapper script delivered via
/// `-EncodedCommand`. Base64/UTF-16LE encoding sidesteps the fragile
/// Rust→CreateProcess→PowerShell quote re-parsing that plain `-Command` is
/// subject to; the wrapper itself ([`windows_wrapper_script`]) handles stderr
/// merging and exit-code capture, which both differ from bash semantics.
pub fn shell_invocation(command: &str) -> (&'static str, Vec<String>) {
    #[cfg(not(target_os = "windows"))]
    {
        (unix_shell(), vec!["-c".to_string(), command.to_string()])
    }
    #[cfg(target_os = "windows")]
    {
        let script = windows_wrapper_script(command);
        (
            windows_shell().program,
            vec![
                // -NoProfile: skip profile scripts (speed + no stray output).
                // -NonInteractive: fail fast instead of hanging on a prompt —
                //   there is no console for the agent to answer one.
                // -NoLogo: suppress the startup banner on 5.1.
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-NoLogo".to_string(),
                "-EncodedCommand".to_string(),
                encode_powershell_command(&script),
            ],
        )
    }
}

/// Build the PowerShell wrapper script for one user command. Split out from
/// [`shell_invocation`] so it can be asserted on directly (the encoded form is
/// opaque). The wrapper differs from a bash `( … ) 2>&1`:
/// - `& { … }` runs the command in a script block (accepts multi-statement
///   commands, unlike `( … )`), with `2>&1` merging the error stream and
///   `ForEach-Object { "$_" }` stringifying error records to plain text.
/// - `$LASTEXITCODE` only reflects native (.exe) processes. A PowerShell-level
///   failure — command not found, cmdlet error — never sets it, and `chcp`
///   pollutes it with 0, so it is cleared first and `$Error` catches failures
///   where no native command ran at all.
/// - Non-ASCII output (e.g. Chinese) survives capture. Three encodings must
///   line up, and Windows PowerShell 5.1 gets all three wrong by default:
///   * `chcp 65001` asks native (.exe) children to emit UTF-8.
///   * `[Console]::OutputEncoding` governs both how PowerShell decodes a native
///     child's stdout and how it encodes its own stdout (the bytes we capture).
///   * `$OutputEncoding` governs how PowerShell encodes strings piped INTO a
///     native command's stdin — it defaults to ASCII in 5.1, mangling non-ASCII
///     to `?`, so it must be set too.
///
///   Use the existing `[Text.Encoding]::UTF8` static instance rather than
///   constructing `UTF8Encoding($false)`: a WRITE_RESTRICTED token puts Windows
///   PowerShell 5.1 in Constrained Language Mode, which rejects construction of
///   that .NET type. Each assignment is wrapped in its own `try` so a blocked
///   one cannot prevent the others; `$Error.Count` is recorded first so a setup
///   failure cannot turn a successful user command into `exit 1`.
///
///   Constrained Language Mode also rejects the `[Console]::OutputEncoding`
///   setter outright. Without a console, the initial output code page can be
///   OEM and lose characters before capture. The native restricted runner sets
///   its hidden private console to UTF-8 before starting PowerShell, so the
///   cached output writer has the correct encoding from its first use. The
///   capture reader retains OEM fallback for legacy native tools.
/// - `$ProgressPreference = 'SilentlyContinue'` suppresses progress records
///   (e.g. "Preparing modules for first use"). When powershell.exe's stderr is
///   a redirected pipe, PS 5.1 serializes such records as CLIXML (`#< CLIXML …`)
///   onto that stderr, which our capture would otherwise splice into the output.
#[cfg(target_os = "windows")]
pub fn windows_wrapper_script(command: &str) -> String {
    // The model may generate bash-style double-quoted-with-escapes content
    // (`{\"key\":\"val\"}`); PowerShell does not treat `\"` as an escape, so
    // reshape it to a form PowerShell parses (see `normalize_shell_quoting`).
    let command = ResolvedSandbox::normalize_shell_quoting(command);
    format!(
        "chcp 65001 > $null; \
         try {{ $OutputEncoding = [System.Text.Encoding]::UTF8 }} catch {{}}; \
         try {{ [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 }} catch {{}}; \
         $ProgressPreference = 'SilentlyContinue'; \
         $global:LASTEXITCODE = $null; \
         $futureosInitialErrorCount = $Error.Count; \
         & {{ {} }} 2>&1 | ForEach-Object {{ \"$_\" }}; \
         if ($null -ne $LASTEXITCODE) {{ exit $LASTEXITCODE }} \
         elseif ($Error.Count -gt $futureosInitialErrorCount) {{ exit 1 }} \
         else {{ exit 0 }}",
        command
    )
}

/// Encode a script for PowerShell's `-EncodedCommand`: base64 of UTF-16LE.
#[cfg(target_os = "windows")]
fn encode_powershell_command(script: &str) -> String {
    use base64::Engine;
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

/// Decode legacy native-tool output using the system OEM code page.
/// The Windows shell is configured for UTF-8, but a native executable may
/// still choose OEM bytes. Use CP_OEMCP rather than CP_ACP: on Western,
/// Russian and Greek locales the ANSI and OEM code pages differ.
#[cfg(target_os = "windows")]
pub(crate) fn decode_oem_lossy(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};

    if bytes.is_empty() {
        return String::new();
    }
    // First pass: query the required UTF-16 length.
    let wide_len = unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            std::ptr::null_mut(),
            0,
        )
    };
    if wide_len <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let mut wide = vec![0u16; wide_len as usize];
    let written = unsafe {
        MultiByteToWideChar(
            CP_OEMCP,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            wide_len,
        )
    };
    if written <= 0 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    wide.truncate(written as usize);
    String::from_utf16_lossy(&wide)
}

/// The restricted runner starts PowerShell with a UTF-8 private console.
/// Preserve a fallback for native tools that still emit legacy OEM bytes.
#[cfg(target_os = "windows")]
pub(crate) fn decode_restricted_shell_output(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => decode_oem_lossy(bytes),
    }
}

/// The resolved Windows shell for command execution. pwsh (PowerShell 7+) is
/// preferred when on PATH: it supports `&&`/`||` chain operators, defaults to
/// UTF-8, and parses `-EncodedCommand` identically to 5.1. Falls back to the
/// always-present `powershell` (Windows PowerShell 5.1). Probed once.
#[cfg(target_os = "windows")]
pub struct WindowsShell {
    pub program: &'static str,
    /// pwsh 7+ supports `&&` / `||`; Windows PowerShell 5.1 does not.
    pub supports_chain_operators: bool,
}

#[cfg(target_os = "windows")]
pub fn windows_shell() -> &'static WindowsShell {
    use std::sync::OnceLock;
    static SHELL: OnceLock<WindowsShell> = OnceLock::new();
    SHELL.get_or_init(|| {
        if pwsh_on_path() {
            WindowsShell {
                program: "pwsh",
                supports_chain_operators: true,
            }
        } else {
            WindowsShell {
                program: "powershell",
                supports_chain_operators: false,
            }
        }
    })
}

/// Whether `pwsh.exe` (PowerShell 7+) resolves on PATH. A pure env scan — no
/// process spawn — so it is cheap and side-effect-free.
#[cfg(target_os = "windows")]
fn pwsh_on_path() -> bool {
    pwsh_in_path(std::env::var_os("PATH"))
}

/// `pwsh_on_path` with the PATH value injected, so both arms are testable
/// without mutating the process environment (mirrors the unix `on_path_in`).
#[cfg(target_os = "windows")]
fn pwsh_in_path(path: Option<std::ffi::OsString>) -> bool {
    let Some(path) = path else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join("pwsh.exe").is_file())
}

/// The shell used to execute commands on Unix, resolved once. Honors the
/// user's `$SHELL` when it is bash or zsh (both POSIX-compatible with the
/// `( … ) 2>&1` wrapper the caller applies); otherwise probes for bash then
/// zsh on PATH, falling back to `sh`. Never fish/nu — their syntax would break
/// the wrapper. Returns a program name or absolute path for `Command::new`.
#[cfg(not(target_os = "windows"))]
pub fn unix_shell() -> &'static str {
    use std::sync::OnceLock;
    static SHELL: OnceLock<String> = OnceLock::new();
    SHELL.get_or_init(|| resolve_unix_shell(std::env::var_os("SHELL"), &on_path))
}

/// Pure shell-resolution logic (env + PATH probe injected for tests):
/// `$SHELL` when it names an executable bash/zsh, else the first of
/// bash/zsh on PATH, else `sh`.
#[cfg(not(target_os = "windows"))]
fn resolve_unix_shell(
    shell_env: Option<std::ffi::OsString>,
    on_path: &dyn Fn(&str) -> bool,
) -> String {
    // $SHELL, but only if it is a bash/zsh we can actually run.
    if let Some(raw) = shell_env {
        let path = PathBuf::from(&raw);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if (name == "bash" || name == "zsh") && path.is_file() {
            return raw.to_string_lossy().into_owned();
        }
    }
    for cand in ["bash", "zsh"] {
        if on_path(cand) {
            return cand.to_string();
        }
    }
    // Last resort: POSIX sh is guaranteed present, and our wrapper is
    // POSIX-safe.
    "sh".to_string()
}

/// Basename of the resolved Unix shell for prompt text ("bash" / "zsh" / "sh").
#[cfg(not(target_os = "windows"))]
fn unix_shell_display_name() -> &'static str {
    let shell = unix_shell();
    shell.rsplit('/').next().unwrap_or(shell)
}

#[cfg(not(target_os = "windows"))]
fn probe_legacy_bash(shell: &str, timeout: std::time::Duration) -> Option<bool> {
    let mut child = std::process::Command::new(shell)
        .args([
            "--noprofile",
            "--norc",
            "-c",
            "if (( BASH_VERSINFO[0] < 4 )); then exit 0; else exit 1; fi",
        ])
        // Non-interactive bash still evaluates BASH_ENV when it is set. A
        // version probe must not run user startup code or inherit its latency.
        .env_remove("BASH_ENV")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + timeout;

    loop {
        match child.try_wait() {
            Ok(Some(status)) => return legacy_bash_from_exit_code(status.code()),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Ok(None) | Err(_) => {
                // Do not leave a failed version probe running in the background,
                // and do not let reaping it block the launch either.
                kill_and_reap(&mut child);
                return None;
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn legacy_bash_from_exit_code(code: Option<i32>) -> Option<bool> {
    match code {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// Whether the resolved Unix shell is a legacy bash (< 4.0) that lacks
/// associative arrays, globstar, and other bash 4+ features.
/// Used by the prompt layer to constrain LLM-generated commands to
/// POSIX-compatible syntax. The probe runs once with a 2-second timeout and
/// conservatively treats a probe failure as legacy. Always false on Windows.
pub fn shell_is_legacy_bash() -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        use std::sync::OnceLock;
        static LEGACY: OnceLock<bool> = OnceLock::new();
        *LEGACY.get_or_init(|| legacy_bash_probe(unix_shell()))
    }
    #[cfg(target_os = "windows")]
    {
        false
    }
}

/// Probe result for a given shell path: true only when the shell is bash
/// and the version probe confirms (or conservatively assumes) legacy.
/// Extracted from the OnceLock closure so both the bash and non-bash edges
/// are directly testable (the OnceLock initializes at most once per
/// process, with whatever $SHELL the test runner has).
#[cfg(not(target_os = "windows"))]
fn legacy_bash_probe(shell: &str) -> bool {
    let name = shell.rsplit('/').next().unwrap_or(shell);
    name == "bash" && probe_legacy_bash(shell, std::time::Duration::from_secs(2)).unwrap_or(true)
}

/// Whether an executable named `name` resolves on PATH. Pure env scan.
#[cfg(not(target_os = "windows"))]
fn on_path(name: &str) -> bool {
    on_path_in(std::env::var_os("PATH"), name)
}

/// `on_path` with the PATH value injected, so the no-PATH arm is testable
/// without mutating the process environment.
#[cfg(not(target_os = "windows"))]
fn on_path_in(path: Option<std::ffi::OsString>, name: &str) -> bool {
    let Some(path) = path else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

/// Load the user's login-shell environment into this process at startup, so
/// commands find tools the user installed via their shell rc (nvm/pyenv/conda,
/// Homebrew, npm-global) — not just the minimal PATH a GUI launched from the
/// Finder/dock inherits. Mirrors what VS Code and similar tools do.
///
/// Runs `$SHELL -l -i -c` once (login + interactive) to dump `env` between
/// markers. Interactive mode is REQUIRED on macOS: zsh users conventionally
/// put version-manager PATH entries (nvm, pyenv, rbenv) in `.zshrc`, not
/// `.zprofile`, so `-l` alone silently loses those tools when the agent is
/// launched from the Finder/dock. Running user rc code is accepted — the
/// login profile files (`.bash_profile` / `.zprofile`) execute either way, so
/// omitting `-i` buys no real isolation, only missing PATH entries. `BASH_ENV`
/// is still removed so non-interactive bash doesn't source an extra file.
///
/// RC noise on stderr is discarded; a 5s timeout guards against a hanging
/// rc. PATH is always taken from the login shell; other vars are merged only
/// when absent, so intentional launcher overrides are never clobbered.
/// Delimiter the login shell prints around its env dump, so whatever the user's
/// rc files print before/after it is ignored.
#[cfg(not(target_os = "windows"))]
const ENV_DUMP_MARKER: &str = "__future_env_boundary_9c4f__";

/// No-op on Windows, where GUI processes already inherit the full registry PATH.
#[cfg(not(target_os = "windows"))]
pub fn hydrate_from_login_shell() {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::Duration;

    // The shell whose rc files define the user's real env — their actual login
    // shell ($SHELL), even if it is fish/nu (we only harvest the resulting env,
    // we don't run shell-specific syntax beyond printf + the env binary).
    let shell = std::env::var("SHELL").unwrap_or_else(|_| unix_shell().to_string());
    let script =
        format!("printf '%s' '{ENV_DUMP_MARKER}'; /usr/bin/env; printf '%s' '{ENV_DUMP_MARKER}'");

    let mut child = match Command::new(&shell)
        .args(["-l", "-i", "-c", &script])
        .env_remove("BASH_ENV")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!("login-shell env hydration skipped: spawn {shell} failed: {e}");
            return;
        }
    };

    // stdout is Stdio::piped() above, so the take always succeeds.
    let mut stdout = child.stdout.take().expect("stdout piped above");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        let _ = tx.send(buf);
    });

    let dump = match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(buf) => {
            // The dump is complete (stdout hit EOF); the shell itself may
            // still linger (rc background jobs, exotic shells). Do not let
            // an unbounded wait block agent startup.
            reap_with_grace(&mut child, Duration::from_secs(2));
            buf
        }
        Err(_) => {
            tracing::debug!("login-shell env hydration timed out; using inherited env");
            kill_and_reap(&mut child);
            return;
        }
    };

    apply_env_dump(&dump, &shell);
}

/// Merge a login-shell env dump into this process: PATH is always taken from the
/// dump, every other var only when this process does not already have it
/// (additive — never overwrite a var the launcher set on purpose).
///
/// Split out of [`hydrate_from_login_shell`] so the merge contract can be
/// asserted without spawning a shell. The spawn and its budget are best-effort
/// by design — a refused, hung or truncated shell is skipped silently — so
/// asserting a merge *through* the spawn makes a test depend on the host's
/// scheduler rather than on this behaviour (see
/// `docs/testing/module-agent-core.md` §7.7).
#[cfg(not(target_os = "windows"))]
fn apply_env_dump(dump: &str, shell: &str) {
    let (path, merged) = plan_env_merge(dump, ENV_DUMP_MARKER, &|key| {
        std::env::var_os(key).is_some()
    });
    let merged_count = merged.len();
    for (key, value) in &merged {
        std::env::set_var(key, value);
    }
    if let Some(value) = path {
        std::env::set_var("PATH", value);
        tracing::info!("hydrated PATH from login shell ({shell}); merged {merged_count} env vars");
    }
}

/// Reap a hydration shell whose env dump is already captured: it either
/// exits within the grace period or is killed. A shell kept alive by rc
/// background jobs must never block agent startup.
#[cfg(not(target_os = "windows"))]
fn reap_with_grace(child: &mut std::process::Child, grace: std::time::Duration) {
    if wait_until_exit(child, std::time::Instant::now() + grace) {
        return;
    }
    // The shell outlived its grace period (backgrounded rc jobs keep it alive),
    // so end it — but through the same bounded path: startup must not wait for
    // a process the kernel refuses to reap.
    kill_and_reap(child);
}

/// How long a killed hydration shell gets to actually die before the launch
/// gives up on reaping it. SIGKILL is normally delivered in milliseconds; a
/// process stuck in an uninterruptible syscall is the case this bound exists
/// for.
#[cfg(not(target_os = "windows"))]
const REAP_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// Kill the hydration shell and reap it if it lets us, within [`REAP_GRACE`].
///
/// Deliberately never calls the blocking `Child::wait`: a shell stuck in an
/// uninterruptible syscall (a dead network mount is the common cause) would
/// otherwise freeze the whole launch, which is exactly the failure the 5 s
/// hydration timeout exists to prevent. An unreaped child leaks one process
/// slot; a blocked `wait()` costs every startup.
#[cfg(not(target_os = "windows"))]
fn kill_and_reap(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = wait_until_exit(child, std::time::Instant::now() + REAP_GRACE);
}

/// Poll for the child's exit until `deadline`; `true` when it has exited (or
/// can no longer be waited for). Never blocks past the deadline.
#[cfg(not(target_os = "windows"))]
fn wait_until_exit(child: &mut std::process::Child, deadline: std::time::Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return true,
            Ok(None) => {}
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Plan the env merge from a login-shell dump: the PATH value (always
/// applied) plus the vars absent from the current process env (additive
/// only — never overwrite a var the launcher set on purpose). Pure so the
/// merge rules are testable without mutating the process environment.
///
/// Content strictly between the two markers is the env dump (rc scripts may
/// print before the first marker; we ignore that).
#[cfg(not(target_os = "windows"))]
fn plan_env_merge<'a>(
    dump: &'a str,
    marker: &str,
    has_var: &dyn Fn(&str) -> bool,
) -> (Option<&'a str>, Vec<(&'a str, &'a str)>) {
    let Some(start) = dump.find(marker) else {
        return (None, vec![]);
    };
    let after = &dump[start + marker.len()..];
    let body = after.split(marker).next().unwrap_or("");

    let mut path = None;
    let mut merged = vec![];
    for line in body.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.is_empty() {
            continue;
        }
        if key == "PATH" {
            path = Some(value);
        } else if !has_var(key) {
            merged.push((key, value));
        }
    }
    (path, merged)
}

/// No-op on Windows — GUI processes already inherit the full registry PATH.
#[cfg(target_os = "windows")]
pub fn hydrate_from_login_shell() {}

/// Runtime hint for prompt text: does the host's shell support `&&`/`||`
/// chaining? True for any POSIX shell and for pwsh 7 on Windows; false for
/// Windows PowerShell 5.1. Callable on every target so prompt code that runs
/// per-host (not `#[cfg]`-gated) can consult it.
pub fn shell_supports_chain_operators() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows_shell().supports_chain_operators
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

/// Display name of the host shell for prompt text (e.g. "bash",
/// "PowerShell 7 (pwsh)", "Windows PowerShell 5.1"). Callable on every target.
pub fn shell_display_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        if windows_shell().supports_chain_operators {
            "PowerShell 7 (pwsh)"
        } else {
            "Windows PowerShell 5.1"
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        unix_shell_display_name()
    }
}

/// Whether the OS-level sandbox is usable on this platform.
pub fn platform_sandbox_available() -> bool {
    platform_sandbox_availability().unwrap_or(false)
}

fn platform_backend_receipt() -> SandboxBackendReceipt {
    #[cfg(target_os = "macos")]
    {
        if Path::new("/usr/bin/sandbox-exec").exists() {
            return SandboxBackendReceipt::MacosSeatbelt {
                executable: PathBuf::from("/usr/bin/sandbox-exec"),
            };
        }
    }
    #[cfg(target_os = "windows")]
    {
        if cached_windows_sandbox_probe()
            .map(|probe| probe.available)
            .unwrap_or(false)
        {
            return SandboxBackendReceipt::WindowsRestricted;
        }
    }
    #[cfg(target_os = "linux")]
    {
        let probe = linux::probe::probe_linux_sandbox_host();
        if probe.available {
            return SandboxBackendReceipt::LinuxBubblewrap { probe };
        }
    }
    SandboxBackendReceipt::Unavailable
}

/// Stable, product-facing sandbox diagnostic shared by RPC, CLI doctor, and
/// execution availability. Optional fields are omitted on backends where they
/// do not apply; `diagnostic` details never cross this boundary.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxProbeResult {
    pub available: bool,
    pub code: String,
    pub backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<linux::probe::LinuxSandboxCapabilities>,
}

/// Resolve product sandbox support without collapsing a transient Windows
/// probe failure into an authoritative unsupported result.
#[allow(clippy::needless_return)] // Each target compiles a different cfg branch.
pub fn platform_sandbox_probe_product() -> std::io::Result<SandboxProbeResult> {
    #[cfg(target_os = "macos")]
    {
        let path = PathBuf::from("/usr/bin/sandbox-exec");
        let available = path.exists();
        Ok(SandboxProbeResult {
            available,
            code: if available {
                "available"
            } else {
                "binary_missing"
            }
            .to_string(),
            backend: "macos_seatbelt".to_string(),
            path: available.then_some(path),
            version: None,
            capabilities: None,
        })
    }
    #[cfg(target_os = "windows")]
    {
        let probe = probe_windows_sandbox_product()?;
        Ok(SandboxProbeResult {
            available: probe.available,
            code: probe.code.to_string(),
            backend: "windows_restricted".to_string(),
            path: None,
            version: None,
            capabilities: None,
        })
    }
    #[cfg(target_os = "linux")]
    {
        let probe = linux::probe::probe_linux_sandbox_host();
        Ok(SandboxProbeResult {
            available: probe.available,
            code: serde_json::to_value(probe.code)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| "probe_failed".to_string()),
            backend: "linux_bubblewrap".to_string(),
            path: probe.path,
            version: probe.version,
            capabilities: probe.capabilities,
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Ok(SandboxProbeResult {
            available: false,
            code: "platform_unsupported".to_string(),
            backend: "none".to_string(),
            path: None,
            version: None,
            capabilities: None,
        })
    }
}

pub(crate) fn platform_sandbox_availability() -> std::io::Result<bool> {
    platform_sandbox_probe_product().map(|probe| probe.available)
}

#[cfg(target_os = "windows")]
fn cached_windows_sandbox_probe() -> std::io::Result<&'static WindowsSandboxProbe> {
    // Serialize initialization while retaining retry-on-failure semantics.
    // get_or_init would cache transient diagnostic failures permanently.
    static PROBE_INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PROBE_INIT.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(result) = WINDOWS_SANDBOX_PROBE.get() {
        return Ok(result);
    }

    let result = probe_windows_sandbox_host()?;
    if let Some(diagnostic) = result.diagnostic() {
        // Initialization and cleanup failures can be transient (for example,
        // while another process is releasing a capability lock). Do not turn
        // them into a process-lifetime unsupported verdict.
        tracing::warn!(
            code = result.code,
            error = diagnostic,
            "Windows sandbox host probe failed"
        );
        return Err(std::io::Error::other(format!(
            "Windows sandbox probe failed [{}]",
            result.code
        )));
    }
    tracing::info!(
        available = result.available,
        code = result.code,
        "Windows sandbox host probe completed"
    );
    let _ = WINDOWS_SANDBOX_PROBE.set(result);
    WINDOWS_SANDBOX_PROBE
        .get()
        .ok_or_else(|| std::io::Error::other("Windows sandbox probe cache was not initialized"))
}

#[cfg(target_os = "windows")]
static WINDOWS_SANDBOX_PROBE: std::sync::OnceLock<WindowsSandboxProbe> = std::sync::OnceLock::new();

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsSandboxProbe {
    pub available: bool,
    pub code: &'static str,
    #[serde(skip)]
    diagnostic: Option<String>,
}

impl WindowsSandboxProbe {
    #[cfg(any(target_os = "windows", test))]
    fn available() -> Self {
        Self {
            available: true,
            code: "available",
            diagnostic: None,
        }
    }

    fn unavailable_without_error(code: &'static str) -> Self {
        Self {
            available: false,
            code,
            diagnostic: None,
        }
    }

    #[cfg(any(target_os = "windows", test))]
    fn unavailable(code: &'static str, error: impl std::fmt::Display) -> Self {
        Self {
            available: false,
            code,
            diagnostic: Some(error.to_string()),
        }
    }

    pub(crate) fn diagnostic(&self) -> Option<&str> {
        self.diagnostic.as_deref()
    }
}

pub(crate) fn probe_windows_sandbox_host() -> std::io::Result<WindowsSandboxProbe> {
    #[cfg(target_os = "windows")]
    {
        windows::runner::probe_host()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(WindowsSandboxProbe::unavailable_without_error(
            "platform_not_windows",
        ))
    }
}

/// Product-facing probe. UI availability and command execution share one
/// cached result so a transient second probe can never make the UI promise
/// protection that the session will not apply.
pub(crate) fn probe_windows_sandbox_product() -> std::io::Result<WindowsSandboxProbe> {
    #[cfg(target_os = "windows")]
    {
        Ok(cached_windows_sandbox_probe()?.clone())
    }
    #[cfg(not(target_os = "windows"))]
    probe_windows_sandbox_host()
}

pub(crate) fn reset_windows_sandbox_capabilities() -> std::io::Result<usize> {
    #[cfg(target_os = "windows")]
    {
        windows::runner::reset_capabilities()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Windows sandbox reset is only available on Windows",
        ))
    }
}

/// Bounded variant of [`reset_windows_sandbox_capabilities`].
///
/// Shutdown callers pass a budget so a contended capability lock can never
/// consume their whole drain deadline: on timeout this returns `WouldBlock`
/// and the granted ACEs are left on the filesystem, where the next startup
/// cleanup revokes them. Skipping the revoke at shutdown is safe — the ACEs
/// only grant the FutureOS capability SID access to paths it already owns,
/// and no restricted process is alive after the drain.
///
/// Windows only, by construction: the shutdown step that calls it is a Windows
/// arm (`agent/src/service/shutdown.rs`), because the capability ACEs a reset
/// would revoke exist only there. A non-Windows stub would be a function no
/// platform calls, which is what `-D warnings` rightly refuses to let through.
#[cfg(windows)]
pub(crate) fn reset_windows_sandbox_capabilities_bounded(
    budget: std::time::Duration,
) -> std::io::Result<usize> {
    windows::runner::reset_capabilities_bounded(
        &windows::runner::capability_state_path()?,
        Some(budget),
    )
}

/// Expose the generated Seatbelt profile (for smoke tests and diagnostics).
#[cfg(target_os = "macos")]
pub fn seatbelt_profile(sandbox: &ResolvedSandbox) -> String {
    seatbelt::build_profile(sandbox)
}

// ─── Escalation (explicit model request only) ───────────────────────────

/// Set by the execution branch, not inferred from model text or stderr.
/// Presentation metadata only; both variants require the same approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EscalationTrigger {
    ModelRequest,
    SandboxFailure,
}

/// A request to execute a command outside the sandbox, raised from inside the
/// shell tool after a sandbox denial or when the model asks for it explicitly.
#[derive(Debug, Clone)]
pub struct EscalationRequest {
    pub trigger: EscalationTrigger,
    pub command: String,
    pub justification: String,
    pub failure_summary: String,
}

#[derive(Debug, Clone)]
pub enum EscalationDecision {
    Approved,
    Denied(String),
    Cancelled(String),
    ContextInvalidated(String),
}

/// Callback the RPC layer injects so an explicit model request can raise a `sandbox_escalation`
/// approval without touching RPC/UI internals. Blocks until the user decides.
pub type EscalationRequester = Arc<dyn Fn(&EscalationRequest) -> EscalationDecision + Send + Sync>;

// ─── Sandbox-denial heuristic ───────────────────────────────────────────────

/// Infer a Linux filesystem restriction from command diagnostics, not from
/// authenticated kernel events. The tools layer separately gates passive
/// retries using the private helper report; this result grants no permission.
pub fn sandbox_violation(
    sandbox: &ResolvedSandbox,
    exit_code: i32,
    output: &str,
) -> Option<linux::violation::LinuxSandboxViolation> {
    if matches!(
        sandbox.backend_receipt,
        SandboxBackendReceipt::LinuxBubblewrap { .. }
    ) {
        let digest = linux::plan::policy_digest(&sandbox.rules.snapshot()).unwrap_or_default();
        return linux::violation::classify(exit_code, output, &digest);
    }
    None
}

/// Backend-specific output heuristic. A successful overall exit can hide a
/// failed operation (for example with `|| true`) and does not trigger a retry.
pub fn looks_like_sandbox_denial(sandbox: &ResolvedSandbox, exit_code: i32, stderr: &str) -> bool {
    if exit_code == 0 {
        return false;
    }
    if matches!(
        sandbox.backend_receipt,
        SandboxBackendReceipt::LinuxBubblewrap { .. }
    ) {
        return sandbox_violation(sandbox, exit_code, stderr).is_some();
    }
    diagnostics::permission_diagnostic(stderr)
        == Some(diagnostics::PermissionDiagnostic::OperationNotPermitted)
        || stderr.to_ascii_lowercase().contains("sandbox-exec")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_powershell_wrapper_quotes_never_panic() {
        for command in [
            "powershell \"",
            "powershell '",
            "powershell -Command \"",
            "powershell -c '",
        ] {
            assert_eq!(ResolvedSandbox::normalize_shell_quoting(command).len(), 1);
        }
    }

    /// The wrapper stripper covers all three shapes a model emits: double-
    /// quoted, single-quoted (unwrapped, the quotes removed) and an unquoted
    /// `-Command` body; backtick escapes are PowerShell's own escaping and are
    /// folded into plain quotes.
    #[test]
    fn normalize_shell_quoting_strips_every_wrapper_shape() {
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("powershell 'Get-ChildItem'"),
            "Get-ChildItem"
        );
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("powershell -Command \"Get-ChildItem\""),
            "Get-ChildItem"
        );
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("powershell -c \"Get-ChildItem\""),
            "Get-ChildItem"
        );
        // No surrounding quotes → the body is taken verbatim, not truncated.
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("powershell -Command Get-ChildItem"),
            "Get-ChildItem"
        );
        // A bare `powershell <empty>` keeps the command (nothing to unwrap).
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("powershell x"),
            "x"
        );
    }

    /// Bash-style escaped JSON arguments are re-wrapped in single quotes so
    /// PowerShell parses the braces; a JSON-ish argument whose closing quote is
    /// missing is passed through untouched (never truncated); and a CJK
    /// payload survives byte-for-byte.
    #[test]
    fn normalize_shell_quoting_rewrites_bash_style_json_arguments() {
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("Write-Output \"{\\\"a\\\":1}\""),
            "Write-Output '{\"a\":1}'"
        );
        // No escapes inside → passed through verbatim.
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("Write-Output \"{plain}\""),
            "Write-Output \"{plain}\""
        );
        // Unterminated JSON-ish argument: the quote is emitted as-is and the
        // rest of the command is not swallowed (find_closing_quote → None).
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("Write-Output \"{unterminated"),
            "Write-Output \"{unterminated"
        );
        // PowerShell backtick escapes are folded into plain quotes.
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("echo `\"x`\""),
            "echo \"x\""
        );
        // CJK / emoji pass through unchanged (no byte-level mangling, no panic
        // on multi-byte chars adjacent to the rewrite).
        assert_eq!(
            ResolvedSandbox::normalize_shell_quoting("echo 中文😀"),
            "echo 中文😀"
        );
        assert_eq!(ResolvedSandbox::normalize_shell_quoting("   "), "");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn pwsh_detection_scans_the_injected_path() {
        // Absent PATH → false rather than a panic.
        assert!(!pwsh_in_path(None));
        let dir = tempfile::tempdir().unwrap();
        assert!(!pwsh_in_path(Some(dir.path().as_os_str().to_os_string())));
        std::fs::write(dir.path().join("pwsh.exe"), "").unwrap();
        assert!(pwsh_in_path(Some(dir.path().as_os_str().to_os_string())));
        // A different executable with the same stem is not PowerShell.
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("pwsh"), "").unwrap();
        assert!(!pwsh_in_path(Some(other.path().as_os_str().to_os_string())));
    }

    /// Every backend receipt reaches `boundary_json`, and the identity string
    /// is what the UI keys the "inside sandbox" badge off — an unknown backend
    /// must never be reported as `none` (which means "open").
    #[test]
    fn boundary_json_names_each_backend() {
        use linux::probe::{BwrapIdentity, LinuxSandboxProbe, LinuxSandboxProbeCode};
        let ws = temp_workspace("boundary-backends");
        // `disabled` is the Unavailable receipt by construction (the host's own
        // probe decides what `resolve` returns, which is what makes the
        // per-backend arms below worth asserting explicitly).
        let off = ResolvedSandbox::disabled(&ws);
        assert_eq!(off.boundary_json(None, false)["backend"], "none");
        assert_eq!(off.boundary_json(None, false)["sandbox_available"], false);

        let mut s = enabled(&ws);
        s.backend_receipt = SandboxBackendReceipt::MacosSeatbelt {
            executable: PathBuf::from("/usr/bin/sandbox-exec"),
        };
        let json = s.boundary_json(None, true);
        assert_eq!(json["backend"], "macos_seatbelt");
        assert_eq!(json["sandbox_available"], true);

        s.backend_receipt = SandboxBackendReceipt::LinuxBubblewrap {
            probe: LinuxSandboxProbe {
                available: true,
                code: LinuxSandboxProbeCode::Available,
                path: None,
                version: None,
                identity: Some(BwrapIdentity {
                    device: 1,
                    inode: 2,
                    size: 3,
                    modified_nanos: 4,
                }),
                capabilities: Some(linux::probe::LinuxSandboxCapabilities::baseline(true)),
                expires_at_unix_ms: None,
                diagnostic: None,
            },
        };
        assert_eq!(
            s.boundary_json(Some("denied"), false)["backend"],
            "linux_bubblewrap"
        );

        s.backend_receipt = SandboxBackendReceipt::WindowsRestricted;
        assert_eq!(s.boundary_json(None, true)["backend"], "windows_restricted");
    }

    /// `sandbox_violation` is the Linux-helper classifier and nothing else: a
    /// non-Linux receipt must return `None` even for text that looks exactly
    /// like a bwrap denial, while a Linux receipt classifies it.
    #[test]
    fn sandbox_violation_classifies_only_linux_receipts() {
        let ws = temp_workspace("violation-scope");
        // The receipt decides, never the host that resolved it: name the
        // non-Linux backends instead of taking this host's receipt. On a Linux
        // runner with a working bwrap, `enabled` resolves the very Linux receipt
        // the second half of this test expects to classify, so a fixture left to
        // the host asserts the opposite of what it says here.
        let mut manual = enabled(&ws);
        manual.backend_receipt = SandboxBackendReceipt::Unavailable;
        assert!(sandbox_violation(&manual, 1, "touch: /x: Permission denied").is_none());
        assert!(sandbox_violation(&manual, 1, "Read-only file system").is_none());
        manual.backend_receipt = SandboxBackendReceipt::MacosSeatbelt {
            executable: PathBuf::from("/usr/bin/sandbox-exec"),
        };
        assert!(sandbox_violation(&manual, 1, "touch: /x: Permission denied").is_none());
        assert!(sandbox_violation(&manual, 1, "Read-only file system").is_none());
        manual.backend_receipt = SandboxBackendReceipt::WindowsRestricted;
        assert!(sandbox_violation(&manual, 1, "touch: /x: Permission denied").is_none());

        let mut linux = enabled(&ws);
        linux.set_linux_backend_available_for_test();
        let violation = sandbox_violation(&linux, 1, "touch: /x: Permission denied")
            .expect("Linux receipt classifies the denial");
        assert!(!violation.policy_digest.is_empty());
    }

    #[test]
    fn unavailable_backend_explicitly_falls_back_to_manual() {
        assert_eq!(
            effective_tier(SandboxTier::Sandbox, &SandboxBackendReceipt::Unavailable),
            SandboxTier::Manual
        );
        assert_eq!(
            effective_tier(SandboxTier::Off, &SandboxBackendReceipt::Unavailable),
            SandboxTier::Off
        );
    }

    #[test]
    fn windows_probe_response_hides_internal_diagnostics() {
        let result = WindowsSandboxProbe::unavailable("backend_initialization_failed", "secret");
        let value = serde_json::to_value(result).unwrap();
        assert_eq!(value["available"], false);
        assert_eq!(value["code"], "backend_initialization_failed");
        assert!(value.get("diagnostic").is_none());
        assert_eq!(
            serde_json::to_value(WindowsSandboxProbe::available()).unwrap()["code"],
            "available"
        );
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn classifies_legacy_bash_probe_exit_codes() {
        assert_eq!(legacy_bash_from_exit_code(Some(0)), Some(true));
        assert_eq!(legacy_bash_from_exit_code(Some(1)), Some(false));
        assert_eq!(legacy_bash_from_exit_code(Some(2)), None);
        assert_eq!(legacy_bash_from_exit_code(None), None);
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn legacy_bash_probe_short_circuits_non_bash_shells() {
        // Name gate: non-bash shells never spawn the version probe.
        assert!(!legacy_bash_probe("/bin/sh"));
        assert!(!legacy_bash_probe("zsh"));
        assert!(!legacy_bash_probe("/usr/local/bin/fish"));
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn legacy_bash_probe_runs_real_bash_version_check() {
        // The name gate is checked first: any shell whose file name is not
        // exactly `bash` is refused without spawning anything.
        assert!(!legacy_bash_probe("sh"));
        assert!(!legacy_bash_probe("/bin/zsh"));

        // "bash" resolves via PATH; the probe spawns the real binary which
        // exits promptly with a classified status. The boolean outcome
        // depends on the host bash version — either way the probe arm ran.
        let legacy = legacy_bash_probe("bash");
        // A `false` verdict is only reachable through a probe that actually
        // ran and reported a bash 4+ version, which needs bash on PATH; a
        // missing bash stays on the conservative `unwrap_or(true)` side.
        assert!(
            legacy || on_path("bash"),
            "a non-legacy verdict must come from a bash that actually ran"
        );
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn on_path_scans_the_process_path() {
        assert!(on_path("sh"));
        assert!(!on_path("definitely-not-a-real-binary-xyz"));
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn legacy_bash_probe_times_out_and_kills_child() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("bash");
        std::fs::write(&shell, "#!/bin/sh\nexec sleep 5\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();

        let started = std::time::Instant::now();
        assert_eq!(
            probe_legacy_bash(
                &shell.to_string_lossy(),
                std::time::Duration::from_millis(25)
            ),
            None
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    fn temp_workspace(name: &str) -> String {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("futureos-sandbox-{name}-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().to_string()
    }

    fn enabled(workspace: &str) -> ResolvedSandbox {
        ResolvedSandbox::resolve(
            &SandboxPolicy {
                tier: SandboxTier::Manual,
                model_reviewer: false,
            },
            workspace,
        )
    }

    #[test]
    fn tier_maps_shell_handling() {
        let _home = crate::test_support::TestHome::new();
        let ws = temp_workspace("tiers");
        let mut manual = enabled(&ws);
        manual.backend_receipt = SandboxBackendReceipt::MacosSeatbelt {
            executable: PathBuf::from("/usr/bin/sandbox-exec"),
        };
        // Manual: shell needs approval, never OS-wrapped, even where available.
        assert!(!manual.wraps_shell());
        assert!(manual.shell_needs_approval());

        let mut sandbox = ResolvedSandbox::resolve(
            &SandboxPolicy {
                tier: SandboxTier::Sandbox,
                model_reviewer: false,
            },
            &ws,
        );
        sandbox.backend_receipt = SandboxBackendReceipt::MacosSeatbelt {
            executable: PathBuf::from("/usr/bin/sandbox-exec"),
        };
        sandbox.tier = SandboxTier::Sandbox;
        assert!(sandbox.wraps_shell());
        assert!(!sandbox.shell_needs_approval());
        // Sandbox tier without the OS sandbox falls back to shell approval.
        sandbox.backend_receipt = SandboxBackendReceipt::Unavailable;
        assert!(!sandbox.wraps_shell());
        assert!(sandbox.shell_needs_approval());

        let off = ResolvedSandbox::disabled(&ws);
        assert!(!off.enabled());
        assert!(!off.shell_needs_approval());
    }

    #[test]
    #[cfg(not(target_os = "windows"))]
    fn shell_invocation_unix_passes_command_through_to_the_resolved_shell() {
        let (program, args) = shell_invocation("echo hi; false");
        // The command is passed verbatim to `-c`; the program is the resolved
        // shell (bash/zsh/sh or an absolute $SHELL path), never fish/nu.
        assert_eq!(args, vec!["-c".to_string(), "echo hi; false".to_string()]);
        let name = program.rsplit('/').next().unwrap_or(program);
        assert!(
            matches!(name, "bash" | "zsh" | "sh"),
            "unexpected shell: {program}"
        );
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn windows_wrapper_script_captures_exit_state() {
        let script = windows_wrapper_script("Get-ChildItem");
        // chcp pollutes $LASTEXITCODE with 0 — it must be cleared before the
        // user command so a PowerShell-level failure can't masquerade as exit 0.
        assert!(script.contains("$global:LASTEXITCODE = $null"));
        // Script block (not `( … )`) so multi-statement commands parse.
        assert!(script.contains("& { Get-ChildItem } 2>&1"));
        // Native exit code passes through; $Error catches cmdlet/not-found
        // failures that never set $LASTEXITCODE.
        assert!(script.contains("exit $LASTEXITCODE"));
        assert!(script.contains("$Error.Count"));
        // Reuse the static UTF-8 encoding rather than constructing a .NET type,
        // which is forbidden by Windows PowerShell Constrained Language Mode.
        assert!(script.contains("[System.Text.Encoding]::UTF8"));
        // Each assignment is isolated so a CLM-blocked one cannot break the
        // others (`[Console]::OutputEncoding` is blocked under CLM).
        assert!(script.contains("$OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(script.contains("[Console]::OutputEncoding = [System.Text.Encoding]::UTF8"));
        assert!(script.contains("$futureosInitialErrorCount = $Error.Count"));
        assert!(script.contains("$Error.Count -gt $futureosInitialErrorCount"));
        // Progress suppressed so PS 5.1 doesn't serialize "Preparing modules…"
        // as CLIXML onto the redirected stderr we capture.
        assert!(script.contains("$ProgressPreference = 'SilentlyContinue'"));
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn shell_invocation_windows_uses_encoded_command() {
        let (program, args) = shell_invocation("Get-ChildItem");
        // pwsh when present, else Windows PowerShell 5.1 — both accept these args.
        assert!(program == "pwsh" || program == "powershell");
        // Non-interactive so a prompt can't hang the agent; profile/logo off.
        assert!(args.contains(&"-NoProfile".to_string()));
        assert!(args.contains(&"-NonInteractive".to_string()));
        // The command is the base64 payload right after -EncodedCommand.
        let enc = args
            .iter()
            .position(|a| a == "-EncodedCommand")
            .expect("has -EncodedCommand");
        let payload = &args[enc + 1];
        // The payload is base64 of the UTF-16LE wrapper script; decode and
        // confirm it round-trips to the readable wrapper.
        use base64::Engine;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .expect("valid base64");
        let utf16: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let decoded = String::from_utf16(&utf16).expect("valid utf-16");
        assert!(decoded.contains("& { Get-ChildItem } 2>&1"));
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn decode_oem_lossy_round_trips_ascii_and_cjk() {
        use windows_sys::Win32::Globalization::GetOEMCP;

        // ASCII is identical in every OEM code page.
        assert_eq!(decode_oem_lossy(b"hello"), "hello");
        assert_eq!(decode_oem_lossy(b""), "");
        // GBK (code page 936) encodes 中文 as D6 D0 CE C4. Only assert on
        // systems whose OEM code page is actually GBK; elsewhere the same
        // bytes decode differently (e.g. cp437) and this branch is skipped.
        if unsafe { GetOEMCP() } == 936 {
            assert_eq!(decode_oem_lossy(&[0xD6, 0xD0, 0xCE, 0xC4]), "中文");
        }
    }

    #[test]
    fn disabled_allows_everything() {
        let ws = temp_workspace("disabled");
        let s = ResolvedSandbox::disabled(&ws);
        assert_eq!(
            s.evaluate(Path::new("/etc/hosts"), Op::Write),
            Decision::Allow
        );
        assert!(!s.wraps_shell());
    }

    #[test]
    fn enabled_gates_writes_outside_workspace() {
        let ws = temp_workspace("enabled");
        let s = enabled(&ws);
        // In-workspace write allowed; outside asks.
        assert_eq!(
            s.evaluate(Path::new(&format!("{ws}/a.txt")), Op::Write),
            Decision::Allow
        );
        let outside = dirs::home_dir().unwrap().join("futureos-x-outside.txt");
        assert_eq!(s.evaluate(&outside, Op::Write), Decision::Ask);
        assert!(!s.write_allowed(outside.to_string_lossy().as_ref()));
    }

    #[test]
    fn session_allow_takes_effect() {
        let ws = temp_workspace("session");
        let s = enabled(&ws);
        let outside = dirs::home_dir().unwrap().join("futureos-notes");
        assert_eq!(s.evaluate(&outside, Op::Write), Decision::Ask);
        s.add_session_allow(&outside.to_string_lossy(), Op::Write);
        assert_eq!(s.evaluate(&outside, Op::Write), Decision::Allow);
    }

    #[test]
    fn denial_heuristic_only_fs_eperm() {
        let ws = temp_workspace("heuristic");
        let s = enabled(&ws);
        assert!(!looks_like_sandbox_denial(&s, 1, "error[E0308]"));
        assert!(looks_like_sandbox_denial(
            &s,
            1,
            "touch: /etc/x: Operation not permitted"
        ));
        // Network errors are NOT sandbox denials anymore (network is open).
        assert!(!looks_like_sandbox_denial(
            &s,
            6,
            "curl: (6) Could not resolve host"
        ));
    }

    // ─── SandboxTier ────────────────────────────────────────────────────────

    #[test]
    fn sandbox_tier_parse() {
        assert_eq!(SandboxTier::parse("off"), SandboxTier::Off);
        assert_eq!(SandboxTier::parse("sandbox"), SandboxTier::Sandbox);
        assert_eq!(SandboxTier::parse("manual"), SandboxTier::Manual);
        assert_eq!(SandboxTier::parse("unknown"), SandboxTier::Manual);
    }

    #[test]
    fn sandbox_tier_as_str() {
        assert_eq!(SandboxTier::Off.as_str(), "off");
        assert_eq!(SandboxTier::Manual.as_str(), "manual");
        assert_eq!(SandboxTier::Sandbox.as_str(), "sandbox");
    }

    #[test]
    fn sandbox_tier_default_is_manual() {
        assert_eq!(SandboxTier::default(), SandboxTier::Manual);
    }

    // ─── SandboxPolicy ─────────────────────────────────────────────────────

    #[test]
    fn sandbox_policy_default() {
        let policy = SandboxPolicy::default();
        assert_eq!(policy.tier, SandboxTier::Manual);
    }

    // ─── ResolvedSandbox::resolve_with_session ─────────────────────────────

    #[test]
    fn resolve_with_session_shares_rules() {
        let ws = temp_workspace("with-session");
        let session = rules::SessionRules::default();
        let s = ResolvedSandbox::resolve_with_session(
            &SandboxPolicy {
                tier: SandboxTier::Manual,
                model_reviewer: false,
            },
            &ws,
            session,
        );
        assert_eq!(s.tier, SandboxTier::Manual);
        // workspace is canonicalized (macOS /var → /private/var)
        assert!(s.workspace.to_string_lossy().contains("with-session"));
    }

    // ─── boundary_json ─────────────────────────────────────────────────────

    #[test]
    fn boundary_json_fields() {
        let ws = temp_workspace("boundary");
        let s = enabled(&ws);
        let json = s.boundary_json(Some("violation"), false);
        assert_eq!(json["violation"], "violation");
        assert_eq!(json["inside_sandbox"], false);
        assert_eq!(json["tier"], "manual");
        assert!(json["cwd"].is_string());
    }

    #[test]
    fn boundary_json_no_violation() {
        let ws = temp_workspace("boundary2");
        let s = enabled(&ws);
        let json = s.boundary_json(None, true);
        assert!(json["violation"].is_null());
        assert_eq!(json["inside_sandbox"], true);
    }

    // ─── rule_set ──────────────────────────────────────────────────────────

    #[test]
    fn rule_set_returns_the_live_rule_set_by_reference() {
        let ws = temp_workspace("ruleset");
        let s = enabled(&ws);
        let rs = s.rule_set();
        // The same resolved object is handed out, not re-resolved per call:
        // a per-call resolve would silently drop same-run session injections.
        assert!(std::ptr::eq(rs, s.rule_set()));
        // And it is the session's own rule set, not an empty default.
        assert_eq!(
            rs.evaluate(
                std::path::Path::new(&ws).join("notes.txt").as_path(),
                Op::Read
            ),
            Decision::Allow
        );
    }

    // ─── is_secret_path ────────────────────────────────────────────────────

    #[test]
    fn is_secret_path_with_workspace_files() {
        let ws = temp_workspace("secret");
        let s = enabled(&ws);
        // .env inside workspace is a built-in secret
        assert!(s.is_secret_path(Path::new(&format!("{ws}/.env"))));
        assert!(s.is_secret_path(Path::new(&format!("{ws}/.env.local"))));
        // Regular file is not
        assert!(!s.is_secret_path(Path::new(&format!("{ws}/public.txt"))));
    }

    // ─── write_allowed ─────────────────────────────────────────────────────

    #[test]
    fn write_allowed_inside_workspace() {
        let ws = temp_workspace("write-allowed");
        let s = enabled(&ws);
        assert!(s.write_allowed("test.txt"));
        assert!(s.write_allowed("subdir/test.txt"));
    }

    // ─── build_shell_command (non-escalated, non-sandboxed) ────────────────

    #[test]
    fn build_shell_command_off_tier() {
        let ws = temp_workspace("build-cmd");
        let s = ResolvedSandbox::disabled(&ws);
        let cmd = s.build_shell_command("echo hello", false);
        let std_cmd = cmd.as_std();
        let program = std_cmd.get_program().to_string_lossy().to_string();
        let name = program.rsplit('/').next().unwrap_or(&program);
        assert!(
            matches!(name, "bash" | "zsh" | "sh" | "pwsh" | "powershell"),
            "unexpected shell: {program}"
        );
    }

    #[test]
    fn build_shell_command_escalated_always_uses_shell() {
        let _home = crate::test_support::TestHome::new();
        let ws = temp_workspace("esc-cmd");
        let mut s = ResolvedSandbox::resolve(
            &SandboxPolicy {
                tier: SandboxTier::Sandbox,
                model_reviewer: false,
            },
            &ws,
        );
        s.backend_receipt = SandboxBackendReceipt::MacosSeatbelt {
            executable: PathBuf::from("/usr/bin/sandbox-exec"),
        };
        // Escalated should skip the OS sandbox
        let cmd = s.build_shell_command("echo escalated", true);
        let std_cmd = cmd.as_std();
        let program = std_cmd.get_program().to_string_lossy().to_string();
        let name = program.rsplit('/').next().unwrap_or(&program);
        assert!(
            matches!(name, "bash" | "zsh" | "sh" | "pwsh" | "powershell"),
            "escalated should use platform shell: {program}"
        );
    }

    // ─── shell_display_name / shell_supports_chain_operators ───────────────

    #[test]
    fn shell_display_name_non_empty() {
        let name = shell_display_name();
        assert!(!name.is_empty());
    }

    #[test]
    fn shell_supports_chain_operators_is_true_for_posix_shells() {
        // POSIX shells accept `&&`/`||`, so the fallback arm must report
        // support. On Windows the value is derived from the detected shell
        // (see the shell-detection tests), and this arm is a no-op claim.
        assert!(shell_supports_chain_operators() || cfg!(windows));
    }

    // ─── evaluate with enabled sandbox ─────────────────────────────────────

    #[test]
    fn evaluate_workspace_read_allowed() {
        let ws = temp_workspace("eval-read");
        let s = enabled(&ws);
        assert_eq!(
            s.evaluate(Path::new(&format!("{ws}/file.txt")), Op::Read),
            Decision::Allow
        );
    }

    #[test]
    fn evaluate_workspace_write_allowed() {
        let ws = temp_workspace("eval-write");
        let s = enabled(&ws);
        assert_eq!(
            s.evaluate(Path::new(&format!("{ws}/file.txt")), Op::Write),
            Decision::Allow
        );
    }

    #[test]
    fn evaluate_env_in_workspace_asks() {
        let ws = temp_workspace("eval-env");
        let s = enabled(&ws);
        // .env inside workspace is a built-in secret (asks even in-workspace)
        assert_eq!(
            s.evaluate(Path::new(&format!("{ws}/.env")), Op::Write),
            Decision::Ask
        );
    }

    // ─── ResolvedSandbox::default ──────────────────────────────────────────

    #[test]
    fn resolved_sandbox_default_is_disabled() {
        let s = ResolvedSandbox::default();
        assert_eq!(s.tier, SandboxTier::Off);
        assert!(!s.enabled());
    }

    // ─── coverage batch: small public-surface arms ─────────────────────────

    #[test]
    fn add_session_allow_maps_read_op() {
        let ws = temp_workspace("allow-read");
        let s = enabled(&ws);
        let target = dirs::home_dir().unwrap().join("futureos-read-allow.txt");
        // Write stays gated; a session read-allow opens reads only.
        s.add_session_allow(&target.to_string_lossy(), Op::Read);
        assert_eq!(s.evaluate(&target, Op::Read), Decision::Allow);
        assert_eq!(s.evaluate(&target, Op::Write), Decision::Ask);
    }

    #[test]
    fn sandbox_denial_heuristic_variants() {
        let ws = temp_workspace("denial-heur");
        let mut s = enabled(&ws);
        s.set_backend_available_for_test(true);
        assert!(!looks_like_sandbox_denial(&s, 0, "Operation not permitted"));
        assert!(looks_like_sandbox_denial(
            &s,
            1,
            "touch: /x: Operation not permitted"
        ));
        assert!(looks_like_sandbox_denial(
            &s,
            1,
            "sandbox-exec: deny(1) file-write"
        ));
        assert!(!looks_like_sandbox_denial(&s, 1, "file not found"));
        for diagnostic in [
            "Error: EPERM: operation not permitted, open '/outside/file'",
            "Error: EPERM: 本地化错误, open '/outside/file'",
            "code: 'EPERM'",
        ] {
            assert!(looks_like_sandbox_denial(&s, 1, diagnostic), "{diagnostic}");
            assert!(!looks_like_sandbox_denial(&s, 0, diagnostic));
        }
        for diagnostic in [
            "Error: ENOENT: no such file or directory, open '/outside/EPERM'",
            "curl: (6) Could not resolve host",
            "EPERM",
        ] {
            assert!(!looks_like_sandbox_denial(&s, 1, diagnostic));
        }
    }

    #[test]
    fn linux_denial_classification_excludes_shell_and_infrastructure_failures() {
        let ws = temp_workspace("linux-denial-heur");
        let mut sandbox = enabled(&ws);
        sandbox.set_linux_backend_available_for_test();
        assert!(looks_like_sandbox_denial(
            &sandbox,
            1,
            "touch: Permission denied"
        ));
        assert!(looks_like_sandbox_denial(
            &sandbox,
            1,
            "write: Read-only file system"
        ));
        for code in [2, 125, 126, 127] {
            assert!(!looks_like_sandbox_denial(
                &sandbox,
                code,
                "Permission denied"
            ));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_profile_is_generated_for_sandbox_tier() {
        let _home = crate::test_support::TestHome::new();
        let ws = temp_workspace("seatbelt-profile");
        let s = ResolvedSandbox::resolve(
            &SandboxPolicy {
                tier: SandboxTier::Sandbox,
                model_reviewer: false,
            },
            &ws,
        );
        let profile = seatbelt_profile(&s);
        assert!(profile.contains("deny default"));
    }

    // ─── unix shell resolution / login-shell hydration ─────────────────────

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn resolve_unix_shell_prefers_usable_shell_env() {
        // /bin/sh exists everywhere but is not bash/zsh → probe order wins.
        let sh = std::ffi::OsString::from("/bin/sh");
        assert_eq!(resolve_unix_shell(Some(sh), &|name| name == "zsh"), "zsh");
        // A bash/zsh $SHELL that resolves to a real file is used verbatim.
        let bash = std::ffi::OsString::from("/bin/bash");
        assert_eq!(resolve_unix_shell(Some(bash), &|_| false), "/bin/bash");
        // Nothing usable anywhere → POSIX sh.
        assert_eq!(resolve_unix_shell(None, &|_| false), "sh");
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn on_path_without_path_env_is_false() {
        assert!(!on_path_in(None, "bash"));
        assert!(on_path_in(Some(std::ffi::OsString::from("/bin")), "sh"));
        assert!(!on_path_in(
            Some(std::ffi::OsString::from("/bin")),
            "future-nope"
        ));
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn plan_env_merge_parses_dump_between_markers() {
        let marker = "__m__";
        // Noise lines, an empty key, and a no-`=` line are all skipped; PATH
        // is captured; an already-present var is not merged.
        let dump = format!("rc noise\n{marker}\nPATH=/a:/b\n=noval\nnoequals\nNEW_VAR=1\nEXISTING=2\n{marker}\ntrailing");
        let (path, merged) = plan_env_merge(&dump, marker, &|key| key == "EXISTING");
        assert_eq!(path, Some("/a:/b"));
        assert_eq!(merged, vec![("NEW_VAR", "1")]);
        // No marker at all → nothing to apply.
        assert_eq!(
            plan_env_merge("no markers here", marker, &|_| false),
            (None, vec![])
        );
    }

    /// Serialises the hydrate tests: they mutate the process-wide $SHELL.
    #[cfg(not(target_os = "windows"))]
    static HYDRATE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(not(target_os = "windows"))]
    fn hydrate_test_lock() -> std::sync::MutexGuard<'static, ()> {
        HYDRATE_TEST_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    #[cfg(not(target_os = "windows"))]
    fn fake_shell(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("fakesh");
        std::fs::write(&shell, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, shell)
    }

    #[cfg(not(target_os = "windows"))]
    struct ShellEnvGuard(Option<std::ffi::OsString>);

    #[cfg(not(target_os = "windows"))]
    impl ShellEnvGuard {
        fn set(path: &std::path::Path) -> Self {
            let previous = std::env::var_os("SHELL");
            std::env::set_var("SHELL", path);
            Self(previous)
        }
    }

    #[cfg(not(target_os = "windows"))]
    impl Drop for ShellEnvGuard {
        fn drop(&mut self) {
            crate::test_support::restore_env("SHELL", &self.0);
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn hydrate_skips_when_shell_spawn_fails() {
        if crate::test_support::reexec_env_test() {
            return;
        }
        let _lock = hydrate_test_lock();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .finish(),
        );
        // No pre-existing SHELL → the guard's remove-on-drop arm runs.
        std::env::remove_var("SHELL");
        let _guard = ShellEnvGuard::set(std::path::Path::new("/future-no-such-shell-xyz"));
        let path_before = std::env::var_os("PATH");
        hydrate_from_login_shell(); // must return, not panic

        // The spawn-failure arm returns before `plan_env_merge` / `set_var`, so
        // the inherited environment must come back byte-identical.
        assert_eq!(
            std::env::var_os("PATH"),
            path_before,
            "a failed shell spawn must not rewrite PATH"
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn hydrate_ignores_dump_without_marker() {
        if crate::test_support::reexec_env_test() {
            return;
        }
        let _lock = hydrate_test_lock();
        // Pre-set SHELL so the guard's restore arm with a previous value runs.
        let original = std::env::var_os("SHELL");
        std::env::set_var("SHELL", "/bin/sh");
        let (_dir, shell) = fake_shell("printf 'no markers in this output'");
        let path_before = std::env::var_os("PATH");
        {
            let _guard = ShellEnvGuard::set(&shell);
            hydrate_from_login_shell(); // dump lacks the marker → nothing applied
        }
        // A marker-less dump yields `(None, vec![])` from `plan_env_merge`, so
        // no `set_var` may run at all — PATH in particular must be untouched.
        assert_eq!(
            std::env::var_os("PATH"),
            path_before,
            "a dump with no env markers must not rewrite PATH"
        );
        // Leave the process env as we found it (parallel suites read $SHELL).
        crate::test_support::restore_env("SHELL", &original);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn hydrate_times_out_and_kills_hung_shell() {
        if crate::test_support::reexec_env_test() {
            return;
        }
        let _lock = hydrate_test_lock();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .finish(),
        );
        let (_dir, shell) = fake_shell("exec sleep 30");
        let path_before = std::env::var_os("PATH");
        let _guard = ShellEnvGuard::set(&shell);
        let started = std::time::Instant::now();
        hydrate_from_login_shell(); // 5s timeout → kill → return

        // The timeout arm returns before any env is applied, so PATH must be
        // untouched; and the call must not wait out the 30s the fake shell
        // would otherwise keep its stdout open for.
        assert_eq!(
            std::env::var_os("PATH"),
            path_before,
            "a timed-out hydration must not rewrite PATH"
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(20),
            "the 5s timeout must fire instead of waiting for the hung shell: {elapsed:?}"
        );
    }

    /// The merge contract, asserted against a dump shaped exactly like a real
    /// login shell's. Applied directly instead of through a spawned shell:
    /// production's spawn is best-effort (a refused, hung or truncated shell is
    /// skipped silently by design), so asserting a merge *through* it makes the
    /// test depend on the host's scheduler. It failed that way once in three
    /// runs under load — `Err(NotPresent)`, while the three spawn-path tests
    /// beside it stayed green, which is what pins the mechanism to the spawn
    /// rather than to the merge (`docs/testing/module-agent-core.md` §7.7).
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn hydrate_merges_env_from_login_shell_dump() {
        if crate::test_support::reexec_env_test() {
            return;
        }
        let _lock = hydrate_test_lock();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(std::io::sink)
                .finish(),
        );
        // PATH is re-set to its CURRENT value (no effective change, safe for
        // parallel tests); the unique var must be absent beforehand to merge,
        // while a var this process already has keeps its own value.
        std::env::remove_var("FUTURE_HYDRATE_MERGE_TEST");
        std::env::set_var("FUTURE_HYDRATE_KEEP_TEST", "kept");
        let current_path = std::env::var("PATH").unwrap_or_default();
        let dump = format!(
            "rc noise\n{ENV_DUMP_MARKER}\nPATH={current_path}\nFUTURE_HYDRATE_MERGE_TEST=merged\nFUTURE_HYDRATE_KEEP_TEST=clobbered\n{ENV_DUMP_MARKER}\ntrailing rc noise"
        );
        apply_env_dump(&dump, "fakesh");
        assert_eq!(
            std::env::var("FUTURE_HYDRATE_MERGE_TEST").as_deref(),
            Ok("merged")
        );
        assert_eq!(
            std::env::var("FUTURE_HYDRATE_KEEP_TEST").as_deref(),
            Ok("kept"),
            "a var this process already has must not be overwritten (additive merge)"
        );
        assert_eq!(std::env::var("PATH").unwrap_or_default(), current_path);
        std::env::remove_var("FUTURE_HYDRATE_MERGE_TEST");
        std::env::remove_var("FUTURE_HYDRATE_KEEP_TEST");
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn reap_with_grace_kills_a_shell_that_lingers_after_closing_stdout() {
        // stdout hit EOF (the env dump is complete) but the process keeps
        // running; the post-dump wait must stay bounded instead of blocking
        // until the shell exits on its own.
        let (_dir, shell) = fake_shell("printf 'dump'; exec 1>&-; sleep 30");
        let mut child = std::process::Command::new(&shell)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdout = child.stdout.take().unwrap();
            let mut buf = String::new();
            std::io::Read::read_to_string(&mut stdout, &mut buf).unwrap();
            assert_eq!(buf, "dump");
        }
        let started = std::time::Instant::now();
        reap_with_grace(&mut child, std::time::Duration::from_millis(100));
        assert!(child.try_wait().unwrap().is_some());
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    /// The timeout arm of the hydration wait: the shell is killed and reaped
    /// through the bounded poll, never through a blocking `wait()`. A shell
    /// stuck in an uninterruptible syscall cannot be simulated portably, so the
    /// contract asserted here is the reachable half — the kill is delivered and
    /// the call still returns immediately instead of waiting the process out.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn kill_and_reap_returns_without_waiting_out_the_child() {
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exec sleep 30"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        kill_and_reap(&mut child);
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "kill_and_reap must be bounded, took {elapsed:?}"
        );
        assert!(
            child.try_wait().unwrap().is_some(),
            "a killed shell must be reaped"
        );
        assert!(child.try_wait().unwrap().is_some(), "reaping is idempotent");
    }
    /// Falsifier for the registration that carries the shell tool's Linux
    /// helper-report block (`tools/shell/execution.rs`: the `expects_report` guard
    /// and the report reading/formatting below it).
    ///
    /// Those lines run only when `prepare_shell_for_cwd` hands the tool a
    /// `ShellBackend::LinuxBubblewrap` boundary, and the backend selection is a
    /// `cfg` split, not a runtime choice: on macOS the arm at the top of
    /// `prepare_shell_for_cwd_with_cancel` returns `seatbelt::prepare(..)`, while the
    /// `LinuxBubblewrap` receipt is only consulted under `#[cfg(target_os = "linux")]`.
    /// This test pins that even a receipt which *claims* Linux (the test seam the
    /// Linux tests use) cannot make the macOS build route to Linux — so no test on
    /// this host can reach the block, while a Linux build can.
    ///
    /// If this ever fails, the registration must be revisited rather than relaxed:
    /// a macOS build that can produce a Linux boundary would make those lines
    /// reachable here, and they would then need real coverage.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_shell_tool_cannot_see_a_linux_boundary_on_a_non_linux_build() {
        let _home = crate::test_support::TestHome::new();
        let ws = temp_workspace("linux-boundary-cfg");
        let mut sandbox = ResolvedSandbox::resolve(
            &SandboxPolicy {
                tier: SandboxTier::Sandbox,
                model_reviewer: false,
            },
            &ws,
        );
        sandbox.set_linux_backend_available_for_test();
        assert!(
            sandbox.wraps_shell(),
            "the seam must look like an active sandbox, or the test proves nothing"
        );
        let linux_receipt = matches!(
            sandbox.backend_receipt,
            SandboxBackendReceipt::LinuxBubblewrap { .. }
        );
        assert!(
            linux_receipt,
            "the seam installs a Linux receipt, which is the premise of the check"
        );
        let prepared = sandbox
            .prepare_shell_for_cwd("true", false, std::path::Path::new(&ws))
            .expect("a resolvable sandbox must prepare a shell");
        assert_ne!(
            prepared.boundary.backend,
            crate::sandbox::backend::ShellBackend::LinuxBubblewrap,
            "the macOS build must route to seatbelt, never to the Linux helper"
        );
        assert_eq!(
            prepared.boundary.backend,
            crate::sandbox::backend::ShellBackend::MacosSeatbelt
        );
        std::fs::remove_dir_all(ws).ok();
    }
}
