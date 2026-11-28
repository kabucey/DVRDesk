//! Shared detail pane — used by RecentRecordings and TV Shows (Movies gets
//! its own richer inline view later, matching the old app's own design
//! where `RecordingDetail.tsx` wasn't used by Movies either).
//!
//! Port of the old app's `RecordingDetail.tsx`: the thumbnail itself is the
//! play control (a "hero" — full-width image with a play icon that appears
//! on hover/focus), not a separate button next to the title, with a
//! fallback Play button when there's no thumbnail. Episode subtitle,
//! progress bar, and badge row are all computed internally from the
//! `Recording` now rather than being caller-supplied, matching the old
//! component's own design once `duration`/`content_rating`/`genres`/`tags`/
//! `delayed`/`cancelled`/`corrupted` were added to the type.

use chrono::{Local, TimeZone};
use egui::{Align2, FontId, RichText};

use super::kit::{self, icon};
use super::nav::ListKey;
use crate::api::types::Recording;
use crate::theme::{self, palette};

/// The two recording-file views carried over from the Channels DVR admin
/// page, each opened in a scrollable dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileInfo {
    Details,
    DebugLog,
}

impl FileInfo {
    pub fn label(self) -> &'static str {
        match self {
            FileInfo::Details => "Details",
            FileInfo::DebugLog => "Debug log",
        }
    }
}

#[derive(Default)]
pub struct RecordingDetailAction {
    /// `Some` the frame Details or Debug Log is clicked.
    pub file_info: Option<FileInfo>,
    pub play: bool,
    /// `Some(new_value)` the frame Mark watched/unwatched is clicked.
    pub toggle_watched: Option<bool>,
    pub trash: bool,
    /// `x`/Delete was pressed (see `show_with_keys`): the caller should ask
    /// for confirmation, then delete.
    pub trash_requested: bool,
    /// Only ever `true` for a completed recording — nothing to download
    /// from one still being written.
    pub download: bool,
}

const HERO_MAX_WIDTH: f32 = 360.0;
/// Description text stays around 80 characters wide.
const TEXT_MAX_WIDTH: f32 = 620.0;

fn fmt_datetime(ts_millis: i64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ts_millis).single() else {
        return String::new();
    };
    format!(
        "{} at {}",
        dt.format("%a, %b %-d, %Y"),
        dt.format("%-I:%M %p")
    )
}

