//! A turn-local directory. Only opaque ordinals are visible to the model;
//! it cannot supply a database key, a path, a different host or a work version.
use super::*;
use gateway::history::{clean_label, clean_turn};
use std::collections::{HashMap, HashSet};
mod thread;

pub(super) struct Catalog {
    rows: Vec<Record>,
    partial: bool,
    offered: HashSet<String>,
    origins: HashMap<String, (usize, usize)>,
}
struct Record {
    label: Value,
    details: Value,
    target: Target,
}
enum Target {
    Project(usize),
    Workspace(String),
    Work(Box<(Value, Value)>),
    Info,
}
fn short(v: &Value) -> String {
    clean_label(v.as_str().unwrap_or_default())
}
fn prose(v: &Value, n: usize) -> String {
    clean_turn(v.as_str().unwrap_or_default())
        .chars()
        .take(n)
        .collect()
}

fn question(q: &Value) -> Value {
    let options: Vec<_> = q["options"]
        .as_array()
        .into_iter()
        .flatten()
        .take(6)
        .map(|o| short(&o["label"]))
        .collect();
    json!({"title":short(&q["title"]),"mode":q["mode"],"options":options})
}
// A top-level manual assignment may have acquired a project after submission.
// Authorize that exact origin, not its siblings, and only while the request
// remains visible. Nothing from a private project is sent to the lead here.
fn global_assignment(db: &Connection, origin: &str) -> Result<bool> {
    let Some(id) = origin.strip_prefix("entry:") else {
        return Ok(false);
    };
    let row = db
        .prepare_cached(
            "SELECT g.work IS NOT NULL,v.body,q.fingerprint FROM council_chat_visible v
         JOIN council_entries e ON e.id=v.entry_id
         JOIN council_receipts r ON r.request_id=e.request_id AND r.entry_id=v.entry_id
           AND r.operation='submit' AND r.status='accepted'
         JOIN council_requests q ON q.id=r.request_id AND q.receipt_id=r.request_id
         LEFT JOIN council_chat_global_work g ON g.work=v.entry_id
         WHERE v.entry_id=? AND v.paused=0 AND v.kind='work' AND v.source_id IS NULL
           AND v.original_message IS NULL",
        )
        .map_err(storage)?
        .query_row([id], |r| {
            Ok((
                r.get::<_, bool>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })
        .optional()
        .map_err(storage)?;
    match row {
        Some((true, _, _)) => Ok(true),
        Some((false, text, fingerprint)) => ledger::global_submit(&text, &fingerprint),
        None => Ok(false),
    }
}

fn authorized(work: &Value, scope: Option<&str>, turn: &Turn, origin: &str, view: &Value) -> bool {
    let pid = work["projectId"].as_str();
    if let Some(fixed) = scope {
        return pid == Some(fixed);
    }
    let Some(pid) = pid else { return true };
    // Without a fixed scope only consult an explicitly named project or a
    // job originally sent in this unscoped Council thread, not another thread.
    let named = view["projects"].as_array().into_iter().flatten().any(|p| {
        p["id"] == pid
            && p["paused"] == false
            && p["name"].as_str().is_some_and(|s| {
                !s.trim().is_empty()
                    && turn.input["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&s.to_lowercase())
            })
    });
    named
        || view["chat"]["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| m["id"] == origin && m["projectId"].is_null())
}

impl Catalog {
    fn push(&mut self, mut label: Value, details: Value, target: Target) {
        label["id"] = format!("C{}", self.rows.len() + 1).into();
        self.rows.push(Record {
            label,
            details,
            target,
        });
    }
    pub(super) fn build(db: &Connection, turn: &Turn, view: &Value) -> Result<Self> {
        turn.check(db)?;
        let mut out = Self {
            rows: vec![],
            offered: HashSet::new(),
            origins: HashMap::new(),
            partial: view["partial"] == true
                || view["agentAvailable"] != true
                || view["readIncomplete"] == true,
        };
        let projects = items(view, "projects")?;
        let mut seen = HashSet::new();
        for (i, card) in items(&turn.input, "cards")?
            .iter()
            .enumerate()
            .filter(|(_, c)| c["kind"] == "project")
        {
            out.push(json!({"kind":"project","title":card["title"],"fixed":turn.project.as_deref()==card["id"].as_str()}),json!({}),Target::Project(i+1));
        }
        if projects.len() > 32 {
            out.partial = true;
        }
        for entry in items(view, "entries")?
            .iter()
            .filter(|r| r["kind"] == "work" && r["control"].is_object())
        {
            let Some((origin, depth, summary)) = returns::summary(db, view, entry)? else {
                continue;
            };
            if !(authorized(entry, turn.project.as_deref(), turn, &origin, view)
                || (turn.project.is_none() && global_assignment(db, &origin)?))
            {
                out.partial = true;
                continue;
            }
            // A question superseded by its own accepted answer is already
            // represented in confirmedUserChoices, not missing coverage.
            if out.origins.get(&origin).is_some_and(|(n, _)| *n > depth) {
                continue;
            }
            let exact = returns::exact_session(view, entry);
            // A previous answer is still readable but can never inherit the
            // current run's submit stamp, question or dispatch capability.
            let session = match exact {
                Some(s) if seen.insert(field(s, "id")?) => s,
                None if entry["runStatus"] == "completed"
                    && entry["artifacts"].is_array()
                    && items(view, "sessions")?
                        .iter()
                        .any(|s| s["id"] == entry["sessionId"] && s["runId"] != entry["runId"]) =>
                {
                    &Value::Null
                }
                _ => {
                    out.partial = true;
                    continue;
                }
            };
            let mut title = short(&session["title"]);
            if title.is_empty() {
                title = short(&entry["title"]);
            }
            if title.is_empty() {
                title = "Council work".into();
            }
            let phase = field(&summary, "phase")?;
            let mut label = json!({"kind":"session","title":title,"phase":phase,"deliveryRegistered":summary["deliveryRegistered"],"verified":summary["verified"],"runStatus":entry["runStatus"],"updatedAtMs":entry["updatedAtMs"]});
            if exact.is_none() {
                label["kind"] = "result".into();
            }
            if entry["series"]["number"].is_number() {
                label["version"] = entry["series"]["number"].clone();
            }
            if turn.input["review"]["workId"] == entry["id"]
                && turn.input["review"]["runId"] == entry["runId"]
            {
                label["reviewTarget"] = true.into();
            }
            if let Some(p) = projects.iter().find(|p| p["id"] == entry["projectId"]) {
                label["project"] = short(&p["name"]).into();
            }
            if let Some(list) = summary["decisions"].as_array() {
                label["confirmedUserChoices"]=list.iter().map(|d|json!({"title":short(&d["title"]),"selected":d["selected"].as_array().into_iter().flatten().map(short).collect::<Vec<_>>()})).collect::<Vec<_>>().into();
            }
            if phase == "waiting" {
                label["question"] = question(&session["question"]);
            }
            if let Some(files) = summary["files"].as_array() {
                label["recordedWrites"] = files
                    .iter()
                    .map(|f| short(&f["name"]))
                    .filter(|s| !s.is_empty())
                    .take(8)
                    .collect::<Vec<_>>()
                    .into();
            }
            if let Some(artifacts) = entry["artifacts"].as_array() {
                label["previews"] = artifacts
                    .iter()
                    .take(4)
                    .map(|a| json!({"title":short(&a["title"]),"mime":a["mime"]}))
                    .collect::<Vec<_>>()
                    .into();
            }
            let excerpt: Option<String> = db.prepare_cached(
                "SELECT v.body FROM council_entries e JOIN council_chat_visible v ON v.entry_id=e.id
                 WHERE e.source_id=? AND e.kind='result' AND e.folded=0
                   AND e.run_id=? AND e.session_id=? AND v.paused=0 LIMIT 1"
            ).map_err(storage)?.query_row(params![field(entry,"id")?,field(entry,"runId")?,field(entry,"sessionId")?],|r|r.get(0)).optional().map_err(storage)?;
            if let Some(text) = excerpt {
                label["unverifiedExcerpt"] = clean_turn(&text)
                    .chars()
                    .take(320)
                    .collect::<String>()
                    .into();
            }
            let selected = items(&turn.input, "quotes")?.iter().any(|q| {
                q["id"] == origin
                    || view["chat"]["messages"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|m| m["id"] == q["id"] && m["replyTo"] == origin)
            });
            if selected {
                label["quoted"] = true.into();
            }
            let controls = &entry["control"];
            if !controls["pending"].is_null() {
                label["pendingUpdate"] = controls["pending"]["state"].clone();
            }
            if controls["paused"] == false
                && controls["stop"].is_null()
                && controls["pending"].is_null()
            {
                if session["status"] == "completed"
                    && session["submitStamp"].is_string()
                    && matches!(phase, "ended" | "delivered" | "verified" | "rework")
                {
                    label["action"] = "continue".into();
                }
                if session["status"] == "running"
                    && controls["active"] == true
                    && turn.refs == json!([])
                {
                    label["action"] = "follow_up".into();
                }
            }
            if out.origins.get(&origin).is_none_or(|(n, _)| depth > *n) {
                out.origins.insert(origin, (depth, out.rows.len()));
            }
            out.push(label,json!({"request":prose(&entry["text"],640),"context":prose(&session["question"]["context"],320)}),Target::Work(Box::new((entry.clone(),session.clone()))));
        }
        // A separate, non-worker conversation may have a pending decision.
        // It is discoverable but never a dispatch destination.
        for card in items(&turn.input, "cards")?
            .iter()
            .filter(|c| c["kind"] == "brief")
        {
            if !seen.contains(field(card, "sessionId")?) {
                let mut label = json!({"kind":"brief","title":card["title"],"phase":"waiting"});
                if let Some(s) = items(view, "sessions")?.iter().find(|s| {
                    s["id"] == card["sessionId"]
                        && s["question"]["id"] == card["id"]
                        && s["runId"] == card["runId"]
                }) {
                    if card["projectId"].as_str() == turn.project.as_deref() {
                        label["question"] = question(&s["question"]);
                    }
                }
                out.push(label, json!({}), Target::Info);
            }
        }
        if items(view, "sessions")?
            .iter()
            .filter(|s| s["status"] == "waiting")
            .count()
            > 16
        {
            out.partial = true;
        }
        if let Ok(workspaces) = crate::store::list_workspaces() {
            for w in workspaces
                .into_iter()
                .filter(|w| w.kind == "user" && w.deleted_at.is_none() && w.archived_at.is_none())
            {
                let name = clean_label(&w.name);
                // Do not enumerate unrelated registered directories to a provider.
                if name.is_empty()
                    || ![&turn.input["text"], &turn.input["clarification"]]
                        .iter()
                        .any(|v| {
                            v.as_str().is_some_and(|s| {
                                s.to_lowercase().contains(&name.to_lowercase())
                                    || s.contains(&w.path)
                            })
                        })
                {
                    continue;
                }
                out.push(
                    json!({"kind":"workspace","title":name}),
                    json!({}),
                    Target::Workspace(w.path),
                );
            }
        }
        Ok(out)
    }

    fn present(&mut self, indices: Vec<usize>, count: usize) -> Value {
        let mut bytes = 0;
        let mut rows = vec![];
        for i in indices.iter().take(count) {
            let label = &self.rows[*i].label;
            bytes += label.to_string().len();
            if bytes > 16 * 1024 {
                break;
            }
            self.offered
                .insert(label["id"].as_str().unwrap().to_owned());
            rows.push(label);
        }
        json!({"partial":self.partial || indices.len()>rows.len(),"items":rows})
    }
    pub(super) fn recent(&mut self) -> Value {
        let mut ids = (0..self.rows.len()).collect::<Vec<_>>();
        ids.sort_by_key(|i| {
            let r = &self.rows[*i].label;
            if r["reviewTarget"] == true {
                return 0;
            }
            if r["quoted"] == true || r["fixed"] == true || r["kind"] == "workspace" {
                1
            } else if r["kind"] == "session" {
                2
            } else {
                3
            }
        });
        self.present(ids, 12)
    }
    pub(super) fn search(&mut self, args: Search) -> Result<Value> {
        if args.query.len() > 512 || args.types.len() > 6 {
            return Err(INVALID.into());
        }
        let terms = args.query.to_lowercase();
        let mut hits = vec![];
        for (i, row) in self.rows.iter().enumerate() {
            let label = &row.label;
            if !args.types.is_empty()
                && !args.types.iter().any(|s| {
                    label["kind"] == s.as_str()
                        || match s.as_str() {
                            "brief" | "todo" => matches!(
                                label["phase"].as_str(),
                                Some("waiting" | "approval" | "blocked")
                            ),
                            "result" => {
                                !label["unverifiedExcerpt"].is_null()
                                    || !label["previews"].is_null()
                                    || label["deliveryRegistered"] == true
                            }
                            _ => false,
                        }
                })
            {
                continue;
            }
            let data = format!("{label} {}", row.details).to_lowercase();
            let score = terms
                .split_whitespace()
                .filter(|s| data.contains(s))
                .count();
            if score > 0 || terms.trim().is_empty() {
                hits.push((std::cmp::Reverse(score), i));
            }
        }
        hits.sort();
        Ok(self.present(hits.into_iter().map(|(_, i)| i).collect(), 16))
    }
    fn record(&self, id: &str) -> Result<&Record> {
        if !self.offered.contains(id) {
            return Err(SCOPE.into());
        }
        self.rows
            .iter()
            .find(|r| r.label["id"] == id)
            .ok_or_else(|| EXPIRED.into())
    }

    pub(super) async fn read(
        &self,
        who: &Account,
        turn: &Arc<Turn>,
        id: &str,
        page: usize,
    ) -> Result<Value> {
        if !(1..=100).contains(&page) {
            return Err(INVALID.into());
        }
        let row = self.record(id)?;
        let mut data = json!({"record":row.label,"details":row.details});
        if let Target::Work(pair) = &row.target {
            let w = &pair.0;
            if let Some(a) = w["artifacts"].as_array().into_iter().flatten().find(|a| {
                matches!(
                    a["mime"].as_str(),
                    Some("text/plain" | "text/html" | editions::PAGES)
                ) && (w["artifactId"].is_null() || w["artifactId"] == a["id"])
            }) {
                let request = json!({"op":"preview","id":w["id"],"revision":w["revision"],"artifactId":a["id"]});
                let guard = turn.clone();
                let preview = database(who, move |db| {
                    guard.check(db)?;
                    artifacts::preview(db, &request)
                })
                .await?;
                if preview["runId"] != w["runId"] {
                    return Err(EXPIRED.into());
                }
                let raw = preview["content"].as_str().ok_or(INVALID)?;
                let text = match preview["mime"].as_str() {
                    Some("text/html") => review::html_text(raw),
                    Some(editions::PAGES) => artifacts::document_text(raw, page).ok_or(INVALID)?,
                    _ => raw.to_owned(),
                };
                let skip = if preview["mime"] == editions::PAGES {
                    0
                } else {
                    (page - 1) * 3200
                };
                data["page"] = page.into();
                let cleaned = clean_turn(&text);
                let mut rest = cleaned.chars().skip(skip);
                data["untrustedPreview"] = rest.by_ref().take(3200).collect::<String>().into();
                // For slides the page reader supplies only one page. Do not
                // infer the end of that document from the length of its text.
                if preview["mime"] != editions::PAGES {
                    data["hasMore"] = rest.next().is_some().into();
                }
                data["excerptOnly"] = true.into();
            }
        }
        Ok(data)
    }
    pub(super) fn resolve(&self, turn: &Turn, request: Dispatch) -> Result<Decision> {
        let resume = request.resume_clarification;
        if turn.input["automatic"] != true || (resume && !turn.input["clarification"].is_string()) {
            return Err(SCOPE.into());
        }
        let editing = request.revise || turn.input["review"]["mode"] == "revise";
        if (editing && request.action != "continue")
            || (turn.input.get("review").is_some() && !editing)
        {
            return Err(SCOPE.into());
        }
        let route = match request.action.as_str() {
            "create" if request.session.is_none() => {
                let project = match request.project.as_deref() {
                    None => 0,
                    Some(id) => match self.record(id)?.target {
                        Target::Project(index) => index,
                        _ => return Err(SCOPE.into()),
                    },
                };
                let workspace = match request.workspace.as_deref() {
                    None | Some("scratch") => None,
                    Some(id) => match &self.record(id)?.target {
                        Target::Workspace(path) => Some(path.clone()),
                        _ => return Err(SCOPE.into()),
                    },
                };
                let title = request
                    .title
                    .map(|s| clean_label(&s))
                    .filter(|s| !s.is_empty())
                    .or_else(|| Some(short(&turn.input["text"])).filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| "Council".to_string());
                Route::Create {
                    model: request.model,
                    project,
                    workspace,
                    title,
                }
            }
            "continue" | "follow_up"
                if request.model.is_none()
                    && request.project.is_none()
                    && request.workspace.is_none()
                    && request.title.is_none() =>
            {
                let row = self.record(request.session.as_deref().ok_or(INVALID)?)?;
                if row.label["action"] != request.action
                    || (self.rows.iter().any(|r| r.label["quoted"] == true)
                        && row.label["quoted"] != true)
                {
                    return Err(SCOPE.into());
                }
                let Target::Work(pair) = &row.target else {
                    return Err(SCOPE.into());
                };
                let (work, session) = pair.as_ref().clone();
                if editing {
                    Route::Revise { work, session }
                } else if request.action == "continue" {
                    Route::Continue { work, session }
                } else {
                    Route::FollowUp { work, session }
                }
            }
            _ => return Err(INVALID.into()),
        };
        Ok(Decision::Dispatch(Box::new(route), resume))
    }
}
