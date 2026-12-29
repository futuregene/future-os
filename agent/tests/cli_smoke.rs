//! End-to-end smoke tests for the `future-agent` binary entry point
//! (main.rs + cli.rs). The full startup path mutates process-global state
//! (tracing subscriber, login-shell env hydration), so it runs as a real
//! subprocess; `--profile-seconds 0` makes the agent shut itself down right
//! after the gRPC server is up.

use std::process::Command;

fn isolated_home() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp home")
}

/// The `future-agent` binary, pointed at an isolated FutureOS home.
fn agent(home: &std::path::Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_future-agent"));
    isolate(&mut command, home);
    command
}

/// Point every FutureOS path input of `command` at `home`.
///
/// `HOME`/`USERPROFILE` alone do not isolate a spawned agent: `FUTURE_HOME`
/// decides where its state lives and it *outranks* the user home
/// (`future_home_from` in `agent/src/utils`). A fixture that only redirected the
/// home therefore read and wrote the developer's real `~/.future` — settings,
/// `auth.json`, models, the session database and the logs — whenever their shell
/// exported `FUTURE_HOME`. The endpoint variables are cleared for the same
/// reason: this instance must own its own endpoint instead of attaching to the
/// one a running Agent already holds.
fn isolate(command: &mut Command, home: &std::path::Path) {
    command
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("FUTURE_HOME", home.join(".future"))
        // Startup-order assertions need INFO even under an operator's WARN filter.
        .env("RUST_LOG", "info")
        .env_remove("FUTURE_AGENT_SOCKET")
        .env_remove("FUTURE_AGENT_GRPC_ADDR");
    // Hydration must not depend on the developer's interactive shell (its rc
    // files can be arbitrarily slow); keep startup deterministic under load.
    #[cfg(unix)]
    command.env("SHELL", "/bin/sh");
}

/// Kill and reap a spawned agent even when an assertion fails first, so a test
/// failure cannot leave an orphaned server behind until its profile timer fires.
struct AgentChild(std::process::Child);

