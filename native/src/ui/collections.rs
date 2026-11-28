//! Channels DVR's "Library Collections" — a server-side, customizable
//! grouping of recordings (movies/shows), not to be confused with the old
//! "Channel Collections" filter this app briefly had in the Live guide grid
//! (channel groupings, removed — see `api/collections.rs`'s module doc
//! comment for the full distinction). Two-level list, mirroring
//! `library.rs`'s group→videos shape: a collection list on the left, that
//! collection's shows in the center once one is selected.

use egui::Margin;

use super::kit::{self, icon};
use super::layout::{self, PaneState};
use super::media_card;
use super::nav::{self, ListKey};
use super::Loaded;
use crate::api::collections::LibraryCollection;
use crate::api::types::Show;
use crate::screen::Screen;

pub struct CollectionsState {
    pub collections: Loaded<Vec<LibraryCollection>>,
    pub shows: Loaded<Vec<Show>>,
    /// Which collection `shows` actually belongs to — same staleness guard
    /// `LibraryState::videos_group_id` uses, so a fetch in flight for a
    /// newly-selected collection isn't mistaken for stale data belonging to
    /// the previous one.
    pub shows_collection_id: Option<String>,
    /// Which pane (collections or shows) owns the keyboard cursor.
    pub pane: PaneState,
    /// Cursor row in the shows list (the collection list's cursor is the
    /// routed `collection_id`).
    pub show_cursor: Option<usize>,
}

impl Default for CollectionsState {
    fn default() -> Self {
        Self {
            collections: Loaded::Idle,
            shows: Loaded::Idle,
            shows_collection_id: None,
            pane: PaneState::default(),
            show_cursor: None,
        }
    }
}

#[derive(Default)]
pub struct CollectionsAction {
    pub new_screen: Option<Screen>,
}

pub fn show(
    ui: &mut egui::Ui,
    state: &mut CollectionsState,
    collection_id: Option<&str>,
    server_url: &str,
) -> CollectionsAction {
    let mut action = CollectionsAction::default();
    kit::page_header(ui, "Collections", |_| {});

    let collections = match &state.collections {
        Loaded::Idle | Loaded::Loading => {
            ui.add_space(12.0);
            media_card::loading(ui, "collections");
            return action;
        }
        Loaded::Err(e) => {
            media_card::load_error(ui, "collections", e);
            return action;
        }
        Loaded::Ready(c) => c,
    };

    let selected_idx = collection_id.and_then(|id| collections.iter().position(|c| c.id == id));
    let selected = selected_idx.map(|i| &collections[i]);

    // Shows currently available for the detail pane (None while loading,
    // for unsupported types, or for a stale fetch).
    let shows_ready: Option<&Vec<Show>> = match (&state.shows, selected) {
        (Loaded::Ready(s), Some(c))
            if c.collection_type == "shows"
                && state.shows_collection_id.as_deref() == Some(c.id.as_str()) =>
        {
            Some(s)
        }
        _ => None,
    };
    let show_count = shows_ready.map_or(0, |s| s.len());
    if state.show_cursor.is_some_and(|c| c >= show_count) {
        state.show_cursor = None;
    }

    let mut moved = false;
    if let Some(key) = nav::list_keys(ui.ctx()) {
        let page = nav::page_rows(ui, 48.0);
        let is_move = matches!(
            key,
            ListKey::Up
                | ListKey::Down
                | ListKey::Top
                | ListKey::Bottom
                | ListKey::PageUp
                | ListKey::PageDown
        );
        if state.pane.detail_active && selected.is_some() {
            if is_move {
                moved = nav::apply_move(&mut state.show_cursor, show_count, key, page);
            } else {
                match key {
                    ListKey::Open => {
                        if let (Some(i), Some(shows)) = (state.show_cursor, shows_ready) {
                            action.new_screen = Some(Screen::TvShows {
                                show_id: Some(shows[i].id.clone()),
                                episode_id: None,
                                filter: None,
                            });
                        }
                    }
                    ListKey::Back => state.pane.back(),
                    _ => {}
                }
            }
        } else if is_move {
            let mut cur = selected_idx;
            if nav::apply_move(&mut cur, collections.len(), key, page) {
                if let Some(c) = cur {
                    nav::request_scroll(ui.ctx(), ("collection", &collections[c].id));
                }
                state.show_cursor = None;
                action.new_screen = cur.map(|i| Screen::Collections {
                    collection_id: Some(collections[i].id.clone()),
                    show_id: None,
                });
            }
        } else if key == ListKey::Open && selected.is_some() {
            state.pane.open();
            if state.show_cursor.is_none() && show_count > 0 {
                state.show_cursor = Some(0);
                moved = true;
            }
        }
    }

    let mut list_nav: Option<Screen> = None;
    let mut detail_nav: Option<Screen> = None;
    let mut clicked_show: Option<usize> = None;
    let mut opened = false;
    let show_cursor = state.show_cursor;
    let title = selected.map(|c| c.name.clone());

    layout::two_pane_titled(
        ui,
        "collections_panes",
        &mut state.pane,
        selected.is_some(),
        title.as_deref(),
        |ui, active| {
            if collections.is_empty() {
                kit::empty_state(
                    ui,
                    icon::COLLECTION,
                    "No collections",
                    "Create one in the DVR's library settings.",
                );
                return;
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (i, c) in collections.iter().enumerate() {
                        let is_selected = selected_idx == Some(i);
                        let count = c.content_count.to_string();
                        let r =
                            kit::select_row_active(ui, is_selected, active, &c.name, Some(&count));
                        nav::scroll_if_requested(&r, ("collection", &c.id));
                        if r.clicked() {
                            list_nav = Some(Screen::Collections {
                                collection_id: Some(c.id.clone()),
                                show_id: None,
                            });
                            opened = true;
                        }
                    }
                });
        },
        |ui, active| {
            egui::Frame::none()
                .inner_margin(Margin::symmetric(16.0, 8.0))
                .show(ui, |ui| {
                    detail_pane(
                        ui,
                        selected,
                        shows_ready,
                        &state.shows,
                        &state.shows_collection_id,
                        server_url,
                        active,
                        show_cursor,
                        moved,
                        &mut clicked_show,
                        &mut detail_nav,
                    );
                });
        },
    );

    if let Some(s) = list_nav {
        if matches!(&s, Screen::Collections { collection_id: Some(id), .. } if Some(id.as_str()) != collection_id)
        {
            state.show_cursor = None;
        }
        action.new_screen = Some(s);
    }
    if opened {
        state.pane.open();
    }
    if let Some(i) = clicked_show {
        state.show_cursor = Some(i);
        state.pane.open();
    }
    if detail_nav.is_some() {
        action.new_screen = detail_nav;
    }

    action
}

