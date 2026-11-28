//! Port of `MediaCard.tsx` — the card used for TV Shows' episode grid and
//! Movies' list. Renders 16:9 art, title/subtitle, a pill row (tags,
//! content rating, favorited/delayed/cancelled/corrupted, recording
//! status), a recorded-time + duration line, and a resume bar on the art — laid out
//! by the caller inside an `egui::Grid` (via `card_columns()` to pick a
//! column count and `card_width()` for the cell width, which the caller
//! passes in `CardExtras::width`) for a wrapping-grid effect matching the
//! old app's `.media-grid` (`grid-template-columns: repeat(auto-fill,
//! minmax(160px, 1fr))`).
//!
//! `ui.horizontal_wrapped()` was tried first and produced a "staircase"
//! cascade instead of aligned rows — each card's cell apparently reported
//! its size back to the wrapping layout before its actual dynamic-height
//! content (badges row, truncatable labels) had settled, throwing off
//! where the wrap layout placed the next item. `egui::Grid` doesn't have
//! this problem: column/row sizes are derived from all cells up front, not
//! accumulated incrementally.
//!
//! Not ported: the play/watch-toggle hover buttons overlaid on the art —
//! single click selects and double click plays, same interaction the
//! plain-row versions of these lists already used, so this is additive
//! (richer content) rather than a new interaction model.

use std::hash::Hash;

use chrono::{Local, TimeZone};
use egui::{
    pos2, vec2, Align2, Color32, FontId, Rect, Response, RichText, Rounding, Sense, Stroke, Ui,
};

use super::kit::{self, icon};
use super::layout;
use super::nav::{self, ListKey};
use crate::api::types::Recording;
use crate::theme::{self, palette};

/// Width a card gets when the caller doesn't pass `CardExtras::width`.
pub const CARD_WIDTH: f32 = 200.0;
/// Narrowest a grid card may get before the grid drops a column.
pub const CARD_MIN_WIDTH: f32 = 160.0;
/// Gap between cards, both ways.
pub const GRID_SPACING: f32 = 14.0;

/// Column count (at least 1) so cards are at least `CARD_MIN_WIDTH` wide
/// with `GRID_SPACING` between them: the `egui::Grid` analogue of CSS
/// `repeat(auto-fill, minmax(160px, 1fr))`. Never overflows, so a grid
/// never needs a horizontal scrollbar.
pub fn card_columns(available_width: f32) -> usize {
    layout::grid_columns(
        available_width + GRID_SPACING,
        CARD_MIN_WIDTH + GRID_SPACING,
    )
}

/// Width of one card when `cols` of them fill `available_width`.
pub fn card_width(available_width: f32, cols: usize) -> f32 {
    let cols = cols.max(1) as f32;
    ((available_width - GRID_SPACING * (cols - 1.0)) / cols)
        .floor()
        .max(1.0)
}

/// Optional extras a caller can turn on for a card: multi-select and the
/// file check result. `Default` is a plain card.
#[derive(Default)]
pub struct CardExtras {
    /// Offer a selection checkbox (shown on hover, or always while
    /// `selecting`).
    pub selectable: bool,
    pub checked: bool,
    /// Some card in the grid is checked, so every card shows its checkbox.
    pub selecting: bool,
    /// Whether the DVR can serve the file — see `crate::file_check`.
    pub file_status: Option<crate::file_check::FileStatus>,
    /// Card width; `None` is `CARD_WIDTH`. Pass `card_width()` so the cards
    /// fill their column.
    pub width: Option<f32>,
    /// The keyboard cursor is on this card (and its pane owns the keys):
    /// draws an accent outline.
    pub cursor: bool,
}

pub struct MediaCardAction {
    /// The card's response, e.g. for `nav::scroll_if_moved`.
    pub response: Response,
    /// The selection checkbox was clicked.
    pub check_clicked: bool,
    pub clicked: bool,
    pub double_clicked: bool,
    /// The download icon was clicked — only ever `true` for a completed
    /// recording (there's nothing to download from one still being
    /// written). Whether this actually starts, resumes, or no-ops is the
    /// caller's `Downloads::start()`'s call to make, not this module's —
    /// it doesn't know about download state at all, so a click always
    /// fires regardless of whether one's already running or finished.
    pub download_clicked: bool,
}

