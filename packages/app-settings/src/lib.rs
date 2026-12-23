//! The desktop app's local settings document.
//!
//! These preferences live in the `app_settings` table of
//! `~/.future/app/app.db`, which the Tauri desktop app owns. This crate is the
//! single source of truth for them so that both writers — the desktop backend
//! (`desktop/src-tauri/src/store/app_settings.rs`) and
//! `future desktop settings` in the CLI — agree on the keys, their defaults,
//! their validation and the database location. Adding a key here is what makes
//! it reachable from both.
//!
//! Nothing here is the *agent's* configuration: models, providers, auth and the
//! global agent settings document are separate files under `~/.future/agent/`
//! and stay owned by the agent and `future config`.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Desktop-app preferences, as the Tauri command layer serializes them
/// (camelCase).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// Approval tier: `"off"` (fully open, default), `"manual"` (ask), or
    /// `"sandbox"` (the available OS sandbox wraps shell commands; tools ask).
    pub approval_tier: String,
    /// Model identifiers (`provider/id`) hidden from the model picker. An
    /// explicit "off" beats every "on" below, including a platform-recommended
    /// model and a model the user had enabled.
    pub hidden_models: Vec<String>,
    /// Platform models (`provider/id`) the user explicitly enabled beyond the
    /// recommended set. The picker shows a platform model when it is
    /// recommended **or** listed here, and never when it is in
    /// `hidden_models`. User-configured (non-Future) models ignore this list:
    /// they are visible unless the user turned them off.
    pub enabled_models: Vec<String>,
    /// The one-time composer hint telling a new account that a default model
    /// is already selected and where model settings live. Shown once per
    /// account; never to an anonymous user.
    pub model_picker_guide_seen: bool,
    /// The one-time notice explaining that non-recommended platform models are
    /// hidden from the picker rather than withdrawn. Shown once per account
    /// after an upgrade that actually hid models the user could see before.
    pub model_picker_notice_seen: bool,
    /// Silently upgrade installed skills to their latest catalogue version on
    /// app open (and immediately when toggled on). On by default.
    pub auto_upgrade_skills: bool,
    /// Whether the remote desktop is on: the desktop's own switch stores its
    /// state here, so the machine serves its paired devices again after a
    /// restart. On by default — an empty machine is "on and empty" and mints
    /// no invitation, so being on costs nothing until a device is added.
    pub auto_connect_remote: bool,
    /// The user closed the skill-onboarding banner on the new-conversation
    /// screen. Off by default (the banner shows until dismissed).
    pub skill_guide_dismissed: bool,
    /// The user acknowledged the Skills nav-entry intro bubble (去看看 /
    /// 知道了 / click-outside). Off by default; once set, the bubble and its
    /// blue dot never show again (until app data is wiped).
    pub skill_intro_dismissed: bool,
    /// The first-archive guide was shown (the pulse on the archive button plus
    /// its coachmark bubble). Off by default; once set, archiving never
    /// re-teaches the destination.
    pub archive_guide_seen: bool,
    /// Clear Shell output and replay when a conversation is archived. On by default.
    pub archive_run_log_cleanup: bool,
    /// The one-time explanation of destructive archive cleanup was acknowledged.
    pub archive_run_log_notice_seen: bool,
    /// Automatically archive idle conversation trees. Off by default.
    pub auto_archive_enabled: bool,
    /// Minimum meaningful-activity idle time before automatic archiving.
    pub auto_archive_idle_days: u32,
    /// Play a completion bell + request window attention when an agent run
    /// finishes. On by default.
    pub bell_on_complete: bool,
    /// Generate and save a title after the first successful answer, without compaction.
    /// On by default; later turns never trigger this preference.
    pub auto_title_first_turn: bool,
    /// UI language mirrored for title generation when the webview is suspended.
    pub title_language: String,
    /// Whether the community-edition UI is active. Commercial by default: a
    /// fresh store and legacy rows written before the commercial-by-default
    /// edition model read as false; true only when explicitly chosen in the
    /// current model (for example a test build's switch).
    pub community_edition: bool,
    /// Recommend at most one uninstalled skill when the user sends a message
    /// (PRD v1.6 §3). **Off by default**, per the integration plan's rule 1; the
    /// user opts in from Settings.
    pub skill_recommend: bool,
    /// Draw `futureos-choice` cards — the single/multi-pick card a reply can
    /// close with — and teach the model the fence in the system prompt.
    /// **Off by default**: while off, a reply's fence draws nothing at all (not
    /// even the raw code block) and the prompt section that tells the model the
    /// fence exists is left out, so nothing produces one either.
    pub choice_cards: bool,
    /// **Reserved — the agent has no implementation behind it.** In
    /// `9c83f6115` the agent stopped continuing an interrupted run on its own
    /// (restart auto-resume and the recovery fence it needed were removed), so
    /// nothing reads this switch and the desktop no longer shows or writes it.
    /// The field and its stored key stay so existing `app.db` rows and older
    /// clients keep reading back the same document. Do not give it a UI or a
    /// writer again without a new agent-side implementation.
    pub auto_resume_interrupted: bool,
    /// Local apps: the rail entry, the `future-app` skill and the shared app
    /// service. **On by default** — a fresh install opens with apps enabled,
    /// installing the skill and starter apps. Turning it off hides the entry,
    /// stops the shared service and removes the skill from the agent's skill
    /// directory (so the agent stops offering to create apps).
    pub apps_enabled: bool,
    /// Send privacy-minimal usage statistics and crash reports while signed in
    /// to Future OS CN. **On by default**; the Settings toggle opts out.
    pub telemetry_enabled: bool,
}

/// A partial update: only `Some` fields are written.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAppSettingsInput {
    pub approval_tier: Option<String>,
    pub hidden_models: Option<Vec<String>>,
    pub enabled_models: Option<Vec<String>>,
    pub model_picker_guide_seen: Option<bool>,
    pub model_picker_notice_seen: Option<bool>,
    pub auto_upgrade_skills: Option<bool>,
    pub auto_connect_remote: Option<bool>,
    pub skill_guide_dismissed: Option<bool>,
    pub skill_intro_dismissed: Option<bool>,
    pub archive_guide_seen: Option<bool>,
    pub archive_run_log_cleanup: Option<bool>,
    pub archive_run_log_notice_seen: Option<bool>,
    pub auto_archive_enabled: Option<bool>,
    pub auto_archive_idle_days: Option<u32>,
    pub bell_on_complete: Option<bool>,
    #[serde(alias = "autoCompactFirstTurn")]
    pub auto_title_first_turn: Option<bool>,
    pub title_language: Option<String>,
    pub community_edition: Option<bool>,
    pub skill_recommend: Option<bool>,
    pub choice_cards: Option<bool>,
    #[serde(alias = "panelsEnabled")]
    pub apps_enabled: Option<bool>,
    pub telemetry_enabled: Option<bool>,
}

pub const KEY_APPROVAL_TIER: &str = "approval_tier";
pub const KEY_HIDDEN_MODELS: &str = "hidden_models";
pub const KEY_ENABLED_MODELS: &str = "enabled_models";
pub const KEY_MODEL_PICKER_GUIDE_SEEN: &str = "model_picker_guide_seen";
pub const KEY_MODEL_PICKER_NOTICE_SEEN: &str = "model_picker_notice_seen";
pub const KEY_AUTO_UPGRADE_SKILLS: &str = "auto_upgrade_skills";
pub const KEY_AUTO_CONNECT_REMOTE: &str = "auto_connect_remote";
pub const KEY_SKILL_GUIDE_DISMISSED: &str = "skill_guide_dismissed";
pub const KEY_SKILL_INTRO_DISMISSED: &str = "skill_intro_dismissed";
pub const KEY_ARCHIVE_GUIDE_SEEN: &str = "archive_guide_seen";
pub const KEY_ARCHIVE_RUN_LOG_CLEANUP: &str = "archive_run_log_cleanup";
pub const KEY_ARCHIVE_RUN_LOG_NOTICE_SEEN: &str = "archive_run_log_notice_seen";
pub const KEY_AUTO_ARCHIVE_ENABLED: &str = "auto_archive_enabled";
pub const KEY_AUTO_ARCHIVE_IDLE_DAYS: &str = "auto_archive_idle_days";
pub const KEY_BELL_ON_COMPLETE: &str = "bell_on_complete";
// Retain the original stored key so existing opt-ins survive the behavior fix.
// This preference now generates titles only; it never requests compaction.
pub const KEY_AUTO_TITLE_FIRST_TURN: &str = "auto_compact_first_turn";
pub const KEY_TITLE_LANGUAGE: &str = "title_language";
/// Stored edition flag; only honored together with
/// `community_edition_explicit`.
pub const KEY_COMMUNITY_EDITION: &str = "community_edition";
/// Marks that `community_edition` was chosen in the commercial-by-default
/// edition model. Legacy rows from older releases lack it and read as
/// commercial.
pub const KEY_COMMUNITY_EDITION_EXPLICIT: &str = "community_edition_explicit";
pub const KEY_SKILL_RECOMMEND: &str = "skill_recommend";
pub const KEY_CHOICE_CARDS: &str = "choice_cards";
/// Reserved, read-only: the agent has no auto-resume implementation behind it
/// (removed in `9c83f6115`). Kept so an existing row still reads and no writer
/// is left that would store a value nothing consumes.
pub const KEY_AUTO_RESUME_INTERRUPTED: &str = "auto_resume_interrupted";
pub const KEY_APPS_ENABLED: &str = "apps_enabled";
/// The stored key before panels were renamed to apps; rows written then are
/// still read (and re-written as `apps_enabled` on the next toggle).
pub const LEGACY_KEY_APPS_ENABLED: &str = "panels_enabled";
pub const KEY_DEVICE_ID: &str = "device_id";
pub const KEY_TELEMETRY_ENABLED: &str = "telemetry_enabled";

