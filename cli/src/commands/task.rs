//! `future task` — manage scheduled tasks (reusable prompt + trigger + full-permission runs).
//!
//! State lives in `<home>/.future/tasks/tasks.db`, shared with the desktop
//! tick loop and the remote bridge. The CLI is a plain client of that store:
//! writes land immediately, and the desktop's next tick picks them up. This
//! command never executes a run itself; `future task run` queues a request
//! that the desktop (or headless desktop) consumes.

use crate::axi;
use crate::help;
use crate::output::Output;
use future_tasks::{RunStatus, Store, Task};
use serde_json::json;

type Result<T> = std::result::Result<T, String>;

/// Every flag this group accepts, anywhere.
///
/// Validation is group-wide rather than per-subcommand on purpose: the bug this
/// exists for is a *typo*, and a typo is refused by any set that lists the real
/// flag. What it prevents is what actually happened — `future task run --yolo`
/// queued a real run and exited 0, because the body never looked at its
/// arguments. Listing them per subcommand would refuse more mistakes but would
/// also refuse a legal flag placed on a neighbouring subcommand, which is a
/// worse trade for a command whose flags overlap this much.
const KNOWN_FLAGS: &[&str] = &[
    "--all",
    "--at",
    "--command",
    "--conversation",
    "--cwd",
    "--daily",
    "--day",
    "--days",
    "--disable",
    "--disabled",
    "--enable",
    "--every",
    "--format",
    "--help",
    "--json",
    "--limit",
    "--manual",
    "--model",
    "--month",
    "--monthly",
    "--name",
    "--note",
    "--prompt",
    "--prompt-file",
    "--session",
    "--session-retention",
    "--json",
    "--tail",
    "--thinking",
    "--time",
    "--timeout",
    "--timezone",
    "--wait",
    "--weekly",
    "--yearly",
    "--yes",
    "-h",
];

/// The value-taking flags among [`KNOWN_FLAGS`]; the rest are switches. A flag
/// followed by a value is fine either way — this set only decides which ones
/// *need* one, so `--json` never swallows the argument after it.
const VALUE_FLAGS: &[&str] = &[
    "--at",
    "--command",
    "--conversation",
    "--cwd",
    "--day",
    "--days",
    "--every",
    "--format",
    "--limit",
    "--model",
    "--month",
    "--name",
    "--note",
    "--prompt",
    "--prompt-file",
    "--session",
    "--session-retention",
    "--tail",
    "--thinking",
    "--time",
    "--timeout",
    "--timezone",
];

/// Refuse a flag this group does not know, before the subcommand body runs.
fn reject_unknown_flags(args: &[String]) -> Result<()> {
    for arg in args {
        if !arg.starts_with('-') {
            continue;
        }
        // `--flag=value` and bare `--flag` share the name before '='.
        let name = arg.split('=').next().unwrap_or(arg);
        if !KNOWN_FLAGS.contains(&name) {
            return Err(format!("unknown option: {name}"));
        }
    }
    Ok(())
}

/// True when `args` carries a flag this group knows and values, whose value is
/// missing at the end of the line (`--session` as the last token). `parse_flags`
/// refuses that in the lists; the ad-hoc readers elsewhere used to drop it.
fn missing_value_flags(args: &[String]) -> Option<String> {
    for (index, arg) in args.iter().enumerate() {
        let name = arg.split('=').next().unwrap_or(arg);
        if arg.contains('=') {
            continue;
        }
        if !VALUE_FLAGS.contains(&name) {
            continue;
        }
        match args.get(index + 1) {
            // A following `--flag` means the value was forgotten.
            None => return Some(name.to_string()),
            Some(next) if next.starts_with("--") => return Some(name.to_string()),
            _ => {}
        }
    }
    None
}

/// `future task <command> [args]`.
pub async fn task(command: Option<&str>, rest: &[String], out: &Output) -> Result<()> {
    // A flag this group does not know is refused for every subcommand, before
    // any of them reads the store — the difference between "typo" and "queued a
    // real run".
    if let Some(sub) = command {
        if sub != "--help" && sub != "-h" {
            let usage = format!("Usage: future task {sub} [options]");
            if let Err(detail) = reject_unknown_flags(rest) {
                return Err(axi::usage(out, &detail, &usage));
            }
            if let Some(missing) = missing_value_flags(rest) {
                return Err(axi::usage(
                    out,
                    &format!("missing value for {missing}"),
                    &usage,
                ));
            }
        }
    }
    match command {
        // Bare `future task` shows the live list (AXI principle 8); the help is
        // one flag away and a bare group name asks "what is scheduled?".
        None => list(&[], out),
        Some("--help" | "-h") => {
            out.log(help::TASK_HELP);
            Ok(())
        }
        Some("list") => list(rest, out),
        Some("show") => show(rest, out),
        Some("add") => add(rest, out),
        Some("edit") => edit(rest, out),
        Some("enable") => set_enabled(rest, out, true),
        Some("disable") => set_enabled(rest, out, false),
        Some("remove") => remove(rest, out),
        Some("run") => run(rest, out),
        Some("runs") => runs(rest, out),
        Some("output") => output(rest, out).await,
        Some("feedback") => feedback(rest, out),
        Some("prompt") => prompt(rest, out),
        Some(other) => Err(format!(
            "Unknown argument: {other}\nUsage: future task [list|show|add|edit|enable|disable|remove|run|runs|output|feedback|prompt] …\nRun `future task --help` for details."
        )),
    }
}

/// `future task output <run-id>` — the full answer a run gave.
///
/// A run's ledger entry carries a truncated summary (the head and tail, 2000
/// chars); this prints the whole answer, which is what an agent building on an
/// earlier run needs when the summary is not enough.
///
/// The answer saved on the run wins whenever there is one: it *is* this run's
/// answer, and it is still there after a task that deletes its conversations
/// (or a user) has removed the conversation. Only a run recorded before the
/// answer was stored falls back to reading the conversation's last text — and
/// that path names the run being read, because a task that reuses one
/// conversation writes every run's answer into it: the *last* one is not
/// necessarily the run that was asked for.
async fn output(args: &[String], out: &Output) -> Result<()> {
    let json_flag = args.iter().any(|a| a == "--json");
    let tail = flag_value(args, "--tail").and_then(|value| value.parse::<usize>().ok());
    let run_id = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task output <run-id> [--tail N] [--json]".to_string())?;
    let store = open_store()?;
    let run = store
        .get_run(run_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("run not found: {run_id}"))?;
    let task = store.get_task(&run.task_id).map_err(|e| e.to_string())?;
    let saved = store.run_output(run_id).map_err(|e| e.to_string())?;
    let mut session_id = run.session_id.clone();
    // Only read the conversation when the run has no saved answer: for anything
    // recorded since the answer was stored on the run, the conversation cannot
    // answer the question any better (and may be gone).
    let (text, newer) = match &saved {
        Some(text) => (text.clone(), None),
        None => match session_id.clone() {
            Some(live) => {
                let older = store
                    .list_runs_for_task(&run.task_id, 200)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .filter(|other| {
                        other.session_id.as_deref() == Some(live.as_str())
                            && other.started_at.unwrap_or(0) > run.started_at.unwrap_or(0)
                    })
                    .max_by_key(|other| other.started_at.unwrap_or(0));
                let text = crate::rpc::RunClient::new(&crate::rpc::grpc_addr())
                    .last_assistant_text(&live)
                    .await
                    .map_err(|error| format!("could not read the run's conversation: {error}"))?;
                (text, older)
            }
            // A run still in flight has no answer or conversation yet; that is
            // its normal state, not a failure before prompting. The only
            // non-terminal status in the ledger is `Running`.
            None if matches!(run.status, RunStatus::Running) => {
                if json_flag {
                    out.log(
                        &serde_json::to_string_pretty(&json!({
                            "runId": run.id,
                            "taskId": run.task_id,
                            "task": task.as_ref().map(|t| t.name.clone()),
                            "status": "running",
                            "promptVersion": run.prompt_version,
                            "sessionId": session_id,
                            "sessionDeleted": run.session_deleted,
                            "finishedAt": run.finished_at,
                            "summary": run.result_summary,
                            "finishReason": run.finish_reason,
                            "finishNote": run.finish_note,
                            "text": serde_json::Value::Null,
                            "source": serde_json::Value::Null,
                            "newerRunOnSameConversation": serde_json::Value::Null,
                        }))
                        .map_err(|e| e.to_string())?,
                    );
                } else {
                    out.log(&format!(
                        "run {run_id} is still running and has no readable output yet."
                    ));
                }
                return Ok(());
            }
            None => {
                return Err(format!(
                    "run {run_id} has no answer and no conversation (it {}).",
                    run.error_message
                        .as_deref()
                        .unwrap_or("failed before prompting")
                ));
            }
        },
    };
    // A run whose conversation was deleted has none left to name.
    if run.session_deleted {
        session_id = None;
    }

    if json_flag {
        out.log(
            &serde_json::to_string_pretty(&json!({
                "runId": run.id,
                "taskId": run.task_id,
                "task": task.as_ref().map(|t| t.name.clone()),
                "status": format!("{:?}", run.status).to_lowercase(),
                "promptVersion": run.prompt_version,
                "sessionId": session_id,
                "sessionDeleted": run.session_deleted,
                "finishedAt": run.finished_at,
                "summary": run.result_summary,
                "finishReason": run.finish_reason,
                "finishNote": run.finish_note,
                "text": text,
                // Where the text came from: the run's own saved answer, or the
                // conversation (only for a run recorded before it was saved).
                "source": if saved.is_some() { "run" } else { "conversation" },
                "newerRunOnSameConversation": newer.as_ref().map(|other| other.id.clone()),
            }))
            .map_err(|e| e.to_string())?,
        );
        return Ok(());
    }

    out.log(&format!(
        "{} · run {} · {} · prompt v{}{}",
        task.as_ref()
            .map(|t| t.name.as_str())
            .unwrap_or("(task gone)"),
        run.id,
        format!("{:?}", run.status).to_lowercase(),
        run.prompt_version
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".to_string()),
        match &session_id {
            Some(id) => format!(" · session {id}"),
            None => String::new(),
        }
    ));
    if run.session_deleted {
        // Say where this came from: the conversation is gone by design, and a
        // reader who expected to find it needs to know the answer is the record.
        let capped = text.chars().count() >= future_tasks::kernel::RUN_OUTPUT_CHARS;
        out.log(&format!(
            "note: this run's conversation was deleted after it settled; the answer below is the one saved on the run{}.",
            if capped {
                format!(
                    " (capped at {} characters, head…tail)",
                    future_tasks::kernel::RUN_OUTPUT_CHARS
                )
            } else {
                String::new()
            }
        ));
    }
    if let Some(other) = newer {
        out.log(&format!(
            "note: this conversation was used again by run {}; the text below is its latest answer.",
            other.id
        ));
    }
    out.log("");
    let body = tail.map_or_else(
        || text.clone(),
        |lines| {
            let all: Vec<&str> = text.lines().collect();
            all[all.len().saturating_sub(lines)..].join("\n")
        },
    );
    if body.trim().is_empty() {
        out.log("(the run's conversation has no assistant answer yet)");
    } else {
        out.log(&body);
    }
    Ok(())
}

/// `future task prompt <log|apply|revert> …`.
fn prompt(args: &[String], out: &Output) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("log") => prompt_log(&args[1..], out),
        Some("apply") => prompt_apply(&args[1..], out),
        Some("revert") => prompt_revert(&args[1..], out),
        _ => Err(
            "usage: future task prompt log|apply|revert <id|name> [revision-id]\n\
             \n  log     the prompt versions, newest first (who wrote each)\n\
             \n  apply   make a stored version the active prompt again\n\
             \n  revert  go back to the version before the active one"
                .to_string(),
        ),
    }
}

fn open_store() -> Result<Store> {
    let home = future_home();
    Store::open(&home).map_err(|e| format!("open tasks store: {e}"))
}

/// FutureOS home root (`<home>/agent`, `<home>/tasks`, …), normally `~/.future`.
/// `FUTURE_HOME` replaces the whole root, matching the agent; the fallback goes
/// through the shared `HOME → USERPROFILE → platform profile` order, because
/// `dirs::home_dir()` alone reads the Windows token profile and would keep the
/// tasks ledger in a different home than a redirected `HOME` names.
fn future_home() -> std::path::PathBuf {
    future_rpc::home::future_home()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn find_task(store: &Store, id_or_name: &str) -> Result<Task> {
    if let Some(t) = store.get_task(id_or_name).map_err(|e| e.to_string())? {
        return Ok(t);
    }
    store
        .find_task_by_name(id_or_name)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("task not found: {id_or_name}"))
}

/// Like [`find_task`], but a removed task still answers: its run ledger and
/// prompt history stay in the database (`remove` is a soft delete), and reading
/// that history is exactly what `runs`/`prompt log` are for. A live task always
/// wins, so a name reused after a removal reads as the new task.
fn find_task_for_history(store: &Store, id_or_name: &str) -> Result<Task> {
    if let Some(live) = store
        .find_task_by_name(id_or_name)
        .map_err(|e| e.to_string())?
    {
        return Ok(live);
    }
    if let Some(by_id) = store.get_task(id_or_name).map_err(|e| e.to_string())? {
        return Ok(by_id);
    }
    store
        .list_tasks(true)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|task| task.name == id_or_name)
        .max_by_key(|task| task.updated_at)
        .ok_or_else(|| format!("task not found: {id_or_name}"))
}

/// How a task is triggered, for the list and the detail header.
fn format_trigger(task: &Task) -> String {
    match task.trigger_kind {
        future_tasks::TriggerKind::Manual => "manual".to_string(),
        future_tasks::TriggerKind::Schedule => {
            let j = &task.trigger_json;
            match j.get("mode").and_then(|m| m.as_str()) {
                Some("once") => format!(
                    "once {} {}",
                    j.get("date").and_then(|v| v.as_str()).unwrap_or("?"),
                    j.get("time").and_then(|v| v.as_str()).unwrap_or("?")
                ),
                Some("interval") => {
                    // The unit the row actually stores: seconds from a build
                    // that writes them, minutes from any older row.
                    match j.get("every_seconds").and_then(|v| v.as_i64()) {
                        Some(secs) if secs > 0 => format!("every {secs}s"),
                        _ => format!(
                            "every {}m",
                            j.get("every_minutes").and_then(|v| v.as_i64()).unwrap_or(0)
                        ),
                    }
                }
                Some("daily") => format!(
                    "daily {}",
                    j.get("time").and_then(|v| v.as_str()).unwrap_or("?")
                ),
                Some("weekly") => {
                    let days = j
                        .get("days")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|d| d.as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .unwrap_or_default();
                    format!(
                        "weekly {} {}",
                        days,
                        j.get("time").and_then(|v| v.as_str()).unwrap_or("?")
                    )
                }
                Some("monthly") => format!(
                    "monthly {} {}",
                    j.get("day").and_then(|v| v.as_i64()).unwrap_or(0),
                    j.get("time").and_then(|v| v.as_str()).unwrap_or("?")
                ),
                Some("yearly") => format!(
                    "yearly {}/{} {}",
                    j.get("month").and_then(|v| v.as_u64()).unwrap_or(0),
                    j.get("day").and_then(|v| v.as_i64()).unwrap_or(0),
                    j.get("time").and_then(|v| v.as_str()).unwrap_or("?")
                ),
                _ => "schedule".to_string(),
            }
        }
    }
}

/// Epoch ms as a wall-clock stamp in `tz` — the task's own zone, so the time a
/// command prints is the time the schedule means (not this machine's reading of
/// the same instant).
fn format_ms(ms: Option<i64>, tz: chrono_tz::Tz) -> String {
    ms.map(|m| {
        chrono::DateTime::from_timestamp_millis(m)
            .map(|d| d.with_timezone(&tz).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| m.to_string())
    })
    .unwrap_or_else(|| "-".to_string())
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1).cloned())
}

fn parse_duration_minutes(s: &str) -> Option<i64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit())?);
    let n: i64 = num.parse().ok()?;
    match unit {
        "m" => Some(n),
        "h" => Some(n * 60),
        "d" => Some(n * 24 * 60),
        _ => None,
    }
}

/// Parse `--every` into the interval trigger it stores.
///
/// Seconds are kept as seconds: that is the unit for a cadence under a minute,
/// and the scheduler honours it down to one second. Everything else is stored
/// in whole minutes, the unit every row written by an earlier build already
/// uses. The anchor is stamped here, so `--every 30s` counts from the moment
/// the command ran rather than from whenever the tick next woke.
fn parse_interval(s: &str) -> Option<serde_json::Value> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit())?);
    let n: i64 = num.parse().ok()?;
    if n <= 0 {
        return None;
    }
    let anchor = now_ms();
    match unit {
        "s" => Some(serde_json::json!({"mode":"interval","every_seconds":n,"anchor":anchor})),
        "m" => Some(serde_json::json!({"mode":"interval","every_minutes":n,"anchor":anchor})),
        "h" => Some(serde_json::json!({"mode":"interval","every_minutes":n * 60,"anchor":anchor})),
        "d" => {
            Some(serde_json::json!({"mode":"interval","every_minutes":n * 24 * 60,"anchor":anchor}))
        }
        _ => None,
    }
}

/// `--timeout` for a command action: seconds, or a duration with a unit.
///
/// A bare number is seconds — the deadline is a process bound, not a schedule,
/// and "300" reading as five minutes would be a surprising unit for the one
/// flag that means "kill it after this long".
fn parse_timeout_secs(raw: &str) -> Result<u64> {
    let raw = raw.trim();
    let (digits, unit) = match raw.find(|c: char| !c.is_ascii_digit()) {
        Some(index) => raw.split_at(index),
        None => (raw, "s"),
    };
    let n: u64 = digits
        .parse()
        .map_err(|_| "--timeout expects seconds or a duration like 30s, 5m, 1h".to_string())?;
    if n == 0 {
        return Err("--timeout must be at least 1 second".to_string());
    }
    match unit {
        "" | "s" => Ok(n),
        "m" => Ok(n * 60),
        "h" => Ok(n * 60 * 60),
        "d" => Ok(n * 24 * 60 * 60),
        _ => Err("--timeout expects seconds or a duration like 30s, 5m, 1h".to_string()),
    }
}

/// `--timeout` bounds a command; a prompt run's bound is the agent's own.
fn check_no_command_timeout(raw: &Option<String>) -> Result<()> {
    if raw.is_some() {
        return Err("--timeout only applies to --command".to_string());
    }
    Ok(())
}

