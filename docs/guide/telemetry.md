# Client telemetry

FutureOS desktop and TUI send a small, privacy-minimal usage summary to Future
OS CN so we can understand activation, retention, feature adoption and crashes
without duplicating data the platform already records (`usage_events`,
`tool_call_events`, `remote_pairings`, orders, etc.).

## When it sends

All of these must hold:

- the user is signed in to Future OS CN (`https://future-os.cn`) with a platform
  API key; test/dev environments do not report;
- the **Send usage statistics** switch in Settings → Account is on (default on);
- at most one successful request per local day per surface (`desktop`, `tui`).

A missing/404/401 endpoint is silent: the client keeps the day's aggregate and
retries on a later day. The switch is stored in desktop app settings and
mirrored to `~/.future/telemetry/config.json` so the TUI on the same
installation honours it.

## What it sends

Request body (`POST /client/v1/telemetry`, Bearer future API key):

- envelope: `schema_version`, `surface`, `device_id` (shared
  `~/.future/device_id`), `app_version`, `channel`, `os`, `arch`, `locale`,
  `timezone_offset_minutes`, plus `install_day` and `pre_login_launches` on the
  first successful send;
- `daily`: `active_seconds` (10-second active buckets, focused/input within
  five minutes), `launch_count`, `models` (`future|own|both|none`),
  `modules_used` (fixed enum), `remote_distinct_peers`,
  `upgrade_page_targets`, counters (`user_messages`, `runs_completed`,
  `runs_failed`, `run_error:<class>`, `paywall_hit_seen`,
  `upgrade_prompt_shown/clicked/opened`, tasks, remote connections
  as host/client, installed skills, enabled apps), and one-time/change-only
  `prefs`;
- `milestone` events (first message, first successful run, first skill, first
  task, first upgrade click, …) with `days_since_install`;
- `crash` events: host/TUI panics, startup failures, WebView uncaught errors and
  unhandled rejections, merged by fingerprint (at most five per request, text
  truncated and sanitized).

No conversation content, prompts, file names, paths, commands or free text are
sent. Local state lives in `~/.future/telemetry/<surface>.json`; desktop crash
evidence is also appended to `~/.future/app/logs/crash.log`.

## Server contract

The platform endpoint should upsert `client_events` on
`(user_id, device_id, surface, event, day)` (milestones by name, crashes by
kind + fingerprint), cap the body at 8 KB / 50 events, and ignore unknown or
null fields. Client code lives in `packages/telemetry`, with host wiring in
`host/src/telemetry.rs` and TUI wiring in `tui/src/telemetry.rs`.