/// Errors from reading, validating or writing the settings document.
#[derive(Debug)]
pub enum Error {
    Database(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    /// A key this crate does not know, or a value it cannot accept. The message
    /// is written for a user.
    Invalid(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Database(error) => write!(formatter, "{error}"),
            Error::Json(error) => write!(formatter, "{error}"),
            Error::Io(error) => write!(formatter, "{error}"),
            Error::Invalid(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Database(error) => Some(error),
            Error::Json(error) => Some(error),
            Error::Io(error) => Some(error),
            Error::Invalid(_) => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Error::Database(error)
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Json(error)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

/// How a settable key's text form is parsed by `future desktop settings set`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueKind {
    Bool,
    /// `off` | `manual` | `sandbox` | `auto`.
    Tier,
    /// `en` | `zh`.
    Language,
    /// A JSON array of model ids, or a comma-separated list.
    Models,
    /// An unsigned integer, validated further by the owning setting.
    Number,
}

impl ValueKind {
    /// A short description of the accepted values, for help output.
    pub fn accepted(self) -> &'static str {
        match self {
            ValueKind::Bool => "true|false",
            ValueKind::Tier => "off|manual|sandbox|auto",
            ValueKind::Language => "en|zh",
            ValueKind::Models => "JSON array or comma-separated model ids",
            ValueKind::Number => "1|30|365",
        }
    }

    fn parse(self, raw: &str) -> Result<serde_json::Value, String> {
        match self {
            ValueKind::Bool => parse_bool(raw).map(|value| serde_json::json!(value)),
            ValueKind::Tier => {
                if !matches!(raw, "off" | "manual" | "sandbox" | "auto") {
                    return Err(format!(
                        "approvalTier must be one of off, manual, sandbox, auto, got {raw:?}"
                    ));
                }
                Ok(serde_json::json!(raw))
            }
            ValueKind::Language => {
                if !matches!(raw, "en" | "zh") {
                    return Err(format!("titleLanguage must be en or zh, got {raw:?}"));
                }
                Ok(serde_json::json!(raw))
            }
            ValueKind::Models => parse_models(raw).map(|models| serde_json::json!(models)),
            ValueKind::Number => raw
                .parse::<u32>()
                .map(|value| serde_json::json!(value))
                .map_err(|_| format!("expected a non-negative integer, got {raw:?}")),
        }
    }
}

/// Every user-settable key, in the order `get` prints them. `key` is the
/// camelCase spelling the desktop API uses; `stored` is the row name in
/// `app_settings`.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    pub key: &'static str,
    pub stored: &'static str,
    pub kind: ValueKind,
    pub help: &'static str,
}

pub const SETTINGS: &[Setting] = &[
    Setting {
        key: "approvalTier",
        stored: KEY_APPROVAL_TIER,
        kind: ValueKind::Tier,
        help: "Approval tier for file access and shell commands",
    },
    Setting {
        key: "hiddenModels",
        stored: KEY_HIDDEN_MODELS,
        kind: ValueKind::Models,
        help: "Model ids hidden from the model picker",
    },
    Setting {
        key: "enabledModels",
        stored: KEY_ENABLED_MODELS,
        kind: ValueKind::Models,
        help: "Platform model ids the user enabled beyond the recommended set",
    },
    Setting {
        key: "modelPickerGuideSeen",
        stored: KEY_MODEL_PICKER_GUIDE_SEEN,
        kind: ValueKind::Bool,
        help: "New-account model-picker hint acknowledged",
    },
    Setting {
        key: "modelPickerNoticeSeen",
        stored: KEY_MODEL_PICKER_NOTICE_SEEN,
        kind: ValueKind::Bool,
        help: "Hidden-platform-models upgrade notice acknowledged",
    },
    Setting {
        key: "autoUpgradeSkills",
        stored: KEY_AUTO_UPGRADE_SKILLS,
        kind: ValueKind::Bool,
        help: "Upgrade installed skills on app open",
    },
    Setting {
        key: "autoConnectRemote",
        stored: KEY_AUTO_CONNECT_REMOTE,
        kind: ValueKind::Bool,
        help: "Keep the remote desktop on after a restart",
    },
    Setting {
        key: "skillGuideDismissed",
        stored: KEY_SKILL_GUIDE_DISMISSED,
        kind: ValueKind::Bool,
        help: "Skills onboarding banner dismissed",
    },
    Setting {
        key: "skillIntroDismissed",
        stored: KEY_SKILL_INTRO_DISMISSED,
        kind: ValueKind::Bool,
        help: "Skills nav-entry intro bubble acknowledged",
    },
    Setting {
        key: "archiveGuideSeen",
        stored: KEY_ARCHIVE_GUIDE_SEEN,
        kind: ValueKind::Bool,
        help: "First-archive guide shown",
    },
    Setting {
        key: "archiveRunLogCleanup",
        stored: KEY_ARCHIVE_RUN_LOG_CLEANUP,
        kind: ValueKind::Bool,
        help: "Clear Shell output and replay when archiving a conversation",
    },
    Setting {
        key: "archiveRunLogNoticeSeen",
        stored: KEY_ARCHIVE_RUN_LOG_NOTICE_SEEN,
        kind: ValueKind::Bool,
        help: "Archive run-log cleanup notice acknowledged",
    },
    Setting {
        key: "autoArchiveEnabled",
        stored: KEY_AUTO_ARCHIVE_ENABLED,
        kind: ValueKind::Bool,
        help: "Automatically archive idle conversation trees",
    },
    Setting {
        key: "autoArchiveIdleDays",
        stored: KEY_AUTO_ARCHIVE_IDLE_DAYS,
        kind: ValueKind::Number,
        help: "Idle days before automatic archiving (1-365)",
    },
    Setting {
        key: "bellOnComplete",
        stored: KEY_BELL_ON_COMPLETE,
        kind: ValueKind::Bool,
        help: "Bell and window attention when a run finishes",
    },
    Setting {
        key: "autoTitleFirstTurn",
        stored: KEY_AUTO_TITLE_FIRST_TURN,
        kind: ValueKind::Bool,
        help: "Generate a title after the first answer",
    },
    Setting {
        key: "titleLanguage",
        stored: KEY_TITLE_LANGUAGE,
        kind: ValueKind::Language,
        help: "Language used for generated titles",
    },
    Setting {
        key: "communityEdition",
        stored: KEY_COMMUNITY_EDITION,
        kind: ValueKind::Bool,
        help: "Use the community-edition UI",
    },
    Setting {
        key: "skillRecommend",
        stored: KEY_SKILL_RECOMMEND,
        kind: ValueKind::Bool,
        help: "Recommend one uninstalled skill per conversation",
    },
    Setting {
        key: "choiceCards",
        stored: KEY_CHOICE_CARDS,
        kind: ValueKind::Bool,
        help: "Draw choice cards and teach the model the fence",
    },
    Setting {
        key: "appsEnabled",
        stored: KEY_APPS_ENABLED,
        kind: ValueKind::Bool,
        help: "Enable local apps, the future-app skill and the starter apps",
    },
    Setting {
        key: "telemetryEnabled",
        stored: KEY_TELEMETRY_ENABLED,
        kind: ValueKind::Bool,
        help: "Send privacy-minimal usage statistics and crash reports",
    },
];

/// The `Setting` for a key, or `None` when this crate does not know it.
pub fn setting(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|setting| setting.key == key)
}

/// The error shown for a key that is not settable.
pub fn unknown_key(key: &str) -> String {
    let keys: Vec<&str> = SETTINGS.iter().map(|setting| setting.key).collect();
    format!("unknown setting: {key}\nsettable keys: {}", keys.join(", "))
}

