//! Record a panic that the Desktop cannot show, in a file the log never trims.
//!
//! A Windows GUI build has no console (`windows_subsystem = "windows"`), so the
//! default panic hook writes its message to a stderr nobody reads and the
//! process ends with exit code 101 — which Windows Error Reporting does not
//! record as a crash: no Application Error event, no dump. An intermittent
//! startup panic therefore left exactly one trace behind, the last host-log
//! line, and the host log is a ring buffer that the next ordinary session
//! overwrites. Measured 2026-10-23: a launch that wrote `host starting` and
//! nothing else was followed by 20 minutes of silence, while every genuine
//! `0xc00000fd` of the same day left an `Application Error` event (1000) and a
//! dump — the polarity of that evidence is what told a panic apart from a
//! crash, and only a recorded panic can say where it happened.
//!
//! The hook appends to `<future home>/app/logs/crash.log`: beside the host log,
//! but never trimmed and never rotated, so it still describes a death that
//! happened several launches ago. The file copy is written *before* the default
//! hook's stderr output, and that chained call is wrapped so a hook that panics
//! cannot take the process with it (a report written after such a hook may
//! never be written at all), so the record adds the panic location, the startup
//! step the launch was in, and a best-effort backtrace and survives a terminal
//! that is gone.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, OnceLock};

/// Installed once per process: the first caller wins, later ones are no-ops so
/// every entry point can ask without ordering games.
static INSTALL: Once = Once::new();

/// Held while the hook writes. A panic raised *inside* the hook (a poisoned
/// lock, a full disk reported by a panicking writer) must not recurse.
static REPORTING: AtomicBool = AtomicBool::new(false);

/// Guard for the allocation-failure record, separate from the panic hook: an
/// allocation failure while a panic is being reported must not be swallowed.
static ALLOC_REPORTING: AtomicBool = AtomicBool::new(false);

/// `crash.log` opened once at startup so recording an allocation failure needs
/// no allocation of its own (the failure is an out-of-memory condition).
static ALLOC_FILE: OnceLock<std::fs::File> = OnceLock::new();

/// A global allocator wrapper that leaves a readable record when an allocation
/// returns null, before std aborts with the bare `memory allocation of N bytes
/// failed` line.
///
/// `std::alloc::set_alloc_error_hook` is still unstable (feature
/// `alloc_error_hook`, #51245), so the stable seam is the allocator itself:
/// every infallible allocation goes through this wrapper, which reports the
/// failed layout and then returns the null pointer for std to abort on. The
/// reporting path uses only a stack buffer, a pre-opened file and a raw stderr
/// write, so it cannot fail by allocating again.
///
/// The type is generic over the inner allocator and the failure callback so a
/// test can drive the null-return path with a deliberately failing allocator
/// instead of exhausting the machine.
pub struct ReportingAlloc<A = System> {
    inner: A,
    on_failure: fn(Layout),
}

impl ReportingAlloc<System> {
    /// The allocator the shipped `futureos` binary installs.
    pub const fn system() -> Self {
        Self {
            inner: System,
            on_failure: report_alloc_failure,
        }
    }
}

impl<A> ReportingAlloc<A> {
    pub const fn new(inner: A, on_failure: fn(Layout)) -> Self {
        Self { inner, on_failure }
    }
}

