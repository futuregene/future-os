//! The "no sink installed" arm of [`future_remote_protocol::diagnostics`].
//!
//! This module exists because a remote host's stderr handle is often unwritable
//! (measured 2026-11-01: 699 panics in `crash.log`), so a line with no sink must
//! fall back to stderr and drop a failed write instead of panicking.
//!
//! It is a test binary of its own on purpose: the sink is a process-global
//! `OnceLock`, and the library's own test module installs one. After that
//! install, nothing else in that process can re-enter the fallback arm, so the
//! arm can only be measured from a process in which no sink was ever installed.

use future_remote_protocol::diagnostics;

#[test]
fn reporting_without_a_sink_never_panics_and_does_not_install_one() {
    // Both entry points must survive having no sink: the plain one and the
    // `format_args!` ones behind `remote_log!` / `remote_warn!`.
    diagnostics::report_line(diagnostics::Level::Info, "remote: no sink, bare line");
    future_remote_protocol::remote_log!("remote: no sink, formatted {}", 7);
    future_remote_protocol::remote_warn!("remote: no sink, warning {}", 8);

    // Neither call may install a sink as a side effect: if some reporting path
    // quietly claimed the `OnceLock`, the host's real sink (which the host
    // installs at process preparation) could never take over, and every
    // diagnostic after this point would go to a stderr nobody can read. The
    // first genuine install therefore has to answer `true`.
    assert!(
        diagnostics::install(|_, _| {}),
        "reporting without a sink must not have installed one; \
         install() answering false means a sink existed before this point"
    );
}