pub(super) fn fmt_time(ts_millis: i64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ts_millis).single() else {
        return String::new();
    };
    dt.format("%-I:%M %p").to_string()
}

pub(super) fn fmt_date(ts_millis: i64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ts_millis).single() else {
        return String::new();
    };
    dt.format("%b %-d, %Y").to_string()
}

pub(super) fn fmt_duration(total_secs: f64) -> String {
    let total = total_secs.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

// ---------------------------------------------------------------------
// Shared loading / error placeholders for the browse screens.

/// Spinner plus a muted "Loading <what>…" line.
pub fn loading(ui: &mut Ui, what: &str) {
    let p = palette();
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(RichText::new(format!("Loading {what}…")).color(p.fg_muted));
    });
}

/// Says what failed and what to do about it.
pub fn load_error(ui: &mut Ui, what: &str, err: &str) {
    let msg = format!(
        "Couldn't load {what}: {err}. Check that the DVR server is reachable, then reopen this screen."
    );
    kit::error_state(ui, &msg, false);
}

/// Single icon button showing the current sort direction; click flips it.
/// Used in page headers, whose right-to-left layout would reverse the
/// two-button `order_buttons` pair. Returns true when it changed.
pub fn order_toggle(ui: &mut Ui, order: &mut super::SortOrder) -> bool {
    let (glyph, tip) = match order {
        super::SortOrder::Asc => (icon::SORT_ASC, "Ascending. Click for descending"),
        super::SortOrder::Desc => (icon::SORT_DESC, "Descending. Click for ascending"),
    };
    if kit::icon_button(ui, glyph, tip).clicked() {
        *order = match order {
            super::SortOrder::Asc => super::SortOrder::Desc,
            super::SortOrder::Desc => super::SortOrder::Asc,
        };
        return true;
    }
    false
}

// ---------------------------------------------------------------------
// Media row: thumbnail, title, metadata line, watched glyph, hover play.

const ROW_HEIGHT: f32 = 48.0;
const ROW_PAD: f32 = 12.0;
const META_GAP: f32 = 14.0;

pub struct RowOutcome {
    pub clicked: bool,
    pub double_clicked: bool,
    pub play_clicked: bool,
    pub response: Response,
}

