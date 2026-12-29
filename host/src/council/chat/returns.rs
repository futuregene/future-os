//! One execution can pause for several answers. Follow only real answer
//! receipts, never infer identity from the title, latest session or arrival order.
use super::*;
use std::collections::HashMap;

/// Walk toward the original work. An independent submit in the same session
/// has no such edge and gets its own user message and its own results.
const PARENTS: &str = "WITH RECURSIVE path(id,source_id,request_id,session_id,project_id,depth) AS (
    SELECT id,source_id,request_id,session_id,project_id,0 FROM council_entries WHERE id=?1 AND kind='work'
    UNION ALL
    SELECT e.id,e.source_id,e.request_id,e.session_id,e.project_id,p.depth+1 FROM path p
    JOIN council_receipts a ON a.request_id=p.request_id AND a.operation='answer' AND a.entry_id=p.id
    JOIN council_entries e ON e.id=p.source_id AND e.kind='work'
      AND e.session_id=p.session_id AND e.project_id IS p.project_id WHERE p.depth<64
) SELECT p.id,d.message,c.title,c.labels,p.source_id FROM path p
  LEFT JOIN council_chat_delegations d ON d.request=p.request_id
  LEFT JOIN council_receipts r ON r.request_id=p.request_id AND r.entry_id=p.id
      AND r.status='accepted' AND r.operation='answer' AND r.session_id=p.session_id
  LEFT JOIN council_chat_choices c ON c.work=r.entry_id ORDER BY p.depth";

struct Chain {
    message: String,
    depth: usize,
    decisions: Vec<Value>,
}

fn chain(db: &Connection, work: &str) -> Result<Option<Chain>> {
    let mut stmt = db.prepare_cached(PARENTS).map_err(storage)?;
    let mut rows = stmt.query([work]).map_err(storage)?;
    let mut decisions = Vec::new();
    let mut depth = 0;
    while let Some(row) = rows.next().map_err(storage)? {
        if let Some(labels) = row.get::<_, Option<String>>(3).map_err(storage)? {
            let selected: Vec<String> = serde_json::from_str(&labels).map_err(|_| STORAGE)?;
            decisions.push(
                json!({"title":row.get::<_,String>(2).map_err(storage)?,"selected":selected}),
            );
        }
        let source: Option<String> = row.get(4).map_err(storage)?;
        let message: Option<String> = row.get(1).map_err(storage)?;
        if source.is_none() || message.is_some() {
            let id: String = row.get(0).map_err(storage)?;
            decisions.truncate(8);
            decisions.reverse();
            return Ok(Some(Chain {
                message: message.unwrap_or_else(|| format!("entry:{id}")),
                depth,
                decisions,
            }));
        }
        depth += 1;
    }
    Ok(None)
}

pub(super) fn root(db: &Connection, id: &str) -> Result<Option<String>> {
    Ok(chain(db, id)?.map(|c| c.message))
}

fn phase(work: &Value, session: Option<&Value>) -> &'static str {
    let status = work["status"].as_str().unwrap_or_default();
    match work["runStatus"].as_str() {
        Some("cancelled") => return "cancelled",
        Some("interrupted" | "failed") => return "failed",
        _ => (),
    }
    match status {
        "failed" => return "failed",
        "rework" => return "rework",
        "pending" => return "queued",
        "unknown" => return "unknown",
        "delivered" | "verified" if valid_delivery(work) => {
            return if status == "verified" {
                "verified"
            } else {
                "delivered"
            }
        }
        "accepted" => (),
        _ => return "unknown",
    }
    match session.and_then(|s| s["status"].as_str()) {
        Some("approval") => "approval",
        Some("waiting") if session.is_some_and(|s| s["question"]["id"].is_string()) => "waiting",
        Some("waiting") => "blocked",
        Some("running") => "running",
        Some("completed") => "ended",
        Some("failed") => "failed",
        _ if work["control"]["active"] == true => "running",
        _ if work["runStatus"] == "completed"
            || work["artifacts"].as_array().is_some_and(|r| !r.is_empty()) =>
        {
            "ended"
        }
        _ => "unknown",
    }
}

fn valid_delivery(work: &Value) -> bool {
    matches!(work["status"].as_str(), Some("delivered" | "verified"))
        && ["buildId", "evidence"]
            .iter()
            .all(|k| work[*k].as_str().is_some_and(|s| !s.trim().is_empty()))
}

pub(super) fn exact_session<'a>(view: &'a Value, work: &Value) -> Option<&'a Value> {
    if !work["runId"].is_string() || !work["sessionId"].is_string() {
        return None;
    }
    let mut sessions = view["sessions"]
        .as_array()?
        .iter()
        .filter(|s| s["id"] == work["sessionId"]);
    let s = sessions.next()?;
    (sessions.next().is_none() && s["runId"] == work["runId"]).then_some(s)
}

