//! `future app` — create, inspect and serve the desktop's local apps.
//!
//! The desktop owns the running service; this command is a client of the same
//! files and the same supervisor, so an agent can scaffold a app, validate it
//! end to end, and hand the user a working entry without a GUI.

use crate::help;
use crate::output::Output;
use future_host::apps;
use serde_json::json;

type Result<T> = std::result::Result<T, String>;

const USAGE: &str =
    "future app <list|status|new|check|open|api|actions|action|pin|unpin|rm|serve|doctor|logs|history|rollback|bench|skill> [args]";

/// Parse the group and dispatch. Unknown flags are refused here rather than
/// ignored: a typo must not create or delete a app.
pub async fn app(command: Option<&str>, rest: &[String], out: &Output) -> Result<()> {
    let command = match command {
        None | Some("--help" | "-h") => {
            out.log(help::APP_HELP);
            return Ok(());
        }
        Some(command) => command,
    };
    match command {
        "list" => list(rest, out),
        "status" => status_cmd(rest, out),
        "new" => create(rest, out),
        "check" => check(rest, out),
        "open" => open(rest, out),
        "api" => api(rest, out),
        "actions" => actions_cmd(rest, out),
        "action" => action_cmd(rest, out),
        "pin" => pin(rest, out, true),
        "unpin" => pin(rest, out, false),
        "rm" => remove(rest, out).await,
        "serve" => serve(rest, out),
        "doctor" => doctor(rest, out),
        "logs" => logs(rest, out),
        "history" => history(rest, out),
        "rollback" => rollback(rest, out),
        "bench" => bench(rest, out),
        "skill" => install_skill(rest, out),
        other => Err(format!("unknown app command {other:?}\n\n{USAGE}")),
    }
}

fn positional(rest: &[String]) -> Vec<&str> {
    rest.iter()
        .filter(|arg| !arg.starts_with('-'))
        .map(String::as_str)
        .collect()
}

fn has(rest: &[String], flag: &str) -> bool {
    rest.iter().any(|arg| arg == flag)
}

fn value<'a>(rest: &'a [String], flag: &str) -> Option<&'a str> {
    let index = rest.iter().position(|arg| arg == flag)?;
    rest.get(index + 1).map(String::as_str)
}

fn list(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_LIST_HELP);
        return Ok(());
    }
    let snapshot = apps::list();
    if has(rest, "--json") {
        out.log(&serde_json::to_string_pretty(&snapshot).map_err(|error| error.to_string())?);
        return Ok(());
    }
    if snapshot.apps.is_empty() {
        out.log("No apps yet. Create one with:\n  future app new <id> --title \"...\"");
        return Ok(());
    }
    out.log(&format!("{:<24} {:<10} {}", "ID", "STATE", "TITLE"));
    for app in &snapshot.apps {
        let state = if app.draft {
            "draft"
        } else {
            match app.status {
                apps::AppStatus::Ok => "ok",
                apps::AppStatus::Invalid => "invalid",
                apps::AppStatus::BackendError => "error",
            }
        };
        out.log(&format!(
            "{:<24} {:<10} {}{}",
            app.id,
            state,
            app.title,
            if app.pinned { "  [pinned]" } else { "" }
        ));
        if let Some(error) = &app.error {
            out.log(&format!("  {error}"));
        }
    }
    if snapshot.server_running {
        out.log("\nApp service: running");
    } else {
        out.log("\nApp service: not running");
    }
    Ok(())
}

fn status_cmd(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_STATUS_HELP);
        return Ok(());
    }
    let mut ids: Vec<String> = Vec::new();
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--json" => json = true,
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown option {other}\n\n{}",
                    help::APP_STATUS_HELP
                ))
            }
            other => ids.push(other.to_string()),
        }
    }
    let status = apps::status::status(&ids)?;
    if json {
        out.log(&serde_json::to_string_pretty(&status).map_err(|error| error.to_string())?);
        return Ok(());
    }
    print_status(&status, out);
    Ok(())
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let value = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if value < KIB * KIB {
        format!("{:.1} KiB", value / KIB)
    } else if value < KIB * KIB * KIB {
        format!("{:.1} MiB", value / (KIB * KIB))
    } else {
        format!("{:.1} GiB", value / (KIB * KIB * KIB))
    }
}

