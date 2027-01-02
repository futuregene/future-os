//! Test-only helpers for env-mutating tests.
//!
//! Cargo runs tests in threads within one process, and process environment
//! variables (HOME / PATH / FUTURE_AGENT_GRPC_ADDR) are global. Every test
//! that reads or writes them must hold the single shared [`ENV_LOCK`] so
//! they never race each other (e.g. `future doctor` tests repointing PATH
//! while `which` tests look up `sh`).

/// How many file descriptors this test binary is allowed to hold.
///
/// `cargo test` runs a binary's tests in threads of **one process**, and this
/// suite's socket tests each hold a listener plus a connection per unary call
/// (a gRPC client opens a fresh one). At the default parallelism of a 32-core
/// machine that peak is a few hundred descriptors, while macOS's soft limit is
/// **256** unless the calling shell raised it — so the whole suite is decided
/// by a shell setting nobody wrote down.
///
/// Measured 2026-11-01, `--test-threads` at the default 32, on a shell whose
/// `ulimit -n` was 256: 1439 of 1447 tests passed and the rest panicked with
/// `Too many open files` while *building a tokio runtime* or opening an app
/// database — never in an assertion. With `ulimit -n 8192` the same tree passed
/// 3 of 3. That is the descriptor cliff, not a race.
///
/// So the suite raises its own budget instead of asking the caller for one.
/// The raise is bounded by the hard limit, only ever upward, and idempotent, so
/// it composes with any test that lowers the limit on purpose to force
/// `EMFILE` (the agent's sandbox helper does): those restore what they found,
/// and the next call here raises again if what they found was the old ceiling.
///
/// `tui::test_env::ensure_fd_headroom` is the same helper for the same reason.
#[cfg(unix)]
pub fn ensure_fd_headroom() {
    // No `Once`: a test may lower the limit and restore it, so a one-shot guard
    // would fire into that window and never fire again.
    const WANT: libc::rlim_t = 4096;
    let mut limits = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls pass a valid `rlimit` for `RLIMIT_NOFILE`; a failure
    // only means "keep the current budget", and the ceiling is never lowered.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits) == 0 && limits.rlim_cur < WANT {
            let raised = libc::rlimit {
                rlim_cur: WANT.min(limits.rlim_max),
                rlim_max: limits.rlim_max,
            };
            let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &raised);
        }
    }
}

/// Windows has no `RLIMIT_NOFILE`: a process is limited by its handle table,
/// not by a number a test can raise, so there is nothing to do here.
#[cfg(not(unix))]
pub fn ensure_fd_headroom() {}

/// The one lock every env-sensitive test acquires. `tokio::sync::Mutex` is
/// used so the guard can be held across `.await` points inside `#[tokio::test]`
/// bodies without tripping `clippy::await_holding_lock`; it also never
/// poisons (a panicking test can't break every later test).
pub static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Acquire [`ENV_LOCK`] for the duration of a test body.
pub struct EnvironmentGuard {
    // Release Host first, then the CLI async lock (reverse acquisition order).
    _host: std::sync::MutexGuard<'static, ()>,
    _cli: tokio::sync::MutexGuard<'static, ()>,
}

pub async fn lock_env() -> EnvironmentGuard {
    // Every env-sensitive test passes through here, so it is also where the
    // suite lifts its own descriptor ceiling before anything opens a socket.
    ensure_fd_headroom();
    let cli = ENV_LOCK.lock().await;
    // Shared Host/entry tests use this same process environment after migration.
    let host = future_host::TEST_HOME_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    EnvironmentGuard {
        _host: host,
        _cli: cli,
    }
}

/// Save/restore a set of env vars around a test body.
pub struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    home: Option<tempfile::TempDir>,
}

