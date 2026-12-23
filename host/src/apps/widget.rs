//! Lightweight app card summaries: a read-only `widget` route declared in
//! `app.json` is fetched through the app's normal backend session, reduced to
//! the declared fields, and cached in the host for the widget's TTL.
//!
//! The desktop never creates an iframe for a widget card: this module is the
//! whole boundary. It reuses [`super::api`], so the same app-bound session,
//! loopback Host check and `/api/...` path rules apply as a page request.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::manifest::{self, AppManifest, AppWidget};

/// Upper bound on one metric value or text line, after prefix/suffix.
pub const WIDGET_VALUE_MAX_CHARS: usize = 48;
pub const WIDGET_TEXT_MAX_CHARS: usize = 160;
/// A summary body larger than this is refused instead of parsed.
const WIDGET_BODY_MAX_BYTES: usize = 64 * 1024;
/// At most this many trend points are kept for the card sparkline.
pub const WIDGET_MAX_SERIES: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetMetric {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppWidgetSummary {
    pub app_id: String,
    pub metrics: Vec<WidgetMetric>,
    #[serde(default)]
    pub text: Option<String>,
    /// Epoch ms reported by the backend, when the widget declares `updatedAt`.
    #[serde(default)]
    pub updated_at: Option<i64>,
    /// Last few numeric points for a compact trend sparkline, when declared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<f64>,
    /// Epoch ms when the host fetched this summary.
    pub fetched_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppWidgetEntry {
    pub app_id: String,
    #[serde(default)]
    pub summary: Option<AppWidgetSummary>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone)]
struct CachedWidget {
    path: String,
    ttl_seconds: u32,
    expires_at: Instant,
    summary: AppWidgetSummary,
}

static CACHE: OnceLock<Mutex<HashMap<String, CachedWidget>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<String, CachedWidget>> {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drop one app's cached summary, e.g. after it was removed or rolled back.
pub fn invalidate(id: &str) {
    if let Ok(mut map) = cache().lock() {
        map.remove(id);
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
/// Seed one fresh cache entry without calling a backend, so tests can prove a
/// cache hit returns the summary without starting the runtime.
pub(crate) fn seed_cache_for_test(id: &str, widget: &AppWidget, summary: AppWidgetSummary) {
    if let Ok(mut map) = cache().lock() {
        map.insert(
            id.to_string(),
            CachedWidget {
                path: widget.path.clone(),
                ttl_seconds: widget.ttl_seconds,
                expires_at: Instant::now() + Duration::from_secs(u64::from(widget.ttl_seconds)),
                summary,
            },
        );
    }
}

fn cache_get(id: &str, widget: &AppWidget, now: Instant) -> Option<AppWidgetSummary> {
    let map = cache().lock().ok()?;
    let entry = map.get(id)?;
    if entry.path == widget.path
        && entry.ttl_seconds == widget.ttl_seconds
        && now < entry.expires_at
    {
        Some(entry.summary.clone())
    } else {
        None
    }
}

/// Look up a flat or dotted key in the summary JSON. Numeric segments index
/// arrays; object keys are matched literally.
fn lookup<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    let mut current = value;
    for segment in key.split('.') {
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(items) => {
                let index: usize = segment.parse().ok()?;
                items.get(index)?
            }
            _ => return None,
        };
    }
    Some(current)
}

fn format_value(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(if *flag { "true" } else { "false" }.to_string()),
        _ => None,
    }
}

fn parse_timestamp(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => {
            let raw = number.as_f64()?;
            if !raw.is_finite() || raw <= 0.0 {
                return None;
            }
            let ms = if raw < 100_000_000_000.0 {
                raw * 1000.0
            } else {
                raw
            };
            Some(ms.round() as i64)
        }
        Value::String(text) => {
            let trimmed = text.trim();
            if let Ok(number) = trimmed.parse::<i64>() {
                return parse_timestamp(&Value::Number(number.into()));
            }
            chrono::DateTime::parse_from_rfc3339(trimmed)
                .ok()
                .map(|at| at.timestamp_millis())
        }
        _ => None,
    }
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Reduce one backend JSON document to the declared summary.
pub fn extract_summary(
    app_id: &str,
    widget: &AppWidget,
    value: &Value,
    fetched_at: u64,
) -> AppWidgetSummary {
    let mut metrics = Vec::new();
    for field in &widget.fields {
        let Some(found) = lookup(value, &field.key) else {
            continue;
        };
        let Some(raw) = format_value(found) else {
            continue;
        };
        let mut rendered = String::new();
        if let Some(prefix) = &field.prefix {
            rendered.push_str(prefix);
        }
        rendered.push_str(&raw);
        if let Some(suffix) = &field.suffix {
            rendered.push_str(suffix);
        }
        metrics.push(WidgetMetric {
            label: field.label.trim().to_string(),
            value: truncate_chars(&rendered, WIDGET_VALUE_MAX_CHARS),
        });
    }
    let text = widget
        .text
        .as_ref()
        .and_then(|key| lookup(value, key))
        .and_then(format_value)
        .map(|text| truncate_chars(text.trim(), WIDGET_TEXT_MAX_CHARS))
        .filter(|text| !text.is_empty());
    let updated_at = widget
        .updated_at
        .as_ref()
        .and_then(|key| lookup(value, key))
        .and_then(parse_timestamp);
    let series = widget
        .series
        .as_ref()
        .and_then(|key| lookup(value, key))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_f64)
                .filter(|number| number.is_finite())
                .take(WIDGET_MAX_SERIES)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    AppWidgetSummary {
        app_id: app_id.to_string(),
        metrics,
        text,
        updated_at,
        series,
        fetched_at,
    }
}

