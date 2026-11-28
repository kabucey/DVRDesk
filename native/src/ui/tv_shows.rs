//! Port of `TVShows.tsx`: show list (left) → episode grid or detail pane
//! (right), depending on selection, in `layout::two_pane_titled` (Compact
//! shows one pane at a time with a back button). Selection state
//! (`show_id`/`episode_id`/`filter`) lives in `Screen::TvShows`, not here —
//! matches the plan's §3 navigation model (deep-linkable state belongs on
//! the enum variant, not a local struct). This module only owns fetched
//! data, incremental-render counters, and sort state.
//!
//! Keys. Show list (the list pane owns the keys): j/k/arrows move the
//! cursor, which also selects the show so the episode pane follows; g/G,
//! Home/End, PgUp/PgDn jump; Enter/l/Right opens the show and moves focus
//! into its episodes. Episode grid: with several columns, h/j/k/l and the
//! arrows move left/right by one card and up/down by a row (Esc/Backspace
//! go back to the show list, Enter opens the episode); with one column j/k
//! move by one and h/Left go back. PgUp/PgDn move a page, Space toggles the
//! checkbox of the card under the cursor, p plays it, w toggles watched,
//! x/Delete opens the delete confirmation (for the checked episodes when
//! some are checked, else the cursor episode). Episode detail: p/w/x as
//! above, Esc/h/Left/Backspace return to the grid. Esc clears the checkbox
//! selection first when there is one.
//!
//! Not ported yet: "Mark as Not Recorded" (needs a `DvrFile`/`RuleID`
//! lookup not built in this pass), and the "recorded date" fallback label
//! for episodes missing both season and episode numbers is simplified —
//! falls back to episode title or bare title rather than a formatted date.

use std::cell::{Cell, RefCell};

use egui::{Margin, RichText};

use super::kit::{self, icon};
use super::layout::{self, PaneState};
use super::media_card::{self, GridKey};
use super::nav::{self, ListKey};
use super::{Loaded, SortOrder};
use crate::api::types::{Recording, Show};
use crate::screen::Screen;
use crate::theme::{self, palette};

const INITIAL_VISIBLE_SHOWS: usize = 90;
const VISIBLE_SHOWS_STEP: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowSortField {
    Title,
    Id,
    DateAdded,
    DateUpdated,
    LastRecorded,
}

impl ShowSortField {
    const ALL: [ShowSortField; 5] = [
        ShowSortField::Title,
        ShowSortField::Id,
        ShowSortField::DateAdded,
        ShowSortField::DateUpdated,
        ShowSortField::LastRecorded,
    ];

