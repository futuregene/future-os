use crate::{now_ms, Conclusion, Consultation, ConsultationInput, Discussion, Event, Parent, Step};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static CONNECTIONS_OPENED: OnceLock<Mutex<HashMap<PathBuf, u64>>> = OnceLock::new();

fn connections_opened() -> &'static Mutex<HashMap<PathBuf, u64>> {
    CONNECTIONS_OPENED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Test hook: how many SQLite connections [`Store::connect`] has opened for
/// the database at `path` in this process. Used by the idle-admission
/// regression tests to prove a tick does not reopen the store.
#[doc(hidden)]
pub fn connection_open_count_at(path: &Path) -> u64 {
    connections_opened()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(path)
        .copied()
        .unwrap_or(0)
}

/// How long a Host heartbeat is trusted by [`Store::host_available`].
///
/// The Host publishes every few hundred milliseconds, so this is many missed
/// beats, and it stays this tight on purpose: it gates queueing *new* work.
/// Ending something that is already queued takes more evidence than one
/// expired read — on a loaded machine the heartbeat write and the read that
/// judges it are delayed together, so the Agent confirms silence first.
pub const HOST_LEASE_MS: i64 = 5_000;

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

/// A handle that keeps one SQLite connection open for a caller performing
/// repeated store operations.
///
/// [`Store`]'s ordinary methods open and close a connection per call. When
/// the last connection closes, SQLite discards the WAL index, so the next
/// open rescans the entire WAL file; a 500 ms admission tick doing two
/// operations therefore spent hundreds of ms rebuilding the index and let
/// the WAL grow without reset. The Host admission loop keeps this connection
/// for its whole life: the index stays alive, autocheckpoint resets the WAL,
/// and an idle tick costs well under a millisecond.
pub struct StoreConnection {
    store: Store,
    db: Connection,
}

impl StoreConnection {
    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn heartbeat(&mut self, owner: &str) -> Result<()> {
        self.store.heartbeat_on(&self.db, owner)
    }

    pub fn claim(&mut self, owner: &str) -> Result<Option<Consultation>> {
        self.store.claim_on(&mut self.db, owner)
    }
}

impl Store {
    pub fn open(home: &Path) -> Result<Self> {
        Ok(Self::open_with_db(home)?.0)
    }

    /// Open the store and run the startup reconcile on that same connection,
    /// which the caller keeps open for its repeated operations.
    pub fn open_and_reconcile(home: &Path) -> Result<(StoreConnection, Vec<Step>)> {
        let (store, mut db) = Self::open_with_db(home)?;
        let unfinished = store.reconcile_on(&mut db)?;
        Ok((StoreConnection { store, db }, unfinished))
    }

    /// A long-lived connection for callers that run repeated store operations.
    pub fn connection(&self) -> Result<StoreConnection> {
        Ok(StoreConnection {
            store: self.clone(),
            db: self.connect()?,
        })
    }

