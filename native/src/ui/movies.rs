//! Port of `Movies.tsx`. `movie_id` selection lives in `Screen::Movies`
//! (deep-linkable, per the plan's §3 model) — but the watched filter is
//! local state here, not deep-linked, matching the old app: unlike TV
//! Shows, Movies never put its filter in a URL search param either.
//!
//! Sort controls match TV Shows' show-list pattern exactly (same
//! `SortOrder` from `ui/mod.rs`), field set adapted to
//! what `Recording` actually has for a movie (no season/episode, so no
//! season/episode-shaped field here the way TV Shows' *episode* sort has).
//!
//! Not ported yet: the generic attribute-dump the old app's inline detail
//! view had — this reuses the shared `recording_detail` component instead,
//! same as Recent/TV Shows, rather than Movies' own bespoke detail layout.
//! List rows use the shared `media_card` component (thumbnail, badges,
//! progress bar), same as TV Shows' episode grid.
//!
//! Layout: `layout::two_pane_titled`, list = the card grid (column count from
//! the pane width, cards fill the row, never a horizontal scrollbar), detail =
//! `recording_detail`. In Compact the grid fills the window and opening a
//! movie shows the detail full-width with a back button.
//!
//! Keys (grid pane): h/j/k/l and arrows move the cursor (left/right by one
//! card, up/down by a row; moving also selects, so the detail follows),
//! g/G/Home/End first/last, PgUp/PgDn a page, Enter opens (focus into the
//! detail pane), p plays, w toggles watched, x/Delete asks to delete. Detail
//! pane: p/w/x as above, Esc/h/Left/Backspace go back to the grid.

use std::cell::{Cell, RefCell};

use egui::Margin;

use super::kit::{self, icon};
use super::layout::{self, PaneState};
use super::media_card::{self, GridKey};
use super::nav::{self, ListKey};
use super::{Loaded, SortOrder};
use crate::api::types::Recording;
use crate::screen::Screen;

const INITIAL_VISIBLE: usize = 120;
const VISIBLE_STEP: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovieSortField {
    Title,
    Id,
    DateAdded,
    DateUpdated,
}

impl MovieSortField {
    const ALL: [MovieSortField; 4] = [
        MovieSortField::Title,
        MovieSortField::Id,
        MovieSortField::DateAdded,
        MovieSortField::DateUpdated,
    ];

    fn label(self) -> &'static str {
        match self {
            MovieSortField::Title => "Title",
            MovieSortField::Id => "ID",
            MovieSortField::DateAdded => "Date added",
            MovieSortField::DateUpdated => "Date updated",
        }
    }

    fn default_order(self) -> SortOrder {
        match self {
            MovieSortField::Title => SortOrder::Asc,
            _ => SortOrder::Desc,
        }
    }
}

pub struct MoviesState {
    pub items: Loaded<Vec<Recording>>,
    pub visible: usize,
    pub unwatched_only: bool,
    pub sort: MovieSortField,
    pub sort_order: SortOrder,
    /// Which pane owns the keyboard (and, in Compact, which is shown).
    pub pane: PaneState,
    /// Columns and rows per page of the grid as last drawn, for key moves.
    last_cols: usize,
    last_rows: usize,
    /// Scroll the selected card into view on the next draw.
    pending_scroll: bool,
    /// `(id, title)` waiting on the delete confirmation.
    confirm_delete: Option<(String, String)>,
}

impl Default for MoviesState {
    fn default() -> Self {
        Self {
            items: Loaded::Idle,
            visible: INITIAL_VISIBLE,
            unwatched_only: false,
            sort: MovieSortField::DateAdded,
            sort_order: MovieSortField::DateAdded.default_order(),
            pane: PaneState::default(),
            last_cols: 1,
            last_rows: 3,
            pending_scroll: false,
            confirm_delete: None,
        }
    }
}

#[derive(Default)]
pub struct MoviesAction {
    pub new_screen: Option<Screen>,
    pub play: Option<Recording>,
    pub toggle_watched: Option<(String, bool)>,
    pub trash: Option<String>,
    pub download: Option<Recording>,
    /// Details / Debug Log clicked on the detail page, for this recording.
    pub file_info: Option<(super::recording_detail::FileInfo, Recording)>,
}

fn select(id: &str) -> Screen {
    Screen::Movies {
        movie_id: Some(id.to_string()),
    }
}

