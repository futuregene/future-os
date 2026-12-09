//! The workbench's data model.
//!
//! This is the contract's §5 `WorkbenchData`, kept dumb on purpose: plain
//! structs with no I/O. Whatever fills them — the demo builder today, the agent
//! adapter next — produces this one shape, and the screen paints from it. That
//! is what lets the whole surface be rendered and tested without an agent, and
//! what keeps the drawing code from growing a second source of truth for "how
//! many sessions are there".

use crate::workbench::files::FileTree;
use crate::workbench::i18n::{t, Key, Language};
use crate::workbench::image_view::ImagePixels;
use crate::workbench::syntax;

/// Who the session is: the facts the header and the launchpad print.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionMeta {
    /// Empty means "no session yet" — which is exactly the launchpad state.
    pub id: String,
    pub title: String,
    pub cwd: String,
    /// Is `cwd` one of the app's own scratch directories rather than a
    /// workspace the reader chose — a plain chat, the one the rail files under
    /// 对话会话? The workspace picker ticks its "no workspace" row with it and
    /// the launchpad's chip names the chat instead of the directory's last
    /// segment, because `agent/workspace` is not a name a reader would
    /// recognise as theirs.
    pub chat: bool,
    /// Short git branch name, or empty outside a repository.
    pub branch: String,
}

/// Usage figures for the status bar and the usage panel.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UsageData {
    pub ctx_used: u64,
    pub ctx_total: u64,
    pub cost: f64,
    /// Cache hit rate, 0..=100.
    pub cache_pct: u8,
    /// Prompt tokens the session has been billed for, cumulative across its
    /// requests. This is the provider's `prompt_tokens`, so the cached reads
    /// below are *part of* it — that is what makes the hit rate checkable by
    /// eye (`cache_read_tokens / input_tokens`).
    pub input_tokens: u64,
    /// Completion tokens the session has been billed for, cumulative.
    pub output_tokens: u64,
    /// The cached share of `input_tokens`, cumulative.
    pub cache_read_tokens: u64,
    /// Output tokens per second of the run in flight (0 when idle).
    pub tps: f64,
}

impl UsageData {
    /// Context pressure as a fraction, clamped to 0..=1 (a model that reports a
    /// window of 0 must not divide by zero).
    pub fn context_fraction(&self) -> f64 {
        if self.ctx_total == 0 {
            0.0
        } else {
            (self.ctx_used as f64 / self.ctx_total as f64).clamp(0.0, 1.0)
        }
    }
}

/// One conversation in the sidebar's session panel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    /// The workspace it is filed under, by name (`future-os`) — the rail and
    /// the session picker are too narrow for a path, and the path is the
    /// group's identity rather than the row's label.
    pub workspace: String,
    pub parent_id: Option<String>,
    /// How long ago it was last active (`5m`, `3h`). The rail's list order is
    /// this same fact numerically: `Live::data` hands the rows over most
    /// recently spoken first (see `panels::rows_with` for the `活跃` stretch,
    /// which is the one exception).
    pub age: String,
    /// When the conversation was created, in ms — the `活跃` stretch's order.
    ///
    /// `Live::data` resolves it: an agent that predates `createdAtMs` sends 0,
    /// and the activity stamp stands in so a stretch of running conversations
    /// still has an order instead of being a page of ties.
    pub created_at_ms: i64,
    /// The session the workbench is attached to.
    pub current: bool,
    /// The agent reports a run in flight in this conversation — the row draws
    /// the spinner, and `最近` files it under 活跃.
    ///
    /// The desktop's rail shows the same fact from its own run ledger; the TUI
    /// has only what `list_sessions` reports, which is a live per-session flag
    /// on the agent (`is_streaming`), so a run another client started shows up
    /// here too — as long as the list is re-read while it runs (see
    /// `run::SESSIONS_POLL`).
    pub streaming: bool,
    /// The reader pinned this conversation (`/pin`, the 置顶 section of 工作区).
    ///
    /// A pin names a conversation, not the directory it ran in: the agent has
    /// no such flag, so this is this client's own choice, held in
    /// `settings.json` (`pinnedSessions`) and filed into the rail's 置顶 block by
    /// [`crate::workbench::panels::rows_with`].
    pub pinned: bool,
}

/// One workspace in the 工作区 tab: a directory several conversations are filed
/// under, as the desktop's rail groups them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceGroup {
    /// The heading's text (the directory's own name).
    pub name: String,
    /// The directory, which is the group's identity — two checkouts can share a
    /// name.
    pub path: String,
    /// How long ago anything in it was refreshed (`5m`, `3h`).
    pub age: String,
    /// The conversations filed under it, most recently refreshed first.
    pub session_ids: Vec<String>,
}

/// One model the `/model` picker offers.
///
/// The agent's `list_models` answers with a flat list of these (see
/// `rpc::types::ModelInfo`); the picker groups them by `provider`, so the
/// provider has to travel with the row rather than be re-derived from the model
/// id (a provider is not always its id's prefix).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelChoice {
    pub id: String,
    /// Display name; falls back to the id when the agent names none.
    pub label: String,
    pub provider: String,
    /// Context window in tokens (0 when the agent reported none).
    pub context_window: u64,
    /// The level the agent starts a conversation with on this model
    /// (`thinkingLevel`; `"default"` on a current agent, the legacy
    /// `"high"`/`"off"` on an older one).
    pub thinking_level: String,
    /// The levels this model accepts, exactly as the agent declared them: the
    /// implicit [`DEFAULT_THINKING_LEVEL_NAME`] first, then wire values sent
    /// verbatim. `None` is an agent that predates the field entirely (an older
    /// agent, whose models fall back to the legacy six levels); `Some([])` never
    /// happens on a current agent, which always sends at least `["default"]`.
    pub thinking_levels: Option<Vec<String>>,
    /// The level the agent starts a conversation at on this model, already
    /// clamped to [`Self::thinking_levels`]. `None` on an older agent.
    pub default_thinking_level: Option<String>,
    /// Is this the agent's *default* model — the one a session created without
    /// asking for a model gets (`isDefault` in `list_models`, resolved by the
    /// same function `new_session` uses)? The launchpad names it while nothing
    /// is staged, so the chip and the session agree.
    pub is_default: bool,
}