/// The resolved identity for a `<id|name>` argument, so the commands can print
/// something a caller can use in the next invocation.
fn task_json(t: &Task) -> serde_json::Value {
    json!({
        "id": t.id,
        "name": t.name,
        "enabled": t.enabled,
        "trigger": format_trigger(t),
        "action": if t.action.is_command() { "command" } else { "prompt" },
        "command": t.action.command(),
        "commandTimeoutSecs": match &t.action {
            future_tasks::TaskAction::Command { timeout_secs, .. } => *timeout_secs,
            future_tasks::TaskAction::Prompt => None,
        },
        // Always 0: dependencies were removed, and the field stays so a reader
        // (the skill, a script) does not have to handle its absence.
        "depCount": 0,
        "nextDueAt": t.next_due_at,
        "timezone": t.timezone,
        "queued": t.pending_request_at.is_some(),
        "sessionPolicy": format!("{:?}", t.session_policy).to_lowercase(),
        "sessionRetention": format!("{:?}", t.session_retention).to_lowercase(),
        "conversationMode": format!("{:?}", t.conversation_mode).to_lowercase(),
    })
}

/// Validate `--timezone` and turn it into the name to store.
///
/// A typo is an error, not a silent fallback: a schedule that quietly moved to
/// another clock is exactly the failure this setting exists to prevent. An
/// absent or empty value means "not chosen" and resolves to the host's zone
/// (Beijing when it cannot be read).
fn resolve_timezone_flag(raw: Option<&str>) -> Result<String> {
    match raw.map(str::trim).filter(|name| !name.is_empty()) {
        None => Ok(future_tasks::resolve_timezone(None)),
        Some(name) => future_tasks::parse_timezone(name)
            .map(|tz| tz.name().to_string())
            .ok_or_else(|| {
                format!(
                    "unknown timezone {name:?}: expected an IANA name like Asia/Shanghai (or omit --timezone to use this machine's zone)"
                )
            }),
    }
}

/// The next slot for a schedule, computed on an enabled clone of `task`: a
/// paused task still resolves its schedule, so pausing and re-enabling does not
/// lose the next due time.
fn compute_next_due(t: &Task, now: i64) -> Option<i64> {
    if t.trigger_kind != future_tasks::TriggerKind::Schedule {
        return None;
    }
    let mut probe = t.clone();
    probe.enabled = true;
    probe.next_due_at = None;
    future_tasks::next_due(&probe, now - 1)
}

const LIST_USAGE: &str = "Usage: future task list [--all] [--json|--format text|json|toon]";

/// The fields `--format toon` reports: enough to pick a task, nothing else
/// (AXI principle 2). `--json` keeps its full record.
const LIST_FIELDS: &[&str] = &["name", "trigger", "state", "next", "id"];

fn list(args: &[String], out: &Output) -> Result<()> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        out.log(help::TASK_HELP);
        return Ok(());
    }
    // Declared up front so an invented flag is refused (exit 2) instead of
    // being ignored while a plausible list is printed.
    let flags = crate::flags::parse_flags(args, &["--format"], &[], &["--json", "--all"])
        .map_err(|e| axi::usage(out, &e, LIST_USAGE))?;
    if let Some(extra) = flags.positional.first() {
        return Err(axi::usage(
            out,
            &format!("unexpected argument: {extra}"),
            LIST_USAGE,
        ));
    }
    let format = crate::axi::Format::resolve(&flags, crate::axi::Format::Text)
        .map_err(|e| axi::usage(out, &e, LIST_USAGE))?;
    let include_deleted = flags.has("--all");
    let store = open_store()?;
    let tasks = store
        .list_tasks(include_deleted)
        .map_err(|e| e.to_string())?;
    if format == crate::axi::Format::Json {
        let items: Vec<_> = tasks
            .iter()
            .map(|t| {
                json!({
                    "id": t.id,
                    "name": t.name,
                    "enabled": t.enabled,
                    "trigger": format_trigger(t),
                    "depCount": 0,
                    "nextDueAt": t.next_due_at,
                    "queued": t.pending_request_at.is_some(),
                    // Resolved, like `show`: a script reading the list gets the
                    // clock the task actually runs on.
                    "timezone": future_tasks::task_timezone(t).name(),
                    "sessionPolicy": format!("{:?}", t.session_policy).to_lowercase(),
                    "sessionRetention": format!("{:?}", t.session_retention).to_lowercase(),
                    "conversationMode": format!("{:?}", t.conversation_mode).to_lowercase(),
                })
            })
            .collect();
        out.log(&serde_json::to_string_pretty(&items).map_err(|e| e.to_string())?);
        return Ok(());
    }

    // One rendered row per task, shared by the table and the TOON view so the
    // two cannot drift apart.
    let rows: Vec<[String; 5]> = tasks
        .iter()
        .map(|t| {
            // A soft-deleted task is not "off": `task show <it>` answers
            // "task not found", so calling it off made the two views disagree
            // about the same row.
            let state = match (t.deleted_at.is_some(), t.enabled) {
                (true, _) => "deleted",
                (false, true) => "on",
                (false, false) => "off",
            };
            let next = if t.trigger_kind == future_tasks::TriggerKind::Schedule {
                format!(
                    "{} ({})",
                    format_ms(t.next_due_at, future_tasks::task_timezone(t)),
                    future_tasks::task_timezone(t).name()
                )
            } else {
                "manual".to_string()
            };
            [
                t.name.clone(),
                format_trigger(t),
                state.to_string(),
                next,
                t.id.clone(),
            ]
        })
        .collect();

    if format == crate::axi::Format::Toon {
        let rows: Vec<Vec<String>> = rows.iter().map(|row| row.to_vec()).collect();
        out.log(&crate::axi::toon_rows("tasks", LIST_FIELDS, &rows));
        return Ok(());
    }

    if tasks.is_empty() {
        crate::axi::empty_state(
            out,
            "No tasks. Create one with `future task add --name … --prompt … --cwd …`.",
        );
        task_hints(out);
        return Ok(());
    }
    crate::axi::count_line(out, "", tasks.len());
    for row in &rows {
        out.log(&format!(
            "{:<24} {:<20} {:<4} {:<24} {}",
            row[0], row[1], row[2], row[3], row[4]
        ));
    }
    task_hints(out);
    Ok(())
}

/// Principle 9: the commands that continue from a task list.
fn task_hints(out: &Output) {
    crate::axi::hints(
        out,
        &[
            "Run `future task show <id|name>` to inspect one task.",
            "Run `future task runs <id>` for its run history.",
            "Run `future task add --name <name> --prompt <prompt> --cwd <dir> --daily` to create one.",
        ],
    );
}

fn show(args: &[String], out: &Output) -> Result<()> {
    let json_flag = args.iter().any(|a| a == "--json");
    let show_prompt = args.iter().any(|a| a == "--prompt");
    let id = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task show <id|name> [--json] [--prompt]".to_string())?;
    let store = open_store()?;
    let t = find_task(&store, id)?;
    let latest = store
        .latest_run_for_task(&t.id)
        .map_err(|e| e.to_string())?;
    if json_flag {
        let value = json!({
            "id": t.id,
            "name": t.name,
            "enabled": t.enabled,
            "prompt": t.prompt,
            "promptVersion": t.prompt_version,
            "action": if t.action.is_command() { "command" } else { "prompt" },
            "command": t.action.command(),
            "commandTimeoutSecs": match &t.action {
                future_tasks::TaskAction::Command { timeout_secs, .. } => *timeout_secs,
                future_tasks::TaskAction::Prompt => None,
            },
            "cwd": t.cwd,
            "modelId": t.model_id,
            "thinkingLevel": t.thinking_level,
            "timezone": future_tasks::task_timezone(&t).name(),
            "sessionPolicy": format!("{:?}", t.session_policy).to_lowercase(),
            "sessionRetention": format!("{:?}", t.session_retention).to_lowercase(),
            "conversationMode": format!("{:?}", t.conversation_mode).to_lowercase(),
            "triggerKind": format!("{:?}", t.trigger_kind).to_lowercase(),
            "trigger": t.trigger_json,
            "depJoin": "all",
            "depCount": 0,
            "nextDueAt": t.next_due_at,
            "queued": t.pending_request_at.is_some(),
            "latestRun": latest.map(|r| json!({
                "id": r.id,
                "kind": format!("{:?}", r.kind).to_lowercase(),
                "status": format!("{:?}", r.status).to_lowercase(),
                "startedAt": r.started_at,
                "finishedAt": r.finished_at,
            })),
        });
        out.log(&serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?);
        return Ok(());
    }
    out.log(&format!("{}  ({})", t.name, t.id));
    out.log(&format!("  enabled:  {}", t.enabled));
    out.log(&format!("  trigger:  {}", format_trigger(&t)));
    if t.trigger_kind == future_tasks::TriggerKind::Schedule {
        out.log(&format!(
            "  next due: {} ({})",
            format_ms(t.next_due_at, future_tasks::task_timezone(&t)),
            future_tasks::task_timezone(&t).name()
        ));
    }
    out.log(&format!("  cwd:      {}", t.cwd));
    out.log(&format!(
        "  action:   {}",
        if t.action.is_command() {
            "command"
        } else {
            "prompt"
        }
    ));
    if let future_tasks::TaskAction::Command { command, .. } = &t.action {
        out.log(&format!("  command:  {command}"));
        out.log(&format!("  timeout:  {}s", t.action.timeout_secs()));
    }
    if t.action.is_command() {
        // Model, thinking and the conversation settings describe an agent
        // turn. A command task has none, and printing their defaults would
        // read as settings that matter.
    } else {
        out.log(&format!(
            "  model:    {}",
            t.model_id.as_deref().unwrap_or("(default)")
        ));
        out.log(&format!(
            "  thinking: {}",
            t.thinking_level.as_deref().unwrap_or("(default)")
        ));
    }
    out.log(&format!(
        "  timezone: {}{}",
        future_tasks::task_timezone(&t).name(),
        if t.timezone.is_none() {
            " (host default)"
        } else {
            ""
        }
    ));
    if !t.action.is_command() {
        out.log(&format!(
            "  session:  {}",
            match (t.session_policy, t.session_retention) {
                // The two settings answer one question ("which conversation, and for
                // how long"), so they read as one line. `delete` with `existing` is
                // not offered anywhere and behaves as keep — say what happens.
                (future_tasks::SessionPolicy::New, future_tasks::SessionRetention::Delete) =>
                    "new per run, deleted after it".to_string(),
                (policy, _) => format!("{:?}", policy).to_lowercase(),
            }
        ));
        out.log(&format!(
            "  opens:    {}",
            format!("{:?}", t.conversation_mode).to_lowercase()
        ));
    }
    if let Some(r) = latest {
        out.log(&format!(
            "  last run: {} [{:?}] {}",
            r.id,
            r.status,
            format_ms(r.started_at, future_tasks::task_timezone(&t))
        ));
    }
    if show_prompt {
        out.log("");
        // The task's body: the prompt it hands the agent, or the line it runs.
        out.log(t.action.command().unwrap_or(&t.prompt));
    }
    Ok(())
}

fn add(args: &[String], out: &Output) -> Result<()> {
    let mut name: Option<String> = None;
    let mut prompt: Option<String> = None;
    let mut prompt_file: Option<String> = None;
    let mut command: Option<String> = None;
    let mut command_timeout: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut model: Option<String> = None;
    let mut thinking: Option<String> = None;
    let mut timezone: Option<String> = None;
    let mut session_policy = "new".to_string();
    let mut session_retention = "keep".to_string();
    let mut conversation_mode = "workspace".to_string();
    let mut trigger_json = serde_json::json!({});
    let mut trigger_kind = future_tasks::TriggerKind::Manual;
    let mut disabled = false;
    let mut json_flag = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--name" => {
                i += 1;
                name = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--name requires a value".to_string())?,
                );
            }
            "--prompt" => {
                i += 1;
                prompt = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--prompt requires a value".to_string())?,
                );
            }
            "--prompt-file" => {
                i += 1;
                prompt_file = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--prompt-file requires a value".to_string())?,
                );
            }
            "--command" => {
                i += 1;
                command = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--command requires a value".to_string())?,
                );
            }
            "--timeout" => {
                i += 1;
                command_timeout = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--timeout requires a value".to_string())?,
                );
            }
            "--cwd" => {
                i += 1;
                cwd = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--cwd requires a value".to_string())?,
                );
            }
            "--model" => {
                i += 1;
                model = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--model requires a value".to_string())?,
                );
            }
            "--thinking" => {
                i += 1;
                thinking = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--thinking requires a value".to_string())?,
                );
            }
            "--timezone" => {
                i += 1;
                timezone = Some(
                    args.get(i)
                        .cloned()
                        .ok_or_else(|| "--timezone requires a value".to_string())?,
                );
            }
            "--session" => {
                i += 1;
                session_policy = args
                    .get(i)
                    .cloned()
                    .ok_or_else(|| "--session requires a value".to_string())?;
            }
            "--session-retention" => {
                i += 1;
                session_retention = args
                    .get(i)
                    .cloned()
                    .ok_or_else(|| "--session-retention requires a value".to_string())?;
            }
            "--conversation" => {
                i += 1;
                conversation_mode = args
                    .get(i)
                    .cloned()
                    .ok_or_else(|| "--conversation requires a value".to_string())?;
            }
            "--disabled" => disabled = true,
            "--manual" => {
                trigger_kind = future_tasks::TriggerKind::Manual;
                trigger_json = serde_json::json!({});
            }
            "--json" => json_flag = true,
            "--at" => {
                i += 1;
                let v = args
                    .get(i)
                    .cloned()
                    .ok_or_else(|| "--at requires a value".to_string())?;
                let (date, time) = v
                    .split_once(' ')
                    .ok_or_else(|| "--at expects \"YYYY-MM-DD HH:MM\"".to_string())?;
                trigger_json = serde_json::json!({"mode":"once","date":date,"time":time});
                trigger_kind = future_tasks::TriggerKind::Schedule;
            }
            "--every" => {
                i += 1;
                let v = args
                    .get(i)
                    .cloned()
                    .ok_or_else(|| "--every requires a value".to_string())?;
                trigger_json = parse_interval(&v)
                    .ok_or_else(|| "--every expects e.g. 5s, 30m, 2h, 1d".to_string())?;
                trigger_kind = future_tasks::TriggerKind::Schedule;
            }
            "--daily" => {
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json = serde_json::json!({"mode":"daily","time":time});
                trigger_kind = future_tasks::TriggerKind::Schedule;
            }
            "--weekly" => {
                let days = flag_value(args, "--days")
                    .ok_or_else(|| "--weekly requires --days mon,wed,fri".to_string())?;
                let days: Vec<&str> = days.split(',').map(|d| d.trim()).collect();
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json = serde_json::json!({"mode":"weekly","days":days,"time":time});
                trigger_kind = future_tasks::TriggerKind::Schedule;
            }
            "--monthly" => {
                let day = flag_value(args, "--day")
                    .and_then(|d| d.parse::<i64>().ok())
                    .ok_or_else(|| "--monthly requires --day N (1-31)".to_string())?;
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json = serde_json::json!({"mode":"monthly","day":day,"time":time});
                trigger_kind = future_tasks::TriggerKind::Schedule;
            }
            "--yearly" => {
                let month = flag_value(args, "--month")
                    .and_then(|m| m.parse::<u32>().ok())
                    .filter(|m| (1..=12).contains(m))
                    .ok_or_else(|| "--yearly requires --month N (1-12)".to_string())?;
                let day = flag_value(args, "--day")
                    .and_then(|d| d.parse::<i64>().ok())
                    .filter(|d| (1..=31).contains(d))
                    .ok_or_else(|| "--yearly requires --day N (1-31)".to_string())?;
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json =
                    serde_json::json!({"mode":"yearly","month":month,"day":day,"time":time});
                trigger_kind = future_tasks::TriggerKind::Schedule;
            }
            "--time" | "--days" | "--day" | "--month" => {
                // consumed by their parent flag above
                i += 1;
            }
            other => {
                return Err(format!("unknown flag: {other}"));
            }
        }
        i += 1;
    }

    let name = name.ok_or_else(|| "--name is required".to_string())?;
    // One action per task: a line to run, or a prompt to hand the agent.
    // Naming both is a mistake, not a precedence rule.
    let (action, prompt) = match (command, prompt, prompt_file) {
        (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
            return Err(
                "--command cannot be combined with --prompt/--prompt-file: a task runs one or the other"
                    .to_string(),
            );
        }
        (Some(line), _, _) => {
            if line.trim().is_empty() {
                return Err("--command needs a non-empty line".to_string());
            }
            let timeout_secs = match command_timeout.as_deref() {
                Some(raw) => Some(parse_timeout_secs(raw)?),
                None => None,
            };
            (
                future_tasks::TaskAction::Command {
                    command: line,
                    timeout_secs,
                },
                String::new(),
            )
        }
        (None, Some(p), _) => {
            check_no_command_timeout(&command_timeout)?;
            (future_tasks::TaskAction::Prompt, p)
        }
        (None, None, Some(f)) => {
            check_no_command_timeout(&command_timeout)?;
            (
                future_tasks::TaskAction::Prompt,
                std::fs::read_to_string(&f).map_err(|e| format!("read prompt file {f}: {e}"))?,
            )
        }
        (None, None, None) => {
            return Err("--prompt, --prompt-file or --command is required".to_string());
        }
    };
    let cwd = cwd.ok_or_else(|| "--cwd is required".to_string())?;

    let session_policy = match session_policy.as_str() {
        "new" => future_tasks::SessionPolicy::New,
        "existing" => future_tasks::SessionPolicy::Existing,
        _ => return Err("--session must be new|existing".to_string()),
    };

    let conversation_mode = match conversation_mode.as_str() {
        "workspace" => future_tasks::ConversationMode::Workspace,
        "chat" => future_tasks::ConversationMode::Chat,
        _ => return Err("--conversation must be workspace|chat".to_string()),
    };

    let session_retention = match session_retention.as_str() {
        "keep" => future_tasks::SessionRetention::Keep,
        "delete" => future_tasks::SessionRetention::Delete,
        _ => return Err("--session-retention must be keep|delete".to_string()),
    };
    // Deleting the conversation each run only means something when each run has
    // its own: with `--session existing` the next run continues that one, so a
    // delete would silently turn reuse into "start over every time".
    if session_retention == future_tasks::SessionRetention::Delete
        && session_policy != future_tasks::SessionPolicy::New
    {
        return Err(
            "--session-retention delete needs --session new: a reused conversation is what the next run continues."
                .to_string(),
        );
    }

    // `--timezone` names the clock the schedule's times are read on. Absent (or
    // empty) means "this machine's zone", and a machine whose zone cannot be
    // read resolves to Beijing — resolved once, so the record says which clock
    // the task runs on.
    let timezone = resolve_timezone_flag(timezone.as_deref())?;

    let now = now_ms();
    let next_due = compute_next_due(
        &Task {
            id: String::new(),
            name: name.clone(),
            enabled: true,
            prompt: prompt.clone(),
            prompt_version: 1,
            action: action.clone(),
            cwd: cwd.clone(),
            model_id: model.clone(),
            thinking_level: thinking.clone(),
            timezone: Some(timezone.clone()),
            session_policy,
            session_retention,
            conversation_mode,
            thread_id: None,
            trigger_kind,
            trigger_json: trigger_json.clone(),
            next_due_at: None,
            pending_request_at: None,
            pending_origin: None,
            pending_actor: None,
            created_at: now,
            updated_at: now,
            deleted_at: None,
        },
        now,
    );

    let t = Task {
        id: future_tasks::new_task_id(),
        name: name.clone(),
        enabled: !disabled,
        prompt,
        prompt_version: 1,
        action,
        cwd,
        model_id: model,
        thinking_level: thinking,
        timezone: Some(timezone),
        session_policy,
        session_retention,
        conversation_mode,
        thread_id: None,
        trigger_kind,
        trigger_json,
        next_due_at: next_due,
        pending_request_at: None,
        pending_origin: None,
        pending_actor: None,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };

    let store = open_store()?;
    store.insert_task(&t).map_err(|e| e.to_string())?;

    if json_flag {
        out.log(
            &serde_json::to_string_pretty(&json!({
                "id": t.id,
                "name": t.name,
                "nextDueAt": t.next_due_at,
                // Empty: dependencies were removed. The field stays so a reader
                // of this output does not have to handle its absence.
                "dependsOn": Vec::<serde_json::Value>::new(),
            }))
            .map_err(|e| e.to_string())?,
        );
    } else {
        out.log(&format!("Created task {} ({})", t.name, t.id));
        out.log(&format!(
            "  timezone: {}",
            future_tasks::task_timezone(&t).name()
        ));
        if let Some(due) = t.next_due_at {
            out.log(&format!(
                "  next due: {}",
                format_ms(Some(due), future_tasks::task_timezone(&t))
            ));
        }
    }
    Ok(())
}

