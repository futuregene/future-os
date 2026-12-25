//! Agent-side Persistent adapter: durable session state, tools, wakeups and RPC handoff.
//! Pure transition rules live in `future_persistent`; this module owns I/O and timers.
//! Shelved for now: every integration point is gated on `ENABLED`, so some of the
//! adapter is only reached from tests until the client entries are restored.
#![allow(dead_code)]

/// Persistent Mode is shelved: no client entry can start it and no run may
/// continue automatically. The adapter stays compiled so it can be restored by
/// flipping this switch and re-adding the client entries; every integration
/// point checks it before touching persistent state.
pub const ENABLED: bool = false;

use std::sync::Arc;

use crate::session::identity::BoundIdentity;
use anyhow::{Context, Result};
use future_persistent::{Control, PersistentLimits, Task, TaskPhase};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};

use crate::types::{AgentTool, ToolDef};

pub const COMMAND_GET: &str = "persistent_get";
pub const COMMAND_CONTROL: &str = "persistent_control";
pub const EVENT_CHANGED: &str = "persistent_changed";

#[derive(Clone)]
struct ToolScope {
    manager: Arc<crate::session::Manager>,
    session_id: String,
    run_id: String,
    broadcaster: Arc<crate::rpc::SseBroadcaster>,
    workspace: std::path::PathBuf,
}

tokio::task_local! {
    static TOOL_CONTEXT: ToolScope;
}

pub(crate) async fn with_tool_context<F: std::future::Future>(
    manager: Arc<crate::session::Manager>,
    session_id: String,
    run_id: String,
    broadcaster: Arc<crate::rpc::SseBroadcaster>,
    workspace: std::path::PathBuf,
    future: F,
) -> F::Output {
    TOOL_CONTEXT
        .scope(
            ToolScope {
                manager,
                session_id,
                run_id,
                broadcaster,
                workspace,
            },
            future,
        )
        .await
}

