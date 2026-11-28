//! Port of `RecentRecordings.tsx` — the simplest page, chosen first in the
//! plan specifically to validate list/selection/detail/incremental-render
//! patterns before the more complex screens reuse them.

use chrono::{DateTime, Local, TimeZone};

use egui::{Margin, RichText};

use super::kit::{self, icon};
use super::layout::{self, PaneState, WidthClass};
use super::media_card;
use super::nav::{self, ListKey};
use super::Loaded;
use crate::api::types::{Channel, Recording};
use crate::theme::{self, palette};

/// nf-md-chevron_up (not in `kit::icon`).
const CHEVRON_UP: &str = "\u{F0143}";

const INITIAL_VISIBLE_DAY_GROUPS: usize = 3;
const VISIBLE_DAY_GROUPS_STEP: usize = 2;

pub struct RecentState {
    pub items: Loaded<Vec<Recording>>,
    /// Fetched purely to build a channel/network logo lookup for list
    /// rows — Recent doesn't otherwise need channel data. A separate copy
    /// from `App.live.channels` rather than a shared cache, matching this
    /// codebase's existing pattern of each screen owning its own fetch
    /// (see Search's doc comment for the same tradeoff, made explicitly).
    pub channels: Loaded<Vec<Channel>>,
    pub selected_id: Option<String>,
    /// Which pane (list or detail) owns the keyboard cursor / is shown in Compact.
    pub pane: PaneState,
    pub visible_day_groups: usize,
    /// Which day the previous/next day control last moved to — an index
    /// into the day groups computed fresh every frame, not organic scroll
    /// position (reading that back out of a `ScrollArea` mid-scroll isn't
    /// something egui exposes cleanly), so each click moves exactly one day
    /// from wherever the last click left off.
    pub current_day_idx: usize,
    /// One-shot: set by an ⬆/⬇ click, consumed (and cleared) the same frame
    /// by calling `Response::scroll_to_me` on that day's heading — the
    /// standard egui mechanism for "make this widget visible," used here
    /// instead of manually computing a scroll offset (unlike the guide grid,
    /// which paints its own rows via `Painter` and has no real per-row
    /// widget to ask this of).
    pub pending_scroll_to_day: bool,
    /// When `items` was last (re)fetched — drives a periodic background
    /// refresh while this screen is open, since nothing else tells this app
    /// a new recording exists server-side (confirmed: no push/webhook
    /// mechanism, and the fetch-once-per-session `Loaded::Idle` gate every
    /// other screen also uses means a recording made an hour into a long
    /// session would otherwise never appear until the app restarted).
    pub last_fetched: Option<std::time::Instant>,
    /// `(id, title)` of a recording `x`/Delete asked to trash, awaiting the
    /// same confirmation TV shows and Movies use.
    pub confirm_trash: Option<(String, String)>,
}

impl Default for RecentState {
    fn default() -> Self {
        Self {
            items: Loaded::Idle,
            channels: Loaded::Idle,
            selected_id: None,
            pane: PaneState::default(),
            visible_day_groups: INITIAL_VISIBLE_DAY_GROUPS,
            current_day_idx: 0,
            pending_scroll_to_day: false,
            confirm_trash: None,
            last_fetched: None,
        }
    }
}

/// Play intent and detail-pane actions handed back to the caller — this
/// module doesn't own the API/async layer or the Player.
#[derive(Default)]
pub struct RecentAction {
    pub play: Option<Recording>,
    pub toggle_watched: Option<(String, bool)>,
    pub trash: Option<String>,
    pub download: Option<Recording>,
    /// Details / Debug Log clicked on the detail page, for this recording.
    pub file_info: Option<(super::recording_detail::FileInfo, Recording)>,
}

struct TimeGroup {
    label: String,
    items: Vec<Recording>,
}

struct DayGroup {
    label: String,
    time_groups: Vec<TimeGroup>,
}

fn local_dt(ts_millis: i64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt(ts_millis)
        .single()
        .unwrap_or_else(Local::now)
}

