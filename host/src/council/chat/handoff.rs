//! One unified send may yield one ordinary Council submit. Only the live
//! model turn owns this capability; no serialized client or card can mint it.
use super::*;
use std::sync::Arc;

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
        "just remember",
        "note to self:",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

pub(in crate::council) struct Handoff {
    turn: Arc<Turn>,
    index: usize,
    mode: bot::Mode,
}

impl Handoff {
    pub(super) fn new(turn: Arc<Turn>, index: usize, mode: bot::Mode) -> Self {
        Self { turn, index, mode }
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
            "intent":"delegate","phase":"implement","accept":"","text":turn.input["text"]});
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
        let text = turn.input["text"].as_str().ok_or(INVALID)?;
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
        Ok(())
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
