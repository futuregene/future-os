//! Keep a detached child of this executable watching the Desktop process.
//!
//! `agent_supervisor` keeps the embedded Agent alive while the Desktop process
//! is up, but when `futureos` itself dies — an out-of-memory abort ends the
//! process with no unwinding, no `RunEvent::Exit` and no exit hook — there is
//! nothing left to start it again. Measured 2026-12-18: after
//! `memory allocation of 1048576 bytes failed` the Desktop stayed gone for
//! hours while every client reported the agent's named pipe unreachable.
//!
//! The supervisor is this same executable started with the hidden
//! [`HELPER_FLAG`]. The parent sends a heartbeat line over the child's stdin
//! every [`HEARTBEAT_INTERVAL`] and writes `exit` just before an intentional
//! exit. The child treats EOF or [`LIVENESS_TIMEOUT`] without a heartbeat as an
//! abnormal death, records it in `crash.log`, waits [`RESTART_DELAY`] and
//! launches the executable again with the original arguments. Worst case is
//! `LIVENESS_TIMEOUT + RESTART_DELAY = 32s`, inside the 60-second budget.
//!
//! The pipe is used only as the fast path: EOF arrives immediately when the
//! parent's handle closes, and the timeout still catches a pipe inherited by a
//! long-lived child. The decision loop is separated from the child process so
//! the restart rule is testable with injected events.

use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use future_host::NoWindow;

/// Hidden argument that turns this executable into its own supervisor child.
pub const HELPER_FLAG: &str = "--watchdog-helper";
/// Parent sends this line immediately before an intentional exit.
const CLEAN_LINE: &str = "exit";
/// Periodic liveness line from the parent.
const HEARTBEAT_LINE: &str = "ping";
/// Internal environment variable naming the process the child watches.
const PARENT_PID_ENV: &str = "FUTUREOS_WATCHDOG_PARENT_PID";
/// Internal environment variable overriding where the child records a restart.
const CRASH_LOG_ENV: &str = "FUTUREOS_WATCHDOG_CRASH_LOG";

/// How often the parent proves it is alive.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);
/// How long the child waits without a heartbeat before declaring the parent dead.
pub const LIVENESS_TIMEOUT: Duration = Duration::from_secs(30);
/// Brief pause before relaunching, so the dead process's lock and handles have
/// settled.
pub const RESTART_DELAY: Duration = Duration::from_secs(2);

static ENABLED: AtomicBool = AtomicBool::new(false);
static CLEAN_EXIT: AtomicBool = AtomicBool::new(false);
static WRITER: Mutex<Option<ChildStdin>> = Mutex::new(None);

/// Mark this process as one that should be restarted when it dies abnormally.
///
/// Only the graphical entry point enables it: library-driven tests and helper
/// dispatch (`--help`, update/sandbox workers) must not spawn a supervisor.
pub fn enable() {
    ENABLED.store(true, Ordering::Release);
}

/// Start the supervisor child when [`enable`] was called and the Desktop has
/// acquired its data lock. Called once per launch.
pub fn start_if_enabled() {
    if !ENABLED.load(Ordering::Acquire) {
        return;
    }
    if let Err(error) = start() {
        tracing::warn!(
            event = "process_watchdog",
            %error,
            "Desktop restart supervisor unavailable: {error}"
        );
    }
}

fn start() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("executable path: {error}"))?;
    let mut command = Command::new(exe);
    command.arg(HELPER_FLAG);
    command.args(std::env::args_os().skip(1));
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env(PARENT_PID_ENV, std::process::id().to_string())
        .env(
            CRASH_LOG_ENV,
            future_host::environment::log_file_path().with_file_name("crash.log"),
        );
    command.no_window();
    let mut child =
        future_host::spawn_inheriting_only_stdio(&mut command).map_err(|e| e.to_string())?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "supervisor stdin unavailable".to_string())?;
    {
        let mut writer = WRITER.lock().unwrap_or_else(|error| error.into_inner());
        *writer = Some(stdin);
    }
    std::thread::Builder::new()
        .name("process-watchdog".into())
        .spawn(|| loop {
            std::thread::sleep(HEARTBEAT_INTERVAL);
            if CLEAN_EXIT.load(Ordering::Acquire) {
                return;
            }
            let mut writer = WRITER.lock().unwrap_or_else(|error| error.into_inner());
            let Some(stdin) = writer.as_mut() else {
                return;
            };
            if stdin
                .write_all(HEARTBEAT_LINE.as_bytes())
                .and_then(|()| stdin.write_all(b"\n"))
                .and_then(|()| stdin.flush())
                .is_err()
            {
                return;
            }
        })
        .map_err(|error| format!("heartbeat thread: {error}"))?;
    Ok(())
}

