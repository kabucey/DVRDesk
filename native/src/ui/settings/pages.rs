//! The Settings pages other than guide history.

use egui::{RichText, Sense, Ui};

use super::drafts::{self, Block, Problem, KEY_ACTIONS};
use super::form::{self, Cmd, Confirm, Form, Note};
use super::{new_server_id, Page};
use crate::state::settings::{AppSettings, CaptionStyle, ServerOption};
use crate::theme::{self, palette};
use crate::ui::kit::{self, icon};

const URL_HINT: &str = "http://192.168.1.4:8089";

pub(super) fn problem_note(problem: Option<&Problem>, otherwise: Note) -> Note {
    match problem {
        Some(Problem::Text(t)) => Note::Problem(t.clone()),
        Some(Problem::MissingFolder) => Note::Problem("Folder doesn't exist.".into()),
        None => otherwise,
    }
}

pub(super) fn servers(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    let p = palette();
    let first = page.settings.servers.is_empty();

    if first && page.state.detected_legacy_path.is_some() {
        form::indent(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(p.ok, "Found DVRDesk 1.x on this PC.");
                if f.button(ui, Some(icon::DOWNLOAD), "Import its settings") {
                    import_automatically(page);
                }
            });
            result_label(ui, &page.state.legacy_import_result);
        });
        ui.add_space(8.0);
    }

    let mut remove: Option<String> = None;
    for i in 0..page.state.servers.len() {
        let Some(mut draft) = page.state.servers.get(i).cloned() else {
            break;
        };
        let before = draft.clone();
        let id = draft.id.clone();
        let block = Block::Server(id.clone());
        f.block = Some(block.clone());
        let saved = page.settings.servers.iter().any(|s| s.id == id);
        let active = page.settings.active_server_id.as_deref() == Some(id.as_str());
        let problem = page.state.problems.get(&block).cloned();

        form::indent(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let color = if active { p.accent } else { p.fg_dim };
                ui.label(RichText::new(icon::SERVER).size(16.0).color(color));
                let name = if draft.name.trim().is_empty() {
                    "New server"
                } else {
                    &draft.name
                };
                ui.add(
                    egui::Label::new(RichText::new(name).font(theme::bold(13.0)).color(p.fg))
                        .truncate(),
                );
                if active {
                    kit::pill(ui, "Active", p.accent);
                }
                if !saved || page.state.dirty.contains(&block) {
                    kit::pill(ui, "Not saved", p.fg);
                }
                if page.state.probe_in_flight.contains(&id) {
                    kit::pill(ui, "Checking…", p.fg_dim);
                } else if let Some(&reachable) = page.state.probe_results.get(&id) {
                    if reachable {
                        kit::pill(ui, "Reachable", p.ok);
                    } else {
                        kit::pill(ui, "Unreachable", p.danger);
                    }
                }
            });
        });

        let focus = page.state.focus_new.as_ref() == Some(&block);
        if focus {
            page.state.focus_new = None;
        }
        f.text_row(
            ui,
            "Name",
            ("srv_name", &id),
            &mut draft.name,
            "Living room DVR",
            Note::None,
            focus,
        );
        f.text_row(
            ui,
            "URL",
            ("srv_url", &id),
            &mut draft.url,
            URL_HINT,
            problem_note(problem.as_ref(), Note::None),
            false,
        );
        let mut tailscale = draft.tailscale_url.clone().unwrap_or_default();
        if f.text_row(
            ui,
            "Tailscale URL",
            ("srv_tailscale", &id),
            &mut tailscale,
            "http://dvr.tailnet.ts.net:8089",
            Note::help("Optional. Used when you're away from home."),
            false,
        ) {
            draft.tailscale_url = (!tailscale.trim().is_empty()).then_some(tailscale);
        }

        if draft != before {
            page.state.servers[i] = draft.clone();
            page.state.edited(block.clone());
        }

        f.actions(ui, |ui, f| {
            // Only a saved server can be switched to.
            if saved && !active {
                let hot = f.hot(Cmd::Use);
                if f.button(ui, Some(icon::CHECK), "Use this server") || hot {
                    // Switching resets every screen's data and stops playback,
                    // which only `App` can do.
                    page.action.switch_server = Some(id.clone());
                }
            }
            let hot = f.hot(Cmd::Test);
            if f.button(ui, Some(icon::REFRESH), "Test") || hot {
                let url = drafts::normalize_server_url(&draft.url);
                if !url.is_empty() {
                    page.state.probe_in_flight.insert(id.clone());
                    page.action.probe_server = Some((id.clone(), url));
                }
            }
            let hot = f.hot(Cmd::Delete);
            if f.confirm_button(
                ui,
                Confirm::RemoveServer(id.clone()),
                Some(icon::TRASH),
                "Remove",
                hot,
            ) {
                remove = Some(id.clone());
            }
        });
        f.block = None;
        form::rule(ui);
    }

    if let Some(id) = remove {
        if let Some(next) = page.state.remove_server(page.settings, &id) {
            page.action.switch_server = Some(next);
        }
        ui.ctx().request_repaint();
    }

    let mut add = f.cmd == Some(Cmd::Add);
    form::indent(ui, |ui| {
        let label = "Add server";
        add |= if page.state.servers.is_empty() {
            f.primary(ui, Some(icon::PLUS), label)
        } else {
            f.button(ui, Some(icon::PLUS), label)
        };
    });
    if add {
        let id = new_server_id();
        page.state.focus_new = Some(Block::Server(id.clone()));
        page.state.servers.push(ServerOption {
            id,
            name: String::new(),
            url: String::new(),
            tailscale_url: None,
        });
        ui.ctx().request_repaint();
    }

    if page.state.first_run && !first {
        ui.add_space(8.0);
        form::text(ui, "Ready. Press 1 for Recent or 2 for Live.", p.ok);
    }

    import(page, ui, f, first);
}

