//! Only a run from the host's own snapshot may be reused. Neither a session
//! title nor a previous Council membership is evidence of a live handoff.
use super::*;

pub(super) struct Worker {
    work: Value,
    stamp: Option<String>,
    probe: gateway::WorkProbe,
}

impl Worker {
    pub(super) async fn verify(
        origin: &mut Handoff,
        work: Value,
        session: Value,
        active: bool,
    ) -> Result<Self> {
        let sid = field(&work, "sessionId")?;
        let run = field(&work, "runId")?;
        let limits = &work["control"];
        if work["kind"] != "work"
            || work["folded"] != false
            || session["id"] != sid
            || session["runId"] != run
            || session["status"] != if active { "running" } else { "completed" }
            || !session["question"].is_null()
            || limits["active"] != active
            || limits["paused"] != false
            || !limits["stop"].is_null()
            || !limits["pending"].is_null()
        {
            return Err(EXPIRED.into());
        }
        if let Some(pid) = work["projectId"].as_str() {
            origin.index = items(&origin.turn.input, "cards")?
                .iter()
                .position(|row| row["kind"] == "project" && row["id"] == pid)
                .ok_or(UNCLEAR)?
                + 1;
        }
        let stamp = if active {
            // Notes cannot carry live quote references. Never flatten quotes
            // into instructions, or omit them silently on later delivery.
            if origin.turn.refs != json!([]) {
                return Err(SCOPE.into());
            }
            None
        } else {
            Some(field(&session, "submitStamp")?.to_owned())
        };
        let probe = gateway::work_probe(sid, run).await?;
        if probe.active != active || (!active && (!probe.ended || probe.stamp.is_none())) {
            return Err(EXPIRED.into());
        }
        // A manual Council submission to a user's existing chat also has a
        // ledger run. It does not make that chat a Council-created worker.
        let state = crate::agent_bridge::get_session_state(sid.to_owned())
            .await
            .map_err(|_| EXPIRED)?;
        let state: future_rpc::payloads::GetStatePayload =
            serde_json::from_value(state).map_err(|_| EXPIRED)?;
        let source = &state.source_meta;
        if state.session_id.as_deref() != Some(sid)
            || state.created_by != "council"
            || state.parent_session_id.is_some()
            || field(source, "councilCreation").is_err()
            || source["initialCwd"] != state.cwd
            || session["cwd"] != state.cwd
            || source["initialModel"] != state.model
            || session["model"] != state.model
            || !future_agent::rpc::council::bounded(&state)
            || (state.permission_level == "workspace"
                && (source["autoSandbox"] != true || state.sandbox_tier.as_deref() != Some("auto")))
            || !state.pending_approvals.is_empty()
            || state.queued_count != 0
            || !state.queued_runs.is_empty()
            || state.event_journal_error.is_some()
            || state.interrupted_run.is_some()
            || (active
                && !state.active_run.is_some_and(|r| {
                    r.run_id == run && matches!(r.state.as_str(), "starting" | "running")
                }))
        {
            return Err(SCOPE.into());
        }
        Ok(Self { work, stamp, probe })
    }

    pub(super) fn submit(&self, req: &mut Value) -> Result<()> {
        let limits = &self.work["control"];
        req["sessionId"] = self.work["sessionId"].clone();
        req["sessionStamp"] = self.stamp.as_deref().ok_or(CONFLICT)?.into();
        req["phase"] = limits["phase"].clone();
        req["involvement"] = limits["mode"].clone();
        if limits["readOnly"] == true {
            req["intent"] = "explore".into();
        }
        Ok(())
    }

    /// Repeat under the final submit lock. A later pause, changed mode, moved
    /// session, replacement run or unknown dispatch invalidates the snapshot.
    pub(super) fn check(&self, tx: &Transaction<'_>, req: &Value) -> Result<()> {
        let work = &self.work;
        let limits = &work["control"];
        let sid = field(work, "sessionId")?;
        if work["projectId"] != req["projectId"]
            || req["sessionId"] != sid
            || binding::submit_stamp(tx, req)? != self.probe.stamp
        {
            return Err(SCOPE.into());
        }
        let valid: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM council_bound_runs b
             JOIN council_entries e ON e.id=b.work AND NOT e.folded
             JOIN council_controls c ON c.work=b.work AND NOT c.paused AND c.stop IS NULL
             JOIN council_turn_limits t ON t.request=b.request
             JOIN council_binding_context x ON x.session=b.session AND x.project IS b.project
             WHERE b.work=? AND b.session=? AND b.run=? AND b.project IS ? AND b.revision=? AND b.status=?
             AND b.status IN ('accepted','delivered','verified','rework')
             AND c.version=? AND c.mode=? AND t.phase=? AND t.read_only=?
             AND NOT EXISTS(SELECT 1 FROM council_notes WHERE work=b.work)
             AND NOT EXISTS(SELECT 1 FROM council_receipts r WHERE r.session_id=b.session
                 AND r.status='accepted' AND r.rowid>(SELECT rowid FROM council_receipts WHERE request_id=b.request)))",
            params![field(work,"id")?, sid, field(work,"runId")?, work["projectId"].as_str(),
                work["revision"].as_i64(),field(work,"status")?, limits["version"].as_i64(),
                field(limits,"mode")?,field(limits,"phase")?,limits["readOnly"].as_bool()], |r| r.get(0)
        ).map_err(storage)?;
        if !valid {
            return Err(CONFLICT.into());
        }
        dispatch::check_confirmed(tx, sid, field(req, "requestId")?)?;
        binding::history(tx, sid, work["projectId"].as_str())
    }

    pub(super) fn queue(&self, tx: &Transaction<'_>, origin: &Handoff) -> Result<()> {
        let mut req = origin.request()?;
        origin.resolve(tx, &mut req)?;
        if !self.probe.active || req.get("chatQuotes").is_some() {
            return Err(SCOPE.into());
        }
        req["op"] = "controlWork".into();
        req["action"] = "supplement".into();
        for key in ["id", "sessionId", "runId", "revision"] {
            req[key] = self.work[key].clone();
        }
        req["version"] = self.work["control"]["version"].clone();
        self.check(tx, &req)?;
        control::supplement(tx, &req, &self.probe.environment, &origin.turn.id)?;
        origin.mark_sent(tx)
    }
}