/// Tell the supervisor child this exit is intentional, so it must not relaunch.
/// Idempotent and safe to call from every exit path.
pub fn mark_clean_exit() {
    CLEAN_EXIT.store(true, Ordering::Release);
    let mut writer = WRITER.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(mut stdin) = writer.take() {
        let _ = stdin.write_all(CLEAN_LINE.as_bytes());
        let _ = stdin.write_all(b"\n");
        let _ = stdin.flush();
    }
}

/// The original Desktop arguments carried by the hidden supervisor flag, or
/// `None` when this invocation is an ordinary launch.
pub fn parse_helper_args(args: &[String]) -> Option<Vec<String>> {
    (args.first().map(String::as_str) == Some(HELPER_FLAG)).then(|| args[1..].to_vec())
}

/// Run as the supervisor child, relaunching with `relaunch_args` after the
/// parent disappears without [`mark_clean_exit`].
pub fn run_helper(relaunch_args: &[String]) -> Result<(), String> {
    let started = Instant::now();
    let parent_pid = std::env::var(PARENT_PID_ENV).ok();
    let crash_log = std::env::var_os(CRASH_LOG_ENV).map(std::path::PathBuf::from);

    let (sender, receiver) = mpsc::channel();
    std::thread::Builder::new()
        .name("watchdog-reader".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = sender.send(Event::Closed);
                        return;
                    }
                    Ok(_) => {
                        if sender.send(Event::Line(line)).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        let _ = sender.send(Event::Closed);
                        return;
                    }
                }
            }
        })
        .map_err(|error| format!("reader thread: {error}"))?;

    supervise_events(
        || match receiver.recv_timeout(LIVENESS_TIMEOUT) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => Event::TimedOut,
            Err(RecvTimeoutError::Disconnected) => Event::Closed,
        },
        RESTART_DELAY,
        |reason| {
            record_restart(
                crash_log.as_deref(),
                reason,
                parent_pid.as_deref(),
                started.elapsed(),
            )
        },
        std::thread::sleep,
        relaunch,
        relaunch_args,
    )
}

/// One thing the parent's stdin can tell the supervisor.
#[derive(Debug, PartialEq, Eq)]
enum Event {
    Line(String),
    Closed,
    TimedOut,
}

/// The supervisor's decision, kept free of processes and clocks so tests can
/// inject the events a crashing parent produces.
fn supervise_events<E, P, R>(
    mut next_event: E,
    restart_delay: Duration,
    mut record: impl FnMut(&str),
    mut pause: P,
    mut relaunch: R,
    relaunch_args: &[String],
) -> Result<(), String>
where
    E: FnMut() -> Event,
    P: FnMut(Duration),
    R: FnMut(&[String]) -> Result<(), String>,
{
    let reason = loop {
        match next_event() {
            Event::Line(line) if line.trim() == CLEAN_LINE => return Ok(()),
            Event::Line(_) => {}
            Event::Closed => break "parent process exited without the clean-exit mark",
            Event::TimedOut => break "parent process stopped sending heartbeats",
        }
    };
    record(reason);
    pause(restart_delay);
    relaunch(relaunch_args)
}

/// Launch a fresh Desktop with the original arguments, detached from the
/// supervisor child.
fn relaunch(args: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("executable path: {error}"))?;
    let mut command = Command::new(exe);
    command.args(args);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_remove(PARENT_PID_ENV)
        .env_remove(CRASH_LOG_ENV);
    command.no_window();
    future_host::spawn_inheriting_only_stdio(&mut command)
        .map(|_| ())
        .map_err(|error| format!("relaunch: {error}"))
}

fn restart_record(
    stamp: &str,
    watchdog_pid: u32,
    parent_pid: Option<&str>,
    reason: &str,
    watched_secs: f64,
    delay: Duration,
    version: &str,
) -> String {
    format!(
        "=== {stamp} pid={watchdog_pid} thread=watchdog\n\
         parent {} {reason} after the watchdog watched it for {watched_secs:.1}s; \
         restarting FutureOS in {}s (version={version})\n",
        parent_pid.unwrap_or("<unknown>"),
        delay.as_secs_f64(),
    )
}