fn fmt_duration(total_secs: f64) -> String {
    let total = total_secs.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

/// `12:34` or `1:02:03`.
fn fmt_clock(total_secs: f64) -> String {
    let total = total_secs.max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `file_checks`: whether the DVR can serve this recording's file, checked
/// when the page is shown — see `crate::file_check`.
pub fn show(
    ui: &mut egui::Ui,
    rec: &Recording,
    server_url: &str,
    file_checks: &crate::file_check::FileChecks,
) -> RecordingDetailAction {
    show_with_keys(ui, rec, server_url, file_checks, None)
}

/// [`show`] plus keyboard: pass the frame's list key (from `nav::list_keys`
/// or `media_card::grid_keys(..).as_list()`) when this pane owns the keys.
/// `p` plays or resumes, `w` toggles watched (both as the buttons do), and
/// `x`/Delete sets `trash_requested` so the caller can confirm before
/// deleting. Other keys are ignored here: the caller handles Back.
pub fn show_with_keys(
    ui: &mut egui::Ui,
    rec: &Recording,
    server_url: &str,
    file_checks: &crate::file_check::FileChecks,
    key: Option<ListKey>,
) -> RecordingDetailAction {
    // Left margin matters here, not just cosmetics: every caller renders
    // this immediately to the right of a resizable `SidePanel`, in the
    // panel's *sibling* space rather than inside the panel itself. egui
    // registers the panel's own resize-drag hit zone only after the
    // panel's content is laid out (deliberately, so the panel's own
    // `ScrollArea` can't steal it) — but that means content out here,
    // if it starts flush against the panel edge, registers even later
    // and wins the contest for that thin strip, making the divider
    // undraggable. A gap keeps this pane's interactive content (the hero
    // image in particular) clear of it.
    let mut action = egui::Frame::default()
        .inner_margin(egui::Margin {
            left: 16.0,
            right: 12.0,
            ..egui::Margin::ZERO
        })
        .show(ui, |ui| {
            // Scrolls rather than silently clipping — the hero + actions +
            // summary can add up to more height than a modest window has
            // available, and this pane isn't nested in a scroll area of its
            // own at any call site.
            egui::ScrollArea::vertical()
                .id_salt("recording_detail_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| show_inner(ui, rec, server_url, file_checks))
                .inner
        })
        .inner;
    match key {
        Some(ListKey::Play) => action.play = true,
        Some(ListKey::ToggleWatched) => action.toggle_watched = Some(!rec.watched),
        Some(ListKey::Delete) => action.trash_requested = true,
        _ => {}
    }
    action
}

/// Pane width from which the hero image sits beside the text.
const SIDE_BY_SIDE_MIN: f32 = 560.0;
/// Tallest the stacked hero image gets.
const STACKED_HERO_MAX_HEIGHT: f32 = 240.0;

fn show_inner(
    ui: &mut egui::Ui,
    rec: &Recording,
    server_url: &str,
    file_checks: &crate::file_check::FileChecks,
) -> RecordingDetailAction {
    use crate::file_check::FileStatus;

    let p = palette();
    let mut action = RecordingDetailAction::default();
    // Only a completed recording has a finished file to check; one still
    // recording is played through HLS instead.
    let file_status = rec
        .completed
        .then(|| file_checks.status(server_url, &rec.id));

    // `image_url` (real production/promotional artwork from the Gracenote/
    // TMS guide feed) is preferred over `thumbnail_url` (a screenshot the
    // DVR itself captures from the recording, generated from a fixed point
    // near the very start of the file — often still mid-commercial for a
    // show with pre-roll). The DVR's `preview.jpg` endpoint has no way to
    // request a different capture point, so its screenshot only serves as a
    // fallback for the rare recording with no guide artwork at all.
    let thumb_url = rec.image_url.as_deref().or(rec.thumbnail_url.as_deref());

    let resume = (rec.duration > 0.0 && !rec.watched && rec.playback_time > 0.0)
        .then_some(rec.playback_time);

    // One explanation, most specific first: the file check says what's
    // actually wrong; the 0-length report only that something is.
    let warning = match file_status {
        Some(FileStatus::Missing) => Some(
            "The DVR lists this recording, but its file isn't on the DVR's disk \
             (the DVR answers \"404 not found\"), so it can't be played."
                .to_string(),
        ),
        Some(FileStatus::Empty) => Some(
            "The DVR's file for this recording is empty (0 bytes), so there's nothing to \
             play. Open the debug log to see why."
                .to_string(),
        ),
        _ if rec.too_short() => Some(if rec.duration > 0.0 {
            format!(
                "The DVR only saved {:.1} seconds of this recording, so there's almost \
                 nothing to play. Open the debug log to see why.",
                rec.duration
            )
        } else {
            "The DVR reports this recording as 0 length, so there's nothing to play. \
             Open the debug log to see why."
                .to_string()
        }),
        _ => None,
    };

    ui.add_space(8.0);
    let side_by_side = ui.available_width() >= SIDE_BY_SIDE_MIN;
    if side_by_side {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            if let Some(raw) = thumb_url {
                let width = (ui.available_width() * 0.42).clamp(160.0, HERO_MAX_WIDTH);
                hero(ui, server_url, raw, width, None, &mut action);
            }
            ui.vertical(|ui| text_column(ui, rec, file_status, resume, &mut action));
        });
    } else {
        if let Some(raw) = thumb_url {
            let width = ui.available_width();
            hero(
                ui,
                server_url,
                raw,
                width,
                Some(STACKED_HERO_MAX_HEIGHT),
                &mut action,
            );
            ui.add_space(10.0);
        }
        text_column(ui, rec, file_status, resume, &mut action);
    }

    if let Some(warning) = warning {
        ui.add_space(10.0);
        ui.add(
            egui::Label::new(RichText::new(format!("{}  {warning}", icon::WARNING)).color(p.warn))
                .wrap(),
        );
    }

    ui.add_space(14.0);
    ui.scope(|ui| {
        ui.set_max_width(ui.available_width().min(TEXT_MAX_WIDTH));
        if let Some(summary) = rec.full_summary.as_ref().or(rec.summary.as_ref()) {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(egui::Label::new(RichText::new(summary).color(p.fg)).wrap());
            ui.add_space(8.0);
        }
        if !rec.genres.is_empty() {
            ui.label(
                RichText::new(rec.genres.join("   "))
                    .small()
                    .color(p.fg_dim),
            );
        }
        if !rec.path.is_empty() {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Path  {}", rec.path))
                        .small()
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        }
    });
    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        for kind in [FileInfo::Details, FileInfo::DebugLog] {
            if kit::button(ui, Some(icon::INFO), kind.label()).clicked() {
                action.file_info = Some(kind);
            }
        }
    });

    action
}