pub fn show(
    ui: &mut egui::Ui,
    state: &mut MoviesState,
    movie_id: Option<&str>,
    server_url: &str,
    file_checks: &crate::file_check::FileChecks,
) -> MoviesAction {
    let mut action = MoviesAction::default();
    let ctx = ui.ctx().clone();

    kit::page_header(ui, "Movies", |ui| {
        // Right-to-left: the rightmost control is added first.
        if media_card::order_toggle(ui, &mut state.sort_order) {
            state.visible = INITIAL_VISIBLE;
        }
        egui::ComboBox::from_id_salt("movie_sort_field")
            .selected_text(state.sort.label())
            .show_ui(ui, |ui| {
                for field in MovieSortField::ALL {
                    if ui
                        .selectable_label(state.sort == field, field.label())
                        .clicked()
                        && state.sort != field
                    {
                        state.sort = field;
                        state.sort_order = field.default_order();
                        state.visible = INITIAL_VISIBLE;
                    }
                }
            });
        ui.add_space(8.0);
        if ui
            .selectable_label(state.unwatched_only, "Unwatched")
            .clicked()
        {
            state.unwatched_only = true;
        }
        if ui.selectable_label(!state.unwatched_only, "All").clicked() {
            state.unwatched_only = false;
        }
    });

    let movies = match &state.items {
        Loaded::Idle | Loaded::Loading => {
            ui.add_space(12.0);
            media_card::loading(ui, "movies");
            return action;
        }
        Loaded::Err(e) => {
            media_card::load_error(ui, "movies", e);
            return action;
        }
        Loaded::Ready(m) => m,
    };

    let mut visible_movies: Vec<&Recording> = movies
        .iter()
        .filter(|m| !state.unwatched_only || !m.watched)
        .collect();
    match state.sort {
        MovieSortField::Title => visible_movies.sort_by_key(|m| m.title.to_lowercase()),
        MovieSortField::Id => visible_movies.sort_by(|a, b| a.id.cmp(&b.id)),
        MovieSortField::DateAdded => visible_movies.sort_by_key(|m| m.created_at),
        MovieSortField::DateUpdated => visible_movies.sort_by_key(|m| m.updated_at),
    }
    if state.sort_order == SortOrder::Desc {
        visible_movies.reverse();
    }

    if visible_movies.is_empty() {
        let (title, hint) = if state.unwatched_only {
            ("Nothing unwatched", "Switch to All to see every movie.")
        } else {
            ("No movies yet", "Recorded movies show up here.")
        };
        kit::empty_state(ui, icon::MOVIE, title, hint);
        return action;
    }

    let total = visible_movies.len();
    let selected_idx = movie_id.and_then(|id| visible_movies.iter().position(|m| m.id == id));
    let selected_movie: Option<&Recording> =
        movie_id.and_then(|id| movies.iter().find(|m| m.id == id));
    let mut shown = total.min(state.visible.max(selected_idx.map_or(0, |i| i + 1)));

    // The delete confirmation pauses the screen keys (set before reading them).
    if state.confirm_delete.is_some() {
        nav::set_modal_open(&ctx, true);
    }
    let scroll_now = std::mem::take(&mut state.pending_scroll);
    let mut pane = state.pane;
    let mut opened_now = false;
    let detail_focus = pane.detail_active && selected_movie.is_some();
    let mut detail_key: Option<ListKey> = None;

    if let Some(key) = media_card::grid_keys(&ctx) {
        if detail_focus {
            match key.as_list() {
                ListKey::Back => pane.back(),
                k => detail_key = Some(k),
            }
        } else {
            let cols = state.last_cols.max(1);
            let page = cols * state.last_rows.max(1);
            let target = selected_movie.or_else(|| selected_idx.map(|i| visible_movies[i]));
            match key {
                GridKey::Other(ListKey::Open) => {
                    if target.is_some() {
                        pane.open();
                        opened_now = true;
                    } else {
                        action.new_screen = Some(select(&visible_movies[0].id));
                        pane.open();
                        opened_now = true;
                    }
                }
                GridKey::Other(ListKey::Back) => {}
                GridKey::Other(ListKey::Play) => {
                    action.play = target.cloned();
                }
                GridKey::Other(ListKey::ToggleWatched) => {
                    if let Some(m) = target {
                        action.toggle_watched = Some((m.id.clone(), !m.watched));
                    }
                }
                GridKey::Other(ListKey::Delete) => {
                    if let Some(m) = target {
                        state.confirm_delete = Some((m.id.clone(), m.title.clone()));
                    }
                }
                movement => {
                    if matches!(
                        movement,
                        GridKey::Other(ListKey::Bottom) | GridKey::Other(ListKey::PageDown)
                    ) {
                        // Make sure what the key reaches has been loaded.
                        state.visible = if movement == GridKey::Other(ListKey::Bottom) {
                            total
                        } else {
                            (shown + VISIBLE_STEP).min(total).max(state.visible)
                        };
                        shown = total.min(state.visible);
                    }
                    let next = media_card::grid_move(selected_idx, shown, cols, page, movement);
                    if next != selected_idx {
                        if let Some(n) = next {
                            action.new_screen = Some(select(&visible_movies[n].id));
                            state.pending_scroll = true;
                        }
                    } else if matches!(movement, GridKey::Down) && shown < total {
                        state.visible += VISIBLE_STEP;
                    }
                }
            }
        }
    }

    let action = RefCell::new(action);
    let open_req = Cell::new(false);
    let load_more = Cell::new(false);
    let grid_shape = Cell::new((state.last_cols, state.last_rows));
    let confirm_req: RefCell<Option<(String, String)>> = RefCell::new(None);
    let has_detail = selected_movie.is_some() || opened_now;

    layout::two_pane_titled(
        ui,
        "movies_two_pane",
        &mut pane,
        has_detail,
        selected_movie.map(|m| m.title.as_str()),
        |ui, active| {
            let pane_h = ui.available_height();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::none()
                        .inner_margin(Margin {
                            left: 12.0,
                            right: 12.0,
                            top: 12.0,
                            bottom: 8.0,
                        })
                        .show(ui, |ui| {
                            let avail = ui.available_width();
                            let cols = media_card::card_columns(avail);
                            let cw = media_card::card_width(avail, cols);
                            let row_h = cw * 9.0 / 16.0 + 70.0 + media_card::GRID_SPACING;
                            let rows = ((pane_h / row_h).floor() as usize).max(1);
                            grid_shape.set((cols, rows));
                            egui::Grid::new("movies_grid")
                                .num_columns(cols)
                                .spacing([media_card::GRID_SPACING, media_card::GRID_SPACING])
                                .show(ui, |ui| {
                                    for (i, m) in visible_movies.iter().take(shown).enumerate() {
                                        let is_selected = selected_idx == Some(i);
                                        let extras = media_card::CardExtras {
                                            width: Some(cw),
                                            cursor: active && is_selected,
                                            ..Default::default()
                                        };
                                        let card = media_card::show(
                                            ui,
                                            server_url,
                                            m,
                                            &m.title,
                                            None,
                                            is_selected,
                                            &extras,
                                        );
                                        nav::scroll_if_moved(
                                            &card.response,
                                            scroll_now && is_selected,
                                        );
                                        let mut a = action.borrow_mut();
                                        if card.double_clicked {
                                            a.play = Some((*m).clone());
                                        } else if card.clicked {
                                            a.new_screen = Some(select(&m.id));
                                            open_req.set(true);
                                        }
                                        if card.download_clicked {
                                            a.download = Some((*m).clone());
                                        }
                                        drop(a);
                                        if (i + 1) % cols == 0 {
                                            ui.end_row();
                                        }
                                    }
                                });
                            if shown < total {
                                ui.add_space(8.0);
                                if kit::button(ui, None, "Load more").clicked() {
                                    load_more.set(true);
                                }
                            }
                        });
                });
        },
        |ui, active| match selected_movie {
            Some(m) => {
                let key = if active { detail_key } else { None };
                let detail =
                    super::recording_detail::show_with_keys(ui, m, server_url, file_checks, key);
                let mut a = action.borrow_mut();
                if detail.play {
                    a.play = Some(m.clone());
                }
                if let Some(watched) = detail.toggle_watched {
                    a.toggle_watched = Some((m.id.clone(), watched));
                }
                if detail.trash_requested {
                    *confirm_req.borrow_mut() = Some((m.id.clone(), m.title.clone()));
                }
                if detail.trash {
                    a.trash = Some(m.id.clone());
                }
                if detail.download {
                    a.download = Some(m.clone());
                }
                if let Some(kind) = detail.file_info {
                    a.file_info = Some((kind, m.clone()));
                }
            }
            None => kit::empty_state(
                ui,
                icon::MOVIE,
                "No movie selected",
                "Pick one to see its details.",
            ),
        },
    );

    if open_req.get() {
        pane.open();
    }
    state.pane = pane;
    if load_more.get() {
        state.visible += VISIBLE_STEP;
    }
    (state.last_cols, state.last_rows) = grid_shape.get();
    if let Some(req) = confirm_req.into_inner() {
        state.confirm_delete = Some(req);
    }
    let mut action = action.into_inner();

    if let Some((id, title)) = state.confirm_delete.clone() {
        match media_card::confirm_delete(
            &ctx,
            "movie_delete_confirm",
            "Delete this recording?",
            &[title],
            "Delete",
        ) {
            Some(true) => {
                action.trash = Some(id);
                state.confirm_delete = None;
            }
            Some(false) => state.confirm_delete = None,
            None => {}
        }
    }

    action
}
