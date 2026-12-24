//! Settings management — reads/writes settings.json

pub mod providers;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

// ─── Compaction ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionSettings {
    #[serde(default = "default_true", skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default = "default_compaction_reserve_tokens")]
    pub reserve_tokens: i32,
    #[serde(default = "default_compaction_keep_recent_tokens")]
    pub keep_recent_tokens: i32,
}

fn default_compaction_reserve_tokens() -> i32 {
    16384
}
fn default_compaction_keep_recent_tokens() -> i32 {
    20000
}

// ─── Retry ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderRetrySettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<i32>,
    #[serde(
        default = "default_max_retry_delay_ms",
        skip_serializing_if = "Option::is_none"
    )]
    pub max_retry_delay_ms: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetrySettings {
    #[serde(default = "default_true", skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default = "default_max_retries")]
    pub max_retries: i32,
    #[serde(default = "default_base_delay_ms")]
    pub base_delay_ms: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Box<ProviderRetrySettings>>,
}

fn default_max_retries() -> i32 {
    3
}
fn default_base_delay_ms() -> i32 {
    2000
}
fn default_max_retry_delay_ms() -> Option<i32> {
    Some(60000)
}

// ─── Computer Use ──────────────────────────────────────────────────────────

/// Computer Use settings shape (screen + mouse/keyboard). Absent means
/// disabled; when absent, the document is serialized without the key.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUseSettings {
    #[serde(default)]
    pub enabled: bool,
}

// ─── Main Settings ─────────────────────────────────────────────────────────

/// Settings read from ~/.future/agent/settings.json
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(
        default = "default_compaction",
        skip_serializing_if = "Option::is_none"
    )]
    pub compaction: Option<Box<CompactionSettings>>,
    #[serde(default = "default_retry", skip_serializing_if = "Option::is_none")]
    pub retry: Option<Box<RetrySettings>>,
    /// Maximum LLM + tool turns per prompt (0 = unlimited).
    #[serde(default)]
    pub max_turns: i32,
    /// The local CLI is never launched without explicit opt-in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codex_adapter_enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub opencode_adapter_enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub agy_adapter_enabled: bool,
    /// Absent selects current and future discoveries; an explicit [] selects none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_adapter_models: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opencode_adapter_models: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agy_adapter_models: Option<Vec<String>>,
    /// Whether a run whose model reply hits the output limit keeps writing
    /// inside the same run instead of ending `incomplete`.
    ///
    /// This is the only path that spends tokens the user did not ask for one
    /// request at a time — a continued run issues up to two extra billed
    /// requests — so it is switchable. Absent means enabled; set
    /// `"outputContinuation": false` to make a truncated reply end exactly as it
    /// did before the feature existed (the `incomplete` / `[OUTPUT_LIMIT]`
    /// semantics, with the desktop/mobile "继续" button).
    #[serde(
        default = "default_output_continuation",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_continuation: Option<bool>,
    #[serde(
        default = "default_permission_level",
        skip_serializing_if = "String::is_empty"
    )]
    pub default_permission_level: String,
    /// User-chosen global default model (`provider/id`), set by the onboarding
    /// model-picker via the `set_default_model` RPC. Empty (the default) means
    /// "no explicit choice" — `models::get_default_model_with` then falls back to
    /// its built-in resolution. Read fresh from disk on each resolution so a
    /// change takes effect without restarting the agent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_model: String,
    /// Computer Use (screen + mouse/keyboard). Absent = disabled; when absent
    /// the settings document is serialized without this key, keeping the
    /// feature invisible to every off-path consumer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_use: Option<ComputerUseSettings>,
}

// ─── Defaults ──────────────────────────────────────────────────────────────

/// Absent `outputContinuation` means enabled: continuing a cut reply is what
/// most users want, and they paid for the tokens either way. The switch exists
/// so it can be turned off deliberately, not so it starts off.
fn default_output_continuation() -> Option<bool> {
    Some(true)
}

