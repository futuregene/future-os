//! A duty subscribes to already-authorized reports. No prompts, timers per
//! session, or inferred permissions. The host supplies account-scoped storage,
//! validates project/source membership and advances the clock before reading.

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

mod observation;
mod run_health;
pub(crate) use observation::{observe, tick};
// The public protocol authorizes observation only. Admission is an internal
// host hook, never a client operation or an automatic consequence of a report.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) mod repair;
#[cfg(test)]
mod tests;

const INVALID: &str = "COUNCIL_INVALID";
const CONFLICT: &str = "COUNCIL_CONFLICT";
const STORAGE: &str = "COUNCIL_STORAGE";
// Every projected timestamp must also be a representable JS Date.
const MAX_TIME: i64 = 8_640_000_000_000_000;

fn storage(_: rusqlite::Error) -> String {
    STORAGE.into()
}

fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.contains('\0')
}

fn valid_id(s: &str) -> bool {
    valid_text(s, 512) && s.trim() == s && !s.chars().any(char::is_control)
}

fn time(ms: i64) -> Result<(), String> {
    if !(0..=MAX_TIME).contains(&ms) {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(crate) fn init(db: &Connection) -> Result<(), String> {
    let tx = db.unchecked_transaction().map_err(storage)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS council_care_meta (
             singleton INTEGER PRIMARY KEY CHECK(singleton = 1), version INTEGER NOT NULL
         );",
    )
    .map_err(storage)?;
    let version = tx
        .query_row(
            "SELECT version FROM council_care_meta WHERE singleton=1",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()
        .map_err(storage)?;
    match version {
        None => tx
            .execute_batch(include_str!("schema.sql"))
            .map_err(storage)?,
        Some(1) => (),
        _ => return Err("COUNCIL_SCHEMA".into()),
    }
    run_health::init(&tx)?;
    tx.commit().map_err(storage)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Definition {
    project_id: String,
    title: String,
    source_id: String,
    target: String,
    check: String,
    freshness_ms: i64,
    expires_at_ms: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    id: Option<String>,
    revision: Option<i64>,
    #[serde(flatten)]
    definition: Definition,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum State {
    Draft,
    Active,
    Paused,
    Expired,
    Ended,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum Health {
    Unknown,
    Healthy,
    Suspect,
    Deviated,
    Recovering,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "camelCase")]
enum Coverage {
    Baseline,
    Fresh,
    Missing,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Duty {
    id: String,
    revision: i64,
    #[serde(flatten)]
    definition: Definition,
    state: State,
    health: Health,
    coverage: Coverage,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_check_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct Record {
    duty: Duty,
    since_ms: i64,
    incident: Option<String>,
    recover_at_ms: Option<i64>,
    // A late report must not fill a blind interval retroactively or restart
    // recovery after a more recent observation or stale tick.
    watermark_ms: i64,
    // An overdue timer can advance the clock before this source's turn in
    // the rotation. Preserve the observation boundary until that inspection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_run_cursor_ms: Option<i64>,
}

impl Record {
    fn observation_cursor(&self) -> i64 {
        self.pending_run_cursor_ms.unwrap_or(self.watermark_ms)
    }

    fn parse(data: &str) -> Result<Self, String> {
        serde_json::from_str(data).map_err(|_| STORAGE.into())
    }

    fn load(db: &Connection, id: &str) -> Result<Self, String> {
        let data: String = db
            .query_row(
                "SELECT record FROM council_care_duties WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?
            .ok_or("COUNCIL_NOT_FOUND")?;
        Self::parse(&data)
    }

    fn check_version(&self, revision: i64, now: i64) -> Result<(), String> {
        if self.duty.state == State::Ended
            || self.duty.revision != revision
            || now < self.watermark_ms
        {
            return Err(CONFLICT.into());
        }
        Ok(())
    }

    fn persist(&self, tx: &Transaction<'_>) -> Result<(), String> {
        let d = &self.duty;
        let active = d.state == State::Active;
        let data = serde_json::to_string(self).map_err(|_| STORAGE)?;
        tx.execute(
            "INSERT INTO council_care_duties(id,record,due_ms,active_source,active_target)
             VALUES (?1,?2,?3,?4,?5) ON CONFLICT(id) DO UPDATE SET
             record=excluded.record, due_ms=excluded.due_ms,
             active_source=excluded.active_source, active_target=excluded.active_target",
            params![
                d.id,
                data,
                self.next_due(),
                active.then_some(&d.definition.source_id),
                active.then_some(&d.definition.target)
            ],
        )
        .map_err(|e| {
            if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
                CONFLICT.to_owned()
            } else {
                storage(e)
            }
        })?;
        Ok(())
    }

    fn transition(&mut self, tx: &Transaction<'_>, state: State, now: i64) -> Result<(), String> {
        self.end_gap(tx, now)?;
        self.since_ms = now;
        self.watermark_ms = now;
        self.pending_run_cursor_ms = None;
        self.recover_at_ms = None;
        self.duty.state = state;
        self.duty.revision += 1;
        self.duty.health = Health::Unknown;
        self.duty.coverage = if matches!(state, State::Draft | State::Active) {
            Coverage::Baseline
        } else {
            Coverage::Missing
        };
        self.persist(tx)?;
        run_health::transition(tx, &self.duty)?;
        tx.execute(
            "INSERT INTO council_care_versions(duty_id,generation,since_ms,definition) VALUES (?1,?2,?3,?4)",
            params![self.duty.id, self.duty.revision, now, serde_json::to_string(&self.duty).map_err(|_| STORAGE)?],
        ).map_err(storage)?;
        Ok(())
    }
}

fn save(tx: &Transaction<'_>, draft: Draft, now: i64) -> Result<String, String> {
    let d = draft.definition;
    if !valid_id(&d.project_id)
        || !valid_id(&d.source_id)
        || !valid_text(&d.title, 512)
        || !valid_text(&d.target, 1024)
        || !valid_text(&d.check, 4096)
        || (d.check == run_health::CHECK && d.target != run_health::TARGET)
        || !(1..=MAX_TIME).contains(&d.freshness_ms)
        || d.expires_at_ms <= now
        || d.expires_at_ms > MAX_TIME
    {
        return Err(INVALID.into());
    }
    let (id, revision, incident) = match (draft.id, draft.revision) {
        (None, None) => (Uuid::new_v4().to_string(), 0, None),
        (Some(id), Some(revision)) if valid_id(&id) => {
            let mut old = Record::load(tx, &id)?;
            old.check_version(revision, now)?;
            let prior = &old.duty.definition;
            // Never clear an unresolved risk by changing what a pass means.
            if prior.project_id != d.project_id
                || (old.incident.is_some()
                    && (prior.target != d.target
                        || prior.check != d.check
                        || prior.source_id != d.source_id))
            {
                return Err(CONFLICT.into());
            }
            old.account_for_silence(tx, now.min(prior.expires_at_ms))?;
            (id, revision, old.incident)
        }
        _ => return Err(INVALID.into()),
    };
    let mut record = Record {
        duty: Duty {
            id,
            revision,
            definition: d,
            state: State::Draft,
            health: Health::Unknown,
            coverage: Coverage::Baseline,
            last_check_ms: None,
            evidence: None,
        },
        since_ms: now,
        incident,
        recover_at_ms: None,
        watermark_ms: now,
        pending_run_cursor_ms: None,
    };
    // Editing revokes the previous mandate; activation is always explicit.
    record.transition(tx, State::Draft, now)?;
    Ok(record.duty.id)
}

fn control(tx: &Transaction<'_>, req: &Value, now: i64) -> Result<String, String> {
    let id = req["id"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or(INVALID)?;
    let mut record = Record::load(tx, id)?;
    // The host also pauses active duties on logout or project suspension.
    // Clock rollback and an overdue tick must never block revocation.
    let action = req["action"].as_str();
    let now = if matches!(action, Some("pause" | "end")) {
        now.max(record.watermark_ms)
    } else {
        now
    };
    record.check_version(req["revision"].as_i64().ok_or(INVALID)?, now)?;
    let expires = record.duty.definition.expires_at_ms;
    let next = match (record.duty.state, action) {
        (State::Draft, Some("activate")) | (State::Paused, Some("resume")) => State::Active,
        (State::Active, Some("pause")) if now >= expires => State::Expired,
        (State::Active, Some("pause")) => State::Paused,
        (_, Some("end")) => State::Ended,
        _ => return Err(CONFLICT.into()),
    };
    if next == State::Active && now >= expires {
        return Err("COUNCIL_EXPIRED".into());
    }
    record.account_for_silence(tx, now.min(expires))?;
    record.transition(tx, next, if next == State::Expired { expires } else { now })?;
    Ok(record.duty.id)
}

/// Caller owns request fingerprinting and receipt settlement in this same tx.
pub(crate) fn apply(tx: &Transaction<'_>, request: &Value) -> Result<Value, String> {
    let request_id = request["requestId"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or(INVALID)?;
    let now = request["nowMs"].as_i64().ok_or(INVALID)?;
    time(now)?;
    let id = match request["op"].as_str() {
        Some("saveDuty") => save(
            tx,
            Draft::deserialize(&request["duty"]).map_err(|_| INVALID)?,
            now,
        )?,
        Some("controlDuty") => control(tx, request, now)?,
        _ => return Err(INVALID.into()),
    };
    Ok(json!({"requestId":request_id,"status":"saved","entryId":id}))
}

pub(crate) fn snapshot(db: &Connection) -> Result<Value, String> {
    // One SQLite read snapshot even when the caller isn't inside a transaction.
    let mut statement = db.prepare(
        "SELECT record, id, NULL, NULL, NULL, NULL FROM council_care_duties
         UNION ALL SELECT NULL, id, duty_id, opened_ms, closed_ms, evidence FROM council_care_incidents
         ORDER BY 4 DESC, 2",
    ).map_err(storage)?;
    let mut rows = statement.query([]).map_err(storage)?;
    let mut duties = Vec::new();
    let mut incidents = Vec::new();
    while let Some(r) = rows.next().map_err(storage)? {
        if let Some(data) = r.get::<_, Option<String>>(0).map_err(storage)? {
            duties.push(Record::parse(&data)?.duty);
        } else {
            let mut incident = json!({
                "id": r.get::<_, String>(1).map_err(storage)?,
                "dutyId": r.get::<_, String>(2).map_err(storage)?,
                "openedAtMs": r.get::<_, i64>(3).map_err(storage)?,
                "evidence": r.get::<_, String>(5).map_err(storage)?,
            });
            if let Some(at) = r.get::<_, Option<i64>>(4).map_err(storage)? {
                incident["closedAtMs"] = json!(at);
            }
            incidents.push(incident);
        }
    }
    Ok(json!({"duties":duties,"incidents":incidents}))
}
