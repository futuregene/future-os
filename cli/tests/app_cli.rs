//! `future app` behaviour that only the real binary can show.
//!
//! Two things an app command owes its caller: a URL it printed must still
//! answer once the command has returned (`future app open` starts a shared
//! service that outlives it), and `check` must look at every id it was given.
//! Both cases spawn `future` against an isolated home, because the app
//! service is a real child process and its `~/.future/apps/.state/` record is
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
        let dir =
            std::env::temp_dir().join(format!("future-app-{name}-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(dir.join(".future").join("apps"))
            .expect("create isolated FutureOS home");
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }

    /// `~/.future/apps/.state/server.json` for this home.
    fn state(&self) -> PathBuf {
        self.dir
            .join(".future")
            .join("apps")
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
/// leave the app root — and this test's state file — in the developer's real
/// `~/.future`. The endpoint variables are cleared for the same reason the
/// binary's own tests clear them: this instance must not attach to a running
/// Agent.
fn future(home: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    future_env(home, args, &[])
}

fn future_env(home: &Path, args: &[&str], envs: &[(&str, &str)]) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_future"));
    command
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("FUTURE_HOME", home.join(".future"))
        .env_remove("FUTURE_AGENT_SOCKET")
        .env_remove("FUTURE_AGENT_GRPC_ADDR");
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command.output().expect("spawn the future binary");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn runtime_available(home: &Path) -> bool {
    let (_, doctor, _) = future(home, &["app", "doctor", "--json"]);
    !doctor.contains("\"interpreter\": null")
}

fn write_app_files(home: &Path, id: &str, manifest: &serde_json::Value, backend: &str) {
    let dir = home.join(".future").join("apps").join(id);
    std::fs::create_dir_all(&dir).expect("create app dir");
    std::fs::write(
        dir.join("app.json"),
        serde_json::to_string_pretty(manifest).expect("manifest json"),
    )
    .expect("write app.json");
    std::fs::write(dir.join("index.html"), "<h1>demo</h1>").expect("write index.html");
    std::fs::write(dir.join("server.ts"), backend).expect("write server.ts");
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

/// The pid the app state file records, if it still records one.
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

/// The app service `future app open` started, stopped when the case ends.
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

/// The address `future app open` printed: `/a/<id>/` on a loopback port.
struct AppUrl {
    port: u16,
    path: String,
}

impl AppUrl {
    fn parse(url: &str) -> Self {
        let rest = url
            .strip_prefix("http://")
            .unwrap_or_else(|| panic!("not a loopback URL: {url:?}"));
        let (authority, tail) = rest
            .split_once('/')
            .unwrap_or_else(|| panic!("no app path in {url:?}"));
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
    let (_, doctor, _) = future(home.path(), &["app", "doctor", "--json"]);
    if doctor.contains("\"interpreter\": null") {
        eprintln!("skipping: no Node.js 22.6+ or Bun found, so no app host can start");
        return;
    }

    let (code, _, stderr) = future(home.path(), &["app", "new", "demo", "--title", "Demo"]);
    assert_eq!(code, Some(0), "app new failed: {stderr}");

    let (code, url, stderr) = future(home.path(), &["app", "open", "demo"]);
    assert_eq!(code, Some(0), "app open failed: {stderr}");
    let url = url.trim().to_string();
    let app = AppUrl::parse(&url);

    // `future app open` has returned: this is what the browser it pointed at
    // finds.
    assert!(
        app.reachable(),
        "the URL {url:?} does not answer once `future app open` exited"
    );

    // A second CLI process must agree with it, which is what the stale state
    // file used to prevent.
    let (code, list, stderr) = future(home.path(), &["app", "list"]);
    assert_eq!(code, Some(0), "app list failed: {stderr}");
    assert!(
        list.contains("App service: running"),
        "a fresh CLI process does not see the service:\n{list}{stderr}"
    );

    let pid = state_pid(&home.state()).unwrap_or_else(|| {
        panic!(
            "no service pid recorded in {} after `app open`",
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
        let (code, list, stderr) = future(home.path(), &["app", "list"]);
        assert_eq!(code, Some(0), "app list after close failed: {stderr}");
        assert!(
            list.contains("App service: not running"),
            "app list still reports a closed service:\n{list}{stderr}"
        );
    }
    assert!(
        !home.state().exists(),
        "a closed app service left {} behind",
        home.state().display()
    );
}

/// `check [<id>...]` is documented, and the exit code answers for all of them.
/// Taking only the first id made `check a b` validate `a` and silently ignore
/// `b`, so a broken second app passed the step that exists to catch it.
#[test]
fn check_reports_every_id_it_was_given() {
    let home = Home::new("check-ids");
    let (code, stdout, stderr) =
        future(home.path(), &["app", "check", "ghost-alpha", "ghost-beta"]);

    // Neither app exists, so both are failures — and neither needs a running
    // service, which keeps this case independent of the app runtime.
    assert_eq!(
        code,
        Some(1),
        "check must exit non-zero when an app it checked failed:\n{stdout}{stderr}"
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

/// Run Git inside the isolated apps workspace repository with the same
/// identity the host uses, so these fixtures never depend on the user's
/// global Git configuration.
fn workspace_git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-C", &root.to_string_lossy()])
        .args([
            "-c",
            "user.name=FutureOS",
            "-c",
            "user.email=futureos@local",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("run git in apps workspace");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn check_validates_declared_widget_and_action_routes() {
    let home = Home::new("check-contract");
    if !runtime_available(home.path()) {
        eprintln!("skipping: no Node.js 22.6+ or Bun found, so no app host can start");
        return;
    }
    let backend = r#"export const routes = {
  "GET /widget": () => ({ cpu: 42 }),
  "GET /text": () => "not json",
  "GET /summary": () => ({ ok: true }),
  "POST /refresh": () => ({ ok: true }),
};
"#;
    let manifest = |widget_path: &str, action_method: &str| {
        serde_json::json!({
            "id": "contract",
            "title": "Contract",
            "entry": "index.html",
            "backend": "server.ts",
            "widget": {
                "path": widget_path,
                "ttlSeconds": 60,
                "fields": [{ "label": "CPU", "key": "cpu", "suffix": "%" }]
            },
            "actions": [
                { "id": "refresh", "method": action_method, "path": "/api/refresh" },
                { "id": "summary", "method": "GET", "path": "/api/summary" }
            ]
        })
    };
    write_app_files(
        home.path(),
        "contract",
        &manifest("/api/widget", "POST"),
        backend,
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "check", "contract"]);
    assert_eq!(
        code,
        Some(0),
        "valid declarations failed check:\n{stdout}{stderr}"
    );
    assert!(
        stdout.contains("declared   widget GET /api/widget ok"),
        "missing widget step:\n{stdout}{stderr}"
    );
    assert!(
        stdout.contains("declared   action refresh POST /api/refresh ok"),
        "missing action step:\n{stdout}{stderr}"
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "check", "contract", "--json"]);
    assert_eq!(
        code,
        Some(0),
        "valid --json check failed:\n{stdout}{stderr}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("check JSON");
    let routes = parsed["reports"][0]["declaredRoutes"]
        .as_array()
        .expect("declaredRoutes array");
    assert_eq!(routes.len(), 3, "{parsed}");
    assert!(routes.iter().all(|route| route["ok"] == true), "{parsed}");
    assert_eq!(routes[0]["kind"], "widget");
    assert_eq!(routes[1]["kind"], "action");
    assert_eq!(routes[1]["id"], "refresh");

    // A method the backend does not advertise fails and names the action.
    write_app_files(
        home.path(),
        "contract",
        &manifest("/api/widget", "GET"),
        backend,
    );
    let (code, stdout, stderr) = future(home.path(), &["app", "check", "contract"]);
    assert_eq!(
        code,
        Some(1),
        "method mismatch passed check:\n{stdout}{stderr}"
    );
    assert!(
        stdout.contains("declared   action refresh GET /api/refresh FAILED"),
        "missing failed action step:\n{stdout}{stderr}"
    );
    assert!(
        stdout.contains("not advertised"),
        "failure did not explain the route:\n{stdout}{stderr}"
    );

    // A widget route that answers non-JSON fails even though it is advertised.
    write_app_files(
        home.path(),
        "contract",
        &manifest("/api/text", "POST"),
        backend,
    );
    let (code, stdout, stderr) = future(home.path(), &["app", "check", "contract"]);
    assert_eq!(
        code,
        Some(1),
        "non-JSON widget passed check:\n{stdout}{stderr}"
    );
    assert!(
        stdout.contains("declared   widget GET /api/text FAILED"),
        "missing failed widget step:\n{stdout}{stderr}"
    );
    assert!(stdout.contains("JSON"), "{stdout}{stderr}");
}

#[test]
fn app_history_and_rollback_round_trip() {
    let home = Home::new("history-rollback");
    let (code, _, stderr) = future(home.path(), &["app", "new", "demo", "--title", "Demo"]);
    assert_eq!(code, Some(0), "app new demo failed: {stderr}");
    let (code, _, stderr) = future(home.path(), &["app", "new", "other", "--title", "Other"]);
    assert_eq!(code, Some(0), "app new other failed: {stderr}");

    let root = home.path().join(".future").join("apps");
    let v1 = workspace_git(&root, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let v1_short = &v1[..7];
    let initial_demo =
        std::fs::read_to_string(root.join("demo/index.html")).expect("read initial demo index");

    // A second demo commit touching one modified and one added file.
    std::fs::write(root.join("demo/index.html"), "<h1>v2</h1>").expect("edit demo");
    std::fs::write(root.join("demo/extra.js"), "extra").expect("add demo file");
    workspace_git(&root, &["add", "-A", "demo"]);
    workspace_git(&root, &["commit", "-m", "app(demo): v2"]);
    let v2 = workspace_git(&root, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    // An uncommitted edit in another app must survive and stay out of the
    // rollback commit.
    std::fs::write(root.join("other/index.html"), "other edit").expect("edit other");

    let (code, stdout, stderr) = future(home.path(), &["app", "history", "demo", "--json"]);
    assert_eq!(code, Some(0), "history --json failed: {stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("history json");
    let entries = parsed.as_array().expect("history is a JSON array");
    assert_eq!(entries.len(), 2, "{stdout}");
    assert_eq!(entries[0]["sha"], v2);
    assert_eq!(entries[0]["shortSha"], v2[..7]);
    assert_eq!(entries[0]["subject"], "app(demo): v2");
    assert_eq!(entries[0]["author"], "FutureOS");
    assert!(entries[0]["time"].as_str().is_some_and(|t| !t.is_empty()));
    assert_eq!(entries[1]["subject"], "Create app");

    let (code, stdout, stderr) = future(home.path(), &["app", "history", "demo", "--lines", "1"]);
    assert_eq!(code, Some(0), "history --lines 1 failed: {stderr}");
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(stdout.contains(&v2[..7]) && stdout.contains("app(demo): v2"));

    let (code, stdout, stderr) = future(home.path(), &["app", "history", "demo"]);
    assert_eq!(code, Some(0), "history failed: {stderr}");
    assert!(stdout.contains(&v2[..7]) && stdout.contains("Create app"));

    let (code, stdout, stderr) = future(home.path(), &["app", "history", "ghost"]);
    assert_ne!(code, Some(0), "history of a missing app must fail");
    assert!(format!("{stdout}{stderr}").contains("does not exist"));

    // Dry run validates and summarises without touching any file.
    let (code, stdout, stderr) = future(home.path(), &["app", "rollback", "demo", &v1]);
    assert_eq!(code, Some(0), "dry run failed: {stderr}");
    assert!(stdout.contains("Dry run"), "{stdout}");
    assert!(stdout.contains("demo/index.html"), "{stdout}");
    assert!(stdout.contains("demo/extra.js"), "{stdout}");
    assert_eq!(
        std::fs::read_to_string(root.join("demo/index.html")).unwrap(),
        "<h1>v2</h1>"
    );
    assert!(root.join("demo/extra.js").is_file());

    // --yes restores the files and records a new forward commit.
    let (code, stdout, stderr) = future(home.path(), &["app", "rollback", "demo", &v1, "--yes"]);
    assert_eq!(code, Some(0), "rollback --yes failed: {stderr}");
    assert!(stdout.contains("Rolled back"), "{stdout}");
    assert!(stdout.contains("Recorded as commit"), "{stdout}");
    let restored = std::fs::read_to_string(root.join("demo/index.html")).unwrap();
    assert_eq!(
        restored, initial_demo,
        "rollback restored the v1 entry page"
    );
    assert!(!root.join("demo/extra.js").exists());

    let new_head = workspace_git(&root, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    assert_ne!(new_head, v2);
    let parent = workspace_git(&root, &["rev-parse", &format!("{new_head}^")]);
    assert_eq!(parent.trim(), v2);
    let subject = workspace_git(&root, &["log", "-1", "--format=%s"]);
    assert_eq!(subject.trim(), format!("app(demo): rollback to {v1_short}"));
    let changed = workspace_git(&root, &["diff", "--name-only", &v2, &new_head]);
    for path in changed.lines() {
        assert!(path.starts_with("demo/"), "rollback commit touched {path}");
    }
    assert_eq!(
        std::fs::read_to_string(root.join("other/index.html")).unwrap(),
        "other edit",
        "another app's edit must survive the rollback"
    );
    let status = workspace_git(&root, &["status", "--porcelain"]);
    assert!(status.contains("M other/index.html"), "{status}");
    assert!(!status.contains("demo/"), "{status}");

    let (code, stdout, stderr) = future(home.path(), &["app", "rollback", "demo", "nope", "--yes"]);
    assert_ne!(code, Some(0), "invalid commit must fail");
    assert!(
        format!("{stdout}{stderr}").contains("not a valid commit"),
        "{stdout}{stderr}"
    );
}

#[test]
fn app_history_and_rollback_help_and_dispatch() {
    let home = Home::new("history-help");

    let (code, stdout, _) = future(home.path(), &["app", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("history <id>"), "{stdout}");
    assert!(stdout.contains("rollback <id> <commit>"), "{stdout}");

    let (code, stdout, _) = future(home.path(), &["app", "history", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("future app history"), "{stdout}");
    assert!(stdout.contains("--json"), "{stdout}");

    let (code, stdout, _) = future(home.path(), &["app", "rollback", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("future app rollback"), "{stdout}");
    assert!(stdout.contains("--yes"), "{stdout}");

    let (code, stdout, stderr) = future(home.path(), &["app", "history"]);
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("missing app id"));

    let (code, stdout, stderr) = future(home.path(), &["app", "rollback", "demo"]);
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("missing commit"));

    let (code, stdout, stderr) = future(home.path(), &["app", "history", "demo", "--lines", "0"]);
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("--lines"));
}

const ACTION_BACKEND: &str = r#"
export const routes = {
  "GET /status": () => ({ ok: true, app: "demo" }),
  "POST /refresh": (req: Request) => {
    const body = req.json() as { force?: boolean };
    return { refreshed: true, force: body.force === true };
  },
  "GET /fail": () => new Response(JSON.stringify({ error: "boom" }), {
    status: 500,
    headers: { "content-type": "application/json" },
  }),
  "GET /slow": async () => {
    await new Promise((resolve) => setTimeout(resolve, 400));
    return { slow: true };
  },
};
"#;

fn demo_actions_manifest() -> serde_json::Value {
    serde_json::json!({
        "id": "demo",
        "title": "Demo",
        "backend": "server.ts",
        "actions": [
            {"id": "status", "title": "Status", "description": "Read app status", "path": "/api/status"},
            {"id": "refresh", "method": "POST", "path": "/api/refresh"},
            {"id": "fail", "path": "/api/fail"},
            {"id": "slow", "path": "/api/slow"},
        ],
    })
}

#[test]
fn app_actions_listing_and_declaration_errors() {
    let home = Home::new("actions-list");
    write_app_files(
        home.path(),
        "demo",
        &demo_actions_manifest(),
        ACTION_BACKEND,
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "actions", "demo"]);
    assert_eq!(code, Some(0), "actions list failed: {stderr}");
    assert!(
        stdout.contains("status") && stdout.contains("POST") && stdout.contains("/api/refresh"),
        "{stdout}"
    );
    assert!(stdout.contains("Read app status"), "{stdout}");

    let (code, stdout, stderr) = future(home.path(), &["app", "actions", "demo", "--json"]);
    assert_eq!(code, Some(0), "actions --json failed: {stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("actions json");
    let actions = parsed.as_array().expect("actions array");
    assert_eq!(actions.len(), 4, "{stdout}");
    assert_eq!(actions[0]["id"], "status");
    assert_eq!(actions[0]["method"], "GET");
    assert_eq!(actions[1]["method"], "POST");
    assert_eq!(actions[0]["description"], "Read app status");

    let (code, stdout, _) = future(home.path(), &["app", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("actions <id>"), "{stdout}");
    assert!(stdout.contains("action <id> <action>"), "{stdout}");

    let (code, stdout, _) = future(home.path(), &["app", "actions", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("future app actions"), "{stdout}");
    assert!(stdout.contains("--json"), "{stdout}");

    let (code, stdout, _) = future(home.path(), &["app", "action", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("future app action"), "{stdout}");
    assert!(stdout.contains("--json-body"), "{stdout}");

    let (code, stdout, stderr) = future(home.path(), &["app", "actions"]);
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("missing app id"));

    let (code, stdout, stderr) = future(home.path(), &["app", "actions", "demo", "--nope"]);
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("unknown option"));

    let (code, stdout, stderr) = future(home.path(), &["app", "actions", "ghost"]);
    assert_ne!(code, Some(0));
    let error = format!("{stdout}{stderr}");
    assert!(error.contains("ghost"), "{error}");

    let (code, stdout, stderr) = future(home.path(), &["app", "action", "demo"]);
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("missing action id"));

    // Resolution errors and body validation happen before any runtime starts.
    let (code, stdout, stderr) = future(home.path(), &["app", "action", "demo", "nope"]);
    assert_ne!(code, Some(0));
    let missing = format!("{stdout}{stderr}");
    assert!(missing.contains("unknown action"), "{missing}");
    assert!(missing.contains("status, refresh, fail, slow"), "{missing}");

    let (code, stdout, stderr) = future_env(
        home.path(),
        &["app", "action", "demo", "status", "--json-body", "{bad"],
        &[],
    );
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("must be valid JSON"));

    // Every invalid declaration is a manifest error, and actions listing says why.
    for (actions, expected) in [
        (
            serde_json::json!([{"id": "a", "path": "/api/x"}, {"id": "a", "path": "/api/y"}]),
            "duplicate action id",
        ),
        (
            serde_json::json!([{"id": "Bad", "path": "/api/x"}]),
            "invalid action id",
        ),
        (
            serde_json::json!([{"id": "a", "path": "../outside"}]),
            "/api/",
        ),
        (
            serde_json::json!([{"id": "a", "method": "TRACE", "path": "/api/x"}]),
            "unsupported method",
        ),
    ] {
        let manifest = serde_json::json!({
            "id": "demo",
            "title": "Demo",
            "backend": "server.ts",
            "actions": actions,
        });
        write_app_files(home.path(), "demo", &manifest, ACTION_BACKEND);
        let (code, stdout, stderr) = future(home.path(), &["app", "actions", "demo"]);
        assert_ne!(code, Some(0), "invalid declaration accepted: {actions}");
        let error = format!("{stdout}{stderr}");
        assert!(error.contains(expected), "{actions}: {error}");
    }
}

#[test]
fn app_action_calls_routes_and_propagates_failures() {
    let home = Home::new("actions-call");
    if !runtime_available(home.path()) {
        eprintln!("skipping: no Node.js 22.6+ or Bun found, so no app host can start");
        return;
    }
    write_app_files(
        home.path(),
        "demo",
        &demo_actions_manifest(),
        ACTION_BACKEND,
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "action", "demo", "status"]);
    assert_eq!(code, Some(0), "status action failed: {stdout}{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("pretty JSON output");
    assert_eq!(parsed["ok"], true);
    assert_eq!(parsed["app"], "demo");

    let (code, stdout, stderr) = future(home.path(), &["app", "action", "demo", "status", "--raw"]);
    assert_eq!(code, Some(0), "raw action failed: {stdout}{stderr}");
    assert_eq!(stdout.trim(), r#"{"ok":true,"app":"demo"}"#);

    let (code, stdout, stderr) = future_env(
        home.path(),
        &[
            "app",
            "action",
            "demo",
            "refresh",
            "--json-body",
            r#"{"force":true}"#,
        ],
        &[],
    );
    assert_eq!(code, Some(0), "refresh action failed: {stdout}{stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("refresh JSON");
    assert_eq!(parsed["refreshed"], true);
    assert_eq!(parsed["force"], true);

    let (code, stdout, stderr) = future(home.path(), &["app", "action", "demo", "fail"]);
    assert_ne!(code, Some(0), "a 500 action must exit non-zero");
    let error = format!("{stdout}{stderr}");
    assert!(error.contains("HTTP 500"), "{error}");
    assert!(error.contains("/api/fail"), "{error}");
    assert!(error.contains("boom"), "{error}");

    let (code, stdout, stderr) = future_env(
        home.path(),
        &["app", "action", "demo", "slow"],
        &[("FUTURE_APP_ACTION_TIMEOUT_MS", "50")],
    );
    assert_ne!(code, Some(0), "a timed-out action must exit non-zero");
    let error = format!("{stdout}{stderr}");
    assert!(error.contains("slow"), "{error}");
    assert!(error.contains("timed out"), "{error}");
}

#[test]
fn bench_help_errors_and_unknown_app() {
    let home = Home::new("bench-help");
    let (code, stdout, _) = future(home.path(), &["app", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("bench <id>"), "{stdout}");

    let (code, stdout, _) = future(home.path(), &["app", "bench", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("future app bench"), "{stdout}");
    assert!(stdout.contains("--iterations"), "{stdout}");
    assert!(stdout.contains("--json"), "{stdout}");

    let (code, stdout, stderr) = future(home.path(), &["app", "bench"]);
    assert_ne!(code, Some(0));
    assert!(
        format!("{stdout}{stderr}").contains("missing app id"),
        "{stdout}{stderr}"
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "bench", "ghost"]);
    assert_ne!(code, Some(0));
    assert!(
        format!("{stdout}{stderr}").contains("does not exist"),
        "{stdout}{stderr}"
    );

    let (code, stdout, stderr) =
        future(home.path(), &["app", "bench", "ghost", "--iterations", "0"]);
    assert_ne!(code, Some(0));
    assert!(
        format!("{stdout}{stderr}").contains("--iterations"),
        "{stdout}{stderr}"
    );

    let (code, stdout, stderr) =
        future(home.path(), &["app", "bench", "ghost", "--timeout", "nope"]);
    assert_ne!(code, Some(0));
    assert!(
        format!("{stdout}{stderr}").contains("--timeout"),
        "{stdout}{stderr}"
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "bench", "ghost", "--timeout"]);
    assert_ne!(code, Some(0));
    assert!(
        format!("{stdout}{stderr}").contains("--timeout"),
        "{stdout}{stderr}"
    );
}

#[test]
fn bench_reports_measurements_and_leaves_the_running_service_alone() {
    let home = Home::new("bench");
    let (_, doctor, _) = future(home.path(), &["app", "doctor", "--json"]);
    if doctor.contains("\"interpreter\": null") {
        eprintln!("skipping: no Node.js 22.6+ or Bun found, so no app host can start");
        return;
    }

    let (code, _, stderr) = future(home.path(), &["app", "new", "demo", "--title", "Demo"]);
    assert_eq!(code, Some(0), "app new demo failed: {stderr}");

    // Start the shared service the desktop would use, and keep it running for
    // the whole measurement.
    let (code, url, stderr) = future(home.path(), &["app", "open", "demo"]);
    assert_eq!(code, Some(0), "app open failed: {stderr}");
    let pid = state_pid(&home.state()).unwrap_or_else(|| {
        panic!(
            "no service pid recorded in {} after `app open`",
            home.state().display()
        )
    });
    let service = Service {
        pid,
        state: home.state(),
    };
    let raw_before = std::fs::read_to_string(home.state()).expect("read service state");

    let (code, stdout, stderr) = future(
        home.path(),
        &["app", "bench", "demo", "--iterations", "2", "--json"],
    );
    assert_eq!(code, Some(0), "bench --json failed:\n{stdout}{stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("bench json");
    assert_eq!(report["id"], "demo");
    assert_eq!(report["iterations"], 2);
    assert_eq!(report["timeoutMs"], 10000);
    assert_eq!(report["isolated"], true);
    assert_eq!(report["ok"], true, "{stdout}");
    assert!(
        report["list"]["apps"].as_u64().unwrap_or(0) >= 1,
        "{stdout}"
    );
    assert!(report["list"]["coldMs"].as_f64().is_some(), "{stdout}");
    assert!(report["list"]["hotMedianMs"].as_f64().is_some(), "{stdout}");
    for field in ["hotP50Ms", "hotP95Ms", "hotP99Ms"] {
        assert!(
            report["list"][field].as_f64().is_some(),
            "{field}: {stdout}"
        );
    }
    assert_eq!(
        report["list"]["samplesMs"].as_array().map(Vec::len),
        Some(2),
        "{stdout}"
    );
    assert!(report["open"]["coldMs"].as_f64().is_some(), "{stdout}");
    assert_eq!(
        report["open"]["samplesMs"].as_array().map(Vec::len),
        Some(2),
        "{stdout}"
    );
    assert_eq!(
        report["api"]["health"]["samplesMs"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "{stdout}"
    );
    let routes = report["api"]["routes"].as_array().expect("routes array");
    assert!(routes.iter().all(|route| route["ok"] == true), "{stdout}");
    let state_route = routes
        .iter()
        .find(|route| route["route"] == "GET /state")
        .unwrap_or_else(|| panic!("GET /state route missing: {stdout}"));
    assert_eq!(state_route["path"], "/state");
    assert_eq!(state_route["status"], 200);
    assert_eq!(
        state_route["samplesMs"].as_array().map(Vec::len),
        Some(2),
        "{stdout}"
    );
    let skipped = report["api"]["skippedRoutes"]
        .as_array()
        .expect("skippedRoutes");
    assert!(
        skipped.iter().any(|route| route == "POST /increment"),
        "{stdout}"
    );

    // The shared service is untouched: same pid, same state file, still
    // answering on its own port.
    assert_eq!(
        std::fs::read_to_string(home.state()).expect("read state after bench"),
        raw_before,
        "bench rewrote the shared service state file"
    );
    assert_eq!(state_pid(&home.state()), Some(pid));
    assert!(
        AppUrl::parse(url.trim()).reachable(),
        "the shared service stopped answering after bench"
    );

    // Human summary is readable and names every measured section.
    let (code, stdout, stderr) =
        future(home.path(), &["app", "bench", "demo", "--iterations", "1"]);
    assert_eq!(code, Some(0), "bench failed:\n{stdout}{stderr}");
    assert!(stdout.contains("list"), "{stdout}");
    assert!(stdout.contains("open"), "{stdout}");
    assert!(stdout.contains("GET /state"), "{stdout}");
    assert!(stdout.contains("p95"), "{stdout}");
    assert!(stdout.contains("p99"), "{stdout}");
    assert!(stdout.contains("Benchmark: ok"), "{stdout}");

    // A saved `--json` report can be the baseline for a later run, in both
    // human and JSON output, naming list/open and each measured route.
    let baseline_path = home.path().join("bench-baseline.json");
    std::fs::write(
        &baseline_path,
        serde_json::to_string_pretty(&report).expect("serialize baseline"),
    )
    .expect("write baseline");
    let baseline = baseline_path.to_str().expect("utf-8 baseline path");
    let (code, stdout, stderr) = future(
        home.path(),
        &[
            "app",
            "bench",
            "demo",
            "--iterations",
            "1",
            "--baseline",
            baseline,
        ],
    );
    assert_eq!(code, Some(0), "bench --baseline failed:\n{stdout}{stderr}");
    assert!(stdout.contains("Baseline comparison"), "{stdout}");
    assert!(stdout.contains("hot median"), "{stdout}");
    assert!(stdout.contains("GET /state"), "{stdout}");

    let (code, stdout, stderr) = future(
        home.path(),
        &[
            "app",
            "bench",
            "demo",
            "--iterations",
            "1",
            "--baseline",
            baseline,
            "--json",
        ],
    );
    assert_eq!(
        code,
        Some(0),
        "bench --baseline --json failed:\n{stdout}{stderr}"
    );
    let compared: serde_json::Value = serde_json::from_str(&stdout).expect("bench json");
    assert!(
        compared["baseline"]["list"]["hotMedian"]["baselineMs"].is_f64(),
        "{stdout}"
    );
    assert!(
        compared["baseline"]["open"]["cold"]["deltaMs"].is_f64(),
        "{stdout}"
    );
    assert!(
        compared["baseline"]["api"]["health"]["hotMedian"]["currentMs"].is_f64(),
        "{stdout}"
    );
    let compared_routes = compared["baseline"]["api"]["routes"]
        .as_array()
        .expect("baseline routes");
    let state = compared_routes
        .iter()
        .find(|route| route["path"] == "/state")
        .expect("GET /state baseline delta");
    assert_eq!(state["baselinePresent"], true);
    assert_eq!(state["currentPresent"], true);
    assert!(state["hotMedian"]["deltaMs"].is_f64(), "{stdout}");

    service.close();
}

#[test]
fn status_help_and_no_service_errors() {
    let home = Home::new("status-help");
    let (code, stdout, _) = future(home.path(), &["app", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("status [<id>...]"), "{stdout}");

    let (code, stdout, _) = future(home.path(), &["app", "status", "--help"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("future app status"), "{stdout}");
    assert!(stdout.contains("--json"), "{stdout}");

    let (code, stdout, stderr) = future(home.path(), &["app", "status"]);
    assert_ne!(code, Some(0), "status without a service must fail");
    let error = format!("{stdout}{stderr}");
    assert!(error.contains("app service is not running"), "{error}");
    assert!(error.contains("future app open"), "{error}");

    let (code, stdout, stderr) = future(home.path(), &["app", "status", "--json"]);
    assert_ne!(code, Some(0), "status --json without a service must fail");
    assert!(format!("{stdout}{stderr}").contains("app service is not running"));
    assert!(
        !home.state().exists(),
        "status must not start a service or write {}",
        home.state().display()
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "status", "--bogus"]);
    assert_ne!(code, Some(0));
    assert!(
        format!("{stdout}{stderr}").contains("unknown option"),
        "{stdout}{stderr}"
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "status", "../bad"]);
    assert_ne!(code, Some(0));
    assert!(
        format!("{stdout}{stderr}").contains("invalid app id"),
        "{stdout}{stderr}"
    );

    // An unknown app is a disk fact: it fails as unknown even with no service.
    let (code, stdout, stderr) = future(home.path(), &["app", "status", "ghost"]);
    assert_ne!(code, Some(0));
    let error = format!("{stdout}{stderr}");
    assert!(
        error.contains("ghost") && error.contains("does not exist"),
        "{error}"
    );
}

#[test]
fn status_reports_live_host_state_json_and_human() {
    let home = Home::new("status-live");
    if !runtime_available(home.path()) {
        eprintln!("skipping: no Node.js 22.6+ or Bun found, so no app host can start");
        return;
    }
    let (code, _, stderr) = future(home.path(), &["app", "new", "demo", "--title", "Demo"]);
    assert_eq!(code, Some(0), "app new demo failed: {stderr}");
    let data_file = home
        .path()
        .join(".future")
        .join("apps")
        .join("demo")
        .join("data")
        .join("blob.bin");
    std::fs::write(&data_file, vec![b'x'; 2048]).expect("write demo data");
    let heavy_manifest = serde_json::json!({
        "id": "heavy",
        "title": "Heavy",
        "backend": "server.ts",
        "isolate": true,
    });
    write_app_files(
        home.path(),
        "heavy",
        &heavy_manifest,
        "export const routes = { \"GET /ping\": () => ({ ok: true }) };\n",
    );

    let (code, url, stderr) = future(home.path(), &["app", "open", "demo"]);
    assert_eq!(code, Some(0), "app open failed: {stderr}");
    assert!(!url.trim().is_empty());
    let pid = state_pid(&home.state()).unwrap_or_else(|| {
        panic!(
            "no service pid recorded in {} after `app open`",
            home.state().display()
        )
    });
    let service = Service {
        pid,
        state: home.state(),
    };

    // Load the in-process backend and spawn the isolated app's worker through
    // the live service, so the status snapshot has real state to report.
    let (code, _, stderr) = future(home.path(), &["app", "api", "demo"]);
    assert_eq!(code, Some(0), "demo api failed: {stderr}");
    let (code, _, stderr) = future(home.path(), &["app", "api", "heavy"]);
    assert_eq!(code, Some(0), "heavy api failed: {stderr}");

    let (code, stdout, stderr) = future(home.path(), &["app", "status", "demo", "heavy", "--json"]);
    assert_eq!(code, Some(0), "status --json failed:\n{stdout}{stderr}");
    let status: serde_json::Value = serde_json::from_str(&stdout).expect("status json");
    assert_eq!(status["server"]["running"], true);
    assert_eq!(status["server"]["pid"], pid);
    assert!(
        status["server"]["port"].as_u64().unwrap_or(0) > 0,
        "{stdout}"
    );
    assert!(status["server"]["startedAt"].as_u64().is_some(), "{stdout}");
    assert_eq!(status["caches"]["route"]["budgetEntries"], 64);
    assert_eq!(status["caches"]["route"]["budgetAppBytes"], 4 * 1024 * 1024);
    assert_eq!(
        status["caches"]["route"]["budgetTotalBytes"],
        32 * 1024 * 1024
    );
    assert_eq!(status["caches"]["html"]["budgetEntries"], 32);
    assert_eq!(status["caches"]["html"]["budgetBytes"], 8 * 1024 * 1024);
    assert_eq!(status["caches"]["remoteResource"]["budgetEntries"], 16);
    assert_eq!(
        status["caches"]["remoteResource"]["budgetBytes"],
        16 * 1024 * 1024
    );
    for bucket in ["route", "html", "remoteResource"] {
        assert!(
            status["caches"][bucket]["entries"].as_u64().is_some(),
            "{bucket}: {stdout}"
        );
        assert!(
            status["caches"][bucket]["bytes"].as_u64().is_some(),
            "{bucket}: {stdout}"
        );
    }
    assert!(
        status["idle"]["thresholdMs"].as_u64().unwrap_or(0) > 0,
        "{stdout}"
    );
    assert!(status["idle"]["unloaded"].as_u64().is_some(), "{stdout}");
    assert!(status["idle"]["dbsClosed"].as_u64().is_some(), "{stdout}");
    let loaded: Vec<&str> = status["idle"]["loadedApps"]
        .as_array()
        .expect("loadedApps array")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(loaded.contains(&"demo"), "{stdout}");
    assert!(loaded.contains(&"heavy"), "{stdout}");
    assert_eq!(status["isolation"]["enabled"], true);
    assert_eq!(status["isolation"]["idleMs"], 60000);
    let workers: Vec<&str> = status["isolation"]["workers"]
        .as_array()
        .expect("workers array")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(workers.contains(&"heavy"), "{stdout}");
    assert!(
        status["isolation"]["spawns"].as_u64().unwrap_or(0) >= 1,
        "{stdout}"
    );
    for key in ["requests", "crashes", "idleExits", "fallbacks"] {
        assert!(
            status["isolation"][key].as_u64().is_some(),
            "{key}: {stdout}"
        );
    }

    let apps = status["apps"].as_array().expect("apps array");
    assert_eq!(apps.len(), 2, "{stdout}");
    let demo = apps
        .iter()
        .find(|app| app["id"] == "demo")
        .unwrap_or_else(|| panic!("demo missing from status: {stdout}"));
    assert_eq!(demo["title"], "Demo");
    assert_eq!(demo["status"], "ok");
    assert_eq!(demo["draft"], true);
    assert_eq!(demo["hasBackend"], true);
    assert_eq!(demo["ok"], true);
    assert_eq!(demo["isolated"], false);
    assert_eq!(demo["loaded"], true);
    assert_eq!(demo["workerRunning"], false);
    assert!(
        demo["data"]["bytes"].as_u64().unwrap_or(0) >= 2048,
        "{stdout}"
    );
    assert!(demo["data"]["files"].as_u64().unwrap_or(0) >= 1, "{stdout}");
    let demo_data_path = demo["data"]["path"].as_str().unwrap_or("");
    assert!(
        Path::new(demo_data_path).ends_with(Path::new("demo").join("data")),
        "path {demo_data_path}: {stdout}"
    );
    let heavy = apps
        .iter()
        .find(|app| app["id"] == "heavy")
        .unwrap_or_else(|| panic!("heavy missing from status: {stdout}"));
    assert_eq!(heavy["status"], "ok");
    assert_eq!(heavy["ok"], true);
    assert_eq!(heavy["isolated"], true);
    assert_eq!(heavy["loaded"], true);
    assert_eq!(heavy["workerRunning"], true);

    // With no ids every app is listed; the human summary is concise but names
    // the service, app rows and the cache/idle/worker sections.
    let (code, stdout, stderr) = future(home.path(), &["app", "status"]);
    assert_eq!(code, Some(0), "status failed:\n{stdout}{stderr}");
    assert!(
        stdout.contains("demo") && stdout.contains("heavy"),
        "{stdout}"
    );
    assert!(stdout.contains("App service"), "{stdout}");
    assert!(
        stdout.contains("Caches") && stdout.contains("Idle") && stdout.contains("Worker"),
        "{stdout}"
    );

    let (code, stdout, stderr) = future(home.path(), &["app", "status", "demo"]);
    assert_eq!(code, Some(0), "single-app status failed: {stdout}{stderr}");
    assert!(stdout.contains("Demo"), "{stdout}");
    assert!(!stdout.contains("Heavy"), "{stdout}");

    // Unknown apps fail clearly even when the service is live.
    let (code, stdout, stderr) = future(home.path(), &["app", "status", "ghost"]);
    assert_ne!(code, Some(0));
    let error = format!("{stdout}{stderr}");
    assert!(
        error.contains("ghost") && error.contains("does not exist"),
        "{error}"
    );
    let (code, stdout, stderr) = future(home.path(), &["app", "status", "demo", "ghost"]);
    assert_ne!(code, Some(0));
    assert!(format!("{stdout}{stderr}").contains("ghost"));

    service.close();
}
