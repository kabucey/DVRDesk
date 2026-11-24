//! Port of `Search.tsx` — fully client-side keyword search across shows,
//! episodes, movies, and videos, all loaded up front (no server-side search
//! endpoint exists). Search only triggers on submit, not live-as-you-type,
//! matching the old app.
//!
//! Also matches the TV guide (the same channels/guide data the Live screen
//! loads): programs airing now or later, shown as "On TV" rows that open
//! the guide scrolled to that program.
//!
//! Results render as a real table (`Type`/`Created Date`/`Modified Date`/
//! `Title`/`Episode Title`/`Summary`/`Full Summary`) rather than a plain
//! list of rows — a genuinely different shape from every other screen's
//! list-plus-detail-pane pattern, since search results span four different
//! item kinds at once with no single shared detail view to click into.

use std::collections::HashMap;

use chrono::{Local, TimeZone};

use egui::RichText;

use super::kit::{self, icon};
use super::nav::{self, ListKey};
use super::Loaded;
use crate::theme::{self, palette};
use crate::api::types::{Recording, Show, Video};
use crate::screen::Screen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchType {
    Any,
    Title,
    Summary,
    SeriesName,
}

pub struct SearchState {
    pub shows: Loaded<Vec<Show>>,
    pub episodes: Loaded<Vec<Recording>>,
    pub movies: Loaded<Vec<Recording>>,
    pub videos: Loaded<Vec<Video>>,
    pub keyword_draft: String,
    pub submitted_keyword: String,
    pub search_type: SearchType,
    pub show_watched: bool,
    pub show_partial: bool,
    pub show_unwatched: bool,
    pub include_series: bool,
    /// Include "On TV" matches from the guide.
    pub include_guide: bool,
    /// Keyboard cursor: index into the flat result list.
    pub cursor: Option<usize>,
}

/// Where clicking a result goes.
#[derive(Debug, Clone)]
pub enum SearchTarget {
    Screen(Screen),
    /// The Live guide, scrolled to and highlighting this airing.
    Guide(crate::ui::live::GuideJump),
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            shows: Loaded::Idle,
            episodes: Loaded::Idle,
            movies: Loaded::Idle,
            videos: Loaded::Idle,
            keyword_draft: String::new(),
            submitted_keyword: String::new(),
            search_type: SearchType::Any,
            show_watched: true,
            show_partial: true,
            show_unwatched: true,
            include_series: true,
            include_guide: true,
            cursor: None,
        }
    }
}

/// `Recording` and `Video` both carry `playback_time` but not every one of
/// them has a reliable `duration` to compute an exact fraction from, so
/// "partial" is decided the same way the card/detail progress bars
/// elsewhere in this app already treat it: any resumable position at all,
/// short of the `watched` flag itself being set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WatchedState {
    Watched,
    Partial,
    Unwatched,
}

