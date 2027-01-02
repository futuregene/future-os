//! Terminal writes that may fail without taking the process with them.
//!
//! `eprintln!` and its relatives are not best effort. They render into
//! `std::io::stdio::print_to`, which panics with `failed printing to stderr`
//! the moment the write returns an error — the caller has no `Result` to check,
//! so a diagnostic becomes a crash. On a long-lived host that error is not
//! hypothetical: a Desktop started from a terminal inherits that terminal's pty
//! as fds 0/1/2, and when the terminal goes away the kernel revokes the pty
//! slave, after which every write to it answers `EIO`.
//!
//! Measured 2026-10-28 in `app/logs/crash.log` (one Desktop process, pid 69180,
//! which `lsof` showed holding `/dev/ttys002` as fds 0/1/2):
//!
//! * 171 records of `failed printing to stderr: Input/output error (os error 5)`
//!   at `std/src/io/stdio.rs:1165`, between 2026-10-27T07:22Z (the moment the
//!   pty went away) and 2026-10-28T01:16Z. Each ended the task that emitted it —
//!   an Agent run, an observer, a reconcile pass — which is what a session
//!   dying mid-tool looks like from the outside;
//! * 3 records of a poisoned `AgentHost` state lock (`agent_host.rs`), because
//!   one of those panics happened while the lock was held. The last of them, on
//!   the main thread at 2026-10-28T01:27Z, is the one that ended the process.
//!
//! So a write to a terminal nobody is reading can take a run, and eventually the
//! launch, down with it. The macros below are the ones every long-lived write in
//! this tree uses instead, and they differ in exactly one way: a failed write is
//! dropped. Call sites spell the path — `console::eprintln!(...)` with
//! `use crate::console;` — rather than importing the macro under its familiar
//! name: a macro imported by name is *ambiguous* with `std`'s prelude macro
//! wherever a child module glob-imports it (`use super::*` in every test module,
//! E0659), and a path invocation cannot be.
//!
//! What could not be written to the terminal still reaches the host log through
//! [`crate::logfile`], which is where a launch with no terminal has its
//! diagnostics read from anyway. Deliberately not a retry loop: a terminal that
//! has gone away does not come back, so the first failure is reported once (so
//! the next investigation knows why output stopped) and every write after it
//! stays silent.

use std::fmt::Arguments;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

/// Whether the one-line note for an unusable stderr has already been written.
static STDERR_LOST: AtomicBool = AtomicBool::new(false);
/// The same for stdout.
static STDOUT_LOST: AtomicBool = AtomicBool::new(false);

/// Write to stderr, dropping a failed write.
pub fn write_err(args: Arguments<'_>) {
    write_via(std::io::stderr(), &STDERR_LOST, "stderr", args);
}

/// Write to stdout, dropping a failed write.
pub fn write_out(args: Arguments<'_>) {
    write_via(std::io::stdout(), &STDOUT_LOST, "stdout", args);
}

/// The write-or-degrade policy, over any writer.
///
/// A failed write is not the end of the program: the text goes to the host log
/// (the copy a later investigation reads anyway), one line records that output is
/// unusable, and a write that fails there too is dropped. That order matters and
/// each step is why the previous one can fail — the terminal may be gone, the log
/// may not be open yet, and after that there is nowhere left to put it. Silence is
/// the correct last resort: a diagnostic is never worth a dead task.
///
/// Split out so a writer that always fails can drive it: this is the panic
/// `eprintln!` produces (it unwraps the same `Result` this function inspects), and
/// the caller must keep working after it — measured 2026-11-01, one unwritable
/// stream ended an Agent worker 1.4 s into a launch and the app then retried for
/// thirteen hours.
fn write_via<W: Write>(mut writer: W, reported: &AtomicBool, stream: &str, args: Arguments<'_>) {
    let text = args.to_string();
    if let Err(error) = writer.write_fmt(format_args!("{text}")) {
        degrade(reported, stream, &error, &text);
    }
}

/// Put a line the terminal refused into the host log, then note the loss once.
fn degrade(reported: &AtomicBool, stream: &str, error: &std::io::Error, text: &str) {
    if let Some(mirror) = crate::logfile::get() {
        mirror.write_stripped(text);
    }
    // Not `write_err` again: this runs from inside a failed `write_err`.
    note_once(reported, stream, error);
}

/// Write one *line* to stderr: `args`, then the newline that ends it.
///
/// The line-shaped macros have to write their own newline, because nothing
/// downstream will. A reader that consumes this output by line —
/// `BufReader::lines`, which is every log tail and every test that watches a
/// launch start — holds an unterminated tail back until the *next* write
/// supplies a delimiter, and if the process then goes quiet the text is never
/// delivered at all. Measured 2026-10-28: `future host` on a signed-out machine
/// wrote `Not signed in to FutureOS` and `Remote: Stopped` without their
/// newlines, so `cli/tests/headless_cli.rs` blocked on both for its whole 300 s
/// budget with the text sitting in the pipe, and every diagnostic that followed
/// was glued onto the previous line.
pub fn write_err_line(args: Arguments<'_>) {
    let written = {
        let mut stderr = std::io::stderr().lock();
        write_line(&mut stderr, args)
    };
    // The lock is released first: the note goes through tracing, which writes to
    // this same stream.
    if let Err(error) = written {
        note_once(&STDERR_LOST, "stderr", &error);
    }
}

/// The stdout half of [`write_err_line`].
pub fn write_out_line(args: Arguments<'_>) {
    let written = {
        let mut stdout = std::io::stdout().lock();
        write_line(&mut stdout, args)
    };
    if let Err(error) = written {
        note_once(&STDOUT_LOST, "stdout", &error);
    }
}

/// Write `args` and then `\n`, holding `writer`'s lock across both so another
/// thread's line cannot land between them and a full pipe blocks a whole line
/// rather than half of one.
fn write_line<W: Write>(writer: &mut W, args: Arguments<'_>) -> std::io::Result<()> {
    writer.write_fmt(args)?;
    writer.write_all(b"\n")
}

/// Say once that a stream is gone, then never again.
///
/// The note goes through tracing, so it lands in the host log and not only on
/// the terminal that just failed; the console layer's own write to that
/// terminal is already tolerant of the error.
fn note_once(reported: &AtomicBool, stream: &str, error: &std::io::Error) {
    if !reported.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            stream,
            error = %error,
            "terminal stream is unusable; further terminal output is dropped"
        );
    }
}

// The macros carry a distinct name at the crate root (`#[macro_export]`
// demands it; a plain `macro_rules!` item cannot be `pub use`d) and are
// re-exported here under the familiar one, so the call site is
// `console::eprintln!` after `use crate::console;`.
//
// The distinct exported names have a second use: `grep -rn "console_eprintln"`
// and `grep -rn "eprintln!"` tell the tolerant writes from the remaining
// standard ones without depending on any of the local names.

