//! macOS Seatbelt (sandbox-exec) profile compiled from the approval rules.
//!
//! The rule engine is first-match-wins with the highest-priority layer first
//! (docs/internals/desktop/SANDBOX/COMMON.md). SBPL is last-match-wins. So we emit a permissive base
//! (reads open, writes to workspace+temp) and then every rule from
//! **lowest** priority to **highest** (layers reversed, and reversed within
//! each layer) — the last SBPL match then equals the engine's first match.
//!
//! `ask` and `deny` both compile to an OS-level denial (the shell can’t prompt
//! mid-syscall); a resulting failure returns to the model without replay. Network
//! is unrestricted in v2.

#![cfg(target_os = "macos")]

use super::rules::{Decision, MatcherSbpl, PathRule};
use super::ResolvedSandbox;

/// Quote a path for embedding in an SBPL string literal.
fn sb_quote(path: &std::path::Path) -> String {
    sb_quote_str(&path.to_string_lossy())
}

fn sb_quote_str(raw: &str) -> String {
    let escaped: String = raw
        .chars()
        .flat_map(|c| match c {
            '"' | '\\' => vec!['\\', c],
            _ => vec![c],
        })
        .collect();
    format!("\"{escaped}\"")
}

/// An SBPL filter fragment for a rule's matcher.
fn matcher_filter(rule: &PathRule) -> String {
    match rule.matcher_sbpl() {
        MatcherSbpl::Literal(path) => format!("(literal {})", sb_quote(path)),
        MatcherSbpl::Subtree(base) => format!("(subpath {})", sb_quote(base)),
        // Pass an ordinary SBPL string to `regex`, not a #"..." literal:
        // only the string reader consumes sb_quote_str's escape layer.
        // Double-escaping a regex literal silently unprotects e.g. *.pem.
        // RegexBuilder flags do not survive Regex::as_str(), so encode ASCII
        // case folding in the expression (Seatbelt has no (?i) support).
        MatcherSbpl::Regex(re) => {
            let mut literal = String::new();
            for ch in re.chars() {
                if ch.is_ascii_alphabetic() {
                    literal.push_str(&format!(
                        "[{}{}]",
                        ch.to_ascii_lowercase(),
                        ch.to_ascii_uppercase()
                    ));
                } else {
                    literal.push(ch);
                }
            }
            format!("(regex {})", sb_quote_str(&literal))
        }
    }
}

/// Emit the read/write allow/deny clauses for one rule, if its access covers
/// that operation. `ask` compiles as `deny` for shell runs.
fn emit_rule(profile: &mut String, rule: &PathRule) {
    let filter = matcher_filter(rule);
    let access = rule.access();
    if access.covers_read() {
        let verb = match rule.decision() {
            Decision::Allow => "allow",
            Decision::Ask | Decision::Deny => "deny",
        };
        profile.push_str(&format!("({verb} file-read* {filter})\n"));
    }
    if access.covers_write() {
        let verb = match rule.decision() {
            Decision::Allow => "allow",
            Decision::Ask | Decision::Deny => "deny",
        };
        profile.push_str(&format!("({verb} file-write* {filter})\n"));
    }
}

/// Build the SBPL profile for this sandbox.
pub fn build_profile(sandbox: &ResolvedSandbox) -> String {
    let rules = sandbox.rule_set();
    // A partially loaded policy must never become a permissive shell. Keep
    // this public profile API fail-closed too (production prepare returns an
    // actionable error before spawning).
    if !rules.snapshot().resolution_errors.is_empty() {
        return "(version 1)\n(deny default)\n".into();
    }
    let mut profile = String::from(
        "(version 1)\n\
         (deny default)\n\
         ; process management — build toolchains fork/exec constantly\n\
         (allow process-fork) (allow process-exec) (allow process-info*)\n\
         (allow signal (target same-sandbox)) (allow pseudo-tty)\n\
         ; system infrastructure (broad in v2; narrow via smoke tests)\n\
         (allow sysctl-read) (allow mach-lookup) (allow ipc-posix*) (allow file-ioctl)\n\
         ; network: unrestricted in v2\n\
         (allow network*) (allow system-socket)\n\
         ; ── base: reads open, writes to workspace + temp + pseudo-devices ──\n\
         (allow file-read*)\n",
    );

    // Pseudo-device writes always allowed (shells need them). /dev/stdout|stderr
    // resolve to /dev/fd/N on macOS — the open() hits the fd path.
    profile.push_str(
        "(allow file-write*\n \
          (literal \"/dev/null\") (literal \"/dev/zero\")\n \
          (literal \"/dev/stdout\") (literal \"/dev/stderr\")\n \
          (regex #\"^/dev/fd/\") (regex #\"^/dev/tty\") (literal \"/dev/dtracehelper\")\n",
    );
    // Base writable roots: workspace + temp (mirrors the engine's write fallback).
    profile.push_str(&format!("  (subpath {})\n", sb_quote(&rules.workspace)));
    for tmp in super::rules::temp_roots() {
        profile.push_str(&format!("  (subpath {})\n", sb_quote(&tmp)));
        // macOS: /tmp and /var symlink into /private; also allow the /private form.
    }
    profile.push_str(")\n");

    // Emit rules from LOWEST priority to HIGHEST so the last SBPL match equals
    // the engine's first match. Engine order is highest-first, so reverse the
    // layers and reverse within each layer.
    profile.push_str("; ── rule layers (low→high priority; last match wins) ──\n");
    for layer in rules.profile_layers().iter().rev() {
        for rule in layer.iter().rev() {
            emit_rule(&mut profile, rule);
        }
    }

    profile
}