impl EnvGuard {
    /// Point `vars` at fresh throwaway values; originals restored on drop.
    ///
    /// Redirecting `HOME` also redirects the FutureOS root (`FUTURE_HOME`) into
    /// `<that home>/.future`, unless the caller names `FUTURE_HOME` itself.
    /// Without that, an ambient override — a developer whose shell exports
    /// `FUTURE_HOME`, or a second isolated instance — stays in charge while the
    /// test believes it isolated everything: `future_home()` keeps resolving to
    /// the ambient root, so the app database, workspaces and task store a test
    /// just redirected land outside its temp dir, and the local endpoint is the
    /// running Agent's. `<home>/.future` is what a `HOME`-only resolution already
    /// produced, so no path assertion changes — only the ambient value stops
    /// winning.
    pub fn set(vars: &[(&'static str, std::ffi::OsString)]) -> Self {
        let mut saved: Vec<(&'static str, Option<std::ffi::OsString>)> = vars
            .iter()
            .map(|(k, _)| (*k, std::env::var_os(k)))
            .collect();
        let names_future_home = vars.iter().any(|(k, _)| *k == "FUTURE_HOME");
        let redirected_home = vars
            .iter()
            .find(|(k, _)| *k == "HOME")
            .map(|(_, v)| std::path::PathBuf::from(v));
        for (k, v) in vars {
            std::env::set_var(k, v);
        }
        if let (Some(home), false) = (redirected_home, names_future_home) {
            saved.push(("FUTURE_HOME", std::env::var_os("FUTURE_HOME")));
            std::env::set_var("FUTURE_HOME", home.join(".future"));
        }
        EnvGuard { saved, home: None }
    }

    /// Own a fresh home until restoration, with the FutureOS root redirected
    /// into it as well.
    ///
    /// The root has to move with the home, not merely be forgotten: dropping
    /// `FUTURE_HOME` still lands the *files* under `<temp>/.future`, but the
    /// local endpoint is named from the override alone
    /// (`future_home_override()` → the untagged default socket/pipe), so a test
    /// that removed it talked to the developer's running Agent while its files
    /// sat in a temp dir. Pointing the override at `<temp>/.future` keeps the
    /// file paths identical and moves the endpoint with them.
    pub fn temp_home() -> Self {
        Self::set(&[]).with_temp_home()
    }

    pub fn with_temp_home(mut self) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        for key in ["HOME", "USERPROFILE", "FUTURE_HOME"] {
            self.saved.push((key, std::env::var_os(key)));
        }
        std::env::set_var("HOME", dir.path());
        std::env::set_var("USERPROFILE", dir.path());
        // `<temp>/.future` is what `FUTURE_HOME` absent + `<temp>` as HOME
        // already resolved to, so every file assertion is unchanged; the
        // difference is that the endpoint is now this instance's own.
        std::env::set_var("FUTURE_HOME", dir.path().join(".future"));
        self.home = Some(dir);
        self
    }

    /// Remove `vars` for the duration of the guard; originals restored on drop.
    pub fn remove(vars: &[&'static str]) -> Self {
        let saved = vars.iter().map(|k| (*k, std::env::var_os(k))).collect();
        for k in vars {
            std::env::remove_var(k);
        }
        EnvGuard { saved, home: None }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        if self.home.is_some() {
            future_host::auth_store::test_support::cleanup_host();
        }
        for (key, value) in self.saved.iter().rev() {
            match value {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// Bounded poll: `cond` every 25 ms, up to ~2 s. Returns the final cond.
/// The exhaustion path is covered by `wait_for_exhaustion_returns_false`.
pub async fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
    for _ in 0..80 {
        if cond() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    false
}

/// A free TCP port that no other `bind("127.0.0.1:0")` in this process (or on
/// this machine) can be handed while the test uses it, and that no other test
/// process is handed by this allocator either.
///
/// The `free_port()` idiom — bind `:0`, read the port, drop the listener — only
/// proves the port was free at that instant. Every other `:0` bind in the test
/// binary draws from the same ephemeral pool: CDP fixtures and the 50-port
/// exhaustion reservation do. One of them can be handed the port between the
/// probe and its use, and then the test talks to a stranger. That is what
/// reddened CI (`start_stops_polling_when_the_probe_budget_runs_out` took the
/// already-running branch and died on `No sessionId in createSession response:
/// {}`, i.e. a mock with a `/status` route and no `/session` route answered
/// instead of silence) and it reproduces here as `port_in_use_probe` failing on
/// `!port_in_use(free)`.
///
/// The kernel never assigns a `:0` bind a port below its ephemeral range —
/// `net.inet.ip.portrange.first` = 49152 on macOS, `ip_local_port_range` starts
/// at 32768 on Linux, the dynamic range starts at 49152 on Windows — so a port
/// from [`RESERVED_PORT_BAND`] is only ever taken by an explicit bind.
///
/// This function hands out a port from [`RESERVED_PORT_ONLY_BAND`], which
/// [`reserved_listener`] never draws from. The two bands must stay disjoint
/// because a port handed out here is released immediately (the caller binds it
/// later).
///
/// The hand-out is therefore a *claim*, not just a probe. CI runs this suite
/// under `cargo nextest`, which runs every test in its own process: a
/// process-local cursor only spreads concurrent starts, it cannot keep two live
/// processes apart. That is how CI reddened on Windows (2027-01-02, job `Rust
/// Windows test / tui-cli`, run 53229472503): `launch_then_become_reachable`
/// was handed 30552 for its mock, and `resolve_port_free_occupied_and_exhausted`
/// (its own process) was handed 30552 too, so its probes met the other test's
/// mock: `port_in_use`'s bare connect+close was recorded as two empty requests
/// (`["", "", "GET /status …", "POST /session …"]`) and `resolve_port(free)`
/// returned `free + 1` because the mock appeared between its `endpoint_reachable`
/// and `port_in_use` checks.
///
/// So a port is owned for the life of the process that receives it: the owner
/// holds an exclusive advisory lock on that port's claim file in a shared temp
/// directory from the moment it hands the port out. A second process asking for
/// a port sees the lock as contended and walks on, and the owner keeps the lock
/// file handle in the allocator's claim list so the port is never handed out
/// again while it lives. The lock is dropped by the OS when the process exits (a crashed
/// test cannot leak a port); the empty file can stay, because ownership is the
/// lock and not the file's existence. A port whose claim is free is still
/// required to bind cleanly right now — a listener this allocator does not
/// coordinate with (a stray process, a reserved port range) makes it walk on.
pub fn reserved_port() -> i64 {
    use std::sync::{Mutex, OnceLock};
    static NEXT: OnceLock<Mutex<u16>> = OnceLock::new();
    static CLAIMED_PORTS: OnceLock<Mutex<Vec<std::fs::File>>> = OnceLock::new();
    let claimed = CLAIMED_PORTS.get_or_init(|| Mutex::new(Vec::new()));
    let mut next = reserved_cursor(&NEXT, RESERVED_PORT_ONLY_BAND);
    for _ in 0..(RESERVED_PORT_ONLY_BAND.1 - RESERVED_PORT_ONLY_BAND.0) {
        let candidate = take_candidate(&mut next, RESERVED_PORT_ONLY_BAND);
        // Claim first, then prove the port is free: only the claim owner may
        // hand it out, so a bind check before the claim would race another
        // process doing the same check.
        let Some(claim) = claim_port(candidate) else {
            continue;
        };
        if std::net::TcpListener::bind(("127.0.0.1", candidate)).is_err() {
            // Occupied by something outside this allocator: release the claim
            // (dropping the handle unlocks the file) and walk on.
            drop(claim);
            continue;
        }
        claimed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(claim);
        return i64::from(candidate);
    }
    panic!(
        "no free port in the reserved band {}..{}",
        RESERVED_PORT_ONLY_BAND.0, RESERVED_PORT_ONLY_BAND.1
    );
}

/// Take the exclusive lock that owns `port` for this process, or `None` when
/// another process already owns it.
///
/// The claim file lives in a per-user directory under the OS temp directory, so
/// every test process of every checkout on this machine agrees on the same
/// files. Contention is the only refusal that means "somebody else has it": a
/// file system that declines to lock at all (`ENOLCK`, `ENOTSUP` on some FUSE
/// mounts) falls back to the unlocked behaviour instead of refusing every port
/// in the band.
fn claim_port(port: u16) -> Option<std::fs::File> {
    let directory = port_claim_directory();
    std::fs::create_dir_all(&directory).unwrap_or_else(|error| {
        panic!(
            "cannot prepare test port claim directory {}: {error}",
            directory.display()
        )
    });
    let path = directory.join(format!("{port}.lock"));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .unwrap_or_else(|error| panic!("cannot open {}: {error}", path.display()));
    match fs2::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Some(file),
        // Only contention means another live owner; any other refusal means
        // this file system does not lock, and the port is still bind-checked.
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => None,
        Err(_) => Some(file),
    }
}

/// The directory holding the per-port claim files.
///
/// On Unix the OS temp directory is shared (`/tmp` on Linux), so the user id
/// scopes the directory to the account running the tests; on Windows the temp
/// directory is already per-user.
fn port_claim_directory() -> std::path::PathBuf {
    #[cfg(unix)]
    let name = format!("future-cli-test-ports-{}", unsafe { libc::geteuid() });
    #[cfg(not(unix))]
    let name = "future-cli-test-ports".to_string();
    std::env::temp_dir().join(name)
}

/// A listener already bound to a port from [`RESERVED_LISTENER_BAND`].
///
/// Unlike [`reserved_port`] + a later bind, the port is held from the moment it
/// is chosen: no other fixture can take it in between, and — the reason mock
/// servers use this — the listening port never sits in the OS ephemeral range,
/// which on Windows is also the pool outbound connections draw their source
/// ports from. Binding a mock to `:0` therefore puts its port in the same pool
/// as the client sockets that connect to it; a reserved port is outside it.
///
/// It scans [`RESERVED_LISTENER_BAND`] only, never [`RESERVED_PORT_ONLY_BAND`],
/// so it cannot steal a port [`reserved_port`] handed out before its bind.
pub fn reserved_listener() -> std::net::TcpListener {
    use std::sync::{Mutex, OnceLock};
    static NEXT: OnceLock<Mutex<u16>> = OnceLock::new();
    let mut next = reserved_cursor(&NEXT, RESERVED_LISTENER_BAND);
    bind_in(&mut next, RESERVED_LISTENER_BAND)
}

fn reserved_cursor(
    cursor: &'static std::sync::OnceLock<std::sync::Mutex<u16>>,
    band: (u16, u16),
) -> std::sync::MutexGuard<'static, u16> {
    cursor
        .get_or_init(|| {
            let span = u32::from(band.1 - band.0);
            let start = band.0 + (std::process::id() % span) as u16;
            std::sync::Mutex::new(start)
        })
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Walk `band` from `next`, wrapping at its end, and hand back the first port
/// that can actually be bound. The band is a parameter so the walk itself can be
/// tested at both edges: a full band is the one case a caller cannot construct
/// from the real band without holding nine thousand sockets.
fn free_port_in(next: &mut u16, band: (u16, u16)) -> i64 {
    let listener = bind_in(next, band);
    i64::from(listener.local_addr().expect("reserved local_addr").port())
}

/// The next candidate in `band`, wrapping at its end, and advance the cursor.
fn take_candidate(next: &mut u16, band: (u16, u16)) -> u16 {
    let candidate = *next;
    *next = if candidate + 1 >= band.1 {
        band.0
    } else {
        candidate + 1
    };
    candidate
}

/// Bind the first free port walking `band` from `next`.
fn bind_in(next: &mut u16, band: (u16, u16)) -> std::net::TcpListener {
    for _ in 0..(band.1 - band.0) {
        let candidate = take_candidate(next, band);
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", candidate)) {
            return listener;
        }
    }
    panic!("no free port in the reserved band {}..{}", band.0, band.1);
}

/// The full reserved band: entirely below every supported platform's ephemeral
/// range (see [`reserved_port`]), so `bind(:0)` never returns one of these
/// ports to anybody else. Split into [`RESERVED_LISTENER_BAND`] and
/// [`RESERVED_PORT_ONLY_BAND`] so the two allocators never collide.
pub const RESERVED_PORT_BAND: (u16, u16) = (20_000, 32_000);

/// Ports whose listener is held from hand-out: mock HTTP and gRPC servers use
/// this band.
pub const RESERVED_LISTENER_BAND: (u16, u16) = (20_000, 29_000);

/// Ports handed out without an accompanying listener: the caller binds the
/// port later, so listeners must not scan this band in between.
pub const RESERVED_PORT_ONLY_BAND: (u16, u16) = (29_000, 32_000);

/// Whether `n` consecutive ports starting at `base` fit inside the u16 port
/// space.
///
/// A `:0` bind picks from the OS ephemeral range, whose top is 65535 on macOS
/// and Windows. A run starting in its last `n - 1` ports would run past 65535:
/// `(p as u16)` wraps to 0.., the OS assigns an unrelated port for
/// `bind("127.0.0.1", 0)`, and the candidate at 65536 has no holder while
/// `port_in_use` truncates it to port 0 and calls it free. That is how the
/// Windows CI port-exhaustion test saw `resolve_port` return Ok.
fn fits_consecutive_ports(base: i64, n: i64) -> bool {
    base >= 1 && n >= 1 && base + n - 1 <= i64::from(u16::MAX)
}

/// Reserve `n` consecutive TCP ports (for port-scan exhaustion tests).
/// The first candidate range always contains one deliberately squatted port,
/// so the collision-retry arm runs deterministically; a genuine transient
/// collision simply retries with a fresh base.
pub fn reserve_consecutive_ports(n: i64) -> (i64, Vec<std::net::TcpListener>) {
    fn free_port(n: i64) -> i64 {
        loop {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind :0");
            let port = listener.local_addr().expect("local_addr").port() as i64;
            drop(listener);
            if fits_consecutive_ports(port, n) {
                return port;
            }
        }
    }

    let mut base = free_port(n);
    let squat = std::net::TcpListener::bind(("127.0.0.1", (base + 10) as u16));
    let mut holders = Vec::new();
    let result = loop {
        holders.clear();
        let mut complete = true;
        for p in base..base + n {
            match std::net::TcpListener::bind(("127.0.0.1", p as u16)) {
                Ok(l) => holders.push(l),
                Err(_) => {
                    complete = false;
                    break;
                }
            }
        }
        if complete {
            break base;
        }
        base = free_port(n);
    };
    drop(squat);
    (result, holders)
}

#[cfg(test)]
mod tests {
    /// Three properties the fix depends on: the port is out of `bind(:0)`'s
    /// reach, it is free when handed out, and it is never handed out twice.
    #[test]
    fn reserved_port_is_out_of_reach_free_and_unique() {
        let (low, high) = super::RESERVED_PORT_BAND;
        // A `:0` bind is only ever assigned a port from the OS ephemeral range:
        // 49152+ on macOS, 32768+ on Linux, 49152+ on Windows. A port below the
        // lowest of those floors cannot be taken by another fixture's bind.
        assert!(
            high <= 32_768,
            "the band must end below Linux's 32768 ephemeral floor"
        );
        let (port_low, port_high) = super::RESERVED_PORT_ONLY_BAND;
        let (listener_low, listener_high) = super::RESERVED_LISTENER_BAND;
        assert!(
            port_high <= listener_low || listener_high <= port_low,
            "listener band {listener_low}..{listener_high} and port-only band \
             {port_low}..{port_high} overlap"
        );
        let first = super::reserved_port();
        assert!(
            (i64::from(port_low)..i64::from(port_high)).contains(&first),
            "{first} is outside the port-only band {port_low}..{port_high}"
        );
        assert!(
            (i64::from(low)..i64::from(high)).contains(&first),
            "{first} is outside the reserved band {low}..{high}"
        );
        let listener = super::reserved_listener();
        let listener_port = i64::from(listener.local_addr().unwrap().port());
        assert!(
            (i64::from(listener_low)..i64::from(listener_high)).contains(&listener_port),
            "{listener_port} is outside the listener band {listener_low}..{listener_high}"
        );
        // Free at hand-out: the same bind a `:0` fixture would attempt succeeds.
        let listener = std::net::TcpListener::bind(("127.0.0.1", first as u16))
            .expect("a reserved port is free when it is handed out");
        drop(listener);
        // Handed out once per process, so two concurrently starting tests never
        // agree on a port.
        let second = super::reserved_port();
        assert!(
            (i64::from(port_low)..i64::from(port_high)).contains(&second),
            "{second} is outside the port-only band {port_low}..{port_high}"
        );
        assert_ne!(first, second, "a reserved port must not repeat");
    }

    /// The claim is what keeps two test processes apart — `cargo nextest` runs
    /// every test in its own process, so a process-local cursor alone let
    /// two live tests receive the same port. While this process holds a port's
    /// claim lock, a second independent handle on the same claim file (what
    /// another test process opens) cannot lock it; dropping the claim releases
    /// it for the next run.
    #[test]
    fn a_port_claim_excludes_another_owner_and_is_released_on_drop() {
        let (low, high) = super::RESERVED_PORT_ONLY_BAND;
        let (port, claim) = (low..high)
            .find_map(|port| super::claim_port(port).map(|claim| (port, claim)))
            .expect("a claimable port in the band");
        let path = super::port_claim_directory().join(format!("{port}.lock"));
        let open = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .expect("claim file exists")
        };
        let second = open();
        assert!(
            fs2::FileExt::try_lock_exclusive(&second).is_err(),
            "a claimed port {port} must look taken to another test process"
        );
        drop(claim);
        let third = open();
        fs2::FileExt::try_lock_exclusive(&third)
            .expect("the claim is released when its owner drops it");
    }

    /// A consecutive run never wraps past 65535 into the start of the port
    /// space, where the truncated candidate would have no holder behind it.
    #[test]
    fn consecutive_port_runs_stay_inside_u16() {
        assert!(super::fits_consecutive_ports(65_486, 50));
        assert!(!super::fits_consecutive_ports(65_487, 50));
        assert!(!super::fits_consecutive_ports(0, 50));
        let (first, holders) = super::reserve_consecutive_ports(50);
        assert!(
            super::fits_consecutive_ports(first, 50),
            "reserved run {first}..{} wraps past 65535",
            first + 50
        );
        assert_eq!(holders.len(), 50);
    }

    /// A band with nothing free is reported rather than handed out, and the
    /// message names both ends so the reader knows which range was searched.
    ///
    /// A one-port band also walks the wrap arm: that band's first port *is* its
    /// last, so the walk's very first step goes back to the band's start.
    #[test]
    #[should_panic(expected = "no free port in the reserved band")]
    fn a_band_with_nothing_free_is_reported() {
        let held = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a port to hold");
        let port = held.local_addr().unwrap().port();
        let mut next = port;
        super::free_port_in(&mut next, (port, port + 1));
    }

    #[tokio::test]
    async fn temporary_home_survives_its_constructor_and_restores_all_roots() {
        let _lock = super::lock_env().await;
        let previous = tempfile::tempdir().unwrap();
        let inherited = tempfile::tempdir().unwrap();
        let _outer = super::EnvGuard::set(&[
            ("HOME", previous.path().as_os_str().to_owned()),
            ("USERPROFILE", previous.path().as_os_str().to_owned()),
            ("FUTURE_HOME", inherited.path().as_os_str().to_owned()),
        ]);
        let guard = super::EnvGuard::temp_home();
        let path = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        assert!(path.is_dir(), "the returned guard owns the live directory");
        // The ambient override must not outlive the guard: the fixture names
        // its own root (`<home>/.future`), not the caller's.
        assert_eq!(
            std::env::var_os("FUTURE_HOME"),
            Some(path.join(".future").as_os_str().to_owned())
        );
        assert_eq!(
            std::env::var_os("USERPROFILE"),
            Some(path.as_os_str().to_owned())
        );
        future_host::store::initialize_app_store().unwrap();
        assert!(path.join(".future").join("app").join("app.db").is_file());
        drop(guard);
        assert!(
            !path.exists(),
            "the fixture releases storage before deleting its home"
        );
        assert_eq!(
            std::env::var_os("HOME"),
            Some(previous.path().as_os_str().to_owned())
        );
        assert_eq!(
            std::env::var_os("USERPROFILE"),
            Some(previous.path().as_os_str().to_owned())
        );
        assert_eq!(
            std::env::var_os("FUTURE_HOME"),
            Some(inherited.path().as_os_str().to_owned())
        );
    }

    /// Redirecting `HOME` alone must not leave an ambient override in charge.
    /// Asserted in both directions, because the wrong half is the dangerous one:
    /// with the ambient value winning, a test's app database, workspaces and
    /// task store land in the developer's real root and its local endpoint is
    /// the running Agent's — while every path it printed still looks isolated.
    #[tokio::test]
    async fn set_redirects_the_future_home_root_with_the_home_it_redirects() {
        let _lock = super::lock_env().await;
        let ambient = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let explicit = tempfile::tempdir().unwrap();
        let _ambient = super::EnvGuard::remove(&["FUTURE_HOME"]);
        std::env::set_var("FUTURE_HOME", ambient.path());

        {
            let _guard = super::EnvGuard::set(&[("HOME", home.path().as_os_str().to_owned())]);
            assert_eq!(
                std::env::var_os("FUTURE_HOME"),
                Some(home.path().join(".future").as_os_str().to_owned()),
                "an ambient override must not outrank the home the guard set"
            );
        }
        assert_eq!(
            std::env::var_os("FUTURE_HOME"),
            Some(ambient.path().as_os_str().to_owned()),
            "the ambient value is restored on drop"
        );

        // An explicit FUTURE_HOME is the caller's decision, not derived.
        {
            let _guard = super::EnvGuard::set(&[
                ("HOME", home.path().as_os_str().to_owned()),
                ("FUTURE_HOME", explicit.path().as_os_str().to_owned()),
            ]);
            assert_eq!(
                std::env::var_os("FUTURE_HOME"),
                Some(explicit.path().as_os_str().to_owned())
            );
        }
        assert_eq!(
            std::env::var_os("FUTURE_HOME"),
            Some(ambient.path().as_os_str().to_owned())
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn wait_for_exhaustion_returns_false() {
        assert!(!super::wait_for(|| false).await);
        assert!(super::wait_for(|| true).await);
    }

    /// The descriptor raise runs only when the ambient ceiling is low, which is
    /// exactly the case the suite must survive and exactly the case a shell that
    /// already raised it hides. So lower the ceiling one descriptor below the
    /// target first: the raise is then decided by this test rather than by how
    /// the process was started, and 4095 descriptors stay available to whoever
    /// else is running.
    #[cfg(unix)]
    #[test]
    fn the_descriptor_ceiling_is_raised_and_never_lowered() {
        let _host = future_host::TEST_HOME_LOCK
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        const TARGET: libc::rlim_t = 4096;
        let mut before = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: a valid `rlimit` for `RLIMIT_NOFILE`; the restore at the end
        // puts the process back where it was even if an assertion fails.
        unsafe {
            assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut before), 0);
            let want = TARGET.min(before.rlim_max);
            // The ceiling is lowered to one below the target even when the shell
            // already raised it above that (`ulimit -n 8192` is what this suite
            // recommends): with a `<=` guard the raise is skipped there, and the
            // test would assert nothing on the very invocation it documents.
            if before.rlim_cur != want {
                let lowered = libc::rlimit {
                    rlim_cur: want - 1,
                    rlim_max: before.rlim_max,
                };
                assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &lowered), 0);

                super::ensure_fd_headroom();

                let mut raised = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut raised), 0);
                assert_eq!(
                    raised.rlim_cur, want,
                    "the suite lifts its own ceiling to the target, bounded by the hard limit"
                );
                assert_eq!(
                    raised.rlim_max, before.rlim_max,
                    "the hard limit is never touched"
                );

                // Idempotent: a second call cannot move it again.
                super::ensure_fd_headroom();
                let mut again = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut again), 0);
                assert_eq!(again.rlim_cur, want);
            }
            assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &before), 0);
        }
    }
}
