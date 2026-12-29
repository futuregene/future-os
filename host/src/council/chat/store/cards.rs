//! Links are navigation hints, never mutations. Only a fresh board can supply
//! a question or preview; reading history never probes the Agent or opens files.
use super::*;
use crate::council::ledger;

fn unique<'a>(view: &'a Value, key: &str, id: &str) -> Option<&'a Value> {
    let mut rows = view[key].as_array()?.iter().filter(|item| item["id"] == id);
    let row = rows.next()?;
    rows.next().is_none().then_some(row)
}

fn copy(card: &mut Value, source: &Value, keys: &[&str]) {
    for key in keys {
        if !source[*key].is_null() {
            card[*key] = source[*key].clone();
        }
    }
}

fn project_card(db: &Connection, id: &str) -> Result<Option<Value>> {
    db.prepare_cached("SELECT name,revision FROM council_projects WHERE id=?")
        .map_err(storage)?
        .query_row([id], |row| {
            Ok(json!({"kind":"project","id":id,"projectId":id,
            "title":row.get::<_,String>(0)?,"revision":row.get::<_,i64>(1)?}))
        })
        .optional()
        .map_err(storage)
}

const WORK_KEYS: &[&str] = &["revision", "projectId", "sessionId", "runId", "buildId"];

fn same_work(card: &Value, work: &Value) -> bool {
    work["kind"] == "work"
        && card["id"] == work["id"]
        && WORK_KEYS.iter().all(|key| card[*key] == work[*key])
}

// The host selected these exact destinations at reply time. Never refresh a
// stored card to a newer revision, question, build, or a similarly named item.
fn retained(db: &Connection, view: &Value, message: &Message, card: &Value) -> Result<bool> {
    let Ok(id) = field(card, "id") else {
        return Ok(false);
    };
    if card["kind"] == "delegate" {
        return Ok(message.role == "assistant"
            && message.reply.as_deref() == Some(id)
            && lookup(db, id)?.is_some_and(|m| {
                m.role == "user" && m.project == message.project && m.kind.is_none()
            }));
    }
    if message
        .project
        .as_deref()
        .is_some_and(|p| card["projectId"] != p)
    {
        return Ok(false);
    }
    let session = |sid: &str| {
        unique(view, "sessions", sid).filter(|s| {
            let owner = view["projects"].as_array().into_iter().flatten().find(|p| {
                p["sessionIds"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|v| v == sid))
            });
            owner.map(|p| &p["id"]).unwrap_or(&Value::Null) == &card["projectId"]
                && (card["runId"].is_null() || s["runId"] == card["runId"])
        })
    };
    Ok(match card["kind"].as_str() {
        Some("project") => project_card(db, id)?
            .is_some_and(|p| p["revision"] == card["revision"] && p["id"] == card["projectId"]),
        Some("brief") => card["sessionId"]
            .as_str()
            .and_then(session)
            .is_some_and(|s| s["status"] == "waiting" && s["question"]["id"] == id),
        Some("session") => {
            session(id).is_some() && (card["sessionId"].is_null() || card["sessionId"] == id)
        }
        Some("work" | "result") => {
            let Some(source) = lookup(db, &format!("entry:{id}"))? else {
                return Ok(false);
            };
            source.kind.as_deref() == Some("work")
                && source.revision == card["revision"]
                && source.project.as_deref() == card["projectId"].as_str()
                && source.build.as_deref() == card["buildId"].as_str()
                && source.session.as_deref() == card["sessionId"].as_str()
                && source.run.as_deref() == card["runId"].as_str()
                && unique(view, "entries", id).is_none_or(|e| {
                    same_work(card, e)
                        && (card["artifactId"].is_null()
                            || e["artifacts"].as_array().is_some_and(|items| {
                                items.iter().any(|a| a["id"] == card["artifactId"])
                            }))
                })
        }
        Some("memory" | "duty") => {
            let memory = card["kind"] == "memory";
            unique(view, if memory { "memories" } else { "duties" }, id).is_some_and(|row| {
                row["revision"] == card["revision"]
                    && row["projectId"] == card["projectId"]
                    && (!memory || row["access"] == "shareable")
            })
        }
        _ => false,
    })
}

fn work_cards(view: &Value, work: &Value, message: &Message, cards: &mut Vec<Value>) {
    let Some(id) = work["id"].as_str() else {
        return;
    };
    let live = unique(view, "entries", id).filter(|row| same_work(work, row));
    let mut card = json!({"kind":"result","id":id,"title":work["title"]});
    copy(&mut card, work, WORK_KEYS);
    // Before delivery, each preview has an independent host-issued identity.
    // After binding a build, never substitute a different preview for its proof.
    if let Some(row) = live {
        for artifact in row["artifacts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| {
                a["id"].is_string()
                    && a["title"].is_string()
                    && (row["artifactId"].is_null() || row["artifactId"] == a["id"])
            })
            .take(4)
        {
            let mut preview = card.clone();
            preview["artifactId"] = artifact["id"].clone();
            preview["title"] = artifact["title"].clone();
            cards.push(preview);
        }
    }
    if cards.is_empty() {
        if message.kind.as_deref() != Some("result")
            && !matches!(work["status"].as_str(), Some("delivered" | "verified"))
        {
            card["kind"] = "work".into();
        }
        cards.push(card);
    }
    let Some(sid) = work["sessionId"].as_str() else {
        return;
    };
    let Some(session) = unique(view, "sessions", sid) else {
        return;
    };
    let question = &session["question"];
    if session["status"] == "waiting"
        && session["runId"].is_string()
        && session["runId"] == work["runId"]
        && question["id"].is_string()
        && question["title"].is_string()
    {
        let mut brief = json!({"kind":"brief","id":question["id"],"title":question["title"]});
        copy(&mut brief, work, &["projectId", "sessionId", "runId"]);
        cards.push(brief);
    }
    let mut session_card = json!({"kind":"session","id":sid,"title":session["title"]});
    copy(&mut session_card, work, &["projectId", "sessionId"]);
    cards.push(session_card);
}

pub(super) fn project(db: &Connection, view: &Value, message: &Message) -> Result<Vec<Value>> {
    let mut cards = Vec::new();
    let Some(kind) = message.kind.as_deref() else {
        let stored: Vec<Value> = serde_json::from_str(&message.cards).map_err(|_| STORAGE)?;
        for card in stored {
            if retained(db, view, message, &card)? {
                cards.push(card);
            }
        }
        return Ok(cards);
    };
    let work = match kind {
        "work" => message.id.strip_prefix("entry:"),
        "result" | "feedback" => message.source.as_deref(),
        _ => None,
    };
    if let Some(id) = work {
        // The visibility join already checked the source project, session and
        // run. Feedback also names one build, not whatever came after it.
        if let Some(row) = ledger::read_entries(db, Some(id))?.first() {
            if kind != "feedback" || message.build.as_deref() == row["buildId"].as_str() {
                work_cards(view, row, message, &mut cards);
            }
        }
    }
    // Automatic sends already have a user turn. Return just the deliverable
    // on its reply; preserve any pending decision and explicit history links.
    if kind == "result"
        && super::super::returns::root(db, message.source.as_deref().ok_or(STORAGE)?)?
            .is_some_and(|id| id.starts_with("chat:"))
    {
        cards.retain(|card| card["kind"] != "session");
        return Ok(cards);
    }
    if let Some(pid) = &message.project {
        if let Some(card) = project_card(db, pid)? {
            cards.push(card);
        }
    }
    Ok(cards)
}
