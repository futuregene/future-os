//! Terminal observations are host facts, not mutation parameters. Never infer
//! the actual executor from a request or an acceptance from a successful run.

use super::{experiments, key, load, model_ref, number, phase, storage, Policy, CONFLICT, INVALID};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::Value;

/// `rootId`, if supplied by the trusted adapter, identifies one independently
/// judged delivery (all attempts, one billing unit); required for holdout credit.
/// A routine run without that evidence is only a discovery observation.
pub(crate) fn reflect_in(tx: &Transaction<'_>, observation: &Value) -> Result<(), String> {
    if observation["origin"] == "maintenance" {
        return Ok(());
    }
    let policy = load(tx)?;
    if policy.learning != "off" {
        record(tx, &policy, observation)?;
    }
    Ok(())
}

struct Previous {
    project: String,
    phase: String,
    model: String,
    root: Option<String>,
    outcome: String,
    cost: Option<i64>,
    watermark: i64,
    basis: Option<String>,
}

fn record(tx: &Transaction<'_>, policy: &Policy, obs: &Value) -> Result<(), String> {
    let run = key(obs, "runId")?;
    let project = key(obs, "projectId")?;
    let role = key(obs, "phase")?;
    let model = key(obs, "model")?;
    let outcome = key(obs, "outcome")?;
    let at = number(obs, "atMs")?;
    let root = obs.get("rootId").map(|_| key(obs, "rootId")).transpose()?;
    let cost = obs
        .get("costMicros")
        .map(|_| number(obs, "costMicros"))
        .transpose()?;
    if !model_ref(model)
        || !phase(role)
        || !matches!(outcome, "verified" | "failed" | "unknown" | "rework")
    {
        return Err(INVALID.into());
    }
    let previous = tx
        .query_row(
            "SELECT * FROM council_policy_samples WHERE run=?",
            [run],
            |r| {
                Ok(Previous {
                    project: r.get("project")?,
                    phase: r.get("phase")?,
                    model: r.get("model")?,
                    root: r.get("root")?,
                    outcome: r.get("outcome")?,
                    cost: r.get("cost")?,
                    watermark: r.get("watermark")?,
                    basis: r.get("basis")?,
                })
            },
        )
        .optional()
        .map_err(storage)?;
    if let Some(old) = &previous {
        if project != old.project
            || role != old.phase
            || model != old.model
            || root != old.root.as_deref()
        {
            return Err(CONFLICT.into());
        }
        if at < old.watermark {
            return Ok(());
        }
        if outcome == old.outcome && cost == old.cost {
            // A newer confirmation closes the gap to delayed corrections but
            // must not extend the review window or become a new sample.
            if at > old.watermark {
                tx.execute(
                    "UPDATE council_policy_samples SET watermark=? WHERE run=?",
                    params![at, run],
                )
                .map_err(storage)?;
            }
            return Ok(());
        }
        if at == old.watermark {
            return Err(CONFLICT.into());
        }
    }
    super::tick(tx, at)?;
    if let Some(root) = root {
        let duplicate: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM council_policy_samples WHERE root=? AND run<>?)",
                params![root, run],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if duplicate {
            return Err(CONFLICT.into());
        }
        let assignment = tx
            .query_row(
                "SELECT a.trial, (t.project=?2 AND t.phase=?3 AND a.admitted<=?4),
                    (a.model<>?5 OR (t.challenger=?5 AND ?6 IN ('failed','rework')))
             FROM council_policy_assignments a JOIN council_policy_trials t ON a.trial=t.id
             WHERE a.root=?1",
                params![root, project, role, at, model, outcome],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()
            .map_err(storage)?;
        if let Some((trial, in_scope, regression)) = assignment {
            if !in_scope {
                return Err(CONFLICT.into());
            }
            if regression {
                tx.execute(
                    "UPDATE council_policy_trials SET status='revoked', revision=revision+1,
                        reason='mismatch or regression / 执行不符或退化'
                     WHERE id=? AND status IN ('shadow','trial','stable')",
                    [trial],
                )
                .map_err(storage)?;
            }
        }
    }
    // Late corrections to the discovery set or a released holdout invalidate
    // the original judgment. Keep the evidence; never count another run.
    if let Some(old) = &previous {
        tx.execute("UPDATE council_policy_trials SET status='revoked',reason='corrected evidence / 证据更正',revision=revision+1
            WHERE (id=? AND status IN ('candidate','shadow','trial','stable'))
              OR (status='stable' AND id IN (SELECT trial FROM council_policy_assignments WHERE root=? AND stage='trial'))",
            params![old.basis,root]).map_err(storage)?;
    }
    tx.execute("INSERT INTO council_policy_samples(run,project,phase,model,policy_revision,outcome,cost,observed,root,watermark)
        VALUES(?,?,?,?,?,?,?,?,?,?8) ON CONFLICT(run) DO UPDATE SET outcome=excluded.outcome,cost=excluded.cost,
        observed=excluded.observed,watermark=excluded.watermark",
        params![run,project,role,model,policy.revision,outcome,cost,at,root]).map_err(storage)?;
    if policy.experiments_allowed() {
        discover(tx, policy, obs)?;
    }
    Ok(())
}