fn format_duration(ms: u64) -> String {
    if ms == 0 {
        "off".to_string()
    } else if ms.is_multiple_of(60_000) {
        format!("{}m", ms / 60_000)
    } else if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn join_ids(ids: &[String]) -> String {
    if ids.is_empty() {
        "-".to_string()
    } else {
        ids.join(", ")
    }
}

fn print_status(status: &apps::status::AppsStatus, out: &Output) {
    let server = &status.server;
    out.log(&format!(
        "App service  running (pid {}, port {})",
        server
            .pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "-".to_string()),
        server
            .port
            .map(|port| port.to_string())
            .unwrap_or_else(|| "-".to_string())
    ));
    if status.apps.is_empty() {
        out.log("No apps.");
    } else {
        out.log(&format!(
            "{:<20} {:<13} {:<6} {:<7} {:<7} {:<9} {:<10} TITLE",
            "ID", "STATE", "DRAFT", "LOADED", "WORKER", "ISOLATED", "DATA"
        ));
        for app in &status.apps {
            let state = match app.status {
                apps::AppStatus::Ok => "ok",
                apps::AppStatus::Invalid => "invalid",
                apps::AppStatus::BackendError => "backend-error",
            };
            out.log(&format!(
                "{:<20} {:<13} {:<6} {:<7} {:<7} {:<9} {:<10} {}",
                app.id,
                state,
                yes_no(app.draft),
                yes_no(app.loaded),
                yes_no(app.worker_running),
                yes_no(app.isolated),
                format_bytes(app.data.bytes),
                app.title
            ));
            if let Some(error) = &app.error {
                out.log(&format!("  {error}"));
            }
        }
    }
    let caches = &status.caches;
    out.log(&format!(
        "Caches       route {} entries / {} (max {} entries, {} per app, {} total); html {} entries / {} (max {} entries, {}); remote-resource {} entries / {} (max {} entries, {})",
        caches.route.entries,
        format_bytes(caches.route.bytes),
        caches.route.budget_entries,
        format_bytes(caches.route.budget_app_bytes),
        format_bytes(caches.route.budget_total_bytes),
        caches.html.entries,
        format_bytes(caches.html.bytes),
        caches.html.budget_entries,
        format_bytes(caches.html.budget_bytes),
        caches.remote_resource.entries,
        format_bytes(caches.remote_resource.bytes),
        caches.remote_resource.budget_entries,
        format_bytes(caches.remote_resource.budget_bytes),
    ));
    let idle = &status.idle;
    out.log(&format!(
        "Idle         threshold {}; unloaded {}; dbs closed {}; loaded: {}",
        format_duration(idle.threshold_ms),
        idle.unloaded,
        idle.dbs_closed,
        join_ids(&idle.loaded_apps)
    ));
    let isolation = &status.isolation;
    out.log(&format!(
        "Worker       {}; idle {}; active: {}; spawns {}; requests {}; crashes {}; idle exits {}; fallbacks {}",
        if isolation.enabled {
            "enabled"
        } else {
            "disabled"
        },
        format_duration(isolation.idle_ms),
        join_ids(&isolation.workers),
        isolation.spawns,
        isolation.requests,
        isolation.crashes,
        isolation.idle_exits,
        isolation.fallbacks
    ));
}

fn create(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_NEW_HELP);
        return Ok(());
    }
    let id = positional(rest)
        .first()
        .copied()
        .ok_or_else(|| format!("missing app id\n\n{}", help::APP_NEW_HELP))?;
    let title = value(rest, "--title")
        .ok_or_else(|| format!("missing --title\n\n{}", help::APP_NEW_HELP))?;
    let description = value(rest, "--description");
    let dir = apps::create(id, title, description)?;
    out.log(&format!(
        "Created app {id} at {}\n\nNext: edit index.html / app.js / server.ts, then run\n  future app check {id}\n\nIt appears under Apps in the desktop once the service rescans.",
        dir.display()
    ));
    Ok(())
}

