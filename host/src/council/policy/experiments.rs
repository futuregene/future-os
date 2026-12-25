//! Host-owned release gates for one built-in, reversible ranking change.
//! Counterfactual replay and shadow disagreements are never scored as wins.

use super::{key, number, storage, token, Permit, Policy, BLOCKED, CONFLICT, MAX_SAFE};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use uuid::Uuid;

const DAY: i64 = 86_400_000;
const SHADOW: i64 = 4;
const PER_ARM: i64 = 32;
const REOPEN_WINDOW: i64 = 7 * DAY;
const LIFETIME: i64 = 30 * DAY;

pub(super) struct Trial {
    id: String,
    revision: i64,
    policy_revision: i64,
    pub(super) project: String,
    pub(super) phase: String,
    pub(super) base: String,
    pub(super) challenger: String,
    status: String,
    reason: String,
    created: i64,
    expires: i64,
    environment: Option<String>,
    comparison: String,
}

fn read(row: &Row<'_>) -> rusqlite::Result<Trial> {
    Ok(Trial {
        id: row.get("id")?,
        revision: row.get("revision")?,
        policy_revision: row.get("policy_revision")?,
        project: row.get("project")?,
        phase: row.get("phase")?,
        base: row.get("base")?,
        challenger: row.get("challenger")?,
        status: row.get("status")?,
        reason: row.get("reason")?,
        created: row.get("created")?,
        expires: row.get("expires")?,
        environment: row.get("environment")?,
        comparison: row.get("comparison")?,
    })
}

pub(super) fn get(db: &Connection, id: &str) -> Result<Trial, String> {
    db.query_row("SELECT * FROM council_policy_trials WHERE id=?", [id], read)
        .optional()
        .map_err(storage)?
        .ok_or_else(|| CONFLICT.into())
}

pub(super) fn propose(
    db: &Connection,
    policy: &Policy,
    event: &Value,
    base: &str,
    challenger: &str,
    comparison: &str,
) -> Result<String, String> {
    let now = number(event, "atMs")?;
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO council_policy_trials(id,policy_revision,project,phase,base,challenger,status,reason,created,expires,comparison)
         VALUES(?,?,?,?,?,?,'candidate','historical / 历史观察',?,?,?)",
        params![id, policy.revision, key(event,"projectId")?, key(event,"phase")?,
                base, challenger, now, now+LIFETIME, comparison],
    ).map_err(storage)?;
    Ok(id)
}

/// Settings are versioned independently from a trial's progress. Once revoked,
/// old approvals can never become active again by toggling a setting back.
pub(super) fn invalidate(db: &Connection, pin: bool, revision: i64) -> Result<(), String> {
    db.execute("UPDATE council_policy_trials SET status='revoked', reason='policy changed / 设置变更', revision=revision+1
        WHERE status IN ('candidate','shadow','trial') OR (status='stable' AND NOT ?)",[pin]).map_err(storage)?;
    if pin {
        db.execute(
            "UPDATE council_policy_trials SET policy_revision=?, revision=revision+1
             WHERE status='stable'",
            [revision],
        )
        .map_err(storage)?;
    }
    Ok(())
}

pub(super) fn expire(db: &Connection, now: i64) -> Result<(), String> {
    db.execute("UPDATE council_policy_trials SET status='revoked',reason='expired / 已到期',revision=revision+1
        WHERE status IN ('candidate','shadow','trial','stable') AND expires<=?",[now]).map_err(storage)?;
    Ok(())
}

#[derive(Default)]
struct Arm {
    total: i64,
    verified: i64,
    complete: i64,
    cost: i64,
    latest: i64,
}

impl Arm {
    fn label(&self) -> String {
        let cost = if self.complete == self.total && self.total != 0 {
            self.cost.to_string()
        } else {
            "?".into()
        };
        format!("{}/{} · {} µ", self.verified, self.total, cost)
    }
}

fn stats(db: &Connection, t: &Trial) -> Result<(i64, Arm, Arm), String> {
    let mut shadow = 0;
    let mut baseline = Arm::default();
    let mut candidate = Arm::default();
    let mut stmt = db
        .prepare(
            "SELECT a.stage,a.model,COUNT(*),COUNT(*) FILTER (WHERE s.outcome='verified'),
        COUNT(*) FILTER (WHERE s.outcome IN ('verified','failed','rework') AND s.cost IS NOT NULL),
        COALESCE(SUM(s.cost),0), COALESCE(MAX(s.observed),0)
        FROM council_policy_assignments a LEFT JOIN council_policy_samples s ON s.root=a.root
        WHERE a.trial=? AND a.stage IN ('shadow','trial') GROUP BY a.stage,a.model",
        )
        .map_err(storage)?;
    let rows = stmt
        .query_map([&t.id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                Arm {
                    total: r.get(2)?,
                    verified: r.get(3)?,
                    complete: r.get(4)?,
                    cost: r.get(5)?,
                    latest: r.get(6)?,
                },
            ))
        })
        .map_err(storage)?;
    for row in rows {
        let (stage, model, arm) = row.map_err(storage)?;
        if stage == "shadow" {
            shadow += arm.total;
        } else if model == t.base {
            baseline = arm;
        } else if model == t.challenger {
            candidate = arm;
        }
    }
    Ok((shadow, baseline, candidate))
}

