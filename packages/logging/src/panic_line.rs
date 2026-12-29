//! Record an Agent panic synchronously in `agent.log`.
//!
//! The structured file sink is asynchronous (`tracing_appender::non_blocking`),
//! so a panic that aborts the process or runs while the log worker is stalled
//! would otherwise leave the file ending at the last routine event. The hook
//! appends one JSONL record directly, then chains to the previous hook so the
//! host crash log and the test harness keep receiving panics too.

use super::{Component, State};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};

/// The active Agent log plus the identity the structured formatter would add.
struct Target {
    path: PathBuf,
    version: String,
    instance: String,
}

static TARGET: Mutex<Option<Target>> = Mutex::new(None);
static INSTALL: Once = Once::new();

/// Install the panic recorder for the Agent log at `path`.
///
/// The path is replaced on each call (an embedded host can retire and restart
/// the Agent in one process); the hook itself is installed once and always
/// chains to whatever hook was present before it.
pub(super) fn install(path: &Path, state: &Arc<State>) {
    let target = Target {
        path: path.to_path_buf(),
        version: state.version.clone(),
        instance: state.instance.clone(),
    };
    *TARGET.lock().unwrap_or_else(|error| error.into_inner()) = Some(target);
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            record(info);
            previous(info);
        }));
    });
}

fn record(info: &std::panic::PanicHookInfo<'_>) {
    let Some((path, version, instance)) = TARGET
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
        .map(|target| {
            (
                target.path.clone(),
                target.version.clone(),
                target.instance.clone(),
            )
        })
    else {
        return;
    };
    let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = info.payload().downcast_ref::<String>() {
        text.clone()
    } else {
        "<non-string panic payload>".to_string()
    };
    let location = info.location().map(ToString::to_string);
    let thread = std::thread::current();
    let line = render(
        &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        std::process::id(),
        Component::Agent.name(),
        &version,
        &instance,
        thread.name(),
        location.as_deref(),
        &payload,
    );
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

#[allow(clippy::too_many_arguments)]
fn render(
    timestamp: &str,
    pid: u32,
    component: &str,
    version: &str,
    instance: &str,
    thread: Option<&str>,
    location: Option<&str>,
    payload: &str,
) -> String {
    serde_json::json!({
        "timestamp": timestamp,
        "level": "ERROR",
        "fields": {
            "message": format!("Agent panicked: {payload}"),
            "event": "agent_panic",
            "thread": thread.unwrap_or("<unnamed>"),
            "location": location.unwrap_or("<unknown location>"),
        },
        "target": "future_logging::panic_line",
        "component": component,
        "pid": pid,
        "process_instance_id": instance,
        "version": version,
    })
    .to_string()
        + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD_LOG: &str = "FUTURE_LOGGING_PANIC_CHILD_LOG";
    const CHILD_PREVIOUS: &str = "FUTURE_LOGGING_PANIC_CHILD_PREVIOUS";

    /// A real child process panics after opening the Agent sink. The record must
    /// be on disk even though the sink is asynchronous, and the previously
    /// installed hook must still run (chaining): the host's crash log depends on
    /// it.
    #[test]
    fn an_agent_panic_appends_a_final_line_and_chains_the_previous_hook() {
        let directory = tempfile::tempdir().unwrap();
        let log = directory.path().join("agent.log");
        let previous = directory.path().join("previous.log");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "panic_line::tests::agent_panic_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_LOG, &log)
            .env(CHILD_PREVIOUS, &previous)
            .output()
            .expect("run the panicking child");
        assert_eq!(output.status.code(), Some(101), "{:?}", output.status);
        let content = std::fs::read_to_string(&log)
            .expect("a panic while the Agent sink is open must leave a log line");
        let line = content
            .lines()
            .find(|line| line.contains("agent_panic"))
            .unwrap_or_else(|| panic!("no panic record in: {content}"));
        let record: serde_json::Value = serde_json::from_str(line).expect("valid JSONL");
        assert_eq!(record["component"], "agent");
        assert_eq!(record["level"], "ERROR");
        assert_eq!(record["fields"]["event"], "agent_panic");
        assert!(record["fields"]["message"]
            .as_str()
            .unwrap()
            .contains("injected agent panic"));
        assert!(record["fields"]["location"]
            .as_str()
            .unwrap()
            .contains("panic_line.rs"));
        let chained = std::fs::read_to_string(&previous).expect("the previous hook still runs");
        assert!(chained.contains("injected agent panic"), "{chained}");
    }

    /// Child half of the test above. Only runs with [`CHILD_LOG`] set.
    #[test]
    fn agent_panic_child() {
        let Some(log) = std::env::var_os(CHILD_LOG) else {
            return;
        };
        let previous = PathBuf::from(std::env::var_os(CHILD_PREVIOUS).expect("previous path"));
        std::panic::set_hook(Box::new(move |info| {
            let _ = std::fs::write(&previous, format!("previous hook: {info}\n"));
        }));
        let state = super::super::tests::state(super::super::Profile::Detailed);
        let _guard = super::super::open_with_state(state, Component::Agent, Path::new(&log), 0)
            .expect("Agent log opens");
        panic!("injected agent panic");
    }
}
