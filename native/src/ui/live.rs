//! Live TV — a program guide grid (channels down the side, a scrollable
//! timeline of programs across), matching Clicker's guide rather than the
//! plain click-to-tune channel list this screen used to be. Recording
//! status (recorded / scheduled / recording now) is shown directly on the
//! grid, and clicking a future program opens `guide_dialog` to record it or
//! create a pass for its series. Clicking a currently-airing cell tunes
//! directly, same as clicking a channel row did before this rewrite.

use std::collections::{HashMap, HashSet};

use super::guide_dialog::{DialogAction, RecordDialogState};
use super::layout::{self, WidthClass};
use super::{kit, nav, Loaded};
use crate::api::guide::{GuideProgram, Job, ProgramStatus, Rule};
use crate::api::types::Channel;
use crate::channel_genres::{ChannelGenres, Genre};
use crate::theme::{self, mix, palette};
use egui::RichText;

/// How far back the optional history service is asked to cover — matches
/// the grid's own forward window so scrolling feels roughly symmetric
/// around "now"; the service's own retention may hold more, but there's no
/// reason to display more than this either.
pub const HISTORY_LOOKBACK_SECS: i64 = 86_400;

/// How far ahead to fetch in one shot — confirmed fast enough (~5.9MB,
/// ~0.2s over LAN) that incremental/paginated fetching isn't worth the
/// complexity; a manual Refresh re-fetches from "now" if it goes stale.
pub const GUIDE_DURATION_SECS: u32 = 86_400;

/// Days offered by the guide's day picker: today plus the next 13, the two
/// weeks of guide data a Channels DVR keeps (the admin page's Live TV view
/// offers the same range).
pub const GUIDE_DAYS: u32 = 14;

/// Local midnight at the start of `day` days from today, in Unix seconds;
/// `None` for today itself, whose guide is fetched from now.
pub fn day_start(day: u32) -> Option<i64> {
    use chrono::TimeZone as _;
    if day == 0 {
        return None;
    }
    let date = chrono::Local::now().date_naive() + chrono::Duration::days(day as i64);
    chrono::Local
        .from_local_datetime(&date.and_hms_opt(0, 0, 0)?)
        .earliest()
        .map(|t| t.timestamp())
}

/// "Today", then the weekday for the rest of this week, then weekday and
/// date for the week after ("Saturday 10/17/2026"), where a name alone
/// would repeat.
pub fn day_label(day: u32) -> String {
    let date = chrono::Local::now().date_naive() + chrono::Duration::days(day as i64);
    match day {
        0 => "Today".to_string(),
        1..=6 => date.format("%A").to_string(),
        _ => date.format("%A %-m/%-d/%Y").to_string(),
    }
}

const ROW_HEIGHT: f32 = 56.0;
const LOGO_SIZE: f32 = 36.0;
const RULER_HEIGHT: f32 = 26.0;

/// Channel column width and timeline scale for a window width class. Compact
/// keeps only logo + number in the column and a 30-minute cell stays at
/// least ~110 pt wide, so titles remain readable in a narrow tile.
fn metrics(class: WidthClass) -> (f32, f32) {
    match class {
        WidthClass::Wide => (190.0, 4.0),
        WidthClass::Medium => (150.0, 4.0),
        WidthClass::Compact => (96.0, 3.8),
    }
}

/// Where the keyboard cursor sits: a channel row and a point in time (the
/// program on that row airing at `time` is the cursor program).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuideCursor {
    pub row: usize,
    pub time: i64,
}

/// What the grid should scroll into view for the cursor, once drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reveal {
    None,
    /// Only vertically (channel moves keep the time position).
    Row,
    /// Both axes (program moves, jump to now).
    Cell,
}

/// A guide key, already decoded from the frame's events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuideKey {
    Row(isize),
    Program(isize),
    Page(isize),
    First,
    Last,
    Now,
    Day(i32),
    Detail,
    Watch,
}

fn text_to_guide(text: &str) -> Option<GuideKey> {
    Some(match text {
        "j" => GuideKey::Row(1),
        "k" => GuideKey::Row(-1),
        "l" => GuideKey::Program(1),
        "h" => GuideKey::Program(-1),
        "g" => GuideKey::First,
        "G" => GuideKey::Last,
        "t" => GuideKey::Now,
        "{" => GuideKey::Day(-1),
        "}" => GuideKey::Day(1),
        "p" => GuideKey::Watch,
        _ => return None,
    })
}

fn key_to_guide(key: egui::Key) -> Option<GuideKey> {
    use egui::Key;
    Some(match key {
        Key::ArrowDown => GuideKey::Row(1),
        Key::ArrowUp => GuideKey::Row(-1),
        Key::ArrowRight => GuideKey::Program(1),
        Key::ArrowLeft => GuideKey::Program(-1),
        Key::PageDown => GuideKey::Page(1),
        Key::PageUp => GuideKey::Page(-1),
        Key::Home => GuideKey::First,
        Key::End => GuideKey::Last,
        Key::Enter => GuideKey::Detail,
        _ => return None,
    })
}

fn classify_guide(ev: &egui::Event, held: egui::Modifiers) -> Option<GuideKey> {
    match ev {
        egui::Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if modifiers.is_none() => key_to_guide(*key),
        egui::Event::Text(t) if !held.ctrl && !held.alt && !held.command => text_to_guide(t),
        _ => None,
    }
}

/// The guide key pressed this frame, consumed; `None` when keys are disabled.
fn guide_key(ctx: &egui::Context) -> Option<GuideKey> {
    if !nav::keys_enabled(ctx) {
        return None;
    }
    let key = ctx.input_mut(|i| {
        let held = i.modifiers;
        let idx = i
            .events
            .iter()
            .position(|e| classify_guide(e, held).is_some())?;
        let ev = i.events.remove(idx);
        classify_guide(&ev, held)
    })?;
    // Arrow keys otherwise leave egui's focus ring on a neighbouring widget.
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    Some(key)
}

/// Index of the program airing at `t` in `progs` (sorted by start); when
/// none covers `t` (a gap, or `t` outside the data) the nearest one by start.
fn program_at(progs: &[GuideProgram], t: i64) -> Option<usize> {
    if progs.is_empty() {
        return None;
    }
    if let Some(i) = progs.iter().position(|p| p.start <= t && t < p.stop) {
        return Some(i);
    }
    progs
        .iter()
        .enumerate()
        .min_by_key(|(_, p)| (p.start - t).abs().min((p.stop - t).abs()))
        .map(|(i, _)| i)
}

/// `cur` moved by `delta` programs, clamped to the row.
fn step_index(cur: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    (cur as isize + delta).clamp(0, len as isize - 1) as usize
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveSort {
    Number,
    Alphabetical,
}

/// Matches the official Channels apps' grid filter row. `Hd`/`Sd`/
/// `Favorites` read straight off `Channel` fields already fetched; the five
/// genre options read from the persisted `channel_genres::ChannelGenres`
/// table (see that module's doc comment) rather than re-deriving a genre
/// from whatever happens to be airing right now — a channel's genre-filter
/// membership needs to stay put across guide refreshes instead of flapping
/// with the moment-to-moment schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveCategory {
    All,
    Hd,
    Sd,
    Favorites,
    Movies,
    Sports,
    Drama,
    News,
    Kids,
}

impl LiveCategory {
    const ALL: [LiveCategory; 9] = [
        LiveCategory::All,
        LiveCategory::Hd,
        LiveCategory::Sd,
        LiveCategory::Favorites,
        LiveCategory::Movies,
        LiveCategory::Sports,
        LiveCategory::Drama,
        LiveCategory::News,
        LiveCategory::Kids,
    ];

    fn label(self) -> &'static str {
        match self {
            LiveCategory::All => "All Channels",
            LiveCategory::Hd => "HD Channels",
            LiveCategory::Sd => "SD Channels",
            LiveCategory::Favorites => "Favorites",
            LiveCategory::Movies => "Movies",
            LiveCategory::Sports => "Sports",
            LiveCategory::Drama => "Drama",
            LiveCategory::News => "News",
            LiveCategory::Kids => "Kids",
        }
    }

    fn genre(self) -> Option<Genre> {
        match self {
            LiveCategory::Movies => Some(Genre::Movies),
            LiveCategory::Sports => Some(Genre::Sports),
            LiveCategory::Drama => Some(Genre::Drama),
            LiveCategory::News => Some(Genre::News),
            LiveCategory::Kids => Some(Genre::Kids),
            _ => None,
        }
    }

    fn matches(self, channel: &Channel, assigned_genre: Option<Genre>) -> bool {
        match self {
            LiveCategory::All => true,
            LiveCategory::Hd => channel.hd,
            LiveCategory::Sd => !channel.hd,
            LiveCategory::Favorites => channel.favorited,
            LiveCategory::Movies
            | LiveCategory::Sports
            | LiveCategory::Drama
            | LiveCategory::News
            | LiveCategory::Kids => {
                let Some(want) = self.genre() else {
                    return false;
                };
                assigned_genre == Some(want)
            }
        }
    }
}

/// One search hit — either a whole channel (number/name matched) or a
/// specific future program (title matched) on a channel. Carries enough to
/// both reposition the grid (`row_idx`, and `start` for a horizontal jump)
/// and to identify the exact cell to highlight while it's the active match.
#[derive(Debug, Clone)]
pub enum SearchMatch {
    Channel {
        row_idx: usize,
    },
    Program {
        row_idx: usize,
        channel: String,
        start: i64,
    },
}

