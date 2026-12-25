//! Reuse the discovery probe. Never forward arbitrary CLI output, plan/account
//! identifiers, error text or key material to clients. Absence isn't a zero.
use super::{bounded, command};
use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};

#[derive(Default)]
pub(super) enum Snapshot {
    Api,
    Limits(Vec<Value>),
    #[default]
    Unavailable,
}
impl Snapshot {
    pub fn api(&self) -> bool {
        matches!(self, Self::Api)
    }
    pub fn payload(&self) -> Value {
        match self {
            Self::Api => json!({"state":"api_key"}),
            Self::Limits(rows) => json!({"state":"reported","limits":rows}),
            Self::Unavailable => json!({"state":"unavailable"}),
        }
    }
}

// Accept only recognizable, numeric quota metrics. The CLI's status-line
// schema uses a map keyed by group; do not expose arbitrary map keys.
fn limit(name: &str, v: &Value) -> Option<Value> {
    let group = match name.to_ascii_lowercase().as_str() {
        "gemini" | "gemini-weekly" | "gemini-5h" | "gemini-daily" | "gemini-flash"
        | "gemini-pro" | "claude" | "claude-weekly" | "claude-5h" | "gpt" | "gpt-weekly"
        | "gpt-5h" | "claude-gpt" | "claude-gpt-weekly" | "claude-gpt-5h" => name,
        _ => return None,
    };
    let mut row = json!({"group":group});
    let fraction = v
        .get("remaining_fraction")
        .or_else(|| v.get("remainingFraction"))?
        .as_f64()?;
    if !(0.0..=1.0).contains(&fraction) {
        return None;
    }
    row["remainingFraction"] = json!(fraction);
    if let Some(t) = v
        .get("reset_time")
        .or_else(|| v.get("resetTime"))
        .and_then(Value::as_str)
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
    {
        row["resetAtMs"] = json!(t.timestamp_millis());
    }
    Some(row)
}
fn parse(data: &[u8]) -> Option<Snapshot> {
    let v: Value = serde_json::from_slice(data).ok()?;
    // CLI 1.6.4 returns a command envelope, not the TUI status-line map.
    // Bucket ids are stable; group names and descriptions are display text.
    if let Some(command) = v.get("command") {
        if v["status"] != "SUCCESS" || command["name"] != "usage" {
            return None;
        }
        let rows: Vec<_> = command["data"]["groups"]
            .as_array()?
            .iter()
            .filter_map(|g| g["buckets"].as_array())
            .flatten()
            .filter_map(|bucket| limit(bucket["id"].as_str()?, bucket))
            .take(64)
            .collect();
        return (!rows.is_empty()).then_some(Snapshot::Limits(rows));
    }
    let v = v.get("quota").or_else(|| v.get("quotas")).unwrap_or(&v);
    let rows: Vec<_> = if let Some(arr) = v.as_array() {
        arr.iter()
            .filter_map(|v| limit(v["group"].as_str()?, v))
            .take(64)
            .collect()
    } else {
        v.as_object()?
            .iter()
            .filter_map(|(k, v)| limit(k, v))
            .take(64)
            .collect()
    };
    (!rows.is_empty()).then_some(Snapshot::Limits(rows))
}

pub(super) async fn probe(path: &Path, cwd: &Path, budget: Duration) -> Snapshot {
    // An environment variable alone does not select the API-key route.
    let read = async {
        let mut child = command(path, cwd)
            .args(["usage", "--json"])
            .stderr(Stdio::piped())
            .spawn()
            .ok()?;
        let (out, err) = tokio::try_join!(
            bounded(child.stdout.take()?, 256 * 1024),
            bounded(child.stderr.take()?, 65536)
        )
        .ok()?;
        let status = child.wait().await.ok()?;
        if status.success() {
            parse(&out)
        } else if status.code() == Some(2)
            && String::from_utf8_lossy(&err)
                .contains("usage is not available with a Gemini API key")
        {
            Some(Snapshot::Api)
        } else {
            None
        }
    };
    tokio::time::timeout(budget, read)
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_usage_buckets_without_forwarding_account_or_description() {
        let mut v = json!({"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
            {"name":"private", "buckets":[{"id":"gemini-weekly","remaining_fraction":0.98,"reset_time":"2026-12-31T01:17:35Z"},{"id":"gemini-5h","remaining_fraction":0}]},
            {"buckets":[{"id":"private", "remaining_fraction":0.5},{"id":"gpt","remaining_fraction":1.1}]}]}}});
        let read = |v: &Value| parse(v.to_string().as_bytes()).map(|s| s.payload());
        let status = read(&v).unwrap();
        assert_eq!(status["limits"].as_array().unwrap().len(), 2);
        assert_eq!(status["limits"][0]["remainingFraction"], 0.98);
        assert_eq!(status["limits"][1]["remainingFraction"], 0.0);
        assert!(status["limits"][0]["resetAtMs"].is_i64());
        assert!(!status.to_string().contains("private"));
        v["status"] = json!("ERROR");
        assert!(read(&v).is_none());
        v["status"] = json!("SUCCESS");
        v["command"]["name"] = json!("other");
        assert!(read(&v).is_none());
    }
    #[test]
    fn allowlisted_metrics_only_no_synthetic_quota_or_account_leak() {
        let raw = json!({"account":"private","quota":{"gemini-weekly":{"remaining_fraction":0,"reset_time":"2026-07-06T07:50:32Z","notes":"private"},"private":{"remaining_fraction":0.5},"claude":{"remaining_fraction":1.2}}});
        let v = parse(raw.to_string().as_bytes()).unwrap().payload();
        assert_eq!(v["limits"].as_array().unwrap().len(), 1);
        assert_eq!(v["limits"][0]["remainingFraction"], 0.0);
        assert!(v["limits"][0]["resetAtMs"].is_i64());
        assert!(!v.to_string().contains("private"));
        assert!(parse(br#"{"quota": {"gemini":{"reset_time":"private"}}}"#).is_none());
        assert!(parse(b"bad").is_none());
        assert_eq!(
            Snapshot::Unavailable.payload(),
            json!({"state":"unavailable"})
        );
        assert!(Snapshot::Api.api());
    }
}