/// `~/.future/app/` — the directory the desktop app owns. Resolves the home
/// directory the same way the desktop backend does: a valid absolute
/// `FUTURE_HOME` overrides the root; otherwise `HOME` precedes `USERPROFILE`.
/// Empty and relative values are ignored.
pub fn app_dir() -> Result<PathBuf, Error> {
    // Match the Agent/client override contract: only a nonempty absolute root.
    // The default path and the existing database format remain unchanged.
    if let Some(root) = std::env::var_os("FUTURE_HOME")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty() && path.is_absolute())
    {
        return Ok(root.join("app"));
    }
    let home = [
        std::env::var("HOME").ok(),
        std::env::var("USERPROFILE").ok(),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_empty() && std::path::Path::new(value).is_absolute())
    .ok_or_else(|| Error::Invalid("HOME/USERPROFILE environment variable is not set.".into()))?;
    Ok(PathBuf::from(home).join(".future").join("app"))
}

/// `~/.future/app/app.db`.
pub fn app_db_path() -> Result<PathBuf, Error> {
    Ok(app_dir()?.join("app.db"))
}

/// On-disk Desktop contract. Shared writers must reject future/foreign files.
pub const APP_DB_APPLICATION_ID: i64 = 0x46554150;
pub const APP_DB_SCHEMA_VERSION: i64 = 10;

pub fn validate_database_header(conn: &Connection) -> Result<(), Error> {
    let application: i64 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if application != 0 && application != APP_DB_APPLICATION_ID {
        return Err(Error::Invalid(
            "Database belongs to a different application; refusing to write.".into(),
        ));
    }
    if !(0..=APP_DB_SCHEMA_VERSION).contains(&version) || (application == 0 && version != 0) {
        return Err(Error::Invalid(format!("Unsupported Desktop database schema version {version}; use a matching or newer application. No downgrade was attempted.")));
    }
    Ok(())
}

/// Create the `app_settings` table if it does not exist. Cheap and idempotent,
/// so a first write from the CLI does not require the desktop app to have run.
pub fn ensure_table(conn: &Connection) -> Result<(), Error> {
    validate_database_header(conn)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_settings (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL,
             updated_at INTEGER NOT NULL
         )",
    )?;
    Ok(())
}

fn open_at(path: &std::path::Path) -> Result<Connection, Error> {
    if let Some(home) = path.parent().and_then(std::path::Path::parent) {
        match std::fs::symlink_metadata(home.join(".restore-incomplete.json")) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return Err(Error::Invalid("A FutureOS data restore is incomplete; run `future data resume` or `future data rollback` before writing settings or workspaces.".into())),
        }
    }
    let conn = Connection::open(path)?;
    validate_database_header(&conn)?;
    // The desktop app may hold a write lock; wait rather than failing.
    conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
    Ok(conn)
}

/// Open `~/.future/app/app.db` for reading. Returns `None` when the desktop app
/// has never run, so a reader reports defaults instead of creating a database.
pub fn connect_existing() -> Result<Option<Connection>, Error> {
    let path = app_db_path()?;
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(open_at(&path)?))
}

/// Open `~/.future/app/app.db` for writing, creating the directory, the file and
/// the `app_settings` table when they do not exist yet.
pub fn connect() -> Result<Connection, Error> {
    let path = app_db_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = open_at(&path)?;
    ensure_table(&conn)?;
    Ok(conn)
}

/// Read one raw row value.
pub fn read_value(conn: &Connection, key: &str) -> Result<Option<String>, Error> {
    conn.query_row(
        "SELECT value FROM app_settings WHERE key = ?1",
        params![key],
        |row| row.get(0),
    )
    .optional()
    .map_err(Error::from)
}

fn community_edition_is_explicit(conn: &Connection) -> Result<bool, Error> {
    Ok(read_value(conn, KEY_COMMUNITY_EDITION_EXPLICIT)?.as_deref() == Some("true"))
}

/// The effective community-edition choice: commercial (`false`) unless the
/// current edition model explicitly recorded community. Legacy `true` rows from
/// older releases (no explicit-choice marker) read as commercial.
pub fn read_community_edition(conn: &Connection) -> Result<bool, Error> {
    if !community_edition_is_explicit(conn)? {
        return Ok(false);
    }
    Ok(read_value(conn, KEY_COMMUNITY_EDITION)?
        .map(|value| value.trim() == "true")
        .unwrap_or(false))
}

/// One-time convergence to the commercial-by-default edition model. A store
/// without the explicit-choice marker still holds a legacy value (community by
/// default in older releases), so it is reset to commercial and marked. Once
/// marked, later explicit choices (for example a test build's switch) survive.
/// Returns whether the store was converged.
pub fn migrate_community_edition(conn: &Connection, now: i64) -> Result<bool, Error> {
    if community_edition_is_explicit(conn)? {
        return Ok(false);
    }
    write_value(conn, KEY_COMMUNITY_EDITION, "false", now)?;
    write_value(conn, KEY_COMMUNITY_EDITION_EXPLICIT, "true", now)?;
    Ok(true)
}

/// Upsert one settings row. `now` is a Unix-millis timestamp supplied by the
/// caller so this module stays clock-free and testable.
pub fn write_value(conn: &Connection, key: &str, value: &str, now: i64) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO app_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, value, now],
    )?;
    Ok(())
}

/// Clamp a tier string to the known set; anything unknown falls back to the
/// default `"off"`.
pub fn normalize_tier(value: &str) -> String {
    match value {
        "off" | "sandbox" | "manual" | "auto" => value.to_string(),
        _ => "off".to_string(),
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        defaults()
    }
}

/// The effective defaults, before anything has been written. A reader with no
/// database at all reports these instead of creating one.
pub fn defaults() -> AppSettings {
    AppSettings {
        approval_tier: "off".to_string(),
        hidden_models: Vec::new(),
        enabled_models: Vec::new(),
        model_picker_guide_seen: false,
        model_picker_notice_seen: false,
        auto_upgrade_skills: true,
        auto_connect_remote: true,
        skill_guide_dismissed: false,
        skill_intro_dismissed: false,
        archive_guide_seen: false,
        archive_run_log_cleanup: true,
        archive_run_log_notice_seen: false,
        auto_archive_enabled: false,
        auto_archive_idle_days: 30,
        bell_on_complete: true,
        auto_title_first_turn: true,
        title_language: "en".to_string(),
        community_edition: false,
        skill_recommend: false,
        choice_cards: true,
        auto_resume_interrupted: true,
        apps_enabled: true,
        telemetry_enabled: true,
    }
}

/// Whether the `app_settings` table exists. A reader uses this to tell "the app
/// has never stored settings" from "the store is unreadable": the former is the
/// documented defaults, the latter must be reported (see the desktop's
/// `remote_host` tests).
pub fn table_exists(conn: &Connection) -> Result<bool, Error> {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'app_settings'",
        [],
        |row| row.get::<_, i64>(0),
    )
    .map(|count| count > 0)
    .map_err(Error::from)
}

