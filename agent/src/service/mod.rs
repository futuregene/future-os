//! Host-independent Agent startup and serving.
//!
//! The scoped owner retains the existing singleton through the host's runtime
//! teardown and cleanup, without leaking its lock allocation. Hosts continue to
//! own logging, environment changes, signals, profiling and process exit.
//!
//! Hosts request shutdown through `AgentHandle` and continue polling `serve`
//! until the listener drains. Every wait in that drain is bounded: the listener
//! is dropped once its graceful drain outlives its share of the stop, because a
//! client that never closes must not keep the endpoint and the instance lock.
//! A drain that still times out — a stuck storage write, a host that stops
//! polling `serve` — retains instance ownership until process exit; dropping a
//! serving future is not a successful shutdown.

mod activity;
#[cfg(test)]
mod approval_tests;
pub(crate) mod config;
mod instance;
mod lifecycle;
mod progress;
mod shutdown;
mod startup;
#[cfg(test)]
mod tests;
pub(crate) mod work;

pub use activity::{ActivityUnavailable, AgentActivity};
use anyhow::Result;
pub use config::AgentConfig;
pub use progress::{StartupProgress, StartupStage};
pub use shutdown::{ShutdownReport, ShutdownStatus};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[doc(hidden)]
pub use work::ServiceWork;

/// Combine the host closure's error with the scope cleanup's, without saying the
/// same thing twice.
///
/// A failed host closure and a failed scope cleanup are often the *same*
/// failure: the host's own final `ensure!` reports the drain verdict, and
/// `finish_scope` then reports the identical report again. Concatenating them
/// printed one problem twice in a row — measured 2026-11-09 in a Desktop exit
/// dialog, where the user read it as two problems. A cleanup error the host
/// error does not already name is still added, because that case is genuinely
/// a second failure and the operator needs both.
fn describe_host_and_cleanup_failure(
    error: anyhow::Error,
    cleanup: anyhow::Error,
) -> anyhow::Error {
    let cleanup_text = format!("{cleanup:#}");
    if format!("{error:#}").contains(&cleanup_text) {
        error
    } else {
        error.context(cleanup_text)
    }
}

/// Cooperative startup cancellation, including checkpoints around synchronous
/// initialization. It never force-kills a thread or releases another owner.
#[derive(Clone, Debug, Default)]
pub struct StartupCancellation {
    cancelled: Arc<AtomicBool>,
    progress: progress::Progress,
}

#[derive(Debug, thiserror::Error)]
#[error("Agent startup cancelled")]
pub struct StartupCancelled;

impl StartupCancellation {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub fn progress(&self) -> StartupProgress {
        self.progress.snapshot()
    }

    /// Time since actual startup work advanced. Observing status does not
    /// renew this lease; a healthy long upgrade may outlive the initial wait.
    pub fn idle_for(&self) -> std::time::Duration {
        self.progress.idle_for()
    }

    /// Record a completed unit of initialization work, not a timer tick or a
    /// status read. Hosts may use this for their own bounded preflight work.
    pub fn record_progress(&self) {
        self.progress.activity();
    }

    pub(crate) fn monitor_sqlite(&self, connection: &rusqlite::Connection) -> Result<()> {
        let cancellation = self.clone();
        connection.progress_handler(
            10_000,
            Some(move || {
                cancellation.record_progress();
                cancellation.cancelled.load(Ordering::Acquire)
            }),
        )?;
        Ok(())
    }

    pub(crate) fn report(&self, stage: StartupStage) {
        self.progress.report(stage);
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(StartupCancelled.into());
        }
        Ok(())
    }
}

/// Scoped Agent owner. It cannot outlive the file that backs its instance lock.
pub struct AgentService<'lock> {
    config: AgentConfig,
    preparation_started: AtomicBool,
    startup_cleanup_started: AtomicBool,
    work: Arc<work::ServiceWork>,
    handle: parking_lot::Mutex<Option<AgentHandle>>,
    instance: instance::InstanceGuard<'lock>,
}

/// Evidence that a particular service drained its work and retired its storage.
/// Hosts must also wait for their worker/runtime to exit before restarting.
#[derive(Clone)]
pub struct ServiceRetirement(Arc<work::ServiceWork>);

