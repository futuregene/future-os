//! Council's authority is the executing host, not the window or the currently
//! selected conversation. Local and paired readers enter through the same gate.
mod account;
mod care;
mod dispatch;
mod gateway;
mod ledger;
mod memory;
mod policy;
mod watch;

use std::path::Path;
use std::time::Duration;

use account::Account;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use serde_json::{json, Value};

pub(crate) use account::sign_out;
pub(crate) use watch::start;

const INVALID: &str = "COUNCIL_INVALID";
const STORAGE: &str = "COUNCIL_STORAGE";
const SCOPE: &str = "COUNCIL_SCOPE";
const CONFLICT: &str = "COUNCIL_CONFLICT";
const DISABLED: &str = "COUNCIL_DISABLED";
type Result<T> = std::result::Result<T, String>;

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn storage(_: rusqlite::Error) -> String {
    STORAGE.into()
}

fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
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
    let db = ledger::open(path)?;
    care::init(&db)?;
    memory::init(&db)?;
    policy::init(&db)?;
    watch::init(&db)?;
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

fn project_view(db: &mut Connection, scope: &str, local: bool, project: &str) -> Result<Value> {
    let tx = db.transaction().map_err(storage)?;
    require_enabled(&tx)?;
    let mut view = status(scope, true);
    merge(&mut view, ledger::snapshot(&tx)?)?;
    merge(&mut view, care::snapshot(&tx)?)?;
    merge(&mut view, policy::snapshot(&tx)?)?;
    if !project.is_empty() {
        check_project(&view, project)?;
        let memories = if local {
            memory::snapshot_for_ui(&tx, project, true)?
        } else {
            memory::snapshot(&tx, project)?
        };
        merge(&mut view, memories)?;
    }
    tx.commit().map_err(storage)?;
    Ok(view)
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

/// Only explicitly selected user actions get into this dispatcher. Observation,
/// settlement, policy evidence and activation permits have no wire operation.
fn apply(tx: &Transaction<'_>, req: &Value, local: bool) -> Result<Value> {
    let op = field(req, "op")?;
    let at = req["nowMs"].as_i64().ok_or(INVALID)?;
    match op {
        "enable" => {
            if req["enabled"] == false {
                pause_duties(tx, None, at)?;
            }
            ledger::apply(tx, req)
        }
        "saveProject" => {
            let receipt = ledger::apply(tx, req)?;
            if req["paused"] == true {
                pause_duties(tx, Some(field(&receipt, "entryId")?), at)?;
            }
            Ok(receipt)
        }
        "assign" => {
            let sid = field(req, "sessionId")?;
            if req["projectId"] != req["previousProjectId"]
                && items(&care::snapshot(tx)?, "duties")?
                    .iter()
                    .any(|d| d["sourceId"] == sid && d["state"] != "ended")
            {
                return Err("COUNCIL_DUTY_BLOCKED".into());
            }
            ledger::apply(tx, req)
        }
        "removeProject" => {
            let pid = field(req, "projectId")?;
            if items(&care::snapshot(tx)?, "duties")?
                .iter()
                .any(|d| d["projectId"] == pid && d["state"] != "ended")
            {
                return Err("COUNCIL_DUTY_BLOCKED".into());
            }
            let receipt = ledger::apply(tx, req)?;
            memory::apply(tx, req)?;
            policy::apply(tx, req)?;
            Ok(receipt)
        }
        "participation" | "mark" | "feedback" | "forgetEntry" => ledger::apply(tx, req),
        "saveEntry" if req["kind"] == "idea" => ledger::apply(tx, req),
        "resolveWork" => {
            let receipt = ledger::apply(tx, req)?;
            watch::outcome(tx, req)?;
            Ok(receipt)
        }
        "saveDuty" => {
            validate_source(&ledger::snapshot(tx)?, &req["duty"])?;
            care::apply(tx, req)
        }
        "controlDuty" => {
            if matches!(req["action"].as_str(), Some("activate" | "resume")) {
                let duties = care::snapshot(tx)?;
                let duty = by_id(items(&duties, "duties")?, field(req, "id")?)?;
                validate_source(&ledger::snapshot(tx)?, duty)?;
            }
            care::apply(tx, req)
        }
        "saveMemory" | "forgetMemory" => {
            let obj = if op == "saveMemory" {
                &req["memory"]
            } else {
                req
            };
            let pid = field(obj, "projectId")?;
            check_project(&ledger::snapshot(tx)?, pid)?;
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
        "savePolicy" | "trialControl" => policy::apply(tx, req),
        _ => Err(INVALID.into()),
    }
}

fn store(db: &mut Connection, req: &Value, local: bool) -> Result<Value> {
    mutate(db, |tx| {
        if req["op"] != "enable" {
            require_enabled(tx)?;
        }
        if let Some(receipt) = ledger::reserve(tx, req)? {
            return Ok(receipt);
        }
        let receipt = apply(tx, req, local)?;
        ledger::settle(tx, &receipt)?;
        Ok(receipt)
    })
}

async fn catalogue() -> (Result<Vec<Value>>, Vec<String>) {
    let (sessions, models) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(14), gateway::sessions()),
        tokio::time::timeout(
            Duration::from_secs(6),
            crate::agent_bridge::list_agent_models()
        )
    );
    (
        sessions.unwrap_or_else(|_| Err("COUNCIL_AGENT_UNAVAILABLE".into())),
        models
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.reference())
            .collect(),
    )
}

