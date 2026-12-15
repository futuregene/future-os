//! `future panel` — create, inspect and serve the desktop's local panels.
//!
//! The desktop owns the running service; this command is a client of the same
//! files and the same supervisor, so an agent can scaffold a panel, validate it
//! end to end, and hand the user a working entry without a GUI.

use crate::help;
use crate::output::Output;
use future_host::panels;
use serde_json::json;

type Result<T> = std::result::Result<T, String>;

const USAGE: &str =
    "future panel <list|new|check|open|api|pin|unpin|rm|serve|doctor|logs|skill> [args]";

/// Parse the group and dispatch. Unknown flags are refused here rather than
/// ignored: a typo must not create or delete a panel.
pub async fn panel(command: Option<&str>, rest: &[String], out: &Output) -> Result<()> {
    let command = match command {
        None | Some("--help" | "-h") => {
            out.log(help::PANEL_HELP);
            return Ok(());
        }
        Some(command) => command,
    };
    match command {
        "list" => list(rest, out),
        "new" => create(rest, out),
        "check" => check(rest, out),
        "open" => open(rest, out),
        "api" => api(rest, out),
        "pin" => pin(rest, out, true),
        "unpin" => pin(rest, out, false),
        "rm" => remove(rest, out).await,
        "serve" => serve(rest, out),
        "doctor" => doctor(rest, out),
        "logs" => logs(rest, out),
        "skill" => install_skill(rest, out),
        other => Err(format!("unknown panel command {other:?}\n\n{USAGE}")),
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
        out.log(help::PANEL_LIST_HELP);
        return Ok(());
    }
    let snapshot = panels::list();
    if has(rest, "--json") {
        out.log(&serde_json::to_string_pretty(&snapshot).map_err(|error| error.to_string())?);
        return Ok(());
    }
    if snapshot.panels.is_empty() {
        out.log("No panels yet. Create one with:\n  future panel new <id> --title \"...\"");
        return Ok(());
    }
    out.log(&format!("{:<24} {:<10} {}", "ID", "STATE", "TITLE"));
    for panel in &snapshot.panels {
        let state = if panel.draft {
            "draft"
        } else {
            match panel.status {
                panels::PanelStatus::Ok => "ok",
                panels::PanelStatus::Invalid => "invalid",
                panels::PanelStatus::BackendError => "error",
            }
        };
        out.log(&format!(
            "{:<24} {:<10} {}{}",
            panel.id,
            state,
            panel.title,
            if panel.pinned { "  [pinned]" } else { "" }
        ));
        if let Some(error) = &panel.error {
            out.log(&format!("  {error}"));
        }
    }
    if snapshot.server_running {
        out.log("\nPanel service: running");
    } else {
        out.log("\nPanel service: not running");
    }
    Ok(())
}

fn create(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::PANEL_NEW_HELP);
        return Ok(());
    }
    let id = positional(rest)
        .first()
        .copied()
        .ok_or_else(|| format!("missing panel id\n\n{}", help::PANEL_NEW_HELP))?;
    let title = value(rest, "--title")
        .ok_or_else(|| format!("missing --title\n\n{}", help::PANEL_NEW_HELP))?;
    let description = value(rest, "--description");
    let dir = panels::create(id, title, description)?;
    out.log(&format!(
        "Created panel {id} at {}\n\nNext: edit index.html / app.js / server.ts, then run\n  future panel check {id}\n\nIt appears under Panels in the desktop once the service rescans.",
        dir.display()
    ));
    Ok(())
}

fn check(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::PANEL_CHECK_HELP);
        return Ok(());
    }
    // `check [<id>...]` is what the help and the panel skill promise: every id
    // on the command line is checked, and the exit code answers for all of
    // them. Taking only the first one made `check a b` silently drop `b`.
    let ids: Vec<String> = {
        let given = positional(rest);
        if given.is_empty() {
            panels::list()
                .panels
                .into_iter()
                .map(|panel| panel.id)
                .collect()
        } else {
            given.into_iter().map(str::to_string).collect()
        }
    };
    if ids.is_empty() {
        out.log("No panels to check.");
        return Ok(());
    }
    let mut failed = 0;
    let mut reports = Vec::new();
    for id in &ids {
        let report = panels::check(id);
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
            if report.draft {
                out.log(
                    "  draft      true — set \"draft\": false in panel.json when the panel is ready",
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
        out.log(help::PANEL_OPEN_HELP);
        return Ok(());
    }
    let id = positional(rest)
        .first()
        .copied()
        .ok_or_else(|| format!("missing panel id\n\n{}", help::PANEL_OPEN_HELP))?;
    // The service must outlive this command: the printed URL is opened later,
    // in a browser.
    let url = panels::server::open_detached(id, None)?;
    out.log(&url);
    Ok(())
}

fn api(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::PANEL_API_HELP);
        return Ok(());
    }
    // `--method` and `--data` take a value, which must not be mistaken for the
    // panel id or the path.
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
        .ok_or_else(|| format!("missing panel id\n\n{}", help::PANEL_API_HELP))?;
    let path = words.get(1).copied().unwrap_or("");
    let method = value(rest, "--method").unwrap_or("GET");
    let data = value(rest, "--data");
    if let Some(data) = data {
        if serde_json::from_str::<serde_json::Value>(data).is_err() {
            return Err("--data must be valid JSON".to_string());
        }
    }
    let call = panels::api(id, method, path, data)?;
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

fn pin(rest: &[String], out: &Output, pinned: bool) -> Result<()> {
    let id = positional(rest)
        .first()
        .copied()
        .ok_or_else(|| "missing panel id".to_string())?;
    panels::set_pinned(id, pinned)?;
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
        .ok_or_else(|| "missing panel id".to_string())?;
    let dir = panels::manifest::panel_dir(&panels::manifest::root(), id);
    if !has(rest, "--yes") {
        return Err(format!(
            "refusing to delete {} without --yes",
            dir.display()
        ));
    }
    let report = panels::remove(id).await?;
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
        out.log(help::PANEL_SERVE_HELP);
        return Ok(());
    }
    let port = value(rest, "--port")
        .map(str::parse::<u16>)
        .transpose()
        .map_err(|_| "--port must be a number".to_string())?
        .unwrap_or(0);
    panels::server::serve_foreground(port)?;
    out.log("Panel service stopped.");
    Ok(())
}

fn doctor(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::PANEL_DOCTOR_HELP);
        return Ok(());
    }
    let report = panels::server::doctor();
    if has(rest, "--json") {
        out.log(&serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?);
    } else {
        out.log(&format!("Panels root   {}", report.root));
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

/// Install the `future-panel` skill into `~/.future/agent/skills/`, or print it.
///
/// The skill is what makes "创建一个 xxx 的面板" reach for this command instead of
/// hand-writing a page; it ships in the binary so its instructions always
/// describe the runtime that is actually running.
fn install_skill(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::PANEL_SKILL_HELP);
        return Ok(());
    }
    if has(rest, "--print") {
        out.log(panels::skill::skill_source());
        return Ok(());
    }
    let (path, _) = panels::skill::install_skill().map_err(|error| error.to_string())?;
    out.log(&format!(
        "Installed the future-panel skill at {}\n\nThe agent now uses it when asked to create or change a panel.",
        path.display()
    ));
    Ok(())
}

fn logs(rest: &[String], out: &Output) -> Result<()> {
    if has(rest, "--help") {
        out.log(help::PANEL_LOGS_HELP);
        return Ok(());
    }
    let path = panels::server::log_file();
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