    fn label(self) -> &'static str {
        match self {
            ShowSortField::Title => "Title",
            ShowSortField::Id => "ID",
            ShowSortField::DateAdded => "Date added",
            ShowSortField::DateUpdated => "Date updated",
            ShowSortField::LastRecorded => "Last recorded",
        }
    }

    fn default_order(self) -> SortOrder {
        match self {
            ShowSortField::Title => SortOrder::Asc,
            _ => SortOrder::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpisodeSortField {
    SeasonEpisode,
    AirDate,
    DateAdded,
    DateUpdated,
    Title,
    Id,
}

impl EpisodeSortField {
    const ALL: [EpisodeSortField; 6] = [
        EpisodeSortField::SeasonEpisode,
        EpisodeSortField::AirDate,
        EpisodeSortField::DateAdded,
        EpisodeSortField::DateUpdated,
        EpisodeSortField::Title,
        EpisodeSortField::Id,
    ];

    fn label(self) -> &'static str {
        match self {
            EpisodeSortField::SeasonEpisode => "Season and episode",
            EpisodeSortField::AirDate => "First aired",
            EpisodeSortField::DateAdded => "Date added",
            EpisodeSortField::DateUpdated => "Date updated",
            EpisodeSortField::Title => "Title",
            EpisodeSortField::Id => "ID",
        }
    }

    fn default_order(self) -> SortOrder {
        match self {
            EpisodeSortField::SeasonEpisode
            | EpisodeSortField::AirDate
            | EpisodeSortField::Title => SortOrder::Asc,
            _ => SortOrder::Desc,
        }
    }
}

pub struct TvShowsState {
    pub shows: Loaded<Vec<Show>>,
    pub episodes: Loaded<Vec<Recording>>,
    /// Which show `episodes` actually belongs to — lets the render function
    /// tell "stale data for the previous show, a fetch is in flight" apart
    /// from "ready data for the currently-selected show."
    pub episodes_show_id: Option<String>,
    pub visible_shows: usize,
    pub show_sort: ShowSortField,
    pub show_sort_order: SortOrder,
    /// Which pane owns the keyboard (and, in Compact, which is shown).
    pub pane: PaneState,
    /// Show-list rows per page, as last drawn.
    show_page: usize,
    /// Scroll the selected show into view on the next draw.
    pending_scroll: bool,
    /// The episode pane's own state.
    pub eps: EpisodePane,
}

/// Episode pane state: sort, multi-select, and the keyboard cursor.
pub struct EpisodePane {
    pub sort: EpisodeSortField,
    pub sort_order: SortOrder,
    /// Multi-selected episodes, for the bulk actions.
    pub selection: Selection,
    /// Keyboard cursor over the visible episodes.
    cursor: Option<usize>,
    /// Grid columns and rows per page as last drawn, for key moves.
    cols: usize,
    rows: usize,
}

/// Episode multi-select state — its own struct so the helpers that change
/// it can borrow it alongside the episode list.
#[derive(Default)]
pub struct Selection {
    pub checked: std::collections::HashSet<String>,
    /// The show `checked` belongs to; cleared when another is opened.
    show: Option<String>,
    /// Where a Shift-click range starts: the last card toggled.
    anchor: Option<String>,
    /// Episodes waiting on the Trash confirmation: `(id, label)`.
    confirm_trash: Option<Vec<(String, String)>>,
}

impl Default for TvShowsState {
    fn default() -> Self {
        Self {
            shows: Loaded::Idle,
            episodes: Loaded::Idle,
            episodes_show_id: None,
            visible_shows: INITIAL_VISIBLE_SHOWS,
            show_sort: ShowSortField::LastRecorded,
            show_sort_order: ShowSortField::LastRecorded.default_order(),
            pane: PaneState::default(),
            show_page: 10,
            pending_scroll: false,
            eps: EpisodePane {
                sort: EpisodeSortField::DateAdded,
                sort_order: EpisodeSortField::DateAdded.default_order(),
                selection: Selection::default(),
                cursor: None,
                cols: 1,
                rows: 3,
            },
        }
    }
}

#[derive(Default)]
pub struct NavAction {
    pub new_screen: Option<Screen>,
    pub play: Option<Recording>,
    /// `(id, new_watched_value)` — App applies the optimistic flip and
    /// fires the mutation; this module doesn't own the API/async layer.
    pub toggle_watched: Option<(String, bool)>,
    pub trash: Option<String>,
    pub download: Option<Recording>,
    /// Details / Debug Log clicked on the detail page, for this recording.
    pub file_info: Option<(super::recording_detail::FileInfo, Recording)>,
    /// Bulk Mark Watched / Unwatched: `(ids, watched)`.
    pub set_watched_many: Option<(Vec<String>, bool)>,
    /// Bulk Trash, already confirmed.
    pub trash_many: Option<Vec<String>>,
}

fn ep_label(rec: &Recording) -> String {
    match (rec.season_number, rec.episode_number) {
        (Some(s), Some(e)) => format!("S{s}E{e}"),
        (Some(s), None) => format!("S{s}"),
        (None, Some(e)) => format!("E{e}"),
        (None, None) => String::new(),
    }
}

fn show_screen(show_id: &str, episode_id: Option<&str>, filter: Option<&str>) -> Screen {
    Screen::TvShows {
        show_id: Some(show_id.to_string()),
        episode_id: episode_id.map(str::to_string),
        filter: filter.map(str::to_string),
    }
}

/// Episodes after the Unwatched filter and the sort.
fn sorted_episodes(
    episodes: &[Recording],
    unwatched_only: bool,
    sort: EpisodeSortField,
    order: SortOrder,
) -> Vec<&Recording> {
    let mut visible: Vec<&Recording> = episodes
        .iter()
        .filter(|e| !unwatched_only || !e.watched)
        .collect();
    match sort {
        EpisodeSortField::Title => visible.sort_by(|a, b| {
            let ak = a
                .episode_title
                .as_deref()
                .unwrap_or(&a.title)
                .to_lowercase();
            let bk = b
                .episode_title
                .as_deref()
                .unwrap_or(&b.title)
                .to_lowercase();
            ak.cmp(&bk)
        }),
        EpisodeSortField::Id => visible.sort_by(|a, b| a.id.cmp(&b.id)),
        EpisodeSortField::DateAdded => visible.sort_by_key(|e| e.created_at),
        EpisodeSortField::DateUpdated => visible.sort_by_key(|e| e.updated_at),
        EpisodeSortField::SeasonEpisode => {
            visible.sort_by_key(|e| (e.season_number.unwrap_or(0), e.episode_number.unwrap_or(0)))
        }
        EpisodeSortField::AirDate => visible.sort_by(|a, b| {
            let ad = a.original_air_date.as_deref().unwrap_or("");
            let bd = b.original_air_date.as_deref().unwrap_or("");
            match (ad.is_empty(), bd.is_empty()) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                (false, false) => ad.cmp(bd),
            }
        }),
    }
    if order == SortOrder::Desc {
        visible.reverse();
    }
    visible
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    state: &mut TvShowsState,
    show_id: Option<&str>,
    episode_id: Option<&str>,
    filter: Option<&str>,
    server_url: &str,
    file_checks: &crate::file_check::FileChecks,
) -> NavAction {
    let mut action = NavAction::default();
    let ctx = ui.ctx().clone();

    // Each pane carries its own sort, next to the list it sorts.
    kit::page_header(ui, "TV shows", |_| {});

    let shows = match &state.shows {
        Loaded::Idle | Loaded::Loading => {
            ui.add_space(12.0);
            media_card::loading(ui, "shows");
            return action;
        }
        Loaded::Err(e) => {
            media_card::load_error(ui, "shows", e);
            return action;
        }
        Loaded::Ready(shows) => shows,
    };

    let mut sorted_shows: Vec<&Show> = shows.iter().collect();
    match state.show_sort {
        ShowSortField::Title => sorted_shows.sort_by_key(|s| s.name.to_lowercase()),
        ShowSortField::Id => sorted_shows.sort_by(|a, b| a.id.cmp(&b.id)),
        ShowSortField::DateAdded => sorted_shows.sort_by_key(|s| s.created_at),
        ShowSortField::DateUpdated => sorted_shows.sort_by_key(|s| s.updated_at),
        ShowSortField::LastRecorded => sorted_shows.sort_by_key(|s| s.last_recorded_at),
    }
    if state.show_sort_order == SortOrder::Desc {
        sorted_shows.reverse();
    }
    if sorted_shows.is_empty() {
        kit::empty_state(ui, icon::TV, "No shows yet", "Recorded shows appear here.");
        return action;
    }

    // Episodes of the selected show, once fetched for *that* show.
    let unwatched_only = filter == Some("unwatched");
    let ep_status = match (&state.episodes, show_id) {
        (_, None) => EpStatus::NoShow,
        _ if state.episodes_show_id.as_deref() != show_id => EpStatus::Loading,
        (Loaded::Idle | Loaded::Loading, _) => EpStatus::Loading,
        (Loaded::Err(e), _) => EpStatus::Err(e.as_str()),
        (Loaded::Ready(_), _) => EpStatus::Ready,
    };
    let visible: Vec<&Recording> = match (&state.episodes, &ep_status) {
        (Loaded::Ready(eps), EpStatus::Ready) => {
            sorted_episodes(eps, unwatched_only, state.eps.sort, state.eps.sort_order)
        }
        _ => Vec::new(),
    };
    if matches!(ep_status, EpStatus::Ready) {
        if state.eps.selection.show.as_deref() != show_id {
            state.eps.selection = Selection {
                show: show_id.map(str::to_string),
                ..Selection::default()
            };
            state.eps.cursor = None;
        }
        // Only what's on screen stays selected: trashed episodes drop out,
        // and with the Unwatched filter on, marking episodes watched hides
        // them, and they shouldn't stay counted.
        state
            .eps
            .selection
            .checked
            .retain(|id| visible.iter().any(|e| &e.id == id));
        state.eps.cursor = match (state.eps.cursor, visible.len()) {
            (_, 0) => None,
            (Some(c), n) => Some(c.min(n - 1)),
            (None, _) => None,
        };
    }

    let current_show: Option<Show> = show_id
        .and_then(|id| shows.iter().find(|s| s.id == id))
        .cloned();
    let selected_episode: Option<&Recording> =
        episode_id.and_then(|eid| visible.iter().find(|e| e.id == eid).copied());
    let shown = sorted_shows.len().min(state.visible_shows);
    let cur_show_idx = show_id.and_then(|id| sorted_shows.iter().position(|s| s.id == id));

    // ---- Keys -------------------------------------------------------
    // The delete confirmation pauses the screen keys (set before reading them).
    if state.eps.selection.confirm_trash.is_some() {
        nav::set_modal_open(&ctx, true);
    }
    // Esc clears the checkbox selection before it means "back".
    if !state.eps.selection.checked.is_empty()
        && nav::keys_enabled(&ctx)
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        state.eps.selection.checked.clear();
    }
    let scroll_show = std::mem::take(&mut state.pending_scroll);
    let mut scroll_ep = false;
    let mut pane = state.pane;
    let mut opened_now = false;
    let in_detail = pane.detail_active && current_show.is_some();
    let ep_grid_focus = in_detail && selected_episode.is_none();
    let mut detail_key: Option<ListKey> = None;

    let space = ep_grid_focus && media_card::take_space(&ctx);
    if space {
        if let Some(ep) = state.eps.cursor.and_then(|c| visible.get(c)) {
            toggle_checked(&mut state.eps.selection, &ep.id);
        }
    }
    if let Some(key) = media_card::grid_keys(&ctx) {
        if !in_detail {
            match key.as_list() {
                ListKey::Open => {
                    let idx = cur_show_idx.unwrap_or(0);
                    let s = sorted_shows[idx];
                    if show_id != Some(s.id.as_str()) {
                        action.new_screen = Some(show_screen(&s.id, None, filter));
                    }
                    pane.open();
                    opened_now = true;
                    state.eps.cursor = None;
                }
                ListKey::Back | ListKey::Play | ListKey::ToggleWatched | ListKey::Delete => {}
                movement => {
                    let mut idx = cur_show_idx;
                    if matches!(movement, ListKey::Bottom) {
                        state.visible_shows = sorted_shows.len();
                    } else if matches!(movement, ListKey::Down | ListKey::PageDown)
                        && idx.map_or(0, |i| i + 1) >= shown
                        && shown < sorted_shows.len()
                    {
                        state.visible_shows += VISIBLE_SHOWS_STEP;
                    }
                    let shown_now = sorted_shows.len().min(state.visible_shows);
                    if nav::apply_move(&mut idx, shown_now, movement, state.show_page) {
                        if let Some(i) = idx {
                            action.new_screen =
                                Some(show_screen(&sorted_shows[i].id, None, filter));
                            state.pending_scroll = true;
                        }
                    }
                }
            }
        } else if selected_episode.is_some() {
            match key.as_list() {
                ListKey::Back => {
                    action.new_screen = show_id.map(|sid| show_screen(sid, None, filter));
                }
                k => detail_key = Some(k),
            }
        } else if matches!(ep_status, EpStatus::Ready) {
            let multi = state.eps.cols > 1;
            let k = if multi {
                key
            } else {
                GridKey::Other(key.as_list())
            };
            let cols = state.eps.cols.max(1);
            let page = cols * state.eps.rows.max(1);
            let cursor_ep: Option<&Recording> =
                state.eps.cursor.and_then(|c| visible.get(c)).copied();
            match k {
                GridKey::Other(ListKey::Open) => {
                    if let (Some(ep), Some(sid)) = (cursor_ep, show_id) {
                        action.new_screen = Some(show_screen(sid, Some(&ep.id), filter));
                    } else if state.eps.cursor.is_none() && !visible.is_empty() {
                        state.eps.cursor = Some(0);
                    }
                }
                GridKey::Other(ListKey::Back) => pane.back(),
                GridKey::Other(ListKey::Play) => action.play = cursor_ep.cloned(),
                GridKey::Other(ListKey::ToggleWatched) => {
                    if let Some(ep) = cursor_ep {
                        action.toggle_watched = Some((ep.id.clone(), !ep.watched));
                    }
                }
                GridKey::Other(ListKey::Delete) => {
                    let sel = &mut state.eps.selection;
                    if !sel.checked.is_empty() {
                        sel.confirm_trash = Some(
                            visible
                                .iter()
                                .filter(|e| sel.checked.contains(&e.id))
                                .map(|e| (e.id.clone(), episode_label(e)))
                                .collect(),
                        );
                    } else if let Some(ep) = cursor_ep {
                        sel.confirm_trash = Some(vec![(ep.id.clone(), episode_label(ep))]);
                    }
                }
                movement => {
                    let next = media_card::grid_move(
                        state.eps.cursor,
                        visible.len(),
                        cols,
                        page,
                        movement,
                    );
                    if next != state.eps.cursor {
                        state.eps.cursor = next;
                        scroll_ep = true;
                    }
                }
            }
        }
    }

    // ---- Draw -------------------------------------------------------
    let action = RefCell::new(action);
    let open_req = Cell::new(false);
    let load_more = Cell::new(false);
    let page_rows = Cell::new(state.show_page);
    let confirm_req: RefCell<Option<Vec<(String, String)>>> = RefCell::new(None);
    let has_detail = current_show.is_some() || opened_now;
    let ec = EpCtx {
        show: current_show.as_ref(),
        sid: show_id,
        episode_id,
        filter,
        server_url,
        file_checks,
        visible: &visible,
        unwatched_only,
        status: ep_status,
    };
    let eps = &mut state.eps;
    let visible_shows = state.visible_shows;

    layout::two_pane_titled(
        ui,
        "tv_shows_two_pane",
        &mut pane,
        has_detail,
        current_show.as_ref().map(|s| s.name.as_str()),
        |ui, active| {
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Shows")
                        .font(theme::bold(14.0))
                        .color(palette().fg),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(4.0);
                    if kit::sort_menu(
                        ui,
                        "Sort shows",
                        &mut state.show_sort,
                        &mut state.show_sort_order,
                        &ShowSortField::ALL,
                        ShowSortField::label,
                        ShowSortField::default_order,
                    ) {
                        state.visible_shows = INITIAL_VISIBLE_SHOWS;
                    }
                });
            });
            page_rows.set(
                ((ui.available_height() / 36.0).floor() as usize)
                    .saturating_sub(1)
                    .max(1),
            );
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for s in sorted_shows.iter().take(visible_shows) {
                        let is_selected = show_id == Some(s.id.as_str());
                        let count = s.episode_count.to_string();
                        let r =
                            kit::select_row_active(ui, is_selected, active, &s.name, Some(&count));
                        nav::scroll_if_moved(&r, scroll_show && is_selected);
                        if r.clicked() {
                            action.borrow_mut().new_screen = Some(show_screen(&s.id, None, filter));
                            open_req.set(true);
                        }
                    }
                    if visible_shows < sorted_shows.len() {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            if kit::button(ui, None, "Load more").clicked() {
                                load_more.set(true);
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
        },
        |ui, active| {
            egui::Frame::none()
                .inner_margin(Margin {
                    left: 0.0,
                    right: 0.0,
                    top: 8.0,
                    bottom: 0.0,
                })
                .show(ui, |ui| {
                    show_episodes(
                        ui,
                        &ec,
                        eps,
                        &action,
                        &confirm_req,
                        active,
                        detail_key,
                        scroll_ep,
                    );
                });
        },
    );

    if open_req.get() {
        pane.open();
        state.eps.cursor = None;
    }
    state.pane = pane;
    if load_more.get() {
        state.visible_shows += VISIBLE_SHOWS_STEP;
    }
    state.show_page = page_rows.get();
    if let Some(req) = confirm_req.into_inner() {
        state.eps.selection.confirm_trash = Some(req);
    }
    let mut action = action.into_inner();

    if let Some(pending) = &state.eps.selection.confirm_trash {
        let n = pending.len();
        let labels: Vec<String> = pending.iter().map(|(_, l)| l.clone()).collect();
        let heading = if n == 1 {
            "Delete this recording?".to_string()
        } else {
            format!("Delete {n} recordings?")
        };
        match media_card::confirm_delete(
            &ctx,
            "tv_trash_confirm",
            &heading,
            &labels,
            &format!("Delete {n}"),
        ) {
            Some(true) => {
                action.trash_many = Some(pending.iter().map(|(id, _)| id.clone()).collect());
                state.eps.selection.checked.clear();
                state.eps.selection.confirm_trash = None;
            }
            Some(false) => state.eps.selection.confirm_trash = None,
            None => {}
        }
    }

    action
}

