//! The picker overlay: one list component behind `/model`, `/theme`,
//! `/sessions`, `/lang`, `/thinking`, `/mode` and `/workspace`.
//!
//! The menus differ only in *what the rows are*, so they share one
//! implementation: a titled box with an incremental-search line, a window that
//! keeps the highlight visible, group headings (providers for models), a `✓` on
//! the row that is already in force, and a footer of key hints. What each kind
//! adds is in [`rows`] — the model picker also carries the reasoning-effort
//! slider as its first row, because the two are chosen together ("run this model
//! at this effort"). `/thinking` still has its own six-row menu: the key that
//! opens it names nothing else, and a reader who pressed it wants the ladder,
//! not a model list to scroll past first.
//!
//! Two rules this module keeps, because they are what "works with the mouse as
//! well as the keyboard" means in practice:
//!
//! * The list a key moves through and the list the box paints are the *same*
//!   list — [`PickerView`] is built once per frame and both read it.
//! * The hit regions are registered in [`crate::workbench::screen`] from the
//!   same rows it painted, so a click cannot land on a row that is not there.

use crate::approval_mode::ApprovalMode;
use crate::workbench::ansi::{align_right, fit, width};
use crate::workbench::i18n::{self, t, Key, Language, LanguagePreference};
use crate::workbench::state::{
    fallback_thinking_levels, model_reference, thinking_index_in, ModelChoice, SessionRow,
    WorkbenchData, DEFAULT_THINKING_LEVEL_NAME,
};
use crate::workbench::theme::{self, Palette};

/// The workspace picker's row for "no workspace at all" — the plain chat.
///
/// It is a *key*, not a path: the caller reads it and moves the conversation to
/// the app's own scratch directory, which the reader never typed. A NUL byte is
/// the one character no path can carry, so a row keyed by a directory the reader
/// typed can never be mistaken for this one.
pub const CHAT_WORKSPACE_KEY: &str = "\0chat";

/// The widest workspace column the session list reserves for itself: room for
/// the long names a checkout directory can have (`session-supervisor`), short
/// enough that the title keeps the row. A longer name is ellipsised rather than
/// allowed to push the dot out of its column.
const SESSION_WORKSPACE_MAX: usize = 20;

/// The cells ` · ` takes between the two columns of a session row's tail.
const SEPARATOR_WIDTH: usize = 3;

/// Which picker is open. The id is what `Overlay::Picker` carries and what the
/// hit regions name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Model,
    Theme,
    Sessions,
    Language,
    /// The reasoning ladder on its own (`/thinking`, `ctrl+t`).
    Thinking,
    /// The desktop composer's four approval tiers (`/mode`, `ctrl+s`).
    Approval,
    /// Every workspace this client has a conversation in, a row that creates
    /// one from the path typed into the search line, and a row that is a plain
    /// chat instead — no workspace at all (`ctrl+l`).
    Workspace,
}

impl PickerKind {
    pub const ALL: [PickerKind; 7] = [
        PickerKind::Model,
        PickerKind::Thinking,
        PickerKind::Approval,
        PickerKind::Workspace,
        PickerKind::Theme,
        PickerKind::Sessions,
        PickerKind::Language,
    ];

    /// The box's title.
    pub fn title(self, lang: Language) -> &'static str {
        t(
            lang,
            match self {
                Self::Model => Key::PickerTitleModel,
                Self::Theme => Key::PickerTitleTheme,
                Self::Sessions => Key::PickerTitleSessions,
                Self::Language => Key::PickerTitleLanguage,
                Self::Thinking => Key::PickerTitleThinking,
                Self::Approval => Key::PickerTitleApproval,
                Self::Workspace => Key::PickerTitleWorkspace,
            },
        )
    }

    /// The command that opens it — one spelling for the palette, the draft and
    /// the tests.
    pub fn command(self) -> &'static str {
        match self {
            Self::Model => "/model",
            Self::Theme => "/theme",
            Self::Sessions => "/sessions",
            Self::Language => "/lang",
            Self::Thinking => "/thinking",
            Self::Approval => "/mode",
            Self::Workspace => "/workspace",
        }
    }

    /// Older spellings that still open this menu. `/effort` was the thinking
    /// level's name before the chooser existed; it opens the same menu the
    /// palette lists.
    pub fn aliases(self) -> &'static [&'static str] {
        match self {
            Self::Thinking => &["/effort"],
            _ => &[],
        }
    }

    /// The picker a typed command opens, if any.
    pub fn from_command(text: &str) -> Option<Self> {
        // `args` is not this kind's business: `/model x` in the draft is still a
        // request for the model picker, and the picker is what applies it.
        let name = text.trim().trim_start_matches('/');
        let name = name.split_whitespace().next().unwrap_or("");
        Self::ALL.into_iter().find(|kind| {
            kind.command().trim_start_matches('/') == name
                || kind
                    .aliases()
                    .iter()
                    .any(|alias| alias.trim_start_matches('/') == name)
        })
    }

    /// The footer: what the keys do *here*.
    pub fn hint(self, lang: Language) -> &'static str {
        t(
            lang,
            match self {
                Self::Model => Key::PickerHintModel,
                Self::Theme => Key::PickerHintTheme,
                Self::Sessions => Key::PickerHintSessions,
                Self::Language => Key::PickerHintLanguage,
                Self::Thinking => Key::PickerHintThinking,
                Self::Approval => Key::PickerHintApproval,
                Self::Workspace => Key::PickerHintWorkspace,
            },
        )
    }

    /// The line under the search box while the list is empty.
    pub fn empty(self, lang: Language) -> &'static str {
        t(
            lang,
            match self {
                Self::Model => Key::PickerEmptyModel,
                Self::Theme => Key::PickerEmptyTheme,
                Self::Sessions => Key::PickerEmptySessions,
                Self::Language => Key::PickerEmptyLanguage,
                Self::Thinking => Key::PickerEmptyThinking,
                Self::Approval => Key::PickerEmptyApproval,
                Self::Workspace => Key::PickerEmptyWorkspace,
            },
        )
    }
}

/// The label a menu gives one approval mode — the desktop composer's own
/// wording, so the same four choices read the same in both clients.
pub fn approval_label(mode: ApprovalMode, lang: Language) -> &'static str {
    t(
        lang,
        match mode {
            ApprovalMode::Manual => Key::ModeManual,
            ApprovalMode::Sandbox => Key::ModeSandbox,
            ApprovalMode::Auto => Key::ModeAuto,
            ApprovalMode::Off => Key::ModeOff,
        },
    )
}

/// The one-line explanation beside a mode's label.
fn approval_detail(mode: ApprovalMode, lang: Language) -> &'static str {
    t(
        lang,
        match mode {
            ApprovalMode::Manual => Key::ModeManualDesc,
            ApprovalMode::Sandbox => Key::ModeSandboxDesc,
            ApprovalMode::Auto => Key::ModeAutoDesc,
            ApprovalMode::Off => Key::ModeOffDesc,
        },
    )
}

/// Do two paths name the same directory? Trailing separators and case (which a
/// Windows path spells freely) are the only differences worth erasing here;
/// anything cleverer would need the filesystem.
fn same_path(a: &str, b: &str) -> bool {
    let trim = |path: &str| path.trim().trim_end_matches(['/', '\\']).to_lowercase();
    !a.trim().is_empty() && trim(a) == trim(b)
}

/// One painted line of a picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerRow {
    /// A group heading — a provider's name. Not selectable: `↑`/`↓` step over
    /// it, and a click on it does nothing.
    Group { label: String, count: usize },
    /// A choice. `key` is what the caller applies (a model reference —
    /// `provider/id`, so a row names exactly one model — a palette id, a session
    /// id); `current` marks the row that is already in force.
    Item {
        key: String,
        label: String,
        detail: String,
        current: bool,
    },
    /// The reasoning slider (model picker, always the first selectable row).
    Slider { level: String, other: String },
}