fn watched_state(watched: bool, playback_time: f64) -> WatchedState {
    if watched {
        WatchedState::Watched
    } else if playback_time > 0.0 {
        WatchedState::Partial
    } else {
        WatchedState::Unwatched
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultKind {
    Show,
    Episode,
    Movie,
    Video,
    Guide,
}

impl ResultKind {
    fn rank(self) -> u8 {
        match self {
            ResultKind::Show => 0,
            ResultKind::Episode => 1,
            ResultKind::Movie => 2,
            ResultKind::Video => 3,
            ResultKind::Guide => 4,
        }
    }
}

struct ResultRow {
    kind: ResultKind,
    title: String,
    episode_title: Option<String>,
    summary: Option<String>,
    full_summary: Option<String>,
    created_at: i64,
    /// `None` where the source type has no such field at all (`Video`) —
    /// shown as "—" rather than falling back to `created_at`, since that
    /// would silently claim knowledge this app doesn't actually have.
    updated_at: Option<i64>,
    navigate_to: SearchTarget,
    /// "Ch 5 KHNL", for On TV rows — shown under the type.
    channel: Option<String>,
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn watched_filter_ok(state: &SearchState, ws: WatchedState) -> bool {
    match ws {
        WatchedState::Watched => state.show_watched,
        WatchedState::Partial => state.show_partial,
        WatchedState::Unwatched => state.show_unwatched,
    }
}

/// "On TV" matches: guide programs airing now or later whose title (or
/// description, by match type) contains the keyword. Future-only, the same
/// rule the guide's own search uses. `created_at` carries the air time, in
/// milliseconds like the library rows, for the date column.
fn guide_results(
    state: &SearchState,
    live: &crate::ui::live::LiveState,
    needle: &str,
) -> Vec<ResultRow> {
    let now = chrono::Utc::now().timestamp();
    let Loaded::Ready(guide) = &live.guide else {
        return Vec::new();
    };
    let channel_names: HashMap<&str, &str> = match &live.channels {
        Loaded::Ready(channels) => channels
            .iter()
            .map(|c| (c.number.as_str(), c.name.as_str()))
            .collect(),
        _ => HashMap::new(),
    };
    let mut rows: Vec<ResultRow> = guide
        .iter()
        .filter(|p| p.stop > now)
        .filter(|p| {
            let in_title = contains_ci(&p.title, needle);
            let in_desc = || p.desc.as_deref().is_some_and(|d| contains_ci(d, needle));
            match state.search_type {
                SearchType::Title | SearchType::SeriesName => in_title,
                SearchType::Summary => in_desc(),
                SearchType::Any => in_title || in_desc(),
            }
        })
        .map(|p| ResultRow {
            kind: ResultKind::Guide,
            title: p.title.clone(),
            episode_title: None,
            summary: p.desc.clone(),
            full_summary: None,
            created_at: p.start * 1000,
            updated_at: None,
            navigate_to: SearchTarget::Guide(crate::ui::live::GuideJump {
                channel: p.channel.clone(),
                start: p.start,
                title: p.title.clone(),
            }),
            channel: Some(match channel_names.get(p.channel.as_str()) {
                Some(name) => format!("Ch {} {name}", p.channel),
                None => format!("Ch {}", p.channel),
            }),
        })
        .collect();
    rows.sort_by_key(|r| r.created_at);
    rows
}

fn compute_results(state: &SearchState) -> Vec<ResultRow> {
    let needle = state.submitted_keyword.trim();
    if needle.is_empty() {
        return Vec::new();
    }

    let shows: &[Show] = match &state.shows {
        Loaded::Ready(s) => s,
        _ => &[],
    };
    let episodes: &[Recording] = match &state.episodes {
        Loaded::Ready(e) => e,
        _ => &[],
    };
    let movies: &[Recording] = match &state.movies {
        Loaded::Ready(m) => m,
        _ => &[],
    };
    let videos: &[Video] = match &state.videos {
        Loaded::Ready(v) => v,
        _ => &[],
    };

    let show_name_by_id: HashMap<&str, &str> = shows
        .iter()
        .map(|s| (s.id.as_str(), s.name.as_str()))
        .collect();
    let matches_show_name = |show_id: Option<&str>| -> bool {
        show_id
            .and_then(|id| show_name_by_id.get(id))
            .is_some_and(|name| contains_ci(name, needle))
    };

    let mut rows = Vec::new();

    if matches!(state.search_type, SearchType::Any | SearchType::SeriesName) {
        for s in shows {
            let hit = match state.search_type {
                SearchType::SeriesName => contains_ci(&s.name, needle),
                _ => {
                    contains_ci(&s.name, needle)
                        || s.summary
                            .as_deref()
                            .is_some_and(|sum| contains_ci(sum, needle))
                }
            };
            if hit {
                rows.push(ResultRow {
                    kind: ResultKind::Show,
                    title: s.name.clone(),
                    episode_title: None,
                    summary: s.summary.clone(),
                    full_summary: None,
                    created_at: s.last_recorded_at,
                    updated_at: Some(s.updated_at),
                    navigate_to: SearchTarget::Screen(Screen::TvShows {
                        show_id: Some(s.id.clone()),
                        episode_id: None,
                        filter: None,
                    }),
                    channel: None,
                });
            }
        }
    }

    for e in episodes {
        if !watched_filter_ok(state, watched_state(e.watched, e.playback_time)) {
            continue;
        }
        let hit = match state.search_type {
            SearchType::Title => {
                contains_ci(&e.title, needle)
                    || e.episode_title
                        .as_deref()
                        .is_some_and(|t| contains_ci(t, needle))
            }
            SearchType::Summary => {
                e.summary.as_deref().is_some_and(|s| contains_ci(s, needle))
                    || e.full_summary
                        .as_deref()
                        .is_some_and(|s| contains_ci(s, needle))
            }
            SearchType::SeriesName => matches_show_name(e.show_id.as_deref()),
            SearchType::Any => {
                contains_ci(&e.title, needle)
                    || e.episode_title
                        .as_deref()
                        .is_some_and(|t| contains_ci(t, needle))
                    || e.summary.as_deref().is_some_and(|s| contains_ci(s, needle))
                    || matches_show_name(e.show_id.as_deref())
            }
        };
        if hit {
            rows.push(ResultRow {
                kind: ResultKind::Episode,
                title: e.title.clone(),
                episode_title: e.episode_title.clone(),
                summary: e.summary.clone(),
                full_summary: e.full_summary.clone(),
                created_at: e.created_at,
                updated_at: Some(e.updated_at),
                navigate_to: SearchTarget::Screen(Screen::TvShows {
                    show_id: e.show_id.clone(),
                    episode_id: Some(e.id.clone()),
                    filter: None,
                }),
                channel: None,
            });
        }
    }

    // Movies and videos are never matched by Series Name, same as the old app.
    if !matches!(state.search_type, SearchType::SeriesName) {
        for m in movies {
            if !watched_filter_ok(state, watched_state(m.watched, m.playback_time)) {
                continue;
            }
            let hit = match state.search_type {
                SearchType::Title => contains_ci(&m.title, needle),
                SearchType::Summary => {
                    m.summary.as_deref().is_some_and(|s| contains_ci(s, needle))
                        || m.full_summary
                            .as_deref()
                            .is_some_and(|s| contains_ci(s, needle))
                }
                SearchType::Any => {
                    contains_ci(&m.title, needle)
                        || m.summary.as_deref().is_some_and(|s| contains_ci(s, needle))
                }
                SearchType::SeriesName => false,
            };
            if hit {
                rows.push(ResultRow {
                    kind: ResultKind::Movie,
                    title: m.title.clone(),
                    episode_title: None,
                    summary: m.summary.clone(),
                    full_summary: m.full_summary.clone(),
                    created_at: m.created_at,
                    updated_at: Some(m.updated_at),
                    navigate_to: SearchTarget::Screen(Screen::Movies {
                        movie_id: Some(m.id.clone()),
                    }),
                    channel: None,
                });
            }
        }

        for v in videos {
            if !watched_filter_ok(state, watched_state(v.watched, v.playback_time)) {
                continue;
            }
            let vt = v.video_title.as_deref().unwrap_or(&v.title);
            let hit = match state.search_type {
                SearchType::Summary => false, // no summary field on Video
                _ => contains_ci(vt, needle) || contains_ci(&v.title, needle),
            };
            if hit {
                rows.push(ResultRow {
                    kind: ResultKind::Video,
                    title: vt.to_string(),
                    episode_title: None,
                    summary: None,
                    full_summary: None,
                    created_at: v.created_at,
                    updated_at: None,
                    navigate_to: SearchTarget::Screen(Screen::Library {
                        group_id: v.video_group_id.clone(),
                        video_id: Some(v.id.clone()),
                    }),
                    channel: None,
                });
            }
        }
    }

    rows.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then(b.created_at.cmp(&a.created_at))
    });
    rows
}

impl ResultKind {
    /// Group heading, sentence case.
    fn heading(self) -> &'static str {
        match self {
            ResultKind::Show => "TV shows",
            ResultKind::Episode => "Episodes",
            ResultKind::Movie => "Movies",
            ResultKind::Video => "Videos",
            ResultKind::Guide => "On TV",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            ResultKind::Show | ResultKind::Episode => icon::TV,
            ResultKind::Movie => icon::MOVIE,
            ResultKind::Video => icon::VIDEO,
            ResultKind::Guide => icon::GUIDE,
        }
    }
}