/// A request (from Search) to open the guide at one airing: scrolled to its
/// channel and start time, and highlighted like a guide search match.
#[derive(Debug, Clone)]
pub struct GuideJump {
    pub channel: String,
    pub start: i64,
    pub title: String,
}

pub struct LiveState {
    pub channels: Loaded<Vec<Channel>>,
    pub guide: Loaded<Vec<GuideProgram>>,
    pub jobs: Loaded<Vec<Job>>,
    pub rules: Loaded<Vec<Rule>>,
    pub recorded: Loaded<HashMap<String, ProgramStatus>>,
    /// Only ever populated when `AppSettings.history_service_url` is set —
    /// past guide slots from the optional companion service, merged into
    /// the same timeline as the live (forward-only) guide fetch so the grid
    /// can scroll back into "yesterday". `Idle` forever (never fetched) when
    /// the setting is unset.
    pub history: Loaded<Vec<GuideProgram>>,
    pub default_padding: Option<(i64, i64)>,
    /// All Channels / HD / SD / Favorites / a genre — matches the official
    /// Channels apps' grid filter row. Intersects with `source_filter`
    /// rather than overriding it, same reasoning as that field's own doc
    /// comment: picking a category and a source shows channels in both,
    /// not one silently replacing the other.
    pub category_filter: LiveCategory,
    /// `(source_name, source_id)` — keyed on both, not just the name, since
    /// two physically distinct sources can share an identical `source_name`
    /// (confirmed via the real API: two separate HDHomeRun tuners both
    /// report `source_name: "HDHomeRun QUATRO"`, distinguished only by
    /// `source_id`, e.g. `"1072197B"` vs `"10705F3B"`) — grouping by name
    /// alone would silently merge them into one dropdown entry covering
    /// both devices' channels.
    pub source_filter: Option<(String, Option<String>)>,
    pub sort: LiveSort,
    pub search: String,
    /// Every channel/program hit for the current `search` text, in grid
    /// (row) order — populated on submit, cycled through (without
    /// recomputing) by the toolbar's ◀/▶ buttons.
    pub search_matches: Vec<SearchMatch>,
    pub search_match_idx: usize,
    /// Set once a submitted search finds no matching channel or future
    /// program, so the toolbar can show a brief "No match" instead of
    /// silently doing nothing.
    pub search_no_match: bool,
    /// One-shot scroll targets applied by the next frame's grid render, then
    /// cleared — set by a successful search (channel and/or program match)
    /// so the grid jumps there without needing real drag/scroll input.
    pub pending_scroll_x: Option<f32>,
    pub pending_scroll_y: Option<f32>,
    /// Recomputed fresh every frame by `dedupe()` — channel numbers where
    /// two or more sources currently report genuinely different names for
    /// what's being shown as a single row (confirmed cause: two HDHomeRun
    /// tuners scanning the same physical channel under different names).
    /// Drives a warning banner; empty (the common case) once every
    /// affected tuner has been rescanned.
    pub channel_name_conflicts: Vec<(String, Vec<String>)>,
    pub dialog: Option<RecordDialogState>,
    /// Set when the user clicks a currently-airing slot that also has an
    /// active in-progress recording — offers a choice between joining the
    /// live tune and playing the recording that's already being written,
    /// instead of assuming one or the other.
    pub play_choice: Option<PlayChoiceState>,
    /// Set once the timeline has been auto-scrolled to "now" after a guide
    /// load — without this it opens scrolled to the grid's leftmost edge
    /// (whichever channel happens to have the earliest currently-known
    /// program, often well before "now"), forcing a manual scroll just to
    /// see anything current. Reset to `false` whenever the guide reloads, or
    /// by the toolbar's "Now" button to re-center on demand.
    pub scrolled_to_now: bool,
    /// The timeline `origin` and horizontal scroll offset from the last
    /// rendered frame. `origin` is the earliest loaded program start, so it
    /// moves earlier as the guide, then guide history, finish loading — and
    /// the same pixel offset would then point at an earlier time, visibly
    /// jumping the grid away from "now" just after first display. Tracking
    /// both lets the next frame shift the offset by the same amount.
    pub timeline_anchor: Option<(i64, f32)>,
    /// Set by Search; applied once channels and the guide have loaded.
    pub jump_to: Option<GuideJump>,
    /// Which day the guide shows: 0 is today, up to `GUIDE_DAYS - 1`.
    /// Changing it clears `guide` so the app fetches that day.
    pub day: u32,
    /// Keyboard cursor; `None` until the first guide key.
    pub cursor: Option<GuideCursor>,
    /// Scroll-into-view request for the cursor cell, cleared once honoured.
    pub reveal: Reveal,
}

impl Default for LiveState {
    fn default() -> Self {
        Self {
            channels: Loaded::Idle,
            guide: Loaded::Idle,
            jobs: Loaded::Idle,
            rules: Loaded::Idle,
            recorded: Loaded::Idle,
            history: Loaded::Idle,
            default_padding: None,
            category_filter: LiveCategory::All,
            source_filter: None,
            sort: LiveSort::Number,
            search: String::new(),
            search_matches: Vec::new(),
            search_match_idx: 0,
            search_no_match: false,
            channel_name_conflicts: Vec::new(),
            pending_scroll_x: None,
            pending_scroll_y: None,
            dialog: None,
            play_choice: None,
            scrolled_to_now: false,
            timeline_anchor: None,
            jump_to: None,
            day: 0,
            cursor: None,
            reveal: Reveal::None,
        }
    }
}

pub struct PlayChoiceState {
    pub channel: Channel,
    pub file_id: String,
    pub title: String,
}

/// Normalizes away whitespace differences, not just case — confirmed a
/// real, not hypothetical, gap: the same physical channel appeared under
/// this account as both "Diya TV" and "DiyaTV" (same number, same station,
/// identical programming), which a case-only key doesn't catch, producing
/// two duplicate rows in the guide grid instead of one.
/// ATSC channel numbers are "major.minor" (e.g. "16.1", "16.10" are two
/// *different* sub-channels of major channel 16, not the same channel
/// written two ways) — parsing the whole string as one `f64` collapses
/// them to the identical value 16.1, confirmed as the actual cause of a
/// reported "two channels alternating" flicker: with the sort keys tied,
/// which one landed first depended on `dedupe()`'s `HashMap` iteration
/// order, which is re-randomized every frame. Parsing major/minor as
/// separate integers keeps them distinct and orders them correctly.
fn parse_channel_number(s: &str) -> (u32, u32) {
    let mut parts = s.splitn(2, '.');
    let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (major, minor)
}