/// One frame's worth of picker list: the rows to paint, the selectable row each
/// display line maps to, and the highlighted one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PickerView {
    pub rows: Vec<PickerRow>,
    /// For every display row, its selectable ordinal (`None` for a heading).
    ordinals: Vec<Option<usize>>,
    /// How many rows can be selected.
    pub selectable: usize,
    /// The widest ` detail ` column in this list, so every row's right-hand
    /// value starts in the same cell: a menu of explanations (the approval
    /// tiers) reads as a table only if its second column does.
    pub detail_column: usize,
}

impl PickerView {
    /// The selectable ordinal of a display row.
    pub fn ordinal(&self, display_index: usize) -> Option<usize> {
        self.ordinals.get(display_index).copied().flatten()
    }

    /// The row behind a selectable ordinal.
    pub fn selected(&self, ordinal: usize) -> Option<&PickerRow> {
        self.rows
            .iter()
            .enumerate()
            .find(|(index, _)| self.ordinal(*index) == Some(ordinal))
            .map(|(_, row)| row)
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

/// The picker's own state — the query, the highlight and the slider's position.
///
/// Not the rows: they are rebuilt from [`WorkbenchData`] every frame, so a list
/// that changes underneath an open picker (a model finishing a download, a
/// session appearing) is painted, not frozen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    pub kind: PickerKind,
    pub query: String,
    /// Highlighted selectable ordinal.
    pub index: usize,
    /// Slider position, as an index into [`Self::levels`] — the highlighted
    /// model's ring, never a crate-wide constant: two models can offer
    /// different sets, and the slider must only stand on a level the model
    /// actually accepts.
    pub effort: usize,
    /// The level ring the slider walks: the highlighted model's declared
    /// levels (default-first), or the legacy fallback for a model from an
    /// agent that predates `thinkingLevels`.
    levels: Vec<String>,
    /// The language this box's own chrome is read in, and which language is in
    /// force. Both are captured when the box opens, like `effort`, so the list a
    /// key moves through and the list that is painted agree on what is current.
    pub lang: Language,
    pub language: LanguagePreference,
}

impl Picker {
    /// Open on the row that is already in force, so `esc` after `enter`-less
    /// reading changes nothing and the reader lands where they were.
    pub fn new(
        kind: PickerKind,
        data: &WorkbenchData,
        theme_id: &str,
        lang: Language,
        language: LanguagePreference,
    ) -> Self {
        // The slider opens where the session actually is. `effort` is the
        // agent's own thinking level; with none reported (a fresh launchpad)
        // the model's default level is the honest starting point.
        let model = model_in_force(data, &listed_models(data, ""));
        let levels = model
            .map(ModelChoice::effective_thinking_levels)
            .unwrap_or_else(fallback_thinking_levels);
        let wanted = if data.effort.trim().is_empty() {
            model
                .and_then(|model| model.default_thinking_level.clone())
                .unwrap_or_default()
        } else {
            data.effort.clone()
        };
        let mut picker = Self {
            kind,
            query: String::new(),
            index: 0,
            effort: thinking_index_in(&levels, &wanted),
            levels,
            lang,
            language,
        };
        let view = picker.view(data, theme_id);
        picker.index = picker.current_ordinal(&view).unwrap_or(0);
        // The highlight lands on the model in force — take that model's ring,
        // not the one the slider opened on.
        picker.sync_levels(data);
        picker
    }

    /// The levels of the model the highlight stands on: a model row is that
    /// model, and the slider row is the model in force (the one above it).
    fn highlighted_levels(&self, data: &WorkbenchData) -> Vec<String> {
        let models = listed_models(data, &self.query);
        let model = if self.index == 0 {
            model_in_force(data, &models)
        } else {
            models.get(self.index - 1).copied()
        };
        model
            .map(ModelChoice::effective_thinking_levels)
            .unwrap_or_else(fallback_thinking_levels)
    }

    /// Re-ring the slider after the highlight moved: walk the newly highlighted
    /// model's levels, and clamp the old position into them (a model with fewer
    /// choices must not leave the slider past its last entry).
    fn sync_levels(&mut self, data: &WorkbenchData) {
        self.levels = self.highlighted_levels(data);
        self.effort = self.effort.min(self.levels.len().saturating_sub(1));
    }

    /// The ordinal of the row matching what is in force — the `✓` row.
    fn current_ordinal(&self, view: &PickerView) -> Option<usize> {
        view.rows
            .iter()
            .enumerate()
            .find(|(_, row)| matches!(row, PickerRow::Item { current: true, .. }))
            .and_then(|(display, _)| view.ordinal(display))
    }

    /// This frame's list. `theme_id` is the palette the surface is actually
    /// showing — the `✓` in the theme picker names it, not the app's idea of it
    /// (moving the highlight previews, so they differ while the picker is open).
    pub fn view(&self, data: &WorkbenchData, theme_id: &str) -> PickerView {
        rows(
            self.kind,
            data,
            &self.query,
            self.effort,
            &self.levels,
            theme_id,
            self.lang,
            self.language,
        )
    }

    /// The highlighted row, if the list has one.
    pub fn selected(&self, data: &WorkbenchData, theme_id: &str) -> Option<PickerRow> {
        let view = self.view(data, theme_id);
        view.selected(self.index).cloned()
    }

    /// Move the highlight by `delta` rows, clamped to the list.
    pub fn move_by(&mut self, delta: i32, data: &WorkbenchData) {
        let view = self.view(data, "");
        if view.selectable == 0 {
            self.index = 0;
            return;
        }
        let last = view.selectable - 1;
        let next = self.index as i32 + delta;
        self.index = next.clamp(0, last as i32) as usize;
        self.sync_levels(data);
    }

    /// `pageUp` / `pageDown`: a window's worth, clamped like a single step.
    pub fn page(&mut self, delta: i32, data: &WorkbenchData) {
        self.move_by(delta * 10, data);
    }

    /// The slider moved by `delta` levels (clamped: the ends of the highlighted
    /// model's ring, wrapping there would be a mystery).
    pub fn slide(&mut self, delta: i32) {
        if self.levels.is_empty() {
            return;
        }
        let last = self.levels.len() - 1;
        let next = self.effort as i32 + delta;
        self.effort = next.clamp(0, last as i32) as usize;
    }

    /// The level the slider stands on — what `enter` applies beside the model.
    pub fn level(&self) -> String {
        if self.levels.is_empty() {
            return DEFAULT_THINKING_LEVEL_NAME.to_string();
        }
        self.levels[self.effort.min(self.levels.len() - 1)].clone()
    }

    /// A printable character joins the incremental search and the highlight
    /// returns to the top of what is now listed.
    pub fn push(&mut self, ch: char, data: &WorkbenchData) {
        self.query.push(ch);
        self.index = 0;
        self.sync_levels(data);
    }

