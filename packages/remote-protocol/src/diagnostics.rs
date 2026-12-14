//! Where the remote stack's own diagnostics go.
//!
//! Both halves of the remote stack report through this module instead of
//! printing directly, because on the machine that serves a remote desktop there
//! is often no terminal to print to.
//!
//! Measured 2026-11-01 on a Windows desktop launched from Explorer: its stderr
//! handle is not writable (`拒绝访问`, os error 5), so every `eprintln!` in these
//! crates panicked instead of printing — `~/.future/app/logs/crash.log` held 699
//! such panics, one exactly 11.1 s after each relay authorization rejection, and
//! none of the reasons the remote desktop stopped were on disk anywhere. A panic
//! in a tokio task also kills that task, which on this path can be the task that
//! would have rebuilt the link.
//!
//! So there are two requirements, and this module is the smallest thing that
//! meets both: a line must never panic for want of a terminal, and it must reach
//! the host's log file, which is what a reader has afterwards. The host installs
//! [`install`] at process preparation; with no sink installed (a unit test, a
//! library user) a line goes to stderr and a failed write is dropped.

use std::fmt::Arguments;
use std::io::Write;
use std::sync::OnceLock;

/// How loud a reported line is.
///
/// Two levels, because that is all the sink needs: a report that says what went
/// wrong and how to fix it has to be distinguishable from the ordinary narration
/// of a link that is retrying, since only the former is worth waking someone for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
}

type Reporter = Box<dyn Fn(Level, &str) + Send + Sync>;

static REPORTER: OnceLock<Reporter> = OnceLock::new();

/// Route this process's remote diagnostics to `reporter`, which receives one
/// line at a time and must not panic.
///
/// The first call wins, so a library that starts before the host prepared the
/// process cannot take the sink away from it, and a second entry point in the
/// same process (a CLI command that also starts a bridge) costs nothing.
/// Answers whether this call installed the sink.
pub fn install(reporter: impl Fn(Level, &str) + Send + Sync + 'static) -> bool {
    REPORTER.set(Box::new(reporter)).is_ok()
}

/// Report one line — without its newline; the sink ends it.
pub fn report_line(level: Level, line: &str) {
    match REPORTER.get() {
        Some(reporter) => reporter(level, line),
        // No sink: write to stderr and drop the failure. `writeln!` answers a
        // `Result`, which is the whole difference from `eprintln!`.
        None => {
            let _ = writeln!(std::io::stderr(), "{line}");
        }
    }
}

/// The `format_args!` form of [`report_line`], for the [`remote_log!`] and
/// [`remote_warn!`] macros.
///
/// [`remote_log!`]: crate::remote_log
/// [`remote_warn!`]: crate::remote_warn
pub fn report(level: Level, args: Arguments<'_>) {
    match REPORTER.get() {
        Some(reporter) => reporter(level, &args.to_string()),
        None => {
            let _ = writeln!(std::io::stderr(), "{args}");
        }
    }
}

/// Print one diagnostic line through the installed reporter.
///
/// A drop-in replacement for `eprintln!` in the remote crates: same arguments,
/// same trailing newline, but a failed terminal write is dropped instead of
/// panicking, and the line also reaches the host log when a sink is installed.
#[macro_export]
macro_rules! remote_log {
    () => {
        $crate::diagnostics::report_line($crate::diagnostics::Level::Info, "")
    };
    ($($arg:tt)*) => {
        $crate::diagnostics::report($crate::diagnostics::Level::Info, format_args!($($arg)*))
    };
}

/// Print one diagnostic line that the reader has to act on.
///
/// Same delivery as [`remote_log!`], a higher level: the host's sink turns this
/// into a `WARN` record, which is what a line saying "this is stuck, here is
/// how to unstick it" has to be. Use it for the moment a retry stops being
/// self-healing, not for the retries on the way there.
#[macro_export]
macro_rules! remote_warn {
    () => {
        $crate::diagnostics::report_line($crate::diagnostics::Level::Warn, "")
    };
    ($($arg:tt)*) => {
        $crate::diagnostics::report($crate::diagnostics::Level::Warn, format_args!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sink is process-wide and installed once; the assertion that matters
    /// for the crash this module exists for is that a report reaches it.
    #[test]
    fn a_report_reaches_the_installed_sink_and_keeps_him() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = seen.clone();
        let installed =
            install(move |level, line| sink.lock().unwrap().push((level, line.to_string())));
        // Another test in this binary may have installed first; a second
        // install must never replace the one already in place.
        assert!(
            !install(|_, _| {}),
            "a second install must not replace the sink"
        );
        if installed {
            crate::remote_log!("remote: fixture {}", 7);
            crate::remote_warn!("remote: warning");
            crate::diagnostics::report_line(Level::Info, "remote: bare line");
            assert_eq!(
                seen.lock().unwrap().as_slice(),
                [
                    (Level::Info, "remote: fixture 7".to_string()),
                    (Level::Warn, "remote: warning".to_string()),
                    (Level::Info, "remote: bare line".to_string()),
                ],
                "every report must reach the sink verbatim, newline added by the writer"
            );
        }
    }
}
