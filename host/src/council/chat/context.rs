use super::*;

// Other projects and incomplete conversations do not prime the next turn.
// Older messages are pulled by verified explicit quote, not by growing a prompt.
pub(super) fn recent(db: &Connection, project: Option<&str>) -> Result<Vec<Value>> {
    let mut q=db.prepare_cached("SELECT role,substr(body,1,1800) FROM council_chat_messages WHERE project_id IS ? AND state='sent' ORDER BY seq DESC LIMIT 10").map_err(storage)?;
    let mut rows = q
        .query_map([project], |r| {
            Ok(json!({"role":r.get::<_,String>(0)?,"text":r.get::<_,String>(1)?}))
        })
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    rows.reverse();
    Ok(rows)
}

fn label(raw: &Value) -> Option<String> {
    let clean = gateway::history::clean_label(raw.as_str()?);
    (!clean.is_empty()).then_some(clean)
}

// Only host-verified destinations may be selected by the model. No paths,
// private memory bodies, prose evidence, file handles or action payloads.
pub(super) fn cards(view: Option<&Value>, project: Option<&str>) -> Vec<Value> {
    let Some(board) = view else {
        return vec![];
    };
    let projects = board["projects"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let eligible = |p: &Value| p["paused"] == false && project.is_none_or(|id| p["id"] == id);
    let mut cards = Vec::new();
    for session in board["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["status"] == "waiting")
    {
        let Some(sid) = session["id"].as_str() else {
            continue;
        };
        let q = &session["question"];
        let Some(title) = label(&q["title"]) else {
            continue;
        };
        let owner = projects
            .iter()
            .find(|p| in_project(p, sid).unwrap_or(false));
        if !q["id"].is_string()
            || owner.is_some_and(|p| !eligible(p))
            || (project.is_some() && owner.is_none())
        {
            continue;
        }
        let mut card = json!({"kind":"brief","id":q["id"],"title":title,"sessionId":sid});
        if let Some(p) = owner {
            card["projectId"] = p["id"].clone();
        }
        if session["runId"].is_string() {
            card["runId"] = session["runId"].clone();
        }
        cards.push(card);
        if cards.len() >= 16 {
            break;
        }
    }
    for row in board["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["kind"] == "work" && r["folded"] != true && r["control"]["active"] != true)
    {
        let Some(title) = label(&row["title"]) else {
            continue;
        };
        let Some(session) = row["sessionId"].as_str() else {
            continue;
        };
        if !row["runId"].is_string()
            || !projects.iter().any(|p| {
                p["id"] == row["projectId"]
                    && eligible(p)
                    && in_project(p, session).unwrap_or(false)
            })
        {
            continue;
        }
        let artifact = row["artifacts"].as_array().and_then(|a| a.first());
        if artifact.is_none() && !matches!(row["status"].as_str(), Some("delivered" | "verified")) {
            continue;
        }
        let mut card = json!({"kind":"result","id":row["id"],"title":title,"revision":row["revision"],"sessionId":session,"projectId":row["projectId"],"runId":row["runId"]});
        if let Some(id) = row["artifactId"]
            .as_str()
            .or_else(|| artifact.and_then(|a| a["id"].as_str()))
        {
            card["artifactId"] = id.into();
        }
        if row["buildId"].is_string() {
            card["buildId"] = row["buildId"].clone();
        }
        cards.push(card);
        if cards.len() >= 32 {
            break;
        }
    }
    for p in projects.iter().filter(|p| eligible(p)).take(32) {
        if let Some(name) = label(&p["name"]) {
            cards.push(json!({"kind":"project","id":p["id"],"projectId":p["id"],"title":name,"revision":p["revision"]}));
        }
    }
    cards
}
