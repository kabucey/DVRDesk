//! Port of `Library.tsx` ("Videos" in the sidebar) — DVR's custom video
//! groups feature. Simpler than TV Shows/Movies: no watched-toggle, no
//! trash, no summary field — none of those exist for library videos at
//! all (confirmed against the real API), so this doesn't reuse the shared
//! `recording_detail` component, which assumes all of that.
//!
//! Sort controls at both levels (groups, then videos within a group),
//! mirroring TV Shows' show-list/episode-list dual pattern — same shared
//! `SortOrder` from `ui/mod.rs`, field sets adapted to
//! what `VideoGroup`/`Video` actually have (no `updated_at` on either, no
//! season/episode shape at all).

use chrono::{Local, TimeZone};
use egui::{Margin, RichText};

use super::kit::{self, icon};
use super::layout::{self, PaneState, WidthClass};
use super::media_card;
use super::nav::{self, ListKey};
use super::{Loaded, SortOrder};
use crate::api::types::{Video, VideoGroup};
use crate::screen::Screen;
use crate::theme::{self, palette};

const INITIAL_VISIBLE_GROUPS: usize = 90;
const VISIBLE_GROUPS_STEP: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupSortField {
    Title,
    Id,
    DateAdded,
    VideoCount,
}

impl GroupSortField {
    const ALL: [GroupSortField; 4] = [
        GroupSortField::Title,
        GroupSortField::Id,
        GroupSortField::DateAdded,
        GroupSortField::VideoCount,
    ];