/// `future task edit <id|name> [flags]` — change any part of a task.
///
/// A prompt change is recorded as a new version (source `user`), the same way
/// the desktop panel records one: the version history is what makes an
/// unattended prompt improvable rather than a single opaque string.
fn edit(args: &[String], out: &Output) -> Result<()> {
    let json_flag = args.iter().any(|a| a == "--json");
    // The reference is the first bare argument. Its *index* is what the flag
    // scan below skips: matching on the string would also skip a flag value
    // that happens to equal the task's name.
    let reference_index = args
        .iter()
        .position(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task edit <id|name> [--prompt …] [--cwd …]".to_string())?;
    let reference = args[reference_index].clone();

    let store = open_store()?;
    let mut task = find_task(&store, &reference)?;

    let mut prompt_file: Option<String> = None;
    let mut i = 0;
    let mut changed_prompt: Option<String> = None;
    let mut changed_command: Option<String> = None;
    let mut command_timeout: Option<String> = None;
    let mut trigger_json: Option<serde_json::Value> = None;
    let mut trigger_kind: Option<future_tasks::TriggerKind> = None;
    let mut enable: Option<bool> = None;
    let mut rename: Option<String> = None;
    // The zone and the trigger both decide which instant `next_due_at` is, so
    // either one changing re-resolves the slot.
    let mut timezone_changed = false;

    while i < args.len() {
        if i == reference_index {
            i += 1;
            continue;
        }
        let arg = args[i].as_str();
        let value = |i: usize| -> Result<String> {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{arg} requires a value"))
        };
        match arg {
            "--name" => {
                rename = Some(value(i)?);
                i += 1;
            }
            "--prompt" => {
                changed_prompt = Some(value(i)?);
                i += 1;
            }
            "--prompt-file" => {
                prompt_file = Some(value(i)?);
                i += 1;
            }
            "--command" => {
                changed_command = Some(value(i)?);
                i += 1;
            }
            "--timeout" => {
                command_timeout = Some(value(i)?);
                i += 1;
            }
            "--cwd" => {
                task.cwd = value(i)?;
                i += 1;
            }
            "--model" => {
                task.model_id = Some(value(i)?);
                i += 1;
            }
            "--thinking" => {
                task.thinking_level = Some(value(i)?);
                i += 1;
            }
            "--timezone" => {
                // An empty value means "this machine's zone", resolved now; the
                // schedule is recomputed below, after the trigger is known.
                task.timezone = Some(resolve_timezone_flag(Some(&value(i)?))?.to_string());
                timezone_changed = true;
                i += 1;
            }
            "--session-retention" => {
                task.session_retention = match value(i)?.as_str() {
                    "keep" => future_tasks::SessionRetention::Keep,
                    "delete" => future_tasks::SessionRetention::Delete,
                    other => {
                        return Err(format!(
                            "unknown --session-retention {other:?}: expected keep|delete"
                        ));
                    }
                };
                i += 1;
            }
            "--session" => {
                task.session_policy = match value(i)?.as_str() {
                    "new" => future_tasks::SessionPolicy::New,
                    "existing" => future_tasks::SessionPolicy::Existing,
                    other => {
                        return Err(format!(
                            "unknown --session {other:?}: expected new|existing"
                        ));
                    }
                };
                i += 1;
            }
            "--conversation" => {
                task.conversation_mode = match value(i)?.as_str() {
                    "workspace" => future_tasks::ConversationMode::Workspace,
                    "chat" => future_tasks::ConversationMode::Chat,
                    other => {
                        return Err(format!(
                            "unknown --conversation {other:?}: expected workspace|chat"
                        ));
                    }
                };
                i += 1;
            }
            "--manual" => {
                trigger_kind = Some(future_tasks::TriggerKind::Manual);
                trigger_json = Some(serde_json::json!({}));
            }
            "--at" => {
                let v = value(i)?;
                let (date, time) = v
                    .split_once(' ')
                    .ok_or_else(|| "--at expects \"YYYY-MM-DD HH:MM\"".to_string())?;
                trigger_json = Some(serde_json::json!({"mode":"once","date":date,"time":time}));
                trigger_kind = Some(future_tasks::TriggerKind::Schedule);
                i += 1;
            }
            "--every" => {
                trigger_json = Some(
                    parse_interval(&value(i)?)
                        .ok_or_else(|| "--every expects e.g. 5s, 30m, 2h, 1d".to_string())?,
                );
                trigger_kind = Some(future_tasks::TriggerKind::Schedule);
                i += 1;
            }
            "--daily" => {
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json = Some(serde_json::json!({"mode":"daily","time":time}));
                trigger_kind = Some(future_tasks::TriggerKind::Schedule);
            }
            "--weekly" => {
                let days = flag_value(args, "--days")
                    .ok_or_else(|| "--weekly requires --days mon,wed,fri".to_string())?;
                let days: Vec<&str> = days.split(',').map(|d| d.trim()).collect();
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json = Some(serde_json::json!({"mode":"weekly","days":days,"time":time}));
                trigger_kind = Some(future_tasks::TriggerKind::Schedule);
            }
            "--monthly" => {
                let day = flag_value(args, "--day")
                    .and_then(|d| d.parse::<i64>().ok())
                    .ok_or_else(|| "--monthly requires --day N (1-31)".to_string())?;
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json = Some(serde_json::json!({"mode":"monthly","day":day,"time":time}));
                trigger_kind = Some(future_tasks::TriggerKind::Schedule);
            }
            "--yearly" => {
                let month = flag_value(args, "--month")
                    .and_then(|m| m.parse::<u32>().ok())
                    .filter(|m| (1..=12).contains(m))
                    .ok_or_else(|| "--yearly requires --month N (1-12)".to_string())?;
                let day = flag_value(args, "--day")
                    .and_then(|d| d.parse::<i64>().ok())
                    .filter(|d| (1..=31).contains(d))
                    .ok_or_else(|| "--yearly requires --day N (1-31)".to_string())?;
                let time = flag_value(args, "--time").unwrap_or_else(|| "09:00".to_string());
                trigger_json =
                    Some(serde_json::json!({"mode":"yearly","month":month,"day":day,"time":time}));
                trigger_kind = Some(future_tasks::TriggerKind::Schedule);
            }
            "--enable" => enable = Some(true),
            "--disable" => enable = Some(false),
            "--json" => {}
            "--time" | "--days" | "--day" | "--month" => i += 1,
            other => return Err(format!("unknown flag: {other}")),
        }
        i += 1;
    }

    if let Some(file) = prompt_file {
        changed_prompt = Some(
            std::fs::read_to_string(&file).map_err(|e| format!("read prompt file {file}: {e}"))?,
        );
    }
    if changed_prompt.is_some() && changed_command.is_some() {
        return Err(
            "--command cannot be combined with --prompt/--prompt-file: a task runs one or the other"
                .to_string(),
        );
    }
    // A deadline bounds a command process. Naming one while switching the task
    // back to a prompt would accept a setting and then silently drop it.
    if changed_prompt.is_some() && command_timeout.is_some() {
        return Err("--timeout only applies to --command, not to --prompt".to_string());
    }
    if let Some(line) = changed_command {
        if line.trim().is_empty() {
            return Err("--command needs a non-empty line".to_string());
        }
        let timeout_secs = match command_timeout.as_deref() {
            Some(raw) => Some(parse_timeout_secs(raw)?),
            None => None,
        };
        // Switching to a command keeps the old prompt text: nothing reads it
        // while the task runs the line, and switching back with --prompt is
        // lossless (the version history is untouched either way).
        task.action = future_tasks::TaskAction::Command {
            command: line,
            timeout_secs,
        };
    } else if let Some(raw) = command_timeout {
        match &mut task.action {
            future_tasks::TaskAction::Command { timeout_secs, .. } => {
                *timeout_secs = Some(parse_timeout_secs(&raw)?);
            }
            future_tasks::TaskAction::Prompt => {
                return Err("--timeout only applies to a command task; add --command".to_string());
            }
        }
    }
    if let Some(p) = changed_prompt {
        // A prompt edit is what makes this a prompt task again (it may have
        // been a command one).
        task.action = future_tasks::TaskAction::Prompt;
        let history = store.list_revisions(&task.id).map_err(|e| e.to_string())?;
        // No reason prose: the field is shown verbatim in both UIs, so a
        // backend-invented English sentence would leak into a Chinese panel.
        let rows =
            future_tasks::prompt_change_revisions(&task, &history, &p, "user", None, now_ms());
        for row in &rows {
            store.insert_revision(row).map_err(|e| e.to_string())?;
        }
        if let Some(last) = rows.last() {
            // The helper owns the version arithmetic: applying its last row is
            // what advances the task.
            task.prompt = last.prompt.clone();
            task.prompt_version = last.version;
        }
    }
    if let Some(name) = rename {
        task.name = name;
    }
    if let Some(kind) = trigger_kind {
        task.trigger_kind = kind;
        task.trigger_json = trigger_json.unwrap_or_else(|| serde_json::json!({}));
        task.next_due_at = compute_next_due(&task, now_ms());
    } else if timezone_changed && task.trigger_kind == future_tasks::TriggerKind::Schedule {
        // Same wall-clock time, different clock: `09:00 Asia/Shanghai` and
        // `09:00 Europe/Berlin` are different instants, so the stored slot has
        // to be recomputed even though the trigger itself did not change.
        task.next_due_at = compute_next_due(&task, now_ms());
    }
    if let Some(on) = enable {
        task.enabled = on;
        // Re-enabling re-resolves the schedule: a task paused across its slot
        // would otherwise have no next due time and never fire again.
        if on && task.trigger_kind == future_tasks::TriggerKind::Schedule {
            task.next_due_at = compute_next_due(&task, now_ms());
        }
    }
    task.updated_at = now_ms();
    store.update_task(&task).map_err(|e| e.to_string())?;

    if json_flag {
        out.log(&serde_json::to_string_pretty(&task_json(&task)).map_err(|e| e.to_string())?);
    } else {
        out.log(&format!("Updated task {} ({})", task.name, task.id));
        out.log(&format!("  trigger:  {}", format_trigger(&task)));
        if task.prompt_version > 1 {
            out.log(&format!("  prompt:   v{}", task.prompt_version));
        }
    }
    Ok(())
}

/// `future task enable|disable <id|name>`.
fn set_enabled(args: &[String], out: &Output, enabled: bool) -> Result<()> {
    let reference = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task enable|disable <id|name>".to_string())?;
    let store = open_store()?;
    let mut task = find_task(&store, reference)?;
    task.enabled = enabled;
    if enabled && task.trigger_kind == future_tasks::TriggerKind::Schedule {
        task.next_due_at = compute_next_due(&task, now_ms());
    }
    task.updated_at = now_ms();
    store.update_task(&task).map_err(|e| e.to_string())?;
    out.log(&format!(
        "{} is now {}",
        task.name,
        if enabled { "enabled" } else { "disabled" }
    ));
    if enabled {
        if let Some(due) = task.next_due_at {
            out.log(&format!(
                "  next due: {}",
                format_ms(Some(due), future_tasks::task_timezone(&task))
            ));
        }
    }
    Ok(())
}

/// `future task remove <id|name> [--yes]`.
///
/// Soft-deletes the task. Runs and the conversations they produced are left
/// alone.
fn remove(args: &[String], out: &Output) -> Result<()> {
    let yes = args.iter().any(|a| a == "--yes");
    let reference = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task remove <id|name> [--yes]".to_string())?;
    let store = open_store()?;
    let mut task = find_task(&store, reference)?;
    if !yes {
        return Err(format!(
            "refusing to remove {} ({}) without --yes\n  Its runs and conversations are kept.",
            task.name, task.id
        ));
    }
    task.deleted_at = Some(now_ms());
    task.enabled = false;
    task.updated_at = now_ms();
    store.update_task(&task).map_err(|e| e.to_string())?;
    out.log(&format!("Removed task {} ({})", task.name, task.id));
    Ok(())
}

/// `future task feedback <run-id> good|bad [--note …]`.
fn feedback(args: &[String], out: &Output) -> Result<()> {
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let run_id = positional
        .first()
        .ok_or_else(|| "usage: future task feedback <run-id> good|bad [--note …]".to_string())?;
    let verdict = positional
        .get(1)
        .ok_or_else(|| "usage: future task feedback <run-id> good|bad [--note …]".to_string())?;
    if verdict.as_str() != "good" && verdict.as_str() != "bad" {
        return Err(format!("verdict must be good|bad, got {verdict:?}"));
    }
    let note = flag_value(args, "--note");
    let store = open_store()?;
    let mut run = store
        .get_run(run_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("run not found: {run_id}"))?;
    run.feedback = Some(verdict.to_string());
    run.feedback_note = note;
    store.update_run(&run).map_err(|e| e.to_string())?;
    out.log(&format!("Recorded {verdict} on run {run_id}"));
    Ok(())
}

/// `future task prompt log <id|name> [--json]`.
fn prompt_log(args: &[String], out: &Output) -> Result<()> {
    let json_flag = args.iter().any(|a| a == "--json");
    let reference = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task prompt log <id|name> [--json]".to_string())?;
    let store = open_store()?;
    // Suggestions and versions outlive the task's removal, like its runs do.
    let task = find_task_for_history(&store, reference)?;
    let revisions = store.list_revisions(&task.id).map_err(|e| e.to_string())?;
    if json_flag {
        let items: Vec<_> = revisions
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "version": r.version,
                    "source": r.source,
                    "status": r.status,
                    "reason": r.reason,
                    "active": r.version == task.prompt_version,
                    "createdAt": r.created_at,
                })
            })
            .collect();
        out.log(&serde_json::to_string_pretty(&items).map_err(|e| e.to_string())?);
        return Ok(());
    }
    out.log(&format!("{} — active v{}", task.name, task.prompt_version));
    if revisions.is_empty() {
        out.log(&format!(
            "  only its original prompt (v{}) has been in force.",
            task.prompt_version
        ));
        return Ok(());
    }
    let mut ordered: Vec<&future_tasks::PromptRevision> = revisions.iter().collect();
    ordered.sort_by_key(|r| r.version);
    for r in ordered {
        let mark = if r.version == task.prompt_version {
            "active"
        } else {
            ""
        };
        out.log(&format!(
            "  {:<11} {mark:<8} {:<11} {:<16} {}",
            format!("v{}", r.version),
            r.source,
            format_ms(Some(r.created_at), future_tasks::task_timezone(&task)),
            r.reason.as_deref().unwrap_or("-")
        ));
    }
    Ok(())
}

/// `future task prompt apply <id|name> <revision-id>`.
fn prompt_apply(args: &[String], out: &Output) -> Result<()> {
    let positional: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let reference = positional
        .first()
        .ok_or_else(|| "usage: future task prompt apply <id|name> <revision-id>".to_string())?;
    let revision_id = positional
        .get(1)
        .ok_or_else(|| "usage: future task prompt apply <id|name> <revision-id>".to_string())?;
    let store = open_store()?;
    let mut task = find_task(&store, reference)?;
    let revision = store
        .list_revisions(&task.id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|r| &r.id == *revision_id)
        .ok_or_else(|| format!("revision not found: {revision_id}"))?;
    let history = store.list_revisions(&task.id).map_err(|e| e.to_string())?;
    let reason = Some(format!(
        "applied revision {} (v{})",
        revision_id, revision.version
    ));
    let rows = future_tasks::prompt_change_revisions(
        &task,
        &history,
        &revision.prompt,
        future_tasks::REVISION_SOURCE_ROLLBACK,
        reason.as_deref(),
        now_ms(),
    );
    let Some(applied) = rows.last() else {
        out.log(&format!(
            "{} already runs that version; nothing to change.",
            task.name
        ));
        return Ok(());
    };
    for row in &rows {
        store.insert_revision(row).map_err(|e| e.to_string())?;
    }
    let previous = task.prompt_version;
    task.prompt = applied.prompt.clone();
    task.prompt_version = applied.version;
    task.updated_at = now_ms();
    store.update_task(&task).map_err(|e| e.to_string())?;
    out.log(&format!(
        "{} now runs v{} (was v{})",
        task.name, task.prompt_version, previous
    ));
    Ok(())
}

