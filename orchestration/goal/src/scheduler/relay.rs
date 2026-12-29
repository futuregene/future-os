//! Opt-in, foreground relay. A launch is one ordinary `run` turn, never a
//! detached child or a new identity. Nothing from the ledger can extend the
//! caller's allowlists or turn budget. No scheduler state is persisted.
use crate::agents::workspace_guard::{
    live_holder, normalize_workspace_path_at, paths_overlap, read_only, todo_workspaces,
};
use crate::contract::{ShouldRunPacket, TurnMode};
use crate::decision::{decide_for, QUOTA_ALLOWED_SLOTS};
use crate::state::{Goal, TaskClass, Todo, TodoRole, TodoStatus};
use crate::store::Store;
use anyhow::{ensure, Context, Result};
use futures_util::{stream::FuturesUnordered, StreamExt};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default)]
pub struct Options {
    pub execute: bool,
    pub agents: Vec<String>,
    pub todos: Vec<String>,
    pub max_turns: usize,
    pub max_parallel: usize,
}

impl Options {
    fn validate(&self, goal: &Goal) -> Result<()> {
        ensure!(self.execute, "relay requires explicit --execute");
        ensure!(
            (1..=64).contains(&self.max_turns),
            "relay max-turns must be 1..64"
        );
        ensure!(
            (1..=16).contains(&self.max_parallel),
            "relay max-parallel must be 1..16"
        );
        ensure!(
            !self.agents.is_empty() && !self.todos.is_empty(),
            "explicit agent and todo allowlists required"
        );
        for a in &self.agents {
            ensure!(
                !a.trim().is_empty() && !a.starts_with('-') && goal.is_registered_agent(Some(a)),
                "invalid or unregistered relay agent: {a}"
            );
        }
        for id in &self.todos {
            ensure!(
                !id.trim().is_empty() && goal.todo(id).is_some(),
                "unknown relay todo: {id}"
            );
        }
        Ok(())
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Assignment {
    pub agent_id: String,
    pub todo_id: String,
    pub critical_depth: usize,
}

#[derive(Clone)]
struct Pin {
    assignment: Assignment,
    contract: serde_json::Value,
    writes: Vec<String>,
    read_only: bool,
    history_len: usize,
}

// A task local, NOT a process-wide environment flag: concurrently polled
// foreground turns cannot inherit each other's authorization.
tokio::task_local! { static TURN: Pin; }

pub fn in_relay() -> bool {
    TURN.try_with(|_| ()).is_ok()
}

fn contract(goal: &Goal, t: &Todo) -> serde_json::Value {
    let mut task = t.clone();
    // The ordinary atomic claim changes only these fields.
    task.claimed_by = None;
    task.holder_pid = None;
    task.lease_expires_at = None;
    serde_json::json!([goal.goal_id, goal.cwd, goal.objective, goal.authority, task])
}

fn available(goal: &Goal) -> usize {
    let used = (goal.history.len() as u64).max(u64::from(goal.quota_spent_slots));
    QUOTA_ALLOWED_SLOTS.saturating_sub(used) as usize
}

// A write declaration is a coordination contract, not a grant. Authority
// means containment, not just overlap: e.g. permission for src/one cannot
// authorize a worker declaring src. Empty goal authority grants no writes.
fn within_authority(goal: &Goal, writes: &[String], reader: bool) -> bool {
    use std::path::Path;
    if reader {
        return writes.is_empty();
    }
    let base = Path::new(&goal.cwd);
    if !base.is_absolute() || writes.is_empty() {
        return false;
    }
    let roots: Vec<_> = goal
        .authority
        .write_scope
        .iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| normalize_workspace_path_at(s, base))
        .collect();
    writes.iter().all(|w| {
        Path::new(w).is_absolute() && roots.iter().any(|root| Path::new(w).starts_with(root))
    })
}

fn permitted(goal: &Goal, t: &Todo) -> bool {
    t.role == TodoRole::Agent
        && t.class.is_runnable_work()
        && t.archive_state == "active"
        && (t.class != TaskClass::Scout
            || t.kill_when.as_deref().is_some_and(|s| !s.trim().is_empty()))
        && !t
            .action_kind
            .as_deref()
            .is_some_and(|k| goal.authority.approval_required_for(k))
        && (t.validator.is_none() || t.failed_attempts < t.max_validation_attempts)
}

impl Pin {
    fn decision(
        &self,
        goal: &Goal,
        agent: Option<&str>,
        now: SystemTime,
    ) -> Result<ShouldRunPacket> {
        let id = &self.assignment.todo_id;
        let a = self.assignment.agent_id.as_str();
        ensure!(
            agent == Some(a) && goal.status == "active" && goal.is_registered_agent(agent),
            "relay identity or goal no longer active"
        );
        let t = goal.todo(id).context("relay todo disappeared")?;
        ensure!(
            contract(goal, t) == self.contract
                && todo_workspaces(goal, a, t) == self.writes
                && permitted(goal, t)
                && within_authority(goal, &self.writes, self.read_only),
            "relay task or authority changed: {id}"
        );
        ensure!(
            available(goal) > 0 && goal.unvalidated_deliveries().is_empty(),
            "relay quota or validation gate"
        );
        ensure!(
            !goal
                .todos
                .iter()
                .any(|other| other.id != *id && live_holder(other, a, epoch(now))),
            "relay agent already busy"
        );
        // The kernel sorts stably by priority. Only break ties, never lower
        // another task's priority, remove a gate, or rewrite an owner.
        let mut view = goal.clone();
        view.todos.sort_by_key(|t| t.id != *id);
        let packet = decide_for(&view, now, agent);
        let c = &packet.interaction_contract;
        ensure!(
            packet.ok
                && packet.should_run
                && packet.normal_delivery_allowed
                && c.mode == TurnMode::BoundedDelivery
                && c.agent_channel.delivery_allowed
                && c.agent_channel.selected_todo.as_ref() == Some(id),
            "relay decision no longer permits {id}"
        );
        Ok(packet)
    }

