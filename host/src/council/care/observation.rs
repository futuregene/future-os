use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report<'a> {
    source_id: &'a str,
    event_id: &'a str,
    at_ms: i64,
    target: &'a str,
    window_id: &'a str,
    outcome: &'a str,
    evidence: &'a str,
}

impl Report<'_> {
    fn validate(&self) -> Result<(), String> {
        time(self.at_ms)?;
        if !valid_id(self.source_id)
            || !valid_id(self.event_id)
            || !valid_id(self.window_id)
            || !valid_text(self.target, 1024)
            || !matches!(self.outcome, "pass" | "fail" | "hardFail" | "unknown")
            || !(valid_text(self.evidence, 4096)
                || (self.outcome == "unknown" && self.evidence.is_empty()))
        {
            return Err(INVALID.into());
        }
        Ok(())
    }

    fn duplicate(&self, tx: &Transaction<'_>) -> Result<bool, String> {
        let same = tx.query_row(
            "SELECT measured_ms=?3 AND target=?4 AND window_id=?5 AND outcome=?6 AND evidence=?7
             FROM council_care_reports WHERE source_id=?1 AND event_id=?2",
            params![self.source_id, self.event_id, self.at_ms, self.target, self.window_id, self.outcome, self.evidence],
            |r| r.get::<_, bool>(0),
        ).optional().map_err(storage)?;
        match same {
            None => Ok(false),
            Some(true) => Ok(true),
            Some(false) => Err(CONFLICT.into()),
        }
    }

    fn record(&self, tx: &Transaction<'_>, record: &Record) -> Result<bool, String> {
        // A corrected hard failure can revoke a pass from the same run.
        // It cannot vote twice or turn a repeat pass into a new measurement.
        let repeated: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM council_care_reports
             WHERE source_id=?1 AND target=?2 AND window_id=?3
             AND (?4<>'hardFail' OR outcome='hardFail'))",
                params![self.source_id, self.target, self.window_id, self.outcome],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let disposition = if repeated {
            "duplicate"
        } else if self.at_ms <= record.observation_cursor() {
            "late"
        } else {
            "current"
        };
        tx.execute(
            "INSERT INTO council_care_reports(source_id,event_id,duty_id,generation,target,window_id,measured_ms,outcome,evidence,disposition)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![self.source_id, self.event_id, record.duty.id, record.duty.revision, self.target,
                    self.window_id, self.at_ms, self.outcome, self.evidence, disposition],
        ).map_err(storage)?;
        Ok(disposition == "current")
    }
}

impl Record {
    // Evidence is valid through the inclusive freshness boundary. An active
    // duty awaiting its first report has only a baseline grace period.
    fn stale_at(&self) -> Option<i64> {
        let start = match self.duty.coverage {
            Coverage::Baseline => self.since_ms,
            Coverage::Fresh => self.duty.last_check_ms?,
            Coverage::Missing => return None,
        };
        Some(start + self.duty.definition.freshness_ms + 1)
    }

    pub(super) fn next_due(&self) -> Option<i64> {
        let expires = self.duty.definition.expires_at_ms;
        match self.duty.state {
            State::Expired | State::Ended => None,
            State::Paused | State::Draft => Some(expires),
            State::Active => [Some(expires), self.stale_at(), self.recover_at_ms]
                .into_iter()
                .flatten()
                .min(),
        }
    }

    fn gap(&mut self, tx: &Transaction<'_>, start: i64) -> Result<(), String> {
        if self.duty.coverage != Coverage::Missing {
            tx.execute(
                "INSERT INTO council_care_gaps(duty_id,generation,start_ms) VALUES (?1,?2,?3)",
                params![self.duty.id, self.duty.revision, start],
            )
            .map_err(storage)?;
        }
        self.duty.coverage = Coverage::Missing;
        self.duty.health = Health::Unknown;
        self.recover_at_ms = None;
        Ok(())
    }