    pub fn backspace(&mut self, data: &WorkbenchData) {
        self.query.pop();
        self.index = 0;
        self.sync_levels(data);
    }
}

/// Build one frame's rows for `kind`, applying the incremental search.
///
/// `levels` is the slider's ring — the highlighted model's levels, decided by
/// [`Picker`] (a model that declares none falls back to the legacy six).
///
/// A heading survives only while the group under it has a match, so filtering
/// never leaves a provider title over an empty space.
// `kind`/`data`/search/slider/chrome are genuinely independent inputs: the
// picker passes its own state through, and the tests call it directly to check
// one frame's rows without building a `Picker`.
#[allow(clippy::too_many_arguments)]
pub fn rows(
    kind: PickerKind,
    data: &WorkbenchData,
    query: &str,
    effort: usize,
    levels: &[String],
    theme_id: &str,
    lang: Language,
    language: LanguagePreference,
) -> PickerView {
    let needle = query.trim().to_lowercase();
    let matches = |haystacks: &[&str]| {
        needle.is_empty()
            || haystacks
                .iter()
                .any(|hay| hay.to_lowercase().contains(&needle))
    };
    let mut rows: Vec<PickerRow> = Vec::new();
    match kind {
        PickerKind::Model => {
            let ticks = current_models(&data.model, &data.models);
            let current = levels
                .get(effort.min(levels.len().saturating_sub(1)))
                .cloned()
                .unwrap_or_default();
            rows.push(PickerRow::Slider {
                level: current.clone(),
                other: levels
                    .iter()
                    .filter(|level| **level != current)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" · "),
            });
            // Providers in the agent's own order: a regrouped list would move
            // models around between two opens of the same picker.
            let mut providers: Vec<&str> = Vec::new();
            for model in &data.models {
                if !providers.contains(&model.provider.as_str()) {
                    providers.push(&model.provider);
                }
            }
            for provider in providers {
                let group: Vec<&ModelChoice> = data
                    .models
                    .iter()
                    .filter(|model| model.provider == provider)
                    .filter(|model| model_matches(model, &needle))
                    .collect();
                if group.is_empty() {
                    continue;
                }
                rows.push(PickerRow::Group {
                    label: if provider.is_empty() {
                        t(lang, Key::PickerUngrouped).to_string()
                    } else {
                        provider.to_string()
                    },
                    count: group.len(),
                });
                for model in group {
                    let label = if model.label.trim().is_empty() {
                        model.id.clone()
                    } else {
                        model.label.clone()
                    };
                    rows.push(PickerRow::Item {
                        // The model and its provider travel together: two
                        // providers may offer one id, and a bare id is what the
                        // agent resolves to the wrong one of them.
                        key: model_reference(&model.provider, &model.id),
                        label,
                        detail: model_detail(model),
                        current: ticks
                            .iter()
                            .any(|(id, provider)| *id == model.id && *provider == model.provider),
                    });
                }
            }
        }
        PickerKind::Theme => {
            for palette in theme::PALETTES {
                let name = theme::label(palette.id);
                // The value on the right is the canvas, not "current": the `✓`
                // at the row's end already says which one is in force.
                let detail = if is_light(&palette) {
                    t(lang, Key::PickerCanvasLight).to_string()
                } else {
                    t(lang, Key::PickerCanvasDark).to_string()
                };
                if !matches(&[&name, palette.id]) {
                    continue;
                }
                rows.push(PickerRow::Item {
                    key: palette.id.to_string(),
                    label: name,
                    detail,
                    current: palette.id == theme_id,
                });
            }
        }
        PickerKind::Sessions => {
            // The tail is a two-column table, `workspace · age`, and the
            // columns are padded out *here* rather than by the painter: the
            // painter fits a row's whole tail into one cell, so a bare
            // `format!("{workspace} · {age}")` left the dot wherever the
            // workspace name happened to end, and `now` (three cells) against
            // `1m` (two) moved it again on the age side. Padding both to what
            // the listed rows need puts every dot in one column and every age
            // in the next, which is what makes the list scannable.
            let listed: Vec<&SessionRow> = data
                .sessions
                .iter()
                .filter(|session| matches(&[&session.title, &session.workspace, &session.id]))
                .collect();
            let workspace_column = listed
                .iter()
                .map(|session| width(&session.workspace))
                .max()
                .unwrap_or(0)
                .min(SESSION_WORKSPACE_MAX);
            let age_column = listed
                .iter()
                .map(|session| width(&session.age))
                .max()
                .unwrap_or(0);
            for session in listed {
                // The age keeps its column even where the workspace is missing:
                // `· 2h` reads as a name that went missing, so the separator is
                // left out and the age stands on its own.
                let age = align_right(&session.age, age_column);
                let detail = if session.workspace.trim().is_empty() {
                    let gap = if workspace_column == 0 {
                        0
                    } else {
                        workspace_column + SEPARATOR_WIDTH
                    };
                    format!("{}{age}", " ".repeat(gap))
                } else {
                    format!("{} · {age}", fit(&session.workspace, workspace_column))
                };
                rows.push(PickerRow::Item {
                    key: session.id.clone(),
                    label: session.title.clone(),
                    detail,
                    current: session.current,
                });
            }
        }
        // The reasoning ladder, one row per level the session's model offers,
        // `✓` where the session stands.
        PickerKind::Thinking => {
            let current = current_models(&data.model, &data.models);
            let levels = data
                .models
                .iter()
                .find(|model| {
                    current
                        .iter()
                        .any(|(id, provider)| *id == model.id && *provider == model.provider)
                })
                .map(ModelChoice::effective_thinking_levels)
                .unwrap_or_else(fallback_thinking_levels);
            let here = thinking_index_in(&levels, &data.effort);
            for (index, level) in levels.iter().enumerate() {
                if !matches(&[level]) {
                    continue;
                }
                rows.push(PickerRow::Item {
                    key: level.clone(),
                    label: level.clone(),
                    detail: String::new(),
                    current: index == here,
                });
            }
        }
        // The desktop composer's approval tiers, in its order and its wording.
        PickerKind::Approval => {
            let here = ApprovalMode::from_wire(&data.mode);
            for mode in ApprovalMode::ALL {
                let label = approval_label(mode, lang);
                if !matches(&[label, mode.as_str(), mode.badge()]) {
                    continue;
                }
                rows.push(PickerRow::Item {
                    key: mode.as_str().to_string(),
                    label: label.to_string(),
                    detail: approval_detail(mode, lang).to_string(),
                    current: here == Some(mode),
                });
            }
        }
        // Every workspace this client has a conversation in, then — once the
        // search line names a directory that is not one of them — a row that
        // switches to it. Enter on that row is "create a workspace here".
        //
        // Above the workspaces and below the typed path sits the one row that
        // is not a directory: a plain chat, the conversation nobody picked a
        // workspace for. It is what makes "I did not choose a workspace" a
        // choice the reader can make instead of one the menu omits.
        PickerKind::Workspace => {
            let cwd = data.session.cwd.as_str();
            // The tick follows the directory, and an exact path wins. The
            // fallback (the directory's own name) is for a surface that holds the
            // session's cwd in another spelling — `~/future-os` against
            // `/home/dev/future-os` — the same tail match the model picker uses
            // for a provider-less model id.
            let exact = data
                .workspaces
                .iter()
                .any(|workspace| same_path(&workspace.path, cwd));
            let cwd_name = cwd
                .trim()
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_lowercase();
            let typed = query.trim();
            if !typed.is_empty()
                && !data
                    .workspaces
                    .iter()
                    .any(|workspace| same_path(&workspace.path, typed))
            {
                rows.push(PickerRow::Item {
                    key: typed.to_string(),
                    label: i18n::render(lang, Key::PickerNewWorkspace, &[&typed]),
                    detail: String::new(),
                    current: false,
                });
            }
            // After the typed row, never before it: `enter` straight after
            // typing a path is "create this workspace", and a chat row above it
            // would answer that keystroke with a chat instead.
            let chat = t(lang, Key::WorkspaceChat);
            if matches(&[chat]) {
                rows.push(PickerRow::Item {
                    key: CHAT_WORKSPACE_KEY.to_string(),
                    label: chat.to_string(),
                    // Where the workspaces print the path they run in, this row
                    // says the one thing it has instead: no directory of its own.
                    detail: t(lang, Key::WorkspaceChatDetail).to_string(),
                    current: data.session.chat,
                });
            }
            for workspace in &data.workspaces {
                if !matches(&[&workspace.name, &workspace.path]) {
                    continue;
                }
                let current = if exact {
                    same_path(&workspace.path, cwd)
                } else {
                    !cwd_name.is_empty() && workspace.name.to_lowercase() == cwd_name
                };
                rows.push(PickerRow::Item {
                    key: workspace.path.clone(),
                    label: workspace.name.clone(),
                    // The path, not the conversation count: two checkouts can
                    // share a name, and the path is both what tells them apart
                    // and what "switch to this workspace" will run in.
                    detail: workspace.path.clone(),
                    current,
                });
            }
        }
        // Three rows, always: the languages are ours, not the agent's, so there
        // is nothing to fetch and nothing to filter out. A reader who picked one
        // can come back here to follow the system again.
        PickerKind::Language => {
            for preference in LanguagePreference::ALL {
                let label = preference.label(lang);
                if !matches(&[label, preference.as_wire()]) {
                    continue;
                }
                rows.push(PickerRow::Item {
                    key: preference.as_wire().to_string(),
                    label: label.to_string(),
                    // What picking it means right now: the row that defers to
                    // the locale names the bundle it currently resolves to.
                    detail: if preference == LanguagePreference::System {
                        preference.resolve().code().to_string()
                    } else {
                        String::new()
                    },
                    current: preference == language,
                });
            }
        }
    }
    let mut view = PickerView {
        rows,
        ordinals: Vec::new(),
        selectable: 0,
        detail_column: 0,
    };
    view.detail_column = view
        .rows
        .iter()
        .filter_map(|row| match row {
            PickerRow::Item { detail, .. } if !detail.is_empty() => Some(width(detail) + 2),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    // Assign the selectable ordinals in display order; a heading keeps `None`
    // so a key step and a click both skip it.
    let mut ordinals: Vec<Option<usize>> = Vec::with_capacity(view.rows.len());
    let mut selectable = 0usize;
    for row in &view.rows {
        match row {
            PickerRow::Group { .. } => ordinals.push(None),
            _ => {
                ordinals.push(Some(selectable));
                selectable += 1;
            }
        }
    }
    view.ordinals = ordinals;
    view.selectable = selectable;
    view
}

/// `1.0M ctx · off/low/high` — the capabilities that decide between two models.
///
/// The window goes through [`crate::workbench::widgets::short_count`], the same
/// compact form the status bar prints, so one model's size reads the same in
/// both places. The levels shown are the declared wire values with the implicit
/// `default` left out: it says "send nothing", not a capability. A model that
/// declares nothing is from an older agent, whose one useful fact is the level
/// it starts at.
fn model_detail(model: &ModelChoice) -> String {
    let mut parts: Vec<String> = Vec::new();
    if model.context_window > 0 {
        parts.push(format!(
            "{} ctx",
            crate::workbench::widgets::short_count(model.context_window)
        ));
    }
    match &model.thinking_levels {
        Some(levels) => {
            let offered: Vec<&str> = levels
                .iter()
                .map(String::as_str)
                .filter(|level| *level != DEFAULT_THINKING_LEVEL_NAME)
                .collect();
            if !offered.is_empty() {
                parts.push(format!("thinking {}", offered.join("/")));
            }
        }
        None if !model.thinking_level.trim().is_empty() => {
            parts.push(format!("thinking {}", model.thinking_level));
        }
        None => {}
    }
    parts.join(" · ")
}

/// Whether an already-lowercased search `needle` matches this model: its id,
/// label, provider, default level or any level it offers. Shared by the row
/// builder and [`Picker::highlighted_levels`] so the slider and the list can
/// never disagree about which rows are listed.
fn model_matches(model: &ModelChoice, needle: &str) -> bool {
    needle.is_empty()
        || model.id.to_lowercase().contains(needle)
        || model.label.to_lowercase().contains(needle)
        || model.provider.to_lowercase().contains(needle)
        || model.thinking_level.to_lowercase().contains(needle)
        || model
            .effective_thinking_levels()
            .iter()
            .any(|level| level.to_lowercase().contains(needle))
}

/// The models a picker currently lists, in the order the highlight steps
/// through them.
///
/// That is *not* `data.models` order: the picker groups rows by provider, so a
/// model whose provider first appears late is painted after every earlier
/// provider's models. The highlight ordinals count those painted rows, and the
/// slider reads its ring through the same sequence — one list, two readers, or
/// the slider would describe a different model than the one highlighted.
fn listed_models<'a>(data: &'a WorkbenchData, query: &str) -> Vec<&'a ModelChoice> {
    let needle = query.trim().to_lowercase();
    let mut providers: Vec<&str> = Vec::new();
    for model in &data.models {
        if !providers.contains(&model.provider.as_str()) {
            providers.push(model.provider.as_str());
        }
    }
    providers
        .into_iter()
        .flat_map(|provider| {
            data.models
                .iter()
                .filter(move |model| model.provider == provider)
        })
        .filter(|model| model_matches(model, &needle))
        .collect()
}