/// Default permission level for new installs: "all" (unrestricted) is the
/// deliberate product default — matches rpc::session::DEFAULT_PERMISSION_LEVEL.
/// Stricter levels ("workspace") are opt-in by editing settings.json.
fn default_permission_level() -> String {
    "all".to_string()
}
fn default_true() -> Option<bool> {
    Some(true)
}
fn default_compaction() -> Option<Box<CompactionSettings>> {
    Some(Box::new(CompactionSettings {
        enabled: Some(true),
        reserve_tokens: 16384,
        keep_recent_tokens: 20000,
    }))
}
fn default_retry() -> Option<Box<RetrySettings>> {
    Some(Box::new(RetrySettings {
        enabled: Some(true),
        max_retries: 3,
        base_delay_ms: 2000,
        provider: None,
    }))
}

// ─── Convenience accessors ─────────────────────────────────────────────────

impl Settings {
    pub fn compaction_enabled(&self) -> bool {
        self.compaction
            .as_ref()
            .and_then(|c| c.enabled)
            .unwrap_or(true)
    }
    pub fn compaction_reserve_tokens(&self) -> i32 {
        self.compaction
            .as_ref()
            .map(|c| c.reserve_tokens)
            .unwrap_or(16384)
    }
    pub fn compaction_keep_recent_tokens(&self) -> i32 {
        self.compaction
            .as_ref()
            .map(|c| c.keep_recent_tokens)
            .unwrap_or(20000)
    }
    pub fn retry_enabled(&self) -> bool {
        self.retry.as_ref().and_then(|r| r.enabled).unwrap_or(true)
    }
    /// Computer Use is opt-in: absent/false both mean disabled.
    pub fn computer_use_enabled(&self) -> bool {
        self.computer_use.as_ref().is_some_and(|c| c.enabled)
    }
    /// Whether a reply cut off by the output limit is continued inside the run.
    /// Absent means enabled (see [`default_output_continuation`]).
    pub fn output_continuation_enabled(&self) -> bool {
        self.output_continuation.unwrap_or(true)
    }
    /// Retry budget per request. Mirrors the serde default so a caller that
    /// needs the *effective* value never has to restate the number.
    pub fn retry_max_retries(&self) -> i32 {
        self.retry.as_ref().map_or(3, |r| r.max_retries)
    }
    /// Base backoff delay in milliseconds, effective value.
    pub fn retry_base_delay_ms(&self) -> i32 {
        self.retry.as_ref().map_or(2000, |r| r.base_delay_ms)
    }
    /// Provider-level maximum retry delay, when configured.
    pub fn provider_max_retry_delay_ms(&self) -> Option<i32> {
        self.retry
            .as_ref()
            .and_then(|r| r.provider.as_ref())
            .and_then(|p| p.max_retry_delay_ms)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self).context("serialize settings")?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).context("create settings dir")?;
        }
        fs::write(path, json).context("write settings")?;
        Ok(())
    }
}

// ─── Load ──────────────────────────────────────────────────────────────────

