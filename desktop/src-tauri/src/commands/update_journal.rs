//! Durable maintenance results. No Agent database or storage migration.
use super::state::Stage;
use crate::AppError;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Record {
    pub format_version: u32,
    pub operation_id: String,
    pub from_version: String,
    pub target_version: Option<String>,
    pub stage: String,
    pub outcome: Option<String>,
    pub diagnostic: Option<String>,
    pub restart_safe: bool,
    #[serde(default)]
    pub repair_acknowledged: bool,
}

// A test case's own journal directory, bound by [`CaseRoot`] on the thread that
// runs the case. The root used to come from the process-global `HOME` that every
// fixture rewrites, so a case's isolation depended on *every other test in this
// binary* leaving that variable alone for the whole of the case. Anything that did
// not — a fixture that restores `HOME` early, a detached task, a journal read
// issued from another module — could put two cases in one directory, and the
// second then reported `Another update transaction is active` about a lock its
// own sibling held. The override is per thread and test-only, so a case owns its
// root whatever the rest of the process does.
#[cfg(test)]
thread_local! {
    static CASE_ROOT: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// The updates directory: `<FutureOS home>/app/updates`, or the calling test
/// case's own directory (see [`CaseRoot`]).
///
/// The single derivation of it: the journal, the recovery fingerprints and the
/// platform adapters all live under this directory, and a test case points all
/// of them at one private directory.
pub(super) fn root() -> PathBuf {
    #[cfg(test)]
    if let Some(root) = CASE_ROOT.with(|root| root.borrow().clone()) {
        return root;
    }
    future_rpc::home::future_home().join("app/updates")
}

/// Binds the calling thread's journal to a private directory for one test case,
/// and unbinds it when the case ends.
///
/// This is the test-visible construction point the journal offers instead of the
/// environment: a case never shares `transaction.lock` with another case, so a
/// red run can only report a transaction *this* case started.
#[cfg(test)]
pub(super) struct CaseRoot {
    directory: tempfile::TempDir,
}

#[cfg(test)]
impl CaseRoot {
    pub(super) fn bind() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("update-journal-case-")
            .tempdir()
            .expect("a private update-journal directory");
        CASE_ROOT.with(|root| *root.borrow_mut() = Some(directory.path().to_path_buf()));
        Self { directory }
    }

    pub(super) fn path(&self) -> &std::path::Path {
        self.directory.path()
    }
}

#[cfg(test)]
impl Drop for CaseRoot {
    fn drop(&mut self) {
        CASE_ROOT.with(|root| *root.borrow_mut() = None);
    }
}

fn read_latest() -> Result<Option<Record>, AppError> {
    let pointer = root().join("latest.json");
    let bytes = match std::fs::read(pointer) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let id: String = serde_json::from_slice(&bytes)?;
    if !id.starts_with("update-") || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(
            "Invalid update operation identifier; inspect app/updates before updating".into(),
        );
    }
    let record: Record =
        serde_json::from_slice(&std::fs::read(root().join(&id).join("result.json"))?)?;
    let known_stage = Stage::parse(&record.stage).is_some();
    let known_outcome = matches!(
        record.outcome.as_deref(),
        None | Some(
            "installed"
                | "pending-validation"
                | "cancelled"
                | "failed"
                | "interrupted"
                | "not-installed"
                | "failed-restored"
                | "repair-required"
                | "cleanup-failed"
        )
    );
    let safe_outcome = matches!(
        record.outcome.as_deref(),
        Some("installed" | "pending-validation" | "failed-restored" | "not-installed")
    );
    if record.format_version != 1
        || record.operation_id != id
        || !known_stage
        || !known_outcome
        || (record.restart_safe && !safe_outcome)
    {
        return Err(
            "Unsupported or inconsistent update record; inspect app/updates before updating".into(),
        );
    }
    Ok(Some(record))
}

/// The process lock survives page unmounts and distinguishes a live operation
/// from a record left behind by a crash (where Drop never runs).
fn transaction_lock() -> Result<std::fs::File, AppError> {
    std::fs::create_dir_all(root())?;
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root().join("transaction.lock"))?)
}

/// Takes the transaction lease, giving a lock that only a just-forked child still
/// holds the moment it needs to exec the chance to disappear first (see
/// [`LEASE_SETTLE_STEP`]). A lease another process really is holding is still
/// refused — after the wait, and with the same message.
fn acquire_transaction_lease() -> Result<std::fs::File, AppError> {
    let lease = transaction_lock()?;
    let mut waited = 0;
    loop {
        match lease.try_lock_exclusive() {
            Ok(()) => return Ok(lease),
            // Only "someone else holds this file" is a concurrent transaction.
            // Every other failure used to be reported with the same message, so
            // a full-suite run that failed at its *first* `Operation::begin` in
            // a fresh directory (1 round in 6, measured in #1305) could not say
            // which of the two it was.
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if waited >= LEASE_SETTLE_ATTEMPTS {
                    return Err(AppError::from("Another update transaction is active"));
                }
                waited += 1;
                std::thread::sleep(LEASE_SETTLE_STEP);
            }
            Err(error) => {
                return Err(AppError::from(format!(
                    "Could not take the update transaction lease: {error}"
                )))
            }
        }
    }
}

