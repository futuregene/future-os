//! Account-local model routing and protected experiments. No text, code, tools,
//! credentials or client-provided evaluation results enter the policy store.
//! The caller owns authentication, project membership and final model admission.

use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

mod experiments;
mod history;
mod reflection;
#[cfg(test)]
mod tests;

pub(crate) fn reflect(db: &mut Connection, observation: &Value) -> Result<(), String> {
    // Reflection reads policy state before recording. Claim the writer first:
    // a deferred WAL snapshot upgraded after a concurrent settlement fails
    // with SQLITE_BUSY_SNAPSHOT instead of waiting on the busy timeout.
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(storage)?;
    reflect_in(&tx, observation)?;
    tx.commit().map_err(storage)
}

pub(crate) use reflection::reflect_in;

/// Optional host maintenance hook for idle scopes. Admission and promotion
/// always enforce expiry, even before the next sweep updates the projection.
pub(crate) fn tick(db: &Connection, now_ms: i64) -> Result<(), String> {
    if !(0..=MAX_SAFE).contains(&now_ms) {
        return Err(INVALID.into());
    }
    experiments::expire(db, now_ms)
}

const INVALID: &str = "COUNCIL_INVALID";
const CONFLICT: &str = "COUNCIL_CONFLICT";
const MODEL: &str = "COUNCIL_MODEL_UNAVAILABLE";
const BLOCKED: &str = "COUNCIL_TRIAL_BLOCKED";
const STORAGE: &str = "COUNCIL_STORAGE";
const MAX_SAFE: i64 = 9_007_199_254_740_991;

fn storage<T>(_: T) -> String {
    STORAGE.into()
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && !s.contains(char::is_control)
        && !s.contains(char::is_whitespace)
}

fn key<'a>(v: &'a Value, name: &str) -> Result<&'a str, String> {
    v[name]
        .as_str()
        .filter(|s| token(s))
        .ok_or_else(|| INVALID.into())
}

fn number(v: &Value, name: &str) -> Result<i64, String> {
    v[name]
        .as_i64()
        .filter(|n| (0..=MAX_SAFE).contains(n))
        .ok_or_else(|| INVALID.into())
}

fn model_ref(s: &str) -> bool {
    token(s) && s.contains('/') && s.split('/').all(|p| !matches!(p, "" | "." | ".."))
}