/// The model the surface is attached to, matched the same way the `✓` is (see
/// [`current_models`]); the first listed model when nothing is in force.
fn model_in_force<'a>(
    data: &'a WorkbenchData,
    listed: &[&'a ModelChoice],
) -> Option<&'a ModelChoice> {
    let current = current_models(&data.model, &data.models);
    current
        .iter()
        .find_map(|(id, provider)| {
            listed
                .iter()
                .find(|model| &model.id == id && &model.provider == provider)
                .copied()
        })
        .or_else(|| listed.first().copied())
}

/// Which rows are the model in force, as `(id, provider)` pairs.
///
/// The agent names a model with its provider (`future/deepseek-flash`), and two
/// providers may offer the same id (`future/deepseek-flash` and
/// `westlakehpc/deepseek-flash` are different models) — so an exact match wins
/// and the id-tail match is only the *fallback* for an agent that names the
/// model bare. Ticking on the tail alone ticked two rows at once against the
/// live agent.
fn current_models(current: &str, models: &[ModelChoice]) -> Vec<(String, String)> {
    let current = current.trim();
    if current.is_empty() {
        return Vec::new();
    }
    let exact = |model: &ModelChoice| {
        current.eq_ignore_ascii_case(&model.id)
            || current.eq_ignore_ascii_case(&format!("{}/{}", model.provider, model.id))
            || (model.provider.is_empty() && current.eq_ignore_ascii_case(&model.id))
    };
    let tail = |id: &str| id.rsplit('/').next().unwrap_or(id).to_lowercase();
    let mut matches: Vec<&ModelChoice> = models.iter().filter(|model| exact(model)).collect();
    if matches.is_empty() {
        let needle = tail(current);
        matches = models
            .iter()
            .filter(|model| tail(&model.id) == needle)
            .collect();
    }
    matches
        .into_iter()
        .map(|model| (model.id.clone(), model.provider.clone()))
        .collect()
}

/// A light canvas — the picker's one-word description of a theme it is not on.
fn is_light(palette: &Palette) -> bool {
    matches!(palette.id, "light" | "one-light")
}