/// The hero thumbnail: the image itself is a play control. `max_height`
/// caps the stacked layout; the width shrinks with it to keep the aspect.
fn hero(
    ui: &mut egui::Ui,
    server_url: &str,
    raw: &str,
    width: f32,
    max_height: Option<f32>,
    action: &mut RecordingDetailAction,
) {
    let p = palette();
    let url = super::thumb::resolve(server_url, raw);
    // Sized to the image's own aspect ratio rather than a fixed
    // 16:9 — the Gracenote/TMS artwork is typically 4:3, and
    // stretching it into a 16:9 box visibly distorted every poster.
    // `load_for_size` gives the real decoded size once loaded (`None`
    // for the first frame or two, where 16:9 is a harmless guess).
    let image = egui::Image::new(url)
        .rounding(p.radius)
        .show_loading_spinner(true);
    let natural_size = image
        .load_for_size(ui.ctx(), egui::vec2(width, width))
        .ok()
        .and_then(|t| t.size());
    let ratio = match natural_size {
        Some(size) if size.x > 0.0 && size.y > 0.0 => (size.y / size.x).clamp(0.4, 1.6),
        _ => 9.0 / 16.0,
    };
    let (mut w, mut h) = (width, width * ratio);
    if let Some(max_h) = max_height {
        if h > max_h {
            h = max_h;
            w = max_h / ratio;
        }
    }
    let (rect, response) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    ui.painter().rect_filled(rect, p.radius, p.sunken);
    image.paint_at(ui, rect);
    if response.hovered() || response.has_focus() {
        let chip = egui::Rect::from_center_size(rect.center(), egui::vec2(48.0, 48.0));
        ui.painter()
            .rect_filled(chip, p.radius, p.bg.gamma_multiply(0.8));
        ui.painter().text(
            chip.center(),
            Align2::CENTER_CENTER,
            icon::PLAY,
            FontId::proportional(28.0),
            p.accent,
        );
    }
    if response.clicked() {
        action.play = true;
    }
}

/// Title, episode line, date/duration, pills, resume bar and the action
/// buttons (which wrap).
fn text_column(
    ui: &mut egui::Ui,
    rec: &Recording,
    file_status: Option<crate::file_check::FileStatus>,
    resume: Option<f64>,
    action: &mut RecordingDetailAction,
) {
    use crate::file_check::FileStatus;
    let p = palette();
    ui.spacing_mut().item_spacing.y = 6.0;
    ui.add(
        egui::Label::new(
            RichText::new(&rec.title)
                .font(theme::bold(20.0))
                .color(p.fg),
        )
        .wrap(),
    );
    if let Some(ep_title) = &rec.episode_title {
        let prefix = match (rec.season_number, rec.episode_number) {
            (Some(s), Some(e)) => format!("S{s}E{e}  "),
            _ => String::new(),
        };
        ui.add(
            egui::Label::new(RichText::new(format!("{prefix}{ep_title}")).color(p.fg_dim)).wrap(),
        );
    }

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.label(
            RichText::new(fmt_datetime(rec.created_at))
                .small()
                .color(p.fg_dim),
        );
        if rec.completed && rec.duration > 0.0 {
            ui.label(
                RichText::new(fmt_duration(rec.duration))
                    .small()
                    .color(p.fg_dim),
            );
        }
        if rec.watched {
            ui.label(
                RichText::new(format!("{}  Watched", icon::WATCHED))
                    .small()
                    .color(p.ok),
            );
        }
    });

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
        match file_status {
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

    if let Some(t) = resume {
        let frac = (t / rec.duration).clamp(0.0, 1.0) as f32;
        let w = ui.available_width().clamp(0.0, 320.0);
        let (bar, _) = ui.allocate_exact_size(egui::vec2(w, 3.0), egui::Sense::hover());
        ui.painter().rect_filled(bar, 0.0, p.border);
        ui.painter().rect_filled(
            egui::Rect::from_min_size(bar.min, egui::vec2(bar.width() * frac, 3.0)),
            0.0,
            p.accent,
        );
    }

    ui.add_space(4.0);
    // Actions.
    ui.horizontal_wrapped(|ui| {
        let play_label = match resume {
            Some(t) => format!("Resume from {}", fmt_clock(t)),
            None => "Play".to_string(),
        };
        if kit::primary_button(ui, Some(icon::PLAY), &play_label).clicked() {
            action.play = true;
        }
        let (watched_icon, watched_label) = if rec.watched {
            (icon::EYE_OFF, "Mark unwatched")
        } else {
            (icon::EYE, "Mark watched")
        };
        if kit::button(ui, Some(watched_icon), watched_label).clicked() {
            action.toggle_watched = Some(!rec.watched);
        }
        if rec.completed && kit::button(ui, Some(icon::DOWNLOAD), "Download").clicked() {
            action.download = true;
        }
        if kit::button(ui, Some(icon::TRASH), "Delete").clicked() {
            action.trash = true;
        }
    });
}
