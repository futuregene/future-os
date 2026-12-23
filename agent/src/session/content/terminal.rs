//! Terminal transcript and replay visibility share one SQLite transaction.
//! This is called only for an explicit run commit, never for history import,
//! fork or reset. No historical scan or completion-time body work is involved.
use super::stream::{append_boundary, StreamIdentity};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::{json, Value};

pub(crate) fn publish(tx: &Transaction<'_>, session: &str, entry: &Value) -> Result<()> {
    let content = &entry["content"];
    let run = content["run_id"]
        .as_str()
        .context("terminal run identity missing")?;
    let stored_session = crate::session::identity::session_key(tx, session)?;
    let stored_run = crate::session::identity::BoundIdentity::run(tx, session, run)?;
    let (epoch, sequence): (i64, i64) = tx.query_row(
        "SELECT coalesce(epoch,0),coalesce(run_sequence,-1) FROM runs WHERE session_id=?1 AND run_id=?2",
        params![stored_session,stored_run], |row| Ok((row.get(0)?,row.get(1)?)),
    )?;
    let stored_entry = crate::session::identity::BoundIdentity::entry(
        tx,
        session,
        entry["id"]
            .as_str()
            .context("terminal entry identity missing")?,
    )?;
    let prior: Option<(i64, String)> = tx.query_row(
        "SELECT c.id,c.event_type FROM stream_runs r JOIN stream_changes c ON c.stream_id=r.id WHERE r.session_id=?1 AND r.run_id=?2 AND r.epoch=?3 AND NOT EXISTS(SELECT 1 FROM retired_streams d WHERE d.stream_id=r.id) ORDER BY c.last_cursor DESC LIMIT 1",
        params![stored_session,stored_run,epoch], |row| Ok((row.get(0)?,row.get(1)?)),
    ).optional()?;
    if let Some((change, kind)) = prior.filter(|(_, kind)| kind == "agent_end") {
        let previous = super::compact::read_ids(tx, &[change])?
            .pop()
            .context("terminal change missing")?
            .metadata;
        ensure!(
            previous["terminal_entry_id"] == entry["id"],
            "run already has a different terminal boundary ({kind})"
        );
        return Ok(());
    }
    let state = content["state"]
        .as_str()
        .context("terminal state missing")?;
    let mut data = json!({
        "type":"agent_end", "state":state,
        "usage":{"output_tokens":content["run_tokens"].as_i64().unwrap_or(0)},
        "duration_ms":content["run_duration_ms"].as_i64().unwrap_or(0),
    });
    if let Some(tokens) = content["reasoning_tokens"].as_i64() {
        data["usage"]["reasoning_tokens"] = tokens.into();
    }
    for field in ["error", "truncation", "interruption_cause"] {
        if let Some(value) = content.get(field) {
            data[field] = value.clone();
        }
    }
    // The run's reply closed by offering the reader a choice. Clients that list
    // conversations read it to badge "this one is waiting on your answer"; it is
    // carried on the terminal event so the desktop's run row learns it at the
    // same moment it learns the run finished. Absent (rather than `false`) when
    // there is no card, which is what every producer before this field meant.
    if content["offers_choice"].as_bool() == Some(true) {
        data["offers_choice"] = json!(true);
    }
    if state == crate::session::RUN_STATE_INCOMPLETE
        || state == crate::session::RUN_STATE_INTERRUPTED_BY_RESTART
    {
        data["reason"] = json!("incomplete");
    } else if state == crate::session::RUN_STATE_CANCELLED {
        data["reason"] = json!("cancelled");
    }
    let cursor = append_boundary(
        tx,
        &StreamIdentity {
            session_id: session.into(),
            run_id: run.into(),
            epoch,
        },
        "agent_end",
        json!({"timestamp":entry["timestamp"],"run_sequence":sequence,"terminal_entry_id":entry["id"],"data":data}),
    )?;
    // The entry owns the same immutable field. Publish another scoped range
    // link, never copy/read its body on this transaction's writer thread.
    for name in ["error", "truncation", "interruption_cause"] {
        let field = format!("/content/{name}");
        let range: Option<(i64,i64,i64,String)> = tx.query_row(
            "SELECT content_id,byte_offset,byte_length,encoding FROM content_references WHERE session_id=?1 AND owner_kind='entry' AND owner_id=?2 AND field=?3",
            params![stored_session,stored_entry,field], |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
        ).optional()?;
        if let Some((body, offset, length, encoding)) = range {
            let linked = tx.execute("INSERT INTO stream_change_content(change_id,field,encoding,content_id,byte_offset,byte_length)
                SELECT c.id,?5,?6,?7,?8,?9 FROM stream_runs r JOIN stream_changes c ON c.stream_id=r.id
                WHERE r.session_id=?1 AND r.run_id=?2 AND r.epoch=?3 AND c.last_cursor=?4",
                params![stored_session,stored_run,epoch,cursor,format!("/data/{name}"),encoding,body,offset,length])?;
            ensure!(linked == 1, "terminal field has no published change");
        }
    }
    Ok(())
}