/// Whitespace- and case-insensitive — confirmed a real, not hypothetical,
/// gap: the same physical channel appeared under this account as both
/// "Diya TV" and "DiyaTV" (same number, same station, identical
/// programming), which a case-only comparison doesn't catch.
fn normalize_name(name: &str) -> String {
    name.chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// favorited(+4) + has-logo(+2) + HD(+1), same weighting as the old app.
fn priority(c: &Channel) -> i32 {
    let mut p = 0;
    if c.favorited {
        p += 4;
    }
    if c.logo_url.is_some() {
        p += 2;
    }
    if c.hd {
        p += 1;
    }
    p
}

/// Result of [`dedupe`]: the collapsed row list, plus any channel numbers
/// where two or more sources reported genuinely different names for what
/// this treated as the same channel.
struct DedupeResult {
    channels: Vec<Channel>,
    /// `(channel number, distinct names seen)` — confirmed a real,
    /// recurring cause, not a one-off: two HDHomeRun tuners scanning the
    /// same physical channel under different names (e.g. one tuner's scan
    /// picked up a slightly different station label than the other's for
    /// the identical broadcast). The underlying fix is on the tuner side
    /// (rescanning), which this app has no way to trigger — so the best it
    /// can do is stop the resulting flicker and tell the user why.
    name_conflicts: Vec<(String, Vec<String>)>,
}

/// Collapses channels sharing the same *number* across multiple sources to
/// a single row — only applied for All/Favorites filters, matching the old
/// app (a specific-source filter shows that source's exact list, undeduped).
///
/// Keyed on number alone, not number+name: two sources can legitimately
/// disagree on a channel's *name* while it's still the same physical
/// channel (confirmed via a real report — two HDHomeRun tuners scanning the
/// same channel under different names), and the previous number+name key
/// left both rows in the list, tied under the Number sort, which produced
/// the exact same `HashMap`-iteration-order flicker already root-caused
/// twice before elsewhere in this file — just via a different data
/// mismatch this time, not a sort bug. When two entries for the same number
/// have the same name (allowing for whitespace/case), the existing
/// priority-based tie-break still applies (the legitimate "prefer the
/// favorited/logoed/HD source" case). When their names genuinely differ,
/// priority is ignored entirely and the first one encountered wins — the
/// user's explicit call, since there's no principled way to prefer one
/// tuner's mis-scanned name over another's — and the number is recorded in
/// `name_conflicts` so the caller can warn about it.
fn dedupe(channels: &[&Channel]) -> DedupeResult {
    let mut best: HashMap<String, Channel> = HashMap::new();
    let mut names_seen: HashMap<String, Vec<String>> = HashMap::new();

    for &c in channels {
        let number = c.number.clone();
        let norm = normalize_name(&c.name);

        let names = names_seen.entry(number.clone()).or_default();
        if !names.iter().any(|n| normalize_name(n) == norm) {
            names.push(c.name.clone());
        }

        match best.get(&number) {
            None => {
                best.insert(number, c.clone());
            }
            Some(existing) => {
                if normalize_name(&existing.name) == norm {
                    let (existing_p, new_p) = (priority(existing), priority(c));
                    let replace = new_p > existing_p
                        || (new_p == existing_p
                            && c.source_name.as_deref().unwrap_or("")
                                < existing.source_name.as_deref().unwrap_or(""));
                    if replace {
                        best.insert(number, c.clone());
                    }
                }
                // Else: genuinely different name for the same number —
                // keep whichever is already in `best` (the first one
                // encountered); `names_seen` above already recorded the
                // conflict.
            }
        }
    }

    // Sorted by channel number, not left in `HashMap` iteration order — this
    // only drives a warning message's text, not click identity, so it can't
    // cause the click/row flicker bug the number-only key above already
    // guards against, but an unsorted order would still make the message's
    // channel list visibly reorder itself frame to frame.
    let mut name_conflicts: Vec<(String, Vec<String>)> = names_seen
        .into_iter()
        .filter(|(_, names)| names.len() > 1)
        .collect();
    name_conflicts.sort_by_key(|(number, _)| parse_channel_number(number));
    DedupeResult {
        channels: best.into_values().collect(),
        name_conflicts,
    }
}

/// Channels with no guide data at all (e.g. local camera/RTSP sources with
/// no TMS station mapping — confirmed a real, not hypothetical, case: the
/// account this was tested against has several) would otherwise render as
/// a totally blank, unclickable row. Synthesizes contiguous 1-hour
/// placeholder slots instead, so the channel can still be tuned live (the
/// "now" slot) or booked for a plain 1-hour recording (future slots) the
/// same way every other row works — no special-cased render/click logic
/// needed, these just flow through the normal program-block path.
fn synthetic_blocks(channel: &Channel, origin: i64, window_secs: i64) -> Vec<GuideProgram> {
    let mut out = Vec::new();
    let mut t = origin - (origin % 3600);
    let end = origin + window_secs;
    while t < end {
        out.push(GuideProgram {
            channel: channel.number.clone(),
            start: t,
            stop: t + 3600,
            title: format!("{} (1 hour)", channel.name),
            desc: None,
            categories: Vec::new(),
            image: None,
            series_id: None,
            program_id: None,
            is_new: false,
        });
        t += 3600;
    }
    out
}

pub fn format_time(unix: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_opt(unix, 0)
        .single()
        .map(|dt| dt.format("%-I:%M %p").to_string())
        .unwrap_or_default()
}

fn format_hour_tick(unix: i64) -> String {
    use chrono::{Local, TimeZone};
    Local
        .timestamp_opt(unix, 0)
        .single()
        .map(|dt| dt.format("%-I:%M").to_string())
        .unwrap_or_default()
}

/// Filter chip: unselected is `raised` with dim text, selected is the
/// selection fill with accent text.
fn chip(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let p = palette();
    let font = egui::TextStyle::Small.resolve(ui.style());
    let color = if selected { p.accent } else { p.fg_dim };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, color);
    let size = galley.size() + egui::vec2(16.0, 8.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    if ui.is_rect_visible(rect) {
        let fill = if selected {
            p.selection
        } else if resp.hovered() {
            theme::mix(p.raised, p.fg, 0.08)
        } else {
            p.raised
        };
        ui.painter().rect_filled(rect, theme::small_radius(), fill);
        ui.painter()
            .galley(rect.center() - galley.size() * 0.5, galley, color);
    }
    resp
}

#[derive(Default)]
struct SearchOut {
    submitted: bool,
    next: bool,
    prev: bool,
    focus: bool,
    lost_focus: bool,
}

/// The guide search controls, added right-to-left (so call inside a
/// right-to-left layout): go button, field, then match counter and steppers.
/// `width` is the field's width, or `None` to fill what is left.
fn search_controls(
    ui: &mut egui::Ui,
    text: &mut String,
    match_pos: (usize, usize),
    no_match: bool,
    width: Option<f32>,
    request_focus: bool,
    out: &mut SearchOut,
) {
    let p = palette();
    let has_matches = match_pos.1 > 0;
    // Order matters: widgets are added from the right edge inwards.
    let go_clicked = kit::icon_button(ui, kit::icon::SEARCH, "Search").clicked();
    ui.add_enabled_ui(has_matches, |ui| {
        if kit::icon_button(ui, kit::icon::CHEVRON_RIGHT, "Next match").clicked() {
            out.next = true;
        }
        if kit::icon_button(ui, kit::icon::CHEVRON_LEFT, "Previous match").clicked() {
            out.prev = true;
        }
    });
    if has_matches {
        ui.label(
            RichText::new(format!("{} of {}", match_pos.0 + 1, match_pos.1))
                .small()
                .color(p.fg_dim),
        );
    }
    if no_match {
        ui.label(RichText::new("No matches").small().color(p.danger));
    }
    let w = width.unwrap_or_else(|| (ui.available_width() - 8.0).max(80.0));
    let resp = ui.add(
        egui::TextEdit::singleline(text)
            .hint_text("Search channel or program…")
            .desired_width(w),
    );
    if request_focus || out.focus {
        resp.request_focus();
    }
    if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        resp.surrender_focus();
    }
    if resp.lost_focus() {
        out.lost_focus = true;
    }
    if go_clicked || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
        out.submitted = true;
    }
}

pub enum LiveAction {
    None,
    Play(Channel),
    /// Series content needs a real lookup (`api::guide::fetch_series_airings`)
    /// to get the exact native `Airing` object a job/rule creation call
    /// needs — the only case this screen can't finish synchronously, so it's
    /// handed back to `App` (which owns the async runtime) to fulfil.
    LookupSeriesAiring {
        series_id: String,
        channel: String,
        time: i64,
    },
    Dialog(DialogAction),
    /// A past, recorded guide slot was clicked — `App` fetches the actual
    /// `Recording` by file id and navigates to it.
    OpenPastRecording {
        file_id: String,
        has_pass: bool,
    },
    /// The user chose "Play Recording" from `PlayChoiceState` — `App`
    /// fetches the in-progress `Recording` and starts playing it directly
    /// (unlike `OpenPastRecording`, which navigates to a detail screen;
    /// here the clicked slot is airing *now*, so the natural action is to
    /// just start watching, the same as clicking any other recording).
    PlayRecording {
        file_id: String,
    },
}