fn check(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_CHECK_HELP);
        return Ok(());
    }
    // `check [<id>...]` is what the help and the app skill promise: every id
    // on the command line is checked, and the exit code answers for all of
    // them. Taking only the first one made `check a b` silently drop `b`.
    let ids: Vec<String> = {
        let given = positional(rest);
        if given.is_empty() {
            apps::list().apps.into_iter().map(|app| app.id).collect()
        } else {
            given.into_iter().map(str::to_string).collect()
        }
    };
    if ids.is_empty() {
        out.log("No apps to check.");
        return Ok(());
    }
    let mut failed = 0;
    let mut reports = Vec::new();
    for id in &ids {
        let report = apps::check(id);
        if !report.ok {
            failed += 1;
        }
        if !has(rest, "--json") {
            out.log(&format!(
                "{:<24} {}",
                report.id,
                if report.ok { "ok" } else { "FAILED" }
            ));
            if let Some(status) = report.entry_status {
                let ms = report
                    .entry_ms
                    .map(|ms| format!(" ({ms} ms)"))
                    .unwrap_or_default();
                out.log(&format!("  entry      HTTP {status}{ms}"));
            }
            if let Some(status) = report.backend_status {
                let ms = report
                    .backend_ms
                    .map(|ms| format!(" ({ms} ms)"))
                    .unwrap_or_default();
                out.log(&format!("  backend    HTTP {status}{ms}"));
            }
            if !report.routes.is_empty() {
                out.log(&format!("  routes     {}", report.routes.join(", ")));
            }
            for route in &report.declared_routes {
                let label = if route.kind == "widget" {
                    "widget".to_string()
                } else {
                    format!("action {}", route.id)
                };
                if route.ok {
                    out.log(&format!(
                        "  declared   {} {} {} ok",
                        label, route.method, route.path
                    ));
                } else {
                    out.log(&format!(
                        "  declared   {} {} {} FAILED: {}",
                        label,
                        route.method,
                        route.path,
                        route.error.as_deref().unwrap_or("failed")
                    ));
                }
            }
            if report.draft {
                out.log(
                    "  draft      true — set \"draft\": false in app.json when the app is ready",
                );
            }
            if let Some(error) = &report.error {
                out.log(&format!("  error      {error}"));
            }
        }
        reports.push(report);
    }
    if has(rest, "--json") {
        out.log(
            &serde_json::to_string_pretty(&json!({ "reports": reports }))
                .map_err(|error| error.to_string())?,
        );
    }
    if failed > 0 {
        out.set_exit_code(1);
    }
    Ok(())
}

fn open(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_OPEN_HELP);
        return Ok(());
    }
    let id = positional(rest)
        .first()
        .copied()
        .ok_or_else(|| format!("missing app id\n\n{}", help::APP_OPEN_HELP))?;
    // The service must outlive this command: the printed URL is opened later,
    // in a browser.
    let url = apps::server::open_detached(id, None)?;
    out.log(&url);
    Ok(())
}

fn api(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_API_HELP);
        return Ok(());
    }
    // `--method` and `--data` take a value, which must not be mistaken for the
    // app id or the path.
    let mut words: Vec<&str> = Vec::new();
    let mut index = 0;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--method" || arg == "--data" {
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        words.push(arg);
        index += 1;
    }
    let id = words
        .first()
        .copied()
        .ok_or_else(|| format!("missing app id\n\n{}", help::APP_API_HELP))?;
    let path = words.get(1).copied().unwrap_or("");
    let method = value(rest, "--method").unwrap_or("GET");
    let data = value(rest, "--data");
    if let Some(data) = data {
        if serde_json::from_str::<serde_json::Value>(data).is_err() {
            return Err("--data must be valid JSON".to_string());
        }
    }
    let call = apps::api(id, method, path, data)?;
    let text = call.text();
    if !(200..300).contains(&call.status) {
        let shown = if path.is_empty() { "/__health" } else { path };
        return Err(format!(
            "{} {} -> HTTP {}\n{}",
            method.to_ascii_uppercase(),
            shown,
            call.status,
            text.trim_end()
        ));
    }
    if has(rest, "--raw") {
        out.log(text.trim_end_matches(['\r', '\n']));
        return Ok(());
    }
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value) => {
            out.log(&serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?)
        }
        Err(_) => out.log(text.trim_end_matches(['\r', '\n'])),
    }
    Ok(())
}

