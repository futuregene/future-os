//! A scheduler can inspect Council data and return a single plan. Only the
//! verified host handoff actually acts on that plan. No arbitrary Agent tools.
use super::*;
use serde::Deserialize;
use std::sync::Arc;
mod arithmetic;
mod catalog;
mod gate;
pub(super) use gate::eligible_text;
mod model;
#[cfg(test)]
mod tests;

pub(super) enum Decision {
    Answer(String, bool),
    QuickLookup,
    Dispatch(Box<Route>, bool),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    #[serde(default)]
    query: String,
    #[serde(default)]
    types: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    id: String,
    page: Option<usize>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Dispatch {
    action: String,
    model: Option<String>,
    project: Option<String>,
    workspace: Option<String>,
    title: Option<String>,
    session: Option<String>,
    #[serde(default)]
    resume_clarification: bool,
    #[serde(default)]
    revise: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    clarify: String,
}

// Do not guess from a question mark. Only an explicitly marked routing
// question immediately preceding this turn may supply earlier user text.
pub(super) fn clarification(db: &Connection, id: &str) -> Result<Option<String>> {
    db.query_row("SELECT u.body FROM council_chat_messages m
        JOIN council_chat_messages a ON a.seq=m.seq-1 AND a.role='assistant' AND a.state='sent'
        JOIN council_chat_clarifications c ON c.reply=a.id AND a.reply_to=c.original
        JOIN council_chat_messages u ON u.id=c.original AND u.role='user' AND u.state='sent'
        WHERE m.id=?1 AND a.project_id IS m.project_id AND u.project_id IS m.project_id
          AND u.quotes=m.quotes AND a.created_ms BETWEEN ?2 AND m.created_ms
          AND NOT EXISTS(SELECT 1 FROM council_chat_delegations WHERE message=u.id)
          AND NOT EXISTS(SELECT 1 FROM council_chat_messages WHERE role='user' AND seq>u.seq AND seq<m.seq)",
        params![id,now()-1_800_000],|r|r.get(0)).optional().map_err(storage)
}

pub(super) fn unclear(turn: &Turn) -> String {
    if turn.input["text"]
        .as_str()
        .is_some_and(|s| s.contains(|c: char| ('\u{3400}'..='\u{9fff}').contains(&c)))
    {
        "要继续哪段会话，还是另开一段？请引用原消息，或指定项目和工作区。尚未派发。".into()
    } else {
        "Which conversation should I continue, or should I start a new one? Quote the original or specify the project and workspace. Nothing was sent.".into()
    }
}

fn answer(raw: &str) -> Result<Decision> {
    let raw = raw.trim();
    let clarify = raw.starts_with('{');
    let text = if clarify {
        serde_json::from_str::<Ask>(raw)
            .map_err(|_| bot::RESPONSE)?
            .clarify
    } else {
        raw.to_owned()
    };
    let lower = text.to_ascii_lowercase();
    if text.trim().is_empty()
        || text.len() > 16384
        || text.contains('\0')
        || text.starts_with('[')
        || bot::fenced_protocol(&text)
        || ["<think", "<analysis", "<reasoning", "<tool", "<function"]
            .iter()
            .any(|x| lower.contains(x))
    {
        return Err(bot::RESPONSE.into());
    }
    Ok(Decision::Answer(text, clarify))
}

#[cfg(test)]
pub(super) fn records_for_test(db: &Connection, turn: &Turn, view: &Value) -> Value {
    let mut catalogue = catalog::Catalog::build(db, turn, view).unwrap();
    let mut records = catalogue.recent();
    records["recent"] = json!(catalogue.thread(db, turn).unwrap());
    records
}

pub(super) async fn decide(
    who: &Account,
    turn: Arc<Turn>,
    board: Option<Value>,
) -> Result<Decision> {
    let view = board.ok_or(MODEL)?;
    let owner = turn.clone();
    let (mut directory, recent) = database(who, move |db| {
        let mut catalog = catalog::Catalog::build(db, &owner, &view)?;
        let recent = catalog.thread(db, &owner)?;
        Ok((catalog, recent))
    })
    .await?;
    let mut input = json!({
        "text":turn.input["text"], "recent":recent, "quotes":bot::excerpts(&turn.input,"quotes")?,
        "recentWork":directory.recent(), "dispatchAvailable":turn.input["automatic"]
    });
    input["localTime"] = chrono::Local::now().to_rfc3339().into();
    if input["dispatchAvailable"] == true {
        input["workerModels"] = turn.input["workerModels"].clone();
        input["mainModel"] = turn.input["mainModel"].clone();
    }
    if let Some(r) = turn.input.get("review") {
        input["review"] = json!({"mode":r["mode"],"version":r["version"],"title":gateway::history::clean_label(field(r,"title")?),"notes":r["notes"]});
    }
    if let Some(request) = turn.input.get("clarification") {
        input["pendingOriginalRequest"] = request.clone();
    }
    let mut restriction = Box::pin(gate::restriction(who, &turn, &input));
    let mut model = model::Model::new(&turn, input).await?;
    // Planning can read Council records but cannot start work. Drop outstanding
    // advice on a direct answer; only an action needs the remaining budget.
    let (plan, blocked) = {
        let mut lead = Box::pin(plan(who, &turn, &mut directory, &mut model));
        tokio::select! {
            result = &mut lead => match result? {
                reply @ Decision::Answer(..) => return Ok(reply),
                action => (action, restriction.await),
            },
            blocked = &mut restriction => (lead.await?, blocked),
        }
    };
    if !blocked || matches!(plan, Decision::Answer(..)) {
        return Ok(plan);
    }
    // A reply/hold veto cannot be overridden. Drop the proposed action and
    // let the lead explain or clarify with no tools and no replay of the call.
    model.answer_only()?;
    match model.step(who, &turn).await? {
        model::Step::Text(text) => answer(&text),
        model::Step::Calls(_) => Err(bot::RESPONSE.into()),
    }
}

async fn plan(
    who: &Account,
    turn: &Arc<Turn>,
    directory: &mut catalog::Catalog,
    model: &mut model::Model,
) -> Result<Decision> {
    const STEPS: usize = 6;
    let mut repeated_read = false;
    for step in 0..STEPS {
        let calls = match model.step(who, turn).await? {
            model::Step::Text(text) => return answer(&text),
            model::Step::Calls(calls) => calls,
        };
        if calls
            .iter()
            .any(|c| matches!(c.function.name.as_str(), "dispatch" | "quick_lookup"))
        {
            if calls.len() != 1 {
                return Err(bot::RESPONSE.into());
            }
            let function = &calls[0].function;
            if function.name == "quick_lookup" {
                // The lead cannot copy board data into a public query.
                if serde_json::from_str::<Value>(&function.arguments).map_err(|_| bot::RESPONSE)?
                    != json!({})
                {
                    return Err(bot::RESPONSE.into());
                }
                return Ok(Decision::QuickLookup);
            }
            let request =
                serde_json::from_str::<Dispatch>(&function.arguments).map_err(|_| bot::RESPONSE)?;
            return directory.resolve(turn, request);
        }
        let mut progress = false;
        for call in calls {
            let args = &call.function.arguments;
            let result = match call.function.name.as_str() {
                "calculate" => arithmetic::calculate(args)?,
                "search" => {
                    directory.search(serde_json::from_str(args).map_err(|_| bot::RESPONSE)?)?
                }
                "read" => {
                    let request = serde_json::from_str::<Read>(args).map_err(|_| bot::RESPONSE)?;
                    directory
                        .read(who, turn, &request.id, request.page.unwrap_or(1))
                        .await?
                }
                _ => return Err(bot::RESPONSE.into()),
            };
            progress |= model.observe(&call.id, &result);
        }
        // A loop can alternate repeated results and new, empty pages. Leave
        // the last step for an answer or clarification when it stalls. A
        // progressive multi-step lookup can still dispatch on its last step.
        repeated_read |= !progress;
        if repeated_read && step + 2 == STEPS {
            model.answer_only()?;
        }
    }
    Err(bot::RESPONSE.into())
}