/// Whether the observer lock path exists as a directory instead of a file.
///
/// The type matters because the two platforms report this corruption with different
/// errors: Unix `EISDIR`, Windows `ERROR_ACCESS_DENIED` — the code a genuine permission
/// refusal uses. A caller that classifies by error kind alone therefore reads the
/// Windows refusal as "no permission to inspect" and hands the record back undecided.
fn lock_path_is_a_directory(path: &std::path::Path) -> bool {
    path.metadata().is_ok_and(|metadata| metadata.is_dir())
}

pub(super) fn latest() -> Result<Option<Record>, AppError> {
    let lock = transaction_lock()?;
    if lock.try_lock_exclusive().is_err() {
        return read_latest();
    }
    let Some(mut record) = read_latest()? else {
        return Ok(None);
    };
    if record.outcome.is_none() {
        let lock_path = root().join(&record.operation_id).join("observer.lock");
        let observer = match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
        {
            Ok(file) => file,
            // "It cannot be inspected" is a *permission* answer, and the two systems do not
            // agree on which failures carry one. Unix reports a directory sitting where the
            // lock belongs as `IsADirectory`, which the generic arm below reports; Windows'
            // `CreateFile` answers `ERROR_ACCESS_DENIED` for the same directory — the error a
            // real permission refusal produces — so classifying by error kind alone would
            // hand a corrupt journal back as an *undecided* record there. Rule the type out
            // first, and a locked-down directory (the case this arm exists for) still leaves
            // the record undecided.
            Err(error)
                if (error.kind() == std::io::ErrorKind::PermissionDenied
                    && !lock_path_is_a_directory(&lock_path))
                    || error.raw_os_error() == Some(32) =>
            {
                return Ok(Some(record))
            }
            Err(error) => return Err(error.into()),
        };
        // Windows' FileShare.None and Unix's advisory lease protect handoff.
        if observer.try_lock_exclusive().is_ok() {
            let stage = Stage::parse(&record.stage).ok_or("Unknown update stage")?;
            if stage.program_untouched() {
                record.outcome = Some("not-installed".into());
                record.restart_safe = true;
                record.diagnostic = Some("Update preparation was interrupted; the installed version was not modified. You can retry.".into());
            } else {
                record.outcome = Some("interrupted".into());
                record.restart_safe = false;
                record.diagnostic = Some("Update was interrupted after shutdown began; inspect the retained transaction before restarting.".into());
            }
            save_record(&record)?;
        }
    }
    Ok(Some(record))
}

fn save_record(record: &Record) -> Result<(), AppError> {
    crate::config_io::write_json_atomic(
        &root().join(&record.operation_id).join("result.json"),
        &serde_json::to_value(record)?,
        true,
    )
}