fn actions_cmd(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_ACTIONS_HELP);
        return Ok(());
    }
    let mut id: Option<&str> = None;
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--json" => json = true,
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown option {other}\n\n{}",
                    help::APP_ACTIONS_HELP
                ))
            }
            other => {
                if id.replace(other).is_some() {
                    return Err(format!(
                        "unexpected argument {other:?}\n\n{}",
                        help::APP_ACTIONS_HELP
                    ));
                }
            }
        }
    }
    let id = id.ok_or_else(|| format!("missing app id\n\n{}", help::APP_ACTIONS_HELP))?;
    let actions = apps::actions::actions(id)?;
    if json {
        out.log(&serde_json::to_string_pretty(&actions).map_err(|error| error.to_string())?);
        return Ok(());
    }
    if actions.is_empty() {
        out.log(&format!("App {id} declares no actions."));
        return Ok(());
    }
    out.log(&format!("{:<20} {:<7} {}", "ID", "METHOD", "PATH"));
    for action in &actions {
        out.log(&format!(
            "{:<20} {:<7} {}",
            action.id,
            action.method.trim().to_ascii_uppercase(),
            action.path
        ));
        if let Some(title) = &action.title {
            out.log(&format!("  {title}"));
        }
        if let Some(description) = &action.description {
            out.log(&format!("  {description}"));
        }
    }
    Ok(())
}

fn action_cmd(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_ACTION_HELP);
        return Ok(());
    }
    let mut words: Vec<&str> = Vec::new();
    let mut body: Option<&str> = None;
    let mut raw = false;
    let mut index = 0;
    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--json-body" => {
                let value = rest.get(index + 1).ok_or_else(|| {
                    format!(
                        "--json-body needs a JSON value\n\n{}",
                        help::APP_ACTION_HELP
                    )
                })?;
                body = Some(value);
                index += 2;
            }
            "--raw" => {
                raw = true;
                index += 1;
            }
            other if other.starts_with('-') => {
                return Err(format!(
                    "unknown option {other}\n\n{}",
                    help::APP_ACTION_HELP
                ));
            }
            other => {
                words.push(other);
                index += 1;
            }
        }
    }
    let id = words
        .first()
        .copied()
        .ok_or_else(|| format!("missing app id\n\n{}", help::APP_ACTION_HELP))?;
    let action = words
        .get(1)
        .copied()
        .ok_or_else(|| format!("missing action id\n\n{}", help::APP_ACTION_HELP))?;
    if words.len() > 2 {
        return Err(format!(
            "unexpected argument {:?}\n\n{}",
            words[2],
            help::APP_ACTION_HELP
        ));
    }
    let call = apps::actions::call(id, action, body)?;
    let text = call.text();
    if !call.ok() {
        return Err(format!(
            "{} {} -> HTTP {}\n{}",
            call.action.method.trim().to_ascii_uppercase(),
            call.action.path,
            call.status,
            text.trim_end()
        ));
    }
    if raw {
        out.log(text.trim_end_matches(['\r', '\n']));
        return Ok(());
    }
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value) => {
            out.log(&serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?)
        }
        Err(_) => out.log(text.trim_end_matches(['\r', '\n'])),
    }
    Ok(())
}

