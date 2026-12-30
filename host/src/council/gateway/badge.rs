//! Build a privacy-minimal hint for the rail, never an answer capability.
//! Status must stay cheap (it is also the login/enablement probe). The host
//! monitor and Today share per-login pending hints, not a fixed page of chats.
pub(super) mod inbox;
use super::{catalog, client, identity, project_with_template, Result};
use crate::council::{attention, binding, database, field, items, now, page_epoch, Account};
use futures::{stream, StreamExt};
pub(in crate::council) use inbox::Inbox;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::time::{timeout, timeout_at, Instant as Clock};

pub(super) const ROW_LIMIT: Duration = Duration::from_secs(3);

#[cfg(test)]
mod tests;

struct Hint {
    scope: String,
    epoch: String,
    observed: Instant,
    keys: Vec<String>,
}

static LATEST: Mutex<Option<Hint>> = Mutex::new(None);

// Bound a negative result to the exact Agent storage revision. Never cache a
// positive across monitor ticks: e.g. an archive can happen outside the Agent.
#[derive(Default)]
pub(in crate::council) struct Index {
    scope: String,
    quiet: HashMap<String, String>,
}

pub(in crate::council) fn publish(
    scope: &str,
    epoch: String,
    observed: Instant,
    keys: Vec<String>,
) {
    let mut last = LATEST.lock().unwrap_or_else(|e| e.into_inner());
    if last.as_ref().is_none_or(|old| old.observed <= observed) {
        *last = Some(Hint {
            scope: scope.to_owned(),
            epoch,
            observed,
            keys,
        });
    }
}

pub(in crate::council) fn read(db: &Connection, scope: &str) -> Result<Option<Vec<String>>> {
    let epoch = page_epoch(db)?;
    let last = LATEST.lock().unwrap_or_else(|e| e.into_inner());
    Ok(last
        .as_ref()
        .filter(|hint| {
            hint.scope == scope
                && hint.epoch == epoch
                && hint.observed.elapsed() < Duration::from_secs(120)
        })
        .map(|hint| hint.keys.clone()))
}

pub(in crate::council) async fn discover(
    who: &Account,
    tracked: &[String],
    page: usize,
) -> Result<(Vec<Value>, bool, bool)> {
    let observed = Instant::now();
    // Leave room to invalidate even when the catalogue or presence RPC hangs.
    let result = timeout(
        Duration::from_secs(13),
        Box::pin(catalog::project_page(tracked, page, Some(&who.inbox))),
    )
    .await
    .unwrap_or_else(|_| Err(super::UNAVAILABLE.into()));
    if result.is_err() {
        invalidate(who, observed);
    }
    result
}

// Invalidate an unavailable reading without overwriting a newer concurrent
// snapshot. An empty epoch cannot match a live ledger token.
fn invalidate(who: &Account, observed: Instant) {
    publish(&who.scope, String::new(), observed, Vec::new());
}

// A question's answer token changes on a settings edit or Agent restart. The
// notification identity is instead the actual run on the account's computer.
fn brief_key(scope: &str, row: &Value) -> Result<Option<String>> {
    if row["status"] != "waiting" || !row["question"].is_object() {
        return Ok(None);
    }
    let Some(run) = row["runId"].as_str().filter(|run| super::key_ok(run)) else {
        return Ok(None);
    };
    Ok(Some(identity("brief", &[scope, field(row, "id")?, run])))
}

pub(in crate::council) fn attach_keys(scope: &str, sessions: &mut [Value]) {
    for row in sessions {
        if let Some(object) = row.as_object_mut() {
            object.remove("briefKey");
        }
        if let Ok(Some(key)) = brief_key(scope, row) {
            row["briefKey"] = key.into();
        }
    }
}

pub(in crate::council) fn keys(
    scope: &str,
    sessions: &[Value],
    attention: &Value,
) -> Result<Vec<String>> {
    let later: HashSet<_> = items(attention, "attention")?
        .iter()
        .filter(|row| row["untilMs"].as_i64().is_some_and(|until| until > 0))
        .map(|row| (&row["sessionId"], &row["questionId"]))
        .collect();
    let mut keys = Vec::new();
    for row in sessions {
        if !later.contains(&(&row["id"], &row["question"]["id"])) {
            if let Some(key) = brief_key(scope, row)? {
                keys.push(key);
            }
        }
    }
    Ok(keys)
}

