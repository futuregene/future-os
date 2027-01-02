//! Council's authority is the executing host, not the window or the currently
//! selected conversation. Local and paired readers enter through the same gate.
mod account;
mod advisor;
mod decider;
mod decisions;
use decisions::{consent, reserve_decision};
mod artifacts;
mod attachments;
mod attention;
mod binding;
mod briefs;
mod care;
mod chat;
mod control;
#[cfg(test)]
mod coverage_tests;
mod create;
mod discovery;
mod dispatch;
mod editions;
mod gateway;
mod learning;
mod ledger;
mod memory;
mod policy;
mod reader;
mod removal;
mod results;
mod reviewer;
mod routing;
mod watch;

use std::path::Path;
use std::time::Duration;

use account::Account;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde_json::{json, Value};

pub(crate) use account::sign_out;
pub(crate) use watch::{start, terminal_event};

const INVALID: &str = "COUNCIL_INVALID";
const STORAGE: &str = "COUNCIL_STORAGE";
const SCOPE: &str = "COUNCIL_SCOPE";
const CONFLICT: &str = "COUNCIL_CONFLICT";
const DISABLED: &str = "COUNCIL_DISABLED";
type Result<T> = std::result::Result<T, String>;

// A damaged choice is not a successful output. Never invent option IDs or
// answer it on behalf of the user; keep the original conversation reachable.
fn requires_answer(text: &str) -> bool {
    if future_agent::prompt::reply_offers_choice(text) {
        return true;
    }
    let mut lines = text.trim_end().lines().rev().map(str::trim);
    if lines.next() != Some("```") {
        return false;
    }
    let mut options = 0;
    for line in lines {
        if let Some(fence) = line.strip_prefix("```") {
            return options > 0 && fence.trim().eq_ignore_ascii_case("futureos-choice");
        }
        if line.starts_with("option:") {
            options += 1;
        }
    }
    false
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn storage(_: rusqlite::Error) -> String {
    STORAGE.into()
}

/// Keep the WAL sidecar files in place when the last connection closes.
///
/// Council opens a fresh connection per operation and discovery runs a worker
/// beside the request that polls it. Without persistent WAL, whichever
/// connection closes last checkpoints and unlinks `-wal` and `-shm`. On Windows
/// that unlink races a connection opening the same sidecars in the same process
/// and leaves it retrying inside SQLite's WAL layer until it fails with
/// `SQLITE_PROTOCOL`, which surfaces here as `COUNCIL_STORAGE`. Leaving the
/// files in place lets every connection join the same shared-memory index.
fn persist_wal(db: &Connection) -> Result<()> {
    let mut on: std::os::raw::c_int = 1;
    // SAFETY: `db` is a live connection for the duration of the call, `on`
    // outlives it, and SQLITE_FCNTL_PERSIST_WAL reads the flag without writing
    // through the pointer.
    let rc = unsafe {
        rusqlite::ffi::sqlite3_file_control(
            db.handle(),
            c"main".as_ptr(),
            rusqlite::ffi::SQLITE_FCNTL_PERSIST_WAL,
            (&mut on as *mut std::os::raw::c_int).cast(),
        )
    };
    // A private in-memory database has no sidecar files to keep.
    if rc == rusqlite::ffi::SQLITE_OK || rc == rusqlite::ffi::SQLITE_NOTFOUND {
        Ok(())
    } else {
        Err(STORAGE.into())
    }
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    field_text(&v[key])
}

fn field_text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        .ok_or_else(|| INVALID.into())
}

fn items<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| STORAGE.into())
}

fn by_id<'a>(rows: &'a [Value], id: &str) -> Result<&'a Value> {
    rows.iter()
        .find(|r| r["id"] == id)
        .ok_or_else(|| "COUNCIL_NOT_FOUND".into())
}

fn check_project<'a>(state: &'a Value, id: &str) -> Result<&'a Value> {
    by_id(items(state, "projects")?, id)
}

fn active_project<'a>(state: &'a Value, id: &str) -> Result<&'a Value> {
    let project = check_project(state, id)?;
    if project["paused"] != false {
        return Err("COUNCIL_PAUSED".into());
    }
    Ok(project)
}

fn in_project(project: &Value, session: &str) -> Result<bool> {
    Ok(items(project, "sessionIds")?.iter().any(|s| s == session))
}

fn mutate<T>(db: &mut Connection, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let result = f(&tx)?;
    tx.commit().map_err(storage)?;
    Ok(result)
}

fn enabled(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT enabled FROM council_settings WHERE singleton=1",
        [],
        |r| r.get(0),
    )
    .map_err(storage)
}

// A legacy, unversioned offer is valid only on first use. Check before
// reserving the receipt. A subsequent activation needs a new versioned offer.
fn first_start(db: &Connection) -> Result<bool> {
    db.query_row(
        "SELECT enabled=0 AND NOT EXISTS(SELECT 1 FROM council_receipts)
         AND NOT EXISTS(SELECT 1 FROM council_projects)
         AND EXISTS(SELECT 1 FROM council_organizer WHERE enabled=2)
         AND EXISTS(SELECT 1 FROM council_decider WHERE revision=1 AND enabled=0)
         AND EXISTS(SELECT 1 FROM council_review_policy WHERE revision=1 AND mode='off')
         FROM council_settings WHERE singleton=1",
        [],
        |row| row.get(0),
    )
    .map_err(storage)
}