/// `eprintln!` that cannot panic on a failed write, and that ends its line the
/// way `eprintln!` does (see [`write_err_line`]).
#[macro_export]
macro_rules! console_eprintln {
    () => {
        $crate::console::write_err_line(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::console::write_err_line(format_args!($($arg)*))
    };
}

/// `eprint!` that cannot panic on a failed write.
#[macro_export]
macro_rules! console_eprint {
    ($($arg:tt)*) => {
        $crate::console::write_err(format_args!($($arg)*))
    };
}

/// `println!` that cannot panic on a failed write.
#[macro_export]
macro_rules! console_println {
    () => {
        $crate::console::write_out_line(format_args!(""))
    };
    ($($arg:tt)*) => {
        $crate::console::write_out_line(format_args!($($arg)*))
    };
}

/// `print!` that cannot panic on a failed write.
#[macro_export]
macro_rules! console_print {
    ($($arg:tt)*) => {
        $crate::console::write_out(format_args!($($arg)*))
    };
}

pub use crate::console_eprint as eprint;
pub use crate::console_eprintln as eprintln;
pub use crate::console_print as print;
pub use crate::console_println as println;

/// How large the redirected stream file may grow before it is rotated.
///
/// The startup rotation only moves aside an oversized file left by an earlier
/// launch; a long-lived host appends to the same file for days, so the live
/// file is rotated at this threshold while the launch runs as well. One
/// rotated copy (`desktop.stdio.1.log`) is kept beside it.
const STDIO_LOG_LIMIT: u64 = 4 * 1024 * 1024;

/// How often the long-lived stream-log rotator checks the live file size.
///
/// One metadata check a second costs nothing measurable, and bounds the
/// overshoot between checks to about a second of output (a few KiB).
const STDIO_LOG_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// Give a launch that has no terminal somewhere to write, by pointing this
/// process's standard handles at `path`.
///
/// Windows only, and only for the streams that have no destination of their
/// own: a GUI launch (Explorer, an installer's "run now", an auto-start entry)
/// starts with no standard handles at all, and there [`std::eprintln!`] does
/// not merely lose the line: `std::io::stdio::print_to` panics on the failed
/// write, which ends the task that emitted it. Measured 2026-11-01 in
/// `app/logs/crash.log` of one Desktop process: 699 `failed printing to
/// stderr: 拒绝访问 (os error 5)`, one exactly 11.1 s after each relay
/// authorization rejection — so the diagnostics that would have explained a
/// stopped remote desktop never reached a file, and the panic could kill the
/// very task that would have rebuilt the link.
///
/// A stream its caller already pointed somewhere keeps that destination, and
/// that — never "does this process have a console window" — is the decision.
/// `GetConsoleWindow` is null for *every* child started by
/// `Command::output()`, so deciding on it alone moved a test child's stderr
/// into a log file and the parent's pipe never saw the refusal it asserted on:
/// `future host` exited 1 with an empty stderr and
/// `cli/tests/headless_cli.rs` failed on Windows (`Rust Windows test /
/// tui-cli`, 2026-11-01). The same shape is a shell's `2>` and a CI log
/// collector. [`stream_has_a_destination`] carries the three cases.
///
/// After this call the same `eprintln!` appends to `path` instead.
///
/// Must run before the first write to a standard stream: std may cache the
/// handle it found on first use.
///
/// Returns whether the handles were redirected. If opening the log fails,
/// missing streams are still redirected to NUL and that opening error is
/// returned for the host's structured diagnostic.
#[cfg(windows)]
pub fn redirect_windowless_standard_streams(path: &std::path::Path) -> std::io::Result<bool> {
    use std::os::windows::io::{AsRawHandle, IntoRawHandle};
    use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};

    let stderr_missing = !stream_has_a_destination(STD_ERROR_HANDLE);
    let stdout_missing = !stream_has_a_destination(STD_OUTPUT_HANDLE);
    rotate_or_redirect_stdio_log(path, stderr_missing, stdout_missing, || {
        let opened = (|| {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            rotate_stdio_log(path);
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        })();
        let (file, log_error) = match opened {
            Ok(file) => (file, None),
            // Full/read-only data directories must not turn a third-party
            // diagnostic into a panic. Keep structured logging independent and
            // report the failed file destination after its subscriber is installed.
            Err(error) => (
                std::fs::OpenOptions::new().write(true).open("NUL")?,
                Some(error),
            ),
        };
        let handle = file.as_raw_handle();
        let mut installed = false;
        let mut install_error = None;
        for (missing, stream) in [
            (stderr_missing, STD_ERROR_HANDLE),
            (stdout_missing, STD_OUTPUT_HANDLE),
        ] {
            if missing {
                if unsafe { SetStdHandle(stream, handle) } == 0 {
                    install_error = Some(std::io::Error::last_os_error());
                } else {
                    installed = true;
                }
            }
        }
        if installed {
            // Standard handles remain valid for the process lifetime, including
            // when only one of the two SetStdHandle calls succeeded.
            let _ = file.into_raw_handle();
        }
        match install_error.or(log_error) {
            Some(error) => Err(error),
            None => Ok(true),
        }
    })
}

/// Redirect missing streams through `redirect`, then keep an existing stdio
/// log bounded for the rest of the launch.
///
/// Rotation is independent of whether this process had to redirect the
/// streams: a launch script can pre-open the log and hand it to the process
/// (`Start-Process -RedirectStandardError`), so both streams already have a
/// destination and nothing is redirected, yet the file still grows for days.
/// Existence of `path` is what asks for a rotator, so a launch whose caller
/// captured both streams and has no log file creates none. `redirect` runs
/// only when a stream is missing, and is injected so the decision is covered
/// on every platform rather than only behind the Windows handle probe.
fn rotate_or_redirect_stdio_log(
    path: &std::path::Path,
    stderr_missing: bool,
    stdout_missing: bool,
    redirect: impl FnOnce() -> std::io::Result<bool>,
) -> std::io::Result<bool> {
    let result = if stderr_missing || stdout_missing {
        redirect()
    } else {
        Ok(false)
    };
    // Even a failed redirect may have opened the log; and an error here would
    // otherwise skip bounding a log that is already there.
    let _ = ensure_stdio_log_rotator(path);
    result
}

/// Start the live rotator when `path` exists on disk.
///
/// The log may have been created by this launch (a stream was missing) or by
/// its caller before the launch started. A failed spawn leaves the log usable,
/// just without live rotation, so callers ignore the result.
fn ensure_stdio_log_rotator(
    path: &std::path::Path,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    if !path.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "stdio log does not exist",
        ));
    }
    // Rotation has to keep running after startup: the handles stay on the live
    // file, and renaming it at startup alone let the log grow without bound
    // for the whole launch (131 MiB in 46 h measured 2027-01-01).
    spawn_stdio_log_rotator(
        path,
        STDIO_LOG_LIMIT,
        STDIO_LOG_CHECK_INTERVAL,
        std::sync::Arc::new(AtomicBool::new(false)),
    )
}

