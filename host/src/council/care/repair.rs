//! Reservation only. No repair adapter is enabled by the observation protocol.
//! An adapter must hold the host's exclusive driver and check the account,
//! project, isolation and root-work budget in the same authoritative transaction.
//! Never deserialize a Grant from a client, model, or feedback record.

use super::*;

pub(crate) struct Grant<'a> {
    pub project_id: &'a str,
    pub duty_id: &'a str,
    pub revision: i64,
    pub incident_id: &'a str,
    pub expires_at_ms: i64,
    pub incident_micros: i64,
    pub verification_micros: i64,
    pub duty_micros: i64,
    pub account_24h_micros: i64,
    pub max_attempts: i64,
    pub cooldown_ms: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    Reserved,
    Known,
}

/// Call before a side effect, with the live grant (None means observe only).
/// `Known` is a lost receipt, never permission to send again. The caller must
/// commit its driver/dispatch claim atomically and recheck revocation before
/// execution. Charge the full upper bound here; no speculative refunds.
pub(crate) fn admit(
    tx: &Transaction<'_>,
    grant: Option<&Grant<'_>>,
    action_id: &str,
    upper_micros: i64,
    now_ms: i64,
) -> Result<Admission, String> {
    const BLOCKED: &str = "COUNCIL_BLOCKED";
    const LIMIT: &str = "COUNCIL_LIMIT";
    const DAY: i64 = 86_400_000;
    let g = grant.ok_or(BLOCKED)?;
    time(now_ms)?;
    if !valid_id(action_id) || g.expires_at_ms <= now_ms || g.cooldown_ms < 0 {
        return Err(BLOCKED.into());
    }
    let record = Record::load(tx, g.duty_id)?;
    let d = &record.duty;
    if d.definition.project_id != g.project_id
        || record.incident.as_deref() != Some(g.incident_id)
        || d.revision != g.revision
        || d.state != State::Active
        || d.health != Health::Deviated
        || d.coverage != Coverage::Fresh
        || record.watermark_ms > now_ms
        || !record.next_due().is_some_and(|due| due > now_ms)
    {
        return Err(BLOCKED.into());
    }
    let known = tx.query_row(
        "SELECT incident_id=?2 AND generation=?3 AND upper_micros=?4 FROM council_care_reservations WHERE action_id=?1",
        params![action_id, g.incident_id, g.revision, upper_micros], |r| r.get::<_, bool>(0),
    ).optional().map_err(storage)?;
    if let Some(same) = known {
        return if same {
            Ok(Admission::Known)
        } else {
            Err(CONFLICT.into())
        };
    }
    let evidence = d.last_check_ms.ok_or(BLOCKED)?;
    let (attempts, spent, held, previous, last_evidence): (i64, i64, i64, Option<i64>, Option<i64>) = tx.query_row(
        "SELECT count(*), coalesce(sum(upper_micros),0), coalesce(sum(verification_micros),0), max(at_ms), max(evidence_ms)
         FROM council_care_reservations WHERE incident_id=?1",
        [g.incident_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    ).map_err(storage)?;
    if last_evidence.is_some_and(|last| evidence <= last)
        || previous.is_some_and(|at| now_ms - at < g.cooldown_ms)
    {
        return Err(BLOCKED.into());
    }
    // Reserve verification once per incident, including across pause/resume.
    // Never release a larger existing hold on the strength of a new request.
    let additional = g.verification_micros.saturating_sub(held).max(0);
    let duty_spent: i64 = tx.query_row(
        "SELECT coalesce(sum(r.upper_micros+r.verification_micros),0) FROM council_care_reservations r
         JOIN council_care_incidents i ON i.id=r.incident_id WHERE i.duty_id=?1",
        [g.duty_id], |r| r.get(0),
    ).map_err(storage)?;
    let daily: i64 = tx.query_row(
        "SELECT coalesce(sum(upper_micros+verification_micros),0) FROM council_care_reservations WHERE at_ms>?1",
        [now_ms - DAY], |r| r.get(0),
    ).map_err(storage)?;
    // A verification hold can predate today's window. Preserve headroom for
    // those still open instead of silently treating them as released.
    let carried: i64 = tx.query_row(
        "SELECT coalesce(sum(r.verification_micros),0) FROM council_care_reservations r
         JOIN council_care_incidents i ON i.id=r.incident_id WHERE i.closed_ms IS NULL AND r.at_ms<=?1",
        [now_ms - DAY], |r| r.get(0),
    ).map_err(storage)?;
    let fits = |limit: i64, used: i64, reserve: i64| {
        i128::from(used) + i128::from(reserve) + i128::from(additional) + i128::from(upper_micros)
            <= i128::from(limit)
    };
    if upper_micros <= 0
        || g.verification_micros <= 0
        || attempts >= g.max_attempts
        || !fits(g.incident_micros, spent, held)
        || !fits(g.duty_micros, duty_spent, 0)
        || !fits(g.account_24h_micros, daily, carried)
    {
        return Err(LIMIT.into());
    }
    tx.execute(
        "INSERT INTO council_care_reservations(action_id,incident_id,generation,evidence_ms,at_ms,upper_micros,verification_micros)
         VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![action_id, g.incident_id, g.revision, evidence, now_ms, upper_micros, additional],
    ).map_err(storage)?;
    Ok(Admission::Reserved)
}