/// LoadSettings reads a settings file, returns defaults if not found.
pub fn load_settings(path: &Path) -> Result<Settings> {
    if !path.exists() {
        return Ok(Settings::default());
    }
    let data = fs::read_to_string(path).context("read settings file")?;
    let settings: Settings = serde_json::from_str(&data).context("parse settings")?;
    Ok(settings)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            compaction: default_compaction(),
            retry: default_retry(),
            max_turns: 0,
            codex_adapter_enabled: false,
            opencode_adapter_enabled: false,
            agy_adapter_enabled: false,
            codex_adapter_models: None,
            opencode_adapter_models: None,
            agy_adapter_models: None,
            default_permission_level: default_permission_level(),
            default_model: String::new(),
            output_continuation: default_output_continuation(),
            computer_use: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // ─── Defaults ───────────────────────────────────────────────────────────

    #[test]
    fn default_settings_values() {
        let s = Settings::default();
        assert_eq!(s.max_turns, 0);
        assert_eq!(s.default_permission_level, "all");
        assert!(!s.computer_use_enabled());
    }

    #[test]
    fn computer_use_setting_is_opt_in_and_round_trips() {
        let s = Settings {
            computer_use: Some(ComputerUseSettings { enabled: true }),
            ..Default::default()
        };
        let saved = serde_json::to_string(&s).unwrap();
        let parsed: Settings = serde_json::from_str(&saved).unwrap();
        assert!(parsed.computer_use_enabled());

        let mut explicit_off: Settings =
            serde_json::from_str(r#"{"computerUse":{"enabled":false}}"#).unwrap();
        assert!(!explicit_off.computer_use_enabled());
        explicit_off.computer_use = None;
        let cleared = serde_json::to_string(&explicit_off).unwrap();
        assert!(!cleared.contains("computerUse"));
    }

    #[test]
    fn default_compaction_values() {
        let s = Settings::default();
        assert!(s.compaction_enabled());
        assert_eq!(s.compaction_reserve_tokens(), 16384);
        assert_eq!(s.compaction_keep_recent_tokens(), 20000);
    }

    #[test]
    fn default_retry_values() {
        let s = Settings::default();
        assert!(s.retry_enabled());
        let retry = s.retry.unwrap();
        assert_eq!(retry.max_retries, 3);
        assert_eq!(retry.base_delay_ms, 2000);
        assert!(retry.provider.is_none());
    }

    // ─── CompactionSettings ─────────────────────────────────────────────────

    #[test]
    fn compaction_settings_defaults() {
        let c = CompactionSettings {
            enabled: Some(true),
            reserve_tokens: default_compaction_reserve_tokens(),
            keep_recent_tokens: default_compaction_keep_recent_tokens(),
        };
        assert_eq!(c.reserve_tokens, 16384);
        assert_eq!(c.keep_recent_tokens, 20000);
        assert_eq!(c.enabled, Some(true));
    }

    #[test]
    fn compaction_disabled_explicitly() {
        let s = Settings {
            compaction: Some(Box::new(CompactionSettings {
                enabled: Some(false),
                reserve_tokens: 16384,
                keep_recent_tokens: 20000,
            })),
            ..Default::default()
        };
        assert!(!s.compaction_enabled());
    }

    #[test]
    fn compaction_none_falls_back_to_defaults() {
        let s = Settings {
            compaction: None,
            ..Default::default()
        };
        assert!(s.compaction_enabled());
        assert_eq!(s.compaction_reserve_tokens(), 16384);
    }

    // ─── RetrySettings ──────────────────────────────────────────────────────

    #[test]
    fn retry_settings_defaults() {
        let r = RetrySettings {
            enabled: Some(true),
            max_retries: default_max_retries(),
            base_delay_ms: default_base_delay_ms(),
            provider: None,
        };
        assert_eq!(r.max_retries, 3);
        assert_eq!(r.base_delay_ms, 2000);
    }

    #[test]
    fn retry_disabled() {
        let s = Settings {
            retry: Some(Box::new(RetrySettings {
                enabled: Some(false),
                max_retries: 3,
                base_delay_ms: 2000,
                provider: None,
            })),
            ..Default::default()
        };
        assert!(!s.retry_enabled());
    }

    #[test]
    fn retry_none_falls_back_to_enabled() {
        let s = Settings {
            retry: None,
            ..Default::default()
        };
        assert!(s.retry_enabled());
    }

    /// The output-continuation switch is the only gate on the one path that
    /// spends tokens the user did not request one at a time, so both its
    /// default and its JSON spelling are pinned here.
    #[test]
    fn output_continuation_defaults_on_and_is_switchable() {
        // Absent setting (every existing install) must continue, not silently
        // fall back to the pre-feature behaviour.
        assert!(Settings::default().output_continuation_enabled());
        assert!(Settings {
            output_continuation: None,
            ..Default::default()
        }
        .output_continuation_enabled());

        // The documented on-disk spelling is camelCase, like its siblings.
        let off: Settings = serde_json::from_str(r#"{"outputContinuation": false}"#).unwrap();
        assert!(!off.output_continuation_enabled());
        let on: Settings = serde_json::from_str(r#"{"outputContinuation": true}"#).unwrap();
        assert!(on.output_continuation_enabled());

        // An explicit value round-trips instead of being dropped as a default.
        let explicit = Settings {
            output_continuation: Some(false),
            ..Default::default()
        };
        let json = serde_json::to_string(&explicit).unwrap();
        assert!(
            json.contains(r#""outputContinuation":false"#),
            "got: {json}"
        );
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert!(!restored.output_continuation_enabled());
    }

    /// The three effective-value accessors are what a caller reads when it
    /// must not restate the serde defaults: absent `retry` must report the
    /// documented budget (3 retries, 2 s base) and no provider ceiling, and a
    /// configured block must report its own numbers unchanged.
    #[test]
    fn effective_retry_values_follow_the_configured_block() {
        let absent = Settings {
            retry: None,
            ..Default::default()
        };
        assert_eq!(absent.retry_max_retries(), 3);
        assert_eq!(absent.retry_base_delay_ms(), 2000);
        assert_eq!(absent.provider_max_retry_delay_ms(), None);

        let configured = Settings {
            retry: Some(Box::new(RetrySettings {
                enabled: Some(true),
                max_retries: 7,
                base_delay_ms: 250,
                provider: Some(Box::new(ProviderRetrySettings {
                    timeout_ms: Some(5000),
                    max_retries: Some(5),
                    max_retry_delay_ms: Some(30_000),
                })),
            })),
            ..Default::default()
        };
        assert_eq!(configured.retry_max_retries(), 7);
        assert_eq!(configured.retry_base_delay_ms(), 250);
        assert_eq!(configured.provider_max_retry_delay_ms(), Some(30_000));
    }

    #[test]
    fn provider_retry_settings() {
        let p = ProviderRetrySettings {
            timeout_ms: Some(5000),
            max_retries: Some(5),
            max_retry_delay_ms: Some(30000),
        };
        assert_eq!(p.timeout_ms, Some(5000));
        assert_eq!(p.max_retries, Some(5));
    }

    // ─── JSON serialization ────────────────────────────────────────────────

    #[test]
    fn serialize_default_skips_defaults() {
        let s = Settings::default();
        let json = serde_json::to_string(&s).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(parsed.get("hypotheticalMode").is_none());
        assert!(parsed.get("followUpMode").is_none());
    }

    #[test]
    fn deserialize_minimal_json() {
        let json = r#"{}"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.max_turns, 0);
        assert!(s.compaction.is_some());
        assert!(s.retry.is_some());
    }

    #[test]
    fn deserialize_full_json() {
        let json = r#"{
            "hypotheticalMode": "parallel",
            "followUpMode": "queue",
            "maxTurns": 10,
            "defaultPermissionLevel": "workspace",
            "compaction": {"enabled": false, "reserveTokens": 8192, "keepRecentTokens": 10000},
            "retry": {"enabled": false, "maxRetries": 5, "baseDelayMs": 1000}
        }"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.max_turns, 10);
        assert_eq!(s.default_permission_level, "workspace");
        assert!(!s.compaction_enabled());
        assert!(!s.retry_enabled());
    }

    #[test]
    fn roundtrip_preserves_custom_values() {
        let original = Settings {
            max_turns: 42,
            default_permission_level: "workspace".to_string(),
            ..Default::default()
        };
        let json = serde_json::to_string(&original).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.max_turns, 42);
        assert_eq!(restored.default_permission_level, "workspace");
    }

    // ─── File I/O ───────────────────────────────────────────────────────────

    #[test]
    fn load_settings_missing_file_returns_defaults() {
        let path = std::path::Path::new("/tmp/nonexistent_settings_test.json");
        let s = load_settings(path).unwrap();
        assert!(s.compaction_enabled());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join("future_config_test");
        let path = dir.join("settings.json");

        let original = Settings {
            max_turns: 99,
            ..Default::default()
        };
        original.save(&path).unwrap();

        let loaded = load_settings(&path).unwrap();
        assert_eq!(loaded.max_turns, 99);

        // Cleanup
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_settings_invalid_json_errors() {
        let dir = std::env::temp_dir().join("future_config_bad_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut f = std::fs::File::create(&path).unwrap();
        write!(f, "not valid json").unwrap();
        drop(f);

        assert!(load_settings(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serde_default_fns_produce_documented_values() {
        assert_eq!(default_max_retry_delay_ms(), Some(60000));
        assert_eq!(default_true(), Some(true));
    }

    #[test]
    fn empty_objects_pick_up_serde_defaults() {
        // Deserializing empty objects exercises every serde(default) fn.
        let p: ProviderRetrySettings = serde_json::from_str("{}").unwrap();
        assert_eq!(p.max_retry_delay_ms, Some(60000));
        let c: CompactionSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(c.enabled, Some(true));
    }

    #[test]
    fn save_to_parentless_path_attempts_write_directly() {
        // A path with no parent component skips create_dir_all and goes
        // straight to fs::write (which fails for the empty path).
        let s = Settings::default();
        assert!(s.save(Path::new("")).is_err());
    }
}
