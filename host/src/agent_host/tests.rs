//! Fresh processes isolate Agent's process-wide caches, environment and locks.
use super::*;
use std::{
    path::Path,
    process::{Command, Stdio},
};
const CASE: &str = "FUTURE_DESKTOP_AGENT_HOST_TEST";

pub(super) async fn before_first_serve_poll(host: &AgentHost, handle: &AgentHandle) {
    if std::env::var(CASE).as_deref() == Ok("cancel-before-serve") {
        host.request_stop();
        let report = handle.shutdown(Duration::from_secs(5)).await;
        assert_eq!(report.status, ShutdownStatus::Stopped);
    }
}

#[test]
fn owned_work_separates_absence_a_load_and_an_unknown() {
    use future_agent::service::AgentActivity;
    // Nothing owned: an attached external Agent, or none at all. A stop is not
    // this host's to make.
    assert_eq!(classify_owned_work(&Ok(None)), OwnedWork::NotOwned);
    // Owned and quiet: this is the silence a supervisor may act on.
    assert_eq!(
        classify_owned_work(&Ok(Some(AgentActivity::default()))),
        OwnedWork::Idle
    );
    // Owned and working: the Agent a deadline-killed stop cannot drain, so a
    // watchdog must wait for it instead of stopping it.
    let running = AgentActivity {
        running: 1,
        ..Default::default()
    };
    assert_eq!(classify_owned_work(&Ok(Some(running))), OwnedWork::Busy);
    // An unreadable snapshot is not an idle Agent.
    assert_eq!(
        classify_owned_work(&Err("activity unavailable".into())),
        OwnedWork::Unknown
    );
}

#[test]
fn clean_shutdown_before_first_serve_poll_is_not_a_sticky_startup_failure() {
    run_case("cancel-before-serve");
}