impl ServiceRetirement {
    pub fn is_complete(&self) -> bool {
        self.0.is_retired()
    }
}

/// A local-start permit authorizes one endpoint, and only that one.
///
/// The default Agent bind is the per-user IPC endpoint, which a permit obtained
/// for it covers. A host that serves the Agent on an explicit TCP address gets a
/// permit issued for that address; anything else — a permit for the IPC
/// endpoint, a permit for another address — must not bind here, because the
/// permission is what makes "nothing answers, so start one" safe.
pub(crate) fn check_start_endpoint(
    config: &AgentConfig,
    permit: &future_rpc::connection::LocalStartPermit,
) -> Result<()> {
    let explicit = config.grpc_addr.as_deref().filter(|addr| {
        !addr.trim().is_empty()
            && !addr
                .trim()
                .eq_ignore_ascii_case(future_rpc::transport::AUTO_ENDPOINT)
    });
    let Some(addr) = explicit else {
        return Ok(());
    };
    let (ip, port) = config::parse_tcp_bind(addr)?;
    anyhow::ensure!(
        permit.serves_tcp(&ip, port),
        "a local-start permission cannot start the Agent on {addr}: it was issued for another endpoint"
    );
    Ok(())
}

impl AgentService<'_> {
    pub fn retirement(&self) -> ServiceRetirement {
        ServiceRetirement(self.work.clone())
    }

    /// Consume the discovery gate's local-start permission. A race that loses
    /// the actual lock fails before calling the host or initializing storage.
    pub fn with_local_start<T>(
        config: AgentConfig,
        permit: future_rpc::connection::LocalStartPermit,
        host: impl FnOnce(&AgentService<'_>) -> Result<T>,
    ) -> Result<T> {
        check_start_endpoint(&config, &permit)?;
        anyhow::ensure!(
            config.future_home() == permit.future_home(),
            "Agent start permission belongs to another data root"
        );
        permit.recheck()?;
        Self::with_instance(config, host)
    }

    /// Acquire the instance before invoking host code that initializes Agent
    /// data. Metadata failures remain advisory, exactly as in the CLI.
    ///
    /// The host must tear down its runtime and background work before returning.
    /// No logging, signal handlers, environment mutation or runtime are created
    /// here. Sessionless probe/reset commands deliberately do not call this API.
    pub fn with_instance<T>(
        config: AgentConfig,
        host: impl FnOnce(&AgentService<'_>) -> Result<T>,
    ) -> Result<T> {
        config.validate_environment()?;
        let mut file = instance::InstanceFile::open(
            config.future_home.join("agent").join("agent-instance.lock"),
        )?;
        let guard = file.acquire(&config.future_home)?;
        future_rpc::storage::StorageMode::record_selection(&config.future_home)?;
        let service = AgentService {
            config,
            preparation_started: AtomicBool::new(false),
            startup_cleanup_started: AtomicBool::new(false),
            work: Arc::new(work::ServiceWork::default()),
            handle: parking_lot::Mutex::new(None),
            instance: guard,
        };
        work::install(&service.work, &service.config.future_home)?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host(&service)));
        let cleanup = service.finish_scope();
        if cleanup.is_err() {
            // fd-lock unlocks in its guard destructor. On uncertain shutdown,
            // intentionally retain BOTH that guard and its backing descriptor
            // until process exit. No other in-process service can take over.
            std::mem::forget(service);
            std::mem::forget(file);
        }
        match result {
            Ok(result) => match (result, cleanup) {
                (Ok(value), Ok(())) => Ok(value),
                (Ok(_), Err(cleanup)) => Err(cleanup),
                (Err(error), Ok(())) => Err(error),
                (Err(error), Err(cleanup)) => {
                    Err(describe_host_and_cleanup_failure(error, cleanup))
                }
            },
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    fn startup_cleanup(&self) {
        if !self.startup_cleanup_started.swap(true, Ordering::AcqRel) {
            lifecycle::cleanup_windows_sandbox_on_startup();
        }
    }

    fn finish_scope(&self) -> Result<()> {
        let handle = self.handle.lock().clone();
        if let Some(handle) = handle {
            let report = handle.shutdown_blocking(std::time::Duration::from_secs(5));
            anyhow::ensure!(
                report.status == ShutdownStatus::Stopped,
                "Agent failed to stop: {}",
                report.errors.join("; ")
            );
        } else {
            // Failed/cancelled startup can already own a catalog refresh.
            self.work.close();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while self.work.counts() != (0, 0) {
                anyhow::ensure!(
                    std::time::Instant::now() < deadline,
                    "Agent startup background work failed to stop; instance ownership retained"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        self.work.retire()?;
        Ok(())
    }

    /// Existing Windows startup/exit repair around the host's complete runtime
    /// lifetime. Exit repair runs only after the service has drained safely.
    pub fn run_with_cleanup<T>(&self, host: impl FnOnce() -> Result<T>) -> Result<T> {
        self.config.validate_environment()?;
        lifecycle::run_agent_lifecycle(
            || self.startup_cleanup(),
            || {
                let result = host();
                self.finish_scope()?;
                result
            },
            || {
                let initialized = self.handle.lock().is_some();
                if !initialized && self.finish_scope().is_ok() {
                    lifecycle::cleanup_windows_sandbox_on_exit();
                }
            },
        )
    }

    /// Prepare models before entering a Tokio runtime: blocking HTTP clients
    /// used by the registry retain the existing CLI initialization behavior.
    pub fn prepare(&self, cancellation: StartupCancellation) -> Result<PreparedAgent<'_, '_>> {
        cancellation.check()?;
        self.config.validate_environment()?;
        // A borrowed scope can have several callers, but must never build two
        // independent AppStates/stores under the same instance lock. Restart
        // requires a new scope after the host has torn down all old work.
        if self.preparation_started.swap(true, Ordering::AcqRel) {
            anyhow::bail!("Agent service initialization has already been started");
        }
        cancellation.report(StartupStage::Preparing);
        self.startup_cleanup();
        cancellation.report(StartupStage::LoadingModels);
        tracing::info!("Agent startup: loading the model catalogue and credentials");
        // Registered BEFORE the cold registry build: that build spawns the
        // background Future-models fetch, and a fast fetch can land (and fire
        // this callback) before `initialize()` ever constructs the AppState.
        // The holder is filled once the state exists; until then an early
        // fetch's notification is deferred to the registry rebuild below.
        let synced_state: Arc<parking_lot::RwLock<Option<crate::rpc::AppState>>> =
            Arc::new(parking_lot::RwLock::new(None));
        {
            let synced_state = synced_state.clone();
            crate::models::set_future_models_sync_callback(Some(Arc::new(move || {
                let Some(state) = synced_state.read().clone() else {
                    return;
                };
                let _provider_guard = state
                    .control_plane
                    .provider_command_lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                state.model_registry.write().reload();
                state.reconcile_provider_references();
                state.control_plane.publish_provider_config_changed(
                    "future",
                    "models_synced",
                    false,
                    true,
                );
            })));
        }
        let model_registry = Arc::new(parking_lot::RwLock::new(crate::ModelRegistry::new()));
        cancellation.check()?;
        Ok(PreparedAgent {
            owner: self,
            cancellation,
            model_registry,
            synced_state,
        })
    }
}

/// Startup resources tied to the instance owner; no listener is serving yet.
pub struct PreparedAgent<'owner, 'lock> {
    owner: &'owner AgentService<'lock>,
    cancellation: StartupCancellation,
    model_registry: Arc<parking_lot::RwLock<crate::models::Registry>>,
    /// Late-bound AppState for the Future-models sync callback (see
    /// [`AgentService::prepare`]); written by `initialize`, read by the
    /// background-fetch notification path.
    synced_state: Arc<parking_lot::RwLock<Option<crate::rpc::AppState>>>,
}

impl<'owner, 'lock> PreparedAgent<'owner, 'lock> {
    /// Initialize the unchanged engine/store/AppState, then bind the endpoint.
    /// Errors and cancellation drop partial state without reporting readiness.
    pub async fn initialize(self) -> Result<RunningAgent<'owner, 'lock>> {
        let (state, listener) = startup::initialize(
            &self.owner.config,
            self.model_registry,
            &self.cancellation,
            self.owner.work.clone(),
            self.synced_state,
        )
        .await?;
        let endpoint = listener.endpoint();
        // Discovery: a client that knows only this FutureOS home reads the
        // bound address from `agent-instance.json` — a TCP Agent binds nothing
        // else, so without this it is unreachable by address-less discovery.
        self.owner.instance.publish_endpoint(&endpoint.advertised());
        let ready = AgentReady {
            agent_instance_id: state.agent_instance_id.clone(),
            version: state.welcome_version.clone(),
            endpoint,
        };
        let handle = AgentHandle {
            state: state.clone(),
            shutdown: Arc::new(shutdown::ShutdownShared::default()),
        };
        *self.owner.handle.lock() = Some(handle.clone());
        Ok(RunningAgent {
            handle,
            _owner: self.owner,
            state,
            listener,
            ready,
            cancellation: self.cancellation,
        })
    }
}

/// Metadata fingerprint of `models.json` for the live reload loop. The Agent
/// owns writes through atomic replace, so a rename or rewrite changes either
/// mtime or length; polling avoids a platform-specific filesystem watcher.
struct ModelsConfigWatch {
    signature: Option<(Option<std::time::SystemTime>, u64)>,
}

impl ModelsConfigWatch {
    fn signature(path: &std::path::Path) -> Option<(Option<std::time::SystemTime>, u64)> {
        std::fs::metadata(path)
            .ok()
            .map(|metadata| (metadata.modified().ok(), metadata.len()))
    }

    fn new(path: &std::path::Path) -> Self {
        Self {
            signature: Self::signature(path),
        }
    }

    fn changed(&mut self, path: &std::path::Path) -> bool {
        let signature = Self::signature(path);
        if signature == self.signature {
            return false;
        }
        self.signature = signature;
        true
    }
}

/// Local IPC label or the actual TCP address, including an assigned port zero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEndpoint {
    Local(String),
    Tcp(std::net::SocketAddr),
}

impl AgentEndpoint {
    /// The address clients connect to, in the form they accept as
    /// `FUTURE_AGENT_GRPC_ADDR`: `host:port` (IPv6 bracketed) for TCP, the
    /// `unix://` / `npipe://` label for the per-user IPC endpoint.
    pub fn advertised(&self) -> String {
        match self {
            Self::Local(label) => label.clone(),
            Self::Tcp(address) => address.to_string(),
        }
    }
}

/// Startup identity notification; the business readiness RPC remains unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentReady {
    pub agent_instance_id: String,
    pub version: String,
    pub endpoint: AgentEndpoint,
}

/// Initialized storage and a bound transport, still borrowing the lock owner.
/// Cloneable host control. It owns no runtime, signal handlers or instance lock.
/// `Stopped` is required before a host can release the scoped instance.
#[derive(Clone)]
pub struct AgentHandle {
    state: crate::rpc::AppState,
    shutdown: Arc<shutdown::ShutdownShared>,
}

pub struct RunningAgent<'owner, 'lock> {
    _owner: &'owner AgentService<'lock>,
    handle: AgentHandle,
    state: crate::rpc::AppState,
    listener: crate::grpc::AgentListener,
    ready: AgentReady,
    cancellation: StartupCancellation,
}

impl RunningAgent<'_, '_> {
    pub fn identity(&self) -> &AgentReady {
        &self.ready
    }

    pub fn handle(&self) -> AgentHandle {
        self.handle.clone()
    }

    /// Notify only after initialization/binding and the server's first
    /// successful poll. Failed startup never sends a Ready identity.
    ///
    /// Keep polling while `AgentHandle::shutdown` drains work. Dropping this
    /// future initiates a bounded drain. Only a completed drain permits restart.
    pub async fn serve(
        self,
        ready: Option<tokio::sync::oneshot::Sender<AgentReady>>,
    ) -> Result<()> {
        let cancellation = self.cancellation;
        cancellation.check()?;
        struct ServerGuard {
            handle: AgentHandle,
            completed: bool,
        }
        impl Drop for ServerGuard {
            fn drop(&mut self) {
                if !self.completed {
                    self.handle.state.service_work.close();
                    self.handle.state.service_work.close_streams();
                    self.handle.state.service_work.stop_listener();
                    self.handle
                        .request_shutdown(std::time::Duration::from_secs(5));
                }
                self.handle
                    .shutdown
                    .server_running
                    .store(false, Ordering::Release);
            }
        }
        let admission = self.state.service_work.enter()?;
        self.handle
            .shutdown
            .server_running
            .store(true, Ordering::Release);
        let mut guard = ServerGuard {
            handle: self.handle,
            completed: false,
        };
        let shutdown = self.state.service_work.listener_shutdown();
        // The hard stop for the drain above: `stop_listener` starts a graceful
        // shutdown that waits for connected peers, and a peer that never
        // finishes cannot be waited for by the stop. When this resolves the
        // server is dropped, which closes the listener and every connection.
        let abandoned = self.state.service_work.listener_abandoned();
        let server = self.listener.serve(self.state, shutdown);
        tokio::pin!(server);
        tokio::pin!(abandoned);
        // A long-lived host must eventually pick up catalog corrections without
        // relying on restart or a model-picker RPC. Start after one full hour;
        // startup keeps its existing refresh path, and the refresh's own 30 s
        // backoff/single-flight gate makes this tick cheap when work is already
        // running. Delay rather than burst after a suspended/loaded host wakes.
        let maintenance_period = std::time::Duration::from_secs(60 * 60);
        let mut catalog_maintenance = tokio::time::interval_at(
            tokio::time::Instant::now() + maintenance_period,
            maintenance_period,
        );
        catalog_maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Out-of-band edits to models.json (for example token limits for a
        // discovered Codex CLI model) apply without a restart or recompile.
        // Provider RPC writes already reload before responding; this loop only
        // catches edits made directly to the file.
        let models_config_path = std::path::PathBuf::from(crate::models::user_models_path());
        let mut models_config_watch = ModelsConfigWatch::new(&models_config_path);
        let models_config_period = std::time::Duration::from_secs(2);
        let mut models_config_poll = tokio::time::interval_at(
            tokio::time::Instant::now() + models_config_period,
            models_config_period,
        );
        models_config_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        drop(admission);
        let mut ready = ready.map(|sender| (sender, self.ready));
        let mut server_completed = false;
        let result = futures::future::poll_fn(|cx| {
            if std::future::Future::poll(abandoned.as_mut(), cx).is_ready() {
                // Dropping the server (on return) ends the listener's ownership
                // of the endpoint instead of inheriting it for the life of the
                // process, which is what left the socket, its port and the
                // instance lock held by an Agent that had already been told to
                // stop.
                tracing::warn!(
                    "Agent shutdown: dropping the RPC server instead of waiting for its clients"
                );
                return std::task::Poll::Ready(Ok(()));
            }
            if catalog_maintenance.poll_tick(cx).is_ready() {
                let started = crate::models::request_future_models_refresh();
                tracing::debug!(started, "periodic Future model catalog maintenance tick");
            }
            if models_config_poll.poll_tick(cx).is_ready()
                && models_config_watch.changed(&models_config_path)
            {
                let state = guard.handle.state.clone();
                let _provider_guard = state
                    .control_plane
                    .provider_command_lock
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                state.model_registry.write().reload();
                state.reconcile_provider_references();
                state
                    .control_plane
                    .publish_provider_config_changed("*", "reload", false, true);
                tracing::info!("models.json changed on disk; reloaded the model registry");
            }
            let result = std::future::Future::poll(server.as_mut(), cx);
            server_completed = result.is_ready();
            if result.is_pending() {
                if let Some((sender, identity)) = ready.take() {
                    if let Err(error) = cancellation.check() {
                        return std::task::Poll::Ready(Err(error));
                    }
                    if !guard.handle.state.service_work.is_closed() {
                        let _ = sender.send(identity);
                    }
                }
            }
            result
        })
        .await;
        guard.completed = server_completed;
        // The registry-rebuild callback registered at startup now points at a
        // torn-down state; drop it so a late background fetch cannot write
        // into the stopped service. The next service instance re-registers.
        let _ = crate::models::set_future_models_sync_callback(None);
        if result.is_err() {
            // Serving failure is the host's error; it is not evidence that
            // cleanup failed. The independent drain must decide that.
            guard
                .handle
                .request_shutdown(std::time::Duration::from_secs(5));
        }
        result
    }
}