fn require_enabled(db: &Connection) -> Result<()> {
    if enabled(db)? {
        Ok(())
    } else {
        Err(DISABLED.into())
    }
}

fn disable_on_logout(path: &Path) -> Result<()> {
    if path.is_file() && !path.is_symlink() {
        let mut db = ledger::open(path)?;
        care::init(&db)?;
        mutate(&mut db, |tx| {
            pause_duties(tx, None, now())?;
            tx.execute(
                "UPDATE council_settings SET enabled=0 WHERE singleton=1",
                [],
            )
            .map_err(storage)?;
            Ok(())
        })?;
    }
    Ok(())
}

fn open(path: &Path) -> Result<Connection> {
    // Several migrations read the stored schema version before any write.
    // Lock before reading: a simultaneous settlement must not invalidate a
    // deferred WAL read snapshot while upgrading it to a writer.
    let mut db = ledger::open(path)?;
    db.set_transaction_behavior(TransactionBehavior::Immediate);
    account::init(&db)?;
    discovery::init(&db)?;
    care::init(&db)?;
    memory::init(&db)?;
    binding::init(&db)?;
    discovery::organize::init(&db)?;
    decisions::init(&db)?;
    policy::init(&db)?;
    attention::init(&db)?;
    watch::init(&db)?;
    results::init(&db)?;
    learning::init(&db)?;
    artifacts::init(&db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_turn_limits(
        request TEXT PRIMARY KEY REFERENCES council_receipts(request_id) ON DELETE CASCADE,
        phase TEXT NOT NULL, read_only INTEGER NOT NULL CHECK (read_only IN (0,1)));
        CREATE INDEX IF NOT EXISTS council_session_runs ON council_receipts(session_id,run_id);
        CREATE TABLE IF NOT EXISTS council_page_epoch (
            id INTEGER PRIMARY KEY CHECK(id=1), token TEXT NOT NULL);
        INSERT OR IGNORE INTO council_page_epoch VALUES(1,hex(randomblob(16)));
        CREATE TRIGGER IF NOT EXISTS council_page_project_removed AFTER DELETE ON council_projects
            BEGIN UPDATE council_page_epoch SET token=hex(randomblob(16)); END;
        CREATE TRIGGER IF NOT EXISTS council_page_off AFTER UPDATE OF enabled ON council_settings
            WHEN NEW.enabled=0 BEGIN UPDATE council_page_epoch SET token=hex(randomblob(16)); END;
        CREATE TRIGGER IF NOT EXISTS council_page_forget AFTER DELETE ON council_entries
            BEGIN UPDATE council_page_epoch SET token=hex(randomblob(16)); END;
        CREATE TRIGGER IF NOT EXISTS council_page_memory AFTER UPDATE ON council_memory_projects
            BEGIN UPDATE council_page_epoch SET token=hex(randomblob(16)); END;
        CREATE TRIGGER IF NOT EXISTS council_page_move AFTER UPDATE ON council_memberships
            BEGIN UPDATE council_page_epoch SET token=hex(randomblob(16)); END;
        CREATE TRIGGER IF NOT EXISTS council_page_unassign AFTER DELETE ON council_memberships
            BEGIN UPDATE council_page_epoch SET token=hex(randomblob(16)); END;",
    )
    .map_err(storage)?;
    reader::init(&db)?;
    reviewer::init(&db)?;
    control::init(&db)?;
    chat::init(&db)?;
    editions::init(&db)?;
    removal::init(&db)?;
    db.set_transaction_behavior(TransactionBehavior::Deferred);
    Ok(db)
}

/// SQLite work is short and transactional. In particular this closure cannot
/// wait on an Agent, a paired peer or user confirmation while holding a lock.
async fn database<T: Send + 'static>(
    who: &Account,
    f: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    let who = who.clone();
    crate::runtime::run_blocking(move || {
        who.check()?;
        who.prepare_directory()?;
        let mut db = open(&who.path)?;
        who.check()?;
        f(&mut db)
    })
    .await
    .map_err(|_| STORAGE)?
}

fn status(scope: &str, enabled: bool) -> Value {
    json!({"enabled":enabled,"scopeId":scope,"signedIn":!scope.is_empty(),"agentAvailable":false,
           "projects":[],"sessions":[],"entries":[],"receipts":[],"duties":[],"incidents":[],"memories":[],"trials":[],"models":[],
           "policy":{"revision":0,"mode":"fixed","coordinatorModel":"","profiles":[],"learning":"off","frozen":true}})
}

fn merge(into: &mut Value, value: Value) -> Result<()> {
    let Value::Object(fields) = value else {
        return Err(STORAGE.into());
    };
    into.as_object_mut().ok_or(STORAGE)?.extend(fields);
    Ok(())
}