async fn snapshot(
    who: &Account,
    local: bool,
    project: String,
    receipt: Option<Value>,
) -> Result<Value> {
    let (sessions, models) = catalogue().await;
    let scope = who.scope.clone();
    let mut view = database(who, move |db| {
        watch::refresh(db)?;
        project_view(db, &scope, local, &project)
    })
    .await?;
    who.check()?;
    view["agentAvailable"] = sessions.is_ok().into();
    view["sessions"] = Value::Array(sessions.unwrap_or_default());
    view["models"] = json!(models);
    if let Some(receipt) = receipt {
        view["receipt"] = receipt;
    }
    Ok(view)
}

async fn request(mut req: Value, local: bool) -> Result<Value> {
    if !req.is_object() || req.to_string().len() > 128 * 1024 {
        return Err(INVALID.into());
    }
    let op = field(&req, "op")?.to_owned();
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
    let on = if who.path.is_file() {
        database(&who, |db| enabled(db)).await?
    } else {
        false
    };
    if op == "status" {
        return Ok(status(&who.scope, on));
    }
    if !on && op != "enable" {
        return Err(DISABLED.into());
    }
    if op == "snapshot" {
        let pid = req
            .get("projectId")
            .map(|_| field(&req, "projectId"))
            .transpose()?
            .unwrap_or_default()
            .to_owned();
        return snapshot(&who, local, pid, None).await;
    }
    let request_id = field(&req, "requestId")?.to_owned();
    req["nowMs"] = now().into();
    let mut receipt = if matches!(op.as_str(), "submit" | "answer") {
        dispatch::execute(&who, req).await?
    } else {
        if op == "assign" && !req["projectId"].is_null() {
            by_id(&gateway::sessions().await?, field(&req, "sessionId")?)?;
        }
        database(&who, move |db| store(db, &req, local)).await?
    };
    // Different devices can alias one identical answer. Acknowledge this
    // device's own id; the canonical receipt remains in the durable list.
    receipt["requestId"] = request_id.into();
    if op == "enable" && !database(&who, |db| enabled(db)).await? {
        let mut view = status(&who.scope, false);
        view["receipt"] = receipt;
        return Ok(view);
    }
    snapshot(&who, local, String::new(), Some(receipt)).await
}

pub async fn local(input: Value) -> std::result::Result<Value, crate::Error> {
    request(input, true).await.map_err(crate::Error::Message)
}

pub(crate) async fn remote(input: Value) -> std::result::Result<Value, crate::Error> {
    request(input, false).await.map_err(crate::Error::Message)
}

#[cfg(test)]
mod tests;