    fn open_with_db(home: &Path) -> Result<(Self, Connection)> {
        let store = Self {
            root: home.join("fusion"),
        };
        std::fs::create_dir_all(&store.root)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&store.root, std::fs::Permissions::from_mode(0o700))?;
        }
        let db = store.connect()?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            version <= 1,
            "Unsupported Fusion database version {version}"
        );
        // The DDL is idempotent. Writing `user_version` back on every open
        // dirties page 1 and forces a WAL commit + fsync even when the schema
        // is already current, so only a new database spends that write.
        db.execute_batch(&format!(
            "BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS fusion_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS fusion_runs(id TEXT PRIMARY KEY,parent_session TEXT NOT NULL,parent_run TEXT NOT NULL,tool_call TEXT NOT NULL,status TEXT NOT NULL,owner TEXT,data TEXT NOT NULL CHECK(json_valid(data)),UNIQUE(parent_session,parent_run,tool_call));
            CREATE INDEX IF NOT EXISTS fusion_queue ON fusion_runs(status);
            CREATE TABLE IF NOT EXISTS fusion_aliases(id TEXT PRIMARY KEY,parent_session TEXT NOT NULL,parent_run TEXT NOT NULL,tool_call TEXT NOT NULL,run_id TEXT NOT NULL REFERENCES fusion_runs(id),request TEXT NOT NULL CHECK(json_valid(request)),UNIQUE(parent_session,parent_run,tool_call));
            CREATE TABLE IF NOT EXISTS fusion_steps(id TEXT PRIMARY KEY,run_id TEXT NOT NULL REFERENCES fusion_runs(id),data TEXT NOT NULL CHECK(json_valid(data)));
            CREATE INDEX IF NOT EXISTS fusion_step_run ON fusion_steps(run_id);
            CREATE TABLE IF NOT EXISTS fusion_events(seq INTEGER PRIMARY KEY AUTOINCREMENT,run_id TEXT NOT NULL REFERENCES fusion_runs(id),kind TEXT NOT NULL,data TEXT NOT NULL CHECK(json_valid(data)),timestamp INTEGER NOT NULL);
            CREATE INDEX IF NOT EXISTS fusion_event_run ON fusion_events(run_id,seq);
            CREATE TABLE IF NOT EXISTS fusion_inputs(run_id TEXT PRIMARY KEY REFERENCES fusion_runs(id),data TEXT NOT NULL CHECK(json_valid(data)));
            CREATE TABLE IF NOT EXISTS fusion_participants(run_id TEXT NOT NULL REFERENCES fusion_runs(id),participant TEXT NOT NULL,model TEXT NOT NULL,PRIMARY KEY(run_id,participant));
            CREATE TABLE IF NOT EXISTS fusion_messages(step_id TEXT PRIMARY KEY REFERENCES fusion_steps(id),run_id TEXT NOT NULL REFERENCES fusion_runs(id),session_id TEXT NOT NULL,agent_run_id TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS fusion_message_session ON fusion_messages(session_id);
            CREATE TABLE IF NOT EXISTS fusion_issues(run_id TEXT NOT NULL REFERENCES fusion_runs(id),id TEXT NOT NULL,data TEXT NOT NULL CHECK(json_valid(data)),PRIMARY KEY(run_id,id));
            CREATE TABLE IF NOT EXISTS fusion_positions(run_id TEXT NOT NULL REFERENCES fusion_runs(id),issue_id TEXT NOT NULL,participant TEXT NOT NULL,data TEXT NOT NULL CHECK(json_valid(data)),PRIMARY KEY(run_id,issue_id,participant));
            INSERT OR IGNORE INTO fusion_meta VALUES('layout','fusion_v1');
            {}
            COMMIT;",
            if version == 0 {
                "PRAGMA user_version=1;"
            } else {
                ""
            }
        ))?;
        let layout: String = db.query_row(
            "SELECT value FROM fusion_meta WHERE key='layout'",
            [],
            |r| r.get(0),
        )?;
        ensure!(layout == "fusion_v1", "Unrecognized Fusion database layout");
        Ok((store, db))
    }

    pub fn existing(home: &Path) -> Result<Self> {
        let store = Self {
            root: home.join("fusion"),
        };
        ensure!(
            store.root.join("fusion.db").is_file(),
            "Fusion is unavailable: start the FutureOS host"
        );
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    fn read_settings(db: &Connection) -> Result<crate::Settings> {
        let raw: Option<String> = db
            .query_row(
                "SELECT value FROM fusion_meta WHERE key='settings'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let mut settings: crate::Settings = raw
            .map(|raw| serde_json::from_str(&raw))
            .transpose()?
            .unwrap_or_default();
        settings.configuration.upgrade_generation_policy();
        Ok(settings)
    }

    pub fn settings(&self) -> Result<crate::Settings> {
        Self::read_settings(&self.connect()?)
    }

    pub fn update_settings(&self, patch: crate::SettingsPatch) -> Result<crate::Settings> {
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut settings = Self::read_settings(&tx)?;
        ensure!(
            patch.expected_revision == settings.revision,
            "Fusion settings changed elsewhere; reload before saving"
        );
        if let Some(enabled) = patch.enabled {
            settings.enabled = enabled;
        }
        if let Some(configuration) = patch.configuration {
            settings.configuration = configuration;
        }
        settings.configuration.upgrade_generation_policy();
        settings.configuration.validate()?;
        settings.revision = settings
            .revision
            .checked_add(1)
            .context("Fusion settings revision exhausted")?;
        tx.execute("INSERT INTO fusion_meta(key,value) VALUES('settings',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [serde_json::to_string(&settings)?])?;
        tx.commit()?;
        Ok(settings)
    }
    fn connect(&self) -> Result<Connection> {
        let path = self.root.join("fusion.db");
        let db = Connection::open(&path)?;
        *connections_opened()
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .entry(path)
            .or_default() += 1;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            future_rpc::storage::StorageMode::from_env()
                .map_err(anyhow::Error::msg)?
                .pragmas(),
        )?;
        // Every operation opens its own connection, so the default
        // checkpoint-on-close adds a full database sync to each write's
        // commit. WAL frames are already durable; autocheckpoint and the
        // explicit checkpoints (backup) bound the WAL without it.
        db.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )?;
        Ok(db)
    }

    fn record_alias(
        tx: &rusqlite::Transaction<'_>,
        id: &str,
        parent: &Parent,
        run: &Consultation,
        request: &str,
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO fusion_aliases VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id,
                parent.session_id,
                parent.run_id,
                parent.tool_call_id,
                run.id,
                request
            ],
        )?;
        Ok(())
    }

    pub fn heartbeat(&self, owner: &str) -> Result<()> {
        self.heartbeat_on(&self.connect()?, owner)
    }

    fn heartbeat_on(&self, db: &Connection, owner: &str) -> Result<()> {
        db.execute("INSERT INTO fusion_meta(key,value) VALUES('host',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [json!({"owner":owner,"at":now_ms(),"input_policy_version":crate::INPUT_POLICY_VERSION}).to_string()])?;
        Ok(())
    }

    /// The `at` stamp of the last heartbeat published by a Host this Agent can
    /// talk to, or `None` when the store holds no compatible record (no Host
    /// ever started here, or the last one predates this input contract).
    ///
    /// A caller that must tell "gone" from "merely late" watches this stamp:
    /// only the Host advances it, so silence is confirmed by it not moving.
    pub fn host_heartbeat_at(&self) -> Option<i64> {
        self.host_record()
            .ok()
            .as_ref()
            .and_then(Self::compatible_heartbeat)
    }

    /// Whether a compatible Host beat inside the lease: the tight gate for
    /// queueing *new* work. A run that is already queued must not be failed on
    /// one expired read of this gate — the Agent confirms silence first.
    pub fn host_available(&self) -> bool {
        self.host_record().is_ok_and(|record| {
            Self::compatible_heartbeat(&record)
                .is_some_and(|at| (0..HOST_LEASE_MS).contains(&now_ms().saturating_sub(at)))
        })
    }

    fn host_record(&self) -> Result<Value> {
        let raw: Option<String> = self
            .connect()?
            .query_row("SELECT value FROM fusion_meta WHERE key='host'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(serde_json::from_str(raw.as_deref().unwrap_or("null"))?)
    }

    fn compatible_heartbeat(record: &Value) -> Option<i64> {
        record["input_policy_version"]
            .as_u64()
            .filter(|version| *version == u64::from(crate::INPUT_POLICY_VERSION))
            .and_then(|_| record["at"].as_i64())
    }

    pub fn get(&self, id: &str) -> Result<Consultation> {
        let raw: String = self
            .connect()?
            .query_row("SELECT data FROM fusion_runs WHERE id=?1", [id], |r| {
                r.get(0)
            })
            .context("Fusion run not found")?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn for_tool(&self, session: &str, run: &str, tool: &str) -> Result<Option<Consultation>> {
        let db = self.connect()?;
        let mut raw: Option<String> = db.query_row("SELECT data FROM fusion_runs WHERE parent_session=?1 AND parent_run=?2 AND tool_call=?3", params![session,run,tool], |r|r.get(0)).optional()?;
        // Existing read-only history may predate the additive alias table.
        if raw.is_none() && db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='fusion_aliases')", [], |row| row.get::<_, bool>(0))? {
            raw = db.query_row("SELECT r.data FROM fusion_aliases a JOIN fusion_runs r ON r.id=a.run_id WHERE a.parent_session=?1 AND a.parent_run=?2 AND a.tool_call=?3", params![session,run,tool], |row| row.get(0)).optional()?;
        }
        raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    /// Latest consultation within this parent session, used by terminal history.
    pub fn latest_for_session(&self, session: &str) -> Result<Option<Consultation>> {
        let raw: Option<String> = self
            .connect()?
            .query_row(
                "SELECT data FROM fusion_runs WHERE parent_session=?1 ORDER BY rowid DESC LIMIT 1",
                [session],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    pub fn prepare(
        &self,
        parent: Parent,
        input: ConsultationInput,
        workspace: &Path,
    ) -> Result<(Consultation, bool)> {
        self.prepare_with_revisit(parent, input, workspace, None)
    }

    pub fn prepare_with_revisit(
        &self,
        parent: Parent,
        input: ConsultationInput,
        workspace: &Path,
        revisit: Option<crate::Revisit>,
    ) -> Result<(Consultation, bool)> {
        input.validate()?;
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = parent.consultation_id();
        let existing: Option<String> = tx
            .query_row("SELECT data FROM fusion_runs WHERE id=?1", [&id], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(raw) = existing {
            let old: Consultation = serde_json::from_str(&raw)?;
            ensure!(
                serde_json::to_value(&old.input)? == serde_json::to_value(&input)?
                    && old.parent == parent
                    && old.lineage.as_ref().map(|l| &l.revisit) == revisit.as_ref(),
                "Fusion invocation key reused with a different input"
            );
            return Ok((old, false));
        }
        let workspace = workspace
            .to_str()
            .context("Fusion requires a Unicode workspace path")?;
        let request = serde_json::to_string(
            &json!({"parent":parent,"input":input,"workspace":workspace,"revisit":revisit}),
        )?;
        let alias: Option<(String, String)> = tx
            .query_row(
                "SELECT run_id,request FROM fusion_aliases WHERE id=?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((run_id, saved_request)) = alias {
            ensure!(
                saved_request == request,
                "Fusion invocation key reused with a different input"
            );
            let raw: String = tx.query_row(
                "SELECT data FROM fusion_runs WHERE id=?1",
                [run_id],
                |row| row.get(0),
            )?;
            return Ok((serde_json::from_str(&raw)?, false));
        }
        // Restrict automatic reuse to this turn and identical inputs; a new user
        // turn may legitimately change evidence or the world outside this store.
        let mut statement = tx.prepare("SELECT data FROM fusion_runs WHERE parent_session=?1 AND status='completed' AND ((?2 IS NOT NULL AND (id=?2 OR (parent_run=?3 AND json_extract(data,'$.lineage.revisit.previous_run_id')=?2))) OR (?2 IS NULL AND parent_run=?3)) ORDER BY rowid DESC")?;
        let previous = statement
            .query_map(
                params![
                    parent.session_id,
                    revisit.as_ref().map(|r| &r.previous_run_id),
                    parent.run_id
                ],
                |row| row.get::<_, String>(0),
            )?
            .map(|raw| -> Result<Consultation> { Ok(serde_json::from_str(&raw?)?) })
            .collect::<Result<Vec<_>>>()?;
        drop(statement);
        let compatible = |old: &&Consultation| {
            old.parent.database_id == parent.database_id
                && old.workspace == workspace
                && old
                    .result
                    .as_ref()
                    .is_some_and(|r| !r.conclusion.trim().is_empty())
        };
        let lineage = if let Some(revisit) = revisit {
            ensure!(
                !revisit.reason.trim().is_empty(),
                "Reopening needs a concrete reason"
            );
            if let Some(reused) = previous.iter().filter(compatible).find(|old| {
                input.read_scope.is_empty()
                    && old.parent.run_id == parent.run_id
                    && old.lineage.as_ref().map(|l| &l.revisit) == Some(&revisit)
                    && serde_json::to_value(&old.input).ok() == serde_json::to_value(&input).ok()
            }) {
                Self::record_alias(&tx, &id, &parent, reused, &request)?;
                tx.commit()?;
                return Ok((reused.clone(), false));
            }
            let old = previous
                .iter()
                .filter(compatible)
                .find(|old| old.id == revisit.previous_run_id)
                .context(
                    "Reopening requires a completed decision in this conversation and workspace",
                )?;
            if revisit.kind == crate::RevisitKind::UserScopeChange {
                let quote = revisit
                    .user_scope_quote
                    .as_deref()
                    .filter(|q| !q.trim().is_empty())
                    .context(
                        "User scope changes require user_scope_quote from the current request",
                    )?;
                let request = input
                    .parent_request
                    .as_deref()
                    .context("Missing current user request")?;
                ensure!(
                    request.contains(quote) && old.input.parent_request.as_deref() != Some(request),
                    "Scope change must quote a new user request"
                );
            } else {
                // Closed tasks retain the complete new user turn as question;
                // general consultations can add new facts in evidence/background
                // without changing the decision question itself.
                let sealed_followup = old.input.answer_only
                    && input.answer_only
                    && old.parent.run_id != parent.run_id
                    && old.input.parent_request != input.parent_request;
                ensure!(old.input.goal == input.goal && old.input.constraints == input.constraints
                    && (old.input.question == input.question || sealed_followup),
                    "Reopening must preserve the previous question, goal and constraints; only a quoted user_scope_change may change the criterion");
            }
            Some(crate::DecisionLineage {
                revisit,
                previous_input: old.input.clone(),
                previous_result: old.result.clone().context("Missing prior result")?,
            })
        } else {
            if let Some(old) = previous.iter().filter(compatible).find(|old| {
                old.parent.run_id == parent.run_id && old.input.question == input.question
            }) {
                ensure!(input.read_scope.is_empty() && serde_json::to_value(&old.input)? == serde_json::to_value(&input)?,
                    "Decision {} already completed. File-scoped decisions need an explicit revisit to capture current files. Use revisit with its ID and a concrete new_evidence, counterexample, corrected_inference or user_scope_change reason", old.id);
                Self::record_alias(&tx, &id, &parent, old, &request)?;
                tx.commit()?;
                return Ok((old.clone(), false));
            }
            None
        };
        let settings = Self::read_settings(&tx)?;
        ensure!(settings.enabled, "Fusion is disabled in settings");
        let root = self.root.join("snapshots").join(&id);
        let run = Consultation {
            id: id.clone(),
            parent,
            input,
            workspace: workspace.into(),
            snapshot_root: root
                .to_str()
                .context("Fusion requires a Unicode snapshot path")?
                .into(),
            status: "preparing".into(),
            phase: "preparing".into(),
            completeness: "none".into(),
            configuration: Some(settings.configuration),
            report: Some(crate::ExecutionReport::default()),
            lineage,
            result: None,
            error: None,
            created_at: now_ms(),
            updated_at: now_ms(),
        };
        let config = run
            .configuration
            .as_ref()
            .context("Missing Fusion configuration")?;
        config.validate()?;
        let models = config
            .panel
            .iter()
            .map(|entry| entry.model.as_str())
            .collect::<Vec<_>>();
        tx.execute("INSERT INTO fusion_runs(id,parent_session,parent_run,tool_call,status,data) VALUES(?1,?2,?3,?4,?5,?6)",params![run.id,run.parent.session_id,run.parent.run_id,run.parent.tool_call_id,run.status,serde_json::to_string(&run)?])?;
        tx.execute(
            "INSERT INTO fusion_inputs VALUES(?1,?2)",
            params![run.id, serde_json::to_string(&run.input)?],
        )?;
        append(
            &tx,
            &run.id,
            "created",
            json!({"question":run.input.question,"models":models,"moderator":config.moderator.model,"configuration":config}),
        )?;
        tx.commit()?;
        Ok((run, true))
    }

    fn change(
        &self,
        id: &str,
        owner: Option<&str>,
        kind: &str,
        f: impl FnOnce(&mut Consultation),
    ) -> Result<bool> {
        self.change_on(&mut self.connect()?, id, owner, kind, f)
    }

    fn change_on(
        &self,
        db: &mut Connection,
        id: &str,
        owner: Option<&str>,
        kind: &str,
        f: impl FnOnce(&mut Consultation),
    ) -> Result<bool> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (raw, recorded_owner): (String, Option<String>) = tx.query_row(
            "SELECT data,owner FROM fusion_runs WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut run: Consultation = serde_json::from_str(&raw)?;
        if run.terminal() || owner.is_some_and(|o| recorded_owner.as_deref() != Some(o)) {
            return Ok(false);
        }
        f(&mut run);
        run.updated_at = now_ms();
        tx.execute(
            "UPDATE fusion_runs SET status=?2,data=?3 WHERE id=?1",
            params![id, run.status, serde_json::to_string(&run)?],
        )?;
        append(
            &tx,
            id,
            kind,
            json!({"status":run.status,"phase":run.phase,"error":run.error,"report": if matches!(kind, "report" | "failed") { serde_json::to_value(&run.report)? } else { Value::Null }}),
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn save_report(
        &self,
        id: &str,
        owner: Option<&str>,
        report: &crate::ExecutionReport,
    ) -> Result<()> {
        ensure!(
            self.change(id, owner, "report", |run| run.report = Some(report.clone()))?,
            "Fusion stopped or ownership changed"
        );
        Ok(())
    }

    pub fn ready(&self, id: &str) -> Result<()> {
        self.change(id, None, "queued", |r| r.status = "queued".into())?;
        Ok(())
    }
    pub fn phase(&self, id: &str, owner: &str, phase: &str) -> Result<bool> {
        self.change(id, Some(owner), "phase", |r| r.phase = phase.into())
    }
    pub fn fail(&self, id: &str, owner: Option<&str>, error: &str) -> Result<()> {
        self.change(id, owner, "failed", |r| {
            // A concurrently committed conclusion wins over a timeout observer.
            if r.result.is_some() {
                return;
            }
            if let Some(report) = &mut r.report {
                report.note(
                    "execution_failed",
                    &r.phase,
                    None,
                    Some(crate::FailureKind::classify(error)),
                );
            }
            r.status = "failed".into();
            r.completeness = "none".into();
            r.error = Some(error.into());
        })?;
        Ok(())
    }
    pub fn cancel(&self, id: &str) -> Result<()> {
        self.change(id, None, "cancelled", |r| r.status = "cancelled".into())?;
        Ok(())
    }
    pub fn finish(
        &self,
        id: &str,
        owner: &str,
        mut result: Conclusion,
        completeness: &str,
    ) -> Result<()> {
        if let Some(answer) = &result.final_answer {
            ensure!(!answer.trim().is_empty(), "Empty closed-task final answer");
            ensure!(
                self.get(id)?.input.answer_only,
                "Direct final answer requires sealed parent scope"
            );
        }
        result.fusion_run_id = id.into();
        result.completeness = completeness.into();
        self.change(id, Some(owner), "result_ready", |r| {
            r.status = "delivering".into();
            r.completeness = completeness.into();
            r.result = Some(result);
        })?;
        Ok(())
    }
    pub fn delivered(&self, id: &str) -> Result<()> {
        self.change(id, None, "delivered", |r| r.status = "completed".into())?;
        Ok(())
    }

    pub fn claim(&self, owner: &str) -> Result<Option<Consultation>> {
        self.claim_on(&mut self.connect()?, owner)
    }

    fn claim_on(&self, db: &mut Connection, owner: &str) -> Result<Option<Consultation>> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: Option<String> = tx
            .query_row(
                "SELECT data FROM fusion_runs WHERE status='queued' ORDER BY rowid LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let mut run: Consultation = serde_json::from_str(&raw)?;
        run.status = "running".into();
        run.updated_at = now_ms();
        tx.execute(
            "UPDATE fusion_runs SET status='running',owner=?2,data=?3 WHERE id=?1",
            params![run.id, owner, serde_json::to_string(&run)?],
        )?;
        append(&tx, &run.id, "claimed", json!({"owner":owner}))?;
        tx.commit()?;
        Ok(Some(run))
    }

    /// Interrupt work left by a previous Host and return the steps it interrupted,
    /// so the caller can abort their child runs without reading the store twice.
    /// Each run and step keeps its own transaction, as it had when every update
    /// also opened a fresh connection; one failed row still does not roll back
    /// the rows already reconciled.
    pub fn reconcile(&self) -> Result<Vec<Step>> {
        self.reconcile_on(&mut self.connect()?)
    }

    fn reconcile_on(&self, db: &mut Connection) -> Result<Vec<Step>> {
        let mut unfinished = Self::unfinished_steps_on(db)?;
        let ids=db.prepare("SELECT id FROM fusion_runs WHERE status IN ('running','preparing','queued','delivering')")?.query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for id in ids {
            self.change_on(db,&id,None,"interrupted",|r|{r.status="interrupted".into();r.error=Some("Host restarted; original consultation was interrupted. Do not silently repeat it.".into());})?;
        }
        for step in &mut unfinished {
            step.status = "interrupted".into();
            step.error = Some("Host restarted; this step was interrupted".into());
            step.finished_at = Some(now_ms());
            self.record_step_on(db, step)?;
        }
        Ok(unfinished)
    }

    pub fn record_step(&self, step: &Step) -> Result<()> {
        self.record_step_on(&mut self.connect()?, step)
    }

    fn record_step_on(&self, db: &mut Connection, step: &Step) -> Result<()> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("INSERT INTO fusion_steps VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET data=excluded.data",params![step.id,step.fusion_run_id,serde_json::to_string(step)?])?;
        tx.execute(
            "INSERT OR IGNORE INTO fusion_participants VALUES(?1,?2,?3)",
            params![step.fusion_run_id, step.participant, step.model],
        )?;
        tx.execute("INSERT INTO fusion_messages VALUES(?1,?2,?3,?4) ON CONFLICT(step_id) DO UPDATE SET session_id=excluded.session_id,agent_run_id=excluded.agent_run_id",params![step.id,step.fusion_run_id,step.session_id,step.agent_run_id])?;
        append(
            &tx,
            &step.fusion_run_id,
            "step",
            json!({"step_id":step.id,"phase":step.phase,"participant":step.participant,"status":step.status,"session_id":step.session_id,"agent_run_id":step.agent_run_id,"failure_kind":step.failure_kind,"settings":step.settings,"report_quality":step.report_quality}),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_issues(&self, id: &str, issues: &Value) -> Result<()> {
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(items) = issues.get("issues").and_then(Value::as_array) {
            for (n, item) in items.iter().enumerate() {
                let issue_id = format!("I{}", n + 1);
                tx.execute(
                    "INSERT INTO fusion_issues VALUES(?1,?2,?3)",
                    params![id, issue_id, item.to_string()],
                )?;
                for stance in item["stances"].as_array().into_iter().flatten() {
                    tx.execute(
                        "INSERT OR REPLACE INTO fusion_positions VALUES(?1,?2,?3,?4)",
                        params![
                            id,
                            issue_id,
                            stance["participant"]
                                .as_str()
                                .context("Missing participant")?,
                            stance.to_string()
                        ],
                    )?;
                }
            }
        }
        append(&tx, id, "issues", issues.clone())?;
        tx.commit()?;
        Ok(())
    }

    pub fn unfinished_steps(&self) -> Result<Vec<Step>> {
        Self::unfinished_steps_on(&self.connect()?)
    }

    fn unfinished_steps_on(db: &Connection) -> Result<Vec<Step>> {
        let rows=db.prepare("SELECT data FROM fusion_steps WHERE json_extract(data,'$.status') IN ('starting','running')")?.query_map([],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|raw| Ok(serde_json::from_str(&raw)?))
            .collect()
    }
    pub fn child_sessions(&self) -> Result<Vec<String>> {
        let db = self.connect()?;
        let rows = db
            .prepare("SELECT DISTINCT session_id FROM fusion_messages WHERE session_id<>''")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }
    pub fn runs_for_parent(&self, session: &str) -> Result<Vec<Consultation>> {
        let db = self.connect()?;
        let rows = db
            .prepare("SELECT data FROM fusion_runs WHERE parent_session=?1")?
            .query_map([session], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|raw| Ok(serde_json::from_str(&raw)?))
            .collect()
    }
    /// Purge only after the parent and linked child transcripts are deleted.
    pub fn purge_parent(&self, session: &str) -> Result<()> {
        for run in self.runs_for_parent(session)? {
            let mut db = self.connect()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for table in [
                "fusion_aliases",
                "fusion_positions",
                "fusion_issues",
                "fusion_messages",
                "fusion_participants",
                "fusion_inputs",
                "fusion_events",
                "fusion_steps",
            ] {
                tx.execute(&format!("DELETE FROM {table} WHERE run_id=?1"), [&run.id])?;
            }
            tx.execute("DELETE FROM fusion_runs WHERE id=?1", [&run.id])?;
            tx.commit()?;
            let expected = self.root.join("snapshots").join(&run.id);
            if expected.exists() {
                std::fs::remove_dir_all(expected)?;
            }
        }
        Ok(())
    }

    pub fn steps(&self, id: &str) -> Result<Vec<Step>> {
        let db = self.connect()?;
        let rows = db
            .prepare("SELECT data FROM fusion_steps WHERE run_id=?1 ORDER BY rowid")?
            .query_map([id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|s| Ok(serde_json::from_str(&s)?))
            .collect()
    }
    pub fn discussion(&self, id: &str) -> Result<Discussion> {
        let db = self.connect()?;
        let events=db.prepare("SELECT seq,kind,data,timestamp FROM fusion_events WHERE run_id=?1 ORDER BY seq LIMIT 256")?.query_map([id],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Discussion {
            run: self.get(id)?,
            steps: self.steps(id)?,
            events: events
                .into_iter()
                .map(|(seq, kind, data, timestamp)| {
                    Ok(Event {
                        seq,
                        fusion_run_id: id.into(),
                        kind,
                        data: serde_json::from_str(&data)?,
                        timestamp,
                    })
                })
                .collect::<Result<_>>()?,
        })
    }
}

fn append(db: &Connection, id: &str, kind: &str, data: Value) -> Result<()> {
    db.execute(
        "INSERT INTO fusion_events(run_id,kind,data,timestamp) VALUES(?1,?2,?3,?4)",
        params![id, kind, data.to_string(), now_ms()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_store_connection_keeps_the_wal_bounded_where_reopening_grows_it() {
        // Unique values force one real frame per heartbeat, so the result does
        // not depend on how many milliseconds the loop takes.
        let run = |ticks: usize, bound: bool| {
            let dir = tempfile::tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            let db_path = store.root().join("fusion.db");
            let before = connection_open_count_at(&db_path);
            let mut connection = bound.then(|| store.connection().unwrap());
            for i in 0..ticks {
                let owner = format!("owner-{i}");
                if let Some(connection) = connection.as_mut() {
                    connection.heartbeat(&owner).unwrap();
                    assert!(connection.claim(&owner).unwrap().is_none());
                } else {
                    store.heartbeat(&owner).unwrap();
                    assert!(store.claim(&owner).unwrap().is_none());
                }
            }
            let opens = connection_open_count_at(&db_path) - before;
            let wal = std::fs::metadata(dir.path().join("fusion/fusion.db-wal"))
                .map(|meta| meta.len())
                .unwrap_or(0);
            (wal, opens)
        };
        let ticks = 1_500;
        let (bound, bound_opens) = run(ticks, true);
        let (reopened, reopened_opens) = run(ticks, false);
        assert_eq!(
            bound_opens, 1,
            "the admission connection must be the only one opened"
        );
        assert!(
            reopened_opens >= ticks as u64 * 2,
            "reopening per operation must open two connections per tick, got {reopened_opens}"
        );
        // The persistent connection's autocheckpoint resets the WAL at 1000
        // frames; connections that close every operation never reach that
        // threshold, so the WAL keeps growing linearly.
        assert!(
            bound <= 5 * 1024 * 1024,
            "a long-lived admission connection must keep the WAL reset, got {bound} bytes"
        );
        assert!(
            reopened > bound + 1024 * 1024,
            "reopening per operation must show the WAL growth this guards against: \
             bound={bound}, reopened={reopened}"
        );
    }

    #[test]
    fn incompatible_host_heartbeat_cannot_admit_new_input_contracts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.heartbeat("owner").unwrap();
        assert!(store.host_available());
        for version in [None, Some(crate::INPUT_POLICY_VERSION + 1)] {
            let mut heartbeat = json!({"owner":"old-or-new-host", "at":now_ms()});
            if let Some(version) = version {
                heartbeat["input_policy_version"] = json!(version);
            }
            store
                .connect()
                .unwrap()
                .execute(
                    "UPDATE fusion_meta SET value=?1 WHERE key='host'",
                    [heartbeat.to_string()],
                )
                .unwrap();
            assert!(!store.host_available());
        }
        store.heartbeat("owner").unwrap();
        assert!(store.host_available());
    }

    #[test]
    fn same_parent_run_admits_further_discussions_without_losing_replay_identity() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut admissions: Vec<(Parent, ConsultationInput, String)> = Vec::new();
        for index in 0..8 {
            let parent = Parent {
                database_id: "db".into(),
                session_id: "s".into(),
                run_id: "r".into(),
                tool_call_id: format!("t{index}"),
            };
            let input = ConsultationInput {
                question: format!("Decision {index}?"),
                goal: "choose".into(),
                background: "new facts".into(),
                constraints: vec![],
                answer_only: false,
                parent_request: Some("Preserved user directions and constraints".into()),
                legacy_options: vec![],
                evidence: vec![],
                read_scope: vec![],
            };
            let (run, created) = store
                .prepare(parent.clone(), input.clone(), dir.path())
                .unwrap();
            assert!(created);
            assert!(admissions.iter().all(|(_, _, id)| id != &run.id));
            admissions.push((parent, input, run.id));
        }

        let reopened = Store::open(dir.path()).unwrap();
        for (parent, input, id) in &admissions {
            let (replayed, created) = reopened
                .prepare(parent.clone(), input.clone(), dir.path())
                .unwrap();
            assert!(!created);
            assert_eq!(&replayed.id, id);
            assert_eq!(&reopened.get(id).unwrap().parent, parent);
            assert_eq!(
                reopened.get(id).unwrap().input.parent_request,
                input.parent_request
            );
        }
        let (parent, mut conflict, _) = admissions.pop().unwrap();
        conflict.question = "different decision for the same call".into();
        assert!(reopened.prepare(parent, conflict, dir.path()).is_err());
    }

    #[test]
    fn completed_decisions_reuse_and_reopening_inherits_frozen_criterion() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let parent = Parent {
            database_id: "db".into(),
            session_id: "s".into(),
            run_id: "r".into(),
            tool_call_id: "t1".into(),
        };
        let input: ConsultationInput = serde_json::from_value(json!({"question":"Choose storage","goal":"Keep data","background":"Workload unknown","constraints":["Preserve records"],"parent_request":"Choose storage"})).unwrap();
        let (old, _) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        store.ready(&old.id).unwrap();
        store.claim("owner").unwrap().unwrap();
        store
            .finish(
                &old.id,
                "owner",
                Conclusion {
                    conclusion: "Use SQLite provisionally".into(),
                    unresolved: vec!["Check write concurrency".into()],
                    ..Default::default()
                },
                "full",
            )
            .unwrap();
        store.delivered(&old.id).unwrap();
        let mut parent = parent;
        parent.tool_call_id = "t2".into();
        let (reused, created) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        assert!(!created);
        assert_eq!(reused.id, old.id);
        assert_eq!(store.for_tool("s", "r", "t2").unwrap().unwrap().id, old.id);
        let (_, created) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        assert!(!created);
        let mut changed = input.clone();
        changed.evidence.push("Observed concurrent writers".into());
        assert!(store
            .prepare(parent.clone(), changed.clone(), dir.path())
            .is_err());
        parent.tool_call_id = "reopen".into();
        let revisit = crate::Revisit {
            previous_run_id: old.id.clone(),
            kind: crate::RevisitKind::NewEvidence,
            reason: "Observed concurrent writers".into(),
            user_scope_quote: None,
        };
        let (new, created) = store
            .prepare_with_revisit(
                parent.clone(),
                changed.clone(),
                dir.path(),
                Some(revisit.clone()),
            )
            .unwrap();
        assert!(created);
        assert_eq!(
            new.lineage.as_ref().unwrap().previous_result.unresolved,
            vec!["Check write concurrency"]
        );
        assert_eq!(
            serde_json::to_value(new.configuration).unwrap(),
            serde_json::to_value(old.configuration).unwrap()
        );
        let (_, created) = store
            .prepare_with_revisit(
                parent.clone(),
                changed.clone(),
                dir.path(),
                Some(revisit.clone()),
            )
            .unwrap();
        assert!(!created);
        store.ready(&new.id).unwrap();
        store.claim("owner").unwrap().unwrap();
        store
            .finish(
                &new.id,
                "owner",
                Conclusion {
                    conclusion: "Still use SQLite provisionally".into(),
                    ..Default::default()
                },
                "full",
            )
            .unwrap();
        store.delivered(&new.id).unwrap();
        let mut repeat_parent = parent.clone();
        repeat_parent.tool_call_id = "repeat-revisit".into();
        let (reused, created) = store
            .prepare_with_revisit(
                repeat_parent,
                changed.clone(),
                dir.path(),
                Some(revisit.clone()),
            )
            .unwrap();
        assert!(!created);
        assert_eq!(reused.id, new.id);
        assert_eq!(
            store
                .for_tool("s", "r", "repeat-revisit")
                .unwrap()
                .unwrap()
                .id,
            new.id
        );
        let mut wrong_revisit = revisit.clone();
        wrong_revisit.reason = "Different replay reason".into();
        assert!(store
            .prepare_with_revisit(
                parent.clone(),
                changed.clone(),
                dir.path(),
                Some(wrong_revisit)
            )
            .is_err());
        parent.tool_call_id = "t3".into();
        changed.question = "Which storage might possibly work?".into();
        assert!(store
            .prepare_with_revisit(
                parent.clone(),
                changed.clone(),
                dir.path(),
                Some(revisit.clone())
            )
            .is_err());
        changed.question = input.question.clone();
        changed.goal = "Discard data".into();
        assert!(store
            .prepare_with_revisit(
                parent.clone(),
                changed.clone(),
                dir.path(),
                Some(revisit.clone())
            )
            .is_err());
        let mut scope = revisit.clone();
        scope.kind = crate::RevisitKind::UserScopeChange;
        scope.user_scope_quote = Some("Discard data".into());
        assert!(store
            .prepare_with_revisit(
                parent.clone(),
                changed.clone(),
                dir.path(),
                Some(scope.clone())
            )
            .is_err());
        changed.parent_request = Some("Discard data and choose storage".into());
        store
            .prepare_with_revisit(parent.clone(), changed.clone(), dir.path(), Some(scope))
            .unwrap();
        parent.tool_call_id = "t4".into();
        parent.session_id = "other".into();
        assert!(store
            .prepare_with_revisit(parent, input, dir.path(), Some(revisit))
            .is_err());
        store.purge_parent("s").unwrap();
        assert!(store.for_tool("s", "r", "t2").unwrap().is_none());
        assert!(store
            .for_tool("s", "r", "repeat-revisit")
            .unwrap()
            .is_none());
    }

    #[test]
    fn file_scoped_revisits_capture_fresh_snapshots_instead_of_reusing_old_results() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut parent = Parent {
            database_id: "db".into(),
            session_id: "s".into(),
            run_id: "r".into(),
            tool_call_id: "first".into(),
        };
        let input: ConsultationInput = serde_json::from_value(json!({"question":"Review implementation","goal":"Find defects","background":"Workspace code","constraints":[],"read_scope":["src"]})).unwrap();
        let (old, _) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        store.ready(&old.id).unwrap();
        store.claim("owner").unwrap().unwrap();
        store
            .finish(
                &old.id,
                "owner",
                Conclusion {
                    conclusion: "Review complete for the old snapshot".into(),
                    ..Default::default()
                },
                "full",
            )
            .unwrap();
        store.delivered(&old.id).unwrap();
        parent.tool_call_id = "again".into();
        assert!(store
            .prepare(parent.clone(), input.clone(), dir.path())
            .is_err());
        let revisit = crate::Revisit {
            previous_run_id: old.id,
            kind: crate::RevisitKind::NewEvidence,
            reason: "Inspect current files after implementation changes".into(),
            user_scope_quote: None,
        };
        let (new, created) = store
            .prepare_with_revisit(
                parent.clone(),
                input.clone(),
                dir.path(),
                Some(revisit.clone()),
            )
            .unwrap();
        assert!(created);
        store.ready(&new.id).unwrap();
        store.claim("owner").unwrap().unwrap();
        store
            .finish(
                &new.id,
                "owner",
                Conclusion {
                    conclusion: "Current snapshot reviewed".into(),
                    ..Default::default()
                },
                "full",
            )
            .unwrap();
        store.delivered(&new.id).unwrap();
        parent.tool_call_id = "fresh".into();
        let (fresh, created) = store
            .prepare_with_revisit(parent, input, dir.path(), Some(revisit))
            .unwrap();
        assert!(created);
        assert_ne!(fresh.snapshot_root, new.snapshot_root);
    }

    #[test]
    fn history_reads_allow_databases_without_the_new_alias_table() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .connect()
            .unwrap()
            .execute("DROP TABLE fusion_aliases", [])
            .unwrap();
        let old = Store::existing(dir.path()).unwrap();
        assert!(old.for_tool("s", "r", "t").unwrap().is_none());
        Store::open(dir.path()).unwrap();
        assert!(old.for_tool("s", "r", "t").unwrap().is_none());
        let restored: bool = old
            .connect()
            .unwrap()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='fusion_aliases')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            restored,
            "opening an existing store still repairs the schema"
        );
    }

    #[test]
    fn saved_deadline_policy_upgrades_without_changing_thinking_or_history() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let mut saved = crate::Settings::default();
        saved.configuration.version = 2;
        saved.configuration.step_timeout_secs = 300;
        saved.configuration.run_timeout_secs = 2700;
        saved.configuration.idle_timeout_secs = None;
        saved.configuration.moderator.thinking_level = "high".into();
        saved.configuration.panel[0].thinking_level = "low".into();
        saved.revision = 7;
        store
            .connect()
            .unwrap()
            .execute(
                "INSERT INTO fusion_meta(key,value) VALUES('settings',?1)",
                [serde_json::to_string(&saved).unwrap()],
            )
            .unwrap();
        let parent = Parent {
            database_id: "db".into(),
            session_id: "s".into(),
            run_id: "r".into(),
            tool_call_id: "t".into(),
        };
        let input = ConsultationInput {
            question: "Question?".into(),
            goal: "Answer".into(),
            background: "Facts".into(),
            constraints: vec![],
            answer_only: false,
            parent_request: None,
            legacy_options: vec![],
            evidence: vec![],
            read_scope: vec![],
        };
        let (new, _) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        assert_eq!(new.configuration.as_ref().unwrap().step_timeout_secs, 0);
        assert_eq!(
            new.configuration.as_ref().unwrap().idle_timeout_secs,
            Some(300)
        );
        let mut historic = new.clone();
        historic.configuration = Some(saved.configuration.clone());
        store
            .connect()
            .unwrap()
            .execute(
                "UPDATE fusion_runs SET data=?2 WHERE id=?1",
                params![historic.id, serde_json::to_string(&historic).unwrap()],
            )
            .unwrap();
        let loaded = store.settings().unwrap();
        assert_eq!(loaded.configuration.step_timeout_secs, 0);
        assert_eq!(
            loaded.configuration.moderator,
            saved.configuration.moderator
        );
        assert_eq!(loaded.configuration.panel, saved.configuration.panel);
        assert_eq!(loaded.revision, 7);
        let (replayed, created) = store.prepare(parent, input, dir.path()).unwrap();
        assert!(!created);
        assert_eq!(replayed.configuration.unwrap().step_timeout_secs, 300);
        let updated = store
            .update_settings(crate::SettingsPatch {
                expected_revision: 7,
                enabled: None,
                configuration: Some(saved.configuration.clone()),
            })
            .unwrap();
        assert_eq!(updated.configuration.step_timeout_secs, 0);
        assert_eq!(
            updated.configuration.moderator,
            saved.configuration.moderator
        );
        assert_eq!(updated.revision, 8);
    }

    #[test]
    fn settings_are_durable_revisioned_and_frozen_at_admission() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let defaults = store.settings().unwrap();
        let parent = Parent {
            database_id: "db".into(),
            session_id: "s".into(),
            run_id: "r".into(),
            tool_call_id: "t".into(),
        };
        let input = ConsultationInput {
            question: "A or B?".into(),
            goal: "choose".into(),
            background: "facts".into(),
            constraints: vec![],
            answer_only: false,
            parent_request: None,
            legacy_options: vec![],
            evidence: vec![],
            read_scope: vec![],
        };
        let (original, _) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        let mut config = defaults.configuration.clone();
        config.panel = vec![config.moderator.clone(); 5];
        config.panel[0].thinking_level = "low".into();
        let changed = store
            .update_settings(crate::SettingsPatch {
                expected_revision: 0,
                enabled: None,
                configuration: Some(config.clone()),
            })
            .unwrap();
        assert_eq!(
            Store::open(dir.path()).unwrap().settings().unwrap(),
            changed
        );
        assert!(store
            .update_settings(crate::SettingsPatch {
                expected_revision: 0,
                enabled: Some(false),
                configuration: None
            })
            .is_err());
        assert!(store.settings().unwrap().enabled);
        assert_eq!(
            store.get(&original.id).unwrap().configuration,
            Some(defaults.configuration)
        );
        let mut next_parent = parent.clone();
        next_parent.tool_call_id = "next".into();
        let (next, _) = store
            .prepare(next_parent.clone(), input.clone(), dir.path())
            .unwrap();
        assert_eq!(next.configuration, Some(config));
        store
            .update_settings(crate::SettingsPatch {
                expected_revision: changed.revision,
                enabled: Some(false),
                configuration: None,
            })
            .unwrap();
        assert!(!store.prepare(parent, input.clone(), dir.path()).unwrap().1);
        next_parent.tool_call_id = "disabled".into();
        assert!(store.prepare(next_parent, input, dir.path()).is_err());
    }

    #[test]
    fn claims_are_exclusive_and_terminal_result_cannot_win_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let parent = Parent {
            database_id: "db:0".into(),
            session_id: "parent".into(),
            run_id: "r".into(),
            tool_call_id: "t".into(),
        };
        let input = ConsultationInput {
            question: "A or B?".into(),
            goal: "choose".into(),
            background: "facts".into(),
            constraints: vec![],
            answer_only: false,
            parent_request: None,
            legacy_options: vec![],
            evidence: vec![],
            read_scope: vec![],
        };
        let (run, _) = store.prepare(parent, input, dir.path()).unwrap();
        store.ready(&run.id).unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles = (0..2)
            .map(|n| {
                let store = store.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    store.claim(&format!("owner{n}")).unwrap()
                })
            })
            .collect::<Vec<_>>();
        assert_eq!(
            handles
                .into_iter()
                .filter_map(|h| h.join().unwrap())
                .count(),
            1
        );
        assert!(store.latest_for_session("other").unwrap().is_none());
        assert_eq!(
            store.latest_for_session("parent").unwrap().unwrap().id,
            run.id
        );
        store.cancel(&run.id).unwrap();
        let result = Conclusion {
            fusion_run_id: String::new(),
            conclusion: "late".into(),
            decision_audit: None,
            final_answer: None,
            rationale: vec![],
            conditions: vec![],
            unresolved: vec![],
            next_steps: vec![],
            completeness: String::new(),
        };
        store.finish(&run.id, "owner0", result, "full").unwrap();
        assert_eq!(store.get(&run.id).unwrap().status, "cancelled");
        assert!(store.get(&run.id).unwrap().result.is_none());
        store.purge_parent("parent").unwrap();
        assert!(store.latest_for_session("parent").unwrap().is_none());
    }
    #[test]
    fn idempotency_claim_and_cancel_fence() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let parent = Parent {
            database_id: "db".into(),
            session_id: "s".into(),
            run_id: "r".into(),
            tool_call_id: "t".into(),
        };
        let input = ConsultationInput {
            question: "A or B?".into(),
            goal: "choose".into(),
            background: "facts".into(),
            constraints: vec![],
            answer_only: false,
            parent_request: None,
            legacy_options: vec![],
            evidence: vec![],
            read_scope: vec![],
        };
        let (run, created) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        assert!(created);
        assert_eq!(run.configuration, Some(crate::Configuration::default()));
        assert!(
            !store
                .prepare(parent.clone(), input.clone(), dir.path())
                .unwrap()
                .1
        );
        let mut conflict = input;
        conflict.goal = "different".into();
        assert!(store.prepare(parent, conflict, dir.path()).is_err());
        store.ready(&run.id).unwrap();
        assert_eq!(store.claim("owner").unwrap().unwrap().id, run.id);
        assert!(store.claim("owner2").unwrap().is_none());
        store.cancel(&run.id).unwrap();
        assert!(!store.phase(&run.id, "owner", "synthesizing").unwrap());
        assert_eq!(store.get(&run.id).unwrap().status, "cancelled");
        // Existing archived rows predate configuration snapshots. Reading or
        // reattaching must not invent a policy that was never used.
        let mut legacy = serde_json::to_value(store.get(&run.id).unwrap()).unwrap();
        legacy.as_object_mut().unwrap().remove("configuration");
        legacy.as_object_mut().unwrap().remove("report");
        store
            .connect()
            .unwrap()
            .execute(
                "UPDATE fusion_runs SET data=?1 WHERE id=?2",
                params![legacy.to_string(), run.id],
            )
            .unwrap();
        assert!(store.get(&run.id).unwrap().configuration.is_none());
        assert!(store.get(&run.id).unwrap().report.is_none());
    }
    #[test]
    fn failure_envelope_preserves_public_evidence_and_cancellation_wins() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let parent = Parent {
            database_id: "db".into(),
            session_id: "s".into(),
            run_id: "r".into(),
            tool_call_id: "t".into(),
        };
        let input = ConsultationInput {
            question: "choose".into(),
            goal: "decide".into(),
            background: "facts".into(),
            constraints: vec![],
            answer_only: false,
            parent_request: None,
            legacy_options: vec![],
            evidence: vec![],
            read_scope: vec![],
        };
        let (run, _) = store
            .prepare(parent.clone(), input.clone(), dir.path())
            .unwrap();
        store.ready(&run.id).unwrap();
        store.claim("owner").unwrap();
        let mut report = crate::ExecutionReport::default();
        report.note(
            "moderator_failed",
            "synthesizing",
            Some("moderator"),
            Some(crate::FailureKind::Authentication),
        );
        report.available_results.push(crate::AvailableResult {
            step_id: "s1".into(),
            phase: "analyzing".into(),
            participant: "P1".into(),
            model: "custom/a".into(),
            text: "Public analysis".into(),
            truncated: false,
        });
        store.save_report(&run.id, Some("owner"), &report).unwrap();
        store.fail(&run.id, Some("owner"), "HTTP 401").unwrap();
        let failed = store.get(&run.id).unwrap();
        let output: Value = serde_json::from_str(&failed.tool_output().unwrap()).unwrap();
        assert_eq!(output["status"], "failed");
        assert_eq!(output["has_conclusion"], false);
        assert!(output.get("continuation").is_none());
        assert!(output["conclusion"].is_null());
        assert!(output.get("report").is_none());
        assert!(output.get("coverage").is_some());
        assert_eq!(output["available_results"][0]["text"], "Public analysis");
        assert_eq!(output["available_results"][0]["participant"], "P1");
        assert_eq!(
            failed.report.unwrap().degradations[0].kind,
            Some(crate::FailureKind::Authentication)
        );
        assert!(store.save_report(&run.id, Some("owner"), &report).is_err());
        let mut next = parent;
        next.tool_call_id = "t2".into();
        let (cancelled, _) = store.prepare(next, input, dir.path()).unwrap();
        store.cancel(&cancelled.id).unwrap();
        assert!(store.save_report(&cancelled.id, None, &report).is_err());
        store.fail(&cancelled.id, None, "late failure").unwrap();
        assert_eq!(store.get(&cancelled.id).unwrap().status, "cancelled");
    }
    #[test]
    fn timeout_observer_cannot_replace_an_already_committed_conclusion() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let parent = Parent {
            database_id: "db".into(),
            session_id: "s".into(),
            run_id: "r".into(),
            tool_call_id: "t".into(),
        };
        let input = ConsultationInput {
            question: "choose".into(),
            goal: "decide".into(),
            background: "facts".into(),
            constraints: vec![],
            answer_only: false,
            parent_request: None,
            legacy_options: vec![],
            evidence: vec![],
            read_scope: vec![],
        };
        let (run, _) = store.prepare(parent, input, dir.path()).unwrap();
        store.ready(&run.id).unwrap();
        store.claim("owner").unwrap();
        assert!(run.input.parent_request.is_none());
        let result = Conclusion {
            fusion_run_id: String::new(),
            conclusion: "A".into(),
            decision_audit: None,
            final_answer: None,
            rationale: vec!["facts".into()],
            conditions: vec![],
            unresolved: vec![],
            next_steps: vec![],
            completeness: String::new(),
        };
        store.finish(&run.id, "owner", result, "full").unwrap();
        store
            .fail(&run.id, None, "stale timeout observation")
            .unwrap();
        let run = store.get(&run.id).unwrap();
        assert_eq!(run.status, "delivering");
        assert_eq!(run.completeness, "full");
        let envelope: Value = serde_json::from_str(&run.tool_output().unwrap()).unwrap();
        assert_eq!(envelope["conclusion"], "A");
        assert_eq!(envelope["continuation"]["mode"], "apply_conclusion");
        assert_eq!(
            envelope["continuation"]["guidance"],
            crate::FOLLOW_THROUGH_POLICY
        );
        let mut completed = run.clone();
        completed.status = "completed".into();
        let delivered: Value = serde_json::from_str(&completed.tool_output().unwrap()).unwrap();
        assert_eq!(delivered["continuation"], envelope["continuation"]);
        let mut interrupted = run.clone();
        interrupted.status = "interrupted".into();
        let interrupted: Value = serde_json::from_str(&interrupted.tool_output().unwrap()).unwrap();
        assert!(interrupted.get("continuation").is_none());
        for field in ["conditions", "next_steps", "report", "available_results"] {
            assert!(envelope.get(field).is_none());
        }
        assert_eq!(run.result.unwrap().conclusion, "A");
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::types::{ConsultationInput, Parent, Step};
    use serde_json::json;

    fn parent() -> Parent {
        Parent {
            database_id: "db".into(),
            session_id: "sess-1".into(),
            run_id: "run-1".into(),
            tool_call_id: "call-1".into(),
        }
    }

    fn input() -> ConsultationInput {
        ConsultationInput {
            question: "Which option?".into(),
            goal: "decide".into(),
            background: "context".into(),
            constraints: vec![],
            parent_request: None,
            answer_only: false,
            legacy_options: vec![],
            evidence: vec![],
            read_scope: vec![],
        }
    }

    fn step(run_id: &str, status: &str) -> Step {
        Step {
            id: "step-1".into(),
            fusion_run_id: run_id.into(),
            phase: "answers".into(),
            model: "model-a".into(),
            participant: "p1".into(),
            attempt: 1,
            input: "question".into(),
            session_id: String::new(),
            agent_run_id: String::new(),
            status: status.into(),
            output: String::new(),
            error: None,
            started_at: 1,
            finished_at: None,
            usage: json!({}),
            settings: None,
            failure_kind: None,
            report_quality: None,
        }
    }

    /// The queue-to-claim handoff: exactly one owner gets a queued run, and the
    /// status it is handed back with is the one the worker acts on.
    #[test]
    fn a_queued_run_is_claimed_once_and_records_its_steps() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (run, created) = store.prepare(parent(), input(), dir.path()).unwrap();
        assert!(created, "a first consultation must be created");

        store.ready(&run.id).unwrap();
        let claimed = store
            .claim("owner-a")
            .unwrap()
            .expect("a run marked ready must be claimable");
        assert_eq!(claimed.id, run.id, "the claim hands back the queued run");
        assert_eq!(
            claimed.status, "running",
            "a claimed run must be marked running before any work starts"
        );
        assert!(
            store.claim("owner-b").unwrap().is_none(),
            "a run already claimed must not be handed to a second owner"
        );

        let mut in_flight = step(&run.id, "running");
        store.record_step(&in_flight).unwrap();
        let unfinished = store.unfinished_steps().unwrap();
        assert_eq!(
            unfinished.len(),
            1,
            "a running step must be listed as unfinished, got {unfinished:?}"
        );
        assert_eq!(unfinished[0].id, "step-1");

        // Recording the same step again with a finished status must update that
        // row rather than add a second one: the step id is the identity.
        in_flight.status = "done".into();
        in_flight.finished_at = Some(2);
        store.record_step(&in_flight).unwrap();
        assert!(
            store.unfinished_steps().unwrap().is_empty(),
            "a finished step must no longer be listed as unfinished"
        );
        let steps = store.steps(&run.id).unwrap();
        assert_eq!(steps.len(), 1, "one step id is one row, got {steps:?}");
        assert_eq!(steps[0].status, "done", "the later status wins");
    }

    /// A host that dies mid-consultation leaves `running` rows behind. The next
    /// start has to interrupt them and say so in the transcript, because a
    /// silently repeated consultation would answer a question the user may have
    /// already acted on.
    #[test]
    fn a_restart_interrupts_the_run_and_its_steps_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (run, _) = store.prepare(parent(), input(), dir.path()).unwrap();
        store.ready(&run.id).unwrap();
        store.claim("owner-a").unwrap().expect("claim the run");
        store.record_step(&step(&run.id, "running")).unwrap();

        let interrupted = store.reconcile().unwrap();
        assert_eq!(interrupted.len(), 1);
        assert_eq!(interrupted[0].id, "step-1");
        assert_eq!(interrupted[0].status, "interrupted");

        let reconciled = store.get(&run.id).unwrap();
        assert_eq!(
            reconciled.status, "interrupted",
            "a run left running by a dead host must be interrupted"
        );
        let reason = reconciled
            .error
            .as_deref()
            .expect("an interrupted run must carry the reason");
        assert!(
            reason.contains("Do not silently repeat"),
            "the reason must warn against repeating the consultation, got {reason:?}"
        );
        assert!(
            store.unfinished_steps().unwrap().is_empty(),
            "no step may stay unfinished after reconciliation"
        );

        let discussion = store.discussion(&run.id).unwrap();
        let kinds: Vec<&str> = discussion.events.iter().map(|e| e.kind.as_str()).collect();
        assert!(
            kinds.contains(&"interrupted"),
            "the interruption must be in the transcript a reader replays, got {kinds:?}"
        );
        assert_eq!(
            discussion.steps.len(),
            1,
            "the interrupted step stays readable in the discussion"
        );
        assert_eq!(discussion.steps[0].status, "interrupted");
        assert_eq!(discussion.run.id, run.id);

        // Reconciling a store with nothing in flight is a no-op, not an error.
        assert!(
            store
                .reconcile()
                .expect("a second reconcile must be harmless")
                .is_empty(),
            "a step interrupted by the first reconcile is not returned again"
        );
    }

    /// Issues and the stances taken on them are what the moderator reads back;
    /// they must land in the tables keyed by the run, with one id per issue.
    #[test]
    fn recorded_issues_and_stances_are_stored_for_the_moderator() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (run, _) = store.prepare(parent(), input(), dir.path()).unwrap();
        store
            .record_issues(
                &run.id,
                &json!({"issues": [
                    {"title": "first", "stances": [{"participant": "p1"}, {"participant": "p2"}]},
                    {"title": "second", "stances": [{"participant": "p1"}]}
                ]}),
            )
            .unwrap();

        let db = store.connect().unwrap();
        let issues: Vec<(String, String)> = db
            .prepare("SELECT id, data FROM fusion_issues WHERE run_id=?1 ORDER BY id")
            .unwrap()
            .query_map([&run.id], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            issues.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["I1", "I2"],
            "issues are numbered in the order they were given"
        );
        assert!(
            issues[0].1.contains("first"),
            "the stored issue must be the one that was recorded, got {:?}",
            issues[0].1
        );

        let positions: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM fusion_positions WHERE run_id=?1",
                [&run.id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            positions, 3,
            "two stances on the first issue plus one on the second must be three positions"
        );

        // A stance with no participant is refused: the moderator keys on it.
        // This needs a run of its own — issue ids are `I1..` per run, so reusing
        // this one would fail on the primary key before reaching the check.
        let mut second = parent();
        second.tool_call_id = "call-2".into();
        let (other, _) = store.prepare(second, input(), dir.path()).unwrap();
        let error = store
            .record_issues(&other.id, &json!({"issues": [{"stances": [{}]}]}))
            .expect_err("a stance without a participant must be refused");
        assert!(
            error.to_string().contains("participant"),
            "the refusal must name the missing field, got {error}"
        );
    }

    /// A direct final answer is only legal for a sealed parent; anything else
    /// would let a general consultation answer instead of advising.
    #[test]
    fn a_final_answer_requires_a_sealed_parent_and_a_purge_removes_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let (run, _) = store.prepare(parent(), input(), dir.path()).unwrap();
        store.ready(&run.id).unwrap();
        store.claim("owner-a").unwrap().expect("claim the run");

        let mut conclusion = crate::types::Conclusion {
            conclusion: "prefer A".into(),
            ..Default::default()
        };
        conclusion.final_answer = Some("do A".into());
        let error = store
            .finish(&run.id, "owner-a", conclusion.clone(), "full")
            .expect_err("an unsealed consultation must not carry a final answer");
        assert!(
            error.to_string().contains("sealed parent scope"),
            "the refusal must explain the scope requirement, got {error}"
        );

        // Nothing was written by the refused finish: the run is still running.
        assert_eq!(
            store.get(&run.id).unwrap().status,
            "running",
            "a refused finish must leave the run where it was"
        );

        // Purging the parent session removes the run and its children.
        assert_eq!(store.runs_for_parent("sess-1").unwrap().len(), 1);
        store.purge_parent("sess-1").unwrap();
        assert!(
            store.runs_for_parent("sess-1").unwrap().is_empty(),
            "a purged parent must leave no run behind"
        );
        let remaining: i64 = store
            .connect()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM fusion_runs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0, "the run row itself must be deleted");
    }
}