enum EpStatus<'a> {
    NoShow,
    Loading,
    Err(&'a str),
    Ready,
}

/// Everything the episode pane reads (as opposed to the state it changes).
struct EpCtx<'a> {
    show: Option<&'a Show>,
    sid: Option<&'a str>,
    episode_id: Option<&'a str>,
    filter: Option<&'a str>,
    server_url: &'a str,
    file_checks: &'a crate::file_check::FileChecks,
    visible: &'a [&'a Recording],
    unwatched_only: bool,
    status: EpStatus<'a>,
}

#[allow(clippy::too_many_arguments)]
fn show_episodes(
    ui: &mut egui::Ui,
    ec: &EpCtx,
    eps: &mut EpisodePane,
    action: &RefCell<NavAction>,
    confirm_req: &RefCell<Option<Vec<(String, String)>>>,
    active: bool,
    detail_key: Option<ListKey>,
    scroll_cursor: bool,
) {
    let p = palette();
    let Some(sid) = ec.sid else {
        kit::empty_state(
            ui,
            icon::TV,
            "No show selected",
            "Pick a show to see its episodes.",
        );
        return;
    };
    match ec.status {
        EpStatus::NoShow => return,
        EpStatus::Loading => {
            ui.add_space(4.0);
            media_card::loading(ui, "episodes");
            return;
        }
        EpStatus::Err(e) => {
            media_card::load_error(ui, "episodes", e);
            return;
        }
        EpStatus::Ready => {}
    }
    let filter = ec.filter;
    let episode_id = ec.episode_id;
    let visible = ec.visible;
    let unwatched_only = ec.unwatched_only;
    let compact = layout::width_class(ui.ctx()) == layout::WidthClass::Compact;
    // Left margin: the detail pane renders in the remaining space next to
    // the list's SidePanel, so content flush against it would steal the
    // panel's resize handle.
    let pad = Margin {
        left: 16.0,
        right: 12.0,
        ..Margin::ZERO
    };

    // Slim sub-header: show name left; filter and episode sort right (on a
    // wrapped row of their own in Compact, where the back row has the name).
    let show_name = ec.show.map(|s| s.name.as_str()).unwrap_or("Episodes");
    let mut controls = |ui: &mut egui::Ui| {
        kit::sort_menu(
            ui,
            "Sort episodes",
            &mut eps.sort,
            &mut eps.sort_order,
            &EpisodeSortField::ALL,
            EpisodeSortField::label,
            EpisodeSortField::default_order,
        );
        ui.add_space(8.0);
        if ui.selectable_label(unwatched_only, "Unwatched").clicked() {
            action.borrow_mut().new_screen = Some(show_screen(sid, episode_id, Some("unwatched")));
        }
        if ui.selectable_label(!unwatched_only, "All").clicked() {
            action.borrow_mut().new_screen = Some(show_screen(sid, episode_id, None));
        }
    };
    egui::Frame::none().inner_margin(pad).show(ui, |ui| {
        if compact {
            ui.horizontal_wrapped(|ui| {
                ui.set_min_height(28.0);
                controls(ui);
            });
        } else {
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                ui.add(
                    egui::Label::new(RichText::new(show_name).font(theme::bold(14.0)).color(p.fg))
                        .truncate(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    controls(ui)
                });
            });
        }
    });

    let selected_episode = episode_id.and_then(|eid| visible.iter().find(|e| e.id == eid).copied());

    if let Some(ep) = selected_episode {
        egui::Frame::none().inner_margin(pad).show(ui, |ui| {
            if kit::button(ui, Some(icon::CHEVRON_LEFT), "Back to episodes").clicked() {
                action.borrow_mut().new_screen = Some(show_screen(sid, None, filter));
            }
        });
        let key = if active { detail_key } else { None };
        let detail =
            super::recording_detail::show_with_keys(ui, ep, ec.server_url, ec.file_checks, key);
        let mut a = action.borrow_mut();
        if detail.play {
            a.play = Some((*ep).clone());
        }
        if let Some(watched) = detail.toggle_watched {
            a.toggle_watched = Some((ep.id.clone(), watched));
        }
        if detail.trash_requested {
            *confirm_req.borrow_mut() = Some(vec![(ep.id.clone(), episode_label(ep))]);
        }
        if detail.trash {
            a.trash = Some(ep.id.clone());
        }
        if detail.download {
            a.download = Some((*ep).clone());
        }
        if let Some(kind) = detail.file_info {
            a.file_info = Some((kind, (*ep).clone()));
        }
        return;
    }

    egui::Frame::none().inner_margin(pad).show(ui, |ui| {
        let file_statuses = scan_files(
            ui,
            visible,
            ec.server_url,
            ec.file_checks,
            &mut eps.selection,
        );
        selection_bar(ui, visible, &mut eps.selection, &mut action.borrow_mut());
        ui.add_space(6.0);

        if visible.is_empty() {
            let (title, hint) = if unwatched_only {
                ("Nothing unwatched", "Switch to All to see every episode.")
            } else {
                ("No episodes", "This show has no recordings yet.")
            };
            kit::empty_state(ui, icon::TV, title, hint);
            return;
        }

        let selecting = !eps.selection.checked.is_empty();
        let pane_h = ui.available_height();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(show) = ec.show {
                    show_summary(ui, show, ec.server_url);
                }
                let avail = ui.available_width();
                let cols = media_card::card_columns(avail);
                let cw = media_card::card_width(avail, cols);
                let row_h = cw * 9.0 / 16.0 + 70.0 + media_card::GRID_SPACING;
                eps.cols = cols;
                eps.rows = ((pane_h / row_h).floor() as usize).max(1);
                egui::Grid::new("episode_grid")
                    .num_columns(cols)
                    .spacing([media_card::GRID_SPACING, media_card::GRID_SPACING])
                    .show(ui, |ui| {
                        for (i, ep) in visible.iter().enumerate() {
                            let label = ep_label(ep);
                            let title = if label.is_empty() {
                                ep.title.clone()
                            } else {
                                label
                            };
                            let subtitle = ep.episode_title.as_deref();
                            let is_cursor = active && eps.cursor == Some(i);
                            let extras = media_card::CardExtras {
                                selectable: true,
                                checked: eps.selection.checked.contains(&ep.id),
                                selecting,
                                file_status: file_statuses.get(ep.id.as_str()).cloned(),
                                width: Some(cw),
                                cursor: is_cursor,
                            };
                            let card_action = media_card::show(
                                ui,
                                ec.server_url,
                                ep,
                                &title,
                                subtitle,
                                false,
                                &extras,
                            );
                            nav::scroll_if_moved(&card_action.response, scroll_cursor && is_cursor);
                            let modifiers = ui.input(|i| i.modifiers);
                            let mut a = action.borrow_mut();
                            if card_action.clicked || card_action.check_clicked {
                                eps.cursor = Some(i);
                            }
                            if card_action.check_clicked
                                || (card_action.clicked && modifiers.command)
                                || (card_action.clicked && selecting && !modifiers.shift)
                            {
                                // While selecting, a plain click toggles
                                // too, rather than leaving the grid.
                                toggle_checked(&mut eps.selection, &ep.id);
                            } else if card_action.clicked && modifiers.shift {
                                select_range(&mut eps.selection, visible, &ep.id);
                            } else if card_action.double_clicked && !selecting {
                                a.play = Some((*ep).clone());
                            } else if card_action.clicked && !selecting {
                                a.new_screen = Some(show_screen(sid, Some(&ep.id), filter));
                            }
                            if card_action.download_clicked {
                                a.download = Some((*ep).clone());
                            }
                            drop(a);
                            if (i + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
            });
    });
}

/// The show's artwork and summary above its episodes: side by side when
/// there's room, stacked when narrow.
fn show_summary(ui: &mut egui::Ui, show: &Show, server_url: &str) {
    if show.image_url.is_none() && show.summary.is_none() {
        return;
    }
    let p = palette();
    const IMAGE_COL_WIDTH: f32 = 160.0;
    let summary = |ui: &mut egui::Ui| {
        if let Some(summary) = &show.summary {
            // Constrained to the remaining width and wrapped explicitly: a
            // plain `ui.label()` doesn't wrap inside a horizontal layout.
            let text_width = (ui.available_width() - 12.0).clamp(120.0, 620.0);
            ui.allocate_ui(egui::vec2(text_width, 0.0), |ui| {
                ui.set_max_width(text_width);
                ui.add(egui::Label::new(RichText::new(summary).color(p.fg)).wrap());
            });
        }
    };
    if ui.available_width() >= 420.0 {
        ui.horizontal(|ui| {
            super::thumb::show_max_width(
                ui,
                server_url,
                show.image_url.as_deref(),
                IMAGE_COL_WIDTH,
            );
            summary(ui);
        });
    } else {
        super::thumb::show_max_width(
            ui,
            server_url,
            show.image_url.as_deref(),
            IMAGE_COL_WIDTH.min(ui.available_width()),
        );
        ui.add_space(6.0);
        summary(ui);
    }
    ui.add_space(10.0);
    ui.separator();
    ui.add_space(10.0);
}

fn toggle_checked(state: &mut Selection, id: &str) {
    if !state.checked.remove(id) {
        state.checked.insert(id.to_string());
    }
    state.anchor = Some(id.to_string());
}

/// Shift-click: selects every episode between the anchor (the last card
/// toggled) and this one, in the grid's current order.
fn select_range(state: &mut Selection, visible: &[&Recording], id: &str) {
    let end = visible.iter().position(|e| e.id == id);
    let start = state
        .anchor
        .as_deref()
        .and_then(|a| visible.iter().position(|e| e.id == a))
        .or(end);
    if let (Some(start), Some(end)) = (start, end) {
        let (lo, hi) = (start.min(end), start.max(end));
        for e in &visible[lo..=hi] {
            state.checked.insert(e.id.clone());
        }
    }
    state.anchor = Some(id.to_string());
}

/// Checks every completed episode in the grid against the DVR (see
/// `crate::file_check`; results are cached, so this is cheap per frame)
/// and shows a status line: progress while checking, then how many files
/// are missing or empty, with a button to select those for cleanup.
/// Returns each episode's status for its card.
fn scan_files<'a>(
    ui: &mut egui::Ui,
    visible: &[&'a Recording],
    server_url: &str,
    file_checks: &crate::file_check::FileChecks,
    state: &mut Selection,
) -> std::collections::HashMap<&'a str, crate::file_check::FileStatus> {
    use crate::file_check::FileStatus;

    let statuses: std::collections::HashMap<&str, FileStatus> = visible
        .iter()
        .filter(|e| e.completed)
        .map(|e| (e.id.as_str(), file_checks.status(server_url, &e.id)))
        .collect();
    let checking = statuses
        .values()
        .filter(|s| **s == FileStatus::Checking)
        .count();
    let problems: Vec<&str> = visible
        .iter()
        .filter(|e| {
            e.too_short()
                || matches!(
                    statuses.get(e.id.as_str()),
                    Some(FileStatus::Missing | FileStatus::Empty)
                )
        })
        .map(|e| e.id.as_str())
        .collect();

    ui.horizontal(|ui| {
        if checking > 0 {
            ui.spinner();
            ui.label(format!(
                "Checking files on the DVR: {} of {} done",
                statuses.len() - checking,
                statuses.len()
            ));
        }
        if !problems.is_empty() {
            let missing = statuses
                .values()
                .filter(|s| **s == FileStatus::Missing)
                .count();
            let others = problems.len() - missing;
            let mut parts = Vec::new();
            if missing > 0 {
                parts.push(format!("{missing} missing from disk"));
            }
            if others > 0 {
                parts.push(format!("{others} empty or too short to play"));
            }
            ui.label(RichText::new(parts.join(", ")).color(palette().warn));
            if kit::button(ui, None, "Select these")
                .on_hover_text("Select every episode that can't be played, for cleanup")
                .clicked()
            {
                state
                    .checked
                    .extend(problems.iter().map(|id| id.to_string()));
            }
        } else if checking == 0 && !statuses.is_empty() {
            ui.label(
                RichText::new("All files present on the DVR.")
                    .small()
                    .color(palette().fg_muted),
            );
        }
    });
    statuses
}

