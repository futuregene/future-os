//! What a tracked task reports when it ends.
//!
//! The controlled endpoint runs every lane as a [`TaskHandle`], and a shutdown
//! sweeps them: "finished", "cancelled" and "panicked" are the three answers it
//! can act on, and a panic reported as a cancellation is the one that hides a
//! dying lane. The panic below is a real one, caught in the test that plays the
//! host, because the wrapper resumes it for the host's own panic policy.
use super::tasks::{native, tracked};
use futures::FutureExt;
use std::time::Duration;

async fn drive(wrapped: futures::future::BoxFuture<'static, ()>) -> bool {
    std::panic::AssertUnwindSafe(wrapped)
        .catch_unwind()
        .await
        .is_err()
}

async fn outcome(handle: super::tasks::TaskHandle) -> Result<(), crate::Error> {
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
        "remote_server_task_panicked",
        "a dying lane is reported as a panic, not as a stop"
    );
}

#[tokio::test]
async fn a_cancelled_task_reports_cancellation() {
    let (handle, wrapped) = tracked(async { std::future::pending::<()>().await }.boxed());
    handle.abort();
    assert!(!drive(wrapped).await, "an abort is not a panic");
    let error = outcome(handle)
        .await
        .expect_err("a cancelled task is an error");
    assert_eq!(error.to_string(), "remote_server_task_cancelled");
}

/// A native job that panics still marks its handle finished: `NativeCompletion`
/// signals on drop, so a sweep built on `completed()` cannot wait forever on a
/// job that unwound.
#[tokio::test]
async fn a_native_job_that_unwinds_completes_its_handle() {
    let (handle, job) = native(Box::new(|| panic!("the native job failed")));
    assert!(!handle.is_finished(), "not finished before it runs");
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err();
    assert!(unwound, "the job's panic reaches its caller");
    assert!(handle.is_finished(), "an unwinding job is a finished job");
    tokio::time::timeout(Duration::from_secs(5), handle.completed())
        .await
        .expect("the handle reports the ending");
}
