//! future-cli — Rust port of the TypeScript `future` CLI.
//!
//! Goal: byte-identical argument parsing, help text, output, and exit codes.
//! `dispatch` is the port of `cli/src/index.ts` `main()`; command modules port
//! `cli/src/commands/*`.

pub mod axi;
pub mod browser;
pub mod commands;
pub mod constants;
pub mod dns;
pub mod flags;
pub mod headless;
pub mod help;
pub mod output;
pub mod prompt;
pub mod relay;
pub mod rpc;
#[cfg(test)]
pub mod test_cdp;
#[cfg(test)]
pub mod test_env;
#[cfg(test)]
pub mod test_server;
pub mod types;
pub mod utils;
pub mod version;

pub use output::Output;

use std::future::Future;

/// Sentinel returned by commands that have already written their error output
/// and only need to force exit code 1 — the port of `process.exit(1)` inside
/// command bodies (agent/models/session). `catch` recognises it and skips the
/// generic `console.error` step so nothing is double-printed.
pub const HANDLED_EXIT: &str = "\u{0}handled-exit";

/// Port of `cli/src/index.ts` `main()`.
///
/// `args` is the full argv (without the program name), i.e. what Node's
/// `process.argv.slice(2)` yields. Returns the process exit code.
pub async fn dispatch(args: &[String], out: &Output) -> i32 {
    // const [group, command, ...rest] = args;
    let group = args.first().map(String::as_str);
    let command = args.get(1).map(String::as_str);
    let rest: &[String] = args.get(2..).unwrap_or(&[]);

    // if (group === "--version" || group === "-v" || group === "version")
    //
    // `version` is both a bare form and a group with `--json`, so it must be
    // matched before the group dispatch below.
    if matches!(group, Some("--version" | "-v")) {
        out.log(&format!("future v{}", version::VERSION));
        return 0;
    }
    if group == Some("version") {
        let help_flag = command == Some("--help")
            || command == Some("-h")
            || rest.iter().any(|a| a == "--help" || a == "-h");
        if help_flag {
            out.log(help::VERSION_HELP);
            return 0;
        }
        let json_flag = command == Some("--json") || rest.iter().any(|a| a == "--json");
        let unknown = [command, rest.first().map(String::as_str)]
            .into_iter()
            .flatten()
            .find(|arg| !matches!(*arg, "--json" | "--help" | "-h"));
        if let Some(argument) = unknown {
            out.log_err(&format!("Unknown argument: {argument}\n"));
            out.log_err("Usage: future version [--json]");
            return 1;
        }
        if json_flag {
            out.log(version::build_info_json().trim_end());
        } else {
            out.log(&format!("future v{}", version::VERSION));
        }
        return 0;
    }

    // `--help` is a read: it must never reach a command body. Groups that have a
    // dedicated page for a subcommand print it themselves (the pairs listed in
    // `help_page`), and everything else gets its group page here. Before this
    // gate, `future skills update --help` ran the update, `future auth logout
    // --help` signed the user out, and `future channel --help` started the
    // bridge — a help request with a side effect.
    if let Some(name) = group {
        if axi::wants_help(args) {
            if let Some(page) = help_page(name, command) {
                out.log(page);
                return 0;
            }
        }
    }

    if group == Some("persistent") {
        return catch(out, commands::persistent::persistent(command, rest, out)).await;
    }
    if group == Some("fusion") {
        return catch(out, commands::fusion::fusion(command, rest, out)).await;
    }
    if group == Some("data") {
        return catch(out, async { commands::data::data(command, rest, out) }).await;
    }

    // if (group === "init")
    if group == Some("init") {
        match command {
            Some("--help" | "-h") => {
                out.log(help::INIT_HELP);
                return 0;
            }
            Some("--restart-agent") => {
                if let Some(extra) = rest.first() {
                    out.log_err(&format!("Unknown argument: {extra}\n"));
                    out.log_err("Usage: future init --restart-agent");
                    return 1;
                }
                return catch(out, commands::init::restart_agent_command(out)).await;
            }
            Some(cmd) => {
                out.log_err(&format!("Unknown argument: {cmd}\n"));
                out.log_err("Usage: future init");
                return 1;
            }
            None => {}
        }
        return catch(out, commands::init::init_command(out)).await;
    }

    // `future config` — interactive model-provider setup, plus non-interactive
    // reads/writes of the global settings document.
    if group == Some("config") {
        match command {
            None => return catch(out, commands::configure::configure(out)).await,
            Some("--help" | "-h") => {
                out.log(help::CONFIG_HELP);
                return 0;
            }
            Some(sub) => {
                let args = rest.to_vec();
                let help_flag = args.iter().any(|a| a == "--help" || a == "-h");
                match sub {
                    "get" => {
                        if help_flag {
                            out.log(help::CONFIG_GET_HELP);
                            return 0;
                        }
                        return catch(out, async { commands::settings::get(&args, out) }).await;
                    }
                    "set" => {
                        if help_flag {
                            out.log(help::CONFIG_SET_HELP);
                            return 0;
                        }
                        return catch(out, async { commands::settings::set(&args, out) }).await;
                    }
                    argument => {
                        out.log_err(&format!("Unknown argument: {argument}\n"));
                        out.log_err("Usage: future config [get [<key>] | set <key> <value>]");
                        return 1;
                    }
                }
            }
        }
    }

    // `future computer-use` — helper install, permissions and diagnostics.
    if group == Some("computer-use") {
        return catch(
            out,
            commands::computer_use::computer_use(command, rest, out),
        )
        .await;
    }

    // if (group === "desktop") — the desktop app's own settings document.
    if group == Some("desktop") {
        return catch(out, async {
            commands::desktop::desktop(command, rest, out)
        })
        .await;
    }

    // `future remote` — the devices paired to this machine's remote desktop.
    if group == Some("remote") {
        return catch(out, async {
            commands::remote::remote(command, rest, out).await
        })
        .await;
    }

    // if (group === "task") — reusable prompt + trigger + full-permission runs.
    if group == Some("task") {
        return catch(out, commands::task::task(command, rest, out)).await;
    }

    // `future app` — local apps (HTML/JS + a TypeScript backend); `panel`
    // stays a hidden alias for scripts written before the rename.
    if group == Some("app") || group == Some("panel") {
        return catch(out, commands::app::app(command, rest, out)).await;
    }

    // `future workspace` — the desktop app's workspaces, from the terminal.
    if group == Some("workspace") {
        return catch(out, commands::workspace::workspace(command, rest, out)).await;
    }

    // if (group === "auth" && (!command || command === "--help" || command === "-h"))
    if group == Some("auth")
        && (command.is_none() || command == Some("--help") || command == Some("-h"))
    {
        out.log(help::AUTH_GROUP_HELP);
        return 0;
    }

    // if (group === "auth" && command === "login")
    if group == Some("auth") && command == Some("login") {
        if rest.iter().any(|a| a == "--help" || a == "-h") {
            out.log(help::AUTH_LOGIN_HELP);
            return 0;
        }
        // `auth login` starts a device-code flow against the platform, so an
        // argument it does not understand must stop it here — never start a
        // login because of a typo (AXI principle 6; see the 2026-11-10
        // incident: a stray argument reached a destructive command body).
        let flags = match flags::parse_flags(rest, &["--url"], &[], &[]) {
            Ok(flags) => flags,
            Err(error) => return axi::usage_exit(out, &error, AUTH_LOGIN_USAGE),
        };
        if let Some(extra) = flags.positional.first() {
            return axi::usage_exit(
                out,
                &format!("unexpected argument: {extra}"),
                AUTH_LOGIN_USAGE,
            );
        }
        return catch(
            out,
            commands::auth::login(flags.value("--url").map(str::to_string), out),
        )
        .await;
    }

    // if (group === "auth" && command === "status")
    if group == Some("auth") && command == Some("status") {
        if axi::wants_help(rest) {
            out.log(help::AUTH_STATUS_HELP);
            return 0;
        }
        let flags = match flags::parse_flags(rest, &[], &[], &["--json"]) {
            Ok(flags) => flags,
            Err(error) => return axi::usage_exit(out, &error, AUTH_STATUS_USAGE),
        };
        if let Some(extra) = flags.positional.first() {
            return axi::usage_exit(
                out,
                &format!("unexpected argument: {extra}"),
                AUTH_STATUS_USAGE,
            );
        }
        return catch(out, commands::auth::status(flags.has("--json"), out)).await;
    }

    // if (group === "auth" && command === "credential")
    if group == Some("auth") && command == Some("credential") {
        if axi::wants_help(rest) {
            out.log(help::AUTH_CREDENTIAL_HELP);
            return 0;
        }
        let flags = match flags::parse_flags(rest, &[], &[], &["--json"]) {
            Ok(flags) => flags,
            Err(error) => return axi::usage_exit(out, &error, AUTH_CREDENTIAL_USAGE),
        };
        if let Some(extra) = flags.positional.first() {
            return axi::usage_exit(
                out,
                &format!("unexpected argument: {extra}"),
                AUTH_CREDENTIAL_USAGE,
            );
        }
        return catch(out, commands::auth::credential(flags.has("--json"), out)).await;
    }

    // if (group === "auth" && command === "logout")
    if group == Some("auth") && command == Some("logout") {
        if axi::wants_help(rest) {
            out.log(help::AUTH_LOGOUT_HELP);
            return 0;
        }
        // The incident this guard exists for: `future auth logout bogus` used
        // to sign the user out, because the body never looked at its arguments.
        // A destructive command takes no arguments, so anything here is refused
        // before it can run.
        if let Some(extra) = rest.first() {
            return axi::usage_exit(
                out,
                &format!("unexpected argument: {extra}"),
                AUTH_LOGOUT_USAGE,
            );
        }
        return catch(out, commands::auth::logout(out)).await;
    }

    // if (group === "auth") — unknown subcommand: show group help
    if group == Some("auth") {
        return unknown_subcommand(
            out,
            command.unwrap_or("undefined"),
            help::AUTH_GROUP_HELP_UNKNOWN,
        );
    }

    // if (group === "tools" && (!command || command === "--help" || command === "-h"))
    if group == Some("tools")
        && (command.is_none() || command == Some("--help") || command == Some("-h"))
    {
        out.log(help::TOOLS_GROUP_HELP);
        return 0;
    }

    // if (group === "tools" && isToolsCommand(command))
    if group == Some("tools") && commands::tools::is_tools_command(command) {
        let cmd = command.expect("is_tools_command implies a command");
        return catch(out, commands::tools::tools(cmd, rest, out)).await;
    }

    // if (group === "tools") — unknown subcommand
    if group == Some("tools") {
        return unknown_subcommand(out, command.unwrap_or("undefined"), help::TOOLS_GROUP_HELP);
    }

    // `future mcp` — the server list, their tools, and calling one.
    if group == Some("mcp") && matches!(command, Some("--help" | "-h")) {
        out.log(help::MCP_GROUP_HELP);
        return 0;
    }

    // Bare `future mcp` shows the configured servers rather than the help
    // screen (AXI principle 8): the help is one flag away.
    if group == Some("mcp") && command.is_none() {
        return catch(
            out,
            std::future::ready(commands::mcp_servers::list_servers(out)),
        )
        .await;
    }

    if group == Some("mcp") && commands::mcp_servers::is_mcp_command(command) {
        let cmd = command.expect("is_mcp_command implies a command");
        return catch(out, commands::mcp_servers::mcp(cmd, rest, out)).await;
    }

    if group == Some("mcp") {
        return unknown_subcommand(out, command.unwrap_or("undefined"), help::MCP_GROUP_HELP);
    }

    // if (group === "skills" && (!command || command === "--help" || command === "-h"))
    if group == Some("skills")
        && (command.is_none() || command == Some("--help") || command == Some("-h"))
    {
        out.log(help::SKILLS_GROUP_HELP);
        return 0;
    }

    // if (group === "skills" && isSkillsCommand(command))
    if group == Some("skills") && commands::skills::is_skills_command(command) {
        let cmd = command.expect("is_skills_command implies a command");
        return catch(out, commands::skills::skills(cmd, rest, out)).await;
    }

    // if (group === "skills") — unknown subcommand
    if group == Some("skills") {
        return unknown_subcommand(out, command.unwrap_or("undefined"), help::SKILLS_GROUP_HELP);
    }

    // if (group === "account" && (!command || command === "--help" || command === "-h"))
    if group == Some("account")
        && (command.is_none() || command == Some("--help") || command == Some("-h"))
    {
        out.log(help::ACCOUNT_GROUP_HELP);
        return 0;
    }

    // if (group === "account" && isAccountCommand(command))
    if group == Some("account") && commands::account::is_account_command(command) {
        let cmd = command.expect("is_account_command implies a command");
        return catch(out, commands::account::account(cmd, rest, out)).await;
    }

    // if (group === "account") — unknown subcommand
    if group == Some("account") {
        return unknown_subcommand(
            out,
            command.unwrap_or("undefined"),
            help::ACCOUNT_GROUP_HELP,
        );
    }

    // if (group === "run") — args.slice(1) is everything after "run"
    if group == Some("run") {
        return catch(
            out,
            commands::run::run_command(args.get(1..).unwrap_or(&[]), out),
        )
        .await;
    }

    if group == Some("logs") {
        return catch(
            out,
            std::future::ready(commands::logs::run(&args[1..], out)),
        )
        .await;
    }

    // if (group === "models")
    if group == Some("models") {
        if command == Some("--help")
            || command == Some("-h")
            || rest.iter().any(|a| a == "--help" || a == "-h")
        {
            out.log(help::MODELS_HELP);
            return 0;
        }
        // Everything after the group is forwarded: `models` dispatches its own
        // `refresh` subcommand, and any remaining positional is the explicit
        // agent address the listing accepts (`models(args)` in commands/models.rs).
        let models_args: Vec<String> = command
            .into_iter()
            .chain(rest.iter().map(String::as_str))
            .map(str::to_string)
            .collect();
        return catch(out, commands::models::models(&models_args, out)).await;
    }

    // if (group === "session")
    if group == Some("session") {
        return catch(out, commands::session::session(command, rest, out)).await;
    }

    // if (group === "doctor")
    if group == Some("doctor") {
        // `doctor` has no subcommand, so its flags arrive in `command`, not in
        // `rest`: pass everything after the group name, or `future doctor
        // --json` silently runs the text report.
        return catch(out, commands::doctor::doctor(&args[1..], out)).await;
    }

    // Bare `future` is the home view, not the help screen (AXI principle 8:
    // "content first"). It reports the state an agent opens with — agent,
    // model, sessions, tasks, skills — and ends with the commands to run.
    if group.is_none() {
        commands::home::home(out).await;
        return out.exit_code();
    }

    // `--help`, `-h` and `help` print the main help and succeed. Everything
    // above is a known group; anything else is an error.
    if matches!(group, Some("--help" | "-h" | "help")) {
        out.log(&help::main_help());
        return 0;
    }
    // An unknown group used to fall through to the same help with exit 0, which
    // turned a typo - or a group removed by a rename - into a silent no-op:
    // `future loop status` printed the help, exited 0, and looked like it had
    // run. Report it like any other unknown input instead.
    let name = group.unwrap_or_default();
    out.log_err(&format!("Unknown group: {name}\n"));
    out.log_err("Run 'future --help' for the list of groups.");
    axi::EXIT_USAGE
}

