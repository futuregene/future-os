//! UI state for panels: which are pinned, and when each was last opened.
//!
//! Kept beside the panels rather than in `app.db`: the TUI and the CLI read the
//! same order, and a user who resets the desktop database keeps their pins. The
//! file is advisory — a corrupt one is replaced, never fatal.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::manifest::PanelSummary;
use crate::Error;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub pinned: Vec<String>,
    #[serde(default)]
    pub last_opened: HashMap<String, u64>,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            version: default_version(),
            pinned: Vec::new(),
            last_opened: HashMap::new(),
        }
    }
}

fn default_version() -> u32 {
    1
}

fn state_path(root: &Path) -> PathBuf {
    root.join("panels.json")
}

pub fn read(root: &Path) -> PanelState {
    std::fs::read_to_string(state_path(root))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write(root: &Path, state: &PanelState) -> Result<(), Error> {
    std::fs::create_dir_all(root)?;
    let value = serde_json::to_value(state)?;
    crate::config_io::with_config_lock(&state_path(root), || {
        crate::config_io::write_json_atomic(&state_path(root), &value, false)
    })
}

pub fn set_pinned(root: &Path, id: &str, pinned: bool) -> Result<(), Error> {
    let mut state = read(root);
    state.pinned.retain(|entry| entry != id);
    if pinned {
        state.pinned.insert(0, id.to_string());
    }
    write(root, &state)
}

pub fn touch(root: &Path, id: &str) -> Result<(), Error> {
    let mut state = read(root);
    state.last_opened.insert(id.to_string(), now_millis());
    write(root, &state)
}

pub fn applied(mut panels: Vec<PanelSummary>, state: &PanelState) -> Vec<PanelSummary> {
    for panel in &mut panels {
        panel.pinned = state.pinned.iter().any(|id| id == &panel.id);
    }
    panels.sort_by(|a, b| {
        let pin = |panel: &PanelSummary| {
            state
                .pinned
                .iter()
                .position(|id| id == &panel.id)
                .map(|index| (0usize, index))
                .unwrap_or((1, 0))
        };
        pin(a)
            .cmp(&pin(b))
            .then_with(|| {
                let left = state.last_opened.get(&a.id).copied().unwrap_or(0);
                let right = state.last_opened.get(&b.id).copied().unwrap_or(0);
                right.cmp(&left)
            })
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.title.cmp(&b.title))
    });
    panels
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::manifest::PanelStatus;

    fn panel(id: &str, created_at: &str) -> PanelSummary {
        PanelSummary {
            id: id.to_string(),
            title: id.to_string(),
            description: None,
            icon: None,
            has_backend: false,
            pinned: false,
            status: PanelStatus::Ok,
            error: None,
            created_at: Some(created_at.to_string()),
        }
    }

    #[test]
    fn pinned_first_then_last_opened_then_created() {
        let state = PanelState {
            version: 1,
            pinned: vec!["b".into()],
            last_opened: HashMap::from([("c".to_string(), 2)]),
        };
        let sorted = applied(
            vec![
                panel("a", "2026-01-01T00:00:00Z"),
                panel("b", "2025-01-01T00:00:00Z"),
                panel("c", "2025-01-01T00:00:00Z"),
            ],
            &state,
        );
        assert_eq!(
            sorted.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );
        assert!(sorted[0].pinned);
    }
}
