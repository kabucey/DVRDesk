//! The Downloads screen — everything running, queued, paused, or finished,
//! with a way to pause/resume/remove any of it. Downloads themselves are
//! started from a card/detail view elsewhere (`media_card.rs`,
//! `recording_detail.rs`); this is purely a management view, matching
//! Clicker's own `ui_downloads.rs` in spirit — nothing here can change what
//! the DVR holds, only what's kept on this machine.

use super::kit::{self, icon};
use super::layout::{self, WidthClass};
use super::nav::{self, ListKey};
use crate::downloads::{Downloads, Status};
use crate::theme::{self, palette};
use egui::RichText;

#[derive(Default)]
pub struct DownloadsScreenAction {
    pub pause: Option<String>,
    /// Needs the stored record (in particular its `url`) to re-fetch.
    pub resume: Option<(String, crate::downloads::DownloadRecord)>,
    pub remove: Option<String>,
    pub clear_finished: bool,
    /// A finished download's id — "▶ Play" or a double-click on its row.
    /// Carries only the id, not a `Recording`: this module only ever has
    /// the lightweight `DownloadRecord` snapshot, not the full server
    /// object playback needs for resume/watched tracking, so the caller
    /// fetches that itself (same as the guide's "Play Recording" action).
    pub play: Option<String>,
}

pub fn show(ui: &mut egui::Ui, server_url: &str, downloads: &Downloads) -> DownloadsScreenAction {
    let p = palette();
    let mut action = DownloadsScreenAction::default();
    let entries = downloads.entries();

    kit::page_header(ui, "Downloads", |ui| {
        if entries.iter().any(|(_, s, _)| s.is_finished())
            && kit::button(ui, Some(icon::CHECK), "Clear finished").clicked()
        {
            action.clear_finished = true;
        }
    });

    if entries.is_empty() {
        kit::empty_state(
            ui,
            icon::DOWNLOAD,
            "No downloads yet",
            "Use Download on a recording's card or detail view and it will appear here.",
        );
        return action;
    }

    // Keyboard cursor, remembered by download id so it follows its row when
    // the list reorders.
    let cursor_key = egui::Id::new("downloads_cursor");
    let mut cursor: Option<usize> = ui
        .ctx()
        .data(|d| d.get_temp::<String>(cursor_key))
        .and_then(|id| entries.iter().position(|(e, _, _)| *e == id));
    let mut moved = false;
    if let Some(key) = nav::list_keys(ui.ctx()) {
        let page = nav::page_rows(ui, 72.0);
        moved = nav::apply_move(&mut cursor, entries.len(), key, page);
        if let Some((id, status, record)) = cursor.and_then(|c| entries.get(c)) {
            match key {
                ListKey::Play | ListKey::Open if status.is_finished() => {
                    if matches!(status, Status::Done(_)) {
                        action.play = Some(id.clone());
                    } else if status.is_resumable() {
                        action.resume = Some((id.clone(), record.clone()));
                    }
                }
                ListKey::Delete => {
                    action.remove = Some(id.clone());
                    // Land on a neighbour so the cursor doesn't vanish.
                    let c = cursor.unwrap_or(0);
                    let next = if c + 1 < entries.len() {
                        c + 1
                    } else {
                        c.saturating_sub(1)
                    };
                    cursor = (entries.len() > 1).then_some(next);
                }
                _ => {}
            }
        }
    }
    // Space pauses / resumes the cursor row's download.
    if nav::keys_enabled(ui.ctx())
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space))
    {
        if let Some((id, status, record)) = cursor.and_then(|c| entries.get(c)) {
            if matches!(status, Status::Active(_) | Status::Queued) {
                action.pause = Some(id.clone());
            } else if status.is_resumable() {
                action.resume = Some((id.clone(), record.clone()));
            }
        }
    }
    let compact = layout::width_class(ui.ctx()) == WidthClass::Compact;

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (idx, (id, status, record)) in entries.iter().enumerate() {
                let is_cur = cursor == Some(idx);
                let is_done = matches!(status, Status::Done(_));
                let wide_buttons = !compact && ui.available_width() >= 560.0;
                let frame = egui::Frame::none()
                    .fill(if is_cur {
                        p.selection
                    } else {
                        egui::Color32::TRANSPARENT
                    })
                    .inner_margin(egui::Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        let outer_w = ui.available_width();
                        let bg = super::row_background(ui);
                        let info_w = if wide_buttons {
                            (outer_w - 250.0).max(160.0)
                        } else {
                            outer_w
                        };
                        let thumb_size = if wide_buttons {
                            egui::vec2(96.0, 54.0)
                        } else {
                            egui::vec2(64.0, 36.0)
                        };
                        let info = ui.scope(|ui| {
                            ui.set_max_width(info_w);
                            ui.horizontal_top(|ui| {
                                super::thumb::show(
                                    ui,
                                    server_url,
                                    record.thumbnail_url.as_deref(),
                                    thumb_size,
                                );
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&record.title)
                                                .font(theme::bold(13.0))
                                                .color(p.fg),
                                        )
                                        .truncate(),
                                    );
                                    if let Some(sub) = &record.subtitle {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(sub).small().color(p.fg_dim),
                                            )
                                            .truncate(),
                                        );
                                    }
                                    status_line(ui, status);
                                    if wide_buttons {
                                        progress_bar(
                                            ui,
                                            status,
                                            240.0_f32.min(ui.available_width()),
                                        );
                                    }
                                });
                            });
                            if !wide_buttons {
                                progress_bar(ui, status, ui.available_width());
                            }
                        });

                        if is_done {
                            let resp =
                                super::row_click(ui, bg, info.response.rect, ("download_row", id));
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.double_clicked() {
                                action.play = Some(id.clone());
                            }
                        }

                        let buttons = |ui: &mut egui::Ui, action: &mut DownloadsScreenAction| {
                            if kit::button(ui, Some(icon::TRASH), "Remove").clicked() {
                                action.remove = Some(id.clone());
                            }
                            if matches!(status, Status::Active(_) | Status::Queued) {
                                if kit::button(ui, Some(icon::PAUSE), "Pause").clicked() {
                                    action.pause = Some(id.clone());
                                }
                            } else if status.is_resumable()
                                && kit::button(ui, Some(icon::PLAY), "Resume").clicked()
                            {
                                action.resume = Some((id.clone(), record.clone()));
                            } else if is_done && kit::button(ui, Some(icon::PLAY), "Play").clicked()
                            {
                                action.play = Some(id.clone());
                            }
                        };
                        if wide_buttons {
                            // Same line as the info block, right-aligned.
                            let r = info.response.rect;
                            let area = egui::Rect::from_min_max(
                                egui::pos2(r.right(), r.top()),
                                egui::pos2(r.left() + outer_w, r.bottom()),
                            );
                            let mut child = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(area)
                                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                            );
                            buttons(&mut child, &mut action);
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                buttons(ui, &mut action);
                            });
                        }
                    });
                let rect = frame.response.rect;
                if is_cur {
                    kit::cursor_row_bar(ui.painter(), rect, true);
                    nav::scroll_if_moved(&frame.response, moved);
                }
                let (r, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 1.0),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(r, 0.0, p.border);
            }
        });

    ui.ctx()
        .data_mut(|d| match cursor.and_then(|c| entries.get(c)) {
            Some((id, _, _)) => d.insert_temp(cursor_key, id.clone()),
            None => {
                d.remove_temp::<String>(cursor_key);
            }
        });

    action
}

