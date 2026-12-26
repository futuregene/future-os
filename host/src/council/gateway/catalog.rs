//! A presence batch is a wire limit, not the size of the Council inbox.
use super::{
    catalog, client, execute, project, AgentClient, Result, Source, Summary, STALE, UNAVAILABLE,
};
use future_agent::rpc::council::ANSWER_V1;
use future_rpc::{decode, proto::RpcCommand};
use futures::{stream, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) const BATCH: usize = future_rpc::session_deletion::MAX_DELETE_SESSIONS;
const CLASS_PAGE: usize = 2 * BATCH;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Presence {
    database_id: String,
    restore_generation: String,
    sessions: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    session_id: String,
    status: String,
    revision: Option<i64>,
}

// The normal bridge discards the optional per-session revision. Require the
// exact response set here too. Older peers can supply read-only summaries,
// but absence of a revision can never mint an actionable question or prompt.
pub(super) async fn presence(
    agent: &mut AgentClient,
    ids: &[String],
) -> Result<HashMap<String, Source>> {
    let mut present = HashMap::new();
    let mut authority = None;
    for batch in ids.chunks(BATCH) {
        let response = execute(
            agent,
            RpcCommand {
                r#type: "get_session_presence".into(),
                mode: ANSWER_V1.into(),
                session_ids: batch.to_vec(),
                ..Default::default()
            },
        )
        .await?;
        let data: Presence =
            serde_json::from_value(decode::response_data(&response)).map_err(|_| UNAVAILABLE)?;
        let current = (data.database_id, data.restore_generation);
        if current.0.is_empty()
            || current.1.is_empty()
            || authority.as_ref().is_some_and(|a| a != &current)
        {
            return Err(STALE.into());
        }
        let mut pending: HashSet<_> = batch.iter().map(String::as_str).collect();
        for row in data.sessions {
            if !pending.remove(row.session_id.as_str()) {
                return Err(UNAVAILABLE.into());
            }
            match row.status.as_str() {
                "present" => {
                    present.insert(
                        row.session_id,
                        Source {
                            database: current.0.clone(),
                            generation: current.1.clone(),
                            revision: row.revision,
                        },
                    );
                }
                "missing" | "deleted" | "import_failed" => (),
                _ => return Err(UNAVAILABLE.into()),
            }
        }
        if !pending.is_empty() {
            return Err(UNAVAILABLE.into());
        }
        authority = Some(current);
    }
    Ok(present)
}

// Independent budgets prevent even a very busy host from starving old
// project decisions. Caller order prioritizes a focused project/session.
pub(super) fn select(mut rows: Vec<Summary>, tracked: &[String], page: usize) -> Vec<Summary> {
    let mut rank = HashMap::new();
    for (i, id) in tracked.iter().enumerate() {
        rank.entry(id.as_str()).or_insert(i);
    }
    rows.sort_by_key(|r| {
        (
            rank.get(r.id.as_str()).copied().unwrap_or(usize::MAX),
            !r.is_streaming,
            std::cmp::Reverse(r.updated_at_ms),
        )
    });
    let mut counts = [0_usize; 3];
    rows.retain(|r| {
        // A tracked run is still active even if its project has more than
        // a page of older tracked sessions ahead of it.
        let class = if r.is_streaming {
            1
        } else if rank.contains_key(r.id.as_str()) {
            0
        } else {
            2
        };
        let size = if class == 2 { BATCH } else { CLASS_PAGE };
        let index = counts[class];
        counts[class] += 1;
        index / size == page
    });
    rows
}

pub(crate) async fn sessions_page(tracked: &[String], page: usize) -> Result<Vec<Value>> {
    Ok(discover(tracked, page).await?.0)
}

pub(crate) async fn discover(tracked: &[String], page: usize) -> Result<(Vec<Value>, bool)> {
    let mut agent = client().await?;
    let catalog = catalog(&mut agent).await?;
    let total = catalog.len();
    let rows = select(catalog, tracked, page);
    let mut partial = rows.len() < total;
    let ids = rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    let sources = presence(&mut agent, &ids).await?;
    partial |= sources.len() != ids.len();
    let mut reads = stream::iter(rows.into_iter().filter_map(|row| {
        let source = sources.get(&row.id)?;
        Some(project(agent.clone(), source, row))
    }))
    .buffered(4);
    let mut sessions = Vec::new();
    let mut failure = None;
    while let Some(result) = reads.next().await {
        match result {
            Ok(Some(session)) => sessions.push(session),
            Ok(None) => (),
            // A single corrupt or unavailable session must not take the
            // entire inbox down, nor may we publish it without verification.
            Err(e) => failure = Some(e),
        }
    }
    if sessions.is_empty() {
        if let Some(error) = failure {
            return Err(error);
        }
    }
    partial |= failure.is_some() || sessions.iter().any(|s| s["status"] == "unknown");
    Ok((sessions, partial))
}