// No automatic promotion. A manual release still needs a complete, balanced
// holdout, zero candidate regressions, and >=10% lower actual cost per verified
// delivery (all attempts included). Never score sparse, pending or unbilled work.
fn passes(a: &Arm, b: &Arm, now: i64) -> bool {
    a.total == PER_ARM
        && b.total == PER_ARM
        && a.complete == PER_ARM
        && b.complete == PER_ARM
        && a.verified > 0
        && b.verified == PER_ARM
        && a.cost > 0
        && a.latest.max(b.latest) + REOPEN_WINDOW <= now
        && i128::from(b.cost) * i128::from(a.verified) * 10
            <= i128::from(a.cost) * i128::from(b.verified) * 9
}

pub(super) fn list(db: &Connection) -> Result<Vec<Value>, String> {
    let mut stmt = db
        .prepare(
            "SELECT * FROM council_policy_trials
         ORDER BY status IN ('rejected','revoked'),created DESC,id",
        )
        .map_err(storage)?;
    let rows = stmt.query_map([], read).map_err(storage)?;
    let mut trials = Vec::new();
    for row in rows {
        let t = row.map_err(storage)?;
        let (shadow, a, b) = stats(db, &t)?;
        let title = format!("{} · {} → {}", t.phase, t.base, t.challenger);
        let evidence = format!(
            "{} · {} · shadow/影子 {shadow}/{SHADOW} · verified/通过 A {} B {} · \
             gate/门槛 {PER_ARM}×2, B 100%, cost/成本 −10%, 7d · expiry/到期(ms) {}",
            t.reason,
            t.comparison,
            a.label(),
            b.label(),
            t.expires,
        );
        trials.push(json!({"id":t.id,"projectId":t.project,"revision":t.revision,"title":title,"status":t.status,"evidence":evidence}));
    }
    Ok(trials)
}

pub(super) fn control(
    db: &Connection,
    policy: &Policy,
    request: &Value,
    id: &str,
    now: i64,
) -> Result<(), String> {
    let t = get(db, id)?;
    if t.revision != number(request, "revision")? {
        return Err(CONFLICT.into());
    }
    let action = key(request, "action")?;
    let (status, reason) = match (t.status.as_str(), action) {
        ("candidate" | "shadow" | "trial", "reject") => ("rejected", "rejected / 已拒绝"),
        ("candidate" | "shadow" | "trial" | "stable", "revoke") => {
            ("revoked", "withdrawn / 已撤回")
        }
        _ => {
            if !policy.experiments_allowed()
                || policy.mode != "auto"
                || policy.revision != t.policy_revision
                || now < t.created
                || now >= t.expires
            {
                return Err(BLOCKED.into());
            }
            let (shadow, a, b) = stats(db, &t)?;
            match (t.status.as_str(), action) {
                ("candidate", "shadow") => {
                    expire(db, now)?;
                    let busy: bool = db
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM council_policy_trials
                         WHERE status IN ('shadow','trial'))",
                            [],
                            |r| r.get(0),
                        )
                        .map_err(storage)?;
                    if busy {
                        return Err(CONFLICT.into());
                    }
                    ("shadow", "baseline only / 只执行原版")
                }
                ("shadow", "start") if shadow == SHADOW => {
                    ("trial", "host permit required / 需宿主逐件许可")
                }
                ("trial", "promote") if passes(&a, &b, now) => ("stable", "approved / 已核准"),
                _ => return Err(BLOCKED.into()),
            }
        }
    };
    let changed = db
        .execute(
            "UPDATE council_policy_trials SET status=?,reason=?,revision=revision+1
         WHERE id=? AND revision=?",
            params![status, reason, id, t.revision],
        )
        .map_err(storage)?;
    if changed != 1 {
        return Err(CONFLICT.into());
    }
    Ok(())
}

