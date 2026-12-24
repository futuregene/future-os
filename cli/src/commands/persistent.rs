//! Lifecycle control for the server-owned per-session Persistent Mode task.
use crate::{
    rpc::{grpc_addr, RunClient},
    Output,
};

pub const HELP: &str = "future persistent — inspect or control session Persistent Mode\n\nUsage:\n  future persistent status <session-id> [--json]\n  future persistent on <session-id> [--objective TEXT | --answer TEXT] [--max-rounds N] [--max-minutes N] [--max-credits N] [--soft-credits N] [--verify COMMAND]\n  future persistent continue <session-id>\n  future persistent off|pause|resume|stop <session-id>\n  future persistent verify <session-id> <command...> | --clear\n  future persistent soft <session-id> <credits|off>\n\nPersistent Mode keeps the assistant working toward one goal over multiple rounds until it is done, needs your decision, or reaches a limit. Best for multi-step tasks that need repeated checks.\n\nWithout --objective, on derives the goal from the current conversation and asks for a clarification answer when needed. Changes are server-owned; repeated/offline clients re-read status. Stopping is terminal for the task.";

fn clip(text: &str, max: usize) -> String {
    let text = text.trim().replace('\n', " ");
    let mut clipped: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        clipped.push('…');
    }
    clipped
}

fn snapshot_summary(result: &serde_json::Value) -> String {
    let Some(task) = result.get("task").filter(|task| !task.is_null()) else {
        return "off (no persistent task)".to_string();
    };
    let enabled = result
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let phase = task
        .get("phase")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown");
    let mut head = format!("phase {phase} ({})", if enabled { "on" } else { "off" });
    if let (Some(rounds), Some(max_rounds)) = (
        task.get("rounds").and_then(serde_json::Value::as_u64),
        task.pointer("/limits/maxRounds")
            .and_then(serde_json::Value::as_u64),
    ) {
        head.push_str(&format!(" · round {rounds}/{max_rounds}"));
    }
    if let Some(reason) = task.get("pauseReason").and_then(serde_json::Value::as_str) {
        head.push_str(&format!(" · paused: {reason}"));
    }
    if let Some(spent) = task.get("spentMicros").and_then(serde_json::Value::as_u64) {
        let spent = spent as f64 / 1_000_000.0;
        match task
            .pointer("/limits/maxCreditsMicros")
            .and_then(serde_json::Value::as_u64)
        {
            Some(limit) => head.push_str(&format!(
                " · credits {spent:.4}/{:.4}",
                limit as f64 / 1_000_000.0
            )),
            None => head.push_str(&format!(" · credits {spent:.4}")),
        }
    }
    let mut lines = vec![format!("Persistent: {head}")];
    for (label, key) in [
        ("Objective", "objective"),
        ("Progress", "progress"),
        ("Verification", "verification"),
    ] {
        if let Some(value) = task
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            lines.push(format!("{label}: {}", clip(value, 240)));
        }
    }
    lines.join("\n")
}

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
        out.log(&snapshot_summary(&result));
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
        out.log(&snapshot_summary(&result));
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
        out.log(&snapshot_summary(&result));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::snapshot_summary;

    #[test]
    fn snapshot_summary_reads_like_a_status_line() {
        let on = serde_json::json!({
            "enabled": true,
            "task": {
                "phase": "active",
                "rounds": 2,
                "limits": {"maxRounds": 8, "maxCreditsMicros": 500000},
                "spentMicros": 79759,
                "objective": "fix the template engine",
                "progress": "two hidden checks fixed",
                "verification": "python verify.py"
            },
            "costLedger": []
        });
        let text = snapshot_summary(&on);
        assert!(text.contains("phase active (on)"));
        assert!(text.contains("round 2/8"));
        assert!(text.contains("credits 0.0798/0.5000"));
        assert!(text.contains("Objective: fix the template engine"));
        assert!(text.contains("Progress: two hidden checks fixed"));
        assert!(text.contains("Verification: python verify.py"));
        assert!(!text.contains('{'));
        let off = serde_json::json!({"enabled": false, "task": null});
        assert_eq!(snapshot_summary(&off), "off (no persistent task)");
        let paused = serde_json::json!({
            "enabled": true,
            "task": {"phase": "paused", "pauseReason": "time_limit", "spentMicros": 1234}
        });
        let text = snapshot_summary(&paused);
        assert!(text.contains("phase paused (on)"));
        assert!(text.contains("paused: time_limit"));
        assert!(text.contains("credits 0.0012"));
    }
}