/// `future task prompt revert <id|name>` — the version before the active one.
fn prompt_revert(args: &[String], out: &Output) -> Result<()> {
    let reference = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task prompt revert <id|name>".to_string())?;
    let store = open_store()?;
    let task = find_task(&store, reference)?;
    let previous = store
        .list_revisions(&task.id)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|r| r.version < task.prompt_version)
        .max_by_key(|r| r.version)
        .ok_or_else(|| format!("{} has no earlier version to revert to", task.name))?;
    prompt_apply(&[task.id.clone(), previous.id], out)
}

fn run(args: &[String], out: &Output) -> Result<()> {
    let wait = args.iter().any(|a| a == "--wait");
    let json_flag = args.iter().any(|a| a == "--json");
    let timeout_ms = flag_value(args, "--timeout")
        .and_then(|s| parse_duration_minutes(&s).map(|m| m * 60_000))
        .unwrap_or(15 * 60_000);
    let id = args.iter().find(|a| !a.starts_with('-')).ok_or_else(|| {
        "usage: future task run <id|name> [--wait] [--timeout 15m] [--json]".to_string()
    })?;
    let store = open_store()?;
    let t = find_task(&store, id)?;

    let now = now_ms();
    let mut task = t.clone();
    task.pending_request_at = Some(now);
    task.pending_origin = Some(future_tasks::RunOrigin::Cli);
    task.pending_actor = Some("cli".to_string());
    task.updated_at = now;
    store.update_task(&task).map_err(|e| e.to_string())?;

    if json_flag {
        out.log(
            &serde_json::to_string_pretty(&json!({
                "queued": true,
                "taskId": t.id,
                "taskName": t.name,
                "wait": wait,
            }))
            .map_err(|e| e.to_string())?,
        );
    } else {
        out.log(&format!("Queued run for {} ({})", t.name, t.id));
        if !wait {
            out.log(
                "  (the desktop/headless tick will pick this up; use --wait to block until done)",
            );
        }
    }

    if wait {
        return wait_for_run(&store, &t.id, now, timeout_ms, out, json_flag);
    }
    Ok(())
}