/// The effective settings: stored values, documented defaults elsewhere.
///
/// A table that is missing is an **error**, not defaults: the desktop app's
/// phone-facing handlers rely on a store fault being reported so a settings
/// screen never renders defaults as if they were saved values. A caller that
/// owns the "app has never written settings" case checks [`table_exists`]
/// first (the CLI does, with [`defaults`]).
pub fn read(conn: &Connection) -> Result<AppSettings, Error> {
    let approval_tier = read_value(conn, KEY_APPROVAL_TIER)?
        .map(|value| normalize_tier(&value))
        .unwrap_or_else(|| "off".to_string());
    let hidden_models = read_value(conn, KEY_HIDDEN_MODELS)?
        .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
        .unwrap_or_default();
    let enabled_models = read_value(conn, KEY_ENABLED_MODELS)?
        .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
        .unwrap_or_default();
    let model_picker_guide_seen = read_value(conn, KEY_MODEL_PICKER_GUIDE_SEEN)?
        .map(|value| value == "true")
        .unwrap_or(false); // Off by default — a new account sees the hint once.
    let model_picker_notice_seen = read_value(conn, KEY_MODEL_PICKER_NOTICE_SEEN)?
        .map(|value| value == "true")
        .unwrap_or(false); // Off by default — the upgrade notice shows once.
    let auto_upgrade_skills = read_value(conn, KEY_AUTO_UPGRADE_SKILLS)?
        .map(|value| value == "true")
        .unwrap_or(true); // On by default — keeps skills current without manual intervention.
    let auto_connect_remote = read_value(conn, KEY_AUTO_CONNECT_REMOTE)?
        .map(|value| value == "true")
        .unwrap_or(true); // On by default — the switch persists its own state, so "on" survives a restart.
    let skill_guide_dismissed = read_value(conn, KEY_SKILL_GUIDE_DISMISSED)?
        .map(|value| value == "true")
        .unwrap_or(false); // Off by default — the banner shows until dismissed.
    let skill_intro_dismissed = read_value(conn, KEY_SKILL_INTRO_DISMISSED)?
        .map(|value| value == "true")
        .unwrap_or(false); // Off by default — the bubble shows once until dismissed.
    let archive_guide_seen = read_value(conn, KEY_ARCHIVE_GUIDE_SEEN)?
        .map(|value| value == "true")
        .unwrap_or(false); // Off by default — the first archive teaches the destination.
    let archive_run_log_cleanup = read_value(conn, KEY_ARCHIVE_RUN_LOG_CLEANUP)?
        .map(|value| value == "true")
        .unwrap_or(true);
    let archive_run_log_notice_seen = read_value(conn, KEY_ARCHIVE_RUN_LOG_NOTICE_SEEN)?
        .map(|value| value == "true")
        .unwrap_or(false);
    let auto_archive_enabled = read_value(conn, KEY_AUTO_ARCHIVE_ENABLED)?
        .map(|value| value == "true")
        .unwrap_or(false);
    let auto_archive_idle_days = read_value(conn, KEY_AUTO_ARCHIVE_IDLE_DAYS)?
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|days| (1..=365).contains(days))
        .unwrap_or(30);
    let bell_on_complete = read_value(conn, KEY_BELL_ON_COMPLETE)?
        .map(|value| value == "true")
        .unwrap_or(true); // On by default — a finished run should get noticed.
    let auto_title_first_turn = read_value(conn, KEY_AUTO_TITLE_FIRST_TURN)?
        .map(|value| value == "true")
        .unwrap_or(true);
    let title_language = read_value(conn, KEY_TITLE_LANGUAGE)?
        .filter(|value| matches!(value.as_str(), "en" | "zh"))
        .unwrap_or_else(|| "en".to_string());
    let community_edition = read_community_edition(conn)?;
    let skill_recommend = read_value(conn, KEY_SKILL_RECOMMEND)?
        .map(|value| value == "true")
        .unwrap_or(false); // Off by default (PRD v1.6 §3, integration plan rule 1); the Settings toggle opts in.
    let choice_cards = read_value(conn, KEY_CHOICE_CARDS)?
        .map(|value| value == "true")
        .unwrap_or(true); // On by default since 2026-11-20: a reply may close with a card, and the prompt
                          // section that makes one possible is paired with the same value.
                          // Rows written while the switch shipped off keep their stored "false".
    let auto_resume_interrupted = read_value(conn, KEY_AUTO_RESUME_INTERRUPTED)?
        .map(|value| value == "true")
        .unwrap_or(true); // Reserved: read back for old rows only; nothing consumes it.
    let apps_enabled = read_value(conn, KEY_APPS_ENABLED)?
        .or(read_value(conn, LEGACY_KEY_APPS_ENABLED)?)
        .map(|value| value == "true")
        .unwrap_or(true); // On by default: a fresh install has the rail entry, app skill and starters.
                          // Rows written while the switch shipped off keep their stored "false".
    let telemetry_enabled = read_value(conn, KEY_TELEMETRY_ENABLED)?
        .map(|value| value == "true")
        .unwrap_or(true); // On by default; the Settings toggle opts out.
    Ok(AppSettings {
        approval_tier,
        hidden_models,
        enabled_models,
        model_picker_guide_seen,
        model_picker_notice_seen,
        auto_upgrade_skills,
        auto_connect_remote,
        skill_guide_dismissed,
        skill_intro_dismissed,
        archive_guide_seen,
        archive_run_log_cleanup,
        archive_run_log_notice_seen,
        auto_archive_enabled,
        auto_archive_idle_days,
        bell_on_complete,
        auto_title_first_turn,
        title_language,
        community_edition,
        skill_recommend,
        choice_cards,
        auto_resume_interrupted,
        apps_enabled,
        telemetry_enabled,
    })
}

/// Write the `Some` fields of `input` and return the effective settings.
/// Runs inside the caller's transaction when one is open, so a rejected value
/// (an unsupported title language) rolls the whole update back.
pub fn apply(
    conn: &Connection,
    input: &UpdateAppSettingsInput,
    now: i64,
) -> Result<AppSettings, Error> {
    if let Some(approval_tier) = &input.approval_tier {
        let tier = normalize_tier(approval_tier);
        write_value(conn, KEY_APPROVAL_TIER, &tier, now)?;
    }
    if let Some(hidden_models) = &input.hidden_models {
        let json = serde_json::to_string(hidden_models)?;
        write_value(conn, KEY_HIDDEN_MODELS, &json, now)?;
    }
    if let Some(enabled_models) = &input.enabled_models {
        let json = serde_json::to_string(enabled_models)?;
        write_value(conn, KEY_ENABLED_MODELS, &json, now)?;
    }
    if let Some(seen) = input.model_picker_guide_seen {
        write_value(conn, KEY_MODEL_PICKER_GUIDE_SEEN, bool_str(seen), now)?;
    }
    if let Some(seen) = input.model_picker_notice_seen {
        write_value(conn, KEY_MODEL_PICKER_NOTICE_SEEN, bool_str(seen), now)?;
    }
    if let Some(auto_upgrade_skills) = input.auto_upgrade_skills {
        write_value(
            conn,
            KEY_AUTO_UPGRADE_SKILLS,
            bool_str(auto_upgrade_skills),
            now,
        )?;
    }
    if let Some(auto_connect_remote) = input.auto_connect_remote {
        write_value(
            conn,
            KEY_AUTO_CONNECT_REMOTE,
            bool_str(auto_connect_remote),
            now,
        )?;
    }
    if let Some(skill_guide_dismissed) = input.skill_guide_dismissed {
        write_value(
            conn,
            KEY_SKILL_GUIDE_DISMISSED,
            bool_str(skill_guide_dismissed),
            now,
        )?;
    }
    if let Some(skill_intro_dismissed) = input.skill_intro_dismissed {
        write_value(
            conn,
            KEY_SKILL_INTRO_DISMISSED,
            bool_str(skill_intro_dismissed),
            now,
        )?;
    }
    if let Some(archive_guide_seen) = input.archive_guide_seen {
        write_value(
            conn,
            KEY_ARCHIVE_GUIDE_SEEN,
            bool_str(archive_guide_seen),
            now,
        )?;
    }
    if let Some(enabled) = input.archive_run_log_cleanup {
        write_value(conn, KEY_ARCHIVE_RUN_LOG_CLEANUP, bool_str(enabled), now)?;
    }
    if let Some(seen) = input.archive_run_log_notice_seen {
        write_value(conn, KEY_ARCHIVE_RUN_LOG_NOTICE_SEEN, bool_str(seen), now)?;
    }
    if let Some(enabled) = input.auto_archive_enabled {
        write_value(conn, KEY_AUTO_ARCHIVE_ENABLED, bool_str(enabled), now)?;
    }
    if let Some(days) = input.auto_archive_idle_days {
        if !(1..=365).contains(&days) {
            return Err(Error::Invalid(
                "Automatic archive idle days must be between 1 and 365".into(),
            ));
        }
        write_value(conn, KEY_AUTO_ARCHIVE_IDLE_DAYS, &days.to_string(), now)?;
    }
    if let Some(bell_on_complete) = input.bell_on_complete {
        write_value(conn, KEY_BELL_ON_COMPLETE, bool_str(bell_on_complete), now)?;
    }
    if let Some(auto_title_first_turn) = input.auto_title_first_turn {
        write_value(
            conn,
            KEY_AUTO_TITLE_FIRST_TURN,
            bool_str(auto_title_first_turn),
            now,
        )?;
    }
    if let Some(language) = &input.title_language {
        if !matches!(language.as_str(), "en" | "zh") {
            return Err(Error::Invalid("Unsupported title language".into()));
        }
        write_value(conn, KEY_TITLE_LANGUAGE, language, now)?;
    }
    if let Some(community_edition) = input.community_edition {
        write_value(
            conn,
            KEY_COMMUNITY_EDITION,
            bool_str(community_edition),
            now,
        )?;
        write_value(conn, KEY_COMMUNITY_EDITION_EXPLICIT, "true", now)?;
    }
    if let Some(skill_recommend) = input.skill_recommend {
        write_value(conn, KEY_SKILL_RECOMMEND, bool_str(skill_recommend), now)?;
    }
    if let Some(choice_cards) = input.choice_cards {
        write_value(conn, KEY_CHOICE_CARDS, bool_str(choice_cards), now)?;
    }
    if let Some(apps_enabled) = input.apps_enabled {
        write_value(conn, KEY_APPS_ENABLED, bool_str(apps_enabled), now)?;
    }
    if let Some(telemetry_enabled) = input.telemetry_enabled {
        write_value(
            conn,
            KEY_TELEMETRY_ENABLED,
            bool_str(telemetry_enabled),
            now,
        )?;
    }
    read(conn)
}