const RESULT_ROW_HEIGHT: f32 = 48.0;

/// One result row: kind glyph tile, title (+ episode title), a Small
/// `fg_dim` meta line. Returns the response (click to open).
fn result_row(ui: &mut egui::Ui, r: &ResultRow, cursor: Option<bool>) -> egui::Response {
    let p = palette();
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), RESULT_ROW_HEIGHT),
        egui::Sense::click(),
    );
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    if let Some(active) = cursor {
        ui.painter().rect_filled(rect, 0.0, p.selection);
        kit::cursor_row_bar(ui.painter(), rect, active);
    } else if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(rect, 0.0, p.raised);
    }
    let tile = egui::Rect::from_min_size(
        rect.min + egui::vec2(12.0, 6.0),
        egui::vec2(48.0, RESULT_ROW_HEIGHT - 12.0),
    );
    ui.painter()
        .rect_filled(tile, theme::small_radius(), p.sunken);
    ui.painter().text(
        tile.center(),
        egui::Align2::CENTER_CENTER,
        r.kind.glyph(),
        egui::FontId::proportional(16.0),
        p.fg_muted,
    );

    let left = tile.right() + 12.0;
    let width = (rect.right() - 12.0 - left).max(0.0);
    let one_line = |text: String, font: egui::FontId, color: egui::Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
        job.wrap = egui::text::TextWrapping {
            max_width: width,
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('…'),
        };
        ui.painter().layout_job(job)
    };
    let title = match r.episode_title.as_deref().filter(|t| !t.is_empty()) {
        Some(ep) => format!("{}  {}", r.title, ep),
        None => r.title.clone(),
    };
    let mut meta: Vec<String> = Vec::new();
    if let Some(ch) = &r.channel {
        meta.push(ch.clone());
    }
    meta.push(fmt_date(r.created_at));
    if let Some(sum) = r
        .summary
        .as_deref()
        .or(r.full_summary.as_deref())
        .filter(|s| !s.is_empty())
    {
        meta.push(sum.replace('\n', " "));
    }
    let g1 = one_line(title, egui::TextStyle::Body.resolve(ui.style()), p.fg);
    let g2 = one_line(
        meta.join("   "),
        egui::TextStyle::Small.resolve(ui.style()),
        p.fg_dim,
    );
    let total = g1.size().y + 2.0 + g2.size().y;
    let top = rect.center().y - total * 0.5;
    ui.painter().galley(egui::pos2(left, top), g1.clone(), p.fg);
    ui.painter()
        .galley(egui::pos2(left, top + g1.size().y + 2.0), g2, p.fg_dim);
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    match r.updated_at {
        Some(u) => resp.on_hover_text(format!("Updated {}", fmt_date(u))),
        None => resp,
    }
}