#[derive(Clone, Debug)]
pub(crate) struct Record {
    // Includes billing fields that do not advance the public control revision.
    expected_json: Option<String>,
    pub(crate) task: Task,
    pub(crate) owner_boot: String,
    pub(crate) cost_baseline_micros: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct WakeTicketRow {
    ticket_id: String,
    task_id: String,
    generation: u64,
    prompt: String,
    created_at_ms: i64,
}

/// Durable state committed in the same SQLite transaction as the run terminal.
#[derive(Clone, Debug)]
pub(crate) struct TerminalWrite {
    pub(crate) record: Record,
    pub(crate) ticket: Option<WakeTicketRow>,
    run_id: String,
    settle_delta_micros: u64,
    now_ms: i64,
}

pub(crate) fn next_ticket_id(task: &Task) -> String {
    format!(
        "persistent-{}-{}-{}",
        task.id,
        task.generation,
        task.rounds.saturating_add(1)
    )
}
fn ticket_for(task: &Task, prompt: String, now: i64) -> WakeTicketRow {
    WakeTicketRow {
        ticket_id: next_ticket_id(task),
        task_id: task.id.clone(),
        generation: task.generation,
        prompt,
        created_at_ms: now,
    }
}

fn read_ticket(
    manager: &crate::session::Manager,
    session_id: &str,
    ticket_id: &str,
) -> Result<Option<WakeTicketRow>> {
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let tid = ticket_id.to_owned();
    let row: Option<(String, String, i64, String, i64)> = store.db.call(move |db| {
            let key = crate::session::identity::BoundIdentity::session(db, &sid)?;
        Ok(db
            .query_row(
                "SELECT ticket_id,task_id,generation,prompt,created_at_ms FROM persistent_wake_tickets \
                 WHERE session_id=?1 AND ticket_id=?2",
                rusqlite::params![key, tid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?)
    })?;
    Ok(row.map(
        |(ticket_id, task_id, generation, prompt, created_at_ms)| WakeTicketRow {
            ticket_id,
            task_id,
            generation: generation.max(0) as u64,
            prompt,
            created_at_ms,
        },
    ))
}

fn read_tx(db: &rusqlite::Connection, key: &BoundIdentity) -> Result<Option<Record>> {
    let row: Option<(String, String, i64)> = db.query_row(
        "SELECT state_json,owner_boot,cost_baseline_micros FROM persistent_tasks WHERE session_id=?1",
        [key], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?;
    row.map(|(raw, owner_boot, cost_baseline_micros)| {
        Ok(Record {
            task: serde_json::from_str(&raw)?,
            expected_json: Some(raw),
            owner_boot,
            cost_baseline_micros,
        })
    })
    .transpose()
}

fn save_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &BoundIdentity,
    record: &Record,
    now: i64,
) -> Result<()> {
    let raw = serde_json::to_string(&record.task)?;
    let params = rusqlite::params![
        key,
        record.task.id,
        raw,
        record.owner_boot,
        record.cost_baseline_micros,
        now,
        record.expected_json
    ];
    let changed = if record.expected_json.is_some() {
        tx.execute("UPDATE persistent_tasks SET task_id=?2,state_json=?3,owner_boot=?4,cost_baseline_micros=?5,updated_at_ms=?6 \
                    WHERE session_id=?1 AND state_json=?7",params)?
    } else {
        tx.execute("INSERT INTO persistent_tasks(session_id,task_id,state_json,owner_boot,cost_baseline_micros,updated_at_ms) \
                    VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(session_id) DO NOTHING",&params[..6])?
    };
    anyhow::ensure!(
        changed == 1,
        "conflict: persistent task changed during write"
    );
    Ok(())
}

fn ticket_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &BoundIdentity,
    ticket: Option<&WakeTicketRow>,
) -> Result<()> {
    if let Some(t) = ticket {
        tx.execute(
            "INSERT INTO persistent_wake_tickets(session_id,ticket_id,task_id,generation,prompt,created_at_ms) \
             VALUES (?1,?2,?3,?4,?5,?6) \
             ON CONFLICT(session_id) DO UPDATE SET ticket_id=excluded.ticket_id,task_id=excluded.task_id,\
             generation=excluded.generation,prompt=excluded.prompt,created_at_ms=excluded.created_at_ms",
            rusqlite::params![key,t.ticket_id,t.task_id,t.generation as i64,t.prompt,t.created_at_ms],
        )?;
    } else {
        tx.execute(
            "DELETE FROM persistent_wake_tickets WHERE session_id=?1",
            [key],
        )?;
    }
    Ok(())
}

fn write_record_and_ticket(
    manager: &crate::session::Manager,
    session_id: &str,
    record: &Record,
    ticket: Option<&WakeTicketRow>,
) -> Result<()> {
    let sid = session_id.to_owned();
    let record = record.clone();
    let ticket = ticket.cloned();
    manager.storage()?.db.call(move |db| {
        let tx = crate::session::database::begin_write_transaction(db)?;
        let key = BoundIdentity::session(&tx, &sid)?;
        save_tx(&tx, &key, &record, now_ms())?;
        ticket_tx(&tx, &key, ticket.as_ref())?;
        tx.commit()?;
        Ok(())
    })
}

/// Run completion must commit even if a user revoked the prepared decision.
/// Only the run still owning the task may settle it or change its ticket.
pub(crate) fn apply_terminal_write(
    tx: &rusqlite::Transaction<'_>,
    session: &BoundIdentity,
    write: &TerminalWrite,
) -> Result<()> {
    let Some(mut current) = read_tx(tx, session)? else {
        return Ok(());
    };
    if current.task.id != write.record.task.id
        || current.task.current_run_id.as_deref() != Some(&write.run_id)
    {
        return Ok(());
    }
    let delta = write.settle_delta_micros;
    if current.expected_json == write.record.expected_json {
        save_tx(tx, session, &write.record, write.now_ms)?;
        ticket_tx(tx, session, write.ticket.as_ref())?;
    } else {
        // Preserve a concurrently committed stop/off/pause. A changed active
        // goal needs a new decision, never a ticket prepared for the old goal.
        current
            .task
            .apply(Control::Settle { micros: delta }, write.now_ms)
            .map_err(anyhow::Error::msg)?;
        current.cost_baseline_micros = write.record.cost_baseline_micros;
        current.task.current_run_id = None;
        if matches!(current.task.phase, TaskPhase::Active | TaskPhase::Waiting) {
            current
                .task
                .apply(
                    Control::Pause {
                        reason: "task_changed".into(),
                    },
                    write.now_ms,
                )
                .map_err(anyhow::Error::msg)?;
        }
        current.task.revision = current.task.revision.saturating_add(1);
        save_tx(tx, session, &current, write.now_ms)?;
        ticket_tx(tx, session, None)?;
    }
    settle_ledger_tx(
        tx,
        session,
        &write.run_id,
        &current.task.id,
        delta,
        write.now_ms,
    )
}

fn settle_ledger_tx(
    tx: &rusqlite::Transaction<'_>,
    session: &crate::session::identity::BoundIdentity,
    run_id: &str,
    task_id: &str,
    delta_micros: u64,
    now_ms: i64,
) -> Result<()> {
    let open: i64 = tx.query_row(
        "SELECT count(*) FROM persistent_cost_entries WHERE session_id=?1 AND run_id=?2 AND state='reserved'",
        rusqlite::params![session, run_id],
        |r| r.get(0),
    )?;
    if open > 0 {
        tx.execute(
            "UPDATE persistent_cost_entries SET charged_micros=charged_micros+?1,state='settled',settled_at_ms=?2 \
             WHERE session_id=?3 AND run_id=?4 AND state='reserved'",
            rusqlite::params![delta_micros as i64, now_ms, session, run_id],
        )?;
    } else if delta_micros > 0 {
        let seq: i64 = tx.query_row(
            "SELECT coalesce(max(request_seq),0)+1 FROM persistent_cost_entries WHERE session_id=?1 AND run_id=?2",
            rusqlite::params![session, run_id],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO persistent_cost_entries(session_id,run_id,request_seq,task_id,reserved_micros,charged_micros,state,created_at_ms,settled_at_ms) \
             VALUES (?1,?2,?3,?4,0,?5,'settled',?6,?6)",
            rusqlite::params![session, run_id, seq, task_id, delta_micros as i64, now_ms],
        )?;
    }
    Ok(())
}

/// Persist a preflight cost reservation and its ledger row atomically with the
/// updated task (the caller may have changed reservation/spent fields).
fn write_reservation(
    manager: &crate::session::Manager,
    session_id: &str,
    record: &Record,
    run_id: &str,
    previous_delta_micros: u64,
    reserved_micros: u64,
    now_ms: i64,
) -> Result<()> {
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let record = record.clone();
    let task_id = record.task.id.clone();
    let run_id = run_id.to_owned();
    store.db.call(move |db| {
        let tx = crate::session::database::begin_write_transaction(db)?;
        let key = crate::session::identity::BoundIdentity::session(&tx, &sid)?;
        settle_ledger_tx(
            &tx,
            &key,
            &run_id,
            &task_id,
            previous_delta_micros,
            now_ms,
        )?;
        save_tx(&tx,&key,&record,now_ms)?;
        let seq: i64 = tx.query_row(
            "SELECT coalesce(max(request_seq),0)+1 FROM persistent_cost_entries WHERE session_id=?1 AND run_id=?2",
            rusqlite::params![&key, &run_id],
            |r| r.get(0),
        )?;
        if reserved_micros > 0 {
            tx.execute(
                "INSERT INTO persistent_cost_entries(session_id,run_id,request_seq,task_id,reserved_micros,charged_micros,state,created_at_ms) \
                 VALUES (?1,?2,?3,?4,?5,0,'reserved',?6)",
                rusqlite::params![key, run_id, seq, task_id, reserved_micros as i64, now_ms],
            )?;
        }
        // Keep a bounded history; the running task's open row is never touched.
        tx.execute(
            "DELETE FROM persistent_cost_entries WHERE session_id=?1 AND state='settled' AND rowid IN (\
             SELECT rowid FROM persistent_cost_entries WHERE session_id=?1 AND state='settled' \
             ORDER BY created_at_ms DESC, request_seq DESC LIMIT -1 OFFSET 200)",
            [&key],
        )?;
        tx.commit()?;
        Ok(())
    })?;
    Ok(())
}

fn ledger_snapshot(manager: &crate::session::Manager, session_id: &str) -> Result<Value> {
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let rows: Vec<Value> = store.db.call(move |db| {
        let key = crate::session::identity::BoundIdentity::session(db, &sid)?;
        let mut stmt = db.prepare(
            "SELECT run_id,request_seq,task_id,reserved_micros,charged_micros,state,created_at_ms,settled_at_ms \
             FROM persistent_cost_entries WHERE session_id=?1 ORDER BY created_at_ms DESC, request_seq DESC LIMIT 50",
        )?;
        let rows = stmt.query_map([key], |r| {
            let run_id: String = r.get(0)?;
            let request_seq: i64 = r.get(1)?;
            let task_id: String = r.get(2)?;
            let reserved: i64 = r.get(3)?;
            let charged: i64 = r.get(4)?;
            let state: String = r.get(5)?;
            let created: i64 = r.get(6)?;
            let settled: Option<i64> = r.get(7)?;
            Ok(json!({
                "runId": run_id,
                "requestSeq": request_seq,
                "taskId": task_id,
                "reservedMicros": reserved,
                "chargedMicros": charged,
                "state": if state=="settled" && settled.is_none() {"unconfirmed"} else {state.as_str()},
                "createdAtMs": created,
                "settledAtMs": settled,
            }))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    })?;
    Ok(Value::Array(rows))
}

fn boot_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| uuid::Uuid::new_v4().to_string()).clone()
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn read_record(manager: &crate::session::Manager, session_id: &str) -> Result<Option<Record>> {
    let sid = session_id.to_owned();
    manager.storage()?.db.call(move |db| {
        let key = BoundIdentity::session(db, &sid)?;
        read_tx(db, &key)
    })
}

fn write_record(
    manager: &crate::session::Manager,
    session_id: &str,
    record: &Record,
) -> Result<()> {
    let sid = session_id.to_owned();
    let record = record.clone();
    manager.storage()?.db.call(move |db| {
        let tx = crate::session::database::begin_write_transaction(db)?;
        let key = BoundIdentity::session(&tx, &sid)?;
        save_tx(&tx, &key, &record, now_ms())?;
        if !record.task.pending_ticket {
            ticket_tx(&tx, &key, None)?;
        }
        tx.commit()?;
        Ok(())
    })
}

/// Never invent a charge when a process disappears before final usage.
/// Close orphaned reservations and retain their upper bound separately.
fn reconcile_interrupted(
    tx: &rusqlite::Transaction<'_>,
    key: &BoundIdentity,
    task: &mut Task,
) -> Result<()> {
    let held: i64 = tx.query_row(
        "SELECT coalesce(sum(reserved_micros),0) FROM persistent_cost_entries \
        WHERE session_id=?1 AND task_id=?2 AND state='reserved'",
        rusqlite::params![key, task.id],
        |r| r.get(0),
    )?;
    task.unconfirmed_micros = task
        .unconfirmed_micros
        .saturating_add(task.reserved_micros.max(held.max(0) as u64));
    task.reserved_micros = 0;
    // A closed row without a final timestamp has no confirmed provider usage.
    tx.execute("UPDATE persistent_cost_entries SET state='settled' WHERE session_id=?1 AND state='reserved'",[key])?;
    Ok(())
}

pub(crate) fn load(manager: &crate::session::Manager, session_id: &str) -> Result<Option<Task>> {
    let Some(record) = read_record(manager, session_id)? else {
        return Ok(None);
    };
    let boot = boot_id();
    if record.owner_boot == boot {
        return Ok(Some(record.task));
    }
    let sid = session_id.to_owned();
    manager.storage()?.db.call(move |db| {
        let tx = crate::session::database::begin_write_transaction(db)?;
        let key = BoundIdentity::session(&tx, &sid)?;
        let Some(mut current) = read_tx(&tx, &key)? else {
            return Ok(None);
        };
        if current.owner_boot != boot {
            current
                .task
                .apply(Control::ResumeFromRestart, now_ms())
                .map_err(anyhow::Error::msg)?;
            current.owner_boot = boot;
            reconcile_interrupted(&tx, &key, &mut current.task)?;
            save_tx(&tx, &key, &current, now_ms())?;
            ticket_tx(&tx, &key, None)?;
        }
        tx.commit()?;
        Ok(Some(current.task))
    })
}

pub(crate) fn snapshot(manager: &crate::session::Manager, session_id: &str) -> Result<Value> {
    let task = load(manager, session_id)?;
    let cost_ledger = ledger_snapshot(manager, session_id)?;
    Ok(json!({
        "enabled": task.as_ref().is_some_and(|t| t.enabled),
        "task": task,
        "costLedger": cost_ledger,
    }))
}

pub(crate) fn emit_for_session(
    broadcaster: &crate::rpc::SseBroadcaster,
    session_id: &str,
    task: Option<&Task>,
) {
    emit(broadcaster, session_id, task);
}

fn emit(broadcaster: &crate::rpc::SseBroadcaster, session_id: &str, task: Option<&Task>) {
    emit_change(broadcaster, session_id, task, None);
}

fn emit_change(
    broadcaster: &crate::rpc::SseBroadcaster,
    session_id: &str,
    task: Option<&Task>,
    question_id: Option<String>,
) {
    broadcaster.broadcast(crate::rpc::SseEvent {
        event_type: EVENT_CHANGED.to_string(),
        data: json!({"type": EVENT_CHANGED, "sessionId": session_id, "enabled": task.is_some_and(|t| t.enabled), "task": task, "clarificationEntryId": question_id}).to_string(),
        ..Default::default()
    });
}

fn session_cost_micros(session: &crate::rpc::ServerSession) -> i64 {
    (*session.cumulative_cost.lock() * 1_000_000.0)
        .round()
        .max(0.0) as i64
}

#[cfg(test)]
fn apply_record(
    manager: &crate::session::Manager,
    session_id: &str,
    control: Control,
) -> Result<Task> {
    commit_control(manager, session_id, control, ControlInput::default())
}

#[derive(Default)]
struct ControlInput {
    expected_revision: Option<u64>,
    task_id: Option<String>,
    target_run_id: Option<String>,
    limits: Option<PersistentLimits>,
    verification: Option<String>,
    running: Option<(String, i64)>,
    /// For `start`: overwrite the task's pending clarification question and
    /// its earlier exchanges. `None` clears both.
    clarification: Option<(Option<String>, Option<String>)>,
}

/// Server-derived start payload for an automatic objective. Kept separate from
/// the request payload so the request fingerprint and its replay receipt still
/// describe exactly what the client sent.
#[derive(Clone, Debug, Default)]
pub(crate) struct GeneratedStart {
    pub objective: Option<String>,
    pub clarification: Option<String>,
    pub clarification_context: Option<String>,
}

fn admit(task: &mut Task, now: i64) -> Result<bool> {
    if let Err(reason) = task.can_continue(now) {
        task.apply(
            Control::Pause {
                reason: reason.into(),
            },
            now,
        )
        .map_err(anyhow::Error::msg)?;
        return Ok(false);
    }
    Ok(true)
}

// Serialize user intent with reservations and run commits on the DB writer.
// No model, verifier or scheduler calls while the transaction is open.
fn commit_control(
    manager: &crate::session::Manager,
    session_id: &str,
    control: Control,
    input: ControlInput,
) -> Result<Task> {
    let sid = session_id.to_owned();
    manager.storage()?.db.call(move |db| {
        let tx = crate::session::database::begin_write_transaction(db)?;
        let key = BoundIdentity::session(&tx, &sid)?;
        let now = now_ms();
        let previous = read_tx(&tx, &key)?;
        let task = previous.as_ref().map(|r| &r.task);
        if let Some(id) = input.task_id.as_deref() {
            anyhow::ensure!(
                task.is_some_and(|t| t.id == id),
                "conflict: persistent task is not {id}"
            );
        }
        if let Some(run) = input.target_run_id.as_deref() {
            anyhow::ensure!(
                task.and_then(|t| t.current_run_id.as_deref()) == Some(run),
                "conflict: persistent run is not {run}"
            );
        }
        if let Some(rev) = input.expected_revision {
            let task = task.context("conflict: persistent task disappeared")?;
            // A user may revoke the same execution permission across progress
            // events. A resume, replacement or new task invalidates old clicks.
            let revoke = matches!(
                control,
                Control::Pause { .. } | Control::Stop | Control::Off
            ) && matches!(task.phase, TaskPhase::Active | TaskPhase::Waiting)
                && task.generation_revision > 0
                && (task.generation_revision..task.revision).contains(&rev);
            anyhow::ensure!(
                task.revision == rev || revoke,
                "conflict: persistent revision is {}",
                task.revision
            );
        }
        let activate = matches!(
            control,
            Control::Start { .. } | Control::Resume | Control::Rebind { .. }
        );
        let mut record = if let Control::Start {
            objective,
            root_user_entry_id,
        } = control
        {
            if previous.as_ref().is_some_and(|r| {
                !matches!(r.task.phase, TaskPhase::Done | TaskPhase::Stopped)
                    && r.task.objective.trim() == objective.trim()
                    && r.task.root_user_entry_id == root_user_entry_id
            }) {
                let mut r = previous.context("persistent task disappeared")?;
                r.task
                    .apply(Control::Resume, now)
                    .map_err(anyhow::Error::msg)?;
                r
            } else {
                anyhow::ensure!(
                    !previous
                        .as_ref()
                        .is_some_and(|r| r.task.current_run_id.is_some()
                            && !matches!(r.task.phase, TaskPhase::Stopped | TaskPhase::Done)),
                    "persistent task is still running"
                );
                let limits = previous
                    .as_ref()
                    .map(|r| r.task.limits.clone())
                    .unwrap_or_default();
                let mut task = Task::new(
                    format!("ps_{}", uuid::Uuid::new_v4().simple()),
                    objective,
                    root_user_entry_id,
                    now,
                    limits,
                );
                if let Some(old) = previous.as_ref() {
                    task.revision = old.task.revision.saturating_add(1);
                    task.generation_revision = task.revision;
                }
                Record {
                    expected_json: previous.and_then(|r| r.expected_json),
                    task,
                    owner_boot: boot_id(),
                    cost_baseline_micros: 0,
                }
            }
        } else {
            let mut r = previous.context("no persistent task for this session")?;
            if matches!(control, Control::Rebind { .. }) {
                anyhow::ensure!(
                    !matches!(r.task.phase, TaskPhase::Done | TaskPhase::Stopped),
                    "completed task cannot resume"
                );
                if r.task.current_run_id.is_some() {
                    reconcile_interrupted(&tx, &key, &mut r.task)?;
                }
            }
            r.task.apply(control, now).map_err(anyhow::Error::msg)?;
            r
        };
        let task = &mut record.task;
        if let Some(limits) = input.limits {
            task.apply(Control::SetLimits(limits), now)
                .map_err(anyhow::Error::msg)?;
        }
        if let Some(cmd) = input.verification {
            task.apply(Control::SetVerification(Some(cmd)), now)
                .map_err(anyhow::Error::msg)?;
        }
        if let Some((clarification, context)) = input.clarification {
            task.clarification = clarification;
            task.clarification_context = context;
        }
        if activate
            && task.current_run_id.is_none()
            && !task.pending_ticket
            && task.phase == TaskPhase::Active
            && admit(task, now)?
        {
            if let Some((run, cost)) = input.running {
                task.current_run_id = Some(run);
                if !task.objective.trim().is_empty() {
                    task.rounds = task.rounds.saturating_add(1);
                }
                task.revision = task.revision.saturating_add(1);
                record.cost_baseline_micros = cost;
            }
        }
        if !task.pending_ticket {
            ticket_tx(&tx, &key, None)?;
        }
        save_tx(&tx, &key, &record, now)?;
        tx.commit()?;
        Ok(record.task)
    })
}

/// Called only after scheduler activation, before the first model step. Queued
/// edits, folded prompts and replayed acknowledgements never own a round.
pub(crate) fn activate(
    session: &crate::rpc::ServerSession,
    run_id: &str,
    prompt: &str,
    automatic_ticket: Option<&str>,
) -> Result<bool> {
    let manager = &session.session_manager;
    let sid = &session.session_id;
    let Some(task) = load(manager, sid)? else {
        anyhow::ensure!(automatic_ticket.is_none(), "persistent task disappeared");
        return Ok(false);
    };
    if let Some(ticket) = automatic_ticket {
        anyhow::ensure!(
            task.enabled
                && task.phase == TaskPhase::Active
                && task.current_run_id.is_none()
                && next_ticket_id(&task) == ticket
                && task.ticket_id.as_deref().is_none_or(|id| id == ticket),
            "persistent continuation revoked"
        );
    }
    if !task.enabled || !matches!(task.phase, TaskPhase::Active | TaskPhase::Waiting) {
        return Ok(false);
    }
    let cost = session_cost_micros(session);
    let bound = if automatic_ticket.is_some() {
        bind_run(manager, sid, run_id, cost, true)?
    } else {
        bind_human_run(manager, sid, run_id, cost, prompt)?
    };
    let needs_goal = automatic_ticket.is_none()
        && bound
            .as_ref()
            .is_some_and(|t| t.objective.trim().is_empty());
    if let Some(t) = bound {
        sync_deadline_timer(session, &t);
        emit(&session.broadcaster, sid, Some(&t));
    } else {
        session.cancel_persistent_deadline_timer();
        emit(&session.broadcaster, sid, load(manager, sid)?.as_ref());
        anyhow::ensure!(automatic_ticket.is_none(), "persistent budget exhausted");
    }
    Ok(needs_goal)
}

/// Keep the wall-clock deadline timer aligned with the task that owns the
/// current run. The timer only matters while a round is active; waiting rounds
/// already cap their wake timer at the deadline.
pub(crate) fn sync_deadline_timer(session: &crate::rpc::ServerSession, task: &Task) {
    if task.enabled && task.phase == TaskPhase::Active {
        if let Some(run_id) = task.current_run_id.as_deref() {
            session.arm_persistent_deadline_timer(task.deadline_ms, task.generation, run_id);
            return;
        }
    }
    session.cancel_persistent_deadline_timer();
}

/// At the deadline, pause the task before the in-flight run is cancelled, so
/// the terminal cancellation is recorded as a time-limit checkpoint rather
/// than the user's Stop. Compare-and-swap retries cover a concurrent settle.
pub(crate) fn pause_at_deadline(
    manager: &crate::session::Manager,
    session_id: &str,
    generation: u64,
    run_id: &str,
) -> Result<Option<Task>> {
    for _ in 0..4 {
        let Some(mut record) = read_record(manager, session_id)? else {
            return Ok(None);
        };
        let now = now_ms();
        if record.task.generation != generation
            || record.task.current_run_id.as_deref() != Some(run_id)
            || !record.task.enabled
            || record.task.phase != TaskPhase::Active
            || now < record.task.deadline_ms
        {
            return Ok(None);
        }
        let finish = record
            .task
            .finish_pending
            .then(|| record.task.finish_summary.clone());
        record
            .task
            .apply(
                Control::Pause {
                    reason: "time_limit".into(),
                },
                now,
            )
            .map_err(anyhow::Error::msg)?;
        // A candidate already staged by this round stays valid evidence at the
        // deadline; Pause normally clears it for an interactive pause.
        if let Some(summary) = finish {
            record.task.finish_pending = true;
            record.task.finish_summary = summary;
        }
        match write_record(manager, session_id, &record) {
            Ok(()) => return Ok(Some(record.task)),
            Err(error) if error.to_string().contains("conflict:") => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Called on the input preparation worker, outside the session command lock.
/// A short answer (e.g. “the second one”) must never become a standalone goal.
pub(crate) fn resolve_chat_goal(
    manager: &crate::session::Manager,
    sid: &str,
    run_id: &str,
    proposal: crate::rpc::commands::persistent_objective::Proposal,
) -> Result<bool> {
    use crate::rpc::commands::persistent_objective::Proposal;
    let Some(mut record) = read_record(manager, sid)? else {
        return Ok(false);
    };
    let task = &mut record.task;
    if !task.enabled
        || task.phase != TaskPhase::Active
        || task.current_run_id.as_deref() != Some(run_id)
        || !task.objective.trim().is_empty()
    {
        return Ok(false);
    }
    let ready = match proposal {
        Proposal::Ready { objective } => {
            task.apply(
                Control::Rebind {
                    objective,
                    root_user_entry_id: format!("run:{run_id}"),
                },
                now_ms(),
            )
            .map_err(anyhow::Error::msg)?;
            task.current_run_id = Some(run_id.into());
            task.rounds = task.rounds.saturating_add(1);
            true
        }
        Proposal::Clarify { question } => {
            task.clarification = Some(question);
            task.revision = task.revision.saturating_add(1);
            false
        }
    };
    write_record(manager, sid, &record)?;
    Ok(ready)
}

fn bind_run(
    manager: &crate::session::Manager,
    session_id: &str,
    run_id: &str,
    cost_micros: i64,
    count_round: bool,
) -> Result<Option<Task>> {
    bind_prompt(manager, session_id, run_id, cost_micros, count_round, None)
}

fn bind_prompt(
    manager: &crate::session::Manager,
    session_id: &str,
    run_id: &str,
    cost_micros: i64,
    count_round: bool,
    human: Option<&str>,
) -> Result<Option<Task>> {
    let Some(mut record) = read_record(manager, session_id)? else {
        return Ok(None);
    };
    let task = &mut record.task;
    if !task.enabled || !matches!(task.phase, TaskPhase::Active | TaskPhase::Waiting) {
        return Ok(None);
    }
    if task.current_run_id.as_deref() == Some(run_id) {
        return Ok(Some(record.task));
    }
    let now = now_ms();
    if let Some(prompt) = human.filter(|p| {
        let p = p.trim();
        !p.is_empty()
            && !task.objective.trim().is_empty()
            && !is_plain_continue(p)
            && task.objective.trim() != p
    }) {
        task.apply(
            Control::Rebind {
                objective: prompt.into(),
                root_user_entry_id: format!("run:{run_id}"),
            },
            now,
        )
        .map_err(anyhow::Error::msg)?;
    }
    if count_round && !admit(task, now)? {
        write_record(manager, session_id, &record)?;
        return Ok(None);
    }
    task.phase = TaskPhase::Active;
    task.wake_at_ms = None;
    task.wake_condition = None;
    task.current_run_id = Some(run_id.into());
    task.pending_ticket = false;
    task.ticket_id = None;
    if count_round && !task.objective.trim().is_empty() {
        task.rounds = task.rounds.saturating_add(1);
    }
    task.revision = task.revision.saturating_add(1);
    record.cost_baseline_micros = cost_micros;
    record.owner_boot = boot_id();
    write_record_and_ticket(manager, session_id, &record, None)?;
    Ok(Some(record.task))
}

fn is_plain_continue(prompt: &str) -> bool {
    matches!(
        prompt.trim().to_lowercase().as_str(),
        "继续" | "继续吧" | "continue" | "go on" | "keep going" | "接着做"
    )
}

/// A new human prompt while Persistent Mode is active replaces the objective
/// unless it is just a plain "continue". Replacing clears stale progress,
/// pending tickets, wakeups and finish candidates, and increments generation so
/// an old timer can never revive work for the old target.
pub(crate) fn bind_human_run(
    manager: &crate::session::Manager,
    session_id: &str,
    run_id: &str,
    cost_micros: i64,
    prompt: &str,
) -> Result<Option<Task>> {
    bind_prompt(manager, session_id, run_id, cost_micros, true, Some(prompt))
}

pub(crate) fn continue_message(task: &Task, verifier: Option<&str>) -> String {
    format!(
        "<persistent_round>\n{}\n</persistent_round>",
        task.render_context(verifier, 8000)
    )
}

/// Metadata marker on the user entry that opens an automatic continuation
/// round. The entry stays a real user-role prompt for the model; display
/// projections use the marker to draw it as an "Auto-continued · round N"
/// divider instead of a bubble the reader wrote.
pub(crate) const AUTO_ROUND_META_KEY: &str = "persistentAutoRound";

/// Round number of an automatic continuation, if the markdown text is one.
/// Kept beside `continue_message` so the entry marker and the prompt text are
/// written from the same construction.
pub(crate) fn auto_round_number(prompt: &str) -> Option<u32> {
    if !prompt.starts_with("<persistent_round>") {
        return None;
    }
    let rest = prompt.split("Round ").nth(1)?;
    rest.split('/').next()?.trim().parse::<u32>().ok()
}

/// With a host-owned verification command, a fresh task starts as a normal
/// user turn with no Persistent prompt or extra tools. That keeps first-run
/// tokens and prefix cache identical to an ordinary run; only a failed check
/// pays for the full continuation contract.
fn next_prompt(task: &Task, verifier: Option<&str>) -> String {
    if task.rounds == 0 && lean_verified(task) {
        task.objective.trim().to_string()
    } else {
        continue_message(task, verifier)
    }
}

fn run_status(manager: &crate::session::Manager, session_id: &str, run_id: &str) -> Result<String> {
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let rid = run_id.to_owned();
    store.db.call(move |db| {
        let rid = BoundIdentity::run(db, &sid, &rid)?;
        let sid = crate::session::identity::BoundIdentity::session(db, &sid)?;
        Ok(db
            .query_row(
                "SELECT status FROM runs WHERE session_id=?1 AND run_id=?2",
                rusqlite::params![&sid, &rid],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .unwrap_or_else(|| "unknown".to_string()))
    })
}

/// Outcome after a run has durably settled. The caller owns the session lock
/// and performs the returned prompt admission plus timer scheduling.
pub(crate) enum AfterRun {
    Idle,
    Continue { prompt: String, ticket_id: String },
    Wait { until_ms: i64, generation: u64 },
}

struct PlannedAfter {
    record: Record,
    ticket: Option<WakeTicketRow>,
    settled_delta_micros: u64,
}

fn host_round_fingerprint(
    manager: &crate::session::Manager,
    session_id: &str,
    run_id: &str,
    workspace: &str,
    evidence_refs: &[String],
) -> Result<String> {
    use sha2::{Digest, Sha256};
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let rid = run_id.to_owned();
    let mut hasher = store.db.call(move |db| {
        let key = crate::session::identity::BoundIdentity::session(db, &sid)?;
        let rid = BoundIdentity::run(db, &sid, &rid)?;
        // Progress text is model-authored. Only the referenced artifacts
        // below, not the update call or its echo, count as evidence.
        let mut stmt = db.prepare(
            "SELECT b.kind,b.tool_name,b.arguments_json,b.text,b.is_error \
             FROM resolved_message_blocks b JOIN entries e ON e.session_id=b.session_id AND e.position=b.entry_position \
             WHERE e.session_id=?1 AND e.run_id=?2 AND b.kind IN ('tool_call','tool_result') \
               AND coalesce(b.tool_name,'') <> 'persistent_update' \
               AND (b.kind <> 'tool_result' OR b.tool_call_id IS NULL OR b.tool_call_id NOT IN ( \
                 SELECT c.tool_call_id FROM message_blocks c JOIN entries ce \
                   ON ce.session_id=c.session_id AND ce.position=c.entry_position \
                 WHERE c.session_id=?1 AND ce.run_id=?2 AND c.kind='tool_call' \
                   AND c.tool_name='persistent_update' AND c.tool_call_id IS NOT NULL)) \
             ORDER BY e.position,b.ordinal",
        )?;
        let mapped = stmt.query_map(rusqlite::params![key, rid], |r| {
            let kind: String = r.get(0)?;
            let tool: Option<String> = r.get(1)?;
            let args: Option<String> = r.get(2)?;
            let text: Option<String> = r.get(3)?;
            let err: Option<i64> = r.get(4)?;
            Ok(format!(
                "{kind}|{}|{}|{}|{}",
                tool.unwrap_or_default(),
                args.unwrap_or_default(),
                text.unwrap_or_default(),
                err.unwrap_or_default()
            ))
        })?;
        let mut hasher = Sha256::new();
        let mut empty = true;
        for row in mapped {
            hasher.update(row?.as_bytes());
            hasher.update([0]);
            empty = false;
        }
        if empty { hasher.update(b"tools:none"); }
        Ok(hasher)
    })?;
    if let Some(artifacts) = evidence_fingerprint(std::path::Path::new(workspace), evidence_refs) {
        hasher.update(b"|artifacts:");
        hasher.update(artifacts.as_bytes());
    }
    Ok(format!("host:{:x}", hasher.finalize()))
}

fn plan_after_run(
    manager: &crate::session::Manager,
    session_id: &str,
    workspace: &str,
    run_id: &str,
    status: &str,
    cost: i64,
    now: i64,
) -> Result<Option<PlannedAfter>> {
    let Some(mut record) = read_record(manager, session_id)? else {
        return Ok(None);
    };
    if record.task.current_run_id.as_deref() != Some(run_id) {
        return Ok(None);
    }

    let delta = (cost - record.cost_baseline_micros).max(0) as u64;
    record
        .task
        .apply(Control::Settle { micros: delta }, now)
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    record.cost_baseline_micros = cost;
    record.task.current_run_id = None;
    record.task.pending_ticket = false;
    record.task.ticket_id = None;
    let base = |record: Record, ticket, settled| PlannedAfter {
        record,
        ticket,
        settled_delta_micros: settled,
    };
    // Stopping the conversation's run ends Persistent Mode too. The user's
    // ordinary Stop button is the only stop control; leaving the switch on
    // would silently start another round. A deadline pause cancels its own
    // in-flight run and must keep the resumable time-limit checkpoint.
    let paused_for_time_limit = record.task.phase == TaskPhase::Paused
        && record.task.pause_reason.as_deref() == Some("time_limit");
    if status == "cancelled" {
        if !paused_for_time_limit {
            record
                .task
                .apply(Control::Stop, now)
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        }
        return Ok(Some(base(record, None, delta)));
    }
    // An armed task waiting for the user's answer has no goal to continue.
    if record.task.objective.trim().is_empty() || record.task.clarification.is_some() {
        record.task.revision = record.task.revision.saturating_add(1);
        return Ok(Some(base(record, None, delta)));
    }
    if record.task.phase == TaskPhase::Done || record.task.phase == TaskPhase::Stopped {
        record.task.revision = record.task.revision.saturating_add(1);
        return Ok(Some(base(record, None, delta)));
    }
    if record.task.enabled
        && (record.task.phase == TaskPhase::Active || paused_for_time_limit)
        && lean_verified(&record.task)
        && status == "completed"
    {
        let command = record.task.verification.clone().unwrap_or_default();
        match run_verification_sync(workspace, &command) {
            VerificationOutcome::Passed(label) => {
                record.task.progress = "Operator verification passed".into();
                record.task.evidence_refs = vec![format!("verify: {command} ({label})")];
                record.task.phase = TaskPhase::Done;
                record.task.enabled = false;
                record.task.finish_pending = false;
                record.task.pending_ticket = false;
                record.task.ticket_id = None;
                record.task.wake_at_ms = None;
                record.task.wake_condition = None;
                record.task.revision = record.task.revision.saturating_add(1);
                record.task.generation = record.task.generation.saturating_add(1);
                record.task.generation_revision = record.task.revision;
                return Ok(Some(base(record, None, delta)));
            }
            VerificationOutcome::Failed(detail) => {
                record
                    .task
                    .apply(
                        Control::UpdateProgress {
                            summary: format!("Verification failed: {detail}"),
                            evidence_refs: vec![format!("verify: {command} => {detail}")],
                            artifact_fingerprint: None,
                        },
                        now,
                    )
                    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            }
            VerificationOutcome::Unavailable { reason, detail } => {
                record
                    .task
                    .apply(
                        Control::UpdateProgress {
                            summary: format!("Verification unavailable: {detail}"),
                            evidence_refs: vec![format!("verify: {command} => {detail}")],
                            artifact_fingerprint: None,
                        },
                        now,
                    )
                    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
                record
                    .task
                    .apply(
                        Control::Pause {
                            reason: reason.to_string(),
                        },
                        now,
                    )
                    .map_err(|error| anyhow::anyhow!(error.to_string()))?;
                return Ok(Some(base(record, None, delta)));
            }
        }
    }
    // Finish is two-phase: the tool stages a verified candidate, but the task
    // becomes Done only after this run's final response and terminal commit.
    if record.task.finish_pending {
        if matches!(status, "completed")
            && record.task.enabled
            && (matches!(record.task.phase, TaskPhase::Active | TaskPhase::Waiting)
                || (record.task.phase == TaskPhase::Paused
                    && record.task.pause_reason.as_deref() == Some("time_limit")))
        {
            record.task.phase = TaskPhase::Done;
            record.task.enabled = false;
            record.task.finish_pending = false;
            record.task.pending_ticket = false;
            record.task.ticket_id = None;
            record.task.wake_at_ms = None;
            record.task.wake_condition = None;
            record.task.revision = record.task.revision.saturating_add(1);
            record.task.generation = record.task.generation.saturating_add(1);
            record.task.generation_revision = record.task.revision;
            return Ok(Some(base(record, None, delta)));
        }
        record.task.finish_pending = false;
        record.task.finish_summary = None;
    }
    if !matches!(status, "completed") {
        let reason = match status {
            "interrupted" | "interrupted_by_restart" => "interrupted",
            _ => "error",
        };
        if record.task.phase != TaskPhase::Paused {
            let _ = record.task.apply(
                Control::Pause {
                    reason: reason.to_string(),
                },
                now,
            );
        }
        return Ok(Some(base(record, None, delta)));
    }
    if record.task.phase == TaskPhase::Waiting && record.task.enabled {
        if record.task.wake_at_ms.is_some_and(|t| t > now) {
            record.task.revision = record.task.revision.saturating_add(1);
            return Ok(Some(base(record, None, delta)));
        }
        record.task.phase = TaskPhase::Active;
        record.task.wake_at_ms = None;
    }
    if record.task.enabled && record.task.phase == TaskPhase::Active {
        let fingerprint = host_round_fingerprint(
            manager,
            session_id,
            run_id,
            workspace,
            &record.task.evidence_refs,
        );
        match fingerprint {
            Ok(fingerprint) => record
                .task
                .apply(Control::RoundSettled { fingerprint }, now)
                .map_err(anyhow::Error::msg)?,
            Err(error) => {
                tracing::warn!(%error,run_id,"persistent progress evidence unavailable; skipping stagnation check")
            }
        }
    }
    if !record.task.enabled || record.task.phase != TaskPhase::Active {
        record.task.revision = record.task.revision.saturating_add(1);
        return Ok(Some(base(record, None, delta)));
    }
    if !admit(&mut record.task, now)? {
        return Ok(Some(base(record, None, delta)));
    }
    let prompt = next_prompt(&record.task, record.task.verification.as_deref());
    let ticket = ticket_for(&record.task, prompt, now);
    record.task.pending_ticket = true;
    record.task.ticket_id = Some(ticket.ticket_id.clone());
    record.task.revision = record.task.revision.saturating_add(1);
    Ok(Some(base(record, Some(ticket), delta)))
}

fn commit_planned_fallback(
    manager: &crate::session::Manager,
    session_id: &str,
    write: &TerminalWrite,
) -> Result<()> {
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let write = write.clone();
    store.db.call(move |db| {
        let tx = crate::session::database::begin_write_transaction(db)?;
        let key = crate::session::identity::BoundIdentity::session(&tx, &sid)?;
        apply_terminal_write(&tx, &key, &write)?;
        tx.commit()?;
        Ok(())
    })?;
    Ok(())
}

/// Build the durable Persistent transition before the run terminal commit. The
/// caller includes the returned write in that commit so terminal, task, wake
/// ticket and cost settlement are one transaction.
pub(crate) fn prepare_terminal(
    manager: &crate::session::Manager,
    session_id: &str,
    workspace: &str,
    run_id: &str,
    status: &str,
    cost_micros: i64,
) -> Result<Option<TerminalWrite>> {
    let now = now_ms();
    let Some(planned) = plan_after_run(
        manager,
        session_id,
        workspace,
        run_id,
        status,
        cost_micros,
        now,
    )?
    else {
        return Ok(None);
    };
    Ok(Some(TerminalWrite {
        record: planned.record,
        ticket: planned.ticket,
        run_id: run_id.to_owned(),
        settle_delta_micros: planned.settled_delta_micros,
        now_ms: now,
    }))
}

fn precommitted_outcome(
    manager: &crate::session::Manager,
    session_id: &str,
    task: &Task,
) -> Result<AfterRun> {
    if !task.enabled {
        return Ok(AfterRun::Idle);
    }
    if task.pending_ticket {
        if let Some(ticket_id) = task.ticket_id.as_deref() {
            if let Some(ticket) = read_ticket(manager, session_id, ticket_id)? {
                return Ok(AfterRun::Continue {
                    prompt: ticket.prompt,
                    ticket_id: ticket.ticket_id,
                });
            }
        }
        return Ok(AfterRun::Idle);
    }
    if task.phase == TaskPhase::Waiting {
        if let Some(until) = task.wake_at_ms {
            return Ok(AfterRun::Wait {
                until_ms: until.min(task.deadline_ms),
                generation: task.generation,
            });
        }
    }
    Ok(AfterRun::Idle)
}

pub(crate) fn after_run(session: &mut crate::rpc::ServerSession, run_id: &str) -> Result<AfterRun> {
    let sid = session.session_id.clone();
    let Some(record) = read_record(&session.session_manager, &sid)? else {
        return Ok(AfterRun::Idle);
    };
    if record.task.current_run_id.as_deref() != Some(run_id) {
        let outcome = precommitted_outcome(&session.session_manager, &sid, &record.task)?;
        publish_settled_task(session, &record.task)?;
        return Ok(outcome);
    }
    let status = run_status(&session.session_manager, &sid, run_id)?;
    let cost = session_cost_micros(session);
    let now = now_ms();
    let Some(planned) = plan_after_run(
        &session.session_manager,
        &sid,
        &session.cwd,
        run_id,
        &status,
        cost,
        now,
    )?
    else {
        return Ok(AfterRun::Idle);
    };
    let write = TerminalWrite {
        record: planned.record,
        ticket: planned.ticket,
        run_id: run_id.to_owned(),
        settle_delta_micros: planned.settled_delta_micros,
        now_ms: now,
    };
    commit_planned_fallback(&session.session_manager, &sid, &write)?;
    let Some(committed) = read_record(&session.session_manager, &sid)? else {
        return Ok(AfterRun::Idle);
    };
    publish_settled_task(session, &committed.task)?;
    precommitted_outcome(&session.session_manager, &sid, &committed.task)
}

/// A lease was accepted but the prompt never reached a running task. Never
/// release a different run (e.g. a failed queued input behind a live one).
pub(crate) fn activation_failed(session: &crate::rpc::ServerSession, run_id: &str) -> Result<()> {
    let sid = &session.session_id;
    let Some(mut record) = read_record(&session.session_manager, sid)? else {
        return Ok(());
    };
    if record.task.current_run_id.as_deref() != Some(run_id) {
        return Ok(());
    }
    record.task.current_run_id = None;
    record.task.rounds = record.task.rounds.saturating_sub(1);
    record
        .task
        .apply(
            Control::Pause {
                reason: "activation_failed".into(),
            },
            now_ms(),
        )
        .map_err(anyhow::Error::msg)?;
    write_record(&session.session_manager, sid, &record)?;
    emit(&session.broadcaster, sid, Some(&record.task));
    Ok(())
}

/// Clear a claimed continuation that could not be admitted to the run queue,
/// so the task does not remain `pending_ticket` forever without a wake.
pub(crate) fn pause_after_schedule_failure(
    manager: &crate::session::Manager,
    session_id: &str,
    reason: &str,
) -> Result<Option<Task>> {
    let Some(mut record) = read_record(manager, session_id)? else {
        return Ok(None);
    };
    if !record.task.enabled
        || record.task.current_run_id.is_some()
        || record.task.phase == TaskPhase::Paused
    {
        return Ok(None);
    }
    let _ = record.task.apply(
        Control::Pause {
            reason: reason.to_string(),
        },
        now_ms(),
    );
    write_record(manager, session_id, &record)?;

    Ok(Some(record.task))
}

/// After a timer fires or a previous run settles, mint at most one live
/// continuation bound to the current generation. Returns the prompt to queue.
pub(crate) fn claim_wake(
    session: &mut crate::rpc::ServerSession,
    generation: Option<u64>,
) -> Result<Option<(String, String)>> {
    let sid = session.session_id.clone();
    let Some(mut record) = read_record(&session.session_manager, &sid)? else {
        return Ok(None);
    };
    let now = now_ms();
    if let Some(generation) = generation {
        if record.task.generation != generation {
            return Ok(None);
        }
    }
    if !record.task.enabled
        || record.task.phase != TaskPhase::Waiting
        || record.task.current_run_id.is_some()
    {
        return Ok(None);
    }
    if record.task.wake_at_ms.is_some_and(|t| t > now) && now < record.task.deadline_ms {
        return Ok(None);
    }
    if record.task.pending_ticket {
        return Ok(None);
    }
    if !admit(&mut record.task, now)? {
        write_record(&session.session_manager, &sid, &record)?;
        emit(&session.broadcaster, &sid, Some(&record.task));
        return Ok(None);
    }
    record.task.phase = TaskPhase::Active;
    record.task.wake_at_ms = None;
    let prompt = next_prompt(&record.task, record.task.verification.as_deref());
    let ticket = ticket_for(&record.task, prompt.clone(), now);
    record.task.pending_ticket = true;
    record.task.ticket_id = Some(ticket.ticket_id.clone());
    record.task.revision = record.task.revision.saturating_add(1);
    write_record_and_ticket(&session.session_manager, &sid, &record, Some(&ticket))?;
    emit(&session.broadcaster, &sid, Some(&record.task));
    Ok(Some((prompt, ticket.ticket_id)))
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort_unstable();
            let fields: Vec<String> = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        canonical_json(&map[key])
                    )
                })
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => value.to_string(),
    }
}

fn control_fingerprint(payload: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(canonical_json(payload).as_bytes());
    format!("{:x}", hasher.finalize())
}

fn read_receipt(
    manager: &crate::session::Manager,
    session_id: &str,
    request_id: &str,
) -> Result<Option<(String, Value)>> {
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let rid = request_id.to_owned();
    let row: Option<(String, String)> = store.db.call(move |db| {
        let key = crate::session::identity::BoundIdentity::session(db, &sid)?;
        Ok(db
            .query_row(
                "SELECT request_fingerprint,response_json FROM persistent_control_receipts \
                 WHERE session_id=?1 AND request_id=?2",
                rusqlite::params![&key, &rid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    })?;
    row.map(|(fingerprint, raw)| {
        let response = serde_json::from_str(&raw)
            .context("stored persistent control receipt is invalid JSON")?;
        Ok((fingerprint, response))
    })
    .transpose()
}

fn write_receipt(
    manager: &crate::session::Manager,
    session_id: &str,
    request_id: &str,
    fingerprint: &str,
    response: &Value,
) -> Result<()> {
    let store = manager.storage()?;
    let sid = session_id.to_owned();
    let rid = request_id.to_owned();
    let fingerprint = fingerprint.to_owned();
    let raw = serde_json::to_string(response)?;
    let now = now_ms();
    store.db.call(move |db| {
        let key = crate::session::identity::BoundIdentity::session(db, &sid)?;
        db.execute(
            "INSERT INTO persistent_control_receipts\
             (session_id,request_id,request_fingerprint,response_json,created_at_ms) \
             VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![key, rid, fingerprint, raw, now],
        )?;
        Ok(())
    })?;
    Ok(())
}

/// Return the stored response for a replayed `requestId`, using the original
/// client payload (before any automatic objective was derived).
pub(crate) fn replayed_control(
    manager: &crate::session::Manager,
    session_id: &str,
    payload: &Value,
) -> Result<Option<Value>> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ReceiptRequest {
        #[serde(default)]
        request_id: Option<String>,
    }
    let req: ReceiptRequest =
        serde_json::from_value(payload.clone()).context("invalid persistent control")?;
    let Some(request_id) = req.request_id.as_deref() else {
        return Ok(None);
    };
    if request_id.trim().is_empty() {
        anyhow::bail!("requestId cannot be empty");
    }
    let fingerprint = control_fingerprint(payload);
    if let Some((stored, response)) = read_receipt(manager, session_id, request_id)? {
        if stored != fingerprint {
            anyhow::bail!("conflict: requestId was reused with a different payload");
        }
        return Ok(Some(response));
    }
    Ok(None)
}

pub(crate) fn handle_control(
    session: &mut crate::rpc::ServerSession,
    payload: Value,
) -> Result<Value> {
    handle_control_with(session, payload, None)
}

/// Never insert an assistant question into a streaming turn. The terminal
/// commit restores the shared history before we publish the pending question.
fn publish_settled_task(session: &crate::rpc::ServerSession, task: &Task) -> Result<()> {
    let mut question_id = None;
    if task.enabled && task.phase == TaskPhase::Active && task.current_run_id.is_none() {
        if let Some(question) = task.clarification.as_deref() {
            let key = format!(
                "{}:{}:{}",
                task.id, task.generation, task.root_user_entry_id
            );
            let already_posted = session.messages.read().last().is_some_and(|m| {
                m.metadata
                    .as_ref()
                    .and_then(|meta| meta.get("persistentQuestionKey"))
                    .and_then(Value::as_str)
                    == Some(key.as_str())
                    && m.display_text() == question
            });
            if !already_posted {
                let mut entry = crate::session::SessionEntry::new_assistant(
                    json!([{"type":"text","text":question}]),
                    vec![],
                );
                entry.meta =
                    Some(json!({"persistentClarification":true,"persistentQuestionKey":key}));
                let entries = std::slice::from_ref(&entry);
                session
                    .session_manager
                    .append_entries(&session.session_id, entries)?;
                session
                    .messages
                    .write()
                    .extend(crate::session::entries_to_agent_messages(entries, false));
                question_id = Some(entry.id);
            }
        }
    }
    emit_change(
        &session.broadcaster,
        &session.session_id,
        Some(task),
        question_id,
    );
    Ok(())
}

pub(crate) fn handle_control_with(
    session: &mut crate::rpc::ServerSession,
    payload: Value,
    generated: Option<GeneratedStart>,
) -> Result<Value> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Request {
        action: String,
        #[serde(default)]
        objective: Option<String>,
        #[serde(default)]
        root_user_entry_id: Option<String>,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        limits: Option<PersistentLimits>,
        #[serde(default)]
        soft_credit_limit_micros: Option<u64>,
        #[serde(default)]
        verification: Option<String>,
        #[serde(default)]
        expected_revision: Option<u64>,
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        task_id: Option<String>,
        #[serde(default)]
        target_run_id: Option<String>,
    }
    let fingerprint = control_fingerprint(&payload);
    let req: Request = serde_json::from_value(payload).context("invalid persistent control")?;
    let sid = session.session_id.clone();
    if let Some(request_id) = req.request_id.as_deref() {
        if request_id.trim().is_empty() {
            anyhow::bail!("requestId cannot be empty");
        }
        if let Some((stored, response)) = read_receipt(&session.session_manager, &sid, request_id)?
        {
            if stored != fingerprint {
                anyhow::bail!("conflict: requestId was reused with a different payload");
            }
            return Ok(response);
        }
    }
    let current = load(&session.session_manager, &sid)?;
    let req_limits = req.limits.clone();
    let control = match req.action.as_str() {
        "start" => {
            // An empty objective arms the mode and waits for the next human
            // message; auto-generation fills it in before this point.
            let objective = generated
                .as_ref()
                .and_then(|g| g.objective.clone())
                .or(req.objective)
                .unwrap_or_default();
            let root = req
                .root_user_entry_id
                .unwrap_or_else(|| "control".to_string());
            Control::Start {
                objective,
                root_user_entry_id: root,
            }
        }
        "rebind" | "replace" => {
            let objective = req.objective.unwrap_or_default();
            if objective.trim().is_empty() {
                anyhow::bail!("objective is required");
            }
            let root = req
                .root_user_entry_id
                .unwrap_or_else(|| "control".to_string());
            Control::Rebind {
                objective,
                root_user_entry_id: root,
            }
        }
        "continueExisting" | "resume" => Control::Resume,
        "off" => Control::Off,
        "pause" => Control::Pause {
            reason: req.reason.unwrap_or_else(|| "user_pause".to_string()),
        },
        "stop" => Control::Stop,
        "setVerification" => Control::SetVerification(req.verification.clone()),
        "setLimits" => {
            let limits = req
                .limits
                .ok_or_else(|| anyhow::anyhow!("limits are required"))?;
            Control::SetLimits(limits)
        }
        "setSoftLimit" => {
            let mut limits = current
                .as_ref()
                .map(|task| task.limits.clone())
                .ok_or_else(|| anyhow::anyhow!("no persistent task for this session"))?;
            limits.soft_credit_limit_micros = req.soft_credit_limit_micros;
            Control::SetLimits(limits)
        }
        other => anyhow::bail!("unknown persistent action: {other}"),
    };
    let rebind_requested = matches!(control, Control::Rebind { .. });
    let starting = matches!(control, Control::Start { .. });
    let running = if !session.ephemeral && !rebind_requested {
        session
            .runtime
            .snapshot()
            .map(|s| (s.run_id, session_cost_micros(session)))
    } else {
        None
    };
    let start_clarification = starting.then(|| {
        generated
            .as_ref()
            .map(|g| (g.clarification.clone(), g.clarification_context.clone()))
            .unwrap_or((None, None))
    });
    let mut task = commit_control(
        &session.session_manager,
        &sid,
        control,
        ControlInput {
            expected_revision: req.expected_revision,
            task_id: req.task_id,
            target_run_id: req.target_run_id,
            limits: if starting { req_limits } else { None },
            verification: if starting { req.verification } else { None },
            running,
            clarification: start_clarification,
        },
    )?;
    sync_deadline_timer(session, &task);
    let idle_and_ready = session.runtime.snapshot().is_none()
        && task.current_run_id.is_none()
        && !task.pending_ticket;
    let objective_ready = !task.objective.trim().is_empty();
    let must_run_now = matches!(
        req.action.as_str(),
        "start" | "continueExisting" | "resume" | "rebind" | "replace"
    ) && (rebind_requested || idle_and_ready)
        && objective_ready
        && task.enabled
        && task.phase == TaskPhase::Active;
    match req.action.as_str() {
        "off" | "pause" | "stop" | "rebind" | "replace" => {
            session.cancel_persistent_timer();
            session.cancel_queued_persistent();
        }
        _ => {}
    }
    if matches!(req.action.as_str(), "pause" | "stop" | "rebind" | "replace") {
        let _ = session.runtime.request_abort(None);
    }
    if must_run_now {
        let prompt = next_prompt(&task, task.verification.as_deref());
        if let Err(error) = session.enqueue_persistent_continuation(&prompt, None) {
            if let Some(paused) =
                pause_after_schedule_failure(&session.session_manager, &sid, "enqueue_failed")?
            {
                emit(&session.broadcaster, &sid, Some(&paused));
            }
            return Err(error);
        }
        task = load(&session.session_manager, &sid)?.context("persistent task disappeared")?;
    }
    if starting && idle_and_ready {
        publish_settled_task(session, &task)?;
    } else {
        emit(&session.broadcaster, &sid, Some(&task));
    }
    let response = json!({"ok": true, "enabled": task.enabled, "task": task});
    if let Some(request_id) = req.request_id.as_deref() {
        write_receipt(
            &session.session_manager,
            &sid,
            request_id,
            &fingerprint,
            &response,
        )?;
    }
    Ok(response)
}

fn from_scope() -> Result<ToolScope> {
    TOOL_CONTEXT
        .try_with(|s| s.clone())
        .map_err(|_| anyhow::anyhow!("persistent tool outside run context"))
}

fn load_scoped(scope: &ToolScope, require_active: bool) -> Result<(Record, Task)> {
    let record = read_record(&scope.manager, &scope.session_id)?
        .ok_or_else(|| anyhow::anyhow!("no persistent task is active"))?;
    if require_active
        && (record.task.current_run_id.as_deref() != Some(scope.run_id.as_str())
            || !record.task.enabled
            || matches!(
                record.task.phase,
                TaskPhase::Done | TaskPhase::Stopped | TaskPhase::Paused
            ))
    {
        anyhow::bail!("this persistent task does not accept calls from the current run");
    }
    let task = record.task.clone();
    Ok((record, task))
}

fn definition_handler(
    handler: crate::types::ToolHandler,
    name: &str,
    description: &str,
    parameters: Value,
) -> AgentTool {
    AgentTool {
        def: ToolDef {
            tool_type: "function".to_string(),
            function: crate::types::FunctionDef {
                name: name.to_string(),
                description: description.to_string(),
                parameters,
            },
        },
        handler,
        guidelines: vec![],
    }
}

// Separate named handlers keep the fn-pointer ToolHandler contract.
const VERIFICATION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Exit-code failures feed the next round. A check that could not run or timed
/// out has no verdict about the work, so the task pauses instead of continuing.
#[derive(Debug, PartialEq, Eq)]
enum VerificationOutcome {
    Passed(String),
    Failed(String),
    Unavailable {
        reason: &'static str,
        detail: String,
    },
}

/// Bounded synchronous operator check for the verified bootstrap. Output goes
/// to a temporary file so a verbose command cannot fill a pipe and block; a
/// failure still returns the tail as diagnostics for the next model round.
fn run_verification_sync(cwd: &str, command: &str) -> VerificationOutcome {
    run_verification_sync_with_timeout(cwd, command, VERIFICATION_TIMEOUT)
}

fn run_verification_sync_with_timeout(
    cwd: &str,
    command: &str,
    timeout: std::time::Duration,
) -> VerificationOutcome {
    use std::process::{Command, Stdio};
    let log = std::env::temp_dir().join(format!(
        "future-persistent-verify-{}.log",
        uuid::Uuid::new_v4().simple()
    ));
    let stdout = match std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&log)
    {
        Ok(file) => file,
        Err(error) => {
            return VerificationOutcome::Unavailable {
                reason: "verification_unavailable",
                detail: format!("verification log could not be created: {error}"),
            }
        }
    };
    let stderr = match std::fs::OpenOptions::new().append(true).open(&log) {
        Ok(file) => file,
        Err(error) => {
            let _ = std::fs::remove_file(&log);
            return VerificationOutcome::Unavailable {
                reason: "verification_unavailable",
                detail: format!("verification log could not be opened: {error}"),
            };
        }
    };
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    cmd.current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = std::fs::remove_file(&log);
            return VerificationOutcome::Unavailable {
                reason: "verification_unavailable",
                detail: format!("verification command could not run: {error}"),
            };
        }
    };
    let deadline = std::time::Instant::now() + timeout;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.code()),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err((
                    "verification_timeout",
                    format!(
                        "verification command timed out after {}s",
                        timeout.as_secs().max(1)
                    ),
                ));
            }
            Err(error) => {
                break Err((
                    "verification_unavailable",
                    format!("verification wait failed: {error}"),
                ))
            }
        }
    };
    let tail = verification_tail(&log);
    let _ = std::fs::remove_file(&log);
    match outcome {
        Ok(code) if code == Some(0) => VerificationOutcome::Passed(verification_exit_label(code)),
        Ok(code) => VerificationOutcome::Failed(verification_exit_detail(code, &tail)),
        Err((reason, detail)) => VerificationOutcome::Unavailable { reason, detail },
    }
}