/// Whether `stream` already writes somewhere its caller chose.
///
/// Three answers, and the distinction the version before 2026-11-01 missed is
/// between the first two:
///
/// * a pipe or a disk file — the caller redirected it, which is writable and
///   deliberate: `Command::output()`, a shell's `>`/`2>`, a CI log collector.
///   Moving it hides the process's output from whoever asked for it;
/// * a character device in front of a console window — a launch from a
///   terminal, watched by the person who started it;
/// * nothing usable — no handle (`NULL`, `INVALID_HANDLE_VALUE`), a handle
///   whose type cannot be determined, a character device with no console
///   window (the `NUL` device a windowed parent hands its children), or a
///   handle of a usable *shape* that nevertheless refuses every write because
///   it was opened without write access. The last one is not hypothetical:
///   measured 2026-11-03 a Desktop launch held such a stderr, was judged to
///   have a destination, and the first `eprintln!` to reach it panicked the
///   task that emitted the line. That is the GUI launch
///   [`redirect_windowless_standard_streams`] exists for, and why the shape is
///   not the whole answer — see [`handle_accepts_a_write`].
#[cfg(windows)]
fn stream_has_a_destination(stream: u32) -> bool {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileType, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE,
    };
    use windows_sys::Win32::System::Console::{GetConsoleWindow, GetStdHandle};

    let handle = unsafe { GetStdHandle(stream) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return false;
    }
    // The shape says where the handle *would* write; a handle of the right
    // shape can still refuse every write, which is why a disk or console
    // destination is probed. Pipe destinations stay authoritative without a
    // probe: they were redirected by the caller, and a zero-length write into a
    // message-mode pipe must not become a message that caller can observe.
    match unsafe { GetFileType(handle) } {
        FILE_TYPE_PIPE => true,
        FILE_TYPE_DISK => handle_accepts_a_write(handle),
        FILE_TYPE_CHAR => {
            !unsafe { GetConsoleWindow() }.is_null() && handle_accepts_a_write(handle)
        }
        // `FILE_TYPE_UNKNOWN`, which is also the answer of a failed call: a
        // handle that cannot be classified is no better than having none.
        _ => false,
    }
}

/// Whether `handle` takes a write at all.
///
/// A zero-length [`WriteFile`] moves nothing into the destination — no console
/// cell, no byte for a pipe's reader, no file content — and returns the same
/// access verdict a real write would. Measured 2026-11-03 with a standalone
/// probe on this machine:
///
/// * a console handle the process may not write: `ERROR_ACCESS_DENIED`
///   (os error 5) for both zero and six bytes;
/// * a `NULL` handle: `ERROR_INVALID_HANDLE` (6) for both;
/// * a writable file or pipe: success for both.
///
/// So one question separates "writes somewhere" from "cannot write anywhere",
/// which `GetFileType` alone does not: a stderr of the right type that refuses
/// every write is worse than no stderr at all, because it silences the redirect
/// and then panics the first task that tries to report anything.
///
/// [`WriteFile`]: windows_sys::Win32::Storage::FileSystem::WriteFile
#[cfg(windows)]
fn handle_accepts_a_write(handle: windows_sys::Win32::Foundation::HANDLE) -> bool {
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    let mut written = 0u32;
    unsafe {
        WriteFile(
            handle,
            std::ptr::null(),
            0,
            &mut written,
            std::ptr::null_mut(),
        ) != 0
    }
}

/// The same decision on platforms whose standard streams are file descriptors:
/// a `/dev/null` or a pipe accepts writes, so there is nothing to repair here and
/// the tolerant macros above are the answer for a terminal that goes away.
#[cfg(not(windows))]
pub fn redirect_windowless_standard_streams(path: &std::path::Path) -> std::io::Result<bool> {
    // Neither stream is missing on this platform, but an existing stdio log is
    // still bounded if one is on disk.
    rotate_or_redirect_stdio_log(path, false, false, || Ok(false))
}

/// Where the rotated copy of the redirected stream log lives:
/// `desktop.stdio.log` becomes `desktop.stdio.1.log`.
fn rotated_stdio_log_path(path: &std::path::Path) -> std::path::PathBuf {
    path.with_extension("1.log")
}

/// Move an oversized stream log left by an earlier launch out of the way.
///
/// Safe only before the live file is opened as a redirected standard handle:
/// once the process holds that handle, a rename does not bound the log (see
/// [`rotate_live_stdio_log`], which runs for the whole launch instead).
#[cfg(any(windows, test))]
fn rotate_stdio_log(path: &std::path::Path) {
    let too_large = std::fs::metadata(path).is_ok_and(|meta| meta.len() > STDIO_LOG_LIMIT);
    if too_large {
        let _ = std::fs::rename(path, rotated_stdio_log_path(path));
    }
}

/// Copy the live redirected stream log into its single rotated copy and
/// truncate the live file in place once it has grown past `limit`.
///
/// Why truncate in place rather than rename: the process's standard handles
/// point at this file, and Windows standard writes resolve `GetStdHandle` per
/// write while already-open handles (including any dependency that kept one,
/// and Unix `O_APPEND` descriptors) stay on the same file. Renaming the live
/// file therefore either fails because a handle is open, or succeeds while the
/// redirected handle keeps appending to the renamed file, leaving a new live
/// file that receives nothing. Truncating through a second read/write handle
/// leaves the standard handles valid *when the writer is in append mode*:
/// `FILE_APPEND_DATA` on Windows and `O_APPEND` on Unix send every later write
/// to the new end of the live file, so the log stays bounded without swapping
/// or reopening a standard handle.
///
/// A writer whose handle is *not* in append mode keeps its own file pointer:
/// `Start-Process -RedirectStandardError` opens the file for the child without
/// `FILE_APPEND_DATA`. Truncating through this second handle does not move the
/// writer's offset, so its next write lands at the old offset and leaves a
/// NUL-filled hole from byte zero; the live file is instantly oversized again
/// and an unguarded rotator would copy that NUL padding over `.1` and truncate
/// again every tick. [`LiveStdioLogRotator`] detects that shape and stops
/// before touching `.1` a second time.
struct LiveStdioLogRotator {
    path: std::path::PathBuf,
    limit: u64,
    /// Length of the live file immediately before the last in-place truncate,
    /// kept until a clean write from offset zero proves the writer is in append
    /// mode. A non-append writer comes back at roughly this length.
    truncated_from: Option<u64>,
    halted: bool,
}

impl LiveStdioLogRotator {
    fn new(path: &std::path::Path, limit: u64) -> Self {
        Self {
            path: path.to_path_buf(),
            limit,
            truncated_from: None,
            halted: false,
        }
    }