fn phase(s: &str) -> bool {
    matches!(s, "plan" | "implement" | "review")
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Profile {
    model: String,
    phases: Vec<String>,
    local_only: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Policy {
    revision: i64,
    mode: String,
    coordinator_model: String,
    profiles: Vec<Profile>,
    learning: String,
    frozen: bool,
}

impl Policy {
    fn validate(&self) -> Result<(), String> {
        let mut names = HashSet::new();
        if !matches!(self.mode.as_str(), "fixed" | "suggest" | "auto")
            || !matches!(
                self.learning.as_str(),
                "off" | "observe" | "propose" | "managed"
            )
            || (!self.coordinator_model.is_empty() && !model_ref(&self.coordinator_model))
            || self.profiles.len() > 64
            || self.profiles.iter().any(|p| {
                !model_ref(&p.model)
                    || !names.insert(&p.model)
                    || p.phases.is_empty()
                    || p.phases.len() > 3
                    || p.phases.iter().any(|s| !phase(s))
                    || p.phases.iter().collect::<HashSet<_>>().len() != p.phases.len()
            })
        {
            return Err(INVALID.into());
        }
        Ok(())
    }

    fn experiments_allowed(&self) -> bool {
        !self.frozen && matches!(self.learning.as_str(), "propose" | "managed")
    }
}

pub(crate) fn init(db: &Connection) -> Result<(), String> {
    let tx = db.unchecked_transaction().map_err(storage)?;
    tx.execute_batch(include_str!("schema.sql"))
        .map_err(storage)?;
    let initial = json!({"revision":1,"mode":"fixed","coordinatorModel":"","profiles":[],
        "learning":"observe","frozen":false});
    tx.execute(
        "INSERT OR IGNORE INTO council_policy_config(id,schema_version,payload) VALUES(1,1,?)",
        [initial.to_string()],
    )
    .map_err(storage)?;
    load(&tx)?;
    tx.commit().map_err(storage)
}

fn load(db: &Connection) -> Result<Policy, String> {
    let payload: String = db
        .query_row(
            "SELECT payload FROM council_policy_config WHERE id=1 AND schema_version=1",
            [],
            |r| r.get(0),
        )
        .map_err(storage)?;
    let policy: Policy = serde_json::from_str(&payload).map_err(storage)?;
    policy.validate().map_err(storage)?;
    Ok(policy)
}

pub(super) fn refresh_profiles(db: &mut Connection, at: i64) -> Result<(), String> {
    history::refresh(db, at)
}

pub(super) fn profiles(db: &Connection) -> Result<Vec<Value>, String> {
    history::profiles(db, super::now())
}

// This list can leave the host. Never encode local evidence in its order.
pub(super) fn automatic(
    db: &Connection,
    phase: &str,
    models: &[String],
    read_only: bool,
) -> Result<Vec<String>, String> {
    let policy = load(db)?;
    if policy.mode != "auto" {
        return Ok(Vec::new());
    }
    Ok(policy
        .profiles
        .into_iter()
        .filter(|p| {
            !p.local_only
                && models.contains(&p.model)
                && p.phases.iter().any(|s| s == phase)
                && (!read_only || future_agent::rpc::council::tool_free_model(&p.model))
        })
        .map(|p| p.model)
        .collect())
}

pub(super) fn revision(db: &Connection) -> Result<i64, String> {
    Ok(load(db)?.revision)
}

pub(crate) fn snapshot(db: &Connection) -> Result<Value, String> {
    Ok(json!({"policy":load(db)?, "trials":experiments::list(db)?}))
}

pub(crate) fn apply(tx: &Transaction<'_>, request: &Value) -> Result<Value, String> {
    let id = key(request, "requestId")?;
    let now = number(request, "nowMs")?;
    let current = load(tx)?;
    let mut receipt = json!({"requestId":id,"status":"saved"});
    match key(request, "op")? {
        // Internal cascade after the ledger has checked the project revision.
        "removeProject" => {
            let project = key(request, "projectId")?;
            tx.execute(
                "DELETE FROM council_policy_assignments
                 WHERE trial IN (SELECT id FROM council_policy_trials WHERE project=?)",
                [project],
            )
            .map_err(storage)?;
            tx.execute(
                "DELETE FROM council_policy_trials WHERE project=?",
                [project],
            )
            .map_err(storage)?;
            tx.execute(
                "DELETE FROM council_policy_samples WHERE project=?",
                [project],
            )
            .map_err(storage)?;
        }
        "savePolicy" => {
            let mut next: Policy =
                serde_json::from_value(request["policy"].clone()).map_err(|_| INVALID)?;
            next.validate()?;
            if next.revision != current.revision || next.revision >= MAX_SAFE {
                return Err(CONFLICT.into());
            }
            next.revision += 1;
            // A change of pool, roles, model or consent invalidates existing grants.
            // Freeze alone pins stable versions, but never leaves traffic in a trial.
            let pin = next.mode == current.mode
                && next.coordinator_model == current.coordinator_model
                && next.profiles == current.profiles
                && next.learning == current.learning;
            experiments::invalidate(tx, pin, next.revision)?;
            tx.execute(
                "UPDATE council_policy_config SET payload=? WHERE id=1",
                [serde_json::to_string(&next).map_err(storage)?],
            )
            .map_err(storage)?;
        }
        "trialControl" => {
            // The client can request transitions but cannot submit evidence,
            // set traffic limits, provide an artifact or rewrite a gate.
            if request.as_object().ok_or(INVALID)?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "op" | "id" | "revision" | "action" | "requestId" | "scopeId" | "nowMs"
                )
            }) {
                return Err(INVALID.into());
            }
            let trial = key(request, "id")?;
            experiments::control(tx, &current, request, trial, now)?;
            receipt["entryId"] = json!(trial);
        }
        _ => return Err(INVALID.into()),
    }
    Ok(receipt)
}