/// Plain exit status for verification diagnostics. `ExitStatus::code()` is an
/// `Option<i32>`; formatting it with `Debug` would leak `Some(1)` into the
/// next round's prompt and the task's progress text.
fn verification_exit_label(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("exit {code}"),
        None => "terminated by signal".to_string(),
    }
}

fn verification_exit_detail(code: Option<i32>, tail: &str) -> String {
    let label = verification_exit_label(code);
    let tail = tail.trim_end();
    if tail.is_empty() {
        label
    } else {
        format!("{label}: {tail}")
    }
}

fn verification_tail(path: &std::path::Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let start = len.saturating_sub(16 * 1024);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if file.take(16 * 1024).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&bytes)
        .chars()
        .rev()
        .take(1200)
        .collect::<String>()
        .chars()
        .rev()
        .collect()
}

fn finish_invoke(
    args: Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        let scope = from_scope()?;
        let (mut record, _) = load_scoped(&scope, true)?;
        let summary = args
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if summary.is_empty() {
            anyhow::bail!("persistent_finish needs a non-empty summary");
        }
        let mut refs: Vec<String> = args
            .get("evidenceRefs")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(command) = record
            .task
            .verification
            .clone()
            .filter(|v| !v.trim().is_empty())
        {
            let mut process = if cfg!(windows) {
                let mut c = tokio::process::Command::new("cmd");
                c.arg("/C").arg(&command);
                c
            } else {
                let mut c = tokio::process::Command::new("sh");
                c.arg("-c").arg(&command);
                c
            };
            process.current_dir(&scope.workspace).kill_on_drop(true);
            let output =
                tokio::time::timeout(std::time::Duration::from_secs(120), process.output()).await;
            let outcome = match output {
                Ok(Ok(out)) => {
                    let text = format!(
                        "{}{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    let tail: String = text
                        .chars()
                        .rev()
                        .take(1200)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect();
                    if out.status.success() {
                        VerificationOutcome::Passed(verification_exit_label(out.status.code()))
                    } else {
                        VerificationOutcome::Failed(verification_exit_detail(
                            out.status.code(),
                            &tail,
                        ))
                    }
                }
                Ok(Err(error)) => VerificationOutcome::Unavailable {
                    reason: "verification_unavailable",
                    detail: format!("verification command could not run: {error}"),
                },
                Err(_) => VerificationOutcome::Unavailable {
                    reason: "verification_timeout",
                    detail: format!(
                        "verification command timed out after {}s",
                        VERIFICATION_TIMEOUT.as_secs()
                    ),
                },
            };
            match outcome {
                VerificationOutcome::Passed(label) => {
                    refs.push(format!("verify: {command} ({label})"))
                }
                VerificationOutcome::Failed(detail) => {
                    let evidence = vec![format!(
                        "verify: {command} => {}",
                        detail.chars().take(500).collect::<String>()
                    )];
                    record
                        .task
                        .apply(
                            Control::UpdateProgress {
                                summary: format!("Verification failed: {detail}"),
                                evidence_refs: evidence,
                                artifact_fingerprint: None,
                            },
                            now_ms(),
                        )
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    write_record(&scope.manager, &scope.session_id, &record)?;
                    emit(&scope.broadcaster, &scope.session_id, Some(&record.task));
                    return Ok(
                        json!({"accepted": false, "verification": "failed", "detail": detail})
                            .to_string(),
                    );
                }
                VerificationOutcome::Unavailable { reason, detail } => {
                    let evidence = vec![format!(
                        "verify: {command} => {}",
                        detail.chars().take(500).collect::<String>()
                    )];
                    let now = now_ms();
                    record
                        .task
                        .apply(
                            Control::UpdateProgress {
                                summary: format!("Verification unavailable: {detail}"),
                                evidence_refs: evidence,
                                artifact_fingerprint: None,
                            },
                            now,
                        )
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    record
                        .task
                        .apply(
                            Control::Pause {
                                reason: reason.to_string(),
                            },
                            now,
                        )
                        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
                    write_record(&scope.manager, &scope.session_id, &record)?;
                    emit(&scope.broadcaster, &scope.session_id, Some(&record.task));
                    return Ok(json!({
                        "accepted": false,
                        "verification": "paused",
                        "reason": reason,
                        "detail": detail
                    })
                    .to_string());
                }
            }
        }
        let (current, _) = load_scoped(&scope, true)?;
        if current.task.revision != record.task.revision
            || current.task.generation != record.task.generation
            || current.task.phase != record.task.phase
        {
            anyhow::bail!("persistent task changed while verification was running");
        }
        record = current;
        record.task.finish_summary = Some(summary);
        record.task.finish_pending = true;
        record.task.evidence_refs = refs.clone();
        record.task.pending_ticket = false;
        record.task.wake_at_ms = None;
        record.task.revision = record.task.revision.saturating_add(1);
        write_record(&scope.manager, &scope.session_id, &record)?;
        emit(&scope.broadcaster, &scope.session_id, Some(&record.task));
        Ok(
            json!({"accepted": true, "pending": true, "summary": record.task.finish_summary, "evidenceRefs": refs})
                .to_string(),
        )
    })
}