    /// Open the live file for reading and truncating.
    ///
    /// Read/write, not append: `set_len` needs write-data access, which an
    /// append handle does not request on Windows, and the copy needs read.
    fn open_live(&self) -> std::io::Result<std::fs::File> {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Share read, write and delete so this succeeds while another
            // process or inherited handle (the launch script's redirected
            // stream, opened with write sharing) still holds the live file. A
            // sharing violation returns an error here and the rotator retries
            // on its next tick.
            const FILE_SHARE_READ: u32 = 0x0000_0001;
            const FILE_SHARE_WRITE: u32 = 0x0000_0002;
            const FILE_SHARE_DELETE: u32 = 0x0000_0004;
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
        }
        options.open(&self.path)
    }

    /// Run one check. Returns `Ok(true)` when this tick rotated.
    fn tick(&mut self) -> std::io::Result<bool> {
        use std::io::{Read, Seek, SeekFrom};

        if self.halted {
            return Ok(false);
        }
        let len = match std::fs::metadata(&self.path) {
            Ok(meta) => meta.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if len == 0 {
            return Ok(false);
        }
        if len <= self.limit {
            // After a truncate, non-NUL bytes at offset zero prove the writer
            // restarted from the beginning (append mode), so it is safe to
            // rotate it again when it grows past the limit.
            if self.truncated_from.is_some() {
                let mut live = self.open_live()?;
                let current = live.metadata()?.len();
                if current > 0 && current <= self.limit {
                    let mut head = [0u8; 1];
                    live.seek(SeekFrom::Start(0))?;
                    live.read_exact(&mut head)?;
                    if head[0] != 0 {
                        self.truncated_from = None;
                    }
                }
            }
            return Ok(false);
        }

        let mut live = self.open_live()?;
        let len = live.metadata()?.len();
        if len <= self.limit {
            return Ok(false);
        }
        let nul_padded = starts_with_nul_padding(&mut live, len)?;
        if let Some(previous) = self.truncated_from {
            // Non-NUL text at byte zero means the writer restarted at offset
            // zero in append mode; a burst that merely happens to match the
            // previous size must not be mistaken for a kept offset.
            let restarted_at_zero = !nul_padded;
            if nul_padded || (!restarted_at_zero && length_is_near(len, previous)) {
                // The writer kept its pre-truncation offset: rotating again
                // would copy NUL padding over `.1` and loop forever. Leave
                // `.1` and the live file alone and report the launch problem
                // once.
                self.halted = true;
                tracing::warn!(
                    path = %self.path.display(),
                    length = len,
                    previous = previous,
                    "stopped rotating redirected stdio log: its writer is not in append mode and keeps writing at its old offset; launch with an append handle (FILE_APPEND_DATA, shared read/write/delete) or let the process open the log itself"
                );
                return Ok(false);
            }
        }

        let backup_path = rotated_stdio_log_path(&self.path);
        let mut backup = std::fs::File::create(&backup_path)?;
        live.seek(SeekFrom::Start(0))?;
        let copied = std::io::copy(&mut (&mut live).take(len), &mut backup)?;
        if copied != len {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "stream log shrank while rotating",
            ));
        }
        backup.flush()?;
        drop(backup);
        live.set_len(0)?;
        self.truncated_from = Some(len);
        Ok(true)
    }
}

/// Whether the live file begins with a NUL byte, which is what a writer
/// resuming at an old positive offset leaves after the file was truncated to
/// zero. Real stdio logs are text and begin with a non-NUL byte.
fn starts_with_nul_padding(live: &mut std::fs::File, len: u64) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    live.seek(SeekFrom::Start(0))?;
    let probe = len.min(64) as usize;
    let mut head = vec![0u8; probe];
    if probe > 0 {
        live.read_exact(&mut head)?;
    }
    Ok(!head.is_empty() && head[0] == 0)
}

/// Whether `len` is close to the length recorded before the last truncate.
///
/// A non-append writer re-extends the truncated file from its unchanged offset,
/// so the size immediately returns to roughly the length just rotated away.
fn length_is_near(len: u64, previous: u64) -> bool {
    let tolerance = (previous / 8).max(64 * 1024);
    len.abs_diff(previous) <= tolerance
}