impl ModelChoice {
    /// The levels the picker offers for this model, in display order.
    ///
    /// A current agent's declaration is taken as-is (it is already
    /// default-first). An older agent never sent one, so the legacy six levels
    /// are offered with the implicit `default` in front — the shape every
    /// current model has. The empty list a current agent cannot send is
    /// normalized to the implicit `default` alone.
    pub fn effective_thinking_levels(&self) -> Vec<String> {
        effective_thinking_levels(self.thinking_levels.as_deref())
    }

    /// True for a model listed by an agent that predates `thinkingLevels`: the
    /// level vocabulary is the legacy six, and `default` must not travel on the
    /// wire (see [`legacy_wire_thinking_level`]).
    pub fn is_legacy_thinking(&self) -> bool {
        self.thinking_levels.is_none()
    }

    /// The level to actually send for this model. An older agent does not know
    /// the reserved `default`, so it is mapped to the legacy fallback
    /// (`medium`); a current agent receives the level verbatim.
    pub fn wire_thinking_level(&self, level: &str) -> String {
        if self.is_legacy_thinking() {
            legacy_wire_thinking_level(level).to_string()
        } else {
            level.to_string()
        }
    }
}

/// The stable reference for a model: `provider/id` where there is a provider.
///
/// A catalog id is provider-local even when it happens to contain a slash, so
/// the provider is prefixed rather than inferred from the id. This is the
/// spelling the desktop and phone clients send, and the one the picker applies:
/// a bare id is ambiguous the moment two providers offer it — the agent
/// resolves it against its own order (user-defined `models.json` entries before
/// the built-in catalogue), so `deepseek-flash` picked from `future` silently
/// became `westlakehpc/deepseek-flash`.
pub fn model_reference(provider: &str, id: &str) -> String {
    if provider.is_empty() {
        id.to_string()
    } else {
        format!("{provider}/{id}")
    }
}

/// The reserved level meaning "send no thinking/effort parameter at all".
///
/// It is implicit on a current agent: every model's declared list starts with
/// it, it is never stored in `models.json`, and it is the fallback for a level
/// the model does not offer.
pub const DEFAULT_THINKING_LEVEL_NAME: &str = "default";

/// Level names the product has translations for. Not a wire vocabulary: a model
/// may declare any other string (`max` included) and it is sent verbatim. These
/// six are the legacy fallback an older agent's models run on.
pub const KNOWN_THINKING_LEVELS: [&str; 6] = ["off", "minimal", "low", "medium", "high", "xhigh"];

/// Level names the CLI accepts besides the legacy six: the reserved `default`
/// (`--thinking default` asks for the provider default) and the wire value
/// `max` (a model may declare it; the agent clamps anything it does not offer).
pub const EXTRA_THINKING_LEVELS: [&str; 2] = [DEFAULT_THINKING_LEVEL_NAME, "max"];

/// Whether `level` is a spelling `--thinking` / `--model id:level` accepts: the
/// legacy six, the reserved `default`, or `max`. A model may declare any other
/// string and the TUI sends it verbatim from a picker — this only governs what
/// a user can type on the command line.
pub fn is_valid_thinking_level(level: &str) -> bool {
    EXTRA_THINKING_LEVELS.contains(&level) || KNOWN_THINKING_LEVELS.contains(&level)
}

/// The level vocabulary for a model that declared none (an agent that predates
/// `thinkingLevels`): the implicit `default` followed by the legacy six.
pub fn fallback_thinking_levels() -> Vec<String> {
    std::iter::once(DEFAULT_THINKING_LEVEL_NAME.to_string())
        .chain(KNOWN_THINKING_LEVELS.iter().map(|level| level.to_string()))
        .collect()
}

/// The levels a model offers, from what the agent declared.
///
/// `None` — the field is absent, i.e. an older agent — falls back to
/// [`fallback_thinking_levels`]. `Some([])` is normalized to the implicit
/// `default` alone: a current agent always declares at least that, and a
/// picker with an empty ring would have nowhere to stand.
pub fn effective_thinking_levels(declared: Option<&[String]>) -> Vec<String> {
    match declared {
        None => fallback_thinking_levels(),
        Some([]) => vec![DEFAULT_THINKING_LEVEL_NAME.to_string()],
        Some(levels) => levels.to_vec(),
    }
}

/// The position of `level` in `levels`, matched case-insensitively; an unknown
/// level starts at the top of the ring (`default`), so a slider always has a
/// defined place to stand.
pub fn thinking_index_in(levels: &[String], level: &str) -> usize {
    levels
        .iter()
        .position(|known| known.eq_ignore_ascii_case(level.trim()))
        .unwrap_or(0)
}

/// The next level in a model's ring.
///
/// A level inside the ring advances to the one after it, wrapping; an unknown
/// current level (nothing staged yet) starts the ring at its first entry, which
/// is always `default`. `None` when the ring has no entries.
pub fn next_thinking_level(levels: &[String], current: &str) -> Option<String> {
    let current = current.trim();
    if current.is_empty() {
        return levels.first().cloned();
    }
    match levels
        .iter()
        .position(|level| level.eq_ignore_ascii_case(current))
    {
        Some(index) => Some(levels[(index + 1) % levels.len()].clone()),
        None => levels.first().cloned(),
    }
}

/// The wire value for `level` on a model from an older agent.
///
/// An older agent does not offer the reserved `default` and rejects (or
/// misreads) it, so the contract's legacy fallback is sent instead: `medium`.
pub fn legacy_wire_thinking_level(level: &str) -> &str {
    if level
        .trim()
        .eq_ignore_ascii_case(DEFAULT_THINKING_LEVEL_NAME)
    {
        // `medium` is the legacy six's fallback (the contract's "default medium").
        "medium"
    } else {
        level
    }
}

