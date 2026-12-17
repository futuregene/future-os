//! Read-only discovery of component diagnostics. No runtime profile controls.
use crate::Output;
use future_logging::{Component, Profile};

const COMPONENTS: [Component; 6] = [
    Component::Desktop,
    Component::Agent,
    Component::Host,
    Component::Channel,
    Component::Tui,
    Component::Cli,
];

pub const HELP: &str = "future logs — locate Rust component diagnostics

Usage:
  future logs status [--json]
  future logs path --component desktop|agent|host|channel|tui|cli

Paths use the effective FUTURE_HOME. Status reports files and this CLI build's
default profile; it does not claim to inspect another running binary's filter.
Overlapping processes may have a PID-suffixed file beside the canonical file.
RUST_LOG is a startup override; runtime diagnostic switching is not provided.";

pub fn run(args: &[String], out: &Output) -> Result<(), String> {
    if args
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
    {
        out.log(HELP);
        return Ok(());
    }
    let root = future_rpc::home::future_home();
    match args.first().map(String::as_str).unwrap_or("status") {
        "path" if args.len() == 3 && args[1] == "--component" => {
            let component = COMPONENTS
                .iter()
                .find(|component| component.name() == args[2])
                .ok_or_else(|| {
                    "Unknown log component; use desktop, agent, host, channel, tui or cli"
                        .to_string()
                })?;
            out.log(&component.path(&root).display().to_string());
        }
        "status" if args.len() <= 1 || (args.len() == 2 && args[1] == "--json") => {
            let files: Vec<_> = COMPONENTS.iter().map(|component| {
                let path = component.path(&root);
                serde_json::json!({"component":component.name(),"path":path,"exists":path.is_file()})
            }).collect();
            let profile = Profile::for_version(crate::version::VERSION);
            if args.iter().any(|arg| arg == "--json") {
                out.log(
                    &serde_json::to_string_pretty(&serde_json::json!({
                        "defaultProfile": format!("{profile:?}").to_lowercase(),
                        "version": crate::version::VERSION, "files":files,
                    }))
                    .map_err(|error| error.to_string())?,
                );
            } else {
                out.log(&format!(
                    "Build default: {profile:?} (RUST_LOG may override individual processes)"
                ));
                for file in files {
                    out.log(&format!(
                        "{}  {}  {}",
                        file["component"].as_str().unwrap(),
                        if file["exists"] == true {
                            "present"
                        } else {
                            "absent"
                        },
                        file["path"].as_str().unwrap()
                    ));
                }
            }
        }
        _ => return Err(format!("Invalid logs arguments\n{HELP}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn stdout_of(captured: &crate::output::Captured) -> String {
        String::from_utf8(captured.out.lock().expect("out buffer").clone()).expect("utf-8")
    }

    fn run_captured(args: &[&str]) -> Result<String, String> {
        let (out, captured) = Output::memory();
        run(
            &args
                .iter()
                .map(|arg| (*arg).to_string())
                .collect::<Vec<_>>(),
            &out,
        )
        .map(|()| stdout_of(&captured))
    }

    #[test]
    fn every_request_for_help_prints_the_usage() {
        for args in [&["--help"][..], &["status", "-h"][..]] {
            let text = run_captured(args).unwrap_or_else(|error| panic!("{args:?}: {error}"));
            assert!(
                text.contains("future logs path --component") && text.contains("FUTURE_HOME"),
                "{args:?} printed: {text}"
            );
        }
    }

    #[test]
    fn status_lists_every_component_and_the_profile_this_build_defaults_to() {
        let text = run_captured(&[]).expect("status needs no arguments");
        assert!(
            text.contains("Build default:") && text.contains("RUST_LOG may override"),
            "the profile sentence should lead the report, got: {text}"
        );
        for name in ["desktop", "agent", "host", "channel", "tui", "cli"] {
            assert!(
                text.contains(&format!("{name}  ")),
                "every component should have a row, {name} is missing from: {text}"
            );
        }
        let rows = text
            .lines()
            .filter(|line| line.contains("  present  ") || line.contains("  absent  "))
            .count();
        assert_eq!(
            rows,
            COMPONENTS.len(),
            "each component is one row, got: {text}"
        );
    }

    #[tokio::test]
    async fn status_marks_a_log_that_exists_as_present() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let root = future_rpc::home::future_home();
        let path = COMPONENTS
            .iter()
            .find(|component| component.name() == "cli")
            .expect("cli component")
            .path(&root);
        std::fs::create_dir_all(path.parent().expect("log parent")).expect("log directory");
        std::fs::write(&path, b"one line\n").expect("log file");

        let text = run_captured(&[]).expect("status");
        let row = text
            .lines()
            .find(|line| line.starts_with("cli "))
            .unwrap_or_else(|| panic!("cli row missing: {text}"));
        assert!(row.contains("  present  "), "expected present row: {row}");
        assert!(row.contains(&path.display().to_string()), "{row}");
    }

    #[test]
    fn status_as_json_is_one_document_every_component_and_this_builds_version() {
        let text =
            run_captured(&["status", "--json"]).expect("--json is the only flag status takes");
        let document: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|error| panic!("stdout is not one document ({error}): {text}"));
        assert_eq!(
            document["version"],
            crate::version::VERSION,
            "the document should name this build, got: {document}"
        );
        let profile = document["defaultProfile"]
            .as_str()
            .unwrap_or_else(|| panic!("defaultProfile should be a string, got: {document}"));
        assert_eq!(
            profile,
            profile.to_lowercase(),
            "the profile is written the way an operator types it, got: {profile}"
        );
        let files = document["files"]
            .as_array()
            .unwrap_or_else(|| panic!("files should be an array, got: {document}"));
        assert_eq!(
            files.len(),
            COMPONENTS.len(),
            "one file per component, got: {document}"
        );
        for (file, component) in files.iter().zip(COMPONENTS.iter()) {
            assert_eq!(
                file["component"],
                component.name(),
                "the rows should follow the component order, got: {document}"
            );
            assert!(
                file["exists"].is_boolean(),
                "each row reports its file as present or absent, got: {document}"
            );
        }
    }

    /// The printed path is the component's file under the home in effect.
    ///
    /// Held under [`crate::test_env::lock_env`] with a home of its own, because
    /// the root is read here at two instants — once for the expectation, once
    /// inside `run` — while 130-odd tests in this binary repoint `FUTURE_HOME`
    /// for their duration. Both of those tests take the lock, so this one must
    /// too: without it the second read lands on another test's tempdir and the
    /// assertion blames the product for the race. Measured 2026-12-09 — two of
    /// four full-suite passes failed here on exactly that, with
    /// `/var/folders/…/.tmpXXXX/.future/agent/logs/agent.log` printed against
    /// the `target/test-home` root this test had read a moment earlier.
    #[tokio::test]
    async fn path_prints_the_component_file_under_the_effective_home() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let root: PathBuf = future_rpc::home::future_home();
        for (component, relative) in [
            ("cli", ["cli", "logs", "cli.log"]),
            ("agent", ["agent", "logs", "agent.log"]),
            ("channel", ["channels", "logs", "channel.log"]),
        ] {
            let text = run_captured(&["path", "--component", component])
                .unwrap_or_else(|error| panic!("{component}: {error}"));
            let expected = root.join(relative[0]).join(relative[1]).join(relative[2]);
            assert_eq!(
                text.trim(),
                expected.display().to_string(),
                "the {component} log should be the file under FUTURE_HOME, got: {text}"
            );
        }
    }

    #[test]
    fn an_incomplete_or_unknown_invocation_is_refused_with_the_usage() {
        for args in [
            &["path"][..],
            &["path", "--component"][..],
            &["path", "--component", "nonsense"][..],
            &["everything"][..],
        ] {
            let error = run_captured(args).expect_err("this invocation must be refused");
            assert!(
                error.starts_with("Invalid logs arguments\n")
                    || error.contains("Unknown log component"),
                "{args:?} should be refused with a usage or component sentence, got: {error}"
            );
        }
        let error =
            run_captured(&["path", "--component", "nonsense"]).expect_err("unknown component");
        assert!(
            error.contains("desktop, agent, host, channel, tui or cli"),
            "the refusal should list the components, got: {error}"
        );
    }
}