fn fetch_route(id: &str, path: &str) -> Result<Value, String> {
    let relative = path.strip_prefix("/api").unwrap_or(path);
    let call = super::api(id, "GET", relative, None)
        .map_err(|error| format!("widget request failed: {error}"))?;
    if call.status != 200 {
        let detail = serde_json::from_slice::<Value>(&call.body)
            .ok()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
        return Err(format!(
            "widget route returned {}{}",
            call.status,
            detail
                .map(|message| format!(": {message}"))
                .unwrap_or_default()
        ));
    }
    if call.body.len() > WIDGET_BODY_MAX_BYTES {
        return Err(format!(
            "widget summary is too large ({} bytes)",
            call.body.len()
        ));
    }
    serde_json::from_slice(&call.body)
        .map_err(|error| format!("widget summary was not JSON: {error}"))
}

/// Cached fetch shared by the real path and tests. `now` is the instant the
/// cache compares against; `now_ms` is recorded as `fetchedAt`.
fn summary_with_fetcher<F>(
    id: &str,
    widget: &AppWidget,
    now: Instant,
    now_ms: u64,
    fetch: F,
) -> Result<AppWidgetSummary, String>
where
    F: FnOnce() -> Result<Value, String>,
{
    if let Some(hit) = cache_get(id, widget, now) {
        return Ok(hit);
    }
    let value = fetch()?;
    let summary = extract_summary(id, widget, &value, now_ms);
    if let Ok(mut map) = cache().lock() {
        map.insert(
            id.to_string(),
            CachedWidget {
                path: widget.path.clone(),
                ttl_seconds: widget.ttl_seconds,
                expires_at: now + Duration::from_secs(u64::from(widget.ttl_seconds)),
                summary: summary.clone(),
            },
        );
    }
    Ok(summary)
}

fn summary_at(
    root: &Path,
    id: &str,
    now: Instant,
    now_ms: u64,
) -> Result<AppWidgetSummary, String> {
    if !manifest::valid_id(id) {
        return Err(format!("invalid app id {id:?}"));
    }
    let manifest: AppManifest =
        manifest::load(root, id).map_err(|error| format!("{id}: {error}"))?;
    let widget = manifest
        .widget
        .as_ref()
        .ok_or_else(|| format!("app {id} does not declare a widget"))?;
    summary_with_fetcher(id, widget, now, now_ms, || fetch_route(id, &widget.path))
}