/// One skill the `/` palette offers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillRow {
    pub name: String,
    pub description: String,
}

/// What the input box holds. The editor itself lives in `Live`; this snapshot
/// keeps all renderers free of editing and I/O.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputView {
    pub text: String,
    pub cursor: usize,
    /// Shown while `text` is empty.
    pub placeholder: String,
    #[doc(hidden)]
    pub editor: super::editor::EditorState,
}

impl InputView {
    pub fn from_editor(editor: super::editor::EditorState, placeholder: String) -> Self {
        Self {
            text: editor.text().to_string(),
            cursor: editor.cursor(),
            placeholder,
            editor,
        }
    }
    /// Keyboard navigation uses the last rendered width; this fallback is only
    /// for input arriving before the first frame.
    pub fn editor_width(&self, frame_width: u16) -> usize {
        (frame_width as usize).saturating_sub(44).clamp(8, 76)
    }
}

impl InputView {
    /// Insert `insert` at the cursor and leave the cursor after it.
    pub fn insert(&mut self, insert: &str) {
        let at = self.cursor.min(self.text.len());
        // Never split a multi-byte character: a cursor can only be reported in
        // the middle of one by a stale client, and slicing there would panic.
        let at = floor_char_boundary(&self.text, at);
        self.text.insert_str(at, insert);
        self.cursor = at + insert.len();
    }

    /// Delete the character before the cursor.
    pub fn backspace(&mut self) {
        let at = floor_char_boundary(&self.text, self.cursor.min(self.text.len()));
        if at == 0 {
            return;
        }
        let start = self.text[..at]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
        self.text.replace_range(start..at, "");
        self.cursor = start;
    }

    pub fn move_left(&mut self) {
        let at = floor_char_boundary(&self.text, self.cursor.min(self.text.len()));
        self.cursor = self.text[..at]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
    }

    pub fn move_right(&mut self) {
        let at = floor_char_boundary(&self.text, self.cursor.min(self.text.len()));
        self.cursor = self.text[at..]
            .char_indices()
            .nth(1)
            .map(|(index, _)| at + index)
            .unwrap_or(self.text.len());
    }
}

fn floor_char_boundary(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// What the agent is doing right now — the activity row's source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivityKind {
    #[default]
    Idle,
    /// The reader's line is on screen and on its way to the agent, and no
    /// acknowledgement has come back yet. Distinct from `Thinking` because
    /// nothing has started thinking at this point: what the row owes the
    /// reader is the wait *it* caused, however long the machine takes to
    /// answer.
    Sending,
    Thinking,
    Tool,
    Streaming,
    /// A manual compaction holds the session: the agent is writing the
    /// handoff summary, and nothing can be sent until the checkpoint lands.
    Compacting,
}

impl ActivityKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Sending => "sending",
            Self::Thinking => "thinking",
            Self::Tool => "tool",
            Self::Streaming => "streaming",
            Self::Compacting => "compacting",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Activity {
    pub kind: ActivityKind,
    /// Free-form detail (`read src/main.rs`).
    pub detail: String,
    pub elapsed_secs: u64,
    pub tools: usize,
}

impl Activity {
    /// Is the spinner supposed to spin? A still screen must not burn frames.
    pub fn is_busy(&self) -> bool {
        self.kind != ActivityKind::Idle
    }
}

/// The panels a surface can paint.
///
/// Two of them are the rail's tabs ([`Self::TABS`]), and both list
/// *conversations*: everything the rail shows is true for the whole agent.
/// [`Self::Files`] is not a tab any more — a workspace tree belongs to the
/// conversation on screen, so it is its own session-scoped overlay
/// (`Overlay::Files`). It keeps a `PanelId` because the tree's painter is keyed
/// by one and the overlay paints the same rows at another area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelId {
    /// Every conversation by when it was refreshed — the default landing panel.
    #[default]
    Recent,
    /// The same conversations filed the way the desktop's rail files them.
    Workspaces,
    /// The workspace as a tree: directories open and close, files preview.
    Files,
}

impl PanelId {
    /// The panels the rail's tab strip offers, in tab order.
    ///
    /// Every key that walks tabs (`shift+←/→` anywhere,
    /// [`Action::PanelPrev`](super::preferences::Action::PanelPrev)) walks this
    /// list, so 文件 cannot be reached by stepping past 工作区 — the panel has its
    /// own door (`/files`, its own shortcut, the header's button). The plain
    /// arrows are the caret's, never the tab strip's, even while the rail has
    /// the keys: the prompt stays on screen and a reader standing in it reads
    /// `←`/`→` as movement inside their draft.
    pub const TABS: [PanelId; 2] = [PanelId::Recent, PanelId::Workspaces];

    /// Every panel id, tabs first. The scroll slots are indexed by this, so the
    /// file tree's offset has a home even though no tab shows it.
    pub const ALL: [PanelId; 3] = [PanelId::Recent, PanelId::Workspaces, PanelId::Files];

