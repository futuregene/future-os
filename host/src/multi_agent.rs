//! Host bridge for the per-session multi-agent opt-in.
use future_rpc::proto::RpcCommand;
use serde_json::Value;

use crate::agent_bridge::RpcResponseExt;

pub async fn session_mode(session_id: &str, enabled: Option<bool>) -> Result<Value, crate::Error> {
    let mut client = crate::agent_client::connect_agent().await?;
    let command = RpcCommand {
        id: uuid::Uuid::new_v4().to_string(),
        r#type: if enabled.is_some() {
            "set_session_multi_agent"
        } else {
            "get_session_multi_agent"
        }
        .into(),
        session_id: session_id.to_string(),
        enabled: enabled.unwrap_or(false),
        ..Default::default()
    };
    let response = client
        .execute_command(command)
        .await
        .map_err(|error| format!("Session multi-agent request failed: {error}"))?
        .into_inner()
        .ok_or_rpc_error("Future Agent rejected the session multi-agent request.")?;
    Ok(future_rpc::decode::response_data(&response))
}
