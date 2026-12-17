//! gRPC Server for FutureAgent
//!
//! This module implements the FutureAgent gRPC service using tonic.
//! The proto definition is in the packages/rpc/proto/ directory.
//!
//! HTTP endpoints:
//! - POST / - RPC commands (JSON)
//! - GET /events - SSE event stream
//!
//! gRPC service: proto.FutureAgent (on grpc_port)

use crate::rpc::{handle_command_internal, AppState};
use anyhow::Result;
use future_rpc::transport::MAX_GRPC_MESSAGE_SIZE;
use std::net::SocketAddr;
use std::pin::Pin;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

// Generated proto code lives in the future-rpc crate (single codegen owner;
// typed-RPC milestone). Re-exported under the historical module name so call
// sites keep their `proto::...` paths.
pub use future_rpc::proto;

mod read_admission;

#[allow(clippy::result_large_err)]
fn validate_expected_instance(
    metadata: &tonic::metadata::MetadataMap,
    state: &AppState,
) -> Result<(), tonic::Status> {
    future_rpc::connection::validate_request_metadata(
        metadata,
        &state.welcome_version,
        &state.agent_instance_id,
        &state.data_root_id,
    )
}

fn configure_service(
    service: FutureAgentService,
) -> proto::future_agent_server::FutureAgentServer<FutureAgentService> {
    proto::future_agent_server::FutureAgentServer::new(service)
        .max_decoding_message_size(MAX_GRPC_MESSAGE_SIZE)
        .max_encoding_message_size(MAX_GRPC_MESSAGE_SIZE)
}

/// A pre-bound listener, so service startup can distinguish bind failures from
/// readiness without changing the RPC service or transport protections.
pub(crate) enum AgentListener {
    Local(future_rpc::transport::LocalIncoming),
    Tcp(tokio::net::TcpListener),
}

impl AgentListener {
    pub(crate) async fn bind_local() -> Result<Self> {
        Ok(Self::Local(future_rpc::transport::bind_local().await?))
    }

    pub(crate) async fn bind_tcp(host: &str, port: u16) -> Result<Self> {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let ip = host
            .parse::<std::net::IpAddr>()
            .map_err(|error| anyhow::anyhow!("invalid gRPC bind IP {host:?}: {error}"))?;
        Ok(Self::Tcp(
            tokio::net::TcpListener::bind(SocketAddr::new(ip, port)).await?,
        ))
    }

    pub(crate) fn endpoint(&self) -> crate::service::AgentEndpoint {
        match self {
            Self::Local(_) => {
                crate::service::AgentEndpoint::Local(future_rpc::transport::local_endpoint_label())
            }
            Self::Tcp(listener) => crate::service::AgentEndpoint::Tcp(
                listener
                    .local_addr()
                    .expect("bound TCP listener has an address"),
            ),
        }
    }

    pub(crate) async fn serve(
        self,
        state: AppState,
        shutdown: impl std::future::Future<Output = ()>,
    ) -> Result<()> {
        let server = tonic::transport::Server::builder()
            .add_service(configure_service(FutureAgentService { state }));
        match self {
            Self::Local(incoming) => {
                tracing::info!(endpoint = %future_rpc::transport::local_endpoint_label(), "gRPC server listening on local IPC");
                server
                    .serve_with_incoming_shutdown(incoming, shutdown)
                    .await?;
            }
            Self::Tcp(listener) => {
                let address = listener.local_addr()?;
                tracing::info!(
                    "gRPC server listening on {}:{}",
                    address.ip(),
                    address.port()
                );
                // Preserve Tonic's TCP accept/error handling and socket options.
                let incoming =
                    tonic::transport::server::TcpIncoming::from_listener(listener, true, None)
                        .map_err(anyhow::Error::from_boxed)?;
                server
                    .serve_with_incoming_shutdown(incoming, shutdown)
                    .await?;
            }
        }
        Ok(())
    }
}

/// Start an explicitly requested TCP gRPC server. Native local IPC remains the
/// default; the service layer uses the same pre-bound implementation.
pub async fn serve_tcp(state: AppState, host: &str, port: u16) -> Result<()> {
    serve_tcp_with(state, host, port, std::future::pending()).await
}

pub async fn serve_local(state: AppState) -> Result<()> {
    AgentListener::bind_local()
        .await?
        .serve(state, std::future::pending())
        .await
}

async fn serve_tcp_with(
    state: AppState,
    host: &str,
    port: u16,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<()> {
    AgentListener::bind_tcp(host, port)
        .await?
        .serve(state, shutdown)
        .await
}

#[derive(Clone)]
struct FutureAgentService {
    state: AppState,
}

/// Test seam driving execute_command's two transport-failure arms:
/// "__test_panic__" makes the blocking command task panic (JoinError), and
/// "__test_bad_json__" makes it return a non-JSON payload.
#[cfg(test)]
fn execute_command_test_override(cmd_type: &str) -> Option<String> {
    match cmd_type {
        "__test_panic__" => panic!("injected command task panic"),
        "__test_bad_json__" => Some("not json".to_string()),
        _ => None,
    }
}

#[allow(clippy::result_large_err)] // tonic stream items require `tonic::Status` directly.
fn map_broadcast_event(
    result: Result<crate::rpc::SseEvent, BroadcastStreamRecvError>,
    broadcaster: &crate::rpc::SseBroadcaster,
    session_id: &str,
) -> Result<proto::StreamEvent, tonic::Status> {
    match result {
        Ok(mut event) => {
            future_rpc::shell_result::strip_legacy_event_command(&mut event.data);
            // Both wire representations use the current facts contract. Any
            // historical command copy remains untouched in storage.
            let payload = future_rpc::encode::event_payload(&event.event_type, &event.data);
            Ok(proto::StreamEvent {
                r#type: event.event_type,
                data: event.data,
                run_id: event.run_id,
                idx: event.idx,
                projection_snapshot: false,
                snapshot_events: Vec::new(),
                snapshot_cursor: 0,
                session_id: session_id.to_string(),
                epoch: event.epoch,
                event_id: event.event_id,
                timestamp: event.timestamp,
                session_idx: event.session_idx,
                run_sequence: event.run_sequence,
                payload,
            })
        }
        Err(error) => {
            // Non-atomic observers can remain subscribed across multiple runs,
            // so resolve the canonical run at the moment lag is observed rather
            // than freezing the run that happened to be active at subscribe.
            let run_id = broadcaster.current_run_id();
            let count = broadcaster.record_lag();
            tracing::warn!(
                session_id,
                run_id = %run_id,
                lag_count = count,
                error = %error,
                "SSE stream lagged; terminating for cursor resume"
            );
            Err(tonic::Status::data_loss(format!(
                "event stream gap for session {session_id}, run {run_id}; reconnect with atomic attach"
            )))
        }
    }
}

/// A silent session event stream still needs to prove it is alive: a tool call
/// can run for many minutes without emitting an event, and the CLI treats 300s
/// without a frame as a dead stream. Send a `ping` this often so stream
/// liveness does not depend on how long the tool runs. Comfortably below the
/// 300s watchdog to absorb scheduling jitter.
const SESSION_STREAM_HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);

fn session_stream_ping(session_id: &str) -> proto::StreamEvent {
    proto::StreamEvent {
        r#type: "ping".to_string(),
        data: r#"{"type":"ping"}"#.to_string(),
        run_id: String::new(),
        idx: 0,
        projection_snapshot: false,
        snapshot_events: Vec::new(),
        snapshot_cursor: 0,
        session_id: session_id.to_string(),
        epoch: 0,
        event_id: String::new(),
        timestamp: String::new(),
        session_idx: -1,
        run_sequence: -1,
        payload: None,
    }
}