    /// The tab label.
    pub fn label(self, lang: Language) -> &'static str {
        t(
            lang,
            match self {
                Self::Recent => Key::TabRecent,
                Self::Workspaces => Key::TabWorkspaces,
                Self::Files => Key::FilesTitle,
            },
        )
    }

    /// The stable id used in hit regions and `/panel` arguments.
    pub fn id(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::Workspaces => "workspaces",
            Self::Files => "files",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|panel| panel.id().eq_ignore_ascii_case(id))
            // The old panel names keep working where they still mean something:
            // `sessions` is the list 最近 shows, and the rest of the five-panel
            // vocabulary is a way of asking for the file.
            .or(match id.to_ascii_lowercase().as_str() {
                "sessions" | "session" => Some(Self::Recent),
                "workspace" | "todo" | "jobs" | "usage" | "skills" => Some(Self::Workspaces),
                "file" | "tree" | "explorer" => Some(Self::Files),
                _ => None,
            })
    }

    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|panel| *panel == self)
            .unwrap_or(0)
    }

    /// The neighbouring tab, wrapping. Stepping from [`Self::Files`] (which no
    /// tab strip holds) lands on the first tab rather than nowhere.
    pub fn next(self) -> Self {
        Self::TABS[(self.tab_index() + 1) % Self::TABS.len()]
    }

    pub fn previous(self) -> Self {
        let count = Self::TABS.len();
        Self::TABS[(self.tab_index() + count - 1) % count]
    }

    /// This panel's place in [`Self::TABS`]; `0` for a panel that is not one.
    fn tab_index(self) -> usize {
        Self::TABS
            .iter()
            .position(|panel| *panel == self)
            .unwrap_or(0)
    }
}

/// Everything the workbench paints.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkbenchData {
    pub fusion_enabled: Option<bool>,
    pub version: String,
    pub connected: bool,
    pub session: SessionMeta,
    pub model: String,
    pub effort: String,
    /// The approval mode the session runs under, as the agent spells it
    /// (`manual` | `sandbox` | `auto` | `off`) — the desktop composer's own four
    /// chips, not a fifth TUI-only vocabulary. There is no separate "permission
    /// level" here: the desktop exposes none either, and a control nobody else
    /// has is an invented option.
    pub mode: String,
    pub usage: UsageData,
    /// The conversations, most recently refreshed first. Both panels read this
    /// one list; 工作区 only adds the filing.
    pub sessions: Vec<SessionRow>,
    /// The workspace groups 工作区 files them under, most recently worked on
    /// first. This is the *filing*, which knows nothing about pins: 工作区 draws
    /// a pinned conversation in 置顶 instead of under its heading, and 最近
    /// draws it where it always would (see `panels::filed_sessions`).
    pub workspaces: Vec<WorkspaceGroup>,
    /// Conversations that belong to no workspace — the desktop's plain chats.
    /// Session ids, in the same order as `sessions`. A pinned one is drawn in
    /// 置顶 by 工作区, like a pinned conversation in a workspace.
    pub chats: Vec<String>,
    /// Every model the agent offers, in the agent's order. The `/model` picker
    /// groups them by provider; an empty list is a picker that says so.
    pub models: Vec<ModelChoice>,
    /// The installed skills, for the `/` palette's skill half.
    pub skills: Vec<SkillRow>,
    /// Already-rendered ANSI rows of the conversation (see `ChatArea`). The
    /// workbench never parses markdown itself: the same renderer the inline TUI
    /// uses produces these, so a reply looks the same in both.
    ///
    /// Shared rather than owned: one keystroke composes the frame several times
    /// and a long transcript must not be copied for each pass.
    pub messages: std::sync::Arc<[String]>,
    /// The transcript's own `tab` stops: the rows that open something — a
    /// settled reply's folded process, a burst of work, a tool call's body, a
    /// reasoning block's text (see `chat_area::RowStop`). Rows are indexes into
    /// `messages`, which is why they travel with it: the walk, the highlight
    /// and the click regions have to name the same lines the frame painted.
    pub row_stops: Vec<crate::components::chat_area::RowStop>,
    pub input: InputView,
    pub activity: Activity,
    /// A manual compaction is running and the agent will refuse a prompt until
    /// it commits (`session_busy`). The composer says so in its title and
    /// `enter` leaves the draft alone instead of sending into that refusal.
    pub compacting: bool,
    /// A failed request or command, shown in place of the hint row until
    /// something succeeds. Distinct from the transcript: it is about the
    /// surface's own last action, not part of the conversation.
    pub notice: Option<String>,
    /// The agent's authoritative queued runs, in its queue order.
    pub queue: Vec<QueuedPrompt>,
    /// Submissions this surface has handed over that the agent's queue does not
    /// list yet, oldest first — the band's tail rows.
    ///
    /// The agent is the authority on its queue, but naming a run costs a round
    /// trip, and the reader's line has already left the composer. Holding it
    /// here keeps it in the band without claiming it is one of the agent's rows:
    /// nothing here can be recalled, because there is no run to recall yet.
    pub queued_awaiting: Vec<String>,
    /// Increases when transcript content changes; lets the view preserve a
    /// reader's position without guessing from activity labels.
    pub revision: u64,
    /// Mouse capture can be released for native selection/copy.
    pub mouse_capture: bool,
    /// The pending approval, including the agent's curated risk/action data.
    pub approval: Option<ApprovalView>,
    /// Read-only git working-tree review.
    pub diff: Option<DiffView>,
    /// The messages a `/fork` can stop after, in transcript order: every
    /// question and every answer the session has persisted (`get_fork_entries`).
    pub fork_points: Vec<ForkPoint>,
    /// Read-only git worktree list.
    pub worktrees: Vec<WorktreeView>,
    /// The `/git` panel: log, refs, working tree and stashes.
    pub git: Option<GitView>,
    /// Files a `@` mention can name, relative to the session's working
    /// directory. Filled by the adapter once per directory; empty disables the
    /// menu's file half rather than suggesting nothing.
    pub files: Vec<String>,
    /// The 文件 panel's tree of the session workspace.
    pub tree: FileTree,
    /// What the preview box is showing, if it is open — written by the adapter
    /// when the reader asks for a file, read by the surface to paint it.
    pub preview: Option<PreviewView>,
}