/// Returns `Some(screen)` the frame a result row is clicked — clicking
/// deep-links into the owning screen rather than playing directly, matching
/// the old app exactly.
/// `live`: the Live screen's channels and guide, for "On TV" matches.
pub fn show(
    ui: &mut egui::Ui,
    state: &mut SearchState,
    live: &crate::ui::live::LiveState,
) -> Option<SearchTarget> {
    let p = palette();
    let mut navigate: Option<SearchTarget> = None;

    kit::page_header(ui, "Search", |_| {});
    ui.add_space(8.0);

    let field_id = egui::Id::new("search_field");
    let mut submit = false;
    let mut down_from_field = false;
    ui.horizontal(|ui| {
        egui::Frame::none()
            .fill(p.sunken)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(theme::small_radius())
            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                // Span the row, leaving room for the Search button.
                ui.set_width((ui.available_width() - 90.0).max(120.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(icon::SEARCH).size(16.0).color(p.fg_muted));
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.keyword_draft)
                            .id(field_id)
                            .frame(false)
                            .desired_width(f32::INFINITY)
                            .hint_text("Search recordings, shows and movies"),
                    );
                    if nav::take_search_focus(ui.ctx()) {
                        resp.request_focus();
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        submit = true;
                    }
                    if resp.has_focus()
                        && ui.input_mut(|i| {
                            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                        })
                    {
                        down_from_field = true;
                    }
                });
            });
        if kit::primary_button(ui, None, "Search").clicked() {
            submit = true;
        }
    });
    if submit {
        state.submitted_keyword = state.keyword_draft.clone();
    }
    if submit || down_from_field {
        // Hand the keyboard to the results, cursor on the first one.
        ui.memory_mut(|m| m.surrender_focus(field_id));
        state.cursor = Some(0);
    }
    ui.add_space(8.0);

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Match").small().color(p.fg_dim));
        ui.selectable_value(&mut state.search_type, SearchType::Any, "Any");
        ui.selectable_value(&mut state.search_type, SearchType::Title, "Title");
        ui.selectable_value(&mut state.search_type, SearchType::Summary, "Summary");
        ui.selectable_value(
            &mut state.search_type,
            SearchType::SeriesName,
            "Series name",
        );
    });

    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut state.show_unwatched, "Not watched");
        ui.checkbox(&mut state.show_partial, "Partially watched");
        ui.checkbox(&mut state.show_watched, "Watched");
        ui.checkbox(&mut state.include_series, "Include series");
        ui.checkbox(&mut state.include_guide, "Include TV guide")
            .on_hover_text("Programs airing now or later, from the guide");
    });
    ui.add_space(6.0);

    if state.submitted_keyword.trim().is_empty() {
        kit::empty_state(
            ui,
            icon::SEARCH,
            "Search your DVR",
            "Type a show, movie or channel name.",
        );
        return None;
    }

    let loading = matches!(state.shows, Loaded::Idle | Loaded::Loading)
        || matches!(state.episodes, Loaded::Idle | Loaded::Loading)
        || matches!(state.movies, Loaded::Idle | Loaded::Loading)
        || matches!(state.videos, Loaded::Idle | Loaded::Loading);
    if loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Loading search index…").color(p.fg_dim));
        });
        return None;
    }

    let mut results = compute_results(state);
    if !state.include_series {
        results.retain(|r| r.kind != ResultKind::Show);
    }
    let guide_loading = state.include_guide && matches!(live.guide, Loaded::Idle | Loaded::Loading);
    if state.include_guide {
        results.extend(guide_results(state, live, state.submitted_keyword.trim()));
    }
    results.sort_by_key(|r| r.kind.rank());
    if guide_loading {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new("Loading the TV guide…").color(p.fg_dim));
        });
    }

    if results.is_empty() {
        if !guide_loading {
            kit::empty_state(
                ui,
                icon::SEARCH,
                "Nothing matched",
                "Try fewer words, or loosen the filters above.",
            );
        }
        return None;
    }

    // Keys. The Enter that submitted the search must not also open a row.
    let mut moved = false;
    if !submit {
        if let Some(key) = nav::list_keys(ui.ctx()) {
            let page = nav::page_rows(ui, RESULT_ROW_HEIGHT);
            moved = nav::apply_move(&mut state.cursor, results.len(), key, page);
            match key {
                ListKey::Open | ListKey::Play => {
                    if let Some(r) = state.cursor.and_then(|c| results.get(c)) {
                        navigate = Some(r.navigate_to.clone());
                    }
                }
                ListKey::Back => ui.memory_mut(|m| m.request_focus(field_id)),
                _ => {}
            }
        }
    }
    let field_focused = ui.memory(|m| m.has_focus(field_id));
    let cursor = state.cursor.map(|c| c.min(results.len() - 1));

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut i = 0;
            while i < results.len() {
                let kind = results[i].kind;
                let end = results[i..]
                    .iter()
                    .position(|r| r.kind != kind)
                    .map_or(results.len(), |n| i + n);
                ui.horizontal(|ui| {
                    kit::section(ui, kind.heading());
                    ui.label(
                        RichText::new((end - i).to_string())
                            .small()
                            .color(p.fg_dim),
                    );
                });
                for (idx, r) in results.iter().enumerate().take(end).skip(i) {
                    let is_cur = cursor == Some(idx);
                    let resp = result_row(ui, r, is_cur.then_some(!field_focused));
                    nav::scroll_if_moved(&resp, moved && is_cur);
                    if resp.clicked() {
                        state.cursor = Some(idx);
                        navigate = Some(r.navigate_to.clone());
                    }
                }
                i = end;
            }
        });

    navigate
}