/// Passive comparison on a ledger-admitted decision, inside its reservation
/// transaction. This records a disagreement only: it has no release weight,
/// changes no selected model, and grants no holdout exposure or spending.
pub(super) fn shadow(
    db: &Connection,
    policy: &Policy,
    request: &Value,
    base: &str,
    allowed: impl Fn(&str) -> bool,
) -> Result<(), String> {
    if db.is_autocommit()
        || !policy.experiments_allowed()
        || request["intent"] != "delegate"
        || !request["accept"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    {
        return Ok(());
    }
    let (Ok(project), Ok(root), Ok(now)) = (
        key(request, "projectId"),
        key(request, "requestId"),
        number(request, "nowMs"),
    ) else {
        return Ok(());
    };
    let trial = db
        .query_row(
            "SELECT * FROM council_policy_trials WHERE status='shadow' AND policy_revision=?
           AND project=? AND phase=? AND base=? AND created<=? AND expires>?",
            params![
                policy.revision,
                project,
                key(request, "phase")?,
                base,
                now,
                now
            ],
            read,
        )
        .optional()
        .map_err(storage)?;
    if let Some(t) = trial {
        if allowed(&t.challenger) && policy.profiles.iter().any(|p| p.model == t.challenger) {
            db.execute(
                "INSERT INTO council_policy_assignments(root,trial,stage,model,admitted)
                 SELECT ?1,?2,'shadow',?3,?4 WHERE
                 (SELECT COUNT(*) FROM council_policy_assignments WHERE trial=?2 AND stage='shadow')<?5
                 AND NOT EXISTS(SELECT 1 FROM council_policy_samples WHERE root=?1 OR run=?1)
                 ON CONFLICT(root) DO NOTHING",
                params![root,t.id,base,now,SHADOW],
            ).map_err(storage)?;
        }
    }
    Ok(())
}

/// Each pair uses one bit of the immutable random experiment ID for order.
/// Request IDs and client text cannot choose the arm. Replaying a root returns
/// the same assignment; revoked and stale grants fail before any new action.
pub(super) fn reserve(
    db: &Connection,
    p: &Policy,
    t: &Trial,
    g: &Permit<'_>,
) -> Result<String, String> {
    if !token(g.root_id)
        || !token(g.environment)
        || g.revision != t.revision
        || p.revision != t.policy_revision
        || !(t.created..t.expires).contains(&g.now_ms)
        || g.now_ms > MAX_SAFE
        || t.environment.as_deref().is_some_and(|v| v != g.environment)
        || (t.status != "stable" && !p.experiments_allowed())
    {
        return Err(BLOCKED.into());
    }
    let prior = db
        .query_row(
            "SELECT trial,stage,model FROM council_policy_assignments WHERE root=?",
            [g.root_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?;
    if let Some((trial, stage, model)) = prior {
        return if trial == t.id && stage == t.status {
            Ok(model)
        } else {
            Err(CONFLICT.into())
        };
    }
    let seen: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM council_policy_samples WHERE root=?1 OR run=?1)",
            [g.root_id],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if seen {
        return Err(CONFLICT.into());
    }
    let (shadow, a, b) = stats(db, t)?;
    let n = a.total + b.total;
    let model = match t.status.as_str() {
        "shadow" if shadow < SHADOW => &t.base,
        "trial" if shadow == SHADOW && n < PER_ARM * 2 => {
            let seed = Uuid::parse_str(&t.id).map_err(storage)?.as_u128();
            if ((seed >> (n / 2)) & 1) == (n % 2) as u128 {
                &t.challenger
            } else {
                &t.base
            }
        }
        "stable" => &t.challenger,
        _ => return Err(BLOCKED.into()),
    };
    db.execute(
        "UPDATE council_policy_trials SET environment=? WHERE id=? AND environment IS NULL",
        params![g.environment, t.id],
    )
    .map_err(storage)?;
    db.execute(
        "INSERT INTO council_policy_assignments(root,trial,stage,model,admitted) VALUES(?,?,?,?,?)",
        params![g.root_id, t.id, t.status, model, g.now_ms],
    )
    .map_err(storage)?;
    Ok(model.clone())
}