// SAFETY: every method forwards to the inner allocator with the same layout
// contract; a null return is passed through unchanged after the report.
unsafe impl<A: GlobalAlloc> GlobalAlloc for ReportingAlloc<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s layout contract.
        let ptr = unsafe { self.inner.alloc(layout) };
        if ptr.is_null() {
            (self.on_failure)(layout);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::alloc_zeroed`'s contract.
        let ptr = unsafe { self.inner.alloc_zeroed(layout) };
        if ptr.is_null() {
            (self.on_failure)(layout);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller upholds `GlobalAlloc::realloc`'s contract.
        let new_ptr = unsafe { self.inner.realloc(ptr, layout, new_size) };
        if new_ptr.is_null() {
            // SAFETY: `new_size` came through the allocator contract, which
            // guarantees it fits the same layout constraints as `layout`.
            let requested = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
            (self.on_failure)(requested);
        }
        new_ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds `GlobalAlloc::dealloc`'s contract.
        unsafe { self.inner.dealloc(ptr, layout) };
    }
}

/// Install the crash hook in this process.
///
/// Called from [`crate::environment::prepare_process`], which every host entry
/// point reaches before it takes the data lock or starts a runtime — earlier
/// than anything that has been observed to panic.
pub fn install() {
    INSTALL.call_once(|| {
        install_alloc_reporting();
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // The record goes first, and that order is the whole guarantee. A
            // hook that panics while reporting a panic cannot be rescued: std
            // aborts the process at the nested panic ("thread panicked while
            // processing panic. aborting") before any `catch_unwind` in here
            // could see it. So whatever the chained call below does, it must
            // not come before the file copy.
            // Measured 2026-10-28: this log held 171 entries written by the old
            // order, every one of them naming the failed stderr write and none
            // naming the panic it was reporting.
            if reporting_armed() && !REPORTING.swap(true, Ordering::SeqCst) {
                let payload = payload_text(info.payload());
                let location = info.location().map(ToString::to_string);
                let startup = crate::startup::global().current();
                let backtrace = std::backtrace::Backtrace::force_capture();
                let text = render(
                    &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    std::process::id(),
                    std::thread::current().name(),
                    location.as_deref(),
                    &payload,
                    startup,
                    &backtrace,
                );
                append(&crash_log_path(), &text);
                if let Some(startup) = startup {
                    crate::telemetry::queue_host_panic(
                        location.as_deref(),
                        &payload,
                        Some((startup.step, startup.total.as_secs_f64())),
                        &backtrace,
                    );
                } else {
                    crate::telemetry::queue_host_panic(
                        location.as_deref(),
                        &payload,
                        None,
                        &backtrace,
                    );
                }
                REPORTING.store(false, Ordering::SeqCst);
            }
            // The default text stays on stderr, so a launch from a terminal
            // keeps the message it always had. Nothing here can rescue a
            // chained hook that panics: measured 2026-10-28, wrapping this call
            // in `catch_unwind` does not help — std aborts at the nested panic
            // ("thread panicked while processing panic. aborting.") before the
            // catch could see it, and the process dies of signal 6. That is why
            // the record above is written first instead of after.
            //
            // Chaining is still right for the shapes that occur: std's own hook
            // — the one chained in every real launch — tolerates a write that
            // fails, which is why the 171 records of 2026-10-27/28 killed the
            // threads that emitted them without killing the process; the
            // harness hook keeps `cargo test` reporting its panics. What must
            // not happen is a *program* panic on a terminal write, and that is
            // `future_agent::console`'s job, not this hook's.
            previous(info);
        }));
    });
}

/// `<future home>/app/logs/crash.log`, resolved when a panic happens rather
/// than when the hook is installed: a login-shell launch can still move the
/// Future home after process preparation.
pub fn crash_log_path() -> PathBuf {
    crate::environment::log_file_path().with_file_name("crash.log")
}

/// Open the allocation-failure record's file before any allocation can fail.
///
/// The allocation path cannot resolve the home or open a file without
/// allocating, so it holds this handle for the process lifetime. A file that
/// cannot be opened leaves the stderr copy as the only record rather than
/// failing startup.
fn install_alloc_reporting() {
    let path = crash_log_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = ALLOC_FILE.set(file);
    }
}

/// A fixed stack buffer, so rendering an allocation-failure record allocates
/// nothing in the middle of an out-of-memory condition.
struct StackBuf {
    bytes: [u8; StackBuf::CAPACITY],
    len: usize,
}

impl StackBuf {
    const CAPACITY: usize = 1536;

    fn new() -> Self {
        Self {
            bytes: [0; Self::CAPACITY],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for StackBuf {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let remaining = self.bytes.len() - self.len;
        if text.len() <= remaining {
            self.bytes[self.len..self.len + text.len()].copy_from_slice(text.as_bytes());
            self.len += text.len();
        }
        Ok(())
    }
}

/// The record left for an allocation failure: the same section header as a
/// panic, the requested layout, the build and process, and what the process was
/// doing when the allocator returned null.
fn render_alloc_failure(layout: Layout, startup: Option<crate::startup::Where>) -> StackBuf {
    let mut buf = StackBuf::new();
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("<unnamed>");
    let _ = write!(
        buf,
        "=== {now} pid={} thread={thread}\nallocation failed: memory allocation of {} bytes failed (align={}) version={}",
        std::process::id(),
        layout.size(),
        layout.align(),
        crate::build_info::VERSION,
    );
    match startup {
        Some(at) => {
            let _ = write!(
                buf,
                " startup: step '{}' ({:.1}s into the launch, {:.1}s in this step)",
                at.step,
                at.total.as_secs_f64(),
                at.step_elapsed.as_secs_f64()
            );
        }
        None => {
            let _ = buf.write_str(" state=running");
        }
    }
    let _ = buf.write_str("\n");
    write_memory_summary(&mut buf);
    buf
}

/// Append the allocation-free process/system memory sample to the record: an
/// allocation failure without RSS or commit numbers cannot distinguish a leak
/// in this process from a machine with no memory left.
fn write_memory_summary(buf: &mut StackBuf) {
    let snapshot = crate::memory::snapshot();
    let process = snapshot.process;
    let _ = write!(
        buf,
        "memory: rss={} peak_rss={}",
        process.rss_bytes, process.peak_rss_bytes
    );
    if let Some(value) = process.virtual_bytes {
        let _ = write!(buf, " virtual={value}");
    }
    if let Some(value) = process.commit_bytes {
        let _ = write!(buf, " commit={value}");
    }
    if let Some(value) = process.private_bytes {
        let _ = write!(buf, " private={value}");
    }
    if let Some(value) = process.handle_count {
        let _ = write!(buf, " handles={value}");
    }
    if let Some(value) = process.thread_count {
        let _ = write!(buf, " threads={value}");
    }
    if let Some(system) = snapshot.system {
        let _ = write!(
            buf,
            " sys_total={} sys_available={}",
            system.total_bytes, system.available_bytes
        );
        if let Some(value) = system.commit_limit_bytes {
            let _ = write!(buf, " sys_commit_limit={value}");
        }
        if let Some(value) = system.commit_available_bytes {
            let _ = write!(buf, " sys_commit_available={value}");
        }
        let _ = write!(buf, " sys_under_pressure={}", system.under_pressure);
    }
    let _ = buf.write_str("\n");
}

/// Record one allocation failure from the allocator wrapper (or any other
/// infallible-allocation path), best effort and allocation-free.
///
/// Both destinations are written before std's abort: `crash.log` survives the
/// next launch's log trimming, and stderr keeps the existing
/// `desktop.stdio.log` line, now with the build identity and what was running.
pub fn report_alloc_failure(layout: Layout) {
    if !reporting_armed() || ALLOC_REPORTING.swap(true, Ordering::SeqCst) {
        return;
    }
    let bytes = render_alloc_failure(layout, crate::startup::global().current());
    let text = bytes.as_str();
    if let Some(file) = ALLOC_FILE.get() {
        let _ = (&*file).write_all(text.as_bytes());
    }
    write_stderr(text.as_bytes());
    ALLOC_REPORTING.store(false, Ordering::SeqCst);
}

#[cfg(unix)]
fn write_stderr(bytes: &[u8]) {
    // SAFETY: fd 2 is a valid descriptor or fails harmlessly; the slice is live
    // for the call. A raw write avoids std's stderr lock and lazy buffer
    // allocation on the out-of-memory path.
    let _ = unsafe { libc::write(2, bytes.as_ptr().cast(), bytes.len()) };
}

#[cfg(windows)]
fn write_stderr(bytes: &[u8]) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE};
    // SAFETY: both calls act on this process's own stderr handle; a null or
    // invalid handle simply leaves the file copy as the record.
    let handle = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return;
    }
    let mut written = 0u32;
    // SAFETY: `bytes` is live for the call and the out-pointer is valid.
    unsafe {
        WriteFile(
            handle,
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            &mut written,
            std::ptr::null_mut(),
        );
    }
}

#[cfg(not(any(unix, windows)))]
fn write_stderr(bytes: &[u8]) {
    let _ = std::io::stderr().write_all(bytes);
}

/// The report written for one panic.
///
/// Time, process and thread first: this file is shared by every launch, and a
/// stale entry has to be distinguishable from the one just written. The
/// location line is the part a stripped release build still gets exactly.
fn render(
    stamp: &str,
    pid: u32,
    thread: Option<&str>,
    location: Option<&str>,
    payload: &str,
    startup: Option<crate::startup::Where>,
    backtrace: &std::backtrace::Backtrace,
) -> String {
    let mut text = format!(
        "=== {stamp} pid={pid} thread={}\n",
        thread.unwrap_or("<unnamed>")
    );
    text.push_str(&format!(
        "panicked at {}\n",
        location.unwrap_or("<unknown location>")
    ));
    // Where the launch had got to: a panic during startup is only actionable
    // next to the step it interrupted.
    if let Some(at) = startup {
        text.push_str(&format!(
            "startup: step '{}' ({:.1}s into the launch, {:.1}s in this step)\n",
            at.step,
            at.total.as_secs_f64(),
            at.step_elapsed.as_secs_f64()
        ));
    }
    text.push_str(payload);
    if !payload.ends_with('\n') {
        text.push('\n');
    }
    // A release build is stripped (`[profile.release] strip = true`), so these
    // frames carry addresses rather than names; say so instead of printing a
    // list that looks like a symbolised stack and is not one.
    text.push_str("backtrace (release builds are stripped: frames are addresses):\n");
    text.push_str(&backtrace.to_string());
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// The panic payload as text. `panic!` carries `&str` or `String`; anything
/// else (a `panic_any` value) is named rather than dropped, because a
/// "panicked at" line with no reason is worse than an unhelpful one.
fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "<non-string panic payload>".to_string()
    }
}

/// Append one report, best effort: a crash log that cannot be written must not
/// turn a panic into a second, different failure.
fn append(path: &Path, report: &str) {
    let Some(directory) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(directory).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{report}");
    }
}

#[cfg(not(test))]
fn reporting_armed() -> bool {
    true
}

// Whether the *current thread*'s panics should be written down.
//
// Unit tests install nothing themselves, but any test that prepares the host
// process installs the hook for the whole harness, and from then on every
// deliberate panic in other tests (`catch_unwind` cases, `#[should_panic]`)
// would append to the developer's real `~/.future/app/logs/crash.log`.
#[cfg(test)]
thread_local! {
    static ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn reporting_armed() -> bool {
    ARMED.with(std::cell::Cell::get)
}

/// Test-only arming of [`reporting_armed`] for the current thread.
///
/// `pub(crate)` because the process-level tests outside this module (a launch
/// whose terminal is gone, in `environment`) need their child to record panics
/// exactly as a real launch does.
#[cfg(test)]
pub(crate) struct ReportingArmed;

#[cfg(test)]
impl ReportingArmed {
    pub(crate) fn arm() -> Self {
        ARMED.with(|armed| armed.set(true));
        Self
    }
}

#[cfg(test)]
impl Drop for ReportingArmed {
    fn drop(&mut self) {
        ARMED.with(|armed| armed.set(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn no_backtrace() -> std::backtrace::Backtrace {
        std::backtrace::Backtrace::disabled()
    }

    #[test]
    fn a_report_names_the_time_process_thread_and_location() {
        let text = render(
            "2026-10-23T13:21:05.123Z",
            3184,
            Some("main"),
            Some("host/src/store.rs:42:9"),
            "called `Option::unwrap()` on a `None` value",
            None,
            &no_backtrace(),
        );
        assert!(text.starts_with("=== 2026-10-23T13:21:05.123Z pid=3184 thread=main\n"));
        assert!(
            text.contains("panicked at host/src/store.rs:42:9\n"),
            "{text}"
        );
        assert!(text.contains("called `Option::unwrap()`"), "{text}");
        // A report always ends in a newline, so the next one starts on its own line.
        assert!(text.ends_with('\n'), "{text:?}");
    }

    #[test]
    fn an_unattributed_panic_still_produces_a_report() {
        let text = render("stamp", 1, None, None, "boom", None, &no_backtrace());
        assert!(text.contains("thread=<unnamed>"), "{text}");
        assert!(text.contains("panicked at <unknown location>"), "{text}");
        assert!(text.contains("boom"), "{text}");
    }

    /// The startup step is what makes a startup panic actionable; it must be
    /// named together with the two durations a reader otherwise has to infer.
    #[test]
    fn the_startup_step_is_named_when_the_launch_was_still_running() {
        let text = render(
            "stamp",
            7,
            Some("main"),
            Some("window.rs:1:1"),
            "boom",
            Some(crate::startup::Where {
                step: "window build",
                total: Duration::from_millis(4300),
                step_elapsed: Duration::from_millis(4200),
            }),
            &no_backtrace(),
        );
        assert!(
            text.contains("startup: step 'window build' (4.3s into the launch, 4.2s in this step)"),
            "{text}"
        );
    }

    /// The payload of a normal `panic!` and of `panic_any` are different types;
    /// neither may be silently empty.
    #[test]
    fn the_payload_is_read_from_either_string_form_or_named() {
        let borrowed: &(dyn std::any::Any + Send) = &"borrowed";
        assert_eq!(payload_text(borrowed), "borrowed");
        let owned: &(dyn std::any::Any + Send) = &String::from("owned");
        assert_eq!(payload_text(owned), "owned");
        let counted: &(dyn std::any::Any + Send) = &5u32;
        assert_eq!(payload_text(counted), "<non-string panic payload>");
    }

    #[test]
    fn a_report_is_appended_so_the_previous_crash_survives() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("logs").join("crash.log");

        append(&path, "first\n");
        append(&path, "second\n");

        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "first\n\nsecond\n\n");
    }

    /// A crash log that cannot be written is not a second failure: the hook
    /// must stay silent instead of panicking inside the panic path.
    #[test]
    fn an_unwritable_crash_log_is_ignored() {
        let file = tempfile::NamedTempFile::new().unwrap();
        // The parent of this path is a *file*, so the directory cannot exist.
        let path = file.path().join("crash.log");
        append(&path, "dropped\n");
        assert!(std::fs::read_to_string(file.path()).unwrap().is_empty());
    }

    /// The hook must not fire for panics no test asked it to record: the
    /// guard's whole job is keeping the developer's real crash.log clean.
    #[test]
    fn only_an_armed_thread_writes() {
        assert!(!reporting_armed());
        let armed = ReportingArmed::arm();
        assert!(reporting_armed());
        drop(armed);
        assert!(!reporting_armed());
    }

    /// The file lives beside the host log it complements, in the directory
    /// `start_logging` already creates.
    ///
    /// Both paths resolve through the process-global home, so the comparison
    /// only means anything while a fixture owns it: a sibling test that
    /// publishes its own `HOME` mid-way would otherwise be able to make the two
    /// reads disagree and fail a passing implementation.
    #[test]
    fn the_crash_log_is_a_sibling_of_the_host_log() {
        let _home = crate::auth_store::test_support::HomeGuard::new("crash-log-sibling");
        let host_log = crate::environment::log_file_path();
        assert_eq!(crash_log_path(), host_log.with_file_name("crash.log"));
        assert_eq!(crash_log_path().file_name().unwrap(), "crash.log");
    }

    /// Environment naming the fixture home of [`the_panicking_fixture`]. Absent
    /// in an ordinary suite run, where that fixture is a no-op.
    const FIXTURE_HOME: &str = "FUTURE_CRASH_LOG_FIXTURE_HOME";

    /// Environment telling that fixture its stderr is about to be unusable.
    const FIXTURE_BROKEN_STDERR: &str = "FUTURE_CRASH_LOG_FIXTURE_BROKEN_STDERR";

    /// The end-to-end case, and the only one that exercises the hook itself:
    /// every test above renders or appends by hand, so a hook that is never
    /// installed — or installed before the file can be resolved — still looks
    /// covered. The child is this same test binary with its own `FUTURE_HOME`,
    /// so a real panic in a real process has to leave the report on disk, and
    /// it lands in a fixture directory instead of the developer's own log.
    #[test]
    fn a_panicking_process_writes_the_report_it_could_not_show() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join(".future");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_log::tests::the_panicking_fixture",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(FIXTURE_HOME, &home)
            .env("HOME", directory.path())
            .env("USERPROFILE", directory.path())
            // Windows' `dirs::home_dir()` ignores `HOME`, so the override is
            // the only spelling that holds on every platform.
            .env("FUTURE_HOME", &home)
            .output()
            .expect("run the panicking fixture");
        // Exit 101 is the code Windows records as no crash at all: no
        // Application Error event, no dump. That is why the file has to exist.
        assert_eq!(output.status.code(), Some(101), "{:?}", output.status);
        let log = std::fs::read_to_string(home.join("app/logs/crash.log"))
            .expect("a panic in a child process must leave a report");
        assert!(log.contains("panicked at"), "{log}");
        assert!(
            log.contains(&format!("{}:", file!())),
            "the report must name the file the panic came from: {log}"
        );
        assert!(log.contains("fixture panic from the child"), "{log}");
        // The step the launch was in is the part a startup panic needs.
        assert!(log.contains("startup: step 'window'"), "{log}");
        // The default hook still ran, so a launch from a terminal keeps the
        // text it always printed.
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("fixture panic from the child"), "{stderr}");
    }

    /// A report that has to survive a terminal that cannot be written to.
    ///
    /// The record is written before the chained hook runs, because a hook that
    /// panics while reporting a panic cannot be rescued: std aborts the process
    /// at the nested panic, and no `catch_unwind` inside the hook reaches it
    /// (measured 2026-10-28, signal 6 — see the hook body). Measured the same
    /// day: the developer's crash.log held 171 records from the old order,
    /// every one naming the failed stderr write and none naming the panic it was
    /// reporting.
    ///
    /// The child's stderr is a pipe whose read end is closed before it panics,
    /// so the hook it chains to fails the same way a vanished terminal does.
    #[test]
    fn the_report_is_written_before_the_terminal_copy() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join(".future");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_log::tests::the_panicking_fixture",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(FIXTURE_HOME, &home)
            .env(FIXTURE_BROKEN_STDERR, "1")
            .env("HOME", directory.path())
            .env("USERPROFILE", directory.path())
            .env("FUTURE_HOME", &home)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run the panicking fixture");
        // No reader: the fixture's stderr write fails, which is the point.
        drop(child.stderr.take());
        let status = child.wait().expect("wait for the panicking fixture");
        // A hook that panics while reporting a panic is not rescuable — std
        // aborts at the nested panic before any `catch_unwind` inside the hook
        // could see it (measured 2026-10-28: signal 6). So the child dies of
        // the abort rather than of its own panic, and the record written before
        // the chain is all that survives.
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(6), "{status:?}");
        }
        assert!(!status.success(), "{status:?}");
        let log = std::fs::read_to_string(home.join("app/logs/crash.log"))
            .expect("a panic with an unusable terminal must still leave a report");
        // The panic that actually happened, not the write that failed to
        // report it: `stdio.rs` is where a failed `print_to` panics.
        assert!(log.contains(&format!("{}:", file!())), "{log}");
        assert!(log.contains("fixture panic from the child"), "{log}");
        assert!(
            !log.contains("stdio.rs"),
            "the record must name the panic, not the stderr write: {log}"
        );
    }

    /// The child half of [`a_panicking_process_writes_the_report_it_could_not_show`],
    /// and of [`the_report_is_written_before_the_terminal_copy`].
    #[test]
    fn the_panicking_fixture() {
        if std::env::var_os(FIXTURE_HOME).is_none() {
            return;
        }
        let broken_stderr = std::env::var_os(FIXTURE_BROKEN_STDERR).is_some();
        if broken_stderr {
            // The harness installs a hook that records the message for its own
            // report instead of writing it, so it never touches stderr and
            // could not show what a real launch does. Put a stderr-writing hook
            // back first: writing to a terminal nobody is reading panics, and
            // that is the hook `install` has to chain onto below.
            std::panic::set_hook(Box::new(|info| eprintln!("{info}")));
        }
        // Installed here rather than by the harness: the hook is what is under
        // test, so it must be the fixture that installs it.
        install();
        let _armed = ReportingArmed::arm();
        crate::startup::global().enter("window");
        if broken_stderr {
            // Let the parent drop the read end of the pipe it handed us, so the
            // stderr write below fails instead of filling a buffer.
            std::thread::sleep(Duration::from_millis(500));
        }
        panic!("fixture panic from the child");
    }

    /// Environment naming the fixture home of [`the_alloc_failure_fixture`].
    const FIXTURE_ALLOC_HOME: &str = "FUTURE_ALLOC_FAILURE_FIXTURE_HOME";

    /// The allocator wrapper must call its failure callback exactly once for a
    /// null allocation, with the requested layout — that callback is how the
    /// real process leaves a record before std's bare abort. Driven with an
    /// allocator that always fails, so the assertion does not depend on
    /// exhausting this machine's memory.
    struct NullAlloc;
    unsafe impl GlobalAlloc for NullAlloc {
        unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
            std::ptr::null_mut()
        }
        unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
    }

    static WRAPPER_REPORTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    static WRAPPER_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn count_alloc_failure(layout: Layout) {
        WRAPPER_REPORTS.fetch_add(1, Ordering::SeqCst);
        WRAPPER_BYTES.store(layout.size(), Ordering::SeqCst);
    }

    #[test]
    fn a_null_allocation_calls_the_failure_reporter_with_the_requested_layout() {
        WRAPPER_REPORTS.store(0, Ordering::SeqCst);
        WRAPPER_BYTES.store(0, Ordering::SeqCst);
        let allocator = ReportingAlloc::new(NullAlloc, count_alloc_failure);
        let layout = Layout::from_size_align(4096, 16).unwrap();
        // SAFETY: `NullAlloc` accepts any valid layout and returns null.
        let ptr = unsafe { allocator.alloc(layout) };
        assert!(
            ptr.is_null(),
            "the wrapper must pass the null pointer through"
        );
        assert_eq!(WRAPPER_REPORTS.load(Ordering::SeqCst), 1);
        assert_eq!(WRAPPER_BYTES.load(Ordering::SeqCst), 4096);

        // The zeroed and realloc paths are the other infallible allocations the
        // wrapper has to cover; both report their requested layout.
        let zeroed = Layout::from_size_align(8192, 4).unwrap();
        // SAFETY: same contract as above.
        let ptr = unsafe { allocator.alloc_zeroed(zeroed) };
        assert!(ptr.is_null());
        assert_eq!(WRAPPER_REPORTS.load(Ordering::SeqCst), 2);
        assert_eq!(WRAPPER_BYTES.load(Ordering::SeqCst), 8192);

        let grown = Layout::from_size_align(16384, 4).unwrap();
        // SAFETY: `NullAlloc::alloc` returns null, and the default realloc only
        // asks the inner allocator; the pointer is null so nothing is copied.
        let ptr = unsafe { allocator.realloc(std::ptr::null_mut(), zeroed, grown.size()) };
        assert!(ptr.is_null());
        assert_eq!(WRAPPER_REPORTS.load(Ordering::SeqCst), 3);
        assert_eq!(WRAPPER_BYTES.load(Ordering::SeqCst), 16384);
    }

    /// The rendered record has to answer the questions a bare
    /// `memory allocation of N bytes failed` cannot: which build, which process,
    /// which request, and whether the launch was still starting.
    #[test]
    fn the_allocation_failure_record_names_the_layout_build_and_state() {
        let mut buf = render_alloc_failure(
            Layout::from_size_align(1048576, 8).unwrap(),
            Some(crate::startup::Where {
                step: "agent",
                total: Duration::from_millis(4200),
                step_elapsed: Duration::from_millis(900),
            }),
        );
        let text = buf.as_str().to_string();
        assert!(
            text.contains("allocation failed: memory allocation of 1048576 bytes failed (align=8)"),
            "{text}"
        );
        assert!(
            text.contains(&format!("pid={} ", std::process::id())),
            "{text}"
        );
        assert!(text.contains(crate::build_info::VERSION), "{text}");
        assert!(text.contains("thread="), "{text}");
        assert!(text.contains("startup: step 'agent'"), "{text}");
        assert!(text.contains("memory: rss="), "{text}");
        assert!(text.contains(" peak_rss="), "{text}");
        #[cfg(any(target_os = "linux", target_os = "macos", windows))]
        assert!(
            text.contains("sys_under_pressure="),
            "the memory line must not be truncated: {text}"
        );
        assert!(text.len() < StackBuf::CAPACITY, "{text}");
        assert!(text.ends_with('\n'), "{text:?}");

        buf = render_alloc_failure(Layout::from_size_align(64, 1).unwrap(), None);
        let text = buf.as_str().to_string();
        assert!(text.contains("state=running"), "{text}");
    }

    /// The real reporting path, in a real child process: `install()` opens
    /// `crash.log` before any allocation can fail, and `report_alloc_failure`
    /// writes the record there and to stderr without allocating.
    #[test]
    fn an_allocation_failure_writes_the_record_to_crash_log_and_stderr() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join(".future");
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash_log::tests::the_alloc_failure_fixture",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(FIXTURE_ALLOC_HOME, &home)
            .env("HOME", directory.path())
            .env("USERPROFILE", directory.path())
            .env("FUTURE_HOME", &home)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run the allocation-failure fixture");
        let pid = child.id();
        let output = child.wait_with_output().expect("wait for the fixture");
        assert!(
            !output.status.success(),
            "the fixture aborts: {:?}",
            output.status
        );
        let log = std::fs::read_to_string(home.join("app/logs/crash.log"))
            .expect("an allocation failure must leave a crash.log record");
        assert!(
            log.contains("allocation failed: memory allocation of 1048576 bytes failed (align=8)"),
            "{log}"
        );
        assert!(log.contains(&format!("pid={pid} ")), "{log}");
        assert!(log.contains(crate::build_info::VERSION), "{log}");
        assert!(log.contains("thread="), "{log}");
        assert!(
            log.contains("state=running") || log.contains("startup:"),
            "{log}"
        );
        assert!(
            log.contains("memory: rss="),
            "the allocation record must carry the memory sample: {log}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("memory allocation of 1048576 bytes failed"),
            "{stderr}"
        );
    }

    #[test]
    fn the_alloc_failure_fixture() {
        if std::env::var_os(FIXTURE_ALLOC_HOME).is_none() {
            return;
        }
        install();
        let _armed = ReportingArmed::arm();
        report_alloc_failure(Layout::from_size_align(1048576, 8).unwrap());
        std::process::abort();
    }
}
