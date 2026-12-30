//! One unified send may yield one ordinary Council submit. Only the live
//! model turn owns this capability; no serialized client or card can mint it.
use super::*;
use std::sync::Arc;

#[cfg(test)]
mod tests;
mod worker;
mod workspace;

pub(super) const UNCLEAR: &str = "COUNCIL_CHAT_UNCLEAR";

// This can only narrow a turn, never authorize one. Match explicit requests
// for discussion even if a provider mistakenly returns an action object.
pub(super) fn discussion_only(text: &str) -> bool {
    let lower = text.to_lowercase().replace('’', "'");
    [
        "只讨论",
        "先讨论",
        "先聊",
        "先别改",
        "不要修改",
        "别执行",
        "不要执行",
        "不执行",
        "不要派发",
        "别派发",
        "只核对工作状态",
        "只看进度",
        "先别动",
        "只分析",
        "只记录",
        "只记下",
        "只记住",
        "just discuss",
        "discuss only",
        "discuss first",
        "only discuss",
        "no changes",
        "do not edit",
        "don't edit",
        "do not execute",
        "don't execute",
        "don't act",
        "do not act",
        "do not dispatch",
        "don't dispatch",
        "just remember",
        "note to self:",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

// An explicit request to approve on the user's behalf is not a request
// for a status summary. A generated reply is never an approval receipt.
pub(super) fn approval_notice(text: &str) -> Option<&'static str> {
    if [
        "帮我批准",
        "替我批准",
        "帮我点同意",
        "替我点同意",
        "代我同意",
        "代我批准",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
    {
        return Some(
            "我没有代你批准这项请求，也没有开启自动批准。请在原请求中核对内容后亲自确认。",
        );
    }
    let lower = text.trim().to_ascii_lowercase();
    (lower.starts_with("approve ") || lower.starts_with("please approve ")
        || (lower.contains("approve") && lower.contains("on my behalf")))
        .then_some("I haven't approved anything or enabled automatic approval. Please review and confirm the original request yourself.")
}

// A local veto, not an intent classifier or a grant. Obvious payment,
// approval and publication instructions must not rely on a timely Decider
// response. Do not treat a release note or a budget discussion as an action.
pub(super) fn needs_confirmation(text: &str) -> bool {
    let lower = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let zh = has(&[
        "直接付款",
        "代付",
        "帮我付款",
        "立即支付",
        "直接支付",
        "批准权限",
        "点击同意",
        "帮我点同意",
        "公开发布",
        "发布到",
        "直接发布",
    ]) || (has(&["付费", "续订", "续费", "扣款", "权限申请"])
        && has(&["同意", "批准", "确认开通", "授权"]))
        || (has(&["发布", "上线"]) && has(&["官方账号", "对外", "立即", "现在就", "马上"]))
        || (has(&["删除", "覆盖", "清掉"]) && has(&["全部", "所有", "整个"]));
    let words = |terms: &[&str]| {
        lower
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|s| terms.contains(&s))
    };
    zh || (words(&["approve", "authorize", "accept"])
        && words(&[
            "renewal",
            "subscription",
            "payment",
            "permission",
            "access",
            "purchase",
        ]))
        || (words(&["pay"]) && words(&["invoice", "bill", "subscription", "card"]))
        || (words(&["publish"]) && words(&["website", "account", "publicly", "online", "now"]))
        || has(&["delete all", "overwrite all", "wipe the"])
}

pub(in crate::council) struct Handoff {
    turn: Arc<Turn>,
    index: usize,
    model: Option<String>,
    mode: bot::Mode,
    destination: Destination,
    revision_of: Option<Box<Value>>,
}

enum Destination {
    Legacy,
    Create {
        workspace: Option<String>,
        title: String,
    },
    Continue(Box<worker::Worker>),
}

/// Only an authenticated live turn can reach this entry point. The scheduler
/// does not supply a submit/control payload, grant, or replacement prompt.
pub(super) async fn route(who: &Account, turn: Arc<Turn>, route: Route) -> Result<()> {
    if turn.scope != who.scope || turn.input["routing"] != true || turn.input["automatic"] != true {
        return Err(SCOPE.into());
    }
    let revising = matches!(&route, Route::Revise { .. });
    if let Some(review) = turn.input.get("review") {
        let Route::Revise { work, .. } = &route else {
            return Err(SCOPE.into());
        };
        if review["mode"] != "revise"
            || work["id"] != review["workId"]
            || work["revision"] != review["revision"]
            || work["runId"] != review["runId"]
            || work["sessionId"] != review["sessionId"]
        {
            return Err(EXPIRED.into());
        }
    }
    let mut origin = Handoff::new(turn, 0, bot::Mode::Once, None);
    match route {
        Route::Create {
            project,
            model,
            workspace,
            title,
        } => {
            if title.is_empty()
                || title.chars().any(char::is_control)
                || gateway::history::clean_label(&title) != title
            {
                return Err(INVALID.into());
            }
            origin.index = project;
            origin.model = model;
            origin.destination = Destination::Create { workspace, title };
        }
        Route::Continue { work, session } | Route::Revise { work, session } => {
            if revising {
                origin.revision_of = Some(Box::new(work.clone()));
            }
            let worker = worker::Worker::verify(&mut origin, work, session, false).await?;
            origin.destination = Destination::Continue(Box::new(worker));
        }
        Route::FollowUp { work, session } => {
            let worker = worker::Worker::verify(&mut origin, work, session, true).await?;
            database(who, move |db| mutate(db, |tx| worker.queue(tx, &origin))).await?;
            watch::terminal_event();
            return Ok(());
        }
    }
    Box::pin(dispatch::from_chat(who, origin)).await.map(|_| ())
}

impl Handoff {
    pub(super) fn new(
        turn: Arc<Turn>,
        index: usize,
        mode: bot::Mode,
        model: Option<String>,
    ) -> Self {
        Self {
            turn,
            index,
            model,
            mode,
            destination: Destination::Legacy,
            revision_of: None,
        }
    }

    pub(in crate::council) fn append_review(&self, message: &mut String) {
        if self.revision_of.is_some() {
            if self.turn.input.get("review").is_some() {
                review::append(&self.turn, message);
            } else {
                message.push_str("\nReturn a complete revised version of the existing result. Preserve the original. Keep its format unless the user asks for another.");
            }
        }
    }

    pub(in crate::council) fn title(&self) -> Option<&str> {
        match &self.destination {
            Destination::Create { title, .. } => Some(title),
            _ => None,
        }
    }

    fn instruction(&self) -> Result<String> {
        let text = self.turn.input["text"].as_str().ok_or(INVALID)?;
        let Some(prior) = &self.turn.prior else {
            return Ok(text.to_owned());
        };
        if prior.trim().is_empty() || discussion_only(prior) {
            return Err(INVALID.into());
        }
        // Neither the clarification question nor a generated task summary
        // is user input. Keep both user bodies verbatim, including whitespace.
        Ok(format!("{prior}\n\n{text}"))
    }

    pub(in crate::council) fn standalone(&self) -> bool {
        self.mode == bot::Mode::Once
    }

    pub(in crate::council) fn request(&self) -> Result<Value> {
        let turn = &self.turn;
        if turn.input["automatic"] != true {
            return Err(INVALID.into());
        }
        let mut req = json!({"op":"submit","requestId":Uuid::new_v4().to_string(),"nowMs":now(),
            "intent":"delegate","phase":"implement","accept":"","text":self.instruction()?});
        match &self.destination {
            Destination::Create {
                workspace: Some(cwd),
                ..
            } => req["cwd"] = json!(cwd),
            Destination::Continue(worker) => worker.submit(&mut req)?,
            _ => (),
        }
        // Pin new workers before policy selection. A continuation already has
        // a model bound to its session and must never be retargeted.
        if !matches!(self.destination, Destination::Continue(_)) {
            if let Some(model) = &self.model {
                if !items(&turn.input, "workerModels")?
                    .iter()
                    .any(|m| m == model)
                {
                    return Err(MODEL.into());
                }
            }
            req["model"] = json!(self.model.as_ref().unwrap_or(&turn.model));
        }
        if let Some(pid) = &turn.project {
            req["projectId"] = json!(pid);
        }
        // Original pointers, never model-facing text or an invented excerpt.
        if !items(&turn.input, "quotes")?.is_empty() {
            req["chatQuotes"] = turn.refs.clone();
        }
        Ok(req)
    }

    /// Resolve the temporary ordinal in the original snapshot, then require
    /// independent, unambiguous support from the user's text or fixed scope.
    /// Never infer an existing project from a similar title, a previous turn,
    /// or a model-supplied ID. A new job has a private workspace by default.
    pub(in crate::council) fn resolve(&self, tx: &Transaction<'_>, req: &mut Value) -> Result<()> {
        let turn = &self.turn;
        turn.check(tx)?;
        let cards = items(&turn.input, "cards")?;
        let selected = self
            .index
            .checked_sub(1)
            .map(|i| {
                cards
                    .get(i)
                    .filter(|c| c["kind"] == "project")
                    .ok_or(EXPIRED)
            })
            .transpose()?;
        let text = self.instruction()?;
        let project = if let Some(pid) = &turn.project {
            Some(pid.as_str())
        } else {
            let suggested = routing::suggest(
                tx,
                &json!({"op":"suggest","intent":"delegate","phase":"implement","text":text}),
            )?;
            if suggested["reason"] == "ambiguous" {
                return Err(UNCLEAR.into());
            }
            match (suggested["projectId"].as_str(), selected) {
                (None, None) => None,
                (Some(pid), Some(card)) if card["id"] == pid && turn.refs == json!([]) => {
                    Some(field(card, "id")?)
                }
                _ => return Err(UNCLEAR.into()),
            }
        };
        if let Some(pid) = project {
            let card = selected
                .or_else(|| {
                    cards
                        .iter()
                        .find(|c| c["kind"] == "project" && c["id"] == pid)
                })
                .ok_or(EXPIRED)?;
            let state = ledger::membership(tx)?;
            let current = active_project(&state, pid)?;
            if card["id"] != pid
                || card["revision"] != current["revision"]
                || card["title"] != current["name"]
            {
                return Err(EXPIRED.into());
            }
            req["projectId"] = pid.into();
        }
        self.check_target(tx, req)
    }

    // Admission already marked the message sent. Recheck the live grant and
    // its link, rather than treating a sent row as a new pending turn.
    pub(in crate::council) fn recheck(&self, tx: &Transaction<'_>, req: &Value) -> Result<()> {
        if matches!(self.destination, Destination::Legacy) {
            return Ok(());
        }
        let turn = &self.turn;
        turn.check_grant(tx)?;
        let linked:bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM council_chat_delegations WHERE message=? AND request=?)",
            params![turn.id, field(req,"requestId")?], |r| r.get(0),
        ).map_err(storage)?;
        if !linked || settings(tx)?.1 != turn.revision || page_epoch(tx)? != turn.epoch {
            return Err(EXPIRED.into());
        }
        review::check(tx, turn)?;
        self.check_target(tx, req)
    }

    fn check_target(&self, tx: &Transaction<'_>, req: &Value) -> Result<()> {
        match &self.destination {
            Destination::Create {
                workspace: Some(cwd),
                ..
            } => workspace::validate(cwd, &self.instruction()?),
            Destination::Continue(worker) => worker.check(tx, req),
            _ => Ok(()),
        }
    }

    pub(in crate::council) fn link(&self, tx: &Transaction<'_>, request: &str) -> Result<()> {
        // The same write transaction owns the fresh work, the receipt and
        // this link. A crash can never produce a second offer to start it.
        if tx
            .execute(
                "INSERT OR IGNORE INTO council_chat_delegations(message,request) VALUES(?,?)",
                params![self.turn.id, request],
            )
            .map_err(storage)?
            != 1
        {
            return Err(CONFLICT.into());
        }
        if let Some(work) = &self.revision_of {
            editions::reserve(tx, request, work, self.turn.input.get("review"))?;
        }
        self.mark_sent(tx)
    }

    fn mark_sent(&self, tx: &Transaction<'_>) -> Result<()> {
        if tx
            .execute(
                "UPDATE council_chat_messages SET state='sent' WHERE id=? AND state='pending'",
                [&self.turn.id],
            )
            .map_err(storage)?
            != 1
        {
            return Err(EXPIRED.into());
        }
        Ok(())
    }
}