/// Run the same selected shell as the unwrapped tool, inside Seatbelt.
pub fn prepare(sandbox: &ResolvedSandbox, command: &str) -> super::backend::PreparedShell {
    super::backend::PreparedShell {
        program: "/usr/bin/sandbox-exec".into(),
        args: vec![
            "-p".into(),
            build_profile(sandbox),
            super::unix_shell().into(),
            "-c".into(),
            command.into(),
        ],
        env_delta: std::collections::BTreeMap::new(),
        boundary: super::backend::SandboxBoundary {
            backend: super::backend::ShellBackend::MacosSeatbelt,
            policy_digest: None,
        },
        request_payload: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{ResolvedSandbox, SandboxPolicy};

    fn enabled_sandbox() -> ResolvedSandbox {
        let _home = crate::test_support::TestHome::new();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let ws = std::env::temp_dir().join(format!("futureos-seatbelt-{stamp}"));
        std::fs::create_dir_all(&ws).unwrap();
        ResolvedSandbox::resolve(
            &SandboxPolicy {
                tier: crate::sandbox::SandboxTier::Sandbox,
                model_reviewer: false,
            },
            ws.to_string_lossy().as_ref(),
        )
    }

    #[test]
    fn seatbelt_uses_the_same_interpreter_as_plain_shell() {
        let sandbox = ResolvedSandbox::default();
        let prepared = prepare(&sandbox, "printf ok");
        assert_eq!(prepared.args[2], super::super::unix_shell());
        assert_eq!(prepared.args[3], "-c");
        assert_eq!(prepared.args[4], "printf ok");
    }

    #[test]
    fn base_profile_shape() {
        let s = enabled_sandbox();
        let p = build_profile(&s);
        assert!(p.contains("(deny default)"));
        assert!(p.contains("(allow file-read*)"));
        assert!(p.contains("(allow network*)")); // network open in v2
        assert!(p.contains(s.workspace.to_string_lossy().as_ref()));
        assert!(p.contains("/dev/null"));
    }

    #[test]
    fn credential_reads_denied_in_profile() {
        // Capture + canonicalize home ONCE (rule bases are canonicalized
        // during resolution — /var -> /private/var on macOS must not split
        // the assertion path from the guard). Immune to other tests mutating
        // $HOME concurrently (TestHome in rpc::commands).
        let home = crate::sandbox::paths::canonicalize_lenient(&dirs::home_dir().unwrap());
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let ws = std::env::temp_dir().join(format!("futureos-seatbelt-{stamp}"));
        std::fs::create_dir_all(&ws).unwrap();
        let rules = crate::sandbox::rules::RuleSet::resolve_isolated_with_home(&ws, &home);
        let s = ResolvedSandbox {
            tier: crate::sandbox::SandboxTier::Sandbox,
            backend_receipt: crate::sandbox::platform_backend_receipt(),
            workspace: rules.workspace.clone(),
            rules,
        };
        let p = build_profile(&s);
        // Built-in .ssh ask → compiled as deny file-read*.
        let ssh = home.join(".ssh");
        assert!(p.contains(&format!("(deny file-read* (subpath \"{}\"", ssh.display())));
    }

    #[test]
    fn rule_file_write_denied_in_profile() {
        let s = enabled_sandbox();
        let p = build_profile(&s);
        let rulefile = s.workspace.join(".future/approval_rule.json");
        // Layer-0 override → deny file-write* for the rule file, emitted last
        // (highest priority) so it wins over the base workspace write allow.
        assert!(p.contains(&format!(
            "(deny file-write* (subpath \"{}\"",
            rulefile.display()
        )));
        let deny_idx = p
            .find(&format!(
                "(deny file-write* (subpath \"{}\"",
                rulefile.display()
            ))
            .unwrap();
        let base_allow_idx = p.find("(allow file-write*").unwrap();
        assert!(
            deny_idx > base_allow_idx,
            "override deny must come after base allow"
        );
    }

    #[test]
    fn workspace_env_write_denied_in_profile() {
        let p = build_profile(&enabled_sandbox());
        // Built-in workspace `.env` ask → deny (glob or subpath).
        assert!(p.contains("file-write*") && p.contains(".env"));
    }

    #[test]
    fn session_allow_rules_emit_allow_verbs() {
        use crate::sandbox::rules::{Access, Decision};
        let s = enabled_sandbox();
        let allow_base = s.workspace.join("vendor/allowed");
        s.rules
            .add_session_rule(&allow_base.to_string_lossy(), Access::Both, Decision::Allow);
        // Read-only allow: the write branch is skipped entirely.
        let ro_base = s.workspace.join("vendor/read-only");
        s.rules
            .add_session_rule(&ro_base.to_string_lossy(), Access::Read, Decision::Allow);
        let p = build_profile(&s);
        assert!(
            p.contains(&format!(
                "(allow file-read* (subpath \"{}\"",
                allow_base.display()
            )),
            "{p}"
        );
        assert!(
            p.contains(&format!(
                "(allow file-write* (subpath \"{}\"",
                allow_base.display()
            )),
            "{p}"
        );
        assert!(
            p.contains(&format!(
                "(allow file-read* (subpath \"{}\"",
                ro_base.display()
            )),
            "{p}"
        );
        let ro_write = format!("file-write* (subpath \"{}\"", ro_base.display());
        assert!(!p.contains(&ro_write), "{p}");
    }
}