fn record_restart(
    path: Option<&std::path::Path>,
    reason: &str,
    parent_pid: Option<&str>,
    watched: Duration,
) {
    let path = path
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| future_host::environment::log_file_path().with_file_name("crash.log"));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let text = restart_record(
        &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        std::process::id(),
        parent_pid,
        reason,
        watched.as_secs_f64(),
        RESTART_DELAY,
        future_host::build_info::VERSION,
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(text.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_arguments_preserve_the_original_launch_flags() {
        let args = vec![
            HELPER_FLAG.to_string(),
            "--relay".to_string(),
            "https://relay.example".to_string(),
        ];
        assert_eq!(
            parse_helper_args(&args),
            Some(vec![
                "--relay".to_string(),
                "https://relay.example".to_string()
            ])
        );
        assert_eq!(parse_helper_args(&[HELPER_FLAG.to_string()]), Some(vec![]));
        assert_eq!(
            parse_helper_args(&["--relay".to_string(), "https://relay.example".to_string()]),
            None
        );
    }

    /// A parent that dies without the clean marker is the out-of-memory abort
    /// this watchdog exists for: the child must record it and relaunch once.
    #[test]
    fn a_parent_that_disappears_without_the_clean_mark_is_relaunched() {
        let mut events = vec![
            Event::Line(HEARTBEAT_LINE.into()),
            Event::Line(HEARTBEAT_LINE.into()),
            Event::Closed,
        ]
        .into_iter();
        let mut recorded = Vec::new();
        let mut pauses = Vec::new();
        let mut relaunched = Vec::new();
        supervise_events(
            || events.next().expect("event"),
            Duration::from_secs(2),
            |reason| recorded.push(reason.to_string()),
            |delay| pauses.push(delay),
            |args| {
                relaunched.push(args.to_vec());
                Ok(())
            },
            &["--relay".to_string(), "https://relay.example".to_string()],
        )
        .expect("supervise");
        assert_eq!(relaunched.len(), 1, "the dead parent must be relaunched");
        assert_eq!(
            relaunched[0],
            vec!["--relay".to_string(), "https://relay.example".to_string()]
        );
        assert_eq!(pauses, vec![Duration::from_secs(2)]);
        assert_eq!(recorded.len(), 1);
        assert!(
            recorded[0].contains("without the clean-exit mark"),
            "{recorded:?}"
        );
    }

    /// A clean exit is not a death: the marker stops the supervisor without a
    /// relaunch.
    #[test]
    fn the_clean_exit_mark_stops_the_supervisor_without_a_relaunch() {
        let mut events = vec![
            Event::Line(HEARTBEAT_LINE.into()),
            Event::Line(format!("{CLEAN_LINE}\n")),
            Event::Closed,
        ]
        .into_iter();
        let mut relaunched = 0usize;
        let mut recorded = Vec::new();
        supervise_events(
            || events.next().expect("event"),
            Duration::from_secs(2),
            |reason| recorded.push(reason.to_string()),
            |_| {},
            |_| {
                relaunched += 1;
                Ok(())
            },
            &[],
        )
        .expect("supervise");
        assert_eq!(relaunched, 0);
        assert!(recorded.is_empty(), "{recorded:?}");
    }

    /// A pipe that stays open (inherited by a long-lived child) without a
    /// heartbeat must still be treated as a dead parent.
    #[test]
    fn a_missing_heartbeat_times_out_and_relaunches() {
        let mut events = vec![Event::TimedOut].into_iter();
        let mut recorded = Vec::new();
        let mut relaunched = 0usize;
        supervise_events(
            || events.next().expect("event"),
            Duration::from_secs(2),
            |reason| recorded.push(reason.to_string()),
            |_| {},
            |_| {
                relaunched += 1;
                Ok(())
            },
            &[],
        )
        .expect("supervise");
        assert_eq!(relaunched, 1);
        assert!(
            recorded[0].contains("stopped sending heartbeats"),
            "{recorded:?}"
        );
    }

    #[test]
    fn a_relaunch_failure_is_reported_to_the_helper_exit() {
        let mut events = vec![Event::Closed].into_iter();
        let result = supervise_events(
            || events.next().expect("event"),
            Duration::from_secs(2),
            |_| {},
            |_| {},
            |_| Err("boom".to_string()),
            &[],
        );
        assert_eq!(result, Err("boom".to_string()));
    }

    #[test]
    fn the_restart_record_names_the_parent_reason_and_version() {
        let text = restart_record(
            "2026-12-19T04:20:30.000Z",
            77,
            Some("4242"),
            "parent process exited without the clean-exit mark",
            3600.5,
            Duration::from_secs(2),
            "1.2.3",
        );
        assert!(
            text.starts_with("=== 2026-12-19T04:20:30.000Z pid=77 thread=watchdog\n"),
            "{text}"
        );
        assert!(
            text.contains("parent 4242 parent process exited without the clean-exit mark"),
            "{text}"
        );
        assert!(
            text.contains("after the watchdog watched it for 3600.5s"),
            "{text}"
        );
        assert!(text.contains("restarting FutureOS in 2s"), "{text}");
        assert!(text.contains("version=1.2.3"), "{text}");
        assert!(text.ends_with('\n'));
    }
}