/// Status pill + text line under a download's title.
fn status_line(ui: &mut egui::Ui, status: &Status) {
    let p = palette();
    let (detail, color) = match status {
        Status::Queued => ("Waiting".to_string(), p.fg_muted),
        Status::Active(frac) => {
            let text = if *frac >= 0.0 {
                format!("{:.0}%", frac * 100.0)
            } else {
                "Starting…".to_string()
            };
            (text, p.fg_dim)
        }
        Status::Paused(frac) => {
            let text = if *frac >= 0.0 {
                format!("Paused at {:.0}%", frac * 100.0)
            } else {
                "Paused, resumes where it stopped".to_string()
            };
            (text, p.warn)
        }
        Status::Done(_) => ("Downloaded".to_string(), p.ok),
        Status::Failed(e) => (format!("Failed: {e}"), p.danger),
    };
    ui.horizontal_wrapped(|ui| {
        match status {
            Status::Paused(_) => {
                kit::pill(ui, "Paused", p.warn);
            }
            Status::Done(_) => {
                kit::pill(ui, "Done", p.ok);
            }
            Status::Failed(_) => {
                kit::pill(ui, "Failed", p.danger);
            }
            _ => {}
        }
        ui.add(egui::Label::new(RichText::new(detail).small().color(color)).truncate());
    });
}

/// Thin progress bar of `width` for a running download.
fn progress_bar(ui: &mut egui::Ui, status: &Status, width: f32) {
    let p = palette();
    if let Status::Active(frac) = status {
        if *frac >= 0.0 {
            let (bar_rect, _) =
                ui.allocate_exact_size(egui::vec2(width.max(20.0), 4.0), egui::Sense::hover());
            let painter = ui.painter();
            let r = theme::small_radius().min(2.0);
            painter.rect_filled(bar_rect, r, p.sunken);
            let fill = egui::Rect::from_min_size(
                bar_rect.min,
                egui::vec2(bar_rect.width() * frac.clamp(0.0, 1.0), bar_rect.height()),
            );
            painter.rect_filled(fill, r, p.accent);
        }
    }
}
