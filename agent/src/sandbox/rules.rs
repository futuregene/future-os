//! Path-based approval rules (docs/internals/desktop/SANDBOX/COMMON.md).
//!
//! Every approval decision is about a file-path access: given a path and an
//! operation (read/write), walk the rule layers top-to-bottom and return the
//! first matching verdict `Ask | Allow | Deny`. Network is unrestricted and
//! commands are not matched — only file access.
//!
//! Layers (highest priority first):
//!
//! 0. built-in security overrides — rule-file writes → deny; app credential
//!    files → read+write deny (unoverridable)
//! 1. guards — secret/credential paths (`.env`, `*.pem`, `~/.ssh` …) → ask,
//!    unoverridable by the user layers below (a broad allow can't un-gate a
//!    secret; secrets are "allow once" only)
//! 2. session — runtime "allow in this workspace/chat", current run
//! 3. workspace rule file — `${WS}/.future/approval_rule.json`
//! 4. user rule file — `<future home>/approval_rule.json` (`~/.future/…` by
//!    default, `FUTURE_HOME` when the instance is redirected)
//! 5. system default — writes to the MCP runtime directory
//! - fallback: read → allow; write → in workspace/temp ? allow : ask

use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use regex::{Regex, RegexBuilder};
use serde::Deserialize;

use super::paths;

/// Shared, mutable session rules — runtime "allow in this workspace/chat"
/// injections that take effect for the rest of the current run without waiting
/// for the rule file to be re-read next prompt.
pub type SessionRules = Arc<Mutex<Vec<PathRule>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    Write,
    Both,
}

impl Access {
    pub fn parse(value: &str) -> Self {
        match value {
            "read" => Self::Read,
            "write" => Self::Write,
            _ => Self::Both,
        }
    }