fn wait_invoke(
    args: Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        let scope = from_scope()?;
        let (mut record, _) = load_scoped(&scope, true)?;
        let until = args
            .get("untilMs")
            .and_then(Value::as_i64)
            .or_else(|| args.get("until_ms").and_then(Value::as_i64))
            .ok_or_else(|| anyhow::anyhow!("persistent_wait needs untilMs"))?;
        if until <= now_ms() {
            anyhow::bail!("persistent_wait untilMs must be in the future");
        }
        let condition = args
            .get("condition")
            .and_then(Value::as_str)
            .unwrap_or("external work pending")
            .to_string();
        record.task.phase = TaskPhase::Waiting;
        let until = until.min(record.task.deadline_ms);
        record.task.wake_at_ms = Some(until);
        record.task.wake_condition = Some(condition);
        record.task.revision = record.task.revision.saturating_add(1);
        write_record(&scope.manager, &scope.session_id, &record)?;
        emit(&scope.broadcaster, &scope.session_id, Some(&record.task));
        Ok(json!({"waiting": true, "untilMs": until}).to_string())
    })
}

fn evidence_fingerprint(workspace: &std::path::Path, refs: &[String]) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};

    const SPAN: u64 = 8 * 1024 * 1024;
    const MAX_TOTAL: u64 = 32 * 1024 * 1024;
    const MAX_REFS: usize = 16;
    let root = std::fs::canonicalize(workspace).ok()?;
    let mut used = 0u64;
    let mut files = std::collections::BTreeMap::new();
    for raw in refs.iter().take(MAX_REFS) {
        let raw = raw.trim();
        if raw.is_empty() || raw.starts_with("verify:") || raw.contains("://") {
            continue;
        }
        let candidate = raw.strip_prefix("file:").unwrap_or(raw);
        let path = std::path::Path::new(candidate);
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            root.join(path)
        };
        let Ok(resolved) = std::fs::canonicalize(&joined) else {
            continue;
        };
        if !resolved.starts_with(&root) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&resolved) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let len = meta.len();
        let budget = len.min(2 * SPAN);
        if used.saturating_add(budget) > MAX_TOTAL {
            continue;
        }
        let Ok(mut file) = std::fs::File::open(&resolved) else {
            continue;
        };
        let mut hasher = Sha256::new();
        let mut read_span = |file: &mut std::fs::File, remaining: &mut u64| -> bool {
            let mut buf = [0u8; 64 * 1024];
            while *remaining > 0 {
                let want = (*remaining as usize).min(buf.len());
                match file.read(&mut buf[..want]) {
                    Ok(0) => return false,
                    Ok(n) => {
                        hasher.update(&buf[..n]);
                        *remaining -= n as u64;
                    }
                    Err(_) => return false,
                }
            }
            true
        };
        let (ok, mode) = if len > 2 * SPAN {
            let mut head = SPAN;
            let head_ok = read_span(&mut file, &mut head);
            let tail_ok = file.seek(SeekFrom::Start(len - SPAN)).is_ok() && {
                let mut tail = SPAN;
                read_span(&mut file, &mut tail)
            };
            (head_ok && tail_ok, "ends")
        } else {
            let mut whole = len;
            (read_span(&mut file, &mut whole), "full")
        };
        if !ok {
            continue;
        }
        used = used.saturating_add(budget);
        let rel = resolved
            .strip_prefix(&root)
            .unwrap_or(&resolved)
            .to_string_lossy()
            .replace('\\', "/");
        files.insert(
            rel.clone(),
            format!("{rel}:{len}:{mode}:{:x}", hasher.finalize()),
        );
    }
    if files.is_empty() {
        None
    } else {
        Some(files.into_values().collect::<Vec<_>>().join("|"))
    }
}