/// What the preview box holds: a picture's pixels, a document's text, or the
/// reason there is nothing to show.
///
/// The pixels travel with the frame rather than being re-read per paint: a
/// zoom is a redraw of the same bytes, and decoding on every keypress would
/// make `+` feel like a disk seek.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewView {
    /// The driver has asked for the bytes and is waiting for them. Keeping this
    /// as state is what lets the box open immediately instead of freezing the
    /// frame until a large picture has been decoded.
    Loading {
        path: String,
    },
    Image {
        path: String,
        pixels: ImagePixels,
    },
    /// Markdown is kept as its source and rendered by the box, so the heading
    /// levels follow the theme in force like the transcript does.
    Markdown {
        path: String,
        text: std::sync::Arc<str>,
    },
    Text {
        path: String,
        /// The file's lines, already split and — for a language this build
        /// knows — classified into coloured runs (`syntax::highlight`), so the
        /// box paints a line without scanning it again on every frame.
        ///
        /// Shared rather than owned: the adapter rebuilds this data once per
        /// event and once per frame, and a 500 KB preview is not something to
        /// copy that often.
        lines: std::sync::Arc<[syntax::Line]>,
        /// The file was longer than the preview cap.
        truncated: bool,
    },
    Unavailable {
        path: String,
        reason: String,
    },
}

impl PreviewView {
    /// The path this preview is about — what the box's title names.
    pub fn path(&self) -> &str {
        match self {
            Self::Loading { path }
            | Self::Image { path, .. }
            | Self::Markdown { path, .. }
            | Self::Text { path, .. }
            | Self::Unavailable { path, .. } => path,
        }
    }

    /// The last path segment, for a title that fits the box.
    pub fn name(&self) -> &str {
        let path = self.path();
        let trimmed = path.trim_end_matches(['/', '\\']);
        trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ApprovalView {
    pub request_id: String,
    pub tool: String,
    pub kind: String,
    pub risk: String,
    pub title: String,
    pub summary: String,
    pub action: String,
    pub requested_action: String,
    pub sandbox_boundary: String,
    /// Agent-suggested path/access rules for this run's workspace.
    pub rules: Vec<AllowRule>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AllowRule {
    pub path: String,
    pub access: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffView {
    pub files: Vec<super::diff_review::DiffFile>,
    pub selected: usize,
    pub patch: String,
    pub error: Option<String>,
}

/// Whose message a `/fork` point is: the reader's or the model's.
///
/// The picker lists both, because "fork after this message" means the same
/// thing either way — the child ends with the message the reader picked. The
/// role is only what the row is labelled by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ForkRole {
    /// A question the reader asked.
    #[default]
    User,
    /// An answer the model wrote.
    Assistant,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForkPoint {
    pub id: String,
    pub role: ForkRole,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeView {
    pub path: String,
    pub label: String,
    pub description: String,
    pub current: bool,
}

/// Which tab of the `/git` panel is showing.
///
/// The order is the order the tabs are painted in and the order the number keys
/// select, so the two cannot drift apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GitSection {
    /// `git log --graph`: commits, newest first.
    #[default]
    Commits,
    /// Branches, remote-tracking branches and tags.
    Refs,
    /// The working tree: tracked edits and untracked files.
    Status,
    /// `git stash list`.
    Stash,
    /// The repository's checkouts — `git worktree list`. `enter` moves the
    /// session's workspace to the chosen one, so the other tabs read it.
    Worktrees,
    /// Local branches, with the current one marked. `enter` narrows the log to
    /// the chosen branch — entering its line of work without leaving the
    /// checkout alone.
    Branches,
}

impl GitSection {
    /// Every section, in tab order.
    pub const ALL: [GitSection; 6] = [
        Self::Commits,
        Self::Refs,
        Self::Status,
        Self::Stash,
        Self::Worktrees,
        Self::Branches,
    ];
}

/// What one field of a `/git` row *is*, so the painter colours it by meaning
/// instead of by position: an empty field is dropped from [`GitRow::pieces`],
/// so `pieces[2]` is a sha only on the rows that happen to have a date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GitKind {
    /// A subject, a path, a stash message: the row's body text.
    #[default]
    Plain,
    /// A branch, remote or tag name.
    Ref,
    /// A commit's decorations — `HEAD -> main, origin/main, tag: v1`.
    Decoration,
    /// A short object id.
    Sha,
    /// A date, an author, upstream tracking counts: a note beside the body.
    Meta,
}

/// One painted line of the `/git` list.
///
/// `key` is what the row *is* (`abc1234`, `refs/heads/main`, `src/a.rs`,
/// `stash@{0}`) and what the detail pane loads. A row without one is painted
/// but never selected — a drawing, not an object — so the cursor can step over
/// it: no section produces one today (every row of the log carries a commit),
/// and the rule is what keeps a section that adds one from breaking `enter`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitRow {
    pub key: Option<String>,
    /// The columns left of the gutter, one padded cell each: a commit's
    /// date-time and then its committer, in fixed widths so the graph lines up
    /// under them (the id is not here — the detail pane beside the list already
    /// names the whole commit). The painter draws them joined by two spaces and
    /// drops them from the right as the pane narrows, so a column is shown whole
    /// or not at all.
    pub columns: Vec<String>,
    /// The gutter before the fields: the log's graph (`●─┐ `, `│ ● `), a badge
    /// (`● `), a porcelain status (`M `), a stash number (`#0 `).
    pub prefix: String,
    /// The row's fields, most important first — a narrow box drops the tail
    /// whole rather than cutting a field in half.
    pub pieces: Vec<String>,
    /// What each of `pieces` is, in the same order. Shorter than `pieces` (or
    /// empty) reads as [`GitKind::Plain`], which is what a caller that only has
    /// text — a test, a demo — can honestly say.
    pub kinds: Vec<GitKind>,
}

impl GitRow {
    /// The kind of `pieces[index]`, [`GitKind::Plain`] past the end of `kinds`.
    pub fn kind(&self, index: usize) -> GitKind {
        self.kinds.get(index).copied().unwrap_or_default()
    }
}

/// The `/git` panel's content: one section's rows plus the selected row's
/// detail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitView {
    /// The repository's name, for the box title.
    pub repo: String,
    pub section: GitSection,
    pub rows: Vec<GitRow>,
    /// Which row's detail is loaded. A beat behind the cursor while a reload is
    /// in flight, which is why the surface keeps its own cursor.
    pub selected: usize,
    pub detail: Vec<String>,
    /// The revision the log is filtered to (`feature`, a tag, a sha).
    pub filter: Option<String>,
    /// Whether the log continues past the last row: pressing down (or paging)
    /// there reads the next one. Only the commits tab can say yes.
    pub more: bool,
    /// Where the log's page on screen stopped: the read of the next page starts
    /// there rather than at the top of the history, so a deep page costs what the
    /// first one did — and its rows continue these lanes. Empty for a section
    /// that is not the log, and on the last page.
    pub cursor: String,
    /// The read failed; painted in place of the list.
    pub error: Option<String>,
}

impl GitView {
    /// Can the row at `index` be selected?
    pub fn selectable(&self, index: usize) -> bool {
        self.rows.get(index).is_some_and(|row| row.key.is_some())
    }