#[cfg(test)]
fn project_view(db: &mut Connection, scope: &str, local: bool, project: &str) -> Result<Value> {
    snapshot_view(db, scope, local, project, vec![], &[])
}

fn snapshot_view(
    db: &mut Connection,
    scope: &str,
    local: bool,
    project: &str,
    sessions: Vec<Value>,
    pending: &[String],
) -> Result<Value> {
    history_view(db, scope, local, project, sessions, pending, (0, None))
}

fn history_view(
    db: &mut Connection,
    scope: &str,
    local: bool,
    project: &str,
    mut sessions: Vec<Value>,
    pending: &[String],
    (page, expected_epoch): (usize, Option<&str>),
) -> Result<Value> {
    let tx = db.transaction().map_err(storage)?;
    require_enabled(&tx)?;
    let epoch = page_epoch(&tx)?;
    if expected_epoch.is_some_and(|expected| expected != epoch) {
        return Err("COUNCIL_STALE".into());
    }
    let mut view = status(scope, true);
    merge(&mut view, reader::project(&tx, project, page, &sessions)?)?;
    reader::portraits(&tx, &mut view)?;
    view["runHealth"] = true.into();
    view["autoIntent"] = true.into();
    view["defaultDiscovery"] = true.into();
    view["projectHistoryDiscovery"] = true.into();
    view["addSuggestedProjects"] = true.into();
    view["organizeLocalOnly"] = discovery::organize::local_only(&tx)?.into();
    view["filingSuggestions"] =
        Value::Array(discovery::organize::visible_suggestions(&tx, &sessions)?);
    view["discovery"] = discovery::summary(&tx)?;
    view["decider"] = decisions::snapshot(&tx)?;
    view["automationRevision"] = view["decider"]["revision"].clone();
    if local {
        view["submitAttachments"] = true.into();
        if discovery::intake::available() {
            view["intake"] = "local".into();
        } else if view["decider"]["enabled"] == true {
            view["intake"] = "decider".into();
        } else {
            view["intake"] = "rules".into();
        }
    }
    merge(&mut view, reviewer::snapshot(&tx, now())?)?;
    view["autoOrganize"] = discovery::organize::enabled(&tx)?.into();
    binding::project(&tx, &mut sessions)?;
    gateway::badge::attach_keys(scope, &mut sessions);
    briefs::enrich(&tx, &mut sessions)?;
    view["sessions"] = Value::Array(sessions);
    let receipts = view["receipts"].as_array_mut().ok_or(STORAGE)?;
    for id in pending {
        if !receipts.iter().any(|r| r["requestId"] == id.as_str()) {
            if let Some(mut received) = ledger::lookup(&tx, id)? {
                received["requestId"] = json!(id);
                receipts.push(received);
            }
        }
    }
    control::project(&tx, &mut view)?;
    artifacts::project(&tx, &mut view)?;
    editions::project(&tx, &mut view)?;
    merge(&mut view, care::snapshot(&tx)?)?;
    removal::project(&tx, &mut view)?;
    merge(&mut view, policy::snapshot(&tx)?)?;
    view["modelStats"] = Value::Array(policy::profiles(&tx)?);
    merge(&mut view, learning::snapshot(&tx)?)?;
    let reminders = attention::for_reader(&tx, &view["sessions"], now())?;
    merge(&mut view, reminders)?;
    if !project.is_empty() {
        check_project(&view, project)?;
        let memories = if local {
            memory::snapshot_for_ui(&tx, project, true)?
        } else {
            memory::snapshot(&tx, project)?
        };
        merge(&mut view, memories)?;
    }
    chat::project(&tx, &mut view)?;
    if !local {
        view["_councilPageEpoch"] = page_epoch(&tx)?.into();
    }
    tx.commit().map_err(storage)?;
    Ok(view)
}

fn page_epoch(db: &Connection) -> Result<String> {
    db.query_row("SELECT token FROM council_page_epoch WHERE id=1 AND EXISTS (SELECT 1 FROM council_settings WHERE enabled=1)", [], |row| row.get(0)).map_err(storage)
}

