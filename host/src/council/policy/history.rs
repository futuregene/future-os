//! Descriptive, host-local evidence for ordinary automatic routing. Deliberately
//! separate from policy_samples: a user's acceptance is not an independent pass
//! and can neither release an experiment nor grant permission to run one.
use super::{key, load, model_ref, storage, Policy, MAX_SAFE};
use crate::council::{attention, enabled, mutate, now, results};
use future_agent::rpc::council::tool_free_model;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};

#[cfg(test)]
mod tests;

const DAY: i64 = 86_400_000;
const MONTH: i64 = 30 * DAY;
const RETRY_MS: i64 = 5 * 60_000;
const BATCH: usize = 8;

struct Attempt {
    work: String,
    run: String,
    session: String,
    phase: String,
    limited: bool,
    model: Option<String>,
    cost: Option<i64>,
    checked: Option<i64>,
    outcome: String,
    observed: i64,
}

fn attempts(db: &Connection, at: i64, project: Option<&str>) -> Result<Vec<Attempt>, String> {
    let mut stmt = db
        .prepare_cached(include_str!("history.sql"))
        .map_err(storage)?;
    let rows = stmt
        .query_map(params![at, (at - MONTH).max(0), project], |row| {
            Ok(Attempt {
                work: row.get(0)?,
                run: row.get(1)?,
                session: row.get(2)?,
                phase: row.get(3)?,
                limited: row.get(4)?,
                model: row.get(5)?,
                cost: row.get(6)?,
                checked: row.get(7)?,
                outcome: row.get(8)?,
                observed: row.get(9)?,
            })
        })
        .map_err(storage)?;
    rows.collect::<rusqlite::Result<_>>().map_err(storage)
}