    /// The first selectable row at or after `from`, or the last one before it
    /// when stepping backwards. `0` when there is nothing selectable.
    pub fn nearest(&self, from: usize, forward: bool) -> usize {
        if self.rows.is_empty() {
            return 0;
        }
        let from = from.min(self.rows.len() - 1);
        if forward {
            (from..self.rows.len())
                .find(|index| self.selectable(*index))
                .or_else(|| self.last())
                .unwrap_or(0)
        } else {
            (0..=from)
                .rev()
                .find(|index| self.selectable(*index))
                .or_else(|| self.first())
                .unwrap_or(0)
        }
    }

    /// One selectable row past `from` in `direction` (+1 / -1), stopping at the
    /// last selectable row: a row that is only a drawing is stepped over, and
    /// running off the end leaves the cursor where it was.
    pub fn step(&self, from: usize, direction: isize) -> usize {
        if self.rows.is_empty() {
            return 0;
        }
        let from = from.min(self.rows.len() - 1);
        // Starting on a drawing (a section switch can land there): find the
        // nearest real row first, or the walk below would report it back.
        let index = if self.selectable(from) {
            from
        } else {
            self.nearest(from, direction > 0)
        };
        let mut probe = index;
        loop {
            let next = probe as isize + direction;
            if next < 0 || next as usize >= self.rows.len() {
                return index;
            }
            probe = next as usize;
            if self.selectable(probe) {
                return probe;
            }
        }
    }

    pub fn first(&self) -> Option<usize> {
        (0..self.rows.len()).find(|index| self.selectable(*index))
    }

    pub fn last(&self) -> Option<usize> {
        (0..self.rows.len())
            .rev()
            .find(|index| self.selectable(*index))
    }