// One read-only query per large page. Never rehydrate the ledger, invoke an
// Agent or hold the transport cache lock across account or disk access.
pub(crate) async fn page_current(scope: &str, epoch: &str) -> bool {
    let Ok(Some(who)) = account::verified().await else {
        return false;
    };
    if who.scope != scope || who.path.is_symlink() || who.path.parent().is_none_or(Path::is_symlink)
    {
        return false;
    }
    let result = crate::runtime::run_blocking(move || {
        who.check()?;
        let db = Connection::open_with_flags(&who.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(storage)?;
        persist_wal(&db)?;
        let token = page_epoch(&db)?;
        who.check()?;
        Ok::<_, String>(token)
    })
    .await;
    matches!(result, Ok(Ok(token)) if token == epoch)
}

fn pause_duties(tx: &Transaction<'_>, project: Option<&str>, at: i64) -> Result<()> {
    for duty in items(&care::snapshot(tx)?, "duties")? {
        if duty["state"] == "active" && project.is_none_or(|p| duty["projectId"] == p) {
            care::apply(
                tx,
                &json!({"requestId":uuid::Uuid::new_v4().to_string(),"op":"controlDuty","action":"pause","id":duty["id"],"revision":duty["revision"],"nowMs":at}),
            )?;
        }
    }
    Ok(())
}

fn validate_source(state: &Value, duty: &Value) -> Result<()> {
    let project = active_project(state, field(duty, "projectId")?)?;
    if !in_project(project, field(duty, "sourceId")?)? {
        return Err(SCOPE.into());
    }
    Ok(())
}

fn check_duty(state: &Value, session: &str) -> Result<()> {
    if items(state, "duties")?
        .iter()
        .any(|d| d["sourceId"] == session && d["state"] != "ended")
    {
        return Err("COUNCIL_DUTY_BLOCKED".into());
    }
    Ok(())
}

/// Only explicitly selected user actions get into this dispatcher. Observation,
/// settlement, policy evidence and activation permits have no wire operation.
fn apply(tx: &Transaction<'_>, req: &Value, local: bool, probed: &[Value]) -> Result<Value> {
    let op = field(req, "op")?;
    let at = req["nowMs"].as_i64().ok_or(INVALID)?;
    match op {
        "enable" => {
            if req["enabled"] == false {
                pause_duties(tx, None, at)?;
            }
            ledger::apply(tx, req)
        }
        "setReviewPolicy" | "reviewPreference" | "reviewFeedback" | "stopReview" => {
            reviewer::apply(tx, req)
        }
        "setDecider" => decisions::configure(tx, req),
        "setChatModel" => chat::configure(tx, req),
        "clearChat" | "deleteChatMessage" => chat::remove(tx, req),
        "resumeLocalFiling" => {
            discovery::organize::resume_local(tx)?;
            Ok(json!({"requestId":req["requestId"],"status":"saved"}))
        }
        "setAutoOrganize" => {
            discovery::organize::configure(tx, req["enabled"].as_bool().ok_or(INVALID)?)?;
            Ok(json!({"requestId":req["requestId"],"status":"saved"}))
        }
        "saveProject" => {
            let receipt = ledger::apply(tx, req)?;
            if req["paused"] == true {
                pause_duties(tx, Some(field(&receipt, "entryId")?), at)?;
            }
            Ok(receipt)
        }
        "createFromSessions" | "addSuggestedProjects" => create::apply(tx, req, probed),
        "confirmFiling" => {
            check_duty(&care::snapshot(tx)?, field(req, "sessionId")?)?;
            discovery::organize::confirm(tx, req, probed)
        }
        "assign" => {
            let sid = field(req, "sessionId")?;
            if req["projectId"] != req["previousProjectId"] {
                check_duty(&care::snapshot(tx)?, sid)?;
            }
            ledger::apply(tx, req)
        }
        "removeProject" | "removeFiledProject" => removal::remove(tx, req),
        "dismissSuggestion" | "dismissSuggestions" => removal::dismiss(tx, req),
        "participation" | "mark" | "feedback" => ledger::apply(tx, req),
        "forgetEntry" => {
            let receipt = ledger::apply(tx, req)?;
            memory::discard_suggestion(tx, field(req, "id")?)?;
            Ok(receipt)
        }
        "snooze" => {
            binding::check(tx, req)?;
            attention::apply(tx, req)
        }
        "phaseParticipation" => attention::apply(tx, req),
        "saveEntry" if req["kind"] == "idea" => ledger::apply(tx, req),
        "resolveWork" => {
            artifacts::bind(tx, req)?;
            let receipt = ledger::apply(tx, req)?;
            watch::outcome(tx, req)?;
            memory::capture_verdict(tx, req)?;
            Ok(receipt)
        }
        "saveDuty" => {
            validate_source(&ledger::membership(tx)?, &req["duty"])?;
            care::apply(tx, req)
        }
        "controlDuty" => {
            if matches!(req["action"].as_str(), Some("activate" | "resume")) {
                let duties = care::snapshot(tx)?;
                let duty = by_id(items(&duties, "duties")?, field(req, "id")?)?;
                validate_source(&ledger::membership(tx)?, duty)?;
            }
            match care::apply(tx, req) {
                // Expiry is checked before any transition. Preserve this final
                // refusal so even a lost response can be reconciled by ID.
                Err(reason) if reason == "COUNCIL_EXPIRED" => Ok(json!({
                    "requestId":req["requestId"],"status":"rejected","detail":reason
                })),
                result => result,
            }
        }
        "saveMemory" | "forgetMemory" => {
            let obj = if op == "saveMemory" {
                &req["memory"]
            } else {
                req
            };
            let pid = field(obj, "projectId")?;
            check_project(&ledger::membership(tx)?, pid)?;
            if !local {
                if op == "saveMemory" && obj["access"] != "shareable" {
                    return Err("COUNCIL_FORBIDDEN".into());
                }
                if let Some(id) = obj.get("id").and_then(Value::as_str) {
                    let visible = memory::snapshot(tx, pid)?;
                    by_id(items(&visible, "memories")?, id)?;
                }
            }
            memory::apply(tx, req)
        }
        "improvement" => learning::apply(tx, req),
        "savePolicy" | "trialControl" => policy::apply(tx, req),
        _ => Err(INVALID.into()),
    }
}

#[cfg(test)]
fn store(db: &mut Connection, req: &Value, local: bool) -> Result<Value> {
    store_bound(db, req, local, None, &[])
}

#[cfg(test)]
fn store_bound(
    db: &mut Connection,
    req: &Value,
    local: bool,
    binding: Option<&Account>,
    probed: &[Value],
) -> Result<Value> {
    store_with_reviewer(db, req, local, binding, probed, None)
}

fn store_with_reviewer(
    db: &mut Connection,
    req: &Value,
    local: bool,
    binding: Option<&Account>,
    probed: &[Value],
    reviewer_model: Option<&str>,
) -> Result<Value> {
    mutate(db, |tx| {
        let defaults = req["op"] == "enable" && req["automationDefaults"] == true;
        let offer = req.get("automationRevision");
        let fresh = defaults && offer.is_none() && first_start(tx)?;
        if req["op"] != "enable" {
            require_enabled(tx)?;
        }
        if let Some(receipt) = ledger::reserve(tx, req)? {
            return Ok(receipt);
        }
        if (offer.is_some() && !defaults)
            || (defaults && (req["enabled"] != true || enabled(tx)? || (!fresh && offer.is_none())))
        {
            return Err(CONFLICT.into());
        }
        let receipt = apply(tx, req, local, probed)?;
        if defaults {
            decisions::configure(
                tx,
                &json!({"enabled":true,"revision":offer.unwrap_or(&json!(1)),"requestId":req["requestId"]}),
            )?;
            discovery::organize::configure(tx, true)?;
            if reviewer_model.is_some() || offer.is_some() {
                reviewer::activate(tx, reviewer_model.unwrap_or_default())?;
            }
        }
        if req["op"] == "enable" {
            if req["enabled"] == true {
                if let Some(account) = binding {
                    account.check()?;
                    account::remember(tx, account)?;
                }
            } else {
                tx.execute("DELETE FROM council_login", [])
                    .map_err(storage)?;
            }
        }
        ledger::settle(tx, &receipt)?;
        Ok(receipt)
    })
}

async fn catalogue(
    who: &Account,
    tracked: &[String],
    page: usize,
) -> (Result<(Vec<Value>, bool, bool)>, (Vec<String>, String)) {
    let (sessions, models) = tokio::join!(
        tokio::time::timeout(
            Duration::from_secs(14),
            gateway::badge::discover(who, tracked, page)
        ),
        reviewer::catalogue()
    );
    (
        sessions.unwrap_or_else(|_| Err("COUNCIL_AGENT_UNAVAILABLE".into())),
        models.unwrap_or_default(),
    )
}

fn tracked(db: &Connection, focus: &str) -> Result<Vec<String>> {
    require_enabled(db)?;
    let mut query = db
        .prepare(
            "SELECT session_id FROM council_memberships ORDER BY project_id=?1 DESC, rowid DESC",
        )
        .map_err(storage)?;
    let rows = query
        .query_map([focus], |r| r.get::<_, String>(0))
        .map_err(storage)?;
    rows.collect::<rusqlite::Result<Vec<_>>>().map_err(storage)
}

async fn snapshot(
    who: &Account,
    local: bool,
    project: String,
    receipt: Option<Value>,
    pending: Vec<String>,
    page: usize,
) -> Result<Value> {
    let focus = project.clone();
    let observed = std::time::Instant::now();
    let (tracked, epoch) =
        database(who, move |db| Ok((tracked(db, &focus)?, page_epoch(db)?))).await?;
    // Catalogue and inspection futures embed the whole Agent RPC chain;
    // box them so polling does not copy it onto the caller stack.
    let ((sessions, (models, default_model)), captured) = tokio::join!(
        Box::pin(catalogue(who, &tracked, page)),
        results::refresh(who)
    );
    captured?;
    let scope = who.scope.clone();
    let available = sessions.is_ok();
    let (mut sessions, read_incomplete, more) =
        sessions.unwrap_or_else(|_| (Vec::new(), true, false));
    let (running, incomplete) = Box::pin(gateway::orbit::collect(&mut sessions, local)).await;
    let mut view = database(who, move |db| {
        watch::refresh(db)?;
        let mut view = history_view(
            db,
            &scope,
            local,
            &project,
            sessions,
            &pending,
            (page, Some(&epoch)),
        )?;
        if more {
            view["moreHistory"] = true.into();
        }
        if available {
            let keys = gateway::badge::keys(&scope, items(&view, "sessions")?, &view)?;
            if project.is_empty() && page == 0 {
                gateway::badge::publish(&scope, epoch, observed, keys.clone());
            }
            view["briefKeys"] = json!(keys);
        }
        Ok(view)
    })
    .await?;
    who.check()?;
    view["runningSessionIds"] = json!(running);
    view["runningIncomplete"] = incomplete.into();
    view["agentAvailable"] = available.into();
    view["readIncomplete"] = read_incomplete.into();
    view["partial"] = (read_incomplete || page > 0 || view["moreHistory"] == true).into();
    if view["reviewPolicy"]["managed"] == true {
        let configured = view["chat"]["model"].as_str().ok_or(STORAGE)?;
        view["reviewPolicy"]["model"] = reviewer::select(&models, configured, &default_model)
            .unwrap_or_default()
            .into();
    }
    view["chat"]["models"] = json!(models);
    view["models"] = json!(models);
    if let Some(receipt) = receipt {
        view["receipt"] = receipt;
    }
    Ok(view)
}

/// The catalogue read failed before any change was admitted. Record that
/// negative result under the original id so a reconnect can unlock the draft.
/// A concurrent writer may already have won; its receipt always takes priority.
fn decline_probe(db: &mut Connection, req: &Value) -> Result<Value> {
    if !matches!(
        req["op"].as_str(),
        Some("snooze" | "assign" | "confirmFiling" | "createFromSessions" | "addSuggestedProjects")
    ) {
        return Err(INVALID.into());
    }
    mutate(db, |tx| {
        require_enabled(tx)?;
        if let Some(previous) = ledger::reserve(tx, req)? {
            return Ok(previous);
        }
        let refusal = json!({"requestId":req["requestId"],"status":"rejected","detail":"COUNCIL_AGENT_UNAVAILABLE"});
        ledger::settle(tx, &refusal)?;
        Ok(refusal)
    })
}

// A single user journey can await several host requests from the same task.
// Do not inline the largest Agent RPC state machine into every caller (the
// default test and executor stacks must also support new-session dispatch).
fn request(req: Value, local: bool) -> futures::future::BoxFuture<'static, Result<Value>> {
    Box::pin(request_inner(req, local))
}