/// Proto string field → optional domain value: empty strings are "absent"
/// (proto3 has no presence for plain scalars; the config-write sub-messages
/// rely on this to mean "leave the field untouched").
fn nonempty(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Commands that clients issue as routine background traffic — cursor replays,
/// panel/list reloads and the probes behind them — rather than in response to a
/// user action. One desktop refresh cycle alone sends a dozen of them (the
/// context panel polls every 1.5 s while a run is live, re-reading every run's
/// tool calls), so they would drown out the commands a `--verbose` reader
/// actually wants. They log at TRACE instead of DEBUG; `RUST_LOG=trace` (or
/// `future_agent::grpc=trace`) still surfaces every request.
const BACKGROUND_COMMANDS: &[&str] = &[
    // Cursor replays and health probes.
    "get_events_since",
    "get_event_content_range",
    "get_run_snapshot",
    "get_session_events_since",
    "list_streaming_sessions",
    // Panel / catalog reloads.
    "get_commands",
    "get_session_entries",
    "get_state",
    "get_tool_call_args",
    "get_reasoning",
    "get_tool_output",
    "list_models",
    "list_providers",
    "list_tool_calls",
    "refresh_skills",
];

fn is_background_command(command: &str) -> bool {
    BACKGROUND_COMMANDS.contains(&command)
}

#[tonic::async_trait]
impl proto::future_agent_server::FutureAgent for FutureAgentService {
    type StreamEventsStream =
        Pin<Box<dyn tokio_stream::Stream<Item = Result<proto::StreamEvent, tonic::Status>> + Send>>;
    async fn execute_command(
        &self,
        request: tonic::Request<proto::RpcCommand>,
    ) -> Result<tonic::Response<proto::RpcResponse>, tonic::Status> {
        if request.get_ref().r#type != "get_agent_readiness" {
            validate_expected_instance(request.metadata(), &self.state)?;
        }
        let transport_timeout = request
            .metadata()
            .get("grpc-timeout")
            .and_then(|value| value.to_str().ok())
            .and_then(crate::session::database::request::timeout);
        let cmd = request.into_inner();
        let read_timeout = future_rpc::command_policy::command_policy(&cmd.r#type)
            .filter(|policy| policy.retry == future_rpc::command_policy::RetryPolicy::SafeRead)
            .map(|policy| {
                transport_timeout.map_or(policy.timeout, |timeout| timeout.min(policy.timeout))
            });
        let storage_request = crate::session::database::request::Context::new(
            cmd.r#type.clone(),
            cmd.session_id.clone(),
            read_timeout,
        );
        let _cancel_reads = storage_request.cancel_on_drop();
        if cmd.sandbox_policy.as_ref().is_some_and(|policy| {
            !matches!(policy.tier.as_str(), "off" | "manual" | "sandbox")
                || !matches!(policy.reviewer.as_str(), "" | "user" | "model")
                || (policy.reviewer == "model" && policy.tier != "sandbox")
        }) {
            return Err(tonic::Status::invalid_argument(
                "sandbox tier must be off, manual, or sandbox",
            ));
        }

        // Log requests in verbose mode
        if self.state.verbose {
            let session = if cmd.session_id.is_empty() {
                "-"
            } else {
                &cmd.session_id
            };
            let message = if cmd.message.is_empty() {
                "-"
            } else {
                &cmd.message
            };
            // `tracing::event!` needs a *constant* level, so the two levels
            // must be separate macro invocations.
            if is_background_command(&cmd.r#type) {
                tracing::trace!(
                    "[grpc] {} session={} msg={:.80}",
                    cmd.r#type,
                    session,
                    message
                );
            } else {
                tracing::debug!(
                    "[grpc] {} session={} msg={:.80}",
                    cmd.r#type,
                    session,
                    message
                );
            }
        }

        // Convert proto command to internal command
        let internal_images: Vec<crate::types::ImageContent> = cmd
            .images
            .into_iter()
            .map(|img| {
                let (data, source) = match img.content {
                    Some(proto::image_content::Content::Url(url)) => (
                        Some(url.clone()),
                        Some(crate::types::ImageSource {
                            source_type: "url".to_string(),
                            media_type: String::new(),
                            data: url,
                        }),
                    ),
                    Some(proto::image_content::Content::Base64(base64)) => (
                        Some(base64.clone()),
                        Some(crate::types::ImageSource {
                            source_type: "base64".to_string(),
                            media_type: String::new(),
                            data: base64,
                        }),
                    ),
                    None => (None, None),
                };
                crate::types::ImageContent {
                    content_type: img.r#type,
                    mime_type: None,
                    data,
                    source,
                    file_path: if img.file_path.is_empty() {
                        None
                    } else {
                        Some(img.file_path)
                    },
                }
            })
            .collect();

        let internal_attachments: Vec<crate::types::Attachment> = cmd
            .attachments
            .into_iter()
            .map(|att| crate::types::Attachment {
                path: att.path,
                kind: att.kind,
                name: att.name,
                thumbnail: if att.thumbnail.is_empty() {
                    None
                } else {
                    Some(att.thumbnail)
                },
            })
            .collect();

        let internal_cmd = crate::rpc::RpcCommand {
            id: cmd.id,
            cmd_type: cmd.r#type,
            message: cmd.message,
            model_context: cmd.model_context,
            images: internal_images,
            attachments: internal_attachments,
            choice: cmd
                .choice
                .map(|choice| future_rpc::payloads::QueuedRunChoice {
                    mode: choice.mode,
                    title: choice.title,
                    options: choice
                        .options
                        .into_iter()
                        .map(|option| future_rpc::payloads::QueuedRunChoiceOption {
                            id: option.id,
                            label: option.label,
                        })
                        .collect(),
                    selected_ids: choice.selected_ids,
                }),
            parent_session: cmd.parent_session,
            model_id: cmd.model_id,
            level: cmd.level,
            mode: cmd.mode,
            custom_instructions: cmd.custom_instructions,
            fusion_settings_json: cmd.fusion_settings_json,
            created_by: cmd.created_by,
            creator_id: cmd.creator_id,
            source_meta: cmd.source_meta,
            enabled: cmd.enabled,
            command: cmd.command,
            shell_timeout_ms: cmd.shell_timeout_ms,
            session_id: cmd.session_id,
            session_ids: cmd.session_ids,
            entry_id: cmd.entry_id,
            tool_call_id: cmd.tool_call_id,
            offset: cmd.offset,
            limit: cmd.limit,
            before: cmd.before,
            fragment_offset: cmd.fragment_offset,
            content_request: cmd.content_request.map(Into::into),
            replay_until_idx: cmd.replay_until_idx,
            max_sessions: cmd.max_sessions,
            name: cmd.name,
            system_prompt: cmd.system_prompt,
            tools: cmd.tools,
            ephemeral: cmd.ephemeral,
            cwd: cmd.cwd,
            enabled_models: Some(cmd.enabled_models),
            run_id: cmd.run_id,
            since_idx: cmd.since_idx,
            max_events: cmd.max_events,
            requested_run_id: cmd.requested_run_id,
            client_request_id: cmd.client_request_id,
            busy_policy: cmd.busy_policy,
            include_builtin_providers: cmd.include_builtin_providers,
            sandbox_policy: cmd
                .sandbox_policy
                .map(|policy| crate::sandbox::SandboxPolicy {
                    tier: crate::sandbox::SandboxTier::parse(&policy.tier),
                    model_reviewer: policy.reviewer == "model",
                }),
            auth_update: cmd
                .auth_update
                .map(|update| crate::config::providers::AuthMutation {
                    provider: update.provider,
                    key: nonempty(update.key),
                    clear_key: update.clear_key,
                    base_url: nonempty(update.base_url),
                    clear_base_url: update.clear_base_url,
                    remove_entry: update.remove_entry,
                    remove_platform_base_url: update.remove_platform_base_url,
                }),
            provider_config: cmd.provider_config.map(|config| {
                crate::config::providers::ProviderUpsertSpec {
                    id: config.id,
                    name: nonempty(config.name),
                    api: nonempty(config.api),
                    base_url: nonempty(config.base_url),
                    clear_base_url: config.clear_base_url,
                    models: config
                        .models
                        .into_iter()
                        .map(|model| crate::config::providers::ProviderModelSpec {
                            id: model.id,
                            name: model.name,
                            modalities: model.modalities,
                            context_window: model.context_window,
                            max_tokens: model.max_tokens,
                            reasoning: model.reasoning.unwrap_or(true),
                            // Repeated proto fields cannot express absence; the
                            // presence bit is what tells "old client" apart from
                            // an explicit clear.
                            thinking_levels: if model.replace_thinking_levels == Some(true) {
                                Some(model.thinking_levels)
                            } else {
                                None
                            },
                            cost: crate::config::providers::ModelCostSpec {
                                input: model.cost_input,
                                output: model.cost_output,
                                cache_read: model.cost_cache_read,
                                cache_write: model.cost_cache_write,
                            },
                        })
                        .collect(),
                    replace_models: config.replace_models,
                    create_only: config.create_only,
                    api_key: nonempty(config.api_key),
                    clear_api_key: config.clear_api_key,
                    skip_tls_verify: config.skip_tls_verify,
                }
            }),
            thinking_probe: cmd.thinking_probe.map(Into::into),
            suggest_query: cmd.suggest_query,
            skill_id: cmd.skill_id,
            skill_version: cmd.skill_version,
            reset_history: cmd
                .reset_history
                .map(|reset| crate::rpc::HistoryResetCommand {
                    apply: reset.apply,
                    all: reset.all,
                    keep_first: reset.keep_first,
                    keep_last: reset.keep_last,
                    drop: reset.drop,
                }),
            suggest_candidates: cmd
                .suggest_candidates
                .into_iter()
                .map(|c| crate::skill_reco::SkillCandidate {
                    name: c.name,
                    description: c.description,
                })
                .collect(),
        };

        // The command dispatcher still contains legacy synchronous JSONL and
        // shell paths. Keep those off tonic's async workers while the per-
        // session ordered persistence worker is introduced incrementally.
        let read_admitted = read_admission::command(&internal_cmd.cmd_type)
            .await
            .map_err(|status| *status)?;
        let admitted = self
            .state
            .service_work
            .enter()
            .map_err(|error| tonic::Status::unavailable(error.to_string()))?;
        let command_state = self.state.clone();
        let (resp_str, _read_admitted) = tokio::task::spawn_blocking(move || {
            let _admitted = admitted;
            let _storage_request = storage_request.enter();
            #[cfg(test)]
            if let Some(override_resp) = execute_command_test_override(&internal_cmd.cmd_type) {
                return (override_resp, read_admitted);
            }
            (
                handle_command_internal(&command_state, internal_cmd),
                read_admitted,
            )
        })
        .await
        .map_err(|error| tonic::Status::internal(format!("command task failed: {error}")))?;

        // Parse the response
        #[derive(serde::Deserialize)]
        struct JsonResp {
            id: String,
            #[serde(rename = "type")]
            resp_type: String,
            command: String,
            success: bool,
            data: Option<serde_json::Value>,
            error: Option<String>,
            #[serde(default)]
            error_code: Option<String>,
            #[serde(default)]
            error_data: Option<serde_json::Value>,
        }

        let json_resp: JsonResp = serde_json::from_str(&resp_str)
            .map_err(|e| tonic::Status::internal(format!("Failed to parse response: {}", e)))?;

        // Typed payload (dual-write retired): encode the JSON payload into its
        // typed wire form for commands that have a ResponsePayload member.
        // Typed commands carry the typed `payload` only (empty `data`); untyped
        // commands keep the JSON `data` string. Clients decode typed-first and
        // fall back to `data` when `payload` is absent.
        let typed_payload = json_resp
            .data
            .as_ref()
            .and_then(|value| future_rpc::encode::response_payload(&json_resp.command, value));

        let data = match &typed_payload {
            Some(_) => String::new(),
            None => json_resp
                .data
                .map(|d| serde_json::to_string(&d).unwrap_or_default())
                .unwrap_or_default(),
        };

        // Convert to proto response - error is Option<String>, need to handle None
        let proto_resp = proto::RpcResponse {
            id: json_resp.id,
            r#type: json_resp.resp_type,
            command: json_resp.command,
            success: json_resp.success,
            data,
            error: json_resp.error.unwrap_or_default(),
            error_code: json_resp.error_code.unwrap_or_default(),
            error_data: json_resp
                .error_data
                .map(|data| serde_json::to_string(&data).unwrap_or_default())
                .unwrap_or_default(),
            payload: typed_payload,
        };

        let mut response = tonic::Response::new(proto_resp);
        let mode = self.state.session_manager.storage_mode();
        response.metadata_mut().insert(
            future_rpc::storage::STORAGE_MODE_HEADER,
            mode.as_str().parse().expect("static storage mode"),
        );
        Ok(response)
    }

    #[allow(clippy::result_large_err)]
    async fn stream_events(
        &self,
        request: tonic::Request<proto::StreamRequest>,
    ) -> Result<tonic::Response<Self::StreamEventsStream>, tonic::Status> {
        validate_expected_instance(request.metadata(), &self.state)?;
        let _admitted = self
            .state
            .service_work
            .enter()
            .map_err(|error| tonic::Status::unavailable(error.to_string()))?;
        let req = request.into_inner();
        let session_id = req.session_id;
        let event_types: std::collections::HashSet<String> = req.event_types.into_iter().collect();
        let filter_enabled = !event_types.is_empty();
        let atomic_attach = req.atomic_attach;
        let requested_run_id = req.run_id;
        let after_idx = req.after_idx;

        if req.global_events {
            if !session_id.is_empty() || atomic_attach || !requested_run_id.is_empty() {
                return Err(tonic::Status::invalid_argument(
                    "global_events cannot be combined with session/run attachment fields",
                ));
            }
            let broadcaster = self.state.control_plane.global_events_broadcaster();
            let rx = broadcaster.subscribe();
            let revision = self.state.control_plane.current_config_revision();
            let mut initial = vec![proto::StreamEvent {
                r#type: "ping".to_string(),
                data: serde_json::json!({
                    "type": "ping",
                    "configRevision": revision,
                    "agentInstanceId": self.state.agent_instance_id,
                })
                .to_string(),
                session_idx: -1,
                run_sequence: -1,
                ..Default::default()
            }];
            if filter_enabled {
                initial.retain(|event| event_types.contains(&event.r#type));
            }
            let filter_types = event_types.clone();
            let snapshot = tokio_stream::iter(initial.into_iter().map(Ok));
            let lag_broadcaster = broadcaster.clone();
            let events = BroadcastStream::new(rx)
                .filter(move |result| {
                    !filter_enabled
                        || result
                            .as_ref()
                            .map(|event| filter_types.contains(&event.event_type))
                            .unwrap_or(true)
                })
                .map(move |result| map_broadcast_event(result, &lag_broadcaster, ""));
            return Ok(tonic::Response::new(Box::pin(
                futures::StreamExt::take_until(
                    snapshot.chain(events),
                    self.state.service_work.stream_shutdown(),
                ),
            )));
        }

        // Sessions are equal peers — every subscription must name its
        // session.  An empty id previously subscribed to a global/default
        // broadcaster, which could leak other sessions' events.
        if session_id.is_empty() {
            return Err(tonic::Status::failed_precondition(
                "session_id is required for StreamEvents",
            ));
        }
        let session = match self.state.try_get_session(&session_id) {
            Ok(Some(session)) => session,
            Ok(None) => {
                return Err(tonic::Status::not_found(format!(
                    "session {session_id} not found"
                )));
            }
            Err(error) => {
                return Err(tonic::Status::unavailable(format!(
                    "session storage unavailable: {error:#}"
                )));
            }
        };
        let broadcaster = session.read().broadcaster.clone();
        let (rx, mut initial_events, backfill) = if atomic_attach {
            let source = broadcaster.clone();
            let run_id = requested_run_id.clone();
            let attachment = tokio::task::spawn_blocking(move || source.attach(&run_id, after_idx))
                .await
                .map_err(|error| {
                    tonic::Status::internal(format!("attachment worker failed: {error}"))
                })?
                .map_err(|error| tonic::Status::failed_precondition(error.to_string()))?;
            let mut initial = Vec::new();
            if let Some(projection) = attachment.projection {
                initial.push(proto::StreamEvent {
                    r#type: "run_snapshot".to_string(),
                    data: String::new(),
                    run_id: projection.run_id,
                    idx: projection.cursor,
                    projection_snapshot: true,
                    snapshot_events: projection
                        .events
                        .into_iter()
                        .map(|mut event| {
                            future_rpc::shell_result::strip_legacy_event_command(&mut event.data);
                            let payload =
                                future_rpc::encode::event_payload(&event.event_type, &event.data);
                            proto::ProjectedRunEvent {
                                r#type: event.event_type,
                                data: event.data,
                                idx: event.idx,
                                payload,
                            }
                        })
                        .collect(),
                    snapshot_cursor: projection.cursor,
                    session_id: session_id.clone(),
                    epoch: projection.epoch,
                    event_id: String::new(),
                    timestamp: String::new(),
                    session_idx: -1,
                    run_sequence: projection.run_sequence,
                    payload: None,
                });
            }
            initial.extend(attachment.events.into_iter().map(|mut event| {
                future_rpc::shell_result::strip_legacy_event_command(&mut event.data);
                let payload = future_rpc::encode::event_payload(&event.event_type, &event.data);
                proto::StreamEvent {
                    r#type: event.event_type,
                    data: event.data,
                    run_id: event.run_id,
                    idx: event.idx,
                    projection_snapshot: false,
                    snapshot_events: Vec::new(),
                    snapshot_cursor: 0,
                    session_id: session_id.clone(),
                    epoch: event.epoch,
                    event_id: event.event_id,
                    timestamp: event.timestamp,
                    session_idx: event.session_idx,
                    run_sequence: event.run_sequence,
                    payload,
                }
            }));
            (attachment.receiver, initial, attachment.backfill)
        } else {
            (
                broadcaster.subscribe(),
                vec![session_stream_ping(&session_id)],
                None,
            )
        };
        let lag_broadcaster = broadcaster.clone();

        if filter_enabled {
            initial_events.retain(|event| {
                event.projection_snapshot
                    || event.r#type == "stream_gap"
                    || event_types.contains(&event.r#type)
            });
        }

        // Clone for the lag-warning closure below — `session_id` is moved
        // into the `ping` stream and can't be borrowed across the chain.
        let lag_session_id = session_id.clone();

        // Backfill remains on the normal event wire. The prefix is paged at
        // its source, with one bounded blocking job in flight; live delivery
        // was registered before any disk wait. A coalesced range can extend
        // the cutoff, and the receiver's duplicate source events are skipped.
        let live_cutoff = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(after_idx));
        let backfill_epoch = backfill.as_ref().map(|window| window.epoch);
        let prefix_cutoff = live_cutoff.clone();
        let prefix_filter = event_types.clone();
        let prefix_session = session_id.clone();
        let snapshot = futures::stream::try_unfold(
            (
                std::collections::VecDeque::from(initial_events),
                backfill,
                after_idx,
                None::<tokio::sync::OwnedSemaphorePermit>,
            ),
            move |(mut pending, mut window, mut cursor, mut page_admission)| {
                let broadcaster = broadcaster.clone();
                let filter = prefix_filter.clone();
                let session_id = prefix_session.clone();
                let cutoff = prefix_cutoff.clone();
                async move {
                    loop {
                        if let Some(event) = pending.pop_front() {
                            return Ok::<_, tonic::Status>(Some((
                                event,
                                (pending, window, cursor, page_admission),
                            )));
                        }
                        // A slow subscriber retains its own bounded page;
                        // release the permit only after that page is drained.
                        page_admission.take();
                        let Some(boundary) = window.clone() else {
                            return Ok(None);
                        };
                        if cursor >= boundary.until_idx {
                            window = None;
                            continue;
                        }
                        let source = broadcaster.clone();
                        let read_admitted =
                            read_admission::replay().await.map_err(|status| *status)?;
                        let (page, read_admitted) = tokio::task::spawn_blocking(move || {
                            (source.attachment_page(&boundary, cursor), read_admitted)
                        })
                        .await
                        .map_err(|error| {
                            tonic::Status::internal(format!("replay worker failed: {error}"))
                        })?;
                        let page = page.map_err(|error| {
                            tonic::Status::data_loss(format!("attachment replay failed: {error:#}"))
                        })?;
                        page_admission = Some(read_admitted);
                        cursor = page
                            .last()
                            .ok_or_else(|| {
                                tonic::Status::data_loss("attachment replay did not advance")
                            })?
                            .idx;
                        cutoff.store(cursor, std::sync::atomic::Ordering::Release);
                        for event in page {
                            if !filter_enabled || filter.contains(&event.event_type) {
                                pending.push_back(map_broadcast_event(
                                    Ok(event),
                                    &broadcaster,
                                    &session_id,
                                )?);
                            }
                        }
                    }
                }
            },
        );
        let events = BroadcastStream::new(rx)
            .filter(move |r| {
                if let Ok(event) = r {
                    if backfill_epoch == Some(event.epoch)
                        && event.run_id == requested_run_id
                        && event.idx <= live_cutoff.load(std::sync::atomic::Ordering::Acquire)
                    {
                        return false;
                    }
                }
                if !filter_enabled {
                    return true;
                }
                match r {
                    Ok(event) => event_types.contains(&event.event_type),
                    // Lag must bypass event-type filtering so the mapper below
                    // can terminate the gRPC stream explicitly. The client then
                    // reconnects with atomic attach and recovers from its cursor.
                    Err(_) => true,
                }
            })
            .map(move |result| map_broadcast_event(result, &lag_broadcaster, &lag_session_id));
        let stream = snapshot.chain(events);
        // A run can sit silent for minutes while a tool executes. Merge a
        // periodic keepalive ping into the session stream so an inactivity
        // watchdog (the CLI's 300s) observes liveness instead of timing out on
        // a healthy stream. Heartbeats are transport frames, so they bypass
        // event-type filtering and carry no run id.
        let heartbeat_session_id = session_id.clone();
        let heartbeats = futures::stream::unfold(
            (
                tokio::time::interval_at(
                    tokio::time::Instant::now() + SESSION_STREAM_HEARTBEAT_INTERVAL,
                    SESSION_STREAM_HEARTBEAT_INTERVAL,
                ),
                heartbeat_session_id,
            ),
            |(mut interval, session_id)| async move {
                interval.tick().await;
                Some((Ok(session_stream_ping(&session_id)), (interval, session_id)))
            },
        );
        let stream = futures::stream::select(stream, heartbeats);

        Ok(tonic::Response::new(Box::pin(
            futures::StreamExt::take_until(stream, self.state.service_work.stream_shutdown()),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::{SseBroadcaster, SseEvent};
    use proto::future_agent_server::FutureAgent;
    use std::sync::Arc;
    use tokio_stream::wrappers::ReceiverStream;

    /// Provider double for the service harness: an immediately-empty stream.
    struct NoopProvider;

    #[async_trait::async_trait]
    impl crate::types::LLMProvider for NoopProvider {
        async fn stream_model(
            &self,
            _request: crate::llm::schema::ModelRequest,
        ) -> anyhow::Result<ReceiverStream<crate::llm::schema::ModelStreamEvent>> {
            let (_tx, rx) = tokio::sync::mpsc::channel(1);
            Ok(ReceiverStream::new(rx))
        }
    }

    /// A choice card's answer submitted over gRPC has to reach the waiting row a
    /// client reads back. The row re-offers the card's options so a reader can still
    /// switch, which means the structured answer — not the sentence it sends — has to
    /// survive the proto hop with every option in card order.
    #[tokio::test]
    async fn an_enqueued_choice_reaches_the_waiting_row_with_every_option() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        // A session with a run in flight takes the next prompt into its queue, and
        // that queue is what the chip is rebuilt from.
        let live = service.state.sessions.read()["default"].clone();
        // The harness derives a unique cwd that no test creates; a prompt will not be
        // accepted into a workspace that is not there, so make this one real.
        let cwd = live.read().cwd.clone();
        std::fs::create_dir_all(&cwd).expect("workspace");
        let first = proto::RpcCommand {
            id: "cmd-first".to_string(),
            r#type: "prompt".to_string(),
            session_id: "default".to_string(),
            message: "start a run".to_string(),
            client_request_id: "req-first".to_string(),
            ..Default::default()
        };
        let first_accepted = service
            .execute_command(business_request(first))
            .await
            .expect("first prompt")
            .into_inner();
        assert!(first_accepted.success, "{}", first_accepted.error);

        let cmd = proto::RpcCommand {
            id: "cmd-choice".to_string(),
            r#type: "prompt".to_string(),
            session_id: "default".to_string(),
            message: "[Which two? \u{2192} Alpha]".to_string(),
            client_request_id: "req-choice".to_string(),
            choice: Some(proto::QueuedRunChoice {
                mode: "multi".to_string(),
                title: "Which two?".to_string(),
                options: vec![
                    proto::QueuedRunChoiceOption {
                        id: "a".to_string(),
                        label: "Alpha".to_string(),
                    },
                    proto::QueuedRunChoiceOption {
                        id: "b".to_string(),
                        label: "Beta".to_string(),
                    },
                ],
                selected_ids: vec!["a".to_string()],
            }),
            ..Default::default()
        };
        let accepted = service
            .execute_command(business_request(cmd))
            .await
            .expect("prompt accepted")
            .into_inner();
        assert!(accepted.success, "{}", accepted.error);

        let state_cmd = proto::RpcCommand {
            id: "cmd-state".to_string(),
            r#type: "get_state".to_string(),
            session_id: "default".to_string(),
            ..Default::default()
        };
        let state = service
            .execute_command(business_request(state_cmd))
            .await
            .expect("state read")
            .into_inner();
        let data = future_rpc::decode::response_data(&state);
        let row = &data["queuedRuns"][0];
        assert_eq!(row["state"], "queued", "{row}");
        let chip = &row["choice"];
        assert_eq!(chip["mode"], "multi", "{chip}");
        assert_eq!(chip["title"], "Which two?", "{chip}");
        let options = chip["options"]
            .as_array()
            .expect("the chip lists its options");
        assert_eq!(options.len(), 2, "{chip}");
        assert_eq!(options[1]["id"], "b", "{chip}");
        assert_eq!(options[1]["label"], "Beta", "{chip}");
        assert_eq!(chip["selectedIds"], serde_json::json!(["a"]), "{chip}");

        // Control: a prompt that answered no card must not grow a chip, or the row
        // would offer a switch the user never made.
        let plain = proto::RpcCommand {
            id: "cmd-plain".to_string(),
            r#type: "prompt".to_string(),
            session_id: "default".to_string(),
            message: "just text".to_string(),
            client_request_id: "req-plain".to_string(),
            ..Default::default()
        };
        let plain_accepted = service
            .execute_command(business_request(plain))
            .await
            .expect("plain prompt")
            .into_inner();
        assert!(plain_accepted.success, "{}", plain_accepted.error);
        let state_cmd = proto::RpcCommand {
            id: "cmd-state-2".to_string(),
            r#type: "get_state".to_string(),
            session_id: "default".to_string(),
            ..Default::default()
        };
        let state = service
            .execute_command(business_request(state_cmd))
            .await
            .expect("state read")
            .into_inner();
        let data = future_rpc::decode::response_data(&state);
        let plain_row = &data["queuedRuns"][1];
        assert_eq!(plain_row["clientRequestId"], "req-plain", "{plain_row}");
        assert_eq!(plain_row["choice"], serde_json::Value::Null, "{plain_row}");
    }

    #[tokio::test]
    async fn broadcast_overflow_records_lag_through_grpc_mapper() {
        let broadcaster = SseBroadcaster::new();
        broadcaster.start_run("run-lag".to_string(), 7);
        let receiver = broadcaster.subscribe();

        // Keeping this receiver idle while publishing past the ring capacity
        // deterministically produces BroadcastStreamRecvError::Lagged on its
        // first read (one more event than the ring holds overflows it).
        for idx in 0..=(crate::rpc::BROADCAST_RING_CAPACITY as u64) {
            broadcaster.broadcast(SseEvent::new(
                "text_chunk",
                serde_json::json!({"text": idx.to_string()}),
            ));
        }
        let result = BroadcastStream::new(receiver)
            .next()
            .await
            .expect("lagged stream yields an item");
        assert!(matches!(&result, Err(BroadcastStreamRecvError::Lagged(_))));

        let status = map_broadcast_event(result, &broadcaster, "session-lag").unwrap_err();
        assert_eq!(status.code(), tonic::Code::DataLoss);
        assert!(status.message().contains("session-lag"));
        assert!(status.message().contains("run-lag"));
        assert_eq!(broadcaster.lag_count(), 1);
    }

    // ─── service-level tests (direct handler calls) ─────────────────────────

    fn business_request<T>(value: T) -> tonic::Request<T> {
        future_rpc::connection::bind_request(
            tonic::Request::new(value),
            &future_rpc::payloads_ext::AgentReadinessPayload {
                agent_instance_id: "grpc-test".into(),
                data_root_id: "0".repeat(64),
                version: "0.0.0".into(),
                protocol_version: future_rpc::connection::AGENT_PROTOCOL_VERSION,
                storage_schema_version: future_rpc::connection::AGENT_STORAGE_SCHEMA_VERSION,
            },
            "0.0.0",
        )
        .unwrap()
    }

    fn grpc_app_state(verbose: bool) -> AppState {
        let cwd = crate::test_support::unique_temp_path("grpc-test")
            .to_string_lossy()
            .to_string();
        let session_dir = std::env::temp_dir().join(format!(
            "futureos-grpc-sess-{}",
            crate::utils::generate_id()
        ));
        let model_registry = Arc::new(parking_lot::RwLock::new(crate::models::Registry::new()));
        let session_manager = Arc::new(crate::session::Manager::new(session_dir));
        let approval_gate = crate::rpc::ApprovalGate::default();
        let queue_budget = Arc::new(crate::runtime::GlobalQueueBudget::defaults());
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "default".to_string(),
            Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                Arc::new(NoopProvider),
                "mock",
            ))),
            session_manager.clone(),
            &cwd,
            Arc::new(SseBroadcaster::new()),
            approval_gate.clone(),
            model_registry.clone(),
            queue_budget.clone(),
        );
        let sessions: std::collections::HashMap<
            String,
            Arc<parking_lot::RwLock<crate::rpc::ServerSession>>,
        > = [(
            "default".to_string(),
            Arc::new(parking_lot::RwLock::new(session)),
        )]
        .into_iter()
        .collect();
        AppState {
            agent_instance_id: "grpc-test".to_string(),
            control_plane: std::sync::Arc::new(crate::rpc::ControlPlane::default()),
            data_root_id: "0".repeat(64),
            sessions: Arc::new(parking_lot::RwLock::new(sessions)),
            queue_budget,
            session_manager,
            welcome_version: "0.0.0".to_string(),
            welcome_cwd: cwd,
            welcome_skills: Arc::new(parking_lot::RwLock::new(vec![])),
            welcome_exts: vec![],
            explicit_session: false,
            approval_gate,
            verbose,
            shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            service_work: Arc::new(crate::service::work::ServiceWork::default()),
            model_registry,
            loop_template: Arc::new(crate::agent::Loop::new(Arc::new(NoopProvider), "mock")),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn canonical_atomic_stream_pages_a_large_prefix_before_the_registered_live_tail() {
        let state = grpc_app_state(false);
        let store = state.session_manager.storage().unwrap();
        store.reserve_segmented("paged").unwrap();
        store.replace("paged",vec![serde_json::json!({"id":"info","type":"session_info","timestamp":"2026-10-26T00:00:00Z","content":{"cwd":".","model":"mock"}})]).unwrap();
        let staged = store.clone();
        tokio::task::spawn_blocking(move || {
            let mut writer = crate::session::content::journal::Writer::default();
            let text = "x".repeat(crate::session::content::WRITE_BYTES);
            for idx in 0..140 {
                writer.persist(&staged,"paged",&[serde_json::json!({"session_id":"paged","run_id":"r","epoch":1,"idx":idx,"session_idx":-1,"run_sequence":1,
                    "event_type":"text_chunk","timestamp":"2026-10-26T00:00:00Z","data":serde_json::json!({"text":text,"content_key":"b","content_offset":idx*text.len(),"content_bytes":text.len(),"content_first_idx":idx}).to_string()})]).unwrap();
            }
        }).await.unwrap();
        let broadcaster = Arc::new(SseBroadcaster::new());
        let session = crate::rpc::ServerSession::new_with_queue_budget(
            "paged".into(),
            Arc::new(tokio::sync::RwLock::new(crate::agent::Loop::new(
                Arc::new(NoopProvider),
                "mock",
            ))),
            state.session_manager.clone(),
            &state.welcome_cwd,
            broadcaster.clone(),
            state.approval_gate.clone(),
            state.model_registry.clone(),
            state.queue_budget.clone(),
        );
        state
            .sessions
            .write()
            .insert("paged".into(), Arc::new(parking_lot::RwLock::new(session)));
        broadcaster.start_run_with_sequence("r".into(), 1, Some(1));
        let service = FutureAgentService { state };
        let mut stream = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "paged".into(),
                run_id: "r".into(),
                atomic_attach: true,
                after_idx: -1,
                ..Default::default()
            }))
            .await
            .unwrap()
            .into_inner();
        // This event is published AFTER registration and BEFORE any backfill
        // page is polled. It must follow the entire original prefix exactly once.
        broadcaster.broadcast(SseEvent::new(
            "usage",
            serde_json::json!({"input_tokens":1}),
        ));
        for expected in 0..=140 {
            let event = tokio::time::timeout(std::time::Duration::from_secs(20), stream.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(event.idx, expected);
            assert!(!event.projection_snapshot);
            assert_eq!(event.epoch, 1);
            assert!(event.data.len() < 128 * 1024);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_command_converts_full_proto_command() {
        let service = FutureAgentService {
            state: grpc_app_state(true), // verbose logging branch
        };
        let cmd = proto::RpcCommand {
            id: "cmd-1".to_string(),
            r#type: "get_agent_info".to_string(),
            session_id: "default".to_string(),
            images: vec![
                proto::ImageContent {
                    r#type: "image".to_string(),
                    file_path: "/tmp/pic.png".to_string(),
                    content: Some(proto::image_content::Content::Url(
                        "https://example.com/p.png".to_string(),
                    )),
                },
                proto::ImageContent {
                    r#type: "image".to_string(),
                    file_path: String::new(),
                    content: Some(proto::image_content::Content::Base64("aGk=".to_string())),
                },
                proto::ImageContent {
                    r#type: "image".to_string(),
                    file_path: String::new(),
                    content: None,
                },
            ],
            attachments: vec![
                proto::Attachment {
                    path: "/tmp/a.pdf".to_string(),
                    kind: "file".to_string(),
                    name: "a.pdf".to_string(),
                    thumbnail: "/tmp/a.thumb".to_string(),
                },
                proto::Attachment {
                    path: "/tmp/b.pdf".to_string(),
                    kind: "file".to_string(),
                    name: "b.pdf".to_string(),
                    thumbnail: String::new(),
                },
            ],
            sandbox_policy: Some(proto::SandboxPolicy {
                tier: "manual".to_string(),
                reviewer: String::new(),
            }),
            auth_update: Some(proto::AuthUpdate {
                provider: "custom".to_string(),
                key: "k".to_string(),
                clear_key: false,
                base_url: "https://x".to_string(),
                clear_base_url: false,
                remove_entry: false,
                remove_platform_base_url: false,
            }),
            provider_config: Some(proto::ProviderUpsert {
                id: "custom".to_string(),
                name: "Custom".to_string(),
                api: "openai".to_string(),
                base_url: "https://x".to_string(),
                clear_base_url: false,
                models: vec![proto::ProviderModel {
                    id: "m1".to_string(),
                    name: "Model One".to_string(),
                    modalities: vec!["text".to_string()],
                    context_window: 128000,
                    max_tokens: 16384,
                    reasoning: Some(false),
                    ..Default::default()
                }],
                replace_models: true,
                create_only: false,
                api_key: "k".to_string(),
                clear_api_key: false,
                skip_tls_verify: None,
            }),
            message: "hello".to_string(),
            ..Default::default()
        };
        let response = service
            .execute_command(business_request(cmd))
            .await
            .expect("command succeeds");
        let resp = response.into_inner();
        assert!(resp.success, "{}", resp.error);
        assert_eq!(resp.id, "cmd-1");
        assert_eq!(resp.command, "get_agent_info");
        // get_agent_info is typed: dual-write retired → empty `data`, typed
        // `payload` present.
        assert!(
            resp.data.is_empty(),
            "typed command must not dual-write data"
        );
        assert!(resp.payload.is_some(), "typed payload present");
    }

    /// The typed reset selectors must survive the proto hop: the command handler
    /// is covered against the internal command, so this pins the *wire* path
    /// (`HistoryReset` → internal selectors → the store) end to end, including
    /// the machine-readable rejection of an unknown drop kind.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reset_session_history_carries_its_typed_selectors_over_the_wire() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let manager = service.state.session_manager.clone();
        manager
            .storage()
            .unwrap()
            .replace(
                "wire",
                vec![
                    serde_json::json!({"id":"info","type":"session_info","role":"system",
                        "timestamp":"2026-01-01T00:00:00Z",
                        "content":{"session_name":"wire","cwd":"/tmp/wire","model":"mock"}}),
                    serde_json::json!({"id":"u1","type":"user","role":"user",
                        "timestamp":"2026-01-01T00:00:01Z",
                        "content":[{"type":"text","text":"old"}],"meta":{"run_id":"r1"}}),
                    serde_json::json!({"id":"a1","type":"assistant","role":"assistant",
                        "timestamp":"2026-01-01T00:00:02Z",
                        "content":[{"type":"text","text":"old answer"}],"meta":{"run_id":"r1"}}),
                    serde_json::json!({"id":"u2","type":"user","role":"user",
                        "timestamp":"2026-01-01T00:00:03Z",
                        "content":[{"type":"text","text":"new"}],"meta":{"run_id":"r2"}}),
                    serde_json::json!({"id":"a2","type":"assistant","role":"assistant",
                        "timestamp":"2026-01-01T00:00:04Z",
                        "content":[{"type":"text","text":"new answer"}],"meta":{"run_id":"r2"}}),
                ],
            )
            .unwrap();
        let reset = |apply: bool, drop: Vec<String>| proto::RpcCommand {
            r#type: "reset_session_history".into(),
            session_id: "wire".into(),
            reset_history: Some(proto::HistoryReset {
                apply,
                keep_last: Some(1),
                drop,
                ..Default::default()
            }),
            ..Default::default()
        };

        let dry = service
            .execute_command(business_request(reset(false, vec!["thinking".into()])))
            .await
            .unwrap()
            .into_inner();
        assert!(dry.success, "{}", dry.error);
        let data: serde_json::Value = serde_json::from_str(&dry.data).unwrap();
        assert_eq!(data["applied"], serde_json::json!(false));
        assert_eq!(data["selectors"]["keepLast"], serde_json::json!(1));
        assert_eq!(data["selectors"]["drop"], serde_json::json!(["thinking"]));
        assert_eq!(
            manager.storage().unwrap().entries("wire").unwrap().len(),
            5,
            "a dry run must leave the transcript alone"
        );

        let applied = service
            .execute_command(business_request(reset(true, vec![])))
            .await
            .unwrap()
            .into_inner();
        assert!(applied.success, "{}", applied.error);
        let ids: Vec<String> = manager
            .storage()
            .unwrap()
            .entries("wire")
            .unwrap()
            .iter()
            .map(|entry| entry["id"].as_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(ids.len(), 3, "{ids:?}");
        assert!(ids.contains(&"u2".to_string()) && ids.contains(&"a2".to_string()));
        assert!(!ids.contains(&"u1".to_string()));

        // A typo in a drop kind is a command error the caller can act on, with
        // the known kinds enumerated rather than silently ignored.
        let refused = service
            .execute_command(business_request(reset(true, vec!["thnking".into()])))
            .await
            .unwrap()
            .into_inner();
        assert!(!refused.success);
        assert_eq!(refused.error_code, "invalid_selectors");
        assert!(
            refused.error.contains("unknown drop kind"),
            "{}",
            refused.error
        );
        assert!(refused.error.contains("tool-results"), "{}", refused.error);
    }

    #[tokio::test]
    async fn discovery_is_public_but_missing_business_contract_never_mutates_or_hydrates() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let before = service.state.sessions.read().len();
        let response = service
            .execute_command(tonic::Request::new(proto::RpcCommand {
                r#type: "get_agent_readiness".into(),
                ..Default::default()
            }))
            .await
            .unwrap()
            .into_inner();
        assert!(response.success);
        for header in [
            None,
            Some(future_rpc::connection::CLIENT_PROTOCOL_HEADER),
            Some(future_rpc::connection::EXPECTED_INSTANCE_HEADER),
            Some(future_rpc::connection::EXPECTED_DATA_ROOT_HEADER),
            Some(future_rpc::connection::CLIENT_SCHEMA_HEADER),
            Some(future_rpc::connection::CLIENT_VERSION_HEADER),
        ] {
            let command = proto::RpcCommand {
                r#type: "new_session".into(),
                session_id: "never-created".into(),
                ..Default::default()
            };
            let stream = proto::StreamRequest {
                session_id: "never-hydrated".into(),
                ..Default::default()
            };
            let mut request = business_request(command);
            let mut subscription = business_request(stream);
            if let Some(header) = header {
                request.metadata_mut().remove(header);
                subscription.metadata_mut().remove(header);
            } else {
                request.metadata_mut().clear();
                subscription.metadata_mut().clear();
            }
            assert_eq!(
                service.execute_command(request).await.unwrap_err().code(),
                tonic::Code::FailedPrecondition
            );
            assert_eq!(
                service
                    .stream_events(subscription)
                    .await
                    .err()
                    .unwrap()
                    .code(),
                tonic::Code::FailedPrecondition
            );
            assert_eq!(service.state.sessions.read().len(), before);
        }
    }

    #[tokio::test]
    async fn stale_request_identity_cannot_mutate_or_hydrate_a_session() {
        let state = grpc_app_state(false);
        let count = state.sessions.read().len();
        let service = FutureAgentService {
            state: state.clone(),
        };
        for (header, value) in [
            (
                future_rpc::connection::EXPECTED_INSTANCE_HEADER,
                "old-agent",
            ),
            (
                future_rpc::connection::EXPECTED_DATA_ROOT_HEADER,
                "wrong-root",
            ),
            (future_rpc::connection::CLIENT_VERSION_HEADER, "999.0.0"),
            (future_rpc::connection::CLIENT_PROTOCOL_HEADER, "1"),
            (future_rpc::connection::CLIENT_SCHEMA_HEADER, "0"),
            (future_rpc::connection::CLIENT_PROTOCOL_HEADER, "invalid"),
            (future_rpc::connection::CLIENT_VERSION_HEADER, "invalid"),
        ] {
            let mut request = business_request(proto::RpcCommand {
                id: "stale".into(),
                r#type: "new_session".into(),
                session_id: "must-not-create".into(),
                ..Default::default()
            });
            request
                .metadata_mut()
                .insert(header, value.parse().unwrap());
            let error = service.execute_command(request).await.unwrap_err();
            assert_eq!(error.code(), tonic::Code::FailedPrecondition);
            assert_eq!(state.sessions.read().len(), count);
            assert!(!state.sessions.read().contains_key("must-not-create"));
            let mut request = business_request(proto::StreamRequest {
                session_id: "must-not-hydrate".into(),
                ..Default::default()
            });
            request
                .metadata_mut()
                .insert(header, value.parse().unwrap());
            let error = service.stream_events(request).await.err().unwrap();
            assert_eq!(error.code(), tonic::Code::FailedPrecondition);
            assert_eq!(state.sessions.read().len(), count);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn custom_reasoning_round_trips_from_proto_to_file_and_model_catalog() {
        let home = crate::test_support::TestHome::new();
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        for (configured, expected) in [(None, true), (Some(false), false), (Some(true), true)] {
            let response = service
                .execute_command(business_request(proto::RpcCommand {
                    r#type: "upsert_provider".into(),
                    provider_config: Some(proto::ProviderUpsert {
                        id: "reasoning-test".into(),
                        api: "openai-responses".into(),
                        base_url: "https://example.test/v1".into(),
                        replace_models: true,
                        models: vec![proto::ProviderModel {
                            id: "gpt-5.6-sol".into(),
                            name: "Model".into(),
                            modalities: vec!["text".into()],
                            context_window: 128000,
                            max_tokens: 16384,
                            reasoning: configured,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                }))
                .await
                .unwrap()
                .into_inner();
            assert!(response.success, "{}", response.error);
            let stored: serde_json::Value =
                serde_json::from_slice(&std::fs::read(home.models_path()).unwrap()).unwrap();
            assert_eq!(
                stored["providers"]["reasoning-test"]["models"][0]["reasoning"],
                expected
            );
            let response = service
                .execute_command(business_request(proto::RpcCommand {
                    r#type: "list_models".into(),
                    ..Default::default()
                }))
                .await
                .unwrap()
                .into_inner();
            assert!(response.success, "{}", response.error);
            assert!(response.payload.is_some());
            let data = future_rpc::decode::response_data(&response);
            let model = data["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|model| model["provider"] == "reasoning-test")
                .unwrap();
            assert_eq!(model["reasoning"], expected);
            // `reasoning` is legacy metadata now: no declared levels means the
            // model offers only the implicit `default`, whatever the flag says.
            assert_eq!(model["thinkingLevel"], "default");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_command_unknown_command_returns_error_envelope() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let cmd = proto::RpcCommand {
            id: "cmd-2".to_string(),
            r#type: "frobnicate".to_string(),
            session_id: "default".to_string(),
            ..Default::default()
        };
        let response = service
            .execute_command(business_request(cmd))
            .await
            .expect("handler returns Ok envelope");
        let resp = response.into_inner();
        assert!(!resp.success);
        assert!(resp.error.contains("unknown command"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_command_get_state_emits_typed_payload() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let cmd = proto::RpcCommand {
            id: "cmd-3".to_string(),
            r#type: "get_state".to_string(),
            session_id: "default".to_string(),
            ..Default::default()
        };
        let response = service
            .execute_command(business_request(cmd))
            .await
            .expect("command succeeds");
        let resp = response.into_inner();
        assert!(resp.success, "{}", resp.error);
        // get_state is a Tier-1 command — dual-write retired: empty `data`,
        // typed `payload` present.
        assert!(
            resp.data.is_empty(),
            "typed command must not dual-write data"
        );
        assert!(resp.payload.is_some(), "typed payload present");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stream_events_requires_and_resolves_session() {
        let service = FutureAgentService {
            state: grpc_app_state(true),
        };

        // Empty session id → failed_precondition.
        let err = service
            .stream_events(business_request(proto::StreamRequest::default()))
            .await
            .map(|_| ())
            .expect_err("expected an error");
        assert_eq!(err.code(), tonic::Code::FailedPrecondition);

        // Unknown session → not_found.
        let err = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "ghost".to_string(),
                ..Default::default()
            }))
            .await
            .map(|_| ())
            .expect_err("expected an error");
        assert_eq!(err.code(), tonic::Code::NotFound);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn global_stream_reports_committed_provider_revision() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                event_types: vec!["provider_config_changed".to_string()],
                global_events: true,
                ..Default::default()
            }))
            .await
            .expect("global subscription succeeds");
        let mut stream = response.into_inner();
        let revision = service
            .state
            .control_plane
            .publish_provider_config_changed("custom", "updated", true, true);
        let event = stream.next().await.unwrap().unwrap();
        assert_eq!(event.r#type, "provider_config_changed");
        let data: serde_json::Value = serde_json::from_str(&event.data).unwrap();
        assert_eq!(data["revision"], revision);
        assert_eq!(data["providerId"], "custom");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn global_stream_delivers_session_created() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        // Filtering to session_created also drops the initial ping.
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                event_types: vec!["session_created".to_string()],
                global_events: true,
                ..Default::default()
            }))
            .await
            .expect("global subscription succeeds");
        let mut stream = response.into_inner();
        service
            .state
            .control_plane
            .publish_session_created_with_creator(
                "tui-session",
                "tui",
                "creator-tui",
                "/tmp/project",
            );
        // This service instance publishes its own session_created stream.
        // drain until THIS announcement arrives.
        for _ in 0..32 {
            let event = stream.next().await.unwrap().unwrap();
            assert_eq!(event.r#type, "session_created");
            let data: serde_json::Value = serde_json::from_str(&event.data).unwrap();
            if data["sessionId"] == "tui-session" {
                assert_eq!(data["createdBy"], "tui");
                assert_eq!(data["creatorId"], "creator-tui");
                assert_eq!(data["cwd"], "/tmp/project");
                return;
            }
        }
        panic!("session_created for tui-session never arrived on the global stream");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stream_events_pings_then_streams_broadcasts() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let session = service.state.get_session("default").unwrap();
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "default".to_string(),
                ..Default::default()
            }))
            .await
            .expect("subscribes");
        let mut stream = response.into_inner();
        // First event is the initial ping.
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(first.r#type, "ping");
        // Broadcasts arrive with the session id stamped by the mapper.
        session.read().broadcaster.broadcast(SseEvent::new(
            "session_name_changed",
            serde_json::json!({"name": "renamed"}),
        ));
        let second = stream.next().await.unwrap().unwrap();
        assert_eq!(second.r#type, "session_name_changed");
        assert_eq!(second.session_id, "default");
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn stream_events_heartbeats_through_a_long_silent_run() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "default".to_string(),
                ..Default::default()
            }))
            .await
            .expect("subscribes");
        let mut stream = response.into_inner();
        assert_eq!(stream.next().await.unwrap().unwrap().r#type, "ping");

        // A tool call can run silently for minutes: advance well past the
        // CLI's 300s event-stream idle watchdog with no broadcasts at all.
        tokio::time::advance(std::time::Duration::from_secs(301)).await;
        let heartbeat = tokio::time::timeout(std::time::Duration::from_secs(1), stream.next())
            .await
            .expect("a heartbeat must arrive after >300s of silence")
            .expect("the stream stays open")
            .expect("the heartbeat is a frame");
        assert_eq!(heartbeat.r#type, "ping");
        assert!(heartbeat.run_id.is_empty(), "heartbeat belongs to no run");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stream_events_applies_event_type_filter() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let session = service.state.get_session("default").unwrap();
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "default".to_string(),
                event_types: vec!["model_changed".to_string()],
                ..Default::default()
            }))
            .await
            .expect("subscribes");
        let mut stream = response.into_inner();
        // The initial ping is filtered out (not in event_types).
        session.read().broadcaster.broadcast(SseEvent::new(
            "thinking_level_changed",
            serde_json::json!({}),
        ));
        session.read().broadcaster.broadcast(SseEvent::new(
            "model_changed",
            serde_json::json!({"model": "mock"}),
        ));
        let event = stream.next().await.unwrap().unwrap();
        assert_eq!(event.r#type, "model_changed");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stream_events_atomic_attach_replays_active_run() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let session = service.state.get_session("default").unwrap();
        {
            let sess = session.read();
            sess.broadcaster.start_run("run-live".to_string(), 1);
            sess.broadcaster.broadcast(SseEvent::new(
                "text_chunk",
                serde_json::json!({"text": "in-flight"}),
            ));
        }
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "default".to_string(),
                atomic_attach: true,
                run_id: "run-live".to_string(),
                after_idx: -1,
                ..Default::default()
            }))
            .await
            .expect("atomic attach succeeds");
        let mut stream = response.into_inner();
        let event = stream.next().await.unwrap().unwrap();
        assert_eq!(event.r#type, "text_chunk");
        assert_eq!(event.run_id, "run-live");

        // Attaching to a different (stale) run fails.
        let err = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "default".to_string(),
                atomic_attach: true,
                run_id: "run-stale".to_string(),
                after_idx: -1,
                ..Default::default()
            }))
            .await
            .map(|_| ())
            .expect_err("expected an error");
        assert_eq!(err.code(), tonic::Code::FailedPrecondition);
    }

    #[test]
    fn nonempty_maps_empty_to_none() {
        assert_eq!(nonempty(String::new()), None);
        assert_eq!(nonempty("x".to_string()), Some("x".to_string()));
    }

    /// `--verbose` (a DEBUG filter) keeps user-intent commands in the request
    /// log but drops background refresh traffic to TRACE, so the log stays
    /// readable while `RUST_LOG=trace` can still surface every request.
    #[test]
    fn verbose_logs_background_commands_at_trace_only() {
        #[derive(Clone, Default)]
        struct Capture(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_env_filter(tracing_subscriber::EnvFilter::new("debug"))
            .with_writer(move || writer.clone())
            .finish();

        let service = FutureAgentService {
            state: grpc_app_state(true), // verbose logging branch
        };
        let refresh = proto::RpcCommand {
            id: "cmd-refresh".to_string(),
            r#type: "list_tool_calls".to_string(),
            session_id: "default".to_string(),
            ..Default::default()
        };
        let real = proto::RpcCommand {
            id: "cmd-real".to_string(),
            r#type: "get_agent_info".to_string(),
            session_id: "default".to_string(),
            ..Default::default()
        };

        // The subscriber must be the thread's default for the whole run, so
        // drive the runtime inside `with_default` instead of using
        // `#[tokio::test]` (whose runtime owns the test thread).
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            runtime.block_on(async {
                let _ = service.execute_command(business_request(refresh)).await;
                let _ = service.execute_command(business_request(real)).await;
            });
        });

        let bytes = capture.0.lock().unwrap();
        let log = String::from_utf8_lossy(&bytes);
        assert!(log.contains("[grpc] get_agent_info"), "{log}");
        assert!(!log.contains("[grpc] list_tool_calls"), "{log}");
        drop(bytes);
        // The subscriber's writer must survive an explicit flush (it is used as
        // the process-wide default in real runs, where the sink is flushed at
        // exit).
        std::io::Write::flush(&mut capture.clone()).expect("flushing the capture writer");
    }

    /// Every name in the background set is a real command, so a typo cannot
    /// silently turn a would-be-DEBUG line into dead TRACE-only code.
    #[test]
    fn background_commands_are_all_known_commands() {
        for command in BACKGROUND_COMMANDS {
            assert!(is_background_command(command), "{command}");
            assert!(future_rpc::command_policy::command_policy(command).is_some());
        }
        assert!(!is_background_command("prompt"));
        assert!(!is_background_command("abort"));
    }

    /// A closed instance refuses every command and stream *before* dispatch, so
    /// a late client cannot hydrate a session or start work behind the
    /// shutdown boundary.
    #[tokio::test]
    async fn a_closed_service_refuses_commands_and_streams_before_dispatch() {
        let state = grpc_app_state(false);
        let sessions_before = state.sessions.read().len();
        state.service_work.close();
        let service = FutureAgentService {
            state: state.clone(),
        };

        let command = proto::RpcCommand {
            id: "cmd-closed".to_string(),
            r#type: "get_state".to_string(),
            session_id: "default".to_string(),
            ..Default::default()
        };
        let error = service
            .execute_command(business_request(command))
            .await
            .expect_err("a closed service must refuse the command");
        assert_eq!(error.code(), tonic::Code::Unavailable);
        assert!(
            error.message().contains("Agent service is stopping"),
            "{error}"
        );

        let stream = proto::StreamRequest {
            session_id: "default".to_string(),
            ..Default::default()
        };
        let error = service
            .stream_events(business_request(stream))
            .await
            .err()
            .expect("a closed service must refuse the event stream");
        assert_eq!(error.code(), tonic::Code::Unavailable);
        assert!(
            error.message().contains("Agent service is stopping"),
            "{error}"
        );

        assert_eq!(
            state.sessions.read().len(),
            sessions_before,
            "a refused command must not hydrate or create a session"
        );
    }

    /// The wire carries the candidate set for `suggest_skill`; the mapping into
    /// the shared payload is the only place that contract exists.
    #[tokio::test]
    async fn suggest_candidates_cross_the_wire_into_the_recommendation_payload() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let command = proto::RpcCommand {
            id: "cmd-suggest".to_string(),
            r#type: "suggest_skill".to_string(),
            session_id: "default".to_string(),
            suggest_query: "cover the missing lines".to_string(),
            suggest_candidates: vec![proto::SkillCandidate {
                name: "cov100".to_string(),
                description: "line-coverage helper".to_string(),
            }],
            ..Default::default()
        };
        let response = service
            .execute_command(business_request(command))
            .await
            .expect("suggestion is best-effort and always answers");
        let resp = response.into_inner();
        assert!(resp.success, "{}", resp.error);
        assert!(
            resp.data.is_empty(),
            "a Tier-1 command must not dual-write the JSON body"
        );
        let decoded = future_rpc::decode::response_data(&resp);
        assert!(
            decoded.get("skill").is_some(),
            "the payload field name is the wire contract: {decoded}"
        );
    }

    /// Both public wrappers bind, announce and serve, and both report a bind
    /// failure instead of silently failing to start. They never return on their
    /// own when they bind successfully (shutdown is `pending`), so the test
    /// drives them inside a current-thread runtime with an INFO subscriber —
    /// the same thread the subscriber applies to — and aborts them once the
    /// endpoint announced. All four cases share one test because they contend
    /// for the same local endpoint.
    #[test]
    fn the_public_serve_wrappers_bind_serve_and_report_bind_failures() {
        // This test binds a real unix endpoint, so its home has to be short
        // enough for a `sun_path`: the default `TestHome` anchors under the
        // checkout's `target/`, and a deep worktree pushed the derived socket
        // path to 106 bytes against a 104-byte limit (bind failed with EPERM).
        let _home = crate::test_support::TestHome::short();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(std::io::sink)
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .finish();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        tracing::subscriber::with_default(subscriber, || {
            runtime.block_on(async {
                // 1. A host that is not an IP address cannot be bound, so the
                // wrapper returns the error.
                let error = serve_tcp(grpc_app_state(false), "not-an-ip", 0)
                    .await
                    .expect_err("an invalid bind host must fail");
                assert!(
                    error.to_string().contains("invalid gRPC bind IP"),
                    "{error}"
                );

                // 2. The TCP wrapper serves until it is aborted.
                let tcp = tokio::spawn(serve_tcp(grpc_app_state(false), "127.0.0.1", 0));
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                assert!(!tcp.is_finished(), "serve_tcp must keep serving");
                tcp.abort();
                let _ = tcp.await;

                // 3. The local-IPC wrapper serves until it is aborted.
                let local = tokio::spawn(serve_local(grpc_app_state(false)));
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                assert!(!local.is_finished(), "serve_local must keep serving");
                local.abort();
                let _ = local.await;

                // 4. An already owned local endpoint is reported, never shared
                // with the process that owns it.
                let held = AgentListener::bind_local()
                    .await
                    .expect("the isolated home's endpoint is free here");
                let error = serve_local(grpc_app_state(false))
                    .await
                    .expect_err("an occupied endpoint must fail");
                #[cfg(unix)]
                assert!(error.to_string().contains("occupied"), "{error}");
                // FILE_FLAG_FIRST_PIPE_INSTANCE reports an existing pipe as
                // ERROR_ACCESS_DENIED rather than Unix's ownership-lock text.
                #[cfg(windows)]
                assert_eq!(
                    error
                        .downcast_ref::<std::io::Error>()
                        .and_then(|e| e.raw_os_error()),
                    Some(5),
                    "{error}"
                );
                drop(held);
            });
        });
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn serve_with_shutdown_completes_cleanly() {
        let state = grpc_app_state(false);
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve_tcp_with(state, "127.0.0.1", 0, async move {
            let _ = rx.await;
        }));
        // Give the server a moment to bind, then trigger shutdown.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let _ = tx.send(());
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("server shuts down promptly")
            .expect("server task did not panic")
            .expect("clean shutdown is Ok");
    }

    #[tokio::test]
    async fn invalid_sandbox_policy_is_rejected_at_wire_boundary() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        for tier in ["strict", "Sandbox", ""] {
            let cmd = proto::RpcCommand {
                r#type: "set_sandbox_policy".into(),
                session_id: "default".into(),
                sandbox_policy: Some(proto::SandboxPolicy {
                    tier: tier.into(),
                    reviewer: String::new(),
                }),
                ..Default::default()
            };
            let error = service
                .execute_command(business_request(cmd))
                .await
                .unwrap_err();
            assert_eq!(error.code(), tonic::Code::InvalidArgument);
        }
    }

    #[tokio::test]
    async fn invalid_automatic_reviewer_policy_is_rejected_at_wire_boundary() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        for (tier, reviewer) in [
            ("off", "model"),
            ("manual", "model"),
            ("sandbox", "unknown"),
        ] {
            let command = proto::RpcCommand {
                r#type: "set_sandbox_policy".into(),
                session_id: "default".into(),
                sandbox_policy: Some(proto::SandboxPolicy {
                    tier: tier.into(),
                    reviewer: reviewer.into(),
                }),
                ..Default::default()
            };
            let error = service
                .execute_command(business_request(command))
                .await
                .unwrap_err();
            assert_eq!(error.code(), tonic::Code::InvalidArgument);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_command_serializes_error_data() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        // prompt with an unknown busy policy → error_code + error_data.
        let cmd = proto::RpcCommand {
            id: "cmd-err".to_string(),
            r#type: "prompt".to_string(),
            session_id: "default".to_string(),
            message: "hello".to_string(),
            busy_policy: "frobnicate".to_string(),
            ..Default::default()
        };
        let resp = service
            .execute_command(business_request(cmd))
            .await
            .expect("command executes")
            .into_inner();
        assert!(!resp.success);
        assert_eq!(resp.error_code, "invalid_busy_policy");
        assert!(
            resp.error_data.contains("frobnicate"),
            "error_data must be serialized onto the wire: {}",
            resp.error_data
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_command_maps_task_panic_and_bad_json_to_internal() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        // The command task itself panicked → JoinError → internal status.
        let err = service
            .execute_command(business_request(proto::RpcCommand {
                id: "cmd-panic".to_string(),
                r#type: "__test_panic__".to_string(),
                session_id: "default".to_string(),
                ..Default::default()
            }))
            .await
            .expect_err("panic surfaces as an error");
        assert_eq!(err.code(), tonic::Code::Internal);
        assert!(err.message().contains("command task failed"), "{err}");

        // The dispatcher returned non-JSON → parse failure → internal status.
        let err = service
            .execute_command(business_request(proto::RpcCommand {
                id: "cmd-badjson".to_string(),
                r#type: "__test_bad_json__".to_string(),
                session_id: "default".to_string(),
                ..Default::default()
            }))
            .await
            .expect_err("bad json surfaces as an error");
        assert_eq!(err.code(), tonic::Code::Internal);
        assert!(err.message().contains("Failed to parse response"), "{err}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_events_atomic_attach_includes_projection_snapshot_events() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        let session = service.state.get_session("default").unwrap();
        {
            let mut sess = session.write();
            // A journal-less broadcaster: a truncated attach then has no disk
            // to fall back on and returns the projection snapshot instead.
            sess.broadcaster = std::sync::Arc::new(SseBroadcaster::new());
            sess.broadcaster.start_run("run-long".to_string(), 1);
            // Overflow the in-memory ring (MAX_RUN_EVENTS) so an attach at
            // after_idx=-1 is truncated → projection snapshot path.
            for idx in 0..2100 {
                sess.broadcaster.broadcast(SseEvent::new(
                    "text_chunk",
                    serde_json::json!({"text": format!("tok{idx} ")}),
                ));
            }
        }
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "default".to_string(),
                atomic_attach: true,
                run_id: "run-long".to_string(),
                after_idx: -1,
                ..Default::default()
            }))
            .await
            .expect("truncated attach succeeds");
        let mut stream = response.into_inner();
        let first = stream.next().await.unwrap().unwrap();
        assert_eq!(first.r#type, "run_snapshot");
        assert!(first.projection_snapshot);
        assert!(
            !first.snapshot_events.is_empty(),
            "projection carries the coalesced event stream"
        );
        assert_eq!(first.snapshot_events[0].r#type, "text_chunk");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_events_lag_bypasses_type_filter_as_dataloss() {
        let service = FutureAgentService {
            state: grpc_app_state(false),
        };
        // Subscribe with a type filter, then overflow the broadcast channel
        // without draining: the next poll yields Lagged, which must bypass
        // the filter and surface as DataLoss.
        let response = service
            .stream_events(business_request(proto::StreamRequest {
                session_id: "default".to_string(),
                event_types: vec!["text_chunk".to_string()],
                ..Default::default()
            }))
            .await
            .expect("filtered subscribe succeeds");
        {
            let sess = service.state.get_session("default").unwrap();
            let sess = sess.read();
            sess.broadcaster.start_run("run-flood".to_string(), 1);
            for idx in 0..=(crate::rpc::BROADCAST_RING_CAPACITY as u64) {
                sess.broadcaster.broadcast(SseEvent::new(
                    "text_chunk",
                    serde_json::json!({"text": idx.to_string()}),
                ));
            }
        }
        let mut stream = response.into_inner();
        let item = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
            .await
            .expect("lagged item arrives")
            .expect("stream yields the lag");
        let status = item.expect_err("lag maps to an error status");
        assert_eq!(status.code(), tonic::Code::DataLoss);
    }

    #[tokio::test]
    async fn noop_provider_stream_model_is_an_empty_stream() {
        // Exercise the harness provider double's stream body directly.
        use crate::types::LLMProvider;
        use tokio_stream::StreamExt;
        let mut stream = NoopProvider
            .stream_model(crate::llm::schema::ModelRequest {
                model: "m".into(),
                system_prompt: String::new(),
                messages: vec![],
                tools: vec![],
            })
            .await
            .unwrap();
        assert!(stream.next().await.is_none());
    }
}
