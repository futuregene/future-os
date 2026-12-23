//! Lifecycle control for the server-owned per-session Persistent Mode task.
use crate::{
    rpc::{grpc_addr, RunClient},
    Output,
};

pub const HELP: &str = "future persistent — inspect or control session Persistent Mode\n\nUsage:\n  future persistent status <session-id> [--json]\n  future persistent on <session-id> [--objective TEXT | --answer TEXT] [--max-rounds N] [--max-minutes N] [--max-credits N] [--soft-credits N] [--verify COMMAND]\n  future persistent continue <session-id>\n  future persistent off|pause|resume|stop <session-id>\n  future persistent verify <session-id> <command...> | --clear\n  future persistent soft <session-id> <credits|off>\n\nWithout --objective, on derives the goal from the current conversation and asks for a clarification answer when needed. Changes are server-owned; repeated/offline clients re-read status. Stopping is terminal for the task.";

pub async fn persistent(
    command: Option<&str>,
    args: &[String],
    out: &Output,
) -> Result<(), String> {
    let Some(command) = command.filter(|c| !matches!(*c, "--help" | "-h")) else {
        out.log(HELP);
        return Ok(());
    };
    let session = args
        .first()
        .filter(|s| !s.starts_with('-'))
        .ok_or("session ID is required")?;
    let client = RunClient::new(&grpc_addr());
    let mut rest = &args[1..];
    if command == "verify" {
        let content = if rest.iter().any(|arg| arg == "--clear") {
            String::new()
        } else {
            rest.join(" ")
        };
        let result = client
            .persistent_control(
                session,
                serde_json::json!({"action":"setVerification","verification":content}),
            )
            .await?;
        out.log(&format!(
            "Persistent: {}",
            serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
        ));
        return Ok(());
    }
    if command == "soft" {
        let value = rest
            .first()
            .ok_or("soft credit threshold is required (credits or off)")?;
        let payload = if matches!(value.as_str(), "off" | "clear" | "none") {
            serde_json::json!({"action":"setSoftLimit","softCreditLimitMicros":null})
        } else {
            let n: f64 = value
                .parse()
                .map_err(|_| "soft credits must be a number or off")?;
            if !n.is_finite() || n <= 0.0 {
                return Err("soft credits must be positive".into());
            }
            let micros = (n * 1_000_000.0).round();
            if micros > u64::MAX as f64 {
                return Err("soft credits threshold is too large".into());
            }
            serde_json::json!({"action":"setSoftLimit","softCreditLimitMicros":micros as u64})
        };
        let result = client.persistent_control(session, payload).await?;
        out.log(&format!(
            "Persistent: {}",
            serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
        ));
        return Ok(());
    }
    let mut json_out = false;
    let mut objective = String::new();
    let mut answer: Option<String> = None;
    let mut verification: Option<String> = None;
    let mut limits = serde_json::Map::new();
    while let Some(arg) = rest.first() {
        match arg.as_str() {
            "--json" => json_out = true,
            "--objective" => {
                rest = rest.get(1..).ok_or("--objective needs a value")?;
                objective = rest.first().cloned().ok_or("--objective needs a value")?;
            }
            "--answer" => {
                rest = rest.get(1..).ok_or("--answer needs a value")?;
                answer = Some(rest.first().cloned().ok_or("--answer needs a value")?);
            }
            "--verify" => {
                rest = rest.get(1..).ok_or("--verify needs a command")?;
                verification = Some(rest.first().cloned().ok_or("--verify needs a command")?);
            }
            "--max-credits" => {
                rest = rest.get(1..).ok_or("--max-credits needs a value")?;
                let n: f64 = rest
                    .first()
                    .ok_or("--max-credits needs a value")?
                    .parse()
                    .map_err(|_| "credits must be a number")?;
                if !n.is_finite() || n <= 0.0 {
                    return Err("credits must be positive".into());
                }
                let micros = (n * 1_000_000.0).round();
                if micros > u64::MAX as f64 {
                    return Err("credits budget is too large".into());
                }
                limits.insert("maxCreditsMicros".into(), serde_json::json!(micros as u64));
            }
            "--soft-credits" => {
                rest = rest.get(1..).ok_or("--soft-credits needs a value")?;
                let n: f64 = rest
                    .first()
                    .ok_or("--soft-credits needs a value")?
                    .parse()
                    .map_err(|_| "soft credits must be a number")?;
                if !n.is_finite() || n <= 0.0 {
                    return Err("soft credits must be positive".into());
                }
                let micros = (n * 1_000_000.0).round();
                if micros > u64::MAX as f64 {
                    return Err("soft credits threshold is too large".into());
                }
                limits.insert(
                    "softCreditLimitMicros".into(),
                    serde_json::json!(micros as u64),
                );
            }
            "--max-rounds" | "--max-minutes" => {
                rest = rest.get(1..).ok_or("budget flag needs a value")?;
                let n: u64 = rest
                    .first()
                    .ok_or("budget flag needs a value")?
                    .parse()
                    .map_err(|_| "budget must be an integer")?;
                let (field, value) = if arg == "--max-rounds" {
                    ("maxRounds", n)
                } else {
                    ("maxDurationMs", n * 60_000)
                };
                limits.insert(field.into(), serde_json::json!(value));
            }
            _ => return Err(format!("unknown persistent option: {arg}")),
        }
        rest = rest.get(1..).unwrap_or(&[]);
    }
    let result = match command {
        "status" => client.persistent_get(session).await?,
        "on" => {
            if !objective.trim().is_empty() && answer.is_some() {
                return Err("use either --objective or --answer, not both".into());
            }
            let mut payload = serde_json::json!({"action":"start"});
            if !objective.trim().is_empty() {
                payload["objective"] = serde_json::json!(objective);
            }
            if let Some(answer) = answer.filter(|answer| !answer.trim().is_empty()) {
                payload["answer"] = serde_json::json!(answer);
            }
            if let Some(verification) = verification {
                payload["verification"] = serde_json::json!(verification);
            }
            if !limits.is_empty() {
                payload["limits"] = serde_json::Value::Object(limits);
            }
            client.persistent_control(session, payload).await?
        }
        "continue" => {
            client
                .persistent_control(session, serde_json::json!({"action":"continueExisting"}))
                .await?
        }
        "off" | "pause" | "resume" | "stop" => {
            client
                .persistent_control(session, serde_json::json!({"action":command}))
                .await?
        }
        other => {
            return Err(format!(
                "unknown persistent command: {other}; see future persistent --help"
            ))
        }
    };
    if json_out {
        out.log(&serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?);
    } else if let Some(question) = result
        .pointer("/task/clarification")
        .and_then(serde_json::Value::as_str)
        .filter(|question| !question.trim().is_empty())
    {
        out.log(&format!("Persistent: needs your answer — {question}"));
        out.log(&format!(
            "Run: future persistent on {session} --answer TEXT"
        ));
    } else if result
        .pointer("/task/objective")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|objective| objective.trim().is_empty())
        && result.get("enabled").and_then(serde_json::Value::as_bool) == Some(true)
    {
        out.log("Persistent: armed; send the next message to set the goal.");
    } else {
        out.log(&format!(
            "Persistent: {}",
            serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
        ));
    }
    Ok(())
}