impl std::ops::Deref for AgentChild {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for AgentChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for AgentChild {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// Run the real binary once off the service path so the measured startup below
/// does not pay for a cold executable image on a loaded machine.
fn warm_agent(home: &std::path::Path) {
    let output = agent(home)
        .arg("--version")
        .output()
        .expect("warm future-agent binary");
    assert!(
        output.status.success(),
        "future-agent --version failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A complete instance metadata document, distinguishing a file that merely
/// exists from one whose JSON writer has finished.
fn parse_metadata(path: &std::path::Path) -> Result<serde_json::Value, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map_err(|error| format!("{error}; read {} bytes", bytes.len()))
}

#[test]
fn agent_is_singleton_per_user_even_on_different_ports() {
    let home = isolated_home();
    warm_agent(home.path());
    let mut first = AgentChild(
        agent(home.path())
            .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "30"])
            .spawn()
            .expect("spawn first agent"),
    );
    let lock_path = home.path().join(".future/agent/agent-instance.lock");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !lock_path.exists() {
        assert!(
            first.try_wait().expect("poll first agent").is_none(),
            "first agent exited before acquiring its instance lock"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "first agent did not acquire its instance lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let metadata_path = home.path().join(".future/agent/agent-instance.json");
    let identity = loop {
        match parse_metadata(&metadata_path) {
            Ok(identity) => break identity,
            Err(error) => {
                assert!(
                    first.try_wait().expect("poll first agent").is_none(),
                    "first agent exited before publishing instance metadata: {error}"
                );
                assert!(
                    std::time::Instant::now() < deadline,
                    "first agent did not publish instance metadata: {error}"
                );
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert_eq!(identity["pid"], first.id());

    let second = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn second agent");
    assert!(!second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("already running"),
        "unexpected second-agent error: {}",
        String::from_utf8_lossy(&second.stderr)
    );

    let maintenance = agent(home.path())
        .arg("--probe-windows-sandbox")
        .output()
        .expect("run maintenance probe beside live agent");
    assert!(
        maintenance.status.success(),
        "maintenance command was incorrectly blocked by the singleton: {}",
        String::from_utf8_lossy(&maintenance.stderr)
    );

    first.kill().expect("force-stop first agent");
    first.wait().expect("reap first agent");
    assert!(
        metadata_path.exists(),
        "a force kill may leave stale metadata"
    );
    let replacement = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn replacement agent");
    assert!(
        replacement.status.success(),
        "replacement agent could not acquire released lock: {}",
        String::from_utf8_lossy(&replacement.stderr)
    );
    assert!(
        !metadata_path.exists(),
        "the replacement must remove its own metadata on normal exit"
    );
}

/// A second Agent launched with its own FutureOS home (an absolute
/// `FUTURE_HOME`) must run beside the default instance: separate singleton
/// lock, state root and local IPC endpoint. Regression guard for
/// multi-instance isolation — before the override, the second instance shared
/// the per-user socket and could take over the default instance's endpoint.
#[cfg(unix)]
#[test]
fn future_home_env_runs_a_second_isolated_instance() {
    fn wait_for(what: &str, child: &mut std::process::Child, ready: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !ready() {
            assert!(
                child.try_wait().expect("poll agent").is_none(),
                "agent exited before {what}"
            );
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    // The default instance keeps the user home; the isolated one gets its own
    // state root that is not derived from that home at all.
    let home = isolated_home();
    let isolated = isolated_home();
    warm_agent(home.path());
    let mut default_agent = AgentChild(
        agent(home.path())
            .args(["--profile-seconds", "60"])
            .env_remove("FUTURE_HOME")
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("FUTURE_AGENT_SOCKET")
            .spawn()
            .expect("spawn default agent"),
    );
    let default_socket = home.path().join(".future/run/agent.sock");
    wait_for(
        "the default instance's endpoint",
        &mut default_agent,
        || default_socket.exists(),
    );

    let mut isolated_agent = AgentChild(
        agent(home.path())
            .env("FUTURE_HOME", isolated.path())
            .args(["--profile-seconds", "60"])
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("FUTURE_AGENT_SOCKET")
            .spawn()
            .expect("spawn isolated agent"),
    );
    let isolated_socket = isolated.path().join("run/agent.sock");
    wait_for(
        "the isolated instance's endpoint",
        &mut isolated_agent,
        || isolated_socket.exists(),
    );

    assert!(
        isolated.path().join("agent/agent-instance.lock").exists(),
        "the isolated instance must own a lock under its own home"
    );
    assert!(
        default_socket.exists(),
        "the default instance's endpoint must survive the second instance"
    );
    assert!(
        !isolated.path().join(".future").exists(),
        "FUTURE_HOME sets the FutureOS root itself, not a home above it"
    );

    isolated_agent.kill().expect("force-stop isolated agent");
    isolated_agent.wait().expect("reap isolated agent");
    default_agent.kill().expect("force-stop default agent");
    default_agent.wait().expect("reap default agent");
}

#[cfg(unix)]
#[test]
fn agent_default_mode_binds_per_user_local_socket() {
    use std::os::unix::fs::PermissionsExt;

    let home = isolated_home();
    // The endpoint lives under the FutureOS home (~/.future/run/agent.sock);
    // XDG_RUNTIME_DIR is not consulted, but scrub it so a stale value that
    // once took precedence cannot mask regressions on Linux CI.
    let output = agent(home.path())
        .args(["--profile-seconds", "0"])
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("FUTURE_AGENT_SOCKET")
        .output()
        .expect("spawn future-agent without --grpc-addr");
    assert!(
        output.status.success(),
        "agent exited with {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // The socket file is removed on clean shutdown, but the private parent
    // directory remains and proves local IPC was the default transport.
    let run_dir = home.path().join(".future/run");
    assert!(
        run_dir.is_dir(),
        "local socket directory was not created under {}",
        run_dir.display()
    );
    assert_eq!(
        std::fs::metadata(&run_dir)
            .expect("stat run dir")
            .permissions()
            .mode()
            & 0o777,
        0o700,
        "local socket directory must be private to the user"
    );
}

/// The default transport — no `--grpc-addr` — is per-user local IPC, and the
/// profile timer is the one shutdown path a test can drive without delivering a
/// console interrupt. Run the real binary on that default endpoint and assert
/// the whole graceful sequence: it binds the local endpoint (not a TCP
/// fallback), shuts itself down through the timer, exits 0 — not killed, not
/// 130 — and releases the instance lock and the endpoint so the same home can
/// start again immediately. An absolute `FUTURE_HOME` gives the instance its
/// own endpoint, so the test never touches the developer's own agent
/// socket/pipe.
#[test]
fn agent_default_ipc_shuts_down_gracefully_and_releases_its_endpoint() {
    let home = isolated_home();
    let run = || {
        agent(home.path())
            .env("FUTURE_HOME", home.path())
            .args(["--profile-seconds", "0"])
            .env("RUST_LOG", "info")
            .env_remove("FUTURE_AGENT_SOCKET")
            .env_remove("XDG_RUNTIME_DIR")
            .output()
            .expect("spawn future-agent on its default local endpoint")
    };

    let output = run();
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "the default endpoint did not shut down cleanly: {log}"
    );
    // The local-IPC arm ran and bound the isolated instance's own endpoint.
    assert!(
        log.contains("gRPC server listening on local IPC"),
        "the default transport must be local IPC: {log}"
    );
    #[cfg(unix)]
    assert!(
        log.contains(&format!(
            "unix://{}",
            home.path().join("run/agent.sock").display()
        )),
        "the isolated instance owns its socket: {log}"
    );
    #[cfg(windows)]
    assert!(
        log.contains("npipe://"),
        "the isolated instance owns its pipe: {log}"
    );
    // The timer path finished instead of the process being torn down mid-flight:
    // the shutdown flag was set, live sessions were aborted, and the select arm
    // returned after the drain.
    assert!(log.contains("Profile timer expired"), "{log}");
    assert!(log.contains("Profile timer completed"), "{log}");
    // `--profile-seconds 0` only stays deterministic because startup admits the
    // listener (and logs the bind) before the timer is spawned. Pin that order
    // rather than relying on which line won a race: if a future change arms the
    // timer before the listener is ready, the timer can shut the process down
    // with no bind line and this test would otherwise fail intermittently with a
    // "must be local IPC" panic that reads like a transport regression.
    let bind_at = log
        .find("gRPC server listening on local IPC")
        .expect("the bind line is present");
    let timer_at = log
        .find("Profile timer expired")
        .expect("the timer-expired line is present");
    assert!(
        bind_at < timer_at,
        "the listener must be admitted before the profile timer starts:\n{log}"
    );
    // A graceful exit runs the drop guards: the advisory metadata file is gone,
    // so no later instance is told a dead process still owns the lock.
    assert!(
        !home.path().join("agent/agent-instance.json").exists(),
        "graceful exit removed its own instance metadata"
    );
    #[cfg(unix)]
    assert!(
        !home.path().join("run/agent.sock").exists(),
        "graceful exit removed the socket it bound"
    );
    // Nothing residual holds the lock or the endpoint.
    let second = run();
    assert_eq!(
        second.status.code(),
        Some(0),
        "the endpoint and lock were released: {}{}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
}

#[test]
fn platform_sandbox_probe_is_machine_readable_and_sessionless() {
    let home = isolated_home();
    let output = agent(home.path())
        .arg("--probe-sandbox")
        .output()
        .expect("run platform sandbox probe");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("probe JSON");
    assert!(value["available"].is_boolean());
    assert!(value["code"].is_string());
    assert!(value["backend"].is_string());
    assert!(!home
        .path()
        .join(".future/agent/agent-instance.lock")
        .exists());
}

#[test]
fn agent_starts_serves_and_shuts_down_via_profile_timer() {
    let home = isolated_home();
    let profile = home.path().join("flame.svg");
    let output = agent(home.path())
        .args([
            "--grpc-addr",
            "127.0.0.1:0",
            "--profile-seconds",
            "0",
            "--profile",
            profile.to_str().unwrap(),
            "--verbose",
        ])
        .output()
        .expect("spawn future-agent");
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "agent exited with {:?}\n{log}",
        output.status.code()
    );
    // Same ordering contract as the default-IPC test: `--profile-seconds 0` is
    // only safe because the listener is admitted (and logged) before the timer
    // is spawned. `Some(1)` with a completed shutdown sequence was this test's
    // recorded failure signature when the timer could still win.
    let bind_at = log
        .find("gRPC server listening on 127.0.0.1:")
        .unwrap_or_else(|| panic!("the TCP bind line is present:\n{log}"));
    let timer_at = log
        .find("Profile timer expired")
        .unwrap_or_else(|| panic!("the timer-expired line is present:\n{log}"));
    assert!(
        bind_at < timer_at,
        "the listener must be admitted before the profile timer starts:\n{log}"
    );
    // The flamegraph was written on shutdown. Windows has no built-in CPU
    // profiling (the agent logs that and still exits 0), so the file is only
    // produced on hosts with the pprof backend.
    #[cfg(unix)]
    assert!(
        profile.exists(),
        "profile output missing; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    #[cfg(not(unix))]
    let _ = &profile;
}

#[test]
fn agent_prints_version() {
    let home = isolated_home();
    let output = agent(home.path())
        .arg("--version")
        .output()
        .expect("spawn future-agent");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("future-agent"));
}

#[test]
fn agent_rejects_unknown_flag() {
    let home = isolated_home();
    let output = agent(home.path())
        .arg("--definitely-not-a-flag")
        .output()
        .expect("spawn future-agent");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unexpected argument"));
}

#[test]
fn agent_grpc_addr_forms_and_profile_default_path() {
    // ":0" (bare port), "0" (plain number) and "host:port" all reach the
    // server; --profile-seconds 0 without --profile writes the default
    // flamegraph path. Invalid addresses are rejected before any bind.
    for addr in [":0", "0", "127.0.0.1:0"] {
        let home = isolated_home();
        let work = home.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let output = agent(home.path())
            .args(["--grpc-addr", addr, "--profile-seconds", "0"])
            .current_dir(&work)
            .output()
            .expect("spawn future-agent");
        assert!(
            output.status.success(),
            "addr {addr}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        // Default flamegraph lands next to the process cwd (pprof hosts only).
        #[cfg(unix)]
        assert!(work.join("agent-profile.svg").exists(), "addr {addr}");
    }
}

#[test]
fn agent_log_file_and_heap_flag_paths() {
    let home = isolated_home();
    let log_file = home.path().join("custom-agent.log");
    let output = agent(home.path())
        .args([
            "--grpc-addr",
            "127.0.0.1:0",
            "--profile-seconds",
            "0",
            "--log-file",
            log_file.to_str().unwrap(),
            "--log-max-lines",
            "1000",
            "--profile-heap",
            home.path().join("heap.out").to_str().unwrap(),
        ])
        .env("RUST_LOG", "info")
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(log_file.exists(), "explicit log file was created");
    let log = std::fs::read_to_string(&log_file).unwrap();
    let records: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).expect("structured diagnostic record"))
        .collect();
    assert!(
        records.iter().any(|record| {
            record["component"] == "agent"
                && record["fields"]["event"] == "logging_started"
                && record["fields"]["path"].as_str() == log_file.to_str()
        }),
        "the Agent writer must announce the selected path: {log}"
    );

    // --log-file without a value uses the default under ~/.future.
    let home = isolated_home();
    let output = agent(home.path())
        .args([
            "--grpc-addr",
            "127.0.0.1:0",
            "--profile-seconds",
            "0",
            "--log-file",
        ])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(home.path().join(".future/agent/logs/agent.log").exists());
}

#[test]
fn agent_reads_settings_auth_and_context_from_home() {
    let home = isolated_home();
    // CLAUDE.md in the (home-as-cwd) workspace is loaded as project context.
    std::fs::write(home.path().join("CLAUDE.md"), "# test context").unwrap();
    // A non-future provider key resolves the "first credentialled model" arm.
    let agent_dir = home.path().join(".future/agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("auth.json"),
        r#"{"openai": {"type": "api_key", "key": "sk-test"}}"#,
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        r#"{"maxTurns": 7, "defaultModel": "openai/gpt-4o"}"#,
    )
    .unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[test]
fn agent_shuts_down_cleanly_on_sigint() {
    use std::os::unix::process::ExitStatusExt;
    let home = isolated_home();
    // A concrete free port lets us wait until the server is actually up
    // (the Ctrl-C handler is installed only once async_main runs).
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = agent(home.path())
        .args(["--grpc-addr", &format!("127.0.0.1:{port}")])
        .spawn()
        .expect("spawn future-agent");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "server never came up");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let pid = child.id() as i32;
    unsafe { libc::kill(pid, libc::SIGINT) };
    let status = child.wait().expect("wait");
    // Clean exit (0) — not killed by a signal.
    assert!(
        status.signal().is_none(),
        "terminated by signal: {status:?}"
    );
    assert!(status.success(), "exit status: {status:?}");
}

#[test]
fn agent_exits_nonzero_when_grpc_bind_fails() {
    let home = isolated_home();
    // Hold the port so the agent's bind fails and async_main errors out.
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = blocker.local_addr().unwrap().port();
    let output = agent(home.path())
        .args(["--grpc-addr", &format!("127.0.0.1:{port}")])
        .output()
        .expect("spawn future-agent");
    assert_eq!(output.status.code(), Some(1));

    // Runtime errors return through the lifecycle guard instead of calling
    // process::exit, so the user-level singleton lock is immediately reusable.
    let replacement = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn replacement after bind failure");
    assert!(
        replacement.status.success(),
        "lifecycle lock remained held after runtime error: {}",
        String::from_utf8_lossy(&replacement.stderr)
    );
}

#[test]
fn agent_warns_and_uses_defaults_on_corrupt_settings() {
    let home = isolated_home();
    let agent_dir = home.path().join(".future/agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(agent_dir.join("settings.json"), "{not json").unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn agent_resolves_custom_provider_model_config() {
    let home = isolated_home();
    let agent_dir = home.path().join(".future/agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("models.json"),
        r#"{
          "providers": {
            "custom": {
              "api": "openai-completions",
              "baseUrl": "https://custom.example.com/v1",
              "apiKey": "sk-custom",
              "thinkingLevels": ["off", "low", "high"],
              "compat": {"thinkingFormat": "deepseek"},
              "models": [{"id": "custom-model", "limit": {"context": 64000, "output": 4096}}]
            }
          }
        }"#,
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        r#"{"defaultModel": "custom/custom-model", "maxTurns": 9}"#,
    )
    .unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn agent_prefers_future_model_when_future_is_configured() {
    let home = isolated_home();
    let agent_dir = home.path().join(".future/agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("auth.json"),
        r#"{"future": {"type": "api_key", "key": "k"}}"#,
    )
    .unwrap();
    // A warm future-models cache makes the future provider visible at startup.
    std::fs::write(
        agent_dir.join(".future-models-cache.json"),
        r#"{"fetched_at": 1, "models": [{
            "id": "deepseek-v4-pro", "name": "v4 pro", "provider": "future",
            "API": "openai", "reasoning": true, "ContextWindow": 128000
        }]}"#,
    )
    .unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn agent_preserves_orphan_run_data_at_startup() {
    let home = isolated_home();
    // Legacy sources are never deleted, even when no matching transcript is
    // available to make an orphan run-events directory importable.
    let orphan = home.path().join(".future/agent/run-events/orphan-session");
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("run-1.jsonl"), "{}").unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(orphan.join("run-1.jsonl")).unwrap(),
        "{}",
        "orphan legacy run data must remain byte-for-byte intact"
    );
}

#[test]
fn agent_survives_unwritable_profile_path() {
    let home = isolated_home();
    let output = agent(home.path())
        .args([
            "--grpc-addr",
            "127.0.0.1:0",
            "--profile-seconds",
            "0",
            "--profile",
            "/nonexistent-dir-xyz/flame.svg",
        ])
        .output()
        .expect("spawn future-agent");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The status is part of the evidence: a signal (`137`/`139`) and a clean
    // `Some(1)` are different investigations.
    assert!(output.status.success(), "{:?}\n{stderr}", output.status);
    // Refusing the destination before the sampler starts is only a contract
    // where a sampler exists: `unusable_profile_destination` and the guard it
    // feeds are `cfg(not(windows))`. Windows answers `--profile` with "not
    // available" instead (asserted below) and never starts one, so the
    // refusal this assertion describes cannot happen there.
    #[cfg(not(windows))]
    assert!(
        stderr.contains("continuing without profiling"),
        "a destination that cannot be written must be refused before the \
         sampler starts, not discovered at exit: {stderr}"
    );
    // The Windows contract is narrower but still explicit: `--profile` is
    // answered rather than silently swallowed.
    #[cfg(windows)]
    assert!(
        stderr.contains("Built-in CPU profiling is not available on Windows"),
        "--profile must report that the sampler is unavailable: {stderr}"
    );
}

#[cfg(not(windows))]
#[test]
fn agent_profiler_build_failure_continues_without_profiling() {
    let home = isolated_home();
    let profile = home.path().join("flame.svg");
    let output = agent(home.path())
        .args([
            "--grpc-addr",
            "127.0.0.1:0",
            "--profile-seconds",
            "0",
            "--profile",
            profile.to_str().unwrap(),
        ])
        .env("FUTURE_TEST_PROFILER_FAIL_AT", "build")
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !profile.exists(),
        "no flamegraph when the profiler never started"
    );
}

#[cfg(not(windows))]
#[test]
fn agent_profiler_report_failure_is_logged_and_ignored() {
    let home = isolated_home();
    let profile = home.path().join("flame.svg");
    let output = agent(home.path())
        .args([
            "--grpc-addr",
            "127.0.0.1:0",
            "--profile-seconds",
            "0",
            "--profile",
            profile.to_str().unwrap(),
        ])
        .env("FUTURE_TEST_PROFILER_FAIL_AT", "report")
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!profile.exists(), "report build failed before any write");
}

#[cfg(not(windows))]
#[test]
fn agent_profiler_write_failure_is_logged_and_ignored() {
    let home = isolated_home();
    let profile = home.path().join("flame.svg");
    let output = agent(home.path())
        .args([
            "--grpc-addr",
            "127.0.0.1:0",
            "--profile-seconds",
            "0",
            "--profile",
            profile.to_str().unwrap(),
        ])
        .env("FUTURE_TEST_PROFILER_FAIL_AT", "write")
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The file was created; only the flamegraph write failed.
    assert!(profile.exists());
}

#[test]
fn invalid_grpc_addresses_fail_without_panicking_or_binding_a_default_port() {
    for address in [
        "banana",
        "127.0.0.1:70000",
        "0.0.0.0:",
        "localhost:1234",
        "::1:1234",
    ] {
        let home = isolated_home();
        let output = agent(home.path())
            .args(["--grpc-addr", address, "--profile-seconds", "0"])
            .output()
            .expect("spawn future-agent");
        let diagnostic = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(1), "{address}: {diagnostic}");
        assert!(diagnostic.contains("invalid --grpc-addr"), "{diagnostic}");
        assert!(
            !diagnostic.contains("gRPC server listening"),
            "must not bind a fallback: {diagnostic}"
        );
    }
}

#[test]
fn agent_model_without_base_url_or_key_uses_builtin_defaults() {
    let home = isolated_home();
    let agent_dir = home.path().join(".future/agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    // apiKey but no baseUrl: the model is credential-reachable (so it is
    // selected as the default) while its base_url stays empty, exercising the
    // empty-base_url filter arm of the resolver.
    std::fs::write(
        agent_dir.join("models.json"),
        r#"{
          "providers": {
            "bare": {
              "api": "openai-completions",
              "apiKey": "sk-bare",
              "models": [{"id": "bare-model", "limit": {"context": 64000, "output": 4096}}]
            }
          }
        }"#,
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("settings.json"),
        r#"{"defaultModel": "bare/bare-model"}"#,
    )
    .unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn agent_skips_unreadable_project_context_file() {
    let home = isolated_home();
    let work = home.path().join("work");
    // CLAUDE.md exists but is a directory: read_to_string fails (EISDIR, even
    // for root) and the agent falls through to the next context file name.
    std::fs::create_dir_all(work.join("CLAUDE.md")).unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .current_dir(&work)
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn failed_catalog_refresh_warns_and_preserves_cached_catalog() {
    let home = isolated_home();
    let agent_dir = home.path().join(".future/agent");
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(
        agent_dir.join("auth.json"),
        r#"{"future":{"type":"api_key","key":"k","base_url":"http://127.0.0.1:1/api"}}"#,
    )
    .unwrap();
    let cached = future_agent::models::Model {
        id: "cached-old-model".into(),
        provider: "future".into(),
        ..Default::default()
    };
    let cache = serde_json::json!({
        "fetched_at": 42,
        "models": [serde_json::to_value(&cached).unwrap()],
    });
    let cache_path = agent_dir.join(".future-models-cache.json");
    std::fs::write(&cache_path, serde_json::to_vec(&cache).unwrap()).unwrap();

    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let log = std::fs::read_to_string(agent_dir.join("logs/agent.log")).unwrap();
    assert!(log.contains("WARN"), "missing WARN in {log}");
    assert!(
        log.contains("Future model catalog refresh failed")
            && log.contains("retaining the previous cache"),
        "missing refresh failure detail in {log}"
    );
    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cache_path).unwrap()).unwrap();
    assert_eq!(after["fetched_at"], 42);
    assert_eq!(after["models"][0]["id"], "cached-old-model");
}

#[cfg(unix)]
#[test]
fn agent_preserves_unreadable_legacy_orphan_root() {
    use std::os::unix::fs::PermissionsExt;
    let home = isolated_home();
    // Orphan legacy files are preserved, not reclaimed by SQLite startup.
    let run_events = home.path().join(".future/agent/run-events");
    std::fs::create_dir_all(&run_events).unwrap();
    std::fs::set_permissions(&run_events, std::fs::Permissions::from_mode(0o000)).unwrap();
    let output = agent(home.path())
        .args(["--grpc-addr", "127.0.0.1:0", "--profile-seconds", "0"])
        .output()
        .expect("spawn future-agent");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