#[allow(clippy::too_many_arguments)]
fn detail_pane(
    ui: &mut egui::Ui,
    collection: Option<&LibraryCollection>,
    shows_ready: Option<&Vec<Show>>,
    shows_state: &Loaded<Vec<Show>>,
    shows_collection_id: &Option<String>,
    server_url: &str,
    active: bool,
    cursor: Option<usize>,
    moved: bool,
    clicked_show: &mut Option<usize>,
    nav_out: &mut Option<Screen>,
) {
    let Some(collection) = collection else {
        kit::empty_state(
            ui,
            icon::COLLECTION,
            "No collection selected",
            "Pick a collection to see what's in it.",
        );
        return;
    };

    if collection.collection_type != "shows" {
        kit::empty_state(
            ui,
            icon::COLLECTION,
            "This collection type isn't supported yet",
            &format!(
                "\"{}\" collections can't be browsed here. Only show collections can.",
                collection.collection_type
            ),
        );
        return;
    }

    let shows = match shows_ready {
        Some(s) => s,
        None => {
            match shows_state {
                Loaded::Err(e)
                    if shows_collection_id.as_deref() == Some(collection.id.as_str()) =>
                {
                    media_card::load_error(ui, "shows", e)
                }
                _ => media_card::loading(ui, "shows"),
            }
            return;
        }
    };

    if shows.is_empty() {
        kit::empty_state(
            ui,
            icon::COLLECTION,
            "This collection is empty",
            "Add shows to it from the DVR.",
        );
        return;
    }

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, s) in shows.iter().enumerate() {
                let is_cursor = active && cursor == Some(i);
                let meta = [format!(
                    "{} {}",
                    s.episode_count,
                    if s.episode_count == 1 {
                        "episode"
                    } else {
                        "episodes"
                    }
                )];
                let out = media_card::media_row(
                    ui,
                    ("collection_show_row", &s.id),
                    server_url,
                    s.image_url.as_deref(),
                    false,
                    &s.name,
                    &meta,
                    None,
                    is_cursor,
                    false,
                );
                nav::scroll_if_moved(&out.response, moved && cursor == Some(i));
                if out.clicked {
                    *clicked_show = Some(i);
                    *nav_out = Some(Screen::TvShows {
                        show_id: Some(s.id.clone()),
                        episode_id: None,
                        filter: None,
                    });
                }
            }
        });
}