/// "N selected" and the bulk actions (the Trash confirmation is drawn by
/// `show`). Shows a hint instead while nothing is selected.
fn selection_bar(
    ui: &mut egui::Ui,
    visible: &[&Recording],
    state: &mut Selection,
    action: &mut NavAction,
) {
    ui.horizontal_wrapped(|ui| {
        if state.checked.is_empty() {
            ui.label(
                RichText::new("Ctrl-click, Space or the checkbox selects several.")
                    .small()
                    .color(palette().fg_muted),
            );
            if kit::button(ui, None, "Select all").clicked() {
                state.checked.extend(visible.iter().map(|e| e.id.clone()));
            }
            return;
        }
        // In grid order, so actions and the confirmation list read top-down.
        let selected: Vec<&Recording> = visible
            .iter()
            .filter(|e| state.checked.contains(&e.id))
            .copied()
            .collect();
        ui.label(
            RichText::new(format!("{} selected", state.checked.len()))
                .font(theme::bold(13.0))
                .color(palette().fg),
        );
        if kit::button(ui, None, "Select all").clicked() {
            state.checked.extend(visible.iter().map(|e| e.id.clone()));
        }
        let ids = || state.checked.iter().cloned().collect::<Vec<_>>();
        if kit::button(ui, Some(icon::EYE), "Mark watched").clicked() {
            action.set_watched_many = Some((ids(), true));
        }
        if kit::button(ui, Some(icon::EYE_OFF), "Mark unwatched").clicked() {
            action.set_watched_many = Some((ids(), false));
        }
        if kit::button(ui, Some(icon::TRASH), "Delete…").clicked() {
            state.confirm_trash = Some(
                selected
                    .iter()
                    .map(|e| (e.id.clone(), episode_label(e)))
                    .collect(),
            );
        }
        if kit::button(ui, None, "Clear")
            .on_hover_text("Esc")
            .clicked()
        {
            state.checked.clear();
        }
    });
}

