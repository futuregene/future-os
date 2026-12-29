//! Frame composition: the seven bands, the sidebar, and the overlays.
//!
//! One function per band, all of them feeding [`compose`], so "what is on row
//! 12" has exactly one answer. The overlays are painted last and register their
//! own hit regions, which is what makes a click inside the help box not land on
//! the panel underneath.
//!
//! Every band receives its [`Rect`] and returns rows that are exactly as wide.
//! `compose` never pads — a band that returns a short row is a bug this module
//! catches in `debug_assert` rather than papering over with spaces.

use crate::workbench::ansi::{self, fit, width};
use crate::workbench::i18n::{self, t, Key, Language};
use crate::workbench::image_view;
use crate::workbench::layout::{self, Layout, Rect};
use crate::workbench::picker::{self, PickerKind};
use crate::workbench::preferences;
use crate::workbench::state::{self, ActivityKind, GitRow, PanelId, WorkbenchData};
use crate::workbench::syntax;
use crate::workbench::theme::Palette;
use crate::workbench::widgets;
use crate::workbench::{launchpad, panels, Overlay, Workbench, HELP_KEYS, OVERLAY_CLOSE};

/// Compose one frame.
pub(crate) fn compose(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    w: u16,
    h: u16,
) -> Vec<String> {
    workbench.set_last_frame(w, h);
    workbench.clear_hits();
    workbench.set_cursor(None);
    let palette = workbench.palette;
    let columns = w as usize;
    let mut rows = vec![fit("", columns); h as usize];
    if w == 0 || h == 0 {
        return rows;
    }
    let sidebar_w = if workbench.sidebar_visible {
        workbench.sidebar_w
    } else {
        0
    };
    let frame: Layout = layout::layout_with_position(w, h, sidebar_w, workbench.sidebar_position);

    let lang = workbench.lang;
    let (header_lines, doors) = header(&palette, data, &frame, columns, &workbench.keys, lang);
    paint(&mut rows, frame.header, header_lines);
    for (id, (x, w)) in doors {
        workbench
            .hit_map()
            .push(Rect::new(x, frame.header.y, w, 1), id);
    }

    workbench.composer_width = widgets::input_content_width(frame.input.w as usize).max(1);
    let composer_extra = if data.on_launchpad() || frame.compact {
        0
    } else {
        // The draft's own rows decide how far the box grows above its band —
        // the rows it will *paint*, not the cursor's row: a draft whose cursor
        // sits above its last line still needs the rows below the cursor, and
        // measuring by the cursor made the band short so the box's closing rule
        // was what got cut. A draft that grew past the box takes rows from the
        // conversation — but never so many that the chat has nothing left.
        let rows = widgets::input_content_rows(frame.input.w as usize, &data.input, false);
        rows.saturating_sub(1)
            .min(frame.body.h.saturating_sub(3) as usize) as u16
    };
    if data.on_launchpad() {
        let lang = workbench.lang;
        let focused = workbench.launch_field.chip_id();
        let (lines, cursor) = launchpad::render(
            data,
            &palette,
            frame.body,
            workbench.hit_map(),
            lang,
            focused,
        );
        paint(&mut rows, frame.body, lines);
        workbench.set_cursor(cursor);
    } else {
        // The queue band needs its rows *before* the conversation is painted:
        // it takes them from the conversation's bottom, exactly like a draft
        // that grew the composer. `0` room means the box would leave the chat
        // nothing, and then the band is not drawn at all (`/queue` still is).
        let queue_lines = queue_band(
            workbench,
            data,
            &palette,
            frame.body.w as usize,
            frame
                .body
                .h
                .saturating_sub(composer_extra)
                .saturating_sub(3) as usize,
        );
        let queue_rows = queue_lines.len() as u16;
        let conversation_rect = Rect::new(
            frame.body.x,
            frame.body.y,
            frame.body.w,
            frame
                .body
                .h
                .saturating_sub(composer_extra)
                .saturating_sub(queue_rows),
        );
        // The band is claimed *before* it is painted: a link inside the
        // conversation registers its own cells while painting, and a region
        // claimed later would sit on top of them and answer every click with
        // "the chat" instead of with the link that was clicked.
        workbench.hit_map().push(frame.body, "chat");
        let lines = conversation(workbench, data, &palette, conversation_rect);
        paint(&mut rows, conversation_rect, lines);
        if queue_rows > 0 {
            // Directly above the composer, and inside the conversation's band:
            // one row per prompt the agent has accepted but not started.
            let band = Rect::new(
                frame.body.x,
                conversation_rect.bottom(),
                frame.body.w,
                queue_rows,
            );
            for (index, (id, _)) in queue_lines.iter().enumerate() {
                if let Some(id) = id {
                    workbench.hit_map().push(
                        Rect::new(band.x, band.y.saturating_add(index as u16), band.w, 1),
                        id.clone(),
                    );
                }
            }
            paint(
                &mut rows,
                band,
                queue_lines.into_iter().map(|(_, line)| line).collect(),
            );
        }
    }

    if let (Some(sidebar), Some(divider)) = (frame.sidebar, frame.divider) {
        workbench.hit_map().push(divider, "divider");
        paint(&mut rows, divider, divider_rows(&palette, divider));
        paint(
            &mut rows,
            sidebar,
            sidebar_rows(workbench, data, &palette, sidebar),
        );
    } else if layout::sidebar_fits(w) {
        // The reader closed the rail: leave its edge behind as a one-column
        // button that brings it back. A screen with no trace of the rail at all
        // makes `ctrl+b` the only way to find it, and a key nobody knows is the
        // same as no rail. The glyph sits in the same column as the collapse
        // arrow inside the rail, so one aim serves both directions.
        let left = workbench.sidebar_position == preferences::SidebarPosition::Left;
        let x = if left {
            frame.body.x
        } else {
            frame.body.right().saturating_sub(1)
        };
        let edge = Rect::new(x, frame.body.y, 1, frame.body.h);
        let mut lines: Vec<String> = vec![palette.text(palette.border, "│"); edge.h as usize];
        if let Some(first) = lines.first_mut() {
            *first = palette.text(palette.border, if left { "›" } else { "‹" });
        }
        paint(&mut rows, edge, lines);
        workbench.hit_map().push(edge, "sidebar.toggle");
    }

    // The input band. On the launchpad there is no band: the composer *is* the
    // body, and repeating a prompt box under it would be the same box twice.
    if !data.on_launchpad() {
        // The composer's title counts the images waiting to be sent: the box
        // itself has no room for a line, and an attachment that is invisible
        // until the prompt is sent is one the reader cannot check.
        //
        // While a compaction runs the title says so: a summary takes minutes, so
        // the box names what the conversation is busy with. It still sends —
        // the agent queues the prompt behind the checkpoint.
        let images = data.input.editor.image_attachment_count();
        let hint = t(workbench.lang, Key::InputHintChat);
        // The count is the picture's door, so the painter keeps the two halves
        // apart: the hit map needs the cells the count covers, and the hint is
        // what says where they start.
        let attachments = (images > 0 && !data.compacting)
            .then(|| i18n::render(workbench.lang, Key::AttachmentsInDraft, &[&images]));
        let title = if data.compacting {
            t(workbench.lang, Key::ComposerCompacting).to_string()
        } else if let Some(attachments) = &attachments {
            format!("{hint}{attachments}")
        } else {
            hint.to_string()
        };
        let (input_lines, cursor_column, cursor_row) = widgets::input_box(
            &palette,
            frame.input.w as usize,
            &data.input,
            &title,
            frame.compact,
            composer_extra as usize + 1,
        );
        let input_lines = input_lines
            .into_iter()
            .take(frame.input.h.saturating_add(composer_extra) as usize)
            .collect::<Vec<_>>();
        // The whole box is a focus target: the border is as much "the input"
        // to a reader aiming a pointer at it as the prompt row is.
        let input_rect = Rect::new(
            frame.input.x,
            frame.input.y.saturating_sub(composer_extra),
            frame.input.w,
            frame.input.h.saturating_add(composer_extra),
        );
        workbench.hit_map().push(input_rect, "input");
        // The attachment count on the box's title is the picture's own door: a
        // draft's image is invisible until it is sent (`[Image #n]` is a
        // marker, not the picture), so the cells that count it open the
        // preview box — the click the `/preview` verb used to spell.
        if let Some(attachments) = &attachments {
            if let Some((x, w)) =
                widgets::title_tail_cells(frame.input.w as usize, hint, attachments)
            {
                workbench.hit_map().push(
                    Rect::new(
                        frame.input.x.saturating_add(x),
                        frame.input.y.saturating_sub(composer_extra),
                        w,
                        1,
                    ),
                    "input.attachments",
                );
            }
        }
        paint(&mut rows, input_rect, input_lines);
        if workbench.overlay.is_none() {
            // The box is drawn at `frame.input.x`; the cursor has to be offset
            // by the same column or it lands in the rail's cells (the bug that
            // only showed once the rail was on the left, where `x` is not 0).
            // `- 2`, not `- 1`: the last column of a framed row is its right
            // border, and a caret parked on the border of a full line reads as
            // a stray block in the rail's gutter.
            let column =
                (cursor_column as usize).min(frame.input.w.saturating_sub(2) as usize) as u16;
            // The cursor's row is the box's own (it counts the title rule), not
            // "the last row the box grew to": a cursor above the draft's last
            // line sits above the box's bottom, and the two only coincide when
            // the cursor is at the end.
            workbench.set_cursor(Some((
                frame.input.x.saturating_add(column),
                input_rect.y.saturating_add(cursor_row as u16),
            )));
        }
    }

    if let Some(activity) = frame.activity {
        paint(
            &mut rows,
            activity,
            activity_row(workbench, data, &palette, activity.w as usize),
        );
    }
    paint(
        &mut rows,
        frame.status,
        status_row(data, &palette, frame.status.w as usize, workbench.lang),
    );
    if let Some(hint) = frame.hint {
        let columns = hint.w as usize;
        // A notice is "what the last action did" — a workspace chosen, a
        // preference saved — as much as it is a failure. Painting the whole row
        // in the error red made a successful choice look like a crash (the
        // reader asked why a red line followed a workspace switch); amber is the
        // attention colour the activity row already uses for "something is going
        // on", and the words themselves say which of the two it was.
        let row = match data.notice.as_deref() {
            // The band is one row; a notice that arrives with line breaks in it
            // (the update message used to be two sentences) is joined into one
            // sentence first, because a control character in a row is a line
            // break in the middle of the frame — see [`ansi::one_line`].
            Some(notice) => vec![fit(
                &palette.text(palette.amber, &format!(" {}", ansi::one_line(notice))),
                columns,
            )],
            None => hint_row(workbench, &palette, columns, frame.compact),
        };
        paint(&mut rows, hint, row);
    }

    // ── overlays ──────────────────────────────────────────────────────
    // Everything pushed from here on belongs to the overlay: the pointer is
    // resolved against this mark, so a control the overlay covers can never
    // answer a click meant for it (see `Workbench::overlay_mark`).
    let mark = workbench.hit_map().mark();
    workbench.set_overlay_mark(mark);
    match workbench.overlay {
        Some(Overlay::Help) => {
            let lines = help_box(workbench, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::Palette) => {
            let lines = palette_box(workbench, data, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::PanelFull) => {
            let lines = panel_box(workbench, data, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::Queue) => {
            let lines = queue_box(workbench, data, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::DeleteSession) => {
            let lines = delete_box(workbench, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(overlay @ (Overlay::Approval | Overlay::Diff | Overlay::Fork | Overlay::Worktree)) => {
            let lines = workflow_box(workbench, data, &palette, w, h, overlay);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::Git) => {
            let lines = git_box(workbench, data, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::Files) => {
            let lines = files_box(workbench, data, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::Picker(kind)) => {
            let lines = picker_box(workbench, data, &palette, w, h, kind);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::Preferences) => {
            let lines = preferences_box(workbench, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::Keybindings) => {
            let lines = keybindings_box(workbench, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        Some(Overlay::FilePreview) => {
            let lines = preview_box(workbench, data, &palette, w, h);
            paint_overlay(&mut rows, &palette, lines, columns);
            workbench.set_cursor(None);
        }
        None => {
            // The mention menu is not an overlay: it must not own the keys, or
            // typing after the sigil would stop reaching the draft. It is drawn
            // last, above whatever the surface painted, and the cursor stays.
            if workbench.mention.is_some() {
                // The row the composer's top edge is painted on, whatever the
                // draft's height: the menu sits *above* it, never on it.
                let input_top = if data.on_launchpad() {
                    frame.prompt_row.saturating_sub(1)
                } else {
                    frame.input.y.saturating_sub(composer_extra)
                };
                let (lines, geometry) =
                    mention_box(workbench, data, &palette, w, h, frame.input, input_top);
                paint_mention(&mut rows, &palette, lines, geometry, columns);
            }
        }
    }

    for row in &rows {
        debug_assert_eq!(
            width(row),
            columns,
            "a band returned a mis-sized row: {row:?}" // i18n: an invariant's panic, never drawn
        );
    }
    rows
}

/// Paint a band into the frame.
///
/// A band is a *rectangle*, not a row: the conversation and the input box stop
/// where the sidebar starts, so painting them has to splice into the row rather
/// than replace it. (Replacing would silently widen a 83-column band to the
/// terminal's 120 and the row would come out with 37 trailing blanks missing —
/// or, worse, overwrite the sidebar painted beside it.)
fn paint(rows: &mut [String], rect: Rect, lines: Vec<String>) {
    for (index, line) in lines.into_iter().take(rect.h as usize).enumerate() {
        let y = rect.y as usize + index;
        let Some(slot) = rows.get_mut(y) else {
            continue;
        };
        *slot = splice(slot, &line, rect.x as usize, rect.w as usize);
    }
}

/// Replace `width` columns of `base` at column `at` with `piece`.
fn splice(base: &str, piece: &str, at: usize, width: usize) -> String {
    let total = ansi::width(base);
    if total == 0 {
        return ansi::fit(piece, width);
    }
    if at == 0 && width >= total {
        return ansi::fit(piece, total);
    }
    let head = ansi::slice_cols(base, 0, at.min(total));
    let tail = ansi::slice_cols(base, (at + width).min(total), total);
    let mut out = String::with_capacity(base.len() + piece.len());
    out.push_str(&head);
    out.push_str(piece);
    out.push_str(&tail);
    // The band is the width it declared, so head + band + tail is exactly the
    // frame — `fit` here is a guard, not a fixup.
    ansi::fit(&out, total)
}

/// Paint a centred overlay: each row is composited over the frame, so the
/// surface behind it stays visible at the edges.
///
/// A row the painter left blank is that margin, not a row it painted: a box
/// starts below its own top margin, and painting that margin as a full-width
/// panel row put a lighter band over the page above every floating box — a
/// rectangle nothing in the box held, while the same rows below it were the
/// page's. Blank rows *after* the first painted one are still painted: a
/// full-height box (`/git`, the queue, the review surface) pads its own body,
/// and that padding is the box, not a margin.
fn paint_overlay(rows: &mut [String], palette: &Palette, lines: Vec<String>, columns: usize) {
    let mut painted = false;
    for (index, line) in lines.iter().enumerate() {
        if !painted && line.chars().all(|cell| cell == ' ') {
            continue;
        }
        painted = true;
        if let Some(slot) = rows.get_mut(index) {
            *slot = palette.on(palette.panel, &fit(line, columns), columns);
        }
    }
}

// ─── header ────────────────────────────────────────────────────────────────

fn header(
    palette: &Palette,
    data: &WorkbenchData,
    frame: &Layout,
    columns: usize,
    keys: &preferences::Keybindings,
    lang: Language,
) -> (Vec<String>, Vec<DoorSpan>) {
    let compact = frame.compact;
    // The right corner is a *composition*, never a cut string: each candidate is
    // whole (dot, version), and the widest one that fits is drawn. Cutting
    // a joined `● already-connected` is what once left a lone `●已` behind — a
    // Hanzi is two cells, so even a cell-accurate cut can strand half a word.
    // Everything in the corner is ASCII for the same reason: it degrades to its
    // dot cleanly, and the Chinese label lives in the status bar.
    let right_avail = (columns / 2).min((columns.saturating_sub(40)).max(columns / 3));
    let corner = header_right(palette, data, right_avail);
    // The surface's doors, beside the title: the chat list, then the two panel
    // browsers. A door is drawn only while a title still fits next to it — the
    // header's job is naming the conversation — and they are given up from the
    // tail, so the chat list is the last one standing: it is the only door with
    // no other pointer route (the rail is a keyboard surface, and a narrow frame
    // does not even put it beside the conversation).
    //
    // A door carries its chord — `[ctrl+r] 会话` — and it is the only place some
    // of them are named: the footer's hint row leaves the chat list out for
    // exactly this reason (see `hint_row`), so the header is where that key is
    // learned.
    let doors: Vec<Door> = vec![
        Door {
            id: "header.sessions",
            text: header_button(
                palette,
                keys,
                preferences::Action::Sessions,
                t(lang, Key::TabSessions),
            ),
        },
        Door {
            id: "header.files",
            text: header_button(
                palette,
                keys,
                preferences::Action::Files,
                t(lang, Key::FilesTitle),
            ),
        },
        Door {
            id: "header.git",
            // `git` is a proper noun: it reads the same in both languages, and
            // the panel's own title says `git · <repo>`.
            text: header_button(palette, keys, preferences::Action::Git, "git"),
        },
    ];
    let doors: Vec<Door> = doors
        .into_iter()
        .filter(|door| !door.text.is_empty())
        .collect();
    // The title's floor, in cells. A narrow row cannot spare the wide one: `24`
    // is a share of a comfortable row, and on a 50-column frame it would be
    // nearly half of it — the reason the chat list used to vanish on exactly the
    // screens with no other way to reach it.
    let room_for_left = if compact || columns < layout::NARROW_WIDTH as usize {
        12
    } else {
        24
    };
    // The row is one budget claimed by three things — the corner, the doors and
    // the title — and `fit_row` spends it on the doors first: a door is function
    // a reader can aim at, while the brand also stands in the window title and
    // `future --version` answers for the build.
    let brand_width = width("FUTURE OS · ") + usize::from(!compact);
    let (right, doors, brand) = fit_row(
        corner,
        widgets::status_dot(palette, data.connected),
        &doors,
        columns,
        room_for_left,
        brand_width,
    );
    let right_width = width(&right);
    let button = doors
        .iter()
        .map(|door| door.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let button_width = width(&button);
    // Spacing: the door is a control of its own, not the last word of the
    // title. With no door, the title still needs its cell before the corner.
    let (before, after) = if button_width > 0 {
        (2, 2)
    } else {
        (0, usize::from(right_width > 0))
    };
    let left_width = columns.saturating_sub(right_width + before + button_width + after);

    let mut lines: Vec<String> = Vec::new();
    if compact {
        let title = if data.session.title.is_empty() {
            "workbench".to_string()
        } else {
            data.session.title.clone()
        };
        let left = if brand {
            format!(
                "{} {}",
                palette.strong(palette.accent, "FUTURE OS"),
                palette.dim(&format!("· {title}"))
            )
        } else {
            format!(" {}", palette.dim(&title))
        };
        let left = fit(&left, left_width);
        let left_width = width(&left);
        let pad = columns.saturating_sub(left_width + before + button_width + after + right_width);
        lines.push(fit(
            &format!(
                "{left}{}{}{button}{}{right}",
                " ".repeat(pad),
                " ".repeat(before),
                " ".repeat(after)
            ),
            columns,
        ));
        return (lines, door_spans(&doors, left_width, pad + before));
    }

    let title = if data.session.title.is_empty() {
        "workbench"
    } else {
        &data.session.title
    };
    // The workspace the header names. A plain chat has no directory of its own —
    // it runs in the app's scratch folder — so it is named the way the rail and
    // the chip name it, rather than printing `~/.future/agent/workspace` as if
    // it were a checkout.
    let workspace = if data.session.chat {
        t(lang, Key::WorkspaceChat).to_string()
    } else if data.session.branch.is_empty() {
        data.session.cwd.clone()
    } else {
        format!("{} · @{}", data.session.cwd, data.session.branch)
    };
    let left = if brand {
        format!(
            " {} {}",
            palette.strong(palette.accent, "FUTURE OS"),
            palette.dim(&format!("· {title} · {workspace}"))
        )
    } else {
        format!(" {}", palette.dim(&format!("{title} · {workspace}")))
    };
    let left = fit(&left, left_width);
    let left_width = width(&left);
    let pad = columns.saturating_sub(left_width + before + button_width + after + right_width);
    let spans = door_spans(&doors, left_width, pad + before);
    (
        vec![
            fit(
                &format!(
                    "{left}{}{}{button}{}{right}",
                    " ".repeat(pad),
                    " ".repeat(before),
                    " ".repeat(after)
                ),
                columns,
            ),
            widgets::rule(palette, columns),
        ],
        spans,
    )
}

/// One door in the header: the chord and label it paints, and the hit region it
/// claims (`id`, the name the pointer is resolved against).
#[derive(Clone)]
struct Door {
    id: &'static str,
    text: String,
}

/// A painted region: the door's id and the cells it covers.
type DoorSpan = (&'static str, (u16, u16));

/// Where each header door landed, for the hit map — one region per button, each
/// on exactly the cells it is painted on.
///
/// `left` is where the title ended and `pad` how much slack sits between it and
/// the group, so a region never covers the gap in front of a button (a click in
/// the gap would otherwise open the panel next to the one aimed at).
fn door_spans(doors: &[Door], left: usize, pad: usize) -> Vec<DoorSpan> {
    let mut x = left + pad;
    let mut spans = Vec::new();
    for door in doors {
        let w = width(&door.text);
        if w == 0 {
            continue;
        }
        spans.push((door.id, (x as u16, w as u16)));
        // The single space that joins two doors.
        x += w + 1;
    }
    spans
}

/// The header's button: `[ctrl+f] 文件`, the same `[key] label` shape the
/// approval box uses for its answers — or the bare name when the action has no
/// chord, because `[] 文件` reads as a broken label.
///
/// A pointer target on a header row has to look like one, and the chord beside
/// the name is how a reader who never opened the help discovers the key.
fn header_button(
    palette: &Palette,
    keys: &preferences::Keybindings,
    action: preferences::Action,
    label: &str,
) -> String {
    let key = keys.key(action);
    let label = palette.strong(palette.iris, label);
    if key.is_empty() {
        return label;
    }
    format!(
        "{} {label}",
        palette.text(palette.iris, &format!("[{key}]"))
    )
}

/// The header's one row, resolved: how much of the corner is drawn, which doors
/// fit beside the title, and whether the brand still rides in front of it.
///
/// The row is one budget, and the buttons come first: the whole group is tried
/// with the richest decoration that fits — the brand and the build number, the
/// brand alone, then neither — and only then with doors from the tail, and never
/// with decoration again. A name that came back as the row narrowed would read as
/// a glitch, and a row short of a button is short of the name as well.
fn fit_row(
    corner: String,
    dot: String,
    doors: &[Door],
    columns: usize,
    room_for_left: usize,
    brand_width: usize,
) -> (String, Vec<Door>, bool) {
    for (right, brand) in [(&corner, true), (&dot, true), (&dot, false)] {
        let floor = room_for_left + if brand { brand_width } else { 0 };
        if columns >= row_reserve(doors, width(right)) + floor {
            return (right.clone(), doors.to_vec(), brand);
        }
    }
    for keep in (0..doors.len()).rev() {
        let kept = &doors[..keep];
        if columns >= row_reserve(kept, width(&dot)) + room_for_left {
            return (dot.clone(), kept.to_vec(), false);
        }
    }
    (dot, Vec::new(), false)
}

/// What a row costs beside the title: the corner, the doors as one painted run,
/// and the gaps that keep the three from reading as one word. Two cells either
/// side of the doors — one gap keeps the group from reading as the tail of a
/// truncated title, the other from reading as the corner's.
fn row_reserve(doors: &[Door], right_width: usize) -> usize {
    let group = door_group_width(doors);
    right_width + usize::from(right_width > 0) + group + usize::from(group > 0) * 4
}

/// How wide a run of doors paints: the buttons and the single spaces between.
fn door_group_width(doors: &[Door]) -> usize {
    doors.iter().map(|door| width(&door.text)).sum::<usize>() + doors.len().saturating_sub(1)
}

/// The header's right corner: the widest whole composition that fits `avail`.
///
/// The build number, and nothing else: the name is already on the left of this
/// row and in the window title, while a version is what a bug report needs. The
/// corner degrades to its dot — the connection state — when even that is too
/// wide.
///
/// ```text
/// v1.2.3 ●  →  ●
/// ```
fn header_right(palette: &Palette, data: &WorkbenchData, avail: usize) -> String {
    let point = widgets::status_dot(palette, data.connected);
    let mut candidates: Vec<String> = Vec::new();
    if !data.version.is_empty() {
        candidates.push(format!(
            "{point} {}",
            palette.dim(&format!("v{}", data.version))
        ));
    }
    candidates.push(point);
    candidates
        .into_iter()
        .find(|candidate| width(candidate) <= avail)
        .unwrap_or_default()
}

// ─── conversation ──────────────────────────────────────────────────────────

/// A picture the preview box wants on screen, in frame cells.
///
/// The frame is text and a bitmap is not: the terminal places it at a cell, out
/// of band. So the box asks for one here and the driver writes it after the
/// frame (`run::paint_images`), which is the only place that owns the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageRequest {
    /// A hash of the bytes that will be transmitted (the file, and the crop of
    /// it): unchanged means the picture is already on screen and only its
    /// placement has to be repeated.
    pub source: u64,
    /// Top-left cell of the picture, in frame coordinates.
    pub x: u16,
    pub y: u16,
    /// How much room the picture takes, in cells.
    pub columns: u16,
    pub rows: u16,
    /// The part of the image being shown, in pixels: the whole picture at 1x,
    /// the window a zoomed picture has been panned to otherwise.
    pub crop: (usize, usize, usize, usize),
}

/// A placement and the pixels it shows.
///
/// The two travel together because the driver needs both and the surface is the
/// only side that has them at the same time: the frame knows the cells (it laid
/// the rows out) and the data knows the picture. The pixels are an `Arc` inside
/// [`ImagePixels`], so carrying them per frame copies nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacedPicture {
    pub request: ImageRequest,
    pub pixels: image_view::ImagePixels,
}

/// The window of a picture that a zoomed, panned box shows, in pixels.
fn crop_of(
    pixels: &image_view::ImagePixels,
    cells_w: usize,
    cells_h: usize,
    pan: (usize, usize),
    shown_w: usize,
    shown_h: usize,
) -> (usize, usize, usize, usize) {
    let whole = (0, 0, pixels.width, pixels.height);
    if pixels.is_empty() || cells_w == 0 || cells_h == 0 {
        return whole;
    }
    let scale_x = pixels.width as f64 / cells_w as f64;
    let scale_y = pixels.height as f64 / cells_h as f64;
    let x0 = ((pan.0 as f64) * scale_x).floor().max(0.0) as usize;
    let y0 = ((pan.1 as f64) * scale_y).floor().max(0.0) as usize;
    let x1 = (((pan.0 + shown_w) as f64) * scale_x).ceil() as usize;
    let y1 = (((pan.1 + shown_h) as f64) * scale_y).ceil() as usize;
    let x0 = x0.min(pixels.width.saturating_sub(1));
    let y0 = y0.min(pixels.height.saturating_sub(1));
    let x1 = x1.clamp(x0 + 1, pixels.width).max(x0 + 1);
    let y1 = y1.clamp(y0 + 1, pixels.height).max(y0 + 1);
    (x0, y0, x1, y1)
}

/// A hash of what will be transmitted: the file and the crop of it.
fn image_source_key(
    path: &str,
    pixels: &image_view::ImagePixels,
    crop: (usize, usize, usize, usize),
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    pixels.width.hash(&mut hasher);
    pixels.height.hash(&mut hasher);
    crop.hash(&mut hasher);
    hasher.finish()
}

/// What a terminal without an image protocol shows in place of a picture: the
/// facts a reader can act on, on one screen, instead of a half-block mosaic.
fn unsupported_picture(
    palette: &Palette,
    lang: Language,
    name: &str,
    pixels: &image_view::ImagePixels,
    inner: usize,
) -> Vec<String> {
    let mut lines = vec![
        String::new(),
        palette.strong(palette.fg, &format!(" {name}")),
        palette.dim(&format!(" {}", image_view::describe(pixels))),
        String::new(),
    ];
    for line in wrap_words(
        t(lang, Key::PreviewImageUnsupported),
        inner.saturating_sub(2),
    ) {
        lines.push(palette.dim(&format!(" {line}")));
    }
    lines
}

/// Greedy word wrap by display cells (the picture's own sentence, which is a
/// sentence and not a row of a table).
fn wrap_words(text: &str, line_width: usize) -> Vec<String> {
    let line_width = line_width.max(1);
    let mut out: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if width(&candidate) > line_width && !line.is_empty() {
            out.push(std::mem::take(&mut line));
            line = word.to_string();
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// The hit id a transcript stop answers to.
///
/// Two namespaces, because a control shares its row with nothing but itself:
/// the rows that *open* something (a folded reply, a burst of work, a call's
/// body, a thinking marker) keep `chat.row.<row>`, while the control under a
/// message — copy, which changes nothing on screen — says what was pressed. A
/// shared id would make a click resolve to whichever stop the hit map saw
/// first.
fn stop_region_id(stop: &crate::components::chat_area::RowStop) -> String {
    use crate::components::chat_area::RowAction;
    match stop.action {
        RowAction::Copy { .. } => format!("chat.button.{}.copy", stop.row),
        RowAction::Process { .. }
        | RowAction::Burst { .. }
        | RowAction::Tool { .. }
        | RowAction::Thinking { .. } => format!("chat.row.{}", stop.row),
    }
}

/// What one `/fork` row says about its message: the first words of it, as one
/// line.
///
/// The row is a *label*, not the message: a markdown heading's `#` and the
/// blank lines between paragraphs are structure, and a frame that shows them
/// verbatim makes a column of `###` where the reader wants to recognise their
/// own question.
fn fork_preview(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.trim_start_matches('#').trim_start().to_string()
}

fn conversation(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    area: Rect,
) -> Vec<String> {
    let rows = area.h as usize;
    let columns = area.w as usize;
    if rows == 0 || columns == 0 {
        return Vec::new();
    }
    // One row of air between the last line and the composer's top rule: with
    // the transcript filling its band, the newest line sat *on* the box, which
    // reads as a clipped message rather than as a prompt waiting below it.
    let gap = usize::from(rows > 1);
    let visible = rows.saturating_sub(gap);
    // The key handler's ceiling is this number's other half: the transcript
    // band is measured here, and `Workbench::scroll` subtracts it from the row
    // count (see `chat_window`).
    workbench.chat_window = visible;
    // One definition of the conversation's text width, shared with the driver
    // that wraps the transcript — see `layout::chat_inner`.
    let padding = layout::chat_padding(area.w);
    let inner = layout::chat_inner(area.w);
    // The span cache is keyed by the width the transcript was wrapped at, and
    // this is that width.
    workbench.chat_inner = inner;
    let messages = &data.messages;
    let total = messages.len();
    // `chat_scroll` counts rows up from the tail; it is clamped to the offset
    // that puts the oldest row on the band's top row, so a stale offset from a
    // longer conversation — or from a taller band before the composer grew —
    // paints the top of the transcript instead of blank rows over it.
    let ceiling = total.saturating_sub(visible);
    let mut offset = workbench.chat_scroll_offset().min(ceiling);
    // The rows the reader can actually read at `offset`: the window, less the
    // row the badge takes off its bottom.
    // The rows a frame at `offset` actually paints: the window, minus the oldest
    // row when the `↑ 更早` marker is standing in front of it. The marker takes
    // one of the window's rows instead of the newest message — see the `badge`
    // note below — so every cursor walk that reveals a row has to know where
    // the painted window really starts.
    let painted_window = |offset: usize| -> (usize, usize) {
        let end = total.saturating_sub(offset);
        let start = end.saturating_sub(visible);
        (start.saturating_add(usize::from(start > 0)), end)
    };
    // `tab` can walk the cursor to a stop far above or below the window, and a
    // highlight nobody can see is not a cursor: the transcript follows it, the
    // way a search result brings itself into view. Only a cursor that *moved*,
    // though — the frame cannot tell one that just arrived from one the reader
    // left behind, and following the second one every frame is what made the
    // wheel spring back up the transcript instead of down it (see
    // [`Workbench::take_stop_reveal`]).
    if workbench.take_stop_reveal() {
        if let Some(row) = workbench.selected_stop_row(data) {
            let row = row.min(total.saturating_sub(1));
            let (start, end) = painted_window(offset);
            if row < start {
                // Up to it, not past it: a stop the walk stepped back to
                // belongs on the window's top row, and dropping the page a
                // screen further buries the rows the reader was about to read.
                // A top row is inside the ceiling by construction (`ceiling` is
                // the offset that puts the oldest row there), so this one needs
                // no clamp of its own.
                // One row less than the window: the marker takes one of them,
                // so the row walked to lands on the window's first message row.
                offset = total
                    .saturating_sub(row.saturating_add(visible.saturating_sub(1)).min(total))
                    .min(ceiling);
            } else if row >= end {
                // Two rows of room below it: one is the badge's, one is the row
                // itself, so the selection is never the line that gets dropped.
                // Clamped to the ceiling in the same frame: an offset past it
                // paints blank rows over the top of the transcript, and the next
                // frame then has to walk itself back — a second jump for a
                // reader who only pressed `tab`.
                offset = total
                    .saturating_sub(row.saturating_add(2).min(total))
                    .min(ceiling);
            }
        }
    }
    workbench.set_chat_scroll(offset);
    let end = total.saturating_sub(offset);
    let start = end.saturating_sub(visible);
    // The `↑ 更早` row costs one of the window's rows, and it stands in for the
    // oldest one: the window keeps its *bottom* (so the newest row is always
    // painted when the view follows the tail) and the row above the window's
    // top is what the marker says is there. Without this the marker was an extra
    // row that `truncate(visible)` paid for by dropping the newest message — the
    // last line of a long conversation was one the reader could not see.
    let badge = usize::from(start > 0);
    let shown = visible.saturating_sub(badge);
    let first = start.saturating_add(badge);
    // The stop the cursor is on, and the half of it that is a link: the paint
    // below needs `workbench` for its hit regions, and the lists it came from
    // borrow it.
    let selected_span = match workbench.selected_stop(data) {
        Some(crate::workbench::ChatStop::Link(index)) => workbench
            .link_spans(data)
            .get(index)
            .map(|span| (span.row, span.start, span.end)),
        _ => None,
    };
    // A row under the cursor is marked the same way a link is: the glyphs it is
    // made of reverse, so the highlight sits on the label rather than on a band.
    let selected_row_marked = match workbench.selected_stop(data) {
        Some(crate::workbench::ChatStop::Row(stop)) => Some((stop.row, stop.start, stop.end)),
        _ => None,
    };
    // Every span on a painted row answers a click, not just the one the cursor
    // is on: the pointer names its own target, and a link a reader can see but
    // not click is the one thing a terminal hyperlink cannot express (the
    // terminal's own `cmd+click` opens in the *browser*, which is no help for a
    // picture or another conversation).
    let visible_links: Vec<(usize, super::links::LinkSpan)> = {
        let spans = workbench.link_spans(data);
        spans
            .iter()
            .enumerate()
            .filter(|(_, span)| span.row >= first && span.row < end)
            .map(|(index, span)| (index, span.clone()))
            .collect()
    };
    // The transcript's own rows that answer a click, in the same window.
    let visible_rows: Vec<crate::components::chat_area::RowStop> = data
        .row_stops
        .iter()
        .filter(|stop| stop.row >= first && stop.row < end)
        .cloned()
        .collect();
    let mut lines: Vec<String> = Vec::new();
    if badge > 0 {
        lines.push(fit(
            &format!(" {} ", palette.dim(t(workbench.lang, Key::ChatOlderHint))),
            columns,
        ));
    }
    let pad = visible.saturating_sub(badge + shown);
    let mut marked: Option<String>;
    for (index, line) in messages.iter().enumerate().skip(first).take(shown) {
        let mut text = line.as_str();
        if let Some((row, from, to)) = selected_row_marked {
            if row == index {
                marked = Some(super::links::highlight(line, from, to));
                text = marked.as_deref().unwrap_or(line);
            }
        } else if let Some((row, from, to)) = selected_span {
            if row == index {
                marked = Some(super::links::highlight(line, from, to));
                text = marked.as_deref().unwrap_or(line);
            }
        }
        let row = format!("{}{}", " ".repeat(padding), fit(text, inner));
        lines.push(fit(&row, columns));
        let y = area
            .y
            .saturating_add(pad as u16)
            .saturating_add(badge as u16)
            .saturating_add((index - first) as u16);
        for (span_index, span) in visible_links.iter().filter(|(_, span)| span.row == index) {
            let from = span.start.min(inner);
            let to = span.end.min(inner);
            if to > from {
                workbench.hit_map().push(
                    Rect::new(
                        area.x
                            .saturating_add(padding as u16)
                            .saturating_add(from as u16),
                        y,
                        (to - from) as u16,
                        1,
                    ),
                    format!("chat.link.{span_index}"),
                );
            }
        }
        for stop in visible_rows.iter().filter(|stop| stop.row == index) {
            let from = stop.start.min(inner);
            let to = stop.end.min(inner);
            if to > from {
                workbench.hit_map().push(
                    Rect::new(
                        area.x
                            .saturating_add(padding as u16)
                            .saturating_add(from as u16),
                        y,
                        (to - from) as u16,
                        1,
                    ),
                    stop_region_id(stop),
                );
            }
        }
    }
    // Bottom-anchored like a chat view: a short conversation sits on the input
    // box, not against the header.
    let mut out = vec![fit("", columns); visible.saturating_sub(lines.len())];
    out.extend(lines);
    out.truncate(visible);
    if workbench.has_new_output() && !out.is_empty() {
        let badge = palette.strong(palette.accent, t(workbench.lang, Key::ChatNewOutput));
        let pad = columns.saturating_sub(width(&badge) + 1);
        let last = out.len() - 1;
        out[last] = fit(&format!("{}{}{}", " ".repeat(pad), badge, " "), columns);
        workbench.hit_map().push(
            Rect::new(
                area.x,
                area.bottom().saturating_sub(1 + gap as u16),
                area.w,
                1,
            ),
            "chat.latest",
        );
    }
    // The air itself: blank rows in the conversation's own width, so the band
    // is still filled exactly as tall as the layout says it is.
    out.extend(vec![fit("", columns); gap]);
    out.truncate(rows);
    out
}

/// How many queued prompts the band above the composer lists before it counts
/// the rest in one row. A band is a preview, not a queue manager — the count in
/// its title and `/queue` are what the rest of a long queue gets.
const QUEUE_BAND_ITEMS: usize = 4;

/// The rows of the queue band, as `(hit id, row)` pairs.
///
/// A prompt listed here is one the agent accepted and has not started yet: it
/// is deliberately absent from the transcript (`ChatArea::waits_in_queue`), so
/// this band is the whole answer to "did my message go?". One row per prompt, in
/// the order the agent will run them; `room` is how many rows the band may take
/// from the conversation.
///
/// It is a **box**, like the composer under it and the rail beside it: bare
/// dimmed lines on the canvas read as a continuation of the transcript, which
/// is what made the first version look pasted over the conversation. The title
/// carries the count (`排队 2 条 · 当前回复结束后一起发送`) and the door to the
/// manager sits on the rule's right end, where a panel's close chip sits.
fn queue_band(
    workbench: &Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    columns: usize,
    room: usize,
) -> Vec<(Option<String>, String)> {
    // The agent's rows first, then the ones this surface is still holding: a
    // submission the reader just handed over joins the queue at its tail, which
    // is where it will be when the agent lists it. Held rows are not the
    // agent's, so they take no hit — there is no run to recall yet.
    let items: Vec<&str> = data
        .queue
        .iter()
        .map(|item| item.text.as_str())
        .chain(data.queued_awaiting.iter().map(String::as_str))
        .collect();
    let total = items.len();
    // Two rules, a title and at least one prompt row: below that there is no
    // box to draw, and `/queue` is still a keystroke away.
    if total == 0 || room < 3 || columns < 12 {
        return Vec::new();
    }
    let lang = workbench.lang;
    let title = i18n::render(lang, Key::QueueBandTitle, &[&total]);
    // The count is the one word worth colour: it is what the reader came to
    // check, and the rest of the title only says when they go out.
    let count = total.to_string();
    let (before, after) = title
        .split_once(count.as_str())
        .map_or((title.as_str(), ""), |(before, after)| (before, after));
    let title = format!(
        "{}{}{}",
        palette.dim(before),
        palette.strong(palette.amber, &count),
        palette.dim(after)
    );
    // The door to the manager, on the rule's right end. Wide boxes get it; a
    // narrow one keeps the count, which is the part it cannot say elsewhere.
    let manage = t(lang, Key::QueueBandManage);
    // One cell of rule is kept between the chip and the title, and the chip
    // itself starts with a space so it never touches the right corner.
    let chip = (width(&title) + width(manage) + 6 <= columns)
        .then(|| palette.text(palette.iris, &format!(" {manage}")));
    let mut rows: Vec<(Option<String>, String)> = Vec::new();
    rows.push((
        Some("queue.open".to_string()),
        widgets::box_top_with_chip(palette, columns, &title, chip.as_deref()),
    ));
    // The box needs both rules before it can list anything.
    let item_room = room - 2;
    let shown = if total <= item_room.min(QUEUE_BAND_ITEMS) {
        total
    } else {
        // The `… more` row is one of the rows the list could have used, so the
        // band keeps promising a number that is true of what it does not show.
        item_room
            .saturating_sub(1)
            .min(QUEUE_BAND_ITEMS)
            .min(total - 1)
    };
    for (index, item) in items.iter().take(shown).enumerate() {
        // A queued prompt is shown as one line: the queue is a list of prompts,
        // not a second transcript. A draft that did include newlines keeps its
        // shape as a `↵` so the row still says where they are.
        let text = item.replace('\n', " ↵ ");
        let content = format!(
            " {}{}",
            palette.dim(&format!("{}. ", index + 1)),
            palette.body(&text)
        );
        rows.push((
            // The agent's own rows open the manager on that prompt; a row this
            // surface is holding has nothing there to open.
            (index < data.queue.len()).then(|| format!("queue.band.{index}")),
            widgets::box_row(palette, &content, columns),
        ));
    }
    let rest = total.saturating_sub(shown);
    if rest > 0 {
        // Not a prompt: the count row is nobody's verb, so it takes no hit.
        rows.push((
            None,
            widgets::box_row(
                palette,
                &format!(
                    "  {}",
                    palette.dim(&i18n::render(lang, Key::QueueBandMore, &[&rest]))
                ),
                columns,
            ),
        ));
    }
    rows.push((None, widgets::box_bottom(palette, columns)));
    rows
}

fn queue_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
) -> Vec<String> {
    let columns = (w as usize).min(76);
    // The queue is drawn at the left edge and padded to the full height, so its
    // surface is the whole box — claimed before any row so a row click wins.
    workbench
        .hit_map()
        .push(Rect::new(0, 0, columns as u16, h), "overlay.surface");
    let lang = workbench.lang;
    let (top, close) =
        widgets::box_top_with_close(palette, columns, t(lang, Key::QueueTitle), lang);
    let mut rows = vec![top];
    claim_close(workbench, 0, 0, close);
    rows.push(widgets::box_row(
        palette,
        t(workbench.lang, Key::QueueHint),
        columns,
    ));
    if data.queue.is_empty() {
        rows.push(widgets::box_row(
            palette,
            t(workbench.lang, Key::QueueEmpty),
            columns,
        ));
    }
    let room = (h as usize).saturating_sub(3).min(12);
    workbench.set_list_page(room);
    let first = workbench.queue_index.saturating_add(1).saturating_sub(room);
    for (index, item) in data.queue.iter().skip(first).take(room).enumerate() {
        let index = first + index;
        let marker = if index == workbench.queue_index {
            "› "
        } else {
            "  "
        };
        let text = item.text.replace('\n', " ↵ ");
        rows.push(widgets::box_row(
            palette,
            &fit(
                &format!("{marker}{}. {text}", index + 1),
                columns.saturating_sub(2),
            ),
            columns,
        ));
        workbench.hit_map().push(
            Rect::new(0, index.saturating_sub(first) as u16 + 2, columns as u16, 1),
            format!("queue.row.{index}"),
        );
    }
    rows.push(widgets::box_bottom(palette, columns));
    while rows.len() < h as usize {
        rows.push(fit("", columns));
    }
    rows
}

/// The confirm box in front of a delete: which conversation would go, where it
/// lives, and the two answers.
///
/// Small on purpose — it names one conversation and asks one question. The
/// surface owns the question; the deletion itself is the app's (`live`), which
/// is what lets the transcript and the rail move together afterwards.
fn delete_box(workbench: &mut Workbench, palette: &Palette, w: u16, h: u16) -> Vec<String> {
    use super::i18n;
    let lang = workbench.lang;
    let Some(target) = workbench.delete_target.clone() else {
        return Vec::new();
    };
    let content = vec![
        String::new(),
        format!(" {}", palette.strong(palette.fg, &target.title)),
        format!(
            " {}",
            palette.dim(&i18n::render(lang, Key::DeleteWhere, &[&target.workspace]))
        ),
        String::new(),
        format!(" {}", palette.body(t(lang, Key::DeleteBody))),
        String::new(),
        format!(" {}", palette.dim(t(lang, Key::DeleteHint))),
    ];
    let geometry = box_geometry(w, h, 60, content.len());
    claim_box(workbench, &geometry);
    framed(
        palette,
        t(lang, Key::DeleteTitle),
        content,
        w,
        h,
        &geometry,
        Chrome::Panel(lang),
    )
}

fn workflow_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
    overlay: Overlay,
) -> Vec<String> {
    use crate::workbench::workflows;
    let columns = (w as usize).clamp(
        1,
        if matches!(overlay, Overlay::Diff) {
            132
        } else {
            100
        },
    );
    let left = (w as usize).saturating_sub(columns) / 2;
    // Claim the box before anything inside it: a click on the title rule or a
    // blank row belongs to the overlay, not to the page behind it.
    workbench.hit_map().push(
        Rect::new(left as u16, 0, columns as u16, h),
        "overlay.surface",
    );
    let (title_key, hint_key) = match overlay {
        Overlay::Approval => (Key::ApprovalTitle, Key::ApprovalHint),
        Overlay::Diff => (Key::DiffTitle, Key::DiffHint),
        Overlay::Fork => (Key::ForkTitle, Key::ForkHint),
        Overlay::Worktree => (Key::WorktreeTitle, Key::WorktreeHint),
        _ => unreachable!(),
    };
    let lang = workbench.lang;
    let (top, close) = widgets::box_top_with_close(palette, columns, t(lang, title_key), lang);
    if overlay == Overlay::Diff {
        return diff_review_box(workbench, data, palette, h, w, columns);
    }
    let mut rows = vec![top];
    claim_close(workbench, left as u16, 0, close);
    if overlay != Overlay::Approval {
        rows.push(widgets::box_row(
            palette,
            t(workbench.lang, hint_key),
            columns,
        ));
    }
    let header = rows.len();
    let available = (h as usize).saturating_sub(header + 1);
    workbench.set_list_page(available);
    if available == 0 {
        rows.push(widgets::box_bottom(palette, columns));
        return indent(rows, left, w as usize);
    }
    let body = match overlay {
        Overlay::Fork => {
            if data.fork_points.is_empty() {
                vec![t(workbench.lang, Key::ForkEmpty).into()]
            } else {
                data.fork_points
                    .iter()
                    .enumerate()
                    .map(|(index, point)| {
                        // Whose message it is, then the text: a fork after a
                        // question and a fork after an answer are different
                        // points in the same list, and the label is the only
                        // thing telling them apart.
                        let role = match point.role {
                            crate::workbench::state::ForkRole::Assistant => {
                                t(workbench.lang, Key::ForkRoleAssistant)
                            }
                            crate::workbench::state::ForkRole::User => {
                                t(workbench.lang, Key::ForkRoleUser)
                            }
                        };
                        let prefix = format!("{}. {role} · ", index + 1);
                        let text = fork_preview(&point.text);
                        workflows::record_line(
                            index == workbench.workflow_index,
                            &prefix,
                            &[&text],
                            columns.saturating_sub(4),
                        )
                    })
                    .collect()
            }
        }
        Overlay::Approval => workflows::detail_lines(data, workbench.lang, "approval"),
        Overlay::Diff => Vec::new(),
        Overlay::Worktree => {
            if data.worktrees.is_empty() {
                vec![t(workbench.lang, Key::WorktreeEmpty).into()]
            } else {
                data.worktrees
                    .iter()
                    .enumerate()
                    .map(|(index, row)| {
                        // The arrow is the selection and nothing else: it used
                        // to mark the *current* worktree, so the overlay had no
                        // visible highlight at all and `down` looked dead.
                        // Which one the session is already in is a badge.
                        let badge = if row.current { "● " } else { "" };
                        workflows::record_line(
                            index == workbench.workflow_index,
                            badge,
                            &[&row.label, &row.description, &row.path],
                            columns.saturating_sub(4),
                        )
                    })
                    .collect()
            }
        }
        _ => Vec::new(),
    };
    // One record is one screen row, which is what makes `down` move the
    // highlight one row. A list body that reaches this point unwrapped is data,
    // and a long title would otherwise fold into two rows — the marker then
    // jumps two rows per press and the entries seem to skip. The detail
    // overlays are prose and keep wrapping.
    let body = if matches!(overlay, Overlay::Fork | Overlay::Worktree) {
        body.into_iter()
            .map(|line| fit(&line, columns.saturating_sub(4)))
            .collect()
    } else {
        body
    };
    // Selection follows the highlight; detail overlays use an independent
    // scroll, so moving a file selection does not discard its patch position.
    let scroll = if matches!(overlay, Overlay::Diff | Overlay::Approval) {
        workbench.overlay_scroll_offset()
    } else {
        workbench
            .workflow_index
            .saturating_add(1)
            .saturating_sub(available)
    };
    for (display, line) in workflows::wrapped(
        &body,
        columns.saturating_sub(4),
        scroll,
        available.saturating_sub(usize::from(overlay == Overlay::Approval)),
    )
    .into_iter()
    .enumerate()
    {
        if matches!(overlay, Overlay::Fork | Overlay::Worktree) {
            workbench.hit_map().push(
                Rect::new(
                    (left + 1) as u16,
                    rows.len() as u16,
                    columns.saturating_sub(2) as u16,
                    1,
                ),
                format!("workflow.row.{}", scroll + display),
            );
        }
        rows.push(widgets::box_row(palette, &line, columns));
    }
    if overlay == Overlay::Approval {
        let action_y = rows.len() as u16;
        let has_rule = data.approval.as_ref().is_some_and(|a| !a.rules.is_empty());
        let buttons = [
            (
                "y",
                palette.green,
                Key::ApprovalAllowOnce,
                "approval.y",
                true,
            ),
            (
                "a",
                palette.accent,
                Key::ApprovalAllowRule,
                "approval.a",
                has_rule,
            ),
            ("n", palette.red, Key::ApprovalDeny, "approval.n", true),
        ];
        let mut actions = String::new();
        let mut x = left + 1;
        // The buttons are placed as they are appended, so a box too narrow to
        // hold one must not register a target for text `box_row` clipped away:
        // an invisible button that still answers a click is a trap.
        let inner_right = left + columns.saturating_sub(1);
        for (key, color, label, id, enabled) in buttons {
            if !enabled {
                continue;
            }
            let button = format!("[{key}] {}  ", t(workbench.lang, label));
            let button_width = width(&button);
            if x < inner_right {
                let visible = button_width.saturating_sub(2).min(inner_right - x);
                if visible > 0 {
                    workbench
                        .hit_map()
                        .push(Rect::new(x as u16, action_y, visible as u16, 1), id);
                }
            }
            actions.push_str(&palette.strong(color, &button));
            x += button_width;
        }
        actions.push_str(&palette.dim(t(workbench.lang, Key::ApprovalHint)));
        rows.push(widgets::box_row(palette, &actions, columns));
    }
    rows.push(widgets::box_bottom(palette, columns));
    while rows.len() < h as usize {
        rows.push(fit("", columns));
    }
    indent(rows, left, w as usize)
}

// ─── sidebar ───────────────────────────────────────────────────────────────

fn divider_rows(palette: &Palette, rect: Rect) -> Vec<String> {
    // Exactly the divider's width — a band wider than its rect would push the
    // sidebar row one column past the frame.
    vec![fit(&palette.text(palette.border, "│"), rect.w as usize); rect.h as usize]
}

fn sidebar_rows(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    area: Rect,
) -> Vec<String> {
    let columns = area.w as usize;
    let mut lines: Vec<String> = Vec::with_capacity(area.h as usize);
    if area.h == 0 {
        return lines;
    }
    let tabs: Vec<(String, bool)> = PanelId::TABS
        .iter()
        .map(|panel| {
            (
                panel.label(workbench.lang).to_string(),
                *panel == workbench.panel,
            )
        })
        .collect();
    // The rail's collapse button owns its outer edge: on the left that is
    // column 0, so the strip starts one cell in — a tab painted over the button
    // would take the click that hides the rail.
    let inset = usize::from(workbench.sidebar_position == preferences::SidebarPosition::Left);
    let strip = widgets::tab_strip(palette, &tabs, columns.saturating_sub(inset));
    lines.push(fit(&format!("{}{strip}", " ".repeat(inset)), columns));
    // The rail's own collapse button, on the edge it will leave from: one column
    // at the outer edge, in the same place whether the rail is here or gone (see
    // the spine `compose` paints). A reader who aims at the arrow twice — once
    // to close, once to reopen — aims at the same cell.
    if columns >= 8 {
        let glyph = if workbench.sidebar_position == preferences::SidebarPosition::Left {
            "‹"
        } else {
            "›"
        };
        let at = if workbench.sidebar_position == preferences::SidebarPosition::Left {
            0
        } else {
            columns - 1
        };
        let strip = lines.pop().unwrap_or_default();
        lines.push(splice(&strip, &palette.text(palette.border, glyph), at, 1));
        workbench.hit_map().push(
            Rect::new(area.x + at as u16, area.y, 1, 1),
            "sidebar.toggle",
        );
    }
    // Each tab registers its own click region; tab labels are ` label ` wide.
    let mut x: u16 = inset as u16;
    for panel in PanelId::TABS {
        let tab_width = width(panel.label(workbench.lang)) as u16 + 2;
        workbench.hit_map().push(
            Rect::new(area.x + x, area.y, tab_width.min(area.w), 1),
            format!("sidebar.tab.{}", panel.id()),
        );
        x = x.saturating_add(tab_width + 1);
    }
    // The rail says which keys work on it. Every one of them lives behind
    // `shift`: the rail never holds the keyboard, so `↑↓` are the transcript's
    // and a reader who presses them here scrolls the conversation, not this
    // list. It costs the list one row and saves that guesswork.
    let footer = usize::from(area.h >= 4);
    let content = Rect::new(area.x, area.y + 1, area.w, area.h - 1 - footer as u16);
    let index = workbench.panel.index();
    let view = panels::PanelView {
        scroll: workbench.panel_scroll[index],
        selected: workbench.sidebar_index,
    };
    let lang = workbench.lang;
    let panel = workbench.panel;
    let model = workbench.panel_model(data);
    let frame = workbench.spinner_frame();
    let body = panels::render_model(
        panel,
        data,
        palette,
        content,
        view,
        workbench.hit_map(),
        lang,
        frame,
        "sidebar.row.",
        &model,
    );
    lines.extend(body);
    if footer == 1 {
        lines.push(rail_hint(
            lang,
            palette,
            columns,
            model.parent_at(view.selected).is_some(),
        ));
    }
    lines.truncate(area.h as usize);
    // A rail row carries no background of its own, the same as the chat beside
    // it: painting one here is what made the rail a black rectangle on any
    // terminal whose palette is not ours.
    while lines.len() < area.h as usize {
        lines.push(fit("", columns));
    }
    lines
}

// ─── activity / status / hint ──────────────────────────────────────────────

/// Cells the activity row keeps for what the session is doing — the spinner,
/// the kind, and a short detail after it — before its usage tail may claim
/// width. Without a floor the six-figure token counts would be the only text on
/// a narrow row, and "what is happening" is the row's first job.
const ACTIVITY_LEFT_CELLS: usize = 22;

fn activity_row(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    columns: usize,
) -> Vec<String> {
    let activity = &data.activity;
    let spinner = if activity.is_busy() {
        let glyph = format!("{} ", widgets::spinner(workbench.spinner_frame()));
        palette.text(palette.amber, &glyph)
    } else {
        palette.dim("· ")
    };
    // The two kinds whose label carries its own clock: a compaction makes no
    // tool calls, and a submission the agent has not acknowledged has not
    // started a run — the `· {n} 工具` tail below would count a zero at both,
    // and the seconds are the only thing either row can say.
    let clocked = |key: Key| {
        palette.text(
            palette.amber,
            &i18n::render(workbench.lang, key, &[&activity.elapsed_secs]),
        )
    };
    let kind = match activity.kind {
        ActivityKind::Idle => palette.dim(t(workbench.lang, Key::ActivityIdle)),
        ActivityKind::Compacting => clocked(Key::ActivityCompacting),
        ActivityKind::Sending => clocked(Key::ActivitySending),
        ActivityKind::Thinking => {
            palette.text(palette.amber, t(workbench.lang, Key::ActivityThinking))
        }
        ActivityKind::Tool => palette.text(palette.iris, t(workbench.lang, Key::ActivityTool)),
        ActivityKind::Streaming => {
            palette.text(palette.accent, t(workbench.lang, Key::ActivityStreaming))
        }
    };
    let mut left = format!(" {spinner}{kind}");
    if !activity.detail.is_empty() {
        left.push_str(&palette.dim(&format!(" {}", activity.detail)));
    }
    let counts_tools = !matches!(
        activity.kind,
        ActivityKind::Compacting | ActivityKind::Sending
    );
    if counts_tools && (activity.is_busy() || activity.tools > 0) {
        left.push_str(&palette.dim(&i18n::render(
            workbench.lang,
            Key::ActivityTools,
            &[&activity.elapsed_secs, &activity.tools],
        )));
    }
    let right = widgets::rate(
        palette,
        &data.usage,
        workbench.lang,
        columns.saturating_sub(ACTIVITY_LEFT_CELLS),
    );
    let right_width = width(&right);
    let left = fit(&left, columns.saturating_sub(right_width + 1));
    let pad = columns.saturating_sub(width(&left) + right_width);
    vec![fit(&format!("{left}{}{right}", " ".repeat(pad)), columns)]
}

fn status_row(
    data: &WorkbenchData,
    palette: &Palette,
    columns: usize,
    lang: Language,
) -> Vec<String> {
    let usage = data.usage;
    let model = if data.model.is_empty() {
        t(lang, Key::StatusNoModel).to_string()
    } else {
        data.model.clone()
    };
    // `model · effort · approval mode`: the desktop composer's three choices, in
    // its order. The file-permission level that used to sit here is gone with
    // the chip that set it — the desktop has no such control, and a setting no
    // other client shows is not worth a column of the status bar.
    let mode = match crate::approval_mode::ApprovalMode::from_wire(&data.mode) {
        Some(mode) => picker::approval_label(mode, lang),
        None if data.mode.trim().is_empty() => "—",
        None => data.mode.as_str(),
    };
    let left = format!(
        " {}{}",
        palette.strong(palette.fg, &model),
        palette.dim(&format!(
            " · {} · {}",
            if data.effort.is_empty() {
                "—"
            } else {
                i18n::effort_label(lang, &data.effort).unwrap_or(&data.effort)
            },
            mode
        ))
    );
    let bar_width = 12.min(columns / 6).max(4);
    let bar = widgets::progress(palette, usage.context_fraction(), bar_width, palette.accent);
    let right = format!(
        "{}{} {:.1}% · {}",
        palette.dim("ctx "),
        palette.body(&widgets::context_text(usage.ctx_used, usage.ctx_total)),
        usage.context_fraction() * 100.0,
        palette.dim(&widgets::cost_text(usage.cost)),
    );
    let right = format!("{bar} {}", palette.dim(&right));
    let right_width = width(&right);
    let left = fit(&left, columns.saturating_sub(right_width + 1));
    let pad = columns.saturating_sub(width(&left) + right_width);
    vec![fit(&format!("{left}{}{right}", " ".repeat(pad)), columns)]
}

/// The rail's own key hints: whole parts, dropped from the tail when the rail is
/// narrower than they are.
///
/// The rail is the one band the reader resizes, so its hint row has to survive a
/// drag: a chord cut in half (`shift+pgU`) is not a hint, and a rail 24 columns
/// wide cannot hold three of them. What survives is the front of the list — the
/// step keys first, because they are the ones a reader who just pressed `↑`
/// needs.
fn rail_hint(lang: Language, palette: &Palette, columns: usize, parent: bool) -> String {
    let parts = [
        t(lang, Key::RailHintStep),
        t(
            lang,
            if parent {
                Key::RailHintChildren
            } else {
                Key::RailHintPage
            },
        ),
        t(lang, Key::RailHintTabs),
    ];
    let mut keep = parts.len();
    loop {
        let row = format!(" {}", parts[..keep].join(" · "));
        if width(&row) <= columns || keep == 0 {
            return fit(&palette.dim(&row), columns);
        }
        keep -= 1;
    }
}

/// The one-line key hints, dropped **whole** from the tail when the terminal is
/// narrow.
///
/// A hinted key is a word, not a character stream: `ctrl+b 侧栏 · ctrl+n` (a cut
/// on the right) tells the reader nothing, and `· ctrl+` is not a hint at all.
fn hint_row(
    workbench: &Workbench,
    palette: &Palette,
    columns: usize,
    compact: bool,
) -> Vec<String> {
    use super::preferences::Action;
    // The order is the order a narrow row loses them: the tail goes first, so
    // the settings door sits ahead of the new-chat one — a reader hunting for it
    // is the one who cannot remember the key. `tab` is not listed any more: it
    // is the one key every terminal reader tries first, and the focus caret says
    // where it went; the cells it frees are what keep both `ctrl+q` and
    // `ctrl+n` on the row in English at 120 columns.
    //
    // The chat list (`ctrl+r 会话`) is not listed either: the header's own door
    // beside the title spells `[ctrl+r] 会话`, so a hint here would be the same
    // key taught twice on one screen. Its cells went to the entries above.
    //
    // `esc` leads the row because it is the one key whose meaning is a *place*
    // rather than a door: it walks the reader back — to the newest message from a
    // transcript they scrolled away from, out of an overlay or a menu that is
    // covering the chat. Two jobs, one key, so the label names both and the row
    // shows it whether or not either is true right now: a reader who has to
    // discover `esc` by pressing it in a box is the reader this line is for. The
    // boxes that answer it still print it in their own hint row (`FilesHint`,
    // `PickerHint*`, `HelpFooter`) — this is the surface's own copy, not theirs.
    //
    // `?` is a literal rather than `Action::Help`'s chord: help has no chord on
    // purpose (a printable key that opens a box cannot also be typed into the
    // draft), so the row names the character that opens it, as the help
    // overlay's own inline table does.
    let wide: Vec<(&str, Key)> = vec![
        ("esc", Key::HintBackToChat),
        (workbench.keys.key(Action::Sidebar), Key::HintSidebar),
        (workbench.keys.key(Action::Palette), Key::HintCommands),
        (workbench.keys.key(Action::Preferences), Key::HintSettings),
        (workbench.keys.key(Action::NewSession), Key::HintNewChat),
        ("?", Key::HintHelp),
    ];
    // A rebindable action whose chord the reader cleared (`preferences`, see
    // `default_key`) would otherwise be hinted as " 布局" — a hint with no key
    // is not a hint.
    let wide: Vec<(&str, Key)> = wide
        .into_iter()
        .filter(|(key, _)| !key.is_empty())
        .collect();
    let parts: &[(&str, Key)] = if compact {
        // Compact keeps the head of the row — `esc` and the three doors after it
        // — rather than squeezing all six into cells that cannot hold them.
        &wide[..5.min(wide.len())]
    } else {
        &wide
    };
    let items: Vec<String> = parts
        .iter()
        .map(|(key, action)| {
            format!(
                "{} {}",
                palette.text(palette.iris, key),
                palette.dim(t(workbench.lang, *action))
            )
        })
        .collect();
    let separator = palette.dim(" · ");
    let mut keep = items.len();
    loop {
        let row = format!(" {}", items[..keep].join(&separator));
        if width(&row) <= columns || keep == 0 {
            return vec![fit(&row, columns)];
        }
        keep -= 1;
    }
}

// ─── overlays ──────────────────────────────────────────────────────────────

/// The width the picker asks for (a terminal narrower than this shrinks the
/// box instead of clipping the rows).
const PICKER_WIDTH: u16 = 76;

/// A box of `content` rows, centred, used by all three overlays.
fn framed(
    palette: &Palette,
    title: &str,
    content: Vec<String>,
    w: u16,
    h: u16,
    geometry: &BoxGeometry,
    chrome: Chrome,
) -> Vec<String> {
    paint_box(palette, title, content, w, h, geometry, chrome)
}

/// What a box's top border carries, beyond its title.
///
/// Every panel gets the close chip ([`widgets::box_top_with_close`]); the mention
/// menu is the one box drawn with [`Chrome::Plain`], because it is a completion
/// list that closes as the reader types rather than a panel they opened — a
/// close button there would be a button for something that was never "open".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Chrome {
    /// A panel: the chip, labelled in this language.
    Panel(Language),
    /// The bare rule.
    Plain,
}

/// Where a centred box lands. One struct for the painter and for anything that
/// has to name a row afterwards (the picker's hit regions), so a click cannot
/// be resolved against a rectangle the box was not drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BoxGeometry {
    w: u16,
    h: u16,
    left: u16,
    top: u16,
}

/// The cells a palette row gives its label (the verb or the skill name).
const PALETTE_LABEL_CELLS: usize = 20;

/// The narrowest frame the palette splits into two columns on.
///
/// Below it a column would hold a truncated label and no description, which is
/// worse than one list: the split is a *widening*, not the layout.
const PALETTE_SPLIT_MIN_WIDTH: u16 = 96;

/// The widest the split gets: two readable columns and the gap between them,
/// and no wider — a box that filled the frame would stop reading as one.
const PALETTE_SPLIT_BOX: u16 = 120;

/// The cells between the verbs and the skills.
const PALETTE_SPLIT_GAP: usize = 2;

/// The box's width for a terminal of `w`: the requested width, never narrower
/// than 40 columns (a box narrower than that cannot hold a row and its value),
/// never wider than the frame.
fn box_width(w: u16, min_width: u16) -> u16 {
    w.min(min_width.max(40))
}

fn box_geometry(w: u16, h: u16, min_width: u16, content_len: usize) -> BoxGeometry {
    let box_w = box_width(w, min_width);
    let box_h = h.min((content_len + 2) as u16).max(3).min(h);
    BoxGeometry {
        w: box_w,
        h: box_h,
        left: (w - box_w) / 2,
        top: (h.saturating_sub(box_h)) / 3,
    }
}

/// Claim a centred box for the overlay that is about to paint into it.
///
/// The hit map is a stack painted in order, so this must be pushed **before**
/// the box's own rows: a row registered later still wins at its own cells, and
/// everything else in the box (its title rule, its padding, its hints) answers
/// as the overlay instead of leaking through to the page underneath.
///
/// The close chip on the box's top border is claimed here too, because every
/// box that claims a surface paints the same chip at the same place — see
/// [`widgets::close_cells`], which the painter and this map both read.
fn claim_box(workbench: &mut Workbench, geometry: &BoxGeometry) {
    workbench.hit_map().push(
        Rect::new(geometry.left, geometry.top, geometry.w, geometry.h),
        "overlay.surface",
    );
    let cells = widgets::close_cells(geometry.w as usize, workbench.lang);
    claim_close(workbench, geometry.left, geometry.top, cells);
}

/// Register the close chip drawn at `(left, top)`, as [`widgets::close_cells`]
/// places it on a `columns`-wide top border.
fn claim_close(workbench: &mut Workbench, left: u16, top: u16, cells: Option<(u16, u16)>) {
    if let Some((x, w)) = cells {
        workbench
            .hit_map()
            .push(Rect::new(left.saturating_add(x), top, w, 1), OVERLAY_CLOSE);
    }
}

/// Shift an overlay's rows right by `left` so the box is *drawn* where its hit
/// regions say it is. A centred hit region over a left-aligned box is a click
/// offset by half the margin — invisible at 120 columns, wrong at 160.
fn indent(rows: Vec<String>, left: usize, w: usize) -> Vec<String> {
    if left == 0 {
        return rows;
    }
    rows.into_iter()
        .map(|row| fit(&format!("{}{row}", " ".repeat(left)), w))
        .collect()
}

/// The preview box's control row: the picture's zoom, and the folder's
/// previous/next picture.
///
/// Every control here is also a key (`+`, `-`, `0`, `[`, `]`) and runs the same
/// handler — the row exists so a reader with a mouse does not have to learn the
/// chords, not as a second way to do things. A segment that would do nothing
/// (the ends of the folder, a terminal that cannot place a bitmap) is drawn dim
/// so the box never offers a live-looking target that is dead.
///
/// Returns the painted row and the segments it claims, left to right, as
/// `(hit id, width in cells)`. The caller turns the widths into coordinates
/// because only it knows where the box's left edge is; a segment carrying no
/// action still gets a `"overlay.surface"` entry, so the widths keep adding up
/// to what is on screen.
fn controls_row(
    workbench: &Workbench,
    palette: &Palette,
    inner: usize,
    images: bool,
) -> (String, Vec<(&'static str, u16)>) {
    // The width is measured the way the row is laid out — display columns,
    // where a Hanzi is two cells. Counting `chars()` put every region left of
    // its own label (`[缩小]` claimed four cells and paints six) and each later
    // button drifted further: in Chinese the row looked live, and a click on
    // `[上一张]` landed on the counter beside it and did nothing at all.
    fn segment(
        row: &mut String,
        regions: &mut Vec<(&'static str, u16)>,
        inner: usize,
        id: &'static str,
        plain: &str,
        painted: String,
    ) {
        let painted_w = width(plain).max(1);
        let used: usize = regions.iter().map(|(_, w)| usize::from(*w)).sum();
        let room = inner.saturating_sub(used);
        if room == 0 {
            // Clipped off the box: a target for text nobody can see is a trap.
            return;
        }
        if painted_w <= room {
            row.push_str(&painted);
            regions.push((id, painted_w as u16));
        } else {
            // Only the part that fits is painted, so only that part is a
            // target — and it is a whole one, not half a Hanzi.
            row.push_str(&ansi::clip(&painted, room));
            regions.push((id, room as u16));
        }
    }

    let lang = workbench.lang;
    let zoom = workbench.preview_zoom;
    let count = workbench.preview_siblings.len();
    let index = workbench.preview_index;
    let mut row = String::new();
    let mut regions: Vec<(&'static str, u16)> = Vec::new();

    segment(
        &mut row,
        &mut regions,
        inner,
        "overlay.surface",
        " ",
        " ".to_string(),
    );
    if images {
        let out_label = format!("[{}]", t(lang, Key::PreviewZoomOut));
        let out_live = zoom > 1;
        segment(
            &mut row,
            &mut regions,
            inner,
            super::ZOOM_OUT,
            &out_label,
            if out_live {
                palette.strong(palette.accent, &out_label)
            } else {
                palette.dim(&out_label)
            },
        );
        let zoom_label = format!(" {zoom}x ");
        segment(
            &mut row,
            &mut regions,
            inner,
            "overlay.surface",
            &zoom_label,
            palette.dim(&zoom_label),
        );
        let in_label = format!("[{}]", t(lang, Key::PreviewZoomIn));
        let in_live = zoom < super::MAX_PREVIEW_ZOOM;
        segment(
            &mut row,
            &mut regions,
            inner,
            super::ZOOM_IN,
            &in_label,
            if in_live {
                palette.strong(palette.accent, &in_label)
            } else {
                palette.dim(&in_label)
            },
        );
        let fit_label = format!("[{}]", t(lang, Key::PreviewFit));
        let fit_live = zoom > 1 || workbench.preview_pan != (0, 0);
        segment(
            &mut row,
            &mut regions,
            inner,
            super::ZOOM_FIT,
            &fit_label,
            if fit_live {
                palette.strong(palette.accent, &fit_label)
            } else {
                palette.dim(&fit_label)
            },
        );
        segment(
            &mut row,
            &mut regions,
            inner,
            "overlay.surface",
            "   ",
            "   ".to_string(),
        );
    }
    if count > 1 {
        let prev_label = format!("[{}]", t(lang, Key::PreviewPrev));
        let prev_live = index > 0;
        segment(
            &mut row,
            &mut regions,
            inner,
            super::PREV_IMAGE,
            &prev_label,
            if prev_live {
                palette.strong(palette.accent, &prev_label)
            } else {
                palette.dim(&prev_label)
            },
        );
        let counter = format!(" {}/{} ", index + 1, count);
        segment(
            &mut row,
            &mut regions,
            inner,
            "overlay.surface",
            &counter,
            palette.dim(&counter),
        );
        let next_label = format!("[{}]", t(lang, Key::PreviewNext));
        let next_live = index + 1 < count;
        segment(
            &mut row,
            &mut regions,
            inner,
            super::NEXT_IMAGE,
            &next_label,
            if next_live {
                palette.strong(palette.accent, &next_label)
            } else {
                palette.dim(&next_label)
            },
        );
    }
    // Clip to the box: the frame is text, and a row longer than the box would
    // push its own border off the edge. `fit` clips by display columns, which
    // is what the segments above were measured in.
    (fit(&row, inner), regions)
}

fn paint_box(
    palette: &Palette,
    title: &str,
    content: Vec<String>,
    w: u16,
    h: u16,
    geometry: &BoxGeometry,
    chrome: Chrome,
) -> Vec<String> {
    let inner = geometry.w.saturating_sub(2) as usize;
    let mut lines: Vec<String> = Vec::with_capacity(h as usize);

    for _ in 0..geometry.top {
        lines.push(fit("", w as usize));
    }
    let top = match chrome {
        Chrome::Panel(lang) => {
            widgets::box_top_with_close(palette, geometry.w as usize, title, lang).0
        }
        Chrome::Plain => widgets::box_top(palette, geometry.w as usize, title),
    };
    lines.push(fit(
        &format!("{}{}", " ".repeat(geometry.left as usize), top),
        w as usize,
    ));
    for row in content
        .into_iter()
        .take(geometry.h.saturating_sub(2) as usize)
    {
        let body = fit(&row, inner);
        let framed_row = format!(
            "{}{}{}{}",
            " ".repeat(geometry.left as usize),
            palette.text(palette.border, "│"),
            palette.panel_row(&body, inner),
            palette.text(palette.border, "│"),
        );
        lines.push(fit(&framed_row, w as usize));
    }
    lines.push(fit(
        &format!(
            "{}{}",
            " ".repeat(geometry.left as usize),
            widgets::box_bottom(palette, geometry.w as usize)
        ),
        w as usize,
    ));
    lines
}

/// The review surface is two independent viewports. A patch scroll never moves
/// the file navigator, and the current file is named above its own patch.
fn diff_review_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    h: u16,
    w: u16,
    columns: usize,
) -> Vec<String> {
    use crate::workbench::workflows;
    let left = (w as usize).saturating_sub(columns) / 2;
    let (top, close) = widgets::box_top_with_close(
        palette,
        columns,
        t(workbench.lang, Key::DiffTitle),
        workbench.lang,
    );
    let mut rows = vec![top];
    claim_close(workbench, left as u16, 0, close);
    rows.push(widgets::box_row(
        palette,
        t(workbench.lang, Key::DiffHint),
        columns,
    ));
    let available = (h as usize).saturating_sub(3);

    if available == 0 {
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    }
    let Some(diff) = &data.diff else {
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    };
    if let Some(error) = &diff.error {
        rows.push(widgets::box_row(palette, error, columns));
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    }
    if diff.files.is_empty() {
        rows.push(widgets::box_row(
            palette,
            t(workbench.lang, Key::DiffClean),
            columns,
        ));
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    }
    // The cursor is the reader's position and moves with the key; the patch
    // on the right catches up only once the driver has reloaded it, so the
    // arrow must follow the cursor or `down` looks dead for a round trip.
    let cursor = workbench.workflow_index.min(diff.files.len() - 1);
    let selected = diff.selected.min(diff.files.len() - 1);
    let file_rows: Vec<String> = diff
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            let marker = if index == cursor { "›" } else { " " };
            // A dot marks the file whose patch is on the right right now,
            // which is a beat behind the cursor while a reload is in flight.
            let loaded = if index == selected { "·" } else { " " };
            format!("{marker}{loaded} {} {}", file.status, file.path)
        })
        .collect();
    let patch_rows = diff.patch.lines().map(str::to_string).collect::<Vec<_>>();
    let split = columns >= 92;
    let first_file = cursor.saturating_add(1).saturating_sub(available);
    let scroll = workbench.overlay_scroll_offset();
    if split {
        let left_w = ((columns - 5) / 3).clamp(24, 42);
        let right_w = columns.saturating_sub(left_w + 3);
        let patch = workflows::wrapped(&patch_rows, right_w.saturating_sub(2), scroll, available);
        let file_title = if workbench.diff_patch_focus {
            t(workbench.lang, Key::DiffFiles).to_string()
        } else {
            format!("› {}", t(workbench.lang, Key::DiffFiles))
        };
        for index in 0..available {
            let left_text = if index == 0 {
                file_title.clone()
            } else {
                file_rows
                    .get(first_file + index - 1)
                    .map(|line| fit(line, left_w.saturating_sub(2)))
                    .unwrap_or_default()
            };
            let right = patch.get(index).map(String::as_str).unwrap_or("");
            let y = rows.len() as u16;
            rows.push(widgets::box_row(
                palette,
                &format!(
                    " {} {} {}",
                    fit(&left_text, left_w),
                    palette.text(palette.border, "│"),
                    fit(right, right_w)
                ),
                columns,
            ));
            if index > 0 && first_file + index - 1 < diff.files.len() {
                workbench.hit_map().push(
                    Rect::new((left + 1) as u16, y, (left_w + 1) as u16, 1),
                    format!("diff.file.{}", first_file + index - 1),
                );
            }
        }
    } else if workbench.diff_patch_focus {
        let patch = workflows::wrapped(&patch_rows, columns.saturating_sub(4), scroll, available);
        for (index, line) in patch.iter().enumerate() {
            rows.push(widgets::box_row(palette, line, columns));
            if index == 0 {
                workbench.hit_map().push(
                    Rect::new((left + 1) as u16, 2, columns.saturating_sub(2) as u16, 1),
                    "diff.patch",
                );
            }
        }
    } else {
        for (index, line) in file_rows
            .iter()
            .skip(first_file)
            .take(available)
            .enumerate()
        {
            let y = rows.len() as u16;
            rows.push(widgets::box_row(
                palette,
                &fit(line, columns.saturating_sub(4)),
                columns,
            ));
            workbench.hit_map().push(
                Rect::new((left + 1) as u16, y, columns.saturating_sub(2) as u16, 1),
                format!("diff.file.{}", first_file + index),
            );
        }
    }
    close_box(&mut rows, palette, columns, h);
    indent(rows, left, w as usize)
}

/// Close an overlay box that has nothing to list, or that stopped at an error.
///
/// The box is the screen, not a window onto the rows: a section with no rows (a
/// clean working tree, no stash) or a failed read still fills its rectangle. A
/// box that stopped after its own four rows left the conversation underneath
/// showing through the rest of the panel — measured on the 改动 and 储藏 tabs of a
/// clean checkout.
fn close_box(rows: &mut Vec<String>, palette: &Palette, columns: usize, h: u16) {
    while rows.len() + 1 < h as usize {
        rows.push(widgets::box_row(palette, "", columns));
    }
    rows.push(widgets::box_bottom(palette, columns));
}

fn git_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
) -> Vec<String> {
    use crate::workbench::workflows;
    // The panel is the screen. A git browser reads two long documents side by
    // side — a graph whose subjects run past the divider, and a patch whose
    // lines are source code — and the old 132-column cap left the widest
    // terminals with a narrow window in the middle of an empty page. The
    // split's balance is the reader's, by dragging the divider.
    let columns = (w as usize).max(1);
    let left = (w as usize).saturating_sub(columns) / 2;
    // Claim the box before anything inside it, so a click on the title rule or
    // a blank row belongs to the panel and not to the page behind it.
    workbench.hit_map().push(
        Rect::new(left as u16, 0, columns as u16, h),
        "overlay.surface",
    );
    let lang = workbench.lang;
    let title = match data.git.as_ref().map(|git| git.repo.as_str()) {
        Some(repo) if !repo.is_empty() => format!(" git · {repo} "),
        _ => " git ".to_string(),
    };
    let (top, close) = widgets::box_top_with_close(palette, columns, &title, lang);
    let mut rows = vec![top];
    claim_close(workbench, left as u16, 0, close);

    // The tab strip. Its labels are the number keys, painted in the order
    // `GitSection::ALL` lists them, so what a reader sees and what `5` selects
    // are the same list. The numbers are dropped rather than the tabs when the
    // box is too narrow to spell both: six sections at 60 columns would
    // otherwise hide the last two, and a hidden tab is a key nobody presses.
    let section = data.git.as_ref().map(|git| git.section);
    let labels: Vec<(state::GitSection, String)> = state::GitSection::ALL
        .iter()
        .map(|candidate| (*candidate, t(lang, git_tab_key(*candidate)).to_string()))
        .collect();
    let numbered: usize = labels
        .iter()
        .enumerate()
        .map(|(index, (_, label))| width(&format!("{}. {label}", index + 1)) + 2)
        .sum::<usize>()
        + 2 * labels.len().saturating_sub(1);
    let numbered = numbered <= columns.saturating_sub(2);
    let mut strip = String::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (index, (candidate, text)) in labels.iter().enumerate() {
        if index > 0 {
            strip.push_str("  ");
        }
        let label = if numbered {
            format!("{}. {text}", index + 1)
        } else {
            text.clone()
        };
        let start = width(&strip);
        let painted = if section == Some(*candidate) {
            palette.strong(palette.iris, &format!(" {label} "))
        } else {
            palette.dim(&format!(" {label} "))
        };
        strip.push_str(&painted);
        spans.push((start, width(&label) + 2));
    }
    let y = rows.len() as u16;
    rows.push(widgets::box_row(palette, &strip, columns));
    for (index, (start, span)) in spans.iter().enumerate() {
        workbench.hit_map().push(
            Rect::new((left + 1 + start) as u16, y, *span as u16, 1),
            format!("git.tab.{index}"),
        );
    }
    rows.push(widgets::box_row(palette, t(lang, Key::GitHint), columns));
    let available = (h as usize).saturating_sub(4);
    if available == 0 {
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    }
    let Some(git) = &data.git else {
        rows.push(widgets::box_row(palette, t(lang, Key::GitNoRepo), columns));
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    };
    if let Some(error) = &git.error {
        for line in workflows::wrapped(
            std::slice::from_ref(error),
            columns.saturating_sub(4),
            0,
            available,
        ) {
            rows.push(widgets::box_row(palette, &line, columns));
        }
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    }

    // The cursor is the reader's position and moves with the key; the detail
    // catches up only once the driver has loaded it, so the arrow follows the
    // cursor rather than the loaded row or `down` looks dead for a round trip.
    let cursor = workbench
        .workflow_index
        .min(git.rows.len().saturating_sub(1));
    // One painted row of the list at a given width. The width is the pane's, so
    // a narrow box drops the tail of a field instead of letting `fit` cut a
    // field in the middle (which reads as a different value).
    // The columns are one block down the page, so what fits is decided once,
    // against the widest gutter in the page, rather than row by row.
    let widest = git
        .rows
        .iter()
        .map(|row| ansi::width(&row.prefix))
        .max()
        .unwrap_or(0);
    let row_text = |index: usize, offset: usize, width: usize| -> String {
        let Some(row) = git.rows.get(index) else {
            return String::new();
        };
        git_row_line(palette, row, offset, width, widest, index == cursor)
    };
    if git.rows.is_empty() {
        rows.push(widgets::box_row(
            palette,
            t(lang, git_empty_key(git.section)),
            columns,
        ));
        close_box(&mut rows, palette, columns, h);
        return indent(rows, left, w as usize);
    }

    let section_name = t(lang, git_tab_key(git.section)).to_string();
    let mut list_title = if workbench.git_detail_focus {
        format!("  {section_name}")
    } else {
        format!("› {section_name}")
    };
    if let Some(filter) = &git.filter {
        list_title.push_str(&format!(" · {filter}"));
    }
    // The log is one page of many: say so where the section's own name is, so
    // the reader knows the `↓` that does nothing at the bottom is in fact the key
    // that reads on.
    if git.more {
        list_title.push_str(&format!(" · {}", t(lang, Key::GitMore)));
    }
    let split = columns >= GIT_SPLIT_COLUMNS;
    // The page keys belong to the detail pane whenever it is on screen beside
    // the list, so the surface has to know which layout is painted.
    workbench.set_git_split(split);
    let detail_lines = if git.detail.is_empty() {
        vec![t(lang, Key::GitNoSelection).to_string()]
    } else {
        git.detail.clone()
    };
    // The detail is the pane with a body longer than the box, so it is the one
    // that scrolls: its offset is honoured whether or not it holds the keys,
    // which is what makes `pageDown` page it in the wide layout.
    let scroll = if split || workbench.git_detail_focus {
        workbench.overlay_scroll_offset()
    } else {
        0
    };

    if split {
        let inner = columns.saturating_sub(2);
        // The list's share is the reader's, dragged on the divider; both panes
        // keep a floor so neither can be squeezed to nothing.
        let left_w = workbench.git_list_width(inner);
        // `│` plus one cell of air on either side, inside the border: the row's
        // content must be exactly `inner` cells or `box_row` clips its tail.
        let right_w = inner.saturating_sub(left_w + 4);
        workbench.set_git_geometry(inner, left_w);
        let body_rows = available.max(1);
        workbench.set_list_page(body_rows.saturating_sub(1));
        let first = cursor
            .saturating_add(1)
            .saturating_sub(body_rows.saturating_sub(1));
        let detail = git_detail_pane(
            palette,
            &detail_lines,
            workbench.git_detail_x,
            right_w.saturating_sub(2),
            scroll,
            body_rows.saturating_sub(1),
        );
        workbench.set_git_detail_rows(detail.total);
        let detail_title = git_detail_title(
            palette,
            workbench.git_detail_focus,
            t(lang, Key::GitDetail),
            &detail,
            body_rows.saturating_sub(1),
        );
        let detail_x = (left + 1 + left_w + 4) as u16;
        // The divider is a handle, not a rule: it is where the width ratio is
        // set, so it gets a hit region of its own on every body row.
        let divider_x = detail_x.saturating_sub(2);
        for index in 0..body_rows {
            let left_text = if index == 0 {
                list_title.clone()
            } else {
                fit(
                    &row_text(first + index - 1, workbench.git_list_x, left_w),
                    left_w,
                )
            };
            let right_text = if index == 0 {
                detail_title.clone()
            } else {
                detail
                    .rows
                    .get(index - 1)
                    .map(|line| fit(line, right_w))
                    .unwrap_or_default()
            };
            let y = rows.len() as u16;
            rows.push(widgets::box_row(
                palette,
                &format!(
                    " {} {} {}",
                    fit(&left_text, left_w),
                    palette.text(palette.border, "│"),
                    fit(&right_text, right_w),
                ),
                columns,
            ));
            workbench
                .hit_map()
                .push(Rect::new(divider_x, y, 1, 1), "git.divider");
            if index > 0 && first + index - 1 < git.rows.len() {
                workbench.hit_map().push(
                    Rect::new((left + 1) as u16, y, left_w as u16, 1),
                    format!("git.row.{}", first + index - 1),
                );
            }
            if index > 0 {
                workbench
                    .hit_map()
                    .push(Rect::new(detail_x, y, right_w as u16, 1), "git.detail");
            }
        }
    } else if workbench.git_detail_focus {
        let body_rows = available.max(1);
        workbench.set_list_page(body_rows);
        let detail = git_detail_pane(
            palette,
            &detail_lines,
            workbench.git_detail_x,
            columns.saturating_sub(4),
            scroll,
            body_rows,
        );
        workbench.set_git_detail_rows(detail.total);
        let title = git_detail_title(palette, true, t(lang, Key::GitDetail), &detail, body_rows);
        rows.push(widgets::box_row(palette, &title, columns));
        let top = rows.len() as u16;
        for detail_row in detail.rows.iter().take(body_rows.saturating_sub(1)) {
            rows.push(widgets::box_row(palette, detail_row, columns));
        }
        let painted = rows.len() as u16 - top;
        if painted > 0 {
            workbench.hit_map().push(
                Rect::new(
                    (left + 1) as u16,
                    top,
                    columns.saturating_sub(2) as u16,
                    painted,
                ),
                "git.detail",
            );
        }
    } else {
        let body_rows = available.saturating_sub(1).max(1);
        workbench.set_list_page(body_rows);
        let first = cursor.saturating_add(1).saturating_sub(body_rows);
        let mut y = rows.len() as u16;
        rows.push(widgets::box_row(palette, &list_title, columns));
        y += 1;
        for index in 0..body_rows {
            if first + index >= git.rows.len() {
                break;
            }
            let line = row_text(
                first + index,
                workbench.git_list_x,
                columns.saturating_sub(4),
            );
            rows.push(widgets::box_row(palette, &line, columns));
            workbench.hit_map().push(
                Rect::new((left + 1) as u16, y, columns.saturating_sub(2) as u16, 1),
                format!("git.row.{}", first + index),
            );
            y += 1;
        }
    }
    // The box is the screen, not a window onto the rows: a list shorter than the
    // box is padded inside it, so the bottom border stays on the last row and a
    // short repository does not paint a half-height panel.
    close_box(&mut rows, palette, columns, h);
    indent(rows, left, w as usize)
}

/// When the `/git` box splits into list and detail.
///
/// Nothing wraps in either pane any more — overlong rows pan with `←`/`→` —
/// so the gate is about reading two documents at once: below about a hundred
/// columns each half is narrower than a commit subject plus its graph, and one
/// pane at a time with `tab` is the better use of the cells.
const GIT_SPLIT_COLUMNS: usize = 108;

/// The tab label of one section — the same string the tab strip, the pane title
/// and the empty state print.
fn git_tab_key(section: state::GitSection) -> Key {
    match section {
        state::GitSection::Commits => Key::GitTabCommits,
        state::GitSection::Refs => Key::GitTabRefs,
        state::GitSection::Status => Key::GitTabStatus,
        state::GitSection::Stash => Key::GitTabStash,
        state::GitSection::Worktrees => Key::GitTabWorktrees,
        state::GitSection::Branches => Key::GitTabBranches,
    }
}

/// What an empty section says: "nothing here" differs from "the tree is clean",
/// and a reader who just staged everything must not read a clean tree as a
/// failed read.
fn git_empty_key(section: state::GitSection) -> Key {
    match section {
        state::GitSection::Commits => Key::GitEmptyCommits,
        state::GitSection::Refs => Key::GitEmptyRefs,
        state::GitSection::Status => Key::GitCleanStatus,
        state::GitSection::Stash => Key::GitEmptyStash,
        state::GitSection::Worktrees => Key::GitEmptyWorktrees,
        state::GitSection::Branches => Key::GitEmptyBranches,
    }
}

/// The colour the selected row is banded with.
///
/// The palette has no "selection" colour, so the band is the panel's own
/// brightness stepped twenty-eight RGB units *towards the text* and then read
/// back onto the grey ramp (232–255, the one ordered stretch of the 256-colour
/// table). Towards the text rather than away from it: a darker band on a dark
/// panel reads as a hole, and the step is small enough that the row's own
/// colours keep their contrast — measured on the default palette it is the
/// `#262626` panel with a `#444444` band.
fn selection_band(palette: &Palette) -> u8 {
    let towards: i32 = if crate::workbench::theme::is_light(palette) {
        -28
    } else {
        28
    };
    let target = crate::workbench::theme::luma(palette.panel) as i32 + towards;
    let target = target.clamp(0, 255);
    let step = (((target - 8) as f32) / 10.0).round().clamp(0.0, 23.0) as u8;
    232 + step
}

/// The colours lanes cycle through. Adjacent lanes never share one, so two
/// branches running side by side stay distinguishable at a glance — which is
/// what the graph is for.
fn lane_colour(palette: &Palette, lane: usize) -> u8 {
    [
        palette.iris,
        palette.green,
        palette.amber,
        palette.purple,
        palette.accent,
        palette.red,
    ][lane % 6]
}

/// Paint the log's graph gutter, one colour per lane.
///
/// A lane is at column `2n` and the cell to its right carries the connection
/// toward the next lane, so a glyph's lane is its column divided by two: a
/// branch keeps one colour for as long as it keeps one column. Vertical runs are
/// `│` and `●` rather than `|` and `*` so a lane reads as one line instead of a
/// dotted column, and a connection is drawn with verticals, horizontals and
/// elbows only — a diagonal would say two lanes crossed where they in fact
/// join.
///
/// Counting *characters* is counting cells here because the gutter is this
/// file's own vocabulary (`o M * ● │ ─ ┐ ┘ ┤ ┬ ┴` and spaces): the subject
/// travels after the record separator in `parse_log`, so no free text ever
/// reaches this string.
fn paint_graph(palette: &Palette, prefix: &str) -> String {
    // The commit's lane colours its horizontal: one connection, one colour. A
    // line repainted per segment would read as a different branch at every
    // elbow it passes.
    let mine = prefix
        .chars()
        .position(|glyph| glyph == 'o' || glyph == 'M' || glyph == '*')
        .map(|at| at / 2);
    let mut out = String::new();
    for (column, glyph) in prefix.chars().enumerate() {
        let lane = column / 2;
        let colour = lane_colour(palette, lane);
        let painted = match glyph {
            // A commit, a commit that joins lines, and a commit whose line is
            // folded into the bundle: tig's two plus the window's one, in the
            // lane's own colour so a branch keeps one colour from tip to
            // junction. Folded work must still read as a commit and not as a
            // junction, so it gets the strong weight too.
            'o' | 'M' | '*' => palette.strong(colour, &glyph.to_string()),
            // The badge other sections put in the gutter ("this is the one you
            // are on"), which is not a graph node.
            '●' => palette.strong(colour, "●"),
            '│' => palette.text(colour, "│"),
            // The bundle's thread, when this row has no commit in that column:
            // the same lane colour in a broken stroke, so it reads as "the lines
            // past the window run on" rather than as a lane of its own.
            '┊' => palette.text(colour, "┊"),
            '─' => palette.text(lane_colour(palette, mine.unwrap_or(lane)), "─"),
            '┐' | '┘' | '┤' | '┬' | '┴' => palette.text(colour, &glyph.to_string()),
            // The lane separator and anything a later glyph adds: left as it
            // is, so an unknown glyph is visible rather than silently dropped.
            other => other.to_string(),
        };
        out.push_str(&painted);
    }
    out
}

/// One field of a row in the colour its meaning earns: a ref is a name a reader
/// types, an id is what they copy, a date is a note beside the subject.
fn paint_kind(palette: &Palette, kind: state::GitKind, text: &str, selected: bool) -> String {
    match kind {
        state::GitKind::Ref => palette.text(palette.iris, text),
        state::GitKind::Decoration => paint_decorations(palette, text),
        state::GitKind::Sha => palette.text(palette.amber, text),
        state::GitKind::Meta => palette.dim(text),
        state::GitKind::Plain => {
            if selected {
                palette.strong(palette.fg, text)
            } else {
                palette.body(text)
            }
        }
    }
}

/// A commit's decorations, split so the three kinds inside one field read
/// apart: `HEAD -> …` is where the reader is, `tag:` keeps its own colour, and
/// every other ref is a branch.
fn paint_decorations(palette: &Palette, text: &str) -> String {
    let mut out = String::new();
    for (index, decoration) in text.split(", ").enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        let painted = if let Some(name) = decoration.strip_prefix("tag: ") {
            format!(
                "{} {}",
                palette.dim("tag:"),
                palette.text(palette.amber, name)
            )
        } else if decoration.starts_with("HEAD") {
            palette.strong(palette.green, decoration)
        } else {
            palette.text(palette.green, decoration)
        };
        out.push_str(&painted);
    }
    out
}

/// `columns` cells of `text` starting at `offset` — the horizontal scroll of a
/// pane that does not wrap.
///
/// The window is the pane's whole width: [`slice_cols`] keeps the styling of
/// what it keeps and turns a wide glyph cut by the window into spaces, so the
/// row still measures exactly `columns` and the two panes cannot drift apart.
fn pane_window(text: &str, offset: usize, columns: usize) -> String {
    if columns == 0 {
        return String::new();
    }
    let end = offset.saturating_add(columns);
    crate::workbench::ansi::pad(
        &crate::workbench::ansi::slice_cols(text, offset, end),
        columns,
    )
}

/// How much of a pane the subject must keep before the log's date-time and
/// committer columns are worth painting. A title cut to a few cells is not a
/// title, and those columns say what the detail pane beside the list already
/// says in full.
const MIN_SUBJECT: usize = 12;

/// The log's columns, cut from the right until the row can hold them *and*
/// [`MIN_SUBJECT`] cells of subject — a column is painted whole or not at all,
/// so a narrow box loses the committer first and the date-time last. Each cell is
/// already padded to its column's width, so dropping one from the right cannot
/// move what is left.
///
/// One space between columns, not two: the cells are already padded, and a
/// second space only pushes the graph — and with it every lane — away from the
/// name it belongs to.
fn log_columns(palette: &Palette, columns: &[String], graph_width: usize, pane: usize) -> String {
    let mut kept = columns;
    loop {
        if kept.is_empty() {
            return String::new();
        }
        let width: usize = kept.iter().map(|cell| ansi::width(cell)).sum();
        // One separator between the cells and one before the graph.
        let needed = width + kept.len() + graph_width + MIN_SUBJECT;
        if needed <= pane {
            break;
        }
        kept = &kept[..kept.len() - 1];
    }
    let mut text = String::new();
    for (index, cell) in kept.iter().enumerate() {
        if index > 0 {
            text.push(' ');
        }
        text.push_str(cell);
    }
    text.push(' ');
    palette.dim(&text)
}

/// One line of the `/git` list: the marker, the date-time and committer
/// columns, the graph in its lanes, then the row's fields each in the colour its
/// kind earns. The selected row is a band across the whole pane, so the eye
/// finds it without reading the marker — and the band keeps every field's own
/// colour (a reset inside the row is re-opened on the band, not left to the
/// panel's background).
///
/// The row is composed whole and then panned to `offset`: nothing is dropped
/// for being too wide, so `→` reaches the tail of a subject that runs past the
/// divider instead of finding it cut off — except the columns, which are dropped
/// whole when the pane cannot hold them *and* a readable subject.
///
/// `gutter` is the page's *widest* gutter, not this row's: each gutter is only
/// as wide as the row's own lanes, so rows differ in width, but the columns are
/// a block the eye reads down. A row that dropped the committer while its
/// neighbour kept it would break that with a ragged edge no reader can explain,
/// so the budget is measured against the widest gutter in the page: every row
/// keeps the same columns, and only the graph itself varies in width.
fn git_row_line(
    palette: &Palette,
    row: &GitRow,
    offset: usize,
    columns: usize,
    gutter: usize,
    selected: bool,
) -> String {
    let columns = columns.max(1);
    // Each lane already owns two cells (a glyph and the air beside it), so the
    // drawing ends in the one cell that separates it from the fields: the
    // refs, then the subject, start right after this row's own gutter.
    let graph = paint_graph(palette, &row.prefix);
    let side = log_columns(palette, &row.columns, gutter, columns);
    let full = if row.key.is_none() {
        // The graph continuing through a column: painted in the gutter, never
        // selectable, so it gets no arrow.
        format!("  {side}{graph}")
    } else {
        let marker = if selected {
            palette.strong(palette.accent, "› ")
        } else {
            "  ".to_string()
        };
        let lead = row
            .pieces
            .first()
            .map(|piece| piece.replace('\n', " ↵ "))
            .unwrap_or_default();
        let mut line = format!(
            "{marker}{side}{graph}{}",
            paint_kind(palette, row.kind(0), &lead, selected)
        );
        for (index, piece) in row.pieces.iter().enumerate().skip(1) {
            line.push_str(&palette.dim(" · "));
            line.push_str(&paint_kind(palette, row.kind(index), piece, selected));
        }
        line
    };
    let visible = pane_window(&full, offset, columns);
    if selected {
        palette.on(selection_band(palette), &visible, columns)
    } else {
        visible
    }
}

/// The detail pane's window onto its body: the body panned to `offset` and
/// scrolled to `scroll`, one row per line of the patch.
///
/// Nothing wraps: a patch line is source, and folding it at the divider turns
/// one logical row into two rows that a difference highlight and a `+`/`-` run
/// both read as separate changes. The pane pans instead, so an overlong line
/// is complete once the reader presses `→`.
struct GitDetailPane {
    rows: Vec<String>,
    /// How many painted rows the whole body is: one per line, since the lines
    /// are not folded.
    total: usize,
    /// The body row the window starts on — `scroll` clamped, so scrolling never
    /// runs past the end into a blank pane.
    first: usize,
}

fn git_detail_pane(
    palette: &Palette,
    body: &[String],
    offset: usize,
    width: usize,
    scroll: usize,
    height: usize,
) -> GitDetailPane {
    let height = height.max(1);
    let total = body.len();
    let first = scroll.min(total.saturating_sub(height));
    let rows = body
        .iter()
        .skip(first)
        .take(height)
        .map(|source| pane_window(&git_detail_line(palette, source), offset, width.max(1)))
        .collect();
    GitDetailPane { rows, total, first }
}

/// The detail pane's title row: which pane owns the keys (`›`) and, when the
/// body is longer than the pane, which rows of it are on screen — the reader
/// paging a long patch needs to know where they are in it.
fn git_detail_title(
    palette: &Palette,
    focused: bool,
    label: &str,
    pane: &GitDetailPane,
    height: usize,
) -> String {
    let mut title = format!("{}{label}", if focused { "› " } else { "  " });
    if pane.total > height.max(1) {
        let last = (pane.first + height).min(pane.total);
        let position = format!("{}-{}/{}", pane.first + 1, last, pane.total);
        title.push_str(&palette.dim(&format!(" · {position}")));
    }
    title
}

/// One painted row of the detail pane.
///
/// The row is painted whole and panned by its caller, so the classification
/// below sees the *entire* source line: the format's own precedence puts
/// `---`/`+++` file headers before removed and added lines, and a difference
/// header never changes meaning because the reader scrolled sideways.
fn git_detail_line(palette: &Palette, source: &str) -> String {
    let chunk = source.to_string();
    if source.starts_with("commit ") {
        return palette.strong(palette.amber, &chunk);
    }
    for label in ["Author:", "Date:", "Merge:"] {
        if let Some(rest) = chunk.strip_prefix(label) {
            return format!("{}{}", palette.dim(label), palette.body(rest));
        }
    }
    if source.starts_with("diff --git") || source.starts_with("@@") {
        return palette.text(palette.iris, &chunk);
    }
    if source.starts_with("+++") {
        return palette.text(palette.green, &chunk);
    }
    if source.starts_with("---") {
        return palette.text(palette.red, &chunk);
    }
    if source.starts_with('+') {
        return palette.text(palette.green, &chunk);
    }
    if source.starts_with('-') {
        return palette.text(palette.red, &chunk);
    }
    // A diffstat row — ` file | 24 ++++----` — keeps its bar in patch colours:
    // the width of the run is how a reader compares two files at a glance.
    if source.contains(" | ") {
        return paint_diffstat(palette, &chunk);
    }
    // The metadata lines a read produces: `index 1a2b3c4..`, mode changes, the
    // file summary under a stat, and the `\ No newline` marker a patch ends on.
    for dim in [
        "index ",
        "new file mode",
        "deleted file mode",
        "similarity index",
        "rename from ",
        "rename to ",
        "old mode ",
        "new mode ",
        "\\ No newline",
    ] {
        if source.starts_with(dim) {
            return palette.dim(&chunk);
        }
    }
    if let Some(rest) = chunk.strip_prefix("ref  ") {
        return format!(
            "{}  {}",
            palette.dim("ref"),
            palette.text(palette.iris, rest)
        );
    }
    palette.body(&chunk)
}

/// A diffstat row's bar: `+` runs green, `-` runs red, everything else in the
/// body colour. Runs are painted together so a bar of forty characters is one
/// escape pair rather than forty.
fn paint_diffstat(palette: &Palette, chunk: &str) -> String {
    let mut out = String::new();
    let mut run = String::new();
    let mut run_colour: Option<u8> = None;
    let flush = |out: &mut String, run: &mut String, colour: Option<u8>| {
        if run.is_empty() {
            return;
        }
        out.push_str(&match colour {
            Some(colour) => palette.text(colour, run),
            None => palette.body(run),
        });
        run.clear();
    };
    for glyph in chunk.chars() {
        let colour = match glyph {
            '+' => Some(palette.green),
            '-' => Some(palette.red),
            _ => None,
        };
        if colour != run_colour {
            flush(&mut out, &mut run, run_colour);
            run_colour = colour;
        }
        run.push(glyph);
    }
    flush(&mut out, &mut run, run_colour);
    out
}

/// Width the files panel asks for: a column of paths and their sizes needs
/// more than the rail's 36 cells and less than a 132-column diff.
const FILES_WIDTH: u16 = 100;

/// The files panel: this conversation's workspace as a tree.
///
/// The box's frame is painted here and its rows by the same renderer the rail
/// used to paint them (`panels::render_with`), at the box's *inner* width — so
/// a row is the row the panel's own model says it is, and the hit regions land
/// on exactly the cells they were drawn at.
fn files_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
) -> Vec<String> {
    let lang = workbench.lang;
    let columns = box_width(w, FILES_WIDTH) as usize;
    let inner = columns.saturating_sub(2);
    let left = (w as usize).saturating_sub(columns) / 2;
    // Claim the box before its rows, so a click on the title rule or a blank row
    // belongs to the panel and not to the page behind it.
    workbench.hit_map().push(
        Rect::new(left as u16, 0, columns as u16, h),
        "overlay.surface",
    );
    let title = match data.tree.root.trim() {
        "" => t(lang, Key::FilesTitle).to_string(),
        root => format!("{} · {root}", t(lang, Key::FilesTitle)),
    };
    let (top, close) = widgets::box_top_with_close(palette, columns, &title, lang);
    let mut rows = vec![top];
    claim_close(workbench, left as u16, 0, close);
    // The box is the frame's full height: a tree is read by scrolling it.
    let available = (h as usize).saturating_sub(3);
    if available == 0 {
        rows.push(widgets::box_bottom(palette, columns));
        return indent(rows, left, w as usize);
    }
    rows.push(widgets::box_row(palette, t(lang, Key::FilesHint), columns));
    let list = Rect::new(
        (left + 1) as u16,
        rows.len() as u16,
        inner as u16,
        available as u16,
    );
    workbench.set_list_page(available);
    let painted: Vec<String> = if data.tree.root.trim().is_empty() {
        // No workspace at all (the launchpad) is not an empty directory: the
        // tree has nothing to describe, so the panel says which of the two it is.
        let mut lines = vec![palette.dim(&fit(
            &format!("  {}", t(lang, Key::FilesNoWorkspace)),
            inner,
        ))];
        while lines.len() < available {
            lines.push(fit("", inner));
        }
        lines
    } else {
        let view = panels::PanelView {
            scroll: workbench.panel_scroll[PanelId::Files.index()],
            // The cursor is clamped to the tree on screen: switching
            // conversations can hand the panel a shorter tree, and a stale index
            // would be a window computed for a row that no longer exists.
            selected: workbench
                .files_index
                .min(data.tree.rows().len().saturating_sub(1)),
        };
        let frame = workbench.spinner_frame();
        panels::render_with(
            PanelId::Files,
            data,
            palette,
            list,
            view,
            workbench.hit_map(),
            lang,
            frame,
            // A tree is filtered by nothing but its own expansion: the rail's
            // folds belong to its two conversation panels.
            &panels::Folded::default(),
            "files.row.",
        )
    };
    for line in painted {
        rows.push(widgets::box_row(palette, &line, columns));
    }
    rows.push(widgets::box_bottom(palette, columns));
    indent(rows, left, w as usize)
}

fn help_box(workbench: &mut Workbench, palette: &Palette, w: u16, h: u16) -> Vec<String> {
    use super::preferences::ACTIONS;
    let lang = workbench.lang;
    let scroll = workbench.overlay_scroll_offset();
    let mut content: Vec<String> = Vec::new();
    content.push(palette.dim(t(lang, Key::HelpFooter)));

    // Grouped, not flat: the list is longer than one screen, and a reader
    // looking for "how do I change the model" should not have to read the
    // theme, copy and quit rows to find it.
    let row = |key: &str, description: &str, palette: &Palette| {
        format!(
            "   {}  {}",
            palette.text(palette.accent, &fit(key, 18)),
            palette.body(description)
        )
    };
    // A key table lists keys. An action with no chord has a typed door instead
    // (`/queue`, `/lang`, `/copy`, `/refresh`…), and the palette (`/`, `ctrl+p`)
    // is where every verb is spelled — so printing an empty-key row here (one
    // per chordless action, standing in the same column as the chords) spent a
    // line saying "there is nothing to say", and reprinting the palette's own
    // list below the table spent thirty-five more on a box the reader opens to
    // find a key. The shortcut *editor* still lists every action: that screen
    // exists to give the chordless ones a chord.
    let mut group = None;
    for action in ACTIONS {
        let key = workbench.keys.key(action);
        if key.is_empty() {
            continue;
        }
        if group != Some(action.group()) {
            if group.is_some() {
                content.push(String::new());
            }
            group = Some(action.group());
            content.push(format!(
                " {}",
                palette.strong(palette.iris, t(lang, action.group().title()))
            ));
        }
        content.push(row(key, t(lang, action.description()), palette));
    }
    // The keys that are not actions: they are spelled inside the composer or on
    // the pointer, so a rebind has nothing to bind.
    content.push(String::new());
    content.push(format!(
        " {}",
        palette.strong(palette.iris, t(lang, Key::HelpGroupInline))
    ));
    for (key, description) in HELP_KEYS {
        content.push(row(key, t(lang, description), palette));
    }
    // The verbs are not repeated here: the palette is one key away (`/` or
    // `ctrl+p`, spelled in the inline table above), and a second copy of that
    // list under the key table turned a box about keys into a scroll of
    // thirty-five commands the reader had not asked for.
    //
    // The window: the overlay scrolls rather than growing past the screen.
    let visible = h.saturating_sub(5) as usize;
    let max_scroll = content.len().saturating_sub(visible);
    let scroll = scroll.min(max_scroll);
    workbench.set_overlay_scroll(scroll);
    let content: Vec<String> = content.into_iter().skip(scroll).collect();
    let geometry = box_geometry(w, h, 72, content.len());
    claim_box(workbench, &geometry);
    framed(
        palette,
        t(lang, Key::HelpTitle),
        content,
        w,
        h,
        &geometry,
        Chrome::Panel(lang),
    )
}

fn preferences_box(workbench: &mut Workbench, palette: &Palette, w: u16, h: u16) -> Vec<String> {
    use super::preferences::{self, PreferenceRow};
    let lang = workbench.lang;
    let mut content = Vec::new();
    for (index, row) in preferences::PREFERENCE_ROWS.iter().enumerate() {
        let selected = index == workbench.preferences_index;
        let label = preferences::preference_label(*row, lang);
        let value = match row {
            PreferenceRow::Position => t(
                lang,
                if workbench.sidebar_position == preferences::SidebarPosition::Left {
                    Key::PrefLeft
                } else {
                    Key::PrefRight
                },
            )
            .to_string(),
            PreferenceRow::Width => String::new(),
            PreferenceRow::SidebarVisible => enabled(workbench.sidebar_visible, lang).to_string(),
            PreferenceRow::Mouse => enabled(workbench.mouse_capture, lang).to_string(),
            PreferenceRow::Notifications => enabled(workbench.notify.enabled, lang).to_string(),
            PreferenceRow::NotificationBell => enabled(workbench.notify.bell, lang).to_string(),
            // The two menus show what is in force: the language *preference*
            // (so a reader on `system` is not told they chose Chinese) and the
            // palette id the surface is actually painting.
            PreferenceRow::Language => workbench.language_pref.label(lang).to_string(),
            PreferenceRow::Theme => super::theme::label(workbench.palette.id),
            PreferenceRow::Shortcuts => "›".to_string(),
            PreferenceRow::Reset => "↺".to_string(),
        };
        let value = match row {
            PreferenceRow::Width => format!("‹ {:>2} ›", workbench.sidebar_w),
            // `‹ ›` says "this row steps through its values"; a lone `›` says
            // "this row opens something", the same mark `快捷键` wears.
            PreferenceRow::Position
            | PreferenceRow::SidebarVisible
            | PreferenceRow::Mouse
            | PreferenceRow::Notifications
            | PreferenceRow::NotificationBell => format!("‹ {value} ›"),
            PreferenceRow::Language | PreferenceRow::Theme => format!("{value} ›"),
            PreferenceRow::Shortcuts | PreferenceRow::Reset => value,
        };
        let marker = if selected { "›" } else { " " };
        let line = format!(
            " {marker} {}  {}",
            palette.text(palette.accent, &fit(label, 20)),
            palette.dim(&value)
        );
        content.push(if selected {
            palette.strong(palette.fg, &line)
        } else {
            line
        });
    }
    content.push(String::new());
    content.push(palette.dim(t(lang, Key::PreferencesHint)));
    let visible = h.saturating_sub(5).max(1) as usize;
    workbench.set_list_page(visible);
    let first = workbench
        .preferences_index
        .saturating_add(1)
        .saturating_sub(visible)
        .min(preferences::PREFERENCE_ROWS.len().saturating_sub(visible));
    let tail = content.split_off(preferences::PREFERENCE_ROWS.len());
    let content_len = visible.min(preferences::PREFERENCE_ROWS.len()) + tail.len();
    let geometry = box_geometry(w, h, 72, content_len);
    claim_box(workbench, &geometry);
    for (display, index) in (first..first + visible).enumerate() {
        let Some(row) = preferences::PREFERENCE_ROWS.get(index) else {
            continue;
        };
        let id = match row {
            PreferenceRow::Language => "preferences.language".to_string(),
            PreferenceRow::Theme => "preferences.theme".to_string(),
            PreferenceRow::Shortcuts => "preferences.shortcuts".to_string(),
            PreferenceRow::Reset => "preferences.reset".to_string(),
            _ => format!("preferences.row.{index}"),
        };
        workbench.hit_map().push(
            Rect::new(
                geometry.left + 1,
                geometry.top + 1 + display as u16,
                geometry.w.saturating_sub(2),
                1,
            ),
            id,
        );
    }
    let content = content
        .into_iter()
        .skip(first)
        .take(visible)
        .chain(tail)
        .collect();
    framed(
        palette,
        t(lang, Key::PreferencesTitle),
        content,
        w,
        h,
        &geometry,
        Chrome::Panel(lang),
    )
}

fn enabled(value: bool, lang: Language) -> &'static str {
    t(
        lang,
        if value {
            Key::PrefEnabled
        } else {
            Key::PrefDisabled
        },
    )
}

fn keybindings_box(workbench: &mut Workbench, palette: &Palette, w: u16, h: u16) -> Vec<String> {
    use super::preferences;
    let lang = workbench.lang;
    let mut content = Vec::new();
    for (index, action) in preferences::ACTIONS.iter().enumerate() {
        let selected = index == workbench.keybinding_index;
        let marker = if selected { "›" } else { " " };
        let waiting = selected && workbench.awaiting_keybinding;
        let key = if waiting {
            "…"
        } else {
            // `—` for an action with no default chord, in the padding helper's
            // terms: the column exists, the chord does not.
            match workbench.keys.key(*action) {
                "" => "\u{2014}",
                key => key,
            }
        };
        let customized = if workbench.keys.is_default(*action) {
            ""
        } else {
            " *"
        };
        let line = format!(
            " {marker} {}  {}{customized}",
            palette.text(palette.iris, &fit(key, 18)),
            palette.body(t(lang, action.description()))
        );
        content.push(if selected {
            palette.strong(palette.fg, &line)
        } else {
            line
        });
    }
    content.push(String::new());
    content.push(palette.dim(t(lang, Key::KeybindingsHint)));
    let visible = h.saturating_sub(5).max(1) as usize;
    workbench.set_list_page(visible);
    let first = workbench
        .keybinding_index
        .saturating_add(1)
        .saturating_sub(visible)
        .min(preferences::ACTIONS.len().saturating_sub(visible));
    let tail = content.split_off(preferences::ACTIONS.len());
    let content_len = visible.min(preferences::ACTIONS.len()) + tail.len();
    let geometry = box_geometry(w, h, 76, content_len);
    claim_box(workbench, &geometry);
    for (display, index) in (first..first + visible).enumerate() {
        if index < preferences::ACTIONS.len() {
            workbench.hit_map().push(
                Rect::new(
                    geometry.left + 1,
                    geometry.top + 1 + display as u16,
                    geometry.w.saturating_sub(2),
                    1,
                ),
                format!("keybinding.row.{index}"),
            );
        }
    }
    let content = content
        .into_iter()
        .skip(first)
        .take(visible)
        .chain(tail)
        .collect();
    framed(
        palette,
        t(lang, Key::KeybindingsTitle),
        content,
        w,
        h,
        &geometry,
        Chrome::Panel(lang),
    )
}

/// The command palette: a filter line and the matching verbs.
///
/// Every visible verb is a click target — the palette's whole point is not
/// having to know a chord, so an entry a pointer cannot press would leave the
/// menu open to the keyboard alone.
/// The preview box: a picture as half blocks (zoomable), or a document's text.
///
/// It is deliberately the largest overlay in the surface — it takes all but a
/// two-row margin — because a preview in a picker-sized box is a thumbnail, and
/// the reader opened it to *read* the thing.
fn preview_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
) -> Vec<String> {
    let lang = workbench.lang;
    let box_w = w.saturating_sub(4).max(20);
    let box_h = h.saturating_sub(2).max(5);
    let inner = box_w.saturating_sub(2) as usize;
    // The two borders, one blank line above the hint, and the hint itself — the
    // rows the content may *not* use, or the footer is what gets cut.
    let content_h = (box_h as usize).saturating_sub(4).max(1);
    let geometry = BoxGeometry {
        w: box_w,
        h: box_h,
        left: (w.saturating_sub(box_w)) / 2,
        top: (h.saturating_sub(box_h)) / 2,
    };
    claim_box(workbench, &geometry);
    workbench.set_list_page(content_h);

    let Some(preview) = data.preview.as_ref() else {
        let title = t(lang, Key::PreviewNothing).to_string();
        return preview_surface(
            palette,
            &title,
            vec![palette.dim(&format!(" {}", t(lang, Key::PreviewNothing)))],
            w,
            h,
            &geometry,
            lang,
        );
    };
    let zoom = workbench.preview_zoom;
    let scroll = workbench.preview_scroll;
    let mut content: Vec<String> = Vec::new();
    let hint = match preview {
        state::PreviewView::Loading { .. } => {
            content.push(palette.dim(&format!(" {}", t(lang, Key::PreviewLoading))));
            t(lang, Key::PreviewHintText)
        }
        state::PreviewView::Image { path, pixels } => {
            // A picture is shown either at its own resolution, by the terminal's
            // image protocol, or not at all.
            //
            // The half-block renderer this replaces drew a ▀ per cell pair: at a
            // hundred columns that is a 200-pixel-wide thumbnail of a 2000-pixel
            // photograph, which the reader opened the box to *see*, not to
            // squint at. So a terminal that can place a bitmap gets the pixels
            // (`ImageRequest`, painted by the driver after this frame), and a
            // terminal that cannot gets the picture's facts and an honest
            // sentence instead of a mosaic.
            let images = !matches!(
                crate::terminal_image::get_capabilities().images,
                crate::terminal_image::ImageProtocol::None
            );
            // One row of the box is its controls: zoom, fit, and the folder's
            // previous/next picture. They are text, so the picture starts below
            // them — a bitmap cannot share a cell with a glyph.
            let picture_h = content_h.saturating_sub(1).max(1);
            if images {
                let (cells_w, cells_h) =
                    image_view::fitted_cells(pixels.width, pixels.height, inner, picture_h, zoom);
                // Zoomed past the box, the window is what is on screen; it may
                // not be panned beyond the picture's own edge.
                let pan = image_view::clamp_pan(
                    workbench.preview_pan,
                    cells_w,
                    cells_h,
                    inner,
                    picture_h,
                );
                workbench.preview_pan = (pan.0 as i32, pan.1 as i32);
                let shown_w = cells_w.min(inner).max(1);
                let shown_h = cells_h.min(picture_h).max(1);
                let crop = crop_of(pixels, cells_w, cells_h, pan, shown_w, shown_h);
                let left = (inner.saturating_sub(shown_w) / 2) as u16;
                let top = (picture_h.saturating_sub(shown_h) / 2) as u16;
                workbench.image_requests.push(PlacedPicture {
                    request: ImageRequest {
                        // The *source* is what a repaint must not retransmit; the
                        // placement is the part that is cheap to repeat.
                        source: image_source_key(path, pixels, crop),
                        x: geometry.left + 1 + left,
                        y: geometry.top + 2 + top,
                        columns: shown_w as u16,
                        rows: shown_h as u16,
                        crop,
                    },
                    pixels: pixels.clone(),
                });
                // The box keeps its own background under the bitmap: the frame
                // is text, and the picture is a layer above it.
                content = vec![palette.panel_row("", inner); content_h];
                // The picture is also the drag surface: a press on it starts a
                // pan, which is the pointer's way of moving a zoomed picture.
                workbench.hit_map().push(
                    Rect::new(
                        geometry.left + 1 + left,
                        geometry.top + 2 + top,
                        shown_w as u16,
                        shown_h as u16,
                    ),
                    "preview.picture",
                );
            } else {
                content = unsupported_picture(palette, lang, preview.name(), pixels, inner);
                while content.len() < content_h {
                    content.push(String::new());
                }
            }
            let (row, controls) = controls_row(workbench, palette, inner, images);
            let mut x = geometry.left + 1;
            for (id, width) in controls {
                workbench
                    .hit_map()
                    .push(Rect::new(x, geometry.top + 1, width, 1), id.to_string());
                x += width;
            }
            content[0] = row;
            t(lang, Key::PreviewHintImage)
        }
        state::PreviewView::Markdown { text, .. } => {
            let mut renderer = crate::components::markdown::MarkdownRenderer::new();
            let lines = renderer.render_text(text, inner.saturating_sub(2));
            let (start, window) = window(&lines, scroll, content_h);
            // The offset the window settled on is written back: the painter's
            // clamp alone would leave the state ahead of the paint, and the next
            // `pageUp` would be spent walking that gap instead of the document
            // (the same reason the transcript and `/git` clamp their own offset).
            workbench.preview_scroll = start;
            content.extend(window.into_iter().map(|line| format!(" {line}")));
            t(lang, Key::PreviewHintText)
        }
        state::PreviewView::Text {
            lines, truncated, ..
        } => {
            if lines.is_empty() {
                content.push(palette.dim(&format!(" {}", t(lang, Key::PreviewEmptyFile))));
            }
            let (start, window) = window(
                lines,
                scroll,
                content_h.saturating_sub(usize::from(*truncated)),
            );
            workbench.preview_scroll = start;
            content.extend(
                window
                    .into_iter()
                    .map(|line| format!(" {}", painted(palette, &line))),
            );
            if *truncated {
                content.push(palette.dim(&format!(" {}", t(lang, Key::PreviewTruncated))));
            }
            t(lang, Key::PreviewHintText)
        }
        state::PreviewView::Unavailable { reason, .. } => {
            // An empty reason is "there is nothing here to show" — the box's own
            // sentence, in the reader's language. A reason is the loader's own
            // words (a permission error, a decoder's complaint) and is shown as
            // it came.
            let line = if reason.is_empty() {
                format!(" {}", t(lang, Key::PreviewNothing))
            } else {
                format!(" {}: {reason}", t(lang, Key::PreviewNothing))
            };
            content.push(palette.dim(&line));
            t(lang, Key::PreviewHintText)
        }
    };
    // The box is the screen less its two-row margin, whatever the document
    // holds: a body that stopped where the *text* stopped would end the box
    // early and leave the page underneath showing through below it, which is
    // what the last page of a long file and a one-line error both used to do.
    while content.len() < content_h {
        content.push(String::new());
    }
    content.push(String::new());
    content.push(palette.dim(&format!(" {hint}")));

    // The title names the file and, for a picture, what is being shown: the
    // dimensions and the zoom, so `+` is visibly doing something even before the
    // box is redrawn large enough to see.
    let title = match preview {
        state::PreviewView::Image { pixels, .. } => {
            format!(
                "{}  ·  {}  ·  {zoom}x",
                preview.name(),
                image_view::describe(pixels)
            )
        }
        _ => preview.name().to_string(),
    };
    preview_surface(palette, &title, content, w, h, &geometry, lang)
}

/// Paint the preview box, and cover the frame it sits in.
///
/// The box takes all but a two-row margin, so the margin is the only part of the
/// page it does not own — and a margin that showed the conversation through it
/// read as a box cut short, which is what a scrolled preview used to look like:
/// the rows below the box were the chat's own rows, and as the document scrolled
/// the band of chat under the box grew. Unlike a floating menu, a preview owns
/// the whole frame while it is open: its margin is the surface's background, so
/// nothing of the page is visible beside the box at any scroll position.
fn preview_surface(
    palette: &Palette,
    title: &str,
    content: Vec<String>,
    w: u16,
    h: u16,
    geometry: &BoxGeometry,
    lang: Language,
) -> Vec<String> {
    let surface = |line: String| {
        if line.chars().all(|cell| cell == ' ') {
            palette.panel_row("", w as usize)
        } else {
            line
        }
    };
    let mut lines: Vec<String> =
        paint_box(palette, title, content, w, h, geometry, Chrome::Panel(lang))
            .into_iter()
            .map(surface)
            .collect();
    while lines.len() < h as usize {
        lines.push(palette.panel_row("", w as usize));
    }
    lines
}

/// A previewed line with its syntax runs in the palette's token colours.
///
/// The classification happened when the file was read (`syntax::highlight`),
/// so this is a walk over spans — no scanning, no allocation beyond the row.
fn painted(palette: &Palette, line: &syntax::Line) -> String {
    if line.spans().is_empty() {
        return palette.body(line.text());
    }
    let mut out = String::with_capacity(line.text().len() * 2);
    for (run, token) in line.runs() {
        match token {
            Some(token) => out.push_str(&palette.token(token, run)),
            None => out.push_str(&palette.body(run)),
        }
    }
    out
}

/// `height` lines starting at `scroll`, clamped to the end of the text.
/// `height` lines starting at `scroll`, clamped to the last *full* page — and
/// the start it settled on, so the caller can store it back.
///
/// Clamping to the last row instead (the old `lines.len() - 1`) let the offset
/// run past the end: every press after that painted fewer rows than the box
/// holds, so the text climbed its own band while the box shrank under it and
/// the conversation showed through below — and coming back up had to pay the
/// whole overshoot before the document moved at all.
fn window<T: Clone>(lines: &[T], scroll: usize, height: usize) -> (usize, Vec<T>) {
    if lines.is_empty() || height == 0 {
        return (0, Vec::new());
    }
    let start = scroll.min(lines.len().saturating_sub(height));
    (
        start,
        lines[start..(start + height).min(lines.len())].to_vec(),
    )
}

fn palette_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
) -> Vec<String> {
    let rows = workbench.palette_rows(data);
    let selection = workbench.palette_index.min(rows.len().saturating_sub(1));
    let room = h.saturating_sub(6) as usize;
    workbench.set_list_page(room);
    // Two columns, verbs on the left and the agent's skills on the right, once
    // the frame leaves each list a readable description. The lists are disjoint
    // by construction (a command never reaches the model, a skill is a prompt
    // token it expands), so putting them side by side costs no ordering: the
    // single list below is what a narrow frame — or a filter that leaves one
    // kind — still gets.
    let commands = rows.iter().take_while(|row| !row.is_skill()).count();
    if w >= PALETTE_SPLIT_MIN_WIDTH && commands > 0 && commands < rows.len() {
        return palette_columns(workbench, palette, &rows, commands, selection, w, h);
    }
    let lang = workbench.lang;
    let query = workbench.palette_query.clone();
    // Keep the highlighted entry inside the window.
    let start = selection.saturating_sub(room.saturating_sub(1));
    let shown = rows.len().saturating_sub(start).min(room);
    // A heading is printed once, in front of the first row of its kind, so the
    // list stays one list to move through while still saying which rows are the
    // surface's verbs and which are skills the agent will expand.
    let mut headings = 0usize;
    let mut last: Option<bool> = None;
    for row in rows.iter().skip(start).take(shown) {
        if last != Some(row.is_skill()) {
            last = Some(row.is_skill());
            headings += 1;
        }
    }
    // The box is sized before its rows exist, because a row's click target is
    // placed with the same geometry that frames it: two filter lines above the
    // window, one rule below.
    let mut content_len = 2 + shown + headings;
    if rows.is_empty() {
        content_len += 1;
    }
    let geometry = box_geometry(w, h, 64, content_len);
    claim_box(workbench, &geometry);

    let mut content: Vec<String> = Vec::new();
    content.push(palette_filter_line(palette, &query, lang, false));
    content.push(String::new());
    if rows.is_empty() {
        content.push(palette.dim(t(lang, Key::PaletteEmpty)));
    }
    // A painted line is not the same number as a listed row once a heading is in
    // front of it, so the row's own target is placed from the line it drew on.
    let mut line = 0u16;
    let mut heading: Option<bool> = None;
    for (index, row) in rows.iter().enumerate().skip(start).take(shown) {
        if heading != Some(row.is_skill()) {
            heading = Some(row.is_skill());
            content.push(palette.dim(if row.is_skill() {
                t(lang, Key::PaletteSkillsHeading)
            } else {
                t(lang, Key::PaletteCommandsHeading)
            }));
            line += 1;
        }
        content.push(palette_row_line(
            palette,
            row,
            index == selection,
            geometry.w.saturating_sub(2) as usize,
        ));
        // Filter line, blank line, then the rows and their headings: the first
        // entry sits on the box's fourth line.
        workbench.hit_map().push(
            Rect::new(
                geometry.left + 1,
                geometry.top + 3 + line,
                geometry.w.saturating_sub(2),
                1,
            ),
            format!("palette.row.{index}"),
        );
        line += 1;
    }
    framed(
        palette,
        t(lang, Key::PaletteTitle),
        content,
        w,
        h,
        &geometry,
        Chrome::Panel(lang),
    )
}

/// The filter line both palette layouts open with. `split` picks the hint that
/// names the keys of the layout it sits in: `←`/`→` step between the columns,
/// and on a narrow frame there are no columns to step between.
fn palette_filter_line(palette: &Palette, query: &str, lang: Language, split: bool) -> String {
    format!(
        " {} {}",
        palette.text(palette.accent, "❯"),
        if query.is_empty() {
            palette.dim(t(
                lang,
                if split {
                    Key::PaletteFilterSplit
                } else {
                    Key::PaletteFilter
                },
            ))
        } else {
            palette.body(query)
        }
    )
}

/// One row of either layout: the selection marker, the label, its description.
///
/// `columns` is the whole width the row may use (one column, or the box), so the
/// description gets whatever the label and the two gaps leave — which is what
/// makes a two-column row truncate instead of pushing its neighbour off the box.
fn palette_row_line(
    palette: &Palette,
    row: &crate::workbench::PaletteRow,
    selected: bool,
    columns: usize,
) -> String {
    let marker = if selected { "›" } else { " " };
    let label = if row.is_skill() {
        format!("/{}", row.label())
    } else {
        row.label().to_string()
    };
    // Cells spent before the description: the marker and the space either side
    // of it, the label column, and the gap after it.
    let chrome = 3 + PALETTE_LABEL_CELLS + 2;
    let description = columns.saturating_sub(chrome).max(8);
    let body = format!(
        " {marker} {}  {}",
        palette.text(palette.iris, &fit(&label, PALETTE_LABEL_CELLS)),
        palette.dim(&fit(row.description(), description))
    );
    let body = if selected {
        palette.strong(palette.fg, &body)
    } else {
        body
    };
    ansi::pad(&body, columns)
}

/// The two-column palette: the surface's verbs on the left, the agent's skills
/// on the right, each with its own heading and its own window.
///
/// The selection stays one linear list (commands, then skills) because that is
/// what `↑`/`↓` walk and what the palette's index means; the columns are only a
/// second way to *see* it. `←`/`→` step between the columns, landing on the
/// neighbour's row at the same visual line.
#[allow(clippy::too_many_arguments)]
fn palette_columns(
    workbench: &mut Workbench,
    palette: &Palette,
    rows: &[crate::workbench::PaletteRow],
    commands: usize,
    selection: usize,
    w: u16,
    h: u16,
) -> Vec<String> {
    let lang = workbench.lang;
    let (left, right) = rows.split_at(commands);
    // The two headings share the first body line, so each column shows one row
    // fewer than the single-column palette has room for.
    let rows_room = h.saturating_sub(7) as usize;
    workbench.set_list_page(rows_room);
    let left_selected = selection < commands;
    let left_start = if left_selected {
        list_start(selection, left.len(), rows_room)
    } else {
        0
    };
    let right_start = if left_selected {
        0
    } else {
        list_start(selection - commands, right.len(), rows_room)
    };
    let shown = left
        .len()
        .saturating_sub(left_start)
        .min(rows_room)
        .max(right.len().saturating_sub(right_start).min(rows_room));
    let geometry = box_geometry(w, h, PALETTE_SPLIT_BOX, 3 + shown);
    claim_box(workbench, &geometry);
    let inner = geometry.w.saturating_sub(2) as usize;
    let left_column = inner.saturating_sub(PALETTE_SPLIT_GAP) / 2;
    let right_column = inner.saturating_sub(PALETTE_SPLIT_GAP) - left_column;

    let mut content: Vec<String> = Vec::new();
    content.push(palette_filter_line(
        palette,
        &workbench.palette_query,
        lang,
        true,
    ));
    content.push(String::new());
    content.push(format!(
        "{}{}{}",
        ansi::pad(
            &palette.dim(t(lang, Key::PaletteCommandsHeading)),
            left_column
        ),
        " ".repeat(PALETTE_SPLIT_GAP),
        palette.dim(t(lang, Key::PaletteSkillsHeading)),
    ));
    for offset in 0..shown {
        let drawn = |column: &[crate::workbench::PaletteRow],
                     start: usize,
                     base: usize,
                     width: usize,
                     palette: &Palette| {
            column
                .get(start + offset)
                .map(|row| {
                    let index = base + start + offset;
                    palette_row_line(palette, row, index == selection, width)
                })
                .unwrap_or_else(|| " ".repeat(width))
        };
        let left_line = drawn(left, left_start, 0, left_column, palette);
        let right_line = drawn(right, right_start, commands, right_column, palette);
        content.push(format!(
            "{left_line}{}{right_line}",
            " ".repeat(PALETTE_SPLIT_GAP)
        ));
        // The left column starts at the box's inner left; the right one after
        // the gap. A click is resolved against the same columns the rows were
        // painted in.
        let line = geometry.top + 4 + offset as u16;
        if left.get(left_start + offset).is_some() {
            workbench.hit_map().push(
                Rect::new(geometry.left + 1, line, left_column as u16, 1),
                format!("palette.row.{}", left_start + offset),
            );
        }
        if right.get(right_start + offset).is_some() {
            workbench.hit_map().push(
                Rect::new(
                    geometry.left + 1 + (left_column + PALETTE_SPLIT_GAP) as u16,
                    line,
                    right_column as u16,
                    1,
                ),
                format!("palette.row.{}", commands + right_start + offset),
            );
        }
    }
    framed(
        palette,
        t(lang, Key::PaletteTitle),
        content,
        w,
        h,
        &geometry,
        Chrome::Panel(lang),
    )
}

/// The first row of a `room`-tall window that keeps `selection` visible.
fn list_start(selection: usize, len: usize, room: usize) -> usize {
    if room == 0 {
        return 0;
    }
    selection
        .min(len.saturating_sub(1))
        .saturating_sub(room.saturating_sub(1))
}

/// The most candidates a mention menu shows at once. The menu completes one
/// line of the draft, so it is a picker, not a file browser: a box that grew
/// with the terminal would cover the conversation it is completing, and one
/// that showed only a handful sent the reader scrolling through a long list of
/// conversations. Sixteen rows is the middle — enough to recognise a target
/// without moving, small enough that the draft and the transcript stay beside
/// it.
const MENTION_MAX_ROWS: usize = 16;

/// The rows the mention box spends on everything except its candidates: the
/// border pair, the query line, the blank under it, and the hint under its own
/// blank.
const MENTION_CHROME: usize = 6;

/// `#[allow(clippy::too_many_arguments)]` is not needed: the box is one shape.
fn mention_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
    column: Rect,
    input_top: u16,
) -> (Vec<String>, BoxGeometry) {
    let lang = workbench.lang;
    // The menu completes the line the reader is typing, so it is as wide as that
    // line's column and centred over it — never 64 columns of the whole
    // terminal, which at 120 columns runs over the rail (its right border then
    // sits inside the rail, a second vertical line beside the rail's own).
    let box_w = box_width(column.w, 64);
    let Some(kind) = workbench.mention.as_ref().map(|m| m.kind) else {
        return (Vec::new(), box_geometry(column.w, h, box_w, 0));
    };
    let rows = workbench.mention_rows(data);
    let query = workbench
        .mention
        .as_ref()
        .map(|m| m.query.clone())
        .unwrap_or_default();
    let selection = workbench
        .mention
        .as_ref()
        .map(|m| m.index)
        .unwrap_or(0)
        .min(rows.len().saturating_sub(1));
    // How many candidates the box can show, and where its window starts.
    //
    // Both come from *one* number: the space between the frame's top rule and
    // the composer's own edge. The window used to be derived from the terminal's
    // height while the box itself was capped at twelve lines, so the window
    // "scrolled" through rows the box had already cut — `↓` past the eighth
    // candidate moved a highlight nobody could see and the list read as frozen.
    // A window derived from what the box can actually paint cannot drift from it.
    let ceiling = (input_top as usize).saturating_sub(1);
    let room = ceiling
        .saturating_sub(MENTION_CHROME)
        .clamp(1, MENTION_MAX_ROWS);
    let start = selection.saturating_sub(room.saturating_sub(1));
    let shown = rows.len().saturating_sub(start).min(room);

    let mut content: Vec<String> = Vec::new();
    content.push(format!(
        " {}{} {}",
        palette.text(palette.accent, &kind.sigil().to_string()),
        palette.body(&query),
        palette.dim(if rows.is_empty() {
            t(lang, Key::MentionEmpty)
        } else {
            ""
        })
    ));
    content.push(String::new());
    // The label column is as wide as the widest candidate on screen, so the
    // detail — for a session, the workspace it belongs to — starts in the same
    // cell on every row. It used to start right after each label, which made a
    // list of conversations read as ragged text: `future-os` sat somewhere
    // different on every line.
    let inner = box_w.saturating_sub(2) as usize;
    let detail_width = rows
        .iter()
        .map(|row| width(&row.detail))
        .max()
        .unwrap_or(0)
        .min(inner / 3);
    // ` marker ` is three cells, then the label, a gap, and the detail column.
    let label_width = rows
        .iter()
        .map(|row| width(&row.label))
        .max()
        .unwrap_or(0)
        .min(inner.saturating_sub(3 + detail_width + 1).max(4));
    for (index, row) in rows.iter().enumerate().skip(start).take(shown) {
        content.push(mention_line(
            palette,
            index == selection,
            &row.label,
            label_width,
            &row.detail,
            detail_width,
        ));
    }
    content.push(String::new());
    content.push(palette.dim(&format!(" {}", kind.hint(lang))));

    // Above the composer and never on it: the menu completes the line the
    // reader is still typing, so it must not cover the draft, the composer's own
    // frame, the status bar or the hints. Its height is bounded by the same
    // ceiling the window was measured against, so a row the box paints is always
    // a row the reader can reach with `↓`.
    let mut geometry = box_geometry(column.w, h, box_w, content.len());
    geometry.left = column.x + (column.w.saturating_sub(box_w)) / 2;
    geometry.w = box_w;
    geometry.h = geometry.h.min(ceiling.max(3) as u16);
    geometry.top = input_top.saturating_sub(geometry.h).max(1);

    workbench.hit_map().push(
        Rect::new(
            geometry.left.saturating_add(1),
            geometry.top,
            geometry.w.saturating_sub(2),
            geometry.h,
        ),
        "mention.body",
    );
    // Every visible candidate is a click target, painted row by row from the
    // same window the loop above used: two rows above the first candidate (the
    // query line and a blank), so a click cannot land one row off.
    let rows_y = geometry.top.saturating_add(3);
    for offset in 0..shown {
        let y = rows_y + offset as u16;
        if y + 1 > geometry.top.saturating_add(geometry.h) {
            continue;
        }
        workbench.hit_map().push(
            Rect::new(geometry.left + 1, y, geometry.w - 2, 1),
            format!("mention.row.{}", start + offset),
        );
    }
    (
        framed(
            palette,
            kind.title(lang),
            content,
            w,
            h,
            &geometry,
            Chrome::Plain,
        ),
        geometry,
    )
}

/// One candidate row of the mention menu: the marker, the label in its column,
/// and the detail in its column.
///
/// The label is padded to the list's own label width, so the detail starts in
/// the same cell on every row. Before this, the detail followed each label
/// after two spaces, so a list of conversations read as ragged text: the
/// workspace name (`future-os`, `mobile`, …) sat somewhere different on every
/// line, which is exactly what the `#` menu was reported for.
pub(crate) fn mention_line(
    palette: &Palette,
    selected: bool,
    label: &str,
    label_width: usize,
    detail: &str,
    detail_width: usize,
) -> String {
    let marker = if selected { "›" } else { " " };
    let label = palette.text(palette.iris, &fit(label, label_width));
    let line = if detail.is_empty() {
        format!(" {marker} {label}")
    } else {
        format!(
            " {marker} {label} {}",
            palette.dim(&fit(detail, detail_width))
        )
    };
    if selected {
        palette.strong(palette.fg, &line)
    } else {
        line
    }
}

/// Paint the mention menu over the box's own rectangle only.
/// Unlike the full-screen overlays this one does **not** sheet the whole frame:
/// the menu sits above the composer, and the draft it is completing has to stay
/// readable underneath and beside it.
fn paint_mention(
    rows: &mut [String],
    palette: &Palette,
    lines: Vec<String>,
    geometry: BoxGeometry,
    columns: usize,
) {
    let end = (geometry.left as usize + geometry.w as usize).min(columns);
    // `paint_box` returns one line per *frame* row — leading blanks included —
    // so a line's own index is its screen row.
    for (y, line) in lines
        .iter()
        .enumerate()
        .take(geometry.top as usize + geometry.h as usize)
    {
        if y < geometry.top as usize {
            continue;
        }
        let Some(slot) = rows.get_mut(y) else {
            continue;
        };
        let piece = ansi::slice_cols(line, geometry.left as usize, end);
        let piece = palette.on(palette.panel, &piece, geometry.w as usize);
        *slot = splice(slot, &piece, geometry.left as usize, geometry.w as usize);
    }
}

fn picker_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
    kind: PickerKind,
) -> Vec<String> {
    let box_w = box_width(w, PICKER_WIDTH);
    let inner = box_w.saturating_sub(2) as usize;
    let view = workbench.picker.view(data, workbench.committed_theme());
    let total = view.rows.len();
    // Room between the borders: the search line, a blank, the rows, a blank and
    // the hints. One row is left over for the border pair itself.
    let room = (h as usize).saturating_sub(7).max(1);
    let window = total.min(room);
    // The window follows the highlight rather than a scroll offset of its own: a
    // picker whose list and highlight disagree is what a second offset buys.
    let selected_display = (0..total)
        .find(|display| view.ordinal(*display) == Some(workbench.picker.index))
        .unwrap_or(0);
    let start = (selected_display + 1).saturating_sub(window);
    let end = (start + window).min(total);

    let mut content: Vec<String> = Vec::with_capacity(window + 4);
    content.push(format!(
        " {} {}",
        palette.text(palette.accent, "❯"),
        if workbench.picker.query.is_empty() {
            palette.dim(t(workbench.picker.lang, Key::PickerFilter))
        } else {
            palette.body(&workbench.picker.query)
        }
    ));
    content.push(String::new());
    if total == 0 {
        content.push(palette.dim(&format!(" {}", kind.empty(workbench.picker.lang))));
    }
    for display in start..end {
        let selected = view.ordinal(display) == Some(workbench.picker.index);
        content.push(picker::row_line(
            palette,
            &view.rows[display],
            selected,
            inner,
            workbench.picker.lang,
            view.detail_column,
        ));
    }
    content.push(String::new());
    content.push(palette.dim(&format!(" {}", kind.hint(workbench.picker.lang))));

    let geometry = box_geometry(w, h, PICKER_WIDTH, content.len());
    // The box takes the pointer (so a click on its padding does nothing), then
    // every painted choice row overrides its own line.
    let body = Rect::new(
        geometry.left.saturating_add(1),
        geometry.top,
        geometry.w.saturating_sub(2),
        geometry.h,
    );
    workbench.hit_map().push(body, "picker.body");
    claim_close(
        workbench,
        geometry.left,
        geometry.top,
        widgets::close_cells(geometry.w as usize, workbench.lang),
    );
    let rows_y = geometry.top.saturating_add(3);
    for display in start..end {
        let Some(ordinal) = view.ordinal(display) else {
            continue;
        };
        let y = rows_y + (display - start) as u16;
        // A row the box had to clip is not clickable: `paint_box` truncates the
        // content to the box, and a target outside it would name a row the
        // reader cannot see.
        if y + 1 > geometry.top.saturating_add(geometry.h) {
            continue;
        }
        workbench.hit_map().push(
            Rect::new(body.x, y, body.w, 1),
            format!("picker.row.{ordinal}"),
        );
    }
    paint_box(
        palette,
        kind.title(workbench.picker.lang),
        content,
        w,
        h,
        &geometry,
        Chrome::Panel(workbench.lang),
    )
}

fn panel_box(
    workbench: &mut Workbench,
    data: &WorkbenchData,
    palette: &Palette,
    w: u16,
    h: u16,
) -> Vec<String> {
    let lang = workbench.lang;
    let title = workbench.panel.label(lang);
    let panel = workbench.panel;
    // The body is painted at the *box's* inner width, not at "a bit less than
    // the terminal": a row wider than the frame it goes into is clipped by
    // `box_row`, so every full-width row ended in an ellipsis (the workspace
    // headings and their counts were the first to go).
    let box_w = box_width(w, PANEL_WIDTH);
    let height = h.saturating_sub(4).max(3);
    let geometry = box_geometry(w, h, PANEL_WIDTH, height as usize);
    claim_box(workbench, &geometry);
    let area = Rect::new(
        geometry.left + 1,
        geometry.top + 1,
        box_w.saturating_sub(2),
        height,
    );
    let index = workbench.panel.index();
    let view = panels::PanelView {
        scroll: workbench.panel_scroll[index],
        selected: workbench.sidebar_index,
    };
    let model = workbench.panel_model(data);
    let frame = workbench.spinner_frame();
    let body = panels::render_model(
        panel,
        data,
        palette,
        area,
        view,
        workbench.hit_map(),
        lang,
        frame,
        "sidebar.row.",
        &model,
    );
    framed(palette, title, body, w, h, &geometry, Chrome::Panel(lang))
}

/// Width the full-screen panel asks for (`ctrl+b` on a terminal too narrow for
/// the rail): a conversation list is read one row at a time, so this is wider
/// than the rail and narrower than the screen.
const PANEL_WIDTH: u16 = 64;

/// Status-bar text for tests and for the app's window title: the same numbers
/// the status row prints, without the painting.
pub fn status_summary(data: &WorkbenchData) -> String {
    format!(
        "{} · {} · ctx {} {:.1}% · {}",
        data.model,
        data.effort,
        widgets::context_text(data.usage.ctx_used, data.usage.ctx_total),
        data.usage.context_fraction() * 100.0,
        widgets::cost_text(data.usage.cost)
    )
}

/// The `↑ 更早` marker's text in one language, exposed so the paging test can
/// look for it without parsing ANSI.
pub fn older_marker(lang: Language) -> &'static str {
    t(lang, Key::ChatOlder)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases below read the copy, so they pin the language.
    #[allow(dead_code)]
    const LANG: Language = Language::Zh;
    use crate::utils::strip_ansi_codes;
    use crate::workbench::state::WorkbenchData;
    use crate::workbench::theme::FUTURE_DARK;

    fn plain(text: &str) -> String {
        strip_ansi_codes(text)
    }

    fn data(version: &str) -> WorkbenchData {
        WorkbenchData {
            version: version.into(),
            connected: true,
            ..WorkbenchData::default()
        }
    }

    /// The repository box's two empty states, which are different sentences: no
    /// repository behind the session (a workspace that is not a checkout), and a
    /// read that failed — git's own words, wrapped inside the pane rather than
    /// one clipped line of them.
    ///
    /// Both are painted before any row exists, so no cursor test reaches them:
    /// the pane has to be drawn against the state that has no data.
    #[test]
    fn the_repository_box_names_a_missing_repository_and_a_failed_read() {
        use crate::workbench::state::GitView;

        let mut workbench = Workbench::new();
        let lang = workbench.lang;
        workbench.overlay = Some(Overlay::Git);
        let mut data = crate::workbench::demo::chat();
        let paint = |workbench: &mut Workbench, data: &WorkbenchData| {
            plain(&workbench.render(data, 120, 38).join("\n"))
        };

        // No repository: the panel says which one it needs instead of drawing an
        // empty list that reads as "no commits".
        data.git = None;
        let joined = paint(&mut workbench, &data);
        assert!(
            joined.contains(t(lang, Key::GitNoRepo)),
            "a session with no repository is not named:\n{joined}"
        );

        // A read that failed: the error is the pane's body, wrapped to its width.
        let error = "fatal: not a git repository (or any of the parent directories): .git";
        data.git = Some(GitView {
            error: Some(error.into()),
            ..GitView::default()
        });
        let joined = paint(&mut workbench, &data);
        assert!(
            joined.contains("fatal: not a git repository"),
            "the read's failure is not in the pane:\n{joined}"
        );
        // Wrapped, not clipped: the tail of the sentence is on the pane as well.
        assert!(
            joined.contains(".git"),
            "the failure was cut off mid-sentence:\n{joined}"
        );
    }

    /// The review box's two empty states. Neither has a row to stand on, so no
    /// cursor test reaches them: one is a frame too short to hold a patch at all
    /// (the box closes over its own hint), the other is a read that failed (git's
    /// words are the patch's body).
    ///
    /// The box is drawn in both cases — a surface that vanishes on a bad read
    /// reads as "the key did nothing", and the reader presses it again.
    #[test]
    fn the_review_box_closes_on_a_short_frame_and_names_a_failed_read() {
        use crate::workbench::state::DiffView;

        let mut workbench = Workbench::new();
        let lang = workbench.lang;
        workbench.overlay = Some(Overlay::Diff);
        let mut data = crate::workbench::demo::chat();

        // Three rows are the box's frame and its hint: there is nothing left to
        // draw a file in, and the box still closes rather than leaving half a
        // frame on the page.
        data.diff = Some(DiffView::default());
        let rows = workbench.render(&data, 120, 3);
        assert_eq!(rows.len(), 3, "a three-row frame is three rows: {rows:?}");
        let joined = plain(&rows.join("\n"));
        assert!(
            joined.contains(t(lang, Key::DiffTitle)),
            "the box still names itself:\n{joined}"
        );
        assert!(
            joined.contains(t(lang, Key::DiffHint)),
            "and still says what its keys do:\n{joined}"
        );

        // A read that failed: git's words are the pane's body, not a blank box.
        let error = "fatal: ambiguous argument 'origin/main..HEAD'";
        data.diff = Some(DiffView {
            error: Some(error.into()),
            ..DiffView::default()
        });
        let rows = workbench.render(&data, 120, 38);
        let joined = plain(&rows.join("\n"));
        assert!(
            joined.contains("ambiguous argument"),
            "the read's failure is in the box:\n{joined}"
        );
    }

    /// While a compaction holds the session the frame says so twice: the
    /// activity row names it (with the clock in the label — a compaction makes
    /// no tool calls to count), and the composer's title is the answer to "why
    /// does enter not send".
    #[test]
    fn a_compacting_session_names_itself_on_the_row_and_the_composer() {
        let mut data = crate::workbench::demo::chat();
        data.compacting = true;
        data.activity = crate::workbench::state::Activity {
            kind: crate::workbench::state::ActivityKind::Compacting,
            detail: String::new(),
            elapsed_secs: 12,
            tools: 0,
        };
        let mut workbench = Workbench::new();
        let lang = workbench.lang;
        let rows = workbench.render(&data, 120, 38);
        let painted: Vec<String> = rows.iter().map(|row| plain(row)).collect();
        let joined = painted.join("\n");
        assert!(
            joined.contains(&crate::workbench::i18n::render(
                lang,
                Key::ActivityCompacting,
                &[&12u64]
            )),
            "the row names the compaction and its clock:\n{joined}"
        );
        assert!(
            !joined.contains("· 0 工具") && !joined.contains("· 0 tools"),
            "a compaction makes no calls, so the tally is not drawn:\n{joined}"
        );
        assert!(
            joined.contains(t(lang, Key::ComposerCompacting)),
            "the composer says why nothing is sending:\n{joined}"
        );
        // …and a session that is not compacting keeps its ordinary title.
        data.compacting = false;
        let rows = workbench.render(&data, 120, 38);
        let joined: Vec<String> = rows.iter().map(|row| plain(row)).collect();
        let joined = joined.join("\n");
        assert!(
            !joined.contains(t(lang, Key::ComposerCompacting)),
            "{joined}"
        );
        assert!(joined.contains(t(lang, Key::InputHintChat)), "{joined}");
    }

    /// A submission the agent has not acknowledged says so on the row, with its
    /// clock — and without the tool tally, which no run has started to fill.
    #[test]
    fn a_submission_in_flight_says_so_on_the_activity_row() {
        let mut workbench = Workbench::new();
        workbench.set_language(crate::workbench::i18n::LanguagePreference::Zh);
        let mut data = crate::workbench::demo::chat();
        data.activity = crate::workbench::state::Activity {
            kind: crate::workbench::state::ActivityKind::Sending,
            detail: String::new(),
            elapsed_secs: 3,
            tools: 0,
        };
        let rows = workbench.render(&data, 120, 38);
        let joined: Vec<String> = rows.iter().map(|row| plain(row)).collect();
        let joined = joined.join("\n");
        assert!(
            joined.contains(&crate::workbench::i18n::render(
                workbench.lang,
                Key::ActivitySending,
                &[&3u64]
            )),
            "the row names the send and its clock:\n{joined}"
        );
        assert!(
            !joined.contains("· 0 工具") && !joined.contains("· 0 tools"),
            "nothing has run yet, so there is no tally to draw:\n{joined}"
        );
    }

    /// The mention menu's own frame is one rectangle: the left border is in one
    /// cell on every row, the right border in another. A wide glyph *behind* the
    /// box used to shift a row's border one cell (the `splice` cut through the
    /// pair), which read as a broken frame rather than as a text problem.
    #[test]
    fn every_row_of_the_mention_box_has_its_borders_in_the_same_cells() {
        let mut data = crate::workbench::demo::chat();
        // Wide glyphs on the rows the box lands on.
        data.messages = vec![
            "parser 里有个 off-by-one".into(),
            "把 <= 改成 < 之后".into(),
            "四十一 个用例全过".into(),
        ]
        .into();
        let mut workbench = Workbench::new();
        let mut editor = data.input.editor.clone();
        editor.set("#", 1);
        data.input = crate::workbench::state::InputView::from_editor(editor, String::new());
        let rows = workbench.render(&data, 120, 34);
        // Cells, not character offsets: a wide glyph before the box would
        // otherwise make the expected column wrong.
        fn cells_of(text: &str) -> Vec<(usize, char)> {
            let mut out = Vec::new();
            let mut column = 0usize;
            for ch in text.chars() {
                out.push((column, ch));
                column += crate::utils::grapheme_width(&ch.to_string());
            }
            out
        }
        let top = rows
            .iter()
            .position(|row| plain(row).contains('╭'))
            .expect("the menu is painted");
        let top_cells = cells_of(&plain(&rows[top]));
        let left_col = top_cells
            .iter()
            .find(|(_, ch)| *ch == '╭')
            .map(|(c, _)| *c)
            .expect("the corner");
        let right_col = top_cells
            .iter()
            .rev()
            .find(|(_, ch)| *ch == '╮')
            .map(|(c, _)| *c)
            .expect("the top border closes");
        assert!(right_col > left_col);
        // The menu is inside the composer's column: the rail keeps its own right
        // of the frame. A box centred on the whole terminal reaches into the
        // rail and puts its right border beside the rail's own vertical.
        let chat_columns = 120 - (workbench.sidebar_w as usize + 1);
        assert!(
            right_col < chat_columns,
            "the menu reaches past the composer's column: {right_col} >= {chat_columns}"
        );
        let rail_cols: Vec<usize> = Vec::new();
        // Rows between the top border and the closing rule carry both borders
        // in the same two cells.
        let bottom = rows
            .iter()
            .enumerate()
            .skip(top + 1)
            .find(|(_, row)| {
                cells_of(&plain(row))
                    .iter()
                    .any(|(c, ch)| *ch == '╰' && *c == left_col)
            })
            .map(|(y, _)| y)
            .expect("the box closes");
        let mut seen = 0usize;
        for (y, row) in rows.iter().enumerate().take(bottom).skip(top + 1) {
            let text = plain(row);
            let cells = cells_of(&text);
            assert!(
                cells.iter().any(|(c, ch)| *c == left_col && *ch == '│'),
                "row {y} has no left border at {left_col}: {text:?}"
            );
            assert!(
                cells.iter().any(|(c, ch)| *c == right_col && *ch == '│'),
                "row {y} has no right border at {right_col}: {text:?}"
            );
            // The rail's own column is beside the box, never under it: the menu
            // belongs to the composer's column, and a box that reached the rail
            // left two verticals one cell apart.
            for rail_col in &rail_cols {
                assert!(
                    cells.iter().any(|(c, ch)| c == rail_col && *ch == '│'),
                    "row {y} painted over the rail's column {rail_col}: {text:?}"
                );
            }
            seen += 1;
        }
        assert!(seen >= 3, "the box has rows to check: {seen}");
    }

    /// The window the menu paints is the window `↓` moves through.
    ///
    /// It used to be measured against the terminal's height while the box itself
    /// was capped at twelve lines, so the highlight walked past the last painted
    /// candidate: every further `↓` moved a row nobody could see and the list
    /// read as frozen, and the hint under the rows was cut away by the same cap.
    /// Both come from one number now — the space above the composer.
    #[test]
    fn the_mention_window_follows_the_highlight_and_keeps_its_hint() {
        let session = |index: usize| crate::workbench::state::SessionRow {
            id: format!("s{index:02}"),
            title: format!("会话 {index:02}"),
            workspace: "future-os".into(),
            age: "1m".into(),
            current: index == 0,
            parent_id: None,
            streaming: false,
            created_at_ms: 0,
            pinned: false,
        };
        let mut data = crate::workbench::demo::chat();
        data.sessions = (0..24).map(session).collect();
        let mut editor = data.input.editor.clone();
        editor.set("#", 1);
        data.input = crate::workbench::state::InputView::from_editor(editor, String::new());
        let mut workbench = Workbench::new();
        let render = |workbench: &mut Workbench| workbench.render(&data, 120, 40);
        // The candidates the box actually paints, as the rows it made
        // clickable: the rail lists sessions too, so counting titles in the
        // whole frame could not tell the box's rows from the sidebar's.
        let painted = |workbench: &mut Workbench, rows: &[String]| {
            let text = plain(&rows.join("\n"));
            let mut ys: Vec<(u16, String)> = workbench
                .hits()
                .regions()
                .iter()
                .filter(|(_, id)| id.starts_with("mention.row."))
                .map(|(rect, id)| (rect.y, id.clone()))
                .collect();
            ys.sort();
            (text, ys)
        };

        // The box asks for more rows than the old eight-row cap allowed, and the
        // hint under them is part of it rather than clipped off it.
        let rows = render(&mut workbench);
        let lang = workbench.lang;
        let (first, candidates) = painted(&mut workbench, &rows);
        let shown = candidates.len();
        assert!(shown > 8, "only {shown} candidates are painted: {first}");
        assert!(shown <= MENTION_MAX_ROWS, "{shown} candidates");
        assert!(
            first.contains(t(lang, Key::MentionHintSession)),
            "the hint is painted under the rows: {first}"
        );

        // Every painted candidate is a click target, and stepping past the last
        // of them scrolls the list instead of losing the highlight: the window
        // keeps the selection on its own last row.
        for _ in 0..shown {
            workbench.handle(crate::workbench::WbEvent::Key("down".into()), &data);
        }
        let index = workbench.mention.as_ref().map(|m| m.index).unwrap_or(0);
        assert_eq!(index, shown, "every `↓` moved the highlight");
        let rows = render(&mut workbench);
        let (scrolled, candidates) = painted(&mut workbench, &rows);
        assert_eq!(candidates.len(), shown, "the window kept its size");
        let last = candidates.last().expect("the bottom candidate");
        assert_eq!(
            last.1,
            format!("mention.row.{index}"),
            "the highlight stays on the bottom row of the window: {candidates:?}"
        );
        assert!(
            plain(&rows[last.0 as usize]).contains(&format!("会话 {index:02}")),
            "the highlighted candidate {index} is painted: {scrolled}"
        );

        // A one-line draft leaves the whole ceiling free, so a tall terminal
        // shows the full cap — the demo's own draft is several lines long, which
        // is the case above.
        let mut short = data.clone();
        let mut editor = short.input.editor.clone();
        editor.set("#", 1);
        short.input = crate::workbench::state::InputView::from_editor(editor, String::new());
        let mut workbench = Workbench::new();
        workbench.render(&short, 120, 40);
        let shown = workbench
            .hits()
            .regions()
            .iter()
            .filter(|(_, id)| id.starts_with("mention.row."))
            .count();
        assert_eq!(shown, MENTION_MAX_ROWS, "a one-line draft shows the cap");
    }

    /// The composer's box is as tall as the draft it draws, never as tall as
    /// the cursor's line.
    ///
    /// The band used to grow by the cursor's row while the box painted every
    /// row of the draft: a cursor above the draft's last line left the band
    /// short, and the closing rule — the box's *last* row — was what got cut. So
    /// a draft typed with `ctrl+j` lost its bottom border as soon as the reader
    /// went back up a line.
    #[test]
    fn the_composer_keeps_its_closing_rule_wherever_the_cursor_sits_in_the_draft() {
        let (w, h) = (120u16, 34u16);
        // Byte offsets into `first\nsecond\nthird`: 0..5 line 0, 6..12 line 1,
        // 13..18 line 2. The last case is one long line that *wraps*: the band
        // has to be measured at the width the box paints at, or two cells of
        // wrapping difference float the box off its own bottom.
        let long = format!("head {}", "z".repeat(200));
        let cases: Vec<(String, usize, &str)> = vec![
            ("first\nsecond\nthird".into(), 0, "first"),
            ("first\nsecond\nthird".into(), 5, "first"),
            ("first\nsecond\nthird".into(), 6, "second"),
            ("first\nsecond\nthird".into(), 12, "second"),
            ("first\nsecond\nthird".into(), 13, "third"),
            ("first\nsecond\nthird".into(), 18, "third"),
            (long.clone(), long.len(), "zzzz"),
        ];
        for (text, cursor, line) in cases {
            let mut data = crate::workbench::demo::chat();
            let mut editor = data.input.editor.clone();
            editor.set(&text, cursor);
            data.input = crate::workbench::state::InputView::from_editor(editor, String::new());
            let mut workbench = Workbench::new();
            let rows: Vec<String> = workbench
                .render(&data, w, h)
                .iter()
                .map(|row| plain(row))
                .collect();
            let top = rows
                .iter()
                .position(|row| row.contains('╭'))
                .unwrap_or_else(|| panic!("cursor {cursor}: no box:\n{}", rows.join("\n")));
            let bottom = rows
                .iter()
                .position(|row| row.contains('╰'))
                .unwrap_or_else(|| {
                    panic!("cursor {cursor}: no closing rule:\n{}", rows.join("\n"))
                });
            // The box ends where the band does: its closing rule is the band's
            // last row, with no blank row between it and the activity row.
            assert_eq!(
                bottom,
                (h - 4) as usize,
                "cursor {cursor}: the closing rule is not on the band's last row:\n{}",
                rows.join("\n")
            );
            let body: Vec<&String> = rows[top + 1..bottom].iter().collect();
            // The box holds the whole draft, not the rows up to the cursor.
            // Four cells of each line: the box may *word-wrap* a long line, so
            // what a row keeps is the line's head, not all of it.
            for want in text.split('\n') {
                let head: String = want.chars().take(4).collect();
                assert!(
                    body.iter()
                        .any(|row| row.contains(&head) && row.starts_with('│')),
                    "cursor {cursor}: `{head}` is not in the box:\n{}",
                    rows.join("\n")
                );
            }
            // The box closes on the same two columns on every row of it.
            let right = rows[bottom]
                .chars()
                .position(|ch| ch == '╯')
                .expect("the closing corner");
            for (offset, row) in body.iter().enumerate() {
                let cells: Vec<char> = row.chars().collect();
                assert!(
                    cells.first() == Some(&'│') && cells.get(right) == Some(&'│'),
                    "cursor {cursor}: the box's sides are missing on its row {offset}: {row:?}"
                );
            }
            // ... and the hardware cursor is on the row that carries the line
            // it is in, not on the box's bottom edge.
            let (_, y) = workbench.cursor().expect("the composer owns the cursor");
            assert!(
                (top as u16) < y && y < bottom as u16,
                "cursor {cursor}: the cursor is outside the box"
            );
            assert!(
                rows[y as usize].contains(line),
                "cursor {cursor}: the cursor is on {:?}, not on `{line}`:\n{}",
                rows[y as usize],
                rows.join("\n")
            );
        }
    }

    /// A draft taller than the box's window keeps its closing rule too: the box
    /// scrolls inside itself rather than growing without end.
    #[test]
    fn a_tall_draft_scrolls_inside_the_composer_instead_of_losing_its_rule() {
        let text = (1..=12)
            .map(|line| format!("line {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        for (w, h) in [(120u16, 34u16), (100, 26), (72, 30)] {
            let mut data = crate::workbench::demo::chat();
            let mut editor = data.input.editor.clone();
            editor.set(&text, text.len());
            data.input = crate::workbench::state::InputView::from_editor(editor, String::new());
            let mut workbench = Workbench::new();
            let rows: Vec<String> = workbench
                .render(&data, w, h)
                .iter()
                .map(|row| plain(row))
                .collect();
            let top = rows
                .iter()
                .position(|row| row.contains('╭'))
                .unwrap_or_else(|| panic!("{w}x{h}: no box:\n{}", rows.join("\n")));
            let bottom = rows
                .iter()
                .position(|row| row.contains('╰'))
                .unwrap_or_else(|| panic!("{w}x{h}: no closing rule:\n{}", rows.join("\n")));
            assert!(
                bottom - top <= 9,
                "{w}x{h}: the box is {} rows tall, past its window",
                bottom - top + 1
            );
            // The cursor is at the end of the draft, so the last line is on
            // screen and it is the row above the closing rule.
            assert!(
                rows[bottom - 1].contains("line 12"),
                "{:?}",
                rows[bottom - 1]
            );
            let (_, y) = workbench.cursor().expect("the composer owns the cursor");
            assert_eq!(y as usize, bottom - 1, "{w}x{h}: the cursor left its line");
        }
    }

    /// Splicing a band at an offset that lands *inside* a wide glyph keeps the
    /// band where it was put: the half-glyph becomes a space, never nothing.
    #[test]
    fn a_band_spliced_into_a_wide_glyph_keeps_its_offset() {
        let base = format!("{}里{}", "a".repeat(5), "b".repeat(20));
        let piece = "[BOX]";
        // `里` owns cells 5..7; splice at 6 is inside it.
        let out = splice(&base, piece, 6, piece.len());
        assert_eq!(ansi::width(&out), ansi::width(&base));
        assert_eq!(ansi::width(&ansi::slice_cols(&out, 0, 6)), 6);
        assert!(out.contains(piece), "{out:?}");
    }

    /// The transcript's last row is blank, so the newest line is not painted on
    /// the composer's top rule.
    #[test]
    fn the_transcript_keeps_a_blank_row_above_the_prompt() {
        let mut workbench = Workbench::new();
        let mut data = crate::workbench::demo::chat();
        data.messages = vec!["the only line".into()].into();
        let rows = conversation(&mut workbench, &data, &FUTURE_DARK, Rect::new(0, 0, 60, 6));
        assert_eq!(rows.len(), 6);
        assert!(
            plain(&rows[4]).contains("the only line"),
            "the message sits on the last content row: {rows:?}"
        );
        assert!(
            plain(&rows[5]).trim().is_empty(),
            "the row under it is the air above the box: {rows:?}"
        );
    }

    #[test]
    fn a_tall_terminal_does_not_stretch_the_preference_box_to_the_frame() {
        let mut workbench = Workbench::new();
        let data = crate::workbench::demo::chat();
        workbench.set_language(crate::workbench::i18n::LanguagePreference::En);
        workbench.open_preferences();
        let rows = workbench
            .render(&data, 120, 38)
            .iter()
            .map(|row| plain(row))
            .collect::<Vec<_>>();
        let top = rows
            .iter()
            .position(|row| row.contains('╭'))
            .expect("the box has a top border");
        let bottom = rows
            .iter()
            .position(|row| row.contains('╰'))
            .expect("the box has a bottom border");
        // The box is content-sized and centred, not blown up to the frame.
        assert!(
            top > 0,
            "the box starts at the first row:\n{}",
            rows.join("\n")
        );
        assert!(
            bottom - top < 20,
            "the box is {} rows tall:\n{}",
            bottom - top + 1,
            rows.join("\n")
        );
        // ... and every preference row, plus its footer, is inside it.
        let inner = rows[top..=bottom].join("\n");
        assert!(inner.contains("Sidebar width"), "{inner}");
        assert!(inner.contains("choose"), "{inner}");
    }

    /// The box names the choices that are menus and shows what is in force for
    /// each: the language *preference* (`中文`, not the bundle it resolved to)
    /// and the palette the surface is actually painting.
    #[test]
    fn the_preference_box_shows_the_language_and_palette_in_force() {
        use crate::workbench::i18n::LanguagePreference;
        let mut workbench = Workbench::new();
        let data = crate::workbench::demo::chat();
        workbench.set_theme("dracula");
        workbench.set_language(LanguagePreference::Zh);
        workbench.open_preferences();
        let zh = workbench
            .render(&data, 120, 38)
            .iter()
            .map(|row| plain(row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(zh.contains("界面语言"), "{zh}");
        assert!(zh.contains("中文"), "{zh}");
        assert!(zh.contains("配色主题"), "{zh}");
        assert!(zh.contains("Dracula"), "{zh}");
        assert!(zh.contains("显示侧栏"), "{zh}");

        // Both rows are clickable, like 快捷键: the ids the frame registers are
        // what a press resolves to.
        for id in ["preferences.language", "preferences.theme"] {
            assert!(
                workbench.hits().regions().iter().any(|(_, hit)| hit == id),
                "{id} is a target"
            );
        }

        // The other bundle, and the same two rows in it.
        workbench.set_language(LanguagePreference::En);
        let en = workbench
            .render(&data, 120, 38)
            .iter()
            .map(|row| plain(row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(en.contains("Interface language"), "{en}");
        assert!(en.contains("English"), "{en}");
        assert!(en.contains("Color theme"), "{en}");
        assert!(en.contains("Show sidebar"), "{en}");
    }

    #[test]
    fn accessibility_preferences_fit_short_frames() {
        let mut workbench = Workbench::new();
        let data = crate::workbench::demo::chat();
        workbench.set_language(crate::workbench::i18n::LanguagePreference::En);
        workbench.open_preferences();
        workbench.preferences_index = crate::workbench::preferences::PREFERENCE_ROWS.len() - 1;
        let text = workbench
            .render(&data, 80, 12)
            .iter()
            .map(|row| plain(row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Restore defaults"), "{text}");
        assert!(text.contains("choose"), "{text}");
    }

    #[test]
    fn the_header_corner_is_the_build_number_and_degrades_to_its_dot() {
        let data = data("0.0.2-9f0a8b76c+local");
        // Every width lands on one of the whole candidates, never on its
        // prefix: `● v0.0.2-9f0a8b…` in the corner is exactly what the piecewise
        // ladder exists to prevent.
        let full = plain(&header_right(&FUTURE_DARK, &data, 60));
        assert!(full.contains("v0.0.2-9f0a8b76c+local"), "{full:?}");
        // The binary's name is not repeated here: the header's left end already
        // says what this is, and the corner is the one place a build number can
        // live without costing the conversation its name.
        assert!(!full.contains("future-tui"), "{full:?}");

        let dot = plain(&header_right(&FUTURE_DARK, &data, 3));
        assert_eq!(dot, "●");

        // A build with no version string has nothing to say but its state.
        let mut bare = data.clone();
        bare.version.clear();
        assert_eq!(plain(&header_right(&FUTURE_DARK, &bare, 60)), "●");

        for avail in 0..80usize {
            let corner = plain(&header_right(&FUTURE_DARK, &data, avail));
            assert!(
                !corner.contains('…'),
                "avail {avail}: the corner was cut: {corner:?}"
            );
            assert!(width(&corner) <= avail, "avail {avail}: {corner:?}");
        }
        // The whole header keeps the corner at the seam too: wide enough for the
        // doors, the brand and the build number, it ends on the build number.
        let mut workbench = Workbench::new();
        let rows = workbench.render(&data, 140, 24);
        let row = plain(&rows[0]);
        assert!(
            row.trim_end().ends_with("v0.0.2-9f0a8b76c+local"),
            "{row:?}"
        );
        assert!(!row.contains("已"), "{row:?}");
        // Ten cells narrower, the corner is what pays: the doors and the brand
        // stay, the build number goes, and nothing is cut in half on the way.
        let rows = workbench.render(&data, 90, 24);
        let row = plain(&rows[0]);
        assert!(!row.contains("v0.0.2"), "{row:?}");
        assert!(row.trim_end().ends_with('●'), "{row:?}");
    }

    /// The header's one row is one budget, and a button is what it protects: the
    /// whole group is drawn with as much decoration as fits, then with fewer
    /// doors — the chat list last, because the rail is a keyboard surface a narrow
    /// frame does not show beside the conversation.
    #[test]
    fn the_header_gives_up_the_version_and_the_brand_before_the_chat_list() {
        let doors = [
            Door {
                id: "header.sessions",
                text: "x".repeat(13),
            },
            Door {
                id: "header.files",
                text: "x".repeat(13),
            },
            Door {
                id: "header.git",
                text: "x".repeat(12),
            },
        ];
        let corner = "● v0.11.0".to_string();
        let dot = "●".to_string();
        let ids = |kept: &[Door]| kept.iter().map(|door| door.id).collect::<Vec<_>>();
        for (columns, expect, brand, version) in [
            (
                120usize,
                vec!["header.sessions", "header.files", "header.git"],
                true,
                true,
            ),
            (
                89,
                vec!["header.sessions", "header.files", "header.git"],
                true,
                true,
            ),
            (
                88,
                vec!["header.sessions", "header.files", "header.git"],
                true,
                false,
            ),
            (
                70,
                vec!["header.sessions", "header.files", "header.git"],
                false,
                false,
            ),
            (60, vec!["header.sessions", "header.files"], false, false),
            (50, vec!["header.sessions"], false, false),
            (40, Vec::new(), false, false),
        ] {
            let (right, kept, has_brand) =
                fit_row(corner.clone(), dot.clone(), &doors, columns, 24, 11);
            assert_eq!(ids(&kept), expect, "{columns}");
            assert_eq!(has_brand, brand, "{columns}");
            assert_eq!(right == corner, version, "{columns}");
        }
        // Monotone in width, and always a prefix of the priority order: the one
        // way this can drift is a rung that costs more than the one below it,
        // which would make a wider terminal lose a button.
        let mut seen = (0usize, false, false);
        for columns in 0..=160usize {
            let (right, kept, brand) =
                fit_row(corner.clone(), dot.clone(), &doors, columns, 24, 11);
            assert!(kept.len() >= seen.0, "{columns}: lost a door");
            assert!(!seen.1 || brand, "{columns}: lost the brand");
            assert!(!seen.2 || right == corner, "{columns}: lost the version");
            assert_eq!(ids(&kept), ids(&doors[..kept.len()]), "{columns}");
            seen = (kept.len(), brand, right == corner);
        }
    }

    #[test]
    fn the_activity_row_pays_for_its_usage_tail_out_of_its_own_width() {
        let mut workbench = Workbench::new();
        workbench.set_language(crate::workbench::i18n::LanguagePreference::Zh);
        let data = crate::workbench::demo::chat();
        for columns in [120usize, 80, 60, 40, 24] {
            let row = plain(&activity_row(&mut workbench, &data, &FUTURE_DARK, columns)[0]);
            assert_eq!(width(&row), columns, "{columns}: {row:?}");
            // The hit rate is the tail's floor at every width: it is the one
            // usage number no panel repeats.
            assert!(row.trim_end().ends_with("命中 96%"), "{columns}: {row:?}");
        }
        // Wide enough for all three counts, in the order they are read.
        let wide = plain(&activity_row(&mut workbench, &data, &FUTURE_DARK, 120)[0]);
        assert!(
            wide.contains("输入 812.4k · 输出 24.8k · 缓存 780.0k · 命中 96%"),
            "{wide:?}"
        );
        // Narrow: the counts step aside rather than squeezing out what the
        // session is doing.
        let narrow = plain(&activity_row(&mut workbench, &data, &FUTURE_DARK, 40)[0]);
        assert!(!narrow.contains("输入"), "{narrow:?}");
        assert!(
            narrow.contains("idle") || narrow.contains('·'),
            "{narrow:?}"
        );
    }

    /// A notice is painted on the footer's *single* hint row, so a line break
    /// inside it is a line break in the middle of the frame.
    ///
    /// The startup update notice used to be two sentences joined by `\n`: the
    /// row was measured as if the break were one column, then written out with
    /// the break in it, and the terminal answered with a hard line feed — every
    /// row below shifted, and the second sentence landed on top of the status
    /// row. Nothing in a frame row may be a control character.
    #[test]
    fn a_line_break_in_a_notice_never_reaches_the_frame() {
        let two_lines = "Update available: v0.0.2-107+nightly → v0.0.2-108+nightly.\n\
                         To update, re-run the official installer: \
                         https://dl.future-os.cn/install.sh";
        for columns in [120u16, 60, 24] {
            let mut data = crate::workbench::demo::chat();
            data.notice = Some(two_lines.into());
            let mut workbench = Workbench::new();
            let rows = workbench.render(&data, columns, 40);
            for (index, row) in rows.iter().enumerate() {
                let text = plain(row);
                assert_eq!(width(row), columns as usize, "row {index}: {text:?}");
                assert!(
                    !text.chars().any(char::is_control),
                    "row {index} carries a control character: {text:?}"
                );
            }
            // The sentence the break separated is still on the notice's row, as
            // one sentence — not dropped, and not pushed onto another row.
            let footer = plain(rows.last().unwrap());
            assert!(footer.contains("Update available"), "{footer:?}");
        }
        // A short two-line notice keeps both halves, joined on the one row.
        let mut data = crate::workbench::demo::chat();
        data.notice = Some("saved\nretry later".into());
        let mut workbench = Workbench::new();
        let rows = workbench.render(&data, 120, 40);
        let footer = plain(rows.last().unwrap()).trim_end().to_string();
        assert!(footer.ends_with("saved · retry later"), "{footer:?}");
    }

    #[test]
    fn the_hint_row_drops_whole_hints_and_never_ends_in_a_separator() {
        // Pinned to Chinese, so the last entry's label is a fixed string: the
        // row's *tail* is what this test is about.
        let mut workbench = Workbench::new();
        workbench.set_language(crate::workbench::i18n::LanguagePreference::Zh);
        for columns in [120usize, 60, 40, 24, 12, 1] {
            let rows = hint_row(&workbench, &FUTURE_DARK, columns, true);
            assert_eq!(width(&rows[0]), columns, "{columns}");
            let text = plain(&rows[0]);
            assert!(!text.trim_end().ends_with('·'), "{columns}: {text:?}");
            assert!(!text.contains("…"), "{columns}: {text:?}");
        }
        // Wide keeps every entry; narrow drops from the right, never from the
        // middle of a key.
        let wide = plain(&hint_row(&workbench, &FUTURE_DARK, 200, false)[0]);
        // Both ends of the row: the rail's key and the new-chat key.
        assert!(wide.contains("ctrl+d"), "{wide:?}");
        assert!(wide.contains("ctrl+q"), "{wide:?}");
        assert!(wide.contains("ctrl+n"), "{wide:?}");
        assert!(!wide.contains("\u{2014}"), "{wide:?}");
        // `esc` is the head of the row: the one key whose job is a *place* rather
        // than a door (back to the newest message, or out of the box the reader is
        // in), so it is taught whether or not the reader is in one of those places.
        // The row still ends on `?` — a character, not a chord, and the way into
        // this list.
        assert!(wide.trim_start().starts_with("esc "), "{wide:?}");
        assert_eq!(
            wide.trim_end().split(" · ").last().map(str::trim),
            Some("? 帮助"),
            "{wide:?}"
        );
        // The chat list is the header's to teach: the door beside the title
        // spells it, so the hint row leaves it out.
        assert!(!wide.contains("ctrl+r"), "{wide:?}");
        // Narrow keeps the head of the row whole and drops the tail, and never
        // cuts a hint in half. The head is `esc` now, so that is what the narrowest
        // rows keep: the way out survives the doors, because a reader who cannot
        // see the doors can still press `/` — but nothing else spells `esc`.
        let narrow = plain(&hint_row(&workbench, &FUTURE_DARK, 40, true)[0]);
        assert!(narrow.contains("esc"), "{narrow:?}");
        assert!(narrow.contains("ctrl+d"), "{narrow:?}");
        assert!(
            !narrow.contains("ctrl+p"),
            "the doors give up their cells first: {narrow:?}"
        );
        let narrow = plain(&hint_row(&workbench, &FUTURE_DARK, 24, true)[0]);
        assert!(narrow.contains("esc"), "{narrow:?}");
        assert!(
            !narrow.contains("ctrl+d"),
            "whole hints are dropped: {narrow:?}"
        );
        assert!(
            !narrow.contains('?'),
            "the help door is the tail: {narrow:?}"
        );
    }

    #[test]
    fn the_launchpad_header_keeps_the_text_brand_so_the_hero_owns_the_name() {
        let mut workbench = Workbench::new();
        let launchpad = crate::workbench::demo::launchpad();
        let rows = workbench.render(&launchpad, 120, 38);
        // Two header rows: the context line, then the hairline.
        let header_rows: Vec<String> = rows[..2].iter().map(|row| plain(row)).collect();
        assert!(header_rows[0].contains("FUTURE OS"), "{:?}", header_rows[0]);
        assert!(
            header_rows[1].chars().all(|ch| ch == '─'),
            "the hairline closes the header: {:?}",
            header_rows[1]
        );
        let body: String = rows[2..]
            .iter()
            .map(|row| plain(row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!body.contains('▀'), "the launchpad has no icon");
        assert!(
            body.contains("F U T U R E   O S"),
            "the hero's name is missing"
        );
        assert!(
            !body.contains("FUTURE OS"),
            "the name is drawn once, in the launchpad's lighter type"
        );
    }

    /// The graph gutter is a picture, not a column of punctuation: every lane
    /// carries a colour of its own, and the glyphs are the box-drawing ones that
    /// let a run of verticals read as one line.
    #[test]
    fn the_graph_paints_one_colour_per_lane() {
        let palette = FUTURE_DARK;
        let graph = paint_graph(&palette, "│ ● ");
        assert_eq!(plain(&graph), "│ ● ", "the drawing is already cells");
        assert_eq!(width(&graph), 4, "a lane is a glyph and the air beside it");
        assert_ne!(
            lane_colour(&palette, 0),
            lane_colour(&palette, 1),
            "two lanes in one row must not share a colour"
        );
        assert_eq!(
            lane_colour(&palette, 6),
            lane_colour(&palette, 0),
            "the cycle closes after six lanes"
        );
        for lane in [0, 1] {
            assert!(
                graph.contains(&format!("\x1b[38;5;{}m", lane_colour(&palette, lane))),
                "lane {lane} keeps its colour: {graph:?}"
            );
        }
        assert!(
            graph.contains("\x1b[1m"),
            "the commit glyph is bold, so a tip stands out from its lane"
        );
        // A fork is an elbow and a horizontal, and the horizontal keeps the
        // commit's own colour: one connection, one colour.
        assert_eq!(plain(&paint_graph(&palette, "●─┐ ")), "●─┐ ");
        assert_eq!(plain(&paint_graph(&palette, "●─│─┘ ")), "●─│─┘ ");
        assert_eq!(plain(&paint_graph(&palette, "●─┤ ")), "●─┤ ");
        let elbow = paint_graph(&palette, "●─┐ ");
        assert!(
            elbow.contains(&format!("\x1b[38;5;{}m─", lane_colour(&palette, 0))),
            "the horizontal is the commit's lane colour: {elbow:?}"
        );
        assert!(
            elbow.contains(&format!("\x1b[38;5;{}m┐", lane_colour(&palette, 1))),
            "the lane it opens keeps its own: {elbow:?}"
        );
    }

    /// A commit whose line is folded into the bundle (`*`) is a commit, not a
    /// junction: it is painted exactly like a tip — strong weight, the lane's
    /// colour — so work that has no column of its own still reads as work
    /// rather than as punctuation.
    #[test]
    fn the_folded_commit_is_painted_like_a_commit() {
        let palette = FUTURE_DARK;
        let folded = paint_graph(&palette, "│ │ │ │ │ * ");
        let tip = paint_graph(&palette, "│ │ │ │ │ o ");
        assert_eq!(
            plain(&folded),
            "│ │ │ │ │ * ",
            "the drawing is already cells"
        );
        assert_eq!(
            folded,
            tip.replace('o', "*"),
            "the fold marker is painted exactly like a tip: {folded:?} vs {tip:?}"
        );
        // And it is still the commit of its row for the horizontal's colour: a
        // `*` left out of that search would paint a connection from the wrong
        // lane, which is visible only once the horizontal spans a column.
        let spanning = paint_graph(&palette, "*─┴─┐ ");
        assert!(
            spanning.contains(&format!("\x1b[38;5;{}m─", lane_colour(&palette, 0))),
            "the far horizontal wears the commit's colour: {spanning:?}"
        );
        assert!(
            !spanning.contains(&format!("\x1b[38;5;{}m─┴", lane_colour(&palette, 1))),
            "and not the lane it passes: {spanning:?}"
        );
    }

    /// The bundle's thread wears its lane's colour, like the solid one it
    /// replaces: it is the same line of work seen through the window's edge, not
    /// a different thing that happens to be in the same column.
    #[test]
    fn the_bundle_thread_keeps_its_lanes_colour() {
        let palette = FUTURE_DARK;
        let dotted = paint_graph(&palette, "│ ┊ ");
        assert_eq!(plain(&dotted), "│ ┊ ", "the drawing is already cells");
        assert_eq!(width(&dotted), 4, "a bundle column is still one lane wide");
        assert!(
            dotted.contains(&format!("\x1b[38;5;{}m┊", lane_colour(&palette, 1))),
            "the bundle keeps its column's colour: {dotted:?}"
        );
        // Not the commit weight: it is a thread, and the commit glyphs are the
        // only bold cells in a gutter.
        let solid = paint_graph(&palette, "│ ┊ ");
        assert_eq!(
            solid.matches("\x1b[1m").count(),
            0,
            "a thread is not drawn as a commit: {solid:?}"
        );
    }

    /// A selected row is a band across the whole pane, and the band keeps every
    /// field's own colour — a reset inside the row is re-opened on the band
    /// rather than leaving a hole in it. An unselected row paints no background
    /// at all, so the list is not a stack of boxes.
    #[test]
    fn the_selected_git_row_is_a_band_that_keeps_its_colours() {
        let palette = FUTURE_DARK;
        let row = GitRow {
            key: Some("abc1234".into()),
            columns: vec!["2026-10-27 09:15".into(), "Ada".into()],
            prefix: "● ".into(),
            pieces: vec!["HEAD -> main, tag: v1".into(), "fix(tui): one row".into()],
            kinds: vec![state::GitKind::Decoration, state::GitKind::Plain],
        };
        let selected = git_row_line(&palette, &row, 0, 100, 4, true);
        assert_eq!(width(&selected), 100, "the band fills the pane");
        // The band is *derived* from the panel (`selection_band` steps away from
        // it), not taken from `border`: pinning it to a literal or to another
        // palette field pins the derivation's arithmetic instead of the intent.
        assert!(
            selected.contains(&format!("\x1b[48;5;{}m", selection_band(&palette))),
            "the selection is a background, not just an arrow: {selected:?}"
        );
        let marked = plain(&selected);
        assert!(
            marked
                .starts_with("› 2026-10-27 09:15 Ada ● HEAD -> main, tag: v1 · fix(tui): one row"),
            "{marked:?}"
        );
        for (colour, what) in [
            (palette.green, "the decorations"),
            (palette.muted, "the date-time and committer columns"),
        ] {
            assert!(
                selected.contains(&format!("\x1b[38;5;{colour}m")),
                "{what} keep their colour inside the band: {selected:?}"
            );
        }
        let idle = git_row_line(&palette, &row, 0, 100, 4, false);
        assert!(
            !idle.contains("\x1b[48;5;"),
            "an unselected row paints no background: {idle:?}"
        );
        assert!(
            plain(&idle)
                .starts_with("  2026-10-27 09:15 Ada ● HEAD -> main, tag: v1 · fix(tui): one row"),
            "{idle:?}"
        );
    }

    /// The columns are dropped whole when the pane cannot hold them *and* a
    /// readable subject: a title cut to eight cells is not a title, and the
    /// detail pane beside the list says the same thing in full. They come back
    /// as one unit, never half of one.
    #[test]
    fn a_narrow_pane_drops_the_columns_and_keeps_the_subject() {
        let palette = FUTURE_DARK;
        let row = GitRow {
            key: Some("abc1234".into()),
            columns: vec!["2026-10-27 09:15".into(), "Ada".into()],
            prefix: "● ".into(),
            pieces: vec!["fix(tui): one row per record".into()],
            kinds: vec![state::GitKind::Plain],
        };
        let narrow = plain(&git_row_line(&palette, &row, 0, 30, 4, false));
        assert_eq!(width(&narrow), 30, "the pane is filled: {narrow:?}");
        assert!(
            narrow.starts_with("  ● fix(tui): one row"),
            "the subject starts where the columns were: {narrow:?}"
        );
        assert!(!narrow.contains("2026"), "{narrow:?}");
        // One step wider and the committer comes back only if it also leaves
        // room for the subject; in between, the date-time stands alone.
        let middle = plain(&git_row_line(&palette, &row, 0, 34, 4, false));
        assert!(middle.starts_with("  2026-10-27 09:15 ● fix"), "{middle:?}");
        assert!(!middle.contains("Ada"), "{middle:?}");
        let wide = plain(&git_row_line(&palette, &row, 0, 80, 4, false));
        assert!(wide.starts_with("  2026-10-27 09:15 Ada ● "), "{wide:?}");
    }

    /// A row's refs and subject start right after *its own* lanes: a commit that
    /// has the page to itself is one lane wide, not the widest lane in the page,
    /// so nothing is reserved for drawings that row does not have.
    #[test]
    fn a_row_starts_its_refs_right_after_its_own_lanes() {
        let palette = FUTURE_DARK;
        let row = |prefix: &str| GitRow {
            key: Some("abc1234".into()),
            columns: Vec::new(),
            prefix: prefix.into(),
            pieces: vec!["origin/main · Merge branch 'x'".into()],
            kinds: vec![state::GitKind::Plain],
        };
        let wide = plain(&git_row_line(&palette, &row("● │ │ "), 0, 60, 8, false));
        let narrow = plain(&git_row_line(&palette, &row("● "), 0, 60, 4, false));
        // Columns, not bytes: the box glyphs are three bytes wide and one cell.
        let start = |line: &str| ansi::width(line.split("origin/main").next().unwrap());
        assert_eq!(start(&wide), 8, "marker, three lanes and one cell of air");
        assert_eq!(start(&narrow), 4, "marker, one lane and one cell of air");
        assert!(
            narrow.starts_with("  ● origin/main"),
            "the subject follows straight on: {narrow:?}"
        );
    }

    /// The columns are a block read down the page, so they are dropped as one
    /// decision taken against the page's widest gutter — not row by row, which
    /// with ragged gutters would leave the date on the narrow rows and not on
    /// their neighbours.
    #[test]
    fn the_columns_are_dropped_for_the_page_not_for_the_row() {
        let palette = FUTURE_DARK;
        let row = |prefix: &str| GitRow {
            key: Some("abc1234".into()),
            columns: vec!["2026-10-27 09:15".into(), "Ada".into()],
            prefix: prefix.into(),
            pieces: vec!["fix(tui): one row per record".into()],
            kinds: vec![state::GitKind::Plain],
        };
        let narrow = row("● ");
        let wide = row("● │ │ │ │ ");
        // 32 cells: the widest row cannot hold the date *and* a subject (37),
        // so no row shows it — including the narrow one, which could (31).
        let page = 32;
        let widest = ansi::width(&wide.prefix);
        for one in [&narrow, &wide] {
            let line = plain(&git_row_line(&palette, one, 0, page, widest, false));
            assert!(!line.contains("2026"), "{line:?}");
            assert!(!line.contains("Ada"), "{line:?}");
        }
        // And the same call with the row's own width as the budget is the bug
        // this guards: the narrow row would keep the date its neighbour lost.
        let per_row = plain(&git_row_line(&palette, &narrow, 0, page, 2, false));
        assert!(
            per_row.contains("2026"),
            "the row-by-row budget is what looks ragged: {per_row:?}"
        );
    }

    /// The band has to exist in every palette: it is a member of the one ordered
    /// ramp in the 256-colour table, a clear step away from the panel, and on the
    /// side the text is not. The high-contrast palette is the case that catches
    /// this — its border is near-white, so a band taken from `border` painted
    /// white text on white.
    #[test]
    fn the_selection_band_is_visible_in_every_palette() {
        // Grey `n` of the ramp is `8 + 10 * (n - 232)` in RGB.
        let grey = |index: u8| 8 + 10 * (index as i32 - 232);
        for palette in crate::workbench::theme::PALETTES {
            let band = selection_band(&palette);
            assert!(
                (232..=255).contains(&band),
                "{}: {band} is outside the grey ramp",
                palette.id
            );
            assert_ne!(band, palette.panel, "{}: an invisible band", palette.id);
            assert_ne!(band, palette.fg, "{}: the text would vanish", palette.id);
            if (232..=255).contains(&palette.panel) {
                assert!(
                    (grey(band) - grey(palette.panel)).abs() >= 20,
                    "{}: {band} is one RGB step from {}",
                    palette.id,
                    palette.panel
                );
            }
            if crate::workbench::theme::is_light(&palette) {
                assert!(
                    crate::workbench::theme::luma(band)
                        < crate::workbench::theme::luma(palette.panel),
                    "{}: a light theme darkens the band",
                    palette.id
                );
            } else {
                assert!(
                    crate::workbench::theme::luma(band)
                        > crate::workbench::theme::luma(palette.panel),
                    "{}: a dark theme lightens the band",
                    palette.id
                );
            }
        }
    }

    /// The detail pane paints by what each *source* line is — a patch's removed
    /// and added lines, its hunk header, the commit's own header — and a wrapped
    /// tail keeps the colour of the line it came from. Scrolling stops at the
    /// last page instead of running past the end into a blank pane.
    #[test]
    fn the_detail_pane_paints_a_patch_and_stops_at_its_last_page() {
        let palette = FUTURE_DARK;
        let body: Vec<String> = [
            "commit abc1234",
            "Author: Ada <ada@example.invalid>",
            "",
            "--- a/x.rs",
            "+++ b/x.rs",
            "@@ -1 +1 @@",
            "-let old = 1;",
            "+let new = 2;",
            " x.rs | 4 ++--",
        ]
        .iter()
        .map(|line| line.to_string())
        .collect();
        let pane = git_detail_pane(&palette, &body, 0, 60, 0, 20);
        assert_eq!(pane.total, body.len(), "nothing wraps at 60 cells");
        assert_eq!(pane.first, 0);
        let colour_of = |row: &str| {
            [
                (palette.red, "red"),
                (palette.green, "green"),
                (palette.iris, "iris"),
                (palette.amber, "amber"),
                (palette.muted, "muted"),
            ]
            .into_iter()
            .find(|(colour, _)| row.contains(&format!("\x1b[38;5;{colour}m")))
            .map(|(_, name)| name)
        };
        assert_eq!(colour_of(&pane.rows[0]), Some("amber"), "the commit header");
        assert_eq!(colour_of(&pane.rows[3]), Some("red"), "`---` is a header");
        assert_eq!(colour_of(&pane.rows[4]), Some("green"), "`+++` too");
        assert_eq!(colour_of(&pane.rows[5]), Some("iris"), "the hunk header");
        assert_eq!(colour_of(&pane.rows[6]), Some("red"), "an removed line");
        assert_eq!(colour_of(&pane.rows[7]), Some("green"), "an added line");
        assert!(
            pane.rows[8].contains(&format!("\x1b[38;5;{}m", palette.green))
                && pane.rows[8].contains(&format!("\x1b[38;5;{}m", palette.red)),
            "a diffstat bar is drawn in patch colours: {:?}",
            pane.rows[8]
        );

        // The offset stops at the last screenful — the whole body is visible
        // from there, and the title says which rows are on screen.
        let last = git_detail_pane(&palette, &body, 0, 60, 999, 4);
        assert_eq!(last.first, body.len() - 4);
        assert_eq!(last.rows.len(), 4);
        let title = git_detail_title(&palette, true, "Detail", &last, 4);
        assert_eq!(plain(&title), "› Detail · 6-9/9", "{title:?}");

        // A narrow pane does not wrap: one body line is one row, the row is
        // exactly the pane's width, and `→` moves the window along the line
        // while every column of it keeps the line's own colour.
        let line = "+one two three four five six".to_string();
        let narrow = git_detail_pane(&palette, std::slice::from_ref(&line), 0, 10, 0, 4);
        assert_eq!(narrow.total, 1, "a long line is one row, not a stack");
        assert_eq!(width(&narrow.rows[0]), 10);
        assert_eq!(colour_of(&narrow.rows[0]), Some("green"));
        assert_eq!(plain(&narrow.rows[0]), "+one two t");
        let panned = git_detail_pane(&palette, &[line], 10, 10, 0, 4);
        assert_eq!(plain(&panned.rows[0]), "hree four ");
        assert_eq!(
            colour_of(&panned.rows[0]),
            Some("green"),
            "green after a pan"
        );
    }
}