    pub(super) fn end_gap(&self, tx: &Transaction<'_>, now: i64) -> Result<(), String> {
        tx.execute(
            "UPDATE council_care_gaps SET end_ms=?2 WHERE duty_id=?1 AND end_ms IS NULL",
            params![self.duty.id, now],
        )
        .map_err(storage)?;
        Ok(())
    }

    pub(super) fn account_for_silence(
        &mut self,
        tx: &Transaction<'_>,
        now: i64,
    ) -> Result<(), String> {
        if self.duty.state == State::Active {
            if let Some(start) = self.stale_at().filter(|&start| start <= now) {
                self.gap(tx, start)?;
            }
        }
        Ok(())
    }

    fn fail(&mut self, tx: &Transaction<'_>, report: &Report<'_>) -> Result<(), String> {
        self.recover_at_ms = None;
        if self.incident.is_none() {
            if report.outcome == "fail" && self.duty.health != Health::Suspect {
                self.duty.health = Health::Suspect;
                return Ok(());
            }
            let id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO council_care_incidents(id,duty_id,generation,prior_id,opened_ms,evidence)
                 VALUES (?1,?2,?3,(SELECT id FROM council_care_incidents WHERE duty_id=?2 ORDER BY opened_ms DESC LIMIT 1),?4,?5)",
                params![id, self.duty.id, self.duty.revision, report.at_ms, report.evidence],
            ).map_err(storage)?;
            self.incident = Some(id);
        }
        self.duty.health = Health::Deviated;
        Ok(())
    }

    fn pass(&mut self, at: i64) {
        if self.incident.is_none() {
            self.duty.health = Health::Healthy;
        } else {
            if self.duty.health == Health::Recovering && self.recover_at_ms.is_none() {
                // The v1 wire format has one duration. Scale the drill's 2:5
                // observation/freshness interval, rounding up, starting only
                // after the second independent pass. A third pass can't move it.
                let hold = (2 * self.duty.definition.freshness_ms + 4) / 5;
                self.recover_at_ms = Some(at + hold);
            }
            self.duty.health = Health::Recovering;
        }
    }

    fn measure(
        &mut self,
        tx: &Transaction<'_>,
        report: &Report<'_>,
        received_ms: i64,
    ) -> Result<(), String> {
        let at = report.at_ms;
        // A new report may be the first wakeup since the host went offline.
        self.account_for_silence(tx, at)?;
        self.watermark_ms = self.watermark_ms.max(at);
        self.duty.last_check_ms = Some(at);
        self.duty.evidence = (!report.evidence.is_empty()).then(|| report.evidence.to_owned());
        if report.outcome == "unknown" {
            return self.gap(tx, at);
        }
        // A gap already reported while waiting for patrol ends on inspection,
        // not at a measurement that may even predate the start of the gap.
        if self.pending_run_cursor_ms.is_some() {
            self.pending_run_cursor_ms = Some(at);
            self.end_gap(tx, received_ms)?;
        } else {
            self.end_gap(tx, at)?;
        }
        self.duty.coverage = Coverage::Fresh;
        if report.outcome == "pass" {
            self.pass(at);
        } else {
            self.fail(tx, report)?;
        }
        Ok(())
    }

    pub(super) fn measure_run(
        &mut self,
        tx: &Transaction<'_>,
        run: &str,
        at_ms: i64,
        received_ms: i64,
        failed: bool,
    ) -> Result<bool, String> {
        // This is only a run-completion predicate. No model output, error
        // string, client verdict or build identifier is evidence for it.
        let source = self.duty.definition.source_id.clone();
        let report = Report {
            source_id: &source,
            event_id: &format!("run-health/{run}"),
            at_ms,
            target: run_health::TARGET,
            window_id: run,
            outcome: if failed { "hardFail" } else { "pass" },
            evidence: if failed {
                "运行失败、中断或取消。请查看原会话，未自动重试。 / Run failed, stopped or was cancelled. Check the conversation. No automatic retry."
            } else {
                "运行正常结束，未检查成果质量。 / Run completed. Output quality was not checked."
            },
        };
        if report.validate().is_err() || report.duplicate(tx)? || !report.record(tx, self)? {
            return Ok(false);
        }
        self.measure(tx, &report, received_ms)?;
        Ok(true)
    }

    fn advance(&mut self, tx: &Transaction<'_>, now: i64) -> Result<(), String> {
        let expires = self.duty.definition.expires_at_ms;
        self.account_for_silence(tx, now.min(expires))?;
        if now >= expires {
            return self.transition(tx, State::Expired, expires);
        }
        // Expiry and stale evidence always win over a missed recovery timer.
        if self.recover_at_ms.is_some_and(|due| now >= due) {
            let id = self.incident.take().ok_or(STORAGE)?;
            let count = tx.execute(
                "UPDATE council_care_incidents SET closed_ms=?2,recovery_evidence=?3 WHERE id=?1 AND closed_ms IS NULL",
                params![id, now, self.duty.evidence],
            ).map_err(storage)?;
            if count != 1 {
                return Err(STORAGE.into());
            }
            self.recover_at_ms = None;
            self.duty.health = Health::Healthy;
        }
        self.watermark_ms = now;
        self.persist(tx)
    }
}