// The observation set is intentionally not the release set. Repeated quality
// issues can justify a review even when no billing adapter exists. Never claim
// a cost advantage from missing bills or from a zero denominator.
struct History {
    runs: Vec<String>,
    verified: i64,
    cost: Option<i64>,
}

impl History {
    fn label(&self) -> String {
        let bill = self.cost.map_or_else(|| "?".into(), |n| n.to_string());
        format!("{}/4 · {bill} µ", self.verified)
    }
}

fn discover(db: &Connection, policy: &Policy, obs: &Value) -> Result<(), String> {
    let project = key(obs, "projectId")?;
    let role = key(obs, "phase")?;
    let mut pool = policy
        .profiles
        .iter()
        .filter(|p| p.phases.iter().any(|s| s == role));
    let Some(base) = pool.next() else {
        return Ok(());
    };
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM council_policy_trials
            WHERE project=? AND phase=? AND policy_revision=?)",
            params![project, role, policy.revision],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if exists {
        return Ok(());
    }
    let mut stmt = db
        .prepare(
            "SELECT run,outcome,cost FROM council_policy_samples s
          WHERE project=? AND phase=? AND policy_revision=? AND model=? AND observed BETWEEN ? AND ?
          AND basis IS NULL AND NOT EXISTS(SELECT 1 FROM council_policy_assignments a WHERE a.root=s.root)
          ORDER BY observed DESC,run LIMIT 4",
        )
        .map_err(storage)?;
    let now = number(obs, "atMs")?;
    let mut history = |model: &str| -> Result<Option<History>, String> {
        let mut rows = stmt
            .query(params![
                project,
                role,
                policy.revision,
                model,
                now - 30 * 86_400_000_i64,
                now
            ])
            .map_err(storage)?;
        let mut h = History {
            runs: Vec::new(),
            verified: 0,
            cost: Some(0),
        };
        while let Some(r) = rows.next().map_err(storage)? {
            let result: String = r.get(1).map_err(storage)?;
            if result == "unknown" {
                return Ok(None);
            }
            h.runs.push(r.get(0).map_err(storage)?);
            h.verified += i64::from(result == "verified");
            h.cost = h
                .cost
                .zip(r.get::<_, Option<i64>>(2).map_err(storage)?)
                .map(|(sum, n)| sum + n);
        }
        Ok((h.runs.len() == 4).then_some(h))
    };
    let Some(a) = history(&base.model)? else {
        return Ok(());
    };
    for other in pool {
        let Some(b) = history(&other.model)? else {
            continue;
        };
        let cheaper = matches!((a.cost,b.cost), (Some(x),Some(y)) if x>0 && a.verified>0 && y*a.verified*10<=x*b.verified*9);
        if b.verified == 4 && (a.verified <= 2 || cheaper) {
            let comparison = format!("A {}, B {}", a.label(), b.label());
            let id = experiments::propose(db, policy, obs, &base.model, &other.model, &comparison)?;
            for run in a.runs.iter().chain(&b.runs) {
                db.execute(
                    "UPDATE council_policy_samples SET basis=? WHERE run=?",
                    params![id, run],
                )
                .map_err(storage)?;
            }
            break;
        }
    }
    Ok(())
}