const AUTH_LOGIN_USAGE: &str = "Usage: future auth login [--url <platform-url>]";
const AUTH_STATUS_USAGE: &str = "Usage: future auth status [--json]";
const AUTH_CREDENTIAL_USAGE: &str = "Usage: future auth credential [--json]";
const AUTH_LOGOUT_USAGE: &str = "Usage: future auth logout"; // takes no arguments: it removes the credential

/// The help page a `--help` request gets, or `None` when the group's own handler
/// prints a more specific page for this subcommand.
///
/// `None` is the delicate half: it means "the handler already does the right
/// thing", so this table must list exactly the pairs whose dedicated pages are
/// asserted by `all_help_outputs_match_help_constants` and by the `remote` /
/// `desktop settings` / `config get|set` pages. Everything else gets the group
/// page, which is the behaviour a help request is allowed to have: print text,
/// touch nothing.
fn help_page(group: &str, command: Option<&str>) -> Option<&'static str> {
    let sub = match command {
        Some("--help" | "-h") | None => None,
        other => other,
    };
    match (group, sub) {
        // Pairs that own a dedicated page (their handler prints it).
        ("session", Some("list" | "set" | "archive" | "pin" | "unpin" | "pinned")) => None,
        ("workspace", Some("archive" | "pin" | "unpin")) => None,
        ("desktop", Some("settings")) => None,
        ("desktop", None) | ("workspace", None) => None,
        ("config", None) | ("config", Some("get" | "set")) => None,
        ("auth", Some("login" | "status" | "credential" | "logout")) => None,
        ("auth", None) => None,
        // `remote` carries a page per subcommand.
        ("remote", _) => None,
        // `init` only has its own page.
        ("init", _) => None,
        // `task`/`mcp` list have their own page; the rest get the group page.
        ("task", Some("list")) => None,
        ("mcp", Some("list")) => None,

        ("skills", _) => Some(help::SKILLS_GROUP_HELP),
        ("account", _) => Some(help::ACCOUNT_GROUP_HELP),
        ("tools", _) => Some(help::TOOLS_GROUP_HELP),
        ("models", _) => Some(help::MODELS_HELP),
        ("doctor", _) => Some(help::DOCTOR_HELP),
        ("session", _) => Some(commands::session::SESSION_HELP),
        ("task", _) => Some(help::TASK_HELP),
        ("mcp", _) => Some(help::MCP_GROUP_HELP),
        ("workspace", _) => Some(help::WORKSPACE_HELP),
        ("computer-use", _) => Some(commands::computer_use::HELP),
        ("data", _) => Some(commands::data::HELP),
        ("fusion", _) => Some(commands::fusion::HELP),
        ("persistent", _) => Some(commands::persistent::HELP),
        ("logs", _) => Some(commands::logs::HELP),
        ("version", _) => Some(help::VERSION_HELP),
        _ => None,
    }
}

