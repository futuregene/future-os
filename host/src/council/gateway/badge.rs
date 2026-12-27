//! Build a privacy-minimal hint for the rail, never an answer capability.
//! Status must stay cheap (it is also the login/enablement probe). The host
//! monitor inspects the same bounded page as Today, not all historical chats.
use super::{catalog, client, identity, project_with_template, Result};
use crate::council::{attention, binding, database, field, items, now, page_epoch, Account};
use futures::{stream, StreamExt};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
    quiet: HashSet<String>,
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

// A question's answer token changes on a settings edit or Agent restart. The
// notification identity is instead the actual run on the account's computer.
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
        if row["status"] != "waiting"
            || !row["question"].is_object()
            || later.contains(&(&row["id"], &row["question"]["id"]))
        {
            continue;
        }
        if let Some(run) = row["runId"].as_str() {
            keys.push(identity("brief", &[scope, field(row, "id")?, run]));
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
        Box::pin(self.read(who))
    }
    async fn read(&mut self, who: &Account) -> Result<ReviewCards> {
        let observed = Instant::now();
        let (tracked, epoch) = database(who, |db| {
            Ok((crate::council::tracked(db, "")?, page_epoch(db)?))
        })
        .await?;
        let mut agent = client().await?;
        let rows = catalog::select(catalog(&mut agent).await?, &tracked, 0);
        let ids = rows
            .iter()
            .filter(|r| !r.is_streaming)
            .map(|r| r.id.clone())
            .collect::<Vec<_>>();
        let mut present = catalog::presence(&mut agent, &ids).await?;
        let mut quiet = HashSet::new();
        let mut questions = Vec::new();
        let mut cards = Vec::new();
        let mut reads = stream::iter(rows.into_iter().filter_map(|row| {
            let src = present.remove(&row.id)?;
            let version = src.revision?;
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
                ],
            );
            Some((signature, row, src))
        }))
        .map(|(signature, row, src)| {
            let cached = self.quiet.contains(&signature);
            let agent = agent.clone();
            async move {
                let mut template = None;
                let result = if cached {
                    None
                } else {
                    Some(Box::pin(project_with_template(agent, &src, row, &mut template)).await)
                };
                (signature, result, template)
            }
        })
        .buffered(4);
        while let Some((signature, result, template)) = reads.next().await {
            match result {
                Some(Ok(Some(row))) if row["question"].is_object() => {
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
                    quiet.insert(signature);
                }
                _ => (),
            }
        }
        drop(reads);
        self.quiet = quiet;
        let scope = who.scope.clone();
        database(who, move |db| {
            let tx = db.transaction().map_err(crate::council::storage)?;
            if page_epoch(&tx)? == epoch {
                binding::project(&tx, &mut questions)?;
                let reminders = attention::snapshot(&tx, now())?;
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