fn bool_str(value: bool) -> &'static str {
    if value {
        "true"
    } else {
        "false"
    }
}

/// Parse `<key> <raw>` into a one-field update, the way
/// `future desktop settings set` accepts it. Unknown keys and unparsable
/// values are rejected before anything is written.
pub fn update_from_text(key: &str, raw: &str) -> Result<UpdateAppSettingsInput, Error> {
    let setting = setting(key).ok_or_else(|| Error::Invalid(unknown_key(key)))?;
    let value = setting.kind.parse(raw).map_err(Error::Invalid)?;
    let patch = serde_json::json!({ setting.key: value });
    serde_json::from_value::<UpdateAppSettingsInput>(patch)
        .map_err(|error| Error::Invalid(format!("{key}: {error}")))
}

impl AppSettings {
    /// The serialized value of one settable key, or `None` for a key this crate
    /// does not expose.
    pub fn value(&self, key: &str) -> Option<serde_json::Value> {
        serde_json::to_value(self).ok()?.get(key).cloned()
    }
}

fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw.to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("expected true or false, got {raw:?}")),
    }
}

fn parse_models(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.starts_with('[') {
        return serde_json::from_str::<Vec<String>>(trimmed)
            .map_err(|error| format!("hiddenModels must be a JSON array of strings: {error}"));
    }
    Ok(trimmed
        .split(',')
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_edition_rows_read_as_commercial_until_explicitly_chosen() {
        let conn = conn();
        assert!(!read_community_edition(&conn).unwrap());
        assert!(!read(&conn).unwrap().community_edition);
        assert!(!defaults().community_edition);
        for value in ["null", "", "invalid", "true", "false"] {
            write_value(&conn, KEY_COMMUNITY_EDITION, value, 1).unwrap();
            let settings = apply(&conn, &UpdateAppSettingsInput::default(), 2).unwrap();
            assert!(!read_community_edition(&conn).unwrap(), "{value:?}");
            assert!(!settings.community_edition, "{value:?}");
        }
        // An explicit choice in the current model is honored.
        let chosen = apply(
            &conn,
            &UpdateAppSettingsInput {
                community_edition: Some(true),
                ..Default::default()
            },
            3,
        )
        .unwrap();
        assert!(chosen.community_edition);
        assert!(read_community_edition(&conn).unwrap());
        let back = apply(
            &conn,
            &UpdateAppSettingsInput {
                community_edition: Some(false),
                ..Default::default()
            },
            4,
        )
        .unwrap();
        assert!(!back.community_edition);
        assert!(!read_community_edition(&conn).unwrap());
    }

    #[test]
    fn migration_resets_legacy_community_choice_once() {
        let conn = conn();
        write_value(&conn, KEY_COMMUNITY_EDITION, "true", 1).unwrap();
        assert!(!read_community_edition(&conn).unwrap());
        assert!(migrate_community_edition(&conn, 2).unwrap());
        assert_eq!(
            read_value(&conn, KEY_COMMUNITY_EDITION).unwrap().as_deref(),
            Some("false")
        );
        assert_eq!(
            read_value(&conn, KEY_COMMUNITY_EDITION_EXPLICIT)
                .unwrap()
                .as_deref(),
            Some("true")
        );
        // Idempotent, and an explicit community choice after migration survives.
        assert!(!migrate_community_edition(&conn, 3).unwrap());
        apply(
            &conn,
            &UpdateAppSettingsInput {
                community_edition: Some(true),
                ..Default::default()
            },
            4,
        )
        .unwrap();
        assert!(!migrate_community_edition(&conn, 5).unwrap());
        assert!(read_community_edition(&conn).unwrap());
    }

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory database");
        ensure_table(&conn).expect("create table");
        conn
    }

    /// Every field the input accepts must reach its row. A input field that
    /// `apply` silently ignores is a setting the user changes and never sees
    /// again, which is invisible to a test that only checks the ones it read
    /// back — so this one lists the keys explicitly instead of trusting
    /// `full_input`.
    #[test]
    fn every_setting_the_input_can_carry_is_persisted() {
        let conn = conn();
        let everything = UpdateAppSettingsInput {
            approval_tier: Some("sandbox".into()),
            hidden_models: Some(vec!["a/hidden".into()]),
            enabled_models: Some(vec!["b/enabled".into()]),
            model_picker_guide_seen: Some(true),
            model_picker_notice_seen: Some(true),
            auto_upgrade_skills: Some(true),
            auto_connect_remote: Some(true),
            skill_guide_dismissed: Some(true),
            skill_intro_dismissed: Some(true),
            archive_guide_seen: Some(true),
            archive_run_log_cleanup: Some(true),
            archive_run_log_notice_seen: Some(true),
            auto_archive_enabled: Some(true),
            auto_archive_idle_days: Some(30),
            bell_on_complete: Some(true),
            auto_title_first_turn: Some(true),
            title_language: Some("zh".into()),
            community_edition: Some(false),
            skill_recommend: Some(true),
            choice_cards: Some(true),
            apps_enabled: Some(true),
            telemetry_enabled: Some(true),
        };
        apply(&conn, &everything, 9).expect("applying every setting must succeed");

        for key in [
            KEY_APPROVAL_TIER,
            KEY_HIDDEN_MODELS,
            KEY_ENABLED_MODELS,
            KEY_MODEL_PICKER_GUIDE_SEEN,
            KEY_MODEL_PICKER_NOTICE_SEEN,
            KEY_AUTO_UPGRADE_SKILLS,
            KEY_AUTO_CONNECT_REMOTE,
            KEY_SKILL_GUIDE_DISMISSED,
            KEY_SKILL_INTRO_DISMISSED,
            KEY_ARCHIVE_GUIDE_SEEN,
            KEY_ARCHIVE_RUN_LOG_CLEANUP,
            KEY_ARCHIVE_RUN_LOG_NOTICE_SEEN,
            KEY_AUTO_ARCHIVE_ENABLED,
            KEY_AUTO_ARCHIVE_IDLE_DAYS,
            KEY_BELL_ON_COMPLETE,
            KEY_AUTO_TITLE_FIRST_TURN,
            KEY_TITLE_LANGUAGE,
            KEY_COMMUNITY_EDITION,
            KEY_SKILL_RECOMMEND,
            KEY_CHOICE_CARDS,
            KEY_APPS_ENABLED,
            KEY_TELEMETRY_ENABLED,
        ] {
            let stored = read_value(&conn, key).expect("reading a written key must not fail");
            assert!(
                stored.is_some(),
                "{key} was carried by the input and must have a row, found none"
            );
        }

        // The decoded view must agree with what was written, not just exist.
        let settings = read(&conn).expect("re-read every setting");
        assert_eq!(settings.approval_tier, "sandbox", "tier round-trips");
        assert_eq!(settings.auto_archive_idle_days, 30, "idle days round-trip");
        assert_eq!(settings.title_language, "zh", "title language round-trips");
        assert!(
            !settings.community_edition,
            "an explicit commercial choice survives"
        );
    }

    /// An idle window outside 1..=365 is refused *and* leaves no row behind:
    /// storing it would make the next archive pass read a window nobody chose.
    #[test]
    fn an_out_of_range_archive_window_is_refused_and_not_stored() {
        for days in [0u32, 366] {
            let conn = conn();
            let input = UpdateAppSettingsInput {
                auto_archive_idle_days: Some(days),
                ..Default::default()
            };
            let error = apply(&conn, &input, 1).expect_err(&format!(
                "an idle window of {days} days is outside 1..=365 and must be refused"
            ));
            assert!(
                matches!(error, Error::Invalid(_)),
                "a bad window must be refused as invalid, got {error:?}"
            );
            assert!(
                read_value(&conn, KEY_AUTO_ARCHIVE_IDLE_DAYS)
                    .expect("reading must not fail")
                    .is_none(),
                "a refused window must not be stored (asked for {days})"
            );
        }

        // The boundaries themselves are legal.
        for days in [1u32, 365] {
            let conn = conn();
            let input = UpdateAppSettingsInput {
                auto_archive_idle_days: Some(days),
                ..Default::default()
            };
            apply(&conn, &input, 2).expect("a boundary window is inside the range");
            assert_eq!(
                read(&conn).expect("re-read").auto_archive_idle_days,
                days,
                "the boundary value {days} must be stored and read back"
            );
        }
    }

    /// A data restore that stopped half-way leaves a sentinel; while it is there
    /// nothing may open the settings database for writing, because a write now
    /// would land in a file the restore is about to replace.
    #[test]
    fn an_incomplete_restore_blocks_opening_the_database() {
        let root = tempfile::tempdir().expect("temp dir");
        let app_dir = root.path().join("app");
        std::fs::create_dir_all(&app_dir).expect("create app dir");
        let database = app_dir.join("app.db");
        let sentinel = root.path().join(".restore-incomplete.json");
        std::fs::write(&sentinel, "{}").expect("write the sentinel");

        let error = open_at(&database).expect_err("an incomplete restore must refuse to open");
        let message = error.to_string();
        assert!(
            message.contains("restore is incomplete"),
            "the refusal must name the restore, got {message:?}"
        );

        std::fs::remove_file(&sentinel).expect("remove the sentinel");
        open_at(&database).expect("with the sentinel gone the same path opens");
        assert!(database.exists(), "opening creates the database file");
    }

    fn full_input() -> UpdateAppSettingsInput {
        UpdateAppSettingsInput {
            approval_tier: Some("sandbox".to_string()),
            hidden_models: Some(vec!["openai/gpt-x".to_string()]),
            enabled_models: None,
            model_picker_guide_seen: None,
            model_picker_notice_seen: None,
            auto_upgrade_skills: Some(false),
            auto_connect_remote: Some(true),
            skill_guide_dismissed: Some(true),
            skill_intro_dismissed: Some(true),
            archive_guide_seen: None,
            archive_run_log_cleanup: None,
            archive_run_log_notice_seen: None,
            auto_archive_enabled: None,
            auto_archive_idle_days: None,
            bell_on_complete: None,
            auto_title_first_turn: None,
            title_language: None,
            community_edition: Some(true),
            skill_recommend: None,
            choice_cards: None,
            apps_enabled: None,
            telemetry_enabled: Some(true),
        }
    }

    /// The switch ships on: a fresh install may close a reply with a card, and
    /// the agent's prompt section that makes one possible is paired with the
    /// same value. A row stored while the default was off keeps its `false`.
    #[test]
    fn choice_cards_default_on_and_round_trip() {
        let conn = conn();
        assert!(read(&conn).expect("defaults").choice_cards);
        assert!(defaults().choice_cards);
        for enabled in [true, false] {
            let settings = apply(
                &conn,
                &UpdateAppSettingsInput {
                    choice_cards: Some(enabled),
                    ..Default::default()
                },
                2,
            )
            .expect("write choice cards");
            assert_eq!(settings.choice_cards, enabled);
            assert_eq!(read(&conn).expect("read back").choice_cards, enabled);
            assert_eq!(
                read_value(&conn, KEY_CHOICE_CARDS).expect("row").as_deref(),
                Some(if enabled { "true" } else { "false" })
            );
            // An unrelated update must not disturb the saved choice.
            let after = apply(
                &conn,
                &UpdateAppSettingsInput {
                    bell_on_complete: Some(true),
                    ..Default::default()
                },
                3,
            )
            .expect("unrelated write");
            assert_eq!(after.choice_cards, enabled);
        }
    }

    /// Apps ship on: a fresh install has the rail entry, app skill and
    /// starters. A row stored while the switch shipped off keeps its `false`.
    #[test]
    fn apps_enabled_defaults_on_and_round_trips() {
        let conn = conn();
        assert!(read(&conn).expect("defaults").apps_enabled);
        assert!(defaults().apps_enabled);
        let off = apply(
            &conn,
            &UpdateAppSettingsInput {
                apps_enabled: Some(false),
                ..Default::default()
            },
            2,
        )
        .expect("turn apps off");
        assert!(!off.apps_enabled);
        assert!(!read(&conn).expect("stored off survives").apps_enabled);
        let on = apply(
            &conn,
            &UpdateAppSettingsInput {
                apps_enabled: Some(true),
                ..Default::default()
            },
            3,
        )
        .expect("turn apps on");
        assert!(on.apps_enabled);
        assert!(read(&conn).expect("stored on survives").apps_enabled);
    }

    #[test]
    fn tier_normalization_keeps_the_known_values_and_defaults_the_rest() {
        for tier in ["off", "sandbox", "manual", "auto"] {
            assert_eq!(normalize_tier(tier), tier);
        }
        assert_eq!(normalize_tier("anything-else"), "off");
    }

    /// An empty table (the schema exists, nothing written) equals the documented
    /// defaults exactly — the two must not drift.
    #[test]
    fn defaults_apply_on_a_fresh_database() {
        let settings = read(&conn()).expect("read defaults");
        assert_eq!(
            serde_json::to_value(&settings).expect("serialize"),
            serde_json::to_value(defaults()).expect("serialize"),
            "an empty table must equal the documented defaults"
        );
    }

    #[test]
    fn a_missing_table_is_a_read_error_without_creating_it() {
        let bare = Connection::open_in_memory().expect("in-memory database");
        assert!(!table_exists(&bare).expect("probe"));
        // The desktop's phone-facing handlers depend on this being an error:
        // an unreadable store must be reported, never rendered as defaults.
        let error = read(&bare).expect_err("a missing table must not default");
        assert!(error.to_string().contains("no such table"), "{error}");
        let table_count: i64 = bare
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'app_settings'",
                [],
                |row| row.get(0),
            )
            .expect("count tables");
        assert_eq!(table_count, 0, "a read must not create the table");
    }

    #[test]
    fn every_settable_key_round_trips_and_is_serialized() {
        // SETTINGS is the single list: a field added to the struct but not here
        // (or vice versa) fails this test instead of silently missing from the CLI.
        // `autoResumeInterrupted` is the one deliberate exception: the struct
        // keeps it so old rows read back (the agent has had no implementation
        // behind it since `9c83f6115`), and nothing settable is left behind it.
        let serialized = serde_json::to_value(AppSettings::default()).expect("serialize");
        let fields: Vec<&str> = serialized
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .filter(|key| *key != "autoResumeInterrupted")
            .collect();
        let mut listed: Vec<&str> = SETTINGS.iter().map(|setting| setting.key).collect();
        let mut sorted_fields = fields.clone();
        sorted_fields.sort_unstable();
        listed.sort_unstable();
        assert_eq!(sorted_fields, listed, "SETTINGS and AppSettings drifted");

        for setting in SETTINGS {
            assert!(
                setting.value_sample().is_some(),
                "{} has no sample",
                setting.key
            );
        }
    }

    impl Setting {
        /// A value this key accepts, so tests can exercise every key.
        fn value_sample(self) -> Option<&'static str> {
            match self.kind {
                ValueKind::Bool => Some("false"),
                ValueKind::Tier => Some("manual"),
                ValueKind::Language => Some("zh"),
                ValueKind::Models => Some(r#"["future/x"]"#),
                ValueKind::Number => Some("30"),
            }
        }
    }

    #[test]
    fn update_from_text_parses_every_key() {
        for setting in SETTINGS {
            let sample = setting.value_sample().expect("sample");
            let input = update_from_text(setting.key, sample).expect(setting.key);
            // Exactly one field must be set by a single-key update.
            let serialized = serde_json::json!({
                "approvalTier": input.approval_tier,
                "hiddenModels": input.hidden_models,
                "autoUpgradeSkills": input.auto_upgrade_skills,
                "autoConnectRemote": input.auto_connect_remote,
                "skillGuideDismissed": input.skill_guide_dismissed,
                "skillIntroDismissed": input.skill_intro_dismissed,
                "archiveGuideSeen": input.archive_guide_seen,
                "archiveRunLogCleanup": input.archive_run_log_cleanup,
                "archiveRunLogNoticeSeen": input.archive_run_log_notice_seen,
                "autoArchiveEnabled": input.auto_archive_enabled,
                "autoArchiveIdleDays": input.auto_archive_idle_days,
                "bellOnComplete": input.bell_on_complete,
                "autoTitleFirstTurn": input.auto_title_first_turn,
                "titleLanguage": input.title_language,
                "communityEdition": input.community_edition,
                "skillRecommend": input.skill_recommend,
                "choiceCards": input.choice_cards,
                "enabledModels": input.enabled_models,
                "modelPickerGuideSeen": input.model_picker_guide_seen,
                "modelPickerNoticeSeen": input.model_picker_notice_seen,
                "appsEnabled": input.apps_enabled,
                "telemetryEnabled": input.telemetry_enabled,
            });
            let set: Vec<&str> = serialized
                .as_object()
                .expect("object")
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, _)| key.as_str())
                .collect();
            assert_eq!(set, vec![setting.key], "{}", setting.key);
        }
    }

    #[test]
    fn models_accept_a_json_array_or_a_comma_list() {
        let input = update_from_text("hiddenModels", r#"["a/b","c/d"]"#).expect("json array");
        assert_eq!(input.hidden_models.unwrap(), vec!["a/b", "c/d"]);
        let input = update_from_text("hiddenModels", "a/b, c/d ,").expect("comma list");
        assert_eq!(input.hidden_models.unwrap(), vec!["a/b", "c/d"]);
        let input = update_from_text("hiddenModels", "").expect("empty clears");
        assert_eq!(input.hidden_models.unwrap(), Vec::<String>::new());
        assert!(update_from_text("hiddenModels", "[1,2]").is_err());
    }

    #[test]
    fn invalid_keys_and_values_are_refused() {
        assert!(update_from_text("notAKey", "1").is_err());
        // The stored snake_case spelling is not the API spelling.
        assert!(update_from_text("bell_on_complete", "true").is_err());
        assert!(update_from_text("bellOnComplete", "yes").is_err());
        assert!(update_from_text("approvalTier", "sometimes").is_err());
        assert!(update_from_text("titleLanguage", "fr").is_err());
        assert_eq!(
            update_from_text("approvalTier", "sandbox")
                .unwrap()
                .approval_tier
                .unwrap(),
            "sandbox"
        );
    }

    #[test]
    fn apply_round_trips_every_field_and_persists() {
        let conn = conn();
        let updated = apply(&conn, &full_input(), 7).expect("apply");
        assert_eq!(updated.approval_tier, "sandbox");
        assert_eq!(updated.hidden_models, vec!["openai/gpt-x".to_string()]);
        assert!(!updated.auto_upgrade_skills);
        assert!(updated.auto_connect_remote);
        assert!(updated.skill_guide_dismissed);
        assert!(updated.skill_intro_dismissed);
        assert!(updated.community_edition);
        assert_eq!(read(&conn).expect("re-read").approval_tier, "sandbox");
        assert_eq!(
            read_value(&conn, KEY_APPROVAL_TIER).expect("row"),
            Some("sandbox".to_string())
        );
    }

    #[test]
    fn apply_normalizes_an_unknown_tier_and_refuses_a_bad_language() {
        let conn = conn();
        let updated = apply(
            &conn,
            &UpdateAppSettingsInput {
                approval_tier: Some("permissive".into()),
                ..Default::default()
            },
            1,
        )
        .expect("apply");
        assert_eq!(updated.approval_tier, "off");

        let error = apply(
            &conn,
            &UpdateAppSettingsInput {
                title_language: Some("fr".into()),
                ..Default::default()
            },
            1,
        )
        .expect_err("unsupported language");
        assert!(error.to_string().contains("Unsupported title language"));
        assert_eq!(read(&conn).expect("read back").title_language, "en");
    }

    #[test]
    fn an_unsupported_language_rolls_back_the_whole_update() {
        let conn = conn();
        // A transaction around `apply` (as the desktop backend and the CLI both
        // open) must roll back the earlier fields when the language is refused.
        let tx = conn.unchecked_transaction().expect("begin");
        let result = apply(
            &tx,
            &UpdateAppSettingsInput {
                bell_on_complete: Some(false),
                title_language: Some("fr".into()),
                ..Default::default()
            },
            1,
        );
        assert!(result.is_err());
        drop(tx);
        assert!(
            read(&conn).expect("read back").bell_on_complete,
            "the bell write must roll back with the failed update"
        );
    }

    #[test]
    fn corrupt_stored_values_read_as_defaults() {
        let conn = conn();
        write_value(&conn, KEY_APPROVAL_TIER, "weird", 1).expect("tier");
        write_value(&conn, KEY_HIDDEN_MODELS, "{not json", 1).expect("models");
        write_value(&conn, KEY_AUTO_UPGRADE_SKILLS, "0", 1).expect("upgrade");
        write_value(&conn, KEY_AUTO_CONNECT_REMOTE, "true", 1).expect("remote");
        write_value(&conn, KEY_BELL_ON_COMPLETE, "yes", 1).expect("bell");
        write_value(&conn, KEY_COMMUNITY_EDITION, "true", 1).expect("community");
        write_value(&conn, KEY_TITLE_LANGUAGE, "fr", 1).expect("language");

        let settings = read(&conn).expect("read");
        assert_eq!(settings.approval_tier, "off");
        assert!(settings.hidden_models.is_empty());
        assert!(!settings.auto_upgrade_skills);
        assert!(settings.auto_connect_remote);
        assert!(!settings.bell_on_complete);
        assert!(!settings.community_edition);
        assert_eq!(settings.title_language, "en");
    }

    #[test]
    fn a_noop_update_preserves_every_default() {
        let conn = conn();
        let settings = apply(&conn, &UpdateAppSettingsInput::default(), 1).expect("noop");
        assert_eq!(settings.approval_tier, "off");
        assert!(settings.auto_upgrade_skills);
        // The remote desktop is on unless the user turned its switch off: the
        // switch is the only writer, and it is the state after a restart.
        assert!(settings.auto_connect_remote);
        // Skill recommendations are the one automation the user opts into.
        assert!(!settings.skill_recommend);
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM app_settings", [], |row| row
                .get::<_, i64>(0))
                .expect("count"),
            0,
            "a noop must not write rows"
        );
    }

    #[test]
    fn value_reads_one_settables_key_and_ignores_unknown_ones() {
        let settings = AppSettings {
            title_language: "zh".into(),
            hidden_models: vec!["future/x".into()],
            ..Default::default()
        };
        assert_eq!(
            settings.value("titleLanguage"),
            Some(serde_json::json!("zh"))
        );
        assert_eq!(
            settings.value("hiddenModels"),
            Some(serde_json::json!(["future/x"]))
        );
        assert_eq!(settings.value("notAKey"), None);
        // The internal device identity is not part of this document.
        assert_eq!(settings.value("deviceId"), None);
    }

    #[test]
    fn model_picker_visibility_settings_round_trip() {
        let conn = conn();
        // Defaults: nothing enabled beyond the recommended set, neither one-time
        // hint acknowledged yet.
        let initial = read(&conn).expect("read");
        assert!(initial.enabled_models.is_empty());
        assert!(!initial.model_picker_guide_seen);
        assert!(!initial.model_picker_notice_seen);

        let updated = apply(
            &conn,
            &UpdateAppSettingsInput {
                enabled_models: Some(vec!["future/qwen4-max".to_string()]),
                model_picker_guide_seen: Some(true),
                model_picker_notice_seen: Some(true),
                ..Default::default()
            },
            1,
        )
        .expect("apply");
        assert_eq!(updated.enabled_models, vec!["future/qwen4-max".to_string()]);

        let read_back = read(&conn).expect("read");
        assert_eq!(
            read_back.enabled_models,
            vec!["future/qwen4-max".to_string()]
        );
        assert!(read_back.model_picker_guide_seen);
        assert!(read_back.model_picker_notice_seen);
    }

    #[test]
    fn enabled_models_accepts_a_comma_list_from_the_cli() {
        let input = update_from_text("enabledModels", "future/a, future/b ,").expect("comma list");
        assert_eq!(
            input.enabled_models.unwrap(),
            vec!["future/a".to_string(), "future/b".to_string()]
        );
    }

    #[test]
    fn connect_creates_the_database_and_connect_existing_reads_it_back() {
        // Serialized: these tests mutate process environment.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let previous_future_home = std::env::var_os("FUTURE_HOME");
        std::env::remove_var("FUTURE_HOME");
        let previous_home = std::env::var_os("HOME");
        let root = tempfile::tempdir().expect("tempdir");
        std::env::set_var("HOME", root.path());

        // Before the first write there is no database, and a reader must not
        // create one.
        assert!(connect_existing().expect("probe").is_none());
        assert!(!app_db_path().expect("path").exists());

        let conn = connect().expect("create");
        let updated = apply(
            &conn,
            &UpdateAppSettingsInput {
                bell_on_complete: Some(false),
                ..Default::default()
            },
            42,
        )
        .expect("write");
        assert!(!updated.bell_on_complete);
        drop(conn);

        // A second `connect` is idempotent, and the value survives it.
        let conn = connect().expect("reopen");
        assert!(!read(&conn).expect("read back").bell_on_complete);
        drop(conn);
        let conn = connect_existing().expect("existing").expect("present");
        assert_eq!(
            read_value(&conn, KEY_BELL_ON_COMPLETE).expect("row"),
            Some("false".to_string())
        );
        drop(conn);

        restore_env("HOME", previous_home);
        restore_env("FUTURE_HOME", previous_future_home);
    }

    /// A half-finished restore blocks every writer, and says how to finish it.
    ///
    /// `future data restore` leaves a marker in the data root while the two
    /// databases are swapped; a process that starts in that window must not
    /// write into the half-swapped pair, and the reader's message is the only
    /// thing that tells them which command to run.
    #[test]
    fn a_database_under_an_unfinished_restore_is_refused_with_the_resume_hint() {
        // Serialized: these tests mutate process environment.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let previous_future_home = std::env::var_os("FUTURE_HOME");
        std::env::remove_var("FUTURE_HOME");
        let previous_home = std::env::var_os("HOME");
        let root = tempfile::tempdir().expect("tempdir");
        std::env::set_var("HOME", root.path());

        // A readable database exists, so the refusal below is about the marker
        // and not about a missing file.
        let conn = connect().expect("create");
        drop(conn);
        let marker = root.path().join(".future").join(".restore-incomplete.json");
        std::fs::write(&marker, b"{}").expect("marker");

        let refused = connect_existing().expect_err("refused while a restore is incomplete");
        let message = refused.to_string();
        assert!(
            message.contains("restore is incomplete") && message.contains("future data resume"),
            "unexpected message: {message}"
        );
        // Creating a fresh database is refused by the same check, not only
        // reading the existing one.
        let refused_write = connect().expect_err("writes are refused too");
        assert!(refused_write.to_string().contains("restore is incomplete"));

        // Finishing the restore clears the marker and the database opens again.
        std::fs::remove_file(&marker).expect("clear marker");
        assert!(connect_existing()
            .expect("open after the restore finished")
            .is_some());

        restore_env("HOME", previous_home);
        restore_env("FUTURE_HOME", previous_future_home);
    }

    #[test]
    fn app_dir_and_db_path_follow_home_then_userprofile() {
        // Serialized: these tests mutate process environment.
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let previous_future_home = std::env::var_os("FUTURE_HOME");
        std::env::remove_var("FUTURE_HOME");
        let previous_home = std::env::var_os("HOME");
        let previous_profile = std::env::var_os("USERPROFILE");
        let root = tempfile::tempdir().expect("tempdir");

        std::env::set_var("HOME", root.path());
        assert_eq!(app_dir().unwrap(), root.path().join(".future").join("app"));
        assert_eq!(
            app_db_path().unwrap(),
            root.path().join(".future/app/app.db")
        );

        let isolated = root.path().join("isolated");
        std::env::set_var("FUTURE_HOME", &isolated);
        assert_eq!(app_dir().unwrap(), isolated.join("app"));
        assert_eq!(app_db_path().unwrap(), isolated.join("app/app.db"));
        assert!(
            !isolated.exists(),
            "path resolution must not create or migrate storage"
        );
        for invalid in ["", "relative-root"] {
            std::env::set_var("FUTURE_HOME", invalid);
            assert_eq!(app_dir().unwrap(), root.path().join(".future/app"));
        }
        std::env::remove_var("FUTURE_HOME");

        // A relative or empty HOME is ignored in favour of USERPROFILE.
        std::env::set_var("HOME", "relative");
        std::env::set_var("USERPROFILE", root.path());
        assert_eq!(app_dir().unwrap(), root.path().join(".future").join("app"));

        std::env::set_var("HOME", "");
        std::env::set_var("USERPROFILE", "");
        assert!(app_dir().is_err(), "no usable home must be an error");

        restore_env("HOME", previous_home);
        restore_env("USERPROFILE", previous_profile);
        restore_env("FUTURE_HOME", previous_future_home);
    }

    /// Restore one environment variable to exactly what a test found: a value
    /// it had, or its absence. Both arms are the contract these tests rely on,
    /// so the helper is exercised for each instead of depending on whatever the
    /// ambient environment happens to hold for the run.
    fn restore_env(name: &str, previous: Option<std::ffi::OsString>) {
        match previous {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }

    #[test]
    fn the_environment_restore_helper_puts_back_a_value_and_an_absence() {
        const PROBE: &str = "FUTURE_APP_SETTINGS_RESTORE_PROBE";
        let _guard = ENV_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());

        std::env::set_var(PROBE, "set by the test");
        restore_env(PROBE, None);
        assert!(
            std::env::var_os(PROBE).is_none(),
            "a variable that was absent must be absent again"
        );

        std::env::set_var(PROBE, "clobbered");
        restore_env(PROBE, Some("original".into()));
        assert_eq!(std::env::var(PROBE).unwrap(), "original");
        std::env::remove_var(PROBE);
    }

    /// A settings reader has to survive a broken store: the error must render
    /// the underlying failure and keep it reachable as its source, because
    /// callers (including the desktop's IPC layer) show the message to a user.
    #[test]
    fn every_error_variant_renders_its_cause_and_keeps_it_as_its_source() {
        let sqlite_message = Error::Database(rusqlite::Error::InvalidQuery).to_string();
        let sqlite = Error::from(rusqlite::Error::InvalidQuery);
        assert_eq!(sqlite.to_string(), sqlite_message);
        assert!(std::error::Error::source(&sqlite).is_some());

        let inner = serde_json::from_str::<i32>("nope").expect_err("invalid json");
        let expected = inner.to_string();
        let json = Error::from(inner);
        assert_eq!(json.to_string(), expected);
        assert_eq!(
            std::error::Error::source(&json)
                .expect("the json failure stays reachable")
                .to_string(),
            expected
        );

        let io = Error::from(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied",
        ));
        assert!(io.to_string().contains("denied"), "{io}");
        assert!(std::error::Error::source(&io).is_some());

        // A rejected value is written for a user and has no cause to chain.
        let invalid = Error::Invalid("Unsupported title language".into());
        assert_eq!(invalid.to_string(), "Unsupported title language");
        assert!(std::error::Error::source(&invalid).is_none());
    }

    /// `future desktop settings set` prints `accepted()` as its help, so it has
    /// to be true: every value it advertises must be accepted by the parser,
    /// and the parser must reject what is not advertised.
    #[test]
    fn every_value_kind_documents_exactly_what_it_accepts() {
        let documented: [(ValueKind, &[&str]); 4] = [
            (ValueKind::Bool, &["true", "false"]),
            (ValueKind::Tier, &["off", "manual", "sandbox", "auto"]),
            (ValueKind::Language, &["en", "zh"]),
            (ValueKind::Number, &["1", "30", "365"]),
        ];
        for (kind, accepted) in documented {
            for value in accepted {
                assert!(
                    kind.accepted().contains(value),
                    "{value:?} is accepted but not documented as {:?}",
                    kind.accepted()
                );
                assert!(
                    kind.parse(value).is_ok(),
                    "{value:?} is documented as accepted but rejected"
                );
            }
        }
        assert!(ValueKind::Models.accepted().contains("JSON array"));
        assert!(ValueKind::Models.parse(r#"["future/x"]"#).is_ok());
        assert!(
            ValueKind::Tier.parse("permissive").is_err(),
            "an undocumented tier must not be accepted"
        );
        assert!(ValueKind::Language.parse("fr").is_err());
        assert!(ValueKind::Bool.parse("yes").is_err());
    }

    /// Every optional field of an update is written, including the title
    /// contract. A field added to the struct but missing from `apply` would
    /// silently never persist, which is what this test watches for.
    #[test]
    fn apply_persists_the_title_contract_and_the_remaining_switches() {
        let conn = conn();
        let updated = apply(
            &conn,
            &UpdateAppSettingsInput {
                auto_title_first_turn: Some(false),
                skill_recommend: Some(false),
                bell_on_complete: Some(false),
                title_language: Some("zh".into()),
                ..Default::default()
            },
            3,
        )
        .expect("apply");
        assert!(!updated.auto_title_first_turn);
        assert_eq!(updated.title_language, "zh");
        assert!(!updated.skill_recommend);
        assert!(!updated.bell_on_complete);
        for (key, value) in [
            (KEY_AUTO_TITLE_FIRST_TURN, "false"),
            (KEY_TITLE_LANGUAGE, "zh"),
            (KEY_SKILL_RECOMMEND, "false"),
            (KEY_BELL_ON_COMPLETE, "false"),
        ] {
            assert_eq!(
                read_value(&conn, key).expect("read row"),
                Some(value.to_string()),
                "{key} must be persisted by apply"
            );
        }
    }

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
}

#[cfg(test)]
mod database_header_tests {
    use super::*;

    #[test]
    fn future_and_foreign_databases_are_not_modified_by_shared_writers() {
        for (application, version) in [(APP_DB_APPLICATION_ID, 99), (123, 0), (0, 99)] {
            let conn = Connection::open_in_memory().unwrap();
            conn.pragma_update(None, "application_id", application)
                .unwrap();
            conn.pragma_update(None, "user_version", version).unwrap();
            assert!(ensure_table(&conn).is_err());
            let tables: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE type='table'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(tables, 0);
            assert_eq!(
                conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                    .unwrap(),
                version
            );
        }
    }
}