fn result_label(ui: &mut Ui, result: &Option<Result<String, String>>) {
    let p = palette();
    let (text, color) = match result {
        Some(Ok(t)) => (t, p.ok),
        Some(Err(t)) => (t, p.danger),
        None => return,
    };
    ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
}

/// Shows what an import brought in and makes sure a server is active.
fn imported(page: &mut Page) {
    page.state.persist_pending = true;
    page.state.reload_servers_and_keys(page.settings);
    let servers = &page.settings.servers;
    let active = page.settings.active_server_id.as_ref();
    if !servers.iter().any(|s| Some(&s.id) == active) {
        page.action.switch_server = servers.first().map(|s| s.id.clone());
    }
}

fn import_automatically(page: &mut Page) {
    let result = crate::migration::import_from_legacy_install(page.settings);
    if result.is_ok() {
        imported(page);
    }
    page.state.legacy_import_result = Some(result);
}

/// Bringing settings over from DVRDesk 1.x. Open on its own only while there
/// is nothing set up yet.
fn import(page: &mut Page, ui: &mut Ui, f: &mut Form, first: bool) {
    f.block = None;
    ui.add_space(12.0);
    let mut open = page.state.show_import.unwrap_or(first);
    let before = open;
    f.disclosure(ui, "Import from DVRDesk 1.x", &mut open);
    if open != before {
        page.state.show_import = Some(open);
    }
    if !open {
        return;
    }
    if !first && page.state.detected_legacy_path.is_some() {
        form::indent(ui, |ui| {
            ui.colored_label(palette().ok, "Found DVRDesk 1.x on this PC.");
            if f.button(ui, Some(icon::DOWNLOAD), "Import its settings") {
                import_automatically(page);
            }
            result_label(ui, &page.state.legacy_import_result);
        });
    }
    form::help(
        ui,
        "In DVRDesk 1.x, open Settings and choose \"Copy Settings for Migration\", then paste it \
         here. Imports servers and preferences.",
    );
    form::indent(ui, |ui| {
        let resp = ui.add(
            egui::TextEdit::multiline(&mut page.state.migration_draft)
                .id_salt("migration_paste")
                .desired_rows(3)
                .desired_width((ui.available_width() - 8.0).min(600.0))
                .hint_text(RichText::new("Paste the copied text").color(palette().fg_muted)),
        );
        if f.track(ui, &resp) {
            f.focus(&resp);
        }
        ui.horizontal_wrapped(|ui| {
            if f.primary(ui, None, "Import") {
                let result = crate::migration::import(page.settings, &page.state.migration_draft);
                if result.is_ok() {
                    page.state.migration_draft.clear();
                    imported(page);
                }
                page.state.migration_result = Some(result);
            }
            if !page.state.migration_draft.is_empty() && f.button(ui, None, "Clear") {
                page.state.migration_draft.clear();
                page.state.migration_result = None;
            }
        });
        result_label(ui, &page.state.migration_result);
    });
}

/// "Also used by …" when a key is bound to more than one action.
fn shared_key(keys: &[String; 6], i: usize) -> Option<String> {
    let mine = drafts::split_keys(&keys[i]);
    let others: Vec<&str> = (0..keys.len())
        .filter(|&j| j != i)
        .filter(|&j| {
            let theirs = drafts::split_keys(&keys[j]);
            mine.iter()
                .any(|k| theirs.iter().any(|t| t.eq_ignore_ascii_case(k)))
        })
        .map(|j| KEY_ACTIONS[j])
        .collect();
    (!others.is_empty()).then(|| format!("Also used by {}.", others.join(", ")))
}