type ReviewCards = Vec<(Value, Option<&'static str>)>;

impl Index {
    pub(in crate::council) fn refresh<'a>(
        &'a mut self,
        who: &'a Account,
    ) -> futures::future::BoxFuture<'a, Result<ReviewCards>> {
        Box::pin(async move {
            let observed = Instant::now();
            // The scheduler drops the whole future at 12 s. Bound setup as
            // well as projection so a hung catalogue cannot bypass invalidation.
            let result = timeout(Duration::from_secs(11), self.read(who, observed))
                .await
                .unwrap_or_else(|_| Err(super::UNAVAILABLE.into()));
            if result.is_err() {
                invalidate(who, observed);
            }
            result
        })
    }
    async fn read(&mut self, who: &Account, observed: Instant) -> Result<ReviewCards> {
        // Reserve the last two seconds for the epoch check and publication.
        let deadline = Clock::now() + Duration::from_secs(9);
        if self.scope != who.scope {
            self.quiet.clear();
            self.scope.clone_from(&who.scope);
        }
        let epoch = database(who, |db| page_epoch(db)).await?;
        let mut agent = client().await?;
        let mut rows = catalog(&mut agent).await?;
        let plan = who.inbox.plan(&rows, true);
        // Carry negative signatures across the rolling sweep, but never keep
        // a deleted ID or skip a previously pending row.
        let mut quiet = HashMap::new();
        rows.retain(|row| {
            if plan.ids.contains(&row.id) {
                return true;
            }
            if let Some((id, signature)) = self.quiet.remove_entry(&row.id) {
                quiet.insert(id, signature);
            }
            false
        });
        let ids = rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        let mut present = catalog::presence(&mut agent, &ids).await?;
        let mut checked: Vec<_> = ids
            .into_iter()
            .filter(|id| !present.contains_key(id))
            .collect();
        let mut started = Vec::new();
        let mut waiting = HashSet::new();
        let mut questions = Vec::new();
        let mut cards = Vec::new();
        let order = who.inbox.execution(&plan, rows);
        let mut reads = stream::iter(order.into_iter().filter_map(|(_, row)| {
            let src = present.remove(&row.id)?;
            let version = src.revision.filter(|v| *v >= 0)?;
            let signature = identity(
                "quiet",
                &[
                    &who.scope,
                    &epoch,
                    &src.database,
                    &src.generation,
                    &row.id,
                    &version.to_string(),
                    &row.updated_at_ms.to_string(),
                    &row.query_count.to_string(),
                ],
            );
            Some((signature, row, src))
        }))
        .map(|(signature, row, src)| {
            started.push(row.id.clone());
            let cached = !row.is_streaming
                && !plan.known.contains(&row.id)
                && self.quiet.get(&row.id) == Some(&signature);
            let agent = agent.clone();
            async move {
                let id = row.id.clone();
                let mut template = None;
                let result = if cached {
                    None
                } else {
                    Some(
                        tokio::time::timeout(
                            ROW_LIMIT,
                            Box::pin(project_with_template(agent, &src, row, &mut template)),
                        )
                        .await
                        .unwrap_or_else(|_| Err(super::UNAVAILABLE.into())),
                    )
                };
                (id, signature, result, template)
            }
        })
        .buffer_unordered(4);
        while Clock::now() < deadline {
            let Ok(Some((id, signature, result, template))) =
                timeout_at(deadline, reads.next()).await
            else {
                break;
            };
            // A timeout or unreadable tail is not evidence that a known
            // question was answered. Keep its priority, never its old card.
            match &result {
                Some(Err(_)) => continue,
                Some(Ok(Some(row))) if row["status"] == "unknown" => continue,
                _ => checked.push(id.clone()),
            }
            match result {
                Some(Ok(Some(row))) if inbox::pending(&row) => {
                    waiting.insert(id);
                    if row["status"] == "approval" {
                        continue;
                    }
                    // Only opaque keys go into the badge. The reviewer gets the
                    // question in memory, never file paths or the conversation.
                    questions.push(json!({"id":row["id"],"runId":row["runId"],"status":"waiting","question":{"id":row["question"]["id"]}}));
                    cards.push((
                        json!({"id":row["id"],"runId":row["runId"],"question":row["question"]}),
                        template,
                    ));
                }
                Some(Ok(Some(row)))
                    if !matches!(
                        row["status"].as_str(),
                        Some("idle" | "completed" | "failed")
                    ) => {}
                None | Some(Ok(Some(_))) => {
                    quiet.insert(id, signature);
                }
                _ => (),
            }
        }
        drop(reads);
        who.inbox.attempted(&plan, &started);
        self.quiet = quiet;
        let scope = who.scope.clone();
        let inbox = who.inbox.clone();
        database(who, move |db| {
            let tx = db.transaction().map_err(crate::council::storage)?;
            if page_epoch(&tx)? == epoch {
                binding::project(&tx, &mut questions)?;
                let reminders = attention::snapshot(&tx, now())?;
                inbox.record(&plan, &checked, &waiting);
                publish(
                    &scope,
                    epoch,
                    observed,
                    keys(&scope, &questions, &reminders)?,
                );
                for ((card, _), key) in cards.iter_mut().zip(questions) {
                    card["question"]["id"] = key["question"]["id"].clone();
                }
                return Ok(cards);
            }
            Ok(Vec::new())
        })
        .await
    }
}