    fn args(&self, goal_id: &str) -> Vec<String> {
        // --detach is the existing *foreground child* marker in cmd_run.
        [
            "--goal",
            goal_id,
            "--agent-id",
            &self.assignment.agent_id,
            "--detach",
            "--no-title",
            "--max-turns",
            "1",
            "--max-incomplete-retries",
            "0",
        ]
        .map(str::to_owned)
        .to_vec()
    }

    fn check_writeback(&self, goal: &Goal) -> Result<()> {
        let id = &self.assignment.todo_id;
        let t = goal.todo(id).context("relay todo disappeared")?;
        let record = goal
            .history
            .iter()
            .skip(self.history_len)
            .find(|r| r.todo_id == *id && r.agent_id.as_ref() == Some(&self.assignment.agent_id))
            .context("relay did not write back a matching run")?;
        ensure!(
            t.status == TodoStatus::Done
                && crate::executor::turn_succeeded(record)
                && record.failure_kind.unwrap_or_default() == crate::state::FailureKind::None
                && (t.validator.is_none()
                    || record
                        .validation
                        .as_ref()
                        .is_some_and(|v| v.status == crate::state::ValidationStatus::Passed)),
            "relay stopped without validated completion: {id}"
        );
        Ok(())
    }
}

/// Use instead of `decide_for` in the foreground run loop. Ordinary runs are
/// unchanged. Never re-route on a claim race when `in_relay()` is true.
pub fn run_decision(goal: &Goal, now: SystemTime, agent: Option<&str>) -> Result<ShouldRunPacket> {
    TURN.try_with(|pin| {
        ensure!(
            !goal
                .todo(&pin.assignment.todo_id)
                .is_some_and(|t| t.claimed_by_other(None, epoch(now))),
            "relay task already claimed"
        );
        pin.decision(goal, agent, now)
    })
    .unwrap_or_else(|_| Ok(decide_for(goal, now, agent)))
}

/// Call on the final replay immediately before prompting the model.
pub fn check_boundary(goal: &Goal, agent: Option<&str>, todo_id: &str) -> Result<()> {
    TURN.try_with(|pin| {
        let now = SystemTime::now();
        pin.decision(goal, agent, now)?;
        let t = goal.todo(todo_id).context("relay claim disappeared")?;
        ensure!(
            todo_id == pin.assignment.todo_id
                && t.holder_pid == Some(std::process::id())
                && live_holder(t, &pin.assignment.agent_id, epoch(now)),
            "lost pinned relay lease"
        );
        Ok(())
    })
    .unwrap_or(Ok(()))
}

fn epoch(now: SystemTime) -> u64 {
    now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Unit weights: longest remaining dependency chain, not descendant count.
fn depths(goal: &Goal) -> Result<BTreeMap<String, usize>> {
    let graph =
        crate::work_items::task_graph::build_task_graph(goal).map_err(anyhow::Error::msg)?;
    let order = graph.topological_order.context("relay dependency cycle")?;
    ensure!(order.len() == goal.todos.len(), "duplicate relay todo ids");
    let mut predecessors = BTreeMap::<_, Vec<_>>::new();
    for e in graph.edges {
        predecessors.entry(e.to).or_default().push(e.from);
    }
    let mut depth = BTreeMap::new();
    for id in order.into_iter().rev() {
        if goal
            .todo(&id)
            .is_some_and(|t| matches!(t.status, TodoStatus::Done | TodoStatus::Superseded))
        {
            continue;
        }
        let next = *depth.entry(id.clone()).or_insert(1) + 1;
        for p in predecessors.remove(&id).unwrap_or_default() {
            let d = depth.entry(p).or_insert(1);
            *d = (*d).max(next);
        }
    }
    Ok(depth)
}

struct Occupant {
    agent: String,
    writes: Vec<String>,
    read_only: bool,
}

impl Occupant {
    fn conflicts(&self, a: &str, writes: &[String], reader: bool) -> bool {
        self.agent == a
            || (!reader
                && !self.read_only
                && (self.writes.is_empty()
                    || writes.is_empty()
                    || self
                        .writes
                        .iter()
                        .any(|p| writes.iter().any(|q| paths_overlap(p, q)))))
    }
}

fn plan(
    initial: &Goal,
    goal: &Goal,
    opts: &Options,
    attempted: &BTreeSet<String>,
    active: &[Pin],
    now: SystemTime,
) -> Result<Vec<Pin>> {
    if goal.status != "active"
        || goal.open_gates_at(now).next().is_some()
        || !goal.unvalidated_deliveries().is_empty()
    {
        return Ok(vec![]);
    }
    let mut occupied: Vec<_> = active
        .iter()
        .map(|p| Occupant {
            agent: p.assignment.agent_id.clone(),
            writes: p.writes.clone(),
            read_only: p.read_only,
        })
        .collect();
    for t in &goal.todos {
        let Some(a) = t
            .claimed_by
            .as_deref()
            .filter(|a| live_holder(t, a, epoch(now)))
        else {
            continue;
        };
        if !active
            .iter()
            .any(|p| p.assignment.todo_id == t.id && p.assignment.agent_id == a)
        {
            occupied.push(Occupant {
                agent: a.to_owned(),
                writes: todo_workspaces(goal, a, t),
                read_only: read_only(t),
            });
        }
    }
    let capacity = opts
        .max_parallel
        .min(available(goal))
        .saturating_sub(occupied.len())
        .min(opts.max_turns.saturating_sub(attempted.len()));
    if capacity == 0 {
        return Ok(vec![]);
    }
    let depth = depths(goal)?;
    let mut candidates: Vec<_> = goal
        .todos
        .iter()
        .filter(|t| {
            opts.todos.contains(&t.id)
                && !attempted.contains(&t.id)
                && permitted(goal, t)
                && !t.claimed_by_other(None, epoch(now))
                && initial
                    .todo(&t.id)
                    .is_some_and(|old| contract(initial, old) == contract(goal, t))
        })
        .collect();
    candidates.sort_by_key(|t| {
        (
            t.priority,
            std::cmp::Reverse(depth.get(&t.id).copied().unwrap_or(0)),
            t.owner.is_none(),
            t.index,
        )
    });
    // For shared work prefer an idle peer who is not the only possible
    // owner of another ready slice. A pinned owner is never substituted.
    let owners: BTreeSet<_> = candidates
        .iter()
        .filter(|t| t.status == TodoStatus::Open && !goal.is_blocked_at(t, now))
        .filter_map(|t| t.owner.as_deref())
        .collect();
    let mut agents: Vec<_> = opts.agents.iter().collect();
    agents.sort_by_key(|a| owners.contains(a.as_str()));
    let mut batch = Vec::new();
    for t in candidates {
        for &a in &agents {
            if !goal.is_registered_agent(Some(a))
                || !goal
                    .runnable_advancement_for_at(Some(a), now)
                    .any(|r| r.id == t.id)
            {
                continue;
            }
            let writes = todo_workspaces(goal, a, t);
            let reader = read_only(t);
            if !within_authority(goal, &writes, reader)
                || writes != todo_workspaces(initial, a, t)
                || occupied.iter().any(|o| o.conflicts(a, &writes, reader))
            {
                continue;
            }
            let pin = Pin {
                assignment: Assignment {
                    agent_id: a.clone(),
                    todo_id: t.id.clone(),
                    critical_depth: depth[&t.id],
                },
                contract: contract(goal, t),
                writes: writes.clone(),
                read_only: reader,
                history_len: goal.history.len(),
            };
            if pin.decision(goal, Some(a), now).is_err() {
                continue;
            }
            occupied.push(Occupant {
                agent: a.clone(),
                writes,
                read_only: reader,
            });
            batch.push(pin);
            break;
        }
        if batch.len() == capacity {
            break;
        }
    }
    Ok(batch)
}

/// `foreground` must await `cmd_run` directly on a separate Store opened at
/// the same root. Never spawn/detach the callback: the pin is future-scoped.
pub async fn run<F, Fut>(
    store: &Store,
    goal_id: &str,
    opts: &Options,
    foreground: F,
) -> Result<Vec<Assignment>>
where
    F: Fn(Vec<String>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    ensure!(
        !goal_id.starts_with('-') && !in_relay(),
        "invalid relay goal or nested relay"
    );
    let load = || store.replay(goal_id)?.context("relay goal not found");
    opts.validate(&load()?)?;
    let lock = open_lock_file(&store.goal_dir(goal_id).join("relay.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock).context("another relay holds this goal")?;
    drive(load, opts, foreground).await
}

/// The handle must be opened with **read** access: on Windows `fs2`'s
/// `try_lock_exclusive` is `LockFileEx`, which requires `GENERIC_READ`. An
/// append-only (`FILE_APPEND_DATA`-only) handle makes every lock attempt fail
/// with `ERROR_ACCESS_DENIED` (5); see `Store::append_locked`.
fn open_lock_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
}

async fn drive<F, Fut>(
    load: impl Fn() -> Result<Goal>,
    opts: &Options,
    foreground: F,
) -> Result<Vec<Assignment>>
where
    F: Fn(Vec<String>) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let initial = load()?;
    opts.validate(&initial)?;
    let mut attempted = BTreeSet::new();
    let mut active = vec![];
    let mut pending = FuturesUnordered::new();
    let mut completed = vec![];
    let mut result = Ok(());
    loop {
        if result.is_ok() {
            match load()
                .and_then(|g| plan(&initial, &g, opts, &attempted, &active, SystemTime::now()))
            {
                Ok(batch) => {
                    for pin in batch {
                        attempted.insert(pin.assignment.todo_id.clone());
                        active.push(pin.clone());
                        let future = foreground(pin.args(&initial.goal_id));
                        pending.push(async move {
                            let outcome = TURN.scope(pin.clone(), future).await;
                            (pin, outcome)
                        });
                    }
                }
                Err(e) => result = Err(e),
            }
        }
        // A failure closes admission immediately, but other workers must
        // finish their own writeback and lease cleanup before returning.
        let Some((pin, outcome)) = pending.next().await else {
            break;
        };
        active.retain(|p| p.assignment.todo_id != pin.assignment.todo_id);
        if result.is_ok() {
            result = outcome.and_then(|_| pin.check_writeback(&load()?));
            if result.is_ok() {
                completed.push(pin.assignment);
            }
        }
    }
    result.map(|_| completed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn setup(ids: &[&str]) -> (Goal, Options) {
        let mut g = Goal::new(
            "g",
            "test",
            std::env::current_dir().unwrap().to_str().unwrap(),
        );
        g.authority.write_scope = vec!["src".into()];
        for a in ["a", "b", "c"] {
            g.register_agent(a, vec![]);
        }
        for id in ids {
            let mut t = Todo::advancement(id, id);
            t.required_write_scope = vec![format!("src/{id}")];
            g.add(t);
        }
        let opts = Options {
            execute: true,
            agents: g.registered_agents.clone(),
            todos: ids.iter().map(|s| s.to_string()).collect(),
            max_turns: 4,
            max_parallel: 3,
        };
        (g, opts)
    }

    fn choices(g: &Goal, o: &Options) -> Vec<(String, String, usize)> {
        plan(g, g, o, &BTreeSet::new(), &[], SystemTime::now())
            .unwrap()
            .into_iter()
            .map(|p| {
                (
                    p.assignment.todo_id,
                    p.assignment.agent_id,
                    p.assignment.critical_depth,
                )
            })
            .collect()
    }

    #[test]
    fn relay_lock_handle_is_readable_and_exclusive() {
        use fs2::FileExt;
        use std::io::{Read, Seek, SeekFrom, Write};
        let dir = std::env::temp_dir().join(format!(
            "future-goal-relay-lock-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("relay.lock");
        let held = open_lock_file(&path).unwrap();
        held.try_lock_exclusive().unwrap();
        // Windows `LockFileEx` needs `GENERIC_READ`, so the handle must also be
        // readable (append-only handles fail every lock attempt there).
        let mut writer = &held;
        writer.write_all(b"locked").unwrap();
        let mut reader = &held;
        reader.seek(SeekFrom::Start(0)).unwrap();
        let mut buf = [0u8; 6];
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"locked");
        // A second relay handle is excluded while the first holds the lock.
        let second = open_lock_file(&path).unwrap();
        let err = second.try_lock_exclusive().unwrap_err();
        assert_eq!(
            err.raw_os_error(),
            fs2::lock_contended_error().raw_os_error()
        );
        drop(second);
        FileExt::unlock(&held).unwrap();
        drop(held);
        // Once released, a new relay can take it.
        let third = open_lock_file(&path).unwrap();
        third.try_lock_exclusive().unwrap();
        FileExt::unlock(&third).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dependency_depth_and_owner_survive_reordering() {
        let (mut g, mut o) = setup(&["short", "head", "mid", "tail"]);
        g.todos[1].owner = Some("b".into());
        g.todos[2].blocked_by_gate = Some("head".into());
        g.todos[3].blocked_by_gate = Some("mid".into());
        o.max_parallel = 1;
        assert_eq!(choices(&g, &o), [("head".into(), "b".into(), 3)]);
        o.agents = vec!["a".into()];
        assert_eq!(choices(&g, &o), [("short".into(), "a".into(), 1)]);
        g.todos[1].blocked_by_gate = Some("tail".into());
        assert!(depths(&g).is_err());
        g.todos[1].blocked_by_gate = Some("missing".into());
        assert!(depths(&g).is_err());
    }

    #[test]
    fn shared_critical_work_does_not_strand_an_exclusive_owner() {
        let (mut g, mut o) = setup(&["head", "owned", "next"]);
        g.todos[1].owner = Some("a".into());
        g.todos[2].blocked_by_gate = Some("head".into());
        o.agents.truncate(2);
        assert_eq!(
            choices(&g, &o),
            [
                ("head".into(), "b".into(), 2),
                ("owned".into(), "a".into(), 1)
            ]
        );
    }

    #[test]
    fn reservations_use_component_paths_and_unknown_live_writers_serialize() {
        let (mut g, o) = setup(&["a", "ab", "a/sub", "scout"]);
        let scout = &mut g.todos[3];
        scout.class = TaskClass::Scout;
        scout.kill_when = Some("one proposal".into());
        scout.required_write_scope.clear();
        assert_eq!(
            choices(&g, &o).into_iter().map(|x| x.0).collect::<Vec<_>>(),
            ["a", "ab", "scout"]
        );
        g.todos[0].required_write_scope.clear();
        assert_eq!(
            choices(&g, &o).into_iter().map(|x| x.0).collect::<Vec<_>>(),
            ["ab", "a/sub", "scout"]
        );
        g.todos[0].claim("a", 3600, crate::state::now_epoch());
        assert_eq!(choices(&g, &o), [("scout".into(), "b".into(), 1)]);
    }

    #[test]
    fn coordination_scopes_cannot_expand_goal_authority() {
        let (mut g, o) = setup(&["a", "ab", "a/child"]);
        g.authority.write_scope = vec!["src/a/child".into()];
        assert_eq!(choices(&g, &o), [("a/child".into(), "a".into(), 1)]);
        g.authority.write_scope = vec!["src/a".into()];
        assert_eq!(choices(&g, &o), [("a".into(), "a".into(), 1)]);
        g.authority.write_scope.clear();
        assert!(choices(&g, &o).is_empty());
    }

    #[test]
    fn opt_in_allowlist_gates_and_quota_are_hard_limits() {
        let (mut g, mut o) = setup(&["x", "y", "z"]);
        o.execute = false;
        assert!(o.validate(&g).is_err());
        o.execute = true;
        o.agents.push("ghost".into());
        assert!(o.validate(&g).is_err());
        o.agents.pop();
        o.todos.remove(0);
        g.todos[1].action_kind = Some("publish".into());
        assert_eq!(choices(&g, &o), [("z".into(), "a".into(), 1)]);
        g.todos[1].action_kind = None;
        g.quota_spent_slots = QUOTA_ALLOWED_SLOTS as u32 - 1;
        assert_eq!(choices(&g, &o).len(), 1);
        g.quota_spent_slots += 1;
        assert!(choices(&g, &o).is_empty());
        g.quota_spent_slots = 0;
        g.add(Todo::user_gate("q", "approve?", &["y"]));
        assert!(choices(&g, &o).is_empty());
        g.todos.pop();
        g.status = "cancelled".into();
        assert!(choices(&g, &o).is_empty());
    }

    #[tokio::test]
    async fn pinned_decision_fails_closed_on_races_and_scope_changes() {
        let (mut g, mut o) = setup(&["not-authorized", "allowed"]);
        o.todos.remove(0);
        let pin = plan(&g, &g, &o, &BTreeSet::new(), &[], SystemTime::now())
            .unwrap()
            .remove(0);
        TURN.scope(pin, async {
            assert!(in_relay());
            let packet = run_decision(&g, SystemTime::now(), Some("a")).unwrap();
            assert_eq!(
                packet
                    .interaction_contract
                    .agent_channel
                    .selected_todo
                    .as_deref(),
                Some("allowed")
            );
            assert!(run_decision(&g, SystemTime::now(), Some("b")).is_err());
            let now = crate::state::now_epoch();
            g.todos[1].claim("b", 3600, now);
            assert!(run_decision(&g, SystemTime::now(), Some("a")).is_err());
            g.todos[1].claimed_by = Some("a".into());
            g.todos[1].holder_pid = Some(std::process::id());
            check_boundary(&g, Some("a"), "allowed").unwrap();
            assert!(check_boundary(&g, Some("a"), "not-authorized").is_err());
            g.todos[1].required_write_scope = vec![".".into()];
            assert!(check_boundary(&g, Some("a"), "allowed").is_err());
        })
        .await;
        assert!(!in_relay());
        assert_eq!(
            run_decision(&g, SystemTime::now(), Some("a"))
                .unwrap()
                .interaction_contract
                .agent_channel
                .selected_todo
                .as_deref(),
            Some("not-authorized")
        );
    }

    fn writeback(g: &mut Goal, id: &str, a: &str) {
        g.todo_mut(id).unwrap().complete(true, vec![]);
        g.history.push(serde_json::from_value(serde_json::json!({"agent_id":a,"todo_id":id,"run_id":id,"turn":1,"terminal_state":"completed","tokens_in_delta":0,"tokens_out_delta":0,"cost_delta":0.0,"tools":[],"evidence":"ok","recorded_at":1,"failure_kind":"none"})).unwrap());
        g.quota_spent_slots += 1;
    }

    #[test]
    fn manual_done_is_not_a_machine_validation_receipt() {
        let (mut g, o) = setup(&["check"]);
        g.todos[0].validator = Some("verify".into());
        let pin = plan(&g, &g, &o, &BTreeSet::new(), &[], SystemTime::now())
            .unwrap()
            .remove(0);
        writeback(&mut g, "check", "a");
        assert!(pin.check_writeback(&g).is_err());
    }

    #[tokio::test]
    async fn refills_idle_owner_while_peer_busy_and_never_extends_budget() {
        let (mut g, mut o) = setup(&["head", "slow", "next", "extra"]);
        g.todos[0].owner = Some("a".into());
        g.todos[1].owner = Some("b".into());
        g.todos[2].blocked_by_gate = Some("head".into());
        o.max_parallel = 2;
        o.max_turns = 3;
        let state = RefCell::new(g);
        let state = &state;
        let unblock = tokio::sync::Notify::new();
        let unblock = &unblock;
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            drive(
                || Ok(state.borrow().clone()),
                &o,
                |args| async move {
                    let a = &args[3];
                    assert!(args.contains(&"--no-title".to_owned()));
                    assert!(!args.contains(&"--force-workspace".to_owned()));
                    let id = run_decision(&state.borrow(), SystemTime::now(), Some(a))?
                        .interaction_contract
                        .agent_channel
                        .selected_todo
                        .unwrap();
                    match id.as_str() {
                        "head" => tokio::task::yield_now().await,
                        "slow" => unblock.notified().await,
                        "next" => {
                            assert_eq!(a, "a");
                            unblock.notify_one();
                        }
                        _ => panic!("budget exceeded"),
                    }
                    writeback(&mut state.borrow_mut(), &id, a);
                    Ok(())
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(state.borrow().todos[3].status, TodoStatus::Open);
    }

    #[tokio::test]
    async fn missing_writeback_stops_admission_but_drains_peers() {
        let (g, mut o) = setup(&["one", "two", "three"]);
        o.max_parallel = 2;
        let count = Cell::new(0);
        let result = drive(
            || Ok(g.clone()),
            &o,
            |_| async {
                tokio::task::yield_now().await;
                count.set(count.get() + 1);
                Ok(())
            },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("matching run"));
        assert_eq!(count.get(), 2);
    }
}