/// Fetch (or reuse the cached) summary for one app that declares a widget.
pub fn summary(id: &str) -> Result<AppWidgetSummary, String> {
    let root = manifest::root();
    summary_at(&root, id, Instant::now(), now_millis())
}

/// Fetch summaries for a batch of apps in one call. Invalid ids and apps
/// without a widget come back as per-entry errors so one broken app never
/// fails the whole list.
pub fn summaries(ids: &[String]) -> Vec<AppWidgetEntry> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for id in ids {
        if !seen.insert(id.as_str()) {
            continue;
        }
        entries.push(match summary(id) {
            Ok(summary) => AppWidgetEntry {
                app_id: id.clone(),
                summary: Some(summary),
                error: None,
            },
            Err(error) => AppWidgetEntry {
                app_id: id.clone(),
                summary: None,
                error: Some(error),
            },
        });
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::manifest::{AppWidgetField, WIDGET_DEFAULT_TTL_SECONDS};

    fn widget() -> AppWidget {
        AppWidget {
            path: "/api/widget".to_string(),
            ttl_seconds: WIDGET_DEFAULT_TTL_SECONDS,
            text: Some("note".to_string()),
            updated_at: Some("at".to_string()),
            series: Some("trend".to_string()),
            fields: vec![
                AppWidgetField {
                    label: " CPU ".to_string(),
                    key: "cpu".to_string(),
                    prefix: None,
                    suffix: Some("%".to_string()),
                },
                AppWidgetField {
                    label: "Today".to_string(),
                    key: "stats.today".to_string(),
                    prefix: Some("$".to_string()),
                    suffix: None,
                },
                AppWidgetField {
                    label: "Missing".to_string(),
                    key: "nope".to_string(),
                    prefix: None,
                    suffix: None,
                },
            ],
        }
    }

    #[test]
    fn extraction_keeps_only_declared_fields_and_caps_values() {
        let summary = extract_summary(
            "demo",
            &widget(),
            &serde_json::json!({
                "cpu": 12.5,
                "stats": { "today": 42 },
                "note": "  All good  ",
                "at": "2026-12-21T08:00:00Z",
                "trend": [1, 2, 3, "ignored", null],
                "secret": "hidden",
            }),
            1_000,
        );
        assert_eq!(summary.app_id, "demo");
        assert_eq!(
            summary.metrics,
            vec![
                WidgetMetric {
                    label: "CPU".to_string(),
                    value: "12.5%".to_string()
                },
                WidgetMetric {
                    label: "Today".to_string(),
                    value: "$42".to_string()
                },
            ]
        );
        assert_eq!(summary.text.as_deref(), Some("All good"));
        assert_eq!(
            summary.updated_at,
            Some(
                chrono::DateTime::parse_from_rfc3339("2026-12-21T08:00:00Z")
                    .unwrap()
                    .timestamp_millis()
            )
        );
        assert_eq!(summary.series, vec![1.0, 2.0, 3.0]);
        assert_eq!(summary.fetched_at, 1_000);

        let long = extract_summary(
            "demo",
            &AppWidget {
                path: "/api/widget".to_string(),
                ttl_seconds: 60,
                text: Some("note".to_string()),
                updated_at: Some("at".to_string()),
                series: None,
                fields: vec![AppWidgetField {
                    label: "Big".to_string(),
                    key: "big".to_string(),
                    prefix: None,
                    suffix: None,
                }],
            },
            &serde_json::json!({
                "big": "x".repeat(200),
                "note": "y".repeat(300),
                "at": 1_700_000_000_000i64,
            }),
            2_000,
        );
        assert_eq!(
            long.metrics[0].value.chars().count(),
            WIDGET_VALUE_MAX_CHARS
        );
        assert!(long.metrics[0].value.ends_with('…'));
        assert_eq!(
            long.text.as_deref().unwrap().chars().count(),
            WIDGET_TEXT_MAX_CHARS
        );
        assert_eq!(long.updated_at, Some(1_700_000_000_000));
    }

    #[test]
    fn missing_null_and_object_values_are_skipped() {
        let summary = extract_summary(
            "demo",
            &widget(),
            &serde_json::json!({"cpu": null, "stats": {"today": {"nested": 1}}, "at": "not a time"}),
            5,
        );
        assert!(summary.metrics.is_empty());
        assert!(summary.text.is_none());
        assert!(summary.updated_at.is_none());

        // Epoch seconds are promoted to milliseconds.
        let seconds = extract_summary(
            "demo",
            &AppWidget {
                path: "/api/widget".to_string(),
                ttl_seconds: 60,
                text: None,
                updated_at: Some("at".to_string()),
                fields: vec![],
                series: None,
            },
            &serde_json::json!({"at": 1_700_000_000i64}),
            5,
        );
        assert_eq!(seconds.updated_at, Some(1_700_000_000_000));
    }

    #[test]
    fn cached_summaries_honour_ttl_and_are_reused_without_fetching() {
        let id = "widget-cache-test";
        invalidate(id);
        let w = AppWidget {
            ttl_seconds: 10,
            ..widget()
        };
        let start = Instant::now();
        let mut fetches = 0;
        let first = summary_with_fetcher(id, &w, start, 100, || {
            fetches += 1;
            Ok(serde_json::json!({"cpu": 1}))
        })
        .unwrap();
        assert_eq!(first.metrics[0].value, "1%");
        // Within the TTL the fetch closure is not called again.
        let second = summary_with_fetcher(id, &w, start + Duration::from_secs(9), 200, || {
            fetches += 1;
            Ok(serde_json::json!({"cpu": 2}))
        })
        .unwrap();
        assert_eq!(second.fetched_at, 100);
        assert_eq!(second.metrics[0].value, "1%");
        assert_eq!(fetches, 1);
        // At the TTL boundary the route is read again.
        let third = summary_with_fetcher(id, &w, start + Duration::from_secs(10), 300, || {
            fetches += 1;
            Ok(serde_json::json!({"cpu": 3}))
        })
        .unwrap();
        assert_eq!(third.fetched_at, 300);
        assert_eq!(third.metrics[0].value, "3%");
        assert_eq!(fetches, 2);
        // A changed route or TTL bypasses the previous entry even if fresh.
        let changed = AppWidget {
            ttl_seconds: 20,
            ..w.clone()
        };
        summary_with_fetcher(id, &changed, start + Duration::from_secs(11), 400, || {
            fetches += 1;
            Ok(serde_json::json!({"cpu": 4}))
        })
        .unwrap();
        assert_eq!(fetches, 3);
        // cache_get fails for a reused expired stamp from a fresh clock.
        assert!(cache_get(id, &changed, start + Duration::from_secs(31)).is_none());
        // A failing refresh surfaces the error and does not replace the stale entry.
        invalidate(id);
        let failed = summary_with_fetcher(id, &w, start, 500, || Err("boom".to_string()));
        assert_eq!(failed.unwrap_err(), "boom");
        invalidate(id);
    }

    #[test]
    fn batch_entries_report_invalid_ids_without_failing_the_rest() {
        let entries = summaries(&["../bad".to_string(), "../bad".to_string()]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].app_id, "../bad");
        assert!(entries[0].summary.is_none());
        assert!(entries[0]
            .error
            .as_deref()
            .unwrap()
            .contains("invalid app id"));
        assert!(summaries(&[]).is_empty());

        // An app without a widget says so, with no server started.
        let root = std::env::temp_dir().join(format!("futureos-widget-at-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("demo");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "ok").unwrap();
        std::fs::write(dir.join("app.json"), r#"{"id":"demo","title":"Demo"}"#).unwrap();
        let error = summary_at(&root, "demo", Instant::now(), 1).unwrap_err();
        assert!(error.contains("does not declare a widget"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