async fn request_inner(mut req: Value, local: bool) -> Result<Value> {
    if !req.is_object() || req.to_string().len() > 128 * 1024 {
        return Err(INVALID.into());
    }
    let op = field(&req, "op")?.to_owned();
    // A paired reader may never name files on the executing host. Reject
    // even empty attachment fields on other operations, including suggestions.
    if req.get("attachments").is_some() && (!local || op != "submit") {
        return Err(INVALID.into());
    }
    let Some(who) = account::verified().await? else {
        return if op == "status" {
            Ok(status("", false))
        } else {
            Err("COUNCIL_AUTH_REQUIRED".into())
        };
    };
    if op != "status" && req["scopeId"] != who.scope {
        return Err(SCOPE.into());
    }
    // Discovery is advertised only by an initialized snapshot. Its own
    // read/write transactions check enabled state without rerunning migrations.
    if op == "discoverProjects" && who.path.is_file() {
        // Keep the discovery state machine off the caller poll stack for the
        // same reason as `request`: debug test threads have a 2 MB stack.
        return Box::pin(discovery::request(who, req, local)).await;
    }
    let probe = op == "status";
    let (on, keys, offer, revision, chat_home) = if who.path.is_file() {
        let scope = who.scope.clone();
        database(&who, move |db| {
            let on = enabled(db)?;
            let keys = if on && probe {
                gateway::badge::read(db, &scope)?
            } else {
                None
            };
            // A passive status probe carries no messages. Only advertise the
            // scoped chat fast path when first-run discovery isn't the home.
            let chat_home = on && probe && discovery::chat_home(db)?;
            let revision = if probe && !on {
                Some(decisions::settings(db)?.1)
            } else {
                None
            };
            Ok((
                on,
                keys,
                probe && !on && first_start(db)?,
                revision,
                chat_home,
            ))
        })
        .await?
    } else {
        (false, None, true, Some(1), false)
    };
    if probe {
        who.check()?;
        let mut view = status(&who.scope, on);
        if chat_home {
            view["chatHome"] = true.into();
        }
        if let Some(revision) = revision {
            view["reviewFollowsMain"] = true.into();
            view["automationRevision"] = revision.into();
        }
        if offer {
            view["automationDefaults"] = true.into();
        }
        if let Some(keys) = keys {
            view["briefKeys"] = json!(keys);
        }
        return Ok(view);
    }
    if !on && op != "enable" {
        return Err(DISABLED.into());
    }
    if op == "chatHistory" {
        return chat::history(&who, req, local).await;
    }
    if op == "preview" {
        // Inspect is a one-shot read, never applied as a board snapshot.
        // Fetch the selected work only; opening a second version must not
        // rescan the Agent catalogue or hydrate unrelated card bodies.
        let scope = who.scope.clone();
        let view = database(&who, move |db| {
            let tx = db.transaction().map_err(storage)?;
            require_enabled(&tx)?;
            let mut result = status(&scope, true);
            result["entries"] = Value::Array(ledger::read_entries(&tx, Some(field(&req, "id")?))?);
            control::project(&tx, &mut result)?;
            artifacts::project(&tx, &mut result)?;
            editions::project(&tx, &mut result)?;
            result["preview"] = artifacts::preview(&tx, &req)?;
            if !local {
                result["_councilPageEpoch"] = page_epoch(&tx)?.into();
            }
            Ok(result)
        })
        .await?;
        who.check()?;
        return Ok(view);
    }
    if op == "suggest" {
        // Recommendations are read only. Do not let an input carry a permit,
        // an acceptance contract, or a request id into shadow accounting.
        let mut view = Box::pin(snapshot(&who, local, String::new(), None, Vec::new(), 0)).await?;
        let models = items(&view, "models")?
            .iter()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        let question = req.clone();
        let mut suggestion = database(&who, move |db| {
            let tx = db.transaction().map_err(storage)?;
            require_enabled(&tx)?;
            let mut suggested = routing::suggest(&tx, &req)?;
            let query = json!({"op":"submit","phase":req["phase"]});
            if req.get("automatic").is_none() {
                if let Ok(route) = policy::select_scoped(&tx, &query, &models, &[], None) {
                    if let Some(model) = route.suggestion.or(route.selected) {
                        suggested["model"] = model.into();
                    }
                }
            }
            tx.rollback().map_err(storage)?;
            Ok(suggested)
        })
        .await?;
        if let Some(sid) = suggestion["sessionId"].as_str() {
            if !items(&view, "sessions")?
                .iter()
                .any(|s| s["id"] == sid && s["question"].is_null() && s["status"] != "approval")
            {
                suggestion
                    .as_object_mut()
                    .ok_or(STORAGE)?
                    .remove("sessionId");
            }
        }
        if let Some(mode) = question.get("intake") {
            // Never turn an on-device request into a paid lookup, even if
            // configuration changed between displaying the draft and sending it.
            if !local
                || mode != &view["intake"]
                || question["automatic"] != true
                || [
                    "attachments",
                    "references",
                    "sessionId",
                    "cwd",
                    "model",
                    "requestId",
                ]
                .iter()
                .any(|k| question.get(k).is_some())
            {
                return Err(INVALID.into());
            }
            match mode.as_str() {
                Some("local") => {
                    suggestion = tokio::time::timeout(
                        Duration::from_secs(12),
                        discovery::intake::suggest(&who, &question, &view),
                    )
                    .await
                    .map_err(|_| "COUNCIL_PLANNER_UNAVAILABLE")??;
                }
                Some("decider") => {
                    advisor::automatic(&who, &question, &view, &mut suggestion).await?;
                    suggestion["intake"] = "decider".into();
                }
                Some("rules") => suggestion["intake"] = "rules".into(),
                _ => return Err(INVALID.into()),
            }
        } else if question.get("automatic").is_some() {
            advisor::automatic(&who, &question, &view, &mut suggestion).await?;
        } else if view["decider"]["enabled"] == true {
            let revision = view["decider"]["revision"].as_i64().ok_or(STORAGE)?;
            let mut proposed = suggestion.clone();
            // A partial or failed remote answer must not change the local suggestion.
            if advisor::refine(&who, revision, &question, &view, &mut proposed)
                .await
                .is_ok()
            {
                let valid = database(&who, move |db| Ok(consent(db)? == Some(revision))).await?;
                if valid {
                    suggestion = proposed;
                }
            }
        }
        who.check()?;
        view["suggestion"] = suggestion;
        return Ok(view);
    }
    if op == "snapshot" {
        let pid = req
            .get("projectId")
            .map(|_| field(&req, "projectId"))
            .transpose()?
            .unwrap_or_default()
            .to_owned();
        let pending = match req.get("receiptIds") {
            Some(ids) => ids
                .as_array()
                .filter(|ids| ids.len() <= 32)
                .ok_or(INVALID)?
                .iter()
                .map(|id| {
                    id.as_str()
                        .filter(|s| !s.trim().is_empty() && s.len() <= 512)
                        .map(str::to_owned)
                        .ok_or(INVALID)
                })
                .collect::<std::result::Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        let page = reader::page(&req)?;
        let view = Box::pin(snapshot(&who, local, pid, None, pending, page)).await?;
        return reader::conditional(view, &who.scope, req["ifSnapshot"].as_str());
    }
    let request_id = field(&req, "requestId")?.to_owned();
    req["nowMs"] = now().into();
    // Resolve a replay before any volatile model or session lookup. Never
    // authorize a send in this read: reserve still serializes new attempts.
    let previous = if on {
        let input = req.clone();
        database(&who, move |db| {
            // Claim the writer before reading: reserve may execute an INSERT
            // even to replay an existing receipt. A deferred WAL snapshot
            // upgraded after a concurrent settlement fails immediately with
            // SQLITE_BUSY_SNAPSHOT instead of waiting on the busy timeout.
            mutate(db, |tx| {
                require_enabled(tx)?;
                if ledger::lookup(tx, field(&input, "requestId")?)?.is_some() {
                    ledger::reserve(tx, &input)
                } else {
                    Ok(None)
                }
            })
        })
        .await?
    } else {
        None
    };
    let mut turn = None;
    let mut receipt = if let Some(previous) = previous {
        previous
    } else if op == "chat" {
        let (receipt, pending) = Box::pin(chat::send(&who, req)).await?;
        turn = pending;
        receipt
    } else if op == "controlWork" {
        Box::pin(control::execute(&who, req)).await?
    } else if matches!(op.as_str(), "submit" | "answer") {
        dispatch::execute(&who, req).await?
    } else {
        if op == "setChatModel" {
            Box::pin(chat::validate_setting(&req)).await?;
        }
        if op == "setReviewPolicy" && req["mode"] != "off" {
            let model = field(&req, "model")?;
            Box::pin(gateway::review_model(model)).await?;
        }
        let selection = matches!(op.as_str(), "createFromSessions" | "addSuggestedProjects")
            .then(|| create::selection(&req))
            .transpose()?;
        let ids = match &selection {
            Some(selected) => selected.members().map(|(id, _)| id.to_owned()).collect(),
            None if op == "assign" && req["projectId"].is_null() => Vec::new(),
            None if matches!(op.as_str(), "snooze" | "assign" | "confirmFiling") => {
                vec![field(&req, "sessionId")?.to_owned()]
            }
            None => Vec::new(),
        };
        let probed = if ids.is_empty() {
            Vec::new()
        } else {
            let Ok(Ok(sessions)) = tokio::time::timeout(
                Duration::from_secs(12),
                Box::pin(create::probe(&ids, selection.as_ref())),
            )
            .await
            else {
                let refusal = database(&who, move |db| decline_probe(db, &req)).await?;
                let scope = who.scope.clone();
                let mut view = database(&who, move |db| {
                    snapshot_view(db, &scope, local, "", Vec::new(), &[])
                })
                .await?;
                who.check()?;
                view["receipt"] = refusal;
                return Ok(view);
            };
            if selection.is_some() || op == "confirmFiling" {
                sessions
            } else {
                let session = by_id(&sessions, &ids[0])?;
                if op == "snooze" {
                    let input = req.clone();
                    let current = database(&who, move |db| binding::check(db, &input)).await?;
                    if session["status"] != "waiting"
                        || session["question"]["id"] != field(&current, "questionId")?
                    {
                        return Err("COUNCIL_STALE".into());
                    }
                }
                Vec::new()
            }
        };
        let account = who.clone();
        // Legacy first starts require a live Future default. The current
        // bundle resolves the main model at review time, not at activation.
        // Neither takes a reviewer name from the activation request.
        let model = if op == "enable"
            && req["enabled"] == true
            && req["automationDefaults"] == true
            && req.get("automationRevision").is_none()
        {
            Box::pin(reviewer::pick_default()).await
        } else {
            None
        };
        database(&who, move |db| {
            store_with_reviewer(db, &req, local, Some(&account), &probed, model.as_deref())
        })
        .await?
    };
    // Different devices can alias one identical answer. Acknowledge this
    // device's own id; the canonical receipt remains in the durable list.
    receipt["requestId"] = request_id.into();
    if op == "enable" {
        let disabled_revision = database(&who, |db| {
            if enabled(db)? {
                Ok(None)
            } else {
                Ok(Some(decisions::settings(db)?.1))
            }
        })
        .await?;
        if let Some(revision) = disabled_revision {
            let mut view = status(&who.scope, false);
            view["automationRevision"] = revision.into();
            view["reviewFollowsMain"] = true.into();
            view["receipt"] = receipt;
            return Ok(view);
        }
    }
    // From here the write is committed. A stale read is never evidence of a
    // rejection: keep the device's original ID for explicit reconciliation.
    // The monitor can forward this same update while the response snapshot is
    // in flight, bumping the page epoch. A local reader has no epoch-qualified
    // cache to fence, so retry the consistency snapshot instead of reporting
    // the committed write as COUNCIL_UNKNOWN. Paired readers keep the
    // committed-but-unknown response and reconcile under their original ID.
    let mut result = Ok(Value::Null);
    for attempt in 0..4 {
        result = Box::pin(snapshot(
            &who,
            local,
            String::new(),
            Some(receipt.clone()),
            Vec::new(),
            0,
        ))
        .await;
        let retry = local
            && matches!(
                result.as_ref().err().map(String::as_str),
                Some("COUNCIL_STALE" | "COUNCIL_STORAGE")
            )
            && attempt < 3;
        if !retry {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if let Some(turn) = turn {
        chat::launch(who, turn, result.as_ref().ok());
    }
    result.map_err(|_| "COUNCIL_UNKNOWN".into())
}

pub async fn local(input: Value) -> std::result::Result<Value, crate::Error> {
    request(input, true).await.map_err(crate::Error::Message)
}

pub(crate) async fn remote(input: Value) -> std::result::Result<Value, crate::Error> {
    request(input, false).await.map_err(crate::Error::Message)
}

#[cfg(test)]
mod tests;