fn pin(rest: &[String], out: &Output, pinned: bool) -> Result<()> {
    let id = positional(rest)
        .first()
        .copied()
        .ok_or_else(|| "missing app id".to_string())?;
    apps::set_pinned(id, pinned)?;
    out.log(&format!(
        "{} {id}",
        if pinned { "Pinned" } else { "Unpinned" }
    ));
    Ok(())
}

async fn remove(rest: &[String], out: &Output) -> Result<()> {
    let id = positional(rest)
        .first()
        .copied()
        .ok_or_else(|| "missing app id".to_string())?;
    let dir = apps::manifest::app_dir(&apps::manifest::root(), id);
    if !has(rest, "--yes") {
        return Err(format!(
            "refusing to delete {} without --yes",
            dir.display()
        ));
    }
    let report = apps::remove(id).await?;
    out.log(&format!("Removed {}", report.directory));
    if report.workspace_deleted {
        out.log(&format!(
            "  workspace        removed ({} conversation(s))",
            report.conversations_deleted
        ));
    }
    if report.tasks_deleted > 0 {
        out.log(&format!(
            "  scheduled tasks  {} removed",
            report.tasks_deleted
        ));
    }
    Ok(())
}

fn serve(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_SERVE_HELP);
        return Ok(());
    }
    let port = value(rest, "--port")
        .map(str::parse::<u16>)
        .transpose()
        .map_err(|_| "--port must be a number".to_string())?
        .unwrap_or(0);
    apps::server::serve_foreground(port)?;
    out.log("App service stopped.");
    Ok(())
}

fn doctor(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_DOCTOR_HELP);
        return Ok(());
    }
    let report = apps::server::doctor();
    if has(rest, "--json") {
        out.log(&serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?);
    } else {
        out.log(&format!("Apps root   {}", report.root));
        out.log(&format!("Runtime       {}", report.runtime_path));
        match &report.interpreter {
            Some(runtime) => out.log(&format!(
                "Interpreter   {} ({}) {}",
                runtime.program, runtime.kind, runtime.version
            )),
            None => out.log("Interpreter   not found"),
        }
        if let Some(error) = &report.error {
            out.log(&format!("Error         {error}"));
        }
        match &report.server {
            Some(server) => out.log(&format!(
                "Service       {} (port {})",
                server.url, server.port
            )),
            None => out.log("Service       not running in this process"),
        }
        out.log(&format!("Log           {}", report.log));
    }
    if report.interpreter.is_none() {
        out.set_exit_code(1);
    }
    Ok(())
}

fn history(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_HISTORY_HELP);
        return Ok(());
    }
    // `--lines` takes a value that must not be mistaken for the app id.
    let mut id: Option<&str> = None;
    let mut lines = apps::DEFAULT_HISTORY_LIMIT;
    let mut index = 0;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--lines" {
            let raw = rest
                .get(index + 1)
                .ok_or_else(|| "--lines needs a number".to_string())?;
            lines = raw
                .parse::<usize>()
                .ok()
                .filter(|value| *value > 0)
                .ok_or_else(|| "--lines must be a positive number".to_string())?;
            index += 2;
            continue;
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        if id.is_none() {
            id = Some(arg);
        }
        index += 1;
    }
    let id = id.ok_or_else(|| format!("missing app id\n\n{}", help::APP_HISTORY_HELP))?;
    let commits = apps::history(id, lines)?;
    if has(rest, "--json") {
        out.log(&serde_json::to_string_pretty(&commits).map_err(|error| error.to_string())?);
        return Ok(());
    }
    if commits.is_empty() {
        out.log(&format!("No history yet for {id}."));
        return Ok(());
    }
    for commit in &commits {
        out.log(&format!(
            "{}  {}  {}  {}",
            commit.short_sha, commit.time, commit.author, commit.subject
        ));
        for line in commit.body.lines() {
            out.log(&format!("    {line}"));
        }
    }
    Ok(())
}