    fn covers(&self, op: Op) -> bool {
        matches!(
            (self, op),
            (Access::Both, _) | (Access::Read, Op::Read) | (Access::Write, Op::Write)
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Ask,
    Allow,
    Deny,
}

impl Decision {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "ask" => Some(Self::Ask),
            "allow" => Some(Self::Allow),
            "deny" => Some(Self::Deny),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleLayer {
    Override,
    Execution,
    Guard,
    Session,
    Workspace,
    User,
    SystemDefault,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuleMatcherSnapshot {
    Literal {
        path: PathBuf,
    },
    Subtree {
        lexical: PathBuf,
        canonical: PathBuf,
    },
    Glob {
        pattern: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RuleSnapshot {
    pub matcher: RuleMatcherSnapshot,
    pub access: Access,
    pub decision: Decision,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RuleLayerSnapshot {
    pub layer: RuleLayer,
    pub rules: Vec<RuleSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RuleSetSnapshot {
    pub workspace: PathBuf,
    pub temp_roots: Vec<PathBuf>,
    pub layers: Vec<RuleLayerSnapshot>,
    pub resolution_errors: Vec<String>,
}

/// A compiled path matcher. No-wildcard patterns match the path itself and its
/// whole subtree (`~/.ssh` covers `~/.ssh` and everything under it); wildcard
/// patterns match by glob (`*` within a segment, `**` across segments, `?` one
/// char).
#[derive(Debug, Clone)]
enum Matcher {
    #[cfg_attr(windows, allow(dead_code))]
    Literal(PathBuf),
    /// Lexical and canonical forms are both retained so native sandboxes can
    /// protect a symlink entry as well as its target.
    Subtree {
        lexical: PathBuf,
        canonical: PathBuf,
    },
    /// Original absolute glob plus its anchored regex.
    Glob { pattern: String, regex: Regex },
}

#[derive(Debug, Clone)]
pub struct PathRule {
    matcher: Matcher,
    access: Access,
    decision: Decision,
}

impl PathRule {
    fn matches(&self, path: &Path, op: Op) -> bool {
        if !self.access.covers(op) {
            return false;
        }
        match &self.matcher {
            Matcher::Literal(target) => path == target,
            Matcher::Subtree { lexical, canonical } => {
                paths::path_within(path, lexical) || paths::path_within(path, canonical)
            }
            Matcher::Glob { regex, .. } => {
                let path = path.to_string_lossy();
                #[cfg(windows)]
                let path = path.replace('\\', "/");
                regex.is_match(&path)
            }
        }
    }

    /// Build a rule from an already absolute pattern (tilde/relative resolved).
    fn new(abs_pattern: &str, access: Access, decision: Decision) -> Self {
        Self {
            matcher: compile_matcher(abs_pattern),
            access,
            decision,
        }
    }
}

/// Resolve `raw` to an absolute pattern: expand `~`, and join a relative
/// pattern onto `base` (the workspace root). Glob metacharacters are preserved.
fn absolutize(base: &Path, raw: &str) -> String {
    let expanded = paths::expand_tilde(raw);
    if expanded.is_absolute() {
        expanded.to_string_lossy().into_owned()
    } else {
        base.join(expanded).to_string_lossy().into_owned()
    }
}

fn has_glob(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

/// Longest rule pattern accepted from any source that carries arbitrary text: a
/// rule file's `path` field, and a client-supplied "allow in this workspace"
/// pattern. The bound is on the **byte length of the pattern itself**
/// (`str::len`), not on a path length — a pattern is a glob, which need not
/// name any single filesystem object.
///
/// 4096 is a generous round bound, not a platform constant, and is deliberately
/// **not** a `PATH_MAX` claim: the two are different quantities, and `PATH_MAX`
/// is not 4096 everywhere (1024 on macOS — measured on this host via
/// `getconf PATH_MAX /` — 4096 on Linux, 260/32767 on Windows), while the
/// platforms that motivated this bound are macOS and Windows. As a bound on a
/// pattern it sits well above macOS's `PATH_MAX`, so no path nameable there is
/// refused, and it keeps a wide margin below the size at which the glob→regex
/// compile was measured to fail (~64x). Windows extended-length paths can name
/// more than 4096 bytes; a pattern that long is refused rather than compiled,
/// which is the fail-closed direction.
///
/// The bound exists because the glob→regex compile below builds a
/// case-insensitive program on macOS and Windows whose size grows with the
/// literal text in the pattern: a 262 145-character pattern already fails
/// `RegexBuilder::build` with `CompiledTooBig(10485760)` (measured; the old
/// `.expect()` turned that into a process panic, aborting the agent — and on the
/// startup path, before it could serve anything). Refusing the pattern is the
/// fail-closed answer: a rule file records a resolution error, which every
/// sandbox compiler rejects, and a session grant is simply not created. The
/// refusal is worded as a size error; see [`rule_pattern_rejection`].
pub const MAX_RULE_PATTERN_BYTES: usize = 4096;

/// The rejection reason for a pattern the rule layer refuses to compile, or
/// `None` when the pattern is acceptable.
fn rule_pattern_rejection(pattern: &str) -> Option<String> {
    (pattern.len() > MAX_RULE_PATTERN_BYTES).then(|| {
        format!(
            "rule pattern is {} bytes, over the {MAX_RULE_PATTERN_BYTES}-byte limit; the rule is refused rather than compiled",
            pattern.len()
        )
    })
}

fn compile_matcher(abs_pattern: &str) -> Matcher {
    if !has_glob(abs_pattern) {
        let lexical = PathBuf::from(abs_pattern);
        return Matcher::Subtree {
            canonical: paths::canonicalize_lenient(&lexical),
            lexical,
        };
    }
    // Canonicalize the leading non-glob prefix (symlink-correct), keep the
    // globbed remainder verbatim, then compile to an anchored regex.
    let mut prefix = PathBuf::new();
    let mut rest = PathBuf::new();
    let mut glob_started = false;
    for component in Path::new(abs_pattern).components() {
        glob_started |= has_glob(&component.as_os_str().to_string_lossy());
        if glob_started {
            rest.push(component.as_os_str());
        } else {
            prefix.push(component.as_os_str());
        }
    }
    let full = paths::canonicalize_lenient(&prefix)
        .join(rest)
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let full = full.replace('\\', "/");
    Matcher::Glob {
        pattern: full.clone(),
        regex: build_glob_regex(&full),
    }
}

/// Convert a glob to an anchored regex. `**` matches across `/`, `*` within a
/// segment, `?` one non-`/` char. Case-insensitive on macOS (APFS default) and
/// Windows (NTFS default), matching [`paths::path_within`] for literal rules.
/// Infallible: every regex metacharacter is escaped or rewritten below, so
/// the builder can only fail on a regex-crate regression.
fn build_glob_regex(glob: &str) -> Regex {
    let mut re = String::from("^");
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next();
                    // Paths may contain newlines. Keep the flag in the
                    // expression itself, using syntax Seatbelt also accepts.
                    re.push_str("(.|\n)*");
                    // Collapse `/**/` so `a/**/b` also matches `a/b`.
                    if chars.peek() == Some(&'/') {
                        chars.next();
                    }
                    continue;
                }
                re.push_str("[^/]*");
            }
            '?' => re.push_str("[^/]"),
            '.' | '+' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' | '\\' => {
                re.push('\\');
                re.push(c);
            }
            _ => re.push(c),
        }
    }
    re.push('$');
    // The pattern reaching this point is bounded by `MAX_RULE_PATTERN_BYTES` at
    // every admission that carries arbitrary text (rule files, session grants),
    // and the built-in rule patterns are constants joined to a workspace path
    // (bounded by `PATH_MAX`): the largest accepted pattern compiles to well
    // under the 10 MiB program ceiling, which
    // `the_largest_accepted_pattern_still_compiles_and_one_more_is_refused` pins.
    // An unbounded pattern would fail with `CompiledTooBig` — see that
    // constant's comment for the measured case and why refusing beats panicking.
    RegexBuilder::new(&re)
        .case_insensitive(cfg!(any(target_os = "macos", windows)))
        .build()
        .expect("pattern length is bounded at admission; the escaping above cannot fail")
}

// ─── Rule file parsing ──────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct RuleFile {
    #[serde(default)]
    rules: Vec<RawRule>,
}

#[derive(Debug, Deserialize)]
struct RawRule {
    path: Option<String>,
    #[serde(default)]
    access: Option<String>,
    action: Option<String>,
}

/// Parse a rule file's JSON into rules resolved against `workspace`. Returns
/// `None` (and lets the caller log/skip the layer) when the file is missing or
/// malformed — never fails the run, never fails open.
pub fn parse_rule_file(contents: &str, workspace: &Path) -> Option<Vec<PathRule>> {
    parse_rule_file_diagnostics(contents, workspace, &mut Vec::new())
}

fn parse_rule_file_diagnostics(
    contents: &str,
    workspace: &Path,
    errors: &mut Vec<String>,
) -> Option<Vec<PathRule>> {
    let parsed: RuleFile = serde_json::from_str(contents).ok()?;
    let rules = parsed
        .rules
        .into_iter()
        .enumerate()
        .filter_map(|(index, raw)| {
            let access = raw
                .access
                .as_deref()
                .unwrap_or("both")
                .trim()
                .to_ascii_lowercase();
            let action = raw
                .action
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if raw.path.as_ref().is_none_or(|p| p.is_empty())
                || !matches!(access.as_str(), "read" | "write" | "both")
                || Decision::parse(&action).is_none()
            {
                let error = format!(
                    "approval rule {} ignored: missing path or invalid access/action",
                    index + 1
                );
                tracing::warn!("{error}");
                errors.push(error);
                return None;
            }
            let path = raw.path?;
            if let Some(reason) = rule_pattern_rejection(&path) {
                let error = format!("approval rule {} ignored: {reason}", index + 1);
                tracing::warn!("{error}");
                errors.push(error);
                return None;
            }
            let decision = Decision::parse(&action)?;
            let access = Access::parse(&access);
            Some(PathRule::new(
                &absolutize(workspace, &path),
                access,
                decision,
            ))
        })
        .collect();
    Some(rules)
}

/// Load and parse a rule file from disk. Missing file → empty (no rules).
/// Present-but-broken → `Err` with the reason (caller logs + skips the layer).
pub fn load_rule_file(path: &Path, workspace: &Path) -> Result<Vec<PathRule>, String> {
    load_rule_file_diagnostics(path, workspace, &mut Vec::new())
}

fn load_rule_file_diagnostics(
    path: &Path,
    workspace: &Path,
    errors: &mut Vec<String>,
) -> Result<Vec<PathRule>, String> {
    match std::fs::read_to_string(path) {
        Ok(contents) => parse_rule_file_diagnostics(&contents, workspace, errors)
            .ok_or_else(|| format!("malformed rule file: {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(error) => Err(format!("unreadable rule file {}: {error}", path.display())),
    }
}

// ─── Built-in layers ────────────────────────────────────────────────────────

/// Layer 0: security overrides, unoverridable by any user layer.
/// - Rule files: WRITE denied (so the agent can't rewrite its own rules to
///   escalate) but readable.
/// - The app's own credential/config files: READ+WRITE denied — the agent has
///   no legitimate reason to touch its own API keys / provider configs.
///   (auth.json is TEMPORARILY allowed for testing — see the block below;
///   the hard-deny blocks the official `future` CLI used by skills.
///   models.json stays denied.)
pub fn builtin_overrides(workspace: &Path, home: Option<&Path>) -> Vec<PathRule> {
    let mut rules = vec![PathRule::new(
        &workspace
            .join(".future/approval_rule.json")
            .to_string_lossy(),
        Access::Write,
        Decision::Deny,
    )];
    // The app's own state root is `~/.future`, plus the redirect when this
    // instance runs isolated (`FUTURE_HOME`). The
    // default root stays denied either way: a redirected instance must not
    // become a way to rewrite the real user's rule file or credentials.
    let mut state_roots: Vec<std::path::PathBuf> =
        home.map(|home| home.join(".future")).into_iter().collect();
    if let Some(redirected) = crate::utils::future_home_override() {
        state_roots.push(redirected);
    }
    for state_root in &state_roots {
        rules.push(PathRule::new(
            &state_root.join("approval_rule.json").to_string_lossy(),
            Access::Write,
            Decision::Deny,
        ));
    }
    // NOTE: auth.json is TEMPORARILY allowed (omitted from the deny list
    // below). Re-add it once the trusted-CLI credential-access story is
    // designed.
    //
    // Background: skills sometimes shell out to our official `future` CLI,
    // which legitimately reads `~/.future/agent/auth.json`. With a hard-deny
    // in place, `future` is blocked inside the Seatbelt sandbox (this
    // override is layer-0, unoverridable by any user approval rule), so
    // those skill flows fail during testing.
    //
    // We WANT to trust `future` specifically without opening auth.json to
    // arbitrary shell commands — but a shared sandbox can't distinguish
    // `future` from a sibling `cat` in the same command, so per-binary
    // trust isn't expressible here. The proper fix is a dedicated
    // credential channel (agent injects a short-lived scoped token via env,
    // or `future` reverse-requests the key from the agent over a socket
    // with peer-credential verification), not a path allow-hole. This is
    // the tracked auth.json follow-up, intentionally not scheduled yet;
    // see docs/internals/desktop/SANDBOX/COMMON.md §3.1.
    //
    // Omitting this override can expose auth.json to arbitrary reads; it
    // does not add an unconditional write allow (other rules/roots still
    // apply). This testing exception is not a trusted credential channel.
    // models.json stays denied.
    for cred in [
        // "agent/auth.json",      // TEMPORARILY allowed — see above
        "agent/models.json",
        // "agent-app/auth.json",  // TEMPORARILY allowed — see above
        "agent-app/models.json",
    ] {
        for state_root in &state_roots {
            rules.push(PathRule::new(
                &state_root.join(cred).to_string_lossy(),
                Access::Both,
                Decision::Deny,
            ));
        }
    }
    rules
}

/// Layer 1 (guards): credential/secret paths → ask. These sit ABOVE the user
/// rule files, so a broad allow (`src/config/*`) can never silently un-gate a
/// secret that lands in that directory. Secrets are therefore "allow once"
/// only — never persistently allowed (a deliberate safety/simplicity choice,
/// docs/internals/desktop/SANDBOX/COMMON.md). Temp dirs are NOT here — they're part of
/// the writable fallback, so they never shadow a secret.
pub fn builtin_guards(workspace: &Path, home: Option<&Path>) -> Vec<PathRule> {
    let mut rules = Vec::new();

    // Home-level credential / privacy paths → ask.
    if let Some(home) = home {
        const HOME_SECRETS: &[&str] = &[
            ".ssh",
            ".gnupg",
            ".npmrc",
            ".pypirc",
            ".cargo/credentials",
            ".cargo/credentials.toml",
            ".gem/credentials",
            ".netrc",
            ".git-credentials",
            ".env",
            ".aws",
            ".azure",
            ".config/gcloud",
            ".terraform.d",
            ".kube/config",
            ".docker/config.json",
            ".config/gh",
            "Library/Keychains",
        ];
        for rel in HOME_SECRETS {
            rules.push(PathRule::new(
                &home.join(rel).to_string_lossy(),
                Access::Both,
                Decision::Ask,
            ));
        }
    }

    // Workspace-internal secrets → ask (glob, relative to workspace).
    const WORKSPACE_SECRETS: &[&str] = &[
        ".env",
        ".env.*",
        "**/*.pem",
        "**/*.key",
        "**/*.p12",
        "**/id_rsa*",
    ];
    for pat in WORKSPACE_SECRETS {
        rules.push(PathRule::new(
            &absolutize(workspace, pat),
            Access::Both,
            Decision::Ask,
        ));
    }

    rules
}

/// Canonicalized temp roots ($TMPDIR + /tmp).
pub fn temp_roots() -> Vec<PathBuf> {
    // `mut` is only exercised by the `#[cfg(unix)]` push below; on Windows that
    // block is compiled out, so silence the otherwise-unused `mut` there.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut roots = vec![paths::canonicalize_lenient(&std::env::temp_dir())];
    #[cfg(unix)]
    {
        let slash_tmp = paths::canonicalize_lenient(Path::new("/tmp"));
        if !roots.contains(&slash_tmp) {
            roots.push(slash_tmp);
        }
    }
    roots
}

// ─── Rule set + evaluation ──────────────────────────────────────────────────

/// The fully-resolved, ordered rule layers for one session/workspace.
/// Priority (highest first): overrides > execution > guards > session >
/// workspace > user > system default > fallback. Guards sit above user rules and can't be
/// overridden by a broad allow.
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    pub workspace: PathBuf,
    /// Canonicalized temp roots — writable via the fallback (not a rule, so
    /// they can't shadow a secret ask).
    temp_roots: Vec<PathBuf>,
    overrides: Vec<PathRule>,
    guards: Vec<PathRule>,
    execution: Vec<PathRule>,
    session: SessionRules,
    workspace_rules: Vec<PathRule>,
    user_rules: Vec<PathRule>,
    sandbox_mcp_dir: Option<PathBuf>,
    resolution_errors: Vec<String>,
}

impl RuleSet {
    pub fn resolve(workspace: &Path) -> Self {
        Self::resolve_with_session(workspace, Arc::new(Mutex::new(vec![])))
    }

    /// Resolve, sharing `session` so runtime injections (same-run "allow in
    /// this workspace") are visible to the live sandbox.
    pub fn resolve_with_session(workspace: &Path, session: SessionRules) -> Self {
        let home = crate::utils::home_dir_opt();
        // The user rule file lives in the FutureOS home: the default
        // `~/.future`, or the `FUTURE_HOME` redirect an isolated instance runs
        // with (its own rules, not the default instance's).
        let user_rule_file = crate::utils::future_home_opt().map(|h| h.join("approval_rule.json"));
        Self::resolve_impl(
            workspace,
            home.as_deref(),
            user_rule_file.as_deref(),
            session,
        )
    }

    /// Test-only constructor: uses the real home for built-in guards (tests
    /// assert on paths like `~/.ssh/id_rsa`), but points the user-rule layer
    /// at a nonexistent file so the developer machine's real
    /// `~/.future/approval_rule.json` can never leak into a test outcome.
    /// Reading mutable machine-global state made these tests flaky.
    #[cfg(test)]
    fn resolve_isolated(workspace: &Path) -> Self {
        let home = dirs::home_dir();
        let stub = workspace.join(".future/user-rules-that-do-not-exist.json");
        Self::resolve_impl(
            workspace,
            home.as_deref(),
            Some(&stub),
            Arc::new(Mutex::new(vec![])),
        )
    }

    /// Test-only constructor with an explicit home: captures `home` ONCE so a
    /// test can assert on the same home the rules were resolved with. Immune
    /// to other tests mutating `$HOME`/`USERPROFILE` concurrently (see the
    /// TestHome helper in `rpc::commands`), which used to make the
    /// credential-guard tests flaky under parallel test execution.
    #[cfg(test)]
    pub(crate) fn resolve_isolated_with_home(workspace: &Path, home: &Path) -> Self {
        let stub = workspace.join(".future/user-rules-that-do-not-exist.json");
        Self::resolve_impl(
            workspace,
            Some(home),
            Some(&stub),
            Arc::new(Mutex::new(vec![])),
        )
    }

    /// Full constructor with an injectable user-rule file path.
    fn resolve_impl(
        workspace: &Path,
        home: Option<&Path>,
        user_rule_file: Option<&Path>,
        session: SessionRules,
    ) -> Self {
        let workspace = paths::canonicalize_lenient(workspace);

        let mut resolution_errors = Vec::new();
        let workspace_rules = match load_rule_file_diagnostics(
            &workspace.join(".future/approval_rule.json"),
            &workspace,
            &mut resolution_errors,
        ) {
            Ok(rules) => rules,
            Err(error) => {
                tracing::warn!("{error}");
                resolution_errors.push(error);
                vec![]
            }
        };
        let user_rules = match user_rule_file {
            Some(file) => {
                match load_rule_file_diagnostics(file, &workspace, &mut resolution_errors) {
                    Ok(rules) => rules,
                    Err(error) => {
                        tracing::warn!("{error}");
                        resolution_errors.push(error);
                        vec![]
                    }
                }
            }
            None => vec![],
        };

        Self {
            temp_roots: temp_roots(),
            overrides: builtin_overrides(&workspace, home),
            guards: builtin_guards(&workspace, home),
            execution: Vec::new(),
            session,
            workspace_rules,
            user_rules,
            sandbox_mcp_dir: None,
            resolution_errors,
            workspace,
        }
    }

    pub(crate) fn prepare_sandbox_mcp(&mut self, home: &Path) {
        use super::mcp_storage::{initialize_sandbox_mcp, provision_sandbox_mcp_dir};

        let registry_overlaps_writable_root = self.protect_mcp_registry(home);
        if let Some(default_home) = crate::utils::home_dir_opt().map(|path| path.join(".future")) {
            if paths::canonicalize_lenient(&default_home) != paths::canonicalize_lenient(home) {
                self.protect_mcp_registry(&default_home);
            }
        }
        if let Err(error) = initialize_sandbox_mcp(home) {
            tracing::warn!(home = %home.display(), %error, "could not prepare the shared MCP registry");
            return;
        }
        if registry_overlaps_writable_root {
            return;
        }
        match provision_sandbox_mcp_dir(home) {
            Ok(path) => self.sandbox_mcp_dir = Some(path),
            Err(error) => {
                tracing::warn!(home = %home.display(), %error, "sandbox MCP runtime directory is unavailable")
            }
        }
    }

    fn protect_mcp_registry(&mut self, home: &Path) -> bool {
        use super::mcp_storage::{user_mcp_config_path, SANDBOX_MIGRATION_MARKER};

        let registry = user_mcp_config_path(home);
        let parent = registry.parent().expect("MCP registry directory");
        let canonical = paths::canonicalize_lenient(parent);
        let writable_ancestor = canonical
            .ancestors()
            .filter(|path| self.evaluate(path, Op::Write) == Decision::Allow)
            .last();
        let mut protected = vec![
            (home.join("mcp.json"), Access::Write),
            (registry.clone(), Access::Write),
            (registry.with_extension("json.lock"), Access::Both),
            (parent.join(SANDBOX_MIGRATION_MARKER), Access::Write),
        ];
        if let Some(ancestor) = writable_ancestor {
            protected.push((canonical.clone(), Access::Write));
            // A process with write access on an ancestor could move an
            // entire subtree without modifying the protected file itself.
            // Linux directory mounts and Windows ACLs carve out a subtree.
            // On macOS, deny writes to each ancestor directory itself so
            // unrelated siblings remain writable.
            #[cfg(target_os = "macos")]
            self.overrides.extend(
                canonical
                    .ancestors()
                    .skip(1)
                    .take_while(|path| *path != ancestor)
                    .map(|path| PathRule {
                        matcher: Matcher::Literal(path.to_path_buf()),
                        access: Access::Write,
                        decision: Decision::Deny,
                    }),
            );
            #[cfg(not(target_os = "macos"))]
            if let Some(first) = canonical
                .strip_prefix(ancestor)
                .ok()
                .and_then(|relative| relative.components().next())
            {
                let branch = ancestor.join(first);
                if branch != canonical {
                    protected.push((branch, Access::Write));
                }
            }
        }
        self.overrides
            .extend(protected.into_iter().map(|(lexical, access)| PathRule {
                matcher: Matcher::Subtree {
                    canonical: paths::canonicalize_lenient(&lexical),
                    lexical,
                },
                access,
                decision: Decision::Deny,
            }));
        writable_ancestor.is_some()
    }

    pub(crate) fn sandbox_mcp_dir(&self) -> Option<&Path> {
        self.sandbox_mcp_dir.as_deref()
    }

    /// A single-command grant cannot erase any explicit deny, even one below an ask guard.
    #[cfg(not(windows))]
    pub(crate) fn explicitly_denied(&self, path: &Path, op: Op) -> bool {
        self.profile_layers()
            .iter()
            .flatten()
            .any(|rule| rule.decision == Decision::Deny && rule.matches(path, op))
    }

    /// Isolated per-execution rules. Never mutate the shared session allow list.
    #[cfg(not(windows))]
    pub(crate) fn with_execution_grants(
        &self,
        targets: &[super::file_request::FileTarget],
    ) -> Self {
        let mut rules = self.clone();
        rules.session = Arc::new(Mutex::new(self.session.lock().clone()));
        if targets.is_empty() {
            return rules;
        }
        // Explicit deny rules remain above grants, including nested carveouts.
        for layer in self.profile_layers() {
            rules.overrides.extend(
                layer
                    .into_iter()
                    .filter(|rule| rule.decision == Decision::Deny),
            );
        }
        rules.execution = targets
            .iter()
            .map(|target| PathRule {
                matcher: match target.scope {
                    super::windows_request::WriteScope::File => {
                        Matcher::Literal(target.path.clone())
                    }
                    super::windows_request::WriteScope::Subtree => Matcher::Subtree {
                        lexical: target.path.clone(),
                        canonical: target.path.clone(),
                    },
                },
                access: target.access,
                decision: Decision::Allow,
            })
            .collect();
        rules
    }

    /// Add a runtime allow rule (same-run "allow in this workspace/chat").
    /// Add a session rule, refusing a pattern the glob compiler cannot be trusted
    /// with (see [`MAX_RULE_PATTERN_BYTES`]). Returns whether the rule was added.
    pub fn add_session_rule(&self, abs_pattern: &str, access: Access, decision: Decision) -> bool {
        if let Some(reason) = rule_pattern_rejection(abs_pattern) {
            tracing::warn!("session rule refused: {reason}");
            return false;
        }
        self.session
            .lock()
            .push(PathRule::new(abs_pattern, access, decision));
        true
    }

    /// Whether `path` matches a built-in secret guard (either op). Used to
    /// suppress the "allow in this workspace" persistence for secret files.
    pub fn is_secret_path(&self, path: &Path) -> bool {
        self.guards
            .iter()
            .any(|rule| rule.matches(path, Op::Read) || rule.matches(path, Op::Write))
    }

    /// Evaluate a file access. `path` should already be canonicalized by the
    /// caller (tools canonicalize before calling).
    pub fn evaluate(&self, path: &Path, op: Op) -> Decision {
        let session = self.session.lock();
        let session_slice: &[PathRule] = session.as_slice();
        for layer in [
            self.overrides.as_slice(),
            self.execution.as_slice(),
            self.guards.as_slice(),
            session_slice,
            self.workspace_rules.as_slice(),
            self.user_rules.as_slice(),
        ] {
            for rule in layer {
                if rule.matches(path, op) {
                    return rule.decision;
                }
            }
        }
        // Fallback: reads open; writes allowed inside the workspace or temp.
        match op {
            Op::Read => Decision::Allow,
            Op::Write => {
                let writable = self
                    .sandbox_mcp_dir()
                    .is_some_and(|root| paths::path_within(path, root))
                    || paths::path_within(path, &self.workspace)
                    || self.temp_roots.iter().any(|r| paths::path_within(path, r));
                if writable {
                    Decision::Allow
                } else {
                    Decision::Ask
                }
            }
        }
    }

    /// All rule layers in priority order (highest first), snapshotted for the
    /// Seatbelt profile builder (session is cloned under its lock).
    pub fn profile_layers(&self) -> Vec<Vec<PathRule>> {
        let session = self.session.lock().clone();
        vec![
            self.overrides.clone(),
            self.execution.clone(),
            self.guards.clone(),
            session,
            self.workspace_rules.clone(),
            self.user_rules.clone(),
            self.sandbox_mcp_dir
                .iter()
                .map(|path| PathRule {
                    matcher: Matcher::Subtree {
                        lexical: path.clone(),
                        canonical: path.clone(),
                    },
                    access: Access::Write,
                    decision: Decision::Allow,
                })
                .collect(),
        ]
    }

    /// Stable, read-only data consumed by native sandbox compilers. A sandbox
    /// compiler must reject `resolution_errors`; manual/off evaluation keeps
    /// the historical log-and-skip behavior.
    pub fn snapshot(&self) -> RuleSetSnapshot {
        let names = [
            RuleLayer::Override,
            RuleLayer::Execution,
            RuleLayer::Guard,
            RuleLayer::Session,
            RuleLayer::Workspace,
            RuleLayer::User,
            RuleLayer::SystemDefault,
        ];
        let layers = self
            .profile_layers()
            .into_iter()
            .zip(names)
            .map(|(rules, layer)| RuleLayerSnapshot {
                layer,
                rules: rules.iter().map(PathRule::snapshot).collect(),
            })
            .collect();
        RuleSetSnapshot {
            workspace: self.workspace.clone(),
            temp_roots: self.temp_roots.clone(),
            layers,
            resolution_errors: self.resolution_errors.clone(),
        }
    }
}

impl PathRule {
    fn snapshot(&self) -> RuleSnapshot {
        let matcher = match &self.matcher {
            Matcher::Literal(path) => RuleMatcherSnapshot::Literal { path: path.clone() },
            Matcher::Subtree { lexical, canonical } => RuleMatcherSnapshot::Subtree {
                lexical: lexical.clone(),
                canonical: canonical.clone(),
            },
            Matcher::Glob { pattern, .. } => RuleMatcherSnapshot::Glob {
                pattern: pattern.clone(),
            },
        };
        RuleSnapshot {
            matcher,
            access: self.access,
            decision: self.decision,
        }
    }

    pub fn access(&self) -> Access {
        self.access
    }

    pub fn decision(&self) -> Decision {
        self.decision
    }

    /// The matcher as an SBPL filter fragment source: either a canonicalized
    /// subtree base, or the original glob's compiled regex source.
    pub fn matcher_sbpl(&self) -> MatcherSbpl<'_> {
        match &self.matcher {
            Matcher::Literal(path) => MatcherSbpl::Literal(path),
            Matcher::Subtree { canonical, .. } => MatcherSbpl::Subtree(canonical),
            Matcher::Glob { regex, .. } => MatcherSbpl::Regex(regex.as_str()),
        }
    }
}

pub enum MatcherSbpl<'a> {
    Literal(&'a Path),
    Subtree(&'a Path),
    Regex(&'a str),
}

/// Push a runtime allow rule into a shared session-rules handle, resolving
/// `raw_pattern` against `workspace` (same rules as file entries). Used by the
/// RPC layer for same-run "allow in this workspace/chat".
///
/// Returns `false` when the pattern is refused (see
/// [`MAX_RULE_PATTERN_BYTES`]): an over-long pattern is a malformed grant, not a
/// path, and creating a *grant* it cannot compile would either panic or widen
/// access. Refusing it keeps the previous verdict (the caller asks again), which
/// is the fail-closed direction for an allow rule.
pub fn push_session_allow(
    session: &SessionRules,
    workspace: &Path,
    raw_pattern: &str,
    access: Access,
) -> bool {
    if let Some(reason) = rule_pattern_rejection(raw_pattern) {
        tracing::warn!("session allow rule refused: {reason}");
        return false;
    }
    session.lock().push(PathRule::new(
        &absolutize(workspace, raw_pattern),
        access,
        Decision::Allow,
    ));
    true
}

impl Access {
    pub fn covers_read(&self) -> bool {
        matches!(self, Access::Read | Access::Both)
    }
    pub fn covers_write(&self) -> bool {
        matches!(self, Access::Write | Access::Both)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The user approval-rule file is the one rule source a user writes by
    /// hand, so its whole vocabulary is a contract: every `action` must map to
    /// the documented decision, an omitted `access` must mean `both`, an
    /// omitted or unknown `action` must be REJECTED (fail closed — never a
    /// silent allow), and an unusable entry must be dropped with a diagnostic
    /// rather than widening or narrowing the sandbox silently.
    #[test]
    fn rule_file_parses_every_action_and_reports_unusable_entries() {
        let workspace = ws();
        let mut errors = Vec::new();
        let rules = parse_rule_file_diagnostics(
            r#"{"rules":[
                {"path":"a/**","access":"read","action":"ask"},
                {"path":"b/**","access":"write","action":"allow"},
                {"path":"c/**","access":"both","action":"deny"},
                {"path":"d/**","access":"read"},
                {"path":"e/**","access":"Execute","action":"ALLOW"},
                {"path":"f/**","access":"read","action":"maybe"},
                {"path":"","access":"read","action":"deny"},
                {"access":"read","action":"deny"}
            ]}"#,
            &workspace,
            &mut errors,
        )
        .unwrap();

        // Three usable rules, one per action; `access` may be absent (→ both).
        assert_eq!(rules.len(), 3, "errors: {errors:?}");
        assert_eq!(rules[0].decision(), Decision::Ask);
        assert_eq!(rules[0].access(), Access::Read);
        assert_eq!(rules[1].decision(), Decision::Allow);
        assert_eq!(rules[1].access(), Access::Write);
        assert_eq!(rules[2].decision(), Decision::Deny);
        assert_eq!(rules[2].access(), Access::Both);

        // An omitted `access` means `both`: a write-denying rule must not
        // silently degrade into a read-only one.
        let omitted_access =
            parse_rule_file(r#"{"rules":[{"path":"f/**","action":"deny"}]}"#, &workspace).unwrap();
        assert_eq!(omitted_access.len(), 1);
        assert_eq!(omitted_access[0].access(), Access::Both);
        assert_eq!(omitted_access[0].decision(), Decision::Deny);

        // Every rejected entry is reported by its 1-based position: omitted
        // action, unknown access (case-folded, so "Execute" ≠ "read|write"),
        // unknown action, empty path, absent path. Nothing is silently dropped.
        assert_eq!(errors.len(), 5, "errors: {errors:?}");
        for index in [4, 5, 6, 7, 8] {
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains(&format!("approval rule {index} "))),
                "rule {index} rejection not reported: {errors:?}"
            );
        }
        // A rule whose action is unknown can never become an Allow.
        assert!(!rules
            .iter()
            .any(|rule| rule.decision() == Decision::Allow && rule.access() == Access::Read));
    }

    /// A rule file that is not valid JSON yields no layer at all — a
    /// half-parsed layer must never be applied. Valid JSON without a `rules`
    /// key is an empty layer (the file simply lists no rules), and an empty
    /// list is likewise a usable empty layer, never an `Err`.
    #[test]
    fn malformed_rule_file_json_yields_no_layer() {
        let workspace = ws();
        assert!(parse_rule_file("{ not json", &workspace).is_none());
        assert!(parse_rule_file(r#"{"rules": 7}"#, &workspace).is_none());
        assert_eq!(
            parse_rule_file("{}", &workspace).map(|rules| rules.len()),
            Some(0),
            "missing rules key is an empty layer, not a parse failure"
        );
        assert_eq!(
            parse_rule_file(r#"{"rules":[]}"#, &workspace).map(|rules| rules.len()),
            Some(0)
        );
        // Unknown fields are ignored rather than failing the layer.
        assert_eq!(
            parse_rule_file(
                r#"{"future_field":true,"rules":[{"path":"g/**","action":"allow","extra":1}]}"#,
                &workspace
            )
            .map(|rules| rules.len()),
            Some(1)
        );
    }

    fn ws() -> PathBuf {
        let dir = crate::test_support::unique_temp_path("rules");
        std::fs::create_dir_all(&dir).unwrap();
        paths::canonicalize_lenient(&dir)
    }

    #[test]
    fn invalid_rule_fields_are_diagnosed_without_losing_valid_rules() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".future")).unwrap();
        std::fs::write(
            root.path().join(".future/approval_rule.json"),
            r#"{"rules":[
            {"path":"read-only","access":"READ","action":"deny "},
            {"path":"typo","access":"raed","action":"deny"},
            {"path":"typo2","action":"dney"}
        ]}"#,
        )
        .unwrap();
        let rules = RuleSet::resolve_isolated(root.path());
        let path = paths::canonicalize_lenient(root.path()).join("read-only");
        assert_eq!(rules.evaluate(&path, Op::Read), Decision::Deny);
        assert_eq!(rules.evaluate(&path, Op::Write), Decision::Allow);
        assert_eq!(rules.resolution_errors.len(), 2);
    }

    /// A redirected FutureOS home (`FUTURE_HOME`) holds
    /// the app's credentials and rule file, so the layer-0 overrides have to
    /// cover it — while the default `~/.future` stays denied too, or the
    /// redirect would become a way around them.
    #[test]
    fn redirected_future_home_is_covered_by_the_builtin_overrides() {
        let _guard = crate::test_support::home_env_lock();
        let root = tempfile::tempdir().unwrap();
        let base = paths::canonicalize_lenient(root.path());
        let user_home = base.join("user-home");
        let redirected = base.join("instance-b");
        let _redirect =
            crate::test_support::EnvVar::set(future_rpc::home::FUTURE_HOME_ENV, &redirected);

        let rules = RuleSet::resolve_impl(
            &base.join("workspace"),
            Some(&user_home),
            None,
            Arc::new(Mutex::new(vec![])),
        );
        assert_eq!(
            rules.evaluate(&redirected.join("approval_rule.json"), Op::Write),
            Decision::Deny
        );
        assert_eq!(
            rules.evaluate(&redirected.join("agent/models.json"), Op::Read),
            Decision::Deny
        );
        // The default root stays denied: redirecting must not become a way to
        // rewrite the real user's rule file.
        assert_eq!(
            rules.evaluate(&user_home.join(".future/approval_rule.json"), Op::Write),
            Decision::Deny
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_literal_write_deny_is_case_insensitive() {
        // The layer-0 override for the workspace rule file is a literal
        // (non-glob) rule. NTFS resolves names case-insensitively, so a
        // differently-cased spelling of a not-yet-existing file must still hit
        // the deny — otherwise the agent could create its own approval-rule
        // file by case variation and gain control of the workspace rule layer.
        let root = tempfile::tempdir().unwrap();
        let rules = RuleSet::resolve_isolated(root.path());
        let sneaky = paths::canonicalize_lenient(root.path())
            .join(".future")
            .join("APPROVAL_RULE.JSON");
        assert_eq!(rules.evaluate(&sneaky, Op::Write), Decision::Deny);
        // Reads stay open, as before.
        assert_eq!(rules.evaluate(&sneaky, Op::Read), Decision::Allow);
    }

    #[test]
    fn unicode_workspace_and_rule_globs_preserve_secret_guards() {
        let root = tempfile::tempdir().unwrap();
        let workspace = paths::canonicalize_lenient(root.path()).join("项目-é");
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(
            workspace.join(".future/approval_rule.json"),
            r#"{"rules":[{"path":"日志/*.log","action":"deny"}]}"#,
        )
        .unwrap();
        let set = RuleSet::resolve_isolated(&workspace);
        let secret = workspace.join("certs/server.key");
        assert!(set.is_secret_path(&secret));
        assert_eq!(set.evaluate(&secret, Op::Read), Decision::Ask);
        assert_eq!(set.evaluate(&secret, Op::Write), Decision::Ask);
        assert_eq!(
            set.evaluate(&workspace.join("日志/今日.log"), Op::Write),
            Decision::Deny
        );
        assert!(build_glob_regex("/项目/?.key").is_match("/项目/密.key"));
    }

    #[test]
    fn fallback_reads_open_writes_gated() {
        let workspace = ws();
        let set = RuleSet::resolve_isolated(&workspace);
        // Read anywhere → allow.
        assert_eq!(
            set.evaluate(Path::new("/usr/lib/x"), Op::Read),
            Decision::Allow
        );
        // Write in workspace → allow.
        assert_eq!(
            set.evaluate(&workspace.join("src/main.rs"), Op::Write),
            Decision::Allow
        );
        // Write outside → ask. Must NOT derive from home: when the TestHome
        // helper (rpc::commands) points $HOME at a tempdir, home-derived
        // paths fall inside the temp roots and the fallback would Allow.
        let outside = Path::new("/usr/lib/futureos-outside-xyz.txt");
        assert_eq!(set.evaluate(outside, Op::Write), Decision::Ask);
    }

    #[test]
    fn temp_is_allowed_read_and_write() {
        let workspace = ws();
        let set = RuleSet::resolve_isolated(&workspace);
        let tmp = paths::canonicalize_lenient(&std::env::temp_dir()).join("futureos-t.txt");
        assert_eq!(set.evaluate(&tmp, Op::Write), Decision::Allow);
        assert_eq!(set.evaluate(&tmp, Op::Read), Decision::Allow);
    }

    #[test]
    fn credential_reads_ask() {
        let workspace = ws();
        // Capture + canonicalize ONCE: rule bases are canonicalized during
        // resolution, and /var -> /private/var (macOS) must not split the
        // assertion path from the guard. Also immune to other tests mutating
        // $HOME concurrently (TestHome in rpc::commands).
        let home = paths::canonicalize_lenient(&dirs::home_dir().unwrap());
        let set = RuleSet::resolve_isolated_with_home(&workspace, &home);
        let ssh = home.join(".ssh/id_rsa");
        assert_eq!(set.evaluate(&ssh, Op::Read), Decision::Ask);
    }

    #[test]
    fn workspace_env_asks_even_though_in_workspace() {
        let workspace = ws();
        let set = RuleSet::resolve_isolated(&workspace);
        // .env would be write-allowed by fallback, but layer-4 ask wins first.
        assert_eq!(
            set.evaluate(&workspace.join(".env"), Op::Read),
            Decision::Ask
        );
        assert_eq!(
            set.evaluate(&workspace.join(".env"), Op::Write),
            Decision::Ask
        );
        assert_eq!(
            set.evaluate(&workspace.join("config/db.key"), Op::Read),
            Decision::Ask
        );
    }

    #[test]
    fn rule_file_write_is_denied_and_unoverridable() {
        let workspace = ws();
        let set = RuleSet::resolve_isolated(&workspace);
        let rulefile = workspace.join(".future/approval_rule.json");
        assert_eq!(set.evaluate(&rulefile, Op::Write), Decision::Deny);
        // Even a session allow can't override the layer-0 deny.
        set.add_session_rule(
            &workspace.join(".future/**").to_string_lossy(),
            Access::Write,
            Decision::Allow,
        );
        assert_eq!(set.evaluate(&rulefile, Op::Write), Decision::Deny);
        // But reading the rule file is fine.
        assert_eq!(set.evaluate(&rulefile, Op::Read), Decision::Allow);
    }

    #[test]
    fn secret_guard_is_unoverridable_by_user_rule() {
        // Plan A: a workspace allow for `.env` must NOT lift the secret guard.
        let workspace = ws();
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(
            workspace.join(".future/approval_rule.json"),
            r#"{"rules":[{"path":".env","access":"read","action":"allow"}]}"#,
        )
        .unwrap();
        let set = RuleSet::resolve_isolated(&workspace);
        assert_eq!(
            set.evaluate(&workspace.join(".env"), Op::Read),
            Decision::Ask
        );
    }

    #[test]
    fn broad_allow_does_not_ungate_secret_in_dir() {
        // The exact Q1 case: `config/*` allow must not un-gate a `.pem` inside.
        let workspace = ws();
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(
            workspace.join(".future/approval_rule.json"),
            r#"{"rules":[{"path":"config/*","access":"write","action":"allow"}]}"#,
        )
        .unwrap();
        let set = RuleSet::resolve_isolated(&workspace);
        assert_eq!(
            set.evaluate(&workspace.join("config/app.yaml"), Op::Write),
            Decision::Allow
        );
        assert_eq!(
            set.evaluate(&workspace.join("config/tls.pem"), Op::Write),
            Decision::Ask
        );
        assert!(set.is_secret_path(&workspace.join("config/tls.pem")));
        assert!(!set.is_secret_path(&workspace.join("config/app.yaml")));
    }

    #[test]
    fn session_allow_ungates_non_secret_only() {
        let workspace = ws();
        let set = RuleSet::resolve_isolated(&workspace);
        let outside = dirs::home_dir().unwrap().join("futureos-session-dir");
        set.add_session_rule(
            &outside.join("*").to_string_lossy(),
            Access::Write,
            Decision::Allow,
        );
        assert_eq!(
            set.evaluate(&outside.join("note.txt"), Op::Write),
            Decision::Allow
        );
        // A session allow can't lift a secret guard.
        set.add_session_rule(
            &workspace.join("*").to_string_lossy(),
            Access::Read,
            Decision::Allow,
        );
        assert_eq!(
            set.evaluate(&workspace.join(".env"), Op::Read),
            Decision::Ask
        );
    }

    #[test]
    fn no_wildcard_matches_subtree() {
        let workspace = ws();
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(
            workspace.join(".future/approval_rule.json"),
            r#"{"rules":[{"path":"vendor","action":"deny"}]}"#,
        )
        .unwrap();
        let set = RuleSet::resolve_isolated(&workspace);
        assert_eq!(
            set.evaluate(&workspace.join("vendor"), Op::Read),
            Decision::Deny
        );
        assert_eq!(
            set.evaluate(&workspace.join("vendor/lib/x.rs"), Op::Read),
            Decision::Deny
        );
        assert_eq!(
            set.evaluate(&workspace.join("vendored.txt"), Op::Read),
            Decision::Allow
        );
    }

    #[test]
    fn recursive_secret_globs_match_newline_path_components() {
        let root = tempfile::tempdir().unwrap();
        let rules = RuleSet::resolve_isolated(root.path());
        let secret = paths::canonicalize_lenient(root.path()).join("line\nbreak/private.pem");
        assert_eq!(rules.evaluate(&secret, Op::Read), Decision::Ask);
        assert_eq!(rules.evaluate(&secret, Op::Write), Decision::Ask);
    }

    #[test]
    fn glob_matches_by_segment() {
        // Use deny so the glob actually changes the verdict (in-workspace
        // writes are allowed by the fallback otherwise).
        let workspace = ws();
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(
            workspace.join(".future/approval_rule.json"),
            r#"{"rules":[{"path":"build/*","access":"write","action":"deny"}]}"#,
        )
        .unwrap();
        let set = RuleSet::resolve_isolated(&workspace);
        assert_eq!(
            set.evaluate(&workspace.join("build/out.o"), Op::Write),
            Decision::Deny
        );
        // `build/*` does not cross a slash → falls to fallback (in workspace → allow).
        assert_eq!(
            set.evaluate(&workspace.join("build/sub/out.o"), Op::Write),
            Decision::Allow
        );
    }

    #[test]
    fn malformed_file_is_skipped_not_fatal() {
        let workspace = ws();
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(workspace.join(".future/approval_rule.json"), "{ not json").unwrap();
        // resolve() logs + skips; built-ins + fallback still apply.
        let home = paths::canonicalize_lenient(&dirs::home_dir().unwrap());
        let set = RuleSet::resolve_isolated_with_home(&workspace, &home);
        assert_eq!(
            set.evaluate(&workspace.join("a.txt"), Op::Read),
            Decision::Allow
        );
        let ssh = home.join(".ssh/x");
        assert_eq!(set.evaluate(&ssh, Op::Read), Decision::Ask);
    }

    #[test]
    fn parse_ignores_bad_rules_keeps_good() {
        let workspace = ws();
        let rules = parse_rule_file(
            r#"{"rules":[
                {"path":"a","action":"allow"},
                {"action":"deny"},
                {"path":"b","action":"nonsense"},
                {"path":"c","access":"read","action":"deny"}
            ]}"#,
            &workspace,
        )
        .unwrap();
        assert_eq!(rules.len(), 2); // only "a" and "c" are valid
    }

    #[test]
    fn question_mark_glob_matches_one_non_slash_char() {
        let workspace = ws();
        let rules = parse_rule_file(
            r#"{"rules":[{"path":"config?.json","action":"deny"}]}"#,
            &workspace,
        )
        .unwrap();
        let set = RuleSet {
            execution: vec![],
            temp_roots: temp_roots(),
            overrides: vec![],
            guards: vec![],
            session: Arc::new(Mutex::new(vec![])),
            workspace_rules: rules,
            user_rules: vec![],
            sandbox_mcp_dir: None,
            resolution_errors: vec![],
            workspace: workspace.clone(),
        };
        assert_eq!(
            set.evaluate(&workspace.join("config1.json"), Op::Read),
            Decision::Deny
        );
        // `?` does not cross a path separator.
        assert_eq!(
            set.evaluate(&workspace.join("config/x.json"), Op::Read),
            Decision::Allow
        );
    }

    #[test]
    fn resolve_without_home_or_user_rule_file() {
        let workspace = ws();
        // home = None → the home-derived override/guard blocks are skipped;
        // user_rule_file = None → the user layer is empty.
        let set = RuleSet::resolve_impl(&workspace, None, None, Arc::new(Mutex::new(vec![])));
        // Workspace fallback still applies.
        assert_eq!(
            set.evaluate(&workspace.join("src/main.rs"), Op::Write),
            Decision::Allow
        );
        assert!(set.user_rules.is_empty());
    }

    #[test]
    fn system_mcp_default_allows_runtime_without_widening_home_or_overriding_rules() {
        let fixture = tempfile::tempdir().unwrap();
        let workspace = fixture.path().join("workspace");
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        let home = fixture.path().join("active-future-home");
        std::fs::create_dir(&home).unwrap();
        let runtime = super::super::sandbox_mcp_dir(&home);
        let user_rule_file = home.join("approval_rule.json");
        let user_denied = runtime.join("user-denied.json");
        let workspace_denied = runtime.join("workspace-denied.json");
        for (rule_file, protected) in [
            (user_rule_file.clone(), user_denied.clone()),
            (
                workspace.join(".future/approval_rule.json"),
                workspace_denied.clone(),
            ),
        ] {
            std::fs::write(
                rule_file,
                serde_json::json!({
                    "rules": [{"path": protected, "access": "write", "action": "deny"}]
                })
                .to_string(),
            )
            .unwrap();
        }
        let mut rules = RuleSet::resolve_impl(
            &workspace,
            None,
            Some(&user_rule_file),
            SessionRules::default(),
        );
        // The real temp fallback would otherwise allow writes throughout the fixture.
        rules.temp_roots.clear();
        assert!(!runtime.exists());
        rules.prepare_sandbox_mcp(&home);
        let runtime = paths::canonicalize_existing(&runtime).unwrap();
        assert_eq!(rules.sandbox_mcp_dir(), Some(runtime.as_path()));
        assert!(runtime.is_dir());
        assert_eq!(
            rules.evaluate(&runtime.join("npm-cache"), Op::Write),
            Decision::Allow
        );
        let user_registry = super::super::user_mcp_config_path(&home);
        for path in [
            home.join("mcp.json"),
            user_registry.clone(),
            user_registry.with_extension("json.lock"),
        ] {
            assert_eq!(
                rules.evaluate(&paths::canonicalize_lenient(&path), Op::Write),
                Decision::Deny
            );
        }
        for path in [
            user_registry.with_extension("json.tmp"),
            home.join("unrelated"),
        ] {
            assert_eq!(
                rules.evaluate(&paths::canonicalize_lenient(&path), Op::Write),
                Decision::Ask
            );
        }
        for path in [user_denied, workspace_denied] {
            assert_eq!(
                rules.evaluate(&paths::canonicalize_lenient(&path), Op::Write),
                Decision::Deny
            );
        }
        let snapshot = rules.snapshot();
        assert_eq!(
            snapshot.layers.last().unwrap().layer,
            RuleLayer::SystemDefault
        );
        assert_eq!(
            snapshot.layers.last().unwrap().rules[0].matcher,
            RuleMatcherSnapshot::Subtree {
                lexical: runtime.clone(),
                canonical: runtime,
            }
        );
    }

    #[test]
    fn system_mcp_registry_cannot_be_replaced_from_a_writable_ancestor() {
        let workspace = tempfile::tempdir().unwrap();
        let state_dir = workspace.path().join("state");
        let home = state_dir.join("nested-future-home");
        std::fs::create_dir_all(&home).unwrap();
        let mut rules =
            RuleSet::resolve_impl(workspace.path(), None, None, SessionRules::default());
        let shared = super::super::user_mcp_config_path(&home);
        // Exercise the explicit workspace grant independently of the test
        // harness's OS temp root.
        rules.temp_roots.clear();
        let parent = paths::canonicalize_lenient(shared.parent().unwrap());
        let state_dir = paths::canonicalize_lenient(&state_dir);
        assert_eq!(rules.evaluate(&parent, Op::Write), Decision::Allow);
        assert_eq!(rules.evaluate(&state_dir, Op::Write), Decision::Allow);
        rules.prepare_sandbox_mcp(&home);

        assert_eq!(rules.evaluate(&parent, Op::Write), Decision::Deny);
        assert_eq!(rules.evaluate(&state_dir, Op::Write), Decision::Deny);
        assert_eq!(
            rules.evaluate(&rules.workspace.join("figure.drawio"), Op::Write),
            Decision::Allow
        );
        assert_eq!(
            rules.evaluate(&paths::canonicalize_lenient(&shared), Op::Write),
            Decision::Deny
        );
        assert_eq!(rules.sandbox_mcp_dir(), None);
    }

    /// A home that cannot hold the registry is a warning, not a panic: the
    /// sandbox still resolves, it just gets no shared MCP runtime directory.
    /// (Before the home redirects became RAII this arm ran only by accident —
    /// a leaked `FUTURE_HOME` pointing at a deleted fixture made the registry
    /// initialization fail.)
    #[test]
    fn a_home_that_cannot_hold_the_registry_leaves_the_sandbox_without_one() {
        let workspace = tempfile::tempdir().unwrap();
        let home = workspace.path().join("home-is-a-file");
        std::fs::write(&home, b"not a directory").unwrap();
        let mut rules =
            RuleSet::resolve_impl(workspace.path(), None, None, SessionRules::default());
        rules.temp_roots.clear();

        rules.prepare_sandbox_mcp(&home);

        assert_eq!(rules.sandbox_mcp_dir(), None);
    }

    /// Initializing the registry can succeed while the *runtime* directory
    /// cannot be created — a file sitting where the directory belongs. The
    /// registry is then readable but unshared, and the file is left alone.
    #[test]
    fn a_runtime_directory_held_by_a_file_is_not_shared() {
        let workspace = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let runtime = super::super::sandbox_mcp_dir(home.path());
        std::fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        std::fs::write(&runtime, b"in the way").unwrap();
        let mut rules =
            RuleSet::resolve_impl(workspace.path(), None, None, SessionRules::default());
        rules.temp_roots.clear();
        // The registry has to be reachable without overlapping a writable root,
        // so the two directories come from different fixtures.
        assert_ne!(
            rules.evaluate(&home.path().join("mcp"), Op::Write),
            Decision::Allow
        );

        rules.prepare_sandbox_mcp(home.path());

        assert_eq!(rules.sandbox_mcp_dir(), None);
        assert_eq!(
            std::fs::read(&runtime).unwrap(),
            b"in the way",
            "the file that blocked the runtime directory is left untouched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn system_mcp_storage_rejects_a_symlink() {
        let fixture = tempfile::tempdir().unwrap();
        let home = fixture.path().join("active-future-home");
        let target = fixture.path().join("outside");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&target).unwrap();
        let registry = super::super::sandbox_mcp_dir(&home);
        std::fs::create_dir(registry.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &registry).unwrap();

        assert_eq!(
            super::super::mcp_storage::provision_sandbox_mcp_dir(&home)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn resolve_with_unreadable_user_rule_file_skips_layer() {
        let workspace = ws();
        // A directory at the rule-file path: read fails with a non-NotFound
        // error → load_rule_file surfaces Err and the layer is skipped.
        let broken = workspace.join("broken-rules.json");
        std::fs::create_dir(&broken).unwrap();
        let err = load_rule_file(&broken, &workspace).unwrap_err();
        assert!(err.contains("unreadable rule file"), "{err}");

        let set = RuleSet::resolve_impl(
            &workspace,
            None,
            Some(&broken),
            Arc::new(Mutex::new(vec![])),
        );
        assert!(set.user_rules.is_empty());
        assert_eq!(
            set.evaluate(&workspace.join("src/main.rs"), Op::Write),
            Decision::Allow
        );
    }

    /// The largest pattern the rule layer accepts must still compile, and one
    /// byte more must be refused instead of reaching the regex builder. This is
    /// the invariant that justifies the builder's `expect`: a 262 145-character
    /// pattern used to reach it and abort the process with
    /// `CompiledTooBig(10485760)` (measured while writing the AG-B module
    /// record); the bound is what makes that unreachable.
    #[test]
    fn the_largest_accepted_pattern_still_compiles_and_one_more_is_refused() {
        let workspace = ws();
        let long = "a".repeat(MAX_RULE_PATTERN_BYTES - 8);
        let at_limit = format!("**/{long}*.key");
        assert_eq!(at_limit.len(), MAX_RULE_PATTERN_BYTES);
        // Matching is a pure string operation, so the fixture needs no
        // filesystem object with a 4 KiB name (which no filesystem allows).
        let rule = PathRule::new(
            &absolutize(&workspace, &at_limit),
            Access::Read,
            Decision::Ask,
        );
        assert!(
            rule.matches(&workspace.join(format!("{long}payload.key")), Op::Read),
            "the largest accepted pattern must compile and keep working"
        );

        let over = format!("{}x", at_limit);
        assert!(rule_pattern_rejection(&at_limit).is_none());
        assert!(rule_pattern_rejection(&over).is_some());

        // Rule file: refused with a resolution error, and the sandbox refuses
        // rather than running with a silently dropped rule (fail closed).
        let mut errors = Vec::new();
        let rules = parse_rule_file_diagnostics(
            &format!(r#"{{"rules":[{{"path":"{over}","access":"read","action":"deny"}}]}}"#),
            &workspace,
            &mut errors,
        )
        .unwrap();
        assert!(rules.is_empty(), "an over-long rule must not be loaded");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("over the"), "{errors:?}");

        // The refusal is what the sandbox acts on: a rule file that could not be
        // loaded makes the set carry a resolution error, and both consumers of it
        // fail closed — the shell profile is deny-everything, and a per-path
        // grant preparation refuses before showing an approval.
        let workspace_rules = workspace.join(".future/approval_rule.json");
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(
            &workspace_rules,
            format!(r#"{{"rules":[{{"path":"{over}","access":"read","action":"deny"}}]}}"#),
        )
        .unwrap();

        // The session layer refuses the same shape, so a grant can never be the
        // way around the rule-file refusal.
        let clean = RuleSet::resolve_isolated(&workspace);
        assert!(!clean.add_session_rule(&over, Access::Read, Decision::Allow));
        assert!(clean.add_session_rule(&at_limit, Access::Read, Decision::Allow));
    }

    /// The fail-closed half: an over-limit pattern in a rule FILE leaves the rule set
    /// carrying a resolution error, and both consumers of it refuse rather than run with
    /// the rule silently dropped.
    ///
    /// `cfg(not(windows))` because both fixtures are: `with_rules_for_test` is
    /// `cfg(all(test, not(windows)))` and `sandbox::file_request` is `cfg(not(windows))`.
    /// Everything assertable without them - the pattern logic, the rule-file parse
    /// refusal, the session-grant refusal - stays in the portable test above and runs on
    /// every platform.
    #[cfg(not(windows))]
    #[test]
    fn a_refused_rule_file_makes_the_sandbox_fail_closed() {
        let workspace = ws();
        let at_limit = format!("**/{}*.key", "a".repeat(MAX_RULE_PATTERN_BYTES - 8));
        let over = format!("{at_limit}x");
        let workspace_rules = workspace.join(".future/approval_rule.json");
        std::fs::create_dir_all(workspace.join(".future")).unwrap();
        std::fs::write(
            &workspace_rules,
            format!(r#"{{"rules":[{{"path":"{over}","access":"read","action":"deny"}}]}}"#),
        )
        .unwrap();

        let mut degraded = crate::sandbox::ResolvedSandbox::with_rules_for_test(
            RuleSet::resolve_isolated(&workspace),
        );
        degraded.set_linux_backend_available_for_test();
        assert_eq!(
            degraded.rule_set().snapshot().resolution_errors.len(),
            1,
            "the refused rule must be reported to the snapshot"
        );
        // macOS only: the seatbelt profile is how THIS platform fails closed. The
        // refusal above and the file_request check below are the portable half.
        #[cfg(target_os = "macos")]
        assert_eq!(
            crate::sandbox::seatbelt::build_profile(&degraded),
            "(version 1)\n(deny default)\n",
            "an unloadable rule layer must deny everything"
        );
        let refusal = crate::sandbox::file_request::prepare(
            &degraded,
            "cat key",
            &crate::sandbox::file_request::AdditionalPermissions::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(refusal.contains("could not be loaded"), "{refusal}");
    }

    /// A client-supplied "allow in this workspace" pattern is the other
    /// arbitrary-text admission: refusing it must report failure, leave the rule
    /// set unchanged, and never panic.
    #[test]
    fn an_over_long_session_allow_is_refused_without_changing_the_verdict() {
        let workspace = ws();
        let rules = RuleSet::resolve_isolated_with_home(&workspace, &workspace.join("home"));
        // A path outside the workspace and outside the temp roots: the write
        // fallback asks, so a grant is the only way it can become Allow.
        let drive_root = workspace.ancestors().last().expect("absolute workspace");
        let outside = drive_root.join("futureos-ungranted");
        let target = outside.join("secret.txt");
        assert_eq!(rules.evaluate(&target, Op::Write), Decision::Ask);

        let over = outside
            .join("x".repeat(MAX_RULE_PATTERN_BYTES))
            .to_string_lossy()
            .into_owned();
        assert!(!push_session_allow(
            &rules.session,
            &workspace,
            &over,
            Access::Write
        ));
        assert_eq!(
            rules.evaluate(&target, Op::Write),
            Decision::Ask,
            "a refused grant must not widen access"
        );
        assert!(push_session_allow(
            &rules.session,
            &workspace,
            &outside.join("*.txt").to_string_lossy(),
            Access::Write
        ));
        assert_eq!(rules.evaluate(&target, Op::Write), Decision::Allow);
    }
}