/// Not deserializable. Only a trusted host adapter can attest an independent,
/// fresh low-risk root, comparable environment and *already reserved* budget
/// for both eligible models. Never construct this from the wire request.
pub(crate) struct Permit<'a> {
    pub(crate) trial_id: &'a str,
    pub(crate) revision: i64,
    pub(crate) root_id: &'a str,
    pub(crate) environment: &'a str,
    pub(crate) now_ms: i64,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Route {
    /// Only this field may be passed to session creation.
    pub(crate) selected: Option<String>,
    pub(crate) suggestion: Option<String>,
}

/// Ordinary admission has no proof of local execution or experimental scope.
pub(crate) fn select(
    db: &Connection,
    request: &Value,
    eligible: &[String],
) -> Result<Option<String>, String> {
    Ok(select_scoped(db, request, eligible, &[], None)?.selected)
}

/// `local` is the host's subset with verified local inference (not a model
/// name heuristic). With a permit, call inside the durable reservation tx.
pub(crate) fn select_scoped(
    db: &Connection,
    request: &Value,
    eligible: &[String],
    local: &[String],
    permit: Option<&Permit<'_>>,
) -> Result<Route, String> {
    if key(request, "op")? != "submit" {
        return Err(INVALID.into());
    }
    let mut route = Route {
        selected: None,
        suggestion: None,
    };
    if request.get("sessionId").is_some() {
        key(request, "sessionId")?;
        if request.get("model").is_some() || permit.is_some() {
            return Err(CONFLICT.into());
        }
        return Ok(route);
    }
    let role = key(request, "phase")?;
    if !phase(role) {
        return Err(INVALID.into());
    }
    let policy = load(db)?;
    let allowed = |name: &str| {
        model_ref(name)
            && eligible.iter().any(|v| v == name)
            && policy
                .profiles
                .iter()
                .find(|p| p.model == name)
                .is_none_or(|p| {
                    p.phases.iter().any(|s| s == role)
                        && (!p.local_only || local.iter().any(|s| s == name))
                })
    };
    // A one-off user choice is not permission to change the pool, and the
    // pool's explicit restrictions still apply to manual/fixed overrides.
    if request.get("model").is_some() {
        let name = key(request, "model")?;
        if !allowed(name) || permit.is_some() {
            return Err(MODEL.into());
        }
        route.selected = Some(name.to_owned());
        return Ok(route);
    }
    let first = policy.profiles.iter().find(|p| allowed(&p.model));
    if policy.mode == "auto" {
        let base = &first.ok_or(MODEL)?.model;
        route.selected = Some(if let Some(grant) = permit {
            if db.is_autocommit()
                || request["intent"] != "delegate"
                || !request["accept"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
            {
                return Err(BLOCKED.into());
            }
            let trial = experiments::get(db, grant.trial_id)?;
            if trial.project != key(request, "projectId")?
                || trial.phase != role
                || trial.base != *base
                || !allowed(&trial.challenger)
                || !policy.profiles.iter().any(|p| p.model == trial.challenger)
            {
                return Err(BLOCKED.into());
            }
            experiments::reserve(db, &policy, &trial, grant)?
        } else {
            experiments::shadow(db, &policy, request, base, allowed)?;
            // Only the local fallback changes. A separately authorized Decider
            // retains its ordinary pool and can still return a definite choice.
            history::preferred(db, &policy, request, base, allowed)?.unwrap_or_else(|| base.clone())
        });
    } else {
        if permit.is_some() {
            return Err(BLOCKED.into());
        }
        if !policy.coordinator_model.is_empty() {
            if !allowed(&policy.coordinator_model) {
                return Err(MODEL.into());
            }
            route.selected = Some(policy.coordinator_model.clone());
        }
        if policy.mode == "suggest" {
            route.suggestion = first.map(|p| p.model.clone());
        }
    }
    Ok(route)
}