pub(super) fn playback(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    form::section(ui, "Player keys");
    form::help(
        ui,
        "Separate keys with commas: letters, Space, Enter, Escape, ArrowLeft and the other \
         arrows, or Shift+ any of them.",
    );
    ui.add_space(4.0);
    for (i, label) in KEY_ACTIONS.iter().enumerate() {
        let block = Block::Key(i);
        f.block = Some(block.clone());
        let note = problem_note(
            page.state.problems.get(&block),
            shared_key(&page.state.keys, i).map_or(Note::None, Note::Warn),
        );
        let bad = matches!(note, Note::Problem(_));
        let mut edited = false;
        let mut skipped = false;
        f.row(ui, label, |ui, f| {
            let stacked = f.stacked;
            let mut controls = |ui: &mut Ui, f: &mut Form| {
                let max = if stacked { 440.0 } else { 300.0 };
                // Leave room for the seconds box beside the field.
                let room = if stacked { 0.0 } else { 110.0 };
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - room).max(80.0));
                    edited = f.field(
                        ui,
                        ("keys", i),
                        &mut page.state.keys[i],
                        "None",
                        max,
                        bad,
                        false,
                    );
                });
                if let Some(secs) = drafts::skip_mut(&mut page.settings.skip_intervals, i) {
                    skipped = f.number(ui, secs, 1..=600, "s");
                }
            };
            if stacked {
                controls(ui, f);
            } else {
                ui.horizontal(|ui| controls(ui, f));
            }
            form::show_note(ui, note);
        });
        if edited {
            page.state.edited(block);
        }
        page.state.persist_pending |= skipped;
    }
    f.block = None;
    f.actions(ui, |ui, f| {
        let hot = f.cmd == Some(Cmd::Reset);
        if f.confirm_button(ui, Confirm::ResetKeys, None, "Reset keys", hot) {
            page.settings.keybindings = Default::default();
            page.settings.skip_intervals = Default::default();
            page.state.keys = drafts::key_texts(&page.settings.keybindings);
            page.state.dirty.retain(|b| !matches!(b, Block::Key(_)));
            page.state
                .problems
                .retain(|b, _| !matches!(b, Block::Key(_)));
            page.state.persist_pending = true;
        }
    });

    form::section(ui, "Controls");
    page.state.persist_pending |= f.toggle(
        ui,
        "Keep player controls visible",
        &mut page.settings.keep_player_controls_visible,
        true,
        Note::help("Otherwise they hide when the pointer is idle over the video."),
    );

    form::section(ui, "Diagnostics");
    page.state.persist_pending |= f.toggle(
        ui,
        "Player diagnostics",
        &mut page.settings.diagnostics_enabled,
        true,
        Note::help("Adds Stats and Copy report to the player. The mpv log starts next launch."),
    );
}

/// A stand-in caption drawn with the chosen size, color and box.
fn caption_sample(ui: &mut Ui, style: &CaptionStyle) {
    let width = (ui.available_width() - 8.0).clamp(60.0, 440.0);
    let font = egui::FontId::proportional(15.0 * style.size_pct as f32 / 100.0);
    let [r, g, b] = style.color;
    let color = egui::Color32::from_rgb(r, g, b);
    let galley = ui
        .painter()
        .layout("Sample caption".into(), font, color, width - 16.0);
    let height = (galley.size().y + 24.0).max(64.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    // A video frame stand-in: captions are read against picture, not theme.
    ui.painter()
        .rect_filled(rect, theme::small_radius(), egui::Color32::from_gray(48));
    let text = egui::Rect::from_center_size(rect.center(), galley.size());
    let alpha = (f32::from(style.background_opacity) * 2.55) as u8;
    if alpha > 0 {
        ui.painter().rect_filled(
            text.expand2(egui::vec2(6.0, 2.0)),
            0.0,
            egui::Color32::from_black_alpha(alpha),
        );
    } else {
        for offset in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            ui.painter().galley_with_override_text_color(
                text.min + offset.into(),
                galley.clone(),
                egui::Color32::BLACK,
            );
        }
    }
    ui.painter()
        .galley_with_override_text_color(text.min, galley, color);
}

pub(super) fn captions(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    let before = page.settings.caption_style;
    let style = &mut page.settings.caption_style;
    f.row(ui, "Size", |ui, f| {
        f.slider(ui, &mut style.size_pct, 40..=200);
    });
    f.row(ui, "Text color", |ui, f| {
        ui.horizontal(|ui| {
            let resp = egui::color_picker::color_edit_button_srgb(ui, &mut style.color);
            if f.track(ui, &resp) {
                f.focus(&resp);
            }
            let [r, g, b] = style.color;
            ui.label(RichText::new(format!("#{r:02X}{g:02X}{b:02X}")).color(palette().fg_dim));
        });
    });
    f.row(ui, "Background", |ui, f| {
        f.slider(ui, &mut style.background_opacity, 0..=100);
        form::show_note(ui, Note::help("0% shows outlined text with no box."));
    });
    f.row(ui, "Preview", |ui, _| caption_sample(ui, style));
    f.actions(ui, |ui, f| {
        let hot = f.cmd == Some(Cmd::Reset);
        if f.confirm_button(ui, Confirm::ResetCaptions, None, "Reset captions", hot) {
            *style = CaptionStyle::default();
        }
    });
    page.state.persist_pending |= *style != before;
}