fn wait_for_run(
    store: &Store,
    task_id: &str,
    after_ms: i64,
    timeout_ms: i64,
    out: &Output,
    json_flag: bool,
) -> Result<()> {
    let deadline = after_ms + timeout_ms;
    loop {
        if now_ms() > deadline {
            return Err(
                "run did not finish within timeout; it may still be queued or running".to_string(),
            );
        }
        if let Some(run) = store
            .latest_run_for_task(task_id)
            .map_err(|e| e.to_string())?
        {
            if run.started_at.map(|s| s >= after_ms).unwrap_or(false)
                && matches!(
                    run.status,
                    RunStatus::Completed | RunStatus::Failed | RunStatus::Skipped
                )
            {
                if json_flag {
                    out.log(
                        &serde_json::to_string_pretty(&json!({
                            "status": format!("{:?}", run.status).to_lowercase(),
                            "runId": run.id,
                            "threadId": run.thread_id,
                            "sessionId": run.session_id,
                            "resultSummary": run.result_summary,
                            "startedAt": run.started_at,
                            "finishedAt": run.finished_at,
                            "errorMessage": run.error_message,
                            "finishReason": run.finish_reason,
                            "finishNote": run.finish_note,
                        }))
                        .map_err(|e| e.to_string())?,
                    );
                } else {
                    out.log(&format!("Run {} [{:?}]", run.id, run.status));
                    if let Some(reason) = &run.finish_reason {
                        out.log(&format!("finish: {reason}"));
                    }
                    if let Some(note) = &run.finish_note {
                        out.log(note);
                    }
                    if let Some(s) = &run.result_summary {
                        out.log(s);
                    }
                    if let Some(e) = &run.error_message {
                        out.log(&format!(
                            "error: {}",
                            axi::clip(e, 400, "`future task show --json`")
                        ));
                    }
                }
                return Ok(());
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn runs(args: &[String], out: &Output) -> Result<()> {
    let json_flag = args.iter().any(|a| a == "--json");
    let limit = flag_value(args, "--limit")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(20);
    let id = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .ok_or_else(|| "usage: future task runs <id|name> [--limit N] [--json]".to_string())?;
    let store = open_store()?;
    // A removed task still answers here: its ledger is the record of what it did.
    let t = find_task_for_history(&store, id)?;
    let runs = store
        .list_runs_for_task(&t.id, limit)
        .map_err(|e| e.to_string())?;
    if json_flag {
        let items: Vec<_> = runs
            .iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "kind": format!("{:?}", r.kind).to_lowercase(),
                    "origin": format!("{:?}", r.origin).to_lowercase(),
                    "actor": r.actor,
                    "status": format!("{:?}", r.status).to_lowercase(),
                    "dueAt": r.due_at,
                    "startedAt": r.started_at,
                    "finishedAt": r.finished_at,
                    "promptVersion": r.prompt_version,
                    "resultSummary": r.result_summary,
                    "errorMessage": r.error_message,
                    // Why the run ended, and the one-line trace kept when it
                    // produced nothing: `completed` plus an empty summary used
                    // to be all an idle run left behind.
                    "finishReason": r.finish_reason,
                    "finishNote": r.finish_note,
                    // A verdict recorded with `future task feedback` has to be
                    // readable back, or recording it is a write-only gesture.
                    "feedback": r.feedback,
                    "feedbackNote": r.feedback_note,
                    "threadId": r.thread_id,
                    "sessionId": r.session_id,
                })
            })
            .collect();
        out.log(&serde_json::to_string_pretty(&items).map_err(|e| e.to_string())?);
        return Ok(());
    }
    if runs.is_empty() {
        out.log("No runs yet.");
        return Ok(());
    }
    for r in &runs {
        let status = format!("{:?}", r.status).to_lowercase();
        let kind = format!("{:?}", r.kind).to_lowercase();
        // A verdict is short; show it on the same line as the status.
        let verdict = r
            .feedback
            .as_deref()
            .map(|f| format!(" [{f}]"))
            .unwrap_or_default();
        out.log(&format!(
            "{:<14} {:<10} {:<10}{:<10} {:<18} {}{}",
            r.id,
            kind,
            status,
            verdict,
            format_ms(r.started_at, future_tasks::task_timezone(&t)),
            r.finish_reason
                .as_deref()
                .map(|reason| format!("[{reason}] "))
                .unwrap_or_default(),
            // One run's stored error can be hundreds of characters; the row is a
            // summary, and `task shows <run-id>`/`--json` has the whole text.
            axi::clip(
                r.error_message.as_deref().unwrap_or(""),
                120,
                "`future task runs --json`"
            )
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env::EnvGuard;
    use std::path::PathBuf;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    /// A throwaway home with `HOME` pointed at it (matches the desktop/app).
    struct Home {
        dir: tempfile::TempDir,
        _env: EnvGuard,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let env = EnvGuard::set(&[("HOME", dir.path().as_os_str().to_owned())]);
            Home { dir, _env: env }
        }
        fn tasks_db(&self) -> PathBuf {
            self.dir
                .path()
                .join(".future")
                .join("tasks")
                .join("tasks.db")
        }
    }

    fn text(captured: std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> String {
        String::from_utf8(captured.lock().unwrap().clone()).expect("utf8")
    }

    #[tokio::test]
    async fn add_then_list_and_show() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, captured) = Output::memory();
        add(
            &args(&[
                "--name",
                "daily-report",
                "--prompt",
                "summarize yesterday's commits",
                "--cwd",
                "/tmp",
                "--daily",
            ]),
            &out,
        )
        .unwrap();
        assert!(home.tasks_db().exists(), "a write creates the database");
        assert!(text(captured.out).contains("Created task daily-report"));

        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        let out_text = text(captured.out);
        assert!(out_text.contains("daily-report"), "{out_text}");
        assert!(out_text.contains("daily"), "{out_text}");

        let (out, captured) = Output::memory();
        show(&args(&["daily-report", "--prompt"]), &out).unwrap();
        let out_text = text(captured.out);
        assert!(
            out_text.contains("summarize yesterday's commits"),
            "{out_text}"
        );
    }

    #[tokio::test]
    async fn add_requires_name_prompt_and_cwd() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();
        assert!(add(&args(&["--prompt", "p", "--cwd", "/tmp"]), &out).is_err());
        assert!(add(&args(&["--name", "n", "--cwd", "/tmp"]), &out).is_err());
        assert!(add(&args(&["--name", "n", "--prompt", "p"]), &out).is_err());
    }

    /// A command task stores the line and its deadline. `show` prints those and
    /// leaves model, thinking and the conversation settings out: they describe
    /// an agent turn, and this task has none.
    #[tokio::test]
    async fn add_stores_a_command_action_and_show_reports_it() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&[
                "--name",
                "nightly",
                "--command",
                "./scripts/nightly.sh",
                "--timeout",
                "5m",
                "--cwd",
                "/tmp",
                "--daily",
            ]),
            &out,
        )
        .unwrap();

        let store = Store::open(&home.dir.path().join(".future")).unwrap();
        let t = store.list_tasks(false).unwrap().remove(0);
        match &t.action {
            future_tasks::TaskAction::Command {
                command,
                timeout_secs,
            } => {
                assert_eq!(command, "./scripts/nightly.sh");
                assert_eq!(*timeout_secs, Some(300));
            }
            other => panic!("expected a command action: {other:?}"),
        }
        assert!(t.prompt.is_empty(), "a command task carries no prompt");

        // `add` resolves and stores the host's zone. An older/hand-written row
        // can still have no explicit zone; that is the row whose display must
        // name the host default rather than implying a persisted override.
        let mut host_default = t.clone();
        host_default.timezone = None;
        store.update_task(&host_default).unwrap();

        let (out, captured) = Output::memory();
        show(&args(&["nightly"]), &out).unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("action:   command"), "{shown}");
        assert!(shown.contains("./scripts/nightly.sh"), "{shown}");
        assert!(shown.contains("timeout:  300s"), "{shown}");
        assert!(
            !shown.contains("model:") && !shown.contains("session:"),
            "agent settings do not apply: {shown}"
        );
        assert!(
            shown.contains("(host default)"),
            "an unset timezone should name the host default: {shown}"
        );

        // `show --json` names the action for a script that must branch on it.
        let (out, captured) = Output::memory();
        show(&args(&["nightly", "--json"]), &out).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(value["action"], serde_json::json!("command"));
        assert_eq!(value["command"], serde_json::json!("./scripts/nightly.sh"));
        assert_eq!(value["commandTimeoutSecs"], serde_json::json!(300));
    }

    /// One action per task, and a deadline belongs to a command: both are
    /// refusals rather than a precedence rule that silently drops one.
    #[tokio::test]
    async fn add_refuses_two_actions_and_a_timeout_without_a_command() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();

        let error = add(
            &args(&[
                "--name",
                "both",
                "--command",
                "true",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
            ]),
            &out,
        )
        .expect_err("two actions are refused");
        assert!(error.contains("cannot be combined"), "{error}");

        let error = add(
            &args(&[
                "--name",
                "timeout-only",
                "--prompt",
                "p",
                "--timeout",
                "5m",
                "--cwd",
                "/tmp",
            ]),
            &out,
        )
        .expect_err("a prompt run has no command deadline");
        assert!(error.contains("only applies to --command"), "{error}");

        let error = add(
            &args(&["--name", "empty", "--command", "   ", "--cwd", "/tmp"]),
            &out,
        )
        .expect_err("an empty line is refused");
        assert!(error.contains("non-empty"), "{error}");
    }

    /// `edit` turns a prompt task into a command one and back. The old prompt
    /// text survives the switch, so going back needs no retyping, and a new
    /// prompt still opens a new version.
    #[tokio::test]
    async fn edit_switches_between_a_command_and_a_prompt() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&[
                "--name",
                "job",
                "--prompt",
                "the original prompt",
                "--cwd",
                "/tmp",
                "--daily",
            ]),
            &out,
        )
        .unwrap();

        let (out, _captured) = Output::memory();
        edit(
            &args(&["job", "--command", "./run.sh", "--timeout", "30s"]),
            &out,
        )
        .expect("switch to a command");
        let store = Store::open(&home.dir.path().join(".future")).unwrap();
        let t = find_task(&store, "job").unwrap();
        match &t.action {
            future_tasks::TaskAction::Command {
                command,
                timeout_secs,
            } => {
                assert_eq!(command, "./run.sh");
                assert_eq!(*timeout_secs, Some(30));
            }
            other => panic!("expected a command action: {other:?}"),
        }
        assert_eq!(t.prompt, "the original prompt", "the prompt is kept");

        // `--timeout` alone retargets an existing command's deadline.
        let (out, _captured) = Output::memory();
        edit(&args(&["job", "--timeout", "90"]), &out).expect("retarget the deadline");
        let t = find_task(&store, "job").unwrap();
        assert_eq!(
            t.action,
            future_tasks::TaskAction::Command {
                command: "./run.sh".to_string(),
                timeout_secs: Some(90),
            }
        );

        // A deadline cannot ride along with a switch back to a prompt: it
        // would be accepted and then discarded.
        let (out, _captured) = Output::memory();
        let error = edit(&args(&["job", "--prompt", "x", "--timeout", "30s"]), &out)
            .expect_err("a prompt edit carries no deadline");
        assert!(error.contains("only applies to --command"), "{error}");

        let (out, _captured) = Output::memory();
        edit(&args(&["job", "--prompt", "a new prompt"]), &out).expect("switch back");
        let t = find_task(&store, "job").unwrap();
        assert_eq!(t.action, future_tasks::TaskAction::Prompt);
        assert_eq!(t.prompt, "a new prompt");
        assert_eq!(t.prompt_version, 2, "a prompt change is a new version");

        let (out, _captured) = Output::memory();
        let error = edit(
            &args(&["job", "--command", "true", "--prompt", "also a prompt"]),
            &out,
        )
        .expect_err("an edit cannot switch to two actions at once");
        assert!(error.contains("cannot be combined"), "{error}");

        let error = edit(&args(&["job", "--command", "   "]), &out)
            .expect_err("an empty replacement command is refused");
        assert_eq!(error, "--command needs a non-empty line");

        let error = edit(&args(&["job", "--timeout", "30"]), &out)
            .expect_err("a prompt task has no command deadline");
        assert_eq!(
            error,
            "--timeout only applies to a command task; add --command"
        );

        edit(&args(&["job", "--command", "./without-timeout"]), &out)
            .expect("a command edit may leave the deadline unset");
        let t = find_task(&store, "job").unwrap();
        assert_eq!(
            t.action,
            future_tasks::TaskAction::Command {
                command: "./without-timeout".to_string(),
                timeout_secs: None,
            }
        );
    }

    #[test]
    fn missing_value_detection_does_not_reject_equals_values() {
        assert_eq!(missing_value_flags(&args(&["--session=abc"])), None);
        assert_eq!(missing_value_flags(&args(&["positional"])), None);
        assert_eq!(
            missing_value_flags(&args(&["--session"])),
            Some("--session".to_string())
        );
        assert_eq!(
            missing_value_flags(&args(&["--session", "--json"])),
            Some("--session".to_string())
        );
    }

    #[test]
    fn command_timeout_parsing_takes_seconds_and_units() {
        assert_eq!(parse_timeout_secs("45").unwrap(), 45);
        assert_eq!(parse_timeout_secs("5m").unwrap(), 300);
        assert_eq!(parse_timeout_secs("2h").unwrap(), 7200);
        assert_eq!(parse_timeout_secs("1d").unwrap(), 86400);
        for bad in ["0", "0s", "", "m", "5x"] {
            assert!(parse_timeout_secs(bad).is_err(), "{bad:?}");
        }
    }

    /// #1517: a second task with a taken name is refused with one sentence that
    /// names the existing task, never the driver's
    /// `UNIQUE constraint failed: tasks.name`. The refusal writes nothing: the
    /// first task keeps its prompt and the store still takes writes.
    #[tokio::test]
    async fn add_refuses_a_taken_name_in_words() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let first = args(&[
            "--name",
            "nightly",
            "--prompt",
            "the first prompt",
            "--cwd",
            "/tmp",
            "--daily",
        ]);
        let (out, _captured) = Output::memory();
        add(&first, &out).unwrap();

        let (out, captured) = Output::memory();
        let error = add(
            &args(&[
                "--name",
                "nightly",
                "--prompt",
                "the second prompt",
                "--cwd",
                "/tmp",
                "--daily",
            ]),
            &out,
        )
        .expect_err("a second task with the same name is refused");
        assert!(!error.contains("UNIQUE"), "{error}");
        assert!(!error.contains("constraint"), "{error}");
        assert!(error.contains("\"nightly\""), "{error}");
        assert!(error.contains("already exists"), "{error}");
        assert!(
            error.contains("rename this one or edit that task instead"),
            "{error}"
        );
        assert!(
            text(captured.out).is_empty(),
            "a refused add reports no task"
        );

        // One row, still the first task's prompt: nothing half-written.
        let store = Store::open(&home.dir.path().join(".future")).unwrap();
        let rows = store.list_tasks(false).unwrap();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].name, "nightly");
        assert_eq!(rows[0].prompt, "the first prompt");

        // And the store is usable afterwards.
        add(
            &args(&[
                "--name", "morning", "--prompt", "p", "--cwd", "/tmp", "--daily",
            ]),
            &out,
        )
        .unwrap();
        assert_eq!(store.list_tasks(false).unwrap().len(), 2);
    }

    #[tokio::test]
    async fn monthly_short_month_rule_is_stored() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, captured) = Output::memory();
        add(
            &args(&[
                "--name",
                "month-end",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--monthly",
                "--day",
                "31",
                "--json",
            ]),
            &out,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert!(v["id"].is_string());
        assert!(v["nextDueAt"].is_number());
    }

    #[tokio::test]
    async fn run_queues_a_pending_request() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "q", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();

        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let t = store.find_task_by_name("q").unwrap().unwrap();
        assert!(t.pending_request_at.is_none());

        let (out, captured) = Output::memory();
        run(&args(&["q", "--json"]), &out).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(v["queued"], true);

        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let t = store.find_task_by_name("q").unwrap().unwrap();
        assert!(
            t.pending_request_at.is_some(),
            "run queued a pending request"
        );
    }

    #[tokio::test]
    async fn runs_lists_empty() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "r", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let (out, captured) = Output::memory();
        runs(&args(&["r"]), &out).unwrap();
        assert_eq!(text(captured.out), "No runs yet.\n");
    }

    // ─── dispatch ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn the_group_dispatches_every_subcommand() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        // A task to address, so the new read/write commands get past their
        // argument check and exercise their real bodies.
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        for (values, expect_ok) in [
            (vec![], true),
            (vec!["--help"], true),
            (vec!["list"], true),
            (vec!["show"], false),
            (vec!["add"], false),
            (vec!["run"], false),
            (vec!["runs"], false),
            (vec!["edit"], false),
            (vec!["edit", "t"], true),
            (vec!["enable"], false),
            (vec!["enable", "t"], true),
            (vec!["disable", "t"], true),
            (vec!["output"], false),
            // A run id that does not exist is still a usage-level failure, not a
            // panic: `output` reads the ledger before it touches the agent.
            (vec!["output", "trn_missing"], false),
            (vec!["feedback"], false),
            (vec!["prompt"], false),
            (vec!["prompt", "log", "t"], true),
            (vec!["prompt", "apply", "t"], false),
            (vec!["prompt", "revert", "t"], false),
            // Removing is last: the commands above address `t`, and a deleted
            // task is no longer found by name.
            (vec!["remove", "t"], false),
            (vec!["remove", "t", "--yes"], true),
            (vec!["frobnicate"], false),
        ] {
            let (out, _captured) = Output::memory();
            let sub = values.first().copied().unwrap_or("list");
            let rest: Vec<String> = values.iter().skip(1).map(|v| (*v).to_string()).collect();
            let result = task(Some(sub), &rest, &out).await;
            assert_eq!(result.is_ok(), expect_ok, "{values:?}");
        }
        // Bare `future task` is content first (AXI principle 8): the live list,
        // not the help screen. `--help` still prints the help.
        let (out, captured) = Output::memory();
        task(None, &[], &out).await.unwrap();
        let bare = text(captured.out);
        assert!(
            !bare.contains("future task — manage scheduled tasks"),
            "{bare}"
        );
        assert!(bare.starts_with("count: 0\n"), "{bare}");
        assert!(bare.contains("future task add"), "{bare}");

        let (out, captured) = Output::memory();
        task(Some("--help"), &[], &out).await.unwrap();
        assert!(text(captured.out).contains("future task — manage scheduled tasks"));
    }

    /// The flag surface is declared for the whole group, so a typo is refused
    /// before any subcommand reads the store. The case that matters is `run`:
    /// it used to accept `--yolo` and queue a real run.
    #[tokio::test]
    async fn unknown_flags_and_missing_values_are_refused_before_the_store() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        add(
            &args(&["--name", "t", "--prompt", "p", "--cwd", "/tmp"]),
            &Output::memory().0,
        )
        .unwrap();

        for argv in [
            vec!["run", "t", "--yolo"],
            vec!["show", "t", "--jsno"],
            vec!["remove", "t", "--force-delete"],
            vec!["list", "--bogus"],
        ] {
            let (out, _captured) = Output::memory();
            let sub = argv[0];
            let rest: Vec<String> = argv[1..].iter().map(|v| (*v).to_string()).collect();
            let error = task(Some(sub), &rest, &out).await.unwrap_err();
            assert_eq!(error, crate::HANDLED_EXIT, "{argv:?}");
            assert_eq!(out.exit_code(), crate::axi::EXIT_USAGE, "{argv:?}");
        }

        // `--yolo` never queued anything: the task is still idle.
        let (out, captured) = Output::memory();
        list(&args(&["--json"]), &out).unwrap();
        assert_eq!(text(captured.out).matches("\"queued\": false").count(), 1);

        // A value-taking flag with no value is refused rather than dropped.
        for argv in [
            vec!["run", "t", "--session"],
            vec!["show", "t", "--prompt", "--json"],
        ] {
            let (out, _captured) = Output::memory();
            let sub = argv[0];
            let rest: Vec<String> = argv[1..].iter().map(|v| (*v).to_string()).collect();
            let error = task(Some(sub), &rest, &out).await.unwrap_err();
            assert_eq!(error, crate::HANDLED_EXIT, "{argv:?}");
            assert_eq!(out.exit_code(), crate::axi::EXIT_USAGE, "{argv:?}");
        }
    }

    // ─── edit ─────────────────────────────────────────────────────────────

    /// `edit` changes each field on the stored task, not just in its own
    /// output: the point of the CLI is that the desktop's next tick sees it.
    #[tokio::test]
    async fn edit_changes_every_field_on_the_stored_task() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let prompt_file = home.dir.path().join("next.md");
        std::fs::write(&prompt_file, "the second prompt").unwrap();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "before", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();

        let (out, _captured) = Output::memory();
        edit(
            &args(&[
                "before",
                "--name",
                "after",
                "--prompt-file",
                prompt_file.to_str().unwrap(),
                "--cwd",
                "/var",
                "--model",
                "future/gpt-5",
                "--thinking",
                "high",
                "--session",
                "existing",
                "--conversation",
                "chat",
                "--daily",
                "--time",
                "07:30",
                "--json",
            ]),
            &out,
        )
        .unwrap();

        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let t = store.find_task_by_name("after").unwrap().unwrap();
        assert_eq!(t.prompt, "the second prompt");
        assert_eq!(t.cwd, "/var");
        assert_eq!(t.model_id.as_deref(), Some("future/gpt-5"));
        assert_eq!(t.thinking_level.as_deref(), Some("high"));
        assert_eq!(t.session_policy, future_tasks::SessionPolicy::Existing);
        assert_eq!(t.conversation_mode, future_tasks::ConversationMode::Chat);
        assert_eq!(t.trigger_json["mode"], "daily");
        assert_eq!(t.trigger_json["time"], "07:30");
        assert!(t.next_due_at.is_some(), "a schedule resolves its next slot");
    }

    /// `--timezone` names the clock the schedule is read on, for `add` and for
    /// `edit`. A typo is refused rather than replaced; a task added without the
    /// flag still lands on a concrete zone (this machine's, else Beijing), so
    /// the record always says which clock it runs on.
    #[tokio::test]
    async fn the_timezone_flag_sets_the_clock_the_schedule_reads() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _c) = Output::memory();
        add(
            &args(&[
                "--name",
                "zoned",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--daily",
                "--time",
                "09:00",
                "--timezone",
                "asia/shanghai",
            ]),
            &out,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let t = store.find_task_by_name("zoned").unwrap().unwrap();
        assert_eq!(
            t.timezone.as_deref(),
            Some("Asia/Shanghai"),
            "the canonical spelling is stored, whatever the caller typed"
        );
        let due = t.next_due_at.expect("a schedule resolves its next slot");
        let at = |zone: &str| {
            chrono::DateTime::from_timestamp_millis(due)
                .unwrap()
                .with_timezone(&future_tasks::parse_timezone(zone).unwrap())
                .format("%H:%M")
                .to_string()
        };
        assert_eq!(at("Asia/Shanghai"), "09:00");
        assert_eq!(at("UTC"), "01:00", "09:00 Shanghai is 01:00 UTC");

        // Editing the zone re-reads the same wall-clock time on the new clock.
        let (out, _c) = Output::memory();
        edit(&args(&["zoned", "--timezone", "Europe/Berlin"]), &out).unwrap();
        let t = store.find_task_by_name("zoned").unwrap().unwrap();
        assert_eq!(t.timezone.as_deref(), Some("Europe/Berlin"));
        let due = t.next_due_at.expect("still scheduled");
        assert_eq!(
            chrono::DateTime::from_timestamp_millis(due)
                .unwrap()
                .with_timezone(&future_tasks::parse_timezone("Europe/Berlin").unwrap())
                .format("%H:%M")
                .to_string(),
            "09:00"
        );

        // A name nobody can resolve is a usage error, not a silent Beijing.
        let (out, _c) = Output::memory();
        let error = add(
            &args(&[
                "--name",
                "bogus",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--daily",
                "--timezone",
                "Mars/Olympus_Mons",
            ]),
            &out,
        )
        .unwrap_err();
        assert!(error.contains("unknown timezone"), "{error}");
        assert!(store.find_task_by_name("bogus").unwrap().is_none());

        // No flag at all: resolved now, so the row is never left to guess.
        let (out, _c) = Output::memory();
        add(
            &args(&["--name", "plain", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let t = store.find_task_by_name("plain").unwrap().unwrap();
        assert_eq!(
            t.timezone.as_deref(),
            Some(future_tasks::resolve_timezone(None).as_str())
        );
        assert!(future_tasks::parse_timezone(t.timezone.as_deref().unwrap()).is_some());
    }

    /// Switching back to manual clears the schedule: a manual task that kept a
    /// `next_due_at` would still be picked up by the tick.
    #[tokio::test]
    async fn edit_back_to_manual_clears_the_schedule() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&[
                "--name", "sched", "--prompt", "p", "--cwd", "/tmp", "--daily",
            ]),
            &setup,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        assert!(store
            .find_task_by_name("sched")
            .unwrap()
            .unwrap()
            .next_due_at
            .is_some());

        let (out, _captured) = Output::memory();
        edit(&args(&["sched", "--manual"]), &out).unwrap();
        let t = store.find_task_by_name("sched").unwrap().unwrap();
        assert_eq!(t.trigger_kind, future_tasks::TriggerKind::Manual);
        assert_eq!(t.next_due_at, None);
    }

    /// `--enable` / `--disable` on edit, including the re-enable that has to
    /// re-resolve the schedule.
    #[tokio::test]
    async fn edit_enable_and_disable_round_trip() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&[
                "--name", "pause", "--prompt", "p", "--cwd", "/tmp", "--daily",
            ]),
            &setup,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();

        let (out, _captured) = Output::memory();
        edit(&args(&["pause", "--disable"]), &out).unwrap();
        assert!(!store.find_task_by_name("pause").unwrap().unwrap().enabled);
        let (out, captured) = Output::memory();
        list(&args(&["--format", "toon"]), &out).unwrap();
        let listed = text(captured.out);
        let row = listed
            .lines()
            .find(|line| line.starts_with(" pause,"))
            .unwrap_or_else(|| panic!("paused task missing from list: {listed}"));
        assert!(row.contains(",off,"), "paused task should be off: {row}");

        edit(&args(&["pause", "--enable"]), &out).unwrap();
        let t = store.find_task_by_name("pause").unwrap().unwrap();
        assert!(t.enabled);
        assert!(
            t.next_due_at.is_some(),
            "re-enabling lands on a real slot instead of never firing"
        );
    }

    /// A prompt edit keeps the version it replaced, so the original stays
    /// reachable.
    #[tokio::test]
    async fn edit_keeps_the_replaced_prompt() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (setup, _c) = Output::memory();
        for name in ["up-a", "up-b", "down"] {
            add(
                &args(&["--name", name, "--prompt", "p", "--cwd", "/tmp"]),
                &setup,
            )
            .unwrap();
        }
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();

        let (out, _captured) = Output::memory();
        edit(&args(&["down", "--prompt", "the second prompt"]), &out).unwrap();
        let after = store.find_task_by_name("down").unwrap().unwrap();
        assert_eq!(after.prompt_version, 2);
        let versions: Vec<i64> = store
            .list_revisions(&after.id)
            .unwrap()
            .iter()
            .map(|r| r.version)
            .collect();
        assert!(versions.contains(&1), "v1 is kept: {versions:?}");
        assert!(versions.contains(&2));

        // A second edit is idempotent about the history: it does not add
        // another copy of v1.
        edit(&args(&["down", "--prompt", "the third"]), &out).unwrap();
        let v1s = store
            .list_revisions(&after.id)
            .unwrap()
            .iter()
            .filter(|r| r.version == 1)
            .count();
        assert_eq!(v1s, 1);
    }

    #[tokio::test]
    async fn edit_refuses_bad_input_and_unknown_tasks() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let (out, _captured) = Output::memory();
        for (values, expect) in [
            (vec!["t", "--session", "maybe"], "new|existing"),
            (vec!["t", "--conversation", "either"], "workspace|chat"),
            (vec!["t", "--bogus"], "unknown flag"),
            (vec!["t", "--cwd"], "requires a value"),
            (vec!["t", "--at", "nonsense"], "YYYY-MM-DD HH:MM"),
            (vec!["t", "--every", "fortnightly"], "30m, 2h, 1d"),
            (vec!["t", "--weekly"], "requires --days"),
            (vec!["t", "--monthly"], "requires --day"),
            (vec!["ghost", "--cwd", "/x"], "not found"),
            (
                vec!["t", "--prompt-file", "/does/not/exist"],
                "read prompt file",
            ),
        ] {
            let error = edit(&args(&values), &out).unwrap_err();
            assert!(
                error.contains(expect),
                "{values:?}: {error:?} should mention {expect:?}"
            );
        }
    }

    /// The positional task name is skipped by the flag scan by *index*: a flag
    /// value that happens to equal the task's name must still be read as a
    /// value. (Matching on the string skipped it and reported "unknown flag".)
    #[tokio::test]
    async fn edit_does_not_mistake_its_own_task_name_for_a_flag() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "same", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let (out, _captured) = Output::memory();
        edit(&args(&["same", "--cwd", "same"]), &out).unwrap();
        edit(&args(&["same", "--prompt", "same"]), &out).unwrap();
    }

    // ─── enable / disable ─────────────────────────────────────────────────

    #[tokio::test]
    async fn enable_and_disable_report_and_persist() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&[
                "--name", "watch", "--prompt", "p", "--cwd", "/tmp", "--daily",
            ]),
            &setup,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();

        let (out, captured) = Output::memory();
        set_enabled(&args(&["watch"]), &out, false).unwrap();
        assert!(text(captured.out).contains("watch is now disabled"));
        assert!(!store.find_task_by_name("watch").unwrap().unwrap().enabled);

        let (out, captured) = Output::memory();
        set_enabled(&args(&["watch"]), &out, true).unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("watch is now enabled"));
        assert!(shown.contains("next due:"));
        assert!(store.find_task_by_name("watch").unwrap().unwrap().enabled);

        // A manual task has no slot to print, and enabling it must not invent
        // one.
        let (out, _c2) = Output::memory();
        add(
            &args(&["--name", "hand", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let (out, captured) = Output::memory();
        set_enabled(&args(&["hand"]), &out, true).unwrap();
        assert!(!text(captured.out).contains("next due:"));
        assert_eq!(
            store
                .find_task_by_name("hand")
                .unwrap()
                .unwrap()
                .next_due_at,
            None
        );

        let (out, _c3) = Output::memory();
        assert!(set_enabled(&args(&[]), &out, true)
            .unwrap_err()
            .contains("usage: future task enable|disable"));
        assert!(set_enabled(&args(&["nope"]), &out, true)
            .unwrap_err()
            .contains("not found"));
    }

    // ─── remove ───────────────────────────────────────────────────────────

    /// Removing is a soft delete, and the runs are left alone: the conversations
    /// they produced are the user's.
    #[tokio::test]
    async fn remove_keeps_the_runs() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (setup, _c) = Output::memory();
        for name in ["up", "down"] {
            add(
                &args(&["--name", name, "--prompt", "p", "--cwd", "/tmp"]),
                &setup,
            )
            .unwrap();
        }
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let (out, _c2) = Output::memory();
        let up = store.find_task_by_name("up").unwrap().unwrap();

        // Without --yes it refuses and changes nothing.
        let error = remove(&args(&["up"]), &out).unwrap_err();
        assert!(error.contains("--yes"), "{error}");
        assert!(store.find_task_by_name("up").unwrap().is_some());

        let (out, captured) = Output::memory();
        remove(&args(&["up", "--yes"]), &out).unwrap();
        assert!(text(captured.out).contains("Removed task up"));
        // The tombstone is what makes the removal visible to `list --all`.
        // `find_task_by_name` filters deleted rows, so read it by id.
        assert!(store
            .get_task(&up.id)
            .unwrap()
            .unwrap()
            .deleted_at
            .is_some());
        assert!(store.find_task_by_name("up").unwrap().is_none());
        assert!(
            store
                .list_tasks(false)
                .unwrap()
                .iter()
                .all(|t| t.name != "up"),
            "a plain list hides it"
        );
        let (out, captured) = Output::memory();
        list(&args(&["--all", "--format", "toon"]), &out).unwrap();
        let listed = text(captured.out);
        let row = listed
            .lines()
            .find(|line| line.starts_with(" up,"))
            .unwrap_or_else(|| panic!("deleted task missing from list --all: {listed}"));
        assert!(
            row.contains(",deleted,"),
            "a tombstone is deleted, not off: {row}"
        );

        let (out, _c3) = Output::memory();
        assert!(remove(&args(&[]), &out)
            .unwrap_err()
            .contains("usage: future task remove"));
        assert!(remove(&args(&["ghost", "--yes"]), &out)
            .unwrap_err()
            .contains("not found"));
    }

    // ─── feedback ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn feedback_records_a_verdict_on_the_run() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let task = store.find_task_by_name("t").unwrap().unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: "trn_fb".into(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Main,
                origin: future_tasks::RunOrigin::Schedule,
                actor: None,
                due_at: Some(1),
                status: RunStatus::Completed,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: Some("too terse".into()),
                feedback: None,
                feedback_note: None,
                started_at: Some(1),
                finished_at: Some(2),
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();

        let (out, captured) = Output::memory();
        feedback(
            &args(&["trn_fb", "bad", "--note", "missed the trend"]),
            &out,
        )
        .unwrap();
        assert!(text(captured.out).contains("Recorded bad"));
        let run = store.get_run("trn_fb").unwrap().unwrap();
        assert_eq!(run.feedback.as_deref(), Some("bad"));
        assert_eq!(run.feedback_note.as_deref(), Some("missed the trend"));

        // good, with no note, clears the note rather than keeping a stale one.
        let (out, _c2) = Output::memory();
        feedback(&args(&["trn_fb", "good"]), &out).unwrap();
        let run = store.get_run("trn_fb").unwrap().unwrap();
        assert_eq!(run.feedback.as_deref(), Some("good"));
        assert_eq!(run.feedback_note, None);

        let (out, _c3) = Output::memory();
        for (values, expect) in [
            (vec![], "usage: future task feedback"),
            (vec!["trn_fb"], "usage: future task feedback"),
            (vec!["trn_fb", "maybe"], "must be good|bad"),
            (vec!["trn_missing", "good"], "run not found"),
        ] {
            let error = feedback(&args(&values), &out).unwrap_err();
            assert!(error.contains(expect), "{values:?}: {error:?}");
        }
    }

    // ─── prompt versions ──────────────────────────────────────────────────

    #[tokio::test]
    async fn prompt_log_lists_versions_and_labels_the_active_one() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "first", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();

        // Nothing has been changed yet.
        let (out, captured) = Output::memory();
        prompt_log(&args(&["t"]), &out).unwrap();
        assert!(text(captured.out).contains("only its original prompt"));

        let (out, _c2) = Output::memory();
        edit(&args(&["t", "--prompt", "second"]), &out).unwrap();
        edit(&args(&["t", "--prompt", "third"]), &out).unwrap();

        let (out, captured) = Output::memory();
        prompt_log(&args(&["t"]), &out).unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("active v3"), "{shown}");
        assert!(
            shown.contains("v1"),
            "the original is in the history: {shown}"
        );
        assert!(shown.contains("superseded"), "{shown}");
        assert!(shown.contains("user"), "{shown}");
        assert!(!shown.contains("v0"), "versions start at 1: {shown}");

        let (out, captured) = Output::memory();
        prompt_log(&args(&["t", "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        let rows = parsed.as_array().unwrap();
        assert_eq!(rows.len(), 3, "v1, v2, v3: {rows:?}");
        assert_eq!(
            rows.iter().filter(|r| r["active"] == true).count(),
            1,
            "exactly one version is active"
        );

        let (out, _c3) = Output::memory();
        assert!(prompt_log(&args(&[]), &out)
            .unwrap_err()
            .contains("usage: future task prompt log"));
    }

    /// Applying a stored version makes it active again, and reverting walks
    /// back one step — the workflow the skill is built around.
    #[tokio::test]
    async fn prompt_apply_and_revert_move_the_active_version() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "first", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let (out, _c2) = Output::memory();
        edit(&args(&["t", "--prompt", "second"]), &out).unwrap();

        let task = store.find_task_by_name("t").unwrap().unwrap();
        let v1 = store
            .list_revisions(&task.id)
            .unwrap()
            .into_iter()
            .find(|r| r.version == 1)
            .expect("v1 was kept");

        let (out, captured) = Output::memory();
        prompt_apply(&args(&["t", &v1.id]), &out).unwrap();
        assert!(text(captured.out).contains("now runs v3 (was v2)"));
        let applied = store.find_task_by_name("t").unwrap().unwrap();
        assert_eq!(applied.prompt, "first");
        assert_eq!(applied.prompt_version, 3);

        // Re-applying the same version is a no-op, not a version bump.
        let (out, captured) = Output::memory();
        prompt_apply(&args(&["t", &v1.id]), &out).unwrap();
        assert!(text(captured.out).contains("already runs that version"));
        assert_eq!(
            store
                .find_task_by_name("t")
                .unwrap()
                .unwrap()
                .prompt_version,
            3
        );

        let (out, captured) = Output::memory();
        prompt_revert(&args(&["t"]), &out).unwrap();
        assert!(text(captured.out).contains("now runs v4 (was v3)"));
        let reverted = store.find_task_by_name("t").unwrap().unwrap();
        assert_eq!(reverted.prompt, "second", "the version before v3");

        let (out, _c3) = Output::memory();
        assert!(prompt_apply(&args(&["t"]), &out)
            .unwrap_err()
            .contains("usage: future task prompt apply"));
        assert!(prompt_apply(&args(&["t", "rev_missing"]), &out)
            .unwrap_err()
            .contains("revision not found"));

        // A task whose only version is the current one has nothing to revert to.
        let (out, _c4) = Output::memory();
        add(
            &args(&["--name", "fresh", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        assert!(prompt_revert(&args(&["fresh"]), &out)
            .unwrap_err()
            .contains("no earlier version"));
        assert!(prompt_revert(&args(&[]), &out)
            .unwrap_err()
            .contains("usage: future task prompt revert"));
    }

    #[test]
    fn the_prompt_subcommand_refuses_an_unknown_action() {
        let (out, _captured) = Output::memory();
        for values in [vec![], vec!["frobnicate"]] {
            let error = prompt(&args(&values), &out).unwrap_err();
            assert!(error.contains("prompt log|apply|revert"), "{error}");
        }
    }

    // ─── trigger resolution ───────────────────────────────────────────────

    /// The next-slot helper answers for a schedule and stays silent for a
    /// manual task, so `--disabled`/`--disable` cannot lose the schedule.
    #[tokio::test]
    async fn next_due_helper_answers_only_for_schedules() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&[
                "--name",
                "s",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--daily",
                "--disabled",
            ]),
            &setup,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let paused = store.find_task_by_name("s").unwrap().unwrap();
        assert!(!paused.enabled);
        assert!(
            paused.next_due_at.is_some(),
            "a schedule created while disabled still carries its slot"
        );

        let mut manual = paused.clone();
        manual.trigger_kind = future_tasks::TriggerKind::Manual;
        assert_eq!(compute_next_due(&manual, 1_000), None);
        assert!(compute_next_due(&paused, 1_000).is_some());
    }

    /// The help text and the dispatcher must agree, in both directions.
    ///
    /// This is the guard for the failure mode that shipped once already: a
    /// command surface was described (to users, to the skill, to other agents)
    /// while the dispatcher had no arm for it, so the documented invocation
    /// answered "Unknown argument". Reading the help out of the binary is the
    /// only check that cannot drift, because both sides come from this file.
    #[test]
    fn the_help_text_and_the_dispatcher_list_the_same_commands() {
        // Every subcommand `task()` can route, including the aliases.
        let dispatched: std::collections::BTreeSet<&str> = [
            "list", "show", "add", "edit", "enable", "disable", "remove", "run", "runs", "output",
            "feedback", "prompt",
        ]
        .into_iter()
        .collect();
        let prompt_actions_dispatched: std::collections::BTreeSet<&str> =
            ["log", "apply", "revert"].into_iter().collect();

        // What the help advertises: the first word on every `future task …`
        // usage line, with `enable|disable`-style pairs expanded.
        let mut advertised: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut advertised_actions: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        for line in help::TASK_HELP.lines() {
            let Some(rest) = line.trim().strip_prefix("future task ") else {
                continue;
            };
            let mut words = rest.split_whitespace();
            let Some(first) = words.next() else { continue };
            // `enable|disable` names two subcommands on one line; the title line
            // reads `future task — manage …` and names none.
            let names: Vec<&str> = first.split('|').collect();
            if !names
                .iter()
                .all(|n| n.chars().all(|c| c.is_ascii_lowercase()))
            {
                continue;
            }
            for name in names {
                advertised.insert(name.to_string());
                if name == "prompt" {
                    // `future task prompt log|apply|revert <id|name> …`: every
                    // lowercase token before the first placeholder names an
                    // action. Stopping at the placeholder is what makes this
                    // branch-free — the alternative (probe for "the next word")
                    // has a "no next word" arm no help line can reach.
                    let actions = words.by_ref().take_while(|word| {
                        word.chars().all(|c| c.is_ascii_lowercase() || c == '|')
                    });
                    advertised_actions
                        .extend(actions.flat_map(|group| group.split('|').map(str::to_string)));
                }
            }
        }

        assert_eq!(
            advertised,
            dispatched.iter().map(|s| (*s).to_string()).collect(),
            "the help and the dispatcher disagree about which subcommands exist"
        );
        assert_eq!(
            advertised_actions,
            prompt_actions_dispatched
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            "the help and the dispatcher disagree about `future task prompt`'s actions"
        );
    }

    /// `add` takes `--manual` explicitly (the same thing an add with no trigger
    /// flag produces).
    #[tokio::test]
    async fn add_manual_flag_is_recorded() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _c) = Output::memory();
        add(
            &args(&["--name", "up", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();

        let (out, _captured) = Output::memory();
        add(
            &args(&[
                "--name", "down", "--prompt", "p", "--cwd", "/tmp", "--manual",
            ]),
            &out,
        )
        .unwrap();

        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let down = store.find_task_by_name("down").unwrap().unwrap();
        assert_eq!(down.trigger_kind, future_tasks::TriggerKind::Manual);
        assert_eq!(down.trigger_json, serde_json::json!({}));

        // The JSON form still names the (now empty) edge set, so a reader of
        // this output does not have to handle the key's absence.
        let (out, captured) = Output::memory();
        add(
            &args(&[
                "--name", "down2", "--prompt", "p", "--cwd", "/tmp", "--json",
            ]),
            &out,
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["dependsOn"], serde_json::json!([]));
    }

    /// Every trigger flag `edit` accepts, so a task can be moved between all the
    /// schedule shapes without being recreated (which would lose its runs).
    #[tokio::test]
    async fn edit_accepts_every_trigger_shape() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let store_home = home.dir.path().join(".future");
        let (out, _c) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();

        // A past one-shot correctly has no next_due_at. Keep the fixture in the future.
        let tomorrow = chrono::Local::now()
            .date_naive()
            .succ_opt()
            .unwrap()
            .to_string();
        let at = format!("{tomorrow} 09:00");
        for (values, mode, field, expect) in [
            (
                vec!["t", "--at", at.as_str()],
                "once",
                "date",
                tomorrow.as_str(),
            ),
            (
                vec!["t", "--every", "2h"],
                "interval",
                "every_minutes",
                "120",
            ),
            (vec!["t", "--every", "5s"], "interval", "every_seconds", "5"),
            (
                vec!["t", "--daily", "--time", "06:15"],
                "daily",
                "time",
                "06:15",
            ),
            (
                vec!["t", "--weekly", "--days", "mon,wed", "--time", "08:00"],
                "weekly",
                "time",
                "08:00",
            ),
            (
                vec!["t", "--monthly", "--day", "15", "--time", "09:30"],
                "monthly",
                "day",
                "15",
            ),
            (
                vec![
                    "t", "--yearly", "--month", "12", "--day", "31", "--time", "22:00",
                ],
                "yearly",
                "month",
                "12",
            ),
        ] {
            let (out, _captured) = Output::memory();
            edit(&args(&values), &out).unwrap();
            let store = Store::open(&store_home).unwrap();
            let t = store.find_task_by_name("t").unwrap().unwrap();
            assert_eq!(t.trigger_json["mode"], mode, "{values:?}");
            assert_eq!(
                t.trigger_json[field].to_string().trim_matches('"'),
                expect,
                "{values:?}"
            );
            assert!(t.next_due_at.is_some(), "{values:?} resolves a slot");
        }

        // A weekly edit without --time falls back to the default.
        let (out, _captured) = Output::memory();
        edit(&args(&["t", "--weekly", "--days", "sun"]), &out).unwrap();
        let store = Store::open(&store_home).unwrap();
        let t = store.find_task_by_name("t").unwrap().unwrap();
        assert_eq!(t.trigger_json["time"], "09:00");
        assert_eq!(t.trigger_json["days"][0], "sun");
    }

    /// A bare `--prompt` (not a file) records the new version too — the two
    /// spellings must not diverge.
    #[tokio::test]
    async fn edit_accepts_an_inline_prompt() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _c) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "first", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let (out, captured) = Output::memory();
        edit(&args(&["t", "--prompt", "second", "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert!(parsed["id"].as_str().unwrap().starts_with("tsk_"));

        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let t = store.find_task_by_name("t").unwrap().unwrap();
        assert_eq!(t.prompt, "second");
        assert_eq!(t.prompt_version, 2);
    }

    /// A bare task of the given trigger kind, for the output-shape tests.
    fn task_with_trigger(kind: future_tasks::TriggerKind) -> Task {
        Task {
            id: "tsk_1".into(),
            name: "n".into(),
            enabled: true,
            prompt: "p".into(),
            prompt_version: 1,
            action: future_tasks::TaskAction::Prompt,
            cwd: "/tmp".into(),
            model_id: None,
            thinking_level: None,
            timezone: Some("Asia/Shanghai".into()),
            session_policy: future_tasks::SessionPolicy::New,
            conversation_mode: future_tasks::ConversationMode::Workspace,
            thread_id: None,
            trigger_kind: kind,
            trigger_json: serde_json::json!({}),
            next_due_at: None,
            pending_request_at: None,
            pending_origin: None,
            pending_actor: None,
            session_retention: future_tasks::SessionRetention::Keep,
            created_at: 1,
            updated_at: 1,
            deleted_at: None,
        }
    }

    #[test]
    fn task_json_carries_the_identity_a_caller_needs_next() {
        let t = task_with_trigger(future_tasks::TriggerKind::Manual);
        let mut t = t;
        t.pending_request_at = Some(5);
        let json = task_json(&t);
        assert_eq!(json["id"], "tsk_1");
        assert_eq!(json["queued"], true);
        assert_eq!(json["trigger"], "manual");
        assert_eq!(json["depCount"], 0);
        assert_eq!(json["sessionPolicy"], "new");
    }

    /// Each trigger kind reads as what actually starts the task.
    #[test]
    fn the_trigger_label_names_the_schedule() {
        let mut manual = task_with_trigger(future_tasks::TriggerKind::Manual);
        manual.trigger_json = serde_json::json!({});
        assert_eq!(format_trigger(&manual), "manual");

        let mut scheduled = manual.clone();
        scheduled.trigger_kind = future_tasks::TriggerKind::Schedule;
        scheduled.trigger_json = serde_json::json!({"mode": "daily", "time": "09:00"});
        assert_eq!(format_trigger(&scheduled), "daily 09:00");

        // An interval prints the unit the row stores.
        scheduled.trigger_json = serde_json::json!({"mode": "interval", "every_minutes": 120});
        assert_eq!(format_trigger(&scheduled), "every 120m");
        scheduled.trigger_json = serde_json::json!({"mode": "interval", "every_seconds": 5});
        assert_eq!(format_trigger(&scheduled), "every 5s");
    }

    // ─── store location ───────────────────────────────────────────────────

    #[tokio::test]
    async fn future_home_override_owns_the_store() {
        let _guard = crate::test_env::lock_env().await;
        let dir = tempfile::tempdir().unwrap();
        let override_dir = dir.path().join("isolated-home");
        let _env =
            crate::test_env::EnvGuard::set(&[("FUTURE_HOME", override_dir.as_os_str().to_owned())]);
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "isolated", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        assert!(
            override_dir.join("tasks").join("tasks.db").exists(),
            "FUTURE_HOME replaces the whole root"
        );
    }

    // ─── list / show output shapes ────────────────────────────────────────

    #[tokio::test]
    async fn list_json_reports_every_task_and_the_empty_case_is_stated() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        assert!(text(captured.out).contains("No tasks."));

        let (out, _captured) = Output::memory();
        add(
            &args(&[
                "--name", "j", "--prompt", "p", "--cwd", "/tmp", "--every", "2h",
            ]),
            &out,
        )
        .unwrap();
        let (out, captured) = Output::memory();
        list(&args(&["--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed[0]["name"], "j");
        assert_eq!(parsed[0]["trigger"], "every 120m");
        assert_eq!(parsed[0]["sessionPolicy"], "new");
    }

    /// `future task list` declares its flag surface: an invented flag is exit 2,
    /// and `--format toon` gives the same rows without the prose.
    #[tokio::test]
    async fn list_flags_are_declared_and_toon_is_data_only() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();

        let (out, captured) = Output::memory();
        list(&args(&["--help"]), &out).unwrap();
        assert_eq!(text(captured.out), format!("{}\n", help::TASK_HELP));

        let (out, captured) = Output::memory();
        let error = list(&args(&["extra"]), &out).unwrap_err();
        assert_eq!(error, crate::HANDLED_EXIT);
        assert_eq!(out.exit_code(), crate::axi::EXIT_USAGE);
        assert!(text(captured.out).is_empty());

        add(
            &args(&[
                "--name", "nightly", "--prompt", "p", "--cwd", "/tmp", "--every", "2h",
            ]),
            &Output::memory().0,
        )
        .unwrap();

        let (out, captured) = Output::memory();
        list(&args(&["--jsno"]), &out).unwrap_err();
        assert_eq!(out.exit_code(), crate::axi::EXIT_USAGE);
        assert_eq!(text(captured.out), "", "a refused list prints no rows");

        let (out, captured) = Output::memory();
        list(&args(&["--format", "toon"]), &out).unwrap();
        let toon = text(captured.out);
        let mut lines = toon.lines();
        assert_eq!(
            lines.next(),
            Some("tasks[1]{name,trigger,state,next,id}:"),
            "{toon}"
        );
        assert!(lines
            .next()
            .unwrap_or_default()
            .starts_with(" nightly,every 120m,on,"));
        assert!(!toon.contains("help["), "{toon}");
        assert!(!toon.contains("count:"), "{toon}");

        // The text view states the count and the next commands.
        let (out, captured) = Output::memory();
        list(&args(&[]), &out).unwrap();
        let text_view = text(captured.out);
        assert!(text_view.starts_with("count: 1\n"), "{text_view}");
        assert!(
            text_view.contains("Run `future task show <id|name>`"),
            "{text_view}"
        );
    }

    #[tokio::test]
    async fn show_names_every_trigger_shape_in_plain_and_json_output() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let cases: [(&str, &[&str], &str); 6] = [
            ("m1", &["--at", "2026-12-24 09:00"], "once 2026-12-24 09:00"),
            ("m2", &["--every", "30m"], "every 30m"),
            ("m3", &["--daily", "--time", "08:15"], "daily 08:15"),
            (
                "m4",
                &["--weekly", "--days", "mon,wed", "--time", "10:00"],
                "weekly mon,wed 10:00",
            ),
            ("m5", &["--monthly", "--day", "31"], "monthly 31 09:00"),
            ("m6", &[], "manual"),
        ];
        for (name, flags, expected) in cases {
            let (out, _captured) = Output::memory();
            let mut values = vec!["--name", name, "--prompt", "p", "--cwd", "/tmp"];
            values.extend_from_slice(flags);
            add(&args(&values), &out).unwrap();

            let (out, captured) = Output::memory();
            show(&args(&[name, "--prompt"]), &out).unwrap();
            let printed = text(captured.out);
            assert!(printed.contains(expected), "{name}: {printed}");
            assert!(
                printed.contains("p"),
                "--prompt prints the prompt: {printed}"
            );
        }

        let (out, captured) = Output::memory();
        show(&args(&["m2", "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["triggerKind"], "schedule");
        assert_eq!(parsed["depJoin"], "all");
    }

    #[tokio::test]
    async fn show_finds_a_task_by_id_and_reports_its_last_run() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, captured) = Output::memory();
        add(
            &args(&["--name", "byId", "--prompt", "p", "--cwd", "/tmp", "--json"]),
            &out,
        )
        .unwrap();
        let id = serde_json::from_str::<serde_json::Value>(&text(captured.out)).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        // A finished run shows up in the plain output and the JSON summary.
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: id.clone(),
                kind: future_tasks::RunKind::Main,
                origin: future_tasks::RunOrigin::Schedule,
                actor: None,
                due_at: Some(1),
                status: future_tasks::RunStatus::Completed,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: Some("done".into()),
                feedback: None,
                feedback_note: None,
                started_at: Some(1_700_000_000_000),
                finished_at: Some(1_700_000_060_000),
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();

        let (out, captured) = Output::memory();
        show(&args(&[&id]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("last run:"), "{printed}");
        assert!(printed.contains("[Completed]"), "{printed}");

        let (out, captured) = Output::memory();
        show(&args(&[&id, "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["latestRun"]["status"], "completed");
    }

    #[tokio::test]
    async fn show_refuses_an_unknown_task() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();
        assert!(show(&args(&["nope"]), &out)
            .unwrap_err()
            .contains("task not found"));
    }

    // ─── add flag matrix ──────────────────────────────────────────────────

    #[tokio::test]
    async fn add_accepts_every_documented_flag() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let prompt_file = home.dir.path().join("prompt.md");
        std::fs::write(&prompt_file, "from a file").unwrap();
        let (out, captured) = Output::memory();
        add(
            &args(&[
                "--name",
                "full",
                "--prompt-file",
                prompt_file.to_str().unwrap(),
                "--cwd",
                "/tmp",
                "--model",
                "future/gpt-5",
                "--thinking",
                "high",
                "--session",
                "existing",
                "--conversation",
                "chat",
                "--monthly",
                "--day",
                "31",
                "--time",
                "07:30",
                "--disabled",
                "--json",
            ]),
            &out,
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert!(parsed["nextDueAt"].is_number());

        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let stored = store.find_task_by_name("full").unwrap().unwrap();
        assert_eq!(stored.prompt, "from a file");
        assert_eq!(stored.model_id.as_deref(), Some("future/gpt-5"));
        assert_eq!(stored.thinking_level.as_deref(), Some("high"));
        assert_eq!(stored.session_policy, future_tasks::SessionPolicy::Existing);
        assert_eq!(
            stored.conversation_mode,
            future_tasks::ConversationMode::Chat
        );
        assert!(!stored.enabled);
        assert_eq!(stored.trigger_json["day"], 31);
    }

    #[tokio::test]
    async fn add_refuses_unknown_flags_and_missing_values() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();
        let base = ["--name", "n", "--prompt", "p", "--cwd", "/tmp"];

        let mut values = args(&base);
        values.push("--nope".into());
        assert!(add(&values, &out).unwrap_err().contains("unknown flag"));

        for (index, flag) in [
            "--name",
            "--prompt",
            "--prompt-file",
            "--cwd",
            "--model",
            "--thinking",
            "--session",
            "--at",
            "--every",
        ]
        .into_iter()
        .enumerate()
        {
            // Every attempt gets its own name: the store allows one live task
            // per name, so a repeated name would fail for the wrong reason.
            let mut values = args(&[
                "--name",
                &format!("f{index}"),
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
            ]);
            values.push(flag.into());
            assert!(
                add(&values, &out).is_err(),
                "{flag} without a value must fail"
            );
        }

        // `--time` / `--days` / `--day` belong to the trigger flag above them, so
        // a bare occurrence is consumed rather than reported as dangling.
        for (index, flag) in ["--time", "--days", "--day"].into_iter().enumerate() {
            let mut values = args(&[
                "--name",
                &format!("d{index}"),
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
            ]);
            values.push(flag.into());
            assert!(add(&values, &out).is_ok(), "{flag} alone is ignored");
        }
    }

    #[tokio::test]
    async fn add_validates_trigger_and_policy_values() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();
        let mut attempted = 0;
        let mut with = |extra: &[&str]| {
            attempted += 1;
            let mut values = args(&[
                "--name",
                &format!("n{attempted}"),
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
            ]);
            values.extend(extra.iter().map(|v| v.to_string()));
            values
        };

        assert!(add(&with(&["--session", "sometimes"]), &out).is_err());
        assert!(add(&with(&["--conversation", "sometimes"]), &out).is_err());
        assert!(
            add(&with(&["--at", "2026-12-24"]), &out).is_err(),
            "--at needs a time"
        );
        assert!(add(&with(&["--every", "soon"]), &out).is_err());
        assert!(add(&with(&["--every", "30x"]), &out).is_err());
        assert!(
            add(&with(&["--weekly", "--time", "10:00"]), &out).is_err(),
            "--weekly needs --days"
        );
        assert!(
            add(&with(&["--monthly", "--time", "10:00"]), &out).is_err(),
            "--monthly needs --day"
        );
        assert!(
            add(&with(&["--yearly", "--day", "31"]), &out).is_err(),
            "--yearly needs --month"
        );
        assert!(
            add(&with(&["--yearly", "--month", "12"]), &out).is_err(),
            "--yearly needs --day"
        );
        // Out-of-range fields are refused at the edge rather than stored as a
        // trigger that can never fire.
        assert!(
            add(&with(&["--yearly", "--month", "13", "--day", "1"]), &out).is_err(),
            "month must be 1-12"
        );
        assert!(
            add(&with(&["--yearly", "--month", "0", "--day", "1"]), &out).is_err(),
            "month 0 is not a month"
        );
        assert!(
            add(&with(&["--yearly", "--month", "6", "--day", "32"]), &out).is_err(),
            "day must be 1-31"
        );
        assert!(add(&with(&["--every", "1d"]), &out).is_ok());
        assert!(add(
            &with(&["--yearly", "--month", "12", "--day", "31", "--time", "22:00"]),
            &out
        )
        .is_ok());

        // A prompt file that cannot be read is an error, and is only consulted
        // when no inline prompt was given.
        let file_only = args(&[
            "--name",
            "from-file",
            "--prompt-file",
            "/nonexistent/prompt.md",
            "--cwd",
            "/tmp",
        ]);
        assert!(add(&file_only, &out)
            .unwrap_err()
            .contains("read prompt file"));
    }

    // ─── run / runs ───────────────────────────────────────────────────────

    #[tokio::test]
    async fn run_prints_where_the_request_went() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "q", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let (out, captured) = Output::memory();
        run(&args(&["q"]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("Queued run for q"), "{printed}");
        assert!(printed.contains("--wait"), "{printed}");
    }

    #[tokio::test]
    async fn run_wait_reports_the_finished_run() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "w", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();

        // A terminal run that starts after the request is what `--wait` polls for.
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let task = store.find_task_by_name("w").unwrap().unwrap();
        let started = now_ms() + 60_000;
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Manual,
                origin: future_tasks::RunOrigin::Cli,
                actor: Some("cli".into()),
                due_at: None,
                status: future_tasks::RunStatus::Completed,
                thread_id: Some("thr_1".into()),
                session_id: Some("sess_1".into()),
                run_id: None,
                prompt_version: Some(1),
                result_summary: Some("the summary".into()),
                feedback: None,
                feedback_note: None,
                started_at: Some(started),
                finished_at: Some(started + 1),
                error_message: None,
                session_deleted: false,
                finish_reason: Some("answer".into()),
                finish_note: Some("answer: 12 chars".into()),
            })
            .unwrap();

        // The timeout is measured from the request time the caller reports, so
        // that is what a real `future task run --wait` passes.
        let request_at = now_ms();
        let (out, captured) = Output::memory();
        wait_for_run(&store, &task.id, request_at, 5_000, &out, false).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("[Completed]"), "{printed}");
        assert!(printed.contains("the summary"), "{printed}");
        assert!(printed.contains("finish: answer"), "{printed}");
        assert!(printed.contains("answer: 12 chars"), "{printed}");

        let (out, captured) = Output::memory();
        wait_for_run(&store, &task.id, request_at, 5_000, &out, true).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["status"], "completed");
        assert_eq!(parsed["threadId"], "thr_1");
        assert_eq!(parsed["resultSummary"], "the summary");
    }

    #[tokio::test]
    async fn run_wait_gives_up_after_the_timeout_instead_of_hanging() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "t", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let task = store.find_task_by_name("t").unwrap().unwrap();
        let (out, _captured) = Output::memory();
        // A zero timeout expires on the first poll: no run has been accepted.
        let error = wait_for_run(&store, &task.id, now_ms(), 0, &out, false).unwrap_err();
        assert!(error.contains("did not finish within timeout"), "{error}");
    }

    #[tokio::test]
    async fn run_wait_reports_an_error_run() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "e", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let task = store.find_task_by_name("e").unwrap().unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Main,
                origin: future_tasks::RunOrigin::Schedule,
                actor: None,
                due_at: Some(1),
                status: future_tasks::RunStatus::Failed,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(now_ms() + 60_000),
                finished_at: Some(now_ms() + 60_001),
                error_message: Some("agent unreachable".into()),
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();
        let (out, captured) = Output::memory();
        wait_for_run(&store, &task.id, now_ms(), 5_000, &out, false).unwrap();
        assert!(text(captured.out).contains("error: agent unreachable"));
    }

    #[tokio::test]
    async fn runs_lists_the_ledger_and_its_json_form() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "r", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let task = store.find_task_by_name("r").unwrap().unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Chain,
                origin: future_tasks::RunOrigin::Chain,
                actor: Some("task:tsk_up".into()),
                due_at: None,
                status: future_tasks::RunStatus::Skipped,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(2),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(1_700_000_000_000),
                finished_at: Some(1_700_000_001_000),
                error_message: Some("overlap".into()),
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();

        let (out, captured) = Output::memory();
        runs(&args(&["r", "--limit", "5"]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("chain"), "{printed}");
        assert!(printed.contains("skipped"), "{printed}");
        assert!(printed.contains("overlap"), "{printed}");

        let (out, captured) = Output::memory();
        runs(&args(&["r", "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed[0]["kind"], "chain");
        assert_eq!(parsed[0]["origin"], "chain");
        assert_eq!(parsed[0]["promptVersion"], 2);
        assert_eq!(parsed[0]["actor"], "task:tsk_up");
        assert_eq!(parsed[0]["feedback"], serde_json::Value::Null);
        assert_eq!(parsed[0]["threadId"], serde_json::Value::Null);

        // A verdict written by `feedback` is readable back through the same
        // ledger, in both the JSON and the table — otherwise recording one
        // would be a write-only gesture.
        let run_id = parsed[0]["id"].as_str().unwrap().to_string();
        let (out, _c2) = Output::memory();
        feedback(&args(&[&run_id, "bad", "--note", "too terse"]), &out).unwrap();

        let (out, captured) = Output::memory();
        runs(&args(&["r", "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed[0]["feedback"], "bad");
        assert_eq!(parsed[0]["feedbackNote"], "too terse");

        let (out, captured) = Output::memory();
        runs(&args(&["r"]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("[bad]"), "{printed}");
    }

    /// Why a run ended has to be readable from the ledger, not inferred from a
    /// blank `resultSummary`. A run that answered nothing is the case that cost
    /// a whole investigation: `completed` plus an empty summary said nothing,
    /// and the conversation had already been deleted.
    #[tokio::test]
    async fn runs_report_why_a_run_produced_nothing() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "empty", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let task = store.find_task_by_name("empty").unwrap().unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Main,
                origin: future_tasks::RunOrigin::Schedule,
                actor: None,
                due_at: Some(1_700_000_000_000),
                status: future_tasks::RunStatus::Failed,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(3),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(1_700_000_000_000),
                finished_at: Some(1_700_000_071_000),
                error_message: Some("[EMPTY_ANSWER] the run finished without any answer".into()),
                session_deleted: true,
                finish_reason: Some(future_tasks::finish_reason::EMPTY_ANSWER.to_string()),
                finish_note: Some("answer: 0 chars · last tool call: shell".into()),
            })
            .unwrap();

        let (out, captured) = Output::memory();
        runs(&args(&["empty", "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed[0]["status"], "failed");
        assert_eq!(parsed[0]["finishReason"], "empty_answer");
        assert_eq!(
            parsed[0]["finishNote"],
            "answer: 0 chars · last tool call: shell"
        );
        assert_eq!(parsed[0]["resultSummary"], serde_json::Value::Null);

        let (out, captured) = Output::memory();
        runs(&args(&["empty"]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("[empty_answer]"), "{printed}");
        assert!(printed.contains("[EMPTY_ANSWER]"), "{printed}");
    }

    #[tokio::test]
    async fn runs_rejects_a_non_numeric_limit() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "r", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        // An unparsable limit falls back to the default rather than failing.
        let (out, captured) = Output::memory();
        runs(&args(&["r", "--limit", "lots"]), &out).unwrap();
        assert!(text(captured.out).contains("No runs yet."));
    }

    #[tokio::test]
    async fn wait_reports_a_run_once_it_settles() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "settling", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let task = store.find_task_by_name("settling").unwrap().unwrap();
        let started = now_ms() + 60_000;
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Manual,
                origin: future_tasks::RunOrigin::Cli,
                actor: Some("cli".into()),
                due_at: None,
                status: future_tasks::RunStatus::Completed,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(started),
                finished_at: Some(started + 1),
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();

        // `future task run --wait` hands its own clock to the wait, so this is
        // the shape a caller sees.
        let (out, captured) = Output::memory();
        run(&args(&["settling", "--wait", "--timeout", "5m"]), &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("[Completed]"), "{printed}");
    }

    #[tokio::test]
    async fn wait_keeps_polling_while_the_run_is_still_going() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "busy", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let task = store.find_task_by_name("busy").unwrap().unwrap();
        // A run that belongs to this request but has not finished is not a
        // result: the wait polls again (one interval, then its deadline).
        let started = now_ms() + 60_000;
        store
            .insert_run(&future_tasks::TaskRun {
                id: future_tasks::new_run_id(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Manual,
                origin: future_tasks::RunOrigin::Cli,
                actor: Some("cli".into()),
                due_at: None,
                status: future_tasks::RunStatus::Running,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(started),
                finished_at: None,
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();

        let (out, _captured) = Output::memory();
        let error = wait_for_run(&store, &task.id, now_ms(), 1_000, &out, false).unwrap_err();
        assert!(error.contains("did not finish within timeout"), "{error}");
    }

    #[tokio::test]
    async fn list_names_a_manual_task_and_an_unrecognised_schedule() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let (out, _captured) = Output::memory();
        add(
            &args(&["--name", "manual-one", "--prompt", "p", "--cwd", "/tmp"]),
            &out,
        )
        .unwrap();
        // A trigger written by a newer build (or by hand) still prints a row.
        let store = Store::open(home.dir.path().join(".future").as_path()).unwrap();
        let mut odd = store.find_task_by_name("manual-one").unwrap().unwrap();
        odd.trigger_kind = future_tasks::TriggerKind::Schedule;
        odd.trigger_json = serde_json::json!({"mode": "fortnightly"});
        store.update_task(&odd).unwrap();

        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        let printed = text(captured.out);
        assert!(printed.contains("schedule"), "{printed}");

        let mut manual = store.find_task_by_name("manual-one").unwrap().unwrap();
        manual.trigger_kind = future_tasks::TriggerKind::Manual;
        manual.trigger_json = serde_json::json!({});
        store.update_task(&manual).unwrap();
        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        assert!(
            text(captured.out).contains("manual"),
            "a manual task says so"
        );
    }

    /// A removed task keeps its history: `remove` is a soft delete, and the run
    /// ledger and prompt versions are what someone auditing it needs.
    #[tokio::test]
    async fn history_stays_readable_after_a_task_is_removed() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&[
                "--name",
                "removed",
                "--prompt",
                "the prompt",
                "--cwd",
                "/tmp",
            ]),
            &setup,
        )
        .unwrap();
        let store = open_store().unwrap();
        let task = find_task(&store, "removed").unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: "trn_kept".to_string(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Manual,
                origin: future_tasks::RunOrigin::Cli,
                actor: None,
                due_at: None,
                status: future_tasks::RunStatus::Completed,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: Some("it ran".to_string()),
                feedback: None,
                feedback_note: None,
                started_at: Some(1),
                finished_at: Some(2),
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();
        let (out, _c) = Output::memory();
        remove(&args(&["removed", "--yes"]), &out).unwrap();

        // By id and by name: the task is gone from `list`, but its history is
        // reachable in both spellings.
        for reference in [task.id.as_str(), "removed"] {
            let (out, captured) = Output::memory();
            runs(&args(&[reference]), &out).unwrap();
            let shown = text(captured.out.clone());
            assert!(
                shown.contains("trn_kept") && shown.contains("completed"),
                "{reference}: {shown}"
            );

            let (out, captured) = Output::memory();
            prompt_log(&args(&[reference]), &out).unwrap();
            let shown = text(captured.out.clone());
            assert!(shown.contains("active v1"), "{reference}: {shown}");
        }
        let (out, captured) = Output::memory();
        list(&[], &out).unwrap();
        assert!(!text(captured.out).contains("removed"));
    }

    #[test]
    fn duration_parsing_accepts_minutes_hours_and_days() {
        assert_eq!(parse_duration_minutes("30m"), Some(30));
        assert_eq!(parse_duration_minutes("2h"), Some(120));
        assert_eq!(parse_duration_minutes(" 1d "), Some(1440));
        assert_eq!(parse_duration_minutes("30"), None);
        assert_eq!(parse_duration_minutes("m"), None);
        assert_eq!(parse_duration_minutes("30x"), None);
    }

    /// `--every` keeps a sub-minute cadence in seconds and stores everything
    /// longer in whole minutes, the unit older rows already carry.
    #[test]
    fn every_parses_seconds_and_longer_units_into_their_stored_fields() {
        let seconds = parse_interval("5s").expect("seconds parse");
        assert_eq!(seconds["every_seconds"], serde_json::json!(5));
        assert_eq!(seconds["every_minutes"], serde_json::Value::Null);
        assert!(seconds["anchor"].as_i64().unwrap() > 0, "{seconds}");

        for (value, minutes) in [("30m", 30), ("2h", 120), ("1d", 1440)] {
            let parsed = parse_interval(value).expect(value);
            assert_eq!(
                parsed["every_minutes"],
                serde_json::json!(minutes),
                "{value}"
            );
            assert_eq!(parsed["every_seconds"], serde_json::Value::Null, "{value}");
        }

        // No unit, no number, or a zero cadence is a refusal, not a guess.
        for value in ["30", "s", "30x", "0s", "0m"] {
            assert!(parse_interval(value).is_none(), "{value}");
        }
    }

    /// `prompt log` and `prompt apply` are the version history: applying an
    /// older version puts it in force and keeps the one it replaced.
    #[tokio::test]
    async fn prompt_apply_puts_a_stored_version_in_force_and_keeps_the_history() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&[
                "--name",
                "versioned",
                "--prompt",
                "the current prompt",
                "--cwd",
                "/tmp",
            ]),
            &setup,
        )
        .unwrap();
        let store = open_store().unwrap();
        let task = find_task(&store, "versioned").unwrap();
        store
            .insert_revision(&future_tasks::PromptRevision {
                id: "rev_older".to_string(),
                task_id: task.id.clone(),
                // Out of sequence on purpose: what `prompt apply` writes is the
                // *next* version, so the fixture only has to avoid the numbers
                // that write will use (v1 for the replaced one, v2 for the new
                // one).
                version: 3,
                prompt: "an earlier prompt".to_string(),
                source: future_tasks::REVISION_SOURCE_USER.to_string(),
                status: future_tasks::REVISION_STATUS_SUPERSEDED.to_string(),
                reason: Some("shorter".to_string()),
                confidence: None,
                source_run_id: None,
                created_at: now_ms(),
            })
            .unwrap();

        // The log reads as a version list, oldest first, with the active one
        // marked (the task was created at v1; the v2 row is history).
        let (out, captured) = Output::memory();
        prompt_log(&args(&["versioned"]), &out).unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("active v1"), "{shown}");
        assert!(shown.contains("v3"), "{shown}");

        let (out, captured) = Output::memory();
        prompt_log(&args(&["versioned", "--json"]), &out).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed[0]["version"], 3);
        assert_eq!(parsed[0]["source"], "user");
        assert_eq!(parsed[0]["active"], false);

        let (out, captured) = Output::memory();
        prompt_apply(&args(&["versioned", "rev_older"]), &out).unwrap();
        let shown = text(captured.out.clone());
        assert!(shown.contains("now runs v2 (was v1)"), "{shown}");

        let store = open_store().unwrap();
        let stored = find_task(&store, "versioned").unwrap();
        assert_eq!(stored.prompt, "an earlier prompt");
        let revisions = store.list_revisions(&stored.id).unwrap();
        let live = revisions
            .iter()
            .find(|r| r.version == stored.prompt_version)
            .unwrap();
        assert_eq!(live.status, future_tasks::REVISION_STATUS_ACTIVE);
        assert_eq!(live.source, future_tasks::REVISION_SOURCE_ROLLBACK);
        // The version it replaced is kept, so the loop is reversible.
        assert!(revisions.iter().any(|r| r.prompt == "the current prompt"
            && r.status == future_tasks::REVISION_STATUS_SUPERSEDED));

        // Applying what is already in force is a no-op, not another version.
        let (out, captured) = Output::memory();
        prompt_apply(&args(&["versioned", "rev_older"]), &out).unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("already runs that version"), "{shown}");
        assert_eq!(
            open_store()
                .unwrap()
                .list_revisions(&stored.id)
                .unwrap()
                .len(),
            revisions.len()
        );
    }

    /// `--session-retention delete` is only meaningful for a task that opens a
    /// conversation per run, so the contradictory combination is refused where
    /// the user can still fix it rather than silently stored.
    #[tokio::test]
    async fn session_retention_delete_requires_a_new_conversation_per_run() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _c) = Output::memory();
        add(
            &args(&[
                "--name",
                "ephemeral",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--session",
                "new",
                "--session-retention",
                "delete",
            ]),
            &out,
        )
        .expect("a per-run conversation with delete is fine");

        let store = open_store().unwrap();
        let stored = find_task(&store, "ephemeral").unwrap();
        assert_eq!(
            stored.session_retention,
            future_tasks::SessionRetention::Delete
        );
        // `show` says what will happen rather than making the reader join two
        // settings in their head.
        let (out, captured) = Output::memory();
        show(&args(&["ephemeral"]), &out).unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("new per run, deleted after it"), "{shown}");

        // Reuse + delete is refused: the conversation is what the next run
        // continues.
        let (out, _c) = Output::memory();
        let error = add(
            &args(&[
                "--name",
                "contradiction",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--session",
                "existing",
                "--session-retention",
                "delete",
            ]),
            &out,
        )
        .unwrap_err();
        assert!(error.contains("needs --session new"), "{error}");

        // …and so is a value nobody understands.
        let (out, _c) = Output::memory();
        let error = add(
            &args(&[
                "--name",
                "typo",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--session-retention",
                "sometimes",
            ]),
            &out,
        )
        .unwrap_err();
        assert!(error.contains("keep|delete"), "{error}");

        // `edit` carries the same setting.
        let (out, _c) = Output::memory();
        edit(&args(&["ephemeral", "--session-retention", "keep"]), &out).unwrap();
        assert_eq!(
            open_store()
                .unwrap()
                .find_task_by_name("ephemeral")
                .unwrap()
                .unwrap()
                .session_retention,
            future_tasks::SessionRetention::Keep
        );
    }

    /// `output` prints a run's full answer, and says which run the text belongs
    /// to — a reused conversation holds every run's answer, so an unlabelled
    /// text would be attributed to the wrong one.
    #[tokio::test]
    async fn output_prints_a_runs_full_answer_with_its_identity() {
        let _guard = crate::test_env::lock_env().await;
        let home = Home::new();
        let agent = crate::test_server::MockAgent::respond(
            "get_last_assistant_text",
            &serde_json::json!({ "text": "the whole answer\nsecond line" }).to_string(),
        );
        let addr = crate::test_server::spawn_mock(agent.clone()).await;
        let _env = EnvGuard::set(&[("FUTURE_AGENT_GRPC_ADDR", std::ffi::OsString::from(addr))]);

        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "reads", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let store = open_store().unwrap();
        let task = find_task(&store, "reads").unwrap();
        store
            .insert_run(&future_tasks::TaskRun {
                id: "trn_read".to_string(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Manual,
                origin: future_tasks::RunOrigin::Cli,
                actor: None,
                due_at: None,
                status: future_tasks::RunStatus::Completed,
                thread_id: Some("thr_1".to_string()),
                session_id: Some("sess_1".to_string()),
                run_id: None,
                prompt_version: Some(1),
                result_summary: Some("truncated…".to_string()),
                feedback: None,
                feedback_note: None,
                started_at: Some(1_000),
                finished_at: Some(2_000),
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            })
            .unwrap();

        let (out, captured) = Output::memory();
        output(&args(&["trn_read"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(
            shown.contains("reads · run trn_read · completed"),
            "{shown}"
        );
        assert!(shown.contains("session sess_1"), "{shown}");
        assert!(shown.contains("the whole answer"), "{shown}");
        assert_eq!(
            agent.seen_of("get_last_assistant_text")[0].session_id,
            "sess_1",
            "the run's own conversation is read"
        );

        // `--tail` is for reading the end of a long answer.
        let (out, captured) = Output::memory();
        output(&args(&["trn_read", "--tail", "1"]), &out)
            .await
            .unwrap();
        let shown = text(captured.out);
        assert!(shown.trim_end().ends_with("second line"), "{shown}");
        assert!(!shown.contains("the whole answer"), "{shown}");

        // The answer saved on the run wins, and the conversation is not read at
        // all — it may not even be there any more.
        let store = open_store().unwrap();
        store
            .set_run_output("trn_read", "the saved answer")
            .unwrap();
        store
            .mark_run_conversation_deleted("trn_read")
            .expect("deleted");
        let (out, captured) = Output::memory();
        output(&args(&["trn_read"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("the saved answer"), "{shown}");
        assert!(
            shown.contains("was deleted after it settled"),
            "the reader is told where the answer comes from: {shown}"
        );
        assert!(
            !shown.contains("session sess_1"),
            "a deleted conversation is not named as if it were openable: {shown}"
        );
        assert_eq!(
            agent.seen_of("get_last_assistant_text").len(),
            2,
            "a saved answer needs no agent round trip"
        );

        let (out, captured) = Output::memory();
        output(&args(&["trn_read", "--json"]), &out).await.unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["text"], "the saved answer");
        assert_eq!(parsed["source"], "run");
        assert_eq!(parsed["sessionDeleted"], true);
        assert!(parsed["sessionId"].is_null());

        // A run with neither an answer nor a conversation (it failed before
        // prompting) is a message, not a panic, and the CLI does not call the
        // agent for it.
        let store = open_store().unwrap();
        let mut orphan = store.get_run("trn_read").unwrap().unwrap();
        orphan.id = "trn_orphan".to_string();
        orphan.session_id = None;
        orphan.session_deleted = false;
        orphan.error_message = Some("agent unreachable".to_string());
        store.insert_run(&orphan).unwrap();
        let (out, _c) = Output::memory();
        let error = output(&args(&["trn_orphan"]), &out).await.unwrap_err();
        assert!(
            error.contains("has no answer and no conversation"),
            "{error}"
        );
        assert!(error.contains("agent unreachable"), "{error}");
        assert_eq!(agent.seen_of("get_last_assistant_text").len(), 2);
        let _ = home;
    }

    /// A run still in flight has neither an answer nor a conversation yet, and
    /// that is not a failure: `output` reports the ledger's `running` status
    /// instead of claiming it failed before prompting. A settled failed run
    /// with neither still gets the old error.
    #[tokio::test]
    async fn output_reports_a_running_run_as_still_running_not_failed() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "watch", "--command", "sleep 5", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let store = open_store().unwrap();
        let task = find_task(&store, "watch").unwrap();
        let run = |id: &str, status: future_tasks::RunStatus, finished_at: Option<i64>| {
            future_tasks::TaskRun {
                id: id.to_string(),
                task_id: task.id.clone(),
                kind: future_tasks::RunKind::Manual,
                origin: future_tasks::RunOrigin::Cli,
                actor: None,
                due_at: None,
                status,
                thread_id: None,
                session_id: None,
                run_id: None,
                prompt_version: Some(1),
                result_summary: None,
                feedback: None,
                feedback_note: None,
                started_at: Some(1_000),
                finished_at,
                error_message: None,
                session_deleted: false,
                finish_reason: None,
                finish_note: None,
            }
        };
        store
            .insert_run(&run("trn_running", future_tasks::RunStatus::Running, None))
            .unwrap();

        let (out, captured) = Output::memory();
        output(&args(&["trn_running"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(
            shown.contains("still running") && shown.contains("no readable output yet"),
            "{shown}"
        );
        assert!(!shown.contains("failed before prompting"), "{shown}");

        let (out, captured) = Output::memory();
        output(&args(&["trn_running", "--json"]), &out)
            .await
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text(captured.out)).unwrap();
        assert_eq!(parsed["status"], "running");
        assert!(parsed["text"].is_null());
        assert!(parsed["source"].is_null());

        // A settled failure with no answer and no conversation still errors as
        // before. (Its `error_message` fallback is unchanged.)
        store
            .insert_run(&run(
                "trn_failed",
                future_tasks::RunStatus::Failed,
                Some(2_000),
            ))
            .unwrap();
        let (out, _c) = Output::memory();
        let error = output(&args(&["trn_failed"]), &out).await.unwrap_err();
        assert!(
            error.contains("failed before prompting"),
            "a terminal failed run keeps the old wording: {error}"
        );
        assert!(!error.contains("running"), "{error}");
    }

    /// A run whose advice is stored on it: the note must name *both* facts a
    /// reader needs — that the conversation is gone (so they stop looking for
    /// it) and that the text they are about to read is a capped head…tail (so
    /// they do not treat a truncated answer as the whole one).
    #[tokio::test]
    async fn output_says_when_a_deleted_runs_answer_was_capped() {
        use future_tasks::kernel::RUN_OUTPUT_CHARS;

        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "reads", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let store = open_store().unwrap();
        let task = find_task(&store, "reads").unwrap();
        let run = future_tasks::TaskRun {
            id: "trn_capped".to_string(),
            task_id: task.id.clone(),
            kind: future_tasks::RunKind::Manual,
            origin: future_tasks::RunOrigin::Cli,
            actor: None,
            due_at: None,
            status: future_tasks::RunStatus::Completed,
            thread_id: Some("thr_1".to_string()),
            session_id: Some("sess_1".to_string()),
            run_id: None,
            prompt_version: Some(1),
            result_summary: Some("summary".to_string()),
            feedback: None,
            feedback_note: None,
            started_at: Some(1_000),
            finished_at: Some(2_000),
            error_message: None,
            session_deleted: false,
            finish_reason: None,
            finish_note: None,
        };
        store.insert_run(&run).unwrap();
        let full = "x".repeat(RUN_OUTPUT_CHARS);
        store.set_run_output("trn_capped", &full).unwrap();
        store
            .mark_run_conversation_deleted("trn_capped")
            .expect("deleted");

        let (out, captured) = Output::memory();
        output(&args(&["trn_capped"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(
            shown.contains(&format!(
                "(capped at {RUN_OUTPUT_CHARS} characters, head…tail)"
            )),
            "{shown}"
        );
        assert_eq!(
            shown.matches('x').count(),
            RUN_OUTPUT_CHARS,
            "the whole saved answer is printed, not the summary"
        );

        // One character short of the cap is *not* capped — the threshold is
        // the boundary the kernel truncates at, not "long-ish".
        let mut short = store.get_run("trn_capped").unwrap().unwrap();
        short.id = "trn_short".to_string();
        store.insert_run(&short).unwrap();
        store
            .set_run_output("trn_short", &"y".repeat(RUN_OUTPUT_CHARS - 1))
            .unwrap();
        let (out, captured) = Output::memory();
        output(&args(&["trn_short"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(shown.contains("was deleted after it settled"), "{shown}");
        assert!(!shown.contains("capped at"), "{shown}");

        // An empty saved answer is "no answer yet", never a blank line: the
        // reader otherwise cannot tell an empty run from a broken command.
        let mut empty = store.get_run("trn_capped").unwrap().unwrap();
        empty.id = "trn_empty".to_string();
        store.insert_run(&empty).unwrap();
        store.set_run_output("trn_empty", "").unwrap();
        let (out, captured) = Output::memory();
        output(&args(&["trn_empty"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(
            shown.contains("(the run's conversation has no assistant answer yet)"),
            "{shown}"
        );
    }

    /// A conversation that a *later* run also used holds every run's answer, so
    /// `output` has to say which run the text it prints belongs to.
    #[tokio::test]
    async fn output_notes_a_conversation_a_later_run_reused() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let agent = crate::test_server::MockAgent::respond(
            "get_last_assistant_text",
            &serde_json::json!({ "text": "the latest answer" }).to_string(),
        );
        let addr = crate::test_server::spawn_mock(agent.clone()).await;
        let _env = EnvGuard::set(&[("FUTURE_AGENT_GRPC_ADDR", std::ffi::OsString::from(addr))]);

        let (setup, _c) = Output::memory();
        add(
            &args(&["--name", "shared", "--prompt", "p", "--cwd", "/tmp"]),
            &setup,
        )
        .unwrap();
        let store = open_store().unwrap();
        let task = find_task(&store, "shared").unwrap();
        let run = |id: &str, started_at: i64| future_tasks::TaskRun {
            id: id.to_string(),
            task_id: task.id.clone(),
            kind: future_tasks::RunKind::Manual,
            origin: future_tasks::RunOrigin::Cli,
            actor: None,
            due_at: None,
            status: future_tasks::RunStatus::Completed,
            thread_id: None,
            session_id: Some("sess_shared".to_string()),
            run_id: None,
            prompt_version: Some(1),
            result_summary: None,
            feedback: None,
            feedback_note: None,
            started_at: Some(started_at),
            finished_at: None,
            error_message: None,
            session_deleted: false,
            finish_reason: None,
            finish_note: None,
        };
        // The run asked for is the earlier one and has no saved answer, so the
        // text comes from the conversation — which the later run also wrote to.
        store.insert_run(&run("trn_first", 1_000)).unwrap();
        store.insert_run(&run("trn_second", 2_000)).unwrap();

        let (out, captured) = Output::memory();
        output(&args(&["trn_first"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(
            shown.contains("this conversation was used again by run trn_second"),
            "{shown}"
        );
        assert!(shown.contains("the latest answer"), "{shown}");

        // The later run itself has no *later* run, so it carries no note: the
        // warning is about a mismatch, not about reuse in general.
        let (out, captured) = Output::memory();
        output(&args(&["trn_second"]), &out).await.unwrap();
        let shown = text(captured.out);
        assert!(!shown.contains("used again by run"), "{shown}");
        assert_eq!(agent.seen_of("get_last_assistant_text").len(), 2);
    }

    /// `edit` carries every `add` setting, including the retention switch — and
    /// refuses a value nobody understands instead of storing it verbatim.
    #[tokio::test]
    async fn edit_switches_session_retention_and_refuses_an_unknown_value() {
        let _guard = crate::test_env::lock_env().await;
        let _home = Home::new();
        let (out, _c) = Output::memory();
        add(
            &args(&[
                "--name",
                "ephemeral",
                "--prompt",
                "p",
                "--cwd",
                "/tmp",
                "--session",
                "new",
            ]),
            &out,
        )
        .unwrap();

        let (out, captured) = Output::memory();
        edit(&args(&["ephemeral", "--session-retention", "delete"]), &out).unwrap();
        assert_eq!(
            open_store()
                .unwrap()
                .find_task_by_name("ephemeral")
                .unwrap()
                .unwrap()
                .session_retention,
            future_tasks::SessionRetention::Delete
        );
        assert!(
            text(captured.out).contains("Updated task"),
            "edit reports it"
        );
        let (out, captured) = Output::memory();
        show(&args(&["ephemeral"]), &out).unwrap();
        assert!(
            text(captured.out).contains("new per run, deleted after it"),
            "the switch is visible where the next run reads it"
        );

        let (out, _captured) = Output::memory();
        let error = edit(
            &args(&["ephemeral", "--session-retention", "sometimes"]),
            &out,
        )
        .unwrap_err();
        assert!(error.contains("unknown --session-retention"), "{error}");
        assert!(error.contains("keep|delete"), "{error}");
        assert_eq!(
            open_store()
                .unwrap()
                .find_task_by_name("ephemeral")
                .unwrap()
                .unwrap()
                .session_retention,
            future_tasks::SessionRetention::Delete,
            "a refused value is not stored"
        );
    }
}