fn rollback(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_ROLLBACK_HELP);
        return Ok(());
    }
    let words = positional(rest);
    let id = words
        .first()
        .copied()
        .ok_or_else(|| format!("missing app id\n\n{}", help::APP_ROLLBACK_HELP))?;
    let commit = words
        .get(1)
        .copied()
        .ok_or_else(|| format!("missing commit\n\n{}", help::APP_ROLLBACK_HELP))?;
    let apply = has(rest, "--yes");
    let report = apps::rollback(id, commit, apply)?;
    let target = format!("{} ({})", report.target_short, report.target_subject);
    if report.files.is_empty() {
        out.log(&format!(
            "{id} already matches {target}; nothing to roll back."
        ));
        return Ok(());
    }
    if !apply {
        out.log(&format!("Dry run: roll back {id} to {target}"));
        for change in &report.files {
            out.log(&format!("  {:<9} {}", change.status, change.path));
        }
        out.log("No files changed. Re-run with --yes to apply.");
        return Ok(());
    }
    out.log(&format!("Rolled back {id} to {target}"));
    for change in &report.files {
        out.log(&format!("  {:<9} {}", change.status, change.path));
    }
    if let Some(commit) = &report.commit {
        let short = &commit[..commit.len().min(7)];
        out.log(&format!("Recorded as commit {short}."));
    }
    Ok(())
}

