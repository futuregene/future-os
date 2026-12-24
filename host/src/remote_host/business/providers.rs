//! Provider and model configuration for a paired client (phone or another
//! desktop).
//!
//! Every write goes through the same `agent_providers` command paths the
//! desktop Settings dialog uses, so a phone is subject to exactly the same
//! validation, catalog-collision checks and agent RPC writes — including the
//! rules that keep the account provider (`future`) uneditable and every
//! built-in provider undeletable. Nothing here reads an API key back out: the
//! view carries only `hasApiKey`, so a key can be set or cleared from the phone
//! but never displayed.
//!
//! Payloads travel in the shared `IncomingCmd` fields: `provider_id` selects a
//! custom provider to delete, and `provider` carries one whole write — either a
//! built-in update (`agent_providers::UpdateBuiltinProviderInput`, atomic key +
//! Base URL) or a custom-provider upsert
//! (`agent_providers::UpsertCustomProviderInput`), both in the same camelCase
//! shape the desktop forms send.

use crate::agent_providers::{
    cli_adapter, delete_custom_provider, list_agent_providers, probe_thinking_level,
    update_builtin_provider, upsert_custom_provider, ProvidersView, ThinkingLevelProbeInput,
};
use future_remote_protocol::IncomingCmd;
use future_remote_server::services::ReplySink;
use future_rpc::cli_adapter::CliAdapter;
use serde_json::Value;

use super::reply;

pub(super) async fn execute(cmd: &IncomingCmd, sink: &dyn ReplySink) {
    match cmd.cmd_type.as_str() {
        "list_providers" => reply_view(sink, list_agent_providers().await).await,
        "update_builtin_provider" => match parse(cmd.provider.clone()) {
            Ok(input) => reply_view(sink, update_builtin_provider(input).await).await,
            Err(error) => reply(sink, false, Value::Null, Some(&error)).await,
        },
        "upsert_custom_provider" => match parse(cmd.provider.clone()) {
            Ok(input) => reply_view(sink, upsert_custom_provider(input).await).await,
            Err(error) => reply(sink, false, Value::Null, Some(&error)).await,
        },
        "delete_custom_provider" => {
            reply_view(sink, delete_custom_provider(cmd.provider_id.clone()).await).await;
        }
        "codex_adapter" => reply_adapter(sink, cmd, CliAdapter::Codex).await,
        "opencode_adapter" => reply_adapter(sink, cmd, CliAdapter::OpenCode).await,
        "agy_adapter" => reply_adapter(sink, cmd, CliAdapter::Agy).await,
        // One level of a provider the peer is still editing: nothing is saved,
        // and a refused level is a *reply* (`ok: false`) rather than an error.
        // The caller treats a failed reply as "stop detecting" and an `ok: false`
        // as "this level is not offered", which is why the two stay distinct.
        "probe_thinking_level" => match parse::<ThinkingLevelProbeInput>(cmd.probe.clone()) {
            Ok(input) => match probe_thinking_level(input).await {
                Ok(outcome) => match serde_json::to_value(outcome) {
                    Ok(value) => reply(sink, true, value, None).await,
                    Err(_) => {
                        reply(
                            sink,
                            false,
                            Value::Null,
                            Some("Could not serialize the thinking-level result."),
                        )
                        .await
                    }
                },
                Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
            },
            Err(error) => reply(sink, false, Value::Null, Some(&error)).await,
        },
        _ => unreachable!("provider handler received {}", cmd.cmd_type),
    }
}

/// Reject a malformed payload before it reaches the agent. Field-level rules
/// (lengths, id charset, model caps) stay in `agent_providers::validate`, which
/// is authoritative for both clients.
fn parse<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|_| "The provider payload could not be read.".to_string())
}

async fn reply_adapter(sink: &dyn ReplySink, cmd: &IncomingCmd, adapter: CliAdapter) {
    match cli_adapter(adapter, &cmd.action, cmd.model_ids.as_deref()).await {
        Ok(data) => reply(sink, true, data, None).await,
        Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
    }
}

async fn reply_view(sink: &dyn ReplySink, result: Result<ProvidersView, crate::Error>) {
    match result {
        Ok(view) => match serde_json::to_value(view) {
            Ok(value) => reply(sink, true, value, None).await,
            Err(_) => {
                reply(
                    sink,
                    false,
                    Value::Null,
                    Some("Could not serialize the provider configuration."),
                )
                .await
            }
        },
        Err(error) => reply(sink, false, Value::Null, Some(&error.to_string())).await,
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::*;

    /// Only the provider commands the dispatcher routes here may reach this
    /// handler. Anything else is a routing bug and must panic rather than reply.
    #[tokio::test]
    #[should_panic(expected = "handler received")]
    async fn a_command_from_another_family_is_not_answered() {
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "get_settings".into(),
            ..Default::default()
        };
        execute(&cmd, &sink).await;
    }

    #[tokio::test]
    async fn a_malformed_thinking_level_probe_is_refused_before_the_agent() {
        let sink = crate::remote::test_support::RecordingSink::default();
        let cmd = IncomingCmd {
            cmd_type: "probe_thinking_level".into(),
            probe: Value::Null,
            ..Default::default()
        };

        execute(&cmd, &sink).await;

        let (success, data, error) = sink.only();
        assert!(!success);
        assert_eq!(data, Value::Null);
        assert_eq!(
            error.as_deref(),
            Some("The provider payload could not be read.")
        );
    }
}
