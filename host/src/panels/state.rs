//! UI state for panels: which are pinned, their card order, and when each was
//! last opened.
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
    /// Pinned panel ids, top to bottom.
    #[serde(default)]
    pub pinned: Vec<String>,
    /// Unpinned panel ids in card order; ids not listed here fall back to the
    /// last-opened heuristic and appear after the ordered ones.
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub last_opened: HashMap<String, u64>,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            version: default_version(),
            pinned: Vec::new(),
            order: Vec::new(),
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
    state.order.retain(|entry| entry != id);
    if pinned {
        state.pinned.insert(0, id.to_string());
    } else {
        state.order.insert(0, id.to_string());
    }
    write(root, &state)
}

/// Move a panel to `index` inside the pinned or unordered group, flipping its
/// pin state when it crosses groups. The lists are rebuilt from the current
/// display order first, so a legacy state without `order` becomes explicit on
/// the first drag and ids removed from disk disappear from the state file.
pub fn move_panel(root: &Path, id: &str, pinned: bool, index: usize) -> Result<(), Error> {
    let mut state = read(root);
    let current = applied(super::manifest::scan(root)?, &state);
    if !current.iter().any(|panel| panel.id == id) {
        return Err(Error::from(format!("panel {id} does not exist")));
    }
    let mut pinned_ids: Vec<String> = current
        .iter()
        .filter(|panel| panel.pinned)
        .map(|panel| panel.id.clone())
        .collect();
    let mut rest_ids: Vec<String> = current
        .iter()
        .filter(|panel| !panel.pinned)
        .map(|panel| panel.id.clone())
        .collect();
    pinned_ids.retain(|entry| entry != id);
    rest_ids.retain(|entry| entry != id);
    let target = if pinned {
        &mut pinned_ids
    } else {
        &mut rest_ids
    };
    target.insert(index.min(target.len()), id.to_string());
    state.pinned = pinned_ids;
    state.order = rest_ids;
    write(root, &state)
}

/// Drop a removed panel from pins, card order and last-opened times.
pub fn forget(root: &Path, id: &str) -> Result<(), Error> {
    let mut state = read(root);
    state.pinned.retain(|entry| entry != id);
    state.order.retain(|entry| entry != id);
    state.last_opened.remove(id);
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
        let rank = |panel: &PanelSummary| {
            if let Some(index) = state.pinned.iter().position(|id| id == &panel.id) {
                (0u8, index)
            } else if let Some(index) = state.order.iter().position(|id| id == &panel.id) {
                (1, index)
            } else {
                (2, 0)
            }
        };
        rank(a)
            .cmp(&rank(b))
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
            draft: false,
        }
    }

    #[test]
    fn pinned_first_then_last_opened_then_created() {
        let state = PanelState {
            version: 1,
            pinned: vec!["b".into()],
            order: Vec::new(),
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

    #[test]
    fn explicit_order_beats_last_opened_within_each_group() {
        let state = PanelState {
            version: 1,
            pinned: vec!["p2".into(), "p1".into()],
            order: vec!["c".into(), "a".into()],
            last_opened: HashMap::from([("a".to_string(), 9), ("c".to_string(), 1)]),
        };
        let sorted = applied(
            vec![
                panel("a", "2026-01-01T00:00:00Z"),
                panel("b", "2026-01-01T00:00:00Z"),
                panel("c", "2026-01-01T00:00:00Z"),
                panel("p1", "2026-01-01T00:00:00Z"),
                panel("p2", "2026-01-01T00:00:00Z"),
            ],
            &state,
        );
        assert_eq!(
            sorted.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["p2", "p1", "c", "a", "b"]
        );
    }

    #[test]
    fn move_panel_reorders_and_crosses_pin_state() {
        let root = std::env::temp_dir().join(format!("future-panels-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for id in ["aa", "bb", "cc"] {
            let dir = root.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("panel.json"),
                format!(r#"{{"id":"{id}","title":"{id}","entry":"index.html","version":1}}"#),
            )
            .unwrap();
            std::fs::write(dir.join("index.html"), "<html></html>").unwrap();
        }
        let state = PanelState {
            pinned: vec!["bb".into()],
            order: vec!["aa".into(), "cc".into()],
            ..Default::default()
        };
        write(&root, &state).unwrap();

        // Drop a onto the pinned list at the front.
        move_panel(&root, "aa", true, 0).unwrap();
        let after = read(&root);
        assert_eq!(after.pinned, vec!["aa", "bb"]);
        assert_eq!(after.order, vec!["cc"]);

        // Move pinned b to the end of the unpinned group.
        move_panel(&root, "bb", false, 1).unwrap();
        let after = read(&root);
        assert_eq!(after.pinned, vec!["aa"]);
        assert_eq!(after.order, vec!["cc", "bb"]);

        // Reorder inside the pinned group.
        move_panel(&root, "aa", true, 1).unwrap();
        move_panel(&root, "bb", true, 0).unwrap();
        let after = read(&root);
        assert_eq!(after.pinned, vec!["bb", "aa"]);
        assert_eq!(after.order, vec!["cc"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_corrupt_state_file_falls_back_to_defaults() {
        let root =
            std::env::temp_dir().join(format!("futureos-state-corrupt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("panels.json"), "{ not json").unwrap();
        let state = read(&root);
        assert!(state.pinned.is_empty());
        assert!(state.order.is_empty());
        assert!(state.last_opened.is_empty());
        // And a later write replaces it with a valid file.
        set_pinned(&root, "demo", true).unwrap();
        assert_eq!(read(&root).pinned, vec!["demo"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn forget_clears_pins_order_and_recency_for_one_panel() {
        let root =
            std::env::temp_dir().join(format!("futureos-state-forget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write(
            &root,
            &PanelState {
                pinned: vec!["aa".into(), "bb".into()],
                order: vec!["cc".into(), "aa".into()],
                last_opened: HashMap::from([("aa".to_string(), 5), ("cc".to_string(), 3)]),
                ..Default::default()
            },
        )
        .unwrap();
        forget(&root, "aa").unwrap();
        let state = read(&root);
        assert_eq!(state.pinned, vec!["bb"]);
        assert_eq!(state.order, vec!["cc"]);
        assert_eq!(state.last_opened.get("aa"), None);
        assert_eq!(state.last_opened.get("cc"), Some(&3));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_legacy_state_without_order_still_sorts_pinned_and_recent() {
        let root =
            std::env::temp_dir().join(format!("futureos-state-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("panels.json"),
            r#"{"version":1,"pinned":["bb"],"lastOpened":{"aa":9}}"#,
        )
        .unwrap();
        let state = read(&root);
        let sorted = applied(
            vec![
                panel("aa", "2025-01-01T00:00:00Z"),
                panel("bb", "2026-01-01T00:00:00Z"),
                panel("cc", "2025-06-01T00:00:00Z"),
            ],
            &state,
        );
        assert_eq!(
            sorted.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["bb", "aa", "cc"]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