    fn label(self) -> &'static str {
        match self {
            GroupSortField::Title => "Title",
            GroupSortField::Id => "ID",
            GroupSortField::DateAdded => "Date added",
            GroupSortField::VideoCount => "Video count",
        }
    }

    fn default_order(self) -> SortOrder {
        match self {
            GroupSortField::Title => SortOrder::Asc,
            _ => SortOrder::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoSortField {
    Title,
    Id,
    DateAdded,
}

impl VideoSortField {
    const ALL: [VideoSortField; 3] = [
        VideoSortField::Title,
        VideoSortField::Id,
        VideoSortField::DateAdded,
    ];

    fn label(self) -> &'static str {
        match self {
            VideoSortField::Title => "Title",
            VideoSortField::Id => "ID",
            VideoSortField::DateAdded => "Date added",
        }
    }

    fn default_order(self) -> SortOrder {
        match self {
            VideoSortField::Title => SortOrder::Asc,
            _ => SortOrder::Desc,
        }
    }
}

pub struct LibraryState {
    pub groups: Loaded<Vec<VideoGroup>>,
    pub videos: Loaded<Vec<Video>>,
    pub videos_group_id: Option<String>,
    pub visible_groups: usize,
    pub group_sort: GroupSortField,
    pub group_sort_order: SortOrder,
    pub video_sort: VideoSortField,
    pub video_sort_order: SortOrder,
    /// Which pane (groups or videos) owns the keyboard cursor.
    pub pane: PaneState,
    /// `(id, title)` of a video awaiting delete confirmation.
    pub confirm_delete: Option<(String, String)>,
}

impl Default for LibraryState {
    fn default() -> Self {
        Self {
            groups: Loaded::Idle,
            videos: Loaded::Idle,
            videos_group_id: None,
            visible_groups: INITIAL_VISIBLE_GROUPS,
            group_sort: GroupSortField::Title,
            group_sort_order: GroupSortField::Title.default_order(),
            video_sort: VideoSortField::Title,
            video_sort_order: VideoSortField::Title.default_order(),
            pane: PaneState::default(),
            confirm_delete: None,
        }
    }
}

#[derive(Default)]
pub struct LibraryAction {
    pub new_screen: Option<Screen>,
    pub play: Option<Video>,
    /// Video id the user confirmed deleting.
    pub trash: Option<String>,
}

pub fn show(
    ui: &mut egui::Ui,
    state: &mut LibraryState,
    group_id: Option<&str>,
    video_id: Option<&str>,
    server_url: &str,
) -> LibraryAction {
    let mut action = LibraryAction::default();
    let p = palette();

    // Each pane carries its own sort, next to the list it sorts, so the
    // two never sit side by side looking alike.
    kit::page_header(ui, "Videos", |_| {});

    let groups = match &state.groups {
        Loaded::Idle | Loaded::Loading => {
            ui.add_space(12.0);
            media_card::loading(ui, "video groups");
            return action;
        }
        Loaded::Err(e) => {
            media_card::load_error(ui, "video groups", e);
            return action;
        }
        Loaded::Ready(g) => g,
    };

    let mut sorted_groups: Vec<&VideoGroup> = groups.iter().collect();
    match state.group_sort {
        GroupSortField::Title => sorted_groups.sort_by_key(|a| a.name.to_lowercase()),
        GroupSortField::Id => sorted_groups.sort_by(|a, b| a.id.cmp(&b.id)),
        GroupSortField::DateAdded => sorted_groups.sort_by_key(|g| g.created_at),
        GroupSortField::VideoCount => sorted_groups.sort_by_key(|g| g.video_count),
    }
    if state.group_sort_order == SortOrder::Desc {
        sorted_groups.reverse();
    }
    let visible_groups: Vec<&VideoGroup> = sorted_groups
        .iter()
        .copied()
        .take(state.visible_groups)
        .collect();

    // Videos of the routed group, sorted (None while loading / stale).
    let loaded_videos: Option<&Vec<Video>> = match (&state.videos, group_id) {
        (Loaded::Ready(v), Some(gid)) if state.videos_group_id.as_deref() == Some(gid) => Some(v),
        _ => None,
    };
    let mut sorted_videos: Vec<&Video> =
        loaded_videos.map_or_else(Vec::new, |v| v.iter().collect());
    match state.video_sort {
        VideoSortField::Title => sorted_videos.sort_by(|a, b| {
            let at = a.video_title.as_deref().unwrap_or(&a.title).to_lowercase();
            let bt = b.video_title.as_deref().unwrap_or(&b.title).to_lowercase();
            at.cmp(&bt)
        }),
        VideoSortField::Id => sorted_videos.sort_by(|a, b| a.id.cmp(&b.id)),
        VideoSortField::DateAdded => sorted_videos.sort_by_key(|v| v.created_at),
    }
    if state.video_sort_order == SortOrder::Desc {
        sorted_videos.reverse();
    }

    let group_idx = group_id.and_then(|id| visible_groups.iter().position(|g| g.id == id));
    let selected_group = group_id.and_then(|id| groups.iter().find(|g| g.id == id));
    let video_idx = video_id.and_then(|id| sorted_videos.iter().position(|v| v.id == id));

    // Before reading keys: the dialog marks itself modal, so the lists keep
    // still underneath it. Whether Channels keeps a deleted library video
    // in its trash isn't known, so the dialog doesn't promise it.
    if let Some((id, title)) = state.confirm_delete.clone() {
        match media_card::confirm_delete_with(
            ui.ctx(),
            "library_confirm_delete",
            "Delete this video?",
            "Channels DVR will delete this video. It may not be restorable.",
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
        let video_nav = |i: usize| Screen::Library {
            group_id: group_id.map(str::to_string),
            video_id: Some(sorted_videos[i].id.clone()),
        };
        if state.pane.detail_active && selected_group.is_some() {
            if is_move {
                let mut cur = video_idx;
                if nav::apply_move(&mut cur, sorted_videos.len(), key, page) {
                    if let Some(c) = cur {
                        nav::request_scroll(ui.ctx(), ("lib_video", &sorted_videos[c].id));
                    }
                    action.new_screen = cur.map(video_nav);
                }
            } else {
                match key {
                    ListKey::Back => state.pane.back(),
                    ListKey::Play | ListKey::Open => {
                        if let Some(i) = video_idx {
                            action.play = Some(sorted_videos[i].clone());
                        }
                    }
                    ListKey::Delete => {
                        if let Some(i) = video_idx {
                            let v = sorted_videos[i];
                            let title = v.video_title.clone().unwrap_or_else(|| v.title.clone());
                            state.confirm_delete = Some((v.id.clone(), title));
                        }
                    }
                    _ => {}
                }
            }
        } else if is_move {
            let mut cur = group_idx;
            if nav::apply_move(&mut cur, visible_groups.len(), key, page) {
                if let Some(c) = cur {
                    nav::request_scroll(ui.ctx(), ("lib_group", &visible_groups[c].id));
                }
                action.new_screen = cur.map(|i| Screen::Library {
                    group_id: Some(visible_groups[i].id.clone()),
                    video_id: None,
                });
            }
        } else {
            match key {
                ListKey::Open => {
                    if selected_group.is_some() {
                        state.pane.open();
                        if video_idx.is_none() && !sorted_videos.is_empty() {
                            action.new_screen = Some(video_nav(0));
                            nav::request_scroll(ui.ctx(), ("lib_video", &sorted_videos[0].id));
                        }
                    }
                }
                ListKey::Play => {
                    if let Some(i) = video_idx {
                        action.play = Some(sorted_videos[i].clone());
                    }
                }
                _ => {}
            }
        }
    }

    let mut list_nav: Option<Screen> = None;
    let mut detail_nav: Option<Screen> = None;
    let mut play: Option<Video> = None;
    let mut delete_req: Option<(String, String)> = None;
    let mut opened = false;
    let mut opened_detail = false;
    let title = selected_group.map(|g| g.name.clone());
    let visible_groups_count = &mut state.visible_groups;
    let video_sort = &mut state.video_sort;
    let video_sort_order = &mut state.video_sort_order;
    let videos_state = &state.videos;
    let videos_group_id = &state.videos_group_id;
    let total_groups = sorted_groups.len();

    layout::two_pane_titled(
        ui,
        "library_panes",
        &mut state.pane,
        selected_group.is_some(),
        title.as_deref(),
        |ui, active| {
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                ui.add_space(12.0);
                ui.label(RichText::new("Groups").font(theme::bold(14.0)).color(p.fg));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(4.0);
                    if kit::sort_menu(
                        ui,
                        "Sort groups",
                        &mut state.group_sort,
                        &mut state.group_sort_order,
                        &GroupSortField::ALL,
                        GroupSortField::label,
                        GroupSortField::default_order,
                    ) {
                        *visible_groups_count = INITIAL_VISIBLE_GROUPS;
                    }
                });
            });
            if sorted_groups.is_empty() {
                kit::empty_state(
                    ui,
                    icon::VIDEO,
                    "No video groups",
                    "Add a video source in the DVR's settings.",
                );
                return;
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for g in visible_groups.iter() {
                        let is_selected = group_id == Some(g.id.as_str());
                        let count = g.video_count.to_string();
                        let r =
                            kit::select_row_active(ui, is_selected, active, &g.name, Some(&count));
                        nav::scroll_if_requested(&r, ("lib_group", &g.id));
                        if r.clicked() {
                            list_nav = Some(Screen::Library {
                                group_id: Some(g.id.clone()),
                                video_id: None,
                            });
                            opened = true;
                        }
                    }
                    if *visible_groups_count < total_groups {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            if kit::button(ui, None, "Load more").clicked() {
                                *visible_groups_count += VISIBLE_GROUPS_STEP;
                            }
                        });
                        ui.add_space(8.0);
                    }
                });
        },
        |ui, active| {
            let Some(gid) = group_id else {
                kit::empty_state(
                    ui,
                    icon::VIDEO,
                    "No group selected",
                    "Pick a group to see its videos.",
                );
                return;
            };
            let compact = layout::width_class(ui.ctx()) == WidthClass::Compact;
            let margin = if compact { 8.0 } else { 16.0 };
            egui::Frame::none()
                .inner_margin(Margin::symmetric(margin, 8.0))
                .show(ui, |ui| {
                    if let Loaded::Err(e) = videos_state {
                        if videos_group_id.as_deref() == Some(gid) {
                            media_card::load_error(ui, "videos", e);
                            return;
                        }
                    }
                    if loaded_videos.is_none() {
                        media_card::loading(ui, "videos");
                        return;
                    }

                    // Slim sub-header: group name left, video sort right.
                    ui.horizontal(|ui| {
                        ui.set_min_height(28.0);
                        if !compact {
                            let name = selected_group.map_or("Videos", |g| g.name.as_str());
                            ui.add(
                                egui::Label::new(
                                    RichText::new(name).font(theme::bold(14.0)).color(p.fg),
                                )
                                .truncate(),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            kit::sort_menu(
                                ui,
                                "Sort videos",
                                video_sort,
                                video_sort_order,
                                &VideoSortField::ALL,
                                VideoSortField::label,
                                VideoSortField::default_order,
                            );
                        });
                    });

                    // The selected video's detail sits under the list; in
                    // Compact it collapses to one row (title + play).
                    if let Some(v) = video_idx.map(|i| sorted_videos[i]) {
                        let vtitle = v.video_title.as_deref().unwrap_or(&v.title);
                        egui::TopBottomPanel::bottom("library_video_detail")
                            .frame(egui::Frame::none().inner_margin(Margin::symmetric(0.0, 8.0)))
                            .show_inside(ui, |ui| {
                                ui.separator();
                                if compact {
                                    ui.horizontal(|ui| {
                                        ui.set_min_height(28.0);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if kit::icon_button(ui, icon::TRASH, "Delete")
                                                    .clicked()
                                                {
                                                    delete_req =
                                                        Some((v.id.clone(), vtitle.to_string()));
                                                }
                                                if kit::icon_button(ui, icon::PLAY, "Play")
                                                    .clicked()
                                                {
                                                    play = Some(v.clone());
                                                }
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(vtitle)
                                                            .font(theme::bold(14.0))
                                                            .color(p.fg),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    });
                                    return;
                                }
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 16.0;
                                    super::thumb::show(
                                        ui,
                                        server_url,
                                        v.thumbnail_url.as_deref().or(v.image_url.as_deref()),
                                        egui::vec2(192.0, 108.0),
                                    );
                                    ui.vertical(|ui| {
                                        // Two lines at most, so a long title never
                                        // squeezes the video list above it.
                                        let mut job = egui::text::LayoutJob::simple(
                                            vtitle.to_string(),
                                            theme::bold(16.0),
                                            p.fg,
                                            ui.available_width(),
                                        );
                                        job.wrap.max_rows = 2;
                                        job.wrap.break_anywhere = false;
                                        job.wrap.overflow_character = Some('…');
                                        ui.add(egui::Label::new(job)).on_hover_text(vtitle);
                                        let recorded = Local
                                            .timestamp_millis_opt(v.created_at)
                                            .single()
                                            .map(|dt| dt.format("%A, %B %-d, %Y").to_string())
                                            .unwrap_or_default();
                                        ui.label(
                                            RichText::new(format!("Added {recorded}"))
                                                .small()
                                                .color(p.fg_dim),
                                        );
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            if kit::primary_button(ui, Some(icon::PLAY), "Play")
                                                .clicked()
                                            {
                                                play = Some(v.clone());
                                            }
                                            if kit::button(ui, Some(icon::TRASH), "Delete")
                                                .clicked()
                                            {
                                                delete_req =
                                                    Some((v.id.clone(), vtitle.to_string()));
                                            }
                                        });
                                    });
                                });
                            });
                    }

                    if sorted_videos.is_empty() {
                        kit::empty_state(ui, icon::VIDEO, "No videos in this group", "");
                        return;
                    }

                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for (i, v) in sorted_videos.iter().enumerate() {
                                let is_selected = video_idx == Some(i);
                                let label = v.video_title.as_deref().unwrap_or(&v.title);
                                let meta = [media_card::fmt_date(v.created_at)];
                                let out = media_card::media_row(
                                    ui,
                                    ("library_video_row", &v.id),
                                    server_url,
                                    v.thumbnail_url.as_deref().or(v.image_url.as_deref()),
                                    false,
                                    label,
                                    &meta,
                                    Some(v.watched),
                                    is_selected,
                                    true,
                                );
                                if is_selected && !active {
                                    super::recent::mute_bar(ui, out.response.rect);
                                }
                                nav::scroll_if_requested(&out.response, ("lib_video", &v.id));
                                if out.play_clicked {
                                    play = Some((*v).clone());
                                } else if out.clicked {
                                    detail_nav = Some(Screen::Library {
                                        group_id: Some(gid.to_string()),
                                        video_id: Some(v.id.clone()),
                                    });
                                    opened_detail = true;
                                }
                            }
                        });
                });
        },
    );

    if opened {
        state.pane.open();
    }
    if opened_detail {
        state.pane.open();
    }
    if let Some(s) = list_nav {
        action.new_screen = Some(s);
    }
    if detail_nav.is_some() {
        action.new_screen = detail_nav;
    }
    if play.is_some() {
        action.play = play;
    }
    if delete_req.is_some() {
        state.confirm_delete = delete_req;
    }

    action
}