pub fn show(
    ui: &mut egui::Ui,
    state: &mut LiveState,
    show_hidden: bool,
    server_url: &str,
    channel_genres: &ChannelGenres,
    server_id: &str,
) -> LiveAction {
    let mut action = LiveAction::None;

    let channels = match &state.channels {
        Loaded::Idle | Loaded::Loading => {
            kit::page_header(ui, "Live", |_| {});
            kit::empty_state(ui, kit::icon::LIVE, "Loading channels…", "");
            return LiveAction::None;
        }
        Loaded::Err(e) => {
            kit::page_header(ui, "Live", |_| {});
            let message = format!("Couldn't load channels: {e}");
            if kit::error_state(ui, &message, true) {
                state.channels = Loaded::Idle;
            }
            return LiveAction::None;
        }
        Loaded::Ready(c) => c,
    };

    // Encrypted (DRM-locked) channels can never actually play, so they're
    // suppressed alongside explicitly-hidden ones and surfaced under the
    // same "show hidden channels" toggle rather than a separate setting.
    let unhidden: Vec<&Channel> = channels
        .iter()
        .filter(|c| show_hidden || (!c.hidden && !c.encrypted))
        .collect();

    // Distinct (name, id) pairs, not just distinct names — see
    // `LiveState::source_filter`'s doc comment for why. `name_counts`
    // then lets the dropdown only show the disambiguating id when a name
    // genuinely has more than one distinct source behind it, rather than
    // cluttering every single-source entry with an id nobody needs to see.
    let mut sources: Vec<(&str, Option<&str>)> = unhidden
        .iter()
        .filter_map(|c| {
            c.source_name
                .as_deref()
                .map(|name| (name, c.source_id.as_deref()))
        })
        .collect();
    sources.sort_unstable();
    sources.dedup();
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    for (name, _) in &sources {
        *name_counts.entry(name).or_insert(0) += 1;
    }
    let source_label_for = |name: &str, id: Option<&str>| -> String {
        if name_counts.get(name).copied().unwrap_or(0) > 1 {
            format!("{name} ({})", id.unwrap_or("?"))
        } else {
            name.to_string()
        }
    };

    let p = palette();
    let ctx = ui.ctx().clone();
    let class = layout::width_class(&ctx);
    let compact = class == WidthClass::Compact;
    let (col_w, ppm) = metrics(class);
    // The popups are modal: while one is open the grid's keys stay off. Set
    // before reading keys (the shell resets the flag each frame).
    if state.dialog.is_some() || state.play_choice.is_some() {
        nav::set_modal_open(&ctx, true);
    }
    let key = guide_key(&ctx);
    let day_key = match key {
        Some(GuideKey::Day(d)) => d,
        _ => 0,
    };
    let focus_search = nav::take_search_focus(&ctx);
    let search_open_id = egui::Id::new("live_search_open");
    let mut search_open: bool = ctx.data(|d| d.get_temp(search_open_id)).unwrap_or(false);
    if focus_search {
        search_open = true;
    }
    let mut out = SearchOut::default();
    let match_pos = (state.search_match_idx, state.search_matches.len());
    let mut refresh = false;
    kit::page_header(ui, "Live", |ui| {
        // Right-to-left: the first control added sits at the far right.
        if kit::icon_button(ui, kit::icon::REFRESH, "Refresh guide").clicked() {
            refresh = true;
        }
        let mut day = state.day;
        if day_key != 0 {
            day = (day as i32 + day_key).clamp(0, GUIDE_DAYS as i32 - 1) as u32;
        }
        let now_clicked = if compact {
            kit::icon_button(ui, kit::icon::GUIDE, "Jump to now").clicked()
        } else {
            kit::button(ui, Some(kit::icon::GUIDE), "Now").clicked()
        };
        if now_clicked || matches!(key, Some(GuideKey::Now)) {
            day = 0;
            state.scrolled_to_now = false;
            if now_clicked {
                state.pending_scroll_y = Some(0.0);
            }
        }
        ui.add_enabled_ui(day + 1 < GUIDE_DAYS, |ui| {
            if kit::icon_button(ui, kit::icon::CHEVRON_RIGHT, "Next day").clicked() {
                day += 1;
            }
        });
        let mut combo = egui::ComboBox::from_id_salt("live_guide_day").selected_text(format!(
            "{}  {}",
            kit::icon::CALENDAR,
            day_label(day)
        ));
        if compact {
            combo = combo.width(96.0);
        }
        combo.show_ui(ui, |ui| {
            for d in 0..GUIDE_DAYS {
                ui.selectable_value(&mut day, d, day_label(d));
            }
        });
        ui.add_enabled_ui(day > 0, |ui| {
            if kit::icon_button(ui, kit::icon::CHEVRON_LEFT, "Previous day").clicked() {
                day -= 1;
            }
        });
        if day != state.day {
            state.day = day;
            // Refetched for the new day by the app; the timeline then opens
            // at that day's start (or "now", for today).
            state.guide = Loaded::Idle;
            state.scrolled_to_now = false;
            state.timeline_anchor = None;
            state.search_matches.clear();
            state.search_no_match = false;
            if let Some(c) = state.cursor.as_mut() {
                c.time = day_start(day).unwrap_or_else(|| chrono::Utc::now().timestamp());
            }
            state.reveal = Reveal::None;
        }

        if matches!(state.guide, Loaded::Loading) {
            if !compact {
                ui.label(RichText::new("Loading guide…").color(p.fg_dim));
            }
            ui.spinner();
        }

        if compact {
            // Collapsed to an icon; the field gets its own row below.
            if kit::icon_button(ui, kit::icon::SEARCH, "Search the guide (/)").clicked() {
                search_open = !search_open;
                if search_open {
                    out.focus = true;
                }
            }
        } else {
            ui.add_space(12.0);
            let width = if class == WidthClass::Wide {
                200.0
            } else {
                150.0
            };
            search_controls(
                ui,
                &mut state.search,
                match_pos,
                state.search_no_match,
                Some(width),
                focus_search,
                &mut out,
            );
        }
    });
    if compact && (search_open || !state.search.is_empty() || state.search_no_match) {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                search_controls(
                    ui,
                    &mut state.search,
                    match_pos,
                    state.search_no_match,
                    None,
                    focus_search || out.focus,
                    &mut out,
                );
            });
        });
        ui.add_space(4.0);
        // A closed, empty field goes back to the icon.
        if search_open && out.lost_focus && state.search.is_empty() && !focus_search {
            search_open = false;
        }
    }
    ctx.data_mut(|d| d.insert_temp(search_open_id, search_open));
    let search_submitted = out.submitted;
    let search_next = out.next;
    let search_prev = out.prev;

    // Filter chips, then source and sort. Compact: one scrolling strip.
    ui.add_space(6.0);
    let mut draw_filters = |ui: &mut egui::Ui| {
        for cat in LiveCategory::ALL {
            if chip(ui, cat.label(), state.category_filter == cat).clicked() {
                state.category_filter = cat;
            }
        }
        ui.add_space(8.0);
        let source_label = state
            .source_filter
            .as_ref()
            .map(|(name, id)| source_label_for(name, id.as_deref()))
            .unwrap_or_else(|| "All sources".to_string());
        egui::ComboBox::from_id_salt("live_source_filter")
            .selected_text(source_label)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(state.source_filter.is_none(), "All sources")
                    .clicked()
                {
                    state.source_filter = None;
                }
                for (name, id) in &sources {
                    let selected = state
                        .source_filter
                        .as_ref()
                        .map(|(n, i)| (n.as_str(), i.as_deref()))
                        == Some((*name, *id));
                    if ui
                        .selectable_label(selected, source_label_for(name, *id))
                        .clicked()
                    {
                        state.source_filter = Some((name.to_string(), id.map(str::to_string)));
                    }
                }
            });
        egui::ComboBox::from_id_salt("live_sort")
            .selected_text(match state.sort {
                LiveSort::Number => "Sort by number",
                LiveSort::Alphabetical => "Sort A to Z",
            })
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(state.sort == LiveSort::Number, "Number")
                    .clicked()
                {
                    state.sort = LiveSort::Number;
                }
                if ui
                    .selectable_label(state.sort == LiveSort::Alphabetical, "A to Z")
                    .clicked()
                {
                    state.sort = LiveSort::Alphabetical;
                }
            });
    };
    if compact {
        egui::ScrollArea::horizontal()
            .id_salt("live_filters")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| draw_filters(ui));
            });
    } else {
        ui.horizontal_wrapped(|ui| draw_filters(ui));
    }
    ui.add_space(6.0);

    if let Loaded::Err(e) = &state.guide {
        let msg = format!("Couldn't load the guide: {e}. Check the connection, then try again.");
        let mut retry = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{}  {msg}", kit::icon::ERROR)).color(p.danger));
            retry = kit::button(ui, Some(kit::icon::REFRESH), "Try again").clicked();
        });
        refresh |= retry;
        ui.add_space(4.0);
    }
    if refresh {
        state.guide = Loaded::Idle;
        state.jobs = Loaded::Idle;
        state.rules = Loaded::Idle;
        state.recorded = Loaded::Idle;
        state.history = Loaded::Idle;
        state.scrolled_to_now = false;
    }

    let now = chrono::Utc::now().timestamp();
    // Where the timeline opens: now for today, midnight for a later day.
    let focus = day_start(state.day).unwrap_or(now);

    // A jump from Search must land on the channel's row, so clear any
    // category or source filter that could hide it.
    if state.jump_to.is_some() {
        state.category_filter = LiveCategory::All;
        state.source_filter = None;
    }

    let filtered: Vec<&Channel> = unhidden
        .iter()
        .filter(|c| {
            let assigned_genre = channel_genres.get(server_id, &c.number);
            if !state.category_filter.matches(c, assigned_genre) {
                return false;
            }
            if let Some((name, id)) = &state.source_filter {
                if c.source_name.as_deref() != Some(name.as_str())
                    || c.source_id.as_deref() != id.as_deref()
                {
                    return false;
                }
            }
            true
        })
        .copied()
        .collect();

    let mut rows: Vec<Channel> = if state.source_filter.is_some() {
        state.channel_name_conflicts.clear();
        filtered.into_iter().cloned().collect()
    } else {
        let result = dedupe(&filtered);
        state.channel_name_conflicts = result.name_conflicts;
        result.channels
    };

    // `dedupe()` collects out of a `HashMap`, whose iteration order is
    // re-randomized on every fresh build (a new instance each frame) — a
    // real, confirmed source of flicker for any two rows that tie under
    // the active sort key, since which one lands first would otherwise
    // depend on that frame's arbitrary hash order. `id` is unique and
    // stable, so appending it as a last-resort tiebreaker to *both* sort
    // modes makes the row order fully deterministic regardless of ties.
    match state.sort {
        LiveSort::Number => rows.sort_by(|a, b| {
            parse_channel_number(&a.number)
                .cmp(&parse_channel_number(&b.number))
                .then_with(|| a.id.cmp(&b.id))
        }),
        LiveSort::Alphabetical => rows.sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        }),
    }

    if !state.channel_name_conflicts.is_empty() {
        let numbers = state
            .channel_name_conflicts
            .iter()
            .map(|(number, names)| format!("{number} ({})", names.join(" / ")))
            .collect::<Vec<_>>()
            .join(", ");
        ui.label(
            RichText::new(format!(
                "{}  Channel{} {numbers} {} showing under conflicting names from different tuners. Your HDHomeRun tuners likely need to rescan channels.",
                kit::icon::WARNING,
                if state.channel_name_conflicts.len() == 1 { "" } else { "s" },
                if state.channel_name_conflicts.len() == 1 { "is" } else { "are" },
            ))
            .color(p.warn),
        );
        ui.add_space(4.0);
    }

    let guide_ready = matches!(state.guide, Loaded::Ready(_));

    // Active-job slots and passed series, precomputed once per frame rather
    // than rescanned per grid cell (~150 rows x ~20 programs each).
    let active_job_slots: HashSet<(String, i64)> = match &state.jobs {
        Loaded::Ready(jobs) => jobs
            .iter()
            .filter(|j| j.is_active())
            .flat_map(|j| {
                let mut keys = Vec::new();
                if !j.channel.is_empty() {
                    keys.push((j.channel.clone(), j.time));
                }
                for c in &j.channels {
                    keys.push((c.clone(), j.time));
                }
                keys
            })
            .collect(),
        _ => HashSet::new(),
    };
    // Non-empty `FileID`s only — confirmed via `curl` that `/dvr/jobs`
    // populates this once a job has actually started writing a file, empty
    // for ones still in the future. Keyed the same way as
    // `active_job_slots` (channel+time), used when the user clicks a
    // currently-airing slot to offer "play the in-progress recording" as
    // an alternative to joining the live tune.
    let active_job_file_id: HashMap<(String, i64), String> = match &state.jobs {
        Loaded::Ready(jobs) => jobs
            .iter()
            .filter(|j| j.is_active() && !j.file_id.is_empty())
            .flat_map(|j| {
                let mut keys = Vec::new();
                if !j.channel.is_empty() {
                    keys.push(((j.channel.clone(), j.time), j.file_id.clone()));
                }
                for c in &j.channels {
                    keys.push(((c.clone(), j.time), j.file_id.clone()));
                }
                keys
            })
            .collect(),
        _ => HashMap::new(),
    };
    let passed_series: HashSet<&str> = match &state.rules {
        Loaded::Ready(rules) => rules.iter().filter_map(|r| r.series_id()).collect(),
        _ => HashSet::new(),
    };
    let empty_recorded: HashMap<String, ProgramStatus> = HashMap::new();
    let recorded: &HashMap<String, ProgramStatus> = match &state.recorded {
        Loaded::Ready(m) => m,
        _ => &empty_recorded,
    };

    let guide: &[GuideProgram] = match &state.guide {
        Loaded::Ready(g) => g,
        _ => &[],
    };
    // Guide history covers the past, so it only belongs on today's
    // timeline — merged into a later day it would stretch the grid back
    // across every day in between.
    let history: &[GuideProgram] = match &state.history {
        Loaded::Ready(h) if state.day == 0 => h,
        _ => &[],
    };

    // Merge live (forward-only) and history (past) slots into one map keyed
    // by (channel, start) — inserting history first so the live fetch wins
    // on the rare occasion both cover the same still-current slot, since
    // it's the more authoritative/fresher of the two.
    let mut merged: HashMap<(&str, i64), &GuideProgram> = HashMap::new();
    for p in history {
        merged.insert((p.channel.as_str(), p.start), p);
    }
    for p in guide {
        merged.insert((p.channel.as_str(), p.start), p);
    }

    // A later day starts at its own midnight. Its fetch also returns the
    // programs already in progress then (up to a few hours earlier), which
    // would otherwise let the timeline scroll back into the previous
    // evening. They start at the left edge instead (`x0` below is clamped
    // to the timeline's start), title included. Each later
    // day is fetched on its own rather than all being kept: the index below
    // is rebuilt every frame, so two weeks of programs would cost about
    // 14 times as much per frame as one day.
    let origin = if state.day > 0 {
        focus
    } else {
        merged.values().map(|p| p.start).min().unwrap_or(focus)
    };
    // Out to the last loaded program's end, not just the fetch window: the
    // guide returns every program that *starts* within its window, and
    // long ones run past it (by nearly 9 hours on a real DVR). Ending the
    // timeline at the window cut those cells off, and a search jump to one
    // landed at the very edge of the scroll range.
    let window_end = merged
        .values()
        .map(|p| p.stop)
        .max()
        .unwrap_or(focus)
        .max(focus + GUIDE_DURATION_SECS as i64);

    let mut programs_by_channel: HashMap<&str, Vec<&GuideProgram>> = HashMap::new();
    for p in merged.values() {
        programs_by_channel
            .entry(p.channel.as_str())
            .or_default()
            .push(p);
    }
    // `merged.values()` iterates in `HashMap`'s randomized-per-instance
    // order — since this whole map is rebuilt fresh every frame, that order
    // is *not* stable across frames even with identical input. Each click
    // region's widget id is built from its position within this per-channel
    // Vec (`(row_idx, prog_idx)`), and egui's click detection tracks a
    // press-then-release across frames by that id — so an unstable order
    // here meant the id occupying a given screen rect could differ between
    // the press frame and the release frame, letting a single click land on
    // whichever program happened to reshuffle into that slot, confirmed as
    // the actual cause of a reported "same click, different program every
    // time" bug. Sorting by start time makes the order (and therefore every
    // id) deterministic across frames regardless of hash-map randomness.
    for progs in programs_by_channel.values_mut() {
        progs.sort_by_key(|p| p.start);
    }

    let timeline_width = ((window_end - origin).max(0) as f32 / 60.0) * ppm;
    // The ruler now lives outside the vertical scroll (see below, "Excel"
    // frozen-header style), so the scrolled body's own height no longer
    // includes it.
    let body_height = rows.len() as f32 * ROW_HEIGHT;

    let x_for_time = |t: i64| -> f32 { (t - origin) as f32 / 60.0 * ppm };
    // Aligns a timestamp to its nearest *preceding* hour — used for the
    // default/"Now" position and for search jumps alike, so the viewport's
    // left edge lands on (or before) a program's own start instead of some
    // arbitrary offset into the middle of whatever block happens to be
    // there, which was clipping the start of its title off-screen.
    let hour_align = |t: i64| t - t.rem_euclid(3600);

    // Keep the viewport on the same *time* when `origin` moves (see
    // `timeline_anchor`) — unless something else already asked for a
    // specific position this frame.
    if let Some((prev_origin, prev_offset_x)) = state.timeline_anchor {
        if prev_origin != origin && state.pending_scroll_x.is_none() && state.scrolled_to_now {
            // Still sitting where "Now" put it (the offset may have been
            // clamped while little was loaded) — just redo "Now" against
            // the new origin. Otherwise the user has scrolled: keep their
            // time in view.
            let prev_now_x = ((hour_align(focus) - prev_origin) as f32 / 60.0 * ppm).max(0.0);
            if (prev_offset_x - prev_now_x).abs() < 1.0 {
                state.scrolled_to_now = false;
            } else {
                let shift = (prev_origin - origin) as f32 / 60.0 * ppm;
                state.pending_scroll_x = Some((prev_offset_x + shift).max(0.0));
            }
        }
    }

    // Search "positions the guide at a matching channel or program" rather
    // than filtering rows out (unlike Clicker's own search, which hides
    // non-matching rows) — a channel-number/name match wins outright over a
    // program match on the same row; failing that, the soonest future-only
    // program title match. Past programs are never matched, per the user's
    // explicit "future only". Every hit across the whole grid is collected
    // (not just the first) so ◀/▶ can step through them.
    if search_submitted {
        state.search_matches.clear();
        state.search_match_idx = 0;
        state.search_no_match = false;
        let needle = state.search.trim().to_lowercase();
        if !needle.is_empty() {
            for (idx, c) in rows.iter().enumerate() {
                if c.number.to_lowercase().contains(&needle)
                    || c.name.to_lowercase().contains(&needle)
                {
                    state
                        .search_matches
                        .push(SearchMatch::Channel { row_idx: idx });
                    continue;
                }
                if let Some(progs) = programs_by_channel.get(c.number.as_str()) {
                    if let Some(p) = progs
                        .iter()
                        .filter(|p| p.start > now && p.title.to_lowercase().contains(&needle))
                        .min_by_key(|p| p.start)
                    {
                        state.search_matches.push(SearchMatch::Program {
                            row_idx: idx,
                            channel: c.number.clone(),
                            start: p.start,
                        });
                    }
                }
            }
            state.search_no_match = state.search_matches.is_empty();
        }
    }

    // A jump from Search becomes a one-hit guide search for that airing, so
    // it scrolls and highlights exactly as a guide search match does. Waits
    // for the rows and the guide; `scrolled_to_now` is set so the first
    // "Now" positioning doesn't override it on the next frame.
    let mut jumped = false;
    if !rows.is_empty() && matches!(state.guide, Loaded::Ready(_)) {
        if let Some(jump) = state.jump_to.take() {
            state.search = jump.title.clone();
            state.search_matches.clear();
            state.search_match_idx = 0;
            match rows.iter().position(|c| c.number == jump.channel) {
                Some(row_idx) => {
                    state.search_matches.push(SearchMatch::Program {
                        row_idx,
                        channel: jump.channel,
                        start: jump.start,
                    });
                    state.search_no_match = false;
                    state.scrolled_to_now = true;
                    jumped = true;
                }
                None => state.search_no_match = true,
            }
        }
    }

    if (search_next || search_prev) && !state.search_matches.is_empty() {
        let len = state.search_matches.len();
        state.search_match_idx = if search_next {
            (state.search_match_idx + 1) % len
        } else {
            (state.search_match_idx + len - 1) % len
        };
    }

    if search_submitted || search_next || search_prev || jumped {
        if let Some(m) = state.search_matches.get(state.search_match_idx).cloned() {
            match m {
                SearchMatch::Channel { row_idx } => {
                    // No `RULER_HEIGHT` offset here — the ruler now lives
                    // outside the vertical scroll entirely (see the sticky
                    // header below), so row 0 sits at y=0 in this content,
                    // not y=RULER_HEIGHT.
                    state.pending_scroll_y = Some((row_idx as f32 * ROW_HEIGHT - 8.0).max(0.0));
                }
                SearchMatch::Program { row_idx, start, .. } => {
                    state.pending_scroll_y = Some((row_idx as f32 * ROW_HEIGHT - 8.0).max(0.0));
                    state.pending_scroll_x = Some(x_for_time(hour_align(start)).max(0.0));
                }
            }
        }
    }

    let current_match: Option<SearchMatch> =
        state.search_matches.get(state.search_match_idx).cloned();

    // Keyboard cursor: one program cell, found by row and time. Programs per
    // row are built once here (the grid draws from the same lists).
    let row_progs: Vec<Vec<GuideProgram>> = rows
        .iter()
        .map(|chan| match programs_by_channel.get(chan.number.as_str()) {
            Some(ps) if !ps.is_empty() => ps.iter().map(|p| (*p).clone()).collect(),
            // Starts at "now", not `origin` — `origin` can reach back a full
            // day via the history merge, and a channel with no real data of
            // its own shouldn't grow a day of fake past placeholders.
            _ => synthetic_blocks(chan, focus, window_end - focus),
        })
        .collect();
    let mut activate: Option<(usize, usize)> = None;
    if rows.is_empty() {
        state.cursor = None;
    } else if let Some(c) = state.cursor.as_mut() {
        c.row = c.row.min(rows.len() - 1);
    }
    if let (true, Some(k)) = (guide_ready && !rows.is_empty(), key) {
        let default_time = day_start(state.day).unwrap_or(now);
        let page = ((((ui.available_height() - RULER_HEIGHT) / ROW_HEIGHT) as isize) - 1).max(1);
        let existing = state.cursor;
        let mut cur = existing.unwrap_or(GuideCursor {
            row: 0,
            time: default_time,
        });
        let mut reveal = Reveal::None;
        let moving = matches!(
            k,
            GuideKey::Row(_)
                | GuideKey::Program(_)
                | GuideKey::Page(_)
                | GuideKey::First
                | GuideKey::Last
                | GuideKey::Now
        );
        if existing.is_none() && moving {
            // The first movement key only shows the cursor (first channel,
            // airing program).
            reveal = Reveal::Cell;
        } else {
            match k {
                GuideKey::Row(d) => {
                    cur.row = step_index(cur.row, rows.len(), d);
                    reveal = Reveal::Row;
                }
                GuideKey::Page(d) => {
                    cur.row = step_index(cur.row, rows.len(), d * page);
                    reveal = Reveal::Row;
                }
                GuideKey::First => {
                    cur.row = 0;
                    reveal = Reveal::Row;
                }
                GuideKey::Last => {
                    cur.row = rows.len() - 1;
                    reveal = Reveal::Row;
                }
                GuideKey::Program(d) => {
                    let progs = &row_progs[cur.row];
                    if let Some(i) = program_at(progs, cur.time) {
                        cur.time = progs[step_index(i, progs.len(), d)].start;
                    }
                    reveal = Reveal::Cell;
                }
                GuideKey::Now => {
                    cur.time = default_time;
                    reveal = Reveal::Cell;
                }
                GuideKey::Detail => {
                    activate = program_at(&row_progs[cur.row], cur.time).map(|i| (cur.row, i));
                }
                GuideKey::Watch => action = LiveAction::Play(rows[cur.row].clone()),
                GuideKey::Day(_) => {}
            }
        }
        state.cursor = Some(cur);
        if reveal != Reveal::None {
            state.reveal = reveal;
        }
    }
    let cursor_prog: Option<(usize, usize)> = if guide_ready {
        state
            .cursor
            .and_then(|c| program_at(row_progs.get(c.row)?, c.time).map(|i| (c.row, i)))
    } else {
        None
    };

    // The time ruler now lives outside the vertical scroll entirely —
    // "Excel"-style frozen header row — rather than scrolling away with the
    // channel list beneath it. Its space is reserved here (a fixed-size
    // strip, painted into later) but its actual content can't be painted
    // yet: the x position of each tick depends on the timeline body's
    // current horizontal scroll offset, which egui only knows once that
    // `ScrollArea` has actually been shown below. So: reserve now, paint
    // after — the two don't overlap on screen, so painting the ruler's
    // content later in the same frame (once the offset is known) is
    // visually identical to painting it "in order" would have been.
    let ruler_slot: Option<(egui::Rect, egui::Painter)> = if guide_ready {
        let (resp, painter) = ui
            .horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // Corner above the channel column.
                let (corner, _) =
                    ui.allocate_exact_size(egui::vec2(col_w, RULER_HEIGHT), egui::Sense::hover());
                ui.painter().rect_filled(corner, 0.0, p.surface);
                ui.painter().hline(
                    corner.x_range(),
                    corner.bottom() - 0.5,
                    egui::Stroke::new(1.0_f32, p.border),
                );
                ui.painter().vline(
                    corner.right() - 0.5,
                    corner.y_range(),
                    egui::Stroke::new(1.0_f32, p.border),
                );
                ui.allocate_painter(
                    egui::vec2(ui.available_width(), RULER_HEIGHT),
                    egui::Sense::hover(),
                )
            })
            .inner;
        Some((resp.rect, painter))
    } else {
        None
    };

    let mut vertical_scroll = egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .id_salt("live_guide_vertical");
    if let Some(y) = state.pending_scroll_y.take() {
        vertical_scroll = vertical_scroll.scroll_offset(egui::vec2(0.0, y));
    }
    let timeline_offset_x: Option<f32> = vertical_scroll
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // Frozen channel column — not wrapped in its own horizontal
                // ScrollArea, so it never scrolls sideways; shares the
                // outer vertical scroll with the timeline so rows stay
                // aligned to it.
                ui.vertical(|ui| {
                    // Zero item spacing — the timeline's row positions are
                    // computed with pure `row_idx * ROW_HEIGHT` pixel math
                    // (no per-row gap), so this column's rows must be laid
                    // out identically or they drift out of alignment.
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(col_w);
                    let logo_bg = p.logo_plate();
                    let line = egui::Stroke::new(1.0_f32, p.border);
                    for (row_idx, c) in rows.iter().enumerate() {
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(col_w, ROW_HEIGHT),
                            egui::Sense::hover(),
                        );
                        if compact {
                            // The column is logo + number only; the name
                            // lives in the tooltip.
                            resp.on_hover_text(&c.name);
                        }
                        let is_match = matches!(&current_match, Some(SearchMatch::Channel { row_idx: r }) if *r == row_idx);
                        ui.painter().rect_filled(rect, 0.0, if is_match { p.selection } else { p.surface });
                        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, line);
                        ui.painter().vline(rect.right() - 0.5, rect.y_range(), line);
                        if is_match {
                            kit::accent_bar(ui.painter(), rect);
                        }

                        // The logo box is always reserved at the same
                        // position and size, so text lines up down the
                        // column whether or not a channel has a logo.
                        let logo_rect = egui::Rect::from_min_size(
                            egui::pos2(rect.left() + 10.0, rect.center().y - LOGO_SIZE / 2.0),
                            egui::vec2(LOGO_SIZE, LOGO_SIZE),
                        );
                        let text_left = logo_rect.right() + 8.0;
                        let small_r = theme::small_radius();
                        if let Some(logo_url) = crate::api::live::channel_logo_url(c, server_url) {
                            // Plate first, so the logo's own transparency
                            // composites on top of it.
                            ui.painter().rect_filled(logo_rect, small_r, logo_bg);
                            // Aspect-correct "contain" rect computed by hand
                            // and painted with `paint_at`, which never
                            // touches Ui layout state (`ui.put` advances the
                            // parent cursor and drifts rows out of
                            // alignment with the timeline).
                            let image = egui::Image::new(logo_url).rounding(small_r).show_loading_spinner(true);
                            let natural_size =
                                image.load_for_size(ui.ctx(), logo_rect.size()).ok().and_then(|t| t.size());
                            let paint_rect = match natural_size {
                                Some(size) if size.x > 0.0 && size.y > 0.0 => {
                                    let scale = (logo_rect.width() / size.x).min(logo_rect.height() / size.y);
                                    egui::Rect::from_center_size(logo_rect.center(), size * scale)
                                }
                                _ => logo_rect,
                            };
                            image.paint_at(ui, paint_rect);
                        }

                        // Name over number. Long names are truncated: the
                        // painter has no clipping of its own and the name
                        // would otherwise overlap the timeline.
                        let avail = (rect.right() - text_left - 8.0).max(0.0);
                        if compact {
                            let num_galley = egui::WidgetText::from(
                                egui::RichText::new(&c.number).color(p.fg_dim),
                            )
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                avail,
                                egui::TextStyle::Small.resolve(ui.style()),
                            );
                            let pos = egui::pos2(
                                text_left,
                                rect.center().y - num_galley.size().y / 2.0,
                            );
                            ui.painter().galley(pos, num_galley, p.fg_dim);
                            continue;
                        }
                        let name = if c.favorited {
                            format!("{} {}", c.name, kit::icon::STAR)
                        } else {
                            c.name.clone()
                        };
                        let name_galley = egui::WidgetText::from(egui::RichText::new(name).color(p.fg))
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                avail,
                                egui::TextStyle::Body.resolve(ui.style()),
                            );
                        let num_galley = egui::WidgetText::from(egui::RichText::new(&c.number).color(p.fg_dim))
                            .into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                avail,
                                egui::TextStyle::Small.resolve(ui.style()),
                            );
                        let total = name_galley.size().y + num_galley.size().y + 1.0;
                        let top = rect.center().y - total / 2.0;
                        let name_h = name_galley.size().y;
                        ui.painter().galley(egui::pos2(text_left, top), name_galley, p.fg);
                        ui.painter()
                            .galley(egui::pos2(text_left, top + name_h + 1.0), num_galley, p.fg_dim);
                    }
                });

                if !guide_ready {
                    ui.vertical(|ui| {
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.spinner();
                            ui.label(RichText::new("Loading guide…").color(p.fg_dim));
                        });
                    });
                    return None;
                }

                let mut timeline_scroll = egui::ScrollArea::horizontal().id_salt("live_guide_timeline");
                if let Some(x) = state.pending_scroll_x.take() {
                    timeline_scroll = timeline_scroll.scroll_offset(egui::vec2(x, 0.0));
                } else if !state.scrolled_to_now {
                    let target_x = x_for_time(hour_align(focus)).max(0.0);
                    timeline_scroll = timeline_scroll.scroll_offset(egui::vec2(target_x, 0.0));
                    state.scrolled_to_now = true;
                }
                let output = timeline_scroll.show(ui, |ui| {
                    let (response, painter) =
                        ui.allocate_painter(egui::vec2(timeline_width, body_height), egui::Sense::hover());
                    let origin_pos = response.rect.min;

                    // The horizontal `ScrollArea` clips its content `Ui` to
                    // the currently-visible viewport (confirmed by reading
                    // `ScrollArea::Prepared::begin`'s `set_clip_rect` call),
                    // so this is the screen-space x of the first visible
                    // instant in the grid — used below to keep a long
                    // block's text readable once scrolled into its middle.
                    let visible_left = ui.clip_rect().left();

                    // Ruler ticks are now painted separately, into the
                    // sticky header strip reserved above (see `ruler_slot`)
                    // — this body no longer draws its own copy of them.

                    for (row_idx, chan) in rows.iter().enumerate() {
                        let row_top = origin_pos.y + row_idx as f32 * ROW_HEIGHT;
                        let programs = &row_progs[row_idx];

                        for (prog_idx, prog) in programs.iter().enumerate() {
                            let x0 = origin_pos.x + x_for_time(prog.start).max(0.0);
                            let x1 = origin_pos.x + x_for_time(prog.stop);
                            // Cells share edges and are separated by 1px
                            // borders. Skipping anything under a pixel wide
                            // also avoids an inverted rect (a short program
                            // once crashed `f32::clamp` with min > max).
                            if x1 - x0 <= 1.0 {
                                continue;
                            }
                            let block_rect = egui::Rect::from_min_max(
                                egui::pos2(x0, row_top),
                                egui::pos2(x1, row_top + ROW_HEIGHT),
                            );

                            let is_past = prog.stop <= now;
                            let is_current = prog.start <= now && now < prog.stop;

                            let status = prog.program_id.as_deref().and_then(|id| recorded.get(id));
                            let recorded_file_id = match status {
                                Some(ProgramStatus::Recorded { file_id }) => Some(file_id.as_str()),
                                _ => None,
                            };
                            let is_recording_now = matches!(status, Some(ProgramStatus::Recording));
                            let is_scheduled = active_job_slots
                                .contains(&(chan.number.clone(), prog.start));
                            let has_pass = prog
                                .series_id
                                .as_deref()
                                .map(|sid| passed_series.contains(sid))
                                .unwrap_or(false);
                            // "Existing" covers both a finished recording
                            // and one still being written (a real file
                            // exists either way) — "scheduled" is a future
                            // job that hasn't started recording yet.
                            let is_existing_recording = recorded_file_id.is_some() || is_recording_now;
                            let is_scheduled_new = is_scheduled && !is_existing_recording;
                            let is_search_highlight = matches!(
                                &current_match,
                                Some(SearchMatch::Program { channel, start, .. })
                                    if channel == &chan.number && *start == prog.start
                            );

                            // Interacted with before painting (not after, as
                            // this used to be structured) so the hover
                            // response can feed back into this block's own
                            // fill color. Every cell gets a response — past,
                            // non-recorded slots use `Sense::hover()` alone
                            // (mouseover highlight without implying they're
                            // clickable), everything else also senses clicks.
                            let interactive = !is_past || recorded_file_id.is_some();
                            let id = ui.make_persistent_id(("guide_block", row_idx, prog_idx));
                            let sense = if interactive { egui::Sense::click() } else { egui::Sense::hover() };
                            let resp = ui.interact(block_rect, id, sense);
                            let hover_t = ui
                                .ctx()
                                .animate_bool_with_time(id.with("hover"), resp.hovered(), 0.1);

                            let mut fill = if is_current { p.selection } else { p.bg };
                            if hover_t > 0.0 && !is_current {
                                fill = mix(fill, p.raised, hover_t);
                            } else if hover_t > 0.0 {
                                fill = mix(fill, p.raised, hover_t * 0.5);
                            }
                            let cell_round = theme::small_radius();
                            painter.rect(
                                block_rect,
                                cell_round,
                                fill,
                                egui::Stroke::new(1.0_f32, p.border),
                            );
                            if is_current {
                                kit::accent_bar(&painter, block_rect);
                            }
                            // The active search match gets an accent outline,
                            // painted last so it wins over hover and tint.
                            if is_search_highlight {
                                painter.rect_stroke(
                                    block_rect.shrink(1.0),
                                    cell_round,
                                    egui::Stroke::new(2.0_f32, p.accent),
                                );
                            }

                            if cursor_prog == Some((row_idx, prog_idx)) {
                                painter.rect_stroke(
                                    block_rect.shrink(1.0),
                                    cell_round,
                                    egui::Stroke::new(2.0_f32, p.accent),
                                );
                                if state.reveal != Reveal::None {
                                    let mut target = block_rect;
                                    let view = ui.clip_rect();
                                    let seen = block_rect.intersect(view);
                                    if state.reveal == Reveal::Row && seen.width() > 1.0 {
                                        target.min.x = seen.min.x;
                                        target.max.x = seen.max.x;
                                    } else {
                                        target.max.x = target.max.x.min(target.min.x + 240.0);
                                    }
                                    ui.scroll_to_rect(target, None);
                                    state.reveal = Reveal::None;
                                }
                            }

                            let text_color = if is_past { p.fg_muted } else { p.fg };
                            let meta_color = if is_past { p.fg_muted } else { p.fg_dim };
                            let title_font = egui::TextStyle::Body.resolve(ui.style());
                            let small_font = egui::TextStyle::Small.resolve(ui.style());

                            // A program that started well before the
                            // current scroll position (a movie, a
                            // multi-hour placeholder block) otherwise has
                            // its title anchored to the block's true start
                            // — off-screen to the left, so nothing readable
                            // shows once scrolled into the block's middle.
                            // Once the true start is more than an hour
                            // before the first visible instant, anchor the
                            // text to the visible edge instead, the same
                            // "sticky label" idiom timeline/gantt UIs use
                            // for wide bars — clamped to the block's own
                            // bounds so it never text overflows past either
                            // edge.
                            let text_left_edge = if visible_left - x0 > 60.0 * ppm {
                                visible_left.clamp(block_rect.left(), block_rect.right())
                            } else {
                                block_rect.left()
                            };
                            let mut title_left = text_left_edge + 8.0;
                            let title_top = block_rect.top() + 6.0;
                            if is_existing_recording || is_scheduled_new {
                                // Painted shapes, not glyphs: a filled dot is
                                // an existing/in-progress recording, a ring
                                // with a dot is a scheduled one.
                                let indicator_center = egui::pos2(
                                    title_left + 4.0,
                                    title_top + title_font.size / 2.0 + 1.0,
                                );
                                if is_existing_recording {
                                    painter.circle_filled(indicator_center, 4.0, p.danger);
                                } else {
                                    painter.circle_stroke(indicator_center, 4.0, egui::Stroke::new(1.3_f32, p.danger));
                                    painter.circle_filled(indicator_center, 1.4, p.danger);
                                }
                                title_left += 12.0;
                            }

                            // One `LayoutJob` so truncation accounts for the
                            // pass star and "new" tag, not just the title.
                            let mut title_job = egui::text::LayoutJob::default();
                            if has_pass && !is_existing_recording && !is_scheduled_new {
                                title_job.append(
                                    &format!("{} ", kit::icon::STAR),
                                    0.0,
                                    egui::TextFormat { font_id: title_font.clone(), color: p.special, ..Default::default() },
                                );
                            }
                            title_job.append(
                                &prog.title,
                                0.0,
                                egui::TextFormat { font_id: title_font.clone(), color: text_color, ..Default::default() },
                            );
                            if prog.is_new {
                                title_job.append(
                                    "  new",
                                    0.0,
                                    egui::TextFormat {
                                        font_id: small_font.clone(),
                                        color: if is_past { p.fg_muted } else { p.info },
                                        ..Default::default()
                                    },
                                );
                            }
                            let title_galley = egui::WidgetText::from(title_job).into_galley(
                                ui,
                                Some(egui::TextWrapMode::Truncate),
                                (block_rect.right() - title_left - 6.0).max(0.0),
                                title_font.clone(),
                            );
                            let title_pos = egui::pos2(title_left, title_top);
                            painter.galley(title_pos, title_galley.clone(), text_color);

                            // Second line: the description when there is one,
                            // else the time range. Only painted if it fits.
                            let line2_x = text_left_edge + 8.0;
                            let line2_y = title_pos.y + title_galley.size().y + 2.0;
                            if line2_y + small_font.size <= block_rect.bottom() {
                                let line2: String = match prog.desc.as_deref().filter(|d| !d.trim().is_empty()) {
                                    Some(d) => d.to_string(),
                                    None => format!("{} to {}", format_time(prog.start), format_time(prog.stop)),
                                };
                                let g = egui::WidgetText::from(line2).into_galley(
                                    ui,
                                    Some(egui::TextWrapMode::Truncate),
                                    (block_rect.right() - line2_x - 6.0).max(0.0),
                                    small_font.clone(),
                                );
                                painter.galley(egui::pos2(line2_x, line2_y), g, meta_color);
                            }

                            // Anything clickable at all — a future/current
                            // slot, or a past slot that was actually
                            // recorded (nothing to do with a past slot that
                            // wasn't, so those stay inert). `resp`/`id` were
                            // already built above (before painting, so the
                            // hover state could feed back into the fill
                            // color) — positional, not content-based: the
                            // guide feed can legitimately list more than one
                            // programme for the same channel+start (a
                            // channel number shared by multiple raw
                            // source/station mappings the XMLTV export
                            // doesn't dedupe), which content-based ids
                            // collided on, confirmed as the cause of a
                            // "First use of widget ID ..." flicker on the
                            // affected rows. `(row_idx, prog_idx)` is unique
                            // by construction regardless of data quality.
                            if interactive {
                                if resp.clicked() || activate == Some((row_idx, prog_idx)) {
                                    if is_past {
                                        if let Some(file_id) = recorded_file_id {
                                            action = LiveAction::OpenPastRecording {
                                                file_id: file_id.to_string(),
                                                has_pass,
                                            };
                                        }
                                    } else if is_current {
                                        let active_file_id = active_job_file_id
                                            .get(&(chan.number.clone(), prog.start))
                                            .cloned();
                                        if let Some(file_id) = active_file_id {
                                            state.play_choice = Some(PlayChoiceState {
                                                channel: chan.clone(),
                                                file_id,
                                                title: prog.title.clone(),
                                            });
                                        } else {
                                            action = LiveAction::Play(chan.clone());
                                        }
                                    } else {
                                        let (pad_start, pad_end) = state.default_padding.unwrap_or((0, 60));
                                        let mut dialog = RecordDialogState::new(
                                            chan.clone(),
                                            (*prog).clone(),
                                            pad_start,
                                            pad_end,
                                        );
                                        dialog.existing_pass = prog
                                            .series_id
                                            .as_deref()
                                            .map(|sid| passed_series.contains(sid))
                                            .unwrap_or(false);
                                        if let Some(series_id) = prog.series_id.clone() {
                                            if !dialog.existing_pass {
                                                action = LiveAction::LookupSeriesAiring {
                                                    series_id,
                                                    channel: chan.number.clone(),
                                                    time: prog.start,
                                                };
                                            } else {
                                                dialog.airing = Loaded::Ready(
                                                    crate::api::guide::build_fallback_airing(prog),
                                                );
                                            }
                                        } else {
                                            dialog.airing =
                                                Loaded::Ready(crate::api::guide::build_fallback_airing(prog));
                                        }
                                        state.dialog = Some(dialog);
                                    }
                                }
                            }
                        }
                    }

                    // "Now" line: the screen's one accent moment, drawn last
                    // so it sits above program blocks.
                    let now_x = origin_pos.x + x_for_time(now);
                    painter.vline(
                        now_x,
                        origin_pos.y..=(origin_pos.y + body_height),
                        egui::Stroke::new(2.0_f32, p.accent),
                    );
                });
                Some(output.state.offset.x)
            })
            .inner
        })
        .inner;
    state.timeline_anchor = timeline_offset_x.map(|x| (origin, x));

    // Now that the timeline body has actually been shown (and reported its
    // real, post-interaction horizontal offset), paint the sticky ruler's
    // content into the strip reserved earlier — see `ruler_slot`'s doc
    // comment for why this has to happen in this order.
    if let (Some((ruler_rect, ruler_painter)), Some(offset_x)) = (ruler_slot, timeline_offset_x) {
        let line = egui::Stroke::new(1.0_f32, p.border);
        ruler_painter.rect_filled(ruler_rect, 0.0, p.surface);
        let small_font = egui::TextStyle::Small.resolve(ui.style());
        let mut t = origin - (origin % 1800);
        while t <= window_end {
            let x = ruler_rect.left() + x_for_time(t) - offset_x;
            if x >= ruler_rect.left() - 1.0 && x <= ruler_rect.right() {
                ruler_painter.vline(x, (ruler_rect.bottom() - 8.0)..=ruler_rect.bottom(), line);
                ruler_painter.text(
                    egui::pos2(x + 4.0, ruler_rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    format_hour_tick(t),
                    small_font.clone(),
                    p.fg_dim,
                );
            }
            t += 1800;
        }
        ruler_painter.hline(ruler_rect.x_range(), ruler_rect.bottom() - 0.5, line);

        // Current-time pill on the accent "now" line.
        let now_x = ruler_rect.left() + x_for_time(now) - offset_x;
        let galley = ruler_painter.layout_no_wrap(format_time(now), small_font, p.on_accent);
        let pill = egui::Rect::from_center_size(
            egui::pos2(now_x, ruler_rect.center().y),
            galley.size() + egui::vec2(12.0, 4.0),
        );
        if pill.left() >= ruler_rect.left() - 1.0 && pill.right() <= ruler_rect.right() + 1.0 {
            ruler_painter.rect_filled(pill, theme::small_radius(), p.accent);
            ruler_painter.galley(pill.center() - galley.size() * 0.5, galley, p.on_accent);
        }
    }

    // The middle of the grid's own display area (this `ui` is the
    // CentralPanel's content `Ui`, unshadowed since the top of this
    // function — its `max_rect()` is the grid area, not the whole window,
    // so a dialog centers relative to what's visible next to the sidebar).
    let grid_center = ui.max_rect().center();

    if let Some(dialog_state) = state.dialog.as_mut() {
        let ctx = ui.ctx().clone();
        match super::guide_dialog::show(&ctx, dialog_state, grid_center) {
            DialogAction::None => {}
            DialogAction::Close => state.dialog = None,
            other => action = LiveAction::Dialog(other),
        }
    }

    if let Some(choice) = &state.play_choice {
        let mut open = true;
        let mut chosen: Option<LiveAction> = None;
        nav::set_modal_open(ui.ctx(), true);
        // Esc closes, Enter watches live (the primary choice).
        let (esc, enter) = ui.ctx().input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        if esc {
            open = false;
        }
        if enter {
            chosen = Some(LiveAction::Play(choice.channel.clone()));
        }
        egui::Window::new(
            RichText::new(&choice.title)
                .font(theme::bold(14.0))
                .color(p.fg),
        )
        .id(egui::Id::new(("live_play_choice", &choice.file_id)))
        .collapsible(false)
        .resizable(false)
        .default_pos(grid_center)
        .pivot(egui::Align2::CENTER_CENTER)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label("This is being recorded right now. What do you want to watch?");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if kit::primary_button(ui, Some(kit::icon::LIVE), "Watch live").clicked() {
                    chosen = Some(LiveAction::Play(choice.channel.clone()));
                }
                if kit::button(ui, Some(kit::icon::PLAY), "Play recording").clicked() {
                    chosen = Some(LiveAction::PlayRecording {
                        file_id: choice.file_id.clone(),
                    });
                }
            });
        });
        if let Some(chosen) = chosen {
            action = chosen;
            state.play_choice = None;
        } else if !open {
            state.play_choice = None;
        }
    }

    action
}

