//! A presence batch is a wire limit, not the size of the Council inbox.
use super::{
    badge::{
        inbox::{pending, Inbox},
        ROW_LIMIT,
    },
    catalog, client, execute, project, AgentClient, Result, Source, Summary, STALE, UNAVAILABLE,
};
use future_agent::rpc::council::ANSWER_V1;
use future_rpc::{decode, proto::RpcCommand};
use futures::{stream, StreamExt};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::time::{timeout, timeout_at, Instant};

#[cfg(test)]
mod tests;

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
fn select(
    mut rows: Vec<Summary>,
    tracked: &[String],
    page: usize,
    extras: &mut HashSet<String>,
) -> (Vec<Summary>, bool) {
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
    let mut more = false;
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
        more |= index / size > page;
        if index / size == page {
            extras.remove(&r.id);
            true
        } else {
            extras.contains(&r.id)
        }
    });
    (rows, more)
}

// Direct mutation preflights and explicit paging must not absorb unrelated
// pending rows or spend any of the inbox's rolling discovery budget.
pub(crate) async fn sessions_page(tracked: &[String], page: usize) -> Result<Vec<Value>> {
    Ok(project_page(tracked, page, None).await?.0)
}

#[cfg(test)]
pub(crate) async fn discover(tracked: &[String], page: usize) -> Result<(Vec<Value>, bool)> {
    let inbox = Inbox::default();
    let (rows, read_incomplete, _) = project_page(tracked, page, Some(&inbox)).await?;
    Ok((rows, read_incomplete))
}

pub(super) async fn project_page(
    tracked: &[String],
    page: usize,
    inbox: Option<&Inbox>,
) -> Result<(Vec<Value>, bool, bool)> {
    // The foreground snapshot has an outer 14 s budget. Direct mutation
    // preflights (no inbox) retain their caller's all-or-timeout behaviour.
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut agent = client().await?;
    let catalog = catalog(&mut agent).await?;
    let plan = inbox
        .filter(|_| page == 0)
        .map(|inbox| (inbox, inbox.plan(&catalog, false)));
    let mut extras = plan
        .as_ref()
        .map(|(_, plan)| plan.ids.clone())
        .unwrap_or_default();
    // A streaming child may have a dormant parent far outside the recent
    // page. Load only the corresponding ancestors through the same presence,
    // visibility and state checks. A parent link alone grants no access.
    let mut ancestors = HashSet::new();
    if plan.is_some() {
        let parents = catalog
            .iter()
            .filter_map(|s| Some((s.id.as_str(), s.parent_session_id.as_deref()?)))
            .collect::<HashMap<_, _>>();
        for row in catalog.iter().filter(|s| s.is_streaming).take(CLASS_PAGE) {
            let mut id = row.id.as_str();
            while let Some(&parent) = parents.get(id) {
                if ancestors.len() == CLASS_PAGE || !ancestors.insert(parent.to_owned()) {
                    break;
                }
                id = parent;
            }
        }
        extras.extend(ancestors.iter().cloned());
    }
    let (rows, more) = select(catalog, tracked, page, &mut extras);
    let ids = rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    let sources = presence(&mut agent, &ids).await?;
    // Only failures in the requested batch count here. Off-page rows and
    // deliberately hidden sessions (e.g. archived threads) are not failures.
    let missing = sources.len() != ids.len();
    let order = match &plan {
        Some((inbox, plan)) => inbox.execution(plan, rows),
        None => rows.into_iter().enumerate().collect(),
    };
    let mut checked: Vec<_> = ids
        .into_iter()
        .filter(|id| !sources.contains_key(id))
        .collect();
    let mut started = Vec::new();
    let mut reads = stream::iter(order.into_iter().filter_map(|(position, row)| {
        let source = sources.get(&row.id)?;
        let id = row.id.clone();
        started.push(id.clone());
        let read = project(agent.clone(), source, row);
        Some(async move {
            let result = if inbox.is_some() {
                timeout(ROW_LIMIT, read)
                    .await
                    .unwrap_or_else(|_| Err(UNAVAILABLE.into()))
            } else {
                read.await
            };
            (position, id, result)
        })
    }))
    .buffer_unordered(4);
    let mut completed = Vec::new();
    let mut failure = None;
    loop {
        let next = if inbox.is_some() {
            if Instant::now() >= deadline {
                failure = Some(UNAVAILABLE.into());
                break;
            }
            match timeout_at(deadline, reads.next()).await {
                Ok(next) => next,
                Err(_) => {
                    failure = Some(UNAVAILABLE.into());
                    break;
                }
            }
        } else {
            reads.next().await
        };
        let Some((position, id, result)) = next else {
            break;
        };
        match result {
            Ok(Some(session)) => {
                if session["status"] != "unknown" {
                    checked.push(id);
                }
                completed.push((position, session));
            }
            Ok(None) => checked.push(id),
            // A single corrupt or unavailable session must not take the
            // entire inbox down, nor may we publish it without verification.
            Err(e) => failure = Some(e),
        }
    }
    drop(reads);
    if let Some((inbox, plan)) = &plan {
        inbox.attempted(plan, &started);
    }
    completed.sort_unstable_by_key(|(position, _)| *position);
    let mut sessions: Vec<_> = completed.into_iter().map(|(_, row)| row).collect();
    if sessions.is_empty() {
        if let Some(error) = failure {
            return Err(error);
        }
    }
    let read_incomplete =
        missing || failure.is_some() || sessions.iter().any(|s| s["status"] == "unknown");
    if let Some((inbox, plan)) = plan {
        let waiting = sessions
            .iter()
            .filter(|s| pending(s))
            .filter_map(|s| s["id"].as_str().map(str::to_owned))
            .collect::<HashSet<_>>();
        inbox.record(&plan, &checked, &waiting);
        sessions.retain(|row| {
            row["id"].as_str().is_some_and(|id| {
                !extras.contains(id) || waiting.contains(id) || ancestors.contains(id)
            })
        });
    }
    Ok((sessions, read_incomplete, more))
}