/// Measure list, open and API latency against a private app host, cold and
/// hot, without touching the shared service.
fn bench(rest: &[String], out: &Output) -> Result<()> {
    use future_host::apps::bench::{
        BenchOptions, DEFAULT_BENCH_ITERATIONS, DEFAULT_BENCH_TIMEOUT_MS, MAX_BENCH_ITERATIONS,
        MAX_BENCH_TIMEOUT_MS,
    };
    if has(rest, "--help") {
        out.log(help::APP_BENCH_HELP);
        return Ok(());
    }
    // `--iterations` and `--timeout` take values that must not be mistaken for
    // the app id.
    let mut words: Vec<&str> = Vec::new();
    let mut iterations = DEFAULT_BENCH_ITERATIONS;
    let mut timeout_ms = DEFAULT_BENCH_TIMEOUT_MS;
    let mut baseline_path: Option<String> = None;
    let mut index = 0;
    while index < rest.len() {
        let arg = rest[index].as_str();
        match arg {
            "--iterations" => {
                let raw = rest
                    .get(index + 1)
                    .ok_or_else(|| "--iterations needs a number".to_string())?;
                iterations = raw
                    .parse::<usize>()
                    .ok()
                    .filter(|value| (1..=MAX_BENCH_ITERATIONS).contains(value))
                    .ok_or_else(|| {
                        format!("--iterations must be between 1 and {MAX_BENCH_ITERATIONS}")
                    })?;
                index += 2;
                continue;
            }
            "--timeout" => {
                let raw = rest
                    .get(index + 1)
                    .ok_or_else(|| "--timeout needs a number of milliseconds".to_string())?;
                timeout_ms = raw
                    .parse::<u64>()
                    .ok()
                    .filter(|value| (1..=MAX_BENCH_TIMEOUT_MS).contains(value))
                    .ok_or_else(|| {
                        format!("--timeout must be between 1 and {MAX_BENCH_TIMEOUT_MS} ms")
                    })?;
                index += 2;
                continue;
            }
            "--baseline" => {
                let raw = rest
                    .get(index + 1)
                    .ok_or_else(|| "--baseline needs a JSON report path".to_string())?;
                baseline_path = Some(raw.clone());
                index += 2;
                continue;
            }
            _ => {}
        }
        if arg.starts_with('-') {
            index += 1;
            continue;
        }
        words.push(arg);
        index += 1;
    }
    let id = words
        .first()
        .copied()
        .ok_or_else(|| format!("missing app id\n\n{}", help::APP_BENCH_HELP))?;
    let report = apps::bench::run(
        id,
        &BenchOptions {
            iterations,
            timeout_ms,
        },
    )?;
    let comparison = match baseline_path.as_deref() {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("reading baseline {path}: {error}"))?;
            let baseline: serde_json::Value = serde_json::from_str(&text)
                .map_err(|error| format!("parsing baseline {path}: {error}"))?;
            Some(apps::bench::compare_to_baseline(&report, &baseline)?)
        }
        None => None,
    };
    if has(rest, "--json") {
        let mut value = serde_json::to_value(&report).map_err(|error| error.to_string())?;
        if let Some(comparison) = &comparison {
            value["baseline"] =
                serde_json::to_value(comparison).map_err(|error| error.to_string())?;
        }
        out.log(&serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?);
    } else {
        out.log(&format!(
            "App {} — {} iteration(s), timeout {} ms, isolated {} {}",
            report.id,
            report.iterations,
            report.timeout_ms,
            report.runtime.kind,
            report.runtime.version
        ));
        out.log(&format!(
            "{:<18} cold {:>9.3} ms  hot median {:>9.3} ms  p95 {:>9.3} ms  p99 {:>9.3} ms  (min {:.3}, max {:.3})  apps {}",
            "list",
            report.list.timing.cold_ms,
            report.list.timing.hot_median_ms,
            report.list.timing.hot_p95_ms,
            report.list.timing.hot_p99_ms,
            report.list.timing.hot_min_ms,
            report.list.timing.hot_max_ms,
            report.list.apps
        ));
        out.log(&format!(
            "{:<18} cold {:>9.3} ms  hot median {:>9.3} ms  p95 {:>9.3} ms  p99 {:>9.3} ms  (min {:.3}, max {:.3})",
            "open",
            report.open.cold_ms,
            report.open.hot_median_ms,
            report.open.hot_p95_ms,
            report.open.hot_p99_ms,
            report.open.hot_min_ms,
            report.open.hot_max_ms
        ));
        if let Some(api) = &report.api {
            out.log(&format!(
                "{:<18} cold {:>9.3} ms  hot median {:>9.3} ms  p95 {:>9.3} ms  p99 {:>9.3} ms  (min {:.3}, max {:.3})",
                "api health",
                api.health.cold_ms,
                api.health.hot_median_ms,
                api.health.hot_p95_ms,
                api.health.hot_p99_ms,
                api.health.hot_min_ms,
                api.health.hot_max_ms
            ));
            for route in &api.routes {
                let cold = route
                    .cold_ms
                    .map(|value| format!("{value:>9.3} ms"))
                    .unwrap_or_else(|| "        —".to_string());
                let hot = route
                    .hot_median_ms
                    .map(|value| format!("{value:>9.3} ms"))
                    .unwrap_or_else(|| "        —".to_string());
                let bounds = match (
                    route.hot_p95_ms,
                    route.hot_p99_ms,
                    route.hot_min_ms,
                    route.hot_max_ms,
                ) {
                    (Some(p95), Some(p99), Some(min), Some(max)) => {
                        format!("  p95 {p95:.3}  p99 {p99:.3}  (min {min:.3}, max {max:.3})")
                    }
                    _ => String::new(),
                };
                let status = route
                    .status
                    .map(|code| format!("  HTTP {code}"))
                    .unwrap_or_default();
                out.log(&format!(
                    "{:<18} cold {cold}  hot median {hot}{bounds}{status}{}",
                    route.route,
                    if route.ok { "" } else { "  FAILED" }
                ));
                if let Some(error) = &route.error {
                    out.log(&format!("  {error}"));
                }
            }
            if !api.skipped_routes.is_empty() {
                out.log(&format!(
                    "skipped (non-GET)   {}",
                    api.skipped_routes.join(", ")
                ));
            }
        } else {
            out.log("api                (no backend)");
        }
        if let Some(comparison) = &comparison {
            out.log("");
            out.log("Baseline comparison (positive delta = slower):");
            print_latency_delta("list", &comparison.list, out);
            print_latency_delta("open", &comparison.open, out);
            if let Some(api) = &comparison.api {
                print_latency_delta("api health", &api.health, out);
                for route in &api.routes {
                    match (&route.cold, &route.hot_median) {
                        (cold, Some(hot)) => {
                            out.log(&format!(
                                "{:<18} hot median {:.3} -> {:.3} ms ({:+.3} ms, {})",
                                route.route,
                                hot.baseline_ms,
                                hot.current_ms,
                                hot.delta_ms,
                                format_delta_percent(hot.delta_percent)
                            ));
                            if let Some(cold) = cold {
                                out.log(&format!(
                                    "{:<18} cold       {:.3} -> {:.3} ms ({:+.3} ms, {})",
                                    "",
                                    cold.baseline_ms,
                                    cold.current_ms,
                                    cold.delta_ms,
                                    format_delta_percent(cold.delta_percent)
                                ));
                            }
                        }
                        (_, None) if !route.current_present => out.log(&format!(
                            "{:<18} removed (baseline hot median {:.3} ms)",
                            route.route,
                            route.baseline_hot_median_ms.unwrap_or(0.0)
                        )),
                        (_, None) if !route.baseline_present => out.log(&format!(
                            "{:<18} added (current hot median {:.3} ms)",
                            route.route,
                            route.current_hot_median_ms.unwrap_or(0.0)
                        )),
                        (_, None) => out.log(&format!(
                            "{:<18} no comparable hot result (baseline {:?}, current {:?})",
                            route.route, route.baseline_hot_median_ms, route.current_hot_median_ms
                        )),
                    }
                }
            }
        }
        out.log(if report.ok {
            "Benchmark: ok"
        } else {
            "Benchmark: FAILED"
        });
    }
    if !report.ok {
        out.set_exit_code(1);
    }
    Ok(())
}