/// An unknown subcommand: the reason, the group's help, and a usage exit code.
/// AXI principle 6 — a mistyped subcommand must not read as a success. These
/// groups used to print the help and exit 0, which made `future tools bogus`
/// look like it had run. The help is still printed (the reader needs it), but
/// the exit code now says "you asked for something that does not exist".
fn unknown_subcommand(out: &Output, name: &str, help: &str) -> i32 {
    out.log_err(&format!("Unknown command: {name}\n"));
    out.log(help);
    out.set_exit_code(axi::EXIT_USAGE);
    out.exit_code()
}

/// Port of `main().catch(...)`: a rejected command promise becomes
/// `console.error(error.message)` on stderr with exit code 1. The final exit
/// code is the max of the command result and any `process.exitCode` set
/// during the run (`installBuiltinSkills` sets it on catalog failure and
/// continues), exactly like Node.
fn catch<'a, F>(out: &'a Output, fut: F) -> impl Future<Output = i32> + 'a
where
    F: Future<Output = Result<(), String>> + 'a,
{
    // Box before constructing the await wrapper. Keeping each command's full
    // HTTP/RPC future inline in dispatch overflows the Windows main stack in
    // debug builds (auth/config subprocesses fail with STATUS_STACK_OVERFLOW).
    let fut = Box::pin(fut);
    async move {
        let code = match fut.await {
            Ok(()) => 0,
            Err(msg) if msg == HANDLED_EXIT => 1,
            Err(msg) => {
                out.log_err(&msg);
                // A usage mistake is exit 2 wherever it is raised: a group that
                // has not adopted `axi::usage` still builds a `Usage: …` string,
                // and the documented contract (`CLI.md`) must hold for it too.
                if axi::is_usage_error(&msg) {
                    axi::EXIT_USAGE
                } else {
                    1
                }
            }
        };
        code.max(out.exit_code())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run the dispatch with captured output; returns (exit_code, stdout, stderr).
    async fn run(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let (out, cap) = Output::memory();
        let code = dispatch(&args, &out).await;
        let stdout = String::from_utf8(cap.out.lock().expect("poisoned").clone()).unwrap();
        let stderr = String::from_utf8(cap.err.lock().expect("poisoned").clone()).unwrap();
        (code, stdout, stderr)
    }

    #[tokio::test]
    async fn version_flags() {
        for flag in ["--version", "-v"] {
            let (code, stdout, stderr) = run(&[flag]).await;
            assert_eq!(code, 0);
            assert_eq!(stdout, format!("future v{}\n", version::VERSION));
            assert_eq!(stderr, "");
        }
        // The bare `version` form prints the same string as `--version`, so
        // existing callers keep working.
        let (code, stdout, stderr) = run(&["version"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("future v{}\n", version::VERSION));
        assert_eq!(stderr, "");
    }

    /// `version --json` reports the build identity a support conversation (or an
    /// agent) needs, and the two forms agree on the version string.
    #[tokio::test]
    async fn version_json_reports_the_build_identity() {
        let (code, stdout, stderr) = run(&["version", "--json"]).await;
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stderr, "");
        let info: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(info["version"], version::VERSION);
        assert_eq!(info["isRelease"], version::is_release(version::VERSION));
        assert!(info["buildTarget"].is_string(), "{stdout}");
        // Locally this is a real commit; a tarball build reports null instead.
        if let Some(commit) = info["gitCommit"].as_str() {
            assert_eq!(commit.len(), 40, "{stdout}");
        }
    }

    #[tokio::test]
    async fn version_help_and_unknown_argument() {
        for values in [
            vec!["version", "--help"],
            vec!["version", "-h"],
            vec!["version", "--json", "--help"],
        ] {
            let (code, stdout, stderr) = run(&values).await;
            assert_eq!(code, 0, "{values:?}");
            assert_eq!(stdout, format!("{}\n", help::VERSION_HELP), "{values:?}");
            assert_eq!(stderr, "", "{values:?}");
        }
        let (code, stdout, stderr) = run(&["version", "bogus"]).await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "");
        assert_eq!(
            stderr,
            "Unknown argument: bogus\n\nUsage: future version [--json]\n"
        );
    }

    /// Bare `future` is the home view, not the help screen: AXI principle 8
    /// ("content first") asks a tool to show live state when run with no
    /// arguments, because a help screen says what could be done and nothing
    /// about what *is*. `--help` remains the way to get the help.
    #[tokio::test]
    async fn no_args_prints_the_home_view() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let _addr = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("127.0.0.1:1"),
        )]);
        let (code, stdout, stderr) = run(&[]).await;
        assert_eq!(code, 0);
        assert_ne!(stdout, format!("{}\n", help::main_help()));
        // Every line states something an agent opens with, and the block ends
        // with the commands that continue from it.
        for prefix in [
            "bin:",
            "description:",
            "version:",
            "home:",
            "agent:",
            "sessions:",
            "model:",
            "tasks:",
            "skills:",
        ] {
            assert!(stdout.contains(prefix), "missing {prefix} in: {stdout}");
        }
        assert!(stdout.contains("\nhelp["), "{stdout}");
        assert!(stdout.contains("Run `future --help`"), "{stdout}");
        assert_eq!(stderr, "");
    }

    /// The help invocations keep printing the main help and succeeding.
    #[tokio::test]
    async fn help_invocations_print_main_help() {
        for args in [&["--help"][..], &["-h"][..], &["help"][..]] {
            let (code, stdout, stderr) = run(args).await;
            assert_eq!(code, 0, "{args:?}");
            assert_eq!(stdout, format!("{}\n", help::main_help()), "{args:?}");
            assert_eq!(stderr, "", "{args:?}");
        }
    }

    /// An unknown group is an error, not a silent help print: it must not exit 0
    /// (a removed group would otherwise look like it had run).
    #[tokio::test]
    async fn unknown_group_is_an_error() {
        let (code, stdout, stderr) = run(&["bogus"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stdout, "", "help must not be printed as if it succeeded");
        assert!(stderr.contains("Unknown group: bogus"), "{stderr}");
        // `future loop status` — the removed group - reports the same way rather
        // than looking like it ran.
        let (code, stdout, stderr) = run(&["loop", "status"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stdout, "");
        assert!(stderr.contains("Unknown group: loop"), "{stderr}");
    }

    /// Every group the help advertises must still be dispatched, so the new
    /// error path cannot swallow a real one.
    #[tokio::test]
    async fn advertised_groups_still_dispatch() {
        for group in [
            "init",
            "config",
            "desktop",
            "data",
            "workspace",
            "auth",
            "account",
            "run",
            "skills",
            "task",
            "tools",
            "mcp",
            "models",
            "session",
            "doctor",
            "version",
        ] {
            let (_, stdout, stderr) = run(&[group, "--help"]).await;
            assert!(
                !stderr.contains("Unknown group"),
                "`{group}` must still be a known group: {stderr}"
            );
            assert!(!stdout.is_empty(), "`{group} --help` printed nothing");
        }
    }

    #[tokio::test]
    async fn task_add_duplicate_name_prints_a_sentence_and_fails() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let first = run(&[
            "task", "add", "--name", "nightly", "--prompt", "one", "--cwd", "/tmp", "--daily",
        ])
        .await;
        assert_eq!(first.0, 0, "stderr: {}", first.2);

        // #1517: the harness asserts stderr carries no `UNIQUE constraint
        // failed: tasks.name` — the sentence must be written for the user, and
        // the exit code must still say it failed.
        let (code, stdout, stderr) = run(&[
            "task", "add", "--name", "nightly", "--prompt", "two", "--cwd", "/tmp", "--daily",
        ])
        .await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "", "a refused add creates nothing to print");
        assert!(!stderr.contains("UNIQUE"), "stderr: {stderr}");
        assert!(!stderr.contains("constraint"), "stderr: {stderr}");
        assert!(stderr.contains("\"nightly\""), "stderr: {stderr}");
        assert!(stderr.contains("already exists"), "stderr: {stderr}");

        // The one row that exists is still the first task, and the store works.
        let (code, stdout, stderr) = run(&["task", "list", "--json"]).await;
        assert_eq!(code, 0, "stderr: {stderr}");
        assert_eq!(stdout.matches("nightly").count(), 1, "stdout: {stdout}");
        assert!(!stdout.contains("\"two\""), "stdout: {stdout}");
    }

    #[tokio::test]
    async fn init_help_and_unknown_arg() {
        let (code, stdout, _) = run(&["init", "--help"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{}\n", help::INIT_HELP));

        let (code, stdout, stderr) = run(&["init", "foo"]).await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "");
        assert_eq!(stderr, "Unknown argument: foo\n\nUsage: future init\n");
    }

    #[tokio::test]
    async fn init_restart_agent_reaches_the_command_and_refuses_remote_agents() {
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("10.0.0.5:50051"),
        )]);
        let (code, stdout, stderr) = run(&["init", "--restart-agent"]).await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "");
        assert!(stderr.contains("remote"), "{stderr}");
        assert!(stderr.contains("restart it on that host"), "{stderr}");
        assert!(!stderr.contains("Unknown argument"), "{stderr}");
    }

    #[tokio::test]
    async fn config_help_and_unknown_arg() {
        let (code, stdout, stderr) = run(&["config", "--help"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{}\n", help::CONFIG_HELP));
        assert_eq!(stderr, "");

        let (code, stdout, stderr) = run(&["config", "unexpected"]).await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "");
        assert_eq!(
            stderr,
            "Unknown argument: unexpected\n\nUsage: future config [get [<key>] | set <key> <value>]\n"
        );
    }

    /// `config get` / `config set` are reachable from the dispatcher, print
    /// their own help without touching the file, and read the Agent's settings
    /// document from the FUTURE_HOME in effect.
    #[tokio::test]
    async fn config_get_and_set_dispatch() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let _env =
            crate::test_env::EnvGuard::set(&[("FUTURE_HOME", dir.path().as_os_str().to_owned())]);

        for (args, expected) in [
            (vec!["config", "get", "--help"], help::CONFIG_GET_HELP),
            (vec!["config", "set", "--help"], help::CONFIG_SET_HELP),
        ] {
            let (code, stdout, stderr) = run(&args).await;
            assert_eq!(code, 0, "{args:?}");
            assert_eq!(stdout, format!("{expected}\n"), "{args:?}");
            assert_eq!(stderr, "", "{args:?}");
        }

        let (code, stdout, stderr) = run(&["config", "get"]).await;
        assert_eq!(code, 0);
        assert!(stdout.contains("defaultPermissionLevel = all"), "{stdout}");
        assert_eq!(stderr, "");

        let (code, stdout, stderr) = run(&["config", "set", "maxTurns", "9"]).await;
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("maxTurns = 9"), "{stdout}");

        let (code, stdout, stderr) = run(&["config", "get", "maxTurns"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, "9\n");
        assert_eq!(stderr, "");

        // A rejected write is reported as a command failure, not a traceback.
        let (code, stdout, stderr) = run(&["config", "set", "maxTurns", "-1"]).await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "");
        assert!(
            stderr.starts_with("maxTurns must be at least 0"),
            "{stderr}"
        );
    }

    #[tokio::test]
    async fn desktop_settings_dispatch_routes_reads_writes_and_help() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().expect("tempdir");
        let _env = crate::test_env::EnvGuard::set(&[("HOME", dir.path().as_os_str().to_owned())]);

        // A bare `desktop` and the settings help both print the group help.
        for args in [
            &["desktop"][..],
            &["desktop", "--help"][..],
            &["desktop", "settings", "--help"][..],
        ] {
            let (code, stdout, stderr) = run(args).await;
            assert_eq!(code, 0, "{args:?}");
            assert_eq!(stdout, format!("{}\n", help::DESKTOP_HELP), "{args:?}");
            assert_eq!(stderr, "", "{args:?}");
        }

        // Reads report defaults before the desktop app has ever written one.
        let (code, stdout, stderr) = run(&["desktop", "settings"]).await;
        assert_eq!(code, 0, "{stderr}");
        assert!(stdout.contains("approvalTier = off"), "{stdout}");
        assert!(stdout.contains("bellOnComplete = true"), "{stdout}");

        // A write is visible to the next read, bare for scripting.
        let (code, _, stderr) =
            run(&["desktop", "settings", "set", "bellOnComplete", "false"]).await;
        assert_eq!(code, 0, "{stderr}");
        let (code, stdout, stderr) = run(&["desktop", "settings", "get", "bellOnComplete"]).await;
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, "false\n");

        // A rejected value is a command failure, not a traceback.
        let (code, stdout, stderr) =
            run(&["desktop", "settings", "set", "titleLanguage", "fr"]).await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "");
        assert!(
            stderr.contains("titleLanguage must be en or zh"),
            "{stderr}"
        );

        // An unknown subcommand is a usage error: the reason and the usage
        // line, and exit 2 (not "the command ran and failed").
        let (code, stdout, stderr) = run(&["desktop", "bogus"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stdout, "");
        assert!(stderr.contains("Unknown argument: bogus"), "{stderr}");
    }

    #[tokio::test]
    async fn auth_group_help_variants() {
        // Plain group help.
        let (code, stdout, stderr) = run(&["auth"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{}\n", help::AUTH_GROUP_HELP));
        assert_eq!(stderr, "");

        // Unknown subcommand: error on stderr + the OTHER group-help variant,
        // and a usage exit code — a typo must not read as a success.
        let (code, stdout, stderr) = run(&["auth", "bogus"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stderr, "Unknown command: bogus\n\n");
        assert_eq!(stdout, format!("{}\n", help::AUTH_GROUP_HELP_UNKNOWN));
        assert_ne!(help::AUTH_GROUP_HELP, help::AUTH_GROUP_HELP_UNKNOWN);
    }

    #[tokio::test]
    async fn auth_login_url_parsing_reaches_login() {
        // Both value forms route into login; with an unreachable --url the
        // device-code POST fails fast with a Network error and exit code 1.
        // Isolated HOME: login reads ~/.future/agent/auth.json, and the
        // shared env lock prevents other env-mutating tests from racing us.
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        for args in [
            &["auth", "login", "--url", "http://127.0.0.1:1"][..],
            &["auth", "login", "--url=http://127.0.0.1:1"][..],
        ] {
            let (code, _, stderr) = run(args).await;
            assert_eq!(code, 1);
            assert!(
                stderr.contains("Network error"),
                "args={args:?} stderr={stderr:?}"
            );
        }

        // A stray argument is a usage error, not a login attempt: `auth login`
        // starts a device-code flow against the platform, so it must not start
        // one because of a typo (nor must a destructive command).
        let (code, stdout, stderr) =
            run(&["auth", "login", "--url", "http://127.0.0.1:1", "extra"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stdout, "");
        assert!(stderr.contains("unexpected argument: extra"), "{stderr}");
    }

    /// Flags of a subcommand-less group arrive as `command`, not `rest`:
    /// `future doctor --json` must actually print JSON. (The unit test for
    /// `doctor()` passes its args directly, which is exactly why this bug
    /// survived it.)
    #[tokio::test]
    async fn doctor_flags_reach_the_command_from_the_dispatcher() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let (code, stdout, _) = run(&["doctor", "--json"]).await;
        assert_eq!(code, 0);
        let report: serde_json::Value =
            serde_json::from_str(&stdout).expect("doctor --json must print a JSON document");
        assert!(report["checks"].is_array(), "{stdout}");

        // `--strict` travels the same way and is a failure in a bare home.
        let (code, _, _) = run(&["doctor", "--strict"]).await;
        assert_eq!(code, 1, "--strict with warnings is a non-zero exit");
    }

    /// `--help` is a read. These four used to reach a command body: one logged
    /// the user out, one ran a skill sync (a write), one started the channel
    /// bridge, and one ran a full environment diagnostic.
    #[tokio::test]
    async fn help_never_runs_a_command() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        for (args, expected) in [
            (&["skills", "update", "--help"][..], help::SKILLS_GROUP_HELP),
            (
                &["skills", "install", "--help"][..],
                help::SKILLS_GROUP_HELP,
            ),
            (
                &["account", "balance", "--help"][..],
                help::ACCOUNT_GROUP_HELP,
            ),
            (&["tools", "list", "--help"][..], help::TOOLS_GROUP_HELP),
            (&["doctor", "--help"][..], help::DOCTOR_HELP),
            (
                &["session", "info", "--help"][..],
                commands::session::SESSION_HELP,
            ),
            (&["task", "run", "--help"][..], help::TASK_HELP),
            (&["mcp", "status", "--help"][..], help::MCP_GROUP_HELP),
            (&["workspace", "list", "--help"][..], help::WORKSPACE_HELP),
            (
                &["session", "pin", "--help"][..],
                commands::pin::SESSION_HELP,
            ),
            (
                &["session", "pinned", "--help"][..],
                commands::pin::LIST_HELP,
            ),
        ] {
            let (code, stdout, stderr) = run(args).await;
            assert_eq!(code, 0, "{args:?} stderr={stderr}");
            assert_eq!(stdout, format!("{expected}\n"), "{args:?}");
            assert_eq!(stderr, "", "{args:?}");
        }
    }

    /// `auth logout` takes no arguments, so a stray one is refused *before* the
    /// credential is touched. This is the 2026-11-10 incident as a test: the
    /// audit worker ran `future auth logout bogus` as a "usage error probe" and
    /// really signed the user out.
    #[tokio::test]
    async fn auth_logout_refuses_arguments_without_touching_the_credential() {
        let _guard = crate::test_env::lock_env().await;
        let home = crate::test_env::EnvGuard::temp_home();
        let path = future_agent::utils::default_config_dir().join("auth.json");
        std::fs::create_dir_all(path.parent().expect("parent")).unwrap();
        std::fs::write(
            &path,
            r#"{"future": {"type": "api_key", "key": "SYNTHETIC", "base_url": "https://x/api"}}"#,
        )
        .unwrap();
        let before = std::fs::read(&path).unwrap();

        for args in [
            &["auth", "logout", "bogus"][..],
            &["auth", "logout", "--yolo"][..],
        ] {
            let (code, stdout, stderr) = run(args).await;
            assert_eq!(code, crate::axi::EXIT_USAGE, "{args:?}");
            assert_eq!(stdout, "", "{args:?}");
            assert!(stderr.contains("unexpected argument"), "{args:?}: {stderr}");
            assert_eq!(
                std::fs::read(&path).unwrap(),
                before,
                "{args:?} must not rewrite auth.json"
            );
        }
        let _ = home;

        // `--help` is a read too, and reports the page.
        let (code, stdout, _) = run(&["auth", "logout", "--help"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{}\n", help::AUTH_LOGOUT_HELP));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[tokio::test]
    async fn all_help_outputs_match_help_constants() {
        // Golden: every --help/-h path must print exactly the ported help
        // text (verified byte-identical against the TS CLI in the diff
        // battery) on stdout with exit 0 and empty stderr.
        let cases: &[(&[&str], &str)] = &[
            (&["init", "--help"], help::INIT_HELP),
            (&["init", "-h"], help::INIT_HELP),
            (&["config", "--help"], help::CONFIG_HELP),
            (&["config", "-h"], help::CONFIG_HELP),
            (&["desktop", "--help"], help::DESKTOP_HELP),
            (&["desktop", "-h"], help::DESKTOP_HELP),
            (&["desktop", "settings", "--help"], help::DESKTOP_HELP),
            (
                &["desktop", "settings", "get", "--help"],
                help::DESKTOP_GET_HELP,
            ),
            (
                &["desktop", "settings", "set", "--help"],
                help::DESKTOP_SET_HELP,
            ),
            (&["auth", "--help"], help::AUTH_GROUP_HELP),
            (&["auth", "-h"], help::AUTH_GROUP_HELP),
            (&["auth", "login", "--help"], help::AUTH_LOGIN_HELP),
            (&["auth", "login", "-h"], help::AUTH_LOGIN_HELP),
            (&["auth", "status", "--help"], help::AUTH_STATUS_HELP),
            (
                &["auth", "credential", "--help"],
                help::AUTH_CREDENTIAL_HELP,
            ),
            (&["auth", "logout", "--help"], help::AUTH_LOGOUT_HELP),
            (&["account", "--help"], help::ACCOUNT_GROUP_HELP),
            (&["skills", "--help"], help::SKILLS_GROUP_HELP),
            (&["tools", "--help"], help::TOOLS_GROUP_HELP),
            (&["models", "--help"], help::MODELS_HELP),
            (&["models", "-h"], help::MODELS_HELP),
            (&["session", "--help"], commands::session::SESSION_HELP),
            (&["session", "-h"], commands::session::SESSION_HELP),
            (
                &["session", "archive", "--help"],
                commands::archive::SESSION_HELP,
            ),
            (&["session", "pin", "--help"], commands::pin::SESSION_HELP),
            (&["session", "unpin", "-h"], commands::pin::SESSION_HELP),
            (&["session", "pinned", "--help"], commands::pin::LIST_HELP),
            (
                &["workspace", "archive", "--help"],
                commands::archive::WORKSPACE_HELP,
            ),
            (
                &["workspace", "pin", "--help"],
                commands::pin::WORKSPACE_HELP,
            ),
            (&["workspace", "unpin", "-h"], commands::pin::WORKSPACE_HELP),
            (
                &["session", "set", "--help"],
                commands::session::SESSION_SET_HELP,
            ),
            (
                &["session", "set", "sess-1", "-h"],
                commands::session::SESSION_SET_HELP,
            ),
        ];
        for (args, expected) in cases {
            let (code, stdout, stderr) = run(args).await;
            assert_eq!(code, 0, "args {args:?}");
            assert_eq!(stdout, format!("{expected}\n"), "args {args:?}");
            assert_eq!(stderr, "", "args {args:?}");
        }
    }

    #[tokio::test]
    async fn tools_skills_account_predicates() {
        assert!(commands::tools::is_tools_command(Some("list")));
        assert!(!commands::tools::is_tools_command(Some("bogus")));
        assert!(!commands::tools::is_tools_command(None));
        assert!(commands::skills::is_skills_command(Some("install-builtin")));
        assert!(!commands::skills::is_skills_command(Some("bogus")));
        assert!(commands::account::is_account_command(Some("balance")));
        assert!(!commands::account::is_account_command(Some("bogus")));
    }

    // ── Dispatch routing into each command group ────────────────────

    // On Windows the host platform is `win32`, so `init` links nothing and
    // succeeds; the unix host reports the test binary as unusable.
    #[cfg(unix)]
    #[tokio::test]
    async fn init_dispatch_reaches_command() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        // init runs against the test binary (not named "future") → exit 1.
        let (code, _, stderr) = run(&["init"]).await;
        assert_eq!(code, 1);
        assert!(
            stderr.contains("Cannot initialize command links"),
            "stderr: {stderr}"
        );
    }

    #[tokio::test]
    async fn tools_dispatch_and_unknown_subcommand() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let _env = crate::test_env::EnvGuard::remove(&["FUTURE_API_KEY", "FUTURE_API_TEST_KEY"]);
        // Known subcommand routes into tools() (local tools still render).
        let (code, stdout, _) = run(&["tools", "list"]).await;
        assert_eq!(code, 0);
        assert!(stdout.contains("tools available."), "stdout: {stdout}");
        // Unknown subcommand → stderr note + group help, and a usage exit code.
        let (code, stdout, stderr) = run(&["tools", "bogus"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stderr, "Unknown command: bogus\n\n");
        assert_eq!(stdout, format!("{}\n", help::TOOLS_GROUP_HELP));
    }

    #[tokio::test]
    async fn mcp_dispatch_config_and_unknown_subcommand() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let _env = crate::test_env::EnvGuard::remove(&["FUTURE_HOME"]);

        // Nothing configured yet: `list` says so and names the file it writes.
        let (code, stdout, _) = run(&["mcp", "list"]).await;
        assert_eq!(code, 0);
        assert!(
            stdout.contains("No MCP servers are configured."),
            "stdout: {stdout}"
        );
        assert!(stdout.contains("mcp.json"), "stdout: {stdout}");

        // A server that is not configured is an error, and it says what is.
        let (code, _, stderr) = run(&["mcp", "tools", "nope"]).await;
        assert_eq!(code, 1);
        assert!(
            stderr.contains("unknown MCP server 'nope'"),
            "stderr: {stderr}"
        );

        // `status` with nothing configured says so too, and does not fail: an
        // empty list is a state, not an unreachable server.
        let (code, stdout, _) = run(&["mcp", "status"]).await;
        assert_eq!(code, 0, "stdout: {stdout}");
        assert!(
            stdout.contains("No MCP servers are configured."),
            "stdout: {stdout}"
        );

        // `add` writes the configuration; `list` reads it back. The repeated
        // `--arg --mcp` is how an MCP server is spawned, dash and all.
        let (code, stdout, _) =
            run(&["mcp", "add", "rea", "--command", "rea", "--arg", "--mcp"]).await;
        assert_eq!(code, 0);
        assert!(stdout.contains("rea --mcp"), "stdout: {stdout}");
        let (code, stdout, _) = run(&["mcp", "list"]).await;
        assert_eq!(code, 0);
        assert!(stdout.contains("rea --mcp"), "stdout: {stdout}");
        // Principle 4: the count is stated, and the config path is still named.
        assert!(stdout.starts_with("count: 1\n"), "stdout: {stdout}");
        assert!(stdout.contains("config:"), "stdout: {stdout}");
        assert!(
            stdout.contains("Run `future mcp status`"),
            "stdout: {stdout}"
        );

        // An unreachable server is a failed check (the entry above only records
        // what is configured). A nonexistent program is the deterministic case:
        // `rea` itself would be reachable wherever REA is installed.
        let (code, _, _) = run(&["mcp", "add", "ghost", "--command", "no-such-program-xyz"]).await;
        assert_eq!(code, 0);
        let (code, stdout, _) = run(&["mcp", "status", "ghost"]).await;
        assert_eq!(code, 1, "stdout: {stdout}");
        assert!(stdout.contains("FAILED"), "stdout: {stdout}");
        assert!(stdout.contains("no-such-program-xyz"), "stdout: {stdout}");
        assert!(
            stdout.contains("0/1 server(s) reachable"),
            "stdout: {stdout}"
        );
        let (code, _, _) = run(&["mcp", "remove", "ghost"]).await;
        assert_eq!(code, 0);

        // `remove` takes it back out.
        let (code, _, _) = run(&["mcp", "remove", "rea"]).await;
        assert_eq!(code, 0);
        let (_, stdout, _) = run(&["mcp", "list"]).await;
        assert!(
            stdout.contains("No MCP servers are configured."),
            "stdout: {stdout}"
        );

        // `serve` is dispatched too; with no such server it fails before reading
        // any request, rather than blocking on stdin.
        let (code, _, stderr) = run(&["mcp", "serve", "nope"]).await;
        assert_eq!(code, 1);
        assert!(
            stderr.contains("unknown MCP server 'nope'"),
            "stderr: {stderr}"
        );

        // Unknown subcommand → group help, and a usage exit code.
        let (code, stdout, stderr) = run(&["mcp", "bogus"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stderr, "Unknown command: bogus\n\n");
        assert_eq!(stdout, format!("{}\n", help::MCP_GROUP_HELP));
    }

    #[tokio::test]
    async fn skills_dispatch_and_unknown_subcommand() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let _grpc = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("127.0.0.1:1"),
        )]);
        // skills uninstall without a name: sets exit code 1 via Output while
        // returning Ok — catch() merges it (process.exitCode semantics).
        let (code, _, stderr) = run(&["skills", "uninstall"]).await;
        assert_eq!(code, 1);
        assert!(
            stderr.contains("Usage: future skills uninstall"),
            "stderr: {stderr}"
        );
        // Unknown subcommand → group help, and a usage exit code.
        let (code, stdout, stderr) = run(&["skills", "bogus"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stderr, "Unknown command: bogus\n\n");
        assert_eq!(stdout, format!("{}\n", help::SKILLS_GROUP_HELP));
    }

    #[tokio::test]
    async fn account_dispatch_and_unknown_subcommand() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        // Known subcommand routes in; without auth it fails with exit 1.
        let (code, _, stderr) = run(&["account", "profile"]).await;
        assert_eq!(code, 1);
        assert!(stderr.contains("No API key found"), "stderr: {stderr}");
        // Unknown subcommand → group help, and a usage exit code.
        let (code, stdout, stderr) = run(&["account", "bogus"]).await;
        assert_eq!(code, crate::axi::EXIT_USAGE);
        assert_eq!(stderr, "Unknown command: bogus\n\n");
        assert_eq!(stdout, format!("{}\n", help::ACCOUNT_GROUP_HELP));
    }

    #[tokio::test]
    async fn run_dispatch_no_prompt() {
        let (code, _, stderr) = run(&["run"]).await;
        assert_eq!(code, 1);
        assert!(stderr.contains("No prompt provided."), "stderr: {stderr}");
    }

    #[tokio::test]
    async fn models_refresh_routes_to_the_sync_path() {
        let _guard = crate::test_env::lock_env().await;
        // Isolated home: the refresh path reads the Future credential, and a test
        // must never consult (or refresh) the developer's real catalogue.
        let _home = crate::test_env::EnvGuard::temp_home();
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("127.0.0.1:1"),
        )]);
        // The subcommand reaches the refresh path, not the listing: with no agent
        // and no credential it says what to do instead of printing a model list.
        let (code, stdout, stderr) = run(&["models", "refresh"]).await;
        assert_eq!(code, 1);
        assert_eq!(stdout, "");
        assert!(
            stderr.contains("no Future credential is configured"),
            "stderr: {stderr}"
        );
        // Help still wins over the subcommand.
        let (code, stdout, _) = run(&["models", "refresh", "--help"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{}\n", help::MODELS_HELP));
    }

    #[tokio::test]
    async fn models_json_flag_routing_and_rest_help() {
        let _guard = crate::test_env::lock_env().await;
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("127.0.0.1:1"),
        )]);
        // --json immediately after the group is forwarded into models args.
        let (code, stdout, _) = run(&["models", "--json"]).await;
        assert_eq!(code, 1);
        assert!(stdout.starts_with("{\"error\":"), "stdout: {stdout}");
        // --help in the REST position still prints help.
        let (code, stdout, _) = run(&["models", "zzz", "--help"]).await;
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{}\n", help::MODELS_HELP));
        // A plain rest arg routes into the text-mode listing (agent down →
        // error exit).
        let (code, _, stderr) = run(&["models", "zzz"]).await;
        assert_eq!(code, 1);
        assert!(!stderr.is_empty(), "stderr: {stderr}");
    }

    /// The bare group names and the `auth` usage arms no other test takes.
    ///
    /// Every one of these is a read: a group name with no subcommand prints
    /// that group's page (except `mcp`, whose bare form lists what is
    /// configured, AXI principle 8), and each `auth` subcommand refuses an
    /// argument it does not understand *before* it starts a login or prints
    /// anything about the account.
    #[tokio::test]
    async fn bare_groups_and_auth_usage_arms_answer_without_side_effects() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let _grpc = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("127.0.0.1:1"),
        )]);

        for (args, page) in [
            (vec!["tools"], help::TOOLS_GROUP_HELP),
            (vec!["skills"], help::SKILLS_GROUP_HELP),
            (vec!["account"], help::ACCOUNT_GROUP_HELP),
            (vec!["mcp", "--help"], help::MCP_GROUP_HELP),
            (vec!["models", "--help"], help::MODELS_HELP),
        ] {
            let (code, stdout, _) = run(&args).await;
            assert_eq!(code, 0, "{args:?}");
            assert_eq!(stdout, format!("{page}\n"), "{args:?}");
        }

        // Bare `future mcp` lists the configured servers instead of a page.
        let (code, stdout, _) = run(&["mcp"]).await;
        assert_eq!(code, 0);
        assert!(
            stdout.contains("No MCP servers are configured."),
            "stdout: {stdout}"
        );

        // `future logs` with no argument is the status read.
        let (code, stdout, _) = run(&["logs"]).await;
        assert_eq!(code, 0);
        assert!(!stdout.is_empty(), "stdout: {stdout}");

        // The fusion group's dispatch: an unmodelled subcommand is refused by
        // the group itself, not by the router.
        let (code, _, stderr) = run(&["fusion", "bogus"]).await;
        assert_eq!(code, 1);
        assert!(stderr.contains("future fusion show"), "stderr: {stderr}");

        // `auth` parses its own arguments, and a parse error or a stray
        // positional is a usage exit with that subcommand's usage line.
        for (args, usage) in [
            (vec!["auth", "login", "--bogus"], AUTH_LOGIN_USAGE),
            (vec!["auth", "status", "--bogus"], AUTH_STATUS_USAGE),
            (vec!["auth", "credential", "--bogus"], AUTH_CREDENTIAL_USAGE),
        ] {
            let (code, _, stderr) = run(&args).await;
            assert_eq!(code, crate::axi::EXIT_USAGE, "{args:?}");
            assert!(
                stderr.contains("unknown option: --bogus"),
                "{args:?}: {stderr}"
            );
            assert!(stderr.contains(usage), "{args:?}: {stderr}");
        }
        for (args, usage) in [
            (vec!["auth", "status", "extra"], AUTH_STATUS_USAGE),
            (vec!["auth", "credential", "extra"], AUTH_CREDENTIAL_USAGE),
        ] {
            let (code, _, stderr) = run(&args).await;
            assert_eq!(code, crate::axi::EXIT_USAGE, "{args:?}");
            assert!(
                stderr.contains("unexpected argument: extra"),
                "{args:?}: {stderr}"
            );
            assert!(stderr.contains(usage), "{args:?}: {stderr}");
        }
    }

    #[tokio::test]
    async fn session_and_doctor_dispatch() {
        let _guard = crate::test_env::lock_env().await;
        let _home = crate::test_env::EnvGuard::temp_home();
        let _env = crate::test_env::EnvGuard::set(&[(
            "FUTURE_AGENT_GRPC_ADDR",
            std::ffi::OsString::from("127.0.0.1:1"),
        )]);
        // session unknown subcommand → HANDLED_EXIT → 1.
        let (code, _, stderr) = run(&["session", "bogus", "id-1"]).await;
        assert_eq!(code, 1);
        assert!(
            stderr.contains("Unknown command: bogus"),
            "stderr: {stderr}"
        );
        // doctor runs to completion (isolated env → warns but exit 0).
        let dir = tempfile::tempdir().unwrap();
        let _path =
            crate::test_env::EnvGuard::set(&[("PATH", dir.path().as_os_str().to_os_string())]);
        let (code, stdout, _) = run(&["doctor"]).await;
        assert_eq!(code, 0);
        assert!(stdout.contains("Future Doctor"), "stdout: {stdout}");
    }
}