pub(super) fn live_tv(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    page.state.persist_pending |= f.toggle(
        ui,
        "Show hidden channels",
        &mut page.settings.show_hidden_live_channels,
        true,
        Note::None,
    );
    f.row(ui, "Channel genres", |ui, f| {
        if f.confirm_button(ui, Confirm::ResetGenres, None, "Reset genres", false) {
            page.action.reset_channel_genres = true;
        }
        form::show_note(
            ui,
            Note::help(
                "The guide filters remember each channel's genre from the first program that \
                 clearly matched. Reset if a channel is under the wrong filter.",
            ),
        );
    });
}

pub(super) fn storage(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    let defaults = AppSettings::default();
    for (i, label) in drafts::DIR_LABELS.iter().enumerate() {
        let block = Block::Dir(i);
        f.block = Some(block.clone());
        let problem = page.state.problems.get(&block).cloned();
        let restart = drafts::dir_texts(page.settings)[i] != page.state.startup_dirs[i];
        let otherwise = if i == drafts::DIR_BUFFER {
            Note::help("Not used yet: this version has no live buffer.")
        } else if restart {
            Note::Warn("Takes effect after restarting DVRDesk.".into())
        } else {
            Note::None
        };
        let hint = drafts::dir_path(&defaults, i).display().to_string();
        if f.text_row(
            ui,
            label,
            ("dir", i),
            &mut page.state.dirs[i],
            &hint,
            problem_note(problem.as_ref(), otherwise),
            false,
        ) {
            page.state.edited(block.clone());
        }
        if problem == Some(Problem::MissingFolder) {
            f.actions(ui, |ui, f| {
                if f.button(ui, Some(icon::FOLDER), "Create folder") {
                    let path = std::path::PathBuf::from(page.state.dirs[i].trim());
                    match std::fs::create_dir_all(&path) {
                        Ok(()) => page.state.edited(block.clone()),
                        Err(e) => {
                            page.state.problems.insert(
                                block.clone(),
                                Problem::Text(format!("Couldn't create the folder: {e}.")),
                            );
                        }
                    }
                    ui.ctx().request_repaint();
                }
            });
        }
    }
    f.block = None;
    f.row(ui, "Live buffer size", |ui, f| {
        page.state.persist_pending |=
            f.number(ui, &mut page.settings.live_buffer_gb, 0..=500, "GB");
        form::show_note(
            ui,
            Note::help("Not used yet: this version has no live buffer."),
        );
    });
    ui.add_space(8.0);
    form::help(ui, "Leave a folder blank to use the default shown in it.");
}

pub(super) fn appearance(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    let omarchy = palette().omarchy;
    f.row(ui, "Theme", |ui, f| {
        if omarchy {
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Follows your Omarchy theme.").color(palette().fg_dim),
                )
                .wrap(),
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            use egui::ThemePreference as T;
            for (value, label) in [
                (T::System, "System"),
                (T::Dark, "Dark"),
                (T::Light, "Light"),
            ] {
                if f.choice(ui, page.settings.theme == value, label) && page.settings.theme != value
                {
                    page.settings.theme = value;
                    page.state.persist_pending = true;
                }
            }
        });
    });
    // Wayland ignores the request, so say how to do it instead.
    let hint = crate::ui::always_on_top_hint();
    page.state.persist_pending |= f.toggle(
        ui,
        "Keep window on top",
        &mut page.settings.window_always_on_top,
        hint.is_none(),
        Note::help(hint.unwrap_or("Applies while the window isn't maximized.")),
    );
}

pub(super) fn about(ui: &mut Ui, f: &mut Form) {
    form::indent(ui, |ui| {
        ui.label(format!("DVRDesk native v{}", env!("CARGO_PKG_VERSION")));
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Playback design and several features were inspired by Clicker, mackid1993's \
                     Channels DVR client. Thanks for keeping it open.",
                )
                .color(palette().fg_dim),
            )
            .wrap(),
        );
        let resp = ui.hyperlink_to("Clicker on GitHub", "https://github.com/mackid1993/Clicker");
        if f.track(ui, &resp) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(
                "https://github.com/mackid1993/Clicker",
            ));
        }
    });
}