/// One painted row, exactly `inner` columns wide.
///
/// `selected` is the highlight; the `✓` marks the value in force, which may be a
/// row the reader has stepped away from.
pub fn row_line(
    palette: &Palette,
    row: &PickerRow,
    selected: bool,
    inner: usize,
    lang: Language,
    detail_column: usize,
) -> String {
    match row {
        PickerRow::Group { label, count } => {
            let line = format!(
                " {}{}",
                palette.strong(palette.iris, label),
                palette.dim(&format!(" ({count})"))
            );
            fit(&palette.panel_row(&line, inner), inner)
        }
        PickerRow::Slider { level, other } => {
            // The slider stands on its level and shows the rest dim, so a
            // reader sees the whole range without stepping through it.
            let marker = if selected { "›" } else { " " };
            let level = format!("‹ {level} ›");
            let head = format!(
                " {marker} {}  {}",
                palette.strong(
                    if selected { palette.accent } else { palette.fg },
                    t(lang, Key::PickerEffort)
                ),
                palette.text(palette.amber, &level)
            );
            let rest = format!("  {}", palette.dim(other));
            let room = inner.saturating_sub(width(&head));
            let line = format!("{head}{}", fit(&rest, room));
            fit(&palette.panel_row(&line, inner), inner)
        }
        PickerRow::Item {
            label,
            detail,
            current,
            ..
        } => {
            let marker = if selected { "›" } else { " " };
            let tick = if *current {
                palette.text(palette.green, " ✓")
            } else {
                "  ".to_string()
            };
            let tick_width = 2;
            let detail = if detail.is_empty() {
                String::new()
            } else {
                format!(" {} ", detail)
            };
            // The list's own column when there is one, so a menu of explanations
            // lines up; never more than half the row, so the label keeps room.
            let detail_width = detail_column
                .max(width(&detail))
                .min(inner.saturating_sub(8));
            let detail = palette.dim(&fit(&detail, detail_width));
            // Label first, then the detail right-aligned: two rows of different
            // providers line their capability columns up.
            let room = inner.saturating_sub(3 + tick_width + detail_width);
            let painted_label = if selected {
                palette.strong(palette.fg, label)
            } else {
                palette.body(label)
            };
            let label = fit(&painted_label, room);
            let pad = inner.saturating_sub(3 + tick_width + width(&label) + detail_width);
            let line = format!(" {marker} {label}{}{detail}{tick}", " ".repeat(pad));
            fit(&palette.panel_row(&line, inner), inner)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rows the happy-path fixtures never make: a provider-less model with
    /// no display name, a search that excludes a whole group, a conversation
    /// with no workspace, and a filter that matches no level or tier at all.
    /// Each is a shape the agent can answer with, not a defensive arm.
    #[test]
    fn every_row_shape_survives_a_data_set_that_omits_its_parts() {
        let data = WorkbenchData {
            models: vec![
                crate::workbench::state::ModelChoice {
                    id: "bare-model".into(),
                    label: "   ".into(),
                    provider: String::new(),
                    ..Default::default()
                },
                crate::workbench::state::ModelChoice {
                    id: "other-model".into(),
                    label: "Other".into(),
                    provider: "p".into(),
                    ..Default::default()
                },
            ],
            sessions: vec![
                crate::workbench::state::SessionRow {
                    id: "s1".into(),
                    title: "no workspace".into(),
                    workspace: String::new(),
                    age: "2h".into(),
                    ..Default::default()
                },
                crate::workbench::state::SessionRow {
                    id: "s2".into(),
                    title: "filed".into(),
                    workspace: "future-os".into(),
                    age: "5m".into(),
                    ..Default::default()
                },
            ],
            workspaces: vec![crate::workbench::state::WorkspaceGroup {
                name: "future-os".into(),
                path: "/repo".into(),
                age: "5m".into(),
                session_ids: vec!["s2".into()],
            }],
            session: crate::workbench::state::SessionMeta {
                cwd: "/repo".into(),
                ..Default::default()
            },
            ..WorkbenchData::default()
        };
        let rows = |kind, query: &str| {
            super::rows(
                kind,
                &data,
                query,
                0,
                &["default".to_string()],
                "dark",
                Language::En,
                LanguagePreference::System,
            )
        };

        // A model the agent names neither by label nor by provider: the row is
        // still there, headed by the catalogue's "ungrouped" sentence and
        // labelled by its id.
        let models = rows(PickerKind::Model, "");
        let items: Vec<&PickerRow> = models
            .rows
            .iter()
            .filter(|row| matches!(row, PickerRow::Item { .. }))
            .collect();
        assert_eq!(items.len(), 2, "{:?}", models.rows);
        assert!(models.rows.iter().any(|row| matches!(
            row,
            PickerRow::Group { label, .. } if label == t(Language::En, Key::PickerUngrouped)
        )));
        assert!(models.rows.iter().any(
            |row| matches!(row, PickerRow::Item { key, label, .. } if key == "bare-model" && label == "bare-model")
        ));

        // A search that excludes every other model leaves one group, and one
        // that excludes everything leaves no headings at all.
        let filtered = rows(PickerKind::Model, "other");
        assert_eq!(
            filtered
                .rows
                .iter()
                .filter(|row| matches!(row, PickerRow::Group { .. }))
                .count(),
            1,
            "{:?}",
            filtered.rows
        );
        let nothing = rows(PickerKind::Model, "no-such-model");
        assert!(
            nothing
                .rows
                .iter()
                .all(|row| !matches!(row, PickerRow::Group { .. })),
            "a group with no match is dropped: {:?}",
            nothing.rows
        );

        // Themes: the light palettes say so on the right, and a query that names
        // only a dark palette filters them out.
        let light = rows(PickerKind::Theme, "light");
        assert!(!light.rows.is_empty(), "a light palette is selectable");
        assert!(light.rows.iter().any(|row| matches!(
            row,
            PickerRow::Item { detail, .. } if detail == t(Language::En, Key::PickerCanvasLight)
        )));
        let dark = rows(PickerKind::Theme, "dark");
        assert!(dark.rows.iter().all(|row| matches!(
            row,
            PickerRow::Item { detail, .. } if detail == t(Language::En, Key::PickerCanvasDark)
        )));

        // Sessions: the age keeps its column even for a conversation with no
        // workspace — with a workspace column and without one.
        let sessions = rows(PickerKind::Sessions, "");
        assert_eq!(sessions.rows.len(), 2, "{:?}", sessions.rows);
        let mut tails: Vec<String> = Vec::new();
        for row in &sessions.rows {
            if let PickerRow::Item { detail, .. } = row {
                tails.push(detail.clone());
            }
        }
        let first = format!("{:?}", tails[0]);
        assert!(
            tails[0].ends_with("2h") && !tails[0].contains(" · 2h"),
            "a missing workspace leaves the age on its own: {first}"
        );
        assert_eq!(tails[1].trim_end(), "future-os · 5m");
        // Every listed row without a workspace: the column is zero wide, so the
        // age stands alone with no padding at all.
        let bare = rows(PickerKind::Sessions, "no workspace");
        assert_eq!(bare.rows.len(), 1, "{:?}", bare.rows);
        assert!(
            matches!(&bare.rows[0], PickerRow::Item { detail, .. } if detail == "2h"),
            "a zero-width workspace column spends no separator: {:?}",
            bare.rows
        );

        // A filter that matches no level, and one that matches no tier: the
        // list has no items rather than one unlabelled row.
        for (kind, query) in [
            (PickerKind::Thinking, "no-such-level"),
            (PickerKind::Approval, "no-such-tier"),
            (PickerKind::Language, "no-such-language"),
        ] {
            let view = rows(kind, query);
            assert!(
                view.rows
                    .iter()
                    .all(|row| !matches!(row, PickerRow::Item { .. })),
                "{kind:?} listed something for {query:?}: {:?}",
                view.rows
            );
        }

        // The workspace list marks the row whose path is the session's own.
        let workspaces = rows(PickerKind::Workspace, "");
        assert!(workspaces.rows.iter().any(|row| matches!(
            row,
            PickerRow::Item { key, current, .. } if key == "/repo" && *current
        )));
    }

    // ─── the chrome every kind carries ─────────────────────────────────────

    /// Seven kinds, seven empty-list sentences: a box that has nothing to show
    /// says what it was looking for, and no two boxes say the same thing.
    #[test]
    fn every_picker_kind_has_its_own_empty_sentence() {
        let sentences: Vec<&'static str> = PickerKind::ALL
            .iter()
            .map(|kind| kind.empty(Language::En))
            .collect();
        for (kind, sentence) in PickerKind::ALL.iter().zip(&sentences) {
            assert!(!sentence.is_empty(), "{kind:?} has no empty-list sentence");
        }
        let mut unique = sentences.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(
            unique.len(),
            PickerKind::ALL.len(),
            "each kind needs its own sentence; got {sentences:?}"
        );
    }

    /// A list with no rows is empty, one with a row is not — the two answers
    /// the painter's placeholder hangs on.
    #[test]
    fn a_list_knows_whether_it_has_rows() {
        let none = PickerView::default();
        assert!(
            none.is_empty(),
            "a default list has no rows, {:?}",
            none.rows
        );
        let one = PickerView {
            rows: vec![PickerRow::Group {
                label: "group".to_string(),
                count: 0,
            }],
            ..PickerView::default()
        };
        assert!(!one.is_empty(), "a list with a heading is not empty");
    }

    /// A model that offers no thinking levels cannot be slid anywhere: the
    /// slider keeps its position and reads the legacy default instead of
    /// indexing an empty ring.
    #[test]
    fn a_slider_with_no_levels_stays_on_the_default() {
        let mut picker = Picker {
            kind: PickerKind::Thinking,
            query: String::new(),
            index: 0,
            effort: 0,
            levels: Vec::new(),
            lang: Language::En,
            language: LanguagePreference::System,
        };
        picker.slide(1);
        assert_eq!(picker.effort, 0, "an empty ring cannot move the slider");
        assert_eq!(
            picker.level(),
            DEFAULT_THINKING_LEVEL_NAME,
            "an empty ring reads the legacy default level"
        );
    }

    /// The tests below read the copy, so they pin the language: the surface's
    /// own default is English, and a case that asserted Chinese would otherwise
    /// be asserting the machine's locale.
    const LANG: Language = Language::Zh;
    use crate::workbench::state::{ModelChoice, SessionRow, WorkspaceGroup};
    use crate::workbench::theme::FUTURE_DARK;

    fn data() -> WorkbenchData {
        let mut data = WorkbenchData {
            model: "deepseek-flash".into(),
            effort: "medium".into(),
            ..WorkbenchData::default()
        };
        data.models = vec![
            ModelChoice {
                id: "deepseek-flash".into(),
                label: "deepseek-flash".into(),
                provider: "westlakehpc".into(),
                context_window: 1_000_000,
                thinking_level: "default".into(),
                thinking_levels: Some(
                    ["default", "off", "low", "medium", "high", "xhigh"]
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                ),
                default_thinking_level: Some("default".into()),
                is_default: true,
            },
            ModelChoice {
                id: "gpt-6-astra".into(),
                label: "gpt-6-astra".into(),
                provider: "azure".into(),
                context_window: 200_000,
                thinking_level: "default".into(),
                thinking_levels: Some(
                    ["default", "medium", "high"]
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                ),
                default_thinking_level: Some("default".into()),
                is_default: false,
            },
            // No declared list: an older agent's model, whose default level is
            // the only thinking fact the list has.
            ModelChoice {
                id: "Qwen".into(),
                label: "Qwen 3.8".into(),
                provider: "westlakehpc".into(),
                context_window: 0,
                thinking_level: String::new(),
                thinking_levels: None,
                default_thinking_level: None,
                is_default: false,
            },
        ];
        data.sessions = vec![
            SessionRow {
                id: "s1".into(),
                title: "修 parser".into(),
                workspace: "~/future-os".into(),
                age: "5m".into(),
                current: true,
                parent_id: None,
                streaming: false,
                created_at_ms: 0,
                pinned: false,
            },
            SessionRow {
                id: "s2".into(),
                title: "写文档".into(),
                workspace: "~/notes".into(),
                age: "3h".into(),
                current: false,
                parent_id: None,
                streaming: false,
                created_at_ms: 0,
                pinned: false,
            },
        ];
        data
    }

    /// "No workspace" is a row, not an absence. It sits under a typed path (so
    /// `enter` straight after typing still creates the directory) and above the
    /// workspaces, and it carries the `✓` while the conversation is a chat — the
    /// one choice the picker used to leave out, which left a reader wanting a
    /// plain conversation with nothing to press.
    #[test]
    fn the_workspace_picker_offers_a_plain_chat() {
        let mut data = data();
        data.workspaces = vec![WorkspaceGroup {
            name: "future-os".into(),
            path: "/home/dev/future-os".into(),
            age: "5m".into(),
            session_ids: vec!["s1".into()],
        }];
        let view = rows(
            PickerKind::Workspace,
            &data,
            "",
            0,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        let chat = PickerRow::Item {
            key: CHAT_WORKSPACE_KEY.into(),
            label: t(LANG, Key::WorkspaceChat).into(),
            detail: t(LANG, Key::WorkspaceChatDetail).into(),
            current: false,
        };
        assert_eq!(view.rows.first(), Some(&chat), "the chat leads the list");
        assert!(
            matches!(&view.rows[1], PickerRow::Item { label, .. } if label == "future-os"),
            "the workspaces follow it: {:?}",
            view.rows
        );

        // The tick follows the conversation: a chat ticks the chat row, and a
        // session in a workspace ticks its own row instead.
        data.session.chat = true;
        let view = rows(
            PickerKind::Workspace,
            &data,
            "",
            0,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        let ticked: Vec<&str> = view
            .rows
            .iter()
            .filter_map(|row| match row {
                PickerRow::Item {
                    label,
                    current: true,
                    ..
                } => Some(label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ticked, vec![t(LANG, Key::WorkspaceChat)]);

        // A path typed into the search line keeps the first row, and the chat
        // row steps out of its way: `enter` right after typing must create the
        // directory the reader just named, not start a chat.
        let typed = "/work/gamma";
        let view = rows(
            PickerKind::Workspace,
            &data,
            typed,
            0,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        assert_eq!(
            view.rows.first(),
            Some(&PickerRow::Item {
                key: typed.into(),
                label: i18n::render(LANG, Key::PickerNewWorkspace, &[&typed]),
                detail: String::new(),
                current: false,
            })
        );
        assert!(
            !view.rows.iter().any(|row| matches!(
                row,
                PickerRow::Item { key, .. } if key.as_str() == CHAT_WORKSPACE_KEY
            )),
            "a typed path filters the chat row out: {:?}",
            view.rows
        );
    }

    #[test]
    fn the_model_list_groups_by_provider_under_a_slider() {
        let view = rows(
            PickerKind::Model,
            &data(),
            "",
            1,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        // The slider is first and selectable, so `esc`-and-`↑` never hides it
        // behind twenty models.
        assert!(matches!(view.rows[0], PickerRow::Slider { .. }));
        assert_eq!(view.ordinal(0), Some(0));
        let groups: Vec<&str> = view
            .rows
            .iter()
            .filter_map(|row| match row {
                PickerRow::Group { label, .. } => Some(label.as_str()),
                _ => None,
            })
            .collect();
        // The agent's order, deduplicated.
        assert_eq!(groups, vec!["westlakehpc", "azure"]);
        // Headings are not selectable.
        let azure_group = view
            .rows
            .iter()
            .position(|row| matches!(row, PickerRow::Group { label, .. } if label == "azure"))
            .expect("azure heading");
        assert_eq!(view.ordinal(azure_group), None);
        // Three models + the slider.
        assert_eq!(view.selectable, 4);
        // The current model is ticked, under its provider.
        let current: Vec<&str> = view
            .rows
            .iter()
            .filter_map(|row| match row {
                PickerRow::Item {
                    label,
                    current: true,
                    ..
                } => Some(label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(current, vec!["deepseek-flash"]);
    }

    #[test]
    fn a_picker_opens_on_the_value_in_force() {
        let data = data();
        let picker = Picker::new(
            PickerKind::Model,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        assert_eq!(
            picker.selected(&data, ""),
            Some(PickerRow::Item {
                key: "westlakehpc/deepseek-flash".into(),
                label: "deepseek-flash".into(),
                detail: "1.0M ctx · thinking off/low/medium/high/xhigh".into(),
                current: true,
            })
        );
        // …and the slider opens where the session actually is.
        assert_eq!(picker.effort, 3);
        assert_eq!(picker.level(), "medium");

        let theme = Picker::new(
            PickerKind::Theme,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        assert_eq!(
            theme.selected(&data, "dark").map(|row| match row {
                PickerRow::Item { key, .. } => key,
                _ => String::new(),
            }),
            Some("dark".to_string())
        );
        let sessions = Picker::new(
            PickerKind::Sessions,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        assert_eq!(
            sessions.selected(&data, ""),
            Some(PickerRow::Item {
                key: "s1".into(),
                label: "修 parser".into(),
                detail: "~/future-os · 5m".into(),
                current: true,
            })
        );
    }

    #[test]
    fn two_providers_with_the_same_model_id_tick_only_the_one_in_force() {
        let models = vec![
            ModelChoice {
                id: "deepseek-flash".into(),
                provider: "future".into(),
                ..ModelChoice::default()
            },
            ModelChoice {
                id: "deepseek-flash".into(),
                provider: "westlakehpc".into(),
                ..ModelChoice::default()
            },
        ];
        // Measured against the live agent: a tail-only match ticked both rows.
        assert_eq!(
            current_models("future/deepseek-flash", &models),
            vec![("deepseek-flash".to_string(), "future".to_string())]
        );
        assert_eq!(
            current_models("westlakehpc/deepseek-flash", &models),
            vec![("deepseek-flash".to_string(), "westlakehpc".to_string())]
        );
        // A bare name is all an older agent gives us: the tail fallback ticks
        // the rows it could mean rather than none.
        assert_eq!(current_models("deepseek-flash", &models).len(), 2);
        assert!(current_models("", &models).is_empty());
        assert!(current_models("nope", &models).is_empty());
    }

    /// A row's key is what `enter` applies, so it has to name exactly one
    /// model. Keyed by the bare id, two providers offering `deepseek-flash`
    /// produced one key: the row that was picked and the model the agent set
    /// were decided by the agent's own order, not by the row.
    #[test]
    fn every_model_row_is_keyed_by_its_provider_and_id() {
        let mut data = data();
        let mut shared = data.models[0].clone();
        shared.provider = "future".into();
        data.models.insert(0, shared);
        // The session names its model with the provider, so exactly one of the
        // two shared-id rows is the one in force.
        data.model = "future/deepseek-flash".into();
        let view = rows(
            PickerKind::Model,
            &data,
            "",
            1,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        let items: Vec<(String, bool)> = view
            .rows
            .iter()
            .filter_map(|row| match row {
                PickerRow::Item { key, current, .. } => Some((key.clone(), *current)),
                _ => None,
            })
            .collect();
        // Providers in the agent's order, each model under its own heading.
        assert_eq!(
            items,
            vec![
                ("future/deepseek-flash".to_string(), true),
                ("westlakehpc/deepseek-flash".to_string(), false),
                ("westlakehpc/Qwen".to_string(), false),
                ("azure/gpt-6-astra".to_string(), false),
            ]
        );
    }

    #[test]
    fn a_provider_prefixed_model_name_still_ticks_its_row() {
        let mut data = data();
        data.model = "westlakehpc/deepseek-flash".into();
        let picker = Picker::new(
            PickerKind::Model,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        assert_eq!(picker.index, 1, "the tick row, not the slider");
        data.model = "future/deepseek-flash".into();
        assert_eq!(
            Picker::new(
                PickerKind::Model,
                &data,
                "dark",
                LANG,
                LanguagePreference::System
            )
            .index,
            1
        );
        // A model nothing matches opens on the first row rather than nowhere.
        data.model = "nope".into();
        assert_eq!(
            Picker::new(
                PickerKind::Model,
                &data,
                "dark",
                LANG,
                LanguagePreference::System
            )
            .index,
            0
        );
    }

    #[test]
    fn the_search_filters_rows_and_drops_an_empty_group_with_its_heading() {
        let data = data();
        let view = rows(
            PickerKind::Model,
            &data,
            "gpt",
            1,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        // Slider, then azure alone: westlakehpc has no match and its heading
        // goes with it.
        assert_eq!(view.rows.len(), 3, "{:?}", view.rows);
        let groups: Vec<&str> = view
            .rows
            .iter()
            .filter_map(|row| match row {
                PickerRow::Group { label, .. } => Some(label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(groups, vec!["azure"]);
        // Matching is case-insensitive and sees the label too.
        let by_label = rows(
            PickerKind::Model,
            &data,
            "QWEN 3.8",
            1,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        assert_eq!(by_label.selectable, 2, "slider + Qwen");
        // Nothing matches: the box says so instead of painting an empty frame.
        assert!(
            rows(
                PickerKind::Model,
                &data,
                "zzz",
                1,
                &fallback_thinking_levels(),
                "",
                LANG,
                LanguagePreference::System
            )
            .rows
            .len()
                == 1
        );
    }

    #[test]
    fn the_highlight_steps_over_headings_and_stops_at_the_ends() {
        let data = data();
        let mut picker = Picker::new(
            PickerKind::Model,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        picker.index = 0;
        // 0 → 1 is the slider to the first model: one step, no heading pause.
        picker.move_by(1, &data);
        assert_eq!(picker.index, 1);
        picker.move_by(1, &data);
        assert_eq!(picker.index, 2);
        // Stepping down across the azure heading lands on the azure model.
        picker.move_by(1, &data);
        assert_eq!(
            picker.selected(&data, ""),
            Some(PickerRow::Item {
                key: "azure/gpt-6-astra".into(),
                label: "gpt-6-astra".into(),
                detail: "200.0k ctx · thinking medium/high".into(),
                current: false,
            })
        );
        // The end is the end.
        picker.move_by(1, &data);
        picker.move_by(10, &data);
        assert_eq!(picker.index, 3);
        picker.move_by(-100, &data);
        assert_eq!(picker.index, 0);
        // A page is a page.
        picker.page(1, &data);
        assert_eq!(picker.index, 3);
        picker.page(-1, &data);
        assert_eq!(picker.index, 0);
    }

    #[test]
    fn the_slider_walks_the_highlighted_models_levels_and_never_wraps() {
        let data = data();
        let mut picker = Picker::new(
            PickerKind::Model,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        // deepseek-flash declares default, off, low, medium, high, xhigh.
        assert_eq!(picker.effort, 3, "the session's medium");
        picker.slide(1);
        assert_eq!(picker.level(), "high");
        picker.slide(10);
        assert_eq!(picker.level(), "xhigh");
        assert_eq!(picker.effort, 5);
        picker.slide(-10);
        assert_eq!(picker.level(), "default");
        // The row shows the level it stands on and the rest of the range.
        let view = picker.view(&data, "");
        match &view.rows[0] {
            PickerRow::Slider { level, other } => {
                assert_eq!(level, "default");
                assert!(other.starts_with("off"), "{other}");
                assert!(!other.contains("default"), "{other}");
            }
            other => panic!("{other:?}"),
        }
    }

    /// The slider is per-model: stepping onto a model with fewer levels clamps
    /// the position into its list instead of leaving it past the end.
    #[test]
    fn the_slider_clamps_when_the_highlight_moves_to_another_model() {
        let data = data();
        let mut picker = Picker::new(
            PickerKind::Model,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        // Walk deepseek-flash to its last level (index 5 of 6).
        picker.slide(10);
        assert_eq!(picker.level(), "xhigh");

        // Qwen comes from an older agent and declares nothing: the legacy
        // fallback ring (default followed by the six) stands in for it, so the
        // index is still in range.
        picker.move_by(1, &data);
        assert!(matches!(
            picker.selected(&data, ""),
            Some(PickerRow::Item { ref key, .. }) if key == "westlakehpc/Qwen"
        ));
        let fallback = fallback_thinking_levels();
        assert_eq!(picker.level(), fallback[5]);

        // gpt-6-astra declares only three levels: the stale index clamps to its
        // last one.
        picker.move_by(1, &data);
        assert!(matches!(
            picker.selected(&data, ""),
            Some(PickerRow::Item { ref key, .. }) if key == "azure/gpt-6-astra"
        ));
        assert_eq!(picker.effort, 2);
        assert_eq!(picker.level(), "high");

        // Back onto Qwen: the clamped index stays where it was (2 → minimal).
        picker.move_by(-1, &data);
        assert_eq!(picker.effort, 2);
        assert_eq!(picker.level(), fallback[2]);
    }

    #[test]
    fn typing_narrows_the_list_and_backspace_widens_it_again() {
        let data = data();
        let mut picker = Picker::new(
            PickerKind::Sessions,
            &data,
            "dark",
            LANG,
            LanguagePreference::System,
        );
        for ch in "文档".chars() {
            picker.push(ch, &data);
        }
        assert_eq!(picker.query, "文档");
        assert_eq!(picker.index, 0, "a new query starts at the top");
        let view = picker.view(&data, "");
        assert_eq!(view.selectable, 1);
        assert_eq!(
            view.selected(0).map(|row| match row {
                PickerRow::Item { key, .. } => key.clone(),
                _ => String::new(),
            }),
            Some("s2".to_string())
        );
        picker.backspace(&data);
        picker.backspace(&data);
        assert_eq!(picker.view(&data, "").selectable, 2);
    }

    /// The right-hand tail of a session row is a table of two columns — the
    /// workspace, then the age — so every dot sits in one cell and every age
    /// ends in the next. Ages differ in width (`now` is three cells, `1m` two),
    /// which is what put the dot in a different place on every row before.
    #[test]
    fn session_rows_line_their_dots_and_ages_up() {
        let mut data = data();
        let session =
            |id: &str, title: &str, workspace: &str, age: &str, current: bool| SessionRow {
                id: id.into(),
                title: title.into(),
                workspace: workspace.into(),
                age: age.into(),
                current,
                parent_id: None,
                streaming: false,
                created_at_ms: 0,
                pinned: false,
            };
        data.sessions = vec![
            session("s1", "会话总管", "session-supervisor", "1m", false),
            session("s2", "修 parser", "future-os", "now", true),
            // A plain chat has no workspace, so it shows its age alone: a dot
            // with nothing in front of it reads as a lost name.
            session("s3", "三金五金", "", "2h", false),
        ];
        let view = rows(
            PickerKind::Sessions,
            &data,
            "",
            0,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        let plain: Vec<String> = view
            .rows
            .iter()
            .map(|row| {
                crate::utils::strip_ansi_codes(&row_line(
                    &FUTURE_DARK,
                    row,
                    false,
                    60,
                    LANG,
                    view.detail_column,
                ))
            })
            .collect();
        assert_eq!(plain.len(), 3, "{plain:?}");
        // Columns, not byte offsets: a CJK title is two cells per character.
        let column = |line: &str, index: usize| crate::workbench::ansi::width(&line[..index]);
        // The dot in one column for the rows that have something to separate…
        let dot = |line: &str| line.find('·').map(|index| column(line, index));
        assert_eq!(dot(&plain[0]), dot(&plain[1]), "{plain:?}");
        assert!(dot(&plain[0]).is_some(), "{plain:?}");
        // …and absent from the one that does not, while its age still lands in
        // the age column.
        assert_eq!(dot(&plain[2]), None, "{plain:?}");
        let ends: Vec<usize> = plain
            .iter()
            .zip(["1m", "now", "2h"])
            .map(|(line, age)| {
                let start = line.find(age).expect(age);
                column(line, start) + crate::workbench::ansi::width(age)
            })
            .collect();
        assert!(
            ends.windows(2).all(|pair| pair[0] == pair[1]),
            "ages end in one column: {ends:?} in {plain:?}"
        );
    }

    #[test]
    fn a_row_is_exactly_the_width_it_was_given() {
        let data = data();
        let view = rows(
            PickerKind::Model,
            &data,
            "",
            3,
            &fallback_thinking_levels(),
            "",
            LANG,
            LanguagePreference::System,
        );
        for inner in [1usize, 4, 12, 30, 48, 68] {
            for (index, row) in view.rows.iter().enumerate() {
                for selected in [false, true] {
                    let line = row_line(&FUTURE_DARK, row, selected, inner, LANG, 0);
                    assert_eq!(
                        crate::workbench::ansi::width(&line),
                        inner,
                        "row {index} at {inner}: {line:?}"
                    );
                }
            }
        }
        // And the same for the other two kinds.
        for kind in [PickerKind::Theme, PickerKind::Sessions] {
            let view = rows(
                kind,
                &data,
                "",
                0,
                &fallback_thinking_levels(),
                "dark",
                LANG,
                LanguagePreference::System,
            );
            for row in &view.rows {
                assert_eq!(
                    crate::workbench::ansi::width(&row_line(&FUTURE_DARK, row, true, 40, LANG, 0)),
                    40
                );
            }
        }
    }

    #[test]
    fn a_context_window_reads_in_the_space_a_row_has() {
        // The same compact form the status bar prints.
        assert_eq!(crate::workbench::widgets::short_count(1_000_000), "1.0M");
        assert_eq!(crate::workbench::widgets::short_count(200_000), "200.0k");
        assert_eq!(crate::workbench::widgets::short_count(4_096), "4.1k");
        // A declared list shows its wire values; the implicit `default` is not
        // a capability and is left out.
        let declared = ModelChoice {
            context_window: 1_000_000,
            thinking_levels: Some(
                ["default", "off", "low", "max"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
            ..ModelChoice::default()
        };
        assert_eq!(model_detail(&declared), "1.0M ctx · thinking off/low/max");
        // Only the implicit default: nothing to say.
        let default_only = ModelChoice {
            thinking_levels: Some(vec!["default".into()]),
            ..ModelChoice::default()
        };
        assert_eq!(model_detail(&default_only), "");
        // An older agent's model has no declaration; the level it starts at is
        // the only thinking fact left.
        let legacy = ModelChoice {
            thinking_level: "high".into(),
            ..ModelChoice::default()
        };
        assert_eq!(model_detail(&legacy), "thinking high");
        // A model with no window and no thinking facts says nothing rather than
        // printing ` · `.
        let bare = ModelChoice {
            id: "m".into(),
            label: String::new(),
            provider: String::new(),
            context_window: 0,
            thinking_level: String::new(),
            thinking_levels: None,
            default_thinking_level: None,
            is_default: false,
        };
        assert_eq!(model_detail(&bare), "");
    }

    #[test]
    fn the_commands_that_open_a_picker_are_one_spelling() {
        for kind in PickerKind::ALL {
            assert_eq!(PickerKind::from_command(kind.command()), Some(kind));
            assert_eq!(
                PickerKind::from_command(&format!(" {} ", kind.command())),
                Some(kind)
            );
            assert_eq!(
                PickerKind::from_command(&format!("{} extra", kind.command())),
                Some(kind)
            );
        }
        assert_eq!(PickerKind::from_command("/help"), None);
        assert_eq!(PickerKind::from_command(""), None);
        assert_eq!(PickerKind::from_command("/"), None);
    }
}