/// "S1E4 Episode Title", or whatever parts exist.
fn episode_label(rec: &Recording) -> String {
    let number = ep_label(rec);
    match (number.is_empty(), rec.episode_title.as_deref()) {
        (false, Some(t)) => format!("{number} {t}"),
        (false, None) => number,
        (true, Some(t)) => t.to_string(),
        (true, None) => rec.title.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str) -> Recording {
        serde_json::from_value(serde_json::json!({"id": id, "title": "T", "created_at": 0}))
            .unwrap()
    }

    #[test]
    fn toggle_then_shift_selects_range_in_grid_order() {
        let recs: Vec<Recording> = ["a", "b", "c", "d", "e"].iter().map(|i| rec(i)).collect();
        let visible: Vec<&Recording> = recs.iter().collect();
        let mut sel = Selection::default();

        toggle_checked(&mut sel, "b");
        select_range(&mut sel, &visible, "d");
        let mut got: Vec<_> = sel.checked.iter().cloned().collect();
        got.sort();
        assert_eq!(got, ["b", "c", "d"]);

        // Backwards from the new anchor (d) to a.
        select_range(&mut sel, &visible, "a");
        assert_eq!(sel.checked.len(), 4);

        toggle_checked(&mut sel, "c");
        assert!(!sel.checked.contains("c"));
    }

    #[test]
    fn too_short_means_completed_and_under_a_minute() {
        let mut r = rec("x");
        r.completed = true;
        r.duration = 1.3;
        assert!(r.too_short());
        r.duration = 3659.8;
        assert!(!r.too_short());
        r.duration = 0.0;
        r.completed = false; // still recording
        assert!(!r.too_short());
    }

    #[test]
    fn shift_without_anchor_selects_just_that_one() {
        let recs: Vec<Recording> = ["a", "b"].iter().map(|i| rec(i)).collect();
        let visible: Vec<&Recording> = recs.iter().collect();
        let mut sel = Selection::default();
        select_range(&mut sel, &visible, "b");
        assert_eq!(sel.checked.iter().collect::<Vec<_>>(), ["b"]);
    }
}