fn fmt_date(ts_millis: i64) -> String {
    let Some(dt) = Local.timestamp_millis_opt(ts_millis).single() else {
        return String::new();
    };
    format!("{} {}", dt.format("%b %-d, %Y"), dt.format("%-I:%M %p"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::guide::GuideProgram;

    fn program(channel: &str, start_offset: i64, title: &str, desc: &str) -> GuideProgram {
        let now = chrono::Utc::now().timestamp();
        GuideProgram {
            channel: channel.to_string(),
            start: now + start_offset,
            stop: now + start_offset + 1800,
            title: title.to_string(),
            desc: Some(desc.to_string()),
            categories: Vec::new(),
            image: None,
            series_id: None,
            program_id: None,
            is_new: false,
        }
    }

    fn search(keyword: &str, search_type: SearchType, guide: Vec<GuideProgram>) -> Vec<ResultRow> {
        let state = SearchState {
            submitted_keyword: keyword.to_string(),
            search_type,
            ..SearchState::default()
        };
        let live = crate::ui::live::LiveState {
            guide: Loaded::Ready(guide),
            ..Default::default()
        };
        guide_results(&state, &live, keyword)
    }

    #[test]
    fn guide_matches_are_current_or_future_and_soonest_first() {
        let rows = search(
            "dateline",
            SearchType::Any,
            vec![
                program("5", 7200, "Dateline NBC", ""),
                program("5", -7200, "Dateline NBC", ""), // already over
                program("9", -600, "Dateline on ID", ""), // airing now
                program("2", 3600, "Jeopardy!", "Dateline champions"),
            ],
        );
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.title.as_str(), r.channel.as_deref().unwrap()))
            .collect();
        assert_eq!(
            got,
            [
                ("Dateline on ID", "Ch 9"),
                ("Jeopardy!", "Ch 2"),
                ("Dateline NBC", "Ch 5")
            ]
        );
        assert!(matches!(
            &rows[0].navigate_to,
            SearchTarget::Guide(j) if j.channel == "9"
        ));
    }

    #[test]
    fn guide_match_type_picks_title_or_description() {
        let guide = || vec![program("2", 3600, "Jeopardy!", "Dateline champions")];
        assert!(search("dateline", SearchType::Title, guide()).is_empty());
        assert_eq!(search("dateline", SearchType::Summary, guide()).len(), 1);
    }
}