fn one_line(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// One list row. `meta` items are drawn as separate muted spans.
/// `watched` is `None` for rows that have no watched state. The play button
/// shows on hover or while selected, when `playable`.
#[allow(clippy::too_many_arguments)]
pub fn media_row(
    ui: &mut Ui,
    id_source: impl Hash,
    server_url: &str,
    thumb: Option<&str>,
    // `thumb` is a channel logo rather than artwork: it sits on the light
    // logo plate and is fitted inside the box instead of filling it.
    logo: bool,
    title: &str,
    meta: &[String],
    watched: Option<bool>,
    selected: bool,
    playable: bool,
) -> RowOutcome {
    let p = palette();
    let id = ui.make_persistent_id(id_source);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = ui.rect_contains_pointer(rect);
    let show_play = playable && (hovered || selected || resp.has_focus());
    let play_rect = Rect::from_min_size(
        pos2(rect.right() - ROW_PAD - 28.0, rect.center().y - 14.0),
        vec2(28.0, 28.0),
    );
    let mut play_clicked = false;

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if selected {
            painter.rect_filled(rect, 0.0, p.selection);
            kit::accent_bar(painter, rect);
        } else if hovered {
            painter.rect_filled(rect, 0.0, p.raised);
        }
        if resp.has_focus() {
            painter.rect_stroke(rect.shrink(1.0), 0.0, Stroke::new(1.0_f32, p.accent));
        }

        // Thumbnail.
        let thumb_rect = Rect::from_min_size(
            pos2(rect.left() + ROW_PAD, rect.center().y - 18.0),
            vec2(64.0, 36.0),
        );
        let radius = theme::small_radius();
        let has_thumb = thumb.is_some_and(|r| !r.is_empty());
        let plate = if logo && has_thumb {
            p.logo_plate()
        } else {
            p.sunken
        };
        painter.rect_filled(thumb_rect, radius, plate);
        if let Some(raw) = thumb.filter(|r| !r.is_empty()) {
            let image =
                egui::Image::new(super::thumb::resolve(server_url, raw)).show_loading_spinner(true);
            if logo {
                // Contained with a margin, keeping the logo's own shape.
                let inner = thumb_rect.shrink2(vec2(6.0, 4.0));
                image.max_size(inner.size()).paint_at(ui, inner);
            } else {
                image
                    .fit_to_exact_size(thumb_rect.size())
                    .rounding(radius)
                    .paint_at(ui, thumb_rect);
            }
        }

        // Text, clipped to the space between the thumbnail and the glyphs.
        let painter = ui.painter();
        let mut right = if playable {
            play_rect.left() - 8.0
        } else {
            rect.right() - ROW_PAD
        };
        if let Some(w) = watched {
            let (glyph, color) = if w {
                (icon::WATCHED, p.ok)
            } else {
                (icon::UNWATCHED, p.fg_muted)
            };
            painter.text(
                pos2(right - 7.0, rect.center().y),
                Align2::CENTER_CENTER,
                glyph,
                FontId::proportional(14.0),
                color,
            );
            right -= 14.0 + 8.0;
        }
        let left = thumb_rect.right() + ROW_PAD;
        let width = right - left;
        let body = egui::TextStyle::Body.resolve(ui.style());
        let small = egui::TextStyle::Small.resolve(ui.style());
        let tg = one_line(ui, title, body, p.fg, width);
        let has_meta = meta.iter().any(|m| !m.is_empty());
        let total_h = if has_meta {
            tg.size().y + 2.0 + 14.0
        } else {
            tg.size().y
        };
        let top = rect.center().y - total_h * 0.5;
        let title_h = tg.size().y;
        ui.painter().galley(pos2(left, top), tg, p.fg);
        if has_meta {
            let mut x = left;
            let y = top + title_h + 2.0;
            for m in meta.iter().filter(|m| !m.is_empty()) {
                let g = ui
                    .painter()
                    .layout_no_wrap(m.clone(), small.clone(), p.fg_dim);
                if x + g.size().x > right {
                    break;
                }
                let w = g.size().x;
                ui.painter().galley(pos2(x, y), g, p.fg_dim);
                x += w + META_GAP;
            }
        }
    }

    // Registered after the row, so it wins the pointer where they overlap.
    if show_play {
        let r = ui
            .interact(play_rect, id.with("play"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Play");
        if r.hovered() {
            ui.painter().rect_filled(
                play_rect,
                theme::small_radius(),
                theme::mix(p.raised, p.fg, 0.10),
            );
        }
        ui.painter().text(
            play_rect.center(),
            Align2::CENTER_CENTER,
            icon::PLAY,
            FontId::proportional(16.0),
            p.accent,
        );
        play_clicked = r.clicked();
    }

    RowOutcome {
        clicked: resp.clicked() && !play_clicked,
        double_clicked: resp.double_clicked() && !play_clicked,
        play_clicked,
        response: resp,
    }
}

// ---------------------------------------------------------------------
// Card

/// `title`/`subtitle` are caller-supplied since TV Shows (`S1E4`, episode
/// title) and Movies (plain title, no subtitle) label cards differently —
/// everything else (pills, meta, progress) is computed from `rec` itself.
pub fn show(
    ui: &mut egui::Ui,
    server_url: &str,
    rec: &Recording,
    title: &str,
    subtitle: Option<&str>,
    selected: bool,
    extras: &CardExtras,
) -> MediaCardAction {
    use crate::file_check::FileStatus;
    let p = palette();
    let selected = selected || extras.checked;
    let id = ui.make_persistent_id(("media_card", &rec.id));
    let mut art_rect = egui::Rect::NOTHING;
    // Mouseover highlight. Whether the card is hovered is only known once
    // it's been laid out, after its fill is already painted, so the fill
    // uses last frame's answer (stored below).
    let hover_id = id.with("hovered");
    let was_hovered = ui.data(|d| d.get_temp::<bool>(hover_id)).unwrap_or(false);
    let radius = p.radius;
    let card_w = extras.width.unwrap_or(CARD_WIDTH);

    let outer = ui.allocate_ui(egui::vec2(card_w, 0.0), |ui| {
        let fill = if selected {
            p.selection
        } else if was_hovered {
            p.raised
        } else {
            p.surface
        };
        egui::Frame::none()
            .fill(fill)
            .rounding(radius)
            .show(ui, |ui| {
                ui.set_width(card_w);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let art_size = egui::vec2(card_w, card_w * 9.0 / 16.0);
                    let top_round = Rounding {
                        nw: radius,
                        ne: radius,
                        sw: 0.0,
                        se: 0.0,
                    };
                    match rec.thumbnail_url.as_deref().or(rec.image_url.as_deref()) {
                        Some(raw) => {
                            let url = super::thumb::resolve(server_url, raw);
                            let response = ui.add(
                                egui::Image::new(url)
                                    .fit_to_exact_size(art_size)
                                    // `fit_to_exact_size` alone still
                                    // preserves the source image's own
                                    // aspect ratio (letterboxed within the
                                    // box) — since thumbnails come back at
                                    // whatever aspect Channels DVR happens
                                    // to generate per-recording, that was
                                    // rendering every card's art at a
                                    // different actual height, breaking
                                    // grid alignment across a row. Forcing
                                    // it to fill the exact box (mild
                                    // stretch, not a crop) keeps every
                                    // card the same size regardless.
                                    .maintain_aspect_ratio(false)
                                    .rounding(top_round)
                                    .show_loading_spinner(true),
                            );
                            art_rect = response.rect;
                        }
                        None => {
                            let (rect, _) = ui.allocate_exact_size(art_size, egui::Sense::hover());
                            ui.painter().rect_filled(rect, top_round, p.sunken);
                            ui.painter().text(
                                rect.center(),
                                Align2::CENTER_CENTER,
                                icon::PLAY,
                                FontId::proportional(24.0),
                                p.fg_muted,
                            );
                            art_rect = rect;
                        }
                    }

                    // Resume position: a 3px accent bar along the art's
                    // bottom edge.
                    let progress = if rec.duration > 0.0 && rec.playback_time > 0.0 && !rec.watched
                    {
                        (rec.playback_time / rec.duration).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    if progress > 0.0 {
                        let track = Rect::from_min_size(
                            pos2(art_rect.left(), art_rect.bottom() - 3.0),
                            vec2(art_rect.width(), 3.0),
                        );
                        ui.painter()
                            .rect_filled(track, 0.0, p.bg.gamma_multiply(0.7));
                        let fill =
                            Rect::from_min_size(track.min, vec2(track.width() * progress, 3.0));
                        ui.painter().rect_filled(fill, 0.0, p.accent);
                    }

                    egui::Frame::none()
                        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                        .show(ui, |ui| {
                            ui.set_width(card_w - 16.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            // Truncated to one line with an ellipsis, so
                            // cards with longer titles/subtitles don't wrap
                            // to two lines and grow taller than their
                            // neighbors, breaking grid alignment.
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title).font(theme::bold(13.0)).color(p.fg),
                                )
                                .truncate(),
                            );
                            if let Some(sub) = subtitle {
                                if !sub.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(sub).small().color(p.fg_dim),
                                        )
                                        .truncate(),
                                    );
                                }
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
                                for tag in &rec.tags {
                                    kit::pill(ui, tag, p.info);
                                }
                                if let Some(rating) = &rec.content_rating {
                                    kit::pill(ui, rating, p.info);
                                }
                                if rec.favorited {
                                    kit::pill(ui, "Favorited", p.special);
                                }
                                if rec.delayed {
                                    kit::pill(ui, "Delayed", p.warn);
                                }
                                if rec.cancelled {
                                    kit::pill(ui, "Cancelled", p.warn);
                                }
                                if rec.corrupted {
                                    kit::pill(ui, "Interrupted", p.warn);
                                }
                                if rec.too_short() {
                                    kit::pill(ui, "Corrupt", p.danger);
                                }
                                match extras.file_status {
                                    Some(FileStatus::Missing) => {
                                        kit::pill(ui, "File missing", p.danger);
                                    }
                                    Some(FileStatus::Empty) => {
                                        kit::pill(ui, "Empty file", p.danger);
                                    }
                                    _ => {}
                                }
                                if !rec.completed {
                                    kit::pill(ui, "Recording", p.danger);
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                ui.label(
                                    RichText::new(fmt_time(rec.created_at))
                                        .small()
                                        .color(p.fg_dim),
                                );
                                if rec.completed {
                                    ui.label(
                                        RichText::new(fmt_duration(rec.duration))
                                            .small()
                                            .color(p.fg_dim),
                                    );
                                }
                                if rec.watched {
                                    ui.label(RichText::new(icon::WATCHED).small().color(p.ok));
                                }
                            });
                        });
                });
            });
    });

    let response = ui.interact(outer.response.rect, id, egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    // The pointer position, not `response.hovered()`: over the download
    // icon, that icon is the hovered widget, but the card should stay lit.
    let hovered = ui.rect_contains_pointer(outer.response.rect);
    if hovered != was_hovered {
        ui.data_mut(|d| d.insert_temp(hover_id, hovered));
        // Draw the change now, not on the next mouse move.
        ui.ctx().request_repaint();
    }
    if selected {
        let r = outer.response.rect;
        kit::accent_bar(
            ui.painter(),
            Rect::from_min_max(r.min, pos2(r.left() + 2.0, r.bottom())),
        );
    }

    // Registered *after* the whole-card interact above, so this smaller
    // hotspot wins the pointer for the pixels it overlaps — egui resolves
    // hover/click by last-registered-wins at a given screen position. Only
    // offered for a completed recording — there's nothing to download from
    // one still being written.
    let mut download_clicked = false;
    if rec.completed && hovered {
        let icon_rect = egui::Rect::from_min_size(
            art_rect.right_bottom() - egui::vec2(32.0, 36.0),
            egui::vec2(24.0, 24.0),
        );
        let dl_id = ui.make_persistent_id(("media_card_download", &rec.id));
        let dl_response = ui
            .interact(icon_rect, dl_id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Download");
        let chip = if dl_response.hovered() {
            p.raised
        } else {
            p.bg.gamma_multiply(0.8)
        };
        ui.painter()
            .rect_filled(icon_rect, theme::small_radius(), chip);
        ui.painter().text(
            icon_rect.center(),
            Align2::CENTER_CENTER,
            icon::DOWNLOAD,
            FontId::proportional(14.0),
            p.fg,
        );
        download_clicked = dl_response.clicked();
    }

    // Selection checkbox, top-left of the art — registered last so it wins
    // the pointer over the card beneath it, like the download icon.
    let mut check_clicked = false;
    if extras.selectable && (extras.selecting || extras.checked || hovered) {
        let box_rect = egui::Rect::from_min_size(
            art_rect.left_top() + egui::vec2(6.0, 6.0),
            egui::vec2(22.0, 22.0),
        );
        let check_id = ui.make_persistent_id(("media_card_check", &rec.id));
        let check_response = ui
            .interact(box_rect, check_id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Select (Ctrl-click a card, Shift-click for a range)");
        if extras.checked {
            ui.painter()
                .rect_filled(box_rect, theme::small_radius(), p.accent);
            ui.painter().text(
                box_rect.center(),
                Align2::CENTER_CENTER,
                icon::CHECK,
                FontId::proportional(14.0),
                p.on_accent,
            );
        } else {
            ui.painter().rect(
                box_rect,
                theme::small_radius(),
                p.bg.gamma_multiply(0.8),
                Stroke::new(1.0_f32, p.fg_dim),
            );
        }
        check_clicked = check_response.clicked();
    }

    if extras.cursor {
        ui.painter()
            .rect_stroke(outer.response.rect, radius, Stroke::new(2.0_f32, p.accent));
    }

    MediaCardAction {
        check_clicked,
        clicked: response.clicked(),
        double_clicked: response.double_clicked(),
        response,
        download_clicked,
    }
}

// ---------------------------------------------------------------------
// Keys for card grids, and the delete confirmation.

/// A key press on a card grid: a direction (`h`/`j`/`k`/`l` and the arrows,
/// which move by one card sideways or by a row vertically) or any other list
/// key (`ListKey`: Enter, Esc, `p`, `w`, `x`, `g`/`G`, paging).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridKey {
    Left,
    Right,
    Up,
    Down,
    Other(ListKey),
}

impl GridKey {
    /// The list-pane meaning: Left/Right are Back/Open, Up/Down are one step.
    pub fn as_list(self) -> ListKey {
        match self {
            GridKey::Left => ListKey::Back,
            GridKey::Right => ListKey::Open,
            GridKey::Up => ListKey::Up,
            GridKey::Down => ListKey::Down,
            GridKey::Other(k) => k,
        }
    }
}

fn grid_dir(ev: &egui::Event, held: egui::Modifiers) -> Option<GridKey> {
    use egui::Key;
    match ev {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if modifiers.is_none() => match key {
            Key::ArrowLeft => Some(GridKey::Left),
            Key::ArrowRight => Some(GridKey::Right),
            Key::ArrowUp => Some(GridKey::Up),
            Key::ArrowDown => Some(GridKey::Down),
            _ => None,
        },
        egui::Event::Text(t) if !held.ctrl && !held.alt && !held.command => match t.as_str() {
            "h" => Some(GridKey::Left),
            "l" => Some(GridKey::Right),
            "k" => Some(GridKey::Up),
            "j" => Some(GridKey::Down),
            _ => None,
        },
        _ => None,
    }
}

/// Like `nav::list_keys`, but keeps the four directions distinct so a grid
/// can move sideways. Call once per frame instead of `list_keys`; a screen
/// that is not showing a grid maps the result with `GridKey::as_list`.
pub fn grid_keys(ctx: &egui::Context) -> Option<GridKey> {
    if !nav::keys_enabled(ctx) {
        return None;
    }
    let dir = ctx.input_mut(|i| {
        let held = i.modifiers;
        let idx = i.events.iter().position(|e| grid_dir(e, held).is_some())?;
        let ev = i.events.remove(idx);
        grid_dir(&ev, held)
    });
    if let Some(d) = dir {
        // Same as `nav::list_keys`: drop egui's own arrow-key focus ring.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        return Some(d);
    }
    nav::list_keys(ctx).map(GridKey::Other)
}

/// Cursor movement on a grid of `len` cards in `cols` columns. Left/Right
/// move by one card, Up/Down by a row (staying put on the first/last row;
/// Down from a row above a partial last row lands on the last card). Other
/// keys behave as in `nav::move_cursor` (`page` is cards per page).
pub fn grid_move(
    cursor: Option<usize>,
    len: usize,
    cols: usize,
    page: usize,
    key: GridKey,
) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    let cols = cols.max(1);
    let Some(c) = cursor.map(|c| c.min(last)) else {
        return match key {
            GridKey::Other(k) => nav::move_cursor(None, len, k, page),
            _ => Some(0),
        };
    };
    Some(match key {
        GridKey::Left => c.saturating_sub(1),
        GridKey::Right => (c + 1).min(last),
        GridKey::Up => {
            if c >= cols {
                c - cols
            } else {
                c
            }
        }
        GridKey::Down => {
            if (c / cols + 1) * cols <= last {
                (c + cols).min(last)
            } else {
                c
            }
        }
        GridKey::Other(k) => return nav::move_cursor(Some(c), len, k, page),
    })
}

