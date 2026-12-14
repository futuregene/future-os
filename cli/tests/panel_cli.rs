//! `future panel` behaviour that only the real binary can show.
//!
//! Two things a panel command owes its caller: a URL it printed must still
//! answer once the command has returned (`future panel open` starts a shared
//! service that outlives it), and `check` must look at every id it was given.
//! Both cases spawn `future` against an isolated home, because the panel
//! service is a real child process and its `~/.future/panels/.state/` record is
//! the last thing a test should be able to write into a developer's own home.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A throwaway home standing in for `~/.future`.
struct Home {
    dir: PathBuf,
}

impl Home {
    fn new(name: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after the epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "future-panel-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join(".future").join("panels"))
            .expect("create isolated FutureOS home");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    /// `~/.future/panels/.state/server.json` for this home.
    fn state(&self) -> PathBuf {
        self.dir
            .join(".future")
            .join("panels")
            .join(".state")
            .join("server.json")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Run the real `future` binary with every FutureOS path pointing at `home`.
///
/// `FUTURE_HOME` outranks the user home, so redirecting `HOME` alone would
/// leave the panel root — and this test's state file — in the developer's real
/// `~/.future`. The endpoint variables are cleared for the same reason the
/// binary's own tests clear them: this instance must not attach to a running
/// Agent.
fn future(home: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_future"))
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("FUTURE_HOME", home.join(".future"))
        .env_remove("FUTURE_AGENT_SOCKET")
        .env_remove("FUTURE_AGENT_GRPC_ADDR")
        .output()
        .expect("spawn the future binary");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    done()
}

/// The pid the panel state file records, if it still records one.
fn state_pid(state: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(state).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    value.get("pid")?.as_u64().map(|pid| pid as u32)
}

#[cfg(unix)]
fn terminate(pid: u32) {
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status();
}

#[cfg(windows)]
fn terminate(pid: u32) {
    // Windows has no graceful signal for a console-less child: the process is
    // killed, and the state file is dropped by the next command that reads it.
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .status();
}

/// The panel service `future panel open` started, stopped when the case ends.
struct Service {
    pid: u32,
    state: PathBuf,
}

impl Service {
    fn close(&self) {
        terminate(self.pid);
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Only while the file still names this process: the pid may have been
        // reused by the time a failing assertion unwinds.
        if state_pid(&self.state) == Some(self.pid) {
            terminate(self.pid);
        }
    }
}

/// The address `future panel open` printed: `/p/<id>/` on a loopback port.
struct PanelUrl {
    port: u16,
    path: String,
}

impl PanelUrl {
    fn parse(url: &str) -> Self {
        let rest = url
            .strip_prefix("http://")
            .unwrap_or_else(|| panic!("not a loopback URL: {url:?}"));
        let (authority, tail) = rest
            .split_once('/')
            .unwrap_or_else(|| panic!("no panel path in {url:?}"));
        let port = authority
            .rsplit(':')
            .next()
            .and_then(|port| port.parse::<u16>().ok())
            .unwrap_or_else(|| panic!("no port in {url:?}"));
        // The session token lives in the fragment, which never reaches the
        // server: the entry page itself is readable on loopback.
        let path = tail.split('#').next().unwrap_or_default();
        Self {
            port,
            path: format!("/{path}"),
        }
    }

    /// A plain GET, the way a browser starts one.
    fn reachable(&self) -> bool {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", self.port)) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let head = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
            path = self.path,
            port = self.port
        );
        if stream.write_all(head.as_bytes()).is_err() {
            return false;
        }
        let mut raw = Vec::new();
        if stream.read_to_end(&mut raw).is_err() {
            return false;
        }
        String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 200")
    }
}

/// A printed URL is for a browser that may open it minutes later. The service
/// behind it therefore cannot be tied to the command that printed it: with
/// `--watch-parent` the host exits when the CLI's stdin closes, and the URL is
/// dead the moment it is printed.
#[test]
fn a_printed_url_answers_after_the_command_that_printed_it_is_gone() {
    let home = Home::new("open-url");
    let (_, doctor, _) = future(home.path(), &["panel", "doctor", "--json"]);
    if doctor.contains("\"interpreter\": null") {
        eprintln!("skipping: no Node.js 22.6+ or Bun found, so no panel host can start");
        return;
    }

    let (code, _, stderr) = future(home.path(), &["panel", "new", "demo", "--title", "Demo"]);
    assert_eq!(code, Some(0), "panel new failed: {stderr}");

    let (code, url, stderr) = future(home.path(), &["panel", "open", "demo"]);
    assert_eq!(code, Some(0), "panel open failed: {stderr}");
    let url = url.trim().to_string();
    let panel = PanelUrl::parse(&url);

    // `future panel open` has returned: this is what the browser it pointed at
    // finds.
    assert!(
        panel.reachable(),
        "the URL {url:?} does not answer once `future panel open` exited"
    );

    // A second CLI process must agree with it, which is what the stale state
    // file used to prevent.
    let (code, list, stderr) = future(home.path(), &["panel", "list"]);
    assert_eq!(code, Some(0), "panel list failed: {stderr}");
    assert!(
        list.contains("Panel service: running"),
        "a fresh CLI process does not see the service:\n{list}{stderr}"
    );

    let pid = state_pid(&home.state()).unwrap_or_else(|| {
        panic!(
            "no service pid recorded in {} after `panel open`",
            home.state().display()
        )
    });
    let service = Service {
        pid,
        state: home.state(),
    };

    // Closing the service must not leave a state file behind that names a dead
    // port. A graceful shutdown removes its own record; a hard kill is left to
    // the next command that reads it.
    service.close();
    if !wait_until(Duration::from_secs(10), || !home.state().exists()) {
        let (code, list, stderr) = future(home.path(), &["panel", "list"]);
        assert_eq!(code, Some(0), "panel list after close failed: {stderr}");
        assert!(
            list.contains("Panel service: not running"),
            "panel list still reports a closed service:\n{list}{stderr}"
        );
    }
    assert!(
        !home.state().exists(),
        "a closed panel service left {} behind",
        home.state().display()
    );
}

/// `check [<id>...]` is documented, and the exit code answers for all of them.
/// Taking only the first id made `check a b` validate `a` and silently ignore
/// `b`, so a broken second panel passed the step that exists to catch it.
#[test]
fn check_reports_every_id_it_was_given() {
    let home = Home::new("check-ids");
    let (code, stdout, stderr) = future(
        home.path(),
        &["panel", "check", "ghost-alpha", "ghost-beta"],
    );

    // Neither panel exists, so both are failures — and neither needs a running
    // service, which keeps this case independent of the panel runtime.
    assert_eq!(
        code,
        Some(1),
        "check must exit non-zero when a panel it checked failed:\n{stdout}{stderr}"
    );
    for id in ["ghost-alpha", "ghost-beta"] {
        assert!(
            stdout.contains(id),
            "check printed no report for {id}:\n{stdout}{stderr}"
        );
    }
    assert_eq!(
        stdout.matches("FAILED").count(),
        2,
        "check reported fewer than two failures:\n{stdout}{stderr}"
    );
}