/// Derive the UI and scheduler's record from the same authorized board. No
/// file access, model call, delivery mutation or extra transcript is involved.
pub(super) fn summary(
    db: &Connection,
    view: &Value,
    work: &Value,
) -> Result<Option<(String, usize, Value)>> {
    let Some(id) = work["id"].as_str() else {
        return Ok(None);
    };
    if work["kind"] != "work" || !work["status"].is_string() || work["folded"] == true {
        return Ok(None);
    }
    let visible = db.prepare_cached("SELECT EXISTS(SELECT 1 FROM council_chat_visible WHERE entry_id=? AND paused=0 AND revision=? AND session_id IS ? AND run_id IS ? AND project_id IS ?)")
        .map_err(storage)?.query_row(params![id, work["revision"].as_i64(),work["sessionId"].as_str(),work["runId"].as_str(),work["projectId"].as_str()],|r|r.get::<_,bool>(0)).map_err(storage)?;
    if !visible {
        return Ok(None);
    }
    let Some(chain) = chain(db, id)? else {
        return Ok(None);
    };
    let state = phase(work, exact_session(view, work));
    let mut value = json!({"workId":id,"phase":state,"deliveryRegistered":valid_delivery(work),"verified":state=="verified"});
    for field in ["sessionId", "runId", "files"] {
        if !work[field].is_null() {
            value[field] = work[field].clone();
        }
    }
    if !chain.decisions.is_empty() {
        value["decisions"] = Value::Array(chain.decisions);
    }
    Ok(Some((chain.message, chain.depth, value)))
}

fn links(work: &Value, session: Option<&Value>, state: &str, excerpt: bool) -> Vec<Value> {
    let mut target = json!({"id":work["id"],"title":work["title"],"kind":"work"});
    for k in ["revision", "projectId", "sessionId", "runId", "buildId"] {
        if !work[k].is_null() {
            target[k] = work[k].clone();
        }
    }
    if let Some(s) = session {
        if state == "waiting" {
            target["kind"] = "brief".into();
            target["id"] = s["question"]["id"].clone();
            target["title"] = s["question"]["title"].clone();
            return vec![target];
        }
        if matches!(state, "approval" | "blocked") {
            target["kind"] = "session".into();
            target["id"] = s["id"].clone();
            target["title"] = s["title"].clone();
            return vec![target];
        }
    }
    if !excerpt && matches!(state, "ended" | "delivered" | "verified") {
        let previews: Vec<_> = work["artifacts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| {
                a["id"].is_string()
                    && (work["artifactId"].is_null() || a["id"] == work["artifactId"])
            })
            .take(4)
            .map(|a| {
                let mut card = target.clone();
                card["kind"] = "result".into();
                card["artifactId"] = a["id"].clone();
                card["title"] = a["title"].clone();
                card
            })
            .collect();
        if !previews.is_empty() {
            return previews;
        }
    }
    if excerpt && matches!(state, "ended" | "delivered" | "verified") {
        vec![]
    } else {
        vec![target]
    }
}

pub(super) fn project(db: &Connection, view: &Value, page: &mut Value) -> Result<()> {
    let Some(entries) = view["entries"].as_array() else {
        return Ok(());
    };
    let mut latest = HashMap::new();
    for work in entries {
        if let Some((message, depth, value)) = summary(db, view, work)? {
            let slot = latest
                .entry(message)
                .or_insert((depth, work, value.clone()));
            if depth > slot.0 {
                *slot = (depth, work, value);
            }
        }
    }
    let rows = page["messages"].as_array_mut().ok_or(STORAGE)?;
    let mut replies = std::collections::HashSet::new();
    for m in rows.iter().filter(|m| m["role"] == "assistant") {
        if let Some(id) = m["replyTo"].as_str() {
            replies.insert(id.to_owned());
        }
    }
    for m in rows.iter_mut().filter(|m| m["role"] == "user") {
        let id = field(m, "id")?.to_owned();
        if let Some((_, work, value)) = latest.remove(&id) {
            let state = field(&value, "phase")?;
            let cards = links(
                work,
                exact_session(view, work),
                state,
                replies.contains(&id),
            );
            if !cards.is_empty()
                && (id.starts_with("chat:") || id.strip_prefix("entry:") != work["id"].as_str())
            {
                m["cards"] = Value::Array(cards);
            }
            m["workReturn"] = value;
        } else if id.starts_with("chat:") {
            let pending: Option<(String,Option<String>)> = db.prepare_cached(
                "SELECT s.work,n.state FROM council_chat_supplements s JOIN council_bound_runs b ON b.work=s.work
                 LEFT JOIN council_notes n ON n.work=s.work AND n.request=s.request
                 WHERE s.message=? AND NOT EXISTS(SELECT 1 FROM council_chat_delegations d WHERE d.message=s.message)"
            ).map_err(storage)?.query_row([&id], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(storage)?;
            if let Some((work, state)) = pending {
                let phase = match state.as_deref() {
                    Some("waiting" | "sending") => "queued",
                    Some("unknown") => "unknown",
                    _ => "blocked",
                };
                m["workReturn"] = json!({"workId":work,"phase":phase,"deliveryRegistered":false,"verified":false});
                if let Some(parent) = entries
                    .iter()
                    .find(|e| e["id"] == work && e["kind"] == "work")
                {
                    m["cards"] = json!(links(parent, None, phase, false));
                }
            }
        }
    }
    Ok(())
}