// Only the existing read-only accounting adapter can supply identity and cost.
// Never open the Agent DB during admission or hold the ledger writer across I/O.
pub(super) fn refresh(db: &mut Connection, at: i64) -> Result<(), String> {
    let policy = load(db)?;
    if policy.frozen || policy.learning == "off" || !enabled(db)? {
        return Ok(());
    }
    let mut pending = attempts(db, at, None)?;
    pending.retain(|a| a.model.is_none() && a.checked.is_none_or(|t| t <= at - RETRY_MS));
    pending.sort_by_key(|a| a.checked);
    pending.truncate(BATCH);
    if pending.is_empty() {
        return Ok(());
    }
    for a in &mut pending {
        if let Some((model, cost)) = results::telemetry(db, &a.run)? {
            a.model = Some(model);
            a.cost = cost;
        }
    }
    mutate(db, |tx| {
        if !enabled(tx)? || load(tx)?.revision != policy.revision {
            return Ok(());
        }
        let current = attempts(tx, at, None)?;
        for a in pending {
            if current.iter().any(|c| {
                c.work == a.work
                    && c.run == a.run
                    && c.session == a.session
                    && c.phase == a.phase
                    && c.model.is_none()
                    && c.checked == a.checked
            }) {
                tx.execute("INSERT INTO council_model_usage(work,run,model,cost,checked_ms) VALUES(?,?,?,?,?)
                    ON CONFLICT(work) DO UPDATE SET model=excluded.model,cost=excluded.cost,checked_ms=excluded.checked_ms
                    WHERE run=excluded.run AND model IS NULL", params![a.work,a.run,a.model,a.cost,at]).map_err(storage)?;
            }
        }
        Ok(())
    })
}

#[derive(Default)]
struct Stats {
    attempts: i64,
    failed: i64,
    rework: i64,
    verified: i64,
    known: i64,
    total: i64,
}

impl Stats {
    fn add(&mut self, a: &Attempt) {
        self.attempts += 1;
        match a.outcome.as_str() {
            "failed" => self.failed += 1,
            "rework" => self.rework += 1,
            "verified" => self.verified += 1,
            _ => (),
        }
        // At most 256 JS-safe bills fit in i64. Never serialize an imprecise
        // subtotal or use a partial bill as a price advantage.
        if let Some(cost) = a.cost.filter(|c| (0..=MAX_SAFE).contains(c)) {
            self.known += 1;
            self.total += cost;
        }
    }
}

pub(super) fn profiles(db: &Connection, at: i64) -> Result<Vec<Value>, String> {
    let policy = load(db)?;
    if policy.frozen || policy.learning == "off" || !enabled(db)? {
        return Ok(Vec::new());
    }
    let mut groups: BTreeMap<_, Stats> = BTreeMap::new();
    for a in attempts(db, at, None)? {
        if let Some(model) = a.model.as_ref().filter(|m| model_ref(m)) {
            groups
                .entry((model.clone(), a.phase.clone()))
                .or_default()
                .add(&a);
        }
    }
    Ok(groups
        .into_iter()
        .map(|((model, phase), s)| {
            let (known, total) = if s.total <= MAX_SAFE {
                (s.known, s.total)
            } else {
                (0, 0)
            };
            json!({"model":model,"phase":phase,"attempts":s.attempts,"failed":s.failed,
            "rework":s.rework,"verified":s.verified,"knownCosts":known,"totalCostMicros":total})
        })
        .collect())
}

// Compare a predeclared pair rather than fishing for the best-looking member
// of a large pool. At the minimum sample this requires at least 6/8 adverse
// decisions vs 0/8 with eight explicit acceptances. These are conservative
// routing thresholds on observational data, NOT a causal quality estimate.
fn prefer_alternate(base: &Stats, other: &Stats) -> bool {
    base.attempts >= 8
        && other.verified >= 8
        && (base.failed + base.rework) * 4 >= base.attempts * 3
        && other.failed + other.rework == 0
        && other.verified * 4 >= other.attempts * 3
        && base.known == base.attempts
        && other.known == other.attempts
        && i128::from(other.total) * i128::from(base.attempts)
            <= i128::from(base.total) * i128::from(other.attempts)
}

pub(super) fn preferred(
    db: &Connection,
    policy: &Policy,
    request: &Value,
    base: &str,
    allowed: impl Fn(&str) -> bool,
) -> Result<Option<String>, String> {
    let Ok(project) = key(request, "projectId") else {
        return Ok(None);
    };
    if policy.learning != "managed"
        || policy.frozen
        || request["intent"] != "delegate"
        || !tool_free_model(base)
        || policy
            .profiles
            .iter()
            .any(|p| p.model == base && p.local_only)
    {
        return Ok(None);
    }
    // Keep the same provider (data boundary) and tool capability. Never
    // oscillate by ranking against a previous pick: the configured first
    // candidate remains the anchor; one adverse alternate verdict vetoes it.
    let provider = base.split_once('/').map(|(p, _)| p);
    let Some(other) = policy.profiles.iter().find(|p| {
        p.model != base
            && !p.local_only
            && allowed(&p.model)
            && tool_free_model(&p.model)
            && p.model.split_once('/').map(|(p, _)| p) == provider
    }) else {
        return Ok(None);
    };
    let phase = key(request, "phase")?;
    // Any current trial owns this scope. Historical evidence survives settings
    // saves, so a refusal or revocation of this exact switch must survive too.
    // Only the separate permit path may authorize experimental traffic.
    let blocked: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM council_policy_trials
             WHERE project=?1 AND phase=?2 AND (policy_revision=?3
               OR (base=?4 AND challenger=?5 AND status IN ('rejected','revoked'))))
             OR NOT EXISTS(SELECT 1 FROM council_model_usage WHERE model IS NOT NULL)",
            params![project, phase, policy.revision, base, other.model],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if blocked || !enabled(db)? {
        return Ok(None);
    }
    let Some(limited) = db.query_row(
        "SELECT coalesce(?1,participation) IN ('lead','explore') FROM council_projects WHERE id=?2 AND paused=0
            AND NOT EXISTS(SELECT 1 FROM council_learning_changes WHERE project=?2 AND phase=?3 AND state='active')",
        params![attention::preference(db, project, phase)?, project, phase], |r| r.get::<_,bool>(0)).optional().map_err(storage)? else {
        return Ok(None);
    };
    let mut incumbent = Stats::default();
    let mut challenger = Stats::default();
    let mut seen = HashSet::new();
    // Let feedback settle for a full day and admit new evidence in daily
    // cohorts, not after every run. An alternate's regression vetoes it now,
    // even if there is a newer run in that session.
    let at = now();
    let cutoff = (at / DAY - 1) * DAY;
    for a in attempts(db, at, Some(project))? {
        if a.phase != phase || a.limited != limited {
            continue;
        }
        if matches!(a.outcome.as_str(), "failed" | "rework")
            && a.model.as_ref().is_none_or(|m| m == &other.model)
        {
            return Ok(None);
        }
        if a.observed > cutoff {
            continue;
        }
        // Do not take a biased decision while reconciliation is incomplete.
        let Some(model) = a.model.as_deref() else {
            return Ok(None);
        };
        if !seen.insert(a.session.clone()) {
            continue;
        }
        if model == base {
            incumbent.add(&a);
        }
        if model == other.model {
            challenger.add(&a);
        }
    }
    Ok(prefer_alternate(&incumbent, &challenger).then(|| other.model.clone()))
}
