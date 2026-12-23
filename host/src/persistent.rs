//! Host bridge for server-owned per-session Persistent Mode.
use future_rpc::proto::RpcCommand;
use serde_json::Value;

use crate::agent_bridge::RpcResponseExt;

async fn command(session_id: &str, kind: &str, message: String) -> Result<Value, crate::Error> {
    let mut client = crate::agent_client::connect_agent().await?;
    let command = RpcCommand {
        id: uuid::Uuid::new_v4().to_string(),
        r#type: kind.to_string(),
        session_id: session_id.to_string(),
        message,
        ..Default::default()
    };
    let response = client
        .execute_command(command)
        .await
        .map_err(|error| format!("Persistent Mode request failed: {error}"))?
        .into_inner()
        .ok_or_rpc_error("Future Agent rejected the Persistent Mode request.")?;
    Ok(future_rpc::decode::response_data(&response))
}

pub async fn get(session_id: &str) -> Result<Value, crate::Error> {
    command(session_id, "persistent_get", String::new()).await
}

pub async fn control(session_id: &str, input: Value) -> Result<Value, crate::Error> {
    command(session_id, "persistent_control", input.to_string()).await
}