fn run_case(case: &str) {
    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/host-fixtures");
    std::fs::create_dir_all(&parent).unwrap();
    let home = tempfile::tempdir_in(parent).unwrap();
    let socket = tempfile::tempdir().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "agent_host::tests::host_fixture",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CASE, case)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("FUTURE_HOME", home.path().join(".future"))
        .env("FUTURE_DESKTOP_AGENT_MODE", "auto")
        .env("FUTURE_AGENT_SOCKET", socket.path().join("agent.sock"))
        .env_remove("FUTURE_AGENT_GRPC_ADDR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "{case} timed out: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{case}: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
fn embedded_startup_and_restart_keep_the_agent_in_the_desktop_process() {
    run_case("restart");
}
#[test]
fn owned_service_repair_releases_the_previous_generation_before_starting() {
    run_case("recover");
}

#[test]
fn a_panicked_start_can_recover_only_after_service_retirement() {
    run_case("recover-panic");
}

#[test]
fn startup_failure_keeps_the_storage_step_and_underlying_database_error_in_the_log() {
    run_case("storage-error-chain");
}

#[test]
fn an_attached_host_does_not_stop_the_external_owner() {
    run_case("external");
}
#[cfg(unix)]
#[test]
fn occupied_endpoint_lease_rejects_startup_before_database_initialization() {
    run_case("endpoint-reserved");
}

#[cfg(unix)]
#[test]
fn cancellation_during_import_preserves_committed_sessions_and_allows_resume() {
    run_case("cancel-import");
}

#[test]
fn held_lock_rejects_startup_before_database_initialization() {
    run_case("locked");
}

#[test]
fn a_stalled_client_cannot_hold_the_stop_or_the_instance() {
    run_case("stalled");
}

/// A stop's budget and the window it hands the Agent are one deadline. When the
/// budget is spent the host may give up — but only on a drain the Agent has also
/// given up on. Handing out a longer window than the wait watches is what turns
/// "slow" into "restart requires a process exit" for a stop nobody suffered.
#[test]
fn a_short_stop_budget_does_not_outlive_the_window_it_hands_the_agent() {
    run_case("short-budget");
}

#[test]
fn a_cli_shell_is_cancelled_by_the_embedded_owner() {
    run_case("shell");
}
#[test]
fn concurrent_starts_share_one_service_and_stop_is_idempotent() {
    run_case("concurrent");
}
#[test]
fn stopping_during_startup_never_publishes_a_ready_service() {
    run_case("cancel-start");
}

#[test]
fn cancelling_an_external_probe_stops_cleanly_and_allows_a_fresh_start() {
    run_case("cancel-probe");
}

#[test]
fn cli_prompt_and_queued_follow_up_preserve_distinct_shutdown_states() {
    run_case("prompt");
}

#[test]
fn host_fixture() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    let root = future_rpc::home::future_home();
    test_driver::install();
    let host = AgentHost::default();
    if case == "storage-error-chain" {
        crate::environment::prepare_process();
        let logging = crate::environment::start_logging().unwrap();
        let database = root.join("agent/agent.db");
        std::fs::create_dir_all(database.parent().unwrap()).unwrap();
        std::fs::write(&database, b"not sqlite").unwrap();
        let error = host.start("auto".into()).unwrap_err().to_string();
        for expected in [
            "initialize Agent SQLite storage",
            "open_database",
            "not a database",
        ] {
            assert!(error.contains(expected), "missing {expected:?} in {error}");
        }
        drop(logging);
        let log = std::fs::read_to_string(future_logging::Component::Agent.path(&root)).unwrap();
        for expected in [
            "session storage step: failed",
            "open_database",
            "not a database",
        ] {
            assert!(log.contains(expected), "missing {expected:?} in {log}");
        }
        assert_eq!(std::fs::read(database).unwrap(), b"not sqlite");
        return;
    }
    if case == "recover-panic" {
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("panic-once"), "").unwrap();
        let error = host
            .start("auto".into())
            .expect_err("the injected worker panics");
        assert!(
            error
                .to_string()
                .contains("Embedded Agent worker panicked:"),
            "{error}"
        );
        assert!(
            error
                .to_string()
                .contains("injected startup panic after acquiring the service"),
            "{error}"
        );
        assert!(matches!(host.phase(), Phase::Failed(_)));
        host.recover("auto".into()).unwrap();
        assert_eq!(host.phase(), Phase::Ready);
        assert!(host.owns_agent());
        assert!(!host.recovery_requires_restart());
        host.stop().unwrap();
        return;
    }
    if case == "cancel-probe" {
        let endpoint = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        endpoint.set_nonblocking(true).unwrap();
        let address = endpoint.local_addr().unwrap();
        let starter = host.clone();
        let thread = std::thread::spawn(move || starter.start(format!("http://{address}")));
        // Prove that the handshake is in flight, rather than merely cancelling
        // before the worker starts. This peer accepts TCP but never answers H2.
        let deadline = Instant::now() + Duration::from_secs(5);
        let _peer = loop {
            match endpoint.accept() {
                Ok((peer, _)) => break peer,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "probe did not connect");
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept probe: {error}"),
            }
        };
        host.request_stop();
        host.stop().unwrap();
        assert!(thread.join().unwrap().is_err());
        assert_eq!(host.phase(), Phase::Stopped);
        assert!(!host.owns_agent());
        assert!(!root.join("agent/agent.db").exists());
        assert!(!root.join("agent/agent-instance.json").exists());
        assert_eq!(endpoint.local_addr().unwrap(), address);
        // An extra stop notification must not cancel the next startup.
        host.request_stop();
        host.start("auto".into()).unwrap();
        assert!(host.owns_agent());
        host.stop().unwrap();
        assert_eq!(host.phase(), Phase::Stopped);
        return;
    }
    #[cfg(unix)]
    if case == "endpoint-reserved" {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _reservation = runtime
            .block_on(future_rpc::transport::reserve_local_endpoint())
            .unwrap();
        let error = host.start("auto".into()).unwrap_err();
        assert!(error.to_string().contains("endpoint ownership"), "{error}");
        assert!(!root.join("agent/agent.db").exists());
        assert!(!root.join("agent/agent-instance.json").exists());
        return;
    }
    #[cfg(unix)]
    if case == "cancel-import" {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::OpenOptionsExt;
        let sessions = root.join("agent/sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let entry = |id: &str| {
            serde_json::json!({"id":id,"type":"user","role":"user","content":[{"type":"text","text":"fixture"}],"timestamp":"2026-01-01T00:00:00Z"}).to_string() + "\n"
        };
        std::fs::write(sessions.join("a.jsonl"), entry("e1")).unwrap();
        let fifo = sessions.join("b.jsonl");
        let path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let starter = host.clone();
        let starting = std::thread::spawn(move || starter.start("auto".into()));
        let deadline = Instant::now() + Duration::from_secs(20);
        // Opening a nonblocking writer proves initialization reached the
        // second source read after committing the first session.
        let writer = loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&fifo)
            {
                Ok(writer) => break writer,
                Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                    assert!(
                        Instant::now() < deadline,
                        "initialization did not reach import read"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("open import fixture: {error}"),
            }
        };
        host.request_stop();
        drop(writer);
        host.stop().unwrap();
        assert!(starting.join().unwrap().is_err());
        assert_eq!(host.phase(), Phase::Stopped);
        assert!(!root.join("agent/agent-instance.json").exists());
        {
            let database = rusqlite::Connection::open_with_flags(
                root.join("agent/agent.db"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            assert_eq!(
                database
                    .query_row("SELECT count(*) FROM sessions", [], |row| row
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
            assert_eq!(
                database
                    .query_row(
                        "SELECT count(*) FROM legacy_imports WHERE status='skipped'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
            assert_eq!(
                database
                    .query_row(
                        "SELECT count(*) FROM storage_meta WHERE key='legacy_complete'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                0
            );
        }
        std::fs::remove_file(&fifo).unwrap();
        std::fs::write(&fifo, entry("e2")).unwrap();
        host.start("auto".into()).unwrap();
        host.stop().unwrap();
        let database = rusqlite::Connection::open_with_flags(
            root.join("agent/agent.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert_eq!(
            database
                .query_row("SELECT count(*) FROM sessions", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            database
                .query_row(
                    "SELECT count(*) FROM storage_meta WHERE key='legacy_complete'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            1
        );
        return;
    }
    if case == "locked" {
        std::fs::create_dir_all(root.join("agent")).unwrap();
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("agent/agent-instance.lock"))
            .unwrap();
        fs2::FileExt::try_lock_exclusive(&file).unwrap();
        // A held lock is a yield, not a cancellation: the caller gets the typed
        // busy refusal (so it can wait for the holder) and the host stays
        // restartable instead of turning into a terminal `Failed`.
        let error = host.start("auto".into()).unwrap_err();
        assert!(
            matches!(error, crate::Error::AgentBusy(_)),
            "a held lock must refuse the start as a yield: {error}"
        );
        assert!(
            host.yield_reason()
                .is_some_and(|reason| reason.contains("already running")),
            "the holder's own refusal is kept for the status page: {error}"
        );
        assert!(!host.owns_agent());
        assert_eq!(host.phase(), Phase::Stopped);
        assert!(!root.join("agent/agent.db").exists());
        assert!(!root.join("agent/auth.json").exists());
        return;
    }
    let provider = if case == "prompt" {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        std::fs::create_dir_all(root.join("agent")).unwrap();
        std::fs::write(
            root.join("agent/models.json"),
            serde_json::json!({
                "providers": { "fixture": { "api": "openai-completions", "baseUrl": url,
                    "apiKey": "fixture-key", "models": [{ "id": "stall",
                        "limit": { "context": 64000, "output": 4096 } }] } }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            root.join("agent/settings.json"),
            r#"{"defaultModel":"fixture/stall"}"#,
        )
        .unwrap();
        let (started, received) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut bytes = [0u8; 16384];
            assert!(stream.read(&mut bytes).unwrap() > 0);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            let event = "data: {\"choices\":[{\"delta\":{\"content\":\"working\"},\"index\":0,\"finish_reason\":null}]}\n\n";
            write!(stream, "{:x}\r\n{}\r\n", event.len(), event).unwrap();
            stream.flush().unwrap();
            started.send(()).unwrap();
            let _ = stopped.recv_timeout(Duration::from_secs(30));
        });
        Some((received, stop, thread))
    } else {
        None
    };
    if case == "cancel-before-serve" {
        assert!(host.start("auto".into()).is_err());
        host.stop()
            .expect("already drained startup cancellation is clean");
        assert_eq!(host.phase(), Phase::Stopped);
        assert!(!root.join("agent/agent-instance.json").exists());
        return;
    }
    if case == "cancel-start" {
        let starter = host.clone();
        let thread = std::thread::spawn(move || starter.start("auto".into()));
        while host.phase() == Phase::Idle {
            std::thread::yield_now();
        }
        host.request_stop();
        host.stop().expect("cancelled startup must drain cleanly");
        assert_eq!(host.phase(), Phase::Stopped);
        assert!(thread.join().unwrap().is_err());
        assert_ne!(host.phase(), Phase::Ready);
        assert!(!root.join("agent/agent-instance.json").exists());
        return;
    }
    if case == "concurrent" {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let host = host.clone();
                std::thread::spawn(move || host.start("auto".into()))
            })
            .collect();
        for thread in threads {
            thread.join().unwrap().unwrap();
        }
    } else {
        host.start("auto".into()).unwrap();
    }
    assert!(host.owns_agent());
    let metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("agent/agent-instance.json")).unwrap())
            .unwrap();
    assert_eq!(metadata["pid"], std::process::id());
    let rpc = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let first = rpc.block_on(async {
        let mut client = future_rpc::connection::connect_verified(
            "auto",
            crate::build_info::VERSION,
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .await
        .unwrap();
        let identity = client.readiness().agent_instance_id.clone();
        let response = client
            .execute_command(future_rpc::proto::RpcCommand {
                r#type: "new_session".into(),
                session_id: "cli-session".into(),
                created_by: "cli".into(),
                cwd: root.display().to_string(),
                ..Default::default()
            })
            .await
            .unwrap()
            .into_inner();
        assert!(response.success, "{}", response.error);
        identity
    });
    if case == "recover" {
        drop(rpc);
        host.recover("auto".into()).unwrap();
        assert!(host.owns_agent());
        assert!(!host.recovery_requires_restart());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let next = runtime
            .block_on(future_rpc::connection::connect_verified(
                "auto",
                crate::build_info::VERSION,
                Duration::from_secs(2),
                Duration::from_secs(2),
            ))
            .unwrap();
        assert_ne!(next.readiness().agent_instance_id, first);
        drop(next);
        drop(runtime);
        host.stop().unwrap();
        assert!(future_rpc::connection::check_instance_lock(&root).is_ok());
        return;
    }
    if let Some((received, stop, provider_thread)) = provider {
        drop(rpc);
        let rpc = tokio::runtime::Runtime::new().unwrap();
        let mut client = rpc
            .block_on(future_rpc::connection::connect_verified(
                "auto",
                crate::build_info::VERSION,
                Duration::from_secs(2),
                Duration::from_secs(2),
            ))
            .unwrap();
        for run in ["cli-first", "cli-follow-up"] {
            let ack = rpc
                .block_on(client.execute_command(future_rpc::proto::RpcCommand {
                    r#type: "prompt".into(),
                    session_id: "cli-session".into(),
                    requested_run_id: run.into(),
                    client_request_id: run.into(),
                    message: "continue work".into(),
                    ..Default::default()
                }))
                .unwrap()
                .into_inner();
            assert!(ack.success, "{}", ack.error);
            if run == "cli-first" {
                received.recv_timeout(Duration::from_secs(3)).unwrap();
            }
        }
        assert_eq!(host.activity().unwrap().unwrap().queued, 1);
        host.stop().unwrap();
        let _ = stop.send(());
        provider_thread.join().unwrap();
        let manager = future_agent::session::Manager::new(root.join("agent/sessions"));
        let stored = manager.load("cli-session").unwrap();
        for (run, expected) in [
            // The run that was executing when the host stopped: it had a reply
            // in flight, so the restart is what ended it.
            ("cli-first", "interrupted_by_restart"),
            // The follow-up was still queued — accepted, never started. A prompt
            // that never ran has no reply to mark interrupted, so it ends as
            // withdrawn rather than as a stopped reply (see `8b8ac898`).
            ("cli-follow-up", "cancelled_before_start"),
        ] {
            assert_eq!(
                future_agent::session::find_run_terminal(&stored.entries, run).unwrap()["state"],
                expected
            );
        }
        return;
    }
    if case == "shell" {
        // Keep the CLI transport actively driven while Desktop initiates stop.
        drop(rpc);
        let rpc = tokio::runtime::Runtime::new().unwrap();
        let mut client = rpc
            .block_on(future_rpc::connection::connect_verified(
                "auto",
                crate::build_info::VERSION,
                Duration::from_secs(2),
                Duration::from_secs(2),
            ))
            .unwrap();
        let shell = rpc.spawn(async move {
            client
                .execute_command(future_rpc::proto::RpcCommand {
                    r#type: "shell".into(),
                    session_id: "cli-session".into(),
                    command: if cfg!(windows) {
                        "ping -n 30 127.0.0.1 > NUL"
                    } else {
                        "sleep 30"
                    }
                    .into(),
                    ..Default::default()
                })
                .await
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            // A shell can change the work revision or hold a short session
            // lock while it starts. The activity contract reports Unknown
            // during that window; only a positive snapshot proves it started.
            let active = match host.activity() {
                Ok(Some(activity)) => activity.commands > 0,
                Err(crate::Error::Message(message))
                    if message == "Agent activity is temporarily unavailable" =>
                {
                    false
                }
                other => panic!("embedded shell activity cannot be inspected: {other:?}"),
            };
            if active {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "shell never became visibly active"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let started = Instant::now();
        host.stop().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        let result = rpc.block_on(shell).unwrap();
        assert!(result.is_err() || !result.unwrap().into_inner().success);
        assert!(!root.join("agent/agent-instance.json").exists());
        return;
    }
    if case == "external" {
        let attached = AgentHost::default();
        attached.start("auto".into()).unwrap();
        assert!(!attached.owns_agent());
        attached.stop().unwrap();
        rpc.block_on(future_rpc::connection::connect_verified(
            "auto",
            crate::build_info::VERSION,
            Duration::from_secs(2),
            Duration::from_secs(2),
        ))
        .unwrap();
    }
    if case == "short-budget" {
        // A live client keeps the drain from finishing inside any budget, so the
        // only question this measures is whether the host's verdict and the
        // Agent's own expire together.
        let client = rpc
            .block_on(future_rpc::connection::connect_verified(
                "auto",
                crate::build_info::VERSION,
                Duration::from_secs(2),
                Duration::from_secs(2),
            ))
            .unwrap();
        // Taken before the stop: the handle reports the Agent's own verdict, and
        // `stop_until` leaves the host `Failed`.
        let handle = host
            .0
            .state
            .lock()
            .unwrap()
            .handle
            .clone()
            .expect("an owned Agent publishes its handle before it serves");
        let started = Instant::now();
        let error = host
            .stop_until(started + Duration::from_millis(300))
            .unwrap_err()
            .to_string();
        assert!(
            matches!(host.phase(), Phase::Failed(_)),
            "the budget is what fails this stop: {error}"
        );
        // Bounded: an exhausted budget is not an unbounded wait.
        let verdict = started.elapsed();
        assert!(
            verdict < Duration::from_secs(5),
            "the wait must stay inside the budget: {verdict:?}"
        );
        // How long after the host's verdict the Agent reaches its own. A host
        // that hands out a 5 s window but watches a 300 ms budget reports the
        // stop failed while the Agent still has seconds left to drain.
        let verdict_at = Instant::now();
        let agent = std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let report = runtime.block_on(handle.wait_for_shutdown());
            (verdict_at.elapsed(), report)
        });
        let (gap, report) = agent.join().unwrap();
        assert_eq!(
            report.status,
            ShutdownStatus::FailedStopping,
            "the Agent's own window must expire with the host's: {:?}",
            report.errors
        );
        assert!(
            gap < Duration::from_secs(1),
            "the host published `Failed` {gap:?} before the Agent's own window closed, so the \
             verdict cannot have come from the drain: {:?}",
            report.errors
        );
        drop(client);
        return;
    }
    if case == "stalled" {
        // A connected client that never closes is exactly what the drain's last
        // stage waits for. It may not outlast the stop: measured 2026-10-28, this
        // state failed a stop at "RPC listener and streams", retained instance
        // ownership for the life of the Desktop process, and left the machine
        // with no Agent for ~40 minutes while every scheduled task failed.
        let client = rpc
            .block_on(future_rpc::connection::connect_verified(
                "auto",
                crate::build_info::VERSION,
                Duration::from_secs(2),
                Duration::from_secs(2),
            ))
            .unwrap();
        let started = Instant::now();
        host.stop().unwrap();
        let stopped = started.elapsed();
        println!("STALLED-STOP elapsed_ms={}", stopped.as_millis());
        assert!(
            stopped < STOP_TIMEOUT,
            "the stop stays inside its own budget: {stopped:?}"
        );
        assert_eq!(host.phase(), Phase::Stopped);
        assert!(
            !host.recovery_requires_restart(),
            "a client that stayed connected is not unfinished cleanup"
        );
        assert!(!root.join("agent/agent-instance.json").exists());
        // The lock another process needs: a released instance is claimable.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.join("agent/agent-instance.lock"))
            .unwrap();
        assert!(
            fs2::FileExt::try_lock_exclusive(&file).is_ok(),
            "the released instance lock must be claimable again"
        );
        fs2::FileExt::unlock(&file).unwrap();
        // And this process brings a replacement up on the same home, with the
        // old client still connected, without restarting anything.
        let restart = Instant::now();
        host.start("auto".into()).unwrap();
        let ready_after = restart.elapsed();
        println!("STALLED-RESTART elapsed_ms={}", ready_after.as_millis());
        assert_eq!(host.phase(), Phase::Ready);
        assert!(host.owns_agent());
        assert!(
            ready_after < Duration::from_secs(30),
            "a replacement Agent starts promptly: {ready_after:?}"
        );
        drop(client);
        host.stop().unwrap();
        return;
    }
    // Let the client transport close before testing an ordinary complete drain.
    drop(rpc);
    host.stop().unwrap();
    assert_eq!(host.phase(), Phase::Stopped);
    host.stop().unwrap();
    assert!(!root.join("agent/agent-instance.json").exists());
    if case == "restart" {
        host.start("auto".into()).unwrap();
        let rpc = tokio::runtime::Runtime::new().unwrap();
        let next = rpc
            .block_on(future_rpc::connection::connect_verified(
                "auto",
                crate::build_info::VERSION,
                Duration::from_secs(2),
                Duration::from_secs(2),
            ))
            .unwrap();
        assert_ne!(first, next.readiness().agent_instance_id);
        drop(next);
        drop(rpc);
        host.stop().unwrap();
    }
}

/// A panic on another thread must not make the host unreadable.
///
/// The state is shared with the worker that starts and stops the Agent, so a
/// panic under that lock — a failed write to a terminal, an assertion in the
/// driver — poisons it. Every later read used to panic in turn, which is what
/// turned one broken worker into a Desktop that could no longer read its own
/// backend's phase (measured 2026-10-28: `agent_host.rs:93` panicked on the
/// poisoned lock and the app showed "the backend service did not start" while
/// the process kept running). A poisoned state is stale, not unusable: the
/// values left behind still say what the worker last reached.
#[test]
fn a_poisoned_state_is_still_readable() {
    let host = AgentHost::default();
    let shared = Arc::clone(&host.0);
    let poisoner = std::thread::spawn(move || {
        let _guard = shared.state.lock().unwrap();
        panic!("poison the host state from a worker thread");
    });
    assert!(poisoner.join().is_err());
    assert!(host.0.state.is_poisoned());

    // The reads a caller makes while deciding whether to recover.
    assert_eq!(host.phase(), Phase::Idle);
    assert!(!host.owns_agent());
    assert!(!host.recovery_requires_restart());
    assert_eq!(host.yield_reason(), None);

    // The write paths and the Condvar wait have to survive it too: recovery
    // stops the host first, and that is where the poison was hit in the field.
    // A worker that never closes out its stop must report a timeout, not panic.
    {
        let mut state = host.0.state();
        state.phase = Phase::Starting;
        state.finished = false;
    }
    let outcome = host.stop_until(Instant::now() + Duration::from_millis(200));
    assert!(outcome.is_err(), "an unfinished worker must time out");
    assert!(matches!(host.phase(), Phase::Failed(_)));
}

/// The host's read-only decisions, driven from the state a worker leaves behind.
///
/// Each of these is a function of `State` alone: a fresh `AgentHost` with that
/// state written into it is the same entry point a caller hits after a real
/// worker ran, without needing an Agent, a socket or a runtime. The guards are
/// what decide whether the app starts, repairs or gives the Agent up, so each
/// answer is asserted on both sides of its condition.
#[test]
fn the_host_reads_its_own_progress_and_only_detaches_what_it_merely_attached_to() {
    let host = AgentHost::default();

    // Progress is a plain read of the worker's own report, before any listener
    // exists: a host that has not started is still "preparing", not absent.
    assert_eq!(
        host.startup_progress().stage,
        future_agent::service::StartupStage::Preparing
    );

    // Idle refuses: there is nothing attached to give up.
    assert!(!host.detach_attached());
    assert_eq!(host.phase(), Phase::Idle);

    // Ready but owned refuses too: an owned service holds the instance lock
    // until a full stop, and pretending otherwise would let a second process
    // start one against the same storage.
    {
        let mut state = host.0.state();
        state.phase = Phase::Ready;
        state.owned = true;
        state.yield_reason = Some("Future Agent is held by another process".into());
    }
    assert!(!host.detach_attached(), "an owned Agent is not detached");
    assert_eq!(
        host.phase(),
        Phase::Ready,
        "a refused detach changes nothing"
    );

    // Ready and not owned is the one case it accepts, and the yield reason from
    // the attempt that attached belongs to that attempt, not to this stop.
    {
        let mut state = host.0.state();
        state.owned = false;
    }
    assert!(host.detach_attached());
    assert_eq!(host.phase(), Phase::Stopped);
    assert_eq!(host.yield_reason(), None);

    // The same state read through the two accessors the supervisor uses: a host
    // that owns nothing answers "not mine" — never "idle" — and the reading
    // carries no snapshot, so a deadline-killed stop cannot be talked into
    // draining an Agent this host does not own. Both are one look at the same
    // state, which is why the pair is asserted together.
    assert_eq!(host.owned_work(), OwnedWork::NotOwned);
    assert_eq!(host.owned_work_reading(), (OwnedWork::NotOwned, None));
}

/// The idle-update reservation is the last step before a stop: it closes idle
/// admission on an Agent this host owns, and it says "nothing to reserve" for
/// one it only attached to. An owned Agent without a control handle yet is
/// still starting, and that is an error rather than a silent "reserved".
#[test]
fn the_idle_update_reservation_needs_an_owned_agent_with_a_handle() {
    let host = AgentHost::default();
    assert!(
        !host
            .reserve_idle_update()
            .expect("an external Agent reserves"),
        "an Agent this host does not own is never reserved"
    );

    {
        let mut state = host.0.state();
        state.owned = true;
        state.phase = Phase::Starting;
        state.handle = None;
    }
    let error = host
        .reserve_idle_update()
        .expect_err("an owned Agent with no handle is still starting");
    assert_eq!(error.to_string(), "Agent is still starting");
}

/// `recover` repairs only what it can: a concurrent recovery owns the decision,
/// a start or stop in flight is left alone, an unfinished external worker is
/// left for a later pass, and an owned service that never finished retiring is
/// the one state that needs a Desktop restart instead of a repair.
#[test]
fn recovery_declines_every_state_it_must_not_repair() {
    let host = AgentHost::default();

    // A second recovery running right now: not an error, and not this caller's
    // decision to make.
    let running = host.0.recovery.lock().unwrap();
    assert!(host.recover("auto".into()).is_ok());
    drop(running);

    // A start or stop in flight is already doing the work.
    for phase in [Phase::Starting, Phase::Stopping] {
        {
            let mut state = host.0.state();
            state.phase.clone_from(&phase);
        }
        assert!(
            host.recover("auto".into()).is_ok(),
            "{phase:?} is left to finish"
        );
        assert_eq!(host.phase(), phase, "a declined recovery changes nothing");
    }

    // An external worker that has not finished is left for a later pass.
    {
        let mut state = host.0.state();
        state.phase = Phase::Idle;
        state.owned = false;
        state.finished = false;
    }
    assert!(host.recover("auto".into()).is_ok());

    // The cleanup never completed: repairing here would start a second service
    // over the first one's storage, so the answer is a restart.
    {
        let mut state = host.0.state();
        state.finished = true;
        state.recovery_requires_restart = true;
    }
    assert!(host.recovery_requires_restart());
    let error = host
        .recover("auto".into())
        .expect_err("an unfinished retirement needs a restart");
    assert_eq!(
        error.to_string(),
        "Agent cleanup is incomplete; restart Desktop"
    );
}

/// A host that has not been stopped cannot start again: the worker that owns
/// the service scope is still there, and a second start would race it for the
/// instance lock. Both non-startable phases answer with the same sentence,
/// because the caller's move is the same either way — stop, then start.
#[test]
fn a_host_that_has_not_stopped_refuses_to_start_again() {
    for phase in [Phase::Failed("worker panicked".into()), Phase::Stopping] {
        let host = AgentHost::default();
        {
            let mut state = host.0.state();
            state.phase.clone_from(&phase);
        }
        let error = host.start("auto".into()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Agent host cannot start before a successful stop; restart Desktop",
            "{phase:?} must not start a second worker"
        );
        assert_eq!(host.phase(), phase, "a refused start changes nothing");
    }
}

/// The entry drives `select` from a probe runtime of its own; a lib test has to
/// give it one.
fn probe_block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("probe runtime")
        .block_on(future)
}

/// `FUTURE_DESKTOP_AGENT_MODE` is the operator's word on what this launch may
/// do. A value the entry does not understand is refused before any probe, so a
/// typo neither starts an embedded service nor silently attaches to whatever
/// happened to answer.
///
/// The mode arrives through [`StartModeGuard`] rather than `set_var`: the
/// process environment is shared with every test libtest runs beside this one,
/// and nothing on this path resolves `HOME` or opens a socket, so the test needs
/// neither the fixture lock nor a home of its own.
#[test]
fn a_start_mode_the_entry_does_not_understand_is_refused_before_any_probe() {
    let host = AgentHost::default();
    {
        let mut state = host.0.state();
        state.phase = Phase::Starting;
    }
    let _mode = StartModeGuard::set("embedded");
    let error = probe_block_on(host.select("auto")).map(|_| ()).unwrap_err();
    assert_eq!(
        error.to_string(),
        "FUTURE_DESKTOP_AGENT_MODE must be auto, external or bind"
    );
    assert_eq!(
        host.phase(),
        Phase::Starting,
        "a refused mode never reaches a start"
    );
}

/// A local-start permission is what the probe hands back when nothing answered,
/// and the entry honours it only while the host is still the one starting:
/// attach-only mode refuses it outright, and a host that stopped while the probe
/// ran leaves the service to whoever owns it now.
#[test]
fn a_local_start_permission_is_honoured_only_while_the_host_is_still_starting() {
    let _home = crate::remote::test_support::HomeGuard::new("agent-host-local-start");

    let permitted = |host: &AgentHost| {
        let selected =
            probe_block_on(host.select("auto")).expect("a probe with nothing listening answers");
        assert!(
            matches!(
                selected.result,
                Ok(Some(future_rpc::connection::AgentSelection::LocalStart(_)))
            ),
            "the fixture must reach the permit, not an external Agent"
        );
        selected
    };

    // Attach-only: the probe found no Agent and offered exactly the local start
    // this mode exists to refuse.
    let host = AgentHost::default();
    {
        let mut state = host.0.state();
        state.phase = Phase::Starting;
    }
    let mut selected = permitted(&host);
    selected.mode = "external".into();
    let error = host.run_selected(selected, |_| Ok(())).unwrap_err();
    assert_eq!(
        error.to_string(),
        "External Agent is unavailable; attach-only mode never starts an embedded service"
    );
    assert_eq!(
        host.phase(),
        Phase::Starting,
        "a refused start changes nothing"
    );

    // The same permission after the host stopped: the start it was granted for
    // is gone, so the entry declines instead of taking the service anyway.
    let host = AgentHost::default();
    {
        let mut state = host.0.state();
        state.phase = Phase::Starting;
    }
    let selected = permitted(&host);
    {
        let mut state = host.0.state();
        state.phase = Phase::Stopped;
        state.finished = true;
    }
    host.run_selected(selected, |_| Ok(()))
        .expect("an overtaken start is not an error");
    assert_eq!(host.phase(), Phase::Stopped, "and it does not take it");
    assert!(!host.owns_agent());
}

/// Serving mode is about one address, so it has to name it. Falling back to the
/// IPC endpoint is exactly what `bind` exists to avoid, so an absent address is
/// refused before any probe rather than silently served the old way.
#[test]
fn a_serving_launch_without_an_address_is_refused_before_any_probe() {
    let host = AgentHost::default();
    {
        let mut state = host.0.state();
        state.phase = Phase::Starting;
    }
    let _mode = StartModeGuard::set("bind");
    for configured in ["auto", "", "   "] {
        let error = probe_block_on(host.select(configured))
            .map(|_| ())
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("needs an explicit loopback address"),
            "{configured:?}: {error}"
        );
    }
    assert_eq!(
        host.phase(),
        Phase::Starting,
        "a refused launch never reaches a start"
    );
}

/// A serving launch probes its own address and carries it into the start, so the
/// embedded Agent is configured with the endpoint the permission was issued for
/// instead of the IPC endpoint this mode exists to avoid.
#[test]
fn a_serving_launch_carries_its_address_into_the_start() {
    let _home = crate::remote::test_support::HomeGuard::new("agent-host-serve-endpoint");
    let host = AgentHost::default();
    {
        let mut state = host.0.state();
        state.phase = Phase::Starting;
    }
    let _mode = StartModeGuard::set("bind");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let address = format!("127.0.0.1:{port}");

    let selected =
        probe_block_on(host.select(&address)).expect("a probe with nothing listening answers");
    assert_eq!(
        selected.served_addr.as_deref(),
        Some(address.as_str()),
        "the start serves the address the probe was made against"
    );
    let Ok(Some(future_rpc::connection::AgentSelection::LocalStart(permit))) = selected.result
    else {
        panic!("nothing answers there, so this must be a local-start permit");
    };
    assert!(
        permit.serves_tcp("127.0.0.1", port),
        "the permission covers the address the start will bind"
    );
}
