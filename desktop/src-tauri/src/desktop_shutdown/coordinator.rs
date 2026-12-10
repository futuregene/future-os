//! Desktop supplies the cleanup runtime and GUI follow-up actions.
#[cfg(feature = "gui")]
pub(crate) use future_host::shutdown::snapshot;
pub(crate) use future_host::shutdown::Operation;
#[cfg(feature = "gui")]
pub(crate) use future_host::shutdown::StopSnapshot;
use std::sync::Arc;
#[cfg(feature = "gui")]
use std::sync::Mutex;

pub(crate) fn begin(reason: &'static str) -> Arc<Operation> {
    begin_with(reason, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
    })
}

pub(super) fn begin_with(
    reason: &'static str,
    build: impl FnOnce() -> std::io::Result<tokio::runtime::Runtime> + Send + 'static,
) -> Arc<Operation> {
    future_host::shutdown::begin(reason, move |operation| {
        super::perform_stop(reason, build, operation).map_err(|error| error.to_string())
    })
}

#[cfg(test)]
pub(super) use future_host::shutdown::reset_for_test;

// Serialize destructive follow-up actions after the common cleanup barrier.
// GUI close requests must not exit between cleanup and installer handoff.
#[cfg(feature = "gui")]
static ACTION: Mutex<Option<&'static str>> = Mutex::new(None);
#[cfg(feature = "gui")]
pub(crate) struct ActionGuard;
#[cfg(feature = "gui")]
impl Drop for ActionGuard {
    fn drop(&mut self) {
        *ACTION.lock().unwrap() = None;
    }
}
#[cfg(feature = "gui")]
pub(crate) fn claim_action(reason: &'static str) -> Result<ActionGuard, crate::AppError> {
    let mut action = ACTION.lock().unwrap();
    if let Some(active) = *action {
        return Err(format!("Desktop {active} is already in progress").into());
    }
    if let Some(operation) = snapshot() {
        if matches!(operation.reason.as_str(), "quit" | "exit" | "headless_exit")
            || reason == "update"
        {
            return Err(
                "Desktop is already stopping; cannot begin another maintenance action".into(),
            );
        }
    }
    *action = Some(reason);
    Ok(ActionGuard)
}
#[cfg(all(feature = "gui", test))]
pub(crate) fn maintenance_active() -> bool {
    ACTION.lock().unwrap().is_some()
}

#[cfg(feature = "gui")]
pub(crate) fn begin_quit() -> Option<Arc<Operation>> {
    // Same lock order as claim_action: an exit cannot slip between claiming
    // maintenance and establishing its stop operation, or vice versa.
    let action = ACTION.lock().unwrap();
    if action.is_some() && snapshot().is_none_or(|operation| operation.state != "failed") {
        return None;
    }
    Some(begin("quit"))
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::*;
    use std::time::Duration;

    #[cfg(feature = "gui")]
    #[test]
    fn destructive_actions_are_exclusive_and_release_after_failure() {
        let _home = crate::auth_store::test_support::HomeGuard::new("stop-actions");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        let action = claim_action("update").unwrap();
        assert!(maintenance_active());
        assert!(claim_action("reset").is_err());
        drop(action);
        assert!(!maintenance_active());
        assert!(claim_action("restart").is_ok());
        let operation = begin_quit().unwrap();
        assert!(claim_action("reset").is_err());
        operation.wait().unwrap();
        assert!(claim_action("update").is_err());
    }

    /// A quit cannot begin while another maintenance action owns the barrier, and a
    /// quit that repeats while a stop is already running is *answered* with that stop
    /// instead of starting a second one.
    #[cfg(feature = "gui")]
    #[test]
    fn a_quit_cannot_start_a_second_stop() {
        let _home = crate::auth_store::test_support::HomeGuard::new("stop-second-quit");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        reset_for_test();
        let claimed = claim_action("restart").unwrap();
        assert!(
            begin_quit().is_none(),
            "a quit cannot begin while another maintenance action owns the barrier"
        );
        drop(claimed);
        let operation = begin_quit().expect("the quit begins once the barrier is free");
        let repeated = begin_quit().expect("the repeat quit is answered, not refused");
        assert!(
            Arc::ptr_eq(&operation, &repeated),
            "the second quit must join the running stop instead of starting another"
        );
        operation.wait().unwrap();
        reset_for_test();
    }

    /// A stop whose cleanup runtime cannot be built must still *finish*: the remote disconnect
    /// it would have driven is skipped and the reason is recorded in the snapshot, but the stop
    /// itself completes — the alternative is a quit that hangs because the OS refused a thread or
    /// a descriptor.
    ///
    /// The failing builder is the `build` parameter of [`begin_with`], not a fixture invented
    /// here: production passes `tokio::runtime::Builder::new_current_thread().build()`, which a
    /// test cannot make fail without changing process-wide limits. The recorded text is the
    /// positive control — it can only be present if this arm ran.
    #[cfg(feature = "gui")]
    #[test]
    fn a_stop_without_a_cleanup_runtime_still_completes() {
        let _home = crate::auth_store::test_support::HomeGuard::new("stop-no-runtime");
        let _mock = crate::agent_bridge::test_support::mock_agent();
        reset_for_test();
        let operation = begin_with("cov-no-runtime", || {
            Err(std::io::Error::other("no cleanup runtime for this test"))
        });
        assert!(
            operation.wait_for_worker_for_test(Duration::from_secs(30)),
            "a stop that cannot build its runtime must still reach the end of its work"
        );
        let snapshot = operation.snapshot();
        assert!(
            snapshot.errors.iter().any(|error| error
                .contains("Desktop cleanup runtime unavailable: no cleanup runtime for this test")),
            "the skipped disconnect must be reported: {:?}",
            snapshot.errors
        );
        assert_ne!(snapshot.state, "running", "the stop must not stay running");
        reset_for_test();
    }
}