/// Space pressed this frame (consumed); false while keys are disabled.
pub fn take_space(ctx: &egui::Context) -> bool {
    if !nav::keys_enabled(ctx) {
        return false;
    }
    ctx.input_mut(|i| {
        let before = i.events.len();
        i.events.retain(|e| {
            !matches!(
                e,
                egui::Event::Key {
                    key: egui::Key::Space,
                    pressed: true,
                    ..
                }
            ) && !matches!(e, egui::Event::Text(t) if t == " ")
        });
        i.events.len() != before
    })
}

/// The "move to the DVR's trash" confirmation. Marks a shell modal open
/// (so screen keys pause, call `nav::set_modal_open` again each frame while
/// the confirmation is pending, before reading keys), Esc cancels, Enter
/// confirms. Returns `Some(true)` on confirm, `Some(false)` on cancel.
pub fn confirm_delete(
    ctx: &egui::Context,
    id: &str,
    heading: &str,
    labels: &[String],
    confirm_label: &str,
) -> Option<bool> {
    confirm_delete_with(
        ctx,
        id,
        heading,
        "They'll move to the DVR's trash, where you can still restore them.",
        labels,
        confirm_label,
    )
}

/// [`confirm_delete`] with its own explanation line, for deletes that
/// don't go to the DVR's trash (or aren't known to).
pub fn confirm_delete_with(
    ctx: &egui::Context,
    id: &str,
    heading: &str,
    body: &str,
    labels: &[String],
    confirm_label: &str,
) -> Option<bool> {
    nav::set_modal_open(ctx, true);
    let mut result = None;
    egui::Window::new(heading)
        .id(egui::Id::new(id))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(body);
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    for l in labels {
                        ui.add(egui::Label::new(l).truncate());
                    }
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new(confirm_label).color(palette().danger))
                    .clicked()
                {
                    result = Some(true);
                }
                if kit::button(ui, None, "Cancel").clicked() {
                    result = Some(false);
                }
            });
        });
    if result.is_none() {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            result = Some(false);
        } else if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
            result = Some(true);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(c: Option<usize>, len: usize, cols: usize, k: GridKey) -> Option<usize> {
        grid_move(c, len, cols, cols * 2, k)
    }

    #[test]
    fn grid_moves_by_card_and_row() {
        // 7 cards, 3 columns: rows [0 1 2] [3 4 5] [6].
        assert_eq!(mv(Some(0), 7, 3, GridKey::Right), Some(1));
        assert_eq!(mv(Some(6), 7, 3, GridKey::Right), Some(6));
        assert_eq!(mv(Some(0), 7, 3, GridKey::Left), Some(0));
        assert_eq!(mv(Some(4), 7, 3, GridKey::Up), Some(1));
        assert_eq!(mv(Some(1), 7, 3, GridKey::Up), Some(1));
        assert_eq!(mv(Some(1), 7, 3, GridKey::Down), Some(4));
        // Partial last row: land on its last card, then stay.
        assert_eq!(mv(Some(5), 7, 3, GridKey::Down), Some(6));
        assert_eq!(mv(Some(6), 7, 3, GridKey::Down), Some(6));
        assert_eq!(mv(Some(5), 6, 3, GridKey::Down), Some(5));
    }

    #[test]
    fn grid_move_edge_cases() {
        assert_eq!(mv(None, 0, 3, GridKey::Down), None);
        assert_eq!(mv(None, 5, 3, GridKey::Right), Some(0));
        assert_eq!(mv(Some(9), 5, 3, GridKey::Left), Some(3));
        assert_eq!(mv(Some(1), 5, 1, GridKey::Down), Some(2));
        assert_eq!(mv(Some(1), 5, 3, GridKey::Other(ListKey::Bottom)), Some(4));
    }

    #[test]
    fn card_columns_and_width_fill_the_row() {
        assert_eq!(card_columns(100.0), 1);
        assert_eq!(card_columns(160.0), 1);
        assert_eq!(card_columns(334.0), 2);
        assert_eq!(card_columns(333.0), 1);
        for w in [160.0, 400.0, 777.0, 1500.0] {
            let n = card_columns(w);
            let cw = card_width(w, n);
            assert!(cw >= CARD_MIN_WIDTH - 0.5 || n == 1);
            assert!(cw * n as f32 + GRID_SPACING * (n as f32 - 1.0) <= w + 0.01);
        }
    }
}