/// Settle the latest update record against the version this process is running.
///
/// Two things can be waiting here, and they are distinguished by whether the
/// running version is the one the operation installed:
///
/// * **Same version** — the install worked. Validate it (a no-op off Linux) and
///   record `installed`, then drop the retained program backup.
/// * **Any other version** — the operation reported a successful installer exit
///   (`pending-validation`) but this program is *not* that version, so the
///   update plainly did not take effect: it was rolled back, or a later update
///   replaced it. Confirm nothing. The record must stop claiming an installed
///   update, because a version comparison can never match it again — the page
///   would keep showing "更新已安装，重启后生效" after every restart, keep the
///   check button disabled, and `Operation::begin` would keep refusing the next
///   attempt. 0.0.2-110 stranded users exactly there: its startup crash left the
///   record `pending-validation`, and rolling back to 107 made it permanent.
///
/// An operation still *mid-install* (`installing` / `awaiting-validation` with no
/// outcome) is deliberately not resolved either way: the program files may be
/// mixed, so it stays for the repair path (`latest` reports it `interrupted`).
pub(super) fn confirm_startup(version: &str) -> Result<(), AppError> {
    let lock = transaction_lock()?;
    if lock.try_lock_exclusive().is_err() {
        return Ok(());
    }
    let Some(mut record) = read_latest()? else {
        return Ok(());
    };
    let pending_install = record.outcome.as_deref() == Some("pending-validation")
        || (matches!(record.outcome.as_deref(), None | Some("interrupted"))
            && matches!(record.stage.as_str(), "installing" | "awaiting-validation"));
    if !pending_install {
        return Ok(());
    }
    let observer = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root().join(&record.operation_id).join("observer.lock"))
    {
        Ok(file) => file,
        // On Windows the observer holds this file with FileShare.None for the
        // whole installation; never write a record a live observer owns.
        Err(error) if error.raw_os_error() == Some(32) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if observer.try_lock_exclusive().is_err() {
        return Ok(());
    }
    if record.target_version.as_deref() != Some(version) {
        // Only an installer-reported success is resolved here; an unfinished
        // install keeps its repair path.
        if record.outcome.as_deref() == Some("pending-validation") {
            record.stage = "finished".into();
            record.outcome = Some("not-installed".into());
            record.restart_safe = true;
            record.diagnostic = Some(format!(
                "This update installed {} but the running program is {version}; nothing was confirmed and the retained program backup is kept.",
                record.target_version.as_deref().unwrap_or("(unknown)")
            ));
            save_record(&record)?;
            tracing::warn!(event = "confirm_startup", operation = %record.operation_id, running = version, target = ?record.target_version, "Update did not take effect; its record was settled as not installed");
        }
        return Ok(());
    }
    super::adapters::validate_startup(&record.operation_id)?;
    record.stage = "finished".into();
    record.outcome = Some("installed".into());
    record.diagnostic = None;
    save_record(&record)?;
    if let Err(error) = super::adapters::cleanup_confirmed(&record.operation_id) {
        tracing::warn!(event = "confirm_startup", error = %error,"Update confirmed; old backup retained because cleanup failed: {error}");
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub(super) fn observer_lease(record: &std::path::Path) -> Result<std::fs::File, AppError> {
    let lease = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(record.with_file_name("observer.lock"))?;
    lease.try_lock_exclusive()?;
    Ok(lease)
}

#[cfg(not(target_os = "windows"))]
pub(super) fn write_worker_result(
    path: &std::path::Path,
    outcome: &str,
    diagnostic: Option<String>,
    safe: bool,
) -> Result<(), AppError> {
    let mut record: Record = serde_json::from_slice(&std::fs::read(path)?)?;
    record.stage = if outcome == "pending-validation" {
        "awaiting-validation"
    } else {
        "finished"
    }
    .into();
    record.outcome = Some(outcome.into());
    record.diagnostic = diagnostic;
    record.restart_safe = safe;
    crate::config_io::write_json_atomic(path, &serde_json::to_value(record)?, true)
}

struct Inner {
    path: PathBuf,
    record: Record,
    handed_off: bool,
    _lease: std::fs::File,
}
impl Inner {
    fn save(&self) -> Result<(), AppError> {
        crate::config_io::write_json_atomic(&self.path, &serde_json::to_value(&self.record)?, true)
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        if self.record.outcome.is_none() && !self.handed_off {
            if std::fs::read(&self.path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
                .is_some_and(|record| record.outcome.is_some())
            {
                return;
            }
            self.record.outcome = Some("interrupted".into());
            self.record.diagnostic = Some("Update operation was interrupted. No successful installation was confirmed; check program files before restarting.".into());
            if let Err(error) = self.save() {
                tracing::error!(event = "drop", error = %error,"Cannot persist interrupted update: {error}");
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Operation(Arc<Mutex<Inner>>);

/// How long `begin` waits for a lease that is only *transiently* held.
///
/// The lease is a file lock, and this process spawns children constantly — the
/// CLI runner, the installer, terminal shells. A child forked by another thread
/// keeps a copy of every descriptor that is open at that instant, including this
/// lease, until it execs; until then the lock reads as held by nobody in
/// particular. That window was reported as
/// `Another update transaction is active` — measured on CI: a red desktop run
/// whose own case had started no update at all (run 39802801818).
///
/// Waiting before refusing costs a genuinely concurrent installation nothing: it
/// holds the lease for the length of that installation, which is minutes, so the
/// outcome is the same refusal either way. The window being waited out is the
/// fork-to-exec gap, which is microseconds.
const LEASE_SETTLE_STEP: std::time::Duration = std::time::Duration::from_millis(10);
const LEASE_SETTLE_ATTEMPTS: usize = 25;

impl Operation {
    pub(super) fn begin(version: &str) -> Result<Self, AppError> {
        // Recover an abandoned pre-install record before reserving a new one.
        let _ = latest()?;
        let lease = acquire_transaction_lease()?;
        if read_latest()?.is_some_and(|record| {
            !record.repair_acknowledged
                && (record.outcome.is_none()
                    || matches!(
                        record.outcome.as_deref(),
                        Some("repair-required" | "pending-validation")
                    )
                    || (record.outcome.as_deref() == Some("interrupted")
                        && matches!(record.stage.as_str(), "installing" | "awaiting-exit")))
        }) {
            return Err("A previous update has no confirmed result. Inspect app/updates and app/logs/update-recovery.log; finish or repair that installation before updating again.".into());
        }
        std::fs::create_dir_all(root())?;
        let directory = tempfile::Builder::new()
            .prefix("update-")
            .tempdir_in(root())?;
        let id = directory
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let path = directory.keep().join("result.json");
        let inner = Inner {
            path,
            record: Record {
                format_version: 1,
                operation_id: id.clone(),
                from_version: version.into(),
                target_version: None,
                stage: "checking".into(),
                outcome: None,
                diagnostic: None,
                restart_safe: false,
                repair_acknowledged: false,
            },
            handed_off: false,
            _lease: lease,
        };
        inner.save()?;
        crate::config_io::write_json_atomic(
            &root().join("latest.json"),
            &serde_json::to_value(id)?,
            true,
        )?;
        Ok(Self(Arc::new(Mutex::new(inner))))
    }

    pub(super) fn stage(&self, stage: &str, target: Option<&str>) -> Result<(), AppError> {
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let next = Stage::parse(stage).ok_or("Unknown update stage")?;
        let previous = Stage::parse(&inner.record.stage).ok_or("Unknown update stage")?;
        if !previous.permits(next) {
            return Err("Invalid update state transition".into());
        }
        inner.record.stage = next.as_str().into();
        if let Some(target) = target {
            inner.record.target_version = Some(target.into());
        }
        inner.save()
    }

    pub(super) fn finish(
        &self,
        outcome: &str,
        diagnostic: Option<String>,
        restart_safe: bool,
    ) -> Result<(), AppError> {
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if inner.handed_off || inner.record.outcome.is_some() {
            return Ok(());
        }
        let persisted: Record = serde_json::from_slice(&std::fs::read(&inner.path)?)?;
        if persisted.outcome.is_some() {
            inner.record = persisted;
            return Ok(());
        }
        inner.record.stage = if outcome == "pending-validation" {
            "awaiting-validation"
        } else {
            "finished"
        }
        .into();
        inner.record.outcome = Some(outcome.into());
        inner.record.diagnostic = diagnostic;
        inner.record.restart_safe = restart_safe;
        inner.save()
    }

    pub(super) fn path(&self) -> PathBuf {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .path
            .clone()
    }

    #[cfg(windows)]
    pub(super) fn hand_off(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).handed_off = true;
    }
}

pub(super) fn acknowledge_repair(operation_id: &str) -> Result<(), AppError> {
    let mut record = latest()?.ok_or("There is no update recovery record")?;
    if record.operation_id != operation_id {
        return Err("Update operation changed; refresh before acknowledging repair".into());
    }
    let path = root().join(operation_id).join("result.json");
    // On Windows the observer holds this file with FileShare.None until its
    // entire recovery is finished. Never acknowledge a live observer's result.
    let _lease = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_file_name("observer.lock"))?;
    record.repair_acknowledged = true;
    record.diagnostic = Some(format!("{}; user confirmed manual installation repair; previous outcome was not treated as installation success", record.diagnostic.as_deref().unwrap_or("Unconfirmed update result")));
    record.restart_safe = false;
    crate::config_io::write_json_atomic(&path, &serde_json::to_value(record)?, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_download_is_retryable_without_manual_repair() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-crash-before-install");
        let _root = CaseRoot::bind();
        let operation = Operation::begin("old").unwrap();
        operation.stage("downloading", Some("new")).unwrap();
        let path = operation.path();
        drop(operation);
        // Model an OS kill: unlike a normal Drop, no outcome was written.
        let mut record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        record["outcome"] = serde_json::Value::Null;
        crate::config_io::write_json_atomic(&path, &record, true).unwrap();
        let recovered = latest().unwrap().unwrap();
        assert_eq!(recovered.outcome.as_deref(), Some("not-installed"));
        assert!(recovered.restart_safe);
        assert!(!recovered.repair_acknowledged);
        assert!(Operation::begin("old").is_ok());
    }

    #[test]
    fn replacing_files_cannot_be_reclassified_as_a_safe_download() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-crash-during-install");
        let _root = CaseRoot::bind();
        let operation = Operation::begin("old").unwrap();
        operation.stage("installing", Some("new")).unwrap();
        assert!(operation.stage("prepared", None).is_err());
        drop(operation);
        assert!(Operation::begin("old").is_err());
    }

    /// The process that comes back up is not the version the update installed:
    /// it confirms nothing, and the record stops claiming an installed update so
    /// the next attempt is not blocked. (What such a record *is* — not-installed
    /// at the running version — is pinned by
    /// `a_pending_update_that_did_not_take_effect_settles_as_not_installed`.)
    #[test]
    fn old_process_cannot_confirm_the_new_version() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-health-version");
        let _root = CaseRoot::bind();
        let operation = Operation::begin("old").unwrap();
        operation.stage("installing", Some("new")).unwrap();
        operation.finish("pending-validation", None, true).unwrap();
        drop(operation);
        confirm_startup("old").unwrap();
        let record = latest().unwrap().unwrap();
        assert_ne!(
            record.outcome.as_deref(),
            Some("installed"),
            "an old process must never confirm a newer version"
        );
        assert_eq!(record.outcome.as_deref(), Some("not-installed"));
        assert!(
            record.restart_safe,
            "nothing was confirmed, so the running program is intact"
        );
        // And the next update is not blocked behind a confirmation that can
        // never arrive.
        Operation::begin("old").expect("a settled record no longer blocks an update");
    }

    #[test]
    fn a_worker_result_survives_a_later_parent_error_and_drop() {
        let _home =
            crate::auth_store::test_support::HomeGuard::new("update-worker-result-authority");
        let _root = CaseRoot::bind();
        let operation = Operation::begin("old").unwrap();
        operation.stage("installing", Some("new")).unwrap();
        let mut record = read_latest().unwrap().unwrap();
        record.stage = "awaiting-validation".into();
        record.outcome = Some("pending-validation".into());
        record.restart_safe = true;
        save_record(&record).unwrap();
        operation
            .finish(
                "repair-required",
                Some("parent lost the response".into()),
                false,
            )
            .unwrap();
        drop(operation);
        let record = latest().unwrap().unwrap();
        assert_eq!(record.outcome.as_deref(), Some("pending-validation"));
        assert!(record.restart_safe);
    }

    #[test]
    fn results_survive_operation_drop_and_record_failure_diagnostics() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-result");
        let _root = CaseRoot::bind();
        let op = Operation::begin("old").unwrap();
        op.stage("installing", Some("new")).unwrap();
        op.finish("repair-required", Some("mixed program files".into()), false)
            .unwrap();
        drop(op);
        let record = latest().unwrap().unwrap();
        assert_eq!(record.target_version.as_deref(), Some("new"));
        assert_eq!(record.outcome.as_deref(), Some("repair-required"));
        assert!(!record.restart_safe);
        assert!(record.diagnostic.unwrap().contains("mixed"));
    }

    #[test]
    fn repair_acknowledgement_preserves_unknown_outcome_and_never_grants_restart() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-repair");
        let _root = CaseRoot::bind();
        let op = Operation::begin("old").unwrap();
        op.stage("installing", Some("new")).unwrap();
        let id = latest().unwrap().unwrap().operation_id;
        drop(op);
        assert!(Operation::begin("new").is_err());
        acknowledge_repair(&id).unwrap();
        let record = latest().unwrap().unwrap();
        assert_eq!(record.outcome.as_deref(), Some("interrupted"));
        assert!(record.repair_acknowledged);
        assert!(!record.restart_safe);
        assert!(Operation::begin("new").is_ok());
    }

    #[test]
    fn corrupt_record_fails_closed_and_terminal_failure_is_not_overwritten() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-corrupt");
        let _root = CaseRoot::bind();
        let op = Operation::begin("old").unwrap();
        op.finish("repair-required", Some("original error".into()), false)
            .unwrap();
        op.finish("installed", None, true).unwrap();
        assert_eq!(
            latest().unwrap().unwrap().outcome.as_deref(),
            Some("repair-required")
        );
        assert!(Operation::begin("new").is_err());
        std::fs::write(op.path(), b"invalid JSON").unwrap();
        assert!(latest().is_err());
        assert!(Operation::begin("new").is_err());
    }

    #[test]
    fn unfinished_operation_blocks_reentry_and_dropped_operation_is_not_success() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-interrupted");
        let _root = CaseRoot::bind();
        let op = Operation::begin("old").unwrap();
        assert!(Operation::begin("other").is_err());
        drop(op);
        assert_eq!(
            latest().unwrap().unwrap().outcome.as_deref(),
            Some("interrupted")
        );
    }

    /// Cases that run at the same time must not share a journal directory.
    ///
    /// This is the regression the module's fixtures were rewritten for: the root
    /// used to come from the process-global `HOME`, so two cases running side by
    /// side resolved one directory and the second one's very first
    /// `Operation::begin` reported `Another update transaction is active` — about
    /// a lease its own sibling held, not about anything the case did. Falsified by
    /// dropping the `CASE_ROOT` lookup from `root()`: every thread then resolves
    /// the one `HOME`-based directory, so `root()` stops matching the case's own
    /// path and the collected paths collapse to one.
    ///
    /// The check is deliberately about the *root*, not about holding a live
    /// transaction here: a lease is a file lock, and a child process spawned by
    /// another test between its `fork` and `exec` inherits it, so holding four of
    /// them while the whole module runs would measure that other hazard instead.
    /// The lock's own protection is covered by
    /// [`Operation::begin`]'s callers below — `replacing_files_cannot_be_reclassified…`
    /// and `unfinished_operation_blocks_reentry…` both keep asserting the refusal.
    #[test]
    fn cases_running_at_the_same_time_never_share_a_journal() {
        let roots = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let cases: Vec<_> = (0..4)
            .map(|_| {
                let roots = roots.clone();
                std::thread::spawn(move || {
                    let case = CaseRoot::bind();
                    assert_eq!(
                        root(),
                        case.path(),
                        "a case resolves its own journal, not the process environment"
                    );
                    roots.lock().unwrap().push(case.path().to_path_buf());
                })
            })
            .collect();
        for case in cases {
            case.join().expect("a case thread must not panic");
        }
        let roots = roots.lock().unwrap().clone();
        let unique: std::collections::HashSet<_> = roots.iter().collect();
        assert_eq!(
            unique.len(),
            roots.len(),
            "cases must not share a journal root: {roots:?}"
        );
    }

    /// `latest()` fails closed on every damaged shape of its own state: an
    /// absent pointer is "no record", a pointer that is not an operation id is
    /// refused, and any other read failure is an error rather than silence.
    #[test]
    fn latest_fails_closed_on_damaged_state() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-latest");
        let _root = CaseRoot::bind();
        let root = root();
        std::fs::create_dir_all(&root).unwrap();
        assert!(latest().unwrap().is_none(), "no pointer means no record");

        std::fs::write(root.join("latest.json"), b"\"../outside\"").unwrap();
        let error = latest().unwrap_err();
        assert!(error
            .to_string()
            .contains("Invalid update operation identifier"));

        std::fs::remove_file(root.join("latest.json")).unwrap();
        std::fs::create_dir(root.join("latest.json")).unwrap();
        assert!(latest().is_err(), "a read error is not an absent record");
    }

    /// A record whose stage or outcome is unknown, or that claims to be
    /// restart-safe on an outcome that is not, is refused. The cleanup-failure
    /// outcome is a known one and must be accepted.
    #[test]
    fn latest_rejects_an_inconsistent_record() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-record");
        let _root = CaseRoot::bind();
        let id = "update-abc";
        let directory = root().join(id);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(root().join("latest.json"), format!("\"{id}\"")).unwrap();
        let record = |outcome: &str, restart_safe: bool| {
            serde_json::json!({
                "formatVersion": 1,
                "operationId": id,
                "fromVersion": "old",
                "targetVersion": null,
                "stage": "finished",
                "outcome": outcome,
                "diagnostic": null,
                "restartSafe": restart_safe,
            })
        };
        let write = |value: &serde_json::Value| {
            std::fs::write(directory.join("result.json"), value.to_string()).unwrap();
        };

        write(&record("cleanup-failed", false));
        assert_eq!(
            latest().unwrap().unwrap().outcome.as_deref(),
            Some("cleanup-failed")
        );

        let mut unknown_stage = record("cleanup-failed", false);
        unknown_stage["stage"] = serde_json::json!("halfway");
        write(&unknown_stage);
        assert!(latest().is_err());

        let mut unsafe_claim = record("repair-required", false);
        unsafe_claim["restartSafe"] = serde_json::json!(true);
        write(&unsafe_claim);
        assert!(latest().is_err());
    }

    /// A repair acknowledgement is bound to the operation it was shown for.
    #[test]
    fn repair_acknowledgement_refuses_a_stale_operation_id() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-stale-ack");
        let _root = CaseRoot::bind();
        let op = Operation::begin("old").unwrap();
        let id = latest().unwrap().unwrap().operation_id;
        drop(op);
        let error = acknowledge_repair(&format!("{id}-other")).unwrap_err();
        assert!(error.to_string().contains("Update operation changed"));
    }

    /// The drop guard's last resort: a record that cannot be persisted when the
    /// operation is abandoned is *reported*, not panicked. `result.json` is a
    /// directory here, so the atomic rename cannot land.
    #[test]
    fn an_unpersistable_interrupted_record_is_reported_without_panicking() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-drop-failure");
        let _root = CaseRoot::bind();
        let op = Operation::begin("old").unwrap();
        let path = op.path();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();

        drop(op);
    }

    /// Writes the pointer + record a crashed worker would leave behind, without going through
    /// `Operation`, so a case can choose a stage/outcome pair `Operation` can no longer reach
    /// directly. Returns the operation directory.
    fn seed(stage: &str, outcome: Option<&str>, target: Option<&str>) -> PathBuf {
        let id = "update-seeded";
        let directory = root().join(id);
        std::fs::create_dir_all(&directory).unwrap();
        let record = serde_json::json!({
            "formatVersion": 1,
            "operationId": id,
            "fromVersion": "old",
            "targetVersion": target,
            "stage": stage,
            "outcome": outcome,
            "diagnostic": null,
            "restartSafe": false,
        });
        std::fs::write(directory.join("result.json"), record.to_string()).unwrap();
        std::fs::write(root().join("latest.json"), format!("\"{id}\"")).unwrap();
        directory
    }

    /// A recovery directory the process cannot write into (a locked-down backup, a
    /// read-only mount) leaves the outcome *undecided*. Deciding anyway would report a
    /// running installation as interrupted — or as a safe download — on the strength of a
    /// permission error.
    #[cfg(unix)]
    #[test]
    fn latest_hands_back_an_undecided_record_when_the_observer_lock_is_unwritable() {
        use std::os::unix::fs::PermissionsExt;
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-observer-perm");
        let _root = CaseRoot::bind();
        let directory = seed("installing", None, Some("new"));
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o500)).unwrap();
        let record = latest()
            .expect("a record that cannot be inspected is still reported")
            .expect("the pointer is intact");
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            record.outcome, None,
            "the record stays undecided when its observer lock cannot be examined"
        );
        let persisted: Record =
            serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
        assert_eq!(persisted.outcome, None, "and nothing was written behind it");
    }

    /// Every failure *other* than "someone else holds it" and "there is no permission to
    /// inspect it" is an error, not a verdict: the record is not silently handed back as if
    /// it had been inspected.
    ///
    /// The fixture is a **directory** where the lock file belongs, and what the platforms
    /// make of it is asserted rather than assumed, because they do not agree: Unix answers
    /// `EISDIR`, Windows' `CreateFile` answers `ERROR_ACCESS_DENIED` — the code a permission
    /// refusal carries — so on Windows this case only stays meaningful if the product code
    /// rules the directory out by type. If either premise stops holding, the assertion
    /// below says which one instead of leaving a green case that tests nothing.
    #[test]
    fn latest_refuses_an_observer_lock_that_fails_for_an_unexpected_reason() {
        let _home =
            crate::auth_store::test_support::HomeGuard::new("update-journal-observer-eisdir");
        let _root = CaseRoot::bind();
        let directory = seed("installing", None, Some("new"));
        let lock = directory.join("observer.lock");
        std::fs::create_dir(&lock).unwrap();
        assert!(
            lock_path_is_a_directory(&lock),
            "the fixture must be a directory, not a file that merely cannot be opened"
        );
        let refusal = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .expect_err("a directory can never be opened as the lock file");
        let expected = if cfg!(windows) {
            std::io::ErrorKind::PermissionDenied
        } else {
            std::io::ErrorKind::IsADirectory
        };
        assert_eq!(
            refusal.kind(),
            expected,
            "this platform no longer reports a directory the way this case assumes: {refusal}"
        );

        let error = latest()
            .expect_err("an unopenable observer lock is reported, not treated as undecidable");
        assert_eq!(
            error.to_string(),
            refusal.to_string(),
            "the refusal has to be the one this fixture produced, not a different stage's"
        );
    }

    /// A record interrupted *after* shutdown began must not be reclassified as a safe
    /// download: the program files may already be half replaced, so it is `interrupted` and
    /// explicitly not restart-safe.
    #[test]
    fn a_record_interrupted_after_shutdown_is_not_reclassified_as_a_safe_download() {
        let _home =
            crate::auth_store::test_support::HomeGuard::new("update-journal-interrupted-stage");
        let _root = CaseRoot::bind();
        let directory = seed("installing", None, Some("new"));
        let record = latest().unwrap().expect("the record is present");
        assert_eq!(record.outcome.as_deref(), Some("interrupted"));
        assert!(!record.restart_safe, "an interrupted install is never safe");
        assert!(record
            .diagnostic
            .as_deref()
            .unwrap()
            .contains("interrupted after shutdown began"));
        let persisted: Record =
            serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
        assert_eq!(
            persisted.outcome.as_deref(),
            Some("interrupted"),
            "the verdict is persisted, not only returned"
        );
    }

    /// Startup confirmation is a transaction like any other: while another one holds the
    /// lease this process steps aside and confirms nothing, rather than racing the writer.
    #[test]
    fn confirm_startup_steps_aside_while_another_transaction_holds_the_lease() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-confirm-busy");
        let _root = CaseRoot::bind();
        let directory = seed("installing", None, Some("new"));
        let lease = transaction_lock().unwrap();
        lease.lock_exclusive().unwrap();
        confirm_startup("new").expect("a busy lease is not an error");
        lease.unlock().unwrap();
        let record: Record =
            serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
        assert_eq!(
            record.outcome, None,
            "a confirmation that could not take the lease wrote nothing"
        );
    }

    /// A live observer — the process that is still holding this operation's `observer.lock` — is
    /// not a confirmation target: the startup path steps aside instead of writing the record
    /// another process is working on.
    #[test]
    fn confirm_startup_steps_aside_while_an_observer_holds_the_operation() {
        let _home =
            crate::auth_store::test_support::HomeGuard::new("update-journal-confirm-observer");
        let _root = CaseRoot::bind();
        let directory = seed("installing", None, Some("new"));
        let observer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("observer.lock"))
            .unwrap();
        observer.lock_exclusive().unwrap();
        confirm_startup("new").expect("a live observer is not an error");
        observer.unlock().unwrap();
        let record: Record =
            serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
        assert_eq!(
            record.outcome, None,
            "the confirmation of an operation someone else is watching was skipped"
        );
    }

    /// The corruption [`lock_path_is_a_directory`] names, one step further than the
    /// "live observer" case: a *directory* where `observer.lock` should be makes the open
    /// fail with `EISDIR` on Unix and `ERROR_ACCESS_DENIED` on Windows, so the generic arm
    /// must **report** it rather than hand the record back as "nothing to confirm".
    /// Without that, a corrupt transaction reads as a confirmed one and the next update
    /// starts on top of an unfinished installation.
    #[test]
    fn confirm_startup_reports_an_observer_lock_it_cannot_open() {
        let _home =
            crate::auth_store::test_support::HomeGuard::new("update-journal-confirm-eisdir");
        let _root = CaseRoot::bind();
        let directory = seed("installing", None, Some("new"));
        let lock = directory.join("observer.lock");
        std::fs::create_dir(&lock).expect("make the lock path a directory");
        let refusal = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .expect_err("a directory can never be opened as the lock file");
        let expected = if cfg!(windows) {
            std::io::ErrorKind::PermissionDenied
        } else {
            std::io::ErrorKind::IsADirectory
        };
        assert_eq!(
            refusal.kind(),
            expected,
            "this platform no longer reports a directory the way this case assumes: {refusal}"
        );

        let error =
            confirm_startup("new").expect_err("an unopenable observer lock must be reported");
        assert_eq!(
            error.to_string(),
            refusal.to_string(),
            "the reported cause must be the lock open failure, not a different stage's"
        );
    }

    /// The confirmation itself, on the platforms whose `validate_startup` is a no-op: a record
    /// waiting for validation of *this* version becomes `installed` and leaves
    /// `pending-validation` behind. (`linux` instead re-reads the installed DEB through
    /// `dpkg`, which no unit fixture can provide.)
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn confirm_startup_records_the_new_version_once_the_lease_is_free() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-confirm");
        let _root = CaseRoot::bind();
        let directory = seed("installing", None, Some("new"));
        confirm_startup("new").unwrap();
        let record: Record =
            serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
        assert_eq!(record.outcome.as_deref(), Some("installed"));
        assert_eq!(record.stage, "finished");
        assert_eq!(
            record.diagnostic, None,
            "a confirmed install clears the diagnostic"
        );
        // A second confirmation is not a second transaction: same record, no error.
        confirm_startup("new").unwrap();
        let again: Record =
            serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
        assert_eq!(again.outcome.as_deref(), Some("installed"));
    }

    /// A `pending-validation` record for a version the running program is *not*
    /// settles as `not-installed` instead of waiting forever.
    ///
    /// The recorded target can never match again once the user reinstalls or
    /// rolls back — 0.0.2-110's startup crash did exactly that, and the settings
    /// page then showed "更新已安装，重启后生效" across every restart with the
    /// check button disabled, while `Operation::begin` refused the next attempt.
    /// Falsified by dropping the version-mismatch arm: the record stays
    /// `pending-validation` and the second `Operation::begin` below errors.
    #[test]
    fn a_pending_update_that_did_not_take_effect_settles_as_not_installed() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-not-taken");
        let _root = CaseRoot::bind();
        let directory = seed(
            "awaiting-validation",
            Some("pending-validation"),
            Some("0.0.2-110+nightly"),
        );
        assert!(Operation::begin("0.0.2-107+nightly").is_err());

        // The program that comes back up is the *old* one: the update did not
        // take effect.
        confirm_startup("0.0.2-107+nightly").unwrap();

        let record: Record =
            serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap()).unwrap();
        assert_eq!(record.outcome.as_deref(), Some("not-installed"));
        assert_eq!(record.stage, "finished");
        assert!(
            record.restart_safe,
            "nothing was replaced, so restart is safe"
        );
        assert!(
            record.diagnostic.as_deref().is_some_and(
                |text| text.contains("0.0.2-110+nightly") && text.contains("0.0.2-107+nightly")
            ),
            "the settled record has to say what was installed and what is running: {:?}",
            record.diagnostic
        );
        // And the way forward is open again.
        Operation::begin("0.0.2-107+nightly").expect("a settled record no longer blocks an update");
    }

    /// The same record, on the program that *is* the updated version, is a
    /// confirmation — the mismatch arm must not swallow the success path.
    ///
    /// On Linux the confirmation is the installed DEB's: `linux.json` names the
    /// package and version and only `dpkg`'s own answer may settle the record as
    /// `installed` (`update_linux::confirm`). No unit fixture can provide that
    /// package, so what the Linux arm pins is the refusal: without the plan
    /// there is nothing to identify, and the record must wait rather than claim
    /// an install nobody verified.
    #[test]
    fn a_pending_update_confirms_on_the_version_it_installed() {
        let _home = crate::auth_store::test_support::HomeGuard::new("update-journal-taken");
        let _root = CaseRoot::bind();
        let directory = seed(
            "awaiting-validation",
            Some("pending-validation"),
            Some("new"),
        );
        #[cfg(target_os = "linux")]
        {
            assert!(
                confirm_startup("new").is_err(),
                "a confirmation with no DEB to verify must not succeed"
            );
            let record: Record =
                serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap())
                    .unwrap();
            assert_eq!(record.outcome.as_deref(), Some("pending-validation"));
            assert_eq!(record.stage, "awaiting-validation");
        }
        #[cfg(not(target_os = "linux"))]
        {
            confirm_startup("new").unwrap();
            let record: Record =
                serde_json::from_slice(&std::fs::read(directory.join("result.json")).unwrap())
                    .unwrap();
            assert_eq!(record.outcome.as_deref(), Some("installed"));
        }
    }
}