fn format_delta_percent(percent: Option<f64>) -> String {
    percent
        .map(|value| format!("{value:+.1}%"))
        .unwrap_or_else(|| "n/a".to_string())
}

fn print_latency_delta(label: &str, delta: &future_host::apps::bench::LatencyDelta, out: &Output) {
    out.log(&format!(
        "{:<18} hot median {:.3} -> {:.3} ms ({:+.3} ms, {})",
        label,
        delta.hot_median.baseline_ms,
        delta.hot_median.current_ms,
        delta.hot_median.delta_ms,
        format_delta_percent(delta.hot_median.delta_percent)
    ));
    out.log(&format!(
        "{:<18} cold       {:.3} -> {:.3} ms ({:+.3} ms, {})",
        "",
        delta.cold.baseline_ms,
        delta.cold.current_ms,
        delta.cold.delta_ms,
        format_delta_percent(delta.cold.delta_percent)
    ));
}

/// Install the `future-app` skill into `~/.future/agent/skills/`, or print it.
///
/// The skill is what makes "创建一个 xxx 的面板" reach for this command instead of
/// hand-writing a page; it ships in the binary so its instructions always
/// describe the runtime that is actually running.
fn install_skill(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_SKILL_HELP);
        return Ok(());
    }
    if has(rest, "--print") {
        out.log(apps::skill::skill_source());
        return Ok(());
    }
    let (path, _) = apps::skill::install_skill().map_err(|error| error.to_string())?;
    out.log(&format!(
        "Installed the future-app skill at {}\n\nThe agent now uses it when asked to create or change an app.",
        path.display()
    ));
    Ok(())
}

fn logs(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::APP_LOGS_HELP);
        return Ok(());
    }
    let path = apps::server::log_file();
    let contents = std::fs::read_to_string(&path).unwrap_or_default();
    let lines = value(rest, "--lines")
        .map(str::parse::<usize>)
        .transpose()
        .map_err(|_| "--lines must be a number".to_string())?
        .unwrap_or(100);
    let tail: Vec<&str> = contents.lines().rev().take(lines).collect();
    for line in tail.into_iter().rev() {
        out.log(line);
    }
    if !has(rest, "--follow") {
        return Ok(());
    }
    let mut offset = contents.len();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let Ok(next) = std::fs::read_to_string(&path) else {
            continue;
        };
        if next.len() > offset {
            for line in next[offset..].lines() {
                out.log(line);
            }
            offset = next.len();
        }
    }
}
