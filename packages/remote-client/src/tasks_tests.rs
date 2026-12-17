//! What a tracked future reports when it ends.
//!
//! `TaskHandle` is how the runtime tells "this task finished", "this task was
//! cancelled" and "this task panicked" apart — the three endings a caller can
//! act on, and the one arm (`Panicked`) that used to be an indistinguishable
//! `cancelled`. The panic is a real one, caught where the harness would
//! otherwise take the process down with it.
use super::tasks::{tracked, TaskHandle};
use futures::FutureExt;
use std::time::Duration;

/// Poll the wrapped future, returning whether it unwound.
///
/// The wrapper deliberately resumes the unwind so a host's own panic policy
/// sees it; the test catches it here, which is the only place a fixture can be
/// the host.
async fn drive(wrapped: futures::future::BoxFuture<'static, ()>) -> bool {
    std::panic::AssertUnwindSafe(wrapped)
        .catch_unwind()
        .await
        .is_err()
}

/// Await a handle with a budget, so a broken completion channel fails the test
/// instead of hanging the suite.
async fn outcome(handle: TaskHandle) -> Result<(), crate::Error> {
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("the handle reports an ending")
}

#[tokio::test]
async fn a_finished_task_reports_success() {
    let (handle, wrapped) = tracked(async {}.boxed());
    assert!(!handle.is_finished(), "not finished before it runs");
    assert!(!drive(wrapped).await, "the wrapper does not unwind");
    assert!(handle.is_finished());
    outcome(handle).await.expect("a completed task is Ok");
}

#[tokio::test]
async fn a_panicking_task_reports_a_panic_rather_than_a_cancellation() {
    let (handle, wrapped) = tracked(async { panic!("the tracked task failed") }.boxed());
    assert!(
        drive(wrapped).await,
        "the panic is resumed for the host's policy to see"
    );
    let error = outcome(handle)
        .await
        .expect_err("a panicked task is an error");
    assert_eq!(
        error.to_string(),
        "remote_client_task_panicked",
        "the caller can tell a panic from a cancellation"
    );
}

#[tokio::test]
async fn a_cancelled_task_reports_cancellation() {
    let (handle, wrapped) = tracked(async { std::future::pending::<()>().await }.boxed());
    handle.abort();
    // The wrapped future is the host's to poll; aborting it yields the
    // `Abortable` error arm, which is the cancellation the handle reports.
    assert!(!drive(wrapped).await, "an abort is not a panic");
    let error = outcome(handle)
        .await
        .expect_err("a cancelled task is an error");
    assert_eq!(error.to_string(), "remote_client_task_cancelled");
}

/// A future the host never polls is a cancellation, not a hang: `Completion`
/// signals on drop, so a handle collected by a shutdown sweep finishes.
#[tokio::test]
async fn a_dropped_future_completes_its_handle_as_cancelled() {
    let (handle, wrapped) = tracked(async {}.boxed());
    drop(wrapped);
    let error = outcome(handle)
        .await
        .expect_err("a dropped task is an error");
    assert_eq!(error.to_string(), "remote_client_task_cancelled");
}