// Resolve delivery from the real receipt, not from the model's reply. Leave
// the original message in place. Result entries already point back to it.
pub(super) fn project(db: &Connection, row: &mut Value) -> Result<()> {
    if row["role"] != "user" || !field(row, "id")?.starts_with("chat:") {
        return Ok(());
    }
    let found = db.prepare_cached("SELECT CASE WHEN e.status='failed' THEN 'failed' ELSE r.status END,e.id,e.title FROM council_chat_delegations d
        JOIN council_receipts r ON r.request_id=d.request
        LEFT JOIN council_entries e ON e.id=r.entry_id AND e.request_id=r.request_id AND e.kind='work'
           AND (e.session_id IS NULL OR (SELECT project_id FROM council_memberships WHERE session_id=e.session_id) IS e.project_id)
        WHERE d.message=? AND NOT EXISTS(SELECT 1 FROM council_chat_messages WHERE reply_to=d.message)").map_err(storage)?
        .query_row([field(row,"id")?],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<String>>(2)?))).optional().map_err(storage)?;
    if let Some((status, id, title)) = found {
        row["state"] = match status.as_str() {
            "accepted" => "sent",
            "failed" | "rejected" => "failed",
            "pending" => "pending",
            _ => "unknown",
        }
        .into();
        if let ("failed" | "rejected" | "unknown", Some(id), Some(title)) =
            (status.as_str(), id, title)
        {
            row["cards"] = json!([{"kind":"work","id":id,"title":title}]);
        }
    }
    Ok(())
}