fn update_invoke(
    args: Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        let scope = from_scope()?;
        let (mut record, _) = load_scoped(&scope, true)?;
        let summary = args
            .get("summary")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if summary.is_empty() {
            anyhow::bail!("persistent_update needs a non-empty summary");
        }
        let refs: Vec<String> = args
            .get("evidenceRefs")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let artifact_fingerprint = evidence_fingerprint(&scope.workspace, &refs);
        record
            .task
            .apply(
                Control::UpdateProgress {
                    summary,
                    evidence_refs: refs,
                    artifact_fingerprint,
                },
                now_ms(),
            )
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        write_record(&scope.manager, &scope.session_id, &record)?;
        emit(&scope.broadcaster, &scope.session_id, Some(&record.task));
        Ok(json!({"recorded": true, "stagnation": record.task.stagnation}).to_string())
    })
}

fn pause_invoke(
    args: Value,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String>> + Send>> {
    Box::pin(async move {
        let scope = from_scope()?;
        let (mut record, _) = load_scoped(&scope, true)?;
        let reason = args
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("model_paused")
            .to_string();
        record
            .task
            .apply(Control::Pause { reason }, now_ms())
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        write_record(&scope.manager, &scope.session_id, &record)?;
        emit(&scope.broadcaster, &scope.session_id, Some(&record.task));
        Ok(json!({"paused": true}).to_string())
    })
}

pub(crate) fn tools() -> Vec<AgentTool> {
    vec![
        definition_handler(
            finish_invoke,
            "persistent_finish",
            "Declare the persistent objective complete. Only call after the whole objective is verified; include a concise summary and concrete evidence references. Text alone does not finish the task.",
            json!({"type":"object","additionalProperties":false,"required":["summary"],"properties":{
                "summary":{"type":"string","minLength":1},
                "evidenceRefs":{"type":"array","items":{"type":"string"},"description":"Concrete checks, result excerpts or artifact references that verify the completion."}
            }}),
        ),
        definition_handler(
            wait_invoke,
            "persistent_wait",
            "Wait for external work (CI, deployment, long command) without spending model turns. Ends this round; the host wakes this same session once at untilMs or when new input arrives. Use again after waking only if the external condition still has not finished.",
            json!({"type":"object","additionalProperties":false,"required":["untilMs"],"properties":{
                "untilMs":{"type":"integer","description":"Absolute UTC epoch milliseconds when the next check is due."},
                "condition":{"type":"string","description":"What external condition or change is being awaited."}
            }}),
        ),
        definition_handler(
            update_invoke,
            "persistent_update",
            "Record concrete progress or new evidence for this round. Use after meaningful verified work, not for intentions. Identical updates count as stagnation.",
            json!({"type":"object","additionalProperties":false,"required":["summary"],"properties":{
                "summary":{"type":"string","minLength":1},
                "evidenceRefs":{"type":"array","items":{"type":"string"}}
            }}),
        ),
        definition_handler(
            pause_invoke,
            "persistent_pause",
            "Pause the persistent task and hand control back to the user when progress needs a human decision.",
            json!({"type":"object","additionalProperties":false,"required":["reason"],"properties":{
                "reason":{"type":"string","minLength":1}
            }}),
        ),
    ]
}

/// Current run's execution context. Used by the model loop before every
/// request so opening or closing the mode mid-run takes effect immediately.
pub(crate) fn active_context(
    manager: &crate::session::Manager,
    session_id: &str,
    run_id: &str,
) -> Result<Option<(u64, String)>> {
    let Some(record) = read_record(manager, session_id)? else {
        return Ok(None);
    };
    let task = record.task;
    if task.objective.trim().is_empty()
        || !task.enabled
        || task.current_run_id.as_deref() != Some(run_id)
        || !matches!(task.phase, TaskPhase::Active | TaskPhase::Waiting)
    {
        return Ok(None);
    }
    // With an operator check, the first pass runs exactly like an ordinary
    // turn: no Persistent context and no extra tool schema. The host checks
    // the committed result, so an already-passing task pays no model overhead;
    // a failed check earns the full continuation contract on the next round.
    if lean_verified(&task) {
        return Ok(None);
    }
    Ok(Some((
        task.generation,
        format!(
            "\n<persistent_mode>\nA persistent task is active for this conversation. Work toward the objective below across rounds. Prefer concrete commands, tests or checks over describing intentions. Keep changes inside the objective and existing user instructions. A normal reply ends this round; while the task remains Active the host schedules the next round. Call persistent_finish with a summary and evidence when the whole objective is verified, persistent_pause when blocked on a human decision, or persistent_wait for a long external condition; to stop or wait, use the corresponding tool rather than relying on a normal reply. Do not call persistent_finish just to end the round. The host owns scheduling; the switch is controlled by the user and may change between rounds.\nObjective: {}{}\n</persistent_mode>\n",
            task.objective.trim().chars().take(1200).collect::<String>(),
            task.verification.as_deref().filter(|v| !v.trim().is_empty()).map(|v| format!("\nOperator verification (host-enforced): {v}")).unwrap_or_default(),
        ),
    )))
}

/// Tools omitted from the current model request. With no active task every
/// persistent tool is hidden; the verified bootstrap behaves like an ordinary
/// turn, keeping only `persistent_wait` for real external waits.
pub(crate) fn hidden_tools(
    manager: &crate::session::Manager,
    session_id: &str,
    run_id: &str,
) -> Result<Vec<String>> {
    let Some(record) = read_record(manager, session_id)? else {
        return Ok(vec![
            "persistent_finish".into(),
            "persistent_wait".into(),
            "persistent_pause".into(),
            "persistent_update".into(),
        ]);
    };
    if record.task.objective.trim().is_empty()
        || !record.task.enabled
        || record.task.current_run_id.as_deref() != Some(run_id)
        || !matches!(record.task.phase, TaskPhase::Active | TaskPhase::Waiting)
    {
        return Ok(vec![
            "persistent_finish".into(),
            "persistent_wait".into(),
            "persistent_pause".into(),
            "persistent_update".into(),
        ]);
    }
    if lean_verified(&record.task) {
        return Ok(vec![
            "persistent_finish".into(),
            "persistent_pause".into(),
            "persistent_update".into(),
        ]);
    }
    Ok(Vec::new())
}

fn lean_verified(task: &Task) -> bool {
    task.verification
        .as_deref()
        .is_some_and(|command| !command.trim().is_empty())
        && task.rounds <= 1
        && !task.finish_pending
        && task.progress.trim().is_empty()
}

/// Preflight hard limits before another paid model request in the active round.
/// `cost_micros` is the session cumulative cost; `reserve_micros` is the
/// conservative estimate for the request about to be sent. The previous request
/// (if any) is settled first, then the new estimate is held in `reserved_micros`
/// and the cost ledger.
pub(crate) fn preflight(
    manager: &crate::session::Manager,
    session_id: &str,
    run_id: &str,
    cost_micros: i64,
    reserve_micros: u64,
) -> Result<()> {
    let Some(record) = read_record(manager, session_id)? else {
        return Ok(());
    };
    let mut record = record;
    if record.task.current_run_id.as_deref() != Some(run_id) {
        return Ok(());
    }
    anyhow::ensure!(
        record.task.phase != TaskPhase::Stopped,
        "persistent task stopped"
    );
    if !record.task.enabled {
        return Ok(());
    }
    anyhow::ensure!(
        record.task.phase != TaskPhase::Paused,
        "persistent task is paused"
    );
    let now = now_ms();
    let delta = (cost_micros - record.cost_baseline_micros).max(0) as u64;
    record
        .task
        .apply(Control::Settle { micros: delta }, now)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    record.cost_baseline_micros = cost_micros;
    let mut pause_reason: Option<(&str, &str)> = None;
    if record.task.rounds > record.task.limits.max_rounds {
        pause_reason = Some(("round_limit", "persistent round limit reached"));
    } else if now >= record.task.deadline_ms {
        pause_reason = Some(("time_limit", "persistent time limit reached"));
    } else if record
        .task
        .limits
        .max_credits_micros
        .is_some_and(|limit| record.task.committed_micros() >= limit)
    {
        pause_reason = Some(("credit_limit", "persistent credit limit reached"));
    } else if reserve_micros == 0 && record.task.limits.max_credits_micros.is_some() {
        pause_reason = Some((
            "price_unknown",
            "persistent credit limit requires a priced model request",
        ));
    }
    if pause_reason.is_none() && reserve_micros > 0 {
        if let Err(reason) = record.task.apply(
            Control::Reserve {
                micros: reserve_micros,
            },
            now,
        ) {
            pause_reason = Some((
                if reason == "credit_limit" {
                    "credit_limit"
                } else {
                    reason
                },
                if reason == "credit_limit" {
                    "persistent credit limit cannot cover the next model request"
                } else {
                    "persistent budget cannot cover the next model request"
                },
            ));
        }
    }
    if let Some((reason, message)) = pause_reason {
        let _ = record.task.apply(
            Control::Pause {
                reason: reason.to_string(),
            },
            now,
        );
        write_reservation(manager, session_id, &record, run_id, delta, 0, now)?;
        anyhow::bail!(message);
    }
    write_reservation(
        manager,
        session_id,
        &record,
        run_id,
        delta,
        record.task.reserved_micros,
        now,
    )?;
    Ok(())
}

pub fn next_action(
    task: &Task,
    now_ms: i64,
    human_input: bool,
    approval_pending: bool,
) -> future_persistent::Action {
    task.next_action(now_ms, human_input, approval_pending)
}

#[cfg(test)]
mod tests {
    use super::*;
    use future_persistent::{Action, TaskPhase};

    #[test]
    fn after_run_outcomes_are_exhaustive() {
        let task = Task::new(
            "t".into(),
            "goal".into(),
            "u".into(),
            0,
            PersistentLimits::default(),
        );
        assert_eq!(
            future_persistent::next_action(&task, 1, false, false),
            Action::Continue
        );
        assert_eq!(
            future_persistent::next_action(&task, 1, true, false),
            Action::WaitHuman
        );
    }

    #[test]
    fn idempotent_start_and_hot_switch_preserve_task() {
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::session::Manager::new(dir.path().join("sessions"));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let started = apply_record(
            &manager,
            "s",
            Control::Start {
                objective: "ship".into(),
                root_user_entry_id: "u".into(),
            },
        )
        .unwrap();
        let replay = apply_record(
            &manager,
            "s",
            Control::Start {
                objective: "ship".into(),
                root_user_entry_id: "u".into(),
            },
        )
        .unwrap();
        assert_eq!(started.id, replay.id);
        apply_record(
            &manager,
            "s",
            Control::UpdateProgress {
                summary: "step 3".into(),
                evidence_refs: vec!["file:3".into()],
                artifact_fingerprint: None,
            },
        )
        .unwrap();
        apply_record(&manager, "s", Control::Off).unwrap();
        assert!(!load(&manager, "s").unwrap().unwrap().enabled);
        let resumed = apply_record(&manager, "s", Control::Resume).unwrap();
        assert!(resumed.enabled);
        assert_eq!(resumed.progress, "step 3");
        assert!(resumed.generation > started.generation);
    }

    #[tokio::test]
    async fn verification_command_must_pass_before_done() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_path_buf();
        let manager = Arc::new(crate::session::Manager::new(workspace.join("sessions")));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "v".into(),
            "verified work".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r".into());
        task.verification = Some("test -f passed.marker".into());
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let broadcaster = Arc::new(crate::rpc::SseBroadcaster::new());
        let first = with_tool_context(
            manager.clone(),
            "s".into(),
            "r".into(),
            broadcaster.clone(),
            workspace.clone(),
            finish_invoke(json!({"summary":"claims done"})),
        )
        .await
        .unwrap();
        assert!(first.contains("\"accepted\":false"));
        assert_eq!(
            read_record(&manager, "s").unwrap().unwrap().task.phase,
            TaskPhase::Active
        );
        std::fs::write(workspace.join("passed.marker"), "ok").unwrap();
        let second = with_tool_context(
            manager.clone(),
            "s".into(),
            "r".into(),
            broadcaster,
            workspace,
            finish_invoke(json!({"summary":"verified done"})),
        )
        .await
        .unwrap();
        assert!(second.contains("\"accepted\":true"));
        assert!(second.contains("\"pending\":true"));
        let rec = read_record(&manager, "s").unwrap().unwrap().task;
        assert_eq!(rec.phase, TaskPhase::Active);
        assert!(rec.finish_pending);
        assert_eq!(rec.finish_summary.as_deref(), Some("verified done"));
    }

    #[test]
    fn bind_run_does_not_resume_paused_task_or_count_round() {
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::session::Manager::new(dir.path().join("sessions"));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "p".into(),
            "paused goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.apply(
            Control::Pause {
                reason: "user_pause".into(),
            },
            now_ms(),
        )
        .unwrap();
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        assert!(bind_run(&manager, "s", "human-run", 0, true)
            .unwrap()
            .is_none());
        let rec = read_record(&manager, "s").unwrap().unwrap().task;
        assert_eq!(rec.phase, TaskPhase::Paused);
        assert!(rec.enabled);
        assert_eq!(rec.rounds, 0);
    }

    #[test]
    fn finish_only_completes_after_run_terminal_and_failure_clears_candidate() {
        let mut task = Task::new(
            "f".into(),
            "finish goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.finish_pending = true;
        task.finish_summary = Some("verified".into());
        let (_dir, mut session) = session_fixture(task, "completed");
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Done);
        assert!(!rec.finish_pending);

        let mut failed = Task::new(
            "f2".into(),
            "finish goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        failed.current_run_id = Some("r1".into());
        failed.finish_pending = true;
        failed.finish_summary = Some("verified".into());
        let (_dir2, mut session2) = session_fixture(failed, "error");
        assert!(matches!(
            after_run(&mut session2, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec2 = read_record(&session2.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec2.phase, TaskPhase::Paused);
        assert!(!rec2.finish_pending);
        assert_eq!(rec2.finish_summary, None);
    }

    #[test]
    fn stopping_the_session_run_turns_persistent_mode_off() {
        let mut task = Task::new(
            "stop-session".into(),
            "ship the change".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.rounds = 1;
        let (_dir, mut session) = session_fixture(task, "cancelled");
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Stopped);
        assert!(!rec.enabled);
        assert_eq!(rec.current_run_id, None);
    }

    #[test]
    fn restart_pauses_waiting_task_and_keeps_objective() {
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::session::Manager::new(dir.path().join("sessions"));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "r".into(),
            "wait for CI".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.phase = TaskPhase::Waiting;
        task.wake_at_ms = Some(now_ms() + 60_000);
        task.pending_ticket = true;
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: "previous-boot".into(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let loaded = load(&manager, "s").unwrap().unwrap();
        assert_eq!(loaded.phase, TaskPhase::Paused);
        assert_eq!(loaded.objective, "wait for CI");
        assert!(loaded.wake_at_ms.is_some());
    }

    #[test]
    fn active_context_is_scoped_to_current_run_and_switchable_before_request() {
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::session::Manager::new(dir.path().join("sessions"));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "ctx".into(),
            "keep going".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r".into());
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let first = active_context(&manager, "s", "r").unwrap().unwrap();
        assert!(first.1.contains("keep going"));
        assert!(first.1.contains("A normal reply ends this round"));
        assert!(first
            .1
            .contains("while the task remains Active the host schedules the next round"));
        assert!(first
            .1
            .contains("to stop or wait, use the corresponding tool"));
        assert!(!first
            .1
            .contains("normal text when another round should continue"));
        assert!(!first
            .1
            .contains("Do not stop merely because this round's step is complete"));
        assert!(active_context(&manager, "s", "other").unwrap().is_none());
        apply_record(&manager, "s", Control::Off).unwrap();
        assert!(active_context(&manager, "s", "r").unwrap().is_none());
        apply_record(&manager, "s", Control::Resume).unwrap();
        let resumed = active_context(&manager, "s", "r").unwrap().unwrap();
        assert!(resumed.0 > first.0);
    }

    #[test]
    fn preflight_pauses_with_limit_reason_and_after_run_preserves_it() {
        let mut task = Task::new(
            "budget".into(),
            "bounded".into(),
            "u".into(),
            now_ms(),
            PersistentLimits {
                max_credits_micros: Some(10),
                ..PersistentLimits::default()
            },
        );
        task.current_run_id = Some("r1".into());
        let (_dir, mut session) = session_fixture(task, "error");
        assert!(preflight(&session.session_manager, "s", "r1", 11, 0)
            .unwrap_err()
            .to_string()
            .contains("credit"));
        let paused = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(paused.phase, TaskPhase::Paused);
        assert_eq!(paused.pause_reason.as_deref(), Some("credit_limit"));
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(rec.task.pause_reason.as_deref(), Some("credit_limit"));
    }

    #[test]
    fn finish_candidate_does_not_win_over_user_off() {
        let mut task = Task::new(
            "off-finish".into(),
            "goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.finish_pending = true;
        task.finish_summary = Some("verified".into());
        task.apply(Control::Off, now_ms()).unwrap();
        let (_dir, mut session) = session_fixture(task, "completed");
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Paused);
        assert!(!rec.enabled);
        assert!(!rec.finish_pending);
    }

    #[test]
    fn failed_continuation_admission_clears_ticket_and_pauses() {
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::session::Manager::new(dir.path().join("sessions"));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "stuck".into(),
            "goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.pending_ticket = true;
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let paused = pause_after_schedule_failure(&manager, "s", "enqueue_failed")
            .unwrap()
            .unwrap();
        assert_eq!(paused.phase, TaskPhase::Paused);
        assert!(!paused.pending_ticket);
        assert_eq!(paused.pause_reason.as_deref(), Some("enqueue_failed"));
    }

    #[test]
    fn finish_tool_definition_names_are_distinct() {
        let names: Vec<_> = tools().into_iter().map(|t| t.def.function.name).collect();
        assert_eq!(
            names,
            [
                "persistent_finish",
                "persistent_wait",
                "persistent_update",
                "persistent_pause"
            ]
        );
        assert!(matches!(TaskPhase::Done, TaskPhase::Done));
    }

    #[tokio::test]
    async fn wait_update_and_pause_tools_persist_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_path_buf();
        let manager = Arc::new(crate::session::Manager::new(workspace.join("sessions")));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "w".into(),
            "wait for job".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r".into());
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let be = Arc::new(crate::rpc::SseBroadcaster::new());
        let update = with_tool_context(
            manager.clone(),
            "s".into(),
            "r".into(),
            be.clone(),
            workspace.clone(),
            update_invoke(json!({"summary":"checked once","evidenceRefs":["log:1"]})),
        )
        .await
        .unwrap();
        assert!(update.contains("\"recorded\":true"));
        let until = now_ms() + 60_000;
        let wait = with_tool_context(
            manager.clone(),
            "s".into(),
            "r".into(),
            be.clone(),
            workspace.clone(),
            wait_invoke(json!({"untilMs":until,"condition":"CI"})),
        )
        .await
        .unwrap();
        assert!(wait.contains("\"waiting\":true"));
        let rec = read_record(&manager, "s").unwrap().unwrap();
        assert_eq!(rec.task.phase, TaskPhase::Waiting);
        assert_eq!(rec.task.wake_at_ms, Some(until));
        assert_eq!(rec.task.progress, "checked once");
        assert_eq!(rec.task.evidence_refs, ["log:1"]);
    }

    #[tokio::test]
    async fn wait_rejects_past_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_path_buf();
        let manager = Arc::new(crate::session::Manager::new(workspace.join("sessions")));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "w".into(),
            "goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r".into());
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let result = with_tool_context(
            manager,
            "s".into(),
            "r".into(),
            Arc::new(crate::rpc::SseBroadcaster::new()),
            workspace,
            wait_invoke(json!({"untilMs":1})),
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("future"));
    }

    #[test]
    fn verification_exit_detail_is_plain_text() {
        assert_eq!(verification_exit_label(Some(0)), "exit 0");
        assert_eq!(verification_exit_label(None), "terminated by signal");
        assert_eq!(verification_exit_detail(Some(1), "  "), "exit 1");
        assert_eq!(verification_exit_detail(Some(2), "boom\n"), "exit 2: boom");
        assert_eq!(verification_exit_detail(None, ""), "terminated by signal");
    }

    #[test]
    fn automatic_continuation_round_is_read_from_the_prompt() {
        let mut task = Task::new(
            "rounds".into(),
            "fix tests".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.rounds = 2;
        let prompt = next_prompt(&task, None);
        assert_eq!(auto_round_number(&prompt), Some(3));
        // A human prompt that merely resembles the tag is not an auto round.
        assert_eq!(auto_round_number("fix the <persistent_round> parser"), None);
        assert_eq!(auto_round_number("continue"), None);
    }

    #[test]
    fn verification_timeout_and_spawn_failure_are_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let sleep_cmd = if cfg!(windows) {
            "ping -n 5 127.0.0.1 >nul"
        } else {
            "sleep 5"
        };
        let timed = run_verification_sync_with_timeout(
            dir.path().to_str().unwrap(),
            sleep_cmd,
            std::time::Duration::from_millis(300),
        );
        assert!(
            matches!(
                timed,
                VerificationOutcome::Unavailable {
                    reason: "verification_timeout",
                    ..
                }
            ),
            "{timed:?}"
        );
        let missing = dir.path().join("missing-workspace");
        let unavailable = run_verification_sync_with_timeout(
            missing.to_str().unwrap(),
            "exit 0",
            std::time::Duration::from_secs(5),
        );
        assert!(
            matches!(
                unavailable,
                VerificationOutcome::Unavailable {
                    reason: "verification_unavailable",
                    ..
                }
            ),
            "{unavailable:?}"
        );
    }

    #[test]
    fn unavailable_verification_pauses_after_operator_check() {
        let mut task = Task::new(
            "verify-unavailable".into(),
            "fix tests".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.verification = Some("exit 0".into());
        task.rounds = 1;
        task.current_run_id = Some("r1".into());
        let (dir, mut session) = session_fixture(task, "completed");
        let missing = dir.path().join("missing-workspace");
        session.cwd = missing.to_string_lossy().into_owned();
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Paused);
        assert_eq!(
            rec.pause_reason.as_deref(),
            Some("verification_unavailable")
        );
        assert!(rec.progress.starts_with("Verification unavailable:"));
        assert!(!rec.pending_ticket);
    }

    #[test]
    fn deadline_pause_cancels_round_and_keeps_time_limit_checkpoint() {
        let mut task = Task::new(
            "deadline".into(),
            "long task".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.deadline_ms = now_ms().saturating_sub(1);
        let generation = task.generation;
        let (_dir, mut session) = session_fixture(task, "cancelled");
        assert!(
            pause_at_deadline(&session.session_manager, "s", generation + 1, "r1")
                .unwrap()
                .is_none()
        );
        assert!(
            pause_at_deadline(&session.session_manager, "s", generation, "other")
                .unwrap()
                .is_none()
        );
        let paused = pause_at_deadline(&session.session_manager, "s", generation, "r1")
            .unwrap()
            .expect("deadline must pause the active round");
        assert_eq!(paused.phase, TaskPhase::Paused);
        assert_eq!(paused.pause_reason.as_deref(), Some("time_limit"));
        assert!(
            pause_at_deadline(&session.session_manager, "s", generation, "r1")
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Paused);
        assert_eq!(rec.pause_reason.as_deref(), Some("time_limit"));
        assert_eq!(rec.current_run_id, None);
    }

    #[test]
    fn staged_finish_survives_time_limit_and_completes_after_terminal() {
        let mut task = Task::new(
            "deadline-finish".into(),
            "long task".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.deadline_ms = now_ms().saturating_sub(1);
        task.finish_pending = true;
        task.finish_summary = Some("verified".into());
        let generation = task.generation;
        let (_dir, mut session) = session_fixture(task, "completed");
        let paused = pause_at_deadline(&session.session_manager, "s", generation, "r1")
            .unwrap()
            .unwrap();
        assert!(paused.finish_pending);
        assert_eq!(paused.finish_summary.as_deref(), Some("verified"));
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Done);
        assert!(!rec.enabled);
    }

    #[tokio::test]
    async fn finish_verification_unavailable_pauses_task() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("missing-workspace");
        let manager = Arc::new(crate::session::Manager::new(dir.path().join("sessions")));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "finish-paused".into(),
            "goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r".into());
        task.verification = Some("exit 0".into());
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let out = with_tool_context(
            manager.clone(),
            "s".into(),
            "r".into(),
            Arc::new(crate::rpc::SseBroadcaster::new()),
            workspace,
            finish_invoke(json!({"summary":"done"})),
        )
        .await
        .unwrap();
        assert!(out.contains("\"accepted\":false"));
        assert!(out.contains("\"verification\":\"paused\""));
        let rec = read_record(&manager, "s").unwrap().unwrap();
        assert_eq!(rec.task.phase, TaskPhase::Paused);
        assert_eq!(
            rec.task.pause_reason.as_deref(),
            Some("verification_unavailable")
        );
        assert!(rec.task.progress.starts_with("Verification unavailable:"));
        assert!(!rec.task.finish_pending);
    }

    #[tokio::test]
    async fn utf8_verification_failure_is_bounded_and_does_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().to_path_buf();
        let manager = Arc::new(crate::session::Manager::new(workspace.join("sessions")));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let mut task = Task::new(
            "u".into(),
            "goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r".into());
        // Emit UTF-8 bytes from a file so the command works under both sh and
        // cmd.exe (single quotes and `;` are not cmd syntax, and printf from
        // Git for Windows would exit 0 instead of failing the check).
        std::fs::write(workspace.join("verification.txt"), "失败失败失败").unwrap();
        task.verification = Some(if cfg!(windows) {
            "type verification.txt 1>&2 & exit /b 3".into()
        } else {
            "cat verification.txt >&2; exit 3".into()
        });
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let out = with_tool_context(
            manager.clone(),
            "s".into(),
            "r".into(),
            Arc::new(crate::rpc::SseBroadcaster::new()),
            workspace,
            finish_invoke(json!({"summary":"done"})),
        )
        .await
        .unwrap();
        assert!(out.contains("\"accepted\":false"));
        let rec = read_record(&manager, "s").unwrap().unwrap();
        assert_eq!(rec.task.phase, TaskPhase::Active);
        assert!(rec.task.progress.contains("失败"));
        assert!(rec.task.progress.starts_with("Verification failed: exit 3"));
        assert!(!rec.task.progress.contains("Some("));
        assert!(!out.contains("Some("));
    }

    struct IdleProvider;
    #[async_trait::async_trait]
    impl crate::types::LLMProvider for IdleProvider {
        async fn stream_model(
            &self,
            _request: crate::llm::schema::ModelRequest,
        ) -> anyhow::Result<
            tokio_stream::wrappers::ReceiverStream<crate::llm::schema::ModelStreamEvent>,
        > {
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            drop(tx);
            Ok(tokio_stream::wrappers::ReceiverStream::new(rx))
        }
    }
    fn session_fixture(
        task: Task,
        run_status: &str,
    ) -> (tempfile::TempDir, crate::rpc::ServerSession) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("ws");
        std::fs::create_dir_all(&cwd).unwrap();
        let manager = Arc::new(crate::session::Manager::new(cwd.join("sessions")));
        manager.storage().unwrap().replace("s", vec![]).unwrap();
        let store = manager.storage().unwrap();
        let run_status = run_status.to_owned();
        store
            .db
            .call(move |db| {
                db.execute(
                    "INSERT INTO runs(session_id,run_id,status) VALUES ('s','r1',?1)",
                    [run_status],
                )?;
                Ok(())
            })
            .unwrap();
        write_record(
            &manager,
            "s",
            &Record {
                expected_json: None,
                task,
                owner_boot: boot_id(),
                cost_baseline_micros: 0,
            },
        )
        .unwrap();
        let session = crate::rpc::ServerSession::new(
            "s".into(),
            Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                Arc::new(IdleProvider),
                "mock",
            ))),
            manager,
            cwd.to_string_lossy().as_ref(),
            Arc::new(crate::rpc::SseBroadcaster::new()),
            crate::rpc::ApprovalGate::default(),
            Arc::new(parking_lot::RwLock::new(crate::models::Registry::new())),
        );
        (dir, session)
    }
    #[test]
    fn full_system_context_stays_stable_across_progress_and_rounds_for_prefix_cache() {
        let mut task = Task::new(
            "cache".into(),
            "fix tests".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.verification = Some("exit 0".into());
        task.rounds = 2;
        task.current_run_id = Some("r1".into());
        let (_dir, session) = session_fixture(task, "running");
        let first = active_context(&session.session_manager, "s", "r1")
            .unwrap()
            .unwrap()
            .1;
        let mut rec = read_record(&session.session_manager, "s").unwrap().unwrap();
        rec.task.progress = "changed progress".into();
        rec.task.rounds += 1;
        write_record(&session.session_manager, "s", &rec).unwrap();
        let second = active_context(&session.session_manager, "s", "r1")
            .unwrap()
            .unwrap()
            .1;
        assert_eq!(first, second);
        assert!(!first.contains("changed progress"));
    }

    #[test]
    fn verified_bootstrap_matches_normal_turn_and_passes_without_a_second_model_round() {
        let mut task = Task::new(
            "lean".into(),
            "fix tests".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.verification = Some("exit 0".into());
        let prompt = next_prompt(&task, task.verification.as_deref());
        assert_eq!(prompt, "fix tests");
        task.rounds = 1;
        task.current_run_id = Some("r1".into());
        let (_dir, mut session) = session_fixture(task, "completed");
        assert!(active_context(&session.session_manager, "s", "r1")
            .unwrap()
            .is_none());
        assert_eq!(
            hidden_tools(&session.session_manager, "s", "r1").unwrap(),
            vec!["persistent_finish", "persistent_pause", "persistent_update"]
        );
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(rec.task.phase, TaskPhase::Done);
        assert!(!rec.task.pending_ticket);
        assert!(rec.task.evidence_refs.iter().any(|e| e.contains("exit 0")));
    }

    #[test]
    fn failed_verified_bootstrap_pays_for_one_continuation_with_the_failure() {
        let mut task = Task::new(
            "lean-fail".into(),
            "fix tests".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.verification = Some(if cfg!(windows) {
            "echo verification-visible-diagnostic 1>&2 & exit /b 1".into()
        } else {
            "echo verification-visible-diagnostic >&2; exit 1".into()
        });
        task.rounds = 1;
        task.current_run_id = Some("r1".into());
        let (_dir, mut session) = session_fixture(task, "completed");
        let outcome = after_run(&mut session, "r1").unwrap();
        let AfterRun::Continue { prompt, .. } = outcome else {
            panic!("a failed operator check must schedule another round");
        };
        assert!(prompt.contains("Verification failed"));
        assert!(prompt.contains("verification-visible-diagnostic"));
        assert!(prompt.contains("exit 1"));
        assert!(!prompt.contains("Some("));
        let rec = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert!(rec.task.enabled && rec.task.pending_ticket);
        assert_eq!(rec.task.rounds, 1);
        bind_run(&session.session_manager, "s", "r2", 0, true).unwrap();
        assert!(hidden_tools(&session.session_manager, "s", "r2")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn repeated_verified_failures_without_new_evidence_stagnate_and_pause() {
        let mut task = Task::new(
            "verify-stagnate".into(),
            "make the check pass".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.verification = Some(if cfg!(windows) {
            "exit /b 1".into()
        } else {
            "exit 1".into()
        });
        task.rounds = 1;
        task.current_run_id = Some("r1".into());
        let (_dir, mut session) = session_fixture(task, "completed");
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Continue { .. }
        ));
        for (round, run_id) in [(2, "r2"), (3, "r3")] {
            bind_run(&session.session_manager, "s", run_id, 0, true).unwrap();
            insert_run(&session, run_id, "completed");
            assert!(matches!(
                after_run(&mut session, run_id).unwrap(),
                AfterRun::Continue { .. }
            ));
            let rec = read_record(&session.session_manager, "s")
                .unwrap()
                .unwrap()
                .task;
            assert_eq!(rec.rounds, round);
        }
        bind_run(&session.session_manager, "s", "r4", 0, true).unwrap();
        insert_run(&session, "r4", "completed");
        assert!(matches!(
            after_run(&mut session, "r4").unwrap(),
            AfterRun::Idle
        ));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Paused);
        assert_eq!(rec.pause_reason.as_deref(), Some("no_progress"));
        assert_eq!(rec.stagnation, 3);
    }

    #[test]
    fn after_run_completed_turn_issues_one_continuation_without_changing_round() {
        let mut task = Task::new(
            "a1".into(),
            "fix failing tests".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        let (_dir, mut session) = session_fixture(task, "completed");
        match after_run(&mut session, "r1").unwrap() {
            AfterRun::Continue { prompt, .. } => assert!(prompt.contains("fix failing tests")),
            _ => panic!("expected continuation"),
        }
        let rec = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert!(rec.task.pending_ticket);
        assert_eq!(rec.task.current_run_id, None);
        assert_eq!(rec.task.rounds, 0);
    }
    #[test]
    fn after_run_waiting_schedules_without_continuation_and_hot_off_clears_run() {
        let mut waiting = Task::new(
            "a2".into(),
            "wait for CI".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        waiting.phase = TaskPhase::Waiting;
        waiting.current_run_id = Some("r1".into());
        waiting.wake_at_ms = Some(now_ms() + 60_000);
        let (_dir, mut session) = session_fixture(waiting, "completed");
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Wait { .. }
        ));
        let mut off = Task::new(
            "a3".into(),
            "off".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        off.apply(Control::Off, now_ms()).unwrap();
        off.current_run_id = Some("r1".into());
        let (_dir2, mut session2) = session_fixture(off, "completed");
        assert!(matches!(
            after_run(&mut session2, "r1").unwrap(),
            AfterRun::Idle
        ));
        assert_eq!(
            read_record(&session2.session_manager, "s")
                .unwrap()
                .unwrap()
                .task
                .current_run_id,
            None
        );
    }

    #[test]
    fn claim_wake_is_single_generation_bound_ticket() {
        let mut task = Task::new(
            "w".into(),
            "wake once".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.phase = TaskPhase::Waiting;
        task.wake_at_ms = Some(now_ms() - 1);
        let generation = task.generation;
        let (_dir, mut session) = session_fixture(task, "completed");
        assert!(claim_wake(&mut session, Some(generation + 1))
            .unwrap()
            .is_none());
        assert!(claim_wake(&mut session, Some(generation))
            .unwrap()
            .unwrap()
            .0
            .contains("wake once"));
        assert!(claim_wake(&mut session, Some(generation))
            .unwrap()
            .is_none());
        let rec = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(rec.task.phase, TaskPhase::Active);
        assert!(rec.task.pending_ticket);
        assert_eq!(rec.task.wake_at_ms, None);
    }

    #[test]
    fn claim_wake_does_not_start_early_or_when_disabled() {
        let mut early = Task::new(
            "e".into(),
            "early".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        early.phase = TaskPhase::Waiting;
        early.wake_at_ms = Some(now_ms() + 60_000);
        let (_dir, mut session) = session_fixture(early, "completed");
        assert!(claim_wake(&mut session, None).unwrap().is_none());

        let mut off = Task::new(
            "o".into(),
            "off".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        off.phase = TaskPhase::Waiting;
        off.enabled = false;
        let (_dir2, mut session2) = session_fixture(off, "completed");
        assert!(claim_wake(&mut session2, None).unwrap().is_none());
    }

    #[test]
    fn persistent_state_binds_native_blob_session_keys() {
        let dir = tempfile::tempdir().unwrap();
        let manager = crate::session::Manager::new(dir.path().join("sessions"));
        let storage = manager.storage().unwrap();
        let wire = uuid::Uuid::new_v4().to_string();
        let binary = uuid::Uuid::parse_str(&wire).unwrap();
        storage
            .db
            .call(move |db| {
                db.execute(
                    "INSERT INTO sessions(id,revision) VALUES (?1,0)",
                    [binary.as_bytes().as_slice()],
                )?;
                db.execute(
                    "INSERT INTO runs(session_id,run_id,status) VALUES (?1,'r1','completed')",
                    [binary.as_bytes().as_slice()],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(run_status(&manager, &wire, "r1").unwrap(), "completed");
        let task = apply_record(
            &manager,
            &wire,
            Control::Start {
                objective: "native key".into(),
                root_user_entry_id: "u".into(),
            },
        )
        .unwrap();
        assert_eq!(task.objective, "native key");
        let read = read_record(&manager, &wire).unwrap().unwrap();
        assert_eq!(read.task.id, task.id);
    }

    #[test]
    fn evidence_fingerprint_tracks_content_not_wording_or_aliases() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "v1").unwrap();
        let first =
            evidence_fingerprint(dir.path(), &["a.txt".into(), "file:./a.txt".into()]).unwrap();
        std::fs::write(dir.path().join("a.txt"), "v1").unwrap();
        let same = evidence_fingerprint(dir.path(), &["a.txt".into()]).unwrap();
        assert_eq!(first, same);
        std::fs::write(dir.path().join("a.txt"), "v2").unwrap();
        let changed = evidence_fingerprint(dir.path(), &["a.txt".into()]).unwrap();
        assert_ne!(first, changed);
        assert_eq!(
            evidence_fingerprint(dir.path(), &["verify: tests exited 0".into()]),
            None
        );
        assert_eq!(
            evidence_fingerprint(dir.path(), &["../outside.txt".into()]),
            None
        );
    }

    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn start_on_idle_session_starts_first_round() {
        let mut task = Task::new(
            "old".into(),
            "old goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.phase = TaskPhase::Done;
        task.enabled = false;
        let (_dir, mut session) = session_fixture(task, "completed");

        let out = handle_control(
            &mut session,
            json!({"action":"start","objective":"new goal","rootUserEntryId":"composer",
                "limits":{"maxRounds":3,"maxDurationMs":180000,"maxCreditsMicros":5000000}}),
        )
        .unwrap();
        assert_eq!(out["ok"], true);
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Active);
        assert_eq!(rec.rounds, 1);
        assert_eq!(rec.limits.max_rounds, 3);
        assert_eq!(rec.limits.max_duration_ms, 180000);
        assert_eq!(rec.limits.max_credits_micros, Some(5000000));
        assert!(rec.current_run_id.is_some());
    }

    #[tokio::test]
    async fn empty_objective_start_arms_and_waits_for_the_next_human_message() {
        let mut task = Task::new(
            "old".into(),
            "old goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.phase = TaskPhase::Done;
        task.enabled = false;
        let (_dir, mut session) = session_fixture(task, "completed");

        let out = handle_control(
            &mut session,
            json!({"action":"start","rootUserEntryId":"composer"}),
        )
        .unwrap();
        assert_eq!(out["ok"], true);
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.objective, "");
        assert_eq!(rec.phase, TaskPhase::Active);
        assert!(rec.enabled);
        assert_eq!(rec.current_run_id, None);
        assert_eq!(rec.rounds, 0);
        assert!(session.scheduler.queued().is_empty());

        let bound = bind_human_run(&session.session_manager, "s", "r9", 0, "修复登录测试").unwrap();
        let bound = bound.unwrap();
        assert_eq!(bound.rounds, 0);
        assert!(resolve_chat_goal(
            &session.session_manager,
            "s",
            "r9",
            crate::rpc::commands::persistent_objective::Proposal::Ready {
                objective: "修复登录测试".into()
            }
        )
        .unwrap());
        let bound = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(bound.objective, "修复登录测试");
        assert_eq!(bound.current_run_id.as_deref(), Some("r9"));
        assert_eq!(bound.rounds, 1);
    }

    #[tokio::test]
    async fn clarification_question_is_stored_and_cleared_when_human_answers() {
        let task = Task::new(
            "old".into(),
            "old goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        let (_dir, mut session) = session_fixture(task, "completed");
        let out = handle_control_with(
            &mut session,
            json!({"action":"start","rootUserEntryId":"composer"}),
            Some(GeneratedStart {
                clarification: Some("你想先修哪个模块？".into()),
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(out["task"]["objective"], "");
        assert_eq!(out["task"]["clarification"], "你想先修哪个模块？");
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.current_run_id, None);
        let entries = session
            .session_manager
            .load_unrepaired_entries("s")
            .unwrap();
        let question = entries
            .iter()
            .find(|entry| {
                entry
                    .meta
                    .as_ref()
                    .is_some_and(|meta| meta["persistentClarification"] == true)
            })
            .expect("clarification question entry");
        assert_eq!(question.role, "assistant");
        let content = serde_json::to_string(question.content.as_ref().unwrap()).unwrap();
        assert!(content.contains("你想先修哪个模块？"));

        let bound = bind_human_run(&session.session_manager, "s", "r2", 0, "桌面设置页").unwrap();
        let bound = bound.unwrap();
        assert!(bound.objective.is_empty());
        assert_eq!(bound.rounds, 0);
        use crate::rpc::commands::persistent_objective::Proposal;
        assert!(!resolve_chat_goal(
            &session.session_manager,
            "s",
            "r2",
            Proposal::Clarify {
                question: "哪个控件？".into()
            }
        )
        .unwrap());
        assert!(matches!(
            after_run(&mut session, "r2").unwrap(),
            AfterRun::Idle
        ));
        let waiting = load(&session.session_manager, "s").unwrap().unwrap();
        assert!(!waiting.pending_ticket);
        assert_eq!(waiting.rounds, 0);
        let count = session.messages.read().len();
        publish_settled_task(&session, &waiting).unwrap();
        assert_eq!(session.messages.read().len(), count);
        assert_eq!(
            session.messages.read().last().unwrap().display_text(),
            "哪个控件？"
        );
        bind_human_run(&session.session_manager, "s", "r3", 0, "第二个").unwrap();
        assert!(resolve_chat_goal(
            &session.session_manager,
            "s",
            "r3",
            Proposal::Ready {
                objective: "修复桌面设置页第二个控件".into()
            }
        )
        .unwrap());
        let bound = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(bound.objective, "修复桌面设置页第二个控件");
        assert_eq!(bound.clarification, None);
        assert_eq!(bound.clarification_context, None);
    }

    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn generated_objective_starts_and_keeps_the_original_request_receipt() {
        let mut task = Task::new(
            "old".into(),
            "old goal".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.phase = TaskPhase::Done;
        task.enabled = false;
        let (_dir, mut session) = session_fixture(task, "completed");
        let payload = json!({"action":"start","rootUserEntryId":"composer","requestId":"auto-1"});
        let out = handle_control_with(
            &mut session,
            payload.clone(),
            Some(GeneratedStart {
                objective: Some("修复失败的测试".into()),
                ..Default::default()
            }),
        )
        .unwrap();
        assert_eq!(out["task"]["objective"], "修复失败的测试");
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert!(rec.current_run_id.is_some());
        assert_eq!(rec.rounds, 1);

        let replay = replayed_control(&session.session_manager, "s", &payload)
            .unwrap()
            .expect("generated start keeps a receipt for the client payload");
        assert_eq!(replay, out);
    }

    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn empty_session_auto_start_arms_while_conversation_falls_back_to_last_goal() {
        let make_task = || {
            let mut task = Task::new(
                "old".into(),
                "old goal".into(),
                "u".into(),
                now_ms(),
                PersistentLimits::default(),
            );
            task.phase = TaskPhase::Done;
            task.enabled = false;
            task
        };
        let (_dir, session) = session_fixture(make_task(), "completed");
        let session = Arc::new(parking_lot::RwLock::new(session));
        let cmd: crate::rpc::RpcCommand = serde_json::from_value(serde_json::json!({
            "id":"p1","type":"persistent_control","message":serde_json::json!({"action":"start"}).to_string()
        }))
        .unwrap();
        let raw =
            crate::rpc::commands::run_control::handle_persistent_control(&session, &cmd, "p1");
        let response: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(response["success"], true);
        assert_eq!(response["data"]["task"]["objective"], "");
        assert_eq!(response["data"]["task"]["enabled"], true);

        let (_dir2, session2) = session_fixture(make_task(), "completed");
        session2
            .messages
            .write()
            .push(crate::types::AgentMessage::new_user(
                "user",
                json!("整理发布说明"),
            ));
        let session2 = Arc::new(parking_lot::RwLock::new(session2));
        let cmd2: crate::rpc::RpcCommand = serde_json::from_value(serde_json::json!({
            "id":"p2","type":"persistent_control","message":serde_json::json!({"action":"start"}).to_string()
        }))
        .unwrap();
        let raw =
            crate::rpc::commands::run_control::handle_persistent_control(&session2, &cmd2, "p2");
        let response: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(response["success"], true);
        assert_eq!(response["data"]["task"]["objective"], "整理发布说明");
        assert_eq!(response["data"]["task"]["rounds"], 1);
    }

    #[tokio::test]
    async fn control_receipts_replay_same_request_and_reject_reuse_or_wrong_targets() {
        let task = Task::new(
            "receipt-task".into(),
            "wire contract".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        let revision = task.revision;
        let (_dir, mut session) = session_fixture(task, "completed");
        let request = json!({
            "action": "off",
            "expectedRevision": revision,
            "requestId": "click-1",
            "taskId": "receipt-task"
        });
        let first = handle_control(&mut session, request.clone()).unwrap();
        let after_first = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(after_first.phase, TaskPhase::Paused);

        // A retry returns the original receipt even after a later mutation.
        let later = handle_control(
            &mut session,
            json!({"action": "resume", "expectedRevision": after_first.revision}),
        )
        .unwrap();
        assert_eq!(later["task"]["phase"], "active");
        let replay = handle_control(&mut session, request).unwrap();
        assert_eq!(replay, first);
        let after_replay = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(after_replay.phase, TaskPhase::Active);

        let reused = handle_control(
            &mut session,
            json!({"action": "pause", "expectedRevision": after_first.revision, "requestId": "click-1"}),
        );
        assert!(reused
            .unwrap_err()
            .to_string()
            .contains("different payload"));
        let wrong_task = handle_control(
            &mut session,
            json!({"action": "off", "taskId": "other-task"}),
        );
        assert!(wrong_task.unwrap_err().to_string().contains("task is not"));
        let wrong_run = handle_control(
            &mut session,
            json!({"action": "off", "targetRunId": "other-run"}),
        );
        assert!(wrong_run.unwrap_err().to_string().contains("run is not"));
    }

    #[tokio::test]
    async fn soft_credit_limit_can_be_set_and_cleared_through_control() {
        let task = Task::new(
            "soft".into(),
            "warning threshold".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        let (_dir, mut session) = session_fixture(task, "completed");
        let set = handle_control(
            &mut session,
            json!({"action":"setSoftLimit","softCreditLimitMicros":250000}),
        )
        .unwrap();
        assert_eq!(set["task"]["limits"]["softCreditLimitMicros"], 250000);
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.limits.soft_credit_limit_micros, Some(250000));
        let cleared = handle_control(
            &mut session,
            json!({"action":"setSoftLimit","softCreditLimitMicros":null}),
        )
        .unwrap();
        assert!(cleared["task"]["limits"]
            .get("softCreditLimitMicros")
            .is_none_or(Value::is_null));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.limits.soft_credit_limit_micros, None);
    }

    #[tokio::test]
    async fn rpc_get_and_versioned_control_use_camel_case_wire() {
        let task = Task::new(
            "rpc".into(),
            "wire contract".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        let revision = task.revision;
        let (_dir, session) = session_fixture(task, "completed");
        let session = Arc::new(parking_lot::RwLock::new(session));
        let raw = crate::rpc::commands::run_control::handle_persistent_get(&session, "req1");
        let response: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(response["success"], true);
        assert_eq!(response["data"]["enabled"], true);
        assert!(response["data"]["task"]["rootUserEntryId"].is_string());

        let cmd: crate::rpc::RpcCommand = serde_json::from_value(serde_json::json!({"id":"req2","type":"persistent_control","message":serde_json::json!({"action":"off","expectedRevision":revision}).to_string()})).unwrap();
        let raw =
            crate::rpc::commands::run_control::handle_persistent_control(&session, &cmd, "req2");
        let response: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(response["success"], true);
        assert_eq!(response["data"]["enabled"], false);
        assert_eq!(response["data"]["task"]["phase"], "paused");

        let stale: crate::rpc::RpcCommand = serde_json::from_value(serde_json::json!({"id":"req3","type":"persistent_control","message":serde_json::json!({"action":"resume","expectedRevision":revision}).to_string()})).unwrap();
        let raw =
            crate::rpc::commands::run_control::handle_persistent_control(&session, &stale, "req3");
        let response: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(response["success"], false);
        assert_eq!(response["error_code"], "conflict");
    }

    fn insert_run(session: &crate::rpc::ServerSession, run_id: &str, status: &str) {
        let store = session.session_manager.storage().unwrap();
        let sid = session.session_id.clone();
        let rid = run_id.to_owned();
        let status = status.to_owned();
        store
            .db
            .call(move |db| {
                let key = crate::session::identity::BoundIdentity::session(db, &sid)?;
                db.execute(
                    "INSERT OR REPLACE INTO runs(session_id,run_id,status) VALUES (?1,?2,?3)",
                    rusqlite::params![key, rid, status],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn host_round_settlement_detects_repeated_evidence_without_model_update() {
        let task = Task::new(
            "stagnant".into(),
            "keep checking same evidence".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        let (_dir, mut session) = session_fixture(task, "completed");
        for round in 1..=4 {
            let run_id = format!("r{round}");
            if round > 1 {
                insert_run(&session, &run_id, "completed");
            }
            bind_run(&session.session_manager, "s", &run_id, 0, true).unwrap();
            let outcome = after_run(&mut session, &run_id).unwrap();
            if round < 4 {
                assert!(matches!(outcome, AfterRun::Continue { .. }));
            } else {
                assert!(matches!(outcome, AfterRun::Idle));
            }
        }
        let task = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(task.phase, TaskPhase::Paused);
        assert_eq!(task.pause_reason.as_deref(), Some("no_progress"));
        assert_eq!(task.stagnation, 3);
    }

    #[test]
    fn human_replacement_resets_target_and_plain_continue_does_not() {
        let mut task = Task::new(
            "replace".into(),
            "old objective".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.progress = "old progress".into();
        task.spent_micros = 77;
        let old_generation = task.generation;
        let (_dir, session) = session_fixture(task, "completed");
        let bound = bind_human_run(&session.session_manager, "s", "r1", 77, "new objective")
            .unwrap()
            .unwrap();
        assert_eq!(bound.objective, "new objective");
        assert_eq!(bound.spent_micros, 77);
        assert_eq!(bound.generation, old_generation + 1);
        assert_eq!(bound.rounds, 1);
        assert!(bound.progress.is_empty());
        // Re-binding the same run is idempotent and does not consume a round.
        let again = bind_run(&session.session_manager, "s", "r1", 77, true)
            .unwrap()
            .unwrap();
        assert_eq!(again.rounds, 1);

        let task = Task::new(
            "plain".into(),
            "keep objective".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        let generation = task.generation;
        let (_dir2, session2) = session_fixture(task, "completed");
        let bound = bind_human_run(&session2.session_manager, "s", "r1", 0, "继续")
            .unwrap()
            .unwrap();
        assert_eq!(bound.objective, "keep objective");
        assert_eq!(bound.generation, generation);
    }

    #[test]
    fn preflight_reserves_settles_and_persists_cost_ledger() {
        let mut task = Task::new(
            "cost".into(),
            "cost ledger".into(),
            "u".into(),
            now_ms(),
            PersistentLimits {
                max_credits_micros: Some(100),
                ..PersistentLimits::default()
            },
        );
        task.current_run_id = Some("r1".into());
        let (_dir, session) = session_fixture(task, "running");
        preflight(&session.session_manager, "s", "r1", 0, 60).unwrap();
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!((rec.spent_micros, rec.reserved_micros), (0, 60));
        preflight(&session.session_manager, "s", "r1", 40, 50).unwrap();
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!((rec.spent_micros, rec.reserved_micros), (40, 50));
        let err = preflight(&session.session_manager, "s", "r1", 40, 70).unwrap_err();
        assert!(err.to_string().contains("credit limit"));
        let rec = read_record(&session.session_manager, "s")
            .unwrap()
            .unwrap()
            .task;
        assert_eq!(rec.phase, TaskPhase::Paused);
        assert_eq!(rec.pause_reason.as_deref(), Some("credit_limit"));
        assert_eq!(rec.reserved_micros, 0);
        let ledger = ledger_snapshot(&session.session_manager, "s").unwrap();
        let rows = ledger.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r["state"] == "settled"));
        let charged: u64 = rows
            .iter()
            .map(|r| r["chargedMicros"].as_u64().unwrap_or(0))
            .sum();
        assert_eq!(charged, 40);
    }

    #[test]
    fn terminal_commit_is_atomic_and_replay_uses_one_ticket() {
        let mut task = Task::new(
            "atomic".into(),
            "finish exactly once".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.rounds = 1;
        let (_dir, mut session) = session_fixture(task, "running");
        let write = prepare_terminal(
            &session.session_manager,
            "s",
            &session.cwd,
            "r1",
            "completed",
            250_000,
        )
        .unwrap()
        .unwrap();
        let ticket_id = write.ticket.as_ref().unwrap().ticket_id.clone();
        assert!(ticket_id.starts_with("persistent-atomic-"));
        // Before the terminal transaction the task is still active and has no ticket.
        let before = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(before.task.current_run_id.as_deref(), Some("r1"));
        assert!(!before.task.pending_ticket);
        assert!(read_ticket(&session.session_manager, "s", &ticket_id)
            .unwrap()
            .is_none());

        let terminal = crate::session::SessionEntry::run_terminal(
            "r1",
            crate::session::RUN_STATE_COMPLETED,
            1,
            1,
            None,
        );
        session
            .session_manager
            .storage()
            .unwrap()
            .commit_terminal_entries_with_persistent(
                "s",
                vec![serde_json::to_value(&terminal).unwrap()],
                Some(write.clone()),
            )
            .unwrap();
        assert_eq!(
            run_status(&session.session_manager, "s", "r1").unwrap(),
            "completed"
        );
        let after = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(after.task.current_run_id, None);
        assert!(after.task.pending_ticket);
        assert_eq!(after.task.ticket_id.as_deref(), Some(ticket_id.as_str()));
        assert_eq!(after.task.spent_micros, 250_000);
        assert_eq!(after.task.reserved_micros, 0);
        assert!(read_ticket(&session.session_manager, "s", &ticket_id)
            .unwrap()
            .is_some());
        let ledger = ledger_snapshot(&session.session_manager, "s").unwrap();
        assert_eq!(ledger[0]["state"], "settled");
        assert_eq!(ledger[0]["chargedMicros"], 250_000);

        // A crash/retry after the commit replays the same ticket and does not
        // create a second continuation or add a second round.
        assert!(prepare_terminal(
            &session.session_manager,
            "s",
            &session.cwd,
            "r1",
            "completed",
            250_000
        )
        .unwrap()
        .is_none());
        let first = match after_run(&mut session, "r1").unwrap() {
            AfterRun::Continue {
                prompt,
                ticket_id: id,
            } => (prompt, id),
            _ => panic!("expected committed ticket"),
        };
        let second = match after_run(&mut session, "r1").unwrap() {
            AfterRun::Continue {
                prompt,
                ticket_id: id,
            } => (prompt, id),
            _ => panic!("expected replayed ticket"),
        };
        assert_eq!(first.1, ticket_id);
        assert_eq!(first, second);
        let bound = bind_run(&session.session_manager, "s", "r2", 250_000, true)
            .unwrap()
            .unwrap();
        assert_eq!(bound.rounds, 2);
        assert!(!bound.pending_ticket);
        assert!(read_ticket(&session.session_manager, "s", &ticket_id)
            .unwrap()
            .is_none());
        let again = bind_run(&session.session_manager, "s", "r2", 250_000, true)
            .unwrap()
            .unwrap();
        assert_eq!(again.rounds, 2);
    }

    #[test]
    fn failed_terminal_transaction_rolls_back_ticket_and_cost() {
        let mut task = Task::new(
            "rollback".into(),
            "keep task until terminal commit".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.rounds = 1;
        let (_dir, session) = session_fixture(task, "running");
        let write = prepare_terminal(
            &session.session_manager,
            "s",
            &session.cwd,
            "r1",
            "completed",
            250_000,
        )
        .unwrap()
        .unwrap();
        let ticket_id = write.ticket.as_ref().unwrap().ticket_id.clone();
        // A malformed terminal entry aborts the same transaction before the
        // persistent half is visible; no ticket or budget change leaks out.
        let bad = serde_json::json!({
            "id":"bad-terminal",
            "type":"run_terminal",
            "timestamp":"2026-10-26T00:00:00Z",
            "content":{}
        });
        assert!(session
            .session_manager
            .storage()
            .unwrap()
            .commit_terminal_entries_with_persistent("s", vec![bad], Some(write))
            .is_err());
        let rec = read_record(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(rec.task.current_run_id.as_deref(), Some("r1"));
        assert!(!rec.task.pending_ticket);
        assert_eq!(rec.task.spent_micros, 0);
        assert!(read_ticket(&session.session_manager, "s", &ticket_id)
            .unwrap()
            .is_none());
        assert_eq!(
            run_status(&session.session_manager, "s", "r1").unwrap(),
            "running"
        );
    }
    fn running_task() -> Task {
        let mut task = Task::new(
            "t".into(),
            "old".into(),
            "u".into(),
            now_ms(),
            PersistentLimits::default(),
        );
        task.current_run_id = Some("r1".into());
        task.rounds = 1;
        task
    }

    #[test]
    fn different_tool_results_reset_stagnation() {
        let (_dir, session) = session_fixture(running_task(), "completed");
        let manager = &session.session_manager;
        manager.storage().unwrap().db.call(|db| {
            for (i, result) in [(1,"failed"), (2,"passed")] {
                db.execute("INSERT INTO entries(session_id,position,entry_id,entry_type,run_id,metadata_json) VALUES ('s',?1,?2,'message',?2,'{}')",rusqlite::params![i,format!("r{i}")])?;
                db.execute("INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,text,metadata_json) VALUES ('s',?1,0,'tool_result',?2,'{}')",rusqlite::params![i,result])?;
            }
            Ok(())
        }).unwrap();
        let fingerprint =
            |run| host_round_fingerprint(manager, "s", run, &session.cwd, &[]).unwrap();
        assert_ne!(fingerprint("r1"), fingerprint("r2"));
    }

    #[test]
    fn cost_changes_do_not_block_user_controls() {
        for action in ["pause", "stop", "off"] {
            let task = running_task();
            let rev = task.revision;
            let (_dir, mut session) = session_fixture(task, "running");
            preflight(&session.session_manager, "s", "r1", 10, 60).unwrap();
            let out = handle_control(
                &mut session,
                json!({"action":action,"expectedRevision":rev}),
            )
            .unwrap();
            assert_ne!(out["task"]["phase"], "active");
            assert_eq!(out["task"]["spentMicros"], 10);
        }
    }

    #[test]
    fn stop_wins_over_prepared_terminal_and_stale_tool() {
        let (_dir, mut session) = session_fixture(running_task(), "completed");
        let mut stale = read_record(&session.session_manager, "s").unwrap().unwrap();
        let write = prepare_terminal(
            &session.session_manager,
            "s",
            &session.cwd,
            "r1",
            "completed",
            55,
        )
        .unwrap()
        .unwrap();
        handle_control(&mut session, json!({"action":"stop"})).unwrap();
        commit_planned_fallback(&session.session_manager, "s", &write).unwrap();
        let saved = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(saved.phase, TaskPhase::Stopped);
        assert_eq!(saved.spent_micros, 55);
        assert!(saved.current_run_id.is_none());
        assert!(!saved.pending_ticket);
        assert!(read_ticket(
            &session.session_manager,
            "s",
            &write.ticket.unwrap().ticket_id
        )
        .unwrap()
        .is_none());
        stale.task.progress = "late".into();
        assert!(write_record(&session.session_manager, "s", &stale).is_err());
    }

    #[test]
    fn restart_invalidates_finish_and_reconciles_open_cost_once() {
        let mut task = running_task();
        task.finish_pending = true;
        task.finish_summary = Some("stale".into());
        let (_dir, session) = session_fixture(task, "running");
        let m = &session.session_manager;
        preflight(m, "s", "r1", 10, 60).unwrap();
        let mut rec = read_record(m, "s").unwrap().unwrap();
        rec.owner_boot = "old".into();
        write_record(m, "s", &rec).unwrap();
        for _ in 0..2 {
            let t = load(m, "s").unwrap().unwrap();
            assert_eq!(t.phase, TaskPhase::Paused);
            assert!(!t.finish_pending && t.finish_summary.is_none());
            assert_eq!(t.reserved_micros, 0);
            assert_eq!(t.spent_micros, 10);
            assert_eq!(t.unconfirmed_micros, 60);
            assert_eq!(t.committed_micros(), 70);
            assert!(ledger_snapshot(m, "s")
                .unwrap()
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["state"] != "reserved"));
        }
    }

    #[tokio::test]
    async fn exhausted_rounds_block_all_idle_admission() {
        for action in ["resume", "continueExisting", "start", "rebind"] {
            let mut task = running_task();
            task.current_run_id = None;
            task.limits.max_rounds = 1;
            task.apply(
                Control::Pause {
                    reason: "round_limit".into(),
                },
                now_ms(),
            )
            .unwrap();
            let (_dir, mut session) = session_fixture(task, "completed");
            let _ = handle_control(
                &mut session,
                json!({"action":action,"objective":"old","rootUserEntryId":"u"}),
            );
            let t = load(&session.session_manager, "s").unwrap().unwrap();
            assert_eq!(t.phase, TaskPhase::Paused, "{action}");
            assert_eq!(t.rounds, 1);
            assert!(session.runtime.snapshot().is_none());
        }
    }

    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn queue_binds_only_the_activated_edited_prompt() {
        let mut task = running_task();
        task.current_run_id = None;
        task.verification = Some("old check".into());
        let (_dir, mut session) = session_fixture(task, "completed");
        session
            .compaction_in_progress
            .store(true, std::sync::atomic::Ordering::Release);
        let ack = session
            .enqueue_prompt(
                "new",
                &[],
                &[],
                None,
                "first",
                crate::runtime::BusyPolicy::EnqueueIfBusy,
            )
            .unwrap();
        session.edit_queued_run(&ack.run_id, "edited").unwrap();
        let before = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(before.objective, "old");
        assert_eq!(before.rounds, 1);
        session
            .compaction_in_progress
            .store(false, std::sync::atomic::Ordering::Release);
        session.on_compaction_finished();
        let bound = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(bound.current_run_id.as_deref(), Some(ack.run_id.as_str()));
        assert_eq!(bound.objective, "edited");
        assert!(bound.verification.is_none());
        assert_eq!(bound.rounds, 2);
    }

    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn start_receipt_allows_immediate_stop() {
        let mut task = running_task();
        task.apply(Control::Stop, now_ms()).unwrap();
        let (_dir, mut session) = session_fixture(task, "completed");
        let out = handle_control(&mut session, json!({"action":"start","objective":"go"})).unwrap();
        assert_eq!(out["task"]["rounds"], 1);
        handle_control(
            &mut session,
            json!({"action":"stop","expectedRevision":out["task"]["revision"]}),
        )
        .unwrap();
    }
    #[test]
    fn hard_limit_refuses_unpriced_requests() {
        let mut task = running_task();
        task.limits.max_credits_micros = Some(100);
        let (_dir, session) = session_fixture(task, "running");
        assert!(preflight(&session.session_manager, "s", "r1", 0, 0).is_err());
        let t = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(t.pause_reason.as_deref(), Some("price_unknown"));
    }

    #[test]
    fn stop_targets_same_generation_across_progress_only() {
        let task = running_task();
        let rev = task.revision;
        let (_dir, mut session) = session_fixture(task, "running");
        apply_record(
            &session.session_manager,
            "s",
            Control::UpdateProgress {
                summary: "progress".into(),
                evidence_refs: vec![],
                artifact_fingerprint: None,
            },
        )
        .unwrap();
        let stop = json!({"action":"stop","expectedRevision":rev});
        handle_control(&mut session, stop.clone()).unwrap();
        assert_eq!(
            load(&session.session_manager, "s").unwrap().unwrap().phase,
            TaskPhase::Stopped
        );
        apply_record(
            &session.session_manager,
            "s",
            Control::Start {
                objective: "another".into(),
                root_user_entry_id: "u".into(),
            },
        )
        .unwrap();
        assert!(handle_control(&mut session, stop).is_err());
    }

    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn revoked_queued_continuation_cannot_start_after_resume() {
        let mut task = running_task();
        task.current_run_id = None;
        let (_dir, mut session) = session_fixture(task, "completed");
        session
            .compaction_in_progress
            .store(true, std::sync::atomic::Ordering::Release);
        session
            .enqueue_persistent_continuation("old", None)
            .unwrap();
        handle_control(&mut session, json!({"action":"off"})).unwrap();
        handle_control(&mut session, json!({"action":"resume"})).unwrap();
        session
            .compaction_in_progress
            .store(false, std::sync::atomic::Ordering::Release);
        session.on_compaction_finished();
        let t = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(t.rounds, 2);
        assert!(t.current_run_id.is_some());
        assert_eq!(session.scheduler.queued().len(), 0);
    }

    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn replay_does_not_bind_human_prompt_twice() {
        let mut task = running_task();
        task.current_run_id = None;
        let (_dir, mut session) = session_fixture(task, "completed");
        let mut send = || {
            session
                .enqueue_prompt(
                    "new",
                    &[],
                    &[],
                    None,
                    "same",
                    crate::runtime::BusyPolicy::EnqueueIfBusy,
                )
                .unwrap()
        };
        let first = send();
        let second = send();
        assert_eq!(first.run_id, second.run_id);
        assert_eq!(
            second.accepted_state,
            crate::runtime::RunAcceptedState::Existing
        );
        let t = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(t.rounds, 2);
        assert_eq!(t.current_run_id.as_deref(), Some(first.run_id.as_str()));
    }

    #[test]
    fn wait_expiring_during_commit_is_still_scheduled() {
        let mut task = running_task();
        task.phase = TaskPhase::Waiting;
        task.current_run_id = None;
        task.wake_at_ms = Some(now_ms() - 1);
        let (_dir, mut session) = session_fixture(task, "completed");
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Wait { .. }
        ));
        assert!(claim_wake(&mut session, None).unwrap().is_some());
        assert!(claim_wake(&mut session, None).unwrap().is_none());
    }
    #[tokio::test]
    #[ignore = "Persistent Mode is shelved: automatic activation is gated off in session_prompt"]
    async fn failed_prompt_persistence_releases_persistent_binding() {
        let mut task = running_task();
        task.current_run_id = None;
        let (_dir, mut session) = session_fixture(task, "completed");
        session.session_manager.test_execute("CREATE TRIGGER fail_entries BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'injected write failure'); END;");
        let result = session.enqueue_prompt(
            "new",
            &[],
            &[],
            None,
            "persist-fail",
            crate::runtime::BusyPolicy::EnqueueIfBusy,
        );
        assert!(result.is_err());
        let t = load(&session.session_manager, "s").unwrap().unwrap();
        assert!(t.current_run_id.is_none());
        assert_eq!(t.phase, TaskPhase::Paused);
        assert_eq!(t.rounds, 1);
    }

    #[test]
    fn progress_wording_does_not_count_as_tool_evidence() {
        let (_dir, session) = session_fixture(running_task(), "completed");
        let m = &session.session_manager;
        m.test_execute("INSERT INTO entries(session_id,position,entry_id,entry_type,run_id,metadata_json) VALUES ('s',1,'e1','message','r1','{}');
        INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,tool_name,tool_call_id,arguments_json,metadata_json) VALUES ('s',1,0,'tool_call','persistent_update','a','{}','{}');
        INSERT INTO message_blocks(session_id,entry_position,ordinal,kind,tool_call_id,text,metadata_json) VALUES ('s',1,1,'tool_result','a','new words','{}');");
        let fp = |run| host_round_fingerprint(m, "s", run, &session.cwd, &[]).unwrap();
        assert_eq!(fp("r1"), fp("r2"));
    }

    #[test]
    fn evidence_lookup_failure_is_not_a_stagnant_round() {
        let mut t = running_task();
        t.stagnation = 2;
        t.last_round_fingerprint = Some("previous".into());
        let (_dir, mut session) = session_fixture(t, "completed");
        session
            .session_manager
            .test_execute("DROP VIEW resolved_message_blocks");
        assert!(matches!(
            after_run(&mut session, "r1").unwrap(),
            AfterRun::Continue { .. }
        ));
        let t = load(&session.session_manager, "s").unwrap().unwrap();
        assert_eq!(t.stagnation, 2);
        assert_eq!(t.last_round_fingerprint.as_deref(), Some("previous"));
    }
}
