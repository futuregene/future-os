//! Host bridge for the per-session Computer Use opt-in.
use future_rpc::proto::RpcCommand;
use serde_json::Value;

use crate::agent_bridge::RpcResponseExt;

async fn command(
    session_id: &str,
    kind: &str,
    enabled: Option<bool>,
) -> Result<Value, crate::Error> {
    let mut client = crate::agent_client::connect_agent().await?;
    let command = RpcCommand {
        id: uuid::Uuid::new_v4().to_string(),
        r#type: kind.to_string(),
        session_id: session_id.to_string(),
        enabled: enabled.unwrap_or(false),
        ..Default::default()
    };
    let response = client
        .execute_command(command)
        .await
        .map_err(|error| format!("Session Computer Use request failed: {error}"))?
        .into_inner()
        .ok_or_rpc_error("Future Agent rejected the session Computer Use request.")?;
    Ok(future_rpc::decode::response_data(&response))
}

pub async fn get_session_state(session_id: &str) -> Result<Value, crate::Error> {
    command(session_id, "get_session_computer_use", None).await
}

pub async fn set_session_enabled(session_id: &str, enabled: bool) -> Result<Value, crate::Error> {
    command(session_id, "set_session_computer_use", Some(enabled)).await
}