fn day_label(ts_millis: i64) -> String {
    local_dt(ts_millis).format("%A, %B %-d, %Y").to_string()
}

fn time_label(ts_millis: i64) -> String {
    local_dt(ts_millis).format("%-I:%M %p").to_string()
}

/// Recordings are assumed pre-sorted desc by date from the API (matches the
/// old code's own assumption), bucketed into day groups then time-of-day
/// sub-groups — identical HH:MM strings collapse into one sub-header,
/// modeling "everything that started recording at this exact time."
fn group_by_day_time(recordings: &[Recording]) -> Vec<DayGroup> {
    let mut days: Vec<DayGroup> = Vec::new();
    for rec in recordings {
        let d_label = day_label(rec.created_at);
        let t_label = time_label(rec.created_at);

        let need_new_day = !matches!(days.last(), Some(d) if d.label == d_label);
        if need_new_day {
            days.push(DayGroup {
                label: d_label,
                time_groups: Vec::new(),
            });
        }
        let day = days.last_mut().unwrap();

        let need_new_time = !matches!(day.time_groups.last(), Some(t) if t.label == t_label);
        if need_new_time {
            day.time_groups.push(TimeGroup {
                label: t_label,
                items: Vec::new(),
            });
        }
        day.time_groups.last_mut().unwrap().items.push(rec.clone());
    }
    days
}