/// Start the background thread that keeps the redirected stream log bounded
/// for the rest of the launch.
///
/// Split out and stopped through an atomic flag so the same loop is exercised
/// by a test on every platform, not only inside the Windows redirect. The loop
/// also ends by itself once [`LiveStdioLogRotator`] reports that the writer is
/// not in append mode, leaving the last good rotated copy untouched.
fn spawn_stdio_log_rotator(
    path: &std::path::Path,
    limit: u64,
    interval: std::time::Duration,
    stop: std::sync::Arc<AtomicBool>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    let path = path.to_path_buf();
    std::thread::Builder::new()
        .name("stdio-log-rotator".to_owned())
        .spawn(move || {
            let mut rotator = LiveStdioLogRotator::new(&path, limit);
            while !stop.load(Ordering::Relaxed) && !rotator.halted {
                // Best effort: a locked or temporarily unreadable log is
                // retried on the next check and never affects the process.
                let _ = rotator.tick();
                if rotator.halted {
                    break;
                }
                std::thread::sleep(interval);
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};

    /// A writer that accepts exactly one write and then fails.
    struct Broken {
        accepted: usize,
    }

    impl Write for Broken {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.accepted == 0 {
                self.accepted = buf.len();
                Ok(buf.len())
            } else {
                Err(std::io::Error::other("gone"))
            }
        }
        // `Write::flush` has no default body, so a mock must carry one even
        // though `write_line` never flushes: the trait requires it.
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The line writer ends the line it was given, and nothing else.
    #[test]
    fn a_line_ends_with_exactly_one_newline() {
        let mut buf = Vec::new();
        write_line(
            &mut buf,
            format_args!("Remote: {} (Agent {})", "Stopped", "unavailable"),
        )
        .expect("write to a Vec");
        assert_eq!(buf, b"Remote: Stopped (Agent unavailable)\n");

        // An empty line is a newline, not nothing.
        let mut buf = Vec::new();
        write_line(&mut buf, format_args!("")).expect("write to a Vec");
        assert_eq!(buf, b"\n");

        // The newline is part of the same write: a stream that only accepts the
        // text must report the failure rather than look successful.
        let mut broken = Broken { accepted: 0 };
        assert!(write_line(&mut broken, format_args!("text")).is_err());
    }

    /// A writer that refuses must degrade, not panic, and must not end the caller.
    ///
    /// This is the injected failure the policy exists for: the first write is
    /// accepted, the next two fail. The rounds after the failure are the point —
    /// one dead stream used to end the task that wrote to it.
    #[test]
    fn a_failing_stream_degrades_instead_of_panicking() {
        let lost = AtomicBool::new(false);
        let mut broken = Broken { accepted: 0 };
        write_via(&mut broken, &lost, "stderr", format_args!("first\n"));
        assert!(
            !lost.load(Ordering::Relaxed),
            "a working write says nothing"
        );
        write_via(&mut broken, &lost, "stderr", format_args!("second\n"));
        assert!(
            lost.load(Ordering::Relaxed),
            "the degradation is recorded, not silent"
        );
        write_via(&mut broken, &lost, "stderr", format_args!("third\n"));
        // The tolerant macros land on the same path.
        write_err(format_args!("console path\n"));
        // A writer that works is unaffected: the policy only reacts to errors.
        let mut buffer = Vec::new();
        let healthy = AtomicBool::new(false);
        write_via(&mut buffer, &healthy, "stderr", format_args!("kept\n"));
        assert_eq!(buffer, b"kept\n");
        assert!(!healthy.load(Ordering::Relaxed));
    }

    /// Environment naming the child half of [`a_console_line_arrives_whole`].
    const FIXTURE_LINE: &str = "FUTURE_CONSOLE_LINE_FIXTURE";

    /// A line written by the macro reaches a pipe reader that reads *lines*.
    ///
    /// This is the regression: `console::eprintln!` wrote its text and no
    /// newline, so `BufReader::lines` on the other end of the pipe held the
    /// whole line back waiting for a delimiter that never came — and
    /// `cli/tests/headless_cli.rs` waited 300 s for "Not signed in to
    /// FutureOS" and "Remote: Stopped" while the text sat in the pipe. The
    /// child below writes one line and exits, so nothing after it can supply
    /// the missing newline: it fails before the fix and passes after it.
    #[test]
    fn a_console_line_arrives_whole() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "console::tests::the_line_fixture",
                "--test-threads=1",
            ])
            .env(FIXTURE_LINE, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run the line fixture");
        let stderr = child.stderr.take().expect("the fixture's stderr");
        let mut reader = BufReader::new(stderr);
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut seen = String::new();
        let line = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "no line arrived; saw:\n{seen}");
            let mut line = String::new();
            // A blocking read, so the deadline is a budget for the whole loop:
            // the fixture exits, which ends the read even without a newline.
            if reader
                .read_line(&mut line)
                .expect("read the fixture's stderr")
                == 0
            {
                panic!("the fixture's stderr ended without its line; saw:\n{seen}");
            }
            if line.contains("console-line-fixture") {
                break line;
            }
            seen.push_str(&line);
        };
        let status = child.wait().expect("wait for the fixture");
        assert!(status.success(), "{status}");
        assert_eq!(line, "console-line-fixture 7\n");
    }

    /// The child half of [`a_console_line_arrives_whole`]: one line, then a
    /// clean exit, so no later write can end it.
    #[test]
    fn the_line_fixture() {
        if std::env::var_os(FIXTURE_LINE).is_none() {
            return;
        }
        crate::console::eprintln!("console-line-fixture {}", 7);
        crate::console::println!("a stdout line that is captured and never read");
    }

    /// The redirect target the child half of the windowless test is given.
    #[cfg(windows)]
    const FIXTURE_WINDOWLESS: &str = "FUTURE_CONSOLE_WINDOWLESS_FIXTURE";

    /// A launch with no console gets a stderr that cannot panic.
    ///
    /// `CREATE_NO_WINDOW` is the shape of a GUI launch on this platform: the
    /// child has no console window, and before this redirect every plain
    /// `eprintln!` in it failed its write and panicked the task that emitted it
    /// (699 such panics in one Desktop process, one every time a relay
    /// rejection was reported). After the redirect the same `eprintln!` appends
    /// to a file and the process exits 0.
    ///
    /// Its streams are the `NUL` device rather than the absent handles a real
    /// GUI launch starts with, but they answer the same question the same way —
    /// a character device with no console window in front of it has no
    /// destination — so the child must still be redirected. The counterpart,
    /// a captured stream that must *not* be moved, is
    /// [`a_captured_stream_is_left_where_its_caller_put_it`].
    #[cfg(windows)]
    #[test]
    fn a_windowless_launch_writes_its_standard_streams_to_a_file() {
        use std::os::windows::process::CommandExt;
        /// `CREATE_NO_WINDOW`: start the child without a console window.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stdio.log");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "console::tests::the_windowless_fixture",
                "--test-threads=1",
                // The harness captures a test's output by default and drops it
                // for a passing test, which would hide exactly the writes this
                // test is about.
                "--nocapture",
            ])
            .env(FIXTURE_WINDOWLESS, &path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .expect("run the windowless fixture");
        let written = std::fs::read_to_string(&path).unwrap_or_default();
        let head: String = written.chars().take(160).collect();
        assert!(
            status.success(),
            "status={status:?} bytes={} head={head:?}",
            written.len()
        );
        assert!(
            written.contains("windowless-fixture on a redirected stderr"),
            "{written}"
        );
        assert!(
            written.contains("windowless-fixture on a redirected stdout"),
            "one file carries both streams: {written}"
        );
    }

    /// The child half of [`a_windowless_launch_writes_its_standard_streams_to_a_file`]:
    /// redirect, then write through the macros that used to panic here.
    #[cfg(windows)]
    #[test]
    fn the_windowless_fixture() {
        let Some(path) = std::env::var_os(FIXTURE_WINDOWLESS) else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        let redirected = redirect_windowless_standard_streams(&path).expect("redirect the streams");
        assert!(redirected, "a launch with no console must be redirected");
        // Deliberately the standard macros: they panic on a failed write, which
        // is the failure under test. Spelled `::std::` because this module's own
        // tolerant macros are in scope through `use super::*`.
        ::std::eprintln!("windowless-fixture on a redirected stderr");
        ::std::println!("windowless-fixture on a redirected stdout");
    }

    /// The redirect target the child half of the captured-stream test is given.
    #[cfg(windows)]
    const FIXTURE_CAPTURED: &str = "FUTURE_CONSOLE_CAPTURED_FIXTURE";

    /// A stream its caller captured stays captured.
    ///
    /// This is the `Rust Windows test / tui-cli` failure of 2026-11-01.
    /// `Command::output()` hands a child pipes and no console window, and
    /// deciding the redirect on "no console window" alone pointed that child's
    /// stderr at a log file — so `future host`'s "Desktop is already running"
    /// refusal exited 1 with a completely empty stderr and
    /// `cli/tests/headless_cli.rs` asserted against nothing. The child below is
    /// exactly that shape, and the assertions are that the line comes back
    /// through the pipe and that no log file is created for it.
    #[cfg(windows)]
    #[test]
    fn a_captured_stream_is_left_where_its_caller_put_it() {
        use std::io::Read;
        use std::os::windows::process::CommandExt;
        /// `CREATE_NO_WINDOW`: the console-free shape of the failing child.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stdio.log");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "console::tests::the_captured_fixture",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(FIXTURE_CAPTURED, &path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("run the captured fixture");
        // Both pipes are drained, so the child can never block on a full one.
        let mut stdout = child.stdout.take().expect("the fixture's stdout");
        let drained = std::thread::spawn(move || {
            let mut sink = Vec::new();
            stdout.read_to_end(&mut sink).expect("drain stdout");
        });
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .expect("the fixture's stderr")
            .read_to_string(&mut stderr)
            .expect("read the fixture's stderr");
        drained.join().expect("join the stdout drain");
        let status = child.wait().expect("wait for the fixture");
        assert!(status.success(), "status={status:?} stderr={stderr:?}");
        assert!(
            stderr.contains("the caller still sees this line"),
            "the caller's pipe must receive the line: {stderr:?}"
        );
        assert!(
            !path.exists(),
            "a launch whose caller captured both streams needs no file: {}",
            path.display()
        );
    }

    /// The child half of [`a_captured_stream_is_left_where_its_caller_put_it`]:
    /// both streams belong to a parent that reads them.
    #[cfg(windows)]
    #[test]
    fn the_captured_fixture() {
        let Some(path) = std::env::var_os(FIXTURE_CAPTURED) else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        let redirected = redirect_windowless_standard_streams(&path).expect("inspect the streams");
        assert!(!redirected, "a captured stream must keep its destination");
        ::std::eprintln!("the caller still sees this line");
    }

    /// An unwritable log directory must still give dependencies a safe stderr.
    #[cfg(windows)]
    #[test]
    fn a_windowless_launch_with_no_log_directory_falls_back_to_nul() {
        use std::os::windows::process::CommandExt;
        let directory = tempfile::tempdir().unwrap();
        let blocked = directory.path().join("not-a-directory");
        std::fs::write(&blocked, "file").unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "console::tests::the_failed_log_fixture",
                "--nocapture",
            ])
            .env("FUTURE_FAILED_STDIO_LOG_FIXTURE", blocked.join("stdio.log"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .unwrap();
        assert!(status.success(), "{status:?}");
    }

    #[cfg(windows)]
    #[test]
    fn the_failed_log_fixture() {
        let Some(path) = std::env::var_os("FUTURE_FAILED_STDIO_LOG_FIXTURE") else {
            return;
        };
        assert!(redirect_windowless_standard_streams(std::path::Path::new(&path)).is_err());
        // Deliberately std macros: a failed log open cannot make these panic.
        ::std::eprintln!("stderr survives a failed log open");
        ::std::println!("stdout survives a failed log open");
    }

    #[cfg(windows)]
    #[test]
    fn a_read_only_standard_file_is_repaired_without_a_console() {
        use std::os::windows::process::CommandExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stdio.log");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "console::tests::the_read_only_stream_fixture",
                "--nocapture",
            ])
            .env("FUTURE_READ_ONLY_STREAM_FIXTURE", &path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .unwrap();
        assert!(status.success(), "{status:?}");
        assert!(std::fs::read_to_string(path)
            .unwrap()
            .contains("repaired read-only stderr"));
    }

    #[cfg(windows)]
    #[test]
    fn the_read_only_stream_fixture() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};
        let Some(path) = std::env::var_os("FUTURE_READ_ONLY_STREAM_FIXTURE") else {
            return;
        };
        let path = std::path::PathBuf::from(path);
        let input = path.with_extension("input");
        std::fs::write(&input, "read-only destination").unwrap();
        let file = std::fs::File::open(input).unwrap();
        assert_ne!(
            unsafe { SetStdHandle(STD_ERROR_HANDLE, file.as_raw_handle()) },
            0
        );
        assert!(redirect_windowless_standard_streams(&path).unwrap());
        ::std::eprintln!("repaired read-only stderr");
    }

    /// Counts the bytes a `tracing` subscriber writes, so a test can tell "the
    /// note was logged" from "nothing was logged" — a sink drains both.
    #[derive(Clone, Default)]
    struct Written(std::sync::Arc<std::sync::atomic::AtomicUsize>);

    impl Write for Written {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.fetch_add(bytes.len(), Ordering::SeqCst);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Written {
        fn bytes(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// A stream that is gone is reported **once**, not once per failed write.
    ///
    /// The gate is the whole point of `note_once`: a process whose terminal has
    /// gone away keeps writing to it (every diagnostic, every log line), and an
    /// unguarded note would put one warning per write into the host log. So the
    /// assertion is not "a warning was logged" but "the second failure logs
    /// nothing while the first one does" — a gate that never closes passes the
    /// weaker form and fails this one.
    #[test]
    fn an_unusable_stream_is_reported_once() {
        let written = Written::default();
        let sink = written.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || sink.clone())
            .with_max_level(tracing::Level::TRACE)
            .finish();
        // Per-thread default, so the other tests in this binary keep their own.
        let _subscriber = tracing::subscriber::set_default(subscriber);
        static REPORTED: AtomicBool = AtomicBool::new(false);
        let error = std::io::Error::other("the terminal went away");

        note_once(&REPORTED, "stdout", &error);
        let after_first = written.bytes();
        note_once(&REPORTED, "stdout", &error);
        let after_second = written.bytes();

        // Each condition is hoisted to a short binding: a multi-line `assert!`
        // builds its message on its own lines, which then only evaluate when
        // the assertion fails.
        let gate_closed = REPORTED.load(Ordering::Relaxed);
        assert!(gate_closed, "the gate closes on the first failure");
        assert!(after_first > 0, "the first failure is logged");
        assert_eq!(after_second, after_first, "the second failure is silent");

        // A different stream has its own gate, so it is still reportable.
        static OTHER_STREAM: AtomicBool = AtomicBool::new(false);
        note_once(&OTHER_STREAM, "stderr", &error);
        let after_other = written.bytes();
        assert!(after_other > after_second, "each stream gates separately");
    }

    /// Environment naming the child half of [`a_write_to_a_dead_stream_survives`].
    #[cfg(unix)]
    const FIXTURE_DEAD_STREAM: &str = "FUTURE_CONSOLE_DEAD_STREAM_FIXTURE";

    /// A write to a stream nobody reads is dropped, not fatal.
    ///
    /// This is the contract of the whole module: every `console::*` write
    /// tolerates a failed write, because a launch whose output stopped being
    /// read — a caller that exited, a pipe whose reader closed, the `NUL` device
    /// behind a windowless launch — must not lose the rest of its work to a
    /// panic. The child below replaces **both** of its standard streams with the
    /// write ends of pipes whose read ends are already closed, so every write to
    /// either fails with `EPIPE`; it then makes one call per writer and reports
    /// on a file, which is the only channel left. It exits 0 only by reaching
    /// the end: a panic is caught by the test harness, which reports the failure
    /// instead.
    #[cfg(unix)]
    #[test]
    fn a_write_to_a_dead_stream_survives() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("survived");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "console::tests::the_dead_stream_fixture",
                "--test-threads=1",
            ])
            .env(FIXTURE_DEAD_STREAM, &marker)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run the dead-stream fixture");
        let written = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(status.success(), "status={status:?} marker={written:?}");
        assert!(
            written.contains("survived-a-dead-stream"),
            "the process kept running past the failed writes: {written:?}"
        );
        assert!(
            written.contains("four-writes-returned"),
            "every one of the four writers returned instead of unwinding: {written:?}"
        );
    }

    /// The child half of [`a_write_to_a_dead_stream_survives`]: point the
    /// standard streams at pipes with no reader, write through each of the four
    /// writers, then leave a marker in a file.
    #[cfg(unix)]
    #[test]
    fn the_dead_stream_fixture() {
        let Some(marker) = std::env::var_os(FIXTURE_DEAD_STREAM) else {
            return;
        };
        for stream in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            let mut fds = [0 as libc::c_int; 2];
            // SAFETY: `fds` is a live, correctly sized array; on success both
            // descriptors own a fresh pipe.
            let opened = unsafe { libc::pipe(fds.as_mut_ptr()) };
            let pipe_error = std::io::Error::last_os_error();
            assert_eq!(opened, 0, "create a pipe: {pipe_error}");
            // Close the read end first: with no reader left, a write to the
            // write end fails with `EPIPE` instead of buffering the text.
            // SAFETY: `fds[0]` came from the `pipe` above and is closed once.
            unsafe { libc::close(fds[0]) };
            // SAFETY: `fds[1]` is a live descriptor and `stream` is one of the
            // two standard descriptor numbers, which this process may replace.
            let moved = unsafe { libc::dup2(fds[1], stream) };
            assert_eq!(moved, stream, "move the pipe onto descriptor {stream}");
        }
        crate::console::println!("this line has no reader");
        crate::console::print!("neither does this one");
        crate::console::eprintln!("this one is equally unread");
        crate::console::eprint!("and so is this");
        std::fs::write(&marker, "four-writes-returned survived-a-dead-stream")
            .expect("leave the marker");
        // Leave before the harness writes its own summary to the dead streams.
        std::process::exit(0);
    }

    /// Regression: an existing stdio log is bounded even when both standard
    /// streams already have a destination.
    ///
    /// This is the launch-script shape: `Start-Process -RedirectStandardError`
    /// pre-opens the log and hands it to the process, so nothing needs
    /// redirecting. Before the fix the function returned before starting the
    /// rotator and the file grew to 131 MiB without rotating. The first tick
    /// must move the oversized live content into `.1` and truncate the live
    /// file in place, without renaming or reopening it.
    #[cfg(any(windows, test))]
    #[test]
    fn an_existing_stdio_log_rotates_when_both_streams_already_have_destinations() {
        let directory = tempfile::tempdir().unwrap();
        let live = directory.path().join("desktop.stdio.log");
        let rotated = rotated_stdio_log_path(&live);
        let oversized = vec![b'x'; STDIO_LOG_LIMIT as usize + 1];
        std::fs::write(&live, &oversized).unwrap();

        let redirected = rotate_or_redirect_stdio_log(&live, false, false, || {
            panic!("both streams have a destination; the log must not be reopened")
        })
        .expect("keep the existing stdio log bounded");
        assert!(!redirected, "nothing was redirected");

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let backup_has_previous =
                std::fs::read(&rotated).ok().as_deref() == Some(oversized.as_slice());
            let live_is_empty = std::fs::metadata(&live).is_ok_and(|meta| meta.len() == 0);
            if backup_has_previous && live_is_empty {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the existing stdio log never rotated: live={:?} rotated={:?}",
                std::fs::metadata(&live).map(|meta| meta.len()),
                std::fs::read(&rotated).map(|bytes| bytes.len())
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A launch whose caller captured both streams and has no stdio log on
    /// disk must not create or rotate anything.
    #[cfg(any(windows, test))]
    #[test]
    fn captured_streams_without_a_stdio_log_leave_no_file() {
        let directory = tempfile::tempdir().unwrap();
        let live = directory.path().join("desktop.stdio.log");

        let redirected = rotate_or_redirect_stdio_log(&live, false, false, || {
            panic!("both streams have a destination; nothing is opened")
        })
        .expect("no log to rotate");
        assert!(!redirected);
        assert!(!live.exists(), "a captured launch creates no log file");
    }

    /// A log left oversized by the previous launch moves aside before the new
    /// launch opens its handles, keeping exactly one rotated copy.
    #[cfg(any(windows, test))]
    #[test]
    fn an_oversized_stream_log_from_the_last_launch_is_rotated_before_opening() {
        let directory = tempfile::tempdir().unwrap();
        let live = directory.path().join("desktop.stdio.log");
        let rotated = rotated_stdio_log_path(&live);
        let oversized = vec![b'x'; STDIO_LOG_LIMIT as usize + 1];
        std::fs::write(&live, &oversized).unwrap();
        std::fs::write(&rotated, "older copy").unwrap();

        rotate_stdio_log(&live);

        assert!(!live.exists(), "the oversized live file was moved aside");
        assert_eq!(std::fs::read(&rotated).unwrap(), oversized);

        // A live file still under the limit is left in place for this launch.
        std::fs::write(&live, "small").unwrap();
        rotate_stdio_log(&live);
        assert_eq!(std::fs::read(&live).unwrap(), b"small");
        assert_eq!(std::fs::read(&rotated).unwrap(), oversized);
    }

    /// Regression: a long-lived launch keeps its redirected stream log under
    /// the size limit instead of rotating only once at startup.
    ///
    /// The live file is opened once in append mode, exactly as
    /// `redirect_windowless_standard_streams` leaves the process's standard
    /// handles, and the handle stays open across a rotation. Before the fix the
    /// only rotation ran at startup, so this file grew without bound; a fix
    /// that renamed the live file would leave this append handle writing to the
    /// renamed copy while the new live file stays empty. Writing through the
    /// same handle after the rotation must therefore land in the live file.
    #[cfg(any(windows, test))]
    #[test]
    fn a_live_redirected_log_rotates_while_its_handle_stays_open() {
        let directory = tempfile::tempdir().unwrap();
        let live = directory.path().join("desktop.stdio.log");
        let rotated = rotated_stdio_log_path(&live);
        assert_eq!(rotated, directory.path().join("desktop.stdio.1.log"));

        let limit = 512;
        let mut redirected = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&live)
            .expect("open the live log like a redirected standard stream");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let rotator = spawn_stdio_log_rotator(&live, limit, Duration::from_millis(5), stop.clone())
            .expect("start the stream-log rotator");

        let first = format!("{}{}\n", "a".repeat(limit as usize), "first-tail");
        redirected.write_all(first.as_bytes()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let rotated_content = loop {
            assert!(
                Instant::now() < deadline,
                "the live log never rotated: live={:?} rotated={:?}",
                std::fs::metadata(&live).map(|meta| meta.len()),
                std::fs::read_to_string(&rotated)
            );
            if let Ok(content) = std::fs::read_to_string(&rotated) {
                if content == first
                    && std::fs::metadata(&live).is_ok_and(|meta| meta.len() <= limit)
                {
                    break content;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(rotated_content, first);
        assert_eq!(std::fs::metadata(&live).unwrap().len(), 0);

        let after = "after-rotation on the same handle\n";
        redirected.write_all(after.as_bytes()).unwrap();
        assert_eq!(
            std::fs::read_to_string(&live).unwrap(),
            after,
            "the redirected append handle must write into the live file after rotation"
        );
        assert_eq!(std::fs::read_to_string(&rotated).unwrap(), first);

        stop.store(true, Ordering::Relaxed);
        rotator.join().expect("join the stream-log rotator");
    }

    /// Regression: a writer whose handle is not in append mode must not send
    /// the rotator into a loop that overwrites the rotated copy with NULs.
    ///
    /// This is the `Start-Process -RedirectStandardError` shape: the launch
    /// script opens the log for writing without `FILE_APPEND_DATA` and hands
    /// the child a handle that keeps its own file pointer. Truncating the live
    /// file through a second handle does not move that pointer, so the next
    /// write lands at the old offset, leaving a NUL-filled hole between byte
    /// zero and the new text. Without a guard the next tick sees an oversized
    /// file again, copies the NUL padding over `.1`, truncates, and repeats
    /// every tick. `.1` must keep the real previous log and the live file must
    /// not be truncated a second time.
    #[cfg(any(windows, test))]
    #[test]
    fn a_non_append_writer_does_not_loop_the_rotator_or_overwrite_the_rotated_copy() {
        let directory = tempfile::tempdir().unwrap();
        let live = directory.path().join("desktop.stdio.log");
        let rotated = rotated_stdio_log_path(&live);

        let limit = 512;
        let mut writer = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&live)
            .expect("open the live log like a redirected standard stream");
        let first = format!("{}{}\n", "a".repeat(limit as usize), "first-tail");
        writer.write_all(first.as_bytes()).unwrap();

        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let rotator = spawn_stdio_log_rotator(&live, limit, Duration::from_millis(5), stop.clone())
            .expect("start the stream-log rotator");

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let rotated_has_previous =
                std::fs::read(&rotated).ok().as_deref() == Some(first.as_bytes());
            let live_is_empty = std::fs::metadata(&live).is_ok_and(|meta| meta.len() == 0);
            if rotated_has_previous && live_is_empty {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the live log never rotated: live={:?} rotated={:?}",
                std::fs::metadata(&live).map(|meta| meta.len()),
                std::fs::read(&rotated).map(|bytes| bytes.len())
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        // The writer stays on its old offset across the other handle's truncate.
        let second = "second-chunk-after-rotation\n";
        writer.write_all(second.as_bytes()).unwrap();
        writer.flush().unwrap();
        assert_eq!(
            std::fs::metadata(&live).unwrap().len(),
            (first.len() + second.len()) as u64,
            "the non-append handle wrote back at its pre-truncation offset"
        );
        let bytes = std::fs::read(&live).unwrap();
        assert_eq!(bytes[0], 0, "the live file now begins with NUL padding");
        assert!(bytes.ends_with(second.as_bytes()));

        // Give a looping rotator many ticks to overwrite the rotated copy.
        std::thread::sleep(Duration::from_millis(150));

        assert_eq!(
            std::fs::read(&rotated).unwrap(),
            first.as_bytes(),
            "the rotated copy must keep the real previous log, not be overwritten with NUL padding"
        );
        assert_eq!(
            std::fs::metadata(&live).unwrap().len(),
            (first.len() + second.len()) as u64,
            "the live file must not be truncated again after a non-append writer is detected"
        );

        stop.store(true, Ordering::Relaxed);
        rotator.join().expect("join the stream-log rotator");
    }

    /// The guard against a non-append writer must not stop normal append-mode
    /// rotations that happen to produce a similar file size each time.
    #[cfg(any(windows, test))]
    #[test]
    fn an_append_writer_keeps_rotating_across_similar_sizes() {
        let directory = tempfile::tempdir().unwrap();
        let live = directory.path().join("desktop.stdio.log");
        let rotated = rotated_stdio_log_path(&live);

        let limit = 512;
        let mut writer = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&live)
            .expect("open the live log like a redirected standard stream");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let rotator = spawn_stdio_log_rotator(&live, limit, Duration::from_millis(5), stop.clone())
            .expect("start the stream-log rotator");

        for round in ["first", "second"] {
            let block = format!(
                "{}{}\n",
                round.repeat(limit as usize / round.len() + 1),
                round
            );
            assert!(block.len() as u64 > limit);
            writer.write_all(block.as_bytes()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if std::fs::read_to_string(&rotated).ok().as_deref() == Some(block.as_str())
                    && std::fs::metadata(&live).is_ok_and(|meta| meta.len() == 0)
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the live log never rotated {round}: live={:?} rotated={:?}",
                    std::fs::metadata(&live).map(|meta| meta.len()),
                    std::fs::read(&rotated).map(|bytes| bytes.len())
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        stop.store(true, Ordering::Relaxed);
        rotator.join().expect("join the stream-log rotator");
    }

    /// A platform whose standard streams are file descriptors has nothing to
    /// repair: a `/dev/null` or a pipe accepts writes, so the answer is "not
    /// redirected" and the tolerant writers above are the whole answer. Windows
    /// is the platform that needs the repair, and its test is
    /// [`a_windowless_launch_writes_its_standard_streams_to_a_file`].
    #[cfg(not(windows))]
    #[test]
    fn a_stream_repair_is_not_offered_where_streams_are_descriptors() {
        let path = std::path::Path::new("/nonexistent/future-stdio.log");
        assert!(!redirect_windowless_standard_streams(path).unwrap());
        assert!(!path.exists(), "a refused repair must not create the file");
    }

    /// The write question, asked of handles whose shape says nothing about it.
    ///
    /// Both handles below are disk files, so `GetFileType` calls them both a
    /// destination; only one of them accepts a byte. That difference is the
    /// whole repair: a stream of the right shape that refuses every write is
    /// the launch that kept its unusable stderr and panicked on the first line
    /// it tried to report (2026-11-03, `failed printing to stderr: 拒绝访问`).
    #[cfg(windows)]
    #[test]
    fn a_handle_that_refuses_a_write_is_not_a_destination() {
        use std::os::windows::io::AsRawHandle;

        let dir = std::env::temp_dir().join(format!("future-console-write-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        let path = dir.join("stream.log");
        std::fs::write(&path, b"seed").expect("seed the file");

        let read_only = std::fs::File::open(&path).expect("open for reading");
        assert!(
            !handle_accepts_a_write(read_only.as_raw_handle()),
            "a read-only handle takes no write, so it is not a destination"
        );

        let writable = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open for appending");
        assert!(
            handle_accepts_a_write(writable.as_raw_handle()),
            "an append handle takes a write"
        );

        drop(read_only);
        drop(writable);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
