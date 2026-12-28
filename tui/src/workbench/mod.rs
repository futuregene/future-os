//! The workbench — the FutureOS terminal UI (`future tui`).
//!
//! It owns the whole screen, repaints absolute rows, and resolves mouse clicks
//! against what it painted.
//!
//! So the split is:
//!
//! * **This module tree** owns the surface: its own layout, palette, hit map,
//!   mouse protocol, panels and launchpad. `run` is its driver — the one
//!   `future tui` starts.
//! * **The crate around it** donates the reusable leaves: the gRPC client
//!   (`rpc`), key parsing (`keys`), width/markdown helpers (`utils`,
//!   `components::markdown`), the conversation renderer
//!   (`components::chat_area`) and the terminal backend (`terminal`).
//!
//! The contract between the two halves is [`WorkbenchData`] (see `state`): the
//! surface paints from it and returns [`WbAction`]s; whoever fills the data and
//! applies the actions is the app. Today that is the demo adapter; the agent
//! adapter is the next slice, and it can be written without touching a single
//! drawing function here.
//!
//! Rendering rule, enforced by every row going through `ansi::fit`: the frame is
//! exactly `h` rows of exactly `w` display columns — for any data, at any size,
//! including 1×1.

pub mod ansi;
pub mod demo;
pub mod diff_review;
pub mod editor;
pub mod files;
mod fusion;
pub mod git;
pub mod git_panel;
pub mod i18n;
pub mod image_view;
pub mod launchpad;
pub mod layout;
pub mod links;
pub mod live;
pub mod local;
pub mod mouse;
pub mod panels;
pub mod picker;
pub mod preferences;
pub mod run;
pub mod screen;
pub mod scroll;
pub mod state;
pub mod syntax;
pub mod theme;
pub mod widgets;
pub mod workflows;

use std::time::{Duration, Instant};

use picker::{Picker, PickerKind, PickerRow};
use state::{PanelId, WorkbenchData};
use theme::Palette;

use i18n::{t, Key, Language, LanguagePreference};

/// Which input row takes keys on the launchpad. `Prompt` is the default; the
/// others are the parameter chips, reachable with `tab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LaunchField {
    #[default]
    Prompt,
    Workspace,
    Model,
    Effort,
    /// The approval mode — the desktop composer's fourth chip. The old separate
    /// `Permission` field is gone: the desktop has no such control, so the TUI
    /// does not invent one.
    Approval,
}

impl LaunchField {
    fn next(self) -> Self {
        match self {
            Self::Prompt => Self::Workspace,
            Self::Workspace => Self::Model,
            Self::Model => Self::Effort,
            Self::Effort => Self::Approval,
            Self::Approval => Self::Prompt,
        }
    }

    fn previous(self) -> Self {
        match self {
            Self::Prompt => Self::Approval,
            Self::Workspace => Self::Prompt,
            Self::Model => Self::Workspace,
            Self::Effort => Self::Model,
            Self::Approval => Self::Effort,
        }
    }

    /// The chip this field stands on, as the launchpad's hit map names it.
    pub fn chip_id(self) -> Option<&'static str> {
        match self {
            Self::Prompt => None,
            Self::Workspace => Some("launchpad.workspace"),
            Self::Model => Some("launchpad.model"),
            Self::Effort => Some("launchpad.effort"),
            Self::Approval => Some("launchpad.approval"),
        }
    }

    /// The verb that cycles this chip — the same one a click on it runs, so the
    /// key and the pointer cannot drift apart.
    fn command(self) -> Option<&'static str> {
        self.chip_id().map(|id| match id {
            "launchpad.workspace" => "/launchpad.workspace",
            "launchpad.model" => "/launchpad.model",
            "launchpad.effort" => "/launchpad.effort",
            _ => "/launchpad.approval",
        })
    }
}

/// A layer drawn over the surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    Help,
    /// The `/` command palette.
    Palette,
    /// `ctrl+b` on a terminal too narrow for the sidebar: the current panel
    /// takes the body.
    PanelFull,
    /// `/model`, `/theme` or `/sessions`: the list picker.
    Picker(PickerKind),
    Queue,
    Approval,
    Diff,
    /// `/git`: the repository browser (log, refs, working tree, stashes).
    Git,
    /// The files panel: this conversation's workspace as a tree, with a
    /// preview. Its own surface — the rail lists conversations, which belong to
    /// the agent, while a tree belongs to the session on screen.
    Files,
    Fork,
    Worktree,
    /// The confirm box in front of a delete. The one destructive verb on the
    /// surface, and the only overlay whose `enter` removes something.
    DeleteSession,
    /// The file preview: a picture (zoomable) or a document's text.
    FilePreview,
    /// Layout and the entry to the shortcut editor.
    Preferences,
    Keybindings,
}

/// Where the pictures beside the one in the box come from.
///
/// A preview keeps the list it was opened with and `[` / `]` walk that list, so
/// the answer is a property of the visit: a picture the conversation names (a
/// message's caption, the draft's attachment) steps through the session's own
/// pictures, while a file the reader opened from the 文件 panel or the
/// repository browser steps through the folder. Both matter because they
/// disagree: clipboard captures from every conversation land in one temp
/// directory, so a folder step from a picture in this session walks into
/// pictures that belong to somebody else's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewScope {
    /// The folder the file sits in — the panel's own order.
    #[default]
    Folder,
    /// The conversation's own pictures, in transcript order.
    Conversation,
}

/// What the delete confirm box names: the id the agent is asked to remove, and
/// the two strings the reader recognises it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteTarget {
    pub id: String,
    pub title: String,
    pub workspace: String,
}

/// Which pane owns the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneId {
    Input,
    Chat,
    Sidebar,
}

/// Which token the `@` / `#` menu completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MentionKind {
    /// `@` — a file under the session's working directory.
    File,
    /// `#` — a conversation, inserted as a `futureos://session/<id>` link, the
    /// same form a conversation link travels as everywhere else.
    Session,
}

impl MentionKind {
    pub fn sigil(self) -> char {
        match self {
            Self::File => '@',
            Self::Session => '#',
        }
    }

    /// The box's title.
    pub fn title(self, lang: Language) -> &'static str {
        t(
            lang,
            match self {
                Self::File => Key::MentionTitleFile,
                Self::Session => Key::MentionTitleSession,
            },
        )
    }

    /// The footer: what the keys do *here*.
    pub fn hint(self, lang: Language) -> &'static str {
        t(
            lang,
            match self {
                Self::File => Key::MentionHintFile,
                Self::Session => Key::MentionHintSession,
            },
        )
    }
}

/// The `@` / `#` menu's own state: which token it completes, where that token
/// starts in the draft, the query typed after the sigil, and the highlight.
///
/// It is *derived* from the draft on every event (see
/// [`Workbench::sync_mention`]) rather than owned by the menu: the query is the
/// text after the sigil, so the menu and the draft cannot disagree.
pub struct Mention {
    pub kind: MentionKind,
    /// Byte offset of the sigil in the draft; an insert replaces `start..cursor`.
    pub start: usize,
    pub query: String,
    pub index: usize,
}

impl std::fmt::Debug for Mention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mention")
            .field("kind", &self.kind)
            .field("start", &self.start)
            .field("query", &self.query)
            .field("index", &self.index)
            .finish()
    }
}

/// One row of the `@` / `#` menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionRow {
    /// What replaces the token — `@path ` or a conversation link.
    pub insert: String,
    pub label: String,
    pub detail: String,
}

/// What the app has to do about a key or click. The workbench never mutates the
/// conversation itself: it returns intents, the app applies them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WbAction {
    /// Replace the draft with this text and cursor (byte offset).
    EditInput {
        text: String,
        cursor: usize,
    },
    /// Apply the complete editor state, retaining undo/history/paste/attachment
    /// stacks that a text-only snapshot cannot represent.
    EditEditor(Box<editor::EditorState>),
    CopyLast,
    ToggleMouse,
    OpenQueue,
    OpenApproval,
    OpenDiff,
    /// The workspace as a tree of the session on screen: directories open and
    /// close, files preview. The overlay is opened by the panel's own shortcut,
    /// by its header button, and by `/files`.
    OpenFiles,
    /// Open the repository browser (`/git`), reading the log afresh.
    OpenGit,
    /// The `/git` panel switched tab: the driver reads that section.
    GitSection(state::GitSection),
    /// Narrow the log to one revision (`enter` on a ref), or clear the filter
    /// with `None`.
    GitFilter(Option<String>),
    /// `r` in the `/git` panel: re-read the current section.
    GitRefresh,
    /// Down (or a page key) at the last row of the `/git` log while it says the
    /// history goes on: read the next page and append it. The cursor stays put,
    /// so the rows land under the key that asked for them.
    GitMore,
    /// The `/git` cursor moved: load that row's detail.
    SelectGit(usize),
    /// `enter` on a `/git` worktree row: move the session's workspace to that
    /// checkout and re-read the panel there. The same move `/worktree` makes,
    /// expressed from the repository browser.
    GitWorktree(String),
    /// Put this text on the clipboard (`y` in the `/git` panel copies the
    /// selected commit's sha, a ref's name or a file's path).
    CopyText(String),
    OpenFork,
    OpenWorktree,
    ApprovalDecision {
        approved: bool,
        rule: bool,
    },
    SelectDiff(usize),
    SelectWorktree(String),
    ForkAt(String),
    Compact(String),
    /// The approval-mode menu chose a tier: apply it to the session, or stage it
    /// while nothing is attached (`manual` | `sandbox` | `auto` | `off`).
    SetApproval(String),
    /// The workspace menu chose a directory — an existing workspace or one just
    /// typed into its search line. The app moves the session there, or stages it
    /// for the session the next message creates.
    SelectWorkspace(String),
    /// The workspace menu chose its "no workspace" row: a plain chat, which the
    /// app runs in its own scratch directory. The reader named no directory —
    /// nobody did — so the app moves the session to that one, or stages it for
    /// the session the next message creates.
    SelectChatWorkspace,
    /// The 文件 panel opened or closed a directory: the app re-reads it and the
    /// next frame paints the new shape.
    ToggleFolder(String),
    /// The 文件 panel (or the repository browser) asked for a file: the app
    /// reads it (an image decoded, a document's text) and fills `preview`; the
    /// box then paints it, stepping through the folder it sits in.
    PreviewFile(String),
    /// The *conversation* asked for a file — a link or a picture's caption in the
    /// transcript, or the draft's own attachment. The app reads it the same way,
    /// but an image among them steps through this conversation's pictures rather
    /// than the folder: two conversations' pasted screenshots share one clipboard
    /// directory, so a folder step walks out of the session the reader is
    /// reading.
    PreviewChatFile(String),
    /// Re-read the tree, keeping the open directories.
    RefreshFiles,
    /// Read the clipboard: an image becomes a draft attachment, text is pasted.
    PasteClipboard,
    /// Show the newest image already attached to the draft.
    PreviewAttachment,
    /// Hand a link from the conversation to the reader's browser (or mail
    /// client). The app owns the process; the surface only knows the address.
    OpenUrl(String),
    /// `enter` (or a click) on a transcript row that opens something: a settled
    /// reply's folded process, a burst of work, a tool call's body, a reasoning
    /// block's text. The row is a rendered-line index — the same number the
    /// frame painted and the driver's snapshot handed out (see
    /// `chat_area::RowStop`).
    ToggleChatRow(usize),
    /// The `[复制]` control under the transcript's last answer: that message's
    /// text goes to the clipboard. The row, not the text: the surface paints
    /// ANSI and never sees the message, so the driver is what reads the words
    /// off the transcript (`Live::copy_message`).
    CopyMessage(usize),
    SetTools(Vec<String>),
    CancelQueued(String),
    RecallQueued(String),
    /// `enter` on a non-empty draft.
    Submit(String),
    /// A command entry points at the agent: `/new`, `/sessions`, `reply-detail`…
    /// The leading slash is included, exactly like a typed command.
    Command(String),
    /// Move the conversation by `delta` rows (positive = towards the tail).
    Scroll(i32),
    /// The reader reached the top: the app should fetch an older page.
    LoadOlder,
    /// Open this conversation.
    SwitchSession(String),
    /// Delete this conversation — the confirm box's `enter`, never a raw key.
    DeleteSession(String),
    /// Move the rail's cursor `delta` conversations and open the one it lands
    /// on. Resolved by the driver *after* the whole input burst, so a held
    /// `shift+↑`/`shift+↓` pays for one switch instead of one per repeat.
    SessionStep(i32),
    SwitchPanel(PanelId),
    /// The model picker chose a model: apply it to the agent.
    SetModel(String),
    /// The reasoning slider moved: apply the level to the agent.
    SetThinking(String),
    /// The model picker chose a model while no session was attached: stage it
    /// as the default the next session starts with. There is nothing to set it
    /// on, so this must not reach the agent — the agent answers
    /// `set_model` with "session not found" when no session exists.
    SetPendingModel(String),
    /// The reasoning slider moved with no session attached, staged like
    /// [`WbAction::SetPendingModel`].
    SetPendingThinking(String),
    /// The theme picker committed a palette: adopt it and persist it.
    SetTheme(String),
    /// The theme follows the terminal again: forget the stored id rather than
    /// pinning the palette the hint resolves to today.
    ResetTheme,
    /// The language picker committed a preference: adopt it and persist it. The
    /// driver owns the resolution (a `system` choice re-reads the locale) and
    /// the settings file; the surface only knows the two bundles.
    SetLanguage(LanguagePreference),
    /// A layout preference changed; the driver persists the whole surface state.
    SetPreferences,
    /// The reader pinned (or unpinned) a conversation in the rail; the app
    /// records it and re-files the 工作区 tab.
    SetSessionPinned {
        id: String,
        pinned: bool,
    },
    /// Persist the effective shortcut map after a rebind or reset.
    SetKeybindings,
    /// Explain an action that could not be applied in the notice row.
    Notice(String),
    /// `/new`: back to the launchpad, with no session attached (the first
    /// message creates one).
    NewSession,
    /// The divider was dragged to this width. The app persists it on release.
    ResizeSidebar(u16),
    /// The divider drag finished; persist the width now.
    PersistSidebar,
    FocusPane(PaneId),
    /// Leave the workbench.
    Quit,
    /// Nothing but the surface changed; repaint.
    Redraw,
}

/// What became of one `/…` verb.
///
/// The split matters for the palette: an entry that names something on screen
/// is the surface's to carry out, and an entry that needs the agent goes back
/// to the app. A verb that is neither is a defect — [`COMMANDS`] and the two
/// handlers behind this enum are kept in step by `every_palette_entry_has_a_handler`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerbOutcome {
    /// The surface carried it out. `notice` is what belongs on the notice row,
    /// where `None` clears whatever was there.
    Done { notice: Option<String> },
    /// Not the surface's: the app runs it against the agent.
    Agent,
}

/// One stop of the conversation's `tab` walk.
///
/// Two kinds share one cursor because the reader is walking a page, not a data
/// structure: a link and the row that opens a folded stretch of work sit in the
/// same column of the same transcript, and the walk visiting them in screen
/// order is the whole point (see [`Workbench::chat_stops`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChatStop {
    /// A link or a picture, by index into the mirrored span list.
    Link(usize),
    /// A transcript row that opens something (see `chat_area::RowAction`).
    Row(crate::components::chat_area::RowStop),
}

/// One input event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WbEvent {
    Focus(bool),
    /// A normalised key id (`keys::parse_key`).
    Key(String),
    Mouse(mouse::MouseEvent),
    Resize(u16, u16),
    /// A bracketed paste.
    Paste(String),
    /// One animation tick (spinner, elapsed time).
    Tick,
}

/// A divider drag in progress, in frame cells.
///
/// Both fields are captured at the press and never change during the drag: the
/// rail width is always *the width at the press* plus the pointer's own
/// displacement, so a long drag is one subtraction away from the press instead
/// of accumulating rounding per motion report.
#[derive(Debug, Clone, Copy)]
struct Drag {
    /// The column the pointer went down on (the press cell).
    grab_x: u16,
    /// The rail's width when it went down.
    grab_width: u16,
}

/// Silence that ends a wheel burst.
///
/// Terminals have no gesture: a trackpad fling or a free-spinning wheel arrives
/// as a long run of reports that nothing separates from deliberate rolling. The
/// one thing that does separate them is time — consecutive reports of one burst
/// are milliseconds apart, and a reader who stops, aims, and rolls again takes
/// far longer than this.
const WHEEL_BURST_GAP: Duration = Duration::from_millis(200);

/// Which surface the wheel burst in progress belongs to.
///
/// The rail and the conversation are the two things a wheel can scroll while
/// both are on screen, and a burst stays on the one it began over: reports
/// arriving less than [`WHEEL_BURST_GAP`] after the last one continue it, a
/// longer silence starts a new burst wherever the pointer is by then. Without
/// it the tail of a fling follows the pointer across the divider and the rail's
/// list walks under a hand that never aimed at it.
#[derive(Debug, Clone, Copy)]
struct WheelBurst {
    /// True when the burst began over the rail.
    over_rail: bool,
    /// When its last report arrived.
    at: Instant,
}

/// A picture pan in progress: where the pointer went down, and the pan the
/// picture had at that moment.
///
/// Dragging is the pointer's way of panning, the counterpart of the arrow keys.
/// The delta is taken from the grab point rather than accumulated per event, so
/// a drop and re-grab never drifts, and the picture follows the hand one cell
/// per cell — the same distance the arrows move it per press.
#[derive(Debug, Clone, Copy)]
struct PreviewDrag {
    grab_x: u16,
    grab_y: u16,
    pan: (i32, i32),
}

/// A `/git` divider drag: where the pointer went down and the list width at that
/// moment, so the divider follows the hand instead of snapping to the pointer.
///
/// The percentage is recomputed from the *box's* own geometry (the last frame's
/// inner columns) rather than from a per-event delta, so a drag that leaves the
/// box and comes back still lands where the pointer is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct GitSplitDrag {
    grab_x: u16,
    grab_left: usize,
}

/// How many animation ticks the spinner holds one frame.
///
/// The ticker fires every 120 ms (see `run`), so a frame lasts 480 ms — slow
/// enough that the spinner reads as motion rather than flicker, and coarse
/// enough that a run whose only visible change is the spinner needs two frames
/// a second instead of eight.
pub const SPINNER_TICKS: usize = 4;

/// How far the preview box will zoom in. Six steps over the fitted size is
/// already past "one terminal cell is one image pixel" on a screenshot; more
/// would only show the sampling grid.
pub const MAX_PREVIEW_ZOOM: u32 = 6;

/// The pseudo-keys the preview box answers beyond its literal chords.
///
/// The pointer's wheel and `+`/`-` are one intent ("further in") spelled three
/// ways; naming it once keeps the key handler and the wheel handler from
/// drifting, and keeps the box's own vocabulary out of the i18n table — these
/// strings are never drawn.
const ZOOM_IN: &str = "preview.zoomIn";
const ZOOM_OUT: &str = "preview.zoomOut";
/// Back to "fit the box" — the same intent as `0`.
const ZOOM_FIT: &str = "preview.fit";
/// The box's own step buttons: the folder's previous/next picture.
const PREV_IMAGE: &str = "preview.prev";
const NEXT_IMAGE: &str = "preview.next";

/// The close chip every overlay paints in its top border.
///
/// One id for all of them: the chip means "leave this panel" whatever the panel
/// is, and what that answer *is* stays the panel's own business — a click on it
/// runs exactly the handler `esc` runs (see [`Workbench::close_overlay`]).
pub(crate) const OVERLAY_CLOSE: &str = "overlay.close";

/// Columns one `←` / `→` pans a `/git` pane.
///
/// Neither pane wraps, and eight cells a press crosses a date or a graph lane
/// per key instead of asking for forty presses to reach the end of a patch line.
const GIT_HSCROLL_STEP: usize = 8;

/// The surface's own state: where the panels and the pointers are.
///
/// Deliberately *not* the data — the conversation, the todos and the usage
/// figures live in [`WorkbenchData`], which the app owns and passes in. Keeping
/// them apart is what lets the surface be tested with fixtures and later fed by
/// a real session without either side knowing the other's shape.
/// Every picture the terminal is holding, keyed by the bytes it was transmitted
/// from.
///
/// One map for the whole surface rather than a slot per kind of picture: the
/// preview box and the transcript's thumbnails are placed the same way, and
/// what has to be remembered is which transmitted image is still on screen (so
/// a frame re-places it instead of sending a megabyte again) and which one is
/// not (so it can be deleted).
#[derive(Debug, Clone, Default)]
pub struct PaintedImages {
    /// Oldest transmission first: the order images were first sent in, which is
    /// the order an over-full surface gives them up in.
    pub order: Vec<u64>,
    /// The terminal id each transmitted source got.
    pub ids: std::collections::HashMap<u64, u32>,
    /// The sources re-transmitted last frame by an *in-line* protocol (iTerm2,
    /// sixel), and where. Those images are text, not a layer: a row that was
    /// rewritten erased the picture over it, so placement is only skipped while
    /// the frame left those cells alone.
    pub inline_shown: Vec<(u64, (u16, u16, u16, u16))>,
}

impl PaintedImages {
    /// Remember a transmission, and forget the oldest if the surface is
    /// hoarding them. Returns the ids that have to be deleted to make room.
    pub fn remember(&mut self, source: u64, id: u32) -> Vec<u32> {
        if self.ids.insert(source, id).is_none() {
            self.order.push(source);
        }
        let mut evicted = Vec::new();
        while self.order.len() > MAX_PAINTED_IMAGES {
            let old = self.order.remove(0);
            if let Some(id) = self.ids.remove(&old) {
                evicted.push(id);
            }
        }
        evicted
    }

    /// Drop `source` from the record, answering its terminal id if it had one.
    pub fn take(&mut self, source: u64) -> Option<u32> {
        self.order.retain(|known| *known != source);
        self.ids.remove(&source)
    }

    /// Forget everything. Used when the terminal cannot place pictures at all.
    pub fn clear(&mut self) {
        self.order.clear();
        self.ids.clear();
        self.inline_shown.clear();
    }
}

/// How many transmitted pictures the surface keeps. A frame shows at most a
/// window's worth of thumbnails plus the preview box's picture; keeping a few
/// more than that is what makes scrolling back over an image a re-placement
/// (`a=p`, sixty bytes) instead of a re-transmission.
pub const MAX_PAINTED_IMAGES: usize = 12;

/// Rows one `pageUp`/`pageDown` moves the conversation.
///
/// Ten, not a full screen: the transcript is the thing being read *through*, and
/// a page that lands on nothing the reader just read is what a smaller step
/// buys. It is the number the shift-page keys move the rail by as well.
const PAGE_ROWS: i32 = 10;

pub struct Workbench {
    pub palette: Palette,
    /// The language the chrome is drawn in. A stored preference resolves to one
    /// of the two bundles before it lands here, so every renderer can read it
    /// without asking the environment again.
    pub lang: Language,
    /// What the reader picked (`system` until they pick), which is the row the
    /// language picker marks as current.
    pub language_pref: LanguagePreference,
    pub panel: PanelId,
    /// The row the rail's own cursor stands on, as an index into
    /// [`panels::rows`] for the current panel. Only a conversation row can hold
    /// it (see [`Workbench::select_row`]).
    pub sidebar_index: usize,
    /// Is the sidebar allowed to show? `ctrl+b` toggles it; the width still
    /// decides whether it *can*.
    pub sidebar_visible: bool,
    pub sidebar_w: u16,
    pub sidebar_position: preferences::SidebarPosition,
    pub notify: crate::notifications::NotifyConfig,
    pub keys: preferences::Keybindings,
    pub preferences_index: usize,
    pub keybinding_index: usize,
    pub awaiting_keybinding: bool,
    pub panel_scroll: [usize; PanelId::ALL.len()],
    /// The files overlay's cursor: the tree row the keys will act on. The
    /// rail's cursor ([`Self::sidebar_index`]) belongs to the tabs, and the
    /// files panel is no longer one of them.
    pub files_index: usize,
    pub overlay: Option<Overlay>,
    pub overlay_scroll: usize,
    /// The conversation the confirm box names before it deletes it. Held here
    /// rather than read back from [`WorkbenchData`] on every frame: the row's
    /// title is what the reader recognises, and it must not change under a box
    /// that is already up.
    pub delete_target: Option<DeleteTarget>,
    pub palette_query: String,
    pub palette_index: usize,
    /// The open picker's query, highlight and slider (`/model`, `/theme`,
    /// `/sessions`). Kept even while it is closed so reopening resumes where the
    /// reader left.
    pub picker: Picker,
    /// The palette in force when the theme picker opened: `esc` restores it, so
    /// previewing cannot change what the reader ends up with.
    picker_restore: Option<&'static str>,
    /// The picker was opened from the preferences box: committing or dismissing
    /// it puts the reader back there rather than on the conversation, so the
    /// rows that are menus (`语言`, `配色`) behave like `快捷键` does.
    picker_from_preferences: bool,
    pub launch_field: LaunchField,
    pub chat_scroll: usize,
    /// The transcript's height when the reader last opened or folded a row,
    /// waiting for the frame that shows the result.
    ///
    /// A toggle changes the height of everything *below* the row that was
    /// pressed, and the window is measured from the tail, so the rows on screen
    /// keep their place only if the offset moves by as much as the transcript
    /// gained or lost (see [`Self::anchor_after_row_toggle`]).
    row_toggle_anchor: Option<usize>,
    pub scroll: scroll::ScrollState,
    /// The conversation's openable spans — what `tab` steps through. Cached
    /// until the transcript, the width it was wrapped at or the working
    /// directory changes (see [`links::Cache`]).
    links: links::Cache,
    /// Which stop `tab` put the cursor on, as an index into the merged walk of
    /// links and transcript rows, in reading order (see [`Self::chat_stops`]).
    ///
    /// An index rather than a copy of the stop: the list is rebuilt as the
    /// conversation grows, and a stored stop would then point at a row that has
    /// moved. Out-of-range is clamped at the point of use.
    chat_index: Option<usize>,
    /// Whether the cursor above *moved* since the last frame, and so wants the
    /// transcript brought to it once.
    ///
    /// A frame cannot tell a cursor that just arrived from one the reader left
    /// behind, and chasing the second undoes the wheel: the page came back to
    /// the row it had scrolled away from (see [`screen::conversation`]). So the
    /// move is announced where it happens and spent on the frame that shows it.
    stop_reveal: bool,
    /// The width the transcript was last wrapped at. Part of the span cache's
    /// key, because a resize rewraps every row while no message changes.
    chat_inner: usize,
    /// The rows the last frame painted, and the frame size they were painted
    /// in.
    ///
    /// A transcript's height changes for reasons that have nothing to do with
    /// the reader — a run streaming a row at a time, a reply settling and
    /// folding its work into one summary row, a burst of calls collapsing, a
    /// page of older rows prepended. `chat_scroll` is a distance from the tail,
    /// so every one of those would drag the window with it (see
    /// [`Self::hold_rows_across_height_change`]): the rows are kept to compare
    /// against, and the size to leave resizes alone (a rewrap is a different row
    /// set, not a longer one).
    chat_rows: Option<std::sync::Arc<[String]>>,
    chat_frame: (u16, u16),
    /// How many rows the conversation band had in the last frame it painted.
    ///
    /// Only the renderer knows this — the draft grows the composer and takes
    /// rows from the band — and the scroll ceiling is `rows - this`: the offset
    /// that puts the oldest row on the band's top row. A ceiling that does not
    /// count the window lets a conversation shorter than the band be scrolled
    /// into blank rows above and hidden rows below.
    chat_window: usize,
    pub queue_index: usize,
    pub workflow_index: usize,
    /// How many list rows the last frame showed. Only the renderer knows,
    /// and `pageUp`/`pageDown` need it to move the cursor by a page.
    pub list_page: usize,
    /// Diff navigator focus: files or the patch. The narrow layout uses the
    /// same distinction so file selection cannot eat the patch's scroll keys.
    pub diff_patch_focus: bool,
    /// `/git` focus: the list or the detail pane. Same distinction as the diff's,
    /// for the same reason — a detail pane that scrolls while the cursor moves
    /// is two things on one key.
    pub git_detail_focus: bool,
    /// Is the last painted `/git` frame the wide layout, with the detail beside
    /// the list? Only the renderer knows, and it decides what `pageUp`/
    /// `pageDown` page: a detail that is on screen gets the keys even while the
    /// list holds the cursor.
    pub git_split: bool,
    /// How many rows the painted `/git` detail body is — again the renderer's
    /// number, and the one that stops a scroll at the end instead of running
    /// past it into a blank pane.
    pub git_detail_rows: usize,
    /// How far the `/git` list is panned right, in columns. Nothing in either
    /// pane wraps, so a subject that runs past the divider is read with `→`
    /// rather than folded onto a second row.
    pub git_list_x: usize,
    /// How far the `/git` detail is panned right, in columns — the same verb on
    /// the other side, kept apart so `tab` moves between two views instead of
    /// moving both.
    pub git_detail_x: usize,
    /// The list's share of the split body, as a percentage. The divider between
    /// the panes is dragged (`git.divider`), so the ratio is the reader's.
    pub git_split_percent: u16,
    /// The last painted split's geometry — the box's inner columns and the list
    /// width it was drawn at. The drag reads it to turn a pointer column back
    /// into a percentage without guessing the frame's layout.
    pub(crate) git_split_span: (usize, usize),
    /// A divider drag in progress: the cell the pointer went down on and the
    /// list width at that moment.
    pub(crate) git_drag: Option<GitSplitDrag>,
    session_key: String,
    pub mouse_capture: bool,
    pub(crate) composer_width: usize,
    pub tick: usize,
    /// The `@` / `#` completion menu, while the draft's current token carries a
    /// sigil. Derived from the draft on every event, never owned by the menu
    /// (see [`Self::sync_mention`]).
    pub mention: Option<Mention>,
    /// The token an `esc` dismissed, so the menu does not reopen on the same
    /// keystroke that closed it. Cleared as soon as the token changes.
    mention_dismissed: Option<(usize, String)>,
    /// The frame size of the last render; mouse coordinates are resolved
    /// against it.
    last_frame: (u16, u16),
    /// The wheel burst in progress, if its last report is recent enough to still
    /// be one (see [`WheelBurst`]).
    wheel_burst: Option<WheelBurst>,
    hit: layout::HitMap,
    /// The hit map's length when the overlay started painting — see
    /// [`Self::overlay_mark`].
    overlay_mark: usize,
    cursor: Option<(u16, u16)>,
    drag: Option<Drag>,
    /// The preview box's own state: how far in a picture is zoomed, which cell
    /// of it the window starts at, and how far a document has scrolled. Kept
    /// here rather than in `WorkbenchData` because it is what the *reader* is
    /// doing, not what is on screen.
    pub preview_zoom: u32,
    pub preview_pan: (i32, i32),
    pub preview_scroll: usize,
    /// The pictures beside the one in the box, in the order the list they came
    /// from holds them, and where the open one sits. Filled by the driver when
    /// a preview opens, so the box can step through a folder — or through the
    /// conversation's own pictures — without a round trip through the panel.
    pub preview_siblings: Vec<String>,
    pub preview_index: usize,
    /// Where [`Self::preview_siblings`] came from, and so which list a step asks
    /// for next (see [`PreviewScope`]).
    pub preview_scope: PreviewScope,
    /// What `esc` returns to when the preview box closes: the surface the file
    /// was opened from (the files tree, the repository browser), or nothing for
    /// a picture that came from the draft. See [`Workbench::open_preview`].
    preview_return: Option<Overlay>,
    /// A pan in progress: the pointer's press cell and the pan it began at.
    preview_drag: Option<PreviewDrag>,
    /// What the rail is showing: the workspaces the reader folded shut (see
    /// [`panels::Folded`]). A rail with a long conversation list is scrolled a
    /// group at a time once its workspaces are folded.
    ///
    /// Folds outlive the process (`foldedWorkspaces` in `settings.json`; a rail
    /// the reader has organised should come back organised).
    pub rail: panels::Folded,
    /// Session ids, not row offsets: refreshes can move a family. Unlike
    /// workspace folds these are opt-in for this terminal only.
    expanded_sessions: std::collections::BTreeSet<String>,
    /// The pictures the last frame wanted on screen, in paint order.
    ///
    /// A terminal picture is not text: the frame is a list of rows, and a
    /// bitmap is placed by the terminal at a cell of its own. So the frame
    /// *asks* for placements and the driver paints them after the frame it
    /// belongs to (`run::paint_images`) — the one thing a text frame cannot
    /// express. Rebuilt every frame: a picture the frame does not ask for is
    /// one that is no longer on screen.
    ///
    /// Only the preview box asks. The conversation is text and stays text: a
    /// picture there is its name, and opening that name is what draws it.
    pub image_requests: Vec<screen::PlacedPicture>,
    /// What the terminal is actually holding: the ids every transmitted picture
    /// was given, and which of them the last frame placed.
    pub painted_images: PaintedImages,
}

impl Default for Workbench {
    fn default() -> Self {
        Self::new()
    }
}

impl Workbench {
    pub fn new() -> Self {
        Self {
            palette: theme::FUTURE_DARK,
            // English, on an unset preference: the driver resolves the stored
            // preference (and with it the locale) before the first frame. A
            // constructor that read the environment would make every test's
            // text depend on the machine running it.
            lang: Language::default(),
            language_pref: LanguagePreference::default(),
            panel: PanelId::Recent,
            sidebar_index: 0,
            // Visible until the driver applies the stored preference: a first
            // start is hidden (see `run::layout_preferences`), and a bare
            // surface still paints its rail so tests can address it without a
            // settings file.
            sidebar_visible: true,
            sidebar_w: layout::SIDEBAR_DEFAULT,
            sidebar_position: preferences::SidebarPosition::Right,
            notify: crate::notifications::NotifyConfig::default(),
            keys: preferences::Keybindings::default(),
            preferences_index: 0,
            keybinding_index: 0,
            awaiting_keybinding: false,
            panel_scroll: [0; PanelId::ALL.len()],
            files_index: 0,
            overlay: None,
            overlay_scroll: 0,
            delete_target: None,
            palette_query: String::new(),
            palette_index: 0,
            picker: Picker::new(
                PickerKind::Model,
                &WorkbenchData::default(),
                theme::FUTURE_DARK.id,
                Language::default(),
                LanguagePreference::default(),
            ),
            picker_restore: None,
            picker_from_preferences: false,
            launch_field: LaunchField::Prompt,
            chat_scroll: 0,
            row_toggle_anchor: None,
            scroll: scroll::ScrollState::default(),
            links: links::Cache::default(),
            chat_index: None,
            stop_reveal: false,
            chat_inner: 0,
            chat_rows: None,
            chat_frame: (0, 0),
            chat_window: 0,
            queue_index: 0,
            workflow_index: 0,
            list_page: 10,
            diff_patch_focus: true,
            git_detail_focus: false,
            git_split: false,
            git_detail_rows: 0,
            git_list_x: 0,
            git_detail_x: 0,
            git_split_percent: 44,
            git_split_span: (0, 0),
            git_drag: None,
            session_key: String::new(),
            mouse_capture: true,
            composer_width: 76,
            tick: 0,
            mention: None,
            mention_dismissed: None,
            last_frame: (0, 0),
            wheel_burst: None,
            hit: layout::HitMap::new(),
            overlay_mark: 0,
            cursor: None,
            drag: None,
            preview_zoom: 1,
            preview_pan: (0, 0),
            preview_scroll: 0,
            preview_siblings: Vec::new(),
            preview_index: 0,
            preview_scope: PreviewScope::default(),
            preview_return: None,
            preview_drag: None,
            rail: panels::Folded::default(),
            expanded_sessions: Default::default(),
            image_requests: Vec::new(),
            painted_images: PaintedImages::default(),
        }
    }

    /// Restore persisted surface choices before the first frame.
    pub fn set_preferences(&mut self, preferences: preferences::LayoutPreferences) {
        self.sidebar_position = preferences.sidebar_position;
        self.sidebar_w = preferences
            .sidebar_width
            .clamp(layout::SIDEBAR_MIN, layout::SIDEBAR_MAX);
        self.sidebar_visible = preferences.sidebar_visible;
        self.mouse_capture = preferences.mouse_capture;
        self.notify = preferences.notify;
    }

    pub fn preferences(&self) -> preferences::LayoutPreferences {
        preferences::LayoutPreferences {
            sidebar_position: self.sidebar_position,
            sidebar_width: self.sidebar_w,
            sidebar_visible: self.sidebar_visible,
            mouse_capture: self.mouse_capture,
            notify: self.notify,
        }
    }

    pub fn open_preferences(&mut self) {
        self.overlay = Some(Overlay::Preferences);
        self.overlay_scroll = 0;
    }

    /// `/theme` — adopt the next built-in palette and return its id.
    pub fn cycle_theme(&mut self) -> &'static str {
        self.palette = theme::next(&self.palette);
        self.palette.id
    }
    /// Adopt a palette by id; an unknown id is the default (and is reported).
    pub fn set_theme(&mut self, id: &str) -> bool {
        self.palette = theme::resolve(Some(id));
        // `is_known` accepts the catalogue's spelling *and* the ids older
        // workbench builds wrote (`future-dark`), the same way `resolve` does:
        // reporting "unknown" for a palette that was in fact applied is the
        // kind of lie that made the settings file drift.
        theme::is_known(id)
    }

    /// Follow the terminal's light/dark hint again — the palette a reader who
    /// never chose one gets. The driver forgets the stored id alongside it, so
    /// this is "no choice", not "today's hint pinned forever".
    pub fn reset_theme(&mut self) -> &'static str {
        self.palette = theme::resolve(None);
        self.palette.id
    }

    /// Adopt a language preference: `system` resolves against the locale now.
    /// Repainting is the caller's business — this changes the text of the next
    /// frame, not the frame that is up.
    pub fn set_language(&mut self, preference: LanguagePreference) {
        self.language_pref = preference;
        self.lang = preference.resolve();
    }

    /// Hold the reader's rows across a row they opened or folded away.
    ///
    /// `chat_scroll` counts rows up from the tail, and a toggle inserts (or
    /// removes) rows at the pressed row — so leaving the offset alone slides
    /// every painted row by the height of what appeared, and the transcript
    /// then chases the pressed row back into view, which is the jump a reader
    /// who presses `▸ 61 tool calls` sees instead of the work opening under
    /// their line. Offsetting by the same number of rows keeps the pressed row
    /// — and everything above it — exactly where it was painted, and lets only
    /// what is below it change.
    ///
    /// One frame only: the anchor is taken when the action is produced and
    /// spent on the frame that shows its result. Answers whether it held.
    fn anchor_after_row_toggle(&mut self, total: usize) -> bool {
        let Some(before) = self.row_toggle_anchor.take() else {
            return false;
        };
        let delta = total as isize - before as isize;
        if delta == 0 {
            return false;
        }
        let offset = (self.chat_scroll as isize + delta).max(0) as usize;
        self.chat_scroll = offset;
        // The follow state is the same number seen from the other end: a
        // reader holding a row is reading, not following the tail.
        self.scroll.set_offset(offset);
        true
    }

    /// Hold the reader's rows across a transcript that changed height on its
    /// own.
    ///
    /// The offset is a distance from the tail, so a row that arrives or leaves
    /// *anywhere* below the window moves every painted row with it. A run still
    /// streaming does it a row at a time — the reader's page slides up under a
    /// hand that is not touching the wheel — and one that folds its work away
    /// (a reply settling into `▸ 61 tool calls`, a burst collapsing) drops the
    /// page back down, which is the "it keeps coming back to that block" a
    /// reader scrolling through an opened row sees. Neither is the reader
    /// moving: the window is a place in the conversation, not a distance from
    /// its end.
    ///
    /// Where the rows changed decides who moves. A change *below* the window's
    /// first row leaves that row on its index, so the offset moves by the same
    /// amount and the painted rows stay. A change *at or above* it — the page
    /// of older rows `↑ 更早` prepends — carries the reader's rows with it: the
    /// offset stays and the rows are where they were, with the new rows above
    /// them. A resize is neither: it rewraps every row, and the offset is left
    /// alone to mean the same distance from the tail.
    fn hold_rows_across_height_change(&mut self, previous: &[String], current: &[String]) {
        // A reader on the tail is following it: output arriving is exactly
        // what they want to see, and there is nothing to hold.
        if self.scroll.following() {
            return;
        }
        let delta = current.len() as isize - previous.len() as isize;
        if delta == 0 {
            return;
        }
        // No frame has measured the band yet: there is no window to hold.
        if self.chat_window == 0 {
            return;
        }
        // The first painted row this frame is the one the last frame painted,
        // so the window's first row is that far from the end.
        let start = previous
            .len()
            .saturating_sub(self.chat_scroll)
            .saturating_sub(self.chat_window);
        // Where the transcript first differs: rows above it keep their index.
        let shared = previous.len().min(current.len());
        let mut changed = 0;
        while changed < shared && previous[changed] == current[changed] {
            changed += 1;
        }
        // Older rows prepended: every row the reader sees moved *down* by
        // `delta`, and staying still is what holds them (see above).
        let prepended =
            changed == 0 && delta > 0 && previous.iter().eq(current[delta as usize..].iter());
        let shift = if prepended || changed < start {
            delta
        } else {
            0
        };
        let offset = (self.chat_scroll as isize + delta - shift).max(0) as usize;
        self.set_chat_scroll(offset);
    }

    /// Render one frame: exactly `h` rows, each exactly `w` display columns.
    pub fn render(&mut self, data: &WorkbenchData, w: u16, h: u16) -> Vec<String> {
        if self.session_key != data.session.id {
            self.session_key = data.session.id.clone();
            if data.sessions.iter().any(|row| row.parent_id.is_some()) {
                if let Some(row) = self.current_row(data) {
                    self.sidebar_index = row;
                }
            }
            self.scroll.reset();
            // The cursor belonged to the conversation that just left the screen.
            self.chat_index = None;
            // The rows of the conversation that left are not this one's: a
            // row count compared across them would move the new one's page.
            self.chat_rows = None;
            self.links.clear();
        }
        self.scroll.observe(data.revision);
        let held = self.anchor_after_row_toggle(data.messages.len());
        let previous = self
            .chat_rows
            .replace(std::sync::Arc::clone(&data.messages));
        let resized = self.chat_frame != (w, h);
        self.chat_frame = (w, h);
        if let Some(previous) = previous.filter(|_| !held && !resized) {
            self.hold_rows_across_height_change(&previous, &data.messages);
        }
        self.mouse_capture = data.mouse_capture;
        // The menu is a reading of the draft, and a frame is the moment the
        // draft is as fresh as it will get in this iteration: a paste inserts a
        // whole token with no keystroke after it, so painting is what opens the
        // menu for it.
        self.sync_mention(data);
        // Each frame asks again: a frame that paints no picture asks for none,
        // and the driver takes that as "remove the ones on screen".
        self.image_requests.clear();
        let rows = screen::compose(self, data, w, h);
        debug_assert_eq!(
            rows.len(),
            h as usize,
            "the frame must be h rows" // i18n: an invariant's panic, never drawn
        );
        rows
    }

    /// Where the hardware cursor belongs, in frame coordinates.
    pub fn cursor(&self) -> Option<(u16, u16)> {
        self.cursor
    }

    /// What was painted at `(x, y)` in the last frame.
    pub fn hit_at(&self, x: u16, y: u16) -> Option<&str> {
        self.hit.hit(x, y)
    }

    /// The hit map of the last frame (tests, diagnostics).
    pub fn hits(&self) -> &layout::HitMap {
        &self.hit
    }

    /// Whether a divider grab is in flight. The driver needs it to know a drag
    /// is its own rather than a new press, and a pointer test needs it to tell
    /// "the press started a drag" from "the press did nothing".
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// `/` palette rows that match the current query: the surface's verbs first,
    /// then the skills the agent has installed.
    ///
    /// One list, not two menus: a skill is written `/name` in the draft exactly
    /// like a command is, so a reader who opens `/` and types `web` should see
    /// both the verb and the skill that spell that way. The skills come last
    /// because a slash menu is opened *for* a command far more often than for a
    /// skill, and their rows are marked as skills so the two cannot be confused
    /// (a skill's `<name>` is a prompt token the agent expands; a command never
    /// reaches the model).
    ///
    /// Inside each half the rows are ordered by [`palette_rank`]: the best
    /// answer to what the reader is typing is first, and `enter` runs it. Ties
    /// read alphabetically in both halves, so a filtered list has the same shape
    /// as the full one — commands because [`COMMANDS`] is declared in name order
    /// and this sort is stable, skills because a skill has no designed order at
    /// all: the agent lists them as it discovered them, so two machines with the
    /// same skills showed them differently and a reader could only find one by
    /// scanning the whole column.
    pub fn palette_rows(&self, data: &WorkbenchData) -> Vec<PaletteRow> {
        let needle = self.palette_query.trim_start_matches('/').to_lowercase();
        let ranked = |mut rows: Vec<(PaletteMatch, PaletteRow)>| {
            // Stable, so rows of one rank stay in the order they are declared
            // — and `COMMANDS` is declared alphabetically.
            rows.sort_by_key(|(rank, _)| *rank);
            rows.into_iter().map(|(_, row)| row)
        };
        let commands: Vec<(PaletteMatch, PaletteRow)> = COMMANDS
            .iter()
            .filter(|(command, _)| *command != "/fusion" || data.fusion_enabled != Some(false))
            .filter_map(|(command, key)| {
                let description = t(self.lang, *key);
                palette_rank(command, description, &needle).map(|rank| {
                    (
                        rank,
                        PaletteRow::Command {
                            command,
                            description,
                        },
                    )
                })
            })
            .collect();
        let mut skills: Vec<(PaletteMatch, PaletteRow)> = data
            .skills
            .iter()
            .filter_map(|skill| {
                palette_rank(&skill.name, &skill.description, &needle).map(|rank| {
                    (
                        rank,
                        PaletteRow::Skill {
                            name: skill.name.clone(),
                            description: skill.description.clone(),
                        },
                    )
                })
            })
            .collect();
        // The limit is applied after ranking, so the rows it drops are the worst
        // matches rather than whichever ones happened to be installed first.
        let mut rows: Vec<PaletteRow> = ranked(commands).collect();
        // Skills break rank ties by name (see the doc comment): alphabetical
        // inside each rank, so the column reads as a list of names rather than
        // as the agent's discovery order.
        skills.sort_by(|(a_rank, a), (b_rank, b)| {
            a_rank.cmp(b_rank).then_with(|| a.label().cmp(b.label()))
        });
        rows.extend(
            skills
                .into_iter()
                .map(|(_, row)| row)
                .take(PALETTE_SKILL_LIMIT),
        );
        rows
    }

    /// The highlighted palette row, if the palette is open.
    pub fn palette_selection(&self, data: &WorkbenchData) -> Option<PaletteRow> {
        let rows = self.palette_rows(data);
        rows.get(self.palette_index.min(rows.len().saturating_sub(1)))
            .cloned()
    }

    /// One animation step: advance the clock the spinner and the elapsed-time
    /// counter read. Returns the tick it landed on.
    ///
    /// The driver's ticker calls this directly — it must not compose a frame
    /// just to advance a counter — while [`WbEvent::Tick`] is the surface's
    /// route to the same step.
    pub fn advance_tick(&mut self) -> usize {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    /// The frame the activity glyph is on, and the clock the whole surface's
    /// spinners share (see [`SPINNER_TICKS`]).
    pub fn spinner_frame(&self) -> usize {
        self.tick / SPINNER_TICKS
    }

    pub fn handle(&mut self, event: WbEvent, data: &WorkbenchData) -> Vec<WbAction> {
        // The `@` / `#` menu is a reading of the draft, so it is re-derived
        // before the event is interpreted: a keystroke that just became the
        // sigil opens it, and one that made the token stop looking like a
        // mention closes it.
        self.sync_mention(data);
        match event {
            WbEvent::Focus(_) => Vec::new(),
            WbEvent::Tick => {
                self.advance_tick();
                Vec::new()
            }
            WbEvent::Resize(_, _) => vec![WbAction::Redraw],
            WbEvent::Paste(text) => {
                let mut view = data.input.editor.clone();
                view.paste(&text);
                vec![WbAction::EditEditor(Box::new(view))]
            }
            WbEvent::Mouse(event) if data.mouse_capture => self.handle_mouse(event, data),
            WbEvent::Mouse(_) => Vec::new(),
            WbEvent::Key(key) => self.handle_key(&key, data),
        }
    }

    /// Rebuild [`Self::mention`] from the draft's current token.
    ///
    /// The token is the run of non-space characters ending at the caret; it
    /// becomes a mention when it *starts* with `@` (files) or `#`
    /// (conversations). A token that merely contains the sigil (`me@example.com`,
    /// `x#y`) is not one, which is what keeps an e-mail address in a prompt from
    /// opening a menu.
    fn sync_mention(&mut self, data: &WorkbenchData) {
        if self.overlay.is_some() {
            self.mention = None;
            return;
        }
        let Some((kind, start, query)) = mention_token(&data.input) else {
            self.mention = None;
            return;
        };
        if self
            .mention_dismissed
            .as_ref()
            .is_some_and(|(at, text)| *at == start && *text == query)
        {
            self.mention = None;
            return;
        }
        match &mut self.mention {
            Some(current) if current.kind == kind && current.start == start => {
                if current.query != query {
                    current.query = query;
                    // A narrower query is a different list, so the highlight
                    // starts over at its top: keeping the old ordinal would
                    // silently move the selection to an unrelated row.
                    current.index = 0;
                }
            }
            _ => {
                self.mention = Some(Mention {
                    kind,
                    start,
                    query,
                    index: 0,
                });
            }
        }
    }

    /// The rows the open mention menu offers, filtered by what was typed after
    /// the sigil.
    pub fn mention_rows(&self, data: &WorkbenchData) -> Vec<MentionRow> {
        let Some(mention) = &self.mention else {
            return Vec::new();
        };
        let needle = mention.query.to_lowercase();
        let matches = |values: &[&str]| {
            needle.is_empty()
                || values
                    .iter()
                    .any(|value| value.to_lowercase().contains(&needle))
        };
        match mention.kind {
            MentionKind::File => data
                .files
                .iter()
                .filter(|path| matches(&[path.as_str()]))
                // A bounded window: the menu is a picker, not a file browser.
                .take(60)
                .map(|path| MentionRow {
                    insert: live::mention_insert(path),
                    label: path.clone(),
                    detail: String::new(),
                })
                .collect(),
            MentionKind::Session => data
                .sessions
                .iter()
                .filter(|session| {
                    matches(&[
                        session.title.as_str(),
                        session.id.as_str(),
                        session.workspace.as_str(),
                    ])
                })
                .take(60)
                .map(|session| MentionRow {
                    insert: session_reference(&session.title, &session.id),
                    label: if session.title.is_empty() {
                        session.id.clone()
                    } else {
                        session.title.clone()
                    },
                    detail: session.workspace.clone(),
                })
                .collect(),
        }
    }

    /// Replace the mention token with `insert`, leaving the caret after it.
    fn insert_mention(&mut self, data: &WorkbenchData, insert: &str) -> Vec<WbAction> {
        let Some(mention) = self.mention.take() else {
            return Vec::new();
        };
        let text = data.input.text.as_str();
        let at = floor_char_boundary(text, mention.start.min(text.len()));
        let end = floor_char_boundary(text, data.input.cursor.min(text.len()));
        let end = end.max(at);
        let mut filled = String::with_capacity(text.len() + insert.len());
        filled.push_str(&text[..at]);
        filled.push_str(insert);
        filled.push_str(&text[end..]);
        let cursor = at + insert.len();
        self.mention_dismissed = Some((at, insert.to_string()));
        vec![WbAction::EditInput {
            text: filled,
            cursor,
        }]
    }

    fn handle_key(&mut self, key: &str, data: &WorkbenchData) -> Vec<WbAction> {
        // Every key but the three that move or use the conversation cursor means
        // the reader is aiming at something else: typing, scrolling or opening a
        // panel takes the highlight away instead of leaving it on a row the
        // next frame may not even show.
        if !matches!(key, "tab" | "shift+tab" | "enter") {
            self.chat_index = None;
        }
        // The mention menu answers the navigation keys while it is up, and
        // nothing else: every other key still edits the draft, which is what
        // keeps the query and the menu from disagreeing.
        if self.mention.is_some() {
            match key {
                "escape" => {
                    if let Some(mention) = self.mention.take() {
                        self.mention_dismissed = Some((mention.start, mention.query));
                    }
                    return vec![WbAction::Redraw];
                }
                "up" | "down" => {
                    let rows = self.mention_rows(data).len();
                    let index = self.mention.as_ref().map(|m| m.index).unwrap_or(0);
                    let next = if key == "up" {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(rows.saturating_sub(1))
                    };
                    if let Some(mention) = self.mention.as_mut() {
                        mention.index = next;
                    }
                    return vec![WbAction::Redraw];
                }
                "enter" | "tab" => {
                    let rows = self.mention_rows(data);
                    let index = self.mention.as_ref().map(|m| m.index).unwrap_or(0);
                    let Some(row) = rows.get(index.min(rows.len().saturating_sub(1))) else {
                        // Nothing matches: `enter` must not eat the submission,
                        // and `tab` must not insert a token that names nothing.
                        if key == "tab" {
                            return Vec::new();
                        }
                        self.mention = None;
                        return self.submit_draft(data);
                    };
                    let insert = row.insert.clone();
                    return self.insert_mention(data, &insert);
                }
                _ => {}
            }
        }
        // The preview box owns its own keys — zoom, pan, scroll — and hands
        // everything else back: `ctrl+p` still opens the palette over it, the
        // same way `esc` closes it.
        if self.overlay == Some(Overlay::FilePreview) {
            if let Some(actions) = self.preview_key(key, data) {
                return actions;
            }
        }
        // Leaving is never an overlay's to swallow. Every other key belongs to
        // whoever owns the screen, but a modal that eats the quit chord leaves
        // the user with no way out except a signal — and a signalled TUI is
        // exactly the exit that cannot restore the terminal properly (alt screen
        // and keyboard protocol left behind). The chord is read from the
        // bindings rather than written here: `ctrl+c` is the run's interrupt
        // (`Action::Stop`), and it is deliberately *not* the exit, so a modal
        // that runs it gets nothing.
        if self.keys.action(key) == Some(preferences::Action::Quit) {
            return vec![WbAction::Quit];
        }
        if let Some(overlay) = self.overlay {
            return self.handle_overlay_key(overlay, key, data);
        }
        // Action ids, not literal chords, drive global shortcuts. A rebind in
        // `/preferences` therefore changes dispatch, help and hints together.
        match self.keys.action(key) {
            Some(preferences::Action::Quit) => return vec![WbAction::Quit],
            Some(preferences::Action::Palette) => {
                self.open_palette();
                return vec![WbAction::Redraw];
            }
            Some(preferences::Action::Help) => {
                self.overlay = Some(Overlay::Help);
                self.overlay_scroll = 0;
                return vec![WbAction::Redraw];
            }
            Some(preferences::Action::Sessions) => {
                return self.open_picker(PickerKind::Sessions, data)
            }
            Some(preferences::Action::Preferences) => {
                self.open_preferences();
                return vec![WbAction::Redraw];
            }
            // The four choosers reachable without leaving the keyboard. Each
            // opens its picker through the same command a typed line would run
            // (`PickerKind::from_command`), so the key, the palette and the
            // draft share one implementation — and a chooser is what these keys
            // get, not a silent cycle: a cycle has no `esc`.
            Some(preferences::Action::Model) => return vec![WbAction::Command("/model".into())],
            Some(preferences::Action::Thinking) => {
                return vec![WbAction::Command("/thinking".into())]
            }
            Some(preferences::Action::Approval) => return vec![WbAction::Command("/mode".into())],
            Some(preferences::Action::Workspaces) => {
                return vec![WbAction::Command("/workspace".into())]
            }
            // The interface language: the same chooser `/lang` opens, so the
            // key cannot drift from the command it names.
            Some(preferences::Action::Language) => return vec![WbAction::Command("/lang".into())],
            // The rail's two tabs, from anywhere: the same intent as a click on
            // the tab strip, so the key and the pointer land in the same place
            // (the conversation on screen gets the cursor).
            Some(preferences::Action::PanelRecent) => {
                return self.focus_panel_action(PanelId::Recent, data)
            }
            Some(preferences::Action::PanelWorkspaces) => {
                return self.focus_panel_action(PanelId::Workspaces, data)
            }
            // The files panel is not a rail tab: it opens its own surface, a
            // tree of the conversation on screen. The driver reads the
            // directory and paints the box (`run.rs`), because the surface owns
            // no I/O.
            Some(preferences::Action::Files) => return vec![WbAction::OpenFiles],
            // The rail's neighbouring tab, from anywhere — the same intent as
            // `ctrl+1`/`ctrl+2` one step at a time.
            Some(preferences::Action::PanelPrev) => {
                let panel = self.panel.previous();
                return self.focus_panel_action(panel, data);
            }
            Some(preferences::Action::PanelNext) => {
                let panel = self.panel.next();
                return self.focus_panel_action(panel, data);
            }
            // The repository browser: a key and `/git` are the same door, and the
            // palette's own entry is what the key runs.
            Some(preferences::Action::Git) => return vec![WbAction::OpenGit],
            // The clipboard: an image becomes an attachment, text is pasted.
            Some(preferences::Action::PasteImage) => return vec![WbAction::PasteClipboard],
            Some(preferences::Action::PreviewAttachment) => {
                return vec![WbAction::PreviewAttachment]
            }
            // Deleting is the one verb on the surface that cannot be undone,
            // so the chord names its target first: it opens the confirm box, and
            // the box's `enter` is what produces `WbAction::DeleteSession`.
            Some(preferences::Action::DeleteSession) => {
                return match self.ask_delete(data) {
                    Some(notice) => vec![WbAction::Notice(notice)],
                    None => vec![WbAction::Redraw],
                }
            }
            Some(preferences::Action::Sidebar) => {
                return self.toggle_sidebar(data);
            }
            Some(preferences::Action::Copy) => return vec![WbAction::CopyLast],
            Some(preferences::Action::Queue) => return vec![WbAction::OpenQueue],
            Some(preferences::Action::Mouse) => return vec![WbAction::ToggleMouse],
            // One conversation either way, with the transcript following it: a
            // rail whose highlight moved while the chat stayed put would name a
            // conversation the screen is not showing. The *switch* is deferred
            // to the driver (`WbAction::SessionStep`), which applies just the
            // net step once the whole input burst is read: a held shift+arrow
            // used to queue one round trip and one transcript load per repeat.
            Some(preferences::Action::PrevSession) => return vec![WbAction::SessionStep(-1)],
            Some(preferences::Action::NextSession) => return vec![WbAction::SessionStep(1)],
            _ => {}
        }
        match key {
            "ctrl+q" => vec![WbAction::Quit],
            // `ctrl+g` is the language key now (`Action::Language`); the queue
            // keeps `alt+q` and `/queue`. A literal arm here would fire for a
            // reader who moved the binding away, which is the one thing a
            // rebindable key must never do.
            // Both question marks open the help: a Chinese IME, and the
            // full-width key on a Chinese keyboard layout, type `？` — a surface
            // that only answered the ASCII one looks broken to exactly the
            // reader who wants the Chinese copy of it.
            "?" | FULL_WIDTH_QUESTION if data.input.text.is_empty() => {
                self.overlay = Some(Overlay::Help);
                self.overlay_scroll = 0;
                vec![WbAction::Redraw]
            }
            // `/` opens the palette — from the rail as well as from the prompt:
            // the rail has no search line of its own, and searching sessions is
            // what `ctrl+r`'s filter does.
            "/" if data.input.text.is_empty() => {
                self.open_palette();
                vec![WbAction::Redraw]
            }
            // `tab` walks the conversation's openable things — links, pictures,
            // and the rows that open a call, a thought or a folded stretch of
            // work — the one job it has on a screen that is a conversation. The
            // rail keeps its own door (`ctrl+b`, or a click on a tab), which is
            // why focusing it is no longer something `tab` does: a reader
            // stepping towards a row should never watch the caret jump into the
            // sidebar instead.
            "tab" => {
                if data.on_launchpad() {
                    self.launch_field = self.launch_field.next();
                    vec![WbAction::Redraw]
                } else {
                    self.step_stop(1, data)
                }
            }
            "shift+tab" => {
                if data.on_launchpad() {
                    self.launch_field = self.launch_field.previous();
                    vec![WbAction::Redraw]
                } else {
                    self.step_stop(-1, data)
                }
            }
            // On the launchpad a focused chip answers `enter`: it cycles the
            // choice it names, which is what clicking it does. Without a chip,
            // `enter` is the submission — the same key, two intents decided by
            // where `tab` left the cursor.
            "enter" if data.on_launchpad() && self.launch_field != LaunchField::Prompt => self
                .launch_field
                .command()
                .map(|command| vec![WbAction::Command(command.into())])
                .unwrap_or_default(),
            // Back to the prompt, so a reader who tabbed into the chips is not
            // stuck in them with `enter` unable to send.
            "escape" if data.on_launchpad() && self.launch_field != LaunchField::Prompt => {
                self.launch_field = LaunchField::Prompt;
                vec![WbAction::Redraw]
            }
            // A stop under the `tab` cursor answers `enter` first: the reader
            // put the cursor there to open it, and `esc` is what hands the key
            // back to the draft. A link opens its target; a row opens what it
            // hides (see [`ChatStop`]).
            "enter" if self.chat_index.is_some() => self.open_stop(data),
            // `enter` is the draft's — it sends — and with nothing typed there is
            // nothing to send (`submit_draft` answers empty), so an empty draft
            // hands it to the rail's selected row instead: a workspace heading
            // or parent folds, a leaf opens. That is the one key the rail shares
            // with the composer, and the empty draft is what tells the two
            // apart — the rail never *holds* the keys, so a key that cannot be
            // told apart from typing must not take precedence over typing.
            "enter"
                if data.input.text.trim().is_empty()
                    && !data.on_launchpad()
                    && self.sidebar_visible
                    && layout::sidebar_fits(self.last_frame.0) =>
            {
                self.enter_rail(data)
            }
            "enter" => self.submit_draft(data),
            // `↑`/`↓` and the page keys belong to the transcript: a row at a
            // time, then a screen at a time. The rail no longer takes the keys,
            // so "which pane answers the arrows" is a question this surface does
            // not ask: they scroll the conversation on screen, and everything
            // about the rail is behind `shift` (`shift+↑/↓` steps it,
            // `shift+pageUp/pageDown` pages it, `shift+←/→` picks its tab).
            "up" => self.scroll(-1, data),
            "down" => self.scroll(1, data),
            "pageUp" => self.scroll(-PAGE_ROWS, data),
            "pageDown" => self.scroll(PAGE_ROWS, data),
            // The rail's list, one window at a time. Its *cursor* is the
            // conversation on screen and stays put; this scrolls what is shown,
            // exactly like the wheel over it.
            "shift+pageUp" => self.page_rail(-1, data),
            "shift+pageDown" => self.page_rail(1, data),
            "end" if self.scroll.following() && data.input.text.is_empty() => self.scroll(1, data),
            "escape" if !self.scroll.following() => {
                self.scroll.latest();
                self.chat_scroll = 0;
                vec![WbAction::Redraw]
            }
            // The shared editor owns every editing chord, including multiline
            // movement/history and undo/redo. Cloning snapshots, not rebuilding
            // an InputView, is what preserves undo and attachment state.
            "backspace" | "delete" | "home" | "end" | "left" | "right" | "ctrl+a" | "ctrl+e"
            | "ctrl+f" | "ctrl+u" | "ctrl+k" | "ctrl+w" | "ctrl+y" | "ctrl+z" | "ctrl+-"
            | "ctrl+/" | "ctrl+_" | "ctrl+shift+z" | "alt+y" | "alt+backspace" | "alt+d"
            | "alt+delete" | "ctrl+left" | "ctrl+right" | "alt+left" | "alt+right"
            | "shift+enter" | "alt+enter" | "ctrl+enter" | "ctrl+j" => {
                let mut view = data.input.editor.clone();
                view.resize(self.composer_width);
                view.key(key);
                vec![WbAction::EditEditor(Box::new(view))]
            }
            // Space is a character in the draft, not the "select" key the
            // menus use: the prompt has to be able to contain words.
            "space" => {
                let mut view = data.input.editor.clone();
                view.paste(" ");
                vec![WbAction::EditEditor(Box::new(view))]
            }
            "escape" => {
                self.chat_scroll = 0;
                vec![WbAction::Redraw]
            }
            other => {
                // Every other printable key is text. Control chords are not: a
                // key the surface does not know must not silently become a
                // character in the draft.
                if other.chars().count() == 1
                    && !other.starts_with("ctrl+")
                    && !other.starts_with("alt+")
                {
                    // Typing takes the cursor back to the prompt: a chip stays
                    // focused only while the keys are still naming choices.
                    if data.on_launchpad() {
                        self.launch_field = LaunchField::Prompt;
                    }
                    let mut view = data.input.editor.clone();
                    view.paste(other);
                    vec![WbAction::EditEditor(Box::new(view))]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn toggle_sidebar(&mut self, data: &WorkbenchData) -> Vec<WbAction> {
        if !layout::sidebar_fits(self.last_frame.0) {
            self.overlay = Some(Overlay::PanelFull);
        } else if self.sidebar_visible {
            self.sidebar_visible = false;
        } else {
            self.sidebar_visible = true;
            // Showing the rail lands its cursor on the conversation on screen,
            // not on row 0 of a list the reader never looked at: `enter` there
            // would open somebody else's session.
            let row = self.current_row(data);
            self.select_row(row, data);
        }
        if layout::sidebar_fits(self.last_frame.0) {
            vec![WbAction::SetPreferences]
        } else {
            vec![WbAction::Redraw]
        }
    }

    fn open_palette(&mut self) {
        self.overlay = Some(Overlay::Palette);
        self.palette_query.clear();
        self.palette_index = 0;
    }

    /// Put the rail's cursor on the conversation on screen.
    ///
    /// The app calls this after a switch it did not make through the rail (the
    /// `ctrl+r` picker, a click on the launchpad's recents): the transcript moved,
    /// so the highlighted row has to move with it, or the rail names a
    /// conversation the screen is not showing.
    pub fn follow_current(&mut self, data: &WorkbenchData) {
        let row = self.current_row(data);
        self.select_row(row, data);
    }

    /// Move the conversation (`up` negative = towards the tail), and ask for an
    /// older page when the top is reached.
    ///
    /// **The conversation, always** — even while the rail has the keys. Paging
    /// through the transcript is the one thing this key means; a rail that
    /// answered `pageUp` with its own list made the same key do two jobs and
    /// left the transcript unreachable without leaving the rail first. The rail
    /// scrolls where it should: its cursor walks with `↑`/`↓`, the wheel over
    /// the rail moves it, and the full-screen panel on a narrow terminal has its
    /// own keys (`Overlay::PanelFull`).
    ///
    /// One method for the keys and the wheel: a scroll offset the surface keeps
    /// in two places would disagree with itself the first time a key and the
    /// wheel alternated.
    fn scroll(&mut self, up: i32, data: &WorkbenchData) -> Vec<WbAction> {
        let total = data.messages.len();
        // `chat_scroll` counts rows up from the tail: 0 is pinned to the newest
        // row, and the ceiling is the offset that puts the oldest loaded row on
        // the band's top row — the window's own height away from the tail.
        //
        // Counting rows alone (the old `total - 1`) ignored the window twice
        // over: a conversation that fits the band could still be scrolled, which
        // painted blank rows above it and hid rows the terminal was tall enough
        // to show, and a long one stored offsets the painter then clamped, so
        // the first presses of `↑` moved the offset without moving the screen.
        let ceiling = total.saturating_sub(self.chat_window);
        let at_top = self.chat_scroll >= ceiling && total > 0;
        self.scroll.scroll(up, ceiling);
        self.chat_scroll = self.scroll.offset;
        if up < 0 && at_top {
            // Nothing older is loaded: the app may fetch one more page.
            return vec![WbAction::LoadOlder];
        }
        vec![WbAction::Scroll(up)]
    }

    // ─── the rail's own cursor ───────────────────────────────────────

    /// The panel's rows, as the renderer paints them.
    fn panel_rows(&self, data: &WorkbenchData) -> Vec<panels::Row> {
        self.panel_model(data).rows
    }

    fn panel_model(&self, data: &WorkbenchData) -> panels::Model {
        panels::Model::new(self.panel, data, &self.rail, &self.expanded_sessions)
    }

    fn toggle_children(&mut self, index: usize, id: &str) -> Vec<WbAction> {
        if !self.expanded_sessions.remove(id) {
            self.expanded_sessions.insert(id.to_owned());
        }
        self.sidebar_index = index;
        let scroll = &mut self.panel_scroll[self.panel.index()];
        *scroll = (*scroll).min(index);
        vec![WbAction::Redraw]
    }

    /// Only an explicit Enter toggles a branch. Walking onto the row or
    /// clicking its title still opens the conversation.
    fn enter_rail(&mut self, data: &WorkbenchData) -> Vec<WbAction> {
        let model = self.panel_model(data);
        let index = self.sidebar_index;
        if let Some(at) = model.parent_at(index) {
            return self.toggle_children(index, &data.sessions[at].id);
        }
        match model.rows.get(index) {
            Some(panels::Row::Workspace(at)) => self.toggle_workspace(*at, data),
            Some(panels::Row::Session(at)) => {
                vec![WbAction::SwitchSession(data.sessions[*at].id.clone())]
            }
            _ => Vec::new(),
        }
    }

    /// Fold a workspace's conversations away, or unfold them.
    ///
    /// The cursor stays on the heading it acted on, which is what lets `enter`
    /// be pressed twice: the second one opens it again instead of the cursor
    /// having moved to a conversation it never asked for.
    ///
    /// A fold is remembered (`settings.json`, see [`Self::rail`]), so the
    /// action list carries the save with it: a rail the reader folded is the
    /// rail the next terminal opens.
    fn toggle_workspace(&mut self, at: usize, data: &WorkbenchData) -> Vec<WbAction> {
        let Some(workspace) = data.workspaces.get(at) else {
            return Vec::new();
        };
        let path = workspace.path.clone();
        if !self.rail.remove(&path) {
            self.rail.insert(path);
        }
        vec![WbAction::Redraw, WbAction::SetPreferences]
    }

    /// Adopt the folds a previous start left in `settings.json`.
    ///
    /// Paths that no longer name a workspace are kept: an unmounted volume is
    /// not a group the reader un-folded, and it should come back folded.
    pub fn set_folded_workspaces(&mut self, paths: impl IntoIterator<Item = String>) {
        self.rail = paths.into_iter().collect();
    }

    /// The folds a start has to write back, sorted so the file does not shuffle.
    pub fn folded_workspaces(&self) -> Vec<String> {
        self.rail.iter().cloned().collect()
    }

    /// The row the conversation on screen stands on, if the panel lists it.
    fn current_row(&self, data: &WorkbenchData) -> Option<usize> {
        self.panel_model(data).current_row(data)
    }

    /// Put the rail's cursor on `row`, if that row holds something the cursor
    /// can stand on (a conversation, or a workspace heading that folds).
    fn select_row(&mut self, row: Option<usize>, data: &WorkbenchData) {
        let rows = self.panel_rows(data);
        if let Some(row) = row.filter(|row| rows.get(*row).is_some_and(|row| row.selectable())) {
            self.sidebar_index = row;
        } else if let Some(first) = panels::first_session(&rows, 0) {
            self.sidebar_index = first;
        } else {
            self.sidebar_index = 0;
        }
    }

    /// The conversation one rail row away from the cursor, without moving it.
    ///
    /// The counterpart of [`Self::step_session`] for a reader who is *not*
    /// stepping (yet): the driver warms the two conversations a step could land
    /// on, so the step itself finds its page already materialized (see
    /// `Live::prefetch_page`). Same walk, same rules: a caption is not a stop, a
    /// step over a workspace heading still lands on a conversation, and the end
    /// of the list answers `None`.
    pub(crate) fn session_beside(&self, data: &WorkbenchData, direction: i32) -> Option<String> {
        if direction == 0 {
            return None;
        }
        let rows = self.panel_rows(data);
        let headings = self.panel == PanelId::Workspaces;
        let from = match rows.get(self.sidebar_index) {
            Some(row) if row.selectable() => self.sidebar_index,
            _ => self.current_row(data).unwrap_or(self.sidebar_index),
        };
        let next = if headings {
            panels::step_row(&rows, from, direction)
        } else {
            panels::step_session(&rows, from, direction)
        }?;
        rows.get(next)
            .and_then(|row| row.session())
            .and_then(|index| data.sessions.get(index))
            .map(|session| session.id.clone())
    }

    /// The conversation's openable spans, rescanned only when something they
    /// were derived from changed.
    ///
    /// Shared with the compositor ([`screen::conversation`]) deliberately: the
    /// rows that are highlighted and the rows that answer a click have to be the
    /// same list, and two scans could disagree on the frame they straddle.
    ///
    /// The conversation's openable spans, rescanned only when something they
    /// were derived from changed.
    pub(crate) fn link_spans(&mut self, data: &WorkbenchData) -> &[links::LinkSpan] {
        self.links.spans(
            &data.messages,
            &data.session.cwd,
            data.revision,
            self.chat_inner,
        )
    }

    /// The conversation's openable things, in reading order: its links and
    /// pictures, and the transcript's own rows that open something.
    ///
    /// One walk over two lists rather than two walks. The reader is moving a
    /// cursor down a page, and which of the two a stop belongs to is an
    /// implementation detail they should never have to think about — the row
    /// with `▸ 61 tool calls · 30 thoughts` on it sits between two links on the
    /// same page, so the cursor has to pass them in the order the page shows.
    pub(crate) fn chat_stops(&mut self, data: &WorkbenchData) -> Vec<ChatStop> {
        let mut keyed: Vec<(usize, usize, ChatStop)> = Vec::new();
        for (index, span) in self.link_spans(data).iter().enumerate() {
            keyed.push((span.row, span.start, ChatStop::Link(index)));
        }
        for stop in &data.row_stops {
            keyed.push((stop.row, stop.start, ChatStop::Row(stop.clone())));
        }
        keyed.sort_by_key(|(row, column, _)| (*row, *column));
        keyed.into_iter().map(|(_, _, stop)| stop).collect()
    }

    /// The stop `tab` has the cursor on, if the list still has it.
    pub(crate) fn selected_stop(&mut self, data: &WorkbenchData) -> Option<ChatStop> {
        let index = self.chat_index?;
        let stops = self.chat_stops(data);
        if stops.is_empty() {
            self.chat_index = None;
            return None;
        }
        let selected = index.min(stops.len() - 1);
        if selected != index {
            self.chat_index = Some(selected);
        }
        stops.into_iter().nth(selected)
    }

    /// Which rendered row the cursor is on — the link's row or the transcript
    /// row itself. The frame scrolls the transcript to it, the way a search
    /// result brings itself into view.
    pub(crate) fn selected_stop_row(&mut self, data: &WorkbenchData) -> Option<usize> {
        let stop = self.selected_stop(data)?;
        match stop {
            ChatStop::Link(index) => self.link_spans(data).get(index).map(|span| span.row),
            ChatStop::Row(stop) => Some(stop.row),
        }
    }

    /// `tab` / `shift+tab`: step the conversation cursor, wrapping at both ends.
    ///
    /// It wraps rather than stopping because the reader is walking a short list
    /// inside a long transcript: running off the last stop and having nothing
    /// happen reads as "this conversation has nothing to open", when the first
    /// one is one more press away.
    ///
    /// The walk starts from the window, not from the transcript: a reader who
    /// scrolled up into history and pressed `tab` used to land on the first link
    /// of a conversation that may begin two thousand rows above them. So with no
    /// cursor yet — or with one the reader scrolled away from — the first press
    /// puts the cursor on the stop at the window's own edge, and only a press
    /// that steps off that edge leaves the window (see [`Self::stop_reveal`] for
    /// the frame that follows it).
    fn step_stop(&mut self, delta: isize, data: &WorkbenchData) -> Vec<WbAction> {
        // The walk needs the rows, not just the stops: what makes a stop
        // reachable is where it is painted, and the window is about rows.
        let link_rows: Vec<usize> = self.link_spans(data).iter().map(|span| span.row).collect();
        let stops = self.chat_stops(data);
        if stops.is_empty() {
            self.chat_index = None;
            return vec![WbAction::Redraw];
        }
        let rows: Vec<usize> = stops
            .iter()
            .map(|stop| match stop {
                ChatStop::Link(index) => link_rows[*index],
                ChatStop::Row(stop) => stop.row,
            })
            .collect();
        let count = stops.len();
        let (start, end) = self.chat_shown_rows(data.messages.len());
        let on_screen = |row: usize| row >= start && row < end;
        // A reveal still waiting for its frame means the window is simply behind
        // the cursor the last press placed: that cursor is the reader's, and the
        // next press steps from it rather than starting the walk over.
        let owned = |row: usize| self.stop_reveal || on_screen(row);
        let next = match self.chat_index {
            Some(index) if rows.get(index).is_some_and(|row| owned(*row)) => {
                (index as isize + delta).rem_euclid(count as isize) as usize
            }
            // No cursor, or one the keys took away: the walk starts again at
            // the window's own edge — the first stop on screen going forward,
            // the last one going back. A window that holds no stop at all takes
            // the nearest one outside it, so a reader paging through prose lands
            // on the link just past the edge rather than at the far end of the
            // conversation; the frame that paints it scrolls to it.
            _ if delta < 0 => rows
                .iter()
                .rposition(|row| *row < end)
                .or_else(|| rows.iter().position(|row| *row >= end))
                .unwrap_or(count - 1),
            _ => rows
                .iter()
                .position(|row| on_screen(*row))
                .or_else(|| rows.iter().position(|row| *row >= start))
                .unwrap_or(count - 1),
        };
        self.chat_index = Some(next);
        // The transcript follows a cursor that moved; see `stop_reveal`.
        self.stop_reveal = true;
        vec![WbAction::Redraw]
    }

    /// `enter` on the conversation cursor: a URL goes to the browser, a
    /// conversation link switches to it, a file opens in the preview box — a
    /// picture as a picture — and a transcript row opens what it hides.
    fn open_stop(&mut self, data: &WorkbenchData) -> Vec<WbAction> {
        let Some(stop) = self.selected_stop(data) else {
            return Vec::new();
        };
        match stop {
            ChatStop::Row(stop) => match &stop.action {
                // The control under a reply changes nothing on screen: it is
                // one press, answered by the driver (which owns the clipboard).
                crate::components::chat_area::RowAction::Copy { .. } => {
                    vec![WbAction::CopyMessage(stop.row)]
                }
                _ => {
                    // The transcript is about to change height because of what
                    // the reader pressed. Remember what it is worth now; the
                    // next frame compares (see `anchor_after_row_toggle`).
                    self.row_toggle_anchor = Some(data.messages.len());
                    vec![WbAction::ToggleChatRow(stop.row)]
                }
            },
            ChatStop::Link(index) => {
                let Some(span) = self.link_spans(data).get(index).cloned() else {
                    return Vec::new();
                };
                match span.target {
                    links::LinkTarget::Url(url) => vec![WbAction::OpenUrl(url)],
                    links::LinkTarget::Session(id) => vec![WbAction::SwitchSession(id)],
                    // A file the conversation named — a link, or a picture's
                    // caption: the box steps through this session's pictures,
                    // not the folder the path happens to sit in.
                    links::LinkTarget::File(path) => vec![WbAction::PreviewChatFile(path)],
                }
            }
        }
    }

    /// The index in [`Self::chat_stops`] that a click names: the row's own stop,
    /// by the rendered line it sits on.
    ///
    /// The row's *control* is not a candidate: it answers to
    /// `chat.button.<row>.copy` and is resolved by [`Self::button_stop_index`],
    /// so a `chat.row.` id can never land on the chip that shares its row.
    fn row_stop_index(&mut self, row: usize, data: &WorkbenchData) -> Option<usize> {
        use crate::components::chat_area::RowAction;
        self.chat_stops(data).iter().position(|stop| {
            matches!(
                stop,
                ChatStop::Row(check)
                    if check.row == row
                        && !matches!(check.action, RowAction::Copy { .. })
            )
        })
    }

    /// The index in [`Self::chat_stops`] of the control on a row: separated
    /// because the chip shares its rendered row with the rows that open things,
    /// and a `chat.row.` id must never land on it.
    fn button_stop_index(&mut self, row: usize, copy: bool, data: &WorkbenchData) -> Option<usize> {
        use crate::components::chat_area::RowAction;
        self.chat_stops(data).iter().position(|stop| match stop {
            ChatStop::Row(check) if check.row == row => match &check.action {
                RowAction::Copy { .. } => copy,
                _ => false,
            },
            _ => false,
        })
    }

    /// `enter`/`→` on a tree row (the files panel): a directory opens, a file
    /// previews.
    fn open_tree_row(&mut self, index: usize, data: &WorkbenchData) -> Vec<WbAction> {
        let Some(node) = data.tree.get(index) else {
            return Vec::new();
        };
        let path = node.path.to_string_lossy().to_string();
        if node.is_dir() {
            vec![WbAction::ToggleFolder(path)]
        } else {
            vec![WbAction::PreviewFile(path)]
        }
    }

    /// `backspace`/`←` on a tree row: close the directory, or jump to the one
    /// that holds the row.
    ///
    /// It is the file browser's "up one" rather than a key stolen from a tab
    /// strip: the tree is its own panel, so `←`/`→` have no tab to switch here.
    fn close_tree_row(&mut self, index: usize, data: &WorkbenchData) -> Vec<WbAction> {
        let Some(node) = data.tree.get(index) else {
            return Vec::new();
        };
        if node.is_dir() && node.expanded {
            return vec![WbAction::ToggleFolder(
                node.path.to_string_lossy().to_string(),
            )];
        }
        // Not open: up to the directory this row sits in. `depth` is the flat
        // tree's own record of nesting, so the parent is the first row above
        // with a smaller depth.
        let depth = node.depth;
        if depth == 0 {
            return Vec::new();
        }
        if let Some(parent) = (0..index)
            .rev()
            .find(|above| data.tree.get(*above).is_some_and(|row| row.depth < depth))
        {
            self.files_index = parent;
        }
        vec![WbAction::Redraw]
    }

    /// The conversation under the rail's cursor.
    ///
    /// A pin names a conversation, not the directory it ran in: pinning the
    /// workspace took every conversation in that directory along with it, which
    /// is not what "keep this one where I can find it" means.
    fn selected_session<'a>(&'a self, data: &'a WorkbenchData) -> Option<&'a state::SessionRow> {
        let rows = self.panel_rows(data);
        let index = rows.get(self.sidebar_index)?.session()?;
        data.sessions.get(index)
    }

    /// Pin or unpin the conversation under the rail's cursor.
    ///
    /// `pub(crate)` because the *driver* applies it: the verb is `/pin` (draft
    /// and palette), and a command reaches the surface through
    /// `surface_command`, which answers a notice rather than an action list.
    ///
    /// There is nothing to pin on the launchpad: the conversation the verb is
    /// about is the one the first message creates, and it does not exist yet —
    /// so a pin there would name a row the reader never chose (the rail's
    /// cursor may sit on any old conversation) and, worse, look like it pinned
    /// the new session.
    pub(crate) fn toggle_pin_selected(&mut self, data: &WorkbenchData) -> Vec<WbAction> {
        if data.on_launchpad() {
            return vec![WbAction::Notice(
                t(self.lang, Key::NoticePinNewSession).to_string(),
            )];
        }
        match self.selected_session(data) {
            Some(session) => vec![WbAction::SetSessionPinned {
                id: session.id.clone(),
                pinned: !session.pinned,
            }],
            None => vec![WbAction::Notice(
                t(self.lang, Key::NoticePinUnavailable).to_string(),
            )],
        }
    }

    /// The conversation a delete would name: the row under the rail's cursor
    /// when the rail is on screen, otherwise the conversation on screen.
    ///
    /// One lookup for the chord and the palette verb, so the two doors can never
    /// disagree about which conversation they mean.
    fn delete_target_of(&self, data: &WorkbenchData) -> Option<DeleteTarget> {
        let from_rail = if self.sidebar_visible && layout::sidebar_fits(self.last_frame.0) {
            self.panel_rows(data)
                .get(self.sidebar_index)
                .and_then(|row| row.session())
        } else {
            None
        };
        let index = match from_rail {
            Some(index) => index,
            None => data.sessions.iter().position(|row| row.current)?,
        };
        let session = data.sessions.get(index)?;
        Some(DeleteTarget {
            id: session.id.clone(),
            title: session.title.clone(),
            workspace: session.workspace.clone(),
        })
    }

    /// Open the confirm box for the conversation a delete would name, and
    /// answer `Some(notice)` when there is none to name.
    ///
    /// The box, not the key, is what deletes: it says which conversation would
    /// go and where it lives, and only its `enter` produces
    /// [`WbAction::DeleteSession`]. That is what keeps one mistyped chord from
    /// costing a conversation.
    fn ask_delete(&mut self, data: &WorkbenchData) -> Option<String> {
        match self.delete_target_of(data) {
            Some(target) => {
                self.delete_target = Some(target);
                self.overlay = Some(Overlay::DeleteSession);
                None
            }
            // Nothing is attached and no row is under the cursor: a box naming
            // nothing would be a dead end, so the notice row says so instead.
            None => Some(t(self.lang, Key::NoticeNothingToDelete).to_string()),
        }
    }

    /// Step the rail's cursor, with the conversation following it.
    ///
    /// This is the one door for `shift+↑`/`shift+↓`, from anywhere: a highlighted
    /// row the chat is not showing names a conversation the screen does not
    /// have, so a step that lands on one opens it.
    ///
    /// 最近's rows *are* conversations, so every step switches. 工作区's rows also
    /// hold the workspace headings, which are targets of their own (`enter`
    /// folds one), so the cursor stops on those too and a step that lands on one
    /// switches nothing — a reader walking the tree asked to look, not to leave
    /// the conversation they are reading.
    ///
    /// The driver calls this once per input burst with the *net* step a held key
    /// accumulated: every step still moves the cursor, but the conversation is
    /// switched once — a switch is two round trips and a transcript load, and
    /// paying that per key repeat is what made the rail feel stuck.
    pub(crate) fn step_session(&mut self, delta: i32, data: &WorkbenchData) -> Vec<WbAction> {
        if delta == 0 {
            return Vec::new();
        }
        let rows = self.panel_rows(data);
        let direction = if delta < 0 { -1 } else { 1 };
        let headings = self.panel == PanelId::Workspaces;
        // The cursor may stand on nothing yet (a fresh rail) or on a section
        // caption: start from the conversation on screen so the first press
        // moves *one* step.
        let mut from = match rows.get(self.sidebar_index) {
            Some(row) if row.selectable() => self.sidebar_index,
            _ => self.current_row(data).unwrap_or(self.sidebar_index),
        };
        let mut moved = false;
        for _ in 0..delta.unsigned_abs() {
            let next = if headings {
                panels::step_row(&rows, from, direction)
            } else {
                panels::step_session(&rows, from, direction)
            };
            let Some(next) = next else {
                // The list ends here: further steps have nowhere to go, and the
                // one conversation we did move to is still the right answer.
                break;
            };
            from = next;
            moved = true;
        }
        if !moved {
            return Vec::new();
        }
        self.sidebar_index = from;
        let index = self.panel.index();
        if self.sidebar_index < self.panel_scroll[index] {
            self.panel_scroll[index] = self.sidebar_index;
        }
        if let Some(at) = rows[from].session() {
            vec![WbAction::SwitchSession(data.sessions[at].id.clone())]
        } else {
            vec![WbAction::Redraw]
        }
    }

    /// Page the rail's list without moving its cursor.
    ///
    /// `shift+pageUp`/`shift+pageDown` scroll what the rail is showing, which is
    /// what the wheel over it does; the cursor is the conversation on screen and
    /// stays where the chat is. The window is clamped so the last row can still
    /// reach the bottom.
    fn page_rail(&mut self, pages: i32, data: &WorkbenchData) -> Vec<WbAction> {
        let sidebar_w = if self.sidebar_visible {
            self.sidebar_w
        } else {
            0
        };
        let frame = layout::layout_with_position(
            self.last_frame.0,
            self.last_frame.1,
            sidebar_w,
            self.sidebar_position,
        );
        let Some(rect) = frame.sidebar else {
            return Vec::new();
        };
        // The tab strip is one row over the list and the hint one row under it.
        let window = (rect.h as usize).saturating_sub(2).max(1);
        let rows = self.panel_rows(data).len();
        let max = rows.saturating_sub(window);
        let page = (window as i32) * pages;
        let index = self.panel.index();
        let next = (self.panel_scroll[index] as i32 + page).clamp(0, max as i32) as usize;
        self.panel_scroll[index] = next;
        vec![WbAction::Redraw]
    }

    /// The preview box's keys: zoom a picture, pan it, scroll a document.
    ///
    /// Returns `None` for a key it does not own, so the caller can fall through
    /// to the global map — `ctrl+p` still opens the palette over a preview, the
    /// same way it does over every other box.
    fn preview_key(&mut self, key: &str, data: &WorkbenchData) -> Option<Vec<WbAction>> {
        let is_image = matches!(data.preview, Some(state::PreviewView::Image { .. }));
        match key {
            "escape" | "q" => {
                // Out one level: back to the panel the file was opened from,
                // and only from there to the chat.
                self.overlay = self.preview_return.take();
                Some(vec![WbAction::Redraw])
            }
            "+" | "=" | ZOOM_IN => {
                if is_image {
                    self.preview_zoom = (self.preview_zoom + 1).min(MAX_PREVIEW_ZOOM);
                } else {
                    // A document has nothing to zoom: "further in" is up, which
                    // is also what a wheel-up means here.
                    self.preview_scroll = self.preview_scroll.saturating_sub(3);
                }
                Some(vec![WbAction::Redraw])
            }
            "-" | "_" | ZOOM_OUT => {
                if is_image {
                    self.preview_zoom = self.preview_zoom.saturating_sub(1).max(1);
                    self.preview_pan = (0, 0);
                } else {
                    self.preview_scroll = self.preview_scroll.saturating_add(3);
                }
                Some(vec![WbAction::Redraw])
            }
            "0" | ZOOM_FIT => {
                self.preview_zoom = 1;
                self.preview_pan = (0, 0);
                self.preview_scroll = 0;
                Some(vec![WbAction::Redraw])
            }
            // `[` / `]` walk the folder's other pictures: the keys a reader has
            // for "previous/next" everywhere else in this surface, and the same
            // gesture as the box's own two step buttons.
            "[" | PREV_IMAGE => {
                let step = self.preview_step(-1);
                Some(step)
            }
            "]" | NEXT_IMAGE => {
                let step = self.preview_step(1);
                Some(step)
            }
            // A zoomed picture pans; a document scrolls. One key, two readings
            // of "further into the thing", decided by what is in the box.
            "left" | "shift+left" => Some(self.pan_preview(-2, 0)),
            "right" | "shift+right" => Some(self.pan_preview(2, 0)),
            // The box keeps the shift arrows the rail uses for its chords: a
            // preview that let `shift+↑↓` switch the conversation underneath it
            // would repaint the workspace a picture was opened from.
            "up" | "shift+up" => Some(self.pan_preview(0, -1)),
            "down" | "shift+down" => Some(self.pan_preview(0, 1)),
            "pageUp" => Some(self.page_preview(-1)),
            "pageDown" => Some(self.page_preview(1)),
            _ => None,
        }
    }

    /// Step to the previous (`-1`) or next picture beside the open one.
    ///
    /// The list came with the preview — the folder the file was opened from, or
    /// the conversation's own pictures (see [`PreviewScope`]) — and the step
    /// asks for the neighbouring entry in that same list. At either end nothing
    /// moves: the box keeps showing the picture it has rather than wrapping into
    /// a list the reader did not ask for.
    fn preview_step(&mut self, delta: i32) -> Vec<WbAction> {
        if self.preview_siblings.len() < 2 {
            return vec![WbAction::Redraw];
        }
        let next = self.preview_index as i32 + delta;
        if next < 0 || next as usize >= self.preview_siblings.len() {
            return vec![WbAction::Redraw];
        }
        self.preview_index = next as usize;
        self.reset_preview();
        let path = self.preview_siblings[next as usize].clone();
        // The step stays in the list it came from: a folder's next picture is a
        // file, a conversation's next picture is that conversation's.
        vec![match self.preview_scope {
            PreviewScope::Folder => WbAction::PreviewFile(path),
            PreviewScope::Conversation => WbAction::PreviewChatFile(path),
        }]
    }

    /// The pictures beside the one in the box, in the order their list holds
    /// them, and where the open one sits. The driver calls this when a preview
    /// opens; an empty list is a box with nothing to step through.
    pub fn set_preview_siblings(&mut self, (siblings, index): (Vec<String>, usize)) {
        self.preview_siblings = siblings;
        self.preview_index = index.min(self.preview_siblings.len().saturating_sub(1));
    }

    /// Pan by cells, or scroll a document by rows.
    fn pan_preview(&mut self, dx: i32, dy: i32) -> Vec<WbAction> {
        if self.preview_scroll > 0 || self.preview_zoom == 1 {
            // Not zoomed in (or the box holds text): `↑`/`↓` are scroll keys.
            if self.preview_scroll > 0 {
                let next = (self.preview_scroll as i32 + dy).max(0) as usize;
                self.preview_scroll = next;
            } else if dy != 0 {
                self.preview_scroll = (self.preview_scroll as i32 + dy * 3).max(0) as usize;
            }
        }
        if dx != 0 || self.preview_zoom > 1 {
            self.preview_pan = (self.preview_pan.0 + dx, self.preview_pan.1 + dy);
        }
        vec![WbAction::Redraw]
    }

    /// A window of a document at a time.
    fn page_preview(&mut self, pages: i32) -> Vec<WbAction> {
        let step = (self.list_page.max(1) as i32) * pages;
        self.preview_scroll = (self.preview_scroll as i32 + step).max(0) as usize;
        vec![WbAction::Redraw]
    }

    /// Reset the box's view state: called whenever a new file opens, so a zoom
    /// chosen for one picture does not arrive on the next one.
    pub fn reset_preview(&mut self) {
        self.preview_zoom = 1;
        self.preview_pan = (0, 0);
        self.preview_scroll = 0;
    }

    /// Put the preview box on screen, over whatever the reader was reading.
    ///
    /// The box is a *level*, not a replacement: a file opened from the files
    /// tree comes back to that tree on `esc`, and one opened from the repository
    /// browser comes back to the browser — `esc` walks out one level at a time
    /// and only the last one lands on the chat. Whatever was on screen when the
    /// box opened is what it returns to; a picture that came from the draft
    /// itself (the attachment count on the composer's title) returns to the
    /// chat, because there was nothing under it.
    pub fn open_preview(&mut self, scope: PreviewScope) {
        self.preview_scope = scope;
        // A step inside the box is still the same visit: it keeps the level the
        // first file was opened over, so `esc` walks back to the panel that one
        // came from instead of skipping it.
        self.preview_return = match self.overlay {
            Some(Overlay::FilePreview) => self.preview_return.take(),
            overlay => overlay,
        };
        self.overlay = Some(Overlay::FilePreview);
    }

    fn handle_overlay_key(
        &mut self,
        overlay: Overlay,
        key: &str,
        data: &WorkbenchData,
    ) -> Vec<WbAction> {
        if overlay == Overlay::Git {
            return self.handle_git_key(key, data);
        }
        if overlay == Overlay::Files {
            return self.handle_files_key(key, data);
        }
        if matches!(
            overlay,
            Overlay::Approval | Overlay::Diff | Overlay::Fork | Overlay::Worktree
        ) {
            return self.handle_workflow_key(overlay, key, data);
        }
        // The confirm box answers two verbs and nothing else. `esc` is the
        // important one: a box that can only be answered yes is not a question.
        if overlay == Overlay::DeleteSession {
            return match key {
                "enter" | "y" => {
                    let target = self.delete_target.take();
                    self.overlay = None;
                    match target {
                        Some(target) => vec![WbAction::DeleteSession(target.id)],
                        None => vec![WbAction::Redraw],
                    }
                }
                "escape" | "q" | "n" => {
                    self.delete_target = None;
                    self.overlay = None;
                    vec![WbAction::Redraw]
                }
                _ => Vec::new(),
            };
        }
        match overlay {
            // Answered above, before the box's neighbours are consulted.
            Overlay::DeleteSession => Vec::new(),
            Overlay::Queue => match key {
                "escape" | "q" => {
                    self.overlay = None;
                    vec![WbAction::Redraw]
                }
                "pageUp" => {
                    self.queue_index = self.queue_index.saturating_sub(self.list_page.max(1));
                    vec![WbAction::Redraw]
                }
                "pageDown" => {
                    self.queue_index = (self.queue_index + self.list_page.max(1))
                        .min(data.queue.len().saturating_sub(1));
                    vec![WbAction::Redraw]
                }
                "up" => {
                    self.queue_index = self.queue_index.saturating_sub(1);
                    vec![WbAction::Redraw]
                }
                "down" => {
                    self.queue_index =
                        (self.queue_index + 1).min(data.queue.len().saturating_sub(1));
                    vec![WbAction::Redraw]
                }
                "x" | "d" | "delete" => data
                    .queue
                    .get(self.queue_index)
                    .map(|row| vec![WbAction::CancelQueued(row.run_id.clone())])
                    .unwrap_or_default(),
                "r" | "enter" => {
                    self.overlay = None;
                    data.queue
                        .get(self.queue_index)
                        .map(|row| vec![WbAction::RecallQueued(row.run_id.clone())])
                        .unwrap_or_default()
                }
                _ => Vec::new(),
            },
            Overlay::Preferences => match key {
                "pageUp" => {
                    self.preferences_index =
                        self.preferences_index.saturating_sub(self.list_page.max(1));
                    vec![WbAction::Redraw]
                }
                "pageDown" => {
                    self.preferences_index = (self.preferences_index + self.list_page.max(1))
                        .min(preferences::PREFERENCE_ROWS.len() - 1);
                    vec![WbAction::Redraw]
                }
                "escape" | "q" => {
                    self.overlay = None;
                    vec![WbAction::Redraw]
                }
                "up" | "k" => {
                    self.preferences_index = self.preferences_index.saturating_sub(1);
                    vec![WbAction::Redraw]
                }
                "down" | "j" => {
                    self.preferences_index =
                        (self.preferences_index + 1).min(preferences::PREFERENCE_ROWS.len() - 1);
                    vec![WbAction::Redraw]
                }
                "left" | "right" | "enter" => {
                    let row = preferences::PREFERENCE_ROWS[self.preferences_index];
                    let direction = if key == "left" { -1 } else { 1 };
                    match row {
                        preferences::PreferenceRow::Position => {
                            self.sidebar_position = self.sidebar_position.next()
                        }
                        preferences::PreferenceRow::Width => {
                            self.sidebar_w = (self.sidebar_w as i32 + direction * 2)
                                .clamp(layout::SIDEBAR_MIN as i32, layout::SIDEBAR_MAX as i32)
                                as u16;
                        }
                        preferences::PreferenceRow::SidebarVisible => {
                            // The menu is a second door to what the rail's own
                            // button does.
                            self.sidebar_visible = !self.sidebar_visible;
                        }
                        preferences::PreferenceRow::Mouse => {
                            return vec![WbAction::ToggleMouse];
                        }
                        preferences::PreferenceRow::Notifications => {
                            self.notify.enabled = !self.notify.enabled;
                        }
                        preferences::PreferenceRow::NotificationBell => {
                            self.notify.bell = !self.notify.bell;
                        }
                        // A menu, not a toggle: the boxes `/lang` and `/theme`
                        // open, reached from the box the reader is already in.
                        preferences::PreferenceRow::Language => {
                            if key != "enter" {
                                return Vec::new();
                            }
                            return self.open_preference_picker(PickerKind::Language, data);
                        }
                        preferences::PreferenceRow::Theme => {
                            if key != "enter" {
                                return Vec::new();
                            }
                            return self.open_preference_picker(PickerKind::Theme, data);
                        }
                        preferences::PreferenceRow::Shortcuts => {
                            if key != "enter" {
                                return Vec::new();
                            }
                            self.overlay = Some(Overlay::Keybindings);
                            self.awaiting_keybinding = false;
                            return vec![WbAction::Redraw];
                        }
                        preferences::PreferenceRow::Reset => {
                            if key != "enter" {
                                return Vec::new();
                            }
                            // "Restore defaults" is every row above it: the
                            // layout, the language and the palette that
                            // follows the terminal again. Leaving the two
                            // rows the menu now shows untouched is what made
                            // the verb a half-truth.
                            self.set_preferences(preferences::LayoutPreferences::default());
                            self.set_language(LanguagePreference::System);
                            self.reset_theme();
                            return vec![
                                WbAction::SetPreferences,
                                WbAction::SetLanguage(LanguagePreference::System),
                                WbAction::ResetTheme,
                            ];
                        }
                    }
                    vec![WbAction::SetPreferences]
                }
                _ => Vec::new(),
            },
            Overlay::Keybindings => {
                if !self.awaiting_keybinding {
                    match key {
                        "pageUp" => {
                            self.keybinding_index =
                                self.keybinding_index.saturating_sub(self.list_page.max(1));
                            return vec![WbAction::Redraw];
                        }
                        "pageDown" => {
                            self.keybinding_index = (self.keybinding_index + self.list_page.max(1))
                                .min(preferences::ACTIONS.len() - 1);
                            return vec![WbAction::Redraw];
                        }
                        _ => {}
                    }
                }
                if self.awaiting_keybinding {
                    if key == "escape" {
                        self.awaiting_keybinding = false;
                        return vec![WbAction::Redraw];
                    }
                    let action = preferences::ACTIONS[self.keybinding_index];
                    if self.keys.bind(action, key).is_err() {
                        self.awaiting_keybinding = false;
                        return vec![WbAction::Notice(
                            t(self.lang, Key::NoticePreferenceInvalid).into(),
                        )];
                    }
                    self.awaiting_keybinding = false;
                    return vec![WbAction::SetKeybindings];
                }
                match key {
                    "escape" | "q" => {
                        self.overlay = Some(Overlay::Preferences);
                        vec![WbAction::Redraw]
                    }
                    "up" | "k" => {
                        self.keybinding_index = self.keybinding_index.saturating_sub(1);
                        vec![WbAction::Redraw]
                    }
                    "down" | "j" => {
                        self.keybinding_index =
                            (self.keybinding_index + 1).min(preferences::ACTIONS.len() - 1);
                        vec![WbAction::Redraw]
                    }
                    "enter" => {
                        self.awaiting_keybinding = true;
                        vec![WbAction::Redraw]
                    }
                    "r" => {
                        self.keys.reset();
                        vec![WbAction::SetKeybindings]
                    }
                    _ => Vec::new(),
                }
            }
            // Everything the preview owns was taken by `preview_key` before
            // this point; what is left is a key the box does not use.
            Overlay::FilePreview => Vec::new(),
            Overlay::Help => match key {
                "escape" | "q" | "?" | FULL_WIDTH_QUESTION | "enter" => {
                    self.overlay = None;
                    vec![WbAction::Redraw]
                }
                "down" | "j" => {
                    self.overlay_scroll += 1;
                    vec![WbAction::Redraw]
                }
                "up" | "k" => {
                    self.overlay_scroll = self.overlay_scroll.saturating_sub(1);
                    vec![WbAction::Redraw]
                }
                "pageDown" | "space" => {
                    self.overlay_scroll += 10;
                    vec![WbAction::Redraw]
                }
                "pageUp" => {
                    self.overlay_scroll = self.overlay_scroll.saturating_sub(10);
                    vec![WbAction::Redraw]
                }
                _ => Vec::new(),
            },
            Overlay::PanelFull => match key {
                "enter" => self.enter_rail(data),
                _ if self.keys.action(key) == Some(preferences::Action::NextSession) => {
                    vec![WbAction::SessionStep(1)]
                }
                _ if self.keys.action(key) == Some(preferences::Action::PrevSession) => {
                    vec![WbAction::SessionStep(-1)]
                }
                "escape" | "q" => {
                    self.overlay = None;
                    vec![WbAction::Redraw]
                }
                "down" | "j" => {
                    let index = self.panel.index();
                    self.panel_scroll[index] += 1;
                    vec![WbAction::Redraw]
                }
                "up" | "k" => {
                    let index = self.panel.index();
                    self.panel_scroll[index] = self.panel_scroll[index].saturating_sub(1);
                    vec![WbAction::Redraw]
                }
                _ => Vec::new(),
            },
            Overlay::Palette => match key {
                "escape" => {
                    self.overlay = None;
                    vec![WbAction::Redraw]
                }
                "enter" => {
                    let chosen = self.palette_selection(data);
                    self.overlay = None;
                    match chosen {
                        // A skill is a prompt token, not a verb the surface
                        // answers: running it here would be a command the agent
                        // never sees, so it fills the draft instead and the
                        // reader's next `enter` sends it.
                        Some(row) if row.is_skill() => vec![WbAction::EditInput {
                            text: row.fill(),
                            cursor: row.fill().len(),
                        }],
                        Some(row) => vec![WbAction::Command(row.command())],
                        None => vec![WbAction::Redraw],
                    }
                }
                // `tab` completes into the draft without leaving the palette's
                // meaning behind: the reader can then add arguments, exactly
                // like the desktop's composer.
                "tab" => match self.palette_selection(data) {
                    Some(row) => {
                        let fill = row.fill();
                        self.overlay = None;
                        vec![WbAction::EditInput {
                            text: fill.clone(),
                            cursor: fill.len(),
                        }]
                    }
                    None => Vec::new(),
                },
                "up" => {
                    self.palette_index = self.palette_index.saturating_sub(1);
                    vec![WbAction::Redraw]
                }
                // The columns are a second way to *see* one list, so a
                // horizontal step only moves the highlight into the other
                // column — the row at the same visual line, clamped to what the
                // neighbour has. On a narrow frame (one column) they do nothing:
                // there is nothing to step to.
                "left" | "right" => {
                    let rows = self.palette_rows(data);
                    let commands = rows.iter().take_while(|row| !row.is_skill()).count();
                    let current = self.palette_index.min(rows.len().saturating_sub(1));
                    if commands > 0 && commands < rows.len() {
                        self.palette_index = if key == "left" {
                            if current < commands {
                                current
                            } else {
                                (current - commands).min(commands - 1)
                            }
                        } else if current < commands {
                            (commands + current).min(rows.len() - 1)
                        } else {
                            current
                        };
                    }
                    vec![WbAction::Redraw]
                }
                "down" => {
                    let count = self.palette_rows(data).len();
                    if self.palette_index + 1 < count {
                        self.palette_index += 1;
                    }
                    vec![WbAction::Redraw]
                }
                "pageUp" => {
                    self.palette_index = self.palette_index.saturating_sub(self.list_page.max(1));
                    vec![WbAction::Redraw]
                }
                "pageDown" => {
                    let count = self.palette_rows(data).len();
                    self.palette_index =
                        (self.palette_index + self.list_page.max(1)).min(count.saturating_sub(1));
                    vec![WbAction::Redraw]
                }
                "backspace" => {
                    self.palette_query.pop();
                    self.palette_index = 0;
                    vec![WbAction::Redraw]
                }
                other if other.chars().count() == 1 && !other.starts_with("ctrl+") => {
                    self.palette_query.push_str(other);
                    self.palette_index = 0;
                    vec![WbAction::Redraw]
                }
                _ => Vec::new(),
            },
            Overlay::Approval
            | Overlay::Diff
            | Overlay::Git
            | Overlay::Files
            | Overlay::Fork
            | Overlay::Worktree => Vec::new(),
            Overlay::Picker(kind) => match key {
                "escape" => self.dismiss_picker(kind),
                "enter" => self.apply_picker(kind, data),
                // Only the arrows move the highlight: `j` and `k` are characters
                // in the incremental search here, unlike the help overlay.
                "up" => {
                    self.picker.move_by(-1, data);
                    self.preview_theme(data);
                    vec![WbAction::Redraw]
                }
                "down" => {
                    self.picker.move_by(1, data);
                    self.preview_theme(data);
                    vec![WbAction::Redraw]
                }
                "pageUp" => {
                    self.picker.page(-1, data);
                    self.preview_theme(data);
                    vec![WbAction::Redraw]
                }
                "pageDown" => {
                    self.picker.page(1, data);
                    self.preview_theme(data);
                    vec![WbAction::Redraw]
                }
                "left" | "right" if kind == PickerKind::Model => {
                    self.picker.slide(if key == "left" { -1 } else { 1 });
                    vec![WbAction::Redraw]
                }
                "backspace" => {
                    self.picker.backspace(data);
                    vec![WbAction::Redraw]
                }
                other if other.chars().count() == 1 && !other.starts_with("ctrl+") => {
                    for ch in other.chars() {
                        self.picker.push(ch, data);
                    }
                    self.preview_theme(data);
                    vec![WbAction::Redraw]
                }
                _ => Vec::new(),
            },
        }
    }

    /// The `/git` panel's keys. A tab switch and a cursor move both leave the
    /// panel open; `esc`/`q` close it, the same two keys every other list
    /// overlay answers to.
    /// The files panel's keys: a tree, so `enter` opens what the cursor stands
    /// on, `backspace`/`left` goes up a level, and `r` re-reads the directory.
    ///
    /// `esc`/`q` close it like every other list overlay, and the pointer can
    /// open rows too (`files.row.` in `click`).
    fn handle_files_key(&mut self, key: &str, data: &WorkbenchData) -> Vec<WbAction> {
        let count = data.tree.rows().len();
        let cursor = self.files_index.min(count.saturating_sub(1));
        match key {
            "escape" | "q" => {
                self.overlay = None;
                vec![WbAction::Redraw]
            }
            "up" | "k" => self.move_files(-1, data),
            "down" | "j" => self.move_files(1, data),
            "home" | "g" => self.select_file(0, data),
            "end" | "G" => self.select_file(count.saturating_sub(1), data),
            "pageUp" | "pageDown" | "space" => {
                let page = self.list_page.max(1) as i32;
                let delta = if key == "pageUp" { -page } else { page };
                self.move_files(delta, data)
            }
            "enter" | "right" | "l" => self.open_tree_row(cursor, data),
            "left" | "h" | "backspace" => self.close_tree_row(cursor, data),
            "r" => vec![WbAction::RefreshFiles],
            _ => Vec::new(),
        }
    }

    /// Move the tree's cursor, keeping the window on it — the same rule the
    /// rail's list follows, so a long tree scrolls rather than walking under a
    /// hidden edge.
    fn move_files(&mut self, delta: i32, data: &WorkbenchData) -> Vec<WbAction> {
        let count = data.tree.rows().len();
        if count == 0 {
            return Vec::new();
        }
        let current = self.files_index.min(count - 1) as i32;
        let next = (current + delta).clamp(0, count as i32 - 1) as usize;
        self.select_file(next, data)
    }

    fn select_file(&mut self, index: usize, data: &WorkbenchData) -> Vec<WbAction> {
        let count = data.tree.rows().len();
        if count == 0 {
            return Vec::new();
        }
        let index = index.min(count - 1);
        self.files_index = index;
        let slot = PanelId::Files.index();
        if index < self.panel_scroll[slot] {
            self.panel_scroll[slot] = index;
        }
        vec![WbAction::Redraw]
    }

    fn handle_git_key(&mut self, key: &str, data: &WorkbenchData) -> Vec<WbAction> {
        let Some(git) = data.git.as_ref() else {
            if matches!(key, "escape" | "q") {
                self.overlay = None;
            }
            return vec![WbAction::Redraw];
        };
        let selected = git
            .rows
            .get(self.workflow_index)
            .and_then(|row| row.key.clone());
        match key {
            "escape" | "q" => {
                self.overlay = None;
                self.overlay_scroll = 0;
                self.git_detail_focus = false;
                self.git_drag = None;
                vec![WbAction::Redraw]
            }
            // The tabs are numbered in the order they are painted, so the hint
            // row, the numbers and `GitSection::ALL` are one list.
            "1" | "2" | "3" | "4" | "5" | "6" => {
                let index = key.parse::<usize>().unwrap_or(1).saturating_sub(1);
                let section = state::GitSection::ALL[index.min(state::GitSection::ALL.len() - 1)];
                if section == git.section {
                    return Vec::new();
                }
                self.overlay_scroll = 0;
                // Another section is another document: a pan left over from the
                // log must not start the refs list half a row off.
                self.git_list_x = 0;
                self.git_detail_x = 0;
                vec![WbAction::GitSection(section)]
            }
            // `tab` is the pane switch and nothing else: the arrows are the
            // pane's own horizontal scroll, so a reader can pan the list and
            // then pan the patch without the focus moving under them.
            "tab" => {
                self.git_detail_focus = !self.git_detail_focus;
                vec![WbAction::Redraw]
            }
            "left" | "h" => self.scroll_git_horizontal(-1),
            "right" | "l" => self.scroll_git_horizontal(1),
            // Back to the left edge of the pane that has the keys.
            "0" => {
                if self.git_detail_focus {
                    self.git_detail_x = 0;
                } else {
                    self.git_list_x = 0;
                }
                vec![WbAction::Redraw]
            }
            "up" | "k" if !self.git_detail_focus => self.move_git(data, -1),
            "down" | "j" if !self.git_detail_focus => self.move_git(data, 1),
            "up" | "k" => {
                self.overlay_scroll = self.overlay_scroll.saturating_sub(1);
                self.clamp_git_scroll(1);
                vec![WbAction::Redraw]
            }
            "down" | "j" => {
                self.overlay_scroll += 1;
                self.clamp_git_scroll(1);
                vec![WbAction::Redraw]
            }
            "pageUp" | "pageDown" if self.git_split || self.git_detail_focus => {
                // The detail is the pane with a body longer than the box, and in
                // the wide layout it is on screen beside the list whatever owns
                // the cursor — so the page keys page it, which is what a reader
                // scanning a long patch reaches for.
                let page = self.list_page.max(1);
                self.overlay_scroll = if key == "pageUp" {
                    self.overlay_scroll.saturating_sub(page)
                } else {
                    self.overlay_scroll + page
                };
                self.clamp_git_scroll(page);
                vec![WbAction::Redraw]
            }
            "pageUp" | "pageDown" | "space" => {
                let page = self.list_page.max(1);
                let back = key == "pageUp";
                let next = git.page(self.workflow_index, page, !back);
                // Paging down at the bottom of the log asks for the next page
                // instead of doing nothing: the panel scrolls, it does not stop.
                if !back && next == self.workflow_index && git.more {
                    vec![WbAction::GitMore]
                } else {
                    self.workflow_index = next;
                    self.overlay_scroll = 0;
                    git.selectable(next)
                        .then_some(vec![WbAction::SelectGit(next)])
                        .unwrap_or_default()
                }
            }
            "home" | "g" if !self.git_detail_focus => match git.first() {
                Some(index) => {
                    self.workflow_index = index;
                    self.overlay_scroll = 0;
                    self.git_detail_x = 0;
                    vec![WbAction::SelectGit(index)]
                }
                None => Vec::new(),
            },
            "end" | "G" if !self.git_detail_focus => match git.last() {
                Some(index) => {
                    self.workflow_index = index;
                    self.overlay_scroll = 0;
                    self.git_detail_x = 0;
                    vec![WbAction::SelectGit(index)]
                }
                None => Vec::new(),
            },
            "r" => vec![WbAction::GitRefresh],
            // The working tree has a box of its own — files on one side, the
            // selected patch on the other — and the repository browser is its
            // door now: `/diff` was a second name for what the 改动 tab already
            // holds. `d` is the diff review, anywhere in the panel (the box
            // says what it shows, so it does not depend on the tab).
            "d" => vec![WbAction::OpenDiff],
            "backspace" if git.filter.is_some() => {
                self.overlay_scroll = 0;
                vec![WbAction::GitFilter(None)]
            }
            "y" => selected
                .map(|key| vec![WbAction::CopyText(git_panel::copy_text(git.section, &key))])
                .unwrap_or_default(),
            "enter" => match (git.section, selected) {
                // A ref or a branch is a filter, not a page: `enter` on
                // `feature` shows the commits on it, which is what a reader
                // scrolling names came to do (tig's `enter` on a ref, same verb).
                (state::GitSection::Refs | state::GitSection::Branches, Some(reference)) => {
                    self.overlay_scroll = 0;
                    self.git_detail_x = 0;
                    vec![WbAction::GitFilter(Some(reference))]
                }
                // A worktree is a *place*: entering it moves the session's
                // workspace there, exactly as `/worktree`'s `enter` does, and
                // the panel re-reads from it.
                (state::GitSection::Worktrees, Some(path)) => {
                    vec![WbAction::GitWorktree(path)]
                }
                // A working-tree file opens in the preview box — the one verb
                // that turns "this file changed" into "this is what changed".
                (state::GitSection::Status, Some(path)) => vec![WbAction::PreviewFile(path)],
                // A commit or a stash has its detail already: `enter` moves the
                // keys there so a long patch can be read without `tab`.
                (_, Some(_)) => {
                    self.git_detail_focus = true;
                    vec![WbAction::Redraw]
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Move the `/git` cursor one *selectable* row and ask for that row's detail.
    fn move_git(&mut self, data: &WorkbenchData, direction: isize) -> Vec<WbAction> {
        let Some(git) = data.git.as_ref() else {
            return Vec::new();
        };
        let next = git.step(self.workflow_index, direction);
        // The bottom of the page and the log goes on: the same key keeps
        // walking, into rows this read did not have. The cursor stays on the last
        // row, so the rows land under the finger that asked for them.
        if direction > 0 && next == self.workflow_index && git.more {
            return vec![WbAction::GitMore];
        }
        self.workflow_index = next;
        // Another row is another document: a patch left half-read must not carry
        // its scroll onto one the reader has not seen — nor its horizontal pan,
        // which was measured against a different line.
        self.overlay_scroll = 0;
        self.git_detail_x = 0;
        git.selectable(next)
            .then_some(vec![WbAction::SelectGit(next)])
            .unwrap_or_default()
    }

    /// Pan the pane that holds the keys, one step. The other pane keeps its own
    /// offset, so `tab` moves between two views instead of moving both.
    fn scroll_git_horizontal(&mut self, direction: isize) -> Vec<WbAction> {
        let step = GIT_HSCROLL_STEP as isize * direction;
        let offset = if self.git_detail_focus {
            &mut self.git_detail_x
        } else {
            &mut self.git_list_x
        };
        *offset = (*offset as isize + step).max(0) as usize;
        vec![WbAction::Redraw]
    }

    fn handle_workflow_key(
        &mut self,
        overlay: Overlay,
        key: &str,
        data: &WorkbenchData,
    ) -> Vec<WbAction> {
        if matches!(key, "escape" | "q") {
            self.overlay = None;
            return vec![WbAction::Redraw];
        }
        let count = match overlay {
            Overlay::Fork => data.fork_points.len(),
            Overlay::Worktree => data.worktrees.len(),
            Overlay::Diff => data.diff.as_ref().map_or(0, |diff| diff.files.len()),
            Overlay::Approval => 0,
            _ => 0,
        };
        let detail = matches!(overlay, Overlay::Approval | Overlay::Diff);
        match key {
            "tab" if overlay == Overlay::Diff => {
                self.diff_patch_focus = !self.diff_patch_focus;
            }
            "up" | "k" if overlay == Overlay::Diff && !self.diff_patch_focus => {
                self.workflow_index = self.workflow_index.saturating_sub(1);
            }
            "down" | "j" if overlay == Overlay::Diff && !self.diff_patch_focus => {
                self.workflow_index = (self.workflow_index + 1).min(count.saturating_sub(1));
            }
            "up" | "k" if overlay != Overlay::Diff || self.diff_patch_focus => {
                if detail {
                    self.overlay_scroll = self.overlay_scroll.saturating_sub(1);
                } else {
                    self.workflow_index = self.workflow_index.saturating_sub(1);
                }
            }
            "down" | "j" if overlay != Overlay::Diff || self.diff_patch_focus => {
                if detail {
                    self.overlay_scroll += 1;
                } else {
                    self.workflow_index = (self.workflow_index + 1).min(count.saturating_sub(1));
                }
            }
            "left" if overlay == Overlay::Diff => {
                self.diff_patch_focus = false;
                self.workflow_index = self.workflow_index.saturating_sub(1);
            }
            "right" if overlay == Overlay::Diff => {
                self.diff_patch_focus = false;
                self.workflow_index = (self.workflow_index + 1).min(count.saturating_sub(1));
            }
            // A detail view (an approval, a patch) scrolls; every list moves
            // its cursor — the diff is both, so whichever pane has the keys
            // decides.
            "pageUp" | "pageDown" | "space" => {
                let page = self.list_page.max(1);
                let back = key == "pageUp";
                // A detail view (an approval, a patch) scrolls; every list moves
                // its cursor. The diff is both, so the pane with the keys decides.
                let scrolls = overlay == Overlay::Approval
                    || (overlay == Overlay::Diff && self.diff_patch_focus);
                if scrolls {
                    if back {
                        self.overlay_scroll = self.overlay_scroll.saturating_sub(page);
                    } else {
                        self.overlay_scroll += page;
                    }
                } else if back {
                    self.workflow_index = self.workflow_index.saturating_sub(page);
                } else {
                    self.workflow_index = (self.workflow_index + page).min(count.saturating_sub(1));
                }
            }
            "y" | "Y" if overlay == Overlay::Approval => {
                self.overlay = None;
                return vec![WbAction::ApprovalDecision {
                    approved: true,
                    rule: false,
                }];
            }
            "n" | "N" if overlay == Overlay::Approval => {
                self.overlay = None;
                return vec![WbAction::ApprovalDecision {
                    approved: false,
                    rule: false,
                }];
            }
            "a" | "A" if overlay == Overlay::Approval => {
                if data
                    .approval
                    .as_ref()
                    .is_none_or(|approval| approval.rules.is_empty())
                {
                    return Vec::new();
                }
                self.overlay = None;
                return vec![WbAction::ApprovalDecision {
                    approved: true,
                    rule: true,
                }];
            }
            "r" if matches!(overlay, Overlay::Diff | Overlay::Worktree) => {
                return vec![match overlay {
                    Overlay::Diff => WbAction::OpenDiff,
                    _ => WbAction::Command("/worktree".into()),
                }];
            }
            "enter" => {
                if overlay != Overlay::Diff {
                    self.overlay = None;
                }
                self.overlay_scroll = 0;
                return match overlay {
                    Overlay::Diff => data
                        .diff
                        .as_ref()
                        .and_then(|diff| diff.files.get(self.workflow_index))
                        .map(|_| vec![WbAction::SelectDiff(self.workflow_index)])
                        .unwrap_or_default(),
                    Overlay::Fork => data
                        .fork_points
                        .get(self.workflow_index)
                        .map(|point| vec![WbAction::ForkAt(point.id.clone())])
                        .unwrap_or_default(),
                    Overlay::Worktree => data
                        .worktrees
                        .get(self.workflow_index)
                        .map(|row| vec![WbAction::SelectWorktree(row.path.clone())])
                        .unwrap_or_default(),
                    _ => vec![WbAction::Redraw],
                };
            }
            _ => {}
        }
        if overlay == Overlay::Diff
            && matches!(key, "up" | "down" | "k" | "j" | "left" | "right")
            && !self.diff_patch_focus
        {
            return data
                .diff
                .as_ref()
                .and_then(|diff| diff.files.get(self.workflow_index))
                .map(|_| vec![WbAction::SelectDiff(self.workflow_index)])
                .unwrap_or_default();
        }
        vec![WbAction::Redraw]
    }

    /// The palette the app considers *committed*.
    ///
    /// While the theme picker is open this is the palette it opened on, not the
    /// one being previewed: the `✓` marks what the reader has, and previewing a
    /// theme must not make the menu claim it is already theirs.
    pub fn committed_theme(&self) -> &'static str {
        self.picker_restore.unwrap_or(self.palette.id)
    }

    /// Open one of the pickers on the value in force.
    pub fn open_picker(&mut self, kind: PickerKind, data: &WorkbenchData) -> Vec<WbAction> {
        self.picker = Picker::new(kind, data, self.palette.id, self.lang, self.language_pref);
        self.picker_restore = (kind == PickerKind::Theme).then_some(self.palette.id);
        self.picker_from_preferences = false;
        self.overlay = Some(Overlay::Picker(kind));
        self.overlay_scroll = 0;
        vec![WbAction::Redraw]
    }

    /// Open a picker from the preferences box.
    ///
    /// The box's `语言` and `配色` rows are menus, not toggles, so they open the
    /// picker the same command does — and close back onto the row that opened
    /// them, the way `快捷键` returns to the box. A reader who was adjusting a
    /// preference is not sent back to the conversation for it.
    fn open_preference_picker(&mut self, kind: PickerKind, data: &WorkbenchData) -> Vec<WbAction> {
        let actions = self.open_picker(kind, data);
        self.picker_from_preferences = true;
        actions
    }

    /// The overlay a just-closed picker leaves behind.
    fn picker_closed_overlay(&mut self) -> Option<Overlay> {
        if std::mem::take(&mut self.picker_from_preferences) {
            Some(Overlay::Preferences)
        } else {
            None
        }
    }

    /// Close the picker. `esc` and a click outside it are the same gesture, and
    /// on the theme picker both undo the preview: what was on screen when the
    /// box opened is what the reader is left with.
    fn dismiss_picker(&mut self, kind: PickerKind) -> Vec<WbAction> {
        if kind == PickerKind::Theme {
            if let Some(id) = self.picker_restore.take() {
                self.set_theme(id);
            }
        }
        self.overlay = self.picker_closed_overlay();
        vec![WbAction::Redraw]
    }

    /// Moving the highlight in the theme picker shows the palette it named,
    /// without committing it.
    fn preview_theme(&mut self, data: &WorkbenchData) {
        if self.picker.kind != PickerKind::Theme {
            return;
        }
        if let Some(PickerRow::Item { key, .. }) =
            self.picker.selected(data, self.committed_theme())
        {
            self.set_theme(&key);
        }
    }

    /// `enter`, and a click on a row: whichever row is highlighted, apply it.
    ///
    /// On the launchpad there is no session to apply anything *to*: the agent
    /// refuses `set_model`/`set_thinking_level` without one ("session not
    /// found"), so the same two choices are returned as `SetPending*` and the
    /// app stages them for the session the next message creates. One gesture,
    /// two roads, decided by whether anything is attached.
    fn apply_picker(&mut self, kind: PickerKind, data: &WorkbenchData) -> Vec<WbAction> {
        let selected = self.picker.selected(data, self.committed_theme());
        let launchpad = data.on_launchpad();
        self.overlay = self.picker_closed_overlay();
        self.picker_restore = None;
        match (kind, selected) {
            // The slider *is* the choice on its own row: `enter` there applies
            // the level and leaves the model alone.
            (PickerKind::Model, Some(PickerRow::Slider { level, .. })) => {
                if launchpad {
                    vec![WbAction::SetPendingThinking(level)]
                } else {
                    vec![WbAction::SetThinking(level)]
                }
            }
            (PickerKind::Model, Some(PickerRow::Item { key, .. })) => {
                // The model and the level it runs at are one choice, so both
                // are carried on either road.
                let level = self.picker.level();
                if launchpad {
                    vec![
                        WbAction::SetPendingModel(key),
                        WbAction::SetPendingThinking(level),
                    ]
                } else {
                    vec![WbAction::SetModel(key), WbAction::SetThinking(level)]
                }
            }
            (PickerKind::Theme, Some(PickerRow::Item { key, .. })) => {
                self.set_theme(&key);
                vec![WbAction::SetTheme(key)]
            }
            (PickerKind::Sessions, Some(PickerRow::Item { key, .. })) => {
                vec![WbAction::SwitchSession(key)]
            }
            // The row's key is the wire spelling, which is what the driver
            // persists and what `LanguagePreference` reads back.
            (PickerKind::Language, Some(PickerRow::Item { key, .. })) => {
                vec![WbAction::SetLanguage(LanguagePreference::from_wire(&key))]
            }
            // Staged while nothing is attached, applied once a session exists:
            // the agent answers both setters with "session not found" otherwise.
            (PickerKind::Thinking, Some(PickerRow::Item { key, .. })) => {
                if launchpad {
                    vec![WbAction::SetPendingThinking(key)]
                } else {
                    vec![WbAction::SetThinking(key)]
                }
            }
            (PickerKind::Approval, Some(PickerRow::Item { key, .. })) => {
                vec![WbAction::SetApproval(key)]
            }
            // The first row of the workspace menu is a directory typed into the
            // search line; an existing workspace is the same action, so "switch"
            // and "create" cannot take two different roads. The plain-chat row
            // is its own verb: the directory it moves to is the app's, not one
            // the reader named.
            (PickerKind::Workspace, Some(PickerRow::Item { key, .. })) => {
                if key == picker::CHAT_WORKSPACE_KEY {
                    vec![WbAction::SelectChatWorkspace]
                } else {
                    vec![WbAction::SelectWorkspace(key)]
                }
            }
            _ => vec![WbAction::Redraw],
        }
    }

    fn handle_mouse(&mut self, event: mouse::MouseEvent, data: &WorkbenchData) -> Vec<WbAction> {
        if !data.mouse_capture {
            return Vec::new();
        }
        // An open picker owns the pointer: its rows are the only live targets,
        // and a click anywhere else dismisses it rather than reaching the
        // conversation painted underneath.
        if let Some(Overlay::Picker(kind)) = self.overlay {
            return self.handle_picker_mouse(kind, event, data);
        }
        let (w, h) = self.last_frame;
        let frame = layout::layout_with_position(
            w,
            h,
            if self.sidebar_visible {
                self.sidebar_w
            } else {
                0
            },
            self.sidebar_position,
        );
        if self.overlay.is_some() && !matches!(self.overlay, Some(Overlay::Picker(_))) {
            return self.handle_surface_mouse(event, data);
        }
        match event.kind {
            mouse::MouseKind::WheelUp | mouse::MouseKind::WheelDown => {
                // A wheel turn is the reader aiming somewhere else, the same as
                // `↑`/`↓` — and those drop the `tab` cursor (`handle_key` clears
                // it for every key but its own), because a highlight left on a
                // row the scroll took off the screen is not a cursor the reader
                // can act on.
                self.chat_index = None;
                self.stop_reveal = false;
                let delta = if event.kind == mouse::MouseKind::WheelUp {
                    -3
                } else {
                    3
                };
                // Where the burst began decides where it keeps going, not where
                // each report lands: the pointer crossing the divider mid-fling
                // used to hand the rest of the gesture to the rail, whose list
                // then walked under a hand that never aimed at it (see
                // `WheelBurst`).
                let under_pointer = frame
                    .sidebar
                    .is_some_and(|rect| rect.contains(event.x, event.y));
                let now = Instant::now();
                let over_rail = match self.wheel_burst {
                    Some(burst) if now.duration_since(burst.at) <= WHEEL_BURST_GAP => {
                        burst.over_rail
                    }
                    _ => under_pointer,
                };
                self.wheel_burst = Some(WheelBurst { over_rail, at: now });
                if over_rail {
                    let index = self.panel.index();
                    let next = self.panel_scroll[index] as i32 + delta;
                    self.panel_scroll[index] = next.max(0) as usize;
                    return vec![WbAction::Redraw];
                }
                // The wheel's sign is "up = negative", the same as the keys.
                self.scroll(delta, data)
            }
            mouse::MouseKind::Press => match self.hit.hit(event.x, event.y).map(str::to_string) {
                Some(id) => self.click(&id, event, data),
                None => Vec::new(),
            },
            mouse::MouseKind::Drag => {
                if let Some(drag) = self.drag {
                    // The rail hangs off the frame's **right** edge: making it
                    // wider moves its divider *left*. So the pointer's own
                    // movement is subtracted from the width, not added to it.
                    // Adding it — this branch's first version — mirrored every
                    // drag, measured at 120 columns: press on the divider at
                    // column 84, drag to column 90, and the divider ended up at
                    // column 78 with a 42-column rail, i.e. the edge ran away
                    // from the pointer it was supposed to follow.
                    let delta = (event.x as i32 - drag.grab_x as i32)
                        * if self.sidebar_position == preferences::SidebarPosition::Left {
                            -1
                        } else {
                            1
                        };
                    let width = (drag.grab_width as i32 - delta)
                        .clamp(layout::SIDEBAR_MIN as i32, layout::SIDEBAR_MAX as i32)
                        as u16;
                    if width != self.sidebar_w {
                        self.sidebar_w = width;
                        return vec![WbAction::ResizeSidebar(width)];
                    }
                }
                Vec::new()
            }
            mouse::MouseKind::Release => {
                if self.drag.take().is_some() {
                    return vec![WbAction::PersistSidebar];
                }
                Vec::new()
            }
            mouse::MouseKind::Move => Vec::new(),
        }
    }

    /// Leave an overlay the way `esc` does — the chip in its top border.
    ///
    /// The chip is the pointer's spelling of that key, never a second verb: the
    /// preview steps back to the panel it was opened from rather than to the
    /// chat, the shortcut editor goes back to the preferences list, and the
    /// other panels close. A button that did something else would put two
    /// answers to "close" on one screen.
    fn close_overlay(&mut self, overlay: Overlay, data: &WorkbenchData) -> Vec<WbAction> {
        if overlay == Overlay::FilePreview {
            // The preview owns `esc` itself (`preview_key`), so it is the one
            // overlay `handle_overlay_key` does not close.
            return self
                .preview_key("escape", data)
                .unwrap_or_else(|| vec![WbAction::Redraw]);
        }
        self.handle_overlay_key(overlay, "escape", data)
    }

    /// The `enter` on a picker row, expressed with a pointer: the click moves
    /// the highlight to the row it landed on and then applies it, because a
    /// mouse has no second `enter`. The wheel walks the list.
    fn handle_surface_mouse(
        &mut self,
        event: mouse::MouseEvent,
        data: &WorkbenchData,
    ) -> Vec<WbAction> {
        let Some(overlay) = self.overlay else {
            return Vec::new();
        };
        if matches!(
            event.kind,
            mouse::MouseKind::WheelUp | mouse::MouseKind::WheelDown
        ) {
            // Over a picture the wheel is the zoom (a pointer has no `+`), and
            // over a document it is the scroll.
            if overlay == Overlay::FilePreview {
                let key = if event.kind == mouse::MouseKind::WheelUp {
                    ZOOM_IN
                } else {
                    ZOOM_OUT
                };
                return self
                    .preview_key(key, data)
                    .unwrap_or_else(|| vec![WbAction::Redraw]);
            }
            if overlay == Overlay::Diff && self.diff_patch_focus {
                self.overlay_scroll = self.overlay_scroll.saturating_sub(3);
                return vec![WbAction::Redraw];
            }
            return self.handle_overlay_key(
                overlay,
                if event.kind == mouse::MouseKind::WheelUp {
                    "up"
                } else {
                    "down"
                },
                data,
            );
        }
        if event.kind != mouse::MouseKind::Press {
            // Dragging the `/git` divider re-balances the two panes. The new
            // width is taken from the pointer's distance from where the drag
            // began, not from the pointer's column alone, so a grab that landed
            // a cell off the seam keeps its offset.
            if overlay == Overlay::Git {
                match event.kind {
                    mouse::MouseKind::Drag => {
                        if let Some(drag) = self.git_drag {
                            let moved = event.x as i32 - drag.grab_x as i32;
                            let want = (drag.grab_left as i32 + moved).max(0) as usize;
                            let (inner, _) = self.git_split_span;
                            // Round to the nearest percent, so the seam lands
                            // on the cell under the pointer rather than one
                            // left of it at every other width.
                            if let Some(percent) = (want * 100 + inner / 2).checked_div(inner) {
                                let percent = percent.clamp(10, 90) as u16;
                                if percent != self.git_split_percent {
                                    self.git_split_percent = percent;
                                    return vec![WbAction::Redraw];
                                }
                            }
                        }
                        return Vec::new();
                    }
                    mouse::MouseKind::Release => {
                        if self.git_drag.take().is_some() {
                            return vec![WbAction::Redraw];
                        }
                        return Vec::new();
                    }
                    _ => {}
                }
            }
            // Dragging inside the preview box pans the picture — the pointer's
            // counterpart of the arrow keys. The delta is taken from the press
            // cell, so the picture keeps up with the hand rather than drifting
            // with the event rate; the paint clamps it to the picture's edge.
            if overlay == Overlay::FilePreview {
                if event.kind == mouse::MouseKind::Drag {
                    if let Some(drag) = self.preview_drag {
                        let dx = event.x as i32 - drag.grab_x as i32;
                        let dy = event.y as i32 - drag.grab_y as i32;
                        self.preview_pan = (drag.pan.0 - dx, drag.pan.1 - dy);
                        return vec![WbAction::Redraw];
                    }
                }
                if event.kind == mouse::MouseKind::Release && self.preview_drag.take().is_some() {
                    return vec![WbAction::Redraw];
                }
            }
            return Vec::new();
        } // Resolve against what the *overlay* painted, not the page under it. A
          // modal that leaves the frame beneath in the hit map would let a click
          // on its own padding reach a sidebar tab and switch the panel behind it.
        let mark = self.overlay_mark;
        let Some(id) = self
            .hit
            .hit_after(event.x, event.y, mark)
            .map(str::to_string)
        else {
            // Nothing of the overlay is here: the reader clicked the dimmed page,
            // which is the plain way out of every overlay.
            self.overlay = None;
            return vec![WbAction::Redraw];
        };
        match id.as_str() {
            // The chip every panel paints in its top border: the pointer's way
            // out, which is the same answer `esc` gives.
            OVERLAY_CLOSE => self.close_overlay(overlay, data),
            // The box's own padding, its title rule, its hints: part of the
            // overlay, so a click there is absorbed rather than dismissing it.
            "overlay.surface" => Vec::new(),
            _ if overlay == Overlay::PanelFull && id.starts_with("sidebar.") => {
                let actions = self.click(&id, event, data);
                if matches!(actions.first(), Some(WbAction::SwitchSession(_))) {
                    self.overlay = None;
                }
                actions
            }
            "approval.y" => self.handle_overlay_key(overlay, "y", data),
            "approval.n" => self.handle_overlay_key(overlay, "n", data),
            "approval.a" => self.handle_overlay_key(overlay, "a", data),
            "diff.patch" => {
                self.diff_patch_focus = true;
                vec![WbAction::Redraw]
            }
            "preferences.shortcuts" => {
                self.overlay = Some(Overlay::Keybindings);
                vec![WbAction::Redraw]
            }
            // The two rows that are menus behave like the key: the click lands
            // the highlight on the row it hit, then opens what it names — so
            // closing the menu leaves the reader where the pointer left them.
            "preferences.language" => {
                self.preferences_index = preferences::PreferenceRow::Language.index();
                self.open_preference_picker(PickerKind::Language, data)
            }
            "preferences.theme" => {
                self.preferences_index = preferences::PreferenceRow::Theme.index();
                self.open_preference_picker(PickerKind::Theme, data)
            }
            "preferences.reset" => self.handle_overlay_key(Overlay::Preferences, "enter", data),
            // The preview box's own controls, drawn in its top row. They are the
            // pointer's spelling of keys the box already answers, so a click
            // runs the same handler rather than a second implementation.
            "preview.zoomIn" => self.preview_key(ZOOM_IN, data).unwrap_or_default(),
            "preview.zoomOut" => self.preview_key(ZOOM_OUT, data).unwrap_or_default(),
            "preview.fit" => self.preview_key(ZOOM_FIT, data).unwrap_or_default(),
            "preview.prev" => self.preview_key(PREV_IMAGE, data).unwrap_or_default(),
            "preview.next" => self.preview_key(NEXT_IMAGE, data).unwrap_or_default(),
            // The picture itself: a press here starts a drag, which is how a
            // zoomed picture is moved with the mouse rather than the arrows.
            "preview.picture" => {
                self.preview_drag = Some(PreviewDrag {
                    grab_x: event.x,
                    grab_y: event.y,
                    pan: self.preview_pan,
                });
                vec![WbAction::Redraw]
            }
            _ => {
                // A queued prompt is a real verb (`recall`, the same one
                // `enter` runs); under the overlay the page's own click
                // handler is never reached, so it has to be repeated here.
                if let Some(index) = queue_row_index(&id) {
                    self.queue_index = index;
                    return data
                        .queue
                        .get(index)
                        .map(|row| vec![WbAction::RecallQueued(row.run_id.clone())])
                        .unwrap_or_default();
                }
                if let Some(index) = id
                    .strip_prefix("palette.row.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    // The palette is a menu: a click on an entry runs it, which
                    // is what `enter` does on the highlighted one. A skill fills
                    // the draft for the same reason `enter` does.
                    self.palette_index = index;
                    let chosen = self.palette_selection(data);
                    self.overlay = None;
                    return match chosen {
                        Some(row) if row.is_skill() => {
                            let fill = row.fill();
                            vec![WbAction::EditInput {
                                text: fill.clone(),
                                cursor: fill.len(),
                            }]
                        }
                        Some(row) => vec![WbAction::Command(row.command())],
                        None => vec![WbAction::Redraw],
                    };
                }
                if let Some(index) = id
                    .strip_prefix("diff.file.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    self.workflow_index = index;
                    self.diff_patch_focus = false;
                    return data
                        .diff
                        .as_ref()
                        .map(|_| vec![WbAction::SelectDiff(index)])
                        .unwrap_or_default();
                }
                if let Some(index) = id
                    .strip_prefix("files.row.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    self.files_index = index;
                    // A click aims at a row the same way a cursor does: a file
                    // previews and a directory opens, so the pointer and `enter`
                    // are one verb.
                    return self.handle_files_key("enter", data);
                }

                if let Some(index) = id
                    .strip_prefix("git.row.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    // A graph continuation has nothing to select: a click that
                    // moved the cursor onto it would make `enter` do nothing
                    // and the detail pane go blank.
                    if !data.git.as_ref().is_some_and(|git| git.selectable(index)) {
                        return Vec::new();
                    }
                    self.workflow_index = index;
                    self.git_detail_focus = false;
                    self.overlay_scroll = 0;
                    self.git_detail_x = 0;
                    return vec![WbAction::SelectGit(index)];
                }
                if let Some(index) = id
                    .strip_prefix("git.tab.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    // The tab strip is the number keys: one path, so the
                    // pointer and the keyboard cannot disagree about what a
                    // tab is.
                    return self.handle_git_key(&(index + 1).to_string(), data);
                }
                if id == "git.detail" {
                    self.git_detail_focus = true;
                    return vec![WbAction::Redraw];
                }
                if id == "git.divider" {
                    // The seam between the two panes is a handle: the press
                    // remembers the cell and the width it was grabbed at, so the
                    // divider follows the hand instead of snapping to it.
                    self.git_drag = Some(GitSplitDrag {
                        grab_x: event.x,
                        grab_left: self.git_split_span.1,
                    });
                    return Vec::new();
                }
                if let Some(index) = id
                    .strip_prefix("preferences.row.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    self.preferences_index = index;
                    return vec![WbAction::Redraw];
                }
                if let Some(index) = id
                    .strip_prefix("keybinding.row.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    self.keybinding_index = index;
                    self.awaiting_keybinding = true;
                    return vec![WbAction::Redraw];
                }
                if let Some(index) = id
                    .strip_prefix("workflow.row.")
                    .and_then(|v| v.parse::<usize>().ok())
                {
                    self.workflow_index = index;
                    return self.handle_overlay_key(overlay, "enter", data);
                }
                Vec::new()
            }
        }
    }

    fn handle_picker_mouse(
        &mut self,
        kind: PickerKind,
        event: mouse::MouseEvent,
        data: &WorkbenchData,
    ) -> Vec<WbAction> {
        match event.kind {
            mouse::MouseKind::WheelUp | mouse::MouseKind::WheelDown => {
                let step = if event.kind == mouse::MouseKind::WheelUp {
                    -1
                } else {
                    1
                };
                self.picker.move_by(step, data);
                self.preview_theme(data);
                vec![WbAction::Redraw]
            }
            mouse::MouseKind::Press => {
                let mark = self.overlay_mark;
                let id = self
                    .hit
                    .hit_after(event.x, event.y, mark)
                    .map(str::to_string);
                match id.as_deref() {
                    Some(id) if id.strip_prefix("picker.row.").is_some() => {
                        if let Some(ordinal) = id
                            .strip_prefix("picker.row.")
                            .and_then(|rest| rest.parse::<usize>().ok())
                        {
                            self.picker.index = ordinal;
                            self.preview_theme(data);
                        }
                        self.apply_picker(kind, data)
                    }
                    // The chip in the box's top border: out, holding nothing.
                    Some(OVERLAY_CLOSE) => self.dismiss_picker(kind),
                    // The box itself (its search line, its hints, its padding) is
                    // not a choice and not a dismissal.
                    Some("picker.body") => Vec::new(),
                    _ => self.dismiss_picker(kind),
                }
            }
            _ => Vec::new(),
        }
    }

    fn click(&mut self, id: &str, event: mouse::MouseEvent, data: &WorkbenchData) -> Vec<WbAction> {
        // The mention menu owns its rows before anything underneath them: a
        // click on a candidate inserts it, and a click on the box's own frame is
        // not a dismissal (the reader aimed at the list).
        if self.mention.is_some() {
            if let Some(index) = id
                .strip_prefix("mention.row.")
                .and_then(|rest| rest.parse::<usize>().ok())
            {
                if let Some(mention) = self.mention.as_mut() {
                    mention.index = index;
                }
                let rows = self.mention_rows(data);
                if let Some(row) = rows.get(index.min(rows.len().saturating_sub(1))) {
                    let insert = row.insert.clone();
                    return self.insert_mention(data, &insert);
                }
            }
            if id == "mention.body" {
                return Vec::new();
            }
            // A click anywhere else closes the menu and then takes effect
            // normally: the reader aimed past it.
            self.mention = None;
        }
        if id == "chat.latest" {
            self.scroll.latest();
            self.chat_scroll = 0;
            return vec![WbAction::Redraw];
        }
        // A queued prompt, wherever it is drawn: the band above the composer
        // (`queue.band.N`) and the manage box (`queue.row.N`) name the same
        // verb — press one row to take that prompt back into the draft.
        if let Some(index) = queue_row_index(id) {
            self.queue_index = index;
            return data
                .queue
                .get(index)
                .map(|row| vec![WbAction::RecallQueued(row.run_id.clone())])
                .unwrap_or_default();
        }
        // The draft's attachment count: the picture it counts, opened where the
        // reader can see it. This is the click the `/preview` verb used to
        // spell — an image waiting to be sent is otherwise a marker and a
        // number, and the box is the only place it can be looked at before it
        // goes.
        if id == "input.attachments" {
            return vec![WbAction::PreviewAttachment];
        }
        if id == "input" {
            self.launch_field = LaunchField::Prompt;
            return vec![WbAction::FocusPane(PaneId::Input)];
        }
        // A click that is not on an openable row means the reader is aiming
        // somewhere else: the highlight goes with the key path's own rule.
        let link_click = id
            .strip_prefix("chat.link.")
            .and_then(|rest| rest.parse::<usize>().ok());
        let row_click = id
            .strip_prefix("chat.row.")
            .and_then(|rest| rest.parse::<usize>().ok());
        // The controls under a message: `chat.button.<row>.copy|fork`.
        let button_click = id.strip_prefix("chat.button.").and_then(|rest| {
            let (row, chip) = rest.rsplit_once('.')?;
            let row = row.parse::<usize>().ok()?;
            let copy = matches!(chip, "copy");
            Some((row, copy))
        });
        if link_click.is_none() && row_click.is_none() && button_click.is_none() {
            self.chat_index = None;
            self.stop_reveal = false;
        }
        // A link in the conversation. A click both puts the cursor on it and
        // opens it — the pointer has already named its target, so a second
        // `enter` would be asking the reader to say it twice.
        if let Some(index) = link_click {
            self.chat_index = self
                .chat_stops(data)
                .iter()
                .position(|stop| matches!(stop, ChatStop::Link(span) if *span == index));
            self.stop_reveal = self.chat_index.is_some();
            let actions = self.open_stop(data);
            return if actions.is_empty() {
                vec![WbAction::Redraw]
            } else {
                actions
            };
        }
        // …and the same for a control: the pointer named which of the row's
        // chips it landed on, so the cursor goes there and the chip runs.
        if let Some((row, copy)) = button_click {
            self.chat_index = self.button_stop_index(row, copy, data);
            self.stop_reveal = self.chat_index.is_some();
            let actions = self.open_stop(data);
            return if actions.is_empty() {
                vec![WbAction::Redraw]
            } else {
                actions
            };
        }
        // The same for a transcript row: the pointer named the row it wants
        // opened, whether that is a folded process, a burst, a call's body or a
        // reasoning block's text.
        if let Some(row) = row_click {
            self.chat_index = self.row_stop_index(row, data);
            self.stop_reveal = self.chat_index.is_some();
            let actions = self.open_stop(data);
            return if actions.is_empty() {
                vec![WbAction::Redraw]
            } else {
                actions
            };
        }
        if id == "chat" {
            return vec![WbAction::FocusPane(PaneId::Chat)];
        }
        if id == "divider" {
            // The drag is measured from the cell the pointer went down on, not
            // from the divider's own column, so a grab that lands anywhere in
            // the one-cell seam keeps its offset instead of snapping the rail
            // to the pointer. Drags only start *on* the divider, which is why
            // the frame width at the press is the width the drag is relative
            // to.
            self.drag = Some(Drag {
                grab_x: event.x,
                grab_width: self.sidebar_w,
            });
            return Vec::new();
        }
        // The rail's collapse/expand button — one control, two states: the
        // arrow inside the rail hides it, the arrow it leaves behind brings it
        // back.
        if id == "sidebar.toggle" {
            self.sidebar_visible = !self.sidebar_visible;
            if self.sidebar_visible {
                let row = self.current_row(data);
                self.select_row(row, data);
            }
            return vec![WbAction::SetPreferences];
        }
        if id == "header.sessions" {
            return self.open_picker(PickerKind::Sessions, data);
        }
        if id == "queue.open" {
            // The band above the composer names the queue; its header opens the
            // box that manages it (the same box `/queue` opens), so a reader who
            // can see "2 queued" is one click from cancelling or recalling
            // either of them.
            return vec![WbAction::OpenQueue];
        }
        if id == "header.files" {
            return vec![WbAction::OpenFiles];
        }
        if id == "header.git" {
            return vec![WbAction::OpenGit];
        }
        if let Some(panel) = id.strip_prefix("sidebar.tab.").and_then(PanelId::parse) {
            self.panel = panel;
            // The cursor lands on the conversation on screen rather than on
            // whatever index the other panel held.
            let row = self.current_row(data);
            self.select_row(row, data);
            return vec![WbAction::SwitchPanel(panel)];
        }
        if let Some(index) = id
            .strip_prefix("sidebar.children.")
            .and_then(|s| s.parse().ok())
        {
            let Some(at) = self.panel_model(data).parent_at(index) else {
                return Vec::new();
            };
            return self.toggle_children(index, &data.sessions[at].id);
        }
        if let Some(index) = id
            .strip_prefix("sidebar.row.")
            .and_then(|rest| rest.parse::<usize>().ok())
        {
            let rows = self.panel_rows(data);
            return match rows.get(index) {
                // A conversation opens on one click: the row was aimed at.
                Some(panels::Row::Session(session)) => {
                    self.sidebar_index = index;
                    data.sessions
                        .get(*session)
                        .map(|session| vec![WbAction::SwitchSession(session.id.clone())])
                        .unwrap_or_default()
                }
                // A workspace heading folds what is under it away, and opens it
                // again on the next click: one click on a group is the quickest
                // way to make a long rail scannable.
                Some(panels::Row::Workspace(at)) => {
                    self.sidebar_index = index;
                    self.toggle_workspace(*at, data)
                }
                // A heading is not a verb: the click takes the keys and stops.
                Some(_) => {
                    self.sidebar_index = index;
                    vec![WbAction::Redraw]
                }
                None => vec![WbAction::Redraw],
            };
        }
        // A launchpad chip is a pointer target: the click runs the same verb
        // `tab` + `enter` does on that chip. The block teaches no key of its
        // own, so there is nothing else here to aim at.
        if id.starts_with("launchpad.") {
            return vec![WbAction::Command(format!("/{id}"))];
        }
        Vec::new()
    }

    /// The frame size of the last render — mouse coordinates are resolved
    /// against it, so a click that arrives between resize and repaint lands
    /// somewhere defined instead of against a stale layout.
    pub(crate) fn set_last_frame(&mut self, w: u16, h: u16) {
        self.last_frame = (w, h);
    }

    /// The frame size the last render was composed for.
    ///
    /// The surface answers "is there room for a rail?" from this, so the app's
    /// first-frame refresh (see `run::event_loop`) is also what settles the
    /// width-dependent verbs: a `/usage` asked before any frame would otherwise
    /// decide on a 0-column terminal.
    pub fn frame_size(&self) -> (u16, u16) {
        self.last_frame
    }

    /// Show `panel` and give it the keys.
    ///
    /// Two surfaces, one intent: with room for a rail the panel is the rail's
    /// current tab (and the rail is shown even if the reader had hidden it —
    /// the verb names a panel, so showing it is the whole request); without
    /// room the panel takes the body, which is the same full-screen surface
    /// `ctrl+b` opens there. Focusing a panel a narrow terminal cannot paint
    /// would be a verb that answers with nothing.
    fn focus_panel(&mut self, panel: PanelId, data: &WorkbenchData) {
        self.panel = panel;
        // The cursor is an index into *this* panel's rows: carry it to the
        // conversation on screen instead of leaving it on whatever the other
        // tab's row at that index happened to be.
        let row = self.current_row(data);
        self.select_row(row, data);
        if layout::sidebar_fits(self.last_frame.0) {
            self.sidebar_visible = true;
        } else {
            self.overlay = Some(Overlay::PanelFull);
        }
    }

    /// The same intent as a click on the rail's tab strip (and as the verb
    /// `/recent`), returned as an action so the app records which panel the
    /// reader chose.
    fn focus_panel_action(&mut self, panel: PanelId, data: &WorkbenchData) -> Vec<WbAction> {
        self.focus_panel(panel, data);
        vec![WbAction::SwitchPanel(panel)]
    }

    /// Carry out a `/…` verb that belongs to the *surface* rather than to the
    /// agent: naming a panel, or saying where a workspace comes from.
    ///
    /// The palette advertises these ([`COMMANDS`]), so a verb it offers has to
    /// answer *something*. The panels a reader can name are the rail's two, so
    /// only those two focus something: the old `/usage`, `/skills` and `/todo`
    /// names went with the panels they opened (the usage figures are on the
    /// status bar, the skills are the palette's own).
    pub fn surface_command(&mut self, command: &str, data: &WorkbenchData) -> VerbOutcome {
        let name = command.trim_start_matches('/').trim();
        match name {
            "approval" | "diff" | "git" | "history" | "fork" | "worktree" => VerbOutcome::Agent,
            "queue" => {
                self.overlay = Some(Overlay::Queue);
                self.queue_index = self.queue_index.min(data.queue.len().saturating_sub(1));
                VerbOutcome::Done { notice: None }
            }
            // `/delete` is the typed door to the box the chord opens: the
            // palette advertises a verb, so the verb has to ask the same
            // question rather than delete on `enter` of the palette.
            "delete" => VerbOutcome::Done {
                notice: self.ask_delete(data),
            },
            // `/pin` is answered by the *driver* (its answer is an action, not a
            // notice), and this arm is what tells the palette the verb has a
            // home: a verb nobody answers would reach the agent.
            "pin" => VerbOutcome::Done { notice: None },
            "recent" => {
                self.focus_panel(PanelId::Recent, data);
                VerbOutcome::Done { notice: None }
            }
            "workspaces" => {
                self.focus_panel(PanelId::Workspaces, data);
                VerbOutcome::Done { notice: None }
            }
            // `/workspace` never lands here: it is the workspace chooser, and
            // `PickerKind::from_command` opens it the way `/model` and `/theme`
            // are opened, so the rows, the filter and the hit regions are one
            // implementation.
            // `/lang` never lands here: the driver opens the picker for it
            // (`PickerKind::from_command`), the same way `/model` and `/theme`
            // work, so the rows, the filter and the hit regions are one
            // implementation.
            // The same box `?` opens. It used to be a no-op arm in the app, so
            // the palette's own help entry resolved to nothing visible — a verb
            // that resolves is not the same as one that does something.
            "help" => {
                self.overlay = Some(Overlay::Help);
                self.overlay_scroll = 0;
                VerbOutcome::Done { notice: None }
            }
            "preferences" | "settings" => {
                self.open_preferences();
                VerbOutcome::Done { notice: None }
            }
            _ => VerbOutcome::Agent,
        }
    }

    // Fields the screen composer fills in while drawing.
    pub(crate) fn set_cursor(&mut self, cursor: Option<(u16, u16)>) {
        self.cursor = cursor;
    }

    pub(crate) fn hit_map(&mut self) -> &mut layout::HitMap {
        &mut self.hit
    }

    /// Record how many list rows this frame shows; the page keys move the
    /// cursor by exactly that many.
    pub(crate) fn set_list_page(&mut self, rows: usize) {
        self.list_page = rows.max(1);
    }

    /// The painted `/git` layout, set by the compositor for the same reason as
    /// [`Self::set_list_page`]: whether the detail pane is on screen decides who
    /// owns the page keys.
    pub(crate) fn set_git_split(&mut self, split: bool) {
        self.git_split = split;
    }

    /// How many rows the painted `/git` detail body is, so a scroll can stop at
    /// its end.
    pub(crate) fn set_git_detail_rows(&mut self, rows: usize) {
        self.git_detail_rows = rows;
    }

    /// The split's geometry as painted: the box's inner columns and the list's
    /// width. The divider drag converts a pointer column back into a percentage
    /// from these, so it never has to re-derive the frame's layout.
    pub(crate) fn set_git_geometry(&mut self, inner: usize, left_w: usize) {
        self.git_split_span = (inner, left_w);
    }

    /// The list's width for a split body of `inner` cells: the stored ratio,
    /// with a floor under each pane so neither can be dragged shut.
    pub(crate) fn git_list_width(&self, inner: usize) -> usize {
        if inner == 0 {
            return 0;
        }
        // A pane keeps about two dozen cells: enough for the graph and a word of
        // subject on one side, and a patch line's head on the other.
        let floor = 24.min(inner.saturating_sub(1));
        let ceiling = inner.saturating_sub(floor).max(floor);
        (inner * self.git_split_percent as usize / 100).clamp(floor, ceiling)
    }

    /// Keep the `/git` detail's offset inside its body: the last screenful is
    /// the last position, so paging up from the end never needs two presses
    /// (the painter would clamp the same way, but the offset it clamped would
    /// stay in the state and swallow the next `pageUp`).
    fn clamp_git_scroll(&mut self, page: usize) {
        let limit = self.git_detail_rows.saturating_sub(page.max(1));
        self.overlay_scroll = self.overlay_scroll.min(limit);
    }

    /// The first region this frame's overlay painted — set by the compositor so
    /// a pointer is resolved against the overlay and not the page under it.
    pub(crate) fn set_overlay_mark(&mut self, mark: usize) {
        self.overlay_mark = mark;
    }

    pub(crate) fn clear_hits(&mut self) {
        self.hit.clear();
    }

    pub(crate) fn set_chat_scroll(&mut self, scroll: usize) {
        self.chat_scroll = scroll;
        // The follow state is the same number seen from the other end: a window
        // parked above the tail is not following it, so output that arrives
        // later must not reset the offset and yank it back down (see
        // [`scroll::ScrollState::set_offset`]).
        self.scroll.set_offset(scroll);
    }

    /// The transcript rows the reader can actually read right now.
    ///
    /// `chat_scroll` counts rows up from the tail, the window is `chat_window`
    /// rows tall (measured by the renderer, because the composer takes rows from
    /// the band as the draft grows), and the bottom row belongs to the `earlier`
    /// badge once the window is off the tail. `tab` has to anchor on the rows the
    /// painter works from, so it reads the same three numbers here that
    /// `screen::conversation` does.
    fn chat_shown_rows(&self, total: usize) -> (usize, usize) {
        // No frame has measured a band yet (a key pressed before the first
        // paint): the whole transcript is the only window there is.
        if self.chat_window == 0 {
            return (0, total);
        }
        let offset = self.chat_scroll.min(total.saturating_sub(self.chat_window));
        let end = total.saturating_sub(offset);
        let start = end.saturating_sub(self.chat_window);
        let end = if start > 0 {
            end.saturating_sub(1)
        } else {
            end
        };
        (start, end)
    }

    /// Spend the cursor's move, if it made one: the frame that follows brings
    /// the stop it stands on into view (see [`screen::conversation`]), and the
    /// frames after it leave the reader's own scrolling alone.
    pub(crate) fn take_stop_reveal(&mut self) -> bool {
        std::mem::take(&mut self.stop_reveal)
    }

    pub(crate) fn chat_scroll_offset(&self) -> usize {
        self.chat_scroll
    }

    pub fn following_latest(&self) -> bool {
        self.scroll.following()
    }
    pub fn has_new_output(&self) -> bool {
        self.scroll.unread()
    }

    pub(crate) fn set_overlay_scroll(&mut self, scroll: usize) {
        self.overlay_scroll = scroll;
    }

    pub(crate) fn overlay_scroll_offset(&self) -> usize {
        self.overlay_scroll
    }

    /// `enter` on the draft: a surface verb when the line names one, a prompt
    /// otherwise.
    fn submit_draft(&mut self, data: &WorkbenchData) -> Vec<WbAction> {
        let text = data.input.text.trim().to_string();
        if text.is_empty() {
            return Vec::new();
        }
        // A compaction no longer holds the draft: the agent accepts a prompt
        // while it summarises and keeps it at the front of the session's queue,
        // so the message runs when the checkpoint lands. Only a slash verb still
        // needs the session to itself (`/compact` refuses a busy one).
        if let Some(task) = future_fusion::fusion_prompt(&text) {
            if data.fusion_enabled == Some(false) {
                return vec![WbAction::Notice(t(self.lang, Key::FusionDisabled).into())];
            }
            return if task.is_empty() {
                vec![WbAction::EditInput {
                    text: "/fusion ".into(),
                    cursor: 8,
                }]
            } else {
                vec![WbAction::Submit(text)]
            };
        }
        // A typed command is a command, never a prompt: `/model` in the draft
        // used to be sent to the agent as text, which is why no picker ever
        // opened from the input box. Only the surface's own verbs are claimed —
        // `/something else` (a skill, a path) still reaches the agent, and a
        // verb with arguments keeps them (`/model <id>`), and a verb that takes
        // none claims only the bare word — `/pin explain this` is a sentence,
        // not a pin.
        if let Some(command) = known_command(&text) {
            // `/pin` names a rail action on one conversation and has no
            // argument to give the words to, so a line that follows it with any
            // is the reader's prompt. Claiming the verb there answered the pin
            // and dropped what came after it, which is how a draft meant for the
            // agent ended up toggling the rail instead of starting a session.
            if command.name.eq_ignore_ascii_case("/pin") && !command.arg.is_empty() {
                return vec![WbAction::Submit(text)];
            }
            let mut actions = vec![WbAction::EditInput {
                text: String::new(),
                cursor: 0,
            }];
            match PickerKind::from_command(&command.name) {
                // The words after the verb are the picker's search line — for
                // every picker, not only the workspace chooser's path
                // (`/workspace ../other`). `/model deepseek` used to open the
                // full list with the argument dropped on the floor: the picker
                // intercepted the line before the adapter's own `set_model`
                // could see it, so the id the reader typed was never applied.
                Some(kind) => {
                    actions.extend(self.open_picker(kind, data));
                    for ch in command.arg.chars() {
                        self.picker.push(ch, data);
                    }
                }
                // `/pin` is the one verb that has to hand the app an action
                // rather than a notice, so it is answered here — the palette's
                // row takes the driver's own arm for the same verb. Only the
                // bare word arrives: a line with words after it was answered as
                // a prompt above, since a pin has nowhere to put them.
                _ if command.name == "/pin" => actions.extend(self.toggle_pin_selected(data)),
                _ => actions.push(WbAction::Command(command.raw)),
            }
            return actions;
        }
        vec![WbAction::Submit(text)]
    }
}

/// One row of the `/` palette: a verb the surface answers, or an installed skill
/// the *agent* answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteRow {
    Command {
        command: &'static str,
        description: &'static str,
    },
    /// A skill, offered as `/<name>`; it is a prompt token, not a surface verb.
    Skill { name: String, description: String },
}

/// How many skills the palette lists. A machine with a hundred installed skills
/// must not turn `/` into a scroll through all of them; the query narrows it and
/// a typed `/name` still reaches the agent either way.
const PALETTE_SKILL_LIMIT: usize = 40;

impl PaletteRow {
    /// What pressing `enter` on this row reports.
    pub fn command(&self) -> String {
        match self {
            Self::Command { command, .. } => (*command).to_string(),
            Self::Skill { name, .. } => format!("/{name}"),
        }
    }

    /// The text `tab` puts in the draft — a *command* whole, so the reader can
    /// add arguments before running it.
    pub fn fill(&self) -> String {
        format!("{} ", self.command())
    }

    /// Does this row name a skill (a prompt token) rather than a surface verb?
    pub fn is_skill(&self) -> bool {
        matches!(self, Self::Skill { .. })
    }

    /// The row's name, without the slash.
    pub fn label(&self) -> &str {
        match self {
            Self::Command { command, .. } => command,
            Self::Skill { name, .. } => name,
        }
    }

    pub fn description(&self) -> &str {
        match self {
            Self::Command { description, .. } => description,
            Self::Skill { description, .. } => description,
        }
    }
}

/// How well one palette row answers the query. The order of the variants is the
/// order the rows are listed in, so a name hit is *always* above a description
/// hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PaletteMatch {
    /// The row's own name starts with the query — the strongest answer there is.
    Prefix,
    /// The name contains the query further in.
    Name,
    /// Only the description mentions the query.
    Description,
}

/// The rank of one row against an already lower-cased `needle`, or `None` when
/// it does not match at all.
///
/// A description *finds* a row; the name is what the reader is typing, so a name
/// hit outranks a description hit no matter where in the name it lands. Without
/// that split a verb whose description merely mentions the word ("Compact
/// context, optionally with instructions") outranked the one the reader named,
/// and `enter` ran a verb they had not asked for.
///
/// A query that matches no name at all — every Chinese query, since the verbs
/// are declared in English — can only reach rows through their descriptions, and
/// those tiers stay equal: rows are then ordered as they are declared. Ranking
/// cannot tell them apart, because the copy merely mentions the word.
///
/// An empty query matches everything at the best rank, so an opened palette keeps
/// its own order.
fn palette_rank(name: &str, description: &str, needle: &str) -> Option<PaletteMatch> {
    if needle.is_empty() {
        return Some(PaletteMatch::Prefix);
    }
    // A command's name carries the slash the reader types to open the palette;
    // the needle has already had it stripped, so the name loses it here too.
    let name = name.trim_start_matches('/').to_lowercase();
    if name.starts_with(needle) {
        return Some(PaletteMatch::Prefix);
    }
    if name.contains(needle) {
        return Some(PaletteMatch::Name);
    }
    if description.to_lowercase().contains(needle) {
        return Some(PaletteMatch::Description);
    }
    None
}

/// The token the caret is at the end of, when it is a mention: `(kind, byte
/// offset of the sigil, text after the sigil)`.
///
/// A mention starts at a **word boundary**: the sigil must be the first
/// character of the token, so `me@example.com` and a URL fragment are text, not
/// a request for a menu. The sigil must also begin that token rather than sit
/// inside one of the tokens a paste writes into the draft (`[Image #1]`,
/// `[Pasted Content 2000 chars #2]`): those carry a `#` of their own, and its
/// `#1]` reads exactly like a query, so pasting an image opened the
/// conversation list with `1]` in it.
pub fn mention_token(input: &state::InputView) -> Option<(MentionKind, usize, String)> {
    let text = &input.text;
    let cursor = floor_char_boundary(text, input.cursor);
    let head = &text[..cursor];
    let start = head
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(index, ch)| index + ch.len_utf8())
        .unwrap_or(0);
    let token = &text[start..cursor];
    let kind = match token.chars().next()? {
        '@' => MentionKind::File,
        '#' => MentionKind::Session,
        _ => return None,
    };
    if inside_paste_token(text, start) {
        return None;
    }
    Some((kind, start, token[1..].to_string()))
}

/// Is `at` strictly inside a token a paste wrote into the draft — an
/// `[Image #N]` marker or a `[Pasted Content … chars #N]` placeholder?
///
/// Those spans are one display unit each: the characters in them are the
/// marker's own text, not words the reader typed next to it.
fn inside_paste_token(text: &str, at: usize) -> bool {
    crate::paste::find_image_markers(text)
        .into_iter()
        .any(|(start, end, _)| start < at && at < end)
        || crate::paste::find_placeholders(text)
            .into_iter()
            .any(|(start, end)| start < at && at < end)
}

/// How a picked conversation is written into the draft: the same
/// `futureos://session/<id>` link the desktop, the phone and this very
/// conversation use, so any client (and this TUI itself) can follow it back to
/// the conversation it names.
pub fn session_reference(title: &str, id: &str) -> String {
    // Brackets would close the label early and push the id out of the link.
    let label: String = title
        .chars()
        .filter(|ch| *ch != '[' && *ch != ']')
        .collect();
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    let label = if label.is_empty() {
        id.to_string()
    } else {
        label
    };
    format!("[{label}](futureos://session/{id}) ")
}

/// The largest byte offset at or below `at` that is a character boundary.
fn floor_char_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The `/` palette's rows: `(command, description)`, in the order an empty
/// query lists them — which is alphabetical by name, and asserted to stay that
/// way (`the_command_column_is_alphabetical`). Kept here rather than in the app
/// so the palette and the tests share one list.
///
/// **A row is here when naming the verb is the only way in.** A verb that
/// already answers to a key — a chord (`ctrl+g` for the repository), a row in
/// the preferences box (`ctrl+q` holds the language and the theme), or its own
/// printable key (`?` for the help table) — is not listed, because the menu is
/// where a reader looks for what they cannot find anywhere else: an entry with a
/// second door spends a row of a one-screen list on a name they do not need.
/// [`TYPED_ONLY`] is where those verbs live. The two lists are the whole
/// vocabulary, and `every_palette_entry_has_a_handler` walks both.
///
/// `/mouse` is the one exception, and it is here because its second door is not
/// on the surface: the 鼠标捕获 row lives three keystrokes inside `ctrl+q`, and
/// the reader who needs the switch is the one whose pointer just stopped
/// selecting text — the moment a menu they have to go looking for is a menu they
/// will not find. A row here is the only door spelled where they are already
/// typing.
///
/// **The order is a name order, not a rank.** These commands are a list a reader
/// reads *for a name they already have in mind* (`/fork`, `/export`), and an
/// alphabetical column is the only order that answers "where is it?" without
/// being memorised — the surface's other ordering rules ("most used first",
/// "what the next message runs with") describe sets that fit on one line, not
/// a full menu. A consequence worth naming: `enter` on an empty query runs the
/// first row by name, so the top of this list is a letter and not a recommendation.
pub const COMMANDS: [(&str, Key); 20] = [
    ("/agy", Key::CmdAgy),
    ("/approval", Key::CmdApproval),
    ("/codex", Key::CmdCodex),
    ("/compact", Key::CmdCompact),
    ("/copy", Key::CmdCopy),
    ("/delete", Key::CmdDelete),
    ("/export", Key::CmdExport),
    ("/fork", Key::CmdFork),
    ("/fusion", Key::CmdFusion),
    ("/fusion-log", Key::CmdFusionLog),
    ("/fusion-settings", Key::CmdFusionSettings),
    ("/mouse", Key::CmdMouse),
    ("/opencode", Key::CmdOpenCode),
    ("/pin", Key::CmdPin),
    ("/queue", Key::CmdQueue),
    ("/refresh", Key::CmdRefresh),
    ("/rename", Key::CmdRename),
    ("/reply-detail", Key::CmdReplyDetail),
    ("/tools", Key::CmdTools),
    ("/worktree", Key::CmdWorktree),
];

/// The verbs the palette does **not** list, `(command, description)` with the
/// door each one already has beside it.
///
/// They are still *recognized* when typed, which is the whole point of keeping
/// them: the draft is shared between commands and prompts, so a verb that
/// dropped out of the vocabulary entirely would be submitted to the model as
/// text — a reader with `ctrl+g`/`/git` in their fingers must land on the
/// repository browser, not ask the agent what `/git` means. A row here is also
/// what keeps a verb somebody can still type from rotting: the handler test
/// walks this list the same way it walks [`COMMANDS`].
///
/// Nothing here is offered by the palette, so the description is read by the
/// test alone — it is the copy the row would carry if it were listed.
/// `/mouse` is the one verb whose preferences row is not enough of a door and
/// is listed in [`COMMANDS`] instead; every other row in `ctrl+q` stays here.
pub const TYPED_ONLY: [(&str, Key); 15] = [
    // A chord of their own.
    ("/new", Key::CmdNew),             // ctrl+n
    ("/stop", Key::CmdStop),           // ctrl+c
    ("/paste", Key::CmdPaste),         // ctrl+v (alt+v on Windows)
    ("/git", Key::CmdGit),             // ctrl+g
    ("/files", Key::CmdFiles),         // ctrl+f
    ("/mode", Key::CmdMode),           // ctrl+s
    ("/sessions", Key::CmdSessions),   // ctrl+r
    ("/model", Key::CmdModel),         // ctrl+o
    ("/thinking", Key::CmdThinking),   // ctrl+t
    ("/workspace", Key::CmdWorkspace), // ctrl+l
    ("/quit", Key::CmdQuit),           // ctrl+x
    ("/help", Key::CmdHelp),           // `?`
    // A row in the preferences box `ctrl+q` opens.
    ("/theme", Key::CmdTheme),
    ("/lang", Key::CmdLanguage),
    ("/preferences", Key::CmdPreferences),
];

/// A typed draft that names one of the surface's own verbs.
struct TypedCommand {
    /// The verb with its slash (`/model`).
    name: String,
    /// Everything after the first space, trimmed.
    arg: String,
    /// The whole line, shaped like a `WbAction::Command`.
    raw: String,
}

/// A row's index in the agent's queue, from a hit id.
///
/// Two controls answer a press this way: the band above the composer
/// (`queue.band.N`) and the manage box `/queue` opens (`queue.row.N`). They are
/// separate ids because they are separate surfaces — one id for both would make
/// a hit map hold two regions that name the same control, and the box's click
/// would land on the band's row underneath it.
fn queue_row_index(id: &str) -> Option<usize> {
    id.strip_prefix("queue.row.")
        .or_else(|| id.strip_prefix("queue.band."))
        .and_then(|index| index.parse::<usize>().ok())
}

/// Split a submitted draft into a known command, or `None` when it is a prompt.
///
/// The vocabulary is both lists: [`COMMANDS`] (the palette offers it) and
/// [`TYPED_ONLY`] (it has a door of its own, and typing it still reaches that
/// door). A draft that merely *starts* with a slash (`/etc/hosts is missing`)
/// stays a prompt.
fn known_command(text: &str) -> Option<TypedCommand> {
    let text = text.trim();
    let mut parts = text.splitn(2, char::is_whitespace);
    let name = parts.next().unwrap_or("");
    let known = |command: &&str| command.eq_ignore_ascii_case(name);
    if !COMMANDS.iter().any(|(command, _)| known(command))
        && !TYPED_ONLY.iter().any(|(command, _)| known(command))
    {
        return None;
    }
    Some(TypedCommand {
        name: name.to_string(),
        arg: parts.next().unwrap_or("").trim().to_string(),
        raw: text.to_string(),
    })
}

/// The full-width question mark a Chinese IME types for the same key `?` sits
/// on. Both open the help box; the ASCII one is what the help table and the
/// footer spell, because it is the key a reader can see on their keyboard.
const FULL_WIDTH_QUESTION: &str = "？"; // i18n: a key spelling, not copy — never drawn

/// The help overlay's key table.
/// The keys that are *not* configurable actions, for the help overlay: they are
/// spelled inside the composer (`/`, `?`, `@`, `#`), or they are the pointer, or
/// they are the two rail verbs that have no chord of their own (`/pin`,
/// `/delete` — a letter in the draft is a letter). Everything with a
/// `preferences::Action` is listed from that table instead, so a rebind is shown
/// rebind.
pub const HELP_KEYS: [(&str, Key); 12] = [
    ("tab", Key::HelpKeyFocus),
    ("↑ ↓", Key::HelpKeyScroll),
    ("pageUp / pageDown", Key::HelpKeyPage),
    ("esc", Key::HintBackToChat),
    ("/", Key::HelpKeyPalette),
    ("?", Key::HelpKeyHelp),
    ("@", Key::HelpKeyMentionFile),
    ("#", Key::HelpKeyMentionSession),
    ("/pin", Key::HelpKeyPin),
    ("/delete", Key::HelpKeyDelete),
    ("click", Key::HelpKeyClick),
    ("drag", Key::HelpKeyDrag),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::state::{ActivityKind, SessionRow};
    use crate::workbench::theme::{FUTURE_DARK, PALETTES};

    /// One row's worth of a markdown link, as the renderer writes it — an OSC 8
    /// hyperlink around its label.
    fn md_link(href: &str, text: &str) -> String {
        format!("\x1b]8;;{href}\x1b\\{text}\x1b]8;;\x1b\\")
    }

    /// The editor an event handed back, if it handed one back.
    ///
    /// These four extractors replace the per-case `match` each of these shapes
    /// used to write: a `let … else { panic!(..) }`, or a fresh closure with a
    /// `_ => …` arm, puts its non-matching arm on a line no passing case can
    /// reach — the case exists precisely to see the arm that *does* match
    /// (taxonomy (e)/(c)). One extractor per shape, shared by every case, puts
    /// the non-matching arm on the road a refusal takes:
    /// `a_refusal_hands_back_no_edit_no_draft_and_no_switch` asks all four
    /// about a surface that answered a repaint, which is what a refusal is.
    fn edited(actions: &[WbAction]) -> Option<Box<editor::EditorState>> {
        actions.iter().find_map(|action| match action {
            WbAction::EditEditor(state) => Some(state.clone()),
            _ => None,
        })
    }

    /// The draft edit an event made, as the text and the cursor it leaves.
    fn drafted(actions: &[WbAction]) -> Option<(String, usize)> {
        actions.iter().find_map(|action| match action {
            WbAction::EditInput { text, cursor } => Some((text.clone(), *cursor)),
            _ => None,
        })
    }

    /// The conversation an action list switches to, if it switches one.
    fn switched_to(actions: &[WbAction]) -> Option<String> {
        actions.iter().find_map(|action| match action {
            WbAction::SwitchSession(id) => Some(id.clone()),
            _ => None,
        })
    }

    /// The workspace path a rail row heads, if the row is a heading.
    fn heading_of(row: &panels::Row, data: &WorkbenchData) -> Option<String> {
        match row {
            panels::Row::Workspace(index) => data
                .workspaces
                .get(*index)
                .map(|workspace| workspace.path.clone()),
            _ => None,
        }
    }

    /// The four extractors answer `None` for a surface that did not do their
    /// thing — which is what a refusal is: nothing to do, or at most a repaint.
    ///
    /// This is the road the extractors' non-matching arms take. Every other
    /// case that uses one exists to see the arm that *does* match, so without a
    /// case like this the other arm would read `DA:0` however many times the
    /// suite passes.
    #[test]
    fn a_refusal_hands_back_no_edit_no_draft_and_no_switch() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.render(&data, 120, 38);
        // A chord nothing on the surface claims is nothing at all.
        assert!(
            workbench
                .handle(WbEvent::Key("f13".into()), &data)
                .is_empty(),
            "an unclaimed chord answered something"
        );
        // The keys that answer with a repaint and only a repaint: moving the
        // transcript cursor changes nothing a reader can copy, type or switch.
        let refused = ["tab", "down", "pageup", "end"]
            .iter()
            .map(|key| workbench.handle(WbEvent::Key((*key).into()), &data))
            .find(|actions| {
                !actions.is_empty()
                    && actions
                        .iter()
                        .all(|action| matches!(action, WbAction::Redraw))
            })
            .expect("a repaint-only refusal exists on the base surface");
        assert!(
            edited(&refused).is_none(),
            "a refusal is not an edit: {refused:?}"
        );
        assert!(
            drafted(&refused).is_none(),
            "a refusal changes no draft: {refused:?}"
        );
        assert!(
            switched_to(&refused).is_none(),
            "a refusal leaves the reader where they were: {refused:?}"
        );
        // A conversation row heads no workspace; a heading names the one under
        // it, which is the same string the panel's own row carried. The rail
        // that holds both is the workspaces one: the chat rail lists
        // conversations alone.
        let railed = demo::workspaces();
        let (mut railed_panel, _rows) = frame(&railed, 120, 38);
        railed_panel.panel = PanelId::Workspaces;
        let rows = railed_panel.panel_rows(&railed);
        let conversation = rows
            .iter()
            .position(|row| row.session().is_some())
            .expect("the demo lists a conversation");
        assert!(
            heading_of(&rows[conversation], &railed).is_none(),
            "a conversation is not a heading: {:?}",
            rows[conversation]
        );
        let heading = rows
            .iter()
            .position(|row| matches!(row, panels::Row::Workspace(_)))
            .expect("a workspace heading above it");
        let path = heading_of(&rows[heading], &railed).expect("a heading names its workspace");
        assert!(
            railed
                .workspaces
                .iter()
                .any(|workspace| workspace.path == path),
            "the heading named {path:?}, which is no workspace of this rail"
        );
    }

    fn plain(rows: &[String]) -> String {
        rows.iter()
            .map(|row| crate::utils::strip_ansi_codes(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A surface pinned to Chinese, which is the language every assertion about
    /// the copy below is written in. The English spellings have their own cases.
    fn workbench() -> Workbench {
        let mut workbench = Workbench::new();
        workbench.set_language(LanguagePreference::Zh);
        workbench
    }

    fn frame(data: &WorkbenchData, w: u16, h: u16) -> (Workbench, Vec<String>) {
        let mut workbench = workbench();
        let rows = workbench.render(data, w, h);
        (workbench, rows)
    }

    /// A conversation taller than the band it is painted in.
    ///
    /// The keyboard and wheel cases below are about *moving* the transcript, and
    /// a transcript that fits the window has nowhere to go: `↑` on it asks for
    /// older rows instead (see [`Workbench::scroll`]). `demo::chat` is a short
    /// conversation on purpose, so these cases bring their own rows.
    fn scrollable_chat(rows: usize) -> WorkbenchData {
        let mut data = demo::chat();
        data.messages = (0..rows)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .into();
        data.row_stops.clear();
        data
    }

    /// Press the middle of a painted region: the same path a real click takes,
    /// resolved against the hit map the last frame registered.
    fn click_region(
        workbench: &mut Workbench,
        data: &WorkbenchData,
        w: u16,
        h: u16,
        id: &str,
    ) -> Vec<WbAction> {
        workbench.render(data, w, h);
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, region)| region == id)
            .cloned()
            .unwrap_or_else(|| panic!("no region {id}"));
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: rect.x + 1,
            y: rect.y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        workbench.handle(WbEvent::Mouse(press), data)
    }

    #[test]
    fn workflow_keys_choose_forks_and_never_deny_on_escape() {
        let mut data = demo::chat();
        data.fork_points = vec![
            state::ForkPoint {
                id: "entry-1".into(),
                role: state::ForkRole::User,
                text: "start".into(),
            },
            state::ForkPoint {
                id: "entry-2".into(),
                role: state::ForkRole::Assistant,
                text: "second".into(),
            },
        ];
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Fork);
        wb.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(wb.workflow_index, 1);
        wb.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(wb.overlay, None);

        wb.overlay = Some(Overlay::Fork);
        wb.workflow_index = 0;
        assert_eq!(
            wb.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::ForkAt("entry-1".into())]
        );
        wb.overlay = Some(Overlay::Approval);
        assert_eq!(
            wb.handle(WbEvent::Key("escape".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.overlay, None);
    }

    #[test]
    fn diff_file_navigation_is_separate_from_patch_scrolling() {
        let mut data = demo::chat();
        data.diff = Some(state::DiffView {
            files: vec![
                diff_review::DiffFile {
                    path: "a".into(),
                    status: "M".into(),
                },
                diff_review::DiffFile {
                    path: "b".into(),
                    status: "M".into(),
                },
            ],
            ..state::DiffView::default()
        });
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Diff);
        wb.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(wb.overlay_scroll, 1);
        assert_eq!(wb.workflow_index, 0);
        assert_eq!(
            wb.handle(WbEvent::Key("right".into()), &data),
            vec![WbAction::SelectDiff(1)]
        );
    }

    #[test]
    fn diff_mouse_selects_a_file_and_approval_buttons_do_not_hide_in_scroll() {
        let mut data = demo::chat();
        data.diff = Some(state::DiffView {
            files: (0..4)
                .map(|index| diff_review::DiffFile {
                    path: format!("src/{index}.rs"),
                    status: "M".into(),
                })
                .collect(),
            patch: (0..40)
                .map(|index| format!("+line {index}"))
                .collect::<Vec<_>>()
                .join("\n"),
            ..state::DiffView::default()
        });
        data.approval = Some(state::ApprovalView {
            request_id: "a".into(),
            ..state::ApprovalView::default()
        });
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Diff);
        wb.render(&data, 120, 38);
        let region = wb
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "diff.file.1")
            .unwrap()
            .0;
        let event = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: region.x + 1,
            y: region.y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert_eq!(
            wb.handle(WbEvent::Mouse(event), &data),
            vec![WbAction::SelectDiff(1)]
        );
        wb.workflow_index = 1;
        data.diff.as_mut().unwrap().selected = 1;
        wb.diff_patch_focus = false;
        wb.handle(WbEvent::Key("tab".into()), &data);
        assert!(wb.diff_patch_focus);
        wb.handle(WbEvent::Key("up".into()), &data);
        assert_eq!(wb.workflow_index, 1);
        assert_eq!(wb.overlay_scroll, 0);
        wb.handle(WbEvent::Key("tab".into()), &data);
        assert!(!wb.diff_patch_focus);
        wb.handle(WbEvent::Key("up".into()), &data);
        assert_eq!(wb.workflow_index, 0);
        wb.overlay = Some(Overlay::Approval);
        let text = plain(&wb.render(&data, 80, 12));
        assert!(text.contains("[y]") && text.contains("[n]"), "{text}");
        assert_eq!(
            click_region(&mut wb, &data, 120, 38, "approval.n"),
            vec![WbAction::ApprovalDecision {
                approved: false,
                rule: false,
            }]
        );
    }

    #[test]
    fn centred_preference_and_narrow_diff_clicks_use_the_painted_geometry() {
        let mut data = demo::chat();
        let mut wb = workbench();
        wb.open_preferences();
        assert_eq!(
            click_region(&mut wb, &data, 120, 38, "preferences.shortcuts"),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.overlay, Some(Overlay::Keybindings));
        wb.keybinding_index = 4;
        wb.awaiting_keybinding = false;
        assert_eq!(
            click_region(&mut wb, &data, 120, 38, "keybinding.row.4"),
            vec![WbAction::Redraw]
        );
        assert!(wb.awaiting_keybinding);

        data.diff = Some(state::DiffView {
            files: (0..3)
                .map(|index| diff_review::DiffFile {
                    path: format!("src/{index}.rs"),
                    status: "M".into(),
                })
                .collect(),
            ..state::DiffView::default()
        });
        wb.overlay = Some(Overlay::Diff);
        wb.diff_patch_focus = true;
        let text = plain(&wb.render(&data, 80, 24));
        assert!(!text.contains("src/0.rs"), "{text}");
        wb.diff_patch_focus = false;
        let text = plain(&wb.render(&data, 80, 24));
        assert!(text.contains("src/0.rs"), "{text}");
        assert_eq!(
            click_region(&mut wb, &data, 80, 24, "diff.file.1"),
            vec![WbAction::SelectDiff(1)]
        );
        wb.workflow_index = 1;
        data.diff.as_mut().unwrap().selected = 1;
        wb.diff_patch_focus = true;
        assert_eq!(
            wb.handle(WbEvent::Key("down".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.overlay_scroll, 1);
    }

    #[test]
    fn multiline_editing_and_queue_actions_use_shared_state() {
        let mut data = demo::chat();
        data.input.editor.paste("one");
        data.input.text = "one".into();
        let mut wb = workbench();
        let actions = wb.handle(WbEvent::Key("alt+enter".into()), &data);
        let editor = edited(&actions).expect("alt+enter is an edit");
        data.input.editor = editor.as_ref().clone();
        data.input.text = editor.text().into();
        assert_eq!(data.input.text, "one\n");
        let actions = wb.handle(WbEvent::Paste("two".into()), &data);
        let editor = edited(&actions).expect("a paste is an edit");
        data.input.editor = editor.as_ref().clone();
        data.input.text = editor.text().into();
        assert_eq!(data.input.text, "one\ntwo");
        let rows = wb.render(&data, 90, 24);
        assert!(plain(&rows).contains("one"));
        assert!(plain(&rows).contains("two"));

        data.queue = vec![state::QueuedPrompt {
            run_id: "q1".into(),
            text: "later".into(),
        }];
        assert!(matches!(
            wb.surface_command("/queue", &data),
            VerbOutcome::Done { .. }
        ));
        assert_eq!(
            wb.handle(WbEvent::Key("x".into()), &data),
            vec![WbAction::CancelQueued("q1".into())]
        );
        assert_eq!(
            wb.handle(WbEvent::Key("r".into()), &data),
            vec![WbAction::RecallQueued("q1".into())]
        );
    }

    #[test]
    fn new_output_never_steals_a_manual_scroll_position() {
        let mut data = scrollable_chat(100);
        let mut wb = workbench();
        wb.render(&data, 120, 38);
        wb.handle(WbEvent::Key("pageUp".into()), &data);
        let offset = wb.chat_scroll_offset();
        assert!(offset > 0 && !wb.following_latest());
        data.revision += 1;
        let text = plain(&wb.render(&data, 120, 38));
        assert_eq!(wb.chat_scroll_offset(), offset);
        assert!(wb.has_new_output());
        assert!(text.contains("新输出"));
        wb.handle(WbEvent::Key("escape".into()), &data);
        assert!(wb.following_latest() && !wb.has_new_output());
        assert_eq!(wb.chat_scroll_offset(), 0);
    }

    /// A conversation shorter than the band it is painted in has nowhere to
    /// scroll, and `↑` must not pretend otherwise: the scroll ceiling counts the
    /// rows *and* the window, so a transcript the terminal is tall enough to
    /// show in full stays whole instead of being pushed up into blank rows with
    /// its newest lines hidden below.
    #[test]
    fn a_conversation_that_fits_the_band_is_never_scrolled_away() {
        // The band's height is the renderer's to report — the composer takes a
        // row or two off it — so ask it, then build a conversation three rows
        // shorter than what it says.
        let (mut wb, _rows) = frame(&scrollable_chat(1), 120, 40);
        let band = wb.chat_window;
        assert!(
            band > 8,
            "a 40-row terminal leaves a transcript band: {band}"
        );
        let total = band - 3;
        let data = scrollable_chat(total);
        let rows = wb.render(&data, 120, 40);
        let text = plain(&rows);
        for n in 0..total {
            assert!(
                text.contains(&format!("line {n} ")),
                "row {n} is painted: {text}"
            );
        }

        // Every gesture up — a row, a page, a wheel — leaves the conversation
        // where it is: there is nothing above it to bring into view.
        for _ in 0..5 {
            wb.handle(WbEvent::Key("up".into()), &data);
            wb.handle(WbEvent::Key("pageUp".into()), &data);
            wb.handle(
                WbEvent::Mouse(mouse::MouseEvent {
                    kind: mouse::MouseKind::WheelUp,
                    x: 10,
                    y: 12,
                    shift: false,
                    alt: false,
                    ctrl: false,
                }),
                &data,
            );
        }
        assert_eq!(
            wb.chat_scroll_offset(),
            0,
            "a fitting transcript does not scroll"
        );
        assert!(wb.following_latest());
        let text = plain(&wb.render(&data, 120, 40));
        for n in 0..total {
            assert!(
                text.contains(&format!("line {n} ")),
                "row {n} left the screen: {text}"
            );
        }
    }

    /// Each `↑` moves the transcript exactly one row, all the way to the oldest
    /// row sitting on the band's first line — and stops there instead of storing
    /// an offset the painter clamps underneath it, which is a press that moves
    /// nothing.
    #[test]
    fn every_arrow_moves_the_transcript_one_row_until_the_oldest_row_is_on_top() {
        let total = 120usize;
        let data = scrollable_chat(total);
        let (mut wb, _rows) = frame(&data, 120, 40);
        let band = wb.chat_window;
        // The first row on screen, read out of the frame itself: every row
        // carries its own number, so "the screen moved by one" is checkable.
        let first_painted = |wb: &mut Workbench| -> usize {
            let text = plain(&wb.render(&data, 120, 40));
            (0..total)
                .find(|n| text.contains(&format!("line {n} ")))
                .unwrap_or_else(|| panic!("no transcript row painted: {text}"))
        };
        // The marker takes the oldest row of the window, so the tail's first
        // *message* row is one further in than the window's own height.
        assert_eq!(
            first_painted(&mut wb),
            total - band + 1,
            "the tail fills the band"
        );
        let mut previous = first_painted(&mut wb);
        for step in 1..=total - band {
            assert!(
                wb.handle(WbEvent::Key("up".into()), &data)
                    .iter()
                    .any(|action| matches!(action, WbAction::Scroll(-1))),
                "press {step} scrolled"
            );
            let now = first_painted(&mut wb);
            if wb.chat_scroll_offset() < total - band {
                assert_eq!(
                    now + 1,
                    previous,
                    "press {step} moved the transcript one row"
                );
            } else {
                // The ceiling: nothing is above the window any more, so the
                // marker retires and the oldest row takes its place on top.
                assert_eq!(now, 0, "the oldest row is on top at the ceiling");
            }
            previous = now;
        }
        assert_eq!(
            wb.chat_scroll_offset(),
            total - band,
            "the ceiling is the window"
        );
        // At the top there is nothing left to move, only a page to ask for.
        assert_eq!(
            wb.handle(WbEvent::Key("up".into()), &data),
            vec![WbAction::LoadOlder]
        );
        assert_eq!(first_painted(&mut wb), 0, "the oldest row is on top");
    }

    /// `esc` is on the hint row in every state — following the tail, scrolled
    /// back, and with a menu that answers it first — because its meaning is a
    /// place rather than a door: back to the newest message, or out of what the
    /// reader is in. The label names both jobs, so it is true in all of them.
    #[test]
    fn the_footer_teaches_esc_whether_or_not_the_transcript_is_scrolled() {
        let mut data = demo::chat();
        data.messages = (0..100)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .into();
        let mut wb = workbench();
        let footer = |wb: &mut Workbench| -> String {
            let rows = wb.render(&data, 120, 38);
            plain(&rows[rows.len() - 1..])
        };
        let tail = footer(&mut wb);
        assert!(tail.contains("esc 回到最新 / 上一级"), "{tail:?}");

        wb.handle(WbEvent::Key("pageUp".into()), &data);
        assert!(!wb.following_latest());
        let scrolled = footer(&mut wb);
        assert!(scrolled.contains("esc 回到最新 / 上一级"), "{scrolled:?}");
        // The row is the same length either way: `esc` takes a cell of its own
        // rather than replacing one of the four doors behind it.
        for hint in ["侧栏", "命令", "偏好设置", "新会话"] {
            assert!(scrolled.contains(hint), "{hint} left the row: {scrolled:?}");
        }

        // The English row spells the same two jobs in its own words.
        wb.set_language(crate::workbench::i18n::LanguagePreference::En);
        let english = footer(&mut wb);
        assert!(
            english.contains("esc Newest / one level back"),
            "{english:?}"
        );

        // A menu that answers `esc` first does not take the hint away: the key
        // still walks back, and the menu prints its own copy of it.
        wb.set_language(crate::workbench::i18n::LanguagePreference::Zh);
        let typing = with_input(&data, "@src");
        let rows = wb.render(&typing, 120, 38);
        assert!(wb.mention.is_some(), "the mention menu is up");
        let with_menu = plain(&rows[rows.len() - 1..]);
        assert!(with_menu.contains("esc 回到最新 / 上一级"), "{with_menu:?}");
    }

    #[test]
    fn preferences_edit_the_frame_and_configurable_keys_drive_actions() {
        let data = demo::chat();
        let mut wb = workbench();
        assert_eq!(
            wb.handle(WbEvent::Key("ctrl+p".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.overlay, Some(Overlay::Palette));
        wb.overlay = None;
        assert!(wb
            .handle(WbEvent::Key("ctrl+r".into()), &data)
            .contains(&WbAction::Redraw));
        assert_eq!(wb.overlay, Some(Overlay::Picker(PickerKind::Sessions)));
        wb.overlay = None;
        wb.keys
            .bind(preferences::Action::Palette, "ctrl+j")
            .unwrap();
        wb.handle(WbEvent::Key("ctrl+j".into()), &data);
        assert_eq!(wb.overlay, Some(Overlay::Palette));
        wb.overlay = None;
        wb.open_preferences();
        // The cursor opens on the first row (the language); the rail's
        // position is the row this test drives: `right` moves the rail, and
        // the frame follows it on the next paint.
        assert_eq!(wb.preferences_index, 0);
        wb.preferences_index = preferences::PreferenceRow::Position.index();
        wb.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(wb.sidebar_position, preferences::SidebarPosition::Left);
        let _ = wb.render(&data, 120, 38);
        assert!(wb
            .hits()
            .regions()
            .iter()
            .any(|(rect, id)| id == "divider" && rect.x == wb.sidebar_w));
        wb.overlay = None;
        let _ = wb.render(&data, 120, 38);
        let rail = wb
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "sidebar.tab.recent")
            .unwrap()
            .0;
        assert_eq!(rail.x, 1, "the edge button owns column 0");
    }

    #[test]
    fn keybinding_editor_rebinds_and_invalid_keys_leave_the_binding_intact() {
        let data = demo::chat();
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Keybindings);
        // The editor lists `ACTIONS` in table order; stand on the palette row so
        // the case names one action rather than "whatever is first today".
        wb.keybinding_index = preferences::ACTIONS
            .iter()
            .position(|action| *action == preferences::Action::Palette)
            .expect("the palette is rebindable");
        wb.handle(WbEvent::Key("enter".into()), &data);
        assert!(wb.awaiting_keybinding);
        assert_eq!(
            wb.handle(WbEvent::Key("ctrl+j".into()), &data),
            vec![WbAction::SetKeybindings]
        );
        assert_eq!(wb.keys.key(preferences::Action::Palette), "ctrl+j");
        wb.handle(WbEvent::Key("enter".into()), &data);
        let actions = wb.handle(WbEvent::Key("x".into()), &data);
        assert_eq!(actions.len(), 1);
        assert_eq!(wb.keys.key(preferences::Action::Palette), "ctrl+j");
    }

    #[test]
    fn a_frame_is_always_the_terminal_size() {
        for data in [demo::launchpad(), demo::chat(), demo::workspaces()] {
            for (w, h) in [
                (120u16, 38u16),
                (96, 30),
                (88, 24),
                (87, 23),
                (60, 12),
                (20, 6),
                (1, 1),
            ] {
                let (_, rows) = frame(&data, w, h);
                assert_eq!(rows.len(), h as usize, "{}x{h}", w);
                for row in &rows {
                    assert_eq!(ansi::width(row), w as usize, "{w}x{h}: {row:?}");
                }
            }
        }
    }

    #[test]
    fn the_chat_surface_shows_the_header_the_conversation_and_the_status() {
        let data = demo::chat();
        let (workbench, rows) = frame(&data, 120, 38);
        let text = plain(&rows);
        // The two-row context header keeps identity and context on one line and
        // gives the conversation every other row. Its right end is the build
        // number and the doors — the chat list first, then the panel browsers —
        // never the binary's own name, which the left end already implies.
        assert!(
            text.contains("FUTURE OS"),
            "the text brand is drawn: {text}"
        );
        assert!(text.contains("v0.11.0"), "the build number: {text}");
        assert!(
            !text.contains("future-tui"),
            "the corner names the build: {text}"
        );
        assert!(
            text.contains(&format!(
                "[{}] {}",
                workbench.keys.key(preferences::Action::Sessions),
                t(Language::Zh, Key::TabSessions)
            )),
            "the chat list's door: {text}"
        );
        // …and the hint row does not repeat it: the door is where it is taught.
        assert_eq!(
            text.matches(&format!(
                "[{}] {}",
                workbench.keys.key(preferences::Action::Sessions),
                t(Language::Zh, Key::TabSessions)
            ))
            .count(),
            1,
            "the key is named once: {text}"
        );
        assert!(text.contains("修复 parser 的 off-by-one"), "{text}");
        assert!(text.contains("dev-huichen"), "{text}");
        // The demo frame is Chinese, so its process row is too (see `demo`).
        assert!(text.contains("工具调用 2 次 · 思考 1 次"), "{text}");
        assert!(text.contains("deepseek-flash"), "{text}");
        assert!(text.contains("ctx"), "{text}");
        assert!(text.contains("最近"), "the sidebar's tabs: {text}");
        assert!(text.contains("命令"), "{text}");
        assert!(workbench.cursor().is_some(), "the prompt owns the cursor");
    }

    #[test]
    fn the_launchpad_replaces_the_conversation_rather_than_sitting_on_it() {
        let data = demo::launchpad();
        let (workbench, rows) = frame(&data, 120, 38);
        let text = plain(&rows);
        assert!(text.contains("新会话"), "{text}");
        assert!(text.contains("模型"), "{text}");
        // None of the conversation surface's rows are behind it.
        assert!(!text.contains("工具调用"), "{text}");
        assert!(
            !text.contains("输入 · enter 发送"),
            "the conversation's input band is not drawn under it: {text}"
        );
        // …and its own prompt row owns the cursor: the row under the box's
        // title, wherever the band starts.
        let box_row = text
            .lines()
            .position(|line| line.contains("新会话"))
            .expect("the box title");
        assert_eq!(
            workbench.cursor().map(|(_, row)| row as usize),
            Some(box_row + 1)
        );
    }

    /// Every entry the palette advertises has exactly one handler: a picker, a
    /// verb the surface carries out, or a verb the app runs against the agent.
    ///
    /// A table test is the only way this does not rot: five entries
    /// (`/usage`, `/skills`, `/workspace`, `/export`, `/transcript`) used to be
    /// listed, selectable, and then answered `Unknown command` by the agent,
    /// which has no such commands. Adding another entry without a handler now
    /// fails here instead of in front of the reader. (`/transcript` was one of
    /// the five; it is gone — a verb whose whole answer was "use `/export`"
    /// spent a palette row on nothing, and both doors it named are advertised
    /// on their own rows.)
    ///
    /// [`TYPED_ONLY`] is walked too: a verb the palette does not offer is still
    /// a line a reader can type, so it needs the same one handler — the check
    /// that stops "unlisted" from drifting into "unanswered".
    #[test]
    fn disabling_fusion_hides_activation_but_keeps_settings_and_history() {
        let mut data = demo::chat();
        let workbench = workbench();
        data.fusion_enabled = Some(false);
        let rows = workbench.palette_rows(&data);
        let has = |name| {
            rows.iter()
                .any(|row| matches!(row, PaletteRow::Command { command, .. } if *command == name))
        };
        assert!(!has("/fusion"));
        assert!(has("/fusion-settings"));
        assert!(has("/fusion-log"));
    }

    #[test]
    fn every_palette_entry_has_a_handler() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.render(&data, 120, 38);
        for (command, key) in COMMANDS.into_iter().chain(TYPED_ONLY) {
            let description = t(workbench.lang, key);
            let picker = PickerKind::from_command(command).is_some();
            let surface = matches!(
                workbench.surface_command(command, &data),
                VerbOutcome::Done { .. }
            );
            let app = crate::workbench::live::APP_COMMANDS.contains(&command);
            let handlers = [picker, surface, app]
                .iter()
                .filter(|handled| **handled)
                .count();
            assert_eq!(
                handlers, 1,
                "{command} ({description}) resolves to {handlers} handlers: \
                 picker={picker} surface={surface} app={app}"
            );
        }
    }

    /// The palette offers exactly [`COMMANDS`], and the two lists never
    /// overlap.
    ///
    /// A verb in [`TYPED_ONLY`] answers to a chord, a preferences row or `?`;
    /// listing it as well spent a row of a one-screen menu on a second name.
    /// The one listed verb with a preferences row, `/mouse`, is there on
    /// purpose (see [`COMMANDS`]): that row is hidden inside a menu, and the
    /// verb is what a reader reaches for while their pointer cannot select.
    /// The query is checked as well as the unfiltered list, because filtering is
    /// the other way a row reaches the screen — `model` must not find `/model`
    /// while `ctrl+o` is what opens that chooser.
    #[test]
    fn the_palette_offers_exactly_its_list_and_no_typed_only_verb() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let mut listed: Vec<String> = COMMANDS
            .iter()
            .map(|(command, _)| (*command).to_string())
            .collect();
        let mut offered: Vec<String> = workbench
            .palette_rows(&data)
            .iter()
            .filter(|row| !row.is_skill())
            .map(|row| row.command())
            .collect();
        listed.sort_unstable();
        offered.sort_unstable();
        assert_eq!(
            offered, listed,
            "the palette offers exactly the listed verbs"
        );
        workbench.handle(WbEvent::Key("/".into()), &data);
        for (hidden, _) in TYPED_ONLY {
            workbench.palette_query = hidden.to_string();
            assert!(
                !workbench
                    .palette_rows(&data)
                    .iter()
                    .any(|row| row.command() == hidden),
                "{hidden} is still offered by a query that names it"
            );
        }
    }
    /// `/mouse` is in the palette, not merely typed-only: its preferences row
    /// sits inside `ctrl+q`, and the reader who needs native selection is the
    /// one least able to go looking for it.
    #[test]
    fn the_palette_offers_mouse_capture_and_runs_it() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        for key in ["m", "o", "u", "s", "e"] {
            workbench.handle(WbEvent::Key(key.into()), &data);
        }
        assert_eq!(
            workbench
                .palette_selection(&data)
                .map(|row| row.command().to_string()),
            Some("/mouse".to_string()),
            "typing the name filters to its row"
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::Command("/mouse".into())]
        );
    }
    /// `/recent` and `/workspaces` name the rail's two panels. With room for a
    /// rail they switch it on (showing it if the reader had hidden it); on a
    /// terminal too narrow for a rail they take the body, which is the one
    /// surface there is.
    #[test]
    fn the_panel_verbs_pick_their_panel_and_never_reach_the_agent() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);

        assert_eq!(
            workbench.surface_command("/recent", &data),
            VerbOutcome::Done { notice: None }
        );
        assert_eq!(workbench.panel, PanelId::Recent);
        assert!(workbench.sidebar_visible);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(
            text.contains(&data.sessions[0].title),
            "the recent panel is on screen: {text}"
        );

        assert_eq!(
            workbench.surface_command("/workspaces", &data),
            VerbOutcome::Done { notice: None }
        );
        assert_eq!(workbench.panel, PanelId::Workspaces);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(
            text.contains("对话会话"),
            "the workspace panel is on screen: {text}"
        );

        // A hidden rail comes back rather than swallowing the request.
        workbench.sidebar_visible = false;
        workbench.surface_command("/recent", &data);
        assert!(workbench.sidebar_visible);
    }

    /// Below the rail's breakpoint the same verbs open the full-screen panel:
    /// focusing a rail that cannot be painted would answer with nothing.
    #[test]
    fn a_narrow_terminal_gets_the_panel_full_screen() {
        let data = demo::chat();
        let (mut workbench, rows) = frame(&data, 60, 20);
        // No rail at this width: the panel's tab strip is not on screen to
        // click, and `ctrl+b` is the only way in.
        assert!(!layout::sidebar_fits(60));
        assert!(!plain(&rows).contains("用量"));

        assert_eq!(
            workbench.surface_command("/workspaces", &data),
            VerbOutcome::Done { notice: None }
        );
        assert_eq!(workbench.overlay, Some(Overlay::PanelFull));
        let text = plain(&workbench.render(&data, 60, 20));
        assert!(text.contains("工作区"), "the panel takes the body: {text}");
        // `esc` leaves it — the overlay is not a dead end even though its title
        // line carries no footer of its own.
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, None);
    }

    /// Two kinds of row share the workspace picker but not one verb: the chat
    /// row moves the conversation to no workspace (the app's own directory, which
    /// the reader never named), and a typed path still creates the directory the
    /// reader did name. One is `SelectChatWorkspace`, the other `SelectWorkspace`.
    #[test]
    fn the_workspace_picker_separates_the_chat_from_a_typed_path() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // Nothing is typed, so the chat leads the list; the highlight is put
        // there (a click, or `↑` from the ticked workspace row, lands the same).
        workbench.open_picker(PickerKind::Workspace, &data);
        workbench.picker.index = 0;
        assert_eq!(
            workbench.apply_picker(PickerKind::Workspace, &data),
            vec![WbAction::SelectChatWorkspace]
        );
        assert_eq!(workbench.overlay, None, "applying it closes the box");

        // A path typed into the search line keeps the first row, and its verb is
        // unchanged: `set_cwd` on the directory named.
        workbench.open_picker(PickerKind::Workspace, &data);
        for ch in "/work/gamma".chars() {
            workbench.picker.push(ch, &data);
        }
        assert_eq!(
            workbench.apply_picker(PickerKind::Workspace, &data),
            vec![WbAction::SelectWorkspace("/work/gamma".into())]
        );
    }

    /// `/workspace <path>` opens the chooser with the path already typed: the
    /// argument names the row the reader wants, and a command that opened an
    /// empty list (its highlight on the current row) read as a no-op.
    #[test]
    fn a_workspace_path_typed_after_the_command_lands_in_the_search_line() {
        let mut data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        data.input.text = "/workspace /work/gamma".into();

        workbench.handle(WbEvent::Key("enter".into()), &data);
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Workspace))
        );
        assert_eq!(workbench.picker.query, "/work/gamma");
        assert_eq!(
            workbench.apply_picker(PickerKind::Workspace, &data),
            vec![WbAction::SelectWorkspace("/work/gamma".into())],
            "enter applies the typed path, not the row the box opened on"
        );
    }

    /// The verbs that cannot be carried out here answer with what *is* true
    /// instead of leaving the reader at a dead end.
    #[test]
    fn workspace_is_a_picker_and_export_stays_the_agents() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // `/workspace` is the workspace chooser now: the directory the session
        // runs in is the row ticked `✓` in it, and that row is where "where am
        // I" is answered.
        assert_eq!(
            PickerKind::from_command("/workspace"),
            Some(PickerKind::Workspace)
        );
        workbench.open_picker(PickerKind::Workspace, &data);
        let view = workbench.picker.view(&data, "");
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
        assert_eq!(current.len(), 1, "{:?}", view.rows);
        workbench.overlay = None;
        // The ones that need the agent stay the agent's.
        assert_eq!(
            workbench.surface_command("/export", &data),
            VerbOutcome::Agent
        );
        assert_eq!(
            workbench.surface_command("/model", &data),
            VerbOutcome::Agent
        );
    }

    /// `/help` used to be a no-op arm in the app: the palette advertised it and
    /// selecting it changed nothing at all. It opens the same box `?` does.
    #[test]
    fn help_opens_the_key_table() {
        let data = demo::chat();
        let (mut workbench, rows) = frame(&data, 120, 38);
        // The queue gave up `ctrl+q`; the settings door took it.
        assert!(!plain(&rows).contains("排队"));
        assert_eq!(
            workbench.keys.action("ctrl+q"),
            Some(preferences::Action::Preferences)
        );
        assert_eq!(
            workbench.surface_command("/help", &data),
            VerbOutcome::Done { notice: None }
        );
        assert_eq!(workbench.overlay, Some(Overlay::Help));
        let typed = plain(&workbench.render(&data, 120, 38));
        assert!(
            typed.contains("按键与快捷键"),
            "the key table is on screen: {typed}"
        );
        // …and it is the same box, row for row, as the one `?` opens.
        let (mut key, _rows) = frame(&data, 120, 38);
        key.handle(WbEvent::Key("?".into()), &data);
        assert_eq!(key.overlay, Some(Overlay::Help));
        assert_eq!(plain(&key.render(&data, 120, 38)), typed);
    }

    /// What `enter` does is decided by the link, not by the surface: an address
    /// goes to the browser, another conversation is opened, a file is handed to
    /// the preview box (a picture as a picture).
    #[test]
    fn enter_opens_the_link_under_the_cursor() {
        let file = format!("{}/src/main.rs", env!("CARGO_MANIFEST_DIR"));
        let mut data = demo::chat();
        data.messages = vec![format!(
            "{} {} {}",
            md_link("https://example.com/a", "the site"),
            md_link("futureos://session/s-2", "that chat"),
            md_link(&file, "the source"),
        )]
        .into();
        let (mut workbench, _rows) = frame(&data, 150, 38);
        let enter =
            |workbench: &mut Workbench| workbench.handle(WbEvent::Key("enter".into()), &data);
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(
            enter(&mut workbench),
            vec![WbAction::OpenUrl("https://example.com/a".into())]
        );
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(
            enter(&mut workbench),
            vec![WbAction::SwitchSession("s-2".into())]
        );
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(enter(&mut workbench), vec![WbAction::PreviewChatFile(file)]);
        // `esc` puts the cursor back in the draft, so `enter` is a submission
        // again rather than the link the reader has finished with.
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.chat_index, None);
    }

    /// A click names its own link and opens it: the pointer has already said
    /// which one it means, so asking for `enter` as well would be asking twice.
    #[test]
    fn a_click_on_a_link_opens_it() {
        let mut data = demo::chat();
        data.messages = vec![format!(
            "{} {}",
            md_link("https://example.com/a", "the site"),
            md_link("futureos://session/s-2", "that chat"),
        )]
        .into();
        let mut workbench = workbench();
        assert_eq!(
            click_region(&mut workbench, &data, 150, 38, "chat.link.1"),
            vec![WbAction::SwitchSession("s-2".into())]
        );
        assert_eq!(workbench.chat_index, Some(1));
        // Every painted link answers a click, not just the one the cursor is
        // on: the first one has its own region.
        assert_eq!(
            click_region(&mut workbench, &data, 150, 38, "chat.link.0"),
            vec![WbAction::OpenUrl("https://example.com/a".into())]
        );
    }

    /// A press lands on the row a frame painted, and a message can arrive and
    /// reflow the transcript between that paint and the press: the link the
    /// click names is then not one of the stops any more. That is a repaint —
    /// the pointer named something that has gone — and the cursor is left
    /// naming nothing rather than holding an index into a list that moved.
    #[test]
    fn a_click_that_names_a_link_the_frame_no_longer_holds_is_a_repaint() {
        let mut data = demo::chat();
        data.messages = vec![format!(
            "{} {}",
            md_link("https://example.com/a", "the site"),
            md_link("https://example.com/b", "the other"),
        )]
        .into();
        let mut workbench = workbench();
        workbench.render(&data, 150, 38);
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| *id == "chat.link.1")
            .cloned()
            .expect("the second link is painted");
        // The transcript reflows before the press is handled: one link where the
        // frame drew two, in the same row — a streaming reply rewriting the row
        // it is on, which is why the spans are keyed by `revision` and not by
        // the row count.
        data.messages = vec![md_link("https://example.com/a", "the site")].into();
        data.revision += 1;
        assert_eq!(
            workbench.handle(
                WbEvent::Mouse(mouse::MouseEvent {
                    kind: mouse::MouseKind::Press,
                    x: rect.x,
                    y: rect.y,
                    shift: false,
                    alt: false,
                    ctrl: false,
                }),
                &data
            ),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.chat_index, None, "the cursor names nothing");
        assert!(!workbench.stop_reveal, "and nothing was chased into view");
    }

    /// `tab` reaches the transcript's own rows — a folded process, a burst, a
    /// call, a reasoning marker — and `enter` opens the one under the cursor,
    /// with the walk in reading order across both kinds of stop.
    #[test]
    fn tab_walks_fold_rows_and_enter_opens_them() {
        let mut data = demo::chat();
        data.messages = vec![
            format!("a link: {}", md_link("https://example.com/a", "the site")),
            "▸ 2 tool calls · 1 thought".to_string(),
            "the answer".to_string(),
        ]
        .into();
        data.row_stops = vec![crate::components::chat_area::RowStop {
            row: 1,
            start: 1,
            end: 26,
            action: crate::components::chat_area::RowAction::Process { msg: 3 },
            expanded: false,
        }];
        let mut workbench = workbench();
        // The link sits above the row, so the walk visits it first…
        assert_eq!(
            workbench.handle(WbEvent::Key("tab".into()), &data),
            vec![WbAction::Redraw]
        );
        // …and the row is the next press after it.
        assert_eq!(
            workbench.handle(WbEvent::Key("tab".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::ToggleChatRow(1)]
        );
        // `esc` gives the key back to the draft.
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.chat_index, None);
    }

    /// The controls under a message are pressable — by pointer and by keyboard —
    /// and each chip on the row answers its own verb.
    ///
    /// A message's row carries two of them, so the two regions must not share a
    /// hit id: the map stores one id per rectangle, and a shared one would make
    /// a click on `[分支]` run `[复制]` because the copy chip is the row's first
    /// stop.
    #[test]
    fn the_message_control_presses_its_own_verb() {
        let mut chat = rendered_chat(1);
        // The band's text width, which is what the transcript was wrapped at:
        // the rail hidden is the 120-column frame `chat_data` renders for.
        chat.set_viewport_height(30);
        let data = chat_data(&mut chat, 1);
        let controls = chat.control_rows();
        assert_eq!(
            controls.len(),
            1,
            "the reply's row, and only it: {controls:?}"
        );
        let reply_row = controls[0];

        let mut workbench = workbench();
        workbench.sidebar_visible = false;
        workbench.render(&data, 120, 38);
        assert_eq!(
            click_region(
                &mut workbench,
                &data,
                120,
                38,
                &format!("chat.button.{reply_row}.copy")
            ),
            vec![WbAction::CopyMessage(reply_row)]
        );

        // The keyboard walks the same stops: the reply's folded process is the
        // first one here (a row that opens something, so not pressed), then its
        // chip.
        let mut keys = super::tests::workbench();
        keys.sidebar_visible = false;
        keys.render(&data, 120, 38);
        let enter =
            |workbench: &mut Workbench| workbench.handle(WbEvent::Key("enter".into()), &data);
        keys.handle(WbEvent::Key("tab".into()), &data);
        keys.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(enter(&mut keys), vec![WbAction::CopyMessage(reply_row)]);
    }

    /// A click on a transcript row opens it, the same as `enter` on the cursor —
    /// and it leaves the cursor on the row the pointer named.
    #[test]
    fn a_click_on_a_fold_row_opens_it() {
        let mut data = demo::chat();
        data.messages = vec!["▸ 2 tool calls".to_string(), "the answer".to_string()].into();
        data.row_stops = vec![crate::components::chat_area::RowStop {
            row: 0,
            start: 1,
            end: 15,
            action: crate::components::chat_area::RowAction::Process { msg: 1 },
            expanded: false,
        }];
        let mut workbench = workbench();
        assert_eq!(
            click_region(&mut workbench, &data, 150, 38, "chat.row.0"),
            vec![WbAction::ToggleChatRow(0)]
        );
        assert_eq!(workbench.chat_index, Some(0));
    }

    /// A click can name a row or a control the transcript no longer offers. The
    /// hit map comes from the frame on screen, and the data between two events
    /// can move under it — a message that arrived, a stop that folded away. The
    /// press names something nothing can open, and the answer is still a
    /// repaint: the box the reader pressed is not the draft's to swallow.
    #[test]
    fn a_click_on_a_row_or_chip_that_is_not_there_still_repaints() {
        use crate::components::chat_area::{RowAction, RowStop};
        let mut painted = demo::chat();
        painted.messages = vec!["▸ 2 tool calls".to_string(), "the answer".to_string()].into();
        painted.row_stops = vec![
            RowStop {
                row: 0,
                start: 1,
                end: 15,
                action: RowAction::Process { msg: 1 },
                expanded: false,
            },
            RowStop {
                row: 1,
                start: 1,
                end: 5,
                action: RowAction::Copy { msg: 1 },
                expanded: false,
            },
        ];

        // The frame the reader pressed: a folded row and a reply's copy chip.
        let mut workbench = workbench();
        workbench.render(&painted, 150, 38);
        let cell = |workbench: &Workbench, id: &str| {
            let (rect, _) = workbench
                .hits()
                .regions()
                .iter()
                .find(|(_, region)| region == id)
                .cloned()
                .unwrap_or_else(|| panic!("no region {id}"));
            mouse::MouseEvent {
                kind: mouse::MouseKind::Press,
                x: rect.x + 1,
                y: rect.y,
                shift: false,
                alt: false,
                ctrl: false,
            }
        };
        let row_cell = cell(&workbench, "chat.row.0");
        let chip_cell = cell(&workbench, "chat.button.1.copy");

        // …and the transcript as it stands when the press arrives: the fold was
        // resolved and the chip is gone, so neither id names anything.
        let mut now = painted.clone();
        now.row_stops.clear();

        assert_eq!(
            workbench.handle(WbEvent::Mouse(row_cell), &now),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.chat_index, None, "nothing to put the cursor on");
        assert!(!workbench.stop_reveal);

        assert_eq!(
            workbench.handle(WbEvent::Mouse(chip_cell), &now),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.chat_index, None);
        assert!(!workbench.stop_reveal);
    }

    /// A press on the draft takes the keys back to the composer from whatever
    /// field is selected, so the next key lands in the box the reader pressed.
    #[test]
    fn a_click_on_the_draft_takes_the_keys_to_the_composer() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.launch_field = LaunchField::Model;
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, "input"),
            vec![WbAction::FocusPane(PaneId::Input)]
        );
        assert_eq!(workbench.launch_field, LaunchField::Prompt);
    }

    /// Opening a row shows what it hid *under* it: the row the reader pressed
    /// and every row above it stay on the lines they were painted on, and only
    /// what is below them changes.
    ///
    /// The window is counted from the tail, so a toggle that changed the
    /// transcript's height used to slide every painted row by as much as it
    /// opened — and the frame then chased the pressed row back into view. A
    /// reader who pressed `▸ 61 tool calls · 30 thoughts` saw the page jump off
    /// the line instead of the work opening beneath it.
    #[test]
    fn opening_a_row_keeps_the_rows_on_screen_where_they_were() {
        use crate::components::chat_area::{ChatArea, ChatMessage, ChatRole, ToolStatus};
        let width = layout::chat_inner(120);
        let mut chat = ChatArea::new(width, None);
        for turn in 0..6 {
            chat.add_message(ChatMessage::new(
                format!("u{turn}"),
                ChatRole::User,
                &format!("question {turn}"),
            ));
            chat.add_message(ChatMessage::new(
                format!("a{turn}"),
                ChatRole::Assistant,
                &format!("answer {turn}\n\nmore of {turn}"),
            ));
        }
        chat.add_message(ChatMessage::new(
            "u-work".to_string(),
            ChatRole::User,
            "open this",
        ));
        chat.add_message(ChatMessage {
            id: "a-thought".to_string(),
            role: ChatRole::Assistant,
            thinking: Some("a thought".to_string()),
            content: String::new(),
            ..ChatMessage::new(String::new(), ChatRole::Assistant, "")
        });
        let mut call = ChatMessage::new("t1".to_string(), ChatRole::Tool, "output line\n");
        call.name = Some("shell".to_string());
        call.tool = Some("call-1".to_string());
        call.tool_args = Some(r#"{"command":"ls"}"#.to_string());
        call.tool_status = Some(ToolStatus::Complete);
        chat.add_message(call);
        chat.add_message(ChatMessage::new(
            "a-answer".to_string(),
            ChatRole::Assistant,
            "the answer",
        ));
        // The folded reply is a turn of its own, not the tail: the transcript
        // keeps growing after it, which is what makes "the reader's rows" a
        // place in the middle of the conversation rather than the newest line.
        for turn in 6..10 {
            chat.add_message(ChatMessage::new(
                format!("u{turn}"),
                ChatRole::User,
                &format!("question {turn}"),
            ));
            chat.add_message(ChatMessage::new(
                format!("a{turn}"),
                ChatRole::Assistant,
                &format!("answer {turn}"),
            ));
        }

        let mut data = demo::chat();
        data.session.id = "s-fold".to_string();
        data.revision = 3;
        data.messages = chat.render_all_shared(width);
        data.row_stops = chat.row_stops();

        // The fold sits ten rows above the bottom of a nineteen-row window:
        // scrolled up, so the reader is reading rather than following the tail.
        let (mut workbench, _rows) = frame(&data, 120, 20);
        let fold = data
            .row_stops
            .iter()
            .find(|stop| {
                matches!(
                    stop.action,
                    crate::components::chat_area::RowAction::Process { .. }
                )
            })
            .expect("the reply folds into a summary row")
            .row;
        workbench.set_chat_scroll(data.messages.len() - fold - 9);
        let before: Vec<String> = workbench
            .render(&data, 120, 20)
            .iter()
            .map(|row| crate::utils::strip_ansi_codes(row))
            .collect();
        let painted = before
            .iter()
            .position(|row| row.contains("tool call"))
            .unwrap_or_else(|| panic!("the summary row is on screen: {before:?}"));
        assert!(painted > 3, "the row has room above it: {before:?}");

        assert_eq!(
            click_region(&mut workbench, &data, 120, 20, &format!("chat.row.{fold}")),
            vec![WbAction::ToggleChatRow(fold)]
        );
        // What the driver does with that action: the transcript re-renders and
        // the next frame paints it.
        chat.toggle_row(fold).expect("the fold opens");
        data.revision += 1;
        data.messages = chat.render_all_shared(width);
        data.row_stops = chat.row_stops();
        let opened: Vec<String> = workbench
            .render(&data, 120, 20)
            .iter()
            .map(|row| crate::utils::strip_ansi_codes(row))
            .collect();
        let after = data.messages.len();
        assert!(
            after > before.len(),
            "the work really opened: {} rows before, {after} after",
            before.len()
        );

        // The pressed row is on its own line, and nothing above it moved.
        assert_eq!(
            opened.iter().position(|row| row.contains("tool call")),
            Some(painted),
            "the row the reader pressed stayed put: {opened:?}"
        );
        assert_eq!(
            opened[..painted],
            before[..painted],
            "every row above it is where it was"
        );
        // The work it hid is painted under it now, on lines the window already
        // had, and the rail is what those rows hang from.
        assert!(
            opened[painted + 1..]
                .iter()
                .any(|row| row.contains("a thought")
                    || row.contains("ls")
                    || row.trim_start().starts_with('│')),
            "the opened rows are below the pressed one: {opened:?}"
        );

        // Folding it away again holds the same place.
        assert_eq!(
            click_region(&mut workbench, &data, 120, 20, &format!("chat.row.{fold}")),
            vec![WbAction::ToggleChatRow(fold)]
        );
        chat.toggle_row(fold).expect("the header folds it away");
        data.revision += 1;
        data.messages = chat.render_all_shared(width);
        data.row_stops = chat.row_stops();
        let folded: Vec<String> = workbench
            .render(&data, 120, 20)
            .iter()
            .map(|row| crate::utils::strip_ansi_codes(row))
            .collect();
        assert_eq!(
            folded.iter().position(|row| row.contains("tool call")),
            Some(painted),
            "closing it puts the row back on the same line: {folded:?}"
        );
        assert_eq!(folded[..painted], before[..painted], "{folded:?}");
    }

    /// The cursor is painted: the row the reader tabbed to is in reverse video,
    /// and only that row.
    #[test]
    fn the_cursor_marks_the_link_it_is_on() {
        let mut data = demo::chat();
        data.messages = vec![
            format!(
                "{} and {}",
                md_link("https://example.com/a", "the first"),
                "prose"
            ),
            format!("then {}", md_link("https://example.com/b", "the second")),
        ]
        .into();
        let (mut workbench, _rows) = frame(&data, 150, 38);
        workbench.handle(WbEvent::Key("tab".into()), &data);
        workbench.handle(WbEvent::Key("tab".into()), &data);
        let rows = workbench.render(&data, 150, 38);
        let marked: Vec<&String> = rows.iter().filter(|row| row.contains("\x1b[7m")).collect();
        assert_eq!(marked.len(), 1, "one marked row: {rows:?}");
        assert!(
            plain(&[marked[0].clone()]).contains("the second"),
            "the marked row is the link the cursor walked to: {marked:?}"
        );
        // The reverse video covers the label and nothing else: an offset that
        // was one cell off would mark a space or half the word.
        let marked = marked[0];
        let from = marked.find("\x1b[7m").expect("a marked run");
        let to = marked.rfind("\x1b[27m").expect("the run is closed");
        let inside = crate::utils::strip_ansi_codes(&marked[from + 4..to]);
        assert_eq!(inside, "the second", "the marked cells are the label");
    }

    /// `tab` can walk to a link a page above the window; the transcript follows
    /// it, because a highlight nobody can see is not a cursor.
    #[test]
    fn the_transcript_scrolls_to_the_link_the_cursor_walked_to() {
        let mut data = demo::chat();
        let mut messages = vec![format!(
            "top {}",
            md_link("https://example.com/top", "the oldest link")
        )];
        messages.extend((0..80).map(|n| format!("line {n}")));
        data.messages = messages.into();
        let (mut workbench, rows) = frame(&data, 120, 30);
        let above = plain(&rows);
        assert!(
            !above.contains("the oldest link"),
            "the link starts above the window: {above}"
        );
        workbench.handle(WbEvent::Key("tab".into()), &data);
        let rows = workbench.render(&data, 60, 24);
        let followed = plain(&rows);
        assert!(
            followed.contains("the oldest link"),
            "the window followed the cursor: {followed}"
        );
    }
    /// Showing the rail puts its cursor on the conversation that is on screen: a
    /// cursor left at row 0 of a list the reader never looked at would answer
    /// `enter` with someone else's session.
    #[test]
    fn the_rail_key_shows_the_rail_on_the_conversation_on_screen() {
        let mut data = demo::chat();
        // Put the conversation on screen second in the list, so "row 0" and
        // "the current conversation" are different answers.
        data.sessions.swap(0, 1);
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.sidebar_visible = false;
        workbench.handle(WbEvent::Key("ctrl+d".into()), &data);
        assert!(workbench.sidebar_visible);
        let rows = panels::rows(PanelId::Recent, &data);
        let current = data
            .sessions
            .iter()
            .position(|session| session.current)
            .expect("the fixture marks one conversation current");
        assert_eq!(current, 1, "the fixture moved it off row 0");
        assert_eq!(workbench.sidebar_index, 1, "the cursor lands on the chat");
        assert_eq!(rows[workbench.sidebar_index].session(), Some(current));
    }

    /// `tab` belongs to the conversation, and to nothing else: it steps between
    /// the transcript's links and pictures and never moves the keys into the
    /// rail. A reader walking towards a link must not watch the caret jump into
    /// the sidebar instead — the rail has its own chord.
    #[test]
    fn tab_walks_the_conversations_links_and_never_the_rail() {
        let mut data = demo::chat();
        data.messages = vec![format!(
            "read {} then {}",
            md_link("https://a.example", "the first"),
            md_link("https://b.example", "the second"),
        )]
        .into();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let step = |workbench: &mut Workbench, data: &WorkbenchData| {
            workbench.handle(WbEvent::Key("tab".into()), data);
            workbench.chat_index
        };
        assert_eq!(step(&mut workbench, &data), Some(0));
        assert_eq!(step(&mut workbench, &data), Some(1));
        assert_eq!(step(&mut workbench, &data), Some(0), "the walk wraps");
        workbench.handle(WbEvent::Key("shift+tab".into()), &data);
        assert_eq!(workbench.chat_index, Some(1), "shift+tab walks back");
        assert!(workbench.sidebar_visible);
        // Typing takes the cursor back to the draft: the highlight cannot
        // outlive the aim that put it there.
        workbench.handle(WbEvent::Key("x".into()), &data);
        assert_eq!(workbench.chat_index, None);
    }

    /// Deleting a conversation asks before it acts: `/delete` (or the rail's
    /// `delete`) opens a box naming the conversation on screen and removes
    /// nothing until `enter` — that is the whole guard around the one destructive
    /// verb on the surface. It has no chord: `ctrl+d` belongs to the rail.
    #[test]
    fn the_delete_command_names_the_conversation_before_it_deletes() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            workbench.surface_command("/delete", &data),
            VerbOutcome::Done { notice: None }
        );
        assert_eq!(workbench.overlay, Some(Overlay::DeleteSession));
        assert_eq!(
            workbench
                .delete_target
                .as_ref()
                .map(|target| target.id.as_str()),
            Some("s1"),
            "the conversation on screen is the one the box names"
        );
        // The box says what would go and where it lives, so `enter` is an
        // informed answer rather than a blind one.
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("修复 parser 的 off-by-one"), "{text}");
        assert!(text.contains("future-os"), "{text}");
        assert!(text.contains("删除会话"), "{text}");
        // `esc` keeps it, and produces no delete.
        assert_eq!(
            workbench.handle(WbEvent::Key("escape".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay, None);
        assert!(workbench.delete_target.is_none());
        // Opened again, `enter` is the delete.
        workbench.surface_command("/delete", &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::DeleteSession("s1".into())]
        );
        assert_eq!(workbench.overlay, None);
    }
    /// `/delete` names the row the rail's cursor stands on — moved by
    /// `shift+↑`/`shift+↓` — rather than the conversation on screen, and a
    /// hidden rail falls back to the one on screen. `delete` itself is the
    /// draft's forward-delete again: the rail answers chords, not letters.
    #[test]
    fn delete_names_the_rail_cursor_row_not_the_one_on_screen() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.sidebar_visible = true;
        // One step down the rail's list, which switches the conversation with
        // it (`s2`); `delete` keeps its draft meaning while a draft exists.
        workbench.handle(WbEvent::Key("shift+down".into()), &data);
        workbench.handle(WbEvent::Key("delete".into()), &data);
        assert_eq!(workbench.overlay, None);
        // `/delete` names the conversation the rail's cursor stands on.
        workbench.sidebar_visible = true;
        workbench.step_session(1, &data);
        assert_eq!(
            workbench
                .panel_rows(&data)
                .get(workbench.sidebar_index)
                .and_then(|row| row.session()),
            Some(1),
            "the cursor moved to the second row"
        );
        workbench.surface_command("/delete", &data);
        assert_eq!(
            workbench
                .delete_target
                .as_ref()
                .map(|target| target.id.as_str()),
            Some("s2"),
            "the rail's row is the one the box names"
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::DeleteSession("s2".into())]
        );

        // With the rail hidden there is no row to name: the conversation on
        // screen is the target.
        let (mut hidden, _rows) = frame(&data, 120, 38);
        hidden.sidebar_visible = false;
        hidden.surface_command("/delete", &data);
        assert_eq!(
            hidden
                .delete_target
                .as_ref()
                .map(|target| target.id.clone()),
            Some("s1".to_string())
        );
    }

    /// `/delete` opens the same box rather than deleting on the palette's
    /// `enter`: a palette entry is a door to a verb, not a shortcut past its
    /// confirmation.
    #[test]
    fn the_delete_verb_asks_the_same_question_as_the_chord() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            workbench.surface_command("/delete", &data),
            VerbOutcome::Done { notice: None }
        );
        assert_eq!(workbench.overlay, Some(Overlay::DeleteSession));
        assert_eq!(
            workbench
                .delete_target
                .as_ref()
                .map(|target| target.id.as_str()),
            Some("s1")
        );
    }

    /// With no conversation on screen and nothing under the cursor the verb says
    /// so, instead of opening a box that names nothing.
    #[test]
    fn the_delete_command_without_a_conversation_is_a_notice() {
        let mut data = demo::chat();
        data.sessions.clear();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let outcome = workbench.surface_command("/delete", &data);
        assert!(
            matches!(&outcome, VerbOutcome::Done { notice: Some(text) } if text.contains("没有可删除")),
            "{outcome:?}"
        );
        assert_eq!(workbench.overlay, None);
    }
    /// The conversation one row away from the cursor, without moving it: what
    /// the driver warms so the *next* step finds its page already materialized.
    /// It walks the same rows `step_session` does, so a heading is not a
    /// neighbour and the ends of the list have none.
    #[test]
    fn the_conversation_beside_the_cursor_is_the_one_a_step_would_reach() {
        let data = demo::workspaces();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // Recent: every row is a conversation.
        workbench.panel = PanelId::Recent;
        let rows = workbench.panel_rows(&data);
        let first = rows
            .iter()
            .position(|row| row.session().is_some())
            .expect("the recent list is conversations");
        workbench.sidebar_index = first;
        let beside = workbench.session_beside(&data, 1);
        let landed = workbench.step_session(1, &data);
        let switched = switched_to(&landed);
        assert_eq!(beside, switched, "the same row a step would open");
        assert_eq!(
            workbench.sidebar_index,
            first + 1,
            "and asking did not move the cursor"
        );
        // The end of the list has nothing beside it.
        workbench.sidebar_index = rows.len().saturating_sub(1);
        assert_eq!(workbench.session_beside(&data, 1), None, "past the end");
        workbench.sidebar_index = first;
        assert_eq!(
            workbench.session_beside(&data, -1),
            None,
            "before the first"
        );

        // Workspaces: a heading is a stop, not a neighbour.
        workbench.panel = PanelId::Workspaces;
        let rows = workbench.panel_rows(&data);
        let heading = rows
            .iter()
            .position(|row| matches!(row, panels::Row::Workspace(_)))
            .expect("the panel heads its first workspace");
        workbench.sidebar_index = heading + 1;
        assert_eq!(
            workbench.session_beside(&data, -1),
            None,
            "the row above it is a heading, and a heading is not a conversation"
        );
    }

    /// `shift+↑`/`shift+↓` walk the rail's rows: a step that lands on a
    /// conversation switches it (the chat follows the cursor), and a step that
    /// lands on a workspace heading stops there so an empty draft can give
    /// `enter` to it and fold the group.
    #[test]
    fn the_shift_arrows_walk_the_rail_and_enter_opens_it() {
        let data = demo::workspaces();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.panel = PanelId::Workspaces;
        // A conversation, with its workspace heading above it: one step up is
        // the heading, one step down is back on the conversation.
        let rows = workbench.panel_rows(&data);
        let heading = rows
            .iter()
            .position(|row| matches!(row, panels::Row::Workspace(_)))
            .expect("the panel heads its first workspace");
        let conversation = (heading + 1..rows.len())
            .find(|index| rows[*index].session().is_some())
            .expect("a heading is followed by its conversations");
        workbench.sidebar_index = conversation;

        // Down from a conversation: the next group's heading. This rail holds
        // one conversation per workspace, so the step stops on a heading and
        // switches nothing — the step onto a *conversation* is
        // `the_conversation_beside_the_cursor_is_the_one_a_step_would_reach`,
        // whose rail is all conversations.
        let actions = workbench.step_session(1, &data);
        let landed = workbench.sidebar_index;
        assert_eq!(
            actions,
            vec![WbAction::Redraw],
            "a step onto a heading moves the cursor and switches nothing"
        );
        assert_eq!(landed, conversation + 1, "the row below the conversation");
        assert!(
            workbench.panel_rows(&data)[landed].session().is_none(),
            "the row below it is the next group's heading: {:?}",
            workbench.panel_rows(&data)[landed]
        );
        // Up, then up again: the second step lands on a heading, and nothing
        // switches — a reader walking the tree asked to look, not to leave.
        workbench.sidebar_index = conversation;
        let landing = workbench.step_session(-1, &data);
        assert!(
            !landing
                .iter()
                .any(|action| matches!(action, WbAction::SwitchSession(_))),
            "a heading is a stop, not a switch: {landing:?}"
        );
        assert_eq!(workbench.sidebar_index, heading, "the heading above it");
        let group = heading_of(&workbench.panel_rows(&data)[heading], &data)
            .expect("the row above a conversation heads its workspace");
        // An empty draft gives `enter` to that row, and it folds.
        let folded_rows = workbench.panel_rows(&data).len();
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(
            workbench.rail.contains(&group),
            "enter on a workspace heading folds it: {actions:?}"
        );
        assert!(
            workbench.panel_rows(&data).len() < folded_rows,
            "the folded group's conversations leave the list"
        );
        // The cursor stays on the heading, so `enter` again opens it: the fold
        // is a toggle, not a one-way door.
        assert_eq!(workbench.sidebar_index, heading);
        workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(workbench.rail.is_empty(), "enter opens it again");
    }
    /// A fold is a preference of this rail, so the key that makes one hands the
    /// action list the save with it — and the paths it writes are the group's
    /// identity, not its name.
    #[test]
    fn folding_a_workspace_asks_for_the_fold_to_be_saved() {
        let data = demo::workspaces();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.panel = PanelId::Workspaces;
        // The first heading the tab draws — the pinned block leads it, and a
        // pin's group is not even headed.
        let at = workbench
            .panel_rows(&data)
            .iter()
            .position(|row| matches!(row, panels::Row::Workspace(_)))
            .expect("the tab lists workspaces");
        workbench.sidebar_index = at;
        let heading = heading_of(&workbench.panel_rows(&data)[workbench.sidebar_index], &data)
            .expect("the cursor is on a workspace heading");
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(
            actions.contains(&WbAction::SetPreferences),
            "the fold has to reach the settings file: {actions:?}"
        );
        assert_eq!(workbench.folded_workspaces(), vec![heading]);
        // Opening it again is a save too: the file has to lose the path.
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(actions.contains(&WbAction::SetPreferences), "{actions:?}");
        assert!(workbench.folded_workspaces().is_empty());
    }

    /// Folds restored from the settings file are in force on the first frame,
    /// before anything is pressed: a rail the reader organised comes back
    /// organised.
    #[test]
    fn restored_folds_hide_their_conversations_from_the_first_frame() {
        let data = demo::workspaces();
        let open = panels::rows(PanelId::Workspaces, &data).len();
        let mut workbench = workbench();
        workbench.panel = PanelId::Workspaces;
        // A group with something left to fold: the pinned block leads the tab,
        // and a pin's own workspace has no heading at all.
        let folded = data
            .workspaces
            .iter()
            .find(|group| {
                group
                    .session_ids
                    .iter()
                    .any(|id| data.sessions.iter().any(|row| &row.id == id && !row.pinned))
            })
            .cloned()
            .expect("a workspace with an unpinned conversation");
        let inside = folded
            .session_ids
            .iter()
            .find(|id| {
                data.sessions
                    .iter()
                    .any(|row| &row.id == *id && !row.pinned)
            })
            .cloned()
            .expect("the conversation is in the list");
        let at = data
            .sessions
            .iter()
            .position(|row| row.id == inside)
            .expect("the conversation is in the list");
        workbench.set_folded_workspaces([folded.path.clone()]);
        let rows = workbench.panel_rows(&data);
        assert!(rows.len() < open, "{rows:?}");
        assert!(
            !rows.iter().any(|row| row.session() == Some(at)),
            "the workspace's conversation is folded away: {rows:?}"
        );
    }
    /// The arrows are the transcript's and the caret's, never the rail's: `↑`/`↓`
    /// scroll the conversation, `←`/`→` move the draft caret, and no arrow
    /// switches a tab — the tabs are `shift+←/→` and `ctrl+1`/`ctrl+2`.
    #[test]
    fn the_plain_arrows_never_walk_the_rail_tabs() {
        let data = scrollable_chat(80);
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.sidebar_visible = true;
        assert_eq!(workbench.panel, PanelId::Recent);

        for key in ["right", "left", "up", "down"] {
            let actions = workbench.handle(WbEvent::Key(key.into()), &data);
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, WbAction::SwitchPanel(_))),
                "{key} switched the tab: {actions:?}"
            );
            assert_eq!(workbench.panel, PanelId::Recent, "{key}");
        }
        // `←`/`→` are the caret's…
        let actions = workbench.handle(WbEvent::Key("right".into()), &data);
        assert!(
            matches!(actions.as_slice(), [WbAction::EditEditor(_)]),
            "{actions:?}"
        );
        // …and `↑`/`↓` the conversation's: they scroll, they never reach the
        // editor and never move the rail's cursor.
        let cursor = workbench.sidebar_index;
        for key in ["up", "down"] {
            let actions = workbench.handle(WbEvent::Key(key.into()), &data);
            assert!(
                actions
                    .iter()
                    .any(|action| matches!(action, WbAction::Scroll(_))),
                "{key} scrolled the conversation: {actions:?}"
            );
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, WbAction::EditEditor(_))),
                "{key} moved a caret: {actions:?}"
            );
        }
        assert_eq!(workbench.sidebar_index, cursor, "the rail's cursor stayed");
    }
    /// The shift arrows walk the rail's tabs: they work from anywhere (a hidden
    /// rail is shown), they wrap, and `ctrl+1`/`ctrl+2` name the two tabs
    /// directly. 文件 is not one of them — it is its own session-scoped panel.
    #[test]
    fn shift_left_and_right_walk_the_two_tabs() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let previous = workbench
            .keys
            .key(preferences::Action::PanelPrev)
            .to_string();
        let next = workbench
            .keys
            .key(preferences::Action::PanelNext)
            .to_string();
        assert_eq!(
            (previous.as_str(), next.as_str()),
            ("shift+left", "shift+right")
        );

        // From a rail the reader has hidden: the verb names a tab, so showing
        // the rail is the whole request.
        workbench.sidebar_visible = false;
        assert_eq!(
            workbench.handle(WbEvent::Key(next.clone()), &data),
            vec![WbAction::SwitchPanel(PanelId::Workspaces)]
        );
        assert_eq!(workbench.panel, PanelId::Workspaces);
        assert!(workbench.sidebar_visible);

        // 最近 → 工作区 → 最近, and back round. Stepping past the last tab wraps
        // rather than opening a box.
        assert_eq!(
            workbench.handle(WbEvent::Key(next.clone()), &data),
            vec![WbAction::SwitchPanel(PanelId::Recent)]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key(previous), &data),
            vec![WbAction::SwitchPanel(PanelId::Workspaces)]
        );

        // The number chords name a tab outright, in either direction.
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+1".into()), &data),
            vec![WbAction::SwitchPanel(PanelId::Recent)]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+2".into()), &data),
            vec![WbAction::SwitchPanel(PanelId::Workspaces)]
        );
    }

    /// The previous/next keys switch the conversation *and* leave the cursor on
    /// it, so the chat and the rail never name different conversations.
    #[test]
    fn the_session_keys_walk_the_rail_and_switch() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let next = workbench
            .keys
            .key(preferences::Action::NextSession)
            .to_string();
        let previous = workbench
            .keys
            .key(preferences::Action::PrevSession)
            .to_string();
        // The key asks the driver for a *step*: the surface has the rail, the
        // app has the session list, and the step is resolved against both
        // (`run::event_loop` collapses a held key's repeats into one).
        assert_eq!(
            workbench.handle(WbEvent::Key(next.clone()), &data),
            vec![WbAction::SessionStep(1)]
        );
        assert_eq!(
            workbench.step_session(1, &data),
            vec![WbAction::SwitchSession(data.sessions[1].id.clone())]
        );
        assert_eq!(workbench.sidebar_index, 1);
        // …and back, from the conversation it just named.
        assert_eq!(
            workbench.handle(WbEvent::Key(previous.clone()), &data),
            vec![WbAction::SessionStep(-1)]
        );
        assert_eq!(
            workbench.step_session(-1, &data),
            vec![WbAction::SwitchSession(data.sessions[0].id.clone())]
        );
        assert_eq!(workbench.sidebar_index, 0);
        // At either end the rail stops: the key still asks for a step, and the
        // step finds nowhere to go, so no conversation is switched.
        assert_eq!(
            workbench.handle(WbEvent::Key(previous), &data),
            vec![WbAction::SessionStep(-1)]
        );
        assert!(workbench.step_session(-1, &data).is_empty());
    }

    /// A held `shift+↓` is one switch: the driver accumulates the burst's steps
    /// and asks the surface to walk them in one go.
    #[test]
    fn a_burst_of_session_steps_is_one_switch() {
        let mut data = demo::chat();
        data.sessions.truncate(4);
        data.chats.clear();
        data.workspaces.clear();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        for _ in 0..3 {
            let actions = workbench.handle(WbEvent::Key("shift+down".into()), &data);
            assert_eq!(actions, vec![WbAction::SessionStep(1)]);
        }
        assert_eq!(
            workbench.step_session(3, &data),
            vec![WbAction::SwitchSession(data.sessions[3].id.clone())],
            "the net step lands on the fourth conversation, in one switch"
        );
        assert_eq!(workbench.sidebar_index, 3);
        // Past the end the steps find nowhere to go: no switch, and no wrap
        // around to the first conversation.
        assert!(workbench.step_session(5, &data).is_empty());
        assert_eq!(workbench.sidebar_index, 3);
        // A burst that stepped and came back nets zero: the driver still asks,
        // and the answer is that nothing moved and nothing switched.
        assert!(workbench.step_session(0, &data).is_empty());
        assert_eq!(workbench.sidebar_index, 3);
    }
    /// `/pin` pins the conversation under the rail's cursor — the rail's cursor,
    /// so `shift+↑/↓` picks which one — and `p` stays a letter in the draft.
    ///
    /// A pin names one conversation, not the directory it ran in: the old verb
    /// pinned the *workspace*, which took every conversation in that directory
    /// with it.
    #[test]
    fn the_pin_command_pins_the_cursor_conversation_and_p_stays_a_letter() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // Not a chord: a letter in the draft, as always.
        let typed = workbench.handle(WbEvent::Key("p".into()), &data);
        assert!(
            matches!(typed.as_slice(), [WbAction::EditEditor(_)]),
            "{typed:?}"
        );

        workbench.sidebar_visible = true;
        workbench.sidebar_index = 0;
        let first = data.sessions[0].id.clone();
        assert!(!data.sessions[0].pinned, "the fixture pins nothing");
        // Typed in the draft: the command clears the line and hands the app the
        // pin of the row the cursor is on.
        let mut typed = data.clone();
        typed.input.text = "/pin".into();
        typed.input.cursor = 4;
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &typed),
            vec![
                WbAction::EditInput {
                    text: String::new(),
                    cursor: 0,
                },
                WbAction::SetSessionPinned {
                    id: first.clone(),
                    pinned: true,
                },
            ]
        );

        // Words after the verb are the reader's prompt, not a pin: a line that
        // follows `/pin` with a sentence is a sentence about what to pin, and
        // claiming the verb there answered the rail and dropped everything after
        // it — which is how a draft meant for the agent ended up toggling a pin.
        let mut words = data.clone();
        words.input.text = "/pin explain this".into();
        words.input.cursor = words.input.text.len();
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &words),
            vec![WbAction::Submit("/pin explain this".into())]
        );

        // The same verb on a pinned row is the unpin: the action carries the
        // row's own state rather than a fixed `true`.
        let mut pinned = data.clone();
        pinned.sessions[0].pinned = true;
        let mut unpin = pinned.clone();
        unpin.input.text = "/pin".into();
        unpin.input.cursor = 4;
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &unpin),
            vec![
                WbAction::EditInput {
                    text: String::new(),
                    cursor: 0,
                },
                WbAction::SetSessionPinned {
                    id: first,
                    pinned: false,
                },
            ]
        );

        // The palette's row names the verb too, and it is answered by the same
        // function, so a palette commit reaches the driver's arm.
        assert!(COMMANDS.iter().any(|(command, _)| *command == "/pin"));

        // Nothing to pin on the launchpad: the conversation the verb is about
        // is the one the first message creates, and it does not exist yet — the
        // rail's cursor there is on some old conversation, so answering the pin
        // would have looked like it pinned the new session.
        let home = demo::launchpad();
        assert!(home.on_launchpad());
        let (mut workbench, _rows) = frame(&home, 120, 38);
        workbench.sidebar_visible = true;
        workbench.sidebar_index = 0;
        let mut typed = home.clone();
        typed.input.text = "/pin".into();
        typed.input.cursor = 4;
        let actions = workbench.handle(WbEvent::Key("enter".into()), &typed);
        assert_eq!(
            actions,
            vec![
                WbAction::EditInput {
                    text: String::new(),
                    cursor: 0,
                },
                WbAction::Notice(t(workbench.lang, Key::NoticePinNewSession).to_string()),
            ],
            "the launchpad has no session to pin"
        );

        // A rail with no conversation under the cursor says so instead of
        // pinning something else.
        let mut empty = demo::chat();
        empty.sessions.clear();
        empty.workspaces.clear();
        empty.chats.clear();
        let (mut workbench, _rows) = frame(&empty, 120, 38);
        workbench.sidebar_visible = true;
        workbench.sidebar_index = 0;
        let mut typed = empty.clone();
        typed.input.text = "/pin".into();
        typed.input.cursor = 4;
        let actions = workbench.handle(WbEvent::Key("enter".into()), &typed);
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, WbAction::Notice(_))),
            "an empty rail says there is nothing to pin: {actions:?}"
        );
    }

    /// `/rename <新标题>` is the door to a conversation's own name: the line is
    /// claimed as the verb (so the name is not sent to the model as a prompt),
    /// and the bare verb is claimed too — the answer to it is the usage notice,
    /// which says what the missing half of the line looks like.
    #[test]
    fn the_rename_command_hands_the_new_title_to_the_app() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);

        // The words after the verb are the name, and they travel with it: the
        // adapter splits the line, so `修 parser` arrives as the argument.
        let mut typed = data.clone();
        typed.input.text = "/rename 修 parser".into();
        typed.input.cursor = typed.input.text.chars().count();
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &typed),
            vec![
                WbAction::EditInput {
                    text: String::new(),
                    cursor: 0,
                },
                WbAction::Command("/rename 修 parser".into()),
            ]
        );

        // A bare verb is still the verb, not a prompt: the adapter answers it
        // with the usage line rather than asking the agent to title the
        // conversation with nothing.
        let mut bare = data.clone();
        bare.input.text = "/rename".into();
        bare.input.cursor = 7;
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &bare),
            vec![
                WbAction::EditInput {
                    text: String::new(),
                    cursor: 0,
                },
                WbAction::Command("/rename".into()),
            ]
        );

        // The palette advertises it — a rename has no chord and no panel, so the
        // typed spelling is the only way in and the menu is where it is found.
        workbench.handle(WbEvent::Key("/".into()), &data);
        let listed: Vec<String> = workbench
            .palette_rows(&data)
            .into_iter()
            .filter(|row| !row.is_skill())
            .map(|row| row.command())
            .collect();
        assert!(listed.contains(&"/rename".to_string()), "{listed:?}");
    }

    #[test]
    fn the_sidebar_tabs_switch_the_panel_by_click() {
        let data = demo::chat();
        let (mut workbench, rows) = frame(&data, 120, 38);
        let text = plain(&rows);
        assert!(text.contains("最近"), "{text}");

        // The tab's own region is registered while drawing, so it cannot drift
        // from what is on screen.
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "sidebar.tab.recent")
            .cloned()
            .expect("the recent tab is a target");
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: rect.x + 1,
            y: rect.y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let actions = workbench.handle(WbEvent::Mouse(press), &data);
        assert_eq!(actions, vec![WbAction::SwitchPanel(PanelId::Recent)]);
        // The panel repaints with the sessions it now shows.
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("2m"), "a session's age: {text}");
        // …and a click back in the conversation hands the keys over again.
        let (chat, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "chat")
            .cloned()
            .expect("the conversation is a target");
        let back = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: chat.x + 2,
            y: chat.y + 2,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert_eq!(
            workbench.handle(WbEvent::Mouse(back), &data),
            vec![WbAction::FocusPane(PaneId::Chat)]
        );
    }

    /// Where the divider is painted, resolved from the hit map of the last frame
    /// — the same coordinate a click arrives in.
    fn divider_x(workbench: &Workbench) -> u16 {
        workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "divider")
            .map(|(rect, _)| rect.x)
            .expect("the divider is a target")
    }

    fn mouse_at(kind: mouse::MouseKind, x: u16) -> mouse::MouseEvent {
        mouse::MouseEvent {
            kind,
            x,
            y: 12,
            shift: false,
            alt: false,
            ctrl: false,
        }
    }

    /// The divider follows the pointer: a rightward drag *narrows* the rail (its
    /// seam sits on the frame's right edge), a leftward drag widens it.
    ///
    /// Asserted in **columns**, not widths, because columns are what the reader
    /// sees. The bug this pins — the first version *added* the pointer's
    /// movement instead of subtracting it — left a rightward drag with the seam
    /// six columns to the *left* of where it started: press col 84, drag to col
    /// 90, divider at col 78, rail 42.
    #[test]
    fn a_dragged_divider_lands_under_the_pointer() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let seam = divider_x(&workbench);
        // 120 columns, the default 36-wide rail: the seam is 0-based column 83,
        // i.e. the 84th column.
        assert_eq!((seam, workbench.sidebar_w), (83, 36));

        // The two questions the driver asks of a painted frame: how big it was
        // composed for, and what sits at a cell of it. Both are read from the
        // frame that is on screen, never from the one being built.
        assert_eq!(workbench.frame_size(), (120, 38));
        assert_eq!(
            workbench.hit_at(seam, 12),
            Some("divider"),
            "the cell the seam is painted on names no region"
        );

        // Rightward by 6: the rail gives up six columns, and the seam ends on
        // the pointer's own column (89).
        assert!(workbench
            .handle(
                WbEvent::Mouse(mouse_at(mouse::MouseKind::Press, seam)),
                &data
            )
            .is_empty());
        assert!(
            workbench.dragging(),
            "a press on the seam is a grab, and the driver reads this to tell the \
             pointer's own motion from a new press"
        );
        assert_eq!(
            workbench.handle(
                WbEvent::Mouse(mouse_at(mouse::MouseKind::Drag, seam + 6)),
                &data
            ),
            vec![WbAction::ResizeSidebar(30)]
        );
        workbench.handle(
            WbEvent::Mouse(mouse_at(mouse::MouseKind::Release, seam + 6)),
            &data,
        );
        assert!(
            !workbench.dragging(),
            "the grab outlived the release: the next press would continue it"
        );
        workbench.render(&data, 120, 38);
        assert_eq!(divider_x(&workbench), seam + 6);

        // Leftward from there: six columns back, seam back at 83, rail at 36.
        let seam = divider_x(&workbench);
        workbench.handle(
            WbEvent::Mouse(mouse_at(mouse::MouseKind::Press, seam)),
            &data,
        );
        assert_eq!(
            workbench.handle(
                WbEvent::Mouse(mouse_at(mouse::MouseKind::Drag, seam - 6)),
                &data
            ),
            vec![WbAction::ResizeSidebar(36)]
        );
        workbench.handle(
            WbEvent::Mouse(mouse_at(mouse::MouseKind::Release, seam - 6)),
            &data,
        );
        workbench.render(&data, 120, 38);
        assert_eq!(divider_x(&workbench), seam - 6);
    }

    /// A surface before its first frame answers "nothing here yet" to every
    /// question about a frame: no size, no hits, no grab. `Default` is that
    /// surface — the same one `new()` builds — because a driver that had to
    /// spell out a starting state would eventually spell out a different one.
    #[test]
    fn a_surface_before_its_first_frame_has_no_frame_to_read() {
        let default = Workbench::default();
        assert_eq!(default.frame_size(), (0, 0));
        assert_eq!(default.hit_at(0, 0), None);
        assert!(!default.dragging());
        assert_eq!(default.cursor(), None);
        assert!(
            default.hits().regions().is_empty(),
            "an unpainted surface already names regions"
        );
        assert_eq!(
            default.preferences(),
            Workbench::new().preferences(),
            "Default and new() disagree about how the surface starts"
        );
    }

    /// The launchpad's chips are a ring of five, and each step names the chip a
    /// click would hit and the verb that key runs — one table, so the two doors
    /// cannot drift apart.
    #[test]
    fn the_launch_fields_are_a_ring_of_named_chips() {
        let ring = [
            LaunchField::Prompt,
            LaunchField::Workspace,
            LaunchField::Model,
            LaunchField::Effort,
            LaunchField::Approval,
        ];
        for (index, field) in ring.iter().enumerate() {
            let next = ring[(index + 1) % ring.len()];
            let previous = ring[(index + ring.len() - 1) % ring.len()];
            assert_eq!(field.next(), next, "{field:?} skips the next chip");
            assert_eq!(
                previous.next(),
                *field,
                "the ring is not closed at {field:?}"
            );
            assert_eq!(field.previous(), previous, "{field:?} skips a chip back");
            assert_eq!(next.previous(), *field, "the ring is not evenly closed");
        }

        // The draft is not a chip; the four parameters are, and each one's verb
        // is its own id with the palette's `/` in front.
        assert_eq!(LaunchField::Prompt.chip_id(), None);
        assert_eq!(LaunchField::Prompt.command(), None);
        for field in [
            LaunchField::Workspace,
            LaunchField::Model,
            LaunchField::Effort,
            LaunchField::Approval,
        ] {
            let id = field.chip_id().expect("the parameter chips all have one");
            let verb = format!("/{id}");
            assert_eq!(field.command(), Some(verb.as_str()), "{field:?}");
        }
    }

    /// The refusal table: a stray chord on a surface that does not own it is
    /// answered with **nothing**, not with a redraw and not with a leaked key.
    ///
    /// Every overlay claims a set of keys and refuses the rest; written sixteen
    /// times by hand that is sixteen chances to leak one, so the rule is stated
    /// once as a table — each overlay against chords that nothing on the surface
    /// claims (function keys, which are reserved for the reader's own bindings,
    /// and a modifier combination the keymap has never heard of).
    #[test]
    fn every_overlay_refuses_the_keys_it_does_not_own() {
        let data = demo::chat();
        let stray = ["f5", "f12", "ctrl+alt+shift+f9", "ctrl+alt+f2"];
        let overlays = [
            Overlay::Help,
            Overlay::Palette,
            Overlay::PanelFull,
            Overlay::Picker(PickerKind::Model),
            Overlay::Picker(PickerKind::Thinking),
            Overlay::Queue,
            Overlay::Approval,
            Overlay::Diff,
            Overlay::Git,
            Overlay::Files,
            Overlay::Fork,
            Overlay::Worktree,
            Overlay::DeleteSession,
            Overlay::FilePreview,
            Overlay::Preferences,
            Overlay::Keybindings,
        ];
        for overlay in overlays {
            for key in stray {
                let (mut workbench, _rows) = frame(&data, 120, 38);
                workbench.overlay = Some(overlay);
                let actions = workbench.handle(WbEvent::Key(key.into()), &data);
                let answered = format!("{actions:?}");
                // A refusal is nothing to do, or at most a repaint: what must
                // never happen is a stray key reaching the conversation behind
                // the box as an edit, a submission or a command.
                assert!(
                    actions.is_empty() || actions == [WbAction::Redraw],
                    "{overlay:?} answered a stray {key} with {answered}"
                );
            }
        }
    }

    /// The three events that are not keys and not pointer reports are refused
    /// whole: a focus report is advisory (the notifier reads it and the surface
    /// does not), a tick only advances the spinner, and a mouse report on a
    /// surface that did not ask for mouse capture belongs to the terminal's own
    /// selection.
    #[test]
    fn focus_a_tick_and_an_unclaimed_mouse_report_ask_for_no_action() {
        let mut data = demo::chat();
        data.mouse_capture = false;
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert!(workbench.handle(WbEvent::Focus(true), &data).is_empty());
        assert!(workbench.handle(WbEvent::Focus(false), &data).is_empty());
        assert!(workbench.handle(WbEvent::Tick, &data).is_empty());
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: 2,
            y: 2,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert!(
            workbench.handle(WbEvent::Mouse(press), &data).is_empty(),
            "a surface without mouse capture answered a pointer report"
        );
    }

    /// Every row of the layout menu answers `enter`, and the four rows that open
    /// a menu of their own refuse a sideways press instead of pretending to be a
    /// two-state toggle.
    ///
    /// The rows are the surface's own table (`preferences::PREFERENCE_ROWS`), so
    /// walking it is what proves no row was left without a handler; the two
    /// kinds of row — a toggle and a menu — are what the sideways refusal
    /// separates, and it is the reason `left`/`right` on `Language` does nothing
    /// rather than flipping through twenty-two palettes one press at a time.
    #[test]
    fn every_preference_row_answers_enter_and_the_menus_refuse_a_sideways_press() {
        let data = demo::chat();
        let menus = [
            preferences::PreferenceRow::Language,
            preferences::PreferenceRow::Theme,
            preferences::PreferenceRow::Shortcuts,
            preferences::PreferenceRow::Reset,
        ];
        for row in preferences::PREFERENCE_ROWS {
            let (mut workbench, _rows) = frame(&data, 120, 38);
            workbench.overlay = Some(Overlay::Preferences);
            workbench.preferences_index = row.index();
            let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
            let answered = format!("{actions:?}");
            assert!(
                !actions.is_empty(),
                "{row:?} answered enter with nothing: {answered}"
            );

            if !menus.contains(&row) {
                continue;
            }
            for key in ["left", "right"] {
                let (mut workbench, _rows) = frame(&data, 120, 38);
                workbench.overlay = Some(Overlay::Preferences);
                workbench.preferences_index = row.index();
                let actions = workbench.handle(WbEvent::Key(key.into()), &data);
                let answered = format!("{actions:?}");
                assert!(
                    actions.is_empty(),
                    "{row:?} opens a menu and answered {key} with {answered}"
                );
            }
        }
    }

    /// Three boxes with nothing in them: a palette query that matches no row, a
    /// repository panel whose log came back empty, and a picker whose list is
    /// empty. Each answers the keys that would move a cursor or commit a row
    /// with nothing, and none of them runs a verb off a row that is not there.
    ///
    /// The other half of the refusal table: the first one is keyed on a chord
    /// nothing owns, this one on a **state** nothing can act in.
    #[test]
    fn a_box_with_no_rows_refuses_the_keys_that_would_move_it() {
        let data = demo::chat();

        // The palette: a query nothing matches, then the keys that act on a row.
        for key in ["enter", "tab", "down", "up"] {
            let (mut workbench, _rows) = frame(&data, 120, 38);
            workbench.overlay = Some(Overlay::Palette);
            workbench.palette_query = "zzzz-no-such-verb".into();
            workbench.palette_index = 0;
            let actions = workbench.handle(WbEvent::Key(key.into()), &data);
            let answered = format!("{actions:?}");
            assert!(
                !actions.iter().any(|action| matches!(
                    action,
                    WbAction::Command(_) | WbAction::EditInput { .. } | WbAction::Submit(_)
                )),
                "the empty palette answered {key} with {answered}"
            );
            assert_eq!(
                workbench.palette_index, 0,
                "a row that is not there moved the cursor"
            );
        }

        // The repository panel with an empty log: `home`/`end` have no row to
        // land on, so the cursor stays where the reader left it.
        for key in ["home", "end", "g", "G"] {
            let mut data = demo::chat();
            data.git = Some(crate::workbench::state::GitView {
                repo: "empty".into(),
                section: crate::workbench::state::GitSection::Commits,
                rows: Vec::new(),
                selected: 0,
                detail: Vec::new(),
                filter: None,
                more: false,
                cursor: String::new(),
                error: None,
            });
            let (mut workbench, _rows) = frame(&data, 120, 38);
            workbench.overlay = Some(Overlay::Git);
            workbench.workflow_index = 0;
            let actions = workbench.handle(WbEvent::Key(key.into()), &data);
            let answered = format!("{actions:?}");
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, WbAction::SelectGit(_))),
                "an empty log answered {key} with a selection: {answered}"
            );
            assert_eq!(workbench.workflow_index, 0, "an empty log moved the cursor");
        }

        // A picker whose list is empty: nothing to step onto, and `enter` has no
        // row to commit — it is the same gesture as `escape` there (the box
        // closes rather than committing a row that is not there).
        let mut empty = demo::chat();
        empty.sessions.clear();
        for press in [("down", true), ("up", true), ("enter", false)] {
            let (key, stays) = press;
            let mut workbench = workbench();
            workbench.open_picker(PickerKind::Sessions, &empty);
            let actions = workbench.handle(WbEvent::Key(key.into()), &empty);
            let answered = format!("{actions:?}");
            assert!(
                !actions.iter().any(|action| matches!(
                    action,
                    WbAction::SwitchSession(_) | WbAction::Command(_) | WbAction::SetKeybindings
                )),
                "an empty picker answered {key} with {answered}"
            );
            let stays_word = if stays { "kept open" } else { "closed" };
            assert_eq!(
                matches!(workbench.overlay, Some(Overlay::Picker(_))),
                stays,
                "an empty picker was {stays_word} on {key}: {answered}"
            );
        }
    }

    /// Navigation scrolls the box the reader is in and never leaves it: `up`,
    /// `down`, the page keys and the vim letters move a cursor or a scroll
    /// offset, and the overlay that owns them is still the overlay on screen.
    ///
    /// The table is every box that lists or scrolls — the surface has no single
    /// list of "the scrollable overlays", so stating it here is what keeps a new
    /// box from being added without one.
    #[test]
    fn navigation_scrolls_a_box_without_closing_it() {
        let data = demo::chat();
        let boxes = [
            Overlay::Help,
            Overlay::Palette,
            Overlay::Queue,
            Overlay::Approval,
            Overlay::Diff,
            Overlay::Git,
            Overlay::Files,
            Overlay::Fork,
            Overlay::Worktree,
            Overlay::DeleteSession,
            Overlay::FilePreview,
        ];
        for overlay in boxes {
            for key in ["up", "down", "k", "j", "pageup", "pagedown", "home", "end"] {
                let (mut workbench, _rows) = frame(&data, 120, 38);
                workbench.overlay = Some(overlay);
                workbench.overlay_scroll = 0;
                workbench.workflow_index = 0;
                let actions = workbench.handle(WbEvent::Key(key.into()), &data);
                let answered = format!("{actions:?}");
                assert_eq!(
                    workbench.overlay,
                    Some(overlay),
                    "{overlay:?} left the screen on {key}: {answered}"
                );
                assert!(
                    !actions.iter().any(|action| matches!(
                        action,
                        WbAction::Quit
                            | WbAction::Submit(_)
                            | WbAction::ApprovalDecision { .. }
                            | WbAction::Command(_)
                    )),
                    "{overlay:?} answered a navigation key {key} with {answered}"
                );
            }
        }
    }

    /// The shortcut editor's cursor is a bounded index plus a two-state flag, and
    /// the second table of this file is keyed on the **state** rather than on the
    /// key: every row starts from a given cursor and capture flag, presses one
    /// key, and states where the editor must end.
    ///
    /// The ends are what matter: `pageUp` on the first row and `pageDown` on the
    /// last are the presses that used to run the index off the list (an
    /// underflow is a panic in debug and a wrap in release), and a capture that
    /// is in flight must take `escape` back rather than scroll.
    #[test]
    fn the_shortcut_editor_clamps_and_its_capture_state_decides_the_key() {
        let data = demo::chat();
        let last = preferences::ACTIONS.len() - 1;
        struct Press {
            from: usize,
            capturing: bool,
            key: &'static str,
            to: usize,
            capturing_after: bool,
        }
        let presses = [
            // The ends: the page keys and the arrows both clamp.
            Press {
                from: 0,
                capturing: false,
                key: "pageUp",
                to: 0,
                capturing_after: false,
            },
            Press {
                from: 0,
                capturing: false,
                key: "up",
                to: 0,
                capturing_after: false,
            },
            Press {
                from: last,
                capturing: false,
                key: "pageDown",
                to: last,
                capturing_after: false,
            },
            Press {
                from: last,
                capturing: false,
                key: "down",
                to: last,
                capturing_after: false,
            },
            // …and the middle still moves.
            Press {
                from: 3,
                capturing: false,
                key: "down",
                to: 4,
                capturing_after: false,
            },
            // A capture in flight takes `escape` and nothing else.
            Press {
                from: 3,
                capturing: true,
                key: "escape",
                to: 3,
                capturing_after: false,
            },
        ];
        for press in presses {
            let (mut workbench, _rows) = frame(&data, 120, 38);
            workbench.overlay = Some(Overlay::Keybindings);
            workbench.keybinding_index = press.from;
            workbench.awaiting_keybinding = press.capturing;
            let actions = workbench.handle(WbEvent::Key(press.key.into()), &data);
            let answered = format!("{actions:?}");
            assert_eq!(
                workbench.keybinding_index, press.to,
                "{} from {} left the cursor at {}: {answered}",
                press.key, press.from, workbench.keybinding_index
            );
            assert_eq!(
                workbench.awaiting_keybinding, press.capturing_after,
                "{} from {} left the capture flag at {}: {answered}",
                press.key, press.from, workbench.awaiting_keybinding
            );
        }
    }

    /// The rail's walk stops at its ends and steps *over* a heading: a step off
    /// the first or the last conversation has nowhere to go and answers none,
    /// and a cursor standing on a heading still names the conversation beside it
    /// — which is what a prefetch asks before a step is taken.
    #[test]
    fn the_rail_walk_stops_at_its_ends_and_steps_over_a_heading() {
        let data = demo::workspaces();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.panel = PanelId::Workspaces;
        let rows = workbench.panel_rows(&data);
        let first = panels::first_session(&rows, 0).expect("a conversation in the rail");
        let last = (0..rows.len())
            .rev()
            .find(|index| rows[*index].selectable())
            .expect("a selectable row");

        // No direction is no walk.
        assert_eq!(workbench.session_beside(&data, 0), None);
        // The ends answer none, in both directions.
        workbench.sidebar_index = last;
        let total = rows.len();
        assert_eq!(
            workbench.session_beside(&data, 1),
            None,
            "a step past the last row named a conversation: {last} of {total}"
        );
        workbench.sidebar_index = first;
        assert_eq!(
            workbench.session_beside(&data, -1),
            None,
            "a step before the first conversation named one"
        );
        // A heading is not a stop, but the conversation beside it is what a
        // cursor parked on the heading steps onto.
        let heading = rows
            .iter()
            .position(|row| !row.selectable())
            .expect("the rail is a tree, so a heading is above its conversations");
        workbench.sidebar_index = heading;
        assert!(
            workbench.session_beside(&data, 1).is_some(),
            "a cursor on a heading found no conversation below it"
        );
    }

    /// Both ends clamp instead of running off: a rail is never under 30 columns
    /// or over 60, however far the pointer travels in one drag.
    #[test]
    fn the_drag_clamps_and_never_runs_off_the_frame() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let seam = divider_x(&workbench);
        workbench.handle(
            WbEvent::Mouse(mouse_at(mouse::MouseKind::Press, seam)),
            &data,
        );
        // Far right, then the last column: 30 is the floor, and once it is
        // reached a further drag is a no-op instead of a second report.
        assert_eq!(
            workbench.handle(WbEvent::Mouse(mouse_at(mouse::MouseKind::Drag, 200)), &data),
            vec![WbAction::ResizeSidebar(layout::SIDEBAR_MIN)]
        );
        assert!(workbench
            .handle(WbEvent::Mouse(mouse_at(mouse::MouseKind::Drag, 119)), &data)
            .is_empty());
        assert_eq!(workbench.sidebar_w, layout::SIDEBAR_MIN);
        // The floor holds however far past the frame the pointer goes, and a
        // drag back left still works from there (the delta is measured from the
        // press, not accumulated per report).
        assert!(workbench
            .handle(WbEvent::Mouse(mouse_at(mouse::MouseKind::Drag, 255)), &data)
            .is_empty());
        assert_eq!(workbench.sidebar_w, layout::SIDEBAR_MIN);
        // Far left: 48 is the ceiling, and the drag does not go past it.
        assert_eq!(
            workbench.handle(WbEvent::Mouse(mouse_at(mouse::MouseKind::Drag, 0)), &data),
            vec![WbAction::ResizeSidebar(layout::SIDEBAR_MAX)]
        );
        assert_eq!(workbench.sidebar_w, layout::SIDEBAR_MAX);
    }

    #[test]
    fn the_divider_drag_resizes_and_persists() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "divider")
            .cloned()
            .expect("the divider is a target");
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: rect.x,
            y: rect.y + 2,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert!(workbench.handle(WbEvent::Mouse(press), &data).is_empty());
        let drag = mouse::MouseEvent {
            kind: mouse::MouseKind::Drag,
            x: rect.x + 6,
            y: rect.y + 2,
            shift: false,
            alt: false,
            ctrl: false,
        };
        // Six columns to the right of the seam: six columns off the rail, and
        // the divider moves to the column the pointer is on.
        let actions = workbench.handle(WbEvent::Mouse(drag), &data);
        assert_eq!(actions, vec![WbAction::ResizeSidebar(30)]);
        let release = mouse::MouseEvent {
            kind: mouse::MouseKind::Release,
            x: rect.x + 6,
            y: rect.y + 2,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert_eq!(
            workbench.handle(WbEvent::Mouse(release), &data),
            vec![WbAction::PersistSidebar]
        );
        // The drag is over: another move changes nothing.
        assert!(workbench.handle(WbEvent::Mouse(drag), &data).is_empty());
    }

    /// `ctrl+e` is the composer's end of line: the shell's own meaning of the
    /// byte, and the one chord the map gave back (see `Action::default_key`).
    /// The reading level it used to toggle is `/reply-detail`, which has no
    /// chord — so nothing intercepts the key before the editor sees it.
    #[test]
    fn ctrl_e_moves_the_draft_caret_to_the_end() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            workbench.keys.action("ctrl+e"),
            None,
            "no global action claims the chord"
        );
        let mut data = data;
        data.input.editor.paste("one two");
        data.input.text = "one two".into();
        let actions = workbench.handle(WbEvent::Key("ctrl+a".into()), &data);
        let editor = edited(&actions).expect("ctrl+a is an edit");
        assert_eq!(editor.cursor(), 0, "ctrl+a is the line's start");
        data.input.editor = editor.as_ref().clone();
        let actions = workbench.handle(WbEvent::Key("ctrl+e".into()), &data);
        let editor = edited(&actions).expect("ctrl+e is an edit");
        assert_eq!(editor.cursor(), 7, "ctrl+e is the line's end");
    }

    #[test]
    fn typing_edits_the_draft_and_enter_submits_it() {
        let data = demo::launchpad();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        for key in ["h", "i"] {
            let actions = workbench.handle(WbEvent::Key(key.into()), &data);
            let editor = edited(&actions).expect("a letter is an edit");
            assert_eq!((editor.text(), editor.cursor()), (key, 1), "{key}");
        }
        // The app applies the edit; the next frame sees it. Emulate that.
        let mut data = data;
        data.input.text = "hi".into();
        data.input.cursor = 2;
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::Submit("hi".into())]
        );
        // An empty draft never submits; `enter` goes to the rail's row instead
        // (there is nothing to send, so the key is whatever the row is).
        let empty = demo::launchpad();
        assert!(!matches!(
            workbench
                .handle(WbEvent::Key("enter".into()), &empty)
                .as_slice(),
            [WbAction::Submit(_)]
        ));
    }
    /// Typing is the prompt's, and `enter` sends it — never the rail's cursor
    /// row. The one key the rail shares with the composer is `enter`, and an
    /// *empty* draft is what hands it to the rail (see `handle_key`): a draft
    /// with text in it always sends.
    #[test]
    fn a_draft_with_text_always_sends_instead_of_opening_a_rail_row() {
        let data = demo::launchpad();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.sidebar_visible = true;
        let actions = workbench.handle(WbEvent::Key("h".into()), &data);
        assert!(matches!(actions.as_slice(), [WbAction::EditEditor(_)]));
        let mut typed = data.clone();
        typed.input.text = "h".into();
        typed.input.cursor = 1;
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &typed),
            vec![WbAction::Submit("h".into())],
            "enter sends the draft"
        );

        // The paste and the clipboard chord land in the draft the same way.
        let actions = workbench.handle(WbEvent::Paste("pasted".into()), &data);
        assert!(matches!(actions.as_slice(), [WbAction::EditEditor(_)]));
        // The chord this platform shows: the terminal forwards `ctrl+v`, so it
        // is the app's there; on Windows the console owns it and the map says
        // `alt+v` (see `default_key`).
        let clipboard = preferences::Action::PasteImage.default_key().to_string();
        assert_eq!(
            workbench.handle(WbEvent::Key(clipboard), &data),
            vec![WbAction::PasteClipboard]
        );

        // With nothing typed, `enter` is the rail's: it opens the row its
        // cursor stands on.
        let chat = demo::chat();
        let (mut rail, _rows) = frame(&chat, 120, 38);
        rail.sidebar_visible = true;
        rail.step_session(1, &chat);
        let target = chat.sessions[1].id.clone();
        assert_eq!(
            rail.handle(WbEvent::Key("enter".into()), &chat),
            vec![WbAction::SwitchSession(target)],
            "an empty draft hands `enter` to the rail"
        );
        // A hidden rail never takes it: the key stays an empty send.
        let (mut hidden, _rows) = frame(&chat, 120, 38);
        hidden.sidebar_visible = false;
        assert!(hidden
            .handle(WbEvent::Key("enter".into()), &chat)
            .is_empty());

        // …and neither does the launchpad: it lists conversations in its rail,
        // but there is no conversation to open *in* — enter there is the key
        // that starts one from the prompt.
        let launchpad = demo::launchpad();
        let (mut first, _rows) = frame(&launchpad, 120, 38);
        first.sidebar_visible = true;
        assert!(first
            .handle(WbEvent::Key("enter".into()), &launchpad)
            .is_empty());
    }
    /// `escape` with the newest row on screen is the chat cursor's, and nothing
    /// else: there is no rail focus for it to hand back.
    #[test]
    fn escape_clears_the_chat_cursor_and_keeps_the_rail_on_screen() {
        let data = demo::launchpad();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.sidebar_visible = false;
        workbench.handle(WbEvent::Key("ctrl+d".into()), &data);
        assert!(workbench.sidebar_visible, "ctrl+d showed the rail");
        assert_eq!(
            workbench.handle(WbEvent::Key("escape".into()), &data),
            vec![WbAction::Redraw]
        );
        assert!(workbench.sidebar_visible, "the rail stays as it was");
    }
    /// `/` is the palette's key whether or not the rail is on screen: the rail
    /// has no search line, and searching sessions is `ctrl+r`'s job.
    #[test]
    fn slash_opens_the_palette_with_the_rail_on_screen() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.sidebar_visible = false;
        workbench.handle(WbEvent::Key("ctrl+d".into()), &data);
        assert!(workbench.sidebar_visible, "ctrl+d showed the rail");
        workbench.handle(WbEvent::Key("/".into()), &data);
        assert_eq!(workbench.overlay, Some(Overlay::Palette));
    }

    /// On the launchpad `tab` walks the prompt and the parameter chips, `enter`
    /// cycles the chip under the cursor instead of submitting, and typing or
    /// `escape` hands the keys back to the prompt — the chips are reachable
    /// without a mouse, and a chip cannot swallow the send key.
    #[test]
    fn the_launchpad_chips_answer_tab_and_enter_and_give_the_keys_back() {
        let data = demo::launchpad();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(workbench.launch_field, LaunchField::Prompt);

        // tab → the first chip is the workspace, then the model.
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(workbench.launch_field, LaunchField::Workspace);
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(workbench.launch_field, LaunchField::Model);
        workbench.handle(WbEvent::Key("shift+tab".into()), &data);
        assert_eq!(workbench.launch_field, LaunchField::Workspace);

        // …the focused chip is the one the command names, and `enter` runs it.
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert_eq!(
            actions,
            vec![WbAction::Command("/launchpad.workspace".into())]
        );

        // `escape` puts the cursor back in the prompt, so `enter` sends again.
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.launch_field, LaunchField::Prompt);

        // Typing does the same: a letter belongs in the draft, and the chip it
        // would have been typed into stops claiming the keys.
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_ne!(workbench.launch_field, LaunchField::Prompt);
        let actions = workbench.handle(WbEvent::Key("h".into()), &data);
        assert!(matches!(actions.as_slice(), [WbAction::EditEditor(_)]));
        assert_eq!(workbench.launch_field, LaunchField::Prompt);
    }

    #[test]
    fn the_palette_filters_and_runs_a_command() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // `/` on an empty draft opens the palette; it is a command key there,
        // not the character.
        assert_eq!(
            workbench.handle(WbEvent::Key("/".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay, Some(Overlay::Palette));
        for key in ["q", "u", "e"] {
            workbench.handle(WbEvent::Key(key.into()), &data);
        }
        let rows = workbench.palette_rows(&data);
        assert!(rows.iter().any(|row| row.command() == "/queue"), "{rows:?}");
        // The description is read for every row, not only for the ones whose
        // label already answered: a short-circuit would leave half the premise
        // unmeasured.
        let described: Vec<(String, String)> = rows
            .iter()
            .map(|row| (row.label().to_string(), row.description().to_lowercase()))
            .collect();
        assert!(
            described
                .iter()
                .all(|(label, description)| label.contains("que") || description.contains("que")),
            "only matches are listed: {rows:?}"
        );
        let chosen = workbench.palette_selection(&data).expect("a selection");
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::Command(chosen.command())]
        );
        assert_eq!(workbench.overlay, None);
    }

    /// The queue of prompts sent mid-run and the interface language are both
    /// chordless: neither is pressed while working, so neither takes a letter
    /// from something that is. What separates them is the second door — the
    /// queue has only its name, the language has the preferences box's first row
    /// — so the menu lists `/queue` and not `/lang`, and both are still typed.
    #[test]
    fn the_queue_is_a_menu_row_and_the_language_lives_in_the_preferences_box() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        for action in [preferences::Action::Queue, preferences::Action::Language] {
            assert!(
                workbench.keys.key(action).is_empty(),
                "{action:?} still claims a chord"
            );
        }
        let rows = workbench.palette_rows(&data);
        assert!(
            rows.iter().any(|row| row.command() == "/queue"),
            "/queue has no other door, so the menu offers it: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row.command() == "/lang"),
            "`ctrl+q` lists the language, so the menu does not: {rows:?}"
        );
        // …and a typed `/lang` is still the chooser, not a sentence for the
        // agent: unlisted is not unhandled.
        let mut typed = demo::chat();
        let line = "/lang";
        typed.input.text = line.into();
        typed.input.cursor = line.len();
        workbench.handle(WbEvent::Key("enter".into()), &typed);
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Language))
        );
        workbench.overlay = None;

        // The files panel is the one that earned a chord, so it left the menu.
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+f".into()), &data),
            vec![WbAction::OpenFiles]
        );
        assert_eq!(workbench.keys.key(preferences::Action::Files), "ctrl+f");
        assert!(!workbench
            .palette_rows(&data)
            .iter()
            .any(|row| row.command() == "/files"));
        // …and the chords the old scheme used are gone: `alt+q` resolves to
        // nothing instead of opening the queue.
        assert_eq!(workbench.keys.action("alt+q"), None);
    }

    /// `ctrl+o` is the model picker — `ctrl+m` cannot be one, because a terminal
    /// without modifier reporting sends Enter for it — and `shift+←`/`shift+→`
    /// step the rail's tabs, so the pointer is never the only way to a panel.
    #[test]
    fn the_model_and_panel_keys_reach_their_surfaces() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+o".into()), &data),
            vec![WbAction::Command("/model".into())]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("shift+right".into()), &data),
            vec![WbAction::SwitchPanel(PanelId::Workspaces)]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("shift+left".into()), &data),
            vec![WbAction::SwitchPanel(PanelId::Recent)]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("shift+right".into()), &data),
            vec![WbAction::SwitchPanel(PanelId::Workspaces)]
        );
        // …and each one lands where a click on the tab strip does: the panel is
        // the tab in force, the rail takes the keys, and the cursor is on the
        // conversation on screen.
        assert_eq!(workbench.panel, PanelId::Workspaces);
        assert!(workbench.sidebar_visible);
        let rows = workbench.render(&data, 120, 38);
        assert!(plain(&rows).contains("对话会话"), "{}", plain(&rows));

        // The files panel is its own box, not a third tab, and `ctrl+f` is its
        // door — so the menu no longer lists `/files` (a typed `/files` still
        // opens the same box).
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+f".into()), &data),
            vec![WbAction::OpenFiles]
        );
        assert!(!workbench
            .palette_rows(&data)
            .iter()
            .any(|row| row.command() == "/files"));
        assert_eq!(
            workbench.panel,
            PanelId::Workspaces,
            "the rail did not move"
        );
        // The box itself is painted by the driver (`run.rs`), which owns the
        // overlay and the directory; the surface's half is the action above.
        workbench.overlay = Some(Overlay::Files);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("文件"), "{text}");
        assert!(text.contains("README.md"), "{text}");
    }

    /// The files panel answers its own keys: `↑↓` walks every row, `enter`
    /// previews a file or opens a directory, `backspace`/`←` closes a directory
    /// or walks up to the one holding the row, and `esc` closes the box.
    #[test]
    fn the_files_panel_navigates_the_tree_with_the_keyboard() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Files);
        // 0 = `docs` (open in the fixture), 1 = its `tui` child, 2 = README.md.
        assert_eq!(workbench.files_index, 0);
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(workbench.files_index, 1, "one row per step");
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(workbench.files_index, 2);

        // `enter` on a file asks for its preview; on a directory, for its
        // children. `→` is the same verb on both.
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::PreviewFile(
                data.tree.rows()[2].path.to_string_lossy().to_string()
            )]
        );
        workbench.files_index = 3; // the `tui` directory at depth 0
        assert_eq!(
            workbench.handle(WbEvent::Key("right".into()), &data),
            vec![WbAction::ToggleFolder(
                data.tree.rows()[3].path.to_string_lossy().to_string()
            )]
        );
        // `backspace` closes a directory that is open…
        workbench.files_index = 0; // `docs`, open in the fixture
        assert_eq!(
            workbench.handle(WbEvent::Key("backspace".into()), &data),
            vec![WbAction::ToggleFolder(
                data.tree.rows()[0].path.to_string_lossy().to_string()
            )]
        );
        // …and on a row inside one it walks up to the directory holding it
        // rather than folding that directory away.
        workbench.files_index = 2; // `docs/README.md`, depth 1
        assert_eq!(
            workbench.handle(WbEvent::Key("left".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.files_index, 0, "up one level, to `docs`");
        // `r` re-reads the directory; `esc` closes the box.
        assert_eq!(
            workbench.handle(WbEvent::Key("r".into()), &data),
            vec![WbAction::RefreshFiles]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("escape".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay, None);
    }

    /// The files panel and the rail's 文件 section read and write one window:
    /// the wheel over the rail is what moves it down (the panel's own keys move
    /// the cursor, and `select_file` is what brings the window back), so once it
    /// has been scrolled, `home` has to take the window with the cursor —
    /// otherwise the first row is the row the key names and out of sight.
    #[test]
    fn home_brings_the_files_window_back_to_the_row_it_names() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let slot = PanelId::Files.index();
        workbench.panel = PanelId::Files;

        roll(&mut workbench, &data, mouse::MouseKind::WheelDown, 110, 15);
        assert_eq!(
            workbench.panel_scroll[slot], 3,
            "the wheel over the rail is what takes the window down a burst"
        );

        workbench.overlay = Some(Overlay::Files);
        let last = data.tree.rows().len() - 1;
        assert!(last > 0, "the fixture's tree has more than one row");
        workbench.files_index = last;
        assert_eq!(
            workbench.handle(WbEvent::Key("home".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.files_index, 0, "`home` is the tree's first row");
        assert_eq!(
            workbench.panel_scroll[slot], 0,
            "and the window came back to it"
        );
    }

    /// The help table and the shortcut editor read the same map the keys do: the
    /// table lists only rows that *have* a chord, the editor lists every action,
    /// and the two tabs' number chords are rows of their own now.
    #[test]
    fn the_help_table_lists_chords_not_chordless_actions() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 60);
        workbench.overlay = Some(Overlay::Help);
        let text = plain(&workbench.render(&data, 120, 60));
        // The tabs answer to `ctrl+1`/`ctrl+2`, so the table names them.
        assert!(
            text.contains("ctrl+1") && text.contains("ctrl+2"),
            "the tab chords are in the table: {text}"
        );
        // A chordless action is not a row: a key table lists keys. Its typed
        // door is in the palette, one key away — which is why the box does not
        // reprint the palette's list under the table either.
        for chordless in ["界面语言", "刷新会话和用量"] {
            assert!(
                !text.contains(chordless),
                "the help table lists the chordless {chordless}"
            );
        }
        // The inline table has no digit leftovers from the retired scheme.
        for gone in ["ctrl+3", "ctrl+4"] {
            assert!(!text.contains(gone), "the help table still lists {gone}");
        }
    }

    /// The box `?` opens is a key table, and only that: the palette (`/`,
    /// `ctrl+p`) already lists every verb with the same descriptions, so a
    /// second copy at the end of the help box made a shortcut reference scroll
    /// through a palette's worth of commands on the way to nothing it did not
    /// say
    /// already. The palette's own list is the one that stays.
    #[test]
    fn the_help_box_does_not_reprint_the_command_palette() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 60);
        workbench.overlay = Some(Overlay::Help);
        let text = plain(&workbench.render(&data, 120, 60));
        // A verb the palette names and the help box does not — the list is the
        // palette's, and the help box holds keys only (`/model` and `/queue` are
        // both verbs the box would have had to reprint).
        for gone in ["/model", "/compact", "/queue", "/export"] {
            assert!(
                !text.contains(gone),
                "the help box still lists {gone}: {text}"
            );
        }
        // The inline keys are not a command list and stay: they are how the
        // reader learns the palette's own door.
        for kept in ["/pin", "/delete"] {
            assert!(text.contains(kept), "the inline table lost {kept}: {text}");
        }
        // The palette itself is unchanged — it is where the list lives now.
        workbench.overlay = None;
        workbench.handle(WbEvent::Key("/".into()), &data);
        let palette = plain(&workbench.render(&data, 120, 60));
        assert!(
            palette.contains("/queue"),
            "the palette names it: {palette}"
        );
        assert!(
            palette.contains("/export"),
            "the palette names it: {palette}"
        );
        // …and the verbs whose door is a key are the help box's, not the menu's.
        assert!(
            !palette.contains("/model"),
            "the menu does not reprint `ctrl+o`: {palette}"
        );
    }

    /// The chat list's door on the header: the cells it paints, the click that
    /// opens the same box `ctrl+r` does, and the fact that it outlives the panel
    /// doors — on a narrow frame the rail is not beside the conversation and it
    /// is keyboard-only, so this button is the pointer's one way to the list.
    #[test]
    fn the_header_chat_list_button_opens_the_picker_and_outlives_the_panel_doors() {
        let data = demo::chat();
        let (mut surface, rows) = frame(&data, 120, 38);
        let (rect, _) = surface
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "header.sessions")
            .cloned()
            .expect("the header's chat-list door");
        // The region is the cells the button is *painted* on, and it is the
        // `[key] label` shape the panel doors use — the chord is how a reader
        // finds out what it is, and this door is the only place the row beside
        // the title dares to spend cells on it.
        let painted = ansi::slice_cols(
            &rows[rect.y as usize],
            rect.x as usize,
            rect.right() as usize,
        );
        assert_eq!(
            crate::utils::strip_ansi_codes(&painted).trim_end(),
            format!(
                "[{}] {}",
                surface.keys.key(preferences::Action::Sessions),
                t(Language::Zh, Key::TabSessions)
            )
        );
        // A click is the key: same verb, same box, same list.
        assert_eq!(
            click_region(&mut surface, &data, 120, 38, "header.sessions"),
            vec![WbAction::Redraw]
        );
        assert_eq!(surface.overlay, Some(Overlay::Picker(PickerKind::Sessions)));
        let mut keyboard = workbench();
        keyboard.handle(WbEvent::Key("ctrl+r".into()), &data);
        assert_eq!(surface.overlay, keyboard.overlay);

        // A narrow frame gives up the panel browsers and the brand before this
        // door — the rail is not beside the conversation there, and it is
        // keyboard-only, so the button is the pointer's one way to the list.
        let (mut narrow, rows) = frame(&data, 40, 38);
        let ids: Vec<String> = narrow
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.to_string())
            .collect();
        assert_eq!(
            ids.iter()
                .filter(|id| id.starts_with("header."))
                .cloned()
                .collect::<Vec<String>>(),
            vec!["header.sessions".to_string()],
            "{ids:?}"
        );
        let row = plain(&rows[..1]);
        assert!(
            row.contains("修复 parser"),
            "the title is still named: {row:?}"
        );
        assert!(!row.contains("FUTURE OS"), "the brand gave way: {row:?}");
        assert_eq!(
            click_region(&mut narrow, &data, 40, 38, "header.sessions"),
            vec![WbAction::Redraw]
        );
        assert_eq!(narrow.overlay, Some(Overlay::Picker(PickerKind::Sessions)));
    }

    /// The files panel is not a tab: the strip names two of them, no strip cell
    /// opens the tree, and the doors are its own (the header's button, `/files`).
    #[test]
    fn the_files_panel_is_its_own_surface_not_a_tab() {
        let data = demo::chat();
        let (mut workbench, rows) = frame(&data, 120, 38);
        let text = plain(&rows);
        // 文件 is on screen in the header's button, never in the tab strip.
        assert!(text.contains("最近") && text.contains("工作区"), "{text}");
        assert!(text.contains("文件"), "the header names the door: {text}");
        let ids: Vec<&str> = workbench
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        assert!(!ids.contains(&"sidebar.tab.files"), "{ids:?}");
        assert!(ids.contains(&"header.files"), "{ids:?}");

        // The region is the cells the button is *painted* on, not a rectangle
        // beside it: the cells it names carry `[ctrl+f] 文件` (the panel has a
        // chord, and the header is one of the two places it is spelled).
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "header.files")
            .cloned()
            .expect("the header's button");
        let painted = crate::workbench::ansi::slice_cols(
            &rows[rect.y as usize],
            rect.x as usize,
            rect.right() as usize,
        );
        assert_eq!(
            crate::utils::strip_ansi_codes(&painted).trim_end(),
            format!(
                "[{}] {}",
                workbench.keys.key(preferences::Action::Files),
                t(Language::Zh, Key::FilesTitle)
            )
        );
        assert_eq!(workbench.keys.key(preferences::Action::Files), "ctrl+f");

        // The header's button is the same verb as the key.
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, "header.files"),
            vec![WbAction::OpenFiles]
        );

        // Its neighbour is the repository browser: same `[key] label` shape, its
        // own region, and its own verb.
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "header.git")
            .cloned()
            .expect("the header's git door");
        let painted = crate::workbench::ansi::slice_cols(
            &rows[rect.y as usize],
            rect.x as usize,
            rect.right() as usize,
        );
        assert_eq!(
            crate::utils::strip_ansi_codes(&painted).trim_end(),
            format!("[{}] git", workbench.keys.key(preferences::Action::Git))
        );
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, "header.git"),
            vec![WbAction::OpenGit]
        );
        // Opened, it paints the tree and takes the keys; `esc` gives them back.
        workbench.overlay = Some(Overlay::Files);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("README.md"), "{text}");
        assert!(text.contains("↑↓ 选择"), "the box names its keys: {text}");
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, None);
    }

    /// The files panel is a box on the frame, not a band beside it: every row is
    /// the frame's width, the tree is painted inside the box's border, and each
    /// painted row is a hit region so a pointer can open what it aims at.
    #[test]
    fn the_files_panel_paints_a_box_around_the_tree() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Files);
        let rows = workbench.render(&data, 120, 38);
        for row in &rows {
            assert_eq!(crate::workbench::ansi::width(row), 120, "{row:?}");
        }
        let text = plain(&rows);
        if std::env::var_os("TUI_SHOW_FRAME").is_some() {
            println!("{text}");
        }
        // The box's title names the conversation's workspace, and the tree's
        // rows sit inside its border rather than on the page behind it.
        let title = text
            .lines()
            .find(|line| line.contains("╭─"))
            .unwrap_or_default();
        assert!(title.contains("文件"), "{text}");
        assert!(title.contains(&data.tree.root), "{title}");
        let row = text
            .lines()
            .find(|line| line.contains("README.md"))
            .expect("the tree's row");
        assert!(row.contains('│'), "a tree row is inside the box: {row}");

        // A click on a tree row is the same verb `enter` runs on it.
        let row_of_file = data
            .tree
            .rows()
            .iter()
            .position(|node| !node.is_dir())
            .expect("a file in the fixture tree");
        let path = data.tree.rows()[row_of_file]
            .path
            .to_string_lossy()
            .to_string();
        assert_eq!(
            click_region(
                &mut workbench,
                &data,
                120,
                38,
                &format!("files.row.{row_of_file}"),
            ),
            vec![WbAction::PreviewFile(path)]
        );
    }

    /// A preview keeps its own view state, and a new file starts fresh.
    #[test]
    fn the_preview_box_zooms_pans_and_resets() {
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        assert_eq!(workbench.preview_zoom, 1);
        workbench.handle(WbEvent::Key("+".into()), &data);
        assert_eq!(workbench.preview_zoom, 2);
        workbench.handle(WbEvent::Key("=".into()), &data);
        assert_eq!(workbench.preview_zoom, 3, "`=` is `+` without the shift");
        for _ in 0..20 {
            workbench.handle(WbEvent::Key("+".into()), &data);
        }
        assert_eq!(
            workbench.preview_zoom, MAX_PREVIEW_ZOOM,
            "the zoom is bounded"
        );

        // A zoomed picture pans; the pan is clamped by the renderer, so the
        // stored value only has to move in the asked direction.
        let before = workbench.preview_pan.1;
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert!(workbench.preview_pan.1 > before);

        // `esc` closes the box without touching the zoom; opening another file
        // resets it, so a zoom chosen for one picture does not arrive on the
        // next.
        let actions = workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(actions, vec![WbAction::Redraw]);
        assert_eq!(workbench.overlay, None);
        workbench.reset_preview();
        assert_eq!((workbench.preview_zoom, workbench.preview_pan), (1, (0, 0)));
    }

    /// The wheel is the pointer's zoom, and text previews scroll with it.
    #[test]
    fn the_wheel_zooms_a_picture_and_scrolls_a_document() {
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        let press = |kind| mouse::MouseEvent {
            kind,
            x: 10,
            y: 10,
            shift: false,
            alt: false,
            ctrl: false,
        };
        workbench.handle(WbEvent::Mouse(press(mouse::MouseKind::WheelUp)), &data);
        assert_eq!(workbench.preview_zoom, 2);
        workbench.handle(WbEvent::Mouse(press(mouse::MouseKind::WheelDown)), &data);
        assert_eq!(workbench.preview_zoom, 1);

        // A document has no zoom to give: the wheel scrolls it instead.
        data.preview = Some(state::PreviewView::Text {
            path: "README.md".into(),
            lines: (0..40)
                .map(|n| super::syntax::Line::plain(n.to_string()))
                .collect::<Vec<_>>()
                .into(),
            truncated: false,
        });
        workbench.preview_scroll = 5;
        workbench.handle(WbEvent::Mouse(press(mouse::MouseKind::WheelDown)), &data);
        assert!(workbench.preview_scroll > 5, "wheel down moves the text");
    }

    /// A document in the box scrolls where a picture would zoom: `+`/`-` are the
    /// same two keys read as "further in / further out", the arrows are one row
    /// a press, and `]` with nothing beside the file keeps the file it has.
    #[test]
    fn a_document_preview_scrolls_where_a_picture_would_zoom() {
        let mut data = demo::chat();
        data.preview = Some(state::PreviewView::Text {
            path: "notes.txt".into(),
            lines: (0..40)
                .map(|n| super::syntax::Line::plain(format!("line {n}")))
                .collect::<Vec<_>>()
                .into(),
            truncated: false,
        });
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        workbench.render(&data, 120, 38);

        workbench.handle(WbEvent::Key("-".into()), &data);
        workbench.handle(WbEvent::Key("-".into()), &data);
        assert_eq!(workbench.preview_scroll, 6, "`-` is three rows down");
        assert_eq!(
            workbench.handle(WbEvent::Key("+".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.preview_scroll, 3,
            "there is nothing to zoom: `+` is three rows up"
        );
        assert_eq!(workbench.preview_zoom, 1, "and the zoom is untouched");

        // One row a press, and `0` is the top of the file.
        workbench.handle(WbEvent::Key("up".into()), &data);
        assert_eq!(workbench.preview_scroll, 2);
        workbench.handle(WbEvent::Key("0".into()), &data);
        assert_eq!(workbench.preview_scroll, 0);

        // The file came to the box alone, so there is no neighbour to step to.
        assert!(workbench.preview_siblings.len() < 2);
        assert_eq!(
            workbench.handle(WbEvent::Key("]".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.preview_index, 0, "the box keeps what it shows");
    }

    /// A preview box is the screen less its two-row margin, whatever the
    /// document holds.
    ///
    /// The body used to stop where the *text* stopped, so a short file or the
    /// last page of a long one ended the box early: the bottom half of the
    /// screen was the conversation underneath, with the box's own hint standing
    /// on the line it stopped at. Both cases are here because they failed for
    /// different reasons — a file shorter than the box, and an offset past the
    /// end of a file longer than it.
    #[test]
    fn a_preview_box_fills_its_rectangle_whether_or_not_the_text_does() {
        fn bottom_row(rows: &[String]) -> usize {
            rows.iter()
                .position(|row| crate::utils::strip_ansi_codes(row).contains('╰'))
                .expect("the box closes")
        }
        let (w, h) = (100u16, 30u16);
        // The box takes all but a two-row margin: 28 rows from row 1, so its
        // bottom border belongs on row 28 and nothing of it may fall short.
        let last_box_row = 1 + (h as usize - 2) - 1;

        let mut data = demo::chat();
        data.preview = Some(state::PreviewView::Text {
            path: "notes.txt".into(),
            lines: (0..3)
                .map(|n| super::syntax::Line::plain(format!("line {n}")))
                .collect::<Vec<_>>()
                .into(),
            truncated: false,
        });
        let (mut workbench, _rows) = frame(&data, w, h);
        workbench.overlay = Some(Overlay::FilePreview);
        let short = workbench.render(&data, w, h);
        let filled = plain(&short);
        assert_eq!(
            bottom_row(&short),
            last_box_row,
            "a three-line file still fills the box:\n{filled}"
        );

        // The same file, long enough to scroll, opened at the very bottom.
        data.preview = Some(state::PreviewView::Text {
            path: "long.txt".into(),
            lines: (0..200)
                .map(|n| super::syntax::Line::plain(format!("line {n}")))
                .collect::<Vec<_>>()
                .into(),
            truncated: false,
        });
        workbench.preview_scroll = 10_000;
        let end = workbench.render(&data, w, h);
        let last = plain(&end);
        assert_eq!(
            bottom_row(&end),
            last_box_row,
            "the last page fills the box too:\n{last}"
        );

        // And the document that is rendered rather than parsed: markdown's own
        // line count is the renderer's business, so the box may not trust it
        // to fill the body either.
        data.preview = Some(state::PreviewView::Markdown {
            path: "notes.md".into(),
            text: (0..120)
                .map(|n| format!("## heading {n}\n\nbody {n}\n\n"))
                .collect::<String>()
                .into(),
        });
        workbench.preview_scroll = 10_000;
        let markdown = workbench.render(&data, w, h);
        let page = plain(&markdown);
        assert_eq!(
            bottom_row(&markdown),
            last_box_row,
            "the last page of markdown fills the box:\n{page}"
        );
        // And the margin around the box is the surface's, not the page's: a
        // preview leaves no row of the conversation beside its own.
        for y in [0, last_box_row + 1] {
            let margin = crate::utils::strip_ansi_codes(&markdown[y]);
            assert!(
                margin.trim().is_empty(),
                "row {y} is the margin and holds no page text: {margin:?}"
            );
        }
    }

    /// Scrolling stops at the last full page, and the offset follows.
    ///
    /// Past the end the box used to draw an ever-shorter body — the text climbed
    /// its own band while the page under it showed through — and the offset
    /// stayed where the reader had pushed it, so the first `pageUp` afterwards
    /// moved nothing. The painter pins both: the window is a full page, and the
    /// number the keys read is the one that page starts at.
    #[test]
    fn a_document_stops_scrolling_at_its_last_full_page() {
        let mut data = demo::chat();
        data.preview = Some(state::PreviewView::Text {
            path: "long.txt".into(),
            lines: (0..200)
                .map(|n| super::syntax::Line::plain(format!("line {n}")))
                .collect::<Vec<_>>()
                .into(),
            truncated: false,
        });
        let (mut workbench, _rows) = frame(&data, 100, 30);
        workbench.overlay = Some(Overlay::FilePreview);
        workbench.preview_scroll = 10_000;
        workbench.render(&data, 100, 30);
        let at_end = workbench.preview_scroll;
        let page = workbench.list_page;
        // The last page starts `page` rows before the end of the file, which is
        // the offset that keeps the window full.
        assert_eq!(at_end, 200 - page, "the window stops at a full page");

        // One `pageUp` from there moves, rather than burning the overshoot the
        // old clamp left in the state.
        workbench.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(workbench.preview_scroll, at_end - page);
    }

    /// A floating box's margin is the page's, not its own.
    ///
    /// The rows above a centred box used to be painted as full-width panel
    /// rows — a lighter rectangle over the page, with nothing in it, while the
    /// rows below the same box were the page's own. A menu floats *over* the
    /// page; only the preview (which owns the frame) paints its margin.
    #[test]
    fn an_overlay_leaves_the_page_above_its_box_alone() {
        let data = demo::chat();
        let (mut workbench, page) = frame(&data, 100, 30);
        workbench.overlay = Some(Overlay::Picker(PickerKind::Theme));
        let with_box = workbench.render(&data, 100, 30);
        let top = with_box
            .iter()
            .position(|row| crate::utils::strip_ansi_codes(row).contains('╭'))
            .expect("the box is painted");
        assert!(top > 0, "a floating box has a margin above it");
        for y in 0..top {
            assert_eq!(
                with_box[y], page[y],
                "row {y} above the box is the page's row, escape for escape"
            );
        }
    }

    /// The box's own controls: the buttons are the pointer's spelling of keys
    /// the box already answers, and the folder's pictures step with `[` / `]`.
    #[test]
    fn the_preview_box_controls_step_through_the_folder() {
        // A picture's controls are the ones a terminal that can place it gets;
        // that fact is process-global, so this test pins it and keeps every
        // other test out of it for its whole body.
        let _caps = crate::terminal_image::CapabilitiesGuard::pin(
            crate::terminal_image::ImageProtocol::Kitty,
        );
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        workbench.set_preview_siblings((
            vec!["/w/a.png".into(), "/w/b.png".into(), "/w/c.png".into()],
            1,
        ));

        // The controls are painted, and each is a live target.
        workbench.render(&data, 120, 38);
        let ids: Vec<String> = workbench
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.clone())
            .collect();
        for id in [
            "preview.zoomIn",
            "preview.zoomOut",
            "preview.fit",
            "preview.prev",
            "preview.next",
            "preview.picture",
        ] {
            assert!(
                ids.iter().any(|known| known == id),
                "no region {id}: {ids:?}"
            );
        }

        // A click on `[+]` zooms exactly like the key does.
        let actions = click_region(&mut workbench, &data, 120, 38, "preview.zoomIn");
        assert_eq!(actions, vec![WbAction::Redraw]);
        assert_eq!(workbench.preview_zoom, 2);
        click_region(&mut workbench, &data, 120, 38, "preview.fit");
        assert_eq!(workbench.preview_zoom, 1);

        // `]` asks the driver for the next picture, `[` for the previous one —
        // the same actions the two step buttons produce.
        assert_eq!(
            workbench.handle(WbEvent::Key("]".into()), &data),
            vec![WbAction::PreviewFile("/w/c.png".into())]
        );
        assert_eq!(workbench.preview_index, 2);
        assert_eq!(
            workbench.handle(WbEvent::Key("[".into()), &data),
            vec![WbAction::PreviewFile("/w/b.png".into())]
        );
        assert_eq!(workbench.preview_index, 1);

        // The ends do not wrap into a list the reader never asked for.
        workbench.preview_index = 0;
        assert_eq!(
            workbench.handle(WbEvent::Key("[".into()), &data),
            vec![WbAction::Redraw]
        );
        workbench.preview_index = 2;
        assert_eq!(
            workbench.handle(WbEvent::Key("]".into()), &data),
            vec![WbAction::Redraw]
        );
    }

    /// `[` / `]` stay inside the list the preview was opened with: a picture the
    /// conversation named steps to the next of *this session's* pictures, while a
    /// file opened from a panel steps to the next file in its folder.
    #[test]
    fn a_conversation_picture_steps_inside_the_conversation() {
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        workbench.open_preview(PreviewScope::Conversation);
        workbench.set_preview_siblings((
            vec![
                "/tmp/future-clipboard/a.png".into(),
                "/tmp/future-clipboard/b.png".into(),
            ],
            0,
        ));
        assert_eq!(
            workbench.handle(WbEvent::Key("]".into()), &data),
            vec![WbAction::PreviewChatFile(
                "/tmp/future-clipboard/b.png".into()
            )]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("[".into()), &data),
            vec![WbAction::PreviewChatFile(
                "/tmp/future-clipboard/a.png".into()
            )]
        );

        // Opened from a panel, the same key asks for the folder's next file.
        workbench.open_preview(PreviewScope::Folder);
        workbench.set_preview_siblings((vec!["/w/a.png".into(), "/w/b.png".into()], 0));
        assert_eq!(
            workbench.handle(WbEvent::Key("]".into()), &data),
            vec![WbAction::PreviewFile("/w/b.png".into())]
        );

        // A step is still the same visit: the driver opens the box again for the
        // picture that landed, and `esc` still walks back to the panel the first
        // one came from.
        workbench.overlay = Some(Overlay::Files);
        workbench.open_preview(PreviewScope::Folder);
        workbench.set_preview_siblings((vec!["/w/a.png".into(), "/w/b.png".into()], 0));
        workbench.handle(WbEvent::Key("]".into()), &data);
        workbench.open_preview(PreviewScope::Folder);
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, Some(Overlay::Files), "one level up");
    }

    /// Each control answers a click on the cell its label is *painted* on.
    ///
    /// The row is laid out in display columns — a Hanzi is two cells — so a
    /// region measured in `chars()` sat to the left of its own label, and each
    /// later button drifted further: in Chinese `[缩放]`-style labels made the
    /// whole row look live while a click on `[上一张]` landed on the counter
    /// beside it and did nothing.
    #[test]
    fn the_preview_controls_are_where_their_labels_are_painted() {
        let _caps = crate::terminal_image::CapabilitiesGuard::pin(
            crate::terminal_image::ImageProtocol::Kitty,
        );
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let mut workbench = workbench();
        workbench.overlay = Some(Overlay::FilePreview);
        workbench.set_preview_siblings((
            vec!["/w/a.png".into(), "/w/b.png".into(), "/w/c.png".into()],
            1,
        ));
        let rows = workbench.render(&data, 120, 38);
        let (y, painted) = rows
            .iter()
            .enumerate()
            .find_map(|(y, row)| {
                let plain = crate::utils::strip_ansi_codes(row);
                plain.contains('缩').then_some((y, plain))
            })
            .expect("the controls row is painted");
        for (label, id) in [
            ("[缩小]", "preview.zoomOut"),
            ("[放大]", "preview.zoomIn"),
            ("[适应]", "preview.fit"),
            ("[上一张]", "preview.prev"),
            ("[下一张]", "preview.next"),
        ] {
            let byte = painted
                .find(label)
                .unwrap_or_else(|| panic!("{label} is painted"));
            let x = ansi::width(&painted[..byte]);
            let last = x + ansi::width(label) - 1;
            for cell in [x, (x + last) / 2, last] {
                assert_eq!(
                    workbench.hits().hit(cell as u16, y as u16),
                    Some(id),
                    "{label} at column {x}: a click on cell {cell} must reach it"
                );
            }
        }

        // …and the click does what the label says, from the cell it is painted
        // on: the same actions the keys produce, not a live-looking no-op.
        let column = |label: &str| {
            let byte = painted.find(label).expect("the label is painted");
            ansi::width(&painted[..byte]) as u16
        };
        let press = |workbench: &mut Workbench, x: u16| {
            workbench.render(&data, 120, 38);
            workbench.handle(
                WbEvent::Mouse(mouse::MouseEvent {
                    kind: mouse::MouseKind::Press,
                    x,
                    y: y as u16,
                    shift: false,
                    alt: false,
                    ctrl: false,
                }),
                &data,
            )
        };
        assert_eq!(
            press(&mut workbench, column("[放大]") + 1),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.preview_zoom, 2, "a click on [放大] zooms in");
        press(&mut workbench, column("[适应]") + 1);
        assert_eq!(workbench.preview_zoom, 1, "a click on [适应] fits");
        assert_eq!(
            press(&mut workbench, column("[下一张]") + 1),
            vec![WbAction::PreviewFile("/w/c.png".into())]
        );
        assert_eq!(workbench.preview_index, 2);
        assert_eq!(
            press(&mut workbench, column("[上一张]") + 1),
            vec![WbAction::PreviewFile("/w/b.png".into())]
        );
        assert_eq!(workbench.preview_index, 1);
        // A box too narrow for the row clips labels off its right edge, and a
        // clipped label is not a target: the frame stays the frame, and no
        // region reaches past it.
        for (w, h) in [(40u16, 10u16), (24, 8)] {
            let rows = workbench.render(&data, w, h);
            for (row, line) in rows.iter().enumerate() {
                assert_eq!(
                    ansi::width(line),
                    w as usize,
                    "{w}x{h}: row {row} is not the frame's width"
                );
            }
            for (rect, id) in workbench.hits().regions() {
                assert!(
                    rect.x + rect.w <= w && rect.y + rect.h <= h,
                    "{w}x{h}: {id} reaches past the frame at {rect:?}"
                );
            }
        }
    }

    /// Every panel is left with the mouse.
    ///
    /// `esc` is the only way out of most of these boxes, which is no way out at
    /// all for a reader with a pointer: the chip in the top border is the
    /// pointer's spelling of that key, so a click on it must leave the panel
    /// exactly as `esc` does — and it must be *drawn* where the hit map says it
    /// is, or the button is a decoration.
    #[test]
    fn every_panel_paints_a_close_chip_that_leaves_it() {
        // The overlays whose box needs data before it paints at all; the rest
        // draw their empty state, which still carries the border.
        fn data_for(overlay: Overlay) -> WorkbenchData {
            let mut data = demo::chat();
            match overlay {
                Overlay::Git => data.git = Some(demo::git()),
                Overlay::FilePreview => data.preview = Some(demo::preview_image()),
                _ => {}
            }
            data
        }
        let cases = [
            Overlay::Help,
            Overlay::Palette,
            Overlay::PanelFull,
            Overlay::Queue,
            Overlay::Approval,
            Overlay::Diff,
            Overlay::Git,
            Overlay::Files,
            Overlay::Fork,
            Overlay::Worktree,
            Overlay::Preferences,
            Overlay::Keybindings,
            Overlay::DeleteSession,
            Overlay::FilePreview,
            Overlay::Picker(PickerKind::Language),
        ];
        for overlay in cases {
            let data = data_for(overlay);
            let mut workbench = workbench();
            workbench.overlay = Some(overlay);
            if overlay == Overlay::DeleteSession {
                workbench.delete_target = Some(DeleteTarget {
                    id: "s2".into(),
                    title: "workbench 布局草图".into(),
                    workspace: "future-os".into(),
                });
            }
            let rows = workbench.render(&data, 120, 38);
            // Painted: the chip's label is on the row the region names, and on
            // the cells the region covers.
            let (rect, _) = workbench
                .hits()
                .regions()
                .iter()
                .find(|(_, id)| id == OVERLAY_CLOSE)
                .cloned()
                .unwrap_or_else(|| panic!("{overlay:?} paints no close chip"));
            let painted = crate::utils::strip_ansi_codes(&rows[rect.y as usize]);
            let label = widgets::close_label(workbench.lang);
            let byte = painted
                .find(&label)
                .unwrap_or_else(|| panic!("{overlay:?} paints no {label}: {painted:?}"));
            assert_eq!(
                ansi::width(&painted[..byte]) as u16,
                rect.x,
                "{overlay:?}: the region is not where the chip is painted"
            );
            assert_eq!(rect.w as usize, ansi::width(&label), "{overlay:?}");
            // Clicked: the panel goes, holding nothing.
            let actions = click_region(&mut workbench, &data, 120, 38, OVERLAY_CLOSE);
            assert_eq!(actions, vec![WbAction::Redraw], "{overlay:?}");
            match overlay {
                // Two panels are one level deep: the shortcut editor is opened
                // from the preferences list, and the preview from the panel the
                // file came from. `esc` walks back, and so does the chip.
                Overlay::Keybindings => assert_eq!(workbench.overlay, Some(Overlay::Preferences)),
                _ => assert_eq!(workbench.overlay, None, "{overlay:?} stayed open"),
            }
        }
    }

    /// The chip on the full-height panels — `/git` and 文件 — is on the frame's
    /// first row, flush against the right corner, and the rest of that row is
    /// still the panel's own surface rather than a second button.
    #[test]
    fn the_full_height_panels_keep_their_chip_off_the_title() {
        for overlay in [Overlay::Git, Overlay::Files] {
            let mut data = demo::chat();
            if overlay == Overlay::Git {
                data.git = Some(demo::git());
            }
            let mut workbench = workbench();
            workbench.overlay = Some(overlay);
            let rows = workbench.render(&data, 120, 38);
            let (rect, _) = workbench
                .hits()
                .regions()
                .iter()
                .find(|(_, id)| id == OVERLAY_CLOSE)
                .cloned()
                .unwrap_or_else(|| panic!("{overlay:?} paints no close chip"));
            assert_eq!(rect.y, 0, "{overlay:?}: the chip is not on the top border");
            let label = widgets::close_label(workbench.lang);
            assert_eq!(rect.w as usize, ansi::width(&label), "{overlay:?}");
            // The box's own right corner closes the border right after it.
            let painted = crate::utils::strip_ansi_codes(&rows[0]);
            assert!(
                painted.trim_end().ends_with(&format!("{label}╮")),
                "{overlay:?}: the chip is not against the corner: {painted:?}"
            );
            // Beside the chip the panel's own surface answers, not a button…
            assert_eq!(
                workbench.hits().hit(rect.x - 2, 0),
                Some("overlay.surface"),
                "{overlay:?}"
            );
            // …and a press on the chip leaves the panel, the way `esc` does.
            let press = mouse::MouseEvent {
                kind: mouse::MouseKind::Press,
                x: rect.x + 1,
                y: 0,
                shift: false,
                alt: false,
                ctrl: false,
            };
            assert_eq!(
                workbench.handle(WbEvent::Mouse(press), &data),
                vec![WbAction::Redraw]
            );
            assert_eq!(workbench.overlay, None, "{overlay:?} stayed open");
        }
    }

    /// The chip speaks the interface language, and its cells follow the label:
    /// `[× 关闭]` is one cell narrower than `[× Close]`.
    #[test]
    fn the_close_chip_follows_the_interface_language() {
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let mut workbench = workbench();
        workbench.overlay = Some(Overlay::FilePreview);
        // The preview is a centred box, so the chip's row is whatever the hit
        // map says it is rather than the frame's first row.
        let chip = |workbench: &Workbench, rows: &[String]| -> (String, String) {
            let (rect, _) = workbench
                .hits()
                .regions()
                .iter()
                .find(|(_, id)| id == OVERLAY_CLOSE)
                .cloned()
                .expect("the chip is a target");
            // The box's own corner closes the row right after the chip.
            assert!(
                crate::utils::strip_ansi_codes(&rows[rect.y as usize])
                    .trim_end()
                    .ends_with("╮"),
                "the chip is not on the border"
            );
            (
                crate::utils::strip_ansi_codes(&rows[rect.y as usize]),
                format!("{}x{}", rect.w, rect.h),
            )
        };
        let zh = workbench.render(&data, 120, 38);
        let (row, cells) = chip(&workbench, &zh);
        assert!(row.contains("[× 关闭]"), "{row:?}");
        assert_eq!(cells, format!("{}x1", ansi::width("[× 关闭]")));
        workbench.set_language(LanguagePreference::En);
        let en = workbench.render(&data, 120, 38);
        let (row, cells) = chip(&workbench, &en);
        assert!(row.contains("[× Close]"), "{row:?}");
        assert_eq!(cells, format!("{}x1", ansi::width("[× Close]")));
    }

    /// Dragging the picture pans it: the pointer's counterpart of the arrows.
    #[test]
    fn dragging_the_picture_pans_it() {
        let _caps = crate::terminal_image::CapabilitiesGuard::pin(
            crate::terminal_image::ImageProtocol::Kitty,
        );
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        workbench.preview_zoom = 4;
        workbench.render(&data, 120, 38);
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "preview.picture")
            .cloned()
            .expect("the picture is a drag surface");
        let event = |kind, x, y| mouse::MouseEvent {
            kind,
            x,
            y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        // Grab the picture and drag it right and down: the window moves the
        // other way, so the picture follows the hand.
        workbench.handle(
            WbEvent::Mouse(event(mouse::MouseKind::Press, rect.x + 1, rect.y)),
            &data,
        );
        let actions = workbench.handle(
            WbEvent::Mouse(event(mouse::MouseKind::Drag, rect.x + 6, rect.y + 2)),
            &data,
        );
        assert_eq!(actions, vec![WbAction::Redraw]);
        assert_eq!(workbench.preview_pan, (-5, -2));
        // Releasing ends the pan; later motion is not a drag any more.
        workbench.handle(
            WbEvent::Mouse(event(mouse::MouseKind::Release, rect.x + 6, rect.y + 2)),
            &data,
        );
        workbench.handle(
            WbEvent::Mouse(event(mouse::MouseKind::Drag, rect.x + 9, rect.y + 9)),
            &data,
        );
        assert_eq!(workbench.preview_pan, (-5, -2));
    }

    /// The attachment count on the composer's title is the picture's door: the
    /// draft's image is a marker and a number until it is sent, so the cells
    /// that count it open the preview box.
    ///
    /// `/preview` used to be the only door, and it was not one: the draft's
    /// text begins with the `[Image #n]` marker the paste wrote, so a reader who
    /// typed the verb after pasting sent `[Image #1] /preview` to the agent
    /// instead of seeing the picture.
    #[test]
    fn a_click_on_the_attachment_count_previews_the_draft_image() {
        let dir = std::env::temp_dir().join(format!("future-draft-count-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = dir.join("shot.png");
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\nrest of the file").unwrap();
        let mut data = demo::chat();
        let mut editor = data.input.editor.clone();
        editor.paste(&shot.to_string_lossy());
        data.input = state::InputView::from_editor(editor, String::new());
        assert_eq!(data.input.editor.image_attachment_count(), 1);
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, "input.attachments"),
            vec![WbAction::PreviewAttachment]
        );
        // The cells the count is clicked on are the cells that paint it: the
        // region is worth nothing if it sits beside the words it names.
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "input.attachments")
            .cloned()
            .expect("the count is a target");
        let rows = workbench.render(&data, 120, 38);
        let row = rows
            .get(usize::from(rect.y))
            .map(|row| crate::utils::strip_ansi_codes(row))
            .expect("the title row is painted");
        let mut cells = String::new();
        let mut column = 0;
        for ch in row.chars() {
            let width = crate::workbench::ansi::width(&ch.to_string());
            if column >= usize::from(rect.x) && column < usize::from(rect.x + rect.w) {
                cells.push(ch);
            }
            column += width;
        }
        assert_eq!(
            cells,
            i18n::render(workbench.lang, Key::AttachmentsInDraft, &[&1usize]),
            "{row:?}"
        );
        // A click beside the count is still a click on the box.
        assert_eq!(workbench.hits().hit(rect.x - 1, rect.y), Some("input"));
        // With no picture in the draft there is nothing to count and nothing to
        // aim at: the title is the hint alone.
        let empty = demo::chat();
        let (mut workbench, _rows) = frame(&empty, 120, 38);
        workbench.render(&empty, 120, 38);
        assert!(!workbench
            .hits()
            .regions()
            .iter()
            .any(|(_, id)| id == "input.attachments"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The clipboard chord asks the adapter to read the clipboard (`ctrl+v`, or
    /// `alt+v` on Windows — see `default_key`). Previewing an attached
    /// image has no chord — the ctrl chords go to the actions pressed
    /// while working — and its door is the count on the composer's title, not a
    /// typed verb: `/preview` spent a palette row on a picture the reader can
    /// see one row above the draft.
    #[test]
    fn the_clipboard_key_and_the_attachment_count_ask_for_their_verbs() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let clipboard = preferences::Action::PasteImage.default_key().to_string();
        assert_eq!(
            workbench.handle(WbEvent::Key(clipboard), &data),
            vec![WbAction::PasteClipboard]
        );
        assert!(!workbench
            .palette_rows(&data)
            .iter()
            .any(|row| row.command() == "/preview"));
        // `alt+v` is the preview's on no platform: on Windows it is the
        // clipboard's (the console owns `ctrl+v` there), and elsewhere nobody's.
        assert_eq!(
            workbench.keys.action("alt+v"),
            cfg!(windows).then_some(preferences::Action::PasteImage)
        );
    }

    /// The palette is one list of two kinds of thing: a verb the surface answers
    /// and a skill the agent expands. A skill must not be *run* as a verb — the
    /// agent would never see it — so it fills the draft instead.
    #[test]
    fn the_palette_lists_skills_after_the_commands_and_fills_the_draft() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        let rows = workbench.palette_rows(&data);
        let commands = rows.iter().filter(|row| !row.is_skill()).count();
        let skills = rows.iter().filter(|row| row.is_skill()).count();
        assert_eq!(commands, COMMANDS.len());
        assert_eq!(
            skills,
            data.skills.len(),
            "every installed skill is offered"
        );
        assert!(
            rows[..commands].iter().all(|row| !row.is_skill()),
            "commands first, skills after"
        );
        // Filtering reaches a skill by its name.
        for key in ["f", "u", "t", "u", "r", "e", "-", "p"] {
            workbench.handle(WbEvent::Key(key.into()), &data);
        }
        let filtered = workbench.palette_rows(&data);
        assert!(
            filtered
                .iter()
                .any(|row| row.label() == "future-peer-review"),
            "{filtered:?}"
        );
        // Enter on a skill fills the draft: the skill is a prompt token the agent
        // expands, so running it as a surface command would be a lie.
        let selection = workbench.palette_selection(&data).expect("a row");
        assert!(selection.is_skill());
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(
            matches!(actions.as_slice(), [WbAction::EditInput { text, .. }] if *text == selection.fill()),
            "{actions:?}"
        );
        assert_eq!(workbench.overlay, None);
    }

    /// The skill column is alphabetical by name, whatever order the skills
    /// arrived in.
    ///
    /// The agent lists the skills it discovered, and a local read lists app scope
    /// before the shared one, so the same set came out in different orders — the
    /// reader had to scan the whole column to find one. The demo keeps its own
    /// unsorted order on purpose: it is what makes this test able to fail.
    #[test]
    fn the_skill_column_is_alphabetical() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        let listed: Vec<String> = workbench
            .palette_rows(&data)
            .into_iter()
            .filter(|row| row.is_skill())
            .map(|row| row.label().to_string())
            .collect();
        let mut alphabetical = listed.clone();
        alphabetical.sort();
        assert_eq!(listed, alphabetical, "skills are listed alphabetically");
        assert_ne!(
            data.skills
                .iter()
                .map(|skill| skill.name.clone())
                .collect::<Vec<_>>(),
            listed,
            "the demo's discovery order is not alphabetical, so this proves the sort"
        );
    }

    /// The command column is alphabetical by name, in the list and in what the
    /// palette paints.
    ///
    /// The order is a name order (see [`COMMANDS`]): a reader opens this menu
    /// holding the verb they want, so an alphabetical column is the only one
    /// that answers "where is it?" without being memorised. Both halves are
    /// asserted here — the table itself, so a row inserted at the end fails
    /// instead of quietly landing out of order, and the painted rows, so the
    /// ranking's stable sort is what actually reaches the reader.
    #[test]
    fn the_command_column_is_alphabetical() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let table: Vec<&str> = COMMANDS.iter().map(|(command, _)| *command).collect();
        let mut sorted = table.clone();
        sorted.sort_unstable();
        assert_eq!(table, sorted, "`COMMANDS` is declared in name order");

        workbench.handle(WbEvent::Key("/".into()), &data);
        let listed: Vec<String> = workbench
            .palette_rows(&data)
            .into_iter()
            .filter(|row| !row.is_skill())
            .map(|row| row.label().to_string())
            .collect();
        let mut alphabetical = listed.clone();
        alphabetical.sort();
        assert_eq!(listed, alphabetical, "commands are listed alphabetically");
        assert_eq!(listed.len(), COMMANDS.len(), "every verb is on the list");
    }

    /// A word after a chooser's verb is that chooser's search line.
    ///
    /// `/model deepseek` used to open the whole list with the argument dropped:
    /// the picker claimed the line before the adapter's `set_model` could see
    /// it, so the id the reader typed was never applied and nothing said so.
    #[test]
    fn a_word_after_a_chooser_filters_it() {
        let data = demo::chat();
        let mut data = data;
        let line = "/model deepseek";
        data.input.text = line.into();
        data.input.cursor = line.len();
        let mut workbench = workbench();
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, WbAction::Redraw)),
            "the picker paints: {actions:?}"
        );
        assert_eq!(workbench.overlay, Some(Overlay::Picker(PickerKind::Model)));
        assert_eq!(
            workbench.picker.query, "deepseek",
            "the argument filters it"
        );
        // The workspace chooser keeps its own contract: a path becomes the
        // search line, so `enter` on the one row creates that workspace.
        workbench.overlay = None;
        let line = "/workspace ../other";
        let mut data = demo::chat();
        data.input.text = line.into();
        data.input.cursor = line.len();
        workbench.handle(WbEvent::Key("enter".into()), &data);
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Workspace))
        );
        assert_eq!(workbench.picker.query, "../other");
    }

    /// A frame with room for both lists puts them side by side: the verbs on
    /// the left, the skills the agent expands on the right, each under its own
    /// heading on the same line.
    ///
    /// The one list they came from is unchanged — this is a second way to see
    /// it, so `↑`/`↓` still walk commands and then skills.
    #[test]
    fn a_wide_palette_lists_verbs_and_skills_in_two_columns() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        let painted = plain(&workbench.render(&data, 120, 38));
        let heading = painted
            .lines()
            .find(|line| line.contains("命令") && line.contains("技能（"))
            .unwrap_or_else(|| panic!("one line carries both headings:\n{painted}"));
        assert!(
            heading.find("命令").unwrap() < heading.find("技能").unwrap(),
            "the verbs lead: {heading}"
        );
        // A verb and a skill on one painted line: the columns really are two.
        // Both labels are read off the list instead of hard-coded — the verb is
        // whatever leads it (the alphabetically first one) and the skill is the
        // alphabetically first skill, not the demo's first row.
        let rows = workbench.palette_rows(&data);
        let leading = rows
            .iter()
            .find(|row| !row.is_skill())
            .map(|row| row.label())
            .expect("a verb leads the list");
        let leading_skill = rows
            .iter()
            .find(|row| row.is_skill())
            .map(|row| row.label())
            .expect("a skill follows it");
        let shared = painted
            .lines()
            .find(|line| line.contains(leading) && line.contains(leading_skill))
            .unwrap_or_else(|| panic!("a verb and a skill share a row:\n{painted}"));
        assert!(
            shared.find(leading).unwrap() < shared.find(leading_skill).unwrap(),
            "the skill column is on the right: {shared}"
        );
        // The list underneath is still one list: commands first, skills after.
        let commands = rows.iter().filter(|row| !row.is_skill()).count();
        assert_eq!(commands, COMMANDS.len());
        assert!(rows[commands].is_skill());
    }

    /// A narrow frame keeps the single column: two 30-cell columns would hold a
    /// truncated label and no description at all, which is worse than one list.
    #[test]
    fn a_narrow_palette_keeps_one_column() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 80, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        let rows = workbench.palette_rows(&data);
        let leading = rows
            .iter()
            .find(|row| !row.is_skill())
            .map(|row| row.label())
            .expect("a verb leads the list");
        let leading_skill = rows
            .iter()
            .find(|row| row.is_skill())
            .map(|row| row.label())
            .expect("a skill follows it");
        let painted = plain(&workbench.render(&data, 80, 38));
        assert!(
            !painted
                .lines()
                .any(|line| line.contains("命令") && line.contains("技能（")),
            "the headings are not side by side on a narrow frame:\n{painted}"
        );
        assert!(
            !painted
                .lines()
                .any(|line| line.contains(leading) && line.contains(leading_skill)),
            "one list, one row each:\n{painted}"
        );
    }

    /// `→` steps into the skill column and `←` steps back, landing on the row at
    /// the same visual line rather than starting over.
    #[test]
    fn the_arrow_keys_step_between_the_palette_columns() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        workbench.handle(WbEvent::Key("down".into()), &data);
        let first = workbench.palette_selection(&data).expect("a row");
        assert!(!first.is_skill(), "the palette opens on the verbs");

        workbench.handle(WbEvent::Key("right".into()), &data);
        let stepped = workbench.palette_selection(&data).expect("a row");
        assert!(stepped.is_skill(), "right lands in the skill column");
        assert_eq!(
            stepped.label(),
            "future-versioning",
            "the row at the same visual line, not the top of the column"
        );

        workbench.handle(WbEvent::Key("left".into()), &data);
        let back = workbench.palette_selection(&data).expect("a row");
        assert!(!back.is_skill());
        assert_eq!(back.label(), first.label(), "back on the row it left");
    }

    /// A click on the right column selects that skill: the hit regions follow
    /// the columns the rows were painted in, not one full-width band.
    #[test]
    fn a_click_on_the_skill_column_selects_that_row() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        workbench.render(&data, 120, 38);
        let commands = workbench
            .palette_rows(&data)
            .iter()
            .filter(|row| !row.is_skill())
            .count();
        let target = format!("palette.row.{commands}");
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| *id == target)
            .cloned()
            .unwrap_or_else(|| panic!("the first skill row has a target"));
        assert!(
            rect.x > 60,
            "the skill column starts right of the verbs: {rect:?}"
        );
        click_region(&mut workbench, &data, 120, 38, &target);
        let selected = workbench.palette_selection(&data).expect("a row");
        assert!(selected.is_skill(), "the click landed in the skill column");
        assert_eq!(
            selected.label(),
            "future-peer-review",
            "the first skill row is the alphabetically first one"
        );
    }

    /// A row whose *description* mentions the query only finds its place in the
    /// list; the row whose *name* contains the query comes first, so `enter`
    /// runs what the reader typed for.
    ///
    /// `tree` is the case: `/refresh`'s English description ("Re-read sessions,
    /// usage and the file tree") contains it, and an unranked filter put it
    /// above `/worktree`, whose name is the match.
    #[test]
    fn a_name_match_ranks_above_a_description_match() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.set_language(LanguagePreference::En);
        workbench.handle(WbEvent::Key("/".into()), &data);
        for key in ["t", "r", "e", "e"] {
            workbench.handle(WbEvent::Key(key.into()), &data);
        }
        let rows = workbench.palette_rows(&data);
        assert_eq!(rows[0].command(), "/worktree", "{rows:?}");
        // The retired `/tree` row is gone, not merely ranked below.
        assert!(!rows.iter().any(|row| row.command() == "/tree"), "{rows:?}");
        assert_eq!(
            workbench.palette_selection(&data).map(|row| row.command()),
            Some("/worktree".to_string()),
            "enter runs the verb the reader typed"
        );
    }

    /// The three tiers of [`palette_rank`]: a name prefix, a match inside the
    /// name, and a description that merely mentions the query.
    #[test]
    fn palette_rank_orders_name_before_description() {
        assert_eq!(
            palette_rank("/model", "Choose a model", "model"),
            Some(PaletteMatch::Prefix)
        );
        assert_eq!(
            palette_rank("/mode", "Thinking mode", "ode"),
            Some(PaletteMatch::Name)
        );
        assert_eq!(
            palette_rank(
                "/compact",
                "Compact context, optionally with instructions",
                "context"
            ),
            Some(PaletteMatch::Description)
        );
        assert_eq!(
            palette_rank(
                "/compact",
                "Compact context, optionally with instructions",
                "zzz"
            ),
            None
        );
        assert_eq!(
            palette_rank("/help", "Show this help", ""),
            Some(PaletteMatch::Prefix),
            "an opened palette matches everything at the best rank"
        );
    }

    /// `tab` completes the row into the draft and leaves the palette: the reader
    /// can then add arguments to a command, or type the sentence a skill starts.
    #[test]
    fn tab_completes_the_highlighted_row_into_the_draft() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("/".into()), &data);
        for key in ["t", "r", "e", "e"] {
            workbench.handle(WbEvent::Key(key.into()), &data);
        }
        let chosen = workbench.palette_selection(&data).expect("a row");
        let actions = workbench.handle(WbEvent::Key("tab".into()), &data);
        let (text, cursor) = drafted(&actions).expect("tab fills the row in");
        let filled = chosen.fill();
        assert_eq!(text, filled);
        assert_eq!(cursor, text.len(), "the caret is after the command");
        assert_eq!(workbench.overlay, None);
    }

    /// The painted palette says which rows are which, exactly once per kind, and
    /// a click still lands on the row it was painted on with the headings there.
    ///
    /// A tall frame, because the window at 38 rows holds only the commands: the
    /// palette scrolls, and this case is about the headings and the click
    /// geometry, not about what fits on one screen.
    #[test]
    fn the_palette_paints_a_heading_once_per_kind_and_keeps_clicks_aligned() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 60);
        workbench.handle(WbEvent::Key("/".into()), &data);
        let text = plain(&workbench.render(&data, 120, 60));
        let headings = text.matches(" 命令").count() + text.matches(" 技能").count();
        assert!(headings >= 2, "both kinds are named: {text}");
        assert!(text.contains("/future-web"), "a skill is listed: {text}");
        // The last command's target is on the line the last command was drawn on:
        // click it and the action names that command, not its neighbour.
        let last = COMMANDS.len() - 1;
        let expected = workbench.palette_rows(&data)[last].command();
        assert_eq!(
            click_region(
                &mut workbench,
                &data,
                120,
                60,
                &format!("palette.row.{last}")
            ),
            vec![WbAction::Command(expected)]
        );
    }

    /// The palette's two columns and its page keys: a horizontal step names the
    /// row at the same visual line in the other column and never leaves the
    /// list, and a page step moves by the page — or not at all at the top.
    #[test]
    fn the_palettes_columns_and_page_keys_move_only_within_the_list() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 60);
        workbench.handle(WbEvent::Key("/".into()), &data);
        let rows = workbench.palette_rows(&data);
        let commands = rows.iter().take_while(|row| !row.is_skill()).count();
        assert!(
            commands > 0 && commands < rows.len(),
            "the palette lists both kinds: {commands} of {}",
            rows.len()
        );

        // At the top of the command column: `left` has nowhere to go, `right`
        // names the row at the same visual line in the skill column.
        assert_eq!(workbench.palette_index, 0);
        workbench.handle(WbEvent::Key("left".into()), &data);
        assert_eq!(workbench.palette_index, 0, "left has no column to its left");
        workbench.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(
            workbench.palette_index, commands,
            "the skill drawn on the same line"
        );

        // From the skill column back, and `right` has nowhere to go.
        workbench.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(
            workbench.palette_index, commands,
            "the last column is the last"
        );
        workbench.handle(WbEvent::Key("left".into()), &data);
        assert_eq!(workbench.palette_index, 0, "back on the command column");

        // The page keys: one page down, one page up, and no further up.
        let page = workbench.list_page.max(1);
        workbench.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(
            workbench.palette_index,
            page.min(rows.len() - 1),
            "one page down"
        );
        workbench.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(workbench.palette_index, 0, "one page up is back at the top");
        workbench.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(workbench.palette_index, 0, "the top is the top");

        // `backspace` on an empty query changes nothing: there is nothing to
        // shorten and the highlight is already at the top.
        assert!(workbench.palette_query.is_empty());
        workbench.handle(WbEvent::Key("backspace".into()), &data);
        assert!(
            workbench.palette_query.is_empty(),
            "backspace invented a character"
        );
        // And typing then shortening leaves the highlight at the top of the new
        // list rather than on the row the old one kept.
        workbench.handle(WbEvent::Key("down".into()), &data);
        workbench.handle(WbEvent::Key("q".into()), &data);
        assert_eq!(
            workbench.palette_index, 0,
            "a narrower list starts at its top"
        );
        workbench.handle(WbEvent::Key("backspace".into()), &data);
        assert!(
            workbench.palette_query.is_empty(),
            "the query was shortened"
        );
    }

    /// The chooser's search line: a letter narrows the list and sends the
    /// highlight to its top, `backspace` gives the letter back, and an empty
    /// line has nothing to give.
    #[test]
    fn the_choosers_search_line_takes_a_letter_and_gives_it_back() {
        let mut data = demo::chat();
        data.input.text = "/lang".into();
        data.input.cursor = 6;
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("enter".into()), &data);
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Language))
        );
        assert!(
            workbench.picker.query.is_empty(),
            "the chooser opens unfiltered"
        );

        // An empty search: `backspace` still repaints, and invents no letter.
        assert_eq!(
            workbench.handle(WbEvent::Key("backspace".into()), &data),
            vec![WbAction::Redraw]
        );
        assert!(
            workbench.picker.query.is_empty(),
            "backspace invented a letter out of an empty search"
        );

        // A letter joins the search and the highlight returns to its top: the
        // row it was on named an older list.
        workbench.picker.index = 1;
        workbench.handle(WbEvent::Key("中".into()), &data);
        assert_eq!(workbench.picker.query, "中", "the letter never joined");
        assert_eq!(
            workbench.picker.index, 0,
            "the highlight kept an old ordinal"
        );
        workbench.handle(WbEvent::Key("backspace".into()), &data);
        assert!(
            workbench.picker.query.is_empty(),
            "the letter did not come back"
        );
    }

    /// A list box answers only the keys it owns, and a panel that has read
    /// nothing yet closes on `escape` like any other.
    #[test]
    fn a_list_box_ignores_what_it_does_not_own() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);

        // `/worktree` with no rows: a key none of its rows answers is at most a
        // repaint, and never a verb.
        workbench.overlay = Some(Overlay::Worktree);
        let stray = workbench.handle(WbEvent::Key("f13".into()), &data);
        assert!(
            stray
                .iter()
                .all(|action| matches!(action, WbAction::Redraw)),
            "the worktree box answered a key it does not own with {stray:?}"
        );
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Worktree),
            "a stray key closed the box"
        );

        // A `/git` panel before anything was read: a cursor key is a repaint on
        // nothing, and `escape` closes it.
        assert!(data.git.is_none(), "this rail holds a repository already");
        workbench.overlay = Some(Overlay::Git);
        assert_eq!(
            workbench.handle(WbEvent::Key("j".into()), &data),
            vec![WbAction::Redraw],
            "a cursor key on an empty panel did more than repaint"
        );
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Git),
            "a cursor key closed the panel"
        );
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, None, "escape left an empty panel open");
    }

    /// The preferences menu is walked with the arrows and never leaves its list:
    /// `up` on the first row stays there.
    #[test]
    fn the_preferences_menu_walks_without_leaving_its_list() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Preferences);
        workbench.preferences_index = 1;
        assert_eq!(
            workbench.handle(WbEvent::Key("up".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.preferences_index, 0,
            "up did not move the highlight"
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("up".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.preferences_index, 0, "the first row is the first");
    }

    /// A width of nothing has no pane to split: the body's own cell count is
    /// what the split is computed from, and a zero body asks for nothing.
    #[test]
    fn a_split_body_with_no_cells_has_no_list_width() {
        let data = demo::chat();
        let (workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            workbench.git_list_width(0),
            0,
            "a body with no cells still named a pane"
        );
        // And a body with cells keeps both panes: neither can be dragged shut.
        let wide = workbench.git_list_width(80);
        assert!(
            wide > 0 && wide < 80,
            "a split body of 80 cells gave the list {wide}"
        );
    }

    /// An offset that lands inside a character is pulled back to the character
    /// before it; one past the end is the end. A caret in the middle of a wide
    /// glyph would otherwise split it.
    #[test]
    fn an_offset_inside_a_character_lands_before_it() {
        // Two CJK glyphs, three bytes each.
        let text = "中文";
        for at in 0..=text.len() {
            let floored = floor_char_boundary(text, at);
            assert!(
                floored <= at.min(text.len()),
                "{at} floored forward to {floored}"
            );
            assert!(
                text.is_char_boundary(floored),
                "{at} floored to {floored}, which is inside a character"
            );
        }
        assert_eq!(floor_char_boundary(text, 1), 0, "into the first glyph");
        assert_eq!(floor_char_boundary(text, 4), 3, "into the second glyph");
        assert_eq!(floor_char_boundary(text, 99), text.len(), "past the end");
    }

    /// A copy of `data` whose draft holds `typed`, caret at the end.
    fn with_input(data: &WorkbenchData, typed: &str) -> WorkbenchData {
        let mut data = data.clone();
        let mut editor = data.input.editor.clone();
        editor.set(typed, typed.len());
        data.input = state::InputView::from_editor(editor, String::new());
        data
    }

    /// The `@` menu is *derived* from the draft, so the assertions here are
    /// about one token: what opens it, what it offers, and what an insert
    /// replaces.
    #[test]
    fn at_opens_a_file_menu_from_the_token_the_caret_is_in() {
        let mut data = demo::chat();
        data.files = vec![
            "tui/src/workbench/mod.rs".into(),
            "tui/src/workbench/screen.rs".into(),
            "docs/tui/workbench-spec.md".into(),
        ];
        let (mut workbench, _rows) = frame(&data, 120, 38);
        data = with_input(&data, "看 @scr");
        // One frame is enough: the menu is a reading of the draft, taken when
        // the frame is composed.
        workbench.render(&data, 120, 38);
        let mention = workbench.mention.as_ref().expect("@ opens the menu");
        assert_eq!(mention.kind, MentionKind::File);
        assert_eq!(
            mention.start,
            "看 ".len(),
            "the sigil is where the token starts"
        );
        assert_eq!(mention.query, "scr");
        let rows = workbench.mention_rows(&data);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].label, "tui/src/workbench/screen.rs");
        // Enter replaces the token and nothing else.
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        let (text, cursor) = drafted(&actions).expect("enter fills the row in");
        assert_eq!(text, "看 @tui/src/workbench/screen.rs ");
        assert_eq!(cursor, text.len());
        assert!(workbench.mention.is_none(), "inserting closes the menu");
    }

    #[test]
    fn a_file_with_spaces_is_completed_as_one_quoted_mention() {
        let mut data = demo::chat();
        data.files = vec!["docs/my note.md".into()];
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let data = with_input(&data, "read @my");
        workbench.render(&data, 120, 38);
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        let (text, ..) = drafted(&actions).expect("enter fills the row in");
        assert_eq!(text, "read @\"docs/my note.md\" ");
    }

    #[test]
    fn a_sigil_inside_a_word_is_not_a_mention() {
        // An e-mail address and a channel name are text, not requests for a
        // menu — the menu is for a token that *starts* with the sigil.
        for typed in ["mail me@example.com", "x#y", "a/b"] {
            let data = with_input(&demo::chat(), typed);
            let (mut workbench, _rows) = frame(&data, 120, 38);
            workbench.render(&data, 120, 38);
            assert!(workbench.mention.is_none(), "{typed}");
        }
        // A bare `#` is one, with an empty query: the reader has typed the
        // sigil and nothing else yet.
        let data = with_input(&demo::chat(), "#");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        assert_eq!(
            workbench.mention.as_ref().map(|m| m.kind),
            Some(MentionKind::Session)
        );
    }

    #[test]
    fn a_sigil_inside_a_pasted_token_is_not_a_mention() {
        // Pasting an image writes `[Image #1]` into the draft. Its `#1]` is the
        // marker's own text, but read as a token it looked exactly like `#`
        // with the query `1]`, so the paste opened the conversation list and
        // the reader had to dismiss it before sending.
        for typed in [
            "[Image #1]",
            "识别这两张 [Image #1]",
            "[Image #1][Image #2]",
            "[Pasted Content 2000 chars #2]",
        ] {
            let data = with_input(&demo::chat(), typed);
            let (mut workbench, _rows) = frame(&data, 120, 38);
            workbench.render(&data, 120, 38);
            assert!(workbench.mention.is_none(), "{typed}");
        }
        // …while a `#` the reader types after the marker still asks for the
        // list.
        let data = with_input(&demo::chat(), "[Image #1] #");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        assert_eq!(
            workbench.mention.as_ref().map(|m| m.kind),
            Some(MentionKind::Session)
        );
    }

    #[test]
    fn hash_offers_conversations_and_inserts_the_link_the_rest_of_the_app_uses() {
        let data = with_input(&demo::chat(), "#");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        let rows = workbench.mention_rows(&data);
        assert!(!rows.is_empty(), "the demo has conversations");
        assert!(rows[0].insert.contains("futureos://session/"), "{rows:?}");
        let actions = workbench.handle(WbEvent::Key("tab".into()), &data);
        let (text, ..) = drafted(&actions).expect("tab fills the row in");
        assert!(
            text.starts_with(&format!(
                "[{}](futureos://session/{})",
                demo::chat().sessions[0].title,
                demo::chat().sessions[0].id
            )),
            "{text}"
        );
        // Brackets in a title would close the label early and push the id out of
        // the link, so they are dropped rather than escaped.
        assert_eq!(
            session_reference("[a] b", "s1"),
            "[a b](futureos://session/s1) "
        );
        assert_eq!(
            session_reference("   ", "s2"),
            "[s2](futureos://session/s2) "
        );
    }

    #[test]
    fn escape_closes_the_mention_menu_without_touching_the_draft() {
        let data = with_input(&demo::chat(), "看 @t");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        assert!(workbench.mention.is_some());
        let actions = workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(actions, vec![WbAction::Redraw]);
        assert!(workbench.mention.is_none());
        // The same token does not reopen the menu on the next frame…
        workbench.render(&data, 120, 38);
        assert!(workbench.mention.is_none());
        // …but typing on does.
        let typed = with_input(&demo::chat(), "看 @tu");
        workbench.render(&typed, 120, 38);
        assert!(workbench.mention.is_some());
    }

    /// The menu is *derived* from the draft, so the same token with one more
    /// letter typed is a different list: the highlight starts over at its top
    /// instead of holding an ordinal that named a row of the list before.
    ///
    /// Its `Debug` is hand-written (the struct is public and its fields are the
    /// menu's own vocabulary), so the line a failing case prints is asserted
    /// too: a `Mention { .. }` placeholder would tell a reader nothing about the
    /// query it was stuck on.
    #[test]
    fn a_narrowed_mention_starts_its_highlight_over() {
        let mut data = demo::chat();
        data.files = vec!["src/main.rs".into(), "src/lib.rs".into(), "other.rs".into()];
        let data = with_input(&data, "read @");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        assert_eq!(
            workbench.mention_rows(&data).len(),
            3,
            "a bare sigil lists everything"
        );
        workbench.handle(WbEvent::Key("down".into()), &data);
        workbench.handle(WbEvent::Key("down".into()), &data);
        let (start, index, debug) = {
            let open = workbench.mention.as_ref().expect("the menu is open");
            (open.start, open.index, format!("{open:?}"))
        };
        assert_eq!(index, 2, "two presses down the list");

        for field in ["Mention", "kind", "start", "query", "index"] {
            assert!(
                debug.contains(field),
                "the debug line names {field}: {debug}"
            );
        }

        // One letter on, with no `esc` between: the same token, a shorter list.
        let narrower = with_input(&data, "read @src");
        workbench.render(&narrower, 120, 38);
        let now = workbench.mention.as_ref().expect("the menu stays open");
        assert_eq!(now.start, start, "the same token");
        assert_eq!(now.query, "src");
        assert_eq!(
            now.index, 0,
            "a narrower query starts the highlight over rather than keeping 2"
        );
        assert_eq!(workbench.mention_rows(&narrower).len(), 2);

        // No menu at all is no rows: the list is the menu's, not the draft's.
        workbench.mention = None;
        assert!(workbench.mention_rows(&narrower).is_empty());
    }

    /// A conversation filed without a title is offered under its id: the menu
    /// has one column for the name and nothing else to put in it.
    #[test]
    fn a_conversation_with_no_title_is_offered_under_its_id() {
        let mut data = demo::chat();
        data.sessions[0].title = String::new();
        let id = data.sessions[0].id.clone();
        let data = with_input(&data, "#");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        let rows = workbench.mention_rows(&data);
        let row = rows
            .iter()
            .find(|row| row.insert.contains(&id))
            .unwrap_or_else(|| panic!("no row for {id}: {rows:?}"));
        assert_eq!(row.label, id, "the id stands in for the missing title");
    }

    #[test]
    fn a_draft_with_no_mention_sends_its_at_sign_as_text() {
        // `@` with nothing after it is a mention with an empty query, so `enter`
        // on an unmatched list must still submit rather than swallow the key.
        let mut data = with_input(&demo::chat(), "@");
        data.files.clear();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(
            matches!(actions.as_slice(), [WbAction::Submit(text)] if text == "@"),
            "{actions:?}"
        );
    }

    /// The menu is drawn, not just computed: the box is on screen with the
    /// query and the highlighted candidate, and the draft under it still shows.
    #[test]
    fn the_mention_menu_is_painted_above_the_composer() {
        let mut data = demo::chat();
        data.files = vec!["src/main.rs".into(), "src/lib.rs".into()];
        data = with_input(&data, "read @src");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("src/main.rs"), "{text}");
        assert!(
            text.contains("read @src"),
            "the draft stays visible: {text}"
        );
        // The box is above the composer, never over it.
        let rows = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "mention.row.0")
            .map(|(rect, _)| rect.y)
            .expect("the first candidate is a target");
        let input_top = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "input")
            .map(|(rect, _)| rect.y)
            .expect("the composer is a target");
        assert!(rows < input_top, "{rows} < {input_top}");
        // A click on a candidate inserts it, the way `enter` does.
        let actions = click_region(&mut workbench, &data, 120, 38, "mention.row.1");
        let (text, ..) = drafted(&actions).expect("a click on a candidate fills it in");
        assert_eq!(text, "read @src/lib.rs ");
    }

    /// The `#` menu is a *table*: the workspace (the detail) starts in one
    /// column, so a list of conversations reads as a list instead of as ragged
    /// text. The row painter is exercised directly — a frame-level measurement
    /// has to guess at box offsets and at which occurrences are labels.
    #[test]
    fn the_session_mention_menu_aligns_its_workspace_column() {
        use crate::workbench::ansi::width;
        use crate::workbench::screen::mention_line;
        let palette = crate::workbench::theme::FUTURE_DARK;
        // Three labels of three widths (one of them CJK), three workspaces of
        // three widths, one of them CJK too.
        let rows = [
            ("修复 parser 的 off-by-one", "future-os"),
            ("workbench 布局草图", "ui"),
            ("nightly coverage run", "临时对话"),
        ];
        let label_width = 26;
        let detail_width = 12;
        let lines: Vec<String> = rows
            .iter()
            .enumerate()
            .map(|(index, (label, detail))| {
                crate::utils::strip_ansi_codes(&mention_line(
                    &palette,
                    index == 0,
                    label,
                    label_width,
                    detail,
                    detail_width,
                ))
            })
            .collect();
        let mut columns = Vec::new();
        for (line, (_, detail)) in lines.iter().zip(rows.iter()) {
            let at = line.rfind(detail).expect("the detail is painted");
            columns.push(width(&line[..at]));
        }
        assert!(
            columns.windows(2).all(|pair| pair[0] == pair[1]),
            "the detail column is ragged: {columns:?}\n{lines:?}"
        );
        // …and the column is the same one for a row with no detail at all: a
        // file mention has no workspace, and its row still ends at the marker.
        let plain_row = crate::utils::strip_ansi_codes(&mention_line(
            &palette,
            false,
            "src/main.rs",
            label_width,
            "",
            detail_width,
        ));
        assert_eq!(width(&plain_row), 3 + label_width);
    }

    #[test]
    fn the_help_overlay_scrolls_and_closes_on_escape() {
        let data = demo::chat();
        let (mut workbench, rows) = frame(&data, 120, 38);
        workbench.handle(WbEvent::Key("?".into()), &data);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("帮助"), "{text}");
        // The table is the ACTIONS map, minus the actions with no chord: a key
        // table lists keys, and a chordless verb's door is the palette (`/` or
        // `ctrl+p`), spelled in the inline table above rather than reprinted
        // here as a second copy of that list.
        assert!(text.contains("ctrl+s"), "{text}");
        assert!(text.contains("ctrl+g"), "{text}");
        assert!(
            !text.contains('\u{2014}'),
            "a chordless action is not a row: {text}"
        );
        // The frame behind it is still the frame: same size, no leftovers.
        assert_eq!(rows.len(), 38);
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert!(workbench.overlay_scroll_offset() > 0);
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, None);
    }

    /// The full-width question mark opens the same box: a reader typing with a
    /// Chinese IME presses the key once and gets `？`, and a surface that only
    /// answered the ASCII mark looked broken exactly there.
    #[test]
    fn both_question_marks_open_the_help() {
        let data = demo::chat();
        for key in ["?", "\u{ff1f}"] {
            let (mut workbench, _rows) = frame(&data, 120, 38);
            workbench.handle(WbEvent::Key(key.into()), &data);
            assert_eq!(workbench.overlay, Some(Overlay::Help), "{key:?}");
        }
        // In the draft it is still text: only an empty box takes it as a verb.
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let mut editor = data.input.editor.clone();
        editor.set("吗", 1);
        let mut typed = data.clone();
        typed.input = crate::workbench::state::InputView::from_editor(editor, String::new());
        let actions = workbench.handle(WbEvent::Key("\u{ff1f}".into()), &typed);
        assert_eq!(workbench.overlay, None, "{actions:?}");
    }

    /// `esc` in the preview box walks back one level: a file opened from the
    /// files tree returns to that tree, and only the tree's own `esc` reaches
    /// the chat. A picture opened from the draft had nothing under it, so it
    /// still closes onto the chat.
    #[test]
    fn escape_in_the_preview_returns_to_the_panel_it_was_opened_from() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);

        // Opened from the files tree.
        workbench.overlay = Some(Overlay::Files);
        workbench.open_preview(PreviewScope::Folder);
        assert_eq!(workbench.overlay, Some(Overlay::FilePreview));
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, Some(Overlay::Files), "one level up");
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, None, "and then the chat");

        // Opened from the repository browser: the same walk.
        workbench.overlay = Some(Overlay::Git);
        workbench.open_preview(PreviewScope::Folder);
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, Some(Overlay::Git));

        // Opened from the chat itself (the composer's attachment count):
        // nothing under the box.
        workbench.overlay = None;
        workbench.open_preview(PreviewScope::Conversation);
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, None);
        // …and a second escape is not a level: the return is consumed once.
        assert_eq!(workbench.preview_return, None);
    }
    /// The rail's action is show/hide on `ctrl+d` (`d` for the dock it slides in
    /// and out of — `b` belongs to tmux and `s` to the approval chooser). There
    /// is no third state: the rail never holds the keyboard, so toggling it can
    /// only mean "on screen" or "gone". The `›` edge button and
    /// `shift+←`/`shift+→` are its other two doors and have their own tests.
    #[test]
    fn the_rail_key_shows_and_hides() {
        let data = demo::chat();
        let (mut workbench, rows) = frame(&data, 120, 38);
        assert!(workbench.sidebar_visible);
        assert!(plain(&rows).contains("最近"));

        // open → closed. Closing is a *preference*, not a transient view
        // state: the action asks the driver to write it, so the next start opens
        // the way the reader left it.
        let actions = workbench.handle(WbEvent::Key("ctrl+d".into()), &data);
        assert!(actions.contains(&WbAction::SetPreferences), "{actions:?}");
        assert!(!workbench.sidebar_visible);
        assert!(
            !workbench.preferences().sidebar_visible,
            "the choice is the state"
        );
        let rows = workbench.render(&data, 120, 38);
        assert!(!plain(&rows).contains("最近"), "{}", plain(&rows));
        // …and the one thing the frame keeps is the button that brings it back:
        // the closed rail's edge, not a panel row.
        let ids: Vec<&str> = workbench
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        assert_eq!(
            ids.iter()
                .filter(|id| id.starts_with("sidebar."))
                .copied()
                .collect::<Vec<_>>(),
            vec!["sidebar.toggle"],
            "{ids:?}"
        );
        assert!(
            workbench.overlay.is_none(),
            "hiding the rail is not the full-screen panel"
        );

        // closed → open. The width decides whether a rail can exist — asking the
        // *layout* with a hidden rail would answer "none" and open the overlay
        // on a 120-column terminal.
        workbench.handle(WbEvent::Key("ctrl+d".into()), &data);
        assert!(workbench.sidebar_visible);
        assert!(
            workbench.overlay.is_none(),
            "a hidden sidebar on a wide terminal is not a narrow one"
        );
        // With the rail hidden, the keys that used to step it still work: they
        // name a conversation, not a pane.
        workbench.handle(WbEvent::Key("ctrl+d".into()), &data);
        assert!(!workbench.sidebar_visible);
        assert_eq!(
            workbench.handle(WbEvent::Key("shift+down".into()), &data),
            vec![WbAction::SessionStep(1)]
        );
    }

    /// Press the middle of a painted region: the same path a real click takes,
    /// resolved against the hit map the last frame registered. One cell is
    /// enough — a one-column target (the rail's edge) is aimed at, not rounded
    /// off.
    fn press_region(
        workbench: &mut Workbench,
        data: &WorkbenchData,
        w: u16,
        h: u16,
        id: &str,
    ) -> Vec<WbAction> {
        workbench.render(data, w, h);
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, region)| region == id)
            .cloned()
            .unwrap_or_else(|| panic!("no region {id}"));
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: rect.x + rect.w.saturating_sub(1) / 2,
            y: rect.y + rect.h.saturating_sub(1) / 2,
            shift: false,
            alt: false,
            ctrl: false,
        };
        workbench.handle(WbEvent::Mouse(press), data)
    }

    #[test]
    fn the_rail_button_collapses_and_reopens_from_the_edge() {
        let data = demo::chat();
        let (mut workbench, rows) = frame(&data, 120, 38);
        // The rail is up and its own edge carries the collapse arrow, on the
        // row the tabs are painted on.
        assert!(workbench.sidebar_visible);
        assert!(plain(&rows).contains("最近"));
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "sidebar.toggle")
            .expect("the collapse button");
        assert_eq!(rect.x + rect.w, 120, "it sits on the rail's outer edge");
        // Row 2: straight under the two-row header (title + hairline).
        assert_eq!((rect.y, rect.h), (2, 1), "on the tab-strip row");
        let strip = crate::utils::strip_ansi_codes(&rows[2]);
        assert!(
            strip.ends_with('›'),
            "the collapse button is on the tab-strip row: {strip:?}"
        );

        // One click closes it, and it asks the driver to remember that.
        let actions = press_region(&mut workbench, &data, 120, 38, "sidebar.toggle");
        assert_eq!(actions, vec![WbAction::SetPreferences]);
        assert!(!workbench.sidebar_visible);
        let rows = workbench.render(&data, 120, 38);
        assert!(!plain(&rows).contains("最近"), "{}", plain(&rows));
        // …and the closed rail leaves its edge behind: the way back is a target
        // in the same column the arrow was in.
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "sidebar.toggle")
            .expect("the expand button");
        assert_eq!(rect.x + rect.w, 120);
        // The edge runs the body *and* the composer band: from under the header
        // down to the footer, so nothing beside the box is bare canvas.
        assert_eq!((rect.y, rect.h), (2, 30), "{rect:?}");
        assert!(plain(&rows).contains('‹'), "{}", plain(&rows));

        // A second click brings it back, with the cursor on the conversation
        // on screen.
        press_region(&mut workbench, &data, 120, 38, "sidebar.toggle");
        assert!(workbench.sidebar_visible);
        let rows = workbench.render(&data, 120, 38);
        assert!(plain(&rows).contains("最近"), "{}", plain(&rows));

        // A left-positioned rail keeps the same bargain: the button is on the
        // rail's own outer edge (column 0) and stays there when it closes.
        workbench.sidebar_position = preferences::SidebarPosition::Left;
        let (rect, _) = {
            workbench.render(&data, 120, 38);
            workbench
                .hits()
                .regions()
                .iter()
                .find(|(_, id)| id == "sidebar.toggle")
                .cloned()
                .expect("the collapse button")
        };
        assert_eq!((rect.x, rect.w), (0, 1), "{rect:?}");
        press_region(&mut workbench, &data, 120, 38, "sidebar.toggle");
        assert!(!workbench.sidebar_visible);
        let rows = workbench.render(&data, 120, 38);
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "sidebar.toggle")
            .cloned()
            .expect("the expand button");
        assert_eq!((rect.x, rect.w), (0, 1), "{rect:?}");
        let strip = crate::utils::strip_ansi_codes(&rows[2]);
        assert!(
            strip.starts_with('›'),
            "the expand button is on the tab-strip row: {strip:?}"
        );
    }
    /// The page keys and the arrows are the transcript's, with the rail on
    /// screen or off it; the rail's own list pages behind `shift+pageUp/Down`,
    /// and the wheel over it is the pointer's spelling of the same thing.
    #[test]
    fn the_page_keys_scroll_the_transcript_and_shift_pages_the_rail() {
        // A rail whose list is longer than its window: without one, paging has
        // nowhere to go and the assertion would prove nothing. Twelve
        // conversations in a ten-row window.
        let data = demo::workspaces();
        let (mut workbench, _rows) = frame(&data, 120, 16);
        workbench.sidebar_visible = true;
        let slot = workbench.panel.index();
        workbench.panel_scroll[slot] = 0;

        for key in ["pageUp", "up"] {
            let actions = workbench.handle(WbEvent::Key(key.into()), &data);
            assert!(
                actions
                    .iter()
                    .any(|action| matches!(action, WbAction::Scroll(_) | WbAction::LoadOlder)),
                "{key} is the transcript's key: {actions:?}"
            );
        }
        let scrolled = workbench.chat_scroll;
        assert!(scrolled > 0, "pageUp left the newest row in place");
        assert_eq!(
            workbench.panel_scroll[slot], 0,
            "the rail's list is not the page keys' to move"
        );
        workbench.handle(WbEvent::Key("pageDown".into()), &data);
        assert!(workbench.chat_scroll < scrolled, "pageDown came back");

        // `shift+pageUp`/`shift+pageDown` page the rail: the window moves, the
        // cursor does not, and the transcript stays where it was.
        let cursor = workbench.sidebar_index;
        let chat = workbench.chat_scroll;
        workbench.handle(WbEvent::Key("shift+pageDown".into()), &data);
        let paged = workbench.panel_scroll[slot];
        assert!(paged > 0, "shift+pageDown moved the rail's window");
        assert_eq!(workbench.sidebar_index, cursor, "the cursor stayed");
        assert_eq!(workbench.chat_scroll, chat, "the transcript stayed");
        workbench.handle(WbEvent::Key("shift+pageUp".into()), &data);
        assert_eq!(workbench.panel_scroll[slot], 0, "and back up");

        // The wheel *over the rail* still moves the rail: that is a pointer
        // aimed at that list, not a key that has to mean one thing everywhere.
        let (x, y) = (110, 6);
        workbench.handle(
            WbEvent::Mouse(mouse::MouseEvent {
                kind: mouse::MouseKind::WheelDown,
                x,
                y,
                shift: false,
                alt: false,
                ctrl: false,
            }),
            &data,
        );
        assert!(
            workbench.panel_scroll[slot] > 0,
            "the wheel over the rail scrolls it"
        );
    }

    fn roll(
        workbench: &mut Workbench,
        data: &WorkbenchData,
        kind: mouse::MouseKind,
        x: u16,
        y: u16,
    ) {
        workbench.handle(
            WbEvent::Mouse(mouse::MouseEvent {
                kind,
                x,
                y,
                shift: false,
                alt: false,
                ctrl: false,
            }),
            data,
        );
    }

    /// A conversation as the app builds one: the real transcript renderer, the
    /// real fold rows, the rows a session paints.
    fn rendered_chat(turns: usize) -> crate::components::chat_area::ChatArea {
        use crate::components::chat_area::{ChatArea, ChatMessage, ChatRole, ToolStatus};
        let mut chat = ChatArea::new(layout::chat_inner(120), None);
        for turn in 0..turns {
            chat.add_message(ChatMessage::new(
                format!("u{turn}"),
                ChatRole::User,
                &format!("第 {turn} 轮：这一层重试为什么不直接拿掉？"),
            ));
            let mut call = ChatMessage::new(
                format!("t{turn}"),
                ChatRole::Tool,
                &format!("test result: ok. {} passed\nsecond line of output", turn),
            );
            call.name = Some("shell".into());
            call.tool = Some(format!("call{turn}"));
            call.tool_args = Some(
                serde_json::json!({ "command": format!("cargo test -p parser --turn {turn}") })
                    .to_string(),
            );
            call.tool_status = Some(ToolStatus::Complete);
            chat.add_message(call);
            chat.add_message(ChatMessage::new(
                format!("a{turn}"),
                ChatRole::Assistant,
                &format!("第 {turn} 轮：上游会在 45 秒静默断开，这一层把它挡在界面之外。"),
            ));
        }
        chat
    }

    /// The workbench's view of a live transcript, rebuilt the way `Live::data`
    /// does it after the app has changed something.
    fn chat_data(
        chat: &mut crate::components::chat_area::ChatArea,
        revision: u64,
    ) -> WorkbenchData {
        let mut data = demo::chat();
        data.messages = chat.render_all_shared(layout::chat_inner(120));
        data.row_stops = chat.row_stops();
        data.revision = revision;
        data
    }

    /// Opening a row and then rolling down goes *down*.
    ///
    /// A click that opens a `▸ 4 tool calls` row leaves the cursor standing on
    /// it, and the rows it unfolded arrive with the next frame: the window has
    /// to stay where the reader put it (the anchor) and then keep travelling
    /// towards the tail with the wheel. It used to come back to the opened row
    /// instead, which is the jump this pins.
    #[test]
    fn rolling_down_past_a_row_the_reader_opened_keeps_going_down() {
        let mut chat = rendered_chat(8);
        let mut data = chat_data(&mut chat, 1);
        let mut workbench = workbench();
        workbench.render(&data, 120, 28);
        // Walk up into the transcript, a paint per turn like the driver does.
        for _ in 0..8 {
            roll(&mut workbench, &data, mouse::MouseKind::WheelUp, 40, 12);
            workbench.render(&data, 120, 28);
        }
        let opened_at = workbench.chat_scroll;
        assert!(opened_at > 0, "the wheel walked up the transcript");

        // The pointer opens the first row on screen, exactly as a click does.
        let target = workbench
            .hits()
            .regions()
            .iter()
            .filter(|(_, id)| id.starts_with("chat.row."))
            .map(|(_, id)| id.clone())
            .next()
            .expect("a transcript row on screen");
        let actions = click_region(&mut workbench, &data, 120, 28, &target);
        let mut opened = false;
        for action in actions {
            if let WbAction::ToggleChatRow(row) = action {
                chat.toggle_row(row);
                opened = true;
            }
        }
        assert!(opened, "the click asked for the row to open");
        // The rows it unfolded arrive with the next frame (see `Live::data`).
        data = chat_data(&mut chat, 2);
        workbench.render(&data, 120, 28);
        let after_open = workbench.chat_scroll;
        assert!(
            after_open > opened_at,
            "opening a row above the tail keeps the reader's rows: {after_open} after {opened_at}"
        );

        // Now roll the other way: every turn moves the window towards the tail
        // and the frame leaves it there.
        let mut last = workbench.chat_scroll;
        for turn in 0..24 {
            roll(&mut workbench, &data, mouse::MouseKind::WheelDown, 40, 12);
            workbench.render(&data, 120, 28);
            assert!(
                workbench.chat_scroll <= last,
                "turn {turn} came back up: {} after {last}",
                workbench.chat_scroll
            );
            last = workbench.chat_scroll;
        }
        assert_eq!(workbench.chat_scroll, 0, "the wheel reached the tail");
    }

    /// End the burst in progress, the way a reader who stops, aims and rolls
    /// again does it.
    fn pause_between_bursts(workbench: &mut Workbench) {
        workbench.wheel_burst = workbench.wheel_burst.map(|burst| WheelBurst {
            at: Instant::now() - WHEEL_BURST_GAP - Duration::from_millis(50),
            ..burst
        });
    }

    /// A burst belongs to the surface it began over. A terminal reports a fling
    /// (or a free-spinning wheel) as a long run of wheel events, and they follow
    /// the pointer: crossing the divider mid-fling handed the rest of the
    /// gesture to the rail, whose list then walked under a hand that never aimed
    /// at it.
    #[test]
    fn a_wheel_burst_keeps_scrolling_the_conversation_it_began_over() {
        let data = scrollable_chat(80);
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let slot = workbench.panel.index();

        roll(&mut workbench, &data, mouse::MouseKind::WheelUp, 40, 15);
        let scrolled = workbench.chat_scroll;
        assert!(scrolled > 0, "the wheel over the conversation scrolls it");

        // The pointer is over the rail now; the burst is still the one that
        // began in the conversation, so the rail's list stays put.
        roll(&mut workbench, &data, mouse::MouseKind::WheelUp, 110, 15);
        assert_eq!(
            workbench.panel_scroll[slot], 0,
            "the burst did not hand the rail its tail"
        );
        assert!(
            workbench.chat_scroll > scrolled,
            "the burst kept scrolling the conversation"
        );
    }

    /// The same rule the other way: a burst that began over the rail scrolls the
    /// rail even after the pointer leaves it.
    #[test]
    fn a_wheel_burst_keeps_scrolling_the_rail_it_began_over() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let slot = workbench.panel.index();

        roll(&mut workbench, &data, mouse::MouseKind::WheelDown, 110, 15);
        let scrolled = workbench.panel_scroll[slot];
        assert!(scrolled > 0, "the wheel over the rail scrolls it");

        roll(&mut workbench, &data, mouse::MouseKind::WheelDown, 40, 15);
        assert_eq!(
            workbench.chat_scroll, 0,
            "the conversation did not take the burst over"
        );
        assert!(
            workbench.panel_scroll[slot] > scrolled,
            "the rail kept scrolling"
        );
    }

    /// Stop, aim, roll again: a silence longer than the burst gap is a new
    /// gesture, and it scrolls whatever the pointer is over by then.
    #[test]
    fn a_new_wheel_burst_follows_the_pointer() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let slot = workbench.panel.index();

        roll(&mut workbench, &data, mouse::MouseKind::WheelDown, 40, 15);
        pause_between_bursts(&mut workbench);
        roll(&mut workbench, &data, mouse::MouseKind::WheelDown, 110, 15);
        assert!(
            workbench.panel_scroll[slot] > 0,
            "the new burst scrolled the rail under the pointer"
        );
    }
    /// The wheel is the reader aiming somewhere else, the same as `↑`/`↓`: the
    /// transcript keeps going the way the hand rolls it.
    ///
    /// A stop the cursor once stood on used to be chased back into view on
    /// *every* frame — the frame cannot tell a cursor that moved from one that
    /// stayed — so a reader who opened a `▸ 3 tool calls` row near the top and
    /// then rolled down watched the page jump back up to that row instead of
    /// towards the tail.
    #[test]
    fn the_wheel_does_not_chase_a_row_the_cursor_once_stood_on() {
        use crate::components::chat_area::{RowAction, RowStop};
        let mut data = scrollable_chat(80);
        data.row_stops = vec![RowStop {
            row: 4,
            start: 0,
            end: 9,
            action: RowAction::Process { msg: 1 },
            expanded: false,
        }];
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // Roll up to the row and click it: the pointer names the row, which
        // leaves the cursor standing on it (`chat.row.4`).
        for _ in 0..20 {
            roll(&mut workbench, &data, mouse::MouseKind::WheelUp, 40, 15);
        }
        workbench.render(&data, 120, 38);
        assert!(
            workbench.chat_scroll > 20,
            "the wheel walked up the transcript"
        );
        click_region(&mut workbench, &data, 120, 38, "chat.row.4");
        assert_eq!(workbench.chat_index, Some(0), "the click left a cursor");

        // Now roll the other way. Each turn moves the band towards the tail and
        // the frame leaves it there: `chat_scroll` is rows up from the tail, so
        // it only falls. A chase shows up as a rise.
        let mut last = workbench.chat_scroll;
        for turn in 0..20 {
            roll(&mut workbench, &data, mouse::MouseKind::WheelDown, 40, 15);
            workbench.render(&data, 120, 38);
            assert!(
                workbench.chat_scroll <= last,
                "turn {turn} scrolled back up: {} after {last}",
                workbench.chat_scroll
            );
            last = workbench.chat_scroll;
        }
        assert_eq!(workbench.chat_scroll, 0, "the wheel reached the tail");
    }

    /// Output that arrives at the tail does not drag the page to a row the
    /// cursor was left standing on either.
    ///
    /// Following the tail is the reader's decision (`ScrollState::observe`), and
    /// a highlight nobody moved is not a reason to revise it: a long enough
    /// append used to push the cursor row above the window and the frame then
    /// pulled the whole transcript back up to it.
    /// The conversation band's rows as the frame painted them, with the two
    /// badges (`↑ 更早`, `↓ 新输出`) left out: they describe where the window is,
    /// and are not part of what the reader is reading.
    fn band_rows(frame: &str) -> Vec<String> {
        let lines: Vec<&str> = frame.lines().collect();
        let rule = lines
            .iter()
            .position(|line| line.starts_with('─'))
            .expect("the header rule");
        lines[rule + 1..]
            .iter()
            .take_while(|line| !line.starts_with('╭'))
            .filter(|line| !line.contains("更早") && !line.contains("新输出"))
            // The rail's own column is beside the transcript, not part of it.
            .map(|line| line.split('│').next().unwrap_or("").trim_end().to_string())
            .filter(|line| !line.is_empty())
            .collect()
    }

    /// The rows two frames painted in the same place. The band's last row is
    /// left out of the comparison: output that arrives below puts the `↓ 新输出`
    /// badge there, which is the point rather than a move.
    fn assert_page_held(before: &[String], after: &[String], what: &str) {
        let kept = before.len().min(after.len()).saturating_sub(1);
        assert!(
            kept >= 10,
            "too few rows to compare ({what}): {before:?} vs {after:?}"
        );
        assert_eq!(after[..kept], before[..kept], "{what}");
    }

    /// A transcript whose height changes under a reader who is *reading* keeps
    /// that reader's rows where they are.
    ///
    /// `chat_scroll` is a distance from the tail, so a row that arrives or
    /// leaves anywhere below the window drags the whole page with it: a run
    /// still streaming slides the rows up under the pointer, and a reply whose
    /// work folds into one summary row (or a burst of calls collapsing) drops
    /// the page back down onto the rows above — which is the "it comes back to
    /// that block" a reader scrolling through an opened `▸ 4 tool calls` row
    /// sees. The window is a place in the conversation, not a distance from its
    /// end.
    #[test]
    fn a_transcript_that_changes_height_leaves_the_readers_rows_alone() {
        let data = scrollable_chat(120);
        let (mut workbench, _rows) = frame(&data, 120, 24);
        workbench.set_chat_scroll(70);
        let before = band_rows(&plain(&workbench.render(&data, 120, 24)));
        // `line 36`, not `line 35`: the `↑ 更早` marker takes the window's oldest
        // row (the newest one is what must never be dropped), so a scrolled
        // window starts one row closer to the tail than its offset alone says.
        assert!(
            before[0].contains("line 36"),
            "the band starts there: {before:?}"
        );

        // New output arrives at the tail: eight rows nobody asked to see yet.
        let mut grown: Vec<String> = data.messages.to_vec();
        grown.extend((120..128).map(|n| format!("line {n}")));
        let mut grown_data = data.clone();
        grown_data.messages = grown.into();
        grown_data.revision += 1;
        let after = band_rows(&plain(&workbench.render(&grown_data, 120, 24)));
        assert_page_held(&before, &after, "the appended rows slid the page");

        // …and a reply below settles: its work folds into one summary row, so
        // the transcript is eight rows shorter.
        let mut shrunk: Vec<String> = data.messages.iter().take(112).cloned().collect();
        shrunk.push("▸ 8 tool calls · 2 thoughts".into());
        let mut shrunk_data = data.clone();
        shrunk_data.messages = shrunk.into();
        shrunk_data.revision += 1;
        let after = band_rows(&plain(&workbench.render(&shrunk_data, 120, 24)));
        assert_page_held(&before, &after, "the fold dropped the page");
    }

    /// A page of older rows arriving above the window (`↑ 更早`) is the one
    /// change that happens *above* the reader: the rows they are reading keep
    /// their place on screen, with the new ones above them.
    #[test]
    fn a_page_of_older_rows_prepended_keeps_the_readers_rows() {
        let data = scrollable_chat(80);
        let (mut workbench, _rows) = frame(&data, 120, 24);
        // Parked above the ceiling, so the `↑ 更早` marker is up in *both*
        // frames: the marker takes the window's oldest row, and a comparison
        // that turned it on between the two frames would move the page by that
        // row and say the prepend did it.
        workbench.set_chat_scroll(80 - workbench.chat_window - 4);
        let before = band_rows(&plain(&workbench.render(&data, 120, 24)));
        assert!(before[0].contains("line 5"), "{before:?}");

        let mut prepended: Vec<String> = (0..10).map(|n| format!("old {n}")).collect();
        prepended.extend(data.messages.iter().cloned());
        let mut older = data.clone();
        older.messages = prepended.into();
        older.revision += 1;
        let after = band_rows(&plain(&workbench.render(&older, 120, 24)));
        assert_page_held(&before, &after, "the older page moved the reader");
    }

    #[test]
    fn streaming_output_does_not_chase_a_cursor_left_behind() {
        use crate::components::chat_area::{RowAction, RowStop};
        let mut data = scrollable_chat(80);
        data.row_stops = vec![RowStop {
            row: 70,
            start: 0,
            end: 9,
            action: RowAction::Process { msg: 1 },
            expanded: false,
        }];
        let (mut workbench, _rows) = frame(&data, 120, 38);
        click_region(&mut workbench, &data, 120, 38, "chat.row.70");
        assert_eq!(workbench.chat_index, Some(0), "the click left a cursor");
        // The frame the click produced, as the driver paints it.
        workbench.render(&data, 120, 38);
        assert_eq!(workbench.chat_scroll, 0, "and the tail stayed the tail");

        // Enough new rows to push the cursor's row off the top of the band.
        let mut grown: Vec<String> = data.messages.to_vec();
        grown.extend((80..120).map(|n| format!("line {n}")));
        data.messages = grown.into();
        data.revision += 1;
        workbench.render(&data, 120, 38);
        assert_eq!(
            workbench.chat_scroll, 0,
            "the tail kept following its own output"
        );
    }

    /// `tab` still brings a stop it walked to into view: the reveal is the
    /// cursor's, not the frame's.
    #[test]
    fn tab_reveals_the_stop_it_walked_to() {
        use crate::components::chat_area::{RowAction, RowStop};
        let mut data = scrollable_chat(80);
        data.row_stops = vec![RowStop {
            row: 4,
            start: 0,
            end: 9,
            action: RowAction::Process { msg: 1 },
            expanded: false,
        }];
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(workbench.chat_scroll, 0, "the tail is where a frame starts");

        // The one stop in the conversation is far above the band: the frame the
        // key produced has to bring it into view, or the highlight lands where
        // nobody can see it.
        workbench.handle(WbEvent::Key("tab".into()), &data);
        let rows = workbench.render(&data, 120, 38);
        let painted: Vec<String> = rows
            .iter()
            .map(|row| crate::utils::strip_ansi_codes(row))
            .collect();
        assert!(
            painted.iter().any(|row| row.contains("line 4")),
            "the cursor's row is on screen: {painted:?}"
        );
        // And the frame after it belongs to the reader again: the offset it
        // settled on stays put instead of being chased again.
        let settled = workbench.chat_scroll;
        workbench.render(&data, 120, 38);
        assert_eq!(workbench.chat_scroll, settled);
    }

    /// A conversation taller than the band, with a link every `every` rows — so
    /// a window can be parked where there are stops above it, on it and below
    /// it, which is the only place the `tab` walk's anchoring shows.
    fn linked_chat(rows: usize, every: usize) -> WorkbenchData {
        let mut data = demo::chat();
        data.messages = (0..rows)
            .map(|n| {
                if n % every == 0 {
                    let href = format!("https://e.example/{n}");
                    format!("row {n}: {}", md_link(&href, &format!("link {n}")))
                } else {
                    format!("row {n}")
                }
            })
            .collect::<Vec<_>>()
            .into();
        data.row_stops.clear();
        data
    }

    /// `tab` belongs to the window the reader is looking at: with the transcript
    /// scrolled into history, the first press puts the cursor on the stop *on
    /// screen*, not on the conversation's first link two thousand rows above —
    /// which is where the page used to jump.
    #[test]
    fn tab_starts_from_the_window_the_reader_scrolled_to() {
        let data = linked_chat(60, 20);
        let (mut workbench, _rows) = frame(&data, 120, 24);
        // Park the window so it holds the middle link only.
        let offset = data.messages.len() - 30;
        workbench.set_chat_scroll(offset);
        let rows = workbench.render(&data, 120, 24);
        let text = plain(&rows);
        assert!(text.contains("link 20"), "the window holds it: {text}");
        assert!(
            !text.contains("link 0"),
            "the first link is above it: {text}"
        );
        assert!(
            !text.contains("link 40"),
            "the last one is below it: {text}"
        );
        // The first press lands on the stop the window shows…
        assert_eq!(
            workbench.handle(WbEvent::Key("tab".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.chat_index, Some(1), "the window's first stop");
        // …and leaves the page where the reader put it: a stop already on
        // screen is not a reason to move anything.
        workbench.render(&data, 120, 24);
        assert_eq!(workbench.chat_scroll, offset);
    }

    /// The press that steps off the window's edge takes the page with it: a stop
    /// below the window is revealed on the last readable row, and one above it
    /// on the first — a highlight nobody can see is not a cursor.
    #[test]
    fn tab_reveals_the_stop_it_steps_onto_outside_the_window() {
        let data = linked_chat(60, 20);
        let (mut workbench, _rows) = frame(&data, 120, 24);
        let band = workbench.chat_window;
        workbench.set_chat_scroll(data.messages.len() - 30);
        workbench.render(&data, 120, 24);
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(workbench.chat_index, Some(1));
        // Down to the link below the window: the page follows it to the bottom.
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(workbench.chat_index, Some(2));
        let rows = workbench.render(&data, 120, 24);
        let text = plain(&rows);
        assert!(text.contains("link 40"), "the cursor is on screen: {text}");
        assert_eq!(
            workbench.chat_scroll,
            data.messages.len() - (40 + 2),
            "the revealed row is the last one the window can read"
        );
        // Back up to the link above the window: the page follows it to the top,
        // which is where that stop was anyway — it must not drop a screen
        // further and bury the rows just above it.
        workbench.handle(WbEvent::Key("shift+tab".into()), &data);
        assert_eq!(workbench.chat_index, Some(1));
        workbench.handle(WbEvent::Key("shift+tab".into()), &data);
        assert_eq!(workbench.chat_index, Some(0));
        let rows = workbench.render(&data, 120, 24);
        let text = plain(&rows);
        assert!(text.contains("link 0"), "the cursor is on screen: {text}");
        assert_eq!(
            workbench.chat_scroll,
            data.messages.len() - band,
            "the revealed row is the window's first one"
        );
    }

    /// A scroll moves the aim as well as the page: the key path drops the cursor
    /// it scrolled away from, and the next `tab` starts from the window again
    /// rather than from a stop nobody can see.
    #[test]
    fn tab_starts_from_the_window_after_a_scroll_took_the_cursor_away() {
        let data = linked_chat(60, 20);
        let (mut workbench, _rows) = frame(&data, 120, 24);
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(workbench.chat_index, Some(2), "the tail window's only stop");
        workbench.render(&data, 120, 24);
        // A page up takes the window above the link the cursor stood on.
        workbench.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(workbench.chat_index, None);
        // …and the press after it anchors on the window the reader is on now.
        workbench.handle(WbEvent::Key("tab".into()), &data);
        let (start, end) = workbench.chat_shown_rows(data.messages.len());
        let rows = [0, 20, 40];
        let expected = rows
            .iter()
            .position(|row| *row >= start && *row < end)
            .or_else(|| rows.iter().position(|row| *row >= start))
            .unwrap_or(rows.len() - 1);
        assert_eq!(workbench.chat_index, Some(expected));
    }

    /// A backwards press with no cursor starts at the window's bottom edge: the
    /// newest stop the reader can see, not the top of the conversation. `tab`
    /// and `shift+tab` are the two ends of one walk, and a reader who has not
    /// placed the cursor yet means "from where I am reading".
    #[test]
    fn shift_tab_starts_the_walk_at_the_window_bottom_edge() {
        let data = linked_chat(60, 20);
        // Links sit on rows 0, 20 and 40. The transcript opens on its tail, so
        // the first window ends below the last link.
        let (mut workbench, _rows) = frame(&data, 120, 24);
        assert_eq!(workbench.chat_index, None, "nothing has been walked yet");
        let (_, end) = workbench.chat_shown_rows(data.messages.len());
        assert!(end < 60, "the window is the tail: end {end}");

        assert_eq!(
            workbench.handle(WbEvent::Key("shift+tab".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.selected_stop_row(&data),
            Some(40),
            "a backwards press with no cursor starts at the newest stop above the window's end"
        );
        // …and the walk goes on from there rather than starting over.
        workbench.handle(WbEvent::Key("shift+tab".into()), &data);
        assert_eq!(workbench.selected_stop_row(&data), Some(20));

        // The same rule after a scroll took the cursor away: the walk anchors on
        // the window the reader is on now, not on the one they left.
        workbench.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(workbench.chat_index, None, "the scroll dropped the cursor");
        workbench.handle(WbEvent::Key("shift+tab".into()), &data);
        let (start, end) = workbench.chat_shown_rows(data.messages.len());
        let landed = workbench
            .selected_stop_row(&data)
            .expect("the backwards press placed the cursor");
        let expected = [0, 20, 40]
            .into_iter()
            .rfind(|row| *row < end)
            .unwrap_or(40);
        assert_eq!(
            landed, expected,
            "the last stop above the window's bottom edge ({start}..{end})"
        );
    }

    /// The frame that followed the press is the only one: a reader who parks the
    /// window somewhere else afterwards keeps it there.
    #[test]
    fn the_revealed_cursor_does_not_drag_the_window_back() {
        let data = linked_chat(60, 20);
        let (mut workbench, _rows) = frame(&data, 120, 24);
        let band = workbench.chat_window;
        workbench.handle(WbEvent::Key("tab".into()), &data);
        assert_eq!(workbench.chat_index, Some(2));
        workbench.render(&data, 120, 24);
        let parked = data.messages.len() - 12;
        workbench.set_chat_scroll(parked);
        let rows = workbench.render(&data, 120, 24);
        let text = plain(&rows);
        assert!(!text.contains("link 40"), "the window stayed up: {text}");
        assert_eq!(
            workbench.chat_scroll,
            parked.min(data.messages.len() - band),
            "the highlight did not pull the page back"
        );
    }

    /// The rail names the keys it answers, whether or not the reader is
    /// "in" it: every one of them is behind `shift`, so the row is how that is
    /// learned without a manual.
    #[test]
    fn the_rail_names_the_keys_it_answers() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let rows = workbench.render(&data, 120, 38);
        // The footer is the rail's own last row and not a click target: a
        // reader aiming at a hint must not open the conversation that used to
        // be painted there.
        let footer = rows
            .iter()
            .position(|row| crate::utils::strip_ansi_codes(row).contains("shift+↑↓"))
            .expect("the rail's footer");
        let hint = crate::utils::strip_ansi_codes(&rows[footer]);
        assert!(hint.contains("shift+↑↓ 选择"), "{hint}");
        assert!(hint.contains("shift+pg↑↓ 翻页"), "{hint}");
        // The rail is the one band the reader resizes, so a part that does not
        // fit is dropped whole rather than cut: at its narrowest (30 columns)
        // the step hint is the one left, and nothing is sliced mid-chord.
        workbench.sidebar_w = layout::SIDEBAR_MIN;
        let narrow = plain(&workbench.render(&data, 120, 38));
        assert!(narrow.contains("shift+↑↓ 选择"), "{narrow}");
        assert!(
            !narrow.contains("shift+pg↑↓") && !narrow.contains("ctrl+1/2"),
            "a part that does not fit is dropped, not cut: {narrow}"
        );
        // Nothing on that row is a click target.
        assert!(
            workbench
                .hits()
                .regions()
                .iter()
                .all(|(rect, _)| rect.y as usize != footer),
            "nothing is clickable on the hint row"
        );
        // The rail promises two tabs and nothing else: 文件 is its own panel
        // now, so no tab key walks onto it and no footer claims a tree key here.
        // (The header names the door; the strip does not.)
        assert!(!hint.contains('⌫'), "{hint}");
        let recent = plain(&workbench.render(&data, 120, 38));
        assert!(!recent.contains("› 文件"), "{recent}");
    }

    #[test]
    fn a_narrow_terminal_has_no_sidebar_but_the_panel_command_reaches_it() {
        let data = demo::workspaces();
        let (mut workbench, rows) = frame(&data, 70, 24);
        let text = plain(&rows);
        assert!(!text.contains("最近"), "no sidebar at 70 columns: {text}");
        assert!(workbench
            .hits()
            .regions()
            .iter()
            .all(|(_, id)| !id.starts_with("sidebar.")));

        let outcome = workbench.surface_command("/recent", &data);
        assert_eq!(outcome, VerbOutcome::Done { notice: None });
        // The full-screen panel is now the surface: it carries the same two
        // tabs the rail does, starting on 最近.
        let text = plain(&workbench.render(&data, 70, 24));
        assert!(text.contains("最近"), "{text}");
        assert!(
            text.contains("future-os"),
            "a workspace in the list: {text}"
        );
    }

    #[test]
    fn the_wheel_scrolls_and_reaching_the_top_asks_for_older_rows() {
        let data = scrollable_chat(60);
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let wheel = |kind| mouse::MouseEvent {
            kind,
            x: 10,
            y: 12,
            shift: false,
            alt: false,
            ctrl: false,
        };
        // The wheel moves three rows and reports the gesture; the app uses it
        // to know the reader is scrolling, not to move anything itself.
        assert_eq!(
            workbench.handle(WbEvent::Mouse(wheel(mouse::MouseKind::WheelDown)), &data),
            vec![WbAction::Scroll(3)]
        );
        assert_eq!(
            workbench.handle(WbEvent::Mouse(wheel(mouse::MouseKind::WheelUp)), &data),
            vec![WbAction::Scroll(-3)]
        );
        // Enough wheel-up gestures reach the top of what is loaded — the oldest
        // row on the band's first line, and no further — and the next one asks
        // for a page above it.
        for _ in 0..16 {
            workbench.handle(WbEvent::Mouse(wheel(mouse::MouseKind::WheelUp)), &data);
        }
        assert_eq!(
            workbench.chat_scroll,
            data.messages.len() - workbench.chat_window,
            "the wheel stops at the oldest row, not past it"
        );
        assert_eq!(
            workbench.handle(WbEvent::Mouse(wheel(mouse::MouseKind::WheelUp)), &data),
            vec![WbAction::LoadOlder]
        );
    }

    #[test]
    fn the_tick_drives_the_spinner_without_touching_the_data() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let before = workbench.render(&data, 120, 38);
        assert!(workbench.handle(WbEvent::Tick, &data).is_empty());
        let after = workbench.render(&data, 120, 38);
        assert_eq!(before.len(), after.len());
        // The spinner glyph is one of the frames, at the activity row.
        let activity = plain(&after)
            .lines()
            .nth(35)
            .unwrap_or_default()
            .to_string();
        assert!(
            widgets::SPINNER
                .iter()
                .any(|glyph| activity.contains(glyph)),
            "{activity}"
        );
        assert_eq!(data.activity.kind, ActivityKind::Thinking);
    }

    #[test]
    fn sub_sessions_toggle_without_switching_and_only_visible_rows_are_targets() {
        let mut data = demo::chat();
        data.sessions[1].parent_id = Some("s1".into());
        data.sessions[3].parent_id = Some("s1".into());
        data.sessions[4].parent_id = Some("s2".into());
        let (mut wb, rows) = frame(&data, 132, 32);
        assert!(plain(&rows).contains("+2"));
        assert_eq!(wb.session_beside(&data, 1).as_deref(), Some("s3"));
        let enter = WbEvent::Key("enter".into());
        assert_eq!(wb.handle(enter.clone(), &data), [WbAction::Redraw]);
        let text = plain(&wb.render(&data, 132, 32));
        assert!(
            text.contains("−2") && text.contains("├─ +1") && text.contains("└─ "),
            "{text}"
        );
        assert_eq!(wb.session_beside(&data, 1).as_deref(), Some("s2"));
        assert_eq!(
            wb.step_session(1, &data),
            [WbAction::SwitchSession("s2".into())]
        );
        assert_eq!(wb.session_beside(&data, 1).as_deref(), Some("s4"));
        assert_eq!(
            click_region(&mut wb, &data, 132, 32, "sidebar.children.1"),
            [WbAction::Redraw]
        );
        assert_eq!(
            click_region(&mut wb, &data, 132, 32, "sidebar.row.2"),
            [WbAction::SwitchSession("s5".into())]
        );
        assert_eq!(
            click_region(&mut wb, &data, 132, 32, "sidebar.children.0"),
            [WbAction::Redraw]
        );
        assert_eq!(wb.sidebar_index, 0);
        assert_eq!(wb.session_beside(&data, 1).as_deref(), Some("s3"));
        assert_eq!(
            click_region(&mut wb, &data, 132, 32, "sidebar.row.0"),
            [WbAction::SwitchSession("s1".into())]
        );
        data.input.text = "keep typing".into();
        assert_eq!(
            wb.handle(enter, &data),
            [WbAction::Submit("keep typing".into())]
        );
        assert_eq!(wb.session_beside(&data, 1).as_deref(), Some("s3"));
        assert!(wb.folded_workspaces().is_empty());
    }

    #[test]
    fn sub_sessions_in_a_narrow_panel_use_the_painted_fold_control() {
        let mut data = demo::chat();
        data.sessions[1].parent_id = Some("s1".into());
        let (mut wb, _) = frame(&data, 68, 24);
        wb.overlay = Some(Overlay::PanelFull);
        assert_eq!(
            click_region(&mut wb, &data, 68, 24, "sidebar.children.0"),
            [WbAction::Redraw]
        );
        assert_eq!(wb.overlay, Some(Overlay::PanelFull));
        assert_eq!(
            click_region(&mut wb, &data, 68, 24, "sidebar.row.1"),
            [WbAction::SwitchSession("s2".into())]
        );
        assert_eq!(wb.overlay, None);
    }

    #[test]
    fn a_click_on_a_session_row_opens_it() {
        let mut data = demo::chat();
        data.sessions.push(SessionRow {
            id: "s9".into(),
            title: "another conversation".into(),
            workspace: "~/x".into(),
            age: "4d".into(),
            current: false,
            parent_id: None,
            streaming: false,
            created_at_ms: 0,
            pinned: false,
        });
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.panel = PanelId::Recent;
        workbench.render(&data, 120, 38);
        let (rect, _) = workbench
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "sidebar.row.0")
            .cloned()
            .expect("a session row");
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: rect.x + 1,
            y: rect.y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let actions = workbench.handle(WbEvent::Mouse(press), &data);
        assert_eq!(actions, vec![WbAction::SwitchSession("s1".into())]);
    }

    /// Submit a draft through the surface, the way the driver does: the app
    /// applies the edit, then the surface sees the new text.
    fn submit_draft(
        workbench: &mut Workbench,
        data: &mut WorkbenchData,
        text: &str,
    ) -> Vec<WbAction> {
        data.input.text = text.into();
        data.input.cursor = text.len();
        workbench.handle(WbEvent::Key("enter".into()), data)
    }

    /// While a compaction runs, `enter` on a prompt still sends it: the agent
    /// keeps it in the session's queue and runs it once the checkpoint lands,
    /// which is what makes writing during a long summary possible at all.
    #[test]
    fn enter_sends_a_prompt_while_a_compaction_holds_the_session() {
        let mut data = demo::chat();
        data.compacting = true;
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let actions = submit_draft(&mut workbench, &mut data, "hello");
        assert_eq!(
            actions,
            vec![WbAction::Submit("hello".into())],
            "the prompt goes out; the agent queues it behind the summary"
        );
    }

    #[test]
    fn typing_a_menu_command_opens_it_instead_of_prompting_the_agent() {
        let mut data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // `/model` used to be sent to the agent as the prompt text, which is
        // why no menu ever opened from the input box.
        let actions = submit_draft(&mut workbench, &mut data, "/model");
        assert_eq!(workbench.overlay, Some(Overlay::Picker(PickerKind::Model)));
        // The draft is cleared and nothing is submitted.
        assert_eq!(
            actions,
            vec![
                WbAction::EditInput {
                    text: String::new(),
                    cursor: 0
                },
                WbAction::Redraw,
            ]
        );
        for (command, kind) in [
            ("/theme", PickerKind::Theme),
            ("/sessions", PickerKind::Sessions),
        ] {
            let mut data = demo::chat();
            let (mut workbench, _rows) = frame(&data, 120, 38);
            submit_draft(&mut workbench, &mut data, command);
            assert_eq!(workbench.overlay, Some(Overlay::Picker(kind)), "{command}");
        }
        // A markdown-ish prompt that starts with a slash is still a prompt.
        let mut data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            submit_draft(&mut workbench, &mut data, "/etc/hosts 里少了一行"),
            vec![WbAction::Submit("/etc/hosts 里少了一行".into())]
        );
        // A word after a chooser's verb is that chooser's search line, not a
        // detached argument: the picker claims the line, so `/model Qwen` opens
        // the model list filtered to it instead of half-applying an id nobody
        // reads.
        let mut data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        submit_draft(&mut workbench, &mut data, "/model Qwen");
        assert_eq!(workbench.overlay, Some(Overlay::Picker(PickerKind::Model)));
        assert_eq!(workbench.picker.query, "Qwen");
    }

    #[test]
    fn the_model_picker_shows_the_models_and_applies_the_row_with_the_slider() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Model, &data);
        let text = plain(&workbench.render(&data, 120, 38));
        // The title, the two lists and the slider are all on screen.
        assert!(text.contains("模型"), "{text}");
        assert!(text.contains("westlakehpc"), "{text}");
        assert!(text.contains("azure"), "{text}");
        assert!(text.contains("推理强度"), "{text}");
        assert!(text.contains("medium"), "the current level: {text}");
        // It opens on the model in force (the demo runs `future/deepseek-flash`).
        assert_eq!(workbench.picker.index, 1);
        assert!(
            text.contains("✓"),
            "the tick marks the row in force: {text}"
        );

        // ↓ lands on Qwen, → raises the reasoning one level, and enter applies
        // both — the model and the effort it will run at.
        workbench.handle(WbEvent::Key("down".into()), &data);
        workbench.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![
                WbAction::SetModel("westlakehpc/Qwen".into()),
                WbAction::SetThinking("high".into()),
            ]
        );
        assert_eq!(workbench.overlay, None, "applying closes the box");
    }

    /// The box's two menu rows open the same pickers `/lang` and `/theme` open,
    /// and closing one lands back on the box — on the row that opened it —
    /// rather than on the conversation underneath.
    #[test]
    fn the_preferences_box_opens_the_language_and_theme_menus() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.open_preferences();

        // `←`/`→` are for the rows that step through their own values; a row
        // that is a menu ignores them, the same way 快捷键 does.
        workbench.preferences_index = preferences::PreferenceRow::Language.index();
        assert!(workbench
            .handle(WbEvent::Key("right".into()), &data)
            .is_empty());
        assert_eq!(workbench.overlay, Some(Overlay::Preferences));

        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Language))
        );
        // It opens on the preference in force (中文) and commits through the
        // same action `/lang` produces.
        assert_eq!(workbench.picker.kind, PickerKind::Language);
        assert_eq!(workbench.picker.index, 1);
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SetLanguage(LanguagePreference::En)]
        );
        assert_eq!(workbench.overlay, Some(Overlay::Preferences));
        assert_eq!(
            workbench.preferences_index,
            preferences::PreferenceRow::Language.index()
        );

        // `esc` on the theme menu is the same return, and the palette it was
        // previewing is restored on the way out.
        workbench.set_language(LanguagePreference::Zh);
        let committed = workbench.palette;
        workbench.preferences_index = preferences::PreferenceRow::Theme.index();
        workbench.handle(WbEvent::Key("enter".into()), &data);
        assert_eq!(workbench.overlay, Some(Overlay::Picker(PickerKind::Theme)));
        workbench.handle(WbEvent::Key("down".into()), &data);
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, Some(Overlay::Preferences));
        assert_eq!(workbench.palette, committed, "the preview was undone");
        assert_eq!(
            workbench.preferences_index,
            preferences::PreferenceRow::Theme.index()
        );
    }

    /// "Restore defaults" is every row above it — the layout, the language and
    /// the palette that follows the terminal again — and the keys stay with the
    /// box instead of being handed to a rail that is no longer up.
    #[test]
    fn restoring_defaults_also_restores_language_and_theme() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.set_theme("dracula");
        workbench.sidebar_position = preferences::SidebarPosition::Left;
        workbench.sidebar_visible = true;
        workbench.open_preferences();
        workbench.preferences_index = preferences::PreferenceRow::Reset.index();

        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![
                WbAction::SetPreferences,
                WbAction::SetLanguage(LanguagePreference::System),
                WbAction::ResetTheme,
            ]
        );
        assert_eq!(workbench.language_pref, LanguagePreference::System);
        assert_eq!(workbench.palette.id, theme::resolve(None).id);
        assert_eq!(
            workbench.sidebar_position,
            preferences::SidebarPosition::Right
        );
        assert!(
            !workbench.sidebar_visible,
            "the shipped layout hides the rail"
        );
    }

    /// The rail's visibility has a row in the box as well as a chord and a
    /// button: a reader whose rail is hidden should not have to know `ctrl+d`.
    #[test]
    fn the_box_can_show_and_hide_the_rail() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.sidebar_visible = true;
        workbench.open_preferences();
        workbench.preferences_index = preferences::PreferenceRow::SidebarVisible.index();

        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SetPreferences]
        );
        assert!(!workbench.sidebar_visible);
        workbench.handle(WbEvent::Key("enter".into()), &data);
        assert!(workbench.sidebar_visible);
    }

    /// The reported bug: `/model` listed `future/deepseek-flash` and
    /// `westlakehpc/deepseek-flash`, and picking the first left the surface on
    /// the second. The row's key was the bare id, and the agent resolves a bare
    /// id against its own order — the user-defined `models.json` entry (the
    /// `westlakehpc` one) before the built-in catalogue — so the row that was
    /// picked and the model that was set were two different models.
    #[test]
    fn a_model_id_two_providers_share_is_applied_as_the_row_names_it() {
        let mut data = demo::chat();
        let mut shared = data.models[0].clone();
        shared.provider = "future".into();
        data.models.insert(0, shared);
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Model, &data);
        // Ordinal 1 is the row in force: the slider takes 0, and the provider
        // headings are not selectable.
        assert_eq!(workbench.picker.index, 1);

        // The other provider's model of the same id is a row of its own, and
        // applying it names that provider — not whichever one the agent found
        // first under the bare id.
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![
                WbAction::SetModel("westlakehpc/deepseek-flash".into()),
                WbAction::SetThinking("medium".into()),
            ]
        );
    }

    #[test]
    fn the_slider_row_applies_the_effort_alone() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Model, &data);
        workbench.handle(WbEvent::Key("up".into()), &data);
        assert_eq!(workbench.picker.index, 0, "the slider is the first row");
        workbench.handle(WbEvent::Key("left".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SetThinking("low".into())]
        );
    }

    /// No session, no request. The agent answers `set_model` and
    /// `set_thinking_level` with "session not found — pass a valid session_id"
    /// when nothing is attached, so a picker opened on the launchpad has to
    /// stage its choice for the session the first message creates instead. The
    /// same two gestures with a session attached keep going over the wire.
    #[test]
    fn a_model_picked_before_any_session_is_staged_not_requested() {
        let data = demo::launchpad();
        assert!(data.session.id.is_empty(), "the launchpad has no session");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        // It still opens on the value in force, exactly like a session's.
        workbench.open_picker(PickerKind::Model, &data);
        assert_eq!(workbench.picker.index, 1);
        workbench.handle(WbEvent::Key("down".into()), &data);
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert_eq!(
            actions,
            vec![
                WbAction::SetPendingModel("westlakehpc/Qwen".into()),
                // The level carried along is the one the slider stands on, which
                // a fresh launchpad put at the agent's own starting level.
                WbAction::SetPendingThinking("default".into()),
            ],
            "the row and the level it will run at, staged"
        );
        assert_eq!(workbench.overlay, None, "applying still closes the box");

        // The slider alone is staged too — that is the row that produced
        // "Could not set thinking: session not found" before.
        workbench.open_picker(PickerKind::Model, &data);
        workbench.handle(WbEvent::Key("up".into()), &data);
        workbench.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SetPendingThinking("off".into())]
        );

        // Nothing on either road may reach the agent: no request can be built
        // from what a launchpad picker returns.
        workbench.open_picker(PickerKind::Model, &data);
        workbench.handle(WbEvent::Key("down".into()), &data);
        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        for action in &actions {
            assert!(
                !matches!(
                    action,
                    WbAction::SetModel(_) | WbAction::SetThinking(_) | WbAction::Command(_)
                ),
                "a launchpad pick must not send anything: {action:?}"
            );
        }

        // …and with a session attached the same gestures are the wire calls
        // they always were.
        let chat = demo::chat();
        let (mut workbench, _rows) = frame(&chat, 120, 38);
        workbench.open_picker(PickerKind::Model, &chat);
        workbench.handle(WbEvent::Key("down".into()), &chat);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &chat),
            vec![
                WbAction::SetModel("westlakehpc/Qwen".into()),
                WbAction::SetThinking("medium".into()),
            ]
        );
    }

    #[test]
    fn escape_cancels_the_model_picker_without_changing_anything() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Model, &data);
        workbench.handle(WbEvent::Key("down".into()), &data);
        workbench.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("escape".into()), &data),
            vec![WbAction::Redraw],
            "nothing is applied: no SetModel and no SetThinking"
        );
        assert_eq!(workbench.overlay, None);
        // …and the surface still paints the model that is actually in force.
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("deepseek-flash"), "{text}");
    }

    #[test]
    fn the_theme_picker_previews_on_move_and_escape_restores_what_was_there() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(workbench.palette.id, FUTURE_DARK.id);
        workbench.open_picker(PickerKind::Theme, &data);
        let text = plain(&workbench.render(&data, 120, 38));
        // All six names, and the one in force is ticked.
        for name in [
            "Dark",
            "Light",
            "One Dark",
            "One Light",
            "High Contrast",
            "Dracula",
        ] {
            assert!(text.contains(name), "{name} missing: {text}");
        }
        assert!(text.contains("✓"), "{text}");
        assert_eq!(workbench.picker.index, 0, "opens on the current theme");

        // Moving the highlight previews the palette the row names…
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(workbench.palette.id, "light");
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(workbench.palette.id, "one-dark");
        // …while the `✓` stays on what the reader actually has, not on the
        // preview: a menu that ticks its own highlight would claim a choice the
        // reader has not made.
        let view = workbench.picker.view(&data, workbench.committed_theme());
        let ticked: Vec<&str> = view
            .rows
            .iter()
            .filter_map(|row| match row {
                crate::workbench::picker::PickerRow::Item {
                    key, current: true, ..
                } => Some(key.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ticked, vec!["dark"]);
        // …and escape puts back what was there when the box opened.
        assert_eq!(
            workbench.handle(WbEvent::Key("escape".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.palette.id, FUTURE_DARK.id);
        assert_eq!(workbench.overlay, None);

        // Enter commits: the palette stays and the app is told to persist it.
        workbench.open_picker(PickerKind::Theme, &data);
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SetTheme("light".into())]
        );
        assert_eq!(workbench.palette.id, "light");
        assert_eq!(workbench.overlay, None);
    }

    #[test]
    fn the_sessions_picker_switches_on_enter_and_on_a_click() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Sessions, &data);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("修复 parser 的 off-by-one"), "{text}");
        assert!(text.contains("future-os"), "the workspace column: {text}");
        assert!(text.contains("2m"), "the relative age: {text}");
        assert_eq!(workbench.picker.index, 0, "opens on the current session");
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SwitchSession("s2".into())]
        );
        assert_eq!(workbench.overlay, None);

        // A pointer has no second enter: the click moves and applies in one go.
        workbench.open_picker(PickerKind::Sessions, &data);
        let actions = click_region(&mut workbench, &data, 120, 38, "picker.row.2");
        assert_eq!(actions, vec![WbAction::SwitchSession("s3".into())]);
        assert_eq!(workbench.overlay, None);
    }

    #[test]
    fn a_click_on_a_model_row_completes_the_choice() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Model, &data);
        // Row 2 in the picker's own numbering: the slider, deepseek-flash, Qwen.
        let actions = click_region(&mut workbench, &data, 120, 38, "picker.row.2");
        assert_eq!(
            actions,
            vec![
                WbAction::SetModel("westlakehpc/Qwen".into()),
                WbAction::SetThinking("medium".into()),
            ]
        );
        assert_eq!(workbench.overlay, None);
    }

    #[test]
    fn a_click_outside_the_picker_dismisses_it_and_keeps_the_previous_theme() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Theme, &data);
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(workbench.palette.id, "light");
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: 1,
            y: 1,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert_eq!(
            workbench.handle(WbEvent::Mouse(press), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay, None);
        assert_eq!(
            workbench.palette.id, FUTURE_DARK.id,
            "the preview was undone"
        );
    }

    #[test]
    fn every_picker_keeps_the_frame_the_terminal_size() {
        for kind in PickerKind::ALL {
            for (w, h) in [(120u16, 38u16), (88, 24), (60, 12), (24, 8), (1, 1)] {
                let data = demo::chat();
                let (mut workbench, _rows) = frame(&data, w, h);
                workbench.open_picker(kind, &data);
                let rows = workbench.render(&data, w, h);
                assert_eq!(rows.len(), h as usize, "{kind:?} {w}x{h}");
                for row in &rows {
                    assert_eq!(ansi::width(row), w as usize, "{kind:?} {w}x{h}: {row:?}");
                }
            }
        }
    }

    /// The whole path a pasted picture takes: the journal row's attachment
    /// becomes the picture's own name in the transcript, and that name is the
    /// stop that opens it — end to end, in one test.
    ///
    /// Nothing is drawn inline. The conversation is text, and a picture is what
    /// the preview box shows; a click on the name (or `tab` + `enter` on it) is
    /// what asks for that box.
    #[test]
    fn a_pasted_picture_is_a_linked_name_and_nothing_else() {
        use crate::terminal_image::{CapabilitiesGuard, ImageProtocol};
        // An image-capable terminal changes nothing: there is no slot to fill.
        let _caps = CapabilitiesGuard::pin(ImageProtocol::Kitty);
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot.png");
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\n").unwrap();

        let messages = crate::session_rows::rows_to_messages(
            &[serde_json::json!({
                "id": "u1",
                "role": "user",
                "blocks": [{"kind": "text", "text": "look at this"}],
                "metadata": {"attachments": [
                    {"kind": "image", "path": shot.to_string_lossy(), "name": "shot.png"},
                ]},
            })],
            Language::En,
        );
        let width = layout::chat_inner(120);
        let mut chat = crate::components::chat_area::ChatArea::new(width, None);
        for message in messages {
            chat.add_message(message);
        }
        let mut data = demo::chat();
        data.session.cwd = dir.path().to_string_lossy().into();
        data.session.id = "s-picture".into();
        data.revision = 7;
        data.messages = chat.render_all_shared(width);
        data.row_stops = chat.row_stops();

        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert!(
            workbench.image_requests.is_empty(),
            "the conversation paints no bitmap"
        );
        // The name is one row under the message it came with — no blank block
        // between them — and it is a link to the file.
        let caption_row = data
            .messages
            .iter()
            .position(|row| crate::utils::strip_ansi_codes(row).contains("shot.png"))
            .unwrap_or_else(|| panic!("the caption is painted: {:?}", data.messages));
        let spans = workbench.link_spans(&data);
        let span = spans
            .iter()
            .position(|span| span.row == caption_row)
            .unwrap_or_else(|| panic!("the caption is a target: {spans:?}"));
        assert_eq!(
            spans[span].target,
            links::LinkTarget::File(shot.to_string_lossy().into())
        );
        // A click on it opens the preview box: the picture is one click away,
        // not on screen already — and it steps through this conversation's
        // pictures (`PreviewChatFile`), not the folder they were written to.
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, &format!("chat.link.{span}")),
            vec![WbAction::PreviewChatFile(shot.to_string_lossy().into())]
        );
        assert!(
            !workbench
                .hits()
                .regions()
                .iter()
                .any(|(_, region)| region.starts_with("chat.picture.")),
            "there is no picture block to aim at"
        );
    }

    /// The transmitted-image book is bounded, and what it evicts is deleted
    /// rather than left on screen.
    #[test]
    fn transmitted_pictures_are_evicted_oldest_first() {
        let mut painted = PaintedImages::default();
        for index in 0..(MAX_PAINTED_IMAGES as u32) {
            assert!(painted.remember(index as u64, index + 1).is_empty());
        }
        let evicted = painted.remember(999, 1000);
        assert_eq!(evicted, vec![1], "the first transmission is given up");
        assert!(!painted.ids.contains_key(&0));
        assert_eq!(painted.take(999), Some(1000));
        assert_eq!(painted.take(999), None);
    }

    /// The preview box names the picture and keeps the frame's size invariant at
    /// every terminal size. A picture is either placed by the terminal's image
    /// protocol — never drawn as half blocks, which is a mosaic of the thing the
    /// reader opened — or named plainly with the reason it cannot be shown.
    #[test]
    fn the_preview_box_paints_the_picture_and_stays_in_the_frame() {
        use crate::terminal_image::{CapabilitiesGuard, ImageProtocol, TerminalCapabilities};
        // The protocol is part of what is being asserted, so this test owns the
        // cache instead of inheriting whatever a sibling left in it.
        let caps = CapabilitiesGuard::pin(ImageProtocol::None);
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        for (w, h) in [(120u16, 38u16), (88, 24), (60, 16), (24, 8), (1, 1)] {
            let (mut workbench, _rows) = frame(&data, w, h);
            workbench.overlay = Some(Overlay::FilePreview);
            let rows = workbench.render(&data, w, h);
            assert_eq!(rows.len(), h as usize, "{w}x{h}");
            for row in &rows {
                assert_eq!(ansi::width(row), w as usize, "{w}x{h}: {row:?}");
            }
        }

        // A terminal with the kitty graphics protocol gets the picture: the box
        // asks for a placement over its own content area and draws no pixels of
        // its own.
        let kitty = TerminalCapabilities {
            images: ImageProtocol::Kitty,
            true_color: true,
            ..TerminalCapabilities::default()
        };
        caps.install(kitty);
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        let rows = workbench.render(&data, 120, 38);
        let text = plain(&rows);
        assert!(text.contains("design.png"), "{text}");
        assert!(text.contains("96×64"), "the title names the size: {text}");
        assert!(!text.contains('▀'), "no half-block mosaic: {text}");
        let request = workbench
            .image_requests
            .first()
            .map(|placed| placed.request)
            .expect("a kitty terminal is asked to place the picture");
        assert!(request.columns > 0 && request.rows > 0, "{request:?}");
        assert_eq!(
            request.crop,
            (0, 0, 96, 64),
            "at 1x the whole picture is transmitted"
        );

        // Zooming says so, so `+` is visible before the picture grows, and the
        // window is what gets transmitted.
        workbench.handle(WbEvent::Key("+".into()), &data);
        let rows = workbench.render(&data, 120, 38);
        assert!(plain(&rows).contains("2x"), "{}", plain(&rows));
        let zoomed = workbench
            .image_requests
            .first()
            .map(|placed| placed.request)
            .expect("still placed");
        assert!(
            zoomed.crop.2 - zoomed.crop.0 < 96 || zoomed.crop.3 - zoomed.crop.1 < 64,
            "a zoomed window is a crop of the picture: {zoomed:?}"
        );

        // iTerm2's protocol is supported too; it is the same request, painted
        // as an inline PNG by the driver rather than as a Kitty placement.
        caps.install(TerminalCapabilities {
            images: ImageProtocol::Iterm2,
            true_color: true,
            ..TerminalCapabilities::default()
        });
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        workbench.render(&data, 120, 38);
        assert!(
            !workbench.image_requests.is_empty(),
            "iTerm2 is a graphics protocol, not a fallback"
        );

        // Sixel — Windows Terminal's protocol — asks for the same placement;
        // the driver is what turns it into a DCS image instead of a PNG.
        caps.install(TerminalCapabilities {
            images: ImageProtocol::Sixel,
            true_color: true,
            ..TerminalCapabilities::default()
        });
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        let rows = workbench.render(&data, 120, 38);
        assert!(
            !workbench.image_requests.is_empty(),
            "sixel places the bitmap rather than describing it"
        );
        assert!(!plain(&rows).contains('▀'), "and never as a mosaic");

        // A terminal without the protocol gets the facts and an honest
        // sentence, and still no mosaic.
        caps.install(TerminalCapabilities::default());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("design.png"), "{text}");
        assert!(text.contains("96×64"), "{text}");
        assert!(
            text.contains("cannot show pictures") || text.contains("不能显示图片"),
            "{text}"
        );
        assert!(!text.contains('▀'), "{text}");
        assert!(workbench.image_requests.is_empty());
    }

    /// A code preview is painted in the palette's token colours — a keyword is
    /// not body text — and switching to a light palette changes them with it,
    /// because the classifier names tokens rather than colours.
    #[test]
    fn the_preview_box_colours_code_in_the_palette_in_force() {
        let mut data = demo::chat();
        let path = "src/main.rs";
        let source = "pub fn main() { let s = \"hi\"; } // done";
        data.preview = Some(state::PreviewView::Text {
            path: path.into(),
            lines: syntax::highlight(path, source).into(),
            truncated: false,
        });
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        let frame = workbench.render(&data, 120, 38);
        // The frame still obeys its own contract: exact rows of exact columns,
        // with the styled runs inside them.
        assert_eq!(frame.len(), 38);
        for row in &frame {
            assert_eq!(ansi::width(row), 120, "{row:?}");
        }
        let painted = frame.join("\n");
        let dark = workbench.palette;
        // A run is "in colour C": the foreground escape that opens it. The
        // reset that closes it is the renderer's business, not this test's.
        let in_colour = |colour: u8, run: &str| format!("\u{1b}[38;5;{colour}m{run}");
        assert!(
            painted.contains(&in_colour(dark.purple, "pub")),
            "a keyword wears the keyword colour: {painted}"
        );
        assert!(
            painted.contains(&in_colour(dark.green, "\"hi\"")),
            "a string wears the string colour: {painted}"
        );
        assert!(
            painted.contains(&in_colour(dark.muted, "// done")),
            "a comment is muted: {painted}"
        );
        assert!(
            !painted.contains(&in_colour(dark.purple, "main")),
            "a called name is not a keyword: {painted}"
        );

        // A light theme has its own keyword colour, and the same text follows it.
        workbench.set_theme("light");
        let light = workbench.palette;
        let painted = workbench.render(&data, 120, 38).join("\n");
        assert_ne!(light.purple, dark.purple, "the two themes differ");
        assert!(
            painted.contains(&in_colour(light.purple, "pub")),
            "{painted}"
        );
        // The text itself is untouched: colour is the only difference.
        assert!(plain(&workbench.render(&data, 120, 38)).contains(source));
    }

    /// A preview whose bytes could not be read says why, in the reader's
    /// language, instead of painting an empty box.
    #[test]
    fn a_preview_that_could_not_load_explains_itself() {
        let mut data = demo::chat();
        data.preview = Some(state::PreviewView::Unavailable {
            path: "/tmp/nothing.bin".into(),
            reason: "permission denied".into(),
        });
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::FilePreview);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("nothing.bin"), "{text}");
        assert!(text.contains("没有可预览的内容"), "{text}");
        assert!(text.contains("permission denied"), "{text}");
    }

    #[test]
    fn the_picker_filters_as_it_is_typed_and_enter_applies_the_match() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Sessions, &data);
        for ch in "mobile".chars() {
            workbench.handle(WbEvent::Key(ch.to_string()), &data);
        }
        let rows = workbench.render(&data, 120, 38);
        let text = plain(&rows);
        assert!(text.contains("mobile 恢复会话"), "{text}");
        // The check is on the box, not the frame: the header above it names the
        // conversation the picker was opened from, which is the same title the
        // filtered row wears.
        let box_top = rows
            .iter()
            .position(|row| crate::utils::strip_ansi_codes(row).contains('╭'))
            .expect("the picker is painted");
        let listed = plain(&rows[box_top..]);
        assert!(
            !listed.contains("修复 parser 的 off-by-one"),
            "filtered out: {listed}"
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SwitchSession("s3".into())]
        );
    }

    #[test]
    fn the_theme_cycles_through_the_whole_catalogue() {
        let mut workbench = workbench();
        assert_eq!(workbench.palette.id, FUTURE_DARK.id);
        // Every built-in in turn, wrapping back to the default.
        let mut seen = vec![workbench.palette.id];
        for _ in 1..PALETTES.len() {
            seen.push(workbench.cycle_theme());
        }
        assert_eq!(seen.len(), PALETTES.len());
        assert_eq!(seen[1], "light");
        assert_eq!(workbench.cycle_theme(), FUTURE_DARK.id);
        // Setting by id accepts the shared catalogue's spelling and the one
        // workbench builds wrote before it.
        assert!(workbench.set_theme("dracula"));
        assert_eq!(workbench.palette.id, "dracula");
        assert!(workbench.set_theme("future-light"));
        assert_eq!(workbench.palette.id, "light");
        assert!(!workbench.set_theme("nope"), "an unknown id is refused");
        assert_eq!(workbench.palette.id, FUTURE_DARK.id);
    }

    #[test]
    fn the_theme_picker_scrolls_to_the_last_of_the_catalogue() {
        // 22 palettes, more than a short terminal can show at once: the window
        // follows the highlight, so the last entry has to be reachable and the
        // `✓` has to stay on what the reader actually has.
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 20);
        workbench.open_picker(PickerKind::Theme, &data);
        for _ in 1..PALETTES.len() {
            workbench.handle(WbEvent::Key("down".into()), &data);
        }
        assert_eq!(workbench.palette.id, "vesper");
        let text = plain(&workbench.render(&data, 120, 20));
        assert!(text.contains("Vesper"), "the last row: {text}");
        assert!(
            !text.contains("Dark"),
            "the window scrolled past the first row: {text}"
        );
        assert_eq!(
            workbench.committed_theme(),
            "dark",
            "still the reader's own"
        );
    }

    #[test]
    fn every_palette_paints_a_whole_frame() {
        // A palette is data, and there are 22 of them now: one whose colours
        // broke a row (a wrong width, a background that swallowed the padding)
        // would otherwise only show up on the reader's own screen.
        let data = demo::chat();
        let mut workbench = workbench();
        for palette in PALETTES {
            assert!(
                workbench.set_theme(palette.id),
                "{} is not selectable",
                palette.id
            );
            let rows = workbench.render(&data, 120, 38);
            assert_eq!(rows.len(), 38, "{} row count", palette.id);
            for (index, row) in rows.iter().enumerate() {
                assert_eq!(
                    crate::utils::visible_width(row),
                    120,
                    "{} row {index}: {row:?}",
                    palette.id
                );
            }
        }
    }

    #[test]
    fn a_paste_is_an_edit_and_never_a_key() {
        let data = demo::launchpad();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        let actions = workbench.handle(WbEvent::Paste("粘贴的文本".into()), &data);
        let editor = edited(&actions).expect("a paste is an edit");
        assert_eq!(editor.text(), "粘贴的文本");
        assert_eq!(editor.cursor(), "粘贴的文本".len());
    }

    #[test]
    fn quit_is_reachable_from_the_surface_and_from_inside_an_overlay() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+x".into()), &data),
            vec![WbAction::Quit]
        );
        // Inside the palette every other key belongs to the palette, and escape
        // is its way out — but quitting still has to work: a modal that ate the
        // quit chord would leave a signal as the only exit, and a signalled TUI
        // is the exit that cannot hand the terminal back cleanly.
        workbench.handle(WbEvent::Key("/".into()), &data);
        assert!(workbench.overlay.is_some());
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+x".into()), &data),
            vec![WbAction::Quit]
        );
        workbench.overlay = Some(Overlay::Help);
        assert_eq!(
            workbench.handle(WbEvent::Key("ctrl+x".into()), &data),
            vec![WbAction::Quit]
        );
    }

    /// The interrupt chord belongs to the run, not to the exit: a modal that
    /// swallowed nothing still must not turn `ctrl+c` into a quit, or the one
    /// key the reader presses to stop a turn would drop them out of the surface.
    #[test]
    fn the_interrupt_chord_is_not_the_exit() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        assert!(!workbench
            .handle(WbEvent::Key("ctrl+c".into()), &data)
            .contains(&WbAction::Quit));
        workbench.overlay = Some(Overlay::Help);
        assert!(!workbench
            .handle(WbEvent::Key("ctrl+c".into()), &data)
            .contains(&WbAction::Quit));
    }

    // ─── language ──────────────────────────────────────────────────────────

    /// The whole surface is the promise: the same data, the same size, one
    /// language and then the other. What must not change is under the chrome —
    /// the conversation, the ids, the numbers.
    #[test]
    fn the_chrome_switches_language_and_the_content_does_not() {
        let data = demo::chat();
        let mut workbench = Workbench::new();
        workbench.set_language(LanguagePreference::Zh);
        let zh = plain(&workbench.render(&data, 120, 38));
        assert!(zh.contains("最近"), "{zh}");
        assert!(zh.contains("新会话"), "{zh}");

        workbench.set_language(LanguagePreference::En);
        let en = plain(&workbench.render(&data, 120, 38));
        assert!(en.contains("Recent"), "{en}");
        assert!(en.contains("New Chat"), "{en}");
        assert!(!en.contains("最近"), "no Chinese tab left: {en}");

        // The demo's own session title is content, not chrome: it stays.
        assert!(zh.contains("修复 parser 的 off-by-one"));
        assert!(en.contains("修复 parser 的 off-by-one"));
    }

    /// `LanguagePreference::System` is not a third bundle: it resolves to one of
    /// the two, so the frame shows a language rather than a placeholder.
    #[test]
    fn the_system_preference_resolves_to_a_bundle() {
        let mut workbench = Workbench::new();
        workbench.set_language(LanguagePreference::System);
        assert_eq!(workbench.lang, LanguagePreference::System.resolve());
        assert_eq!(workbench.lang.code(), workbench.lang.code());
        // …and an explicit choice overrides whatever the locale said.
        workbench.set_language(LanguagePreference::En);
        assert_eq!(workbench.lang, Language::En);
    }

    /// `/lang` opens a picker whose rows are the wire values, and picking one
    /// hands the driver a `SetLanguage` to resolve and persist.
    #[test]
    fn the_language_picker_applies_a_preference() {
        let data = demo::chat();
        let mut workbench = Workbench::new();
        // Pinned, so the box's own words are the ones asserted below rather than
        // whatever this machine's locale resolves `system` to.
        workbench.set_language(LanguagePreference::Zh);

        // The preferences box is its listed door (`ctrl+q`), so the menu does
        // not reprint it — and a typed `/lang` opens the same box the row does.
        assert!(!COMMANDS.iter().any(|(command, _)| *command == "/lang"));
        assert!(TYPED_ONLY.iter().any(|(command, _)| *command == "/lang"));
        let actions = workbench.handle(WbEvent::Key("/".into()), &data);
        assert_eq!(actions, vec![WbAction::Redraw]);
        for ch in "lang".chars() {
            workbench.handle(WbEvent::Key(ch.to_string()), &data);
        }
        assert!(
            workbench
                .palette_selection(&data)
                .is_none_or(|row| row.command() != "/lang"),
            "the menu does not offer the box's own row"
        );
        workbench.overlay = None;

        workbench.open_picker(PickerKind::Language, &data);
        let text = plain(&workbench.render(&data, 120, 38));
        assert!(text.contains("语言"), "the title is in the box: {text}");
        assert!(text.contains("跟随系统"), "{text}");
        assert!(text.contains("中文") && text.contains("English"), "{text}");

        // It opens on the row in force (中文, the second row); step to English
        // and apply it.
        assert_eq!(workbench.picker.index, 1);
        workbench.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(
            workbench.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::SetLanguage(LanguagePreference::En)]
        );
        assert_eq!(workbench.overlay, None, "applying closes the box");
    }

    #[test]
    fn rebound_context_keys_and_a_released_mouse_still_reach_the_surface() {
        let mut data = demo::chat();
        let mut workbench = Workbench::new();
        workbench.render(&data, 120, 38);
        assert!(workbench
            .hits()
            .regions()
            .iter()
            .any(|(_, id)| id.starts_with("sidebar.tab.")));

        workbench
            .keys
            .bind(preferences::Action::Queue, "alt+q")
            .unwrap();
        assert_eq!(
            workbench.handle(WbEvent::Key("alt+q".into()), &data),
            vec![WbAction::OpenQueue]
        );

        data.mouse_capture = false;
        let before = workbench.scroll.offset;
        assert!(workbench
            .handle(
                WbEvent::Mouse(mouse_at(mouse::MouseKind::WheelUp, 20)),
                &data
            )
            .is_empty());
        assert_eq!(workbench.scroll.offset, before);
    }

    /// The picker marks the preference in force, not the bundle it resolved to:
    /// a reader on `system` must not be told they chose Chinese.
    #[test]
    fn the_language_picker_ticks_the_preference_not_the_bundle() {
        let data = demo::chat();
        let mut workbench = Workbench::new();
        workbench.set_language(LanguagePreference::Zh);
        workbench.open_picker(PickerKind::Language, &data);
        let view = workbench.picker.view(&data, workbench.committed_theme());
        let current: Vec<&str> = view
            .rows
            .iter()
            .filter_map(|row| match row {
                PickerRow::Item {
                    key, current: true, ..
                } => Some(key.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(current, vec!["zh"]);
        // …and it opens on that row rather than on the first one.
        assert_eq!(workbench.picker.index, 1);
    }

    /// A point that no region claims, so a click there is the page itself.
    fn empty_point(workbench: &Workbench, w: u16, h: u16) -> Option<(u16, u16)> {
        (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .find(|&(x, y)| workbench.hits().hit(x, y).is_none())
    }

    /// An overlay is a modal surface, not a painting over live controls: a
    /// click on the box is the box's, and a click on the page beyond it closes
    /// it. Before this, the overlay registered nothing of its own, so a click
    /// on its padding reached the sidebar tab beneath (and, because the
    /// overlay's own handler did not know that id, silently did nothing at all).
    #[test]
    fn an_overlay_absorbs_clicks_on_its_own_surface_and_closes_on_the_page() {
        for overlay in [
            Overlay::Help,
            Overlay::Palette,
            Overlay::Fork,
            Overlay::Worktree,
            Overlay::Git,
            Overlay::Preferences,
        ] {
            let data = demo::chat();
            let mut wb = workbench();
            wb.overlay = Some(overlay);
            wb.render(&data, 120, 38);
            let Some((x, y)) = empty_point(&wb, 120, 38) else {
                continue;
            };
            wb.handle(
                WbEvent::Mouse(mouse::MouseEvent {
                    kind: mouse::MouseKind::Press,
                    x,
                    y,
                    shift: false,
                    alt: false,
                    ctrl: false,
                }),
                &data,
            );
            assert_eq!(
                wb.overlay, None,
                "{overlay:?}: clicking the page at ({x},{y}) must close it"
            );
        }

        let data = demo::chat();
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Help);
        wb.render(&data, 120, 38);
        let surface = workbench_surface(&wb);
        wb.handle(
            WbEvent::Mouse(mouse::MouseEvent {
                kind: mouse::MouseKind::Press,
                x: surface.x + surface.w / 2,
                y: surface.y + surface.h / 2,
                shift: false,
                alt: false,
                ctrl: false,
            }),
            &data,
        );
        assert_eq!(
            wb.overlay,
            Some(Overlay::Help),
            "a click on the box itself must not dismiss it"
        );
    }

    /// `down` moves the highlight one *row down the screen*, not one record.
    ///
    /// A record is one line of data, but the box wraps by width: a real fork
    /// point's text (a whole user message) does not fit on one row, so one
    /// index step moved the marker two rows and the entries looked skipped.
    /// The same shape had two more traps: the worktree list marked the
    /// *current* checkout with the arrow (so it had no visible selection at
    /// all), and the diff navigator drew its arrow from the file whose patch
    /// had loaded rather than from the cursor, so `down` looked dead until
    /// the reload came back.
    #[test]
    fn an_overlay_moves_the_highlight_one_visible_row_per_step() {
        fn row_of(wb: &Workbench, id: &str) -> Option<u16> {
            wb.hits()
                .regions()
                .iter()
                .find(|(_, known)| known == id)
                .map(|(rect, _)| rect.y)
        }

        // A realistic list: whole user messages, long worktrees, long names.
        let mut data = demo::chat();
        data.fork_points = (0..6)
            .map(|index| state::ForkPoint {
                id: format!("e{index}"),
                // Alternating: the picker lists questions and answers alike.
                role: if index % 2 == 0 {
                    state::ForkRole::User
                } else {
                    state::ForkRole::Assistant
                },
                text: format!("第 {index} 条消息：把浮层的上下键改成一次一行，并把列表裁成一行"),
            })
            .collect();
        data.worktrees = (0..6)
            .map(|index| state::WorktreeView {
                path: format!("D:/future-os/.worktrees/a-rather-long-worktree-name-{index}"),
                label: format!("feat/a-rather-long-branch-name-{index}"),
                description: format!("第 {index} 个工作区，描述也很长，长到需要换行"),
                current: index == 0,
            })
            .collect();
        data.diff = Some(state::DiffView {
            files: (0..6)
                .map(|index| diff_review::DiffFile {
                    path: format!("tui/src/workbench/a/deeply/nested/module_name_{index}.rs"),
                    status: "M".into(),
                })
                .collect(),
            ..state::DiffView::default()
        });

        for overlay in [Overlay::Fork, Overlay::Worktree, Overlay::Diff] {
            let mut wb = workbench();
            wb.overlay = Some(overlay);
            // Files first in the diff, so the marker is the file navigator.
            wb.diff_patch_focus = false;
            let mut painted = Vec::new();
            for _ in 0..4 {
                wb.handle(WbEvent::Key("down".into()), &data);
                let index = wb.workflow_index;
                let rows = wb.render(&data, 100, 30);
                let y = row_of(&wb, &format!("workflow.row.{index}"))
                    .or_else(|| row_of(&wb, &format!("diff.file.{index}")))
                    .unwrap_or_else(|| panic!("{overlay:?}: no row for record {index}"));
                let marked = crate::utils::strip_ansi_codes(&rows[y as usize]).contains('›');
                assert!(
                    marked,
                    "{overlay:?}: record {index} sits on row {y} without the marker:\n{}",
                    plain(&rows)
                );
                painted.push(y);
            }
            for pair in painted.windows(2) {
                let step = pair[1] - pair[0];
                assert_eq!(
                    step, 1,
                    "{overlay:?}: one `down` moved the highlight {step} rows (rows {painted:?})"
                );
            }
        }
    }

    /// The repository panel's list pans with the arrows and `0` is its left
    /// edge; `tab` hands the keys to the patch, where the same arrows scroll it
    /// a row and `home` still means the first row of the list.
    #[test]
    fn the_repository_list_pans_and_its_cursor_jumps_home() {
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Git);
        workbench.render(&data, 120, 38);

        // The arrows pan the list one step at a time…
        assert_eq!(
            workbench.handle(WbEvent::Key("right".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("right".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.git_list_x, GIT_HSCROLL_STEP * 2);
        // …and `0` is the left edge of the pane that holds the keys.
        assert_eq!(
            workbench.handle(WbEvent::Key("0".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.git_list_x, 0, "`0` is the list's left edge");

        // `tab` moves the keys to the patch: the arrows scroll it a row and
        // leave the list where it was.
        assert_eq!(
            workbench.handle(WbEvent::Key("tab".into()), &data),
            vec![WbAction::Redraw]
        );
        assert!(workbench.git_detail_focus);
        workbench.overlay_scroll = 2;
        assert_eq!(
            workbench.handle(WbEvent::Key("up".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay_scroll, 1, "one row a press");
        assert_eq!(workbench.git_list_x, 0, "and the list stays where it was");

        // Back on the list, `home` takes the first selectable row rather than
        // whatever index the cursor was left on.
        workbench.handle(WbEvent::Key("tab".into()), &data);
        let git = data.git.as_ref().expect("the fixture has a repository");
        workbench.workflow_index = git.last().expect("a selectable row");
        let first = git.first().expect("a selectable row");
        assert_ne!(first, workbench.workflow_index, "the fixture has two rows");
        assert_eq!(
            workbench.handle(WbEvent::Key("home".into()), &data),
            vec![WbAction::SelectGit(first)]
        );
        assert_eq!(workbench.workflow_index, first);

        // A key the panel does not own is not an edit and not a selection.
        assert!(workbench
            .handle(WbEvent::Key("f5".into()), &data)
            .is_empty());
        assert_eq!(workbench.overlay, Some(Overlay::Git), "and it stays open");
    }

    /// The working-tree review has one door now: `d` in the repository browser.
    ///
    /// It used to be `/diff` as well, which was a second name for what the 改动
    /// tab already holds — and the palette then advertised two ways into the
    /// same worktree. The box itself is unchanged: same loader, same `r`.
    #[test]
    fn the_git_panel_opens_the_diff_review_on_d() {
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Git);
        assert_eq!(
            workbench.handle(WbEvent::Key("d".into()), &data),
            vec![WbAction::OpenDiff]
        );
        // …and the palette no longer offers the verb, so a reader cannot learn a
        // second name for it.
        assert!(!workbench
            .palette_rows(&data)
            .iter()
            .any(|row| row.command() == "/diff"));
        let keys: Vec<&str> = COMMANDS.iter().map(|(command, _)| *command).collect();
        assert!(!keys.contains(&"/diff"), "{keys:?}");
    }

    /// An empty section is still a panel. The 改动 and 储藏 tabs of a clean
    /// checkout used to stop after their own four rows, so the conversation
    /// underneath showed through the rest of the box's rectangle.
    #[test]
    fn an_empty_git_section_paints_the_whole_box() {
        for section in [state::GitSection::Stash, state::GitSection::Status] {
            let mut data = demo::chat();
            let mut git = demo::git();
            git.section = section;
            git.rows.clear();
            git.detail.clear();
            data.git = Some(git);

            let mut wb = workbench();
            wb.overlay = Some(Overlay::Git);
            let rows = wb.render(&data, 120, 38);
            let painted: Vec<String> = rows
                .iter()
                .map(|row| crate::utils::strip_ansi_codes(row))
                .collect();
            let bottom = &painted[37];
            assert!(
                bottom.trim_start().starts_with('╰'),
                "{section:?}: the bottom rule owns the last row: {bottom:?}"
            );
            assert!(
                !painted.iter().any(|row| row.contains("41 个用例都过了")),
                "{section:?}: the conversation shows through the panel"
            );
            for row in &painted {
                assert_eq!(
                    crate::workbench::ansi::width(row),
                    120,
                    "{section:?}: a row is the frame's width"
                );
            }
        }
    }

    /// The review surface has the same rule: a clean working tree, or a failed
    /// read, is a panel of the screen's height and not a strip over the chat.
    #[test]
    fn an_empty_diff_paints_the_whole_box() {
        let mut data = demo::chat();
        data.diff = Some(state::DiffView {
            files: Vec::new(),
            patch: String::new(),
            ..state::DiffView::default()
        });
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Diff);
        let rows = wb.render(&data, 120, 38);
        let painted: Vec<String> = rows
            .iter()
            .map(|row| crate::utils::strip_ansi_codes(row))
            .collect();
        let bottom = &painted[37];
        assert!(
            bottom.trim_start().starts_with('╰'),
            "the bottom rule owns the last row: {bottom:?}"
        );
        assert!(
            !painted.iter().any(|row| row.contains("41 个用例都过了")),
            "the conversation shows through the panel"
        );
    }

    /// The `/git` panel is a two-pane browser: tabs, a list whose arrow follows
    /// the cursor, and the selected row's detail. Wide boxes split; a narrow one
    /// switches panes with `tab`, the same way the diff review does.
    #[test]
    fn the_git_panel_paints_tabs_rows_and_the_detail() {
        let mut data = demo::chat();
        data.git = Some(demo::git());

        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        let rows = wb.render(&data, 120, 38);
        for row in &rows {
            assert_eq!(ansi::width(row), 120, "a row is the frame's width");
        }
        let ids: Vec<&str> = wb
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        for tab in 0..4 {
            assert!(ids.contains(&format!("git.tab.{tab}").as_str()), "{ids:?}");
        }
        assert!(ids.contains(&"git.row.0"), "{ids:?}");
        assert!(
            ids.contains(&"git.detail"),
            "the wide layout splits: {ids:?}"
        );
        // The arrow is on the selected row and nowhere else.
        let y = wb
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| *id == "git.row.0")
            .map(|(rect, _)| rect.y)
            .expect("row 0 is painted");
        let painted = crate::utils::strip_ansi_codes(&rows[y as usize]);
        assert!(
            painted.contains('›'),
            "the cursor row is marked: {painted:?}"
        );
        assert!(
            painted.contains("9e4a47d2a"),
            "the commit row names its sha: {painted:?}"
        );
        // The detail pane shows the selected commit.
        assert!(plain(&rows).contains("commit 9e4a47d2a"));

        // Narrow: the list owns the body, and `tab` gives the keys to the patch.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&data, 60, 20);
        let ids: Vec<&str> = wb
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        assert!(ids.contains(&"git.row.0"), "{ids:?}");
        assert!(!ids.contains(&"git.detail"), "one pane at a time: {ids:?}");
        assert_eq!(
            wb.handle(WbEvent::Key("tab".into()), &data),
            vec![WbAction::Redraw]
        );
        assert!(wb.git_detail_focus);
        let rows = wb.render(&data, 60, 20);
        let ids: Vec<&str> = wb
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        assert!(ids.contains(&"git.detail"), "{ids:?}");
        assert!(!ids.contains(&"git.row.0"), "{ids:?}");
        assert!(plain(&rows).contains("commit 9e4a47d2a"));
        // …and the wheel/arrow keys scroll it rather than moving a cursor.
        wb.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(wb.overlay_scroll, 1);
    }

    /// Six sections have to stay visible when the box is narrow: the strip drops
    /// its number prefixes before it drops a tab, because a tab the reader
    /// cannot see is a key nobody presses.
    #[test]
    fn a_narrow_git_box_keeps_every_tab_visible() {
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        let rows = wb.render(&data, 60, 20);
        let text = plain(&rows);
        for label in ["提交", "引用", "改动", "储藏", "工作区", "分支"] {
            assert!(text.contains(label), "`{label}` is missing: {text}");
        }
        assert!(!text.contains("1. 提交"), "the numbers made room: {text}");
        let ids: Vec<&str> = wb
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        for tab in 0..6 {
            assert!(ids.contains(&format!("git.tab.{tab}").as_str()), "{ids:?}");
        }
    }

    /// A row with no object behind it is painted but not selectable, so `enter`
    /// always has something to act on and the detail pane never goes blank on a
    /// row that is only a drawing. The log no longer produces one — every row of
    /// it is a commit — so the rule is exercised with a row of its own, which is
    /// what keeps a section that adds one back from breaking the cursor.
    #[test]
    fn the_git_cursor_steps_over_rows_with_no_object() {
        let mut data = demo::chat();
        let mut git = demo::git();
        let rest = git.rows.split_off(1);
        git.rows.push(state::GitRow {
            key: None,
            columns: Vec::new(),
            prefix: "│ ".into(),
            pieces: Vec::new(),
            kinds: Vec::new(),
        });
        git.rows.extend(rest);
        git.selected = 0;
        data.git = Some(git);

        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.workflow_index = 0;
        assert_eq!(
            wb.handle(WbEvent::Key("down".into()), &data),
            vec![WbAction::SelectGit(2)],
            "row 1 is a drawing, not an object"
        );
        assert_eq!(wb.workflow_index, 2);
        assert_eq!(
            wb.handle(WbEvent::Key("up".into()), &data),
            vec![WbAction::SelectGit(0)]
        );
        // The ends clamp instead of walking off.
        wb.workflow_index = 0;
        assert_eq!(
            wb.handle(WbEvent::Key("up".into()), &data),
            vec![WbAction::SelectGit(0)]
        );
        assert_eq!(
            wb.handle(WbEvent::Key("end".into()), &data),
            vec![WbAction::SelectGit(
                data.git.as_ref().unwrap().rows.len() - 1
            )]
        );
    }

    /// The page keys page the detail pane, not the cursor: in the wide layout the
    /// patch is on screen beside the list, so `pageDown` moves through it while
    /// the arrow stays on its commit, and a scroll never runs past the last
    /// screenful. The narrow layout shows one pane at a time, so the pane holding
    /// the keys is the one that pages.
    #[test]
    fn the_git_page_keys_page_the_detail_pane() {
        let mut data = demo::chat();
        let mut git = demo::git();
        // The demo's own detail fits in the pane; a real commit's does not.
        git.detail = (0..120).map(|line| format!("+line {line}")).collect();
        data.git = Some(git);

        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&data, 120, 38);
        assert!(wb.git_split, "120 columns is the split layout");
        let row = wb.workflow_index;
        let page = wb.list_page.max(1);

        assert_eq!(
            wb.handle(WbEvent::Key("pageDown".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.overlay_scroll, page, "one screenful of the patch");
        assert_eq!(wb.workflow_index, row, "the cursor stays on its commit");
        wb.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(wb.overlay_scroll, 0);

        // The last screenful is the end: paging down there goes nowhere, and one
        // `pageUp` from it comes back a page (a clamped offset that stayed in
        // the state would swallow that press).
        for _ in 0..40 {
            wb.handle(WbEvent::Key("pageDown".into()), &data);
        }
        let end = wb.git_detail_rows - page;
        assert_eq!(
            wb.overlay_scroll, end,
            "the end is one screenful, not blank"
        );
        wb.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(wb.overlay_scroll, end - page);

        // Another row is another document.
        wb.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(wb.overlay_scroll, 0);

        // Narrow: one pane at a time, so the list keeps the page keys while it
        // holds the cursor…
        let mut narrow = workbench();
        narrow.overlay = Some(Overlay::Git);
        narrow.render(&data, 60, 20);
        assert!(!narrow.git_split);
        let action = narrow.handle(WbEvent::Key("pageDown".into()), &data);
        assert!(
            matches!(action.as_slice(), [WbAction::SelectGit(_)]),
            "the list pages, not the patch: {action:?}"
        );
        assert_eq!(narrow.overlay_scroll, 0);
        // …and gives them to the detail once `tab` hands them over.
        narrow.handle(WbEvent::Key("tab".into()), &data);
        narrow.render(&data, 60, 20);
        narrow.handle(WbEvent::Key("pageDown".into()), &data);
        assert!(narrow.overlay_scroll > 0, "the patch pages now");
    }

    /// Every verb the panel advertises: sections are number keys, `enter` means
    /// "open this" by section (a ref filters the log, a file opens in the
    /// preview box, a commit moves the keys to its patch), `y` copies the row,
    /// `r` re-reads and `esc` closes.
    #[test]
    fn the_git_panel_speaks_each_verb_it_hints_at() {
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);

        assert_eq!(
            wb.handle(WbEvent::Key("3".into()), &data),
            vec![WbAction::GitSection(state::GitSection::Status)]
        );
        // The driver installs the section; the tab already showing is not a
        // reload.
        data.git.as_mut().unwrap().section = state::GitSection::Status;
        assert_eq!(
            wb.handle(WbEvent::Key("3".into()), &data),
            Vec::<WbAction>::new(),
            "the tab already showing is not a reload"
        );
        assert_eq!(
            wb.handle(WbEvent::Key("r".into()), &data),
            vec![WbAction::GitRefresh]
        );
        assert_eq!(
            wb.handle(WbEvent::Key("1".into()), &data),
            vec![WbAction::GitSection(state::GitSection::Commits)]
        );
        // The driver installs the section it read, so the following keys answer
        // about the commits tab.
        data.git.as_mut().unwrap().section = state::GitSection::Commits;
        assert_eq!(
            wb.handle(WbEvent::Key("y".into()), &data),
            vec![WbAction::CopyText("9e4a47d2a".into())]
        );
        assert_eq!(
            wb.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::Redraw]
        );
        assert!(wb.git_detail_focus, "enter on a commit opens its patch");
        wb.git_detail_focus = false;
        assert_eq!(
            wb.handle(WbEvent::Key("escape".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.overlay, None);

        // A ref is a filter, a changed file opens in the preview box, and a tag
        // copies without its `refs/tags/` prefix.
        let mut refs = demo::git();
        refs.section = state::GitSection::Refs;
        refs.selected = 0;
        refs.rows = vec![
            state::GitRow {
                key: Some("refs/heads/dev-huichen".into()),
                columns: Vec::new(),
                prefix: "● ".into(),
                pieces: vec!["dev-huichen".into()],
                kinds: vec![state::GitKind::Ref],
            },
            state::GitRow {
                key: Some("refs/tags/v1".into()),
                columns: Vec::new(),
                prefix: String::new(),
                pieces: vec!["tag: v1".into()],
                kinds: vec![state::GitKind::Ref],
            },
        ];
        let mut data = demo::chat();
        data.git = Some(refs);
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        assert_eq!(
            wb.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::GitFilter(Some("refs/heads/dev-huichen".into()))]
        );
        assert_eq!(
            wb.handle(WbEvent::Key("y".into()), &data),
            vec![WbAction::CopyText("dev-huichen".into())]
        );

        let mut status = demo::git();
        status.section = state::GitSection::Status;
        status.selected = 0;
        status.rows = vec![state::GitRow {
            key: Some("tui/src/main.rs".into()),
            columns: Vec::new(),
            prefix: "M ".into(),
            pieces: vec!["tui/src/main.rs".into()],
            kinds: vec![state::GitKind::Plain],
        }];
        let mut data = demo::chat();
        data.git = Some(status);
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        assert_eq!(
            wb.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::PreviewFile("tui/src/main.rs".into())]
        );

        // A filter in force is cleared with `backspace`, not with `esc` (which
        // closes the panel).
        let mut filtered = demo::git();
        filtered.filter = Some("refs/heads/feature".into());
        let mut data = demo::chat();
        data.git = Some(filtered);
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        assert_eq!(
            wb.handle(WbEvent::Key("backspace".into()), &data),
            vec![WbAction::GitFilter(None)]
        );
    }

    /// The tabs and rows are clickable, and a click on a graph continuation does
    /// nothing — a pointer must not be able to put the cursor where the keyboard
    /// refuses to go.
    #[test]
    fn the_git_panel_answers_the_pointer() {
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&data, 120, 38);
        let region = |wb: &Workbench, id: &str| -> (u16, u16) {
            wb.hits()
                .regions()
                .iter()
                .find(|(_, known)| *known == id)
                .map(|(rect, _)| (rect.x + 1, rect.y))
                .unwrap_or_else(|| panic!("no {id} region"))
        };
        let press = |x: u16, y: u16| mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x,
            y,
            shift: false,
            alt: false,
            ctrl: false,
        };

        let (x, y) = region(&wb, "git.tab.3");
        assert_eq!(
            wb.handle(WbEvent::Mouse(press(x, y)), &data),
            vec![WbAction::GitSection(state::GitSection::Stash)]
        );
        wb.overlay = Some(Overlay::Git);
        let (x, y) = region(&wb, "git.row.2");
        assert_eq!(
            wb.handle(WbEvent::Mouse(press(x, y)), &data),
            vec![WbAction::SelectGit(2)]
        );
        wb.overlay = Some(Overlay::Git);
        let (x, y) = region(&wb, "git.row.1");
        assert_eq!(
            wb.handle(WbEvent::Mouse(press(x, y)), &data),
            vec![WbAction::SelectGit(1)],
            "every row of the log carries a commit, so every row takes a click"
        );
        let (x, y) = region(&wb, "git.detail");
        assert_eq!(
            wb.handle(WbEvent::Mouse(press(x, y)), &data),
            vec![WbAction::Redraw]
        );
        assert!(wb.git_detail_focus);

        // A graph continuation is painted as a row but carries no object: a
        // click on it leaves the cursor where it was, so the detail pane keeps
        // describing a row the reader can act on instead of going blank.
        let mut with_drawing = demo::git();
        let rest = with_drawing.rows.split_off(1);
        with_drawing.rows.push(state::GitRow {
            key: None,
            columns: Vec::new(),
            prefix: "│ ".into(),
            pieces: Vec::new(),
            kinds: Vec::new(),
        });
        with_drawing.rows.extend(rest);
        data.git = Some(with_drawing);
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.workflow_index = 0;
        wb.render(&data, 120, 38);
        let (x, y) = region(&wb, "git.row.1");
        assert_eq!(
            wb.handle(WbEvent::Mouse(press(x, y)), &data),
            Vec::<WbAction>::new(),
            "a drawing is not a target"
        );
        assert_eq!(
            wb.workflow_index, 0,
            "the click moved the cursor onto a drawing"
        );
    }

    /// The bottom of the log is not the end of it: `down`, `j`, `pagedown` and
    /// `space` on the last row read the next page instead of stopping, and the
    /// cursor stays on that row so the new rows land under the key that asked.
    /// The same keys are inert when the read said there is nothing older.
    #[test]
    fn the_git_panel_reads_the_next_page_at_the_bottom_of_the_log() {
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        // 80 columns is the single-column layout, where the page keys are the
        // list's: beside a detail pane they page the detail instead (asserted at
        // the end), and `↓`/`space` are what read on.
        wb.render(&data, 80, 38);
        assert!(!wb.git_split, "80 columns is the single-column layout");
        let bottom = data
            .git
            .as_ref()
            .and_then(|git| git.last())
            .expect("the demo log has a last row");
        wb.workflow_index = bottom;

        // The demo log is the whole of its history: the key keeps walking the
        // rows it has (re-reading the last one) and asks for nothing.
        for key in ["down", "j", "pageDown", "space"] {
            let actions = wb.handle(WbEvent::Key(key.into()), &data);
            assert!(
                !actions.contains(&WbAction::GitMore),
                "`{key}` asked for a page the read said does not exist"
            );
            assert_eq!(wb.workflow_index, bottom);
        }

        // The title says the log goes on only while it does — the marker the
        // hint beside the list names.
        let marker = t(wb.lang, Key::GitMore);
        let paints_marker = |wb: &mut Workbench, data: &crate::workbench::state::WorkbenchData| {
            wb.render(data, 80, 38)
                .iter()
                .any(|row| crate::utils::strip_ansi_codes(row).contains(marker))
        };
        assert!(
            !paints_marker(&mut wb, &data),
            "a log that ends where it ends says it goes on"
        );

        data.git.as_mut().expect("the panel").more = true;
        assert!(
            paints_marker(&mut wb, &data),
            "the list title does not say the log goes on"
        );
        wb.overlay = Some(Overlay::Git);
        for key in ["down", "j", "pageDown", "space"] {
            assert_eq!(
                wb.handle(WbEvent::Key(key.into()), &data),
                vec![WbAction::GitMore],
                "`{key}` at the bottom of a page did not read the next one"
            );
            assert_eq!(
                wb.workflow_index, bottom,
                "`{key}` moved the cursor off the row the new page continues"
            );
        }

        // Upwards is still the rows already read: a page key back must not ask
        // the loop for more.
        let up = wb.handle(WbEvent::Key("pageUp".into()), &data);
        assert!(!up.contains(&WbAction::GitMore));
        assert_ne!(wb.workflow_index, bottom, "`pageUp` did not page upwards");

        // Beside the detail, the page keys are the detail's — the panel's own
        // rule — so the log's way on is `↓`/`space` alone.
        wb.workflow_index = bottom;
        wb.render(&data, 120, 38);
        assert!(wb.git_split, "120 columns is the split layout");
        let detail_paged = wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert!(
            !detail_paged.contains(&WbAction::GitMore),
            "the page key that scrolls the detail also read the log"
        );
        assert_eq!(wb.workflow_index, bottom);
        assert_eq!(
            wb.handle(WbEvent::Key("space".into()), &data),
            vec![WbAction::GitMore],
            "space is the list's page key in the split layout"
        );
    }

    /// The two panes pan on their own axes: `←`/`→` move the pane that holds the
    /// keys and nothing else, `tab` moves the keys and leaves both pans where
    /// they were. Focus used to ride on the arrows, which made "scroll the
    /// patch" and "hand the patch the keys" the same keystroke.
    #[test]
    fn the_git_panel_pans_each_pane_and_tab_still_switches_them() {
        let mut data = demo::chat();
        let mut git = demo::git();
        // Long enough that a pan of eight cells is inside the line, not past it.
        // The subject is the piece after the refs — that is the row's order.
        git.rows[0].pieces[1] =
            "fix(tui): a subject long enough that its tail needs the arrow key to read".into();
        data.git = Some(git);
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&data, 160, 38);
        assert!(wb.git_split, "160 columns is the split layout");
        assert!(!wb.git_detail_focus);

        assert_eq!(
            wb.handle(WbEvent::Key("right".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.git_list_x, GIT_HSCROLL_STEP);
        assert!(
            !wb.git_detail_focus,
            "the arrow pans; it does not hand over the keys"
        );
        assert_eq!(wb.git_detail_x, 0, "the other pane keeps its own pan");

        assert_eq!(
            wb.handle(WbEvent::Key("tab".into()), &data),
            vec![WbAction::Redraw]
        );
        assert!(wb.git_detail_focus);
        wb.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(wb.git_detail_x, GIT_HSCROLL_STEP);
        assert_eq!(wb.git_list_x, GIT_HSCROLL_STEP, "each pane keeps its pan");

        // Left walks back and stops at the left edge instead of wrapping.
        for _ in 0..8 {
            wb.handle(WbEvent::Key("left".into()), &data);
        }
        assert_eq!(wb.git_detail_x, 0);
        assert_eq!(wb.git_list_x, GIT_HSCROLL_STEP);
        // `0` is the pane's left edge, the same verb the preview box spells it.
        wb.handle(WbEvent::Key("right".into()), &data);
        assert_eq!(
            wb.handle(WbEvent::Key("0".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(wb.git_detail_x, 0);

        // Another row is another document: the patch's pan resets with its
        // scroll, so a line does not arrive half-hidden.
        wb.handle(WbEvent::Key("right".into()), &data);
        wb.handle(WbEvent::Key("tab".into()), &data);
        wb.handle(WbEvent::Key("down".into()), &data);
        assert_eq!(wb.git_detail_x, 0);
    }

    /// The fifth and sixth tabs are the repository's places and lines of work:
    /// a worktree row is a checkout (`enter` moves the session there), a branch
    /// row is a revision (`enter` narrows the log to it).
    #[test]
    fn the_git_panel_enters_worktrees_and_branches() {
        use state::{GitKind, GitRow, GitSection};

        let mut worktrees = demo::git();
        worktrees.section = GitSection::Worktrees;
        worktrees.selected = 0;
        worktrees.rows = vec![GitRow {
            key: Some("/w/future-os/.worktrees/git-panel-layout".into()),
            columns: Vec::new(),
            prefix: "● ".into(),
            pieces: vec![
                "feat/git-panel-layout".into(),
                "/w/future-os/.worktrees/git-panel-layout".into(),
            ],
            kinds: vec![GitKind::Ref, GitKind::Meta],
        }];
        let mut data = demo::chat();
        data.git = Some(worktrees);
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&data, 120, 38);
        let ids: Vec<&str> = wb
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        assert!(ids.contains(&"git.tab.4"), "the worktree tab: {ids:?}");
        assert!(ids.contains(&"git.tab.5"), "the branch tab: {ids:?}");
        assert_eq!(
            wb.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::GitWorktree(
                "/w/future-os/.worktrees/git-panel-layout".into()
            )]
        );
        // The row copies as the path, which is what a shell would take.
        assert_eq!(
            wb.handle(WbEvent::Key("y".into()), &data),
            vec![WbAction::CopyText(
                "/w/future-os/.worktrees/git-panel-layout".into()
            )]
        );

        let mut branches = demo::git();
        branches.section = GitSection::Branches;
        branches.selected = 0;
        branches.rows = vec![GitRow {
            key: Some("dev-huichen".into()),
            columns: Vec::new(),
            prefix: "● ".into(),
            pieces: vec!["dev-huichen".into(), "2↑ 0↓".into()],
            kinds: vec![GitKind::Ref, GitKind::Meta],
        }];
        let mut data = demo::chat();
        data.git = Some(branches);
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        assert_eq!(
            wb.handle(WbEvent::Key("enter".into()), &data),
            vec![WbAction::GitFilter(Some("dev-huichen".into()))]
        );
        assert_eq!(
            wb.handle(WbEvent::Key("y".into()), &data),
            vec![WbAction::CopyText("dev-huichen".into())]
        );

        // `5` and `6` open the two new sections, in the strip's own order.
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        assert_eq!(
            wb.handle(WbEvent::Key("5".into()), &data),
            vec![WbAction::GitSection(GitSection::Worktrees)]
        );
        assert_eq!(
            wb.handle(WbEvent::Key("6".into()), &data),
            vec![WbAction::GitSection(GitSection::Branches)]
        );
    }

    /// The divider between the panes is a handle: a drag re-balances the split
    /// in the direction the pointer went, and a release ends it (a drag that is
    /// never released must not keep resizing on later motion).
    #[test]
    fn dragging_the_git_divider_re_balances_the_panes() {
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&data, 160, 38);
        let seam = wb
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| *id == "git.divider")
            .map(|(rect, _)| (rect.x, rect.y))
            .expect("the divider is a hit region");
        let inner = wb.git_split_span.0;
        let before = wb.git_split_percent;
        assert_eq!(wb.git_list_width(inner), inner * before as usize / 100);

        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: seam.0,
            y: seam.1,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert_eq!(
            wb.handle(WbEvent::Mouse(press), &data),
            Vec::<WbAction>::new()
        );
        assert!(wb.git_drag.is_some(), "the press grabs the seam");

        let drag = |x: u16| mouse::MouseEvent {
            kind: mouse::MouseKind::Drag,
            x,
            y: seam.1,
            shift: false,
            alt: false,
            ctrl: false,
        };
        // A hand resting on the seam: the offset rounds back to the ratio the
        // split already has, so there is nothing to repaint and nothing to do.
        assert_eq!(
            wb.handle(WbEvent::Mouse(drag(seam.0)), &data),
            Vec::<WbAction>::new()
        );
        assert_eq!(
            wb.git_split_percent, before,
            "a drag that did not move the hand moved the seam"
        );
        assert_eq!(
            wb.handle(WbEvent::Mouse(drag(seam.0 + 16)), &data),
            vec![WbAction::Redraw]
        );
        assert!(
            wb.git_split_percent > before,
            "dragging right widens the list: {} -> {}",
            before,
            wb.git_split_percent
        );
        let wider = wb.git_list_width(inner);
        assert_eq!(
            wider,
            inner * wb.git_split_percent as usize / 100,
            "the list width follows the ratio"
        );
        assert_eq!(
            wb.handle(WbEvent::Mouse(drag(seam.0 - 16)), &data),
            vec![WbAction::Redraw]
        );
        assert!(wb.git_split_percent < before, "and left narrows it");
        // A pane keeps a floor, so a long drag left cannot shut the list.
        for _ in 0..20 {
            wb.handle(WbEvent::Mouse(drag(0)), &data);
        }
        assert!(wb.git_list_width(inner) >= 24);

        let release = mouse::MouseEvent {
            kind: mouse::MouseKind::Release,
            ..drag(seam.0)
        };
        wb.handle(WbEvent::Mouse(release), &data);
        assert!(wb.git_drag.is_none(), "the release ends the drag");
        let settled = wb.git_split_percent;
        assert_eq!(
            wb.handle(WbEvent::Mouse(drag(seam.0 + 40)), &data),
            Vec::<WbAction>::new()
        );
        assert_eq!(
            wb.git_split_percent, settled,
            "motion after a drop is inert"
        );
    }

    /// A list longer than its box must page. `pageDown` used to add to
    /// `overlay_scroll`, which list overlays never read — the key was inert on
    /// every one of them while the help table advertised a page key.
    #[test]
    fn page_keys_move_any_list_cursor_by_a_page() {
        let mut data = demo::chat();
        data.fork_points = (0..30)
            .map(|index| state::ForkPoint {
                id: format!("e{index}"),
                role: state::ForkRole::User,
                text: format!("第 {index} 条消息，同样很长，长到占不下一行"),
            })
            .collect();
        data.worktrees = (0..30)
            .map(|index| state::WorktreeView {
                path: format!("D:/future-os/.worktrees/page-branch-{index}"),
                label: format!("feat/page-{index}"),
                description: format!("第 {index} 个工作区"),
                current: index == 0,
            })
            .collect();

        for overlay in [Overlay::Fork, Overlay::Worktree] {
            let mut wb = workbench();
            wb.overlay = Some(overlay);
            wb.render(&data, 100, 30);
            let page = wb.list_page;
            assert!(page > 1, "{overlay:?}: the list shows one row");
            assert_eq!(wb.workflow_index, 0);

            wb.handle(WbEvent::Key("pageDown".into()), &data);
            let rows = wb.render(&data, 100, 30);
            assert_eq!(
                wb.workflow_index,
                page.min(29),
                "{overlay:?}: pageDown should land a page down"
            );
            // …and the cursor is still on screen, with its arrow.
            let (rect, _) = wb
                .hits()
                .regions()
                .iter()
                .find(|(_, id)| *id == format!("workflow.row.{}", wb.workflow_index))
                .cloned()
                .unwrap_or_else(|| panic!("{overlay:?}: the selection is not painted"));
            assert!(
                crate::utils::strip_ansi_codes(&rows[rect.y as usize]).contains('\u{203a}'),
                "{overlay:?}: row {} has no arrow",
                rect.y
            );

            wb.handle(WbEvent::Key("pageUp".into()), &data);
            assert_eq!(wb.workflow_index, 0, "{overlay:?}: pageUp should come back");
        }

        // The diff is a list *and* a detail view: whichever pane has the keys
        // decides whether the page key moves the cursor or the patch.
        data.diff = Some(state::DiffView {
            files: (0..30)
                .map(|index| diff_review::DiffFile {
                    path: format!("src/page_{index}.rs"),
                    status: "M".into(),
                })
                .collect(),
            ..state::DiffView::default()
        });
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Diff);
        wb.diff_patch_focus = false;
        wb.render(&data, 100, 30);
        let page = wb.list_page;
        wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(
            wb.workflow_index,
            page.min(29),
            "the file navigator pages its own cursor"
        );
        assert_eq!(wb.overlay_scroll, 0, "and leaves the patch where it was");
        wb.diff_patch_focus = true;
        wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(wb.overlay_scroll, page, "the patch scrolls a page");
    }

    /// The cursor menus keep their own field, so they page too — a long list on
    /// a short screen cannot be crossed with `down` alone in reasonable time.
    #[test]
    fn page_keys_move_the_menu_cursors_too() {
        let data = demo::chat();

        let mut wb = workbench();
        wb.open_preferences();
        wb.render(&data, 100, 30);
        let page = wb.list_page;
        wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(
            wb.preferences_index,
            page.min(crate::workbench::preferences::PREFERENCE_ROWS.len() - 1)
        );
        wb.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(wb.preferences_index, 0);

        let mut wb = workbench();
        wb.open_preferences();
        wb.overlay = Some(Overlay::Keybindings);
        wb.render(&data, 100, 30);
        let page = wb.list_page;
        wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(
            wb.keybinding_index,
            page.min(crate::workbench::preferences::ACTIONS.len() - 1)
        );

        let mut wb = workbench();
        wb.overlay = Some(Overlay::Palette);
        wb.render(&data, 100, 30);
        let page = wb.list_page;
        wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(
            wb.palette_index,
            page.min(wb.palette_rows(&data).len().saturating_sub(1))
        );

        let mut data = demo::chat();
        data.queue = (0..30)
            .map(|index| state::QueuedPrompt {
                run_id: format!("run-{index}"),
                text: format!("第 {index} 条排队消息"),
            })
            .collect();
        let mut wb = workbench();
        wb.surface_command("/queue", &data);
        wb.render(&data, 100, 30);
        let page = wb.list_page;
        wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(wb.queue_index, page.min(29));
    }

    /// The palette is a list a frame painted, and typing can empty it before the
    /// pointer lands: the row the click names is gone, so the answer is a
    /// repaint rather than a command for whichever row is second now.
    #[test]
    fn a_press_on_a_palette_row_the_query_took_away_repaints() {
        let data = demo::chat();
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Palette);
        wb.render(&data, 120, 38);
        let (rect, _) = wb
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "palette.row.2")
            .cloned()
            .expect("the unfiltered palette paints more than two rows");
        // A query nothing matches: the frame the click was aimed at is stale.
        for ch in "zzzz".chars() {
            wb.handle(WbEvent::Key(ch.to_string()), &data);
        }
        assert!(
            wb.palette_rows(&data).is_empty(),
            "the query still matches a row"
        );
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: rect.x + 1,
            y: rect.y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        assert_eq!(
            wb.handle(WbEvent::Mouse(press), &data),
            vec![WbAction::Redraw],
            "a press on a row that is gone ran something"
        );
        assert_eq!(wb.overlay, None, "the answered palette stayed up");
    }

    fn workbench_surface(wb: &Workbench) -> crate::workbench::layout::Rect {
        wb.hits()
            .regions()
            .iter()
            .find(|(_, id)| id == "overlay.surface")
            .map(|(rect, _)| *rect)
            .expect("the overlay claims a surface")
    }

    /// The palette is a menu: an entry a pointer cannot press leaves the whole
    /// `ctrl+p` road open to the keyboard alone.
    #[test]
    fn the_command_palette_runs_the_entry_under_the_pointer() {
        let data = demo::chat();
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Palette);
        for ch in "tree".chars() {
            wb.handle(WbEvent::Key(ch.to_string()), &data);
        }
        wb.render(&data, 120, 38);
        let expected = wb.palette_rows(&data)[0].command();
        assert_eq!(
            click_region(&mut wb, &data, 120, 38, "palette.row.0"),
            vec![WbAction::Command(expected)]
        );
        assert_eq!(wb.overlay, None);
    }

    /// The queue band: a submission the agent has queued is listed *above the
    /// composer*, one row per prompt — not in the transcript, where it used to
    /// look exactly like a message already sent.
    #[test]
    fn the_queue_band_lists_queued_prompts_above_the_composer() {
        use crate::workbench::i18n::{render, Key};
        let mut data = demo::chat();
        data.queue = vec![
            state::QueuedPrompt {
                run_id: "q1".into(),
                text: "修一下 diff 面板的滚动".into(),
            },
            state::QueuedPrompt {
                run_id: "q2".into(),
                text: "然后跑一遍 clippy".into(),
            },
        ];
        let (mut wb, rows) = frame(&data, 120, 38);
        let text = plain(&rows);
        let title = render(Language::Zh, Key::QueueBandTitle, &[&2]);
        let first = wb
            .render(&data, 120, 38)
            .iter()
            .map(|row| crate::utils::strip_ansi_codes(row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(first.contains(&title), "no band header in:\n{first}");
        assert!(first.contains("修一下 diff 面板的滚动"));
        assert!(first.contains("然后跑一遍 clippy"));
        // The band sits directly above the composer, not somewhere in the middle
        // of the frame: the row above the box's top rule is its last prompt row.
        let lines: Vec<&str> = text.lines().collect();
        let header = lines.iter().position(|l| l.contains(&title)).unwrap();
        let box_top = lines
            .iter()
            .position(|l| l.contains(t(Language::Zh, Key::InputHintChat)))
            .expect("the composer's title rule");
        // Title rule, the two prompts, the band's bottom rule — then the
        // composer's own top rule: the band is a box of its own, not lines laid
        // over the conversation, and it takes its rows from the conversation
        // rather than covering them.
        assert_eq!(header + 4, box_top, "{text}");
        assert!(lines[header + 1].contains("1."));
        assert!(lines[header + 2].contains("2."));
        assert!(lines[header + 3].trim_start().starts_with('╰'));
    }

    /// A submission the surface is still holding — handed over, not yet named by
    /// an acknowledgement — is the band's tail row.
    ///
    /// It is already above the composer because it is *not* in the transcript
    /// (the reader's line left the box and the agent is going to hold it), but it
    /// opens nothing: a row this surface is holding has no run to recall yet, and
    /// the agent's own row takes over the moment the ack names one.
    #[test]
    fn the_queue_band_carries_a_submission_the_agent_has_not_named_yet() {
        use crate::workbench::i18n::{render, Key};
        let mut data = demo::chat();
        data.queue = vec![state::QueuedPrompt {
            run_id: "q1".into(),
            text: "先跑一遍测试".into(),
        }];
        data.queued_awaiting = vec!["然后再说这个".into()];
        let (wb, rows) = frame(&data, 120, 38);
        let text = plain(&rows);
        // The count is the whole band: the agent's row and the held one.
        let title = render(Language::Zh, Key::QueueBandTitle, &[&2]);
        assert!(text.contains(&title), "no band header in:\n{text}");
        assert!(text.contains("1. 先跑一遍测试"), "{text}");
        assert!(text.contains("2. 然后再说这个"), "{text}");
        // The agent's row is a control; the held one is not.
        let ids: Vec<&str> = wb
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.as_str())
            .collect();
        assert!(ids.contains(&"queue.band.0"), "{ids:?}");
        assert!(!ids.contains(&"queue.band.1"), "{ids:?}");
    }

    /// An empty queue has no band: the conversation keeps those rows.
    #[test]
    fn no_queue_means_no_band() {
        let data = demo::chat();
        let (wb, _rows) = frame(&data, 120, 38);
        assert!(!wb
            .hits()
            .regions()
            .iter()
            .any(|(_, id)| id.starts_with("queue.")));
    }

    /// The band takes its rows from the conversation instead of covering it, so
    /// the newest rows are still readable: paging to the bottom with a queue
    /// waiting puts the last message on the row above the band, not under it.
    #[test]
    fn the_queue_band_leaves_the_tail_of_the_conversation_readable() {
        let mut data = scrollable_chat(100);
        let mut wb = workbench();
        fn plain_rows(wb: &mut Workbench, data: &WorkbenchData) -> Vec<String> {
            wb.render(data, 120, 38)
                .iter()
                .map(|row| crate::utils::strip_ansi_codes(row))
                .collect()
        }
        // Without a queue the tail sits on the last row above the composer.
        let before = plain_rows(&mut wb, &data);
        let tail_row = before
            .iter()
            .rposition(|row| row.contains("line 99"))
            .expect("the newest row is painted at the tail");
        assert!(!before[tail_row].trim().is_empty());

        data.queue = vec![state::QueuedPrompt {
            run_id: "q1".into(),
            text: "顺手把 clippy 警告清掉".into(),
        }];
        let after = plain_rows(&mut wb, &data);
        let band_top = after
            .iter()
            .position(|row| row.trim_start().starts_with('╭') && row.contains("排队"))
            .expect("the band's title rule");
        // The newest row is still painted, and it is *above* the band — the box
        // is drawn where the conversation's own rows were reserved, not over
        // them.
        let tail_row = after
            .iter()
            .rposition(|row| row.contains("line 99"))
            .expect("the band did not bury the newest row");
        assert!(tail_row < band_top, "{after:#?}");

        // Scrolled up and paged back down: the same row comes back, because the
        // scroll ceiling is measured on the band that is left over.
        wb.handle(WbEvent::Key("pageUp".into()), &data);
        assert!(!plain_rows(&mut wb, &data)
            .iter()
            .any(|row| row.contains("line 99")));
        for _ in 0..20 {
            wb.handle(WbEvent::Key("pageDown".into()), &data);
        }
        let back = plain_rows(&mut wb, &data);
        assert!(
            back.iter().any(|row| row.contains("line 99")),
            "paging to the bottom must reach the newest row with a queue waiting"
        );
    }

    /// A queue longer than the band's four rows counts the rest instead of
    /// growing the band over the conversation.
    #[test]
    fn a_long_queue_folds_its_tail_into_a_count_row() {
        use crate::workbench::i18n::{render, Key};
        let mut data = demo::chat();
        data.queue = (0..6)
            .map(|index| state::QueuedPrompt {
                run_id: format!("run-{index}"),
                text: format!("第 {index} 条"),
            })
            .collect();
        let (_wb, rows) = frame(&data, 120, 38);
        let text = plain(&rows);
        assert!(text.contains("第 3 条"));
        assert!(
            !text.contains("第 4 条"),
            "the band grew past four rows:\n{text}"
        );
        assert!(text.contains(&render(Language::Zh, Key::QueueBandMore, &[&2])));
    }

    /// The header names the count and answers a click by opening the manager;
    /// each prompt row answers one by recalling that prompt into the draft.
    #[test]
    fn the_queue_band_opens_the_manager_and_recalls_a_row() {
        let mut data = demo::chat();
        data.queue = vec![
            state::QueuedPrompt {
                run_id: "q1".into(),
                text: "first".into(),
            },
            state::QueuedPrompt {
                run_id: "q2".into(),
                text: "second".into(),
            },
        ];
        let mut wb = workbench();
        assert_eq!(
            click_region(&mut wb, &data, 120, 38, "queue.open"),
            vec![WbAction::OpenQueue]
        );
        let mut wb = workbench();
        assert_eq!(
            click_region(&mut wb, &data, 120, 38, "queue.band.1"),
            vec![WbAction::RecallQueued("q2".into())]
        );
    }

    /// A queued prompt is a verb under the overlay too: the page's own click
    /// handler is never reached while a card is up.
    #[test]
    fn a_queued_prompt_is_clickable_inside_its_overlay() {
        let mut data = demo::chat();
        data.queue = vec![state::QueuedPrompt {
            run_id: "run-1".into(),
            text: "first".into(),
        }];
        let mut wb = workbench();
        wb.surface_command("/queue", &data);
        assert_eq!(
            click_region(&mut wb, &data, 120, 38, "queue.row.0"),
            vec![WbAction::RecallQueued("run-1".into())]
        );
    }

    /// A box is drawn where its hit regions say it is. The workflow overlays are
    /// painted at the left edge when the terminal is narrower than the box, and
    /// A box is drawn where its hit regions say it is. The workflow overlays are
    /// painted at the left edge when the terminal is narrower than the box, and
    /// centred when it is wider; a rect that assumed one of those on a frame
    /// that got the other was a whole margin out — invisible at 120 columns, and
    /// at 160 a click on a file name closed the card instead of opening it.
    #[test]
    fn a_wide_terminal_paints_the_review_box_where_its_hit_regions_are() {
        let mut data = demo::chat();
        data.diff = Some(state::DiffView {
            files: (0..4)
                .map(|index| diff_review::DiffFile {
                    path: format!("src/{index}.rs"),
                    status: "M".into(),
                })
                .collect(),
            ..state::DiffView::default()
        });
        for width in [120u16, 160, 200] {
            let mut wb = workbench();
            wb.overlay = Some(Overlay::Diff);
            let rows = wb.render(&data, width, 44);
            // Where the file name is actually drawn, not where a rect claims it
            // is: the painted cell is what a reader points at.
            let (y, x) = rows
                .iter()
                .enumerate()
                .find_map(|(y, row)| {
                    let painted = crate::utils::strip_ansi_codes(row);
                    painted
                        .find("src/1.rs")
                        .map(|byte| (y, painted[..byte].chars().count().saturating_sub(2)))
                })
                .unwrap_or_else(|| panic!("{width}: the file row is not painted"));
            assert_eq!(
                wb.handle(
                    WbEvent::Mouse(mouse::MouseEvent {
                        kind: mouse::MouseKind::Press,
                        x: x as u16,
                        y: y as u16,
                        shift: false,
                        alt: false,
                        ctrl: false,
                    }),
                    &data
                ),
                vec![WbAction::SelectDiff(1)],
                "{width}: clicking the painted file name at ({x},{y}) must open it"
            );
            assert_eq!(wb.overlay, Some(Overlay::Diff), "{width}: the card closed");
        }
    }

    /// A button the box had to clip is not clickable: a target for text nobody
    /// can see is a trap, and at 12 columns the approval row does not fit.
    #[test]
    fn clipped_approval_buttons_leave_no_target_outside_the_frame() {
        let mut data = demo::chat();
        data.approval = Some(state::ApprovalView {
            request_id: "req".into(),
            title: "run the tests".into(),
            rules: vec![state::AllowRule {
                path: "target/**".into(),
                access: "write".into(),
            }],
            ..state::ApprovalView::default()
        });
        for (w, h) in [(12u16, 6u16), (16, 8), (40, 12)] {
            let mut wb = workbench();
            wb.overlay = Some(Overlay::Approval);
            wb.render(&data, w, h);
            for (rect, id) in wb.hits().regions() {
                assert!(
                    rect.right() <= w && rect.bottom() <= h,
                    "{w}x{h}: {id} at ({},{}) {}x{} runs past the frame",
                    rect.x,
                    rect.y,
                    rect.w,
                    rect.h
                );
            }
        }
    }
    /// The pointer inside an overlay: the wheel is the box's own key, a drag is
    /// the seam's own grab, and a release ends the gesture — none of them leaves
    /// the box or reaches the transcript behind it.
    ///
    /// Each row asserts the surface's own state (the zoom, the pan, the seam, the
    /// cursor), not "an action came back": a wheel that reported `Redraw` and
    /// moved nothing is the failure this is here for.
    #[test]
    fn the_pointer_inside_an_overlay_is_the_boxes_own() {
        use crate::terminal_image::{CapabilitiesGuard, ImageProtocol};
        // A picture is placed by the terminal's image protocol or not at all, and
        // the drag surface *is* the placement: with no protocol the box describes
        // the picture instead of drawing it, and there are no cells to grab. So
        // this test owns the capability cache rather than inheriting whatever the
        // runner's environment (or a sibling test in this same process) left in
        // it — inherited, the drag half was a coin toss: the macOS runner
        // answered "no pictures" and the press closed the box.
        let _caps = CapabilitiesGuard::pin(ImageProtocol::Kitty);

        // Over a picture the wheel is the zoom.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::FilePreview);
        let mut previews = demo::chat();
        previews.preview = Some(demo::preview_image());
        wb.render(&previews, 120, 38);
        let before = wb.preview_zoom;
        let actions = wb.handle(
            WbEvent::Mouse(mouse::MouseEvent {
                kind: mouse::MouseKind::WheelUp,
                x: 60,
                y: 12,
                shift: false,
                alt: false,
                ctrl: false,
            }),
            &previews,
        );
        assert_ne!(
            wb.preview_zoom, before,
            "the wheel did not zoom the picture"
        );
        assert!(
            !actions.is_empty(),
            "a zoom that changed the frame owed a redraw"
        );
        // …and the other way.
        let zoomed_in = wb.preview_zoom;
        let _ = wb.handle(
            WbEvent::Mouse(mouse::MouseEvent {
                kind: mouse::MouseKind::WheelDown,
                x: 60,
                y: 12,
                shift: false,
                alt: false,
                ctrl: false,
            }),
            &previews,
        );
        assert_ne!(wb.preview_zoom, zoomed_in, "the wheel did not zoom out");
        assert_eq!(
            wb.overlay,
            Some(Overlay::FilePreview),
            "the box closed on a wheel"
        );

        // A press, a drag and a release pan the picture by the pointer's own
        // distance from where the hand went down.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::FilePreview);
        wb.render(&previews, 120, 38);
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: 40,
            y: 10,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let _ = wb.handle(WbEvent::Mouse(press), &previews);
        let pan = wb.preview_pan;
        let drag = mouse::MouseEvent {
            kind: mouse::MouseKind::Drag,
            x: 34,
            y: 10,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let _ = wb.handle(WbEvent::Mouse(drag), &previews);
        assert_ne!(wb.preview_pan, pan, "a drag did not pan the picture");
        let release = mouse::MouseEvent {
            kind: mouse::MouseKind::Release,
            x: 34,
            y: 10,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let acted = wb.handle(WbEvent::Mouse(release), &previews);
        assert!(
            !acted.is_empty(),
            "a release that ended a pan owed a redraw"
        );
        assert!(
            wb.preview_drag.is_none(),
            "the drag was not ended by its release"
        );
        assert_eq!(wb.overlay, Some(Overlay::FilePreview));

        // In the repository browser the pointer grabs the divider and the drag
        // re-balances the panes from wherever it was taken.
        let mut with_git = demo::chat();
        with_git.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&with_git, 160, 38);
        let (seam, seam_y) = wb
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| *id == "git.divider")
            .map(|(rect, _)| (rect.x, rect.y))
            .expect("the divider is a hit region of the panel");
        let press = mouse::MouseEvent {
            kind: mouse::MouseKind::Press,
            x: seam,
            y: seam_y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let _ = wb.handle(WbEvent::Mouse(press), &with_git);
        assert!(wb.git_drag.is_some(), "the divider was not grabbed");
        let percent = wb.git_split_percent;
        let drag = mouse::MouseEvent {
            kind: mouse::MouseKind::Drag,
            x: seam.saturating_sub(8),
            y: seam_y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let _ = wb.handle(WbEvent::Mouse(drag), &with_git);
        assert_ne!(
            wb.git_split_percent, percent,
            "dragging the divider did not move it"
        );
        let release = mouse::MouseEvent {
            kind: mouse::MouseKind::Release,
            x: seam.saturating_sub(8),
            y: seam_y,
            shift: false,
            alt: false,
            ctrl: false,
        };
        let acted = wb.handle(WbEvent::Mouse(release), &with_git);
        assert!(!acted.is_empty(), "releasing the divider owed a redraw");
        assert!(wb.git_drag.is_none(), "the drag outlived its release");
    }

    /// A click lands on the region the frame painted, not on a guess about the
    /// layout: the header's two shortcuts open their panels, the rail's tabs move
    /// the panel, and a close chip leaves the box it belongs to.
    #[test]
    fn the_header_rail_and_close_chips_are_clicked_by_the_frame_they_painted() {
        let data = demo::chat();

        // The header's `files` shortcut is a hit region of its own.
        let mut wb = workbench();
        let actions = click_region(&mut wb, &data, 120, 38, "header.files");
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, WbAction::OpenFiles)),
            "the header's files shortcut did not open the panel: {actions:?}"
        );

        // The same row's `git` shortcut.
        let mut wb = workbench();
        let actions = click_region(&mut wb, &data, 120, 38, "header.git");
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, WbAction::OpenGit)),
            "the header's git shortcut did not open the panel: {actions:?}"
        );

        // The rail's two tabs switch the panel.
        for (id, want) in [
            ("sidebar.tab.workspaces", state::PanelId::Workspaces),
            ("sidebar.tab.recent", state::PanelId::Recent),
        ] {
            let mut wb = workbench();
            wb.sidebar_visible = true;
            let actions = click_region(&mut wb, &data, 120, 38, id);
            assert_eq!(wb.panel, want, "the tab click did not move the panel");
            assert!(
                actions
                    .iter()
                    .any(|action| matches!(action, WbAction::SwitchPanel(panel) if *panel == want)),
                "{id} did not ask the driver for the panel: {actions:?}"
            );
        }

        // A box's close chip leaves it, and the box is the one that was open.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Help);
        wb.render(&data, 120, 38);
        let closed = wb
            .hits()
            .regions()
            .iter()
            .map(|(_, id)| id.clone())
            .find(|id| id.starts_with(OVERLAY_CLOSE))
            .expect("the help box paints a close chip");
        let _ = click_region(&mut wb, &data, 120, 38, &closed);
        assert_eq!(wb.overlay, None, "the close chip did not leave the box");
    }
    /// The workflow boxes' keys: a detail view scrolls, the diff is a list *and* a
    /// patch (whichever pane has the keys decides), `r` re-reads, and the
    /// approval's answers are the driver's actions rather than a repaint.
    #[test]
    fn the_workflow_boxes_move_scroll_and_answer() {
        let data = demo::chat();

        // The approval's three answers, and the card closes on each of them.
        for (key, approved) in [("y", true), ("n", false)] {
            let mut wb = workbench();
            wb.overlay = Some(Overlay::Approval);
            let actions = wb.handle(WbEvent::Key(key.into()), &data);
            assert!(
                actions.iter().any(|action| matches!(
                    action,
                    WbAction::ApprovalDecision { approved: got, .. } if *got == approved
                )),
                "`{key}` did not answer the approval: {actions:?}"
            );
            assert_eq!(wb.overlay, None, "`{key}` answered but left the card up");
        }

        // "Always allow" with no suggested rule: nothing to save, so nothing is
        // answered — a rule the agent never proposed would be a different grant.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Approval);
        let actions = wb.handle(WbEvent::Key("a".into()), &data);
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, WbAction::ApprovalDecision { .. })),
            "an approval with no rule to save answered anyway: {actions:?}"
        );
        assert_eq!(
            wb.overlay,
            Some(Overlay::Approval),
            "a refused rule left the card up, which is right"
        );

        // "Always allow" with a rule the agent proposed: the answer carries the
        // rule, and the card closes because the question has been answered.
        let mut allowed = demo::chat();
        allowed.approval = Some(state::ApprovalView {
            request_id: "req-1".into(),
            rules: vec![state::AllowRule {
                path: "src".into(),
                access: "write".into(),
            }],
            ..state::ApprovalView::default()
        });
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Approval);
        assert_eq!(
            wb.handle(WbEvent::Key("a".into()), &allowed),
            vec![WbAction::ApprovalDecision {
                approved: true,
                rule: true,
            }],
            "a suggested rule is what `a` saves"
        );
        assert_eq!(wb.overlay, None, "the answered card stayed up");

        // `enter` on the card is the draft's key seen through an overlay: it
        // closes the card without answering — a pending approval is decided by
        // `y`/`n`/`a`, and a key that means "send" in the composer must not
        // become "allow" here.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Approval);
        let actions = wb.handle(WbEvent::Key("enter".into()), &allowed);
        assert_eq!(actions, vec![WbAction::Redraw]);
        assert_eq!(wb.overlay, None, "`enter` left the card up");

        // The diff is both a list and a patch: `tab` moves the keys, and the pane
        // that has them decides whether `down` moves a cursor or scrolls.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Diff);
        wb.render(&data, 120, 38);
        // The box opens with the keys on the patch (`diff_patch_focus` starts
        // true); `tab` moves them to the file list and `left` brings them back.
        assert!(
            wb.diff_patch_focus,
            "the diff opens with the keys on the patch"
        );
        let _ = wb.handle(WbEvent::Key("tab".into()), &data);
        assert!(
            !wb.diff_patch_focus,
            "`tab` did not move the keys to the file list"
        );
        let _ = wb.handle(WbEvent::Key("tab".into()), &data);
        assert!(wb.diff_patch_focus, "a second `tab` did not come back");
        let scroll = wb.overlay_scroll;
        let cursor = wb.workflow_index;
        let _ = wb.handle(WbEvent::Key("down".into()), &data);
        assert!(wb.overlay_scroll > scroll, "the patch did not scroll");
        assert_eq!(
            wb.workflow_index, cursor,
            "scrolling the patch moved the file list"
        );
        let _ = wb.handle(WbEvent::Key("left".into()), &data);
        assert!(!wb.diff_patch_focus, "`left` did not return to the list");

        // `r` is the box's own re-read: the patch in the diff, the panel in the
        // worktree box.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Diff);
        let actions = wb.handle(WbEvent::Key("r".into()), &data);
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, WbAction::OpenDiff)),
            "`r` in the diff box did not ask for the patch: {actions:?}"
        );
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Worktree);
        let actions = wb.handle(WbEvent::Key("r".into()), &data);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                WbAction::Command(command) if command == "/worktree"
            )),
            "`r` in the worktree box did not re-read the list: {actions:?}"
        );

        // `pageDown` on a detail view scrolls by a page, not by a row.
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Approval);
        let page = wb.list_page.max(1);
        let _ = wb.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(
            wb.overlay_scroll, page,
            "a page key on a detail view did not scroll a page"
        );

        // `escape` leaves every one of them.
        for overlay in [Overlay::Diff, Overlay::Worktree, Overlay::Approval] {
            let mut wb = workbench();
            wb.overlay = Some(overlay);
            let _ = wb.handle(WbEvent::Key("escape".into()), &data);
            assert_eq!(wb.overlay, None, "escape did not close {overlay:?}");
        }
    }

    /// Anything at the given cell of the frame, as a mouse event of that kind.
    fn at(kind: mouse::MouseKind, x: u16, y: u16) -> mouse::MouseEvent {
        mouse::MouseEvent {
            kind,
            x,
            y,
            shift: false,
            alt: false,
            ctrl: false,
        }
    }

    /// The pointer in a chooser: the wheel walks the list one row a turn, the
    /// box's own frame absorbs a press, and motion that is not a gesture is
    /// nothing at all.
    ///
    /// A pointer has no `↑`/`↓`, so the wheel is the only way to move the
    /// highlight before clicking — and the row it lands on is previewed the
    /// same way a key stepping there previews it.
    #[test]
    fn the_pointer_in_a_chooser_walks_the_list_and_its_frame_absorbs_a_press() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Theme, &data);
        assert_eq!(
            workbench.handle(
                WbEvent::Mouse(at(mouse::MouseKind::WheelDown, 60, 20)),
                &data
            ),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.picker.index, 1, "a wheel turn is not a row");
        assert_eq!(
            workbench.palette.id, "light",
            "the wheel moved the highlight without previewing the row it landed on"
        );
        assert_eq!(
            workbench.handle(WbEvent::Mouse(at(mouse::MouseKind::WheelUp, 60, 20)), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.picker.index, 0, "a turn back is a row back");
        assert_eq!(workbench.palette.id, FUTURE_DARK.id, "the preview stayed");

        // The box's own body — its search line, its hints, its padding — is not
        // a choice and not a dismissal: the reader aimed inside the box.
        let body = click_region(&mut workbench, &data, 120, 38, "picker.body");
        assert!(
            body.is_empty(),
            "a click on the box's own frame answered {body:?}"
        );
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Theme)),
            "a click on the box closed it"
        );

        // Motion is not a gesture: it moves neither the highlight nor the box.
        assert!(workbench
            .handle(WbEvent::Mouse(at(mouse::MouseKind::Move, 3, 3)), &data)
            .is_empty());
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Theme)),
            "the pointer passing over the dimmed page closed the box"
        );
    }

    /// A chooser's row applies the level or the approval mode it names — to the
    /// conversation it belongs to (`Set…`) and, while nothing is attached, as
    /// the choice the first message will run with (`SetPending…`): the agent
    /// answers both setters with "session not found" with none, which is why the
    /// level is staged rather than sent.
    #[test]
    fn a_thinking_row_applies_where_a_session_is_and_is_staged_where_it_is_not() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Thinking, &data);
        // The demo model declares `default`, `off`, `low`, `medium`, `high`,
        // `xhigh` in that order, so the third row is `low`.
        let rows = plain(&workbench.render(&data, 120, 38));
        assert!(
            rows.contains("low"),
            "the picker lists no `low` row:\n{rows}"
        );
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, "picker.row.2"),
            vec![WbAction::SetThinking("low".into())]
        );

        let home = demo::launchpad();
        let (mut workbench, _rows) = frame(&home, 120, 38);
        workbench.open_picker(PickerKind::Thinking, &home);
        workbench.render(&home, 120, 38);
        assert_eq!(
            click_region(&mut workbench, &home, 120, 38, "picker.row.2"),
            vec![WbAction::SetPendingThinking("low".into())],
            "a level chosen before the first message was sent to a session that does not exist"
        );

        // The approval mode is one setter on both roads: the agent holds it per
        // session, and the launchpad's picker is the same list.
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_picker(PickerKind::Approval, &data);
        workbench.render(&data, 120, 38);
        let actions = click_region(&mut workbench, &data, 120, 38, "picker.row.1");
        assert!(
            matches!(actions.as_slice(), [WbAction::SetApproval(_)]),
            "an approval row answered {actions:?}"
        );
    }

    /// The pointer takes a list row the way `enter` does: it moves the highlight
    /// to the row it landed on and then applies it, because a mouse has no
    /// second `enter`.
    #[test]
    fn a_click_on_a_list_row_takes_the_row_the_way_enter_does() {
        // `/preferences`: the row is the cursor, and `←`/`→` acts on whatever
        // row the cursor is on — so a click has to move it there.
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_preferences();
        workbench.render(&data, 120, 38);
        assert_eq!(workbench.preferences_index, 0);
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, "preferences.row.3"),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.preferences_index, 3,
            "the cursor stayed on the row it opened on"
        );

        // The worktree box: a row is a place, so the click both takes the row
        // and asks for the switch — the same `enter` the keyboard sends.
        let mut data = demo::chat();
        data.worktrees = ["/w/one", "/w/two", "/w/three"]
            .iter()
            .map(|path| state::WorktreeView {
                path: (*path).into(),
                label: path.rsplit('/').next().unwrap_or_default().into(),
                description: "2m".into(),
                current: false,
            })
            .collect();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Worktree);
        workbench.render(&data, 120, 38);
        assert_eq!(
            click_region(&mut workbench, &data, 120, 38, "workflow.row.1"),
            vec![WbAction::SelectWorktree("/w/two".into())],
            "a click on the second worktree did not move the session there"
        );
        assert_eq!(workbench.workflow_index, 1);
        assert_eq!(workbench.overlay, None, "the box stayed up");
    }

    /// The wheel over a box is that box's own key: the patch scrolls when it
    /// has the keys, the file list walks when it has them, and a page key on a
    /// detail view comes back by a page.
    #[test]
    fn the_wheel_over_a_box_answers_the_way_its_keys_do() {
        let mut data = demo::chat();
        data.diff = Some(state::DiffView {
            files: (0..30)
                .map(|index| diff_review::DiffFile {
                    path: format!("src/page_{index}.rs"),
                    status: "M".into(),
                })
                .collect(),
            ..state::DiffView::default()
        });
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Diff);
        workbench.render(&data, 120, 38);
        assert!(
            workbench.diff_patch_focus,
            "the diff opens with the keys on the patch"
        );
        workbench.overlay_scroll = 12;
        assert_eq!(
            workbench.handle(WbEvent::Mouse(at(mouse::MouseKind::WheelUp, 60, 20)), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(
            workbench.overlay_scroll, 9,
            "the wheel over the patch did not scroll it"
        );
        let cursor = workbench.workflow_index;
        assert_eq!(
            cursor, 0,
            "scrolling the patch moved the file list it does not hold"
        );

        // The keys on the file list: the wheel walks it, and the row it lands on
        // is asked for — the same answer `↓` gives.
        workbench.diff_patch_focus = false;
        let scroll = workbench.overlay_scroll;
        assert_eq!(
            workbench.handle(
                WbEvent::Mouse(at(mouse::MouseKind::WheelDown, 60, 20)),
                &data
            ),
            vec![WbAction::SelectDiff(1)]
        );
        assert_eq!(workbench.workflow_index, 1, "the wheel is one row a turn");
        assert_eq!(
            workbench.overlay_scroll, scroll,
            "the wheel over the list scrolled the patch"
        );

        // A page key on a detail view goes back a page as well as forward.
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Approval);
        let page = workbench.list_page.max(1);
        workbench.handle(WbEvent::Key("pageDown".into()), &data);
        assert_eq!(workbench.overlay_scroll, page);
        workbench.handle(WbEvent::Key("pageUp".into()), &data);
        assert_eq!(
            workbench.overlay_scroll, 0,
            "a page back on a detail view did not come back a page"
        );

        // Every other box takes the wheel as its own `↑`/`↓`: the help reads
        // one row a turn, in the direction the hand moved.
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.overlay = Some(Overlay::Help);
        workbench.render(&data, 120, 38);
        assert_eq!(
            workbench.handle(
                WbEvent::Mouse(at(mouse::MouseKind::WheelDown, 60, 20)),
                &data
            ),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay_scroll, 1, "the wheel did not read on");
        workbench.handle(WbEvent::Mouse(at(mouse::MouseKind::WheelUp, 60, 20)), &data);
        assert_eq!(workbench.overlay_scroll, 0, "the wheel did not read back");
    }

    /// The actions that ship without a chord are still reachable: the shortcut
    /// editor binds one, and a bound chord dispatches exactly like a default.
    ///
    /// `""` is "no chord", chosen for the verbs that are rare or destructive —
    /// so nothing reaches these arms until a reader binds one, and a test that
    /// did not bind one would be testing a key that does not exist.
    #[test]
    fn a_chord_a_reader_binds_reaches_the_verbs_that_ship_without_one() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.render(&data, 120, 38);
        for (action, chord) in [
            (preferences::Action::Help, "f2"),
            (preferences::Action::Language, "f3"),
            (preferences::Action::Copy, "f4"),
            (preferences::Action::Mouse, "f5"),
            (preferences::Action::DeleteSession, "f6"),
        ] {
            assert_eq!(
                action.default_key(),
                "",
                "{action:?} ships with a chord, so this case would test the default"
            );
            workbench
                .keys
                .bind(action, chord)
                .unwrap_or_else(|err| panic!("the editor refused {chord}: {err}"));
        }

        // The help box, opened by the reader's own chord rather than by `?` —
        // and it opens at the top.
        workbench.overlay_scroll = 7;
        assert_eq!(
            workbench.handle(WbEvent::Key("f2".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay, Some(Overlay::Help));
        assert_eq!(workbench.overlay_scroll, 0, "the help opened halfway down");
        workbench.overlay = None;

        // The language chooser is the `/lang` command, so the chord and the
        // typed verb cannot drift apart.
        assert_eq!(
            workbench.handle(WbEvent::Key("f3".into()), &data),
            vec![WbAction::Command("/lang".into())]
        );
        // `/copy` on the last answer, and the mouse toggle beside it.
        assert_eq!(
            workbench.handle(WbEvent::Key("f4".into()), &data),
            vec![WbAction::CopyLast]
        );
        assert_eq!(
            workbench.handle(WbEvent::Key("f5".into()), &data),
            vec![WbAction::ToggleMouse]
        );

        // Deleting asks first: the chord opens the box naming the conversation
        // it would delete, and produces no delete of its own.
        assert_eq!(
            workbench.handle(WbEvent::Key("f6".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(workbench.overlay, Some(Overlay::DeleteSession));
        assert_eq!(
            workbench
                .delete_target
                .as_ref()
                .map(|target| target.id.as_str()),
            Some("s1"),
            "the box names no conversation"
        );

        // …and with nothing to name, the box is not opened at all: a box that
        // names nothing is a dead end, so the notice row says so instead.
        workbench.overlay = None;
        let mut empty = demo::launchpad();
        empty.sessions.clear();
        let actions = workbench.handle(WbEvent::Key("f6".into()), &empty);
        assert!(
            matches!(actions.as_slice(), [WbAction::Notice(_)]),
            "a delete with nothing to delete answered {actions:?}"
        );
        assert_eq!(workbench.overlay, None, "a box opened naming nothing");
    }

    /// The `@`/`#` menu owns four keys and hands every other one back: a letter
    /// still edits the draft under it, `tab` with nothing matching inserts
    /// nothing, `↑` on the first row stays on it, a click on the box's own frame
    /// is not a dismissal — and a click past the menu is.
    #[test]
    fn the_mention_menu_gives_back_every_key_and_every_click_it_does_not_own() {
        let mut data = demo::chat();
        data.files = vec!["src/main.rs".into(), "src/lib.rs".into()];
        let data = with_input(&data, "@src");
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        let index = |workbench: &Workbench| workbench.mention.as_ref().map(|m| m.index);
        assert_eq!(
            index(&workbench),
            Some(0),
            "the menu opens on its first row"
        );

        // `↑` at the top: the list does not wrap, so the press is a repaint and
        // the highlight stays where the reader can see it.
        assert_eq!(
            workbench.handle(WbEvent::Key("up".into()), &data),
            vec![WbAction::Redraw]
        );
        assert_eq!(index(&workbench), Some(0), "the menu wrapped to its tail");

        // A letter the menu does not own still edits the draft: the menu is a
        // reading of that draft, so a key it swallowed would leave the query and
        // the list disagreeing.
        let typed = workbench.handle(WbEvent::Key("a".into()), &data);
        assert!(
            drafted(&typed).is_some() || edited(&typed).is_some(),
            "a letter under the menu did not reach the draft: {typed:?}"
        );

        // Nothing matches: `tab` must not insert a token that names nothing.
        let mut none = with_input(&demo::chat(), "@zzz");
        none.files.clear();
        let (mut workbench, _rows) = frame(&none, 120, 38);
        workbench.render(&none, 120, 38);
        assert!(workbench.mention.is_some());
        assert!(
            workbench.mention_rows(&none).is_empty(),
            "the query matched a file"
        );
        assert!(
            workbench
                .handle(WbEvent::Key("tab".into()), &none)
                .is_empty(),
            "`tab` on an empty list inserted a token"
        );
        assert!(
            workbench.mention.is_some(),
            "`tab`, which the menu owns, closed it"
        );

        // The box's own frame is not a choice and not a dismissal.
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.render(&data, 120, 38);
        let body = click_region(&mut workbench, &data, 120, 38, "mention.body");
        assert!(
            body.is_empty(),
            "a click on the menu's frame answered {body:?}"
        );
        assert!(
            workbench.mention.is_some(),
            "a click on the menu's own frame closed it"
        );
    }

    /// A click past the open menu closes it and then takes effect normally: the
    /// reader aimed at something else. Here that something is the row that says
    /// new output is waiting, which is one press back to the tail.
    #[test]
    fn a_click_past_the_mention_menu_closes_it_and_still_lands() {
        let mut data = scrollable_chat(100);
        let mut workbench = workbench();
        workbench.render(&data, 120, 38);
        workbench.handle(WbEvent::Key("pageUp".into()), &data);
        assert!(!workbench.following_latest());
        data.revision += 1;

        // The draft names a mention, so the menu is up over the conversation.
        data = with_input(&data, "@src");
        data.files = vec!["src/main.rs".into()];
        workbench.render(&data, 120, 38);
        assert!(workbench.mention.is_some(), "the menu is not up");

        let actions = click_region(&mut workbench, &data, 120, 38, "chat.latest");
        assert_eq!(
            actions,
            vec![WbAction::Redraw],
            "the click past the menu did not land"
        );
        assert!(
            workbench.mention.is_none(),
            "the menu stayed up over a conversation the reader scrolled back to"
        );
        assert!(
            workbench.following_latest(),
            "the click on the newest-output row did not return to the tail"
        );
        assert_eq!(
            workbench.chat_scroll, 0,
            "the transcript is not at its tail"
        );
    }

    /// A pointer with nothing held moves nothing — and a box with a drag of its
    /// own lets go of it the same way.
    ///
    /// The rail's divider is the only grab on the base surface, so a release
    /// with no grab, and motion during neither, are the events a real terminal
    /// sends all the time: these are the arms that must answer with nothing
    /// rather than resizing something the reader never took hold of.
    #[test]
    fn a_pointer_with_nothing_held_moves_nothing() {
        let bare = demo::chat();
        let (mut surface, _rows) = frame(&bare, 120, 38);
        for kind in [
            mouse::MouseKind::Move,
            mouse::MouseKind::Release,
            mouse::MouseKind::Drag,
        ] {
            assert!(
                surface
                    .handle(WbEvent::Mouse(at(kind, 40, 12)), &bare)
                    .is_empty(),
                "{kind:?} with nothing held answered the reader"
            );
        }

        // The repository browser's divider: a release with no grab, a drag that
        // lands back on the cell it took hold of, and motion between the two.
        let mut data = demo::chat();
        data.git = Some(demo::git());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::Git);
        wb.render(&data, 160, 38);
        let seam = wb
            .hits()
            .regions()
            .iter()
            .find(|(_, id)| *id == "git.divider")
            .map(|(rect, _)| (rect.x, rect.y))
            .expect("the divider is a hit region");
        let before = wb.git_split_percent;
        assert!(
            wb.handle(
                WbEvent::Mouse(at(mouse::MouseKind::Release, seam.0, seam.1)),
                &data
            )
            .is_empty(),
            "a release with no grab ended a drag that never began"
        );
        assert!(wb.git_drag.is_none());

        wb.handle(
            WbEvent::Mouse(at(mouse::MouseKind::Press, seam.0, seam.1)),
            &data,
        );
        assert!(wb.git_drag.is_some(), "the press did not grab the seam");
        // Motion is not a drag: the pointer reports it while the button is held,
        // and the seam must not follow it.
        assert!(wb
            .handle(
                WbEvent::Mouse(at(mouse::MouseKind::Move, seam.0 + 9, seam.1)),
                &data
            )
            .is_empty());
        assert_eq!(
            wb.git_split_percent, before,
            "motion moved a seam nobody dragged"
        );
        // A drag that lands on the cell it took hold of is the ratio it already
        // has: nothing to repaint, nothing to resend.
        assert!(
            wb.handle(
                WbEvent::Mouse(at(mouse::MouseKind::Drag, seam.0, seam.1)),
                &data
            )
            .is_empty(),
            "a drag that changed nothing answered with an action"
        );
        assert_eq!(wb.git_split_percent, before);
        assert_eq!(
            wb.handle(
                WbEvent::Mouse(at(mouse::MouseKind::Release, seam.0, seam.1)),
                &data
            ),
            vec![WbAction::Redraw],
            "the release did not end the drag"
        );
        assert!(wb.git_drag.is_none());

        // The preview box: motion and a release that held nothing are not a pan.
        let mut data = demo::chat();
        data.preview = Some(demo::preview_image());
        let mut wb = workbench();
        wb.overlay = Some(Overlay::FilePreview);
        wb.preview_zoom = 4;
        wb.render(&data, 120, 38);
        for kind in [mouse::MouseKind::Move, mouse::MouseKind::Release] {
            assert!(
                wb.handle(WbEvent::Mouse(at(kind, 40, 12)), &data)
                    .is_empty(),
                "{kind:?} in the preview box panned a picture nobody grabbed"
            );
        }
        assert!(wb.preview_drag.is_none());
        assert_eq!(wb.preview_pan, (0, 0));
    }

    /// The rail is a list of targets, and each kind of row is its own verb: a
    /// conversation opens, a workspace heading folds, and a section caption —
    /// which is a heading, not a verb — only takes the keys.
    #[test]
    fn a_click_on_the_rail_takes_the_row_it_landed_on() {
        let data = demo::workspaces();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.sidebar_visible = true;
        workbench.panel = PanelId::Workspaces;
        workbench.render(&data, 120, 38);
        let rows = workbench.panel_rows(&data);
        let heading = rows
            .iter()
            .position(|row| matches!(row, panels::Row::Workspace(_)))
            .expect("the workspaces rail lists a heading");
        let path = match &rows[heading] {
            panels::Row::Workspace(at) => data.workspaces[*at].path.clone(),
            _ => unreachable!(),
        };

        // A workspace heading folds what is under it away, and says so: the
        // fold is remembered, which is the pair of actions it answers with.
        assert_eq!(
            click_region(
                &mut workbench,
                &data,
                120,
                38,
                &format!("sidebar.row.{heading}")
            ),
            vec![WbAction::Redraw, WbAction::SetPreferences]
        );
        assert_eq!(
            workbench.sidebar_index, heading,
            "the cursor did not follow"
        );
        assert!(workbench.rail.contains(&path), "the fold was not kept");
        // The next click on the same heading opens it again.
        assert_eq!(
            click_region(
                &mut workbench,
                &data,
                120,
                38,
                &format!("sidebar.row.{heading}")
            ),
            vec![WbAction::Redraw, WbAction::SetPreferences]
        );
        assert!(
            !workbench.rail.contains(&path),
            "the second click re-folded"
        );

        // A section caption is a heading, not a verb: the click takes the keys
        // and stops, because there is nothing under it to open.
        let rows = workbench.panel_rows(&data);
        let caption = rows
            .iter()
            .position(|row| matches!(row, panels::Row::Section(_)))
            .expect("the workspaces rail has a section caption");
        assert_eq!(
            click_region(
                &mut workbench,
                &data,
                120,
                38,
                &format!("sidebar.row.{caption}")
            ),
            vec![WbAction::Redraw],
            "a caption answered a verb"
        );
        assert_eq!(workbench.sidebar_index, caption);
    }

    /// The launchpad's parameter chips are pointer targets: a click runs the
    /// same verb `tab` + `enter` on that chip does, named by the chip's id.
    #[test]
    fn a_click_on_a_launchpad_chip_runs_the_verb_it_names() {
        let home = demo::launchpad();
        let (mut workbench, _rows) = frame(&home, 120, 38);
        for (id, command) in [
            ("launchpad.workspace", "/launchpad.workspace"),
            ("launchpad.model", "/launchpad.model"),
            ("launchpad.effort", "/launchpad.effort"),
            ("launchpad.approval", "/launchpad.approval"),
        ] {
            assert_eq!(
                click_region(&mut workbench, &home, 120, 38, id),
                vec![WbAction::Command(command.into())],
                "{id} answered something else"
            );
        }
    }

    /// The patch is a target as well as a pane: on a narrow frame the box shows
    /// one of the two, so the patch's first row is the way back to it — the same
    /// click meaning "the reader aimed at the diff".
    #[test]
    fn a_click_on_the_patch_keeps_the_keys_on_it() {
        let mut data = demo::chat();
        data.diff = Some(state::DiffView {
            files: [diff_review::DiffFile {
                path: "src/main.rs".into(),
                status: "M".into(),
            }]
            .into_iter()
            .collect(),
            patch: "diff --git a/src/main.rs b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
            ..state::DiffView::default()
        });
        // 80 columns is under the split: the box has room for one pane, and
        // `diff.patch` is only painted while the patch is the pane in view.
        let (mut workbench, _rows) = frame(&data, 80, 30);
        workbench.overlay = Some(Overlay::Diff);
        workbench.diff_patch_focus = true;
        workbench.render(&data, 80, 30);
        assert_eq!(
            click_region(&mut workbench, &data, 80, 30, "diff.patch"),
            vec![WbAction::Redraw]
        );
        assert!(
            workbench.diff_patch_focus,
            "a click on the patch handed the keys to the file list"
        );
    }

    /// The two preference rows that are menus behave like the key: the click
    /// lands the highlight on the row it hit and then opens what it names, so
    /// closing the menu leaves the reader where the pointer left them — back in
    /// `/preferences`, on that row, not back on the conversation.
    #[test]
    fn a_click_on_a_preference_row_opens_the_menu_it_names() {
        let data = demo::chat();
        let (mut workbench, _rows) = frame(&data, 120, 38);
        workbench.open_preferences();
        workbench.render(&data, 120, 38);

        let actions = click_region(&mut workbench, &data, 120, 38, "preferences.language");
        assert!(
            actions.contains(&WbAction::Redraw),
            "the language row answered {actions:?}"
        );
        assert_eq!(
            workbench.overlay,
            Some(Overlay::Picker(PickerKind::Language)),
            "the language row did not open the chooser"
        );
        assert_eq!(
            workbench.preferences_index,
            preferences::PreferenceRow::Language.index(),
            "the row under the pointer is not the row the menu closed back to"
        );
        // `esc` leaves the chooser and lands on `/preferences`, not the chat.
        workbench.handle(WbEvent::Key("escape".into()), &data);
        assert_eq!(workbench.overlay, Some(Overlay::Preferences));

        let actions = click_region(&mut workbench, &data, 120, 38, "preferences.theme");
        assert!(
            actions.contains(&WbAction::Redraw),
            "the theme row answered {actions:?}"
        );
        assert_eq!(workbench.overlay, Some(Overlay::Picker(PickerKind::Theme)));
        assert_eq!(
            workbench.preferences_index,
            preferences::PreferenceRow::Theme.index()
        );
    }

    /// `/fusion` typed into the draft answers with the same two-ish answers as
    /// the verb, gated by the switch the agent reported: off is a refusal that
    /// says so, on with a question is a submission, and on with no question yet
    /// is the verb staged with the cursor after the space — nothing sent.
    #[test]
    fn a_fusion_prompt_in_the_draft_is_gated_by_the_switch() {
        let mut data = demo::chat();
        data.input.text = "/fusion why is the sky blue".into();

        let mut ui = workbench();
        ui.render(&data, 120, 38);
        data.fusion_enabled = Some(false);
        let actions = ui.handle(WbEvent::Key("enter".into()), &data);
        assert!(
            matches!(actions.as_slice(), [WbAction::Notice(_)]),
            "a disabled switch refuses the prompt with a reason: {actions:?}"
        );

        let mut ui = workbench();
        ui.render(&data, 120, 38);
        data.fusion_enabled = Some(true);
        let actions = ui.handle(WbEvent::Key("enter".into()), &data);
        assert!(
            actions.iter().any(
                |action| matches!(action, WbAction::Submit(text) if text.contains("sky blue"))
            ),
            "an enabled switch submits the question: {actions:?}"
        );
    }

    /// The rail's page keys answer nothing when the rail is not drawn: the window
    /// they would page does not exist, and a key that paged nothing must not cost
    /// a frame or move a cursor.
    #[test]
    fn the_rail_page_keys_answer_nothing_without_a_rail() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.render(&data, 120, 38);
        workbench.sidebar_visible = false;
        for key in ["shift+pageDown", "shift+pageUp"] {
            let actions = workbench.handle(WbEvent::Key(key.into()), &data);
            assert!(
                actions.is_empty(),
                "{key} paged a rail that is not on screen: {actions:?}"
            );
        }
    }

    /// The conversation cursor is a position in a list the transcript rebuilds
    /// under it, so both ends of that are answered here: a cursor past the end of
    /// a list that got shorter is pulled back onto the last row that still
    /// exists, and a cursor whose rows are gone altogether is dropped — the
    /// reader's next `enter` then submits the draft instead of opening a row that
    /// is not on screen.
    #[test]
    fn the_conversation_cursor_is_pulled_back_or_dropped_when_its_rows_move() {
        let mut data = demo::chat();
        data.messages = vec![md_link("https://example.com/a", "the site")].into();
        let mut workbench = workbench();
        workbench.render(&data, 150, 38);

        // A cursor the list no longer has the row for lands on its last row.
        workbench.chat_index = Some(4);
        let stop = workbench.selected_stop(&data);
        assert!(
            matches!(stop, Some(ChatStop::Link(0))),
            "the last row still answers: {stop:?}"
        );
        assert_eq!(
            workbench.chat_index,
            Some(0),
            "the cursor is pulled back onto it"
        );

        // Nothing left to stand on: the transcript is empty, so the cursor goes
        // and the surface has no conversation stop at all.
        data.messages = Vec::new().into();
        data.row_stops.clear();
        workbench.render(&data, 150, 38);
        assert!(workbench.selected_stop(&data).is_none());
        assert_eq!(
            workbench.chat_index, None,
            "a cursor with no row is no cursor"
        );
    }

    /// The delete box answers `enter` from a target it no longer has: a
    /// conversation switched away from under the question leaves the box open for
    /// a delete that would name nothing, so the box closes and nothing is
    /// deleted. A confirmation whose subject is gone is not a confirmation.
    #[test]
    fn the_delete_box_closes_when_its_target_is_gone() {
        let data = demo::chat();
        let mut workbench = workbench();
        workbench.overlay = Some(Overlay::DeleteSession);
        workbench.delete_target = None;

        let actions = workbench.handle(WbEvent::Key("enter".into()), &data);
        assert_eq!(
            actions,
            vec![WbAction::Redraw],
            "the box closes and asks for a repaint: {actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, WbAction::DeleteSession(_))),
            "nothing is deleted when the box names nothing"
        );
        assert_eq!(workbench.overlay, None, "the box is closed");
    }
}