/// Single-click selects, double-click (or the row's play button, or the
/// detail pane's Play button) plays — matches the old page's interaction.
/// Keyboard nav relies on egui's own Tab-focus system rather than custom
/// arrow-key handling (a first attempt at the latter fought with egui's
/// built-in focus handling in ways that couldn't be cleanly suppressed) —
/// Tab/Shift+Tab already cycles through these rows in order, and a focused
/// row's `Response::clicked()` already returns true on Enter/Space natively,
/// so selecting via keyboard needs no extra code beyond the `.clicked()`
/// check already here for mouse clicks.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut RecentState,
    server_url: &str,
    file_checks: &crate::file_check::FileChecks,
) -> RecentAction {
    let mut action = RecentAction::default();
    let p = palette();

    // Day navigation lives in the page header, so it needs the day count
    // up front.
    let day_count = match &state.items {
        Loaded::Ready(recordings) => group_by_day_time(recordings).len(),
        _ => 0,
    };
    kit::page_header(ui, "Recent", |ui| {
        if day_count == 0 {
            return;
        }
        // Right-to-left: the rightmost control is added first.
        ui.add_enabled_ui(state.current_day_idx + 1 < day_count, |ui| {
            if kit::icon_button(ui, icon::CHEVRON_DOWN, "Jump to next day").clicked() {
                state.current_day_idx += 1;
                state.pending_scroll_to_day = true;
            }
        });
        if kit::icon_button(ui, CHEVRON_UP, "Jump to previous day").clicked() {
            state.current_day_idx = state.current_day_idx.saturating_sub(1);
            state.pending_scroll_to_day = true;
        }
    });

    match &state.items {
        Loaded::Idle | Loaded::Loading => {
            ui.add_space(12.0);
            media_card::loading(ui, "recordings");
        }
        Loaded::Err(e) => media_card::load_error(ui, "recordings", e),
        Loaded::Ready(recordings) => {
            if recordings.is_empty() {
                kit::empty_state(
                    ui,
                    icon::RECENT,
                    "No recordings yet",
                    "Finished recordings show up here.",
                );
                return action;
            }

            let groups = group_by_day_time(recordings);
            let channel_logos = if let Loaded::Ready(channels) = &state.channels {
                crate::api::live::build_channel_logo_map(channels, server_url)
            } else {
                std::collections::HashMap::new()
            };

            // The target day might not be incrementally revealed yet — reveal
            // up through it so there's a heading for `scroll_to_me` to hit.
            if state.visible_day_groups <= state.current_day_idx {
                state.visible_day_groups = state.current_day_idx + 1;
            }

            // Flat, in-order list of the recordings currently revealed: the
            // cursor walks these and skips the day/time headings.
            let flat: Vec<&Recording> = groups
                .iter()
                .take(state.visible_day_groups)
                .flat_map(|d| d.time_groups.iter())
                .flat_map(|t| t.items.iter())
                .collect();

            // Before reading keys: the dialog marks itself modal, so the list
            // keeps still underneath it.
            if let Some((id, title)) = state.confirm_trash.clone() {
                match super::media_card::confirm_delete(
                    ui.ctx(),
                    "recent_confirm_trash",
                    "Delete this recording?",
                    &[title],
                    "Delete",
                ) {
                    Some(true) => {
                        action.trash = Some(id);
                        state.selected_id = None;
                        state.pane.back();
                        state.confirm_trash = None;
                    }
                    Some(false) => state.confirm_trash = None,
                    None => {}
                }
            }

            let compact = layout::width_class(ui.ctx()) == WidthClass::Compact;
            let mut moved = false;
            if let Some(key) = nav::list_keys(ui.ctx()) {
                let sel_rec = state
                    .selected_id
                    .as_deref()
                    .and_then(|id| recordings.iter().find(|r| r.id == id));
                match key {
                    ListKey::Up
                    | ListKey::Down
                    | ListKey::Top
                    | ListKey::Bottom
                    | ListKey::PageUp
                    | ListKey::PageDown => {
                        let mut cur = state
                            .selected_id
                            .as_deref()
                            .and_then(|id| flat.iter().position(|r| r.id == id));
                        let page = nav::page_rows(ui, 48.0);
                        if nav::apply_move(&mut cur, flat.len(), key, page) {
                            state.selected_id = cur.map(|i| flat[i].id.clone());
                            moved = true;
                            // Browsing the list: the list owns the cursor.
                            if !compact {
                                state.pane.back();
                            }
                        }
                    }
                    ListKey::Open => {
                        if sel_rec.is_some() {
                            state.pane.open();
                        }
                    }
                    ListKey::Back => state.pane.back(),
                    ListKey::Play => action.play = sel_rec.cloned(),
                    ListKey::ToggleWatched => {
                        if let Some(r) = sel_rec {
                            action.toggle_watched = Some((r.id.clone(), !r.watched));
                        }
                    }
                    ListKey::Delete => {
                        if let Some(r) = sel_rec {
                            state.confirm_trash = Some((r.id.clone(), r.title.clone()));
                        }
                    }
                }
            }

            let selected_id = state.selected_id.clone();
            let sel_rec = selected_id
                .as_deref()
                .and_then(|id| recordings.iter().find(|r| r.id == id));
            let title = sel_rec.map(|r| r.title.clone());

            // The two pane closures run side by side, so each reports through
            // its own locals and they are merged afterwards.
            let mut clicked: Option<String> = None;
            let mut list_play: Option<Recording> = None;
            let mut detail_action = RecentAction::default();
            let mut detail_trashed = false;
            let visible_day_groups = &mut state.visible_day_groups;
            let pending_scroll = &mut state.pending_scroll_to_day;
            let current_day_idx = state.current_day_idx;

            layout::two_pane_titled(
                ui,
                "recent_panes",
                &mut state.pane,
                sel_rec.is_some(),
                title.as_deref(),
                |ui, active| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for (day_idx, day) in
                                groups.iter().take(*visible_day_groups).enumerate()
                            {
                                // Wrap, not truncate: the day heading stays
                                // readable on a second line.
                                let heading_resp = egui::Frame::none()
                                    .inner_margin(Margin {
                                        left: 12.0,
                                        right: 12.0,
                                        top: 12.0,
                                        bottom: 4.0,
                                    })
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&day.label)
                                                    .font(theme::bold(14.0))
                                                    .color(p.fg),
                                            )
                                            .wrap(),
                                        )
                                    })
                                    .inner;
                                if *pending_scroll && day_idx == current_day_idx {
                                    heading_resp.scroll_to_me(Some(egui::Align::TOP));
                                }
                                for tg in &day.time_groups {
                                    ui.horizontal(|ui| {
                                        ui.add_space(12.0);
                                        ui.label(
                                            RichText::new(&tg.label).small().color(p.fg_muted),
                                        );
                                    });
                                    for rec in &tg.items {
                                        let is_selected =
                                            selected_id.as_deref() == Some(rec.id.as_str());
                                        let logo = crate::api::live::logo_for_channel_key(
                                            rec.channel.as_deref(),
                                            &channel_logos,
                                        );
                                        let mut meta = Vec::new();
                                        if let Some(ep) = &rec.episode_title {
                                            meta.push(ep.clone());
                                        }
                                        if rec.completed && rec.duration > 0.0 {
                                            meta.push(media_card::fmt_duration(rec.duration));
                                        } else if !rec.completed {
                                            meta.push("Recording".to_string());
                                        }
                                        let out = media_card::media_row(
                                            ui,
                                            ("recent_row", &rec.id),
                                            server_url,
                                            // The channel's logo when the guide has one,
                                            // otherwise the recording's own artwork.
                                            logo.as_deref().or(rec
                                                .thumbnail_url
                                                .as_deref()
                                                .or(rec.image_url.as_deref())),
                                            logo.is_some(),
                                            &rec.title,
                                            &meta,
                                            Some(rec.watched),
                                            is_selected,
                                            true,
                                        );
                                        if is_selected && !active {
                                            mute_bar(ui, out.response.rect);
                                        }
                                        nav::scroll_if_moved(&out.response, moved && is_selected);
                                        if out.play_clicked || out.double_clicked {
                                            list_play = Some(rec.clone());
                                        } else if out.clicked {
                                            clicked = Some(rec.id.clone());
                                            out.response.request_focus();
                                        }
                                    }
                                }
                            }
                            if *visible_day_groups < groups.len() {
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(12.0);
                                    if kit::button(ui, None, "Load more").clicked() {
                                        *visible_day_groups += VISIBLE_DAY_GROUPS_STEP;
                                    }
                                });
                                ui.add_space(8.0);
                            }
                        });
                    *pending_scroll = false;
                },
                |ui, _active| match sel_rec {
                    Some(rec) => {
                        let detail =
                            super::recording_detail::show(ui, rec, server_url, file_checks);
                        if detail.play {
                            detail_action.play = Some(rec.clone());
                        }
                        if let Some(watched) = detail.toggle_watched {
                            detail_action.toggle_watched = Some((rec.id.clone(), watched));
                        }
                        if detail.download {
                            detail_action.download = Some(rec.clone());
                        }
                        if let Some(kind) = detail.file_info {
                            detail_action.file_info = Some((kind, rec.clone()));
                        }
                        if detail.trash {
                            detail_action.trash = Some(rec.id.clone());
                            detail_trashed = true;
                        }
                    }
                    None => kit::empty_state(
                        ui,
                        icon::RECENT,
                        "No recording selected",
                        "Pick one from the list to see its details.",
                    ),
                },
            );

            if let Some(id) = clicked {
                state.selected_id = Some(id);
                state.pane.open();
            }
            if detail_trashed {
                state.selected_id = None;
                state.pane.back();
            }
            if list_play.is_some() {
                action.play = list_play;
            }
            if detail_action.play.is_some() {
                action.play = detail_action.play;
            }
            action.toggle_watched = detail_action
                .toggle_watched
                .or(action.toggle_watched.take());
            action.download = detail_action.download;
            action.file_info = detail_action.file_info;
            action.trash = detail_action.trash.or(action.trash.take());
        }
    }

    action
}

/// Repaints a selected row's leading bar in the muted colour, for rows whose
/// pane isn't the active one (`media_row` always draws the accent bar).
pub(super) fn mute_bar(ui: &egui::Ui, rect: egui::Rect) {
    let strip = egui::Rect::from_min_size(rect.min, egui::vec2(2.0, rect.height()));
    ui.painter().rect_filled(strip, 0.0, palette().selection);
    kit::cursor_row_bar(ui.painter(), rect, false);
}