/// Trusted adapter only. `atMs` is the measurement time, never the time a
/// client fetched a session. A run finishing is not itself evidence of a pass.
pub(crate) fn observe(db: &mut Connection, event: &Value) -> Result<(), String> {
    let report = Report::deserialize(event).map_err(|_| INVALID)?;
    report.validate()?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let data = tx
        .query_row(
            "SELECT record FROM council_care_duties WHERE active_source=?1 AND active_target=?2",
            params![report.source_id, report.target],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .map_err(storage)?;
    let Some(data) = data else {
        return Ok(());
    };
    let mut record = Record::parse(&data)?;
    // A human can report a failed build with any name, even "run-health".
    // Only the bound host terminal check below can assess this predicate.
    if record.duty.definition.check == run_health::CHECK {
        return Ok(());
    }
    if report.at_ms >= record.duty.definition.expires_at_ms {
        record.advance(&tx, report.at_ms)?;
    } else if report.at_ms > record.since_ms
        && !report.duplicate(&tx)?
        && report.record(&tx, &record)?
    {
        record.measure(&tx, &report, report.at_ms)?;
        record.persist(&tx)?;
    }
    tx.commit().map_err(storage)
}

/// No write transaction without deadlines or enrolled run checks. Inspect
/// terminal observations before timers so a new failure wins over recovery.
pub(crate) fn tick(db: &mut Connection, now_ms: i64) -> Result<(), String> {
    time(now_ms)?;
    if !db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM council_care_duties WHERE due_ms<=?1)
                 OR EXISTS(SELECT 1 FROM council_care_patrol)",
            [now_ms],
            |r| r.get::<_, bool>(0),
        )
        .map_err(storage)?
    {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(storage)?;
    let inspected = run_health::patrol(&tx, now_ms)?;
    let due = tx
        .prepare("SELECT record FROM council_care_duties WHERE due_ms<=?1")
        .map_err(storage)?
        .query_map([now_ms], |r| r.get::<_, String>(0))
        .map_err(storage)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(storage)?;
    for data in due {
        let mut record = Record::parse(&data)?;
        // A busy rotation can delay confirmation, never revocation or staleness.
        if record.duty.definition.check == run_health::CHECK
            && record.duty.state == State::Active
            && now_ms < record.duty.definition.expires_at_ms
            && !inspected.contains(&record.duty.id)
        {
            if record.stale_at().is_none_or(|at| at > now_ms) {
                continue;
            }
            record.pending_run_cursor_ms = Some(record.observation_cursor());
        }
        record.advance(&tx, now_ms)?;
    }
    tx.commit().map_err(storage)
}