#[cfg(test)]
mod day_tests {
    use super::*;
    use chrono::{Datelike as _, TimeZone as _, Timelike as _};

    #[test]
    fn day_labels_name_this_week_and_date_the_next() {
        let today = chrono::Local::now().date_naive();
        assert_eq!(day_label(0), "Today");
        let tomorrow = today + chrono::Duration::days(1);
        assert_eq!(day_label(1), tomorrow.format("%A").to_string());
        let in_a_week = today + chrono::Duration::days(7);
        assert_eq!(
            day_label(7),
            format!(
                "{} {}/{}/{}",
                in_a_week.format("%A"),
                in_a_week.month(),
                in_a_week.day(),
                in_a_week.year()
            )
        );
    }

    #[test]
    fn later_days_start_at_local_midnight() {
        assert_eq!(day_start(0), None);
        let start = chrono::Local
            .timestamp_opt(day_start(3).unwrap(), 0)
            .unwrap();
        assert_eq!(
            start.date_naive(),
            chrono::Local::now().date_naive() + chrono::Duration::days(3)
        );
        assert_eq!((start.hour(), start.minute()), (0, 0));
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;

    fn prog(start: i64, stop: i64) -> GuideProgram {
        GuideProgram {
            channel: "5".into(),
            start,
            stop,
            title: "t".into(),
            desc: None,
            categories: Vec::new(),
            image: None,
            series_id: None,
            program_id: None,
            is_new: false,
        }
    }

    #[test]
    fn program_at_finds_airing_or_nearest() {
        let progs = vec![prog(0, 100), prog(100, 200), prog(300, 400)];
        assert_eq!(program_at(&progs, 0), Some(0));
        assert_eq!(program_at(&progs, 99), Some(0));
        assert_eq!(program_at(&progs, 100), Some(1));
        // In the gap: nearest by edge.
        assert_eq!(program_at(&progs, 290), Some(2));
        assert_eq!(program_at(&progs, 210), Some(1));
        // Outside the data.
        assert_eq!(program_at(&progs, -50), Some(0));
        assert_eq!(program_at(&progs, 900), Some(2));
        assert_eq!(program_at(&[], 5), None);
    }

    #[test]
    fn step_index_clamps() {
        assert_eq!(step_index(0, 3, -1), 0);
        assert_eq!(step_index(2, 3, 1), 2);
        assert_eq!(step_index(1, 3, 1), 2);
        assert_eq!(step_index(1, 3, -5), 0);
        assert_eq!(step_index(0, 0, 1), 0);
    }

    #[test]
    fn keys_map_and_brace_days() {
        let none = egui::Modifiers::NONE;
        let t = |s: &str| classify_guide(&egui::Event::Text(s.into()), none);
        assert_eq!(t("j"), Some(GuideKey::Row(1)));
        assert_eq!(t("h"), Some(GuideKey::Program(-1)));
        assert_eq!(t("}"), Some(GuideKey::Day(1)));
        assert_eq!(t("{"), Some(GuideKey::Day(-1)));
        assert_eq!(t("x"), None);
        let ctrl = egui::Modifiers {
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(classify_guide(&egui::Event::Text("j".into()), ctrl), None);
    }

    #[test]
    fn compact_cell_is_readable() {
        let (col, ppm) = metrics(WidthClass::Compact);
        assert!(col <= 96.0 && ppm * 30.0 >= 110.0);
    }
}