    /// The row a page key lands on: `page` selectable rows past `from`.
    pub fn page(&self, from: usize, page: usize, forward: bool) -> usize {
        let mut index = from;
        for _ in 0..page.max(1) {
            let next = self.step(index, if forward { 1 } else { -1 });
            if next == index {
                break;
            }
            index = next;
        }
        index
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueuedPrompt {
    pub run_id: String,
    pub text: String,
}

impl WorkbenchData {
    /// Is this the launchpad (no session attached yet)?
    pub fn on_launchpad(&self) -> bool {
        self.session.id.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `/git` cursor only ever lands on rows that name something: the log's
    /// graph continuations are painted, never selected, and the ends clamp.
    #[test]
    fn the_git_cursor_skips_rows_that_are_only_drawing() {
        let row = |key: Option<&str>| GitRow {
            key: key.map(str::to_string),
            columns: Vec::new(),
            prefix: String::new(),
            pieces: Vec::new(),
            kinds: Vec::new(),
        };
        let view = GitView {
            rows: vec![
                row(Some("a")),
                row(None),
                row(None),
                row(Some("b")),
                row(Some("c")),
                row(None),
            ],
            ..GitView::default()
        };
        assert_eq!(view.step(0, 1), 3, "two graph rows in a row are skipped");
        assert_eq!(view.step(3, -1), 0);
        assert_eq!(view.step(4, 1), 4, "the last selectable row clamps");
        assert_eq!(view.step(0, -1), 0);
        assert_eq!(view.first(), Some(0));
        assert_eq!(view.last(), Some(4));
        assert_eq!(view.page(0, 2, true), 4);
        assert_eq!(view.page(4, 2, false), 0, "two selectable rows back");
        // A row asked for by index lands on the next thing that can be
        // entered, whichever side it is on.
        assert_eq!(view.nearest(1, true), 3);
        assert_eq!(view.nearest(5, true), 4);

        // An empty section has no cursor to place.
        let empty = GitView::default();
        assert_eq!(empty.step(0, 1), 0);
        assert_eq!(empty.first(), None);
        assert!(!empty.selectable(0));
    }

    fn input(text: &str, cursor: usize) -> InputView {
        InputView {
            text: text.into(),
            cursor,
            placeholder: String::new(),
            editor: Default::default(),
        }
    }

    #[test]
    fn editing_respects_multibyte_boundaries() {
        let mut view = input("中文", 1); // a byte inside the first character
        view.insert("x");
        assert_eq!(view.text, "x中文");
        assert_eq!(view.cursor, 1);

        // A cursor on a character boundary deletes the character before it…
        let mut view = input("中文", 3);
        view.backspace();
        assert_eq!(view.text, "文");
        assert_eq!(view.cursor, 0);
        // …and one reported inside a character floors to the boundary, so it
        // deletes nothing rather than half a glyph.
        let mut view = input("中文", 1);
        view.backspace();
        assert_eq!(view.text, "中文");
    }

    #[test]
    fn the_cursor_walks_characters_not_bytes() {
        let mut view = input("a中b", 0);
        view.move_right();
        assert_eq!(view.cursor, 1);
        view.move_right();
        assert_eq!(view.cursor, 4);
        view.move_right();
        assert_eq!(view.cursor, 5);
        view.move_right();
        assert_eq!(view.cursor, 5, "right stops at the end");
        view.move_left();
        assert_eq!(view.cursor, 4);
    }

    #[test]
    fn inserting_at_the_end_of_a_long_draft_keeps_the_cursor_after_it() {
        let mut view = input("", 0);
        for ch in "hello".chars() {
            view.insert(&ch.to_string());
        }
        assert_eq!(view.text, "hello");
        assert_eq!(view.cursor, 5);
    }

    #[test]
    fn panels_cycle_in_the_contracts_order() {
        assert_eq!(PanelId::ALL.len(), 3);
        // Only the two conversation lists are tabs: 文件 is its own overlay, so
        // no tab key steps onto it.
        assert_eq!(PanelId::TABS, [PanelId::Recent, PanelId::Workspaces]);
        assert_eq!(PanelId::Recent.next(), PanelId::Workspaces);
        assert_eq!(PanelId::Workspaces.next(), PanelId::Recent);
        assert_eq!(PanelId::Recent.previous(), PanelId::Workspaces);
        assert_eq!(PanelId::Files.next(), PanelId::Workspaces);
        for panel in PanelId::ALL {
            assert_eq!(PanelId::parse(panel.id()), Some(panel));
            assert_eq!(PanelId::parse(&panel.id().to_uppercase()), Some(panel));
        }
        // The panel names the surface used to have still resolve: a `/panel
        // sessions` from habit lands somewhere real rather than nowhere.
        assert_eq!(PanelId::parse("sessions"), Some(PanelId::Recent));
        assert_eq!(PanelId::parse("workspace"), Some(PanelId::Workspaces));
        assert_eq!(PanelId::parse("files"), Some(PanelId::Files));
        assert_eq!(PanelId::parse("nope"), None);
    }

    #[test]
    fn an_empty_session_is_the_launchpad() {
        let mut data = WorkbenchData::default();
        assert!(data.on_launchpad());
        data.session.id = "s1".into();
        assert!(!data.on_launchpad());
    }

    #[test]
    fn the_thinking_levels_fallback_is_default_plus_the_legacy_six() {
        assert_eq!(KNOWN_THINKING_LEVELS.len(), 6);
        assert_eq!(KNOWN_THINKING_LEVELS[0], "off");
        assert_eq!(KNOWN_THINKING_LEVELS[5], "xhigh");
        let fallback = fallback_thinking_levels();
        assert_eq!(fallback.len(), 7);
        assert_eq!(fallback[0], DEFAULT_THINKING_LEVEL_NAME);
        assert_eq!(
            fallback[1..].iter().map(String::as_str).collect::<Vec<_>>(),
            KNOWN_THINKING_LEVELS.to_vec()
        );
        // An absent declaration (an older agent) is the fallback…
        assert_eq!(effective_thinking_levels(None), fallback);
        // …a declared list is taken as-is…
        let declared = vec![
            DEFAULT_THINKING_LEVEL_NAME.to_string(),
            "off".to_string(),
            "max".to_string(),
        ];
        assert_eq!(effective_thinking_levels(Some(&declared)), declared);
        // …and the empty list only a buggy agent could send becomes the
        // implicit default alone, never an empty ring.
        assert_eq!(
            effective_thinking_levels(Some(&[])),
            vec![DEFAULT_THINKING_LEVEL_NAME.to_string()]
        );
        for (index, level) in fallback.iter().enumerate() {
            assert_eq!(thinking_index_in(&fallback, level), index);
            assert_eq!(thinking_index_in(&fallback, &level.to_uppercase()), index);
        }
        // A level an older agent invented starts at the top of the ring.
        assert_eq!(thinking_index_in(&fallback, ""), 0);
        assert_eq!(thinking_index_in(&fallback, "galaxy-brain"), 0);
    }

    #[test]
    fn the_cli_accepts_default_and_max_on_top_of_the_legacy_six() {
        for level in KNOWN_THINKING_LEVELS
            .iter()
            .copied()
            .chain(["default", "max"])
        {
            assert!(is_valid_thinking_level(level), "{level}");
        }
        // Not a level name, so a model id containing a colon stays whole.
        assert!(!is_valid_thinking_level("beta"));
        assert!(!is_valid_thinking_level(""));
        assert!(!is_valid_thinking_level("Default"), "the wire is lowercase");
    }

    #[test]
    fn the_ring_walks_forward_and_wraps() {
        let levels = fallback_thinking_levels();
        assert_eq!(
            next_thinking_level(&levels, DEFAULT_THINKING_LEVEL_NAME).as_deref(),
            Some("off")
        );
        assert_eq!(
            next_thinking_level(&levels, "medium").as_deref(),
            Some("high")
        );
        assert_eq!(
            next_thinking_level(&levels, "xhigh").as_deref(),
            Some(DEFAULT_THINKING_LEVEL_NAME),
            "the ring wraps"
        );
        // An unset or unknown level starts the ring at its first entry, which is
        // `default`: that is the level a launchpad begins at.
        assert_eq!(
            next_thinking_level(&levels, "").as_deref(),
            Some(DEFAULT_THINKING_LEVEL_NAME)
        );
        assert_eq!(
            next_thinking_level(&levels, "galaxy-brain").as_deref(),
            Some(DEFAULT_THINKING_LEVEL_NAME)
        );
        assert_eq!(next_thinking_level(&[], "medium"), None);
    }

    #[test]
    fn the_reserved_default_never_travels_to_an_older_agent() {
        let current = ModelChoice {
            thinking_levels: Some(vec![
                DEFAULT_THINKING_LEVEL_NAME.to_string(),
                "high".to_string(),
            ]),
            ..ModelChoice::default()
        };
        assert_eq!(current.wire_thinking_level("default"), "default");
        assert_eq!(current.wire_thinking_level("high"), "high");
        assert!(!current.is_legacy_thinking());

        let legacy = ModelChoice::default();
        assert!(legacy.is_legacy_thinking());
        assert_eq!(legacy.wire_thinking_level("default"), "medium");
        assert_eq!(legacy.wire_thinking_level("high"), "high");
        assert_eq!(legacy.wire_thinking_level("max"), "max");
    }

    #[test]
    fn a_zero_context_window_does_not_divide_by_zero() {
        assert_eq!(UsageData::default().context_fraction(), 0.0);
        let usage = UsageData {
            ctx_used: 6_900,
            ctx_total: 1_000_000,
            ..Default::default()
        };
        assert!((usage.context_fraction() - 0.0069).abs() < 1e-9);
        // A model that reports more used than total still draws a full bar.
        let over = UsageData {
            ctx_used: 20,
            ctx_total: 10,
            ..Default::default()
        };
        assert_eq!(over.context_fraction(), 1.0);
    }

    #[test]
    fn only_a_busy_activity_spins() {
        assert!(!Activity::default().is_busy());
        let thinking = Activity {
            kind: ActivityKind::Thinking,
            ..Default::default()
        };
        assert!(thinking.is_busy());
        assert_eq!(thinking.kind.label(), "thinking");
    }

    // ─── references, labels and the repository walk ────────────────────────

    /// A catalog id is provider-local even when it contains a slash: the
    /// reference always prefixes the provider, and an empty one adds nothing.
    #[test]
    fn a_model_reference_prefixes_its_provider_and_nothing_else() {
        assert_eq!(
            model_reference("future", "deepseek-flash"),
            "future/deepseek-flash",
            "a catalogue id gets its provider prefix"
        );
        assert_eq!(
            model_reference("", "gpt-4"),
            "gpt-4",
            "an id with no provider is sent as it is"
        );
    }

    /// Every activity kind names itself, and each name is its own: the status
    /// row is read, not decoded.
    #[test]
    fn every_activity_kind_names_itself() {
        for kind in [
            ActivityKind::Idle,
            ActivityKind::Sending,
            ActivityKind::Thinking,
            ActivityKind::Tool,
            ActivityKind::Streaming,
            ActivityKind::Compacting,
        ] {
            let label = kind.label();
            assert!(!label.is_empty(), "{kind:?} has no label");
        }
        assert_eq!(ActivityKind::Compacting.label(), "compacting");
        assert_eq!(ActivityKind::Tool.label(), "tool");
    }

    /// The input view starts from an editor's own text and cursor, so the first
    /// frame after a restore shows the draft rather than an empty box.
    #[test]
    fn an_input_view_starts_from_the_editors_text_and_cursor() {
        let mut editor = crate::workbench::editor::EditorState::default();
        editor.paste("draft");
        let view = InputView::from_editor(editor, "say something".to_string());
        assert_eq!(view.text, "draft", "the draft's text is carried over");
        assert_eq!(view.cursor, 5, "the cursor lands after the text");
        assert_eq!(view.placeholder, "say something");
    }

    /// The editor's width is the frame's, minus the box's own chrome, with a
    /// floor and a ceiling so a tiny or huge window still gets a usable box.
    #[test]
    fn the_editor_width_is_the_frame_less_its_chrome() {
        let view = InputView::default();
        assert_eq!(
            view.editor_width(120),
            76,
            "a wide frame caps the box at 76"
        );
        assert_eq!(view.editor_width(60), 16, "a mid frame takes the remainder");
        assert_eq!(
            view.editor_width(10),
            8,
            "a tiny frame keeps the 8-column floor"
        );
    }

    /// Each panel tab has its own label, read in the box's language.
    #[test]
    fn every_panel_tab_has_its_own_label() {
        let labels: Vec<&'static str> = PanelId::ALL
            .iter()
            .map(|panel| panel.label(Language::En))
            .collect();
        for (panel, label) in PanelId::ALL.iter().zip(&labels) {
            assert!(!label.is_empty(), "{panel:?} has no label");
        }
        assert_eq!(
            PanelId::Files.label(Language::En),
            crate::workbench::i18n::t(Language::En, crate::workbench::i18n::Key::FilesTitle),
            "the files tab is the file panel's own title"
        );
    }

    /// A repository list is walked over its drawings: a graph continuation row
    /// has no key, so `nearest` and `step` pass it by, and running off either
    /// end lands on the last real row rather than nowhere.
    #[test]
    fn the_repository_walk_skips_rows_with_no_object() {
        let row = |key: Option<&str>| GitRow {
            key: key.map(str::to_string),
            columns: Vec::new(),
            prefix: String::new(),
            pieces: vec!["row".to_string()],
            kinds: Vec::new(),
        };
        let view = GitView {
            repo: "repo".to_string(),
            section: GitSection::default(),
            rows: vec![
                row(None),
                row(Some("a")),
                row(None),
                row(None),
                row(Some("b")),
                row(None),
            ],
            selected: 0,
            detail: Vec::new(),
            filter: None,
            more: false,
            cursor: String::new(),
            error: None,
        };
        assert_eq!(
            view.nearest(0, true),
            1,
            "forward from a drawing lands on the first row"
        );
        assert_eq!(view.nearest(0, false), 1, "backwards wraps to the last row");
        assert_eq!(
            view.nearest(2, false),
            1,
            "backwards from a drawing skips to its neighbour"
        );
        assert_eq!(view.step(1, 1), 4, "one step forward skips the drawings");
        assert_eq!(
            view.step(2, 1),
            4,
            "a walk that starts on a drawing finds the next real row first"
        );
        assert_eq!(
            view.step(2, -1),
            1,
            "and the previous one when it walks backwards"
        );
        assert_eq!(view.step(4, 1), 4, "the walk stops at the last real row");
        assert_eq!(view.step(4, -1), 1, "and backwards at the first");

        let empty = GitView {
            rows: Vec::new(),
            ..view
        };
        assert_eq!(
            empty.nearest(3, true),
            0,
            "an empty list has no row to land on"
        );
        assert_eq!(empty.step(3, -1), 0, "an empty list cannot be stepped into");
    }
}
